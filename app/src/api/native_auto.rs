//! `POST /api/v1/titles/{id}/native-search`: the automatic search of a Native movie, episode or
//! season, decided and sent by Singularr (GitHub #12); `GET /api/v1/titles/{id}/native-search/{run}`:
//! the run a press started, as it goes.
//!
//! - **The run.** A press is answered at once (202) with its run, which goes on as a task of its
//!   own: a page closed meanwhile does not stop it. The caller who pressed reads it under its
//!   title, each search's result as soon as it is decided; no other caller reads it. Its record
//!   is kept in memory [`KEPT`] after it ends. After a restart it can no longer be followed: the
//!   journal holds every decision.
//! - **An episode** is searched once it has aired ([`aired`]), pressed alone as in a season: one
//!   not aired yet is held as such, when only fakes carry its name.
//! - **What holds a scope** ([`held`]): a grab of it open, or a grab of it confirmed whose download
//!   its client still lists, however long ago it was confirmed. While that client cannot be read
//!   the scope is held too: a read that cannot tell decides nothing. A held scope is not searched;
//!   its result says why and names the act, its release (the download Activity's queue lists)
//!   and where that queue lists it. The same is read again right before a send.
//! - **The search** is the interactive list's (`native_search::discover`): the same offers judged
//!   the same way, Prowlarr's indexers asked as Prowlarr sets them for automatic search. Then the
//!   decision's automatic choice (`acquire::native::decide`) is made with what holds after the
//!   search: the library at its revision now, its quality profile in the policy in force, the
//!   files it holds now. A library or a profile changed meanwhile holds. The search is remembered
//!   with each offer's verdict (`native_grab::options`), as the list remembers it.
//! - **The send** is the grab's (`native_grab::take`): the release the decision took goes through
//!   the grab's checks and its act. A hold sends nothing. A release taken is not sent when its
//!   client is read-only or outside the caller's grants, when a usenet release has no download
//!   category (the search answer's own words), when its scope is held by then, or when the grab
//!   refuses it; the result says why in a few words.
//! - **Before anything is searched:** the sync on, a download client that adds releases, the
//!   caller's grant of its `grab`, and write access to one so granted.
//! - **One run at a time** for a caller, a source and a title's scope in a library ([`Running`]):
//!   the same caller's press from the same source while it runs joins it. Runs of other callers
//!   or sources meet at the grab's open key. A season's wanted episodes ([`wanted`]) are searched
//!   one after another, each under its episode's key, so the same caller's press of one of them
//!   joins; an episode whose search fails is reported with why, and the season goes on. A
//!   caller's presses have [`PER_CALLER`] runs going on at most (a season's counts once, and so
//!   does a Native request's whole search, its parts searched one after another): one more
//!   press answers 429 until one ends. Run ids count on from the process's start time.
//! - **The journal** keeps one `search_decided` per decided search, by who started it: the offers
//!   judged, the choice or the hold, the act. A scope held before its search, and a search that
//!   failed, decided nothing.

use super::acquire::not_asked;
use super::config::conflict_of;
use super::native_grab::{self, GrabOptions, Offered, Taken, client_name, not_taken};
use super::native_search::{Found, discover, target};
use super::processing::{SEND_WAIT, titled};
use super::routes::{ApiJson, ApiPath};
use super::state::AppState;
use crate::acquire::failed::{self, Retry, RetryCheck};
use crate::acquire::grabs::{self, GRAB, scope_of};
use crate::acquire::native::{self, Asked, DecisionView, Results};
use crate::acquire::wanted::{aired, holding, search_holding};
use crate::catalog::{
    configuration::Mode,
    defined::{self, DefinedLibrary},
    model::TitleKind,
};
use crate::core::auth::Caller;
use crate::core::error::{AppError, AppResult};
use crate::core::http::Problem;
use crate::core::journal::event;
use crate::core::model::{Area, Need};
use crate::core::outbox::{self, Act};
use crate::core::schema::ProblemDoc;
use crate::engines::DownloadStatus;
use crate::engines::access::read_only_words;
use axum::{
    Extension, Json,
    extract::State,
    http::{HeaderMap, HeaderValue, StatusCode, header},
    response::{IntoResponse, Response},
};
use chrono::Utc;
use futures::FutureExt;
use futures::future::{BoxFuture, Shared};
use serde::{Deserialize, Serialize};
use serde_json::json;
use singularr_core::decision::{Holding, Profile};
use std::collections::HashMap;
use std::collections::hash_map::Entry;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};
use utoipa::ToSchema;

/// Why a release taken was not sent: the same grab went through within the last day.
const SENT_RECENTLY: &str = "Sent within the last day";
/// Why a release taken was not sent: the search kept no link of it.
const NO_LINK: &str = "Link expired";
/// Why a scope is held: a grab of it is open.
const GRAB_OPEN: &str = "Grab open";
/// Why an episode is not searched: it has not aired yet ([`aired`]).
const NOT_AIRED: &str = "Not aired";
/// Why a run failed when its task stopped without an end.
const STOPPED: &str = "The automatic search stopped.";
/// Why a press began nothing: its caller has [`PER_CALLER`] runs going on.
const SEARCH_BUSY: &str = "Search busy";
/// How long a run's record is kept once it ended: its page follows it meanwhile.
const KEPT: Duration = Duration::from_secs(10 * 60);
/// A run's states.
const RUNNING: &str = "running";
const DONE: &str = "done";
const FAILED: &str = "failed";

/// An automatic search of a Native title: the library, and a movie, one episode or a season.
#[derive(Debug, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(super) struct NativeAutoRequest {
    /// The Native library, and the revision the page knows.
    library: String,
    revision: i64,
    /// A show's season: alone, its wanted episodes (aired, nothing of them held by the library);
    /// with `episode`, that one episode.
    season: Option<i32>,
    episode: Option<i32>,
    /// A movie's edition.
    edition: Option<String>,
    /// Where the offers come from, as in the interactive list: `collected` (the default), or
    /// `direct` or `prowlarr`, which spend upstream queries.
    source: Option<String>,
}

/// A reason in the decision's words.
#[derive(Debug, Clone, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub(super) struct AutoReason {
    /// `identity`, `profile`, `source` or `current`.
    kind: String,
    code: String,
    label: String,
    detail: Option<String>,
}

/// What the decision made of one search's offers.
#[derive(Debug, Clone, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub(super) struct AutoDecision {
    /// `take` or `hold`.
    action: String,
    reason: AutoReason,
}

impl AutoDecision {
    fn of(d: &DecisionView) -> AutoDecision {
        AutoDecision {
            action: d.action.clone(),
            reason: AutoReason {
                kind: d.reason.kind.clone(),
                code: d.reason.code.clone(),
                label: d.reason.label.clone(),
                detail: d.reason.detail.clone(),
            },
        }
    }
}

/// A release the decision named.
#[derive(Debug, Clone, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub(super) struct AutoRelease {
    name: String,
    /// The source's name, as the search shows it.
    source: String,
    /// The offer as the search names it: its source's id, its indexer, its identifier there.
    connector: String,
    indexer: i64,
    key: String,
    /// `torrent` or `usenet`, when its link is kept.
    protocol: Option<String>,
    size: Option<u64>,
    quality: Option<String>,
    /// Its score in the library's quality profile.
    score: Option<i32>,
}

impl AutoRelease {
    fn of(f: &native::Found) -> AutoRelease {
        AutoRelease {
            name: f.candidate.offer.name.clone(),
            source: f.source.clone(),
            connector: f.connector.clone(),
            indexer: f.indexer,
            key: f.release.clone(),
            protocol: f.protocol.clone(),
            size: f.candidate.offer.size,
            quality: f.candidate.quality.clone(),
            score: f.candidate.score,
        }
    }
}

/// The grab of the release taken.
#[derive(Debug, Clone, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub(super) struct AutoGrab {
    /// The act (`GET /api/v1/acts/{id}`).
    act: i64,
    /// The act's state when its search ended: `pending` and `sending` go on; `sent` once the
    /// client took it, `confirmed` once a read found the download; `unknown`, `failed`,
    /// `cancelled`.
    state: String,
    /// The download client, by integration id, and its name.
    client: String,
    client_name: String,
    /// What the client said when it did not take the release, or took it without a clear answer.
    detail: Option<String>,
}

