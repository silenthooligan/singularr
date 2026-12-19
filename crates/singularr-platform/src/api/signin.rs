//! The owner's built-in sign-in, under `/api/v1` (`crate::signin`).
//!
//! - [`public`]: what the sign-in page asks before anyone is signed in (`GET /signin`), and the
//!   three steps that start a session: `POST /signin`, `POST /signin/setup` (the setup code the
//!   start printed) and `POST /signin/reset` (the reset code of `singularrd reset-password`).
//!   Each takes a password, so each answers only over HTTPS or from a private network, is
//!   throttled, and carries the CSRF cookie's value in `X-CSRF-Token`.
//! - [`router`]: the signed-in owner's own routes, behind the read check: sign-out, the account,
//!   the password, the sessions, the second factor and its recovery codes. Each is the owner's
//!   alone (`api::gates`, `OWNER_ONLY`). A step that takes the password or a code follows the
//!   same rule of HTTPS or a private network as the sign-in.

use super::PlatformState;
use crate::auth::Caller;
use crate::http::{ApiJson, ApiPath, Problem, ProblemDoc};
use crate::signin::{
    self, AccountView, NewKey, OwnerSession, Refused, SessionInfo, SignInOverview, Started,
};
use axum::extract::{ConnectInfo, FromRef, Request, State};
use axum::http::{Extensions, HeaderMap, HeaderValue, Method, StatusCode, header};
use axum::middleware::{self, Next};
use axum::response::{IntoResponse, Response};
use axum::routing::{delete, get, post, put};
use axum::{Json, Router};
use serde::{Deserialize, Serialize};
use std::net::SocketAddr;

/// Which step answers: the words of a wrong secret differ.
#[derive(Clone, Copy)]
enum Step {
    SignIn,
    Setup,
    Reset,
    /// A change the signed-in owner makes with the password or a code.
    Account,
}

/// A refusal as the problem a person reads. Nothing in it repeats what was sent.
fn refused(r: Refused, step: Step) -> Response {
    let (status, code, title, detail): (StatusCode, &str, &str, String) = match r {
        Refused::Off => (
            StatusCode::NOT_FOUND,
            "singularr.not_found",
            "Not found",
            "Password sign-in is off.".into(),
        ),
        Refused::Insecure => (
            StatusCode::FORBIDDEN,
            "singularr.insecure",
            "Not permitted",
            "Sign in over HTTPS, or from the same network.".into(),
        ),
        Refused::NoClient => (
            StatusCode::FORBIDDEN,
            "singularr.insecure",
            "Not permitted",
            "The proxy must send X-Forwarded-For with the address of the browser.".into(),
        ),
        Refused::KeyClosed => (
            StatusCode::SERVICE_UNAVAILABLE,
            "singularr.unavailable",
            "Service error",
            key_closed(step).into(),
        ),
        Refused::Busy(wait) => {
            let seconds = wait.num_seconds().max(1);
            let mut res = Problem::new(
                StatusCode::TOO_MANY_REQUESTS,
                "singularr.busy",
                "Too many attempts",
            );
            res.detail = Some(format!("Try again in {seconds} s."));
            let mut res = res.into_response();
            if let Ok(v) = HeaderValue::from_str(&seconds.to_string()) {
                res.headers_mut().insert(header::RETRY_AFTER, v);
            }
            return res;
        }
        Refused::Wrong => match step {
            Step::SignIn => (
                StatusCode::UNAUTHORIZED,
                "singularr.sign_in_refused",
                "Sign-in refused",
                "Wrong email, password or code.".into(),
            ),
            Step::Setup => (
                StatusCode::UNAUTHORIZED,
                "singularr.sign_in_refused",
                "Sign-in refused",
                "Wrong setup code.".into(),
            ),
            Step::Reset => (
                StatusCode::UNAUTHORIZED,
                "singularr.sign_in_refused",
                "Sign-in refused",
                "Wrong reset code.".into(),
            ),
            Step::Account => (
                StatusCode::FORBIDDEN,
                "singularr.wrong_password",
                "Not permitted",
                "Wrong password or code.".into(),
            ),
        },
        Refused::Ended => (
            StatusCode::UNAUTHORIZED,
            "singularr.unauthorized",
            "Sign in required",
            "Sign in again.".into(),
        ),
        Refused::Exists => (
            StatusCode::CONFLICT,
            "singularr.conflict",
            "Conflict",
            match step {
                Step::Account => "The second factor is on.".into(),
                _ => "The owner account exists.".into(),
            },
        ),
        Refused::Missing(what) => (
            StatusCode::CONFLICT,
            "singularr.conflict",
            "Conflict",
            what.into(),
        ),
        Refused::Invalid(why) => (
            StatusCode::BAD_REQUEST,
            "singularr.invalid_request",
            "Invalid request",
            why.into(),
        ),
        Refused::Failed(why) => {
            tracing::warn!(target: "singularr::signin", error = %why, "a sign-in step failed");
            (
                StatusCode::SERVICE_UNAVAILABLE,
                "singularr.database",
                "Service error",
                "Try again in a moment.".into(),
            )
        }
    };
    let mut problem = Problem::new(status, code, title);
    problem.detail = Some(detail);
    problem.into_response()
}

