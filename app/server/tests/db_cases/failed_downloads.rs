//! Failed downloads of Native grabs (GitHub #12). A download its client lists as Failed on two
//! reads of the downloads pass at least five minutes apart is recorded once: its release is then
//! refused for the title's scope, in the interactive list and in the automatic search alike, the
//! scope is no longer held by it, and one automatic search of the scope starts again, three a day
//! at most. Allow again lifts the refusal. The fixture is the automatic search's: a fake
//! qBittorrent and a fake SABnzbd answer from the recorded transport, the releases come from the
//! fixture's feed. The downloads pass's read is the client's listing given to
//! `acquire::failed::observe`, as the pass gives it; five minutes pass by moving the first read
//! back. Nothing here reaches a real service.

use super::native_auto_search::{
    Fx, HASH_1, SHOW_TVDB, WEB_DL, confirm, found, native, offer, setup,
};
use super::{
    Area, Grant, Method, StatusCode, actors_of, acts_runtime, call, deliver_acts, fixture, get_ok,
    granted,
};
use serde_json::{Value, json};
use singularr::acquire::failed;
use singularr::acquire::grabs::store as grabs_store;
use singularr::engines::ClientDownload;
use singularr::lifecycle::downloads::{Claims, GrabClaim, reconcile};
use singularr_sdk::indexers::{IndexerOffer, ReleaseLink};
use sqlx::PgPool;
use std::time::Duration;

const OWNER: [(&str, &str); 1] = [("x-auth-request-email", "owner@example.com")];
const HASH_2: &str = "D23FE1C06BBA254A9DC9F519B335AA7C1367A88B";
const HASH_3: &str = "E34FE1C06BBA254A9DC9F519B335AA7C1367A88C";
const HASH_4: &str = "F45FE1C06BBA254A9DC9F519B335AA7C1367A88D";
/// The id the recorded SABnzbd history gives its failed job.
const SAB_JOB: &str = "ae549c12-74ac-4cf8-b54b-7988205bac15";
const CAPPED: &str = "Failed three times today: search again by hand";

fn films() -> Value {
    json!({"library": "films", "revision": 1})
}

