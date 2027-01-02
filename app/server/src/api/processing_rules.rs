//! The `/api/v1/processing/rules` routes: Singularr's own processing rules, their versions, what
//! a draft would match now, what each rule sent or would have sent, and a rule run on request.
//!
//! Reading needs a caller with `read`. Saving, removing and running a rule are the owner's
//! alone, each journaled (`processing_rule_saved`, `processing_rule_removed`; a confirmed send is
//! a `processing_sent` event in the rule's name). A rule is checked when it is saved: its service
//! is a configured processing service and its flow one that service offers, its conditions ask
//! something of the file, and the traits it names are the policy's.
//!
//! A rule may name one of Singularr's flows instead: its service is `singularr` and its flow the
//! flow's key, one in force when it is saved. Switching it on and running it need the
//! `processing` grant's `runs` and the flow's worker's `enqueue`; an on rule queues runs of the
//! class `rule` (`crate::processing::triggers`).

use super::processing::{RunTitle, not_allowed, problem};
use super::routes::{ApiJson, ApiPath, ApiQuery};
use super::state::AppState;
use crate::core::auth::Caller;
use crate::core::error::{AppError, AppResult};
use crate::core::journal::event;
use crate::core::model::{Area, Need};
use crate::core::schema::ProblemDoc;
use crate::engines::access::read_only_words;
use crate::processing::controller_acts::ENQUEUE;
use crate::processing::model::{Run, file_name};
use crate::processing::rules::{
    self, AT_ONCE, AT_ONCE_MAX, ON_IMPORT, ON_LIBRARY, ON_REQUEST, REQUEST_MAX, RuleBody,
    RuleConditions, RuleRow,
};
use crate::processing::triggers::{self, SINGULARR};
use crate::processing::{flows, protections, store};
use axum::extract::State;
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Extension, Json, Router};
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::collections::{BTreeMap, HashMap};
use utoipa::{IntoParams, OpenApi, ToSchema};

/// Files a preview lists, at most; `count` says how many match.
const PREVIEW_SHOWN: usize = 100;
/// Entries of a log on one page by default, and at most.
const LOG_DEFAULT: i64 = 100;
const LOG_MAX: i64 = 500;
/// The eight outcomes of a rule's entry: a claim stays `sending` until its act settles it; a run a
/// rule queued is `queued`.
const OUTCOMES: [&str; 8] = [
    "shadow", "held", "skipped", "sending", "sent", "queued", "refused", "failed",
];

/// How many entries of each outcome.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, ToSchema)]
pub struct OutcomeCounts {
    pub shadow: i64,
    pub held: i64,
    pub skipped: i64,
    pub sending: i64,
    pub sent: i64,
    pub queued: i64,
    pub refused: i64,
    pub failed: i64,
}

impl OutcomeCounts {
    fn add(&mut self, outcome: &str, n: i64) {
        let slot = match outcome {
            "shadow" => &mut self.shadow,
            "held" => &mut self.held,
            "skipped" => &mut self.skipped,
            "sending" => &mut self.sending,
            "sent" => &mut self.sent,
            "queued" => &mut self.queued,
            "refused" => &mut self.refused,
            "failed" => &mut self.failed,
            _ => return,
        };
        *slot += n;
    }
}

/// Where a rule that works through the libraries stands.
#[derive(Debug, Clone, Default, PartialEq, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct LibraryView {
    /// Files of the rule open now.
    pub open: i64,
    /// Matches still to check in this round. Eligibility is unknown.
    pub left: usize,
    /// When the round reached the last file. Null while it goes on.
    pub ended: Option<DateTime<Utc>>,
    /// Files that could not start in this round, counted by reason.
    pub held: BTreeMap<String, usize>,
    /// Why the rule starts nothing now.
    pub waits: Option<String>,
}

/// A rule, with its service's and flow's names and what its log holds.
#[derive(Debug, Clone, PartialEq, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct RuleView {
    pub id: i64,
    /// Whether this caller can run the enabled rule with the integration's current send access.
    pub can_run: bool,
    pub name: String,
    pub enabled: bool,
    /// `import`, `request` or `library`.
    pub when: String,
    /// The most files of a `library` rule open at the same time.
    pub at_once: Option<u32>,
    /// Where a `library` rule stands. Null for every other rule.
    pub library: Option<LibraryView>,
    pub conditions: RuleConditions,
    /// The service's integration id, and its name.
    pub service: String,
    pub service_name: String,
    pub flow: String,
    pub flow_label: String,
    pub version: i32,
    pub created_at: DateTime<Utc>,
    #[serde(serialize_with = "singularr_platform::auth::serialize_actor")]
    pub created_by: String,
    pub updated_at: DateTime<Utc>,
    #[serde(serialize_with = "singularr_platform::auth::serialize_actor")]
    pub updated_by: String,
    /// What its log holds, by outcome.
    pub counts: OutcomeCounts,
    /// When it last matched a file.
    pub last_match: Option<DateTime<Utc>>,
}

