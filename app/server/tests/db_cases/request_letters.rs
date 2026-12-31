//! Email to the people who request (#795): the address of a person's own sign-in, kept where
//! nobody reads it back; one letter for an update the owner's rules tell, to that person alone;
//! never a second one when the first may have arrived.
use super::super::{Area, Grant, granted};
use super::*;
use rs::letters;
use singularr::core::outbound::{Allowlist, Outbound};
use singularr::core::smtp::recorded::Recorded as Mails;
use singularr::engines::feeds::Sealer;
use singularr::notify::service::Notifier;
use singularr::notify::service::request_letters::rules_of;
use std::collections::BTreeMap;
use std::sync::Arc;

const ACTOR: &str = "user:owner@example.com";
const SITE: &str = "https://requests.example.org";
const HERS: &str = "first.person@example.org";

struct Post {
    n: Notifier,
    mails: Arc<Mails>,
    channel: i64,
}

fn told(kinds: &[&str]) -> Vec<String> {
    kinds.iter().map(ToString::to_string).collect()
}

/// The server's notifier with an email channel of the owner's, and rules that send letters.
async fn post(fx: &monitoring::Fx, letters: &[&str]) -> Post {
    let dir = std::env::temp_dir().join(uuid::Uuid::new_v4().to_string());
    std::fs::create_dir(&dir).unwrap();
    let env = [("SINGULARR_DATA_DIR", dir.to_str().unwrap())];
    let sealer =
        Sealer::of(&super::super::state_with(&fx.t.pool, fx.st.journal.clone(), &env).config);
    let mails = Mails::new();
    let out = Outbound::with_transport(Allowlist::default(), fx.recorded.clone());
    let n =
        Notifier::new(fx.t.pool.clone(), fx.st.journal.clone(), out, mails.clone()).sealing(sealer);
    n.publish_address_key().await.unwrap();
    let input = json!({"type":"email","name":"House mail","settings":{"host":"smtp.example.org",
        "from":"singularr@example.org","to":["owner@example.org"]}});
    let channel = n
        .create(&serde_json::from_value(input).unwrap(), ACTOR)
        .await
        .unwrap()
        .id;
    let post = Post { n, mails, channel };
    post.save(letters, "poster", None, BTreeMap::new()).await;
    post
}

impl Post {
    async fn save(
        &self,
        letters: &[&str],
        look: &str,
        own: Option<&str>,
        words: BTreeMap<String, singularr_connector_notifications::letter::Words>,
    ) {
        let revision = self.n.letter_rules().await.unwrap().rules.revision;
        let rules = rules_of(
            revision,
            Some(self.channel),
            told(letters),
            vec![],
            look.into(),
            own.map(Into::into),
            words,
        );
        assert!(self.n.save_letter_rules(rules, ACTOR).await.unwrap());
    }

    /// Send what waits: the subjects and the addresses of the mails that went.
    async fn round(&self) -> Vec<(String, String)> {
        let before = self.mails.sent().len();
        self.n.send_letters().await.unwrap();
        self.mails.sent()[before..]
            .iter()
            .map(|(_, m)| {
                assert_eq!(m.to.len(), 1, "one mail, one person");
                (m.subject.clone(), m.to[0].address.clone())
            })
            .collect()
    }
}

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

async fn keep(face: &PgPool, token: &str, account: i64, address: &str) -> bool {
    letters::keep_address(face, token, account, address, SITE)
        .await
        .unwrap()
}

async fn states(pool: &PgPool) -> Vec<String> {
    sqlx::query_scalar("SELECT state FROM request_letters ORDER BY id")
        .fetch_all(pool)
        .await
        .unwrap()
}

/// Every table that holds `word` anywhere in a row.
async fn holding(pool: &PgPool, word: &str) -> Vec<String> {
    let tables: Vec<String> = sqlx::query_scalar(
        "SELECT c.relname FROM pg_class c JOIN pg_namespace s ON s.oid=c.relnamespace
         WHERE s.nspname='public' AND c.relkind IN ('r','p') ORDER BY 1",
    )
    .fetch_all(pool)
    .await
    .unwrap();
    let mut found = Vec::new();
    for table in tables {
        let sql = format!("SELECT count(*) FROM public.\"{table}\" t WHERE t::text LIKE $1");
        let n: i64 = sqlx::query_scalar(sqlx::AssertSqlSafe(sql))
            .bind(format!("%{word}%"))
            .fetch_one(pool)
            .await
            .unwrap();
        if n > 0 {
            found.push(table);
        }
    }
    found
}

