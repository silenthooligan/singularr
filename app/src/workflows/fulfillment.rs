//! - **The fulfillment** ([`pass`], every 15 s and at once on `NOTIFY native_requests`): the
//!   requests of viewers set to automatic approval approved ([`approve_automatic`]), each open
//!   request's state read from its parts (`requests::native::reading`), then each request whose
//!   search is due searched through the automatic search (`workflows::automatic::for_request`), as the
//!   fulfillment ([`FULFILLER`]), with the request's id on every search and grab. A request
//!   already listed by the media server is Available without a search.
//! - **A search asked for** stays asked for until its outcome is written: a request whose search
//!   is asked for and not taken yet is not read from its parts (its search says first what became
//!   of it), and a grab or an import that failed before its last search was taken is the past. A
//!   search that cannot start now (the fulfillment's runs all going on) is asked for again after
//!   [`RETRY_AFTER`], waking nothing; one taken with no outcome written (a restart, a failure) is
//!   taken again after [`SEARCH_STALE`].
//!
//! Search and settle approved requests. Only the workspace starts this worker.
use super::Runtime;
use super::automatic::{self as native_auto, RequestSearch};
use crate::acquire::wanted::aired;
use crate::catalog::defined;
use crate::catalog::model::TitleKind;
use crate::core::auth::Caller;
use crate::core::error::AppResult;
use crate::metadata::record::TitleRecord;
use crate::requests::model::RequestIntent;
use crate::requests::native::{self, Decision, NativeRow, Part, Refusal};
use chrono::Utc;
use futures::FutureExt;
use sqlx::postgres::PgListener;
use std::collections::BTreeSet;
use std::time::Duration;
use tokio::task::JoinHandle;

const TITLE_MAX: usize = 500;
/// The seasons a show's record lists.
pub(crate) fn listed_seasons(record: &TitleRecord) -> BTreeSet<i32> {
    record.seasons.iter().flatten().map(|s| s.number).collect()
}

/// A title as the catalog and the journal keep it: TMDB's, else the catalog's own, with no control
/// characters and at most [`TITLE_MAX`] characters. A title with nothing left is named by its
/// TMDB ID.
pub(crate) fn kept_title(title: &str, tmdb: i64) -> String {
    let title = singularr_sdk::read::plain_text(title, TITLE_MAX);
    if title.is_empty() {
        format!("TMDB {tmdb}")
    } else {
        title
    }
}

/// Who a request's own searches run as: the fulfillment, on the owner's behalf (the owner
/// approved the request, or set its viewer to automatic approval). Its journal entries name
/// the request.
pub const FULFILLER: &str = "requests";

/// Who writes a request's moves the fulfillment reads.
const ACTOR: &str = "requests:fulfillment";

/// How often the fulfillment runs when nothing wakes it.
const EVERY: Duration = Duration::from_secs(15);

/// The open requests one page reads, the searches a pass starts (as many runs as the fulfillment
/// may have going on), and the automatic approvals it makes.
const OPEN_PER_PAGE: i64 = 500;
const SEARCHES_PER_PASS: i64 = 10;
const AUTO_PER_PASS: i64 = 50;

/// How long a search that could not start waits before it is asked for again.
pub const RETRY_AFTER: Duration = Duration::from_secs(60);

/// How long after it was taken a search with no outcome written is taken again: one a restart or
/// a failure stopped. A request's run still going on in this process is joined, not run twice.
pub const SEARCH_STALE: Duration = Duration::from_secs(30 * 60);

fn fulfiller() -> Caller {
    Caller::Owner {
        email: FULFILLER.to_string(),
    }
}

/// What a pass did: the requests whose state moved, and the searches it started (each a task;
/// a caller that waits for them awaits the handles).
#[derive(Default)]
pub struct Passed {
    pub moved: usize,
    pub searches: Vec<JoinHandle<()>>,
}

/// A movie has one part without an episode. Resolve season records before
/// opening a transaction, including when Retry has to check the parts again.
pub(crate) type Episode = Option<(i32, i32)>;

