//! A manager's own profiles taken over: the points, the qualities, the language and what is left.

use super::{
    App,
    import::{stands_exactly, take_over},
    item::Test,
    scoring::GuideMatch,
    service,
};
use crate::{
    policy::{Action, EvalContext, Policy, decide},
    profile::{self, Model, Stance},
    release::parse,
};
use serde_json::{Value, json};

fn spec(implementation: &str, value: Value) -> Value {
    json!({"name": "One", "implementation": implementation, "implementationName": "Words for people",
        "infoLink": "https://example.invalid/", "negate": false, "required": false,
        "fields": [{"order": 0, "name": "value", "label": "Value", "value": value, "type": "textbox",
            "advanced": false, "privacy": "normal", "isFloat": false}]})
}
fn format(id: i64, name: &str, specifications: Vec<Value>) -> Value {
    json!({"id": id, "name": name, "includeCustomFormatWhenRenaming": false, "specifications": specifications})
}
fn quality(id: i64, name: &str, allowed: bool) -> Value {
    json!({"quality": {"id": id, "name": name, "source": "web", "resolution": 1080}, "items": [], "allowed": allowed})
}
fn formats() -> Vec<Value> {
    vec![
        format(
            1,
            "Good Group",
            vec![spec("ReleaseGroupSpecification", json!("^(GOOD)$"))],
        ),
        format(
            2,
            "Weak Group",
            vec![spec("ReleaseGroupSpecification", json!("^(WEAK)$"))],
        ),
        format(
            3,
            "Nobody asked",
            vec![spec("ReleaseGroupSpecification", json!("^(X)$"))],
        ),
        format(
            4,
            "New kind",
            vec![spec("MoonPhaseSpecification", json!(3))],
        ),
        format(
            5,
            "Broken",
            vec![spec("ReleaseTitleSpecification", json!("(unclosed"))],
        ),
    ]
}
/// Radarr's order: the worst first, a group with its own id, the cutoff an id.
fn profile_json() -> Value {
    json!({"id": 7, "name": "Everyday", "upgradeAllowed": true, "cutoff": 1001,
        "minFormatScore": 10, "cutoffFormatScore": 500, "minUpgradeFormatScore": 25,
        "language": {"id": -2, "name": "Original"},
        "items": [quality(0, "Unknown", true), quality(1, "SDTV", false), quality(9, "HDTV-1080p", true),
            {"id": 1001, "name": "WEB 1080p", "allowed": true, "items": [
                quality(15, "WEBRip-1080p", true), quality(3, "WEBDL-1080p", true)]},
            quality(18, "WEBDL-2160p", false)],
        "formatItems": [{"format": 1, "name": "Good Group", "score": 400}, {"format": 2, "name": "Weak Group", "score": 20},
            {"format": 3, "name": "Nobody asked", "score": 0}, {"format": 4, "name": "New kind", "score": 75},
            {"format": 5, "name": "Broken", "score": -50}, {"format": 99, "name": "Gone", "score": 5}]})
}
fn take(model: &mut Model, held: &service::ServiceProfiles, name: &str) -> Policy {
    take_over(model, held, "radarr", "Radarr", &[name.to_owned()], false).unwrap();
    profile::compile(model, "1").unwrap()
}
fn action(policy: &Policy, name: &str, original: &str) -> Action {
    let ctx = EvalContext {
        original_language: Some(original.into()),
        ..Default::default()
    };
    let lane = policy.lane_for_arr("radarr", "Everyday").unwrap();
    decide(policy, lane, None, &parse(name), &ctx).action
}

