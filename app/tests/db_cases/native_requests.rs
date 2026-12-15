//! Requests fulfilled by Singularr (#66): a portal request on a Native library approved by the
//! owner or at once, its scope monitored once, searched at once under the request's id, and read
//! the same on both sides until the media server lists it. The viewers ask and read through the
//! portal's own role. TMDB, qBittorrent and the feed answer from the recorded transport; the
//! media server's listing is written as its pass writes it. Nothing here reaches a real service.

use super::native_auto_search::{self as auto, HASH_1, WEB_DL};
use super::native_monitoring::{self as monitoring, OWNER, TMDB, file};
use super::{
    AppState, Method, Recorded, StatusCode, TestDb, acts_runtime, call, drop_role, face_role,
    fixture, get_ok, request_rules,
};
use chrono::{DateTime, Utc};
use serde_json::{Value, json};
use singularr::api::native_requests;
use singularr::face::session::{new_token, token_sha256};
use singularr::requests::model::FaceMyRequest;
use singularr::requests::rules::Rules;
use singularr::requests::{intents, store as rs};
use sqlx::PgPool;
use sqlx::postgres::PgListener;
use std::time::{Duration, Instant};

/// What a viewer asks for, as the portal writes it: the episode identified by its TMDB id.
fn asked<'a>(
    kind: &'a str,
    tmdb: i64,
    seasons: &'a [i32],
    episode: Option<i32>,
) -> rs::IntentWrite<'a> {
    rs::IntentWrite {
        kind,
        tmdb_id: tmdb,
        seasons,
        episode_number: episode,
        episode_tmdb_id: episode.map(|n| tmdb * 1000 + i64::from(n)),
        episode_tvdb_id: None,
        title: Some("Asked title"),
        year: None,
    }
}

/// The request rules with the season limit off.
fn ungated() -> Rules {
    Rules {
        season_gate: false,
        ..request_rules()
    }
}

/// The portal's role and its pool, as the portal signs in.
struct Portal {
    role: String,
    face: PgPool,
}

impl Portal {
    async fn open(t: &TestDb) -> Portal {
        let (role, face) = face_role(t).await;
        Portal { role, face }
    }

    async fn close(self, t: TestDb) {
        drop_role(t, &self.role, self.face).await;
    }

    /// A viewer the owner admitted, set to automatic approval or not, signed in: the session's
    /// token.
    async fn viewer(&self, pool: &PgPool, account: i64, name: &str, auto: bool) -> String {
        rs::set_portal_viewer(pool, account, name, true)
            .await
            .unwrap();
        if auto {
            assert!(rs::set_auto_approve(pool, account, true).await.unwrap());
        }
        let token = new_token();
        rs::insert_session(
            &self.face,
            &token_sha256(&token),
            account,
            chrono::Utc::now() + chrono::Duration::days(1),
        )
        .await
        .unwrap();
        token
    }

    /// What a viewer asks for on the portal, read by the request rules as their worker reads it:
    /// the request's id.
    async fn ask(
        &self,
        st: &AppState,
        token: &str,
        kind: &str,
        tmdb: i64,
        seasons: &[i32],
        episode: Option<i32>,
    ) -> i64 {
        let write = asked(kind, tmdb, seasons, episode);
        self.ask_as(st, token, &write, &request_rules()).await
    }

    /// A request as the portal writes it, read by these request rules: its id.
    async fn ask_as(
        &self,
        st: &AppState,
        token: &str,
        write: &rs::IntentWrite<'_>,
        rules: &Rules,
    ) -> i64 {
        rs::insert_intent(&self.face, token, write).await.unwrap();
        let id: i64 = sqlx::query_scalar("SELECT max(id) FROM request_intents")
            .fetch_one(&st.pool)
            .await
            .unwrap();
        intents::process_new(&st.pool, &st.journal, rules)
            .await
            .unwrap();
        id
    }

    /// The request as the viewer's My requests reads it, whole.
    async fn mine(&self, token: &str, id: i64) -> FaceMyRequest {
        rs::face_my_requests(&self.face, token)
            .await
            .unwrap()
            .into_iter()
            .find(|r| r.source == "intent" && r.id == id)
            .unwrap_or_else(|| panic!("intent {id} is not in My requests"))
    }

    /// The request as the viewer's My requests reads it: its status, its reason, and whether it
    /// is fulfilled by Singularr.
    async fn reads(&self, token: &str, id: i64) -> (String, Option<String>, bool) {
        let mine = rs::face_my_requests(&self.face, token).await.unwrap();
        let r = mine
            .iter()
            .find(|r| r.source == "intent" && r.id == id)
            .unwrap_or_else(|| panic!("intent {id} is not in My requests: {mine:?}"));
        (r.status.clone(), r.gate_reason.clone(), r.native)
    }

    /// The owner's state and the viewer's are the same word: that word.
    async fn both(&self, app: &axum::Router, token: &str, id: i64) -> String {
        let (owner, _) = owner_reads(app, id).await;
        let (viewer, _, native) = self.reads(token, id).await;
        assert!(
            native,
            "intent {id} reads as fulfilled by Singularr in My requests"
        );
        assert_eq!(owner.as_deref(), Some(viewer.as_str()), "intent {id}");
        viewer
    }
}

/// The owner's action on a request: its status and answer.
async fn act(
    app: &axum::Router,
    id: i64,
    action: &str,
    body: Option<Value>,
) -> (StatusCode, Value) {
    let path = format!("/api/v1/requests/intents/{id}/{action}");
    let body = body.map(|b| b.to_string());
    let (status, _, answer) = call(app, "POST", &path, &OWNER, body.as_deref()).await;
    (status, answer)
}

