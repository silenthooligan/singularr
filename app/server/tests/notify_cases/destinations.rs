//! Where a channel's messages may go. A stored secret goes only to the destination it was saved
//! for: a change or a test of a saved channel that moves it needs every secret again. Every
//! address a channel posts or mails to is judged by what it resolves to, and the message goes to
//! the address judged. A key sets only public addresses and reads back from a test its outcome
//! and its time. Every test leaves a record in the journal. One channel's waits are its own.

use super::*;
use reqwest::Url;
use singularr::core::model::{Area, Grant as KeyGrant, NewApiKey, SINGULARR};
use singularr::core::outbound::{OutRequest, OutResponse, Transport};
use sqlx::Row;

pub(super) const CHANNELS: &str = "/api/v1/notifications/channels";
const TEST: &str = "/api/v1/notifications/test";
const OWNER_EMAIL: [(&str, &str); 1] = [("x-auth-request-email", "owner@example.com")];
const MOVED: &str = "Required for a new destination";
const NOT_ALLOWED: &str = "Address not allowed";
const INTEGRATION: &str = "An integration's address";
const PRIVATE: &str = "Only the owner can set a private address";

/// The routes over a test database, a way out over recorded answers, a recorded mailer, and a
/// key granted only the notifications of settings.
pub(super) struct Site {
    pub(super) t: TestDb,
    pub(super) st: AppState,
    pub(super) recorded: Arc<Recorded>,
    mails: Arc<Mails>,
    app: axum::Router,
    bearer: String,
}

impl Site {
    pub(super) async fn new(test: &str) -> Option<Site> {
        let t = TestDb::new(test).await?;
        let journal = Journal::new();
        let recorded = Recorded::new();
        let out = way_out(recorded.clone());
        let mails = Mails::new();
        let st = app_state(&t.pool, journal.clone(), &out, mails.clone());
        let app = routes::router(st.clone());
        let owner = singularr::core::auth::Caller::Owner {
            email: "owner@example.com".into(),
        };
        let key = singularr::core::auth::create_key(
            &t.pool,
            &journal,
            &owner,
            &NewApiKey {
                name: "notifier".into(),
                grants: vec![KeyGrant::only(
                    Area::Settings,
                    &[(SINGULARR, &["notifications"])],
                )],
            },
            &singularr::api::gates::grantable(&st),
        )
        .await
        .unwrap();
        Some(Site {
            bearer: format!("Bearer {}", key.secret),
            t,
            st,
            recorded,
            mails,
            app,
        })
    }

    fn key(&self) -> [(&str, &str); 1] {
        [("authorization", self.bearer.as_str())]
    }

    pub(super) async fn owner(&self, method: &str, path: &str, body: Value) -> (StatusCode, Value) {
        call(&self.app, method, path, &OWNER_EMAIL, Some(body)).await
    }

    pub(super) async fn keyed(&self, method: &str, path: &str, body: Value) -> (StatusCode, Value) {
        call(&self.app, method, path, &self.key(), Some(body)).await
    }

    /// How many HTTP calls and mails went out so far.
    fn sent(&self) -> (usize, usize) {
        (self.recorded.urls_seen().len(), self.mails.sent().len())
    }
}

/// The fields a refusal names, in order.
fn fields(refused: &Value) -> Vec<String> {
    let mut keys: Vec<String> = refused["errors"]
        .as_object()
        .map(|errors| errors.keys().cloned().collect())
        .unwrap_or_default();
    keys.sort();
    keys
}

/// The setting that holds a type's destination.
fn field_of(kind: &str) -> &'static str {
    match kind {
        "ntfy" | "gotify" => "server",
        "email" => "host",
        _ => "url",
    }
}

/// A carrier-grade address (`100.64/10`) as an ntfy server, written out when the test runs.
fn carrier_grade() -> String {
    format!("http://{}", std::net::Ipv4Addr::new(100, 64, 0, 7))
}

/// The settings of a channel of `kind` aimed at `address`, with what else it needs. An email's
/// address is its host, with `:port` when it is not 587.
fn aimed(kind: &str, address: &str) -> Value {
    match kind {
        "ntfy" => json!({"server": address, "topic": "media"}),
        "gotify" => json!({"server": address, "token": "gotify-token-value"}),
        "email" => {
            let (host, port) = address
                .rsplit_once(':')
                .map(|(host, port)| (host, port.parse::<u16>().unwrap()))
                .unwrap_or((address, 587));
            json!({"host": host, "port": port, "from": "singularr@example.org",
                   "to": ["owner@example.org"]})
        }
        _ => json!({"url": address}),
    }
}

#[tokio::test]
async fn a_moved_destination_needs_every_secret_again() {
    let Some(s) = Site::new("notify_moved").await else {
        return;
    };
    let saved = [
        (
            "email",
            json!({"host": "smtp.example.org", "from": "singularr@example.org",
                   "to": ["owner@example.org"], "user": "singularr",
                   "password": "mail-password-value"}),
        ),
        (
            "webhook",
            json!({"url": HOOK, "secret": "hook-secret-value", "signingSecret": SIGNING}),
        ),
        (
            "ntfy",
            json!({"server": "https://ntfy.example.net", "topic": "media",
                   "token": "ntfy-token-value"}),
        ),
        (
            "gotify",
            json!({"server": "https://gotify.example.net", "token": "gotify-token-value"}),
        ),
    ];
    let mut ids = BTreeMap::new();
    for (kind, settings) in &saved {
        let (status, made) = s
            .owner(
                "POST",
                CHANNELS,
                json!({"type": kind, "name": kind, "settings": settings}),
            )
            .await;
        assert_eq!(status, StatusCode::CREATED, "{kind}: {made}");
        ids.insert(*kind, made["id"].as_i64().unwrap());
    }

    // Each move, with the secrets the form leaves empty, and the secrets it needs again. A
    // weaker transport to the same host is a move too.
    let moves = [
        (
            "email",
            json!({"host": "smtp.elsewhere.example", "password": ""}),
            &["settings.password"][..],
        ),
        ("email", json!({"port": 2525}), &["settings.password"][..]),
        (
            "email",
            json!({"security": "none"}),
            &["settings.password"][..],
        ),
        (
            "webhook",
            json!({"url": "https://collector.example.net/in"}),
            &["settings.secret", "settings.signingSecret"][..],
        ),
        (
            "ntfy",
            json!({"server": "https://ntfy.elsewhere.example", "token": ""}),
            &["settings.token"][..],
        ),
        (
            "gotify",
            json!({"server": "http://gotify.example.net"}),
            &["settings.token"][..],
        ),
    ];
    for (kind, settings, wanted) in &moves {
        let id = ids[kind];
        let before = s.sent();
        let (status, refused) = s
            .owner(
                "POST",
                TEST,
                json!({"type": kind, "channel": id, "settings": settings}),
            )
            .await;
        assert_eq!(
            status,
            StatusCode::UNPROCESSABLE_ENTITY,
            "a test of {kind} with {settings}: {refused}"
        );
        assert_eq!(fields(&refused), *wanted, "{kind} {settings}");
        for field in *wanted {
            assert_eq!(refused["errors"][*field], MOVED, "{kind} {settings}");
        }
        let (status, refused) = s
            .owner(
                "PATCH",
                &format!("{CHANNELS}/{id}"),
                json!({"settings": settings}),
            )
            .await;
        assert_eq!(
            status,
            StatusCode::UNPROCESSABLE_ENTITY,
            "a change of {kind} with {settings}: {refused}"
        );
        assert_eq!(fields(&refused), *wanted, "{kind} {settings}");
        assert_eq!(s.sent(), before, "{kind} {settings}: nothing goes out");
    }
    let (_, view) = call(&s.app, "GET", "/api/v1/notifications", &OWNER_EMAIL, None).await;
    let mail = view["channels"]
        .as_array()
        .unwrap()
        .iter()
        .find(|c| c["id"] == ids["email"])
        .unwrap();
    assert_eq!(
        (&mail["settings"]["host"], &mail["settings"]["port"]),
        (&json!("smtp.example.org"), &json!(587)),
        "a refused change keeps the channel"
    );

    // The same destination written otherwise is no move: the stored secrets go with it.
    s.recorded
        .answer(Method::Post, "hooks.example.com", 200, "ok");
    s.recorded
        .answer(Method::Post, "ntfy.example.net", 200, "ok");
    let same = [
        (
            "email",
            json!({"host": "SMTP.EXAMPLE.ORG", "port": 587, "security": "starttls",
                   "password": ""}),
        ),
        (
            "webhook",
            json!({"url": "https://HOOKS.EXAMPLE.COM/singularr/hook-path-secret"}),
        ),
        (
            "ntfy",
            json!({"server": "https://NTFY.example.net/", "token": ""}),
        ),
    ];
    for (kind, settings) in &same {
        let (status, tested) = s
            .owner(
                "POST",
                TEST,
                json!({"type": kind, "channel": ids[kind], "settings": settings}),
            )
            .await;
        assert_eq!(
            (status, &tested["ok"]),
            (StatusCode::OK, &json!(true)),
            "{kind} {settings}: {tested}"
        );
    }
    let mailed = s.mails.sent();
    assert_eq!(
        mailed.last().unwrap().0.password.as_deref(),
        Some("mail-password-value")
    );
    let hook = s
        .recorded
        .calls_sent()
        .into_iter()
        .find(|c| c.url.contains("hooks.example.com"))
        .unwrap();
    assert!(
        hook.headers
            .iter()
            .any(|(k, v)| k == "Authorization" && v == "Bearer hook-secret-value")
    );

    // Every secret given again, or taken away: the test goes to the new destination and the
    // change is kept.
    s.recorded
        .answer(Method::Post, "collector.example.net", 200, "ok");
    let given = [
        (
            "email",
            json!({"host": "smtp.elsewhere.example", "password": "new-mail-password"}),
        ),
        (
            "webhook",
            json!({"url": "https://collector.example.net/in", "secret": "new-bearer-value",
                   "signingSecret": null}),
        ),
    ];
    for (kind, settings) in &given {
        let id = ids[kind];
        let (status, tested) = s
            .owner(
                "POST",
                TEST,
                json!({"type": kind, "channel": id, "settings": settings}),
            )
            .await;
        assert_eq!(
            (status, &tested["ok"]),
            (StatusCode::OK, &json!(true)),
            "{kind}: {tested}"
        );
        let (status, changed) = s
            .owner(
                "PATCH",
                &format!("{CHANNELS}/{id}"),
                json!({"settings": settings}),
            )
            .await;
        assert_eq!(status, StatusCode::OK, "{kind}: {changed}");
    }
    let mailed = s.mails.sent();
    let last = &mailed.last().unwrap().0;
    assert_eq!(
        (last.host.as_str(), last.password.as_deref()),
        ("smtp.elsewhere.example", Some("new-mail-password"))
    );
    s.t.drop_db().await;
}

