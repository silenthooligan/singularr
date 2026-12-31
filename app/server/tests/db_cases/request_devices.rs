//! A person's own devices (#789): turned on and off on the request site under its restricted
//! role, told about that person's own requests and no other's, and let go when the person, the
//! access or the push service is.
use super::*;
use rs::devices::{self, Given};
use singularr::core::outbound::{Allowlist, Outbound};
use singularr::engines::feeds::Sealer;
use singularr::face::routes::{CSP, CSP_DEVICES};
use singularr::notify::service::Notifier;

/// The keys of RFC 8291's example.
const P256DH: &str =
    "BCVxsr7N_eNgVRqvHtD0zTZsEc6-VV-JvLexhqUzORcxaOzi6-AYWXvTBHm4bjyPjs7Vd8pZGH6SRpkNtoIAiw4";
const AUTH: &str = "BTBZMqHH6r4Tts7J_aSIgg";
const PHONE: &str = "https://fcm.googleapis.com/fcm/send/phone-secret-address";
const DESK: &str = "https://updates.push.services.mozilla.com/wpush/v2/desk-secret-address";

fn given(endpoint: &str) -> Given<'_> {
    Given {
        name: "Chrome on Android",
        endpoint,
        p256dh: P256DH,
        auth: AUTH,
        origin: "https://requests.example.org",
    }
}

/// The server's notifier, with the installation's signing key made as a start makes it.
async fn sender(fx: &monitoring::Fx) -> Notifier {
    let dir = std::env::temp_dir().join(uuid::Uuid::new_v4().to_string());
    std::fs::create_dir(&dir).unwrap();
    let env = [("SINGULARR_DATA_DIR", dir.to_str().unwrap())];
    let sealer =
        Sealer::of(&super::super::state_with(&fx.t.pool, fx.st.journal.clone(), &env).config);
    let n = Notifier::new(
        fx.t.pool.clone(),
        fx.st.journal.clone(),
        Outbound::with_transport(Allowlist::default(), fx.recorded.clone()),
        singularr::core::smtp::recorded::Recorded::new(),
    )
    .sealing(sealer);
    n.push_public_key().await.unwrap();
    n
}

/// How many messages an address was sent.
fn sent(fx: &monitoring::Fx, endpoint: &str) -> usize {
    fx.recorded
        .urls_seen()
        .iter()
        .filter(|u| *u == endpoint)
        .count()
}

async fn count(pool: &PgPool, sql: &'static str) -> i64 {
    sqlx::query_scalar(sql).fetch_one(pool).await.unwrap()
}

/// What the journal says when a request reaches a state.
async fn reaches(fx: &monitoring::Fx, id: i64, from: &str, to: &str) {
    let mut tx = fx.st.journal.begin(&fx.t.pool).await.unwrap();
    tx.append_one(singularr::core::journal::event(
        "request_status_changed",
        "request_intent",
        id,
        "imports",
        json!({"from": from, "to": to}),
    ))
    .await
    .unwrap();
    tx.commit().await.unwrap();
}

