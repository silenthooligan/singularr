//! Bazarr 1.6: languages, scores and sources, and the subtitles it fetched. Its work is its
//! sources: with none switched on it looks nowhere, whatever its schedule says.
use crate::{PAUSE_WORK, Service, key};
use serde::Deserialize;
use singularr_sdk::http::{Body, Calls, HttpProfile, Method};
use singularr_sdk::kinds::{EngineError, EngineInfo};
use singularr_sdk::manifest::{Action, Group, Kind, Manifest, Maturity};
use singularr_sdk::upkeep::{
    Pausable, SubtitlePlan, SubtitleProfile, SubtitleScope, SubtitleWish, Upkeep, UpkeepAct,
    UpkeepKind, UpkeepPlan, Work,
};
use singularr_sdk::{Value, async_trait};
use std::collections::HashMap;

pub const MANIFEST: Manifest = Manifest {
    type_id: "bazarr",
    name: "Bazarr",
    label: "Bazarr",
    kinds: &[Kind::Upkeep],
    group: Group::Upkeep,
    role: "subtitles",
    description: "Subtitles for the libraries of Radarr and Sonarr",
    reads: &[
        "Languages and scores",
        "Subtitles still missing",
        "Subtitles it fetched lately",
    ],
    env_prefixes: &["BAZARR"],
    secret: key(false, "In Bazarr: Settings, General, Security"),
    takes_user: false,
    web_url: false,
    default_address: "http://bazarr:6767",
    max_instances: Some(1),
    actions: &[Action {
        id: PAUSE_WORK,
        label: "Turn its subtitle sources off and on",
    }],
    passes: &[],
    counts: &[],
    maturity: Maturity::Stable,
    http: HttpProfile::DEFAULT,
};

const STATUS: &str = "/api/system/status";
const SETTINGS: &str = "/api/system/settings";
const PROFILES: &str = "/api/system/languages/profiles";
const MOVIES: &str = "/api/movies";
const SERIES: &str = "/api/series";
const BADGES: &str = "/api/badges";
const MOVIE_HISTORY: &str = "/api/movies/history";
const EPISODE_HISTORY: &str = "/api/episodes/history";

pub const PATHS: &[&str] = &[
    STATUS,
    SETTINGS,
    PROFILES,
    MOVIES,
    SERIES,
    BADGES,
    MOVIE_HISTORY,
    EPISODE_HISTORY,
];

/// The one setting changed there. The path takes any of them, and only this field passes.
const SOURCES: &str = "settings-general-enabled_providers";

pub fn acts(calls: Calls) -> Calls {
    calls.act_form(PAUSE_WORK, Method::Post, SETTINGS, SOURCES)
}

/// Bazarr keeps "never" as a hundred years of hours.
const NEVER: f64 = 876_000.0;
/// Titles of one answer.
const PAGE: u32 = 500;
/// More titles than this are not counted by their languages.
const PAGES: u32 = 80;

#[derive(Deserialize)]
struct Data<T> {
    data: T,
}

#[derive(Deserialize)]
struct Status {
    bazarr_version: String,
}

/// The fields read of the settings. The rest holds passwords and is dropped unread.
#[derive(Deserialize)]
struct Settings {
    general: General,
}

#[derive(Deserialize)]
#[serde(default)]
struct General {
    enabled_providers: Vec<String>,
    minimum_score: f64,
    minimum_score_movie: f64,
    upgrade_subs: bool,
    days_to_upgrade_subs: f64,
    use_embedded_subs: bool,
    ignore_pgs_subs: bool,
    ignore_vobsub_subs: bool,
    wanted_search_frequency: f64,
    wanted_search_frequency_movie: f64,
    use_sonarr: bool,
    use_radarr: bool,
}

