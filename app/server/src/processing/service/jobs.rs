//! The pass and the rules as jobs, and the journal's events of closed and stuck runs.
use super::*;

#[derive(Clone)]
pub struct ProcessingDeps {
    pub pool: PgPool,
    pub journal: Journal,
    pub engines: Arc<EngineSet>,
    pub interval: Duration,
    pub jitter: Duration,
    /// For the stuck threshold.
    pub settings: Arc<Settings>,
    /// The policy in force: the traits a processing rule can name.
    pub policy: crate::policy::PolicyHandle,
    /// The processing controller's flows folder (`SINGULARR_FLOWS`): the flows in force the
    /// setup pass compares with what Tdarr holds.
    pub flows: Option<String>,
    /// What starts the runs of the processing rules that name Singularr's flows: the API's, set
    /// once the API's state is made. Unset, such a rule queues nothing.
    pub starter: Starters,
}

/// The starter of the rules' runs, set once after the jobs are made.
pub type Starters = Arc<std::sync::OnceLock<Arc<dyn crate::processing::triggers::Starter>>>;

/// How often a service's open runs are looked at for ones that went stuck: after a pass, when the
/// marker `stuck.at` of the last look is this old or missing ([`ProcessingJob`]).
pub const STUCK_LOOK_EVERY: Duration = Duration::from_secs(300);
/// Open runs one look takes at most, the oldest first.
pub(super) const STUCK_LOOKED: i64 = 50;

/// The titles of these runs, by catalog id.
pub(super) async fn titles_of(
    pool: &PgPool,
    runs: &[&Run],
) -> Result<HashMap<i64, catalog_store::TitleRef>, sqlx::Error> {
    let mut ids: Vec<i64> = runs.iter().filter_map(|r| r.title_id).collect();
    ids.sort_unstable();
    ids.dedup();
    Ok(catalog_store::title_refs(pool, &ids)
        .await?
        .into_iter()
        .map(|t| (t.id, t))
        .collect())
}

/// A journal event about a run: on its title when it has one, else on the run itself. Its
/// actor is the service's pass.
pub(super) fn run_event(
    kind: &str,
    run: &Run,
    title: Option<&catalog_store::TitleRef>,
    flow_label: String,
) -> crate::core::journal::NewEvent {
    let file = run
        .source_path
        .as_deref()
        .or(run.result_path.as_deref())
        .map(file_name);
    let mut body = json!({
        "run": run.id,
        "service": run.integration,
        "flow": run.flow,
        "flow_label": flow_label,
        "state": run.state,
        "file": file,
        "title_id": run.title_id,
        "title": title.map(|t| t.title.clone()),
        "kind": title.map(|t| t.kind.clone()),
        "tmdb_id": title.and_then(|t| t.tmdb_id),
        "detail": run.detail,
        "saved": saved(run),
        "took": took(run),
    });
    if let (Some(season), Some(episode)) = (run.season, run.episode) {
        body["season"] = json!(season);
        body["episodes"] = json!([episode]);
    }
    let actor = format!("sync:{}", run.integration);
    match run.title_id {
        Some(id) => event(kind, "title", id, &actor, body),
        None => event(kind, "processing_run", &run.id, &actor, body),
    }
}

/// The journal's events for runs a pass saw close: `processing_finished` for a run that was
/// imported, `processing_failed` for one that failed or was refused. A run cleared or staged
/// again is no news. Returns how many were journaled.
pub async fn journal_closed(
    pool: &PgPool,
    journal: &Journal,
    processor: &Arc<dyn Processor>,
    runs: &[Run],
) -> Result<usize, sqlx::Error> {
    let news: Vec<(&Run, &str)> = runs
        .iter()
        .filter_map(|r| match r.state.as_str() {
            IMPORTED => Some((r, "processing_finished")),
            "failed" | "refused" => Some((r, "processing_failed")),
            _ => None,
        })
        .collect();
    if news.is_empty() {
        return Ok(0);
    }
    let runs: Vec<&Run> = news.iter().map(|(r, _)| *r).collect();
    let titles = titles_of(pool, &runs).await?;
    let events = news
        .iter()
        .map(|(run, kind)| {
            let title = run.title_id.and_then(|id| titles.get(&id));
            run_event(kind, run, title, processor.flow_label(&run.flow))
        })
        .collect::<Vec<_>>();
    let mut tx = journal.begin(pool).await?;
    let appended = tx.append(events).await?.len();
    tx.commit().await?;
    Ok(appended)
}

