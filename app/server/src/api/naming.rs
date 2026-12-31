//! Naming conventions (`docs/profiles.md`, Naming): a template per kind of name, kept in the
//! saved model with its versions. `GET /api/v1/naming` answers the conventions in force with the
//! tokens and the presets; `PUT /api/v1/naming/{kind}` saves one (`settings`); `POST
//! /api/v1/naming/preview` writes a template's names for files of the library beside their
//! names now, and counts the names that differ among at most `PASS` of the library's, spread over
//! a larger library (`after` walks the whole library a part at a time, by file id). A library with
//! no name of a kind gets the product's sample titles. At most `PREVIEWS` run at once; one more
//! waits `PREVIEW_TURN` for its turn and is refused with 429.
//!
//! Naming is Singularr's own: it is saved whether or not a policy file pins the profiles, and a
//! save does not change the policy in force.
//!
//! Each convention has a colon rule (`colon`): what a colon in a title becomes in the name, by
//! the managers' own five rules (smart, delete, dash, spaceDash, spaceDashSpace). A manager's
//! preset carries the manager's rule; a save or a preview that names none keeps the rule in
//! force.
//!
//! Each manager is asked two questions apart, plain GETs: how it names files (`/config/naming`)
//! and the custom formats it writes into names (`/customformat`). A caller waits `MANAGER_WAIT` for
//! each; an answer that comes later is kept all the same (`NamingBook`, in `PageCache::naming`).
//! An answer serves a minute without asking again; after that the manager is asked, at most once
//! in `ASK_EVERY` whoever asks, and while it does not answer its last answer is used however old,
//! with when it was read (`readAt`). A manager that has never answered is named in a preview that
//! needs its custom formats; a save that needs one is refused (503). Each manager's formats, in Singularr's tokens, are the presets "From Radarr" and "From
//! Sonarr", and the conventions of every kind a model names not: an import names its files so
//! too, and saves them the first time it does (`policy::conventions`). Names are written from what the
//! file's manager reports (its quality with Proper or Repack, media info, group, edition, custom
//! formats), so a file the manager named matches its own format.

mod files;

use super::pages::PARTIAL_KEEP;
use super::routes::{ApiJson, ApiPath};
use super::state::AppState;
use crate::catalog::model::TitleKind;
use crate::catalog::store::{self as catalog_store, HeldFile, NamePick, NameScope};
use crate::core::auth::Caller;
use crate::core::error::AppError;
use crate::core::http::Problem;
use crate::core::schema::ProblemDoc;
use crate::engines::{ArrNaming, EngineError, LibraryEngine};
use crate::policy::conventions;
use crate::policy::saved::{self, Change, SaveError};
use axum::extract::State;
use axum::http::{HeaderValue, StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post, put};
use axum::{Extension, Json, Router};
use chrono::{DateTime, SecondsFormat, Utc};
use futures::FutureExt;
use futures::future::{BoxFuture, Shared};
use serde::Deserialize;
use serde_json::{Value, json};
use singularr_core::convention::{self, Facts, ManagerFile, PRESETS, TOKENS};
use singularr_core::profile::{Colon, Convention, NameKind};
use singularr_core::release::ParsedRelease;
use singularr_sdk::numbers::at_tmdb;
use std::collections::{BTreeSet, HashMap};
use std::future::Future;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};
use utoipa::OpenApi;

fn save_failed(e: SaveError) -> AppError {
    match e {
        SaveError::Invalid(why) | SaveError::Conflict(why) => AppError::BadRequest(why),
        SaveError::NotFound(why) => AppError::NotFound(why),
        SaveError::Body(why) => AppError::Internal(why),
        SaveError::Db(e) => AppError::Db(e),
    }
}

fn kind_of(key: &str) -> Result<NameKind, AppError> {
    NameKind::from_key(key).ok_or_else(|| {
        AppError::not_found(format!(
            "There is no kind of name `{key}`: movieFolder, movieFile, seriesFolder, seasonFolder or episodeFile."
        ))
    })
}

fn convention_json(c: &Convention) -> Value {
    json!({
        "kind": c.kind.key(),
        "label": c.kind.label(),
        "template": c.template,
        "preset": c.preset,
        "rev": c.rev,
        "colon": c.colon.id(),
    })
}

/// A colon rule by its name; `None` when none is named. A name that is no rule is refused.
fn colon_named(name: Option<&str>) -> Result<Option<Colon>, AppError> {
    name.map(|n| {
        Colon::from_id(n.trim()).ok_or_else(|| {
            AppError::bad_request(
                "A colon rule is smart, delete, dash, spaceDash or spaceDashSpace.".to_string(),
            )
        })
    })
    .transpose()
}

/// A manager's naming in Singularr's tokens: the preset it offers ("From Radarr") and the
/// conventions a model that names none starts from.
struct FromManager {
    id: String,
    label: String,
    templates: Vec<(NameKind, String)>,
    /// The manager's tokens Singularr has none for, left out.
    dropped: Vec<String>,
    /// What it makes of a colon in a title, and whether it says so in a way Singularr has no
    /// rule for (a replacement text of its own): smart then stands in.
    colon: Colon,
    colon_unmatched: bool,
    /// When its naming was read, when that is longer ago than `MANAGER_KEEP`: it did not answer
    /// now, and its last answer is used.
    read_at: Option<DateTime<Utc>>,
}

impl FromManager {
    fn movies(&self) -> bool {
        self.templates.iter().any(|(k, _)| k.is_movie())
    }
}

/// How long a caller waits for a manager's answer. Its naming and its custom formats are two
/// asks, made at once, each held to this limit; an answer that comes later is kept for the next
/// caller.
const MANAGER_WAIT: Duration = Duration::from_secs(3);
/// How long a manager's answer serves without asking it again. Older, it is asked again; while it
/// does not answer, its last answer is used however old, and its age is said.
const MANAGER_KEEP: Duration = Duration::from_secs(60);
/// At most one ask of a question per manager in this time, whoever asks: a burst of previews, a
/// Retry or a key calling with `fresh` makes one.
const ASK_EVERY: Duration = Duration::from_secs(10);
/// How many previews may run at once, and how long one waits for its turn before it is refused.
const PREVIEWS: usize = 6;
const PREVIEW_TURN: Duration = Duration::from_secs(2);

/// An ask of a manager in flight, shared by the callers that wait for it.
type Asking = Shared<BoxFuture<'static, ()>>;

/// A manager's answer to one question, kept: when it came, on this process's clock and on the
/// wall's (to say its age).
struct Answer<T> {
    value: T,
    at: Instant,
    read_at: DateTime<Utc>,
}

/// One question asked of one manager, kept: the last answer, when the manager last failed to
/// answer (in time or at all), the ask in flight, and when the last ask started.
struct Fact<T> {
    answer: Option<Answer<T>>,
    failed: Option<Instant>,
    asking: Option<Asking>,
    asked: Option<Instant>,
}

