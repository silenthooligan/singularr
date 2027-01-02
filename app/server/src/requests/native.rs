//! Requests fulfilled by Singularr (#66): a portal request on a Native library, from the owner's
//! decision to the media server's listing.
//!
//! - **The decision.** A request waits for the owner (Requested) until the owner approves or
//!   declines it, or is approved at once for a viewer set to automatic approval (the intents'
//!   worker marks it, [`auto_due`] lists it for the fulfillment, which reads the title's record
//!   first). Approval takes the title's name, year and ids from its metadata record
//!   ([`Record`]) and refuses a scope the record does not list ([`unlisted`]). A decline keeps its
//!   reason, which both sides read, and frees the episode for its viewer to ask again. The
//!   request rules decline before the owner sees it, with their reason.
//! - **The scope.** Approving monitors the request's scope in the Native library of its kind
//!   ([`library_of`]): a movie, the seasons the rules approved, or one episode, and nothing else
//!   of the show. A scope already wanted (approved twice, or asked for by two viewers) is written
//!   once ([`covered`]). One library can take HD and 4K requests, 4K through the profile it keeps
//!   a folder for: the title takes that profile, and its folder follows ([`served`]).
//! - **One identity.** The request is the portal intent's id: its searches, the grabs they make
//!   (`native_grabs.intent_id`) and their imports (`native_imports.intent_id`) carry it.
//! - **The state** both sides read (`native_request_states`): Requested, Approved, Downloading,
//!   Importing, Available, Declined or Failed. Available only once the media server lists the
//!   movie or each requested episode in the library's section, a season's every aired episode
//!   ([`reading`]). Each move is journaled `request_status_changed`, which the notification
//!   channels set for request events receive.

use super::model::RequestIntent;
use super::store;
use crate::catalog::cuts::{self, Cut};
use crate::catalog::own::{self, Own};
use crate::catalog::{defined, store as catalog};
use crate::core::journal::{Journal, JournalTx, NewEvent, event};
use crate::import::changes::folder;
use chrono::{DateTime, Utc};
use serde::Serialize;
use serde_json::{Value, json};
use singularr_core::edition::EditionList;
use sqlx::{PgConnection, PgPool};

/// The channel an approval or Search again notifies: a search is asked for.
pub const CHANNEL: &str = "native_requests";

/// Who approves a request of a viewer set to automatic approval.
pub const AUTO: &str = "requests:auto";

/// The states a Native request reads, in the product's order.
pub const STATES: [&str; 8] = [
    "requested",
    "approved",
    "downloading",
    "importing",
    "available",
    "removed",
    "declined",
    "failed",
];

/// The longest reason kept, in characters.
pub const REASON_MAX: usize = 500;

/// A season none of whose episodes has aired yet.
pub const NOT_AIRED: &str = "Not aired";

/// The most seasons one request may name: an approval writes a choice and an event for each.
pub const SEASONS_MAX: usize = 100;

/// Why a decision was refused, in product words.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Refusal {
    NotFound,
    /// Not a Native request: a Seerr account's, or one an episode import through a manager took.
    NotNative,
    /// Not checked by the request rules yet.
    NotChecked,
    /// Declined, by the rules or the owner, with the reason.
    Declined(Option<String>),
    /// The intent could not be read.
    Failed,
    /// No active Native library of its kind.
    NoLibrary,
    /// An unambiguous, current delivery path is required.
    ChooseLibrary,
    /// Decided already: its state.
    Decided(String),
    /// The title's record does not list a season or the episode asked for: why.
    NotListed(String),
    /// More seasons than one request may name ([`SEASONS_MAX`]).
    TooMany,
}

impl Refusal {
    /// The problem's title and detail.
    pub fn words(&self) -> (&'static str, String) {
        match self {
            Refusal::NotFound => ("Not found", "This request was not found.".into()),
            Refusal::NotNative => (
                "Not a Native request",
                "This request is fulfilled through Seerr or a manager.".into(),
            ),
            Refusal::NotChecked => (
                "Request not checked",
                "The request rules have not read this request. Retry in a moment.".into(),
            ),
            Refusal::Declined(reason) => (
                "Request declined",
                reason
                    .clone()
                    .unwrap_or_else(|| "This request was declined.".into()),
            ),
            Refusal::Failed => ("Request failed", "This request could not be read.".into()),
            Refusal::NoLibrary => (
                "No Native library",
                "Add a Native library of this media type.".into(),
            ),
            Refusal::ChooseLibrary => (
                "Choose a library",
                "Check request destinations and choose a current library for this request.".into(),
            ),
            Refusal::Decided(state) => (
                "Request decided",
                format!("This request is {}.", label(state).to_lowercase()),
            ),
            Refusal::NotListed(why) => ("Not listed", why.clone()),
            Refusal::TooMany => (
                "Too many seasons",
                format!("This request names more than {SEASONS_MAX} seasons."),
            ),
        }
    }
}

/// A state's word in the interface.
pub fn label(state: &str) -> &'static str {
    match state {
        "requested" => "Requested",
        "approved" => "Approved",
        "downloading" => "Downloading",
        "importing" => "Importing",
        "available" => "Available",
        "removed" => "No longer available",
        "declined" => "Declined",
        "failed" => "Failed",
        _ => "Unknown",
    }
}

/// A household message may describe the decision, never its transport or
/// internal troubleshooting. Apply this before trimming and to older receipts.
pub(crate) fn household_message(value: &str) -> bool {
    let text = value.to_ascii_lowercase();
    crate::core::safe_label(value)
        && !text
            .split_whitespace()
            .any(|word| word != "/" && word.contains('/'))
        && !text.contains(['@', '\\'])
        && ![
            "radarr",
            "sonarr",
            "seerr",
            "prowlarr",
            "jackett",
            "bazarr",
            "qbittorrent",
            "sabnzbd",
            "tdarr",
            "api key",
            "api_key",
            "password",
            "passphrase",
            "authorization",
            "secret",
            "auth:",
            "nzbget",
            "deluge",
            "transmission",
            "bearer ",
            "cookie",
            "token",
            "stack trace",
            "sqlstate",
        ]
        .iter()
        .any(|word| text.contains(word))
}

/// A reason as it is kept: control characters gone, trimmed, cut to [`REASON_MAX`] characters.
pub fn clean_reason(text: &str) -> Option<String> {
    let plain: String = text
        .chars()
        .map(|c| if c.is_control() { ' ' } else { c })
        .collect();
    let trimmed = plain.trim();
    (!trimmed.is_empty()).then(|| trimmed.chars().take(REASON_MAX).collect())
}

/// A Native request's own row, with what its intent says.
#[derive(Debug, Clone, PartialEq, Serialize, sqlx::FromRow)]
pub struct NativeRow {
    pub intent_id: i64,
    pub library_id: Option<String>,
    pub seasons: Vec<i32>,
    pub episode: Option<i32>,
    pub state: String,
    pub reason: Option<String>,
    pub approved_edition: Option<String>,
    pub decided_by: String,
    pub decided_at: DateTime<Utc>,
    pub searched_at: Option<DateTime<Utc>>,
    pub search_asked_at: Option<DateTime<Utc>>,
    pub kind: String,
    pub tmdb_id: i64,
    pub title: Option<String>,
    pub year: Option<i32>,
    pub requested_by: String,
}

const ROW: &str = "SELECT n.intent_id, n.library_id, n.seasons, n.episode, n.state, n.reason,
        n.approved_edition, n.decided_by, n.decided_at, n.searched_at, n.search_asked_at, i.kind, i.tmdb_id,
        i.title, i.year, i.display_name AS requested_by
    FROM native_requests n JOIN request_intents i ON i.id = n.intent_id";

/// One request's row.
pub async fn row(conn: &mut PgConnection, id: i64) -> Result<Option<NativeRow>, sqlx::Error> {
    sqlx::query_as(sqlx::AssertSqlSafe(format!("{ROW} WHERE n.intent_id = $1")))
        .bind(id)
        .fetch_optional(conn)
        .await
}

/// Bound a pass to the requests known at its start so that new arrivals
/// cannot keep its searches from running.
pub async fn open_end(pool: &PgPool) -> Result<i64, sqlx::Error> {
    sqlx::query_scalar("SELECT coalesce(max(intent_id), 0) FROM native_requests")
        .fetch_one(pool)
        .await
}

