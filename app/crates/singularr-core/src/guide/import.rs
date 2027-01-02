//! Add selected, pinned guide definitions to Singularr's own saved policy, and the profiles of a
//! connected manager the same way.
use super::{
    App, Kind, catalog::Catalog, item::QualityProfile, scoring::GuideMatch,
    service::ServiceProfiles,
};
use crate::{
    policy::Condition,
    profile::{
        self, Group, Model, Pick, Profile, Rule, SIGNED_KEY, Scores, Stance, Target, TitleKind,
    },
    release::Quality,
};
use serde::Serialize;
use std::collections::BTreeSet;

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Imported {
    pub id: String,
    pub name: String,
    pub changed: bool,
    pub formats: usize,
    pub points: Option<i32>,
}

/// Where an import comes from: what its ids begin with, and the name its rules carry.
struct Origin {
    prefix: String,
    name: String,
}

impl Origin {
    fn guide(app: App) -> Self {
        Self {
            prefix: format!("trash-{}", app.key()),
            name: "TRaSH Guides".into(),
        }
    }

    fn id(&self, key: &str) -> String {
        let key = if key.len() <= 48 {
            key.to_string()
        } else {
            super::blob::id(key.as_bytes())
        };
        format!("{}-{key}", self.prefix)
    }
}

fn kind(app: App) -> TitleKind {
    match app {
        App::Radarr => TitleKind::Movie,
        App::Sonarr => TitleKind::Show,
    }
}
fn points(value: i64) -> Result<i32, String> {
    if value.abs_diff(0) > 1_000_000 {
        return Err(format!("Guide score {value} exceeds the supported range"));
    }
    Ok(value as i32)
}

fn attach(p: &mut Profile, key: &str, value: i32, releases_only: bool) -> bool {
    let picked = Pick {
        points: Some(value),
        releases_only,
        ..Pick::new(key, Stance::of_points(value))
    };
    if let Some(existing) = p.more.rules.iter_mut().find(|x| x.key == key) {
        if existing == &picked {
            return false;
        }
        *existing = picked;
    } else {
        p.more.rules.push(picked);
    }
    true
}

fn format_rule(
    model: &mut Model,
    from: &Origin,
    catalog: &Catalog,
    app: App,
    key: &str,
    set: &str,
) -> Result<Imported, String> {
    let f = catalog
        .get(Some(app), Kind::CustomFormat, key)
        .and_then(|e| e.format())
        .ok_or_else(|| format!("Custom format {key} is missing or unreadable"))?;
    let id = from.id(key);
    let guide = GuideMatch::from_format(app, f).map_err(|e| format!("{}: {e}", f.name))?;
    let when = Condition {
        guide: Some(guide),
        ..Default::default()
    };
    let changed = match model.rules.iter().find(|r| r.id == id) {
        Some(r) if r.when != when => {
            return Err(format!(
                "{} already exists with different conditions; review the existing rule first",
                f.name
            ));
        }
        Some(_) => false,
        None => {
            model.rules.push(Rule {
                id: id.clone(),
                name: f.name.clone(),
                when,
                why: format!("{} · {}", from.name, f.name),
                category: "other".into(),
                rev: 1,
            });
            true
        }
    };
    Ok(Imported {
        id,
        name: f.name.clone(),
        changed,
        formats: 1,
        points: f.points(set).map(points).transpose()?,
    })
}

