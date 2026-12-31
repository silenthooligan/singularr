//! The processing pass over a worker's ledger: whole or new reads, the runs stored and linked, a send to a flow.
use super::*;

/// The name of the pass, in jobs, metrics and the journal.
pub const PASS: &str = "processing";
/// Jobs asked of a service on an ordinary pass: its newest.
pub const RUNS_NEWEST: u32 = 60;
/// Jobs asked of a service when its whole list is read: as many as a service gives at once.
pub const RUNS_LIMIT: u32 = 2000;
/// How long a read of a service's whole list stands before the next one.
///
/// A service lists its jobs newest first by when they started, so the newest few hold every
/// new job and every change to a recent one, and a small service answers them in a fraction of
/// a second. Its whole list is megabytes that take it seconds to write, and it has other work
/// in those seconds. So the whole list is read when no whole read stands: the first pass fills
/// the table. After that it is read only this often. The whole read is what sees an older job
/// change: an open run that newer jobs pushed out of the newest few closes in the table at the
/// next whole read. This is also the longest such a run still reads as open.
pub const WHOLE_READ_EVERY: Duration = Duration::from_secs(30 * 60);
/// A stored run's `last_seen_at` moves at most this often, so a pass that finds nothing new
/// writes next to nothing.
pub(super) const SEEN_STEP_SECS: i64 = 600;
/// The files of open runs a worker is asked about for one live answer, at most: the oldest
/// runs first, since those are the ones that may be stuck.
pub const FILES_ASKED: usize = 60;
/// Questions about files that are with a worker at once.
pub(super) const FILES_AT_ONCE: usize = 8;
/// Pages of older jobs one whole read follows after a listing that came back full, at most.
pub const OLDER_PAGES: usize = 10;
/// Stored open runs a pass asks its service about by id, at most: the oldest first.
pub const OPEN_FOLLOWED: i64 = 400;
/// What a service is in the pipeline when it does the work itself.
pub(super) const WORKER: &str = "worker";

/// Which of a service's jobs a pass reads.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Read {
    /// The newest few: every ordinary pass.
    Newest,
    /// Every job the service lists.
    Whole,
}

impl Read {
    /// How many jobs the read asks for.
    pub fn limit(self) -> u32 {
        match self {
            Read::Newest => RUNS_NEWEST,
            Read::Whole => RUNS_LIMIT,
        }
    }
}

/// What a whole read left of a service's jobs.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Rest {
    /// Nothing: the read holds every job the service has.
    Nothing,
    /// The listing came back full, and the service gives no more than one listing.
    NotGiven,
    /// Jobs older than one whole read goes back to.
    Left,
    /// Reading on failed.
    Failed,
}

/// What one pass did.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PassReport {
    /// Which of the service's jobs were asked for.
    pub read: Read,
    /// Jobs the service listed.
    pub listed: usize,
    /// Jobs older than the listing, read page by page after a whole read that came back
    /// full.
    pub older: usize,
    /// What a whole read left unread.
    pub rest: Rest,
    /// Stored open runs the read did not carry, which the service gave when asked by id.
    pub followed: usize,
    pub added: usize,
    /// Stored runs written again: the service changed them, or their link moved.
    pub updated: usize,
    /// Jobs read (listed, and older) that are linked to a title.
    pub linked: usize,
    /// Jobs read that are open.
    pub open: usize,
}

impl PassReport {
    /// How many runs the pass read, counts only, for the pass's job: `1,019 runs` when it read
    /// the service's whole list, `60 newest runs` when it did not (a newest read; a whole read
    /// the service cut short or that goes no further back; a page that failed, which is said
    /// after the line), and the older open runs it followed by id.
    pub fn line(&self) -> String {
        let read = (self.listed + self.older) as i64;
        let mut line = match (self.read, self.rest) {
            (Read::Whole, Rest::Nothing) => units::counted(read, "run", "runs"),
            _ => units::counted(read, "newest run", "newest runs"),
        };
        if self.followed > 0 {
            line.push_str(&format!(
                ", {} older open",
                units::count(self.followed as i64)
            ));
        }
        line
    }
}

/// A pass that succeeded.
#[derive(Debug, Clone)]
pub struct Passed {
    /// For the engine state: the latency, the version and the counts.
    pub ok: PassOk,
    pub report: PassReport,
    /// What was read, in a line, for the pass's job.
    pub detail: String,
    /// What the service answers and the pass could not read all the same (a worker's own
    /// records, a bridge's older jobs or its jobs by id), in words.
    pub unread: Option<String>,
    /// A whole read that could not read what only a whole read reads, the service's own
    /// configuration: it does not stand, and the next pass makes it again.
    pub again: bool,
    /// The pass read the worker's libraries and flows: a whole read's, or a start's first pass.
    pub setup: bool,
    /// The runs this pass saw close: stored open, listed closed ([`journal_closed`]).
    pub closed: Vec<Run>,
}