/// One press of the automatic search of a title by the owner, followed to its end.
async fn press(fx: &Fx, title: &str, body: Value) -> (StatusCode, Value) {
    let path = format!("/api/v1/titles/{title}/native-search");
    let (status, _, answer) = call(&fx.app, "POST", &path, &OWNER, Some(&body.to_string())).await;
    if status != StatusCode::ACCEPTED {
        return (status, answer);
    }
    let run = answer["run"].as_u64().expect("the press names its run");
    let path = format!("/api/v1/titles/{title}/native-search/{run}");
    for _ in 0..1200 {
        let (status, _, view) = call(&fx.app, "GET", &path, &OWNER, None).await;
        assert_eq!(status, StatusCode::OK, "{path}: {view}");
        if view["state"] != "running" {
            return (StatusCode::OK, view);
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    panic!("{path} did not end within 60 s");
}

/// The one search of an answer.
fn only(answer: &Value) -> &Value {
    let searches = answer["searches"].as_array().unwrap();
    assert_eq!(searches.len(), 1, "{answer}");
    &searches[0]
}

/// Why a search was not made, and the act it names.
fn held(one: &Value) -> (Option<&str>, Option<i64>) {
    (one["held"]["reason"].as_str(), one["held"]["act"].as_i64())
}

/// A torrent as qBittorrent lists it.
fn torrent(hash: &str, state: &str) -> Value {
    json!({"hash": hash.to_lowercase(), "state": state, "name": "Fixture.Film", "tags": "singularr",
        "progress": 0.25})
}

/// What qBittorrent lists from now on: these torrents.
fn lists(fx: &Fx, torrents: &[Value]) {
    fx.recorded.answer(
        Method::Get,
        "/api/v2/torrents/info",
        200,
        &json!(torrents).to_string(),
    );
}

/// A usenet release with its link and the provider IDs its indexer gives.
fn usenet(item: &str, name: &str, tmdb: i64) -> IndexerOffer {
    let mut offer = offer(item, name, Some(tmdb), None);
    offer.link = ReleaseLink::new(
        &format!("https://indexer.example/getnzb/{item}.nzb"),
        false,
        None,
    );
    assert!(offer.link.is_some());
    offer
}

/// The adds qBittorrent was sent.
fn adds(fx: &Fx) -> usize {
    fx.recorded
        .calls_sent()
        .iter()
        .filter(|c| c.method == Method::Post && c.url.contains("/api/v2/torrents/add"))
        .count()
}

/// The grabs made so far, and the newest.
async fn grabs(pool: &PgPool) -> (i64, Option<i64>) {
    sqlx::query_as("SELECT count(*), max(id) FROM acts WHERE kind = 'client' AND action = 'grab'")
        .fetch_one(pool)
        .await
        .unwrap()
}

async fn events(pool: &PgPool, kind: &str) -> Vec<(String, Value)> {
    sqlx::query_as("SELECT actor, body FROM events WHERE kind = $1 ORDER BY id")
        .bind(kind)
        .fetch_all(pool)
        .await
        .unwrap()
}

/// The release a grab sent.
async fn release_of(pool: &PgPool, act: i64) -> String {
    sqlx::query_scalar("SELECT release FROM native_grabs WHERE act_id = $1")
        .bind(act)
        .fetch_one(pool)
        .await
        .unwrap()
}

/// One read of the downloads pass: the client's listing, and the failures it recorded.
async fn read(fx: &Fx, client: &str) -> usize {
    let c = fx.st.engines.download_client(client).expect("the client");
    let listing = c.listing().await.expect("the client answers");
    failed::observe(&fx.t.pool, &fx.st.journal, client, &listing.downloads, None)
        .await
        .unwrap()
}

/// Five minutes and more since the first read that listed a download as Failed.
async fn later(pool: &PgPool) {
    sqlx::query(
        "UPDATE native_grabs SET failed_seen_at = failed_seen_at - interval '6 minutes'
         WHERE failed_seen_at IS NOT NULL",
    )
    .execute(pool)
    .await
    .unwrap();
}

/// A client's listing stored as the downloads pass stores it, so Activity lists its downloads.
async fn store(fx: &Fx, client: &str, listing: Vec<ClientDownload>) {
    let ids: Vec<String> = listing.iter().map(|d| d.download_id.clone()).collect();
    let mut claims = Claims {
        complete: true,
        ..Claims::default()
    };
    claims.grabbed = GrabClaim::of(
        grabs_store::claimed(&fx.t.pool, client, &ids)
            .await
            .unwrap(),
    );
    reconcile(&fx.t.pool, &fx.st.journal, client, listing, &claims)
        .await
        .unwrap();
    let mut conn = fx.t.pool.acquire().await.unwrap();
    grabs_store::listed(&mut conn, client, &ids).await.unwrap();
}

/// The failed releases of a title, as the owner reads them.
async fn failures(fx: &Fx, title: &str) -> Vec<Value> {
    let answer = get_ok(&fx.app, &format!("/api/v1/titles/{title}/failed-releases")).await;
    answer["failures"].as_array().cloned().unwrap_or_default()
}

/// Clients format the instant with the workspace clock.
fn reason(client: &str, failure: &Value) -> String {
    let at = failure["failedAt"].as_str().expect("when it failed");
    chrono::DateTime::parse_from_rfc3339(at).expect("a timestamp with an offset");
    format!("Failed in {client}")
}

/// The automatic search of `movie-603` with only `WEB_DL` found: its grab sent, confirmed by a
/// read of qBittorrent as `HASH_1`.
async fn grabbed(fx: &Fx) -> i64 {
    found(fx, vec![offer("rel-1", WEB_DL, Some(603), None)]).await;
    let running = acts_runtime(&fx.st);
    let (status, answer) = press(fx, "movie-603", films()).await;
    running.stop().await;
    assert_eq!(status, StatusCode::OK, "{answer}");
    let act = only(&answer)["grab"]["act"].as_i64().expect("a grab");
    confirm(fx, act, HASH_1).await;
    act
}

/// The newest grab's torrent, `hash`, failed in qBittorrent and recorded by two reads five
/// minutes apart: the failure.
async fn fails(fx: &Fx, hash: &str) -> Value {
    lists(fx, &[torrent(hash, "error")]);
    assert_eq!(read(fx, "qbittorrent").await, 0);
    later(&fx.t.pool).await;
    assert_eq!(read(fx, "qbittorrent").await, 1);
    let act = grabs(&fx.t.pool).await.1;
    failures(fx, "movie-603")
        .await
        .into_iter()
        .find(|f| f["act"].as_i64() == act)
        .expect("the newest grab's failure")
}

/// A failure retains its movie scope even if its library record becomes inconsistent.
#[tokio::test]
async fn a_failed_movie_cannot_retry_in_a_non_movie_library() {
    let Some(fx) = setup("failure_library_kind").await else {
        return;
    };
    let pool = &fx.t.pool;
    let original = grabbed(&fx).await;
    let id = fails(&fx, HASH_1).await["id"].as_i64().unwrap();
    let sent = adds(&fx);
    // A personal video library is neither a series library nor a movie library.
    sqlx::query(
        "UPDATE defined_libraries SET revision = revision + 1,
             definition = jsonb_set(definition, '{kind}', to_jsonb('video'::text))
         WHERE id = 'films'",
    )
    .execute(pool)
    .await
    .unwrap();

    let passed = singularr::api::failed_releases::pass(&fx.st).await.unwrap();
    assert_eq!((passed.started, passed.waiting, passed.skipped), (0, 0, 1));
    let row = failed::one(pool, id).await.unwrap().unwrap();
    assert_eq!(
        row.search_reason.as_deref(),
        Some("Not a movie or one episode")
    );
    assert_eq!(
        failed::searches_today(pool, &row.open_key).await.unwrap(),
        0
    );
    assert_eq!(grabs(pool).await, (1, Some(original)));
    assert_eq!(adds(&fx), sent);
    fx.t.drop_db().await;
}

/// A disabled integration must not spend a search. A later pass can use
/// the saved delay, even when it starts with a fresh copy of the state.
#[tokio::test]
async fn an_interrupted_search_waits_then_runs_once() {
    check_interrupted("failure_delay", OriginalJob::Failed).await;
}

#[tokio::test]
async fn a_resumed_job_before_the_first_download_pass_needs_no_retry() {
    check_interrupted("failure_resumed_before_pass", OriginalJob::Resumed).await;
}

#[tokio::test]
async fn a_delayed_search_needs_the_original_job_in_a_fresh_listing() {
    check_interrupted("failure_readded", OriginalJob::Readded).await;
    check_interrupted("failure_missing", OriginalJob::Missing).await;
    check_interrupted("failure_ambiguous", OriginalJob::Ambiguous).await;
    check_interrupted("failure_offline", OriginalJob::Offline).await;
    check_interrupted("failure_new_outage", OriginalJob::Outage).await;
}

#[derive(Clone, Copy)]
enum OriginalJob {
    Failed,
    Resumed,
    Readded,
    Missing,
    Ambiguous,
    Offline,
    Outage,
}

async fn check_interrupted(name: &str, job: OriginalJob) {
    use singularr::api::failed_releases::pass;
    let Some(fx) = setup(name).await else {
        return;
    };
    let pool = &fx.t.pool;
    grabbed(&fx).await;
    let id = fails(&fx, HASH_1).await["id"].as_i64().unwrap();
    let off = super::state_with(
        pool,
        super::Journal::new(),
        &[("SINGULARR_SYNC_ENABLED", "false")],
    );
    let held = pass(&off).await.unwrap();
    let row = &failures(&fx, "movie-603").await[0];
    assert_eq!(row["search"], "due", "{row}");
    assert!(
        row["searchReason"]
            .as_str()
            .unwrap()
            .contains("sync is off")
    );
    assert_eq!((held.started, held.waiting, held.skipped), (0, 1, 0));
    assert!(failed::due(pool, 10).await.unwrap().is_empty());
    assert_eq!(pass(&fx.st).await.unwrap().started, 0);
    let state = failed::one(pool, id).await.unwrap().unwrap();
    assert_eq!(
        failed::searches_today(pool, &state.open_key).await.unwrap(),
        0
    );
    found(
        &fx,
        vec![offer(
            "rel-2",
            "Fixture.Film.1999.1080p.WEB-DL.x265-ABC",
            Some(603),
            None,
        )],
    )
    .await;
    eligible_now(pool, id, 1).await;
    // The failure loop starts before the first scheduled download refresh.
    match job {
        OriginalJob::Failed => {}
        OriginalJob::Resumed => lists(&fx, &[torrent(HASH_1, "downloading")]),
        OriginalJob::Readded => {
            let mut replaced = torrent(HASH_1, "error");
            replaced["added_on"] = json!(1770000000);
            lists(&fx, &[replaced]);
        }
        OriginalJob::Missing => lists(&fx, &[]),
        OriginalJob::Ambiguous => lists(
            &fx,
            &[torrent(HASH_1, "error"), torrent(HASH_1, "downloading")],
        ),
        OriginalJob::Outage => {
            add_other_downloads(pool, state.act_id).await;
            // This is the first time the second job has an added time.
            let mut second = torrent(HASH_2, "error");
            second["added_on"] = json!(1770000000);
            lists(&fx, &[torrent(HASH_1, "error"), second]);
        }
        OriginalJob::Offline => {
            fx.recorded
                .fail(Method::Get, "/api/v2/torrents/info", "connection refused")
        }
    }
    if !matches!(job, OriginalJob::Failed) {
        let before = grabs(pool).await;
        let result = pass(&fx.st).await.unwrap();
        assert_eq!(result.started, 0);
        assert_eq!(grabs(pool).await, before);
        if matches!(job, OriginalJob::Outage) {
            let bound: bool = sqlx::query_scalar(
                "SELECT EXISTS (SELECT FROM native_grabs WHERE download_id=$1 AND download_added_at IS NOT NULL)",
            )
            .bind(HASH_2)
            .fetch_one(pool)
            .await
            .unwrap();
            assert!(!bound, "only the scheduled refresh can bind the timestamp");
        }
        assert_eq!(
            failed::searches_today(pool, &state.open_key).await.unwrap(),
            0
        );
        if matches!(job, OriginalJob::Resumed) {
            assert_eq!(result.skipped, 1);
            let skipped = failed::one(pool, id).await.unwrap().unwrap();
            assert_eq!(skipped.search_reason.as_deref(), Some("Download resumed"));
        } else {
            assert_eq!(result.waiting, 1);
            eligible_now(pool, id, 2).await;
        }
        fx.t.drop_db().await;
        return;
    }
    assert_eq!(pass(&fx.st).await.unwrap().started, 1);
    assert_eq!(pass(&fx.st).await.unwrap().started, 0);
    assert_eq!(grabs(pool).await.0, 2);
    let row = &failures(&fx, "movie-603").await[0];
    assert_eq!(row["search"], "started");
    assert!(row["searchReason"].is_null());
    assert_eq!(
        failed::searches_today(pool, &state.open_key).await.unwrap(),
        1
    );
    fx.t.drop_db().await;
}

async fn eligible_now(pool: &PgPool, id: i64, attempt: i32) {
    let seconds = if attempt == 1 { 60 } else { 300 };
    let due: bool = sqlx::query_scalar(
        "SELECT interruptions=$2 AND retry_at BETWEEN now()+($3::integer-30)*interval '1 second'
              AND now()+$3*interval '1 second' FROM failed_releases WHERE id=$1",
    )
    .bind(id)
    .bind(attempt)
    .bind(seconds)
    .fetch_one(pool)
    .await
    .unwrap();
    assert!(due, "delay {attempt}");
    sqlx::query("UPDATE failed_releases SET retry_at=now() WHERE id=$1")
        .bind(id)
        .execute(pool)
        .await
        .unwrap();
    assert_eq!(failed::due(pool, 10).await.unwrap()[0].id, id);
}

#[tokio::test]
async fn the_third_interruption_stops_retrying() {
    let Some(fx) = setup("failure_delay_cap").await else {
        return;
    };
    grabbed(&fx).await;
    let id = fails(&fx, HASH_1).await["id"].as_i64().unwrap();
    let off = super::state_with(&fx.t.pool, super::Journal::new(), &[]);
    for attempt in 1..=2 {
        assert_eq!(
            singularr::api::failed_releases::pass(&off)
                .await
                .unwrap()
                .waiting,
            1
        );
        eligible_now(&fx.t.pool, id, attempt).await;
    }
    assert_eq!(
        singularr::api::failed_releases::pass(&off)
            .await
            .unwrap()
            .skipped,
        1
    );
    assert_eq!(
        singularr::api::failed_releases::pass(&fx.st)
            .await
            .unwrap()
            .started,
        0
    );
    let row = &failures(&fx, "movie-603").await[0];
    assert_eq!(row["search"], "skipped");
    assert!(row["searchReason"].as_str().unwrap().contains("3 attempts"));
    assert!(
        row["searchReason"]
            .as_str()
            .unwrap()
            .contains("No download client")
    );
    assert_eq!(grabs(&fx.t.pool).await.0, 1);
    fx.t.drop_db().await;
}

#[tokio::test]
async fn a_deferred_search_can_be_allowed_without_a_later_send() {
    let Some(fx) = setup("failure_delay_allow").await else {
        return;
    };
    grabbed(&fx).await;
    let id = fails(&fx, HASH_1).await["id"].as_i64().unwrap();
    let pool = &fx.t.pool;
    let stale = failed::due(pool, 10).await.unwrap().remove(0);
    assert_eq!(stale.id, id);
    assert_eq!(
        failed::interrupted(pool, id, "Busy").await.unwrap(),
        Some(true)
    );
    assert_eq!(failed::interrupted(pool, id, "Busy").await.unwrap(), None);
    assert!(failed::due_now(pool, stale.id).await.unwrap().is_none());
    let mut tx = pool.begin().await.unwrap();
    assert!(
        !failed::start_retry(&mut tx, stale.id, "qbittorrent")
            .await
            .unwrap()
    );
    tx.rollback().await.unwrap();
    eligible_now(pool, id, 1).await;
    assert!(failed::due_now(pool, stale.id).await.unwrap().is_some());
    let path = format!("/api/v1/titles/movie-603/failed-releases/{id}/allow");
    let (status, _, _) = call(&fx.app, "POST", &path, &OWNER, None).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(failed::interrupted(pool, id, "Busy").await.unwrap(), None);
    let state = failed::one(pool, id).await.unwrap().unwrap();
    let mut tx = pool.begin().await.unwrap();
    assert!(
        !failed::start_retry(&mut tx, stale.id, "qbittorrent")
            .await
            .unwrap()
    );
    tx.rollback().await.unwrap();
    assert!(state.allowed_at.is_some() && state.search_reason.is_none());
    assert_eq!(state.search, "skipped");
    assert_eq!(
        singularr::api::failed_releases::pass(&fx.st)
            .await
            .unwrap()
            .started,
        0
    );
    assert_eq!(grabs(pool).await.0, 1);
    fx.t.drop_db().await;
}

#[tokio::test]
async fn rolling_back_the_delay_does_not_start_a_due_search() {
    check_delay_rollback("failure_delay_down", false).await;
}

#[tokio::test]
async fn rolling_back_the_delay_cancels_a_retry_held_for_an_outage() {
    check_delay_rollback("failure_delay_hold_down", true).await;
}

async fn check_delay_rollback(name: &str, held: bool) {
    use super::native_monitoring_down::applied;
    let Some(fx) = setup(name).await else {
        return;
    };
    grabbed(&fx).await;
    let id = fails(&fx, HASH_1).await["id"].as_i64().unwrap();
    let pool = &fx.t.pool;
    assert_eq!(
        failed::interrupted(pool, id, "Busy").await.unwrap(),
        Some(true)
    );
    if held {
        sqlx::query("UPDATE failed_releases SET client_hold=true, search='waiting' WHERE id=$1")
            .bind(id)
            .execute(pool)
            .await
            .unwrap();
    }
    // This fixture starts on the full application schema. Undo the
    // newer, unrelated fields before exercising the 0102 rollback.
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
    sqlx::raw_sql(include_str!("../../rollback/0104_readable_movie_parts.sql"))
        .execute(pool)
        .await
        .unwrap();
    assert!(!applied(pool, 104).await);
    sqlx::raw_sql(include_str!("../../rollback/0103_approval_edition.sql"))
        .execute(pool)
        .await
        .unwrap();
    assert!(!applied(pool, 103).await);
    sqlx::raw_sql(include_str!("../../rollback/0102_retry_search.sql"))
        .execute(pool)
        .await
        .unwrap();
    assert!(!applied(pool, 102).await);
    // Read by its own columns: those of later migrations are gone.
    let search = async || {
        sqlx::query_scalar::<_, String>("SELECT search FROM failed_releases WHERE id=$1")
            .bind(id)
            .fetch_one(pool)
            .await
            .unwrap()
    };
    assert_eq!(search().await, "skipped");
    super::db::MIGRATOR.run_to(102, pool).await.unwrap();
    assert!(applied(pool, 102).await);
    assert_eq!(search().await, "skipped", "no search is due");
    fx.t.drop_db().await;
}

/// Exercise preflight errors against a disposable database and recorded
/// provider. Neither can have sent a second grab or used the daily allowance.
#[tokio::test]
async fn a_temporary_library_or_provider_error_waits_for_recovery() {
    use singularr::api::failed_releases::pass;
    let Some(fx) = setup("failure_delay_inputs").await else {
        return;
    };
    let pool = &fx.t.pool;
    grabbed(&fx).await;
    let id = fails(&fx, HASH_1).await["id"].as_i64().unwrap();
    sqlx::query("ALTER TABLE defined_libraries RENAME TO offline_libraries")
        .execute(pool)
        .await
        .unwrap();
    let first = pass(&fx.st).await.unwrap();
    sqlx::query("ALTER TABLE offline_libraries RENAME TO defined_libraries")
        .execute(pool)
        .await
        .unwrap();
    assert_eq!(first.waiting, 1);
    assert_eq!(
        failed::one(pool, id)
            .await
            .unwrap()
            .unwrap()
            .search_reason
            .as_deref(),
        Some("Database unavailable. Retry scheduled after 1 minute.")
    );
    eligible_now(pool, id, 1).await;
    sqlx::query("UPDATE titles SET tmdb_id=709 WHERE tmdb_id=603 AND kind='movie'")
        .execute(pool)
        .await
        .unwrap();
    fx.recorded.answer(
        Method::Get,
        "https://api.themoviedb.org/3/movie/603?append_to_response=",
        503,
        "{}",
    );
    let second = pass(&fx.st).await.unwrap();
    let row = failed::one(pool, id).await.unwrap().unwrap();
    assert_eq!(second.waiting, 1, "{row:?}");
    assert_eq!(
        row.search_reason.as_deref(),
        Some("Metadata unavailable. Retry scheduled after 5 minutes.")
    );
    assert_eq!(
        failed::searches_today(pool, &row.open_key).await.unwrap(),
        0
    );
    assert_eq!(grabs(pool).await.0, 1);
    fx.t.drop_db().await;
}

/// One previous failure can cover many GUIDs with the same release name.
/// The list has all of them, and a lower-scoring alternative comes before them.
#[tokio::test]
async fn an_alternative_comes_before_every_refused_copy() {
    let Some(fx) = setup("failed_direct_cut").await else {
        return;
    };
    grabbed(&fx).await;
    fails(&fx, HASH_1).await;
    let mut offers: Vec<_> = (0..50)
        .map(|n| offer(&format!("variant-{n}"), WEB_DL, Some(603), None))
        .collect();
    offers.push(offer(
        "alt",
        "Fixture.Film.1999.1080p.WEB-DL.x264-ALT",
        Some(603),
        None,
    ));
    super::native_auto_search::direct_offers(&fx, offers);
    let list = get_ok(
        &fx.app,
        "/api/v1/titles/movie-603/native-releases?library=films&revision=1&source=direct",
    )
    .await;
    let results = &list["results"];
    assert_eq!(results["sources"][0]["returned"], 51);
    assert_eq!(results["sources"][0]["more"], false);
    let rows = results["offers"].as_array().unwrap();
    assert_eq!(rows.len(), 51);
    assert_eq!(rows[0]["release"], "alt");
    assert_eq!(rows[0]["accepted"], true);
    assert!(
        rows[1..]
            .iter()
            .all(|o| o["reasons"][0]["code"] == "failed_download")
    );
    assert_eq!(list["decision"]["action"], "take");
    let running = acts_runtime(&fx.st);
    let mut ask = films();
    ask["source"] = json!("direct");
    let (status, answer) = press(&fx, "movie-603", ask).await;
    running.stop().await;
    assert_eq!(status, StatusCode::OK, "{answer}");
    let act = only(&answer)["grab"]["act"]
        .as_i64()
        .expect("alternative grab");
    assert_eq!(
        release_of(&fx.t.pool, act).await,
        "Fixture.Film.1999.1080p.WEB-DL.x264-ALT"
    );
    fx.t.drop_db().await;
}

/// qBittorrent lists a grab's torrent as Failed on one read, and again on a read within five
/// minutes: nothing is recorded, and the download still holds the movie.
#[tokio::test]
async fn a_failed_torrent_read_once_records_nothing() {
    let Some(fx) = setup("failed_downloads_one_read").await else {
        return;
    };
    let pool = &fx.t.pool;
    let act = grabbed(&fx).await;
    lists(&fx, &[torrent(HASH_1, "error")]);
    assert_eq!(read(&fx, "qbittorrent").await, 0);
    assert_eq!(read(&fx, "qbittorrent").await, 0);
    assert_eq!(failures(&fx, "movie-603").await, Vec::<Value>::new());
    assert!(events(pool, "download_failed").await.is_empty());
    let (_, answer) = press(&fx, "movie-603", films()).await;
    assert_eq!(
        held(only(&answer)),
        (Some("Failed in qBittorrent"), Some(act)),
        "{answer}"
    );
    fx.t.drop_db().await;
}

async fn quiet_read(fx: &Fx) {
    let writer = fx.st.journal.begin(&fx.t.pool).await.unwrap();
    let recorded = tokio::time::timeout(std::time::Duration::from_secs(3), read(fx, "qbittorrent"))
        .await
        .expect("an unchanged observation should not wait for the journal");
    assert_eq!(recorded, 0);
    writer.commit().await.unwrap();
}

/// Keeping a failed torrent in the client must not serialize every read with writers.
#[tokio::test]
async fn a_recorded_failure_does_not_need_the_journal_again() {
    let Some(fx) = setup("failed_downloads_journal").await else {
        return;
    };
    grabbed(&fx).await;
    fails(&fx, HASH_1).await;
    quiet_read(&fx).await;
    assert_eq!(events(&fx.t.pool, "download_failed").await.len(), 1);
    fx.t.drop_db().await;
}

/// A late timestamp must not transfer an old error to a newly identified job.
#[tokio::test]
async fn a_late_torrent_timestamp_restarts_the_unconfirmed_failure_clock() {
    let Some(fx) = setup("failed_downloads_late_timestamp").await else {
        return;
    };
    let pool = &fx.t.pool;
    grabbed(&fx).await;
    let client = fx.st.engines.download_client("qbittorrent").unwrap();
    for (state, added, expected) in [
        ("error", None, 0),
        ("downloading", Some(1770000000), 0),
        ("error", Some(1770000000), 0),
        ("error", Some(1770000000), 1),
    ] {
        let mut job = torrent(HASH_1, state);
        job["added_on"] = json!(added);
        lists(&fx, &[job]);
        let downloads = client.listing().await.unwrap().downloads;
        assert_eq!(
            failed::observe(pool, &fx.st.journal, "qbittorrent", &downloads, None)
                .await
                .unwrap(),
            expected,
            "failure clock for {state} with added time {added:?}"
        );
        store(&fx, "qbittorrent", downloads).await;
        later(pool).await;
    }
    assert_eq!(failed::due(pool, 10).await.unwrap().len(), 1);
    fx.t.drop_db().await;
}

/// Two reads five minutes apart that list the torrent as Failed record it once, with the grab's
/// release, the client and its word, journaled once by the client's read; a third read records
/// nothing more. A read between them that lists it downloading starts the five minutes again.
#[tokio::test]
async fn two_reads_five_minutes_apart_record_a_failed_torrent_once() {
    let Some(fx) = setup("failed_downloads_two_reads").await else {
        return;
    };
    let pool = &fx.t.pool;
    let act = grabbed(&fx).await;
    lists(&fx, &[torrent(HASH_1, "error")]);
    assert_eq!(read(&fx, "qbittorrent").await, 0);
    lists(&fx, &[torrent(HASH_1, "downloading")]);
    assert_eq!(read(&fx, "qbittorrent").await, 0);
    later(pool).await;
    lists(&fx, &[torrent(HASH_1, "error")]);
    assert_eq!(
        read(&fx, "qbittorrent").await,
        0,
        "the five minutes start again"
    );
    later(pool).await;
    assert_eq!(read(&fx, "qbittorrent").await, 1);
    assert_eq!(read(&fx, "qbittorrent").await, 0);
    later(pool).await;
    assert_eq!(read(&fx, "qbittorrent").await, 0);
    let all = failures(&fx, "movie-603").await;
    assert_eq!(all.len(), 1, "{all:?}");
    let f = &all[0];
    assert_eq!(
        (
            &f["act"],
            &f["release"],
            &f["client"],
            &f["clientName"],
            &f["message"]
        ),
        (
            &json!(act),
            &json!(WEB_DL),
            &json!("qbittorrent"),
            &json!("qBittorrent"),
            &json!("error")
        ),
        "{f}"
    );
    assert_eq!(f["reason"], reason("qBittorrent", f), "{f}");
    assert_eq!(f["allowedAt"], Value::Null, "{f}");
    let journaled = events(pool, "download_failed").await;
    assert_eq!(journaled.len(), 1, "{journaled:?}");
    assert_eq!(journaled[0].0, "sync:qbittorrent");
    assert_eq!(journaled[0].1["release"], WEB_DL);
    let recorded = failed::of_acts(pool, &[act]).await.unwrap();
    assert_eq!(recorded[0].info_hash.as_deref(), Some(HASH_1));
    // Activity: the download reads Failed, with the reason and the client's word.
    let client = fx.st.engines.download_client("qbittorrent").unwrap();
    store(
        &fx,
        "qbittorrent",
        client.listing().await.unwrap().downloads,
    )
    .await;
    let queue = get_ok(&fx.app, "/api/v1/activity/queue").await;
    let id = format!("q-{}", HASH_1.to_lowercase());
    let row = queue["queue"]
        .as_array()
        .unwrap()
        .iter()
        .find(|r| r["id"] == id.as_str())
        .unwrap_or_else(|| panic!("{queue}"));
    assert_eq!(
        (
            &row["stage"],
            &row["attention"]["reason"],
            &row["attention"]["message"]
        ),
        (
            &json!("failed"),
            &json!(reason("qBittorrent", f)),
            &json!("error")
        ),
        "{row}"
    );
    fx.t.drop_db().await;
}

/// The automatic search of `movie-603` with only the usenet release `nzb-1`, named `name`,
/// found: its grab sent to SABnzbd and named by the id SABnzbd gave it, `SAB_JOB`, which the
/// recorded history lists as Failed.
async fn sab_grabbed(fx: &Fx, name: &str) -> i64 {
    found(fx, vec![usenet("nzb-1", name, 603)]).await;
    fx.recorded.answer(
        Method::Get,
        "mode=addurl",
        200,
        &json!({"status": true, "nzo_ids": [SAB_JOB]}).to_string(),
    );
    // The history's jobs finished an hour ago: inside the window the history is read over.
    let finished_at = (chrono::Utc::now().timestamp() - 3600).to_string();
    fx.recorded.answer(
        Method::Get,
        "mode=history",
        200,
        &fixture("sabnzbd/history.json").replace("1795580820", &finished_at),
    );
    let running = acts_runtime(&fx.st);
    let (status, answer) = press(fx, "movie-603", films()).await;
    running.stop().await;
    assert_eq!(status, StatusCode::OK, "{answer}");
    let act = only(&answer)["grab"]["act"].as_i64().expect("a grab");
    deliver_acts(&fx.st).await;
    let download: Option<String> =
        sqlx::query_scalar("SELECT download_id FROM native_grabs WHERE act_id = $1")
            .bind(act)
            .fetch_one(&fx.t.pool)
            .await
            .unwrap();
    assert_eq!(download, Some(SAB_JOB.to_ascii_uppercase()));
    act
}

/// SABnzbd's failed job, a usenet grab named by the id SABnzbd gave it, is recorded the same way:
/// nothing on one read, once on two reads five minutes apart, nothing more on a third.
#[tokio::test]
async fn a_failed_usenet_job_is_recorded_the_same_way() {
    let Some(fx) = setup("failed_downloads_usenet").await else {
        return;
    };
    let pool = &fx.t.pool;
    let name = "Fixture.Film.1999.1080p.WEB-DL.x265-NZB";
    let act = sab_grabbed(&fx, name).await;
    assert_eq!(read(&fx, "sabnzbd").await, 0);
    assert!(failures(&fx, "movie-603").await.is_empty());
    later(pool).await;
    assert_eq!(read(&fx, "sabnzbd").await, 1);
    assert_eq!(read(&fx, "sabnzbd").await, 0);
    let all = failures(&fx, "movie-603").await;
    assert_eq!(all.len(), 1, "{all:?}");
    let f = &all[0];
    assert_eq!(
        (&f["act"], &f["release"], &f["client"], &f["clientName"]),
        (
            &json!(act),
            &json!(name),
            &json!("sabnzbd"),
            &json!("SABnzbd")
        ),
        "{f}"
    );
    assert_eq!(f["reason"], reason("SABnzbd", f), "{f}");
    let recorded = failed::of_acts(pool, &[act]).await.unwrap();
    assert_eq!(recorded[0].info_hash, None);
    assert_eq!(events(pool, "download_failed").await.len(), 1);
    fx.t.drop_db().await;
}

/// A failed usenet job refuses a release by its name among usenet releases only: a torrent of the
/// same name in the collected releases, whose protocol only its kept link names, is not refused,
/// and the failure's search takes it.
#[tokio::test]
async fn a_failed_usenet_job_leaves_a_torrent_of_the_same_name_free() {
    let Some(fx) = setup("failed_downloads_protocol").await else {
        return;
    };
    let pool = &fx.t.pool;
    let name = "Fixture.Film.1999.1080p.WEB-DL.x265-NZB";
    sab_grabbed(&fx, name).await;
    assert_eq!(read(&fx, "sabnzbd").await, 0);
    later(pool).await;
    assert_eq!(read(&fx, "sabnzbd").await, 1);
    let all = failures(&fx, "movie-603").await;
    let why = reason("SABnzbd", &all[0]);
    found(&fx, vec![offer("rel-t", name, Some(603), None)]).await;
    // The interactive list of the collected releases: the job refused, the torrent not.
    let list = get_ok(
        &fx.app,
        "/api/v1/titles/movie-603/native-releases?library=films&revision=1",
    )
    .await;
    let offers = list["results"]["offers"].as_array().unwrap();
    let of = |key: &str| {
        offers
            .iter()
            .find(|o| o["release"] == key)
            .unwrap_or_else(|| panic!("{key}: {list}"))
    };
    let (nzb, tor) = (of("nzb-1"), of("rel-t"));
    assert_eq!(
        (
            &nzb["protocol"],
            &nzb["accepted"],
            &nzb["reasons"][0]["label"]
        ),
        (&json!("usenet"), &json!(false), &json!(why)),
        "{list}"
    );
    assert_eq!(
        (&tor["name"], &tor["protocol"], &tor["accepted"]),
        (&json!(name), &json!("torrent"), &json!(true)),
        "{list}"
    );
    assert!(
        tor["reasons"]
            .as_array()
            .unwrap()
            .iter()
            .all(|r| r["code"] != "failed_download"),
        "{list}"
    );
    // The failure's search takes the torrent.
    let passed = singularr::api::failed_releases::pass(&fx.st).await.unwrap();
    assert_eq!((passed.started, passed.waiting, passed.skipped), (1, 0, 0));
    let act = grabs(pool).await.1.unwrap();
    let taken: (String, String) =
        sqlx::query_as("SELECT release_key, protocol FROM native_grabs WHERE act_id = $1")
            .bind(act)
            .fetch_one(pool)
            .await
            .unwrap();
    assert_eq!(taken, ("rel-t".to_string(), "torrent".to_string()));

    // The worker should preserve the owner's fallback on the next retry.
    let running = acts_runtime(&fx.st);
    super::acts_rest(pool).await;
    // Confirmation drains the queue itself. Keep only one reader active.
    running.stop().await;
    confirm(&fx, act, HASH_1).await;
    fails(&fx, HASH_1).await;
    found(
        &fx,
        vec![usenet(
            "nzb-2",
            "Fixture.Film.1999.1080p.WEB-DL.x265-NEW",
            603,
        )],
    )
    .await;
    let running = acts_runtime(&fx.st);
    let passed = singularr::api::failed_releases::pass(&fx.st).await.unwrap();
    assert_eq!(passed.started, 1);
    super::acts_rest(pool).await;
    running.stop().await;
    let (count, latest) = grabs(pool).await;
    assert_eq!(count, 3);
    assert_eq!(
        release_of(pool, latest.unwrap()).await,
        "Fixture.Film.1999.1080p.WEB-DL.x265-NEW"
    );
    fx.t.drop_db().await;
}

/// The key can send only to qBittorrent. A retry cannot add a job to
/// SABnzbd, even after the replacement fails as well.
#[tokio::test]
async fn key_retries_stay_on_the_original_client() {
    check_key_retry("failed_downloads_key_client", KeyRetry::OtherClient).await;
    check_key_retry("failed_downloads_key_chain", KeyRetry::Replacement).await;
    check_key_retry("failed_downloads_key_revoked", KeyRetry::Revoked).await;
    check_key_retry(
        "failure_revoked_before_retry",
        KeyRetry::RevokedBeforeSearch,
    )
    .await;
}

enum KeyRetry {
    OtherClient,
    Replacement,
    Revoked,
    RevokedBeforeSearch,
}

async fn check_key_retry(db: &str, case: KeyRetry) {
    use singularr::core::model::Need;
    use singularr::core::outbox::{self, Outbox};
    use singularr::engines::access::{PLACE, PLACEMENT};
    let replace_once = !matches!(case, KeyRetry::OtherClient);
    let Some(fx) = setup(db).await else {
        return;
    };
    let pool = &fx.t.pool;
    found(&fx, vec![offer("rel-1", WEB_DL, Some(603), None)]).await;
    let list = get_ok(
        &fx.app,
        "/api/v1/titles/movie-603/native-releases?library=films&revision=1",
    )
    .await;
    let first = &list["results"]["offers"][0];
    let (key, key_id) = granted(
        &fx.st,
        "Torrents",
        vec![Grant::only(Area::Acquire, &[("qbittorrent", &["grab"])])],
    )
    .await;
    let running = acts_runtime(&fx.st);
    let grab = json!({"library":"films", "revision":1, "source":first["connector"],
        "indexer":first["indexer"], "release":first["release"]})
    .to_string();
    let (status, _, answer) = call(
        &fx.app,
        "POST",
        "/api/v1/titles/movie-603/native-grab",
        &[("authorization", key.as_str())],
        Some(&grab),
    )
    .await;
    assert!(status.is_success(), "{status}: {answer}");
    super::acts_rest(pool).await;
    running.stop().await;
    let act = grabs(pool).await.1.unwrap();
    confirm(&fx, act, HASH_1).await;
    let failure = fails(&fx, HASH_1).await;
    if matches!(case, KeyRetry::RevokedBeforeSearch) {
        sqlx::query("UPDATE api_keys SET revoked_at=now() WHERE id=$1")
            .bind(key_id)
            .execute(pool)
            .await
            .unwrap();
        let passed = singularr::api::failed_releases::pass(&fx.st).await.unwrap();
        assert_eq!((passed.started, passed.waiting, passed.skipped), (0, 0, 1));
        assert_eq!(grabs(pool).await.0, 1);
        assert!(failed::due(pool, 10).await.unwrap().is_empty());
        fx.t.drop_db().await;
        return;
    }
    if matches!(case, KeyRetry::Replacement) {
        // A live Usenet client cannot serve this key's torrent retry.
        use singularr::core::outbound::Access;
        let journal = super::Journal::new();
        let other = super::state_with(
            pool,
            journal.clone(),
            &[
                ("SABNZBD_URL", "http://192.0.2.66:8080"),
                ("SABNZBD_API_KEY", "fixture-sab-key"),
            ],
        );
        other
            .engines
            .access
            .set(
                pool,
                &journal,
                "user:owner@example.com",
                "sabnzbd",
                Access::Act,
            )
            .await
            .unwrap();
        assert!(other.engines.access.allows("sabnzbd", "grab"));
        let passed = singularr::api::failed_releases::pass(&other).await.unwrap();
        assert_eq!((passed.started, passed.waiting, passed.skipped), (0, 1, 0));
        let id = failure["id"].as_i64().unwrap();
        let row = failed::one(pool, id).await.unwrap().unwrap();
        assert_eq!(
            row.search_reason.as_deref(),
            Some("Original download client unavailable. Retry scheduled after 1 minute.")
        );
        assert_eq!(
            failed::searches_today(pool, &row.open_key).await.unwrap(),
            0
        );
        assert_eq!(grabs(pool).await.0, 1);
        eligible_now(pool, id, 1).await;
    }
    if replace_once {
        // A different route in the same search does not hide the allowed one.
        found(
            &fx,
            vec![
                usenet("nzb-1", "Fixture.Film.1999.1080p.WEB-DL.x265-NZB", 603),
                offer(
                    "rel-2",
                    "Fixture.Film.1999.1080p.WEB-DL.x265-NEW",
                    Some(603),
                    None,
                ),
            ],
        )
        .await;
        let passed = singularr::api::failed_releases::pass(&fx.st).await.unwrap();
        assert_eq!(passed.started, 1);
        let (count, latest) = grabs(pool).await;
        assert_eq!(count, 2);
        let replacement = latest.unwrap();
        let actor: String = sqlx::query_scalar("SELECT actor FROM acts WHERE id=$1")
            .bind(replacement)
            .fetch_one(pool)
            .await
            .unwrap();
        assert_eq!(actor, format!("key:{key_id}:Torrents"));
        // Placement checks this same actor. The key only has grab.
        assert!(
            Outbox::key_hold(pool, &actor, Need::act(Area::Acquire, PLACEMENT, PLACE))
                .await
                .unwrap()
                .is_some()
        );
        if matches!(case, KeyRetry::Revoked) {
            sqlx::query("UPDATE api_keys SET revoked_at=now() WHERE id=$1")
                .bind(key_id)
                .execute(pool)
                .await
                .unwrap();
            deliver_acts(&fx.st).await;
            let result: (String, Option<String>) =
                sqlx::query_as("SELECT state, error_class FROM acts WHERE id=$1")
                    .bind(replacement)
                    .fetch_one(pool)
                    .await
                    .unwrap();
            assert_eq!(result, ("failed".into(), Some(outbox::GRANT.into())));
            assert_eq!(adds(&fx), 1);
            fx.t.drop_db().await;
            return;
        }
        // Install the replacement listing before draining its send and reads.
        confirm(&fx, replacement, HASH_2).await;
        fails(&fx, HASH_2).await;
    }
    found(
        &fx,
        vec![usenet(
            "nzb-1",
            "Fixture.Film.1999.1080p.WEB-DL.x265-NZB",
            603,
        )],
    )
    .await;
    let passed = singularr::api::failed_releases::pass(&fx.st).await.unwrap();
    assert_eq!(passed.started, 1);
    deliver_acts(&fx.st).await;
    let expected = if replace_once { 2 } else { 1 };
    assert_eq!(
        grabs(pool).await.0,
        expected,
        "retry left the authorized client"
    );
    assert_eq!(adds(&fx), expected as usize);
    assert_eq!(
        events(pool, "search_decided").await.len(),
        expected as usize
    );
    assert!(
        !fx.recorded
            .calls_sent()
            .iter()
            .any(|c| c.url.contains("mode=addurl"))
    );
    fx.t.drop_db().await;
}

/// A client that cannot be read records nothing and keeps the title held: a press says so and
/// sends nothing, the searches again start nothing. Read again, still Failed minutes after the
/// first read, the failure is recorded.
#[tokio::test]
async fn a_client_that_cannot_be_read_keeps_the_title_held() {
    let Some(fx) = setup("failed_downloads_unread").await else {
        return;
    };
    let pool = &fx.t.pool;
    let act = grabbed(&fx).await;
    lists(&fx, &[torrent(HASH_1, "error")]);
    assert_eq!(read(&fx, "qbittorrent").await, 0);
    fx.recorded
        .fail(Method::Get, "/api/v2/torrents/info", "connection refused");
    later(pool).await;
    let client = fx.st.engines.download_client("qbittorrent").unwrap();
    assert!(client.listing().await.is_err());
    let passed = singularr::api::failed_releases::pass(&fx.st).await.unwrap();
    assert_eq!(passed.started, 0);
    assert!(failures(&fx, "movie-603").await.is_empty());
    let (_, answer) = press(&fx, "movie-603", films()).await;
    assert_eq!(
        held(only(&answer)),
        (Some("Couldn't read qBittorrent"), Some(act)),
        "{answer}"
    );
    assert_eq!(adds(&fx), 1);
    lists(&fx, &[torrent(HASH_1, "error")]);
    assert_eq!(read(&fx, "qbittorrent").await, 1);
    assert_eq!(failures(&fx, "movie-603").await.len(), 1);
    fx.t.drop_db().await;
}

/// A non-hash client ID must not discard the other failures in the same listing.
#[tokio::test]
async fn an_unusual_torrent_job_id_keeps_both_failures_in_a_batch() {
    let Some(fx) = setup("failed_downloads_batch").await else {
        return;
    };
    let pool = &fx.t.pool;
    let valid = grabbed(&fx).await;
    let name = "Breaking.Bad.S01E02.1080p.WEB-DL.x265-GRP";
    found(&fx, vec![offer("ep-2", name, None, Some(SHOW_TVDB))]).await;
    let running = acts_runtime(&fx.st);
    let (status, answer) = press(
        &fx,
        "show-1396",
        json!({"library": "series", "revision": 1, "season": 1, "episode": 2}),
    )
    .await;
    running.stop().await;
    assert_eq!(status, StatusCode::OK, "{answer}");
    let unusual = only(&answer)["grab"]["act"].as_i64().expect("a grab");
    confirm(&fx, unusual, "JOB-1").await;
    lists(&fx, &[torrent(HASH_1, "error"), torrent("JOB-1", "error")]);
    assert_eq!(read(&fx, "qbittorrent").await, 0);
    later(pool).await;
    assert_eq!(read(&fx, "qbittorrent").await, 2);
    let recorded = failed::of_acts(pool, &[valid, unusual]).await.unwrap();
    assert_eq!(recorded.len(), 2);
    let known = recorded.iter().find(|f| f.act_id == valid).unwrap();
    assert_eq!(known.info_hash.as_deref(), Some(HASH_1));
    let other = recorded.iter().find(|f| f.act_id == unusual).unwrap();
    assert_eq!(other.download_id, "JOB-1");
    assert_eq!(other.info_hash, None);

    // Two failures on the same client stay visible without starting two more grabs.
    for f in &recorded {
        assert_eq!(f.search, "waiting");
        assert_eq!(
            f.search_reason.as_deref(),
            Some("Search paused after several downloads failed in this client")
        );
        assert_eq!(failed::searches_today(pool, &f.open_key).await.unwrap(), 0);
    }
    let before = adds(&fx);
    let passed = singularr::api::failed_releases::pass(&fx.st).await.unwrap();
    assert_eq!((passed.started, passed.waiting, passed.skipped), (0, 0, 0));
    assert_eq!(adds(&fx), before);
    // Missing jobs, unrelated healthy downloads and the same failing listing do
    // not establish recovery.
    failed::observe(pool, &fx.st.journal, "qbittorrent", &[], None)
        .await
        .unwrap();
    lists(
        &fx,
        &[torrent(HASH_1, "error"), torrent(HASH_2, "downloading")],
    );
    assert_eq!(read(&fx, "qbittorrent").await, 0);
    assert!(failed::due(pool, 10).await.unwrap().is_empty());
    lists(
        &fx,
        &[
            torrent(HASH_1, "error"),
            torrent("JOB-1", "error"),
            torrent(HASH_2, "downloading"),
            torrent(HASH_3, "downloading"),
        ],
    );
    assert_eq!(read(&fx, "qbittorrent").await, 0);
    assert!(failed::due(pool, 10).await.unwrap().is_empty());

    // Another client's due job can still start a search.
    let usenet = sab_grabbed(&fx, "Fixture.Film.1999.1080p.WEB-DL.x265-NZB").await;
    assert_eq!(read(&fx, "sabnzbd").await, 0);
    later(pool).await;
    assert_eq!(read(&fx, "sabnzbd").await, 1);
    let due = failed::due(pool, 10).await.unwrap();
    assert_eq!(due.len(), 1);
    assert_eq!(due[0].act_id, usenet);
    // The winning alternative is a torrent. Its target is still failing,
    // even though this search belongs to the other client.
    found(
        &fx,
        vec![offer(
            "rel-2",
            "Fixture.Film.1999.1080p.WEB-DL.x265-ABC",
            Some(603),
            None,
        )],
    )
    .await;
    let original_grabs = grabs(pool).await;
    let passed = singularr::api::failed_releases::pass(&fx.st).await.unwrap();
    assert_eq!((passed.started, passed.waiting, passed.skipped), (1, 0, 0));
    assert_eq!(
        failed::one(pool, due[0].id).await.unwrap().unwrap().search,
        "started"
    );
    assert_eq!(adds(&fx), before);
    assert_eq!(grabs(pool).await, original_grabs);

    // The same hash added again is a different job. It cannot establish recovery.
    lists(
        &fx,
        &[torrent(HASH_1, "error"), torrent("JOB-1", "downloading")],
    );
    let client = fx.st.engines.download_client("qbittorrent").unwrap();
    let mut listing = client.listing().await.unwrap();
    let other_job = listing
        .downloads
        .iter_mut()
        .find(|d| d.download_id.eq_ignore_ascii_case("JOB-1"))
        .unwrap();
    other_job.added_at = Some(chrono::Utc::now());
    assert_eq!(
        failed::observe(
            pool,
            &fx.st.journal,
            "qbittorrent",
            &listing.downloads,
            None
        )
        .await
        .unwrap(),
        0
    );
    assert!(
        failed::due(pool, 10).await.unwrap().is_empty(),
        "a replaced job freed a held download"
    );
    assert_eq!(
        failed::one(pool, other.id).await.unwrap().unwrap().search,
        "waiting"
    );

    // The downloads pass stores each listing after observation. Storing the new
    // job cannot make it eligible to release the original hold on the next read.
    store(&fx, "qbittorrent", listing.downloads.clone()).await;
    assert_eq!(
        failed::observe(
            pool,
            &fx.st.journal,
            "qbittorrent",
            &listing.downloads,
            None
        )
        .await
        .unwrap(),
        0
    );
    assert!(
        failed::due(pool, 10).await.unwrap().is_empty(),
        "a stored replacement freed a held download on the next pass"
    );

    // Once the episode resumes, only the still-failed movie can be reconsidered.
    lists(
        &fx,
        &[torrent(HASH_1, "error"), torrent("JOB-1", "downloading")],
    );
    assert_eq!(read(&fx, "qbittorrent").await, 0);
    let due = failed::due(pool, 10).await.unwrap();
    assert_eq!(due.len(), 1);
    assert_eq!(due[0].act_id, valid);
    assert!(due[0].search_reason.is_none());
    assert_eq!(
        failed::one(pool, other.id).await.unwrap().unwrap().search,
        "skipped"
    );
    assert!(
        failed::settle_search(pool, due[0].id, "waiting", Some(CAPPED))
            .await
            .unwrap()
    );
    assert_eq!(read(&fx, "qbittorrent").await, 0);
    assert!(failed::due(pool, 10).await.unwrap().is_empty());
    fx.t.drop_db().await;
}

/// A busy scope pushes its original failure off the title history page.
async fn newer_failures(pool: &PgPool) {
    add_newer_failures(pool, 1, 200).await;
    let (rows, more) = failed::of_title(pool, "movie", 603, None).await.unwrap();
    assert_eq!(rows.len(), 200);
    assert!(more);
}

async fn add_newer_failures(pool: &PgPool, start: i32, end: i32) {
    sqlx::query(
        "WITH more AS (
            INSERT INTO acts (integration, action, idempotency_key, request_hash, request,
                              state, actor, kind)
            SELECT 'qbittorrent', 'grab', 'newer-' || n, 'h', '{}', 'confirmed',
                   'user:owner', 'client' FROM generate_series($1::integer, $2::integer) n RETURNING id
         )
         INSERT INTO failed_releases (act_id, open_key, library_id, kind, tmdb_id, title,
                   source, indexer_id, indexer, release_key, download_id, release, protocol,
                   client, client_name, search)
         SELECT m.id, f.open_key, f.library_id, f.kind, f.tmdb_id, f.title,
                f.source, f.indexer_id, f.indexer, 'other-' || m.id, 'job-' || m.id,
                'Another.Release.' || m.id, f.protocol, f.client, f.client_name, 'skipped'
         FROM more m CROSS JOIN (SELECT * FROM failed_releases ORDER BY id LIMIT 1) f",
    )
    .bind(start)
    .bind(end)
    .execute(pool)
    .await
    .unwrap();
}

/// Additional failures between reads do not move the older page.
#[tokio::test]
async fn an_older_failure_is_reachable_after_another_failure_arrives() {
    let Some(fx) = setup("failed_downloads_history_page").await else {
        return;
    };
    let pool = &fx.t.pool;
    grabbed(&fx).await;
    let oldest = fails(&fx, HASH_1).await;
    newer_failures(pool).await;
    let path = "/api/v1/titles/movie-603/failed-releases";
    let first = get_ok(&fx.app, path).await;
    assert_eq!(first["hasMore"], true);
    let page = first["failures"].as_array().unwrap();
    assert_eq!(page.len(), 200);
    let before = page.last().unwrap()["id"].as_i64().unwrap();
    let exact = get_ok(&fx.app, &format!("{path}?before={}", page[0]["id"])).await;
    assert_eq!(exact["failures"].as_array().unwrap().len(), 200);
    assert_eq!(exact["hasMore"], false);
    add_newer_failures(pool, 201, 201).await;
    let last = get_ok(&fx.app, &format!("{path}?before={before}")).await;
    assert_eq!(last["failures"], json!([oldest]));
    assert_eq!(last["hasMore"], false);
    let (status, _, _) = call(&fx.app, "GET", &format!("{path}?before=0"), &OWNER, None).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    fx.t.drop_db().await;
}

/// The owner kept a search open while the accepted URL torrent failed. A new grab has to
/// see the failure even inside the verdict window. The same release in another library is fine.
#[tokio::test]
async fn a_saved_acceptance_obeys_failures_in_its_own_scope_until_allowed_again() {
    let Some(fx) = setup("failed_downloads_saved").await else {
        return;
    };
    let pool = &fx.t.pool;
    grabbed(&fx).await;
    let list = get_ok(
        &fx.app,
        "/api/v1/titles/movie-603/native-releases?library=films&revision=1",
    )
    .await;
    let offer = &list["results"]["offers"][0];
    assert_eq!(offer["accepted"], true, "{list}");
    let grab = |library: &str| {
        json!({"library": library, "revision": 1, "source": offer["connector"],
            "indexer": offer["indexer"], "release": offer["release"], "again": true})
        .to_string()
    };
    let path = "/api/v1/titles/movie-603/native-grab";
    let failure = fails(&fx, HASH_1).await;
    newer_failures(pool).await;
    let seeded = grabs(pool).await.0;
    let before = events(pool, "act_requested").await;
    let (key, _) = granted(
        &fx.st,
        "Torrents",
        vec![Grant::only(Area::Acquire, &[("qbittorrent", &["grab"])])],
    )
    .await;
    for headers in [OWNER, [("authorization", key.as_str())]] {
        let (status, _, answer) = call(&fx.app, "POST", path, &headers, Some(&grab("films"))).await;
        assert_eq!(status, StatusCode::CONFLICT, "{answer}");
        assert_eq!(answer["title"], "Search again", "{answer}");
    }
    assert_eq!(events(pool, "act_requested").await, before);
    assert_eq!((adds(&fx), grabs(pool).await.0), (1, seeded));

    sqlx::query(
        "INSERT INTO defined_libraries (id, creation_key, definition)
         SELECT 'other', 'other', definition FROM defined_libraries WHERE id = 'films'",
    )
    .execute(pool)
    .await
    .unwrap();
    let other = get_ok(
        &fx.app,
        "/api/v1/titles/movie-603/native-releases?library=other&revision=1",
    )
    .await;
    assert_eq!(other["results"]["offers"][0]["accepted"], true, "{other}");
    let running = acts_runtime(&fx.st);
    let (status, _, answer) = call(&fx.app, "POST", path, &OWNER, Some(&grab("other"))).await;
    assert!(
        matches!(status, StatusCode::OK | StatusCode::ACCEPTED),
        "{answer}"
    );
    let id = failure["id"].as_i64().unwrap();
    let allow = format!("/api/v1/titles/movie-603/failed-releases/{id}/allow");
    let (status, _, answer) = call(&fx.app, "POST", &allow, &OWNER, None).await;
    assert_eq!(status, StatusCode::OK, "{answer}");
    let (status, _, answer) = call(&fx.app, "POST", path, &OWNER, Some(&grab("films"))).await;
    running.stop().await;
    assert!(
        matches!(status, StatusCode::OK | StatusCode::ACCEPTED),
        "{answer}"
    );
    assert_eq!((adds(&fx), grabs(pool).await.0), (3, seeded + 2));
    fx.t.drop_db().await;
}

async fn placed_import(pool: &PgPool, act: i64) -> i64 {
    sqlx::query_scalar(
        "INSERT INTO native_imports (grab_act_id, client, download_id, library_id,
             library_revision, kind, tmdb_id, title_id, title, profile, release, protocol, state)
         SELECT act_id, client, download_id, library_id, library_revision, kind, tmdb_id,
             title_id, title, profile, release, protocol, 'placed'
         FROM native_grabs WHERE act_id = $1
         RETURNING id",
    )
    .bind(act)
    .fetch_one(pool)
    .await
    .unwrap()
}

