//! What the pages ask the managers and the media server for, on demand, through the read-only
//! ports (`engines`) and so through `core::outbound`. Each answer is kept in the page cache; a
//! manager that does not answer is left out of the answer, which is then kept a short time.

use super::cache::{
    CALENDAR_KEEP, Calendars, HISTORY_KEEP, ManagerList, ManagerWanted, PARTIAL_KEEP,
    SESSIONS_KEEP, WANTED_KEEP,
};
use crate::api::state::AppState;
use crate::engines::{HistoryEntry, ServerSession, WantedEntry, WantedPage};
use chrono::NaiveDate;
use futures::future::join_all;
use std::collections::HashSet;
use std::sync::Arc;
use std::time::Duration;

/// Records of each manager's history the pages read.
pub const HISTORY_LIMIT: u32 = 500;
/// Entries of each wanted list the pages read; the totals count them all.
pub const WANTED_LIMIT: u32 = 1000;

fn keep(full: Duration, all_answered: bool) -> Duration {
    if all_answered { full } else { PARTIAL_KEEP }
}

/// Every manager's newest history.
pub async fn history(state: &AppState) -> Arc<Vec<ManagerList<HistoryEntry>>> {
    state
        .pages
        .history
        .make(|| async {
            let asked = join_all(state.engines.arrs.iter().map(|arr| async move {
                let e = arr.engine();
                match arr.history(HISTORY_LIMIT).await {
                    Ok(entries) => Some(ManagerList {
                        engine: e.id.clone(),
                        kind: e.kind,
                        entries,
                    }),
                    Err(err) => {
                        tracing::warn!(engine = %e.id, error = %err, "the history could not be read");
                        None
                    }
                }
            }))
            .await;
            let all = asked.iter().all(Option::is_some);
            (
                asked.into_iter().flatten().collect(),
                keep(HISTORY_KEEP, all),
            )
        })
        .await
}

/// Every manager's two wanted lists.
pub async fn wanted(state: &AppState) -> Arc<Vec<ManagerWanted>> {
    state
        .pages
        .wanted
        .make(|| async {
            let asked = join_all(state.engines.arrs.iter().map(|arr| async move {
                let e = arr.engine();
                let (missing, cutoff) = tokio::join!(
                    arr.wanted(false, WANTED_LIMIT),
                    arr.wanted(true, WANTED_LIMIT)
                );
                match (missing, cutoff) {
                    (Ok(missing), Ok(cutoff)) => Some(ManagerWanted {
                        engine: e.id.clone(),
                        kind: e.kind,
                        missing,
                        cutoff,
                    }),
                    (Err(err), _) | (_, Err(err)) => {
                        tracing::warn!(engine = %e.id, error = %err, "the wanted lists could not be read");
                        None
                    }
                }
            }))
            .await;
            let all = asked.iter().all(Option::is_some);
            (
                asked.into_iter().flatten().collect(),
                keep(WANTED_KEEP, all),
            )
        })
        .await
}

/// A wanted list without the titles Singularr looks for itself. The manager's total counts
/// entries it did not send as well: they stay counted while it has titles of its own on the list.
fn theirs(engine: &str, page: &WantedPage, here: &HashSet<(String, i64)>) -> WantedPage {
    let entries: Vec<WantedEntry> = page
        .entries
        .iter()
        .filter(|e| !here.contains(&(engine.to_string(), e.engine_title_id)))
        .cloned()
        .collect();
    let total = if entries.is_empty() && !page.entries.is_empty() {
        0
    } else {
        page.total - (page.entries.len() - entries.len()) as i64
    };
    WantedPage { entries, total }
}

/// Every manager's two wanted lists, for the titles it looks for. A title a library of Singularr's
/// searches for is on that library's list, and no second time on the list of a manager that is
/// still connected.
pub async fn wanted_theirs(state: &AppState) -> Result<Vec<ManagerWanted>, sqlx::Error> {
    let lists = wanted(state).await;
    if lists.is_empty() {
        return Ok(Vec::new());
    }
    let here = super::own::searched_here(&state.pool).await?;
    Ok(lists
        .iter()
        .map(|w| ManagerWanted {
            engine: w.engine.clone(),
            kind: w.kind,
            missing: theirs(&w.engine, &w.missing, &here),
            cutoff: theirs(&w.engine, &w.cutoff, &here),
        })
        .collect())
}

/// How many titles and episodes are wanted.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct WantedTotal {
    /// Out, and not here.
    pub missing: i64,
    /// Here, in a lower quality than the profile wants.
    pub upgrades: i64,
}

impl WantedTotal {
    pub fn all(self) -> i64 {
        self.missing + self.upgrades
    }
}

/// How much is wanted: by the libraries Singularr manages, and on the managers' lists when they
/// answer within `wait`. `None` when nothing looks for titles, or a manager is slower: the lists
/// are read to the end in the background either way, so the next page has them.
pub async fn wanted_total(state: &AppState, wait: Duration) -> Option<WantedTotal> {
    let own = match super::own::wanted_total(&state.pool).await {
        Ok(own) => own,
        Err(err) => {
            tracing::warn!(error = %err, "the wanted titles could not be counted");
            None
        }
    };
    if state.engines.arrs.is_empty() {
        return own;
    }
    let s = state.clone();
    let task = tokio::spawn(async move { wanted_theirs(&s).await });
    let lists = match tokio::time::timeout(wait, task).await.ok()?.ok()? {
        Ok(lists) => lists,
        Err(err) => {
            tracing::warn!(error = %err, "the managers' wanted titles could not be counted");
            return None;
        }
    };
    let own = own.unwrap_or_default();
    Some(WantedTotal {
        missing: own.missing + lists.iter().map(|w| w.missing.total).sum::<i64>(),
        upgrades: own.upgrades + lists.iter().map(|w| w.cutoff.total).sum::<i64>(),
    })
}

/// Every manager's calendar over these days.
pub async fn calendars(state: &AppState, from: NaiveDate, to: NaiveDate) -> Arc<Calendars> {
    let slot = state.pages.calendar(from, to);
    slot.make(|| async {
        let asked = join_all(state.engines.arrs.iter().map(|arr| async move {
            let e = arr.engine();
            match arr.calendar(from, to).await {
                Ok(entries) => Some(ManagerList {
                    engine: e.id.clone(),
                    kind: e.kind,
                    entries,
                }),
                Err(err) => {
                    tracing::warn!(engine = %e.id, error = %err, "the calendar could not be read");
                    None
                }
            }
        }))
        .await;
        let all = asked.iter().all(Option::is_some);
        (
            asked.into_iter().flatten().collect(),
            keep(CALENDAR_KEEP, all),
        )
    })
    .await
}

/// What plays on the media servers now, server by server; `None` when none is configured. A
/// server that does not answer plays nothing as far as the page knows. It is asked again soon.
pub async fn sessions(state: &AppState) -> Arc<Option<Vec<ServerSession>>> {
    state
        .pages
        .sessions
        .make(|| async {
            let servers = &state.engines.media_servers;
            if servers.is_empty() {
                return (None, SESSIONS_KEEP);
            }
            let asked = join_all(servers.iter().map(|server| server.sessions())).await;
            let mut all = Vec::new();
            let mut keep = SESSIONS_KEEP;
            for (server, answer) in servers.iter().zip(asked) {
                match answer {
                    Ok(list) => all.extend(list),
                    Err(err) => {
                        tracing::warn!(server = server.id(), error = %err, "the sessions could not be read");
                        keep = PARTIAL_KEEP;
                    }
                }
            }
            (Some(all), keep)
        })
        .await
}
