//! A chosen release sent to a download client (GitHub #12): the act of the outbox of kind
//! `client`, action `grab`, and the record of what it was grabbed for (`native_grabs`).
//!
//! - **The link.** A search or a collection keeps each offer's link sealed in `release_links`
//!   ([`store::keep_links`]); the act names its offer by source, indexer and identifier and holds
//!   no link. The send opens the seal, fetches the file behind the link and hands it to the client
//!   ([`file`]); a magnet goes as it is, and so does a link Singularr has no way to.
//!   No link reaches an act's request, an event, an error, a log or an answer.
//! - **The search.** A grab names an offer the search for its title, library and revision
//!   returned ([`store::remember_search`]), while that search's verdict holds: within
//!   [`VERDICT_MINUTES`], by the same policy, against the same files held. A key grabs only an
//!   accepted release; the owner another one by confirming it. The record keeps when, and the
//!   verdict.
//! - **Identity.** The ask is the library and its revision, the title (and episode), the cut and
//!   the release: its info hash when its magnet or its indexer names one, else its source,
//!   indexer and identifier ([`Grab::ask`]). The open key is the library and the title's scope
//!   ([`Grab::open_key`]): another release for it while one is open is refused with the open one.
//!   A movie's scope is its cut ([`cut_of`]): `Director's Cut` and `directors-cut` are one.
//! - **The send.** Once, within an hour of the ask. Right before the add goes out, after every
//!   wait of the way out, the client's `grab` access is read again from the saved grants under
//!   the shared lock an owner's change takes exclusively, held until the answer is in, and the
//!   grant of the key that asked is read again ([`ActCheck`]). A release whose torrent the client
//!   holds already is not sent: the grab says so and waits for the owner. A clear no fails it.
//!   An answer that cannot tell leaves it unknown.
//! - **The reads.** A read names the download: a torrent by the mark every torrent of a grab
//!   carries, whatever its hash; a usenet job by the id SABnzbd returned, else by its exact name
//!   and category among the jobs added since the send that no other grab names. A read that does
//!   not see it decides nothing: no grab ever fails by absence or by a time window. A grab its
//!   reads did not see stays unknown with its key held, and the downloads pass reads it again
//!   for an hour from its send, one read of the client for all of them ([`settle_unnamed`]).
//!   Once a read named a torrent, its mark is taken off, best effort.
//! - **The record.** `native_grabs` names what the download is for: import (#13) and request
//!   fulfillment (#14) read it by `download_id`, the id of the client's row in `downloads`, which
//!   only a read that named the download writes.

mod file;
pub mod store;

use self::file::Fetched;
use crate::core::journal::{JournalTx, NewEvent, event};
use crate::core::model::{Area, Need};
use crate::core::outbound::{Outbound, OutboundError, SendCheck};
use crate::core::outbox::{
    ACCESS, Act, CONFIRMED, ConfirmBy, Confirmation, DONE_BY_HAND, Deliver, Delivered, GRANT, Held,
    Hold, NewAct, Outbox, Plan, REFUSED, Resend, STRANDED, UNAVAILABLE, said,
};
use crate::engines::feeds::{self, Sealer};
use crate::engines::service::EngineSet;
use crate::engines::{AddRelease, Added, AddedDownload, AddedLookup, DownloadClient, EngineError};
use crate::processing::sends::{NO_CLEAR_ANSWER, NO_SYNC, SYNC_IS_OFF};
use async_trait::async_trait;
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};
use singularr_core::decision::Wanted;
use singularr_core::edition::EditionList;
use singularr_sdk::indexers::{
    IndexerInventory, IndexerPage, IndexerPreferences, IndexerQuery, IndexerSource, ReleaseLink,
};
use sqlx::{PgPool, Postgres, Transaction};
use std::collections::HashMap;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

/// The kind of integration these acts are for.
pub const KIND: &str = "client";
/// The action: a release added to a download client.
pub const GRAB: &str = "grab";
/// The tag every torrent Singularr adds carries.
pub const TAG: &str = "singularr";
/// The class of a grab the client cannot take: its adapter adds nothing.
pub const NOT_OFFERED: &str = "not_offered";
/// The class of a grab whose call reached nothing.
pub const UNREACHABLE: &str = "unreachable";
/// The class of a grab whose link is no longer kept: a new search keeps it again.
pub const LINK_GONE: &str = "link_gone";
/// The class of a grab whose link gave no file: the indexer's no, in its words' place.
pub const NO_FILE: &str = "no_file";
/// What a grab says of a release the client held before the send: nothing was sent, and the
/// grab claims nothing. It waits, unconfirmed, for the owner.
pub const ALREADY: &str = "Already in the download client";
/// Why a usenet release is not grabbed for a library without a download category: in SABnzbd
/// the category is the only mark of Singularr's jobs.
pub const NEEDS_CATEGORY: &str = "Needs a download category";
/// How long a confirmed grab of the same ask answers for it: the same ask in that time is that
/// act, unless it asks again on purpose.
pub const KEPT_HOURS: i64 = 24;
/// How long a grab may wait for its send: one not sent by then is never sent.
pub const SEND_WITHIN_HOURS: i64 = 1;
/// How long a search's verdict on a release holds for a grab, while the policy and the files
/// the library holds are the ones it was judged against. Long enough to read a search's list and
/// choose; short enough that what the policy's hash and the files' fingerprint do not show (the
/// title's tags in its managers, which protect it; an offer's seeders; the catalog's namesakes)
/// has had little time to move. A search of the collected releases, which asks no indexer,
/// gives a new verdict.
pub const VERDICT_MINUTES: i64 = 15;

