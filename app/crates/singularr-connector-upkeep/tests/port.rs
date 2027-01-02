//! The three services against answers of their own shape, with everything private left out.
use serde_json::{Value, json};
use singularr_connector_upkeep::{
    BAZARR, CLEANUPARR, Endpoint, MAINTAINERR, PAUSE_WORK, Registration,
};
use singularr_sdk::async_trait;
use singularr_sdk::error::OutboundError;
use singularr_sdk::http::{Allowlist, Body, Method, OutResponse, check_calls};
use singularr_sdk::kinds::EngineError;
use singularr_sdk::testkit::check_manifest;
use singularr_sdk::upkeep::{RemovalReason, Upkeep, UpkeepKind, Work};
use std::collections::HashMap;
use std::sync::{Arc, Mutex};

/// A service that answers what it holds, and takes the change of [`PAUSE_WORK`] as the real one.
struct Fake {
    of: &'static str,
    holds: Mutex<HashMap<String, Value>>,
    asked: Mutex<Vec<String>>,
    /// The changes sent, each as `METHOD path body`.
    changed: Mutex<Vec<String>>,
    /// Answers a change with this and keeps everything as it is.
    refuses: Mutex<Option<u16>>,
}

fn answered(status: u16, body: &Value) -> OutResponse {
    OutResponse {
        status,
        headers: vec![],
        body: body.to_string().into_bytes(),
    }
}

#[async_trait]
impl Endpoint for Fake {
    async fn get(&self, path: &str, params: &[(&str, String)]) -> Result<OutResponse, EngineError> {
        let query: Vec<String> = params.iter().map(|(k, v)| format!("{k}={v}")).collect();
        let asked = format!("{path}?{}", query.join("&"));
        self.asked.lock().unwrap().push(asked);
        match self.holds.lock().unwrap().get(path) {
            Some(body) => Ok(answered(200, body)),
            None => Err(OutboundError::AuthorityUnavailable.into()),
        }
    }

    async fn pause(
        &self,
        method: Method,
        path: &str,
        body: Body,
    ) -> Result<OutResponse, EngineError> {
        let text = match &body {
            Body::None => String::new(),
            Body::Json(text) => text.clone(),
            Body::Form(fields) => fields
                .iter()
                .map(|(k, v)| format!("{k}={v}"))
                .collect::<Vec<_>>()
                .join("&"),
            _ => panic!("another body"),
        };
        let line = format!("{method:?} {path} {text}");
        self.changed.lock().unwrap().push(line.trim_end().into());
        if let Some(status) = *self.refuses.lock().unwrap() {
            return Ok(answered(status, &json!({"secret": "do-not-repeat"})));
        }
        let mut holds = self.holds.lock().unwrap();
        match (self.of, body) {
            ("Bazarr", Body::Form(fields)) => {
                let on: Vec<String> = fields
                    .into_iter()
                    .map(|(_, v)| v)
                    .filter(|v| !v.is_empty())
                    .collect();
                holds.get_mut("/api/system/settings").unwrap()["general"]["enabled_providers"] =
                    json!(on);
            }
            ("Cleanuparr", Body::Json(text)) => {
                let set: serde_json::Map<String, Value> = serde_json::from_str(&text).unwrap();
                let held = holds.get_mut(path).unwrap().as_object_mut().unwrap();
                held.extend(set);
            }
            ("Maintainerr", Body::None) => {
                let (to, id) = path.rsplit_once('/').unwrap();
                let id: i64 = id.parse().unwrap();
                let groups = holds.get_mut("/api/rules").unwrap();
                for g in groups.as_array_mut().unwrap() {
                    if g["collectionId"] == id {
                        g["isActive"] = json!(to == "/api/collections/activate");
                    }
                }
            }
            (of, _) => panic!("{of} takes no such change"),
        }
        Ok(answered(200, &json!({})))
    }
}

fn service(of: &Registration, answers: &[(&str, Value)]) -> (Arc<dyn Upkeep>, Arc<Fake>) {
    let fake = Arc::new(Fake {
        of: of.manifest.name,
        holds: Mutex::new(
            answers
                .iter()
                .map(|(path, body)| ((*path).to_string(), body.clone()))
                .collect(),
        ),
        asked: Mutex::default(),
        changed: Mutex::default(),
        refuses: Mutex::default(),
    });
    (of.connect("one".into(), fake.clone()), fake)
}

