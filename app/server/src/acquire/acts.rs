//! The managers' acts as acts of the outbox (platform design, sections 4.5 to 4.7): a grab, a
//! search, an import of a refused download as it is, a removal from the queue. The asks of
//! `service` make them. A worker of the `acts` queue sends each once. Reads confirm each by what
//! shows it took place:
//!
//! - A grab: the manager's queue lists the release for the title. Else its grab records hold it.
//!   The first read comes after 10 s, the last within 10 min. A grab is never sent again: one
//!   neither listed nor recorded at the last read fails. A grab asked for again on purpose
//!   carries `again` in its request: it is a request of its own.
//! - A search: the manager lists its command as queued, started or completed. A command that
//!   failed is the manager's no: it is never sent again. A command the manager no longer knows
//!   is absent. So is one orphaned or aborted: the search is sent again, three sends at most. A
//!   search without a clear answer is looked for among the commands queued since the send.
//! - An import: the title holds a file of the import's own, added since the send: one of its
//!   names or one of its episodes. Without that file, a command that completed or that the
//!   manager no longer knows is absent: the import fails at the last read. A command that failed
//!   is the manager's no. A command still queued or started waits. It is never sent again.
//!
//! A read that cannot tell (the manager does not answer, an import still runs) decides nothing:
//! an act its last read cannot see is unknown, its key held, until the owner settles it.
//! - A removal: the queue no longer lists the download. One still listed at the last read is
//!   sent again, three sends at most.
//!
//! Each act holds an open key until it is confirmed or failed: the release of a grab
//! ([`release_key`]), the scope of a search ([`scope_key`]), the download of an import or a
//! removal. A second ask of it then is that act: a grab from a second tab, a second Import
//! anyway. `release_grabbed` follows a grab's confirmation. `download_queue_removed` follows the
//! read that finds the download gone. `search_sent` and `download_import_forced` follow the
//! manager's answer, as before the outbox.

use crate::core::journal::{JournalTx, NewEvent, event};
use crate::core::outbound::OutboundError;
use crate::core::outbox::{
    ACCESS, Act, CONFIRMED, ConfirmBy, Confirmation, Deliver, Delivered, Held, Hold, NewAct,
    Outbox, Plan, Resend, SENT, UNAVAILABLE,
};
use crate::core::units;
use crate::engines::arr;
use crate::engines::service::EngineSet;
use crate::engines::{
    EngineError, FoundRelease, ImportFile, ImportMode, LibraryEngine, ManagerAct, ManagerActed,
};
use crate::processing::sends::{NO_CLEAR_ANSWER, NO_SYNC, SYNC_IS_OFF};
use async_trait::async_trait;
use serde_json::{Map, Value, json};
use std::sync::Arc;
use std::time::Duration;

pub const GRAB: &str = "grab";
pub const SEARCH: &str = "search";
pub const IMPORT: &str = "import";
pub const REMOVE: &str = "remove";
/// The actions this delivery sends.
pub const ACTIONS: [&str; 4] = [GRAB, SEARCH, IMPORT, REMOVE];
/// The kind of integration these acts are for.
pub const KIND: &str = "manager";

/// The class of an act the manager refused, in its own words.
pub use crate::core::outbox::REFUSED;
/// The class of an act the manager does not offer.
pub const NOT_OFFERED: &str = "not_offered";
/// The class of an act whose call reached nothing: the manager is down or paused.
pub const UNREACHABLE: &str = "unreachable";
/// The class of an act whose request names no call.
const BROKEN: &str = "error";

/// A grab: read after 10 s, then 15 s on, twice as long each time. Six reads take 8 min.
pub const GRAB_PLAN: Plan = Plan {
    confirm: ConfirmBy::Read {
        first: Duration::from_secs(10),
        every: Duration::from_secs(15),
        window: Duration::from_secs(600),
    },
    resend: Resend::Never,
    hold: Hold::UntilSettled,
};
/// A search: its command read after 10 s, then 20 s on, twice as long each time. Six reads take
/// 10.5 min. Sent again when absent.
pub const SEARCH_PLAN: Plan = Plan {
    confirm: ConfirmBy::Read {
        first: Duration::from_secs(10),
        every: Duration::from_secs(20),
        window: Duration::from_secs(900),
    },
    resend: Resend::WhenAbsent,
    hold: Hold::UntilSettled,
};
/// An import: the file read after 10 s, then a minute on, twice as long each time. Six reads take
/// 31 min: a large file takes a while to move. Never sent again.
pub const IMPORT_PLAN: Plan = Plan {
    confirm: ConfirmBy::Read {
        first: Duration::from_secs(10),
        every: Duration::from_secs(60),
        window: Duration::from_secs(3600),
    },
    resend: Resend::Never,
    hold: Hold::UntilSettled,
};
/// A removal: the queue read after 5 s, then 10 s on, twice as long each time. Six reads take
/// 5.3 min. Sent again when absent.
pub const REMOVE_PLAN: Plan = Plan {
    confirm: ConfirmBy::Read {
        first: Duration::from_secs(5),
        every: Duration::from_secs(10),
        window: Duration::from_secs(600),
    },
    resend: Resend::WhenAbsent,
    hold: Hold::UntilSettled,
};

/// How far a manager's clock may run behind the database's: a record or a file made this long
/// before the send answers for it.
const CLOCK_ALLOWANCE_SECS: i64 = 60;
/// The grab records a grab's read looks through: of the grabs alone.
const GRAB_RECORDS: u32 = 100;

/// The key of a grab of one release for one title: a grab's open key. A grab a job makes takes
/// it as its key for ever (section 4.6).
pub fn release_key(manager: &str, title_id: i64, guid: &str, indexer_id: i64) -> String {
    format!("grab:{manager}:{title_id}:{guid}:{indexer_id}")
}

/// What a search asks for, in words a key holds: `movies:500`, `episodes:16846,16847`,
/// `season:7:1`, `series:7`. The ids are in order.
fn scope_words(call: &ManagerAct) -> String {
    let ids = |ids: &[i64]| {
        let mut ids = ids.to_vec();
        ids.sort_unstable();
        ids.dedup();
        ids.iter().map(i64::to_string).collect::<Vec<_>>().join(",")
    };
    match call {
        ManagerAct::SearchMovies { movies } => format!("movies:{}", ids(movies)),
        ManagerAct::SearchEpisodes { episodes } => format!("episodes:{}", ids(episodes)),
        ManagerAct::SearchSeason { series, season } => format!("season:{series}:{season}"),
        ManagerAct::SearchSeries { series } => format!("series:{series}"),
        other => other.word().to_string(),
    }
}

/// The key of a search of one scope: a search's open key. A search a job makes takes it with
/// the minute (section 4.6).
pub fn scope_key(manager: &str, call: &ManagerAct) -> String {
    format!("search:{manager}:{}", scope_words(call))
}

/// The title an act is for, as its request keeps it.
pub fn title_json(
    title_id: i64,
    kind: &str,
    tmdb_id: Option<i64>,
    title: &str,
    year: Option<i32>,
) -> Value {
    json!({"id": title_id, "kind": kind, "tmdb_id": tmdb_id, "title": title, "year": year})
}

fn title_id_of(title: &Value) -> Option<i64> {
    title.get("id").and_then(Value::as_i64)
}

