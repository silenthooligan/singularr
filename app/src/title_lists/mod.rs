//! Titles a library managed here adds by itself from lists (#712), as Radarr's and Sonarr's import
//! lists do.
//!
//! - **The lists** ([`sources`]): the missing parts of the library's collections, a list of TMDB, or a
//!   public list. Each is read once or twice a day. One that does not answer keeps what it named.
//! - **What waits** ([`store::next`]): what a list names that no library, manager or media server
//!   holds, nobody chose on or off, no exclusion names and no rule removed.
//! - **Adding** ([`pass`]): the title is monitored in the library as if the owner had chosen it, at most
//!   the library's limit in 24 hours. The library's automatic search does the rest. A title is added by a
//!   list once: removed later, it stays away.
pub mod sources;
pub mod store;

use self::sources::COLLECTIONS;
use self::store::{ON, Waiting};
use crate::catalog::model::TitleKind;
use crate::catalog::store as catalog;
use crate::core::error::AppResult;
use crate::core::journal::event;
use crate::workflows::Runtime;
use crate::workflows::fulfillment::kept_title;
use chrono::Utc;
use serde_json::json;
use std::time::Duration;
use tokio::task::JoinHandle;

/// Who adds, as the journal keeps it.
pub const ACTOR: &str = "user:scheduled-lists";
const EVERY: Duration = Duration::from_secs(60);
/// Titles added in one pass of a library.
const AT_ONCE: i64 = 10;
/// Hours until a list is read again: the collections change with the library, once a day will do.
const COLLECTION_HOURS: i32 = 24;
const LIST_HOURS: i32 = 12;

pub const NO_PROFILE: &str = "No quality profile";
pub const NO_LIST: &str = "No list chosen";

#[derive(Debug, Default, PartialEq, Eq)]
pub struct Passed {
    pub read: usize,
    pub added: usize,
}

/// One pass over every library with lists. A library that fails does not stop the next.
pub async fn pass(s: &impl Runtime) -> AppResult<Passed> {
    let mut out = Passed::default();
    let libraries = store::active(s.pool()).await?;
    if libraries.is_empty() || crate::core::hold::held(s.pool()).await?.is_some() {
        return Ok(out);
    }
    for (library, kind) in libraries {
        let kind = if kind == "show" {
            TitleKind::Show
        } else {
            TitleKind::Movie
        };
        let problem = match one_library(s, &library, kind, &mut out).await {
            Ok(problem) => problem,
            Err(e) => {
                tracing::warn!(%library, error = %e, "a library's lists did not run");
                Some(crate::workflows::reason(e))
            }
        };
        store::passed(s.pool(), &library, problem.as_deref()).await?;
    }
    Ok(out)
}

/// Read the lists that are due, then add what waits, or say why nothing is added.
async fn one_library(
    s: &impl Runtime,
    library: &str,
    kind: TitleKind,
    out: &mut Passed,
) -> AppResult<Option<String>> {
    let lists = {
        let mut conn = s.pool().acquire().await?;
        store::lists(&mut conn, library).await?
    };
    if lists.is_empty() {
        return Ok(Some(NO_LIST.into()));
    }
    for list in lists.iter().filter(|l| l.due_at <= Utc::now()) {
        match sources::read(s, library, kind, &list.source).await {
            Ok(entries) => {
                let hours = if list.source == COLLECTIONS {
                    COLLECTION_HOURS
                } else {
                    LIST_HOURS
                };
                store::read_whole(s.pool(), list.id, &entries, hours).await?;
                out.read += 1;
            }
            Err(e) => {
                let why = crate::workflows::reason(e);
                tracing::warn!(%library, list = %list.source, error = %why, "a list was not read");
                store::unread(s.pool(), list.id, &why).await?;
            }
        }
    }
    // The settings as they are now: a list takes a while to read.
    let mut conn = s.pool().acquire().await?;
    let Some(saved) = store::read(&mut conn, library).await? else {
        return Ok(None);
    };
    drop(conn);
    if saved.mode != ON {
        return Ok(None);
    }
    let left = i64::from(saved.daily_limit) - store::added_today(s.pool(), library).await?;
    for title in store::next(s.pool(), library, kind.as_str(), left.clamp(0, AT_ONCE)).await? {
        match add(s, library, kind, &title).await? {
            None => out.added += 1,
            Some(why) if why == NO_PROFILE => return Ok(Some(why)),
            Some(why) => {
                let mut conn = s.pool().acquire().await?;
                store::noted(&mut conn, library, kind.as_str(), &title, Some(&why)).await?;
            }
        }
    }
    Ok(None)
}

/// Why a title does not meet what its list asks for, by TMDB's own numbers.
fn below(of: &Waiting, rating: Option<f64>, votes: Option<i64>) -> Option<String> {
    if let Some(least) = of.least_votes
        && votes.unwrap_or(0) < i64::from(least)
    {
        return Some(format!("Fewer than {least} votes"));
    }
    if let Some(least) = of.least_rating
        && rating.unwrap_or(0.) < f64::from(least)
    {
        return Some(format!("Rated below {least}"));
    }
    None
}

