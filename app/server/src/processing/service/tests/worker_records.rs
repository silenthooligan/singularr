//! The tests of a run read against its worker's records.
use super::*;

/// A worker service with a configuration of its own and records of some files.
struct Worker {
    id: &'static str,
    setup: Option<Arc<WorkerSetup>>,
    /// What its records say of a file, by the path it is asked for. A path that is not
    /// here fails the question.
    files: Vec<(String, FileAnswer)>,
    asked: Mutex<Vec<String>>,
}

#[async_trait]
impl Processor for Worker {
    fn id(&self) -> &str {
        self.id
    }
    fn kind(&self) -> &'static str {
        "worker"
    }
    fn role(&self) -> &'static str {
        "worker"
    }
    async fn status(&self) -> Result<ProcessorStatus, EngineError> {
        Ok(ProcessorStatus {
            version: None,
            detail: String::new(),
            facts: None,
            nodes: None,
        })
    }
    async fn runs(&self, _limit: u32) -> Result<Vec<ProcessorRun>, EngineError> {
        Ok(Vec::new())
    }
    async fn workers(&self) -> Result<Vec<ProcessorWorker>, EngineError> {
        Ok(Vec::new())
    }
    fn flows(&self) -> Vec<ProcessorFlow> {
        Vec::new()
    }
    fn setup(&self) -> Option<Arc<WorkerSetup>> {
        self.setup.clone()
    }
    async fn file(&self, path: &str) -> Result<FileAnswer, EngineError> {
        self.asked.lock().unwrap().push(path.to_string());
        match self.files.iter().find(|(known, _)| known == path) {
            Some((_, answer)) => Ok(answer.clone()),
            None => Err(EngineError::Decode {
                engine: self.id.to_string(),
                what: "file",
                message: "no answer".to_string(),
            }),
        }
    }
}

fn worker_service(
    id: &'static str,
    setup: Option<Arc<WorkerSetup>>,
    files: Vec<(String, FileAnswer)>,
) -> Arc<Worker> {
    Arc::new(Worker {
        id,
        setup,
        files,
        asked: Mutex::new(Vec::new()),
    })
}

fn with_workers(workers: &[Arc<Worker>]) -> EngineSet {
    let mut all: Vec<Arc<dyn Processor>> = vec![bridge(Recorded::new())];
    all.extend(workers.iter().map(|w| w.clone() as Arc<dyn Processor>));
    EngineSet::new(Vec::new(), None, Vec::new()).with_processors(all)
}

fn record_of(state: Option<&'static str>, words: &str, hold_until: Option<&str>) -> WorkerFile {
    WorkerFile {
        library: Some("lib".to_string()),
        state,
        words: Some(words.to_string()),
        health: None,
        old_size: None,
        new_size: None,
        transcoded_at: None,
        hold_until: hold_until.map(at),
        footprint: None,
    }
}

