//! Download cleanup (#671): a grab's torrent without progress is given up on, and a stuck, failed
//! or finished one is taken out of qBittorrent, by the owner's settings and permission. The
//! fixture is the automatic search's: a fake qBittorrent answers from the recorded transport. A
//! read of the downloads pass is the client's listing given to the three steps the pass gives it.
//! Nothing here reaches a real service.

use super::native_auto_search::{Fx, HASH_1, WEB_DL, confirm, found, offer, setup};
use super::{Method, StatusCode, acts_runtime, call, deliver_acts, get_ok};
use serde_json::{Value, json};
use singularr::acquire::{cleanup, failed};
use sqlx::PgPool;
use std::time::Duration;

const OWNER: [(&str, &str); 1] = [("x-auth-request-email", "owner@example.com")];
const CLIENT: &str = "qbittorrent";
const ADDED: i64 = 1_770_000_000;
const DAY: i64 = 86_400;

/// A torrent of the grab as qBittorrent lists it, `percent` of its 1000 bytes there.
fn torrent(state: &str, percent: i64) -> Value {
    json!({"hash": HASH_1.to_lowercase(), "state": state, "name": "Fixture.Film",
        "tags": "singularr", "category": "movies", "added_on": ADDED, "size": 1000,
        "completed": percent * 10, "progress": percent as f64 / 100.0, "dlspeed": 0})
}

fn with(mut torrent: Value, key: &str, value: Value) -> Value {
    torrent[key] = value;
    torrent
}

fn lists(fx: &Fx, torrents: &[Value]) {
    fx.recorded.answer(
        Method::Get,
        "/api/v2/torrents/info",
        200,
        &json!(torrents).to_string(),
    );
}

fn network(fx: &Fx, status: &str) {
    fx.recorded.answer(
        Method::Get,
        "/api/v2/transfer/info",
        200,
        &json!({"connection_status": status}).to_string(),
    );
}

/// The removals qBittorrent was sent.
fn removals(fx: &Fx) -> usize {
    fx.recorded
        .calls_sent()
        .iter()
        .filter(|c| c.method == Method::Post && c.url.ends_with("/api/v2/torrents/delete"))
        .count()
}

async fn patch(fx: &Fx, path: &str, body: Value) {
    let (status, _, answer) = call(&fx.app, "PATCH", path, &OWNER, Some(&body.to_string())).await;
    assert_eq!(status, StatusCode::OK, "{path}: {answer}");
}

/// The owner's settings of the group Download cleanup.
async fn settings(fx: &Fx, values: Value) {
    let values: serde_json::Map<String, Value> = values
        .as_object()
        .unwrap()
        .iter()
        .map(|(key, value)| (format!("integrations.downloads.{key}"), value.clone()))
        .collect();
    patch(fx, "/api/v1/settings", json!({"values": values})).await;
}

async fn permit(fx: &Fx) {
    let body = json!({"actions": {"remove-download": "act"}});
    patch(fx, "/api/v1/integrations/qbittorrent", body).await;
}