fn profile_from(
    model: &mut Model,
    from: &Origin,
    catalog: &Catalog,
    app: App,
    g: &QualityProfile,
) -> Result<Imported, String> {
    let id = from.id(&g.trash_id);
    let mut out = Imported {
        id: id.clone(),
        name: g.name.clone(),
        formats: g.formats.len(),
        points: None,
        changed: false,
    };
    if model.profiles.iter().any(|p| p.id == id) {
        return Ok(out);
    }
    if !g.upgrade_allowed {
        return Err(format!(
            "{} disables upgrades, which this profile model cannot represent",
            g.name
        ));
    }
    let mut ladder = Vec::new();
    let mut cutoff = None;
    for item in g.items.iter().filter(|item| item.allowed) {
        let step = if item.members.is_empty() {
            vec![item.name.clone()]
        } else {
            item.members.clone()
        };
        if let Some(unknown) = step.iter().find(|s| Quality::from_label(s).is_none()) {
            return Err(format!("{} contains unsupported quality {unknown}", g.name));
        }
        if item.name == g.cutoff || step.contains(&g.cutoff) {
            cutoff = step.first().cloned();
        }
        ladder.push(step);
    }
    let top = ladder
        .first()
        .and_then(|x| x.first())
        .and_then(|x| Quality::from_label(x))
        .ok_or_else(|| format!("{} has no usable quality ladder", g.name))?;
    if cutoff.is_none() {
        return Err(format!("{} has no allowed cutoff quality", g.name));
    }
    let mut p = Profile::new(
        &id,
        &g.name,
        Target {
            kind: kind(app),
            resolution: top.resolution,
            ..Default::default()
        },
    );
    for group in Group::ALL {
        // The guide scores everything by its own formats, but it has none for a sign language
        // version: that one stays refused.
        for pick in p
            .picks_mut(group)
            .iter_mut()
            .filter(|x| x.key != SIGNED_KEY)
        {
            pick.stance = Stance::Allow;
            pick.points = Some(0);
        }
    }
    p.lists.unlisted = Stance::Allow;
    p.rev = 1;
    p.scores = Scores {
        minimum: Some(points(g.min_format_score)?),
        cutoff: Some(points(g.cutoff_format_score)?),
        upgrade_step: Some(points(g.min_upgrade_format_score)?),
        ladder: Some(ladder),
        cutoff_quality: cutoff,
    };
    if let Some(lang) = g.language.as_deref() {
        if lang == "Original" {
            if let Some(other) = p.sound.languages.iter_mut().find(|x| x.key == "other") {
                other.stance = Stance::Block;
                other.points = None;
                other.releases_only = true;
            }
        } else if lang != "Any" {
            let matcher = GuideMatch::missing_language(app, lang)
                .ok_or_else(|| format!("{} has an unknown language {lang}", g.name))?;
            let rule_id = format!("{}-requires-{}", from.prefix, profile::slug(lang));
            let when = Condition {
                guide: Some(matcher),
                ..Default::default()
            };
            match model.rules.iter().find(|r| r.id == rule_id) {
                Some(r) if r.when != when => {
                    return Err(format!("Existing language rule for {lang} has been edited"));
                }
                Some(_) => {}
                None => model.rules.push(Rule {
                    id: rule_id.clone(),
                    name: format!("Requires {lang}"),
                    when,
                    why: format!("{} · requires {lang}", from.name),
                    category: "other".into(),
                    rev: 1,
                }),
            }
            attach(&mut p, &rule_id, -10_000, true);
        }
    }
    for (_, key) in &g.formats {
        let rule = format_rule(model, from, catalog, app, key, g.score_set())?;
        let words = super::service::refuses_by_words(key);
        attach(&mut p, &rule.id, rule.points.unwrap_or(0), words);
    }
    model.profiles.push(p);
    out.changed = true;
    Ok(out)
}

/// Mutates a candidate model. The caller publishes it only when the complete selection succeeds.
pub fn apply(
    model: &mut Model,
    catalog: &Catalog,
    app: App,
    item_kind: Kind,
    keys: &[String],
    target: Option<&str>,
    set: &str,
) -> Result<Vec<Imported>, String> {
    let unique: BTreeSet<_> = keys.iter().collect();
    if unique.is_empty() || keys.len() > 256 {
        return Err("Select between 1 and 256 guide items".into());
    }
    if item_kind == Kind::QualityProfile && target.is_some() {
        return Err("Guide profiles create separate quality profiles".into());
    }
    if let Some(target) = target
        && !model
            .profiles
            .iter()
            .any(|p| p.id == target && p.target.kind == kind(app))
    {
        return Err("Choose a quality profile for this media type".into());
    }
    let from = Origin::guide(app);
    let mut result = Vec::new();
    let mut changed_target = false;
    for key in unique {
        let item = match item_kind {
            Kind::QualityProfile => {
                let g = catalog
                    .get(Some(app), item_kind, key)
                    .and_then(|e| e.profile())
                    .ok_or_else(|| format!("Unknown quality profile {key}"))?;
                profile_from(model, &from, catalog, app, g)?
            }
            Kind::CustomFormat => {
                let mut r = format_rule(model, &from, catalog, app, key, set)?;
                if let Some(target) = target {
                    let p = model
                        .profiles
                        .iter_mut()
                        .find(|p| p.id == target)
                        .ok_or("Profile disappeared")?;
                    let effective = r.points.unwrap_or(0);
                    r.points = Some(effective);
                    if attach(p, &r.id, effective, false) {
                        r.changed = true;
                        changed_target = true;
                    }
                }
                r
            }
            _ => return Err("Choose custom formats or quality profiles".into()),
        };
        result.push(item);
    }
    if changed_target
        && let Some(p) = model
            .profiles
            .iter_mut()
            .find(|p| Some(p.id.as_str()) == target)
    {
        p.rev += 1;
    }
    model.fill();
    profile::compile(model, "guide import").map_err(|e| e.to_string())?;
    Ok(result)
}

