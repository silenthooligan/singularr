//! The automatic search of a Native title (GitHub #12): the search the interactive list runs, the
//! decision's automatic choice, and the grab's act. A press answers with its run, which its
//! caller follows to the end. A fake qBittorrent, a fake SABnzbd and a fake Prowlarr answer from
//! the recorded transport; a hook on it acts while a call is on its way (a library edited while
//! the search runs, an add the client holds until a second press came). The releases come in as a
//! direct search keeps them (`inbox::Remember`), or from Prowlarr. Nothing here reaches a real
//! service.

use super::{
    Allowlist, AppState, Area, BUILTIN, Grant, Journal, Method, Outbound, Recorded, StatusCode,
    TestDb, Transport, acts_rest, acts_runtime, call, deliver_acts, fixture, get_ok, granted,
    routes, state_over,
};
use futures::FutureExt;
use futures::future::BoxFuture;
use serde_json::{Value, json};
use singularr::acquire::inbox;
use singularr::core::outbound::{Access, Body, OutRequest, OutResponse};
use singularr::engines::EngineError;
use singularr::engines::feeds::Sealer;
use singularr::policy::{ActivePolicy, PolicySource};
use singularr_sdk::indexers::{
    IndexerInventory, IndexerOffer, IndexerPage, IndexerQuery, IndexerSource, ReleaseLink, SearchBy,
};
use sqlx::PgPool;
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::sync::Notify;

const QBIT: &str = "http://192.0.2.62:8080";
const SAB: &str = "http://192.0.2.66:8080";
const ADD: &str = "/api/v2/torrents/add";
const TMDB: &str = "https://api.themoviedb.org/3";
const PROWLARR: &str = "http://192.0.2.63:9696";
pub(super) const JACKETT: &str = "http://192.0.2.64:9117";
const OWNER: [(&str, &str); 1] = [("x-auth-request-email", "owner@example.com")];
/// The show of the season fixture (`tmdb_tv_1396_season_1.json`: episodes 1 and 2 aired, 3 not).
pub(super) const SHOW_TVDB: i64 = 81189;
/// A torrent qBittorrent lists, by its hash.
pub(super) const HASH_1: &str = "C12FE1C06BBA254A9DC9F519B335AA7C1367A88A";
/// The release of the fixture's film the first grab sends.
pub(super) const WEB_DL: &str = "Fixture.Film.1999.1080p.WEB-DL.x265-GRP";

/// What a hook does when its call arrives: the call waits for it, then is answered.
pub(super) type Hook = Box<dyn FnOnce() -> BoxFuture<'static, ()> + Send>;

pub(super) fn hook(work: impl std::future::Future<Output = ()> + Send + 'static) -> Hook {
    let work = work.boxed();
    Box::new(move || work)
}

/// The recorded transport with one hook at a time: the first call whose address holds the
/// hook's text runs the hook before it is answered.
pub(super) struct Hooked {
    recorded: Arc<Recorded>,
    hook: Mutex<Option<(String, Hook)>>,
}

pub(super) fn with_hook(
    recorded: Arc<Recorded>,
    part: &str,
    work: impl std::future::Future<Output = ()> + Send + 'static,
) -> Outbound {
    let transport = Arc::new(Hooked {
        recorded,
        hook: Mutex::new(None),
    });
    transport.on(part, hook(work));
    super::outbound_through(transport)
}

impl Hooked {
    pub(super) fn on(&self, part: &str, hook: Hook) {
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

    fn sleeps(&self) -> bool {
        false
    }

    fn waited(&self, wait: Duration) {
        self.recorded.waited(wait);
    }
}

/// One corpus, two routes. Direct discovery never falls through to the
/// aggregator, and a second automatic search sees the existing grab first.
#[tokio::test]
async fn direct_and_aggregated_offers_keep_their_origin_and_one_download() {
    let Some(fx) = setup("direct_aggregated").await else {
        return;
    };
    let same = "Fixture.Film.1999.1080p.HDTV.x265-GRP";
    let mut matching = offer("direct-answer", same, Some(603), None);
    matching.size = Some(4294967296);
    direct_offers(&fx, vec![matching]);
    let searches = || {
        fx.recorded
            .calls_sent()
            .iter()
            .filter(|c| c.url.contains("/api/v1/search"))
            .count()
    };
    let path = "/api/v1/titles/movie-603/native-releases?library=films&revision=1&source=";
    let direct = get_ok(&fx.app, &format!("{path}direct")).await;
    assert_eq!(searches(), 0);
    let other = get_ok(&fx.app, &format!("{path}prowlarr")).await;
    assert!(searches() > 0);
    let matching_offer = |answer: &Value| {
        answer["results"]["offers"]
            .as_array()
            .unwrap()
            .iter()
            .find(|o| o["name"] == same)
            .unwrap_or_else(|| panic!("{answer}"))
            .clone()
    };
    let one = matching_offer(&direct);
    let two = matching_offer(&other);
    assert_ne!(one["connector"], two["connector"]);
    assert_eq!(one["score"], two["score"]);
    assert!(one["score"].is_number());
    let before = searches();
    let run = acts_runtime(&fx.st);
    let (_, picked) = press(
        &fx,
        "movie-603",
        json!({"library":"films","revision":1,"source":"direct"}),
    )
    .await;
    assert_eq!(only(&picked)["grab"]["state"], "sent", "{picked}");
    let (_, again) = press(
        &fx,
        "movie-603",
        json!({"library":"films","revision":1,"source":"prowlarr"}),
    )
    .await;
    run.stop().await;
    assert!(only(&again)["held"].is_object(), "{again}");
    assert_eq!(searches(), before);
    assert_eq!((grabs(&fx.t.pool).await, adds(&fx.recorded)), (1, 1));
    let decisions = decided(&fx.t.pool).await;
    assert_eq!(decisions.len(), 1);
    assert_eq!(decisions[0].1["source"], "direct");
    assert_eq!(decisions[0].1["release"], same);
    fx.t.drop_db().await;
}

/// An indexer that answers every search with its offers.
struct Offers(Vec<IndexerOffer>, String);

#[singularr_sdk::async_trait]
impl IndexerSource for Offers {
    fn id(&self) -> &str {
        &self.1
    }

    async fn inventory(&self) -> Result<IndexerInventory, EngineError> {
        Ok(IndexerInventory {
            connector_id: self.id().into(),
            profiles_available: true,
            status_available: true,
            indexers: vec![singularr_sdk::indexers::Indexer {
                id: 1,
                name: "Fixture torrents".into(),
                protocol: Some("torrent".into()),
                enabled: true,
                profile_known: true,
                movies: Some(true),
                shows: Some(true),
                episodes: Some(true),
                unavailable_until: None,
                interactive: Some(true),
                automatic: None,
                takes: Default::default(),
            }],
        })
    }

