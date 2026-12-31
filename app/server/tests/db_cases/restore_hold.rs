//! The hold after a restore (backup part B2, #313): a restore ends every session and asks for the
//! hold, the first start writes it, and while it is open no sender sends (the outbox, the
//! notifications and their tests, the processing pass, the provider accounts) and every key is
//! refused. Only the owner, signed in, ends it, with the backup's time as shown; the act and the
//! notification that waited then go. A fresh install and an upgrade hold nothing. The mark of a
//! grab, the one sender outside these, is tested with its fixture (`native_grab`).

use super::*;
use serde_json::{Value, json};
use singularr::backup::{self, Setup};
use singularr::core::hold;
use singularr::core::journal::event;
use singularr::core::model::Event;
use singularr::face::session::{new_token, token_sha256};
use singularr::notify::model::Notice;
use singularr::notify::service::{ChannelInput, Describe, Notifier};
use singularr::processing::runs::{self, RunsDeps};
use singularr::requests::store as rs;

const OWNER: [(&str, &str); 1] = [("x-auth-request-email", "owner@example.com")];
/// The backup a restore loaded, as its event names it.
const TAKEN: &str = "2026-12-14T03:15:00.123456Z";
const SHA: &str = "4f1a0c3e2b5d6a7980f1e2d3c4b5a6978877665544332211ffeeddccbbaa0099";
/// The connection key of the backups these tests make.
const KEY: &str = "6b6b6b6b6b6b6b6b6b6b6b6b6b6b6b6b6b6b6b6b6b6b6b6b6b6b6b6b6b6b6b6b";

/// A restore's event that asks for the hold, as `backup::restore` writes it.
async fn restore_asks(pool: &PgPool, journal: &Journal) {
    let mut tx = journal.begin(pool).await.unwrap();
    tx.append_one(event(
        hold::RESTORED,
        "workspace",
        "workspace",
        "restore",
        json!({"folder": "/backups/singularr-20261214T031500Z", "taken_at": TAKEN,
               "dump_sha256": SHA, "verified": true, "hold": true}),
    ))
    .await
    .unwrap();
    tx.commit().await.unwrap();
}

/// A restore's event that asks for the hold, and the hold the first start writes for it.
pub(super) async fn held_by_restore(pool: &PgPool, journal: &Journal) -> hold::Hold {
    restore_asks(pool, journal).await;
    hold::take_up(pool)
        .await
        .unwrap()
        .expect("the first start writes the hold")
}

/// The owner's resume through the route, with the backup time the Resume page was given.
async fn resume(app: &axum::Router, headers: &[(&str, &str)], taken: &str) -> (StatusCode, Value) {
    let body = json!({ "backupTakenAt": taken }).to_string();
    let (status, _, answer) = call(app, "POST", "/api/v1/hold/resume", headers, Some(&body)).await;
    (status, answer)
}

/// The act's state.
async fn state_of(pool: &PgPool, act: i64) -> String {
    sqlx::query_scalar("SELECT state FROM acts WHERE id = $1")
        .bind(act)
        .fetch_one(pool)
        .await
        .unwrap()
}

