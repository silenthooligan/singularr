//! Flows by group and mode, a run's reports, and the run a worker is on.
use super::*;

/// One flow of one service, with its runs in numbers when it has any.
#[derive(Debug, Clone, PartialEq)]
pub struct FlowSummary {
    /// The integration id.
    pub service: String,
    pub flow: ProcessorFlow,
    pub stat: Option<FlowStat>,
}

/// What [`store::flow_stats`] groups by: for every mode of every flow of every configured
/// service, the integration, the mode, and the flow it belongs to.
pub fn flow_groups(engines: &EngineSet) -> (Vec<String>, Vec<String>, Vec<String>) {
    let mut out = (Vec::new(), Vec::new(), Vec::new());
    for p in &engines.processors {
        for flow in p.flows() {
            for mode in flow.modes {
                out.0.push(p.id().to_string());
                out.1.push(mode);
                out.2.push(flow.id.clone());
            }
        }
    }
    out
}

/// The flows of the configured services in the order a person chooses from, each with its
/// numbers; then the flows that runs name and no adapter offers (a mode that is not a flow, a
/// service that is not configured any more), with the id as the label.
pub fn flow_summaries(engines: &EngineSet, stats: Vec<FlowStat>) -> Vec<FlowSummary> {
    let mut stats: Vec<Option<FlowStat>> = stats.into_iter().map(Some).collect();
    let mut take = |service: &str, flow: &str| {
        stats
            .iter_mut()
            .find(|s| {
                s.as_ref()
                    .is_some_and(|s| s.integration == service && s.flow == flow)
            })
            .and_then(Option::take)
    };
    let mut out = Vec::new();
    for p in &engines.processors {
        for flow in p.flows() {
            out.push(FlowSummary {
                service: p.id().to_string(),
                stat: take(p.id(), &flow.id),
                flow,
            });
        }
    }
    for stat in stats.into_iter().flatten() {
        out.push(FlowSummary {
            service: stat.integration.clone(),
            flow: ProcessorFlow {
                id: stat.flow.clone(),
                label: stat.flow.clone(),
                about: None,
                tag: None,
                modes: vec![stat.flow.clone()],
                needs: None,
            },
            stat: Some(stat),
        });
    }
    out
}

/// The flows of a run that a `flow=` filter asks for: the word itself (a run's own flow), and
/// every mode of the flow it names. With `service`, only that service's flows are looked at.
pub fn flow_modes(engines: &EngineSet, service: Option<&str>, flow: &str) -> Vec<String> {
    let mut modes: Vec<String> = engines
        .processors
        .iter()
        .filter(|p| service.is_none_or(|s| p.id() == s))
        .flat_map(|p| p.flows())
        .filter(|f| f.id == flow)
        .flat_map(|f| f.modes)
        .collect();
    modes.push(flow.to_string());
    modes.sort();
    modes.dedup();
    modes
}

/// The reports a worker keeps of the jobs it ran on a run's file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RunReports {
    /// The integration id of the worker service.
    pub service: String,
    /// The worker's mark of the file, which its reports are filed under.
    pub footprint: String,
    /// Newest first.
    pub reports: Vec<WorkerReport>,
}

/// The reports of a run's file, asked of the worker whose library holds the run's queue path.
/// The file is known by its footprint: the one a busy worker on the run names, else the one
/// the worker's record of the file carries. `None` for a run that waits at no path, a path no
/// worker holds, a file the worker has no record of, and a worker that keeps no reports.
pub async fn run_reports(
    reading: &Reading<'_>,
    run: &Run,
) -> Result<Option<RunReports>, EngineError> {
    let Some(path) = queue_of(run) else {
        return Ok(None);
    };
    let busy = reading.worker_of(run);
    let service = match placed(reading.engines, path) {
        Some(p) => p.service,
        None => match busy {
            Some(w) => w.service.clone(),
            None => return Ok(None),
        },
    };
    let Some(worker) = reading.engines.processor(&service).cloned() else {
        return Ok(None);
    };
    let footprint = match busy
        .filter(|w| w.service == service)
        .and_then(|w| w.worker.footprint.clone())
    {
        Some(mark) => mark,
        None => match worker.file(path).await? {
            FileAnswer::Known(WorkerFile {
                footprint: Some(mark),
                ..
            }) => mark,
            _ => return Ok(None),
        },
    };
    Ok(worker.reports(&footprint).await?.map(|reports| RunReports {
        service,
        footprint,
        reports,
    }))
}

/// The run a worker is on: the newest staged run that waits where the worker works, or whose
/// file carries the footprint the worker names (`files`: what the workers' records said of
/// the files of open runs).
pub fn run_of<'r>(worker: &LiveWorker, open: &'r [Run], files: &[LiveFile]) -> Option<&'r Run> {
    open.iter()
        .filter(|run| worker_of(run, std::slice::from_ref(worker), files).is_some())
        .max_by(|a, b| {
            a.created_at
                .cmp(&b.created_at)
                .then_with(|| a.id.cmp(&b.id))
        })
}