#[tokio::test]
async fn a_person_is_written_to_once_for_an_answer_and_once_when_it_is_ready() {
    let Some(fx) = monitoring::setup("letters").await else {
        return;
    };
    let pool = &fx.t.pool;
    let portal = Portal::open(&fx.t).await;
    let face = &portal.face;
    let first = portal.viewer(pool, 5001, "First", false).await;
    let second = portal.viewer(pool, 5002, "Second", false).await;

    // No mail server chosen: nothing is offered, and no address is kept.
    assert!(letters::of_session(face, &first).await.unwrap().is_none());
    assert!(!keep(face, &first, 5001, HERS).await);

    let p = post(&fx, &["approved", "declined", "available"]).await;
    let offered = letters::of_session(face, &first).await.unwrap().unwrap();
    assert!(offered.shown.is_none() && offered.tells_decisions && offered.tells_ready);
    assert!(keep(face, &first, 5001, HERS).await);
    let mine = letters::of_session(face, &first).await.unwrap().unwrap();
    assert_eq!(mine.shown.as_deref(), Some("f\u{2026}@example.org"));
    assert_eq!((mine.decisions, mine.ready), (Some(true), Some(true)));
    let theirs = letters::of_session(face, &second).await.unwrap().unwrap();
    assert!(theirs.shown.is_none(), "another person's address");

    // The address is nowhere to be read, and the site's role reads none of it.
    assert_eq!(holding(pool, "first.person").await, Vec::<String>::new());
    for closed in [
        "SELECT sealed FROM request_addresses",
        "SELECT sealed FROM request_current_addresses",
        "SELECT channel_id FROM request_letter_settings",
        "SELECT channel_id FROM request_letter_server",
        "SELECT id FROM request_letters",
        "SELECT sealed FROM request_letter_choices",
    ] {
        let refused = sqlx::raw_sql(closed).execute(face).await.unwrap_err();
        assert!(
            refused.to_string().contains("permission denied"),
            "{closed}: {refused}"
        );
    }
    let kept: i64 = sqlx::query_scalar("SELECT count(*) FROM request_letter_choices")
        .fetch_one(pool)
        .await
        .unwrap();
    assert_eq!(kept, 0, "a choice leaves no row");

    // Received is not among the rules; approved is.
    let id = portal.ask(&fx.st, &first, "movie", 603, &[], None).await;
    assert!(p.round().await.is_empty());
    approve(&fx.app, id).await;
    let went = p.round().await;
    assert_eq!(went.len(), 1, "{went:?}");
    assert_eq!(went[0].1, HERS);
    assert!(went[0].0.starts_with("Request approved: "), "{went:?}");
    let (server, mail) = p.mails.sent().pop().unwrap();
    assert_eq!(server.host, "smtp.example.org");
    assert!(
        mail.text.contains(&format!("{SITE}/requests\n")),
        "{}",
        mail.text
    );
    let page = mail.html.unwrap();
    assert!(page.contains("First") && page.contains(&format!("{SITE}/requests/updates#email")));
    assert_eq!(
        mail.stop.as_deref(),
        Some("https://requests.example.org/requests/updates#email")
    );

    // The other person's request is theirs alone, and they have no address yet.
    let other = portal.ask(&fx.st, &second, "movie", 603, &[], None).await;
    reaches(&fx, other, "requested", "declined").await;
    assert!(p.round().await.is_empty());

    reaches(&fx, id, "approved", "available").await;
    let went = p.round().await;
    assert_eq!(went.len(), 1, "{went:?}");
    assert!(went[0].0.starts_with("Ready to watch: "), "{went:?}");
    let (_, mail) = p.mails.sent().pop().unwrap();
    assert!(
        mail.text.contains(&format!("{SITE}/movie/603")),
        "{}",
        mail.text
    );
    assert!(p.round().await.is_empty(), "never twice");
    assert_eq!(states(pool).await, ["sent", "sent"]);
    assert_eq!(holding(pool, "first.person").await, Vec::<String>::new());

    // The owner's list says how each ended, and names nobody.
    let list = get_ok(&fx.app, "/api/v1/requests/updates?include_replay=true").await;
    let sent = list.as_array().unwrap();
    assert_eq!(
        sent.iter().filter(|u| u["mailState"] == "sent").count(),
        2,
        "{list}"
    );
    assert!(!list.to_string().contains("example.org"), "{list}");
    portal.close(fx.t).await;
}

