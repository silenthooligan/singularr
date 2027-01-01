//! Maintainerr 3: its rules in words, what they found, and what it never removes. Its work is
//! its rules, each turned off and on by its collection.
use crate::{PAUSE_WORK, Service, count, days, key, moment, not_so};
use serde::Deserialize;
use serde_json::Value;
use singularr_sdk::async_trait;
use singularr_sdk::http::{Body, Calls, HttpProfile, Method};
use singularr_sdk::kinds::{EngineError, EngineInfo};
use singularr_sdk::manifest::{Action, Group, Kind, Manifest, Maturity};
use singularr_sdk::read::number;
use singularr_sdk::upkeep::{
    KeptThere, Pausable, RemovalPlan, RemovalReason, RemovalRule, Upkeep, UpkeepAct, UpkeepKind,
    UpkeepPlan, Work,
};
use std::collections::HashMap;

pub const MANIFEST: Manifest = Manifest {
    type_id: "maintainerr",
    name: "Maintainerr",
    label: "Maintainerr",
    kinds: &[Kind::Upkeep],
    group: Group::Upkeep,
    role: "library cleanup",
    description: "Rules that remove watched and unplayed titles",
    reads: &[
        "Rules and what they found",
        "Titles it never removes",
        "What it added and removed lately",
    ],
    env_prefixes: &["MAINTAINERR"],
    secret: key(true, "Only when Maintainerr asks for one"),
    takes_user: false,
    web_url: false,
    default_address: "http://maintainerr:6246",
    max_instances: Some(1),
    actions: &[Action {
        id: PAUSE_WORK,
        label: "Turn its rules off and on",
    }],
    passes: &[],
    counts: &[],
    maturity: Maturity::Stable,
    http: HttpProfile::DEFAULT,
};

const STATUS: &str = "/api/app/status";
const RULES: &str = "/api/rules";
const WORDS: &str = "/api/rules/constants";
const EXCLUSIONS: &str = "/api/rules/exclusion";
const COLLECTIONS: &str = "/api/collections";
const LOG: &str = "/api/collections/logs/{id}/content/{id}";

pub const PATHS: &[&str] = &[STATUS, RULES, WORDS, EXCLUSIONS, COLLECTIONS, LOG];

/// Maintainerr takes both as a GET.
const OFF: &str = "/api/collections/deactivate";
const ON: &str = "/api/collections/activate";

pub fn acts(calls: Calls) -> Calls {
    calls
        .act_record(PAUSE_WORK, Method::Get, OFF)
        .act_record(PAUSE_WORK, Method::Get, ON)
}

const DAY: f64 = 86_400.0;

#[derive(Deserialize)]
struct Status {
    version: String,
}

#[derive(Deserialize)]
struct Words {
    applications: Vec<App>,
}

#[derive(Deserialize)]
struct App {
    id: i64,
    name: String,
    props: Vec<Prop>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Prop {
    id: i64,
    name: String,
    human_name: String,
    #[serde(rename = "type")]
    kind: PropKind,
}

#[derive(Deserialize)]
struct PropKind {
    #[serde(default)]
    key: Value,
}

/// Maintainerr's vocabulary: what the numbers in a rule mean.
struct Known(HashMap<(i64, i64), (String, Prop)>);

impl Known {
    fn of(words: Words) -> Known {
        Known(
            words
                .applications
                .into_iter()
                .flat_map(|a| {
                    let App { id, name, props } = a;
                    props
                        .into_iter()
                        .map(move |p| ((id, p.id), (name.clone(), p)))
                })
                .collect(),
        )
    }

    fn get(&self, [app, prop]: [i64; 2]) -> Option<(&str, &Prop)> {
        self.0.get(&(app, prop)).map(|(a, p)| (a.as_str(), p))
    }