/// A later import takes over the row and its attention. The failure still belongs to history.
#[tokio::test]
async fn activity_follows_the_import_after_a_failed_download_resumes() {
    let Some(fx) = setup("failed_downloads_resume").await else {
        return;
    };
    let pool = &fx.t.pool;
    let act = grabbed(&fx).await;
    let failure = fails(&fx, HASH_1).await;
    let mut finished = torrent(HASH_1, "error");
    finished["progress"] = json!(1.0);
    lists(&fx, std::slice::from_ref(&finished));
    let client = fx.st.engines.download_client("qbittorrent").unwrap();
    store(
        &fx,
        "qbittorrent",
        client.listing().await.unwrap().downloads,
    )
    .await;
    let import = placed_import(pool, act).await;
    // A torrent at 100% can still report an error. Finding it does not mean it resumed.
    sqlx::query(
        "UPDATE native_imports SET state = 'found', wait_class = 'incomplete',
             wait_reason = 'Waiting for the download', updated_at = now() WHERE id = $1",
    )
    .bind(import)
    .execute(pool)
    .await
    .unwrap();
    let queue = get_ok(&fx.app, "/api/v1/activity/queue").await;
    let row = &queue["queue"][0];
    assert_eq!(row["stage"], "failed", "{row}");
    assert_eq!(row["attention"]["message"], "error", "{row}");
    finished["state"] = json!("uploading");
    lists(&fx, &[finished]);
    store(
        &fx,
        "qbittorrent",
        client.listing().await.unwrap().downloads,
    )
    .await;
    // A stale import record from before the failure does not demonstrate recovery.
    sqlx::query("UPDATE native_imports SET updated_at = now() - interval '1 day' WHERE id = $1")
        .bind(import)
        .execute(pool)
        .await
        .unwrap();
    let queue = get_ok(&fx.app, "/api/v1/activity/queue").await;
    let row = &queue["queue"][0];
    assert_eq!(row["stage"], "failed", "{row}");
    assert_eq!(row["attention"]["reason"], reason("qBittorrent", &failure));
    sqlx::query(
        "UPDATE native_imports SET state = 'placed', wait_class = NULL,
             wait_reason = NULL, updated_at = now() WHERE id = $1",
    )
    .bind(import)
    .execute(pool)
    .await
    .unwrap();
    let by_id = format!("/api/v1/activity/queue?ids=q-{}", HASH_1.to_lowercase());
    for stage in ["importing", "seeding"] {
        if stage == "seeding" {
            sqlx::query(
                "UPDATE native_imports SET state = 'imported', closed_at = now() WHERE id = $1",
            )
            .bind(import)
            .execute(pool)
            .await
            .unwrap();
        }
        // Its import over, it is no longer in the queue, and answers by its id.
        let queue = get_ok(&fx.app, "/api/v1/activity/queue").await;
        let listed = queue["queue"].as_array().unwrap().len();
        assert_eq!(listed, usize::from(stage == "importing"), "{queue}");
        let queue = get_ok(&fx.app, &by_id).await;
        let row = &queue["queue"][0];
        assert_eq!(row["id"], format!("q-{}", HASH_1.to_lowercase()), "{queue}");
        assert_eq!(row["stage"], stage, "{row}");
        assert_eq!(row["attention"], Value::Null, "{row}");
        // This listing omitted the original movies category. No recovery controls.
        assert!(row["import"].is_null(), "{row}");
    }
    let delivery = get_ok(&fx.app, "/api/v1/activity/deliveries").await;
    assert_eq!(delivery["items"][0]["conflict"], true);
    assert_eq!(delivery["items"][0]["importId"], import);
    sqlx::query("UPDATE downloads SET category='other'")
        .execute(pool)
        .await
        .unwrap();
    let queue = get_ok(&fx.app, "/api/v1/activity/queue").await;
    assert!(queue["queue"][0]["import"].is_null());
    assert_eq!(queue["queue"][0]["stage"], "failed");
    sqlx::query("UPDATE downloads SET category='movies'")
        .execute(pool)
        .await
        .unwrap();
    let queue = get_ok(&fx.app, &by_id).await;
    assert_eq!(queue["queue"][0]["import"]["id"], import);
    assert_eq!(queue["queue"][0]["stage"], "seeding");
    assert_eq!(failures(&fx, "movie-603").await, vec![failure]);
    fx.t.drop_db().await;
}