#[tokio::test]
async fn what_the_person_or_the_owner_no_longer_wants_is_not_sent() {
    let Some(fx) = monitoring::setup("letters_over").await else {
        return;
    };
    let pool = &fx.t.pool;
    let portal = Portal::open(&fx.t).await;
    let face = &portal.face;
    let first = portal.viewer(pool, 5001, "First", false).await;
    let second = portal.viewer(pool, 5002, "Second", false).await;
    let p = post(&fx, &["approved", "available"]).await;
    // A choice needs an address first.
    assert!(!letters::choose(face, &first, true, true).await.unwrap());
    assert!(keep(face, &first, 5001, HERS).await);

    // Approved and ready before the round: only the word that still helps goes.
    let id = portal.ask(&fx.st, &first, "movie", 603, &[], None).await;
    approve(&fx.app, id).await;
    reaches(&fx, id, "approved", "available").await;
    let went = p.round().await;
    assert_eq!(went.len(), 1, "{went:?}");
    assert!(went[0].0.starts_with("Ready to watch: "));
    assert_eq!(states(pool).await, ["cancelled", "sent"]);

    // The first download failed and another is on its way, all before the round: the approval
    // holds, and nobody would say it otherwise.
    let id = portal.ask(&fx.st, &first, "movie", 604, &[], None).await;
    approve(&fx.app, id).await;
    reaches(&fx, id, "approved", "failed").await;
    reaches(&fx, id, "failed", "approved").await;
    reaches(&fx, id, "approved", "downloading").await;
    let went = p.round().await;
    assert_eq!(went.len(), 1, "{went:?}");
    assert!(went[0].0.starts_with("Request approved: "), "{went:?}");
    sqlx::raw_sql("DELETE FROM request_letters WHERE id>2")
        .execute(pool)
        .await
        .unwrap();

    // The person turns one kind off: what waits of it is cancelled, the other still goes.
    reaches(&fx, id, "requested", "approved").await;
    assert!(letters::choose(face, &first, false, true).await.unwrap());
    assert_eq!(states(pool).await, ["cancelled", "sent", "cancelled"]);
    reaches(&fx, id, "requested", "approved").await;
    assert!(p.round().await.is_empty());
    reaches(&fx, id, "approved", "available").await;
    assert_eq!(p.round().await.len(), 1);
    // The next sign-in brings the address again and keeps the choice.
    assert!(keep(face, &first, 5001, HERS).await);
    let mine = letters::of_session(face, &first).await.unwrap().unwrap();
    assert_eq!((mine.decisions, mine.ready), (Some(false), Some(true)));

    // The owner takes a kind out of the rules between the update and the round.
    assert!(letters::choose(face, &first, true, true).await.unwrap());
    reaches(&fx, id, "failed", "available").await;
    p.save(&["approved"], "poster", None, BTreeMap::new()).await;
    assert!(p.round().await.is_empty());
    let mine = letters::of_session(face, &first).await.unwrap().unwrap();
    assert!(mine.tells_decisions && !mine.tells_ready);

    // Access that ended, and given again, writes to nobody until the next sign-in.
    p.save(&["approved", "available"], "poster", None, BTreeMap::new())
        .await;
    reaches(&fx, id, "failed", "available").await;
    for allowed in [false, true] {
        rs::set_portal_viewer(pool, 5001, "First", allowed)
            .await
            .unwrap();
    }
    assert!(p.round().await.is_empty());
    let again = portal.viewer(pool, 5001, "First", false).await;
    let mine = letters::of_session(face, &again).await.unwrap().unwrap();
    assert!(mine.shown.is_none());

    // An address of the invited kind is written to there, and not twice.
    assert!(keep(face, &second, 5002, "second.person@example.org").await);
    let channel = json!({"type":"email","name":"Invited","settings":{"host":"smtp.example.org",
        "from":"singularr@example.org","to":["invited@example.org"]}});
    let c =
        p.n.create(&serde_json::from_value(channel).unwrap(), ACTOR)
            .await
            .unwrap();
    let invite = rs::updates::Invite {
        channel_id: c.id,
        revision: c.updated_at,
        confirm: true,
    };
    assert!(
        p.n.invite_request_recipient(ACTOR, 5002, &invite)
            .await
            .unwrap()
    );
    let proof = p.mails.sent().last().unwrap().1.text.clone();
    let proof = proof.lines().find(|l| l.len() == 32).unwrap();
    let (_, settings) = rs::updates::inbox(face, &second, None).await.unwrap();
    let recipient = settings.unwrap().id;
    assert!(
        rs::updates::choose(face, &second, recipient, Some(proof), true, true)
            .await
            .unwrap()
    );
    let before = states(pool).await.len();
    let theirs = portal.ask(&fx.st, &second, "movie", 603, &[], None).await;
    reaches(&fx, theirs, "requested", "approved").await;
    assert_eq!(states(pool).await.len(), before);
    portal.close(fx.t).await;
}

