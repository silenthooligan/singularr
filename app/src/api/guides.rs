//! The `/api/v1/guides` routes: the guide catalog as this process holds it, read.
//!
//! The rows and the items come from `singularr_core::guide::view` over the catalog in memory
//! (`guides::Guides`). The sources come from their rows: a pass that found nothing new still
//! moves `checkedAt`. Every text of a guide is data from outside: the pages draw it as text.
//!
//! Reads answer any caller with `read`. `POST /guides/check` asks what running a job asks: the
//! owner, or a key with `library`.
//!
//! The three reads of the catalog answer with a tag and `Cache-Control: private, no-cache`
//! ([`tagged`]). The rows and an item name the revision they are of.

use super::routes::{ApiPath, ApiQuery};
use super::state::AppState;
use crate::core::auth::Caller;
use crate::core::error::{AppError, AppResult};
use crate::core::http::Problem;
use crate::core::model::{Area, Need};
use crate::core::schema::ProblemDoc;
use crate::core::{outbox, runtime};
use crate::guides::{self, store};
use axum::extract::State;
use axum::http::{HeaderMap, HeaderValue, StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Extension, Json, Router};
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use singularr_core::guide::{App, Kind, text, view};
use std::collections::BTreeMap;
use utoipa::{OpenApi, ToSchema};

/// A license in two lines.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, ToSchema)]
#[schema(as = GuideLicense)]
pub struct LicenseView {
    /// Its first line: `MIT License`.
    pub name: Option<String>,
    /// Its copyright line: `Copyright (c) 2021 TRaSH`.
    pub copyright: Option<String>,
}

/// A source of the catalog and the revision the catalog is at.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, ToSchema)]
#[schema(as = GuideSource)]
#[serde(rename_all = "camelCase")]
pub struct SourceView {
    /// `trash`.
    pub id: String,
    /// `TRaSH Guides`.
    pub label: String,
    /// `github` or `folder`.
    #[schema(value_type = SourceKindDoc)]
    pub kind: String,
    /// A repository and a branch (`TRaSH-Guides/Guides@master`), or the folder.
    pub location: String,
    /// The repository's page. None for a folder.
    pub link: Option<String>,
    /// The commit the items are of. A folder: the SHA-256 of its listing. None before the
    /// first pass.
    pub revision: Option<String>,
    /// The commit's date.
    pub revised_at: Option<DateTime<Utc>>,
    /// The last pass that reached the source.
    pub checked_at: Option<DateTime<Utc>>,
    /// The last pass that added, changed or removed an item.
    pub changed_at: Option<DateTime<Utc>>,
    /// Why the last check failed, in one line of 160 characters at most.
    pub last_error: Option<String>,
    /// The keys of the guide's `metadata.json` this build does not know, as one line: an app,
    /// a kind. What they name is not read.
    pub unread: Option<String>,
    pub license: Option<LicenseView>,
}

/// The guide catalog: its sources and what it holds for each manager.
#[derive(Debug, Clone, PartialEq, Serialize, ToSchema)]
#[schema(as = Guides)]
#[serde(rename_all = "camelCase")]
pub struct GuidesView {
    pub sources: Vec<SourceView>,
    /// One entry for each manager: `radarr`, `sonarr`.
    #[schema(value_type = Vec<AppSummaryDoc>)]
    pub apps: Vec<view::AppSummary>,
    /// The id of the catalog's job: `singularr:guides`.
    pub job: String,
    /// The catalog is fetched: the download is on, or a folder is read in its place.
    pub download: bool,
    /// The caller may ask for a check now: the owner or a key with `library`, while the
    /// catalog is fetched.
    pub can_check: bool,
    /// Whether the caller may import formats and quality profiles into the saved policy.
    pub can_import: bool,
}

fn source_view(row: &store::SourceRow) -> SourceView {
    SourceView {
        id: row.id.clone(),
        label: row.label.clone(),
        kind: row.kind.clone(),
        location: row.location.clone(),
        link: guides::repository_of(&row.kind, &row.location)
            .map(|repository| format!("https://github.com/{repository}")),
        revision: row.revision.clone(),
        revised_at: row.revised_at,
        checked_at: row.checked_at,
        changed_at: row.changed_at,
        // The row keeps the whole reason. A page gets one line of it.
        last_error: row.last_error.as_deref().and_then(outbox::said),
        unread: row.unread.clone(),
        license: row.license.as_deref().map(|license| {
            let (name, copyright) = text::license_lines(license);
            LicenseView { name, copyright }
        }),
    }
}

/// The source as the configuration names it, before its first pass wrote its row. None where
/// a setting of the catalog's place does not hold: no place is named then.
fn configured_source(state: &AppState) -> Option<SourceView> {
    let config = &state.config.guides;
    if config.off {
        return None;
    }
    let (kind, location) = match config.reads_folder() {
        Some(folder) => ("folder", folder.to_string()),
        None => ("github", format!("{}@{}", config.repository, config.branch)),
    };
    Some(SourceView {
        id: guides::SOURCE.to_string(),
        label: guides::LABEL.to_string(),
        kind: kind.to_string(),
        link: guides::repository_of(kind, &location)
            .map(|repository| format!("https://github.com/{repository}")),
        location,
        revision: None,
        revised_at: None,
        checked_at: None,
        changed_at: None,
        last_error: None,
        unread: None,
        license: None,
    })
}

/// A read of the catalog as its answer: the body under its tag.
///
/// `no-cache`: a client keeps the answer and asks with the tag each time (`If-None-Match`). It
/// gets 304 while the body would be the same. `private`: the answer is the caller's. No cache
/// on the way keeps one, whatever the address ends with. An item's key is a guide's text.
///
/// The tag is cut from the SHA-256 of the body. The body names the catalog's revision. The
/// revision alone would be the tag of two different bodies: the source's last check moves while
/// the revision stays, a build with other readers words one revision another way.
fn tagged<T: Serialize>(headers: &HeaderMap, body: &T) -> AppResult<Response> {
    let body = serde_json::to_vec(body)
        .map_err(|e| AppError::Internal(format!("the answer could not be written: {e}")))?;
    let digest = Sha256::digest(&body);
    let tag = format!("\"{}\"", hex::encode(&digest[..12]));
    let etag = HeaderValue::from_str(&tag)
        .map_err(|e| AppError::Internal(format!("the tag could not be sent: {e}")))?;
    let cache = HeaderValue::from_static(CACHE);
    // A cache on the way may have marked the tag weak. It names the same body.
    let same = headers
        .get(header::IF_NONE_MATCH)
        .and_then(|v| v.to_str().ok())
        .is_some_and(|v| {
            v.split(',')
                .any(|t| t.trim().trim_start_matches("W/") == tag)
        });
    if same {
        return Ok((
            StatusCode::NOT_MODIFIED,
            [(header::ETAG, etag), (header::CACHE_CONTROL, cache)],
        )
            .into_response());
    }
    Ok((
        [
            (
                header::CONTENT_TYPE,
                HeaderValue::from_static("application/json"),
            ),
            (header::ETAG, etag),
            (header::CACHE_CONTROL, cache),
        ],
        body,
    )
        .into_response())
}

/// What a read of the catalog says of keeping its answer.
const CACHE: &str = "private, no-cache";

/// An answer of these routes that says nothing of keeping it is kept nowhere: a refusal, a
/// check's state.
async fn unkept(mut res: Response) -> Response {
    if !res.headers().contains_key(header::CACHE_CONTROL) {
        res.headers_mut()
            .insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    }
    res
}

/// The guide catalog: each source with its revision, its dates, its last failure and its
/// license; for each manager its score sets and how many rows each table has by status;
/// whether the catalog is fetched; whether the caller may ask for a check or import.
#[utoipa::path(get, path = "/api/v1/guides", tag = "guides",
    responses((status = 200, body = GuidesView),
        (status = 304, description = "The answer the caller's tag names still holds"),
        (status = 401, body = ProblemDoc)))]
async fn guides_one(
    State(state): State<AppState>,
    Extension(caller): Extension<Caller>,
    headers: HeaderMap,
) -> AppResult<Response> {
    let mut sources: Vec<SourceView> = store::sources(&state.pool)
        .await?
        .iter()
        .map(source_view)
        .collect();
    if sources.is_empty() {
        sources.extend(configured_source(&state));
    }
    // One answer to whether the catalog is fetched: the one the pass goes by.
    let download = guides::reads(&state.settings).fetches();
    tagged(
        &headers,
        &GuidesView {
            sources,
            apps: state.guides.current().tables.summary.clone(),
            job: guides::JOB.to_string(),
            download,
            can_check: caller.allows(Need::change(Area::Library, "jobs")) && download,
            can_import: caller.allows(Need::change(Area::Settings, "profiles"))
                && crate::policy::saved::origin(&state.settings)
                    == crate::policy::saved::Origin::Saved,
        },
    )
}