/// After a failure the movie is free: a press searches it again, and the release that failed is
/// refused with the failure's reason, by the automatic search and in the interactive list. A key
/// cannot grab it; the owner can, after confirming.
#[tokio::test]
async fn after_a_failure_the_title_is_free_and_its_release_is_refused() {
    let Some(fx) = setup("failed_downloads_refused").await else {
        return;
    };
    let pool = &fx.t.pool;
    grabbed(&fx).await;
    let failure = fails(&fx, HASH_1).await;
    let why = reason("qBittorrent", &failure);
    newer_failures(pool).await;
    let seeded = grabs(pool).await.0;
    // The automatic search: not held, the release refused, nothing sent.
    let (_, answer) = press(&fx, "movie-603", films()).await;
    let one = only(&answer);
    assert_eq!(one["held"], Value::Null, "{answer}");
    assert_eq!(
        (
            &one["decision"]["action"],
            &one["decision"]["reason"]["label"]
        ),
        (&json!("hold"), &json!(why)),
        "{answer}"
    );
    assert_eq!((adds(&fx), grabs(pool).await.0), (1, seeded));
    // The interactive list: Refused, with the reason first.
    let list = get_ok(
        &fx.app,
        "/api/v1/titles/movie-603/native-releases?library=films&revision=1",
    )
    .await;
    let offer = &list["results"]["offers"][0];
    assert_eq!(offer["name"], WEB_DL, "{list}");
    assert_eq!(offer["accepted"], false, "{list}");
    assert_eq!(
        (&offer["reasons"][0]["code"], &offer["reasons"][0]["label"]),
        (&json!("failed_download"), &json!(why)),
        "{list}"
    );
    assert_eq!(list["decision"]["reason"]["label"], why, "{list}");
    let grab = |confirmed: bool| {
        json!({"library": "films", "revision": 1, "source": offer["connector"],
            "indexer": offer["indexer"], "release": offer["release"], "again": true,
            "confirmed": confirmed})
        .to_string()
    };
    let path = "/api/v1/titles/movie-603/native-grab";
    let (key, _) = granted(
        &fx.st,
        "Torrents",
        vec![Grant::only(Area::Acquire, &[("qbittorrent", &["grab"])])],
    )
    .await;
    let as_key = [("authorization", key.as_str())];
    let (status, _, refused) = call(&fx.app, "POST", path, &as_key, Some(&grab(true))).await;
    assert_eq!(status, StatusCode::FORBIDDEN, "{refused}");
    assert_eq!(refused["title"], "Not accepted", "{refused}");
    let (status, _, refused) = call(&fx.app, "POST", path, &OWNER, Some(&grab(false))).await;
    assert_eq!(status, StatusCode::CONFLICT, "{refused}");
    assert_eq!(refused["title"], "Confirmation needed", "{refused}");
    let running = acts_runtime(&fx.st);
    let (status, _, taken) = call(&fx.app, "POST", path, &OWNER, Some(&grab(true))).await;
    running.stop().await;
    assert!(
        status == StatusCode::OK || status == StatusCode::ACCEPTED,
        "{status}: {taken}"
    );
    assert_eq!((adds(&fx), grabs(pool).await.0), (2, seeded + 1));
    fx.t.drop_db().await;
}

