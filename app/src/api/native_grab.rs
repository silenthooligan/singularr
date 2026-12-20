//! `POST /api/v1/titles/{id}/native-grab`: a release a Native search found, sent to a download
//! client as an act of the outbox (`crate::acquire::grabs`), and what each search answer says of
//! where its releases can go ([`options`]).
//!
//! The route is the owner's, or a key's granted `acquire` whole or narrowed to the client's
//! `grab`. It answers 403 `singularr.not_allowed` while the client's `grab` is read-only, before
//! anything is written. It takes only a release the search for that same title, library and
//! revision returned (404 otherwise: search again), while that search's verdict holds: within 15
//! min, by the policy in force, against the files the library holds (409 "Search again"
//! otherwise). A key takes only a release the search accepted (403 `singularr.forbidden`); the
//! owner another one with `confirmed` (409 "Confirmation needed" without). A usenet release goes
//! only for a library with a download category (409). The act's key is the caller's
//! `Idempotency-Key`, else the ask's hash and its 5 min bucket. The same ask twice is one act.
//! Another release for the same title while one is open answers 409 `singularr.busy` naming it.
//! The route waits for the send as long as a slow client takes at most, then answers what the
//! client said, or 202 with the act.
//!
//! [`take`] is the grab from the search's tie to the act, and the automatic search
//! (`native_auto`) sends the release its decision took through it: the same checks, in the same
//! order, and the same act.

use super::acquire::not_asked;
use super::acts::{ActView, key_of, mismatch_problem};
use super::config::conflict_of;
use super::native_search::target;
use super::processing::{SEND_WAIT, SYNC_OFF, titled};
use super::routes::{ApiJson, ApiPath};
use super::state::AppState;
use crate::acquire::failed;
use crate::acquire::grabs::{
    self, GRAB, Grab, KEPT_HOURS, LINK_GONE, LibraryRef, NEEDS_CATEGORY, NOT_OFFERED, ReleaseRef,
    TitleRef, VERDICT_MINUTES, scope_of,
    store::{Searched as SearchedFor, SearchedOffer},
};
use crate::acquire::native::{Results, Verdict};
use crate::catalog::{
    configuration::Mode,
    defined::{self, DefinedLibrary},
    model::TitleKind,
};
use crate::core::auth::Caller;
use crate::core::error::{AppError, AppResult};
use crate::core::http::Problem;
use crate::core::model::{Area, Need};
use crate::core::outbox::{self, Act, EnqueueError, Enqueued};
use crate::core::schema::ProblemDoc;
use crate::engines::access::read_only_words;
use crate::processing::sends::NO_SYNC;
use crate::requests::store as requests_store;
use axum::{
    Extension, Json,
    extract::State,
    http::{HeaderMap, StatusCode},
    response::{IntoResponse, Response},
};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use singularr_core::policy::Lane;
use std::collections::HashMap;
use std::time::Duration;
use utoipa::ToSchema;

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

pub(super) fn client_name(s: &AppState, id: &str) -> String {
    s.config
        .integration(id)
        .map(|i| i.name.clone())
        .unwrap_or_else(|| id.to_string())
}