pub(crate) async fn scopes(s: &impl Runtime, row: &NativeRow) -> Option<Vec<Episode>> {
    if row.library_id.is_none() {
        return Some(Vec::new());
    }
    if row.kind != "show" {
        return Some(vec![None]);
    }
    let mut out = Vec::new();
    let records = s.metadata().records(s.pool());
    // Do not settle on a truncated season page. A previously cached show
    // may be stale even when the smaller season response is fresh.
    use crate::metadata::{records as metadata, store as cache};
    records.title(TitleKind::Show, row.tmdb_id).await.ok()?;
    let key = metadata::localized(
        &metadata::title_path(TitleKind::Show, row.tmdb_id),
        &records.language,
    );
    let display = cache::get(s.pool(), &key).await.ok()??;
    let now = Utc::now();
    let body = display.body?;
    if !metadata::fresh_record(display.fetched_at, now) || body["id"].as_i64() != Some(row.tmdb_id)
    {
        return None;
    }
    let summary = body["seasons"].as_array()?;
    for season in &row.seasons {
        let checked = match records.checked_season(row.tmdb_id, *season).await {
            Ok(confirmed) => confirmed.record,
            Err(e) => {
                tracing::warn!(request=row.intent_id,error=%e,"a requested season could not be confirmed");
                return None;
            }
        };
        let mut matches = summary
            .iter()
            .filter(|r| r["season_number"].as_i64() == Some(i64::from(*season)));
        if matches.next()?["episode_count"].as_i64() != Some(i64::from(checked.total))
            || matches.next().is_some()
        {
            return None;
        }
        let numbers: Vec<_> = if let Some(number) = row.episode {
            let saved: Option<i64> =
                sqlx::query_scalar("SELECT episode_tmdb_id FROM request_intents WHERE id=$1")
                    .bind(row.intent_id)
                    .fetch_one(s.pool())
                    .await
                    .ok()?;
            if saved.is_none()
                || checked
                    .episodes
                    .iter()
                    .find(|e| e.number == number)
                    .and_then(|e| e.tmdb_episode_id)
                    != saved
            {
                return None;
            }
            vec![number]
        } else {
            checked
                .episodes
                .iter()
                .filter(|e| aired(e.air_date.as_deref(), now))
                .map(|e| e.number)
                .collect()
        };
        out.extend(numbers.into_iter().map(|number| Some((*season, number))));
    }
    Some(out)
}

pub(crate) async fn read_parts(
    conn: &mut sqlx::PgConnection,
    row: &NativeRow,
    scopes: &[Episode],
) -> Result<Vec<Part>, sqlx::Error> {
    let mut out = Vec::with_capacity(scopes.len());
    // Earlier seasons can already be complete when a viewer also requested
    // a future season. Its empty list must not disappear from the receipt.
    if row.kind == "show"
        && row
            .seasons
            .iter()
            .any(|s| !scopes.iter().flatten().any(|(n, _)| n == s))
    {
        out.push(Part::Waiting);
    }
    if let Some(library) = row.library_id.as_deref() {
        for episode in scopes {
            out.push(
                native::part(
                    &mut *conn,
                    library,
                    &row.kind,
                    row.tmdb_id,
                    *episode,
                    row.searched_at,
                    row.intent_id,
                )
                .await?,
            );
        }
    }
    Ok(out)
}

/// A missing season record leaves the request for the next pass.
async fn parts(s: &impl Runtime, row: &NativeRow) -> AppResult<Option<Vec<Part>>> {
    let Some(scopes) = scopes(s, row).await else {
        return Ok(None);
    };
    let mut conn = s.pool().acquire().await?;
    Ok(Some(read_parts(&mut conn, row, &scopes).await?))
}

/// Read one request's state from its parts and write it when it moved. Returns whether it moved.
pub(crate) async fn settle_one(s: &impl Runtime, row: &NativeRow) -> AppResult<bool> {
    let Some(parts) = parts(s, row).await? else {
        return Ok(false);
    };
    let (state, reason) = native::reading((&row.state, row.reason.as_deref()), &parts);
    Ok(native::settle(s.pool(), s.journal(), row, &state, reason.as_deref(), ACTOR).await?)
}

/// One pass of the fulfillment: the automatic approvals, every open request's state, then the
/// searches due.
pub async fn pass(s: &impl Runtime) -> AppResult<Passed> {
    let mut passed = Passed {
        moved: approve_automatic(s).await?,
        ..Passed::default()
    };
    let through = native::open_end(s.pool()).await?;
    let mut after = 0;
    while after < through {
        let rows = native::open(s.pool(), after, through, OPEN_PER_PAGE).await?;
        let Some(last) = rows.last() else { break };
        after = last.intent_id;
        for row in rows {
            if settle_one(s, &row).await? {
                passed.moved += 1;
            }
        }
    }
    for row in native::take_due(s.pool(), SEARCHES_PER_PASS, SEARCH_STALE).await? {
        let s = s.clone();
        passed.searches.push(tokio::spawn(async move {
            if let Err(e) = search(&s, &row).await {
                tracing::warn!(request = row.intent_id, error = %e, "a request's search failed");
            }
        }));
    }
    Ok(passed)
}

