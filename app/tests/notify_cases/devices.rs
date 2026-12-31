//! Devices that turned their notices on (#783): one channel each, encrypted and signed messages,
//! what a push service answers, and the routes only the owner's own browser may use.
use super::*;
use singularr::notify::device::DeviceInput;

/// The keys of RFC 8291's example.
const P256DH: &str =
    "BCVxsr7N_eNgVRqvHtD0zTZsEc6-VV-JvLexhqUzORcxaOzi6-AYWXvTBHm4bjyPjs7Vd8pZGH6SRpkNtoIAiw4";
const AUTH: &str = "BTBZMqHH6r4Tts7J_aSIgg";
const PHONE: &str = "https://fcm.googleapis.com/fcm/send/phone-secret-address";
const DESK: &str = "https://updates.push.services.mozilla.com/wpush/v2/desk-secret-address";
const KEY: &str = "/api/v1/notifications/devices/key";
const DEVICES: &str = "/api/v1/notifications/devices";

fn device(endpoint: &str) -> Value {
    json!({"endpoint": endpoint, "keys": {"p256dh": P256DH, "auth": AUTH},
           "name": "Chrome on Windows", "origin": "https://singularr.example.com"})
}

fn asked(value: Value) -> DeviceInput {
    serde_json::from_value(value).unwrap()
}

/// Where the installation's key lives for one test.
fn folder() -> String {
    let dir = std::env::temp_dir().join(uuid::Uuid::new_v4().to_string());
    std::fs::create_dir(&dir).unwrap();
    dir.to_str().unwrap().to_string()
}

fn no_address(what: &str, text: &str) {
    for secret in ["phone-secret-address", "desk-secret-address", P256DH, AUTH] {
        assert!(!text.contains(secret), "{what} holds {secret}: {text}");
    }
}

async fn requested(pool: &PgPool, journal: &Journal, request: &str) {
    append(
        pool,
        journal,
        "request_added",
        ("request", request),
        json!({"kind": "movie", "requested_by": "Sam"}),
    )
    .await;
}

#[tokio::test]
async fn a_device_is_one_channel_whose_messages_are_encrypted_and_signed() {
    let Some(t) = TestDb::new("notify_devices").await else {
        return;
    };
    let journal = Journal::new();
    let recorded = Recorded::new();
    let out = way_out(recorded.clone());
    let dir = folder();
    let st = app_state_in(&t.pool, journal.clone(), &out, Mails::new(), &dir);
    let n = &st.notify;

    // Turned on twice (a double click, or again after a restart of the browser): one device.
    let (a, b) = (asked(device(PHONE)), asked(device(PHONE)));
    let (a, b) = tokio::join!(n.add_device(&a, OWNER), n.add_device(&b, OWNER));
    let ((a, new_a), (b, new_b)) = (a.unwrap(), b.unwrap());
    assert_eq!(a.id, b.id);
    assert!(new_a != new_b, "one of the two made it");
    let phone = a.id;
    no_address(
        "the settings",
        &Value::Object(a.settings.clone()).to_string(),
    );

    // What its owner chose since is kept, and what the browser gives now is taken.
    n.change(
        phone,
        &patch(json!({"name": "My phone", "events": ["request.created"], "enabled": false})),
        OWNER,
    )
    .await
    .unwrap();
    let mut again = device(PHONE);
    again["keys"]["auth"] = json!("AAAAAAAAAAAAAAAAAAAAAA");
    let (kept, new) = n.add_device(&asked(again), OWNER).await.unwrap();
    assert_eq!((kept.id, new, kept.enabled), (phone, false, true));
    assert_eq!((kept.name.as_str(), kept.events.len()), ("My phone", 1));
    assert_eq!(kept.secrets["auth"], "AAAAAAAAAAAAAAAAAAAAAA");
    n.add_device(&asked(device(PHONE)), OWNER).await.unwrap();

    // Its address and keys come from its browser, never from a form.
    let errors = invalid(
        n.change(
            phone,
            &patch(json!({"settings": {"endpoint": DESK}})),
            OWNER,
        )
        .await,
    );
    assert!(errors.contains_key("settings"), "{errors:?}");
    let form = json!({"type": "push", "name": "x", "settings": {"endpoint": PHONE,
                      "p256dh": P256DH, "auth": AUTH, "origin": "https://x.example", "mark": "m"}});
    let errors = invalid(n.create(&input(form.clone()), OWNER).await);
    assert!(errors.contains_key("type"), "{errors:?}");
    let tried: TestInput = serde_json::from_value(form).unwrap();
    assert!(invalid(n.test_unsaved(&tried, OWNER).await).contains_key("type"));

    // Nothing but a browser's push service is ever sent to.
    for elsewhere in [
        "https://hooks.example.com/push",
        "https://10.0.0.60/push",
        "http://fcm.googleapis.com/fcm/send/x",
        "https://fcm.googleapis.com@10.0.0.60/x",
    ] {
        let errors = invalid(n.add_device(&asked(device(elsewhere)), OWNER).await);
        assert_eq!(
            errors.keys().collect::<Vec<_>>(),
            ["endpoint"],
            "{elsewhere}"
        );
    }

    // A message: encrypted for the device, signed with the installation's key.
    recorded.answer(Method::Post, PHONE, 201, "");
    requested(&t.pool, &journal, "9").await;
    assert_eq!(n.dispatch(&Plain).await.unwrap(), 1);
    assert_eq!(n.send_due(Utc::now()).await.unwrap(), 1);
    let sent = of(n, phone).await;
    assert_eq!(
        (sent[0].state.as_str(), sent[0].status),
        ("sent", Some(201))
    );
    let calls = recorded.calls_sent();
    let call = calls.iter().find(|c| c.url == PHONE).unwrap();
    let header = |name: &str| {
        let found = call.headers.iter().find(|(key, _)| key == name);
        found.unwrap_or_else(|| panic!("no {name}")).1.clone()
    };
    assert_eq!(header("content-encoding"), "aes128gcm");
    assert_eq!(header("ttl"), "86400");
    let key = n.push_public_key().await.unwrap();
    let signed = header("authorization");
    assert!(signed.starts_with("vapid t="), "{signed}");
    assert!(signed.ends_with(&format!("k={key}")), "{signed}");
    let Body::Bytes { bytes, .. } = &call.body else {
        panic!("a device is sent bytes");
    };
    assert!(bytes.len() > 100);
    let readable = String::from_utf8_lossy(bytes);
    assert!(!readable.contains("request") && !readable.contains("title"));

    t.drop_db().await;
    std::fs::remove_dir_all(dir).unwrap();
}