/// The open runs of one service that went stuck, each journaled once (`processing_stuck`).
/// Whether a worker is on a run is asked of the services now, as a page asks it; when one of
/// them does not answer, nothing is journaled, since a worker may be on it. Returns how many
/// were journaled.
pub async fn journal_stuck(
    deps: &ProcessingDeps,
    processor: &Arc<dyn Processor>,
) -> Result<usize, String> {
    let after = stuck_after(&deps.settings);
    let now = Utc::now();
    let candidates = store::stuck_candidates(&deps.pool, processor.id(), now - after, STUCK_LOOKED)
        .await
        .map_err(|e| e.to_string())?;
    if candidates.is_empty() {
        return Ok(0);
    }
    let live = live(&deps.engines).await;
    if !live.all_answered() {
        return Ok(0);
    }
    let files = live_files(&deps.engines, &live.workers, &candidates).await;
    let reading = Reading {
        engines: &deps.engines,
        workers: &live.workers,
        files: &files,
        asked_at: live.at,
        now,
        stuck_after: after,
    };
    let stuck: Vec<&Run> = candidates.iter().filter(|r| reading.is_stuck(r)).collect();
    if stuck.is_empty() {
        return Ok(0);
    }
    let titles = titles_of(&deps.pool, &stuck)
        .await
        .map_err(|e| e.to_string())?;
    let ids: Vec<String> = stuck.iter().map(|r| r.id.clone()).collect();
    let journaled: Result<usize, sqlx::Error> = async {
        let mut tx = deps.journal.begin(&deps.pool).await?;
        let marked = store::note_stuck(tx.conn(), &ids, now).await?;
        let events: Vec<crate::core::journal::NewEvent> = stuck
            .iter()
            .filter(|r| marked.contains(&r.id))
            .map(|r| {
                let title = r.title_id.and_then(|id| titles.get(&id));
                let mut e = run_event("processing_stuck", r, title, processor.flow_label(&r.flow));
                e.body["open_for"] = json!((now - r.created_at).num_seconds());
                e
            })
            .collect();
        let appended = tx.append(events).await?.len();
        tx.commit().await?;
        Ok(appended)
    }
    .await;
    journaled.map_err(|e| e.to_string())
}

/// The name of the processing rules' pass, in jobs and logs.
pub const RULES_PASS: &str = "processing-rules";

/// The kinds of the processing jobs: their handlers in the runtime.
pub const PROCESSING: &str = "processing.pass";
pub const RULES: &str = "processing.rules";

/// The key of the processing rules' schedule.
pub const RULES_JOB: &str = "singularr:processing-rules";

/// The marker of a processing service's last whole read: when it ended well.
pub const WHOLE_AT: &str = "ledger.whole_at";

/// The marker of a processing service's last look for stuck runs.
pub const STUCK_AT: &str = "stuck.at";

impl ProcessingDeps {
    /// The processing service a job reads.
    pub(super) fn processor(&self, cx: &Cx) -> Result<Arc<dyn Processor>, Failed> {
        let id = cx.job.integration.as_deref().unwrap_or_default();
        self.engines
            .processors
            .iter()
            .find(|p| p.id() == id)
            .cloned()
            .ok_or_else(|| {
                Failed::from(format!("no processing service `{id}` runs in this process"))
            })
    }
}

/// `processing.pass`: one pass over a processing service ([`pass`]): the whole list when its
/// marker (`ledger.whole_at`) is [`WHOLE_READ_EVERY`] old or missing, else the newest jobs. The
/// runs that closed go to the journal. After a pass that read the service, its open runs are
/// looked at for ones that went stuck ([`journal_stuck`]) when the marker `stuck.at` is
/// [`STUCK_LOOK_EVERY`] old or missing: the table is as fresh as a pass leaves it. The journal is
/// fenced by the run's lease. The pass row, the markers and the end of the job are one commit.
pub struct ProcessingJob(pub ProcessingDeps);