#[tokio::test]
async fn a_device_is_told_about_its_own_person_s_requests_and_nothing_else() {
    let Some(fx) = monitoring::setup("request_devices").await else {
        return;
    };
    let pool = &fx.t.pool;
    let portal = Portal::open(&fx.t).await;
    let first = portal.viewer(pool, 5001, "First", false).await;
    let second = portal.viewer(pool, 5002, "Second", false).await;
    let face = &portal.face;

    // Nothing to subscribe with until the server made its key, then the same for everyone.
    assert!(
        devices::of_session(face, &first)
            .await
            .unwrap()
            .key
            .is_none()
    );
    let n = sender(&fx).await;
    let key = n.push_public_key().await.unwrap();
    for token in [&first, &second] {
        let seen = devices::of_session(face, token).await.unwrap();
        assert_eq!(seen.key.as_deref(), Some(key.as_str()));
        assert!(seen.mine.is_empty());
    }
    assert!(
        devices::of_session(face, &new_token())
            .await
            .unwrap()
            .key
            .is_none()
    );

    // A request from before the device was on is never told.
    let before = portal.ask(&fx.st, &first, "movie", 603, &[], None).await;
    approve(&fx.app, before).await;
    assert!(devices::turn_on(face, &first, given(PHONE)).await.unwrap());
    let mine = devices::of_session(face, &first).await.unwrap().mine;
    assert_eq!(mine.len(), 1);
    assert_eq!(mine[0].name, "Chrome on Android");
    assert_eq!(mine[0].mark, singularr::notify::device::mark(PHONE));
    assert!(mine[0].last_at.is_none());

    // Another person neither sees nor touches it.
    assert!(
        devices::of_session(face, &second)
            .await
            .unwrap()
            .mine
            .is_empty()
    );
    assert!(!devices::test(face, &second, mine[0].id).await.unwrap());
    assert!(devices::turn_off(face, &second, mine[0].id).await.unwrap());
    assert_eq!(count(pool, "SELECT count(*) FROM request_devices").await, 1);

    // The site's role reads no address, and its choices leave no row.
    for closed in [
        "SELECT endpoint FROM request_devices",
        "SELECT id FROM request_current_devices",
        "SELECT id FROM request_device_notices",
        "SELECT sealed FROM push_signing_key",
        "SELECT endpoint FROM request_device_choices",
    ] {
        let refused = sqlx::raw_sql(closed).execute(face).await.unwrap_err();
        assert!(
            refused.to_string().contains("permission denied"),
            "{closed}"
        );
    }
    assert_eq!(
        count(pool, "SELECT count(*) FROM request_device_choices").await,
        0
    );

    // The journal says that a device was turned on, once, and nothing of its address.
    for _ in 0..2 {
        intents::process_new(pool, &fx.st.journal, &request_rules())
            .await
            .unwrap();
    }
    let told = bodies(pool, "request_device_on").await;
    assert_eq!(told, [json!({"name": "Chrome on Android"})]);

    // The first notice says that the device is on.
    fx.recorded.answer(Method::Post, PHONE, 201, "");
    assert_eq!(n.send_device_notices().await.unwrap(), 1);
    assert_eq!(sent(&fx, PHONE), 1);
    let mine = devices::of_session(face, &first).await.unwrap().mine;
    assert_eq!(mine[0].last_ok, Some(true));
    assert!(mine[0].last_at.is_some());

    // The answer to a request of this person, and no word of another's.
    let own = portal.ask(&fx.st, &first, "show", 1396, &[1], None).await;
    let other = portal.ask(&fx.st, &second, "movie", 603, &[], None).await;
    assert_eq!(n.send_device_notices().await.unwrap(), 0, "nothing decided");
    approve(&fx.app, own).await;
    reaches(&fx, other, "requested", "declined").await;
    assert_eq!(n.send_device_notices().await.unwrap(), 1);
    assert_eq!(sent(&fx, PHONE), 2);
    // Its progress is on the page alone.
    reaches(&fx, own, "approved", "downloading").await;
    assert_eq!(n.send_device_notices().await.unwrap(), 0);
    reaches(&fx, own, "downloading", "available").await;
    // Two workers send it once.
    let (a, b) = tokio::join!(n.send_device_notices(), n.send_device_notices());
    assert_eq!(a.unwrap() + b.unwrap(), 1);
    assert_eq!(sent(&fx, PHONE), 3);
    let call = fx.recorded.calls_sent();
    let last = call.iter().rfind(|c| c.url == PHONE).unwrap();
    assert!(
        last.headers
            .iter()
            .any(|(name, value)| name == "authorization" && value.starts_with("vapid t="))
    );

    // A test, and not a second one at once.
    assert!(devices::test(face, &first, mine[0].id).await.unwrap());
    assert!(!devices::test(face, &first, mine[0].id).await.unwrap());
    assert_eq!(n.send_device_notices().await.unwrap(), 1);
    // Off: nothing is left of it.
    assert!(devices::turn_off(face, &first, mine[0].id).await.unwrap());
    reaches(&fx, own, "available", "declined").await;
    assert_eq!(n.send_device_notices().await.unwrap(), 0);
    assert_eq!(count(pool, "SELECT count(*) FROM request_devices").await, 0);
    portal.close(fx.t).await;
}

