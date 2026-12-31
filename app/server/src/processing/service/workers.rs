//! What the workers hold now: their files and workers, placed outputs, the wait before a run is stuck.
use super::*;

/// One processing service as it answers now, or why it does not.
#[derive(Debug, Clone, PartialEq)]
pub struct LiveService {
    /// The integration id.
    pub id: String,
    pub status: Result<ProcessorStatus, String>,
}

/// What the processing services say now: each one's state, what their workers are on, and
/// where the files of open runs stand in the workers' own records.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Live {
    pub services: Vec<LiveService>,
    pub workers: Vec<LiveWorker>,
    /// What the workers' own records say of the files of open runs ([`live_files`]).
    pub files: Vec<LiveFile>,
    /// When the services were asked. `None`: they were not.
    pub at: Option<DateTime<Utc>>,
}

impl Live {
    pub fn all_answered(&self) -> bool {
        self.services.iter().all(|s| s.status.is_ok())
    }

    /// The queue paths of the runs the workers are on: the paths the workers name, and the
    /// paths of the files whose records carry a footprint a busy worker names.
    pub fn busy_paths(&self) -> Vec<String> {
        let mut paths: Vec<String> = self
            .workers
            .iter()
            .filter_map(|w| w.worker.file.as_deref())
            .map(|f| f.trim().to_string())
            .collect();
        paths.extend(
            self.files
                .iter()
                .filter(|f| worker_by_footprint(f, &self.workers).is_some())
                .map(|f| f.path.clone()),
        );
        paths
    }
}

/// Ask every configured processing service how it is and what it works on, with GET. A
/// service that does not answer is in the answer with its error, and has no workers.
pub async fn live(engines: &EngineSet) -> Live {
    let asked = join_all(engines.processors.iter().map(|p| async move {
        let (status, workers) = tokio::join!(p.status(), p.workers());
        (p.id().to_string(), status, workers)
    }))
    .await;
    let mut out = Live {
        at: Some(Utc::now()),
        ..Live::default()
    };
    for (id, status, workers) in asked {
        let status = match (status, workers) {
            (Ok(status), Ok(workers)) => {
                out.workers
                    .extend(workers.into_iter().map(|worker| LiveWorker {
                        service: id.clone(),
                        worker,
                    }));
                Ok(status)
            }
            (Err(e), _) | (_, Err(e)) => {
                tracing::warn!(service = %id, error = %e, "the processing service did not answer");
                Err(e.to_string())
            }
        };
        out.services.push(LiveService { id, status });
    }
    out
}

/// Where a file that waits at a path belongs in the workers' own configuration.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Placed {
    /// The integration id of the worker service.
    pub service: String,
    /// The library whose folder the path lies below.
    pub library: Option<WorkerLibrary>,
    /// The flow that library runs. One the worker does not list is named by its id.
    pub flow: Option<WorkerFlow>,
}

/// The worker a file that waits at `path` is for, from the configuration the workers last
/// gave: the worker one of whose libraries has the longest folder the path lies below. When no
/// library holds the path and the installation has one worker, it is that worker's, with no
/// library. `None` without a worker, and with several when no library says which.
pub fn placed(engines: &EngineSet, path: &str) -> Option<Placed> {
    let workers: Vec<&Arc<dyn Processor>> = engines
        .processors
        .iter()
        .filter(|p| p.role() == WORKER)
        .collect();
    let mut best: Option<Placed> = None;
    for worker in &workers {
        let Some(setup) = worker.setup() else {
            continue;
        };
        let Some(library) = setup.library_of(path) else {
            continue;
        };
        let longer = best
            .as_ref()
            .and_then(|b| b.library.as_ref())
            .is_none_or(|held| library.folder.len() > held.folder.len());
        if longer {
            best = Some(Placed {
                service: worker.id().to_string(),
                flow: library.flow_id.as_deref().map(|id| {
                    setup.flow(id).cloned().unwrap_or_else(|| WorkerFlow {
                        id: id.to_string(),
                        name: id.to_string(),
                        about: None,
                        steps: Vec::new(),
                    })
                }),
                library: Some(library.clone()),
            });
        }
    }
    best.or_else(|| match workers.as_slice() {
        [only] => Some(Placed {
            service: only.id().to_string(),
            library: None,
            flow: None,
        }),
        _ => None,
    })
}