#[derive(Debug, Clone, Deserialize, utoipa::IntoParams)]
#[into_params(parameter_in = Query)]
pub struct ItemsQuery {
    /// The manager: `radarr` or `sonarr`.
    pub app: String,
    /// The table: `custom_format`, `quality_profile`, `size_table` or `naming`.
    pub kind: String,
}

fn app_of(word: &str) -> AppResult<App> {
    App::from_key(word)
        .ok_or_else(|| AppError::bad_request(format!("`{word}` is no manager: radarr or sonarr.")))
}

fn kind_of(word: &str) -> AppResult<Kind> {
    Kind::from_key(word)
        .ok_or_else(|| AppError::bad_request(format!("`{word}` is no kind of item.")))
}

/// The rows of one table of the catalog, in the guide's own order: the custom formats, the
/// quality profiles, the size tables or the naming templates of one manager. `revision` names
/// the catalog's revision the rows are of.
#[utoipa::path(get, path = "/api/v1/guides/items", tag = "guides", params(ItemsQuery),
    responses((status = 200, body = ItemsDoc),
        (status = 304, description = "The answer the caller's tag names still holds"),
        (status = 400, body = ProblemDoc), (status = 401, body = ProblemDoc)))]
async fn guides_items(
    State(state): State<AppState>,
    ApiQuery(q): ApiQuery<ItemsQuery>,
    headers: HeaderMap,
) -> AppResult<Response> {
    let app = app_of(&q.app)?;
    let kind = kind_of(&q.kind)?;
    let held = state.guides.current();
    match held
        .tables
        .answer(app, kind, held.revision.as_deref(), None)
    {
        Some(answer) => tagged(&headers, &answer),
        None => Err(AppError::bad_request(format!(
            "`{}` has no table.",
            kind.key()
        ))),
    }
}

/// One item of the catalog in full: a custom format (`GuideFormat`), a quality profile
/// (`GuideProfile`) or a size table (`GuideSize`), by the kind in the address. Its `links`
/// name the file at the catalog's revision. `revision` names that revision.
#[utoipa::path(get, path = "/api/v1/guides/items/{app}/{kind}/{key}", tag = "guides",
    params(("app" = String, Path, description = "The manager: radarr or sonarr"),
        ("kind" = String, Path, description = "custom_format, quality_profile or size_table"),
        ("key" = String, Path,
            description = "The item's key as its row gives it: one plain segment, a trash_id or the token of a file's path")),
    responses((status = 200, body = ItemDoc),
        (status = 304, description = "The answer the caller's tag names still holds"),
        (status = 400, body = ProblemDoc),
        (status = 404, body = ProblemDoc), (status = 401, body = ProblemDoc)))]
async fn guides_item(
    State(state): State<AppState>,
    ApiPath((app, kind, key)): ApiPath<(String, String, String)>,
    headers: HeaderMap,
) -> AppResult<Response> {
    let app = app_of(&app)?;
    let kind = kind_of(&kind)?;
    let held = state.guides.current();
    match view::answer_item(
        &held.catalog,
        app,
        kind,
        &key,
        held.base.as_deref(),
        held.revision.as_deref(),
    ) {
        Some(Some(item)) => tagged(&headers, &item),
        Some(None) => Err(AppError::not_found("The catalog has no such item.")),
        None => Err(AppError::bad_request(format!(
            "`{}` has no item to open.",
            kind.key()
        ))),
    }
}

/// A check asked for: the catalog's job and the run that makes the check.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[schema(as = GuideCheckStarted)]
pub struct CheckStarted {
    pub started: bool,
    /// The id of the catalog's job: `singularr:guides`.
    pub jobs: Vec<String>,
    /// The run. `GET /api/v1/guides/check/{run}` tells how it stands.
    pub run: i64,
}

/// One check of the catalog and how it stands.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[schema(as = GuideCheck)]
pub struct CheckView {
    /// The run. None: the catalog was never checked.
    pub run: Option<i64>,
    /// `queued` or `running`: the check is open. `done`, `failed`, `dead` or `cancelled`: it
    /// ended. None with no run.
    #[schema(value_type = Option<CheckStateDoc>)]
    pub state: Option<String>,
    /// What a check that ended well found, in one line.
    pub detail: Option<String>,
    /// Why a check failed, in one line of 160 characters at most.
    pub error: Option<String>,
}

fn check_view(run: Option<runtime::Run>) -> CheckView {
    match run {
        Some(run) => CheckView {
            run: Some(run.id),
            state: Some(run.now.state),
            detail: run.now.detail,
            error: run.now.error.as_deref().and_then(outbox::said),
        },
        None => CheckView {
            run: None,
            state: None,
            detail: None,
            error: None,
        },
    }
}

/// A request that starts nothing as things are now.
fn not_started(why: &str) -> Response {
    let mut p = Problem::new(StatusCode::CONFLICT, "singularr.conflict", "Not started");
    p.detail = Some(why.to_string());
    p.into_response()
}

/// Ask for a check now: the catalog's job is queued at once, then keeps its interval. Needs
/// what running a job needs: the owner, or a key whose `library` grant covers Singularr's `jobs`.
/// `run` names the run the check is. Nothing starts while the catalog is not fetched (the
/// download is off, the sync is off, a setting of its place does not hold), nor while a check is
/// queued or running: `GET /api/v1/guides/check` names that one.
#[utoipa::path(post, path = "/api/v1/guides/check", tag = "guides",
    responses((status = 202, body = CheckStarted), (status = 404, body = ProblemDoc),
        (status = 409, description = "`singularr.conflict`: a check is open, or the catalog is not fetched", body = ProblemDoc),
        (status = 403, body = ProblemDoc), (status = 401, body = ProblemDoc)))]
async fn guides_check(State(state): State<AppState>) -> AppResult<Response> {
    match guides::reads(&state.settings) {
        guides::Reads::Off => return Ok(not_started("The download is off.")),
        guides::Reads::SyncOff => return Ok(not_started("The sync is off.")),
        guides::Reads::Folder(_) | guides::Reads::Download => {}
    }
    Ok(match runtime::ask(&state.pool, guides::JOB).await? {
        runtime::Asked::Queued { id, .. } => (
            StatusCode::ACCEPTED,
            Json(CheckStarted {
                started: true,
                jobs: vec![guides::JOB.to_string()],
                run: id,
            }),
        )
            .into_response(),
        runtime::Asked::Waiting(_) | runtime::Asked::Running(_) => {
            not_started("A check is already running.")
        }
        runtime::Asked::Unknown => {
            return Err(AppError::not_found("No check of the catalog is scheduled."));
        }
    })
}

/// The check that is queued or running, else the last one. `run` is null while the catalog
/// was never checked.
#[utoipa::path(get, path = "/api/v1/guides/check", tag = "guides",
    responses((status = 200, body = CheckView), (status = 401, body = ProblemDoc)))]
async fn guides_check_now(State(state): State<AppState>) -> AppResult<Json<CheckView>> {
    Ok(Json(check_view(
        runtime::latest_run(&state.pool, guides::JOB).await?,
    )))
}

/// One check by its run, as `POST /api/v1/guides/check` named it.
#[utoipa::path(get, path = "/api/v1/guides/check/{run}", tag = "guides",
    params(("run" = i64, Path, description = "The run a check was started as")),
    responses((status = 200, body = CheckView), (status = 404, body = ProblemDoc),
        (status = 401, body = ProblemDoc)))]
async fn guides_check_one(
    State(state): State<AppState>,
    ApiPath(run): ApiPath<i64>,
) -> AppResult<Json<CheckView>> {
    match runtime::run_of(&state.pool, guides::JOB, run).await? {
        Some(run) => Ok(Json(check_view(Some(run)))),
        None => Err(AppError::not_found("The catalog has no such check.")),
    }
}