/// One version of a rule as it was saved.
#[derive(Debug, Clone, PartialEq, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct VersionView {
    pub version: i32,
    #[schema(value_type = Object)]
    pub body: serde_json::Value,
    pub saved_at: DateTime<Utc>,
    #[serde(serialize_with = "singularr_platform::auth::serialize_actor")]
    pub saved_by: String,
}

/// `GET /api/v1/processing/rules/{id}`: a rule and every version it had, newest first.
#[derive(Debug, Clone, PartialEq, Serialize, ToSchema)]
pub struct RuleDetail {
    #[serde(flatten)]
    pub rule: RuleView,
    pub versions: Vec<VersionView>,
}

/// `GET /api/v1/processing/rules`.
#[derive(Debug, Clone, PartialEq, Serialize, ToSchema)]
pub struct RuleList {
    pub rules: Vec<RuleView>,
}

/// `POST /api/v1/processing/rules/preview`: a draft's conditions.
#[derive(Debug, Clone, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct PreviewRequest {
    pub conditions: RuleConditions,
}

/// A file of the library a rule matches.
#[derive(Debug, Clone, PartialEq, Serialize, ToSchema)]
pub struct MatchView {
    pub title: RunTitle,
    /// The file's name and its whole path.
    pub file: String,
    pub path: Option<String>,
    pub library: String,
    pub size: i64,
    /// Why it matches, in the condition language's words.
    pub evidence: String,
}

/// What a draft matches now.
#[derive(Debug, Clone, PartialEq, Serialize, ToSchema)]
pub struct PreviewAnswer {
    /// Every file it matches.
    pub count: usize,
    /// The first hundred of them, in the catalog's order.
    pub files: Vec<MatchView>,
}

/// What the service did on its own for the file of an entry: its newest run of that file that
/// no rule sent.
#[derive(Debug, Clone, PartialEq, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct ServiceDid {
    pub run: String,
    pub flow: String,
    pub state: String,
    pub at: DateTime<Utc>,
    /// What started it, in the service's own words.
    pub trigger: String,
}

/// One entry of a rule's log.
#[derive(Debug, Clone, PartialEq, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct LogView {
    /// The receipt of a held import that can be checked again. The server
    /// rechecks the rule, file and the caller when a retry is requested.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub retry_entry: Option<String>,
    pub at: DateTime<Utc>,
    /// `shadow`, `held`, `skipped`, `sending`, `sent`, `queued`, `refused` or `failed`.
    pub outcome: String,
    /// A send not confirmed: its row is in `sending` and its act is unknown. The page offers to
    /// mark it not sent (`POST /api/v1/acts/{id}/not-sent`). The act holds the file until then.
    pub attention: bool,
    /// A send the owner marked not sent: its row is `failed`. The page offers to send the file
    /// again.
    pub marked_not_sent: bool,
    /// The act of a claim's send (`GET /api/v1/acts/{id}`).
    pub act: Option<i64>,
    /// Why it was held, skipped, refused or failed, in a few words. A claim's says why it stays
    /// in `sending`.
    pub detail: Option<String>,
    pub evidence: Option<String>,
    pub file: String,
    pub path: String,
    pub title: Option<RunTitle>,
    pub flow: String,
    /// The version of the rule that decided.
    pub version: i32,
    /// The import the file came with; null for a run on request.
    pub event: Option<i64>,
    /// The run a send opened, or the run a rule on one of Singularr's flows queued.
    pub run: Option<String>,
    /// What the service did on its own for the same file. Null when it did nothing known.
    pub service_did: Option<ServiceDid>,
}

/// `GET /api/v1/processing/rules/{id}/log`.
#[derive(Debug, Clone, PartialEq, Serialize, ToSchema)]
pub struct LogPage {
    /// Use as the before parameter for the next page of older decisions.
    #[serde(skip_serializing_if = "Option::is_none", rename = "nextBefore")]
    pub next_before: Option<String>,
    pub entries: Vec<LogView>,
    pub counts: OutcomeCounts,
}

#[derive(Debug, Clone, Default, Deserialize, IntoParams)]
#[into_params(parameter_in = Query)]
pub struct LogQuery {
    /// The entry returned as nextBefore on the previous page.
    pub before: Option<i64>,
    /// Entries, newest first: 100 when left out, at most 500.
    #[param(value_type = Option<i64>)]
    pub limit: Option<String>,
}

/// `POST /api/v1/processing/rules/{id}/run`: what a run on request did.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, ToSchema)]
pub struct RunAnswer {
    /// Matching files counted at the start of this sweep.
    pub matched: usize,
    /// Files evaluated and logged in this request, up to 100.
    pub logged: usize,
    /// Files queued for a run or send in this request, up to 50.
    pub sent: usize,
    /// Files skipped in this request, counted by reason.
    pub skipped: BTreeMap<String, usize>,
    /// Files held in this request, counted by reason.
    pub held: BTreeMap<String, usize>,
    /// Estimated matches still to check in this sweep. Eligibility is unknown.
    pub left: usize,
}

