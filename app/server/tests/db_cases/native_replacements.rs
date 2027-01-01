//! A library that replaces files by itself (#649): within its day's limit, never while it asks,
//! the originals kept for the owner's number of days, and each one brought back on request. The
//! placement worker runs as its own process on the test's folders.
use super::native_files::names;
use super::native_import::{
    FILM, Fx, Grab, OWNER, SHOW, deps_of, download, feature_download, film, grab, imports,
    kinds_after, library, only, settle, told, video,
};
use super::native_place::{
    act_state, allow_replacement, entries, episode_name, grow, look_now, rewrite, show_grab,
    upgrade_request, with_worker,
};
use super::{Area, Grant, StatusCode, call, granted, routes};
use serde_json::{Value, json};
use singularr::import;
use singularr_platform::placement::Placement;
use std::path::PathBuf;

const SCHEDULES: &str = "/api/v1/acquire/schedules";

pub(super) async fn read(fx: &Fx, path: &str) -> Value {
    let (status, _, answer) = call(&routes::router(fx.st.clone()), "GET", path, OWNER, None).await;
    assert_eq!(status, StatusCode::OK, "{answer}");
    answer
}

/// A library's schedule as the owner reads it.
async fn schedule(fx: &Fx, library: &str) -> Value {
    let all = read(fx, SCHEDULES).await;
    let rows = all["libraries"].as_array().unwrap();
    rows.iter()
        .find(|l| l["library"] == library)
        .unwrap_or_else(|| panic!("{all}"))
        .clone()
}

/// Save a library's settings with these changed, its searches off.
pub(super) async fn rule(fx: &Fx, library: &str, change: Value) {
    let now = schedule(fx, library).await;
    let mut body = json!({"revision": now["revision"], "mode": "off", "liveSource": "none",
        "dailyLimit": 50, "repeatHours": 72});
    body.as_object_mut()
        .unwrap()
        .extend(change.as_object().unwrap().clone());
    let (status, _, saved) = call(
        &routes::router(fx.st.clone()),
        "PUT",
        &format!("{SCHEDULES}/{library}"),
        OWNER,
        Some(&body.to_string()),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{saved}");
}

/// The acts on a library's files: id, action, state, actor.
async fn acts(fx: &Fx) -> Vec<(i64, String, String, String)> {
    sqlx::query_as(
        "SELECT id,action,state,actor FROM acts WHERE integration='placement' ORDER BY id",
    )
    .fetch_all(fx.pool())
    .await
    .unwrap()
}

/// What the outbox's jobs do: every pending act sent and every sent one read once.
async fn deliver(fx: &Fx) {
    let open = |acts: Vec<(i64, String, String, String)>, states: &'static [&'static str]| {
        acts.into_iter()
            .filter(move |a| states.contains(&a.2.as_str()))
            .map(|a| a.0)
    };
    for id in open(acts(fx).await, &["pending"]) {
        fx.deps.outbox.send(id).await.unwrap();
    }
    for id in open(acts(fx).await, &["sent", "unknown"]) {
        let (_, sends) = act_state(fx, id).await;
        fx.deps.outbox.confirm(id, sends, 1).await.unwrap();
    }
}

/// Everything there is to do now, from the pass over a file to its place in the library.
pub(super) async fn finish(fx: &Fx) {
    for _ in 0..2 {
        look_now(fx).await;
        settle(&fx.deps).await;
        deliver(fx).await;
    }
    look_now(fx).await;
    settle(&fx.deps).await;
}

/// The movie library's original of the fixture film.
fn old_film(fx: &Fx) -> PathBuf {
    fx.movies
        .join("Films/Fixture Film (1999) {tmdb-4242}/Fixture Film (1999) [WEBDL-720p]-OLD.mkv")
}

/// A better file of the film waiting beside its original, with the original's bytes.
pub(super) async fn held_film(fx: &Fx, hash: &str) -> Vec<u8> {
    let original = old_film(fx);
    video(&original);
    let bytes = grow(&original, 320);
    feature_download(fx, "films", hash).await;
    settle(&fx.deps).await;
    assert_eq!(waits(fx).await, ["Upgrade held"]);
    bytes
}

