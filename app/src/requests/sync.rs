//! The requests loop: every request on each Seerr site, every few minutes (one loop per site).
//!
//! A pass reads the site's whole request list, newest first, in pages with a short pause
//! between them; looks up the titles it has not seen (at most a few hundred a pass, each title
//! once, for both sites); links each request to the catalog title; and writes the difference
//! with one journal event per change, in one transaction. Each row is written under a
//! savepoint: a row the database refuses is counted with the unreadable entries, and the rest
//! commits.
//!
//! Every pass writes its additions and changes of status. A request the listing lacks is
//! removed only after a complete read: every page read, each with the site's total, the totals
//! the same, and as many entries as they say. A listing far shorter than what is stored, or one
//! with an entry that has no id, holds its removals until `diff::REPEATS` complete reads in a
//! row lack the same requests, `diff::HOLD_MINUTES` after holding began, or the owner applies
//! them ([`apply_held`]). An unreadable entry with its id keeps its request. The accounts pass
//! ([`users_pass`]) follows the same rules, and journals each account it removes.
//!
//! The first read of a site journals each request it finds with `first_read`: no notification
//! follows them. So does a later read for a request made before the last complete read began:
//! it was there for that read (the database refused it, a hold removed it, a short listing left
//! it out). An incomplete read may have missed a request made before it, and leaves that time
//! as it was. A request Seerr approved and made available between two reads is journaled as
//! both.

use super::diff::{Change, Held, RequestFacts, StoredRequest, diff, hold, short};
use super::intents::VIEWER_WAIT;
use super::rules;
use super::store::{self, MediaWrite};
use crate::catalog::model::TitleKind;
use crate::catalog::store::{self as catalog_store, TitleLink};
use crate::core::journal::{Journal, NewEvent, event};
use crate::core::outbound::OutboundError;
use crate::core::runtime::{Cx, Done, Failed, Handler};
use crate::core::store::lock_timed_out;
use crate::core::units;
use crate::engines::model::DiscoverList;
use crate::engines::service::PassOk;
use crate::engines::{DiscoverEntry, EngineError, RequestSite, SiteRequest, SiteUser};
use crate::metadata::service::ProviderSet;
use async_trait::async_trait;
use chrono::{DateTime, SubsecRound, Utc};
use serde_json::{Value, json};
use singularr_sdk::read::plain_text;
use sqlx::PgPool;
use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use std::time::{Duration, Instant};

/// The most pages one pass reads (50,000 requests at the default page size).
const MAX_PAGES: u32 = 500;
const PAGE_PAUSE: Duration = Duration::from_millis(200);
/// How much earlier than the last complete read a request must be dated to count as one that
/// read listed: Seerr's clock and this one may differ a little. The limit of the rule: it compares
/// two clocks, so a Seerr whose clock runs more than this behind Singularr's leaves a new request
/// made within that lag after a read untold (journaled as a first read; no channel hears of it).
/// If that ever matters, the highest Seerr id complete reads listed (ids only grow) tells a new
/// request from one listed again without clocks.
const CLOCKS_DIFFER_SECONDS: i64 = 60;

/// How a pass reads a site.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PassConfig {
    /// Requests asked for per page.
    pub page_size: u32,
    /// Titles looked up per pass. The first passes after a fresh start fill the cache over a
    /// few runs instead of asking Seerr about every title at once.
    pub lookups: usize,
}