/// Singularr's flows in force, by key: each with its name and the worker it was last applied to.
type FlowInfo = HashMap<String, (String, Option<String>)>;

async fn flow_info(state: &AppState) -> AppResult<FlowInfo> {
    // The processing setup in force, as Process reads it.
    let folder =
        Some(flows::setup(state.config.flows_path.as_deref(), &state.settings, false).await);
    let mut info = HashMap::new();
    for f in flows::in_force(
        &state.pool,
        flows::origin(&state.settings),
        folder.as_deref(),
    )
    .await?
    {
        let worker = store::last_apply(&state.pool, &f.flow.key)
            .await?
            .map(|a| a.integration);
        info.insert(f.flow.key.clone(), (f.flow.name.clone(), worker));
    }
    Ok(info)
}

/// The worker a rule on one of Singularr's flows queues its runs on: the one the flow was last
/// applied to.
fn worker_of<'a>(rule_flow: &str, info: &'a FlowInfo) -> Option<&'a str> {
    info.get(rule_flow).and_then(|(_, w)| w.as_deref())
}

/// What switching a rule on or running it needs of the caller: a bridge's `send`; for one of
/// Singularr's flows, the `runs` change and the worker's `enqueue`.
fn may_start(caller: &Caller, service: &str, flow: &str, info: &FlowInfo) -> AppResult<()> {
    if service != SINGULARR {
        return caller.may(Need::act(Area::Processing, service, "send"));
    }
    caller.may(Need::change(Area::Processing, "runs"))?;
    if let Some(worker) = worker_of(flow, info) {
        caller.may(Need::act(Area::Processing, worker, ENQUEUE))?;
    }
    Ok(())
}

/// The names of a rule's service and flow, from the configuration and the adapter; for one of
/// Singularr's flows, Singularr and the flow's name.
fn names(state: &AppState, rule: &RuleRow, info: &FlowInfo) -> (String, String) {
    if rule.service == SINGULARR {
        let flow = info
            .get(&rule.flow)
            .map(|(name, _)| name.clone())
            .unwrap_or_else(|| rule.flow.clone());
        return ("Singularr".to_string(), flow);
    }
    let service = state
        .config
        .integration(&rule.service)
        .map(|i| i.name.clone())
        .unwrap_or_else(|| rule.service.clone());
    let flow = state
        .engines
        .processor(&rule.service)
        .map(|p| p.flow_label(&rule.flow))
        .unwrap_or_else(|| rule.flow.clone());
    (service, flow)
}

/// Where the rules that work through the libraries stand, by rule.
async fn library_views(state: &AppState, all: &[RuleRow]) -> AppResult<HashMap<i64, LibraryView>> {
    let mut out = HashMap::new();
    let working: Vec<&RuleRow> = all.iter().filter(|r| r.run_on == ON_LIBRARY).collect();
    if working.is_empty() {
        return Ok(out);
    }
    let ids: Vec<i64> = working.iter().map(|r| r.id).collect();
    let open: HashMap<i64, i64> = store::open_of_rules(&state.pool, &ids)
        .await?
        .into_iter()
        .collect();
    for rule in working {
        let round =
            crate::core::markers::get(&state.pool, "processing", &rules::library_marker(rule.id))
                .await?
                .and_then(|m| rules::library_round(&m, rule.version))
                .unwrap_or_default();
        let open = open.get(&rule.id).copied().unwrap_or(0);
        let full = rule.at_once.is_some_and(|most| open >= i64::from(most));
        out.insert(
            rule.id,
            LibraryView {
                open,
                left: round.left,
                ended: round.ended,
                held: round.held,
                // What it waited for is over once its files are open.
                waits: round.waits.filter(|_| !full),
            },
        );
    }
    Ok(out)
}

fn view(
    state: &AppState,
    caller: &Caller,
    rule: &RuleRow,
    counts: &[store::LogCount],
    info: &FlowInfo,
    libraries: &HashMap<i64, LibraryView>,
) -> RuleView {
    let (service_name, flow_label) = names(state, rule, info);
    let mut c = OutcomeCounts::default();
    let mut last: Option<DateTime<Utc>> = None;
    for n in counts.iter().filter(|n| n.rule_id == rule.id) {
        c.add(&n.outcome, n.entries);
        last = last.max(n.last);
    }
    RuleView {
        id: rule.id,
        can_run: rule.enabled
            && if rule.service == SINGULARR {
                worker_of(&rule.flow, info)
                    .is_some_and(|w| state.engines.access.of(w).allows(ENQUEUE))
            } else {
                state.engines.access.of(&rule.service).allows("send")
            }
            && may_start(caller, &rule.service, &rule.flow, info).is_ok(),
        name: rule.name.clone(),
        enabled: rule.enabled,
        when: rule.run_on.clone(),
        at_once: rule.at_once.and_then(|n| u32::try_from(n).ok()),
        library: libraries.get(&rule.id).cloned(),
        conditions: rule.conditions.clone(),
        service: rule.service.clone(),
        service_name,
        flow: rule.flow.clone(),
        flow_label,
        version: rule.version,
        created_at: rule.created_at,
        created_by: rule.created_by.clone(),
        updated_at: rule.updated_at,
        updated_by: rule.updated_by.clone(),
        counts: c,
        last_match: last,
    }
}

