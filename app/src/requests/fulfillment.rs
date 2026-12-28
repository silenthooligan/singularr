//! One viewer intent, one exact episode. Remote reads happen outside transactions.
//! The request row serializes all local transitions, including the initial approval.
use crate::acquire::{
    acts,
    episode::{self, EpisodeCandidate},
    service::AcquireError,
};
use crate::core::{
    auth::Caller,
    error::AppResult,
    journal::{Journal, JournalTx, event},
    model::{Area, Need},
    outbox::{self, EnqueueError, Outbox},
};
use crate::engines::{EpisodeIdentity, service::EngineSet};
use serde::Serialize;
use serde_json::{Value, json};
use sqlx::{PgConnection, PgPool};
use std::collections::{HashMap, hash_map::Entry};
use utoipa::ToSchema;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, ToSchema, sqlx::Type)]
#[serde(rename_all = "camelCase")]
#[sqlx(type_name = "text", rename_all = "camelCase")]
pub enum EpisodeState {
    Requested,
    Declined,
    Failed,
    Approved,
    Importing,
    AwaitingPlex,
    Available,
}

#[derive(Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct DownloadChoice {
    pub download_id: String,
    pub selection: String,
    pub name: String,
}

#[derive(Serialize, ToSchema)]
pub struct EpisodeActions {
    pub approve: bool,
    pub import: bool,
    pub verify: bool,
}

#[derive(Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct EpisodeFulfillment {
    pub intent_id: i64,
    pub tmdb_id: i64,
    pub title: Option<String>,
    pub season: i32,
    pub episode: i32,
    pub state: EpisodeState,
    pub act_id: Option<i64>,
    pub act_status: Option<String>,
    pub candidates: Vec<DownloadChoice>,
    pub allowed: EpisodeActions,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub issue: Option<String>,
}

#[derive(sqlx::FromRow)]
struct Facts {
    id: i64,
    tmdb_id: i64,
    season: i32,
    episode: i32,
    title: Option<String>,
    episode_tmdb_id: Option<i64>,
    episode_tvdb_id: Option<i64>,
    state: EpisodeState,
    intent_state: String,
    gate: Option<String>,
    version: i64,
    act_id: Option<i64>,
    act_state: Option<String>,
    download_id: Option<String>,
    selection: Option<String>,
    source: Value,
    verified_source: Option<Value>,
}

impl Facts {
    fn approvable(&self) -> bool {
        self.intent_state != "failed" && self.gate.as_deref() != Some("decline")
    }
    fn same_download(&self, selected: &str) -> bool {
        self.download_id
            .as_deref()
            .is_some_and(|d| d.eq_ignore_ascii_case(selected))
    }
    fn replay(&self, download: &str, selection: &str) -> Result<bool> {
        if self.same_download(download) && self.selection.as_deref() != Some(selection) {
            return Err(conflict(
                "This download is linked to a different selection. Refresh the request.",
            ));
        }
        Ok(self.same_download(download))
    }
    fn identity(&self) -> EpisodeIdentity {
        EpisodeIdentity {
            tmdb_id: self.tmdb_id,
            season: self.season,
            episode: self.episode,
            tmdb_episode_id: self.episode_tmdb_id,
            tvdb_episode_id: self.episode_tvdb_id,
        }
    }
    fn target(&self, c: &EpisodeCandidate) -> acts::EpisodeTarget {
        acts::EpisodeTarget {
            intent: self.id,
            identity: self.identity(),
            series: c.series_id,
            native_episode: c.episode_id,
        }
    }
}

pub struct Workflow<'a> {
    pub pool: &'a PgPool,
    pub journal: &'a Journal,
    pub engines: &'a EngineSet,
    pub sync: bool,
    pub rules: &'a crate::requests::rules::Rules,
}

type Result<T> = std::result::Result<T, AcquireError>;

/// The approval's answer while a portal transaction holds the viewer past intake's wait (409).
const VIEWER_BUSY: &str =
    "A portal sign-in or request of this viewer is in progress. Try again in a moment.";

fn conflict(message: &str) -> AcquireError {
    AcquireError::NotOffered(message.into())
}