/// The download an import or a removal is about.
#[derive(Debug, Clone)]
pub struct DownloadRef<'a> {
    /// The hash or the job id, upper case.
    pub hash: &'a str,
    pub name: &'a str,
}

/// What a grab asks, its identity: the title, the release and whether it is asked again on
/// purpose. The route has it before it reads anything.
pub fn grab_ask(title_id: i64, guid: &str, indexer_id: i64, again: bool) -> Value {
    json!({"title": title_id, "guid": guid, "indexer_id": indexer_id, "again": again})
}

/// What a search of a title asks: the title, the season and the episode numbers.
pub fn search_ask(title_id: i64, season: Option<i32>, episodes: &[i32]) -> Value {
    json!({"title": title_id, "season": season, "episodes": episodes})
}

/// What an import asks: the download.
pub fn import_ask(hash: &str, selection: Option<&str>) -> Value {
    let mut ask = json!({"download": hash.to_ascii_uppercase()});
    if let Some(token) = selection {
        ask["selection"] = json!(token);
    }
    ask
}

/// What a search of the wanted list asks: its items as given.
pub fn wanted_ask(items: &[crate::acquire::service::WantedItem]) -> Value {
    json!({"items": items
        .iter()
        .map(|i| json!({"title": i.title.trim(), "season": i.season, "episode": i.episode}))
        .collect::<Vec<_>>()})
}

/// Leave old keyed requests intact when the caller did not supply a precondition.
pub fn remove_ask(hash: &str, blocklist: bool, instance: Option<&str>) -> Value {
    let mut ask = json!({"download": hash.to_ascii_uppercase(), "blocklist": blocklist});
    if let Some(instance) = instance {
        ask["instance"] = instance.into();
    }
    ask
}

/// A grab of a release a search found. Its key comes from the caller.
pub fn grab(
    manager: &str,
    manager_name: &str,
    title: Value,
    engine_title_id: i64,
    release: &FoundRelease,
    actor: &str,
    again: bool,
) -> NewAct {
    let title_id = title_id_of(&title);
    NewAct {
        integration: manager.to_string(),
        kind: KIND.to_string(),
        action: GRAB.to_string(),
        key: String::new(),
        ask: Some(grab_ask(
            title_id.unwrap_or(0),
            &release.guid,
            release.indexer_id,
            again,
        )),
        open_key: Some(release_key(
            manager,
            title_id.unwrap_or(0),
            &release.guid,
            release.indexer_id,
        )),
        request: json!({
            "info_hash": release.info_hash,
            "guid": release.guid,
            "indexer_id": release.indexer_id,
            "engine_title_id": engine_title_id,
            "release": {
                "name": release.name,
                "indexer": release.indexer,
                "quality": release.quality,
                "size": release.size,
                "season": release.season,
                "episodes": release.episodes,
            },
            "title": title,
            "manager_name": manager_name,
            "again": again,
        }),
        subject: title_id.map(|id| ("title".to_string(), id.to_string())),
        actor: actor.to_string(),
        caused_by: None,
    }
}

/// What a search asks: its scope as its request keeps it.
fn scope_json(call: &ManagerAct) -> Value {
    match call {
        ManagerAct::SearchMovies { movies } => json!({"search": "movies", "ids": movies}),
        ManagerAct::SearchEpisodes { episodes } => json!({"search": "episodes", "ids": episodes}),
        ManagerAct::SearchSeason { series, season } => {
            json!({"search": "season", "series": series, "season": season})
        }
        ManagerAct::SearchSeries { series } => json!({"search": "series", "series": series}),
        _ => Value::Null,
    }
}

fn scope_of(v: &Value) -> Option<ManagerAct> {
    let ids = || -> Vec<i64> {
        v.get("ids")
            .and_then(Value::as_array)
            .map(|a| a.iter().filter_map(Value::as_i64).collect())
            .unwrap_or_default()
    };
    let series = v.get("series").and_then(Value::as_i64);
    Some(match v.get("search").and_then(Value::as_str)? {
        "movies" => ManagerAct::SearchMovies { movies: ids() },
        "episodes" => ManagerAct::SearchEpisodes { episodes: ids() },
        "season" => ManagerAct::SearchSeason {
            series: series?,
            season: i32::try_from(v.get("season")?.as_i64()?).ok()?,
        },
        "series" => ManagerAct::SearchSeries { series: series? },
        _ => return None,
    })
}

/// What a search is for: one title with the season and episode numbers it names. A search of
/// the wanted list names its titles by their labels instead.
#[derive(Debug, Clone, Default)]
pub struct Searched {
    pub title: Option<Value>,
    pub season: Option<i32>,
    pub episodes: Vec<i32>,
    /// The labels of the titles of a search from the wanted list: `Damsel`, `Shoresy S01E02`.
    pub titles: Vec<String>,
}

/// A search command. Its key comes from the caller.
pub fn search(
    manager: &str,
    manager_name: &str,
    call: &ManagerAct,
    of: Searched,
    actor: &str,
) -> NewAct {
    let title_id = of.title.as_ref().and_then(title_id_of);
    NewAct {
        integration: manager.to_string(),
        kind: KIND.to_string(),
        action: SEARCH.to_string(),
        key: String::new(),
        ask: Some(search_ask(title_id.unwrap_or(0), of.season, &of.episodes)),
        open_key: Some(scope_key(manager, call)),
        request: json!({
            "scope": scope_json(call),
            "command": arr::command_name(call),
            "title": of.title,
            "season": of.season,
            "episodes": of.episodes,
            "titles": of.titles,
            "manager_name": manager_name,
        }),
        subject: Some(match title_id {
            Some(id) => ("title".to_string(), id.to_string()),
            None => ("engine".to_string(), manager.to_string()),
        }),
        actor: actor.to_string(),
        caused_by: None,
    }
}

/// One file of an import as its request keeps it.
pub(super) fn file_json(f: &ImportFile) -> Value {
    json!({
        "path": f.path,
        "size": f.size,
        "title_id": f.title_id,
        "episode_ids": f.episode_ids,
        "season": f.season,
        "quality": f.quality,
        "languages": f.languages,
        "release_group": f.release_group,
        "download_id": f.download_id,
        "indexer_flags": f.indexer_flags,
        "release_type": f.release_type,
        "rejections": f.rejections,
    })
}

fn file_of(v: &Value) -> Option<ImportFile> {
    let text = |k: &str| v.get(k).and_then(Value::as_str).map(str::to_string);
    let ints = |k: &str| -> Vec<i64> {
        v.get(k)
            .and_then(Value::as_array)
            .map(|a| a.iter().filter_map(Value::as_i64).collect())
            .unwrap_or_default()
    };
    Some(ImportFile {
        path: text("path")?,
        size: v.get("size").and_then(Value::as_i64),
        title_id: v.get("title_id").and_then(Value::as_i64),
        episode_ids: ints("episode_ids"),
        season: v
            .get("season")
            .and_then(Value::as_i64)
            .and_then(|s| i32::try_from(s).ok()),
        quality: v.get("quality").filter(|q| !q.is_null()).cloned(),
        languages: v.get("languages").cloned().unwrap_or(Value::Null),
        release_group: text("release_group"),
        download_id: text("download_id"),
        indexer_flags: v.get("indexer_flags").and_then(Value::as_i64).unwrap_or(0),
        release_type: text("release_type"),
        rejections: v
            .get("rejections")
            .and_then(Value::as_array)
            .map(|a| {
                a.iter()
                    .filter_map(Value::as_str)
                    .map(str::to_string)
                    .collect()
            })
            .unwrap_or_default(),
    })
}