/// What storing a list of jobs did.
#[derive(Debug, Clone, Default)]
pub(super) struct Stored {
    pub(super) added: usize,
    pub(super) updated: usize,
    pub(super) linked: usize,
    pub(super) open: usize,
    /// Runs that were stored open and are listed closed.
    pub(super) closed: Vec<Run>,
}

/// Jobs of one service into the table: each linked to the title whose folder its files lie
/// in, and written when it is new, or when the service or its link changed it. `folders` is
/// the catalog's title folders, read the first time they are needed and kept for the caller's
/// next list.
pub(super) async fn store_jobs(
    pool: &PgPool,
    integration: &str,
    jobs: &[ProcessorRun],
    folders: &mut Option<Folders>,
) -> Result<Stored, String> {
    let mut out = Stored::default();
    if jobs.is_empty() {
        return Ok(out);
    }
    if folders.is_none() {
        *folders = Some(Folders::new(
            catalog_store::title_folders(pool)
                .await
                .map_err(|e| e.to_string())?,
        ));
    }
    let Some(folders) = folders.as_ref() else {
        return Ok(out);
    };
    let named = named_titles(pool, jobs, folders)
        .await
        .map_err(|e| e.to_string())?;
    let now = Utc::now();
    let rows: Vec<(Run, String, &ProcessorRun)> = jobs
        .iter()
        .map(|job| {
            let run = Run::listed(integration, job, link(job, folders, &named), now);
            (run, fingerprint(job), job)
        })
        .collect();
    out.linked = rows.iter().filter(|(r, ..)| r.title_id.is_some()).count();
    out.open = rows.iter().filter(|(r, ..)| r.is_open()).count();
    let ids: Vec<String> = rows.iter().map(|(r, ..)| r.id.clone()).collect();
    let known: HashMap<String, store::Known> = store::known(pool, &ids)
        .await
        .map_err(|e| e.to_string())?
        .into_iter()
        .map(|k| (k.id.clone(), k))
        .collect();
    let stale = now - chrono::Duration::seconds(SEEN_STEP_SECS);
    let mut write: Vec<&(Run, String, &ProcessorRun)> = Vec::new();
    let mut seen: Vec<String> = Vec::new();
    for row in &rows {
        let (run, print, _) = row;
        match known.get(&run.id) {
            None => {
                out.added += 1;
                write.push(row);
            }
            Some(k)
                if k.fingerprint != *print
                    || k.title_id != run.title_id
                    || k.season_number != run.season
                    || k.episode_number != run.episode =>
            {
                out.updated += 1;
                if super::model::is_open(&k.state) && !run.is_open() {
                    out.closed.push(run.clone());
                }
                write.push(row);
            }
            Some(k) if k.last_seen_at < stale => seen.push(run.id.clone()),
            Some(_) => {}
        }
    }
    if !write.is_empty() || !seen.is_empty() {
        let stored = async {
            let mut tx = pool.begin().await?;
            for (run, print, job) in write {
                store::upsert(&mut tx, run, print, &job.raw).await?;
            }
            store::touch(&mut tx, &seen).await?;
            tx.commit().await
        };
        stored
            .await
            .map_err(|e: sqlx::Error| format!("the runs could not be stored: {e}"))?;
    }
    Ok(out)
}