#[tokio::test]
async fn a_run_says_where_it_is_in_the_worker_s_records() {
    let runs = stored(&ledger());
    // The two staged runs of the ledger, the older first, and the paths they wait at.
    let (in_audio, in_shows) = (&runs[6], &runs[7]);
    let audio_path = in_audio.queue_path.clone().unwrap();
    let shows_path = in_shows.queue_path.clone().unwrap();
    assert!(audio_path.starts_with(AUDIO_QUEUE) && shows_path.starts_with(SHOWS_QUEUE));
    let open = [in_shows.clone(), in_audio.clone()];
    let now = at("2026-11-23T16:00:00Z");
    let asked_at = Some(at("2026-11-23T15:59:58Z"));
    let six_hours = chrono::Duration::seconds(21_600);

    // The worker has a record of the one and none of the other.
    let tdarr = worker_service(
        "tdarr",
        Some(setup()),
        vec![
            (
                audio_path.clone(),
                FileAnswer::Known(record_of(Some("queued"), "Queued", None)),
            ),
            (shows_path.clone(), FileAnswer::Absent),
        ],
    );
    let engines = with_workers(std::slice::from_ref(&tdarr));
    // A file is placed in the library whose folder it lies below, with that library's
    // flow. A flow the worker does not list is named by its id.
    let placed_audio = placed(&engines, &audio_path).unwrap();
    assert_eq!(
        (
            placed_audio.service.as_str(),
            placed_audio.library.as_ref().map(|l| l.id.as_str()),
            placed_audio.flow.as_ref().map(|f| f.name.as_str())
        ),
        ("tdarr", Some("lib-audio"), Some("Master encode"))
    );
    let placed_shows = placed(&engines, &shows_path).unwrap();
    assert_eq!(
        placed_shows.flow,
        Some(WorkerFlow {
            id: "gone".to_string(),
            name: "gone".to_string(),
            about: None,
            steps: Vec::new()
        })
    );
    // A path in no library is the one worker's all the same, with no library.
    assert_eq!(
        placed(&engines, "/elsewhere/a.mkv"),
        Some(Placed {
            service: "tdarr".to_string(),
            library: None,
            flow: None
        })
    );

    // The files of the open runs are asked for, the oldest run first, once each. A closed
    // run is not asked about.
    let files = live_files(&engines, &[], &runs).await;
    assert_eq!(
        *tdarr.asked.lock().unwrap(),
        vec![audio_path.clone(), shows_path.clone()],
        "in the order given, and the superseded run at the same path is not asked about"
    );
    tdarr.asked.lock().unwrap().clear();
    let files_again = live_files(&engines, &[], &open).await;
    assert_eq!(files_again.len(), 2);
    assert_eq!(
        files,
        vec![
            LiveFile {
                service: "tdarr".to_string(),
                path: audio_path.clone(),
                file: Some(record_of(Some("queued"), "Queued", None)),
            },
            LiveFile {
                service: "tdarr".to_string(),
                path: shows_path.clone(),
                file: None,
            },
        ]
    );
    let reading = Reading {
        engines: &engines,
        workers: &[],
        files: &files,
        asked_at,
        now,
        stuck_after: six_hours,
    };
    // An open run: its library, its flow, where its file stands now, and when that was
    // asked. A stuck one says why in a sentence.
    let waiting = reading.record(in_audio);
    assert_eq!(
        serde_json::to_value(&waiting.in_worker).unwrap(),
        json!({
            "service": "tdarr",
            "library": {"id": "lib-audio", "name": "Movies, audio"},
            "flow": {"id": "master", "name": "Master encode"},
            "state": "queued", "words": "Queued", "checkedAt": "2026-11-23T15:59:58Z"
        })
    );
    assert!(waiting.stuck);
    assert_eq!(waiting.stuck_why.as_deref(), Some("In worker queue"));
    assert_eq!(reading.stuck_status(in_audio), (waiting.stuck_why, None));
    let lost = reading.record(in_shows);
    let lost_in = lost.in_worker.as_ref().unwrap();
    assert_eq!(
        (lost_in.state.as_deref(), lost_in.words.as_deref()),
        (Some("absent"), None)
    );
    assert_eq!(
        lost_in.library.as_ref().map(|l| l.name.as_str()),
        Some("Shows, HEVC")
    );
    assert_eq!(lost.stuck_why.as_deref(), Some("Not in worker queue"));
    // Read by its id, a run also says what its flow is for, and its steps.
    let full = reading.in_worker(in_audio, true).unwrap();
    let flow = full.flow.unwrap();
    assert_eq!(flow.about.as_deref(), Some("The quality work."));
    assert_eq!(
        flow.steps,
        Some(vec!["Input".to_string(), "Encode".to_string()])
    );
    let unknown_flow = reading.in_worker(in_shows, true).unwrap().flow.unwrap();
    assert_eq!(
        (unknown_flow.about, unknown_flow.steps),
        (None, Some(Vec::new()))
    );
    // A closed run: where it was, and nothing of now. The superseded run waited at the
    // path of the staged one, whose record is not its own.
    let closed = reading.record(&runs[8]);
    assert_eq!(
        serde_json::to_value(&closed.in_worker).unwrap(),
        json!({
            "service": "tdarr",
            "library": {"id": "lib-shows", "name": "Shows, HEVC"},
            "flow": {"id": "gone", "name": "gone"},
            "state": null, "words": null, "checkedAt": null
        })
    );
    assert_eq!(closed.stuck_why, None);
    // A run whose queue no library holds, closed: nothing is known of it.
    assert!(
        runs[5]
            .queue_path
            .as_deref()
            .unwrap()
            .contains("/downscale/")
    );
    assert_eq!(reading.record(&runs[5]).in_worker, None);
    // A run that is not stuck yet has no sentence, whatever the worker says.
    let patient = Reading {
        stuck_after: chrono::Duration::days(30),
        ..reading
    };
    let young = patient.record(in_shows);
    assert!(!young.stuck && young.stuck_why.is_none());
    assert_eq!(young.in_worker.unwrap().state.as_deref(), Some("absent"));
    assert_eq!(patient.stuck_status(in_shows), (None, None));

    // What the worker's records can say of a file that waits, and what a stuck run makes
    // of it.
    let said = |file: WorkerFile| {
        let files = [LiveFile {
            service: "tdarr".to_string(),
            path: audio_path.clone(),
            file: Some(file),
        }];
        let seen = Reading {
            files: &files,
            ..reading
        };
        let record = seen.record(in_audio);
        let in_worker = record.in_worker.unwrap();
        let deadline = in_worker.hold_until;
        assert_eq!(
            deadline.is_some(),
            in_worker.state.as_deref() == Some("held")
        );
        assert_eq!(
            seen.stuck_status(in_audio),
            (record.stuck_why.clone(), deadline)
        );
        (in_worker.state, in_worker.words, record.stuck_why)
    };
    assert_eq!(
        said(record_of(Some("failed"), "Transcode error", None)),
        (
            Some("failed".to_string()),
            Some("Transcode error".to_string()),
            Some("Worker failed: Transcode error".to_string())
        )
    );
    // Held back until a time that is still ahead: held. Until one that has passed: queued.
    assert_eq!(
        said(record_of(
            Some("queued"),
            "Queued",
            Some("2026-11-24T03:10:00Z")
        )),
        (
            Some("held".to_string()),
            Some("Queued".to_string()),
            Some("Held until 2026-11-24 03:10 UTC".to_string())
        )
    );
    assert_eq!(
        said(record_of(
            Some("queued"),
            "Queued",
            Some("2026-11-23T03:10:00Z")
        ))
        .0,
        Some("queued".to_string())
    );
    // What the worker is done with says so, and explains nothing: no sentence.
    for (state, words) in [
        (Some("done"), "Transcode success"),
        (Some("notRequired"), "Not required"),
        (None, "Something new"),
    ] {
        let (shown, said_words, why) = said(record_of(state, words, Some("2026-11-24T03:10:00Z")));
        if state.is_some() {
            assert_eq!(shown.as_deref(), state, "{words}");
        } else {
            assert_eq!(
                shown.as_deref(),
                Some("held"),
                "words it does not know, held back"
            );
        }
        assert_eq!(said_words.as_deref(), Some(words));
        assert_eq!(why.is_some(), state.is_none(), "{words}");
    }

    // A worker on the run: it is working, in the worker's own word, and its record is not
    // asked for.
    let busy = [worker(&audio_path)];
    assert!(
        live_files(&engines, &busy, std::slice::from_ref(in_audio))
            .await
            .is_empty()
    );
    let on_it = Reading {
        workers: &busy,
        files: &[],
        ..reading
    }
    .record(in_audio);
    let in_worker = on_it.in_worker.unwrap();
    assert_eq!(
        (
            in_worker.state.as_deref(),
            in_worker.words.as_deref(),
            in_worker.checked_at
        ),
        (Some("working"), Some("Processing"), asked_at)
    );
    assert!(!on_it.stuck && on_it.stuck_why.is_none());

    // A question the worker fails is no answer: the library is known, the state is not.
    let silent = worker_service("tdarr", Some(setup()), Vec::new());
    let engines = with_workers(std::slice::from_ref(&silent));
    assert!(live_files(&engines, &[], &open).await.is_empty());
    assert_eq!(silent.asked.lock().unwrap().len(), 2);
    let unknown = Reading {
        engines: &engines,
        files: &[],
        ..reading
    }
    .record(in_audio);
    let in_worker = unknown.in_worker.unwrap();
    assert_eq!((in_worker.state, in_worker.checked_at), (None, None));
    assert!(in_worker.library.is_some());
    assert!(unknown.stuck && unknown.stuck_why.is_none());

    // A worker that gave no configuration: its records still say where a file stands.
    let bare = worker_service(
        "tdarr",
        None,
        vec![(audio_path.clone(), FileAnswer::Absent)],
    );
    let engines = with_workers(std::slice::from_ref(&bare));
    let files = live_files(&engines, &[], std::slice::from_ref(in_audio)).await;
    let record = Reading {
        engines: &engines,
        files: &files,
        ..reading
    }
    .record(in_audio);
    assert_eq!(
        serde_json::to_value(&record.in_worker).unwrap(),
        json!({
            "service": "tdarr", "library": null, "flow": null,
            "state": "absent", "words": null, "checkedAt": "2026-11-23T15:59:58Z"
        })
    );
    // And nothing is known of a closed run of such a worker.
    assert_eq!(
        Reading {
            engines: &engines,
            files: &files,
            ..reading
        }
        .record(&runs[0])
        .in_worker,
        None
    );

    // Two workers: a file is the one's whose library holds it; in no library, nobody's.
    let other = worker_service("other", None, Vec::new());
    let engines = with_workers(&[tdarr.clone(), other]);
    assert_eq!(placed(&engines, &audio_path).unwrap().service, "tdarr");
    assert_eq!(placed(&engines, "/elsewhere/a.mkv"), None);
    // No worker at all, or a run that waits nowhere: nothing is said.
    let bridge_alone = self::engines();
    assert_eq!(placed(&bridge_alone, &audio_path), None);
    let alone = Reading {
        engines: &bridge_alone,
        files: &[],
        ..reading
    };
    assert_eq!(alone.record(in_audio).in_worker, None);
    assert!(live_files(&bridge_alone, &[], &open).await.is_empty());
    let mut nowhere = in_audio.clone();
    nowhere.queue_path = None;
    assert_eq!(reading.record(&nowhere).in_worker, None);
}

