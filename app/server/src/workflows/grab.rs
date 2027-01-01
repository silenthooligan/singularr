//! The shared grab. Recheck the exact search and file evidence before committing the act.
use super::Runtime;
use super::search::{Whole, season_now, target};
use crate::acquire::failed;
use crate::acquire::grabs::{
    self, GRAB, Grab, KEPT_HOURS, LINK_GONE, LibraryRef, NEEDS_CATEGORY, NO_FILE, NOT_OFFERED,
    Part, ReleaseRef, TitleRef, VERDICT_MINUTES, scope_of,
    store::{Searched as SearchedFor, SearchedOffer},
};
use crate::acquire::native::{Results, Verdict};
use crate::catalog::{defined::DefinedLibrary, model::TitleKind};
use crate::core::auth::Caller;
use crate::core::error::{AppError, AppResult};
use crate::core::model::{Area, Need};
use crate::core::outbox::{self, Act, EnqueueError, Enqueued};
use crate::engines::access::read_only_words;
use crate::processing::sends::NO_SYNC;
use crate::processing::sends::SYNC_IS_OFF as SYNC_OFF;
use crate::requests::store as requests_store;
use serde::Serialize;
use singularr_core::policy::Lane;
use std::collections::HashMap;
use std::time::Duration;
use utoipa::ToSchema;

/// Cause of a refusal, independent of the response format used by the caller.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Reason {
    AlreadyPresent,
    Uncertain,
    Conflict,
    ReadOnly,
    Forbidden,
    Unsupported,
    Refused,
    Open,
    Missing,
    Unavailable,
    KeyInUse,
}

#[derive(Debug)]
pub(crate) struct Rejection {
    pub kind: Reason,
    pub title: String,
    pub detail: Option<String>,
    pub act: Option<i64>,
}

impl Rejection {
    pub(super) fn new(kind: Reason, title: &str, detail: impl Into<String>) -> Self {
        Self {
            kind,
            title: title.into(),
            detail: Some(detail.into()),
            act: None,
        }
    }

    pub(super) fn denied(error: AppError) -> Self {
        Self::new(Reason::Forbidden, "Not permitted", super::reason(error))
    }

    fn with_act(mut self, id: i64) -> Self {
        self.act = Some(id);
        self
    }
}

pub(super) fn conflict(title: &str, why: &str) -> Rejection {
    Rejection::new(Reason::Conflict, title, why)
}

pub(super) fn client_name(s: &impl Runtime, id: &str) -> String {
    s.config()
        .integration(id)
        .map(|i| i.name.clone())
        .unwrap_or_else(|| id.to_string())
}

/// The answer for a grab the client did not take, or took without a clear answer: the problem of
/// each way it ends, naming the act.
pub(crate) fn not_taken(s: &impl Runtime, act: &Act) -> Rejection {
    let name = client_name(s, &act.integration);
    let error = act.error.clone().unwrap_or_default();
    let p = match (act.state.as_str(), act.error_class.as_deref().unwrap_or("")) {
        // Nothing was sent: the client holds the release already. The grab waits for the owner.
        (outbox::UNKNOWN, _) if grabs::already(act) => Rejection::new(
            Reason::AlreadyPresent,
            "Unconfirmed",
            format!("Already in {name}."),
        ),
        // The client may have taken it: the words invite no second ask.
        (outbox::UNKNOWN, _) => Rejection::new(
            Reason::Uncertain,
            "Unconfirmed",
            format!("{name} gave no clear answer and may have taken it."),
        ),
        (outbox::CANCELLED, _) => {
            Rejection::new(Reason::Conflict, "Canceled", "The grab was canceled.")
        }
        (_, outbox::ACCESS) => Rejection::new(
            Reason::ReadOnly,
            "Not allowed",
            read_only_words(s.engines().access.of(&act.integration).label(GRAB), &name),
        ),
        (_, outbox::GRANT) => {
            Rejection::new(Reason::Forbidden, "Not granted", "Not in the key's grants.")
        }
        (_, NO_SYNC) => Rejection::new(Reason::Conflict, "Not asked", format!("{SYNC_OFF}.")),
        (_, LINK_GONE) => Rejection::new(Reason::Conflict, "Link expired", "Search again."),
        // The act holds Singularr's own words about the indexer's answer.
        (_, NO_FILE) => Rejection::new(Reason::Refused, "No download file", format!("{error}.")),
        (_, NOT_OFFERED) => Rejection::new(
            Reason::Unsupported,
            "Not supported",
            format!("Not supported by {name}."),
        ),
        (_, outbox::REFUSED) => Rejection::new(
            Reason::Refused,
            "Refused",
            match outbox::said(&error) {
                Some(words) => format!("{name} refused: {words}"),
                None => format!("{name} refused."),
            },
        ),
        (_, outbox::UNAVAILABLE) => Rejection::new(
            Reason::Missing,
            "Not found",
            format!("{name} is not configured."),
        ),
        (_, outbox::STRANDED) => Rejection::new(
            Reason::Conflict,
            "Not sent",
            format!("Never sent to {name}."),
        ),
        (_, outbox::BY_HAND) => Rejection::new(Reason::Conflict, "Not sent", "Marked not sent."),
        _ => Rejection::new(
            Reason::Unavailable,
            "Service error",
            format!("Could not reach {name}."),
        ),
    };
    p.with_act(act.id)
}

