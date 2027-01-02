//! Native grabs (GitHub #12): a release a Native search found, sent to a download client as an
//! act of the outbox. A fake qBittorrent and a fake SABnzbd answer from the recorded transport;
//! a hook on it acts while a call is on its way. The releases come in as a direct search keeps
//! them (`inbox::Remember`), the collector or a Prowlarr search, and a grab names one the search
//! for its title returned. Nothing here reaches a real service.

use super::{
    AppState, Area, Claims, Grant, Journal, Recorded, StatusCode, TestDb, acts_runtime, call,
    deliver_acts, get_ok, granted, listed, reconcile, routes, state_over,
};
use futures::FutureExt;
use futures::future::BoxFuture;
use serde_json::{Value, json};
use singularr::acquire::grabs::{
    self, Grab, LibraryRef, ReleaseRef, TitleRef, store as grabs_store,
};
use singularr::acquire::inbox::{self, CollectorSettings};
use singularr::core::outbound::{
    Access, Allowlist, Body, Method, OutRequest, OutResponse, Outbound, TIMED_OUT, Transport,
};
use singularr::core::outbox;
use singularr::engines::feeds::Sealer;
use singularr::engines::{ClientDownload, EngineError, Protocol};
use singularr::lifecycle::downloads::GrabClaim;
use singularr::policy::{ActivePolicy, BUILTIN, PolicySource};
use singularr_sdk::indexers::{
    Indexer, IndexerInventory, IndexerOffer, IndexerPage, IndexerQuery, IndexerSource, ReleaseLink,
    SearchBy,
};
use sqlx::PgPool;
use std::net::SocketAddr;
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Duration;
use tokio::sync::Notify;

const QBIT: &str = "http://192.0.2.62:8080";
const SAB: &str = "http://192.0.2.66:8080";
const SAB_KEY: &str = "fixture-sab-key";
/// What an indexer's link carries: it never leaves the sealed store but toward the client.
const PASSKEY: &str = "PASSKEY0SECRET0FIXTURE";
const HASH: &str = "C12FE1C06BBA254A9DC9F519B335AA7C1367A88A";
const OWNER: [(&str, &str); 1] = [("x-auth-request-email", "owner@example.com")];
const ADD: &str = "/api/v2/torrents/add";
const DELETE_TAGS: &str = "/api/v2/torrents/deleteTags";
const PROWLARR: &str = "http://192.0.2.63:9696";
/// The release a fixture's Prowlarr offers for the fixture's first film, and the link it gives.
const PROWLARR_RELEASE: &str = "Fixture.Film.1999.1080p.BluRay.x264-GRP";

fn connection_key() -> String {
    "34".repeat(32)
}

/// What a hook does when its call arrives: the call waits for it, then is answered.
type Hook = Box<dyn FnOnce() -> BoxFuture<'static, ()> + Send>;

fn hook(work: impl std::future::Future<Output = ()> + Send + 'static) -> Hook {
    let work = work.boxed();
    Box::new(move || work)
}

/// The recorded transport with one hook at a time: the first call whose address holds the
/// hook's text runs the hook before it is answered.
struct Hooked {
    recorded: Arc<Recorded>,
    hook: Mutex<Option<(String, Hook)>>,
}

impl Hooked {
    fn on(&self, part: &str, hook: Hook) {
        *self.hook.lock().unwrap() = Some((part.to_string(), hook));
    }
}

#[singularr_sdk::async_trait]
impl Transport for Hooked {
    async fn send(&self, url: reqwest::Url, req: &OutRequest) -> Result<OutResponse, String> {
        let fired = {
            let mut armed = self.hook.lock().unwrap();
            let fires = armed
                .as_ref()
                .is_some_and(|(part, _)| url.as_str().contains(part.as_str()));
            if fires { armed.take() } else { None }
        };
        if let Some((_, hook)) = fired {
            hook().await;
        }
        self.recorded.send(url, req).await
    }

    async fn resolve(&self, host: &str, port: u16) -> Result<Vec<SocketAddr>, String> {
        self.recorded.resolve(host, port).await
    }

    async fn send_pinned(
        &self,
        url: reqwest::Url,
        req: &OutRequest,
        limit: usize,
        addrs: &[SocketAddr],
    ) -> Result<OutResponse, String> {
        self.recorded.send_pinned(url, req, limit, addrs).await
    }

    fn sleeps(&self) -> bool {
        false
    }

    fn waited(&self, wait: Duration) {
        self.recorded.waited(wait);
    }
}

/// The lines this test binary logged that hold the fixtures' passkey, from the first fixture
/// on: every target of Singularr's crates, at every level.
fn logged() -> Arc<Mutex<Vec<String>>> {
    static LINES: OnceLock<Arc<Mutex<Vec<String>>>> = OnceLock::new();
    LINES
        .get_or_init(|| {
            let lines = Arc::new(Mutex::new(Vec::new()));
            let subscriber = tracing_subscriber::fmt()
                .with_writer(Watch(lines.clone()))
                .with_ansi(false)
                .with_env_filter(tracing_subscriber::EnvFilter::new("singularr=trace"))
                .finish();
            if let Err(e) = tracing::subscriber::set_global_default(subscriber) {
                eprintln!("the log capture could not be installed: {e}");
            }
            tracing::callsite::rebuild_interest_cache();
            lines
        })
        .clone()
}

/// A log writer that keeps the lines holding the passkey.
#[derive(Clone)]
struct Watch(Arc<Mutex<Vec<String>>>);