impl Default for PassConfig {
    fn default() -> Self {
        PassConfig {
            page_size: 100,
            lookups: 250,
        }
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct RequestReport {
    pub listed: usize,
    pub added: usize,
    pub status_changed: usize,
    pub updated: usize,
    pub removed: usize,
    pub lookups: usize,
    pub lookups_failed: usize,
    /// The pass removed less than its listing lacks: the read was not complete, or the
    /// removals are on hold.
    pub removals_held: bool,
    /// Requests the listing lacks whose removal is on hold after this pass.
    pub held: usize,
    /// Entries of the listing that could not be read, and rows the database refused.
    pub unreadable: usize,
    pub events: usize,
    /// A complete read can establish the site's baseline even before a target
    /// is set. Count an approval once across approval and availability events.
    pub(crate) approval_checks: Option<ApprovalChecks>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct ApprovalChecks {
    pub initial: bool,
    pub previews: usize,
}

/// What one read of a site's list says of itself.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Listing {
    /// Every page was read, each carried the site's total, the totals agree, and the entries
    /// read (readable or not) are as many as they say.
    pub complete: bool,
    /// Entries that could not be read.
    pub unreadable: usize,
    /// The ids of the unreadable entries that carry one: requests the site still holds.
    pub unreadable_ids: Vec<i64>,
    /// When the read began, before its first page: a request made later may be missing from it.
    pub began: DateTime<Utc>,
    /// An update time alone or a repeated id cannot establish a new approval.
    pub uncertain_approvals: HashSet<i64>,
}

impl Listing {
    /// Unreadable entries without an id: a request the listing lacks may be one of them.
    pub fn anonymous(&self) -> usize {
        self.unreadable.saturating_sub(self.unreadable_ids.len())
    }
}

fn link(r: &SiteRequest, links: &[TitleLink]) -> Option<i64> {
    let kind = r.kind.as_str();
    let by = |pick: fn(&TitleLink) -> Option<i64>, id: Option<i64>| {
        id.and_then(|id| links.iter().find(|l| l.kind == kind && pick(l) == Some(id)))
    };
    by(|l| l.tmdb_id, r.tmdb_id)
        .or_else(|| by(|l| l.tvdb_id, r.tvdb_id))
        .map(|l| l.id)
}

fn facts(site: &str, r: &SiteRequest, links: &[TitleLink]) -> RequestFacts {
    RequestFacts {
        site: site.to_string(),
        seerr_id: r.seerr_id,
        kind: r.kind.as_str().to_string(),
        tmdb_id: r.tmdb_id,
        tvdb_id: r.tvdb_id,
        is_4k: r.is_4k,
        request_status: rules::request_status(r.request_status).to_string(),
        media_status: rules::media_status(r.media_status).to_string(),
        status: rules::status_word(r.request_status, r.media_status).to_string(),
        requested_by: r.requested_by.clone(),
        requested_by_id: r.requested_by_id,
        // The database keeps microseconds; a finer time would read back as a change.
        requested_at: r.created_at.trunc_subsecs(6),
        seerr_updated_at: r.updated_at.map(|t| t.trunc_subsecs(6)),
        seasons: r.seasons.clone(),
        title_id: link(r, links),
    }
}

fn body(f: &RequestFacts, title: Option<&str>) -> Value {
    json!({
        "site": f.site,
        "seerr_id": f.seerr_id,
        "kind": f.kind,
        "title": title,
        "tmdb_id": f.tmdb_id,
        "title_id": f.title_id,
        "requested_by": f.requested_by,
        "status": f.status,
        "is_4k": f.is_4k,
        "seasons": f.seasons,
    })
}

/// Look up the titles of these requests that are not in the cache yet, at most `limit`.
/// Returns the lookups made and the ones that failed. A title the database refuses is
/// counted as failed.
async fn look_up(
    pool: &PgPool,
    site: &Arc<dyn RequestSite>,
    listed: &[SiteRequest],
    limit: usize,
) -> Result<(usize, usize), String> {
    let known: HashSet<(String, i64)> = store::known_media(pool)
        .await
        .map_err(|e| e.to_string())?
        .into_iter()
        .collect();
    let mut wanted: Vec<(TitleKind, i64)> = Vec::new();
    for r in listed {
        if let Some(tmdb) = r.tmdb_id {
            let key = (r.kind, tmdb);
            if !known.contains(&(r.kind.as_str().to_string(), tmdb)) && !wanted.contains(&key) {
                wanted.push(key);
            }
        }
    }
    let (mut made, mut failed, mut unreachable) = (0usize, 0usize, 0usize);
    for (kind, tmdb) in wanted.into_iter().take(limit) {
        let write = match site.media(kind, tmdb).await {
            Ok(Some(m)) => {
                store::upsert_media(
                    pool,
                    kind.as_str(),
                    tmdb,
                    &MediaWrite {
                        title: Some(&m.title),
                        year: m.year,
                        poster_path: m.poster_path.as_deref(),
                        backdrop_path: m.backdrop_path.as_deref(),
                        tvdb_id: m.tvdb_id,
                        error: None,
                    },
                )
                .await
            }
            Ok(None) => {
                failed += 1;
                store::upsert_media(
                    pool,
                    kind.as_str(),
                    tmdb,
                    &MediaWrite {
                        error: Some("the site does not know this title"),
                        ..MediaWrite::default()
                    },
                )
                .await
            }
            // The site's calls pause after repeated failures: the rest waits for the next pass.
            // Its ratings reads keep a pause of their own, which stops none of these.
            Err(EngineError::Outbound(OutboundError::CircuitOpen { .. })) => break,
            Err(EngineError::Outbound(OutboundError::Transport { .. })) => {
                // The site stopped answering: the rest waits for the next pass.
                unreachable += 1;
                if unreachable >= 3 {
                    break;
                }
                continue;
            }
            Err(e) => {
                failed += 1;
                let message = plain_text(&e.to_string(), 300);
                store::upsert_media(
                    pool,
                    kind.as_str(),
                    tmdb,
                    &MediaWrite {
                        error: Some(&message),
                        ..MediaWrite::default()
                    },
                )
                .await
            }
        };
        match write {
            Ok(()) => made += 1,
            Err(e) if store::refused(&e) => {
                tracing::warn!(tmdb, error = %e, "a title the database refused is skipped");
                failed += 1;
            }
            Err(e) => return Err(e.to_string()),
        }
    }
    Ok((made, failed))
}

/// Whether the totals the pages of a whole read carried make it complete: every page carried
/// one, they agree, and the entries read are as many as they say.
fn totals_agree(totals: &[Option<i64>], entries: usize) -> bool {
    let Some(Some(total)) = totals.first() else {
        return false;
    };
    totals.iter().all(|t| *t == Some(*total)) && i64::try_from(entries).is_ok_and(|n| n == *total)
}

/// What an incomplete read leaves on hold: what it saw again is no longer held. Its count of
/// reads and its times stand: an incomplete read neither confirms nor contradicts a complete one,
/// and the rows still held were lacked together since the same time.
fn seen_again(mut held: Held, seen: &HashSet<i64>) -> Held {
    held.ids.retain(|id| !seen.contains(id));
    if held.ids.is_empty() {
        Held::default()
    } else {
        held
    }
}

/// Read every page of a site's request list: the requests, and what the read says of itself.
async fn read_requests(
    site: &Arc<dyn RequestSite>,
    page_size: u32,
) -> Result<(Vec<SiteRequest>, Listing), EngineError> {
    let page_size = page_size.max(1);
    let mut listing = Listing {
        began: Utc::now(),
        ..Listing::default()
    };
    let mut listed = Vec::new();
    let (mut totals, mut whole, mut skip) = (Vec::new(), false, 0u32);
    for page in 0..MAX_PAGES {
        if page > 0 {
            tokio::time::sleep(PAGE_PAUSE).await;
        }
        let got = site.requests(page_size, skip).await?;
        totals.push(got.total);
        let on_page = got.requests.len() + got.unreadable;
        listing.unreadable += got.unreadable;
        listing.unreadable_ids.extend(got.unreadable_ids);
        listed.extend(got.requests);
        skip = skip.saturating_add(page_size);
        // Without its total a page cannot say it was the last: a short page does.
        if on_page < page_size as usize || got.total.is_some_and(|t| i64::from(skip) >= t) {
            whole = true;
            break;
        }
    }
    // A request listed twice (a new one pushed the list down while it was read) counts once.
    let mut seen = HashSet::new();
    listed.retain(|r: &SiteRequest| {
        let first = seen.insert(r.seerr_id);
        if !first || !r.creation_reported {
            listing.uncertain_approvals.insert(r.seerr_id);
        }
        first
    });
    listing.complete = whole && totals_agree(&totals, listed.len() + listing.unreadable);
    Ok((listed, listing))
}

mod uhd;

/// One pass over one site without optional approval previews.
pub async fn requests_pass(
    pool: &PgPool,
    journal: &Journal,
    site: &Arc<dyn RequestSite>,
    config: PassConfig,
) -> Result<(PassOk, RequestReport), String> {
    requests_pass_with_settings(pool, journal, site, config, None).await
}

pub(crate) async fn requests_pass_with_settings(
    pool: &PgPool,
    journal: &Journal,
    site: &Arc<dyn RequestSite>,
    config: PassConfig,
    settings: Option<&crate::settings::Settings>,
) -> Result<(PassOk, RequestReport), String> {
    let started = Instant::now();
    let info = site.status().await.map_err(|e| e.to_string())?;
    // The status call is small and constant: its round trip is the site's latency.
    let latency = started.elapsed();
    let count = site.count().await.map_err(|e| e.to_string())?;
    let (listed, listing) = read_requests(site, config.page_size)
        .await
        .map_err(|e| e.to_string())?;

    let (lookups, lookups_failed) = look_up(pool, site, &listed, config.lookups).await?;

    let tmdb_ids: Vec<i64> = listed.iter().filter_map(|r| r.tmdb_id).collect();
    let tvdb_ids: Vec<i64> = listed
        .iter()
        .filter(|r| r.kind == TitleKind::Show)
        .filter_map(|r| r.tvdb_id)
        .collect();
    let links = catalog_store::title_links(pool, &tmdb_ids, &tvdb_ids)
        .await
        .map_err(|e| e.to_string())?;
    let titles: HashMap<(String, i64), String> = store::media_titles(pool, &tmdb_ids)
        .await
        .map_err(|e| e.to_string())?
        .into_iter()
        .filter_map(|(kind, tmdb, title)| title.map(|t| ((kind, tmdb), t)))
        .collect();
    let incoming: Vec<RequestFacts> = listed
        .iter()
        .map(|r| facts(site.site(), r, &links))
        .collect();

    use crate::catalog::movie_imports::{APPROVAL, approval_target};
    let target = if let Some(s) = settings
        && listing.complete
        && listing.unreadable == 0
    {
        let saved = s
            .fresh_instance_value(pool, APPROVAL)
            .await
            .map_err(|e| e.to_string())?;
        approval_target(s.config(), &saved).ok().flatten()
    } else {
        None
    };
    let mut report = apply_observed(
        pool,
        journal,
        site.id(),
        site.site(),
        &incoming,
        &listing,
        Observed {
            titles: &titles,
            target: target.as_ref(),
        },
    )
    .await
    .map_err(|e| e.to_string())?;
    report.lookups = lookups;
    report.lookups_failed = lookups_failed;
    if report.changed() || report.held > 0 || report.unreadable > 0 {
        tracing::info!(
            site = site.id(),
            added = report.added,
            status_changed = report.status_changed,
            removed = report.removed,
            removals_on_hold = report.held,
            unreadable = report.unreadable,
            "requests updated"
        );
    }
    let unknown = store::unknown_titles(pool).await.unwrap_or(0);
    Ok((
        PassOk {
            took: latency,
            version: info.version,
            counts: json!({
                "requests": report.listed,
                "requests_on_site": count.total,
                "pending_on_site": count.pending,
                "unreadable": report.unreadable,
                "removals_on_hold": report.held,
                // Include partial pages and stale listings even when no
                // individual row was unreadable or held for removal.
                "incomplete_request_reads": u8::from(report.approval_checks.is_none()),
                "titles_looked_up": lookups,
                "titles_waiting": unknown,
            }),
        },
        report,
    ))
}

impl RequestReport {
    pub fn changed(&self) -> bool {
        self.added + self.status_changed + self.updated + self.removed > 0
    }

    /// The job's line: what the pass counted, then the entries it could not read and the
    /// removals on hold (`600 requests, 12 pending, 900 removals on hold`).
    pub fn line(&self, ok: &PassOk) -> String {
        let mut line = ok.summary();
        if self.unreadable > 0 {
            line.push_str(&format!(
                ", {} unreadable",
                units::count(self.unreadable as i64)
            ));
        }
        if self.held > 0 {
            line.push_str(&format!(
                ", {}",
                units::counted(self.held as i64, "removal on hold", "removals on hold")
            ));
        }
        line
    }
}

/// When the last complete read of a pass began, after a read begun at `began`: an incomplete read
/// may have missed a row made before it began, so it leaves the time of the read before it. A
/// first read sets it, complete or not.
fn last_complete(
    before: Option<DateTime<Utc>>,
    began: DateTime<Utc>,
    complete: bool,
) -> DateTime<Utc> {
    match before {
        Some(at) if !complete || at >= began => at,
        _ => began,
    }
}

/// Write what one site lists now, with one journal event per new, moved or removed request,
/// and decide on the stored requests the listing lacks (the module's rules).
pub async fn apply(
    pool: &PgPool,
    journal: &Journal,
    engine: &str,
    site: &str,
    incoming: &[RequestFacts],
    listing: &Listing,
    titles: &HashMap<(String, i64), String>,
) -> Result<RequestReport, sqlx::Error> {
    apply_observed(
        pool,
        journal,
        engine,
        site,
        incoming,
        listing,
        Observed {
            titles,
            target: None,
        },
    )
    .await
}

struct Observed<'a> {
    titles: &'a HashMap<(String, i64), String>,
    target: Option<&'a crate::catalog::movie_imports::ApprovalTarget>,
}

async fn apply_observed(
    pool: &PgPool,
    journal: &Journal,
    engine: &str,
    site: &str,
    incoming: &[RequestFacts],
    listing: &Listing,
    observed: Observed<'_>,
) -> Result<RequestReport, sqlx::Error> {
    let Observed { titles, target } = observed;
    let actor = format!("sync:{engine}");
    let title_of = |f: &RequestFacts| {
        f.tmdb_id
            .and_then(|t| titles.get(&(f.kind.clone(), t)))
            .map(String::as_str)
    };
    let mut tx = journal.begin(pool).await?;
    let read = store::site_read(tx.conn(), site, store::REQUESTS).await?;
    let last_read = read.as_ref().map(|r| r.read_at);
    // A request made before the last complete read began was there for it: added now, it was
    // refused, removed or left out since. Never read: every request was there before. The slack
    // is for the two clocks; a Seerr clock further behind is the rule's limit (see the constant).
    let slack = chrono::Duration::seconds(CLOCKS_DIFFER_SECONDS);
    let there_before = last_read.map(|at| at - slack);
    let first_read = |f: &RequestFacts| there_before.is_none_or(|at| f.requested_at < at);
    let before = read.map(|r| r.held).unwrap_or_default();
    let stored = store::stored(tx.conn(), site).await?;
    let mut report = RequestReport {
        listed: incoming.len(),
        unreadable: listing.unreadable,
        ..RequestReport::default()
    };
    let mut events = Vec::new();
    let changes = diff(&stored, incoming, false);
    let mut approvals = match target {
        Some(target) if listing.complete && listing.unreadable == 0 && last_read.is_some() => {
            uhd::previews(
                tx.conn(),
                target,
                &changes,
                incoming,
                &stored,
                &listing.uncertain_approvals,
                first_read,
            )
            .await?
        }
        _ => HashMap::new(),
    };
    let proposed = approvals.len();
    for change in changes {
        match change {
            Change::Add(i) => {
                let f = &incoming[i];
                let Some(id) = store::insert_kept(tx.conn(), f).await? else {
                    report.unreadable += 1;
                    continue;
                };
                report.added += 1;
                let mut b = body(f, title_of(f));
                if first_read(f) {
                    b["first_read"] = json!(true);
                }
                if let Some(preview) = approvals.remove(&i) {
                    b["approval4k"] = preview;
                }
                events.push(event("request_added", "request", id, &actor, b));
            }
            Change::Status { id, new, from } => {
                let f = &incoming[new];
                if !store::update_kept(tx.conn(), id, f).await? {
                    report.unreadable += 1;
                    continue;
                }
                report.status_changed += 1;
                let mut b = body(f, title_of(f));
                b["from"] = json!(from);
                b["to"] = json!(f.status);
                if let Some(preview) = approvals.remove(&new) {
                    b["approval4k"] = preview;
                }
                // Approved and made available between two reads: the approval is journaled,
                // then the availability, each told once.
                if from == "pending" && f.status == "available" {
                    let mut approval = b.clone();
                    approval["to"] = json!("approved");
                    approval["status"] = json!("approved");
                    events.push(event(
                        "request_status_changed",
                        "request",
                        id,
                        &actor,
                        approval,
                    ));
                    b["from"] = json!("approved");
                }
                events.push(event("request_status_changed", "request", id, &actor, b));
            }
            Change::Update { id, new } => {
                if store::update_kept(tx.conn(), id, &incoming[new]).await? {
                    report.updated += 1;
                } else {
                    report.unreadable += 1;
                }
            }
            // Without `removals`, `diff` lists none: they are decided below.
            Change::Remove(_) => {}
        }
    }
    let seen: HashSet<i64> = incoming
        .iter()
        .map(|f| f.seerr_id)
        .chain(listing.unreadable_ids.iter().copied())
        .collect();
    let held = if listing.complete {
        let missing: Vec<i64> = stored
            .iter()
            .map(|s| s.facts.seerr_id)
            .filter(|id| !seen.contains(id))
            .collect();
        let doubtful =
            short(stored.len(), incoming.len() + listing.unreadable) || listing.anonymous() > 0;
        let (remove, held) = hold(&before, missing, doubtful, Utc::now());
        let by_id: HashMap<i64, &StoredRequest> =
            stored.iter().map(|s| (s.facts.seerr_id, s)).collect();
        for old in remove.iter().filter_map(|seerr_id| by_id.get(seerr_id)) {
            if !store::delete_kept(tx.conn(), old.id).await? {
                report.unreadable += 1;
                continue;
            }
            report.removed += 1;
            events.push(event(
                "request_removed",
                "request",
                old.id,
                &actor,
                body(&old.facts, title_of(&old.facts)),
            ));
        }
        held
    } else {
        seen_again(before, &seen)
    };
    report.held = held.ids.len();
    report.removals_held = !listing.complete || report.held > 0;
    // A doubtful request is excluded individually in uhd::previews. One
    // historical request must not erase another request's valid preview.
    if listing.complete
        && report.unreadable == 0
        && !report.removals_held
        && last_read.is_none_or(|last| last < listing.began)
    {
        report.approval_checks = Some(ApprovalChecks {
            initial: last_read.is_none(),
            previews: proposed - approvals.len(),
        });
    }
    let read_at = last_complete(last_read, listing.began, listing.complete);
    store::put_site_read(tx.conn(), site, store::REQUESTS, &held, read_at).await?;
    report.events = events.len();
    tx.append(events).await?;
    tx.commit().await?;
    Ok(report)
}

/// What the owner's apply removed.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Applied {
    /// Requests removed, each with its event.
    pub requests: usize,
    /// Accounts removed: their portal sessions ended with them.
    pub accounts: usize,
}