/// Snapshot held from discovery through the transaction that records the grab.
pub(crate) struct EpisodeEvidence {
    pub choices: std::sync::Arc<Vec<crate::catalog::store::MonitoringRow>>,
    pub key: String,
    pub at: chrono::DateTime<chrono::Utc>,
    pub id: Option<i64>,
    pub total: i32,
    pub title_at: Option<chrono::DateTime<chrono::Utc>>,
}

impl EpisodeEvidence {
    async fn current(
        &self,
        conn: &mut sqlx::PgConnection,
        s: &impl Runtime,
        tmdb: i64,
        season: i32,
    ) -> AppResult<bool> {
        use crate::metadata::records;
        let current: Option<chrono::DateTime<chrono::Utc>> = sqlx::query_scalar(
            "SELECT fetched_at FROM metadata_cache WHERE key=$1 AND body IS NOT NULL FOR SHARE",
        )
        .bind(&self.key)
        .fetch_optional(&mut *conn)
        .await?;
        if current != Some(self.at) || !records::fresh_record(self.at, chrono::Utc::now()) {
            return Ok(false);
        }
        // A catalog miss may have fetched a show summary during discovery.
        // Lock and check it here even if the search started without one.
        let source = s.metadata().records(s.pool());
        let key = records::localized(
            &records::title_path(TitleKind::Show, tmdb),
            &source.language,
        );
        let row: Option<(chrono::DateTime<chrono::Utc>, Option<serde_json::Value>)> =
            sqlx::query_as("SELECT fetched_at,body FROM metadata_cache WHERE key=$1 FOR SHARE")
                .bind(key)
                .fetch_optional(&mut *conn)
                .await?;
        let Some((stamp, body)) = row else {
            return Ok(self.title_at.is_none());
        };
        let Some(raw) = body else { return Ok(false) };
        if self.title_at.is_some_and(|old| old != stamp)
            || !records::fresh_record(stamp, chrono::Utc::now())
            || raw["id"].as_i64() != Some(tmdb)
        {
            return Ok(false);
        }
        let listed = records::title_record(TitleKind::Show, &raw, &source.region)
            .seasons
            .unwrap_or_default();
        let mut matched = listed.iter().filter(|r| r.number == season);
        Ok(matched.next().is_some_and(|r| r.total == self.total) && matched.next().is_none())
    }
}

/// A release one Native search returned, for a title's scope in a library: what a grab names.
pub(crate) struct Offered<'a> {
    pub kind: TitleKind,
    /// `movie` or `show`.
    pub k: &'a str,
    pub tmdb: i64,
    pub episode: Option<(i32, i32)>,
    pub monitoring: Option<&'a EpisodeEvidence>,
    /// How the search looked at the episode's season, when it did.
    pub whole: Option<&'a Whole>,
    pub edition: Option<String>,
    /// The library as the grab read it: Native, at the revision the search was made under.
    pub library: &'a DefinedLibrary,
    /// Its quality profile in the policy in force.
    pub lane: &'a Lane,
    /// The hash of the policy in force.
    pub policy: &'a str,
    /// The offer: its source, indexer and identifier as the search answered them.
    pub source: String,
    pub indexer: i64,
    pub release: String,
    pub again: bool,
    pub confirmed: bool,
    /// The Native request the grab serves (its portal intent), when a request's search took it.
    pub intent: Option<i64>,
    pub retry: Option<&'a failed::Retry>,
    /// The library's schedule, when its search took it: the grab is queued only while that
    /// schedule is on and the library still holds nothing of the scope, or the file to better.
    pub schedule: Option<Scheduled>,
}