/// The automatic search's grab of `movie-603`, confirmed, its torrent known by when it was added.
async fn grabbed(fx: &Fx) -> i64 {
    found(fx, vec![offer("rel-1", WEB_DL, Some(603), None)]).await;
    let running = acts_runtime(&fx.st);
    let body = json!({"library": "films", "revision": 1}).to_string();
    let path = "/api/v1/titles/movie-603/native-search";
    let (status, _, answer) = call(&fx.app, "POST", path, &OWNER, Some(&body)).await;
    assert_eq!(status, StatusCode::ACCEPTED, "{answer}");
    let path = format!("{path}/{}", answer["run"]);
    let mut act = None;
    for _ in 0..1200 {
        let view = get_ok(&fx.app, &path).await;
        if view["state"] != "running" {
            act = view["searches"][0]["grab"]["act"].as_i64();
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    running.stop().await;
    let act = act.expect("a grab");
    confirm(fx, act, HASH_1).await;
    lists(fx, &[torrent("stalledDL", 25)]);
    network(fx, "connected");
    sqlx::query(
        "UPDATE native_grabs SET download_added_at = to_timestamp($2), category = 'movies'
         WHERE act_id = $1",
    )
    .bind(act)
    .bind(ADDED as f64)
    .execute(&fx.t.pool)
    .await
    .unwrap();
    act
}

/// One read of the downloads pass: the failures it recorded and the removals it asked for.
async fn read(fx: &Fx) -> (usize, usize) {
    let (pool, journal, engines) = (&fx.t.pool, &fx.st.journal, &fx.st.engines);
    let client = engines.download_client(CLIENT).unwrap();
    let downloads = client.listing().await.unwrap().downloads;
    let rules = cleanup::Rules::of(&fx.st.settings);
    cleanup::count_idle(pool, client, &downloads).await.unwrap();
    let failures = failed::observe(pool, journal, CLIENT, &downloads, rules.stuck_hours)
        .await
        .unwrap();
    let refused = failed::refused(pool, journal, CLIENT).await.unwrap();
    let outbox = fx.st.outbox();
    let asked = cleanup::pass(pool, journal, &outbox, engines, client, &downloads, &rules)
        .await
        .unwrap();
    (failures + refused, asked)
}

/// `seconds` pass since the last read, and with them the wait before a failure is recorded.
async fn passes(pool: &PgPool, seconds: i32) {
    sqlx::query(
        "UPDATE native_grabs SET idle_seen_at = idle_seen_at - make_interval(secs => $1),
             failed_seen_at = failed_seen_at - make_interval(secs => $1)",
    )
    .bind(f64::from(seconds))
    .execute(pool)
    .await
    .unwrap();
}

async fn idle(pool: &PgPool) -> i32 {
    sqlx::query_scalar("SELECT max(idle_seconds) FROM native_grabs")
        .fetch_one(pool)
        .await
        .unwrap()
}

async fn idles_for(pool: &PgPool, seconds: i32) {
    sqlx::query("UPDATE native_grabs SET idle_seconds = $1")
        .bind(seconds)
        .execute(pool)
        .await
        .unwrap();
}

/// The search a failure starts ended.
async fn searched(pool: &PgPool) {
    sqlx::query("UPDATE failed_releases SET search = 'started', searched_at = now()")
        .execute(pool)
        .await
        .unwrap();
}

async fn import(pool: &PgPool, act: i64, state: &str) {
    sqlx::query(
        "INSERT INTO native_imports (grab_act_id, client, download_id, library_id,
             library_revision, kind, tmdb_id, title_id, title, profile, release, protocol, state)
         SELECT act_id, client, download_id, library_id, library_revision, kind, tmdb_id,
             title_id, title, profile, release, protocol, $2
         FROM native_grabs WHERE act_id = $1",
    )
    .bind(act)
    .bind(state)
    .execute(pool)
    .await
    .unwrap();
}

/// The import of the grab closed as refused, with why.
async fn refuses(pool: &PgPool, act: i64, why: &str) {
    sqlx::query("DELETE FROM native_imports WHERE grab_act_id = $1")
        .bind(act)
        .execute(pool)
        .await
        .unwrap();
    import(pool, act, "found").await;
    sqlx::query(
        "UPDATE native_imports SET state = 'refused', closed_at = now(), closed_why = $2
         WHERE grab_act_id = $1",
    )
    .bind(act)
    .bind(why)
    .execute(pool)
    .await
    .unwrap();
}

/// The newest removal: its state, its error, and why the grab says its download left.
async fn removal(pool: &PgPool) -> (String, Option<String>, Option<String>) {
    sqlx::query_as(
        "SELECT a.state, a.error, (SELECT max(removed_why) FROM native_grabs)
         FROM acts a WHERE a.action = 'remove-download' ORDER BY a.id DESC LIMIT 1",
    )
    .fetch_one(pool)
    .await
    .unwrap()
}

/// Only time its client tries counts, two minutes at most between reads, and progress starts it
/// again. Paused, queued and disconnected time does not count.
#[tokio::test]
async fn idle_time_counts_only_while_the_client_tries() {
    let Some(fx) = setup("download_cleanup_idle").await else {
        return;
    };
    let pool = &fx.t.pool;
    grabbed(&fx).await;
    read(&fx).await;
    assert_eq!(
        idle(pool).await,
        0,
        "the first read only notes the progress"
    );
    passes(pool, 60).await;
    read(&fx).await;
    let one = idle(pool).await;
    assert!((60..=62).contains(&one), "{one}");
    // A client away for a day.
    passes(pool, 86_400).await;
    read(&fx).await;
    let after = idle(pool).await;
    assert_eq!(after - one, 120, "one read adds two minutes at most");
    for job in [
        torrent("pausedDL", 25),
        torrent("queuedDL", 25),
        torrent("checkingDL", 25),
    ] {
        lists(&fx, &[job]);
        passes(pool, 90).await;
        read(&fx).await;
    }
    assert_eq!(idle(pool).await, after);
    lists(&fx, &[torrent("stalledDL", 25)]);
    network(&fx, "disconnected");
    read(&fx).await;
    assert_eq!(
        idle(pool).await,
        after,
        "no network is not the torrent's fault"
    );
    network(&fx, "firewalled");
    passes(pool, 30).await;
    // A few bytes are no progress, half a percent is.
    lists(
        &fx,
        &[with(torrent("downloading", 25), "completed", json!(254))],
    );
    read(&fx).await;
    assert!(idle(pool).await > after);
    lists(
        &fx,
        &[with(torrent("downloading", 25), "completed", json!(255))],
    );
    read(&fx).await;
    assert_eq!(idle(pool).await, 0);
    fx.t.drop_db().await;
}

/// Past the set hours a torrent counts as failed: its release is refused, the title is searched
/// again, and then it is removed with its files.
#[tokio::test]
async fn a_stuck_download_is_given_up_on_searched_again_and_removed() {
    let Some(fx) = setup("download_cleanup_stuck").await else {
        return;
    };
    let pool = &fx.t.pool;
    let act = grabbed(&fx).await;
    fx.recorded
        .answer(Method::Post, "/api/v2/torrents/delete", 200, "");
    read(&fx).await;
    idles_for(pool, 13 * 3600).await;
    // Off by default.
    passes(pool, 400).await;
    assert_eq!(read(&fx).await, (0, 0));
    settings(&fx, json!({"giveUp": true, "giveUpHours": 14})).await;
    assert_eq!(read(&fx).await, (0, 0));
    settings(&fx, json!({"giveUpHours": 12})).await;
    assert_eq!(read(&fx).await, (0, 0), "seen once");
    passes(pool, 400).await;
    assert_eq!(read(&fx).await, (1, 0));
    let view = get_ok(&fx.app, "/api/v1/titles/movie-603/failed-releases").await;
    let failure = &view["failures"][0];
    assert_eq!(
        (
            &failure["act"],
            &failure["stuck"],
            &failure["reason"],
            &failure["message"]
        ),
        (
            &json!(act),
            &json!(true),
            &json!("No progress in qBittorrent"),
            &json!("No progress for 12 hours")
        )
    );
    // Its search comes first, and removing needs the permission.
    permit(&fx).await;
    assert_eq!(read(&fx).await, (0, 0));
    searched(pool).await;
    assert_eq!(read(&fx).await, (0, 1));
    assert_eq!(read(&fx).await, (0, 0), "asked once");
    assert_eq!(removals(&fx), 0);
    let running = acts_runtime(&fx.st);
    for _ in 0..100 {
        if removals(&fx) > 0 {
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    lists(&fx, &[]);
    for _ in 0..200 {
        if removal(pool).await.0 == "confirmed" {
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    running.stop().await;
    assert_eq!(
        removal(pool).await,
        ("confirmed".into(), None, Some("stuck".into()))
    );
    let sent = fx.recorded.calls_sent();
    let sent: Vec<_> = sent
        .iter()
        .filter(|c| c.url.ends_with("/api/v2/torrents/delete"))
        .collect();
    assert_eq!(sent.len(), 1);
    let body = format!("{:?}", sent[0].body);
    let hash = format!("{:?}", HASH_1.to_lowercase().as_bytes());
    assert!(
        body.contains(&hash) && body.contains("deleteFiles"),
        "{body}"
    );
    fx.t.drop_db().await;
}

/// A torrent that gains again before it goes out stays: the last look at the client sees it.
#[tokio::test]
async fn a_download_that_went_on_is_not_removed() {
    let Some(fx) = setup("download_cleanup_went_on").await else {
        return;
    };
    let pool = &fx.t.pool;
    let act = grabbed(&fx).await;
    settings(&fx, json!({"removeFailed": true})).await;
    permit(&fx).await;
    lists(&fx, &[torrent("error", 25)]);
    assert_eq!(read(&fx).await, (0, 0));
    passes(pool, 400).await;
    assert_eq!(read(&fx).await, (1, 0));
    searched(pool).await;
    // The client is in trouble: what it calls failed says nothing about the download.
    sqlx::query(
        "UPDATE failed_releases SET client_hold = true, search = 'waiting', searched_at = NULL",
    )
    .execute(pool)
    .await
    .unwrap();
    let client = fx.st.engines.download_client(CLIENT).unwrap();
    let downloads = client.listing().await.unwrap().downloads;
    let rules = cleanup::Rules::of(&fx.st.settings);
    let (journal, outbox, engines) = (&fx.st.journal, fx.st.outbox(), &fx.st.engines);
    let held = cleanup::pass(pool, journal, &outbox, engines, client, &downloads, &rules);
    assert_eq!(held.await.unwrap(), 0);
    sqlx::query(
        "UPDATE failed_releases SET client_hold = false, search = 'started', searched_at = now()",
    )
    .execute(pool)
    .await
    .unwrap();
    assert_eq!(read(&fx).await, (0, 1));
    lists(&fx, &[torrent("downloading", 40)]);
    deliver_acts(&fx.st).await;
    let (state, error, why) = removal(pool).await;
    assert_eq!(
        (state.as_str(), error.as_deref(), why),
        ("failed", Some("The download went on"), None)
    );
    // Added again since: another download with the same hash.
    sqlx::query("DELETE FROM acts WHERE action = 'remove-download'")
        .execute(pool)
        .await
        .unwrap();
    lists(
        &fx,
        &[with(torrent("error", 25), "added_on", json!(ADDED + 60))],
    );
    assert_eq!(read(&fx).await, (0, 0));
    // Moved to another category by a person.
    lists(
        &fx,
        &[with(torrent("error", 25), "category", json!("keep"))],
    );
    assert_eq!(read(&fx).await, (0, 0));
    assert_eq!(removals(&fx), 0);
    assert!(act > 0);
    fx.t.drop_db().await;
}

/// A finished torrent goes once the library has its files and it seeded for the set days, to the
/// set ratio, or its client stopped it. A pack goes once each grab it serves is done.
#[tokio::test]
async fn a_finished_download_goes_once_imported_and_seeded() {
    let Some(fx) = setup("download_cleanup_finished").await else {
        return;
    };
    let pool = &fx.t.pool;
    let act = grabbed(&fx).await;
    settings(&fx, json!({"removeFinished": true, "seedDays": 3})).await;
    let seeding = |seconds: i64, ratio: f64| {
        let job = with(torrent("stalledUP", 100), "seeding_time", json!(seconds));
        with(job, "ratio", json!(ratio))
    };
    lists(&fx, &[seeding(3 * DAY, 0.2)]);
    assert_eq!(
        read(&fx).await,
        (0, 0),
        "without the permission nothing is asked"
    );
    permit(&fx).await;
    assert_eq!(
        read(&fx).await,
        (0, 0),
        "its files are not in the library yet"
    );
    import(pool, act, "placed").await;
    assert_eq!(
        read(&fx).await,
        (0, 0),
        "placed, not seen by the media server yet"
    );
    sqlx::query("UPDATE native_imports SET state = 'imported', closed_at = now()")
        .execute(pool)
        .await
        .unwrap();
    lists(&fx, &[seeding(3 * DAY - 1, 9.0)]);
    assert_eq!(
        read(&fx).await,
        (0, 0),
        "still seeding, and no ratio is set"
    );
    // A second grab of the same download that is not done.
    sqlx::query(
        "WITH more AS (
            INSERT INTO acts (integration, action, idempotency_key, request_hash, request, state,
                              actor, kind, open_key)
            VALUES ('qbittorrent', 'grab', 'second', 'h', '{}', 'confirmed', 'user:owner',
                    'client', 'second') RETURNING id)
         INSERT INTO native_grabs (act_id, library_id, library_revision, library_name, kind,
             tmdb_id, title, profile, source, indexer_id, indexer, release_key, release, protocol,
             client, category, mark, download_id, download_added_at, searched_at, verdict)
         SELECT m.id, g.library_id, g.library_revision, g.library_name, g.kind, 604, 'Second Film',
             g.profile, g.source, g.indexer_id, g.indexer, 'second', g.release, g.protocol,
             g.client, g.category, 'second-mark', g.download_id, g.download_added_at, now(),
             'accepted'
         FROM more m CROSS JOIN native_grabs g WHERE g.act_id = $1",
    )
    .bind(act)
    .execute(pool)
    .await
    .unwrap();
    settings(&fx, json!({"seedRatio": 9})).await;
    assert_eq!(read(&fx).await, (0, 0), "another grab still needs it");
    sqlx::query("DELETE FROM native_grabs WHERE release_key = 'second'")
        .execute(pool)
        .await
        .unwrap();
    assert_eq!(read(&fx).await, (0, 1));
    fx.recorded
        .answer(Method::Post, "/api/v2/torrents/delete", 200, "");
    let request: Value =
        sqlx::query_scalar("SELECT request FROM acts WHERE action = 'remove-download'")
            .fetch_one(pool)
            .await
            .unwrap();
    assert_eq!(
        (&request["why"], &request["title"]),
        (&json!("finished"), &json!("Fixture Film"))
    );
    // Its files are gone from the client by the time it goes out: nothing is sent.
    lists(&fx, &[]);
    deliver_acts(&fx.st).await;
    assert_eq!(removals(&fx), 0);
    assert_eq!(
        removal(pool).await,
        ("confirmed".into(), None, Some("finished".into()))
    );
    fx.t.drop_db().await;
}

/// A download the library only links to stays, however long it seeded: without it the library has
/// nothing. The last look before the removal goes out sees a link made since.
#[tokio::test]
async fn a_download_the_library_links_to_stays() {
    let Some(fx) = setup("download_cleanup_linked").await else {
        return;
    };
    let pool = &fx.t.pool;
    let act = grabbed(&fx).await;
    settings(&fx, json!({"removeFinished": true, "seedDays": 3})).await;
    permit(&fx).await;
    import(pool, act, "placed").await;
    sqlx::query("UPDATE native_imports SET state = 'imported', closed_at = now()")
        .execute(pool)
        .await
        .unwrap();
    let job = with(torrent("stalledUP", 100), "seeding_time", json!(3 * DAY));
    lists(
        &fx,
        &[with(job, "content_path", json!("/downloads/Fixture.Film"))],
    );
    let links = |to: &'static str| async move {
        sqlx::query(
            "INSERT INTO library_files (library_id, folder, path, size_bytes, modified_at, link)
             VALUES ('films', '/movies/Films/Fixture Film (1999)',
                     '/movies/Films/Fixture Film (1999)/Fixture Film (1999).mkv', 1000, now(), $1)
             ON CONFLICT (library_id, path) DO UPDATE SET link = $1",
        )
        .bind(to)
        .execute(pool)
        .await
        .unwrap();
    };
    links("/downloads/Fixture.Film/Fixture.Film.mkv").await;
    assert_eq!(read(&fx).await, (0, 0), "the library links to it");
    // A link to another download of a like name holds nothing of this one.
    links("/downloads/Fixture.Film.2/Fixture.Film.mkv").await;
    assert_eq!(read(&fx).await, (0, 1));
    links("/downloads/Fixture.Film/Fixture.Film.mkv").await;
    deliver_acts(&fx.st).await;
    assert_eq!(removals(&fx), 0);
    let (_, error, _) = removal(pool).await;
    assert_eq!(error.as_deref(), Some("The library links to it"));
    fx.t.drop_db().await;
}

/// A download its import refused for what it holds counts as failed, healthy as its client calls
/// it: its release is refused, the title is free, and another release is taken for it.
#[tokio::test]
async fn a_download_refused_for_what_it_holds_is_a_failed_release() {
    let Some(fx) = setup("download_cleanup_refused").await else {
        return;
    };
    let pool = &fx.t.pool;
    let act = grabbed(&fx).await;
    lists(&fx, &[torrent("stalledUP", 100)]);
    // The library's own decision against the file is no fault of the download.
    refuses(pool, act, "Not an upgrade").await;
    assert_eq!(read(&fx).await, (0, 0));
    // Beside a file it placed nothing is recorded either.
    refuses(pool, act, "Executable in download").await;
    sqlx::query(
        "INSERT INTO native_import_files (import_id, ordinal, relative, source, kind, state)
         SELECT id, 0, 'Fixture.Film.mkv', '/downloads/Fixture.Film.mkv', 'video', 'placed'
         FROM native_imports",
    )
    .execute(pool)
    .await
    .unwrap();
    assert_eq!(read(&fx).await, (0, 0));
    sqlx::query("DELETE FROM native_import_files")
        .execute(pool)
        .await
        .unwrap();
    // One closed long before Singularr recorded refusals starts no search.
    sqlx::query("UPDATE native_imports SET closed_at = now() - interval '3 days'")
        .execute(pool)
        .await
        .unwrap();
    assert_eq!(read(&fx).await, (0, 0));
    refuses(pool, act, "Container not accepted: avi").await;
    sqlx::query("UPDATE native_imports SET closed_why = 'Executable in download'")
        .execute(pool)
        .await
        .unwrap();
    assert_eq!(read(&fx).await, (1, 0));
    assert_eq!(read(&fx).await, (0, 0), "recorded once");
    let view = get_ok(&fx.app, "/api/v1/titles/movie-603/failed-releases").await;
    let failure = &view["failures"][0];
    assert_eq!(
        (
            &failure["act"],
            &failure["refused"],
            &failure["stuck"],
            &failure["reason"],
            &failure["search"]
        ),
        (
            &json!(act),
            &json!(true),
            &json!(false),
            &json!("Executable in download"),
            &json!("due")
        ),
        "a client that calls it healthy does not settle it: {failure}"
    );
    // The search again takes the other release, though the client still lists the first.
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
        ],
    )
    .await;
    let passed = singularr::api::failed_releases::pass(&fx.st).await.unwrap();
    assert_eq!((passed.started, passed.waiting, passed.skipped), (1, 0, 0));
    let releases: Vec<String> =
        sqlx::query_scalar("SELECT release FROM native_grabs ORDER BY act_id")
            .fetch_all(pool)
            .await
            .unwrap();
    assert_eq!(
        releases,
        [WEB_DL, "Fixture.Film.1999.1080p.WEB-DL.x265-ABC"]
    );
    fx.t.drop_db().await;
}

/// Refused downloads say nothing about their client: its searches are not held for them.
#[tokio::test]
async fn refused_downloads_are_no_trouble_of_the_client() {
    let Some(fx) = setup("download_cleanup_refused_client").await else {
        return;
    };
    let pool = &fx.t.pool;
    let act = grabbed(&fx).await;
    lists(&fx, &[torrent("stalledUP", 100)]);
    // Held while the client is in trouble, for whatever reason its download failed.
    sqlx::query("INSERT INTO failed_client_outages (client) VALUES ('qbittorrent')")
        .execute(pool)
        .await
        .unwrap();
    refuses(pool, act, "Unreadable video").await;
    let recorded = failed::refused(pool, &fx.st.journal, CLIENT).await.unwrap();
    assert_eq!(recorded, 1);
    let state = || async {
        sqlx::query_as::<_, (String, bool)>("SELECT search, client_hold FROM failed_releases")
            .fetch_one(pool)
            .await
            .unwrap()
    };
    assert_eq!(state().await, ("waiting".to_string(), true));
    // A read that lists the download healthy ends the trouble, and the search is due.
    assert_eq!(read(&fx).await, (0, 0));
    assert_eq!(state().await, ("due".to_string(), false));
    // It stays due though the download left the client since.
    lists(
        &fx,
        &[with(
            torrent("stalledUP", 100),
            "hash",
            json!("ab".repeat(20)),
        )],
    );
    assert_eq!(read(&fx).await, (0, 0));
    assert_eq!(state().await, ("due".to_string(), false));
    fx.t.drop_db().await;
}

/// A fake goes with the failed ones, a disc or an archive once it seeded; nothing goes once its
/// import was opened again.
#[tokio::test]
async fn a_refused_download_is_removed_by_the_switch_of_the_failed_ones() {
    let Some(fx) = setup("download_cleanup_refused_removed").await else {
        return;
    };
    let pool = &fx.t.pool;
    let act = grabbed(&fx).await;
    let seeding = |seconds: i64| with(torrent("stalledUP", 100), "seeding_time", json!(seconds));
    lists(&fx, &[seeding(60)]);
    refuses(pool, act, "Executable in download").await;
    permit(&fx).await;
    assert_eq!(read(&fx).await, (1, 0));
    searched(pool).await;
    assert_eq!(read(&fx).await, (0, 0), "off by default");
    settings(&fx, json!({"removeFailed": true, "seedDays": 3})).await;
    // A disc image or an archive may be the film: it seeds first.
    for form in [
        "Disc image",
        "Archive in download",
        "Container not accepted: avi",
    ] {
        sqlx::query("UPDATE failed_releases SET message = $1")
            .bind(form)
            .execute(pool)
            .await
            .unwrap();
        assert_eq!(read(&fx).await, (0, 0), "{form}");
    }
    sqlx::query("UPDATE failed_releases SET message = 'Executable in download'")
        .execute(pool)
        .await
        .unwrap();
    // Opened again by hand before the read, and between the read and the removal.
    sqlx::query("UPDATE native_imports SET state = 'found', closed_at = NULL")
        .execute(pool)
        .await
        .unwrap();
    assert_eq!(read(&fx).await, (0, 0));
    sqlx::query("UPDATE native_imports SET state = 'refused', closed_at = now()")
        .execute(pool)
        .await
        .unwrap();
    assert_eq!(read(&fx).await, (0, 1));
    sqlx::query("UPDATE native_imports SET state = 'found', closed_at = NULL")
        .execute(pool)
        .await
        .unwrap();
    deliver_acts(&fx.st).await;
    let (state, error, why) = removal(pool).await;
    assert_eq!(
        (state.as_str(), error.as_deref(), why),
        ("failed", Some("Its import was opened again"), None)
    );
    assert_eq!(removals(&fx), 0);
    // Refused again, a disc that seeded for its days.
    sqlx::query("DELETE FROM acts WHERE action = 'remove-download'")
        .execute(pool)
        .await
        .unwrap();
    sqlx::query("UPDATE native_imports SET state = 'refused', closed_at = now()")
        .execute(pool)
        .await
        .unwrap();
    sqlx::query("UPDATE failed_releases SET message = 'Disc image'")
        .execute(pool)
        .await
        .unwrap();
    lists(&fx, &[seeding(3 * DAY)]);
    assert_eq!(read(&fx).await, (0, 1));
    // It left the client by the time the removal goes out: nothing is sent.
    lists(&fx, &[]);
    deliver_acts(&fx.st).await;
    assert_eq!(removals(&fx), 0);
    assert_eq!(
        removal(pool).await,
        ("confirmed".into(), None, Some("refused".into()))
    );
    fx.t.drop_db().await;
}