/// A recorded failure of a movie with no file starts one automatic search of it, journaled as
/// started by the failed download, which takes the next release. Three such searches of the movie
/// in a day; the fourth failure waits, says why, and a press still searches.
#[tokio::test]
async fn a_failure_searches_its_scope_again_three_times_a_day_at_most() {
    let Some(fx) = setup("failed_downloads_search").await else {
        return;
    };
    let pool = &fx.t.pool;
    found(
        &fx,
        vec![
            offer("rel-1", WEB_DL, Some(603), None),
            offer(
                "rel-2",
                "Fixture.Film.1999.1080p.WEB-DL.x265-ABC",
                Some(603),
                None,
            ),
            offer(
                "rel-3",
                "Fixture.Film.1999.1080p.WEB-DL.x265-DEF",
                Some(603),
                None,
            ),
            offer(
                "rel-4",
                "Fixture.Film.1999.1080p.WEB-DL.x265-XYZ",
                Some(603),
                None,
            ),
        ],
    )
    .await;
    let running = acts_runtime(&fx.st);
    let (_, answer) = press(&fx, "movie-603", films()).await;
    running.stop().await;
    assert!(only(&answer)["grab"]["act"].is_i64(), "{answer}");
    let mut sent = Vec::new();
    for (n, hash) in [HASH_1, HASH_2, HASH_3, HASH_4].into_iter().enumerate() {
        let act = grabs(pool).await.1.unwrap();
        sent.push(release_of(pool, act).await);
        confirm(&fx, act, hash).await;
        let failure = fails(&fx, hash).await;
        let passed = singularr::api::failed_releases::pass(&fx.st).await.unwrap();
        let now = failures(&fx, "movie-603").await;
        let this = now.iter().find(|f| f["id"] == failure["id"]).unwrap();
        if n < 3 {
            assert_eq!((passed.started, passed.waiting), (1, 0), "failure {n}");
            assert_eq!(this["search"], "started", "{this}");
            // The search took another release and sent it.
            assert_eq!(grabs(pool).await.0, n as i64 + 2, "failure {n}");
        } else {
            assert_eq!((passed.started, passed.waiting), (0, 1), "failure {n}");
            assert_eq!(
                (&this["search"], &this["searchReason"]),
                (&json!("waiting"), &json!(CAPPED)),
                "{this}"
            );
            assert_eq!(grabs(pool).await.0, 4);
        }
        // Each failure searches once at most.
        let again = singularr::api::failed_releases::pass(&fx.st).await.unwrap();
        assert_eq!((again.started, again.waiting), (0, 0));
    }
    sent.sort();
    sent.dedup();
    assert_eq!(sent.len(), 4, "each search took another release: {sent:?}");
    // The searches the failures started, each by the failed download.
    let decided = events(pool, "search_decided").await;
    let by_failure: Vec<&(String, Value)> = decided
        .iter()
        .filter(|(_, body)| body["failure"].is_i64())
        .collect();
    assert_eq!(by_failure.len(), 3, "{decided:?}");
    for (_, body) in &by_failure {
        let replay = super::native_decision::history(pool, &body["explanation"], "retry").await;
        assert_eq!(replay["decision"]["action"], body["action"]);
        assert!(
            replay["offers"]
                .as_array()
                .unwrap()
                .iter()
                .any(|o| o["reasons"][0]["code"] == "failed_download")
        );
    }
    assert!(
        by_failure
            .iter()
            .all(|(actor, _)| actor == "user:failed-download"),
        "{decided:?}"
    );
    // A press still searches: every release refused, the decision holds.
    let (_, answer) = press(&fx, "movie-603", films()).await;
    let one = only(&answer);
    assert_eq!(one["held"], Value::Null, "{answer}");
    assert_eq!(one["decision"]["action"], "hold", "{answer}");
    assert_eq!(grabs(pool).await.0, 4);
    fx.t.drop_db().await;
}

