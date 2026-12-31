//! The web client: the interface, as static files under `SINGULARR_WEB_DIR` (`web/` in the
//! repository). It is a client of `/api/v1` like any other caller; the server only hands out
//! its files.
//!
//! Pages answer at clean addresses (`/movies` is `movies.html`), an address ending in `.html`
//! moves to the clean one, and the addresses of the earlier pages move to their place in
//! this interface. Only files with a known type are served, only from inside the directory,
//! and never a hidden name or the data tools. Text of some length leaves compressed
//! (`api::compress`), and so does a TrueType font; artwork and WOFF fonts are compressed
//! already and leave as they are.
//!
//! Beside it, while its flag is on, the Leptos interface ([`Leptos`], `singularr-ui`): its
//! routes rendered here, each page with a nonce of its own for its scripts, and the build's
//! files under `/pkg`. With the flag off those addresses are the web client's, as before.

use axum::Router;
use axum::body::Body;
use axum::extract::State;
use axum::http::{HeaderMap, HeaderValue, Method, StatusCode, Uri, header};
use axum::response::{IntoResponse, Response};
use axum::routing::get;
use singularr_ui::server::{OUTPUT_NAME, Site};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::UNIX_EPOCH;

/// What a page may load: itself, artwork from the metadata providers' image hosts, and a
/// trailer frame. Styles may be inline because progress bars and meters set their width in
/// a style attribute; scripts may not.
pub const CSP: &str = "default-src 'self'; script-src 'self'; style-src 'self' 'unsafe-inline'; \
img-src 'self' data: https://image.tmdb.org https://artworks.thetvdb.com https://i.ytimg.com; font-src 'self'; \
connect-src 'self'; frame-src https://www.youtube-nocookie.com https://www.youtube.com; \
object-src 'none'; base-uri 'self'; form-action 'self'; frame-ancestors 'none'";

/// The policy of a page of the Leptos interface: [`CSP`], but the page's own scripts run by
/// the response's nonce, and the browser may compile the page's WebAssembly
/// (`'wasm-unsafe-eval'` allows that and nothing else). Every other script stays `'self'`.
fn leptos_csp(nonce: &str) -> String {
    CSP.replacen(
        "script-src 'self';",
        &format!("script-src 'self' 'nonce-{nonce}' 'wasm-unsafe-eval';"),
        1,
    )
}

/// A nonce for one response: 128 random bits, 32 lower-case hex characters.
fn nonce() -> String {
    let mut bytes = [0u8; 16];
    // The system's random source, as the session tokens (uuid) use it.
    if getrandom::fill(&mut bytes).is_err() {
        bytes.copy_from_slice(uuid::Uuid::new_v4().as_bytes());
    }
    hex::encode(bytes)
}

/// The Leptos interface beside the web client, while its flag is on (`SINGULARR_LEPTOS_SHELL`,
/// read in `boot.rs`): its routes, rendered here, and the build's files.
pub struct Leptos {
    site: Site,
    /// The build's files: cargo leptos's `pkg` folder.
    pkg: PathBuf,
}

impl Leptos {
    /// The build in `site` (cargo leptos's site folder) with `hash.txt` beside this binary, as
    /// the image carries them. Refused when `hash.txt` is missing, or names a file that
    /// `site/pkg` lacks: the page would load nothing.
    pub fn load(site: &Path) -> Result<Leptos, String> {
        let exe = std::env::current_exe().map_err(|e| format!("the binary's own path: {e}"))?;
        let hashes = exe.with_file_name("hash.txt");
        let text =
            std::fs::read_to_string(&hashes).map_err(|e| format!("{}: {e}", hashes.display()))?;
        let pkg = site.join("pkg");
        for name in built_files(&text)? {
            let file = pkg.join(&name);
            if !file.is_file() {
                return Err(format!("{} is not there", file.display()));
            }
        }
        Ok(Leptos {
            site: Site::new(&site.to_string_lossy(), true),
            pkg,
        })
    }

    /// The build in `site` under its plain names, without `hash.txt`: for the tests.
    #[cfg(test)]
    fn unhashed(site: &Path) -> Leptos {
        Leptos {
            site: Site::new(&site.to_string_lossy(), false),
            pkg: site.join("pkg"),
        }
    }
}

/// The files `hash.txt` names, one line each (`js: <hash>`): `singularr.<hash>.js`, `.wasm`
/// and `.css`.
fn built_files(hashes: &str) -> Result<Vec<String>, String> {
    let mut files = Vec::new();
    for kind in ["js", "wasm", "css"] {
        let hash = hashes
            .lines()
            .filter_map(|line| line.split_once(':'))
            .find(|(name, _)| name.trim() == kind)
            .map(|(_, hash)| hash.trim())
            .filter(|hash| plain_hash(hash))
            .ok_or_else(|| format!("hash.txt names no {kind} file"))?;
        files.push(format!("{OUTPUT_NAME}.{hash}.{kind}"));
    }
    Ok(files)
}