fn mode_of(word: &str) -> ImportMode {
    ImportMode::ALL
        .into_iter()
        .find(|m| m.as_str() == word)
        .unwrap_or(ImportMode::Auto)
}

fn file_has_edition(path: &str, label: &str) -> bool {
    singularr_core::naming::LibraryNaming::Plex.file_has_edition(file_name(path), label)
}

fn file_name(path: &str) -> &str {
    path.rsplit(['/', '\\']).next().unwrap_or(path)
}

/// An import of a refused download's files as they are. Its key comes from the caller.
pub fn import(
    manager: &str,
    manager_name: &str,
    title: Option<Value>,
    download: DownloadRef<'_>,
    files: &[ImportFile],
    mode: ImportMode,
    actor: &str,
) -> NewAct {
    NewAct {
        integration: manager.to_string(),
        kind: KIND.to_string(),
        action: IMPORT.to_string(),
        key: String::new(),
        ask: Some(import_ask(download.hash, None)),
        open_key: Some(format!(
            "import:{manager}:{}",
            download.hash.to_ascii_uppercase()
        )),
        request: json!({
            "download": {"hash": download.hash, "name": download.name},
            "files": files.iter().map(file_json).collect::<Vec<_>>(),
            "names": files.iter().map(|f| file_name(&f.path)).collect::<Vec<_>>(),
            "mode": mode.as_str(),
            "engine_title_id": files.iter().find_map(|f| f.title_id),
            "title": title,
            "manager_name": manager_name,
        }),
        subject: Some(("download".to_string(), download.hash.to_string())),
        actor: actor.to_string(),
        caused_by: None,
    }
}

/// The manager and the catalog must agree on the existing file before an edition can replace it.
#[derive(serde::Serialize, sqlx::FromRow)]
pub(super) struct MovieHolding {
    engine_file_id: i64,
    relative_path: String,
    size_bytes: i64,
    pub key: String,
    pub label: String,
    pub marked: bool,
}

pub(super) async fn movie_holdings(
    pool: &sqlx::PgPool,
    engine: &dyn LibraryEngine,
    manager: &str,
    title: i64,
) -> Result<Vec<MovieHolding>, String> {
    let held: Vec<MovieHolding> = sqlx::query_as("SELECT engine_file_id,relative_path,size_bytes,edition_key AS key,edition_label AS label,edition_marked AS marked FROM copies WHERE engine=$1 AND engine_title_id=$2 ORDER BY engine_file_id")
        .bind(manager).bind(title).fetch_all(pool).await.map_err(|_|"Could not verify the library edition.".to_string())?;
    let current = engine
        .title_files(title)
        .await
        .map_err(|_| "Could not verify the manager's current file.".to_string())?;
    if held.len() != current.len()
        || !current.iter().all(|f| {
            held.iter().any(|c| {
                c.engine_file_id == f.engine_file_id
                    && c.relative_path == f.relative_path
                    && c.size_bytes == f.size_bytes
            })
        })
    {
        return Err(
            "The manager's files changed. Refresh the library and review the import again.".into(),
        );
    }
    Ok(held)
}

pub(super) fn movie_file_selection(
    manager: &str,
    download: &str,
    file: &ImportFile,
    held: &[MovieHolding],
) -> String {
    crate::core::outbox::request_hash(
        manager,
        IMPORT,
        &json!({"download":download, "file":file_json(file),"held":held}),
    )
}

/// Immutable native and catalog identity for an import attached to a viewer's exact intent.
#[derive(serde::Serialize, serde::Deserialize)]
pub struct EpisodeTarget {
    pub intent: i64,
    pub identity: crate::engines::EpisodeIdentity,
    pub series: i64,
    pub native_episode: i64,
}

pub fn episode_selection(c: &super::episode::EpisodeCandidate, target: &EpisodeTarget) -> String {
    crate::core::outbox::request_hash(
        &c.manager,
        IMPORT,
        &json!({
            "target":target,"download":c.download_id,"name":c.display_name,"file":file_json(&c.file),"mode":c.mode.as_str()
        }),
    )
}

pub fn episode_import(
    c: &super::episode::EpisodeCandidate,
    target: &EpisodeTarget,
    actor: &str,
) -> NewAct {
    let canonical = c.download_id.to_ascii_lowercase();
    let mut act = import(
        &c.manager,
        &c.manager_name,
        None,
        DownloadRef {
            hash: &c.download_id,
            name: &c.display_name,
        },
        std::slice::from_ref(&c.file),
        c.mode,
        actor,
    );
    let identity = json!({"intent":target.intent,"download":canonical});
    act.key = format!(
        "episode:{}:{}",
        target.intent,
        crate::core::outbox::request_hash(&c.manager, IMPORT, &identity)
    );
    act.subject = Some(("request_intent".into(), target.intent.to_string()));
    act.ask = Some(json!({"target":target,"download":canonical,"file":c.file.path}));
    act.request["episode_target"] = json!(target);
    act.request["episode_selection"] = json!(episode_selection(c, target));
    act
}

pub fn is_episode_import(act: &Act) -> bool {
    act.kind == KIND && act.action == IMPORT && act.request.get("episode_target").is_some()
}

fn episode_target(act: &Act) -> Result<Option<EpisodeTarget>, String> {
    act.request
        .get("episode_target")
        .map(|v| {
            serde_json::from_value(v.clone())
                .map_err(|_| "Invalid stored episode selection".to_string())
        })
        .transpose()
}

/// A removal of a download from its manager's queue and its download client. Its key comes from
/// the caller.
pub fn remove(
    manager: &str,
    manager_name: &str,
    title: Option<Value>,
    download: DownloadRef<'_>,
    queue_id: i64,
    blocklist: bool,
    actor: &str,
) -> NewAct {
    NewAct {
        integration: manager.to_string(),
        kind: KIND.to_string(),
        action: REMOVE.to_string(),
        key: String::new(),
        ask: Some(remove_ask(download.hash, blocklist, None)),
        open_key: Some(format!("remove:{manager}:{}", download.hash)),
        request: json!({
            "download": {"hash": download.hash, "name": download.name},
            "queue_id": queue_id,
            "blocklist": blocklist,
            "title": title,
            "manager_name": manager_name,
        }),
        subject: Some(("download".to_string(), download.hash.to_string())),
        actor: actor.to_string(),
        caused_by: None,
    }
}

/// The call an act makes, from its request.
pub fn call_of(act: &Act) -> Option<ManagerAct> {
    let r = &act.request;
    match act.action.as_str() {
        GRAB => Some(ManagerAct::Grab {
            guid: r.get("guid")?.as_str()?.to_string(),
            indexer_id: r.get("indexer_id")?.as_i64()?,
        }),
        SEARCH => scope_of(r.get("scope")?),
        IMPORT => Some(ManagerAct::Import {
            files: r
                .get("files")?
                .as_array()?
                .iter()
                .filter_map(file_of)
                .collect(),
            mode: mode_of(r.get("mode")?.as_str()?),
        }),
        REMOVE => Some(ManagerAct::Remove {
            queue_id: r.get("queue_id")?.as_i64()?,
            blocklist: r.get("blocklist")?.as_bool()?,
        }),
        _ => None,
    }
}