/// A grab: read 3 s after the send, then 10 s on, twice as long each time. Six reads take about
/// 5 min. Never sent again.
pub const GRAB_PLAN: Plan = Plan {
    confirm: ConfirmBy::Read {
        first: Duration::from_secs(3),
        every: Duration::from_secs(10),
        window: Duration::from_secs(600),
    },
    resend: Resend::Never,
    hold: Hold::UntilSettled,
};

/// The library a grab is for, at the revision it was asked under.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct LibraryRef {
    pub id: String,
    pub revision: i64,
    pub name: String,
}

/// The title a grab is for.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TitleRef {
    /// The catalog's title, when the catalog holds it.
    pub id: Option<i64>,
    /// `movie` or `show`.
    pub kind: String,
    pub tmdb_id: i64,
    pub title: String,
    pub year: Option<i32>,
}

/// The release a grab sends: its offer at its source, never its link.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ReleaseRef {
    pub name: String,
    /// The indexer's name, as the search showed it.
    pub indexer: String,
    /// The offer's source: `feed-<uuid>`, or an indexer manager's id.
    pub source: String,
    pub indexer_id: i64,
    /// The offer's identifier at its source.
    pub key: String,
    pub size: Option<i64>,
    /// `torrent` or `usenet`.
    pub protocol: String,
    /// A torrent's info hash, when its magnet or its indexer names it.
    pub info_hash: Option<String>,
}

/// What a grab is for and where it goes: the act's request, the grab record's columns.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Grab {
    pub library: LibraryRef,
    pub title: TitleRef,
    pub season: Option<i32>,
    /// The episodes it brings: the one searched for, and others of its season.
    pub episodes: Vec<i32>,
    /// The one searched for. None: the only one of `episodes`, or a movie.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub asked: Option<i32>,
    /// A movie's edition, as asked.
    pub edition: Option<String>,
    /// Its cut, as the scope names it ([`cut_of`]).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cut: Option<String>,
    /// The quality profile, by its id.
    pub profile: String,
    /// The open request of the title (`requests.id`).
    pub request: Option<i64>,
    pub release: ReleaseRef,
    /// When the search for this title, library and revision returned the release.
    pub searched_at: DateTime<Utc>,
    /// The verdict that search gave the release: `accepted`, `unconfirmed` or `refused` (the
    /// owner's alone, chosen by hand).
    pub verdict: String,
    /// The download client, by integration id, and its name.
    pub client: String,
    pub client_name: String,
    /// The category the client files it under: the library's.
    pub category: Option<String>,
    /// The tags a torrent carries: [`TAG`] and its mark.
    pub tags: Vec<String>,
    /// The tag every torrent of this grab carries until a read named it: it alone names the
    /// torrent.
    pub mark: String,
    /// Asked again on purpose, although the same grab went through within [`KEPT_HOURS`]: an ask
    /// of its own.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub again: bool,
}

/// A movie's cut, as its scope names it: the decision's key for the edition asked
/// ([`Wanted::cut`]): the edition list's (`Director's Cut` and `directors-cut` are both
/// `directors-cut`), else the key of the edition its text names (`other:qwertyuiop`). None
/// without an edition, and for an edition with no letter or digit (`!`): the decision takes any
/// cut for it, so its scope is any cut's, as a press without an edition has.
pub fn cut_of(editions: &EditionList, edition: Option<&str>) -> Option<String> {
    let text = edition.map(str::trim).filter(|t| !t.is_empty())?;
    let wanted = Wanted {
        edition: Some(text.to_string()),
        ..Wanted::default()
    };
    wanted.cut(editions)
}

/// A title's scope in a library: a movie's cut ([`cut_of`]; `any` without one), a show's
/// episodes.
pub fn scope_of(kind: &str, season: Option<i32>, episodes: &[i32], cut: Option<&str>) -> String {
    if kind == "show" {
        let episodes: Vec<String> = episodes.iter().map(i32::to_string).collect();
        format!("s{}e{}", season.unwrap_or(0), episodes.join(","))
    } else {
        cut.map(|c| c.trim().to_lowercase())
            .filter(|c| !c.is_empty())
            .unwrap_or_else(|| "any".to_string())
    }
}

/// What holds while a grab is open: one grab of a title's scope in a library at a time. The
/// scope is a movie and its cut, or a show's episodes.
pub fn open_key_of(
    library: &str,
    kind: &str,
    tmdb: i64,
    season: Option<i32>,
    episodes: &[i32],
    cut: Option<&str>,
) -> String {
    let scope = scope_of(kind, season, episodes, cut);
    format!("grab:{library}:{kind}-{tmdb}:{scope}")
}

/// A part of a title in a library, as what is about it is found: a movie's cut, or a show's
/// episodes. A grab of several episodes, and its failure, is about each of them.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Part {
    pub library: String,
    /// `movie` or `show`.
    pub kind: String,
    pub tmdb: i64,
    pub season: Option<i32>,
    pub episodes: Vec<i32>,
    /// A movie's cut ([`cut_of`]).
    pub cut: Option<String>,
}