/// A hold the owner was shown, as the bell's item names it: the pass (`requests` or
/// `accounts`), how many rows it holds, since when holding began, and since when the rows it holds
/// were first lacked together.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NamedHold {
    pub pass: String,
    pub count: i64,
    pub since: DateTime<Utc>,
    pub set_since: DateTime<Utc>,
}

/// Why the owner's apply removed nothing.
#[derive(Debug, thiserror::Error)]
pub enum ApplyError {
    /// A hold named is no longer what the bell named: a pass changed it, applied it or let it go.
    #[error("the removals on hold changed")]
    Changed,
    /// A pass that is writing, or a portal sign-in of an account the hold removes, held the rows
    /// past the wait.
    #[error("the removals on hold are in use")]
    Busy,
    #[error(transparent)]
    Db(sqlx::Error),
}

impl From<sqlx::Error> for ApplyError {
    fn from(e: sqlx::Error) -> Self {
        if lock_timed_out(&e) {
            Self::Busy
        } else {
            Self::Db(e)
        }
    }
}

/// The event of an account removed from a site's accounts (`request_account_removed`): who it
/// was, as Seerr names it, and what became of its portal access.
fn account_removed(site: &str, account: &store::RemovedAccount, actor: &str) -> NewEvent {
    event(
        "request_account_removed",
        "account",
        account.seerr_user_id,
        actor,
        json!({
            "site": site,
            "seerr_user_id": account.seerr_user_id,
            "display_name": account.display_name,
            "portal_access": account.portal_access,
        }),
    )
}