/// Why each open import waits.
async fn waits(fx: &Fx) -> Vec<String> {
    sqlx::query_scalar(
        "SELECT wait_reason FROM native_imports WHERE closed_at IS NULL AND state='decided' ORDER BY id",
    )
    .fetch_all(fx.pool())
    .await
    .unwrap()
}

/// Why each import was not replaced by itself.
async fn problems(fx: &Fx) -> Vec<String> {
    sqlx::query_scalar(
        "SELECT replace_problem FROM native_imports WHERE replace_problem IS NOT NULL ORDER BY id",
    )
    .fetch_all(fx.pool())
    .await
    .unwrap()
}

/// The recorded placement of the one replacement, and the file kept for it.
async fn kept(fx: &Fx) -> (i64, Placement, PathBuf) {
    let (act, placement): (i64, Value) =
        sqlx::query_as("SELECT act_id,placement FROM native_replacements")
            .fetch_one(fx.pool())
            .await
            .unwrap();
    let placement: Placement = serde_json::from_value(placement).unwrap();
    let original = fx
        .movies
        .join(".singularr-recovery")
        .join(placement.id.to_string())
        .join("original");
    (act, placement, original)
}

/// Move what the days are counted from into the past.
pub(super) async fn days_pass(fx: &Fx, days: i32) {
    for sql in [
        "UPDATE native_replacements SET replaced_at=replaced_at-make_interval(days=>$1),
            undone_at=undone_at-make_interval(days=>$1),tried_at=NULL",
        "UPDATE native_file_changes SET done_at=done_at-make_interval(days=>$1),tried_at=NULL",
        "UPDATE native_search_schedules SET keep_since=keep_since-make_interval(days=>$1)",
    ] {
        sqlx::query(sql)
            .bind(days)
            .execute(fx.pool())
            .await
            .unwrap();
    }
}