impl Part {
    pub fn of(
        library: &str,
        kind: &str,
        tmdb: i64,
        episode: Option<(i32, i32)>,
        cut: Option<&str>,
    ) -> Part {
        Part {
            library: library.to_string(),
            kind: kind.to_string(),
            tmdb,
            season: episode.map(|(season, _)| season),
            episodes: episode.map(|(_, n)| n).into_iter().collect(),
            cut: cut.map(str::to_string),
        }
    }

    /// The open key of a grab of exactly this part.
    pub fn open_key(&self) -> String {
        open_key_of(
            &self.library,
            &self.kind,
            self.tmdb,
            self.season,
            &self.episodes,
            self.cut.as_deref(),
        )
    }
}

/// A fresh mark: `singularr-` and 16 hexadecimal digits.
pub fn new_mark() -> String {
    let id = uuid::Uuid::new_v4().simple().to_string();
    format!("{TAG}-{}", &id[..16])
}

/// Whether an act is a grab of a release its client held before the send: nothing was sent, so
/// no read can name it.
pub fn already(act: &Act) -> bool {
    act.result
        .as_ref()
        .and_then(|r| r.get("already"))
        .and_then(Value::as_bool)
        == Some(true)
}

/// The id the client gave a download in its answer (SABnzbd's `nzo_id`), upper case.
fn answered(act: &Act) -> Option<String> {
    act.result
        .as_ref()
        .and_then(|r| r.get("download"))
        .and_then(Value::as_str)
        .map(|id| id.trim().to_ascii_uppercase())
        .filter(|id| !id.is_empty())
}

impl Grab {
    /// The tags a release of this protocol carries in its client: [`TAG`], and for a torrent its
    /// mark, whatever its hash.
    pub fn tags_for(protocol: &str, mark: &str) -> Vec<String> {
        let mut tags = vec![TAG.to_string()];
        if protocol == "torrent" {
            tags.push(mark.to_string());
        }
        tags
    }

    /// What the grab is about.
    pub fn part(&self) -> Part {
        Part {
            library: self.library.id.clone(),
            kind: self.title.kind.clone(),
            tmdb: self.title.tmdb_id,
            season: self.season,
            episodes: self.episodes.clone(),
            cut: self.cut.clone(),
        }
    }

    /// What holds while the grab is open ([`open_key_of`]).
    pub fn open_key(&self) -> String {
        self.part().open_key()
    }

    /// The ask's identity: the library and its revision, the title and episodes, the cut, and
    /// the release by its info hash, else by its source, indexer and identifier.
    pub fn ask(&self) -> Value {
        let release = match &self.release.info_hash {
            Some(hash) => json!({"info_hash": hash}),
            None => json!({
                "source": self.release.source,
                "indexer": self.release.indexer_id,
                "key": self.release.key,
            }),
        };
        let mut ask = json!({
            "library": self.library.id,
            "revision": self.library.revision,
            "kind": self.title.kind,
            "tmdb": self.title.tmdb_id,
            "season": self.season,
            "episodes": self.episodes,
            "edition": self.cut,
            "release": release,
        });
        if self.again {
            ask["again"] = json!(true);
        }
        ask
    }

    /// The act. Its key comes from the caller.
    pub fn act(&self, actor: &str) -> NewAct {
        NewAct {
            integration: self.client.clone(),
            kind: KIND.to_string(),
            action: GRAB.to_string(),
            key: String::new(),
            ask: Some(self.ask()),
            open_key: Some(self.open_key()),
            request: serde_json::to_value(self).unwrap_or(Value::Null),
            subject: self
                .title
                .id
                .map(|id| ("title".to_string(), id.to_string())),
            actor: actor.to_string(),
            caused_by: None,
        }
    }

    /// The grab an act's request holds.
    pub fn of(act: &Act) -> Option<Grab> {
        serde_json::from_value(act.request.clone()).ok()
    }

    /// What names its download in its client: a torrent its mark, else the id its client
    /// answered or the hash its release names; a usenet job its mark or the id its client gave
    /// it, else its exact name and category among the jobs added since the send that no other
    /// grab names (`taken`).
    fn lookup(&self, act: &Act, taken: Vec<String>) -> AddedLookup {
        let id = answered(act);
        if self.release.protocol == "torrent" {
            return AddedLookup {
                mark: Some(self.mark.clone()),
                id,
                hash: self.release.info_hash.clone().or_else(|| read_hash(act)),
                ..AddedLookup::default()
            };
        }
        AddedLookup {
            mark: Some(self.mark.clone()),
            name: id.is_none().then(|| self.release.name.clone()),
            id,
            category: self.category.clone(),
            after: act.sent_at,
            taken,
            ..AddedLookup::default()
        }
    }
}

/// The lookup of a grab's download, with the downloads other grabs of its client and release
/// name name, for a usenet job looked for by its name.
async fn lookup_of(pool: &PgPool, act: &Act, g: &Grab) -> Result<AddedLookup, sqlx::Error> {
    let by_name = g.release.protocol != "torrent" && answered(act).is_none();
    let taken = if by_name {
        store::taken(pool, &act.integration, act.id, &g.release.name).await?
    } else {
        Vec::new()
    };
    Ok(g.lookup(act, taken))
}

/// The info hash the send read in the torrent's own file.
fn read_hash(act: &Act) -> Option<String> {
    let hash = act.result.as_ref()?.get("info_hash")?.as_str()?;
    Some(hash.to_string())
}