/// The event of an account the start removed with the Seerr integration, taken out of the
/// configuration (`api::state::prune_unconfigured`): as a pass's, by `config`, marked `pruned`.
pub fn account_pruned(site: &str, account: &store::RemovedAccount) -> NewEvent {
    let mut e = account_removed(site, account, "config");
    e.body["pruned"] = json!(true);
    e
}

/// Apply now the holds the owner was shown (`named`, as the bell's item names them), each only if
/// it still holds as many rows, since the same times (when holding began, and when the rows it
/// holds were first lacked together: other rows of the same number are another hold); else
/// nothing changes ([`ApplyError::Changed`]). Its requests go with their events (`actor`, the
/// owner's), its accounts with theirs and their portal sessions. A hold not named stays. Every
/// lock wait is bounded ([`VIEWER_WAIT`]): a pass that is writing, or a portal sign-in of an
/// account removed, that holds the rows past it is [`ApplyError::Busy`], and nothing changes.
pub async fn apply_held(
    pool: &PgPool,
    journal: &Journal,
    site: &str,
    actor: &str,
    named: &[NamedHold],
) -> Result<Applied, ApplyError> {
    let mut tx = journal.begin(pool).await?;
    store::bound_lock_waits(tx.conn(), VIEWER_WAIT).await?;
    // The rows of the passes are locked in one order, whatever the order named.
    let mut named: Vec<&NamedHold> = named.iter().collect();
    named.sort_by(|a, b| a.pass.cmp(&b.pass));
    let mut holds = Vec::new();
    for n in named {
        let held = store::site_read(tx.conn(), site, &n.pass)
            .await?
            .map(|r| r.held)
            .unwrap_or_default();
        let same = i64::try_from(held.ids.len()).is_ok_and(|c| c == n.count)
            && held.since == Some(n.since)
            && held.set_since == Some(n.set_since);
        if held.ids.is_empty() || !same {
            return Err(ApplyError::Changed);
        }
        holds.push((n.pass.as_str(), held.ids));
    }
    let mut applied = Applied::default();
    let mut events = Vec::new();
    for (pass, ids) in holds {
        if pass == store::ACCOUNTS {
            let removed = store::remove_seerr_users(tx.conn(), site, &ids).await?;
            applied.accounts = removed.len();
            events.extend(removed.iter().map(|a| account_removed(site, a, actor)));
        } else {
            let rows = store::stored_of(tx.conn(), site, &ids).await?;
            let tmdb_ids: Vec<i64> = rows.iter().filter_map(|r| r.facts.tmdb_id).collect();
            let titles: HashMap<(String, i64), String> = store::media_titles(tx.conn(), &tmdb_ids)
                .await?
                .into_iter()
                .filter_map(|(kind, tmdb, title)| title.map(|t| ((kind, tmdb), t)))
                .collect();
            for old in &rows {
                store::delete(tx.conn(), old.id).await?;
                applied.requests += 1;
                let title = old
                    .facts
                    .tmdb_id
                    .and_then(|t| titles.get(&(old.facts.kind.clone(), t)))
                    .map(String::as_str);
                events.push(event(
                    "request_removed",
                    "request",
                    old.id,
                    actor,
                    body(&old.facts, title),
                ));
            }
        }
        store::clear_held(tx.conn(), site, pass).await?;
    }
    tx.append(events).await?;
    tx.commit().await?;
    Ok(applied)
}

