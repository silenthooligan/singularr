//! A private receipt, a disposable SMTP transport and a real restricted portal role.
use super::super::{Area, Grant, granted};
use super::*;
use rs::updates::{self, Invite};
use singularr::core::{
    outbound::{Allowlist, Outbound},
    smtp::recorded::Recorded as Mails,
};
use singularr::notify::service::Notifier;
const ACTOR: &str = "user:owner@example.com";

async fn mail(fx: &monitoring::Fx) -> (Notifier, std::sync::Arc<Mails>, Invite) {
    let mails = Mails::new();
    let out = Outbound::with_transport(Allowlist::default(), fx.recorded.clone());
    let n = Notifier::new(fx.t.pool.clone(), fx.st.journal.clone(), out, mails.clone());
    let c=n.create(&serde_json::from_value(json!({"type":"email","name":"Private",
       "settings":{"host":"smtp.example.org","from":"singularr@example.org","to":["viewer@example.org"],
         "user":"singularr","password":"fixture-mail-value"}})).unwrap(),ACTOR).await.unwrap();
    (
        n,
        mails,
        Invite {
            channel_id: c.id,
            revision: c.updated_at,
            confirm: true,
        },
    )
}

fn code(mails: &Mails) -> String {
    mails
        .sent()
        .last()
        .unwrap()
        .1
        .text
        .lines()
        .find(|l| l.len() == 32)
        .unwrap()
        .to_string()
}