/// One pass over one processing service: whether it answers, and the jobs `read` asks for
/// into the table; then, where the service can be asked for them, the jobs older than a
/// whole listing that came back full, and the stored open runs the read did not carry.
pub async fn pass(
    pool: &PgPool,
    processor: &Arc<dyn Processor>,
    read: Read,
) -> Result<Passed, String> {
    let started = Instant::now();
    let status = processor.status().await.map_err(|e| e.to_string())?;
    let status_at = Utc::now();
    // The status call is small: its round trip is the service's latency.
    let took = started.elapsed();
    let service = processor.id();
    // A worker's own records: its libraries and flows with the whole read, its totals with
    // every pass. A process that holds no libraries and flows of the service reads them with any
    // pass: a start within a whole read that stands has none. A service that answers and does
    // not give them is not down. What was read before stays. The pass says what it could not
    // read.
    let mut unread: Vec<String> = Vec::new();
    let mut again = false;
    let mut setup = false;
    if read == Read::Whole || processor.setup().is_none() {
        match processor.read_setup().await {
            Ok(()) => setup = processor.setup().is_some(),
            Err(e) => {
                again = true;
                unread.push(format!("Libraries and flows not read: {e}"));
            }
        }
    }
    if let Err(e) = processor.read_totals().await {
        unread.push(format!("Totals not read: {e}"));
    }
    if let Err(e) = processor.read_queue().await {
        unread.push(format!("Queue not read: {e}"));
    }
    let listed = processor
        .runs(read.limit())
        .await
        .map_err(|e| e.to_string())?;
    let mut folders: Option<Folders> = None;
    let stored = store_jobs(pool, service, &listed, &mut folders).await?;
    let mut report = PassReport {
        read,
        listed: listed.len(),
        older: 0,
        rest: Rest::Nothing,
        followed: 0,
        added: stored.added,
        updated: stored.updated,
        linked: stored.linked,
        open: stored.open,
    };
    let mut closed = stored.closed;
    // The jobs this pass read, by the service's ids of them.
    let mut carried: HashSet<String> = listed.iter().map(|j| j.job_id.clone()).collect();

    // A whole listing that came back full: the service has older jobs. It is asked for them
    // page by page from the oldest job of the listing on, until it says there is none.
    if read == Read::Whole && listed.len() >= RUNS_LIMIT as usize {
        report.rest = Rest::NotGiven;
        let mut before = listed.last().map(|j| j.job_id.clone());
        for _ in 0..OLDER_PAGES {
            let Some(at) = before.take() else {
                break;
            };
            match processor.jobs_before(&at, RUNS_LIMIT).await {
                // The service gives no more than its listing.
                Ok(None) => break,
                Err(e) => {
                    report.rest = Rest::Failed;
                    unread.push(format!("Older runs not read: {e}"));
                    break;
                }
                Ok(Some(page)) => {
                    let stored = store_jobs(pool, service, &page.jobs, &mut folders).await?;
                    report.older += page.jobs.len();
                    report.added += stored.added;
                    report.updated += stored.updated;
                    report.linked += stored.linked;
                    report.open += stored.open;
                    closed.extend(stored.closed);
                    carried.extend(page.jobs.iter().map(|j| j.job_id.clone()));
                    report.rest = match page.next {
                        None => Rest::Nothing,
                        Some(next) => {
                            // A page that names itself as the next would never end.
                            if next != at {
                                before = Some(next);
                            }
                            Rest::Left
                        }
                    };
                }
            }
        }
    }

    // The open runs the table holds that this read did not carry: the service is asked for
    // them by id, so a run that newer jobs pushed out of its listing closes within a pass.
    let open_ids = store::open_job_ids(pool, service, OPEN_FOLLOWED)
        .await
        .map_err(|e| e.to_string())?;
    let ask: Vec<String> = open_ids
        .into_iter()
        .filter(|id| !carried.contains(id))
        .collect();
    if !ask.is_empty() {
        match processor.jobs_by_id(&ask).await {
            // It cannot be asked by id: those runs wait for a whole read.
            Ok(None) => {}
            Ok(Some(found)) => {
                let stored = store_jobs(pool, service, &found.jobs, &mut folders).await?;
                report.followed = found.jobs.len();
                report.added += stored.added;
                report.updated += stored.updated;
                closed.extend(stored.closed);
                if !found.missing.is_empty() {
                    tracing::warn!(
                        service,
                        missing = found.missing.len(),
                        "the service has no job for stored open runs"
                    );
                }
            }
            Err(e) => unread.push(format!("Open runs not read: {e}")),
        }
    }
    if !unread.is_empty() {
        tracing::warn!(service, unread = %unread.join("; "), "the processing service did not give everything the pass reads");
    }
    if report.added + report.updated > 0 {
        tracing::info!(
            service,
            read = ?read,
            listed = report.listed,
            older = report.older,
            followed = report.followed,
            added = report.added,
            updated = report.updated,
            linked = report.linked,
            "processing runs updated"
        );
    }
    // What the pass counted, for the integration's line: the runs of a service that lists
    // jobs, as the table holds them now (the pass may have read the newest alone), and a
    // worker's nodes.
    let lists_jobs = processor.role() == "bridge" || report.listed > 0;
    let mut counts = serde_json::Map::new();
    if lists_jobs {
        let (runs, open) = store::totals(pool, service)
            .await
            .map_err(|e| e.to_string())?;
        counts.insert("runs".to_string(), json!(runs));
        counts.insert("runs_open".to_string(), json!(open));
    }
    if let Some(nodes) = &status.nodes {
        counts.insert("nodes".to_string(), json!(nodes.len()));
        counts.insert("nodes_observed_at".to_string(), json!(status_at));
        counts.insert(
            "workers_busy".to_string(),
            json!(nodes.iter().map(|n| n.busy).sum::<i64>()),
        );
    }
    let ok = PassOk {
        took,
        version: status.version,
        counts: serde_json::Value::Object(counts),
    };
    let mut detail = if lists_jobs {
        report.line()
    } else {
        ok.summary()
    };
    let unread = (!unread.is_empty()).then(|| unread.join("; "));
    if let Some(unread) = &unread {
        detail = format!("{detail}; {unread}");
    }
    Ok(Passed {
        ok,
        report,
        detail,
        unread,
        again,
        setup,
        closed,
    })
}