/// Better files of three episodes wait while the library asks. Set to replace by itself, two of
/// them go within its limit, whatever passes run at once or start again, and the third a day later.
#[tokio::test]
async fn a_library_asks_until_it_may_replace_and_then_keeps_to_its_day() {
    let Some((fx, _top, _worker)) = with_worker("replace_day").await else {
        return;
    };
    allow_replacement(&fx, true).await;
    library(&fx, "series", "show", "Series", true).await;
    let season = fx
        .shows
        .join("Series/Fixture Show (2001) {tvdb-74343}/Season 01");
    let hashes = ["DAY1", "DAY2", "DAY3"];
    for (n, hash) in (1..=3).zip(hashes) {
        let old = season.join(format!(
            "Fixture Show (2001) - S01E0{n} - Episode {n} [WEBDL-720p]-OLD.mkv"
        ));
        video(&old);
        grow(&old, 200 + n as usize);
        let content = format!("{hash}/{SHOW}");
        video(&fx.downloads.join(&content).join(episode_name(n)));
        let g = Grab {
            episodes: vec![n as i32],
            ..show_grab(hash)
        };
        grab(&fx, &g, "confirmed", true).await;
        download(&fx, hash, &fx.content(&content), 1.0).await;
    }
    settle(&fx.deps).await;
    assert_eq!(waits(&fx).await, ["Upgrade held"; 3]);
    let before = entries(&season);
    finish(&fx).await;
    assert!(acts(&fx).await.is_empty(), "it asks");
    assert_eq!(entries(&season), before);
    assert_eq!(schedule(&fx, "series").await["counts"]["held"], 3);

    rule(
        &fx,
        "series",
        json!({"replaceMode": "auto", "replaceLimit": 2}),
    )
    .await;
    // Two passes at once, then a process that started again.
    let again = deps_of(&fx.st);
    let (a, b) = tokio::join!(import::pass(&fx.deps), import::pass(&again));
    a.unwrap();
    b.unwrap();
    settle(&deps_of(&fx.st)).await;
    let queued = acts(&fx).await;
    assert_eq!(queued.len(), 2, "{queued:?}");
    assert!(
        queued
            .iter()
            .all(|a| a.1 == "replace-import" && a.3 == "user:automatic-replacement"),
        "{queued:?}"
    );
    assert_eq!(problems(&fx).await, ["Daily limit reached"]);
    finish(&fx).await;
    let done = acts(&fx).await;
    assert_eq!(done.len(), 2, "{done:?}");
    assert!(done.iter().all(|a| a.2 == "confirmed"), "{done:?}");
    let row = schedule(&fx, "series").await;
    assert_eq!(
        (
            &row["counts"]["replaced"],
            &row["counts"]["kept"],
            &row["counts"]["held"]
        ),
        (&json!(2), &json!(2), &json!(1)),
        "{row}"
    );
    let ids = imports(fx.pool()).await;
    let waiting = read(&fx, &format!("/api/v1/imports/{}", ids[2])).await;
    assert_eq!(waiting["notReplaced"], "Daily limit reached", "{waiting}");

    // A day later there is room again.
    sqlx::query(
        "UPDATE acts SET created_at=created_at-interval '25 hours' WHERE action='replace-import'",
    )
    .execute(fx.pool())
    .await
    .unwrap();
    sqlx::query(
        "UPDATE native_imports SET replace_next_at=now() WHERE replace_next_at IS NOT NULL",
    )
    .execute(fx.pool())
    .await
    .unwrap();
    finish(&fx).await;
    assert_eq!(acts(&fx).await.len(), 3);
    assert!(problems(&fx).await.is_empty());
    // Each is told as an upgrade, with what it replaced.
    let said = told(fx.pool()).await;
    assert_eq!(said.len(), 3, "{said:?}");
    assert!(
        said.iter().all(|(event, facts)| *event == "file.upgraded"
            && facts.iter().any(|f| f == "Quality: WEBDL-1080p")
            && facts.iter().any(|f| f == "Replaced: WEBDL-720p")),
        "{said:?}"
    );
    let list = read(&fx, &format!("{SCHEDULES}/series/replacements")).await;
    let rows = list["rows"].as_array().unwrap();
    assert_eq!(rows.len(), 3, "{list}");
    for r in rows {
        assert_eq!(
            (&r["automatic"], &r["state"]),
            (&json!(true), &json!("kept"))
        );
        assert!(
            r["original"]
                .as_str()
                .unwrap()
                .ends_with("[WEBDL-720p]-OLD.mkv")
        );
        assert!(
            r["goesAt"].is_null(),
            "originals are kept without a number of days"
        );
    }
    let names: Vec<String> = entries(&season).into_iter().map(|e| e.0).collect();
    assert_eq!(names.len(), 3, "{names:?}");
    assert!(names.iter().all(|n| !n.contains("OLD")), "{names:?}");
    fx.db.drop_db().await;
}

/// Turned back to ask while a replacement waits for the worker, nothing is replaced and the owner
/// can still confirm it.
#[tokio::test]
async fn turned_back_to_ask_a_queued_replacement_waits_for_the_owner() {
    let Some((fx, _top, _worker)) = with_worker("replace_asks").await else {
        return;
    };
    allow_replacement(&fx, true).await;
    let old = held_film(&fx, "ASKS1").await;
    rule(&fx, "films", json!({"replaceMode": "auto"})).await;
    settle(&fx.deps).await;
    assert_eq!(only(fx.pool()).await.0.state, "placing");
    rule(&fx, "films", json!({"replaceMode": "ask"})).await;
    finish(&fx).await;
    let (row, files) = only(fx.pool()).await;
    assert_eq!(
        (row.state.as_str(), row.wait_reason.as_deref()),
        ("decided", Some("Upgrade held")),
        "{row:?} {files:?}"
    );
    assert_eq!(std::fs::read(old_film(&fx)).unwrap(), old);
    let all = acts(&fx).await;
    assert_eq!((all.len(), all[0].2.as_str()), (1, "failed"), "{all:?}");
    // One refused leaves the day as it was.
    assert_eq!(schedule(&fx, "films").await["counts"]["replaced"], 0);

    let review = upgrade_request(&fx, Value::Null, StatusCode::OK).await;
    upgrade_request(&fx, review, StatusCode::OK).await;
    finish(&fx).await;
    assert!(!old_film(&fx).exists());
    let list = read(&fx, &format!("{SCHEDULES}/films/replacements")).await;
    assert_eq!(list["rows"][0]["automatic"], false, "{list}");
    fx.db.drop_db().await;
}