/// Allow again: a key without the grab's grant of the failure's client is refused; the owner
/// lifts the refusal, journaled, and the record stays, so no later read records it again.
#[tokio::test]
async fn allow_again_lifts_the_refusal_for_the_owner_and_never_for_a_key_without_the_grant() {
    let Some(fx) = setup("failed_downloads_allow").await else {
        return;
    };
    let pool = &fx.t.pool;
    grabbed(&fx).await;
    let failure = fails(&fx, HASH_1).await;
    let id = failure["id"].as_i64().unwrap();
    let path = format!("/api/v1/titles/movie-603/failed-releases/{id}/allow");
    for grants in [
        vec![Grant::only(Area::Acquire, &[])],
        vec![Grant::only(Area::Acquire, &[("sabnzbd", &["grab"])])],
    ] {
        let (key, _) = granted(&fx.st, "Reader", grants).await;
        let as_key = [("authorization", key.as_str())];
        let (status, _, list) = call(
            &fx.app,
            "GET",
            "/api/v1/titles/movie-603/failed-releases",
            &as_key,
            None,
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{list}");
        assert_eq!(list["failures"].as_array().map(Vec::len), Some(1), "{list}");
        let (status, _, refused) = call(&fx.app, "POST", &path, &as_key, None).await;
        assert_eq!(status, StatusCode::FORBIDDEN, "{refused}");
        assert_eq!(refused["code"], "singularr.forbidden", "{refused}");
    }
    assert!(events(pool, "failed_release_allowed").await.is_empty());
    let (status, _, allowed) = call(&fx.app, "POST", &path, &OWNER, None).await;
    assert_eq!(status, StatusCode::OK, "{allowed}");
    assert_eq!(allowed["allowedBy"], "user:owner@example.com", "{allowed}");
    assert!(allowed["allowedAt"].is_string(), "{allowed}");
    assert_eq!(
        actors_of(pool, "failed_release_allowed").await,
        vec!["user:owner@example.com".to_string()]
    );
    // The list takes the release again.
    let list = get_ok(
        &fx.app,
        "/api/v1/titles/movie-603/native-releases?library=films&revision=1",
    )
    .await;
    let offer = &list["results"]["offers"][0];
    assert_eq!(
        (&offer["name"], &offer["accepted"]),
        (&json!(WEB_DL), &json!(true)),
        "{list}"
    );
    // The record stays, allowed: the download still failed in qBittorrent records nothing more.
    later(pool).await;
    assert_eq!(read(&fx, "qbittorrent").await, 0);
    let all = failures(&fx, "movie-603").await;
    assert_eq!(all.len(), 1);
    assert_eq!(all[0]["allowedAt"], allowed["allowedAt"]);
    // Allowed already: the same answer.
    let (status, _, again) = call(&fx.app, "POST", &path, &OWNER, None).await;
    assert_eq!(
        (status, &again["allowedAt"]),
        (StatusCode::OK, &allowed["allowedAt"])
    );
    assert_eq!(events(pool, "failed_release_allowed").await.len(), 1);
    fx.t.drop_db().await;
}

/// A Connected library is its manager's: a grab of a library switched to Connected, and a
/// manager's own torrent, failed on reads five minutes apart, record nothing and start nothing.
#[tokio::test]
async fn a_connected_library_is_untouched() {
    let Some(fx) = setup("failed_downloads_connected").await else {
        return;
    };
    let pool = &fx.t.pool;
    grabbed(&fx).await;
    sqlx::query(
        "UPDATE defined_libraries
         SET definition = jsonb_set(definition, '{choices,mode}', '\"connected\"'),
             revision = revision + 1
         WHERE id = 'films'",
    )
    .execute(pool)
    .await
    .unwrap();
    lists(&fx, &[torrent(HASH_1, "error"), torrent(HASH_2, "error")]);
    assert_eq!(read(&fx, "qbittorrent").await, 0);
    later(pool).await;
    assert_eq!(read(&fx, "qbittorrent").await, 0);
    let passed = singularr::api::failed_releases::pass(&fx.st).await.unwrap();
    assert_eq!((passed.started, passed.waiting, passed.skipped), (0, 0, 0));
    assert!(failures(&fx, "movie-603").await.is_empty());
    assert!(events(pool, "download_failed").await.is_empty());
    assert_eq!((adds(&fx), grabs(pool).await.0), (1, 1));
    fx.t.drop_db().await;
}

/// A grab whose import placed its download is no failed download. Its torrent read Failed after
/// the import (`error`, or `missingFiles` once its files were cleaned from the download folder) on
/// reads five minutes apart records nothing, refuses nothing and starts no search: the import
/// standing placed, examined again beside the file it placed, and closed imported with its file in
/// the media server.
#[tokio::test]
async fn a_grab_whose_import_is_done_is_never_recorded_as_failed() {
    let Some(fx) = setup("failed_downloads_imported").await else {
        return;
    };
    let pool = &fx.t.pool;
    let act = grabbed(&fx).await;
    let import = placed_import(pool, act).await;
    sqlx::query(
        "INSERT INTO native_import_files (import_id, ordinal, relative, source, kind, state)
         VALUES ($1, 0, 'Fixture.Film.mkv', '/downloads/Fixture.Film/Fixture.Film.mkv', 'video',
                 'placed')",
    )
    .bind(import)
    .execute(pool)
    .await
    .unwrap();
    for (state, file, word) in [
        ("placed", "placed", "error"),
        ("found", "placed", "error"),
        ("imported", "in_server", "missingFiles"),
    ] {
        sqlx::query(
            "UPDATE native_imports
             SET state = $2, closed_at = CASE WHEN $2 = 'imported' THEN now() END
             WHERE id = $1",
        )
        .bind(import)
        .bind(state)
        .execute(pool)
        .await
        .unwrap();
        sqlx::query("UPDATE native_import_files SET state = $2 WHERE import_id = $1")
            .bind(import)
            .bind(file)
            .execute(pool)
            .await
            .unwrap();
        lists(&fx, &[torrent(HASH_1, word)]);
        assert_eq!(read(&fx, "qbittorrent").await, 0, "{state}");
        later(pool).await;
        quiet_read(&fx).await;
    }
    assert!(failures(&fx, "movie-603").await.is_empty());
    assert!(events(pool, "download_failed").await.is_empty());
    let list = get_ok(
        &fx.app,
        "/api/v1/titles/movie-603/native-releases?library=films&revision=1",
    )
    .await;
    let offer = &list["results"]["offers"][0];
    assert_eq!(
        (&offer["name"], &offer["accepted"]),
        (&json!(WEB_DL), &json!(true)),
        "{list}"
    );
    let passed = singularr::api::failed_releases::pass(&fx.st).await.unwrap();
    assert_eq!((passed.started, passed.waiting, passed.skipped), (0, 0, 0));
    assert_eq!((adds(&fx), grabs(pool).await.0), (1, 1));
    fx.t.drop_db().await;
}

/// A failed grab of an episode its library holds: the failure is recorded and its release refused,
/// and its search is skipped as a movie's with a file is, so no other release of the episode is
/// taken. The file came to the library after the grab, by another way.
#[tokio::test]
async fn a_failed_grab_of_an_episode_the_library_holds_starts_no_search() {
    let Some(fx) = setup("failed_downloads_held_episode").await else {
        return;
    };
    let pool = &fx.t.pool;
    // A Native show library over the media server section `s2`, which holds nothing of the show.
    let mut definition = native("show", "Held shows", "shows-hd", "tv");
    definition["plexSource"] = json!({"source": "plex-a", "machine": "m1", "section": "2",
        "kind": "show"});
    sqlx::raw_sql(
        "INSERT INTO engine_state (engine, kind) VALUES ('plex-a', 'plex');
         INSERT INTO libraries (id, name, kind, integration, section_key, machine_id)
           VALUES ('s2', 'Shows', 'show', 'plex-a', '2', 'm1');",
    )
    .execute(pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO defined_libraries (id, creation_key, definition) VALUES ('held', 'held', $1)",
    )
    .bind(definition)
    .execute(pool)
    .await
    .unwrap();
    let name = "Breaking.Bad.S01E02.1080p.WEB-DL.x265-GRP";
    found(&fx, vec![offer("ep-2", name, None, Some(SHOW_TVDB))]).await;
    let running = acts_runtime(&fx.st);
    let (status, answer) = press(
        &fx,
        "show-1396",
        json!({"library": "held", "revision": 1, "season": 1, "episode": 2}),
    )
    .await;
    running.stop().await;
    assert_eq!(status, StatusCode::OK, "{answer}");
    let act = only(&answer)["grab"]["act"].as_i64().expect("a grab");
    confirm(&fx, act, HASH_1).await;
    // The section now holds the show with a file of episode 2.
    sqlx::raw_sql(
        "INSERT INTO title_server (server, rating_key, library_id, title_id)
           SELECT 'plex-a', '1396', 's2', id FROM titles WHERE ext_key = 'show:1396';
         INSERT INTO copies (title_id, library_id, engine, engine_title_id, engine_file_id,
                             season_number, episode_numbers, relative_path, release_name,
                             name_source, size_bytes, parsed, held)
           SELECT id, 's2', 'plex-a', 1, 2, 1, '{2}',
                  'Breaking Bad/Season 01/Breaking.Bad.S01E02.720p.HDTV.x264-GRP.mkv',
                  'Breaking.Bad.S01E02.720p.HDTV.x264-GRP', 'scene', 1073741824, '{}', '{}'
           FROM titles WHERE ext_key = 'show:1396';",
    )
    .execute(pool)
    .await
    .unwrap();
    lists(&fx, &[torrent(HASH_1, "error")]);
    assert_eq!(read(&fx, "qbittorrent").await, 0);
    later(pool).await;
    assert_eq!(read(&fx, "qbittorrent").await, 1);
    let all = failures(&fx, "show-1396").await;
    assert_eq!(all.len(), 1, "{all:?}");
    assert_eq!(
        (&all[0]["release"], &all[0]["season"], &all[0]["episode"]),
        (&json!(name), &json!(1), &json!(2)),
        "{all:?}"
    );
    let why = reason("qBittorrent", &all[0]);
    // Another release of the episode, which the search would take.
    found(
        &fx,
        vec![offer(
            "ep-2b",
            "Breaking.Bad.S01E02.1080p.WEB-DL.x265-ABC",
            None,
            Some(SHOW_TVDB),
        )],
    )
    .await;
    // The release that failed is refused in the episode's list.
    let list = get_ok(
        &fx.app,
        "/api/v1/titles/show-1396/native-releases?library=held&revision=1&season=1&episode=2",
    )
    .await;
    let failed_one = list["results"]["offers"]
        .as_array()
        .unwrap()
        .iter()
        .find(|o| o["release"] == "ep-2")
        .unwrap_or_else(|| panic!("{list}"));
    assert_eq!(
        (&failed_one["accepted"], &failed_one["reasons"][0]["label"]),
        (&json!(false), &json!(why)),
        "{list}"
    );
    // No search: the failure's is skipped with a movie's words, and nothing more is sent.
    let passed = singularr::api::failed_releases::pass(&fx.st).await.unwrap();
    assert_eq!((passed.started, passed.waiting, passed.skipped), (0, 0, 1));
    let now = failures(&fx, "show-1396").await;
    assert_eq!(
        (&now[0]["search"], &now[0]["searchReason"]),
        (&json!("skipped"), &json!("In the library")),
        "{now:?}"
    );
    assert_eq!((adds(&fx), grabs(pool).await.0), (1, 1));
    assert!(
        events(pool, "search_decided")
            .await
            .iter()
            .all(|(_, body)| !body["failure"].is_i64())
    );
    fx.t.drop_db().await;
}

#[tokio::test]
async fn client_hold_rollback_keeps_existing_day_limits() {
    use super::native_monitoring_down::{applied, schema};
    let Some(t) = super::TestDb::bare("client_hold_down").await else {
        return;
    };
    let p = &t.pool;
    super::db::MIGRATOR.run_to(98, p).await.unwrap();
    let before = schema(p).await;
    super::db::MIGRATOR.run_to(99, p).await.unwrap();
    sqlx::query(
        "WITH jobs AS (
             INSERT INTO acts (integration, action, idempotency_key, request_hash, request, state, actor, kind)
             SELECT 'qbittorrent', 'grab', 'test-' || n, 'h', '{}', 'confirmed', 'user:owner', 'client'
             FROM generate_series(1, 2) n RETURNING id, idempotency_key
         )
         INSERT INTO failed_releases (act_id, open_key, library_id, kind, tmdb_id, title,
             source, indexer_id, indexer, release_key, download_id, release, protocol,
             client, client_name, search, search_reason, client_hold)
         SELECT id, 'test', 'films', 'movie', 603, 'Fixture', 'direct', 1, 'Index', 'release',
             idempotency_key, 'Release', 'torrent', 'qbittorrent', 'Client', 'waiting',
             CASE WHEN idempotency_key = 'test-1' THEN 'Client outage' ELSE $1 END,
             idempotency_key = 'test-1' FROM jobs",
    )
    .bind(CAPPED)
    .execute(p)
    .await
    .unwrap();
    let before_destinations = schema(p).await;
    super::db::MIGRATOR.run_to(100, p).await.unwrap();
    let held: Vec<String> = sqlx::query_scalar("SELECT client FROM failed_client_outages")
        .fetch_all(p)
        .await
        .unwrap();
    assert_eq!(held, ["qbittorrent"]);
    sqlx::raw_sql(include_str!("../../rollback/0100_retry_destinations.sql"))
        .execute(p)
        .await
        .unwrap();
    assert!(!applied(p, 100).await);
    assert_eq!(schema(p).await, before_destinations);
    let script = include_str!("../../rollback/0099_failed_client_hold.sql");
    sqlx::raw_sql(script).execute(p).await.unwrap();
    assert!(!applied(p, 99).await);
    assert_eq!(schema(p).await, before);
    super::db::MIGRATOR.run_to(99, p).await.unwrap();
    assert!(applied(p, 99).await);
    let reasons: Vec<String> = sqlx::query_scalar(
        "SELECT search_reason FROM failed_releases WHERE search = 'waiting' AND NOT client_hold ORDER BY download_id",
    )
    .fetch_all(p)
    .await
    .unwrap();
    assert_eq!(reasons, ["Client errors. Search again by hand", CAPPED]);
    t.drop_db().await;
}