/// A hash as cargo leptos writes one: the characters of URL-safe base64, nothing else.
fn plain_hash(hash: &str) -> bool {
    !hash.is_empty()
        && hash
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
}

/// What the client hands out: the web client's folder and, while its flag is on, the Leptos
/// interface.
pub struct Interface {
    web: PathBuf,
    leptos: Option<Arc<Leptos>>,
}

impl Interface {
    pub fn new(web: impl Into<PathBuf>, leptos: Option<Arc<Leptos>>) -> Interface {
        Interface {
            web: web.into(),
            leptos,
        }
    }
}

impl From<PathBuf> for Interface {
    fn from(web: PathBuf) -> Interface {
        Interface::new(web, None)
    }
}

impl From<String> for Interface {
    fn from(web: String) -> Interface {
        Interface::new(web, None)
    }
}

#[derive(Clone)]
struct Client {
    root: Arc<PathBuf>,
    leptos: Option<Arc<Leptos>>,
}

/// Answers every address the API does not. Use it as the application's fallback.
pub fn router(client: impl Into<Interface>) -> Router {
    let Interface { web, leptos } = client.into();
    let mut routes = Router::new();
    if let Some(leptos) = &leptos {
        for path in leptos.site.paths() {
            routes = routes.route(path, get(leptos_page));
        }
        routes = routes.route("/pkg/{file}", get(leptos_file));
    }
    routes
        .fallback(serve)
        // Pages, scripts, styles and data leave compressed for a browser that takes that.
        .layer(crate::api::compress::layer())
        .with_state(Client {
            root: Arc::new(web),
            leptos,
        })
}

/// A page of the Leptos interface, rendered in order. Its scripts run by a nonce of its own,
/// which no cache keeps.
async fn leptos_page(State(client): State<Client>, request: axum::extract::Request) -> Response {
    let Some(leptos) = client.leptos.clone() else {
        return StatusCode::NOT_FOUND.into_response();
    };
    let nonce = nonce();
    let Ok(policy) = HeaderValue::from_str(&leptos_csp(&nonce)) else {
        return StatusCode::INTERNAL_SERVER_ERROR.into_response();
    };
    let mut res = leptos.site.render(&nonce, request).await;
    let h = res.headers_mut();
    h.insert(header::CONTENT_SECURITY_POLICY, policy);
    h.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    h.insert(
        header::X_CONTENT_TYPE_OPTIONS,
        HeaderValue::from_static("nosniff"),
    );
    h.insert(header::X_FRAME_OPTIONS, HeaderValue::from_static("DENY"));
    h.insert(
        header::REFERRER_POLICY,
        HeaderValue::from_static("same-origin"),
    );
    res
}

/// A file of the Leptos build under `/pkg`. Its name carries its content's hash, so a browser
/// keeps it for a year without asking again.
async fn leptos_file(
    State(client): State<Client>,
    method: Method,
    axum::extract::Path(name): axum::extract::Path<String>,
    headers: HeaderMap,
) -> Response {
    let Some(leptos) = client.leptos.clone() else {
        return not_found(&client, &method).await;
    };
    let pkg = leptos.pkg.clone();
    let found = tokio::task::spawn_blocking(move || read(&pkg, &name, built_file_type))
        .await
        .unwrap_or(Found::Nothing);
    let Found::File(file) = found else {
        return not_found(&client, &method).await;
    };
    let mut res = respond(file, &method, &headers, StatusCode::OK);
    res.headers_mut().insert(
        header::CACHE_CONTROL,
        HeaderValue::from_static("public, max-age=31536000, immutable"),
    );
    res
}

/// One file, read.
struct File {
    bytes: Vec<u8>,
    content_type: &'static str,
    tag: String,
}

enum Found {
    File(File),
    /// The address names a directory and lacks the closing slash.
    Directory,
    Nothing,
}

async fn serve(
    State(client): State<Client>,
    method: Method,
    uri: Uri,
    headers: HeaderMap,
) -> Response {
    if method != Method::GET && method != Method::HEAD {
        return (
            StatusCode::METHOD_NOT_ALLOWED,
            [(header::ALLOW, "GET, HEAD")],
            "Method not allowed",
        )
            .into_response();
    }
    let Some(path) = decode(uri.path()) else {
        return not_found(&client, &method).await;
    };
    // An address a browser would read as another site's (two slashes, a backslash, or a
    // control character it drops) leads nowhere: no answer moves the browser to it.
    if path.starts_with("//") || path.contains('\\') || path.chars().any(char::is_control) {
        return not_found(&client, &method).await;
    }
    if let Some(to) = moved(&path) {
        return redirect(StatusCode::FOUND, to, uri.query());
    }
    if let Some(to) = clean(&path) {
        return redirect(StatusCode::PERMANENT_REDIRECT, &to, uri.query());
    }
    match read_in_background(&client, path.clone()).await {
        Found::File(file) => respond(file, &method, &headers, StatusCode::OK),
        Found::Directory => redirect(
            StatusCode::PERMANENT_REDIRECT,
            &format!("{path}/"),
            uri.query(),
        ),
        Found::Nothing => not_found(&client, &method).await,
    }
}