/// The requests still on their way: approved, downloading, importing or failed, oldest first.
/// One whose search is asked for and not taken yet is left out: its search says first what
/// became of it.
pub async fn open(
    pool: &PgPool,
    after: i64,
    through: i64,
    limit: i64,
) -> Result<Vec<NativeRow>, sqlx::Error> {
    sqlx::query_as(sqlx::AssertSqlSafe(format!(
        "{ROW} WHERE n.state NOT IN ('available', 'declined')
           AND (n.search_asked_at IS NULL
                OR (n.searched_at IS NOT NULL AND n.searched_at >= n.search_asked_at))
           AND n.intent_id > $2 AND n.intent_id <= $3
         ORDER BY n.intent_id LIMIT $1"
    )))
    .bind(limit)
    .bind(after)
    .bind(through)
    .fetch_all(pool)
    .await
}

/// The requests whose search is due, taken: asked for until now and not taken since, or taken
/// more than `stale` ago with no outcome written (a search a restart or a failure stopped). Each
/// stays asked for until its search's outcome is written ([`searched`]).
pub async fn take_due(
    pool: &PgPool,
    limit: i64,
    stale: std::time::Duration,
) -> Result<Vec<NativeRow>, sqlx::Error> {
    let ids: Vec<i64> = sqlx::query_scalar(
        "UPDATE native_requests SET searched_at = now()
         WHERE intent_id IN (
             SELECT intent_id FROM native_requests
             WHERE search_asked_at <= now()
               AND (searched_at IS NULL OR searched_at < search_asked_at
                    OR searched_at < now() - make_interval(secs => $2))
             ORDER BY search_asked_at, intent_id LIMIT $1
             FOR UPDATE SKIP LOCKED)
         RETURNING intent_id",
    )
    .bind(limit)
    .bind(stale.as_secs_f64())
    .fetch_all(pool)
    .await?;
    let mut rows: Vec<NativeRow> = sqlx::query_as(sqlx::AssertSqlSafe(format!(
        "{ROW} WHERE n.intent_id = ANY($1) ORDER BY n.intent_id"
    )))
    .bind(&ids)
    .fetch_all(pool)
    .await?;
    rows.retain(|r| ids.contains(&r.intent_id));
    Ok(rows)
}

/// A search that could not start now: asked for again `after` from now. Nothing is woken: the
/// pass that runs once it is due takes it.
pub async fn ask_again(
    pool: &PgPool,
    id: i64,
    after: std::time::Duration,
) -> Result<(), sqlx::Error> {
    sqlx::query(
        "UPDATE native_requests SET search_asked_at = now() + make_interval(secs => $2)
         WHERE intent_id = $1",
    )
    .bind(id)
    .bind(after.as_secs_f64())
    .execute(pool)
    .await
    .map(|_| ())
}

/// One intent, as the owner's list reads it.
pub async fn intent(pool: &PgPool, id: i64) -> Result<Option<RequestIntent>, sqlx::Error> {
    store::intent(pool, id).await
}

/// A request's Native state and reason (`native_request_states`): none when it is not Native.
pub async fn state_of(
    conn: &mut PgConnection,
    id: i64,
) -> Result<Option<(String, Option<String>)>, sqlx::Error> {
    sqlx::query_as("SELECT status, reason FROM native_request_states WHERE id = $1")
        .bind(id)
        .fetch_optional(conn)
        .await
}

/// The owner or routing rule chose a verified library at this revision.
#[derive(Clone, Debug)]
pub(crate) struct LibraryChoice {
    pub id: String,
    pub revision: i64,
    pub hash: String,
    pub checked: bool,
    /// The profile (id and label) the library serves the request's quality with, then the others
    /// of that quality.
    pub profiles: Vec<(String, String)>,
}

/// Hold the definition through the monitoring decision. An unbound receipt can
/// use a single compatible installation. Never break a tie by name or SQL order.
async fn library_of(
    conn: &mut PgConnection,
    kind: &str,
    choice: Option<&LibraryChoice>,
) -> Result<Result<String, Refusal>, sqlx::Error> {
    let mut ids: Vec<String> = sqlx::query_scalar(
        "SELECT id FROM defined_libraries
         WHERE NOT archived AND definition ->> 'kind' = $1
           AND definition -> 'choices' ->> 'mode' = 'native'
           AND ($2::text IS NULL OR (id=$2 AND revision=$3))
         ORDER BY id LIMIT 2 FOR SHARE",
    )
    .bind(kind)
    .bind(choice.map(|c| &c.id))
    .bind(choice.map(|c| c.revision))
    .fetch_all(conn)
    .await?;
    Ok(match ids.len() {
        0 if choice.is_none() => Err(Refusal::NoLibrary),
        1 => Ok(ids.remove(0)),
        _ => Err(Refusal::ChooseLibrary),
    })
}

/// Only the same still-active grant can approve a receipt. Plex shares have a negative
/// generation and can never acquire automatic approval from a later individual grant.
pub async fn auto_approves(conn: &mut PgConnection, id: i64) -> Result<bool, sqlx::Error> {
    sqlx::query_scalar(
        "SELECT EXISTS (SELECT 1 FROM request_intents i
                        JOIN request_viewer_grants g ON g.plex_account_id = i.plex_account_id
                        WHERE i.id = $1 AND i.viewer_generation = g.generation
                          AND g.allowed AND g.auto_approve)",
    )
    .bind(id)
    .fetch_one(conn)
    .await
}

/// Does the viewer still have automatic authority? Also check after waiting on
/// inventory or journal locks. Session expiry uses wall time, not transaction time.
pub(crate) async fn automatic_authority(
    conn: &mut PgConnection,
    id: i64,
) -> Result<bool, sqlx::Error> {
    sqlx::query_scalar("SELECT EXISTS (SELECT FROM request_automatic_intents WHERE id=$1)")
        .bind(id)
        .fetch_one(conn)
        .await
}

/// The requests of viewers set to automatic approval that their intake marked to be approved at
/// once and that still wait for a decision, oldest first: the fulfillment approves each once it
/// has read the title's record.
pub async fn auto_due(pool: &PgPool, limit: i64) -> Result<Vec<i64>, sqlx::Error> {
    sqlx::query_scalar(
        "SELECT m.id FROM native_request_states m
         JOIN request_automatic_intents a ON a.id=m.id
         JOIN request_intents i ON i.id=m.id
         WHERE m.status = 'requested' AND NOT EXISTS(SELECT FROM request_withdrawals w WHERE w.intent_id=m.id)
         ORDER BY coalesce(i.auto_checked_at,i.created_at),m.id LIMIT $1",
    )
    .bind(limit)
    .fetch_all(pool)
    .await
}

/// One choice of a library's monitoring for a title: season, episode, monitored.
type ChoiceRow = (Option<i32>, Option<i32>, bool);

/// Whether a library's choices already want a scope: its own choice, else the season's, else the
/// whole show's (never for specials), is on; and for a season, no episode of it is set off.
pub fn covered(rows: &[ChoiceRow], season: Option<i32>, episode: Option<i32>) -> bool {
    let find =
        |s: Option<i32>, e: Option<i32>| rows.iter().find(|r| r.0 == s && r.1 == e).map(|r| r.2);
    let show = |s: i32| if s > 0 { find(None, None) } else { None };
    match (season, episode) {
        (None, None) => find(None, None) == Some(true),
        (Some(s), Some(e)) => {
            find(Some(s), Some(e))
                .or_else(|| find(Some(s), None))
                .or_else(|| show(s))
                == Some(true)
        }
        (Some(s), None) => {
            find(Some(s), None).or_else(|| show(s)) == Some(true)
                && !rows.iter().any(|r| r.0 == Some(s) && r.1.is_some() && !r.2)
        }
        (None, Some(_)) => false,
    }
}

/// The scope of a request as approved: a movie's none; one episode; or the seasons the request
/// rules approved (all asked for when the outcome names none).
pub fn scope_of(intent: &RequestIntent) -> (Vec<i32>, Option<i32>) {
    if intent.kind != "show" {
        return (Vec::new(), None);
    }
    if let Some(e) = intent.episode_number {
        return (intent.seasons.clone(), Some(e));
    }
    let approved: Vec<i32> = intent
        .outcome
        .as_ref()
        .and_then(|o| o["gate"]["approved"].as_array())
        .map(|a| {
            a.iter()
                .filter_map(Value::as_i64)
                .filter_map(|n| i32::try_from(n).ok())
                .collect()
        })
        .unwrap_or_default();
    let mut seasons = if approved.is_empty() {
        intent.seasons.clone()
    } else {
        approved
    };
    seasons.sort_unstable();
    seasons.dedup();
    (seasons, None)
}