impl AutoGrab {
    fn of(s: &AppState, act: &Act) -> AutoGrab {
        let detail = match act.state.as_str() {
            outbox::PENDING | outbox::SENDING | outbox::SENT | outbox::CONFIRMED => None,
            _ => not_taken(s, act).detail,
        };
        AutoGrab {
            act: act.id,
            state: act.state.clone(),
            client: act.integration.clone(),
            client_name: client_name(s, &act.integration),
            detail,
        }
    }
}

/// Why a scope was not searched, or a release taken not sent, and the act it names.
#[derive(Debug, Clone, Default, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub(super) struct NotSent {
    /// In a status's few words: `Not aired`, `Grab open`, `Downloading in qBittorrent`,
    /// `Failed in SABnzbd`, `Couldn't read qBittorrent`, `Needs write access to qBittorrent`,
    /// `Verdict out of date`.
    reason: String,
    /// The act it names: the grab of the scope open, or confirmed with its download listed, or
    /// the same grab sent within the last day.
    act: Option<i64>,
    /// The act's release, by its name: the download that holds the scope, which Activity's
    /// queue lists under that name.
    release: Option<String>,
    /// Where Activity's queue lists that download, in its `stage` words, as its client listed it
    /// now: `downloading`, `seeding`, `completed` or `failed`. Absent while its grab is open or
    /// its client cannot be read.
    stage: Option<String>,
}

impl NotSent {
    /// Why, naming the act and its release.
    async fn naming(s: &AppState, reason: String, act: Option<i64>) -> AppResult<NotSent> {
        let release = match act {
            Some(id) => grabs::store::one(&s.pool, id).await?.map(|g| g.release),
            None => None,
        };
        Ok(NotSent {
            reason,
            act,
            release,
            stage: None,
        })
    }
}

/// Where Activity's queue lists a download its client lists now: its rule
/// (`labels::queue_stage`) for a download no manager's queue holds, as a Native grab's.
fn stage_of(d: &crate::engines::ClientDownload) -> &'static str {
    super::pages::labels::queue_stage(
        false,
        d.progress,
        false,
        d.protocol == crate::engines::Protocol::Usenet,
        Some(d.status.as_str()),
    )
}

/// One movie or episode and what came of it: held, failed, or searched and decided.
#[derive(Debug, Clone, Default, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub(super) struct AutoSearch {
    /// A show's season and episode; absent for a movie.
    season: Option<i32>,
    episode: Option<i32>,
    /// Why it was not searched: an episode not aired yet; a grab of it is open, or its download
    /// is in its client, or that client cannot be read, with the grab's act and release.
    held: Option<NotSent>,
    /// Why its search failed, in a few words: a season goes on to its next episode.
    error: Option<String>,
    /// The offers judged for it: an offer of another title, episode or cut does not count.
    candidates: usize,
    /// What the decision made of them; absent when it was held or failed.
    decision: Option<AutoDecision>,
    /// The release the decision names: the one it took, or the one it held on.
    release: Option<AutoRelease>,
    /// The grab of the release taken.
    grab: Option<AutoGrab>,
    /// Why the release taken was not sent.
    not_sent: Option<NotSent>,
}

impl AutoSearch {
    fn of(episode: Option<(i32, i32)>) -> AutoSearch {
        AutoSearch {
            season: episode.map(|(season, _)| season),
            episode: episode.map(|(_, number)| number),
            ..AutoSearch::default()
        }
    }
}

/// A run of the automatic search, as the caller who pressed reads it.
#[derive(Debug, Clone, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub(super) struct NativeAutoRun {
    /// The run: `GET /api/v1/titles/{id}/native-search/{run}`.
    run: u64,
    /// `running`; `done` once every search is held, failed or decided; `failed` when the run
    /// stopped (`error`).
    state: String,
    /// `movie-603` or `show-1396`.
    title: String,
    library: String,
    revision: i64,
    /// The library's quality profile, by its name.
    profile: String,
    /// Where the offers come from: `collected`, `direct` or `prowlarr`.
    source: String,
    season: Option<i32>,
    edition: Option<String>,
    /// A season's wanted episodes in the order they are searched, once read.
    episodes: Option<Vec<i32>>,
    /// One result for a movie or an episode; one per wanted episode of a season, in order, each as
    /// soon as it is decided.
    searches: Vec<AutoSearch>,
    /// Why the run stopped, in a few words.
    error: Option<String>,
    /// The press joined a run going on: in the press's answer only.
    joined: bool,
}

/// One run: who pressed, its record, and when it ended.
struct Run {
    /// Only the caller who pressed ([`starter`]) reads it.
    starter: String,
    record: Mutex<Record>,
}

struct Record {
    view: NativeAutoRun,
    ended: Option<Instant>,
}

impl Run {
    fn lock(&self) -> MutexGuard<'_, Record> {
        self.record.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn view(&self) -> NativeAutoRun {
        self.lock().view.clone()
    }

    fn ended(&self) -> Option<Instant> {
        self.lock().ended
    }

    fn update(&self, change: impl FnOnce(&mut NativeAutoRun)) {
        change(&mut self.lock().view);
    }

    /// Its end: `done`, or `failed` with why. `stopped`: its task ended without an end of its
    /// own. Once only.
    fn end(&self, stopped: bool) {
        let mut record = self.lock();
        let view = &mut record.view;
        if view.state == RUNNING {
            if stopped && view.error.is_none() {
                view.error = Some(STOPPED.to_string());
            }
            view.state = if view.error.is_some() { FAILED } else { DONE }.to_string();
        }
        record.ended.get_or_insert_with(Instant::now);
    }
}

/// What the joiners of a run wait for: its task's end.
type Ending = Shared<BoxFuture<'static, ()>>;

/// A run begun or joined.
struct Begun {
    run: Arc<Run>,
    ending: Ending,
    joined: bool,
}

/// A run going on under its key: its id, what its joiners wait for, and whether a press began it
/// (a season's episodes are begun by its run).
struct Open {
    id: u64,
    ending: Ending,
    pressed: bool,
}

/// The runs of this process: those going on, by key, and every run going on or ended within
/// [`KEPT`], by id.
#[derive(Default)]
struct Runs {
    open: HashMap<String, Open>,
    all: HashMap<u64, Arc<Run>>,
}

impl Runs {
    /// The runs ended over [`KEPT`] ago, forgotten.
    fn prune(&mut self, now: Instant) {
        self.all
            .retain(|_, run| run.ended().is_none_or(|at| now.duration_since(at) < KEPT));
    }

    /// The runs going on that a press of `starter` began.
    fn pressed_by(&self, starter: &str) -> usize {
        self.open
            .values()
            .filter(|o| o.pressed && self.all.get(&o.id).is_some_and(|r| r.starter == starter))
            .count()
    }
}

/// The Native searches that may run at once, interactive and automatic together.
const SLOTS: usize = 3;
/// The runs one caller's presses may have going on, a season counting once: one more press is
/// refused ("Search busy") until one of them ends. Each spends indexer queries.
const PER_CALLER: usize = 10;

/// The Native searches of this process: the slots they share, and the runs of the automatic
/// search, each under its key (who pressed, the source, the library, the title and its scope).
pub struct Running {
    /// Interactive searches take a slot or answer "Search busy"; automatic ones wait for one.
    pub(super) slots: tokio::sync::Semaphore,
    runs: Mutex<Runs>,
    next: AtomicU64,
    joined: AtomicU64,
}

impl Default for Running {
    fn default() -> Running {
        // Run ids count on from the time the process started, in milliseconds: a page still
        // following a run from before a restart reads none of this process's runs.
        let started = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| u64::try_from(d.as_millis()).unwrap_or_default());
        Running {
            slots: tokio::sync::Semaphore::new(SLOTS),
            runs: Mutex::default(),
            next: AtomicU64::new(started),
            joined: AtomicU64::default(),
        }
    }
}

impl Running {
    /// How many presses joined a run going on, since the start.
    pub fn joined(&self) -> u64 {
        self.joined.load(Ordering::Relaxed)
    }