#[test]
fn each_changes_its_own_work_only_and_only_once_allowed() {
    let base = "https://media.example.org/one";
    for of in [&BAZARR, &MAINTAINERR, &CLEANUPARR] {
        let name = of.manifest.name;
        check_manifest(of.manifest).unwrap();
        check_calls(&of.calls()).unwrap();
        let actions: Vec<&str> = of.manifest.actions.iter().map(|a| a.id).collect();
        assert_eq!(actions, [PAUSE_WORK], "{name}");

        let mut rules = Allowlist::default();
        rules.allow_integration("one", base, of.calls()).unwrap();
        let form = |fields: &[(&str, &str)]| {
            Body::Form(
                fields
                    .iter()
                    .map(|(k, v)| ((*k).to_string(), (*v).to_string()))
                    .collect(),
            )
        };
        let text = |v: Value| Body::Json(v.to_string());
        let clock = json!({"enabled": false, "cronExpression": "0 0 * * * ?", "useAdvancedScheduling": false});
        let with = |more: Value| {
            let mut all = clock.as_object().unwrap().clone();
            all.extend(more.as_object().unwrap().clone());
            Value::Object(all)
        };
        // A method, a path, a body, and whether it passes once the owner allowed it.
        let calls: Vec<(Method, &str, Body, bool)> = match name {
            "Bazarr" => vec![
                (
                    Method::Post,
                    "/api/system/settings",
                    form(&[("settings-general-enabled_providers", "")]),
                    true,
                ),
                (
                    Method::Post,
                    "/api/system/settings",
                    form(&[("settings-auth-apikey", "x")]),
                    false,
                ),
                (
                    Method::Post,
                    "/api/system/settings",
                    form(&[
                        ("settings-general-enabled_providers", ""),
                        ("settings-auth-apikey", "x"),
                    ]),
                    false,
                ),
                (Method::Post, "/api/system/settings", form(&[]), false),
            ],
            "Maintainerr" => vec![
                (
                    Method::Get,
                    "/api/collections/deactivate/7",
                    Body::None,
                    true,
                ),
                (Method::Get, "/api/collections/activate/7", Body::None, true),
                (Method::Get, "/api/collections/handle/7", Body::None, false),
                (
                    Method::Get,
                    "/api/collections/deactivate/all",
                    Body::None,
                    false,
                ),
            ],
            _ => vec![
                (
                    Method::Put,
                    "/api/configuration/queue_cleaner",
                    text(with(json!({"failedImport": {"maxStrikes": 3}}))),
                    true,
                ),
                (
                    Method::Put,
                    "/api/configuration/download_cleaner",
                    text(with(json!({"ignoredDownloads": []}))),
                    true,
                ),
                (
                    Method::Put,
                    "/api/configuration/download_cleaner",
                    text(with(json!({"clients": []}))),
                    false,
                ),
                (
                    Method::Put,
                    "/api/configuration/malware_blocker",
                    text(clock.clone()),
                    false,
                ),
            ],
        };
        let passes = |rules: &Allowlist, call: &(Method, &str, Body, bool)| {
            rules
                .check_call(call.0, &format!("{base}{}", call.1), &call.2)
                .is_ok()
        };
        for call in &calls {
            assert!(!passes(&rules, call), "{name} before: {}", call.1);
        }
        rules.switch("one").unwrap().set_actions([PAUSE_WORK]);
        for call in &calls {
            assert_eq!(
                passes(&rules, call),
                call.3,
                "{name}: {} {:?}",
                call.1,
                call.2
            );
        }
    }
}

/// Names and whether each is on.
fn on(work: &[Work]) -> Vec<(&str, bool)> {
    work.iter().map(|w| (w.name.as_str(), w.on)).collect()
}

fn changed(fake: &Fake) -> Vec<String> {
    std::mem::take(&mut *fake.changed.lock().unwrap())
}

