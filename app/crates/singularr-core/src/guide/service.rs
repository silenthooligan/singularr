//! The quality profiles of a connected Radarr or Sonarr, put in the shape of a guide's files, so
//! that one reader and one importer take both. What a manager answers is trusted as little as a
//! guide: every entry goes through the same reader and its limits, and one that does not read is
//! left out by name, with its points and the reason.

use super::{
    App, Kind,
    catalog::{Catalog, Entry},
    item::{self, Item},
    scoring::GuideMatch,
};
use crate::release::Quality;
use serde::Serialize;
use serde_json::{Value, json};
use std::collections::{BTreeMap, HashMap};

/// Points that refuse a release, as the managers' own users write it.
const NEVER: i64 = -10_000;
/// Every score is above it: a profile that never upgrades is content with any file it has.
const CONTENT: i64 = -1_000_000;
/// The most names one list of an answer carries.
const LISTED: usize = 60;

/// A rule with points in a profile that does not come over.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Left {
    pub name: String,
    pub points: i64,
    pub reason: String,
}

/// One quality profile of the manager, and what of it comes over.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ServiceProfile {
    /// Its key in [`ServiceProfiles::catalog`].
    pub key: String,
    pub name: String,
    /// The rules with points that come over: custom formats, and release profiles for every title.
    pub rules: usize,
    pub left: Vec<Left>,
    /// The qualities it allows that Singularr does not have.
    pub qualities_left: Vec<String>,
    /// Why the profile as a whole does not come over.
    pub problem: Option<String>,
}

pub struct ServiceProfiles {
    pub app: App,
    pub catalog: Catalog,
    pub profiles: Vec<ServiceProfile>,
}

fn text<'a>(v: &'a Value, key: &str) -> &'a str {
    v[key].as_str().unwrap_or("").trim()
}

/// `{"fields": [{"name": "value", "value": 7}]}` of the manager is `{"fields": {"value": 7}}` in a
/// guide. Its own words for people (labels, help) are not read.
fn specification(s: &Value) -> Value {
    let fields: serde_json::Map<String, Value> = s["fields"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|f| Some((f["name"].as_str()?.to_owned(), f["value"].clone())))
        .collect();
    let implementation = text(s, "implementation");
    json!({
        "name": Some(text(s, "name")).filter(|n| !n.is_empty()).unwrap_or(implementation),
        "implementation": implementation,
        "negate": s["negate"].as_bool().unwrap_or(false),
        "required": s["required"].as_bool().unwrap_or(false),
        "fields": fields,
    })
}

/// A word of a release profile as a pattern: `/pattern/i` is one already.
fn pattern(word: &str) -> String {
    let inner = word
        .strip_prefix('/')
        .and_then(|w| w.strip_suffix("/i").or_else(|| w.strip_suffix('/')))
        .filter(|w| !w.is_empty());
    inner.map_or_else(|| regex::escape(word), str::to_owned)
}

/// A rule of the manager before its points are known: the file it becomes, or why it is none.
struct Rule {
    name: String,
    file: Result<Value, String>,
}

/// A release profile as up to two rules: the words that refuse a release, and the words one of
/// which it must have.
fn worded(r: &Value, at: usize) -> Vec<(String, Rule)> {
    let words = |key: &str| -> Vec<String> {
        match &r[key] {
            Value::Array(list) => list
                .iter()
                .filter_map(|w| w.as_str())
                .map(|w| w.trim().to_owned())
                .filter(|w| !w.is_empty())
                .collect(),
            // Older managers write one text with commas.
            Value::String(s) => s
                .split(',')
                .map(|w| w.trim().to_owned())
                .filter(|w| !w.is_empty())
                .collect(),
            _ => vec![],
        }
    };
    if r["enabled"].as_bool() == Some(false) {
        return vec![];
    }
    let name = match text(r, "name") {
        "" => format!("Release profile {}", at + 1),
        name => name.to_owned(),
    };
    let scoped = if r["tags"].as_array().is_some_and(|t| !t.is_empty()) {
        Some("Only for titles with a tag")
    } else if r["indexerId"].as_i64().unwrap_or(0) != 0 {
        Some("Only for one indexer")
    } else {
        None
    };
    let id = r["id"].as_i64().unwrap_or(at as i64);
    [("ignored", false), ("required", true)]
        .into_iter()
        .filter_map(|(key, needed)| {
            let words = words(key);
            if words.is_empty() {
                return None;
            }
            let name = format!("{name}: {}", if needed { "needed" } else { "refused" });
            let specifications: Vec<Value> = words
                .iter()
                .enumerate()
                .map(|(i, w)| {
                    json!({
                        "name": format!("Word {}", i + 1),
                        "implementation": "ReleaseTitleSpecification",
                        // Needed: refused when none of the words is there.
                        "negate": needed,
                        "required": needed,
                        "fields": {"value": pattern(w)},
                    })
                })
                .collect();
            let file = match scoped {
                Some(why) => Err(why.to_owned()),
                None => Ok(json!({"name": name, "specifications": specifications})),
            };
            Some((format!("r{id}-{key}"), Rule { name, file }))
        })
        .collect()
}