#[tokio::test]
async fn a_letter_goes_again_only_when_it_surely_did_not_arrive() {
    let Some(fx) = monitoring::setup("letters_again").await else {
        return;
    };
    let pool = &fx.t.pool;
    let portal = Portal::open(&fx.t).await;
    let face = &portal.face;
    let first = portal.viewer(pool, 5001, "First", false).await;
    let p = post(&fx, &["approved", "available"]).await;
    assert!(keep(face, &first, 5001, HERS).await);
    let id = portal.ask(&fx.st, &first, "movie", 603, &[], None).await;
    approve(&fx.app, id).await;
    let due_now = async || {
        sqlx::raw_sql("UPDATE request_letters SET next_at=now()")
            .execute(pool)
            .await
            .unwrap();
    };

    // Not reached, then refused: it waits and goes again, and the fourth refusal is the last.
    p.mails.lose(false);
    assert_eq!(p.round().await.len(), 1);
    assert_eq!(states(pool).await, ["pending"]);
    assert!(p.round().await.is_empty(), "not before its time");
    let next: DateTime<Utc> = sqlx::query_scalar("SELECT next_at FROM request_letters")
        .fetch_one(pool)
        .await
        .unwrap();
    assert!(next > Utc::now() + chrono::Duration::minutes(4), "{next}");
    for _ in 0..3 {
        p.mails.refuse("450 try later");
        due_now().await;
        assert_eq!(p.round().await.len(), 1);
    }
    assert_eq!(states(pool).await, ["refused"]);
    due_now().await;
    assert!(p.round().await.is_empty());

    // The owner sends it once more, over the number of attempts they saw.
    let update: i64 = sqlx::query_scalar("SELECT update_id FROM request_letters")
        .fetch_one(pool)
        .await
        .unwrap();
    let path = format!("/api/v1/requests/updates/{update}/replay");
    for (attempts, status) in [
        (3, StatusCode::CONFLICT),
        (4, StatusCode::OK),
        (4, StatusCode::CONFLICT),
    ] {
        let body = json!({"attempts": attempts, "confirm": true}).to_string();
        let (got, _, answer) = call(&fx.app, "POST", &path, &OWNER, Some(&body)).await;
        assert_eq!(got, status, "{answer}");
    }
    assert_eq!(p.round().await.len(), 1);
    assert_eq!(states(pool).await, ["sent"]);

    // Handed over and never answered: it may have arrived, so it is not sent again.
    p.mails.lose(true);
    reaches(&fx, id, "approved", "available").await;
    assert_eq!(p.round().await.len(), 1);
    due_now().await;
    assert!(p.round().await.is_empty());
    assert_eq!(states(pool).await, ["sent", "uncertain"]);

    // An address sealed for another installation's key opens for nobody and goes.
    sqlx::raw_sql(
        "UPDATE request_addresses SET plex_account_id=5001, sealed=decode(repeat('ab',80),'hex')",
    )
    .execute(pool)
    .await
    .unwrap();
    reaches(&fx, id, "failed", "available").await;
    assert!(p.round().await.is_empty());
    assert_eq!(states(pool).await, ["sent", "uncertain", "cancelled"]);
    let mine = letters::of_session(face, &first).await.unwrap().unwrap();
    assert!(mine.shown.is_none());
    portal.close(fx.t).await;
}