async fn approve(app: &axum::Router, id: i64) -> Value {
    let (status, answer) = act(app, id, "approve", None).await;
    assert_eq!(status, StatusCode::OK, "{answer}");
    assert_eq!(answer["state"], "approved", "{answer}");
    answer
}

/// One pass of the fulfillment, with the searches it started run to their end.
async fn pass(st: &AppState) {
    let passed = native_requests::pass(st).await.unwrap();
    for search in passed.searches {
        search.await.unwrap();
    }
}

/// The request as the owner's list reads it: its Native state and reason.
async fn owner_reads(app: &axum::Router, id: i64) -> (Option<String>, Option<String>) {
    let list = get_ok(app, "/api/v1/requests/intents?per_page=100").await;
    let item = list["items"]
        .as_array()
        .unwrap()
        .iter()
        .find(|i| i["id"] == id)
        .unwrap_or_else(|| panic!("intent {id} is not listed: {list}"))
        .clone();
    (
        item["nativeState"].as_str().map(str::to_string),
        item["nativeReason"].as_str().map(str::to_string),
    )
}

/// The journal's events of a kind, oldest first, by their body.
async fn bodies(pool: &PgPool, kind: &str) -> Vec<Value> {
    sqlx::query_scalar("SELECT body FROM events WHERE kind = $1 ORDER BY id")
        .bind(kind)
        .fetch_all(pool)
        .await
        .unwrap()
}

/// A title the catalog holds before any request.
async fn title(pool: &PgPool, kind: &str, tmdb: i64, tvdb: Option<i64>, name: &str) {
    sqlx::query(
        "INSERT INTO titles (ext_key, kind, tmdb_id, tvdb_id, title, sort_title, year)
         VALUES ($1 || ':' || $2::text, $1, $2, $3, $4, lower($4), 1999)",
    )
    .bind(kind)
    .bind(tmdb)
    .bind(tvdb)
    .bind(name)
    .execute(pool)
    .await
    .unwrap();
}

/// Two viewers ask for the same season; one is set to automatic approval and is approved at
/// once, the owner approves the other. The season is one wanted scope: one choice, written once,
/// and the rest of the show is left as it was. Approving a request again is refused and changes
/// nothing; a request a broader choice holds writes nothing.
#[tokio::test]
async fn two_approvals_or_two_viewers_of_one_scope_make_one_wanted_scope() {
    let Some(fx) = monitoring::setup("native_requests_one_scope").await else {
        return;
    };
    let portal = Portal::open(&fx.t).await;
    let pool = &fx.t.pool;
    let first = portal.viewer(pool, 5001, "First Viewer", false).await;
    let second = portal.viewer(pool, 5002, "Second Viewer", true).await;
    let a = portal.ask(&fx.st, &first, "show", 1396, &[2], None).await;
    let b = portal.ask(&fx.st, &second, "show", 1396, &[2], None).await;
    // Automatic approval: approved at once by the fulfillment, with nothing of the owner.
    assert_eq!(native_requests::approve_automatic(&fx.st).await.unwrap(), 1);
    assert_eq!(portal.both(&fx.app, &second, b).await, "approved");
    assert_eq!(portal.both(&fx.app, &first, a).await, "requested");
    assert_eq!(
        monitoring::rows(pool, 1396).await,
        vec![(Some(2), None, true)]
    );

    approve(&fx.app, a).await;
    let (status, again) = act(&fx.app, a, "approve", None).await;
    assert_eq!(status, StatusCode::CONFLICT, "{again}");
    assert_eq!(
        monitoring::rows(pool, 1396).await,
        vec![(Some(2), None, true)]
    );
    assert_eq!(bodies(pool, "monitoring_changed").await.len(), 1);
    assert_eq!(portal.both(&fx.app, &first, a).await, "approved");

    // A whole show the owner wants already holds a season's request: nothing is written.
    sqlx::query(
        "INSERT INTO native_monitoring (library_id, kind, tmdb_id, season, episode, monitored,
                                        set_by)
         VALUES ('series', 'show', 1396, NULL, NULL, true, 'user:owner@example.com')",
    )
    .execute(pool)
    .await
    .unwrap();
    let c = portal.ask(&fx.st, &first, "show", 1396, &[1], None).await;
    approve(&fx.app, c).await;
    assert_eq!(
        monitoring::rows(pool, 1396).await,
        vec![(None, None, true), (Some(2), None, true)]
    );
    assert_eq!(bodies(pool, "monitoring_changed").await.len(), 1);
    portal.close(fx.t).await;
}

/// One episode's request monitors that episode alone: its neighbors stay unmonitored, and so
/// does its season.
#[tokio::test]
async fn a_single_episode_request_leaves_its_neighbors_unmonitored() {
    let Some(fx) = monitoring::setup("native_requests_one_episode").await else {
        return;
    };
    let portal = Portal::open(&fx.t).await;
    let pool = &fx.t.pool;
    let token = portal.viewer(pool, 5001, "First Viewer", false).await;
    let id = portal
        .ask(&fx.st, &token, "show", 1396, &[2], Some(1))
        .await;
    approve(&fx.app, id).await;
    assert_eq!(
        monitoring::rows(pool, 1396).await,
        vec![(Some(2), Some(1), true)]
    );
    let view = monitoring::view(&fx.app, "show-1396", "?season=2").await;
    let season = monitoring::first(&view)["seasons"]
        .as_array()
        .unwrap_or_else(|| panic!("{view}"))
        .iter()
        .find(|s| s["season"] == 2)
        .unwrap_or_else(|| panic!("{view}"))
        .clone();
    let episodes: Vec<(i64, bool)> = season["episodes"]
        .as_array()
        .unwrap_or_else(|| panic!("{view}"))
        .iter()
        .map(|e| {
            (
                e["episode"].as_i64().unwrap(),
                e["monitored"].as_bool().unwrap(),
            )
        })
        .collect();
    assert_eq!(episodes, vec![(1, true), (2, false)], "{view}");
    assert_eq!(season["monitored"], false, "{view}");
    portal.close(fx.t).await;
}