    fn runs(&self) -> MutexGuard<'_, Runs> {
        self.runs.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// The run going on under `key`, joined; else a run begun under it with `view`, its task
    /// `start` on a task of its own, which no closed page stops. None when a press (`pressed`)
    /// would begin one more run than its caller may have going on ([`PER_CALLER`]).
    fn join_or_start(
        &self,
        key: &str,
        starter: &str,
        pressed: bool,
        mut view: NativeAutoRun,
        start: impl FnOnce(Arc<Run>) -> BoxFuture<'static, ()>,
    ) -> Option<Begun> {
        let mut runs = self.runs();
        runs.prune(Instant::now());
        if let Some(open) = runs.open.get(key)
            && let Some(run) = runs.all.get(&open.id)
        {
            self.joined.fetch_add(1, Ordering::Relaxed);
            return Some(Begun {
                run: run.clone(),
                ending: open.ending.clone(),
                joined: true,
            });
        }
        if pressed && runs.pressed_by(starter) >= PER_CALLER {
            return None;
        }
        let id = self.next.fetch_add(1, Ordering::Relaxed) + 1;
        view.run = id;
        let run = Arc::new(Run {
            starter: starter.to_string(),
            record: Mutex::new(Record { view, ended: None }),
        });
        // The task ends by taking its key off (`Ends`), which waits for this lock: the key is in
        // before it can be taken off.
        let task = tokio::spawn(start(run.clone()));
        let ending = async move {
            let _ = task.await;
        }
        .boxed()
        .shared();
        runs.open.insert(
            key.to_string(),
            Open {
                id,
                ending: ending.clone(),
                pressed,
            },
        );
        runs.all.insert(id, run.clone());
        Some(Begun {
            run,
            ending,
            joined: false,
        })
    }

    fn done(&self, key: &str, id: u64) {
        let mut runs = self.runs();
        if runs.open.get(key).is_some_and(|o| o.id == id) {
            runs.open.remove(key);
        }
    }

    /// A run as it is now, for the caller who pressed and under its title.
    fn read(&self, id: u64, starter: &str, title: &str) -> Option<NativeAutoRun> {
        let run = {
            let mut runs = self.runs();
            runs.prune(Instant::now());
            runs.all.get(&id)?.clone()
        };
        if run.starter != starter {
            return None;
        }
        Some(run.view()).filter(|view| view.title == title)
    }
}

/// Ends a run when its task ends, whichever way it ends: one that stopped without an end of its
/// own is failed. Its key is taken off the runs going on.
struct Ends {
    s: AppState,
    key: String,
    run: Arc<Run>,
}

impl Drop for Ends {
    fn drop(&mut self) {
        self.run.end(true);
        let id = self.run.lock().view.run;
        self.s.native_searches.done(&self.key, id);
    }
}

/// Who pressed, as a run keeps it: the owner by their address, a key by its id.
fn starter(caller: &Caller) -> String {
    match caller {
        Caller::Owner { email } => format!("user:{email}"),
        Caller::Key { id, .. } => format!("key:{id}"),
    }
}

/// What a press asked, checked: the title, the library as the press found it, the source, who
/// pressed.
#[derive(Clone)]
struct Ask {
    kind: TitleKind,
    tmdb: i64,
    /// A movie's edition as asked, and its cut ([`grabs::cut_of`]): its scope.
    edition: Option<String>,
    cut: Option<String>,
    source: String,
    library: DefinedLibrary,
    /// The library's quality profile, by its name, as the press found it.
    profile: String,
    starter: String,
    /// The Native request the search serves (its portal intent): its grabs carry it.
    request: Option<i64>,
    /// The failed download whose failure started the search (`acquire::failed`).
    retry: Option<Retry>,
}

impl Ask {
    fn k(&self) -> &'static str {
        self.kind.as_str()
    }

    /// A movie's scope, its cut; or one episode's.
    fn scope(&self, episode: Option<(i32, i32)>) -> String {
        match episode {
            Some((season, number)) => scope_of("show", Some(season), &[number], None),
            None => scope_of(self.k(), None, &[], self.cut.as_deref()),
        }
    }

    /// What one run at a time holds: who pressed, the source, the library, the title and the
    /// scope.
    fn key(&self, scope: &str) -> String {
        format!(
            "{}|{}|{}:{}-{}:{scope}",
            self.starter,
            self.source,
            self.library.id,
            self.k(),
            self.tmdb
        )
    }

    /// The open key of a grab of the movie or of one episode ([`grabs::open_key_of`]).
    fn open_key(&self, episode: Option<(i32, i32)>) -> String {
        let (season, episodes) = match episode {
            Some((season, number)) => (Some(season), vec![number]),
            None => (None, Vec::new()),
        };
        grabs::open_key_of(
            &self.library.id,
            self.k(),
            self.tmdb,
            season,
            &episodes,
            self.cut.as_deref(),
        )
    }

    /// A run as it begins.
    fn view(&self, season: Option<i32>) -> NativeAutoRun {
        NativeAutoRun {
            run: 0,
            state: RUNNING.to_string(),
            title: format!("{}-{}", self.k(), self.tmdb),
            library: self.library.id.clone(),
            revision: self.library.revision,
            profile: self.profile.clone(),
            source: self.source.clone(),
            season,
            edition: self.edition.clone(),
            episodes: None,
            searches: Vec::new(),
            error: None,
            joined: false,
        }
    }
}

/// A failure of a search in a few words: what a database or internal failure was stays in the
/// log.
fn words_of(e: AppError) -> String {
    if matches!(e, AppError::Db(_) | AppError::Internal(_)) {
        tracing::error!(target: "singularr::native_auto", error = %e, "an automatic search failed");
    }
    let p = e.problem();
    p.detail.unwrap_or(p.title)
}

/// The run of a movie or of one episode, joined while it runs, else begun. `wait`: how long its
/// grab waits for the client's answer. `pressed`: begun by a press, not by a season's run; None
/// when its caller has [`PER_CALLER`] runs going on.
fn begin_one(
    s: &AppState,
    caller: &Caller,
    ask: &Ask,
    episode: Option<(i32, i32)>,
    wait: Duration,
    pressed: bool,
) -> Option<Begun> {
    let mut key = ask.key(&ask.scope(episode));
    // Only another run of this failure can share its route and intent.
    if let Some(retry) = &ask.retry {
        key.push_str(&format!("|failure-{}", retry.failure));
    }
    let view = ask.view(episode.map(|(season, _)| season));
    let starter = ask.starter.clone();
    let (st, caller, ask, at) = (s.clone(), caller.clone(), ask.clone(), key.clone());
    s.native_searches
        .join_or_start(&key, &starter, pressed, view, move |run| {
            async move {
                let _ends = Ends {
                    s: st.clone(),
                    key: at,
                    run: run.clone(),
                };
                match one(&st, &caller, &ask, episode, wait).await {
                    Ok(search) => run.update(|v| v.searches.push(search)),
                    Err(e) => {
                        let why = words_of(e);
                        run.update(|v| v.error = Some(why));
                    }
                }
                run.end(false);
            }
            .boxed()
        })
}

/// The run of a season's wanted episodes, joined while it runs, else begun. `pressed`: begun by a
/// press, not by a request's run; None when its caller has [`PER_CALLER`] runs going on.
fn begin_season(
    s: &AppState,
    caller: &Caller,
    ask: &Ask,
    season: i32,
    pressed: bool,
) -> Option<Begun> {
    let key = ask.key(&format!("season-{season}"));
    let view = ask.view(Some(season));
    let starter = ask.starter.clone();
    let (st, caller, ask, at) = (s.clone(), caller.clone(), ask.clone(), key.clone());
    s.native_searches
        .join_or_start(&key, &starter, pressed, view, move |run| {
            async move {
                let _ends = Ends {
                    s: st.clone(),
                    key: at,
                    run: run.clone(),
                };
                season_run(&st, &caller, &ask, season, &run).await;
                run.end(false);
            }
            .boxed()
        })
}

/// A season's wanted episodes, one after another, each under its own key: the same caller's
/// press of one of them meanwhile joins it. Each result goes into the season's run once decided;
/// an episode whose search failed is reported with why, and the next one is searched. Their
/// grabs go on without a wait: each result names its act.
async fn season_run(s: &AppState, caller: &Caller, ask: &Ask, season: i32, run: &Run) {
    let episodes = match wanted(s, ask, season).await {
        Ok(episodes) => episodes,
        Err(e) => {
            let why = words_of(e);
            run.update(|v| v.error = Some(why));
            return;
        }
    };
    run.update(|v| v.episodes = Some(episodes.clone()));
    for number in episodes {
        let episode = Some((season, number));
        let mut failed = AutoSearch::of(episode);
        // A season's episodes are never refused: only presses count against their caller.
        let Some(begun) = begin_one(s, caller, ask, episode, Duration::ZERO, false) else {
            failed.error = Some(SEARCH_BUSY.to_string());
            run.update(|v| v.searches.push(failed));
            continue;
        };
        begun.ending.await;
        let ended = begun.run.view();
        let result = ended.searches.into_iter().next().unwrap_or_else(|| {
            failed.error = Some(ended.error.unwrap_or_else(|| STOPPED.to_string()));
            failed
        });
        run.update(|v| v.searches.push(result));
    }
}