impl<T> Default for Fact<T> {
    fn default() -> Self {
        Fact {
            answer: None,
            failed: None,
            asking: None,
            asked: None,
        }
    }
}

impl<T: Clone> Fact<T> {
    /// Whether the answer is recent enough to serve without asking (`MANAGER_KEEP`).
    fn fresh(&self) -> bool {
        self.answer
            .as_ref()
            .is_some_and(|a| a.at.elapsed() < MANAGER_KEEP)
    }

    /// Whether a caller is answered without asking: the answer is fresh, or the manager failed a
    /// short time ago (`PARTIAL_KEEP`) and has not answered since, so that typing does not wait
    /// on it at every pause.
    fn serves(&self) -> bool {
        let resting = self.failed.is_some_and(|f| {
            f.elapsed() < PARTIAL_KEEP && self.answer.as_ref().is_none_or(|a| a.at < f)
        });
        self.fresh() || resting
    }

    /// The last answer however old, with when it was read when it is not fresh.
    fn latest(&self) -> Option<(T, Option<DateTime<Utc>>)> {
        self.answer.as_ref().map(|a| {
            let old = a.at.elapsed() >= MANAGER_KEEP;
            (a.value.clone(), old.then_some(a.read_at))
        })
    }
}

/// What each manager said, by integration id.
type Ledger<T> = Mutex<HashMap<String, Fact<T>>>;

/// What the managers said of how they name files and of the custom formats they write into
/// names, kept for the naming routes, and the turns of the previews.
pub(crate) struct NamingBook {
    namings: Ledger<Option<ArrNaming>>,
    formats: Ledger<Option<Vec<String>>>,
    previews: tokio::sync::Semaphore,
}

impl Default for NamingBook {
    fn default() -> Self {
        NamingBook {
            namings: Ledger::default(),
            formats: Ledger::default(),
            previews: tokio::sync::Semaphore::new(PREVIEWS),
        }
    }
}

fn namings_of(book: &NamingBook) -> &Ledger<Option<ArrNaming>> {
    &book.namings
}

fn formats_of(book: &NamingBook) -> &Ledger<Option<Vec<String>>> {
    &book.formats
}

fn lock<T>(ledger: &Ledger<T>) -> MutexGuard<'_, HashMap<String, Fact<T>>> {
    ledger.lock().unwrap_or_else(PoisonError::into_inner)
}

/// One manager's answer to one question, as a caller gets it: None when it never answered;
/// `read_at` when the answer is not fresh.
struct Said<T> {
    id: String,
    movie: bool,
    answer: Option<T>,
    read_at: Option<DateTime<Utc>>,
}

/// One question put to some managers: the asks to wait for, until `deadline`.
struct Asked<T> {
    ledger: fn(&NamingBook) -> &Ledger<T>,
    deadline: tokio::time::Instant,
    managers: Vec<(String, bool)>,
    waits: Vec<(String, Asking)>,
}

/// Put one question to each manager of `arrs`, or join the ask in flight, unless what is kept
/// serves; `fresh` (Retry, a save) wants a newer answer all the same. A new ask starts at most once
/// in `ASK_EVERY` per manager. Returns at once, the asks running on their own: [`Asked::answers`]
/// waits for them.
fn ask<'a, T, F, Fut>(
    state: &AppState,
    arrs: impl IntoIterator<Item = &'a Arc<dyn LibraryEngine>>,
    ledger: fn(&NamingBook) -> &Ledger<T>,
    fresh: bool,
    call: F,
) -> Asked<T>
where
    T: Clone + Send + 'static,
    F: Fn(Arc<dyn LibraryEngine>) -> Fut,
    Fut: Future<Output = Result<T, EngineError>> + Send + 'static,
{
    let mut managers = Vec::new();
    let mut waits = Vec::new();
    let mut kept = lock(ledger(&state.pages.naming));
    for arr in arrs {
        let engine = arr.engine();
        let id = engine.id.clone();
        let fact = kept.entry(id.clone()).or_default();
        if fresh || !fact.serves() {
            let asking = match fact.asking.clone() {
                Some(asking) => Some(asking),
                // Asked a moment ago: its answer, or its failure, is what there is.
                None if fact.asked.is_some_and(|at| at.elapsed() < ASK_EVERY) => None,
                None => {
                    let asking = keep_answer(state.clone(), ledger, id.clone(), call(arr.clone()))
                        .boxed()
                        .shared();
                    tokio::spawn(asking.clone());
                    fact.asking = Some(asking.clone());
                    fact.asked = Some(Instant::now());
                    Some(asking)
                }
            };
            if let Some(asking) = asking {
                waits.push((id.clone(), asking));
            }
        }
        managers.push((id, matches!(engine.kind, TitleKind::Movie)));
    }
    Asked {
        ledger,
        deadline: tokio::time::Instant::now() + MANAGER_WAIT,
        managers,
        waits,
    }
}

/// What is kept of one question, with no manager asked and none waited for.
fn kept<'a, T>(
    arrs: impl IntoIterator<Item = &'a Arc<dyn LibraryEngine>>,
    ledger: fn(&NamingBook) -> &Ledger<T>,
) -> Asked<T> {
    Asked {
        ledger,
        deadline: tokio::time::Instant::now(),
        managers: arrs
            .into_iter()
            .map(|arr| {
                let engine = arr.engine();
                (engine.id.clone(), matches!(engine.kind, TitleKind::Movie))
            })
            .collect(),
        waits: Vec::new(),
    }
}

/// One ask, to its end: its answer or its failure is kept, however late it comes.
async fn keep_answer<T: Send + 'static>(
    state: AppState,
    ledger: fn(&NamingBook) -> &Ledger<T>,
    id: String,
    call: impl Future<Output = Result<T, EngineError>>,
) {
    let answer = call.await;
    let mut kept = lock(ledger(&state.pages.naming));
    let fact = kept.entry(id).or_default();
    match answer {
        Ok(value) => {
            fact.answer = Some(Answer {
                value,
                at: Instant::now(),
                read_at: Utc::now(),
            });
        }
        Err(_) => fact.failed = Some(Instant::now()),
    }
    fact.asking = None;
}

impl<T: Clone> Asked<T> {
    /// Each manager's answer once its ask is done or the deadline passed: the last answer
    /// however old, with when it was read when it is not fresh. A manager that did not answer in
    /// time is marked as failed; its ask runs on and its answer is kept when it comes.
    async fn answers(self, state: &AppState) -> Vec<Said<T>> {
        let Asked {
            ledger,
            deadline,
            managers,
            waits,
        } = self;
        let late: Vec<String> =
            futures::future::join_all(waits.into_iter().map(|(id, asking)| async move {
                tokio::time::timeout_at(deadline, asking)
                    .await
                    .is_err()
                    .then_some(id)
            }))
            .await
            .into_iter()
            .flatten()
            .collect();
        let mut kept = lock(ledger(&state.pages.naming));
        let now = Instant::now();
        for id in late {
            kept.entry(id).or_default().failed = Some(now);
        }
        managers
            .into_iter()
            .map(|(id, movie)| {
                let (answer, read_at) = kept
                    .get(&id)
                    .and_then(Fact::latest)
                    .map_or((None, None), |(v, read_at)| (Some(v), read_at));
                Said {
                    id,
                    movie,
                    answer,
                    read_at,
                }
            })
            .collect()
    }
}