async fn read_in_background(client: &Client, path: String) -> Found {
    let root = client.root.clone();
    tokio::task::spawn_blocking(move || read(&root, &path, content_type))
        .await
        .unwrap_or(Found::Nothing)
}

/// The page of an address that leads nowhere: the client's own `404.html` when it has one.
async fn not_found(client: &Client, method: &Method) -> Response {
    match read_in_background(client, "/404".to_string()).await {
        Found::File(file) => respond(file, method, &HeaderMap::new(), StatusCode::NOT_FOUND),
        _ => (
            StatusCode::NOT_FOUND,
            [(header::CONTENT_TYPE, "text/plain; charset=utf-8")],
            "Page not found",
        )
            .into_response(),
    }
}

fn redirect(status: StatusCode, to: &str, query: Option<&str>) -> Response {
    let location = match query.filter(|q| !q.is_empty()) {
        Some(q) => format!("{to}?{q}"),
        None => to.to_string(),
    };
    match HeaderValue::from_str(&location) {
        Ok(value) => (status, [(header::LOCATION, value)]).into_response(),
        Err(_) => StatusCode::BAD_REQUEST.into_response(),
    }
}

fn respond(file: File, method: &Method, asked: &HeaderMap, status: StatusCode) -> Response {
    let unchanged = status == StatusCode::OK
        && asked
            .get(header::IF_NONE_MATCH)
            .and_then(|v| v.to_str().ok())
            .is_some_and(|v| {
                v.split(',')
                    .any(|t| t.trim().trim_start_matches("W/") == file.tag)
            });
    let page = file.content_type.starts_with("text/html");
    // Pages, scripts, styles and data are checked against the server on every load, so a new
    // build of the interface shows at once; artwork and fonts are kept by the browser.
    let lasting = file.content_type.starts_with("image/") || file.content_type.starts_with("font/");
    let mut res = if unchanged {
        StatusCode::NOT_MODIFIED.into_response()
    } else if *method == Method::HEAD {
        status.into_response()
    } else {
        (status, Body::from(file.bytes)).into_response()
    };
    let h = res.headers_mut();
    h.insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static(file.content_type),
    );
    if let Ok(tag) = HeaderValue::from_str(&file.tag) {
        h.insert(header::ETAG, tag);
    }
    h.insert(
        header::CACHE_CONTROL,
        HeaderValue::from_static(if lasting {
            "public, max-age=604800"
        } else {
            "no-cache"
        }),
    );
    h.insert(
        header::X_CONTENT_TYPE_OPTIONS,
        HeaderValue::from_static("nosniff"),
    );
    if page {
        h.insert(
            header::CONTENT_SECURITY_POLICY,
            HeaderValue::from_static(CSP),
        );
        h.insert(header::X_FRAME_OPTIONS, HeaderValue::from_static("DENY"));
        h.insert(
            header::REFERRER_POLICY,
            HeaderValue::from_static("same-origin"),
        );
    }
    res
}

/// Addresses of the earlier pages, and where each one lives now.
fn moved(path: &str) -> Option<&'static str> {
    let rel = path.trim_start_matches('/');
    let (first, rest) = rel.split_once('/').unwrap_or((rel, ""));
    match (first, !rest.is_empty()) {
        ("movies" | "title" | "titles", true) => Some("/movies"),
        ("shows", true) => Some("/shows"),
        ("rules", true) if rest.starts_with("lab") => Some("/lab"),
        ("rules", true) => Some("/rules"),
        ("policy" | "shadow", _) => Some("/rules"),
        ("api", false) => Some("/settings"),
        ("home-movies", _) => Some("/"),
        _ => None,
    }
}

/// The clean form of an address that names a page file: `/x.html` is `/x`, `/index.html` is
/// `/`, `/dir/index.html` is `/dir/`.
fn clean(path: &str) -> Option<String> {
    let stem = path.strip_suffix(".html")?;
    Some(match stem.strip_suffix("index") {
        Some(dir) if dir.ends_with('/') => dir.to_string(),
        _ => stem.to_string(),
    })
}

/// The path with its percent escapes resolved; `None` when they do not spell UTF-8.
fn decode(path: &str) -> Option<String> {
    let bytes = path.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' {
            let hex = path.get(i + 1..i + 3)?;
            out.push(u8::from_str_radix(hex, 16).ok()?);
            i += 3;
        } else {
            out.push(bytes[i]);
            i += 1;
        }
    }
    String::from_utf8(out).ok()
}

/// A relative path made of plain names: no step up, no hidden name, no backslash, no drive,
/// and not a folder that is not the workspace's to hand out: the data tools, and the request
/// portal's pages (the request face serves those; here they would be a second interface on
/// sample data).
fn safe(rel: &str) -> bool {
    !rel.contains(['\\', '\0', ':'])
        && !rel.contains("//")
        && rel.split('/').all(|s| !s.starts_with('.'))
        && !["tools", "portal"]
            .iter()
            .any(|dir| rel == *dir || rel.starts_with(&format!("{dir}/")))
}