/// Whether one episode has aired ([`aired`]), by its season's record: one the record does not
/// list has no date, so it has not.
async fn has_aired(s: &AppState, ask: &Ask, (season, number): (i32, i32)) -> AppResult<bool> {
    let record = s.metadata.records(&s.pool).season(ask.tmdb, season).await?;
    let now = Utc::now();
    Ok(record
        .episodes
        .iter()
        .any(|e| e.number == number && aired(e.air_date.as_deref(), now)))
}

/// A season's wanted episodes, in order: numbered, aired ([`aired`]), and nothing of them held
/// by the library. An episode with a file in the library's media server section is held, and so
/// is one of a show the section holds with no file of it read: its current file unknown, its
/// search could only hold. A grab that holds an episode ([`held`]) is read when its turn comes.
async fn wanted(s: &AppState, ask: &Ask, season: i32) -> AppResult<Vec<i32>> {
    let record = s.metadata.records(&s.pool).season(ask.tmdb, season).await?;
    let (_, title_id) = target(s, ask.kind, ask.tmdb, None, None).await?;
    let (editions, _) = crate::policy::load_editions(&s.config.editions_path)
        .map_err(|_| AppError::Internal("The edition list could not be read.".into()))?;
    let now = Utc::now();
    let mut episodes = Vec::new();
    for e in record
        .episodes
        .iter()
        .filter(|e| e.number > 0 && aired(e.air_date.as_deref(), now))
    {
        let holds = holding(
            &s.pool,
            &ask.library,
            title_id,
            Some((season, e.number)),
            &editions.list,
            &[],
        )
        .await?;
        if matches!(holds, Holding::Nothing) {
            episodes.push(e.number);
        }
    }
    Ok(episodes)
}

/// A download's status in its client, in the interface's words.
fn status_word(status: DownloadStatus) -> &'static str {
    match status {
        DownloadStatus::Queued => "Queued",
        DownloadStatus::Downloading => "Downloading",
        DownloadStatus::Stalled => "Stalled",
        DownloadStatus::Paused => "Paused",
        DownloadStatus::Checking => "Checking",
        DownloadStatus::Unpacking => "Unpacking",
        DownloadStatus::Seeding => "Seeding",
        DownloadStatus::Completed => "Completed",
        DownloadStatus::Failed => "Failed",
    }
}

/// What holds a title's scope (its grab's open key), so that nothing is searched or sent for
/// it: a grab of it open; else a grab of it confirmed whose download its client still lists, in
/// whatever status, or whose client cannot be read. A grab no read named, done by hand, holds
/// nothing, nor one whose client is no longer configured. Each hold names the act and its
/// release.
async fn held(s: &AppState, open_key: &str) -> AppResult<Option<NotSent>> {
    let open = {
        let mut conn = s.pool.acquire().await?;
        outbox::store::open_by_key(&mut conn, open_key).await?
    };
    if let Some(act) = open {
        return NotSent::naming(s, GRAB_OPEN.to_string(), Some(act.id))
            .await
            .map(Some);
    }
    // Each client read once: its downloads, or none when it cannot be read.
    let mut lists: HashMap<String, Option<Vec<crate::engines::ClientDownload>>> = HashMap::new();
    for (act, client_id, download, release) in
        grabs::store::named_of_scope(&s.pool, open_key).await?
    {
        let Some(client) = s.engines.download_client(&client_id) else {
            continue;
        };
        if let Entry::Vacant(slot) = lists.entry(client_id.clone()) {
            let read = client.downloads().await.ok();
            if read.is_none() {
                tracing::warn!(target: "singularr::native_auto", client = %client_id,
                    "a download client could not be read: the scope of its grab stays held");
            }
            slot.insert(read);
        }
        let name = client_name(s, &client_id);
        let (reason, stage) = match lists.get(&client_id).and_then(Option::as_ref) {
            None => (format!("Couldn't read {name}"), None),
            Some(downloads) => match downloads
                .iter()
                .find(|d| d.download_id.eq_ignore_ascii_case(&download))
            {
                Some(d) => (
                    format!("{} in {name}", status_word(d.status)),
                    Some(stage_of(d).to_string()),
                ),
                None => continue,
            },
        };
        return Ok(Some(NotSent {
            reason,
            act: Some(act),
            release: Some(release),
            stage,
        }));
    }
    Ok(None)
}

/// One movie or episode: held, or searched, decided, its choice sent and journaled.
async fn one(
    s: &AppState,
    caller: &Caller,
    ask: &Ask,
    episode: Option<(i32, i32)>,
    wait: Duration,
) -> AppResult<AutoSearch> {
    let mut out = AutoSearch::of(episode);
    // An episode not aired yet, by the rule a season's follow: nothing is searched.
    if let Some(at) = episode
        && !has_aired(s, ask, at).await?
    {
        out.held = Some(NotSent {
            reason: NOT_AIRED.to_string(),
            ..NotSent::default()
        });
        return Ok(out);
    }
    // A grab of it open, or its download in its client: nothing is searched.
    if let Some(why) = held(s, &ask.open_key(episode)).await? {
        out.held = Some(why);
        return Ok(out);
    }
    let library = &ask.library;
    let searched = library.revision;
    let policy = s.policy.current();
    let Some(lane) = library
        .definition
        .choices
        .profile
        .as_deref()
        .and_then(|id| policy.policy.lane(id))
    else {
        // The profile left the policy since the press: the decision holds on it.
        let (wanted, title_id) =
            target(s, ask.kind, ask.tmdb, episode, ask.edition.clone()).await?;
        let decision = AutoDecision::of(&native::decide(
            &Results::default(),
            None,
            &Holding::Nothing,
            searched,
            searched,
        ));
        record(s, caller, ask, &wanted.title, title_id, &out, &decision).await?;
        out.decision = Some(decision);
        return Ok(out);
    };
    // Native searches run a few at a time, interactive and automatic together: this one waits.
    let permit = s
        .native_searches
        .slots
        .acquire()
        .await
        .map_err(|_| AppError::Internal("Native searches are closed.".to_string()))?;
    let Found {
        wanted,
        title_id,
        held: _,
        editions,
        mut results,
    } = discover(
        s,
        library,
        lane,
        &policy,
        ask.kind,
        ask.tmdb,
        episode,
        ask.edition.clone(),
        &ask.source,
        Asked::Automatic,
    )
    .await?;
    // What holds now: the library at its revision now (archived or edited, it has another), its
    // quality profile in the policy in force, the files it holds.
    let now = {
        let mut conn = s.pool.acquire().await?;
        defined::read(&mut conn, &library.id).await?
    };
    let policy_now = s.policy.current();
    let lane_now = now
        .as_ref()
        .and_then(|l| l.definition.choices.profile.as_deref())
        .and_then(|id| policy_now.policy.lane(id));
    // A library that is gone has no revision: -1, never one a search was made under.
    let revision_now = now.as_ref().map_or(-1, |l| l.revision);
    let replacement = ask
        .cut
        .as_deref()
        .filter(|_| ask.retry.is_some() && ask.request.is_some() && ask.kind == TitleKind::Movie);
    let held_now = search_holding(
        &s.pool,
        library,
        title_id,
        episode,
        &editions,
        &wanted.tags,
        replacement,
    )
    .await?;
    // The search remembered, as the interactive list remembers it, and where each protocol goes.
    let options = native_grab::options(
        s,
        caller,
        native_grab::Searched {
            kind: ask.k(),
            tmdb: ask.tmdb,
            library: &library.id,
            revision: searched,
            category: library.definition.download_category.as_deref(),
            episode,
            cut: ask.cut.as_deref(),
        },
        &mut results,
    )
    .await?;
    if let Some(only) = ask
        .retry
        .as_ref()
        .and_then(|retry| retry.only_client.as_deref())
    {
        // The saved links above establish each protocol. Rank only offers
        // routed to this client, without changing the interactive verdict.
        results.offers.retain(|offer| {
            offer
                .protocol
                .as_deref()
                .and_then(|protocol| options.of(protocol))
                .and_then(|route| route.client.as_deref())
                == Some(only)
        });
    }
    let decision = native::decide(
        &results,
        lane_now.map(|lane| Profile {
            lane,
            policy: &policy_now.hash,
        }),
        &held_now,
        searched,
        revision_now,
    );
    drop(permit);
    let named = decision.offer.and_then(|i| results.offers.get(i));
    // The offers for it: one of another title, episode or cut has no score.
    out.candidates = results
        .offers
        .iter()
        .filter(|f| f.candidate.score.is_some())
        .count();
    out.release = named.map(AutoRelease::of);
    if decision.action == "take"
        && let (Some(offer), Some(lane)) = (named, lane_now)
    {
        let sent = send(
            s,
            caller,
            ask,
            episode,
            offer,
            &options,
            (lane, policy_now.hash.as_str()),
            wait,
        )
        .await?;
        match sent {
            Ok(grab) => out.grab = Some(grab),
            Err(not) => out.not_sent = Some(not),
        }
    }
    let decision = AutoDecision::of(&decision);
    record(s, caller, ask, &wanted.title, title_id, &out, &decision).await?;
    out.decision = Some(decision);
    Ok(out)
}