/// The command the manager answered an act with: a search's, an import's.
pub fn command_of(act: &Act) -> Option<i64> {
    act.result.as_ref()?.get("command")?.as_i64()
}

/// The manager answered the act: its result keeps the answer. One confirmed without an answer
/// came through `unknown`.
fn answered(act: &Act) -> bool {
    act.result
        .as_ref()
        .is_some_and(|r| r.get("command").is_some())
}

fn text<'a>(v: &'a Value, path: &[&str]) -> Option<&'a str> {
    path.iter()
        .try_fold(v, |v, key| v.get(*key))
        .and_then(Value::as_str)
}

/// What an act does, as a label: `Grab of Damsel.2024.1080p.WEB-DL`, `Search of season 1`,
/// `Removal of The.Devil.Wears.Prada.2006`.
pub fn label(act: &Act) -> String {
    let r = &act.request;
    let download = || text(r, &["download", "name"]).unwrap_or("a download");
    match act.action.as_str() {
        GRAB => format!(
            "Grab of {}",
            text(r, &["release", "name"]).unwrap_or("a release")
        ),
        SEARCH => {
            let titles = r
                .get("titles")
                .and_then(Value::as_array)
                .map_or(0, Vec::len);
            let season = r.get("season").and_then(Value::as_i64);
            let episodes: Vec<i64> = r
                .get("episodes")
                .and_then(Value::as_array)
                .map(|a| a.iter().filter_map(Value::as_i64).collect())
                .unwrap_or_default();
            match (titles, season, episodes.as_slice()) {
                (n, _, _) if n > 0 => {
                    format!("Search of {}", units::counted(n as i64, "title", "titles"))
                }
                (_, Some(s), [one]) => format!("Search of S{s:02}E{one:02}"),
                (_, Some(_), [_, ..]) => format!(
                    "Search of {}",
                    units::counted(episodes.len() as i64, "episode", "episodes")
                ),
                (_, Some(s), []) => format!("Search of season {s}"),
                _ => "Search".to_string(),
            }
        }
        IMPORT => format!("Import of {}", download()),
        REMOVE => format!("Removal of {}", download()),
        other => other.to_string(),
    }
}

/// The managers' acts: the delivery of `grab`, `search`, `import` and `remove`.
pub const ACQUIRE_ACTIONS: [&str; 4] = [SEARCH, GRAB, IMPORT, REMOVE];

/// The area of an act of the outbox: a manager's search, grab, import or removal is acquire's,
/// and so are a download client's grab and removal, placement and a media server's scan. A viewer request belongs to the library. Every other act
/// is processing's (a send, the worker's actions, a run's hand-back).
pub fn area_of_act(kind: &str, action: &str) -> crate::core::model::Area {
    use crate::core::model::Area;
    if kind == crate::requests::connected::KIND {
        Area::Library
    } else if (kind == KIND && ACQUIRE_ACTIONS.contains(&action))
        || (kind == super::grabs::KIND
            && [super::grabs::GRAB, super::cleanup::REMOVE].contains(&action))
        || (kind == crate::engines::access::PLACEMENT
            && (action == crate::engines::access::PLACE
                || crate::engines::access::replaces(action)))
        || (crate::import::server::KINDS.contains(&kind) && action == crate::engines::plex::SCAN)
    {
        Area::Acquire
    } else {
        Area::Processing
    }
}

/// An owner may revoke saved manager access on another replica while the queue is in flight.
/// Deployment grants are fixed, while a saved grant must still exist for this action.
pub(crate) async fn import_allowed_now(
    engines: &EngineSet,
    conn: &mut sqlx::PgConnection,
    id: &str,
) -> Result<bool, sqlx::Error> {
    let value = engines.access.of(id);
    if !value.allows(IMPORT) || value.fixed() {
        return Ok(value.allows(IMPORT));
    }
    let grant: Option<String> = sqlx::query_scalar(
        "SELECT access FROM integration_access WHERE integration=$1 AND action IN ('import','*')
         ORDER BY (action='import') DESC LIMIT 1",
    )
    .bind(id)
    .fetch_optional(conn)
    .await?;
    Ok(grant.as_deref() == Some("act"))
}

pub struct ManagerActs {
    pool: sqlx::PgPool,
    engines: Arc<EngineSet>,
    /// The integrations' sync runs (`SINGULARR_SYNC_ENABLED`). Off, no act goes out.
    sync: bool,
}

impl ManagerActs {
    pub fn new(pool: sqlx::PgPool, engines: Arc<EngineSet>, sync: bool) -> ManagerActs {
        ManagerActs {
            pool,
            engines,
            sync,
        }
    }

    fn manager(&self, act: &Act) -> Result<&Arc<dyn LibraryEngine>, String> {
        self.engines
            .arr(&act.integration)
            .ok_or_else(|| format!("{} is not configured", act.integration))
    }

    /// A grab took place: the queue lists the release for the title. Else the history records
    /// its grab since the send.
    async fn grabbed(&self, act: &Act) -> Result<Confirmation, String> {
        let engine = self.manager(act)?;
        let release = text(&act.request, &["release", "name"]).unwrap_or_default();
        let title = act.request.get("engine_title_id").and_then(Value::as_i64);
        let same = |name: &str| name.trim().eq_ignore_ascii_case(release.trim());
        let queue = engine.queue().await.map_err(|e| e.to_string())?;
        let indexer = text(&act.request, &["release", "indexer"]);
        let native = text(&act.request, &["info_hash"]);
        let compatible = |expected: Option<&str>, observed: Option<&str>| {
            expected
                .zip(observed)
                .is_none_or(|(a, b)| a.eq_ignore_ascii_case(b))
        };
        let matches = |q: &&crate::engines::QueueItem| {
            same(&q.title)
                && title.is_some()
                && q.engine_title_id == title
                && compatible(indexer, q.indexer.as_deref())
                && compatible(native, q.download_id.as_deref())
        };
        let same_id = |a: Option<&str>, b: Option<&str>| {
            a.zip(b).is_some_and(|(a, b)| a.eq_ignore_ascii_case(b))
        };
        let entries = || queue.iter().filter(matches);
        if let Some(q) = entries().find(|q| same_id(native, q.download_id.as_deref())) {
            return Ok(Confirmation::Done(
                json!({"queue":q.queue_id, "download":q.download_id, "verified_download":q.download_id}),
            ));
        }

        let since = since_send(act);
        let guid = text(&act.request, &["guid"]);
        let records = engine.grab_records(GRAB_RECORDS).await;
        let list = records.as_deref().unwrap_or_default();
        let history = || {
            list.iter().filter(|h| {
                h.source_title.as_deref().is_some_and(same)
                    && title.is_some()
                    && h.engine_title_id == title
                    && h.at >= since
                    && compatible(indexer, h.indexer.as_deref())
                    && compatible(native, h.download_id.as_deref())
                    && h.release_guid.as_deref().is_none_or(|g| Some(g) == guid)
            })
        };
        let exact = || {
            history().filter(|h| {
                same_id(native, h.download_id.as_deref())
                    || (guid.is_some()
                        && h.release_guid.as_deref() == guid
                        && same_id(indexer, h.indexer.as_deref()))
            })
        };
        if let Some(h) = exact().next() {
            // A native release identity proves the grab. A client identity also needs every
            // matching record to name the same download.
            let download = h
                .download_id
                .as_deref()
                .filter(|id| exact().all(|other| same_id(Some(id), other.download_id.as_deref())));
            return Ok(Confirmation::Done(
                json!({"history":h.id,"verified_download":download}),
            ));
        }

        // A lone queue or history observation can confirm a grab. Multiple weak observations
        // must refer to the same download across both sources (including Sonarr's season packs).
        let mut ids = entries()
            .map(|q| q.download_id.as_deref())
            .chain(history().map(|h| h.download_id.as_deref()));
        if let Some(first) = ids.next() {
            if !ids.all(|other| same_id(first, other)) {
                return Ok(Confirmation::Absent);
            }
            if let Some(q) = entries().next() {
                return Ok(Confirmation::Done(
                    json!({"queue":q.queue_id,"download":q.download_id}),
                ));
            }
            if let Some(h) = history().next() {
                return Ok(Confirmation::Done(json!({"history":h.id})));
            }
        }
        records.map_err(|e| e.to_string())?;
        Ok(Confirmation::Absent)
    }