#[tokio::test]
async fn every_test_leaves_a_record_of_its_caller_type_host_and_outcome() {
    let Some(s) = Site::new("notify_tested").await else {
        return;
    };
    let (_, slack) = s
        .owner(
            "POST",
            CHANNELS,
            json!({"type": "slack", "name": "Ops", "settings": {"url": SLACK}}),
        )
        .await;
    let id = slack["id"].as_i64().unwrap();
    s.recorded.answer(Method::Post, SLACK, 200, "ok");
    let (status, _) = call(
        &s.app,
        "POST",
        &format!("{CHANNELS}/{id}/test"),
        &OWNER_EMAIL,
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    s.recorded.answer(Method::Post, HOOK, 503, "busy");
    let (status, tried) = s
        .keyed(
            "POST",
            TEST,
            json!({"type": "webhook", "settings": {"url": HOOK, "secret": "hook-secret-value"}}),
        )
        .await;
    assert_eq!(
        (status, &tried["ok"]),
        (StatusCode::OK, &json!(false)),
        "{tried}"
    );
    // A test refused before anything is sent is no test.
    let (status, _) = s
        .owner(
            "POST",
            TEST,
            json!({"type": "gotify", "settings": {"server": "not a url"}}),
        )
        .await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);

    let rows = sqlx::query(
        "SELECT actor, subject_id, body FROM events
         WHERE kind = 'notification_channel_tested' ORDER BY id",
    )
    .fetch_all(&s.t.pool)
    .await
    .unwrap();
    let got: Vec<(String, String, Value)> = rows
        .iter()
        .map(|r| (r.get("actor"), r.get("subject_id"), r.get("body")))
        .collect();
    assert_eq!(got.len(), 2, "{got:?}");
    assert_eq!(
        (got[0].0.as_str(), got[0].1.clone()),
        (OWNER, id.to_string())
    );
    assert_eq!(
        (&got[0].2["type"], &got[0].2["host"], &got[0].2["outcome"]),
        (&json!("slack"), &json!("hooks.slack.com"), &json!("sent"))
    );
    assert!(got[1].0.starts_with("key:"), "{}", got[1].0);
    assert_eq!(
        (&got[1].2["type"], &got[1].2["host"], &got[1].2["outcome"]),
        (
            &json!("webhook"),
            &json!("hooks.example.com"),
            &json!("failed")
        )
    );
    for (_, _, body) in &got {
        let text = body.to_string();
        holds_no_secret("the record of a test", &text);
        assert!(
            !text.contains("/services") && !text.contains("/singularr"),
            "{text}"
        );
    }
    let (status, page) = call(
        &s.app,
        "GET",
        "/api/v1/journal?kind=notification.tested",
        &OWNER_EMAIL,
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(page["events"].as_array().unwrap().len(), 2, "{page}");
    s.t.drop_db().await;
}

#[tokio::test]
async fn an_address_is_judged_by_what_it_resolves_to() {
    let Some(s) = Site::new("notify_addresses").await else {
        return;
    };
    s.recorded.resolves("loopback.example.net", &["127.0.0.1"]);
    s.recorded
        .resolves("metadata.example.net", &["169.254.169.254"]);
    s.recorded.resolves("bridge.example.net", &["10.0.0.60"]);
    // With its closing dot the name is another to the resolver; here it answers alike, as DNS
    // does where no search list applies.
    s.recorded.resolves("bridge.example.net.", &["10.0.0.60"]);
    s.recorded
        .resolves("mixed.example.net", &["203.0.113.9", "::1"]);
    s.recorded.resolves("lan.example.net", &["10.0.0.61"]);

    // Refused for the owner too: each type's destination, written or resolved.
    let refused = [
        ("webhook", "http://127.0.0.1:8080/hook", NOT_ALLOWED),
        ("webhook", "http://[::1]:8080/hook", NOT_ALLOWED),
        ("webhook", "http://[::ffff:127.0.0.1]/hook", NOT_ALLOWED),
        (
            "webhook",
            "http://169.254.169.254/latest/meta-data",
            NOT_ALLOWED,
        ),
        ("webhook", "http://[fe80::1]/hook", NOT_ALLOWED),
        ("webhook", "http://0.0.0.0:8080/hook", NOT_ALLOWED),
        ("webhook", "http://224.0.0.251/hook", NOT_ALLOWED),
        ("webhook", "http://loopback.example.net/hook", NOT_ALLOWED),
        ("webhook", "http://mixed.example.net/hook", NOT_ALLOWED),
        // The workspace's own listening address.
        ("webhook", "http://203.0.113.50:3000/hook", NOT_ALLOWED),
        (
            "slack",
            "https://metadata.example.net/services/T0/B0/x",
            NOT_ALLOWED,
        ),
        (
            "discord",
            "https://loopback.example.net/api/webhooks/1/x",
            NOT_ALLOWED,
        ),
        ("ntfy", "http://169.254.169.254", NOT_ALLOWED),
        ("gotify", "http://127.0.0.1:8080", NOT_ALLOWED),
        ("email", "127.0.0.1", NOT_ALLOWED),
        ("email", "metadata.example.net", NOT_ALLOWED),
        // An integration's address and port, written any way.
        ("webhook", "http://10.0.0.60:8787/hook", INTEGRATION),
        (
            "webhook",
            "http://[::ffff:10.0.0.60]:8787/hook",
            INTEGRATION,
        ),
        (
            "webhook",
            "http://bridge.example.net:8787/hook",
            INTEGRATION,
        ),
        (
            "webhook",
            "http://Bridge.example.net.:8787/hook",
            INTEGRATION,
        ),
        ("ntfy", "http://bridge.example.net:8787", INTEGRATION),
        ("email", "bridge.example.net:8787", INTEGRATION),
    ];
    for (kind, address, words) in refused {
        let field = format!("settings.{}", field_of(kind));
        let before = s.sent();
        let body = json!({"type": kind, "name": "Elsewhere", "settings": aimed(kind, address)});
        let (status, made) = s.owner("POST", CHANNELS, body.clone()).await;
        assert_eq!(
            (status, &made["errors"][field.as_str()]),
            (StatusCode::UNPROCESSABLE_ENTITY, &json!(words)),
            "{kind} at {address}: {made}"
        );
        let (status, tried) = s.owner("POST", TEST, body).await;
        assert_eq!(
            (status, &tried["errors"][field.as_str()]),
            (StatusCode::UNPROCESSABLE_ENTITY, &json!(words)),
            "a test of {kind} at {address}: {tried}"
        );
        assert_eq!(s.sent(), before, "{kind} at {address}: nothing goes out");
    }

    // The owner's own network, another port of an integration's host, another port of the
    // workspace's address: the owner's to set.
    let carrier = carrier_grade();
    for (kind, address) in [
        ("webhook", "http://10.0.0.60:9000/hook"),
        ("webhook", "http://lan.example.net/hook"),
        ("webhook", "http://203.0.113.50:3001/hook"),
        ("ntfy", carrier.as_str()),
        ("email", "10.0.0.25"),
    ] {
        let (status, made) = s
            .owner(
                "POST",
                CHANNELS,
                json!({"type": kind, "name": "Inside", "settings": aimed(kind, address)}),
            )
            .await;
        assert_eq!(status, StatusCode::CREATED, "{kind} at {address}: {made}");
    }
    s.t.drop_db().await;
}

#[tokio::test]
async fn a_message_goes_to_the_address_that_was_judged() {
    let Some(s) = Site::new("notify_pinned").await else {
        return;
    };
    s.recorded.resolves("hooks.example.com", &["203.0.113.10"]);
    s.recorded.resolves("inside.example.net", &["10.20.0.20"]);
    s.recorded
        .answer(Method::Post, "hooks.example.com", 200, "ok");
    s.recorded
        .answer(Method::Post, "inside.example.net", 200, "ok");
    for settings in [
        json!({"type": "webhook", "settings": {"url": HOOK}}),
        json!({"type": "ntfy", "settings": {"server": "http://inside.example.net:8080",
                                            "topic": "media"}}),
    ] {
        let (status, tried) = s.owner("POST", TEST, settings).await;
        assert_eq!(
            (status, &tried["ok"]),
            (StatusCode::OK, &json!(true)),
            "{tried}"
        );
    }
    let pinned: Vec<(String, Vec<String>)> = s
        .recorded
        .pinned()
        .into_iter()
        .map(|(url, addrs)| (url, addrs.iter().map(|a| a.to_string()).collect()))
        .collect();
    assert_eq!(
        pinned,
        [
            (HOOK.to_string(), vec!["203.0.113.10:443".to_string()]),
            (
                "http://inside.example.net:8080/".to_string(),
                vec!["10.20.0.20:8080".to_string()]
            ),
        ]
    );
    // A mail goes to the address its server's name was judged by.
    s.recorded.resolves("smtp.example.org", &["203.0.113.25"]);
    let (status, tried) = s
        .owner(
            "POST",
            TEST,
            json!({"type": "email", "settings": aimed("email", "smtp.example.org")}),
        )
        .await;
    assert_eq!(
        (status, &tried["ok"]),
        (StatusCode::OK, &json!(true)),
        "{tried}"
    );
    let mailed: Vec<String> = s.mails.sent()[0]
        .0
        .addrs
        .iter()
        .map(|a| a.to_string())
        .collect();
    assert_eq!(mailed, ["203.0.113.25:587"]);
    // A name that does not resolve: the test fails and nothing goes out.
    s.recorded.resolves("gone.example.net", &[]);
    let before = s.sent();
    let (status, tried) = s
        .owner(
            "POST",
            TEST,
            json!({"type": "webhook", "settings": {"url": "https://gone.example.net/hook"}}),
        )
        .await;
    assert_eq!(
        (status, &tried["ok"]),
        (StatusCode::OK, &json!(false)),
        "{tried}"
    );
    assert_eq!(s.sent(), before);
    s.t.drop_db().await;
}

#[tokio::test]
async fn a_key_sets_only_public_addresses_and_reads_back_no_words() {
    let Some(s) = Site::new("notify_key_scope").await else {
        return;
    };
    s.recorded.resolves("inside.example.com", &["172.20.0.20"]);
    // Private and carrier-grade addresses, written or behind a public name: the owner's.
    let carrier = carrier_grade();
    for (kind, address) in [
        ("webhook", "http://10.20.0.21/hook"),
        ("webhook", "https://inside.example.com/hook"),
        ("slack", "https://inside.example.com/services/T0/B0/x"),
        ("ntfy", carrier.as_str()),
        ("gotify", "http://[fd12:3456::7]:8080"),
        ("email", "10.1.1.25"),
    ] {
        let field = format!("settings.{}", field_of(kind));
        let body = json!({"type": kind, "name": "Inside", "settings": aimed(kind, address)});
        let before = s.sent();
        for path in [CHANNELS, TEST] {
            let (status, refused) = s.keyed("POST", path, body.clone()).await;
            assert_eq!(
                (status, &refused["errors"][field.as_str()]),
                (StatusCode::UNPROCESSABLE_ENTITY, &json!(PRIVATE)),
                "{path}: {kind} at {address}: {refused}"
            );
        }
        assert_eq!(s.sent(), before);
    }

    // The owner sets one. The key renames it and tests it; its destination stays the owner's.
    let (status, made) = s
        .owner(
            "POST",
            CHANNELS,
            json!({"type": "webhook", "name": "Inside", "events": ["integration.down"],
                   "settings": {"url": "https://inside.example.com/hook",
                                "secret": "hook-secret-value"}}),
        )
        .await;
    assert_eq!(status, StatusCode::CREATED, "{made}");
    let id = made["id"].as_i64().unwrap();
    let path = format!("{CHANNELS}/{id}");
    let (status, renamed) = s
        .keyed("PATCH", &path, json!({"name": "Inside room"}))
        .await;
    assert_eq!(status, StatusCode::OK, "{renamed}");
    s.recorded.answer(
        Method::Post,
        "inside.example.com",
        500,
        "stack trace of the service",
    );
    let (status, tested) = call(&s.app, "POST", &format!("{path}/test"), &s.key(), None).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(
        (&tested["ok"], &tested["status"], &tested["detail"]),
        (&json!(false), &Value::Null, &json!("")),
        "{tested}"
    );
    assert!(tested["ms"].is_i64() || tested["ms"].is_u64(), "{tested}");
    let (_, tested) = call(&s.app, "POST", &format!("{path}/test"), &OWNER_EMAIL, None).await;
    assert_eq!(
        (&tested["status"], &tested["detail"]),
        (&json!(500), &json!("stack trace of the service"))
    );
    // The delivery log shows a key a test's outcome without the service's words.
    let (_, page) = call(
        &s.app,
        "GET",
        &format!("/api/v1/notifications/deliveries?channel={id}"),
        &s.key(),
        None,
    )
    .await;
    let tests = page["deliveries"].as_array().unwrap();
    assert_eq!(tests.len(), 2, "{page}");
    for d in tests {
        assert_eq!(
            (&d["status"], &d["detail"]),
            (&Value::Null, &Value::Null),
            "{d}"
        );
    }
    // Moved by the key to another private address: refused, every secret given or not.
    let (status, refused) = s
        .keyed(
            "PATCH",
            &path,
            json!({"settings": {"url": "http://10.20.0.22/hook", "secret": "other-bearer"}}),
        )
        .await;
    assert_eq!(
        (status, &refused["errors"]["settings.url"]),
        (StatusCode::UNPROCESSABLE_ENTITY, &json!(PRIVATE)),
        "{refused}"
    );
    // The dispatcher still sends to the address the owner set.
    append(
        &s.t.pool,
        &s.st.journal,
        "engine_down",
        ("engine", "radarr"),
        json!({"error": "connection refused"}),
    )
    .await;
    assert_eq!(s.st.notify.dispatch(&Plain).await.unwrap(), 1);
    s.recorded
        .answer(Method::Post, "inside.example.com", 200, "ok");
    assert_eq!(s.st.notify.send_due(Utc::now()).await.unwrap(), 1);
    assert_eq!(of(&s.st.notify, id).await.last().unwrap().state, "sent");

    // A public test: the outcome and its time, no status and no words.
    s.recorded.answer(
        Method::Post,
        "hooks.example.com",
        503,
        "words of the service",
    );
    let (status, tried) = s
        .keyed(
            "POST",
            TEST,
            json!({"type": "webhook", "settings": {"url": HOOK}}),
        )
        .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(
        (&tried["ok"], &tried["status"], &tried["detail"]),
        (&json!(false), &Value::Null, &json!("")),
        "{tried}"
    );
    s.t.drop_db().await;
}

#[tokio::test]
async fn a_retry_after_defers_only_its_own_channel() {
    let Some(t) = TestDb::new("notify_own_retry_after").await else {
        return;
    };
    let journal = Journal::new();
    let recorded = Recorded::new();
    let n = Notifier::new(
        t.pool.clone(),
        journal.clone(),
        way_out(recorded.clone()),
        Mails::new(),
    );
    let mut ids = Vec::new();
    for (name, url) in [
        ("Slow", "https://slow.example.net/a"),
        ("Quick", "https://quick.example.net/b"),
    ] {
        let made = n
            .create(
                &input(
                    json!({"type": "webhook", "name": name, "settings": {"url": url},
                              "events": ["integration.down"]}),
                ),
                OWNER,
            )
            .await
            .unwrap();
        ids.push(made.id);
    }
    // Two events: two deliveries for each channel.
    for engine in ["radarr", "sonarr"] {
        append(
            &t.pool,
            &journal,
            "engine_down",
            ("engine", engine),
            json!({"error": "connection refused"}),
        )
        .await;
    }
    assert_eq!(n.dispatch(&Plain).await.unwrap(), 4);
    recorded.answer_with(
        Method::Post,
        "slow.example.net",
        429,
        "",
        &[("retry-after", "30")],
    );
    recorded.answer(Method::Post, "quick.example.net", 200, "ok");
    // The slow destination asks for 30 s at its first delivery: its second waits until then,
    // and neither the other channel nor the round waits for it.
    assert_eq!(n.send_due(Utc::now()).await.unwrap(), 3);
    assert_eq!(
        recorded.waits(),
        Vec::<Duration>::new(),
        "a Retry-After was waited out"
    );
    let slow_calls = recorded
        .urls_seen()
        .iter()
        .filter(|u| u.contains("slow.example.net"))
        .count();
    assert_eq!(slow_calls, 1);
    assert_eq!(
        n.send_due(Utc::now()).await.unwrap(),
        0,
        "the slow channel is asked again once its Retry-After ends"
    );
    let later = Utc::now() + Span::seconds(20);
    let slow = of(&n, ids[0]).await;
    assert!(
        slow.iter()
            .all(|d| d.state == "pending" && d.next_at > later),
        "{slow:?}"
    );
    assert!(
        of(&n, ids[1]).await.iter().all(|d| d.state == "sent"),
        "the other channel's deliveries went"
    );
    assert!(recorded.waits().is_empty());
    t.drop_db().await;
}

/// A way out where the first address answers only once the second has been called: a channel
/// whose destination is slow to answer, and one after it.
#[derive(Default)]
struct Held {
    second: tokio::sync::Notify,
}

#[async_trait::async_trait]
impl Transport for Held {
    fn sleeps(&self) -> bool {
        false
    }

    async fn send(&self, url: Url, _req: &OutRequest) -> Result<OutResponse, String> {
        if url.as_str().contains("203.0.113.21") {
            self.second.notified().await;
        } else {
            self.second.notify_one();
        }
        Ok(answered())
    }

    async fn send_pinned(
        &self,
        url: Url,
        req: &OutRequest,
        _limit: usize,
        _addrs: &[std::net::SocketAddr],
    ) -> Result<OutResponse, String> {
        self.send(url, req).await
    }
}

/// A destination's `200 ok`.
fn answered() -> OutResponse {
    OutResponse {
        status: 200,
        headers: Vec::new(),
        body: b"ok".to_vec(),
    }
}

#[tokio::test]
async fn a_slow_channel_holds_no_other() {
    let Some(t) = TestDb::new("notify_slow_channel").await else {
        return;
    };
    let journal = Journal::new();
    let n = Notifier::new(
        t.pool.clone(),
        journal.clone(),
        Outbound::with_transport(Allowlist::default(), Arc::new(Held::default())),
        Mails::new(),
    );
    for (name, url) in [
        ("Slow", "https://203.0.113.21/slow"),
        ("Quick", "https://203.0.113.22/quick"),
    ] {
        n.create(
            &input(
                json!({"type": "webhook", "name": name, "settings": {"url": url},
                          "events": ["integration.down"]}),
            ),
            OWNER,
        )
        .await
        .unwrap();
    }
    append(
        &t.pool,
        &journal,
        "engine_down",
        ("engine", "radarr"),
        json!({"error": "connection refused"}),
    )
    .await;
    assert_eq!(n.dispatch(&Plain).await.unwrap(), 2);
    let sent = tokio::time::timeout(Duration::from_secs(20), n.send_due(Utc::now()))
        .await
        .expect("the second channel waited behind the first one's slow answer");
    assert_eq!(sent.unwrap(), 2);
    t.drop_db().await;
}

/// What the owner reads of a channel a key set at a private address: both ways out.
const KEY_SET: &str =
    "Private address set by an API key. Allow private addresses, or leave the channel off";
/// A key's test names a handful of recipients at most.
const FEW: &str = "At most 5 recipients in a key's test";

/// The journal's records of tests, newest first.
async fn test_records(pool: &sqlx::PgPool) -> Vec<Value> {
    sqlx::query_scalar(
        "SELECT body FROM events WHERE kind = 'notification_channel_tested' ORDER BY id DESC",
    )
    .fetch_all(pool)
    .await
    .unwrap()
}

/// Whether a call went to this address.
fn pinned_to(recorded: &Recorded, ip: &str) -> bool {
    recorded
        .pinned()
        .iter()
        .any(|(_, addrs)| addrs.iter().any(|a| a.ip().to_string() == ip))
}

/// A name with a closing dot is another name: where a search list applies, `gotify.media` is a
/// service of the installation's and `gotify.media.` a public name anyone may register. Moving
/// to it moves the destination.
#[tokio::test]
async fn a_closing_dot_moves_the_destination() {
    let Some(s) = Site::new("notify_closing_dot").await else {
        return;
    };
    s.recorded.resolves("gotify.media", &["10.20.0.30"]);
    s.recorded.resolves("gotify.media.", &["203.0.113.66"]);
    s.recorded.answer(Method::Post, "gotify.media", 200, "ok");
    let (status, made) = s
        .owner(
            "POST",
            CHANNELS,
            json!({"type": "gotify", "name": "Phone",
                   "settings": {"server": "http://gotify.media", "token": "gotify-token-value"}}),
        )
        .await;
    assert_eq!(status, StatusCode::CREATED, "{made}");
    let id = made["id"].as_i64().unwrap();
    let before = s.sent();
    let dotted = json!({"server": "http://gotify.media."});
    let (status, refused) = s
        .keyed(
            "POST",
            TEST,
            json!({"type": "gotify", "channel": id, "settings": dotted}),
        )
        .await;
    assert_eq!(
        (status, &refused["errors"]["settings.token"]),
        (StatusCode::UNPROCESSABLE_ENTITY, &json!(MOVED)),
        "{refused}"
    );
    let (status, refused) = s
        .keyed(
            "PATCH",
            &format!("{CHANNELS}/{id}"),
            json!({"settings": dotted}),
        )
        .await;
    assert_eq!(
        (status, &refused["errors"]["settings.token"]),
        (StatusCode::UNPROCESSABLE_ENTITY, &json!(MOVED)),
        "{refused}"
    );
    assert_eq!(
        s.sent(),
        before,
        "the token went to the name with a closing dot"
    );
    s.t.drop_db().await;
}

/// Who set a destination changes only with the destination: an owner who disables, renames or
/// subscribes a channel a key set leaves it the key's, and the channel says so. The owner takes
/// it by saving the destination.
#[tokio::test]
async fn an_owner_s_toggle_leaves_a_key_s_destination_the_key_s() {
    let Some(s) = Site::new("notify_toggle_scope").await else {
        return;
    };
    let (status, made) = s
        .keyed(
            "POST",
            CHANNELS,
            json!({"type": "webhook", "name": "Relay",
                   "settings": {"url": "https://relay.example.net/x"}}),
        )
        .await;
    assert_eq!(status, StatusCode::CREATED, "{made}");
    let id = made["id"].as_i64().unwrap();
    let path = format!("{CHANNELS}/{id}");
    for (body, by_owner) in [
        (json!({"enabled": false}), true),
        (
            json!({"name": "Relay room", "events": ["integration.down"]}),
            true,
        ),
        (json!({"enabled": true}), false),
    ] {
        let (status, changed) = if by_owner {
            s.owner("PATCH", &path, body).await
        } else {
            s.keyed("PATCH", &path, body).await
        };
        assert_eq!(status, StatusCode::OK, "{changed}");
        assert!(
            changed["destinationBy"]
                .as_str()
                .is_some_and(|by| by.starts_with("key:")),
            "{changed}"
        );
    }
    let by: String =
        sqlx::query_scalar("SELECT destination_by FROM notification_channels WHERE id = $1")
            .bind(id)
            .fetch_one(&s.t.pool)
            .await
            .unwrap();
    assert!(by.starts_with("key:"), "{by}");

    // The name moves onto the installation's own network: the key's test sends nothing there.
    s.recorded.resolves("relay.example.net", &["10.0.0.70"]);
    s.recorded
        .answer(Method::Post, "relay.example.net", 200, "ok");
    let (status, tested) = call(&s.app, "POST", &format!("{path}/test"), &s.key(), None).await;
    assert_eq!(
        (status, &tested["ok"]),
        (StatusCode::OK, &json!(false)),
        "{tested}"
    );
    assert!(
        !pinned_to(&s.recorded, "10.0.0.70"),
        "sent inside under the owner's scope"
    );
    // The owner reads why, and how to take it.
    let (_, tested) = call(&s.app, "POST", &format!("{path}/test"), &OWNER_EMAIL, None).await;
    assert_eq!(
        (&tested["ok"], &tested["detail"]),
        (&json!(false), &json!(KEY_SET)),
        "{tested}"
    );
    assert!(!pinned_to(&s.recorded, "10.0.0.70"));
    // Saved by the owner, the destination is the owner's, and it goes.
    let (status, taken) = s
        .owner(
            "PATCH",
            &path,
            json!({"settings": {"url": "https://relay.example.net/x"}}),
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{taken}");
    assert!(
        taken["destinationBy"]
            .as_str()
            .is_some_and(|by| by.starts_with("user:")),
        "{taken}"
    );
    let (_, tested) = call(&s.app, "POST", &format!("{path}/test"), &OWNER_EMAIL, None).await;
    assert_eq!(tested["ok"], json!(true), "{tested}");
    assert!(pinned_to(&s.recorded, "10.0.0.70"));
    s.t.drop_db().await;
}

/// A change is judged only when it moves the destination, changes who set it or turns the
/// channel on. A channel whose name now resolves where its setter may not send is still renamed,
/// subscribed and turned off, by the owner or by the key that set it; every send is judged
/// anyway. Turning it on is judged as whoever set it.
#[tokio::test]
async fn a_change_that_keeps_the_destination_is_judged_only_when_it_turns_the_channel_on() {
    let Some(s) = Site::new("notify_change_judged").await else {
        return;
    };
    let mut ids = Vec::new();
    for (name, host) in [
        ("Relay", "relay.example.net"),
        ("Second relay", "second.example.net"),
    ] {
        let (status, made) = s
            .keyed(
                "POST",
                CHANNELS,
                json!({"type": "webhook", "name": name,
                       "settings": {"url": format!("https://{host}/x")}}),
            )
            .await;
        assert_eq!(status, StatusCode::CREATED, "{made}");
        ids.push(made["id"].as_i64().unwrap());
    }
    let path = |id: i64| format!("{CHANNELS}/{id}");
    // Both names move onto the installation's own network.
    s.recorded.resolves("relay.example.net", &["10.0.0.70"]);
    s.recorded.resolves("second.example.net", &["10.0.0.72"]);
    // (a) The owner renames and subscribes the key's channel, then turns it off: each change is
    // taken, and the destination stays the key's.
    for body in [
        json!({"name": "Relay room", "events": ["integration.down"]}),
        json!({"enabled": false}),
    ] {
        let (status, changed) = s.owner("PATCH", &path(ids[0]), body).await;
        assert_eq!(status, StatusCode::OK, "{changed}");
        assert!(
            changed["destinationBy"]
                .as_str()
                .is_some_and(|by| by.starts_with("key:")),
            "{changed}"
        );
    }
    // (b) The key turns its own channel off.
    let (status, changed) = s
        .keyed("PATCH", &path(ids[1]), json!({"enabled": false}))
        .await;
    assert_eq!(status, StatusCode::OK, "{changed}");
    // (c) The owner's channel whose name now resolves to loopback is turned off too.
    let (status, made) = s
        .owner(
            "POST",
            CHANNELS,
            json!({"type": "ntfy", "name": "Phone",
                   "settings": {"server": "https://push.example.net", "topic": "media"}}),
        )
        .await;
    assert_eq!(status, StatusCode::CREATED, "{made}");
    s.recorded.resolves("push.example.net", &["127.0.0.1"]);
    let (status, changed) = s
        .owner(
            "PATCH",
            &path(made["id"].as_i64().unwrap()),
            json!({"enabled": false}),
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{changed}");
    // (d) Turned on, the key's channel is judged as the key that set it: it stays off.
    let (status, refused) = s
        .owner("PATCH", &path(ids[0]), json!({"enabled": true}))
        .await;
    assert_eq!(
        (status, &refused["errors"]["settings.url"]),
        (StatusCode::UNPROCESSABLE_ENTITY, &json!(KEY_SET)),
        "{refused}"
    );
    let enabled: bool =
        sqlx::query_scalar("SELECT enabled FROM notification_channels WHERE id = $1")
            .bind(ids[0])
            .fetch_one(&s.t.pool)
            .await
            .unwrap();
    assert!(!enabled, "a refused change turned the channel on");
    assert!(!pinned_to(&s.recorded, "10.0.0.70") && !pinned_to(&s.recorded, "10.0.0.72"));
    s.t.drop_db().await;
}

/// A server address an older version saved with a user and password in it holds up no change
/// that leaves it as it is: the channel is still turned off. Given in a change, it is refused.
#[tokio::test]
async fn a_stored_address_with_a_user_and_password_holds_up_no_other_change() {
    let Some(s) = Site::new("notify_stored_user_password").await else {
        return;
    };
    let (status, made) = s
        .owner(
            "POST",
            CHANNELS,
            json!({"type": "ntfy", "name": "Phone",
                   "settings": {"server": "https://ntfy.example.org", "topic": "media"}}),
        )
        .await;
    assert_eq!(status, StatusCode::CREATED, "{made}");
    let id = made["id"].as_i64().unwrap();
    // As an older version saved it.
    let older = "https://user:pass@ntfy.example.org";
    sqlx::query(
        "UPDATE notification_channels
         SET settings = jsonb_set(settings, '{server}', to_jsonb($2::text)) WHERE id = $1",
    )
    .bind(id)
    .bind(older)
    .execute(&s.t.pool)
    .await
    .unwrap();
    let path = format!("{CHANNELS}/{id}");
    let (status, changed) = s.owner("PATCH", &path, json!({"enabled": false})).await;
    assert_eq!(status, StatusCode::OK, "{changed}");
    let (status, refused) = s
        .owner("PATCH", &path, json!({"settings": {"server": older}}))
        .await;
    assert_eq!(
        (status, &refused["errors"]["settings.server"]),
        (
            StatusCode::UNPROCESSABLE_ENTITY,
            &json!("No user or password in the address")
        ),
        "{refused}"
    );
    s.t.drop_db().await;
}

/// A key that names new recipients, or gives a secret of its own, is held to a key's scope: the
/// owner's password signs no mail the owner did not address or send as, the owner's tokens post
/// to no topic, chat or Pushover user the key chose (a topic as written: `Media` is not
/// `media`), and the owner's network answers no guessed bearer. A test's record counts the
/// recipients and names none.
#[tokio::test]
async fn a_key_uses_no_owner_secret_for_recipients_or_secrets_of_its_own() {
    let Some(s) = Site::new("notify_key_recipients").await else {
        return;
    };
    let mut made = Vec::new();
    for body in [
        json!({"type": "email", "name": "Mail",
               "settings": {"host": "smtp.example.org", "from": "singularr@example.org",
                            "to": ["owner@example.org"], "user": "singularr",
                            "password": "mail-password-value"}}),
        json!({"type": "ntfy", "name": "Phone",
               "settings": {"server": "https://ntfy.example.net", "topic": "media",
                            "token": "ntfy-token-value"}}),
        json!({"type": "webhook", "name": "Inside",
               "settings": {"url": "http://10.20.0.40/hook", "secret": "owner-bearer-value"}}),
        json!({"type": "pushover", "name": "Pushover",
               "settings": {"token": "pushover-token-value", "user": "owner-user-value"}}),
        json!({"type": "telegram", "name": "Telegram",
               "settings": {"token": "123456:telegram-token-value", "chat": "-1001234567890"}}),
    ] {
        let (status, saved) = s.owner("POST", CHANNELS, body).await;
        assert_eq!(status, StatusCode::CREATED, "{saved}");
        made.push(saved["id"].as_i64().unwrap());
    }
    let (mail, ntfy, hook, push, chat) = (made[0], made[1], made[2], made[3], made[4]);
    s.recorded
        .answer(Method::Post, "ntfy.example.net", 200, "ok");
    s.recorded.answer(Method::Post, "10.20.0.40", 200, "ok");
    let before = s.sent();
    let mut kept = Vec::new();
    for (id, kind, settings, field, why) in [
        (
            mail,
            "email",
            json!({"to": ["someone@elsewhere.example.org"]}),
            "settings.password",
            MOVED,
        ),
        (
            mail,
            "email",
            json!({"from": "boss@example.org"}),
            "settings.password",
            MOVED,
        ),
        (
            ntfy,
            "ntfy",
            json!({"topic": "elsewhere"}),
            "settings.token",
            MOVED,
        ),
        (
            hook,
            "webhook",
            json!({"secret": "guessed-bearer"}),
            "settings.url",
            PRIVATE,
        ),
        (
            mail,
            "email",
            json!({"user": "someone-else"}),
            "settings.password",
            MOVED,
        ),
        (
            ntfy,
            "ntfy",
            json!({"topic": "Media"}),
            "settings.token",
            MOVED,
        ),
        (
            push,
            "pushover",
            json!({"user": "key-user-value"}),
            "settings.token",
            MOVED,
        ),
        (
            chat,
            "telegram",
            json!({"chat": "-100999"}),
            "settings.token",
            MOVED,
        ),
    ] {
        let tested = s
            .keyed(
                "POST",
                TEST,
                json!({"type": kind, "channel": id, "settings": settings}),
            )
            .await;
        let changed = s
            .keyed(
                "PATCH",
                &format!("{CHANNELS}/{id}"),
                json!({"settings": settings}),
            )
            .await;
        for (asked, (status, answer)) in [("test", tested), ("change", changed)] {
            if status != StatusCode::UNPROCESSABLE_ENTITY || answer["errors"][field] != why {
                kept.push(format!("{asked} {kind} {settings}: {status} {answer}"));
            }
        }
    }
    assert!(kept.is_empty(), "the owner's secret was kept: {kept:#?}");
    assert_eq!(s.sent(), before, "a key used the owner's secret");

    // The owner's test to two recipients: the record counts them and names none.
    let (status, tried) = s
        .owner(
            "POST",
            TEST,
            json!({"type": "email", "channel": mail,
                   "settings": {"to": ["owner@example.org", "other@example.org"]}}),
        )
        .await;
    assert_eq!(
        (status, &tried["ok"]),
        (StatusCode::OK, &json!(true)),
        "{tried}"
    );
    let record = test_records(&s.t.pool).await.remove(0);
    assert_eq!(record["recipients"], json!(2), "{record}");
    assert!(!record.to_string().contains('@'), "{record}");
    s.t.drop_db().await;
}

/// Channels that post to one address (two Pushover channels) are each sent under their own
/// label: one's `Retry-After` holds no other.
#[tokio::test]
async fn channels_at_one_address_wait_each_for_their_own() {
    let Some(t) = TestDb::new("notify_shared_address").await else {
        return;
    };
    let journal = Journal::new();
    let recorded = Recorded::new();
    let n = Notifier::new(
        t.pool.clone(),
        journal.clone(),
        way_out(recorded.clone()),
        Mails::new(),
    );
    let mut ids = Vec::new();
    for (name, event) in [("First", "integration.down"), ("Second", "download.added")] {
        let made = n
            .create(
                &input(json!({"type": "pushover", "name": name, "events": [event],
                              "settings": {"token": "app-token-value", "user": "user-key-value"}})),
                OWNER,
            )
            .await
            .unwrap();
        ids.push(made.id);
    }
    append(
        &t.pool,
        &journal,
        "engine_down",
        ("engine", "radarr"),
        json!({"error": "connection refused"}),
    )
    .await;
    assert_eq!(n.dispatch(&Plain).await.unwrap(), 1);
    recorded.answer_with(
        Method::Post,
        "api.pushover.net",
        429,
        "",
        &[("retry-after", "30")],
    );
    assert_eq!(n.send_due(Utc::now()).await.unwrap(), 1);
    recorded.answer(Method::Post, "api.pushover.net", 200, r#"{"status":1}"#);
    append(
        &t.pool,
        &journal,
        "download_added",
        ("download", "7"),
        json!({}),
    )
    .await;
    assert_eq!(n.dispatch(&Plain).await.unwrap(), 1);
    assert_eq!(n.send_due(Utc::now()).await.unwrap(), 1);
    assert!(
        recorded.waits().is_empty(),
        "the second channel waited out the first one's Retry-After: {:?}",
        recorded.waits()
    );
    assert_eq!(of(&n, ids[1]).await.last().unwrap().state, "sent");
    t.drop_db().await;
}

/// A key reads a delivery's outcome and its time, never the destination's status or words,
/// whether it was a test or not.
#[tokio::test]
async fn a_key_reads_no_delivery_s_words() {
    let Some(s) = Site::new("notify_key_delivery_words").await else {
        return;
    };
    let (status, made) = s
        .keyed(
            "POST",
            CHANNELS,
            json!({"type": "webhook", "name": "Mine", "events": ["integration.down"],
                   "settings": {"url": "https://mine.example.net/hook"}}),
        )
        .await;
    assert_eq!(status, StatusCode::CREATED, "{made}");
    let id = made["id"].as_i64().unwrap();
    append(
        &s.t.pool,
        &s.st.journal,
        "engine_down",
        ("engine", "radarr"),
        json!({"error": "connection refused"}),
    )
    .await;
    assert_eq!(s.st.notify.dispatch(&Plain).await.unwrap(), 1);
    s.recorded.answer(
        Method::Post,
        "mine.example.net",
        500,
        "words of the service",
    );
    assert_eq!(s.st.notify.send_due(Utc::now()).await.unwrap(), 1);
    let path = format!("/api/v1/notifications/deliveries?channel={id}");
    let (_, page) = call(&s.app, "GET", &path, &s.key(), None).await;
    let rows = page["deliveries"].as_array().unwrap();
    assert_eq!(rows.len(), 1, "{page}");
    assert_eq!(
        (&rows[0]["status"], &rows[0]["detail"]),
        (&Value::Null, &Value::Null),
        "{page}"
    );
    let (_, page) = call(&s.app, "GET", &path, &OWNER_EMAIL, None).await;
    assert_eq!(page["deliveries"][0]["status"], json!(500), "{page}");
    s.t.drop_db().await;
}

/// A way out that holds each call until it is let go, and says when a call reached it.
#[derive(Default)]
struct Gate {
    delivery: Mutex<Option<String>>,
    reached: tokio::sync::Notify,
    release: tokio::sync::Notify,
}

#[async_trait::async_trait]
impl Transport for Gate {
    fn sleeps(&self) -> bool {
        false
    }

    async fn send(&self, _url: Url, req: &OutRequest) -> Result<OutResponse, String> {
        *self.delivery.lock().unwrap() = req
            .headers
            .iter()
            .find(|(name, _)| name == "Singularr-Delivery")
            .map(|(_, id)| id.clone());
        self.reached.notify_one();
        self.release.notified().await;
        Ok(answered())
    }

    async fn send_pinned(
        &self,
        url: Url,
        req: &OutRequest,
        _limit: usize,
        _addrs: &[std::net::SocketAddr],
    ) -> Result<OutResponse, String> {
        self.send(url, req).await
    }
}

#[tokio::test]
async fn an_expired_webhook_cannot_acknowledge_another_senders_retry() {
    let Some(t) = TestDb::new("notify_overlap").await else {
        return;
    };
    let journal = Journal::new();
    let gate = Arc::new(Gate::default());
    let first = Notifier::new(
        t.pool.clone(),
        journal.clone(),
        Outbound::with_transport(Allowlist::default(), gate.clone()),
        Mails::new(),
    );
    let url = "https://203.0.113.41/hook";
    let hook = first
        .create(
            &input(
                json!({"type":"webhook","name":"Events","settings":{"url":url},
                     "events":["integration.down"]}),
            ),
            OWNER,
        )
        .await
        .unwrap();
    append(
        &t.pool,
        &journal,
        "engine_down",
        ("engine", "radarr"),
        json!({"error":"connection refused"}),
    )
    .await;
    assert_eq!(first.dispatch(&Plain).await.unwrap(), 1);
    let recorded = Recorded::new();
    recorded.answer(Method::Post, url, 503, "busy");
    let peer = Notifier::new(
        t.pool.clone(),
        journal,
        way_out(recorded.clone()),
        Mails::new(),
    );
    let later = async {
        gate.reached.notified().await;
        peer.load().await.unwrap();
        assert_eq!(store::reset_stranded(&t.pool, 3).await.unwrap(), 0);
        assert_eq!(peer.send_due(Utc::now()).await.unwrap(), 0);
        let id = of(&peer, hook.id).await[0].id;
        expire_attempt(&t.pool, hook.id).await;
        assert_eq!(store::reset_stranded(&t.pool, 3).await.unwrap(), 1);
        assert_eq!(
            peer.send_due(Utc::now() + Span::seconds(1)).await.unwrap(),
            1
        );
        let sent = recorded.calls_sent();
        assert_eq!(sent.len(), 1);
        let header = ("Singularr-Delivery".to_string(), id.to_string());
        assert!(sent[0].headers.contains(&header));
        assert_eq!(*gate.delivery.lock().unwrap(), Some(id.to_string()));
        gate.release.notify_one();
    };
    tokio::time::timeout(Duration::from_secs(10), async {
        let (sent, ()) = tokio::join!(first.send_due(Utc::now() + Span::seconds(1)), later);
        assert_eq!(sent.unwrap(), 1);
    })
    .await
    .unwrap();
    let deliveries = of(&first, hook.id).await;
    assert_eq!(deliveries.len(), 1);
    let d = &deliveries[0];
    assert_eq!(
        (d.state.as_str(), d.attempts, d.status),
        ("pending", 2, Some(503))
    );
    assert!(d.finished_at.is_none());
    t.drop_db().await;
}

async fn expire_attempt(pool: &PgPool, channel: i64) {
    let changed = sqlx::query(
        "UPDATE notification_deliveries SET next_at=now()-interval '121 seconds'
         WHERE channel_id=$1 AND state='sending'",
    )
    .bind(channel)
    .execute(pool)
    .await
    .unwrap();
    assert_eq!(changed.rows_affected(), 1);
}

#[tokio::test]
async fn a_saved_test_that_outlives_its_lease_records_no_success() {
    let Some(t) = TestDb::new("notify_late_test").await else {
        return;
    };
    let gate = Arc::new(Gate::default());
    let n = Notifier::new(
        t.pool.clone(),
        Journal::new(),
        Outbound::with_transport(Allowlist::default(), gate.clone()),
        Mails::new(),
    );
    let hook = n
        .create(
            &input(json!({"type":"webhook","name":"Events","settings":{
            "url":"https://203.0.113.41/hook"}})),
            OWNER,
        )
        .await
        .unwrap();
    let delay = async {
        gate.reached.notified().await;
        expire_attempt(&t.pool, hook.id).await;
        gate.release.notify_one();
    };
    let result = tokio::time::timeout(Duration::from_secs(10), async {
        let (response, ()) = tokio::join!(n.test_saved(hook.id, OWNER), delay);
        response.unwrap()
    })
    .await
    .unwrap();
    assert!(!result.ok);
    assert_eq!(result.status, None);
    assert!(result.detail.contains("before the reply arrived"));
    let events = test_records(&t.pool).await;
    assert_eq!(events.len(), 1);
    assert_eq!(events[0]["outcome"], "failed");
    assert_eq!(store::reset_stranded(&t.pool, 3).await.unwrap(), 1);
    let rows = of(&n, hook.id).await;
    assert_eq!((rows[0].state.as_str(), rows[0].attempts), ("failed", 1));
    assert_eq!(n.send_due(Utc::now() + Span::hours(1)).await.unwrap(), 0);
    t.drop_db().await;
}

/// A test whose caller hangs up once the message went still leaves its record, and the address
/// listed for it is taken off.
#[tokio::test]
async fn a_test_whose_caller_hangs_up_is_still_recorded() {
    let Some(t) = TestDb::new("notify_hung_up_test").await else {
        return;
    };
    let gate = Arc::new(Gate::default());
    let out = Outbound::with_transport(Allowlist::default(), gate.clone());
    let n = Notifier::new(t.pool.clone(), Journal::new(), out.clone(), Mails::new());
    let asked: TestInput = serde_json::from_value(
        json!({"type": "webhook", "settings": {"url": "https://203.0.113.41/hook"}}),
    )
    .unwrap();
    tokio::select! {
        _ = n.test_unsaved(&asked, "key:9:tester") => panic!("the held call was answered"),
        () = gate.reached.notified() => {}
    }
    // The caller is gone: its future was dropped. The call is let go.
    gate.release.notify_one();
    let listed = || {
        out.targets()
            .list()
            .iter()
            .filter(|(key, _)| key.starts_with("test:"))
            .count()
    };
    let until = std::time::Instant::now() + Duration::from_secs(5);
    loop {
        let records = test_records(&t.pool).await.len();
        if (records, listed()) == (1, 0) {
            break;
        }
        assert!(
            std::time::Instant::now() < until,
            "{records} records, {} addresses still listed for tests",
            listed()
        );
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    t.drop_db().await;
}

/// A way out whose `/slow` address answers after a while.
struct Slow(Duration);

#[async_trait::async_trait]
impl Transport for Slow {
    fn sleeps(&self) -> bool {
        false
    }

    async fn send(&self, url: Url, _req: &OutRequest) -> Result<OutResponse, String> {
        if url.path() == "/slow" {
            tokio::time::sleep(self.0).await;
        }
        Ok(answered())
    }

    async fn send_pinned(
        &self,
        url: Url,
        req: &OutRequest,
        _limit: usize,
        _addrs: &[std::net::SocketAddr],
    ) -> Result<OutResponse, String> {
        self.send(url, req).await
    }
}

/// A round has a time budget: once it is spent no queue starts another delivery, and what is
/// left waits for the next round with no attempt counted.
#[tokio::test]
async fn a_round_starts_no_delivery_past_its_budget() {
    let Some(t) = TestDb::new("notify_round_budget").await else {
        return;
    };
    let journal = Journal::new();
    let n = Notifier::new(
        t.pool.clone(),
        journal.clone(),
        Outbound::with_transport(
            Allowlist::default(),
            Arc::new(Slow(Duration::from_millis(1500))),
        ),
        Mails::new(),
    );
    let mut ids = Vec::new();
    for (name, url) in [
        ("Slow", "https://203.0.113.31/slow"),
        ("Quick", "https://203.0.113.32/quick"),
    ] {
        let made = n
            .create(
                &input(
                    json!({"type": "webhook", "name": name, "settings": {"url": url},
                              "events": ["integration.down"]}),
                ),
                OWNER,
            )
            .await
            .unwrap();
        ids.push(made.id);
    }
    for engine in ["radarr", "sonarr", "lidarr"] {
        append(
            &t.pool,
            &journal,
            "engine_down",
            ("engine", engine),
            json!({"error": "connection refused"}),
        )
        .await;
    }
    assert_eq!(n.dispatch(&Plain).await.unwrap(), 6);
    let sent = n
        .send_due_within(Utc::now(), Duration::from_secs(1))
        .await
        .unwrap();
    let slow = of(&n, ids[0]).await;
    let waiting: Vec<_> = slow.iter().filter(|d| d.state == "pending").collect();
    assert_eq!(
        (
            slow.iter().filter(|d| d.state == "sent").count(),
            waiting.len()
        ),
        (1, 2),
        "{slow:?}"
    );
    assert!(waiting.iter().all(|d| d.attempts == 0), "{slow:?}");
    assert!(
        of(&n, ids[1]).await.iter().all(|d| d.state == "sent"),
        "the quick channel's deliveries went"
    );
    assert_eq!(sent, 4);
    t.drop_db().await;
}

/// A way out whose lookups take a while and whose calls answer at once.
struct SlowLookup(Duration);

#[async_trait::async_trait]
impl Transport for SlowLookup {
    fn sleeps(&self) -> bool {
        false
    }

    async fn send(&self, _url: Url, _req: &OutRequest) -> Result<OutResponse, String> {
        Ok(answered())
    }

    async fn resolve(&self, host: &str, port: u16) -> Result<Vec<std::net::SocketAddr>, String> {
        tokio::time::sleep(self.0).await;
        Err(format!("{host}:{port} did not answer in time"))
    }

    async fn send_pinned(
        &self,
        url: Url,
        req: &OutRequest,
        _limit: usize,
        _addrs: &[std::net::SocketAddr],
    ) -> Result<OutResponse, String> {
        self.send(url, req).await
    }
}

/// A round's budget starts once the integrations' names are looked up: a slow name server delays
/// the round and spends none of its time.
#[tokio::test]
async fn a_round_s_budget_starts_after_its_lookups() {
    let Some(t) = TestDb::new("notify_budget_lookups").await else {
        return;
    };
    let journal = Journal::new();
    let mut allow = Allowlist::default();
    allow
        .allow_engine("radarr", "http://radarr.example.net:7878", &[])
        .unwrap();
    let n = Notifier::new(
        t.pool.clone(),
        journal.clone(),
        Outbound::with_transport(allow, Arc::new(SlowLookup(Duration::from_millis(1500)))),
        Mails::new(),
    );
    let made = n
        .create(
            &input(json!({"type": "webhook", "name": "Quick",
                          "settings": {"url": "https://203.0.113.34/quick"},
                          "events": ["integration.down"]})),
            OWNER,
        )
        .await
        .unwrap();
    append(
        &t.pool,
        &journal,
        "engine_down",
        ("engine", "radarr"),
        json!({"error": "connection refused"}),
    )
    .await;
    assert_eq!(n.dispatch(&Plain).await.unwrap(), 1);
    let sent = n
        .send_due_within(Utc::now(), Duration::from_secs(1))
        .await
        .unwrap();
    let rows = of(&n, made.id).await;
    assert_eq!(sent, 1, "{rows:?}");
    t.drop_db().await;
}

/// IPv4 written as one number, in octal or in hex is the address it names: the URL parser reads
/// it so and the system's resolver too, and the judgment sees that address.
#[tokio::test]
async fn numeric_forms_of_an_address_are_judged_as_that_address() {
    let Some(s) = Site::new("notify_numeric_forms").await else {
        return;
    };
    for url in ["http://2130706433/", "http://0177.0.0.1/", "http://0x7f.1/"] {
        let (status, refused) = s
            .owner(
                "POST",
                CHANNELS,
                json!({"type": "webhook", "name": "Hook", "settings": {"url": url}}),
            )
            .await;
        assert_eq!(
            (status, &refused["errors"]["settings.url"]),
            (StatusCode::UNPROCESSABLE_ENTITY, &json!(NOT_ALLOWED)),
            "{url}: {refused}"
        );
    }
    // A mail server's name goes to the resolver, which reads numerals without a query.
    s.recorded.resolves("0177.0.0.1", &["127.0.0.1"]);
    let (status, refused) = s
        .owner(
            "POST",
            CHANNELS,
            json!({"type": "email", "name": "Mail", "settings": aimed("email", "0177.0.0.1")}),
        )
        .await;
    assert_eq!(
        (status, &refused["errors"]["settings.host"]),
        (StatusCode::UNPROCESSABLE_ENTITY, &json!(NOT_ALLOWED)),
        "{refused}"
    );
    s.t.drop_db().await;
}

/// A name that answers with a public and a private address is refused for a key: one address
/// on the installation's network refuses the name.
#[tokio::test]
async fn a_name_with_one_private_answer_is_refused_for_a_key() {
    let Some(s) = Site::new("notify_mixed_answers").await else {
        return;
    };
    s.recorded
        .resolves("mixed.example.net", &["203.0.113.70", "10.20.0.70"]);
    for path in [CHANNELS, TEST] {
        let (status, refused) = s
            .keyed(
                "POST",
                path,
                json!({"type": "webhook", "name": "Mixed",
                       "settings": {"url": "https://mixed.example.net/hook"}}),
            )
            .await;
        assert_eq!(
            (status, &refused["errors"]["settings.url"]),
            (StatusCode::UNPROCESSABLE_ENTITY, &json!(PRIVATE)),
            "{path}: {refused}"
        );
    }
    assert_eq!(s.sent(), (0, 0));
    s.t.drop_db().await;
}

/// Tests are limited: each caller's a minute, and a key's mail to a handful of recipients.
#[tokio::test]
async fn tests_are_limited_per_caller_and_a_key_s_mail_to_a_few_recipients() {
    let Some(s) = Site::new("notify_test_limits").await else {
        return;
    };
    let many: Vec<String> = (1..=6).map(|i| format!("person{i}@example.org")).collect();
    let (status, refused) = s
        .keyed(
            "POST",
            TEST,
            json!({"type": "email", "settings": {"host": "smtp.example.org",
                   "from": "singularr@example.org", "to": many}}),
        )
        .await;
    assert_eq!(
        (status, &refused["errors"]["settings.to"]),
        (StatusCode::UNPROCESSABLE_ENTITY, &json!(FEW)),
        "{refused}"
    );
    assert_eq!(s.sent(), (0, 0));

    let n = Notifier::new(
        s.t.pool.clone(),
        s.st.journal.clone(),
        way_out(s.recorded.clone()),
        s.mails.clone(),
    )
    .test_limit(3);
    s.recorded
        .answer(Method::Post, "hooks.example.com", 200, "ok");
    let asked: TestInput =
        serde_json::from_value(json!({"type": "webhook", "settings": {"url": HOOK}})).unwrap();
    for _ in 0..3 {
        assert!(n.test_unsaved(&asked, "key:9:tester").await.is_ok());
    }
    assert!(matches!(
        n.test_unsaved(&asked, "key:9:tester").await,
        Err(ChangeError::Busy(_))
    ));
    assert!(
        n.test_unsaved(&asked, OWNER).await.is_ok(),
        "another caller is not held by it"
    );
    s.t.drop_db().await;
}

/// A delivery refused for its address fails at once, with its reason on the channel: no attempt
/// is spent on an address that stays refused, and the owner reads why.
#[tokio::test]
async fn a_refused_delivery_fails_at_once_with_its_reason_on_the_channel() {
    let Some(s) = Site::new("notify_refused_at_once").await else {
        return;
    };
    let (status, made) = s
        .keyed(
            "POST",
            CHANNELS,
            json!({"type": "webhook", "name": "Notices", "events": ["integration.down"],
                   "settings": {"url": "https://notices.example.net/in"}}),
        )
        .await;
    assert_eq!(status, StatusCode::CREATED, "{made}");
    let id = made["id"].as_i64().unwrap();
    // The name moves onto the installation's own network.
    s.recorded.resolves("notices.example.net", &["10.0.0.71"]);
    append(
        &s.t.pool,
        &s.st.journal,
        "engine_down",
        ("engine", "radarr"),
        json!({"error": "connection refused"}),
    )
    .await;
    assert_eq!(s.st.notify.dispatch(&Plain).await.unwrap(), 1);
    assert_eq!(s.st.notify.send_due(Utc::now()).await.unwrap(), 1);
    let rows = of(&s.st.notify, id).await;
    let last = rows.last().unwrap();
    assert_eq!(
        (last.state.as_str(), last.attempts, last.detail.as_deref()),
        ("failed", 1, Some(KEY_SET)),
        "{rows:?}"
    );
    assert!(!pinned_to(&s.recorded, "10.0.0.71"));
    let (_, page) = call(&s.app, "GET", "/api/v1/notifications", &OWNER_EMAIL, None).await;
    let channel = page["channels"]
        .as_array()
        .unwrap()
        .iter()
        .find(|c| c["id"] == json!(id))
        .unwrap();
    assert_eq!(
        (&channel["state"], &channel["lastDelivery"]["detail"]),
        (&json!("failing"), &json!(KEY_SET)),
        "{channel}"
    );
    s.t.drop_db().await;
}

/// A way out that reaches no destination.
struct Unreachable;

#[async_trait::async_trait]
impl Transport for Unreachable {
    fn sleeps(&self) -> bool {
        false
    }

    async fn send(&self, _url: Url, _req: &OutRequest) -> Result<OutResponse, String> {
        Err("connection refused or unreachable".to_string())
    }

    async fn send_pinned(
        &self,
        url: Url,
        req: &OutRequest,
        _limit: usize,
        _addrs: &[std::net::SocketAddr],
    ) -> Result<OutResponse, String> {
        self.send(url, req).await
    }
}

/// Notifications do not go through a proxy: with one set in the environment, a delivery that
/// cannot connect says so; with none, it says only what happened.
#[tokio::test]
async fn a_delivery_that_cannot_connect_names_the_proxy_it_does_not_use() {
    let Some(t) = TestDb::new("notify_proxy_words").await else {
        return;
    };
    let asked: TestInput = serde_json::from_value(
        json!({"type": "webhook", "settings": {"url": "https://203.0.113.52/hook"}}),
    )
    .unwrap();
    for (proxy, named) in [(Some("HTTPS_PROXY"), true), (None, false)] {
        let n = Notifier::new(
            t.pool.clone(),
            Journal::new(),
            Outbound::with_transport(Allowlist::default(), Arc::new(Unreachable)),
            Mails::new(),
        )
        .proxy_set(proxy.map(str::to_string));
        let outcome = serde_json::to_value(n.test_unsaved(&asked, OWNER).await.unwrap()).unwrap();
        let words = outcome["detail"].as_str().unwrap_or_default();
        assert_eq!(outcome["ok"], json!(false), "{outcome}");
        assert_eq!(
            words.ends_with("Notifications do not go through the proxy (HTTPS_PROXY)"),
            named,
            "{words}"
        );
    }
    t.drop_db().await;
}