fn service(manager: &str, name: &str) -> Origin {
    Origin {
        prefix: format!("from-{}", profile::slug(manager)),
        name: name.to_owned(),
    }
}

/// The id a manager's profile has here once it came over.
pub fn taken_id(manager: &str, key: &str) -> String {
    service(manager, "").id(key)
}

/// How the ids of the rules that came over from a manager begin, in a policy.
pub fn taken_rules(manager: &str) -> String {
    profile::rule_trait(&service(manager, "").id(""))
}

/// What the owner refuses by a word of their own: a list, a rule or a built-in option that is
/// never taken, without the points an import gives. An option every new profile refuses is not one,
/// nor is what the manager's own profile refuses of a release.
fn refusals(p: &Profile) -> Vec<(Option<Group>, Pick)> {
    let plain = Profile::new("plain", "Plain", p.target.clone());
    let own = |x: &&Pick| x.stance == Stance::Block && x.points.is_none() && !x.releases_only;
    let options = Group::ALL.into_iter().flat_map(|group| {
        let usual = plain.picks(group);
        p.picks(group)
            .iter()
            .filter(own)
            .filter(move |x| {
                !usual
                    .iter()
                    .any(|u| u.key == x.key && u.stance == Stance::Block)
            })
            .map(move |x| (Some(group), x.clone()))
    });
    let rules = p.more.rules.iter().filter(own).map(|x| (None, x.clone()));
    options.chain(rules).collect()
}

/// Write a manager's profile over the one `id` here: its qualities, limits, language, formats and
/// points, each as it is there now. What stays is the profile's id, its name, the profiles it
/// stands for and what the owner refuses by a word of their own.
fn write_over(
    model: &mut Model,
    from: &Origin,
    held: &ServiceProfiles,
    g: &QualityProfile,
    id: &str,
) -> Result<Imported, String> {
    // Read into a model of its own, so that neither an older copy nor an edited rule holds it back.
    let mut fresh = Model::default();
    let mut made = profile_from(&mut fresh, from, &held.catalog, held.app, g)?;
    let mut new = fresh
        .profiles
        .pop()
        .ok_or("The profile could not be read")?;
    let mut changed = false;
    for rule in fresh.rules {
        match model.rules.iter_mut().find(|r| r.id == rule.id) {
            Some(r) if r.when != rule.when || r.name != rule.name => {
                (r.when, r.name) = (rule.when, rule.name);
                r.rev += 1;
                changed = true;
            }
            Some(_) => {}
            None => {
                model.rules.push(rule);
                changed = true;
            }
        }
    }
    let bare = Model {
        profiles: Vec::new(),
        ..model.clone()
    };
    let old = model
        .profiles
        .iter_mut()
        .find(|p| p.id == id && p.target.kind == kind(held.app))
        .ok_or_else(|| format!("There is no quality profile {id} for this media type"))?;
    for (group, pick) in refusals(old) {
        let picks = match group {
            Some(group) => new.picks_mut(group),
            None => &mut new.more.rules,
        };
        match picks.iter_mut().find(|x| x.key == pick.key) {
            Some(x) => *x = pick,
            None => picks.push(pick),
        }
    }
    for pick in &old.lists.ranked {
        if pick.stance == Stance::Block && pick.points.is_none() {
            new.lists.ranked.push(pick.clone());
        }
    }
    new.id.clone_from(&old.id);
    new.name.clone_from(&old.name);
    new.manager_profiles.clone_from(&old.manager_profiles);
    new.rev = old.rev;
    new.fill(&bare);
    let mut now = old.clone();
    now.fill(&bare);
    if !alike(&now, &new) {
        new.rev += 1;
        *old = new;
        changed = true;
    }
    made.id = id.to_owned();
    made.changed = changed;
    Ok(made)
}

/// Whether two profiles score every release the same. The order of what has points of its own says
/// nothing.
fn alike(a: &Profile, b: &Profile) -> bool {
    let plain = |p: &Profile| {
        let mut p = p.clone();
        let sort = |picks: &mut Vec<Pick>| picks.sort_by(|a, b| a.key.cmp(&b.key));
        let fixed = |picks: &[Pick]| {
            picks
                .iter()
                .all(|x| x.points.is_some() || matches!(x.stance, Stance::Allow | Stance::Block))
        };
        for group in Group::ALL {
            if fixed(p.picks(group)) {
                sort(p.picks_mut(group));
            }
        }
        if fixed(&p.lists.ranked) {
            sort(&mut p.lists.ranked);
        }
        if fixed(&p.more.rules) {
            sort(&mut p.more.rules);
        }
        p
    };
    plain(a) == plain(b)
}

