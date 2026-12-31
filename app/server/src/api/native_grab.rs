//! Accept an explicit grab and translate shared outcomes to the public HTTP contract.
use super::acquire::not_asked;
use super::acts::{ActView, key_of};
use super::native_search::ineligible;
use super::processing::SEND_WAIT;
use super::routes::{ApiJson, ApiPath};
use super::state::AppState;
use crate::acquire::{
    eligibility,
    grabs::{Grab, cut_of},
};
use crate::catalog::{model::TitleKind, own};
use crate::core::auth::Caller;
use crate::core::error::{AppError, AppResult};
use crate::core::http::Problem;
use crate::core::outbox::{self, Act};
use crate::core::schema::ProblemDoc;
use crate::workflows::grab::{Offered, Reason, Rejection, Taken, not_taken, take};
use crate::workflows::search::Whole;
use axum::{
    Extension, Json,
    extract::State,
    http::{HeaderMap, StatusCode},
    response::{IntoResponse, Response},
};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use utoipa::ToSchema;

impl IntoResponse for Rejection {
    fn into_response(self) -> Response {
        let (status, code) = match self.kind {
            Reason::AlreadyPresent => (StatusCode::CONFLICT, "singularr.unconfirmed"),
            Reason::Uncertain => (StatusCode::GATEWAY_TIMEOUT, "singularr.unconfirmed"),
            Reason::Conflict => (StatusCode::CONFLICT, "singularr.conflict"),
            Reason::ReadOnly => (StatusCode::FORBIDDEN, "singularr.not_allowed"),
            Reason::Forbidden => (StatusCode::FORBIDDEN, "singularr.forbidden"),
            Reason::Unsupported => (StatusCode::CONFLICT, "singularr.not_offered"),
            Reason::Refused => (StatusCode::UNPROCESSABLE_ENTITY, "singularr.refused"),
            Reason::Open => (StatusCode::CONFLICT, "singularr.busy"),
            Reason::Missing => (StatusCode::NOT_FOUND, "singularr.not_found"),
            Reason::Unavailable => (StatusCode::BAD_GATEWAY, "singularr.upstream"),
            Reason::KeyInUse => (
                StatusCode::UNPROCESSABLE_ENTITY,
                "singularr.idempotency_mismatch",
            ),
        };
        let mut problem = Problem::new(status, code, &self.title);
        problem.detail = self.detail;
        problem.act = self.act;
        problem.into_response()
    }
}

/// A release of a Native search's answer, for a title and library as the search asked.
#[derive(Debug, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(super) struct NativeGrabRequest {
    /// The Native library, and the revision the search was made under.
    library: String,
    revision: i64,
    /// A show's season and episode, as the search asked.
    season: Option<i32>,
    episode: Option<i32>,
    /// A movie's edition, as the search asked.
    edition: Option<String>,
    /// The offer's source: its `connector` in the search's answer.
    source: String,
    /// The offer's indexer at that source.
    indexer: i64,
    /// The offer's identifier: its `release` in the search's answer.
    release: String,
    /// Grab it although the same grab went through within the last day.
    #[serde(default)]
    again: bool,
    /// The owner's word that a release its search did not accept (Unconfirmed or Refused) is the
    /// one to grab: needed for such a release. A key grabs only an accepted release.
    #[serde(default)]
    confirmed: bool,
}

/// What a grab came to.
#[derive(Debug, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub(super) struct NativeGrabAnswer {
    /// The act (`GET /api/v1/acts/{id}`).
    act: i64,
    /// `sent` once the client took it, `confirmed` once a read found the download.
    state: String,
    /// The download client, by integration id, and its name.
    client: String,
    client_name: String,
    /// The release's name and its indexer.
    release: String,
    indexer: String,
    /// The title's name.
    title: String,
    /// The download's id in its client, once the client's answer or a read named it.
    download: Option<String>,
    /// The same grab went through within the last day: nothing new was sent. `again` asks for a
    /// new one.
    earlier: bool,
}

/// What a grab's act came to, as the answer says it.
fn answer(act: &Act, earlier: bool) -> NativeGrabAnswer {
    let g = Grab::of(act);
    let named = |pointer: &str| {
        act.result
            .as_ref()
            .and_then(|r| r.pointer(pointer))
            .and_then(Value::as_str)
            .map(str::to_string)
    };
    NativeGrabAnswer {
        act: act.id,
        state: act.state.clone(),
        client: act.integration.clone(),
        client_name: g
            .as_ref()
            .map(|g| g.client_name.clone())
            .unwrap_or_default(),
        release: g
            .as_ref()
            .map(|g| g.release.name.clone())
            .unwrap_or_default(),
        indexer: g
            .as_ref()
            .map(|g| g.release.indexer.clone())
            .unwrap_or_default(),
        title: g
            .as_ref()
            .map(|g| g.title.title.clone())
            .unwrap_or_default(),
        download: named("/confirmed/download").or_else(|| named("/download")),
        earlier,
    }
}

