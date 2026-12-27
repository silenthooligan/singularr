//! The `/api/v1/acts` routes: one act of the outbox as it stands. The owner cancels a pending act
//! before a worker takes it. The owner marks an unknown act not sent: its file is free for the
//! rules and for a new send. A key may do each of these when its grants cover the act: its area
//! (`acquire` for a manager's search, grab, import or removal, `processing` for every other act),
//! whole or narrowed to the act's own integration and action; it reads an act of an area it holds.
//! The acts that need a look are items of the attention list ([`attention`]), a key's as the
//! owner's.
//!
//! An act asked for through the API takes the caller's `Idempotency-Key` header as its key
//! (`api:<actor>:<key>`): the key is the same act for as long as the act's row is kept. The key
//! with another request is refused (422 `singularr.idempotency_mismatch`). Without the header the
//! key is the request's hash and its 5 min bucket: a double click sends once.

use super::pages::labels;
use super::pages::model::Attention;
use super::state::AppState;
use crate::core::auth::Caller;
use crate::core::error::{AppError, AppResult};
use crate::core::http::Problem;
use crate::core::model::Area;
use crate::core::outbox::{self, Act, Outbox};
use axum::Router;
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use chrono::Utc;
use serde_json::Value;
pub use singularr_platform::api::acts::{ActList, ActSubject, ActView, GrabDownload, openapi};
use singularr_platform::api::acts::{ActPolicy, Settlement};

/// The header that names an act's key.
pub const IDEMPOTENCY_KEY: &str = "idempotency-key";
/// The longest key a caller may give.
const KEY_MAX: usize = 255;
/// How long a failed send stays in the attention list.
const LOOK_DAYS: i64 = 7;
/// Acts in the attention list at most.
const LOOK_MAX: i64 = 50;

/// The key of an act asked for through the API: the caller's header, else the request's hash and
/// its 5 min bucket. A header that is empty, longer than 255 characters or not visible ASCII is
/// refused.
pub fn key_of(headers: &HeaderMap, actor: &str, hash: &str) -> AppResult<String> {
    let Some(given) = headers.get(IDEMPOTENCY_KEY) else {
        return Ok(outbox::bucket_key(actor, hash, Utc::now()));
    };
    let given = given.to_str().map(str::trim).unwrap_or_default();
    if given.is_empty() || given.len() > KEY_MAX || !given.chars().all(|c| c.is_ascii_graphic()) {
        return Err(AppError::bad_request(
            "`Idempotency-Key` is 1 to 255 visible ASCII characters.",
        ));
    }
    Ok(outbox::api_key(actor, given))
}

/// A key of an act asked for without the caller's key that joins no other request: each one is
/// a change of its own. While an act of the same thing is open its open key joins a repeat.
pub fn fresh_key(actor: &str) -> String {
    format!("once:{actor}:{}", uuid::Uuid::new_v4())
}

/// The act the caller's `Idempotency-Key` names already. `suffix` goes on the key when one ask makes several acts: a manager's id. A route looks it up before it reads the service: a
/// repeat of a change that took place is that act, however the service moved on since. `None`
/// without the header and for a key not used yet. A header that is no key answers 400.
pub async fn named_by_key(
    state: &super::state::AppState,
    headers: &HeaderMap,
    actor: &str,
    suffix: Option<&str>,
) -> Result<Option<Act>, Box<Response>> {
    if !headers.contains_key(IDEMPOTENCY_KEY) {
        return Ok(None);
    }
    let key = key_of(headers, actor, "").map_err(|e| Box::new(e.into_response()))?;
    let key = match suffix {
        Some(s) => format!("{key}:{s}"),
        None => key,
    };
    let mut conn = state
        .pool
        .acquire()
        .await
        .map_err(|e| Box::new(AppError::from(e).into_response()))?;
    outbox::store::by_key(&mut conn, &key)
        .await
        .map_err(|e| Box::new(AppError::from(e).into_response()))
}

/// Why an act failed, in a word or two, for the surfaces (the attention list, the journal, the
/// toasts): a refusal in the service's own words, one line; one short sentence for every other
/// class. A connection's error stays on the act.
pub fn reason(class: Option<&str>, error: Option<&str>) -> String {
    outbox::reason(class, error)
}

/// The act is this ask's: the same integration, the same action, the same identity.
pub fn same_ask(act: &Act, integration: &str, action: &str, ask: &Value) -> bool {
    act.request_hash == outbox::request_hash(integration, action, ask)
}

/// The answer to a key sent with another request than its act's.
pub fn mismatch(act: &Act) -> Response {
    mismatch_problem(act).into_response()
}