/// A grab of an approved movie as a search leaves it, and its import at `state`: the grab's act.
async fn grabbed_and_imported(pool: &PgPool, tmdb: i64, intent: i64, state: &str) -> i64 {
    let act: i64 = sqlx::query_scalar(
        "INSERT INTO acts (integration, action, idempotency_key, request_hash, request, state,
                           actor, kind)
         VALUES ('qbittorrent', 'grab', 'grab-fixture-' || $1::text, 'h', '{}', 'confirmed',
                 'user:requests', 'client')
         RETURNING id",
    )
    .bind(tmdb)
    .fetch_one(pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO native_grabs (act_id, library_id, library_revision, library_name, kind,
             tmdb_id, title, profile, source, indexer_id, indexer, release_key, release, protocol,
             client, mark, searched_at, verdict, download_id, intent_id)
         VALUES ($1, 'films', 1, 'Films', 'movie', $2, 'A film', 'movies-hd', 'collected', 1,
                 'Feed', 'k', 'A.Film.1999.1080p.WEB-DL.x265-GRP', 'torrent', 'qbittorrent', 'm',
                 now(), 'accepted', $3, $4)",
    )
    .bind(act)
    .bind(tmdb)
    .bind(HASH_1)
    .bind(intent)
    .execute(pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO native_imports (grab_act_id, client, download_id, library_id,
             library_revision, kind, tmdb_id, title, profile, release, protocol, state, intent_id)
         VALUES ($1, 'qbittorrent', $2, 'films', 1, 'movie', $3, 'A film', 'movies-hd',
                 'A.Film.1999.1080p.WEB-DL.x265-GRP', 'torrent', $4, $5)",
    )
    .bind(act)
    .bind(HASH_1)
    .bind(tmdb)
    .bind(state)
    .bind(intent)
    .execute(pool)
    .await
    .unwrap();
    act
}

/// A movie whose import placed its file, and that the media server has not listed, reads
/// Importing on both sides, pass after pass; once the media server lists it, Available, told to
/// the channels set for request events. The portal reads the owner's state at each step.
#[tokio::test]
async fn available_waits_for_the_media_server_s_listing() {
    let Some(fx) = monitoring::setup("native_requests_plex").await else {
        return;
    };
    let portal = Portal::open(&fx.t).await;
    let pool = &fx.t.pool;
    let token = portal.viewer(pool, 5001, "First Viewer", false).await;
    let id = portal.ask(&fx.st, &token, "movie", 605, &[], None).await;
    assert_eq!(portal.both(&fx.app, &token, id).await, "requested");
    approve(&fx.app, id).await;
    assert_eq!(portal.both(&fx.app, &token, id).await, "approved");
    grabbed_and_imported(pool, 605, id, "placed").await;
    pass(&fx.st).await;
    assert_eq!(portal.both(&fx.app, &token, id).await, "importing");
    pass(&fx.st).await;
    assert_eq!(portal.both(&fx.app, &token, id).await, "importing");

    file(
        pool,
        605,
        "s1",
        9605,
        None,
        "Fixture.Second.1999.1080p.WEB-DL.x265-GRP",
    )
    .await;
    pass(&fx.st).await;
    assert_eq!(portal.both(&fx.app, &token, id).await, "available");
    let moves = bodies(pool, "request_status_changed").await;
    let last = moves.last().unwrap();
    assert_eq!(
        (&last["intent_id"], &last["from"], &last["to"]),
        (&json!(id), &json!("importing"), &json!("available"))
    );
    assert_eq!(
        singularr::notify::model::event_of("request_status_changed", last),
        Some("request.available")
    );
    portal.close(fx.t).await;
}

/// A request for a movie the media server already lists is Available on its first pass: nothing
/// is searched or grabbed.
#[tokio::test]
async fn an_already_held_title_is_available_with_no_grab() {
    let Some(fx) = monitoring::setup("native_requests_held").await else {
        return;
    };
    let portal = Portal::open(&fx.t).await;
    let pool = &fx.t.pool;
    title(pool, "movie", 603, None, "Fixture Film").await;
    file(
        pool,
        603,
        "s1",
        9603,
        None,
        "Fixture.Film.1999.1080p.WEB-DL.x265-GRP",
    )
    .await;
    let token = portal.viewer(pool, 5001, "First Viewer", false).await;
    let id = portal.ask(&fx.st, &token, "movie", 603, &[], None).await;
    approve(&fx.app, id).await;
    pass(&fx.st).await;
    assert_eq!(
        owner_reads(&fx.app, id).await,
        (Some("available".to_string()), None)
    );
    assert_eq!(portal.both(&fx.app, &token, id).await, "available");
    let grabs: i64 = sqlx::query_scalar("SELECT count(*) FROM acts WHERE action = 'grab'")
        .fetch_one(pool)
        .await
        .unwrap();
    assert_eq!(grabs, 0);
    assert!(bodies(pool, "search_decided").await.is_empty());
    portal.close(fx.t).await;
}