/// The manager's grab: sent once, after the resume, and not before. While held the route
/// answers at once with the act pending, its send job waits on its queue, and nothing reaches
/// the manager.
#[tokio::test]
async fn a_held_act_stays_pending_and_is_sent_after_the_owner_resumes() {
    let Some(t) = TestDb::new("hold_act").await else {
        return;
    };
    let journal = Journal::new();
    let recorded = Recorded::new();
    let st = acting_managers(&t, &journal, &recorded, &acting_outbound(recorded.clone())).await;
    let app = routes::router(st.clone());
    let h = held_by_restore(&t.pool, &journal).await;
    let running = acts_runtime(&st);
    let grab = json!({"guid": GRAB_GUID, "indexerId": 17}).to_string();
    let asked = Instant::now();
    let (status, _, answer) = call(
        &app,
        "POST",
        "/api/v1/titles/movie-763215/grab",
        &OWNER,
        Some(&grab),
    )
    .await;
    assert_eq!(status, StatusCode::ACCEPTED, "{answer}");
    assert!(
        asked.elapsed() < Duration::from_secs(10),
        "the route did not wait for the send"
    );
    let act = answer["id"].as_i64().unwrap();
    assert_eq!(answer["state"], "pending");
    // The send job ran, found the hold, and went back to its queue, its attempt returned.
    let mut waited = None;
    for _ in 0..200 {
        waited = sqlx::query_as::<_, (String, i32, Option<String>)>(
            "SELECT state, attempts, error_class FROM jobs WHERE kind = 'act.send'
             AND payload ->> 'act' = $1::text",
        )
        .bind(act)
        .fetch_optional(&t.pool)
        .await
        .unwrap();
        if waited
            .as_ref()
            .is_some_and(|w| w.2.as_deref() == Some(hold::WAITING))
        {
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert_eq!(
        waited,
        Some(("queued".to_string(), 0, Some(hold::WAITING.to_string())))
    );
    assert_eq!(state_of(&t.pool, act).await, "pending");
    assert!(
        !acts_sent(&recorded)
            .iter()
            .any(|(m, at, _)| *m == Method::Post && at.ends_with("/release")),
        "{:?}",
        acts_sent(&recorded)
    );
    // The sweep leaves it: its send is queued.
    st.outbox().sweep(Duration::ZERO, 100).await.unwrap();
    assert_eq!(state_of(&t.pool, act).await, "pending");

    let taken = h.backup_taken_at.to_rfc3339();
    let (status, view) = resume(&app, &OWNER, &taken).await;
    assert_eq!(status, StatusCode::OK, "{view}");
    assert_eq!(view["held"], false);
    acts_rest(&t.pool).await;
    running.stop().await;
    assert_ne!(state_of(&t.pool, act).await, "pending");
    let grabs: Vec<_> = acts_sent(&recorded)
        .into_iter()
        .filter(|(m, at, _)| *m == Method::Post && at.ends_with("/release"))
        .collect();
    assert_eq!(grabs.len(), 1, "{grabs:?}");
    t.drop_db().await;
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
                kind: None,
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

/// An email channel told when an integration goes offline.
fn mail_channel() -> ChannelInput {
    serde_json::from_value(
        json!({"type": "email", "name": "Mail", "events": ["integration.down"],
        "settings": {"host": "smtp.example.org", "from": "singularr@example.org",
                     "to": ["owner@example.org"], "user": "singularr",
                     "password": "mail-password-value"}}),
    )
    .unwrap()
}

/// A notification is written while held and waits; it is delivered after the resume.
#[tokio::test]
async fn a_held_notification_waits_and_is_delivered_after_the_resume() {
    let Some(t) = TestDb::new("hold_notify").await else {
        return;
    };
    let journal = Journal::new();
    let recorded = Recorded::new();
    let mails = singularr::core::smtp::recorded::Recorded::new();
    let n = Notifier::new(
        t.pool.clone(),
        journal.clone(),
        outbound(recorded.clone()),
        mails.clone(),
    );
    let channel = n
        .create(&mail_channel(), "user:owner@example.com")
        .await
        .unwrap();
    let h = held_by_restore(&t.pool, &journal).await;
    let mut tx = journal.begin(&t.pool).await.unwrap();
    tx.append_one(event(
        "engine_down",
        "engine",
        "radarr",
        "sync:test",
        json!({"error": "connection refused"}),
    ))
    .await
    .unwrap();
    tx.commit().await.unwrap();
    assert_eq!(n.dispatch(&Plain).await.unwrap(), 1, "written while held");
    assert_eq!(n.send_due(chrono::Utc::now()).await.unwrap(), 0);
    assert!(mails.sent().is_empty());
    let waiting: Vec<String> =
        sqlx::query_scalar("SELECT state FROM notification_deliveries WHERE channel_id = $1")
            .bind(channel.id)
            .fetch_all(&t.pool)
            .await
            .unwrap();
    assert_eq!(waiting, ["pending"]);
    // What waited for a channel's own time stays as well, however long ago its time was.
    let evening = n
        .create(
            &ChannelInput {
                rules: serde_json::from_value(json!({"daily": "08:00", "problemsNow": false}))
                    .unwrap(),
                ..mail_channel()
            },
            "user:owner@example.com",
        )
        .await
        .unwrap();
    sqlx::query(
        "INSERT INTO notification_held (channel_id, event_id, event, notice, due_at)
         SELECT $1, event_id, event, notice, now() - interval '3 days'
         FROM notification_deliveries WHERE channel_id = $2",
    )
    .bind(evening.id)
    .bind(channel.id)
    .execute(&t.pool)
    .await
    .unwrap();
    let release = async || {
        n.release(&Plain.workspace(), chrono::Utc::now())
            .await
            .unwrap()
    };
    assert_eq!(release().await, 0);

    let resumed = hold::resume(
        &t.pool,
        &journal,
        "user:owner@example.com",
        h.backup_taken_at,
    )
    .await
    .unwrap();
    assert!(matches!(resumed, hold::Resumed::Ended(_)), "{resumed:?}");
    assert_eq!(n.send_due(chrono::Utc::now()).await.unwrap(), 1);
    assert_eq!(mails.sent().len(), 1);
    assert_eq!(release().await, 1);
    t.drop_db().await;
}

/// A test message is a send at once: refused while held, the hold named, and nothing sent.
#[tokio::test]
async fn a_test_message_is_refused_while_held() {
    let Some(t) = TestDb::new("hold_ntest").await else {
        return;
    };
    let journal = Journal::new();
    let st = state_with(&t.pool, journal.clone(), &[]);
    let app = routes::router(st.clone());
    let channel = st
        .notify
        .create(&mail_channel(), "user:owner@example.com")
        .await
        .unwrap();
    held_by_restore(&t.pool, &journal).await;
    let (status, _, saved) = call(
        &app,
        "POST",
        &format!("/api/v1/notifications/channels/{}/test", channel.id),
        &OWNER,
        None,
    )
    .await;
    assert_eq!(status, StatusCode::CONFLICT, "{saved}");
    assert_eq!(saved["code"], hold::CODE);
    let unsaved = json!({"type": "email", "settings": {"host": "smtp.example.org",
        "from": "singularr@example.org", "to": ["owner@example.org"]}})
    .to_string();
    let (status, _, refused) = call(
        &app,
        "POST",
        "/api/v1/notifications/test",
        &OWNER,
        Some(&unsaved),
    )
    .await;
    assert_eq!(status, StatusCode::CONFLICT, "{refused}");
    assert_eq!(refused["code"], hold::CODE);
    let tests: i64 = sqlx::query_scalar("SELECT count(*) FROM notification_deliveries")
        .fetch_one(&t.pool)
        .await
        .unwrap();
    assert_eq!(tests, 0);
    t.drop_db().await;
}

/// The processing controller's pass starts nothing while held: no run is staged or handed over,
/// no kept original is released, and the worker is not called at all. After the resume it runs.
#[tokio::test]
async fn the_processing_pass_starts_nothing_while_held() {
    let Some(t) = TestDb::new("hold_runs").await else {
        return;
    };
    let journal = Journal::new();
    let recorded = Recorded::new();
    record_worker(&recorded);
    let st = state_on(
        &t.pool,
        journal.clone(),
        &[("TDARR_URL", TDARR)],
        recorded.clone(),
    );
    let deps = RunsDeps {
        pool: st.pool.clone(),
        journal: st.journal.clone(),
        engines: st.engines.clone(),
        settings: st.settings.clone(),
        flows: None,
        sync: true,
    };
    let tdarr = st.engines.processor("tdarr").unwrap().clone();
    let h = held_by_restore(&t.pool, &journal).await;
    let done = runs::pass(&deps, &tdarr).await.unwrap();
    assert_eq!(
        (done.staged, done.handed, done.moved, done.closed),
        (0, 0, 0, 0)
    );
    assert_eq!(recorded.calls_sent().len(), 0, "{:?}", recorded.urls_seen());
    hold::resume(
        &t.pool,
        &journal,
        "user:owner@example.com",
        h.backup_taken_at,
    )
    .await
    .unwrap();
    let _ = runs::pass(&deps, &tdarr).await;
    assert!(!recorded.calls_sent().is_empty(), "the pass runs again");
    t.drop_db().await;
}

/// Saving or testing a tracker account reaches the acquisition worker, which signs in to the
/// tracker: both are refused while held, the hold named.
#[tokio::test]
async fn provider_account_changes_are_refused_while_held() {
    let Some(t) = TestDb::new("hold_accounts").await else {
        return;
    };
    let journal = Journal::new();
    let st = state_with(&t.pool, journal.clone(), &[]);
    let app = routes::router(st.clone());
    held_by_restore(&t.pool, &journal).await;
    let edit = json!({"revision": 1, "cookie": "session=fixture"}).to_string();
    for (method, path) in [
        ("PUT", "/api/v1/indexer-accounts/tracker"),
        ("POST", "/api/v1/indexer-accounts/tracker/test"),
    ] {
        let (status, _, refused) = call(&app, method, path, &OWNER, Some(&edit)).await;
        assert_eq!(status, StatusCode::CONFLICT, "{method} {path}: {refused}");
        assert_eq!(refused["code"], hold::CODE, "{method} {path}");
    }
    t.drop_db().await;
}

/// Every key is refused while held, a read too, with the hold named, and its last use is not
/// touched. After the resume it reads again.
#[tokio::test]
async fn every_key_is_refused_while_held() {
    let Some(t) = TestDb::new("hold_keys").await else {
        return;
    };
    let journal = Journal::new();
    let st = state_with(&t.pool, journal.clone(), &[]);
    let app = routes::router(st.clone());
    let (bearer, id) = granted(&st, "reader", vec![]).await;
    let h = held_by_restore(&t.pool, &journal).await;
    let key = [("authorization", bearer.as_str())];
    for path in ["/api/v1/whoami", "/api/v1/system"] {
        let (status, _, refused) = call(&app, "GET", path, &key, None).await;
        assert_eq!(status, StatusCode::CONFLICT, "{path}: {refused}");
        assert_eq!(refused["code"], hold::CODE, "{path}");
        assert!(
            refused["detail"]
                .as_str()
                .is_some_and(|d| d.contains("2026-12-14T03:15:00Z")),
            "{refused}"
        );
    }
    let used: Option<chrono::DateTime<chrono::Utc>> =
        sqlx::query_scalar("SELECT last_used FROM api_keys WHERE id = $1")
            .bind(id)
            .fetch_one(&t.pool)
            .await
            .unwrap();
    assert_eq!(used, None);
    hold::resume(
        &t.pool,
        &journal,
        "user:owner@example.com",
        h.backup_taken_at,
    )
    .await
    .unwrap();
    let (status, _, me) = call(&app, "GET", "/api/v1/whoami", &key, None).await;
    assert_eq!(status, StatusCode::OK, "{me}");
    t.drop_db().await;
}

/// Only the owner resumes, signed in, with the backup time the page showed: a key, a viewer's
/// session and a stale time are refused and leave the hold. The page's view counts what waits.
/// A resume with no hold changes nothing and answers 200.
#[tokio::test]
async fn only_the_owner_resumes_with_the_backup_time_shown() {
    let Some(t) = TestDb::new("hold_resume").await else {
        return;
    };
    let journal = Journal::new();
    let st = state_with(&t.pool, journal.clone(), &[]);
    let app = routes::router(st.clone());
    let (bearer, _) = granted(&st, "everything", vec![Grant::whole(Area::All)]).await;
    rs::set_portal_viewer(&t.pool, 1_000_007, "Viewer", true)
        .await
        .unwrap();
    let viewer = new_token();
    rs::insert_session(
        &t.pool,
        &token_sha256(&viewer),
        1_000_007,
        chrono::Utc::now() + chrono::Duration::days(1),
    )
    .await
    .unwrap();
    let h = held_by_restore(&t.pool, &journal).await;
    sqlx::query(
        "INSERT INTO acts (integration, kind, action, idempotency_key, request_hash, request, state, actor)
         VALUES ('radarr', 'manager', 'search', 'held-1', 'fixture', '{}', 'pending', 'user:o')",
    )
    .execute(&t.pool)
    .await
    .unwrap();

    let view = get_ok(&app, "/api/v1/hold").await;
    assert_eq!(view["held"], true, "{view}");
    assert_eq!(view["backupSha256"], SHA);
    let shown = view["backupTakenAt"].as_str().unwrap().to_string();
    assert_eq!(
        chrono::DateTime::parse_from_rfc3339(&shown).unwrap(),
        h.backup_taken_at
    );
    assert_eq!(
        view["waiting"],
        json!({"acts": 1, "notifications": 0, "runs": 0, "keys": 1})
    );

    let (status, refused) = resume(&app, &[("authorization", bearer.as_str())], &shown).await;
    assert_eq!(status, StatusCode::CONFLICT, "{refused}");
    assert_eq!(refused["code"], hold::CODE);
    // A viewer is never an owner API caller. This checks that boundary alone.
    let cookie = format!("__Host-mq_session={viewer}");
    let (status, refused) = resume(&app, &[("cookie", cookie.as_str())], &shown).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED, "{refused}");
    let stale = (h.backup_taken_at + chrono::Duration::seconds(1)).to_rfc3339();
    let (status, refused) = resume(&app, &OWNER, &stale).await;
    assert_eq!(status, StatusCode::CONFLICT, "{refused}");
    assert_eq!(refused["code"], "singularr.conflict");
    assert!(hold::held(&t.pool).await.unwrap().is_some(), "still held");

    let (status, view) = resume(&app, &OWNER, &shown).await;
    assert_eq!(status, StatusCode::OK, "{view}");
    assert_eq!(view["held"], false);
    assert_eq!(hold::held(&t.pool).await.unwrap(), None);
    let resumed: Vec<(String, Value)> =
        sqlx::query_as("SELECT actor, body FROM events WHERE kind = $1")
            .bind(hold::RESUMED)
            .fetch_all(&t.pool)
            .await
            .unwrap();
    assert_eq!(resumed.len(), 1, "{resumed:?}");
    assert_eq!(resumed[0].0, "user:owner@example.com");
    assert_eq!(resumed[0].1["backup_sha256"], SHA);
    let (by, at): (Option<String>, Option<chrono::DateTime<chrono::Utc>>) =
        sqlx::query_as("SELECT resumed_by, resumed_at FROM workspace_holds WHERE id = $1")
            .bind(h.id)
            .fetch_one(&t.pool)
            .await
            .unwrap();
    assert_eq!(by.as_deref(), Some("user:owner@example.com"));
    assert!(at.is_some());

    // Again, with no hold: 200, nothing changed, nothing journaled.
    let (status, view) = resume(&app, &OWNER, &shown).await;
    assert_eq!(status, StatusCode::OK, "{view}");
    assert_eq!(view["held"], false);
    let events: i64 = sqlx::query_scalar("SELECT count(*) FROM events WHERE kind = $1")
        .bind(hold::RESUMED)
        .fetch_one(&t.pool)
        .await
        .unwrap();
    assert_eq!(events, 1);
    // Once resumed the key still has no access to either route.
    let (status, refused) = resume(&app, &[("authorization", bearer.as_str())], &shown).await;
    assert_eq!(status, StatusCode::FORBIDDEN, "{refused}");
    let (status, _, refused) = call(
        &app,
        "GET",
        "/api/v1/hold",
        &[("authorization", bearer.as_str())],
        None,
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN, "{refused}");
    t.drop_db().await;
}

/// The new restore replaces the hold that its backup carried. Two starts
/// picking it up together close the first hold and create only one new row.
#[tokio::test]
async fn a_restore_replaces_a_carried_hold_once_across_two_starts() {
    let Some(t) = TestDb::new("hold_carried").await else {
        return;
    };
    let journal = Journal::new();
    let original = held_by_restore(&t.pool, &journal).await;
    restore_asks(&t.pool, &journal).await;
    let asked = hold::asked(&t.pool).await.unwrap().unwrap();
    let (first, second) = tokio::try_join!(hold::take_up(&t.pool), hold::take_up(&t.pool)).unwrap();
    assert_ne!(first.is_some(), second.is_some());
    let replacement = first.or(second).unwrap();
    assert_ne!(original.id, replacement.id);
    assert_eq!(hold::held(&t.pool).await.unwrap(), Some(replacement));
    assert_eq!(hold::asked(&t.pool).await.unwrap(), None);
    let rows: Vec<(i64, bool, Option<String>, i64)> = sqlx::query_as(
        "SELECT id, resumed_at IS NOT NULL, resumed_by, restored_event
         FROM workspace_holds ORDER BY id",
    )
    .fetch_all(&t.pool)
    .await
    .unwrap();
    assert_eq!(rows.len(), 2);
    assert_eq!(rows[0].0, original.id);
    assert!(rows[0].1);
    assert_eq!(rows[0].2.as_deref(), Some("restore"));
    assert!(!rows[1].1);
    assert_eq!(rows[1].2, None);
    assert_eq!(rows[1].3, asked.event);
    t.drop_db().await;
}

/// A fresh install is not held, and neither is an upgrade from the migration before the hold's,
/// even of a database an earlier version restored (its restore asked for no hold).
#[tokio::test]
async fn a_fresh_install_and_an_upgrade_are_not_held() {
    let Some(fresh) = TestDb::new("hold_fresh").await else {
        return;
    };
    let st = state_with(&fresh.pool, Journal::new(), &[]);
    let view = get_ok(&routes::router(st), "/api/v1/hold").await;
    assert_eq!(view["held"], false, "{view}");
    assert_eq!(hold::held(&fresh.pool).await.unwrap(), None);
    fresh.drop_db().await;

    let upgraded = TestDb::bare("hold_upgrade").await.unwrap();
    db::MIGRATOR.run_to(91, &upgraded.pool).await.unwrap();
    sqlx::query(
        "INSERT INTO events (kind, subject_type, subject_id, actor, body)
         VALUES ('workspace_restored', 'workspace', 'workspace', 'restore',
                 jsonb_build_object('taken_at', $1::text, 'dump_sha256', $2::text))",
    )
    .bind(TAKEN)
    .bind(SHA)
    .execute(&upgraded.pool)
    .await
    .unwrap();
    db::migrate(&upgraded.pool).await.unwrap();
    assert_eq!(hold::held(&upgraded.pool).await.unwrap(), None);
    let st = state_with(&upgraded.pool, Journal::new(), &[]);
    let view = get_ok(&routes::router(st), "/api/v1/hold").await;
    assert_eq!(view["held"], false, "{view}");
    upgraded.drop_db().await;
}

/// Restore ends every session the backup carried. An owner session left out of the dump
/// cannot count as ended by restore. The first start writes the hold with the backup's time
/// and digest, and a second start writes no other. The source is never held.
#[tokio::test]
async fn a_restore_ends_every_session_and_holds_from_the_first_start() {
    let Some(source) = TestDb::new("hold_src").await else {
        return;
    };
    sqlx::query(
        "INSERT INTO owner_sessions (token_sha256, csrf_sha256, started_at, seen_at, ends_at)
         VALUES (repeat('a', 64), repeat('b', 64), now(), now(), now() + interval '1 day')",
    )
    .execute(&source.pool)
    .await
    .unwrap();
    rs::set_portal_viewer(&source.pool, 1_000_007, "Viewer", true)
        .await
        .unwrap();
    let viewer = new_token();
    rs::insert_session(
        &source.pool,
        &token_sha256(&viewer),
        1_000_007,
        chrono::Utc::now() + chrono::Duration::days(1),
    )
    .await
    .unwrap();
    assert!(
        rs::face_session(&source.pool, &viewer)
            .await
            .unwrap()
            .is_some()
    );
    let keys = Folder::new("hold-keys");
    let out = Folder::new("hold-out");
    let base = std::env::var("SINGULARR_TEST_DATABASE_URL").unwrap();
    let base = base
        .rsplit_once('/')
        .map(|(b, _)| b)
        .unwrap_or(&base)
        .to_string();
    let setup = Setup {
        database_url: format!("{base}/{}", source.name),
        dir: out.0.clone(),
        pg_bin: Some(
            std::env::var_os("SINGULARR_PG_BIN")
                .map(std::path::PathBuf::from)
                .unwrap_or_else(|| std::path::PathBuf::from("/usr/lib/postgresql/18/bin")),
        ),
        data_dir: keys.0.clone(),
        connection_key: Some(KEY.to_string()),
    };
    let made = backup::backup(&setup).await.unwrap();
    let owner_omitted = made.manifest.left_out.iter().any(|t| t == "owner_sessions");
    let owner_rows = made
        .manifest
        .tables
        .iter()
        .find(|t| t.name == "owner_sessions")
        .map(|t| t.rows);
    assert_eq!(owner_rows, (!owner_omitted).then_some(1));
    let target = TestDb::bare("hold_tgt").await.unwrap();
    let on_target = Setup {
        database_url: format!("{base}/{}", target.name),
        ..setup.clone()
    };
    backup::restore(&on_target, &made.folder, false)
        .await
        .unwrap();

    let sessions: i64 = sqlx::query_scalar("SELECT count(*) FROM owner_sessions")
        .fetch_one(&target.pool)
        .await
        .unwrap();
    assert_eq!(sessions, 0);
    assert!(
        rs::face_session(&target.pool, &viewer)
            .await
            .unwrap()
            .is_none()
    );
    let body: Value =
        sqlx::query_scalar("SELECT body FROM events WHERE kind = 'workspace_restored'")
            .fetch_one(&target.pool)
            .await
            .unwrap();
    assert_eq!(body["hold"], true, "{body}");
    assert_eq!(
        (&body["sessions_ended"], &body["viewer_sessions_ended"]),
        (&json!(owner_rows.unwrap_or(0)), &json!(1)),
        "{body}"
    );
    // Nothing runs before the first start, and that start writes the hold.
    assert_eq!(hold::held(&target.pool).await.unwrap(), None);
    db::migrate(&target.pool).await.unwrap();
    let h = hold::held(&target.pool)
        .await
        .unwrap()
        .expect("held from the first start");
    assert_eq!(h.backup_taken_at, made.manifest.taken_at);
    assert_eq!(h.backup_sha256, made.manifest.dump.sha256);
    db::migrate(&target.pool).await.unwrap();
    let holds: i64 = sqlx::query_scalar("SELECT count(*) FROM workspace_holds")
        .fetch_one(&target.pool)
        .await
        .unwrap();
    assert_eq!(holds, 1);
    assert_eq!(hold::held(&source.pool).await.unwrap(), None);
    target.drop_db().await;
    source.drop_db().await;
}

/// Run the down script of 0092 as one string on one connection. A refusal leaves the script's
/// own transaction aborted: it is rolled back before the connection goes back to the pool.
async fn roll_back_0092(pool: &PgPool) -> Result<(), sqlx::Error> {
    let down = std::fs::read_to_string(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/rollback/0092_workspace_hold.sql"
    ))
    .expect("server/rollback/0092_workspace_hold.sql");
    let mut conn = pool.acquire().await?;
    let done = sqlx::raw_sql(sqlx::AssertSqlSafe(down))
        .execute(&mut *conn)
        .await
        .map(|_| ());
    if done.is_err() {
        sqlx::raw_sql("ROLLBACK").execute(&mut *conn).await?;
    }
    done
}

/// After loading a backup and before recording its restore, only the
/// unfinished restore marker protects the workspace. No hold exists yet.
#[tokio::test]
async fn the_down_script_of_0092_waits_for_an_unfinished_restore() {
    let Some(t) = TestDb::bare("hold_loading").await else {
        return;
    };
    db::MIGRATOR.run_to(92, &t.pool).await.unwrap();
    sqlx::query(
        "CREATE TABLE public.singularr_restore_open (started_at timestamptz NOT NULL DEFAULT now())",
    )
    .execute(&t.pool)
    .await
    .unwrap();
    assert!(db::restore_finished(&t.pool).await.is_err());
    assert_eq!(hold::asked(&t.pool).await.unwrap(), None);
    assert_eq!(hold::held(&t.pool).await.unwrap(), None);
    let refused = roll_back_0092(&t.pool)
        .await
        .expect_err("the down script refuses during a restore");
    assert!(refused.to_string().contains("unfinished"), "{refused}");
    let applied: bool = sqlx::query_scalar(
        "SELECT EXISTS (SELECT FROM _sqlx_migrations WHERE version = 92 AND success)",
    )
    .fetch_one(&t.pool)
    .await
    .unwrap();
    assert!(applied);
    assert_eq!(hold::held(&t.pool).await.unwrap(), None);
    assert!(db::restore_finished(&t.pool).await.is_err());
    t.drop_db().await;
}

/// The down script of 0092 refuses while a hold is open, and once resumed drops the table; the
/// upgrade then applies again and writes no hold for the restore that was resumed.
#[tokio::test]
async fn the_down_script_of_0092_waits_for_the_resume_and_applies_again() {
    let Some(t) = TestDb::bare("hold_down").await else {
        return;
    };
    db::MIGRATOR.run_to(92, &t.pool).await.unwrap();
    let journal = Journal::new();
    restore_asks(&t.pool, &journal).await;
    let asked = hold::asked(&t.pool).await.unwrap().unwrap();
    assert_eq!(hold::held(&t.pool).await.unwrap(), None);
    let refused = roll_back_0092(&t.pool)
        .await
        .expect_err("the down script refuses before the first start writes the hold");
    assert!(refused.to_string().contains("pending"), "{refused}");
    assert_eq!(hold::asked(&t.pool).await.unwrap(), Some(asked));
    let h = hold::take_up(&t.pool).await.unwrap().unwrap();
    let refused = roll_back_0092(&t.pool)
        .await
        .expect_err("the down script refuses while held");
    assert!(refused.to_string().contains("resume first"), "{refused}");
    hold::resume(
        &t.pool,
        &journal,
        "user:owner@example.com",
        h.backup_taken_at,
    )
    .await
    .unwrap();
    roll_back_0092(&t.pool).await.unwrap();
    let gone: bool = sqlx::query_scalar("SELECT to_regclass('public.workspace_holds') IS NULL")
        .fetch_one(&t.pool)
        .await
        .unwrap();
    assert!(gone);
    db::MIGRATOR.run_to(92, &t.pool).await.unwrap();
    assert_eq!(hold::take_up(&t.pool).await.unwrap(), None);
    // The hold table has been recreated. The later resume in the journal
    // must still allow rollback without a matching hold row.
    roll_back_0092(&t.pool).await.unwrap();
    db::MIGRATOR.run_to(92, &t.pool).await.unwrap();
    restore_asks(&t.pool, &journal).await;
    // A later restore that requested no hold supersedes the earlier request.
    sqlx::query(
        "INSERT INTO events (kind, subject_type, subject_id, actor, body)
         VALUES ('workspace_restored', 'workspace', 'workspace', 'restore', '{}')",
    )
    .execute(&t.pool)
    .await
    .unwrap();
    assert_eq!(hold::asked(&t.pool).await.unwrap(), None);
    roll_back_0092(&t.pool).await.unwrap();
    t.drop_db().await;
}

/// `singularrd doctor` reports the hold: none; asked for by a restore, before the first start;
/// then open, with its backup's time. Without a database it says nothing of it.
#[tokio::test]
async fn the_doctor_reports_the_hold() {
    let Some(t) = TestDb::new("hold_doctor").await else {
        return;
    };
    let none = backup::hold_line(Some(&t.pool)).await.unwrap();
    assert_eq!((none.warn, none.found.as_str()), (false, "none"));
    let journal = Journal::new();
    restore_asks(&t.pool, &journal).await;
    let asked = backup::hold_line(Some(&t.pool)).await.unwrap();
    assert!(
        asked.warn && asked.found.contains("holds from the next start"),
        "{}",
        asked.found
    );
    hold::take_up(&t.pool).await.unwrap();
    let held = backup::hold_line(Some(&t.pool)).await.unwrap();
    assert!(
        held.warn && held.found.contains("backup of 2026-12-14T03:15:00Z"),
        "{}",
        held.found
    );
    assert!(backup::hold_line(None).await.is_none());
    t.drop_db().await;
}
