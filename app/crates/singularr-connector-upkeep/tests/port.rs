//! The three services against answers of their own shape, with everything private left out.
use serde_json::{Value, json};
use singularr_connector_upkeep::{BAZARR, CLEANUPARR, MAINTAINERR, Registration};
use singularr_sdk::async_trait;
use singularr_sdk::error::OutboundError;
use singularr_sdk::http::{OutResponse, QueryEndpoint, check_calls};
use singularr_sdk::testkit::check_manifest;
use singularr_sdk::upkeep::{RemovalReason, Upkeep, UpkeepKind};
use std::collections::HashMap;
use std::sync::{Arc, Mutex};

type Asked = Arc<Mutex<Vec<String>>>;

struct Reply {
    path: String,
    body: Option<Value>,
    asked: Asked,
}

#[async_trait]
impl QueryEndpoint for Reply {
    async fn get(&self, params: &[(&str, String)]) -> Result<OutResponse, OutboundError> {
        let query: Vec<String> = params.iter().map(|(k, v)| format!("{k}={v}")).collect();
        self.asked
            .lock()
            .unwrap()
            .push(format!("{}?{}", self.path, query.join("&")));
        let body = self
            .body
            .clone()
            .ok_or(OutboundError::AuthorityUnavailable)?;
        Ok(OutResponse {
            status: 200,
            headers: vec![],
            body: body.to_string().into_bytes(),
        })
    }
}

fn service(of: &Registration, answers: &[(&str, Value)]) -> (Arc<dyn Upkeep>, Asked) {
    let answers: HashMap<String, Value> = answers
        .iter()
        .map(|(path, body)| ((*path).to_string(), body.clone()))
        .collect();
    let asked = Asked::default();
    let log = asked.clone();
    let service = of.connect("one".into(), move |path| {
        Arc::new(Reply {
            path: path.to_string(),
            body: answers.get(path).cloned(),
            asked: log.clone(),
        })
    });
    (service, asked)
}

#[test]
fn each_reads_and_changes_nothing() {
    for of in [&BAZARR, &MAINTAINERR, &CLEANUPARR] {
        check_manifest(of.manifest).unwrap();
        check_calls(&of.calls()).unwrap();
        assert!(of.manifest.actions.is_empty(), "{}", of.manifest.name);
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
    let (service, asked) = service(&BAZARR, &bazarr());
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
    // A hundred years between two searches is how Bazarr writes "never".
    assert_eq!(
        (movies.kind, movies.working, movies.least, movies.missing),
        (UpkeepKind::Movie, false, 80, 105)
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
        asked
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
    let (service, asked) = service(&MAINTAINERR, &maintainerr(json!([])));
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
        asked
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