/// A grab's refusal in a status's few words: its title, unless the title only says what to do.
/// `client`: the name of the client the release would go to.
fn refusal(p: &Problem, client: Option<&str>) -> String {
    match (p.code.as_str(), p.title.as_str()) {
        ("singularr.not_found", _) => NO_LINK.to_string(),
        ("singularr.not_allowed", _) => client.map_or_else(
            || p.title.clone(),
            |name| format!("Needs write access to {name}"),
        ),
        ("singularr.not_offered", _) => client.map_or_else(
            || p.title.clone(),
            |name| format!("Not supported by {name}"),
        ),
        ("singularr.forbidden", "Not permitted") => "Not in this key's grants".to_string(),
        (_, "Search again") => "Verdict out of date".to_string(),
        (_, title) => title.to_string(),
    }
}

/// The release the decision took, through the grab: its act, or why it was not sent.
#[allow(clippy::too_many_arguments)]
async fn send(
    s: &AppState,
    caller: &Caller,
    ask: &Ask,
    episode: Option<(i32, i32)>,
    offer: &native::Found,
    options: &GrabOptions,
    (lane, policy): (&singularr_core::policy::Lane, &str),
    wait: Duration,
) -> AppResult<Result<AutoGrab, NotSent>> {
    let not = |reason: &str| -> AppResult<Result<AutoGrab, NotSent>> {
        Ok(Err(NotSent {
            reason: reason.to_string(),
            ..NotSent::default()
        }))
    };
    // Where it goes, in the search answer's words.
    let Some(protocol) = offer.protocol.as_deref() else {
        return not(NO_LINK);
    };
    let route = options.of(protocol);
    if let Some(why) = route.and_then(|r| r.unavailable.as_deref()) {
        return not(why);
    }
    // What holds the scope now: a grab of it confirmed while the search ran, its download listed.
    if let Some(why) = held(s, &ask.open_key(episode)).await? {
        return Ok(Err(why));
    }
    let offered = Offered {
        kind: ask.kind,
        k: ask.k(),
        tmdb: ask.tmdb,
        episode,
        edition: ask.edition.clone(),
        library: &ask.library,
        lane,
        policy,
        source: offer.connector.clone(),
        indexer: offer.indexer,
        release: offer.release.clone(),
        again: false,
        confirmed: false,
        intent: ask.request,
        retry: ask.retry.as_ref(),
    };
    let client = route.and_then(|r| r.client_name.as_deref());
    let (reason, act) = match native_grab::take(s, caller, &HeaderMap::new(), offered, wait).await?
    {
        Taken::Act { act, earlier: true } => (SENT_RECENTLY.to_string(), Some(act.id)),
        Taken::Act { act, .. } => return Ok(Ok(AutoGrab::of(s, &act))),
        Taken::Refused(p) => (refusal(&p, client), p.act),
    };
    Ok(Err(NotSent::naming(s, reason, act).await?))
}

/// `search_decided`: who started the search, what was searched, the offers judged, the choice or
/// the hold, the act.
async fn record(
    s: &AppState,
    caller: &Caller,
    ask: &Ask,
    title: &str,
    title_id: Option<i64>,
    out: &AutoSearch,
    decision: &AutoDecision,
) -> AppResult<()> {
    let body = json!({
        "title_id": title_id,
        "title": title,
        "kind": ask.k(),
        "tmdb_id": ask.tmdb,
        "season": out.season,
        "episodes": out.episode.map(|e| vec![e]).unwrap_or_default(),
        "edition": ask.edition,
        "library": ask.library.id,
        "library_name": ask.library.definition.choices.display_name,
        "source": ask.source,
        "candidates": out.candidates,
        "action": decision.action,
        "reason": {
            "code": decision.reason.code,
            "label": decision.reason.label,
            "detail": decision.reason.detail,
        },
        "release": out.release.as_ref().map(|r| &r.name),
        "indexer": out.release.as_ref().map(|r| &r.source),
        "act": out.grab.as_ref().map(|g| g.act),
        "client": out.grab.as_ref().map(|g| &g.client),
        "not_sent": out.not_sent.as_ref().map(|n| &n.reason),
        "request": ask.request,
        "failure": ask.retry.as_ref().map(|retry| retry.failure),
    });
    let actor = caller.actor();
    let e = match title_id {
        Some(id) => event("search_decided", "title", id, &actor, body),
        None => event(
            "search_decided",
            "title",
            format!("{}-{}", ask.k(), ask.tmdb),
            &actor,
            body,
        ),
    };
    let mut tx = s.journal.begin(&s.pool).await?;
    tx.append_one(e).await?;
    tx.commit().await?;
    Ok(())
}

/// A problem of the route's own: `singularr.conflict` with its title and why.
fn conflict(title: &str, why: &str) -> Problem {
    titled(StatusCode::CONFLICT, "singularr.conflict", title, why)
}

/// A press refused while its caller's presses have [`PER_CALLER`] runs going on: 429.
fn busy() -> Response {
    let mut res = titled(
        StatusCode::TOO_MANY_REQUESTS,
        "singularr.busy",
        SEARCH_BUSY,
        "10 automatic searches started by this caller are running. Try again once one ends.",
    )
    .into_response();
    res.headers_mut()
        .insert(header::RETRY_AFTER, HeaderValue::from_static("30"));
    res
}

/// What a grab needs before anything is searched: a download client that adds releases, the
/// caller's grant of its `grab`, and write access to one so granted. The problem when none has
/// all three.
fn sendable(s: &AppState, caller: &Caller) -> Option<Problem> {
    let mut clients: Vec<String> = Vec::new();
    for protocol in ["torrent", "usenet"] {
        if let Ok(client) = grabs::client_for(&s.engines, protocol) {
            let id = client.id().to_string();
            if !clients.contains(&id) {
                clients.push(id);
            }
        }
    }
    let Some(first) = clients.first() else {
        return Some(conflict(
            "No download client",
            "No download client adds releases.",
        ));
    };
    let granted: Vec<&String> = clients
        .iter()
        .filter(|id| caller.allows(Need::act(Area::Acquire, id, GRAB)))
        .collect();
    let Some(one) = granted.first() else {
        return caller
            .may(Need::act(Area::Acquire, first, GRAB))
            .err()
            .map(|e| e.problem());
    };
    if granted.iter().any(|id| s.engines.access.allows(id, GRAB)) {
        return None;
    }
    let name = client_name(s, one);
    Some(titled(
        StatusCode::FORBIDDEN,
        "singularr.not_allowed",
        "Not allowed",
        read_only_words(s.engines.access.of(one).label(GRAB), &name),
    ))
}

/// What a Native request's search came to (#66), in the request's words.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum RequestSearch {
    /// A grab was sent, or its scope is held by a grab or its download: the grab says the rest.
    Sent,
    /// The decision took nothing, with its reason's label.
    NotTaken(String),
    /// Nothing could be searched or sent, with why.
    Failed(String),
}