/// What a person would refuse is not replaced by the library either: a protected title, a file of
/// another cut, a key's grab without the grant. Each says why, and the file stays.
#[tokio::test]
async fn what_may_not_be_replaced_stays_and_says_why() {
    for (case, why) in [
        ("protected", "protected"),
        ("key", "Not in the key's grants"),
        ("access", ""),
    ] {
        let Some((fx, _top, _worker)) = with_worker(&format!("replace_{case}")).await else {
            return;
        };
        allow_replacement(&fx, case != "access").await;
        let old = held_film(&fx, "STAYS1").await;
        match case {
            "protected" => {
                sqlx::query("INSERT INTO processing_protections (kind,tmdb_id,reason,set_by) VALUES ('movie',4242,'Keep','user:owner')")
                    .execute(fx.pool())
                    .await
                    .unwrap();
            }
            "key" => {
                let grants = vec![Grant::only(
                    Area::Acquire,
                    &[("qbittorrent", &["grab"]), ("placement", &["place"])],
                )];
                let (_, key) = granted(&fx.st, "grabber", grants).await;
                sqlx::query("UPDATE acts SET actor=$1 WHERE action='grab'")
                    .bind(format!("key:{key}:grabber"))
                    .execute(fx.pool())
                    .await
                    .unwrap();
            }
            _ => {}
        }
        rule(&fx, "films", json!({"replaceMode": "auto", "keepDays": 1})).await;
        finish(&fx).await;
        assert!(acts(&fx).await.is_empty(), "{case}");
        assert_eq!(std::fs::read(old_film(&fx)).unwrap(), old, "{case}");
        assert_eq!(waits(&fx).await, ["Upgrade held"], "{case}");
        let said = problems(&fx).await;
        if why.is_empty() {
            assert!(said.is_empty(), "{case}: {said:?}");
            assert_eq!(read(&fx, SCHEDULES).await["canReplace"], false);
        } else {
            assert!(said[0].contains(why), "{case}: {said:?}");
        }
        fx.db.drop_db().await;
    }
}

/// The library's file, whatever another tool made of it.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Since {
    Placed,
    ReEncoded,
    Renamed,
    Gone,
}

/// Another tool re-encodes the placed file, and may give it another name.
fn re_encode(placed: &std::path::Path, since: Since) -> (PathBuf, Vec<u8>) {
    let to = match since {
        Since::Renamed => placed.with_file_name("Fixture Film (1999) [WEBDL-1080p][x265].mkv"),
        _ => placed.to_path_buf(),
    };
    std::fs::remove_file(placed).unwrap();
    video(&to);
    let bytes = grow(&to, 77);
    (to, bytes)
}