#[tokio::test]
async fn a_notice_that_is_no_longer_true_or_no_longer_theirs_is_not_sent() {
    let Some(fx) = monitoring::setup("request_devices_over").await else {
        return;
    };
    let pool = &fx.t.pool;
    let portal = Portal::open(&fx.t).await;
    let first = portal.viewer(pool, 5001, "First", false).await;
    let second = portal.viewer(pool, 5002, "Second", false).await;
    let face = &portal.face;
    let n = sender(&fx).await;
    fx.recorded.answer(Method::Post, PHONE, 201, "");
    fx.recorded.answer(Method::Post, DESK, 201, "");
    assert!(devices::turn_on(face, &first, given(PHONE)).await.unwrap());
    assert_eq!(n.send_device_notices().await.unwrap(), 1);

    // Approved and ready before the round: only the word that still helps is sent.
    let id = portal.ask(&fx.st, &first, "movie", 603, &[], None).await;
    approve(&fx.app, id).await;
    reaches(&fx, id, "approved", "available").await;
    assert_eq!(n.send_device_notices().await.unwrap(), 2, "two were taken");
    assert_eq!(sent(&fx, PHONE), 2, "one was sent");
    // A first download that failed takes nothing back from an approval.
    let other = portal.ask(&fx.st, &first, "movie", 604, &[], None).await;
    approve(&fx.app, other).await;
    reaches(&fx, other, "approved", "failed").await;
    reaches(&fx, other, "failed", "approved").await;
    assert_eq!(n.send_device_notices().await.unwrap(), 1);
    assert_eq!(sent(&fx, PHONE), 3);
    // Gone again before the round: nothing says that it is ready.
    reaches(&fx, id, "failed", "available").await;
    reaches(&fx, id, "available", "failed").await;
    n.send_device_notices().await.unwrap();
    assert_eq!(sent(&fx, PHONE), 3);

    // An approval by rule comes with the request itself, and is not told.
    let mut tx = fx.st.journal.begin(pool).await.unwrap();
    tx.append_one(singularr::core::journal::event(
        "request_status_changed",
        "request_intent",
        id,
        "requests:auto",
        json!({"from": "requested", "to": "approved"}),
    ))
    .await
    .unwrap();
    tx.commit().await.unwrap();
    assert_eq!(n.send_device_notices().await.unwrap(), 0);

    // One browser, another person: it is theirs, with nothing that waited for the first.
    reaches(&fx, id, "approved", "available").await;
    assert!(devices::turn_on(face, &second, given(PHONE)).await.unwrap());
    assert!(
        devices::of_session(face, &first)
            .await
            .unwrap()
            .mine
            .is_empty()
    );
    assert_eq!(
        devices::of_session(face, &second).await.unwrap().mine.len(),
        1
    );
    assert_eq!(
        n.send_device_notices().await.unwrap(),
        1,
        "the first notice"
    );
    reaches(&fx, id, "available", "declined").await;
    assert_eq!(n.send_device_notices().await.unwrap(), 0);

    // An access that ended, and one given again, tell the devices of before nothing.
    let theirs = portal.ask(&fx.st, &second, "movie", 603, &[], None).await;
    reaches(&fx, theirs, "requested", "declined").await;
    for allowed in [false, true] {
        rs::set_portal_viewer(pool, 5002, "Second", allowed)
            .await
            .unwrap();
    }
    let before = sent(&fx, PHONE);
    n.send_device_notices().await.unwrap();
    assert_eq!(sent(&fx, PHONE), before);
    let again = portal.viewer(pool, 5002, "Second", false).await;
    assert!(
        devices::of_session(face, &again)
            .await
            .unwrap()
            .mine
            .is_empty()
    );
    assert!(devices::turn_on(face, &again, given(PHONE)).await.unwrap());
    assert_eq!(count(pool, "SELECT count(*) FROM request_devices").await, 1);
    portal.close(fx.t).await;
}