/// A rule as it may be saved: its words trimmed, and every part checked.
fn checked(state: &AppState, mut body: RuleBody, info: &FlowInfo) -> AppResult<RuleBody> {
    body.name = body.name.trim().to_string();
    body.service = body.service.trim().to_string();
    body.flow = body.flow.trim().to_string();
    if body.name.is_empty() || body.name.chars().count() > 120 {
        return Err(AppError::bad_request("`name` is 1 to 120 characters."));
    }
    if ![ON_IMPORT, ON_REQUEST, ON_LIBRARY].contains(&body.when.as_str()) {
        return Err(AppError::bad_request(format!(
            "`when` is import, request or library, not `{}`.",
            body.when
        )));
    }
    body.at_once = if body.when == ON_LIBRARY {
        let most = body.at_once.unwrap_or(AT_ONCE);
        if !(1..=AT_ONCE_MAX).contains(&most) {
            return Err(AppError::bad_request(format!(
                "`atOnce` is a whole number from 1 to {AT_ONCE_MAX}."
            )));
        }
        Some(most)
    } else {
        None
    };
    if body.service == SINGULARR {
        // One of Singularr's flows, by its key: one in force.
        if !info.contains_key(&body.flow) {
            let mut keys: Vec<&str> = info.keys().map(String::as_str).collect();
            keys.sort_unstable();
            return Err(AppError::bad_request(if keys.is_empty() {
                "Singularr has no flow.".to_string()
            } else {
                format!("`flow` is one of {}, not `{}`.", keys.join(", "), body.flow)
            }));
        }
    } else {
        let processor = state.engines.processor(&body.service).ok_or_else(|| {
            AppError::bad_request(format!(
                "`service` is singularr or a configured processing service, not `{}`.",
                body.service
            ))
        })?;
        let flows = processor.flows();
        if !flows.iter().any(|f| f.id == body.flow) {
            let ids: Vec<&str> = flows.iter().map(|f| f.id.as_str()).collect();
            return Err(AppError::bad_request(if ids.is_empty() {
                format!("`{}` offers no flow.", body.service)
            } else {
                format!("`flow` is one of {}, not `{}`.", ids.join(", "), body.flow)
            }));
        }
    }
    let c = &body.conditions;
    if c.is_empty() {
        return Err(AppError::bad_request(
            "A rule needs at least one condition.",
        ));
    }
    let active = state.policy.current();
    let policy = &active.policy;
    if let Some(unknown) = c
        .traits
        .iter()
        .find(|t| !policy.traits.iter().any(|p| &p.id == *t))
    {
        return Err(AppError::bad_request(format!(
            "There is no trait `{unknown}` in the policy."
        )));
    }
    if [c.min_bitrate, c.max_bitrate]
        .into_iter()
        .flatten()
        .any(|b| !b.is_finite() || b < 0.0)
    {
        return Err(AppError::bad_request(
            "A bitrate is a number of Mbit/s, 0 or more.",
        ));
    }
    Ok(body)
}

/// Save a rule's change with its event in one transaction.
async fn journaled(
    state: &AppState,
    actor: &str,
    kind: &str,
    rule: &RuleRow,
    extra: serde_json::Value,
) -> AppResult<()> {
    let mut tx = state.journal.begin(&state.pool).await?;
    let mut body = json!({
        "rule": rule.id, "name": rule.name, "version": rule.version, "enabled": rule.enabled,
        "when": rule.run_on, "service": rule.service, "flow": rule.flow,
    });
    if let (Some(into), serde_json::Value::Object(more)) = (body.as_object_mut(), extra) {
        into.extend(more);
    }
    tx.append_one(event(kind, "rule", rule.id, actor, body))
        .await?;
    tx.commit().await?;
    Ok(())
}

// Handlers ------------------------------------------------------------------------------------

/// Review all movie import checks, including missing settings, schedules
/// and inventories. Reads the local database only. Owner only.
#[utoipa::path(get,path="/api/v1/processing/rules/movie-review",tag="processing",
    responses((status=200,body=crate::catalog::movie_imports::observations::MovieCheckReview),
    (status=401,body=ProblemDoc),(status=403,body=ProblemDoc)))]