/// The automatic search a Native request asked for (#66): its movie, its one episode, or the
/// wanted episodes of each of its seasons, in the request's library, from the collected releases,
/// as `caller`, through the same decision, checks and grab as a press; every search and grab
/// carries the request. One run for the whole request ([`begin_request`]), its parts one after
/// another and waits for it to end. On `None` the request asks again later because the
/// caller is at [`PER_CALLER`] or the previous movie edition could not be read.
pub(super) async fn for_request(
    s: &AppState,
    caller: &Caller,
    library: DefinedLibrary,
    tmdb: i64,
    request: i64,
    seasons: &[i32],
    episode: Option<i32>,
) -> Option<RequestSearch> {
    let failed = |why: &str| Some(RequestSearch::Failed(why.to_string()));
    if !s.config.sync.enabled {
        return failed("Integration sync is off");
    }
    if library.archived || library.definition.choices.mode != Mode::Native {
        return failed("The library is no longer Native");
    }
    let kind = if library.definition.kind == "show" {
        TitleKind::Show
    } else {
        TitleKind::Movie
    };
    let policy = s.policy.current();
    let Some(lane) = library
        .definition
        .choices
        .profile
        .as_deref()
        .and_then(|id| policy.policy.lane(id))
    else {
        return failed("Quality profile unavailable");
    };
    if let Some(problem) = sendable(s, caller) {
        return Some(RequestSearch::Failed(
            problem.detail.unwrap_or(problem.title),
        ));
    }
    let edition = if kind == TitleKind::Movie {
        // Retry a failed read later. Never broaden it to a search for any edition.
        crate::requests::native::movie_edition(&s.pool, request, &library.id, tmdb)
            .await
            .ok()?
    } else {
        None
    };
    let cut = if let Some(label) = edition.as_deref() {
        let Ok((editions, _)) = crate::policy::load_editions(&s.config.editions_path) else {
            return failed("The edition list could not be read");
        };
        let Some(key) = grabs::cut_of(&editions.list, Some(label)) else {
            return failed("The requested movie edition could not be identified");
        };
        Some(key)
    } else {
        None
    };
    let ask = Ask {
        kind,
        tmdb,
        edition,
        cut,
        source: "collected".to_string(),
        profile: lane.label.clone(),
        library,
        starter: starter(caller),
        request: Some(request),
        retry: None,
    };
    let begun = begin_request(s, caller, &ask, request, seasons, episode)?;
    begun.ending.await;
    let ended = begun.run.view();
    if let Some(why) = ended.error {
        return Some(RequestSearch::Failed(why));
    }
    Some(request_outcome(&ended.searches))
}

/// What the search again of a failed download's scope came to (`acquire::failed`).
pub(super) enum FailureSearch {
    /// The search was recorded in the same transaction as the grab.
    Queued,
    /// The scope was searched and decided: the search's result says what it took.
    Searched,
    /// A temporary problem before the search started.
    Interrupted(String),
    /// A final refusal or an error after the search started.
    Skipped(String),
}

/// The automatic search one failed download starts of its scope (`acquire::failed`): the movie
/// and its cut, or the one episode, in the grab's library, from the collected releases, as
/// `caller`, through the same decision, checks and grab as a press; its grab serves the request
/// the failed one served. Only while the scope is wanted: the sync on, the library Native with
/// its quality profile, a client to send to, a movie or an aired episode the library holds
/// nothing of, and no other grab holding it ([`held`]). Waits for the run to end.
#[allow(clippy::too_many_arguments)]
pub(super) async fn for_failure(
    s: &AppState,
    caller: &Caller,
    library: DefinedLibrary,
    tmdb: i64,
    edition: Option<String>,
    episode: Option<(i32, i32)>,
    retry: Retry,
) -> AppResult<FailureSearch> {
    let skipped = |why: &str| Ok(FailureSearch::Skipped(why.to_string()));
    if !s.config.sync.enabled {
        return Ok(FailureSearch::Interrupted(
            "Integration sync is off".to_string(),
        ));
    }
    if library.archived || library.definition.choices.mode != Mode::Native {
        return skipped("The library is no longer Native");
    }
    let kind = if library.definition.kind == "show" {
        TitleKind::Show
    } else {
        TitleKind::Movie
    };
    if (kind == TitleKind::Show) != episode.is_some() {
        return skipped("Not a movie or one episode");
    }
    let policy = s.policy.current();
    let Some(lane) = library
        .definition
        .choices
        .profile
        .as_deref()
        .and_then(|id| policy.policy.lane(id))
    else {
        return skipped("Quality profile unavailable");
    };
    if let Some(only) = retry.only_client.as_deref() {
        if let Some(actor) = retry.key_actor.as_deref()
            && outbox::Outbox::key_hold(&s.pool, actor, Need::act(Area::Acquire, only, GRAB))
                .await?
                .is_some()
        {
            return skipped("The key can no longer send to the original download client");
        }
        if !["torrent", "usenet"].iter().any(|protocol| {
            grabs::client_for(&s.engines, protocol).is_ok_and(|client| client.id() == only)
        }) {
            return Ok(FailureSearch::Interrupted(
                "Original download client unavailable".to_string(),
            ));
        }
        if !s.engines.access.allows(only, GRAB) {
            return skipped("The original download client does not allow grabs");
        }
    }
    if let Some(problem) = sendable(s, caller) {
        let why = problem.detail.unwrap_or(problem.title);
        // An absent client may come back. A denial is final.
        return Ok(if problem.status == StatusCode::CONFLICT.as_u16() {
            FailureSearch::Interrupted(why)
        } else {
            FailureSearch::Skipped(why)
        });
    }
    let (editions, _) = crate::policy::load_editions(&s.config.editions_path)
        .map_err(|_| AppError::Internal("The edition list could not be read.".into()))?;
    if let Some(original) = retry.delayed_client.as_deref() {
        let unconfirmed = || {
            Ok(FailureSearch::Interrupted(
                "Could not confirm the original download still failed".to_string(),
            ))
        };
        let Some(client) = s.engines.download_client(original) else {
            return unconfirmed();
        };
        let Ok(listing) = client.listing().await else {
            return unconfirmed();
        };
        match failed::check_delayed(&s.pool, original, retry.failure, &listing.downloads).await? {
            RetryCheck::Failed => {}
            RetryCheck::Stop(why) => return skipped(&why),
            RetryCheck::Unconfirmed => return unconfirmed(),
        }
    }
    // A failed upgrade is not tried again. A different movie cut cannot
    // satisfy a request for a specific edition. Only a clear reading of
    // every held cut allows that replacement to proceed.
    let (wanted, title_id) = target(s, kind, tmdb, episode, edition.clone()).await?;
    let cut = grabs::cut_of(&editions.list, edition.as_deref());
    let replacement = cut
        .as_deref()
        .filter(|_| retry.request.is_some() && kind == TitleKind::Movie);
    let holds = search_holding(
        &s.pool,
        &library,
        title_id,
        episode,
        &editions.list,
        &wanted.tags,
        replacement,
    )
    .await?;
    match holds {
        Holding::Nothing => {}
        Holding::Files(_) if replacement.is_some() => {}
        _ => return skipped("In the library"),
    }
    let ask = Ask {
        kind,
        tmdb,
        cut,
        edition,
        source: "collected".to_string(),
        profile: lane.label.clone(),
        library,
        starter: starter(caller),
        request: retry.request,
        retry: Some(retry),
    };
    // Worker runs join the queue independently of the per-caller limit on presses.
    let Some(begun) = begin_one(s, caller, &ask, episode, Duration::ZERO, false) else {
        return skipped(SEARCH_BUSY);
    };
    // Once begun, the run may have sent a grab. Never reschedule it.
    begun.ending.await;
    let ended = begun.run.view();
    if let Some(why) = ended.error {
        return Ok(FailureSearch::Skipped(why));
    }
    let Some(search) = ended.searches.into_iter().next() else {
        return skipped(STOPPED);
    };
    if let Some(why) = search.error {
        return Ok(FailureSearch::Skipped(why));
    }
    if let Some(held) = search.held {
        return Ok(FailureSearch::Skipped(held.reason));
    }
    if search.grab.is_some() {
        return Ok(FailureSearch::Queued);
    }
    Ok(FailureSearch::Searched)
}

/// The run of a Native request's whole search, joined while it runs, else begun: its movie, its
/// one episode in each of its seasons, or each of its seasons' wanted episodes, one part after
/// another, each a run of its own that this run begins (not a press). The request counts once
/// against its caller's runs, whatever its seasons; None when its caller has [`PER_CALLER`] runs
/// going on.
fn begin_request(
    s: &AppState,
    caller: &Caller,
    ask: &Ask,
    request: i64,
    seasons: &[i32],
    episode: Option<i32>,
) -> Option<Begun> {
    let key = ask.key(&format!("request-{request}"));
    let view = ask.view(None);
    let starter = ask.starter.clone();
    let seasons = seasons.to_vec();
    let (st, caller, ask, at) = (s.clone(), caller.clone(), ask.clone(), key.clone());
    s.native_searches
        .join_or_start(&key, &starter, true, view, move |run| {
            async move {
                let _ends = Ends {
                    s: st.clone(),
                    key: at,
                    run: run.clone(),
                };
                request_run(&st, &caller, &ask, &seasons, episode, &run).await;
                run.end(false);
            }
            .boxed()
        })
}