/// A request's search, taken (`taken`, as the take read it), and what came of it on the request
/// ([`finish`]). A request moved on meanwhile (downloading, importing, available) is not
/// searched, nor one the media server lists in full: Available. A search that cannot start now
/// is asked for again after [`RETRY_AFTER`].
async fn search(s: &impl Runtime, taken: &NativeRow) -> AppResult<()> {
    if !matches!(taken.state.as_str(), "approved" | "failed") {
        return finish(s, taken, None).await;
    }
    if let Some(parts) = parts(s, taken).await?
        && !parts.is_empty()
        && parts.iter().all(|p| *p == Part::Listed)
    {
        return finish(s, taken, None).await;
    }
    let library = match taken.library_id.as_deref() {
        Some(id) => {
            let mut conn = s.pool().acquire().await?;
            defined::read(&mut conn, id).await?
        }
        None => None,
    };
    let outcome = match library {
        None => Some(RequestSearch::Failed(
            "The library no longer exists".to_string(),
        )),
        Some(library) if taken.kind != library.definition.kind => Some(RequestSearch::Failed(
            "The library and request have different media types".into(),
        )),
        Some(library) => {
            let active = s.policy().current();
            let stale = match crate::requests::targets::pin(s.pool(), taken.intent_id).await? {
                None => !crate::requests::targets::legacy_hd(&library, &active),
                Some(pin) => {
                    !pin.current
                        || pin.id != library.id
                        || pin.revision != library.revision
                        || pin.profile_hash != active.hash
                        || pin.checked
                            && !super::request_targets::inspect(s, &fulfiller(), &library, true)
                                .await?
                                .ready
                }
            };
            if stale {
                Some(RequestSearch::Failed(
                    "The request destination must be checked before searching again.".to_string(),
                ))
            } else {
                native_auto::for_request(s, &fulfiller(), library, taken).await
            }
        }
    };
    let Some(outcome) = outcome else {
        native::ask_again(s.pool(), taken.intent_id, RETRY_AFTER).await?;
        return Ok(());
    };
    finish(s, taken, Some(outcome)).await
}

/// A search's end on its request, with the ask it answered no longer asked for: the request read
/// again and from its parts since the search was taken, with what the search left (a release not
/// taken leaves its reason on the Approved request, a failure fails it with why, a grab is read
/// from its parts). A request moved on meanwhile keeps its state.
async fn finish(
    s: &impl Runtime,
    taken: &NativeRow,
    outcome: Option<RequestSearch>,
) -> AppResult<()> {
    let now = {
        let mut conn = s.pool().acquire().await?;
        native::row(&mut conn, taken.intent_id).await?
    };
    let Some(now) = now else {
        return Ok(());
    };
    let (state, reason) = if matches!(now.state.as_str(), "approved" | "failed") {
        let stored = match outcome {
            Some(RequestSearch::NotTaken(why)) => {
                ("approved".to_string(), native::clean_reason(&why))
            }
            Some(RequestSearch::Failed(why)) => ("failed".to_string(), native::clean_reason(&why)),
            Some(RequestSearch::Sent) | None => (now.state.clone(), now.reason.clone()),
        };
        match parts(s, &now).await? {
            Some(parts) => native::reading((&stored.0, stored.1.as_deref()), &parts),
            None => stored,
        }
    } else {
        (now.state.clone(), now.reason.clone())
    };
    native::searched(
        s.pool(),
        s.journal(),
        &now,
        &state,
        reason.as_deref(),
        taken.search_asked_at,
        ACTOR,
    )
    .await?;
    Ok(())
}

/// What approval reads of a request's title before its transaction (TMDB may take seconds): the
/// record's name, year and ids, the seasons it lists, and for an episode request the episodes
/// its season lists.
pub(crate) async fn known(s: &impl Runtime, intent: &RequestIntent) -> AppResult<native::Record> {
    let kind = if intent.kind == "show" {
        TitleKind::Show
    } else {
        TitleKind::Movie
    };
    let records = s.metadata().records(s.pool());
    let record = records.title(kind, intent.tmdb_id).await?;
    let seasons: Vec<i32> = listed_seasons(&record).into_iter().collect();
    let (scope, episode) = native::scope_of(intent);
    let mut episode_id = None;
    let episodes = match (kind, episode, scope.as_slice()) {
        (TitleKind::Show, Some(number), [season]) if seasons.contains(season) => {
            let listed = records
                .checked_season(intent.tmdb_id, *season)
                .await?
                .record;
            episode_id = listed
                .episodes
                .iter()
                .find(|e| e.number == number)
                .and_then(|r| r.tmdb_episode_id);
            Some((*season, listed.episodes.iter().map(|e| e.number).collect()))
        }
        _ => None,
    };
    Ok(native::Record {
        episode_id,
        title: kept_title(&record.title, intent.tmdb_id),
        year: record.year,
        tvdb: record.tvdb,
        imdb: record.imdb.clone(),
        seasons,
        episodes,
    })
}