/// `Grab of Some.Release.2020.1080p`.
pub fn label(g: &Grab) -> String {
    format!("Grab of {}", g.release.name)
}

/// The download client a release of this protocol goes to: the first one configured that adds
/// releases and whose access allows it, else the first that adds. `Err` with why none: `None`
/// when no client of the protocol is configured, else the name of one that cannot add.
pub fn client_for<'a>(
    engines: &'a EngineSet,
    protocol: &str,
) -> Result<&'a Arc<dyn DownloadClient>, Option<String>> {
    let of_protocol: Vec<&Arc<dyn DownloadClient>> = engines
        .download_clients
        .iter()
        .filter(|c| c.protocol().as_str() == protocol)
        .collect();
    let adding = || of_protocol.iter().copied().filter(|c| c.adds());
    if let Some(adds) = adding()
        .find(|c| engines.access.allows(c.id(), GRAB))
        .or_else(|| adding().next())
    {
        return Ok(adds);
    }
    Err(of_protocol.first().map(|c| c.id().to_string()))
}

/// The delivery of `grab` to a download client.
pub struct ClientGrabs {
    pool: PgPool,
    engines: Arc<EngineSet>,
    /// The integrations' sync runs (`SINGULARR_SYNC_ENABLED`). Off, no grab goes out.
    sync: bool,
}

/// This outbox with the grabs to download clients.
pub fn with(outbox: Outbox, pool: &PgPool, engines: &Arc<EngineSet>, sync: bool) -> Outbox {
    outbox.deliver(
        KIND,
        GRAB,
        Arc::new(ClientGrabs {
            pool: pool.clone(),
            engines: engines.clone(),
            sync,
        }),
    )
}

/// A download client's words of an act's error, fit to keep: a fixed word for a connection's
/// failure, never its text.
pub(super) fn failure_words(e: &EngineError) -> String {
    crate::core::outbound::short_reason(&e.to_string())
        .unwrap_or("Not sent")
        .to_string()
}

/// What a call to a download client checks once more right before it goes out, after every
/// wait of the way out (a sign-in's read, a turn, a `Retry-After`, a slot): the saved access of
/// the action, read under the shared lock an owner's change takes exclusively and held
/// until the answer is in, then the grant of the key that asked. Its refusal says why, in the
/// act's words.
pub(super) struct ActCheck {
    pool: PgPool,
    integration: String,
    action: &'static str,
    /// The access the environment or the instance file fixes: no saved grant to read.
    fixed: bool,
    /// Who asked: a key's grants are read again. `None`: a step of Singularr's own.
    asker: Option<String>,
    held: Mutex<Option<Transaction<'static, Postgres>>>,
    refused: Mutex<Option<(String, &'static str)>>,
}

impl ActCheck {
    pub(super) fn new(
        pool: &PgPool,
        engines: &EngineSet,
        integration: &str,
        action: &'static str,
        asker: Option<&str>,
    ) -> ActCheck {
        ActCheck {
            pool: pool.clone(),
            integration: integration.to_string(),
            action,
            fixed: engines.access.of(integration).fixed(),
            asker: asker.map(str::to_string),
            held: Mutex::new(None),
            refused: Mutex::new(None),
        }
    }

    /// The saved access read under its lock, then the asker's grants. The lock's transaction
    /// while the access allows the call; why not when it does not.
    async fn judge(
        &self,
    ) -> Result<Option<Transaction<'static, Postgres>>, (String, &'static str)> {
        let unchecked = || ("Could not check access".to_string(), UNAVAILABLE);
        let held = if self.fixed {
            None
        } else {
            let mut tx = self.pool.begin().await.map_err(|_| unchecked())?;
            crate::engines::store::lock_access(&mut tx, &self.integration, false)
                .await
                .map_err(|_| unchecked())?;
            match store::allowed_now(&mut tx, &self.integration, self.action).await {
                Ok(true) => Some(tx),
                Ok(false) => return Err(("Read-only".to_string(), ACCESS)),
                Err(_) => return Err(unchecked()),
            }
        };
        if let Some(actor) = &self.asker {
            let need = Need::act(Area::Acquire, &self.integration, self.action);
            match Outbox::key_hold(&self.pool, actor, need).await {
                Ok(None) => {}
                Ok(Some(why)) => return Err((why.error, GRANT)),
                Err(_) => return Err(unchecked()),
            }
        }
        Ok(held)
    }

    /// The lock let go once the answer is in. Why the check refused, when it did.
    pub(super) async fn release(&self) -> Option<(String, &'static str)> {
        let held = self
            .held
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .take();
        if let Some(tx) = held {
            let _ = tx.rollback().await;
        }
        self.refused
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .take()
    }
}

#[async_trait]
impl SendCheck for ActCheck {
    async fn allows(&self) -> bool {
        // An act of more than one call is judged before each: the last call's lock goes first,
        // so an owner's change between two calls neither waits on it nor stops the next.
        let last = self
            .held
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .take();
        if let Some(tx) = last {
            let _ = tx.rollback().await;
        }
        match self.judge().await {
            Ok(held) => {
                *self.held.lock().unwrap_or_else(PoisonError::into_inner) = held;
                true
            }
            Err(why) => {
                *self.refused.lock().unwrap_or_else(PoisonError::into_inner) = Some(why);
                false
            }
        }
    }
}