/// What Bazarr does where a setting is not named.
impl Default for General {
    fn default() -> Self {
        Self {
            enabled_providers: Vec::new(),
            minimum_score: 90.0,
            minimum_score_movie: 70.0,
            upgrade_subs: true,
            days_to_upgrade_subs: 7.0,
            use_embedded_subs: true,
            ignore_pgs_subs: false,
            ignore_vobsub_subs: false,
            wanted_search_frequency: 6.0,
            wanted_search_frequency_movie: 6.0,
            use_sonarr: false,
            use_radarr: false,
        }
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Profile {
    profile_id: i64,
    name: String,
    items: Vec<Item>,
}

#[derive(Deserialize)]
struct Item {
    language: String,
    #[serde(default)]
    hi: Flag,
    #[serde(default)]
    forced: Flag,
}

/// `true`, or `"True"` as Bazarr writes it into its profiles.
#[derive(Default, Deserialize)]
#[serde(untagged)]
enum Flag {
    Given(bool),
    Written(String),
    #[default]
    None,
}

impl Flag {
    fn on(&self) -> bool {
        match self {
            Flag::Given(on) => *on,
            Flag::Written(text) => text.eq_ignore_ascii_case("true"),
            Flag::None => false,
        }
    }
}

#[derive(Deserialize)]
struct Page {
    data: Vec<Title>,
    #[serde(default)]
    total: u32,
}

#[derive(Deserialize)]
struct Title {
    #[serde(rename = "profileId")]
    profile: Option<i64>,
}

#[derive(Deserialize)]
struct Badges {
    #[serde(default)]
    episodes: i64,
    #[serde(default)]
    movies: i64,
}

#[derive(Deserialize)]
struct Fetched {
    action: i64,
    title: Option<String>,
    #[serde(rename = "seriesTitle")]
    series: Option<String>,
    episode_number: Option<String>,
    timestamp: Option<String>,
    parsed_timestamp: Option<String>,
    description: Option<String>,
}

/// The service, by the name its own site uses.
fn source(id: &str) -> String {
    match id {
        "opensubtitlescom" => "OpenSubtitles.com".into(),
        "opensubtitles" => "OpenSubtitles.org".into(),
        "whisperai" => "Whisper".into(),
        "embeddedsubtitles" => "Embedded subtitles".into(),
        "subdl" => "SubDL".into(),
        "subsource" => "SubSource".into(),
        "podnapisi" => "Podnapisi".into(),
        "addic7ed" => "Addic7ed".into(),
        "gestdown" => "Gestdown".into(),
        "yifysubtitles" => "YIFY Subtitles".into(),
        other => other.to_string(),
    }
}

fn percent(score: f64) -> u8 {
    // In range: the clamp holds it to 0 through 100.
    score.clamp(0.0, 100.0).round() as u8
}

fn wish(item: &Item) -> SubtitleWish {
    let form = if item.forced.on() {
        "forced"
    } else if item.hi.on() {
        "sdh"
    } else {
        "full"
    };
    SubtitleWish {
        language: item.language.clone(),
        form: form.into(),
    }
}

pub struct Bazarr(pub(crate) Service);

impl Bazarr {
    async fn general(&self) -> Result<General, EngineError> {
        Ok(self.0.read::<Settings>(SETTINGS, &[]).await?.general)
    }

    /// How many titles use each list of languages, and how many use none.
    async fn used(&self, path: &str) -> Result<(HashMap<i64, u32>, u32), EngineError> {
        let (mut used, mut without) = (HashMap::new(), 0);
        for page in 0..PAGES {
            let start = page * PAGE;
            let titles: Page = self
                .0
                .read(
                    path,
                    &[("start", start.to_string()), ("length", PAGE.to_string())],
                )
                .await?;
            let got = titles.data.len();
            for title in titles.data {
                match title.profile {
                    Some(id) => *used.entry(id).or_default() += 1,
                    None => without += 1,
                }
            }
            // A version without pages answers with all of them at once.
            if got != PAGE as usize || start + PAGE >= titles.total {
                break;
            }
        }
        Ok((used, without))
    }

    async fn scope(
        &self,
        kind: UpkeepKind,
        path: &str,
        profiles: &[Profile],
        looks: bool,
        (every, least, missing): (f64, f64, i64),
    ) -> Result<SubtitleScope, EngineError> {
        let (used, without) = self.used(path).await?;
        let mut mine: Vec<SubtitleProfile> = profiles
            .iter()
            .filter_map(|p| {
                Some(SubtitleProfile {
                    name: p.name.clone(),
                    titles: *used.get(&p.profile_id)?,
                    wants: p.items.iter().map(wish).collect(),
                })
            })
            .collect();
        mine.sort_by_key(|p| std::cmp::Reverse(p.titles));
        Ok(SubtitleScope {
            kind,
            working: looks && searches(every),
            least: percent(least),
            missing: u32::try_from(missing).unwrap_or_default(),
            profiles: mine,
            without,
        })
    }
}

#[async_trait]
impl Pausable for Bazarr {
    fn action(&self) -> &'static str {
        PAUSE_WORK
    }

    async fn work(&self) -> Result<Vec<Work>, EngineError> {
        let on = self.general().await?.enabled_providers;
        Ok(on
            .into_iter()
            .map(|id| Work {
                name: source(&id),
                id,
                on: true,
                also: None,
                set: Value::Null,
            })
            .collect())
    }

    async fn turn(&self, of: &[Work], on: bool) -> Result<Vec<String>, EngineError> {
        let now = self.general().await?.enabled_providers;
        let asked = |id: &String| of.iter().any(|w| w.id == *id);
        let mut want: Vec<String> = now.clone();
        if on {
            want.extend(
                of.iter()
                    .map(|w| w.id.clone())
                    .filter(|id| !now.contains(id)),
            );
        } else {
            want.retain(|id| !asked(id));
        }
        if want != now {
            // A form has no empty list: one empty value is how Bazarr's own page sends it.
            let values = if want.is_empty() {
                vec![String::new()]
            } else {
                want
            };
            let form = values.into_iter().map(|v| (SOURCES.to_string(), v));
            self.0
                .change(Method::Post, SETTINGS, Body::Form(form.collect()))
                .await?;
        }
        let now = self.general().await?.enabled_providers;
        Ok(of
            .iter()
            .filter(|w| now.contains(&w.id) != on)
            .map(|w| w.name.clone())
            .collect())
    }
}

#[async_trait]
impl Upkeep for Bazarr {
    fn id(&self) -> &str {
        &self.0.id
    }