#[tokio::test]
async fn a_device_that_is_gone_is_removed_and_a_busy_service_is_asked_again() {
    let Some(t) = TestDb::new("notify_devices_gone").await else {
        return;
    };
    let journal = Journal::new();
    let recorded = Recorded::new();
    let out = way_out(recorded.clone());
    let dir = folder();
    let st = app_state_in(&t.pool, journal.clone(), &out, Mails::new(), &dir);
    let n = &st.notify;
    let phone = n.add_device(&asked(device(PHONE)), OWNER).await.unwrap().0;
    let desk = n.add_device(&asked(device(DESK)), OWNER).await.unwrap().0;

    // The phone turned its notices off; the desk's service is busy.
    recorded.answer(Method::Post, PHONE, 410, "push subscription has expired");
    recorded.answer(Method::Post, DESK, 429, "slow down");
    for request in ["1", "2", "3"] {
        requested(&t.pool, &journal, request).await;
    }
    assert_eq!(n.dispatch(&Plain).await.unwrap(), 6);
    let now = Utc::now();
    n.send_due(now).await.unwrap();
    assert!(n.channel(phone.id).await.unwrap().is_none(), "it is gone");
    let to = |url: &str| recorded.urls_seen().iter().filter(|u| *u == url).count();
    assert_eq!(to(PHONE), 1, "what still waited for it is not sent");
    assert!(
        !out.targets()
            .list()
            .iter()
            .any(|(key, _)| *key == format!("channel:{}", phone.id))
    );
    let removed = core_store::find_events(
        &t.pool,
        &["notification_channel_removed".to_string()],
        &[],
        None,
        None,
        10,
    )
    .await
    .unwrap();
    assert_eq!(removed.len(), 1);
    assert_eq!(removed[0].actor, "singularr");
    assert_eq!(removed[0].body["gone"], true);
    no_address("the journal", &removed[0].body.to_string());

    // The desk is asked three times as any channel is, and stays.
    assert!(of(n, desk.id).await.iter().all(|d| d.state == "pending"));
    n.send_due(now + Span::seconds(31)).await.unwrap();
    n.send_due(now + Span::seconds(200)).await.unwrap();
    let ended = of(n, desk.id).await;
    assert_eq!(ended.len(), 3);
    assert!(
        ended
            .iter()
            .all(|d| d.state == "failed" && d.status == Some(429))
    );
    assert!(n.channel(desk.id).await.unwrap().is_some());

    // A test tells the same: a device that is gone is removed by it.
    recorded.answer(Method::Post, DESK, 404, "");
    let outcome = n.test_saved(desk.id, OWNER).await.unwrap();
    assert_eq!((outcome.ok, outcome.status), (false, Some(404)));
    assert_eq!(
        outcome.detail,
        "Notifications were turned off on the device"
    );
    assert_eq!(outcome.delivery, None, "its log went with it");
    assert!(n.channel(desk.id).await.unwrap().is_none());

    // The device can be turned on again, as a new one.
    let (back, new) = n.add_device(&asked(device(DESK)), OWNER).await.unwrap();
    assert!(new && back.id != desk.id);
    t.drop_db().await;
    std::fs::remove_dir_all(dir).unwrap();
}