/// What the title's metadata record says (#66), read before the approval's transaction by the
/// caller that can reach it: the name, year and ids the catalog takes the title with, the seasons
/// it lists (a show's), and, for an episode request, the episodes it lists of that season.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Record {
    pub episode_id: Option<i64>,
    pub title: String,
    pub year: Option<i32>,
    pub tvdb: Option<i64>,
    pub imdb: Option<String>,
    pub seasons: Vec<i32>,
    /// The season of an episode request, and the episodes the record lists of it.
    pub episodes: Option<(i32, Vec<i32>)>,
}

/// Why a request cannot be approved as its title's record stands: it names more seasons than
/// [`SEASONS_MAX`], or its scope holds a season or an episode the record does not list.
pub fn unlisted(intent: &RequestIntent, record: &Record) -> Option<Refusal> {
    if intent.seasons.len() > SEASONS_MAX {
        return Some(Refusal::TooMany);
    }
    if intent.kind != "show" {
        return None;
    }
    let (seasons, episode) = scope_of(intent);
    if let Some(season) = seasons.iter().find(|s| !record.seasons.contains(s)) {
        return Some(Refusal::NotListed(format!(
            "Season {season} is not listed for this show."
        )));
    }
    if let (Some(number), [season]) = (episode, seasons.as_slice()) {
        let listed = record
            .episodes
            .as_ref()
            .is_some_and(|(s, list)| s == season && list.contains(&number));
        if !listed {
            return Some(Refusal::NotListed(format!(
                "Season {season} lists no episode {number}."
            )));
        }
    }
    None
}

/// The body of a request's move, as the journal and the notification channels read it.
fn moved(
    intent: &RequestIntent,
    title_id: Option<i64>,
    from: &str,
    to: &str,
    reason: Option<&str>,
    library: Option<&str>,
) -> Value {
    json!({
        "intent_id": intent.id,
        "native": true,
        "is_4k":intent.is_4k,
        "kind": intent.kind,
        "tmdb_id": intent.tmdb_id,
        "title_id": title_id,
        "title": intent.title,
        "year": intent.year,
        "seasons": intent.seasons,
        "episode_number": intent.episode_number,
        "requested_by": intent.requested_by,
        "library": library,
        "from": from,
        "to": to,
        "status": to,
        "reason": reason,
    })
}

/// What a decision did.
#[derive(Debug, Clone, PartialEq)]
pub enum Decision {
    /// Decided now: the request's row.
    Made(Box<NativeRow>),
    /// Refused, with why.
    Refused(Refusal),
}

/// The intent, held for the caller's transaction, and its Native state; or why it cannot be
/// decided.
async fn decidable(
    tx: &mut JournalTx,
    id: i64,
    actor: &str,
) -> Result<Result<RequestIntent, Refusal>, sqlx::Error> {
    // Never keep locks across the metadata lookup. Recheck automatic authority here,
    // including automatic declines, in the same order used by the portal insert.
    store::bound_lock_waits(tx.conn(), std::time::Duration::from_secs(3)).await?;
    if actor == AUTO {
        sqlx::query("SELECT revision FROM request_portal_policy FOR SHARE")
            .execute(tx.conn())
            .await?;
        sqlx::query("SELECT revision FROM request_approval_current FOR SHARE")
            .execute(tx.conn())
            .await?;
    }
    sqlx::query("SELECT lock_request_viewer(plex_account_id) FROM request_intents WHERE id=$1")
        .bind(id)
        .execute(tx.conn())
        .await?;
    let locked: Option<i64> =
        sqlx::query_scalar("SELECT id FROM request_intents WHERE id = $1 FOR UPDATE")
            .bind(id)
            .fetch_optional(tx.conn())
            .await?;
    if locked.is_none() {
        return Ok(Err(Refusal::NotFound));
    }
    if sqlx::query_scalar::<_, bool>(
        "SELECT EXISTS(SELECT FROM request_withdrawals WHERE intent_id=$1)",
    )
    .bind(id)
    .fetch_one(tx.conn())
    .await?
    {
        return Ok(Err(Refusal::Decided("withdrawn".into())));
    }
    if actor == AUTO && !automatic_authority(tx.conn(), id).await? {
        return Ok(Err(Refusal::NotChecked));
    }
    let Some(intent) = store::intent_on(tx.conn(), id).await? else {
        return Ok(Err(Refusal::NotFound));
    };
    let Some((status, reason)) = state_of(tx.conn(), id).await? else {
        return Ok(Err(Refusal::NotNative));
    };
    Ok(match status.as_str() {
        "requested" if intent.state == "new" => Err(Refusal::NotChecked),
        "requested" => Ok(intent),
        "declined" => Err(Refusal::Declined(reason)),
        "failed" if intent.native_state.is_some() && intent.state == "failed" => {
            Err(Refusal::Failed)
        }
        other => Err(Refusal::Decided(other.to_string())),
    })
}

/// Approve a request, in the caller's transaction: its scope monitored in the Native library of
/// its kind where no choice wants it yet, the title brought into the catalog as a monitoring
/// choice brings it (with the name, year and ids of its metadata `record`), the request Approved
/// with a search asked for. A scope the record does not list, or more seasons than one request
/// may name, is refused. An approved request is refused as decided: approving twice writes
/// nothing.
pub async fn approve_in(
    tx: &mut JournalTx,
    id: i64,
    actor: &str,
    record: &Record,
) -> Result<Decision, sqlx::Error> {
    approve_edition_in(tx, id, actor, record, None, None).await
}

