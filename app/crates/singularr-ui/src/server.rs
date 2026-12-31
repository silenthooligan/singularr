//! The server's side (feature `ssr`): the options of the Leptos build, the document around
//! [`App`], the routes, and the render of one request, in order, its scripts under the
//! response's nonce.
//!
//! leptos_axum comes without its default features (the workspace's `Cargo.toml`): the server
//! serves `/pkg` itself and mounts no server function. So [`Site::new`] starts Leptos's executor
//! on Tokio, and the routes are listed in [`PATHS`]: leptos_axum's route listing, without those
//! features, would print a warning meant for servers that run in a JavaScript host. A test holds
//! [`PATHS`] to the routes of [`App`].

use crate::App;
use axum::body::Body;
use axum::http::{Request, Response};
use leptos::prelude::*;
use leptos_meta::{HashedStylesheet, MetaTags};
use std::sync::Arc;

/// The name of the build's files (`output-name` in the workspace's `Cargo.toml`): under `/pkg`,
/// `singularr.<hash>.js`, `.wasm` and `.css`, the hashes in `hash.txt` beside the binary.
pub const OUTPUT_NAME: &str = "singularr";

/// The addresses this interface renders, each in order: the routes of [`App`], which a test
/// holds this list to.
pub const PATHS: &[&str] = &["/shell"];

/// The interface as the server renders it: the options of its build.
pub struct Site {
    options: LeptosOptions,
}

impl Site {
    /// The interface whose build is in `site_root` (cargo leptos's site folder, with `pkg/` in
    /// it). `hashed`: the files carry the hashes that `hash.txt` beside the binary names, which
    /// must then be there; otherwise the plain names. Starts Leptos's executor on Tokio, once
    /// for the process.
    pub fn new(site_root: &str, hashed: bool) -> Site {
        // Already started (a second interface, or a test after another): nothing to do.
        let _ = any_spawner::Executor::init_tokio();
        let options = LeptosOptions::builder()
            .output_name(OUTPUT_NAME)
            .site_root(site_root)
            .hash_files(hashed)
            .env(Env::PROD)
            .build();
        Site { options }
    }

    /// The addresses this interface renders ([`PATHS`]).
    pub fn paths(&self) -> impl Iterator<Item = &'static str> {
        PATHS.iter().copied()
    }

    /// One page, rendered in order. `nonce` is the response's: every script of the page carries
    /// it, and the response's Content-Security-Policy allows it.
    pub async fn render(&self, nonce: &str, request: Request<Body>) -> Response<Body> {
        let options = self.options.clone();
        let nonce: Arc<str> = Arc::from(nonce);
        let handler = leptos_axum::render_app_to_stream_in_order_with_context(
            move || provide_context(Nonce::from_value(nonce.clone())),
            move || document(options.clone()),
        );
        handler(request).await
    }
}