/// A request's parts searched one after another, each part's results going into the request's
/// run once it ends. A part that stopped (its season's episodes could not be read) is reported
/// with why once every part was searched.
async fn request_run(
    s: &AppState,
    caller: &Caller,
    ask: &Ask,
    seasons: &[i32],
    episode: Option<i32>,
    run: &Run,
) {
    let parts: Vec<(Option<i32>, Option<i32>)> = match (ask.kind, episode) {
        (TitleKind::Movie, _) => vec![(None, None)],
        (TitleKind::Show, Some(number)) => {
            seasons.iter().map(|s| (Some(*s), Some(number))).collect()
        }
        (TitleKind::Show, None) => seasons.iter().map(|s| (Some(*s), None)).collect(),
    };
    let mut stopped = None;
    for part in parts {
        let begun = match part {
            (Some(season), None) => begin_season(s, caller, ask, season, false),
            (season, number) => {
                let episode = season.zip(number);
                begin_one(s, caller, ask, episode, SEND_WAIT, false)
            }
        };
        // A request's parts are never refused: only presses count against their caller.
        let Some(begun) = begun else {
            stopped.get_or_insert_with(|| SEARCH_BUSY.to_string());
            continue;
        };
        begun.ending.await;
        let ended = begun.run.view();
        if let Some(why) = ended.error {
            stopped.get_or_insert(why);
        }
        run.update(|v| v.searches.extend(ended.searches));
    }
    if let Some(why) = stopped {
        run.update(|v| v.error = Some(why));
    }
}

/// A request's searches in the request's words: an error or a release not sent fails it; a
/// decision that took nothing leaves its reason; a grab or a hold by a grab is on its way.
fn request_outcome(searches: &[AutoSearch]) -> RequestSearch {
    if let Some(why) = searches.iter().find_map(|r| r.error.clone()) {
        return RequestSearch::Failed(why);
    }
    if let Some(not) = searches.iter().find_map(|r| r.not_sent.as_ref()) {
        return RequestSearch::Failed(not.reason.clone());
    }
    if searches
        .iter()
        .any(|r| r.grab.is_some() || r.held.as_ref().is_some_and(|h| h.act.is_some()))
    {
        return RequestSearch::Sent;
    }
    match searches.iter().find_map(|r| {
        r.decision
            .as_ref()
            .filter(|d| d.action != "take")
            .map(|d| d.reason.label.clone())
            .or_else(|| r.held.as_ref().map(|h| h.reason.clone()))
    }) {
        Some(why) => RequestSearch::NotTaken(why),
        None if searches.is_empty() => RequestSearch::NotTaken("Nothing wanted".to_string()),
        None => RequestSearch::Sent,
    }
}

/// Search a Native movie, one episode, or a season's wanted episodes, and send what the decision
/// takes. Answered at once with the run, which goes on: `GET
/// /api/v1/titles/{id}/native-search/{run}` reads it as it goes. The search is the interactive
/// list's (`source` as there, `collected` by default; Prowlarr's indexers set for automatic
/// search); an episode not aired yet, and a scope a grab holds (open, or its download in its
/// client), are not searched; the decision is made with the library, its quality profile and its
/// files as they are once the search ends; the release taken goes through the grab's checks and
/// its act. A movie or an episode waits for the client's answer as a grab does (30 s at most); the
/// episodes of a season do not wait. One run per caller, source and scope at a time: the same
/// caller's second press joins it. A caller's presses have 10 runs going on at most.
#[utoipa::path(post, path = "/api/v1/titles/{id}/native-search", tag = "acquire",
    params(("id" = String, Path, description = "`movie-603` or `show-1396`")),
    request_body = NativeAutoRequest,
    responses((status = 202, description = "The run, begun or joined (`joined`); `Location` names it", body = NativeAutoRun),
        (status = 400, body = ProblemDoc),
        (status = 401, body = ProblemDoc),
        (status = 403, description = "`singularr.forbidden`: a key not granted the `grab` of any download client; `singularr.not_allowed`: the `grab` of every download client so granted is read-only", body = ProblemDoc),
        (status = 404, description = "The library does not exist", body = ProblemDoc),
        (status = 409, description = "`singularr.conflict`: the sync is off, the library changed, its quality profile is unavailable, or no download client adds releases", body = ProblemDoc),
        (status = 429, description = "`singularr.busy`: the caller's presses have 10 runs going on; `Retry-After` says when to press again", body = ProblemDoc),
        (status = 502, body = ProblemDoc)))]
pub(super) async fn native_search(
    State(s): State<AppState>,
    Extension(caller): Extension<Caller>,
    ApiPath(id): ApiPath<String>,
    ApiJson(body): ApiJson<NativeAutoRequest>,
) -> AppResult<Response> {
    if let Some(problem) = not_asked(&s) {
        return Ok(problem);
    }
    let (k, num) = id
        .split_once('-')
        .ok_or_else(|| AppError::bad_request("Choose a movie or show by its TMDB ID."))?;
    let tmdb = num
        .parse::<i64>()
        .ok()
        .filter(|n| *n > 0)
        .ok_or_else(|| AppError::bad_request("Invalid TMDB ID."))?;
    // A show's episodes carry no edition.
    let uncut = body.edition.is_none();
    let (kind, episode, season) = match (k, body.season, body.episode) {
        ("movie", None, None) => (TitleKind::Movie, None, None),
        ("show", Some(season), Some(ep)) if season >= 0 && ep > 0 && uncut => {
            (TitleKind::Show, Some((season, ep)), None)
        }
        ("show", Some(season), None) if season >= 0 && uncut => {
            (TitleKind::Show, None, Some(season))
        }
        _ => {
            return Err(AppError::bad_request(
                "Choose a movie, one episode or one season of a show.",
            ));
        }
    };
    let edition = body
        .edition
        .as_deref()
        .map(str::trim)
        .filter(|e| !e.is_empty())
        .map(str::to_owned);
    if edition
        .as_ref()
        .is_some_and(|e| e.len() > 160 || e.chars().any(char::is_control))
    {
        return Err(AppError::bad_request("Invalid movie edition."));
    }
    let source = body.source.as_deref().unwrap_or("collected");
    if !matches!(source, "collected" | "direct" | "prowlarr") {
        return Err(AppError::bad_request(
            "Choose collected, direct or prowlarr as the indexer source.",
        ));
    }
    let library = {
        let mut conn = s.pool.acquire().await?;
        defined::read(&mut conn, &body.library).await?
    }
    .ok_or_else(|| AppError::not_found("This library does not exist."))?;
    if library.archived || library.revision != body.revision {
        return Ok(conflict_of(
            "Library changed",
            "Reopen the title to use the current library revision.",
        ));
    }
    let choices = &library.definition.choices;
    if library.definition.kind != k || choices.mode != Mode::Native {
        return Err(AppError::bad_request(
            "Choose a Native library for this media type.",
        ));
    }
    let policy = s.policy.current();
    let Some(lane) = choices
        .profile
        .as_deref()
        .and_then(|id| policy.policy.lane(id))
    else {
        return Ok(conflict_of(
            "Quality profile unavailable",
            "Select an available quality profile in the library settings.",
        ));
    };
    // What a grab needs, before anything is searched.
    if let Some(problem) = sendable(&s, &caller) {
        return Ok(problem.into_response());
    }
    // A movie's scope is its cut, however its edition is written.
    let (editions, _) = crate::policy::load_editions(&s.config.editions_path)
        .map_err(|_| AppError::Internal("The edition list could not be read.".into()))?;
    let ask = Ask {
        kind,
        tmdb,
        cut: grabs::cut_of(&editions.list, edition.as_deref()),
        edition,
        source: source.to_string(),
        profile: lane.label.clone(),
        library,
        starter: starter(&caller),
        request: None,
        retry: None,
    };
    let begun = match season {
        Some(season) => begin_season(&s, &caller, &ask, season, true),
        None => begin_one(&s, &caller, &ask, episode, SEND_WAIT, true),
    };
    let Some(Begun { run, joined, .. }) = begun else {
        return Ok(busy());
    };
    let mut view = run.view();
    view.joined = joined;
    let location = format!("/api/v1/titles/{}/native-search/{}", view.title, view.run);
    Ok((
        StatusCode::ACCEPTED,
        [
            (header::CACHE_CONTROL, "private, no-store".to_string()),
            (header::LOCATION, location),
        ],
        Json(view),
    )
        .into_response())
}