/// A season is Available only once every aired episode of it is listed; an episode not aired
/// yet does not count.
#[tokio::test]
async fn a_season_is_available_only_when_every_aired_episode_is() {
    let Some(fx) = monitoring::setup("native_requests_season").await else {
        return;
    };
    let portal = Portal::open(&fx.t).await;
    let pool = &fx.t.pool;
    title(pool, "show", 1396, Some(81189), "Breaking Bad").await;
    let token = portal.viewer(pool, 5001, "First Viewer", false).await;
    let id = portal.ask(&fx.st, &token, "show", 1396, &[1], None).await;
    approve(&fx.app, id).await;
    file(
        pool,
        1396,
        "s2",
        9101,
        Some((1, 1)),
        "Show.S01E01.1080p.WEB-DL.x265-GRP",
    )
    .await;
    pass(&fx.st).await;
    assert_ne!(portal.both(&fx.app, &token, id).await, "available");
    // Episode 3 has no air date: once episodes 1 and 2 are listed, the season is.
    file(
        pool,
        1396,
        "s2",
        9102,
        Some((1, 2)),
        "Show.S01E02.1080p.WEB-DL.x265-GRP",
    )
    .await;
    pass(&fx.st).await;
    assert_eq!(portal.both(&fx.app, &token, id).await, "available");
    portal.close(fx.t).await;
}

/// A request the owner declines keeps its reason, which the owner's list and the viewer's My
/// requests both read, and which the notification channels set for request events receive. A
/// request the season limit declines reads Declined with its reason on both sides too.
#[tokio::test]
async fn a_declined_request_s_reason_reaches_both_sides() {
    let Some(fx) = monitoring::setup("native_requests_declined").await else {
        return;
    };
    let portal = Portal::open(&fx.t).await;
    let pool = &fx.t.pool;
    let token = portal.viewer(pool, 5001, "First Viewer", false).await;
    let id = portal.ask(&fx.st, &token, "movie", 606, &[], None).await;
    let (status, refused) = act(&fx.app, id, "decline", Some(json!({"reason": " "}))).await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{refused}");
    let why = "Already on another server";
    let (status, answer) = act(&fx.app, id, "decline", Some(json!({"reason": why}))).await;
    assert_eq!(status, StatusCode::OK, "{answer}");
    assert_eq!(
        (answer["state"].as_str(), answer["reason"].as_str()),
        (Some("declined"), Some(why))
    );
    assert_eq!(
        owner_reads(&fx.app, id).await,
        (Some("declined".to_string()), Some(why.to_string()))
    );
    assert_eq!(
        portal.reads(&token, id).await,
        ("declined".to_string(), Some(why.to_string()), true)
    );
    let (status, _) = act(&fx.app, id, "approve", None).await;
    assert_eq!(status, StatusCode::CONFLICT);
    let moves = bodies(pool, "request_status_changed").await;
    let last = moves.last().unwrap();
    assert_eq!(
        singularr::notify::model::event_of("request_status_changed", last),
        Some("request.declined")
    );
    let facts = serde_json::to_value(singularr::notify::model::facts(
        "request_status_changed",
        last,
    ))
    .unwrap();
    assert!(facts.to_string().contains(why), "{facts}");

    // Two seasons held, a third declined by the season limit, with its reason.
    portal
        .ask(&fx.st, &token, "show", 1396, &[1, 2], None)
        .await;
    let limited = portal.ask(&fx.st, &token, "show", 1396, &[0], None).await;
    let (owner, reason) = owner_reads(&fx.app, limited).await;
    assert_eq!(owner.as_deref(), Some("declined"));
    assert!(reason.is_some());
    let (viewer, seen, native) = portal.reads(&token, limited).await;
    assert_eq!((viewer.as_str(), seen, native), ("declined", reason, true));
    portal.close(fx.t).await;
}

/// The request keeps one id through its search, its grab, its import and the owner's Retry: the
/// search's journal entry, the grab's record and the import's record name it, and a failed
/// import retried is the same import of the same request.
#[tokio::test]
async fn the_request_s_id_is_on_every_search_grab_import_and_retry() {
    let Some(fx) = auto::setup("native_requests_identity").await else {
        return;
    };
    let portal = Portal::open(&fx.t).await;
    let pool = &fx.t.pool;
    movie_record(&fx.recorded, 603, "Fixture Film");
    auto::found(&fx, vec![auto::offer("rel-1", WEB_DL, Some(603), None)]).await;
    let token = portal.viewer(pool, 5001, "First Viewer", false).await;
    let id = portal.ask(&fx.st, &token, "movie", 603, &[], None).await;
    approve(&fx.app, id).await;
    let running = acts_runtime(&fx.st);
    pass(&fx.st).await;
    running.stop().await;
    assert_eq!(portal.both(&fx.app, &token, id).await, "downloading");
    // The search: the journal names the request.
    let decided = bodies(pool, "search_decided").await;
    assert_eq!(decided.len(), 1, "{decided:?}");
    assert_eq!(decided[0]["request"], json!(id), "{decided:?}");
    let grab = decided[0]["act"].as_i64().unwrap();
    // The grab.
    let grabbed: Option<i64> =
        sqlx::query_scalar("SELECT intent_id FROM native_grabs WHERE act_id = $1")
            .bind(grab)
            .fetch_one(pool)
            .await
            .unwrap();
    assert_eq!(grabbed, Some(id));
    auto::confirm(&fx, grab, HASH_1).await;
    // The download done, and its import started from the grab.
    let download: String =
        sqlx::query_scalar("SELECT download_id FROM native_grabs WHERE act_id = $1")
            .bind(grab)
            .fetch_one(pool)
            .await
            .unwrap();
    sqlx::query(
        "INSERT INTO downloads (client, hash, name, state, status, progress, size_bytes, protocol,
                                content_path, category)
         VALUES ('qbittorrent', $1, 'Release', 'uploading', 'seeding', 1, 1, 'torrent',
                 '/downloads/Fixture.Film', 'movies')",
    )
    .bind(&download)
    .execute(pool)
    .await
    .unwrap();
    let started = {
        let mut conn = pool.acquire().await.unwrap();
        singularr::import::store::start(&mut conn).await.unwrap()
    };
    assert_eq!(started.len(), 1);
    let import = started[0].id;
    let imported: Option<i64> =
        sqlx::query_scalar("SELECT intent_id FROM native_imports WHERE id = $1")
            .bind(import)
            .fetch_one(pool)
            .await
            .unwrap();
    assert_eq!(imported, Some(id));
    pass(&fx.st).await;
    assert_eq!(portal.both(&fx.app, &token, id).await, "importing");

    // The import fails: the request fails with its reason, for the owner to retry.
    sqlx::query(
        "UPDATE native_imports SET state = 'failed', closed_at = now(),
                closed_why = 'The file could not be read'
         WHERE id = $1",
    )
    .bind(import)
    .execute(pool)
    .await
    .unwrap();
    pass(&fx.st).await;
    assert_eq!(portal.both(&fx.app, &token, id).await, "failed");
    assert_eq!(
        owner_reads(&fx.app, id).await.1.as_deref(),
        Some("The file could not be read")
    );
    let (status, retried) = act(&fx.app, id, "retry", None).await;
    assert_eq!(status, StatusCode::OK, "{retried}");
    assert_eq!(retried["state"], "importing", "{retried}");
    let again: (i64, String, Option<i64>) =
        sqlx::query_as("SELECT id, state, intent_id FROM native_imports WHERE grab_act_id = $1")
            .bind(grab)
            .fetch_one(pool)
            .await
            .unwrap();
    assert_eq!(again, (import, "found".to_string(), Some(id)));
    assert_eq!(portal.both(&fx.app, &token, id).await, "importing");
    portal.close(fx.t).await;
}