/// An original is removed once its days have passed, counted from the day they were set, beside
/// whatever file the title has then, and never when it has none.
#[tokio::test]
async fn an_original_goes_after_its_days_and_never_as_the_only_copy() {
    for since in [Since::Placed, Since::ReEncoded, Since::Renamed, Since::Gone] {
        let name = format!("replace_keep_{since:?}").to_lowercase();
        let Some((fx, _top, _worker)) = with_worker(&name).await else {
            return;
        };
        allow_replacement(&fx, true).await;
        let old = held_film(&fx, "KEEP1").await;
        rule(&fx, "films", json!({"replaceMode": "auto"})).await;
        finish(&fx).await;
        let (act, placement, original) = kept(&fx).await;
        days_pass(&fx, 400).await;
        import::pass(&fx.deps).await.unwrap();
        assert_eq!(std::fs::read(&original).unwrap(), old, "no days were set");

        // Set now: the days count from now, however old the replacement is.
        rule(&fx, "films", json!({"replaceMode": "auto", "keepDays": 7})).await;
        import::pass(&fx.deps).await.unwrap();
        days_pass(&fx, 6).await;
        import::pass(&fx.deps).await.unwrap();
        assert!(original.exists());
        let path = format!("{SCHEDULES}/films/replacements");
        assert!(read(&fx, &path).await["rows"][0]["goesAt"].is_string());
        let mut now = placement.destination.clone();
        match since {
            Since::Placed => {}
            Since::ReEncoded | Since::Renamed => now = re_encode(&now, since).0,
            Since::Gone => std::fs::remove_file(&now).unwrap(),
        }
        days_pass(&fx, 1).await;
        import::pass(&fx.deps).await.unwrap();
        let row = read(&fx, &path).await["rows"][0].clone();
        assert_eq!(now.exists(), since != Since::Gone);
        assert_eq!(kinds_after(fx.pool(), "original_removed").await, 1);
        if since == Since::Gone {
            assert_eq!(std::fs::read(&original).unwrap(), old);
            assert_eq!(row["state"], "kept", "{row}");
            assert_eq!(row["problem"], "The library has no file in its place");
            assert!(row["goesAt"].is_null(), "{row}");
        } else {
            assert!(!original.exists());
            assert_eq!(row["state"], "removed", "{row}");
            let undo = format!("/api/v1/acquire/replacements/{act}/undo");
            let (status, _, answer) =
                call(&routes::router(fx.st.clone()), "POST", &undo, OWNER, None).await;
            assert_eq!(status, StatusCode::BAD_REQUEST, "{answer}");
        }
        // Said once, not at every pass.
        days_pass(&fx, 1).await;
        import::pass(&fx.deps).await.unwrap();
        assert_eq!(kinds_after(fx.pool(), "original_removed").await, 1);
        if since == Since::Gone {
            // The title has a file again: the next day's try removes the original.
            video(&now);
            sqlx::query("UPDATE native_replacements SET tried_at=now()-interval '25 hours'")
                .execute(fx.pool())
                .await
                .unwrap();
            import::pass(&fx.deps).await.unwrap();
            assert!(!original.exists());
            assert_eq!(kinds_after(fx.pool(), "original_removed").await, 2);
        }
        fx.db.drop_db().await;
    }
}

/// Another tool re-encodes every new file, and may rename it: the original still comes back, and
/// what stood in its place is kept as long.
#[tokio::test]
async fn an_original_comes_back_past_a_re_encoded_file() {
    for since in [Since::ReEncoded, Since::Renamed, Since::Gone] {
        let name = format!("replace_past_{since:?}").to_lowercase();
        let Some((fx, _top, _worker)) = with_worker(&name).await else {
            return;
        };
        allow_replacement(&fx, true).await;
        let old = held_film(&fx, "PAST1").await;
        let rules = json!({"replaceMode": "auto", "keepDays": 7});
        rule(&fx, "films", rules).await;
        finish(&fx).await;
        let (act, placement, original) = kept(&fx).await;
        let aside = original.with_file_name("removed");
        let made = match since {
            Since::Gone => {
                std::fs::remove_file(&placement.destination).unwrap();
                None
            }
            _ => Some(re_encode(&placement.destination, since)),
        };

        let app = routes::router(fx.st.clone());
        let undo = format!("/api/v1/acquire/replacements/{act}/undo");
        // Two files of the film: nobody can tell which one makes way.
        if since == Since::Renamed {
            let other = placement
                .destination
                .with_file_name("Fixture Film (1999) copy.mkv");
            video(&other);
            let (status, _, answer) = call(&app, "POST", &undo, OWNER, None).await;
            assert_eq!(status, StatusCode::BAD_REQUEST, "{answer}");
            std::fs::remove_file(&other).unwrap();
        }
        let (status, _, answer) = call(&app, "POST", &undo, OWNER, None).await;
        assert_eq!(status, StatusCode::ACCEPTED, "{answer}");
        finish(&fx).await;
        assert_eq!(std::fs::read(old_film(&fx)).unwrap(), old);
        let path = format!("{SCHEDULES}/films/replacements");
        assert_eq!(read(&fx, &path).await["rows"][0]["state"], "returned");
        if let Some((at, bytes)) = &made {
            assert!(!at.exists());
            assert_eq!(&std::fs::read(&aside).unwrap(), bytes);
        }
        days_pass(&fx, 8).await;
        import::pass(&fx.deps).await.unwrap();
        assert!(!aside.exists());
        let row = read(&fx, &path).await["rows"][0].clone();
        assert!(row["releasedAt"].is_string(), "{row}");
        assert_eq!(std::fs::read(old_film(&fx)).unwrap(), old);
        fx.db.drop_db().await;
    }
}