    /// A search took place: the manager lists its command as queued, started or completed. A
    /// command that failed is a no in the manager's words. So is one cancelled. A command the
    /// manager no longer knows is absent. So is one orphaned or aborted. A search without a clear
    /// answer names no command: the manager's commands queued since the send are looked through
    /// for one of its name and scope.
    async fn searched(&self, act: &Act) -> Result<Confirmation, String> {
        let engine = self.manager(act)?;
        let found = match command_of(act) {
            Some(id) => engine.command(id).await.map_err(|e| e.to_string())?,
            // Taken without a command to read: the answer is all there is.
            None if answered(act) => return Ok(Confirmation::Done(json!({"command": null}))),
            None => {
                let since = since_send(act);
                engine
                    .commands()
                    .await
                    .map_err(|e| e.to_string())?
                    .into_iter()
                    .find(|c| same_search(act, c) && c.queued.is_some_and(|q| q >= since))
            }
        };
        Ok(match found {
            Some(c) if c.failed() || c.status == "cancelled" => {
                Confirmation::Failed(c.message.unwrap_or_else(|| format!("Search {}", c.status)))
            }
            Some(c) if matches!(c.status.as_str(), "orphaned" | "aborted") => Confirmation::Absent,
            Some(c) => Confirmation::Done(json!({"command": c.id, "status": c.status})),
            None => Confirmation::Absent,
        })
    }

    /// An import took place: the title holds a file of the import's own, added since the send.
    /// Without it the command says the rest. One that failed is a no in the manager's message.
    /// One still queued or started waits. One that completed without the file is absent. So is
    /// one the manager no longer knows. An act that names no command waits.
    async fn imported(&self, act: &Act) -> Result<Confirmation, String> {
        if let Some(file) = self.own_file(act).await? {
            if let Some(label) = act.request["edition"]
                .as_str()
                .filter(|l| *l != "Unspecified")
                && !file_has_edition(&file, label)
            {
                return Ok(Confirmation::Differs(format!(
                    "Radarr imported the file but its filename is missing {{edition-{label}}}. Check movie naming and the edition on that file."
                )));
            }
            return Ok(Confirmation::Done(
                json!({"command": command_of(act), "file": file}),
            ));
        }
        let Some(id) = command_of(act) else {
            return Ok(Confirmation::NotYet);
        };
        let engine = self.manager(act)?;
        Ok(match engine.command(id).await.map_err(|e| e.to_string())? {
            Some(c) if c.failed() || c.status == "cancelled" => {
                if is_episode_import(act) {
                    return Ok(Confirmation::Failed(
                        "Sonarr did not complete the episode import".into(),
                    ));
                }
                Confirmation::Failed(c.message.unwrap_or_else(|| format!("Import {}", c.status)))
            }
            Some(c) if c.open() => Confirmation::NotYet,
            _ => Confirmation::Absent,
        })
    }

    /// The file of an import's own among the title's files, added since the send: its source
    /// was one of the import's files. A file that holds one of its episodes is its own too.
    async fn own_file(&self, act: &Act) -> Result<Option<String>, String> {
        if let Some(scope) = episode_target(act)? {
            let engine = self.manager(act)?;
            return super::episode::imported(
                engine.as_ref(),
                super::episode::NativeEpisode {
                    identity: scope.identity,
                    series_id: scope.series,
                    episode_id: scope.native_episode,
                },
                act.sent_at.unwrap_or(act.created_at),
                text(&act.request, &["download", "hash"])
                    .ok_or("Missing episode download identity")?,
                act.request["files"]
                    .get(0)
                    .and_then(|file| file["path"].as_str())
                    .ok_or("Missing episode file identity")?,
            )
            .await
            .map_err(|_| "Sonarr could not verify the imported episode".to_owned());
        }
        let Some(title) = act.request.get("engine_title_id").and_then(Value::as_i64) else {
            return Ok(None);
        };
        let engine = self.manager(act)?;
        let since = since_send(act);
        let names: Vec<String> = act
            .request
            .get("names")
            .and_then(Value::as_array)
            .map(|a| {
                a.iter()
                    .filter_map(Value::as_str)
                    .map(str::to_ascii_lowercase)
                    .collect()
            })
            .unwrap_or_default();
        let stem = |name: &str| {
            name.rsplit_once('.')
                .map_or(name, |(stem, _)| stem)
                .to_string()
        };
        // The episodes the import names, by the manager's ids, as (season, number).
        let ids: Vec<i64> = act
            .request
            .get("files")
            .and_then(Value::as_array)
            .map(|files| {
                files
                    .iter()
                    .filter_map(|f| f.get("episode_ids").and_then(Value::as_array))
                    .flatten()
                    .filter_map(Value::as_i64)
                    .collect()
            })
            .unwrap_or_default();
        let episodes: Vec<(i32, i32)> = if ids.is_empty() {
            Vec::new()
        } else {
            engine
                .episodes(title, None)
                .await
                .map_err(|e| e.to_string())?
                .into_iter()
                .filter(|e| ids.contains(&e.id))
                .map(|e| (e.season, e.number))
                .collect()
        };
        let files = engine.title_files(title).await.map_err(|e| e.to_string())?;
        Ok(files
            .into_iter()
            .filter(|f| f.date_added.is_some_and(|at| at >= since))
            .find(|f| {
                let named = [f.original_path.as_deref(), Some(f.relative_path.as_str())]
                    .into_iter()
                    .flatten()
                    .map(|p| file_name(p).to_ascii_lowercase())
                    .any(|n| names.contains(&n));
                let scene = f
                    .scene_name
                    .as_deref()
                    .is_some_and(|s| names.iter().any(|n| stem(n) == s.to_ascii_lowercase()));
                let episode = f.season_number.is_some_and(|s| {
                    f.episode_numbers
                        .iter()
                        .any(|n| episodes.contains(&(s, *n)))
                });
                named || scene || episode
            })
            .map(|f| f.relative_path))
    }