/// A scheduled search's grab: the schedule's revision, and whether the scope is held already.
#[derive(Clone, Copy)]
pub(crate) struct Scheduled {
    pub revision: i64,
    pub upgrade: bool,
}

/// What a grab came to.
pub(crate) enum Taken {
    /// Its act as it rests after the wait. `earlier`: the same grab went through within the last
    /// day and nothing was sent.
    Act { act: Box<Act>, earlier: bool },
    /// Refused before anything was written or sent, or another grab of the title is open: the
    /// problem, naming the act it is about.
    Refused(Rejection),
}

/// The grab of a release a search returned, from the search's tie to the act: the release
/// returned by the search for this title, library and revision, its verdict still true and
/// accepted (or the owner's confirmation), its link, the client of its protocol, the caller's
/// grant, the client's access, the category, then the act, written once and waited for `wait`.
pub(crate) async fn take(
    s: &impl Runtime,
    caller: &Caller,
    attempt_key: impl FnOnce(&str, &str) -> AppResult<String>,
    o: Offered<'_>,
    wait: Duration,
) -> AppResult<Taken> {
    let Offered {
        kind,
        k,
        tmdb,
        episode,
        monitoring,
        whole,
        edition,
        library,
        lane,
        policy,
        source,
        indexer,
        release,
        again,
        confirmed,
        intent,
        retry,
        schedule,
    } = o;
    let choices = &library.definition.choices;
    let (editions, _) = crate::policy::load_editions(&s.config().editions_path)
        .map_err(|_| AppError::Internal("The edition list could not be read.".into()))?;
    // A movie's scope is its cut, however its edition is written.
    let cut = grabs::cut_of(&editions.list, edition.as_deref());
    // Only a release the search for this title, library and revision returned.
    let (season, episodes) = match episode {
        Some((season, ep)) => (Some(season), vec![ep]),
        None => (None, Vec::new()),
    };
    let searched_for = SearchedFor {
        library: library.id.clone(),
        revision: library.revision,
        kind: k.to_string(),
        tmdb,
        scope: scope_of(k, season, &episodes, cut.as_deref()),
    };
    let Some(tie) =
        grabs::store::searched(s.pool(), &searched_for, &source, indexer, &release).await?
    else {
        return Ok(Taken::Refused(Rejection::new(
            Reason::Missing,
            "Not found",
            "This release is not in a search of this title. Search again.",
        )));
    };
    // The search's verdict holds while the search does: within its minutes, judged by the
    // policy in force now, against the files the library holds now.
    let (wanted, title_id) = target(s, kind, tmdb, episode, edition.clone()).await?;
    let replacement = cut
        .as_deref()
        .filter(|_| retry.is_some() && intent.is_some() && kind == TitleKind::Movie);
    let held = crate::acquire::wanted::search_holding(
        s.pool(),
        library,
        title_id,
        episode,
        &editions.list,
        &wanted.tags,
        replacement,
    )
    .await?;
    if let Some(by) = schedule {
        use singularr_core::decision::Holding;
        let fits = match &held {
            Holding::Nothing => !by.upgrade,
            Holding::Files(_) => by.upgrade,
            Holding::Unread => false,
        };
        if !fits {
            return Ok(Taken::Refused(if by.upgrade {
                conflict("Current file changed", "Its file is no longer listed.")
            } else {
                conflict("In the library", "A file of it is listed now.")
            }));
        }
    }
    let since = chrono::Utc::now() - chrono::Duration::minutes(VERDICT_MINUTES);
    if tie.searched_at < since || tie.policy_hash != policy || tie.held != held.fingerprint() {
        return Ok(Taken::Refused(conflict(
            "Search again",
            "Verdict out of date. Search again.",
        )));
    }
    // A release of several episodes was judged for each: they stand as they did.
    if let Some(seen) = &tie.season_held {
        let (Some(whole), Some((season, _))) = (whole, episode) else {
            return Ok(Taken::Refused(conflict(
                "Search again",
                "Verdict out of date. Search again.",
            )));
        };
        let (title, tags) = ((tmdb, title_id), &wanted.tags);
        let now = season_now(s, library, title, season, &editions.list, tags, whole).await?;
        if now.fingerprint() != *seen {
            return Ok(Taken::Refused(conflict(
                "Search again",
                "The season changed. Search again.",
            )));
        }
    }
    let episodes = if tie.episodes.is_empty() {
        episodes
    } else {
        tie.episodes.clone()
    };
    // A key grabs only a release its search accepted; the owner, or a key with full control,
    // another one only on purpose.
    if tie.verdict != Verdict::Accepted.as_str() {
        if !caller.full() {
            return Ok(Taken::Refused(Rejection::new(
                Reason::Forbidden,
                "Not accepted",
                "Only the owner grabs a release its search did not accept.",
            )));
        }
        if !confirmed {
            return Ok(Taken::Refused(conflict(
                "Confirmation needed",
                "Not accepted by its search.",
            )));
        }
    }
    let Some(link) = grabs::store::link_of(s.pool(), &source, indexer, &release).await? else {
        return Ok(Taken::Refused(Rejection::new(
            Reason::Missing,
            "Not found",
            "This release is not kept. Search again.",
        )));
    };
    let client = match grabs::client_for(s.engines(), &link.protocol) {
        Ok(client) => client.clone(),
        Err(None) => {
            return Ok(Taken::Refused(conflict(
                "No download client",
                &format!("No {} download client is configured.", link.protocol),
            )));
        }
        Err(Some(id)) => {
            return Ok(Taken::Refused(Rejection::new(
                Reason::Unsupported,
                "Not supported",
                format!("Not supported by {}.", client_name(s, &id)),
            )));
        }
    };
    let client_id = client.id().to_string();
    // The saved link may have changed since the search resolved its protocol.
    if let Some(only) = retry.and_then(|retry| retry.only_client.as_deref())
        && only != client_id
    {
        return Ok(Taken::Refused(conflict(
            "Download client changed",
            "This retry can only use the original download client.",
        )));
    }
    let name = client_name(s, &client_id);
    if let Err(e) = caller.may(Need::act(Area::Acquire, &client_id, GRAB)) {
        return Ok(Taken::Refused(Rejection::denied(e)));
    }
    let access = s.engines().access.of(&client_id);
    if !access.allows(GRAB) {
        return Ok(Taken::Refused(Rejection::new(
            Reason::ReadOnly,
            "Not allowed",
            read_only_words(access.label(GRAB), &name),
        )));
    }
    // In SABnzbd the category is the only mark of Singularr's jobs: none, no usenet grab.
    let category = library.definition.download_category.clone();
    if link.protocol == "usenet" && category.is_none() {
        return Ok(Taken::Refused(conflict(
            NEEDS_CATEGORY,
            "Choose a download category in the library's settings.",
        )));
    }
    let request = requests_store::open_requests(s.pool(), &[tmdb])
        .await?
        .into_iter()
        .find(|(kind, _, _)| kind == k)
        .map(|(_, _, id)| id);
    let mark = grabs::new_mark();
    let g = Grab {
        library: LibraryRef {
            id: library.id.clone(),
            revision: library.revision,
            name: choices.display_name.clone().unwrap_or_default(),
        },
        title: TitleRef {
            id: title_id,
            kind: k.to_string(),
            tmdb_id: tmdb,
            title: wanted.title.clone(),
            year: wanted.year,
        },
        season,
        asked: (episodes.len() > 1)
            .then_some(episode)
            .flatten()
            .map(|(_, n)| n),
        episodes,
        edition,
        cut,
        profile: lane.id.clone(),
        request,
        tags: Grab::tags_for(&link.protocol, &mark),
        mark,
        release: ReleaseRef {
            name: link.name,
            indexer: link.indexer_name,
            source,
            indexer_id: indexer,
            key: release,
            size: link.size_bytes,
            protocol: link.protocol,
            info_hash: link.info_hash,
        },
        searched_at: tie.searched_at,
        verdict: tie.verdict,
        client: client_id,
        client_name: name,
        category,
        again,
    };
    // The worker owns the search event. A replacement on behalf of a key
    // still needs that key's current grants at delivery and placement.
    let actor = retry
        .and_then(|retry| retry.key_actor.clone())
        .unwrap_or_else(|| caller.actor());
    let mut new = g.act(&actor);
    // Only the worker sets this field. On a later failure, distinguish
    // owner retries from those that must stay on one client.
    if retry.is_some_and(|retry| retry.only_client.is_none()) {
        new.request["owner_retry"] = serde_json::Value::Bool(true);
    }
    let hash = outbox::request_hash(
        &new.integration,
        &new.action,
        new.ask.as_ref().unwrap_or(&new.request),
    );
    new.key = attempt_key(&actor, &hash)?;
    // The same grab confirmed within the last day answers for it: nothing is sent. A key that
    // names an act already is that act.
    if !g.again {
        let mut conn = s.pool().acquire().await?;
        let keyed = outbox::store::by_key(&mut conn, &new.key).await?;
        if keyed.is_none() {
            let since = chrono::Utc::now() - chrono::Duration::hours(KEPT_HOURS);
            if let Some(earlier) =
                outbox::store::confirmed_since(&mut *conn, &g.open_key(), since).await?
                && earlier.request_hash == hash
            {
                return Ok(Taken::Act {
                    act: Box::new(earlier),
                    earlier: true,
                });
            }
        }
    }
    let outbox = s.outbox();
    // A manual choice need not be monitored. Keep the fresh provider
    // identity for recovery, independent of monitoring eligibility.
    let interactive = if let (None, Some((season, number))) = (monitoring, episode) {
        let checked = s
            .metadata()
            .records(s.pool())
            .checked_season(tmdb, season)
            .await?;
        // Both revisions are stamped by the database. Even a refresh
        // with the same season size can replace an ordinal's identity.
        if checked.at > tie.searched_at {
            return Ok(Taken::Refused(conflict(
                "Episode changed",
                "The season was refreshed. Search again to verify this episode.",
            )));
        }
        let Some(row) = checked.record.episodes.iter().find(|r| r.number == number) else {
            return Ok(Taken::Refused(conflict(
                "Episode changed",
                "Review the episode before searching again.",
            )));
        };
        Some(EpisodeEvidence {
            choices: Default::default(),
            key: checked.key,
            at: checked.at,
            id: row.tmdb_episode_id,
            total: checked.record.total,
            title_at: None,
        })
    } else {
        None
    };
    let evidence = monitoring.or(interactive.as_ref());
    let mut tx = s.journal().begin(s.pool()).await?;
    let act = match outbox.enqueue(&mut tx, new).await {
        Ok(Enqueued::New(act)) => {
            // Failure recording and Allow again take this same journal lock. Recheck
            // here so a search left open cannot send a newly refused release. Returning
            // drops the whole transaction, including the send job. Replays stay replays.
            if g.verdict == Verdict::Accepted.as_str() {
                let release = &g.release;
                let offered = failed::Offered {
                    source: &release.source,
                    indexer: release.indexer_id,
                    key: &release.key,
                    name: &release.name,
                    protocol: Some(&release.protocol),
                    info_hash: release.info_hash.as_deref(),
                };
                if failed::refuses(tx.conn(), &g.part(), &offered).await? {
                    return Ok(Taken::Refused(conflict(
                        "Search again",
                        "Verdict out of date. Search again.",
                    )));
                }
            }
            // Another grab may be bringing one of its episodes under a scope of its own.
            if let Some(open) = grabs::store::open_of(tx.conn(), &g.part(), Some(act.id)).await? {
                return Ok(Taken::Refused(
                    Rejection::new(Reason::Open, "Grab open", "Another grab brings it.")
                        .with_act(open),
                ));
            }
            // Replays keep their original act. A new act must still have the
            // exact library and policy used to assess it, even after waiting
            // for the journal. Hold the library row through commit.
            let revision: Option<i64> = sqlx::query_scalar(
                "SELECT revision FROM defined_libraries WHERE id=$1 AND NOT archived FOR SHARE",
            )
            .bind(&library.id)
            .fetch_optional(tx.conn())
            .await?;
            if revision != Some(library.revision) || s.policy().current().hash != policy {
                return Ok(Taken::Refused(conflict(
                    "Search again",
                    "Verdict out of date. Search again.",
                )));
            }
            if let Some(id) = intent
                && !crate::requests::targets::matches(
                    tx.conn(),
                    id,
                    Some((&library.id, library.revision)),
                    Some(policy),
                    matches!(
                        crate::requests::targets::resolution(&lane.ladder),
                        Ok(crate::requests::policy::RequestQuality::Hd)
                    ),
                )
                .await?
            {
                return Ok(Taken::Refused(conflict(
                    "Request destination changed",
                    "Check the selected library and quality before searching again.",
                )));
            }
            if let Some(by) = schedule
                && !crate::acquire::schedule::allows(
                    tx.conn(),
                    &library.id,
                    by.revision,
                    k,
                    tmdb,
                    g.cut.as_deref(),
                    by.upgrade,
                )
                .await?
            {
                return Ok(Taken::Refused(conflict(
                    "Schedule changed",
                    "The library's schedule or what it wants of the movie changed during the search.",
                )));
            }
            // Monitoring changes hold the same journal lock. Roll back the
            // new send and its job together, preserving idempotent replays.
            let choices_changed = if let Some(expected) = monitoring {
                crate::catalog::store::show_choices(tx.conn(), &library.id, tmdb).await?
                    != *expected.choices
            } else {
                false
            };
            if let (Some(expected), Some(season)) = (evidence, season)
                && (choices_changed || !expected.current(tx.conn(), s, tmdb, season).await?)
            {
                return Ok(Taken::Refused(conflict(
                    "Monitoring changed",
                    "Review the episode before searching again.",
                )));
            }
            grabs::store::insert(tx.conn(), act.id, &g).await?;
            if let Some(id) = evidence.and_then(|e| e.id) {
                sqlx::query("UPDATE native_grabs SET episode_tmdb_id=$2 WHERE act_id=$1")
                    .bind(act.id)
                    .bind(id)
                    .execute(tx.conn())
                    .await?;
            }
            if let Some(intent) = intent {
                grabs::store::serves(tx.conn(), act.id, intent).await?;
            }
            act
        }
        Ok(Enqueued::Same(act)) => act,
        // The same ask while it is open is that act. Another release for the title is not sent.
        Ok(Enqueued::Open(open)) if open.request_hash == hash => open,
        Ok(Enqueued::Open(open)) => {
            let release = Grab::of(&open)
                .map(|o| o.release.name)
                .unwrap_or_else(|| "another release".to_string());
            return Ok(Taken::Refused(
                Rejection::new(Reason::Open, "Grab open", format!("Grab open: {release}."))
                    .with_act(open.id),
            ));
        }
        Err(EnqueueError::Mismatch(found)) => {
            return Ok(Taken::Refused(
                Rejection::new(
                    Reason::KeyInUse,
                    "Key in use",
                    "This Idempotency-Key was sent with another request.",
                )
                .with_act(found.id),
            ));
        }
        Err(EnqueueError::Db(e)) => return Err(e.into()),
    };
    // The act and send job are still private to this transaction. A changed
    // source or destination must roll back both, including request linkage.
    if let Some(retry) = retry
        && !failed::start_retry(tx.conn(), retry.failure, &g.client).await?
    {
        return Ok(Taken::Refused(conflict(
            "Search paused",
            "The download or its client changed during the search.",
        )));
    }
    tx.commit().await?;
    let rested = outbox::rested(s.pool(), act.id, Duration::ZERO, wait)
        .await?
        .ok_or_else(|| AppError::Internal(format!("act {} is gone", act.id)))?;
    Ok(Taken::Act {
        act: Box::new(rested),
        earlier: false,
    })
}