/// The words of an authenticator key that does not open with the connection key in force.
fn key_closed(step: Step) -> &'static str {
    match step {
        Step::SignIn => {
            "The authenticator key cannot be opened with this installation's connection key. \
             Sign in with a recovery code, or reset the password."
        }
        _ => {
            "The authenticator key cannot be opened with this installation's connection key. \
             Turn the second factor on again."
        }
    }
}

fn csrf_refused() -> Response {
    let mut problem = Problem::new(StatusCode::FORBIDDEN, "singularr.csrf", "Not permitted");
    problem.detail = Some("Reload the page and try again.".into());
    problem.into_response()
}

/// In front of the steps before a session, before the body is read: a write from another site
/// is refused as every write from another site is (403 `singularr.cross_origin`), and one
/// without the CSRF cookie's value in its header with 403 `singularr.csrf`.
async fn pre_session_writes(req: Request, next: Next) -> Response {
    if matches!(*req.method(), Method::GET | Method::HEAD | Method::OPTIONS) {
        return next.run(req).await;
    }
    if !signin::same_site(req.headers()) {
        let mut problem = Problem::new(
            StatusCode::FORBIDDEN,
            "singularr.cross_origin",
            "Not permitted",
        );
        problem.detail = Some("Make this change from the workspace itself.".into());
        return problem.into_response();
    }
    if !signin::pre_session_write_ok(req.headers()) {
        return csrf_refused();
    }
    next.run(req).await
}

fn peer(ext: &Extensions) -> Option<std::net::IpAddr> {
    ext.get::<ConnectInfo<SocketAddr>>().map(|c| c.0.ip())
}

/// An answer with cookies set.
fn with_cookies<T: Serialize>(status: StatusCode, body: T, cookies: Vec<String>) -> Response {
    let mut res = (status, Json(body)).into_response();
    for c in cookies {
        if let Ok(v) = HeaderValue::from_str(&c) {
            res.headers_mut().append(header::SET_COOKIE, v);
        }
    }
    res.headers_mut()
        .insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    res
}

/// A started session's answer.
fn signed_in(started: Started, https: bool) -> Response {
    with_cookies(
        StatusCode::OK,
        SignedIn { signed_in: true },
        signin::session_cookies(&started, https),
    )
}

/// The answer of a step that started a session.
#[derive(Serialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct SignedIn {
    pub signed_in: bool,
}

/// Sign in with the email address and the password, and with the second factor on, a code from
/// the authenticator app or a recovery code.
#[derive(Deserialize, utoipa::ToSchema)]
pub struct SignInBody {
    pub email: String,
    pub password: String,
    #[serde(default)]
    pub code: Option<String>,
}

/// Make the owner account with the setup code the server printed at its start.
#[derive(Deserialize, utoipa::ToSchema)]
pub struct SetupBody {
    pub code: String,
    pub email: String,
    pub password: String,
}