/// Ask the workers what their own records say of the files of open runs: one question for
/// each run that waits at a path no worker names (a run whose path a worker is on needs no
/// question), at most [`FILES_ASKED`]: first the runs a busy worker may be on, then the
/// oldest runs. A question that fails is left out, so nothing is known of that file.
pub async fn live_files(
    engines: &EngineSet,
    workers: &[LiveWorker],
    open: &[Run],
) -> Vec<LiveFile> {
    // A worker that runs a flow works on a copy of the file under the file's own name. The
    // runs whose file has the name of a file such a worker is on are asked about first, so
    // the limit never costs the answer the record that says whose run it is. The name only
    // orders the questions: the footprint in the record is what joins a run to a worker.
    let names: Vec<&str> = workers
        .iter()
        .filter(|w| w.worker.footprint.is_some())
        .filter_map(|w| w.worker.file.as_deref())
        .map(file_name)
        .collect();
    let (first, rest): (Vec<&Run>, Vec<&Run>) = open
        .iter()
        .filter(|r| r.is_open())
        .partition(|r| queue_of(r).is_some_and(|q| names.contains(&file_name(q))));
    let mut asks: Vec<(Arc<dyn Processor>, String)> = Vec::new();
    for run in first.into_iter().chain(rest) {
        if asks.len() >= FILES_ASKED {
            break;
        }
        let Some(path) = queue_of(run) else {
            continue;
        };
        if worker_of(run, workers, &[]).is_some() {
            continue;
        }
        let Some(worker) =
            placed(engines, path).and_then(|p| engines.processor(&p.service).cloned())
        else {
            continue;
        };
        if !asks
            .iter()
            .any(|(asked, at)| asked.id() == worker.id() && at == path)
        {
            asks.push((worker, path.to_string()));
        }
    }
    // A few questions at a time, so a long list of open runs does not land on the worker at
    // once.
    let mut answers: Vec<(String, String, Result<FileAnswer, EngineError>)> = Vec::new();
    for some in asks.chunks(FILES_AT_ONCE) {
        answers.extend(
            join_all(some.iter().map(|(worker, path)| async move {
                (
                    worker.id().to_string(),
                    path.clone(),
                    worker.file(path).await,
                )
            }))
            .await,
        );
    }
    answers
        .into_iter()
        .filter_map(|(service, path, answer)| match answer {
            Ok(FileAnswer::Known(file)) => Some(LiveFile {
                service,
                path,
                file: Some(file),
            }),
            Ok(FileAnswer::Absent) => Some(LiveFile {
                service,
                path,
                file: None,
            }),
            Ok(FileAnswer::NotOffered) => None,
            Err(e) => {
                tracing::warn!(service = %service, error = %e, "the worker's record of a file could not be read");
                None
            }
        })
        .collect()
}

/// The longest the stuck threshold is taken to be: ten years. A larger setting means never.
pub(super) const STUCK_AFTER_MAX: u64 = 315_360_000;

/// After how long an open run counts as stuck: the setting, or six hours.
pub fn stuck_after(settings: &Settings) -> chrono::Duration {
    let seconds = settings
        .value(STUCK_AFTER)
        .as_u64()
        .unwrap_or(STUCK_AFTER_DEFAULT)
        .min(STUCK_AFTER_MAX);
    chrono::Duration::seconds(seconds as i64)
}

/// A worker as a run or a page shows it.
pub fn run_worker(w: &LiveWorker) -> RunWorker {
    RunWorker {
        service: w.service.clone(),
        node: w.worker.node.clone(),
        file: w.worker.file.clone(),
        percent: w.worker.percent,
        fps: w.worker.fps,
        eta: w.worker.eta.clone(),
        status: w.worker.status.clone(),
        kind: w.worker.kind.clone(),
        started_at: w.worker.started_at,
    }
}

pub(super) fn run_file(path: Option<&str>, size: Option<i64>) -> Option<RunFile> {
    let path = path?;
    Some(RunFile {
        file: file_name(path).to_string(),
        path: path.to_string(),
        size,
    })
}