/// The guide routes, relative to `/api/v1`.
pub fn router() -> Router<AppState> {
    Router::new()
        .route("/guides", get(guides_one))
        .route("/guides/items", get(guides_items))
        .route("/guides/items/{app}/{kind}/{key}", get(guides_item))
        .route("/guides/check", post(guides_check).get(guides_check_now))
        .route("/guides/check/{run}", get(guides_check_one))
        .layer(axum::middleware::map_response(unkept))
}

// The OpenAPI descriptions of the core's views -----------------------------------------------
//
// `singularr-core` has no OpenAPI dependency. Its views are described here field for field.
// They are documentation only: the JSON on the wire is serialized from the core's types. The
// tests below hold the two to each other: every field the core serializes is described, every
// field described is serialized, each value is of the type and among the words its description
// names.

/// A manager.
#[derive(ToSchema)]
#[schema(as = GuideApp)]
#[serde(rename_all = "snake_case")]
#[allow(dead_code)]
pub enum AppDoc {
    Radarr,
    Sonarr,
}

/// A table of the catalog.
#[derive(ToSchema)]
#[schema(as = GuideTableKind)]
#[serde(rename_all = "snake_case")]
#[allow(dead_code)]
pub enum TableKindDoc {
    CustomFormat,
    QualityProfile,
    SizeTable,
    Naming,
}

/// What an item is to the person who reads the catalog. `refused`: its file does not read as
/// its kind.
#[derive(ToSchema)]
#[schema(as = GuideStatus)]
#[serde(rename_all = "snake_case")]
#[allow(dead_code)]
pub enum StatusDoc {
    Available,
    Refused,
}

/// What a specification tests.
#[derive(ToSchema)]
#[schema(as = GuideSpecificationKind)]
#[serde(rename_all = "snake_case")]
#[allow(dead_code)]
pub enum SpecKindDoc {
    ReleaseTitle,
    ReleaseGroup,
    Edition,
    Source,
    Resolution,
    QualityModifier,
    IndexerFlag,
    ReleaseType,
    Language,
    Size,
    Year,
}

/// How a profile comes to use a format. `profile`: the profile's own file names the format.
/// `group`: a group that holds the format names the profile.
#[derive(ToSchema)]
#[schema(as = GuideVia)]
#[serde(rename_all = "snake_case")]
#[allow(dead_code)]
pub enum ViaDoc {
    Profile,
    Group,
}

/// What an address of the guide leads to. `source`: the file at the catalog's revision.
/// `guide`: the guide's page. `tests`: the guide's page of test cases for the patterns.
#[derive(ToSchema)]
#[schema(as = GuideLinkKind)]
#[serde(rename_all = "snake_case")]
#[allow(dead_code)]
pub enum LinkKindDoc {
    Source,
    Guide,
    Tests,
}

/// What a naming template names.
#[derive(ToSchema)]
#[schema(as = GuideNameKind)]
#[serde(rename_all = "snake_case")]
#[allow(dead_code)]
pub enum NameKindDoc {
    MovieFolder,
    MovieFile,
    SeriesFolder,
    SeasonFolder,
    EpisodeFile,
    DailyEpisodeFile,
    AnimeEpisodeFile,
}

/// Where a source is read from.
#[derive(ToSchema)]
#[schema(as = GuideSourceKind)]
#[serde(rename_all = "snake_case")]
#[allow(dead_code)]
pub enum SourceKindDoc {
    Github,
    Folder,
}

/// How a check stands. `queued` and `running`: it is open.
#[derive(ToSchema)]
#[schema(as = GuideCheckState)]
#[serde(rename_all = "snake_case")]
#[allow(dead_code)]
pub enum CheckStateDoc {
    Queued,
    Running,
    Done,
    Failed,
    Dead,
    Cancelled,
}

/// The kind of a custom format in full.
#[derive(ToSchema)]
#[schema(as = GuideFormatKind)]
#[serde(rename_all = "snake_case")]
#[allow(dead_code)]
pub enum FormatKindDoc {
    CustomFormat,
}

/// The kind of a quality profile in full.
#[derive(ToSchema)]
#[schema(as = GuideProfileKind)]
#[serde(rename_all = "snake_case")]
#[allow(dead_code)]
pub enum ProfileKindDoc {
    QualityProfile,
}

/// The kind of a size table in full.
#[derive(ToSchema)]
#[schema(as = GuideSizeKind)]
#[serde(rename_all = "snake_case")]
#[allow(dead_code)]
pub enum SizeKindDoc {
    SizeTable,
}

/// One row of a table, in the shape of the kind asked for.
#[derive(ToSchema)]
#[schema(as = GuideRow)]
#[serde(untagged)]
#[allow(dead_code)]
pub enum RowDoc {
    Format(FormatRowDoc),
    Profile(ProfileRowDoc),
    Size(SizeRowDoc),
    Naming(NamingRowDoc),
}

/// The rows of one table.
#[derive(ToSchema)]
#[schema(as = GuideItems)]
#[allow(dead_code)]
pub struct ItemsDoc {
    pub items: Vec<RowDoc>,
    /// How many rows the table has.
    pub total: usize,
    /// The catalog's revision the rows are of. None before the first check.
    pub revision: Option<String>,
}

/// One item in full.
#[derive(ToSchema)]
#[schema(as = GuideItem)]
#[serde(untagged)]
#[allow(dead_code)]
pub enum ItemDoc {
    Format(FormatDoc),
    Profile(ProfileDoc),
    Size(SizeDoc),
}

/// The catalog of one manager in numbers.
#[derive(ToSchema)]
#[schema(as = GuideAppSummary)]
#[serde(rename_all = "camelCase")]
#[allow(dead_code)]
pub struct AppSummaryDoc {
    pub app: AppDoc,
    /// The score sets its custom formats name: `default` first.
    pub score_sets: Vec<String>,
    /// One count for each table.
    pub kinds: Vec<KindCountDoc>,
}

/// How many rows a table has, by status.
#[derive(ToSchema)]
#[schema(as = GuideKindCount)]
#[serde(rename_all = "camelCase")]
#[allow(dead_code)]
pub struct KindCountDoc {
    pub kind: TableKindDoc,
    pub rows: usize,
    pub available: usize,
    pub refused: usize,
}

/// A custom format as a row.
#[derive(ToSchema)]
#[schema(as = GuideFormatRow)]
#[serde(rename_all = "camelCase")]
#[allow(dead_code)]
pub struct FormatRowDoc {
    /// Its `trash_id`. A file without one that reads: the token of its path, a tilde and
    /// twenty hexadecimal digits. One plain segment of an address either way.
    pub key: String,
    pub name: String,
    /// The file's path in the guide. Of a file whose name is not read: the path with each
    /// character nobody sees written out, 1,024 characters at most.
    pub path: String,
    /// The first sentence of the guide's description.
    pub summary: Option<String>,
    /// The names of the format groups that hold it, by name.
    pub groups: Vec<String>,
    /// The guide's points by score set.
    pub scores: BTreeMap<String, i64>,
    /// How many of the guide's quality profiles use it: by their own file, or through a group
    /// that holds it.
    pub profiles: usize,
    pub specifications: usize,
    pub status: StatusDoc,
    /// The reason a refused file does not read, in a few words: `Missing field`.
    pub problem: Option<String>,
    /// What stands behind those words: a place in the file, a value, a bound.
    pub problem_detail: Option<String>,
}

/// One specification of a custom format.
#[derive(ToSchema)]
#[schema(as = GuideSpecification)]
#[serde(rename_all = "camelCase")]
#[allow(dead_code)]
pub struct SpecificationDoc {
    pub name: String,
    pub kind: SpecKindDoc,
    /// Among the specifications of one kind every required one must hold.
    pub required: bool,
    /// The answer of the test is turned around first.
    pub negate: bool,
    /// A pattern as the guide writes it, a control character in it by its escape, or the
    /// name of the manager's number.
    pub value: String,
}

/// The points of one score set.
#[derive(ToSchema)]
#[schema(as = GuideScore)]
#[allow(dead_code)]
pub struct ScoreDoc {
    pub set: String,
    pub points: i64,
}

/// A format's place in a group that holds it.
#[derive(ToSchema)]
#[schema(as = GuideGroup)]
#[serde(rename_all = "camelCase")]
#[allow(dead_code)]
pub struct GroupDoc {
    pub key: String,
    pub name: String,
    pub description: Option<String>,
    /// The guide switches the group on for the profiles it names.
    pub default: bool,
    /// The format goes with the group. Unset, it is a choice within the group.
    pub required: bool,
    /// For a choice: whether the guide picks it.
    pub picked: Option<bool>,
    /// How many formats the group holds.
    pub members: usize,
    /// How many profiles the group names.
    pub profiles: usize,
}