#[tokio::test]
async fn bazarr_s_sources_go_off_and_come_back() {
    let (service, fake) = service(&BAZARR, &bazarr());
    let was = service.work().await.unwrap();
    assert_eq!(
        on(&was),
        [
            ("OpenSubtitles.com", true),
            ("Whisper", true),
            ("new_one", true)
        ]
    );
    assert!(service.turn(&was, false).await.unwrap().is_empty());
    assert_eq!(
        changed(&fake),
        ["Post /api/system/settings settings-general-enabled_providers="]
    );
    assert!(service.work().await.unwrap().is_empty() && !service.working().await.unwrap());
    // Nothing to turn off twice.
    assert!(service.turn(&was, false).await.unwrap().is_empty());
    assert!(changed(&fake).is_empty());

    // One was turned on there meanwhile, by hand, beside one of Singularr's: both stay, once.
    fake.holds
        .lock()
        .unwrap()
        .get_mut("/api/system/settings")
        .unwrap()["general"]["enabled_providers"] = json!(["another", "whisperai"]);
    assert!(service.turn(&was, true).await.unwrap().is_empty());
    let name = "settings-general-enabled_providers";
    assert_eq!(
        changed(&fake),
        [format!(
            "Post /api/system/settings {name}=another&{name}=whisperai&{name}=opensubtitlescom&{name}=new_one"
        )]
    );

    // Only one of them off: the others stay as they are.
    assert!(service.turn(&was[1..2], false).await.unwrap().is_empty());
    assert_eq!(
        on(&service.work().await.unwrap()),
        [
            ("another", true),
            ("OpenSubtitles.com", true),
            ("new_one", true)
        ]
    );
}

#[tokio::test]
async fn cleanuparr_s_cleaners_go_off_with_their_settings_kept() {
    let (service, fake) = service(&CLEANUPARR, &cleanuparr());
    let was = service.work().await.unwrap();
    assert_eq!(
        on(&was),
        [
            ("Failed, stalled and slow downloads", true),
            ("Finished downloads", true)
        ]
    );
    // What stops with it and Singularr does not do is said.
    assert!(was[0].also.is_none(), "{:?}", was[0].also);
    assert!(
        was[1]
            .also
            .as_ref()
            .unwrap()
            .starts_with("Singularr has nothing like: ")
    );
    let before = fake.holds.lock().unwrap().clone();
    assert!(service.turn(&was, false).await.unwrap().is_empty());
    let sent = changed(&fake);
    assert_eq!(sent.len(), 2, "{sent:?}");
    let body = |line: &str| -> Value {
        serde_json::from_str(line.splitn(3, ' ').nth(2).unwrap()).unwrap()
    };
    // The queue cleaner takes its whole record back, with the one switch changed.
    assert!(sent[0].starts_with("Put /api/configuration/queue_cleaner "));
    let mut whole = before["/api/configuration/queue_cleaner"].clone();
    whole["enabled"] = json!(false);
    assert_eq!(body(&sent[0]), whole);
    // The download cleaner takes its own settings alone: its clients are not its to send.
    assert!(sent[1].starts_with("Put /api/configuration/download_cleaner "));
    assert!(body(&sent[1]).get("clients").is_none());
    assert!(!service.working().await.unwrap());

    assert!(service.turn(&was, true).await.unwrap().is_empty());
    assert_eq!(*fake.holds.lock().unwrap(), before);
}

#[tokio::test]
async fn maintainerr_s_rules_go_off_one_by_one() {
    let mut second = group("Never played", "movie", 0, 7, &[when([0, 43], 2, 3, "1")]);
    second["collectionId"] = json!(2);
    let mut off = group("Off already", "movie", 0, 7, &[when([0, 43], 2, 3, "1")]);
    (off["collectionId"], off["isActive"]) = (json!(3), json!(false));
    let (service, fake) = service(
        &MAINTAINERR,
        &maintainerr(json!([
            group("Watched", "movie", 0, 7, &[when([0, 43], 2, 3, "1")]),
            second,
            off
        ])),
    );
    let was = service.work().await.unwrap();
    assert_eq!(
        on(&was),
        [
            ("Watched", true),
            ("Never played", true),
            ("Off already", false)
        ]
    );
    // The plan names a rule by the same id, so a guide can turn off those that come over.
    let rules = service.plan().await.unwrap().removals.unwrap().rules;
    assert_eq!(rules[1].id.as_deref(), Some(was[1].id.as_str()));
    assert!(was[0].also.as_ref().unwrap().contains("3 titles anew"));
    assert!(was[2].also.is_none());

    assert!(service.turn(&was[..1], false).await.unwrap().is_empty());
    assert_eq!(changed(&fake), ["Get /api/collections/deactivate/1"]);
    assert!(service.turn(&was, false).await.unwrap().is_empty());
    assert_eq!(changed(&fake), ["Get /api/collections/deactivate/2"]);
    assert!(service.turn(&was[..2], true).await.unwrap().is_empty());
    assert_eq!(
        changed(&fake),
        [
            "Get /api/collections/activate/1",
            "Get /api/collections/activate/2"
        ]
    );
    assert_eq!(
        on(&service.work().await.unwrap())[2],
        ("Off already", false)
    );

    // A rule deleted there meanwhile is no reason to fail the way back.
    fake.holds
        .lock()
        .unwrap()
        .insert("/api/rules".into(), json!([]));
    assert!(service.turn(&was[..2], true).await.unwrap().is_empty());
    assert!(changed(&fake).is_empty());
}