#[tokio::test]
async fn only_the_owner_s_own_page_turns_a_device_on() {
    let Some(t) = TestDb::new("notify_devices_routes").await else {
        return;
    };
    let lines = log_lines();
    let journal = Journal::new();
    let recorded = Recorded::new();
    let out = way_out(recorded.clone());
    let dir = folder();
    let st = app_state_in(&t.pool, journal.clone(), &out, Mails::new(), &dir);
    let app = routes::router(st.clone());
    let owner_caller = singularr::core::auth::Caller::Owner {
        email: "owner@example.com".into(),
    };
    let reader = singularr::core::auth::create_key(
        &t.pool,
        &journal,
        &owner_caller,
        &singularr::core::model::NewApiKey {
            name: "reader".into(),
            grants: Vec::new(),
        },
        &[],
    )
    .await
    .unwrap();
    let bearer = format!("Bearer {}", reader.secret);
    let read: [(&str, &str); 1] = [("authorization", bearer.as_str())];
    let owner: [(&str, &str); 1] = [("x-auth-request-email", "owner@example.com")];

    // A key is no device's owner, and no other site turns one on in the owner's name.
    let (status, _) = call(&app, "GET", KEY, &read, None).await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    let (status, _) = call(&app, "POST", DEVICES, &read, Some(device(PHONE))).await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    let elsewhere = [owner[0], ("sec-fetch-site", "cross-site")];
    let (status, _) = call(&app, "POST", DEVICES, &elsewhere, Some(device(PHONE))).await;
    assert_eq!(status, StatusCode::FORBIDDEN);

    let (status, key) = call(&app, "GET", KEY, &owner, None).await;
    assert_eq!(status, StatusCode::OK);
    let public = key["publicKey"].as_str().unwrap().to_string();
    assert_eq!(public.len(), 87, "65 bytes in base64url");
    let (_, same) = call(&app, "GET", KEY, &owner, None).await;
    assert_eq!(same["publicKey"], public);

    let (status, refused) = call(
        &app,
        "POST",
        DEVICES,
        &owner,
        Some(device("https://hooks.example.com/push")),
    )
    .await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
    assert!(refused["errors"]["endpoint"].is_string(), "{refused}");

    let (status, made) = call(&app, "POST", DEVICES, &owner, Some(device(PHONE))).await;
    assert_eq!(status, StatusCode::CREATED);
    no_address("the answer", &made.to_string());
    assert_eq!(
        (&made["type"], &made["name"]),
        (&json!("push"), &json!("Chrome on Windows"))
    );
    assert_eq!(made["settings"]["mark"].as_str().unwrap().len(), 64);
    let (status, same) = call(&app, "POST", DEVICES, &owner, Some(device(PHONE))).await;
    assert_eq!((status, &same["id"]), (StatusCode::OK, &made["id"]));

    // It is a channel like any other from here on: listed, tested, removed.
    let (_, view) = call(&app, "GET", "/api/v1/notifications", &read, None).await;
    no_address("the overview", &view.to_string());
    assert_eq!(view["channels"].as_array().unwrap().len(), 1);
    let types = view["types"].as_array().unwrap();
    let push = types.iter().find(|ty| ty["type"] == "push").unwrap();
    assert_eq!(
        (&push["device"], &push["fields"]),
        (&json!(true), &json!([]))
    );
    recorded.answer(Method::Post, PHONE, 201, "");
    let path = format!("/api/v1/notifications/channels/{}", made["id"]);
    let (status, tested) = call(&app, "POST", &format!("{path}/test"), &owner, None).await;
    assert_eq!((status, &tested["ok"]), (StatusCode::OK, &json!(true)));
    let (status, _) = call(&app, "DELETE", &path, &owner, None).await;
    assert_eq!(status, StatusCode::OK);

    let logged = String::from_utf8(lines.0.lock().unwrap().clone()).unwrap();
    no_address("the log", &logged);
    t.drop_db().await;
    std::fs::remove_dir_all(dir).unwrap();
}