/// Store the validated owner choice in the same transaction as monitoring
/// and approval. Automatic approvals never select a cut.
pub(crate) async fn approve_edition_in(
    tx: &mut JournalTx,
    id: i64,
    actor: &str,
    record: &Record,
    edition: Option<&str>,
    choice: Option<&LibraryChoice>,
) -> Result<Decision, sqlx::Error> {
    let intent = match decidable(tx, id, actor).await? {
        Ok(intent) => intent,
        Err(refusal) => return Ok(Decision::Refused(refusal)),
    };
    if edition.is_some() && intent.kind != "movie" {
        return Ok(Decision::Refused(Refusal::NotNative));
    }
    // A record with no name was not read: nothing is approved on it.
    if record.title.is_empty() {
        return Ok(Decision::Refused(Refusal::Failed));
    }
    if let Some(refusal) = unlisted(&intent, record) {
        return Ok(Decision::Refused(refusal));
    }
    if intent.episode_number.is_some() {
        let saved: Option<i64> =
            sqlx::query_scalar("SELECT episode_tmdb_id FROM request_intents WHERE id=$1")
                .bind(intent.id)
                .fetch_one(tx.conn())
                .await?;
        if saved.is_none() || saved != record.episode_id {
            return Ok(Decision::Refused(Refusal::NotListed(
                "Review the episode identity before approving.".into(),
            )));
        }
    }
    // Archive also takes inventory before the library row.
    catalog::lock_inventory(tx.conn()).await?;
    if !store::targets::matches(
        tx.conn(),
        id,
        choice.map(|c| (c.id.as_str(), c.revision)),
        choice.map(|c| c.hash.as_str()),
        true,
    )
    .await?
    {
        return Ok(Decision::Refused(Refusal::ChooseLibrary));
    }
    let library = match library_of(tx.conn(), &intent.kind, choice).await? {
        Ok(id) => id,
        Err(refusal) => return Ok(Decision::Refused(refusal)),
    };
    if let Some(c) = choice {
        sqlx::query(
            "UPDATE request_intents SET target_library=$2,target_library_revision=$3,
                 target_profile_hash=$4,target_revision=CASE WHEN $5 THEN 0::bigint END
             WHERE id=$1 AND target_library IS NULL AND NOT is_4k",
        )
        .bind(id)
        .bind(&library)
        .bind(c.revision)
        .bind(&c.hash)
        .bind(c.checked)
        .execute(tx.conn())
        .await?;
    }
    let (seasons, episode) = scope_of(&intent);
    let mut events: Vec<NewEvent> = Vec::new();
    let ids = catalog::titles_by_tmdb(tx.conn(), &intent.kind, intent.tmdb_id).await?;
    let mut title_id = (ids.len() == 1).then(|| ids[0]);
    if ids.is_empty() {
        let new = catalog::NewTitle {
            kind: &intent.kind,
            tmdb: intent.tmdb_id,
            tvdb: record.tvdb,
            imdb: record.imdb.as_deref(),
            title: &record.title,
            year: record.year,
        };
        if let Some(made) = catalog::introduce_title(tx.conn(), &new).await? {
            title_id = Some(made.id);
            // The title found by its TVDB or IMDb id took the TMDB id: a change of the catalog's
            // title, journaled with it, as a monitoring choice journals it.
            if made.filled {
                events.push(event(
                    "title_updated",
                    "title",
                    made.id,
                    actor,
                    json!({
                        "title_id": made.id,
                        "kind": intent.kind,
                        "tmdb_id": intent.tmdb_id,
                        "source": "monitoring",
                    }),
                ));
            }
            if made.added {
                events.push(event(
                    "title_added",
                    "title",
                    made.id,
                    actor,
                    json!({
                        "title_id": made.id,
                        "kind": intent.kind,
                        "tmdb_id": intent.tmdb_id,
                        "tvdb_id": record.tvdb,
                        "title": record.title,
                        "year": record.year,
                        "library": library,
                        "source": "monitoring",
                        "new_to_catalog": true,
                    }),
                ));
            }
        }
    }
    let rows: Vec<ChoiceRow> = sqlx::query_as(
        "SELECT season, episode, monitored FROM native_monitoring
         WHERE library_id = $1 AND kind = $2 AND tmdb_id = $3 FOR UPDATE",
    )
    .bind(&library)
    .bind(&intent.kind)
    .bind(intent.tmdb_id)
    .fetch_all(tx.conn())
    .await?;
    let scopes: Vec<(Option<i32>, Option<i32>)> = match (intent.kind.as_str(), episode) {
        ("show", Some(e)) => seasons.iter().map(|s| (Some(*s), Some(e))).collect(),
        ("show", None) => seasons.iter().map(|s| (Some(*s), None)).collect(),
        _ => vec![(None, None)],
    };
    let subject = title_id.map_or_else(
        || format!("{}-{}", intent.kind, intent.tmdb_id),
        |id| id.to_string(),
    );
    for (season, episode) in scopes {
        if covered(&rows, season, episode) {
            continue;
        }
        let choice = catalog::Choice {
            library: &library,
            kind: &intent.kind,
            tmdb: intent.tmdb_id,
            season,
            episode,
            episode_tmdb_id: record.episode_id,
            monitored: true,
        };
        let Some(made) = catalog::set_monitoring(tx.conn(), &choice, actor).await? else {
            continue;
        };
        events.push(event(
            "monitoring_changed",
            "title",
            &subject,
            actor,
            json!({
                "title_id": title_id,
                "kind": intent.kind,
                "tmdb_id": intent.tmdb_id,
                "title": record.title,
                "library": library,
                "season": season,
                "episode": episode,
                "episodes": episode.map(|e| vec![e]).unwrap_or_default(),
                "before": made.before,
                "after": true,
                "replaced": made.replaced,
                "request": intent.id,
            }),
        ));
    }
    // The edition stays wanted beside the ones the library has until it is there. Asked in 4K beside
    // others, it alone takes the 4K profile: theirs stay in the quality they are kept in.
    let mut cut = edition.and_then(|e| Cut::read(EditionList::shipped(), e));
    let mut alone = false;
    if let (Some(cut), Some(c)) = (&mut cut, choice)
        && intent.is_4k
        && cuts::beside(tx.conn(), &library, intent.tmdb_id, &cut.key).await?
    {
        alone = true;
        cut.profile = lane_beside(tx.conn(), c, intent.tmdb_id, &cut.key).await?;
    }
    if let Some(c) = choice.filter(|_| !alone) {
        // A title in HD that is asked in 4K takes the 4K profile. One in 4K keeps it when it is
        // asked in HD: its file plays for that viewer too.
        let take = intent.is_4k || rows.is_empty();
        let of = (intent.kind.as_str(), intent.tmdb_id, record.title.as_str());
        if take && let Some(told) = served(tx.conn(), c, of, title_id, actor).await? {
            events.push(told);
        }
    }
    if let Some(cut) = cut
        && let Some((before, after)) =
            cuts::add(tx.conn(), &library, intent.tmdb_id, &cut, actor).await?
    {
        events.push(event(
            "title_editions_changed",
            "title",
            &subject,
            actor,
            json!({
                "title_id": title_id,
                "kind": intent.kind,
                "tmdb_id": intent.tmdb_id,
                "title": record.title,
                "library": library,
                "before": before,
                "after": after,
                "request": intent.id,
            }),
        ));
    }
    sqlx::query(
        "INSERT INTO native_requests (intent_id, library_id, seasons, episode, state, decided_by,
                                      search_asked_at, approved_edition)
         VALUES ($1, $2, $3, $4, 'approved', $5, now(), $6)",
    )
    .bind(intent.id)
    .bind(&library)
    .bind(&seasons)
    .bind(episode)
    .bind(actor)
    .bind(edition)
    .execute(tx.conn())
    .await?;
    events.push(event(
        "request_status_changed",
        "request_intent",
        intent.id,
        actor,
        moved(
            &intent,
            title_id,
            "requested",
            "approved",
            None,
            Some(&library),
        ),
    ));
    tx.append(events).await?;
    let made = row(tx.conn(), intent.id)
        .await?
        .ok_or(sqlx::Error::RowNotFound)?;
    Ok(Decision::Made(Box::new(made)))
}

/// The profile an edition asked in 4K gets of its own. None: the one it follows is of that quality.
async fn lane_beside(
    conn: &mut PgConnection,
    choice: &LibraryChoice,
    tmdb: i64,
    key: &str,
) -> Result<Option<String>, sqlx::Error> {
    let Some((wanted, _)) = choice.profiles.first() else {
        return Ok(None);
    };
    let Some(library) = defined::read(&mut *conn, &choice.id).await? else {
        return Ok(None);
    };
    let title = own::of(&mut *conn, &library.id, "movie", &[tmdb])
        .await?
        .pop();
    let follows = cuts::profile(&mut *conn, &library.id, tmdb, key)
        .await?
        .or_else(|| title.and_then(|t| t.profile))
        .or(library.definition.choices.profile);
    let served = follows.is_some_and(|f| choice.profiles.iter().any(|(id, _)| *id == f));
    Ok((!served).then(|| wanted.clone()))
}

/// The title takes the profile its library serves the request's quality with, unless the one it
/// follows is of that quality already, and its folder goes where the library keeps that profile's
/// titles. What changed, for the journal.
async fn served(
    conn: &mut PgConnection,
    choice: &LibraryChoice,
    (kind, tmdb, title): (&str, i64, &str),
    title_id: Option<i64>,
    actor: &str,
) -> Result<Option<NewEvent>, sqlx::Error> {
    let Some((wanted, _)) = choice.profiles.first() else {
        return Ok(None);
    };
    let Some(library) = defined::read(conn, &choice.id).await? else {
        return Ok(None);
    };
    let default = library.definition.choices.profile.as_deref();
    let before = own::of(conn, &library.id, kind, &[tmdb])
        .await?
        .pop()
        .unwrap_or_else(|| Own {
            tmdb,
            ..Own::default()
        });
    let follows = before.profile.as_deref().or(default);
    if follows.is_some_and(|f| choice.profiles.iter().any(|(id, _)| id == f)) {
        return Ok(None);
    }
    let after = Own {
        profile: (default != Some(wanted.as_str())).then(|| wanted.clone()),
        ..before.clone()
    };
    let changed = own::set(conn, &library.id, kind, std::slice::from_ref(&after), actor).await?;
    if changed.is_empty() {
        return Ok(None);
    }
    folder::follow_profile(conn, &library.id, (kind, tmdb, title), None, actor).await?;
    let label = |id: &str| {
        choice
            .profiles
            .iter()
            .find(|(known, _)| known == id)
            .map_or_else(|| id.to_string(), |(_, label)| label.clone())
    };
    Ok(Some(
        own::Told {
            kind,
            title_id,
            title,
            library: &library,
            before: &before,
            after: &after,
            actor,
            reason: Some("Requested in this quality"),
        }
        .event(label),
    ))
}