/// A manager that never said what a caller needs.
#[derive(Debug, Clone)]
struct Unread {
    id: String,
    movie: bool,
}

impl Unread {
    fn json(&self, state: &AppState) -> Value {
        json!({"id": self.id, "name": super::panels::integration_name(&state.config, &self.id)})
    }
}

/// How the configured managers name files, as they said it, and those that never said.
struct Managers {
    answered: Vec<FromManager>,
    unread: Vec<Unread>,
}

/// How each configured manager names files, translated into Singularr's tokens: kept a minute,
/// asked again when older (`fresh`: asked now, at most once in `ASK_EVERY`). A manager that does
/// not answer in time is named by its last answer, however old, with when it was read.
async fn namings(state: &AppState, fresh: bool) -> Managers {
    let said = ask(
        state,
        &state.engines.arrs,
        namings_of,
        fresh,
        |arr| async move { arr.naming().await },
    )
    .answers(state)
    .await;
    managers_said(said)
}

/// The same from what is kept alone: no manager is asked and none is waited for.
async fn namings_kept(state: &AppState) -> Managers {
    managers_said(kept(&state.engines.arrs, namings_of).answers(state).await)
}

fn managers_said(said: Vec<Said<Option<ArrNaming>>>) -> Managers {
    let mut out: Vec<FromManager> = Vec::new();
    let mut unread: Vec<Unread> = Vec::new();
    for Said {
        id,
        movie,
        answer,
        read_at,
    } in said
    {
        let n = match answer {
            Some(Some(n)) => n,
            // An engine that has nothing to say about names.
            Some(None) => continue,
            None => {
                unread.push(Unread { id, movie });
                continue;
            }
        };
        // The same reading an import names a file by (`policy::conventions`).
        let (colon, colon_unmatched) = conventions::colon_of(&n);
        let (templates, dropped) = conventions::translated(movie, n);
        if templates.is_empty() {
            continue;
        }
        let app = if movie { "Radarr" } else { "Sonarr" };
        let first = !out.iter().any(|m| m.movies() == movie);
        out.push(FromManager {
            id: conventions::preset_id(movie, first, &id),
            label: if first {
                format!("From {app}")
            } else {
                format!("From {app} ({id})")
            },
            templates,
            dropped,
            colon,
            colon_unmatched,
            read_at,
        });
    }
    Managers {
        answered: out,
        unread,
    }
}

/// Ask the managers of movies (or of shows) for the custom formats they write into names.
fn ask_formats(state: &AppState, movie: bool, fresh: bool) -> Asked<Option<Vec<String>>> {
    let arrs = state
        .engines
        .arrs
        .iter()
        .filter(|arr| matches!(arr.engine().kind, TitleKind::Movie) == movie);
    ask(state, arrs, formats_of, fresh, |arr| async move {
        arr.named_formats().await
    })
}

/// A wall-clock time as the API writes it.
fn rfc3339(at: DateTime<Utc>) -> String {
    at.to_rfc3339_opts(SecondsFormat::Secs, true)
}

/// The custom formats the managers asked write into names, and `{read, unread: [{id, name}], old:
/// [{id, name, readAt}]}`: those that never said, and those whose formats are an older answer.
fn formats_said(
    state: &AppState,
    said: Vec<Said<Option<Vec<String>>>>,
) -> (BTreeSet<String>, Value) {
    let mut named = BTreeSet::new();
    let mut unread: Vec<Value> = Vec::new();
    let mut old: Vec<Value> = Vec::new();
    for Said {
        id,
        movie,
        answer,
        read_at,
    } in said
    {
        let mut manager = Unread { id, movie }.json(state);
        match answer {
            Some(list) => {
                named.extend(list.unwrap_or_default());
                if let Some(at) = read_at {
                    manager["readAt"] = json!(rfc3339(at));
                    old.push(manager);
                }
            }
            None => unread.push(manager),
        }
    }
    (
        named,
        json!({"read": unread.is_empty(), "unread": unread, "old": old}),
    )
}

/// The conventions the managers name files by: for each kind, the first manager's, with its
/// colon rule. A kind no manager of a side has a format for is the default with the colon rule
/// of the side's first manager, as an import saves it (`policy::conventions::look`).
fn managers_first(managers: &[FromManager]) -> Vec<Convention> {
    let mut out: Vec<Convention> = managers
        .iter()
        .flat_map(|m| {
            m.templates.iter().map(|(kind, template)| Convention {
                kind: *kind,
                template: template.clone(),
                preset: Some(m.id.clone()),
                rev: 0,
                colon: m.colon,
            })
        })
        .collect();
    for d in convention::defaults() {
        let side = managers.iter().find(|m| m.movies() == d.kind.is_movie());
        if let Some(m) = side
            && !out.iter().any(|c| c.kind == d.kind)
        {
            out.push(Convention {
                colon: m.colon,
                ..d
            });
        }
    }
    out
}

/// The managers' presets first, then Singularr's.
fn presets_json(managers: &[FromManager]) -> Vec<Value> {
    let mut out: Vec<Value> = managers
        .iter()
        .map(|m| {
            let templates: serde_json::Map<String, Value> = m
                .templates
                .iter()
                .map(|(k, t)| (k.key().to_string(), json!(t)))
                .collect();
            let mut preset = json!({
                "id": m.id,
                "label": m.label,
                "templates": templates,
                "dropped": m.dropped,
                "colon": m.colon.id(),
                "colonUnmatched": m.colon_unmatched,
            });
            if let Some(at) = m.read_at {
                preset["readAt"] = json!(rfc3339(at));
            }
            preset
        })
        .collect();
    out.extend(PRESETS.iter().map(|p| {
        let templates: serde_json::Map<String, Value> = NameKind::ALL
            .iter()
            .map(|k| (k.key().to_string(), json!(p.template(*k))))
            .collect();
        json!({"id": p.id, "label": p.label, "templates": templates})
    }));
    out
}

/// The naming conventions in force, the tokens a template can hold and the presets. A kind the
/// saved model names not is named as its manager names it, else by the detailed preset.
#[utoipa::path(get, path = "/api/v1/naming", tag = "policy",
    responses((status = 200, description = "`{editable, version, conventions: [{kind, label, template, preset, rev, colon}], tokens: [{token, label, kinds}], presets: [{id, label, templates, dropped, colon, colonUnmatched, readAt}]}`. `colon` is what a colon in a title becomes: smart, delete, dash, spaceDash or spaceDashSpace. A manager's preset has its own `colon` (`colonUnmatched` when the manager writes a text of its own, which smart stands in for), and `readAt` when its naming is an answer older than a minute: the manager did not answer now. Singularr's presets have no `colon`: they keep the convention's", body = Object),
        (status = 401, body = ProblemDoc)))]