#[tokio::test]
async fn a_refused_change_says_so_and_repeats_nothing() {
    let rules = json!([group("Watched", "movie", 0, 7, &[when([0, 43], 2, 3, "1")])]);
    for (of, answers) in [
        (&BAZARR, bazarr()),
        (&CLEANUPARR, cleanuparr()),
        (&MAINTAINERR, maintainerr(rules)),
    ] {
        let (service, fake) = service(of, &answers);
        let was = service.work().await.unwrap();
        *fake.refuses.lock().unwrap() = Some(401);
        let why = service.turn(&was, false).await.unwrap_err();
        assert!(matches!(why, EngineError::NotSent { .. }), "{why}");
        assert!(why.to_string().contains("401") && !why.to_string().contains("do-not-repeat"));
        assert_eq!(changed(&fake).len(), 1, "{}", of.manifest.name);
        assert_eq!(on(&service.work().await.unwrap()), on(&was));
    }
}

fn bazarr() -> Vec<(&'static str, Value)> {
    vec![
        (
            "/api/system/status",
            json!({"data": {"bazarr_version": "1.6.3", "sonarr_version": "4.0"}}),
        ),
        (
            "/api/system/settings",
            json!({"general": {"enabled_providers": ["opensubtitlescom", "whisperai", "new_one"],
                "minimum_score": 65, "minimum_score_movie": 80, "upgrade_subs": false,
                "days_to_upgrade_subs": 7, "use_embedded_subs": true, "ignore_pgs_subs": true,
                "ignore_vobsub_subs": true, "wanted_search_frequency": 6,
                "wanted_search_frequency_movie": 876_000, "use_sonarr": true, "use_radarr": true},
                "opensubtitlescom": {"password": "not-kept"}}),
        ),
        (
            "/api/system/languages/profiles",
            json!([
                {"profileId": 1, "name": "English", "items": [
                    {"id": 1, "language": "en", "hi": "False", "forced": "False"}]},
                {"profileId": 2, "name": "Both", "items": [
                    {"id": 1, "language": "en", "hi": "True", "forced": "False"},
                    {"id": 2, "language": "de", "hi": "False", "forced": "True"}]},
                {"profileId": 3, "name": "Unused", "items": []}
            ]),
        ),
        (
            "/api/badges",
            json!({"episodes": 80, "movies": 105, "providers": 0}),
        ),
        (
            "/api/movies",
            json!({"data": [{"profileId": 1, "title": "A"}, {"profileId": 2, "title": "B"},
                {"profileId": 2, "title": "C"}, {"profileId": null, "title": "D"}], "total": 4}),
        ),
        (
            "/api/series",
            json!({"data": [{"profileId": 1}], "total": 1}),
        ),
        (
            "/api/movies/history",
            json!({"data": [{"action": 1, "title": "The Sting II", "timestamp": "10 hours ago",
                "parsed_timestamp": "01/01/27 01:25:17",
                "description": "English subtitles downloaded with a score of 91.11%."}]}),
        ),
        (
            "/api/episodes/history",
            json!({"data": [{"action": 5, "seriesTitle": "The Lazarus Project",
                "episode_number": "2x6", "timestamp": "3 days ago",
                "parsed_timestamp": "12/28/26 16:42:56", "description": null}]}),
        ),
    ]
}