/// Decline a request with its reason, in the caller's transaction. Only a request waiting for the
/// owner is declined; the reason reaches the viewer.
pub async fn decline_in(
    tx: &mut JournalTx,
    id: i64,
    reason: &str,
    actor: &str,
) -> Result<Decision, sqlx::Error> {
    let intent = match decidable(tx, id, actor).await? {
        Ok(intent) => intent,
        Err(refusal) => return Ok(Decision::Refused(refusal)),
    };
    let title_id = catalog::titles_by_tmdb(tx.conn(), &intent.kind, intent.tmdb_id)
        .await?
        .first()
        .copied();
    let (seasons, episode) = scope_of(&intent);
    sqlx::query(
        "INSERT INTO native_requests (intent_id, library_id, seasons, episode, state, reason,
                                      decided_by)
         VALUES ($1, NULL, $2, $3, 'declined', $4, $5)",
    )
    .bind(intent.id)
    .bind(&seasons)
    .bind(episode)
    .bind(reason)
    .bind(actor)
    .execute(tx.conn())
    .await?;
    // A declined request holds its episode no longer: its viewer may ask for it again.
    sqlx::query("UPDATE request_intents SET owner_declined = true WHERE id = $1")
        .bind(intent.id)
        .execute(tx.conn())
        .await?;
    tx.append_one(event(
        "request_status_changed",
        "request_intent",
        intent.id,
        actor,
        moved(
            &intent,
            title_id,
            "requested",
            "declined",
            Some(reason),
            None,
        ),
    ))
    .await?;
    let made = row(tx.conn(), intent.id)
        .await?
        .ok_or(sqlx::Error::RowNotFound)?;
    Ok(Decision::Made(Box::new(made)))
}

/// Ask for a request's search again (Search again): an approved or failed request is Approved
/// with no reason and a search asked for. Others are refused with their state.
pub async fn ask_search_in(
    tx: &mut JournalTx,
    id: i64,
    actor: &str,
    profile: &crate::policy::ActivePolicy,
) -> Result<Decision, sqlx::Error> {
    let Some(before) = row(tx.conn(), id).await? else {
        return Ok(Decision::Refused(match state_of(tx.conn(), id).await? {
            Some((status, reason)) if status == "declined" => Refusal::Declined(reason),
            Some((status, _)) => Refusal::Decided(status),
            None => Refusal::NotNative,
        }));
    };
    sqlx::query("SELECT intent_id FROM native_requests WHERE intent_id = $1 FOR UPDATE")
        .bind(id)
        .execute(tx.conn())
        .await?;
    let before = row(tx.conn(), id).await?.unwrap_or(before);
    if !matches!(before.state.as_str(), "approved" | "failed") {
        return Ok(Decision::Refused(match before.state.as_str() {
            "declined" => Refusal::Declined(before.reason),
            other => Refusal::Decided(other.to_string()),
        }));
    }
    if !store::targets::can_reopen(
        tx.conn(),
        id,
        before.library_id.as_deref().unwrap_or_default(),
        None,
        profile,
    )
    .await?
    {
        return Ok(Decision::Refused(Refusal::ChooseLibrary));
    }
    sqlx::query(
        "UPDATE native_requests SET state = 'approved', reason = NULL, search_asked_at = now(),
                                    changed_at = now()
         WHERE intent_id = $1",
    )
    .bind(id)
    .execute(tx.conn())
    .await?;
    if before.state != "approved"
        && let Some(intent) = store::intent_on(tx.conn(), id).await?
    {
        let title_id = catalog::titles_by_tmdb(tx.conn(), &intent.kind, intent.tmdb_id)
            .await?
            .first()
            .copied();
        tx.append_one(event(
            "request_status_changed",
            "request_intent",
            id,
            actor,
            moved(
                &intent,
                title_id,
                &before.state,
                "approved",
                None,
                before.library_id.as_deref(),
            ),
        ))
        .await?;
    }
    let made = row(tx.conn(), id).await?.ok_or(sqlx::Error::RowNotFound)?;
    Ok(Decision::Made(Box::new(made)))
}

/// The import that failed for a particular movie or episode.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RetryImport {
    pub id: i64,
    pub episode: Option<(i32, i32)>,
}

/// What the library and its media server show of one part of a request: the movie, or one
/// episode.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Part {
    /// The media server lists it in the library's section.
    Listed,
    /// Its import is open, or done and not listed yet; with what holds it.
    Importing(Option<String>),
    /// Its grab is on its way.
    Downloading,
    /// Its grab or import failed. Only this request's retryable import has an id.
    Failed(String, Option<RetryImport>),
    /// Nothing of it yet.
    Waiting,
}

/// What `part` reads: listed, the newest grab's act state and error, its import's state, why it
/// closed and what it waits for, and whether a failure of either came after the request's last
/// search. Last is the import id, only for the request that owns both rows.
type PartRow = (
    bool,
    Option<String>,
    Option<String>,
    Option<String>,
    Option<String>,
    Option<String>,
    bool,
    Option<i64>,
);

/// The approval governs the first search and later retries. Older requests
/// without that choice can still carry an edition on the latest movie grab.
pub async fn movie_edition(
    pool: &PgPool,
    intent: i64,
    library: &str,
    tmdb: i64,
) -> Result<Option<String>, sqlx::Error> {
    sqlx::query_scalar(
        "SELECT coalesce(
           (SELECT n.approved_edition FROM native_requests n JOIN request_intents i ON i.id = n.intent_id
            WHERE n.intent_id = $1 AND n.library_id = $2 AND i.kind = 'movie' AND i.tmdb_id = $3),
           (SELECT nullif(btrim(edition), '') FROM native_grabs
            WHERE intent_id = $1 AND library_id = $2 AND kind = 'movie' AND tmdb_id = $3
            ORDER BY act_id DESC LIMIT 1))",
    )
    .bind(intent)
    .bind(library)
    .bind(tmdb)
    .fetch_one(pool)
    .await
}