    /// A removal took place: the manager's queue lists no entry of the download. A season pack
    /// has one entry for each episode: all of them go.
    async fn removed(&self, act: &Act) -> Result<Confirmation, String> {
        let engine = self.manager(act)?;
        let hash = text(&act.request, &["download", "hash"]).unwrap_or_default();
        let entries = engine
            .queue_entries(hash)
            .await
            .map_err(|e| e.to_string())?;
        Ok(if entries.is_empty() {
            Confirmation::Done(json!({"listed": false}))
        } else {
            Confirmation::Absent
        })
    }
}

/// When the reads of an act look back to: its send, less what a manager's clock may be behind.
fn since_send(act: &Act) -> chrono::DateTime<chrono::Utc> {
    act.sent_at.unwrap_or(act.created_at) - chrono::Duration::seconds(CLOCK_ALLOWANCE_SECS)
}

/// A command of the manager's is this search: its name and the ids it asks for.
fn same_search(act: &Act, c: &crate::engines::ManagerCommand) -> bool {
    let ids = |v: Option<&Value>| -> Vec<i64> {
        let mut ids: Vec<i64> = v
            .and_then(Value::as_array)
            .map(|a| a.iter().filter_map(Value::as_i64).collect())
            .unwrap_or_default();
        ids.sort_unstable();
        ids.dedup();
        ids
    };
    let Some(call) = call_of(act) else {
        return false;
    };
    if arr::command_name(&call) != Some(c.name.as_str()) {
        return false;
    }
    let body = &c.body;
    match call {
        ManagerAct::SearchMovies { movies } => {
            ids(body.get("movieIds")) == ids(Some(&json!(movies)))
        }
        ManagerAct::SearchEpisodes { episodes } => {
            ids(body.get("episodeIds")) == ids(Some(&json!(episodes)))
        }
        ManagerAct::SearchSeason { series, season } => {
            body.get("seriesId").and_then(Value::as_i64) == Some(series)
                && body.get("seasonNumber").and_then(Value::as_i64) == Some(i64::from(season))
        }
        ManagerAct::SearchSeries { series } => {
            body.get("seriesId").and_then(Value::as_i64) == Some(series)
        }
        _ => false,
    }
}

/// This outbox with the managers' acts. `sync` says whether the integrations' sync runs.
pub fn with(outbox: Outbox, pool: &sqlx::PgPool, engines: &Arc<EngineSet>, sync: bool) -> Outbox {
    let delivery: Arc<dyn Deliver> =
        Arc::new(ManagerActs::new(pool.clone(), engines.clone(), sync));
    ACTIONS.iter().fold(outbox, |outbox, action| {
        outbox.deliver(KIND, action, delivery.clone())
    })
}

#[async_trait]
impl Deliver for ManagerActs {
    fn area(&self, act: &Act) -> crate::core::model::Area {
        area_of_act(&act.kind, &act.action)
    }

    fn accepts_manual_confirmation(&self, act: &Act) -> bool {
        !is_episode_import(act)
    }

    fn plan(&self, act: &Act) -> Plan {
        match act.action.as_str() {
            GRAB => GRAB_PLAN,
            SEARCH => SEARCH_PLAN,
            IMPORT => IMPORT_PLAN,
            _ => REMOVE_PLAN,
        }
    }

    fn held(&self, act: &Act) -> Option<Held> {
        if !self.engines.access.allows(&act.integration, &act.action) {
            return Some(Held::new("Read-only", ACCESS));
        }
        (!self.sync).then(|| Held::new(SYNC_IS_OFF, NO_SYNC))
    }

    async fn send(&self, act: &Act) -> Delivered {
        let no = |error: &str, class: &str| Delivered::No {
            error: error.to_string(),
            class: class.to_string(),
            result: None,
        };
        let Some(engine) = self.engines.arr(&act.integration) else {
            return no("Not configured", UNAVAILABLE);
        };
        if let Some(token) = act.request.get("movie_selection").and_then(Value::as_str) {
            let Some(file) = act.request["files"]
                .as_array()
                .filter(|f| f.len() == 1)
                .and_then(|f| file_of(&f[0]))
            else {
                return no("Invalid stored movie file selection", BROKEN);
            };
            let (Some(title), Some(download)) = (file.title_id, file.download_id.as_deref()) else {
                return no("Missing movie or download identity", BROKEN);
            };
            let held =
                match movie_holdings(&self.pool, engine.as_ref(), &act.integration, title).await {
                    Ok(held) => held,
                    Err(reason) => return no(&reason, NOT_OFFERED),
                };
            let offer = match engine.import_offer(download).await {
                Ok(o) => super::service::files_to_import(
                    crate::catalog::model::TitleKind::Movie,
                    download,
                    o,
                ),
                Err(_) => return no("Could not recheck the movie file offer", UNAVAILABLE),
            };
            if !offer.iter().any(|f| {
                f.download_id.as_deref() == Some(download)
                    && file_json(f) == file_json(&file)
                    && movie_file_selection(&act.integration, download, f, &held) == token
            }) {
                return no(
                    "The selected file or held edition changed. Review the movie import again.",
                    NOT_OFFERED,
                );
            }
        }
        let permit = match episode_target(act) {
            Err(_) => return no("Invalid stored episode selection", BROKEN),
            Ok(None) => None,
            Ok(Some(target)) => {
                let hash = text(&act.request, &["download", "hash"]).unwrap_or_default();
                let candidate = match super::episode::candidate(
                    &self.engines,
                    &act.integration,
                    hash,
                    target.identity,
                )
                .await
                {
                    Ok(Some(candidate)) => candidate,
                    Ok(None) => {
                        return no("The download no longer matches this episode", NOT_OFFERED);
                    }
                    Err(_) => return no("Sonarr could not recheck the selected file", UNAVAILABLE),
                };
                if candidate.series_id != target.series
                    || candidate.episode_id != target.native_episode
                    || !candidate.download_id.eq_ignore_ascii_case(hash)
                    || act.request["files"] != json!([file_json(&candidate.file)])
                    || act.request["episode_selection"]
                        != json!(episode_selection(&candidate, &target))
                {
                    return no("The selected file or its episode changed", NOT_OFFERED);
                }
                if self.engines.access.of(&act.integration).fixed() {
                    None
                } else {
                    let Ok(mut tx) = self.pool.begin().await else {
                        return no("Could not check import access", UNAVAILABLE);
                    };
                    if crate::engines::store::lock_access(&mut tx, &act.integration, false)
                        .await
                        .is_err()
                    {
                        return no("Could not check import access", UNAVAILABLE);
                    }
                    match import_allowed_now(&self.engines, &mut tx, &act.integration).await {
                        Ok(true) => Some(tx),
                        Ok(false) => return no("Read-only", ACCESS),
                        Err(_) => return no("Could not check import access", UNAVAILABLE),
                    }
                }
            }
        };
        let Some(call) = call_of(act) else {
            return no("The act names no call", BROKEN);
        };
        let sent = engine.act(&call).await;
        // The owner can revoke the grant as soon as the attempted POST returns or is cancelled.
        drop(permit);
        match sent {
            Ok(ManagerActed::Done { command }) => Delivered::Answered(json!({"command": command})),
            Ok(ManagerActed::NotOffered) => no("Not supported", NOT_OFFERED),
            Ok(ManagerActed::Refused(words))
                if is_episode_import(act) || words.trim().is_empty() =>
            {
                no("Refused", REFUSED)
            }
            Ok(ManagerActed::Refused(words)) => no(words.trim(), REFUSED),
            // The way out refused the act: the access was taken back while it was on its way.
            Err(EngineError::Outbound(OutboundError::NotAllowed { .. })) => no("Read-only", ACCESS),
            Err(e) if e.act_settled_no() && is_episode_import(act) => {
                no("Sonarr did not accept the episode import", UNREACHABLE)
            }
            Err(e) if e.act_settled_no() => no(&e.to_string(), UNREACHABLE),
            Err(_) => Delivered::Unknown {
                error: NO_CLEAR_ANSWER.to_string(),
                result: None,
            },
        }
    }