/// A new password with the reset code of `singularrd reset-password`.
#[derive(Deserialize, utoipa::ToSchema)]
pub struct ResetBody {
    pub code: String,
    pub password: String,
}

/// The current password and the new one.
#[derive(Deserialize, utoipa::ToSchema)]
pub struct PasswordChange {
    pub current: String,
    pub password: String,
}

/// The password, to confirm a change.
#[derive(Deserialize, utoipa::ToSchema)]
pub struct PasswordBody {
    pub password: String,
}

/// A code from the authenticator app.
#[derive(Deserialize, utoipa::ToSchema)]
pub struct CodeBody {
    pub code: String,
}

/// New recovery codes, shown once.
#[derive(Serialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct RecoveryCodes {
    pub recovery_codes: Vec<String>,
}

/// How many other sessions a password change ended.
#[derive(Serialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct PasswordChanged {
    pub sessions_ended: u64,
}

/// What the sign-in page needs before anyone signs in: whether password sign-in is on, and
/// whether the account exists or can be made with the setup code. It says nothing of the second
/// factor. A browser without a CSRF cookie gets one.
#[utoipa::path(get, path = "/api/v1/signin", tag = "sign-in", security(()),
    responses((status = 200, body = SignInOverview)))]
async fn overview(
    State(state): State<PlatformState>,
    ext: Extensions,
    headers: HeaderMap,
) -> Response {
    let sign_in = &state.sign_in;
    match sign_in.overview().await {
        Ok(view) => {
            let cookies = if signin::cookie(&headers, signin::CSRF_COOKIE).is_none() {
                let https = sign_in.source(peer(&ext), &headers).https;
                vec![signin::csrf_cookie(https)]
            } else {
                Vec::new()
            };
            with_cookies(StatusCode::OK, view, cookies)
        }
        Err(e) => refused(e.into(), Step::SignIn),
    }
}

/// Sign in. A wrong email address, password or code is refused without saying which.
/// Repeated failures slow the next attempts of the client and of the account (429 with
/// `Retry-After`); nothing locks. Over plain HTTP only from the same host or a private network;
/// through a listed proxy only when it names the client in `X-Forwarded-For`. When the
/// authenticator key cannot be opened with the connection key in force, a code from the app is
/// answered 503 and a recovery code still signs in.
#[utoipa::path(post, path = "/api/v1/signin", tag = "sign-in", security(()), request_body = SignInBody,
    responses((status = 200, body = SignedIn), (status = 401, body = ProblemDoc), (status = 403, body = ProblemDoc), (status = 404, body = ProblemDoc), (status = 429, body = ProblemDoc), (status = 503, body = ProblemDoc)))]
async fn sign_in(
    State(state): State<PlatformState>,
    ext: Extensions,
    headers: HeaderMap,
    ApiJson(body): ApiJson<SignInBody>,
) -> Response {
    let sign_in = &state.sign_in;
    if !sign_in.password_on() {
        return refused(Refused::Off, Step::SignIn);
    }
    let source = sign_in.source(peer(&ext), &headers);
    match sign_in
        .sign_in(
            &source,
            &headers,
            &body.email,
            &body.password,
            body.code.as_deref(),
        )
        .await
    {
        Ok(started) => signed_in(started, source.https),
        Err(r) => refused(r, Step::SignIn),
    }
}

/// Make the owner account with the setup code the server printed at its start, an email
/// address and a password (12 characters at least), and sign in. The code works once. Only
/// while no account exists and no proxy signs the owner in.
#[utoipa::path(post, path = "/api/v1/signin/setup", tag = "sign-in", security(()), request_body = SetupBody,
    responses((status = 200, body = SignedIn), (status = 400, body = ProblemDoc), (status = 401, body = ProblemDoc), (status = 403, body = ProblemDoc), (status = 404, body = ProblemDoc), (status = 409, body = ProblemDoc), (status = 429, body = ProblemDoc)))]