    async fn status(&self) -> Result<EngineInfo, EngineError> {
        let status: Data<Status> = self.0.read(STATUS, &[]).await?;
        Ok(EngineInfo {
            app: Some(MANIFEST.name.into()),
            version: Some(status.data.bazarr_version),
        })
    }

    async fn working(&self) -> Result<bool, EngineError> {
        let g = self.general().await?;
        Ok(!g.enabled_providers.is_empty()
            && (g.use_radarr && searches(g.wanted_search_frequency_movie)
                || g.use_sonarr && searches(g.wanted_search_frequency)))
    }

    async fn plan(&self) -> Result<UpkeepPlan, EngineError> {
        let g = self.general().await?;
        let looks = !g.enabled_providers.is_empty();
        let profiles: Vec<Profile> = self.0.read(PROFILES, &[]).await?;
        let missing: Badges = self.0.read(BADGES, &[]).await?;
        let mut scopes = Vec::new();
        if g.use_radarr {
            let set = (
                g.wanted_search_frequency_movie,
                g.minimum_score_movie,
                missing.movies,
            );
            scopes.push(
                self.scope(UpkeepKind::Movie, MOVIES, &profiles, looks, set)
                    .await?,
            );
        }
        if g.use_sonarr {
            let set = (g.wanted_search_frequency, g.minimum_score, missing.episodes);
            scopes.push(
                self.scope(UpkeepKind::Show, SERIES, &profiles, looks, set)
                    .await?,
            );
        }
        Ok(UpkeepPlan {
            working: scopes.iter().any(|s| s.working),
            subtitles: Some(SubtitlePlan {
                scopes,
                // In range: clamped to a year.
                upgrade_days: (g.upgrade_subs && g.days_to_upgrade_subs >= 1.0)
                    .then_some(g.days_to_upgrade_subs.min(365.0) as u16),
                embedded: if !g.use_embedded_subs {
                    "none"
                } else if g.ignore_pgs_subs || g.ignore_vobsub_subs {
                    "text"
                } else {
                    "any"
                }
                .into(),
                sources: g.enabled_providers.iter().map(|id| source(id)).collect(),
            }),
            ..UpkeepPlan::default()
        })
    }

    async fn lately(&self, limit: u32) -> Result<Vec<UpkeepAct>, EngineError> {
        let page = [("start", "0".to_string()), ("length", limit.to_string())];
        let mut all = Vec::new();
        for path in [MOVIE_HISTORY, EPISODE_HISTORY] {
            let fetched: Data<Vec<Fetched>> = self.0.read(path, &page).await?;
            all.extend(fetched.data);
        }
        // Bazarr writes its days as month, day, year. Both lists come newest first.
        let order = |f: &Fetched| {
            let text = f.parsed_timestamp.clone().unwrap_or_default();
            match text.get(..8).map(|d| d.split('/').collect::<Vec<_>>()) {
                Some(d) if d.len() == 3 => format!("{}{}{}{}", d[2], d[0], d[1], &text[8..]),
                _ => String::new(),
            }
        };
        all.sort_by_key(|f| std::cmp::Reverse(order(f)));
        Ok(all
            .into_iter()
            .take(limit as usize)
            .filter_map(|f| {
                let title = match (f.series, f.episode_number) {
                    (Some(series), Some(number)) => format!("{series} {number}"),
                    (Some(series), None) => series,
                    (None, _) => f.title?,
                };
                Some(UpkeepAct {
                    at: None,
                    when: f.timestamp,
                    title,
                    what: f.description.unwrap_or_else(|| did(f.action).into()),
                    trial: false,
                })
            })
            .collect())
    }
}

/// Whether it looks for missing subtitles by itself, by the hours between two searches.
fn searches(every: f64) -> bool {
    every > 0.0 && every < NEVER
}

fn did(action: i64) -> &'static str {
    match action {
        0 => "Subtitles removed",
        1 => "Subtitles downloaded",
        2 => "Subtitles downloaded by hand",
        3 => "Subtitles upgraded",
        4 => "Subtitles uploaded",
        5 => "Subtitles synchronized",
        6 => "Subtitles translated",
        _ => "Subtitles changed",
    }
}