/// Monitor a title in the library, or say why not.
async fn add(
    s: &impl Runtime,
    library: &str,
    kind: TitleKind,
    of: &Waiting,
) -> AppResult<Option<String>> {
    // Read before the journal is held: TMDB may take seconds.
    let record = match s.metadata().records(s.pool()).title(kind, of.tmdb_id).await {
        Ok(record) => record,
        Err(e) => return Ok(Some(crate::workflows::reason(e))),
    };
    let tmdb = record.ratings.tmdb.as_ref();
    if let Some(why) = below(of, tmdb.map(|r| r.score), tmdb.and_then(|r| r.votes)) {
        return Ok(Some(why));
    }
    let title = kept_title(&record.title, of.tmdb_id);
    let mut tx = s.journal().begin(s.pool()).await?;
    catalog::lock_inventory(tx.conn()).await?;
    let ready = catalog::library_for_change(tx.conn(), library)
        .await?
        .filter(|l| {
            !l.archived
                && l.definition.kind == kind.as_str()
                && l.definition.choices.mode == crate::catalog::configuration::Mode::Native
        });
    let Some(ready) = ready else {
        return Ok(Some("The library changed".into()));
    };
    if ready.definition.choices.profile.is_none() {
        return Ok(Some(NO_PROFILE.into()));
    }
    if !store::still(tx.conn(), kind.as_str(), of.tmdb_id).await? {
        return Ok(Some("Chosen elsewhere meanwhile".into()));
    }
    let ids = catalog::titles_by_tmdb(tx.conn(), kind.as_str(), of.tmdb_id).await?;
    let mut events = Vec::new();
    let id = match ids.as_slice() {
        [id] => *id,
        [] => {
            let new = catalog::NewTitle {
                kind: kind.as_str(),
                tmdb: of.tmdb_id,
                tvdb: record.tvdb,
                imdb: record.imdb.as_deref(),
                title: &title,
                year: record.year,
            };
            let Some(made) = catalog::introduce_title(tx.conn(), &new).await? else {
                return Ok(Some(catalog::identity_conflict(tx.conn(), &new).await?));
            };
            if made.filled {
                events.push(event(
                    "title_updated",
                    "title",
                    made.id,
                    ACTOR,
                    json!({"title_id": made.id, "kind": kind.as_str(), "tmdb_id": of.tmdb_id,
                        "source": "list"}),
                ));
            }
            if made.added {
                events.push(event(
                    "title_added",
                    "title",
                    made.id,
                    ACTOR,
                    json!({"title_id": made.id, "kind": kind.as_str(), "tmdb_id": of.tmdb_id,
                        "tvdb_id": record.tvdb, "title": title, "year": record.year,
                        "library": library, "library_name": ready.definition.choices.display_name,
                        "source": "list", "list": of.list, "new_to_catalog": true}),
                ));
            }
            made.id
        }
        _ => return Ok(Some("Two titles have this TMDB ID".into())),
    };
    let choice = catalog::Choice {
        library,
        kind: kind.as_str(),
        tmdb: of.tmdb_id,
        season: None,
        episode: None,
        episode_tmdb_id: None,
        monitored: true,
    };
    if let Some(made) = catalog::set_monitoring(tx.conn(), &choice, ACTOR).await? {
        events.push(event(
            "monitoring_changed",
            "title",
            id,
            ACTOR,
            json!({"title_id": id, "kind": kind.as_str(), "tmdb_id": of.tmdb_id, "title": title,
                "library": library, "library_name": ready.definition.choices.display_name,
                "season": null, "episode": null, "episodes": [], "before": made.before,
                "after": true, "replaced": made.replaced, "list": of.list}),
        ));
    }
    store::noted(tx.conn(), library, kind.as_str(), of, None).await?;
    tx.append(events).await?;
    tx.commit().await?;
    Ok(None)
}

/// The passes, one every [`EVERY`]. Stop them by aborting the handle.
pub fn spawn(s: impl Runtime) -> JoinHandle<()> {
    tokio::spawn(async move {
        loop {
            match pass(&s).await {
                Ok(p) if p != Passed::default() => {
                    tracing::info!(read = p.read, added = p.added, "the title lists ran")
                }
                Ok(_) => {}
                Err(e) => tracing::warn!(error = %e, "the title lists did not run"),
            }
            tokio::time::sleep(EVERY).await;
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_title_needs_the_rating_and_votes_its_list_asks_for() {
        let of = |least_rating, least_votes| Waiting {
            tmdb_id: 1,
            title: "Fixture".into(),
            year: None,
            rating: None,
            votes: None,
            source: "trending".into(),
            list: "Trending".into(),
            least_rating,
            least_votes,
        };
        assert_eq!(below(&of(None, None), None, None), None);
        assert_eq!(below(&of(Some(6), Some(100)), Some(6.), Some(100)), None);
        assert!(below(&of(Some(6), None), Some(5.9), Some(100)).is_some());
        assert!(below(&of(Some(6), None), None, None).is_some());
        assert!(below(&of(None, Some(100)), Some(9.), Some(99)).is_some());
    }
}