#[derive(Debug, thiserror::Error)]
pub enum UsersError {
    #[error(transparent)]
    Engine(#[from] EngineError),
    /// A portal sign-in, or the owner's Remove, held what the pass writes past the wait.
    #[error("Accounts in use by a portal sign-in or a removal")]
    Busy,
    #[error(transparent)]
    Db(sqlx::Error),
}

impl From<sqlx::Error> for UsersError {
    fn from(e: sqlx::Error) -> Self {
        if lock_timed_out(&e) {
            Self::Busy
        } else {
            Self::Db(e)
        }
    }
}

/// What one accounts pass did.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct UsersReport {
    /// Accounts written.
    pub read: usize,
    /// Accounts that could not be read, and those the database refused.
    pub unreadable: usize,
    pub removed: usize,
    /// Accounts the site no longer lists whose removal is on hold after this pass.
    pub held: usize,
    /// Every page was read with its total, and every account on it could be read.
    pub complete: bool,
}

impl UsersReport {
    /// The job's line: `15 accounts, 25 removals on hold`, else `40 accounts, 0 removed`.
    pub fn line(&self) -> String {
        let mut line = units::counted(self.read as i64, "account", "accounts");
        if self.unreadable > 0 {
            line.push_str(&format!(
                ", {} unreadable",
                units::count(self.unreadable as i64)
            ));
        }
        if self.held > 0 {
            line.push_str(&format!(
                ", {}",
                units::counted(self.held as i64, "removal on hold", "removals on hold")
            ));
        } else {
            line.push_str(&format!(", {} removed", units::count(self.removed as i64)));
        }
        line
    }
}