/// [`mismatch`] as a problem, for a step that answers with one.
pub fn mismatch_problem(act: &Act) -> Problem {
    let mut p = Problem::new(
        StatusCode::UNPROCESSABLE_ENTITY,
        "singularr.idempotency_mismatch",
        "Key in use",
    );
    p.detail = Some("This Idempotency-Key was sent with another request.".to_string());
    p.with_act(act.id)
}

/// The acts that need the owner's look, as items of the attention list. An unconfirmed act is
/// `warn`: its item names the act for the control that marks it not sent. A send a person asked
/// for that failed after its dialog closed is `bad` for seven days: it failed after the route's
/// wait. An act of an apply that sent nothing because another act of it failed is not one: the
/// apply's failure says it.
pub async fn attention(state: &AppState, caller: &Caller) -> AppResult<Vec<Attention>> {
    let since = Utc::now() - chrono::Duration::days(LOOK_DAYS);
    let acts =
        outbox::store::to_look_at(&state.pool, super::processing::SEND_WAIT, since, LOOK_MAX)
            .await?;
    let outbox = state.outbox();
    let recordings = caller.owner_only("Recording alerts").is_ok();
    Ok(acts
        .iter()
        .filter(|a| a.error_class.as_deref() != Some(crate::processing::controller_acts::STOPPED))
        .filter(|a| {
            recordings
                || (a.subject_type.as_deref() != Some("recording_run")
                    && a.action != crate::engines::access::REPLACE_IMPORT)
        })
        .map(|a| {
            let name = state
                .config
                .integration(&a.integration)
                .map_or(a.integration.as_str(), |i| i.name.as_str());
            item(&outbox, a, name)
        })
        .collect())
}

/// One act as an item of the attention list: its title's name with the episode, else its file's,
/// its download's or its integration's name. What it does is its delivery's label (`Grab of
/// Damsel.2024.1080p.WEB-DL`), else a send's flow.
fn item(outbox: &Outbox, act: &Act, integration: &str) -> Attention {
    let words = outbox.words(act);
    let text = |key: &str| words.get(key).and_then(Value::as_str);
    let what = text("label")
        .or_else(|| text("flow_label"))
        .or_else(|| text("flow"))
        .unwrap_or(act.action.as_str())
        .to_string();
    let episode = act
        .asked("path")
        .and_then(crate::processing::service::episode_of)
        .filter(|_| text("kind") == Some("show"));
    let title = match (text("title"), episode) {
        (Some(t), Some((season, episode))) => format!("{t} S{season:02} E{episode:02}"),
        (Some(t), None) => t.to_string(),
        (None, _) => text("file")
            .or_else(|| text("download"))
            .unwrap_or(integration)
            .to_string(),
    };
    let page = text("kind")
        .and_then(|kind| labels::title_id(kind, words.get("tmdb_id").and_then(Value::as_i64)));
    let unknown = act.state == outbox::UNKNOWN;
    Attention {
        id: format!("act-{}", act.id),
        kind: "act".to_string(),
        title,
        detail: if unknown {
            format!("Unconfirmed: {what}")
        } else {
            format!(
                "Failed: {what} \u{b7} {}",
                reason(act.error_class.as_deref(), act.error.as_deref())
            )
        },
        tone: if unknown { "warn" } else { "bad" }.to_string(),
        since: if unknown {
            act.sent_at.or(Some(act.created_at))
        } else {
            act.settled_at
        },
        act: Some(act.id),
        page,
        hold_until: None,
        holds: Vec::new(),
    }
}

/// The owner restriction follows a trial through the worker's outbox too.
async fn trial_access(state: &AppState, caller: &Caller, act: &Act) -> AppResult<()> {
    if act.subject_type.as_deref() == Some("recording_run") {
        return caller.owner_only("Managing a recording run");
    }
    if let Some(id) = act.request["run"].as_str()
        && (crate::processing::handback::is_recording(act)
            || crate::processing::store::papers(&state.pool, id)
                .await?
                .and_then(|p| p.plan)
                .is_some_and(|plan| {
                    plan[crate::processing::runs::FRAME]
                        .get("recording")
                        .is_some()
                }))
    {
        caller.owner_only("Managing a recording run")?;
    }
    if act.kind == crate::processing::controller_acts::KIND
        && let Some(id) = act.request["run"].as_str()
        && (act.request["trial"] == true
            || crate::processing::store::one(&state.pool, id)
                .await?
                .is_some_and(|run| run.trial))
    {
        super::processing_runs::trial_access(caller)?;
    }
    Ok(())
}