#[tokio::test]
async fn bazarr_says_what_it_fetches_and_for_how_many_titles() {
    let (service, fake) = service(&BAZARR, &bazarr());
    assert_eq!(
        service.status().await.unwrap().version.as_deref(),
        Some("1.6.3")
    );
    let plan = service.plan().await.unwrap();
    assert!(plan.working && plan.removals.is_none() && plan.downloads.is_none());
    assert!(service.working().await.unwrap());
    let subtitles = plan.subtitles.unwrap();
    assert_eq!(
        subtitles.sources,
        ["OpenSubtitles.com", "Whisper", "new_one"]
    );
    assert_eq!(
        (subtitles.embedded.as_str(), subtitles.upgrade_days),
        ("text", None)
    );
    let [movies, shows] = &subtitles.scopes[..] else {
        panic!("{:?}", subtitles.scopes)
    };
    // Its schedule for movies is off, and it still fetches for every new one.
    assert_eq!(
        (movies.kind, movies.working, movies.least, movies.missing),
        (UpkeepKind::Movie, true, 80, 105)
    );
    assert!(shows.working && shows.least == 65);
    let names: Vec<(&str, u32)> = movies
        .profiles
        .iter()
        .map(|p| (p.name.as_str(), p.titles))
        .collect();
    assert_eq!(
        (names, movies.without),
        (vec![("Both", 2), ("English", 1)], 1)
    );
    let wants: Vec<(&str, &str)> = movies.profiles[0]
        .wants
        .iter()
        .map(|w| (w.language.as_str(), w.form.as_str()))
        .collect();
    assert_eq!(wants, [("en", "sdh"), ("de", "forced")]);
    assert!(
        fake.asked
            .lock()
            .unwrap()
            .contains(&"/api/movies?start=0&length=500".to_string())
    );
}

#[tokio::test]
async fn bazarr_s_last_subtitles_come_newest_first() {
    let (service, _) = service(&BAZARR, &bazarr());
    let acts = service.lately(5).await.unwrap();
    let shown: Vec<(&str, Option<&str>)> = acts
        .iter()
        .map(|a| (a.title.as_str(), a.when.as_deref()))
        .collect();
    assert_eq!(
        shown,
        [
            ("The Sting II", Some("10 hours ago")),
            ("The Lazarus Project 2x6", Some("3 days ago"))
        ]
    );
    assert_eq!(acts[1].what, "Subtitles synchronized");
}

fn stored(rules: &[Value]) -> Value {
    rules
        .iter()
        .map(|r| json!({"ruleJson": r.to_string(), "isActive": true}))
        .collect()
}

fn maintainerr(groups: Value) -> Vec<(&'static str, Value)> {
    let prop = |id: i64, name: &str, human: &str, kind: &str| json!({"id": id, "name": name, "humanName": human, "type": {"key": kind}});
    vec![
        ("/api/app/status", json!({"status": 1, "version": "3.36.0"})),
        ("/api/rules", groups),
        (
            "/api/rules/constants",
            json!({"applications": [
                {"id": 0, "name": "Plex", "props": [
                    prop(0, "addDate", "Date added", "1"),
                    prop(5, "viewCount", "Times viewed", "0"),
                    prop(31, "rating_imdb", "IMDb rating (scale 1-10)", "0"),
                    prop(43, "isWatched", "Is Watched", "3"),
                    prop(47, "lastPlayedAt", "Last play date (including unfinished)", "1"),
                    prop(49, "sw_allEpisodesSeenBySinceAdded",
                        "[list] Users that watched every episode since added", "4")]},
                {"id": 3, "name": "Seerr", "props": [
                    prop(0, "addUser", "Requested by user", "2"),
                    prop(6, "isRequested", "Requested in Seerr", "3")]}
            ]}),
        ),
        (
            "/api/rules/exclusion",
            json!([
                {"id": 1, "mediaServerId": "501", "tmdbId": 11, "parent": null},
                {"id": 2, "mediaServerId": "777", "tmdbId": null, "parent": 500}
            ]),
        ),
        (
            "/api/collections",
            json!([{"id": 1, "title": "Requests, watched", "mediaCount": 3},
                {"id": 2, "title": "Never played", "media": [{}, {}]}]),
        ),
        (
            "/api/collections/logs/1/content/1",
            json!({"totalSize": 1, "items": [
                {"id": 1, "timestamp": "2026-12-30T04:00:12.000Z", "message": "Added \"The Lake\""}]}),
        ),
        (
            "/api/collections/logs/2/content/1",
            json!({"totalSize": 1, "items": [
                {"id": 2, "timestamp": "2026-12-31 08:00:00", "message": "Removed \"Old One\""}]}),
        ),
    ]
}