impl ClientGrabs {
    /// The link of a grab, opened from its seal. `Err` with the words and class of why not.
    async fn link(&self, g: &Grab) -> Result<String, (&'static str, &'static str)> {
        let row = store::link_of(
            &self.pool,
            &g.release.source,
            g.release.indexer_id,
            &g.release.key,
        )
        .await
        .map_err(|_| ("Could not read the link", UNAVAILABLE))?
        .ok_or(("Link expired", LINK_GONE))?;
        let context = store::link_context(&g.release.source, g.release.indexer_id, &g.release.key);
        self.engines
            .sealer
            .open(&context, &row.sealed)
            .and_then(|bytes| String::from_utf8(bytes).ok())
            .filter(|url| ReleaseLink::accepted(url))
            .ok_or(("Link expired", LINK_GONE))
    }

    /// What the link of a grab leads to, asked of the indexer by Singularr itself. A magnet is
    /// one already.
    async fn file(&self, act: &Act, g: &Grab, link: &str) -> Fetched {
        let Some(out) = &self.engines.out else {
            return Fetched::NoWay;
        };
        let source = g.release.source.as_str();
        let homes = self.homes(out, source).await;
        let torrent = g.release.protocol == "torrent";
        file::fetch(out, (source, &homes), torrent, link, &act.id.to_string()).await
    }

    /// Where the source of a release answers: an indexer manager, or an indexer with an address
    /// of its own. A file may come from there though it lies in the house.
    async fn homes(&self, out: &Outbound, source: &str) -> Vec<reqwest::Url> {
        let mut manager = source.to_string();
        if let Some(id) = source.strip_prefix("feed-") {
            match feeds::one(&self.pool, id)
                .await
                .ok()
                .map(|f| f.answers_at())
            {
                Some(Ok(own)) => return vec![own],
                Some(Err(Some(through))) => manager = through,
                _ => return Vec::new(),
            }
        }
        let listed = out.allowlist().hosts();
        listed
            .filter(|(_, rule)| rule.label == manager)
            .filter_map(|(host, _)| reqwest::Url::parse(host).ok())
            .collect()
    }
}

#[async_trait]
impl Deliver for ClientGrabs {
    fn plan(&self, _act: &Act) -> Plan {
        GRAB_PLAN
    }

    /// Held back: read-only, the sync off, or asked more than [`SEND_WITHIN_HOURS`] ago (its
    /// search is that old, and no worker sent it in time).
    fn held(&self, act: &Act) -> Option<Held> {
        if !self.engines.access.allows(&act.integration, GRAB) {
            return Some(Held::new("Read-only", ACCESS));
        }
        if !self.sync {
            return Some(Held::new(SYNC_IS_OFF, NO_SYNC));
        }
        let waited = Utc::now() - act.created_at;
        (waited > chrono::Duration::hours(SEND_WITHIN_HOURS))
            .then(|| Held::new("Not sent in time", STRANDED))
    }

    fn area(&self, _act: &Act) -> Area {
        Area::Acquire
    }

    async fn send(&self, act: &Act) -> Delivered {
        let no = |error: &str, class: &str| Delivered::No {
            error: error.to_string(),
            class: class.to_string(),
            result: None,
        };
        let Some(client) = self.engines.download_client(&act.integration) else {
            return no("Not configured", UNAVAILABLE);
        };
        if !client.adds() {
            return no("Not supported", NOT_OFFERED);
        }
        let Some(g) = Grab::of(act) else {
            return no("The act names no release", "error");
        };
        let url = match self.link(&g).await {
            Ok(url) => url,
            Err((words, class)) => return no(words, class),
        };
        let mut release = AddRelease {
            url,
            file: None,
            name: g.release.name.clone(),
            category: g.category.clone(),
            tags: g.tags.clone(),
            mark: g.mark.clone(),
            info_hash: g.release.info_hash.clone(),
        };
        let handed = match self.file(act, &g, &release.url).await {
            Fetched::File { bytes, info_hash } => {
                release.file = Some(bytes);
                release.info_hash = info_hash.or(release.info_hash);
                "file"
            }
            Fetched::Magnet { url, info_hash } => {
                release.url = url;
                release.info_hash = info_hash.or(release.info_hash);
                "magnet"
            }
            Fetched::NoWay => "link",
            Fetched::No(words) => return no(&words, NO_FILE),
        };
        // Right before the add goes out, the access and the asker's grant are read again; the
        // access stays locked until the answer is in.
        let check = ActCheck::new(
            &self.pool,
            &self.engines,
            &act.integration,
            GRAB,
            Some(act.actor.as_str()),
        );
        let added = client.add(&release, &check).await;
        let refused = check.release().await;
        if added.is_err()
            && let Some((words, class)) = refused
        {
            return no(&words, class);
        }
        match added {
            Ok(Added::Taken { id }) => Delivered::Answered(json!({
                "download": id.map(|id| id.trim().to_ascii_uppercase()),
                "handed": handed,
                "info_hash": release.info_hash,
            })),
            // Nothing was sent: the client holds the release already. The grab claims nothing
            // and waits for the owner.
            Ok(Added::Already) => Delivered::Unknown {
                error: ALREADY.to_string(),
                result: Some(json!({"already": true})),
            },
            Ok(Added::Refused(words)) => no(&words, REFUSED),
            Ok(Added::Unclear) => Delivered::Unknown {
                error: NO_CLEAR_ANSWER.to_string(),
                result: None,
            },
            // The way out refused it: the access was taken back while it was on its way.
            Err(EngineError::Outbound(OutboundError::NotAllowed { .. })) => no("Read-only", ACCESS),
            Err(e) if e.act_settled_no() => no(&failure_words(&e), UNREACHABLE),
            Err(_) => Delivered::Unknown {
                error: NO_CLEAR_ANSWER.to_string(),
                result: None,
            },
        }
    }