// Public views project only the state. The native source fingerprint, act and download
// are available to this owner-side store only.
async fn read(conn: &mut PgConnection, id: i64) -> Result<Facts> {
    let row = sqlx::query_as(
        "SELECT id,tmdb_id,season,episode,episode_tmdb_id,episode_tvdb_id,title,state,intent_state,
                gate,version,act_id,act_state,download_id,selection,source,verified_source
         FROM episode_fulfillment_facts WHERE id=$1
           AND NOT EXISTS (SELECT FROM request_withdrawals WHERE intent_id=$1)
           AND NOT EXISTS (SELECT FROM request_intents i WHERE i.id=$1 AND i.target_revision IS NOT NULL)",
    )
    .bind(id)
    .fetch_optional(&mut *conn)
    .await?;
    if let Some(facts) = row {
        return Ok(facts);
    }
    let exists: bool =
        sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM request_intents WHERE id=$1)")
            .bind(id)
            .fetch_one(conn)
            .await?;
    Err(if exists {
        conflict("This route needs a single HD episode without a saved Singularr destination.")
    } else {
        AcquireError::NotFound("That request was not found.".into())
    })
}

impl Workflow<'_> {
    async fn snapshot(&self, id: i64) -> Result<Facts> {
        let mut conn = self.pool.acquire().await?;
        read(&mut conn, id).await
    }

    async fn locked(&self, id: i64) -> Result<(JournalTx, Facts)> {
        let mut tx = self.journal.begin(self.pool).await?;
        sqlx::query("SELECT id FROM request_intents WHERE id=$1 FOR UPDATE")
            .bind(id)
            .execute(tx.conn())
            .await?;
        let facts = read(tx.conn(), id).await?;
        Ok((tx, facts))
    }

    // Identity collisions between managers cannot be resolved by a client that submits only
    // a download ID. Discard every ambiguous match before rendering or accepting that ID.
    async fn choices(&self, f: &Facts) -> Result<Vec<EpisodeCandidate>> {
        let found = episode::candidates(self.engines, f.identity()).await?;
        let mut count = HashMap::new();
        for c in &found {
            *count
                .entry(c.download_id.to_ascii_lowercase())
                .or_insert(0usize) += 1;
        }
        Ok(found
            .into_iter()
            .filter(|c| count[&c.download_id.to_ascii_lowercase()] == 1)
            .collect())
    }

    pub async fn detail(&self, id: i64) -> Result<EpisodeFulfillment> {
        let f = self.snapshot(id).await?;
        let mut issue = match f.act_state.as_deref() {
            Some(outbox::UNKNOWN) => Some(
                "Sonarr has not confirmed what happened. Check the existing action before importing again.",
            ),
            Some(outbox::FAILED) => Some(
                "The import failed. Review the action or choose a different matching download.",
            ),
            Some(outbox::CANCELLED) => {
                Some("The import was cancelled. A different matching download can be selected.")
            }
            _ if matches!(f.state, EpisodeState::Declined | EpisodeState::Failed) => {
                Some("This request was declined or failed its intake checks.")
            }
            _ => None,
        };
        let plex = self.engines.plex_server().is_some();
        let review = f.state == EpisodeState::Approved;
        let mut candidates = Vec::new();
        let identified = f.episode_tmdb_id.is_some() || f.episode_tvdb_id.is_some();
        if f.version > 0 && !identified {
            issue = Some(
                "Ask the requester to confirm this episode from its season page so its provider identity can be verified.",
            );
        } else if review && f.episode_tvdb_id.is_none() {
            issue = Some(
                "This episode has no TVDB episode mapping for Sonarr. It can still be checked in Plex.",
            );
        }
        if review && self.sync && f.episode_tvdb_id.is_some() {
            match self.choices(&f).await {
                Ok(found) => {
                    let mut conn = self.pool.acquire().await?;
                    let mut access = HashMap::new();
                    for c in found {
                        if f.same_download(&c.download_id) {
                            continue;
                        }
                        let allowed = match access.entry(c.manager.clone()) {
                            Entry::Occupied(entry) => *entry.get(),
                            Entry::Vacant(entry) => {
                                let allowed =
                                    acts::import_allowed_now(self.engines, &mut conn, entry.key())
                                        .await?;
                                *entry.insert(allowed)
                            }
                        };
                        if allowed {
                            let selection = acts::episode_selection(&c, &f.target(&c));
                            candidates.push(DownloadChoice {
                                selection,
                                download_id: c.download_id,
                                name: c.display_name,
                            });
                        }
                    }
                    if issue.is_none() && !access.is_empty() && candidates.is_empty() {
                        issue = Some("Sonarr import access is read-only.");
                    }
                }
                Err(_) => issue = Some("The matching Sonarr downloads could not be checked."),
            }
        }
        if issue.is_none() && review && !self.sync {
            issue = Some("Enable integration sync to import a download.");
        }
        if issue.is_none() && !plex && f.version > 0 {
            issue = Some("Connect Plex to verify this episode.");
        }
        Ok(EpisodeFulfillment {
            intent_id: f.id,
            tmdb_id: f.tmdb_id,
            season: f.season,
            episode: f.episode,
            title: f.title.clone(),
            state: f.state,
            act_id: f.act_id,
            allowed: EpisodeActions {
                approve: f.state == EpisodeState::Requested && f.approvable(),
                import: review && !candidates.is_empty(),
                verify: f.version > 0 && plex && identified,
            },
            act_status: f.act_state,
            candidates,
            issue: issue.map(str::to_owned),
        })
    }

    pub async fn approve(&self, id: i64, caller: &Caller) -> Result<()> {
        let first = self.snapshot(id).await?;
        if first.intent_state == "new"
            && let Some(intent) = super::store::intent(self.pool, id).await?
        {
            // Intake waits a bounded time for the viewer: a portal sign-in or request of that
            // viewer in progress, or a stalled one, is a busy answer, not a database failure.
            super::intents::process_one(self.pool, self.journal, self.rules, &intent)
                .await
                .map_err(|e| {
                    if crate::core::store::lock_timed_out(&e) {
                        AcquireError::Busy(VIEWER_BUSY.into())
                    } else {
                        AcquireError::Db(e)
                    }
                })?;
        }
        let (mut tx, f) = self.locked(id).await?;
        if f.version > 0 {
            return Ok(());
        }
        if f.intent_state == "new" {
            return Err(AcquireError::Busy(
                "An earlier request is still being checked. Try again shortly.".into(),
            ));
        }
        // A request the owner decided as fulfilled by Singularr (#66) is not imported here too.
        let native: bool =
            sqlx::query_scalar("SELECT EXISTS (SELECT FROM native_requests WHERE intent_id = $1 UNION ALL SELECT FROM request_withdrawals WHERE intent_id=$1)")
                .bind(id)
                .fetch_one(tx.conn())
                .await?;
        if native {
            return Err(conflict("Request fulfilled through Singularr Native"));
        }
        if !f.approvable() {
            return Err(conflict(
                "This request was declined or failed its intake checks.",
            ));
        }
        sqlx::query("INSERT INTO episode_fulfillments(intent_id) VALUES($1)")
            .bind(id)
            .execute(tx.conn())
            .await?;
        tx.append_one(event(
            "episode_request_approved",
            "request_intent",
            id,
            &caller.actor(),
            json!({"season":f.season,"episode":f.episode}),
        ))
        .await?;
        tx.commit().await?;
        Ok(())
    }

    pub async fn import(
        &self,
        id: i64,
        selected: &str,
        selection: &str,
        caller: &Caller,
        outbox: &Outbox,
    ) -> Result<()> {
        if selected.is_empty()
            || selection.len() != 64
            || !selection
                .bytes()
                .all(|c| c.is_ascii_hexdigit() && !c.is_ascii_uppercase())
            || selected.len() > 256
            || selected.trim() != selected
            || selected.chars().any(char::is_control)
        {
            return Err(AcquireError::BadRequest(
                "Choose a listed download with its selection.".into(),
            ));
        }
        let before = self.snapshot(id).await?;
        if before.replay(selected, selection)? {
            return Ok(());
        }
        if before.state != EpisodeState::Approved {
            return Err(conflict(
                "Approve this episode before choosing a download. An existing import must settle first.",
            ));
        }
        if before.episode_tvdb_id.is_none() {
            return Err(conflict(
                "Confirm this episode's TVDB identity from its season page before importing.",
            ));
        }
        if !self.sync {
            return Err(conflict("Enable integration sync before importing."));
        }
        let candidate = self
            .choices(&before)
            .await?
            .into_iter()
            .find(|c| c.download_id.eq_ignore_ascii_case(selected))
            .ok_or_else(|| {
                conflict("That download is no longer a unique exact match for this episode.")
            })?;
        let target = before.target(&candidate);
        if acts::episode_selection(&candidate, &target) != selection {
            return Err(conflict(
                "The matching file or manager changed. Refresh and select the download again.",
            ));
        }
        let (mut tx, f) = self.locked(id).await?;
        if f.replay(selected, selection)? {
            return Ok(());
        }
        if f.version != before.version
            || f.identity() != before.identity()
            || f.state != EpisodeState::Approved
        {
            return Err(conflict(
                "This request changed. Refresh it before importing.",
            ));
        }
        caller
            .may(Need::act(Area::Acquire, &candidate.manager, acts::IMPORT))
            .map_err(|e| AcquireError::Forbidden(e.to_string()))?;
        if !self.engines.access.of(&candidate.manager).fixed() {
            crate::engines::store::lock_access(tx.conn(), &candidate.manager, false).await?;
        }
        if !acts::import_allowed_now(self.engines, tx.conn(), &candidate.manager).await? {
            return Err(AcquireError::NotAllowed(
                "Sonarr is read-only for imports.".into(),
            ));
        }
        let new = acts::episode_import(&candidate, &target, &caller.actor());
        let key = new.key.clone();
        let act = outbox
            .enqueue(&mut tx, new)
            .await
            .map_err(|e| match e {
                EnqueueError::Db(e) => AcquireError::Db(e),
                EnqueueError::Mismatch(_) => {
                    conflict("This download was previously linked with a different identity.")
                }
            })?
            .into_act();
        if act.idempotency_key != key {
            return Err(conflict("Another import already owns this download."));
        }
        sqlx::query("UPDATE episode_fulfillments SET act_id=$2, download_id=$3, version=version+1 WHERE intent_id=$1")
            .bind(id).bind(act.id).bind(&candidate.download_id).execute(tx.conn()).await?;
        tx.append_one(event(
            "episode_import_requested",
            "request_intent",
            id,
            &caller.actor(),
            json!({"act_id":act.id,"season":f.season,"episode":f.episode}),
        ))
        .await?;
        tx.commit().await?;
        Ok(())
    }

    /// Only Plex can provide this receipt. Reject observations from an obsolete connector or
    /// a request changed during the remote read; a connection failure leaves the receipt intact.
    pub async fn verify<F>(
        &self,
        id: i64,
        caller: &Caller,
        current: impl Fn() -> F + Sync,
    ) -> Result<bool>
    where
        F: std::future::Future<Output = AppResult<bool>> + Send,
    {
        let before = self.snapshot(id).await?;
        if before.version == 0 {
            return Err(conflict("Approve this request before verifying it."));
        }
        if before.episode_tmdb_id.is_none() && before.episode_tvdb_id.is_none() {
            return Err(conflict(
                "Confirm this episode's provider identity from its season page before checking Plex.",
            ));
        }
        let server = self
            .engines
            .plex_server()
            .ok_or_else(|| conflict("Connect Plex before verifying this episode."))?;
        let stale =
            || conflict("The Plex connection changed. Refresh before verifying this episode.");
        if !current().await.map_err(|_| stale())? {
            return Err(stale());
        }
        let found = server
            .holds_episode(before.identity())
            .await
            .map_err(|_| AcquireError::Upstream("Plex could not verify this episode.".into()))?;
        if !current().await.map_err(|_| stale())? {
            return Err(stale());
        }
        let mut tx = self.journal.begin(self.pool).await?;
        sqlx::query("SELECT singleton FROM plex_connection WHERE singleton FOR SHARE")
            .execute(tx.conn())
            .await?;
        sqlx::query("SELECT singleton FROM plex_runtime WHERE singleton FOR SHARE")
            .execute(tx.conn())
            .await?;
        sqlx::query("SELECT id FROM request_intents WHERE id=$1 FOR UPDATE")
            .bind(id)
            .execute(tx.conn())
            .await?;
        let f = read(tx.conn(), id).await?;
        if f.source != before.source || f.identity() != before.identity() {
            return Err(stale());
        }
        if f.version != before.version {
            if found && f.state == EpisodeState::Available {
                return Ok(true);
            }
            return Err(conflict(
                "This request changed while Plex was checking. Refresh and try again.",
            ));
        }
        let verified = found.then_some(&f.source);
        if f.verified_source.as_ref() != verified {
            sqlx::query("UPDATE episode_fulfillments SET verified_source=$2,version=version+1 WHERE intent_id=$1")
                .bind(id).bind(verified).execute(tx.conn()).await?;
            tx.append_one(event(
                "episode_plex_checked",
                "request_intent",
                id,
                &caller.actor(),
                json!({"available":found,"season":f.season,"episode":f.episode}),
            ))
            .await?;
            tx.commit().await?;
        }
        Ok(found)
    }
}