// Fix round 1 (review 1 of #66) ------------------------------------------------------------------

/// TMDB's record of a movie of the automatic search's fixture, which approval reads.
fn movie_record(recorded: &Recorded, tmdb: i64, name: &str) {
    recorded.answer(
        Method::Get,
        &format!("{TMDB}/movie/{tmdb}?"),
        200,
        &monitoring::movie_answer(tmdb, name, None),
    );
}

/// The journal's `search_decided` entries that name a request.
async fn decided_for(pool: &PgPool, id: i64) -> Vec<Value> {
    bodies(pool, "search_decided")
        .await
        .into_iter()
        .filter(|b| b["request"] == json!(id))
        .collect()
}

/// The request's moves to Failed.
async fn failures(pool: &PgPool, id: i64) -> usize {
    bodies(pool, "request_status_changed")
        .await
        .iter()
        .filter(|b| b["intent_id"] == json!(id) && b["to"] == "failed")
        .count()
}

/// A request's own row: the search asked for, its state and its reason.
async fn native_row(pool: &PgPool, id: i64) -> (Option<DateTime<Utc>>, String, Option<String>) {
    sqlx::query_as(
        "SELECT search_asked_at, state, reason FROM native_requests WHERE intent_id = $1",
    )
    .bind(id)
    .fetch_one(pool)
    .await
    .unwrap()
}