    async fn confirm(&self, act: &Act) -> Result<Confirmation, String> {
        match act.action.as_str() {
            GRAB => self.grabbed(act).await,
            SEARCH => self.searched(act).await,
            IMPORT => self.imported(act).await,
            _ => self.removed(act).await,
        }
    }

    fn words(&self, act: &Act) -> Map<String, Value> {
        let r = &act.request;
        let mut out = Map::new();
        if is_episode_import(act) {
            out.insert("label".into(), json!("Episode import"));
            return out;
        }
        if let Some(t) = r.get("title").filter(|t| t.is_object()) {
            for (key, from) in [
                ("title_id", "id"),
                ("title", "title"),
                ("kind", "kind"),
                ("tmdb_id", "tmdb_id"),
            ] {
                if let Some(v) = t.get(from) {
                    out.insert(key.to_string(), v.clone());
                }
            }
        }
        out.insert("manager".to_string(), json!(act.integration));
        if let Some(name) = r.get("manager_name") {
            out.insert("manager_name".to_string(), name.clone());
        }
        out.insert("label".to_string(), json!(label(act)));
        if let Some(release) = text(r, &["release", "name"]) {
            out.insert("release".to_string(), json!(release));
        }
        if let Some(download) = text(r, &["download", "name"]) {
            out.insert("download".to_string(), json!(download));
        }
        out
    }

    fn not_done(&self, act: &Act) -> String {
        match act.action.as_str() {
            GRAB => "Not in queue",
            SEARCH => "Not run",
            IMPORT => "Not imported",
            _ => "Still in queue",
        }
        .to_string()
    }

    async fn changed(&self, tx: &mut JournalTx, act: &Act) -> Result<(), sqlx::Error> {
        if let Ok(Some(scope)) = episode_target(act) {
            if act.state == CONFIRMED
                && act.error_class.as_deref() != Some(crate::core::outbox::DONE_BY_HAND)
            {
                tx.append_one(event("episode_import_confirmed","request_intent",scope.intent,&act.actor,
                    json!({"act_id":act.id,"season":scope.identity.season,"episode":scope.identity.episode}))).await?;
            }
            return Ok(());
        }
        let domain = match (act.action.as_str(), act.state.as_str()) {
            (GRAB, CONFIRMED) => Some(release_grabbed(act)),
            (SEARCH, SENT) => Some(search_sent(act)),
            (IMPORT, SENT) => Some(import_forced(act)),
            // Confirmed by its file without an answer: the import was never journaled.
            (IMPORT, CONFIRMED) if !answered(act) => Some(import_forced(act)),
            (REMOVE, CONFIRMED) => Some(queue_removed(act)),
            _ => None,
        };
        if let Some(e) = domain {
            tx.append_one(e).await?;
        }
        Ok(())
    }
}

/// The title fields of an act's events.
fn title_fields(act: &Act, body: &mut Map<String, Value>) {
    let t = act.request.get("title").cloned().unwrap_or(Value::Null);
    body.insert(
        "title_id".to_string(),
        t.get("id").cloned().unwrap_or(Value::Null),
    );
    body.insert(
        "title".to_string(),
        t.get("title").cloned().unwrap_or(Value::Null),
    );
    body.insert(
        "kind".to_string(),
        t.get("kind").cloned().unwrap_or(Value::Null),
    );
    body.insert(
        "tmdb_id".to_string(),
        t.get("tmdb_id").cloned().unwrap_or(Value::Null),
    );
}

/// The fields every manager event names: the manager, its name, the act.
fn manager_fields(act: &Act, body: &mut Map<String, Value>) {
    body.insert("manager".to_string(), json!(act.integration));
    body.insert(
        "manager_name".to_string(),
        act.request
            .get("manager_name")
            .cloned()
            .unwrap_or(Value::Null),
    );
    body.insert("act".to_string(), json!(act.id));
}

/// The subject of an act's event: its own (a title, a download, the manager).
fn subject(act: &Act) -> (String, String) {
    match (&act.subject_type, &act.subject_id) {
        (Some(t), Some(id)) => (t.clone(), id.clone()),
        _ => ("engine".to_string(), act.integration.clone()),
    }
}

/// `release_grabbed`, once a read found the grab: about the title, by who asked.
fn release_grabbed(act: &Act) -> NewEvent {
    let r = &act.request;
    let release = r.get("release").cloned().unwrap_or(Value::Null);
    let mut body = Map::new();
    title_fields(act, &mut body);
    manager_fields(act, &mut body);
    for (key, from) in [
        ("release", "name"),
        ("indexer", "indexer"),
        ("quality", "quality"),
        ("size_bytes", "size"),
        ("season", "season"),
        ("episodes", "episodes"),
    ] {
        body.insert(
            key.to_string(),
            release.get(from).cloned().unwrap_or(Value::Null),
        );
    }
    if let Some(found) = act.result.as_ref().and_then(|r| r.get("confirmed")) {
        body.insert("confirmed".to_string(), found.clone());
    }
    let (kind, id) = subject(act);
    event(
        "release_grabbed",
        &kind,
        id,
        &act.actor,
        Value::Object(body),
    )
}

/// `search_sent`, once the manager queued the command: about the title. A search from the
/// wanted list is about the manager.
fn search_sent(act: &Act) -> NewEvent {
    let r = &act.request;
    let mut body = Map::new();
    manager_fields(act, &mut body);
    body.insert(
        "command".to_string(),
        r.get("command").cloned().unwrap_or(json!("search")),
    );
    body.insert("command_id".to_string(), json!(command_of(act)));
    let titles = r.get("titles").cloned().unwrap_or(json!([]));
    if titles.as_array().is_some_and(|a| !a.is_empty()) {
        body.insert(
            "count".to_string(),
            json!(titles.as_array().map_or(0, Vec::len)),
        );
        body.insert("titles".to_string(), titles);
    } else {
        title_fields(act, &mut body);
        body.insert(
            "season".to_string(),
            r.get("season").cloned().unwrap_or(Value::Null),
        );
        body.insert(
            "episodes".to_string(),
            r.get("episodes").cloned().unwrap_or(json!([])),
        );
    }
    let (kind, id) = subject(act);
    event("search_sent", &kind, id, &act.actor, Value::Object(body))
}

