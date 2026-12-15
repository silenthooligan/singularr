//! Singularr's Leptos interface: the design tokens (`style/singularr.css`), the shell, and one
//! route, `/shell`, behind a flag that is off by default (`SINGULARR_LEPTOS_SHELL`, read by the
//! app's `boot.rs`). The server renders it ([`server`], feature `ssr`); the browser hydrates it
//! (feature `hydrate`, the WebAssembly cargo leptos builds).
//!
//! The rules every page here keeps:
//!
//! - **In order.** Every route renders with `SsrMode::InOrder`, never out of order: the
//!   out-of-order Suspense race of the 0.9 release candidates stays out.
//! - **`try_` accessors.** Signals are read and written with `try_get` and `try_set`, which give
//!   `None` once a signal is gone instead of panicking.
//! - **`rel="external"`.** A link to an address this interface does not render (the web
//!   client's pages, the API) carries it, so the router lets the browser load the address.
//! - **Named endpoints.** A server function names its endpoint (`endpoint = "..."` in its
//!   attribute): 0.9 hashes the default address, so the server and the browser, built apart,
//!   would not agree on it.
#![cfg_attr(not(feature = "hydrate"), forbid(unsafe_code))]
#![cfg_attr(feature = "hydrate", deny(unsafe_code))]
#![recursion_limit = "512"]

use leptos::prelude::*;
use leptos_meta::{Title, provide_meta_context};
use leptos_router::components::{Route, Router, Routes};
use leptos_router::{SsrMode, path};

#[cfg(feature = "ssr")]
pub mod server;

/// The web client's pages the shell links to: the address and the name.
pub const PAGES: [(&str, &str); 5] = [
    ("/", "Home"),
    ("/movies", "Movies"),
    ("/shows", "Shows"),
    ("/activity", "Activity"),
    ("/settings", "Settings"),
];

/// The routes this interface renders.
#[component]
pub fn App() -> impl IntoView {
    provide_meta_context();
    view! {
        <Title text="Singularr"/>
        <Router>
            <Routes fallback=|| "Page not found">
                <Route path=path!("/shell") view=Shell ssr=SsrMode::InOrder/>
            </Routes>
        </Router>
    }
}

/// The shell: the top bar with the brand and the web client's pages, then the page.
/// `data-hydrated` turns `true` once the browser has taken the page over.
#[component]
pub fn Shell() -> impl IntoView {
    let hydrated = RwSignal::new(false);
    // Effects run only in the browser: this one marks the page as hydrated.
    Effect::new(move || {
        let _ = hydrated.try_set(true);
    });
    let pages = PAGES
        .iter()
        .map(|(href, name)| view! { <a href=*href rel="external">{*name}</a> })
        .collect_view();
    view! {
        <div class="shell" data-hydrated=move || hydrated.try_get().unwrap_or(false).to_string()>
            <header class="top">
                <a class="brand" href="/" rel="external">
                    <img src="/brand/favicon.svg" alt="" width="24" height="24"/>
                    <span>"Singularr"</span>
                </a>
                <nav aria-label="Pages">{pages}</nav>
            </header>
            <main class="page">
                <h1>"Singularr"</h1>
                <p>"The first page of the new interface. The pages above open the current one."</p>
            </main>
        </div>
    }
}

/// The browser's start, which the hydration script calls: hydrate what the server rendered.
/// wasm-bindgen's export is unsafe code of its own making, allowed here alone.
#[cfg(feature = "hydrate")]
#[allow(unsafe_code)]
mod browser {
    use wasm_bindgen::prelude::wasm_bindgen;

    #[wasm_bindgen]
    pub fn hydrate() {
        leptos::mount::hydrate_body(super::App);
    }
}

#[cfg(test)]
mod tests {
    /// The `:root` block of a stylesheet's tokens layer, from `@layer tokens {` to the line that
    /// closes `:root`.
    fn tokens(css: &str) -> &str {
        let start = css.find("@layer tokens {").expect("a tokens layer");
        let rest = &css[start..];
        let end = rest.find("\n  }\n").expect("the end of :root");
        &rest[..end]
    }

    /// The interface's tokens are the web client's, as they are: one design, two clients.
    #[test]
    fn the_tokens_are_the_web_clients() {
        let dir = env!("CARGO_MANIFEST_DIR");
        let ours = std::fs::read_to_string(format!("{dir}/style/singularr.css")).unwrap();
        let web = std::fs::read_to_string(format!("{dir}/../../web/css/singularr.css")).unwrap();
        assert_eq!(tokens(&ours), tokens(&web));
        assert!(tokens(&ours).contains("--accent: #bba4fd;"));
    }

    /// A server function names its endpoint: no server function's attribute in this crate goes
    /// without one.
    #[test]
    fn every_server_function_names_its_endpoint() {
        let needle = concat!("#[", "server");
        let src = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
        let mut files = vec![src];
        let mut read = 0;
        while let Some(path) = files.pop() {
            if path.is_dir() {
                for entry in std::fs::read_dir(&path).unwrap() {
                    files.push(entry.unwrap().path());
                }
                continue;
            }
            let text = std::fs::read_to_string(&path).unwrap();
            read += 1;
            for (at, _) in text.match_indices(needle) {
                let attribute = &text[at..at + text[at..].find(']').unwrap()];
                assert!(
                    attribute.contains("endpoint"),
                    "{}: a server function without an endpoint: {attribute}",
                    path.display()
                );
            }
        }
        assert!(read >= 2, "read {read} files");
    }
}