/// Finding 1: with the fulfillment's runs all going on, the search that cannot start is asked for
/// again later, waking nothing, and no pass takes it before its time; once its time comes it is
/// searched. Every request's search is journaled once.
#[tokio::test]
async fn a_search_that_cannot_start_waits_for_its_time() {
    let Some(fx) = auto::setup("native_requests_cap").await else {
        return;
    };
    let portal = Portal::open(&fx.t).await;
    let pool = &fx.t.pool;
    let token = portal.viewer(pool, 5001, "First Viewer", false).await;
    let mut ids = Vec::new();
    for tmdb in 701..=711 {
        movie_record(&fx.recorded, tmdb, &format!("Fixture {tmdb}"));
        let id = portal.ask(&fx.st, &token, "movie", tmdb, &[], None).await;
        approve(&fx.app, id).await;
        ids.push(id);
    }
    // The collected releases held: every search that starts waits for them.
    let mut held = pool.begin().await.unwrap();
    sqlx::query("LOCK TABLE release_observations IN ACCESS EXCLUSIVE MODE")
        .execute(&mut *held)
        .await
        .unwrap();
    let mut listener = PgListener::connect_with(pool).await.unwrap();
    listener.listen("native_requests").await.unwrap();
    let mut searches = native_requests::pass(&fx.st).await.unwrap().searches;
    searches.extend(native_requests::pass(&fx.st).await.unwrap().searches);
    assert_eq!(searches.len(), 11);
    // Ten go on; the one that could not start ends at once.
    let started = Instant::now();
    while !searches.iter().any(tokio::task::JoinHandle::is_finished) {
        assert!(
            started.elapsed() < Duration::from_secs(60),
            "no search ended"
        );
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    let later: Vec<i64> =
        sqlx::query_scalar("SELECT intent_id FROM native_requests WHERE search_asked_at > now()")
            .fetch_all(pool)
            .await
            .unwrap();
    assert_eq!(
        later.len(),
        1,
        "the search that could not start is asked for again later"
    );
    // Nothing woke the fulfillment, and a pass now takes nothing.
    assert!(
        tokio::time::timeout(Duration::from_millis(500), listener.recv())
            .await
            .is_err(),
        "a search asked for later wakes nothing"
    );
    // The listener's connection goes back to the pool, which the test's end closes.
    drop(listener);
    assert!(
        native_requests::pass(&fx.st)
            .await
            .unwrap()
            .searches
            .is_empty()
    );
    held.commit().await.unwrap();
    for search in searches {
        search.await.unwrap();
    }
    // Its time come: searched.
    sqlx::query("UPDATE native_requests SET search_asked_at = now() WHERE intent_id = $1")
        .bind(later[0])
        .execute(pool)
        .await
        .unwrap();
    pass(&fx.st).await;
    for id in ids {
        assert_eq!(decided_for(pool, id).await.len(), 1, "request {id}");
        assert_eq!(native_row(pool, id).await.0, None, "request {id}");
    }
    portal.close(fx.t).await;
}

/// Finding 1: a request of more seasons than one caller's runs may number is one run, its
/// seasons searched one after another to the last, each once.
#[tokio::test]
async fn a_request_of_twelve_seasons_reaches_its_last_season() {
    let Some(fx) = auto::setup("native_requests_twelve").await else {
        return;
    };
    let portal = Portal::open(&fx.t).await;
    let pool = &fx.t.pool;
    let mut show: Value = serde_json::from_str(&fixture("tmdb_tv_1396.json")).unwrap();
    show["seasons"] = (1..=12)
        .map(|n| json!({"season_number": n, "name": format!("Season {n}"), "episode_count": 1}))
        .collect();
    fx.recorded.answer(
        Method::Get,
        &format!("{TMDB}/tv/1396?"),
        200,
        &show.to_string(),
    );
    for n in 1..=12 {
        let season = json!({"id": 3_500 + n, "season_number": n, "name": format!("Season {n}"),
            "air_date": "2009-01-20", "episodes": [{"id": 70_000 + n, "episode_number": 1,
            "season_number": n, "name": "First", "air_date": "2009-01-20"}]});
        fx.recorded.answer(
            Method::Get,
            &format!("{TMDB}/tv/1396/season/{n}"),
            200,
            &season.to_string(),
        );
    }
    let token = portal.viewer(pool, 5001, "First Viewer", false).await;
    let seasons: Vec<i32> = (1..=12).collect();
    let id = portal
        .ask_as(
            &fx.st,
            &token,
            &asked("show", 1396, &seasons, None),
            &ungated(),
        )
        .await;
    approve(&fx.app, id).await;
    pass(&fx.st).await;
    let decided = decided_for(pool, id).await;
    let mut searched: Vec<i64> = decided
        .iter()
        .map(|b| b["season"].as_i64().unwrap())
        .collect();
    searched.sort_unstable();
    assert_eq!(searched, (1..=12).collect::<Vec<i64>>(), "{decided:?}");
    let (asked_at, state, _) = native_row(pool, id).await;
    assert_eq!((asked_at, state.as_str()), (None, "approved"));
    portal.close(fx.t).await;
}

/// Finding 2: Search again on a failed request leaves it Approved until its own search ends; the
/// import that failed before it is the past, and the request fails once.
#[tokio::test]
async fn search_again_on_a_failed_request_waits_for_its_own_search() {
    let Some(fx) = auto::setup("native_requests_again").await else {
        return;
    };
    let portal = Portal::open(&fx.t).await;
    let pool = &fx.t.pool;
    movie_record(&fx.recorded, 605, "Third Film");
    let token = portal.viewer(pool, 5001, "First Viewer", false).await;
    let id = portal.ask(&fx.st, &token, "movie", 605, &[], None).await;
    approve(&fx.app, id).await;
    // Its search: nothing collected, Approved with why.
    pass(&fx.st).await;
    assert_eq!(portal.both(&fx.app, &token, id).await, "approved");
    // A grab of it since, whose import failed: the request fails.
    grabbed_and_imported(pool, 605, id, "found").await;
    sqlx::query(
        "UPDATE native_imports SET state = 'failed', closed_at = now(),
                closed_why = 'The file could not be read'
         WHERE tmdb_id = 605",
    )
    .execute(pool)
    .await
    .unwrap();
    pass(&fx.st).await;
    assert_eq!(portal.both(&fx.app, &token, id).await, "failed");
    let (status, answer) = act(&fx.app, id, "search", None).await;
    assert_eq!(status, StatusCode::OK, "{answer}");
    assert_eq!(answer["state"], "approved", "{answer}");
    pass(&fx.st).await;
    assert_eq!(portal.both(&fx.app, &token, id).await, "approved");
    assert_eq!(failures(pool, id).await, 1);
    assert_eq!(decided_for(pool, id).await.len(), 2);
    portal.close(fx.t).await;
}

/// Finding 2: a request newly approved whose scope holds a grab that failed before it reads
/// Approved: that failure is not its own.
#[tokio::test]
async fn an_older_failed_grab_does_not_fail_a_new_request() {
    let Some(fx) = auto::setup("native_requests_older").await else {
        return;
    };
    let portal = Portal::open(&fx.t).await;
    let pool = &fx.t.pool;
    movie_record(&fx.recorded, 604, "Second Film");
    let act: i64 = sqlx::query_scalar(
        "INSERT INTO acts (integration, action, idempotency_key, request_hash, request, state,
                           actor, kind, error, settled_at)
         VALUES ('qbittorrent', 'grab', 'grab-older-604', 'h', '{}', 'failed', 'user:owner',
                 'client', 'The tracker refused the release', now() - interval '1 hour')
         RETURNING id",
    )
    .fetch_one(pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO native_grabs (act_id, library_id, library_revision, library_name, kind,
             tmdb_id, title, profile, source, indexer_id, indexer, release_key, release, protocol,
             client, mark, searched_at, verdict, download_id)
         VALUES ($1, 'films', 1, 'Films', 'movie', 604, 'Second Film', 'movies-hd', 'collected',
                 1, 'Feed', 'k', 'Second.Film.1999.1080p.WEB-DL.x265-GRP', 'torrent',
                 'qbittorrent', 'm', now() - interval '1 hour', 'accepted', $2)",
    )
    .bind(act)
    .bind(HASH_1)
    .execute(pool)
    .await
    .unwrap();
    let token = portal.viewer(pool, 5001, "First Viewer", false).await;
    let id = portal.ask(&fx.st, &token, "movie", 604, &[], None).await;
    approve(&fx.app, id).await;
    pass(&fx.st).await;
    assert_eq!(portal.both(&fx.app, &token, id).await, "approved");
    assert_eq!(failures(pool, id).await, 0);
    portal.close(fx.t).await;
}