#[tokio::test]
async fn a_push_service_s_answer_decides_what_becomes_of_a_device() {
    let Some(fx) = monitoring::setup("request_devices_gone").await else {
        return;
    };
    let pool = &fx.t.pool;
    let portal = Portal::open(&fx.t).await;
    let first = portal.viewer(pool, 5001, "First", false).await;
    let face = &portal.face;
    let n = sender(&fx).await;

    // What is not a browser's subscription is not taken.
    for (endpoint, p256dh, auth) in [
        ("http://fcm.googleapis.com/fcm/send/x", P256DH, AUTH),
        (PHONE, "short", AUTH),
        (PHONE, P256DH, ""),
    ] {
        let wrong = Given {
            p256dh,
            auth,
            ..given(endpoint)
        };
        assert!(!devices::turn_on(face, &first, wrong).await.unwrap());
    }

    // Busy: the notice waits and is sent again. Its device is still on.
    fx.recorded.answer(Method::Post, PHONE, 503, "busy");
    assert!(devices::turn_on(face, &first, given(PHONE)).await.unwrap());
    assert_eq!(n.send_device_notices().await.unwrap(), 1);
    assert_eq!(n.send_device_notices().await.unwrap(), 0, "not at once");
    let waits: bool = sqlx::query_scalar(
        "SELECT next_at BETWEEN now()+interval '50 seconds' AND now()+interval '70 seconds'
         FROM request_device_notices",
    )
    .fetch_one(pool)
    .await
    .unwrap();
    assert!(waits);
    let due = "UPDATE request_device_notices SET next_at=now()";
    // Refused for good: given up, and the list says so.
    fx.recorded.answer(Method::Post, PHONE, 403, "not this key");
    sqlx::query(due).execute(pool).await.unwrap();
    assert_eq!(n.send_device_notices().await.unwrap(), 1);
    let mine = devices::of_session(face, &first).await.unwrap().mine;
    assert_eq!(mine[0].last_ok, Some(false));
    assert_eq!(
        count(pool, "SELECT count(*) FROM request_device_notices").await,
        0
    );
    // An address that is no push service's gets nothing, whoever wrote it.
    sqlx::query(
        "UPDATE request_devices SET endpoint='https://hooks.example.com/push', tested_at=NULL",
    )
    .execute(pool)
    .await
    .unwrap();
    assert!(devices::test(face, &first, mine[0].id).await.unwrap());
    assert_eq!(n.send_device_notices().await.unwrap(), 1);
    assert_eq!(sent(&fx, "https://hooks.example.com/push"), 0);
    // Gone at its push service: gone here.
    fx.recorded.answer(Method::Post, DESK, 410, "expired");
    assert!(devices::turn_on(face, &first, given(DESK)).await.unwrap());
    assert_eq!(n.send_device_notices().await.unwrap(), 1);
    let mine = devices::of_session(face, &first).await.unwrap().mine;
    assert_eq!(mine.len(), 1, "the other one is left");

    // Ten for one person: the ones turned on first make room.
    for number in 0..11 {
        let endpoint = format!("{PHONE}-{number}");
        assert!(
            devices::turn_on(face, &first, given(&endpoint))
                .await
                .unwrap()
        );
    }
    let mine = devices::of_session(face, &first).await.unwrap().mine;
    assert_eq!(mine.len(), 10);
    assert_eq!(
        mine[0].mark,
        singularr::notify::device::mark(&format!("{PHONE}-10"))
    );
    assert!(
        !mine
            .iter()
            .any(|d| d.mark == singularr::notify::device::mark(&format!("{PHONE}-0")))
    );
    portal.close(fx.t).await;
}