async fn naming_get(State(state): State<AppState>) -> Result<Json<Value>, AppError> {
    let latest = saved::latest(&state.pool).await.map_err(save_failed)?;
    let managers = namings(&state, false).await;
    let conventions = convention::in_force_with(
        latest.as_ref().map_or(&[][..], |s| &s.model.naming[..]),
        &managers_first(&managers.answered),
    );
    let tokens: Vec<Value> = TOKENS
        .iter()
        .map(|t| {
            json!({
                "token": t.name,
                "label": t.label,
                "kinds": t.kinds.iter().map(|k| k.key()).collect::<Vec<_>>(),
            })
        })
        .collect();
    Ok(Json(json!({
        "editable": true,
        "version": latest.as_ref().map(|s| s.version),
        "conventions": conventions.iter().map(convention_json).collect::<Vec<_>>(),
        "tokens": tokens,
        "presets": presets_json(&managers.answered),
    })))
}

/// The presets: the managers' own ("From Radarr", "From Sonarr", for their kinds of name, with
/// the tokens left out), then Singularr's, each a template for every kind of name.
#[utoipa::path(get, path = "/api/v1/naming/presets", tag = "policy",
    responses((status = 200, description = "`{presets: [{id, label, templates: {movieFolder, movieFile, seriesFolder, seasonFolder, episodeFile}, dropped, colon, colonUnmatched, readAt}]}`; `colon`, `colonUnmatched` and `readAt` as in `GET /api/v1/naming`", body = Object),
        (status = 401, body = ProblemDoc)))]
async fn naming_presets(State(state): State<AppState>) -> Json<Value> {
    Json(json!({ "presets": presets_json(&namings(&state, false).await.answered) }))
}

/// `PUT /api/v1/naming/{kind}`.
#[derive(Debug, Clone, Deserialize, utoipa::ToSchema)]
pub struct NamingPut {
    pub template: String,
    /// The preset the template was taken from, when it was.
    #[serde(default)]
    pub preset: Option<String>,
    /// What a colon in a title becomes: smart, delete, dash, spaceDash or spaceDashSpace. Left
    /// out: the convention's rule stays.
    #[serde(default)]
    pub colon: Option<String>,
}

/// A save that needs what a manager did not say: 503, naming the managers.
fn unanswered(state: &AppState, managers: &[&Unread]) -> Response {
    let names: Vec<String> = managers
        .iter()
        .map(|u| super::panels::integration_name(&state.config, &u.id))
        .collect();
    let body = json!({
        "type": "about:blank",
        "title": "Manager unavailable",
        "status": 503,
        "detail": format!(
            "No answer from {} on how it names files; the kinds not saved yet are named from it. Try again.",
            names.join(", ")
        ),
        "code": "singularr.manager_unanswered",
        "managers": managers.iter().map(|u| u.json(state)).collect::<Vec<_>>(),
    });
    (
        StatusCode::SERVICE_UNAVAILABLE,
        [(header::CONTENT_TYPE, "application/problem+json")],
        Json(body),
    )
        .into_response()
}

/// Save the template of one kind of name, and its colon rule when one is named. A new version
/// of the saved model; the policy in force does not change. The managers are asked afresh (at
/// most once in `ASK_EVERY`): the kinds the
/// saved model names not yet are saved as they name them. A manager that does not answer in time
/// is taken at its last answer, however old (the page says its age); a save that needs one that
/// has never answered is refused (503).
#[utoipa::path(put, path = "/api/v1/naming/{kind}", tag = "policy", request_body = NamingPut,
    params(("kind" = String, Path, description = "movieFolder, movieFile, seriesFolder, seasonFolder or episodeFile")),
    responses((status = 200, description = "The convention as saved, with `version`. A manager's preset is kept as the convention's `preset` only with the manager's own colon rule", body = Object), (status = 400, description = "a template no name can be written from, or a `colon` that is no rule", body = ProblemDoc),
        (status = 403, body = ProblemDoc), (status = 404, body = ProblemDoc), (status = 401, body = ProblemDoc),
        (status = 503, description = "`singularr.manager_unanswered`: a manager whose naming the save needs has never answered; `managers: [{id, name}]`", body = ProblemDoc)))]
async fn naming_put(
    State(state): State<AppState>,
    Extension(caller): Extension<Caller>,
    ApiPath(kind): ApiPath<String>,
    ApiJson(body): ApiJson<NamingPut>,
) -> Result<Response, AppError> {
    let kind = kind_of(&kind)?;
    let template = body.template.trim().to_string();
    convention::check(&template).map_err(AppError::BadRequest)?;
    let colon = colon_named(body.colon.as_deref())?;
    let managers = namings(&state, true).await;
    if !managers.unread.is_empty() {
        // A manager is needed for the kinds of its side the saved model names not (they are
        // saved as it names them), and for a preset of its own on its side.
        let latest = saved::latest(&state.pool).await.map_err(save_failed)?;
        let held: Vec<NameKind> = latest
            .as_ref()
            .map(|s| s.model.naming.iter().map(|c| c.kind).collect())
            .unwrap_or_default();
        let own_preset = body
            .preset
            .as_deref()
            .is_some_and(|p| convention::preset(p).is_none());
        let needed: Vec<&Unread> = managers
            .unread
            .iter()
            .filter(|u| {
                NameKind::ALL
                    .iter()
                    .any(|k| k.is_movie() == u.movie && !held.contains(k))
                    || (own_preset && kind.is_movie() == u.movie)
            })
            .collect();
        if !needed.is_empty() {
            return Ok(unanswered(&state, &needed));
        }
    }
    let first = managers_first(&managers.answered);
    let preset = body.preset.filter(|p| {
        convention::preset(p).is_some_and(|x| x.template(kind) == template)
            || first
                .iter()
                .any(|c| c.preset.as_ref() == Some(p) && c.kind == kind && c.template == template)
    });
    let actor = caller.actor();
    let subject = format!("naming:{}", kind.key());
    let in_force = state.policy.current();
    let config = &state.config;
    let ((), saved, _) = saved::change(
        &state.pool,
        &state.journal,
        Change {
            action: "naming_saved",
            subject: &subject,
            actor: &actor,
        },
        || saved::imported(&in_force.policy, config, None),
        |m| {
            let mut all = convention::in_force_with(&m.naming, &first);
            if let Some(c) = all.iter_mut().find(|c| c.kind == kind) {
                let colon = colon.unwrap_or(c.colon);
                // A manager's preset is its format with its colon rule: with another rule the
                // convention is the person's own.
                let preset = preset.clone().filter(|p| {
                    convention::preset(p).is_some()
                        || first.iter().any(|f| {
                            f.preset.as_ref() == Some(p) && f.kind == kind && f.colon == colon
                        })
                });
                c.rev += 1;
                c.template = template.clone();
                c.colon = colon;
                c.preset = preset;
            }
            m.naming = all;
            Ok(())
        },
    )
    .await
    .map_err(save_failed)?;
    let c = saved
        .model
        .naming
        .iter()
        .find(|c| c.kind == kind)
        .cloned()
        .ok_or_else(|| AppError::Internal("the convention was not saved".to_string()))?;
    let mut v = convention_json(&c);
    v["version"] = json!(saved.version);
    Ok(Json(v).into_response())
}