/// A profile that uses a format.
#[derive(ToSchema)]
#[schema(as = GuideProfileUse)]
#[allow(dead_code)]
pub struct ProfileUseDoc {
    pub key: String,
    pub name: String,
    pub via: ViaDoc,
}

/// An item by its key and name.
#[derive(ToSchema)]
#[schema(as = GuideItemRef)]
#[allow(dead_code)]
pub struct ItemRefDoc {
    pub key: String,
    pub name: String,
}

/// An address of the guide.
#[derive(ToSchema)]
#[schema(as = GuideLink)]
#[allow(dead_code)]
pub struct LinkDoc {
    pub kind: LinkKindDoc,
    pub url: String,
    /// A page may open it: `https` on github.com, trash-guides.info or regex101.com. Any
    /// other address is shown as text.
    pub open: bool,
}

/// A custom format in full.
#[derive(ToSchema)]
#[schema(as = GuideFormat)]
#[serde(rename_all = "camelCase")]
#[allow(dead_code)]
pub struct FormatDoc {
    pub kind: FormatKindDoc,
    pub key: String,
    pub name: String,
    /// The file's path in the guide.
    pub path: String,
    /// The git blob id of the file's bytes. None: no text of the file is held.
    pub blob: Option<String>,
    /// The line the guide's description opens with.
    pub title: Option<String>,
    /// The guide's description as plain text.
    pub description: Option<String>,
    pub specifications: Vec<SpecificationDoc>,
    /// `default` first.
    pub scores: Vec<ScoreDoc>,
    pub groups: Vec<GroupDoc>,
    pub profiles: Vec<ProfileUseDoc>,
    /// The formats a profile may not score beside this one.
    pub excludes: Vec<ItemRefDoc>,
    /// The manager writes the format's name into file names.
    pub in_file_names: bool,
    pub links: Vec<LinkDoc>,
    pub status: StatusDoc,
    /// The reason a refused file does not read, in a few words: `Missing field`.
    pub problem: Option<String>,
    /// What stands behind those words: a place in the file, a value, a bound.
    pub problem_detail: Option<String>,
    /// The catalog's revision the item is of.
    pub revision: Option<String>,
}

/// A quality profile as a row.
#[derive(ToSchema)]
#[schema(as = GuideProfileRow)]
#[serde(rename_all = "camelCase")]
#[allow(dead_code)]
pub struct ProfileRowDoc {
    pub key: String,
    pub name: String,
    /// The file's path in the guide.
    pub path: String,
    /// The guide's group of profiles it is in: `Standard`, `Anime`, `SQP`.
    pub group: Option<String>,
    /// The steps it allows, the best first.
    pub ladder: Vec<String>,
    /// The score set its formats' points come from.
    pub score_set: String,
    /// How many custom formats its own file names.
    pub formats: usize,
    pub status: StatusDoc,
    /// The reason a refused file does not read, in a few words: `Missing field`.
    pub problem: Option<String>,
    /// What stands behind those words: a place in the file, a value, a bound.
    pub problem_detail: Option<String>,
}

/// One step of a profile.
#[derive(ToSchema)]
#[schema(as = GuideStep)]
#[allow(dead_code)]
pub struct StepDoc {
    pub name: String,
    pub allowed: bool,
    /// The qualities merged into the step. Empty: the step is the quality of its name.
    pub members: Vec<String>,
}

/// A custom format a profile names.
#[derive(ToSchema)]
#[schema(as = GuideFormatUse)]
#[allow(dead_code)]
pub struct FormatUseDoc {
    pub key: String,
    /// The name the profile's file writes.
    pub name: String,
    /// Its points in the profile's score set.
    pub points: Option<i64>,
    /// The catalog has a format of this key.
    pub known: bool,
}

/// A format group that names a profile.
#[derive(ToSchema)]
#[schema(as = GuideGroupUse)]
#[allow(dead_code)]
pub struct GroupUseDoc {
    pub key: String,
    pub name: String,
    pub default: bool,
    pub members: usize,
}

/// The size table a profile suggests.
#[derive(ToSchema)]
#[schema(as = GuideSizeTableUse)]
#[allow(dead_code)]
pub struct SizeTableUseDoc {
    pub key: String,
    /// The table's name in the catalog.
    pub name: Option<String>,
}

/// A quality profile in full.
#[derive(ToSchema)]
#[schema(as = GuideProfile)]
#[serde(rename_all = "camelCase")]
#[allow(dead_code)]
pub struct ProfileDoc {
    pub kind: ProfileKindDoc,
    pub key: String,
    pub name: String,
    pub path: String,
    pub blob: Option<String>,
    pub description: Option<String>,
    pub group: Option<String>,
    pub score_set: String,
    pub upgrade_allowed: bool,
    /// The step at which upgrades stop.
    pub cutoff: String,
    pub min_format_score: i64,
    pub cutoff_format_score: i64,
    pub min_upgrade_format_score: i64,
    /// Radarr: `Original`, `Any` or a language's name.
    pub language: Option<String>,
    /// Every step, the best first.
    pub steps: Vec<StepDoc>,
    pub formats: Vec<FormatUseDoc>,
    pub groups: Vec<GroupUseDoc>,
    pub size_table: Option<SizeTableUseDoc>,
    pub links: Vec<LinkDoc>,
    pub status: StatusDoc,
    /// The reason a refused file does not read, in a few words: `Missing field`.
    pub problem: Option<String>,
    /// What stands behind those words: a place in the file, a value, a bound.
    pub problem_detail: Option<String>,
    /// The catalog's revision the item is of.
    pub revision: Option<String>,
}

/// A size table as a row.
#[derive(ToSchema)]
#[schema(as = GuideSizeRow)]
#[serde(rename_all = "camelCase")]
#[allow(dead_code)]
pub struct SizeRowDoc {
    pub key: String,
    /// The guide's word for what the table is for: `movie`, `series`, `anime`.
    pub name: String,
    /// The file's path in the guide.
    pub path: String,
    pub qualities: usize,
    pub status: StatusDoc,
    /// The reason a refused file does not read, in a few words: `Missing field`.
    pub problem: Option<String>,
    /// What stands behind those words: a place in the file, a value, a bound.
    pub problem_detail: Option<String>,
}

/// The sizes of one quality.
#[derive(ToSchema)]
#[schema(as = GuideQualitySize)]
#[serde(rename_all = "camelCase")]
#[allow(dead_code)]
pub struct QualitySizeDoc {
    pub quality: String,
    /// Megabytes per minute of runtime, as the guide writes them.
    pub min: f64,
    pub preferred: f64,
    pub max: f64,
    /// The two bounds in gigabytes per hour.
    pub min_gb_per_hour: f64,
    pub max_gb_per_hour: f64,
}

/// A size table in full.
#[derive(ToSchema)]
#[schema(as = GuideSize)]
#[serde(rename_all = "camelCase")]
#[allow(dead_code)]
pub struct SizeDoc {
    pub kind: SizeKindDoc,
    pub key: String,
    pub name: String,
    pub path: String,
    pub blob: Option<String>,
    pub qualities: Vec<QualitySizeDoc>,
    pub links: Vec<LinkDoc>,
    pub status: StatusDoc,
    /// The reason a refused file does not read, in a few words: `Missing field`.
    pub problem: Option<String>,
    /// What stands behind those words: a place in the file, a value, a bound.
    pub problem_detail: Option<String>,
    /// The catalog's revision the item is of.
    pub revision: Option<String>,
}

/// One naming template as a row.
#[derive(ToSchema)]
#[schema(as = GuideNamingRow)]
#[serde(rename_all = "camelCase")]
#[allow(dead_code)]
pub struct NamingRowDoc {
    /// The key of the naming file the template is in.
    pub key: String,
    /// The naming file's name: what a row of a file that does not read is shown by.
    pub name: String,
    /// The naming file's path in the guide.
    pub path: String,
    /// None for a file that does not read.
    pub name_kind: Option<NameKindDoc>,
    /// The guide's key for the variant: `default`, `plex-imdb`. Empty for a file that does not
    /// read.
    pub scheme: String,
    /// The template in Singularr's tokens.
    pub template: String,
    /// The manager's tokens that have none here.
    pub left_out: Vec<String>,
    /// The template as the guide writes it, in the manager's tokens.
    pub written: String,
    pub status: StatusDoc,
    /// The reason a refused file does not read, in a few words: `Missing field`.
    pub problem: Option<String>,
    /// What stands behind those words: a place in the file, a value, a bound.
    pub problem_detail: Option<String>,
}