/// The answer for a grab the client did not take, or took without a clear answer: the problem of
/// each way it ends, naming the act.
pub(super) fn not_taken(s: &AppState, act: &Act) -> Problem {
    let name = client_name(s, &act.integration);
    let error = act.error.clone().unwrap_or_default();
    let p = match (act.state.as_str(), act.error_class.as_deref().unwrap_or("")) {
        // Nothing was sent: the client holds the release already. The grab waits for the owner.
        (outbox::UNKNOWN, _) if grabs::already(act) => titled(
            StatusCode::CONFLICT,
            "singularr.unconfirmed",
            "Unconfirmed",
            format!("Already in {name}."),
        ),
        // The client may have taken it: the words invite no second ask.
        (outbox::UNKNOWN, _) => titled(
            StatusCode::GATEWAY_TIMEOUT,
            "singularr.unconfirmed",
            "Unconfirmed",
            format!("{name} gave no clear answer and may have taken it."),
        ),
        (outbox::CANCELLED, _) => titled(
            StatusCode::CONFLICT,
            "singularr.conflict",
            "Canceled",
            "The grab was canceled.",
        ),
        (_, outbox::ACCESS) => titled(
            StatusCode::FORBIDDEN,
            "singularr.not_allowed",
            "Not allowed",
            read_only_words(s.engines.access.of(&act.integration).label(GRAB), &name),
        ),
        (_, outbox::GRANT) => titled(
            StatusCode::FORBIDDEN,
            "singularr.forbidden",
            "Not granted",
            "Not in the key's grants.",
        ),
        (_, NO_SYNC) => titled(
            StatusCode::CONFLICT,
            "singularr.conflict",
            "Not asked",
            format!("{SYNC_OFF}."),
        ),
        (_, LINK_GONE) => titled(
            StatusCode::CONFLICT,
            "singularr.conflict",
            "Link expired",
            "Search again.",
        ),
        (_, NOT_OFFERED) => titled(
            StatusCode::CONFLICT,
            "singularr.not_offered",
            "Not supported",
            format!("Not supported by {name}."),
        ),
        (_, outbox::REFUSED) => titled(
            StatusCode::UNPROCESSABLE_ENTITY,
            "singularr.refused",
            "Refused",
            match outbox::said(&error) {
                Some(words) => format!("{name} refused: {words}"),
                None => format!("{name} refused."),
            },
        ),
        (_, outbox::UNAVAILABLE) => {
            AppError::not_found(format!("{name} is not configured.")).problem()
        }
        (_, outbox::STRANDED) => titled(
            StatusCode::CONFLICT,
            "singularr.conflict",
            "Not sent",
            format!("Never sent to {name}."),
        ),
        (_, outbox::BY_HAND) => titled(
            StatusCode::CONFLICT,
            "singularr.conflict",
            "Not sent",
            "Marked not sent.",
        ),
        _ => AppError::Upstream(format!("Could not reach {name}.")).problem(),
    };
    p.with_act(act.id)
}

/// A problem of the grab's own: `singularr.conflict` with its title and why, as
/// [`conflict_of`] answers it.
fn conflict(title: &str, why: &str) -> Problem {
    titled(StatusCode::CONFLICT, "singularr.conflict", title, why)
}

/// A release one Native search returned, for a title's scope in a library: what a grab names.
pub(super) struct Offered<'a> {
    pub kind: TitleKind,
    /// `movie` or `show`.
    pub k: &'a str,
    pub tmdb: i64,
    pub episode: Option<(i32, i32)>,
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
}

/// What a grab came to.
pub(super) enum Taken {
    /// Its act as it rests after the wait. `earlier`: the same grab went through within the last
    /// day and nothing was sent.
    Act { act: Box<Act>, earlier: bool },
    /// Refused before anything was written or sent, or another grab of the title is open: the
    /// problem, naming the act it is about.
    Refused(Problem),
}