async fn movie_review(
    State(state): State<AppState>,
) -> AppResult<Json<crate::catalog::movie_imports::observations::MovieCheckReview>> {
    Ok(Json(
        crate::catalog::movie_imports::observations::review(&state.pool, &state.settings).await?,
    ))
}

/// Successful automatic reads and previews for each current movie import
/// check and source. A quiet read counts only as a read. Owner only.
#[utoipa::path(get,path="/api/v1/processing/rules/movie-observations",tag="processing",
    responses((status=200,body=Vec<crate::catalog::movie_imports::observations::Observation>),
    (status=401,body=ProblemDoc),(status=403,body=ProblemDoc)))]
async fn movie_observations(
    State(state): State<AppState>,
) -> AppResult<Json<Vec<crate::catalog::movie_imports::observations::Observation>>> {
    Ok(Json(
        crate::catalog::movie_imports::observations::current(&state.pool, &state.settings).await?,
    ))
}

/// Every processing rule, oldest first, with what its log holds.
#[utoipa::path(get, path = "/api/v1/processing/rules", tag = "processing",
    responses((status = 200, body = RuleList), (status = 401, body = ProblemDoc)))]
async fn rules_list(
    State(state): State<AppState>,
    Extension(caller): Extension<Caller>,
) -> AppResult<Json<RuleList>> {
    let counts = store::log_counts(&state.pool).await?;
    let rules = store::rules(&state.pool).await?;
    let info = flow_info(&state).await?;
    let libraries = library_views(&state, &rules).await?;
    Ok(Json(RuleList {
        rules: rules
            .iter()
            .map(|r| view(&state, &caller, r, &counts, &info, &libraries))
            .collect(),
    }))
}

/// One rule, with every version it had.
#[utoipa::path(get, path = "/api/v1/processing/rules/{id}", tag = "processing",
    params(("id" = i64, Path, description = "The rule's id")),
    responses((status = 200, body = RuleDetail), (status = 404, body = ProblemDoc), (status = 401, body = ProblemDoc)))]
async fn rules_one(
    State(state): State<AppState>,
    Extension(caller): Extension<Caller>,
    ApiPath(id): ApiPath<i64>,
) -> AppResult<Json<RuleDetail>> {
    let rule = store::rule(&state.pool, id)
        .await?
        .ok_or_else(|| AppError::not_found(format!("There is no rule {id}.")))?;
    let counts = store::log_counts(&state.pool).await?;
    let versions = store::rule_versions(&state.pool, id).await?;
    let info = flow_info(&state).await?;
    let libraries = library_views(&state, std::slice::from_ref(&rule)).await?;
    Ok(Json(RuleDetail {
        rule: view(&state, &caller, &rule, &counts, &info, &libraries),
        versions: versions
            .into_iter()
            .map(|v| VersionView {
                version: v.version,
                body: v.body,
                saved_at: v.saved_at,
                saved_by: v.saved_by,
            })
            .collect(),
    }))
}

/// Add a rule. An import rule that is off only watches: its log says what it
/// would have sent.
#[utoipa::path(post, path = "/api/v1/processing/rules", tag = "processing", request_body = RuleBody,
    responses((status = 201, body = RuleView), (status = 400, body = ProblemDoc), (status = 403, body = ProblemDoc), (status = 401, body = ProblemDoc)))]
async fn rules_add(
    State(state): State<AppState>,
    Extension(caller): Extension<Caller>,
    ApiJson(body): ApiJson<RuleBody>,
) -> AppResult<Response> {
    let info = flow_info(&state).await?;
    let body = checked(&state, body, &info)?;
    if body.enabled {
        may_start(&caller, &body.service, &body.flow, &info)?;
    }
    let actor = caller.actor();
    let mut conn = state.pool.acquire().await?;
    let rule = store::insert_rule(&mut conn, &body, &actor).await?;
    drop(conn);
    journaled(
        &state,
        &actor,
        "processing_rule_saved",
        &rule,
        json!({"created": true}),
    )
    .await?;
    let libraries = library_views(&state, std::slice::from_ref(&rule)).await?;
    Ok((
        StatusCode::CREATED,
        Json(view(&state, &caller, &rule, &[], &info, &libraries)),
    )
        .into_response())
}

/// Save a rule again: its next version.
#[utoipa::path(put, path = "/api/v1/processing/rules/{id}", tag = "processing", request_body = RuleBody,
    params(("id" = i64, Path, description = "The rule's id")),
    responses((status = 200, body = RuleView), (status = 400, body = ProblemDoc), (status = 403, body = ProblemDoc),
        (status = 404, body = ProblemDoc), (status = 401, body = ProblemDoc)))]
