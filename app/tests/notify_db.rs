//! Notifications against a PostgreSQL: channels and their journal events, the dispatcher, the
//! sender with its three attempts, test messages, the processing events, and the routes.
//!
//! Like `db.rs`, these run only when `SINGULARR_TEST_DATABASE_URL` names a server the tests may
//! create databases on. Nothing leaves: HTTP goes to a recorded transport through the real way
//! out, mail to a recorded mailer.
#![cfg(feature = "ssr")]

use chrono::{Duration as Span, Utc};
use serde_json::{Value, json};
use singularr::core::config::Config;
use singularr::core::journal::{Journal, event};
use singularr::core::model::Event;
use singularr::core::outbound::recorded::Recorded;
use singularr::core::outbound::{
    Allowlist, Body, Method, OutRequest, OutResponse, Outbound, Transport,
};
use singularr::core::smtp::recorded::Recorded as Mails;
use singularr::core::{db, store as core_store};
use singularr::engines::service::EngineSet;
use singularr::notify::model::{EVENTS, Notice};
use singularr::notify::service::{
    ChangeError, ChannelInput, ChannelPatch, Describe, Notifier, TestInput,
};
use singularr::notify::store;
use singularr::processing::service as processing;
use sqlx::PgPool;
use sqlx::postgres::PgPoolOptions;
use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::Duration;

const HUSH: &str = "http://10.0.0.60:8787";
const SLACK: &str = "https://hooks.slack.com/services/T000/B000/slack-secret-token";
const HOOK: &str = "https://hooks.example.com/singularr/hook-path-secret";
const SIGNING: &str = "fixture-signing-key-with-at-least-32-bytes";
const LATE: &str = "https://late.example.com/singularr/late-path-secret";
const DISCORD: &str = "https://discord.com/api/webhooks/1/discord-secret-token";
const DISCORD_NEW: &str = "https://discord.com/api/webhooks/2/discord-new-token";
const OWNER: &str = "user:owner@example.com";

fn fixture(name: &str) -> String {
    let path = format!("{}/tests/fixtures/{name}", env!("CARGO_MANIFEST_DIR"));
    std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("{path}: {e}"))
}

/// A database of its own for one test, dropped when the test ends.
struct TestDb {
    pool: PgPool,
    admin: PgPool,
    name: String,
}

impl TestDb {
    /// `None` when no test server is configured.
    async fn new(test: &str) -> Option<TestDb> {
        let Ok(url) = std::env::var("SINGULARR_TEST_DATABASE_URL") else {
            // The gate sets SINGULARR_TEST_DATABASE=required: a skip fails there.
            assert!(
                std::env::var("SINGULARR_TEST_DATABASE").as_deref() != Ok("required"),
                "{test}: no SINGULARR_TEST_DATABASE_URL (SINGULARR_TEST_DATABASE=required)"
            );
            eprintln!(
                "{test}: skipped, SINGULARR_TEST_DATABASE_URL is not set (see tools/gate.sh)"
            );
            return None;
        };
        let admin = PgPoolOptions::new()
            .max_connections(2)
            .connect(&url)
            .await
            .expect("the test database server is reachable");
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let name = format!(
            "mq_{test}_{:x}",
            nanos ^ ((std::process::id() as u128) << 64)
        );
        sqlx::query(sqlx::AssertSqlSafe(format!("CREATE DATABASE \"{name}\"")))
            .execute(&admin)
            .await
            .expect("create the test database");
        let base = url.rsplit_once('/').map(|(b, _)| b).unwrap_or(&url);
        let pool = PgPoolOptions::new()
            .max_connections(8)
            .connect(&format!("{base}/{name}"))
            .await
            .expect("connect to the test database");
        db::migrate(&pool).await.expect("the migrations apply");
        Some(TestDb { pool, admin, name })
    }

    async fn drop_db(self) {
        self.pool.close().await;
        let _ = sqlx::query(sqlx::AssertSqlSafe(format!(
            "DROP DATABASE IF EXISTS \"{}\" WITH (FORCE)",
            self.name
        )))
        .execute(&self.admin)
        .await;
    }
}

/// The way out with one integration listed (the processing bridge), over recorded answers.
fn way_out(recorded: Arc<Recorded>) -> Outbound {
    let mut allow = Allowlist::default();
    allow
        .allow_integration("hush", HUSH, singularr::engines::hush::calls())
        .unwrap();
    Outbound::with_transport(allow, recorded)
}

/// A describer that needs no catalog: each event as a notice in plain words.
struct Plain;