/// The profile here that stands for the manager's `name`.
fn standing(model: &Model, app: App, manager: &str, name: &str) -> Option<String> {
    let key = format!("{manager}:{name}");
    let stands = |p: &&Profile| {
        p.target.kind == kind(app)
            && p.manager_profiles
                .iter()
                .any(|m| m.eq_ignore_ascii_case(&key))
    };
    model.profiles.iter().find(stands).map(|p| p.id.clone())
}

/// Whether the profile that stands for the manager's `name` scores as that one does there now:
/// writing it over again would change nothing.
pub fn stands_exactly(model: &Model, held: &ServiceProfiles, manager: &str, name: &str) -> bool {
    let profile = held
        .profiles
        .iter()
        .find(|p| p.name == name && p.problem.is_none())
        .and_then(|p| {
            held.catalog
                .get(Some(held.app), Kind::QualityProfile, &p.key)
        })
        .and_then(|e| e.profile());
    let id = standing(model, held.app, manager, name);
    profile.zip(id).is_some_and(|(g, id)| {
        let mut next = model.clone();
        write_over(&mut next, &service(manager, ""), held, g, &id).is_ok_and(|made| !made.changed)
    })
}

/// Take quality profiles of a connected manager over, by their names there, each with its custom
/// formats and their exact points. A profile taken over before stays as it is now. Each stands for
/// its original from then on (`manager_profiles`), so the manager's titles find it.
///
/// With `over`, one that has a profile standing for it here is written over that one instead, so
/// the titles and libraries of that profile have the manager's points: see [`write_over`].
///
/// Mutates a candidate model, like [`apply`].
pub fn take_over(
    model: &mut Model,
    held: &ServiceProfiles,
    manager: &str,
    manager_name: &str,
    names: &[String],
    over: bool,
) -> Result<Vec<Imported>, String> {
    let from = service(manager, manager_name);
    let unique: BTreeSet<_> = names.iter().collect();
    if unique.is_empty() || names.len() > 256 {
        return Err("Choose between 1 and 256 quality profiles".into());
    }
    let mut result = Vec::new();
    for name in unique {
        let row = held
            .profiles
            .iter()
            .find(|p| &p.name == name)
            .ok_or_else(|| format!("{manager_name} has no quality profile {name}"))?;
        if let Some(problem) = &row.problem {
            return Err(format!("{name} cannot come over: {problem}"));
        }
        let g = held
            .catalog
            .get(Some(held.app), Kind::QualityProfile, &row.key)
            .and_then(|e| e.profile())
            .ok_or_else(|| format!("{name} could not be read"))?;
        let taken: BTreeSet<String> = model
            .profiles
            .iter()
            .filter(|p| p.target.kind == kind(held.app))
            .map(|p| p.name.to_lowercase())
            .collect();
        let onto = over
            .then(|| standing(model, held.app, manager, name))
            .flatten();
        let mut made = match &onto {
            Some(id) => write_over(model, &from, held, g, id)?,
            None => profile_from(model, &from, &held.catalog, held.app, g)?,
        };
        // Which of the service's formats each rule is, to set a file's matches side by side.
        for (format, key) in &g.formats {
            let id = from.id(key);
            let came = model.rules.iter().any(|r| r.id == id);
            if came && !super::service::refuses_by_words(key) {
                // The profile lists a format by its name and its key.
                let format = format.strip_suffix(key.as_str()).unwrap_or(format);
                let stands = vec![format!("{manager}:{}", format.trim_end())];
                let rule = profile::rule_trait(&id);
                made.changed |= model.formats.insert(rule, stands.clone()) != Some(stands);
            }
        }
        let key = format!("{manager}:{name}");
        for p in &mut model.profiles {
            let stands = p
                .manager_profiles
                .iter()
                .any(|m| m.eq_ignore_ascii_case(&key));
            if p.id == made.id {
                if onto.is_none() && made.changed && taken.contains(&p.name.to_lowercase()) {
                    p.name = format!("{name} ({manager_name})");
                }
                if !stands {
                    p.manager_profiles.push(key.clone());
                    made.changed = true;
                }
                made.name.clone_from(&p.name);
            } else if stands {
                p.manager_profiles.retain(|m| !m.eq_ignore_ascii_case(&key));
                p.rev += 1;
            }
        }
        result.push(made);
    }
    model.fill();
    profile::compile(model, "takeover").map_err(|e| e.to_string())?;
    Ok(result)
}