/// A run of the automatic search as it is now: each search's result as soon as it is decided,
/// held or failed, and its state. Only the caller who pressed reads it, under its title, while it
/// runs and 10 min after it ends; after a restart it is gone, and the journal holds every
/// decision.
#[utoipa::path(get, path = "/api/v1/titles/{id}/native-search/{run}", tag = "acquire",
    params(("id" = String, Path, description = "`movie-603` or `show-1396`"),
        ("run" = u64, Path, description = "The run, as the press answered it")),
    responses((status = 200, body = NativeAutoRun),
        (status = 400, body = ProblemDoc),
        (status = 401, body = ProblemDoc),
        (status = 403, body = ProblemDoc),
        (status = 404, description = "No such run of this caller and title: it ended over 10 min ago, or before a restart", body = ProblemDoc)))]
pub(super) async fn native_search_run(
    State(s): State<AppState>,
    Extension(caller): Extension<Caller>,
    ApiPath((id, run)): ApiPath<(String, u64)>,
) -> AppResult<Response> {
    let view = s
        .native_searches
        .read(run, &starter(&caller), &id)
        .ok_or_else(|| AppError::not_found("This search can no longer be followed."))?;
    Ok(([(header::CACHE_CONTROL, "private, no-store")], Json(view)).into_response())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn view(title: &str) -> NativeAutoRun {
        NativeAutoRun {
            run: 0,
            state: RUNNING.to_string(),
            title: title.to_string(),
            library: "films".to_string(),
            revision: 1,
            profile: "HD".to_string(),
            source: "collected".to_string(),
            season: None,
            edition: None,
            episodes: None,
            searches: Vec::new(),
            error: None,
            joined: false,
        }
    }

    /// A run is joined only under its key while it goes on, read only by the caller who pressed
    /// and under its title, ended `done` or `failed` (a task that stopped without an end), and
    /// kept a while after it ends.
    #[tokio::test]
    async fn a_run_is_its_starter_s_and_ends_once() {
        let running = Running::default();
        let gate = Arc::new(tokio::sync::Notify::new());
        let held = gate.clone();
        let first = running.join_or_start("k", "user:o", true, view("movie-603"), move |run| {
            async move {
                held.notified().await;
                run.update(|v| v.searches.push(AutoSearch::default()));
                run.end(false);
            }
            .boxed()
        });
        let first = first.unwrap();
        let id = first.run.view().run;
        assert!(!first.joined);
        let again = running
            .join_or_start("k", "user:o", true, view("movie-603"), |_| async {}.boxed())
            .unwrap();
        assert!(again.joined);
        assert_eq!(again.run.view().run, id);
        assert_eq!(running.joined(), 1);
        assert_eq!(
            running.read(id, "user:o", "movie-603").map(|v| v.state),
            Some(RUNNING.to_string())
        );
        assert!(running.read(id, "key:1", "movie-603").is_none());
        assert!(running.read(id, "user:o", "movie-604").is_none());
        assert!(running.read(id + 1, "user:o", "movie-603").is_none());
        gate.notify_one();
        first.ending.await;
        let ended = running.read(id, "user:o", "movie-603").unwrap();
        assert_eq!((ended.state.as_str(), ended.searches.len()), (DONE, 1));
        // Its end does not take the key off by itself: the task's `Ends` does.
        running.done("k", id);
        let next = running.join_or_start("k", "user:o", true, view("movie-603"), |run| {
            async move {
                // A task that stops without its end.
                drop(run);
            }
            .boxed()
        });
        let next = next.unwrap();
        assert!(!next.joined && next.run.view().run != id);
        next.ending.await;
        next.run.end(true);
        let stopped = next.run.view();
        assert_eq!(
            (stopped.state.as_str(), stopped.error.as_deref()),
            (FAILED, Some(STOPPED))
        );
        // Ended more than KEPT ago, a run is forgotten.
        if let Some(long_ago) = Instant::now().checked_sub(KEPT + Duration::from_secs(1)) {
            first.run.lock().ended = Some(long_ago);
            assert!(running.read(id, "user:o", "movie-603").is_none());
        }
    }

    /// Run ids count on from the time the process started, in milliseconds: a page still
    /// following a run from before a restart reads none of this process's runs.
    #[tokio::test]
    async fn run_ids_count_on_from_the_process_start() {
        let since = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_millis();
        let running = Running::default();
        let begun = running
            .join_or_start("k", "user:o", true, view("movie-603"), |_| async {}.boxed())
            .unwrap();
        assert!(u128::from(begun.run.view().run) > since);
    }

    /// A caller's presses have at most [`PER_CALLER`] runs going on: one more is refused until one
    /// of them is off. A press that joins a run going on is not refused, nor another caller's
    /// press, nor a season's episode, which its run begins.
    #[tokio::test]
    async fn a_caller_s_presses_have_so_many_runs_going_on_at_most() {
        let running = Running::default();
        let start = |key: &str, starter: &str, pressed: bool| {
            running.join_or_start(key, starter, pressed, view("movie-603"), |_| {
                std::future::pending::<()>().boxed()
            })
        };
        let first = start("k0", "user:o", true).unwrap().run.view().run;
        for n in 1..PER_CALLER {
            assert!(start(&format!("k{n}"), "user:o", true).is_some());
        }
        assert!(start("one-more", "user:o", true).is_none());
        assert!(start("k0", "user:o", true).is_some_and(|b| b.joined));
        assert!(start("another-caller", "key:1", true).is_some());
        assert!(start("an-episode", "user:o", false).is_some());
        running.done("k0", first);
        assert!(start("one-more", "user:o", true).is_some_and(|b| !b.joined));
        assert!(start("and-another", "user:o", true).is_none());
    }

    /// Where Activity's queue lists a download its client lists: a torrent by how much of it is
    /// there, whatever its status; a usenet download by its client's status.
    #[test]
    fn a_held_download_is_where_activity_lists_it() {
        use crate::engines::Protocol::{self, Torrent, Usenet};
        let download = |protocol: Protocol, status: DownloadStatus, progress: f64| {
            crate::engines::ClientDownload {
                id: "d".into(),
                download_id: "D".into(),
                protocol,
                name: "Fixture.Film".into(),
                category: None,
                status,
                state: String::new(),
                progress,
                size_bytes: 1,
                downloaded_bytes: None,
                added_at: None,
                completed_at: None,
                save_path: None,
                content_path: None,
                speed: None,
                upload_speed: None,
                eta: None,
                tracker: None,
                seeds: None,
                peers: None,
                ratio: None,
                seeding_seconds: 0,
            }
        };
        let cases = [
            (Torrent, DownloadStatus::Failed, 0.25, "downloading"),
            (Torrent, DownloadStatus::Downloading, 0.5, "downloading"),
            (Torrent, DownloadStatus::Seeding, 1.0, "seeding"),
            (Usenet, DownloadStatus::Failed, 0.4, "failed"),
            (Usenet, DownloadStatus::Completed, 1.0, "completed"),
            (Usenet, DownloadStatus::Unpacking, 1.0, "downloading"),
        ];
        for (protocol, status, progress, stage) in cases {
            assert_eq!(
                stage_of(&download(protocol, status, progress)),
                stage,
                "{status:?}"
            );
        }
    }

    /// A grab's refusal reads as a status: never a sentence that says what to do.
    #[test]
    fn a_refusal_reads_as_a_few_words() {
        let p = |status: StatusCode, code: &str, title: &str| Problem::new(status, code, title);
        assert_eq!(
            refusal(
                &p(StatusCode::CONFLICT, "singularr.conflict", "Search again"),
                None
            ),
            "Verdict out of date"
        );
        assert_eq!(
            refusal(
                &p(StatusCode::NOT_FOUND, "singularr.not_found", "Not found"),
                None
            ),
            NO_LINK
        );
        assert_eq!(
            refusal(
                &p(
                    StatusCode::FORBIDDEN,
                    "singularr.not_allowed",
                    "Not allowed"
                ),
                Some("qBittorrent")
            ),
            "Needs write access to qBittorrent"
        );
        assert_eq!(
            refusal(
                &p(
                    StatusCode::FORBIDDEN,
                    "singularr.forbidden",
                    "Not permitted"
                ),
                None
            ),
            "Not in this key's grants"
        );
        assert_eq!(
            refusal(
                &p(StatusCode::CONFLICT, "singularr.busy", "Grab open"),
                None
            ),
            GRAB_OPEN
        );
    }
}