#[derive(OpenApi)]
#[openapi(
    paths(guides_one, guides_items, guides_item, guides_check, guides_check_now, guides_check_one),
    components(schemas(
        GuidesView, SourceView, LicenseView, CheckStarted, CheckView, ItemsDoc, RowDoc, ItemDoc,
        AppSummaryDoc, KindCountDoc, FormatRowDoc, ProfileRowDoc, SizeRowDoc, NamingRowDoc,
        FormatDoc, ProfileDoc, SizeDoc, SpecificationDoc, ScoreDoc, GroupDoc, ProfileUseDoc,
        ItemRefDoc, LinkDoc, StepDoc, FormatUseDoc, GroupUseDoc, SizeTableUseDoc, QualitySizeDoc,
        AppDoc, TableKindDoc, StatusDoc, SpecKindDoc, ViaDoc, LinkKindDoc, NameKindDoc,
        SourceKindDoc, CheckStateDoc, FormatKindDoc, ProfileKindDoc, SizeKindDoc
    )),
    tags((name = "guides", description = "The guide catalog: what a guide publishes for the managers, fetched whole and read"))
)]
struct GuidesDoc;

/// The guide routes' part of the OpenAPI document.
pub fn openapi() -> utoipa::openapi::OpenApi {
    GuidesDoc::openapi()
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::{Value, json};
    use singularr_core::guide::catalog::{Catalog, Entry};
    use singularr_core::guide::item::{NameKind, Test};
    use singularr_core::guide::layout::{self, Limits};
    use std::collections::{BTreeMap, BTreeSet};
    use std::path::{Path, PathBuf};

    /// The repository's root.
    fn root() -> PathBuf {
        Path::new(env!("CARGO_MANIFEST_DIR")).join("..")
    }

    /// A file of the pinned copy under `third_party/trash-guides`.
    fn pinned(path: &str) -> String {
        std::fs::read_to_string(root().join("third_party/trash-guides").join(path)).expect(path)
    }

    /// The folders of the four tables.
    const FOLDERS: [&str; 4] = ["/cf/", "/quality-profiles/", "/quality-size/", "/naming/"];

    /// The catalog of the pinned copy. `broken` reads the first file of each table of each
    /// manager as a text that was cut off: one refused item of every shape.
    fn catalog_of(broken: bool) -> Catalog {
        let limits = Limits::DEFAULT;
        let listing = layout::github_tree(pinned("listing.json").as_bytes()).unwrap();
        let metadata = layout::metadata(pinned(layout::METADATA).as_bytes(), &limits).unwrap();
        let selection = layout::wanted(&metadata, &listing, &limits).unwrap();
        assert!(selection.unread.is_empty());
        let mut cut: BTreeSet<String> = BTreeSet::new();
        if broken {
            for app in App::ALL {
                for folder in FOLDERS {
                    let first = selection
                        .files
                        .iter()
                        .find(|file| file.app == Some(app) && file.path.contains(folder))
                        .unwrap_or_else(|| panic!("no file of {} under {folder}", app.key()));
                    cut.insert(first.path.clone());
                }
            }
        }
        Catalog::build(
            selection
                .files
                .iter()
                .filter_map(|file| {
                    let text = match cut.contains(&file.path) {
                        true => "{".to_string(),
                        false => pinned(&file.path),
                    };
                    Entry::read(file, text.as_bytes())
                })
                .collect(),
        )
    }

    fn catalog() -> Catalog {
        catalog_of(false)
    }

    /// The descriptions by name.
    fn schemas() -> Value {
        serde_json::to_value(openapi()).unwrap()["components"]["schemas"].take()
    }

    /// The schema a description stands for where a value is there: a reference followed, the
    /// schema of the value for one that may be none.
    fn resolved<'a>(schema: &'a Value, schemas: &'a Value) -> &'a Value {
        if let Some(reference) = schema["$ref"].as_str() {
            let name = reference.rsplit('/').next().unwrap_or_default();
            return &schemas[name];
        }
        for key in ["oneOf", "anyOf", "allOf"] {
            if let Some(list) = schema[key].as_array() {
                let some: Vec<&Value> = list.iter().filter(|s| s["type"] != "null").collect();
                if let [one] = some.as_slice() {
                    return resolved(one, schemas);
                }
            }
        }
        schema
    }

    /// A description lets its value be none.
    fn may_be_none(schema: &Value) -> bool {
        match &schema["type"] {
            Value::String(kind) => kind == "null",
            Value::Array(kinds) => kinds.iter().any(|kind| kind == "null"),
            _ => ["oneOf", "anyOf"].iter().any(|key| {
                schema[*key]
                    .as_array()
                    .is_some_and(|list| list.iter().any(may_be_none))
            }),
        }
    }

    /// The type a description names, `null` aside.
    fn type_of(schema: &Value) -> Option<&str> {
        match &schema["type"] {
            Value::String(kind) => Some(kind.as_str()),
            Value::Array(kinds) => kinds
                .iter()
                .filter_map(Value::as_str)
                .find(|kind| *kind != "null"),
            _ => None,
        }
    }

    /// A value and its description hold each other, at any depth: every key the value has is a
    /// property, every property is a key of the value, the value is of the type named and among
    /// the words listed, a value that is none is described as one that may be.
    fn described(value: &Value, schema: &Value, schemas: &Value, at: &str) {
        if value.is_null() {
            assert!(
                may_be_none(schema),
                "{at} is none and its description does not let it be: {schema}"
            );
            return;
        }
        let schema = resolved(schema, schemas);
        if let Some(words) = schema["enum"].as_array() {
            assert!(
                words.contains(value),
                "{at} is {value}, a word its description lacks: {schema}"
            );
            return;
        }
        let named = type_of(schema);
        match value {
            Value::Object(map) => {
                assert_eq!(named, Some("object"), "{at} is an object: {schema}");
                match schema["properties"].as_object() {
                    Some(properties) => {
                        for (key, value) in map {
                            let Some(property) = properties.get(key) else {
                                panic!("{at}.{key} is serialized and not described");
                            };
                            described(value, property, schemas, &format!("{at}.{key}"));
                        }
                        for key in properties.keys() {
                            assert!(
                                map.contains_key(key),
                                "{at}.{key} is described and not serialized"
                            );
                        }
                    }
                    // A map by name: the points by score set.
                    None => {
                        let Some(each) = schema.get("additionalProperties") else {
                            panic!("{at} is a map and is not described as one: {schema}");
                        };
                        for (key, value) in map {
                            described(value, each, schemas, &format!("{at}.{key}"));
                        }
                    }
                }
            }
            Value::Array(items) => {
                assert_eq!(named, Some("array"), "{at} is a list: {schema}");
                for (n, item) in items.iter().enumerate() {
                    described(item, &schema["items"], schemas, &format!("{at}[{n}]"));
                }
            }
            Value::String(_) => assert_eq!(named, Some("string"), "{at} is a text: {schema}"),
            Value::Bool(_) => assert_eq!(named, Some("boolean"), "{at} is a flag: {schema}"),
            Value::Number(number) => match named {
                Some("integer") => assert!(
                    number.is_i64() || number.is_u64(),
                    "{at} is {number} and described as a whole number"
                ),
                Some("number") => {}
                _ => panic!("{at} is a number: {schema}"),
            },
            Value::Null => {}
        }
    }

    /// The names a description that is one of several shapes refers to.
    fn shapes(schema: &Value) -> Vec<String> {
        schema["oneOf"]
            .as_array()
            .map(|list| {
                list.iter()
                    .filter_map(|shape| shape["$ref"].as_str())
                    .map(|reference| reference.rsplit('/').next().unwrap_or_default().to_string())
                    .collect()
            })
            .unwrap_or_default()
    }

    /// The table of each kind: the description of its rows, the description of its item.
    const TABLES: [(Kind, &str, Option<&str>); 4] = [
        (Kind::CustomFormat, "GuideFormatRow", Some("GuideFormat")),
        (
            Kind::QualityProfile,
            "GuideProfileRow",
            Some("GuideProfile"),
        ),
        (Kind::SizeTable, "GuideSizeRow", Some("GuideSize")),
        (Kind::Naming, "GuideNamingRow", None),
    ];

    /// The OpenAPI descriptions of the core's views are written by hand. This holds the two to
    /// each other in both directions: over every row and item of the pinned copy, then over a
    /// catalog in which a file of each kind does not read.
    #[test]
    fn the_descriptions_and_the_core_s_answers_hold_each_other() {
        let schemas = schemas();
        let revision = Some("abc");
        let base = Some("https://github.com/TRaSH-Guides/Guides/blob/abc/");
        let mut refused = 0;
        for catalog in [catalog(), catalog_of(true)] {
            let tables = view::Tables::of(&catalog);
            for summary in &tables.summary {
                let value = serde_json::to_value(summary).unwrap();
                described(
                    &value,
                    &schemas["GuideAppSummary"],
                    &schemas,
                    "GuideAppSummary",
                );
            }
            for app in App::ALL {
                for (kind, row, item) in TABLES {
                    let at = format!("{} {}", app.key(), kind.key());
                    let answer = tables.answer(app, kind, revision, None).unwrap();
                    let rows = answer["items"].as_array().unwrap().clone();
                    assert!(!rows.is_empty(), "{at} has no row");
                    assert_eq!(answer["total"], rows.len(), "{at}");
                    // The answer as a whole: its rows are held one by one below.
                    let mut envelope = answer.clone();
                    envelope["items"] = json!([]);
                    described(&envelope, &schemas["GuideItems"], &schemas, &at);
                    for (n, value) in rows.iter().enumerate() {
                        described(value, &schemas[row], &schemas, &format!("{at} row {n}"));
                        refused += usize::from(value["status"] == "refused");
                        let key = value["key"].as_str().unwrap();
                        let opened = view::answer_item(&catalog, app, kind, key, base, revision);
                        match item {
                            Some(item) => {
                                let value = opened.unwrap().expect(key);
                                described(
                                    &value,
                                    &schemas[item],
                                    &schemas,
                                    &format!("{at} item {key}"),
                                );
                            }
                            None => assert!(opened.is_none(), "{at} opens no item"),
                        }
                    }
                }
            }
        }
        // A file of each table of each manager did not read in the second catalog.
        assert_eq!(refused, 8);
        // The rows of an answer are one of the four row shapes, an item one of the three.
        assert_eq!(
            schemas["GuideItems"]["properties"]["items"]["items"]["$ref"],
            "#/components/schemas/GuideRow"
        );
        assert_eq!(
            shapes(&schemas["GuideRow"]),
            TABLES.map(|(_, row, _)| row.to_string())
        );
        assert_eq!(
            shapes(&schemas["GuideItem"]),
            ["GuideFormat", "GuideProfile", "GuideSize"]
        );
    }

    /// The fixed words of an answer are listed in its description. Where the core lists them
    /// too, the two lists are one.
    #[test]
    fn the_fixed_words_of_the_descriptions_are_the_core_s() {
        let schemas = schemas();
        let words = |name: &str| -> BTreeSet<String> {
            schemas[name]["enum"]
                .as_array()
                .unwrap_or_else(|| panic!("{name} lists no words"))
                .iter()
                .map(|word| word.as_str().expect("a word").to_string())
                .collect()
        };
        let set = |list: &[&str]| -> BTreeSet<String> {
            list.iter().map(|word| (*word).to_string()).collect()
        };
        let said = |value: Value| value.as_str().expect("a word").to_string();
        assert_eq!(words("GuideApp"), set(&App::ALL.map(App::key)));
        assert_eq!(words("GuideTableKind"), set(&view::TABLES.map(Kind::key)));
        assert_eq!(
            words("GuideStatus"),
            [view::Status::Available, view::Status::Refused]
                .iter()
                .map(|status| said(serde_json::to_value(status).unwrap()))
                .collect()
        );
        assert_eq!(words("GuideFormatKind"), set(&[Kind::CustomFormat.key()]));
        assert_eq!(
            words("GuideProfileKind"),
            set(&[Kind::QualityProfile.key()])
        );
        assert_eq!(words("GuideSizeKind"), set(&[Kind::SizeTable.key()]));
        assert_eq!(words("GuideVia"), set(&["profile", "group"]));
        assert_eq!(words("GuideLinkKind"), set(&["source", "guide", "tests"]));
        assert_eq!(words("GuideSourceKind"), set(&["github", "folder"]));
        assert_eq!(
            words("GuideCheckState"),
            set(&["queued", "running", "done", "failed", "dead", "cancelled"])
        );
        // One of each kind of test and of each kind of name. A kind added to the core does
        // not compile below until it is listed here.
        let tests = [
            Test::ReleaseTitle(String::new()),
            Test::ReleaseGroup(String::new()),
            Test::Edition(String::new()),
            Test::Source(0),
            Test::Resolution(0),
            Test::QualityModifier(0),
            Test::IndexerFlag(0),
            Test::ReleaseType(0),
            Test::Language {
                value: 0,
                except: false,
            },
            Test::Size { min: 0.0, max: 0.0 },
            Test::Year { min: 0, max: 0 },
        ];
        for test in &tests {
            match test {
                Test::ReleaseTitle(_)
                | Test::ReleaseGroup(_)
                | Test::Edition(_)
                | Test::Source(_)
                | Test::Resolution(_)
                | Test::QualityModifier(_)
                | Test::IndexerFlag(_)
                | Test::ReleaseType(_)
                | Test::Language { .. }
                | Test::Size { .. }
                | Test::Year { .. } => {}
            }
        }
        assert_eq!(
            words("GuideSpecificationKind"),
            tests.iter().map(|test| test.kind().to_string()).collect()
        );
        let names = [
            NameKind::MovieFolder,
            NameKind::MovieFile,
            NameKind::SeriesFolder,
            NameKind::SeasonFolder,
            NameKind::EpisodeFile,
            NameKind::DailyEpisodeFile,
            NameKind::AnimeEpisodeFile,
        ];
        for name in names {
            match name {
                NameKind::MovieFolder
                | NameKind::MovieFile
                | NameKind::SeriesFolder
                | NameKind::SeasonFolder
                | NameKind::EpisodeFile
                | NameKind::DailyEpisodeFile
                | NameKind::AnimeEpisodeFile => {}
            }
        }
        assert_eq!(
            words("GuideNameKind"),
            names.iter().map(|name| name.key().to_string()).collect()
        );
    }

    /// The demo's sample (`web/data/guides.json`) holds each route's answer. Its reduced copy
    /// has one record of each shape. A table of the copy is what the route answers for it with
    /// its rows cut to the first, the count of all rows kept. Both files are written by the
    /// example `guide_sample` of singularr-core, through the functions the routes answer with.
    #[test]
    fn the_sample_holds_what_the_read_routes_answer() {
        let sample: Value =
            serde_json::from_str(include_str!("../../tests/fixtures/contract_guides.json"))
                .unwrap();
        let catalog = catalog();
        let tables = view::Tables::of(&catalog);
        let source = &sample["guides"]["sources"][0];
        let revision = source["revision"].as_str();
        assert!(revision.is_some());
        let base = guides::base_of(
            source["kind"].as_str().unwrap(),
            source["location"].as_str().unwrap(),
            revision,
        );
        assert!(base.is_some());
        for app in App::ALL {
            // GET /guides/items: the first row of each table.
            let pages = sample["items"][app.key()].as_object().unwrap();
            assert_eq!(pages.len(), view::TABLES.len());
            for (kind, page) in pages {
                let at = format!("{} {kind}", app.key());
                let answer = tables
                    .answer(app, kind_of(kind).unwrap(), revision, Some(1))
                    .unwrap();
                assert_eq!(page, &answer, "{at}");
                assert_eq!(page["items"].as_array().unwrap().len(), 1, "{at}");
                let all = tables.answer(app, kind_of(kind).unwrap(), revision, None);
                assert_eq!(
                    page["total"],
                    all.unwrap()["items"].as_array().unwrap().len(),
                    "{at}"
                );
            }
            // GET /guides/items/{app}/{kind}/{key}: one item of each kind that opens.
            let items = sample["item"][app.key()].as_object().unwrap();
            assert_eq!(items.len(), 3);
            for (kind, by_key) in items {
                let by_key = by_key.as_object().unwrap();
                assert!(!by_key.is_empty(), "{} {kind} has no item", app.key());
                for (key, theirs) in by_key {
                    let ours = view::answer_item(
                        &catalog,
                        app,
                        kind_of(kind).unwrap(),
                        key,
                        base.as_deref(),
                        revision,
                    )
                    .unwrap();
                    assert_eq!(Some(theirs), ours.as_ref(), "{} {kind} {key}", app.key());
                    assert_eq!(theirs["revision"], source["revision"]);
                }
            }
        }
    }

    /// GET /guides of the sample. The source's row is the sample's own: a check that fetched
    /// the pinned commit. The view of that row is the sample's record.
    #[test]
    fn the_sample_s_source_is_what_the_route_answers() {
        let sample: Value =
            serde_json::from_str(include_str!("../../tests/fixtures/contract_guides.json"))
                .unwrap();
        let word = |value: &Value| value.as_str().expect("a text").to_string();
        let moment = |value: &Value| {
            DateTime::parse_from_rfc3339(value.as_str().expect("a date"))
                .expect("a date")
                .with_timezone(&Utc)
        };
        let theirs = &sample["guides"];
        let source = &theirs["sources"][0];
        let row = store::SourceRow {
            id: word(&source["id"]),
            label: word(&source["label"]),
            kind: word(&source["kind"]),
            location: word(&source["location"]),
            revision: Some(word(&source["revision"])),
            revised_at: Some(moment(&source["revisedAt"])),
            etag: None,
            license: Some(pinned(layout::LICENSE)),
            checked_at: Some(moment(&source["checkedAt"])),
            changed_at: Some(moment(&source["changedAt"])),
            last_error: None,
            failures: 0,
            failed_revision: None,
            failed_readers: None,
            readers: Some(guides::READERS),
            unread: None,
        };
        assert_eq!(
            (row.id.as_str(), row.label.as_str()),
            (guides::SOURCE, guides::LABEL)
        );
        let ours = serde_json::to_value(GuidesView {
            sources: vec![source_view(&row)],
            apps: view::Tables::of(&catalog()).summary,
            job: guides::JOB.to_string(),
            download: true,
            can_check: true,
            can_import: false,
        })
        .unwrap();
        assert_eq!(theirs, &ours);
        // The answer of the route is described as it is serialized, a check's too.
        let schemas = schemas();
        described(&ours, &schemas["Guides"], &schemas, "Guides");
        let started = serde_json::to_value(CheckStarted {
            started: true,
            jobs: vec![guides::JOB.to_string()],
            run: 7,
        })
        .unwrap();
        described(
            &started,
            &schemas["GuideCheckStarted"],
            &schemas,
            "GuideCheckStarted",
        );
        for check in [
            check_view(None),
            check_view(Some(runtime::Run {
                id: 7,
                now: runtime::Ended {
                    state: "failed".into(),
                    detail: None,
                    value: None,
                    error: Some("GitHub answered 503\nfor TRaSH-Guides/Guides".into()),
                    class: None,
                },
            })),
        ] {
            let value = serde_json::to_value(&check).unwrap();
            described(&value, &schemas["GuideCheck"], &schemas, "GuideCheck");
        }
    }

    // The page ---------------------------------------------------------------------------------
    //
    // No browser runs in the gate. These tests read the page's script as text. They hold what
    // a later edit would break without a word: the way markup is written, the names of the
    // fields read.

    /// The script of the Guides tab.
    fn page() -> String {
        let path = root().join("web/js/guides.js");
        std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("{}: {e}", path.display()))
    }

    /// The code of a script: comments, the text of strings and the text of templates are left
    /// out, each as one space. What a template computes (`${...}`) is code and stays.
    fn code_of(js: &str) -> String {
        /// Where the reader is: in code (with the count of braces open since its template's
        /// `${`), or in the text of a template.
        enum At {
            Code(usize),
            Template,
        }
        let chars: Vec<char> = js.chars().collect();
        let mut out = String::with_capacity(js.len());
        let mut stack = vec![At::Code(0)];
        let mut i = 0;
        while i < chars.len() {
            let c = chars[i];
            let next = chars.get(i + 1).copied();
            let nested = stack.len() > 1;
            match stack.last_mut().expect("the stack starts with code") {
                At::Template => match (c, next) {
                    ('\\', _) => i += 2,
                    ('$', Some('{')) => {
                        stack.push(At::Code(0));
                        out.push(' ');
                        i += 2;
                    }
                    ('`', _) => {
                        stack.pop();
                        out.push(' ');
                        i += 1;
                    }
                    _ => i += 1,
                },
                At::Code(depth) => match (c, next) {
                    ('/', Some('/')) => {
                        while i < chars.len() && chars[i] != '\n' {
                            i += 1;
                        }
                        out.push(' ');
                    }
                    ('/', Some('*')) => {
                        i += 2;
                        while i < chars.len()
                            && !(chars[i] == '*' && chars.get(i + 1) == Some(&'/'))
                        {
                            i += 1;
                        }
                        i += 2;
                        out.push(' ');
                    }
                    ('\'' | '"', _) => {
                        i += 1;
                        while i < chars.len() && chars[i] != c {
                            i += if chars[i] == '\\' { 2 } else { 1 };
                        }
                        i += 1;
                        out.push(' ');
                    }
                    ('`', _) => {
                        stack.push(At::Template);
                        out.push(' ');
                        i += 1;
                    }
                    ('{', _) => {
                        *depth += 1;
                        out.push(c);
                        i += 1;
                    }
                    ('}', _) if *depth == 0 && nested => {
                        stack.pop();
                        out.push(' ');
                        i += 1;
                    }
                    ('}', _) => {
                        *depth = depth.saturating_sub(1);
                        out.push(c);
                        i += 1;
                    }
                    _ => {
                        out.push(c);
                        i += 1;
                    }
                },
            }
        }
        assert_eq!(stack.len(), 1, "the script ends inside a template");
        out
    }

    /// Every name read after a dot in a script's code: `row.name`, `row?.name`. A spread
    /// (`...rows`) reads none.
    fn dotted(code: &str) -> BTreeSet<String> {
        let chars: Vec<char> = code.chars().collect();
        let mut names = BTreeSet::new();
        let start = |c: char| c.is_ascii_alphabetic() || c == '_' || c == '$';
        for i in 0..chars.len() {
            let after_dot = chars[i] == '.' && (i == 0 || chars[i - 1] != '.');
            if after_dot && chars.get(i + 1).copied().is_some_and(start) {
                names.insert(
                    chars[i + 1..]
                        .iter()
                        .take_while(|c| start(**c) || c.is_ascii_digit())
                        .collect(),
                );
            }
        }
        names
    }

    #[test]
    fn a_script_s_code_is_told_from_its_texts() {
        let code = code_of(
            "const a = row.name; // not.this\n/* nor.this */ const b = 'nor.that' + \"or.that\";\n\
             const c = html`<b class=\"x.y\">${row?.title} and ${list.map(x => `${x.key}.z`)}</b>`;\n\
             const d = { ...rest, e: 1.5 };",
        );
        assert_eq!(
            dotted(&code),
            ["key", "map", "name", "title"]
                .iter()
                .map(|name| (*name).to_string())
                .collect()
        );
    }

    /// Every text of a guide is data from outside. The page writes markup one way: through
    /// the escaping tag, as `String(html`...`)`. A plain text handed to `innerHTML` would be
    /// read as markup. A value put into `raw(...)` goes through `esc(...)`.
    #[test]
    fn the_page_writes_markup_through_the_escaping_tag_alone() {
        let js = page();
        let tagged = "String(html`";
        for sink in ["innerHTML", "outerHTML"] {
            for (at, _) in js.match_indices(sink) {
                let after = &js[at + sink.len()..];
                assert!(
                    after.starts_with(&format!(" = {tagged}")),
                    "{sink} takes another value than {tagged}...`): {}",
                    after.lines().next().unwrap_or_default()
                );
            }
        }
        assert!(js.contains(&format!("innerHTML = {tagged}")));
        for (at, _) in js.match_indices("insertAdjacentHTML") {
            let after = &js[at..];
            let value = after.split_once(',').map(|(_, value)| value.trim_start());
            assert!(
                value.is_some_and(|value| value.starts_with(tagged)),
                "insertAdjacentHTML takes another value than {tagged}...`)"
            );
        }
        for sink in [
            "document.write",
            "createContextualFragment",
            "DOMParser",
            "srcdoc",
            "eval(",
            "new Function",
        ] {
            assert!(!js.contains(sink), "the page uses {sink}");
        }
        // `raw(...)` marks its text as markup. Whatever a template in it computes is escaped.
        let mut seen = 0;
        for (at, _) in js.match_indices("raw(") {
            // Another name that ends the same way: `draw(`.
            if js[..at].ends_with(|c: char| c.is_ascii_alphanumeric() || c == '_') {
                continue;
            }
            let mut depth = 0usize;
            let end = js[at..]
                .char_indices()
                .find_map(|(n, c)| {
                    match c {
                        '(' => depth += 1,
                        ')' => depth -= 1,
                        _ => {}
                    }
                    (depth == 0 && c == ')').then_some(at + n)
                })
                .expect("raw( closes");
            let inside = &js[at..end];
            for (n, _) in inside.match_indices("${") {
                assert!(
                    inside[n..].starts_with("${esc("),
                    "raw(...) takes a value that is not escaped: {inside}"
                );
            }
            seen += 1;
        }
        assert!(seen > 0, "the scan found no raw(...)");
    }

    /// The names the page's own code, the house code and the browser go by: nothing of an
    /// answer.
    const HOUSE: &[&str] = &[
        "activeElement",
        "addEventListener",
        "api",
        "assign",
        "badge",
        "bulk",
        "callout",
        "cap",
        "close",
        "closest",
        "contains",
        "current",
        "data",
        "dataset",
        "date",
        "datetime",
        "drawer",
        "editable",
        "el",
        "empty",
        "failed",
        "fetchJson",
        "filter",
        "find",
        "focus",
        "fromCharCode",
        "fromEntries",
        "get",
        "guides",
        "hasOwn",
        "hash",
        "id",
        "includes",
        "innerHTML",
        "isConnected",
        "item",
        "join",
        "kv",
        "length",
        "live",
        "map",
        "matches",
        "num",
        "ok",
        "onclick",
        "plural",
        "replaceChildren",
        "review",
        "reviewGuides",
        "sample",
        "seg",
        "selectable",
        "send",
        "sets",
        "slice",
        "some",
        "split",
        "source",
        "startsWith",
        "stateDot",
        "table",
        "target",
        "then",
        "textContent",
        "toLocaleString",
        "toLowerCase",
        "toast",
        "unmark",
        "v",
    ];

    /// The page lists the fields it reads of each answer (`READS`, under the answer's name in
    /// the API description). Every name of the list is a property of that description. The
    /// test of the descriptions holds those to what the core serializes. Every name the
    /// script reads after a dot is in the list, or is one of the house's own (`HOUSE`). A
    /// field renamed in a view fails here. So does a name written wrong on the page.
    #[test]
    fn the_page_reads_fields_the_views_give() {
        let js = page();
        let (from, to) = ("/* reads:begin */", "/* reads:end */");
        let list = &js[js.find(from).expect(from)..js.find(to).expect(to)];
        let list = &list[list.find('{').expect("{")..=list.rfind('}').expect("}")];
        let reads: BTreeMap<String, Vec<String>> =
            serde_json::from_str(list).expect("READS is written as JSON");
        let schemas = schemas();
        let mut listed = BTreeSet::new();
        for (name, fields) in &reads {
            let properties = schemas[name]["properties"]
                .as_object()
                .unwrap_or_else(|| panic!("READS names {name}: the API describes no such answer"));
            for field in fields {
                assert!(
                    properties.contains_key(field),
                    "the page reads {name}.{field}: the answer has no such field"
                );
                listed.insert(field.clone());
            }
        }
        let read = dotted(&code_of(&js));
        let house: BTreeSet<String> = HOUSE.iter().map(|name| (*name).to_string()).collect();
        let unknown: Vec<&String> = read
            .iter()
            .filter(|name| !listed.contains(*name) && !house.contains(*name))
            .collect();
        assert!(
            unknown.is_empty(),
            "the page reads names that are in neither READS nor HOUSE: {unknown:?}"
        );
        let unread: Vec<&String> = listed.iter().filter(|name| !read.contains(*name)).collect();
        assert!(
            unread.is_empty(),
            "READS lists names the page never reads: {unread:?}"
        );
        let stale: Vec<&String> = house.iter().filter(|name| !read.contains(*name)).collect();
        assert!(
            stale.is_empty(),
            "HOUSE lists names the page never reads: {stale:?}"
        );
    }

    #[test]
    fn the_words_of_a_request_are_checked() {
        assert_eq!(app_of("radarr").unwrap(), App::Radarr);
        assert!(app_of("lidarr").is_err());
        assert!(app_of("").is_err());
        assert_eq!(kind_of("size_table").unwrap(), Kind::SizeTable);
        assert!(kind_of("custom_formats").is_err());
    }

    /// A read answers with its tag. The same tag sent back gets 304 and no body. Any other
    /// gets the body again.
    #[tokio::test]
    async fn a_read_answers_with_a_tag_and_a_304_to_the_same_tag() {
        let body = json!({"revision": "abc", "items": []});
        let first = tagged(&HeaderMap::new(), &body).unwrap();
        assert_eq!(first.status(), StatusCode::OK);
        assert_eq!(first.headers()[header::CACHE_CONTROL], "private, no-cache");
        assert_eq!(first.headers()[header::CONTENT_TYPE], "application/json");
        let tag = first.headers()[header::ETAG].clone();
        assert!(tag.to_str().unwrap().starts_with('"') && tag.len() == 26);
        let bytes = axum::body::to_bytes(first.into_body(), 1024).await.unwrap();
        assert_eq!(serde_json::from_slice::<Value>(&bytes).unwrap(), body);

        let weak = HeaderValue::from_str(&format!("W/{}", tag.to_str().unwrap())).unwrap();
        for sent in [tag.clone(), weak] {
            let mut headers = HeaderMap::new();
            headers.insert(header::IF_NONE_MATCH, sent);
            let again = tagged(&headers, &body).unwrap();
            assert_eq!(again.status(), StatusCode::NOT_MODIFIED);
            assert_eq!(again.headers()[header::ETAG], tag);
            assert_eq!(again.headers()[header::CACHE_CONTROL], "private, no-cache");
            let bytes = axum::body::to_bytes(again.into_body(), 1024).await.unwrap();
            assert!(bytes.is_empty());
        }
        // Another body, the old tag: the new body with its own tag.
        let mut headers = HeaderMap::new();
        headers.insert(header::IF_NONE_MATCH, tag.clone());
        let moved = tagged(&headers, &json!({"revision": "abd", "items": []})).unwrap();
        assert_eq!(moved.status(), StatusCode::OK);
        assert_ne!(moved.headers()[header::ETAG], tag);
    }

    #[test]
    fn a_source_shows_its_repository_and_its_license() {
        let row = store::SourceRow {
            id: "trash".into(),
            label: "TRaSH Guides".into(),
            kind: "github".into(),
            location: "TRaSH-Guides/Guides@master".into(),
            revision: Some("7316a2b6b9b81dd228512cfcd2a4de8698c7250a".into()),
            revised_at: None,
            etag: Some("W/\"abc\"".into()),
            license: Some(
                "MIT License\n\nCopyright (c) 2021 TRaSH\n\nPermission is hereby granted".into(),
            ),
            checked_at: None,
            changed_at: None,
            last_error: Some(format!("GitHub answered 503\n  for {}", "x".repeat(400))),
            failures: 0,
            failed_revision: None,
            failed_readers: None,
            readers: None,
            unread: Some("json_paths.lidarr".into()),
        };
        let view = source_view(&row);
        assert_eq!(view.unread.as_deref(), Some("json_paths.lidarr"));
        assert_eq!(
            view.link.as_deref(),
            Some("https://github.com/TRaSH-Guides/Guides")
        );
        assert_eq!(
            view.license,
            Some(LicenseView {
                name: Some("MIT License".into()),
                copyright: Some("Copyright (c) 2021 TRaSH".into())
            })
        );
        // A page gets the reason as one line, 160 characters at most. The row keeps it whole.
        let shown = view.last_error.as_deref().unwrap();
        assert!(shown.starts_with("GitHub answered 503 for xxx"), "{shown}");
        assert_eq!(shown.chars().count(), outbox::SAID_MAX);
        // The answer about the branch is the pass's own: no view carries it.
        let json = serde_json::to_value(&view).unwrap();
        assert!(json.get("etag").is_none());
        let folder = source_view(&store::SourceRow {
            kind: "folder".into(),
            location: "/guides".into(),
            ..row
        });
        assert_eq!(folder.link, None);
    }
}