/// The fields of the download an import or a removal is about.
fn download_fields(act: &Act, body: &mut Map<String, Value>) {
    let r = &act.request;
    body.insert(
        "hash".to_string(),
        r.pointer("/download/hash").cloned().unwrap_or(Value::Null),
    );
    body.insert(
        "name".to_string(),
        r.pointer("/download/name").cloned().unwrap_or(Value::Null),
    );
    let t = r.get("title").cloned().unwrap_or(Value::Null);
    body.insert(
        "title_id".to_string(),
        t.get("id").cloned().unwrap_or(Value::Null),
    );
    body.insert(
        "title".to_string(),
        t.get("title").cloned().unwrap_or(Value::Null),
    );
}

/// `download_import_forced`, once the manager queued the import.
fn import_forced(act: &Act) -> NewEvent {
    let r = &act.request;
    let mut body = Map::new();
    download_fields(act, &mut body);
    manager_fields(act, &mut body);
    body.insert(
        "files".to_string(),
        r.get("names").cloned().unwrap_or(json!([])),
    );
    body.insert(
        "mode".to_string(),
        r.get("mode").cloned().unwrap_or(Value::Null),
    );
    body.insert("command_id".to_string(), json!(command_of(act)));
    let (kind, id) = subject(act);
    event(
        "download_import_forced",
        &kind,
        id,
        &act.actor,
        Value::Object(body),
    )
}

/// `download_queue_removed`, once a read found the entry gone.
fn queue_removed(act: &Act) -> NewEvent {
    let mut body = Map::new();
    download_fields(act, &mut body);
    manager_fields(act, &mut body);
    body.insert(
        "blocklist".to_string(),
        act.request
            .get("blocklist")
            .cloned()
            .unwrap_or(json!(false)),
    );
    let (kind, id) = subject(act);
    event(
        "download_queue_removed",
        &kind,
        id,
        &act.actor,
        Value::Object(body),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn act_of(new: NewAct) -> Act {
        Act {
            id: 7,
            integration: new.integration,
            kind: new.kind,
            action: new.action,
            idempotency_key: new.key,
            open_key: new.open_key,
            request_hash: String::new(),
            request: new.request,
            subject_type: new.subject.as_ref().map(|s| s.0.clone()),
            subject_id: new.subject.map(|s| s.1),
            state: "pending".to_string(),
            attempts: 0,
            result: None,
            error: None,
            error_class: None,
            actor: new.actor,
            caused_by: None,
            created_at: chrono::Utc::now(),
            sent_at: None,
            settled_at: None,
        }
    }

    #[test]
    fn each_act_s_request_gives_back_its_call() {
        let release = FoundRelease {
            indexer_flags: None,
            info_hash: None,
            guid: "https://indexer.example.org/guid/9af2921d9d47".to_string(),
            indexer_id: 17,
            indexer: Some("Indexer".to_string()),
            name: "Damsel.2024.1080p.WEB-DL".to_string(),
            protocol: Some("torrent".to_string()),
            quality: Some("WEBDL-1080p".to_string()),
            size: Some(5),
            age_days: None,
            published: None,
            seeders: None,
            leechers: None,
            grabs: None,
            languages: Vec::new(),
            group: None,
            edition: None,
            season: None,
            episodes: Vec::new(),
            full_season: false,
            formats: Vec::new(),
            score: None,
            approved: true,
            rejections: Vec::new(),
            temporarily_rejected: false,
        };
        let title = title_json(12, "movie", Some(763215), "Damsel", Some(2024));
        let grabbed = act_of(grab(
            "radarr",
            "Radarr",
            title.clone(),
            500,
            &release,
            "user:o",
            false,
        ));
        assert_eq!(
            grabbed.open_key.as_deref(),
            Some("grab:radarr:12:https://indexer.example.org/guid/9af2921d9d47:17")
        );
        assert_eq!(
            call_of(&grabbed),
            Some(ManagerAct::Grab {
                guid: release.guid.clone(),
                indexer_id: 17
            })
        );
        assert_eq!(label(&grabbed), "Grab of Damsel.2024.1080p.WEB-DL");
        for call in [
            ManagerAct::SearchMovies {
                movies: vec![501, 500],
            },
            ManagerAct::SearchEpisodes {
                episodes: vec![16846],
            },
            ManagerAct::SearchSeason {
                series: 7,
                season: 1,
            },
            ManagerAct::SearchSeries { series: 7 },
        ] {
            let searched = act_of(search(
                "sonarr",
                "Sonarr",
                &call,
                Searched::default(),
                "user:o",
            ));
            assert_eq!(call_of(&searched), Some(call.clone()));
        }
        assert_eq!(
            scope_key(
                "radarr",
                &ManagerAct::SearchMovies {
                    movies: vec![501, 500, 501]
                }
            ),
            "search:radarr:movies:500,501"
        );
        let file = ImportFile {
            path: "/downloads/x/a.mkv".to_string(),
            size: Some(9),
            title_id: Some(4806),
            episode_ids: vec![1, 2],
            season: Some(1),
            quality: Some(json!({"quality": {"id": 7}})),
            languages: json!([{"id": 1}]),
            release_group: Some("GRP".to_string()),
            download_id: Some("ABC".to_string()),
            indexer_flags: 1,
            release_type: Some("singleEpisode".to_string()),
            rejections: vec!["Not an upgrade".to_string()],
        };
        let download = DownloadRef {
            hash: "ABC",
            name: "a.release",
        };
        let imported = act_of(import(
            "radarr",
            "Radarr",
            None,
            download.clone(),
            std::slice::from_ref(&file),
            ImportMode::Copy,
            "user:o",
        ));
        assert_eq!(
            call_of(&imported),
            Some(ManagerAct::Import {
                files: vec![file],
                mode: ImportMode::Copy
            })
        );
        assert_eq!(imported.open_key.as_deref(), Some("import:radarr:ABC"));
        let removal = act_of(remove(
            "radarr", "Radarr", None, download, 1374604330, true, "user:o",
        ));
        assert_eq!(
            call_of(&removal),
            Some(ManagerAct::Remove {
                queue_id: 1374604330,
                blocklist: true
            })
        );
        assert_eq!(label(&removal), "Removal of a.release");
    }

    #[test]
    fn a_search_says_what_it_searched_for() {
        let call = ManagerAct::SearchEpisodes {
            episodes: vec![16846],
        };
        let of = |season: Option<i32>, episodes: Vec<i32>, titles: Vec<String>| {
            label(&act_of(search(
                "sonarr",
                "Sonarr",
                &call,
                Searched {
                    title: None,
                    season,
                    episodes,
                    titles,
                },
                "user:o",
            )))
        };
        assert_eq!(of(Some(1), vec![2], Vec::new()), "Search of S01E02");
        assert_eq!(of(Some(1), vec![2, 3], Vec::new()), "Search of 2 episodes");
        assert_eq!(of(Some(4), Vec::new(), Vec::new()), "Search of season 4");
        assert_eq!(of(None, Vec::new(), Vec::new()), "Search");
        assert_eq!(
            of(
                None,
                Vec::new(),
                vec!["Damsel".into(), "Shoresy S01E02".into()]
            ),
            "Search of 2 titles"
        );
    }
}