fn group(name: &str, kind: &str, action: i64, after: i64, rules: &[Value]) -> Value {
    json!({"id": 1, "name": name, "isActive": true, "collectionId": 1, "dataType": kind,
        "rules": stored(rules), "collection": {"arrAction": action, "deleteAfterDays": after}})
}

/// A condition against a value: what it compares, how, and with what.
fn when(first: [i64; 2], action: i64, kind: i64, value: &str) -> Value {
    json!({"operator": "0", "action": action, "firstVal": first, "section": 0,
        "customVal": {"ruleTypeId": kind, "value": value}})
}

#[tokio::test]
async fn maintainerr_s_rules_are_read_as_reasons_and_in_words() {
    let requested = when([3, 6], 2, 3, "1");
    let (service, _) = service(
        &MAINTAINERR,
        &maintainerr(json!([
            group(
                "Requests, watched",
                "season",
                5,
                3,
                &[
                    requested.clone(),
                    when([3, 0], 9, 2, "the-owner"),
                    when([0, 49], 16, 0, "0")
                ]
            ),
            group(
                "Requests, abandoned",
                "season",
                5,
                7,
                &[requested.clone(), when([0, 47], 5, 0, "10368000")]
            ),
            group(
                "Requests, never played",
                "movie",
                0,
                7,
                &[
                    requested,
                    when([0, 47], 19, 0, ""),
                    when([0, 0], 5, 0, "10368000")
                ]
            ),
            group("Badly rated", "movie", 0, 30, &[when([0, 31], 1, 0, "4")]),
            group(
                "Watched and badly rated",
                "movie",
                0,
                30,
                &[when([0, 43], 2, 3, "1"), when([0, 31], 1, 0, "4")]
            ),
            group("Only a list", "movie", 4, 30, &[when([0, 43], 2, 3, "1")]),
        ])),
    );
    let plan = service.plan().await.unwrap();
    assert!(plan.working);
    let removals = plan.removals.unwrap();
    let [watched, abandoned, never, rated, both, list] = &removals.rules[..] else {
        panic!("{:?}", removals.rules)
    };
    assert_eq!(
        watched.conditions,
        [
            "Seerr: requested in Seerr is yes",
            "Seerr: requested by user does not contain the-owner",
            "Plex: users that watched every episode since added has more entries than 0"
        ]
    );
    assert_eq!(
        (
            watched.reason,
            watched.requested,
            watched.wait_days,
            watched.waiting
        ),
        (Some(RemovalReason::Watched), true, 3, 3)
    );
    assert!(watched.left_out.is_empty() && watched.kind == UpkeepKind::Show);
    assert_eq!(
        watched.action,
        "Removes the season, and the show once it is empty"
    );
    for (rule, kind) in [(abandoned, UpkeepKind::Show), (never, UpkeepKind::Movie)] {
        assert_eq!(
            (rule.reason, rule.idle_days, rule.wait_days, rule.kind),
            (Some(RemovalReason::Unplayed), Some(120), 7, kind),
            "{}",
            rule.name
        );
        assert!(rule.left_out.is_empty(), "{:?}", rule.left_out);
    }
    assert_eq!(
        abandoned.conditions[1],
        "Plex: last play date (including unfinished) is before 120 days ago"
    );
    // A rating is no reason of Singularr's. Beside one of its reasons, it is named as left out.
    assert_eq!((rated.reason, rated.removes), (None, true));
    assert_eq!(both.reason, Some(RemovalReason::Watched));
    assert_eq!(
        both.left_out,
        ["Plex: IMDb rating (scale 1-10) is less than 4"]
    );
    assert!(list.reason.is_none() && !list.removes);

    let kept: Vec<(Option<&str>, Option<i64>)> = removals
        .kept
        .iter()
        .map(|k| (k.server_item.as_deref(), k.tmdb))
        .collect();
    assert_eq!(kept, [(Some("501"), Some(11)), (Some("500"), None)]);
}

#[tokio::test]
async fn a_rule_of_either_or_and_one_that_cannot_be_read_stay_there() {
    let mut or = when([0, 47], 5, 0, "10368000");
    or["operator"] = json!("1");
    let mut odd = group("Odd", "movie", 0, 7, &[when([0, 43], 2, 3, "1")]);
    odd["rules"][0]["ruleJson"] = json!("not a rule");
    let (service, _) = service(
        &MAINTAINERR,
        &maintainerr(json!([
            group("Either", "movie", 0, 7, &[when([0, 43], 2, 3, "1"), or]),
            odd
        ])),
    );
    let rules = service.plan().await.unwrap().removals.unwrap().rules;
    assert!(rules.iter().all(|r| r.reason.is_none()), "{rules:?}");
    assert_eq!(
        rules[0].conditions[1],
        "or Plex: last play date (including unfinished) is before 120 days ago"
    );
}