/// The grab of a release a search returned, from the search's tie to the act: the release
/// returned by the search for this title, library and revision, its verdict still true and
/// accepted (or the owner's confirmation), its link, the client of its protocol, the caller's
/// grant, the client's access, the category, then the act, written once and waited for `wait`.
pub(super) async fn take(
    s: &AppState,
    caller: &Caller,
    headers: &HeaderMap,
    o: Offered<'_>,
    wait: Duration,
) -> AppResult<Taken> {
    let Offered {
        kind,
        k,
        tmdb,
        episode,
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
    } = o;
    let choices = &library.definition.choices;
    let (editions, _) = crate::policy::load_editions(&s.config.editions_path)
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
        grabs::store::searched(&s.pool, &searched_for, &source, indexer, &release).await?
    else {
        return Ok(Taken::Refused(
            AppError::not_found("This release is not in a search of this title. Search again.")
                .problem(),
        ));
    };
    // The search's verdict holds while the search does: within its minutes, judged by the
    // policy in force now, against the files the library holds now.
    let (wanted, title_id) = target(s, kind, tmdb, episode, edition.clone()).await?;
    let replacement = cut
        .as_deref()
        .filter(|_| retry.is_some() && intent.is_some() && kind == TitleKind::Movie);
    let held = crate::acquire::wanted::search_holding(
        &s.pool,
        library,
        title_id,
        episode,
        &editions.list,
        &wanted.tags,
        replacement,
    )
    .await?;
    let since = chrono::Utc::now() - chrono::Duration::minutes(VERDICT_MINUTES);
    if tie.searched_at < since || tie.policy_hash != policy || tie.held != held.fingerprint() {
        return Ok(Taken::Refused(conflict(
            "Search again",
            "Verdict out of date. Search again.",
        )));
    }
    // A key grabs only a release its search accepted; the owner another one only on purpose.
    if tie.verdict != Verdict::Accepted.as_str() {
        if matches!(caller, Caller::Key { .. }) {
            return Ok(Taken::Refused(titled(
                StatusCode::FORBIDDEN,
                "singularr.forbidden",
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
    let Some(link) = grabs::store::link_of(&s.pool, &source, indexer, &release).await? else {
        return Ok(Taken::Refused(
            AppError::not_found("This release is not kept. Search again.").problem(),
        ));
    };
    let client = match grabs::client_for(&s.engines, &link.protocol) {
        Ok(client) => client.clone(),
        Err(None) => {
            return Ok(Taken::Refused(conflict(
                "No download client",
                &format!("No {} download client is configured.", link.protocol),
            )));
        }
        Err(Some(id)) => {
            return Ok(Taken::Refused(titled(
                StatusCode::CONFLICT,
                "singularr.not_offered",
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
        return Ok(Taken::Refused(e.problem()));
    }
    let access = s.engines.access.of(&client_id);
    if !access.allows(GRAB) {
        return Ok(Taken::Refused(titled(
            StatusCode::FORBIDDEN,
            "singularr.not_allowed",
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
    let request = requests_store::open_requests(&s.pool, &[tmdb])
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
    new.key = key_of(headers, &actor, &hash)?;
    // The same grab confirmed within the last day answers for it: nothing is sent. A key that
    // names an act already is that act.
    if !g.again {
        let mut conn = s.pool.acquire().await?;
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
    let mut tx = s.journal.begin(&s.pool).await?;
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
                if failed::refuses(tx.conn(), &g.open_key(), &offered).await? {
                    return Ok(Taken::Refused(conflict(
                        "Search again",
                        "Verdict out of date. Search again.",
                    )));
                }
            }
            grabs::store::insert(tx.conn(), act.id, &g).await?;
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
                titled(
                    StatusCode::CONFLICT,
                    "singularr.busy",
                    "Grab open",
                    format!("Grab open: {release}."),
                )
                .with_act(open.id),
            ));
        }
        Err(EnqueueError::Mismatch(found)) => {
            return Ok(Taken::Refused(mismatch_problem(&found)));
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
    let rested = outbox::rested(&s.pool, act.id, Duration::ZERO, wait)
        .await?
        .ok_or_else(|| AppError::Internal(format!("act {} is gone", act.id)))?;
    Ok(Taken::Act {
        act: Box::new(rested),
        earlier: false,
    })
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
    let offered = Offered {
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
    };
    Ok(
        match take(&s, &caller, &headers, offered, SEND_WAIT).await? {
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
}

/// The protocol of each offer, from the link kept for it (an offer without one cannot be
/// grabbed: a new search keeps it), the client each protocol goes to, and the open grab. The
/// offers whose link is kept are remembered as this search's, each with its verdict: a grab of
/// the title names one.
pub(super) async fn options(
    s: &AppState,
    caller: &Caller,
    searched: Searched<'_>,
    results: &mut Results,
) -> AppResult<GrabOptions> {
    let keys: Vec<(String, i64, String)> = results
        .offers
        .iter()
        .map(|o| (o.connector.clone(), o.indexer, o.release.clone()))
        .collect();
    let kept: HashMap<(String, i64, String), String> = grabs::store::protocols(&s.pool, &keys)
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
        })
        .collect();
    let tie = SearchedFor {
        library: searched.library.to_string(),
        revision: searched.revision,
        kind: searched.kind.to_string(),
        tmdb: searched.tmdb,
        scope: scope_of(searched.kind, season, &episodes, searched.cut),
    };
    grabs::store::remember_search(&s.pool, &tie, &returned).await?;
    let route = |protocol: &str| {
        let unavailable = |words: String| GrabRoute {
            client: None,
            client_name: None,
            unavailable: Some(words),
        };
        match grabs::client_for(&s.engines, protocol) {
            Err(None) => unavailable(format!("Needs a {protocol} download client")),
            Err(Some(id)) => unavailable(format!("Not supported by {}", client_name(s, &id))),
            Ok(client) => {
                let id = client.id().to_string();
                let name = client_name(s, &id);
                let why = if !s.engines.access.allows(&id, GRAB) {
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
    let key = grabs::open_key_of(
        searched.library,
        searched.kind,
        searched.tmdb,
        season,
        &episodes,
        searched.cut,
    );
    let open = {
        let mut conn = s.pool.acquire().await?;
        outbox::store::open_by_key(&mut conn, &key).await?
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