impl std::io::Write for Watch {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        let text = String::from_utf8_lossy(buf);
        if text.contains(PASSKEY) {
            self.0.lock().unwrap().push(text.into_owned());
        }
        Ok(buf.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

impl<'a> tracing_subscriber::fmt::MakeWriter<'a> for Watch {
    type Writer = Watch;

    fn make_writer(&'a self) -> Watch {
        self.clone()
    }
}

/// A direct source of releases, a Torznab or Newznab feed as Singularr keeps them.
struct Feed {
    id: String,
    /// How a search names its offers: `feed-<id>`.
    source: String,
}

async fn feed(pool: &PgPool, name: &str, torrent: bool) -> Feed {
    let id: String = sqlx::query_scalar(
        "INSERT INTO native_indexers (name, protocol, endpoint) VALUES ($1, $2, $3)
         RETURNING id::text",
    )
    .bind(name)
    .bind(if torrent { "torznab" } else { "newznab" })
    .bind(format!(
        "https://{}.example/api",
        name.to_lowercase().replace(' ', "-")
    ))
    .fetch_one(pool)
    .await
    .unwrap();
    Feed {
        source: format!("feed-{id}"),
        id,
    }
}

/// The state, its router, the recorded transport and its hook, a Native movie library and the
/// two feeds of the fixture's releases.
struct Fx {
    t: TestDb,
    st: AppState,
    app: axum::Router,
    recorded: Arc<Recorded>,
    hooked: Arc<Hooked>,
    journal: Journal,
    library: Value,
    torrents: Feed,
    usenet: Feed,
}

/// A fixture whose library files its grabs under the category `movies`.
async fn fixture(name: &str) -> Option<Fx> {
    fixture_with(name, Some("movies"), false).await
}

async fn fixture_in(name: &str, category: Option<&str>) -> Option<Fx> {
    fixture_with(name, category, false).await
}

/// The link a fixture's Prowlarr gives its release: its own download address, with a key.
fn prowlarr_link() -> String {
    format!("{PROWLARR}/1/download?apikey={PASSKEY}&file=Fixture.Film")
}

/// The fixture, with a Prowlarr of one torrent indexer when `prowlarr`: its search offers
/// [`PROWLARR_RELEASE`] for the fixture's first film.
async fn fixture_with(name: &str, category: Option<&str>, prowlarr: bool) -> Option<Fx> {
    let t = TestDb::new(name).await?;
    logged();
    let journal = Journal::new();
    let recorded = Recorded::new();
    recorded.answer_with(
        Method::Post,
        "/api/v2/auth/login",
        200,
        "Ok.",
        &[("set-cookie", "SID=fixture; path=/")],
    );
    recorded.answer(
        Method::Get,
        "/api/v2/torrents/categories",
        200,
        r#"{"movies":{"name":"movies"},"tv":{"name":"tv"}}"#,
    );
    // qBittorrent holds no torrent of a release's hash and none carrying a grab's mark.
    recorded.answer(Method::Get, "/api/v2/torrents/info", 200, "[]");
    recorded.answer(
        Method::Get,
        "mode=get_cats",
        200,
        r#"{"categories":["*","movies","tv"]}"#,
    );
    recorded.answer(Method::Get, "mode=queue", 200, r#"{"queue":{"slots":[]}}"#);
    recorded.answer(
        Method::Get,
        "mode=history",
        200,
        r#"{"history":{"slots":[]}}"#,
    );
    if prowlarr {
        let at = |path: &str| format!("{PROWLARR}{path}");
        let indexers = json!([{"id": 1, "name": "Fixture tracker", "enable": true,
            "appProfileId": 7, "protocol": "torrent", "supportsSearch": true,
            "capabilities": {"movieSearchParams": ["q"], "tvSearchParams": []}}]);
        let profiles =
            json!([{"id": 7, "enableInteractiveSearch": true, "enableAutomaticSearch": false}]);
        let offers = json!([{"indexerId": 1, "guid": "fixture-p1", "title": PROWLARR_RELEASE,
            "size": 4_294_967_296_u64, "tmdbId": 603, "protocol": "torrent",
            "downloadUrl": prowlarr_link()}]);
        recorded.answer(
            Method::Get,
            &at("/api/v1/indexer"),
            200,
            &indexers.to_string(),
        );
        recorded.answer(
            Method::Get,
            &at("/api/v1/appprofile"),
            200,
            &profiles.to_string(),
        );
        recorded.answer(Method::Get, &at("/api/v1/indexerstatus"), 200, "[]");
        recorded.answer(Method::Get, &at("/api/v1/search"), 200, &offers.to_string());
    }
    let hooked = Arc::new(Hooked {
        recorded: recorded.clone(),
        hook: Mutex::new(None),
    });
    let mut allow = Allowlist::with_metadata_providers();
    allow
        .allow_integration("qbittorrent", QBIT, singularr::engines::qbit::calls())
        .unwrap();
    allow
        .allow_integration("sabnzbd", SAB, singularr::engines::sabnzbd::calls())
        .unwrap();
    let mut env = vec![
        ("QBIT_URL", QBIT),
        ("QBIT_PASS", "fixture"),
        ("SABNZBD_URL", SAB),
        ("SABNZBD_API_KEY", SAB_KEY),
    ];
    if prowlarr {
        allow
            .allow_integration("prowlarr", PROWLARR, singularr_connector_prowlarr::calls())
            .unwrap();
        env.extend([
            ("PROWLARR_URL", PROWLARR),
            ("PROWLARR_API_KEY", "fixture-prowlarr-key"),
        ]);
    }
    let out = Outbound::with_transport(allow, hooked.clone());
    let key = connection_key();
    env.push(("SINGULARR_CONNECTION_KEY", key.as_str()));
    let st = state_over(&t.pool, journal.clone(), &env, &out);
    for client in ["qbittorrent", "sabnzbd"] {
        st.engines
            .access
            .set(
                &t.pool,
                &journal,
                "user:owner@example.com",
                client,
                Access::Act,
            )
            .await
            .unwrap();
    }
    for (tmdb, title) in [
        (603_i64, "Fixture Film"),
        (604, "Second Film"),
        (605, "Third Film"),
        (606, "Fourth Film"),
        (607, "Fifth Film"),
    ] {
        sqlx::query(
            "INSERT INTO titles (ext_key, kind, tmdb_id, title, sort_title, year)
             VALUES ($1, 'movie', $2, $3, lower($3), 1999)",
        )
        .bind(format!("movie:{tmdb}"))
        .bind(tmdb)
        .bind(title)
        .execute(&t.pool)
        .await
        .unwrap();
    }
    let app = routes::router(st.clone());
    // The download clients that add releases, each with its categories.
    let options = get_ok(&app, "/api/v1/libraries/options").await;
    let clients = options["downloadClients"].as_array().unwrap().clone();
    assert_eq!(clients.len(), 2, "{options}");
    assert!(clients.iter().all(|c| {
        c["categories"]
            .as_array()
            .unwrap()
            .contains(&json!("movies"))
    }));
    // qBittorrent makes a category it does not have; SABnzbd would file the job elsewhere.
    let makes = |id: &str| clients.iter().find(|c| c["id"] == id).unwrap()["makes"] == true;
    assert!(makes("qbittorrent") && !makes("sabnzbd"), "{clients:?}");
    let profile = options["movie"]["nativeProfiles"][0].clone();
    let body = |category: Option<&str>| {
        let mut body = json!({"kind": "movie", "choices": {"displayName": "Films",
            "mode": "native", "manager": null, "profile": profile, "visible": false},
            "destinations": []});
        if let Some(category) = category {
            body["downloadCategory"] = json!(category);
        }
        body.to_string()
    };
    let keyed = |key: &'static str| {
        [
            ("x-auth-request-email", "owner@example.com"),
            ("idempotency-key", key),
        ]
    };
    // A category a client lists is taken; one it does not list is refused.
    let (status, _, refused) = call(
        &app,
        "POST",
        "/api/v1/libraries",
        &keyed("films-missing"),
        Some(&body(Some("missing"))),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{refused}");
    assert!(
        refused
            .to_string()
            .contains("SABnzbd has no category missing. Add it there first."),
        "{refused}"
    );
    let typed = category.map(|c| format!(" {c} "));
    let (status, _, library) = call(
        &app,
        "POST",
        "/api/v1/libraries",
        &keyed("films"),
        Some(&body(typed.as_deref())),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{library}");
    assert_eq!(
        library["definition"]["downloadCategory"],
        category.map_or(Value::Null, |c| json!(c))
    );
    let torrents = feed(&t.pool, "Fixture torrents", true).await;
    let usenet = feed(&t.pool, "Fixture usenet", false).await;
    Some(Fx {
        t,
        st,
        app,
        recorded,
        hooked,
        journal,
        library,
        torrents,
        usenet,
    })
}

/// An offer of a movie with its link.
fn offer(
    item: &str,
    name: &str,
    url: &str,
    torrent: bool,
    tmdb: i64,
    hash: Option<&str>,
) -> IndexerOffer {
    let offer = IndexerOffer {
        item_key: item.into(),
        published: None,
        attributes: Default::default(),
        name: name.into(),
        size: Some(4_194_304),
        tmdb: Some(tmdb),
        tvdb: None,
        imdb: None,
        flags: None,
        link: ReleaseLink::new(url, torrent, hash),
    };
    assert!(offer.link.is_some(), "{url}");
    offer
}

/// An indexer that answers every search, and every page of its feed, with its offers.
struct Offers {
    offers: Mutex<Vec<IndexerOffer>>,
    /// Its indexers, as Prowlarr lists them.
    indexers: Vec<Indexer>,
}

impl Offers {
    fn of(offers: Vec<IndexerOffer>) -> Offers {
        Offers {
            offers: Mutex::new(offers),
            indexers: Vec::new(),
        }
    }

    fn page(&self) -> IndexerPage {
        IndexerPage {
            offers: self.offers.lock().unwrap().clone(),
            has_more: Some(false),
            ..IndexerPage::default()
        }
    }
}

#[singularr_sdk::async_trait]
impl IndexerSource for Offers {
    fn id(&self) -> &str {
        "fixture-prowlarr"
    }

    async fn recent(&self, _offset: usize, _limit: usize) -> Result<IndexerPage, EngineError> {
        Ok(self.page())
    }

    async fn inventory(&self) -> Result<IndexerInventory, EngineError> {
        Ok(IndexerInventory {
            connector_id: "fixture-prowlarr".into(),
            profiles_available: false,
            status_available: false,
            indexers: self.indexers.clone(),
        })
    }

    async fn search(&self, _query: &IndexerQuery) -> Result<IndexerPage, EngineError> {
        Ok(self.page())
    }
}

fn query(indexer: i64) -> IndexerQuery {
    IndexerQuery {
        season: false,
        indexer,
        text: "Fixture Film 1999".into(),
        title: "Fixture Film".into(),
        year: Some(1999),
        episode: None,
        tmdb: 603,
        tvdb: None,
        imdb: None,
        movie: true,
        by: SearchBy::Words,
        offset: 0,
        limit: 50,
    }
}

/// Offers a direct search of a feed found: their observations and their links kept as such a
/// search keeps them (`inbox::Remember`).
async fn found(fx: &Fx, feed: &Feed, offers: Vec<IndexerOffer>) {
    let remember = inbox::Remember {
        pool: fx.t.pool.clone(),
        id: feed.id.clone(),
        revision: 1,
        name: "Fixture feed".into(),
        sealer: Sealer::of(&fx.st.config),
        inner: Arc::new(Offers::of(offers)),
    };
    let page = remember.search(&query(1)).await.unwrap();
    assert!(!page.offers.is_empty());
}

/// The Native search of a movie in the fixture's library, as its title page asks it.
async fn search(fx: &Fx, tmdb: i64) -> Value {
    search_in(fx, &fx.library, tmdb).await
}

async fn search_in(fx: &Fx, library: &Value, tmdb: i64) -> Value {
    let path = format!(
        "/api/v1/titles/movie-{tmdb}/native-releases?library={}&revision={}",
        library["id"].as_str().unwrap(),
        library["revision"]
    );
    // Native searches run three at a time: one busy now is asked again.
    for _ in 0..100 {
        let (status, _, body) = call(&fx.app, "GET", &path, &OWNER, None).await;
        if status == StatusCode::OK {
            return body;
        }
        assert_eq!(status, StatusCode::CONFLICT, "{body}");
        assert!(body.to_string().contains("Search busy"), "{body}");
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    panic!("the search stayed busy");
}

/// The body of a grab of one release of a feed for the fixture's library.
fn ask(fx: &Fx, feed: &Feed, release: &str) -> String {
    json!({"library": fx.library["id"], "revision": fx.library["revision"],
        "source": feed.source, "indexer": 1, "release": release})
    .to_string()
}

/// The owner's grab of a release of the torrent feed for a movie.
async fn grab_for(fx: &Fx, tmdb: i64, release: &str) -> (StatusCode, String, Value) {
    call(
        &fx.app,
        "POST",
        &format!("/api/v1/titles/movie-{tmdb}/native-grab"),
        &OWNER,
        Some(&ask(fx, &fx.torrents, release)),
    )
    .await
}

fn keyed(key: &str) -> [(&str, &str); 2] {
    [
        ("x-auth-request-email", "owner@example.com"),
        ("idempotency-key", key),
    ]
}

/// The calls of the transport of one method whose address ends with or holds `part`.
fn sent(recorded: &Recorded, method: Method, part: &str) -> usize {
    recorded
        .calls_sent()
        .iter()
        .filter(|c| c.method == method && c.url.contains(part))
        .count()
}

/// The adds qBittorrent was sent.
fn adds(recorded: &Recorded) -> usize {
    sent(recorded, Method::Post, ADD)
}

/// The adds SABnzbd was sent.
fn sab_adds(recorded: &Recorded) -> usize {
    sent(recorded, Method::Get, "mode=addurl")
}

/// The text of one part of the last call to `path` qBittorrent was sent.
fn part_of(recorded: &Recorded, path: &str, name: &str) -> String {
    let calls = recorded.calls_sent();
    let call = calls.iter().rev().find(|c| c.url.ends_with(path)).unwrap();
    let Body::Multipart(parts) = &call.body else {
        panic!("{:?}", call.body);
    };
    String::from_utf8(parts.iter().find(|p| p.name == name).unwrap().bytes.clone()).unwrap()
}

fn part(recorded: &Recorded, name: &str) -> String {
    part_of(recorded, ADD, name)
}

async fn act_of(pool: &PgPool, id: i64) -> outbox::Act {
    outbox::act(pool, id).await.unwrap().unwrap()
}

/// How many rows of what Singularr keeps, shows or journals hold this text (the downloads and
/// the integrations' health among them), and how many log lines.
async fn held(pool: &PgPool, text: &str) -> i64 {
    let rows: i64 = sqlx::query_scalar(
        "SELECT (SELECT count(*) FROM events WHERE body::text LIKE '%' || $1 || '%')
              + (SELECT count(*) FROM acts WHERE row_to_json(acts)::text LIKE '%' || $1 || '%')
              + (SELECT count(*) FROM native_grabs
                 WHERE row_to_json(native_grabs)::text LIKE '%' || $1 || '%')
              + (SELECT count(*) FROM jobs WHERE row_to_json(jobs)::text LIKE '%' || $1 || '%')
              + (SELECT count(*) FROM downloads
                 WHERE row_to_json(downloads)::text LIKE '%' || $1 || '%')
              + (SELECT count(*) FROM integration_health
                 WHERE row_to_json(integration_health)::text LIKE '%' || $1 || '%')
              + (SELECT count(*) FROM engine_state
                 WHERE row_to_json(engine_state)::text LIKE '%' || $1 || '%')
              + (SELECT count(*) FROM release_observations
                 WHERE row_to_json(release_observations)::text LIKE '%' || $1 || '%')
              + (SELECT count(*) FROM release_links
                 WHERE encode(sealed, 'escape') LIKE '%' || $1 || '%'
                    OR name LIKE '%' || $1 || '%')",
    )
    .bind(text)
    .fetch_one(pool)
    .await
    .unwrap();
    let lines = logged()
        .lock()
        .unwrap()
        .iter()
        .filter(|l| l.contains(text))
        .count();
    rows + i64::try_from(lines).unwrap()
}

async fn title_of(pool: &PgPool, tmdb: i64) -> i64 {
    sqlx::query_scalar("SELECT id FROM titles WHERE tmdb_id = $1")
        .bind(tmdb)
        .fetch_one(pool)
        .await
        .unwrap()
}

/// What the downloads pass does with one client's listing: the grabs its downloads are named
/// by are claims, and every manager was heard.
async fn pass(fx: &Fx, client: &str, listing: Vec<ClientDownload>) {
    let ids: Vec<String> = listing.iter().map(|d| d.download_id.clone()).collect();
    let mut claims = Claims {
        complete: true,
        ..Claims::default()
    };
    claims.grabbed = GrabClaim::of(
        grabs_store::claimed(&fx.t.pool, client, &ids)
            .await
            .unwrap(),
    );
    reconcile(&fx.t.pool, &fx.journal, client, listing, &claims)
        .await
        .unwrap();
    let mut conn = fx.t.pool.acquire().await.unwrap();
    grabs_store::listed(&mut conn, client, &ids).await.unwrap();
}

/// The grabs of a client read again, as the downloads pass reads them with its listing.
async fn settle(fx: &Fx, client: &str, listed: &[String]) -> bool {
    let engine = fx.st.engines.download_client(client).unwrap().clone();
    grabs::settle_unnamed(&fx.t.pool, &fx.st.outbox(), &fx.st.engines, &engine, listed)
        .await
        .unwrap()
}

/// The queue row of an id.
async fn queue_row(app: &axum::Router, id: &str) -> Option<Value> {
    let queue = get_ok(app, "/api/v1/activity/queue").await;
    queue["queue"]
        .as_array()
        .unwrap()
        .iter()
        .find(|r| r["id"] == id)
        .cloned()
}

/// A torrent as qBittorrent lists it.
fn torrent(hash: &str, tags: &str) -> Value {
    json!({"hash": hash.to_lowercase(), "state": "downloading", "name": "Fixture.Film",
        "tags": tags})
}

/// A grab of a kept release of a feed for a title of the fixture, made into an act as the route
/// makes it, without the route's search or wait. By `actor`, under the key `key`.
async fn enqueued(fx: &Fx, feed: &Feed, tmdb: i64, release: &str, actor: &str) -> i64 {
    let link = grabs_store::link_of(&fx.t.pool, &feed.source, 1, release)
        .await
        .unwrap()
        .unwrap();
    let mark = grabs::new_mark();
    let g = Grab {
        asked: None,
        library: LibraryRef {
            id: fx.library["id"].as_str().unwrap().to_string(),
            revision: fx.library["revision"].as_i64().unwrap(),
            name: "Films".into(),
        },
        title: TitleRef {
            id: Some(title_of(&fx.t.pool, tmdb).await),
            kind: "movie".into(),
            tmdb_id: tmdb,
            title: "A film".into(),
            year: Some(1999),
        },
        season: None,
        episodes: Vec::new(),
        edition: None,
        cut: None,
        profile: "hd".into(),
        request: None,
        tags: Grab::tags_for(&link.protocol, &mark),
        mark,
        release: ReleaseRef {
            name: link.name,
            indexer: link.indexer_name,
            source: feed.source.clone(),
            indexer_id: 1,
            key: release.into(),
            size: link.size_bytes,
            protocol: link.protocol,
            info_hash: link.info_hash,
        },
        searched_at: chrono::Utc::now(),
        verdict: "accepted".into(),
        client: (if feed.source == fx.torrents.source {
            "qbittorrent"
        } else {
            "sabnzbd"
        })
        .to_string(),
        client_name: "Client".into(),
        category: Some("movies".into()),
        again: false,
    };
    let mut new = g.act(actor);
    new.key = format!("api:{actor}:{tmdb}-{release}");
    let mut tx = fx.journal.begin(&fx.t.pool).await.unwrap();
    let act = fx
        .st
        .outbox()
        .enqueue(&mut tx, new)
        .await
        .unwrap()
        .into_act();
    grabs_store::insert(tx.conn(), act.id, &g).await.unwrap();
    tx.commit().await.unwrap();
    act.id
}

/// A torrent release of a title, kept by a direct search and returned by the title's search.
async fn searchable(fx: &Fx, item: &str, name: &str, url: &str, tmdb: i64) {
    found(
        fx,
        &fx.torrents,
        vec![offer(item, name, url, true, tmdb, None)],
    )
    .await;
    let searched = search(fx, tmdb).await;
    assert!(
        searched["results"]["offers"]
            .as_array()
            .unwrap()
            .iter()
            .any(|o| o["release"] == item && o["protocol"] == "torrent"),
        "{searched}"
    );
}

fn magnet(hash: &str) -> String {
    format!(
        "magnet:?xt=urn:btih:{}&dn=Fixture.Film&tr=https%3A%2F%2Ftracker.example%2Fannounce%3Fpasskey%3D{PASSKEY}",
        hash.to_lowercase()
    )
}

/// A grab is an act, sent once: the same ask twice is one act, by its key, by its bucket and from
/// a second tab. Another release for the title while it is open is refused, naming it. Activity
/// shows it at once under its title as Grabbed. A read that finds the torrent by the grab's mark
/// confirms it, and `release_grabbed` follows. The torrent the client lists is the grab's: under
/// its title, never unassigned. The same grab within the day answers with that act. The
/// indexer's key in the link reaches qBittorrent alone.
#[tokio::test]
async fn a_torrent_grab_is_sent_once_and_confirmed_by_its_mark() {
    let Some(fx) = fixture("native_grab_mark").await else {
        return;
    };
    let pool = &fx.t.pool;
    let lower = HASH.to_lowercase();
    let link = magnet(HASH);
    let name = "Fixture.Film.1999.1080p.WEB-DL-GRP";
    found(
        &fx,
        &fx.torrents,
        vec![
            offer("rel-1", name, &link, true, 603, None),
            offer(
                "rel-2",
                "Fixture.Film.1999.2160p.WEB-DL-GRP",
                &format!("https://tracker.example/dl/2?passkey={PASSKEY}"),
                true,
                603,
                None,
            ),
        ],
    )
    .await;
    let searched = search(&fx, 603).await;
    let offers = searched["results"]["offers"].as_array().unwrap();
    assert_eq!(offers.len(), 2, "{searched}");
    assert!(
        offers.iter().all(|o| o["protocol"] == "torrent"),
        "{searched}"
    );
    fx.recorded.answer(Method::Post, ADD, 200, "Ok.");
    let running = acts_runtime(&fx.st);
    let path = "/api/v1/titles/movie-603/native-grab";
    let body = ask(&fx, &fx.torrents, "rel-1");
    let (status, _, first) = call(&fx.app, "POST", path, &keyed("n-1"), Some(&body)).await;
    assert_eq!(status, StatusCode::OK, "{first}");
    assert_eq!(
        (
            &first["state"],
            &first["client"],
            &first["download"],
            &first["release"],
            &first["earlier"]
        ),
        (
            &json!("sent"),
            &json!("qbittorrent"),
            &Value::Null,
            &json!(name),
            &json!(false)
        )
    );
    let id = first["act"].as_i64().unwrap();
    let grab = grabs_store::one(pool, id).await.unwrap().unwrap();
    assert_eq!(
        (grab.info_hash.as_deref(), grab.download_id.as_deref()),
        (Some(HASH), None)
    );
    // The magnet went to qBittorrent with the library's category, Singularr's tag and the
    // grab's mark, after a read that found no torrent of its hash.
    assert_eq!(part(&fx.recorded, "urls"), link);
    assert_eq!(part(&fx.recorded, "category"), "movies");
    assert_eq!(
        part(&fx.recorded, "tags"),
        format!("singularr,{}", grab.mark)
    );
    assert_eq!(
        sent(&fx.recorded, Method::Get, &format!("hashes={lower}")),
        1
    );
    // The same ask twice is one act.
    let (_, _, same) = call(&fx.app, "POST", path, &keyed("n-1"), Some(&body)).await;
    let (_, _, bucket) = call(&fx.app, "POST", path, &OWNER, Some(&body)).await;
    let (_, _, tab) = call(&fx.app, "POST", path, &keyed("n-2"), Some(&body)).await;
    for answer in [&same, &bucket, &tab] {
        assert_eq!(answer["act"], json!(id), "{answer}");
    }
    assert_eq!(adds(&fx.recorded), 1);
    // Another release for the title while the grab is open, confirmed by the owner (the HD
    // profile refuses it): refused, naming the open one.
    let other = confirmed(&ask(&fx, &fx.torrents, "rel-2"));
    let (status, _, busy) = call(&fx.app, "POST", path, &keyed("n-3"), Some(&other)).await;
    assert_eq!(status, StatusCode::CONFLICT, "{busy}");
    assert_eq!(busy["code"], "singularr.busy");
    assert!(busy.to_string().contains(name), "{busy}");
    assert_eq!(adds(&fx.recorded), 1);
    // Activity shows it at once under its title.
    let row = queue_row(&fx.app, &format!("g-{id}")).await.unwrap();
    assert_eq!(
        (
            &row["stage"],
            &row["title"]["title"],
            &row["release"],
            &row["client"]
        ),
        (
            &json!("grabbed"),
            &json!("Fixture Film"),
            &json!(name),
            &json!("qBittorrent")
        )
    );
    running.stop().await;
    // A read finds the torrent by the grab's mark: confirmed.
    fx.recorded.answer(
        Method::Get,
        &format!("tag={}", grab.mark),
        200,
        &json!([torrent(HASH, &format!("singularr,{}", grab.mark))]).to_string(),
    );
    deliver_acts(&fx.st).await;
    let act = act_of(pool, id).await;
    assert_eq!(act.state, "confirmed", "{act:?}");
    assert_eq!(act.result.as_ref().unwrap()["confirmed"]["download"], HASH);
    let grab = grabs_store::one(pool, id).await.unwrap().unwrap();
    assert_eq!(grab.download_id.as_deref(), Some(HASH));
    let grabbed: Vec<Value> =
        sqlx::query_scalar("SELECT body FROM events WHERE kind = 'release_grabbed'")
            .fetch_all(pool)
            .await
            .unwrap();
    assert_eq!(grabbed.len(), 1);
    assert_eq!(
        (
            &grabbed[0]["client"],
            &grabbed[0]["release"],
            &grabbed[0]["title"]
        ),
        (&json!("qbittorrent"), &json!(name), &json!("Fixture Film"))
    );
    let journal = get_ok(&fx.app, "/api/v1/journal?kind=release.grabbed").await;
    assert!(
        journal.to_string().contains("Sent to qBittorrent"),
        "{journal}"
    );
    // The torrent the client lists is the grab's, whatever its name: under its title and the
    // release's name, never unassigned, its grab first in its timeline.
    pass(
        &fx,
        "qbittorrent",
        vec![listed(HASH, Protocol::Torrent, 0.25)],
    )
    .await;
    let (title_id, orphan, owner, stored): (Option<i64>, bool, Option<String>, String) =
        sqlx::query_as("SELECT title_id, orphan, owner, name FROM downloads WHERE hash = $1")
            .bind(HASH)
            .fetch_one(pool)
            .await
            .unwrap();
    assert_eq!(
        (title_id, orphan, owner, stored.as_str()),
        (Some(title_of(pool, 603).await), false, None, name)
    );
    let row = queue_row(&fx.app, &format!("q-{lower}")).await.unwrap();
    assert_eq!(
        (
            &row["stage"],
            &row["title"]["title"],
            &row["release"],
            &row["timeline"][0]["stage"]
        ),
        (
            &json!("downloading"),
            &json!("Fixture Film"),
            &json!(name),
            &json!("grabbed")
        )
    );
    assert!(row.get("attention").is_none(), "{row}");
    assert!(queue_row(&fx.app, &format!("g-{id}")).await.is_none());
    let state = get_ok(&fx.app, &format!("/api/v1/acts/{id}")).await;
    assert_eq!(
        state["download"],
        json!({"client": "qbittorrent", "status": "downloading"})
    );
    // The same grab within the day answers with that act; nothing is sent.
    let (status, _, earlier) = call(&fx.app, "POST", path, &keyed("n-4"), Some(&body)).await;
    assert_eq!(status, StatusCode::OK, "{earlier}");
    assert_eq!(
        (&earlier["act"], &earlier["earlier"], &earlier["download"]),
        (&json!(id), &json!(true), &json!(HASH))
    );
    assert_eq!(adds(&fx.recorded), 1);
    // The indexer's key reached qBittorrent in the add and nothing Singularr keeps, journals,
    // logs or answers.
    assert_eq!(held(pool, PASSKEY).await, 0);
    for answer in [&first, &same, &bucket, &tab, &busy, &earlier] {
        assert!(!answer.to_string().contains(PASSKEY), "{answer}");
    }
    let queue = get_ok(&fx.app, "/api/v1/activity/queue").await;
    assert!(!queue.to_string().contains(PASSKEY));
    fx.t.drop_db().await;
}

/// The hash of a magnet is the magnet's own: an indexer that names another is overruled. The
/// grab's identity and record take the magnet's.
#[tokio::test]
async fn the_magnet_names_its_hash_whatever_the_indexer_says() {
    let Some(fx) = fixture("native_grab_btih").await else {
        return;
    };
    let pool = &fx.t.pool;
    let misstated = "AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA1";
    found(
        &fx,
        &fx.torrents,
        vec![offer(
            "rel-m",
            "Fixture.Film.1999.1080p.WEB-DL-GRP",
            &magnet(HASH),
            true,
            603,
            Some(misstated),
        )],
    )
    .await;
    search(&fx, 603).await;
    let link = grabs_store::link_of(pool, &fx.torrents.source, 1, "rel-m")
        .await
        .unwrap()
        .unwrap();
    assert_eq!(link.info_hash.as_deref(), Some(HASH));
    fx.recorded.answer(Method::Post, ADD, 200, "Ok.");
    let running = acts_runtime(&fx.st);
    let (status, _, sent_now) = call(
        &fx.app,
        "POST",
        "/api/v1/titles/movie-603/native-grab",
        &OWNER,
        Some(&ask(&fx, &fx.torrents, "rel-m")),
    )
    .await;
    running.stop().await;
    assert_eq!(status, StatusCode::OK, "{sent_now}");
    let grab = grabs_store::one(pool, sent_now["act"].as_i64().unwrap())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(grab.info_hash.as_deref(), Some(HASH));
    assert_eq!(
        sent(
            &fx.recorded,
            Method::Get,
            &format!("hashes={}", misstated.to_lowercase())
        ),
        0
    );
    fx.t.drop_db().await;
}

/// Every torrent of a grab carries the grab's mark, its hash known or not: the mark alone names
/// it in the client.
#[tokio::test]
async fn every_torrent_of_a_grab_carries_its_mark() {
    let Some(fx) = fixture("native_grab_tags").await else {
        return;
    };
    let pool = &fx.t.pool;
    searchable(
        &fx,
        "rel-h",
        "Fixture.Film.1999.1080p.WEB-DL-GRP",
        &magnet(HASH),
        603,
    )
    .await;
    fx.recorded.answer(Method::Post, ADD, 200, "Ok.");
    let running = acts_runtime(&fx.st);
    let (status, _, answer) = call(
        &fx.app,
        "POST",
        "/api/v1/titles/movie-603/native-grab",
        &OWNER,
        Some(&ask(&fx, &fx.torrents, "rel-h")),
    )
    .await;
    running.stop().await;
    assert_eq!(status, StatusCode::OK, "{answer}");
    let grab = grabs_store::one(pool, answer["act"].as_i64().unwrap())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(grab.info_hash.as_deref(), Some(HASH));
    assert_eq!(
        part(&fx.recorded, "tags"),
        format!("singularr,{}", grab.mark)
    );
    fx.t.drop_db().await;
}

/// A grab names no download until a read named it: not at the ask, not at the client's answer.
/// A torrent of the release's hash the downloads pass lists meanwhile is not the grab's.
#[tokio::test]
async fn a_grab_names_no_download_before_a_read_names_it() {
    let Some(fx) = fixture("native_grab_unnamed").await else {
        return;
    };
    let pool = &fx.t.pool;
    searchable(
        &fx,
        "rel-u",
        "Fixture.Film.1999.1080p.WEB-DL-GRP",
        &magnet(HASH),
        603,
    )
    .await;
    fx.recorded.answer(Method::Post, ADD, 200, "Ok.");
    let running = acts_runtime(&fx.st);
    let (status, _, answer) = call(
        &fx.app,
        "POST",
        "/api/v1/titles/movie-603/native-grab",
        &OWNER,
        Some(&ask(&fx, &fx.torrents, "rel-u")),
    )
    .await;
    running.stop().await;
    assert_eq!(status, StatusCode::OK, "{answer}");
    let id = answer["act"].as_i64().unwrap();
    let grab = grabs_store::one(pool, id).await.unwrap().unwrap();
    assert_eq!(grab.download_id, None);
    pass(
        &fx,
        "qbittorrent",
        vec![listed(HASH, Protocol::Torrent, 0.25)],
    )
    .await;
    let title_id: Option<i64> =
        sqlx::query_scalar("SELECT title_id FROM downloads WHERE hash = $1")
            .bind(HASH)
            .fetch_one(pool)
            .await
            .unwrap();
    assert_eq!(title_id, None);
    fx.t.drop_db().await;
}

/// A torrent of the release's hash that carries no mark of the grab confirms nothing, even
/// where qBittorrent answers a read by mark with it (a qBittorrent that ignores the filter).
/// The grab stays unconfirmed, its download unnamed.
#[tokio::test]
async fn a_torrent_without_the_grab_s_mark_confirms_nothing() {
    let Some(fx) = fixture("native_grab_nomark").await else {
        return;
    };
    let pool = &fx.t.pool;
    searchable(
        &fx,
        "rel-n",
        "Fixture.Film.1999.1080p.WEB-DL-GRP",
        &format!("https://tracker.example/dl/9?passkey={PASSKEY}"),
        603,
    )
    .await;
    fx.recorded.answer(Method::Post, ADD, 200, "Ok.");
    // Every read of torrents, by mark or not, lists a torrent no grab marked.
    fx.recorded.answer(
        Method::Get,
        "/api/v2/torrents/info",
        200,
        &json!([torrent(HASH, "radarr")]).to_string(),
    );
    let running = acts_runtime(&fx.st);
    let (status, _, answer) = call(
        &fx.app,
        "POST",
        "/api/v1/titles/movie-603/native-grab",
        &OWNER,
        Some(&ask(&fx, &fx.torrents, "rel-n")),
    )
    .await;
    running.stop().await;
    assert_eq!(status, StatusCode::OK, "{answer}");
    let id = answer["act"].as_i64().unwrap();
    deliver_acts(&fx.st).await;
    let act = act_of(pool, id).await;
    assert_eq!(act.state, "unknown", "{act:?}");
    // The downloads pass reads it again: still nothing carries its mark. It holds its client.
    assert!(settle(&fx, "qbittorrent", &[HASH.to_string()]).await);
    assert_eq!(act_of(pool, id).await.state, "unknown");
    let grab = grabs_store::one(pool, id).await.unwrap().unwrap();
    assert_eq!(grab.download_id, None);
    fx.t.drop_db().await;
}

/// A release whose torrent the client held before the send is not sent: the grab says it is in
/// the client already and stays unconfirmed, its key held, for the owner. It never claims the
/// torrent: the downloads pass keeps it out of the grab's title.
#[tokio::test]
async fn a_torrent_the_client_held_before_the_send_is_never_claimed() {
    let Some(fx) = fixture("native_grab_held").await else {
        return;
    };
    let pool = &fx.t.pool;
    let name = "Fixture.Film.1999.1080p.WEB-DL-GRP";
    searchable(&fx, "rel-x", name, &magnet(HASH), 603).await;
    // A manager's torrent of the same hash, there before the grab.
    fx.recorded.answer(
        Method::Get,
        &format!("hashes={}", HASH.to_lowercase()),
        200,
        &json!([torrent(HASH, "radarr")]).to_string(),
    );
    fx.recorded.answer(Method::Post, ADD, 200, "Ok.");
    let running = acts_runtime(&fx.st);
    let (status, _, answer) = call(
        &fx.app,
        "POST",
        "/api/v1/titles/movie-603/native-grab",
        &OWNER,
        Some(&ask(&fx, &fx.torrents, "rel-x")),
    )
    .await;
    running.stop().await;
    assert_eq!(status, StatusCode::CONFLICT, "{answer}");
    assert_eq!(
        (&answer["code"], &answer["detail"]),
        (
            &json!("singularr.unconfirmed"),
            &json!("Already in qBittorrent.")
        )
    );
    assert_eq!(adds(&fx.recorded), 0);
    let id = answer["act"].as_i64().unwrap();
    deliver_acts(&fx.st).await;
    let act = act_of(pool, id).await;
    assert_eq!(
        (
            act.state.as_str(),
            act.error.as_deref(),
            act.open_key.is_some()
        ),
        ("unknown", Some(grabs::ALREADY), true)
    );
    // The downloads pass lists the torrent: it is not the grab's.
    assert!(!settle(&fx, "qbittorrent", &[HASH.to_string()]).await);
    pass(
        &fx,
        "qbittorrent",
        vec![listed(HASH, Protocol::Torrent, 1.0)],
    )
    .await;
    let title_id: Option<i64> =
        sqlx::query_scalar("SELECT title_id FROM downloads WHERE hash = $1")
            .bind(HASH)
            .fetch_one(pool)
            .await
            .unwrap();
    assert_eq!(title_id, None);
    assert_eq!(
        grabs_store::one(pool, id)
            .await
            .unwrap()
            .unwrap()
            .download_id,
        None
    );
    // Activity says so under the grab's title.
    let row = queue_row(&fx.app, &format!("g-{id}")).await.unwrap();
    assert_eq!(
        (&row["attention"]["reason"], &row["attention"]["message"]),
        (&json!("Unconfirmed"), &json!(grabs::ALREADY))
    );
    assert_eq!(adds(&fx.recorded), 0);
    fx.t.drop_db().await;
}

/// A grab asked again on purpose meets the torrent the first one added, still in the client:
/// nothing is sent a second time, and the second grab claims nothing. The first keeps its
/// download.
#[tokio::test]
async fn a_grab_asked_again_meets_the_torrent_the_first_one_added() {
    let Some(fx) = fixture("native_grab_again").await else {
        return;
    };
    let pool = &fx.t.pool;
    let lower = HASH.to_lowercase();
    searchable(
        &fx,
        "rel-a",
        "Fixture.Film.1999.1080p.WEB-DL-GRP",
        &magnet(HASH),
        603,
    )
    .await;
    fx.recorded.answer(Method::Post, ADD, 200, "Ok.");
    // Before the first add, the client holds no torrent of the hash; after it, the one the add
    // made, with the first grab's mark.
    fx.recorded
        .answer_once(Method::Get, &format!("hashes={lower}"), 200, "[]", &[]);
    let path = "/api/v1/titles/movie-603/native-grab";
    let body = ask(&fx, &fx.torrents, "rel-a");
    let running = acts_runtime(&fx.st);
    let (status, _, first) = call(&fx.app, "POST", path, &keyed("a-1"), Some(&body)).await;
    running.stop().await;
    assert_eq!(status, StatusCode::OK, "{first}");
    let id = first["act"].as_i64().unwrap();
    let mark = grabs_store::one(pool, id).await.unwrap().unwrap().mark;
    let held = json!([torrent(HASH, &format!("singularr,{mark}"))]).to_string();
    fx.recorded
        .answer(Method::Get, &format!("hashes={lower}"), 200, &held);
    fx.recorded
        .answer(Method::Get, &format!("tag={mark}"), 200, &held);
    deliver_acts(&fx.st).await;
    assert_eq!(act_of(pool, id).await.state, "confirmed");
    assert_eq!(adds(&fx.recorded), 1);
    let mut again: Value = serde_json::from_str(&body).unwrap();
    again["again"] = json!(true);
    let running = acts_runtime(&fx.st);
    let (status, _, second) = call(
        &fx.app,
        "POST",
        path,
        &keyed("a-2"),
        Some(&again.to_string()),
    )
    .await;
    running.stop().await;
    assert_eq!(adds(&fx.recorded), 1, "{second}");
    assert_eq!(status, StatusCode::CONFLICT, "{second}");
    let second_id = second["act"].as_i64().unwrap();
    assert_ne!(second_id, id);
    let act = act_of(pool, second_id).await;
    assert_eq!(
        (act.state.as_str(), act.error.as_deref()),
        ("unknown", Some(grabs::ALREADY))
    );
    assert_eq!(
        grabs_store::one(pool, second_id)
            .await
            .unwrap()
            .unwrap()
            .download_id,
        None
    );
    assert_eq!(
        grabs_store::one(pool, id)
            .await
            .unwrap()
            .unwrap()
            .download_id,
        Some(HASH.to_string())
    );
    fx.t.drop_db().await;
}

/// Once a read named a torrent, the downloads pass deletes the grab's mark in the client, once,
/// under the same action. A deletion that fails changes nothing of the act.
#[tokio::test]
async fn a_confirmed_grab_takes_its_mark_off_its_torrent() {
    let Some(fx) = fixture("native_grab_unmark").await else {
        return;
    };
    let pool = &fx.t.pool;
    searchable(
        &fx,
        "rel-d",
        "Fixture.Film.1999.1080p.WEB-DL-GRP",
        &format!("https://tracker.example/dl/4?passkey={PASSKEY}"),
        603,
    )
    .await;
    fx.recorded.answer(Method::Post, ADD, 200, "Ok.");
    let running = acts_runtime(&fx.st);
    let (status, _, answer) = call(
        &fx.app,
        "POST",
        "/api/v1/titles/movie-603/native-grab",
        &OWNER,
        Some(&ask(&fx, &fx.torrents, "rel-d")),
    )
    .await;
    running.stop().await;
    assert_eq!(status, StatusCode::OK, "{answer}");
    let id = answer["act"].as_i64().unwrap();
    let mark = grabs_store::one(pool, id).await.unwrap().unwrap().mark;
    fx.recorded.answer(
        Method::Get,
        &format!("tag={mark}"),
        200,
        &json!([torrent(HASH, &format!("singularr,{mark}"))]).to_string(),
    );
    deliver_acts(&fx.st).await;
    assert_eq!(act_of(pool, id).await.state, "confirmed");
    // The deletion fails: the act stays confirmed, and the next pass tries once more.
    fx.recorded
        .answer_once(Method::Post, DELETE_TAGS, 500, "", &[]);
    assert!(!settle(&fx, "qbittorrent", &[HASH.to_string()]).await);
    assert_eq!(sent(&fx.recorded, Method::Post, DELETE_TAGS), 1);
    assert_eq!(part_of(&fx.recorded, DELETE_TAGS, "tags"), mark);
    assert_eq!(act_of(pool, id).await.state, "confirmed");
    fx.recorded.answer(Method::Post, DELETE_TAGS, 200, "");
    assert!(!settle(&fx, "qbittorrent", &[HASH.to_string()]).await);
    assert_eq!(sent(&fx.recorded, Method::Post, DELETE_TAGS), 2);
    let unmarked: Option<chrono::DateTime<chrono::Utc>> =
        sqlx::query_scalar("SELECT unmarked_at FROM native_grabs WHERE act_id = $1")
            .bind(id)
            .fetch_one(pool)
            .await
            .unwrap();
    assert!(unmarked.is_some());
    // Once off, the mark is not deleted again.
    assert!(!settle(&fx, "qbittorrent", &[HASH.to_string()]).await);
    assert_eq!(sent(&fx.recorded, Method::Post, DELETE_TAGS), 2);
    assert_eq!(act_of(pool, id).await.state, "confirmed");
    fx.t.drop_db().await;
}

/// A grab without a clear answer is unconfirmed. Reads that never see it leave it so, its key
/// held: nothing is sent again, by a repeat of the ask or by the sweep. The downloads pass reads
/// it once more and finds it by its mark: confirmed then.
#[tokio::test]
async fn a_grab_without_a_clear_answer_stays_unconfirmed_until_a_read_names_it() {
    let Some(fx) = fixture("native_grab_unclear").await else {
        return;
    };
    let pool = &fx.t.pool;
    searchable(
        &fx,
        "rel-3",
        "Second.Film.1999.1080p.BluRay-GRP",
        &format!("https://tracker.example/dl/3?passkey={PASSKEY}"),
        604,
    )
    .await;
    fx.recorded.fail_once(Method::Post, ADD, TIMED_OUT);
    let path = "/api/v1/titles/movie-604/native-grab";
    let body = ask(&fx, &fx.torrents, "rel-3");
    let running = acts_runtime(&fx.st);
    let (status, _, lost) = call(&fx.app, "POST", path, &OWNER, Some(&body)).await;
    running.stop().await;
    assert_eq!(status, StatusCode::GATEWAY_TIMEOUT, "{lost}");
    assert_eq!(lost["code"], "singularr.unconfirmed");
    let id = lost["act"].as_i64().unwrap();
    let grab = grabs_store::one(pool, id).await.unwrap().unwrap();
    assert!(grab.download_id.is_none() && grab.info_hash.is_none());
    assert_eq!(
        part(&fx.recorded, "tags"),
        format!("singularr,{}", grab.mark)
    );
    // Every read, at once: nothing names it. It stays unconfirmed, its key held.
    deliver_acts(&fx.st).await;
    let act = act_of(pool, id).await;
    assert_eq!(
        (act.state.as_str(), act.open_key.is_some()),
        ("unknown", true)
    );
    // The sweep leaves it as it is. The same ask again is that act.
    fx.st
        .outbox()
        .sweep(std::time::Duration::ZERO, 100)
        .await
        .unwrap();
    assert_eq!(act_of(pool, id).await.state, "unknown");
    let running = acts_runtime(&fx.st);
    let (status, _, repeat) = call(&fx.app, "POST", path, &OWNER, Some(&body)).await;
    running.stop().await;
    assert_eq!(status, StatusCode::GATEWAY_TIMEOUT, "{repeat}");
    assert_eq!(repeat["act"], json!(id));
    assert_eq!(adds(&fx.recorded), 1);
    // Activity says so under its title.
    let row = queue_row(&fx.app, &format!("g-{id}")).await.unwrap();
    assert_eq!(
        (
            &row["stage"],
            &row["attention"]["reason"],
            &row["title"]["title"]
        ),
        (
            &json!("grabbed"),
            &json!("Unconfirmed"),
            &json!("Second Film")
        )
    );
    // While a grab of the client has no name, no download of it is called unassigned.
    assert!(settle(&fx, "qbittorrent", &[]).await);
    // The downloads pass reads it again: the client lists the torrent under its mark.
    let hash = "BBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBB2";
    fx.recorded.answer(
        Method::Get,
        &format!("tag={}", grab.mark),
        200,
        &json!([torrent(hash, &format!("singularr,{}", grab.mark))]).to_string(),
    );
    assert!(!settle(&fx, "qbittorrent", &[]).await);
    assert_eq!(act_of(pool, id).await.state, "confirmed");
    let grab = grabs_store::one(pool, id).await.unwrap().unwrap();
    assert_eq!(grab.download_id.as_deref(), Some(hash));
    assert_eq!(adds(&fx.recorded), 1);
    assert_eq!(held(pool, PASSKEY).await, 0);
    assert!(!lost.to_string().contains(PASSKEY));
    fx.t.drop_db().await;
}

/// A usenet grab: SABnzbd answers with the job's id, which the record does not take for a read.
/// SABnzbd then restarts and its reads get no answer: the grab is unconfirmed, its key held,
/// never sent again. Back, it lists the job: the downloads pass confirms the grab by its listing,
/// and the job is the grab's, under its title.
#[tokio::test]
async fn a_usenet_grab_is_named_by_its_job_id_through_a_client_restart() {
    let Some(fx) = fixture("native_grab_usenet").await else {
        return;
    };
    let pool = &fx.t.pool;
    let link = format!("https://indexer.example/getnzb/5.nzb&i=9&r={PASSKEY}");
    found(
        &fx,
        &fx.usenet,
        vec![offer(
            "rel-5",
            "Third.Film.1999.1080p.WEB-DL-GRP",
            &link,
            false,
            605,
            None,
        )],
    )
    .await;
    let searched = search(&fx, 605).await;
    assert_eq!(
        searched["results"]["offers"][0]["protocol"], "usenet",
        "{searched}"
    );
    fx.recorded.answer(
        Method::Get,
        "mode=addurl",
        200,
        r#"{"status": true, "nzo_ids": ["SABnzbd_nzo_r1"]}"#,
    );
    fx.recorded
        .fail(Method::Get, "mode=queue", "connection refused");
    let running = acts_runtime(&fx.st);
    let (status, _, sent_now) = call(
        &fx.app,
        "POST",
        "/api/v1/titles/movie-605/native-grab",
        &OWNER,
        Some(&ask(&fx, &fx.usenet, "rel-5")),
    )
    .await;
    running.stop().await;
    assert_eq!(status, StatusCode::OK, "{sent_now}");
    assert_eq!(
        (
            &sent_now["state"],
            &sent_now["client"],
            &sent_now["download"]
        ),
        (&json!("sent"), &json!("sabnzbd"), &json!("SABNZBD_NZO_R1"))
    );
    let id = sent_now["act"].as_i64().unwrap();
    assert_eq!(
        grabs_store::one(pool, id)
            .await
            .unwrap()
            .unwrap()
            .download_id,
        None
    );
    // The link went to SABnzbd in the add, named by the release, under the library's category.
    let urls = fx.recorded.urls_seen();
    let add: Vec<&String> = urls.iter().filter(|u| u.contains("mode=addurl")).collect();
    assert_eq!(add.len(), 1);
    assert!(
        add[0].contains("cat=movies")
            && add[0].contains("nzbname=Third.Film.1999.1080p.WEB-DL-GRP")
    );
    // Every read, at once: SABnzbd does not answer. Unconfirmed, its key held.
    deliver_acts(&fx.st).await;
    let act = act_of(pool, id).await;
    assert_eq!(
        (
            act.state.as_str(),
            act.error_class.as_deref(),
            act.open_key.is_some()
        ),
        ("unknown", Some(outbox::UNSEEN), true)
    );
    assert_eq!(sab_adds(&fx.recorded), 1);
    // Back, SABnzbd lists the job: the downloads pass confirms the grab by its listing.
    assert!(!settle(&fx, "sabnzbd", &["SABNZBD_NZO_R1".to_string()]).await);
    assert_eq!(act_of(pool, id).await.state, "confirmed");
    assert_eq!(
        grabs_store::one(pool, id)
            .await
            .unwrap()
            .unwrap()
            .download_id,
        Some("SABNZBD_NZO_R1".to_string())
    );
    pass(
        &fx,
        "sabnzbd",
        vec![listed("SABNZBD_NZO_R1", Protocol::Usenet, 0.4)],
    )
    .await;
    let (title_id, orphan): (Option<i64>, bool) =
        sqlx::query_as("SELECT title_id, orphan FROM downloads WHERE hash = 'SABNZBD_NZO_R1'")
            .fetch_one(pool)
            .await
            .unwrap();
    assert_eq!((title_id, orphan), (Some(title_of(pool, 605).await), false));
    assert_eq!(sab_adds(&fx.recorded), 1);
    assert_eq!(held(pool, PASSKEY).await, 0);
    assert!(!sent_now.to_string().contains(PASSKEY));
    fx.t.drop_db().await;
}

/// A usenet grab whose add got no clear answer is looked for by its name and category: a job
/// of the same release SABnzbd held from before the send is not its own. A job added since is.
#[tokio::test]
async fn an_unclear_usenet_grab_takes_no_job_added_before_its_send() {
    let Some(fx) = fixture("native_grab_older").await else {
        return;
    };
    let pool = &fx.t.pool;
    let name = "Third.Film.1999.1080p.WEB-DL-GRP";
    found(
        &fx,
        &fx.usenet,
        vec![offer(
            "rel-o",
            name,
            &format!("https://indexer.example/fetch/7/{PASSKEY}"),
            false,
            605,
            None,
        )],
    )
    .await;
    search(&fx, 605).await;
    let now = chrono::Utc::now().timestamp();
    let job = |id: &str, added: i64| {
        json!({"nzo_id": id, "status": "Completed", "name": name, "category": "movies",
            "time_added": added, "completed": added + 60, "bytes": 1024})
    };
    // An older job of the same release in the same category, finished an hour ago.
    fx.recorded.answer(
        Method::Get,
        "mode=history",
        200,
        &json!({"history": {"slots": [job("SABnzbd_nzo_old", now - 3600)]}}).to_string(),
    );
    fx.recorded.fail_once(Method::Get, "mode=addurl", TIMED_OUT);
    let running = acts_runtime(&fx.st);
    let (status, _, lost) = call(
        &fx.app,
        "POST",
        "/api/v1/titles/movie-605/native-grab",
        &OWNER,
        Some(&ask(&fx, &fx.usenet, "rel-o")),
    )
    .await;
    running.stop().await;
    assert_eq!(status, StatusCode::GATEWAY_TIMEOUT, "{lost}");
    let id = lost["act"].as_i64().unwrap();
    deliver_acts(&fx.st).await;
    let act = act_of(pool, id).await;
    assert_eq!(act.state, "unknown", "{act:?}");
    assert!(settle(&fx, "sabnzbd", &["SABNZBD_NZO_OLD".to_string()]).await);
    assert_eq!(act_of(pool, id).await.state, "unknown");
    // A job of the release added since the send is the grab's.
    fx.recorded.answer(
        Method::Get,
        "mode=history",
        200,
        &json!({"history": {"slots": [job("SABnzbd_nzo_old", now - 3600),
            job("SABnzbd_nzo_new", now + 5)]}})
        .to_string(),
    );
    assert!(!settle(&fx, "sabnzbd", &[]).await);
    assert_eq!(act_of(pool, id).await.state, "confirmed");
    assert_eq!(
        grabs_store::one(pool, id)
            .await
            .unwrap()
            .unwrap()
            .download_id,
        Some("SABNZBD_NZO_NEW".to_string())
    );
    fx.t.drop_db().await;
}

/// SABnzbd names a job whose NZB it could not fetch after its link, an indexer's key in it. The
/// download a grab names is stored and shown under the grab's release name: the key reaches
/// no row, event, answer or log line.
#[tokio::test]
async fn a_usenet_job_a_grab_names_goes_by_the_release_name() {
    let Some(fx) = fixture("native_grab_fetch").await else {
        return;
    };
    let pool = &fx.t.pool;
    let name = "Fourth.Film.1999.1080p.WEB-DL-GRP";
    let link = format!("https://indexer.example/getnzb/abc123.nzb&i=42&r={PASSKEY}");
    found(
        &fx,
        &fx.usenet,
        vec![offer("rel-f", name, &link, false, 606, None)],
    )
    .await;
    search(&fx, 606).await;
    fx.recorded.answer(
        Method::Get,
        "mode=addurl",
        200,
        r#"{"status": true, "nzo_ids": ["SABnzbd_nzo_f1"]}"#,
    );
    let ended = chrono::Utc::now().timestamp() - 60;
    fx.recorded.answer(
        Method::Get,
        "mode=history",
        200,
        &json!({"history": {"slots": [{"nzo_id": "SABnzbd_nzo_f1", "status": "Failed",
            "name": link, "category": "movies", "time_added": ended - 5,
            "completed": ended, "bytes": 0, "downloaded": 0}]}})
        .to_string(),
    );
    let running = acts_runtime(&fx.st);
    let (status, _, answer) = call(
        &fx.app,
        "POST",
        "/api/v1/titles/movie-606/native-grab",
        &OWNER,
        Some(&ask(&fx, &fx.usenet, "rel-f")),
    )
    .await;
    running.stop().await;
    assert_eq!(status, StatusCode::OK, "{answer}");
    let id = answer["act"].as_i64().unwrap();
    deliver_acts(&fx.st).await;
    assert_eq!(act_of(pool, id).await.state, "confirmed");
    // The downloads pass, with what SABnzbd lists.
    let client = fx.st.engines.download_client("sabnzbd").unwrap().clone();
    let listing = client.listing().await.unwrap();
    pass(&fx, "sabnzbd", listing.downloads).await;
    let stored: String =
        sqlx::query_scalar("SELECT name FROM downloads WHERE hash = 'SABNZBD_NZO_F1'")
            .fetch_one(pool)
            .await
            .unwrap();
    assert_eq!(stored, name);
    let row = queue_row(&fx.app, "q-sabnzbd_nzo_f1").await.unwrap();
    assert_eq!(row["release"], name);
    assert_eq!(held(pool, PASSKEY).await, 0);
    let queue = get_ok(&fx.app, "/api/v1/activity/queue").await;
    assert!(!queue.to_string().contains(PASSKEY));
    fx.t.drop_db().await;
}

/// A key's grab goes out only while the key may still ask it. Taken back while the grab waits
/// for its client (the session's read), the add is not sent: the act fails, not granted.
#[tokio::test]
async fn a_key_taken_back_while_its_grab_waits_sends_nothing() {
    let Some(fx) = fixture("native_grab_key_wait").await else {
        return;
    };
    let pool = &fx.t.pool;
    searchable(
        &fx,
        "rel-k",
        "Fixture.Film.1999.1080p.WEB-DL-GRP",
        &format!("https://tracker.example/dl/5?passkey={PASSKEY}"),
        603,
    )
    .await;
    fx.recorded.answer(Method::Post, ADD, 200, "Ok.");
    let grant = Grant::only(Area::Acquire, &[("qbittorrent", &["grab"])]);
    let (key, key_id) = granted(&fx.st, "Grabber", vec![grant]).await;
    let revoke = pool.clone();
    fx.hooked.on(
        "/api/v2/torrents/categories",
        hook(async move {
            sqlx::query("UPDATE api_keys SET revoked_at = now() WHERE id = $1")
                .bind(key_id)
                .execute(&revoke)
                .await
                .unwrap();
        }),
    );
    let running = acts_runtime(&fx.st);
    let (status, _, answer) = call(
        &fx.app,
        "POST",
        "/api/v1/titles/movie-603/native-grab",
        &[("authorization", key.as_str())],
        Some(&ask(&fx, &fx.torrents, "rel-k")),
    )
    .await;
    running.stop().await;
    assert_eq!(adds(&fx.recorded), 0, "{answer}");
    assert_eq!(status, StatusCode::FORBIDDEN, "{answer}");
    let act = act_of(pool, answer["act"].as_i64().unwrap()).await;
    assert_eq!(
        (act.state.as_str(), act.error_class.as_deref()),
        ("failed", Some(outbox::GRANT))
    );
    fx.t.drop_db().await;
}

/// A key's grab asked, then the key taken back before the send: nothing is sent.
#[tokio::test]
async fn a_key_taken_back_before_its_grab_is_sent_sends_nothing() {
    let Some(fx) = fixture("native_grab_key_before").await else {
        return;
    };
    let pool = &fx.t.pool;
    searchable(
        &fx,
        "rel-b",
        "Fixture.Film.1999.1080p.WEB-DL-GRP",
        &format!("https://tracker.example/dl/6?passkey={PASSKEY}"),
        603,
    )
    .await;
    fx.recorded.answer(Method::Post, ADD, 200, "Ok.");
    let grant = Grant::only(Area::Acquire, &[("qbittorrent", &["grab"])]);
    let (_, key_id) = granted(&fx.st, "Grabber", vec![grant]).await;
    let actor = format!("key:{key_id}:Grabber");
    let id = enqueued(&fx, &fx.torrents, 603, "rel-b", &actor).await;
    sqlx::query("UPDATE api_keys SET revoked_at = now() WHERE id = $1")
        .bind(key_id)
        .execute(pool)
        .await
        .unwrap();
    deliver_acts(&fx.st).await;
    let act = act_of(pool, id).await;
    assert_eq!(
        (act.state.as_str(), act.error_class.as_deref()),
        ("failed", Some(outbox::GRANT))
    );
    assert_eq!(adds(&fx.recorded), 0);
    fx.t.drop_db().await;
}

/// While the add is on its way, its client's access is locked: an owner's change to it waits
/// for the add's answer. Once the answer is in, the lock is let go.
#[tokio::test]
async fn the_access_is_locked_while_the_add_is_on_its_way() {
    let Some(fx) = fixture("native_grab_lock").await else {
        return;
    };
    let pool = &fx.t.pool;
    searchable(
        &fx,
        "rel-l",
        "Fixture.Film.1999.1080p.WEB-DL-GRP",
        &format!("https://tracker.example/dl/7?passkey={PASSKEY}"),
        603,
    )
    .await;
    fx.recorded.answer(Method::Post, ADD, 200, "Ok.");
    let id = enqueued(&fx, &fx.torrents, 603, "rel-l", "user:owner@example.com").await;
    // Whether an owner's change could take the access's lock while the add was on its way.
    let free_during = Arc::new(Mutex::new(None));
    let (seen, probe) = (free_during.clone(), pool.clone());
    fx.hooked.on(
        ADD,
        hook(async move {
            let free = lock_is_free(&probe).await;
            *seen.lock().unwrap() = Some(free);
        }),
    );
    deliver_acts(&fx.st).await;
    assert_eq!(*free_during.lock().unwrap(), Some(false));
    assert_eq!(adds(&fx.recorded), 1);
    assert_ne!(act_of(pool, id).await.state, "failed");
    assert!(lock_is_free(pool).await);
    fx.t.drop_db().await;
}

/// Whether an owner's change could take qBittorrent's access lock now: taken and let go at once,
/// on one connection, given back before the answer.
async fn lock_is_free(pool: &PgPool) -> bool {
    let mut conn = pool.acquire().await.unwrap();
    let free: bool = sqlx::query_scalar(
        "SELECT pg_try_advisory_lock(hashtextextended('singularr:access:qbittorrent', 0))",
    )
    .fetch_one(&mut *conn)
    .await
    .unwrap();
    if free {
        sqlx::query(
            "SELECT pg_advisory_unlock(hashtextextended('singularr:access:qbittorrent', 0))",
        )
        .execute(&mut *conn)
        .await
        .unwrap();
    }
    free
}

/// Write access taken back in another process (the saved grant alone changed) while the grab
/// waits for its client: the access is read again once the waits are over, and nothing is sent.
#[tokio::test]
async fn access_taken_back_elsewhere_while_a_grab_waits_sends_nothing() {
    let Some(fx) = fixture("native_grab_access_wait").await else {
        return;
    };
    let pool = &fx.t.pool;
    searchable(
        &fx,
        "rel-w",
        "Fixture.Film.1999.1080p.WEB-DL-GRP",
        &format!("https://tracker.example/dl/8?passkey={PASSKEY}"),
        603,
    )
    .await;
    fx.recorded.answer(Method::Post, ADD, 200, "Ok.");
    let id = enqueued(&fx, &fx.torrents, 603, "rel-w", "user:owner@example.com").await;
    let elsewhere = pool.clone();
    fx.hooked.on(
        "/api/v2/torrents/categories",
        hook(async move {
            sqlx::query(
                "UPDATE integration_access SET access = 'read' WHERE integration = 'qbittorrent'",
            )
            .execute(&elsewhere)
            .await
            .unwrap();
        }),
    );
    deliver_acts(&fx.st).await;
    assert_eq!(adds(&fx.recorded), 0);
    let act = act_of(pool, id).await;
    assert_eq!(
        (act.state.as_str(), act.error_class.as_deref()),
        ("failed", Some(outbox::ACCESS))
    );
    fx.t.drop_db().await;
}

/// An access change waits for an add on its way without holding the journal: every other writer
/// goes on meanwhile. The change follows the add's answer.
#[tokio::test]
async fn an_access_change_waits_for_an_add_without_holding_the_journal() {
    let Some(fx) = fixture("native_grab_journal").await else {
        return;
    };
    let pool = &fx.t.pool;
    searchable(
        &fx,
        "rel-j",
        "Fixture.Film.1999.1080p.WEB-DL-GRP",
        &format!("https://tracker.example/dl/10?passkey={PASSKEY}"),
        603,
    )
    .await;
    fx.recorded.answer(Method::Post, ADD, 200, "Ok.");
    enqueued(&fx, &fx.torrents, 603, "rel-j", "user:owner@example.com").await;
    let arrived = Arc::new(Notify::new());
    let release = Arc::new(Notify::new());
    let (on_its_way, answer) = (arrived.clone(), release.clone());
    fx.hooked.on(
        ADD,
        hook(async move {
            on_its_way.notify_one();
            answer.notified().await;
        }),
    );
    let st = fx.st.clone();
    let sending = tokio::spawn(async move { deliver_acts(&st).await });
    arrived.notified().await;
    let (st, journal) = (fx.st.clone(), fx.journal.clone());
    let changing = tokio::spawn(async move {
        st.engines
            .access
            .set(
                &st.pool,
                &journal,
                "user:owner@example.com",
                "qbittorrent",
                Access::Read,
            )
            .await
            .unwrap();
    });
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert!(!changing.is_finished(), "the change waits for the add");
    let wrote = tokio::time::timeout(Duration::from_secs(5), async {
        let tx = fx.journal.begin(pool).await.unwrap();
        tx.commit().await.unwrap();
    })
    .await;
    assert!(
        wrote.is_ok(),
        "the journal was held while the change waited"
    );
    release.notify_one();
    sending.await.unwrap();
    changing.await.unwrap();
    assert_eq!(adds(&fx.recorded), 1);
    assert!(!fx.st.engines.access.allows("qbittorrent", "grab"));
    fx.t.drop_db().await;
}

/// A grab that waited more than an hour for its send (no worker ran) is not sent: it fails as
/// never sent.
#[tokio::test]
async fn a_grab_not_sent_within_an_hour_is_never_sent() {
    let Some(fx) = fixture("native_grab_late").await else {
        return;
    };
    let pool = &fx.t.pool;
    searchable(
        &fx,
        "rel-z",
        "Fixture.Film.1999.1080p.WEB-DL-GRP",
        &format!("https://tracker.example/dl/11?passkey={PASSKEY}"),
        603,
    )
    .await;
    fx.recorded.answer(Method::Post, ADD, 200, "Ok.");
    let id = enqueued(&fx, &fx.torrents, 603, "rel-z", "user:owner@example.com").await;
    sqlx::query("UPDATE acts SET created_at = now() - interval '2 hours' WHERE id = $1")
        .bind(id)
        .execute(pool)
        .await
        .unwrap();
    deliver_acts(&fx.st).await;
    assert_eq!(adds(&fx.recorded), 0);
    let act = act_of(pool, id).await;
    assert_eq!(
        (act.state.as_str(), act.error_class.as_deref()),
        ("failed", Some(outbox::STRANDED))
    );
    fx.t.drop_db().await;
}

/// A grab without a name holds the judgment of its client's downloads for an hour from its send,
/// no longer, and is read again for that hour alone. So is a grab the owner marked done.
#[tokio::test]
async fn an_unnamed_grab_holds_its_client_for_an_hour_only() {
    let Some(fx) = fixture("native_grab_hour").await else {
        return;
    };
    let pool = &fx.t.pool;
    found(
        &fx,
        &fx.torrents,
        vec![
            offer(
                "rel-1",
                "Fixture.Film.1999.1080p.WEB-DL-GRP",
                &format!("https://tracker.example/dl/21?passkey={PASSKEY}"),
                true,
                603,
                None,
            ),
            offer(
                "rel-2",
                "Second.Film.1999.1080p.WEB-DL-GRP",
                &format!("https://tracker.example/dl/22?passkey={PASSKEY}"),
                true,
                604,
                None,
            ),
        ],
    )
    .await;
    fx.recorded.fail(Method::Post, ADD, TIMED_OUT);
    let first = enqueued(&fx, &fx.torrents, 603, "rel-1", "user:owner@example.com").await;
    deliver_acts(&fx.st).await;
    assert_eq!(act_of(pool, first).await.state, "unknown");
    let reads = || sent(&fx.recorded, Method::Get, "/api/v2/torrents/info");
    let before = reads();
    assert!(settle(&fx, "qbittorrent", &[]).await);
    assert_eq!(reads(), before + 1);
    let age = |id: i64| {
        sqlx::query(
            "UPDATE acts SET sent_at = now() - interval '2 hours',
                             created_at = now() - interval '2 hours' WHERE id = $1",
        )
        .bind(id)
        .execute(pool)
    };
    age(first).await.unwrap();
    assert!(!settle(&fx, "qbittorrent", &[]).await);
    assert_eq!(reads(), before + 1);
    // Marked done by the owner and named by no read: read again for the hour, then no more.
    let second = enqueued(&fx, &fx.torrents, 604, "rel-2", "user:owner@example.com").await;
    deliver_acts(&fx.st).await;
    fx.st
        .outbox()
        .done_by_hand(second, "user:owner@example.com")
        .await
        .unwrap()
        .unwrap();
    let before = reads();
    assert!(!settle(&fx, "qbittorrent", &[]).await);
    assert_eq!(reads(), before + 1);
    age(second).await.unwrap();
    assert!(!settle(&fx, "qbittorrent", &[]).await);
    assert_eq!(reads(), before + 1);
    fx.t.drop_db().await;
}

/// The grabs of a client the downloads pass reads again are read in one read of the client.
#[tokio::test]
async fn one_read_serves_every_unnamed_grab_of_a_pass() {
    let Some(fx) = fixture("native_grab_one_read").await else {
        return;
    };
    let pool = &fx.t.pool;
    let offers = (0..3)
        .map(|n| {
            offer(
                &format!("rel-{n}"),
                &format!("Film.{n}.1999.1080p.WEB-DL-GRP"),
                &format!("https://tracker.example/dl/3{n}?passkey={PASSKEY}"),
                true,
                603 + n,
                None,
            )
        })
        .collect();
    found(&fx, &fx.torrents, offers).await;
    fx.recorded.fail(Method::Post, ADD, TIMED_OUT);
    let mut ids = Vec::new();
    for n in 0..3 {
        let release = format!("rel-{n}");
        ids.push(
            enqueued(
                &fx,
                &fx.torrents,
                603 + n,
                &release,
                "user:owner@example.com",
            )
            .await,
        );
    }
    deliver_acts(&fx.st).await;
    for id in &ids {
        assert_eq!(act_of(pool, *id).await.state, "unknown");
    }
    let reads = || sent(&fx.recorded, Method::Get, "/api/v2/torrents/info");
    let before = reads();
    assert!(settle(&fx, "qbittorrent", &[]).await);
    assert_eq!(reads(), before + 1);
    fx.t.drop_db().await;
}

/// A grab names a release the search for its title, library and revision returned, and the
/// record keeps when. A kept release no such search returned is refused: search again.
#[tokio::test]
async fn a_grab_names_a_release_the_search_for_its_title_returned() {
    let Some(fx) = fixture("native_grab_tie").await else {
        return;
    };
    let pool = &fx.t.pool;
    found(
        &fx,
        &fx.torrents,
        vec![offer(
            "rel-t",
            "Fixture.Film.1999.1080p.WEB-DL-GRP",
            &format!("https://tracker.example/dl/40?passkey={PASSKEY}"),
            true,
            603,
            None,
        )],
    )
    .await;
    fx.recorded.answer(Method::Post, ADD, 200, "Ok.");
    // Kept, but no search of the title returned it.
    let (status, _, refused) = grab_for(&fx, 603, "rel-t").await;
    assert_eq!(status, StatusCode::NOT_FOUND, "{refused}");
    // Another title's search does not return it: no grab of it for that title either.
    let other = search(&fx, 604).await;
    assert!(
        other["results"]["offers"].as_array().unwrap().is_empty(),
        "{other}"
    );
    let (status, _, refused) = grab_for(&fx, 604, "rel-t").await;
    assert_eq!(status, StatusCode::NOT_FOUND, "{refused}");
    let made: i64 = sqlx::query_scalar("SELECT count(*) FROM acts WHERE kind = 'client'")
        .fetch_one(pool)
        .await
        .unwrap();
    assert_eq!((made, adds(&fx.recorded)), (0, 0));
    // The title's own search returns it: then it is grabbed, and the record keeps the search.
    search(&fx, 603).await;
    let running = acts_runtime(&fx.st);
    let (status, _, grabbed) = grab_for(&fx, 603, "rel-t").await;
    running.stop().await;
    assert_eq!(status, StatusCode::OK, "{grabbed}");
    let searched: (chrono::DateTime<chrono::Utc>, chrono::DateTime<chrono::Utc>) = sqlx::query_as(
        "SELECT g.searched_at, s.searched_at FROM native_grabs g
             JOIN native_search_offers s ON s.library_id = g.library_id
              AND s.library_revision = g.library_revision AND s.tmdb_id = g.tmdb_id
              AND s.source = g.source AND s.indexer = g.indexer_id
              AND s.item_key = g.release_key
             WHERE g.act_id = $1",
    )
    .bind(grabbed["act"].as_i64().unwrap())
    .fetch_one(pool)
    .await
    .unwrap();
    assert_eq!(searched.0, searched.1);
    fx.t.drop_db().await;
}

/// Releases kept by a direct search, named by their names alone: for the fixture's first film
/// one of another year (`rel-y`, refused) and one without a year (`rel-u`, unconfirmed), and one
/// named by its ID too (`rel-a`, accepted); for the second film one of another year (`rel-z`,
/// refused).
async fn verdict_releases(fx: &Fx) {
    let by_name = |item: &str, name: &str, n: u32, tmdb: i64| {
        let mut o = offer(
            item,
            name,
            &format!("https://tracker.example/dl/{n}?passkey={PASSKEY}"),
            true,
            tmdb,
            None,
        );
        o.tmdb = None;
        o
    };
    found(
        fx,
        &fx.torrents,
        vec![
            by_name("rel-y", "Fixture.Film.2010.1080p.WEB-DL-GRP", 41, 603),
            by_name("rel-u", "Fixture.Film.1080p.WEB-DL-GRP", 44, 603),
            offer(
                "rel-a",
                "Fixture.Film.1999.1080p.WEB-DL-GRP",
                &format!("https://tracker.example/dl/42?passkey={PASSKEY}"),
                true,
                603,
                None,
            ),
            by_name("rel-z", "Second.Film.2010.1080p.WEB-DL-GRP", 43, 604),
        ],
    )
    .await;
}

/// Each offer of a search's answer with its verdict as the interface words it: accepted;
/// unconfirmed, scored with only its identity in doubt; refused.
fn verdicts(answer: &Value) -> Vec<(String, &'static str)> {
    let mut found: Vec<(String, &'static str)> = answer["results"]["offers"]
        .as_array()
        .unwrap()
        .iter()
        .map(|o| {
            let identity_only = o["reasons"]
                .as_array()
                .is_some_and(|r| !r.is_empty() && r.iter().all(|r| r["kind"] == "identity"));
            let verdict = if o["accepted"] == true {
                "accepted"
            } else if !o["score"].is_null() && identity_only {
                "unconfirmed"
            } else {
                "refused"
            };
            (o["release"].as_str().unwrap().to_string(), verdict)
        })
        .collect();
    found.sort();
    found
}

/// The grabs asked: the acts of the download clients.
async fn grabs_made(pool: &PgPool) -> i64 {
    sqlx::query_scalar("SELECT count(*) FROM acts WHERE kind = 'client'")
        .fetch_one(pool)
        .await
        .unwrap()
}

/// The body of a grab with the owner's confirmation of a release its search did not accept.
fn confirmed(body: &str) -> String {
    let mut body: Value = serde_json::from_str(body).unwrap();
    body["confirmed"] = json!(true);
    body.to_string()
}

/// A key grabs only a release its search accepted: one the search left unconfirmed or refused
/// is refused to it, with a confirmation or without, before anything is written or sent. The
/// record keeps the verdict.
#[tokio::test]
async fn a_key_grabs_only_a_release_its_search_accepted() {
    let Some(fx) = fixture("native_grab_key_verdicts").await else {
        return;
    };
    let pool = &fx.t.pool;
    verdict_releases(&fx).await;
    let first = search(&fx, 603).await;
    assert_eq!(
        verdicts(&first),
        vec![
            ("rel-a".to_string(), "accepted"),
            ("rel-u".to_string(), "unconfirmed"),
            ("rel-y".to_string(), "refused"),
        ],
        "{first}"
    );
    fx.recorded.answer(Method::Post, ADD, 200, "Ok.");
    let grant = Grant::only(Area::Acquire, &[("qbittorrent", &["grab"])]);
    let (key, _) = granted(&fx.st, "Grabber", vec![grant]).await;
    let path = "/api/v1/titles/movie-603/native-grab";
    let by_key = [("authorization", key.as_str())];
    let running = acts_runtime(&fx.st);
    for body in [
        ask(&fx, &fx.torrents, "rel-y"),
        ask(&fx, &fx.torrents, "rel-u"),
        confirmed(&ask(&fx, &fx.torrents, "rel-u")),
    ] {
        let (status, _, refused) = call(&fx.app, "POST", path, &by_key, Some(&body)).await;
        assert_eq!(status, StatusCode::FORBIDDEN, "{body}: {refused}");
        assert_eq!(
            (refused["code"].as_str(), refused["title"].as_str()),
            (Some("singularr.forbidden"), Some("Not accepted")),
            "{refused}"
        );
    }
    assert_eq!((grabs_made(pool).await, adds(&fx.recorded)), (0, 0));
    let body = ask(&fx, &fx.torrents, "rel-a");
    let (status, _, accepted) = call(&fx.app, "POST", path, &by_key, Some(&body)).await;
    running.stop().await;
    assert_eq!(status, StatusCode::OK, "{accepted}");
    assert_eq!((grabs_made(pool).await, adds(&fx.recorded)), (1, 1));
    let kept: Vec<(String, String)> =
        sqlx::query_as("SELECT release_key, verdict FROM native_grabs")
            .fetch_all(pool)
            .await
            .unwrap();
    assert_eq!(kept, vec![("rel-a".to_string(), "accepted".to_string())]);
    fx.t.drop_db().await;
}

/// The owner grabs a release its search did not accept, unconfirmed or refused, only by
/// confirming it: without the confirmation nothing is written or sent. The record keeps the
/// verdict.
#[tokio::test]
async fn the_owner_grabs_a_release_not_accepted_only_by_confirming_it() {
    let Some(fx) = fixture("native_grab_owner_verdicts").await else {
        return;
    };
    let pool = &fx.t.pool;
    verdict_releases(&fx).await;
    let second = search(&fx, 604).await;
    assert_eq!(
        verdicts(&second),
        vec![("rel-z".to_string(), "refused")],
        "{second}"
    );
    search(&fx, 603).await;
    fx.recorded.answer(Method::Post, ADD, 200, "Ok.");
    let refused = ask(&fx, &fx.torrents, "rel-z");
    let unconfirmed = ask(&fx, &fx.torrents, "rel-u");
    for (title, body) in [(604, &refused), (603, &unconfirmed)] {
        let path = format!("/api/v1/titles/movie-{title}/native-grab");
        let (status, _, answer) = call(&fx.app, "POST", &path, &OWNER, Some(body)).await;
        assert_eq!(status, StatusCode::CONFLICT, "{body}: {answer}");
        assert_eq!(answer["title"], "Confirmation needed", "{answer}");
    }
    assert_eq!((grabs_made(pool).await, adds(&fx.recorded)), (0, 0));
    let running = acts_runtime(&fx.st);
    let (status, _, chosen) = call(
        &fx.app,
        "POST",
        "/api/v1/titles/movie-604/native-grab",
        &OWNER,
        Some(&confirmed(&refused)),
    )
    .await;
    running.stop().await;
    assert_eq!(status, StatusCode::OK, "{chosen}");
    assert_eq!((grabs_made(pool).await, adds(&fx.recorded)), (1, 1));
    let kept: Vec<(String, String)> =
        sqlx::query_as("SELECT release_key, verdict FROM native_grabs")
            .fetch_all(pool)
            .await
            .unwrap();
    assert_eq!(kept, vec![("rel-z".to_string(), "refused".to_string())]);
    fx.t.drop_db().await;
}

/// A search's verdict holds for a grab only while the search does: within 15 minutes, by the
/// same policy, against the same files held. An older verdict, one judged by another policy and
/// one judged before a file of the title arrived are each refused, "Search again", before
/// anything is written. Searched again, the release goes.
#[tokio::test]
async fn a_verdict_holds_for_a_grab_only_while_its_search_does() {
    let Some(fx) = fixture("native_grab_fresh").await else {
        return;
    };
    let pool = &fx.t.pool;
    // A Native library that reads its files from a Plex section, holding nothing of the title.
    sqlx::raw_sql(
        "INSERT INTO engine_state(engine,kind) VALUES ('plex-a','plex');
         INSERT INTO libraries(id,name,kind,integration,section_key,machine_id)
           VALUES ('s1','Cinema','movie','plex-a','1','m1');",
    )
    .execute(pool)
    .await
    .unwrap();
    let definition = json!({"kind": "movie", "choices": {"displayName": "Linked films",
        "mode": "native", "manager": null, "profile": "movies-hd", "visible": true},
        "destinations": [], "downloadCategory": "movies",
        "plexSource": {"source": "plex-a", "machine": "m1", "section": "1", "kind": "movie"}});
    sqlx::query(
        "INSERT INTO defined_libraries(id,creation_key,definition) VALUES('linked','linked',$1)",
    )
    .bind(definition)
    .execute(pool)
    .await
    .unwrap();
    let linked = json!({"id": "linked", "revision": 1});
    found(
        &fx,
        &fx.torrents,
        vec![offer(
            "rel-f",
            "Fixture.Film.1999.1080p.WEB-DL-GRP",
            &format!("https://tracker.example/dl/45?passkey={PASSKEY}"),
            true,
            603,
            None,
        )],
    )
    .await;
    fx.recorded.answer(Method::Post, ADD, 200, "Ok.");
    let body = json!({"library": "linked", "revision": 1, "source": fx.torrents.source,
        "indexer": 1, "release": "rel-f", "confirmed": true})
    .to_string();
    let path = "/api/v1/titles/movie-603/native-grab";
    let refused = |answer: &Value| answer["title"] == "Search again";
    // A verdict older than 15 minutes.
    search_in(&fx, &linked, 603).await;
    sqlx::query("UPDATE native_search_offers SET searched_at = now() - interval '16 minutes'")
        .execute(pool)
        .await
        .unwrap();
    let (status, _, old) = call(&fx.app, "POST", path, &OWNER, Some(&body)).await;
    assert_eq!(status, StatusCode::CONFLICT, "{old}");
    assert!(refused(&old), "{old}");
    // A verdict judged by a policy no longer in force.
    search_in(&fx, &linked, 603).await;
    let changed = format!(
        "{BUILTIN}\n[[protections]]\nid = \"keep\"\nlabel = \"a title tagged keep is left as it is\"\nwhy = \"Kept as it was imported.\"\ntags = [\"keep\"]\n"
    );
    fx.st
        .policy
        .replace(ActivePolicy::from_text(&changed, PolicySource::Builtin).unwrap());
    let (status, _, policy) = call(&fx.app, "POST", path, &OWNER, Some(&body)).await;
    assert_eq!(status, StatusCode::CONFLICT, "{policy}");
    assert!(refused(&policy), "{policy}");
    // A verdict judged before a file of the title arrived in the library.
    search_in(&fx, &linked, 603).await;
    sqlx::raw_sql(
        "INSERT INTO title_server(server,rating_key,library_id,title_id)
           SELECT 'plex-a','603','s1',id FROM titles WHERE tmdb_id=603;
         INSERT INTO copies(title_id,library_id,engine,engine_title_id,engine_file_id,
                            relative_path,release_name,name_source,size_bytes,parsed,held)
           SELECT id,'s1','plex-a',1,1,'Fixture Film (1999)/Fixture.Film.1999.720p.HDTV.x264-OLD.mkv',
                  'Fixture.Film.1999.720p.HDTV.x264-OLD','scene',1073741824,'{}','{}'
           FROM titles WHERE tmdb_id=603;",
    )
    .execute(pool)
    .await
    .unwrap();
    let (status, _, file) = call(&fx.app, "POST", path, &OWNER, Some(&body)).await;
    assert_eq!(status, StatusCode::CONFLICT, "{file}");
    assert!(refused(&file), "{file}");
    assert_eq!((grabs_made(pool).await, adds(&fx.recorded)), (0, 0));
    // Searched again: the verdict is fresh, and the grab goes.
    let searched = search_in(&fx, &linked, 603).await;
    assert_eq!(
        searched["current"]["files"].as_array().unwrap().len(),
        1,
        "{searched}"
    );
    let running = acts_runtime(&fx.st);
    let (status, _, grabbed) = call(&fx.app, "POST", path, &OWNER, Some(&body)).await;
    running.stop().await;
    assert_eq!(status, StatusCode::OK, "{grabbed}");
    assert_eq!((grabs_made(pool).await, adds(&fx.recorded)), (1, 1));
    fx.t.drop_db().await;
}

/// A Prowlarr search through the route keeps its releases' links, sealed, under the Prowlarr
/// integration and the indexer: the offer can be grabbed, and its link goes to qBittorrent.
/// Without the route's wrapper no link is kept: the offer has no protocol and no grab.
#[tokio::test]
async fn a_prowlarr_search_of_the_route_keeps_the_links_its_grabs_send() {
    let Some(fx) = fixture_with("native_grab_prowlarr_route", Some("movies"), true).await else {
        return;
    };
    let pool = &fx.t.pool;
    let path = format!(
        "/api/v1/titles/movie-603/native-releases?library={}&revision={}&source=prowlarr",
        fx.library["id"].as_str().unwrap(),
        fx.library["revision"]
    );
    let (status, _, answer) = call(&fx.app, "GET", &path, &OWNER, None).await;
    assert_eq!(status, StatusCode::OK, "{answer}");
    let offer = answer["results"]["offers"]
        .as_array()
        .unwrap()
        .iter()
        .find(|o| o["name"] == PROWLARR_RELEASE)
        .cloned()
        .unwrap_or_else(|| panic!("{answer}"));
    assert_eq!(offer["protocol"], "torrent", "{answer}");
    let kept: Vec<(String, i64, String)> =
        sqlx::query_as("SELECT source, indexer, indexer_name FROM release_links")
            .fetch_all(pool)
            .await
            .unwrap();
    assert_eq!(
        kept,
        vec![(
            offer["connector"].as_str().unwrap().to_string(),
            1,
            "Fixture tracker".to_string()
        )]
    );
    fx.recorded.answer(Method::Post, ADD, 200, "Ok.");
    let body = json!({"library": fx.library["id"], "revision": fx.library["revision"],
        "source": offer["connector"], "indexer": offer["indexer"], "release": offer["release"]})
    .to_string();
    let running = acts_runtime(&fx.st);
    let (status, _, grabbed) = call(
        &fx.app,
        "POST",
        "/api/v1/titles/movie-603/native-grab",
        &OWNER,
        Some(&body),
    )
    .await;
    running.stop().await;
    assert_eq!(status, StatusCode::OK, "{grabbed}");
    // Singularr had no way to the link here: qBittorrent is given it as it is.
    assert_eq!(part(&fx.recorded, "urls"), prowlarr_link());
    assert_eq!(held(pool, PASSKEY).await, 0);
    fx.t.drop_db().await;
}

/// Singularr fetches the torrent behind a Prowlarr link itself and hands it over: qBittorrent,
/// behind its VPN, needs no way to Prowlarr. The download is known by the hash the file holds.
/// A link that gives no torrent ends the grab with the indexer's answer, and the client is
/// asked nothing.
#[tokio::test]
async fn the_client_is_given_the_file_behind_the_link() {
    let Some(fx) = fixture_with("native_grab_file", Some("movies"), true).await else {
        return;
    };
    let pool = &fx.t.pool;
    let path = format!(
        "/api/v1/titles/movie-603/native-releases?library={}&revision={}&source=prowlarr",
        fx.library["id"].as_str().unwrap(),
        fx.library["revision"]
    );
    let (_, _, answer) = call(&fx.app, "GET", &path, &OWNER, None).await;
    let offer = answer["results"]["offers"][0].clone();
    let body = json!({"library": fx.library["id"], "revision": fx.library["revision"],
        "source": offer["connector"], "indexer": offer["indexer"], "release": offer["release"]})
    .to_string();
    let grab = "/api/v1/titles/movie-603/native-grab";
    let running = acts_runtime(&fx.st);
    fx.recorded.answer(Method::Post, ADD, 200, "Ok.");

    // A web page where the torrent should be.
    let file = "/1/download";
    fx.recorded
        .answer(Method::Get, file, 200, "<html>Sign in</html>");
    let (status, _, refused) = call(&fx.app, "POST", grab, &keyed("f-1"), Some(&body)).await;
    assert!(status.is_client_error(), "{refused}");
    assert_eq!(refused["title"], "No download file", "{refused}");
    assert_eq!(refused["detail"], "The indexer sent no torrent file.");
    assert_eq!(adds(&fx.recorded), 0);

    // The torrent itself.
    let torrent = "d8:announce20:http://tracker.test/4:infod6:lengthi12e4:name9:Movie.mkv12:piece lengthi16384e6:pieces20:aaaaaaaaaaaaaaaaaaaaee";
    fx.recorded.answer(Method::Get, file, 200, torrent);
    let (status, _, grabbed) = call(&fx.app, "POST", grab, &keyed("f-2"), Some(&body)).await;
    running.stop().await;
    assert_eq!(status, StatusCode::OK, "{grabbed}");
    assert_eq!(part(&fx.recorded, "torrents"), torrent);
    assert_eq!(part(&fx.recorded, "category"), "movies");
    let act = act_of(pool, grabbed["act"].as_i64().unwrap()).await;
    let result = act.result.unwrap();
    assert_eq!(result["handed"], "file", "{result}");
    let hash = result["info_hash"].as_str().unwrap().to_lowercase();
    assert_eq!(hash.len(), 40);
    // It was looked for by that hash before it was added.
    let held_already = format!("hashes={hash}");
    assert_eq!(sent(&fx.recorded, Method::Get, &held_already), 1);
    assert_eq!(held(pool, PASSKEY).await, 0);
    fx.t.drop_db().await;
}

/// A usenet release goes to SABnzbd only for a library with a download category: in SABnzbd the
/// category is the only mark of Singularr's jobs. Without one the search says why, and the grab
/// is refused before anything is written or sent.
#[tokio::test]
async fn a_usenet_grab_needs_a_download_category() {
    let Some(fx) = fixture_in("native_grab_category", None).await else {
        return;
    };
    let pool = &fx.t.pool;
    found(
        &fx,
        &fx.usenet,
        vec![offer(
            "rel-c",
            "Fixture.Film.1999.1080p.WEB-DL-GRP",
            &format!("https://indexer.example/getnzb/8.nzb&i=1&r={PASSKEY}"),
            false,
            603,
            None,
        )],
    )
    .await;
    let searched = search(&fx, 603).await;
    assert_eq!(
        searched["grab"]["usenet"]["unavailable"],
        grabs::NEEDS_CATEGORY,
        "{searched}"
    );
    fx.recorded.answer(
        Method::Get,
        "mode=addurl",
        200,
        r#"{"status": true, "nzo_ids": ["SABnzbd_nzo_c1"]}"#,
    );
    let running = acts_runtime(&fx.st);
    let (status, _, refused) = call(
        &fx.app,
        "POST",
        "/api/v1/titles/movie-603/native-grab",
        &OWNER,
        Some(&ask(&fx, &fx.usenet, "rel-c")),
    )
    .await;
    running.stop().await;
    assert_eq!(status, StatusCode::CONFLICT, "{refused}");
    assert_eq!(refused["title"], grabs::NEEDS_CATEGORY);
    let made: i64 = sqlx::query_scalar("SELECT count(*) FROM acts WHERE kind = 'client'")
        .fetch_one(pool)
        .await
        .unwrap();
    assert_eq!((made, sab_adds(&fx.recorded)), (0, 0));
    fx.t.drop_db().await;
}

/// The collector keeps the links of a feed's page sealed. A page that offers them again as they
/// were leaves their rows alone: no new seal, no new row. A link that changed is sealed anew.
#[tokio::test]
async fn a_collector_page_keeps_new_links_and_leaves_the_same_ones_alone() {
    let Some(fx) = fixture("native_grab_collect").await else {
        return;
    };
    let pool = &fx.t.pool;
    let settings = CollectorSettings {
        mode: "recent".into(),
        account: String::new(),
        daily_limit: 100,
        hourly_limit: None,
        manual_reserve: 10,
        interval_minutes: 1,
        revision: 0,
    };
    assert!(
        inbox::configure(pool, &fx.torrents.id, settings)
            .await
            .unwrap()
    );
    let first = format!("https://tracker.example/dl/50?passkey={PASSKEY}");
    let page = Arc::new(Offers::of(vec![offer(
        "rel-c",
        "Fixture.Film.1999.1080p.WEB-DL-GRP",
        &first,
        true,
        603,
        None,
    )]));
    let collector = inbox::Collector {
        pool: pool.clone(),
        config: fx.st.config.clone(),
        sources: Default::default(),
    };
    collector.sources.hold(&fx.torrents.id, 1, page.clone());
    let due = || sqlx::query("UPDATE release_collectors SET next_at = now()").execute(pool);
    assert_eq!(collector.collect().await.unwrap(), 1);
    let row = || {
        sqlx::query_as::<_, (String, Vec<u8>)>(
            "SELECT xmin::text, sealed FROM release_links WHERE source = $1 AND item_key = 'rel-c'",
        )
        .bind(&fx.torrents.source)
        .fetch_one(pool)
    };
    let opened = |sealed: &[u8]| {
        let key = Sealer::of(&fx.st.config).key(false).unwrap();
        let context = grabs_store::link_context(&fx.torrents.source, 1, "rel-c");
        String::from_utf8(key.open(context.as_bytes(), sealed).unwrap()).unwrap()
    };
    let (kept, sealed) = row().await.unwrap();
    assert_eq!(opened(sealed.as_slice()), first);
    // The same page again: the row stays as it was.
    due().await.unwrap();
    assert_eq!(collector.collect().await.unwrap(), 1);
    let (again, _) = row().await.unwrap();
    assert_eq!(again, kept);
    // The link changed (a new passkey): sealed anew.
    let changed = format!("https://tracker.example/dl/50?passkey={PASSKEY}2");
    *page.offers.lock().unwrap() = vec![offer(
        "rel-c",
        "Fixture.Film.1999.1080p.WEB-DL-GRP",
        &changed,
        true,
        603,
        None,
    )];
    due().await.unwrap();
    assert_eq!(collector.collect().await.unwrap(), 1);
    let (renewed, sealed) = row().await.unwrap();
    assert_ne!(renewed, kept);
    assert_eq!(opened(sealed.as_slice()), changed);
    fx.t.drop_db().await;
}

/// A Prowlarr search keeps its offers' links sealed under the names of its indexers, as the
/// inventory read before it names them. The same search again leaves them alone.
#[tokio::test]
async fn a_prowlarr_search_keeps_its_links_under_its_indexers_names() {
    let Some(fx) = fixture("native_grab_prowlarr").await else {
        return;
    };
    let pool = &fx.t.pool;
    let source = Offers {
        offers: Mutex::new(vec![offer(
            "rel-p",
            "Fixture.Film.1999.1080p.WEB-DL-GRP",
            &format!("https://prowlarr.example/7/download?apikey={PASSKEY}"),
            true,
            603,
            None,
        )]),
        indexers: vec![Indexer {
            id: 7,
            name: "Fixture tracker".into(),
            protocol: Some("torrent".into()),
            enabled: true,
            profile_known: true,
            movies: Some(true),
            shows: Some(true),
            episodes: Some(true),
            unavailable_until: None,
            interactive: Some(true),
            automatic: Some(true),
            takes: Default::default(),
        }],
    };
    let linking = grabs::Linking::wrap(pool, &Sealer::of(&fx.st.config), Arc::new(source));
    linking.inventory().await.unwrap();
    linking.search(&query(7)).await.unwrap();
    let row = || {
        sqlx::query_as::<_, (String, String)>(
            "SELECT xmin::text, indexer_name FROM release_links
             WHERE source = 'fixture-prowlarr' AND indexer = 7 AND item_key = 'rel-p'",
        )
        .fetch_one(pool)
    };
    let (kept, indexer) = row().await.unwrap();
    assert_eq!(indexer, "Fixture tracker");
    linking.search(&query(7)).await.unwrap();
    assert_eq!(row().await.unwrap().0, kept);
    assert_eq!(held(pool, PASSKEY).await, 0);
    fx.t.drop_db().await;
}

/// A grab goes out only while the client's `grab` has write access. Read-only, the route refuses
/// before anything is written. Taken back between the ask and the send, the act fails and nothing
/// is sent. Taken back in another process (the saved grant alone changed), the same. A key whose
/// grants leave the client's `grab` out is refused.
#[tokio::test]
async fn a_grab_goes_out_only_while_its_access_and_grant_hold() {
    let Some(fx) = fixture("native_grab_access").await else {
        return;
    };
    let pool = &fx.t.pool;
    found(
        &fx,
        &fx.torrents,
        vec![
            offer(
                "rel-a",
                "Fourth.Film.1999.1080p.WEB-DL-GRP",
                &format!("https://tracker.example/dl/rel-a?passkey={PASSKEY}"),
                true,
                606,
                None,
            ),
            offer(
                "rel-b",
                "Fourth.Film.1999.720p.WEB-DL-GRP",
                &format!("https://tracker.example/dl/rel-b?passkey={PASSKEY}"),
                true,
                606,
                None,
            ),
        ],
    )
    .await;
    search(&fx, 606).await;
    fx.recorded.answer(Method::Post, ADD, 200, "Ok.");
    let path = "/api/v1/titles/movie-606/native-grab";
    let body = ask(&fx, &fx.torrents, "rel-a");
    let set = |access: Access| {
        let st = fx.st.clone();
        let journal = fx.journal.clone();
        async move {
            st.engines
                .access
                .set(
                    &st.pool,
                    &journal,
                    "user:owner@example.com",
                    "qbittorrent",
                    access,
                )
                .await
                .unwrap();
        }
    };
    // Read-only: refused before anything is written.
    set(Access::Read).await;
    let (status, _, refused) = call(&fx.app, "POST", path, &OWNER, Some(&body)).await;
    assert_eq!(status, StatusCode::FORBIDDEN, "{refused}");
    assert_eq!(refused["code"], "singularr.not_allowed");
    assert!(
        refused.to_string().contains("read-only on qBittorrent"),
        "{refused}"
    );
    let made: i64 = sqlx::query_scalar("SELECT count(*) FROM acts WHERE kind = 'client'")
        .fetch_one(pool)
        .await
        .unwrap();
    assert_eq!(made, 0);
    // Asked with write access, taken back before the send: it fails, nothing is sent.
    set(Access::Act).await;
    let first = enqueued(&fx, &fx.torrents, 606, "rel-a", "user:owner@example.com").await;
    set(Access::Read).await;
    deliver_acts(&fx.st).await;
    let act = act_of(pool, first).await;
    assert_eq!(
        (act.state.as_str(), act.error_class.as_deref()),
        ("failed", Some(outbox::ACCESS))
    );
    // Taken back in another process: this one's book still says act, the saved grant says read.
    set(Access::Act).await;
    let second = enqueued(&fx, &fx.torrents, 606, "rel-b", "user:owner@example.com").await;
    sqlx::query("UPDATE integration_access SET access = 'read' WHERE integration = 'qbittorrent'")
        .execute(pool)
        .await
        .unwrap();
    assert!(fx.st.engines.access.allows("qbittorrent", "grab"));
    deliver_acts(&fx.st).await;
    let act = act_of(pool, second).await;
    assert_eq!(
        (act.state.as_str(), act.error_class.as_deref()),
        ("failed", Some(outbox::ACCESS))
    );
    assert_eq!(adds(&fx.recorded), 0);
    // A key whose acquire grant leaves the client's grab out.
    set(Access::Act).await;
    let (narrow, _) = granted(&fx.st, "Searcher", vec![Grant::only(Area::Acquire, &[])]).await;
    let (status, _, forbidden) = call(
        &fx.app,
        "POST",
        path,
        &[("authorization", narrow.as_str())],
        Some(&body),
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN, "{forbidden}");
    assert_eq!(adds(&fx.recorded), 0);
    // A release whose link is not kept: search again.
    let (status, _, gone) = call(
        &fx.app,
        "POST",
        path,
        &OWNER,
        Some(&ask(&fx, &fx.torrents, "rel-none")),
    )
    .await;
    assert_eq!(status, StatusCode::NOT_FOUND, "{gone}");
    assert_eq!(held(pool, PASSKEY).await, 0);
    fx.t.drop_db().await;
}

/// The hold after a restore (#313): a grab's mark stays on its torrent while held, and is taken
/// off at the first pass after the owner resumes.
#[tokio::test]
async fn a_grab_s_mark_stays_on_while_held() {
    let Some(fx) = fixture("native_grab_held_mark").await else {
        return;
    };
    let pool = &fx.t.pool;
    searchable(
        &fx,
        "rel-h",
        "Fixture.Film.1999.1080p.WEB-DL-GRP",
        &format!("https://tracker.example/dl/5?passkey={PASSKEY}"),
        603,
    )
    .await;
    fx.recorded.answer(Method::Post, ADD, 200, "Ok.");
    let running = acts_runtime(&fx.st);
    let (status, _, answer) = call(
        &fx.app,
        "POST",
        "/api/v1/titles/movie-603/native-grab",
        &OWNER,
        Some(&ask(&fx, &fx.torrents, "rel-h")),
    )
    .await;
    running.stop().await;
    assert_eq!(status, StatusCode::OK, "{answer}");
    let id = answer["act"].as_i64().unwrap();
    let mark = grabs_store::one(pool, id).await.unwrap().unwrap().mark;
    fx.recorded.answer(
        Method::Get,
        &format!("tag={mark}"),
        200,
        &json!([torrent(HASH, &format!("singularr,{mark}"))]).to_string(),
    );
    deliver_acts(&fx.st).await;
    assert_eq!(act_of(pool, id).await.state, "confirmed");
    let hold = super::restore_hold::held_by_restore(pool, &fx.journal).await;
    fx.recorded.answer(Method::Post, DELETE_TAGS, 200, "");
    assert!(!settle(&fx, "qbittorrent", &[HASH.to_string()]).await);
    assert_eq!(sent(&fx.recorded, Method::Post, DELETE_TAGS), 0);
    singularr::core::hold::resume(
        pool,
        &fx.journal,
        "user:owner@example.com",
        hold.backup_taken_at,
    )
    .await
    .unwrap();
    assert!(!settle(&fx, "qbittorrent", &[HASH.to_string()]).await);
    assert_eq!(sent(&fx.recorded, Method::Post, DELETE_TAGS), 1);
    assert_eq!(part_of(&fx.recorded, DELETE_TAGS, "tags"), mark);
    fx.t.drop_db().await;
}

/// Two owner requests with distinct idempotency keys race to open one grab.
#[tokio::test]
async fn competing_owner_requests_share_one_native_add() {
    let Some(fx) = fixture("delivery_owner_race").await else {
        return;
    };
    searchable(
        &fx,
        "racing",
        "Fixture.Film.1999.1080p.WEB-DL-GRP",
        &format!("https://tracker.example/dl/race?passkey={PASSKEY}"),
        603,
    )
    .await;
    fx.recorded.answer(Method::Post, ADD, 200, "Ok.");
    let path = "/api/v1/titles/movie-603/native-grab";
    let body = ask(&fx, &fx.torrents, "racing");
    let a = keyed("owner-window-a");
    let b = keyed("owner-window-b");
    let running = acts_runtime(&fx.st);
    let ((first, _, one), (second, _, two)) = tokio::join!(
        call(&fx.app, "POST", path, &a, Some(&body)),
        call(&fx.app, "POST", path, &b, Some(&body))
    );
    running.stop().await;
    assert_eq!((first, second), (StatusCode::OK, StatusCode::OK));
    let id = one["act"].as_i64().unwrap();
    assert_eq!(two["act"], id);
    let ids: Vec<i64> =
        sqlx::query_scalar("SELECT a.id FROM acts a JOIN native_grabs g ON g.act_id=a.id")
            .fetch_all(&fx.t.pool)
            .await
            .unwrap();
    assert_eq!(ids, vec![id]);
    assert_eq!(act_of(&fx.t.pool, id).await.attempts, 1);
    assert_eq!(adds(&fx.recorded), 1);
    fx.t.drop_db().await;
}

/// A no-request grab runs through the durable queue. Lose the worker both
/// before a send and after acceptance but before its job can report completion.
/// Even a late duplicate callback cannot take this act away from its client.
#[tokio::test]
async fn one_delivery_survives_claim_races_lease_loss_and_late_reads() {
    use singularr_platform::runtime::store::{claim, reap};
    let Some(fx) = fixture("delivery_leases").await else {
        return;
    };
    let pool = &fx.t.pool;
    searchable(
        &fx,
        "lease-1",
        "Fixture.Film.1999.1080p.WEB-DL-GRP",
        &format!("https://tracker.example/dl/lease?passkey={PASSKEY}"),
        603,
    )
    .await;
    fx.recorded.answer(Method::Post, ADD, 200, "Ok.");
    let id = enqueued(&fx, &fx.torrents, 603, "lease-1", "user:owner@example.com").await;
    let lease = Duration::from_secs(60);
    let (a, b) = tokio::join!(
        claim(pool, "acts", "a", lease, None),
        claim(pool, "acts", "b", lease, None)
    );
    let (a, b) = (a.unwrap(), b.unwrap());
    assert_ne!(a.is_some(), b.is_some());
    let first = a.or(b).unwrap().job;
    assert_eq!(first.payload["act"], id);
    let expire = || async {
        let count=sqlx::query("UPDATE jobs SET locked_until=now()-interval '1 minute' WHERE id=$1 AND state='running'")
            .bind(first.id).execute(pool).await.unwrap().rows_affected();
        assert_eq!(count, 1);
        assert_eq!(reap(pool).await.unwrap().len(), 1);
    };
    expire().await;
    assert_eq!(adds(&fx.recorded), 0);
    let next = claim(pool, "acts", "replacement", lease, None)
        .await
        .unwrap()
        .unwrap()
        .job;
    assert_eq!((next.id, next.attempt), (first.id, 2));
    let outbox = fx.st.outbox();
    outbox.send(id).await.unwrap();
    assert_eq!(adds(&fx.recorded), 1);
    expire().await;
    let grab = grabs_store::one(pool, id).await.unwrap().unwrap();
    let hash = "BBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBB2";
    fx.recorded.answer(
        Method::Get,
        &format!("tag={}", grab.mark),
        200,
        &json!([torrent(hash, &format!("singularr,{}", grab.mark))]).to_string(),
    );
    deliver_acts(&fx.st).await;
    assert_eq!(act_of(pool, id).await.state, "confirmed");
    // Old send and read callbacks after confirmation, including wrong attempts.
    for (send, read) in [(1, 2), (1, 1), (1, 2), (2, 1)] {
        outbox.confirm(id, send, read).await.unwrap();
        outbox.send(id).await.unwrap();
    }
    assert_eq!(adds(&fx.recorded), 1);
    let final_grab: (Option<i64>, Option<String>, i32) = sqlx::query_as(
        "SELECT g.intent_id,g.download_id,a.attempts FROM native_grabs g
         JOIN acts a ON a.id=g.act_id WHERE a.id=$1 AND a.state='confirmed'",
    )
    .bind(id)
    .fetch_one(pool)
    .await
    .unwrap();
    assert_eq!(final_grab, (None, Some(hash.to_owned()), 1));
    println!(
        "Native grab lease loss before send and after acceptance, one provider add and one confirmation"
    );
    fx.t.drop_db().await;
}

/// Take a real backup with an act in flight. Its client accepted the add
/// before the workspace could record an answer. No restored worker may resend.
#[tokio::test]
async fn a_restored_grab_waits_for_resume_and_recovers_by_client_mark() {
    use super::Folder;
    use singularr::backup::{self, Setup};
    use singularr_platform::hold;
    let Some(fx) = fixture("delivery_restore").await else {
        return;
    };
    let pool = &fx.t.pool;
    searchable(
        &fx,
        "restore-1",
        "Fixture.Film.1999.1080p.WEB-DL-GRP",
        &format!("https://tracker.example/dl/recovery?passkey={PASSKEY}"),
        603,
    )
    .await;
    fx.recorded.answer(Method::Post, ADD, 200, "Ok.");
    let id = enqueued(
        &fx,
        &fx.torrents,
        603,
        "restore-1",
        "user:owner@example.com",
    )
    .await;
    // The second title has a search but no act at backup time. Its new grab
    // on the restored database will be pending, unlike the interrupted add.
    searchable(
        &fx,
        "pending-2",
        "Second.Film.1999.1080p.WEB-DL-GRP",
        &format!("https://tracker.example/dl/pending?passkey={PASSKEY}"),
        604,
    )
    .await;
    let pending_ask = ask(&fx, &fx.torrents, "pending-2");
    let key = connection_key();
    let keys = Folder::new("delivery-keys");
    let out = Folder::new("delivery-dump");
    let url = std::env::var("SINGULARR_TEST_DATABASE_URL").unwrap();
    let (base, _) = url.rsplit_once('/').unwrap();
    let setup = Setup {
        database_url: format!("{base}/{}", fx.t.name),
        dir: out.0.clone(),
        pg_bin: Some(
            std::env::var_os("SINGULARR_PG_BIN")
                .map(std::path::PathBuf::from)
                .unwrap_or_else(|| std::path::PathBuf::from("/usr/lib/postgresql/18/bin")),
        ),
        data_dir: keys.0.clone(),
        connection_key: Some(key.clone()),
    };
    // Take the snapshot inside the fake client's add, before its reply.
    let dir = Arc::new(Mutex::new(None));
    let saved = dir.clone();
    let source = setup.clone();
    fx.hooked.on(
        ADD,
        hook(async move {
            let backup = backup::backup(&source).await.unwrap();
            *saved.lock().unwrap() = Some(backup.folder);
        }),
    );
    fx.st.outbox().send(id).await.unwrap();
    assert_eq!(adds(&fx.recorded), 1);
    let folder = dir.lock().unwrap().take().unwrap();
    let target = TestDb::bare("delivery_recovered").await.unwrap();
    let recovery_start = std::time::Instant::now();
    let restored = backup::restore(
        &Setup {
            database_url: format!("{base}/{}", target.name),
            ..setup
        },
        &folder,
        false,
    )
    .await
    .unwrap();
    assert!(restored.verified);
    assert_eq!(restored.acts.len(), 1);
    super::db::migrate(&target.pool).await.unwrap();
    let held = hold::held(&target.pool).await.unwrap().unwrap();
    assert!(hold::held(pool).await.unwrap().is_none());
    let mut allow = Allowlist::with_metadata_providers();
    allow
        .allow_integration("qbittorrent", QBIT, singularr::engines::qbit::calls())
        .unwrap();
    let out = Outbound::with_transport(allow, fx.hooked.clone());
    let st = state_over(
        &target.pool,
        Journal::new(),
        &[
            ("QBIT_URL", QBIT),
            ("QBIT_PASS", "fixture"),
            ("SINGULARR_CONNECTION_KEY", &key),
        ],
        &out,
    );
    // Read the saved fixture permissions just as startup does. The restore
    // hold must suppress a pending add that would otherwise have permission.
    st.engines.access.load(&target.pool).await.unwrap();
    let app = routes::router(st.clone());
    let row = act_of(&target.pool, id).await;
    assert_eq!(row.state, "unknown");
    st.outbox().send(id).await.unwrap();
    assert_eq!(adds(&fx.recorded), 1);
    let held_ms = recovery_start.elapsed().as_millis();
    let (status, _, pending) = call(
        &app,
        "POST",
        "/api/v1/titles/movie-604/native-grab",
        &keyed("restored-pending"),
        Some(&pending_ask),
    )
    .await;
    assert_eq!(status, StatusCode::ACCEPTED, "{pending}");
    let pending_id = pending["id"].as_i64().unwrap();
    assert_ne!(id, pending_id);
    let check_hold = || async {
        let calls = fx.recorded.calls_sent().len();
        assert_eq!(st.outbox().send(pending_id).await.unwrap(), outbox::HELD);
        let pending = act_of(&target.pool, pending_id).await;
        assert_eq!((pending.state.as_str(), pending.attempts), ("pending", 0));
        assert_eq!(fx.recorded.calls_sent().len(), calls);
        assert_eq!(adds(&fx.recorded), 1);
    };
    check_hold().await;
    let later = held.backup_taken_at + chrono::Duration::seconds(1);
    let resume =
        |at: chrono::DateTime<chrono::Utc>| json!({"backupTakenAt":at.to_rfc3339()}).to_string();
    let path = "/api/v1/hold/resume";
    let (status, _, _) = call(&app, "POST", path, &OWNER, Some(&resume(later))).await;
    assert_eq!(status, StatusCode::CONFLICT);
    assert!(hold::held(&target.pool).await.unwrap().is_some());
    check_hold().await;
    let resumed = std::time::Instant::now();
    let (status, _, _) = call(
        &app,
        "POST",
        path,
        &OWNER,
        Some(&resume(held.backup_taken_at)),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let grab = grabs_store::one(&target.pool, id).await.unwrap().unwrap();
    let hash = "BBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBB2";
    fx.recorded.answer(
        Method::Get,
        &format!("tag={}", grab.mark),
        200,
        &json!([torrent(hash, &format!("singularr,{}", grab.mark))]).to_string(),
    );
    let client = st.engines.download_client("qbittorrent").unwrap().clone();
    for _ in 0..2 {
        grabs::settle_unnamed(&target.pool, &st.outbox(), &st.engines, &client, &[])
            .await
            .unwrap();
    }
    assert_eq!(act_of(&target.pool, id).await.state, "confirmed");
    assert_eq!(adds(&fx.recorded), 1);
    let recovered = grabs_store::one(&target.pool, id).await.unwrap().unwrap();
    assert_eq!(recovered.download_id.as_deref(), Some(hash));
    let resumed_ms = resumed.elapsed().as_millis();
    println!(
        "Delivery restore to hold {held_ms} ms, resume to confirmed read {resumed_ms} ms, provider adds 1, duplicate adds 0"
    );
    assert!(
        resumed_ms < 15000,
        "restored provider read did not converge"
    );
    st.outbox().send(pending_id).await.unwrap();
    let delivered = act_of(&target.pool, pending_id).await;
    assert_eq!((delivered.state.as_str(), delivered.attempts), ("sent", 1));
    assert_eq!(adds(&fx.recorded), 2);
    println!(
        "Distinct pending Native grab held twice with zero attempts, then one add after valid resume"
    );
    target.drop_db().await;
    fx.t.drop_db().await;
}