async fn rules_save(
    State(state): State<AppState>,
    Extension(caller): Extension<Caller>,
    ApiPath(id): ApiPath<i64>,
    ApiJson(body): ApiJson<RuleBody>,
) -> AppResult<Json<RuleView>> {
    let info = flow_info(&state).await?;
    let body = checked(&state, body, &info)?;
    if body.enabled {
        may_start(&caller, &body.service, &body.flow, &info)?;
    }
    let actor = caller.actor();
    let mut conn = state.pool.acquire().await?;
    let rule = store::update_rule(&mut conn, id, &body, &actor)
        .await?
        .ok_or_else(|| AppError::not_found(format!("There is no rule {id}.")))?;
    drop(conn);
    journaled(
        &state,
        &actor,
        "processing_rule_saved",
        &rule,
        json!({"created": false}),
    )
    .await?;
    let counts = store::log_counts(&state.pool).await?;
    let libraries = library_views(&state, std::slice::from_ref(&rule)).await?;
    Ok(Json(view(
        &state, &caller, &rule, &counts, &info, &libraries,
    )))
}

/// Remove a rule: it is never evaluated again; its log and versions stay.
#[utoipa::path(delete, path = "/api/v1/processing/rules/{id}", tag = "processing",
    params(("id" = i64, Path, description = "The rule's id")),
    responses((status = 204, description = "Removed"), (status = 403, body = ProblemDoc), (status = 404, body = ProblemDoc), (status = 401, body = ProblemDoc)))]
async fn rules_remove(
    State(state): State<AppState>,
    Extension(caller): Extension<Caller>,
    ApiPath(id): ApiPath<i64>,
) -> AppResult<StatusCode> {
    let actor = caller.actor();
    let mut conn = state.pool.acquire().await?;
    let rule = store::remove_rule(&mut conn, id, &actor)
        .await?
        .ok_or_else(|| AppError::not_found(format!("There is no rule {id}.")))?;
    drop(conn);
    journaled(&state, &actor, "processing_rule_removed", &rule, json!({})).await?;
    Ok(StatusCode::NO_CONTENT)
}

/// The library files a draft's conditions match now, with a count. Nothing is sent or saved.
///
/// A minimum demand count includes accepted reports for each title in the last seven days.
#[utoipa::path(post, path = "/api/v1/processing/rules/preview", tag = "processing", request_body = PreviewRequest,
    responses((status = 200, body = PreviewAnswer), (status = 400, body = ProblemDoc), (status = 401, body = ProblemDoc)))]
async fn rules_preview(
    State(state): State<AppState>,
    ApiJson(body): ApiJson<PreviewRequest>,
) -> AppResult<Json<PreviewAnswer>> {
    let active = state.policy.current();
    let (count, found) =
        rules::matching(&state.pool, &body.conditions, &active.policy, PREVIEW_SHOWN).await?;
    let ids: Vec<i64> = found.iter().map(|(f, _)| f.title.id).collect();
    let cards: HashMap<i64, RunTitle> = super::processing::run_titles(&state, &ids).await?;
    Ok(Json(PreviewAnswer {
        count,
        files: found
            .into_iter()
            .map(|(f, evidence)| MatchView {
                title: cards.get(&f.title.id).cloned().unwrap_or_else(|| RunTitle {
                    id: None,
                    kind: f.title.kind.clone(),
                    title: f.title.title.clone(),
                    year: f.title.year,
                    poster: None,
                }),
                file: f
                    .path
                    .as_deref()
                    .map(|p| file_name(p).to_string())
                    .unwrap_or_default(),
                path: f.path,
                library: f.library,
                size: f.size,
                evidence,
            })
            .collect(),
    }))
}

/// What the service did on its own for each file: its newest run whose source is that file and
/// that no rule sent, by (title, file name).
fn service_runs(runs: Vec<Run>) -> HashMap<(i64, String), ServiceDid> {
    let mut out = HashMap::new();
    for r in runs {
        let (Some(title), Some(source)) = (r.title_id, r.source_path.as_deref()) else {
            continue;
        };
        if r.trigger.starts_with(crate::engines::bridge::API_TRIGGER) {
            continue;
        }
        out.entry((title, file_name(source).to_string()))
            .or_insert(ServiceDid {
                run: r.id.clone(),
                flow: r.flow.clone(),
                state: r.state.clone(),
                at: r.created_at,
                trigger: r.trigger.clone(),
            });
    }
    out
}

/// A rule's log, newest first: what it sent and what it would have sent, each entry with what
/// the service did on its own for the same file.
#[utoipa::path(get, path = "/api/v1/processing/rules/{id}/log", tag = "processing", params(("id" = i64, Path, description = "The rule's id"), LogQuery),
    responses((status = 200, body = LogPage), (status = 404, body = ProblemDoc), (status = 401, body = ProblemDoc)))]