/// Where the run waited that a worker was on when the worker's answers were saved.
const TRON_QUEUE: &str = "/media/processing/queue/movies/audio_4k/Tron (1982) {tmdb-97}/Tron (1982) {imdb-tt0084827} [Remux-2160p Proper][DV HDR10][TrueHD Atmos 7.1][HEVC]-TRiToN.mkv";

#[tokio::test]
async fn a_run_is_working_while_its_worker_runs_a_flow_on_a_copy_of_its_file() {
    use crate::engines::tdarr;
    // The worker's answers as they were saved while it ran a flow on a file: its nodes
    // with the busy worker, and its record of the file that waited in the queue.
    let nodes: Value = serde_json::from_str(&fixture("tdarr_nodes_busy_live.json")).unwrap();
    let live_workers = |nodes: &Value| -> Vec<LiveWorker> {
        tdarr::workers(nodes)
            .into_iter()
            .map(|worker| LiveWorker {
                service: "tdarr".to_string(),
                worker,
            })
            .collect()
    };
    let busy = live_workers(&nodes);
    assert_eq!(busy.len(), 1);
    let waiting: Value = serde_json::from_str(&fixture("tdarr_file_working_live.json")).unwrap();
    let record = tdarr::file_record(&waiting).unwrap();
    // The worker is on a copy of the file in its own folder, under the file's own name,
    // and names the footprint its record of the waiting file carries.
    let on = busy[0].worker.file.clone().unwrap();
    assert_ne!(on, TRON_QUEUE);
    assert_eq!(file_name(&on), file_name(TRON_QUEUE));
    assert_eq!(busy[0].worker.footprint.as_deref(), Some("QEdffjm"));
    assert_eq!(record.footprint.as_deref(), Some("QEdffjm"));

    // The run as the bridge has it: staged days ago, waiting at its queue path.
    let base = ledger()[6].clone();
    assert_eq!(base.state, "staged");
    let staged_at = |job_id: &str, queue: &str| {
        let mut job = base.clone();
        job.job_id = job_id.to_string();
        job.queue_path = Some(queue.to_string());
        Run::listed("bridge", &job, Link::default(), at("2026-11-23T10:00:05Z"))
    };
    let run = staged_at("tron", TRON_QUEUE);
    let worker = worker_service(
        "tdarr",
        None,
        vec![(TRON_QUEUE.to_string(), FileAnswer::Known(record.clone()))],
    );
    let engines = with_workers(std::slice::from_ref(&worker));

    // The worker is asked for its record of the run's file, and the footprint joins the
    // run to the worker: the run is working, with that worker's progress, and not stuck.
    let open = [run.clone()];
    let files = live_files(&engines, &busy, &open).await;
    assert_eq!(
        files,
        vec![LiveFile {
            service: "tdarr".to_string(),
            path: TRON_QUEUE.to_string(),
            file: Some(record.clone()),
        }]
    );
    let reading = Reading {
        engines: &engines,
        workers: &busy,
        files: &files,
        asked_at: Some(at("2026-11-23T22:19:00Z")),
        now: at("2026-11-23T22:19:05Z"),
        stuck_after: chrono::Duration::seconds(21_600),
    };
    let read = reading.record(&run);
    assert_eq!(read.state, "working");
    assert!(!read.stuck && read.stuck_why.is_none());
    let on_it = read.worker.unwrap();
    assert_eq!(
        (
            on_it.service.as_str(),
            on_it.status.as_deref(),
            on_it.file.as_deref()
        ),
        ("tdarr", Some("Movie Finalizer (Audio)"), Some(on.as_str()))
    );
    let in_worker = read.in_worker.unwrap();
    assert_eq!(
        (in_worker.state.as_deref(), in_worker.words.as_deref()),
        (Some("working"), Some("Movie Finalizer (Audio)"))
    );
    assert_eq!(
        run_of(&busy[0], &open, &files).map(|r| r.id.as_str()),
        Some("bridge:tron")
    );
    // The filters by state know the run by the path it waits at.
    let live = Live {
        workers: busy.clone(),
        files: files.clone(),
        ..Live::default()
    };
    assert_eq!(live.busy_paths(), vec![on.clone(), TRON_QUEUE.to_string()]);

    // A worker that names another footprint, or none because it reports no job, leaves
    // the run waiting, whatever the name of its file: the run is stuck, and what the
    // worker's record says of its file stands.
    let mut other = busy.clone();
    other[0].worker.footprint = Some("another".to_string());
    let mut jobless = nodes.clone();
    for node in jobless.as_object_mut().unwrap().values_mut() {
        for entry in node["workers"].as_object_mut().unwrap().values_mut() {
            entry.as_object_mut().unwrap().remove("job");
        }
    }
    let jobless = live_workers(&jobless);
    assert_eq!(
        (jobless.len(), jobless[0].worker.footprint.as_deref()),
        (1, None)
    );
    for workers in [&other, &jobless] {
        let waiting = Reading {
            workers: workers.as_slice(),
            ..reading
        }
        .record(&run);
        assert_eq!(waiting.state, "staged");
        assert!(waiting.worker.is_none() && waiting.stuck);
        let in_worker = waiting.in_worker.unwrap();
        assert_eq!(
            (in_worker.state.as_deref(), in_worker.words.as_deref()),
            (Some("done"), Some("Transcode success"))
        );
        assert_eq!(run_of(&workers[0], &open, &files), None);
        let live = Live {
            workers: workers.clone(),
            files: files.clone(),
            ..Live::default()
        };
        assert_eq!(live.busy_paths(), vec![on.clone()]);
    }

    // The runs a busy worker may be on are asked about first, so the limit of questions
    // never costs the answer the record that joins them. The name only orders the
    // questions.
    let mut many: Vec<Run> = (0..FILES_ASKED + 5)
        .map(|n| {
            staged_at(
                &format!("old-{n}"),
                &format!("/media/processing/queue/movies/audio_4k/Old {n}/old {n}.mkv"),
            )
        })
        .collect();
    many.push(run.clone());
    worker.asked.lock().unwrap().clear();
    let files = live_files(&engines, &busy, &many).await;
    let asked = worker.asked.lock().unwrap().clone();
    assert_eq!(asked.len(), FILES_ASKED);
    assert_eq!(asked[0], TRON_QUEUE);
    assert_eq!(files.len(), 1, "the worker has a record of that file alone");
    // Without a worker that names a footprint the oldest runs are asked about first, and
    // the newest is past the limit.
    let nobody: Vec<LiveWorker> = Vec::new();
    for workers in [&jobless, &nobody] {
        worker.asked.lock().unwrap().clear();
        live_files(&engines, workers, &many).await;
        let asked = worker.asked.lock().unwrap().clone();
        assert_eq!(asked.len(), FILES_ASKED);
        assert!(!asked.iter().any(|path| path == TRON_QUEUE));
    }
}