/// One part of a request as it stands: listed by the media server; else what the newest grab of
/// it and that grab's import say. A grab or an import that failed before `since` (the request's
/// last search taken) is the past: the part waits for what that search does.
///
/// Listed, one reading for owner and viewer, from either source: the request's fulfillment
/// (`native_fulfillments`, written when its import closed `imported` on Plex's read-back of the
/// placed file, import part 3) for a part Singularr imported; or a file of it in the Native
/// library's Plex section as the server's pass read it, for a title Plex already held (#66).
/// The library keeps a title in one quality, so its 4K file also meets a request for HD.
/// A title alone cannot prove the cut. When this request's latest movie grab asks
/// for an edition, require its import's Plex confirmation, even if the library
/// already has a different edition or another viewer has grabbed the title.
/// Use that same grab for progress and Retry. The fulfillment row is the
/// first for the movie, so it can point to an older cut. Check the current
/// cut's own import reached imported, even when the first row was kept.
/// For a choice made before a grab, a second viewer may share the first
/// viewer's search. Accept a fresh Plex edition on a readable part, or
/// a matching import Plex confirmed in this library since approval. Neither
/// path shares another viewer's download progress, failure or Retry.
pub async fn part<'e>(
    pool: impl sqlx::PgExecutor<'e>,
    library: &str,
    kind: &str,
    tmdb: i64,
    episode: Option<(i32, i32)>,
    since: Option<DateTime<Utc>>,
    intent: i64,
) -> Result<Part, sqlx::Error> {
    let (season, number) = episode.unzip();
    let row: PartRow = sqlx::query_as(
        "SELECT CASE WHEN receipt.target_revision IS NOT NULL THEN EXISTS (
                   SELECT FROM request_plex_parts p JOIN defined_libraries d ON p.library=d.id
                   WHERE p.library=$1 AND receipt.target_library=$1 AND NOT d.archived
                     AND d.revision=receipt.target_library_revision AND p.kind=$2 AND p.tmdb_id=$3
                     AND p.is_4k>=receipt.is_4k AND ($4::integer IS NULL
                          OR (p.season_number=$4 AND $5::integer=ANY(p.episode_numbers)))
                     AND (own.cut IS NULL OR (lower(btrim(p.arr_edition))=lower(own.cut)
                          AND lower(btrim(p.edition))=lower(own.cut)
                          AND (own.approved IS NULL OR p.seen_at>=own.approved))))
                ELSE (EXISTS (SELECT 1 FROM copies c
                        JOIN defined_plex_sections p ON p.library = c.library_id AND p.source = c.engine
                        JOIN titles t ON t.id = c.title_id
                        WHERE p.id = $1 AND t.kind = $2 AND t.tmdb_id = $3
                          AND CASE WHEN c.media_info->>'resolution' ~ '^[1-9][0-9]{1,4}x[1-9][0-9]{1,4}$'
                                   THEN split_part(c.media_info->>'resolution','x',1)::integer < 3200 ELSE true END
                          AND ((own.cut IS NULL AND EXISTS (
                                   SELECT 1 FROM title_server ts
                                   WHERE ts.server=c.engine AND ts.library_id=c.library_id AND ts.title_id=c.title_id
                                     AND ts.item_number=c.engine_title_id
                                     AND CASE WHEN $2='movie' THEN c.engine_file_id=ANY(ts.readable_movie_parts)
                                              ELSE c.engine_file_id=ANY(ts.readable_episode_parts) END))
                               OR (own.approved IS NOT NULL AND own.act_id IS NULL
                                AND lower(btrim(c.arr_edition)) = lower(own.cut)
                                AND EXISTS (SELECT 1 FROM title_server ts
                                            WHERE ts.server = c.engine AND ts.library_id = c.library_id
                                              AND ts.title_id = c.title_id AND ts.seen_at >= own.approved
                                              AND ts.item_number = c.engine_title_id
                                              AND lower(btrim(ts.edition)) = lower(own.cut)
                                              AND c.engine_file_id = ANY(ts.readable_movie_parts))))
                          AND ($4::integer IS NULL
                               OR (c.season_number = $4 AND $5::integer = ANY (c.episode_numbers))))
                OR (own.approved IS NOT NULL AND EXISTS (
                      SELECT 1 FROM native_imports other JOIN defined_libraries d
                        ON d.id = other.library_id AND d.revision = other.library_revision
                      WHERE other.library_id = $1 AND other.kind = 'movie' AND other.tmdb_id = $3
                        AND other.intent_id <> $7 AND other.state = 'imported'
                        AND btrim(other.edition) = own.cut AND other.closed_at >= own.approved))
                OR EXISTS (SELECT 1 FROM native_fulfillments f
                           WHERE f.reference = 'intent:' || $7::bigint
                             AND (own.cut IS NULL OR (n.state = 'imported' AND btrim(n.edition) = own.cut))
                             AND f.scope = CASE WHEN $4::integer IS NULL THEN 'movie'
                                                ELSE 's' || $4::integer || 'e' || $5::integer END))
                 AND NOT (EXISTS (SELECT FROM request_plex_parts p
                          WHERE p.library=$1 AND p.kind=$2 AND p.tmdb_id=$3 AND p.is_4k
                            AND ($4::integer IS NULL OR (p.season_number=$4 AND $5=ANY(p.episode_numbers))))
                     AND NOT EXISTS (SELECT FROM request_plex_parts p
                          WHERE p.library=$1 AND p.kind=$2 AND p.tmdb_id=$3 AND NOT p.is_4k
                            AND ($4::integer IS NULL OR (p.season_number=$4 AND $5=ANY(p.episode_numbers)))
                            AND (own.cut IS NULL OR lower(btrim(p.edition))=lower(own.cut)))) END,
                a.state, a.error, n.state, n.closed_why, n.wait_reason,
                coalesce($6::timestamptz IS NOT NULL
                         AND coalesce(n.closed_at, a.settled_at, a.updated_at) >= $6, false),
                CASE WHEN g.intent_id = $7 AND n.intent_id = $7 AND n.state IN ('failed', 'refused')
                     THEN n.id END
         FROM (SELECT 1) one
         LEFT JOIN request_intents receipt ON receipt.id=$7
         LEFT JOIN (SELECT act_id, nullif(btrim(edition), '') AS cut FROM native_grabs
                    WHERE $2 = 'movie' AND intent_id = $7 AND library_id = $1
                      AND kind = $2 AND tmdb_id = $3
                    ORDER BY act_id DESC LIMIT 1) latest ON true
         LEFT JOIN (SELECT r.decided_at AS approved, r.approved_edition AS cut
                    FROM native_requests r JOIN request_intents i ON i.id = r.intent_id
                    WHERE r.intent_id = $7 AND r.library_id = $1 AND $2 = 'movie'
                      AND i.kind = $2 AND i.tmdb_id = $3 AND r.approved_edition IS NOT NULL) choice ON true
         CROSS JOIN LATERAL (SELECT latest.act_id, coalesce(choice.cut, latest.cut) AS cut,
                                    choice.approved) own
         LEFT JOIN LATERAL (SELECT g.act_id, g.intent_id FROM native_grabs g
                            WHERE g.library_id = $1 AND g.kind = $2 AND g.tmdb_id = $3
                              AND (($2 = 'show' AND g.intent_id = $7)
                                   OR ($2 = 'movie' AND (g.act_id = own.act_id OR
                                   (own.cut IS NULL AND own.act_id IS NULL AND g.intent_id IS NULL))))
                              AND ($4::integer IS NULL
                                   OR (g.season = $4 AND $5::integer = ANY (g.episodes)))
                            ORDER BY g.act_id DESC LIMIT 1) g ON true
         LEFT JOIN acts a ON a.id = g.act_id
         LEFT JOIN native_imports n ON n.grab_act_id = g.act_id
                                    AND (own.cut IS NULL OR n.intent_id = $7)",
    )
    .bind(library)
    .bind(kind)
    .bind(tmdb)
    .bind(season)
    .bind(number)
    .bind(since)
    .bind(intent)
    .fetch_one(pool)
    .await?;
    let (listed, act_state, act_error, import_state, closed_why, wait_reason, recent, retry) = row;
    if listed {
        return Ok(Part::Listed);
    }
    if let Some(state) = import_state {
        return Ok(match state.as_str() {
            "failed" | "refused" | "cancelled" if recent => Part::Failed(
                closed_why.unwrap_or_else(|| "The import failed.".to_string()),
                retry.map(|id| RetryImport { id, episode }),
            ),
            "failed" | "refused" | "cancelled" => Part::Waiting,
            _ => Part::Importing(wait_reason),
        });
    }
    Ok(match act_state.as_deref() {
        None => Part::Waiting,
        Some("failed" | "cancelled") if recent => Part::Failed(
            act_error.unwrap_or_else(|| "The grab failed.".to_string()),
            None,
        ),
        Some("failed" | "cancelled") => Part::Waiting,
        Some(_) => Part::Downloading,
    })
}

/// Serialize both Retry paths with Search again and reject a stale failure.
pub async fn lock_failed(conn: &mut PgConnection, before: &NativeRow) -> Result<bool, sqlx::Error> {
    let current = sqlx::query_scalar::<_, i64>(
        "SELECT intent_id FROM native_requests
         WHERE intent_id = $1 AND state = 'failed' AND library_id = $2
           AND searched_at IS NOT DISTINCT FROM $3
           AND search_asked_at IS NOT DISTINCT FROM $4
         FOR UPDATE",
    )
    .bind(before.intent_id)
    .bind(before.library_id.as_deref())
    .bind(before.searched_at)
    .bind(before.search_asked_at)
    .fetch_optional(conn)
    .await?;
    Ok(current.is_some())
}

/// The import row is already locked. A search or a later grab might have
/// superseded the failure while Retry waited. Serialize the decision with
/// Search again, then read the same episode on this connection.
pub async fn still_failed(
    conn: &mut PgConnection,
    before: &NativeRow,
    target: RetryImport,
) -> Result<bool, sqlx::Error> {
    let Some(library) = before.library_id.as_deref() else {
        return Ok(false);
    };
    if !lock_failed(conn, before).await? {
        return Ok(false);
    }
    let latest = part(
        conn,
        library,
        &before.kind,
        before.tmdb_id,
        target.episode,
        before.searched_at,
        before.intent_id,
    )
    .await?;
    Ok(matches!(latest, Part::Failed(_, Some(now)) if now == target))
}