async fn setup(
    State(state): State<PlatformState>,
    ext: Extensions,
    headers: HeaderMap,
    ApiJson(body): ApiJson<SetupBody>,
) -> Response {
    let sign_in = &state.sign_in;
    if !sign_in.password_on() {
        return refused(Refused::Off, Step::Setup);
    }
    let source = sign_in.source(peer(&ext), &headers);
    match sign_in
        .setup(&source, &headers, &body.code, &body.email, &body.password)
        .await
    {
        Ok(started) => signed_in(started, source.https),
        Err(r) => refused(r, Step::Setup),
    }
}

/// Set a new password with the reset code `singularrd reset-password` printed (valid 30
/// minutes, once). Every session ends, the second factor and its recovery codes go; then this
/// browser is signed in.
#[utoipa::path(post, path = "/api/v1/signin/reset", tag = "sign-in", security(()), request_body = ResetBody,
    responses((status = 200, body = SignedIn), (status = 400, body = ProblemDoc), (status = 401, body = ProblemDoc), (status = 403, body = ProblemDoc), (status = 404, body = ProblemDoc), (status = 429, body = ProblemDoc)))]
async fn reset(
    State(state): State<PlatformState>,
    ext: Extensions,
    headers: HeaderMap,
    ApiJson(body): ApiJson<ResetBody>,
) -> Response {
    let sign_in = &state.sign_in;
    if !sign_in.password_on() {
        return refused(Refused::Off, Step::Reset);
    }
    let source = sign_in.source(peer(&ext), &headers);
    match sign_in
        .reset(&source, &headers, &body.code, &body.password)
        .await
    {
        Ok(started) => signed_in(started, source.https),
        Err(r) => refused(r, Step::Reset),
    }
}

/// The session of a request signed in with a password; else 409.
fn password_session(ext: &Extensions) -> Result<&OwnerSession, Response> {
    ext.get::<OwnerSession>().ok_or_else(|| {
        refused(
            Refused::Missing("Not signed in with a password."),
            Step::Account,
        )
    })
}

/// Sign out: the session ends on the server at once, and the browser's cookies go.
#[utoipa::path(post, path = "/api/v1/signout", tag = "sign-in",
    responses((status = 200, body = SignedIn), (status = 401, body = ProblemDoc), (status = 409, body = ProblemDoc)))]
async fn sign_out(
    _caller: Caller,
    State(state): State<PlatformState>,
    ext: Extensions,
    headers: HeaderMap,
) -> Response {
    let session = match password_session(&ext) {
        Ok(s) => s,
        Err(res) => return res,
    };
    let https = state.sign_in.source(peer(&ext), &headers).https;
    match state.sign_in.sign_out(session).await {
        Ok(()) => with_cookies(
            StatusCode::OK,
            SignedIn { signed_in: false },
            signin::ended_cookies(https),
        ),
        Err(r) => refused(r, Step::Account),
    }
}

/// The owner's account: the email address, when the password last changed, whether the second
/// factor is on and how many recovery codes are left. 404 when no account was made.
#[utoipa::path(get, path = "/api/v1/account", tag = "sign-in",
    responses((status = 200, body = AccountView), (status = 401, body = ProblemDoc), (status = 404, body = ProblemDoc)))]
async fn account(_caller: Caller, State(state): State<PlatformState>) -> Response {
    match state.sign_in.account().await {
        Ok(Some(view)) => Json(view).into_response(),
        Ok(None) => refused(Refused::Off, Step::Account),
        Err(r) => refused(r, Step::Account),
    }
}

/// Change the password: the current one, and the new one (12 characters at least). Every other
/// session ends.
#[utoipa::path(put, path = "/api/v1/account/password", tag = "sign-in", request_body = PasswordChange,
    responses((status = 200, body = PasswordChanged), (status = 400, body = ProblemDoc), (status = 401, body = ProblemDoc), (status = 403, body = ProblemDoc), (status = 409, body = ProblemDoc), (status = 429, body = ProblemDoc)))]