/// Read a site's accounts into `seerr_users`: who inherits viewer access from Seerr, and which
/// Seerr account a request goes out as. Read-only toward Seerr (GET `/user`). Accounts the
/// site no longer lists are removed by the module's rules, each with its journal event; their
/// portal sessions end with them. Its lock waits are bounded ([`VIEWER_WAIT`]): a portal
/// sign-in that holds an account past it is [`UsersError::Busy`], and the pass writes nothing.
pub async fn users_pass(
    pool: &PgPool,
    journal: &Journal,
    site: &Arc<dyn RequestSite>,
    rules: &super::rules::Rules,
) -> Result<UsersReport, UsersError> {
    const TAKE: u32 = 100;
    let began = Utc::now();
    let mut users: Vec<SiteUser> = Vec::new();
    let (mut unreadable, mut totals, mut whole) = (0, Vec::new(), false);
    for page in 0..50u32 {
        let got = site.users(TAKE, page * TAKE).await?;
        totals.push(got.total);
        unreadable += got.unreadable;
        let n = got.users.len() + got.unreadable;
        users.extend(got.users);
        let read = users.len() + unreadable;
        if n < TAKE as usize
            || got
                .total
                .is_some_and(|t| i64::try_from(read).is_ok_and(|r| r >= t))
        {
            whole = true;
            break;
        }
    }
    let mut seen = HashSet::new();
    users.retain(|u| seen.insert(u.seerr_user_id));
    let complete = whole && totals_agree(&totals, users.len() + unreadable);
    let rows: Vec<store::SeerrUserWrite> = users
        .into_iter()
        .map(|u| store::SeerrUserWrite {
            is_owner: rules.is_owner(Some(u.seerr_user_id)),
            seerr_user_id: u.seerr_user_id,
            display_name: u.display_name,
            plex_id: u.plex_id,
            plex_username: u.plex_username,
            user_type: u.user_type,
        })
        .collect();
    let mut tx = journal.begin(pool).await?;
    store::bound_lock_waits(tx.conn(), VIEWER_WAIT).await?;
    let read = store::site_read(tx.conn(), site.site(), store::ACCOUNTS).await?;
    let read_at = last_complete(read.as_ref().map(|r| r.read_at), began, complete);
    let before = read.map(|r| r.held).unwrap_or_default();
    let stored = store::seerr_user_ids(tx.conn(), site.site()).await?;
    let (written, refused) = store::write_seerr_users(tx.conn(), site.site(), &rows).await?;
    let listed: HashSet<i64> = rows.iter().map(|u| u.seerr_user_id).collect();
    let (remove, held) = if complete {
        let missing: Vec<i64> = stored
            .iter()
            .copied()
            .filter(|id| !listed.contains(id))
            .collect();
        // An account that cannot be read has no id: a missing account may be that one.
        let doubtful = short(stored.len(), rows.len() + unreadable) || unreadable > 0;
        hold(&before, missing, doubtful, Utc::now())
    } else {
        (Vec::new(), seen_again(before, &listed))
    };
    let removed = store::remove_seerr_users(tx.conn(), site.site(), &remove).await?;
    store::put_site_read(tx.conn(), site.site(), store::ACCOUNTS, &held, read_at).await?;
    let actor = format!("sync:{}", site.id());
    tx.append(
        removed
            .iter()
            .map(|a| account_removed(site.site(), a, &actor))
            .collect(),
    )
    .await?;
    tx.commit().await?;
    Ok(UsersReport {
        read: written,
        unreadable: unreadable + refused,
        removed: removed.len(),
        held: held.ids.len(),
        complete: complete && unreadable == 0,
    })
}