#[async_trait::async_trait]
impl Describe for Plain {
    async fn describe(&self, events: &[(Event, &'static str)]) -> Result<Vec<Notice>, String> {
        Ok(events
            .iter()
            .map(|(e, id)| Notice {
                event: id.to_string(),
                seq: Some(e.id),
                at: e.at,
                kind: e
                    .body
                    .get("kind")
                    .and_then(Value::as_str)
                    .map(str::to_string),
                summary: format!("{} of {}", e.kind, e.subject_id),
                subject: e.subject_id.clone(),
                title: None,
                facts: Vec::new(),
                link: None,
                journal: json!({"seq": e.id, "code": e.kind}),
                test: false,
            })
            .collect())
    }
}

fn input(value: Value) -> ChannelInput {
    serde_json::from_value(value).unwrap()
}

fn patch(value: Value) -> ChannelPatch {
    serde_json::from_value(value).unwrap()
}

fn invalid(result: Result<impl Sized, ChangeError>) -> BTreeMap<String, String> {
    match result {
        Err(ChangeError::Invalid(errors)) => errors,
        Err(other) => panic!("not refused as invalid: {other:?}"),
        Ok(_) => panic!("taken"),
    }
}

async fn append(pool: &PgPool, journal: &Journal, kind: &str, subject: (&str, &str), body: Value) {
    let mut tx = journal.begin(pool).await.unwrap();
    tx.append_one(event(kind, subject.0, subject.1, "sync:test", body))
        .await
        .unwrap();
    tx.commit().await.unwrap();
}

/// Every delivery of one channel, oldest first.
async fn of(n: &Notifier, channel: i64) -> Vec<store::DeliveryRow> {
    let mut rows = n.deliveries(Some(channel), None, 500).await.unwrap();
    rows.reverse();
    rows
}

/// The events of deliveries, in their order.
fn events(rows: &[store::DeliveryRow]) -> Vec<String> {
    rows.iter().map(|d| d.event.clone()).collect()
}

#[tokio::test]
async fn the_dispatcher_follows_the_journal_once_per_channel_and_event() {
    let Some(t) = TestDb::new("notify_dispatch").await else {
        return;
    };
    let journal = Journal::new();
    let recorded = Recorded::new();
    let out = way_out(recorded.clone());
    let mails = Mails::new();
    let n = Notifier::new(t.pool.clone(), journal.clone(), out.clone(), mails.clone());

    // An event from before any channel: no channel is ever told about it.
    append(
        &t.pool,
        &journal,
        "copy_replaced",
        ("copy", "1"),
        json!({"title_id": 7, "kind": "show", "score_delta": 80}),
    )
    .await;

    // What makes no channel is refused, by key.
    let errors = invalid(
        n.create(&input(json!({"type": "slack", "name": "Ops"})), OWNER)
            .await,
    );
    assert_eq!(errors["settings.url"], "Required");
    let errors = invalid(
        n.create(
            &input(json!({"type": "webhook", "name": " ", "settings": {"url": format!("{HUSH}/hook")}, "events": ["file.renamed"]})),
            OWNER,
        )
        .await,
    );
    assert_eq!(errors["settings.url"], "An integration's address");
    assert_eq!(errors["name"], "Required");
    assert_eq!(errors["events"], "Not an event: file.renamed");
    let errors = invalid(
        n.create(&input(json!({"type": "teams", "name": "x"})), OWNER)
            .await,
    );
    assert_eq!(errors["type"], "Not a type of channel");

    let all: Vec<&str> = EVENTS.iter().map(|e| e.id).collect();
    let slack = n
        .create(
            &input(
                json!({"type": "slack", "name": "Ops", "settings": {"url": SLACK},
                          "events": ["file.upgraded", "request.created"], "kinds": ["show"]}),
            ),
            OWNER,
        )
        .await
        .unwrap();
    assert!(slack.settings.is_empty(), "a webhook address is a secret");
    assert_eq!(slack.secrets["url"], SLACK);
    let hook = n
        .create(
            &input(json!({"type": "webhook", "name": "Dashboard",
                          "settings": {"url": HOOK, "secret": "hook-secret-value", "signingSecret": SIGNING}, "events": all})),
            OWNER,
        )
        .await
        .unwrap();
    let off = n
        .create(
            &input(json!({"type": "discord", "name": "Chat", "enabled": false,
                          "settings": {"url": DISCORD}, "events": ["file.upgraded"]})),
            OWNER,
        )
        .await
        .unwrap();
    let mail = n
        .create(
            &input(
                json!({"type": "email", "name": "Mail", "events": ["integration.down"],
                          "settings": {"host": "smtp.example.org", "from": "singularr@example.org",
                                       "to": ["owner@example.org"], "user": "singularr",
                                       "password": "mail-password-value"}}),
            ),
            OWNER,
        )
        .await
        .unwrap();
    assert_eq!(mail.settings["port"], 587);
    assert!(!mail.settings.contains_key("password"));
    // Each HTTP channel's address is in the way out; email has none.
    let listed: Vec<String> = out.targets().list().into_iter().map(|(k, _)| k).collect();
    assert_eq!(
        listed,
        [
            format!("channel:{}", slack.id),
            format!("channel:{}", hook.id),
            format!("channel:{}", off.id)
        ]
    );

    // Four events: a file upgraded (a show), a request (a movie), an integration offline, and
    // a setting no channel is told about.
    append(
        &t.pool,
        &journal,
        "copy_replaced",
        ("copy", "2"),
        json!({"title_id": 7, "kind": "show", "score_delta": 80}),
    )
    .await;
    append(
        &t.pool,
        &journal,
        "request_added",
        ("request", "9"),
        json!({"kind": "movie", "requested_by": "Sam"}),
    )
    .await;
    append(
        &t.pool,
        &journal,
        "engine_down",
        ("engine", "radarr"),
        json!({"error": "connection refused"}),
    )
    .await;
    append(
        &t.pool,
        &journal,
        "setting_changed",
        ("setting", "general.name"),
        json!({}),
    )
    .await;
    // Slack: the file (a show) and not the request (a movie). The webhook: all three. The
    // disabled channel: nothing. Mail: the integration.
    assert_eq!(n.dispatch(&Plain).await.unwrap(), 5);
    assert_eq!(n.dispatch(&Plain).await.unwrap(), 0, "nothing twice");
    assert_eq!(events(&of(&n, slack.id).await), ["file.upgraded"]);
    assert_eq!(
        events(&of(&n, hook.id).await),
        ["file.upgraded", "request.created", "integration.down"]
    );
    assert!(of(&n, off.id).await.is_empty());
    assert_eq!(events(&of(&n, mail.id).await), ["integration.down"]);

    // Slack takes its message, the webhook answers 500 every time, the mail server takes it.
    recorded.answer(Method::Post, SLACK, 200, "ok");
    recorded.answer(Method::Post, HOOK, 500, r#"{"error": "busy"}"#);
    let now = Utc::now();
    assert_eq!(n.send_due(now).await.unwrap(), 5);
    let sent = of(&n, slack.id).await;
    assert_eq!(
        (
            sent[0].state.as_str(),
            sent[0].attempts,
            sent[0].status,
            sent[0].detail.as_deref()
        ),
        ("sent", 1, Some(200), Some("ok"))
    );
    let posted = recorded.calls_sent();
    let to_slack = posted.iter().find(|c| c.url == SLACK).unwrap();
    let Body::Json(text) = &to_slack.body else {
        panic!("Slack is sent JSON");
    };
    let body: Value = serde_json::from_str(text).unwrap();
    assert_eq!(body["text"], "File upgraded: 2");
    let to_hook = posted.iter().find(|c| c.url == HOOK).unwrap();
    for header in ["Singularr-Event", "Singularr-Delivery", "Authorization"] {
        assert!(
            to_hook.headers.iter().any(|(name, _)| name == header),
            "{header}"
        );
    }
    assert!(to_hook.headers.contains(&(
        "Authorization".to_string(),
        "Bearer hook-secret-value".to_string()
    )));
    fn signed_id(call: &singularr::core::outbound::OutRequest) -> (String, String) {
        let header = |key: &str| {
            call.headers
                .iter()
                .find(|(k, _)| k == key)
                .unwrap()
                .1
                .as_str()
        };
        let id = header("Singularr-Delivery");
        let at = header("Singularr-Timestamp").parse().unwrap();
        let Body::Json(body) = &call.body else {
            panic!("webhook must send JSON");
        };
        assert_eq!(
            header("Singularr-Signature"),
            singularr::notify::message::webhook_signature(SIGNING, id, at, body.as_bytes())
        );
        assert!(!body.contains(SIGNING));
        assert!(!call.headers.iter().any(|(_, v)| v.contains(SIGNING)));
        let doc: Value = serde_json::from_str(body).unwrap();
        assert_eq!(doc["schemaVersion"], 1);
        let seq = doc["journal"]["seq"].as_i64().unwrap();
        let event_id = doc["eventId"].as_str().unwrap();
        assert_eq!(event_id, format!("e-{seq}"));
        (id.to_string(), event_id.to_string())
    }
    let first_ids: std::collections::BTreeSet<_> = posted
        .iter()
        .filter(|c| c.url == HOOK)
        .map(signed_id)
        .collect();
    assert_eq!(first_ids.len(), 3);
    let distinct: std::collections::BTreeSet<_> =
        first_ids.iter().map(|(delivery, _)| delivery).collect();
    assert_eq!(distinct.len(), 3);
    let mailed = mails.sent();
    assert_eq!(mailed.len(), 1);
    assert_eq!(mailed[0].1.subject, "Integration offline: radarr");
    assert_eq!(
        (mailed[0].0.host.as_str(), mailed[0].0.port),
        ("smtp.example.org", 587)
    );
    assert_eq!(mailed[0].0.password.as_deref(), Some("mail-password-value"));

    // Three attempts, 30 s and then 2 min apart; then failed.
    let waiting = of(&n, hook.id).await;
    assert!(
        waiting
            .iter()
            .all(|d| d.state == "pending" && d.attempts == 1)
    );
    assert!(
        waiting
            .iter()
            .all(|d| d.status == Some(500) && d.detail.as_deref() == Some("busy"))
    );
    assert_eq!(n.send_due(now + Span::seconds(10)).await.unwrap(), 0);
    assert_eq!(n.send_due(now + Span::seconds(31)).await.unwrap(), 3);
    assert!(of(&n, hook.id).await.iter().all(|d| d.attempts == 2));
    let calls = recorded.calls_sent();
    let retry_ids: std::collections::BTreeSet<_> = calls
        .iter()
        .skip(posted.len())
        .filter(|c| c.url == HOOK)
        .map(signed_id)
        .collect();
    assert_eq!(first_ids, retry_ids);
    assert_eq!(n.send_due(now + Span::seconds(100)).await.unwrap(), 0);
    assert_eq!(n.send_due(now + Span::seconds(160)).await.unwrap(), 3);
    let failed = of(&n, hook.id).await;
    assert!(
        failed
            .iter()
            .all(|d| d.state == "failed" && d.attempts == 3 && d.finished_at.is_some())
    );
    assert_eq!(n.send_due(now + Span::hours(1)).await.unwrap(), 0);
    let hook_calls = recorded.urls_seen().iter().filter(|u| *u == HOOK).count();
    assert_eq!(hook_calls, 9, "three deliveries, three attempts each");
    // The channel shows its last delivery failed.
    let last = n.last_ended().await.unwrap();
    assert_eq!(last[&hook.id].state, "failed");
    assert_eq!(last[&slack.id].state, "sent");

    // A restart reads the cursors: nothing is dispatched again.
    let again = Notifier::new(t.pool.clone(), journal.clone(), out.clone(), mails.clone());
    assert_eq!(again.load().await.unwrap(), 4);
    assert_eq!(again.dispatch(&Plain).await.unwrap(), 0);

    // A channel added now hears of nothing from before it.
    let late = n
        .create(
            &input(json!({"type": "webhook", "name": "Late", "settings": {"url": LATE}, "events": all})),
            OWNER,
        )
        .await
        .unwrap();
    assert_eq!(n.dispatch(&Plain).await.unwrap(), 0);
    append(
        &t.pool,
        &journal,
        "copy_added",
        ("copy", "3"),
        json!({"title_id": 8, "kind": "movie"}),
    )
    .await;
    assert_eq!(
        n.dispatch(&Plain).await.unwrap(),
        2,
        "the webhook and the late one"
    );
    assert_eq!(events(&of(&n, late.id).await), ["file.added"]);

    // Disabled, Slack hears nothing; enabled again, nothing from while it was off.
    let changed = n
        .change(slack.id, &patch(json!({"enabled": false})), OWNER)
        .await
        .unwrap();
    assert!(!changed.enabled);
    append(
        &t.pool,
        &journal,
        "copy_replaced",
        ("copy", "4"),
        json!({"title_id": 7, "kind": "show", "score_delta": 10}),
    )
    .await;
    assert_eq!(n.dispatch(&Plain).await.unwrap(), 2);
    n.change(slack.id, &patch(json!({"enabled": true})), OWNER)
        .await
        .unwrap();
    assert_eq!(n.dispatch(&Plain).await.unwrap(), 0);
    append(
        &t.pool,
        &journal,
        "copy_replaced",
        ("copy", "5"),
        json!({"title_id": 7, "kind": "show", "score_delta": 10}),
    )
    .await;
    assert_eq!(n.dispatch(&Plain).await.unwrap(), 3);
    assert_eq!(
        events(&of(&n, slack.id).await),
        ["file.upgraded", "file.upgraded"]
    );

    // A secret left empty stays; a new one is named in the journal, never its value.
    n.change(
        hook.id,
        &patch(json!({"settings": {"secret": "", "url": ""}})),
        OWNER,
    )
    .await
    .unwrap();
    let kept = n.channel(hook.id).await.unwrap().unwrap();
    assert_eq!(kept.secrets["secret"], "hook-secret-value");
    assert_eq!(kept.secrets["url"], HOOK);
    n.change(
        hook.id,
        &patch(json!({"settings": {"secret": "new-secret-value"}, "name": "Board"})),
        OWNER,
    )
    .await
    .unwrap();
    let kinds: Vec<String> = [
        "notification_channel_added",
        "notification_channel_changed",
        "notification_channel_removed",
    ]
    .iter()
    .map(|k| k.to_string())
    .collect();
    n.remove(off.id, OWNER).await.unwrap();
    assert!(
        !out.targets()
            .list()
            .iter()
            .any(|(k, _)| *k == format!("channel:{}", off.id))
    );
    let journaled = core_store::find_events(&t.pool, &kinds, &[], None, None, 100)
        .await
        .unwrap();
    // The change that left everything as it was is no event.
    assert_eq!(
        journaled.len(),
        5 + 3 + 1,
        "five added, three changed, one removed"
    );
    let renamed = journaled
        .iter()
        .find(|e| e.body["name"] == "Board")
        .unwrap();
    assert_eq!(renamed.body["changed"], json!(["name", "secret.secret"]));
    assert_eq!(renamed.actor, OWNER);
    for e in &journaled {
        let text = e.body.to_string();
        for secret in [
            "slack-secret-token",
            "hook-path-secret",
            "hook-secret-value",
            "new-secret-value",
            "discord-secret-token",
            "mail-password-value",
        ] {
            assert!(!text.contains(secret), "{} holds {secret}", e.kind);
        }
    }
    t.drop_db().await;
}

#[tokio::test]
async fn a_test_message_is_sent_at_once_and_answered_in_the_destination_s_words() {
    let Some(t) = TestDb::new("notify_test").await else {
        return;
    };
    let journal = Journal::new();
    let recorded = Recorded::new();
    let out = way_out(recorded.clone());
    let mails = Mails::new();
    let n = Notifier::new(t.pool.clone(), journal.clone(), out.clone(), mails.clone());
    let slack = n
        .create(
            &input(json!({"type": "slack", "name": "Ops", "settings": {"url": SLACK}})),
            OWNER,
        )
        .await
        .unwrap();
    let mail = n
        .create(
            &input(json!({"type": "email", "name": "Mail",
                          "settings": {"host": "smtp.example.org", "from": "singularr@example.org",
                                       "to": ["owner@example.org"], "user": "singularr",
                                       "password": "mail-password-value"}})),
            OWNER,
        )
        .await
        .unwrap();
    recorded.answer(Method::Post, SLACK, 404, "no_service");
    let tested = n.test_saved(slack.id, OWNER).await.unwrap();
    assert!(!tested.ok);
    assert_eq!(
        (tested.status, tested.detail.as_str()),
        (Some(404), "no_service")
    );
    let recorded_test = of(&n, slack.id).await;
    assert_eq!(recorded_test.len(), 1);
    assert!(recorded_test[0].test && recorded_test[0].state == "failed");
    assert_eq!(Some(recorded_test[0].id), tested.delivery);
    recorded.answer(Method::Post, SLACK, 200, "ok");
    assert!(n.test_saved(slack.id, OWNER).await.unwrap().ok);
    let posted = recorded.calls_sent();
    let Body::Json(text) = &posted.last().unwrap().body else {
        panic!("Slack is sent JSON");
    };
    assert!(text.contains("Test message: Ops"), "{text}");

    recorded.answer(Method::Post, HOOK, 503, &format!("server echoed {SIGNING}"));
    let signed: TestInput = serde_json::from_value(
        json!({"type":"webhook","settings":{"url":HOOK,"signingSecret":SIGNING}}),
    )
    .unwrap();
    let mut previews = std::collections::HashSet::new();
    for _ in 0..2 {
        let outcome = n.test_unsaved(&signed, OWNER).await.unwrap();
        assert!(!outcome.ok && !outcome.detail.contains(SIGNING));
        let sent = recorded.calls_sent();
        let req = sent.last().unwrap();
        let head = |key: &str| {
            req.headers
                .iter()
                .find(|(k, _)| k == key)
                .unwrap()
                .1
                .as_str()
        };
        let id = head("Singularr-Delivery");
        assert!(id.starts_with("test-") && previews.insert(id.to_string()));
        let Body::Json(body) = &req.body else {
            panic!("test webhook must send JSON");
        };
        let preview: Value = serde_json::from_str(body).unwrap();
        assert_eq!(preview["schemaVersion"], 1);
        assert_eq!(preview["test"], true);
        assert_eq!(preview.get("eventId"), Some(&Value::Null));
        assert_eq!(
            head("Singularr-Signature"),
            singularr::notify::message::webhook_signature(
                SIGNING,
                id,
                head("Singularr-Timestamp").parse().unwrap(),
                body.as_bytes()
            )
        );
    }

    // A channel that is not saved: its address is listed for the one message only.
    recorded.answer(
        Method::Post,
        DISCORD_NEW,
        401,
        r#"{"message": "Invalid Webhook Token", "code": 50027}"#,
    );
    let tried = n
        .test_unsaved(
            &serde_json::from_value::<TestInput>(
                json!({"type": "discord", "name": "New", "settings": {"url": DISCORD_NEW}}),
            )
            .unwrap(),
            OWNER,
        )
        .await
        .unwrap();
    assert_eq!(
        (
            tried.ok,
            tried.status,
            tried.detail.as_str(),
            tried.delivery
        ),
        (false, Some(401), "Invalid Webhook Token", None)
    );
    assert!(
        out.check(Method::Post, DISCORD_NEW, &Body::Json("{}".into()))
            .is_err(),
        "taken off again"
    );
    assert_eq!(
        recorded
            .urls_seen()
            .iter()
            .filter(|u| *u == DISCORD_NEW)
            .count(),
        1
    );
    // A change is tested before it is saved, with the stored secret where the form left it
    // empty while the destination stays; the mail server's refusal comes back in its words.
    mails.refuse("535 5.7.8 Authentication failed");
    let refused = n
        .test_unsaved(
            &serde_json::from_value::<TestInput>(json!({"type": "email", "channel": mail.id,
                "settings": {"password": "", "from": "media@example.org"}}))
            .unwrap(),
            OWNER,
        )
        .await
        .unwrap();
    assert_eq!(
        (refused.ok, refused.detail.as_str()),
        (false, "535 5.7.8 Authentication failed")
    );
    let tried = mails.sent();
    assert_eq!(tried.len(), 1);
    assert_eq!(tried[0].0.port, 587);
    assert_eq!(tried[0].0.password.as_deref(), Some("mail-password-value"));
    // Another port and transport is another destination: the stored password does not go
    // there, and nothing is sent.
    let errors = invalid(
        n.test_unsaved(
            &serde_json::from_value::<TestInput>(json!({"type": "email", "channel": mail.id,
                "settings": {"password": "", "port": 465, "security": "tls"}}))
            .unwrap(),
            OWNER,
        )
        .await,
    );
    assert_eq!(
        errors,
        BTreeMap::from([(
            "settings.password".to_string(),
            "Required for a new destination".to_string()
        )])
    );
    assert_eq!(mails.sent().len(), 1);
    // What is not a channel is refused before anything is sent.
    let errors = invalid(
        n.test_unsaved(
            &serde_json::from_value::<TestInput>(
                json!({"type": "gotify", "settings": {"server": "not a url"}}),
            )
            .unwrap(),
            OWNER,
        )
        .await,
    );
    assert_eq!(errors["settings.server"], "Not an http or https address");
    assert_eq!(errors["settings.token"], "Required");
    t.drop_db().await;
}

#[tokio::test]
async fn processing_runs_that_close_or_stick_are_journaled_once() {
    let Some(t) = TestDb::new("notify_processing").await else {
        return;
    };
    let journal = Journal::new();
    let recorded = Recorded::new();
    let out = way_out(recorded.clone());
    let env = BTreeMap::from([
        ("DATABASE_URL", "postgres://x@127.0.0.1:1/x"),
        ("HUSH_URL", HUSH),
    ]);
    let config = Config::from(&env).unwrap();
    let engines = Arc::new(EngineSet::from_config(&config, &out));
    let bridge = engines.processor("hush").unwrap().clone();
    let deps = processing::ProcessingDeps {
        pool: t.pool.clone(),
        journal: journal.clone(),
        engines: engines.clone(),
        interval: Duration::from_secs(60),
        jitter: Duration::ZERO,
        settings: Arc::new(singularr::settings::Settings::new(&config, &env, None)),
        policy: singularr::policy::PolicyCell::handle(singularr::policy::ActivePolicy::builtin()),
        flows: None,
        starter: Default::default(),
    };
    let ledger = fixture("hush_history.json");
    recorded.answer(
        Method::Get,
        &format!("{HUSH}/health"),
        200,
        &fixture("hush_health.json"),
    );
    recorded.answer(Method::Get, &format!("{HUSH}/history.json"), 200, &ledger);
    let first = processing::pass(&t.pool, &bridge, processing::Read::Whole)
        .await
        .unwrap();
    assert_eq!(first.report.open, 2);
    assert!(first.closed.is_empty(), "nothing was open before");

    // The two staged runs started days ago and no worker is on them: stuck, journaled once.
    assert_eq!(processing::journal_stuck(&deps, &bridge).await.unwrap(), 2);
    assert_eq!(processing::journal_stuck(&deps, &bridge).await.unwrap(), 0);
    let stuck = core_store::find_events(
        &t.pool,
        &["processing_stuck".to_string()],
        &[],
        None,
        None,
        10,
    )
    .await
    .unwrap();
    assert_eq!(stuck.len(), 2);
    for e in &stuck {
        assert_eq!(e.actor, "sync:hush");
        assert!(e.body["open_for"].as_i64().unwrap() > 86_400);
        assert_eq!(
            singularr::notify::model::event_of(&e.kind, &e.body),
            Some("processing.stuck")
        );
    }

    // Then one is imported and the other fails: each is journaled as it closes.
    let mut changed: Value = serde_json::from_str(&ledger).unwrap();
    for job in changed["jobs"].as_array_mut().unwrap() {
        match job["id"].as_str() {
            Some("20261115T001015Z-cb34e7ec") => job["state"] = json!("promoted"),
            Some("20261111T214740Z-e90af04d") => job["state"] = json!("failed"),
            _ => {}
        }
    }
    recorded.answer(
        Method::Get,
        &format!("{HUSH}/history.json"),
        200,
        &changed.to_string(),
    );
    let second = processing::pass(&t.pool, &bridge, processing::Read::Whole)
        .await
        .unwrap();
    let mut closed: Vec<(String, String)> = second
        .closed
        .iter()
        .map(|r| (r.id.clone(), r.state.clone()))
        .collect();
    closed.sort();
    assert_eq!(
        closed,
        [
            (
                "hush:20261111T214740Z-e90af04d".to_string(),
                "failed".to_string()
            ),
            (
                "hush:20261115T001015Z-cb34e7ec".to_string(),
                "imported".to_string()
            ),
        ]
    );
    assert_eq!(
        processing::journal_closed(&t.pool, &journal, &bridge, &second.closed)
            .await
            .unwrap(),
        2
    );
    let kinds = [
        "processing_finished".to_string(),
        "processing_failed".to_string(),
    ];
    let news = core_store::find_events(&t.pool, &kinds, &[], None, None, 10)
        .await
        .unwrap();
    let mut seen: Vec<(String, String)> = news
        .iter()
        .map(|e| {
            (
                e.kind.clone(),
                e.body["run"].as_str().unwrap_or_default().to_string(),
            )
        })
        .collect();
    seen.sort();
    assert_eq!(
        seen,
        [
            (
                "processing_failed".to_string(),
                "hush:20261111T214740Z-e90af04d".to_string()
            ),
            (
                "processing_finished".to_string(),
                "hush:20261115T001015Z-cb34e7ec".to_string()
            ),
        ]
    );
    for e in &news {
        assert!(e.body["flow_label"].as_str().is_some_and(|l| !l.is_empty()));
        assert!(e.body["file"].as_str().is_some_and(|f| f.ends_with(".mkv")));
    }
    // A pass that finds nothing new closes nothing.
    let third = processing::pass(&t.pool, &bridge, processing::Read::Whole)
        .await
        .unwrap();
    assert!(third.closed.is_empty());
    t.drop_db().await;
}

// The routes ------------------------------------------------------------------------------------

use axum::http::{Request, StatusCode};
use singularr::api::routes;
use singularr::api::state::{AppState, Inner};
use std::sync::Mutex;
use tower::ServiceExt;

/// The application state over a test database: no integration but the bridge, a way out over
/// recorded answers, a recorded mailer.
fn app_state(pool: &PgPool, journal: Journal, out: &Outbound, mails: Arc<Mails>) -> AppState {
    let env = BTreeMap::from([
        ("DATABASE_URL", "postgres://x@127.0.0.1:1/x"),
        ("SINGULARR_OWNER_EMAILS", "owner@example.com"),
    ]);
    let config = Config::from(&env).unwrap();
    AppState::new(Inner {
        engines: Arc::new(EngineSet::from_config(&config, out)),
        metadata: Arc::new(singularr::metadata::service::ProviderSet::from_config(
            &config, out,
        )),
        owners: singularr::core::identity::Allowlist::parse(&config.bootstrap.owner_emails),
        requests: Arc::new(singularr::requests::service::Requests::new(
            &config.request_rules,
        )),
        music: Arc::new(singularr::music::service::MusicLibrary::new("/media/music")),
        home_movies: Arc::new(singularr::homemovies::service::HomeMovies::new(
            "/media/homemovies",
            "/media/videos",
        )),
        settings: Arc::new(singularr::settings::Settings::new(&config, &env, None)),
        pages: Default::default(),
        native_searches: Default::default(),
        guides: Default::default(),
        search: Arc::new(singularr::search::Search::new(pool.clone(), &config, out)),
        // Listening where no test sends but the one that checks it is refused.
        notify: Notifier::new(pool.clone(), journal.clone(), out.clone(), mails)
            .listening("203.0.113.50:3000".parse().unwrap()),
        config,
        pool: pool.clone(),
        journal,
        policy: singularr::policy::PolicyCell::handle(singularr::policy::ActivePolicy::builtin()),
    })
}

async fn call(
    app: &axum::Router,
    method: &str,
    path: &str,
    headers: &[(&str, &str)],
    body: Option<Value>,
) -> (StatusCode, Value) {
    let mut req = Request::builder().method(method).uri(path);
    for (n, v) in headers {
        req = req.header(*n, *v);
    }
    let body = match body {
        Some(b) => {
            req = req.header("content-type", "application/json");
            axum::body::Body::from(b.to_string())
        }
        None => axum::body::Body::empty(),
    };
    let res = app.clone().oneshot(req.body(body).unwrap()).await.unwrap();
    let status = res.status();
    let bytes = axum::body::to_bytes(res.into_body(), 4 * 1024 * 1024)
        .await
        .unwrap();
    (
        status,
        serde_json::from_slice(&bytes).unwrap_or(Value::Null),
    )
}

/// Log lines, kept to be read.
#[derive(Clone, Default)]
struct Lines(Arc<Mutex<Vec<u8>>>);

impl std::io::Write for Lines {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        self.0.lock().unwrap().extend_from_slice(buf);
        Ok(buf.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

impl<'a> tracing_subscriber::fmt::MakeWriter<'a> for Lines {
    type Writer = Lines;

    fn make_writer(&'a self) -> Lines {
        self.clone()
    }
}

const SECRETS: [&str; 5] = [
    SIGNING,
    "slack-secret-token",
    "hook-path-secret",
    "hook-secret-value",
    "discord-new-token",
];

/// Every log line of this test process, from any thread: the global subscriber, set once.
fn log_lines() -> Lines {
    static LOG: std::sync::OnceLock<Lines> = std::sync::OnceLock::new();
    LOG.get_or_init(|| {
        let lines = Lines::default();
        let subscriber = tracing_subscriber::fmt()
            .with_writer(lines.clone())
            .with_ansi(false)
            .with_max_level(tracing::Level::TRACE)
            .finish();
        if let Err(e) = tracing::subscriber::set_global_default(subscriber) {
            eprintln!("the log capture could not be installed: {e}");
        }
        // tracing decides the interest of each callsite once and keeps it. A callsite another
        // test's thread was registering while this subscriber was set may keep the `never` of
        // the default before it. The interest of every callsite is decided again.
        tracing::callsite::rebuild_interest_cache();
        lines
    })
    .clone()
}

fn holds_no_secret(what: &str, text: &str) {
    for secret in SECRETS {
        assert!(!text.contains(secret), "{what} holds {secret}: {text}");
    }
}

/// An idempotent receiver commits before losing the first three replies.
#[derive(Default)]
struct TestInbox {
    requests: usize,
    effects: BTreeMap<String, Value>,
}

#[derive(Default)]
struct LostReplies(Mutex<TestInbox>);

#[async_trait::async_trait]
impl Transport for LostReplies {
    fn sleeps(&self) -> bool {
        false
    }

    async fn resolve(&self, host: &str, port: u16) -> Result<Vec<std::net::SocketAddr>, String> {
        Recorded::new().resolve(host, port).await
    }

    async fn send(&self, _: reqwest::Url, _: &OutRequest) -> Result<OutResponse, String> {
        panic!("expected a pinned notification")
    }

    async fn send_pinned(
        &self,
        url: reqwest::Url,
        request: &OutRequest,
        _: usize,
        addrs: &[std::net::SocketAddr],
    ) -> Result<OutResponse, String> {
        assert_eq!(url.as_str(), HOOK);
        assert_eq!(request.method, Method::Post);
        assert!(!addrs.is_empty());
        let header = |name: &str| {
            request
                .headers
                .iter()
                .find(|(k, _)| k.eq_ignore_ascii_case(name))
                .unwrap()
                .1
                .as_str()
        };
        let id = header("Singularr-Delivery");
        let singularr::core::outbound::Body::Json(body) = &request.body else {
            panic!("expected signed JSON");
        };
        assert_eq!(
            header("Singularr-Signature"),
            singularr::notify::message::webhook_signature(
                SIGNING,
                id,
                header("Singularr-Timestamp").parse().unwrap(),
                body.as_bytes()
            )
        );
        let doc: Value = serde_json::from_str(body).unwrap();
        assert!(doc.get("manualReplay").is_none() && doc.get("signedRevision").is_none());
        let mut inbox = self.0.lock().unwrap();
        inbox.requests += 1;
        let event = inbox
            .effects
            .entry(id.to_owned())
            .or_insert_with(|| doc["eventId"].clone());
        assert_eq!(*event, doc["eventId"]);
        if inbox.requests <= 3 {
            return Err("lost response after acceptance".into());
        }
        Ok(OutResponse {
            status: 200,
            headers: vec![],
            body: b"duplicate acknowledged".to_vec(),
        })
    }
}

#[tokio::test]
async fn overlapping_demand_reports_make_one_signed_event_and_no_processing_work() {
    use singularr::core::auth::{self, Caller};
    use singularr::core::model::{Area, Grant, NewApiKey, SINGULARR};
    let Some(t) = TestDb::new("demand_reports").await else {
        return;
    };
    let answers = Recorded::new();
    let out = way_out(answers.clone());
    let st = app_state(&t.pool, Journal::new(), &out, Mails::new());
    let app = routes::router(st.clone());
    let peer = routes::router(app_state(&t.pool, Journal::new(), &out, Mails::new()));
    let owner = Caller::Owner {
        email: "owner@example.com".into(),
    };
    let title_id: i64 = sqlx::query_scalar(
        "INSERT INTO titles(ext_key,kind,tmdb_id,title,sort_title)
         VALUES ('test:1','movie',42,'Example','example') RETURNING id",
    )
    .fetch_one(&t.pool)
    .await
    .unwrap();
    let event_path = "/api/v1/processing/demand";
    let delivery = uuid::Uuid::new_v4().to_string();
    let stamp = Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Millis, true);
    let report =
        json!({"schemaVersion":1,"deliveryId":delivery,"title":"movie-42","observedAt":stamp});
    assert_eq!(
        call(&app, "POST", event_path, &[], Some(report.clone()))
            .await
            .0,
        StatusCode::UNAUTHORIZED
    );
    let grants = singularr::api::gates::grantable(&st);
    let other = auth::create_key(
        &t.pool,
        &st.journal,
        &owner,
        &NewApiKey {
            name: "Other action".into(),
            grants: vec![Grant::only(Area::Processing, &[(SINGULARR, &["rules"])])],
        },
        &grants,
    )
    .await
    .unwrap();
    let other_token = format!("Bearer {}", other.secret);
    let restricted = [("authorization", other_token.as_str())];
    assert_eq!(
        call(&app, "POST", event_path, &restricted, Some(report.clone()))
            .await
            .0,
        StatusCode::FORBIDDEN
    );
    let key = auth::create_key(
        &t.pool,
        &st.journal,
        &owner,
        &NewApiKey {
            name: "Observer".into(),
            grants: vec![Grant::only(Area::Processing, &[(SINGULARR, &["demand"])])],
        },
        &grants,
    )
    .await
    .unwrap();
    let token = format!("Bearer {}", key.secret);
    let sender = [("authorization", token.as_str())];
    let subscriber = auth::create_key(
        &t.pool,
        &st.journal,
        &owner,
        &NewApiKey {
            name: "Subscriptions".into(),
            grants: vec![Grant::only(
                Area::Settings,
                &[(SINGULARR, &["notifications"])],
            )],
        },
        &grants,
    )
    .await
    .unwrap();
    let subscription = format!("Bearer {}", subscriber.secret);
    let (status, channel) = call(
        &app,
        "POST",
        "/api/v1/notifications/channels",
        &[("authorization", &subscription)],
        Some(
            json!({"type":"webhook","name":"Demand","events":["demand.reported"],"kinds":["movie"],
            "settings":{"url":HOOK,"signingSecret":SIGNING}}),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{channel}");
    let channel_id = channel["id"].as_i64().unwrap();
    let describe = singularr::api::notifications::Describer::new(
        t.pool.clone(),
        &st.config,
        st.settings.clone(),
    );
    let send = |body| call(&app, "POST", event_path, &sender, Some(body));
    for (key, bad) in [
        ("schemaVersion", json!(2)),
        ("deliveryId", json!("abc")),
        ("title", json!("show-00042")),
        ("callback", json!("https://example.org")),
        (
            "observedAt",
            json!(
                (Utc::now() - Span::minutes(7))
                    .to_rfc3339_opts(chrono::SecondsFormat::Millis, true)
            ),
        ),
        (
            "observedAt",
            json!(
                (Utc::now() + Span::minutes(7))
                    .to_rfc3339_opts(chrono::SecondsFormat::Millis, true)
            ),
        ),
    ] {
        let mut body = report.clone();
        body[key] = bad;
        assert_eq!(send(body).await.0, StatusCode::BAD_REQUEST);
    }
    sqlx::query("INSERT INTO workspace_holds (restored_event, backup_taken_at, backup_sha256, backup_folder)
        VALUES (91,now(),'fixture','test')").execute(&t.pool).await.unwrap();
    assert_eq!(send(report.clone()).await.0, StatusCode::CONFLICT);
    sqlx::query(
        "UPDATE workspace_holds SET resumed_at=now(),resumed_by='fixture' WHERE restored_event=91",
    )
    .execute(&t.pool)
    .await
    .unwrap();
    let mut missing = report.clone();
    missing["title"] = json!("show-42");
    assert_eq!(send(missing).await.0, StatusCode::NOT_FOUND);
    let (a, b) = tokio::join!(
        send(report.clone()),
        call(&peer, "POST", event_path, &sender, Some(report.clone()))
    );
    let mut receipts = [a, b];
    receipts.sort_by_key(|r| r.0.as_u16());
    assert_eq!(receipts[0].0, StatusCode::OK);
    assert_eq!(receipts[0].1["duplicate"], true);
    assert_eq!(receipts[1].0, StatusCode::CREATED);
    assert_eq!(receipts[1].1["duplicate"], false);
    assert_eq!(receipts[1].1["deliveryId"], delivery);
    let as_owner = [("x-auth-request-email", "owner@example.com")];
    assert_eq!(
        call(&peer, "POST", event_path, &as_owner, Some(report.clone()))
            .await
            .0,
        StatusCode::CONFLICT
    );
    let mut changed = report.clone();
    changed["observedAt"] =
        json!((Utc::now() - Span::minutes(1)).to_rfc3339_opts(chrono::SecondsFormat::Millis, true));
    assert_eq!(send(changed).await.0, StatusCode::CONFLICT);
    // A later catalog correction must not move the receipt, audit event or card.
    sqlx::query("UPDATE titles SET tmdb_id=43,title='Changed' WHERE id=$1")
        .bind(title_id)
        .execute(&t.pool)
        .await
        .unwrap();
    let (retry, duplicate) = send(report.clone()).await;
    assert_eq!(retry, StatusCode::OK, "{duplicate}");
    assert_eq!(duplicate["duplicate"], true);
    let (status, page) = call(
        &app,
        "GET",
        "/api/v1/journal?kind=demand.reported",
        &as_owner,
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{page}");
    let events = page["events"].as_array().unwrap();
    assert_eq!(events.len(), 1);
    assert_eq!(events[0]["kind"], "demand.reported");
    assert_eq!(events[0]["subject"]["id"], "movie-42");
    assert_eq!(events[0]["subject"]["label"], "Example");
    assert_eq!(events[0]["actor"]["id"], key.key.id.to_string());
    sqlx::query("DELETE FROM titles WHERE id=$1")
        .bind(title_id)
        .execute(&t.pool)
        .await
        .unwrap();
    assert_eq!(send(report.clone()).await.0, StatusCode::OK);
    sqlx::query(
        "INSERT INTO titles(id,ext_key,kind,tmdb_id,title,sort_title)
        VALUES ($1,'test:2','movie',43,'Changed','changed')",
    )
    .bind(title_id)
    .execute(&t.pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO titles(ext_key,kind,tmdb_id,title,sort_title)
        VALUES ('test:3','movie',42,'New','new')",
    )
    .execute(&t.pool)
    .await
    .unwrap();
    assert_eq!(send(report.clone()).await.0, StatusCode::OK);
    // Unique IDs cannot flood the journal indefinitely. Previously accepted
    // reports still have receipts while the sender's budget is spent.
    sqlx::query(
        "INSERT INTO demand_events (delivery_id,sender,title_id,title_key,observed_at)
        SELECT 'limit-' || n, $1, $2, 'movie-42', now() FROM generate_series(1,119) n",
    )
    .bind(key.key.id)
    .bind(title_id)
    .execute(&t.pool)
    .await
    .unwrap();
    let mut excess = report.clone();
    excess["deliveryId"] = json!(uuid::Uuid::new_v4().to_string());
    assert_eq!(send(excess).await.0, StatusCode::TOO_MANY_REQUESTS);
    assert_eq!(send(report.clone()).await.0, StatusCode::OK);
    sqlx::query("DELETE FROM demand_events WHERE delivery_id LIKE 'limit-%'")
        .execute(&t.pool)
        .await
        .unwrap();
    auth::revoke_key(&t.pool, &st.journal, &owner, key.key.id)
        .await
        .unwrap();
    assert_eq!(send(report.clone()).await.0, StatusCode::UNAUTHORIZED);
    let mut conn = t.pool.acquire().await.unwrap();
    sqlx::raw_sql(concat!(
        include_str!("../rollback/0130_library_file_changes.sql"),
        include_str!("../rollback/0129_library_replacements.sql"),
        include_str!("../rollback/0128_scheduled_search.sql"),
        include_str!("../rollback/0127_request_watchlists.sql"),
        include_str!("../rollback/0126_request_issues.sql"),
        include_str!("../rollback/0125_request_availability.sql"),
        include_str!("../rollback/0124_viewer_withdrawals.sql"),
        include_str!("../rollback/0123_seerr_migration.sql"),
        include_str!("../rollback/0122_request_updates.sql"),
        include_str!("../rollback/0121_request_targets.sql"),
        include_str!("../rollback/0120_request_approvals.sql"),
        include_str!("../rollback/0119_monitoring_transfer.sql"),
        include_str!("../rollback/0118_plex_enrollment.sql"),
        include_str!("../rollback/0117_readable_episode_parts.sql"),
        include_str!("../rollback/0116_episode_identity.sql"),
        include_str!("../rollback/0115_section_evidence.sql"),
        include_str!("../rollback/0114_native_decisions.sql"),
        include_str!("../rollback/0113_manager_connections.sql")
    ))
    .execute(&mut *conn)
    .await
    .unwrap();
    let err = sqlx::raw_sql(include_str!("../rollback/0112_demand_events.sql"))
        .execute(&mut *conn)
        .await
        .unwrap_err();
    sqlx::raw_sql("ROLLBACK").execute(&mut *conn).await.unwrap();
    drop(conn);
    assert!(
        err.to_string()
            .contains("Rollback would discard recorded demand or replay receipts"),
        "{err}"
    );
    let observed: Vec<i64> = sqlx::query_scalar("SELECT title_id FROM demand_events")
        .fetch_all(&t.pool)
        .await
        .unwrap();
    assert_eq!(observed, [title_id]);
    let ids: Vec<i64> = sqlx::query_scalar("SELECT id FROM events WHERE kind='demand_reported'")
        .fetch_all(&t.pool)
        .await
        .unwrap();
    assert_eq!(ids.len(), 1);
    assert_eq!(st.notify.dispatch(&describe).await.unwrap(), 1);
    assert_eq!(st.notify.dispatch(&describe).await.unwrap(), 0);
    answers.answer(Method::Post, HOOK, 200, "ok");
    assert_eq!(st.notify.send_due(Utc::now()).await.unwrap(), 1);
    let sent = answers.calls_sent();
    assert_eq!(sent.len(), 1);
    let Body::Json(body) = &sent[0].body else {
        panic!("expected signed event")
    };
    let document: Value = serde_json::from_str(body).unwrap();
    assert_eq!(document["event"], "demand.reported");
    assert_eq!(document["schemaVersion"], 1);
    assert_eq!(document["eventId"], format!("e-{}", ids[0]));
    assert_eq!(document["title"]["id"], "movie-42");
    assert_eq!(document["title"]["title"], "Example");
    assert_eq!(document["journal"]["subject"]["id"], "movie-42");
    assert_eq!(document["journal"]["actor"]["kind"], "system");
    assert!(!body.contains("Observer") && !body.contains("key:"));
    assert!(
        sent[0]
            .headers
            .iter()
            .any(|(n, _)| n.eq_ignore_ascii_case("Singularr-Signature"))
    );
    assert!(!body.contains(&key.secret) && !body.contains(&delivery));
    assert_eq!(of(&st.notify, channel_id).await.len(), 1);
    let processing: i64 = sqlx::query_scalar("SELECT count(*) FROM processing_runs")
        .fetch_one(&t.pool)
        .await
        .unwrap();
    assert_eq!(processing, 0);
    t.drop_db().await;
}

#[tokio::test]
async fn only_the_owner_replays_the_original_signed_delivery_once() {
    let Some(t) = TestDb::new("notify_replay").await else {
        return;
    };
    let journal = Journal::new();
    let receiver = Arc::new(LostReplies::default());
    let out = Outbound::with_transport(Allowlist::default(), receiver.clone());
    let st = app_state(&t.pool, journal.clone(), &out, Mails::new());
    let app = routes::router(st.clone());
    let owner = [("x-auth-request-email", "owner@example.com")];
    use singularr::core::model::{Area, Grant, NewApiKey, SINGULARR};
    let admin = singularr::core::auth::Caller::Owner {
        email: "owner@example.com".into(),
    };
    let notifier = singularr::core::auth::create_key(
        &t.pool,
        &journal,
        &admin,
        &NewApiKey {
            name: "notifier".into(),
            grants: vec![Grant::only(
                Area::Settings,
                &[(SINGULARR, &["notifications"])],
            )],
        },
        &singularr::api::gates::grantable(&st),
    )
    .await
    .unwrap();
    let token = format!("Bearer {}", notifier.secret);
    let read = [("authorization", token.as_str())];
    let n = &st.notify;
    let channel = n
        .create(
            &input(json!({
                "type":"webhook", "name":"Request events", "events":["file.upgraded"],
                "settings":{"url":HOOK,"signingSecret":SIGNING}
            })),
            OWNER,
        )
        .await
        .unwrap();
    append(
        &t.pool,
        &journal,
        "copy_replaced",
        ("copy", "2"),
        json!({"title_id":7,"kind":"show","score_delta":80}),
    )
    .await;
    assert_eq!(n.dispatch(&Plain).await.unwrap(), 1);
    let start = Utc::now();
    for seconds in [0, 31, 160] {
        assert_eq!(n.send_due(start + Span::seconds(seconds)).await.unwrap(), 1);
    }
    assert_eq!(receiver.0.lock().unwrap().requests, 3);
    assert_eq!(receiver.0.lock().unwrap().effects.len(), 1);
    let path = "/api/v1/notifications/deliveries";
    let (status, log) = call(&app, "GET", path, &owner, None).await;
    assert_eq!(status, StatusCode::OK);
    let first = &log["deliveries"][0];
    assert_eq!(first["state"], "failed");
    let replay = first["replay"].clone();
    assert_eq!(replay["attempts"], 3);
    assert_eq!(replay["eventId"], first["journalEvent"]);
    assert_eq!(replay["channelId"], channel.id.to_string());
    assert_eq!(replay["deliveryId"], first["id"].to_string());
    let post = format!("{path}/{}/replay", first["id"]);
    let (_, redacted) = call(&app, "GET", path, &read, None).await;
    assert!(redacted["deliveries"][0].get("replay").is_none());
    assert_eq!(
        call(&app, "POST", &post, &read, Some(replay.clone()))
            .await
            .0,
        StatusCode::FORBIDDEN
    );
    singularr::core::auth::revoke_key(&t.pool, &journal, &admin, notifier.key.id)
        .await
        .unwrap();
    assert_eq!(
        call(&app, "POST", &post, &read, Some(replay.clone()))
            .await
            .0,
        StatusCode::UNAUTHORIZED
    );
    let mut changed = replay.clone();
    changed["eventId"] = json!("e-0");
    assert_eq!(
        call(&app, "POST", &post, &owner, Some(changed)).await.0,
        StatusCode::CONFLICT
    );
    let send = || call(&app, "POST", &post, &owner, Some(replay.clone()));
    let (one, two) = tokio::join!(send(), send());
    let mut codes = [one.0.as_u16(), two.0.as_u16()];
    codes.sort();
    assert_eq!(codes, [202, 409]);
    let (status, page) = call(
        &app,
        "GET",
        "/api/v1/journal?kind=notification.delivery_requeued",
        &owner,
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{page}");
    assert_eq!(page["events"].as_array().unwrap().len(), 1);
    assert_eq!(page["events"][0]["subject"]["label"], "Request events");
    assert_eq!(page["events"][0]["kind"], "notification.delivery_requeued");
    let peer = Notifier::new(t.pool.clone(), journal.clone(), out.clone(), Mails::new());
    peer.load().await.unwrap();
    let now = Utc::now();
    let (a, b) = tokio::join!(n.send_due(now), peer.send_due(now));
    assert_eq!(a.unwrap() + b.unwrap(), 1);
    assert_eq!(send().await.0, StatusCode::CONFLICT);
    assert_eq!(n.send_due(now + Span::hours(1)).await.unwrap(), 0);
    {
        let inbox = receiver.0.lock().unwrap();
        assert_eq!(inbox.requests, 4);
        assert_eq!(inbox.effects.len(), 1);
        assert_eq!(inbox.effects.values().next().unwrap(), &replay["eventId"]);
    }
    let deliveries = of(n, channel.id).await;
    assert_eq!(deliveries.len(), 1);
    assert_eq!(deliveries[0].attempts, 4);
    assert_eq!(deliveries[0].state, "sent");
    t.drop_db().await;
}

#[tokio::test]
async fn replay_cannot_outlive_a_subscription_or_restart_a_retry_cycle() {
    use singularr::notify::service::ReplayDelivery;
    let Some(t) = TestDb::new("notify_replay_expiry").await else {
        return;
    };
    let journal = Journal::new();
    let recorded = Recorded::new();
    let out = way_out(recorded.clone());
    let n = Notifier::new(t.pool.clone(), journal.clone(), out, Mails::new());
    let channel = n
        .create(
            &input(json!({
                "type":"webhook", "name":"Site", "events":["file.upgraded"],
                "settings":{"url":HOOK,"signingSecret":SIGNING}
            })),
            OWNER,
        )
        .await
        .unwrap();
    for id in 1..=6 {
        append(
            &t.pool,
            &journal,
            "copy_replaced",
            ("copy", &id.to_string()),
            json!({"title_id":id,"kind":"show","score_delta":80}),
        )
        .await;
    }
    assert_eq!(n.dispatch(&Plain).await.unwrap(), 6);
    let deliveries = of(&n, channel.id).await;
    let ticket = |index: usize| {
        let d = &deliveries[index];
        ReplayDelivery {
            delivery_id: d.id.to_string(),
            channel_id: d.channel_id.to_string(),
            event_id: format!("e-{}", d.event_id.unwrap()),
            attempts: 1,
        }
    };
    let replay = |index: usize| {
        let expected = ticket(index);
        let n = &n;
        let id = deliveries[index].id;
        async move { n.replay(id, &expected, OWNER).await.unwrap() }
    };
    assert!(!replay(0).await, "waiting for its first attempt");
    sqlx::query("UPDATE notification_deliveries SET state='sent', attempts=1, finished_at=now() WHERE channel_id=$1")
        .bind(channel.id).execute(&t.pool).await.unwrap();

    // A pre-upgrade event and a saved test cannot become replayable.
    sqlx::query("UPDATE notification_deliveries SET notice=notice - 'signedRevision' WHERE id=$1")
        .bind(deliveries[0].id)
        .execute(&t.pool)
        .await
        .unwrap();
    sqlx::query("UPDATE notification_deliveries SET test=true WHERE id=$1")
        .bind(deliveries[1].id)
        .execute(&t.pool)
        .await
        .unwrap();
    assert!(!replay(0).await);
    assert!(!replay(1).await);

    // Older import passes read disabled rules too, but skip removed rules.
    let threshold_rule: i64 = sqlx::query_scalar(
        r#"INSERT INTO processing_rules (name, run_on, conditions, service, flow, created_by, updated_by)
           VALUES ('Demand', 'import', '{"minDemand":2}', 'test', 'test', 'owner', 'owner') RETURNING id"#,
    )
    .fetch_one(&t.pool)
    .await
    .unwrap();
    {
        let mut conn = t.pool.acquire().await.unwrap();
        sqlx::raw_sql(concat!(
            include_str!("../rollback/0130_library_file_changes.sql"),
            include_str!("../rollback/0129_library_replacements.sql"),
            include_str!("../rollback/0128_scheduled_search.sql"),
            include_str!("../rollback/0127_request_watchlists.sql"),
            include_str!("../rollback/0126_request_issues.sql"),
            include_str!("../rollback/0125_request_availability.sql"),
            include_str!("../rollback/0124_viewer_withdrawals.sql"),
            include_str!("../rollback/0123_seerr_migration.sql"),
            include_str!("../rollback/0122_request_updates.sql"),
            include_str!("../rollback/0121_request_targets.sql"),
            include_str!("../rollback/0120_request_approvals.sql"),
            include_str!("../rollback/0119_monitoring_transfer.sql"),
            include_str!("../rollback/0118_plex_enrollment.sql"),
            include_str!("../rollback/0117_readable_episode_parts.sql"),
            include_str!("../rollback/0116_episode_identity.sql"),
            include_str!("../rollback/0115_section_evidence.sql"),
            include_str!("../rollback/0114_native_decisions.sql"),
            include_str!("../rollback/0113_manager_connections.sql")
        ))
        .execute(&mut *conn)
        .await
        .unwrap();
        let err = sqlx::raw_sql(include_str!("../rollback/0112_demand_events.sql"))
            .execute(&mut *conn)
            .await
            .unwrap_err();
        sqlx::raw_sql("ROLLBACK").execute(&mut *conn).await.unwrap();
        assert!(
            err.to_string()
                .contains("Rollback would leave a rule requiring demand")
        );
    }
    sqlx::query("UPDATE processing_rules SET removed_at=now() WHERE id=$1")
        .bind(threshold_rule)
        .execute(&t.pool)
        .await
        .unwrap();
    sqlx::raw_sql(include_str!("../rollback/0112_demand_events.sql"))
        .execute(&t.pool)
        .await
        .unwrap();
    // An outstanding replay must never be converted to an ordinary delivery.
    let refuses_rollback = || async {
        let mut conn = t.pool.acquire().await.unwrap();
        let err = sqlx::raw_sql(include_str!("../rollback/0111_webhook_replays.sql"))
            .execute(&mut *conn)
            .await
            .unwrap_err();
        sqlx::raw_sql("ROLLBACK").execute(&mut *conn).await.unwrap();
        assert!(
            err.to_string()
                .contains("A manual delivery is queued or in progress"),
            "{err}"
        );
    };

    // An expired lease on a manual attempt is terminal, even before attempt three.
    assert!(
        !n.replay(deliveries[2].id, &ticket(2), "key:4:worker")
            .await
            .unwrap()
    );
    assert!(replay(2).await);
    refuses_rollback().await;
    let id = deliveries[2].id;
    // Older workers only select/claim pending and recover sending. A rollback
    // must leave the replay for a worker which checks its subscription.
    assert_eq!(of(&n, channel.id).await[2].state, "pending");
    let now = Utc::now() + Span::seconds(1);
    let legacy_due: i64 = sqlx::query_scalar("SELECT count(*) FROM notification_deliveries WHERE id=$1 AND state='pending' AND next_at <= $2")
        .bind(id).bind(now).fetch_one(&t.pool).await.unwrap();
    assert_eq!(legacy_due, 0);
    assert!(
        store::next_due(&t.pool)
            .await
            .unwrap()
            .is_some_and(|at| at <= now)
    );
    assert_eq!(store::claim(&t.pool, id, 1, now).await.unwrap(), Some(2));
    sqlx::query(
        "UPDATE notification_deliveries SET next_at=now()-interval '5 minutes' WHERE id=$1",
    )
    .bind(id)
    .execute(&t.pool)
    .await
    .unwrap();
    assert_eq!(of(&n, channel.id).await[2].state, "sending");
    refuses_rollback().await;
    let legacy_recovery = sqlx::query("UPDATE notification_deliveries SET state='pending'
        WHERE id=$1 AND state='sending' AND next_at + make_interval(secs => $2::int) <= clock_timestamp()")
        .bind(id).bind(120_i32).execute(&t.pool).await.unwrap();
    assert_eq!(legacy_recovery.rows_affected(), 0);
    assert_eq!(store::reset_stranded(&t.pool, 3).await.unwrap(), 1);
    assert!(
        !store::finish(
            &t.pool,
            id,
            2,
            &store::Ended {
                state: store::SENT,
                next_at: None,
                at: now,
                status: Some(200),
                detail: None,
            }
        )
        .await
        .unwrap()
    );
    assert_eq!(of(&n, channel.id).await[2].state, "failed");

    // A failed manual attempt cannot replenish automatic retries.
    recorded.answer(Method::Post, HOOK, 500, "busy");
    assert!(replay(3).await);
    let now = Utc::now();
    assert_eq!(n.send_due(now).await.unwrap(), 1);
    assert_eq!(n.send_due(now + Span::hours(1)).await.unwrap(), 0);
    let failed = &of(&n, channel.id).await[3];
    assert_eq!(failed.attempts, 2);
    assert_eq!(failed.state, "failed");

    // The saved subscription changed after enqueue. No replay reaches that address.
    assert!(replay(4).await);
    n.change(channel.id,&patch(json!({"settings":{"url":"https://other.example.org/events","signingSecret":"a-different-test-signing-key-value"}})),OWNER)
        .await.unwrap();
    assert!(!replay(5).await);
    assert_eq!(n.send_due(now + Span::hours(2)).await.unwrap(), 1);
    assert_eq!(of(&n, channel.id).await[4].state, "failed");
    assert_eq!(recorded.calls_sent().len(), 1);
    // A disabled channel cancels queued work without deleting a prior delivery.
    append(
        &t.pool,
        &journal,
        "copy_replaced",
        ("copy", "8"),
        json!({"title_id":8,"kind":"show","score_delta":80}),
    )
    .await;
    assert_eq!(n.dispatch(&Plain).await.unwrap(), 1);
    let fresh = of(&n, channel.id).await.pop().unwrap();
    sqlx::query("UPDATE notification_deliveries SET state='sent', attempts=1, finished_at=now() WHERE id=$1")
        .bind(fresh.id).execute(&t.pool).await.unwrap();
    let confirmation = ReplayDelivery {
        delivery_id: fresh.id.to_string(),
        channel_id: channel.id.to_string(),
        event_id: format!("e-{}", fresh.event_id.unwrap()),
        attempts: 1,
    };
    assert!(n.replay(fresh.id, &confirmation, OWNER).await.unwrap());
    n.change(channel.id, &patch(json!({"enabled":false})), OWNER)
        .await
        .unwrap();
    let canceled = of(&n, channel.id).await.pop().unwrap();
    assert_eq!(canceled.id, fresh.id);
    assert_eq!(canceled.state, "failed");
    assert!(canceled.finished_at.is_some());
    assert!(!n.replay(fresh.id, &confirmation, OWNER).await.unwrap());
    assert_eq!(n.send_due(now + Span::hours(3)).await.unwrap(), 0);
    assert_eq!(recorded.calls_sent().len(), 1);
    assert!(!replay(5).await);
    n.remove(channel.id, OWNER).await.unwrap();
    assert!(!replay(5).await);
    t.drop_db().await;
}

#[tokio::test]
async fn the_routes_are_the_owner_s_and_never_show_a_secret() {
    let Some(t) = TestDb::new("notify_routes").await else {
        return;
    };
    let lines = log_lines();
    tracing::warn!(target: "singularr::test", "probe of the log capture");
    let journal = Journal::new();
    let recorded = Recorded::new();
    let out = way_out(recorded.clone());
    let st = app_state(&t.pool, journal.clone(), &out, Mails::new());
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

    // A reader sees the types, the events and the channels.
    let (status, view) = call(&app, "GET", "/api/v1/notifications", &read, None).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(view["types"].as_array().unwrap().len(), 8);
    assert_eq!(view["events"].as_array().unwrap().len(), EVENTS.len());
    assert_eq!(view["groups"].as_array().unwrap().len(), 5);
    assert_eq!(view["channels"], json!([]));

    // Every type refuses a channel without its required fields, by key.
    for ty in view["types"].as_array().unwrap() {
        let kind = ty["type"].as_str().unwrap();
        let (status, refused) = call(
            &app,
            "POST",
            "/api/v1/notifications/channels",
            &owner,
            Some(json!({"type": kind, "name": "x", "settings": {}})),
        )
        .await;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{kind}");
        let mut wanted: Vec<String> = ty["fields"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|f| f["required"] == true && f.get("default").is_none())
            .map(|f| format!("settings.{}", f["key"].as_str().unwrap()))
            .collect();
        wanted.sort();
        let mut got: Vec<String> = refused["errors"]
            .as_object()
            .unwrap()
            .keys()
            .cloned()
            .collect();
        got.sort();
        assert_eq!(got, wanted, "{kind}");
    }

    // Only the owner adds a channel.
    let slack = json!({"type": "slack", "name": "Ops", "settings": {"url": SLACK},
                       "events": ["file.upgraded"]});
    let (status, _) = call(
        &app,
        "POST",
        "/api/v1/notifications/channels",
        &read,
        Some(slack.clone()),
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    let (status, created) = call(
        &app,
        "POST",
        "/api/v1/notifications/channels",
        &owner,
        Some(slack),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED);
    holds_no_secret("the answer", &created.to_string());
    assert_eq!(created["secrets"], json!({"url": true}));
    assert_eq!(created["settings"], json!({}));
    assert_eq!(
        (created["destination"].as_str(), created["state"].as_str()),
        (Some("hooks.slack.com"), Some("new"))
    );
    let id = created["id"].as_i64().unwrap();
    let (status, hook) = call(
        &app,
        "POST",
        "/api/v1/notifications/channels",
        &owner,
        Some(json!({"type": "webhook", "name": "Board",
                    "settings": {"url": HOOK, "secret": "hook-secret-value","signingSecret":SIGNING}})),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED);
    assert_eq!(
        hook["secrets"],
        json!({"secret": true, "url": true,"signingSecret":true})
    );
    holds_no_secret("saved webhook", &hook.to_string());
    let hook_id = hook["id"].as_i64().unwrap();

    // Changes: the owner's; a bad address is refused by key.
    let path = format!("/api/v1/notifications/channels/{id}");
    let (status, _) = call(&app, "PATCH", &path, &read, Some(json!({"enabled": false}))).await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    let (status, refused) = call(
        &app,
        "PATCH",
        &path,
        &owner,
        Some(json!({"settings": {"url": "nonsense"}})),
    )
    .await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(
        refused["errors"]["settings.url"],
        "Not an http or https address"
    );
    let (status, renamed) = call(
        &app,
        "PATCH",
        &path,
        &owner,
        Some(json!({"name": "Ops room", "settings": {"url": ""}})),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(renamed["name"], "Ops room");
    assert_eq!(
        renamed["secrets"],
        json!({"url": true}),
        "the empty field kept it"
    );

    // A test now, in the destination's words; the owner's alone.
    recorded.answer(Method::Post, SLACK, 200, "ok");
    let test = format!("{path}/test");
    let (status, _) = call(&app, "POST", &test, &read, None).await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    let (status, tested) = call(&app, "POST", &test, &owner, None).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(
        (&tested["ok"], &tested["status"], &tested["detail"]),
        (&json!(true), &json!(200), &json!("ok"))
    );
    let (status, tested) = call(&app, "POST", &test, &owner, None).await;
    assert_eq!((status, &tested["ok"]), (StatusCode::OK, &json!(true)));
    recorded.answer(
        Method::Post,
        DISCORD_NEW,
        401,
        r#"{"message": "Invalid Webhook Token", "code": 50027}"#,
    );
    let (status, tried) = call(
        &app,
        "POST",
        "/api/v1/notifications/test",
        &owner,
        Some(json!({"type": "discord", "settings": {"url": DISCORD_NEW}})),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(
        (&tried["ok"], &tried["status"], &tried["detail"]),
        (&json!(false), &json!(401), &json!("Invalid Webhook Token"))
    );
    holds_no_secret("a test's answer", &tried.to_string());
    let (status, _) = call(
        &app,
        "POST",
        "/api/v1/notifications/test",
        &read,
        Some(json!({"type": "discord", "settings": {"url": DISCORD_NEW}})),
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN);

    // The delivery log, a page at a time.
    let (status, page) = call(
        &app,
        "GET",
        &format!("/api/v1/notifications/deliveries?channel={id}&limit=1"),
        &read,
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(page["deliveries"].as_array().unwrap().len(), 1);
    let first = &page["deliveries"][0];
    assert_eq!(
        (&first["event"], &first["state"], &first["test"]),
        (&json!("test"), &json!("sent"), &json!(true))
    );
    assert_eq!(first["headline"], "Test message: Ops room");
    assert_eq!(first["channelName"], "Ops room");
    let next = page["next"].as_i64().expect("an older page");
    let (_, older) = call(
        &app,
        "GET",
        &format!("/api/v1/notifications/deliveries?channel={id}&limit=1&before={next}"),
        &read,
        None,
    )
    .await;
    assert_eq!(older["deliveries"].as_array().unwrap().len(), 1);
    assert_eq!(older["next"], Value::Null);
    let (_, view) = call(&app, "GET", "/api/v1/notifications", &read, None).await;
    holds_no_secret("the overview", &view.to_string());
    let ops = view["channels"]
        .as_array()
        .unwrap()
        .iter()
        .find(|c| c["id"] == id)
        .unwrap();
    assert_eq!(ops["state"], "ok");
    assert_eq!(ops["lastDelivery"]["state"], "sent");
    assert_eq!(view["deliveries"].as_array().unwrap().len(), 2);

    // Removed: the owner's; then it is gone.
    let (status, _) = call(&app, "DELETE", &path, &read, None).await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    let (status, gone) = call(&app, "DELETE", &path, &owner, None).await;
    assert_eq!(status, StatusCode::OK);
    holds_no_secret("the removal's answer", &gone.to_string());
    let (status, _) = call(&app, "DELETE", &path, &owner, None).await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    let (_, view) = call(&app, "GET", "/api/v1/notifications", &read, None).await;
    assert_eq!(view["channels"].as_array().unwrap().len(), 1);
    assert_eq!(view["channels"][0]["id"], hook_id);

    // The journal names each change, never a secret.
    let (status, journal_page) = call(
        &app,
        "GET",
        "/api/v1/journal?kind=notification.added,notification.changed,notification.removed",
        &read,
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let kinds: Vec<&str> = journal_page["events"]
        .as_array()
        .unwrap()
        .iter()
        .map(|e| e["kind"].as_str().unwrap())
        .collect();
    assert_eq!(
        kinds,
        [
            "notification.removed",
            "notification.changed",
            "notification.added",
            "notification.added",
        ]
    );
    holds_no_secret("the journal", &journal_page.to_string());

    // The document lists the routes and the webhook's document.
    let (_, doc) = call(&app, "GET", "/api/v1/openapi.json", &read, None).await;
    for (path, method) in [
        ("/api/v1/notifications", "get"),
        ("/api/v1/notifications/channels", "post"),
        ("/api/v1/notifications/channels/{id}", "patch"),
        ("/api/v1/notifications/channels/{id}", "delete"),
        ("/api/v1/notifications/channels/{id}/test", "post"),
        ("/api/v1/notifications/test", "post"),
        ("/api/v1/notifications/deliveries", "get"),
    ] {
        assert!(doc["paths"][path][method].is_object(), "{method} {path}");
    }
    assert!(doc["components"]["schemas"]["WebhookDocument"].is_object());

    // Every call went out and was logged, and no log line holds a secret.
    let logged = String::from_utf8(lines.0.lock().unwrap().clone()).unwrap();
    assert!(
        logged.contains("probe of the log capture"),
        "the log capture works: {} bytes",
        logged.len()
    );
    let outbound: Vec<&str> = logged
        .lines()
        .filter(|l| l.contains("singularr::outbound"))
        .collect();
    assert!(
        outbound.iter().any(|l| l.contains("notify:slack")),
        "the calls are logged: {}",
        outbound.join("\n")
    );
    assert!(outbound.iter().any(|l| l.contains("(channel address)")));
    holds_no_secret("the log", &logged);
    t.drop_db().await;
}

/// An attempt still `sending` after the dispatcher's lease was cut short with a dropped round.
/// The next round gives it back to `pending`. After its last attempt the round fails it. A test
/// message is failed. An attempt that began a moment ago is left to the round that sends it.
#[tokio::test]
async fn a_round_gives_back_the_attempts_a_dropped_round_left_sending() {
    let Some(t) = TestDb::new("notify_stranded").await else {
        return;
    };
    let journal = Journal::new();
    let n = Notifier::new(
        t.pool.clone(),
        journal.clone(),
        way_out(Recorded::new()),
        Mails::new(),
    );
    let slack = n
        .create(
            &input(
                json!({"type": "slack", "name": "Ops", "settings": {"url": SLACK},
                          "events": ["file.upgraded"]}),
            ),
            OWNER,
        )
        .await
        .unwrap();
    sqlx::query(
        "INSERT INTO notification_deliveries (channel_id, event, notice, state, attempts, next_at, test)
         VALUES ($1, 'file.upgraded', '{}', 'sending', 1, now() - interval '10 minutes', false),
                ($1, 'file.upgraded', '{}', 'sending', 3, now() - interval '10 minutes', false),
                ($1, 'test', '{}', 'sending', 1, now() - interval '10 minutes', true),
                ($1, 'file.upgraded', '{}', 'sending', 1, now(), false)",
    )
    .bind(slack.id)
    .execute(&t.pool)
    .await
    .unwrap();
    // A second process starting up leaves every in-flight attempt for the lease recovery.
    n.load().await.unwrap();
    let active: i64 =
        sqlx::query_scalar("SELECT count(*) FROM notification_deliveries WHERE state = 'sending'")
            .fetch_one(&t.pool)
            .await
            .unwrap();
    assert_eq!(active, 4);
    // No dispatcher has reclaimed these attempts yet. A delayed success
    // or failure cannot win the race against recovery once the lease ends.
    let expired: Vec<i64> = sqlx::query_scalar(
        "SELECT id FROM notification_deliveries WHERE next_at < now() - interval '5 minutes'",
    )
    .fetch_all(&t.pool)
    .await
    .unwrap();
    assert_eq!(expired.len(), 3);
    for id in expired {
        let row = of(&n, slack.id)
            .await
            .into_iter()
            .find(|d| d.id == id)
            .unwrap();
        for (state, status) in [
            (store::SENT, 200),
            (store::FAILED, 503),
            (store::PENDING, 429),
        ] {
            let ended = store::Ended {
                state,
                next_at: Some(Utc::now() + Span::seconds(30)),
                at: row.next_at,
                status: Some(status),
                detail: Some("late".into()),
            };
            assert!(
                !store::finish(&t.pool, id, row.attempts, &ended)
                    .await
                    .unwrap(),
                "expired attempt recorded a late {state} before recovery"
            );
        }
    }
    assert_eq!(store::reset_stranded(&t.pool, 3).await.unwrap(), 3);
    let states: Vec<(i32, String)> =
        sqlx::query_as("SELECT attempts, state FROM notification_deliveries ORDER BY id")
            .fetch_all(&t.pool)
            .await
            .unwrap();
    let states: Vec<(i32, &str)> = states.iter().map(|(a, s)| (*a, s.as_str())).collect();
    assert_eq!(
        states,
        vec![(1, "pending"), (3, "failed"), (1, "failed"), (1, "sending")]
    );
    let first: i64 = sqlx::query_scalar("SELECT min(id) FROM notification_deliveries")
        .fetch_one(&t.pool)
        .await
        .unwrap();
    let due = Utc::now() + chrono::Duration::seconds(1);
    let (one, two) = tokio::join!(
        store::claim(&t.pool, first, 1, due),
        store::claim(&t.pool, first, 1, due)
    );
    let owners: Vec<i32> = [one.unwrap(), two.unwrap()].into_iter().flatten().collect();
    assert_eq!(owners, [2]);
    let success = store::Ended {
        state: store::SENT,
        next_at: None,
        at: due,
        status: Some(200),
        detail: None,
    };
    assert!(!store::finish(&t.pool, first, 1, &success).await.unwrap());
    assert!(store::finish(&t.pool, first, 2, &success).await.unwrap());
    let late = store::Ended {
        state: store::FAILED,
        status: Some(503),
        ..success
    };
    assert!(!store::finish(&t.pool, first, 1, &late).await.unwrap());
    let state: (String, i32, i32) =
        sqlx::query_as("SELECT state, attempts, status FROM notification_deliveries WHERE id = $1")
            .bind(first)
            .fetch_one(&t.pool)
            .await
            .unwrap();
    assert_eq!(state, ("sent".into(), 2, 200));
    t.drop_db().await;
}

// Where a channel's messages may go ------------------------------------------------------------

#[path = "notify_cases/destinations.rs"]
mod destinations;