#[async_trait]
impl Handler for ProcessingJob {
    async fn run(&self, cx: Cx) -> Result<Done, Failed> {
        let deps = &self.0;
        let processor = deps.processor(&cx)?;
        let id = processor.id().to_string();
        let fenced = ProcessingDeps {
            journal: deps.journal.fenced(Arc::new(cx.lease.clone())),
            ..deps.clone()
        };
        let unread = |e: sqlx::Error| {
            Failed::from(format!("a marker of the service could not be read: {e}"))
        };
        let whole_at = claims::marked_at(&deps.pool, &id, WHOLE_AT)
            .await
            .map_err(unread)?;
        let stuck_at = claims::marked_at(&deps.pool, &id, STUCK_AT)
            .await
            .map_err(unread)?;
        let now = Utc::now();
        let stands = |at: Option<DateTime<Utc>>, every: Duration| {
            at.is_some_and(|at| chrono::Duration::from_std(every).is_ok_and(|e| now - at < e))
        };
        let read = if stands(whole_at, WHOLE_READ_EVERY) {
            Read::Newest
        } else {
            Read::Whole
        };
        let started = Instant::now();
        let mut passed = pass(&deps.pool, &processor, read).await;
        let mut markers = Vec::new();
        if passed.is_ok() {
            // The open sends this service's runs answer for: each confirmed by the run it opened.
            // A database error leaves them to the next pass. The pass runs with the sync alone.
            let outbox = super::sends::outbox(&deps.pool, &deps.journal, &deps.engines, true);
            match super::sends::confirm_by_runs(&outbox, &deps.pool, &id).await {
                Ok(0) => {}
                Ok(n) => {
                    tracing::info!(service = %id, confirmed = n, "sends confirmed by the service's runs")
                }
                Err(e) => {
                    tracing::warn!(service = %id, error = %e, "the sends were not confirmed: the next pass tries again")
                }
            }
        }
        if let Ok(p) = &mut passed {
            // What closed is news for the journal. The notification channels read it there.
            if let Err(e) = journal_closed(&deps.pool, &fenced.journal, &processor, &p.closed).await
            {
                tracing::error!(service = %id, error = %e, "runs that closed could not be journaled");
            }
            // A whole read stands only when it read what only a whole read reads.
            if read == Read::Whole && !p.again {
                markers.push(WHOLE_AT);
            }
            // The controller's flows against what Tdarr holds, as its setup was just read: after
            // a whole read, and after a start's first pass. The flows removed carry on leaving it.
            if p.setup {
                if let Err(e) = super::controller::look(
                    &deps.pool,
                    &fenced.journal,
                    &deps.settings,
                    deps.flows.as_deref(),
                    &processor,
                )
                .await
                {
                    tracing::warn!(service = %id, error = %e, "the controller's flows were not compared with the worker");
                }
                match super::controller::carry_removals(
                    &deps.pool,
                    &fenced.journal,
                    &deps.engines,
                    &processor,
                )
                .await
                {
                    Ok(0) => {}
                    Ok(n) => {
                        tracing::info!(service = %id, acts = n, "the removal of flows went on in the worker")
                    }
                    Err(e) => {
                        tracing::warn!(service = %id, error = %e, "the removal of flows did not go on: the next pass tries again")
                    }
                }
            }
            if !stands(stuck_at, STUCK_LOOK_EVERY) {
                match journal_stuck(&fenced, &processor).await {
                    Ok(n) => {
                        markers.push(STUCK_AT);
                        if n > 0 {
                            let stuck = units::counted(n as i64, "stuck run", "stuck runs");
                            p.detail = format!("{}; {stuck}", p.detail);
                        }
                    }
                    Err(e) => {
                        tracing::warn!(service = %id, error = %e, "stuck runs could not be looked for");
                        p.detail = format!("{}; Stuck runs not read: {e}", p.detail);
                    }
                }
            }
        }
        let detail = passed.as_ref().ok().map(|p| p.detail.clone());
        let outcome = passed.map(|p| p.ok);
        let run = PassRun {
            cx: &cx,
            journal: &fenced.journal,
            engine: &id,
            pass: PASS,
        };
        end_run(
            &deps.pool,
            &deps.engines,
            &run,
            started,
            outcome,
            detail,
            Last::Markers(markers),
        )
        .await
        .1
    }
}

/// `processing.rules`: the processing rules against every import since the last pass
/// ([`super::rules::import_pass`]), then the rules that work through a library
/// ([`super::rules::library_pass`]). The policy in force at its start holds for it. A rule
/// claims a file and enqueues its send in one commit: a file goes at most once, across a
/// restart, a lost lease or a lost answer. Its journal is fenced by the run's lease.
pub struct RulesJob(pub ProcessingDeps);

#[async_trait]
impl Handler for RulesJob {
    async fn run(&self, cx: Cx) -> Result<Done, Failed> {
        let deps = &self.0;
        let journal = deps.journal.fenced(Arc::new(cx.lease.clone()));
        // A saved profile takes effect at the next pass.
        let active = deps.policy.current();
        // The rules run with the sync alone.
        let outbox = super::sends::outbox(&deps.pool, &deps.journal, &deps.engines, true);
        // A manager tag a processing service names protects its titles once, before the rules.
        if let Err(e) =
            crate::processing::protections::read_ready_tags(&deps.pool, &deps.engines).await
        {
            tracing::warn!(error = %e, "the protecting tags were not read");
        }
        let starter = deps.starter.get().map(|s| s.as_ref());
        let imported = super::rules::import_pass_with(
            &deps.pool,
            &journal,
            &deps.engines,
            &active.policy,
            true,
            &outbox,
            starter,
        )
        .await;
        // The library rules have their turn even when the imports could not be read.
        let worked = super::rules::library_pass(
            &deps.pool,
            &journal,
            &deps.engines,
            &active.policy,
            true,
            &outbox,
            starter,
        )
        .await;
        match (imported, worked) {
            (Ok(p), Ok(l)) => Ok(Done::from(format!(
                "{}, {}, {} queued",
                units::counted(p.imports as i64, "import", "imports"),
                units::counted(p.logged as i64, "match", "matches"),
                units::count((p.sent + l.queued) as i64)
            ))),
            (Err(e), _) | (_, Err(e)) => {
                tracing::warn!(error = %e, "the processing rules pass failed");
                Err(Failed::from(e))
            }
        }
    }
}