#[tokio::test]
async fn the_updates_page_turns_a_device_on_and_off_and_alone_runs_a_script() {
    use axum::{body::Body, http::Request};
    use std::collections::BTreeMap;
    use tower::ServiceExt;
    let Some(fx) = monitoring::setup("request_devices_page").await else {
        return;
    };
    let pool = &fx.t.pool;
    let portal = Portal::open(&fx.t).await;
    let first = portal.viewer(pool, 5001, "First", false).await;
    let cookie = format!("{}={first}", singularr::face::session::SESSION_COOKIE);
    let config = singularr::core::config::RequestsFaceConfig::from(&BTreeMap::from([
        (
            "SINGULARR_REQUESTS_DATABASE_URL",
            "postgres://x@127.0.0.1:1/x",
        ),
        (
            "SINGULARR_REQUESTS_SESSION_SECRET",
            "0123456789abcdef0123456789abcdef-test",
        ),
        (
            "SINGULARR_REQUESTS_PUBLIC_URL",
            "https://requests.example.org",
        ),
    ]))
    .unwrap();
    let app = singularr::face::routes::router(singularr::face::routes::FaceState::new(
        config,
        portal.face.clone(),
        Outbound::with_transport(Allowlist::for_requests_face(), fx.recorded.clone()),
    ));
    let send = |method: &str, path: &str, signed_in: bool, site: &str, body: &str| {
        let mut req = Request::builder()
            .method(method)
            .uri(path)
            .header("sec-fetch-site", site)
            .header("content-type", "application/x-www-form-urlencoded");
        if signed_in {
            req = req.header("cookie", &cookie);
        }
        let req = req.body(Body::from(body.to_string())).unwrap();
        let app = app.clone();
        async move {
            let res = app.oneshot(req).await.unwrap();
            let (status, headers) = (res.status(), res.headers().clone());
            let bytes = axum::body::to_bytes(res.into_body(), 1 << 20)
                .await
                .unwrap();
            let policy = headers["content-security-policy"].to_str().unwrap();
            (
                status,
                policy.to_string(),
                headers
                    .get("location")
                    .map(|l| l.to_str().unwrap().to_string()),
                String::from_utf8_lossy(&bytes).into_owned(),
            )
        }
    };
    let own = "same-origin";
    let updates = "/requests/updates";
    let path = "/requests/devices";

    // No key yet: no block, no script, and the policy that allows none.
    let (status, policy, _, page) = send("GET", updates, true, own, "").await;
    assert_eq!((status, policy.as_str()), (StatusCode::OK, CSP), "{page}");
    assert!(!page.contains("<script") && !page.contains("Turn on for this device"));
    let n = sender(&fx).await;
    let key = n.push_public_key().await.unwrap();
    let (_, policy, _, page) = send("GET", updates, true, own, "").await;
    assert_eq!(policy, CSP_DEVICES);
    assert!(page.contains(&format!("data-key=\"{key}\"")), "{page}");
    assert_eq!(page.matches("<script").count(), 1);
    let (_, policy, _, _) = send("GET", "/requests", true, own, "").await;
    assert_eq!(policy, CSP);

    let on = format!(
        "action=on&name=Chrome+on+Android&endpoint={}&p256dh={P256DH}&auth={AUTH}",
        PHONE.replace(':', "%3A").replace('/', "%2F")
    );
    // Another site cannot turn a device on, and nobody without a session can.
    let (status, ..) = send("POST", path, true, "cross-site", &on).await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    let (status, _, to, _) = send("POST", path, false, own, &on).await;
    assert_eq!(
        (status, to.as_deref()),
        (StatusCode::SEE_OTHER, Some("/signin"))
    );
    for wrong in [
        "action=on&name=x&endpoint=https%3A%2F%2F10.0.0.60%2Fpush&p256dh=x&auth=x",
        "action=off",
        "action=test&device=-1",
        "device=1",
        "action=sell&device=1",
    ] {
        let (status, ..) = send("POST", path, true, own, wrong).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{wrong}");
    }
    assert_eq!(count(pool, "SELECT count(*) FROM request_devices").await, 0);

    let (status, _, to, _) = send("POST", path, true, own, &on).await;
    assert_eq!(status, StatusCode::SEE_OTHER);
    assert_eq!(to.as_deref(), Some("/requests/updates?device=on#devices"));
    let origin: String = sqlx::query_scalar("SELECT origin FROM request_devices")
        .fetch_one(pool)
        .await
        .unwrap();
    assert_eq!(origin, "https://requests.example.org");
    let (_, _, _, page) = send("GET", "/requests/updates?device=on", true, own, "").await;
    assert!(page.contains("Notifications are on for this device."));
    assert!(page.contains("Chrome on Android") && page.contains("Turn off"));
    assert!(!page.contains("phone-secret-address") && !page.contains(AUTH));

    let id: i64 = sqlx::query_scalar("SELECT id FROM request_devices")
        .fetch_one(pool)
        .await
        .unwrap();
    let (status, ..) = send("POST", path, true, own, &format!("action=test&device={id}")).await;
    assert_eq!(status, StatusCode::SEE_OTHER);
    let (status, _, _, page) =
        send("POST", path, true, own, &format!("action=test&device={id}")).await;
    assert_eq!(status, StatusCode::CONFLICT, "{page}");
    let (status, ..) = send("POST", path, true, own, &format!("action=off&device={id}")).await;
    assert_eq!(status, StatusCode::SEE_OTHER);
    assert_eq!(count(pool, "SELECT count(*) FROM request_devices").await, 0);
    portal.close(fx.t).await;
}