/// `POST /api/v1/naming/preview`.
#[derive(Debug, Clone, Deserialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct NamingPreview {
    /// movieFolder, movieFile, seriesFolder, seasonFolder or episodeFile.
    pub kind: String,
    pub template: String,
    /// Titles to show: `movie-603`, `show-1396`, `title-7`. Left out: the first ones of the
    /// library.
    #[serde(default)]
    pub titles: Vec<String>,
    /// How many names to show (default 8, at most 50).
    #[serde(default)]
    pub limit: Option<usize>,
    /// Check the whole library a part at a time: the names after this cursor, in their order (0
    /// for the first part, then the last part's `mismatches.next`). Left out: a sample.
    #[serde(default)]
    pub after: Option<i64>,
    /// Ask the managers for their custom formats now, not from what is kept (Retry).
    #[serde(default)]
    pub fresh: bool,
    /// The colon rule to write the names by: smart, delete, dash, spaceDash or spaceDashSpace.
    /// Left out: the saved convention's rule, else the manager's as last read, else smart.
    #[serde(default)]
    pub colon: Option<String>,
}

/// The colon rule in force for a kind of name: the saved convention's, else its manager's as it
/// was last read, else smart. No manager is asked for it: a preview waits for a manager only
/// where the template needs its answer.
async fn colon_in_force(state: &AppState, kind: NameKind) -> Result<Colon, AppError> {
    let latest = saved::latest(&state.pool).await.map_err(save_failed)?;
    let held = latest.as_ref().map_or(&[][..], |s| &s.model.naming[..]);
    if let Some(c) = held.iter().find(|c| c.kind == kind) {
        return Ok(c.colon);
    }
    let managers = namings_kept(state).await;
    Ok(managers_first(&managers.answered)
        .iter()
        .find(|c| c.kind == kind)
        .map_or(Colon::Smart, |c| c.colon))
}

/// How many of the library's names one preview checks against the template. A library with more
/// is checked on a sample spread over it, or a part at a time with `after`.
pub const PASS: i64 = 2_000;
const PART: usize = PASS as usize;

/// One name the template writes for the library: what it is now and what it would be.
struct Named {
    title: String,
    title_id: String,
    current: String,
    result: String,
}

fn last_segment(path: &str) -> &str {
    path.trim_end_matches(['/', '\\'])
        .rsplit(['/', '\\'])
        .next()
        .unwrap_or(path)
}

fn title_id(f: &HeldFile) -> String {
    match f.tmdb_id {
        Some(tmdb) => format!("{}-{tmdb}", f.kind),
        None => format!("title-{}", f.title_id),
    }
}

/// What one name of a kind stands for in the library.
fn scope_of(kind: NameKind) -> NameScope {
    match kind {
        NameKind::MovieFile | NameKind::EpisodeFile => NameScope::File,
        NameKind::MovieFolder | NameKind::SeriesFolder => NameScope::Title,
        NameKind::SeasonFolder => NameScope::Season,
    }
}

/// The titles a preview names, as `{kind}-{tmdb}` and `title-{id}` say them: TMDB ids of titles
/// of `kind` (`movie` or `show`), and ids.
fn titles_named(titles: &[String], kind: &str) -> (Vec<i64>, Vec<i64>) {
    let mut tmdb = Vec::new();
    let mut ids = Vec::new();
    for t in titles {
        let Some((of, n)) = t.trim().rsplit_once('-') else {
            continue;
        };
        let Ok(n) = n.parse::<i64>() else {
            continue;
        };
        if of == kind {
            tmdb.push(n);
        } else if of == "title" {
            ids.push(n);
        }
    }
    (tmdb, ids)
}

/// What is known of a file, as its manager names it: the title's facts, the release's, and
/// over them the manager's (`named`: the custom formats it writes into names).
fn facts_of(f: &HeldFile, named: &BTreeSet<String>) -> Facts {
    let release: ParsedRelease = serde_json::from_value(f.held.clone()).unwrap_or_default();
    let formats: Vec<String> = f
        .arr_custom_formats
        .iter()
        .filter(|c| named.contains(*c))
        .cloned()
        .collect();
    Facts {
        title: Some(f.title.clone()),
        year: f.year.map(i64::from),
        tmdb_id: f.tmdb_id.and_then(at_tmdb),
        imdb_id: f.imdb_id.clone(),
        tvdb_id: f.tvdb_id,
        edition: f.edition_marked.then(|| f.edition_label.clone()),
        season: f.season_number.map(i64::from),
        episode: f.episode_numbers.first().copied().map(i64::from),
        episode_title: f.episode_title.clone(),
        ..Facts::of_release(&release)
    }
    .with_manager(&ManagerFile {
        quality: f.arr_quality.as_deref(),
        proper: f.arr_proper,
        repack: f.arr_repack,
        group: f.arr_group.as_deref(),
        edition: if f.edition_marked {
            Some(f.edition_label.as_str())
        } else {
            f.arr_edition.as_deref()
        },
        media_info: f.media_info.as_ref(),
        custom_formats: &formats,
    })
}

/// The name a template gives what is known of one file, a colon written by `colon`. A movie
/// file's edition is written the way the media server reads it when the template leaves it out.
fn render_name(kind: NameKind, template: &str, colon: Colon, facts: &Facts) -> String {
    let mut result = convention::render_as(template, facts, colon);
    if kind == NameKind::MovieFile
        && let Some(label) = facts.edition.as_deref()
    {
        let naming = singularr_core::naming::LibraryNaming::Plex;
        if !naming.file_has_edition(&result, label) {
            let mut plain = facts.clone();
            plain.edition = None;
            result = naming.mark_movie_stem(&convention::render_as(template, &plain, colon), label);
        }
    }
    result
}

/// The names of one kind the library has, each with the name the template gives it. A folder
/// is named once for its title (a season folder once for its season).
fn names(
    kind: NameKind,
    template: &str,
    colon: Colon,
    files: &[HeldFile],
    named: &BTreeSet<String>,
) -> Vec<Named> {
    let mut seen = BTreeSet::new();
    let mut out = Vec::new();
    for f in files {
        let current = match kind {
            NameKind::MovieFile | NameKind::EpisodeFile => {
                convention::stem(last_segment(&f.relative_path)).to_string()
            }
            NameKind::MovieFolder | NameKind::SeriesFolder => match &f.folder {
                Some(folder) if seen.insert(f.title_id.to_string()) => {
                    last_segment(folder).to_string()
                }
                _ => continue,
            },
            NameKind::SeasonFolder => {
                let segments: Vec<&str> = f.relative_path.split(['/', '\\']).collect();
                let key = format!("{}:{:?}", f.title_id, f.season_number);
                if segments.len() < 2 || !seen.insert(key) {
                    continue;
                }
                segments[segments.len() - 2].to_string()
            }
        };
        let result = render_name(kind, template, colon, &facts_of(f, named));
        out.push(Named {
            title: f.title.clone(),
            title_id: title_id(f),
            result,
            current,
        });
    }
    out
}