/// What carries a replaced file's name is kept with it: it comes back with the original, and goes
/// with it for good. What has a name of its own stays.
#[tokio::test]
async fn what_stands_beside_a_replaced_file_goes_and_comes_back_with_it() {
    for back in [true, false] {
        let name = format!("replace_beside_{back}");
        let Some((fx, _top, _worker)) = with_worker(&name).await else {
            return;
        };
        allow_replacement(&fx, true).await;
        let bytes = held_film(&fx, "BESIDE1").await;
        let old = old_film(&fx);
        let folder = old.parent().unwrap().to_path_buf();
        let beside = [
            "Fixture Film (1999) [WEBDL-720p]-OLD.en.srt",
            "Fixture Film (1999) [WEBDL-720p]-OLD-poster.jpg",
            "poster.jpg",
        ];
        for name in beside {
            std::fs::write(folder.join(name), name).unwrap();
        }
        let before = names(&folder);
        let rules = json!({"replaceMode": "auto", "keepDays": 7});
        rule(&fx, "films", rules).await;
        finish(&fx).await;
        finish(&fx).await;
        let (act, placement, _) = kept(&fx).await;
        let new = placement.destination.file_name().unwrap().to_str().unwrap();
        assert_eq!(names(&folder), [new, "poster.jpg"]);
        // It is part of the replacement: no page lists it, and nobody takes it back by itself.
        let listed = read(&fx, "/api/v1/acquire/libraries/films/files/changes").await;
        assert_eq!(listed["rows"], json!([]), "{listed}");
        assert_eq!(kinds_after(fx.pool(), "library_files_renamed").await, 0);
        let (id, aside): (String, Value) =
            sqlx::query_as("SELECT id,files FROM native_file_changes WHERE action='follow'")
                .fetch_one(fx.pool())
                .await
                .unwrap();
        assert_eq!(aside.as_array().unwrap().len(), 2, "{aside}");
        let app = routes::router(fx.st.clone());
        let alone = format!("/api/v1/acquire/file-changes/{id}/undo");
        let (status, _, _) = call(&app, "POST", &alone, OWNER, None).await;
        assert_eq!(status, StatusCode::NOT_FOUND);

        if back {
            // One more beside the new file makes way with it.
            let other = format!("{}.de.srt", new.strip_suffix(".mkv").unwrap());
            std::fs::write(folder.join(&other), "1").unwrap();
            let undo = format!("/api/v1/acquire/replacements/{act}/undo");
            let (status, _, answer) = call(&app, "POST", &undo, OWNER, None).await;
            assert_eq!(status, StatusCode::ACCEPTED, "{answer}");
            finish(&fx).await;
            finish(&fx).await;
            assert_eq!(names(&folder), before);
            assert!(std::fs::read(&old).unwrap() == bytes);
            for name in beside {
                assert_eq!(std::fs::read_to_string(folder.join(name)).unwrap(), name);
            }
        }
        // The kept ones go with the file they belong to.
        let left = async || -> i64 {
            sqlx::query_scalar(
                "SELECT count(*) FROM native_file_changes
                 WHERE action='follow' AND undone_at IS NULL AND purged_at IS NULL",
            )
            .fetch_one(fx.pool())
            .await
            .unwrap()
        };
        import::pass(&fx.deps).await.unwrap();
        assert_eq!(left().await, 1);
        days_pass(&fx, 8).await;
        import::pass(&fx.deps).await.unwrap();
        import::pass(&fx.deps).await.unwrap();
        assert_eq!(left().await, 0);
        assert_eq!(names(&folder).len(), if back { before.len() } else { 2 });
        fx.db.drop_db().await;
    }
}

/// Every metric in a scrape by its series, as this thread records them.
struct Scrape {
    handle: axum_prometheus::metrics_exporter_prometheus::PrometheusHandle,
}

impl Scrape {
    async fn of(&self, fx: &Fx, series: &str) -> f64 {
        import::watch::gauges(fx.pool(), fx.deps.socket.as_deref())
            .await
            .unwrap();
        let text = self.handle.render();
        text.lines()
            .find_map(|l| l.strip_prefix(series)?.trim().parse().ok())
            .unwrap_or_else(|| panic!("{series} is not in\n{text}"))
    }
}