async fn rules_log(
    State(state): State<AppState>,
    ApiPath(id): ApiPath<i64>,
    ApiQuery(q): ApiQuery<LogQuery>,
) -> AppResult<Json<LogPage>> {
    let rule = store::rule(&state.pool, id)
        .await?
        .ok_or_else(|| AppError::not_found(format!("There is no rule {id}.")))?;
    let limit = match q.limit.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        None => LOG_DEFAULT,
        Some(n) => n
            .parse::<i64>()
            .map_err(|_| AppError::bad_request(format!("`limit` is a whole number, not `{n}`.")))?,
    }
    .clamp(1, LOG_MAX);
    let mut rows = store::rule_log_before(&state.pool, id, limit + 1, q.before).await?;
    let next_before = if rows.len() > limit as usize {
        rows.pop();
        rows.last().map(|r| r.id.to_string())
    } else {
        None
    };
    let receipts = {
        let ids: Vec<i64> = rows.iter().map(|r| r.id).collect();
        let mut conn = state.pool.acquire().await?;
        store::held_imports(&mut conn, &rule, &ids).await?
    };
    let mut counts = OutcomeCounts::default();
    for n in store::log_counts(&state.pool)
        .await?
        .iter()
        .filter(|n| n.rule_id == id && OUTCOMES.contains(&n.outcome.as_str()))
    {
        counts.add(&n.outcome, n.entries);
    }
    let mut titles: Vec<i64> = rows.iter().filter_map(|r| r.title_id).collect();
    titles.sort_unstable();
    titles.dedup();
    let cards = super::processing::run_titles(&state, &titles).await?;
    let did = service_runs(store::of_titles(&state.pool, &titles, 2000).await?);
    Ok(Json(LogPage {
        next_before,
        entries: rows
            .into_iter()
            .map(|r| {
                let file = file_name(&r.path).to_string();
                LogView {
                    retry_entry: receipts
                        .iter()
                        .find(|e| e.id == r.id)
                        .map(|e| e.id.to_string()),
                    service_did: r
                        .title_id
                        .and_then(|t| did.get(&(t, file.clone())))
                        .filter(|d| Some(&d.run) != r.run_id.as_ref())
                        .cloned(),
                    title: r.title_id.and_then(|t| cards.get(&t).cloned()),
                    attention: r.attention,
                    marked_not_sent: r.marked_not_sent,
                    act: r.act_id,
                    at: r.at,
                    outcome: r.outcome,
                    detail: r.detail,
                    evidence: r.evidence,
                    file,
                    path: r.path,
                    flow: r.flow,
                    version: r.rule_version,
                    event: r.event_id,
                    run: r.run_id,
                }
            })
            .collect(),
        counts,
    }))
}

/// Check up to 100 unclaimed matches now. Queue at most 50 files and log each decision. For a rule that is on, while Singularr may act on its
/// service, and for a key whose `processing` grant covers the service's `send`; for a rule on one
/// of Singularr's flows, its `runs` and the worker's `enqueue`. A `library` rule starts at most
/// what its `atOnce` leaves, and logs only what it starts.
#[utoipa::path(post, path = "/api/v1/processing/rules/{id}/run", tag = "processing",
    params(("id" = i64, Path, description = "The rule's id")),
    responses((status = 200, body = RunAnswer),
        (status = 403, description = "A key whose grants leave the service's `send` out (for one of Singularr's flows, `runs` or the worker's `enqueue`); or `singularr.not_allowed`: the service is read-only", body = ProblemDoc),
        (status = 404, body = ProblemDoc), (status = 409, description = "`singularr.conflict`: the rule is off", body = ProblemDoc),
        (status = 401, body = ProblemDoc)))]
async fn rules_run(
    State(state): State<AppState>,
    Extension(caller): Extension<Caller>,
    ApiPath(id): ApiPath<i64>,
) -> AppResult<Response> {
    let rule = store::rule(&state.pool, id)
        .await?
        .ok_or_else(|| AppError::not_found(format!("There is no rule {id}.")))?;
    let info = flow_info(&state).await?;
    may_start(&caller, &rule.service, &rule.flow, &info)?;
    if !rule.enabled {
        return Ok(problem(
            StatusCode::CONFLICT,
            "singularr.conflict",
            "Rule is off",
            "Rule is off.",
        ));
    }
    // The service whose access the rule's acts need: a bridge's `send`, or the worker's
    // `enqueue` for one of Singularr's flows. A flow not applied holds each file, with why.
    let (service, action) = if rule.service == SINGULARR {
        (worker_of(&rule.flow, &info), ENQUEUE)
    } else {
        (Some(rule.service.as_str()), "send")
    };
    if let Some(service) = service {
        let name = state
            .config
            .integration(service)
            .map(|i| i.name.clone())
            .unwrap_or_else(|| service.to_string());
        let access = state.engines.access.of(service);
        if !access.allows(action) {
            return Ok(not_allowed(read_only_words(access.label(action), &name)));
        }
    }
    // A manager tag a processing service names protects its titles once, before any rule runs.
    protections::read_ready_tags(&state.pool, &state.engines).await?;
    let active = state.policy.current();
    let starter = super::processing_runs::RuleStarter(state.clone());
    let ran = match rules::request_run_with(
        &state.pool,
        &state.journal,
        &state.engines,
        &active.policy,
        &rule,
        state.config.sync.enabled,
        &state.outbox(),
        &caller.actor(),
        Some(&starter as &dyn triggers::Starter),
    )
    .await
    {
        Ok(ran) => ran,
        Err(rules::RequestRunError::Changed) => {
            return Ok(problem(
                StatusCode::CONFLICT,
                "singularr.conflict",
                "Rule changed",
                "The rule or its batch changed. Reload before running again.",
            ));
        }
        Err(error) => return Err(AppError::Internal(error.to_string())),
    };
    debug_assert!(ran.sent <= REQUEST_MAX);
    debug_assert!(ran.logged <= rules::REQUEST_DECISIONS);
    Ok(Json(RunAnswer {
        matched: ran.matched,
        logged: ran.logged,
        sent: ran.sent,
        skipped: ran.skipped,
        held: ran.held,
        left: ran.left,
    })
    .into_response())
}