/// Grab a release a Native search found: an act of the outbox, sent once to the download client of
/// its protocol, confirmed when a read of the client names the download. The release is named by
/// its source, indexer and identifier as the search answered them: its link stays sealed with
/// Singularr. Within 15 min of the search, under the same policy and files held. A key grabs an
/// accepted release; the owner another with `confirmed`. While the client's `grab` has write
/// access.
#[utoipa::path(post, path = "/api/v1/titles/{id}/native-grab", tag = "acquire",
    params(("id" = String, Path, description = "`movie-603` or `show-1396`"),
        ("Idempotency-Key" = Option<String>, Header, description = "The act's key: the same key is the same grab. 1 to 255 visible ASCII characters")),
    request_body = NativeGrabRequest,
    responses((status = 200, body = NativeGrabAnswer),
        (status = 202, description = "The download client has not answered within 30 s: the act goes on (`GET /api/v1/acts/{id}`)", body = ActView),
        (status = 400, body = ProblemDoc),
        (status = 403, description = "`singularr.forbidden`: a key whose grants leave the client's `grab` out, or a key asking for a release its search did not accept; `singularr.not_allowed`: the client is read-only", body = ProblemDoc),
        (status = 404, description = "The release is not kept: search again", body = ProblemDoc),
        (status = 409, description = "`singularr.conflict`: the library changed, no download client takes the release, the search's verdict is out of date (search again), or the owner did not confirm a release its search did not accept; `singularr.busy`: another grab of the title is open", body = ProblemDoc),
        (status = 422, description = "`singularr.refused`: the client said no; `singularr.idempotency_mismatch`: the key was sent with another request", body = ProblemDoc),
        (status = 502, body = ProblemDoc),
        (status = 504, description = "`singularr.unconfirmed`: no clear answer; the client may have taken it", body = ProblemDoc),
        (status = 401, body = ProblemDoc)))]
pub(super) async fn native_grab(
    State(s): State<AppState>,
    Extension(caller): Extension<Caller>,
    headers: HeaderMap,
    ApiPath(id): ApiPath<String>,
    ApiJson(body): ApiJson<NativeGrabRequest>,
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
    let (kind, episode) = match (k, body.season, body.episode) {
        ("movie", None, None) => (TitleKind::Movie, None),
        ("show", Some(season), Some(ep)) if season >= 0 && ep > 0 && body.edition.is_none() => {
            (TitleKind::Show, Some((season, ep)))
        }
        _ => {
            return Err(AppError::bad_request(
                "Choose a movie or one episode of a show.",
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
    let named = |t: &str| !t.is_empty() && t.len() <= 200 && !t.chars().any(char::is_control);
    if !named(&body.source) || !named(&body.release) || body.indexer < 0 {
        return Err(AppError::bad_request("Choose a release from a search."));
    }
    let cut = match edition.as_deref() {
        Some(edition) => {
            let (editions, _) = crate::policy::load_editions(&s.config.editions_path)
                .map_err(|_| AppError::Internal("The edition list could not be read.".into()))?;
            cut_of(&editions.list, Some(edition))
        }
        None => None,
    };
    let library = {
        let mut conn = s.pool.acquire().await?;
        let library = own::library(&mut conn, &body.library, k, tmdb)
            .await?
            .ok_or_else(|| AppError::not_found("This library does not exist."))?;
        own::of_edition(&mut conn, library, tmdb, cut.as_deref()).await?
    };
    let policy = s.policy.current();
    let lane = match eligibility::profile(&library, Some(body.revision), kind, &policy.policy) {
        Ok(lane) => lane,
        Err(block) => return ineligible(block),
    };
    // Only an offer a season's list judged is checked against the season again.
    let whole = Whole::listed();
    let offered = Offered {
        monitoring: None,
        whole: episode.map(|_| &whole),
        kind,
        k,
        tmdb,
        episode,
        edition,
        library: &library,
        lane,
        policy: &policy.hash,
        source: body.source,
        indexer: body.indexer,
        release: body.release,
        again: body.again,
        confirmed: body.confirmed,
        intent: None,
        retry: None,
        schedule: None,
    };
    Ok(
        match take(
            &s,
            &caller,
            |actor, hash| key_of(&headers, actor, hash),
            offered,
            SEND_WAIT,
        )
        .await?
        {
            Taken::Act { act, earlier: true } => Json(answer(&act, true)).into_response(),
            Taken::Act { act, .. } => match act.state.as_str() {
                outbox::PENDING | outbox::SENDING => {
                    (StatusCode::ACCEPTED, Json(ActView::of(&act))).into_response()
                }
                outbox::SENT | outbox::CONFIRMED => Json(answer(&act, false)).into_response(),
                _ => not_taken(&s, &act).into_response(),
            },
            Taken::Refused(p) => p.into_response(),
        },
    )
}