/// A hand-back can release the controller's recovery copy. Only the manager's observed
/// file can settle this attempt, including when a delivery acknowledgement was lost.
fn controller_import_evidence(act: &Act) -> Option<Problem> {
    if act.kind == crate::processing::handback::KIND
        && act.action == crate::engines::arr::IMPORT_FILE
        && act.request["run"].is_string()
    {
        let mut problem = Problem::new(
            StatusCode::CONFLICT,
            "singularr.conflict",
            "File verification required",
        );
        problem.detail = Some("Open the processing run to check the manager's file. The recovery copy is retained while the outcome is unknown.".into());
        Some(problem.with_act(act.id))
    } else {
        None
    }
}

#[async_trait::async_trait]
impl ActPolicy for AppState {
    fn outbox(&self) -> Outbox {
        AppState::outbox(self)
    }

    async fn check_subject(&self, caller: &Caller, act: &Act, change: bool) -> AppResult<Area> {
        trial_access(self, caller, act).await?;
        if act.action == crate::engines::access::REPLACE_IMPORT {
            caller.owner_only("Native file replacements")?;
        }
        if act.kind == crate::requests::connected::KIND {
            caller.owner_only(if change {
                "Managing a viewer request"
            } else {
                "Reading a viewer request"
            })?;
        }
        if crate::acquire::acts::is_episode_import(act) {
            caller.owner_only(if change {
                "Managing an episode request's import"
            } else {
                "Reading an episode request's import"
            })?;
        }
        Ok(super::gates::area_of_act(&act.kind, &act.action))
    }

    fn check_settlement(
        &self,
        caller: &Caller,
        act: &Act,
        change: Settlement,
    ) -> AppResult<Option<Problem>> {
        if act.action == crate::engines::access::REPLACE_IMPORT && change != Settlement::Cancel {
            return Ok(Some(Problem::new(
                StatusCode::CONFLICT,
                "singularr.conflict",
                "A replacement requires the placement worker’s receipt.",
            )));
        }
        if (change != Settlement::Cancel || act.request["phase"] == "rescan")
            && let Some(problem) = controller_import_evidence(act)
        {
            return Ok(Some(problem));
        }
        if change != Settlement::Done {
            return Ok(None);
        }
        if crate::acquire::acts::is_episode_import(act) {
            let mut problem = Problem::new(
                StatusCode::CONFLICT,
                "singularr.conflict",
                "Native evidence required",
            );
            problem.detail = Some("Use the episode request to verify it in Plex. A manual confirmation cannot certify this import.".into());
            return Ok(Some(problem.with_act(act.id)));
        }
        // Confirmation can release further acts under the original principal.
        if act.actor != caller.actor()
            && (act.kind == crate::processing::controller_acts::KIND
                || (act.kind == crate::processing::handback::KIND
                    && act.action == crate::engines::arr::IMPORT_FILE))
        {
            caller.owner_only("Confirming another caller's processing workflow")?;
        }
        Ok(None)
    }

    async fn download(&self, act: &Act) -> AppResult<Option<GrabDownload>> {
        use crate::lifecycle::store;
        let status = if act.kind == "manager"
            && act.action == "grab"
            && act.state == "confirmed"
            && let Some(hash) = act
                .result
                .as_ref()
                .and_then(|r| r.pointer("/confirmed/verified_download"))
                .and_then(|v| v.as_str())
            && let Some(title) = act.request.pointer("/title/id").and_then(|v| v.as_i64())
        {
            store::manager_grab_status(&self.pool, hash, &act.integration, title).await?
        } else if act.kind == crate::acquire::grabs::KIND
            && act.action == crate::acquire::grabs::GRAB
            && let Some(grab) = crate::acquire::grabs::store::one(&self.pool, act.id).await?
            && let Some(hash) = grab.download_id
        {
            store::native_grab_status(&self.pool, &hash, &act.integration).await?
        } else {
            None
        };
        Ok(status.map(|(client, status)| GrabDownload { client, status }))
    }
}

/// The host mounts the platform's outbox operations under its read and grant checks.
pub fn router() -> Router<AppState> {
    singularr_platform::api::acts::router()
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::http::HeaderValue;

    #[test]
    fn an_act_s_key_is_the_caller_s_or_the_request_s() {
        let mut headers = HeaderMap::new();
        let made = key_of(&headers, "user:o@x", "abc").unwrap();
        assert!(made.starts_with("bucket:user:o@x:abc:"), "{made}");
        assert_ne!(fresh_key("user:o@x"), fresh_key("user:o@x"));
        headers.insert(IDEMPOTENCY_KEY, HeaderValue::from_static("click-1"));
        assert_eq!(
            key_of(&headers, "user:o@x", "abc").unwrap(),
            "api:user:o@x:click-1"
        );
        let long = "k".repeat(256);
        for bad in ["", "two words", long.as_str()] {
            headers.insert(IDEMPOTENCY_KEY, HeaderValue::from_str(bad).unwrap());
            assert!(key_of(&headers, "user:o@x", "abc").is_err(), "{bad:?}");
        }
    }
}