/// The requests of viewers set to automatic approval that wait for it ([`native::auto_due`]),
/// each approved as the owner's Approve approves it, its title's record read first. One the
/// record refuses (a season or an episode it does not list, too many seasons) is declined with
/// why; one whose record cannot be read now waits for the next pass. Returns how many were
/// decided.
pub async fn approve_automatic(s: &impl Runtime) -> AppResult<usize> {
    let mut decided = 0;
    let due = native::auto_due(s.pool(), AUTO_PER_PASS).await?;
    if !due.is_empty() {
        // Rotate deferred work too. A page full of stale profiles or unreadable
        // metadata cannot keep the next page from reaching the worker.
        sqlx::query(
            "UPDATE request_intents SET auto_checked_at=statement_timestamp() WHERE id=ANY($1)",
        )
        .bind(&due)
        .execute(s.pool())
        .await?;
    }
    for id in due {
        let Some(intent) = native::intent(s.pool(), id).await? else {
            continue;
        };
        let record = match known(s, &intent).await {
            Ok(record) => record,
            Err(e) => {
                tracing::warn!(request = id, error = %e,
                    "a request's title record could not be read: its automatic approval waits");
                continue;
            }
        };
        let policy = s.policy().current();
        let Ok(choice) = super::request_targets::approval(s, &fulfiller(), &intent, None).await?
        else {
            continue;
        };
        let mut tx = s.journal().begin(s.pool()).await?;
        let d = match native::approve_edition_in(
            &mut tx,
            id,
            native::AUTO,
            &record,
            None,
            choice.as_ref(),
        )
        .await?
        {
            Decision::Refused(r @ (Refusal::NotListed(_) | Refusal::TooMany)) => {
                let (_, why) = r.words();
                native::decline_in(&mut tx, id, &why, native::AUTO).await?
            }
            d => d,
        };
        if choice.is_some() && policy.hash != s.policy().current().hash {
            continue;
        }
        if matches!(d, Decision::Made(_)) && !native::automatic_authority(tx.conn(), id).await? {
            // Dropping the transaction also discards the monitoring changes and journal events.
            continue;
        }
        tx.commit().await?;
        decided += usize::from(matches!(d, Decision::Made(_)));
    }
    Ok(decided)
}

/// The fulfillment: a pass every [`EVERY`], and at once on each `NOTIFY native_requests` (an
/// approval, Search again). Stop it by aborting the handle.
pub fn spawn(s: impl Runtime) -> JoinHandle<()> {
    tokio::spawn(async move {
        let mut listener = listen(&s).await;
        loop {
            match pass(&s).await {
                Ok(p) if p.moved > 0 || !p.searches.is_empty() => {
                    tracing::info!(
                        moved = p.moved,
                        searches = p.searches.len(),
                        "the requests' fulfillment ran"
                    );
                }
                Ok(_) => {}
                Err(e) => tracing::warn!(error = %e, "the requests' fulfillment did not run"),
            }
            match listener.as_mut() {
                Some(l) => match tokio::time::timeout(EVERY, l.recv()).await {
                    Ok(Ok(_)) => {
                        // The pass that runs next answers every wake-up so far: those that came
                        // during this pass are taken off, so they start no pass of their own.
                        if let Err(e) = drain(l).await {
                            tracing::warn!(error = %e, "the requests' listener broke off");
                            listener = None;
                        }
                    }
                    Err(_) => {}
                    Ok(Err(e)) => {
                        tracing::warn!(error = %e, "the requests' listener broke off");
                        listener = None;
                    }
                },
                None => {
                    tokio::time::sleep(EVERY).await;
                    listener = listen(&s).await;
                }
            }
        }
    })
}

/// The wake-ups already come, taken off without waiting.
async fn drain(l: &mut PgListener) -> Result<(), sqlx::Error> {
    while let Some(n) = l.try_recv().now_or_never() {
        if n?.is_none() {
            break;
        }
    }
    Ok(())
}

async fn listen(s: &impl Runtime) -> Option<PgListener> {
    let mut l = PgListener::connect_with(s.pool()).await.ok()?;
    l.listen(native::CHANNEL).await.ok()?;
    Some(l)
}
