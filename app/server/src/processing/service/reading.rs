//! A run read in the product's words against what its worker holds.
use super::*;

/// What stored runs are read with: the adapters for the words of their flows and triggers,
/// what the workers are on now, what their records say of the files of open runs, the clock,
/// and the stuck threshold.
pub struct Reading<'a> {
    pub engines: &'a EngineSet,
    pub workers: &'a [LiveWorker],
    /// What the workers' own records say of the files of open runs, as last asked.
    pub files: &'a [LiveFile],
    /// When the workers were asked.
    pub asked_at: Option<DateTime<Utc>>,
    pub now: DateTime<Utc>,
    pub stuck_after: chrono::Duration,
}

impl Reading<'_> {
    /// The worker that is on a run: by the path the run waits at, or by the footprint of the
    /// worker's record of its file.
    pub fn worker_of(&self, run: &Run) -> Option<&LiveWorker> {
        worker_of(run, self.workers, self.files)
    }

    pub fn is_stuck(&self, run: &Run) -> bool {
        is_stuck(
            run,
            self.worker_of(run).is_some(),
            self.now,
            self.stuck_after,
        )
    }

    /// Where a run is in a worker's own records. The library and the flow come from the
    /// worker's configuration as it was last read, for any run with a queue path. Where the
    /// file stands is known for an open run alone: `working` when a worker is on it, else
    /// what the worker's record of the file said when it was asked. `None` without a worker,
    /// and when nothing is known.
    pub fn in_worker(&self, run: &Run, full: bool) -> Option<RunInWorker> {
        let path = queue_of(run)?;
        let busy = self.worker_of(run);
        let placed = placed(self.engines, path).or_else(|| {
            busy.map(|w| Placed {
                service: w.service.clone(),
                library: None,
                flow: None,
            })
        })?;
        let (mut state, mut words, mut checked_at, mut held_until) = (None, None, None, None);
        if let Some(w) = busy {
            state = Some("working");
            words = w.worker.status.clone();
            checked_at = self.asked_at;
        } else if run.is_open()
            && let Some(asked) = self
                .files
                .iter()
                .find(|f| f.service == placed.service && f.path == path)
        {
            checked_at = self.asked_at;
            match &asked.file {
                None => state = Some("absent"),
                Some(file) => {
                    words = file.words.clone();
                    // A file that still waits may be held back; one the worker is done with
                    // is not.
                    held_until = file
                        .hold_until
                        .filter(|until| *until > self.now)
                        .filter(|_| matches!(file.state, None | Some("queued")));
                    state = if held_until.is_some() {
                        Some("held")
                    } else {
                        file.state
                    };
                }
            }
        }
        if placed.library.is_none() && state.is_none() {
            return None;
        }
        Some(RunInWorker {
            service: placed.service,
            library: placed.library.map(|l| RunLibrary {
                id: l.id,
                name: l.name,
            }),
            flow: placed.flow.map(|f| RunFlow {
                id: f.id,
                name: f.name,
                about: f.about.filter(|_| full),
                steps: full.then_some(f.steps),
            }),
            state: state.map(str::to_string),
            words,
            checked_at,
            hold_until: held_until,
        })
    }

    /// The sentence and optional deadline for the same worker observation.
    pub fn stuck_status(&self, run: &Run) -> (Option<String>, Option<DateTime<Utc>>) {
        if self.is_stuck(run)
            && let Some(f) = self.in_worker(run, false)
        {
            return (
                stuck_why(f.state.as_deref(), f.words.as_deref(), f.hold_until),
                f.hold_until,
            );
        }
        (None, None)
    }

    /// The label of a run's flow: the name Singularr's own flow had at the run, else its adapter's
    /// words, or the flow's id as words when the run's service is not configured any more.
    pub fn flow_label(&self, run: &Run) -> String {
        if let Some(name) = run.flow_name.as_ref().filter(|_| run.controller) {
            return name.clone();
        }
        match self.engines.processor(&run.integration) {
            Some(p) => p.flow_label(&run.flow),
            None => id_words(&run.flow),
        }
    }

    /// A stored run as the pages show it. The episode is the one its file name reads as; the
    /// caller leaves it out for a run that is not linked to a show.
    pub fn record(&self, run: &Run) -> ProcessingRun {
        let worker = self.worker_of(run);
        let stuck = is_stuck(run, worker.is_some(), self.now, self.stuck_after);
        let facts = self.in_worker(run, false);
        let why = facts
            .as_ref()
            .filter(|_| stuck)
            .and_then(|f| stuck_why(f.state.as_deref(), f.words.as_deref(), f.hold_until));
        let trigger = match self.engines.processor(&run.integration) {
            _ if run.controller => own_trigger(&run.trigger),
            Some(p) => p.trigger(&run.trigger),
            None => TriggerWords {
                kind: "other",
                label: "An earlier service".to_string(),
            },
        };
        ProcessingRun {
            trial: run.trial,
            id: run.id.clone(),
            service: run.integration.clone(),
            flow: run.flow.clone(),
            flow_label: self.flow_label(run),
            trigger: RunTrigger {
                kind: trigger.kind.to_string(),
                label: trigger.label,
                raw: run.trigger.clone(),
            },
            state: shown_state(run, worker.is_some()).to_string(),
            at: run.created_at,
            updated: run.updated_at,
            finished: run.finished_at,
            took: took(run),
            episode: match (run.season, run.episode) {
                (Some(season), Some(number)) => Some(EpisodeRef { season, number }),
                _ => None,
            },
            source: run_file(run.source_path.as_deref(), run.source_size),
            output: run_file(run.output_path.as_deref(), run.output_size),
            result: run_file(run.result_path.as_deref(), run.result_size),
            saved: saved(run),
            replaced: run
                .replaced
                .iter()
                .map(|r| RunReplaced {
                    file: file_name(&r.path).to_string(),
                    path: r.path.clone(),
                    size: r.size,
                    still_there: r.still_there,
                })
                .collect(),
            detail: run.detail.clone(),
            stuck,
            worker: worker.map(run_worker),
            events: run
                .events
                .iter()
                .map(|e| RunEvent {
                    at: e.at,
                    event: e.event.clone(),
                    actor: e.actor.clone(),
                    note: e.note.clone(),
                })
                .collect(),
            in_worker: facts,
            stuck_why: why,
        }
    }
}