#[test]
fn a_managers_profile_comes_over_with_its_points_and_says_what_does_not() {
    let held = service::read(App::Radarr, &formats(), &[profile_json()], &[]);
    let row = &held.profiles[0];
    assert_eq!((row.name.as_str(), row.rules), ("Everyday", 2));
    assert_eq!(row.problem, None);
    assert_eq!(row.qualities_left, ["Unknown"]);
    let left: Vec<(&str, i64)> = row
        .left
        .iter()
        .map(|l| (l.name.as_str(), l.points))
        .collect();
    assert_eq!(left, [("New kind", 75), ("Broken", -50), ("f99", 5)]);
    assert!(row.left[0].reason.starts_with("Unknown specification"));

    let mut model = Model::default();
    let policy = take(&mut model, &held, "Everyday");
    let made = &model.profiles[0];
    assert_eq!(made.id, "from-radarr-p7");
    assert_eq!(made.manager_profiles, ["radarr:Everyday"]);
    // Each rule stands for its format there, by the name it has there.
    let like = policy.traits_for_arr_format("radarr", "Good Group");
    assert!(matches!(&like[..], [t] if t.id.starts_with("rule.from-radarr-f1-")));
    assert_eq!(
        made.scores.ladder.as_deref().unwrap(),
        [
            vec!["WEBDL-1080p".to_owned(), "WEBRip-1080p".into()],
            vec!["HDTV-1080p".into()]
        ]
    );
    assert_eq!(made.scores.cutoff_quality.as_deref(), Some("WEBDL-1080p"));
    assert_eq!(
        (
            made.scores.minimum,
            made.scores.cutoff,
            made.scores.upgrade_step
        ),
        (Some(10), Some(500), Some(25))
    );
    let other = made
        .sound
        .languages
        .iter()
        .find(|p| p.key == "other")
        .unwrap();
    assert_eq!(other.stance, Stance::Block);

    assert_eq!(
        action(&policy, "A.Movie.2024.1080p.WEB-DL.H.264-GOOD", "English"),
        Action::Grab
    );
    // Below the profile's least points.
    assert_eq!(
        action(&policy, "A.Movie.2024.1080p.WEB-DL.H.264-NONE", "English"),
        Action::Hold
    );
    // The profile asks for the original language: another one is refused, both together are not.
    assert_eq!(
        action(
            &policy,
            "A.Movie.2024.HEBREW.1080p.WEB-DL.H.264-GOOD",
            "English"
        ),
        Action::Hold
    );
    assert_eq!(
        action(
            &policy,
            "A.Movie.2024.GERMAN.DL.1080p.WEB-DL.H.264-GOOD",
            "English"
        ),
        Action::Grab
    );
    assert_eq!(
        action(
            &policy,
            "A.Movie.2024.MULTi.1080p.WEB-DL.H.264-GOOD",
            "English"
        ),
        Action::Grab
    );
    assert_eq!(
        action(
            &policy,
            "A.Movie.2024.HEBREW.1080p.WEB-DL.H.264-GOOD",
            "Hebrew"
        ),
        Action::Grab
    );
}

#[test]
fn a_second_takeover_keeps_what_was_changed_since_and_names_stay_apart() {
    let held = service::read(App::Radarr, &formats(), &[profile_json()], &[]);
    let mut model = Model::default();
    let mut own = profile::Profile::new("mine", "Everyday", Default::default());
    own.manager_profiles = vec!["radarr:everyday".into()];
    model.profiles.push(own);
    take(&mut model, &held, "Everyday");
    let named =
        |model: &Model, id: &str| model.profiles.iter().find(|p| p.id == id).unwrap().clone();
    assert_eq!(named(&model, "from-radarr-p7").name, "Everyday (Radarr)");
    // The titles of a manager's profile have one place.
    assert!(named(&model, "mine").manager_profiles.is_empty());

    let rules = model.rules.len();
    let changed = model
        .profiles
        .iter_mut()
        .find(|p| p.id == "from-radarr-p7")
        .unwrap();
    changed.scores.minimum = Some(33);
    let mut later = formats();
    later[0] = format(
        1,
        "Good Group",
        vec![spec("ReleaseGroupSpecification", json!("^(OTHER)$"))],
    );
    let held = service::read(App::Radarr, &later, &[profile_json()], &[]);
    let again = take_over(
        &mut model,
        &held,
        "radarr",
        "Radarr",
        &["Everyday".into()],
        false,
    )
    .unwrap();
    assert!(!again[0].changed);
    assert_eq!(named(&model, "from-radarr-p7").scores.minimum, Some(33));
    assert_eq!(model.rules.len(), rules);
    assert!(
        take_over(
            &mut model,
            &held,
            "radarr",
            "Radarr",
            &["Nothing".into()],
            false
        )
        .is_err()
    );
}