    async fn search(&self, _query: &IndexerQuery) -> Result<IndexerPage, EngineError> {
        Ok(IndexerPage {
            offers: self.0.clone(),
            has_more: Some(false),
            ..IndexerPage::default()
        })
    }
}

/// Prowlarr with three torrent indexers of movies and episodes: `Both`, set for interactive and
/// automatic search; `Listed`, for interactive search only; `Automatic`, for automatic search
/// only. Each offers its own release of the fixture's film: `Listed` the best (a Blu-ray), then
/// `Automatic` (a WEB-DL), then `Both` (an HDTV). `Both` also offers the show's first two
/// episodes.
fn prowlarr(recorded: &Recorded) {
    let at = |path: &str| format!("{PROWLARR}{path}");
    let caps = json!({"movieSearchParams": ["q"], "tvSearchParams": ["q", "season", "ep"]});
    let indexer = |id: i64, name: &str, profile: i64| {
        json!({"id": id, "name": name, "enable": true, "appProfileId": profile,
            "protocol": "torrent", "supportsSearch": true, "capabilities": caps})
    };
    let indexers = json!([
        indexer(1, "Both", 7),
        indexer(2, "Listed", 8),
        indexer(3, "Automatic", 9)
    ]);
    let profiles = json!([
        {"id": 7, "enableInteractiveSearch": true, "enableAutomaticSearch": true},
        {"id": 8, "enableInteractiveSearch": true, "enableAutomaticSearch": false},
        {"id": 9, "enableInteractiveSearch": false, "enableAutomaticSearch": true}
    ]);
    let row = |indexer: i64, guid: &str, title: &str, tmdb: Option<i64>, tvdb: Option<i64>| {
        json!({"indexerId": indexer, "guid": guid, "title": title, "size": 4_294_967_296_u64,
            "tmdbId": tmdb, "tvdbId": tvdb, "protocol": "torrent",
            "downloadUrl": format!("{PROWLARR}/{indexer}/download?apikey=fixture&file={guid}")})
    };
    let offers = json!([
        row(
            1,
            "p-hdtv",
            "Fixture.Film.1999.1080p.HDTV.x265-GRP",
            Some(603),
            None
        ),
        row(
            2,
            "p-bluray",
            "Fixture.Film.1999.1080p.BluRay.x265-GRP",
            Some(603),
            None
        ),
        row(
            3,
            "p-webdl",
            "Fixture.Film.1999.1080p.WEB-DL.x265-GRP",
            Some(603),
            None
        ),
        row(
            1,
            "p-s01e01",
            "Breaking.Bad.S01E01.1080p.WEB-DL.x265-GRP",
            None,
            Some(SHOW_TVDB)
        ),
        row(
            1,
            "p-s01e02",
            "Breaking.Bad.S01E02.1080p.WEB-DL.x265-GRP",
            None,
            Some(SHOW_TVDB)
        )
    ]);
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

/// The state, its router, the recorded transport and its hook, and the torrent feed of the
/// fixture's releases. Two Native libraries: `films` (movies, category `movies`) and `series`
/// (shows, category `tv`), neither read from a media server section, so each holds nothing.
pub(super) struct Fx {
    pub(super) t: TestDb,
    pub(super) st: AppState,
    pub(super) app: axum::Router,
    pub(super) recorded: Arc<Recorded>,
    pub(super) hooked: Arc<Hooked>,
    pub(super) journal: Journal,
    /// The feed's id in `native_indexers`.
    feed: String,
}

/// A Native library's definition.
pub(super) fn native(kind: &str, name: &str, profile: &str, category: &str) -> Value {
    json!({"kind": kind, "choices": {"displayName": name, "mode": "native", "manager": null,
        "profile": profile, "visible": true}, "destinations": [], "downloadCategory": category})
}

pub(super) async fn setup(name: &str) -> Option<Fx> {
    setup_with(name, &[]).await
}

pub(super) async fn setup_with(name: &str, extra: &[(&str, &str)]) -> Option<Fx> {
    let t = TestDb::new(name).await?;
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
    recorded.answer(Method::Post, ADD, 200, "Ok.");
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
    let mut calendar: Value = serde_json::from_str(&fixture("tmdb_tv_1396_season_1.json")).unwrap();
    for (i, e) in calendar["episodes"]
        .as_array_mut()
        .unwrap()
        .iter_mut()
        .enumerate()
    {
        e["id"] = json!(60101 + i);
    }
    recorded.answer(
        Method::Get,
        &format!("{TMDB}/tv/1396/season/1"),
        200,
        &calendar.to_string(),
    );
    prowlarr(&recorded);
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
    allow
        .allow_integration("prowlarr", PROWLARR, singularr_connector_prowlarr::calls())
        .unwrap();
    allow
        .allow_integration("jackett", JACKETT, singularr_connector_jackett::calls())
        .unwrap();
    let out = Outbound::with_transport(allow, hooked.clone());
    let key = "34".repeat(32);
    let mut env = vec![
        ("QBIT_URL", QBIT),
        ("QBIT_PASS", "fixture"),
        ("SABNZBD_URL", SAB),
        ("SABNZBD_API_KEY", "fixture-sab-key"),
        ("PROWLARR_URL", PROWLARR),
        ("PROWLARR_API_KEY", "fixture-prowlarr-key"),
        ("SINGULARR_CONNECTION_KEY", key.as_str()),
        ("SINGULARR_TMDB_TOKEN", "test-token"),
    ];
    env.extend_from_slice(extra);
    let st = state_over(&t.pool, journal.clone(), &env, &out);
    for client in ["qbittorrent", "sabnzbd"] {
        access(&st, &t.pool, &journal, client, Access::Act).await;
    }
    sqlx::raw_sql(
        "INSERT INTO titles (ext_key, kind, tmdb_id, title, sort_title, year) VALUES
           ('movie:603', 'movie', 603, 'Fixture Film', 'fixture film', 1999),
           ('movie:604', 'movie', 604, 'Second Film', 'second film', 1999),
           ('movie:605', 'movie', 605, 'Third Film', 'third film', 1999),
           ('movie:606', 'movie', 606, 'Fourth Film', 'fourth film', 1999);
         INSERT INTO titles (ext_key, kind, tmdb_id, tvdb_id, title, sort_title, year) VALUES
           ('show:1396', 'show', 1396, 81189, 'Breaking Bad', 'breaking bad', 2008);",
    )
    .execute(&t.pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO defined_libraries (id, creation_key, definition)
         VALUES ('films', 'films', $1), ('series', 'series', $2)",
    )
    .bind(native("movie", "Films", "movies-hd", "movies"))
    .bind(native("show", "Series", "shows-hd", "tv"))
    .execute(&t.pool)
    .await
    .unwrap();
    let feed: String = sqlx::query_scalar(
        "INSERT INTO native_indexers (name, protocol, endpoint)
         VALUES ('Fixture torrents', 'torznab', 'https://fixture-torrents.example/api')
         RETURNING id::text",
    )
    .fetch_one(&t.pool)
    .await
    .unwrap();
    let app = routes::router(st.clone());
    Some(Fx {
        t,
        st,
        app,
        recorded,
        hooked,
        journal,
        feed,
    })
}

/// A download client's `grab` switched by the owner.
async fn access(st: &AppState, pool: &PgPool, journal: &Journal, client: &str, to: Access) {
    st.engines
        .access
        .set(pool, journal, "user:owner@example.com", client, to)
        .await
        .unwrap();
}

/// A torrent release with its link and the provider IDs its indexer gives.
pub(super) fn offer(item: &str, name: &str, tmdb: Option<i64>, tvdb: Option<i64>) -> IndexerOffer {
    let offer = IndexerOffer {
        item_key: item.into(),
        published: None,
        attributes: Default::default(),
        name: name.into(),
        size: Some(4_194_304),
        tmdb,
        tvdb,
        imdb: None,
        flags: None,
        link: ReleaseLink::new(&format!("https://tracker.example/dl/{item}"), true, None),
    };
    assert!(offer.link.is_some());
    offer
}

/// Keep the whole answer for a direct search through the saved fixture feed.
pub(super) fn direct_offers(fx: &Fx, offers: Vec<IndexerOffer>) {
    let source = inbox::Remember {
        pool: fx.t.pool.clone(),
        id: fx.feed.clone(),
        revision: 1,
        name: "Fixture feed".into(),
        sealer: Sealer::of(&fx.st.config),
        inner: Arc::new(Offers(offers, format!("feed-{}", fx.feed))),
    };
    fx.st.engines.feeds.hold(&fx.feed, 1, Arc::new(source));
}

/// Offers a direct search of the fixture's feed found: their observations and their links kept
/// as such a search keeps them, so the collected releases of a title hold them.
pub(super) async fn found(fx: &Fx, offers: Vec<IndexerOffer>) {
    let remember = inbox::Remember {
        pool: fx.t.pool.clone(),
        id: fx.feed.clone(),
        revision: 1,
        name: "Fixture feed".into(),
        sealer: Sealer::of(&fx.st.config),
        inner: Arc::new(Offers(offers, "fixture-feed".into())),
    };
    let query = IndexerQuery {
        season: false,
        indexer: 1,
        text: "fixture".into(),
        title: "fixture".into(),
        year: None,
        episode: None,
        tmdb: 0,
        tvdb: None,
        imdb: None,
        movie: true,
        by: SearchBy::Words,
        offset: 0,
        limit: 50,
    };
    assert!(!remember.search(&query).await.unwrap().offers.is_empty());
}

/// One press of the automatic search of a title, by the owner or under these headers: the run it
/// started or joined (202), followed to its end, with `joined` as the press answered it. A press
/// refused before anything runs answers its problem, and one answered in full its answer.
async fn press_as(
    app: &axum::Router,
    headers: &[(&str, &str)],
    title: &str,
    body: Value,
) -> (StatusCode, Value) {
    let path = format!("/api/v1/titles/{title}/native-search");
    let (status, _, answer) = call(app, "POST", &path, headers, Some(&body.to_string())).await;
    if status != StatusCode::ACCEPTED {
        return (status, answer);
    }
    let run = answer["run"].as_u64().expect("the press names its run");
    let mut ended = follow(app, headers, title, run).await;
    ended["joined"] = answer["joined"].clone();
    (StatusCode::OK, ended)
}

async fn press(fx: &Fx, title: &str, body: Value) -> (StatusCode, Value) {
    press_as(&fx.app, &OWNER, title, body).await
}

/// A run read by its caller until it ended.
async fn follow(app: &axum::Router, headers: &[(&str, &str)], title: &str, run: u64) -> Value {
    let path = format!("/api/v1/titles/{title}/native-search/{run}");
    for _ in 0..1200 {
        let (status, _, view) = call(app, "GET", &path, headers, None).await;
        assert_eq!(status, StatusCode::OK, "{path}: {view}");
        if view["state"] != "running" {
            return view;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    panic!("{path} did not end within 60 s");
}

/// A press of `movie-603` on a task of its own.
fn pressing(
    app: &axum::Router,
    headers: &[(&str, &str)],
    body: Value,
) -> tokio::task::JoinHandle<(StatusCode, Value)> {
    let app = app.clone();
    let headers: Vec<(String, String)> = headers
        .iter()
        .map(|(n, v)| (n.to_string(), v.to_string()))
        .collect();
    tokio::spawn(async move {
        let headers: Vec<(&str, &str)> = headers
            .iter()
            .map(|(n, v)| (n.as_str(), v.as_str()))
            .collect();
        press_as(&app, &headers, "movie-603", body).await
    })
}

/// The adds qBittorrent was sent.
pub(super) fn adds(recorded: &Recorded) -> usize {
    recorded
        .calls_sent()
        .iter()
        .filter(|c| c.method == Method::Post && c.url.contains(ADD))
        .count()
}

/// The text of one part of the last add qBittorrent was sent.
fn part(recorded: &Recorded, name: &str) -> String {
    let calls = recorded.calls_sent();
    let call = calls.iter().rev().find(|c| c.url.ends_with(ADD)).unwrap();
    let Body::Multipart(parts) = &call.body else {
        panic!("{:?}", call.body);
    };
    String::from_utf8(parts.iter().find(|p| p.name == name).unwrap().bytes.clone()).unwrap()
}

/// The grabs of download clients made so far.
pub(super) async fn grabs(pool: &PgPool) -> i64 {
    sqlx::query_scalar("SELECT count(*) FROM acts WHERE kind = 'client' AND action = 'grab'")
        .fetch_one(pool)
        .await
        .unwrap()
}

/// The decided searches the journal holds: who started each, and its body.
pub(super) async fn decided(pool: &PgPool) -> Vec<(String, Value)> {
    sqlx::query_as("SELECT actor, body FROM events WHERE kind = 'search_decided' ORDER BY id")
        .fetch_all(pool)
        .await
        .unwrap()
}

/// The one search of an answer.
fn only(answer: &Value) -> &Value {
    let searches = answer["searches"].as_array().unwrap();
    assert_eq!(searches.len(), 1, "{answer}");
    &searches[0]
}

/// The interactive list describes the same library revision as the verdict.
/// A key can read the verdict without learning the owner's folder paths.
#[tokio::test]
async fn search_folders_belong_to_the_selected_revision_and_the_owner() {
    let Some(fx) = setup("native_search_folders").await else {
        return;
    };
    let pool = &fx.t.pool;
    found(&fx, vec![offer("rel-1", WEB_DL, Some(603), None)]).await;
    let path = "/api/v1/titles/movie-603/native-releases?library=films&revision=1";
    let empty = get_ok(&fx.app, path).await;
    assert_eq!(empty["destinations"], json!([]));
    let folders = json!([
        {"root":"/media/a", "relative":"Films", "plexFolder":"/server/movies"},
        {"root":"/media/b", "relative":""}
    ]);
    sqlx::query(
        "UPDATE defined_libraries SET definition=jsonb_set(definition, '{destinations}', $1),
                 revision=revision+1 WHERE id='films'",
    )
    .bind(folders)
    .execute(pool)
    .await
    .unwrap();
    let (status, _, changed) = call(&fx.app, "GET", path, &OWNER, None).await;
    assert_eq!(status, StatusCode::CONFLICT, "{changed}");
    let latest = path.replace("revision=1", "revision=2");
    let answer = get_ok(&fx.app, &latest).await;
    assert_eq!(answer["revision"], 2);
    assert_eq!(answer["library"], "films");
    assert_eq!(answer["profile"], empty["profile"]);
    assert_eq!(
        answer["destinations"],
        json!(["/media/a/Films", "/media/b"])
    );
    assert!(!answer.to_string().contains("/server/movies"));
    let (key, _) = granted(&fx.st, "Reader", vec![Grant::only(Area::Acquire, &[])]).await;
    let (status, _, limited) = call(
        &fx.app,
        "GET",
        &latest,
        &[("authorization", key.as_str())],
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{limited}");
    assert!(limited.get("destinations").is_none());
    assert!(!limited.to_string().contains("/media/"));
    assert_eq!(limited["decision"], answer["decision"]);
    let id = answer["explanation"]["id"].as_str().unwrap();
    let uri = format!("/api/v1/acquire/decisions/{id}/replay");
    let (status, _, _) = call(
        &fx.app,
        "POST",
        &uri,
        &[("authorization", key.as_str())],
        Some("{}"),
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    assert_eq!(grabs(pool).await, 0);
    fx.t.drop_db().await;
}

/// A Native movie: the search the interactive list runs, its automatic choice taken and sent
/// through the grab's act, the grab's record, the Activity row at once and the journal's entry by
/// who started it. A scope no title can have is refused before anything is searched.
#[tokio::test]
async fn a_movie_s_automatic_search_takes_the_choice_and_sends_it() {
    let Some(fx) = setup("native_auto_movie").await else {
        return;
    };
    let pool = &fx.t.pool;
    found(
        &fx,
        vec![
            offer(
                "rel-1",
                "Fixture.Film.1999.1080p.WEB-DL.x265-GRP",
                Some(603),
                None,
            ),
            offer(
                "rel-2",
                "Fixture.Film.1999.720p.HDTV.x264-GRP",
                Some(603),
                None,
            ),
        ],
    )
    .await;
    // The interactive list of the same search, and its automatic choice.
    let listed = get_ok(
        &fx.app,
        "/api/v1/titles/movie-603/native-releases?library=films&revision=1",
    )
    .await;
    assert_eq!(listed["decision"]["action"], "take", "{listed}");
    let index = listed["decision"]["offer"].as_u64().unwrap() as usize;
    let chosen = &listed["results"]["offers"][index];
    assert_eq!(chosen["release"], "rel-1", "{listed}");

    let (status, refused) = press(
        &fx,
        "movie-603",
        json!({"library": "films", "revision": 1, "season": 1}),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{refused}");
    let (status, refused) =
        press(&fx, "movie-603", json!({"library": "films", "revision": 2})).await;
    assert_eq!(status, StatusCode::CONFLICT, "{refused}");
    assert_eq!(refused["title"], "Library changed");
    assert_eq!((grabs(pool).await, decided(pool).await.len()), (0, 0));

    let running = acts_runtime(&fx.st);
    let (status, answer) =
        press(&fx, "movie-603", json!({"library": "films", "revision": 1})).await;
    running.stop().await;
    assert_eq!(status, StatusCode::OK, "{answer}");
    assert_eq!(answer["joined"], false);
    assert_eq!(answer["source"], "collected");
    let one = only(&answer);
    assert_eq!(one["candidates"], 2, "{answer}");
    let first = super::native_decision::history(pool, &listed["explanation"], "interactive").await;
    let second =
        super::native_decision::history(pool, &one["decision"]["explanation"], "automatic").await;
    assert_eq!(first, second);
    assert_eq!(one["decision"]["action"], "take");
    assert_eq!(
        one["decision"]["reason"]["code"],
        listed["decision"]["reason"]["code"]
    );
    assert_eq!(one["release"]["name"], chosen["name"]);
    assert_eq!(one["release"]["key"], "rel-1");
    assert_eq!(one["notSent"], Value::Null, "{answer}");
    assert_eq!(
        (
            one["grab"]["state"].as_str(),
            one["grab"]["client"].as_str()
        ),
        (Some("sent"), Some("qbittorrent")),
        "{answer}"
    );
    let act = one["grab"]["act"].as_i64().unwrap();
    // One add, of the chosen release, under the library's category.
    assert_eq!(adds(&fx.recorded), 1);
    assert_eq!(part(&fx.recorded, "category"), "movies");
    // The grab's own record, as its route writes it: the release its search accepted.
    let kept: (String, String, String) = sqlx::query_as(
        "SELECT g.release_key, g.verdict, a.actor FROM native_grabs g JOIN acts a ON a.id = g.act_id
         WHERE g.act_id = $1",
    )
    .bind(act)
    .fetch_one(pool)
    .await
    .unwrap();
    assert_eq!(
        kept,
        (
            "rel-1".to_string(),
            "accepted".to_string(),
            "user:owner@example.com".to_string()
        )
    );
    // Activity shows the grab under its title at once.
    let queue = get_ok(&fx.app, "/api/v1/activity/queue").await;
    assert!(
        queue["queue"]
            .as_array()
            .unwrap()
            .iter()
            .any(|r| r["id"] == format!("g-{act}")),
        "{queue}"
    );
    // The journal: who started it, the offers judged, the choice and its act.
    let events = decided(pool).await;
    assert_eq!(events.len(), 1, "{events:?}");
    let (actor, body) = &events[0];
    assert_eq!(actor, "user:owner@example.com");
    assert_eq!(
        (
            &body["candidates"],
            &body["action"],
            &body["act"],
            &body["release"]
        ),
        (
            &json!(2),
            &json!("take"),
            &json!(act),
            &json!("Fixture.Film.1999.1080p.WEB-DL.x265-GRP")
        ),
        "{body}"
    );
    fx.t.drop_db().await;
}

#[tokio::test]
async fn a_movie_s_automatic_direct_search_recovers_a_late_release_after_a_gap() {
    let Some(fx) = setup("backlog_late").await else {
        return;
    };
    let pool = &fx.t.pool;
    let (_, empty) = press(&fx, "movie-603", json!({"library":"films","revision":1})).await;
    assert_eq!(only(&empty)["candidates"], 0, "{empty}");
    assert!(only(&empty)["grab"].is_null());
    assert_eq!(adds(&fx.recorded), 0);
    sqlx::query(
        "INSERT INTO native_monitoring(library_id,kind,tmdb_id,monitored,set_by)
        VALUES ('films','movie',603,true,'owner')",
    )
    .execute(pool)
    .await
    .unwrap();
    feed_gap(&fx, "movies").await;
    let report = get_ok(&fx.app, "/api/v1/acquire/backlog?library=films").await;
    assert!(report["collectionGap"].is_string(), "{report}");
    assert_eq!(report["rows"][0]["lastSearch"]["queued"], false, "{report}");
    direct_offers(
        &fx,
        vec![
            offer(
                "late",
                "Fixture.Film.1999.1080p.WEB-DL.x265-GRP",
                Some(603),
                None,
            ),
            offer(
                "worse",
                "Fixture.Film.1999.720p.HDTV.x264-GRP",
                Some(603),
                None,
            ),
        ],
    );
    let running = acts_runtime(&fx.st);
    let (_, recovery) = press(
        &fx,
        "movie-603",
        json!({"library":"films","revision":1,"source":"direct"}),
    )
    .await;
    running.stop().await;
    let one = only(&recovery);
    assert_eq!(one["release"]["key"], "late", "{recovery}");
    assert!(one["release"]["score"].is_number(), "{recovery}");
    assert_eq!(one["decision"]["action"], "take");
    let journal = decided(pool).await;
    assert_eq!(journal.len(), 2);
    assert!(journal.iter().any(|(_, e)| e["source"] == "direct"
        && e["act"] == one["grab"]["act"]
        && e["explanation"] == one["decision"]["explanation"]));
    let report = get_ok(&fx.app, "/api/v1/acquire/backlog?library=films").await;
    let stored = &report["rows"][0]["lastSearch"];
    assert_eq!(stored["action"], one["decision"]["action"], "{report}");
    assert_eq!(stored["reason"], one["decision"]["reason"]["label"]);
    assert_eq!(stored["queued"], true);
    assert_eq!(adds(&fx.recorded), 1);
    fx.t.drop_db().await;
}

#[tokio::test]
async fn a_busy_history_store_cannot_block_a_grab_or_its_journal() {
    let Some(fx) = setup("native_busy_history").await else {
        return;
    };
    let pool = &fx.t.pool;
    found(
        &fx,
        vec![offer(
            "rel-1",
            "Fixture.Film.1999.1080p.WEB-DL.x265-GRP",
            Some(603),
            None,
        )],
    )
    .await;
    let mut lock = pool.begin().await.unwrap();
    sqlx::query("SELECT pg_advisory_xact_lock(hashtext('native_decisions'))")
        .execute(&mut *lock)
        .await
        .unwrap();
    let running = acts_runtime(&fx.st);
    let (status, answer) = tokio::time::timeout(
        Duration::from_secs(10),
        press(&fx, "movie-603", json!({"library":"films","revision":1})),
    )
    .await
    .unwrap();
    lock.rollback().await.unwrap();
    running.stop().await;
    assert_eq!(status, StatusCode::OK, "{answer}");
    let one = only(&answer);
    assert_eq!(one["grab"]["state"], "sent", "{answer}");
    assert_eq!(
        one["decision"]["explanation"]["unavailable"],
        "storageUnavailable"
    );
    assert_eq!((grabs(pool).await, decided(pool).await.len()), (1, 1));
    fx.t.drop_db().await;
}

#[tokio::test]
async fn settings_changed_while_enqueuing_cancel_the_private_send() {
    let Some(fx) = setup("native_grab_revision").await else {
        return;
    };
    let pool = &fx.t.pool;
    found(
        &fx,
        vec![offer(
            "rel-1",
            "Fixture.Film.1999.1080p.WEB-DL.x265-GRP",
            Some(603),
            None,
        )],
    )
    .await;
    let mut lock = pool.begin().await.unwrap();
    sqlx::query("LOCK TABLE acts IN SHARE MODE")
        .execute(&mut *lock)
        .await
        .unwrap();
    let edit = async {
        tokio::time::timeout(Duration::from_secs(6), async {
            loop {
                let waiting: bool = sqlx::query_scalar(
                    "SELECT EXISTS (SELECT FROM pg_locks
                    WHERE database=(SELECT oid FROM pg_database WHERE datname=current_database())
                      AND relation='acts'::regclass AND mode='RowExclusiveLock' AND NOT granted)",
                )
                .fetch_one(pool)
                .await
                .unwrap();
                if waiting {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .expect("the grab never reached the outbox");
        sqlx::query("UPDATE defined_libraries SET revision=revision+1 WHERE id='films'")
            .execute(&mut *lock)
            .await
            .unwrap();
        lock.commit().await.unwrap();
    };
    let ((), (status, answer)) = tokio::join!(
        edit,
        press(&fx, "movie-603", json!({"library":"films","revision":1}))
    );
    assert_eq!(status, StatusCode::OK, "{answer}");
    let one = only(&answer);
    assert_eq!(one["notSent"]["reason"], "Verdict out of date", "{answer}");
    assert_eq!(grabs(pool).await, 0);
    assert_eq!(
        sqlx::query_scalar::<_, i64>("SELECT count(*) FROM acts")
            .fetch_one(pool)
            .await
            .unwrap(),
        0
    );
    fx.t.drop_db().await;
}

/// A Native episode: the search of that one episode, its release taken and sent under the show
/// library's category. A season's wanted episodes (aired, without a file in the library) are
/// searched one at a time, each sent; the episode that has not aired is not searched, and the one
/// whose grab is open is held.
#[tokio::test]
async fn an_episode_and_a_season_s_wanted_episodes_are_taken_and_sent() {
    let Some(fx) = setup("native_auto_episodes").await else {
        return;
    };
    let pool = &fx.t.pool;
    found(
        &fx,
        vec![
            offer(
                "ep-1",
                "Breaking.Bad.S01E01.1080p.WEB-DL.x265-GRP",
                None,
                Some(SHOW_TVDB),
            ),
            offer(
                "ep-2",
                "Breaking.Bad.S01E02.1080p.WEB-DL.x265-GRP",
                None,
                Some(SHOW_TVDB),
            ),
        ],
    )
    .await;
    let running = acts_runtime(&fx.st);
    let (status, answer) = press(
        &fx,
        "show-1396",
        json!({"library": "series", "revision": 1, "season": 1, "episode": 2}),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{answer}");
    let one = only(&answer);
    assert_eq!((&one["season"], &one["episode"]), (&json!(1), &json!(2)));
    assert_eq!(one["decision"]["action"], "take", "{answer}");
    let history =
        super::native_decision::history(&fx.t.pool, &one["decision"]["explanation"], "automatic")
            .await;
    assert_eq!(history["decision"]["action"], "take");
    // The offer of the other episode is no candidate of this one.
    assert_eq!(one["candidates"], 1, "{answer}");
    assert_eq!(one["release"]["key"], "ep-2");
    assert_eq!(one["grab"]["state"], "sent", "{answer}");
    let second = one["grab"]["act"].as_i64().unwrap();
    assert_eq!(adds(&fx.recorded), 1);
    assert_eq!(part(&fx.recorded, "category"), "tv");

    // The season: episodes 1 and 2 aired and the library has no file of either.
    let (status, answer) = press(
        &fx,
        "show-1396",
        json!({"library": "series", "revision": 1, "season": 1}),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{answer}");
    let searches = answer["searches"].as_array().unwrap();
    let episodes: Vec<&Value> = searches.iter().map(|s| &s["episode"]).collect();
    assert_eq!(episodes, vec![&json!(1), &json!(2)], "{answer}");
    assert_eq!(searches[0]["release"]["key"], "ep-1", "{answer}");
    assert!(searches[0]["grab"]["act"].is_i64(), "{answer}");
    // Episode 2 was sent by the first press and its grab is open: it is held, and nothing is
    // searched, sent or journaled for it.
    assert_eq!(
        held(&searches[1]),
        (Some("Grab open"), Some(second)),
        "{answer}"
    );
    assert_eq!(searches[1]["decision"], Value::Null, "{answer}");
    acts_rest(pool).await;
    running.stop().await;
    assert_eq!((grabs(pool).await, adds(&fx.recorded)), (2, 2));
    assert_eq!(decided(pool).await.len(), 2);
    fx.t.drop_db().await;
}

/// The library the hold cases are read from: a Native movie library over the media server
/// section `s1`, which holds `Night Harbor` as one remux, `Kept Tide` as one WEB-DL (tagged `keep`
/// in its manager) and `Quiet Shore` with no file read.
pub(super) async fn linked(pool: &PgPool) {
    let mut definition = native("movie", "Linked", "movies-hd", "movies");
    definition["plexSource"] = json!({"source": "plex-a", "machine": "m1", "section": "1",
        "kind": "movie"});
    sqlx::raw_sql(
        "INSERT INTO titles (ext_key, kind, title, sort_title, tmdb_id, year) VALUES
           ('movie:tmdb:4242', 'movie', 'Night Harbor', 'night harbor', 4242, 2019),
           ('movie:tmdb:4343', 'movie', 'Quiet Shore', 'quiet shore', 4343, 2020),
           ('movie:tmdb:4444', 'movie', 'Kept Tide', 'kept tide', 4444, 2021);
         INSERT INTO engine_state (engine, kind) VALUES ('plex-a', 'plex');
         INSERT INTO libraries (id, name, kind, integration, section_key, machine_id)
           VALUES ('s1', 'Cinema', 'movie', 'plex-a', '1', 'm1');
         INSERT INTO title_server (server, rating_key, library_id, title_id)
           SELECT 'plex-a', tmdb_id::text, 's1', id FROM titles WHERE tmdb_id IN (4242, 4343, 4444);
         INSERT INTO copies (title_id, library_id, engine, engine_title_id, engine_file_id,
                             relative_path, release_name, name_source, size_bytes, parsed, held)
           SELECT id, 's1', 'plex-a', 1, 1,
                  'Night Harbor (2019)/Night.Harbor.2019.1080p.BluRay.REMUX.x265-GRP.mkv',
                  'Night.Harbor.2019.1080p.BluRay.REMUX.x265-GRP', 'scene', 8589934592, '{}', '{}'
           FROM titles WHERE tmdb_id = 4242;
         INSERT INTO copies (title_id, library_id, engine, engine_title_id, engine_file_id,
                             relative_path, release_name, name_source, size_bytes, parsed, held)
           SELECT id, 's1', 'plex-a', 3, 3,
                  'Kept Tide (2021)/Kept.Tide.2021.1080p.WEB-DL.x265-GRP.mkv',
                  'Kept.Tide.2021.1080p.WEB-DL.x265-GRP', 'scene', 8589934592, '{}', '{}'
           FROM titles WHERE tmdb_id = 4444;
         INSERT INTO title_engines (engine, engine_title_id, title_id, library_id, tags)
           SELECT 'radarr', 44, id, 's1', '{keep}' FROM titles WHERE tmdb_id = 4444;",
    )
    .execute(pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO defined_libraries (id, creation_key, definition) VALUES ('linked', 'linked', $1)",
    )
    .bind(definition)
    .execute(pool)
    .await
    .unwrap();
}

/// The built-in policy with a cutoff score for movies and a protection for the tag `keep`.
pub(super) fn finished_at_100(fx: &Fx) {
    let text = format!(
        "{}\n[[protections]]\nid = \"keep\"\nlabel = \"a title tagged keep is left as it is\"\nwhy = \"Kept as it was imported.\"\ntags = [\"keep\"]\n",
        BUILTIN.replacen(
            "id = \"movies-hd\"",
            "id = \"movies-hd\"\ncutoff_score = 100",
            1
        )
    );
    fx.st
        .policy
        .replace(ActivePolicy::from_text(&text, PolicySource::Builtin).unwrap());
}

/// A press that names no edition searches each edition chosen for the movie (#732), each for its
/// own releases; once one is on its way, a second press holds it and sends nothing twice.
#[tokio::test]
async fn a_press_searches_each_edition_chosen_for_the_movie() {
    let Some(fx) = setup("native_auto_editions").await else {
        return;
    };
    let pool = &fx.t.pool;
    let directors = "Fixture.Film.1999.Directors.Cut.1080p.WEB-DL.x265-GRP";
    sqlx::query(
        "INSERT INTO native_title_editions(library_id,tmdb_id,key,label,set_by)
         VALUES('films',603,'directors-cut','Director''s Cut','user:o'),
               ('films',603,'theatrical','Theatrical','user:o')",
    )
    .execute(pool)
    .await
    .unwrap();
    found(
        &fx,
        vec![
            offer("rel-1", WEB_DL, Some(603), None),
            offer("rel-2", directors, Some(603), None),
        ],
    )
    .await;
    let running = acts_runtime(&fx.st);
    let ask = json!({"library": "films", "revision": 1});
    let (status, answer) = press(&fx, "movie-603", ask.clone()).await;
    assert_eq!(status, StatusCode::OK, "{answer}");
    let results = |answer: &Value, of: fn(&Value) -> &Value| -> Vec<(String, String)> {
        let text = |v: &Value| v.as_str().unwrap_or_default().to_string();
        let searches = answer["searches"].as_array().unwrap();
        let one = |x: &Value| (text(&x["edition"]), text(of(x)));
        searches.iter().map(one).collect()
    };
    let row = |edition: &str, words: &str| (edition.to_string(), words.to_string());
    assert_eq!(
        results(&answer, |x| &x["release"]["name"]),
        [row("Director's Cut", directors), row("Theatrical", WEB_DL)],
        "{answer}"
    );
    let (_, again) = press(&fx, "movie-603", ask).await;
    let held: Vec<String> = results(&again, |x| &x["held"]["reason"])
        .into_iter()
        .map(|(_, why)| why)
        .collect();
    assert_eq!(held.len(), 2, "{again}");
    assert!(held.iter().all(|why| !why.is_empty()), "{again}");
    running.stop().await;
    assert_eq!((grabs(pool).await, adds(&fx.recorded)), (2, 2));
    fx.t.drop_db().await;
}

/// Every hold of the decision sends nothing and says why in the decision's words: no release, none
/// accepted, the first release's identity unconfirmed, the cutoff met, a protected file, a file the
/// library holds and did not read. Each is journaled with the hold.
#[tokio::test]
async fn each_hold_of_the_decision_sends_nothing_and_says_why() {
    let Some(fx) = setup("native_auto_holds").await else {
        return;
    };
    let pool = &fx.t.pool;
    linked(pool).await;
    finished_at_100(&fx);
    found(
        &fx,
        vec![
            offer(
                "refused",
                "Third.Film.1999.720p.HDTV.x264-GRP",
                Some(605),
                None,
            ),
            // A name without a year and no provider ID: the title is unconfirmed.
            offer("named", "Fourth.Film.1080p.WEB-DL.x265-GRP", None, None),
            offer(
                "repack",
                "Night.Harbor.2019.REPACK.1080p.BluRay.REMUX.x265-GRP",
                Some(4242),
                None,
            ),
            offer(
                "shore",
                "Quiet.Shore.2020.1080p.WEB-DL.x265-GRP",
                Some(4343),
                None,
            ),
            offer(
                "tide",
                "Kept.Tide.2021.1080p.BluRay.x265-GRP",
                Some(4444),
                None,
            ),
        ],
    )
    .await;
    let running = acts_runtime(&fx.st);
    for (title, library, code) in [
        ("movie-604", "films", "no_releases"),
        ("movie-605", "films", "none_accepted"),
        ("movie-606", "films", "identity"),
        ("movie-4242", "linked", "cutoff_met"),
        ("movie-4444", "linked", "protected"),
        ("movie-4343", "linked", "current_unknown"),
    ] {
        let (status, answer) = press(&fx, title, json!({"library": library, "revision": 1})).await;
        assert_eq!(status, StatusCode::OK, "{title}: {answer}");
        let one = only(&answer);
        assert_eq!(one["decision"]["action"], "hold", "{title}: {answer}");
        let reason = &one["decision"]["reason"];
        if code == "identity" {
            assert_eq!(reason["kind"], "identity", "{title}: {answer}");
            assert_eq!(one["release"]["key"], "named", "{title}: {answer}");
        } else {
            assert_eq!(reason["code"], code, "{title}: {answer}");
        }
        assert!(reason["label"].as_str().is_some_and(|l| !l.is_empty()));
        assert_eq!(
            (&one["grab"], &one["notSent"]),
            (&Value::Null, &Value::Null),
            "{title}: {answer}"
        );
    }
    running.stop().await;
    assert_eq!((grabs(pool).await, adds(&fx.recorded)), (0, 0));
    let events = decided(pool).await;
    assert_eq!(events.len(), 6);
    assert!(events.iter().all(|(_, b)| b["action"] == "hold"
        && b["act"].is_null()
        && b["reason"]["label"].is_string()));
    fx.t.drop_db().await;
}

/// The grab action starts read-only per download client: a release taken whose client is
/// read-only is not sent, and the answer says what it needs. With every client read-only, nothing
/// is searched.
#[tokio::test]
async fn a_read_only_client_is_sent_nothing_and_the_reason_is_shown() {
    let Some(fx) = setup("native_auto_read_only").await else {
        return;
    };
    let pool = &fx.t.pool;
    found(
        &fx,
        vec![offer(
            "rel-1",
            "Fixture.Film.1999.1080p.WEB-DL.x265-GRP",
            Some(603),
            None,
        )],
    )
    .await;
    access(&fx.st, pool, &fx.journal, "qbittorrent", Access::Read).await;
    let body = json!({"library": "films", "revision": 1});
    let (status, answer) = press(&fx, "movie-603", body.clone()).await;
    assert_eq!(status, StatusCode::OK, "{answer}");
    let one = only(&answer);
    assert_eq!(one["decision"]["action"], "take", "{answer}");
    assert_eq!(one["grab"], Value::Null, "{answer}");
    assert_eq!(
        one["notSent"]["reason"], "Needs write access to qBittorrent",
        "{answer}"
    );
    assert_eq!(
        decided(pool).await[0].1["not_sent"],
        "Needs write access to qBittorrent"
    );
    // Every client read-only: refused before anything is searched.
    access(&fx.st, pool, &fx.journal, "sabnzbd", Access::Read).await;
    let (status, refused) = press(&fx, "movie-603", body).await;
    assert_eq!(status, StatusCode::FORBIDDEN, "{refused}");
    assert_eq!(refused["code"], "singularr.not_allowed", "{refused}");
    assert_eq!((grabs(pool).await, adds(&fx.recorded)), (0, 0));
    assert_eq!(decided(pool).await.len(), 1);
    fx.t.drop_db().await;
}

/// One automatic search per title at a time: a second press while the first runs joins it and is
/// answered with the same grab. One add, one journal entry.
#[tokio::test]
async fn a_second_press_while_the_first_runs_joins_it() {
    let Some(fx) = setup("native_auto_join").await else {
        return;
    };
    let pool = &fx.t.pool;
    found(
        &fx,
        vec![offer(
            "rel-1",
            "Fixture.Film.1999.1080p.WEB-DL.x265-GRP",
            Some(603),
            None,
        )],
    )
    .await;
    // The add waits until it is let go: the first search waits for its send meanwhile.
    let arrived = Arc::new(Notify::new());
    let gate = Arc::new(Notify::new());
    {
        let (arrived, gate) = (arrived.clone(), gate.clone());
        fx.hooked.on(
            ADD,
            hook(async move {
                arrived.notify_one();
                gate.notified().await;
            }),
        );
    }
    let running = acts_runtime(&fx.st);
    let body = json!({"library": "films", "revision": 1});
    let first = {
        let (app, body) = (fx.app.clone(), body.clone());
        tokio::spawn(async move { press_as(&app, &OWNER, "movie-603", body).await })
    };
    tokio::time::timeout(Duration::from_secs(20), arrived.notified())
        .await
        .expect("the first search sends its grab");
    let second = {
        let (app, body) = (fx.app.clone(), body.clone());
        tokio::spawn(async move { press_as(&app, &OWNER, "movie-603", body).await })
    };
    // The second press joined the search that runs.
    for _ in 0..400 {
        if fx.st.native_searches.joined() > 0 {
            break;
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    assert_eq!(fx.st.native_searches.joined(), 1);
    gate.notify_one();
    let (status, a) = first.await.unwrap();
    assert_eq!(status, StatusCode::OK, "{a}");
    let (status, b) = second.await.unwrap();
    assert_eq!(status, StatusCode::OK, "{b}");
    running.stop().await;
    assert_eq!((&a["joined"], &b["joined"]), (&json!(false), &json!(true)));
    assert_eq!(only(&a)["grab"]["act"], only(&b)["grab"]["act"]);
    assert!(only(&a)["grab"]["act"].is_i64(), "{a}");
    assert_eq!((grabs(pool).await, adds(&fx.recorded)), (1, 1));
    assert_eq!(decided(pool).await.len(), 1);
    fx.t.drop_db().await;
}

/// A key starts an automatic search only with the grants the grab needs: without the `acquire`
/// grant, or with the area's reads alone, it is refused before anything is searched. A key granted
/// another client's grab searches, and a release whose client its grants leave out is not sent. A
/// key granted the client's grab sends it, and the journal names the key.
#[tokio::test]
async fn a_key_starts_an_automatic_search_only_with_the_grab_s_grant() {
    let Some(fx) = setup("native_auto_keys").await else {
        return;
    };
    let pool = &fx.t.pool;
    found(
        &fx,
        vec![offer(
            "rel-1",
            "Fixture.Film.1999.1080p.WEB-DL.x265-GRP",
            Some(603),
            None,
        )],
    )
    .await;
    let body = json!({"library": "films", "revision": 1});
    for grants in [
        vec![Grant::whole(Area::Library)],
        vec![Grant::only(Area::Acquire, &[])],
    ] {
        let (key, _) = granted(&fx.st, "Reader", grants).await;
        let (status, refused) = press_as(
            &fx.app,
            &[("authorization", key.as_str())],
            "movie-603",
            body.clone(),
        )
        .await;
        assert_eq!(status, StatusCode::FORBIDDEN, "{refused}");
        assert_eq!(refused["code"], "singularr.forbidden", "{refused}");
    }
    assert_eq!(decided(pool).await.len(), 0);
    let (usenet, _) = granted(
        &fx.st,
        "Usenet",
        vec![Grant::only(Area::Acquire, &[("sabnzbd", &["grab"])])],
    )
    .await;
    let (status, answer) = press_as(
        &fx.app,
        &[("authorization", usenet.as_str())],
        "movie-603",
        body.clone(),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{answer}");
    assert_eq!(only(&answer)["decision"]["action"], "take", "{answer}");
    assert_eq!(
        only(&answer)["notSent"]["reason"],
        "Not in this key's grants",
        "{answer}"
    );
    assert_eq!((grabs(pool).await, adds(&fx.recorded)), (0, 0));
    let (torrents, id) = granted(
        &fx.st,
        "Torrents",
        vec![Grant::only(Area::Acquire, &[("qbittorrent", &["grab"])])],
    )
    .await;
    let running = acts_runtime(&fx.st);
    let (status, answer) = press_as(
        &fx.app,
        &[("authorization", torrents.as_str())],
        "movie-603",
        body,
    )
    .await;
    running.stop().await;
    assert_eq!(status, StatusCode::OK, "{answer}");
    assert_eq!(only(&answer)["grab"]["state"], "sent", "{answer}");
    assert_eq!((grabs(pool).await, adds(&fx.recorded)), (1, 1));
    let events = decided(pool).await;
    assert_eq!(events.len(), 2);
    assert_eq!(events[1].0, format!("key:{id}:Torrents"));
    fx.t.drop_db().await;
}

/// The library, or its quality profile, changed while the search ran: the decision holds and
/// nothing is sent. The title is not in the catalog, so the search reads it from the metadata
/// provider after the library was checked, and the change comes meanwhile.
#[tokio::test]
async fn a_library_or_profile_changed_during_the_search_is_held() {
    let Some(fx) = setup("native_auto_changed").await else {
        return;
    };
    let pool = &fx.t.pool;
    for tmdb in [608, 609] {
        fx.recorded.answer(
            Method::Get,
            &format!("{TMDB}/movie/{tmdb}?append_to_response="),
            200,
            &fixture("tmdb_movie_603.json").replacen("\"id\": 603", &format!("\"id\": {tmdb}"), 1),
        );
    }
    found(
        &fx,
        vec![
            offer(
                "m-608",
                "The.Matrix.1999.1080p.WEB-DL.x265-GRP",
                Some(608),
                None,
            ),
            offer(
                "m-609",
                "The.Matrix.1999.1080p.BluRay.x265-GRP",
                Some(609),
                None,
            ),
        ],
    )
    .await;
    let running = acts_runtime(&fx.st);
    {
        let pool = pool.clone();
        fx.hooked.on(
            "/movie/608",
            hook(async move {
                sqlx::query(
                    "UPDATE defined_libraries SET revision = revision + 1 WHERE id = 'films'",
                )
                .execute(&pool)
                .await
                .unwrap();
            }),
        );
    }
    let (status, answer) =
        press(&fx, "movie-608", json!({"library": "films", "revision": 1})).await;
    assert_eq!(status, StatusCode::OK, "{answer}");
    let one = only(&answer);
    assert_eq!(one["decision"]["action"], "hold", "{answer}");
    assert_eq!(
        one["decision"]["reason"]["code"], "library_changed",
        "{answer}"
    );
    {
        let st = fx.st.clone();
        fx.hooked.on(
            "/movie/609",
            hook(async move {
                let other = format!("{BUILTIN}\n# Another version of the rules.\n");
                st.policy
                    .replace(ActivePolicy::from_text(&other, PolicySource::Builtin).unwrap());
            }),
        );
    }
    let (status, answer) =
        press(&fx, "movie-609", json!({"library": "films", "revision": 2})).await;
    running.stop().await;
    assert_eq!(status, StatusCode::OK, "{answer}");
    let one = only(&answer);
    assert_eq!(one["decision"]["action"], "hold", "{answer}");
    assert_eq!(
        one["decision"]["reason"]["code"], "profile_changed",
        "{answer}"
    );
    assert_eq!((grabs(pool).await, adds(&fx.recorded)), (0, 0));
    assert_eq!(decided(pool).await.len(), 2);
    fx.t.drop_db().await;
}

/// A torrent as qBittorrent lists it.
pub(super) fn torrent(hash: &str, tags: &str, state: &str) -> Value {
    json!({"hash": hash.to_lowercase(), "state": state, "name": "Fixture.Film", "tags": tags,
        "progress": 0.25})
}

/// What qBittorrent lists from now on: these torrents.
pub(super) fn lists(fx: &Fx, torrents: &[Value]) {
    fx.recorded.answer(
        Method::Get,
        "/api/v2/torrents/info",
        200,
        &json!(torrents).to_string(),
    );
}

/// An act's state.
async fn state_of(pool: &PgPool, act: i64) -> String {
    sqlx::query_scalar("SELECT state FROM acts WHERE id = $1")
        .bind(act)
        .fetch_one(pool)
        .await
        .unwrap()
}

/// The grab `act` confirmed as a read of qBittorrent confirms it: its torrent, carrying its mark,
/// is `hash`. The queued jobs of the acts run at once.
pub(super) async fn confirm(fx: &Fx, act: i64, hash: &str) {
    let mark: String = sqlx::query_scalar("SELECT mark FROM native_grabs WHERE act_id = $1")
        .bind(act)
        .fetch_one(&fx.t.pool)
        .await
        .unwrap();
    fx.recorded.answer(
        Method::Get,
        &format!("tag={mark}"),
        200,
        &json!([torrent(hash, &format!("singularr,{mark}"), "downloading")]).to_string(),
    );
    deliver_acts(&fx.st).await;
    assert_eq!(state_of(&fx.t.pool, act).await, "confirmed");
}

/// A grab sent and confirmed two days ago.
pub(super) async fn aged(pool: &PgPool, act: i64) {
    sqlx::query(
        "UPDATE acts SET created_at = now() - interval '2 days', sent_at = now() - interval '2 days',
                         settled_at = now() - interval '2 days'
         WHERE id = $1",
    )
    .bind(act)
    .execute(pool)
    .await
    .unwrap();
}

/// The import of a grab's download, in this state.
pub(super) async fn import_stands(pool: &PgPool, act: i64, state: &str) {
    sqlx::query(
        "INSERT INTO native_imports(grab_act_id,client,download_id,library_id,library_revision,kind,
             tmdb_id,title,season,episodes,edition,profile,release,protocol,state,closed_at)
         SELECT act_id,client,download_id,library_id,library_revision,kind,tmdb_id,title,season,
             episodes,edition,profile,release,protocol,$2,CASE WHEN $2<>'placing' THEN now() END
         FROM native_grabs WHERE act_id=$1
         ON CONFLICT(grab_act_id) DO UPDATE SET state=excluded.state,closed_at=excluded.closed_at,
             updated_at=now()",
    )
    .bind(act)
    .bind(state)
    .execute(pool)
    .await
    .unwrap();
}

/// Why a search was not made, and the act it names.
fn held(one: &Value) -> (Option<&str>, Option<i64>) {
    (one["held"]["reason"].as_str(), one["held"]["act"].as_i64())
}

/// A grab holds its movie while it is open, and once confirmed while its client lists its
/// download in any status, failed included, however long ago it was confirmed: a press then
/// searches, sends and journals nothing and says why, naming the act and its release. While the
/// client cannot be read the movie stays held. Once the client no longer lists the download, a
/// press searches and sends again.
#[tokio::test]
async fn a_grab_holds_its_movie_while_its_download_is_in_the_client() {
    let Some(fx) = setup("native_auto_held_movie").await else {
        return;
    };
    let pool = &fx.t.pool;
    found(
        &fx,
        vec![offer(
            "rel-1",
            "Fixture.Film.1999.1080p.WEB-DL.x265-GRP",
            Some(603),
            None,
        )],
    )
    .await;
    let body = json!({"library": "films", "revision": 1});
    let running = acts_runtime(&fx.st);
    let (status, answer) = press(&fx, "movie-603", body.clone()).await;
    running.stop().await;
    assert_eq!(status, StatusCode::OK, "{answer}");
    let first = only(&answer)["grab"]["act"].as_i64().unwrap();
    confirm(&fx, first, HASH_1).await;
    // Confirmed two days ago, its torrent still in qBittorrent; a better release found since.
    aged(pool, first).await;
    lists(&fx, &[torrent(HASH_1, "singularr", "downloading")]);
    found(
        &fx,
        vec![offer(
            "rel-2",
            "Fixture.Film.1999.1080p.BluRay.x265-GRP",
            Some(603),
            None,
        )],
    )
    .await;
    let (status, answer) = press(&fx, "movie-603", body.clone()).await;
    assert_eq!(status, StatusCode::OK, "{answer}");
    assert_eq!(adds(&fx.recorded), 1, "nothing more is sent: {answer}");
    let one = only(&answer);
    assert_eq!(
        held(one),
        (Some("Downloading in qBittorrent"), Some(first)),
        "{answer}"
    );
    // The hold names the download by its release, and where Activity's queue lists it.
    assert_eq!(
        (&one["held"]["release"], &one["held"]["stage"]),
        (&json!(WEB_DL), &json!("downloading")),
        "{answer}"
    );
    assert_eq!(
        (&one["decision"], &one["grab"]),
        (&Value::Null, &Value::Null),
        "{answer}"
    );
    // Failed in qBittorrent, the download still holds the movie, and the hold names it.
    lists(&fx, &[torrent(HASH_1, "singularr", "error")]);
    let (_, answer) = press(&fx, "movie-603", body.clone()).await;
    let one = only(&answer);
    assert_eq!(
        (held(one), &one["held"]["release"]),
        ((Some("Failed in qBittorrent"), Some(first)), &json!(WEB_DL)),
        "{answer}"
    );
    // qBittorrent cannot be read: a read that cannot tell decides nothing.
    fx.recorded
        .fail(Method::Get, "/api/v2/torrents/info", "connection refused");
    let (_, answer) = press(&fx, "movie-603", body.clone()).await;
    let one = only(&answer);
    assert_eq!(
        (held(one), &one["held"]["release"], &one["held"]["stage"]),
        (
            (Some("Couldn't read qBittorrent"), Some(first)),
            &json!(WEB_DL),
            &Value::Null
        ),
        "{answer}"
    );
    assert_eq!((adds(&fx.recorded), decided(pool).await.len()), (1, 1));
    // The download left qBittorrent: the movie is searched again and the better release sent.
    lists(&fx, &[]);
    let running = acts_runtime(&fx.st);
    let (_, answer) = press(&fx, "movie-603", body.clone()).await;
    assert_eq!(only(&answer)["release"]["key"], "rel-2", "{answer}");
    let second = only(&answer)["grab"]["act"].as_i64().unwrap();
    assert_ne!(second, first);
    // Its grab open, the movie is held again.
    let (_, answer) = press(&fx, "movie-603", body).await;
    running.stop().await;
    let one = only(&answer);
    assert_eq!(
        (held(one), &one["held"]["release"]),
        (
            (Some("Grab open"), Some(second)),
            &json!("Fixture.Film.1999.1080p.BluRay.x265-GRP")
        ),
        "{answer}"
    );
    assert_eq!((adds(&fx.recorded), decided(pool).await.len()), (2, 2));
    fx.t.drop_db().await;
}

/// A torrent seeds on after its import. Until the import has ended in the library, or while the
/// owner may still retry it, its download holds the movie. Then it does not: a better release is
/// searched for and sent, though qBittorrent still lists the first.
#[tokio::test]
async fn a_torrent_that_seeds_after_its_import_leaves_the_movie_free() {
    let Some(fx) = setup("native_auto_seeding").await else {
        return;
    };
    let pool = &fx.t.pool;
    let better = "Fixture.Film.1999.1080p.BluRay.x265-GRP";
    found(&fx, vec![offer("rel-1", WEB_DL, Some(603), None)]).await;
    let body = json!({"library": "films", "revision": 1});
    let running = acts_runtime(&fx.st);
    let (_, answer) = press(&fx, "movie-603", body.clone()).await;
    let first = only(&answer)["grab"]["act"].as_i64().unwrap();
    running.stop().await;
    confirm(&fx, first, HASH_1).await;
    aged(pool, first).await;
    lists(&fx, &[torrent(HASH_1, "singularr", "stalledUP")]);
    found(&fx, vec![offer("rel-2", better, Some(603), None)]).await;
    for state in ["placing", "cancelled"] {
        import_stands(pool, first, state).await;
        let (_, answer) = press(&fx, "movie-603", body.clone()).await;
        assert_eq!(held(only(&answer)).1, Some(first), "{state}: {answer}");
    }
    assert_eq!(adds(&fx.recorded), 1);
    import_stands(pool, first, "imported").await;
    let running = acts_runtime(&fx.st);
    let (_, answer) = press(&fx, "movie-603", body).await;
    running.stop().await;
    let one = only(&answer);
    assert_eq!(held(one), (None, None), "{answer}");
    assert_eq!(one["release"]["key"], "rel-2", "{answer}");
    assert_eq!(adds(&fx.recorded), 2);
    fx.t.drop_db().await;
}

/// A season leaves out the episodes a grab holds: one whose download qBittorrent lists (its grab
/// confirmed two days ago, a better release found since) and one whose grab is open. Each says
/// why with its act; nothing is searched, sent or journaled.
#[tokio::test]
async fn a_season_leaves_out_the_episodes_a_grab_holds() {
    let Some(fx) = setup("native_auto_held_season").await else {
        return;
    };
    let pool = &fx.t.pool;
    found(
        &fx,
        vec![
            offer(
                "ep-1",
                "Breaking.Bad.S01E01.1080p.WEB-DL.x265-GRP",
                None,
                Some(SHOW_TVDB),
            ),
            offer(
                "ep-2",
                "Breaking.Bad.S01E02.1080p.WEB-DL.x265-GRP",
                None,
                Some(SHOW_TVDB),
            ),
        ],
    )
    .await;
    let episode = |n: i32| json!({"library": "series", "revision": 1, "season": 1, "episode": n});
    let running = acts_runtime(&fx.st);
    let (_, answer) = press(&fx, "show-1396", episode(1)).await;
    running.stop().await;
    let first = only(&answer)["grab"]["act"].as_i64().unwrap();
    confirm(&fx, first, HASH_1).await;
    aged(pool, first).await;
    let running = acts_runtime(&fx.st);
    let (_, answer) = press(&fx, "show-1396", episode(2)).await;
    running.stop().await;
    let second = only(&answer)["grab"]["act"].as_i64().unwrap();
    assert_eq!(state_of(pool, second).await, "sent");
    lists(&fx, &[torrent(HASH_1, "singularr", "downloading")]);
    found(
        &fx,
        vec![offer(
            "ep-1-better",
            "Breaking.Bad.S01E01.1080p.BluRay.x265-GRP",
            None,
            Some(SHOW_TVDB),
        )],
    )
    .await;
    let (status, answer) = press(
        &fx,
        "show-1396",
        json!({"library": "series", "revision": 1, "season": 1}),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{answer}");
    assert_eq!(adds(&fx.recorded), 2, "nothing more is sent: {answer}");
    let searches = answer["searches"].as_array().unwrap();
    let seen: Vec<(Value, Option<&str>, Option<i64>)> = searches
        .iter()
        .map(|s| {
            let (reason, act) = held(s);
            (s["episode"].clone(), reason, act)
        })
        .collect();
    assert_eq!(
        seen,
        vec![
            (json!(1), Some("Downloading in qBittorrent"), Some(first)),
            (json!(2), Some("Grab open"), Some(second)),
        ],
        "{answer}"
    );
    assert_eq!(decided(pool).await.len(), 2);
    fx.t.drop_db().await;
}

/// A Native show library over the media server section `s2`, which holds `Breaking Bad` with a
/// file of its first episode.
async fn shows_linked(pool: &PgPool) {
    let mut definition = native("show", "Linked shows", "shows-hd", "tv");
    definition["plexSource"] = json!({"source": "plex-a", "machine": "m1", "section": "2",
        "kind": "show"});
    sqlx::raw_sql(
        "INSERT INTO engine_state (engine, kind) VALUES ('plex-a', 'plex');
         INSERT INTO libraries (id, name, kind, integration, section_key, machine_id)
           VALUES ('s2', 'Shows', 'show', 'plex-a', '2', 'm1');
         INSERT INTO title_server (server, rating_key, library_id, title_id)
           SELECT 'plex-a', '1396', 's2', id FROM titles WHERE ext_key = 'show:1396';
         INSERT INTO copies (title_id, library_id, engine, engine_title_id, engine_file_id,
                             season_number, episode_numbers, relative_path, release_name,
                             name_source, size_bytes, parsed, held)
           SELECT id, 's2', 'plex-a', 1, 1, 1, '{1}',
                  'Breaking Bad/Season 01/Breaking.Bad.S01E01.1080p.WEB-DL.x265-GRP.mkv',
                  'Breaking.Bad.S01E01.1080p.WEB-DL.x265-GRP', 'scene', 1073741824, '{}', '{}'
           FROM titles WHERE ext_key = 'show:1396';",
    )
    .execute(pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO defined_libraries (id, creation_key, definition)
         VALUES ('linked-series', 'linked-series', $1)",
    )
    .bind(definition)
    .execute(pool)
    .await
    .unwrap();
}

/// A season leaves out the episodes its library holds: the first with a file in the media server
/// section, the second of a show the section holds with no file of it read. Nothing is searched,
/// sent or journaled.
#[tokio::test]
async fn a_season_leaves_out_the_episodes_its_library_holds() {
    let Some(fx) = setup("native_auto_held_files").await else {
        return;
    };
    let pool = &fx.t.pool;
    shows_linked(pool).await;
    found(
        &fx,
        vec![
            offer(
                "ep-1",
                "Breaking.Bad.S01E01.1080p.BluRay.x265-GRP",
                None,
                Some(SHOW_TVDB),
            ),
            offer(
                "ep-2",
                "Breaking.Bad.S01E02.1080p.WEB-DL.x265-GRP",
                None,
                Some(SHOW_TVDB),
            ),
        ],
    )
    .await;
    let (status, answer) = press(
        &fx,
        "show-1396",
        json!({"library": "linked-series", "revision": 1, "season": 1}),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{answer}");
    assert_eq!(answer["searches"], json!([]), "{answer}");
    assert_eq!((adds(&fx.recorded), decided(pool).await.len()), (0, 0));
    fx.t.drop_db().await;
}

/// An episode of a season whose search fails (here the database refuses to keep its offers) is
/// reported with why, and the season goes on: the next episode is searched and sent. Nothing was
/// decided for the failed one, so the journal has only the other.
#[tokio::test]
async fn a_season_episode_that_fails_is_reported_and_the_rest_go_on() {
    let Some(fx) = setup("native_auto_episode_fails").await else {
        return;
    };
    let pool = &fx.t.pool;
    found(
        &fx,
        vec![
            offer(
                "ep-1",
                "Breaking.Bad.S01E01.1080p.WEB-DL.x265-GRP",
                None,
                Some(SHOW_TVDB),
            ),
            offer(
                "ep-2",
                "Breaking.Bad.S01E02.1080p.WEB-DL.x265-GRP",
                None,
                Some(SHOW_TVDB),
            ),
        ],
    )
    .await;
    sqlx::raw_sql(
        "CREATE FUNCTION fixture_refused() RETURNS trigger LANGUAGE plpgsql AS $$
         BEGIN
           IF NEW.scope = 's1e1' THEN
             RAISE EXCEPTION 'the fixture refuses this search';
           END IF;
           RETURN NEW;
         END $$;
         CREATE TRIGGER fixture_refused BEFORE INSERT ON native_search_offers
           FOR EACH ROW EXECUTE FUNCTION fixture_refused();",
    )
    .execute(pool)
    .await
    .unwrap();
    let running = acts_runtime(&fx.st);
    let (status, answer) = press(
        &fx,
        "show-1396",
        json!({"library": "series", "revision": 1, "season": 1}),
    )
    .await;
    // The season ends when its decisions are in. The second episode's
    // send can still be queued when the answer reaches us.
    acts_rest(pool).await;
    running.stop().await;
    assert_eq!(status, StatusCode::OK, "{answer}");
    assert_eq!(answer["state"], "done", "{answer}");
    let searches = answer["searches"].as_array().unwrap();
    assert_eq!(searches.len(), 2, "{answer}");
    assert_eq!(
        (
            &searches[0]["episode"],
            &searches[0]["decision"],
            &searches[0]["grab"]
        ),
        (&json!(1), &Value::Null, &Value::Null),
        "{answer}"
    );
    assert!(
        searches[0]["error"].as_str().is_some_and(|e| !e.is_empty()),
        "{answer}"
    );
    assert_eq!(searches[1]["episode"], 2, "{answer}");
    assert!(searches[1]["grab"]["act"].is_i64(), "{answer}");
    assert_eq!((grabs(pool).await, adds(&fx.recorded)), (1, 1));
    assert_eq!(decided(pool).await.len(), 1);
    fx.t.drop_db().await;
}

/// A press joins only a run of its own caller and source. Another caller's press, and the same
/// caller's from another source, each run on their own and meet the first at its grab: while that
/// grab is open, they search nothing and say why.
#[tokio::test]
async fn a_press_by_another_caller_or_from_another_source_runs_on_its_own() {
    let Some(fx) = setup("native_auto_own_runs").await else {
        return;
    };
    let pool = &fx.t.pool;
    found(
        &fx,
        vec![offer(
            "rel-1",
            "Fixture.Film.1999.1080p.WEB-DL.x265-GRP",
            Some(603),
            None,
        )],
    )
    .await;
    let (key, _) = granted(
        &fx.st,
        "Torrents",
        vec![Grant::only(Area::Acquire, &[("qbittorrent", &["grab"])])],
    )
    .await;
    // The add waits until it is let go: the first search's grab stays open meanwhile.
    let arrived = Arc::new(Notify::new());
    let gate = Arc::new(Notify::new());
    {
        let (arrived, gate) = (arrived.clone(), gate.clone());
        fx.hooked.on(
            ADD,
            hook(async move {
                arrived.notify_one();
                let _ = tokio::time::timeout(Duration::from_secs(20), gate.notified()).await;
            }),
        );
    }
    let running = acts_runtime(&fx.st);
    let body = json!({"library": "films", "revision": 1});
    let first = pressing(&fx.app, &OWNER, body.clone());
    tokio::time::timeout(Duration::from_secs(20), arrived.notified())
        .await
        .expect("the first search sends its grab");
    let other = pressing(&fx.app, &[("authorization", key.as_str())], body);
    let elsewhere = pressing(
        &fx.app,
        &OWNER,
        json!({"library": "films", "revision": 1, "source": "prowlarr"}),
    );
    for _ in 0..400 {
        if (other.is_finished() && elsewhere.is_finished()) || fx.st.native_searches.joined() > 0 {
            break;
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    gate.notify_one();
    let (_, a) = first.await.unwrap();
    let (b, c) = (other.await.unwrap(), elsewhere.await.unwrap());
    running.stop().await;
    assert_eq!(fx.st.native_searches.joined(), 0, "{a} {} {}", b.1, c.1);
    let act = only(&a)["grab"]["act"].as_i64().unwrap();
    for (status, answer) in [b, c] {
        assert_eq!(status, StatusCode::OK, "{answer}");
        assert_eq!(answer["joined"], false, "{answer}");
        assert_eq!(
            held(only(&answer)),
            (Some("Grab open"), Some(act)),
            "{answer}"
        );
    }
    assert_eq!((grabs(pool).await, adds(&fx.recorded)), (1, 1));
    assert_eq!(decided(pool).await.len(), 1);
    fx.t.drop_db().await;
}

/// A movie's cut is one scope however its edition is written: `Director's Cut` and
/// `directors-cut` are the one cut, which its one grab holds, in the automatic search and in the
/// grab of another release of the cut.
#[tokio::test]
async fn a_cut_is_one_scope_however_its_edition_is_written() {
    let Some(fx) = setup("native_auto_cut").await else {
        return;
    };
    found(
        &fx,
        vec![
            offer(
                "dc-1",
                "Fixture.Film.1999.Directors.Cut.1080p.WEB-DL.x265-GRP",
                Some(603),
                None,
            ),
            offer(
                "dc-2",
                "Fixture.Film.1999.Directors.Cut.1080p.HDTV.x265-GRP",
                Some(603),
                None,
            ),
        ],
    )
    .await;
    let running = acts_runtime(&fx.st);
    let (status, answer) = press(
        &fx,
        "movie-603",
        json!({"library": "films", "revision": 1, "edition": "Director's Cut"}),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{answer}");
    assert_eq!(only(&answer)["release"]["key"], "dc-1", "{answer}");
    let act = only(&answer)["grab"]["act"].as_i64().unwrap();
    let (_, answer) = press(
        &fx,
        "movie-603",
        json!({"library": "films", "revision": 1, "edition": "directors-cut"}),
    )
    .await;
    assert_eq!(adds(&fx.recorded), 1, "the cut is not sent twice: {answer}");
    assert_eq!(
        held(only(&answer)),
        (Some("Grab open"), Some(act)),
        "{answer}"
    );
    // The grab of the cut's other release, as the list shows it, waits for the open one.
    let listed = get_ok(
        &fx.app,
        "/api/v1/titles/movie-603/native-releases?library=films&revision=1&edition=directors-cut",
    )
    .await;
    let other = listed["results"]["offers"]
        .as_array()
        .unwrap()
        .iter()
        .find(|o| o["release"] == "dc-2")
        .cloned()
        .unwrap();
    let grab = json!({"library": "films", "revision": 1, "edition": "directors-cut",
        "source": other["connector"], "indexer": other["indexer"], "release": "dc-2"});
    let (status, _, refused) = call(
        &fx.app,
        "POST",
        "/api/v1/titles/movie-603/native-grab",
        &OWNER,
        Some(&grab.to_string()),
    )
    .await;
    running.stop().await;
    assert_eq!(status, StatusCode::CONFLICT, "{refused}");
    assert_eq!(
        (refused["code"].as_str(), refused["act"].as_i64()),
        (Some("singularr.busy"), Some(act)),
        "{refused}"
    );
    assert_eq!(adds(&fx.recorded), 1);
    fx.t.drop_db().await;
}

/// Prowlarr's indexers are asked as Prowlarr sets them. The interactive list asks those set for
/// interactive search, and its automatic choice takes an offer only of one also set for automatic
/// search. The automatic search asks those set for automatic search, never one set for
/// interactive search alone.
#[tokio::test]
async fn prowlarr_s_indexers_are_asked_as_prowlarr_sets_them() {
    let Some(fx) = setup("native_auto_prowlarr").await else {
        return;
    };
    let asked = |id: i64| {
        fx.recorded
            .calls_sent()
            .iter()
            .filter(|c| {
                c.url.contains("/api/v1/search") && c.url.contains(&format!("indexerIds={id}"))
            })
            .count()
    };
    let listed = get_ok(
        &fx.app,
        "/api/v1/titles/movie-603/native-releases?library=films&revision=1&source=prowlarr",
    )
    .await;
    assert_eq!((asked(1), asked(2), asked(3)), (1, 1, 0));
    assert_eq!(listed["decision"]["action"], "take", "{listed}");
    let index = listed["decision"]["offer"].as_u64().unwrap() as usize;
    assert_eq!(
        listed["results"]["offers"][index]["name"], "Fixture.Film.1999.1080p.HDTV.x265-GRP",
        "{listed}"
    );
    let running = acts_runtime(&fx.st);
    let (status, answer) = press(
        &fx,
        "movie-603",
        json!({"library": "films", "revision": 1, "source": "prowlarr"}),
    )
    .await;
    running.stop().await;
    assert_eq!(status, StatusCode::OK, "{answer}");
    assert_eq!((asked(1), asked(2), asked(3)), (2, 1, 1), "{answer}");
    let one = only(&answer);
    assert_eq!(
        (
            one["release"]["name"].as_str(),
            one["release"]["source"].as_str()
        ),
        (
            Some("Fixture.Film.1999.1080p.WEB-DL.x265-GRP"),
            Some("Automatic")
        ),
        "{answer}"
    );
    assert_eq!(one["grab"]["state"], "sent", "{answer}");
    assert_eq!(adds(&fx.recorded), 1);
    fx.t.drop_db().await;
}

/// A file the library gets while the search runs holds the choice: the decision reads what the
/// library holds once the search is done, not what it held when the search began.
#[tokio::test]
async fn a_file_that_arrives_during_the_search_holds_the_choice() {
    let Some(fx) = setup("native_auto_held_now").await else {
        return;
    };
    let pool = &fx.t.pool;
    linked(pool).await;
    {
        let pool = pool.clone();
        fx.hooked.on(
            "/api/v1/search",
            hook(async move {
                sqlx::raw_sql(
                    "INSERT INTO copies (title_id, library_id, engine, engine_title_id,
                                         engine_file_id, relative_path, release_name, name_source,
                                         size_bytes, parsed, held)
                     SELECT id, 's1', 'plex-a', 9, 9,
                            'Fixture Film (1999)/Fixture.Film.1999.720p.HDTV.x264-GRP.mkv',
                            'Fixture.Film.1999.720p.HDTV.x264-GRP', 'scene', 4294967296, '{}', '{}'
                     FROM titles WHERE ext_key = 'movie:603'",
                )
                .execute(&pool)
                .await
                .unwrap();
            }),
        );
    }
    let (status, answer) = press(
        &fx,
        "movie-603",
        json!({"library": "linked", "revision": 1, "source": "prowlarr"}),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{answer}");
    let one = only(&answer);
    assert_eq!(
        (
            &one["decision"]["action"],
            &one["decision"]["reason"]["code"]
        ),
        (&json!("hold"), &json!("current_changed")),
        "{answer}"
    );
    assert_eq!((grabs(pool).await, adds(&fx.recorded)), (0, 0));
    fx.t.drop_db().await;
}

/// What holds the scope is read again right before the send. An earlier grab's download had left
/// qBittorrent (two days after its grab), so the movie is searched; while the search runs,
/// qBittorrent lists that download again. The release taken is not sent: the result says why,
/// naming that act and its release, and nothing is added.
#[tokio::test]
async fn a_download_listed_again_during_the_search_holds_the_send() {
    let Some(fx) = setup("native_auto_held_send").await else {
        return;
    };
    let pool = &fx.t.pool;
    found(&fx, vec![offer("rel-1", WEB_DL, Some(603), None)]).await;
    let running = acts_runtime(&fx.st);
    let (status, answer) =
        press(&fx, "movie-603", json!({"library": "films", "revision": 1})).await;
    running.stop().await;
    assert_eq!(status, StatusCode::OK, "{answer}");
    let first = only(&answer)["grab"]["act"].as_i64().unwrap();
    confirm(&fx, first, HASH_1).await;
    aged(pool, first).await;
    lists(&fx, &[]);
    {
        let recorded = fx.recorded.clone();
        fx.hooked.on(
            "/api/v1/search",
            hook(async move {
                recorded.answer(
                    Method::Get,
                    "/api/v2/torrents/info",
                    200,
                    &json!([torrent(HASH_1, "singularr", "downloading")]).to_string(),
                );
            }),
        );
    }
    let (status, answer) = press(
        &fx,
        "movie-603",
        json!({"library": "films", "revision": 1, "source": "prowlarr"}),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{answer}");
    let one = only(&answer);
    assert_eq!(one["decision"]["action"], "take", "{answer}");
    assert_eq!(
        (
            one["notSent"]["reason"].as_str(),
            one["notSent"]["act"].as_i64(),
            &one["grab"]
        ),
        (
            Some("Downloading in qBittorrent"),
            Some(first),
            &Value::Null
        ),
        "{answer}"
    );
    assert_eq!((grabs(pool).await, adds(&fx.recorded)), (1, 1));
    assert_eq!(one["notSent"]["release"], WEB_DL, "{answer}");
    fx.t.drop_db().await;
}

/// One episode is searched only once it has aired, by the rule a season's episodes follow: an
/// episode with no air date yet is held as not aired, and nothing is searched, sent or journaled.
#[tokio::test]
async fn an_episode_not_aired_is_not_searched() {
    let Some(fx) = setup("native_auto_not_aired").await else {
        return;
    };
    let pool = &fx.t.pool;
    let (status, answer) = press(
        &fx,
        "show-1396",
        json!({"library": "series", "revision": 1, "season": 1, "episode": 3, "source": "prowlarr"}),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{answer}");
    let one = only(&answer);
    assert_eq!(held(one), (Some("Not aired"), None), "{answer}");
    assert_eq!(
        (&one["decision"], &one["release"], &one["held"]["release"]),
        (&Value::Null, &Value::Null, &Value::Null),
        "{answer}"
    );
    let searched = fx
        .recorded
        .calls_sent()
        .iter()
        .filter(|c| c.url.contains("/api/v1/search"))
        .count();
    assert_eq!(searched, 0);
    assert_eq!(
        (
            grabs(pool).await,
            adds(&fx.recorded),
            decided(pool).await.len()
        ),
        (0, 0, 0)
    );
    fx.t.drop_db().await;
}

/// The title page and a press agree on an episode's air day (GitHub #12): the season's record
/// reads an episode that airs today `unaired`, and a press of it holds as Not aired with nothing
/// searched; one that aired two days ago reads `missing`, and a press of it searches.
#[tokio::test]
async fn the_season_record_and_a_press_agree_on_an_episode_s_air_day() {
    let Some(fx) = setup("native_auto_air_day").await else {
        return;
    };
    let day = |n: i64| (chrono::Utc::now().date_naive() - chrono::Duration::days(n)).to_string();
    fx.recorded.answer(
        Method::Get,
        &format!("{TMDB}/tv/1396/season/2"),
        200,
        &json!({"id": 3573, "season_number": 2, "name": "Season 2", "episodes": [
            {"id": 62092, "episode_number": 1, "name": "Aired", "air_date": day(2)},
            {"id": 62093, "episode_number": 2, "name": "Today", "air_date": day(0)}]})
        .to_string(),
    );
    let (status, _, season) = call(
        &fx.app,
        "GET",
        "/api/v1/metadata/shows/1396/seasons/2",
        &OWNER,
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{season}");
    let states: Vec<&str> = season["episodes"]
        .as_array()
        .unwrap()
        .iter()
        .map(|e| e["state"].as_str().unwrap())
        .collect();
    assert_eq!(states, ["missing", "unaired"], "{season}");
    // Early arrival changes inventory but never advances the air date.
    shows_linked(&fx.t.pool).await;
    sqlx::query("UPDATE copies SET season_number=2, episode_numbers='{2}' WHERE engine='plex-a'")
        .execute(&fx.t.pool)
        .await
        .unwrap();
    let (status, _, early) = call(
        &fx.app,
        "GET",
        "/api/v1/metadata/shows/1396/seasons/2",
        &OWNER,
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{early}");
    assert_eq!(early["episodes"][1]["state"], "unaired", "{early}");
    assert!(early["episodes"][1]["file"].is_object(), "{early}");
    assert_eq!(early["have"], 1);
    let searched = |fx: &Fx| {
        fx.recorded
            .calls_sent()
            .iter()
            .filter(|c| c.url.contains("/api/v1/search"))
            .count()
    };
    let ask = |episode: i32| {
        json!({"library": "series", "revision": 1, "season": 2, "episode": episode,
               "source": "prowlarr"})
    };
    let (status, answer) = press(&fx, "show-1396", ask(2)).await;
    assert_eq!(status, StatusCode::OK, "{answer}");
    assert_eq!(held(only(&answer)), (Some("Not aired"), None), "{answer}");
    assert_eq!(searched(&fx), 0, "{answer}");
    let (status, answer) = press(&fx, "show-1396", ask(1)).await;
    assert_eq!(status, StatusCode::OK, "{answer}");
    assert_eq!(only(&answer)["held"], Value::Null, "{answer}");
    assert!(searched(&fx) > 0, "{answer}");
    fx.t.drop_db().await;
}

/// A press answers at once (202) with its run, which only its caller reads, under its own title,
/// until it ends. A season's run shows each episode's result as soon as it is decided.
#[tokio::test]
async fn a_press_answers_with_its_run_and_its_caller_follows_it() {
    let Some(fx) = setup("native_auto_runs").await else {
        return;
    };
    found(
        &fx,
        vec![offer(
            "rel-1",
            "Fixture.Film.1999.1080p.WEB-DL.x265-GRP",
            Some(603),
            None,
        )],
    )
    .await;
    let running = acts_runtime(&fx.st);
    let at = |title: &str, run: u64| format!("/api/v1/titles/{title}/native-search/{run}");
    let start = |title: &str, body: Value| {
        let path = format!("/api/v1/titles/{title}/native-search");
        let app = fx.app.clone();
        async move { call(&app, "POST", &path, &OWNER, Some(&body.to_string())).await }
    };
    let (status, _, started) = start("movie-603", json!({"library": "films", "revision": 1})).await;
    assert_eq!(status, StatusCode::ACCEPTED, "{started}");
    assert_eq!(
        (&started["title"], &started["joined"]),
        (&json!("movie-603"), &json!(false)),
        "{started}"
    );
    let run = started["run"].as_u64().unwrap();
    let (key, _) = granted(
        &fx.st,
        "Torrents",
        vec![Grant::only(Area::Acquire, &[("qbittorrent", &["grab"])])],
    )
    .await;
    let bearer = [("authorization", key.as_str())];
    for (headers, path) in [
        (&bearer[..], at("movie-603", run)),
        (&OWNER[..], at("movie-604", run)),
        (&OWNER[..], at("movie-603", run + 1000)),
    ] {
        let (status, _, body) = call(&fx.app, "GET", &path, headers, None).await;
        assert_eq!(status, StatusCode::NOT_FOUND, "{path}: {body}");
    }
    let ended = follow(&fx.app, &OWNER, "movie-603", run).await;
    assert_eq!(ended["state"], "done", "{ended}");
    assert_eq!(only(&ended)["grab"]["state"], "sent", "{ended}");
    // A season through Prowlarr: the run is read while its second episode is searched.
    let arrived = Arc::new(Notify::new());
    let gate = Arc::new(Notify::new());
    {
        let (arrived, gate) = (arrived.clone(), gate.clone());
        fx.hooked.on(
            "S01E02",
            hook(async move {
                arrived.notify_one();
                let _ = tokio::time::timeout(Duration::from_secs(20), gate.notified()).await;
            }),
        );
    }
    let (status, _, started) = start(
        "show-1396",
        json!({"library": "series", "revision": 1, "season": 1, "source": "prowlarr"}),
    )
    .await;
    assert_eq!(status, StatusCode::ACCEPTED, "{started}");
    let run = started["run"].as_u64().unwrap();
    tokio::time::timeout(Duration::from_secs(20), arrived.notified())
        .await
        .expect("the second episode is searched");
    let (status, _, now) = call(&fx.app, "GET", &at("show-1396", run), &OWNER, None).await;
    gate.notify_one();
    assert_eq!(status, StatusCode::OK, "{now}");
    assert_eq!(
        (&now["state"], &now["episodes"]),
        (&json!("running"), &json!([1, 2])),
        "{now}"
    );
    let searches = now["searches"].as_array().unwrap();
    assert_eq!(searches.len(), 1, "{now}");
    assert_eq!(
        (&searches[0]["episode"], &searches[0]["decision"]["action"]),
        (&json!(1), &json!("take")),
        "{now}"
    );
    let ended = follow(&fx.app, &OWNER, "show-1396", run).await;
    // Count the season's sends only after the worker has delivered them.
    acts_rest(&fx.t.pool).await;
    running.stop().await;
    assert_eq!(ended["state"], "done", "{ended}");
    assert_eq!(ended["searches"].as_array().unwrap().len(), 2, "{ended}");
    assert_eq!(adds(&fx.recorded), 3);
    fx.t.drop_db().await;
}

/// The automatic search compares a release with the file Plex lists for the title (GitHub #20,
/// "Read the files Plex holds"): a library over a section of the recorded Plex server, read by a
/// real pass. The movie whose file Plex lists at the cutoff holds with the cutoff met; the movie
/// Plex lists with no part holds with its current file unknown. Nothing is sent.
#[tokio::test]
async fn the_automatic_search_reads_the_file_plex_lists() {
    let Some(fx) = setup("native_auto_plex_files").await else {
        return;
    };
    let pool = &fx.t.pool;
    let mut definition = native("movie", "Plexed", "movies-hd", "movies");
    definition["plexSource"] = json!({"source": "plex", "machine": "0123456789abcdef",
        "section": "1", "kind": "movie"});
    sqlx::query(
        "INSERT INTO defined_libraries (id, creation_key, definition) VALUES ('plexed', 'plexed', $1)",
    )
    .bind(definition)
    .execute(pool)
    .await
    .unwrap();
    sqlx::query("INSERT INTO engine_state (engine, kind) VALUES ('plex', 'plex')")
        .execute(pool)
        .await
        .unwrap();
    let plex = Recorded::new();
    super::native_plex_files::record_plex(&plex);
    let server = super::native_plex_files::plex_server(&plex);
    super::native_plex_files::plex_pass(pool, &server, true)
        .await
        .unwrap();
    let text = BUILTIN.replacen(
        "id = \"movies-hd\"",
        "id = \"movies-hd\"\ncutoff_score = 100",
        1,
    );
    fx.st
        .policy
        .replace(ActivePolicy::from_text(&text, PolicySource::Builtin).unwrap());
    found(
        &fx,
        vec![
            // As good as the file Plex lists, which meets the cutoff: not taken.
            offer(
                "film",
                "Fixture.Film.1999.1080p.WEB-DL.x265-OTHER",
                Some(603),
                None,
            ),
            offer(
                "third",
                "Fixture.Third.2003.1080p.WEB-DL.x265-GRP",
                Some(606),
                None,
            ),
        ],
    )
    .await;
    let running = acts_runtime(&fx.st);
    for (title, code) in [
        ("movie-603", "cutoff_met"),
        ("movie-606", "current_unknown"),
    ] {
        let (status, answer) = press(&fx, title, json!({"library": "plexed", "revision": 1})).await;
        assert_eq!(status, StatusCode::OK, "{title}: {answer}");
        let one = only(&answer);
        assert_eq!(
            (
                &one["decision"]["action"],
                &one["decision"]["reason"]["code"]
            ),
            (&json!("hold"), &json!(code)),
            "{title}: {answer}"
        );
    }
    running.stop().await;
    assert_eq!((grabs(pool).await, adds(&fx.recorded)), (0, 0));
    fx.t.drop_db().await;
}

/// Discovery runs without a listener and the HTTP adapter preserves the same evidence.
#[tokio::test]
async fn discovery_is_the_same_operation_without_a_router() {
    use singularr::acquire::eligibility::Block;
    use singularr::core::auth::Caller;
    use singularr::workflows::search::{Discovery, Search, interactive};
    let Some(fx) = setup("native_application_search").await else {
        return;
    };
    found(&fx, vec![offer("rel-1", WEB_DL, Some(603), None)]).await;
    let owner = Caller::Owner {
        email: OWNER[0].1.into(),
    };
    let denied = Caller::Key {
        id: 42,
        name: "Restricted".into(),
        grants: vec![Grant::only(Area::Library, &[])],
    };
    let query = |revision| Search {
        title: "movie-603".into(),
        library: "films".into(),
        revision,
        source: None,
        season: None,
        episode: None,
        edition: None,
    };
    assert!(matches!(
        interactive(&fx.st, &denied, query(1)).await,
        Err(singularr::core::error::AppError::Forbidden(_))
    ));
    assert!(matches!(
        interactive(&fx.st, &owner, query(2)).await.unwrap(),
        Discovery::Ineligible(Block::Changed)
    ));
    let Discovery::Found(direct) = interactive(&fx.st, &owner, query(1)).await.unwrap() else {
        panic!("expected a movie search");
    };
    let direct = serde_json::to_value(direct).unwrap();
    assert_eq!(direct["decision"]["action"], "take");
    let routed = get_ok(
        &fx.app,
        "/api/v1/titles/movie-603/native-releases?library=films&revision=1",
    )
    .await;
    assert_eq!(direct, routed);
    assert_eq!(grabs(&fx.t.pool).await, 0);
    assert!(decided(&fx.t.pool).await.is_empty());
    fx.t.drop_db().await;
}

/// Cancel after admission and before metadata returns. A later search can still
/// use every slot, and cancellation cannot turn a preview into a submission.
#[tokio::test]
async fn cancelled_previews_give_their_slots_back() {
    use singularr::core::auth::Caller;
    use singularr::workflows::search::{Discovery, Search, interactive};
    let Some(fx) = setup("native_search_cancelled").await else {
        return;
    };
    let owner = Caller::Owner {
        email: OWNER[0].1.into(),
    };
    let query = |tmdb| Search {
        title: format!("movie-{tmdb}"),
        library: "films".into(),
        revision: 1,
        source: None,
        season: None,
        episode: None,
        edition: None,
    };
    // More interruptions than there are slots. The recorded transport signals
    // that each permit has actually been taken before we drop the future.
    for tmdb in 6010..6014 {
        let (started, waiting) = tokio::sync::oneshot::channel();
        fx.hooked.on(
            &format!("/movie/{tmdb}"),
            hook(async move {
                let _ = started.send(());
                std::future::pending::<()>().await;
            }),
        );
        tokio::select! {
            reached = waiting => reached.unwrap(),
            _ = interactive(&fx.st, &owner, query(tmdb)) => panic!("preview did not reach the provider"),
            _ = tokio::time::sleep(Duration::from_secs(20)) => panic!("provider wait timed out"),
        }
    }
    assert!(matches!(
        interactive(&fx.st, &owner, query(603)).await.unwrap(),
        Discovery::Found(_)
    ));
    assert_eq!(grabs(&fx.t.pool).await, 0);
    fx.t.drop_db().await;
}

#[tokio::test]
async fn an_episode_override_during_discovery_cancels_only_that_new_grab() {
    let Some(fx) = setup("native_episode_override").await else {
        return;
    };
    found(
        &fx,
        vec![
            offer(
                "saved-1",
                "Breaking.Bad.S01E01.1080p.WEB-DL.x265-GRP",
                None,
                Some(SHOW_TVDB),
            ),
            offer(
                "saved-2",
                "Breaking.Bad.S01E02.1080p.WEB-DL.x265-GRP",
                None,
                Some(SHOW_TVDB),
            ),
        ],
    )
    .await;
    let pool = fx.t.pool.clone();
    sqlx::query(
        "INSERT INTO native_monitoring(library_id,kind,tmdb_id,monitored,set_by)
        VALUES('series','show',1396,true,'owner')",
    )
    .execute(&pool)
    .await
    .unwrap();
    let mut season: Value = serde_json::from_str(&fixture("tmdb_tv_1396_season_1.json")).unwrap();
    season["episodes"][0]["id"] = json!(60101);
    fx.recorded.answer(
        Method::Get,
        &format!("{TMDB}/tv/1396/season/1"),
        200,
        &season.to_string(),
    );
    fx.hooked.on("/tv/1396/season/1",hook(async move{
        sqlx::query("INSERT INTO native_monitoring(library_id,kind,tmdb_id,season,episode,episode_tmdb_id,monitored,set_by)
            VALUES('series','show',1396,1,1,60101,false,'owner')").execute(&pool).await.unwrap();
    }));
    let run = acts_runtime(&fx.st);
    let (status, result) = press(
        &fx,
        "show-1396",
        json!({"library":"series","revision":1,"season":1,"episode":1}),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{result}");
    assert_eq!(
        only(&result)["notSent"]["reason"],
        "Monitoring changed",
        "{result}"
    );
    assert_eq!(grabs(&fx.t.pool).await, 0);
    let (_, neighbor) = press(
        &fx,
        "show-1396",
        json!({"library":"series","revision":1,"season":1,"episode":2}),
    )
    .await;
    assert_eq!(only(&neighbor)["decision"]["action"], "take", "{neighbor}");
    assert_eq!(adds(&fx.recorded), 1);
    run.stop().await;
    fx.t.drop_db().await;
}

#[tokio::test]
async fn a_season_cannot_turn_removed_choices_into_one_off_presses() {
    let Some(fx) = setup("removed_choice").await else {
        return;
    };
    let pool = fx.t.pool.clone();
    sqlx::query("INSERT INTO native_monitoring(library_id,kind,tmdb_id,season,episode,episode_tmdb_id,monitored,set_by)
      VALUES('series','show',1396,1,1,60101,true,'owner'),('series','show',1396,1,2,60102,false,'owner')")
        .execute(&pool).await.unwrap();
    found(
        &fx,
        vec![
            offer(
                "wanted",
                "Breaking.Bad.S01E01.1080p.WEB-DL.x265-GRP",
                None,
                Some(SHOW_TVDB),
            ),
            offer(
                "off",
                "Breaking.Bad.S01E02.1080p.WEB-DL.x265-GRP",
                None,
                Some(SHOW_TVDB),
            ),
        ],
    )
    .await;
    fx.hooked.on(
        "/tv/1396/season/1",
        hook(async move {
            sqlx::query("DELETE FROM native_monitoring WHERE tmdb_id=1396")
                .execute(&pool)
                .await
                .unwrap();
        }),
    );
    let run = acts_runtime(&fx.st);
    let (_, answer) = press(
        &fx,
        "show-1396",
        json!({"library":"series","revision":1,"season":1}),
    )
    .await;
    run.stop().await;
    assert_eq!(
        answer["searches"][0]["notSent"]["reason"], "Monitoring changed",
        "{answer}"
    );
    assert_eq!(
        answer["searches"][1]["held"]["reason"], "Monitoring off",
        "{answer}"
    );
    assert_eq!((grabs(&fx.t.pool).await, adds(&fx.recorded)), (0, 0));
    fx.t.drop_db().await;
}

#[tokio::test]
async fn an_episode_with_stale_or_cross_show_evidence_is_never_sent() {
    let Some(fx) = setup("unsafe_episode").await else {
        return;
    };
    found(
        &fx,
        vec![offer(
            "wanted",
            "Breaking.Bad.S01E01.1080p.WEB-DL.x265-GRP",
            None,
            Some(SHOW_TVDB),
        )],
    )
    .await;
    let run = acts_runtime(&fx.st);
    let path = format!("{TMDB}/tv/1396/season/1");
    for case in ["show_id", "season_number", "episode_number", "stale"] {
        let mut raw: Value = serde_json::from_str(&fixture("tmdb_tv_1396_season_1.json")).unwrap();
        if case == "episode_number" {
            raw["episodes"][1][case] = json!(1);
        } else if case != "stale" {
            raw["episodes"][0][case] = json!(800);
        }
        let records = fx.st.metadata.records(&fx.t.pool);
        let key = singularr::metadata::records::localized(
            &singularr::metadata::records::season_path(1396, 1),
            &records.language,
        );
        singularr::metadata::store::put(&fx.t.pool, &key, Some(&raw))
            .await
            .unwrap();
        if case == "stale" {
            sqlx::query(
                "UPDATE metadata_cache SET fetched_at=now()-interval '12 days' WHERE key=$1",
            )
            .bind(key)
            .execute(&fx.t.pool)
            .await
            .unwrap();
            fx.recorded.answer(Method::Get, &path, 503, "{}");
        }
        let (_, answer) = press(
            &fx,
            "show-1396",
            json!({"library":"series","revision":1,"season":1,"episode":1}),
        )
        .await;
        assert!(
            answer["error"].is_string() || only(&answer)["error"].is_string(),
            "{case} {answer}"
        );
        assert_eq!((grabs(&fx.t.pool).await, adds(&fx.recorded)), (0, 0));
    }
    run.stop().await;
    fx.t.drop_db().await;
}

async fn feed_gap(fx: &Fx, account: &str) {
    let pool = &fx.t.pool;
    inbox::configure(
        pool,
        &fx.feed,
        inbox::CollectorSettings {
            mode: "recent".into(),
            account: account.into(),
            daily_limit: 120,
            hourly_limit: None,
            manual_reserve: 5,
            interval_minutes: 30,
            revision: 0,
        },
    )
    .await
    .unwrap();
    sqlx::query(
        "UPDATE release_collectors SET gap_at=now()-interval '2 hours' WHERE source_id::text=$1",
    )
    .bind(&fx.feed)
    .execute(pool)
    .await
    .unwrap();
}

#[tokio::test]
async fn a_season_recovers_a_feed_gap_once_and_respects_the_off_neighbor() {
    let Some(fx) = setup("series_gap").await else {
        return;
    };
    sqlx::query("INSERT INTO native_monitoring(library_id,kind,tmdb_id,season,episode,episode_tmdb_id,monitored,set_by)
      VALUES('series','show',1396,1,1,60101,true,'owner'),('series','show',1396,1,2,60102,false,'owner')")
        .execute(&fx.t.pool).await.unwrap();
    feed_gap(&fx, "series").await;
    direct_offers(
        &fx,
        vec![
            offer(
                "wanted",
                "Breaking.Bad.S01E01.1080p.WEB-DL.x265-GRP",
                None,
                Some(SHOW_TVDB),
            ),
            offer(
                "off",
                "Breaking.Bad.S01E02.1080p.WEB-DL.x265-GRP",
                None,
                Some(SHOW_TVDB),
            ),
        ],
    );
    let run = acts_runtime(&fx.st);
    for _ in 0..2 {
        let (_, result) = press(
            &fx,
            "show-1396",
            json!({"library":"series","revision":1,"season":1,"source":"direct"}),
        )
        .await;
        assert_eq!(
            result["searches"][1]["held"]["reason"], "Monitoring off",
            "{result}"
        );
    }
    run.stop().await;
    let saved = decided(&fx.t.pool).await;
    assert_eq!(saved.len(), 1, "{saved:?}");
    assert_eq!(saved[0].1["episodes"], json!([1]));
    assert_eq!(saved[0].1["action"], "take");
    assert_eq!((grabs(&fx.t.pool).await, adds(&fx.recorded)), (1, 1));
    fx.t.drop_db().await;
}

#[tokio::test]
async fn an_episode_checks_the_show_first_learned_during_discovery() {
    for consistent in [false, true] {
        let Some(fx) = setup("summary_on_miss").await else {
            return;
        };
        sqlx::query("DELETE FROM titles WHERE tmdb_id=1396")
            .execute(&fx.t.pool)
            .await
            .unwrap();
        let mut title: Value = serde_json::from_str(&fixture("tmdb_tv_1396.json")).unwrap();
        if consistent {
            title["seasons"][1]["episode_count"] = json!(3);
        }
        fx.recorded.answer(
            Method::Get,
            &format!("{TMDB}/tv/1396"),
            200,
            &title.to_string(),
        );
        found(
            &fx,
            vec![offer(
                "one",
                "Breaking.Bad.S01E01.1080p.WEB-DL.x265-GRP",
                None,
                Some(SHOW_TVDB),
            )],
        )
        .await;
        let run = acts_runtime(&fx.st);
        let (_, answer) = press(
            &fx,
            "show-1396",
            json!({"library":"series","revision":1,"season":1,"episode":1}),
        )
        .await;
        run.stop().await;
        assert_eq!(only(&answer)["decision"]["action"], "take", "{answer}");
        assert_eq!(
            (grabs(&fx.t.pool).await, adds(&fx.recorded)),
            (i64::from(consistent), usize::from(consistent)),
            "{answer}"
        );
        fx.t.drop_db().await;
    }
}