/// Whether the rule of this key is a release profile's: a manager reads its words in a release's
/// name only, never in the name of a file it holds.
pub(super) fn refuses_by_words(key: &str) -> bool {
    key.starts_with('r') && ["-ignored-", "-required-"].iter().any(|w| key.contains(w))
}

fn entry(app: App, kind: Kind, key: &str, file: &Value) -> Entry {
    let path = format!("{}/{key}.json", app.key());
    let read = item::read(Some(app), kind, &path, file.to_string().as_bytes());
    Entry {
        app: Some(app),
        kind,
        key: read.key,
        name: read.name,
        path,
        blob: None,
        item: read.item,
    }
}

/// A profile, its number, and its points for each rule.
type Pointed<'a> = (&'a Value, i64, Vec<(String, i64)>);

/// What the manager's own answers hold: `/customformat`, `/qualityprofile` and `/releaseprofile`.
pub fn read(
    app: App,
    formats: &[Value],
    profiles: &[Value],
    releases: &[Value],
) -> ServiceProfiles {
    // Every rule by the manager's own id.
    let mut rules: BTreeMap<String, Rule> = BTreeMap::new();
    for f in formats {
        let Some(id) = f["id"].as_i64() else { continue };
        let specifications: Vec<Value> = f["specifications"]
            .as_array()
            .into_iter()
            .flatten()
            .map(specification)
            .collect();
        let name = text(f, "name").to_owned();
        let file = Ok(json!({"name": name, "specifications": specifications}));
        rules.insert(format!("f{id}"), Rule { name, file });
    }
    let worded: Vec<(String, Rule)> = releases
        .iter()
        .enumerate()
        .flat_map(|(at, r)| worded(r, at))
        .collect();
    let refusing: Vec<String> = worded.iter().map(|(id, _)| id.clone()).collect();
    rules.extend(worded);

    // The points of every profile for every rule, a score set for each profile.
    let mut scores: HashMap<&str, serde_json::Map<String, Value>> = HashMap::new();
    let wanted: Vec<Pointed<'_>> = profiles
        .iter()
        .filter_map(|p| {
            let id = p["id"].as_i64()?;
            let mut pointed: Vec<(String, i64)> = p["formatItems"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(|f| Some((format!("f{}", f["format"].as_i64()?), f["score"].as_i64()?)))
                .filter(|(_, score)| *score != 0)
                .collect();
            pointed.extend(refusing.iter().map(|id| (id.clone(), NEVER)));
            Some((p, id, pointed))
        })
        .collect();
    for (_, id, pointed) in &wanted {
        for (rule, points) in pointed {
            if let Some((known, _)) = rules.get_key_value(rule) {
                scores
                    .entry(known)
                    .or_default()
                    .insert(format!("p{id}"), (*points).into());
            }
        }
    }

    // Each rule read as a guide's file. Its key carries what it says: a format changed in the
    // manager since an earlier import is another rule, and the earlier one stays as it is.
    let mut keys: HashMap<String, Result<String, String>> = HashMap::new();
    let mut entries = Vec::new();
    for (id, rule) in &rules {
        let Some(points) = scores.get(id.as_str()) else {
            continue;
        };
        let made = rule.file.clone().and_then(|mut file| {
            let said = super::blob::id(file.to_string().as_bytes());
            let key = format!("{id}-{}", &said[..8]);
            file["trash_id"] = key.clone().into();
            file["trash_scores"] = Value::Object(points.clone());
            let read = entry(app, Kind::CustomFormat, &key, &file);
            match &read.item {
                Ok(Item::CustomFormat(f)) => GuideMatch::from_format(app, f).map(|_| ())?,
                Ok(_) => return Err("Not a custom format".into()),
                Err(problem) => return Err(problem.as_str().to_owned()),
            }
            entries.push(read);
            Ok(key)
        });
        keys.insert(id.clone(), made);
    }

    let mut out = Vec::new();
    for (p, id, pointed) in wanted {
        let mut row = ServiceProfile {
            key: format!("p{id}"),
            name: text(p, "name").to_owned(),
            ..Default::default()
        };
        let mut items = Vec::new();
        // The manager lists the worst first, a guide the best.
        for item in p["items"].as_array().into_iter().flatten().rev() {
            if item["allowed"].as_bool() != Some(true) {
                continue;
            }
            let known = |name: &str, left: &mut Vec<String>| {
                let known = Quality::from_label(name).is_some();
                if !known && left.len() < LISTED {
                    left.push(name.to_owned());
                }
                known
            };
            let quality = text(&item["quality"], "name");
            if quality.is_empty() {
                let members: Vec<&str> = item["items"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .rev()
                    .map(|m| text(&m["quality"], "name"))
                    .filter(|m| known(m, &mut row.qualities_left))
                    .collect();
                if !members.is_empty() {
                    items.push((
                        item["id"].as_i64(),
                        json!({"name": text(item, "name"), "allowed": true, "items": members}),
                    ));
                }
            } else if known(quality, &mut row.qualities_left) {
                items.push((
                    item["quality"]["id"].as_i64(),
                    json!({"name": quality, "allowed": true}),
                ));
            }
        }
        let upgrades = p["upgradeAllowed"].as_bool().unwrap_or(false);
        let cutoff = items
            .iter()
            .find(|(id, _)| upgrades && id.is_some() && *id == p["cutoff"].as_i64())
            .or(if upgrades {
                items.first()
            } else {
                items.last()
            })
            .map(|(_, item)| item["name"].clone());
        let mut held = serde_json::Map::new();
        for (rule, points) in &pointed {
            let name = rules.get(rule).map_or("", |r| r.name.as_str());
            match keys.get(rule) {
                Some(Ok(key)) => {
                    // Names repeat; the key does not.
                    held.insert(format!("{name} {key}"), key.clone().into());
                }
                _ if row.left.len() >= LISTED => {}
                other => row.left.push(Left {
                    name: if name.is_empty() {
                        rule.clone()
                    } else {
                        name.to_owned()
                    },
                    points: *points,
                    reason: match other {
                        Some(Err(why)) => why.clone(),
                        _ => "It is not in the list of custom formats".into(),
                    },
                }),
            }
        }
        row.rules = held.len();
        let whole = |key: &str, or: i64| p[key].as_i64().unwrap_or(or);
        match cutoff {
            None => row.problem = Some("It allows no quality Singularr has".into()),
            Some(cutoff) => {
                let mut file = json!({
                    "trash_id": row.key,
                    "trash_score_set": row.key,
                    "name": row.name,
                    "group": 0,
                    "upgradeAllowed": true,
                    "cutoff": cutoff,
                    "minFormatScore": whole("minFormatScore", 0),
                    "cutoffFormatScore": if upgrades { whole("cutoffFormatScore", 0) } else { CONTENT },
                    "minUpgradeFormatScore": whole("minUpgradeFormatScore", 1),
                    "items": items.into_iter().map(|(_, item)| item).collect::<Vec<_>>(),
                    "formatItems": held,
                });
                if let Some(language) = p["language"]["name"].as_str() {
                    file["language"] = language.into();
                }
                let read = entry(app, Kind::QualityProfile, &row.key, &file);
                if let Err(problem) = &read.item {
                    row.problem = Some(problem.as_str().to_owned());
                }
                entries.push(read);
            }
        }
        out.push(row);
    }
    ServiceProfiles {
        app,
        catalog: Catalog::build(entries),
        profiles: out,
    }
}