/// The exact failure the request shows, with the import it can retry, if any.
pub fn failure(parts: &[Part]) -> Option<(&str, Option<RetryImport>)> {
    parts.iter().find_map(|p| match p {
        Part::Failed(why, import) => Some((why.as_str(), *import)),
        _ => None,
    })
}

/// A request's state from its parts: Available once every part is listed; else Failed when a
/// part failed, Importing when one imports, Downloading when one downloads; else what the
/// request's own row says (Approved, or Failed by its search), with its reason. A season with no
/// aired episode has no part: it is not available.
pub fn reading(stored: (&str, Option<&str>), parts: &[Part]) -> (String, Option<String>) {
    if !parts.is_empty() && parts.iter().all(|p| *p == Part::Listed) {
        return ("available".into(), None);
    }
    if let Some((why, _)) = failure(parts) {
        return ("failed".into(), clean_reason(why));
    }
    if let Some(Part::Importing(why)) = parts.iter().find(|p| matches!(p, Part::Importing(_))) {
        return ("importing".into(), why.as_deref().and_then(clean_reason));
    }
    if parts.contains(&Part::Downloading) {
        return ("downloading".into(), None);
    }
    let (state, reason) = stored;
    let state = if matches!(state, "approved" | "failed") {
        state
    } else {
        "approved"
    };
    let reason = if parts.is_empty() && reason.is_none() {
        Some(NOT_AIRED.to_string())
    } else {
        reason.map(str::to_string)
    };
    (state.to_string(), reason)
}

/// Write a request's new state and reason, if it still reads as the caller read it, with its
/// event when the state moved. Returns whether the state moved.
pub async fn settle(
    pool: &PgPool,
    journal: &Journal,
    before: &NativeRow,
    state: &str,
    reason: Option<&str>,
    actor: &str,
) -> Result<bool, sqlx::Error> {
    if before.state == state && before.reason.as_deref() == reason {
        return Ok(false);
    }
    let mut tx = journal.begin(pool).await?;
    let moved = settle_in(&mut tx, before, state, reason, actor).await?;
    tx.commit().await?;
    Ok(moved)
}

/// A search's end: the request's state and reason as the search leaves them (when it still reads
/// as the caller read it, with its event when the state moved), and the ask that search answered
/// (`asked`, as the search was taken) no longer asked for, in one transaction. An ask made since
/// (Search again during the search) stays. Returns whether the state moved.
pub async fn searched(
    pool: &PgPool,
    journal: &Journal,
    before: &NativeRow,
    state: &str,
    reason: Option<&str>,
    asked: Option<DateTime<Utc>>,
    actor: &str,
) -> Result<bool, sqlx::Error> {
    let mut tx = journal.begin(pool).await?;
    let moved = if before.state == state && before.reason.as_deref() == reason {
        false
    } else {
        settle_in(&mut tx, before, state, reason, actor).await?
    };
    sqlx::query(
        "UPDATE native_requests SET search_asked_at = NULL
         WHERE intent_id = $1 AND search_asked_at IS NOT DISTINCT FROM $2",
    )
    .bind(before.intent_id)
    .bind(asked)
    .execute(tx.conn())
    .await?;
    tx.commit().await?;
    Ok(moved)
}

/// [`settle`] in the caller's transaction.
async fn settle_in(
    tx: &mut JournalTx,
    before: &NativeRow,
    state: &str,
    reason: Option<&str>,
    actor: &str,
) -> Result<bool, sqlx::Error> {
    let done = sqlx::query(
        "UPDATE native_requests SET state = $2, reason = $3, changed_at = now()
         WHERE intent_id = $1 AND state = $4 AND reason IS NOT DISTINCT FROM $5",
    )
    .bind(before.intent_id)
    .bind(state)
    .bind(reason)
    .bind(&before.state)
    .bind(&before.reason)
    .execute(tx.conn())
    .await?
    .rows_affected()
        == 1;
    let moved_now = done && before.state != state;
    if moved_now && let Some(intent) = store::intent_on(tx.conn(), before.intent_id).await? {
        let title_id = catalog::titles_by_tmdb(tx.conn(), &intent.kind, intent.tmdb_id)
            .await?
            .first()
            .copied();
        tx.append_one(event(
            "request_status_changed",
            "request_intent",
            before.intent_id,
            actor,
            moved(
                &intent,
                title_id,
                &before.state,
                state,
                reason,
                before.library_id.as_deref(),
            ),
        ))
        .await?;
    }
    Ok(moved_now)
}

/// Follow complete Plex passes, including ones after an interrupted worker.
/// The inventory and any transitions commit together. Nothing asks for a new search.
/// A listing was written: of its `complete` libraries, each with the files it listed, note that what
/// is not there is not there, and settle the requests that were available. A catalog mismatch
/// cannot prove absence: the files usable here are compared with the listing's.
pub async fn inventory_checked(
    tx: &mut JournalTx,
    server: &str,
    complete: &[(String, i64)],
    at: DateTime<Utc>,
) -> Result<(), sqlx::Error> {
    sqlx::query("DELETE FROM request_inventory_checks WHERE server=$1")
        .bind(server)
        .execute(tx.conn())
        .await?;
    let (libraries, files): (Vec<String>, Vec<i64>) = complete.iter().cloned().unzip();
    let checked: Vec<String> = sqlx::query_scalar(
        "INSERT INTO request_inventory_checks(server,library_id,library_revision,observed_at)
         SELECT p.source,d.id,d.revision,$3
         FROM defined_plex_sections p JOIN defined_libraries d ON d.id=p.id
         JOIN unnest($2::text[],$4::bigint[]) AS e(library,expected) ON e.library=p.library
         WHERE p.source=$1 AND e.expected=(SELECT count(*) FROM request_plex_parts q
             WHERE q.library=p.id AND q.is_4k IS NOT NULL)
         ON CONFLICT(library_id) DO UPDATE SET server=excluded.server,
             library_revision=excluded.library_revision,observed_at=excluded.observed_at
         RETURNING library_id",
    )
    .bind(server)
    .bind(&libraries)
    .bind(at)
    .bind(&files)
    .fetch_all(tx.conn())
    .await?;
    let complete: Vec<String> =
        sqlx::query_scalar("SELECT library FROM defined_plex_sections WHERE id=ANY($1)")
            .bind(checked)
            .fetch_all(tx.conn())
            .await?;
    reconcile_availability(tx, server, &complete, at).await?;
    store::history_held(tx.conn()).await?;
    Ok(())
}

pub async fn reconcile_availability(
    tx: &mut JournalTx,
    server: &str,
    sections: &[String],
    observed: DateTime<Utc>,
) -> Result<usize, sqlx::Error> {
    if sections.is_empty() {
        return Ok(0);
    }
    let changed: Vec<(i64, bool, bool)> = sqlx::query_as(include_str!("availability.sql"))
        .bind(server)
        .bind(sections)
        .bind(observed)
        .fetch_all(tx.conn())
        .await?;
    let mut events = Vec::new();
    for (id, was_missing, missing) in changed {
        if missing {
            sqlx::query("UPDATE request_intents SET availability_retired=true WHERE id=$1 AND NOT availability_retired")
                .bind(id).execute(tx.conn()).await?;
        }
        if missing == was_missing {
            continue;
        }
        let intent = store::intent_on(tx.conn(), id)
            .await?
            .ok_or(sqlx::Error::RowNotFound)?;
        let receipt = row(tx.conn(), id).await?.ok_or(sqlx::Error::RowNotFound)?;
        let (from, to) = if missing {
            ("available", "removed")
        } else {
            ("removed", "available")
        };
        let title_id = catalog::titles_by_tmdb(tx.conn(), &intent.kind, intent.tmdb_id)
            .await?
            .first()
            .copied();
        events.push(event(
            "request_status_changed",
            "request_intent",
            id,
            "requests:inventory",
            moved(
                &intent,
                title_id,
                from,
                to,
                None,
                receipt.library_id.as_deref(),
            ),
        ));
    }
    let count = events.len();
    if count > 0 {
        tx.append(events).await?;
    }
    Ok(count)
}