#[test]
fn a_profile_written_over_scores_as_the_managers_and_keeps_its_place_and_refusals() {
    let held = service::read(App::Radarr, &formats(), &[profile_json()], &[]);
    // A profile of its own that stands for it, with points from another day.
    let mut model = Model::default();
    let mut list = profile::List::default();
    (list.id, list.name) = ("near".into(), "Near".into());
    list.members = vec!["GOOD".into(), "WEAK".into()];
    model.lists.push(list);
    let refused = profile::Rule {
        id: "never-odd".into(),
        name: "Never odd".into(),
        when: crate::policy::Condition {
            name: Some("(?i)odd".into()),
            ..Default::default()
        },
        why: "By hand".into(),
        category: "other".into(),
        rev: 1,
    };
    model.rules.push(refused);
    let target = profile::Target {
        resolution: crate::release::Quality::from_label("WEBDL-1080p")
            .unwrap()
            .resolution,
        ..Default::default()
    };
    let mut own = profile::Profile::new("movies-hd", "Movies, 1080p", target);
    own.manager_profiles = vec!["radarr:everyday".into(), "other:Everyday".into()];
    own.rev = 6;
    let mut near = profile::Pick::new("near", Stance::Prefer);
    near.points = Some(210);
    own.lists.ranked.push(near);
    own.more
        .rules
        .push(profile::Pick::new("never-odd", Stance::Block));
    own.more
        .release
        .iter_mut()
        .find(|p| p.key == "3d")
        .unwrap()
        .stance = Stance::Block;
    model.profiles.push(own);
    model.fill();
    assert!(!stands_exactly(&model, &held, "radarr", "Everyday"));

    let over = |model: &mut Model, held: &service::ServiceProfiles| {
        take_over(model, held, "radarr", "Radarr", &["Everyday".into()], true).unwrap()
    };
    let made = over(&mut model, &held);
    assert!(made[0].changed);
    assert_eq!(made[0].id, "movies-hd");
    assert_eq!(model.profiles.len(), 1);
    let now = &model.profiles[0];
    assert_eq!((now.name.as_str(), now.rev), ("Movies, 1080p", 7));
    assert_eq!(now.manager_profiles, ["radarr:everyday", "other:Everyday"]);
    assert_eq!(
        (
            now.scores.minimum,
            now.scores.cutoff,
            now.scores.upgrade_step
        ),
        (Some(10), Some(500), Some(25))
    );
    assert!(stands_exactly(&model, &held, "radarr", "Everyday"));
    let policy = profile::compile(&model, "1").unwrap();
    let lane = policy.lane_for_arr("radarr", "Everyday").unwrap();
    let ctx = EvalContext::default();
    let score = |name: &str| {
        decide(&policy, lane, None, &parse(name), &ctx)
            .candidate
            .score
    };
    // The two groups shared a list and its points. Now each has its own again.
    assert_eq!(score("A.Movie.2024.1080p.WEB-DL.H.264-GOOD"), 400);
    assert_eq!(score("A.Movie.2024.1080p.WEB-DL.H.264-WEAK"), 20);
    for never in [
        "A.Movie.2024.ODD.1080p.WEB-DL.H.264-GOOD",
        "A.Movie.2024.3D.HSBS.1080p.BluRay.x264-GOOD",
    ] {
        assert_eq!(action(&policy, never, "English"), Action::Hold, "{never}");
    }

    // Again with nothing new: nothing changes. With new points there, or a rule edited here: the
    // manager's hold.
    assert!(!over(&mut model, &held)[0].changed);
    assert_eq!(model.profiles[0].rev, 7);
    let mut p = profile_json();
    p["formatItems"][0]["score"] = json!(450);
    let later = service::read(App::Radarr, &formats(), &[p], &[]);
    assert!(!stands_exactly(&model, &later, "radarr", "Everyday"));
    assert!(over(&mut model, &later)[0].changed);
    assert!(stands_exactly(&model, &later, "radarr", "Everyday"));
    let rule = model
        .rules
        .iter_mut()
        .find(|r| r.name == "Good Group")
        .unwrap();
    rule.when = Default::default();
    assert!(!stands_exactly(&model, &later, "radarr", "Everyday"));
    assert!(over(&mut model, &later)[0].changed);
    assert!(stands_exactly(&model, &later, "radarr", "Everyday"));
    // One that nothing stands for comes beside, as without the wish.
    let mut empty = Model::default();
    assert_eq!(over(&mut empty, &held)[0].id, "from-radarr-p7");
}

