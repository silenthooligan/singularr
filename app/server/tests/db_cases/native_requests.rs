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
use singularr::requests::{intents, native, store as rs};
use sqlx::PgPool;
use sqlx::postgres::PgListener;
use std::time::{Duration, Instant};

#[path = "native_backlog.rs"]
mod backlog;

#[path = "policy_intake.rs"]
mod policy_intake;
#[path = "request_availability.rs"]
mod request_availability;
#[path = "request_devices.rs"]
mod request_devices;
#[path = "request_letters.rs"]
mod request_letters;
#[path = "request_updates.rs"]
mod request_updates;
#[path = "scheduled_search.rs"]
pub(super) mod scheduled_search;
#[path = "season_releases.rs"]
mod season_releases;
#[path = "seerr_migration.rs"]
mod seerr_migration;
#[path = "withdrawals.rs"]
mod withdrawals;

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
        episode_tmdb_id: episode.map(|n| {
            if tmdb == 1396 && seasons == [2] {
                60200 + i64::from(n)
            } else {
                tmdb * 1000 + i64::from(n)
            }
        }),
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

/// The list keeps the status, with no copy of the reason in its outcome.
async fn reader_sees_status(app: &axum::Router, reader: &str, id: i64, expected: &str, why: &str) {
    for suffix in ["", "?scope=native"] {
        let path = format!("/api/v1/requests/intents{suffix}");
        let (status, _, list) = call(app, "GET", &path, &[("authorization", reader)], None).await;
        assert_eq!(status, StatusCode::OK, "{list}");
        let item = list["items"]
            .as_array()
            .unwrap()
            .iter()
            .find(|i| i["id"] == id)
            .unwrap();
        assert_eq!(item["nativeState"], expected);
        assert!(item["nativeReason"].is_null());
        assert!(!item.to_string().contains(why));
    }
}

/// The journal's events of a kind, oldest first, by their body.
async fn bodies(pool: &PgPool, kind: &str) -> Vec<Value> {
    sqlx::query_scalar("SELECT body FROM events WHERE kind = $1 ORDER BY id")
        .bind(kind)
        .fetch_all(pool)
        .await
        .unwrap()
}

async fn readable(pool: &PgPool, tmdb: i64, parts: &[i64]) {
    sqlx::query("INSERT INTO title_server(server,rating_key,title_id,library_id,seen_at,readable_movie_parts)
        SELECT 'plex-a',id::text,id,'s1',now(),$2 FROM titles WHERE tmdb_id=$1
        ON CONFLICT(server,rating_key) DO UPDATE SET seen_at=now(),readable_movie_parts=excluded.readable_movie_parts")
        .bind(tmdb).bind(parts).execute(pool).await.unwrap();
}

async fn visible_episodes(pool: &PgPool, tmdb: i64, parts: &[i64]) {
    sqlx::query("INSERT INTO title_server(server,rating_key,title_id,library_id,seen_at,readable_episode_parts)
        SELECT 'plex-a',id::text,id,'s2',now(),$2 FROM titles WHERE tmdb_id=$1
        ON CONFLICT(server,rating_key) DO UPDATE SET seen_at=now(),readable_episode_parts=excluded.readable_episode_parts")
        .bind(tmdb).bind(parts).execute(pool).await.unwrap();
}

async fn fixture_summary(st: &AppState, pool: &PgPool, second: i32) {
    use singularr::metadata::{records, store as cache};
    let mut raw: Value = serde_json::from_str(&fixture("tmdb_tv_1396.json")).unwrap();
    for (season, total) in [(1, 3), (2, second)] {
        let row = raw["seasons"]
            .as_array_mut()
            .unwrap()
            .iter_mut()
            .find(|r| r["season_number"] == season)
            .unwrap();
        row["episode_count"] = json!(total);
    }
    let key = records::localized(
        &records::title_path(singularr::catalog::model::TitleKind::Show, 1396),
        &st.metadata.records(pool).language,
    );
    cache::put(pool, &key, Some(&raw)).await.unwrap();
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
    let path = "/api/v1/requests?view=window&native=true&status=waiting&show_size=1";
    for configured in [false, true] {
        let extra = if configured {
            vec![("SONARR_API_KEY", "fixture")]
        } else {
            vec![]
        };
        let st = super::state_with(pool, super::Journal::new(), &extra);
        let page = get_ok(&super::routes::router(st), path).await;
        assert_eq!(page["window"]["order"], json!([format!("native-{id}")]));
        assert_eq!(
            page["window"]["counts"]
                .as_array()
                .unwrap()
                .iter()
                .map(|g| g["overall"].as_i64().unwrap())
                .sum::<i64>(),
            1
        );
        assert_eq!(page["window"]["native"][0]["managerChoice"], configured);
    }
    approve(&fx.app, id).await;
    assert_eq!(
        monitoring::rows(pool, 1396).await,
        vec![(Some(2), Some(1), true)]
    );
    let saved: Option<i64>=sqlx::query_scalar("SELECT episode_tmdb_id FROM native_monitoring WHERE tmdb_id=1396 AND season=2 AND episode=1").fetch_one(pool).await.unwrap();
    assert_eq!(saved, Some(60201));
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
    let page = get_ok(&fx.app, "/api/v1/requests?view=window&native=true&q=S02E01").await;
    assert_eq!(page["window"]["order"], json!([format!("native-{id}")]));
    assert_eq!(page["window"]["episodes"], json!([]));
    assert_eq!(page["window"]["native"][0]["episode_number"], 1);
    portal.close(fx.t).await;
}

/// A grab of an approved movie as a search leaves it, and its import at `state`: the grab's act.
async fn grabbed_and_imported(pool: &PgPool, tmdb: i64, intent: i64, state: &str) -> i64 {
    movie_import(pool, tmdb, intent, state, HASH_1).await
}

async fn movie_import(pool: &PgPool, tmdb: i64, intent: i64, state: &str, hash: &str) -> i64 {
    let act: i64 = sqlx::query_scalar(
        "INSERT INTO acts (integration, action, idempotency_key, request_hash, request, state,
                           actor, kind)
         VALUES ('qbittorrent', 'grab', 'grab-fixture-' || $1::text || '-' || $2::text, 'h', '{}', 'confirmed',
                 'user:requests', 'client')
         RETURNING id",
    )
    .bind(tmdb)
    .bind(hash)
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
    .bind(hash)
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
    .bind(hash)
    .bind(tmdb)
    .bind(state)
    .bind(intent)
    .execute(pool)
    .await
    .unwrap();
    act
}

/// Only the viewer whose grab named an edition has to wait for that cut.
#[tokio::test]
async fn a_catalog_copy_fulfills_the_unrestricted_request_but_not_the_specific_cut() {
    let Some(fx) = monitoring::setup("native_requests_edition").await else {
        return;
    };
    let portal = Portal::open(&fx.t).await;
    let pool = &fx.t.pool;
    let first = portal.viewer(pool, 5001, "First Viewer", false).await;
    let second = portal.viewer(pool, 5002, "Second Viewer", false).await;
    let cut = portal.ask(&fx.st, &first, "movie", 605, &[], None).await;
    let any = portal.ask(&fx.st, &second, "movie", 605, &[], None).await;
    approve(&fx.app, cut).await;
    approve(&fx.app, any).await;
    let earlier = movie_import(
        pool,
        605,
        cut,
        "placed",
        "D23FE1C06BBA254A9DC9F519B335AA7C1367A88B",
    )
    .await;
    let grab = grabbed_and_imported(pool, 605, cut, "placed").await;
    sqlx::query("UPDATE native_grabs SET edition = 'Extended' WHERE act_id = $1")
        .bind(grab)
        .execute(pool)
        .await
        .unwrap();
    sqlx::query("UPDATE native_imports SET edition = 'Extended' WHERE grab_act_id = $1")
        .bind(grab)
        .execute(pool)
        .await
        .unwrap();
    pass(&fx.st).await;
    file(
        pool,
        605,
        "s1",
        9605,
        None,
        "Fixture.Second.1999.720p.WEB-DL.x265-GRP",
    )
    .await;
    readable(pool, 605, &[]).await;
    pass(&fx.st).await;
    assert_ne!(portal.both(&fx.app, &second, any).await, "available");
    readable(pool, 605, &[9605]).await;
    pass(&fx.st).await;
    assert_eq!(portal.both(&fx.app, &first, cut).await, "importing");
    assert_eq!(portal.both(&fx.app, &second, any).await, "available");

    // A newer failed import for another viewer cannot hide the placed cut.
    let newer = movie_import(
        pool,
        605,
        any,
        "placed",
        "E34FE1C06BBA254A9DC9F519B335AA7C1367A88C",
    )
    .await;
    sqlx::query(
        "UPDATE native_imports SET state='failed', closed_at=now(),
                 closed_why='Other viewer' WHERE grab_act_id=$1",
    )
    .bind(newer)
    .execute(pool)
    .await
    .unwrap();
    pass(&fx.st).await;
    assert_eq!(portal.both(&fx.app, &first, cut).await, "importing");
    assert_eq!(portal.both(&fx.app, &second, any).await, "available");

    // The first fulfillment per movie is kept. An older cut can close
    // while Extended is still waiting, but cannot make it available.
    sqlx::query(
        "WITH previous AS (
                    UPDATE native_imports SET state='imported', closed_at=now()
                    WHERE grab_act_id=$1 RETURNING id, intent_id)
                 INSERT INTO native_fulfillments (reference, scope, import_id, ordinal)
                 SELECT 'intent:' || intent_id, 'movie', id, 1 FROM previous",
    )
    .bind(earlier)
    .execute(pool)
    .await
    .unwrap();
    pass(&fx.st).await;
    assert_eq!(portal.both(&fx.app, &first, cut).await, "importing");

    // Retry belongs to this request's failed import, not the newer grab.
    sqlx::query(
        "UPDATE native_imports SET state='failed', closed_at=now(),
                 closed_why='Requested cut' WHERE grab_act_id=$1",
    )
    .bind(grab)
    .execute(pool)
    .await
    .unwrap();
    pass(&fx.st).await;
    assert_eq!(portal.both(&fx.app, &first, cut).await, "failed");
    let (status, answer) = act(&fx.app, cut, "retry", None).await;
    assert_eq!(status, StatusCode::OK, "{answer}");
    let states: Vec<(i64, String)> =
        sqlx::query_as("SELECT grab_act_id, state FROM native_imports ORDER BY grab_act_id")
            .fetch_all(pool)
            .await
            .unwrap();
    assert_eq!(states[0], (earlier, "imported".into()));
    assert_eq!(states[1], (grab, "found".into()));
    assert_eq!(states[2], (newer, "failed".into()));
    sqlx::query(
        "UPDATE native_imports SET state='imported', closed_at=now()
                 WHERE grab_act_id=$1",
    )
    .bind(grab)
    .execute(pool)
    .await
    .unwrap();
    pass(&fx.st).await;
    assert_eq!(portal.both(&fx.app, &first, cut).await, "available");
    portal.close(fx.t).await;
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
    readable(pool, 605, &[9605]).await;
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
    readable(pool, 603, &[9603]).await;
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
    fixture_summary(&fx.st, pool, 2).await;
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
    // A partial provider response cannot turn the one file into a
    // complete season, even though every episode on that page is held.
    use singularr::metadata::{records, store as cache};
    let key = records::localized(
        &records::season_path(1396, 1),
        &fx.st.metadata.records(pool).language,
    );
    let full: Value = serde_json::from_str(&fixture("tmdb_tv_1396_season_1.json")).unwrap();
    let mut short = full.clone();
    short["episodes"].as_array_mut().unwrap().truncate(1);
    cache::put(pool, &key, Some(&short)).await.unwrap();
    visible_episodes(pool, 1396, &[9101]).await;
    pass(&fx.st).await;
    assert_ne!(portal.both(&fx.app, &token, id).await, "available");
    cache::put(pool, &key, Some(&full)).await.unwrap();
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
    visible_episodes(pool, 1396, &[9101, 9102]).await;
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
    for why in [
        "Radarr error",
        "Client secret: PRIVATE",
        "Auth: PRIVATE",
        "NZBGet failed",
        "Cannot import Movies/PRIVATE/movie.mkv",
        "/private/show",
        "https://test.invalid/?token=PRIVATE",
        "name@example.org",
    ] {
        let (status, body) = act(&fx.app, id, "decline", Some(json!({"reason":why}))).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
        assert!(!body.to_string().contains(why));
    }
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
    let (reader, _) = super::granted(&fx.st, "Request reader", Vec::new()).await;
    reader_sees_status(&fx.app, &reader, id, "declined", why).await;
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
    reader_sees_status(
        &fx.app,
        &reader,
        limited,
        "declined",
        reason.as_deref().unwrap(),
    )
    .await;
    assert_eq!((viewer.as_str(), seen, native), ("declined", reason, true));
    portal.close(fx.t).await;
}