    /// `Plex: date added`.
    fn name(&self, of: [i64; 2]) -> Option<String> {
        let (app, prop) = self.get(of)?;
        let words = prop.human_name.trim_start_matches("[list] ").trim();
        let mut letters = words.chars();
        let first = letters.next()?;
        // `IMDb rating` keeps its capitals, `Date added` does not.
        let lower = !words.chars().nth(1).is_some_and(char::is_uppercase);
        let first = if lower {
            first.to_lowercase().to_string()
        } else {
            first.to_string()
        };
        Some(format!("{app}: {first}{}", letters.as_str()))
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct RuleGroup {
    name: String,
    is_active: bool,
    collection_id: Option<i64>,
    #[serde(default)]
    data_type: Option<String>,
    #[serde(default)]
    rules: Vec<Stored>,
    collection: Option<Target>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Stored {
    rule_json: String,
    #[serde(default = "yes")]
    is_active: bool,
}

fn yes() -> bool {
    true
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Target {
    #[serde(default)]
    arr_action: i64,
    delete_after_days: Option<i64>,
}

/// One condition as Maintainerr stores it.
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Condition {
    /// 1: or. Anything else: and.
    #[serde(default)]
    operator: Value,
    #[serde(default)]
    action: Value,
    first_val: [i64; 2],
    last_val: Option<[i64; 2]>,
    custom_val: Option<Given>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Given {
    #[serde(default)]
    value: Value,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Collection {
    id: i64,
    title: String,
    #[serde(default)]
    media_count: Option<u32>,
    #[serde(default)]
    media: Option<Vec<Value>>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Exclusion {
    #[serde(default)]
    media_server_id: Value,
    #[serde(default)]
    parent: Value,
    #[serde(default)]
    tmdb_id: Option<i64>,
}

#[derive(Deserialize)]
struct Log {
    items: Vec<Entry>,
}

#[derive(Deserialize)]
struct Entry {
    #[serde(default)]
    timestamp: Value,
    #[serde(default)]
    message: String,
}

/// What a condition says, as far as Singularr has the same.
#[derive(Clone, Copy, PartialEq)]
enum Says {
    Watched,
    /// Nobody played it for this many days.
    Idle(u16),
    /// Nobody ever played it.
    Never,
    /// It has been there for this many days.
    Held(u16),
    Requested,
    /// Who asked for it. What the owner asked for never leaves by "requested".
    Asker,
    Other,
}

const WATCHES: [&str; 8] = [
    "seenBy",
    "viewCount",
    "sw_allEpisodesSeenBy",
    "sw_allEpisodesSeenBySinceAdded",
    "sw_viewedEpisodes",
    "sw_amountOfViews",
    "sw_watchers",
    "sw_watchersSinceAdded",
];
const PLAYS: [&str; 4] = [
    "lastViewedAt",
    "lastPlayedAt",
    "sw_lastWatched",
    "sw_lastViewedAtThroughSeason",
];

/// Maintainerr's comparisons, by their number.
mod is {
    pub const BIGGER: i64 = 0;
    pub const SMALLER: i64 = 1;
    pub const EQUAL: i64 = 2;
    pub const NOT_EQUAL: i64 = 3;
    pub const CONTAINS: i64 = 4;
    pub const BEFORE: i64 = 5;
    pub const NOT_CONTAINS: i64 = 9;
    pub const NOT_CONTAINS_PARTIAL: i64 = 11;
    pub const COUNT_BIGGER: i64 = 16;
    pub const EXISTS: i64 = 18;
    pub const NOT_EXISTS: i64 = 19;
}

fn relation(action: i64) -> Option<&'static str> {
    Some(match action {
        is::BIGGER => "is more than",
        is::SMALLER => "is less than",
        is::EQUAL => "is",
        is::NOT_EQUAL => "is not",
        is::CONTAINS => "contains",
        is::BEFORE => "is before",
        6 => "is after",
        7 => "is in the last",
        8 => "is in the next",
        is::NOT_CONTAINS => "does not contain",
        10 => "contains part of",
        is::NOT_CONTAINS_PARTIAL => "contains no part of",
        12 => "contains all of",
        13 => "does not contain all of",
        14 => "has this many entries:",
        15 => "does not have this many entries:",
        is::COUNT_BIGGER => "has more entries than",
        17 => "has fewer entries than",
        is::EXISTS => "is known",
        is::NOT_EXISTS => "is not known",
        _ => return None,
    })
}

/// Seconds as whole days.
fn as_days(value: &Value) -> Option<u16> {
    let given = (number(value)? / DAY).round();
    // In range: checked.
    (0.0..=36_500.0).contains(&given).then_some(given as u16)
}

fn plain(value: &Value) -> String {
    match value {
        Value::String(text) => text.clone(),
        Value::Array(all) => all.iter().map(plain).collect::<Vec<_>>().join(", "),
        Value::Null => String::new(),
        other => other.to_string(),
    }
}

impl Condition {
    fn or(&self) -> bool {
        number(&self.operator) == Some(1.0)
    }

    fn compares(&self) -> i64 {
        // A small whole number, or none of the known ones.
        number(&self.action).map_or(-1, |n| n as i64)
    }

    fn given(&self) -> Option<&Value> {
        self.custom_val.as_ref().map(|g| &g.value)
    }

    /// Whether it asks for more than none.
    fn some(&self) -> bool {
        let at_least = |n: f64| {
            self.given()
                .and_then(number)
                .is_some_and(|v| (0.0..=n).contains(&v))
        };
        match self.compares() {
            is::EXISTS => true,
            is::BIGGER | is::COUNT_BIGGER => at_least(0.0),
            _ => false,
        }
    }

    fn yes(&self) -> bool {
        let yes = self
            .given()
            .is_some_and(|v| matches!(plain(v).as_str(), "1" | "true"));
        match self.compares() {
            is::EQUAL => yes,
            is::NOT_EQUAL => !yes,
            _ => false,
        }
    }

    fn says(&self, known: &Known) -> Says {
        let Some((app, prop)) = known.get(self.first_val) else {
            return Says::Other;
        };
        let before = || {
            (self.compares() == is::BEFORE && self.last_val.is_none())
                .then(|| self.given().and_then(as_days))
                .flatten()
        };
        let requests = matches!(app, "Seerr" | "Overseerr" | "Jellyseerr" | "Ombi");
        match prop.name.as_str() {
            "isRequested" if self.yes() => Says::Requested,
            "amountRequested" if self.some() => Says::Requested,
            "addUser" if requests => match self.compares() {
                is::NOT_EQUAL | is::NOT_CONTAINS | is::NOT_CONTAINS_PARTIAL => Says::Asker,
                is::EXISTS => Says::Requested,
                _ => Says::Other,
            },
            "isWatched" if self.yes() => Says::Watched,
            name if WATCHES.contains(&name) && self.some() => Says::Watched,
            name if PLAYS.contains(&name) => match (self.compares(), before()) {
                (is::NOT_EXISTS, _) => Says::Never,
                (_, Some(n)) => Says::Idle(n),
                _ => Says::Other,
            },
            "viewCount" | "sw_amountOfViews"
                if self.compares() == is::EQUAL && self.given().and_then(number) == Some(0.0) =>
            {
                Says::Never
            }
            "addDate" | "sw_lastEpisodeAddedAt" | "mediaAddedAt" => {
                before().map_or(Says::Other, Says::Held)
            }
            _ => Says::Other,
        }
    }

    fn words(&self, known: &Known) -> String {
        let name = known.name(self.first_val);
        let (Some(name), Some(is)) = (name, relation(self.compares())) else {
            return "A condition Singularr does not know".into();
        };
        if matches!(self.compares(), is::EXISTS | is::NOT_EXISTS) {
            return format!("{name} {is}");
        }
        if let Some(other) = self.last_val {
            let other = known.name(other).unwrap_or_else(|| "another value".into());
            return format!("{name} {is} {other}");
        }
        let given = self.given().unwrap_or(&Value::Null);
        let kind = known
            .get(self.first_val)
            .map(|(_, p)| plain(&p.kind.key))
            .unwrap_or_default();
        let value = match (kind.as_str(), number(given)) {
            ("1", Some(_)) => match (as_days(given), self.compares()) {
                (Some(n), is::BEFORE | 6) => format!("{} ago", days(n.into())),
                (Some(n), _) => days(n.into()),
                _ => plain(given),
            },
            ("3", _) if matches!(plain(given).as_str(), "1" | "true") => "yes".into(),
            ("3", _) => "no".into(),
            _ => plain(given),
        };
        format!("{name} {is} {value}")
    }
}

/// What happens to a title, and whether files go.
fn action(number: i64, of: &str) -> (String, bool) {
    match number {
        0 => (format!("Removes the {of}"), true),
        1 => (
            format!("Removes the {of} with all its files and stops looking for it"),
            true,
        ),
        2 => (
            format!("Removes the files of the {of} and stops looking for those"),
            true,
        ),
        3 => (format!("Stops looking for the {of}. Files stay"), false),
        4 => ("Only lists what it finds".into(), false),
        5 => (
            format!("Removes the {of}, and the show once it is empty"),
            true,
        ),
        6 => (
            format!("Removes the {of}, and stops looking for the show once it is empty"),
            true,
        ),
        7 => ("Changes the quality profile".into(), false),
        _ => ("Does something Singularr does not know".into(), false),
    }
}

fn rule(group: RuleGroup, known: &Known, waiting: &HashMap<i64, u32>) -> RemovalRule {
    let of = group
        .data_type
        .as_deref()
        .filter(|of| matches!(*of, "show" | "season" | "episode"))
        .unwrap_or("movie");
    let stored: Vec<&Stored> = group.rules.iter().filter(|r| r.is_active).collect();
    let read: Vec<Condition> = stored
        .iter()
        .filter_map(|r| serde_json::from_str(&r.rule_json).ok())
        .collect();
    let whole = read.len() == stored.len();
    let says: Vec<Says> = read.iter().map(|c| c.says(known)).collect();
    let conditions: Vec<String> = read
        .iter()
        .enumerate()
        .map(|(n, c)| {
            let words = c.words(known);
            if n > 0 && c.or() {
                format!("or {words}")
            } else {
                words
            }
        })
        .collect();
    let longest = |pick: fn(&Says) -> Option<u16>| says.iter().filter_map(pick).max();
    let idle = longest(|s| match s {
        Says::Idle(n) => Some(*n),
        _ => None,
    });
    let held = longest(|s| match s {
        Says::Held(n) => Some(*n),
        _ => None,
    });
    let never = says.contains(&Says::Never);
    let (action, removes) = action(group.collection.as_ref().map_or(4, |c| c.arr_action), of);
    // "This or that" mixes reasons: only the owner can say which one is meant.
    let either = read.iter().skip(1).any(Condition::or);
    let reason = if !removes || !whole || either {
        None
    } else if says.contains(&Says::Watched) {
        Some(RemovalReason::Watched)
    } else if idle.is_some() || never {
        Some(RemovalReason::Unplayed)
    } else {
        None
    };
    let left_out = says
        .iter()
        .zip(&conditions)
        .filter(|(s, _)| match s {
            Says::Other => true,
            // How long it has been there only stands for "never played since".
            Says::Held(_) => reason == Some(RemovalReason::Watched),
            _ => false,
        })
        .map(|(_, words)| words.clone())
        .collect();
    RemovalRule {
        id: group.collection_id.map(|id| id.to_string()),
        name: group.name,
        active: group.is_active,
        kind: if of == "movie" {
            UpkeepKind::Movie
        } else {
            UpkeepKind::Show
        },
        action,
        removes,
        reason,
        requested: says.contains(&Says::Requested),
        idle_days: idle.or(held.filter(|_| never)),
        wait_days: group
            .collection
            .and_then(|c| c.delete_after_days)
            .and_then(|d| u16::try_from(d).ok())
            .unwrap_or_default(),
        left_out,
        waiting: group
            .collection_id
            .and_then(|id| waiting.get(&id).copied())
            .unwrap_or_default(),
        conditions,
    }
}

pub struct Maintainerr(pub(crate) Service);

impl Maintainerr {
    async fn collections(&self) -> Result<Vec<Collection>, EngineError> {
        self.0.read(COLLECTIONS, &[]).await
    }

    /// The titles each collection holds: found, and not removed yet.
    async fn waiting(&self) -> Result<HashMap<i64, u32>, EngineError> {
        Ok(self
            .collections()
            .await?
            .into_iter()
            .map(|c| {
                let listed = c.media.map_or(0, |m| m.len());
                let count = c.media_count.unwrap_or(listed.try_into().unwrap_or(0));
                (c.id, count)
            })
            .collect())
    }
}

#[async_trait]
impl Pausable for Maintainerr {
    fn action(&self) -> &'static str {
        PAUSE_WORK
    }

    async fn work(&self) -> Result<Vec<Work>, EngineError> {
        let groups: Vec<RuleGroup> = self.0.read(RULES, &[]).await?;
        let waiting = self.waiting().await?;
        Ok(groups
            .into_iter()
            .filter_map(|g| {
                let id = g.collection_id.filter(|id| *id > 0)?;
                let found = waiting.get(&id).copied().unwrap_or_default();
                Some(Work {
                    id: id.to_string(),
                    name: g.name,
                    on: g.is_active,
                    also: (found > 0).then(|| {
                        format!(
                            "Its collection on the media server goes. Turned on again, the rule \
                             has to find its {} anew, and their waiting time starts over",
                            count(found.into(), "title", "titles")
                        )
                    }),
                    set: Value::Null,
                })
            })
            .collect())
    }

    async fn turn(&self, of: &[Work], on: bool) -> Result<Vec<String>, EngineError> {
        let now = self.work().await?;
        let to = if on { ON } else { OFF };
        for w in now
            .iter()
            .filter(|n| n.on != on && of.iter().any(|w| w.id == n.id))
        {
            self.0
                .change(Method::Get, &format!("{to}/{}", w.id), Body::None)
                .await?;
        }
        Ok(not_so(of, &self.work().await?, on))
    }
}

#[async_trait]
impl Upkeep for Maintainerr {
    fn id(&self) -> &str {
        &self.0.id
    }

    async fn status(&self) -> Result<EngineInfo, EngineError> {
        let status: Status = self.0.read(STATUS, &[]).await?;
        Ok(EngineInfo {
            app: Some(MANIFEST.name.into()),
            version: Some(status.version),
        })
    }

    async fn working(&self) -> Result<bool, EngineError> {
        let groups: Vec<RuleGroup> = self.0.read(RULES, &[]).await?;
        Ok(groups.iter().any(|g| g.is_active))
    }

    async fn plan(&self) -> Result<UpkeepPlan, EngineError> {
        let groups: Vec<RuleGroup> = self.0.read(RULES, &[]).await?;
        let known = Known::of(self.0.read(WORDS, &[]).await?);
        let waiting = self.waiting().await?;
        let exclusions: Vec<Exclusion> = self.0.read(EXCLUSIONS, &[]).await?;
        let kept = exclusions
            .into_iter()
            .map(|e| KeptThere {
                // A season or an episode names its show as the parent.
                server_item: [e.parent, e.media_server_id]
                    .iter()
                    .map(plain)
                    .find(|id| !id.is_empty() && id != "0"),
                tmdb: e.tmdb_id,
            })
            .collect();
        let rules: Vec<RemovalRule> = groups
            .into_iter()
            .map(|g| rule(g, &known, &waiting))
            .collect();
        Ok(UpkeepPlan {
            working: rules.iter().any(|r| r.active),
            removals: Some(RemovalPlan { rules, kept }),
            ..UpkeepPlan::default()
        })
    }

    async fn lately(&self, limit: u32) -> Result<Vec<UpkeepAct>, EngineError> {
        let mut all = Vec::new();
        let page = [("size", limit.to_string())];
        for c in self.collections().await? {
            let path = format!("/api/collections/logs/{}/content/1", c.id);
            let log: Log = self.0.read(&path, &page).await?;
            all.extend(log.items.into_iter().map(|e| UpkeepAct {
                at: moment(&e.timestamp),
                when: None,
                title: c.title.clone(),
                what: e.message,
                trial: false,
            }));
        }
        all.sort_by_key(|a| std::cmp::Reverse(a.at));
        all.truncate(limit as usize);
        Ok(all)
    }
}