#[tokio::test]
async fn maintainerr_s_last_acts_come_from_every_collection() {
    let (service, fake) = service(&MAINTAINERR, &maintainerr(json!([])));
    let acts = service.lately(10).await.unwrap();
    let shown: Vec<(&str, &str)> = acts
        .iter()
        .map(|a| (a.title.as_str(), a.what.as_str()))
        .collect();
    assert_eq!(
        shown,
        [
            ("Never played", "Removed \"Old One\""),
            ("Requests, watched", "Added \"The Lake\"")
        ]
    );
    assert!(
        fake.asked
            .lock()
            .unwrap()
            .contains(&"/api/collections/logs/1/content/1?size=10".to_string())
    );
    assert!(!service.plan().await.unwrap().working && !service.working().await.unwrap());
}

fn cleanuparr() -> Vec<(&'static str, Value)> {
    vec![
        (
            "/api/status",
            json!({"application": {"version": "2.11.5", "startTime": "2027-01-01T00:00:00Z"}}),
        ),
        (
            "/api/configuration/queue_cleaner",
            json!({"enabled": true, "cronExpression": "0 0/5 * * * ?",
                "failedImport": {"maxStrikes": 3, "patterns": []},
                "downloadingMetadataMaxStrikes": 0}),
        ),
        (
            "/api/queue-rules/stall",
            json!([{"name": "Off", "enabled": false, "maxStrikes": 9},
                {"name": "All", "enabled": true, "maxStrikes": 5}]),
        ),
        ("/api/queue-rules/slow", json!([])),
        (
            "/api/configuration/download_cleaner",
            json!({"enabled": true, "clients": [{"downloadClientName": "q",
                "seedingRules": [
                    {"name": "films", "maxRatio": -1, "minSeedTime": 0, "maxSeedTime": 72},
                    {"name": "tv", "maxRatio": 2, "minSeedTime": 24, "maxSeedTime": -1}],
                "deadTorrentConfig": {"enabled": true}}]}),
        ),
        (
            "/api/configuration/malware_blocker",
            json!({"enabled": false}),
        ),
        (
            "/api/events",
            json!({"items": [{"timestamp": "2027-01-01T04:00:00Z", "eventType": "DownloadCleaned",
                "message": "Cleaned after seeding", "itemTitle": "The Lake", "isDryRun": true}],
                "page": 1, "totalCount": 1}),
        ),
    ]
}

#[tokio::test]
async fn cleanuparr_says_which_jobs_singularr_does_too() {
    let (service, _) = service(&CLEANUPARR, &cleanuparr());
    let plan = service.plan().await.unwrap();
    assert!(plan.working && service.working().await.unwrap());
    let downloads = plan.downloads.unwrap();
    // The longest of its rules: a takeover shares nothing for a shorter time than before.
    assert_eq!(
        (downloads.seed_hours, downloads.seed_ratio),
        (Some(72), Some(2.0))
    );
    let on: Vec<(&str, bool, &str)> = downloads
        .jobs
        .iter()
        .filter(|j| j.working)
        .map(|j| (j.id.as_str(), j.shared, j.detail.as_str()))
        .collect();
    assert_eq!(
        on,
        [
            ("failed", true, "After 3 strikes"),
            ("stalled", true, "After 5 strikes"),
            ("finished", true, "Shared for 72 hours, or up to ratio 2"),
            ("dead", false, on[3].2)
        ]
    );
    let acts = service.lately(5).await.unwrap();
    assert_eq!(acts.len(), 1);
    assert!(acts[0].trial && acts[0].at.is_some() && acts[0].title == "The Lake");
}

#[tokio::test]
async fn another_answer_is_not_repeated() {
    let (service, _) = service(
        &CLEANUPARR,
        &[("/api/status", json!({"secret": "do-not-repeat"}))],
    );
    let why = service.status().await.unwrap_err().to_string();
    assert!(why.contains("Cleanuparr") && !why.contains("do-not-repeat"));
}