/// The download job observes the failure and the running retry loop keeps
/// the request on the replacement. Neither pass is invoked directly.
#[tokio::test]
async fn downloads_job_and_retry_loop_preserve_the_request() {
    check_replacement("native_request_job_retry", RetryCut::Any).await;
}

#[tokio::test]
async fn approval_replaces_a_failed_cut_when_only_another_cut_is_held() {
    check_replacement("native_approval_job_retry", RetryCut::Other).await;
}

#[tokio::test]
async fn approval_requires_unambiguous_other_editions_for_a_replacement() {
    check_replacement("native_retry_same", RetryCut::Same).await;
    check_replacement("native_retry_conflict", RetryCut::Conflict).await;
    check_replacement("native_retry_unmarked", RetryCut::Unmarked).await;
}

#[derive(Clone, Copy)]
enum RetryCut {
    Any,
    Other,
    Same,
    Conflict,
    Unmarked,
}

async fn check_replacement(name: &str, held: RetryCut) {
    let extended = !matches!(held, RetryCut::Any);
    let Some(fx) = auto::setup(name).await else {
        return;
    };
    let portal = Portal::open(&fx.t).await;
    let pool = &fx.t.pool;
    movie_record(&fx.recorded, 603, "Fixture Film");
    let release = if extended {
        sqlx::raw_sql(
            "INSERT INTO engine_state (engine, kind) VALUES ('plex-a', 'plex');
             INSERT INTO libraries (id, name, kind, integration, section_key, machine_id)
               VALUES ('s1', 'Cinema', 'movie', 'plex-a', '1', 'm1');",
        )
        .execute(pool)
        .await
        .unwrap();
        let source = json!({"source":"plex-a","machine":"m1","section":"1","kind":"movie"});
        sqlx::query("UPDATE defined_libraries SET revision = revision + 1, definition=jsonb_set(definition, '{plexSource}', $1) WHERE id='films'")
            .bind(source)
            .execute(pool)
            .await
            .unwrap();
        "Fixture.Film.1999.Extended.1080p.WEB-DL.x265-GRP"
    } else {
        WEB_DL
    };
    auto::found(&fx, vec![auto::offer("rel-1", release, Some(603), None)]).await;
    let token = portal.viewer(pool, 5001, "First Viewer", false).await;
    let id = portal.ask(&fx.st, &token, "movie", 603, &[], None).await;
    if extended {
        let path = "approve?edition=extended&editionLabel=Extended";
        let (status, answer) = act(&fx.app, id, path, None).await;
        assert_eq!(status, StatusCode::OK, "{answer}");
    } else {
        approve(&fx.app, id).await;
    }
    let running = acts_runtime(&fx.st);
    pass(&fx.st).await;
    super::acts_rest(pool).await;
    running.stop().await;
    let first = bodies(pool, "search_decided").await;
    assert_eq!(first.len(), 1);
    assert_eq!(first[0]["request"], id);
    let replay = super::native_decision::history(pool, &first[0]["explanation"], "request").await;
    assert_eq!(replay["decision"]["action"], first[0]["action"]);
    let grab = first[0]["act"].as_i64().unwrap();
    auto::confirm(&fx, grab, HASH_1).await;
    fx.recorded.answer(
        Method::Get,
        "/api/v2/torrents/info",
        200,
        &json!([{"hash": HASH_1.to_lowercase(), "state": "error", "name": "Fixture.Film",
            "added_on": 1770000000, "tags": "singularr", "progress": 0.25}])
        .to_string(),
    );
    let (jobs, sync) = super::start_sync_jobs(&fx.st).await;
    let observe = || async {
        let end = tokio::time::timeout(
            Duration::from_secs(20),
            super::runtime::run_and_wait(pool, "qbittorrent:downloads", json!({})),
        )
        .await
        .expect("the scheduled download job did not settle")
        .unwrap()
        .unwrap();
        assert!(end.ok(), "{end:?}");
        sqlx::query_scalar::<_, i64>("SELECT count(*) FROM failed_releases WHERE act_id=$1")
            .bind(grab)
            .fetch_one(pool)
            .await
            .unwrap()
    };
    assert_eq!(observe().await, 0);
    let seen = sqlx::query("UPDATE native_grabs SET failed_seen_at=failed_seen_at - interval '6 minutes' WHERE act_id=$1 AND failed_seen_at IS NOT NULL")
        .bind(grab).execute(pool).await.unwrap().rows_affected();
    assert_eq!(seen, 1);
    assert_eq!(observe().await, 1);
    assert_eq!(observe().await, 1);
    jobs.stop().await;
    sync.stop();
    let replacement = if extended {
        let (release, plex, key, label) = match held {
            RetryCut::Other => (WEB_DL, Some("Theatrical"), "theatrical", "Theatrical"),
            RetryCut::Same => (WEB_DL, Some("Extended"), "extended", "Extended"),
            RetryCut::Conflict => (
                "Fixture.Film.1999.Directors.Cut.1080p.WEB-DL.x265-GRP",
                Some("Extended"),
                "directors-cut",
                "Director's Cut",
            ),
            RetryCut::Unmarked => (WEB_DL, None, "theatrical", "Theatrical"),
            RetryCut::Any => unreachable!(),
        };
        file(pool, 603, "s1", 9603, None, release).await;
        sqlx::query("UPDATE copies SET arr_edition=$1, edition_marked=$2, edition_key=$3, edition_label=$4 WHERE engine_file_id=9603")
            .bind(plex)
            .bind(plex.is_some())
            .bind(key)
            .bind(label)
            .execute(pool)
            .await
            .unwrap();
        "Fixture.Film.1999.Extended.1080p.WEB-DL.x265-NEW"
    } else {
        "Fixture.Film.1999.1080p.WEB-DL.x265-NEW"
    };
    auto::found(
        &fx,
        vec![auto::offer("rel-2", replacement, Some(603), None)],
    )
    .await;
    let running = acts_runtime(&fx.st);
    let worker = singularr::api::failed_releases::spawn(fx.st.clone());
    let finished = tokio::time::timeout(Duration::from_secs(15), async {
        loop {
            let state: String =
                sqlx::query_scalar("SELECT search FROM failed_releases WHERE act_id=$1")
                    .bind(grab)
                    .fetch_one(pool)
                    .await
                    .unwrap();
            // The grab commits before its search decision is journaled.
            if state != "due" && (state != "started" || decided_for(pool, id).await.len() >= 2) {
                break state;
            }
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
    })
    .await;
    worker.abort();
    let _ = worker.await;
    // A failure search returns once the act is queued. Let the runtime send it.
    super::acts_rest(pool).await;
    running.stop().await;
    if !matches!(held, RetryCut::Any | RetryCut::Other) {
        assert_eq!(finished.unwrap(), "skipped");
        let reason: String =
            sqlx::query_scalar("SELECT search_reason FROM failed_releases WHERE act_id=$1")
                .bind(grab)
                .fetch_one(pool)
                .await
                .unwrap();
        assert_eq!(reason, "In the library");
        assert_eq!(decided_for(pool, id).await.len(), 1);
        assert_eq!(
            fx.recorded
                .calls_sent()
                .iter()
                .filter(|c| c.url.ends_with("/api/v2/torrents/add"))
                .count(),
            1
        );
        portal.close(fx.t).await;
        return;
    }
    assert_eq!(finished.unwrap(), "started");
    let decisions = bodies(pool, "search_decided").await;
    assert_eq!(decisions.len(), 2, "{decisions:?}");
    assert!(decisions.iter().all(|b| b["request"] == id));
    let failure: i64 = sqlx::query_scalar("SELECT id FROM failed_releases WHERE act_id=$1")
        .bind(grab)
        .fetch_one(pool)
        .await
        .unwrap();
    assert_eq!(decisions[1]["failure"], failure);
    if extended {
        assert!(decisions.iter().all(|d| d["edition"] == "Extended"));
        assert_eq!(decisions[1]["release"], replacement);
    }
    let verdict: String = sqlx::query_scalar(
        "SELECT verdict FROM native_search_offers WHERE tmdb_id=603 AND item_key='rel-1'",
    )
    .fetch_one(pool)
    .await
    .unwrap();
    assert_eq!(verdict, "refused");
    let grabs: Vec<(i64, String, Option<i64>)> =
        sqlx::query_as("SELECT act_id, release_key, intent_id FROM native_grabs ORDER BY act_id")
            .fetch_all(pool)
            .await
            .unwrap();
    let replacement_act = decisions[1]["act"].as_i64().unwrap();
    assert_eq!(
        grabs,
        [
            (grab, "rel-1".into(), Some(id)),
            (replacement_act, "rel-2".into(), Some(id))
        ]
    );
    let sent = fx.recorded.calls_sent();
    let links: Vec<_> = sent
        .iter()
        .filter(|c| c.method == Method::Post && c.url.ends_with("/api/v2/torrents/add"))
        .map(|c| {
            let singularr::core::outbound::Body::Multipart(parts) = &c.body else {
                panic!("expected a multipart add");
            };
            let mut urls = parts.iter().filter(|part| part.name == "urls");
            let link = urls.next().expect("missing release link");
            assert!(urls.next().is_none(), "multiple release links");
            std::str::from_utf8(&link.bytes).unwrap()
        })
        .collect();
    assert_eq!(
        links,
        [
            "https://tracker.example/dl/rel-1",
            "https://tracker.example/dl/rel-2"
        ]
    );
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

/// A saved choice must govern the first search, even if the worker has
/// not run yet and there is no grab from which to recover an edition.
#[tokio::test]
async fn approval_selects_the_first_release_for_this_viewers_movie() {
    let Some(fx) = auto::setup("native_approval_edition").await else {
        return;
    };
    let portal = Portal::open(&fx.t).await;
    let pool = &fx.t.pool;
    movie_record(&fx.recorded, 603, "Fixture Film");
    let token = portal.viewer(pool, 5101, "First Viewer", false).await;
    let id = portal.ask(&fx.st, &token, "movie", 603, &[], None).await;
    let (reader, _) = super::granted(&fx.st, "Request reader", Vec::new()).await;
    let path =
        format!("/api/v1/requests/intents/{id}/approve?edition=extended&editionLabel=Extended");
    let (status, _, _) = call(&fx.app, "POST", &path, &[("authorization", &reader)], None).await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    // A key that settles reports decides nothing. One that decides does what the owner can.
    let grant = |change: &str| {
        let singularr = singularr::core::model::SINGULARR;
        vec![super::Grant::only(
            super::Area::Requests,
            &[(singularr, &[change])],
        )]
    };
    let (reports, _) = super::granted(&fx.st, "Reports", grant("reports")).await;
    let (status, _, _) = call(&fx.app, "POST", &path, &[("authorization", &reports)], None).await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    let (decides, _) = super::granted(&fx.st, "Phone", grant("decisions")).await;
    let (status, _, answer) =
        call(&fx.app, "POST", &path, &[("authorization", &decides)], None).await;
    assert_eq!(status, StatusCode::OK, "{answer}");
    assert_eq!(answer["edition"], "Extended", "{answer}");
    reader_sees_status(&fx.app, &reader, id, "approved", "Extended").await;
    let before = get_ok(&fx.app, "/api/v1/requests/intents?scope=native").await;
    assert_eq!(before["items"][0]["nativeEdition"], "Extended");
    assert!(decided_for(pool, id).await.is_empty());
    // The library wants that edition of the movie from now on, not any.
    let wanted: Vec<(String, String)> =
        sqlx::query_as("SELECT library_id,key FROM native_title_editions WHERE tmdb_id=603")
            .fetch_all(pool)
            .await
            .unwrap();
    assert_eq!(wanted, [("films".to_string(), "extended".to_string())]);
    assert_eq!(bodies(pool, "title_editions_changed").await.len(), 1);

    // Simulate stopping after the worker claimed the request, before
    // a grab exists. A new worker reads the choice from the database.
    let taken = singularr::requests::native::take_due(pool, 1, native_requests::SEARCH_STALE)
        .await
        .unwrap();
    assert_eq!(taken.len(), 1);
    assert_eq!(taken[0].approved_edition.as_deref(), Some("Extended"));
    sqlx::query(
        "UPDATE native_requests SET search_asked_at = now() - interval '3 hours',
                                    searched_at = now() - interval '2 hours'
         WHERE intent_id = $1",
    )
    .bind(id)
    .execute(pool)
    .await
    .unwrap();

    let matching = "Fixture.Film.1999.Extended.1080p.WEB-DL.x265-GRP";
    auto::found(
        &fx,
        vec![
            auto::offer("rel-2", WEB_DL, Some(603), None),
            auto::offer("rel-1", matching, Some(603), None),
        ],
    )
    .await;
    let running = acts_runtime(&fx.st);
    pass(&fx.st).await;
    super::acts_rest(pool).await;
    running.stop().await;
    let searches = decided_for(pool, id).await;
    assert_eq!(searches.len(), 1, "{searches:?}");
    let search = &searches[0];
    assert_eq!(search["edition"], "Extended");
    assert_eq!(search["candidates"], 1, "{search}");
    assert_eq!(search["release"], matching, "{search}");
    let grab: (i64, String, String, String) = sqlx::query_as(
        "SELECT intent_id, library_id, edition, release FROM native_grabs WHERE act_id = $1",
    )
    .bind(search["act"].as_i64().unwrap())
    .fetch_one(pool)
    .await
    .unwrap();
    assert_eq!(
        grab,
        (id, "films".into(), "Extended".into(), matching.into())
    );
    portal.close(fx.t).await;
}

#[tokio::test]
async fn approval_keeps_two_viewers_distinct_before_the_first_grab() {
    let Some(fx) = monitoring::setup("native_approval_held").await else {
        return;
    };
    let portal = Portal::open(&fx.t).await;
    let pool = &fx.t.pool;
    let first = portal.viewer(pool, 5101, "First Viewer", false).await;
    let other = portal.viewer(pool, 5102, "Second Viewer", false).await;
    let cut = portal.ask(&fx.st, &first, "movie", 603, &[], None).await;
    let any = portal.ask(&fx.st, &other, "movie", 603, &[], None).await;
    let (status, answer) = act(
        &fx.app,
        cut,
        "approve?edition=extended&editionLabel=Extended",
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{answer}");
    approve(&fx.app, any).await;
    file(pool, 603, "s1", 9603, None, WEB_DL).await;
    readable(pool, 603, &[9603]).await;
    pass(&fx.st).await;
    assert_eq!(portal.both(&fx.app, &other, any).await, "available");
    assert!(decided_for(pool, any).await.is_empty());
    assert_ne!(portal.both(&fx.app, &first, cut).await, "available");
    // A filename alone does not prove what Plex lists as the cut.
    sqlx::query("UPDATE copies SET arr_edition = 'Extended' WHERE engine_file_id = 9603")
        .execute(pool)
        .await
        .unwrap();
    // Neither a stale observation nor a different or unreadable
    // part can turn the owner's choice into an available receipt.
    sqlx::query(
        "INSERT INTO title_server (server, rating_key, title_id, library_id, edition, seen_at, readable_movie_parts)
         SELECT 'plex-a', id::text, id, 's1', 'Extended', now() - interval '1 day', ARRAY[9603]::bigint[]
         FROM titles WHERE tmdb_id=603 ON CONFLICT(server,rating_key)
         DO UPDATE SET edition=excluded.edition,seen_at=excluded.seen_at,readable_movie_parts=excluded.readable_movie_parts",
    )
    .execute(pool)
    .await
    .unwrap();
    for parts in [None, Some(vec![9999_i64]), Some(vec![9603])] {
        pass(&fx.st).await;
        assert_ne!(portal.both(&fx.app, &first, cut).await, "available");
        sqlx::query(
            "UPDATE title_server SET seen_at=now(), readable_movie_parts=$1 WHERE server='plex-a'",
        )
        .bind(parts)
        .execute(pool)
        .await
        .unwrap();
    }
    pass(&fx.st).await;
    assert_eq!(portal.both(&fx.app, &first, cut).await, "available");
    portal.close(fx.t).await;
}

/// A pass that already read the movie pauses on the next section while
/// the owner chooses Extended. It must not prove this new approval.
#[tokio::test]
async fn approval_waits_for_a_new_complete_listing_even_after_a_plex_rematch() {
    use super::native_plex_files::{over_plex, plex_pass, plex_through, record_plex};
    let Some(fx) = monitoring::setup("native_approval_rematch").await else {
        return;
    };
    let pool = &fx.t.pool;
    over_plex(pool, "films", "1", "movie").await;
    record_plex(&fx.recorded);
    let portal = Portal::open(&fx.t).await;
    let viewer = portal.viewer(pool, 5101, "First Viewer", false).await;
    let id = portal.ask(&fx.st, &viewer, "movie", 603, &[], None).await;
    let app = fx.app.clone();
    let server = plex_through(auto::with_hook(
        fx.recorded.clone(),
        "/library/sections/2/all",
        async move {
            let (status, answer) = act(
                &app,
                id,
                "approve?edition=extended&editionLabel=Extended",
                None,
            )
            .await;
            assert_eq!(status, StatusCode::OK, "{answer}");
        },
    ));
    let mut listing: Value = serde_json::from_str(&fixture("plex_native_movies.json")).unwrap();
    let movie = &mut listing["MediaContainer"]["Metadata"][0];
    movie["editionTitle"] = json!("Extended");
    let part = &mut movie["Media"][0]["Part"][0];
    part["exists"] = json!(true);
    part["accessible"] = json!(true);
    let read = |listing: &Value| {
        fx.recorded.answer(
            Method::Get,
            &format!(
                "{}/library/sections/1/all?includeGuids=1&type=1",
                super::PLEX
            ),
            200,
            &listing.to_string(),
        );
    };
    read(&listing);
    plex_pass(pool, &server, true).await.unwrap();
    pass(&fx.st).await;
    assert_ne!(portal.both(&fx.app, &viewer, id).await, "available");

    // A second TMDB id must withhold proof even when only one of the
    // possible matches exists in the local catalog.
    let mut ambiguous = listing.clone();
    ambiguous["MediaContainer"]["Metadata"][0]["Guid"]
        .as_array_mut()
        .unwrap()
        .push(json!({"id":"tmdb://999999"}));
    read(&ambiguous);
    plex_pass(pool, &server, true).await.unwrap();
    pass(&fx.st).await;
    assert_ne!(portal.both(&fx.app, &viewer, id).await, "available");

    // One inaccessible part holds a multipart version. An alternate
    // complete version is eligible independently.
    let mut partial = listing.clone();
    let movie = &mut partial["MediaContainer"]["Metadata"][0];
    let mut parts = movie["Media"][0]["Part"].as_array().unwrap().clone();
    parts.push(json!({"id": 29000, "file":"/m/Disc2.mkv","exists":true,"accessible":false}));
    movie["Media"][0]["Part"] = json!(parts);
    read(&partial);
    plex_pass(pool, &server, true).await.unwrap();
    pass(&fx.st).await;
    assert_ne!(portal.both(&fx.app, &viewer, id).await, "available");

    // Plex assigned the unchanged first part to a different rating key.
    // Keep a separate incomplete version in this same listing.
    let movie = &mut listing["MediaContainer"]["Metadata"][0];
    movie["ratingKey"] = json!("9003");
    movie["Media"]
        .as_array_mut()
        .unwrap()
        .push(json!({"Part":[parts[1].clone()]}));
    read(&listing);
    plex_pass(pool, &server, true).await.unwrap();
    let key: i64 = sqlx::query_scalar(
        "SELECT engine_title_id FROM copies WHERE engine='plex' AND engine_file_id=26031",
    )
    .fetch_one(pool)
    .await
    .unwrap();
    assert_eq!(key, 9003);
    pass(&fx.st).await;
    assert_eq!(portal.both(&fx.app, &viewer, id).await, "available");
    portal.close(fx.t).await;
}

#[tokio::test]
async fn approval_shares_only_a_plex_confirmed_matching_edition() {
    let Some(fx) = auto::setup("native_approval_shared").await else {
        return;
    };
    let portal = Portal::open(&fx.t).await;
    let pool = &fx.t.pool;
    movie_record(&fx.recorded, 603, "Fixture Film");
    let matching = "Fixture.Film.1999.Extended.1080p.WEB-DL.x265-GRP";
    auto::found(&fx, vec![auto::offer("rel-1", matching, Some(603), None)]).await;
    let first = portal.viewer(pool, 5101, "First Viewer", false).await;
    let second = portal.viewer(pool, 5102, "Second Viewer", false).await;
    let other = portal.viewer(pool, 5103, "Third Viewer", false).await;
    let one = portal.ask(&fx.st, &first, "movie", 603, &[], None).await;
    let two = portal.ask(&fx.st, &second, "movie", 603, &[], None).await;
    let three = portal.ask(&fx.st, &other, "movie", 603, &[], None).await;
    for id in [one, two, three] {
        let path = if id == three {
            "approve?edition=unrated&editionLabel=Unrated"
        } else {
            "approve?edition=extended&editionLabel=Extended"
        };
        let (status, answer) = act(&fx.app, id, path, None).await;
        assert_eq!(status, StatusCode::OK, "{answer}");
    }
    // The shared search produces a single grab. No other viewer may
    // borrow that grab's intermediate status or retry its import.
    let running = acts_runtime(&fx.st);
    pass(&fx.st).await;
    super::acts_rest(pool).await;
    running.stop().await;
    let grabs: Vec<(i64, i64, String)> =
        sqlx::query_as("SELECT act_id, intent_id, edition FROM native_grabs")
            .fetch_all(pool)
            .await
            .unwrap();
    assert_eq!(grabs.len(), 1, "{grabs:?}");
    let (grab, owner, cut) = grabs.into_iter().next().unwrap();
    assert!([one, two].contains(&owner));
    assert_eq!(cut, "Extended");
    auto::confirm(&fx, grab, HASH_1).await;
    let sends = fx
        .recorded
        .calls_sent()
        .into_iter()
        .filter(|c| c.method == Method::Post && c.url.ends_with("/api/v2/torrents/add"))
        .count();
    assert_eq!(sends, 1);
    sqlx::query(
        "INSERT INTO downloads (client, hash, name, state, status, progress, size_bytes, protocol,
                                content_path, category)
         SELECT client, download_id, 'Release', 'uploading', 'seeding', 1, 1, 'torrent',
                '/downloads/Fixture.Film', 'movies' FROM native_grabs WHERE act_id=$1",
    )
    .bind(grab)
    .execute(pool)
    .await
    .unwrap();
    let started = {
        let mut conn = pool.acquire().await.unwrap();
        singularr::import::store::start(&mut conn).await.unwrap()
    };
    assert_eq!(started.len(), 1);
    pass(&fx.st).await;
    for (token, id) in [(&first, one), (&second, two)] {
        let status = portal.both(&fx.app, token, id).await;
        assert_eq!(status == "importing", id == owner, "{status}");
        assert_ne!(status, "available");
    }
    assert_ne!(portal.both(&fx.app, &other, three).await, "importing");
    sqlx::query(
        "WITH confirmed AS (
           UPDATE native_imports SET state = 'imported', closed_at = now()
            WHERE grab_act_id = $1 RETURNING id, intent_id)
         INSERT INTO native_fulfillments (reference, scope, import_id, ordinal)
          SELECT 'intent:' || intent_id, 'movie', id, 1 FROM confirmed",
    )
    .bind(grab)
    .execute(pool)
    .await
    .unwrap();
    pass(&fx.st).await;
    assert_eq!(portal.both(&fx.app, &first, one).await, "available");
    assert_eq!(portal.both(&fx.app, &second, two).await, "available");
    assert_ne!(portal.both(&fx.app, &other, three).await, "available");
    portal.close(fx.t).await;
}

#[tokio::test]
async fn approval_keeps_the_unrestricted_viewers_own_import_progress() {
    let Some(fx) = monitoring::setup("native_approval_own_progress").await else {
        return;
    };
    let portal = Portal::open(&fx.t).await;
    let pool = &fx.t.pool;
    let first = portal.viewer(pool, 5101, "First Viewer", false).await;
    let second = portal.viewer(pool, 5102, "Second Viewer", false).await;
    let any = portal.ask(&fx.st, &first, "movie", 605, &[], None).await;
    let cut = portal.ask(&fx.st, &second, "movie", 605, &[], None).await;
    approve(&fx.app, any).await;
    let path = "approve?edition=extended&editionLabel=Extended";
    let (status, answer) = act(&fx.app, cut, path, None).await;
    assert_eq!(status, StatusCode::OK, "{answer}");
    grabbed_and_imported(pool, 605, any, "placed").await;
    let newer = movie_import(
        pool,
        605,
        cut,
        "placed",
        "E34FE1C06BBA254A9DC9F519B335AA7C1367A88C",
    )
    .await;
    sqlx::query("UPDATE native_grabs SET edition='Extended' WHERE act_id=$1")
        .bind(newer)
        .execute(pool)
        .await
        .unwrap();
    pass(&fx.st).await;
    sqlx::query(
        "UPDATE native_imports SET state='failed', closed_at=now(), edition='Extended',
                 closed_why='Other viewer' WHERE grab_act_id=$1",
    )
    .bind(newer)
    .execute(pool)
    .await
    .unwrap();
    pass(&fx.st).await;
    assert_eq!(portal.both(&fx.app, &first, any).await, "importing");
    assert_eq!(portal.both(&fx.app, &second, cut).await, "failed");
    let (status, _) = act(&fx.app, any, "retry", None).await;
    assert_eq!(status, StatusCode::CONFLICT);
    portal.close(fx.t).await;
}

#[tokio::test]
async fn approval_rollback_never_discards_a_chosen_cut() {
    use super::native_monitoring_down::applied;
    const DOWN: &str = include_str!("../../rollback/0103_approval_edition.sql");
    let Some(fx) = monitoring::setup("native_approval_down").await else {
        return;
    };
    let pool = &fx.t.pool;
    async fn back_to_parts(pool: &PgPool) {
        sqlx::raw_sql(crate::rollbacks::back_to(110))
            .execute(pool)
            .await
            .unwrap();
        sqlx::raw_sql(include_str!(
            "../../rollback/0110_movie_rule_observations.sql"
        ))
        .execute(pool)
        .await
        .unwrap();
        sqlx::raw_sql(include_str!("../../rollback/0109_viewer_artwork.sql"))
            .execute(pool)
            .await
            .unwrap();
        sqlx::raw_sql(include_str!("../../rollback/0108_request_grants.sql"))
            .execute(pool)
            .await
            .unwrap();
        assert!(!applied(pool, 108).await);
        sqlx::raw_sql(include_str!("../../rollback/0107_viewer_receipts.sql"))
            .execute(pool)
            .await
            .unwrap();
        assert!(!applied(pool, 107).await);
        sqlx::raw_sql(include_str!("../../rollback/0106_request_admission.sql"))
            .execute(pool)
            .await
            .unwrap();
        assert!(!applied(pool, 106).await);
        sqlx::raw_sql(include_str!("../../rollback/0105_artwork_references.sql"))
            .execute(pool)
            .await
            .unwrap();
        assert!(!applied(pool, 105).await);
    }
    back_to_parts(pool).await;
    const PARTS: &str = include_str!("../../rollback/0104_readable_movie_parts.sql");
    sqlx::raw_sql(PARTS).execute(pool).await.unwrap();
    assert!(!applied(pool, 104).await);
    sqlx::raw_sql(DOWN).execute(pool).await.unwrap();
    assert!(!applied(pool, 103).await);
    // Exercise current writes on the current schema. The rollback
    // must still protect the selected cut when returning to 0103.
    super::db::MIGRATOR.run(pool).await.unwrap();
    let portal = Portal::open(&fx.t).await;
    let token = portal.viewer(pool, 5101, "First Viewer", false).await;
    let id = portal.ask(&fx.st, &token, "movie", 603, &[], None).await;
    let path = "approve?edition=extended&editionLabel=Extended";
    let (status, answer) = act(&fx.app, id, path, None).await;
    assert_eq!(status, StatusCode::OK, "{answer}");
    back_to_parts(pool).await;
    let mut conn = pool.acquire().await.unwrap();
    sqlx::raw_sql(PARTS).execute(&mut *conn).await.unwrap();
    let refused = sqlx::raw_sql(DOWN).execute(&mut *conn).await.unwrap_err();
    sqlx::raw_sql("ROLLBACK").execute(&mut *conn).await.unwrap();
    drop(conn);
    assert!(
        refused
            .to_string()
            .contains("Cannot discard a movie edition")
    );
    assert!(applied(pool, 103).await);
    super::db::MIGRATOR.run_to(105, pool).await.unwrap();
    assert!(applied(pool, 105).await);
    // Restore the schema required by the current HTTP handlers after testing the downgrade.
    super::db::MIGRATOR.run(pool).await.unwrap();
    let before = get_ok(&fx.app, "/api/v1/requests/intents?scope=native").await;
    assert_eq!(before["items"][0]["nativeEdition"], "Extended");
    portal.close(fx.t).await;
}

#[tokio::test]
async fn approval_rejects_an_unknown_cut_without_deciding_the_request() {
    let Some(fx) = monitoring::setup("native_approval_unknown").await else {
        return;
    };
    let portal = Portal::open(&fx.t).await;
    let pool = &fx.t.pool;
    let token = portal.viewer(pool, 5101, "First Viewer", false).await;
    let id = portal.ask(&fx.st, &token, "movie", 605, &[], None).await;
    for path in [
        "approve?edition=removed-cut&editionLabel=Extended",
        "approve?edition=extended&editionLabel=Unrated",
        "approve?editionLabel=Extended",
        "approve?edition=extended",
        "approve?edition=",
        "approve?edition=extended&edition=unrated",
    ] {
        let (status, answer) = act(&fx.app, id, path, None).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{answer}");
        assert_eq!(portal.both(&fx.app, &token, id).await, "requested");
        assert!(decided_for(pool, id).await.is_empty());
    }
    assert!(approve(&fx.app, id).await.get("edition").is_none());
    let episode = portal
        .ask(&fx.st, &token, "show", 1396, &[2], Some(1))
        .await;
    let (status, answer) = act(
        &fx.app,
        episode,
        "approve?edition=extended&editionLabel=Extended",
        None,
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{answer}");
    assert_eq!(portal.both(&fx.app, &token, episode).await, "requested");
    assert!(approve(&fx.app, episode).await.get("edition").is_none());
    portal.close(fx.t).await;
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

/// A queued approval still names the requested type if the library reference is inconsistent.
#[tokio::test]
async fn a_movie_request_cannot_search_a_series_library() {
    let Some(fx) = auto::setup("native_requests_kind").await else {
        return;
    };
    let portal = Portal::open(&fx.t).await;
    let pool = &fx.t.pool;
    movie_record(&fx.recorded, 605, "Third Film");
    let token = portal.viewer(pool, 5001, "First Viewer", false).await;
    let id = portal.ask(&fx.st, &token, "movie", 605, &[], None).await;
    approve(&fx.app, id).await;
    sqlx::query("UPDATE native_requests SET library_id = 'series' WHERE intent_id = $1")
        .bind(id)
        .execute(pool)
        .await
        .unwrap();

    pass(&fx.st).await;
    let (asked_at, state, reason) = native_row(pool, id).await;
    assert!(asked_at.is_none());
    assert_eq!(state, "failed");
    assert_eq!(
        reason.as_deref(),
        Some("The library and request have different media types")
    );
    assert!(decided_for(pool, id).await.is_empty());
    assert_eq!(portal.both(&fx.app, &token, id).await, "failed");
    portal.close(fx.t).await;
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
    let updates = rs::updates::feed(pool, 0).await.unwrap();
    assert_eq!(updates.last().unwrap().event, "request.reopened");
    assert_eq!(
        updates
            .iter()
            .filter(|u| u.event == "request.approved")
            .count(),
        1
    );
    assert_eq!(failures(pool, id).await, 1);
    let decisions = decided_for(pool, id).await;
    assert_eq!(decisions.len(), 2);
    assert_eq!(decisions[1]["edition"], Value::Null);
    portal.close(fx.t).await;
}

/// A later grab of the same movie for another viewer cannot change the cut on Search again.
#[tokio::test]
async fn search_again_keeps_the_failed_requests_own_movie_edition() {
    let Some(fx) = auto::setup("native_requests_again_cut").await else {
        return;
    };
    let portal = Portal::open(&fx.t).await;
    let pool = &fx.t.pool;
    movie_record(&fx.recorded, 605, "Third Film");
    let first = portal.viewer(pool, 5001, "First Viewer", false).await;
    let second = portal.viewer(pool, 5002, "Second Viewer", false).await;
    let id = portal.ask(&fx.st, &first, "movie", 605, &[], None).await;
    let other = portal.ask(&fx.st, &second, "movie", 605, &[], None).await;
    // Two unrestricted searches can share one decision under either
    // viewer. Establish the first viewer's own search before the second.
    approve(&fx.app, id).await;
    pass(&fx.st).await;
    let first_search = decided_for(pool, id).await;
    assert_eq!(first_search.len(), 1);
    assert_eq!(first_search[0]["edition"], Value::Null);
    approve(&fx.app, other).await;
    pass(&fx.st).await;
    let grab = grabbed_and_imported(pool, 605, id, "found").await;
    let later = movie_import(
        pool,
        605,
        other,
        "found",
        "BBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBB",
    )
    .await;
    for (act_id, label) in [(grab, "Extended"), (later, "Theatrical")] {
        sqlx::query("UPDATE native_grabs SET edition = $2 WHERE act_id = $1")
            .bind(act_id)
            .bind(label)
            .execute(pool)
            .await
            .unwrap();
        sqlx::query(
            "UPDATE native_imports SET state = 'failed', closed_at = now(), edition = $2,
                     closed_why = 'The file could not be read' WHERE grab_act_id = $1",
        )
        .bind(act_id)
        .bind(label)
        .execute(pool)
        .await
        .unwrap();
    }
    pass(&fx.st).await;
    assert_eq!(portal.both(&fx.app, &first, id).await, "failed");
    // The only collected release is a different cut. It must not be sent.
    auto::found(
        &fx,
        vec![auto::offer(
            "another-cut",
            "Third.Film.1999.Directors.Cut.1080p.WEB-DL.x265-GRP",
            Some(605),
            None,
        )],
    )
    .await;
    let (status, answer) = act(&fx.app, id, "search", None).await;
    assert_eq!(status, StatusCode::OK, "{answer}");
    pass(&fx.st).await;
    let decisions = decided_for(pool, id).await;
    assert_eq!(decisions.len(), 2, "{decisions:?}");
    assert_eq!(decisions[0]["edition"], Value::Null);
    assert_eq!(decisions[1]["edition"], "Extended");
    assert_eq!(decisions[1]["library"], "films");
    assert_eq!(decisions[1]["candidates"], 0, "{decisions:?}");
    assert!(decisions[1]["act"].is_null());
    assert_eq!(
        native::movie_edition(pool, other, "films", 605)
            .await
            .unwrap()
            .as_deref(),
        Some("Theatrical")
    );
    assert_eq!(
        native::movie_edition(pool, id, "other", 605).await.unwrap(),
        None
    );
    assert_eq!(
        native::movie_edition(pool, id, "films", 604).await.unwrap(),
        None
    );
    // A newer unrestricted grab of this request supersedes the old edition.
    movie_import(
        pool,
        605,
        id,
        "found",
        "CCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCC",
    )
    .await;
    assert_eq!(
        native::movie_edition(pool, id, "films", 605).await.unwrap(),
        None
    );
    portal.close(fx.t).await;
}

/// A replacement of the same edition carries the original request through the grab.
#[tokio::test]
async fn search_again_sends_only_the_matching_cut_for_the_same_request() {
    let Some(fx) = auto::setup("native_requests_again_match").await else {
        return;
    };
    let portal = Portal::open(&fx.t).await;
    let pool = &fx.t.pool;
    movie_record(&fx.recorded, 603, "Fixture Film");
    let token = portal.viewer(pool, 5001, "First Viewer", false).await;
    let id = portal.ask(&fx.st, &token, "movie", 603, &[], None).await;
    approve(&fx.app, id).await;
    pass(&fx.st).await;
    let original = movie_import(
        pool,
        603,
        id,
        "found",
        "E34FE1C06BBA254A9DC9F519B335AA7C1367A88C",
    )
    .await;
    sqlx::query("UPDATE native_grabs SET edition = 'Extended' WHERE act_id = $1")
        .bind(original)
        .execute(pool)
        .await
        .unwrap();
    sqlx::query(
        "UPDATE native_imports SET state = 'failed', closed_at = now(), edition = 'Extended',
         closed_why = 'The file could not be read' WHERE grab_act_id = $1",
    )
    .bind(original)
    .execute(pool)
    .await
    .unwrap();
    pass(&fx.st).await;
    assert_eq!(portal.both(&fx.app, &token, id).await, "failed");
    let matching = "Fixture.Film.1999.Extended.1080p.WEB-DL.x265-GRP";
    auto::found(
        &fx,
        vec![
            auto::offer("rel-2", WEB_DL, Some(603), None),
            auto::offer("rel-1", matching, Some(603), None),
        ],
    )
    .await;
    let (status, answer) = act(&fx.app, id, "search", None).await;
    assert_eq!(status, StatusCode::OK, "{answer}");
    let running = acts_runtime(&fx.st);
    pass(&fx.st).await;
    super::acts_rest(pool).await;
    running.stop().await;
    let decisions = decided_for(pool, id).await;
    assert_eq!(decisions.len(), 2, "{decisions:?}");
    let retry = &decisions[1];
    assert_eq!(retry["edition"], "Extended");
    assert_eq!(retry["candidates"], 1, "{retry}");
    assert_eq!(retry["release"], matching, "{retry}");
    let grab = retry["act"].as_i64().unwrap();
    assert_ne!(grab, original);
    let record: (i64, String, String) =
        sqlx::query_as("SELECT intent_id, edition, release FROM native_grabs WHERE act_id = $1")
            .bind(grab)
            .fetch_one(pool)
            .await
            .unwrap();
    assert_eq!(record, (id, "Extended".into(), matching.into()));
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
    let wrong = rs::IntentWrite {
        episode_tmdb_id: Some(888),
        ..asked("show", 1396, &[2], Some(1))
    };
    let other = portal.viewer(pool, 5002, "Second Viewer", false).await;
    let changed = portal.ask_as(&fx.st, &other, &wrong, &ungated()).await;
    let (status, result) = act(&fx.app, changed, "approve", None).await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{result}");
    assert!(monitoring::rows(pool, 1396).await.is_empty());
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
    let (status, answer) = act(&fx.app, id, "approve", None).await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{answer}");
    assert!(portal.mine(&token, id).await.needs_identity);
    let confirmed = asked("show", 1396, &[2], Some(1));
    rs::insert_intent(&portal.face, &token, &confirmed)
        .await
        .unwrap();
    let saved: Option<i64> =
        sqlx::query_scalar("SELECT episode_tmdb_id FROM request_intents WHERE id=$1")
            .bind(id)
            .fetch_one(pool)
            .await
            .unwrap();
    assert_eq!(saved, Some(60201));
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
    fixture_summary(&fx.st, pool, 2).await;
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
    visible_episodes(pool, 1396, &[9200, 9201, 9202, 9203]).await;
    pass(&fx.st).await;
    let mine = portal.mine(&token, id).await;
    assert_eq!(
        (mine.status.as_str(), mine.seasons, mine.gate_reason),
        ("available", vec![1, 2], Some(why))
    );
    portal.close(fx.t).await;
}

/// A retry never reopens a different viewer's import, or one the owner canceled.
#[tokio::test]
async fn retry_leaves_another_request_and_a_canceled_import_alone() {
    let Some(fx) = monitoring::setup("native_requests_scoped_retry").await else {
        return;
    };
    let portal = Portal::open(&fx.t).await;
    let pool = &fx.t.pool;
    let first = portal.viewer(pool, 5001, "First Viewer", false).await;
    let second = portal.viewer(pool, 5002, "Second Viewer", false).await;
    let a = portal.ask(&fx.st, &first, "movie", 605, &[], None).await;
    let b = portal.ask(&fx.st, &second, "movie", 605, &[], None).await;
    approve(&fx.app, a).await;
    approve(&fx.app, b).await;
    sqlx::query(
        "UPDATE native_requests SET state = 'failed', search_asked_at = NULL, searched_at = now()",
    )
    .execute(pool)
    .await
    .unwrap();
    let grab = grabbed_and_imported(pool, 605, b, "placed").await;
    for (id, state) in [(a, "failed"), (b, "cancelled")] {
        sqlx::query(
            "UPDATE native_imports SET state = $2, closed_at = now() WHERE grab_act_id = $1",
        )
        .bind(grab)
        .bind(state)
        .execute(pool)
        .await
        .unwrap();
        let (status, answer) = act(&fx.app, id, "retry", None).await;
        assert_eq!(status, StatusCode::OK, "{answer}");
        let kept: String =
            sqlx::query_scalar("SELECT state FROM native_imports WHERE grab_act_id = $1")
                .bind(grab)
                .fetch_one(pool)
                .await
                .unwrap();
        assert_eq!(kept, state);
        let asked: bool = sqlx::query_scalar(
            "SELECT search_asked_at IS NOT NULL FROM native_requests WHERE intent_id = $1",
        )
        .bind(id)
        .fetch_one(pool)
        .await
        .unwrap();
        assert!(asked);
    }
    portal.close(fx.t).await;
}

/// Older requests that never settle must not keep the next page from being read.
#[tokio::test]
async fn an_import_after_five_hundred_open_requests_is_seen() {
    let Some(fx) = monitoring::setup("native_requests_after_page").await else {
        return;
    };
    let portal = Portal::open(&fx.t).await;
    let pool = &fx.t.pool;
    let token = portal.viewer(pool, 5001, "First Viewer", false).await;
    // Seed one full page of older approvals before the real request.
    sqlx::raw_sql("BEGIN;
        SET LOCAL session_replication_role = replica;
        INSERT INTO request_intents (plex_account_id, display_name, kind, tmdb_id, seasons, state, created_at)
          SELECT 5001, 'First Viewer', 'movie', 2000 + n, '{}', 'shadow', now() - interval '2 hours' FROM generate_series(1,500) n;
        INSERT INTO native_requests (intent_id, library_id, state, decided_by)
          SELECT id, 'films', 'approved', 'requests:auto' FROM request_intents WHERE tmdb_id BETWEEN 2001 AND 2500;
        COMMIT;").execute(pool).await.unwrap();
    let id = portal.ask(&fx.st, &token, "movie", 605, &[], None).await;
    approve(&fx.app, id).await;
    sqlx::query("UPDATE native_requests SET search_asked_at = NULL, searched_at = now() WHERE intent_id = $1")
        .bind(id).execute(pool).await.unwrap();
    grabbed_and_imported(pool, 605, id, "placed").await;
    pass(&fx.st).await;
    assert_eq!(portal.both(&fx.app, &token, id).await, "importing");
    let first = super::requests_speed::owner_window(&fx.app, "501 Native requests").await;
    assert_eq!(first["window"]["native"].as_array().unwrap().len(), 10);
    assert_eq!(first["window"]["order"].as_array().unwrap().len(), 10);
    // An older failure is found before paging, even beyond the first hundred.
    sqlx::raw_sql("UPDATE native_requests SET state='failed' WHERE intent_id=(SELECT min(intent_id) FROM native_requests)").execute(pool).await.unwrap();
    let page = get_ok(
        &fx.app,
        "/api/v1/requests?view=window&native=true&status=attention&movie_size=1",
    )
    .await;
    assert_eq!(page["window"]["native"][0]["nativeState"], "failed");
    assert_eq!(page["window"]["native"].as_array().unwrap().len(), 1);
    assert_eq!(
        page["window"]["counts"]
            .as_array()
            .unwrap()
            .iter()
            .map(|g| g["overall"].as_i64().unwrap())
            .sum::<i64>(),
        501
    );
    // A viewer linked to a manager account has the same history on People and Requests.
    sqlx::query("UPDATE request_intents SET seerr_user_id=9005 WHERE id=$1")
        .bind(id)
        .execute(pool)
        .await
        .unwrap();
    let people = get_ok(&fx.app, "/api/v1/requests?view=people&person=u-9005").await;
    assert_eq!(people["people"][0]["requests"], 1);
    let filtered = get_ok(
        &fx.app,
        "/api/v1/requests?view=window&native=true&person=u-9005",
    )
    .await;
    assert_eq!(filtered["window"]["order"], json!([format!("native-{id}")]));
    portal.close(fx.t).await;
}

#[tokio::test]
async fn a_native_intake_failure_is_private_on_both_request_lists() {
    let Some(fx) = monitoring::setup("native_requests_intake_reason").await else {
        return;
    };
    let portal = Portal::open(&fx.t).await;
    let pool = &fx.t.pool;
    let token = portal.viewer(pool, 5001, "First Viewer", false).await;
    let id = portal.ask(&fx.st, &token, "movie", 606, &[], None).await;
    let why = "This request could not be read";
    sqlx::query("UPDATE request_intents SET state = 'failed', outcome = $2 WHERE id = $1")
        .bind(id)
        .bind(json!({"error": why}))
        .execute(pool)
        .await
        .unwrap();
    assert_eq!(
        owner_reads(&fx.app, id).await,
        (Some("failed".to_string()), Some(why.to_string()))
    );
    let path = "/api/v1/requests?view=window&native=true&status=attention";
    let page = get_ok(&fx.app, path).await;
    assert_eq!(page["window"]["order"], json!([format!("native-{id}")]));
    assert_eq!(page["window"]["native"][0]["nativeReason"], why);
    assert!(page["window"]["native"][0].get("outcome").is_none());
    let active = get_ok(
        &fx.app,
        "/api/v1/requests?view=window&native=true&status=moving",
    )
    .await;
    assert_eq!(active["window"]["order"], json!([]));
    assert_eq!(active["window"]["counts"], page["window"]["counts"]);
    // The intent exists, but no decision started work that can be retried.
    let (status, answer) = act(&fx.app, id, "retry", None).await;
    assert_eq!(status, StatusCode::CONFLICT, "{answer}");
    assert_eq!(
        act(&fx.app, id + 100, "retry", None).await.0,
        StatusCode::NOT_FOUND
    );
    assert_eq!(
        owner_reads(&fx.app, id).await,
        (Some("failed".to_string()), Some(why.to_string()))
    );
    // A raw intake error is private to the owner, unlike a decline.
    assert_eq!(portal.reads(&token, id).await.1, None);
    let (reader, _) = super::granted(&fx.st, "Request reader", Vec::new()).await;
    reader_sees_status(&fx.app, &reader, id, "failed", why).await;
    let (status, _, body) = call(&fx.app, "GET", path, &[("authorization", &reader)], None).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert!(!body.to_string().contains(why));

    // An intake failure has no decision row. After the last library
    // is archived, only the full intents list still contains it.
    sqlx::query(
        "UPDATE defined_libraries SET archived = true, revision = revision + 1
                 WHERE definition ->> 'kind' = 'movie' AND NOT archived",
    )
    .execute(pool)
    .await
    .unwrap();
    let (status, _, page) = call(
        &fx.app,
        "GET",
        "/api/v1/requests/intents",
        &[("authorization", &reader)],
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let item = page["items"]
        .as_array()
        .unwrap()
        .iter()
        .find(|i| i["id"] == id)
        .unwrap();
    assert!(item["nativeState"].is_null());
    assert_eq!(item["state"], "failed");
    assert!(!item.to_string().contains(why));
    let (_, _, owner) = call(&fx.app, "GET", "/api/v1/requests/intents", &OWNER, None).await;
    let item = owner["items"]
        .as_array()
        .unwrap()
        .iter()
        .find(|i| i["id"] == id)
        .unwrap();
    assert_eq!(item["outcome"]["error"], why);
    portal.close(fx.t).await;
}

async fn wait_for_retry(pool: &PgPool, blocker: i32) {
    tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            let waiting: bool = sqlx::query_scalar(
                "SELECT EXISTS(SELECT FROM pg_stat_activity WHERE datname=current_database()
                    AND $1=ANY(pg_blocking_pids(pid)))",
            )
            .bind(blocker)
            .fetch_one(pool)
            .await
            .unwrap();
            if waiting {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("Retry did not reach the locked row");
}

/// Another Retry can arrive after the import reopened but before the request settled.
#[tokio::test]
async fn retry_cannot_search_over_an_active_import() {
    let Some(fx) = monitoring::setup("native_requests_retry_active").await else {
        return;
    };
    let portal = Portal::open(&fx.t).await;
    let pool = &fx.t.pool;
    let token = portal.viewer(pool, 5001, "First Viewer", false).await;
    let id = portal.ask(&fx.st, &token, "movie", 605, &[], None).await;
    approve(&fx.app, id).await;
    grabbed_and_imported(pool, 605, id, "found").await;
    sqlx::query(
        "UPDATE native_requests SET state = 'failed', search_asked_at = NULL,
                searched_at = now() WHERE intent_id = $1",
    )
    .bind(id)
    .execute(pool)
    .await
    .unwrap();
    let (status, answer) = act(&fx.app, id, "retry", None).await;
    assert_eq!(status, StatusCode::CONFLICT, "{answer}");
    let unchanged: bool = sqlx::query_scalar(
        "SELECT state = 'failed' AND search_asked_at IS NULL FROM native_requests WHERE intent_id = $1",
    )
    .bind(id)
    .fetch_one(pool)
    .await
    .unwrap();
    assert!(unchanged);
    portal.close(fx.t).await;
}

/// Even without an import to reopen, Retry must still refer to the same failed search.
#[tokio::test]
async fn retry_cannot_supersede_a_later_search() {
    let Some(fx) = monitoring::setup("native_requests_retry_later_search").await else {
        return;
    };
    let portal = Portal::open(&fx.t).await;
    let pool = &fx.t.pool;
    let token = portal.viewer(pool, 5001, "First Viewer", false).await;
    let id = portal.ask(&fx.st, &token, "movie", 605, &[], None).await;
    approve(&fx.app, id).await;
    sqlx::query(
        "UPDATE native_requests SET state = 'failed', search_asked_at = NULL,
                searched_at = now() WHERE intent_id = $1",
    )
    .bind(id)
    .execute(pool)
    .await
    .unwrap();
    let mut tx = pool.begin().await.unwrap();
    let blocker: i32 = sqlx::query_scalar(
        "UPDATE native_requests SET searched_at = searched_at + interval '1 second'
         WHERE intent_id = $1 RETURNING pg_backend_pid()",
    )
    .bind(id)
    .fetch_one(&mut *tx)
    .await
    .unwrap();
    let release = async {
        wait_for_retry(pool, blocker).await;
        tx.commit().await.unwrap();
    };
    let ((status, answer), ()) = tokio::time::timeout(Duration::from_secs(20), async {
        tokio::join!(act(&fx.app, id, "retry", None), release)
    })
    .await
    .expect("Retry must finish after the request is unlocked");
    assert_eq!(status, StatusCode::CONFLICT, "{answer}");
    assert_eq!(act(&fx.app, id, "search", None).await.0, StatusCode::OK);
    assert_eq!(
        act(&fx.app, id, "retry", None).await.0,
        StatusCode::CONFLICT
    );
    assert_eq!(act(&fx.app, id, "search", None).await.0, StatusCode::OK);
    portal.close(fx.t).await;
}

/// A user can request another search while Retry waits on the import row.
/// A later grab can supersede the one Retry read, too.
#[tokio::test]
async fn retry_checks_the_latest_grab_and_search_after_locking_the_import() {
    let Some(fx) = monitoring::setup("native_requests_stale_retry").await else {
        return;
    };
    let portal = Portal::open(&fx.t).await;
    let pool = &fx.t.pool;
    let token = portal.viewer(pool, 5001, "First Viewer", false).await;
    let id = portal.ask(&fx.st, &token, "movie", 605, &[], None).await;
    approve(&fx.app, id).await;
    let grab = grabbed_and_imported(pool, 605, id, "found").await;
    for search in [true, false] {
        sqlx::query(
            "UPDATE native_requests SET state = 'failed', search_asked_at = NULL,
                    searched_at = now() WHERE intent_id = $1",
        )
        .bind(id)
        .execute(pool)
        .await
        .unwrap();
        sqlx::query(
            "UPDATE native_imports SET state = 'failed', closed_at = now()
                    WHERE grab_act_id = $1",
        )
        .bind(grab)
        .execute(pool)
        .await
        .unwrap();
        let mut tx = pool.begin().await.unwrap();
        let blocker: i32 = sqlx::query_scalar(
            "SELECT pg_backend_pid() FROM native_imports WHERE grab_act_id = $1 FOR UPDATE",
        )
        .bind(grab)
        .fetch_one(&mut *tx)
        .await
        .unwrap();
        let supersede = async {
            wait_for_retry(pool, blocker).await;
            if search {
                // A second writer has its own journal. Commit the state that
                // Search again writes before releasing the import.
                sqlx::query(
                    "UPDATE native_requests SET state = 'approved', reason = NULL,
                            search_asked_at = now(), changed_at = now() WHERE intent_id = $1",
                )
                .bind(id)
                .execute(&mut *tx)
                .await
                .unwrap();
            } else {
                sqlx::query("WITH newer AS (
                    INSERT INTO acts (integration, action, idempotency_key, request_hash, request, state, actor, kind)
                    VALUES ('qbittorrent','grab','later-grab','h','{}','confirmed','user:requests','client') RETURNING id)
                    INSERT INTO native_grabs (act_id, library_id, library_revision, library_name, kind, tmdb_id, title, profile, source, indexer_id, indexer, release_key, release, protocol, client, mark, searched_at, verdict, intent_id)
                    SELECT newer.id, g.library_id, g.library_revision, g.library_name, g.kind, g.tmdb_id, g.title, g.profile, g.source, g.indexer_id, g.indexer, 'later', g.release, g.protocol, g.client, g.mark, now(), g.verdict, g.intent_id
                    FROM newer, native_grabs g WHERE g.act_id = $1")
                    .bind(grab).execute(pool).await.unwrap();
            }
            tx.commit().await.unwrap();
        };
        let ((status, answer), ()) = tokio::time::timeout(Duration::from_secs(20), async {
            tokio::join!(act(&fx.app, id, "retry", None), supersede)
        })
        .await
        .expect("Retry must finish after the import is unlocked");
        assert_eq!(status, StatusCode::CONFLICT, "{answer}");
        let state: String =
            sqlx::query_scalar("SELECT state FROM native_imports WHERE grab_act_id = $1")
                .bind(grab)
                .fetch_one(pool)
                .await
                .unwrap();
        assert_eq!(state, "failed");
    }
    portal.close(fx.t).await;
}

/// Missing metadata is not proof that there is no failed import.
#[tokio::test]
async fn retry_keeps_the_failure_while_the_season_is_unavailable() {
    let Some(fx) = monitoring::setup("native_requests_held_retry").await else {
        return;
    };
    let portal = Portal::open(&fx.t).await;
    let pool = &fx.t.pool;
    title(pool, "show", 1396, Some(81189), "Breaking Bad").await;
    let token = portal.viewer(pool, 5001, "First Viewer", false).await;
    let id = portal.ask(&fx.st, &token, "show", 1396, &[1], None).await;
    approve(&fx.app, id).await;
    sqlx::query(
        "UPDATE native_requests SET state = 'failed', reason = 'Import failed',
                search_asked_at = NULL, searched_at = now() WHERE intent_id = $1",
    )
    .bind(id)
    .execute(pool)
    .await
    .unwrap();
    fx.recorded
        .answer(Method::Get, &format!("{TMDB}/tv/1396/season/1"), 503, "{}");
    let (status, answer) = act(&fx.app, id, "retry", None).await;
    assert_eq!(status, StatusCode::CONFLICT, "{answer}");
    let row: (String, Option<String>, bool) = sqlx::query_as(
        "SELECT state, reason, search_asked_at IS NULL FROM native_requests WHERE intent_id = $1",
    )
    .bind(id)
    .fetch_one(pool)
    .await
    .unwrap();
    assert_eq!(row, ("failed".into(), Some("Import failed".into()), true));
    portal.close(fx.t).await;
}

#[tokio::test]
async fn a_future_season_keeps_its_own_viewer_waiting_after_partial_delivery() {
    let Some(fx) = monitoring::setup("request_future").await else {
        return;
    };
    let pool = &fx.t.pool;
    fixture_summary(&fx.st, pool, 1).await;
    let portal = Portal::open(&fx.t).await;
    let a = portal.viewer(pool, 5101, "Same name", false).await;
    let b = portal.viewer(pool, 5102, "Same name", false).await;
    title(pool, "show", 1396, Some(81189), "Fixture").await;
    let source = fx.st.metadata.records(pool);
    use singularr::metadata::{records, store as cache};
    let key = records::localized(&records::season_path(1396, 2), &source.language);
    let date = |n: i64| (Utc::now().date_naive() + chrono::TimeDelta::days(n)).to_string();
    let mut later = json!({"season_number":2,"episodes":[{"season_number":2,"episode_number":1,"id":60201,"air_date":date(60)}]});
    cache::put(pool, &key, Some(&later)).await.unwrap();
    let single = portal.ask(&fx.st, &a, "show", 1396, &[1], None).await;
    let both = portal.ask(&fx.st, &b, "show", 1396, &[1, 2], None).await;
    approve(&fx.app, single).await;
    approve(&fx.app, both).await;
    for n in [1, 2] {
        file(
            pool,
            1396,
            "s2",
            9250 + i64::from(n),
            Some((1, n)),
            &format!("Show.S01E{n:02}.1080p.WEB-DL.x265-GRP"),
        )
        .await;
    }
    visible_episodes(pool, 1396, &[9251, 9252]).await;
    pass(&fx.st).await;
    assert_eq!(portal.both(&fx.app, &a, single).await, "available");
    assert_ne!(portal.both(&fx.app, &b, both).await, "available");
    assert!(
        rs::face_history(&portal.face, &a, 1)
            .await
            .unwrap()
            .0
            .iter()
            .all(|r| r.id == single)
    );
    assert!(
        rs::face_history(&portal.face, &b, 1)
            .await
            .unwrap()
            .0
            .iter()
            .all(|r| r.id == both)
    );
    later["episodes"][0]["air_date"] = json!(date(-2));
    cache::put(pool, &key, Some(&later)).await.unwrap();
    pass(&fx.st).await;
    assert_ne!(portal.both(&fx.app, &b, both).await, "available");
    file(
        pool,
        1396,
        "s2",
        9301,
        Some((2, 1)),
        "Show.S02E01.1080p.WEB-DL.x265-GRP",
    )
    .await;
    visible_episodes(pool, 1396, &[9251, 9252, 9301]).await;
    pass(&fx.st).await;
    assert_eq!(portal.both(&fx.app, &b, both).await, "available");
    portal.close(fx.t).await;
}

#[tokio::test]
async fn overlapping_episodes_share_only_verified_delivery() {
    let Some(fx) = auto::setup("request_shared_episode").await else {
        return;
    };
    let pool = &fx.t.pool;
    let portal = Portal::open(&fx.t).await;
    sqlx::raw_sql(
        r#"INSERT INTO engine_state (engine, kind) VALUES ('plex-a','plex');
          INSERT INTO libraries (id,name,kind,integration,section_key,machine_id)
          VALUES ('s2','Television','show','plex-a','2','m1');
          UPDATE defined_libraries SET revision=revision+1,definition=jsonb_set(definition,'{plexSource}',
          '{"source":"plex-a","machine":"m1","section":"2","kind":"show"}') WHERE id='series';"#,
    )
    .execute(pool)
    .await
    .unwrap();
    fixture_summary(&fx.st, pool, 1).await;
    let calendar = json!({"season_number":2,"episodes":[{"id":60201,"season_number":2,"episode_number":1,"air_date":"2009-03-08"}]});
    fx.recorded.answer(
        Method::Get,
        &format!("{TMDB}/tv/1396/season/2"),
        200,
        &calendar.to_string(),
    );
    auto::found(
        &fx,
        vec![auto::offer(
            "shared",
            "Breaking.Bad.S02E01.1080p.WEB-DL.x265-GRP",
            None,
            Some(auto::SHOW_TVDB),
        )],
    )
    .await;
    let a = portal.viewer(pool, 5201, "Alex", false).await;
    let b = portal.viewer(pool, 5202, "Alex", false).await;
    let one = portal.ask(&fx.st, &a, "show", 1396, &[2], Some(1)).await;
    let two = portal.ask(&fx.st, &b, "show", 1396, &[2], Some(1)).await;
    for id in [one, two] {
        approve(&fx.app, id).await;
    }
    let run = acts_runtime(&fx.st);
    pass(&fx.st).await;
    super::acts_rest(pool).await;
    run.stop().await;
    let grabs: Vec<(i64, i64)> = sqlx::query_as("SELECT act_id,intent_id FROM native_grabs")
        .fetch_all(pool)
        .await
        .unwrap();
    assert_eq!(grabs.len(), 1, "{grabs:?}");
    let (act, owner) = grabs[0];
    let (token, other, peer) = if owner == one {
        (&a, &b, two)
    } else {
        (&b, &a, one)
    };
    auto::confirm(&fx, act, HASH_1).await;
    pass(&fx.st).await;
    assert_eq!(portal.both(&fx.app, token, owner).await, "downloading");
    assert_eq!(portal.both(&fx.app, other, peer).await, "approved");
    file(
        pool,
        1396,
        "s2",
        9301,
        Some((2, 1)),
        "Breaking.Bad.S02E01.1080p.WEB-DL.x265-GRP",
    )
    .await;
    visible_episodes(pool, 1396, &[]).await;
    pass(&fx.st).await;
    assert_ne!(portal.both(&fx.app, token, owner).await, "available");
    assert_ne!(portal.both(&fx.app, other, peer).await, "available");
    file(
        pool,
        1396,
        "s2",
        9302,
        Some((2, 1)),
        "Breaking.Bad.S02E01.1080p.WEB-DL.x265-ALT",
    )
    .await;
    visible_episodes(pool, 1396, &[9302]).await;
    pass(&fx.st).await;
    for (token, id) in [(&a, one), (&b, two)] {
        assert_eq!(portal.both(&fx.app, token, id).await, "available");
    }
    portal.close(fx.t).await;
}

#[tokio::test]
async fn request_targets_refuse_ambiguous_or_outdated_libraries_without_monitoring() {
    let Some(fx) = monitoring::setup("request_target_conflict").await else {
        return;
    };
    let portal = Portal::open(&fx.t).await;
    let pool = &fx.t.pool;
    let token = portal.viewer(pool, 5050, "Viewer", true).await;
    sqlx::query(
        "INSERT INTO defined_libraries(id,creation_key,definition)
        SELECT 'alternate','alternate',definition - 'plexSource' FROM defined_libraries WHERE id='films'",
    )
    .execute(pool)
    .await
    .unwrap();
    let id = portal.ask(&fx.st, &token, "movie", 603, &[], None).await;
    assert_eq!(native_requests::approve_automatic(&fx.st).await.unwrap(), 0);
    assert_eq!(portal.both(&fx.app, &token, id).await, "requested");
    for (suffix, expected) in [
        ("", StatusCode::CONFLICT),
        ("?library=films", StatusCode::BAD_REQUEST),
        ("?revision=1", StatusCode::BAD_REQUEST),
        ("?library=films&revision=2", StatusCode::CONFLICT),
        ("?library=series&revision=1", StatusCode::CONFLICT),
        ("?library=alternate&revision=1", StatusCode::CONFLICT),
    ] {
        let (status, result) = act(&fx.app, id, &format!("approve{suffix}"), None).await;
        assert_eq!(status, expected, "{suffix} {result}");
    }
    assert!(monitoring::rows(pool, 603).await.is_empty());
    assert!(bodies(pool, "monitoring_changed").await.is_empty());
    assert_eq!(portal.both(&fx.app, &token, id).await, "requested");
    // A library without a folder cannot take a file, so beside one that can it is no second choice.
    sqlx::query(
        r#"UPDATE defined_libraries SET revision=revision+1, definition=definition
            || '{"destinations":[{"root":"/library/movies","relative":"Films"}]}' WHERE id='films'"#,
    )
    .execute(pool)
    .await
    .unwrap();
    assert_eq!(native_requests::approve_automatic(&fx.st).await.unwrap(), 1);
    let library: String =
        sqlx::query_scalar("SELECT target_library FROM request_intents WHERE id=$1")
            .bind(id)
            .fetch_one(pool)
            .await
            .unwrap();
    assert_eq!(library, "films");
    portal.close(fx.t).await;
}