/// What is kept is read again every few hours. One that is gone or damaged shows at once in the
/// list, the journal and the metrics, which name everything done to the library's files.
#[tokio::test]
async fn a_kept_original_that_cannot_come_back_is_told() {
    use axum_prometheus::{metrics, metrics_exporter_prometheus::PrometheusBuilder};
    let Some((fx, _top, worker)) = with_worker("replace_lost").await else {
        return;
    };
    let recorder = PrometheusBuilder::new().build_recorder();
    let scrape = Scrape {
        handle: recorder.handle(),
    };
    let _here = metrics::set_default_local_recorder(&recorder);
    allow_replacement(&fx, true).await;
    held_film(&fx, "LOST1").await;
    assert_eq!(
        scrape
            .of(&fx, r#"singularr_imports_waiting{why="upgrade_held"}"#)
            .await,
        1.0
    );
    rule(
        &fx,
        "films",
        json!({"replaceMode": "auto", "replaceLimit": 4, "keepDays": 7}),
    )
    .await;
    finish(&fx).await;
    let (_, placement, original) = kept(&fx).await;
    let bytes = placement.expected.unwrap().bytes as f64;
    let files = r#"singularr_library_files_total{library="films",change="#;
    for (series, value) in [
        (format!("{files}\"replaced\"}}"), 1.0),
        (format!("{files}\"placed\"}}"), 1.0),
        (format!("{files}\"deleted\"}}"), 0.0),
        (r#"singularr_kept_files{library="films"}"#.into(), 1.0),
        (r#"singularr_kept_bytes{library="films"}"#.into(), bytes),
        (r#"singularr_kept_lost{library="films"}"#.into(), 0.0),
        (
            r#"singularr_automatic{library="films",work="replace"}"#.into(),
            1.0,
        ),
        (
            r#"singularr_automatic{library="films",work="search"}"#.into(),
            0.0,
        ),
        (r#"singularr_replacements_day{library="films"}"#.into(), 1.0),
        (
            r#"singularr_replacements_day_limit{library="films"}"#.into(),
            4.0,
        ),
        (
            r#"singularr_imports_waiting{why="upgrade_held"}"#.into(),
            0.0,
        ),
        (
            r#"singularr_file_acts{action="replace-import",state="under_way"}"#.into(),
            0.0,
        ),
        (
            r#"singularr_file_acts_failed_total{action="replace-import"}"#.into(),
            0.0,
        ),
        ("singularr_file_acts_oldest_seconds".into(), 0.0),
        ("singularr_placement_up".into(), 1.0),
    ] {
        assert_eq!(scrape.of(&fx, &series).await, value, "{series}");
    }

    let path = format!("{SCHEDULES}/films/replacements");
    import::pass(&fx.deps).await.unwrap();
    let row = read(&fx, &path).await["rows"][0].clone();
    assert_eq!(
        (&row["state"], &row["problem"]),
        (&json!("kept"), &Value::Null)
    );
    assert!(row["checkedAt"].is_string(), "{row}");
    // Damaged: seen at the next check, not before its hours have passed, and told once.
    let whole = std::fs::read(&original).unwrap();
    rewrite(&original);
    let later = "UPDATE native_replacements SET checked_at=checked_at-interval '7 hours'";
    import::pass(&fx.deps).await.unwrap();
    assert_eq!(read(&fx, &path).await["rows"][0]["state"], "kept");
    for _ in 0..2 {
        sqlx::query(later).execute(fx.pool()).await.unwrap();
        import::pass(&fx.deps).await.unwrap();
    }
    let row = read(&fx, &path).await["rows"][0].clone();
    assert_eq!(
        (&row["state"], &row["problem"]),
        (&json!("lost"), &json!("The kept file changed"))
    );
    assert_eq!(kinds_after(fx.pool(), "kept_file_lost").await, 1);
    assert_eq!(
        scrape
            .of(&fx, r#"singularr_kept_lost{library="films"}"#)
            .await,
        1.0
    );
    // Put back from a backup, it is well again.
    std::fs::write(&original, whole).unwrap();
    sqlx::query(later).execute(fx.pool()).await.unwrap();
    import::pass(&fx.deps).await.unwrap();
    assert_eq!(read(&fx, &path).await["rows"][0]["state"], "kept");
    drop(worker);
    assert_eq!(scrape.of(&fx, "singularr_placement_up").await, 0.0);
    fx.db.drop_db().await;
}

/// The owner brings an original back: it returns under its name, the replacement is kept in its
/// place, and the same title is not replaced again by itself.
#[tokio::test]
async fn an_original_comes_back_and_is_not_replaced_again() {
    let Some((fx, _top, _worker)) = with_worker("replace_back").await else {
        return;
    };
    allow_replacement(&fx, true).await;
    let old = held_film(&fx, "BACK1").await;
    let rules = json!({"replaceMode": "auto", "keepDays": 7});
    rule(&fx, "films", rules).await;
    finish(&fx).await;
    let (act, placement, original) = kept(&fx).await;
    let new = std::fs::read(&placement.destination).unwrap();
    assert!(!old_film(&fx).exists());

    let app = routes::router(fx.st.clone());
    let undo = format!("/api/v1/acquire/replacements/{act}/undo");
    let (token, _) = granted(
        &fx.st,
        "operator",
        vec![Grant::whole(Area::Acquire), Grant::whole(Area::Library)],
    )
    .await;
    let key = [("authorization", token.as_str())];
    let (status, _, _) = call(&app, "POST", &undo, &key, None).await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    // Twice: one act.
    for _ in 0..2 {
        let (status, _, answer) = call(&app, "POST", &undo, OWNER, None).await;
        assert_eq!(status, StatusCode::ACCEPTED, "{answer}");
    }
    let path = format!("{SCHEDULES}/films/replacements");
    assert_eq!(read(&fx, &path).await["rows"][0]["state"], "returning");
    finish(&fx).await;
    let all = acts(&fx).await;
    let asked: Vec<_> = all.iter().filter(|a| a.1 == "undo-replacement").collect();
    assert_eq!(
        (asked.len(), asked[0].2.as_str()),
        (1, "confirmed"),
        "{all:?}"
    );
    // Only the owner reads it.
    let (status, _, _) = call(
        &app,
        "GET",
        &format!("/api/v1/acts/{}", asked[0].0),
        &key,
        None,
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    assert_eq!(std::fs::read(old_film(&fx)).unwrap(), old);
    assert!(!placement.destination.exists());
    assert_eq!(read(&fx, &path).await["rows"][0]["state"], "returned");
    assert_eq!(kinds_after(fx.pool(), "original_returned").await, 1);
    let (row, _) = only(fx.pool()).await;
    assert_eq!(row.state, "cancelled");
    assert_eq!(row.closed_why.as_deref(), Some("Original brought back"));
    let (status, _, _) = call(&app, "POST", &undo, OWNER, None).await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "it is back already");

    // The same release again, by hand: the owner decides, not the library.
    let again = format!("AGAIN/{FILM}");
    video(&fx.downloads.join(&again).join(format!("{FILM}.mkv")));
    grab(&fx, &film("films", "BACK2"), "confirmed", true).await;
    download(&fx, "BACK2", &fx.content(&again), 1.0).await;
    finish(&fx).await;
    assert_eq!(waits(&fx).await, ["Upgrade held"]);
    assert_eq!(problems(&fx).await, ["Original brought back"]);
    assert_eq!(std::fs::read(old_film(&fx)).unwrap(), old);

    // The replacement kept in its place goes after the same days; the original stays.
    let aside = original.parent().unwrap().to_path_buf();
    let held: Vec<Vec<u8>> = std::fs::read_dir(&aside)
        .unwrap()
        .filter_map(|e| std::fs::read(e.unwrap().path()).ok())
        .collect();
    assert!(held.contains(&new), "the replacement is kept");
    days_pass(&fx, 8).await;
    import::pass(&fx.deps).await.unwrap();
    let list = read(&fx, &path).await;
    assert!(list["rows"][0]["releasedAt"].is_string(), "{list}");
    assert_eq!(std::fs::read(old_film(&fx)).unwrap(), old);
    fx.db.drop_db().await;
}