#[test]
fn a_profile_that_never_upgrades_is_content_with_what_it_has() {
    let mut p = profile_json();
    p["upgradeAllowed"] = json!(false);
    let held = service::read(App::Radarr, &formats(), &[p], &[]);
    let mut model = Model::default();
    let policy = take(&mut model, &held, "Everyday");
    let lane = policy.lane_for_arr("radarr", "Everyday").unwrap();
    let ctx = EvalContext::default();
    let held = parse("A.Movie.2024.1080p.HDTV.H.264-WEAK");
    let better = parse("A.Movie.2024.1080p.WEB-DL.H.264-GOOD");
    let said = decide(&policy, lane, Some((&held, &ctx)), &better, &ctx);
    assert_eq!(said.action, Action::Hold, "{said:?}");
    assert_eq!(
        decide(&policy, lane, None, &better, &ctx).action,
        Action::Grab
    );
}

#[test]
fn release_profiles_for_every_title_become_rules_and_others_are_named() {
    let releases = [
        json!({"id": 1, "name": "Words", "enabled": true, "required": [], "ignored": ["BAD.WORD", "/\\bworse\\b/i"], "indexerId": 0, "tags": []}),
        json!({"id": 2, "name": "", "enabled": true, "required": ["GOOD", "WEAK"], "ignored": [], "indexerId": 0, "tags": []}),
        json!({"id": 3, "name": "Tagged", "enabled": true, "required": [], "ignored": ["WEB"], "indexerId": 0, "tags": [4]}),
        json!({"id": 4, "name": "Off", "enabled": false, "required": [], "ignored": ["WEB"], "indexerId": 0, "tags": []}),
    ];
    let held = service::read(App::Radarr, &formats(), &[profile_json()], &releases);
    let row = &held.profiles[0];
    assert_eq!(row.rules, 4);
    assert!(
        row.left
            .iter()
            .any(|l| l.name == "Tagged: refused" && l.reason == "Only for titles with a tag")
    );
    assert!(!row.left.iter().any(|l| l.name.starts_with("Off")));
    let mut model = Model::default();
    let policy = take(&mut model, &held, "Everyday");
    for (name, want) in [
        ("A.Movie.2024.1080p.WEB-DL.H.264-GOOD", Action::Grab),
        (
            "A.Movie.2024.BAD.WORD.1080p.WEB-DL.H.264-GOOD",
            Action::Hold,
        ),
        ("A.Movie.2024.worse.1080p.WEB-DL.H.264-GOOD", Action::Hold),
        ("A.Movie.2024.1080p.WEB-DL.H.264-ELSE", Action::Hold),
    ] {
        assert_eq!(action(&policy, name, "English"), want, "{name}");
    }
}

/// A file held now, by the release it was and the name it has.
fn held_as(file: &str) -> EvalContext {
    EvalContext {
        original_language: Some("English".into()),
        file_name: Some(file.into()),
        ..Default::default()
    }
}

/// What a manager's profile refuses is a release: a file it holds keeps its score.
#[test]
fn a_refusal_counts_for_a_release_and_never_for_a_held_file() {
    let releases = [
        json!({"id": 1, "name": "Words", "enabled": true, "required": [], "ignored": ["BAD.WORD"],
        "indexerId": 0, "tags": []}),
    ];
    let score = |p: Value, name: &str, ctx: &EvalContext| {
        let held = service::read(App::Radarr, &formats(), &[p], &releases);
        let policy = take(&mut Model::default(), &held, "Everyday");
        let lane = policy.lane_for_arr("radarr", "Everyday").unwrap();
        crate::policy::evaluate(&policy, lane, &parse(name), ctx).score
    };
    let release = EvalContext {
        original_language: Some("English".into()),
        ..Default::default()
    };
    let held = held_as("A Movie (2024) [WEBDL-1080p][h264]-GOOD.mkv");
    let mut french = profile_json();
    french["language"] = json!({"id": 2, "name": "French"});
    for (profile, name) in [
        (
            profile_json(),
            "A.Movie.2024.BAD.WORD.1080p.WEB-DL.H.264-GOOD",
        ),
        (
            profile_json(),
            "A.Movie.2024.iTALiAN.1080p.WEB-DL.H.264-GOOD",
        ),
        (french, "A.Movie.2024.1080p.WEB-DL.H.264-GOOD"),
    ] {
        assert!(score(profile.clone(), name, &release) < -5_000, "{name}");
        assert_eq!(score(profile, name, &held), 400, "{name}");
    }
}