fn content_type(path: &Path) -> Option<&'static str> {
    Some(match path.extension()?.to_str()? {
        "html" => "text/html; charset=utf-8",
        "css" => "text/css; charset=utf-8",
        "js" => "text/javascript; charset=utf-8",
        "json" | "map" => "application/json",
        "webmanifest" => "application/manifest+json",
        "txt" => "text/plain; charset=utf-8",
        "svg" => "image/svg+xml",
        "png" => "image/png",
        "jpg" | "jpeg" => "image/jpeg",
        "webp" => "image/webp",
        "avif" => "image/avif",
        "gif" => "image/gif",
        "ico" => "image/x-icon",
        "woff2" => "font/woff2",
        "woff" => "font/woff",
        "ttf" => "font/ttf",
        _ => return None,
    })
}

/// The type of a file of the Leptos build under `/pkg`: the web client's types, and
/// WebAssembly, which only the build holds. A `.wasm` file in the web client's folder has no
/// type there and is not served, as before the Leptos interface.
fn built_file_type(path: &Path) -> Option<&'static str> {
    match path.extension()?.to_str()? {
        "wasm" => Some("application/wasm"),
        _ => content_type(path),
    }
}

/// The file an address names: the file itself, the page of that name, or a directory's
/// `index.html`. Every candidate is resolved (links included) and must stay inside `root`, and
/// only a file `types` knows is served.
fn read(root: &Path, path: &str, types: fn(&Path) -> Option<&'static str>) -> Found {
    let rel = path.trim_start_matches('/');
    if !safe(rel) {
        return Found::Nothing;
    }
    let Ok(root) = std::fs::canonicalize(root) else {
        return Found::Nothing;
    };
    let candidates = if rel.is_empty() || rel.ends_with('/') {
        vec![format!("{rel}index.html")]
    } else {
        vec![rel.to_string(), format!("{rel}.html")]
    };
    for candidate in candidates {
        let Ok(full) = std::fs::canonicalize(root.join(&candidate)) else {
            continue;
        };
        if !full.starts_with(&root) {
            continue;
        }
        let Ok(meta) = std::fs::metadata(&full) else {
            continue;
        };
        if meta.is_dir() {
            return Found::Directory;
        }
        let Some(content_type) = types(&full) else {
            continue;
        };
        let Ok(bytes) = std::fs::read(&full) else {
            continue;
        };
        let changed = meta
            .modified()
            .ok()
            .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
            .map_or(0, |d| d.as_secs());
        return Found::File(File {
            tag: format!("\"{:x}-{changed:x}\"", bytes.len()),
            bytes,
            content_type,
        });
    }
    Found::Nothing
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::http::Request;
    use tower::ServiceExt;

    /// A client directory of its own under the system's temporary directory.
    fn site(name: &str) -> PathBuf {
        let dir =
            std::env::temp_dir().join(format!("singularr-client-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        for sub in ["css", "guide", "portal", "tools", ".cache"] {
            std::fs::create_dir_all(dir.join(sub)).unwrap();
        }
        let write = |rel: &str, text: &str| std::fs::write(dir.join(rel), text).unwrap();
        write("index.html", "<title>Home</title>");
        write("movies.html", "<title>Movies</title>");
        write("404.html", "<title>Not here</title>");
        write("css/singularr.css", "body{}");
        write("portal/index.html", "<title>Portal</title>");
        write("guide/index.html", "<title>Guide</title>");
        write("tools/build_data.py", "print()");
        write(".cache/tmdb.json", "{}");
        write("NOTES.md", "notes");
        dir
    }

    /// A notification keeps an image only from a host the page may show artwork from.
    #[test]
    fn every_artwork_host_a_notification_keeps_is_one_the_page_allows() {
        let images = CSP
            .split(';')
            .map(str::trim)
            .find_map(|rule| rule.strip_prefix("img-src "))
            .unwrap();
        let allowed: Vec<&str> = images.split_whitespace().collect();
        for host in crate::notify::model::ARTWORK_HOSTS {
            assert!(
                allowed.contains(&format!("https://{host}").as_str()),
                "{host}: {images}"
            );
        }
    }

    async fn get(dir: &Path, uri: &str, headers: &[(&str, &str)]) -> Response {
        let mut req = Request::builder().uri(uri);
        for (k, v) in headers {
            req = req.header(*k, *v);
        }
        router(dir.to_path_buf())
            .oneshot(req.body(Body::empty()).unwrap())
            .await
            .unwrap()
    }

    async fn fetch(app: &Router, uri: &str, headers: &[(&str, &str)]) -> Response {
        let mut req = Request::builder().uri(uri);
        for (k, v) in headers {
            req = req.header(*k, *v);
        }
        app.clone()
            .oneshot(req.body(Body::empty()).unwrap())
            .await
            .unwrap()
    }

    /// A Leptos build under its plain names, as cargo leptos writes one without hashes, in a
    /// folder of its own; and the client with it beside the web client in `web`.
    fn with_leptos(web: &Path, name: &str) -> (PathBuf, Router) {
        let dir =
            std::env::temp_dir().join(format!("singularr-leptos-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("pkg")).unwrap();
        std::fs::write(
            dir.join("pkg/singularr.js"),
            "export default async () => {};",
        )
        .unwrap();
        std::fs::write(dir.join("pkg/singularr.Ab-9_x.wasm"), vec![0u8; 4096]).unwrap();
        let leptos = Some(Arc::new(Leptos::unhashed(&dir)));
        let app = router(Interface::new(web.to_path_buf(), leptos));
        (dir, app)
    }

    async fn bytes(res: Response) -> Vec<u8> {
        axum::body::to_bytes(res.into_body(), usize::MAX)
            .await
            .unwrap()
            .to_vec()
    }

    async fn text(res: Response) -> String {
        String::from_utf8(bytes(res).await).unwrap()
    }

    #[test]
    fn page_files_move_to_their_clean_address() {
        assert_eq!(clean("/movies.html").as_deref(), Some("/movies"));
        assert_eq!(clean("/index.html").as_deref(), Some("/"));
        assert_eq!(clean("/portal/index.html").as_deref(), Some("/portal/"));
        assert_eq!(clean("/reindex.html").as_deref(), Some("/reindex"));
        assert_eq!(clean("/movies"), None);
        assert_eq!(clean("/css/singularr.css"), None);
    }

    #[test]
    fn earlier_addresses_move_to_this_interface() {
        assert_eq!(moved("/movies/42"), Some("/movies"));
        assert_eq!(moved("/shows/7"), Some("/shows"));
        assert_eq!(moved("/rules/lab"), Some("/lab"));
        assert_eq!(moved("/rules/shadow"), Some("/rules"));
        assert_eq!(moved("/policy"), Some("/rules"));
        assert_eq!(moved("/home-movies"), Some("/"));
        assert_eq!(moved("/movies"), None);
        assert_eq!(moved("/rules"), None);
        assert_eq!(moved("/"), None);
    }

    #[test]
    fn only_plain_names_are_safe() {
        assert!(safe("movies"));
        assert!(safe("css/singularr.css"));
        assert!(safe("guide/"));
        assert!(!safe("../secret"));
        assert!(!safe("css/../../secret"));
        assert!(!safe(".cache/tmdb.json"));
        assert!(!safe("css/.hidden"));
        assert!(!safe("tools/build_data.py"));
        assert!(!safe("portal/index.html"));
        assert!(!safe("portal"));
        assert!(safe("portals"));
        assert!(!safe("c:/windows"));
        assert!(!safe("a\\b"));
        assert!(!safe("a//b"));
    }

    #[test]
    fn escapes_are_resolved_before_the_checks() {
        assert_eq!(decode("/a%20b").as_deref(), Some("/a b"));
        assert_eq!(decode("/%2e%2e/secret").as_deref(), Some("/../secret"));
        assert_eq!(decode("/%zz"), None);
        assert_eq!(decode("/%f"), None);
        assert_eq!(decode("/%ff"), None);
    }

    #[tokio::test]
    async fn pages_answer_at_clean_addresses() {
        let dir = site("pages");
        let res = get(&dir, "/", &[]).await;
        assert_eq!(res.status(), StatusCode::OK);
        assert_eq!(res.headers()[header::CONTENT_SECURITY_POLICY], CSP);
        assert_eq!(res.headers()[header::X_FRAME_OPTIONS], "DENY");
        assert_eq!(res.headers()[header::CACHE_CONTROL], "no-cache");
        assert!(text(res).await.contains("Home"));
        let res = get(&dir, "/movies", &[]).await;
        assert_eq!(res.status(), StatusCode::OK);
        assert!(text(res).await.contains("Movies"));
        let res = get(&dir, "/movies.html?sort=year", &[]).await;
        assert_eq!(res.status(), StatusCode::PERMANENT_REDIRECT);
        assert_eq!(res.headers()[header::LOCATION], "/movies?sort=year");
        let res = get(&dir, "/guide", &[]).await;
        assert_eq!(res.status(), StatusCode::PERMANENT_REDIRECT);
        assert_eq!(res.headers()[header::LOCATION], "/guide/");
        let res = get(&dir, "/guide/", &[]).await;
        assert!(text(res).await.contains("Guide"));
        // The request portal's pages are the request face's to serve, never the workspace's.
        let res = get(&dir, "/portal/", &[]).await;
        assert_eq!(res.status(), StatusCode::NOT_FOUND);
        let res = get(&dir, "/css/singularr.css", &[]).await;
        assert_eq!(res.status(), StatusCode::OK);
        assert!(
            res.headers()[header::CONTENT_TYPE]
                .to_str()
                .unwrap()
                .starts_with("text/css")
        );
        assert!(!res.headers().contains_key(header::CONTENT_SECURITY_POLICY));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn long_text_leaves_compressed_and_artwork_as_it_is() {
        use std::io::Read;
        let dir = site("compressed");
        let css = ".row { display: flex; gap: 8px }".repeat(200);
        std::fs::write(dir.join("css/long.css"), &css).unwrap();
        std::fs::write(dir.join("poster.png"), vec![7u8; 8192]).unwrap();
        let takes_both = [("accept-encoding", "gzip, deflate, br")];

        // Brotli for a browser that takes both.
        let res = get(&dir, "/css/long.css", &takes_both).await;
        assert_eq!(res.status(), StatusCode::OK);
        assert_eq!(res.headers()[header::CONTENT_ENCODING], "br");
        assert!(
            res.headers()[header::VARY]
                .to_str()
                .unwrap()
                .eq_ignore_ascii_case("accept-encoding")
        );
        assert!(res.headers().contains_key(header::ETAG));
        let packed = bytes(res).await;
        assert!(packed.len() * 4 < css.len(), "{} bytes", packed.len());
        let mut back = String::new();
        brotli::Decompressor::new(&packed[..], 4096)
            .read_to_string(&mut back)
            .unwrap();
        assert_eq!(back, css);

        // gzip for one that takes only that.
        let res = get(&dir, "/css/long.css", &[("accept-encoding", "gzip")]).await;
        assert_eq!(res.headers()[header::CONTENT_ENCODING], "gzip");
        let packed = bytes(res).await;
        let mut back = String::new();
        flate2::read::GzDecoder::new(&packed[..])
            .read_to_string(&mut back)
            .unwrap();
        assert_eq!(back, css);

        // The bytes as they are for a caller that does not ask.
        let res = get(&dir, "/css/long.css", &[]).await;
        assert!(!res.headers().contains_key(header::CONTENT_ENCODING));
        assert_eq!(text(res).await, css);

        // Artwork is compressed already, and a short file gains nothing.
        let res = get(&dir, "/poster.png", &takes_both).await;
        assert_eq!(res.status(), StatusCode::OK);
        assert!(!res.headers().contains_key(header::CONTENT_ENCODING));
        assert_eq!(bytes(res).await.len(), 8192);
        let res = get(&dir, "/css/singularr.css", &takes_both).await;
        assert!(!res.headers().contains_key(header::CONTENT_ENCODING));
        assert_eq!(text(res).await, "body{}");

        // An unchanged file is still not sent again.
        let res = get(&dir, "/css/long.css", &takes_both).await;
        let tag = res.headers()[header::ETAG].to_str().unwrap().to_string();
        let res = get(
            &dir,
            "/css/long.css",
            &[("accept-encoding", "br"), ("if-none-match", &tag)],
        )
        .await;
        assert_eq!(res.status(), StatusCode::NOT_MODIFIED);
        assert!(bytes(res).await.is_empty());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn nothing_outside_the_client_is_served() {
        let dir = site("confined");
        std::fs::write(
            dir.parent().unwrap().join("singularr-client-secret.html"),
            "secret",
        )
        .unwrap();
        for uri in [
            "/../singularr-client-secret",
            "/%2e%2e/singularr-client-secret",
            "/css/..%2f..%2fsingularr-client-secret",
            "/.cache/tmdb.json",
            "/tools/build_data.py",
            "/NOTES.md",
            "/nothing",
        ] {
            let res = get(&dir, uri, &[]).await;
            assert_eq!(res.status(), StatusCode::NOT_FOUND, "{uri}");
            assert!(text(res).await.contains("Not here"), "{uri}");
        }
        let _ = std::fs::remove_file(dir.parent().unwrap().join("singularr-client-secret.html"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// An address a browser would read as another site's (two slashes, a backslash, or a
    /// control character it drops) leads nowhere: no answer moves the browser there.
    #[tokio::test]
    async fn no_address_moves_the_browser_to_another_site() {
        let dir = site("elsewhere");
        for uri in [
            "//evil.example/x.html",
            "/%2f%2fevil.example/x.html",
            "/%2F/evil.example/x.html",
            "/%5Cevil.example/x.html",
            "/%5C%5Cevil.example/x.html",
            "/%09/evil.example/x.html",
            "/%0d%0a/evil.example/x.html",
            "//guide",
            "//movies/42",
        ] {
            let res = get(&dir, uri, &[]).await;
            assert_eq!(res.status(), StatusCode::NOT_FOUND, "{uri}");
            assert!(!res.headers().contains_key(header::LOCATION), "{uri}");
        }
        // The client's own addresses still move.
        let res = get(&dir, "/movies.html", &[]).await;
        assert_eq!(res.headers()[header::LOCATION], "/movies");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn an_unchanged_file_is_not_sent_again_and_writes_are_refused() {
        let dir = site("tags");
        let res = get(&dir, "/movies", &[]).await;
        let tag = res.headers()[header::ETAG].to_str().unwrap().to_string();
        let res = get(&dir, "/movies", &[("if-none-match", &tag)]).await;
        assert_eq!(res.status(), StatusCode::NOT_MODIFIED);
        assert!(text(res).await.is_empty());
        let res = router(dir.clone())
            .oneshot(
                Request::builder()
                    .method(Method::POST)
                    .uri("/movies")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(res.status(), StatusCode::METHOD_NOT_ALLOWED);
        let res = get(&dir, "/movies/42", &[]).await;
        assert_eq!(res.status(), StatusCode::FOUND);
        assert_eq!(res.headers()[header::LOCATION], "/movies");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// With the Leptos interface on, the web client's pages keep their policy as it is: no
    /// nonce, no WebAssembly.
    #[tokio::test]
    async fn the_web_clients_pages_keep_their_policy_beside_the_leptos_interface() {
        let dir = site("beside");
        let (leptos, app) = with_leptos(&dir, "beside");
        for uri in ["/", "/movies"] {
            let res = fetch(&app, uri, &[]).await;
            assert_eq!(res.status(), StatusCode::OK, "{uri}");
            assert_eq!(res.headers()[header::CONTENT_SECURITY_POLICY], CSP, "{uri}");
            assert_eq!(res.headers()[header::CACHE_CONTROL], "no-cache", "{uri}");
        }
        let _ = std::fs::remove_dir_all(&leptos);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// The Leptos page's scripts run by a nonce of its own, new for every response, which the
    /// page's scripts carry; its policy is the web client's otherwise.
    #[tokio::test]
    async fn the_leptos_page_runs_its_scripts_by_a_nonce_of_its_own() {
        let dir = site("nonce");
        let (leptos, app) = with_leptos(&dir, "nonce");
        let mut nonces = Vec::new();
        for _ in 0..2 {
            let res = fetch(&app, "/shell", &[]).await;
            assert_eq!(res.status(), StatusCode::OK);
            let policy = res.headers()[header::CONTENT_SECURITY_POLICY]
                .to_str()
                .unwrap()
                .to_string();
            let nonce = policy
                .split("'nonce-")
                .nth(1)
                .and_then(|rest| rest.split('\'').next())
                .unwrap()
                .to_string();
            assert_eq!(nonce.len(), 32, "{policy}");
            assert_eq!(policy, leptos_csp(&nonce));
            assert_eq!(res.headers()[header::CACHE_CONTROL], "no-store");
            assert_eq!(res.headers()[header::X_FRAME_OPTIONS], "DENY");
            let page = text(res).await;
            assert!(page.contains(&format!("nonce=\"{nonce}\"")), "{page}");
            nonces.push(nonce);
        }
        assert_ne!(nonces[0], nonces[1]);
        // The script rule alone changes: every other script stays 'self'.
        let without = leptos_csp("n").replace(" 'nonce-n' 'wasm-unsafe-eval'", "");
        assert_eq!(without, CSP);
        let _ = std::fs::remove_dir_all(&leptos);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// The build's files: WebAssembly under its type and compressed for a browser that takes
    /// that, every file kept a year; a name the build does not hold leads nowhere.
    #[tokio::test]
    async fn the_leptos_builds_files_are_kept_a_year() {
        let dir = site("pkg");
        let (leptos, app) = with_leptos(&dir, "pkg");
        let wasm = "/pkg/singularr.Ab-9_x.wasm";
        let res = fetch(&app, wasm, &[("accept-encoding", "br")]).await;
        assert_eq!(res.status(), StatusCode::OK);
        assert_eq!(res.headers()[header::CONTENT_TYPE], "application/wasm");
        assert_eq!(res.headers()[header::CONTENT_ENCODING], "br");
        let year = "public, max-age=31536000, immutable";
        assert_eq!(res.headers()[header::CACHE_CONTROL], year);
        let res = fetch(&app, "/pkg/singularr.js", &[]).await;
        assert_eq!(res.status(), StatusCode::OK);
        assert_eq!(res.headers()[header::CACHE_CONTROL], year);
        for uri in [
            "/pkg/nothing.js",
            "/pkg/..%2f..%2fsingularr-client-secret",
            "/pkg/.hidden",
            "/pkg/a/b.js",
        ] {
            let res = fetch(&app, uri, &[]).await;
            assert_eq!(res.status(), StatusCode::NOT_FOUND, "{uri}");
        }
        let _ = std::fs::remove_dir_all(&leptos);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Without its flag the Leptos addresses are the web client's, which holds nothing there.
    #[tokio::test]
    async fn without_its_flag_the_leptos_addresses_are_the_web_clients() {
        let dir = site("off");
        for uri in ["/shell", "/pkg/singularr.js"] {
            let res = get(&dir, uri, &[]).await;
            assert_eq!(res.status(), StatusCode::NOT_FOUND, "{uri}");
            assert!(text(res).await.contains("Not here"), "{uri}");
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// hash.txt names the build's three files, each by a hash of URL-safe base64.
    #[test]
    fn hash_txt_names_the_three_files_of_the_build() {
        assert_eq!(
            built_files("js: Ab-9_x\nwasm: Cd\ncss: Ef\n").unwrap(),
            [
                "singularr.Ab-9_x.js",
                "singularr.Cd.wasm",
                "singularr.Ef.css"
            ]
        );
        assert!(built_files("js: Ab\nwasm: Cd\n").is_err());
        assert!(built_files("js: ../x\nwasm: Cd\ncss: Ef\n").is_err());
        assert!(built_files("js:\nwasm: Cd\ncss: Ef\n").is_err());
    }

    #[test]
    fn the_identity_s_files_have_their_types() {
        for (file, kind) in [
            ("css/fonts/DMSans.ttf", "font/ttf"),
            ("css/fonts/DMSans-OFL.txt", "text/plain; charset=utf-8"),
            ("brand/favicon.ico", "image/x-icon"),
            ("brand/horizon-dark.svg", "image/svg+xml"),
            ("brand/icon-512.png", "image/png"),
            ("singularr.webmanifest", "application/manifest+json"),
        ] {
            assert_eq!(content_type(Path::new(file)), Some(kind), "{file}");
            assert_eq!(built_file_type(Path::new(file)), Some(kind), "{file}");
        }
        assert_eq!(content_type(Path::new("web/tools/build_data.py")), None);
        // WebAssembly is the Leptos build's alone.
        assert_eq!(content_type(Path::new("stray.wasm")), None);
        assert_eq!(
            built_file_type(Path::new("pkg/singularr.Ab-9_x.wasm")),
            Some("application/wasm")
        );
    }

    /// A `.wasm` file in the web client's folder is not served, with the Leptos interface off
    /// or on: only the build's files under `/pkg` are WebAssembly.
    #[tokio::test]
    async fn the_web_client_serves_no_webassembly() {
        let dir = site("wasm");
        std::fs::write(dir.join("stray.wasm"), vec![0u8; 64]).unwrap();
        std::fs::create_dir_all(dir.join("pkg")).unwrap();
        std::fs::write(dir.join("pkg/singularr.Ab-9_x.wasm"), vec![0u8; 64]).unwrap();
        for uri in ["/stray.wasm", "/pkg/singularr.Ab-9_x.wasm"] {
            let res = get(&dir, uri, &[]).await;
            assert_eq!(res.status(), StatusCode::NOT_FOUND, "off: {uri}");
        }
        let (leptos, app) = with_leptos(&dir, "wasm");
        let res = fetch(&app, "/stray.wasm", &[]).await;
        assert_eq!(res.status(), StatusCode::NOT_FOUND, "on: /stray.wasm");
        let res = fetch(&app, "/pkg/singularr.Ab-9_x.wasm", &[]).await;
        assert_eq!(res.status(), StatusCode::OK);
        assert_eq!(res.headers()[header::CONTENT_TYPE], "application/wasm");
        let _ = std::fs::remove_dir_all(&leptos);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// The text after the first argument of a call, from the text after its `(`: empty when the
    /// call has one argument.
    fn after_first_argument(call: &str) -> &str {
        let mut depth = 0;
        for (i, c) in call.char_indices() {
            match c {
                '(' | '[' | '{' => depth += 1,
                ')' | ']' | '}' if depth == 0 => return "",
                ')' | ']' | '}' => depth -= 1,
                ',' if depth == 0 => return &call[i + 1..],
                _ => {}
            }
        }
        ""
    }

    /// Every follow of an act ends with what shows it: `MQ.follow` reads nothing without its
    /// `alive`. Every call hands it one.
    #[test]
    fn every_follow_of_an_act_ends_with_its_page() {
        let js = Path::new(env!("CARGO_MANIFEST_DIR")).join("../web/js");
        let core = std::fs::read_to_string(js.join("core.js")).unwrap();
        assert!(
            core.contains("MQ.follow = async (id, alive, { settle = 0, unknown = 0 } = {}) => {")
        );
        assert!(core.contains("if (id == null || typeof alive !== 'function') return null;"));
        let mut folders = vec![js];
        let mut follows = 0;
        while let Some(folder) = folders.pop() {
            for entry in std::fs::read_dir(&folder).unwrap() {
                let path = entry.unwrap().path();
                if path.is_dir() {
                    folders.push(path);
                    continue;
                }
                if path.extension().and_then(|e| e.to_str()) != Some("js") {
                    continue;
                }
                let text = std::fs::read_to_string(&path).unwrap();
                for (at, call) in text.match_indices("MQ.follow(") {
                    follows += 1;
                    let rest = &text[at + call.len()..];
                    let alive = after_first_argument(rest).trim_start();
                    assert!(
                        alive.starts_with("() =>"),
                        "{}: MQ.follow({}",
                        path.display(),
                        rest.chars().take(80).collect::<String>()
                    );
                }
            }
        }
        assert!(follows >= 5, "{follows} follows found");
    }
}