/// What started one of Singularr's own runs: a person, a rule, or a batch a person chose.
fn own_trigger(raw: &str) -> TriggerWords {
    let (kind, label) = match raw {
        crate::processing::runs::HAND => ("manual", "By hand"),
        crate::processing::runs::RULE => ("rule", "Rule"),
        "batch" => ("backlog", "Batch"),
        other => ("other", other),
    };
    TriggerWords {
        kind,
        label: label.to_string(),
    }
}

/// A flow's id as words, for a run whose service is gone: `uhd-audio` reads "UHD audio".
fn id_words(id: &str) -> String {
    const SHORT: [&str; 7] = ["hevc", "av1", "uhd", "hd", "sd", "hdr", "h264"];
    let words: Vec<String> = id
        .split(['-', '_', ' '])
        .filter(|w| !w.is_empty())
        .enumerate()
        .map(|(n, word)| {
            let lower = word.to_ascii_lowercase();
            if SHORT.contains(&lower.as_str()) {
                return lower.to_ascii_uppercase();
            }
            let mut letters = word.chars();
            match letters.next() {
                Some(first) if n == 0 => first.to_uppercase().chain(letters).collect(),
                _ => word.to_string(),
            }
        })
        .collect();
    words.join(" ")
}

#[cfg(test)]
mod tests {
    use super::id_words;

    #[test]
    fn a_flow_of_a_service_that_is_gone_reads_as_words() {
        for (id, words) in [
            ("hevc", "HEVC"),
            ("uhd-audio", "UHD audio"),
            ("downscale", "Downscale"),
            ("dual_audio", "Dual audio"),
            ("", ""),
        ] {
            assert_eq!(id_words(id), words, "{id}");
        }
    }
}