/// Read the four discover lists (first page each) into `discover_items`, so the face can show
/// them without a Seerr key. A list Seerr does not give keeps its stored copy.
pub async fn discover_pass(pool: &PgPool, site: &Arc<dyn RequestSite>) -> usize {
    let mut stored = 0;
    for list in DiscoverList::ALL {
        match site.discover(list, 1).await {
            Ok(p) => stored += usize::from(keep_list(pool, list, "seerr", p.entries).await),
            Err(e) => {
                tracing::warn!(site = site.id(), list = list.as_str(), error = %e, "a discover list was not stored");
            }
        }
    }
    stored
}

/// The same four lists from TMDB itself, for a household without Seerr. A list TMDB does not give
/// keeps its stored copy.
pub async fn own_discover_pass(pool: &PgPool, metadata: &ProviderSet) -> usize {
    let mut stored = 0;
    for list in DiscoverList::ALL {
        match metadata.records(pool).entries(list.into()).await {
            Ok(entries) if entries.is_empty() => {
                tracing::warn!(list = list.as_str(), "TMDB gave an empty discover list");
            }
            Ok(entries) => stored += usize::from(keep_list(pool, list, "tmdb", entries).await),
            Err(e) => {
                tracing::warn!(list = list.as_str(), error = %e, "a discover list was not read from TMDB");
            }
        }
    }
    stored
}