async fn add_other_downloads(pool: &PgPool, first: i64) {
    // A second grab naming the same failed download is not a third failed job.
    sqlx::query(
        "WITH more AS (
            INSERT INTO acts (integration, action, idempotency_key, request_hash, request,
                              state, actor, kind, open_key)
            SELECT 'qbittorrent', 'grab', 'volume-' || n, 'h', '{}', 'confirmed',
                   'user:owner', 'client', 'scope-' || n FROM generate_series(2, 5) n
            RETURNING id, idempotency_key
         )
         INSERT INTO native_grabs (act_id, library_id, library_revision, library_name, kind,
             tmdb_id, title, profile, source, indexer_id, indexer, release_key, release,
             protocol, client, mark, download_id, searched_at, verdict)
         SELECT m.id, g.library_id, g.library_revision, g.library_name, g.kind,
             g.tmdb_id + m.id, g.title, g.profile, g.source, g.indexer_id, g.indexer,
             m.idempotency_key, g.release, g.protocol, g.client, g.mark,
             CASE m.idempotency_key WHEN 'volume-2' THEN $2 WHEN 'volume-3' THEN $3
                  WHEN 'volume-4' THEN $4 ELSE $2 END, now(), 'accepted'
         FROM more m CROSS JOIN native_grabs g WHERE g.act_id = $1",
    )
    .bind(first)
    .bind(HASH_2)
    .bind(HASH_3)
    .bind(HASH_4)
    .execute(pool)
    .await
    .unwrap();
}