/// Finding 3: a search that ended without its outcome written (a failure after it was taken)
/// stays asked for: not taken again while it may still run, taken again once it was taken long
/// ago.
#[tokio::test]
async fn a_search_that_ends_without_its_outcome_is_taken_again() {
    let Some(fx) = auto::setup("native_requests_stale").await else {
        return;
    };
    let portal = Portal::open(&fx.t).await;
    let pool = &fx.t.pool;
    movie_record(&fx.recorded, 606, "Fourth Film");
    let token = portal.viewer(pool, 5001, "First Viewer", false).await;
    let id = portal.ask(&fx.st, &token, "movie", 606, &[], None).await;
    approve(&fx.app, id).await;
    // The search's outcome cannot be written.
    sqlx::raw_sql(
        "CREATE FUNCTION no_outcome() RETURNS trigger LANGUAGE plpgsql AS $$
         BEGIN RAISE EXCEPTION 'no outcome'; END $$;
         CREATE TRIGGER no_outcome BEFORE UPDATE ON native_requests FOR EACH ROW
             WHEN (NEW.reason IS DISTINCT FROM OLD.reason) EXECUTE FUNCTION no_outcome();",
    )
    .execute(pool)
    .await
    .unwrap();
    pass(&fx.st).await;
    assert_eq!(decided_for(pool, id).await.len(), 1);
    sqlx::raw_sql("DROP TRIGGER no_outcome ON native_requests; DROP FUNCTION no_outcome();")
        .execute(pool)
        .await
        .unwrap();
    assert!(
        native_requests::pass(&fx.st)
            .await
            .unwrap()
            .searches
            .is_empty(),
        "a search that may still run is not taken again"
    );
    // Taken two hours ago, asked for before that: due only by the bound on a search with no
    // outcome.
    sqlx::query(
        "UPDATE native_requests SET search_asked_at = search_asked_at - interval '3 hours',
                                    searched_at = now() - interval '2 hours'
         WHERE intent_id = $1",
    )
    .bind(id)
    .execute(pool)
    .await
    .unwrap();
    pass(&fx.st).await;
    assert_eq!(decided_for(pool, id).await.len(), 2);
    let (asked_at, state, reason) = native_row(pool, id).await;
    assert_eq!((asked_at, state.as_str()), (None, "approved"));
    assert!(reason.is_some());
    portal.close(fx.t).await;
}

/// Finding 4: approval brings the title in with the name, year and ids of its metadata record,
/// not the request's own text.
#[tokio::test]
async fn approval_takes_the_title_from_its_record() {
    let Some(fx) = monitoring::setup("native_requests_record").await else {
        return;
    };
    let portal = Portal::open(&fx.t).await;
    let pool = &fx.t.pool;
    let token = portal.viewer(pool, 5001, "First Viewer", false).await;
    let id = portal.ask(&fx.st, &token, "movie", 605, &[], None).await;
    approve(&fx.app, id).await;
    let kept: (String, Option<String>, Option<i32>) = sqlx::query_as(
        "SELECT title, imdb_id, year FROM titles WHERE kind = 'movie' AND tmdb_id = 605",
    )
    .fetch_one(pool)
    .await
    .unwrap();
    assert_eq!(
        kept,
        (
            "Fixture Second".to_string(),
            Some("tt9000605".to_string()),
            Some(1999)
        )
    );
    let added = bodies(pool, "title_added").await;
    assert_eq!(
        added.last().unwrap()["title"],
        "Fixture Second",
        "{added:?}"
    );
    portal.close(fx.t).await;
}

/// Finding 4: a season or an episode the title's record does not list, and more seasons than one
/// request may name, are refused with why; nothing is monitored and each request still waits.
#[tokio::test]
async fn approval_refuses_what_the_record_does_not_list() {
    let Some(fx) = monitoring::setup("native_requests_unlisted").await else {
        return;
    };
    let portal = Portal::open(&fx.t).await;
    let pool = &fx.t.pool;
    let token = portal.viewer(pool, 5001, "First Viewer", false).await;
    let season = portal.ask(&fx.st, &token, "show", 1396, &[5], None).await;
    let episode = portal
        .ask(&fx.st, &token, "show", 1396, &[1], Some(9))
        .await;
    let many: Vec<i32> = (1..=101).collect();
    let wide = portal
        .ask_as(
            &fx.st,
            &token,
            &asked("show", 1396, &many, None),
            &ungated(),
        )
        .await;
    for (id, title, why) in [
        (
            season,
            "Not listed",
            "Season 5 is not listed for this show.",
        ),
        (episode, "Not listed", "Season 1 lists no episode 9."),
        (
            wide,
            "Too many seasons",
            "This request names more than 100 seasons.",
        ),
    ] {
        let (status, answer) = act(&fx.app, id, "approve", None).await;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{answer}");
        assert_eq!(
            (answer["title"].as_str(), answer["detail"].as_str()),
            (Some(title), Some(why))
        );
        assert_eq!(portal.both(&fx.app, &token, id).await, "requested");
    }
    assert!(monitoring::rows(pool, 1396).await.is_empty());
    portal.close(fx.t).await;
}