/// Radarr and Sonarr read a held file's release name and the name it has now: a word in either is
/// there, one is missing only from both. Radarr takes the title out of a release's name alone.
#[test]
fn a_word_of_a_held_file_is_in_its_release_name_or_its_own() {
    let matches = |app: App, negate: bool, word: &str, name: &str, ctx: &EvalContext| {
        let rule: GuideMatch = serde_json::from_value(json!({"app": app, "groups": [{
            "required": false,
            "tests": [{"test": Test::ReleaseTitle(word.into()), "negate": negate}]}]}))
        .unwrap();
        rule.matches(&parse(name), ctx)
    };
    let release = EvalContext::default();
    let held = held_as("Extended Night (2024) [WEBDL-1080p][EAC3 5.1][h264]-GRP.mkv");
    let name = "Extended.Night.2024.1080p.AMZN.WEB-DL.H.264-GRP";
    for app in [App::Radarr, App::Sonarr] {
        for (word, as_release, as_held) in [
            ("AMZN", true, true),
            (r"EAC3\W5\.1", false, true),
            ("x265", false, false),
        ] {
            assert_eq!(matches(app, false, word, name, &release), as_release);
            assert_eq!(matches(app, false, word, name, &held), as_held, "{word}");
            assert_eq!(matches(app, true, word, name, &held), !as_held, "{word}");
        }
    }
    assert!(!matches(App::Radarr, false, "extended", name, &release));
    assert!(matches(App::Radarr, false, "extended", name, &held));
}

/// "Except English" is any language besides English, as the managers read it.
#[test]
fn except_a_language_holds_for_any_other_one() {
    let matches = |except: bool, negate: bool, value: i64, languages: &[&str]| {
        let rule: GuideMatch = serde_json::from_value(json!({"app": App::Radarr, "groups": [{
            "required": false,
            "tests": [{"test": Test::Language { value, except }, "negate": negate}]}]}))
        .unwrap();
        let ctx = EvalContext {
            original_language: Some("Italian".into()),
            languages: languages.iter().map(|l| l.to_string()).collect(),
            ..Default::default()
        };
        rule.matches(&parse("A.Movie.2024.1080p.WEB-DL.H.264-GRP"), &ctx)
    };
    const ENGLISH: i64 = 1;
    const ORIGINAL: i64 = -2;
    for (value, languages, plain, except) in [
        (ENGLISH, &["English"][..], true, false),
        (ENGLISH, &["English", "Italian"], true, true),
        (ENGLISH, &["Italian"], false, true),
        (ORIGINAL, &["Italian"], true, false),
        (ORIGINAL, &["English", "Italian"], true, true),
        (ORIGINAL, &["English"], false, true),
        // Nothing stated: the title's own language.
        (ORIGINAL, &[], true, false),
    ] {
        assert_eq!(matches(false, false, value, languages), plain);
        assert_eq!(matches(true, false, value, languages), except);
        assert_eq!(matches(false, true, value, languages), !plain);
        assert_eq!(matches(true, true, value, languages), !except);
    }
}

#[test]
fn an_answer_of_any_shape_is_read_without_a_panic() {
    let odd = [
        json!(null),
        json!(7),
        json!([]),
        json!({"id": "x"}),
        json!({"id": 1}),
        json!({"id": 2, "name": "\u{202e}", "items": [{"allowed": true}], "formatItems": [{}], "cutoff": "x"}),
        json!({"id": 3, "name": "n", "items": [quality(3, "WEBDL-1080p", true)], "minFormatScore": 99_999_999_999_i64,
            "formatItems": [{"format": 1, "score": i64::MIN}]}),
    ];
    let held = service::read(App::Sonarr, &odd, &odd, &odd);
    for p in &held.profiles {
        let _ = take_over(
            &mut Model::default(),
            &held,
            "sonarr",
            "Sonarr",
            std::slice::from_ref(&p.name),
            false,
        );
    }
}