    /// The download found by what names it confirms the grab. Not seen decides nothing.
    async fn confirm(&self, act: &Act) -> Result<Confirmation, String> {
        let client = self
            .engines
            .download_client(&act.integration)
            .ok_or_else(|| format!("{} is not configured", act.integration))?;
        let g = Grab::of(act).ok_or("The act names no release")?;
        if already(act) {
            return Ok(Confirmation::NotYet);
        }
        let lookup = lookup_of(&self.pool, act, &g)
            .await
            .map_err(|e| e.to_string())?;
        let found = client
            .added(std::slice::from_ref(&lookup))
            .await
            .map_err(|e| failure_words(&e))?;
        Ok(match found.into_iter().next().flatten() {
            Some(d) => Confirmation::Done(json!({
                "download": d.download_id,
                "state": said(&d.state),
            })),
            None => Confirmation::NotYet,
        })
    }

    fn words(&self, act: &Act) -> Map<String, Value> {
        let mut out = Map::new();
        let Some(g) = Grab::of(act) else {
            return out;
        };
        out.insert("title_id".into(), json!(g.title.id));
        out.insert("title".into(), json!(g.title.title));
        out.insert("kind".into(), json!(g.title.kind));
        out.insert("tmdb_id".into(), json!(g.title.tmdb_id));
        out.insert("label".into(), json!(label(&g)));
        out.insert("release".into(), json!(g.release.name));
        out.insert("indexer".into(), json!(g.release.indexer));
        out.insert("client".into(), json!(g.client));
        out.insert("client_name".into(), json!(g.client_name));
        out.insert("library".into(), json!(g.library.id));
        out
    }

    fn not_done(&self, _act: &Act) -> String {
        "Not in client".to_string()
    }

    /// A client that was given a link and shows no download had, most of the time, no way to it.
    fn not_seen(&self, act: &Act) -> String {
        let handed = act.result.as_ref().and_then(|r| r.get("handed"));
        match handed.and_then(Value::as_str) {
            Some("link") => "Not seen: the client may have no way to the indexer".to_string(),
            _ => "Not seen".to_string(),
        }
    }

    async fn changed(&self, tx: &mut JournalTx, act: &Act) -> Result<(), sqlx::Error> {
        if act.state != CONFIRMED {
            return Ok(());
        }
        // A read named the download: the record names it from now on. The client's answer and
        // the owner's word name none.
        let named = act
            .result
            .as_ref()
            .and_then(|r| r.pointer("/confirmed/download"))
            .and_then(Value::as_str)
            .filter(|id| !id.trim().is_empty());
        if let Some(id) = named {
            store::named(tx.conn(), act.id, id).await?;
        }
        if let Some(g) = Grab::of(act) {
            tx.append_one(release_grabbed(act, &g)).await?;
        }
        Ok(())
    }
}

/// `release_grabbed`, once a read found the download (or the owner marked it done): about the
/// title, by who asked.
fn release_grabbed(act: &Act, g: &Grab) -> NewEvent {
    let mut body = json!({
        "act": act.id,
        "title_id": g.title.id,
        "title": g.title.title,
        "kind": g.title.kind,
        "tmdb_id": g.title.tmdb_id,
        "release": g.release.name,
        "indexer": g.release.indexer,
        "size_bytes": g.release.size,
        "season": g.season,
        "episodes": g.episodes,
        "edition": g.edition,
        "client": g.client,
        "client_name": g.client_name,
        "library": g.library.id,
        "by_hand": act.error_class.as_deref() == Some(DONE_BY_HAND),
    });
    if let Some(found) = act.result.as_ref().and_then(|r| r.get("confirmed")) {
        body["confirmed"] = found.clone();
    }
    match g.title.id {
        Some(id) => event("release_grabbed", "title", id, &act.actor, body),
        None => event("release_grabbed", "act", act.id, &act.actor, body),
    }
}