fn named_json(n: &Named) -> Value {
    json!({
        "title": n.title,
        "titleId": n.title_id,
        "current": n.current,
        "result": n.result,
        "matches": n.current == n.result,
    })
}

/// A preview refused because as many previews as may run at once are running: 429.
fn busy() -> Response {
    let mut p = Problem::new(StatusCode::TOO_MANY_REQUESTS, "singularr.busy", "Busy");
    p.detail = Some("Other naming previews are running. Try again shortly.".to_string());
    let mut res = p.into_response();
    res.headers_mut()
        .insert(header::RETRY_AFTER, HeaderValue::from_static("2"));
    res
}

/// A template's names for files of the library beside their names now, and how many of the
/// library's names differ from it. Reads at most `PASS` of the library's names: a sample spread
/// over a larger library, or with `after` the next part of the whole library in order. With no
/// name of the kind, names the product's sample titles. At most `PREVIEWS` run at once.
#[utoipa::path(post, path = "/api/v1/naming/preview", tag = "policy", request_body = NamingPreview,
    responses((status = 200, description = "`{kind, template, colon, unknown, source, items: [{title, titleId, current, result, matches}], mismatches: {count, checked, total, next, items}, formats}`. `colon` is the rule the names were written by. `source` is `library`, or `samples` when the library holds no name of the kind: the items are then the product's sample titles, with `current`, `titleId` and `matches` null. `count` of the `checked` names differ; `total` is the library's names of the kind (null for a part, with `after`); `next` is the `after` of the next part (null at the end, and for the sample). `formats`, when the template names custom formats: `{read, unread: [{id, name}], old: [{id, name, readAt}]}`: the managers that never said which formats they name, and those whose formats are an answer older than a minute (they did not answer now)", body = Object),
        (status = 400, description = "a template over `TEMPLATE_MAX` characters, or a `colon` that is no rule", body = ProblemDoc), (status = 404, body = ProblemDoc), (status = 401, body = ProblemDoc),
        (status = 429, description = "`singularr.busy`: as many previews as may run at once are running", body = ProblemDoc),
        (status = 503, description = "`singularr.database`: the library could not be read", body = ProblemDoc)))]
async fn naming_preview(
    State(state): State<AppState>,
    ApiJson(req): ApiJson<NamingPreview>,
) -> Result<Response, AppError> {
    let kind = kind_of(&req.kind)?;
    let template = req.template.trim().to_string();
    if template.chars().count() > convention::TEMPLATE_MAX {
        return Err(AppError::bad_request(format!(
            "A template is at most {} characters.",
            convention::TEMPLATE_MAX
        )));
    }
    let named_colon = colon_named(req.colon.as_deref())?;
    let Ok(Ok(_turn)) =
        tokio::time::timeout(PREVIEW_TURN, state.pages.naming.previews.acquire()).await
    else {
        return Ok(busy());
    };
    let colon = match named_colon {
        Some(colon) => colon,
        None => colon_in_force(&state, kind).await?,
    };
    let limit = req.limit.unwrap_or(8).clamp(1, 50);
    let movie = kind.is_movie();
    let of = if movie { "movie" } else { "show" };
    let scope = scope_of(kind);
    let unknown = convention::unknown_tokens(&template);
    // The managers are asked for the custom formats they write into names (when the template
    // names them) while the library is read; a library with nothing to name does not wait.
    let asked = template
        .contains("Custom Formats")
        .then(|| ask_formats(&state, movie, req.fresh));
    let after = req.after.map(|a| a.max(0));
    let total = match after {
        Some(_) => None,
        None => Some(catalog_store::names_of_kind(&state.pool, of, scope).await?),
    };

    if total == Some(0) && req.titles.is_empty() {
        let items: Vec<Value> = convention::samples(kind)
            .iter()
            .take(limit)
            .map(|s| {
                json!({
                    "title": s.title,
                    "titleId": null,
                    "current": null,
                    "result": render_name(kind, &template, colon, &s.facts),
                    "matches": null,
                })
            })
            .collect();
        return Ok(Json(json!({
            "kind": kind.key(),
            "template": template,
            "colon": colon.id(),
            "unknown": unknown,
            "source": "samples",
            "items": items,
            "mismatches": {"count": 0, "checked": 0, "total": 0, "next": null, "items": []},
            "formats": null,
        }))
        .into_response());
    }

    // A part of the walk reads one name more than it checks: whether another part follows.
    let pick = NamePick {
        spread: total.is_some_and(|t| t > PASS),
        after,
        limit: if after.is_some() { PASS + 1 } else { PASS },
        ..NamePick::default()
    };
    let mut pass = catalog_store::named_files(&state.pool, of, scope, &pick).await?;
    let next = match after {
        Some(_) => {
            pass.sort_by_key(|f| f.copy_id);
            let more = pass.len() > PART;
            pass.truncate(PART);
            more.then(|| pass.last().map(|f| f.copy_id)).flatten()
        }
        None => None,
    };
    let (named, formats) = match asked {
        Some(asked) => formats_said(&state, asked.answers(&state).await),
        None => (BTreeSet::new(), Value::Null),
    };
    let all = names(kind, &template, colon, &pass, &named);
    let items: Vec<Value> = if req.titles.is_empty() {
        all.iter().take(limit).map(named_json).collect()
    } else {
        let (tmdb_ids, title_ids) = titles_named(&req.titles, of);
        if tmdb_ids.is_empty() && title_ids.is_empty() {
            Vec::new()
        } else {
            let pick = NamePick {
                tmdb_ids,
                title_ids,
                limit: i64::try_from(limit).unwrap_or(50),
                ..NamePick::default()
            };
            let files = catalog_store::named_files(&state.pool, of, scope, &pick).await?;
            names(kind, &template, colon, &files, &named)
                .iter()
                .map(named_json)
                .collect()
        }
    };
    let differ: Vec<&Named> = all.iter().filter(|n| n.current != n.result).collect();
    Ok(Json(json!({
        "kind": kind.key(),
        "template": template,
        "colon": colon.id(),
        "unknown": unknown,
        "source": "library",
        "items": items,
        "mismatches": {
            "count": differ.len(),
            "checked": all.len(),
            "total": total,
            "next": next,
            "items": differ.iter().take(50).map(|n| named_json(n)).collect::<Vec<_>>(),
        },
        "formats": formats,
    }))
    .into_response())
}