/// Settle the viewer's already reserved decisions inside the fenced journal.
/// Only the terminal receipt is written. No monitored scope, grab or file changes.
pub(super) async fn settle_withdrawals(
    pool: &PgPool,
    journal: &Journal,
) -> Result<(), sqlx::Error> {
    let pending: Vec<(i64, i64)> = sqlx::query_as(
        "SELECT w.intent_id,i.plex_account_id
        FROM request_withdrawals w JOIN request_intents i ON i.id=w.intent_id
        WHERE w.settled_at IS NULL ORDER BY w.id LIMIT 100",
    )
    .fetch_all(pool)
    .await?;
    let mut held = std::collections::HashSet::new();
    for (id, account) in pending {
        if held.contains(&account) {
            continue;
        }
        match settle_withdrawal(pool, journal, id, account).await {
            Ok(()) => {}
            Err(e) if crate::core::store::lock_timed_out(&e) => {
                held.insert(account);
                tracing::warn!(
                    intent = id,
                    "withdrawing this request will retry on the next intake"
                );
            }
            Err(e) => return Err(e),
        }
    }
    Ok(())
}

async fn settle_withdrawal(
    pool: &PgPool,
    journal: &Journal,
    id: i64,
    account: i64,
) -> Result<(), sqlx::Error> {
    let mut tx = journal.begin(pool).await?;
    store::bound_lock_waits(tx.conn(), std::time::Duration::from_secs(3)).await?;
    sqlx::query("SELECT lock_request_viewer($1)")
        .bind(account)
        .execute(tx.conn())
        .await?;
    sqlx::query("SELECT id FROM request_intents WHERE id=$1 FOR UPDATE")
        .bind(id)
        .execute(tx.conn())
        .await?;
    if sqlx::query("UPDATE request_withdrawals SET settled_at=clock_timestamp() WHERE intent_id=$1 AND settled_at IS NULL")
            .bind(id).execute(tx.conn()).await?.rows_affected()!=1 {return Ok(())}
    let intent = store::intent_on(tx.conn(), id)
        .await?
        .ok_or(sqlx::Error::RowNotFound)?;
    let (seasons, episode) = scope_of(&intent);
    let reason = "Withdrawn by the requester.";
    let actor = "requests:viewer";
    sqlx::query(
        "INSERT INTO native_requests(intent_id,seasons,episode,state,reason,decided_by)
           VALUES($1,$2,$3,'declined',$4,$5)",
    )
    .bind(id)
    .bind(seasons)
    .bind(episode)
    .bind(reason)
    .bind(actor)
    .execute(tx.conn())
    .await?;
    sqlx::query("UPDATE request_intents SET owner_declined=true WHERE id=$1")
        .bind(id)
        .execute(tx.conn())
        .await?;
    tx.append_one(event(
        "request_status_changed",
        "request_intent",
        id,
        actor,
        moved(&intent, None, "requested", "withdrawn", Some(reason), None),
    ))
    .await?;
    tx.commit().await?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_scope_is_covered_by_its_own_choice_or_a_broader_one() {
        let show = [(None, None, true)];
        assert!(covered(&show, Some(1), None));
        assert!(covered(&show, Some(2), Some(3)));
        // Specials only by their own choice.
        assert!(!covered(&show, Some(0), Some(1)));
        let off = [(None, None, true), (Some(1), Some(2), false)];
        assert!(!covered(&off, Some(1), None), "an episode set off");
        assert!(!covered(&off, Some(1), Some(2)));
        assert!(covered(&off, Some(1), Some(3)));
        let season = [(Some(2), None, true)];
        assert!(covered(&season, Some(2), Some(5)));
        assert!(!covered(&season, Some(1), Some(1)));
        assert!(!covered(&[], None, None));
        assert!(covered(&[(None, None, true)], None, None));
        assert!(!covered(&[(None, None, false)], None, None));
    }

    #[test]
    fn retry_follows_the_failure_shown_for_a_season_with_two_failed_imports() {
        let first = RetryImport {
            id: 32,
            episode: Some((1, 2)),
        };
        let second = RetryImport {
            id: 41,
            episode: Some((1, 3)),
        };
        let mut parts = [
            Part::Listed,
            Part::Failed("Missing file".into(), Some(first)),
            Part::Failed("No space".into(), Some(second)),
        ];
        for (message, target) in [("Missing file", first), ("No space", second)] {
            let (_, why) = reading(("approved", None), &parts);
            assert_eq!(why.as_deref(), Some(message));
            assert_eq!(failure(&parts), Some((message, Some(target))));
            parts[1] = Part::Importing(None);
        }
    }

    #[test]
    fn a_request_reads_available_only_once_every_part_is_listed() {
        let stored = ("approved", None);
        assert_eq!(
            reading(stored, &[Part::Listed, Part::Listed]).0,
            "available"
        );
        assert_eq!(
            reading(stored, &[Part::Listed, Part::Importing(None)]).0,
            "importing"
        );
        assert_eq!(
            reading(stored, &[Part::Downloading, Part::Waiting]).0,
            "downloading"
        );
        assert_eq!(
            reading(
                stored,
                &[Part::Importing(None), Part::Failed("No space".into(), None)]
            ),
            ("failed".to_string(), Some("No space".to_string()))
        );
        assert_eq!(
            reading(("failed", Some("No release")), &[Part::Waiting]),
            ("failed".to_string(), Some("No release".to_string()))
        );
        assert_eq!(
            reading(stored, &[]),
            ("approved".to_string(), Some(NOT_AIRED.to_string()))
        );
    }

    #[test]
    fn a_reason_is_kept_plain_and_short() {
        assert_eq!(clean_reason("  a\nb  ").as_deref(), Some("a b"));
        assert_eq!(clean_reason(" \t "), None);
        assert_eq!(clean_reason(&"x".repeat(900)).unwrap().len(), REASON_MAX);
    }

    fn intent(kind: &str, seasons: &[i32], episode: Option<i32>, outcome: Value) -> RequestIntent {
        RequestIntent {
            id: 7,
            site: "plex".to_string(),
            requested_by: "Friend".to_string(),
            seerr_user_id: None,
            is_4k: false,
            kind: kind.to_string(),
            tmdb_id: 1396,
            seasons: seasons.to_vec(),
            episode_number: episode,
            title: Some("Asked title".to_string()),
            year: None,
            episode_state: None,
            asked_at: Utc::now(),
            state: "shadow".to_string(),
            processed_at: None,
            outcome: Some(outcome),
            native_state: Some("requested".to_string()),
            withdrawn: false,
            preferred_edition: None,
            native_reason: None,
            native_seasons: None,
            native_edition: None,
            destination: None,
            choose_library: None,
        }
    }

    /// Approval refuses what the title's record does not list, in the words a monitoring choice
    /// is refused with, and more seasons than one request may name; a trimmed request is read by
    /// the seasons the request rules approved.
    #[test]
    fn a_scope_the_record_does_not_list_is_refused() {
        let record = Record {
            title: "Breaking Bad".to_string(),
            seasons: vec![0, 1, 2],
            episodes: Some((1, vec![1, 2, 3])),
            ..Record::default()
        };
        let asked = json!({"gate": {"result": "approve"}});
        let show = |seasons: &[i32], episode| intent("show", seasons, episode, asked.clone());
        assert_eq!(unlisted(&show(&[1, 2], None), &record), None);
        assert_eq!(
            unlisted(&show(&[1, 5], None), &record),
            Some(Refusal::NotListed(
                "Season 5 is not listed for this show.".to_string()
            ))
        );
        // Trimmed to the listed seasons: the unlisted one is not in its scope.
        let trimmed = json!({"gate": {"result": "trim", "approved": [1, 2]}});
        assert_eq!(
            unlisted(&intent("show", &[1, 2, 5], None, trimmed), &record),
            None
        );
        assert_eq!(unlisted(&show(&[1], Some(3)), &record), None);
        let refusal = unlisted(&show(&[1], Some(9)), &record).unwrap();
        assert_eq!(
            refusal.words(),
            ("Not listed", "Season 1 lists no episode 9.".to_string())
        );
        // An episode of a season whose episodes were not read is not listed.
        assert!(unlisted(&show(&[2], Some(1)), &record).is_some());
        let many: Vec<i32> = (0..=100).collect();
        assert_eq!(
            unlisted(&show(&many, None), &record),
            Some(Refusal::TooMany)
        );
        assert_eq!(
            unlisted(&intent("movie", &[], None, asked.clone()), &record),
            None
        );
    }
}