/// Finding 5: the portal's season page reads a Native episode request's own states, Downloading
/// and Declined; an episode the owner declined may be asked for again.
#[tokio::test]
async fn the_season_page_reads_native_states_and_a_declined_episode_is_asked_again() {
    let Some(fx) = monitoring::setup("native_requests_season_page").await else {
        return;
    };
    let portal = Portal::open(&fx.t).await;
    let pool = &fx.t.pool;
    let token = portal.viewer(pool, 5001, "First Viewer", false).await;
    let first = portal
        .ask(&fx.st, &token, "show", 1396, &[2], Some(1))
        .await;
    approve(&fx.app, first).await;
    sqlx::query("UPDATE native_requests SET state = 'downloading' WHERE intent_id = $1")
        .bind(first)
        .execute(pool)
        .await
        .unwrap();
    let second = portal
        .ask(&fx.st, &token, "show", 1396, &[2], Some(2))
        .await;
    let (status, answer) = act(
        &fx.app,
        second,
        "decline",
        Some(json!({"reason": "Not this one"})),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{answer}");
    let states = rs::face_episode_states(&portal.face, &token, 1396, 2)
        .await
        .unwrap();
    assert_eq!(
        states,
        vec![(1, "downloading".to_string()), (2, "declined".to_string())]
    );
    let again = portal
        .ask(&fx.st, &token, "show", 1396, &[2], Some(2))
        .await;
    assert_ne!(again, second);
    assert_eq!(portal.both(&fx.app, &token, again).await, "requested");
    let states = rs::face_episode_states(&portal.face, &token, 1396, 2)
        .await
        .unwrap();
    assert_eq!(states[1], (2, "requested".to_string()));
    portal.close(fx.t).await;
}

/// Finding 6: with the default season limit of 2, seasons the owner declined hold no slot: the
/// viewer may ask for one of them again.
#[tokio::test]
async fn a_season_the_owner_declined_holds_no_slot() {
    let Some(fx) = monitoring::setup("native_requests_slots").await else {
        return;
    };
    let portal = Portal::open(&fx.t).await;
    let pool = &fx.t.pool;
    let token = portal.viewer(pool, 5001, "First Viewer", false).await;
    let first = portal
        .ask(&fx.st, &token, "show", 1396, &[1, 2], None)
        .await;
    let (status, answer) = act(
        &fx.app,
        first,
        "decline",
        Some(json!({"reason": "Not now"})),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{answer}");
    let again = portal.ask(&fx.st, &token, "show", 1396, &[1], None).await;
    assert_eq!(portal.both(&fx.app, &token, again).await, "requested");
    portal.close(fx.t).await;
}

/// Finding 7: an episode request waiting for the owner, with a Native library present, is on the
/// owner's episode list and still asks its viewer to confirm the episode, as before Native
/// requests; once approved as Native there is nothing to confirm.
#[tokio::test]
async fn an_episode_request_waiting_for_the_owner_still_asks_to_confirm_its_episode() {
    let Some(fx) = monitoring::setup("native_requests_confirm").await else {
        return;
    };
    let portal = Portal::open(&fx.t).await;
    let pool = &fx.t.pool;
    let token = portal.viewer(pool, 5001, "First Viewer", false).await;
    let write = rs::IntentWrite {
        episode_tmdb_id: None,
        ..asked("show", 1396, &[2], Some(1))
    };
    let id = portal
        .ask_as(&fx.st, &token, &write, &request_rules())
        .await;
    let mine = portal.mine(&token, id).await;
    assert_eq!(
        (mine.needs_identity, mine.native, mine.status.as_str()),
        (true, true, "requested")
    );
    let list = get_ok(
        &fx.app,
        "/api/v1/requests/intents?scope=episode&per_page=100",
    )
    .await;
    let item = list["items"]
        .as_array()
        .unwrap()
        .iter()
        .find(|i| i["id"] == id)
        .unwrap_or_else(|| panic!("intent {id} is not on the episode list: {list}"))
        .clone();
    assert_eq!(item["nativeState"], "requested", "{item}");
    approve(&fx.app, id).await;
    let mine = portal.mine(&token, id).await;
    assert_eq!(
        (mine.needs_identity, mine.status.as_str()),
        (false, "approved")
    );
    portal.close(fx.t).await;
}

/// Finding 8: a request the season limit trimmed (3 seasons asked, 2 approved) reads the 2
/// approved seasons and the limit's reason on both sides, and Available once they are; the season
/// not approved is never named.
#[tokio::test]
async fn a_trimmed_request_reads_its_approved_seasons_and_why_on_both_sides() {
    let Some(fx) = monitoring::setup("native_requests_trimmed").await else {
        return;
    };
    let portal = Portal::open(&fx.t).await;
    let pool = &fx.t.pool;
    title(pool, "show", 1396, Some(81189), "Breaking Bad").await;
    let token = portal.viewer(pool, 5001, "First Viewer", false).await;
    let id = portal
        .ask(&fx.st, &token, "show", 1396, &[1, 2, 3], None)
        .await;
    approve(&fx.app, id).await;
    let list = get_ok(&fx.app, "/api/v1/requests/intents?per_page=100").await;
    let item = list["items"]
        .as_array()
        .unwrap()
        .iter()
        .find(|i| i["id"] == id)
        .unwrap()
        .clone();
    assert_eq!(item["nativeSeasons"], json!([1, 2]), "{item}");
    assert_eq!(item["outcome"]["gate"]["result"], "trim", "{item}");
    let why = item["outcome"]["gate"]["reason"]
        .as_str()
        .unwrap()
        .to_string();
    let mine = portal.mine(&token, id).await;
    assert_eq!(
        (mine.seasons.clone(), mine.gate_reason.as_deref()),
        (vec![1, 2], Some(why.as_str()))
    );
    for (n, (season, episode)) in [(1, 1), (1, 2), (2, 1), (2, 2)].into_iter().enumerate() {
        file(
            pool,
            1396,
            "s2",
            9200 + i64::try_from(n).unwrap(),
            Some((season, episode)),
            &format!("Show.S{season:02}E{episode:02}.1080p.WEB-DL.x265-GRP"),
        )
        .await;
    }
    pass(&fx.st).await;
    let mine = portal.mine(&token, id).await;
    assert_eq!(
        (mine.status.as_str(), mine.seasons, mine.gate_reason),
        ("available", vec![1, 2], Some(why))
    );
    portal.close(fx.t).await;
}