/// Where the releases of one protocol go, and why they cannot when they cannot.
#[derive(Debug, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub(super) struct GrabRoute {
    /// The download client, by integration id, and its name.
    pub(super) client: Option<String>,
    pub(super) client_name: Option<String>,
    /// Why a release of the protocol cannot be grabbed, in the interface's words: `Needs write
    /// access to qBittorrent`. Absent when it can.
    pub(super) unavailable: Option<String>,
}

/// The grab of the title open now in the library: a grab of another release waits for it.
#[derive(Debug, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub(super) struct OpenGrab {
    act: i64,
    state: String,
    release: String,
    /// The offer it is, as the search names offers.
    connector: String,
    indexer: i64,
    key: String,
}

/// What a Native search's answer says of where its releases can go.
#[derive(Debug, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub(super) struct GrabOptions {
    pub(super) torrent: GrabRoute,
    pub(super) usenet: GrabRoute,
    pub(super) open: Option<OpenGrab>,
}

impl GrabOptions {
    /// Where a release of this protocol goes.
    pub(super) fn of(&self, protocol: &str) -> Option<&GrabRoute> {
        match protocol {
            "torrent" => Some(&self.torrent),
            "usenet" => Some(&self.usenet),
            _ => None,
        }
    }
}

/// The title and library a search was for, as the grab options read them.
pub(super) struct Searched<'a> {
    pub kind: &'a str,
    pub tmdb: i64,
    pub library: &'a str,
    /// The library's revision the search was made under.
    pub revision: i64,
    /// The library's download category: a usenet release needs one.
    pub category: Option<&'a str>,
    pub episode: Option<(i32, i32)>,
    /// A movie's cut ([`grabs::cut_of`]): its scope.
    pub cut: Option<&'a str>,
    /// What the library held of the season, when its other episodes were judged too.
    pub season_held: Option<String>,
}