/// The document around [`App`]: the head with the stylesheet and the hydration script, both
/// under the build's names, then the app.
pub fn document(options: LeptosOptions) -> impl IntoView {
    view! {
        <!DOCTYPE html>
        <html lang="en">
            <head>
                <meta charset="utf-8"/>
                <meta name="viewport" content="width=device-width, initial-scale=1"/>
                <meta name="theme-color" content="#161311"/>
                <link rel="icon" href="/brand/favicon.svg"/>
                <HashedStylesheet options=options.clone() id="leptos"/>
                <HydrationScripts options/>
                <MetaTags/>
            </head>
            <body>
                <App/>
            </body>
        </html>
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use leptos_router::SsrMode;

    /// The interface with the plain names: no `hash.txt` beside a test binary.
    fn site() -> Site {
        Site::new("target/site", false)
    }

    async fn page(site: &Site, nonce: &str, path: &str) -> String {
        let request = Request::builder().uri(path).body(Body::empty()).unwrap();
        let response = site.render(nonce, request).await;
        let bytes = axum::body::to_bytes(response.into_body(), usize::MAX)
            .await
            .unwrap();
        String::from_utf8(bytes.to_vec()).unwrap()
    }

    /// Every tag of a page with this opening, as written.
    fn tags<'a>(html: &'a str, open: &str) -> Vec<&'a str> {
        html.match_indices(open)
            .map(|(at, _)| &html[at..at + html[at..].find('>').unwrap()])
            .collect()
    }

    /// Use the executor Leptos itself calls. A separate copy of the executor
    /// dependency would leave this task without a runtime.
    #[tokio::test]
    async fn the_site_starts_the_executor_used_by_leptos() {
        let _site = site();
        let (send, receive) = tokio::sync::oneshot::channel();
        leptos::task::spawn(async move {
            let _ = send.send("ready");
        });
        let result = tokio::time::timeout(std::time::Duration::from_secs(5), receive)
            .await
            .expect("Leptos did not run the task")
            .expect("the task stopped before it answered");
        assert_eq!(result, "ready");
    }

    /// One route, `/shell`: the routes of the app are [`PATHS`], and each renders in order.
    #[tokio::test]
    async fn every_route_renders_in_order() {
        let site = site();
        assert_eq!(site.paths().collect::<Vec<_>>(), ["/shell"]);
        let routes = leptos_axum::generate_route_list(App);
        let listed: Vec<&str> = routes.iter().map(|route| route.path()).collect();
        assert_eq!(listed, PATHS);
        for route in &routes {
            assert_eq!(*route.mode(), SsrMode::InOrder, "{}", route.path());
        }
    }

    /// Every route has its size budget for each of the three files of the build (`budget.txt`,
    /// which tools/leptos_budget.sh holds the image's build to), and every budget its route.
    #[tokio::test]
    async fn every_route_has_its_size_budget() {
        let site = site();
        let budget =
            std::fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/budget.txt")).unwrap();
        let lines: Vec<Vec<&str>> = budget
            .lines()
            .filter(|line| !line.trim().is_empty() && !line.trim_start().starts_with('#'))
            .map(|line| line.split_whitespace().collect())
            .collect();
        for path in site.paths() {
            let mut kinds: Vec<&str> = lines
                .iter()
                .filter(|line| line[0] == path)
                .map(|line| line[1])
                .collect();
            kinds.sort_unstable();
            assert_eq!(kinds, ["css", "js", "wasm"], "{path}");
        }
        for line in &lines {
            assert_eq!(line.len(), 3, "{line:?}");
            assert!(site.paths().any(|path| path == line[0]), "{line:?}");
            assert!(line[2].parse::<u64>().is_ok(), "{line:?}");
        }
    }

    /// The shell, with the tokens' stylesheet and the hydration script, and every script of the
    /// page under the response's nonce: the policy allows no other script.
    #[tokio::test]
    async fn the_shell_renders_with_its_scripts_under_the_nonce() {
        let site = site();
        let html = page(&site, "a1b2c3d4", "/shell").await;
        assert!(html.starts_with("<!DOCTYPE html>"), "{html}");
        assert!(html.contains("<title>Singularr</title>"), "{html}");
        assert!(html.contains("/pkg/singularr.css"), "{html}");
        assert!(html.contains("/pkg/singularr.js"), "{html}");
        assert!(html.contains("data-hydrated=\"false\""), "{html}");
        let scripts = tags(&html, "<script");
        assert!(!scripts.is_empty(), "{html}");
        for script in scripts {
            assert!(script.contains("nonce=\"a1b2c3d4\""), "{script}");
        }
        // Another response, another nonce.
        let html = page(&site, "e5f6a7b8", "/shell").await;
        assert!(html.contains("nonce=\"e5f6a7b8\""), "{html}");
        assert!(!html.contains("a1b2c3d4"), "{html}");
    }

    /// Every link of the shell leaves the router: the web client's pages are not this
    /// interface's to render.
    #[tokio::test]
    async fn every_link_of_the_shell_leaves_the_router() {
        let html = page(&site(), "a1b2c3d4", "/shell").await;
        let links = tags(&html, "<a ");
        assert_eq!(links.len(), crate::PAGES.len() + 1, "{html}");
        for link in links {
            assert!(link.contains("rel=\"external\""), "{link}");
        }
    }
}