async fn change_password(
    _caller: Caller,
    State(state): State<PlatformState>,
    ext: Extensions,
    headers: HeaderMap,
    ApiJson(body): ApiJson<PasswordChange>,
) -> Response {
    let session = match password_session(&ext) {
        Ok(s) => s,
        Err(res) => return res,
    };
    let source = state.sign_in.source(peer(&ext), &headers);
    match state
        .sign_in
        .change_password(session, &source, &headers, &body.current, &body.password)
        .await
    {
        Ok(ended) => Json(PasswordChanged {
            sessions_ended: ended,
        })
        .into_response(),
        Err(r) => refused(r, Step::Account),
    }
}

/// Every signed-in session: the browser, the address it signed in from, when it started, when
/// it was last used and when it ends at the latest. The session of this request is marked.
#[utoipa::path(get, path = "/api/v1/account/sessions", tag = "sign-in",
    responses((status = 200, body = Vec<SessionInfo>), (status = 401, body = ProblemDoc)))]
async fn sessions(
    _caller: Caller,
    State(state): State<PlatformState>,
    ext: Extensions,
) -> Response {
    let current = ext.get::<OwnerSession>().map(|s| s.id);
    match state.sign_in.sessions(current).await {
        Ok(list) => Json(list).into_response(),
        Err(r) => refused(r, Step::Account),
    }
}

/// End a session: it is refused from its next request on.
#[utoipa::path(delete, path = "/api/v1/account/sessions/{id}", tag = "sign-in", params(("id" = i64, Path, description = "The session's id")),
    responses((status = 200, body = SignedIn), (status = 401, body = ProblemDoc), (status = 404, body = ProblemDoc)))]
async fn end_session(
    caller: Caller,
    State(state): State<PlatformState>,
    ApiPath(id): ApiPath<i64>,
) -> Response {
    match state.sign_in.end(id, &caller.actor()).await {
        Ok(true) => Json(SignedIn { signed_in: false }).into_response(),
        Ok(false) => {
            let mut problem =
                Problem::new(StatusCode::NOT_FOUND, "singularr.not_found", "Not found");
            problem.detail = Some("No such session.".into());
            problem.into_response()
        }
        Err(r) => refused(r, Step::Account),
    }
}

/// Begin turning on the second factor: the password, then a new key for the authenticator app,
/// shown once. It takes effect once a code from the app confirms it.
#[utoipa::path(post, path = "/api/v1/account/second-factor", tag = "sign-in", request_body = PasswordBody,
    responses((status = 200, body = NewKey), (status = 401, body = ProblemDoc), (status = 403, body = ProblemDoc), (status = 409, body = ProblemDoc), (status = 429, body = ProblemDoc)))]
async fn second_factor_begin(
    _caller: Caller,
    State(state): State<PlatformState>,
    ext: Extensions,
    headers: HeaderMap,
    ApiJson(body): ApiJson<PasswordBody>,
) -> Response {
    if let Err(res) = password_session(&ext) {
        return res;
    }
    let source = state.sign_in.source(peer(&ext), &headers);
    match state
        .sign_in
        .second_factor_begin(&source, &headers, &body.password)
        .await
    {
        Ok(key) => with_cookies(StatusCode::OK, key, Vec::new()),
        Err(r) => refused(r, Step::Account),
    }
}

/// Turn the second factor on with a code from the app. The ten recovery codes are in this
/// answer and nowhere else; each works once in place of a code.
#[utoipa::path(post, path = "/api/v1/account/second-factor/confirm", tag = "sign-in", request_body = CodeBody,
    responses((status = 200, body = RecoveryCodes), (status = 401, body = ProblemDoc), (status = 403, body = ProblemDoc), (status = 409, body = ProblemDoc), (status = 429, body = ProblemDoc), (status = 503, body = ProblemDoc)))]
async fn second_factor_confirm(
    _caller: Caller,
    State(state): State<PlatformState>,
    ext: Extensions,
    headers: HeaderMap,
    ApiJson(body): ApiJson<CodeBody>,
) -> Response {
    let session = match password_session(&ext) {
        Ok(s) => s,
        Err(res) => return res,
    };
    let source = state.sign_in.source(peer(&ext), &headers);
    match state
        .sign_in
        .second_factor_confirm(session, &source, &headers, &body.code)
        .await
    {
        Ok(codes) => with_cookies(
            StatusCode::OK,
            RecoveryCodes {
                recovery_codes: codes,
            },
            Vec::new(),
        ),
        Err(r) => refused(r, Step::Account),
    }
}