/// The boundary is per distinct job, including on reads with no new failures.
#[tokio::test]
async fn half_of_the_clients_grabs_is_not_a_majority() {
    let Some(fx) = setup("failed_downloads_half").await else {
        return;
    };
    let pool = &fx.t.pool;
    let first = grabbed(&fx).await;
    add_other_downloads(pool, first).await;
    let second = |state: &str| {
        let mut job = torrent(HASH_2, state);
        job["added_on"] = json!(1770000000);
        job
    };
    let jobs = [
        torrent(HASH_1, "error"),
        second("error"),
        torrent(HASH_3, "downloading"),
        torrent(HASH_4, "downloading"),
    ];
    // The second job is on its first listing as the first becomes due.
    // Both failures count even before the listing is saved.
    lists(&fx, &jobs[..1]);
    assert_eq!(read(&fx, "qbittorrent").await, 0);
    later(pool).await;
    lists(&fx, &jobs[..2]);
    assert_eq!(read(&fx, "qbittorrent").await, 1);
    assert!(
        failed::due(pool, 10).await.unwrap().is_empty(),
        "the first listing did not count toward the outage"
    );
    lists(&fx, &jobs);
    later(pool).await;
    assert_eq!(read(&fx, "qbittorrent").await, 2);
    assert_eq!(failed::due(pool, 10).await.unwrap().len(), 3);
    let batch = failed::due(pool, 10).await.unwrap();
    // A previously due job can be absent when the outage begins.
    lists(&fx, &[second("error"), torrent(HASH_3, "error")]);
    assert_eq!(read(&fx, "qbittorrent").await, 0);
    assert!(failed::due(pool, 10).await.unwrap().is_empty());
    // A pass already holding this batch must fail the last check even
    // when its chosen destination is another client.
    let mut tx = pool.begin().await.unwrap();
    for old in &batch {
        assert!(
            !failed::start_retry(&mut tx, old.id, "sabnzbd")
                .await
                .unwrap()
        );
    }
    tx.rollback().await.unwrap();
    // The worker that read the recovery has since lost its lease.
    struct Lost;
    #[async_trait::async_trait]
    impl singularr::core::journal::Fence for Lost {
        async fn check(&self, _: &mut sqlx::PgConnection) -> Result<(), sqlx::Error> {
            Err(sqlx::Error::Protocol("lease lost".into()))
        }
    }
    lists(&fx, &jobs);
    let listing = fx
        .st
        .engines
        .download_client("qbittorrent")
        .unwrap()
        .listing()
        .await
        .unwrap();
    let stale = fx.st.journal.fenced(std::sync::Arc::new(Lost));
    assert!(
        matches!(failed::observe(pool,&stale,"qbittorrent",&listing.downloads, None).await,
        Err(sqlx::Error::Protocol(why)) if why=="lease lost"),
        "a stale worker saved a recovery"
    );
    assert!(failed::due(pool, 10).await.unwrap().is_empty());
    let outage: bool = sqlx::query_scalar(
        "SELECT EXISTS(SELECT FROM failed_client_outages WHERE client='qbittorrent')",
    )
    .fetch_one(pool)
    .await
    .unwrap();
    assert!(outage);
    lists(&fx, &jobs[..3]);
    assert_eq!(read(&fx, "qbittorrent").await, 0);
    assert!(failed::due(pool, 10).await.unwrap().is_empty());
    lists(&fx, &jobs);
    assert_eq!(read(&fx, "qbittorrent").await, 0);
    assert_eq!(failed::due(pool, 10).await.unwrap().len(), 3);
    let mut tx = pool.begin().await.unwrap();
    assert!(
        failed::start_retry(&mut tx, batch[0].id, "qbittorrent")
            .await
            .unwrap()
    );
    assert!(
        !failed::start_retry(&mut tx, batch[0].id, "qbittorrent")
            .await
            .unwrap()
    );
    tx.rollback().await.unwrap();
    assert_eq!(failed::due(pool, 10).await.unwrap().len(), 3);
    // Recovery must not bring a scheduled retry forward. Allow again
    // cancels its delay even when the client is still down.
    let cancel = batch[0].id;
    let delayed = batch[1].id;
    for id in [cancel, delayed] {
        assert_eq!(
            failed::interrupted(pool, id, "Busy").await.unwrap(),
            Some(true)
        );
    }
    lists(&fx, &jobs[..2]);
    assert_eq!(read(&fx, "qbittorrent").await, 0);
    assert!(failed::due(pool, 10).await.unwrap().is_empty());
    let allowed = failed::allow(pool, &fx.st.journal, cancel, "user:owner")
        .await
        .unwrap()
        .unwrap();
    assert_eq!(allowed.search, "skipped");
    assert!(allowed.search_reason.is_none());
    lists(&fx, &jobs);
    assert_eq!(read(&fx, "qbittorrent").await, 0);
    let due = failed::due(pool, 10).await.unwrap();
    assert_eq!(due.len(), 1);
    assert_eq!(due[0].id, batch[2].id);
    let waiting = failed::one(pool, delayed).await.unwrap().unwrap();
    assert_eq!(
        waiting.search_reason.as_deref(),
        Some("Client recovered. Waiting for the scheduled retry.")
    );
    let cleared: bool = sqlx::query_scalar(
        "SELECT NOT client_hold AND retry_at IS NULL FROM failed_releases WHERE id=$1",
    )
    .bind(cancel)
    .fetch_one(pool)
    .await
    .unwrap();
    assert!(cleared);
    // These downloads resumed after leaving the hold but before the next pass.
    lists(
        &fx,
        &[torrent(HASH_1, "downloading"), second("downloading")],
    );
    assert_eq!(read(&fx, "qbittorrent").await, 0);
    assert!(failed::due(pool, 10).await.unwrap().is_empty());
    fx.t.drop_db().await;
}

#[tokio::test]
async fn a_failed_grab_of_an_episode_recovers_only_the_failed_slot_once() {
    for (manual, changed) in [(false, false), (false, true), (true, false), (true, true)] {
        let Some(fx) = setup("recover_episode").await else {
            return;
        };
        let pool = &fx.t.pool;
        found(
            &fx,
            vec![offer(
                "late-2",
                "Breaking.Bad.S01E02.1080p.WEB-DL.x265-GRP",
                None,
                Some(SHOW_TVDB),
            )],
        )
        .await;
        let running = acts_runtime(&fx.st);
        let act = if manual {
            let list=get_ok(&fx.app,"/api/v1/titles/show-1396/native-releases?library=series&revision=1&season=1&episode=2").await;
            let first = &list["results"]["offers"][0];
            let body = json!({"library":"series","revision":1,"season":1,"episode":2,
                "source":first["connector"],"indexer":first["indexer"],"release":first["release"]});
            let (status, _, answer) = call(
                &fx.app,
                "POST",
                "/api/v1/titles/show-1396/native-grab",
                &OWNER,
                Some(&body.to_string()),
            )
            .await;
            assert!(status.is_success(), "{answer} {list}");
            super::acts_rest(pool).await;
            grabs(pool).await.1.unwrap()
        } else {
            let (status, answer) = press(
                &fx,
                "show-1396",
                json!({"library":"series","revision":1,"season":1,"episode":2}),
            )
            .await;
            assert_eq!(status, StatusCode::OK, "{answer}");
            only(&answer)["grab"]["act"].as_i64().unwrap()
        };
        running.stop().await;
        let pin: Option<i64> =
            sqlx::query_scalar("SELECT episode_tmdb_id FROM native_grabs WHERE act_id=$1")
                .bind(act)
                .fetch_one(pool)
                .await
                .unwrap();
        assert_eq!(pin, Some(60102));
        confirm(&fx, act, HASH_1).await;
        lists(&fx, &[torrent(HASH_1, "error")]);
        assert_eq!(read(&fx, "qbittorrent").await, 0);
        later(pool).await;
        assert_eq!(read(&fx, "qbittorrent").await, 1);
        found(
            &fx,
            vec![
                offer(
                    "adjacent",
                    "Breaking.Bad.S01E01.1080p.BluRay.x265-KEEP",
                    None,
                    Some(SHOW_TVDB),
                ),
                offer(
                    "late-2b",
                    "Breaking.Bad.S01E02.1080p.WEB-DL.x265-ABC",
                    None,
                    Some(SHOW_TVDB),
                ),
            ],
        )
        .await;
        if changed {
            let updated=sqlx::query("UPDATE metadata_cache SET body=jsonb_set(body,'{episodes,1,id}','60199') WHERE key LIKE '/tv/1396/season/1%'").execute(pool).await.unwrap();
            assert_eq!(updated.rows_affected(), 1);
        }
        let result = singularr::api::failed_releases::pass(&fx.st).await.unwrap();
        if changed {
            assert_eq!(result.skipped, 1);
            assert_eq!(grabs(pool).await.0, 1);
            assert_eq!(adds(&fx), 1);
            fx.t.drop_db().await;
            continue;
        }
        assert_eq!(result.started, 1);
        assert_eq!(
            singularr::api::failed_releases::pass(&fx.st)
                .await
                .unwrap()
                .started,
            0
        );
        let (total, last) = grabs(pool).await;
        assert_eq!(total, 2);
        assert_eq!(
            release_of(pool, last.unwrap()).await,
            "Breaking.Bad.S01E02.1080p.WEB-DL.x265-ABC"
        );
        let decisions = events(pool, "search_decided").await;
        assert_eq!(decisions.len(), if manual { 1 } else { 2 });
        for (_, decision) in decisions {
            assert_eq!(decision["season"], 1);
            assert_eq!(decision["episodes"], json!([2]));
        }
        fx.t.drop_db().await;
    }
}

#[tokio::test]
async fn a_failed_grab_of_an_episode_cannot_be_prepared_after_an_identity_swap() {
    let Some(fx) = setup("manual_ordinal_swap").await else {
        return;
    };
    found(
        &fx,
        vec![offer(
            "late-2",
            "Breaking.Bad.S01E02.1080p.WEB-DL.x265-GRP",
            None,
            Some(SHOW_TVDB),
        )],
    )
    .await;
    let list = get_ok(
        &fx.app,
        "/api/v1/titles/show-1396/native-releases?library=series&revision=1&season=1&episode=2",
    )
    .await;
    let first = &list["results"]["offers"][0];
    let body = json!({"library":"series","revision":1,"season":1,"episode":2,
        "source":first["connector"],"indexer":first["indexer"],"release":first["release"]});
    let changed = sqlx::query(
        "UPDATE metadata_cache SET fetched_at=now(),
        body=jsonb_set(jsonb_set(body,'{episodes,0,id}','60102'),'{episodes,1,id}','60101')
        WHERE key LIKE '/tv/1396/season/1%'",
    )
    .execute(&fx.t.pool)
    .await
    .unwrap();
    assert_eq!(changed.rows_affected(), 1);
    let (status, _, answer) = call(
        &fx.app,
        "POST",
        "/api/v1/titles/show-1396/native-grab",
        &OWNER,
        Some(&body.to_string()),
    )
    .await;
    assert_eq!(status, StatusCode::CONFLICT, "{answer}");
    assert_eq!(answer["title"], "Episode changed", "{answer}");
    assert_eq!((grabs(&fx.t.pool).await.0, adds(&fx)), (0, 0));
    fx.t.drop_db().await;
}