/// Store a discover list as it was read. Whether it was stored.
async fn keep_list(
    pool: &PgPool,
    list: DiscoverList,
    via: &str,
    entries: Vec<DiscoverEntry>,
) -> bool {
    let items: Vec<store::DiscoverWrite> = entries
        .into_iter()
        .map(|e| store::DiscoverWrite {
            kind: e.kind.as_str().to_string(),
            tmdb_id: e.tmdb_id,
            title: e.title,
            year: e.year,
            overview: e.overview,
            rating: e.rating,
            rating_votes: e.rating_votes,
            poster_path: e.poster_path,
            backdrop_path: e.backdrop_path,
        })
        .collect();
    let written = async {
        let mut tx = pool.begin().await?;
        store::replace_discover(&mut tx, list.as_str(), via, &items).await?;
        tx.commit().await
    }
    .await;
    if let Err(e) = &written {
        tracing::warn!(list = list.as_str(), error = %e, "a discover list was not stored");
    }
    written.is_ok()
}

/// The key, the kind and the interval of the job that keeps the household's lists without Seerr.
/// TMDB's answers are kept for a day, so most runs ask it nothing.
pub const LISTS_JOB: &str = "singularr:discover";
pub const LISTS_KIND: &str = "requests.lists";
pub const LISTS_EVERY: Duration = Duration::from_secs(6 * 3600);

pub struct ListsJob {
    pub pool: PgPool,
    pub metadata: Arc<ProviderSet>,
}

#[async_trait]
impl Handler for ListsJob {
    async fn run(&self, _: Cx) -> Result<Done, Failed> {
        match own_discover_pass(&self.pool, &self.metadata).await {
            0 => Err(Failed::from("TMDB gave no list".to_string())),
            n => Ok(Done::from(units::counted(n as i64, "list", "lists"))),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn consecutive_stale_reads_cannot_move_the_last_complete_read_backward() {
        let original = Utc::now();
        let first = last_complete(
            Some(original),
            original - chrono::Duration::minutes(10),
            true,
        );
        let second = last_complete(Some(first), original - chrono::Duration::minutes(9), true);
        assert_eq!(first, original);
        assert_eq!(second, original);
    }

    #[test]
    fn a_read_is_complete_only_when_every_page_names_the_same_total() {
        assert!(totals_agree(&[Some(8)], 8));
        assert!(totals_agree(&[Some(250), Some(250), Some(250)], 250));
        assert!(
            !totals_agree(&[Some(250), None, Some(250)], 250),
            "a page without its total"
        );
        assert!(!totals_agree(&[None], 3));
        assert!(!totals_agree(&[Some(8), Some(9)], 8), "the total moved");
        assert!(!totals_agree(&[Some(8)], 7), "fewer entries than it says");
        assert!(!totals_agree(&[], 0));
    }

    #[test]
    fn an_incomplete_read_only_lets_go_of_what_it_saw_again() {
        let at = Utc::now();
        let held = Held {
            ids: vec![1, 2, 3],
            reads: 2,
            since: Some(at - chrono::Duration::minutes(20)),
            set_since: Some(at),
        };
        let some: HashSet<i64> = [2, 9].into();
        assert_eq!(
            seen_again(held.clone(), &some),
            Held {
                ids: vec![1, 3],
                ..held.clone()
            },
            "the rows still held were lacked together since the same time"
        );
        let all: HashSet<i64> = [1, 2, 3].into();
        assert_eq!(seen_again(held, &all), Held::default());
    }
}
