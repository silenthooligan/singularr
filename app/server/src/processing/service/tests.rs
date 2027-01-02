use super::*;
use crate::core::config::{ProcessorConfig, ProcessorKind};
use crate::core::outbound::recorded::Recorded;
use crate::core::outbound::{Allowlist, Method, Outbound};
use crate::engines::bridge;
use crate::engines::{ProcessorFile, ProcessorWorker, WorkerFile, WorkerSetup};
use serde_json::Value;
use std::sync::Mutex;

mod worker_records;

const BRIDGE: &str = "http://10.0.0.60:8787";

fn at(text: &str) -> DateTime<Utc> {
    text.parse().unwrap()
}

fn fixture(name: &str) -> String {
    let path = format!("{}/tests/fixtures/{name}", env!("CARGO_MANIFEST_DIR"));
    std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("{path}: {e}"))
}

/// The jobs of the recorded ledger, newest first.
fn ledger() -> Vec<ProcessorRun> {
    let answer: Value = serde_json::from_str(&fixture("bridge_history.json")).unwrap();
    answer["jobs"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(bridge::run)
        .collect()
}

/// The bridge as a processing service, over a transport that may reach it.
fn bridge(recorded: Arc<Recorded>) -> Arc<dyn Processor> {
    let config = ProcessorConfig {
        id: "bridge".to_string(),
        kind: ProcessorKind::Bridge,
        url: Some(BRIDGE.to_string()),
        api_key: None,
    };
    let mut allow = Allowlist::default();
    allow.allow_engine("bridge", BRIDGE, &[]).unwrap();
    crate::engines::processors::connect(&config, &Outbound::with_transport(allow, recorded))
        .unwrap()
}

/// An engine set with the bridge as its one processing service. Nothing is asked of it.
fn engines() -> EngineSet {
    EngineSet::new(Vec::new(), None, Vec::new()).with_processors(vec![bridge(Recorded::new())])
}

#[test]
fn a_pass_says_which_read_it_was() {
    let report = |read: Read, listed: usize, older: usize, rest: Rest, followed: usize| {
        PassReport {
            read,
            listed,
            older,
            rest,
            followed,
            added: 0,
            updated: 0,
            linked: 0,
            open: 0,
        }
        .line()
    };
    let all = Rest::Nothing;
    assert_eq!((Read::Newest.limit(), Read::Whole.limit()), (60, 2000));
    assert_eq!(report(Read::Newest, 60, 0, all, 0), "60 newest runs");
    assert_eq!(report(Read::Newest, 1, 0, all, 0), "1 newest run");
    assert_eq!(report(Read::Whole, 1017, 0, all, 0), "1,017 runs");
    assert_eq!(report(Read::Whole, 0, 0, all, 0), "0 runs");
    // A list as long as the most a service gives at once may be longer than that.
    assert_eq!(
        report(Read::Whole, 2000, 0, Rest::NotGiven, 0),
        "2,000 newest runs"
    );
    // A service that gives its older jobs page by page is read to the end of them...
    assert_eq!(report(Read::Whole, 2000, 1417, all, 0), "3,417 runs");
    // ...unless there are more than one whole read goes back to, or a page failed (why
    // is said after the line).
    assert_eq!(
        report(Read::Whole, 2000, 20000, Rest::Left, 0),
        "22,000 newest runs"
    );
    assert_eq!(
        report(Read::Whole, 2000, 2000, Rest::Failed, 0),
        "4,000 newest runs"
    );
    // The open runs a read did not carry, which the service gave by id.
    assert_eq!(
        report(Read::Newest, 60, 0, all, 2),
        "60 newest runs, 2 older open"
    );
    assert_eq!(report(Read::Whole, 12, 0, all, 1), "12 runs, 1 older open");
    assert_eq!((OLDER_PAGES, OPEN_FOLLOWED), (10, 400));
}

#[tokio::test]
async fn the_whole_list_is_read_first_and_then_only_when_the_last_whole_read_is_old() {
    // The bridge answers its state and fails its list of jobs, so every pass here ends
    // before it reaches the database. What each pass asked for is on record.
    let recorded = Recorded::new();
    recorded.answer(Method::Get, "/health", 200, &fixture("bridge_health.json"));
    recorded.answer(Method::Get, "/history.json", 503, "");
    let pool = sqlx::postgres::PgPoolOptions::new()
        .connect_lazy("postgres://x@127.0.0.1:1/x")
        .unwrap();
    let mut reader = Reader::new(bridge(recorded.clone()));
    let start = Instant::now();
    let minute = Duration::from_secs(60);
    let second = Duration::from_secs(1);

    // The first pass of a process reads the whole list. It failed, so the next one reads
    // the whole list again.
    assert_eq!(reader.read_at(start), Read::Whole);
    assert!(reader.pass(&pool, start).await.is_err());
    assert_eq!(reader.read_at(start + minute), Read::Whole);
    assert!(reader.pass(&pool, start + minute).await.is_err());

    // After a whole read that succeeded the passes ask for the newest jobs alone...
    reader.whole_at = Some(start);
    assert!(reader.pass(&pool, start + minute).await.is_err());
    let late = start + WHOLE_READ_EVERY;
    assert!(reader.pass(&pool, late - second).await.is_err());
    // ...until that read is as old as a whole read stands.
    assert!(reader.pass(&pool, late).await.is_err());
    assert_eq!(reader.read_at(late + minute), Read::Whole, "it failed too");

    let limits: Vec<String> = recorded
        .urls_seen()
        .iter()
        .filter_map(|u| u.split_once("/history.json?limit="))
        .map(|(_, limit)| limit.to_string())
        .collect();
    // Each pass's read went three times: a read that gets a 503 is sent again.
    let asked: Vec<&str> = ["2000", "2000", "60", "60", "2000"]
        .into_iter()
        .flat_map(|limit| [limit; 3])
        .collect();
    assert_eq!(limits, asked);
    // Nothing but GET was sent.
    assert!(recorded.methods_seen().iter().all(|m| *m == Method::Get));
    // The setting that says how often a service is read names how long a whole read
    // stands.
    let help = crate::settings::registry::field("jobs.processing.syncEvery")
        .unwrap()
        .help;
    let minutes = WHOLE_READ_EVERY.as_secs() / 60;
    assert!(help.contains(&format!("every {minutes} min")), "{help}");
}

fn folders() -> Folders {
    Folders::new([
        (
            1,
            "/media/shows/Avatar - The Last Airbender (2024) {tvdb-385925}/".to_string(),
        ),
        (2, "/media/movies/Damsel (2024) {tmdb-763215}".to_string()),
        (3, "/media/movies".to_string()),
        (4, "  ".to_string()),
    ])
}

fn stored(jobs: &[ProcessorRun]) -> Vec<Run> {
    let (folders, named) = (folders(), Named::default());
    let seen = at("2026-11-23T16:00:00Z");
    jobs.iter()
        .map(|j| Run::listed("bridge", j, link(j, &folders, &named), seen))
        .collect()
}

fn title(
    id: i64,
    kind: &str,
    tmdb: Option<i64>,
    tvdb: Option<i64>,
    imdb: Option<&str>,
) -> catalog_store::TitleIds {
    catalog_store::TitleIds {
        id,
        kind: kind.to_string(),
        tmdb_id: tmdb,
        tvdb_id: tvdb,
        imdb_id: imdb.map(str::to_string),
    }
}

#[test]
fn a_file_no_folder_holds_is_linked_by_the_ids_its_path_names() {
    // Two movies whose folders moved to another root since their runs.
    let apes = "/media/4kmovies/War for the Planet of the Apes (2017) {tmdb-281338}/War for the Planet of the Apes (2017) {imdb-tt3450958} [Remux-2160p][HDR10][Opus 7.1][HEVC]-SHR.mkv";
    let kingdom = "/media/movies/Kingdom of Heaven (2005) {tmdb-1495}/Kingdom of Heaven (2005) {imdb-tt0320661} {edition-Director's Cut} [Bluray-1080p][DV HDR10][EAC3 Atmos 5.1][x265]-SM737.mkv";
    assert_eq!(
        path_ids(apes),
        PathIds {
            tmdb: Some(281_338),
            tvdb: None,
            imdb: Some("tt3450958".to_string())
        }
    );
    assert_eq!(
        path_ids(kingdom),
        PathIds {
            tmdb: Some(1495),
            tvdb: None,
            imdb: Some("tt0320661".to_string())
        }
    );
    let episode = "/media/shows/The Expanse {tvdb-280619}/Season 01/The Expanse (2015) - S01E07 - Windmills [WEBDL-1080p][EAC3 5.1][h264]-playWEB.mkv";
    assert_eq!(
        path_ids(episode),
        PathIds {
            tmdb: None,
            tvdb: Some(280_619),
            imdb: None
        }
    );
    // The folder nearest to the file is the title's; an id in a file's name is no folder's.
    assert_eq!(
        path_ids("/lib {tmdb-1}/A (2001) {tmdb-2}/a {tmdb-3} {imdb-TT0000009}.mkv"),
        PathIds {
            tmdb: Some(2),
            tvdb: None,
            imdb: Some("tt0000009".to_string())
        }
    );
    assert_eq!(
        path_ids("D:\\Movies\\B (2002) {imdb-tt0000008}\\b.mkv")
            .imdb
            .as_deref(),
        Some("tt0000008")
    );
    assert_eq!(path_ids("/plain/folder/file.mkv"), PathIds::default());

    let named = Named::new([
        title(7, "movie", Some(281_338), None, Some("tt3450958")),
        title(8, "movie", Some(1495), None, Some("TT0320661")),
        // A show that carries the same TMDB number as a movie, and one known by TVDB.
        title(9, "show", Some(1495), Some(280_619), Some("tt3230854")),
    ]);
    assert_eq!(named.title_of(apes), Some(7));
    assert_eq!(
        named.title_of(kingdom),
        Some(8),
        "a movie's file names a movie"
    );
    assert_eq!(named.title_of(episode), Some(9));
    // Without an id in a folder's name, the IMDb id of the file's name says which title.
    assert_eq!(
        named.title_of("/elsewhere/Kingdom of Heaven (2005) {imdb-tt0320661} [Bluray-1080p].mkv"),
        Some(8)
    );
    // An episode in a folder named by TMDB id belongs to the show with that id.
    assert_eq!(
        named.title_of("/shows/A Show {tmdb-1495}/Season 02/A Show - S02E01 - One.mkv"),
        Some(9)
    );
    assert_eq!(
        named.title_of("/movies/Unknown (1999) {tmdb-42}/u.mkv"),
        None
    );
    assert_eq!(Named::default().title_of(apes), None);

    // A job is linked by its folder first, by the ids its paths name when no folder holds
    // them, and stays unlinked when neither says anything.
    let jobs = ledger();
    let folders = Folders::new([
        // The catalog knows these two movies in the folders they moved to.
        (
            7,
            "/media/movies/War for the Planet of the Apes (2017) {tmdb-281338}".to_string(),
        ),
        (
            8,
            "/media/4kmovies/Kingdom of Heaven (2005) {tmdb-1495}".to_string(),
        ),
        (2, "/media/movies/Damsel (2024) {tmdb-763215}".to_string()),
    ]);
    let by_folder_alone: Vec<Option<i64>> = jobs
        .iter()
        .map(|j| link(j, &folders, &Named::default()).title_id)
        .collect();
    assert_eq!(
        (by_folder_alone[2], by_folder_alone[5], by_folder_alone[6]),
        (Some(2), None, None)
    );
    let links: Vec<Link> = jobs.iter().map(|j| link(j, &folders, &named)).collect();
    assert_eq!(
        links[5].title_id,
        Some(7),
        "the imported run of a movie that moved"
    );
    assert_eq!(
        links[6].title_id,
        Some(8),
        "the staged run of a movie that moved"
    );
    assert_eq!(links[2].title_id, Some(2), "the folder says so");
    assert_eq!(
        links[1],
        Link {
            title_id: Some(9),
            season: Some(1),
            episode: Some(7)
        }
    );
    assert_eq!(
        links[0].title_id, None,
        "no folder holds it and no title carries its id"
    );
}

fn worker(file: &str) -> LiveWorker {
    LiveWorker {
        service: "tdarr".to_string(),
        worker: ProcessorWorker {
            id: None,
            node_id: None,
            node: Some("node-1".to_string()),
            file: Some(file.to_string()),
            percent: Some(43.2),
            fps: Some(58.0),
            eta: Some("0:12:00".to_string()),
            status: Some("Processing".to_string()),
            kind: Some("transcodegpu".to_string()),
            started_at: Some(at("2026-11-23T15:01:00Z")),
            footprint: None,
            raw: Value::Null,
        },
    }
}

#[test]
fn a_file_is_linked_to_the_title_whose_folder_it_lies_in() {
    let f = folders();
    assert_eq!(
        f.title_of("/media/shows/Avatar - The Last Airbender (2024) {tvdb-385925}/Season 01/a.mkv"),
        Some(1)
    );
    // The nearest folder that is a title's wins over one further up.
    assert_eq!(
        f.title_of("/media/movies/Damsel (2024) {tmdb-763215}/d.mkv"),
        Some(2)
    );
    assert_eq!(f.title_of("/media/movies/Other (2020)/o.mkv"), Some(3));
    assert_eq!(f.title_of("/media/shows/Unknown/Season 01/u.mkv"), None);
    assert_eq!(f.title_of("u.mkv"), None);
    // A folder is not a file of itself, and a longer name is another folder.
    assert_eq!(
        f.title_of("/media/movies/Damsel (2024) {tmdb-763215}"),
        Some(3)
    );
    assert_eq!(f.title_of("/media/movies2/x.mkv"), None);
    let windows = Folders::new([(9, "D:\\Shows\\A Show\\".to_string())]);
    assert_eq!(
        windows.title_of("D:\\Shows\\A Show\\Season 01\\e.mkv"),
        Some(9)
    );

    assert_eq!(
        episode_of("/x/Season 01/The Expanse (2015) - S01E07 - Windmills [WEBDL-1080p].mkv"),
        Some((1, 7))
    );
    assert_eq!(
        episode_of("Show (2020) - S02E03-E04 - Two Parts [HDTV-1080p].mkv"),
        Some((2, 3))
    );
    assert_eq!(
        episode_of(
            "/movies/Damsel (2024) {imdb-tt13452446} [WEBDL-1080p][Opus 5.1][HEVC]-FLUX.mkv"
        ),
        None
    );

    // The ledger's jobs: an episode in a show's folder, a movie, and one nothing holds.
    let jobs = ledger();
    let none = Named::default();
    let links: Vec<Link> = jobs.iter().map(|j| link(j, &f, &none)).collect();
    assert_eq!(
        links[0],
        Link {
            title_id: Some(1),
            season: Some(1),
            episode: Some(1)
        }
    );
    assert_eq!(
        links[2],
        Link {
            title_id: Some(2),
            season: None,
            episode: None
        }
    );
    assert_eq!(
        links[1],
        Link {
            title_id: None,
            season: Some(1),
            episode: Some(7)
        },
        "an episode of a show the catalog does not have stays unlinked"
    );
    assert_eq!(
        links[6].title_id,
        Some(3),
        "a movie whose folder is the root's"
    );
}

#[test]
fn the_ledger_s_runs_read_in_the_product_s_words() {
    let engines = engines();
    let runs = stored(&ledger());
    let reading = Reading {
        engines: &engines,
        workers: &[],
        files: &[],
        asked_at: None,
        now: at("2026-11-23T16:00:00Z"),
        stuck_after: chrono::Duration::seconds(21_600),
    };
    let records: Vec<ProcessingRun> = runs.iter().map(|r| reading.record(r)).collect();
    let states: Vec<&str> = records.iter().map(|r| r.state.as_str()).collect();
    assert_eq!(
        states,
        vec![
            "imported",
            "imported",
            "imported",
            "imported",
            "imported",
            "imported",
            "staged",
            "staged",
            "superseded",
            "failed",
            "pruned",
            "refused"
        ]
    );
    // An imported run: what it saved and how long it took.
    let first = &records[0];
    assert_eq!(first.id, "bridge:20261123T145500Z-57ec91da");
    assert_eq!(
        (
            first.service.as_str(),
            first.flow.as_str(),
            first.flow_label.as_str()
        ),
        ("bridge", "hevc", "Convert to HEVC")
    );
    assert_eq!(
        first.trigger,
        RunTrigger {
            kind: "rule".to_string(),
            label: "Import rule".to_string(),
            raw: "bridge_rules".to_string()
        }
    );
    assert_eq!(first.at, at("2026-11-23T14:55:00Z"));
    assert_eq!(first.finished, Some(at("2026-11-23T15:06:15Z")));
    assert_eq!((first.took, first.saved), (Some(675), Some(540_857_787)));
    assert_eq!(
        first.episode,
        Some(EpisodeRef {
            season: 1,
            number: 1
        })
    );
    let source = first.source.as_ref().unwrap();
    assert_eq!(
        source.file,
        "Avatar - The Last Airbender (2024) - S01E01 - Aang [WEBDL-1080p][EAC3 Atmos 5.1][x264]-Kitsune.mkv"
    );
    assert_eq!(source.size, Some(2_562_033_987));
    assert!(source.path.starts_with("/media/shows/Avatar"));
    assert_eq!(
        first.result.as_ref().unwrap().file,
        "Avatar - The Last Airbender (2024) - S01E01 - Aang [WEBDL-1080p][Opus 5.1][HEVC]-Kitsune.mkv"
    );
    assert_eq!(first.output.as_ref().unwrap().size, Some(2_021_176_200));
    assert_eq!(first.replaced.len(), 1);
    assert_eq!(
        (
            first.replaced[0].file.as_str(),
            first.replaced[0].size,
            first.replaced[0].still_there
        ),
        (source.file.as_str(), Some(2_562_033_987), Some(false))
    );
    assert!(!first.stuck && first.worker.is_none() && first.detail.is_none());
    let notes: Vec<Option<&str>> = first.events.iter().map(|e| e.note.as_deref()).collect();
    assert_eq!(
        notes,
        vec![
            None,
            None,
            Some("content identity, 1 file(s)"),
            None,
            Some("import confirmed")
        ]
    );
    // Every flow and trigger of the ledger in words.
    let words: Vec<(&str, &str, &str)> = records
        .iter()
        .map(|r| {
            (
                r.flow_label.as_str(),
                r.trigger.kind.as_str(),
                r.trigger.label.as_str(),
            )
        })
        .collect();
    assert_eq!(words[3], ("Master encode", "rule", "Import rule"));
    assert_eq!(words[4], ("Rebuild audio", "rule", "Import rule"));
    assert_eq!(
        words[5],
        ("Downscale to 1080p", "tag", "Tag bridge-downscale")
    );
    assert_eq!(words[6], ("Rebuild audio", "tag", "Tag bridge-audio"));
    assert_eq!(words[7], ("Convert to HEVC", "backlog", "Backlog"));
    // What each import saved and took; the others saved nothing.
    let saved: Vec<Option<i64>> = records.iter().map(|r| r.saved).collect();
    assert_eq!(
        saved,
        vec![
            Some(540_857_787),
            Some(1_062_609_589),
            Some(1_483_110_958),
            Some(7_840_495_250),
            Some(509_868_476),
            Some(26_972_009_488),
            None,
            None,
            None,
            None,
            None,
            None
        ]
    );
    let took: Vec<Option<i64>> = records.iter().map(|r| r.took).collect();
    assert_eq!(
        took,
        vec![
            Some(675),
            Some(468),
            Some(1193),
            Some(1275),
            Some(831),
            Some(1888),
            None,
            None,
            Some(19_186),
            Some(821),
            Some(134_676),
            Some(834)
        ]
    );
    // The two staged runs started days ago and no worker is on them: stuck. A closed run
    // never is.
    let stuck: Vec<bool> = records.iter().map(|r| r.stuck).collect();
    assert_eq!(
        stuck,
        vec![
            false, false, false, false, false, false, true, true, false, false, false, false
        ]
    );
    assert_eq!(
        records[9].detail.as_deref(),
        Some("import not confirmed; the output stays in staging")
    );
    assert!(records[9].output.is_some() && records[9].result.is_none());
    assert!(
        records[11]
            .detail
            .as_deref()
            .unwrap()
            .starts_with("the arr now holds")
    );
    // A run of a service that is gone shows its flow in words and names no service.
    let mut orphan = runs[0].clone();
    orphan.integration = "gone".to_string();
    let record = reading.record(&orphan);
    assert_eq!(
        (record.flow_label.as_str(), record.trigger.kind.as_str()),
        ("HEVC", "other")
    );
    assert_eq!(record.trigger.label, "An earlier service");
    // Singularr's own run says what started it and how its flow was called, connected or not.
    orphan.controller = true;
    orphan.flow_name = Some("Convert to HEVC".to_string());
    for (raw, kind, label) in [
        ("hand", "manual", "By hand"),
        ("rule", "rule", "Rule"),
        ("batch", "backlog", "Batch"),
    ] {
        orphan.trigger = raw.to_string();
        let record = reading.record(&orphan);
        assert_eq!(record.flow_label, "Convert to HEVC");
        assert_eq!(
            (record.trigger.kind.as_str(), record.trigger.label.as_str()),
            (kind, label)
        );
    }
}

#[test]
fn a_worker_on_a_run_s_queue_path_makes_it_working_and_never_stuck() {
    let engines = engines();
    let runs = stored(&ledger());
    let staged = &runs[6];
    let queue = staged.queue_path.clone().unwrap();
    assert!(queue.contains("/processing/queue/movies/audio_1080p/"));
    let workers = [worker("/somewhere/else.mkv"), worker(&queue)];
    let reading = Reading {
        engines: &engines,
        workers: &workers,
        files: &[],
        asked_at: None,
        now: at("2026-11-23T16:00:00Z"),
        stuck_after: chrono::Duration::seconds(21_600),
    };
    let record = reading.record(staged);
    assert_eq!(record.state, "working");
    assert!(!record.stuck, "a worker is on it");
    let on_it = record.worker.unwrap();
    assert_eq!(
        (on_it.service.as_str(), on_it.node.as_deref(), on_it.percent),
        ("tdarr", Some("node-1"), Some(43.2))
    );
    assert_eq!(on_it.file.as_deref(), Some(queue.as_str()));
    assert_eq!(on_it.started_at, Some(at("2026-11-23T15:01:00Z")));
    // The other staged run still waits, and is stuck.
    let other = reading.record(&runs[7]);
    assert_eq!((other.state.as_str(), other.stuck), ("staged", true));
    assert!(other.worker.is_none());
    // The superseded run waited in the same place as the staged one: only the staged run
    // is the worker's.
    let same_place = [worker(runs[7].queue_path.as_deref().unwrap())];
    assert_eq!(runs[7].queue_path, runs[8].queue_path);
    let open: Vec<Run> = runs.iter().filter(|r| r.is_open()).cloned().collect();
    assert_eq!(open.len(), 2);
    assert_eq!(
        run_of(&same_place[0], &open, &[]).map(|r| r.id.as_str()),
        Some("bridge:20261111T214740Z-e90af04d")
    );
    assert_eq!(run_of(&workers[0], &open, &[]), None);
    let closed = Reading {
        workers: &same_place,
        ..reading
    };
    assert_eq!(closed.record(&runs[8]).state, "superseded");
    assert!(closed.record(&runs[8]).worker.is_none());
    // With a longer threshold nothing is stuck yet.
    let patient = Reading {
        engines: &engines,
        workers: &[],
        files: &[],
        asked_at: None,
        now: at("2026-11-23T16:00:00Z"),
        stuck_after: chrono::Duration::days(30),
    };
    assert!(runs.iter().all(|r| !patient.is_stuck(r)));
    let live = Live {
        workers: workers.to_vec(),
        ..Live::default()
    };
    assert_eq!(
        live.busy_paths(),
        vec!["/somewhere/else.mkv".to_string(), queue]
    );
}

#[test]
fn modes_that_share_a_label_are_one_flow() {
    let engines = engines();
    let (integrations, modes, flows) = flow_groups(&engines);
    assert_eq!(integrations.len(), 11);
    assert!(integrations.iter().all(|i| i == "bridge"));
    let group = |mode: &str| {
        modes
            .iter()
            .position(|m| m == mode)
            .map(|i| flows[i].as_str())
    };
    assert_eq!(group("uhd"), Some("encode"));
    assert_eq!(group("encode"), Some("encode"));
    assert_eq!(group("uhd-audio"), Some("audio"));
    assert_eq!(group("hevc"), Some("hevc"));
    assert_eq!(group("unrecorded"), None);

    // A filter by a flow's id asks for all of its modes; by a mode, for that mode.
    assert_eq!(
        flow_modes(&engines, None, "audio"),
        vec!["audio", "uhd-audio"]
    );
    assert_eq!(
        flow_modes(&engines, Some("bridge"), "encode"),
        vec!["encode", "uhd"]
    );
    assert_eq!(flow_modes(&engines, None, "uhd-audio"), vec!["uhd-audio"]);
    assert_eq!(flow_modes(&engines, Some("other"), "audio"), vec!["audio"]);
    assert_eq!(flow_modes(&engines, None, "unrecorded"), vec!["unrecorded"]);

    let stat = |integration: &str, flow: &str, runs: i64| FlowStat {
        integration: integration.to_string(),
        flow: flow.to_string(),
        runs,
        imported: runs,
        last_run: None,
        source_bytes: None,
        result_bytes: None,
        median_seconds: None,
    };
    let all = flow_summaries(
        &engines,
        vec![
            stat("gone", "x", 1),
            stat("bridge", "audio", 2),
            stat("bridge", "unrecorded", 3),
        ],
    );
    let ids: Vec<(&str, &str)> = all
        .iter()
        .map(|f| (f.service.as_str(), f.flow.id.as_str()))
        .collect();
    assert_eq!(
        ids,
        vec![
            ("bridge", "hevc"),
            ("bridge", "av1"),
            ("bridge", "encode"),
            ("bridge", "audio"),
            ("bridge", "downscale"),
            ("bridge", "shrink"),
            ("bridge", "dual-encode"),
            ("bridge", "dual-audio"),
            ("bridge", "strip"),
            ("gone", "x"),
            ("bridge", "unrecorded"),
        ]
    );
    assert_eq!(all[3].stat.as_ref().map(|s| s.runs), Some(2));
    assert!(
        all[0].stat.is_none(),
        "a flow no run has used yet is still offered"
    );
    // A flow no adapter offers is named by its id and says nothing more.
    let unknown = &all[10];
    assert_eq!(
        (
            unknown.flow.label.as_str(),
            &unknown.flow.about,
            &unknown.flow.tag
        ),
        ("unrecorded", &None, &None)
    );
    assert_eq!(unknown.flow.modes, vec!["unrecorded"]);
    assert_eq!(unknown.stat.as_ref().map(|s| s.runs), Some(3));
}

#[test]
fn a_job_no_title_holds_stays_unlinked() {
    let job = ProcessorRun {
        job_id: "j9".to_string(),
        flow: "hevc".to_string(),
        trigger: String::new(),
        state: "staged".to_string(),
        created: at("2026-11-23T10:00:00Z"),
        updated: None,
        finished: None,
        queue_path: None,
        source: Some(ProcessorFile {
            path: "/nowhere/file.mkv".to_string(),
            size: None,
        }),
        output: None,
        result: None,
        manager_file_id: None,
        replaced: Vec::new(),
        detail: None,
        events: Vec::new(),
        raw: Value::Null,
    };
    assert_eq!(link(&job, &folders(), &Named::default()), Link::default());
    let run = Run::listed("bridge", &job, Link::default(), at("2026-11-23T10:00:05Z"));
    assert_eq!(run.id, "bridge:j9", "a run keeps its service in its id");
    assert_eq!(
        (run.source_path.as_deref(), run.source_size, run.title_id),
        (Some("/nowhere/file.mkv"), None, None)
    );
    assert!(run.is_open() && run.replaced.is_empty() && run.events.is_empty());
}

const AUDIO_QUEUE: &str = "/media/processing/queue/movies/audio_1080p";
const SHOWS_QUEUE: &str = "/media/processing/queue/shows/hevc_1080p";

/// A worker's configuration: a library for each of two queue folders, and their flows.
fn setup() -> Arc<WorkerSetup> {
    let library = |id: &str, name: &str, folder: &str, flow: &str| WorkerLibrary {
        id: id.to_string(),
        name: name.to_string(),
        folder: folder.to_string(),
        flow_id: Some(flow.to_string()),
        priority: Some(1),
        held: false,
        watching: true,
        transcodes: 0,
        health_checks: 0,
        saved_bytes: 0,
    };
    Arc::new(WorkerSetup {
        libraries: vec![
            library("lib-audio", "Movies, audio", AUDIO_QUEUE, "master"),
            library("lib-shows", "Shows, HEVC", SHOWS_QUEUE, "gone"),
        ],
        flows: vec![WorkerFlow {
            id: "master".to_string(),
            name: "Master encode".to_string(),
            about: Some("The quality work.".to_string()),
            steps: vec!["Input".to_string(), "Encode".to_string()],
        }],
        documents: Default::default(),
        step_runner: None,
    })
}