/// The protocol of each offer, from the link kept for it (an offer without one cannot be
/// grabbed: a new search keeps it), the client each protocol goes to, and the open grab. The
/// offers whose link is kept are remembered as this search's, each with its verdict: a grab of
/// the title names one.
pub(super) async fn options(
    s: &impl Runtime,
    caller: &Caller,
    searched: Searched<'_>,
    results: &mut Results,
) -> AppResult<GrabOptions> {
    let keys: Vec<(String, i64, String)> = results
        .offers
        .iter()
        .map(|o| (o.connector.clone(), o.indexer, o.release.clone()))
        .collect();
    let kept: HashMap<(String, i64, String), String> = grabs::store::protocols(s.pool(), &keys)
        .await?
        .into_iter()
        .map(|(source, indexer, key, protocol)| ((source, indexer, key), protocol))
        .collect();
    for offer in &mut results.offers {
        offer.protocol = kept
            .get(&(
                offer.connector.clone(),
                offer.indexer,
                offer.release.clone(),
            ))
            .cloned();
    }
    let (season, episodes) = match searched.episode {
        Some((season, episode)) => (Some(season), vec![episode]),
        None => (None, Vec::new()),
    };
    // Each kept offer with the verdict the answer shows and what it was judged against.
    let returned: Vec<SearchedOffer<'_>> = results
        .offers
        .iter()
        .filter(|o| o.protocol.is_some())
        .map(|o| SearchedOffer {
            source: &o.connector,
            indexer: o.indexer,
            key: &o.release,
            verdict: Verdict::of(&o.candidate).as_str(),
            policy: &o.candidate.basis.policy,
            held: &o.candidate.basis.held,
            episodes: &o.candidate.episodes,
            season_held: searched
                .season_held
                .as_deref()
                .filter(|_| !o.candidate.identity.covers.is_empty()),
        })
        .collect();
    let tie = SearchedFor {
        library: searched.library.to_string(),
        revision: searched.revision,
        kind: searched.kind.to_string(),
        tmdb: searched.tmdb,
        scope: scope_of(searched.kind, season, &episodes, searched.cut),
    };
    grabs::store::remember_search(s.pool(), &tie, &returned).await?;
    let route = |protocol: &str| {
        let unavailable = |words: String| GrabRoute {
            client: None,
            client_name: None,
            unavailable: Some(words),
        };
        match grabs::client_for(s.engines(), protocol) {
            Err(None) => unavailable(format!("Needs a {protocol} download client")),
            Err(Some(id)) => unavailable(format!("Not supported by {}", client_name(s, &id))),
            Ok(client) => {
                let id = client.id().to_string();
                let name = client_name(s, &id);
                let why = if !s.engines().access.allows(&id, GRAB) {
                    Some(format!("Needs write access to {name}"))
                } else if protocol == "usenet" && searched.category.is_none() {
                    Some(NEEDS_CATEGORY.to_string())
                } else if !caller.allows(Need::act(Area::Acquire, &id, GRAB)) {
                    Some("Not in this key's grants".to_string())
                } else {
                    None
                };
                GrabRoute {
                    client: Some(id),
                    client_name: Some(name),
                    unavailable: why,
                }
            }
        }
    };
    let part = Part::of(
        searched.library,
        searched.kind,
        searched.tmdb,
        searched.episode,
        searched.cut,
    );
    let open = {
        let mut conn = s.pool().acquire().await?;
        match grabs::store::open_of(&mut conn, &part, None).await? {
            Some(act) => outbox::store::get(&mut *conn, act).await?,
            None => None,
        }
    };
    let open = open.and_then(|act| {
        let g = Grab::of(&act)?;
        Some(OpenGrab {
            act: act.id,
            state: act.state,
            release: g.release.name,
            connector: g.release.source,
            indexer: g.release.indexer_id,
            key: g.release.key,
        })
    });
    Ok(GrabOptions {
        torrent: route("torrent"),
        usenet: route("usenet"),
        open,
    })
}