/// Turn the second factor off: the password first. Its recovery codes go.
#[utoipa::path(delete, path = "/api/v1/account/second-factor", tag = "sign-in", request_body = PasswordBody,
    responses((status = 200, body = SignedIn), (status = 401, body = ProblemDoc), (status = 403, body = ProblemDoc), (status = 409, body = ProblemDoc), (status = 429, body = ProblemDoc)))]
async fn second_factor_off(
    _caller: Caller,
    State(state): State<PlatformState>,
    ext: Extensions,
    headers: HeaderMap,
    ApiJson(body): ApiJson<PasswordBody>,
) -> Response {
    let session = match password_session(&ext) {
        Ok(s) => s,
        Err(res) => return res,
    };
    let source = state.sign_in.source(peer(&ext), &headers);
    match state
        .sign_in
        .second_factor_off(session, &source, &headers, &body.password)
        .await
    {
        Ok(()) => Json(SignedIn { signed_in: true }).into_response(),
        Err(r) => refused(r, Step::Account),
    }
}

/// A new set of ten recovery codes: the password first. The earlier set stops working. The
/// codes are in this answer and nowhere else.
#[utoipa::path(post, path = "/api/v1/account/recovery-codes", tag = "sign-in", request_body = PasswordBody,
    responses((status = 200, body = RecoveryCodes), (status = 401, body = ProblemDoc), (status = 403, body = ProblemDoc), (status = 409, body = ProblemDoc), (status = 429, body = ProblemDoc)))]
async fn recovery_codes(
    _caller: Caller,
    State(state): State<PlatformState>,
    ext: Extensions,
    headers: HeaderMap,
    ApiJson(body): ApiJson<PasswordBody>,
) -> Response {
    let session = match password_session(&ext) {
        Ok(s) => s,
        Err(res) => return res,
    };
    let source = state.sign_in.source(peer(&ext), &headers);
    match state
        .sign_in
        .recovery_codes_new(session, &source, &headers, &body.password)
        .await
    {
        Ok(codes) => with_cookies(
            StatusCode::OK,
            RecoveryCodes {
                recovery_codes: codes,
            },
            Vec::new(),
        ),
        Err(r) => refused(r, Step::Account),
    }
}

/// The routes before a session, relative to `/api/v1`: no caller is asked. Each write comes
/// from the workspace itself and carries the CSRF cookie's value ([`pre_session_writes`]).
pub fn public<S>() -> Router<S>
where
    S: Clone + Send + Sync + 'static,
    PlatformState: FromRef<S>,
{
    Router::new()
        .route("/signin", get(overview).post(sign_in))
        .route("/signin/setup", post(setup))
        .route("/signin/reset", post(reset))
        .route_layer(middleware::from_fn(pre_session_writes))
}

/// The signed-in owner's own routes, relative to `/api/v1`, behind the read check.
pub fn router<S>() -> Router<S>
where
    S: Clone + Send + Sync + 'static,
    PlatformState: FromRef<S>,
{
    Router::new()
        .route("/signout", post(sign_out))
        .route("/account", get(account))
        .route("/account/password", put(change_password))
        .route("/account/sessions", get(sessions))
        .route("/account/sessions/{id}", delete(end_session))
        .route(
            "/account/second-factor",
            post(second_factor_begin).delete(second_factor_off),
        )
        .route(
            "/account/second-factor/confirm",
            post(second_factor_confirm),
        )
        .route("/account/recovery-codes", post(recovery_codes))
}

#[derive(utoipa::OpenApi)]
#[openapi(paths(
    overview,
    sign_in,
    setup,
    reset,
    sign_out,
    account,
    change_password,
    sessions,
    end_session,
    second_factor_begin,
    second_factor_confirm,
    second_factor_off,
    recovery_codes
))]
pub struct SignInDoc;
