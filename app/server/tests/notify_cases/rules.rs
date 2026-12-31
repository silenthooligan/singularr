//! What narrows a channel beside its events, and when it is told: libraries and people, quiet
//! hours and one message a day, on the workspace's clock.

use super::destinations::{CHANNELS, Site};
use super::*;
use chrono::DateTime;
use singularr::notify::rules::Rules;
use singularr::notify::service::Workspace;

const PAGE: &str = "https://singularr.example.org/journal";

/// [`Plain`], for a workspace with an address.
struct Addressed;

#[async_trait::async_trait]
impl Describe for Addressed {
    async fn describe(&self, events: &[(Event, &'static str)]) -> Result<Vec<Notice>, String> {
        Plain.describe(events).await
    }

    fn workspace(&self) -> Workspace {
        Workspace {
            zone: "America/New_York".to_string(),
            page: Some(PAGE.to_string()),
        }
    }
}

fn at(text: &str) -> DateTime<Utc> {
    text.parse().unwrap()
}

fn notifier(t: &TestDb, journal: &Journal, recorded: &Arc<Recorded>) -> Notifier {
    Notifier::new(
        t.pool.clone(),
        journal.clone(),
        way_out(recorded.clone()),
        Mails::new(),
    )
}

async fn slack(n: &Notifier, rules: Value) -> i64 {
    n.create(
        &input(
            json!({"type": "slack", "name": "Ops", "settings": {"url": SLACK},
            "events": ["file.upgraded", "request.created", "integration.down"], "rules": rules}),
        ),
        OWNER,
    )
    .await
    .unwrap()
    .id
}

/// A file upgraded in a library, by its copy's number.
async fn upgraded(t: &TestDb, journal: &Journal, copy: &str, library: &str) {
    append(
        &t.pool,
        journal,
        "copy_replaced",
        ("copy", copy),
        json!({"kind": "movie", "library": library, "score_delta": 80}),
    )
    .await;
}

#[tokio::test]
async fn times_are_reckoned_on_the_workspace_s_clock() {
    let Some(t) = TestDb::new("notify_clock").await else {
        return;
    };
    let night = json!({"quiet": {"from": "22:00", "to": "07:00"}});
    let noon = json!({"quiet": {"from": "12:00", "to": "13:00"}});
    let daily = json!({"daily": "08:00"});
    let early = json!({"daily": "02:30"});
    // New York is five hours behind UTC in winter, and four from 14 March 2027.
    for (rules, now, until) in [
        (&json!({}), "2026-12-31T03:30:00Z", None),
        (&night, "2026-12-31T02:59:59Z", None),
        (&night, "2026-12-31T03:00:00Z", Some("2026-12-31T12:00:00Z")),
        (&night, "2026-12-31T11:59:00Z", Some("2026-12-31T12:00:00Z")),
        (&night, "2026-12-31T12:00:00Z", None),
        (&noon, "2026-12-31T16:59:00Z", None),
        (&noon, "2026-12-31T17:00:00Z", Some("2026-12-31T18:00:00Z")),
        (&noon, "2026-12-31T18:00:00Z", None),
        (&daily, "2026-12-31T12:59:00Z", Some("2026-12-31T13:00:00Z")),
        (&daily, "2026-12-31T13:00:00Z", Some("2027-01-01T13:00:00Z")),
        (&daily, "2027-03-13T14:00:00Z", Some("2027-03-14T12:00:00Z")),
        // 02:30 does not exist on the night the clock goes forward: 03:30 it is.
        (&early, "2027-03-14T06:00:00Z", Some("2027-03-14T07:30:00Z")),
    ] {
        let rules: Rules = serde_json::from_value(rules.clone()).unwrap();
        let mut conn = t.pool.acquire().await.unwrap();
        let found = store::held_until(&mut conn, &rules, "America/New_York", at(now))
            .await
            .unwrap();
        assert_eq!(found, until.map(at), "{rules:?} at {now}");
    }
    t.drop_db().await;
}

#[tokio::test]
async fn what_a_day_brought_arrives_as_one_message() {
    let Some(t) = TestDb::new("notify_daily").await else {
        return;
    };
    let journal = Journal::new();
    let recorded = Recorded::new();
    recorded.answer(Method::Post, SLACK, 200, "ok");
    let n = notifier(&t, &journal, &recorded);
    let id = slack(
        &n,
        json!({"daily": "08:00", "libraries": ["films"], "people": ["Sam"]}),
    )
    .await;
    upgraded(&t, &journal, "1", "films").await;
    upgraded(&t, &journal, "2", "series").await;
    for by in ["Sam", "Alex"] {
        append(
            &t.pool,
            &journal,
            "request_added",
            ("request", by),
            json!({"kind": "movie", "requested_by": by}),
        )
        .await;
    }
    append(
        &t.pool,
        &journal,
        "engine_down",
        ("engine", "radarr"),
        json!({"error": "connection refused"}),
    )
    .await;

    // The problem goes at once. The file of the library and the request of the person wait; the
    // others are no business of this channel.
    let now = at("2026-12-31T14:00:00Z");
    let morning = at("2027-01-01T13:00:00Z");
    assert_eq!(n.dispatch_at(&Addressed, now).await.unwrap(), 1);
    assert_eq!(events(&of(&n, id).await), ["integration.down"]);
    assert_eq!(n.held().await.unwrap()[&id], (2, Some(morning)));
    assert_eq!(n.dispatch_at(&Addressed, now).await.unwrap(), 0);
    assert_eq!(n.held().await.unwrap()[&id].0, 2, "nothing twice");

    let place = Addressed.workspace();
    let before = morning - Span::seconds(1);
    assert_eq!(n.release(&place, before).await.unwrap(), 0);
    assert_eq!(n.release(&place, morning).await.unwrap(), 1);
    assert_eq!(n.release(&place, morning).await.unwrap(), 0);
    assert!(n.held().await.unwrap().is_empty());
    let rows = of(&n, id).await;
    assert_eq!(events(&rows), ["integration.down", "summary"]);
    let notice: Notice = serde_json::from_value(rows[1].notice.clone()).unwrap();
    assert_eq!(notice.subject, "2 notifications");
    assert_eq!(notice.link.as_deref(), Some(PAGE));
    let facts: Vec<(&str, &str)> = notice
        .facts
        .iter()
        .map(|f| (f.label.as_str(), f.value.as_str()))
        .collect();
    assert_eq!(facts, [("Request created", "Sam"), ("File upgraded", "1")]);
    assert_eq!(rows[1].event_id, notice.seq);

    assert_eq!(n.send_due(morning).await.unwrap(), 2);
    let Body::Json(text) = &recorded.calls_sent()[1].body else {
        panic!("Slack is sent JSON");
    };
    let body: Value = serde_json::from_str(text).unwrap();
    assert_eq!(body["text"], "Summary: 2 notifications");
    t.drop_db().await;
}

#[tokio::test]
async fn a_change_to_the_rules_counts_for_what_waits() {
    let Some(t) = TestDb::new("notify_rejudge").await else {
        return;
    };
    let journal = Journal::new();
    let recorded = Recorded::new();
    let n = notifier(&t, &journal, &recorded);
    let id = slack(&n, json!({"quiet": {"from": "22:00", "to": "07:00"}})).await;
    let place = Addressed.workspace();
    let night = at("2026-12-31T05:00:00Z");
    let morning = at("2026-12-31T12:00:00Z");

    // One that waited goes as itself, as soon as nothing holds it any more.
    upgraded(&t, &journal, "1", "films").await;
    assert_eq!(n.dispatch_at(&Addressed, night).await.unwrap(), 0);
    assert_eq!(n.held().await.unwrap()[&id], (1, Some(morning)));
    let change = patch(json!({"rules": {}}));
    n.change(id, &change, OWNER).await.unwrap();
    assert_eq!(n.held().await.unwrap()[&id], (1, None));
    assert_eq!(n.release(&place, night).await.unwrap(), 1);
    assert_eq!(events(&of(&n, id).await), ["file.upgraded"]);

    // Another time: it waits for that one. A library left out meanwhile drops what is from it.
    let daily =
        |libraries: Value| patch(json!({"rules": {"daily": "08:00", "libraries": libraries}}));
    n.change(id, &daily(json!([])), OWNER).await.unwrap();
    upgraded(&t, &journal, "2", "films").await;
    upgraded(&t, &journal, "3", "series").await;
    assert_eq!(n.dispatch_at(&Addressed, night).await.unwrap(), 0);
    n.change(id, &daily(json!(["series"])), OWNER)
        .await
        .unwrap();
    assert_eq!(n.release(&place, night).await.unwrap(), 0);
    let eight = at("2026-12-31T13:00:00Z");
    assert_eq!(n.held().await.unwrap()[&id], (2, Some(eight)));
    assert_eq!(n.release(&place, eight).await.unwrap(), 1);
    let rows = of(&n, id).await;
    assert_eq!(events(&rows), ["file.upgraded", "file.upgraded"]);
    assert_eq!(rows[1].notice["subject"], "3");

    // A change that names no rule leaves the wait as it is; a disabled channel waits for nothing.
    upgraded(&t, &journal, "4", "series").await;
    assert_eq!(n.dispatch_at(&Addressed, night).await.unwrap(), 0);
    let row = n
        .change(id, &patch(json!({"name": "Ops, renamed"})), OWNER)
        .await
        .unwrap();
    assert_eq!(row.rules.daily.as_deref(), Some("08:00"));
    assert_eq!(n.held().await.unwrap()[&id], (1, Some(eight)));
    n.change(id, &patch(json!({"enabled": false})), OWNER)
        .await
        .unwrap();
    assert!(n.held().await.unwrap().is_empty());

    // What makes no rule is refused by its key, and nothing of it is stored.
    let errors = invalid(
        n.change(
            id,
            &patch(json!({"rules": {"quiet": {"from": "10 pm", "to": "07:00"}}})),
            OWNER,
        )
        .await,
    );
    assert_eq!(errors["rules.quiet"], "A time like 08:00");
    let row = n.channel(id).await.unwrap().unwrap();
    assert_eq!(row.rules.daily.as_deref(), Some("08:00"));
    t.drop_db().await;
}

#[tokio::test]
async fn the_routes_show_what_waits_and_keep_the_people_from_a_key() {
    let Some(s) = Site::new("notify_rule_routes").await else {
        return;
    };
    sqlx::query(
        "INSERT INTO libraries (id, name, kind) VALUES ('films', 'Films', 'movie'), ('series', 'Television', 'show')",
    )
    .execute(&s.t.pool)
    .await
    .unwrap();
    let rules = json!({"libraries": ["films"], "people": ["Sam"], "quiet": null, "daily": "08:00",
                       "problemsNow": true});
    let (status, made) = s
        .owner(
            "POST",
            CHANNELS,
            json!({"type": "matrix", "name": "Room", "events": ["file.upgraded"], "rules": rules,
                   "settings": {"server": "https://matrix.example.org", "room": "!abc:example.org",
                                "token": "matrix-token-value"}}),
        )
        .await;
    assert_eq!(status, StatusCode::CREATED, "{made}");
    assert_eq!(made["rules"], rules);
    assert!(made.get("held").is_none());
    let one = format!("{CHANNELS}/{}", made["id"]);

    upgraded(&s.t, &s.st.journal, "1", "films").await;
    assert_eq!(s.st.notify.dispatch(&Addressed).await.unwrap(), 0);
    let (_, seen) = s.owner("GET", "/api/v1/notifications", Value::Null).await;
    assert_eq!(seen["channels"][0]["held"]["count"], 1);
    assert!(seen["channels"][0]["held"]["until"].is_string());
    assert_eq!(
        seen["libraries"],
        json!([{"id": "films", "label": "Films"}, {"id": "series", "label": "Television"}])
    );

    // A key reads no name, and what it writes back leaves the names as they are.
    let (_, keyed) = s.keyed("GET", "/api/v1/notifications", Value::Null).await;
    assert!(keyed.get("people").is_none());
    let mut read = keyed["channels"][0]["rules"].clone();
    assert_eq!(read["people"], json!([]));
    read["daily"] = json!("09:00");
    let (status, _) = s.keyed("PATCH", &one, json!({"rules": read})).await;
    assert_eq!(status, StatusCode::OK);
    let (_, seen) = s.owner("GET", "/api/v1/notifications", Value::Null).await;
    assert_eq!(seen["channels"][0]["rules"]["people"], json!(["Sam"]));
    assert_eq!(seen["channels"][0]["rules"]["daily"], "09:00");

    // An unknown rule is a mistake, not a rule that does nothing.
    let (status, _) = s
        .owner("PATCH", &one, json!({"rules": {"hourly": true}}))
        .await;
    assert!(status.is_client_error());
    // A Matrix room takes each message under a name of its own.
    s.recorded.answer(
        Method::Put,
        "https://matrix.example.org/_matrix/client/v3/rooms/",
        200,
        r#"{"event_id": "$1"}"#,
    );
    let (status, tested) = s.owner("POST", &format!("{one}/test"), Value::Null).await;
    assert_eq!(
        (status, &tested["ok"]),
        (StatusCode::OK, &json!(true)),
        "{tested}"
    );
    let sent = s.recorded.calls_sent();
    let call = sent.last().unwrap();
    assert_eq!(call.method, Method::Put);
    assert!(
        call.url.starts_with(
            "https://matrix.example.org/_matrix/client/v3/rooms/!abc:example.org/send/m.room.message/singularr-"
        ),
        "{}",
        call.url
    );
    s.t.drop_db().await;
}