/// The run opened for a single import.
#[derive(Debug, Serialize, ToSchema)]
pub struct ImportRetry {
    pub run: String,
}

/// Check a held import again without replaying the rest of the rule. Use only
/// the receipt returned in `retryEntry`. The same import cannot be claimed twice.
#[utoipa::path(post,path="/api/v1/processing/rules/{id}/log/{entry}/retry",tag="processing",
    params(("id" = i64,Path,description = "The rule's id"),("entry" = i64,Path,description = "The held import receipt")),
    responses((status = 200,body = ImportRetry),(status = 401,body = ProblemDoc),
        (status = 403,body = ProblemDoc),(status = 404,body = ProblemDoc),
        (status = 409,description = "The entry changed or the file cannot be queued",body = ProblemDoc)))]
async fn retry_import(
    State(state): State<AppState>,
    Extension(caller): Extension<Caller>,
    ApiPath((id, entry)): ApiPath<(i64, i64)>,
) -> AppResult<Response> {
    let rule = store::rule(&state.pool, id)
        .await?
        .ok_or_else(|| AppError::not_found(format!("There is no rule {id}.")))?;
    let changed = || {
        problem(
            StatusCode::CONFLICT,
            "singularr.conflict",
            "Import changed",
            "This import is no longer available to retry. Reload the rule log.",
        )
    };
    if !rule.enabled || rule.run_on != ON_IMPORT || !triggers::names_a_flow(&rule) {
        return Ok(changed());
    }
    let info = flow_info(&state).await?;
    may_start(&caller, &rule.service, &rule.flow, &info)?;
    let active = state.policy.current();
    let starter = super::processing_runs::RuleStarter(state.clone());
    match rules::retry_import(
        &state.pool,
        &state.journal,
        &state.engines,
        &active.policy,
        &rule,
        entry,
        state.config.sync.enabled,
        &state.outbox(),
        &caller.actor(),
        &starter,
    )
    .await
    {
        Ok(Some(run)) => Ok(Json(ImportRetry { run }).into_response()),
        Ok(None) => Ok(problem(
            StatusCode::CONFLICT,
            "singularr.conflict",
            "Import still held",
            "The file could not be queued. Check the rule conditions, title protection, active runs, the source file and processing access.",
        )),
        Err(rules::RequestRunError::Changed) => Ok(changed()),
        Err(e @ rules::RequestRunError::Demand) => Ok(problem(
            StatusCode::CONFLICT,
            "singularr.conflict",
            "Import still held",
            e.to_string(),
        )),
        Err(e) => Err(AppError::Internal(e.to_string())),
    }
}

/// The processing rules routes, relative to `/api/v1`.
pub fn router() -> Router<AppState> {
    Router::new()
        .route("/processing/rules", get(rules_list).post(rules_add))
        .route("/processing/rules/preview", post(rules_preview))
        .route("/processing/rules/movie-review", get(movie_review))
        .route(
            "/processing/rules/movie-observations",
            get(movie_observations),
        )
        .route(
            "/processing/rules/{id}",
            get(rules_one).put(rules_save).delete(rules_remove),
        )
        .route("/processing/rules/{id}/log", get(rules_log))
        .route("/processing/rules/{id}/run", post(rules_run))
        .route(
            "/processing/rules/{id}/log/{entry}/retry",
            post(retry_import),
        )
}

#[derive(OpenApi)]
#[openapi(paths(
    rules_list,
    movie_observations,
    movie_review,
    rules_one,
    rules_add,
    rules_save,
    rules_remove,
    rules_preview,
    rules_log,
    rules_run,
    retry_import
))]
struct RulesDoc;

/// The processing rules routes' part of the OpenAPI document.
pub fn openapi() -> utoipa::openapi::OpenApi {
    RulesDoc::openapi()
}