/// The grabs of one client sent within the last hour and not settled yet, read once more by the
/// downloads pass: one the listing names by the id its client gave is confirmed by it; the rest
/// are looked for in one read of the client for them all. A download found confirms its act, or
/// names a grab the owner marked done. Not found decides nothing. Then the marks of the torrents
/// a read named are taken off, best effort. Whether a grab of the client is left without a name:
/// while one is, no download of the client is called unassigned. An older grab holds nothing.
pub async fn settle_unnamed(
    pool: &PgPool,
    outbox: &Outbox,
    engines: &EngineSet,
    client: &Arc<dyn DownloadClient>,
    listed: &[String],
) -> Result<bool, sqlx::Error> {
    let mut left = false;
    let mut found: Vec<(Act, Option<AddedDownload>)> = Vec::new();
    let mut asked: Vec<(Act, AddedLookup)> = Vec::new();
    for row in store::unsettled(pool, client.id()).await? {
        if row.download_id.is_some() {
            continue;
        }
        let Some(act) = crate::core::outbox::act(pool, row.act_id).await? else {
            continue;
        };
        let Some(g) = Grab::of(&act) else {
            continue;
        };
        // Pending or sending: its send's job has it in hand.
        if !act.rests() {
            left = true;
            continue;
        }
        // Nothing of a release the client held already was sent: nothing will name it.
        if already(&act) {
            continue;
        }
        // The id its client gave, listed: no read is needed.
        let id = answered(&act).filter(|id| listed.iter().any(|l| l.eq_ignore_ascii_case(id)));
        if let Some(id) = id {
            let seen = AddedDownload {
                download_id: id,
                state: "listed".to_string(),
            };
            found.push((act, Some(seen)));
            continue;
        }
        let lookup = lookup_of(pool, &act, &g).await?;
        asked.push((act, lookup));
    }
    if !asked.is_empty() {
        let lookups: Vec<AddedLookup> = asked.iter().map(|(_, l)| l.clone()).collect();
        let answers = match client.added(&lookups).await {
            Ok(answers) => answers,
            Err(e) => {
                tracing::warn!(target: "singularr::grabs", client = client.id(), error = %failure_words(&e), "the grabs of a client could not be read");
                Vec::new()
            }
        };
        let mut answers = answers.into_iter();
        for (act, _) in asked {
            found.push((act, answers.next().flatten()));
        }
    }
    for (act, download) in found {
        match (download, act.state.as_str()) {
            (Some(d), CONFIRMED) => {
                let mut conn = pool.acquire().await?;
                store::named(&mut conn, act.id, &d.download_id).await?;
            }
            (Some(d), _) => {
                let value = json!({
                    "download": d.download_id,
                    "state": said(&d.state),
                });
                if outbox.found(act.id, value).await?.is_none() {
                    left = true;
                }
            }
            // Marked done by the owner and named by no read: it holds nothing.
            (None, CONFIRMED) => {}
            (None, _) => left = true,
        }
    }
    unmark(pool, engines, client).await;
    Ok(left)
}

/// The marks of the torrents of one client a read named in the last hour, each taken off once,
/// best effort: a mark left on is one more tag in the client. The act stays as it is. While the
/// workspace is held after a restore every mark stays on; the passes after the resume take off
/// those a read named within their hour.
async fn unmark(pool: &PgPool, engines: &EngineSet, client: &Arc<dyn DownloadClient>) {
    match crate::core::hold::held(pool).await {
        Ok(None) => {}
        Ok(Some(_)) => return,
        Err(e) => {
            tracing::warn!(target: "singularr::grabs", client = client.id(), error = %e, "the hold could not be read: the marks stay on");
            return;
        }
    }
    let marked = match store::marked(pool, client.id()).await {
        Ok(marked) => marked,
        Err(e) => {
            tracing::warn!(target: "singularr::grabs", client = client.id(), error = %e, "the marks of a client could not be read");
            return;
        }
    };
    for (act, mark) in marked {
        let check = ActCheck::new(pool, engines, client.id(), GRAB, None);
        let taken_off = client.unmark(&mark, &check).await;
        check.release().await;
        match taken_off {
            Ok(()) => {
                if let Err(e) = store::unmarked(pool, act).await {
                    tracing::warn!(target: "singularr::grabs", act, error = %e, "a grab's mark could not be recorded as taken off");
                }
            }
            Err(e) => {
                tracing::warn!(target: "singularr::grabs", act, error = %failure_words(&e), "a grab's mark was not taken off its torrent");
            }
        }
    }
}

/// An indexer manager whose search results keep their links, sealed: a grab of one of them then
/// finds its link. The names of its indexers come from the inventory read before each search.
pub struct Linking {
    pool: PgPool,
    sealer: Sealer,
    inner: Arc<dyn IndexerSource>,
    names: Mutex<HashMap<i64, String>>,
}

impl Linking {
    pub fn wrap(
        pool: &PgPool,
        sealer: &Sealer,
        inner: Arc<dyn IndexerSource>,
    ) -> Arc<dyn IndexerSource> {
        Arc::new(Linking {
            pool: pool.clone(),
            sealer: sealer.clone(),
            inner,
            names: Mutex::new(HashMap::new()),
        })
    }

    async fn keep(&self, indexer: i64, page: &IndexerPage) -> Result<(), String> {
        if page.offers.iter().all(|o| o.link.is_none()) {
            return Ok(());
        }
        let key = self.sealer.key(true).ok_or("no key")?;
        let name = self
            .names
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .get(&indexer)
            .cloned()
            .unwrap_or_else(|| self.inner.name().to_string());
        let mut conn = self.pool.acquire().await.map_err(|e| e.to_string())?;
        store::keep_links(
            &mut conn,
            &key,
            self.inner.id(),
            indexer,
            &name,
            &page.offers,
        )
        .await
        .map(|_| ())
        .map_err(|e| e.to_string())
    }
}