/// A file a service took.
#[derive(Debug, Clone, PartialEq)]
pub struct Handed {
    /// What the service runs, by its own id of it.
    pub mode: Option<String>,
    /// The service's id of the job it opened, when it says.
    pub job: Option<String>,
}

/// How handing a file to a flow ended.
#[derive(Debug, Clone, PartialEq)]
pub enum SendOutcome {
    Taken(Box<Handed>),
    /// The service takes no file on demand.
    NotOffered,
    /// No clear answer: the call went out and nothing says whether the service took the file.
    /// It may have: the next pass finds the job if it did. The call is not made again.
    Unanswered,
    /// The service said no.
    Refused {
        why: Refusal,
        /// Its reason, in its own word.
        reason: Option<String>,
        /// Its own words for it.
        detail: Option<String>,
        /// Its id of the job that has the file.
        job: Option<String>,
    },
}

/// Hand one file to one flow of a service: the one thing Singularr does to a processing
/// service, the call of a send's act (`super::sends`). The caller decides whether it may be asked
/// for (the owner, a title that is not protected). `core::outbound` lets the call through only
/// while the integration's access is `act`. An error says the file surely was not handed over
/// ([`EngineError::act_settled_no`]). Any other error of a service's send is no clear answer
/// ([`SendOutcome::Unanswered`]), whatever the service. The read that confirms a send stores its
/// run ([`store_runs`]). The act's confirmation journals it (`processing_sent`).
pub async fn send(
    processor: &Arc<dyn Processor>,
    path: &str,
    flow: &str,
) -> Result<SendOutcome, EngineError> {
    let answer = match processor.send(path, flow, SENDER).await {
        Ok(answer) => answer,
        Err(e) if !e.act_settled_no() => {
            tracing::warn!(service = processor.id(), error = %e, "a send got no clear answer");
            Sent::Unanswered
        }
        Err(e) => return Err(e),
    };
    Ok(match answer {
        Sent::Staged { mode, job, .. } => SendOutcome::Taken(Box::new(Handed { mode, job })),
        Sent::NotOffered => SendOutcome::NotOffered,
        Sent::Unanswered => SendOutcome::Unanswered,
        Sent::Refused {
            why,
            reason,
            detail,
            job,
        } => SendOutcome::Refused {
            why,
            reason,
            detail,
            job,
        },
    })
}

/// Store jobs a service gave, each linked to its title: the job of a send that a read found.
pub async fn store_runs(pool: &PgPool, service: &str, jobs: &[ProcessorRun]) -> Result<(), String> {
    let mut folders = None;
    store_jobs(pool, service, jobs, &mut folders)
        .await
        .map(|_| ())
}

/// Passes over one processing service at the times a caller gives. It keeps in memory when the
/// whole list was last read. The processing job keeps that time in the marker `ledger.whole_at`
/// ([`ProcessingJob`]). This reader serves tests that drive passes on a clock of their own.
pub struct Reader {
    pub(super) processor: Arc<dyn Processor>,
    pub(super) whole_at: Option<Instant>,
}

impl Reader {
    pub fn new(processor: Arc<dyn Processor>) -> Reader {
        Reader {
            processor,
            whole_at: None,
        }
    }

    /// Which read a pass that starts at `now` makes: the whole list when this reader never read
    /// it or the last whole read is [`WHOLE_READ_EVERY`] old, else the newest jobs.
    pub fn read_at(&self, now: Instant) -> Read {
        match self.whole_at {
            Some(at) if now.saturating_duration_since(at) < WHOLE_READ_EVERY => Read::Newest,
            _ => Read::Whole,
        }
    }

    /// One pass that starts at `now`. A whole read stands only when the pass succeeded and
    /// read what only a whole read reads, so one that failed, or could not read the service's
    /// own configuration, is made again by the next pass.
    pub async fn pass(&mut self, pool: &PgPool, now: Instant) -> Result<Passed, String> {
        let read = self.read_at(now);
        let passed = pass(pool, &self.processor, read).await?;
        if read == Read::Whole && !passed.again {
            self.whole_at = Some(now);
        }
        Ok(passed)
    }
}