/// The routes, relative to `/api/v1`.
pub fn router() -> Router<AppState> {
    Router::new()
        .route("/naming", get(naming_get))
        .route("/naming/presets", get(naming_presets))
        .route("/naming/preview", post(naming_preview))
        .route("/titles/{id}/rename-preview", get(files::preview))
        .route("/naming/{kind}", put(naming_put))
}

#[derive(OpenApi)]
#[openapi(
    paths(naming_get, naming_presets, naming_put, naming_preview, files::preview),
    components(schemas(NamingPut, NamingPreview))
)]
struct NamingDoc;

/// These routes' part of the OpenAPI document.
pub fn openapi() -> utoipa::openapi::OpenApi {
    NamingDoc::openapi()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn file(kind: &str, title: &str, path: &str, held: &str) -> HeldFile {
        HeldFile {
            copy_id: 1,
            title_id: 7,
            title: title.to_string(),
            year: Some(2016),
            kind: kind.to_string(),
            tmdb_id: Some(333371),
            tvdb_id: None,
            imdb_id: Some("tt1179933".to_string()),
            season_number: None,
            episode_numbers: Vec::new(),
            relative_path: path.to_string(),
            folder: Some(format!("/movies/{title} (2016) {{tmdb-333371}}")),
            episode_title: None,
            size_bytes: 1,
            edition_label: "Theatrical".to_string(),
            edition_marked: false,
            held: serde_json::to_value(
                singularr_core::naming::parse_library_name(held).to_release(),
            )
            .unwrap(),
            indexer_flags: None,
            media_info: None,
            languages: Vec::new(),
            original_language: None,
            tags: Vec::new(),
            arr_quality: None,
            arr_proper: false,
            arr_repack: false,
            arr_group: None,
            arr_edition: None,
            arr_custom_formats: Vec::new(),
        }
    }

    #[test]
    fn the_preview_writes_names_beside_the_library_s_and_counts_those_that_differ() {
        let name = "10 Cloverfield Lane (2016) {imdb-tt1179933} [Bluray-1080p][DV HDR10][EAC3 Atmos 5.1][x265]-SM737.mkv";
        let files = vec![
            file("movie", "10 Cloverfield Lane", name, name),
            file(
                "movie",
                "10 Cloverfield Lane",
                "10.Cloverfield.Lane.2016.1080p.BluRay.x265-SM737.mkv",
                name,
            ),
        ];
        let detailed = PRESETS[0];
        let named = names(
            NameKind::MovieFile,
            detailed.template(NameKind::MovieFile),
            Colon::Smart,
            &files,
            &BTreeSet::new(),
        );
        assert_eq!(named.len(), 2);
        assert_eq!(
            named[0].current, named[0].result,
            "the detailed name matches"
        );
        assert_ne!(named[1].current, named[1].result);
        assert_eq!(named[0].title_id, "movie-333371");
        // One folder per title, its name the folder's last part.
        let folders = names(
            NameKind::MovieFolder,
            detailed.template(NameKind::MovieFolder),
            Colon::Smart,
            &files,
            &BTreeSet::new(),
        );
        assert_eq!(folders.len(), 1);
        assert_eq!(
            folders[0].current,
            "10 Cloverfield Lane (2016) {tmdb-333371}"
        );
        assert_eq!(folders[0].result, folders[0].current);
        let v = named_json(&named[1]);
        assert_eq!(v["matches"], false);
    }

    #[test]
    fn a_shortened_manager_edition_keeps_the_verified_compound_label_in_preview() {
        let mut movie = file("movie", "Signal", "Signal (2016).mkv", "Signal (2016).mkv");
        movie.edition_marked = true;
        movie.edition_label = "Unrated Extended".into();
        movie.arr_quality = Some("Bluray-1080p".into());
        movie.arr_edition = Some("Unrated".into());
        assert_eq!(
            facts_of(&movie, &BTreeSet::new()).edition.as_deref(),
            Some("Unrated Extended")
        );
        let files = [movie];
        for template in [
            "{Title} ({Year})",
            "{Title} ({Year}) - {Edition}",
            "{Title} ({Year}) {edition-{Edition}}",
        ] {
            let named = names(
                NameKind::MovieFile,
                template,
                Colon::Smart,
                &files,
                &BTreeSet::new(),
            );
            assert_eq!(named[0].result, "Signal (2016) {edition-Unrated Extended}");
        }
    }

    #[test]
    fn season_folders_are_named_once_a_season() {
        let mut a = file(
            "show",
            "Shoresy",
            "Season 01/Shoresy (2022) - S01E01 - Pilot.mkv",
            "Shoresy (2022) - S01E01 - Pilot [HDTV-1080p]-NTb.mkv",
        );
        a.season_number = Some(1);
        a.episode_numbers = vec![1];
        let mut b = a.clone();
        b.relative_path = "Season 01/Shoresy (2022) - S01E02 - Next.mkv".to_string();
        b.episode_numbers = vec![2];
        let named = names(
            NameKind::SeasonFolder,
            "Season {Season:00}",
            Colon::Smart,
            &[a, b],
            &BTreeSet::new(),
        );
        assert_eq!(named.len(), 1);
        assert_eq!(
            (named[0].current.as_str(), named[0].result.as_str()),
            ("Season 01", "Season 01")
        );
    }

    /// A file a manager named, as the catalog keeps it: its title's facts from the title's
    /// record, the manager's from the file's.
    fn recorded(kind: &str, title: &Value, file: &Value, episode: Option<&Value>) -> HeldFile {
        let text = |v: &Value| v.as_str().map(str::to_string);
        let number = |v: &Value| v.as_i64().and_then(|n| i32::try_from(n).ok());
        let path = file["relativePath"].as_str().unwrap();
        let revision = &file["quality"]["revision"];
        HeldFile {
            copy_id: file["id"].as_i64().unwrap(),
            title_id: title["id"].as_i64().unwrap(),
            title: title["title"].as_str().unwrap().to_string(),
            year: number(&title["year"]),
            kind: kind.to_string(),
            tmdb_id: title["tmdbId"].as_i64(),
            tvdb_id: title["tvdbId"].as_i64(),
            imdb_id: text(&title["imdbId"]),
            season_number: number(&file["seasonNumber"]),
            episode_numbers: episode
                .and_then(|e| number(&e["episodeNumber"]))
                .into_iter()
                .collect(),
            relative_path: path.to_string(),
            folder: text(&title["path"]),
            episode_title: episode.and_then(|e| text(&e["title"])),
            size_bytes: 1,
            edition_label: String::new(),
            edition_marked: false,
            held: serde_json::to_value(
                singularr_core::naming::parse_library_name(last_segment(path)).to_release(),
            )
            .unwrap(),
            indexer_flags: None,
            media_info: Some(file["mediaInfo"].clone()),
            languages: Vec::new(),
            original_language: None,
            tags: Vec::new(),
            arr_quality: text(&file["quality"]["quality"]["name"]),
            arr_proper: revision["version"].as_i64().unwrap_or(1) > 1,
            arr_repack: revision["isRepack"].as_bool().unwrap_or(false),
            arr_group: text(&file["releaseGroup"]),
            arr_edition: text(&file["edition"]),
            arr_custom_formats: file["customFormats"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(|f| text(&f["name"]))
                .collect(),
        }
    }

    /// The custom formats a recorded `/customformat` answer writes into names.
    fn named_in(answer: &str) -> BTreeSet<String> {
        let all: Vec<Value> = serde_json::from_str(answer).unwrap();
        all.iter()
            .filter(|f| f["includeCustomFormatWhenRenaming"] == true)
            .filter_map(|f| f["name"].as_str().map(str::to_string))
            .collect()
    }

    /// The names a manager's format, translated, gives that differ from the files' names now.
    fn differences(
        kind: NameKind,
        format: &str,
        files: &[HeldFile],
        named: &BTreeSet<String>,
    ) -> Vec<(String, String)> {
        let translated = convention::from_manager(format);
        let all = names(kind, &translated.template, Colon::Smart, files, named);
        assert!(!all.is_empty(), "{kind:?}");
        all.into_iter()
            .filter(|n| n.current != n.result)
            .map(|n| (n.current, n.result))
            .collect()
    }

    #[test]
    fn radarr_s_own_format_names_the_files_radarr_named_as_they_are() {
        let naming: Value =
            serde_json::from_str(include_str!("../../tests/fixtures/radarr_naming.json")).unwrap();
        let named = named_in(include_str!(
            "../../tests/fixtures/radarr_customformat.json"
        ));
        let movies: Vec<Value> =
            serde_json::from_str(include_str!("../../tests/fixtures/radarr_named.json")).unwrap();
        let files: Vec<HeldFile> = movies
            .iter()
            .map(|m| recorded("movie", m, &m["movieFile"], None))
            .collect();
        for (kind, key) in [
            (NameKind::MovieFile, "standardMovieFormat"),
            (NameKind::MovieFolder, "movieFolderFormat"),
        ] {
            let wrong = differences(kind, naming[key].as_str().unwrap(), &files, &named);
            assert!(wrong.is_empty(), "{kind:?}: {wrong:#?}");
        }
        // The detailed preset writes what Radarr writes (Proper, HEVC, EAC3 Atmos 5.1) and
        // differs only where Radarr's format does: the title cleaned, custom formats named.
        let detailed = PRESETS[0].template(NameKind::MovieFile);
        let differ: Vec<String> =
            names(NameKind::MovieFile, detailed, Colon::Smart, &files, &named)
                .into_iter()
                .filter(|n| n.current != n.result)
                .map(|n| n.title)
                .collect();
        assert_eq!(
            differ,
            [
                "Mission: Impossible - Dead Reckoning Part One",
                "Am\u{e9}lie",
                "Ocean's Eleven"
            ]
        );
    }

    #[test]
    fn sonarr_s_own_format_names_the_files_sonarr_named_as_they_are() {
        let naming: Value =
            serde_json::from_str(include_str!("../../tests/fixtures/sonarr_naming.json")).unwrap();
        let named = named_in(include_str!(
            "../../tests/fixtures/sonarr_customformat.json"
        ));
        let answer: Value =
            serde_json::from_str(include_str!("../../tests/fixtures/sonarr_named.json")).unwrap();
        let files: Vec<HeldFile> = answer["episodefile"]
            .as_array()
            .unwrap()
            .iter()
            .map(|f| {
                let series = answer["series"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .find(|s| s["id"] == f["seriesId"])
                    .unwrap();
                let episode = answer["episode"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .find(|e| e["episodeFileId"] == f["id"]);
                recorded("show", series, f, episode)
            })
            .collect();
        for (kind, key) in [
            (NameKind::EpisodeFile, "standardEpisodeFormat"),
            (NameKind::SeriesFolder, "seriesFolderFormat"),
            (NameKind::SeasonFolder, "seasonFolderFormat"),
        ] {
            let wrong = differences(kind, naming[key].as_str().unwrap(), &files, &named);
            assert!(wrong.is_empty(), "{kind:?}: {wrong:#?}");
        }
    }

    #[test]
    fn a_manager_s_last_answer_is_used_however_old_with_when_it_was_read() {
        let Some(old) = Instant::now().checked_sub(MANAGER_KEEP * 10) else {
            return;
        };
        let read_at = Utc::now() - chrono::Duration::minutes(10);
        let mut fact: Fact<u32> = Fact::default();
        assert_eq!(fact.latest(), None, "never answered");
        fact.answer = Some(Answer {
            value: 7,
            at: old,
            read_at,
        });
        assert!(!fact.serves(), "older than the keep: it is asked again");
        assert_eq!(fact.latest(), Some((7, Some(read_at))));
        // It did not answer again: the last answer is still the one used, with its age.
        fact.failed = Some(Instant::now());
        assert!(fact.serves(), "resting after a failure");
        assert_eq!(fact.latest(), Some((7, Some(read_at))));
        fact.answer = Some(Answer {
            value: 8,
            at: Instant::now(),
            read_at: Utc::now(),
        });
        assert!(fact.serves());
        assert_eq!(fact.latest(), Some((8, None)), "a fresh answer says no age");
    }

    #[test]
    fn a_manager_s_preset_says_when_an_old_naming_was_read() {
        let read_at = DateTime::parse_from_rfc3339("2026-12-07T09:30:00Z")
            .unwrap()
            .with_timezone(&Utc);
        let manager = |read_at| FromManager {
            id: "from-radarr".to_string(),
            label: "From Radarr".to_string(),
            templates: vec![(NameKind::MovieFolder, "{Title} ({Year})".to_string())],
            dropped: Vec::new(),
            colon: Colon::Delete,
            colon_unmatched: false,
            read_at,
        };
        let presets = presets_json(&[manager(Some(read_at))]);
        assert_eq!(presets[0]["id"], "from-radarr");
        // The manager's preset says what the manager makes of a colon; Singularr's presets
        // name no rule, and keep the convention's.
        assert_eq!(presets[0]["colon"], "delete");
        assert_eq!(presets[0]["colonUnmatched"], false);
        assert!(presets[1].get("colon").is_none(), "{}", presets[1]);
        assert_eq!(presets[0]["readAt"], "2026-12-07T09:30:00Z");
        let presets = presets_json(&[manager(None)]);
        assert!(presets[0].get("readAt").is_none(), "{}", presets[0]);
    }

    #[test]
    fn the_openapi_document_lists_the_naming_routes() {
        let doc = serde_json::to_value(super::super::routes::openapi()).unwrap();
        for (path, method) in [
            ("/api/v1/naming", "get"),
            ("/api/v1/naming/presets", "get"),
            ("/api/v1/naming/{kind}", "put"),
            ("/api/v1/naming/preview", "post"),
            ("/api/v1/titles/{id}/rename-preview", "get"),
        ] {
            assert!(doc["paths"][path][method].is_object(), "{method} {path}");
        }
    }
}