#[tokio::test]
async fn the_owner_chooses_the_look_and_the_words_and_sees_the_letter_first() {
    let Some(fx) = monitoring::setup("letters_owner").await else {
        return;
    };
    let pool = &fx.t.pool;
    let p = post(&fx, &["approved"]).await;
    let path = "/api/v1/requests/letters";
    let view = get_ok(&fx.app, path).await;
    assert_eq!(view["rules"]["server"], p.channel, "{view}");
    assert_eq!(view["kinds"].as_array().unwrap().len(), 9);
    assert_eq!(view["looks"].as_array().unwrap().len(), 3);
    assert_eq!(view["servers"][0]["from"], "singularr@example.org");

    // A key cannot read or change what people are told, whatever it is granted.
    let (basic, _) = granted(&fx.st, "All", vec![Grant::whole(Area::All)]).await;
    let key = [("authorization", basic.as_str())];
    for (method, at) in [
        ("GET", ""),
        ("PUT", ""),
        ("POST", "/preview"),
        ("POST", "/test"),
    ] {
        let body = (method != "GET").then_some("{}");
        let (status, _, answer) = call(&fx.app, method, &format!("{path}{at}"), &key, body).await;
        assert!(
            matches!(
                status,
                StatusCode::FORBIDDEN | StatusCode::BAD_REQUEST | StatusCode::UNPROCESSABLE_ENTITY
            ),
            "{method} {at}: {status} {answer}"
        );
        assert!(!answer.to_string().contains("example.org"), "{answer}");
    }

    let mut rules = view["rules"].clone();
    rules["look"] = json!("own");
    rules["ownHtml"] = json!("<h1>{{heading}}</h1><script>x</script>");
    let put = async |rules: &Value| {
        let (status, _, answer) =
            call(&fx.app, "PUT", path, &OWNER, Some(&rules.to_string())).await;
        (status, answer)
    };
    let (status, answer) = put(&rules).await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{answer}");
    assert!(answer["errors"]["ownHtml"].is_string(), "{answer}");
    rules["ownHtml"] = json!("<h1>{{heading}}</h1><p>{{title}}</p><p>{{message}}</p>");
    rules["words"] =
        json!({"approved": {"heading": "On its way", "message": "Hi {{person}}, enjoy <3"}});
    let (status, answer) = put(&rules).await;
    assert_eq!((status, &answer), (StatusCode::OK, &json!(true)));
    let (status, answer) = put(&rules).await;
    assert_eq!(status, StatusCode::CONFLICT, "an old revision: {answer}");
    let events: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM events WHERE kind='request_letters_changed' AND actor LIKE 'user:%'",
    )
    .fetch_one(pool)
    .await
    .unwrap();
    assert_eq!(events, 2);

    // The preview is the letter as it would go, with the way to stop it that the template left out.
    let mut draft = json!({"kind":"approved","look":"own","ownHtml":rules["ownHtml"],
        "words":rules["words"]["approved"],"dark":true});
    let ask = async |at: &str, draft: &Value| {
        let (status, _, answer) = call(
            &fx.app,
            "POST",
            &format!("{path}/{at}"),
            &OWNER,
            Some(&draft.to_string()),
        )
        .await;
        (status, answer)
    };
    let (status, shown) = ask("preview", &draft).await;
    assert_eq!(status, StatusCode::OK, "{shown}");
    let page = shown["html"].as_str().unwrap();
    assert!(
        page.contains("<h1>On its way</h1>") && page.contains("enjoy &lt;3"),
        "{page}"
    );
    assert!(page.contains("Choose which emails you get"), "{page}");
    draft["words"]["subject"] = json!("{{nobody}}");
    let (status, answer) = ask("preview", &draft).await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
    assert!(
        answer["errors"]["words.approved.subject"].is_string(),
        "{answer}"
    );
    draft["words"]["subject"] = json!("");

    // A test goes to the channel's own recipients.
    let (status, answer) = ask("test", &draft).await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
    assert!(answer["errors"]["server"].is_string(), "{answer}");
    let look = singularr::notify::service::request_letters::Look {
        look: "compact".into(),
        ..Default::default()
    };
    let kind = singularr_connector_notifications::letter::kind_of("available").unwrap();
    let outcome =
        p.n.test_letter(p.channel, kind, &look, ACTOR)
            .await
            .unwrap();
    assert!(outcome.ok, "{outcome:?}");
    let (_, mail) = p.mails.sent().pop().unwrap();
    assert_eq!(mail.to[0].address, "owner@example.org");

    // A key's channel cannot be the one that writes to people.
    let theirs = json!({"type":"email","name":"Key mail","settings":{"host":"smtp.example.org",
        "from":"singularr@example.org","to":["x@example.org"]}});
    let theirs =
        p.n.create(&serde_json::from_value(theirs).unwrap(), "key:1:all")
            .await
            .unwrap();
    let mut rules = get_ok(&fx.app, path).await["rules"].clone();
    rules["server"] = json!(theirs.id);
    let (status, answer) = put(&rules).await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{answer}");
    assert!(answer["errors"]["server"].is_string(), "{answer}");
}