#[tokio::test]
async fn request_updates_require_a_verified_viewer_and_never_repeat_a_download() {
    let Some(fx) = monitoring::setup("private_mail").await else {
        return;
    };
    let pool = &fx.t.pool;
    let portal = Portal::open(&fx.t).await;
    let token = portal.viewer(pool, 5001, "First", false).await;
    let other = portal.viewer(pool, 5002, "Second", false).await;
    let (n, mails, invite) = mail(&fx).await;
    assert!(
        !n.invite_request_recipient("key:1:all", 5001, &invite)
            .await
            .unwrap()
    );
    assert!(
        n.invite_request_recipient(ACTOR, 5001, &invite)
            .await
            .unwrap()
    );
    assert!(
        !n.invite_request_recipient(ACTOR, 5002, &invite)
            .await
            .unwrap()
    );
    let proof = code(&mails);
    let (_, settings) = updates::inbox(&portal.face, &token, None).await.unwrap();
    let recipient = settings.unwrap();
    assert!(!recipient.verified && !recipient.decisions && !recipient.availability);
    assert!(
        !updates::choose(&portal.face, &other, recipient.id, Some(&proof), true, true)
            .await
            .unwrap()
    );
    assert!(
        !updates::choose(
            &portal.face,
            &token,
            recipient.id,
            Some("invalid"),
            true,
            true
        )
        .await
        .unwrap()
    );
    assert!(
        updates::choose(&portal.face, &token, recipient.id, Some(&proof), true, true)
            .await
            .unwrap()
    );
    assert!(
        !updates::choose(
            &portal.face,
            &token,
            recipient.id,
            Some(&proof),
            false,
            false
        )
        .await
        .unwrap()
    );
    let id = portal.ask(&fx.st, &token, "movie", 603, &[], None).await;
    approve(&fx.app, id).await;
    let (own, settings) = updates::inbox(&portal.face, &token, None).await.unwrap();
    assert!(settings.unwrap().verified);
    assert_eq!(
        own.iter().map(|u| u.stage.as_str()).collect::<Vec<_>>(),
        ["approved", "created"]
    );
    assert_eq!(own[0].intent_id, id);
    let (hidden, prefs) = updates::inbox(&portal.face, &other, None).await.unwrap();
    assert!(hidden.is_empty() && prefs.is_none());
    let url = "/api/v1/requests/updates";
    let (basic, _) = granted(&fx.st, "Read", vec![]).await;
    let (status, _, channels) = call(
        &fx.app,
        "GET",
        "/api/v1/notifications",
        &[("authorization", &basic)],
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert!(
        !channels.to_string().contains("viewer@example.org"),
        "{channels}"
    );
    assert!(
        get_ok(&fx.app, "/api/v1/notifications")
            .await
            .to_string()
            .contains("viewer@example.org")
    );
    let (settings, _) = granted(&fx.st, "Feed", vec![Grant::only(Area::Settings, &[])]).await;
    assert_eq!(
        call(&fx.app, "GET", url, &[("authorization", &basic)], None)
            .await
            .0,
        StatusCode::FORBIDDEN
    );
    let (status, _, feed) = call(&fx.app, "GET", url, &[("authorization", &settings)], None).await;
    assert_eq!(status, StatusCode::OK, "{feed}");
    assert_eq!(feed[1]["version"], 1);
    assert_eq!(feed[1]["event"], "request.approved");
    assert_eq!(feed[1]["mailState"], "pending");
    let cursor = own[0].id;
    assert_eq!(
        get_ok(&fx.app, &format!("{url}?after={cursor}")).await,
        json!([])
    );
    let preview = format!("{url}/{cursor}/preview");
    assert_eq!(
        call(
            &fx.app,
            "GET",
            &preview,
            &[("authorization", &settings)],
            None
        )
        .await
        .0,
        StatusCode::FORBIDDEN
    );
    let preview = get_ok(&fx.app, &preview).await;
    assert_eq!(mails.sent().len(), 1);
    mails.refuse("535 fixture credentials refused");
    assert_eq!(n.send_request_updates().await.unwrap(), 1);
    assert_eq!(n.send_request_updates().await.unwrap(), 0);
    assert_eq!(get_ok(&fx.app, url).await[1]["mailState"], "refused");
    let replay = format!("{url}/{cursor}/replay");
    let body = json!({"confirm":true,"attempts":1}).to_string();
    assert_eq!(
        call(
            &fx.app,
            "POST",
            &replay,
            &[("authorization", &settings)],
            Some(&body)
        )
        .await
        .0,
        StatusCode::FORBIDDEN
    );
    for status in [StatusCode::OK, StatusCode::CONFLICT] {
        assert_eq!(
            call(&fx.app, "POST", &replay, &OWNER, Some(&body)).await.0,
            status
        );
    }
    let (a, b) = tokio::join!(n.send_request_updates(), n.send_request_updates());
    assert_eq!(a.unwrap() + b.unwrap(), 1);
    assert_eq!(mails.sent().len(), 3);
    assert_eq!(
        mails.sent()[2].1.subject,
        preview["subject"].as_str().unwrap()
    );
    assert_eq!(mails.sent()[2].1.text, preview["body"].as_str().unwrap());
    let again = get_ok(&fx.app, url).await;
    assert_eq!(again[1]["id"], feed[1]["id"]);
    assert_eq!(again[1]["mailState"], "sent");
    assert_eq!(again[1]["attempts"], 2);
    let logged: String = sqlx::query_scalar("SELECT string_agg(body::text,',') FROM events")
        .fetch_one(pool)
        .await
        .unwrap();
    // Read without its times: a fraction of a second may hold the digits of the viewer's id.
    let mut told = again.clone();
    for update in told.as_array_mut().unwrap() {
        let update = update.as_object_mut().unwrap();
        assert!(update.remove("at").is_some() && update.remove("attemptedAt").is_some());
    }
    for secret in [
        "First",
        "Second",
        "5001",
        "viewer@example.org",
        "fixture-mail-value",
        &proof,
    ] {
        assert!(!told.to_string().contains(secret), "{again}");
    }
    assert!(!logged.contains(&proof));
    assert_eq!(
        sqlx::query_scalar::<_, i64>("SELECT count(*) FROM request_mail_choices")
            .fetch_one(pool)
            .await
            .unwrap(),
        0
    );
    assert_eq!(
        sqlx::query_scalar::<_, i64>("SELECT count(*) FROM native_requests")
            .fetch_one(pool)
            .await
            .unwrap(),
        1
    );
    portal.close(fx.t).await;
}

#[tokio::test]
async fn request_updates_block_expired_reused_reassigned_and_revoked_mail() {
    let Some(fx) = monitoring::setup("private_revoke").await else {
        return;
    };
    let pool = &fx.t.pool;
    let portal = Portal::open(&fx.t).await;
    let token = portal.viewer(pool, 5001, "First", false).await;
    let (n, mails, invite) = mail(&fx).await;
    assert!(
        n.invite_request_recipient(ACTOR, 5001, &invite)
            .await
            .unwrap()
    );
    let id = updates::recipients(pool).await.unwrap()[0].id;
    sqlx::query("UPDATE request_recipients SET expires_at=now()-interval '1 second'")
        .execute(pool)
        .await
        .unwrap();
    assert!(
        !updates::choose(&portal.face, &token, id, Some(&code(&mails)), true, true)
            .await
            .unwrap()
    );
    assert!(
        updates::remove(pool, &fx.st.journal, ACTOR, id)
            .await
            .unwrap()
    );
    let old = code(&mails);
    assert!(
        n.invite_request_recipient(ACTOR, 5001, &invite)
            .await
            .unwrap()
    );
    let binding = updates::recipients(pool).await.unwrap()[0].id;
    assert!(
        !updates::choose(&portal.face, &token, binding, Some(&old), true, true)
            .await
            .unwrap()
    );
    assert!(
        updates::choose(
            &portal.face,
            &token,
            binding,
            Some(&code(&mails)),
            true,
            false
        )
        .await
        .unwrap()
    );
    let id = portal.ask(&fx.st, &token, "movie", 603, &[], None).await;
    approve(&fx.app, id).await;
    mails.refuse("fixture refusal");
    assert_eq!(n.send_request_updates().await.unwrap(), 1);
    let refused = updates::feed(pool, 0).await.unwrap().pop().unwrap();
    assert_eq!(refused.mail_state, "refused");
    assert_eq!(refused.can_replay, None);
    assert_eq!(
        updates::feed_for(pool, 0, true)
            .await
            .unwrap()
            .last()
            .unwrap()
            .can_replay,
        Some(true)
    );
    assert!(
        updates::choose(&portal.face, &token, binding, None, false, true)
            .await
            .unwrap()
    );
    assert!(
        updates::choose(&portal.face, &token, binding, None, true, true)
            .await
            .unwrap()
    );
    assert_eq!(n.send_request_updates().await.unwrap(), 0);
    assert_eq!(mails.sent().len(), 3);
    assert!(
        !updates::replay(
            pool,
            &fx.st.journal,
            ACTOR,
            refused.cursor,
            refused.attempts
        )
        .await
        .unwrap()
    );
    let id = portal.ask(&fx.st, &token, "show", 1396, &[1], None).await;
    let (status, body) = act(
        &fx.app,
        id,
        "decline",
        Some(json!({"reason":"Not this week."})),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    sqlx::query("UPDATE notification_channels SET updated_at=clock_timestamp(), settings=jsonb_set(settings,'{to}','[\"other@example.org\"]') WHERE id=$1")
        .bind(invite.channel_id).execute(pool).await.unwrap();
    assert_eq!(n.send_request_updates().await.unwrap(), 1);
    assert_eq!(mails.sent().len(), 3);
    assert!(!updates::recipients(pool).await.unwrap()[0].current);
    let (before, prefs) = updates::inbox(&portal.face, &token, None).await.unwrap();
    assert!(prefs.is_none() && !before.is_empty());
    assert!(!before[0].letter().body.contains("Not this week"));
    rs::set_portal_viewer(pool, 5001, "First", false)
        .await
        .unwrap();
    assert!(
        updates::inbox(&portal.face, &token, None)
            .await
            .unwrap()
            .0
            .is_empty()
    );
    let new = portal.viewer(pool, 5001, "First", false).await;
    assert!(
        updates::inbox(&portal.face, &new, None)
            .await
            .unwrap()
            .0
            .is_empty()
    );
    portal.close(fx.t).await;
}

#[tokio::test]
async fn request_updates_skip_stale_availability_when_mail_is_delayed() {
    let Some(fx) = monitoring::setup("late_mail").await else {
        return;
    };
    let pool = &fx.t.pool;
    let portal = Portal::open(&fx.t).await;
    let token = portal.viewer(pool, 5001, "First", false).await;
    let (n, mails, invite) = mail(&fx).await;
    assert!(
        n.invite_request_recipient(ACTOR, 5001, &invite)
            .await
            .unwrap()
    );
    let recipient = updates::recipients(pool).await.unwrap()[0].id;
    assert!(
        updates::choose(
            &portal.face,
            &token,
            recipient,
            Some(&code(&mails)),
            false,
            true
        )
        .await
        .unwrap()
    );
    let id = portal.ask(&fx.st, &token, "movie", 603, &[], None).await;
    let mut conn = pool.acquire().await.unwrap();
    let insert="INSERT INTO events(kind,subject_type,subject_id,actor,body) VALUES
            ('request_status_changed','request_intent',$1,'fixture',jsonb_build_object('from',$2::text,'to',$3::text,'reason','secret debug evidence'))";
    for (from, to) in [
        ("importing", "available"),
        ("available", "removed"),
        ("removed", "available"),
    ] {
        sqlx::query(insert)
            .bind(id.to_string())
            .bind(from)
            .bind(to)
            .execute(&mut *conn)
            .await
            .unwrap();
    }
    sqlx::query(
        "INSERT INTO request_updates(event_id,intent_id,stage,happened_at)
        VALUES (9999,$1,'issueOpened',now())",
    )
    .bind(id)
    .execute(&mut *conn)
    .await
    .unwrap();
    assert_eq!(n.send_request_updates().await.unwrap(), 3);
    let feed = updates::feed(pool, 0).await.unwrap();
    assert_eq!(feed[1].mail_state, "cancelled");
    assert_eq!(feed[2].mail_state, "cancelled");
    assert_eq!(feed[3].mail_state, "sent");
    assert_eq!(feed[4].mail_state, "off");
    assert_eq!(mails.sent().len(), 2);
    drop(conn);
    portal.close(fx.t).await;
}

#[tokio::test]
async fn request_updates_follow_the_commit_and_keep_failed_handoffs_quarantined() {
    let Some(fx) = monitoring::setup("private_commit").await else {
        return;
    };
    let pool = &fx.t.pool;
    let portal = Portal::open(&fx.t).await;
    let token = portal.viewer(pool, 5001, "First", false).await;
    let (n, mails, invite) = mail(&fx).await;
    assert!(
        n.invite_request_recipient(ACTOR, 5001, &invite)
            .await
            .unwrap()
    );
    let recipient = updates::recipients(pool).await.unwrap()[0].id;
    assert!(
        updates::choose(
            &portal.face,
            &token,
            recipient,
            Some(&code(&mails)),
            false,
            true
        )
        .await
        .unwrap()
    );
    let id = portal.ask(&fx.st, &token, "movie", 603, &[], None).await;
    let mut conn = pool.acquire().await.unwrap();
    let insert="INSERT INTO events(kind,subject_type,subject_id,actor,body) VALUES
            ('request_status_changed','request_intent',$1,'fixture',jsonb_build_object('from',$2::text,'to',$3::text,'reason','secret debug evidence'))";
    sqlx::query("BEGIN").execute(&mut *conn).await.unwrap();
    sqlx::query(insert)
        .bind(id.to_string())
        .bind("approved")
        .bind("failed")
        .execute(&mut *conn)
        .await
        .unwrap();
    assert_eq!(updates::feed(pool, 0).await.unwrap().len(), 1);
    sqlx::query("ROLLBACK").execute(&mut *conn).await.unwrap();
    assert_eq!(updates::feed(pool, 0).await.unwrap().len(), 1);
    for (from, to) in [
        ("requested", "approved"),
        ("approved", "downloading"),
        ("downloading", "importing"),
        ("importing", "available"),
        ("available", "approved"),
        ("approved", "failed"),
        ("failed", "approved"),
        ("approved", "withdrawn"),
    ] {
        sqlx::query(insert)
            .bind(id.to_string())
            .bind(from)
            .bind(to)
            .execute(&mut *conn)
            .await
            .unwrap();
    }
    let feed = updates::feed(pool, 0).await.unwrap();
    assert_eq!(
        feed.iter().map(|e| e.event.as_str()).collect::<Vec<_>>(),
        [
            "request.created",
            "request.approved",
            "request.downloading",
            "request.importing",
            "request.available",
            "request.unavailable",
            "request.failed",
            "request.reopened",
            "request.withdrawn"
        ]
    );
    assert_eq!(feed.iter().filter(|e| e.mail_state == "pending").count(), 3);
    // Simulate a crash just after the durable handoff claim.
    sqlx::query("UPDATE request_updates SET mail_state='uncertain',attempts=1,attempted_at=now() WHERE id=$1")
        .bind(feed[4].cursor).execute(&mut *conn).await.unwrap();
    assert_eq!(n.send_request_updates().await.unwrap(), 0);
    assert!(
        !updates::replay(pool, &fx.st.journal, ACTOR, feed[4].cursor, 1)
            .await
            .unwrap()
    );
    sqlx::query("UPDATE request_updates SET attempted_at=now()-interval '2 minutes' WHERE mail_state='uncertain'")
        .execute(&mut *conn).await.unwrap();
    rs::set_portal_viewer(pool, 5001, "First", false)
        .await
        .unwrap();
    assert_eq!(n.send_request_updates().await.unwrap(), 2);
    assert_eq!(mails.sent().len(), 1);
    assert!(
        updates::inbox(&portal.face, &token, None)
            .await
            .unwrap()
            .0
            .is_empty()
    );
    drop(conn);
    portal.close(fx.t).await;
}

#[tokio::test]
async fn request_updates_signed_channel_has_only_the_ordered_scoped_projection() {
    let Some(fx) = monitoring::setup("private_channel").await else {
        return;
    };
    let pool = &fx.t.pool;
    let portal = Portal::open(&fx.t).await;
    let token = portal.viewer(pool, 5001, "Private Viewer", false).await;
    let n = &fx.st.notify;
    let channel=n.create(&serde_json::from_value(json!({"type":"webhook","name":"Timeline",
       "settings":{"url":"https://hooks.example.com/updates","signingSecret":"fixture-signing-key-with-at-least-32-bytes"},
       "events":["request.updates","request.approved","request.declined"]})).unwrap(),ACTOR).await.unwrap();
    let intent = portal.ask(&fx.st, &token, "movie", 603, &[], None).await;
    let (status, body) = act(
        &fx.app,
        intent,
        "decline",
        Some(json!({"reason":"Only the viewer should read this."})),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let describe = singularr::api::notifications::Describer::new(
        pool.clone(),
        &fx.st.config,
        fx.st.settings.clone(),
    );
    assert_eq!(n.dispatch(&describe).await.unwrap(), 2);
    assert_eq!(n.dispatch(&describe).await.unwrap(), 0);
    let queued: Vec<Value> = sqlx::query_scalar(
        "SELECT notice FROM notification_deliveries WHERE channel_id=$1 ORDER BY id",
    )
    .bind(channel.id)
    .fetch_all(pool)
    .await
    .unwrap();
    let feed = get_ok(&fx.app, "/api/v1/requests/updates").await;
    for (i, notice) in queued.iter().enumerate() {
        assert_eq!(notice["event"], "request.updates");
        assert_eq!(notice["journal"]["updates"][0], feed[i]);
        assert!(notice["signedRevision"].is_number());
        assert!(!notice.to_string().contains("Private Viewer"));
        assert!(!notice.to_string().contains("Only the viewer"));
        assert!(!notice.to_string().contains("fixture-signing"));
    }
    // The webhook is repurposed while these two entries wait.
    n.change(
        channel.id,
        &serde_json::from_value(json!({"settings":{"url":"https://other.example.org/updates","signingSecret":"new-fixture-signing-key-at-least-32-bytes"}}))
            .unwrap(),
        ACTOR,
    )
    .await
    .unwrap();
    let sent = fx.recorded.calls_sent().len();
    n.send_due(Utc::now()).await.unwrap();
    assert_eq!(fx.recorded.calls_sent().len(), sent);
    assert_eq!(
        sqlx::query_scalar::<_, i64>(
            "SELECT count(*) FROM notification_deliveries WHERE channel_id=$1 AND state='failed'"
        )
        .bind(channel.id)
        .fetch_one(pool)
        .await
        .unwrap(),
        2
    );
    portal.close(fx.t).await;
}

/// Without Seerr nothing else tells the owner that a request waits (#773): a request that stays
/// here is told as created and approved, once each, with who asked and what for.
#[tokio::test]
async fn a_request_of_the_portal_is_told_to_the_owners_channels() {
    let Some(fx) = monitoring::setup("portal_told").await else {
        return;
    };
    let pool = &fx.t.pool;
    let portal = Portal::open(&fx.t).await;
    let n = &fx.st.notify;
    let channel = n
        .create(
            &serde_json::from_value(json!({"type": "webhook", "name": "Requests",
                "settings": {"url": "https://hooks.example.com/requests"},
                "events": ["request.created", "request.approved", "request.declined"]}))
            .unwrap(),
            ACTOR,
        )
        .await
        .unwrap();
    let describe = singularr::api::notifications::Describer::new(
        pool.clone(),
        &fx.st.config,
        fx.st.settings.clone(),
    );
    let told = async |after: i64| -> Vec<Value> {
        n.dispatch(&describe).await.unwrap();
        sqlx::query_scalar(
            "SELECT jsonb_build_array(id, notice->>'event', notice->'title'->>'id', notice->'facts')
             FROM notification_deliveries WHERE channel_id = $1 AND id > $2 ORDER BY id",
        )
        .bind(channel.id)
        .bind(after)
        .fetch_all(pool)
        .await
        .unwrap()
    };
    let asks = portal.viewer(pool, 5001, "First Viewer", false).await;
    let show = portal.ask(&fx.st, &asks, "show", 1396, &[1, 2], None).await;
    let created = told(0).await;
    assert_eq!(created.len(), 1, "{created:?}");
    assert_eq!(created[0][1], "request.created");
    assert_eq!(created[0][2], "show-1396");
    assert_eq!(
        created[0][3],
        json!([{"label": "Requested by", "value": "First Viewer"},
               {"label": "Seasons", "value": "1 and 2"}])
    );
    approve(&fx.app, show).await;
    let approved = told(created[0][0].as_i64().unwrap()).await;
    assert_eq!(approved.len(), 1, "{approved:?}");
    assert_eq!(approved[0][1], "request.approved");
    assert_eq!(approved[0][3], created[0][3]);
    // One that goes on to Seerr is told by the read of Seerr, not here.
    let last = approved[0][0].as_i64().unwrap();
    rs::insert_intent(&portal.face, &asks, &asked("movie", 604, &[], None))
        .await
        .unwrap();
    sqlx::query("UPDATE request_intents SET seerr_user_id = 9005 WHERE tmdb_id = 604")
        .execute(pool)
        .await
        .unwrap();
    intents::process_new(pool, &fx.st.journal, &request_rules())
        .await
        .unwrap();
    assert_eq!(told(last).await, Vec::<Value>::new());
    portal.close(fx.t).await;
}

#[tokio::test]
async fn request_updates_repurposed_channels_and_obsolete_replays_cannot_send() {
    let Some(fx) = monitoring::setup("private_repurpose").await else {
        return;
    };
    let pool = &fx.t.pool;
    let portal = Portal::open(&fx.t).await;
    let token = portal.viewer(pool, 5001, "Private", false).await;
    let (n, mails, mut invite) = mail(&fx).await;
    let patch = |events: Vec<&str>| serde_json::from_value(json!({"events":events})).unwrap();
    n.change(invite.channel_id, &patch(vec!["request.updates"]), ACTOR)
        .await
        .unwrap();
    let id = portal.ask(&fx.st, &token, "movie", 603, &[], None).await;
    let describe = singularr::api::notifications::Describer::new(
        pool.clone(),
        &fx.st.config,
        fx.st.settings.clone(),
    );
    assert_eq!(n.dispatch(&describe).await.unwrap(), 1);
    invite.revision = n
        .change(invite.channel_id, &patch(vec![]), ACTOR)
        .await
        .unwrap()
        .updated_at;
    assert!(
        n.invite_request_recipient(ACTOR, 5001, &invite)
            .await
            .unwrap()
    );
    let recipient = updates::recipients(pool).await.unwrap()[0].id;
    assert!(
        updates::choose(
            &portal.face,
            &token,
            recipient,
            Some(&code(&mails)),
            true,
            true
        )
        .await
        .unwrap()
    );
    assert_eq!(n.send_due(Utc::now()).await.unwrap(), 0);
    assert_eq!(mails.sent().len(), 1);
    approve(&fx.app, id).await;
    mails.refuse("fixture refusal");
    n.send_request_updates().await.unwrap();
    let refused = updates::feed(pool, 0).await.unwrap().pop().unwrap();
    assert!(
        updates::replay(
            pool,
            &fx.st.journal,
            ACTOR,
            refused.cursor,
            refused.attempts
        )
        .await
        .unwrap()
    );
    sqlx::query("INSERT INTO events(kind,subject_type,subject_id,actor,body) VALUES
       ('request_status_changed','request_intent',$1,'fixture','{\"from\":\"approved\",\"to\":\"downloading\"}')")
      .bind(id.to_string()).execute(pool).await.unwrap();
    assert_eq!(n.send_request_updates().await.unwrap(), 1);
    assert_eq!(mails.sent().len(), 2);
    assert_eq!(
        updates::feed(pool, 0).await.unwrap()[1].mail_state,
        "cancelled"
    );
    portal.close(fx.t).await;
}
