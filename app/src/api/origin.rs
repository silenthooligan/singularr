//! Where a write of a signed-in session comes from. A browser sends the owner's session (the
//! edge's cookie) with any request a page makes, a page of another site's too: that page cannot
//! read the answer, but the write would be done. So every write of a session must come from the
//! workspace itself. `Sec-Fetch-Site` is `same-origin` or `none` (the browser's own word, which
//! no page can set), or, from a browser that does not send it, `Origin` is the workspace's own:
//! its public address (`general.url`) or the address the request was sent to. A request with
//! neither header comes from a client that is not a browser, signed in at the edge on its own,
//! and goes on.
//!
//! A key is no browser's session and is not held to this; a read (GET, HEAD, OPTIONS) is not
//! either. One layer over every route under `/api/v1` that needs a caller (`api::routes`), after
//! the read check has said who the caller is and before the gates.

use super::state::AppState;
use crate::core::auth::Caller;
use crate::core::http::Problem;
use axum::extract::{Request, State};
use axum::http::{HeaderMap, Method, StatusCode, header};
use axum::middleware::Next;
use axum::response::{IntoResponse, Response};

/// Whether the headers say a request comes from the workspace itself, or from no browser at
/// all. `own` is the workspace's public address, when one is set.
pub fn from_the_workspace(headers: &HeaderMap, own: Option<&str>) -> bool {
    if let Some(site) = headers.get("sec-fetch-site") {
        return matches!(site.as_bytes(), b"same-origin" | b"none");
    }
    let Some(origin) = headers.get(header::ORIGIN) else {
        return true;
    };
    let Ok(origin) = origin.to_str() else {
        return false;
    };
    if origin == "null" {
        return false;
    }
    let own = own
        .and_then(|url| reqwest::Url::parse(url.trim()).ok())
        .map(|url| url.origin().ascii_serialization());
    if own.as_deref() == Some(origin) {
        return true;
    }
    headers
        .get(header::HOST)
        .and_then(|host| host.to_str().ok())
        .is_some_and(|host| {
            origin == format!("http://{host}") || origin == format!("https://{host}")
        })
}

/// The layer: a write of a session that does not come from the workspace is refused with 403
/// `singularr.cross_origin` before anything is done.
pub async fn same_origin_writes(
    State(state): State<AppState>,
    req: Request,
    next: Next,
) -> Response {
    let reads = matches!(*req.method(), Method::GET | Method::HEAD | Method::OPTIONS);
    // A key is no browser's session; with no caller the read check has answered already.
    let session = req
        .extensions()
        .get::<Caller>()
        .is_some_and(|caller| !matches!(caller, Caller::Key { .. }));
    if reads
        || !session
        || from_the_workspace(req.headers(), state.settings.text("general.url").as_deref())
    {
        return next.run(req).await;
    }
    let mut problem = Problem::new(
        StatusCode::FORBIDDEN,
        "singularr.cross_origin",
        "Not permitted",
    );
    problem.detail = Some("Make this change from the workspace itself.".into());
    problem.into_response()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn headers(pairs: &[(&str, &str)]) -> HeaderMap {
        let mut h = HeaderMap::new();
        for (name, value) in pairs {
            h.insert(
                axum::http::HeaderName::from_bytes(name.as_bytes()).unwrap(),
                value.parse().unwrap(),
            );
        }
        h
    }

    /// The browser's word decides when it gives it; else the origin must be the workspace's own;
    /// a client that sends neither is no browser.
    #[test]
    fn a_write_must_come_from_the_workspace_or_from_no_browser() {
        let own = Some("https://workspace.example/");
        for (pairs, from_here) in [
            (&[][..], true),
            (&[("sec-fetch-site", "same-origin")][..], true),
            (&[("sec-fetch-site", "none")][..], true),
            (&[("sec-fetch-site", "same-site")][..], false),
            (&[("sec-fetch-site", "cross-site")][..], false),
            (
                &[
                    ("sec-fetch-site", "cross-site"),
                    ("origin", "https://workspace.example"),
                ][..],
                false,
            ),
            (&[("origin", "https://workspace.example")][..], true),
            (&[("origin", "https://evil.example")][..], false),
            (&[("origin", "null")][..], false),
            (
                &[
                    ("origin", "http://10.0.0.5:7300"),
                    ("host", "10.0.0.5:7300"),
                ][..],
                true,
            ),
            (
                &[
                    ("origin", "https://media.example.org"),
                    ("host", "media.example.org"),
                ][..],
                true,
            ),
            (
                &[
                    ("origin", "https://evil.example"),
                    ("host", "media.example.org"),
                ][..],
                false,
            ),
        ] {
            assert_eq!(
                from_the_workspace(&headers(pairs), own),
                from_here,
                "{pairs:?}"
            );
        }
        // Without a public address only the address asked counts.
        assert!(!from_the_workspace(
            &headers(&[("origin", "https://workspace.example")]),
            None
        ));
    }
}