#[async_trait]
impl IndexerSource for Linking {
    fn id(&self) -> &str {
        self.inner.id()
    }
    fn name(&self) -> &str {
        self.inner.name()
    }
    fn preferences(&self) -> IndexerPreferences {
        self.inner.preferences()
    }
    fn manager(&self) -> Option<&'static str> {
        self.inner.manager()
    }
    async fn inventory(&self) -> Result<IndexerInventory, EngineError> {
        let inventory = self.inner.inventory().await?;
        let mut names = self.names.lock().unwrap_or_else(PoisonError::into_inner);
        for i in &inventory.indexers {
            names.insert(i.id, i.name.clone());
        }
        Ok(inventory)
    }
    async fn recent(&self, offset: usize, limit: usize) -> Result<IndexerPage, EngineError> {
        self.inner.recent(offset, limit).await
    }
    async fn announcements(&self, since: i64, limit: usize) -> Result<IndexerPage, EngineError> {
        self.inner.announcements(since, limit).await
    }
    async fn search(&self, query: &IndexerQuery) -> Result<IndexerPage, EngineError> {
        let page = self.inner.search(query).await?;
        if let Err(e) = self.keep(query.indexer, &page).await {
            tracing::warn!(target: "singularr::grabs", source = self.inner.id(), error = %e, "the links of a search were not kept");
        }
        Ok(page)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn grab(kind: &str, hash: Option<&str>) -> Grab {
        Grab {
            asked: None,
            library: LibraryRef {
                id: "lib-1".into(),
                revision: 3,
                name: "Films".into(),
            },
            title: TitleRef {
                id: Some(12),
                kind: kind.into(),
                tmdb_id: 603,
                title: "A Film".into(),
                year: Some(1999),
            },
            season: (kind == "show").then_some(1),
            episodes: if kind == "show" { vec![2] } else { Vec::new() },
            edition: None,
            cut: None,
            profile: "hd".into(),
            request: None,
            release: ReleaseRef {
                name: "A.Film.1999.1080p".into(),
                indexer: "Feed".into(),
                source: "feed-x".into(),
                indexer_id: 1,
                key: "k1".into(),
                size: Some(9),
                protocol: "torrent".into(),
                info_hash: hash.map(str::to_string),
            },
            searched_at: DateTime::from_timestamp(1_795_584_000, 0).unwrap(),
            verdict: "accepted".into(),
            client: "qbittorrent".into(),
            client_name: "qBittorrent".into(),
            category: Some("movies".into()),
            tags: Grab::tags_for("torrent", "singularr-0123"),
            mark: "singularr-0123".into(),
            again: false,
        }
    }

    /// The ask names the release by its hash when known: the same torrent from two indexers is
    /// one ask. The open key is the title's scope in the library, whatever the release.
    #[test]
    fn an_ask_is_the_library_the_title_and_the_release() {
        let hash = "C12FE1C06BBA254A9DC9F519B335AA7C1367A88A";
        let a = grab("movie", Some(hash));
        let mut b = a.clone();
        b.release.source = "prowlarr".into();
        b.release.key = "other".into();
        assert_eq!(a.ask(), b.ask());
        assert_eq!(a.open_key(), "grab:lib-1:movie-603:any");
        let mut keyed = grab("movie", None);
        assert_ne!(keyed.ask(), a.ask());
        keyed.library.revision = 4;
        assert_ne!(keyed.ask(), grab("movie", None).ask());
        assert_eq!(keyed.open_key(), a.open_key());
        // A movie's scope and ask are its cut, however its edition is written.
        let editions = EditionList::shipped();
        let mut cut = a.clone();
        cut.edition = Some(" Director's Cut ".into());
        cut.cut = cut_of(editions, cut.edition.as_deref());
        let mut written = cut.clone();
        written.edition = Some("directors-cut".into());
        written.cut = cut_of(editions, written.edition.as_deref());
        assert_eq!(cut.open_key(), "grab:lib-1:movie-603:directors-cut");
        assert_eq!(
            (written.open_key(), written.ask()),
            (cut.open_key(), cut.ask())
        );
        assert_ne!(cut.ask(), a.ask());
        assert_eq!(
            cut_of(editions, Some(" Qwertyuiop ")).as_deref(),
            Some("other:qwertyuiop")
        );
        assert_eq!(cut_of(editions, Some("  ")), None);
        assert_eq!(cut_of(editions, None), None);
        // An edition with no letter or digit names no cut: the decision takes any cut for it, so
        // its scope and ask are those of a press without an edition.
        assert_eq!(cut_of(editions, Some("!")), None);
        assert_eq!(cut_of(editions, Some(" - ")), None);
        let mut marks = a.clone();
        marks.edition = Some("!".into());
        marks.cut = cut_of(editions, marks.edition.as_deref());
        assert_eq!((marks.open_key(), marks.ask()), (a.open_key(), a.ask()));
        assert_eq!(grab("show", None).open_key(), "grab:lib-1:show-603:s1e2");
        let mut again = a.clone();
        again.again = true;
        assert_ne!(again.ask(), a.ask());
        assert_eq!(again.open_key(), a.open_key());
        // The time of the search and its verdict are no part of the ask.
        let mut later = a.clone();
        later.searched_at = DateTime::from_timestamp(1_795_590_000, 0).unwrap();
        later.verdict = "refused".into();
        assert_eq!(later.ask(), a.ask());
        let m = new_mark();
        assert!(m.starts_with("singularr-") && m.len() == 26 && m != new_mark());
    }

    /// The act's request holds no link and gives its grab back.
    #[test]
    fn the_act_holds_the_grab_and_no_link() {
        let g = grab("movie", None);
        let new = g.act("user:o");
        assert_eq!((new.kind.as_str(), new.action.as_str()), (KIND, GRAB));
        assert_eq!(new.subject, Some(("title".to_string(), "12".to_string())));
        let back: Grab = serde_json::from_value(new.request.clone()).unwrap();
        assert_eq!(back, g);
        assert!(!new.request.to_string().contains("://"));
        assert_eq!(label(&g), "Grab of A.Film.1999.1080p");
    }
}
