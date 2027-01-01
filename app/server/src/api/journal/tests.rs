use super::*;
use serde_json::json;

fn names() -> Names {
    Names {
        integrations: BTreeMap::from([
            ("radarr".to_string(), "Radarr HD".to_string()),
            ("sonarr".to_string(), "Sonarr".to_string()),
            ("qbittorrent".to_string(), "qBittorrent".to_string()),
            ("seerr".to_string(), "Seerr".to_string()),
            ("bridge".to_string(), "The Bridge".to_string()),
        ]),
        titles: BTreeMap::from([(
            7,
            TitleRef {
                id: 7,
                kind: "show".to_string(),
                tmdb_id: Some(1396),
                title: "Breaking Bad".to_string(),
                year: Some(2008),
            },
        )]),
        portal: "Family Requests".to_string(),
    }
}

fn ev(kind: &str, subject_type: &str, subject_id: &str, actor: &str, body: Value) -> Event {
    Event {
        id: 42,
        at: "2026-11-23T18:00:00Z".parse().unwrap(),
        kind: kind.to_string(),
        subject_type: subject_type.to_string(),
        subject_id: subject_id.to_string(),
        actor: actor.to_string(),
        cause: Some(41),
        body,
    }
}

fn copy(quality: &str, group: &str, score: i64) -> Value {
    json!({"copy_id": 3, "relative_path": "S01/e.mkv", "release_name": "Show.S01E01.1080p.WEB-DL-GRP",
           "size_bytes": 3_221_225_472_i64, "lane": "shows-hd", "quality": quality, "group": group,
           "edition": null, "score": score})
}

/// The body the outbox gives an event of a processing send's act: the act, then the send's words.
fn act_body(state: &str, error: Option<&str>) -> Value {
    let mut b = json!({"act": 9, "integration": "bridge", "action": "send", "state": state,
                       "title_id": 7, "title": "Breaking Bad", "kind": "show", "tmdb_id": 1396,
                       "file": "Breaking Bad - S01E03.mkv", "flow": "convert",
                       "flow_label": "Convert to HEVC", "service": "bridge"});
    if let Some(error) = error {
        b["error"] = json!(error);
    }
    if state == "failed" {
        b["error_class"] = json!("by_hand");
    }
    b
}

/// One event of every kind the server writes, with the body its writer gives it.
fn every_kind() -> Vec<Event> {
    let subject = json!({"title_id": 7, "title": "Breaking Bad", "library": "sonarr", "engine": "sonarr", "season": 1, "episodes": [3]});
    let with = |extra: Value| {
        let mut b = subject.clone();
        b.as_object_mut()
            .unwrap()
            .extend(extra.as_object().unwrap().clone());
        b
    };
    let download = json!({"hash": "AB12", "name": "Show.S01E03.1080p.WEB-DL-GRP", "category": "tv",
                          "state": "stalledDL", "progress": 0.4, "size_bytes": 1000, "owner": "sonarr",
                          "owner_source": "queue", "title_id": 7});
    let request = json!({"site": "plex", "seerr_id": 9, "kind": "show", "title": "Breaking Bad", "tmdb_id": 1396,
                         "title_id": 7, "requested_by": "Sam", "status": "pending", "is_4k": false, "seasons": [1, 2]});
    let mut changed = request.clone();
    changed["from"] = json!("pending");
    changed["to"] = json!("approved");
    vec![
        ev(
            "title_added",
            "title",
            "7",
            "sync:sonarr",
            json!({"title_id": 7, "title": "Breaking Bad", "kind": "show", "year": 2008, "tmdb_id": 1396, "library": "sonarr", "engine": "sonarr", "lane": "shows-hd", "new_to_catalog": true}),
        ),
        ev(
            "title_number_changed",
            "title",
            "7",
            "metadata",
            json!({"title_id": 7, "kind": "show", "tmdb_id": 1_000_000_081_189_i64, "title": "Breaking Bad",
                   "before": 1396, "after": 1_000_000_081_189_i64, "found_by": "tvdb", "source": "TVDB"}),
        ),
        ev(
            "title_removed",
            "title",
            "7",
            "sync:sonarr",
            json!({"title_id": 7, "title": "Breaking Bad", "kind": "show", "library": "sonarr", "engine": "sonarr", "gone_from_catalog": true}),
        ),
        ev(
            "copy_added",
            "copy",
            "3",
            "sync:sonarr",
            with(
                json!({"copy_id": 3, "quality": "WEBDL-1080p", "group": "GRP", "size_bytes": 3_221_225_472_i64, "score": 120, "protections": []}),
            ),
        ),
        ev(
            "copy_imported",
            "copy",
            "5",
            "imports",
            json!({"copy_id": 5, "title_id": 7, "kind": "show", "tmdb_id": 1396, "title": "Breaking Bad", "library": "library-1",
                   "file": "Breaking Bad - S01E03.mkv", "size_bytes": 3_221_225_472_i64}),
        ),
        ev(
            "copy_replaced",
            "copy",
            "4",
            "sync:sonarr",
            with(
                json!({"old": copy("HDTV-1080p", "OLD", 40), "new": copy("WEBDL-1080p", "GRP", 120), "score_delta": 80}),
            ),
        ),
        ev(
            "copy_removed",
            "copy",
            "3",
            "sync:sonarr",
            with(copy("WEBDL-1080p", "GRP", 120)),
        ),
        ev(
            "copy_changed",
            "copy",
            "3",
            "sync:sonarr",
            with(
                json!({"changed": ["size_bytes", "score"], "old": copy("WEBDL-1080p", "GRP", 120), "new": copy("WEBDL-1080p", "GRP", 130)}),
            ),
        ),
        ev(
            "score_changed",
            "copy",
            "3",
            "policy",
            json!({"title_id": 7, "title": "Breaking Bad", "library": "sonarr", "engine": "sonarr", "lane": "shows-hd", "release_name": "x", "old_score": 120, "new_score": 150, "delta": 30}),
        ),
        ev(
            "untracked_file_found",
            "title",
            "7",
            "scan:movies",
            json!({"title_id": 7, "title": "Breaking Bad", "engine": "radarr", "library": "radarr", "file_name": "Movie {edition-Director's Cut}.mkv", "size_bytes": 10, "edition": "directors-cut", "edition_label": "Director's Cut"}),
        ),
        ev(
            "untracked_file_gone",
            "title",
            "7",
            "scan:movies",
            json!({"title_id": 7, "engine": "radarr", "file_name": "Movie.mkv", "edition": "theatrical"}),
        ),
        ev(
            "download_added",
            "download",
            "AB12",
            "sync:qbittorrent",
            download.clone(),
        ),
        ev(
            "download_completed",
            "download",
            "AB12",
            "sync:qbittorrent",
            download.clone(),
        ),
        ev("download_stuck", "download", "AB12", "sync:qbittorrent", {
            let mut d = download.clone();
            d["reason"] = json!("No seeds for 3 days");
            d
        }),
        ev(
            "download_orphaned",
            "download",
            "AB12",
            "sync:qbittorrent",
            {
                let mut d = download.clone();
                d["reason"] = json!("No manager's queue or grab history has it");
                d
            },
        ),
        ev(
            "download_removed",
            "download",
            "AB12",
            "sync:qbittorrent",
            download,
        ),
        ev(
            "engine_down",
            "engine",
            "radarr",
            "sync:radarr",
            json!({"engine": "radarr", "pass": "titles", "error": "10.0.0.61:7878 answered 503 for /api/v3/movie", "first_contact": false}),
        ),
        ev(
            "engine_up",
            "engine",
            "radarr",
            "sync:radarr",
            json!({"engine": "radarr", "pass": "titles", "version": "6.0.4", "first_contact": true}),
        ),
        ev(
            "integration_access_changed",
            "engine",
            "radarr",
            "user:owner@example.org",
            json!({"integration": "radarr", "name": "Radarr HD", "from": "read", "to": "act"}),
        ),
        ev(
            "service_connection_changed",
            "integration",
            "opensubtitles",
            "user:owner@example.org",
            json!({"name": "OpenSubtitles.com", "revision": 1, "connected": true}),
        ),
        ev(
            "processing_sent",
            "title",
            "7",
            "user:owner@example.org",
            json!({"title_id": 7, "title": "Breaking Bad", "kind": "show", "tmdb_id": 1396, "file": "Breaking Bad - S01E03 - And the Bag's in the River.mkv", "flow": "convert", "flow_label": "Convert to HEVC", "mode": "convert-hd", "service": "bridge", "job": "j-17", "run": "bridge:j-17", "season": 1, "episodes": [3]}),
        ),
        ev(
            "act_requested",
            "title",
            "7",
            "user:owner@example.org",
            act_body("pending", None),
        ),
        ev(
            "act_sent",
            "title",
            "7",
            "user:owner@example.org",
            act_body("sent", None),
        ),
        ev(
            "act_unknown",
            "title",
            "7",
            "user:owner@example.org",
            act_body("unknown", Some("No clear answer")),
        ),
        ev(
            "act_confirmed",
            "title",
            "7",
            "user:owner@example.org",
            act_body("confirmed", None),
        ),
        ev(
            "act_failed",
            "title",
            "7",
            "user:owner@example.org",
            act_body("failed", Some("Not sent")),
        ),
        ev(
            "act_cancelled",
            "title",
            "7",
            "user:owner@example.org",
            act_body("cancelled", Some("Cancelled")),
        ),
        ev(
            "act_resent",
            "title",
            "7",
            "rule:4",
            act_body("pending", None),
        ),
        ev(
            "processing_protection_set",
            "title",
            "7",
            "user:owner@example.org",
            json!({"kind":"movie","tmdb_id":603}),
        ),
        ev(
            "processing_protection_cleared",
            "title",
            "7",
            "user:owner@example.org",
            json!({"kind":"movie","tmdb_id":603}),
        ),
        ev(
            "processing_rule_saved",
            "rule",
            "3",
            "user:owner@example.org",
            json!({"rule": 3, "name": "HEVC for old files", "version": 2, "enabled": true, "when": "import", "service": "bridge", "flow": "convert", "created": false}),
        ),
        ev(
            "processing_rule_removed",
            "rule",
            "3",
            "user:owner@example.org",
            json!({"rule": 3, "name": "HEVC for old files", "version": 2, "enabled": false, "when": "import", "service": "bridge", "flow": "convert"}),
        ),
        ev(
            "processing_flow_saved",
            "flow",
            "convert-hevc",
            "file:convert-hevc.toml",
            json!({"key": "convert-hevc", "name": "Convert to HEVC", "version": 2, "source": "file", "steps_hash": "f0f5980c"}),
        ),
        ev(
            "processing_flow_applied",
            "flow",
            "convert-hevc",
            "user:owner@example.org",
            json!({"key": "convert-hevc", "name": "Convert to HEVC", "version": 2, "hash": "ab12", "kind": "apply", "apply": 1, "service": "worker", "removed": []}),
        ),
        ev(
            "processing_flow_apply_failed",
            "flow",
            "convert-hevc",
            "user:owner@example.org",
            json!({"key": "convert-hevc", "name": "Convert to HEVC", "version": 2, "kind": "apply", "apply": 2, "service": "worker", "act": 9, "label": "Write of singularr-convert-hevc", "reason": "Not written"}),
        ),
        ev(
            "processing_flow_in_tdarr",
            "flow",
            "convert-hevc",
            "sync",
            json!({"key": "convert-hevc", "name": "Convert to HEVC", "service": "worker", "from": "available", "to": "degraded"}),
        ),
        ev(
            "processing_flow_removed",
            "flow",
            "convert-hevc",
            "user:owner@example.org",
            json!({"key": "convert-hevc", "name": "Convert to HEVC"}),
        ),
        ev(
            "processing_run_started",
            "title",
            "1",
            "user:owner@example.org",
            json!({"run": "worker:20261128T120000Z-1a2b3c4d", "service": "worker", "flow": "convert-hevc", "flow_name": "Convert to HEVC", "class": "hand", "state": "queued", "file": "Arrival (2016).mkv"}),
        ),
        ev(
            "processing_run_changed",
            "title",
            "1",
            "sync",
            json!({"run": "worker:20261128T120000Z-1a2b3c4d", "service": "worker", "flow": "convert-hevc", "class": "hand", "state": "waiting", "file": "Arrival (2016).mkv"}),
        ),
        ev(
            "processing_run_closed",
            "title",
            "1",
            "sync",
            json!({"run": "worker:20261128T120000Z-1a2b3c4d", "service": "worker", "flow": "convert-hevc", "class": "hand", "state": "failed", "file": "Arrival (2016).mkv", "detail": "step 1 (video): the encode failed", "failure": "step", "step": 1}),
        ),
        ev(
            "processing_worker_changed",
            "engine",
            "worker",
            "user:owner@example.org",
            json!({"service": "worker", "act": "limits", "steps": 1, "node": "n1", "node_name": "Node One", "kind": "transcodeGpu", "from": 2, "to": 3}),
        ),
        ev(
            "integrations_pruned",
            "config",
            "integrations",
            "config",
            json!({"catalog": {"engines": ["radarr-old"], "copies": 12, "untracked_files": 0, "title_links": 12, "titles": 10, "libraries": 1}, "downloads": 0, "requests": 0, "accounts": 0, "engine_state": 1}),
        ),
        ev(
            "policy_loaded",
            "policy",
            "abc",
            "policy",
            json!({"hash": "abc", "name": "singularr-default", "version": "2026-11-23", "source": "builtin", "previous_hash": null, "traits": 24, "lanes": 4, "protections": 0}),
        ),
        ev(
            "policy_model_saved",
            "policy",
            "2",
            "user:owner@example.org",
            json!({"version": 2, "previous": 1, "action": "list_saved", "subject": "list:tier-1", "hash": "abc", "profiles": 4, "lists": 1, "rules": 0}),
        ),
        ev(
            "owner_setup_code_made",
            "owner_account",
            "1",
            "console",
            json!({}),
        ),
        ev(
            "owner_reset_code_made",
            "owner_account",
            "1",
            "console",
            json!({}),
        ),
        ev(
            "owner_account_created",
            "owner_account",
            "1",
            "user:owner@example.org",
            json!({}),
        ),
        ev(
            "owner_signed_in",
            "owner_session",
            "1",
            "user:owner@example.org",
            json!({"how":"password"}),
        ),
        ev(
            "owner_signed_out",
            "owner_session",
            "1",
            "user:owner@example.org",
            json!({}),
        ),
        ev(
            "owner_session_ended",
            "owner_session",
            "1",
            "user:owner@example.org",
            json!({}),
        ),
        ev(
            "owner_password_reset",
            "owner_account",
            "1",
            "user:owner@example.org",
            json!({"sessions_ended":2,"second_factor_removed":true}),
        ),
        ev(
            "owner_password_changed",
            "owner_account",
            "1",
            "user:owner@example.org",
            json!({"sessions_ended":1}),
        ),
        ev(
            "owner_second_factor_on",
            "owner_account",
            "1",
            "user:owner@example.org",
            json!({"recovery_codes":8}),
        ),
        ev(
            "owner_second_factor_off",
            "owner_account",
            "1",
            "user:owner@example.org",
            json!({}),
        ),
        ev(
            "owner_recovery_codes_made",
            "owner_account",
            "1",
            "user:owner@example.org",
            json!({"recovery_codes":8}),
        ),
        ev(
            "key_created",
            "key",
            "5",
            "user:owner@example.org",
            json!({"name": "Home dashboard", "prefix": "mq_c91e1234", "scopes": ["read", "library"]}),
        ),
        ev(
            "key_revoked",
            "key",
            "5",
            "user:owner@example.org",
            json!({"name": "Home dashboard", "prefix": "mq_c91e1234"}),
        ),
        ev(
            "request_added",
            "request",
            "9",
            "sync:seerr",
            request.clone(),
        ),
        ev(
            "request_status_changed",
            "request",
            "9",
            "sync:seerr",
            changed,
        ),
        ev("request_removed", "request", "9", "sync:seerr", request),
        ev(
            "request_fulfilled",
            "request_intent",
            "7",
            "imports",
            json!({"reference": "intent:7", "scope": "s1e3", "import": 12, "library": "series",
                   "title": "Breaking Bad", "tmdb": 1396}),
        ),
        ev(
            "request_recipient_invited",
            "request_recipient",
            "9",
            "user:owner@example.org",
            json!({"channel_id":8}),
        ),
        ev(
            "request_recipient_removed",
            "request_recipient",
            "9",
            "user:owner@example.org",
            json!({}),
        ),
        ev(
            "request_issue_changed",
            "request_intent",
            "42",
            "requests:viewer",
            json!({"issue":5,"stage":"issueOpened"}),
        ),
        ev(
            "request_issue_changed",
            "request_intent",
            "42",
            "user:owner@example.org",
            json!({"issue":5,"stage":"issueResolved"}),
        ),
        ev(
            "request_device_on",
            "request_device",
            "3",
            "requests:viewer",
            json!({"name":"Chrome on Android"}),
        ),
        ev(
            "request_letters_changed",
            "request_letters",
            "rules",
            "user:owner@example.org",
            json!({"server":2,"letters":["available"],"notices":["available"],"look":"poster","own_words":["available"]}),
        ),
        ev(
            "request_watchlist_permission",
            "request_viewer",
            "7",
            "user:owner@example.org",
            json!({"movies":true,"shows":false}),
        ),
        ev(
            "request_mail_retried",
            "request_update",
            "8",
            "user:owner@example.org",
            json!({"after_attempt":1}),
        ),
        ev(
            "seerr_transfer_applied",
            "seerr_transfer",
            "1",
            "user:owner@example.org",
            json!({"revision":2,"enabled":true,"history":4,"warnings":[]}),
        ),
        ev(
            "seerr_transfer_retired",
            "seerr_transfer",
            "1",
            "user:owner@example.org",
            json!({"revision":4}),
        ),
        ev(
            "seerr_transfer_reverted",
            "seerr_transfer",
            "1",
            "user:owner@example.org",
            json!({"revision":4}),
        ),
        ev(
            "seerr_reservation_released",
            "seerr_transfer",
            "1",
            "user:owner@example.org",
            json!({"revision":3,"request":501}),
        ),
        ev(
            "seerr_requests_moved",
            "seerr_transfer",
            "1",
            "user:owner@example.org",
            json!({"revision":4,"moved":2,"left":1}),
        ),
        ev(
            "request_intent_shadowed",
            "request_intent",
            "2",
            "requests:shadow",
            json!({"intent_id": 2, "site": "plex", "requested_by": "Sam", "kind": "show", "tmdb_id": 1396, "title": "Breaking Bad", "seasons": [3], "gate": "approve", "would_send": {}}),
        ),
        ev(
            "request_intent_failed",
            "request_intent",
            "3",
            "requests:shadow",
            json!({"intent_id": 3, "error": "The request could not be read."}),
        ),
        ev(
            "request_account_removed",
            "account",
            "4",
            "sync:seerr",
            json!({"site": "plex", "seerr_user_id": 4, "display_name": "Sam", "portal_access": "ended"}),
        ),
        ev(
            "album_added",
            "album",
            "11",
            "scan:music",
            json!({"artist": "Nina Simone", "album": "Pastel Blues", "folder": "Pastel Blues (1965)", "year": 1965, "tracks": 9, "formats": ["flac"], "cover": true}),
        ),
        ev(
            "album_removed",
            "album",
            "11",
            "scan:music",
            json!({"artist": "Nina Simone", "album": "Pastel Blues", "folder": "Pastel Blues (1965)"}),
        ),
        ev(
            "tape_added",
            "tape",
            "4",
            "scan:home_movies",
            json!({"path": "1986 - Easter.mp4", "size_bytes": 100, "returned": false}),
        ),
        ev(
            "tape_missing",
            "tape",
            "4",
            "scan:home_movies",
            json!({"path": "1986 - Easter.mp4", "size_bytes": 100}),
        ),
        ev(
            "tape_moved",
            "tape",
            "4",
            "scan:home_movies",
            json!({"from": "old/1986 - Easter.mp4", "to": "1986 - Easter and spring.mp4", "size_bytes": 100}),
        ),
        ev(
            "guides_updated",
            "guide",
            "trash",
            "guides",
            json!({"source": "trash", "label": "TRaSH Guides", "revision": "7316a2b6b9b81dd228512cfcd2a4de8698c7250a", "previous": "0d1e2f3a4b5c6d7e8f9a0b1c2d3e4f5a6b7c8d9e", "items": 902, "added": 1, "changed": 3, "removed": 1, "refused": 0}),
        ),
        ev(
            "tape_annotated",
            "tape",
            "4",
            "user:owner@example.org",
            json!({"path": "1986 - Easter.mp4", "fields": ["title", "year_from"], "first": true}),
        ),
        ev(
            "setting_changed",
            "setting",
            "general.name",
            "user:owner@example.org",
            json!({"key": "general.name", "label": "Name", "scope": "instance", "from": "Singularr", "to": "Home Theater", "reset": false, "restart": false}),
        ),
        ev(
            "processing_finished",
            "title",
            "7",
            "sync:bridge",
            json!({"run": "bridge:j-17", "service": "bridge", "flow": "convert", "flow_label": "Convert to HEVC", "state": "imported", "file": "Breaking Bad - S01E03.mkv", "title_id": 7, "title": "Breaking Bad", "kind": "show", "tmdb_id": 1396, "saved": 540_857_787, "took": 675, "season": 1, "episodes": [3]}),
        ),
        ev(
            "processing_failed",
            "processing_run",
            "bridge:j-18",
            "sync:bridge",
            json!({"run": "bridge:j-18", "service": "bridge", "flow": "convert", "flow_label": "Convert to HEVC", "state": "refused", "file": "Other.mkv", "detail": "the output is another title"}),
        ),
        ev(
            "processing_stuck",
            "title",
            "7",
            "sync:bridge",
            json!({"run": "bridge:j-19", "service": "bridge", "flow": "audio", "flow_label": "Rebuild audio", "state": "staged", "file": "Breaking Bad - S01E04.mkv", "title_id": 7, "open_for": 691_200}),
        ),
        ev(
            "notification_channel_added",
            "notification_channel",
            "3",
            "user:owner@example.org",
            json!({"channel_id": 3, "name": "Ops", "type": "slack", "enabled": true, "events": ["file.upgraded"], "kinds": [], "changed": []}),
        ),
        ev(
            "notification_channel_changed",
            "notification_channel",
            "3",
            "user:owner@example.org",
            json!({"channel_id": 3, "name": "Ops", "type": "slack", "enabled": false, "events": ["file.upgraded"], "kinds": [], "changed": ["enabled", "secret.url"]}),
        ),
        ev(
            "notification_channel_removed",
            "notification_channel",
            "3",
            "user:owner@example.org",
            json!({"channel_id": 3, "name": "Ops", "type": "slack", "enabled": false, "events": [], "kinds": [], "changed": []}),
        ),
        ev(
            "demand_reported",
            "title",
            "7",
            "key:8:Reporter",
            json!({"title_id":7,"kind":"show","tmdb_id":42,"title":"Original title","observed_at":"2026-12-20T20:00:00Z"}),
        ),
        ev(
            "notification_delivery_requeued",
            "notification_channel",
            "3",
            "user:owner@example.com",
            json!({"name":"Ops","delivery_id":"7","event_id":"e-12","previous_attempts":3,"previous_state":"failed"}),
        ),
        ev(
            "notification_channel_tested",
            "notification_channel",
            "3",
            "key:7:notifier",
            json!({"channel_id": 3, "name": "Ops", "type": "slack", "host": "hooks.slack.com", "outcome": "failed"}),
        ),
        ev(
            "search_sent",
            "title",
            "7",
            "user:owner@example.org",
            with(
                json!({"manager": "sonarr", "manager_name": "Sonarr", "command": "EpisodeSearch", "command_id": 12}),
            ),
        ),
        ev(
            "release_grabbed",
            "title",
            "7",
            "user:owner@example.org",
            with(
                json!({"manager": "sonarr", "manager_name": "Sonarr", "release": "Breaking.Bad.S01E03.1080p.WEB-DL-GRP", "indexer": "Indexer", "quality": "WEBDL-1080p", "size_bytes": 3_000_000_000_i64}),
            ),
        ),
        ev(
            "search_decided",
            "title",
            "7",
            "user:owner@example.org",
            with(
                json!({"kind": "show", "tmdb_id": 1396, "edition": null, "library_name": "Series", "source": "collected", "candidates": 12, "action": "take", "reason": {"code": "no_file", "label": "No file held", "detail": null}, "release": "Breaking.Bad.S01E03.1080p.WEB-DL-GRP", "indexer": "Indexer", "act": 31, "client": "qbittorrent", "not_sent": null}),
            ),
        ),
        ev(
            "download_failed",
            "title",
            "7",
            "sync:qbittorrent",
            with(
                json!({"failure": 4, "act": 31, "kind": "show", "tmdb_id": 1396, "edition": null, "release": "Breaking.Bad.S01E03.1080p.WEB-DL-GRP", "indexer": "Indexer", "client": "qbittorrent", "client_name": "qBittorrent", "download_id": "AB12", "message": "error"}),
            ),
        ),
        ev(
            "download_failed",
            "title",
            "7",
            "sync:qbittorrent",
            with(
                json!({"failure": 5, "act": 32, "kind": "show", "tmdb_id": 1396, "edition": null, "release": "Breaking.Bad.S01E04.1080p.WEB-DL-GRP", "indexer": "Indexer", "client": "qbittorrent", "client_name": "qBittorrent", "download_id": "AB13", "message": "Executable in download", "refused": true}),
            ),
        ),
        ev(
            "failed_release_allowed",
            "title",
            "7",
            "user:owner@example.org",
            with(
                json!({"failure": 4, "act": 31, "kind": "show", "tmdb_id": 1396, "edition": null, "release": "Breaking.Bad.S01E03.1080p.WEB-DL-GRP", "client": "qbittorrent", "client_name": "qBittorrent"}),
            ),
        ),
        ev(
            "download_import_forced",
            "download",
            "AB12",
            "user:owner@example.org",
            json!({"hash": "AB12", "name": "Breaking.Bad.S01E03.1080p.WEB-DL-GRP", "title_id": 7, "title": "Breaking Bad", "manager": "sonarr", "manager_name": "Sonarr", "files": ["a.mkv"], "mode": "copy", "command_id": 13}),
        ),
        ev(
            "download_queue_removed",
            "download",
            "AB12",
            "user:owner@example.org",
            json!({"hash": "AB12", "name": "Breaking.Bad.S01E03.1080p.WEB-DL-GRP", "title_id": 7, "title": "Breaking Bad", "manager": "sonarr", "manager_name": "Sonarr", "blocklist": true}),
        ),
        ev(
            "import_started",
            "download",
            "AB12",
            "imports",
            import(json!({"revision": 2, "edition": null})),
        ),
        ev(
            "import_moved",
            "download",
            "AB12",
            "imports",
            import(json!({"from": "found", "to": "examined", "detail": "1 video file, 2 skipped"})),
        ),
        ev(
            "import_waiting",
            "download",
            "AB12",
            "imports",
            import(
                json!({"state": "named", "class": "no_placement_worker", "reason": "Needs the library placement worker"}),
            ),
        ),
        ev(
            "import_unmatched",
            "download",
            "AB12",
            "imports",
            import(json!({"from": "examined", "to": "unmatched", "reason": "Needs a match"})),
        ),
        ev(
            "import_refused",
            "download",
            "AB12",
            "imports",
            import(json!({"from": "found", "to": "refused", "reason": "Executable in download"})),
        ),
        ev(
            "import_failed",
            "download",
            "AB12",
            "imports",
            import(json!({"from": "named", "to": "failed", "reason": "Download removed"})),
        ),
        ev(
            "import_closed",
            "download",
            "AB12",
            "imports",
            import(json!({"from": "decided", "to": "not_needed", "reason": "Not an upgrade"})),
        ),
        ev(
            "file_imported",
            "download",
            "AB12",
            "imports",
            import(
                json!({"file": "Breaking.Bad.S01E03.mkv", "source": "/downloads/AB12/Breaking.Bad.S01E03.mkv",
                       "destination": "/shows/Breaking Bad (2008)/Season 01/Breaking Bad - S01E03.mkv",
                       "receipt": {"id": "6f1c", "path": "/shows/Breaking Bad (2008)/Season 01/Breaking Bad - S01E03.mkv"},
                       "act": 41, "mode": "copy"}),
            ),
        ),
        ev(
            "monitoring_changed",
            "title",
            "7",
            "user:owner@example.com",
            json!({"title_id": 7, "title": "Breaking Bad", "kind": "show", "tmdb_id": 1396, "library": "series", "library_name": "Television", "season": 1, "episode": null, "episodes": [], "before": null, "after": true, "replaced": [{"season": 1, "episode": 3, "monitored": false}]}),
        ),
        ev(
            "title_profile_changed",
            "title",
            "7",
            "user:owner@example.com",
            json!({"title_id": 7, "title": "Breaking Bad", "kind": "show", "tmdb_id": 1396, "library": "series", "library_name": "Television",
                   "before": {"profile": null, "label": null, "folder": null},
                   "after": {"profile": "uhd", "label": "UHD 4K", "folder": "/library/shows-4k"}}),
        ),
        ev(
            "title_editions_changed",
            "title",
            "9",
            "user:owner@example.com",
            json!({"title_id": 9, "title": "Fixture Film", "kind": "movie", "tmdb_id": 603, "library": "films", "library_name": "Films", "before": [],
                   "after": [{"key": "directors-cut", "label": "Director's Cut"}, {"key": "theatrical", "label": "Theatrical"}]}),
        ),
        ev(
            "title_tags_changed",
            "title",
            "7",
            "user:owner@example.com",
            json!({"title_id": 7, "title": "Breaking Bad", "kind": "show", "tmdb_id": 1396, "before": [], "after": ["keep", "open-matte"]}),
        ),
        ev(
            "search_schedule_changed",
            "library",
            "series",
            "user:owner@example.com",
            json!({"library": "series", "library_name": "Television", "before": null, "after": {"mode": "trial", "live_source": "prowlarr", "daily_limit": 50, "repeat_hours": 72, "upgrades": true, "replace_mode": "auto", "replace_limit": 10, "keep_days": 7}}),
        ),
        ev(
            "retention_changed",
            "library",
            "series",
            "user:owner@example.com",
            json!({"library": "series", "library_name": "Television", "before": null, "after": {"mode": "on", "scope": "requested", "watched_days": 3, "unplayed_days": 120, "notice_days": 7, "daily_limit": 5}}),
        ),
        ev(
            "title_leaving",
            "library",
            "series",
            "user:scheduled-retention",
            json!({"library": "series", "kind": "show", "tmdb_id": 1396, "title": "Breaking Bad", "season": 1, "reason": "watched", "files": 7, "bytes": 1000}),
        ),
        ev(
            "title_kept",
            "library",
            "series",
            "user:owner@example.com",
            json!({"library": "series", "kind": "show", "tmdb_id": 1396, "title": "Breaking Bad", "season": 0}),
        ),
        ev(
            "title_released",
            "library",
            "series",
            "user:owner@example.com",
            json!({"library": "series", "kind": "show", "tmdb_id": 1396, "title": "Breaking Bad", "season": null}),
        ),
        ev(
            "title_lists_changed",
            "library",
            "films",
            "user:owner@example.com",
            json!({"library": "films", "library_name": "Films", "before": null, "after": {"mode": "on", "daily_limit": 5, "lists": [{"source": "collections", "name": "Missing parts of collections"}]}}),
        ),
        ev(
            "title_excluded",
            "title",
            "movie-603",
            "user:owner@example.com",
            json!({"kind": "movie", "tmdb_id": 603, "title": "The Matrix"}),
        ),
        ev(
            "title_allowed",
            "title",
            "movie-603",
            "user:owner@example.com",
            json!({"kind": "movie", "tmdb_id": 603, "title": "The Matrix"}),
        ),
        ev(
            "title_exclusions_imported",
            "integration",
            "radarr",
            "user:owner@example.com",
            json!({"manager": "radarr", "kind": "movie", "added": 12}),
        ),
        ev(
            "subtitle_schedule_changed",
            "library",
            "series",
            "user:owner@example.com",
            json!({"library": "series", "library_name": "Television", "before": null, "after": {"mode": "on", "wanted": [{"language": "en", "form": "full"}], "embedded": "text", "least": 72, "machine": false, "daily_limit": 20}}),
        ),
        ev(
            "original_returned",
            "native_replacement",
            "5",
            "system:import",
            json!({"act": 41, "kind": "movie", "tmdb_id": 603, "title": "The Matrix", "library": "lib-movies"}),
        ),
        ev(
            "original_removed",
            "native_replacement",
            "5",
            "system:import",
            json!({"act": 41, "kind": "movie", "tmdb_id": 603, "title": "The Matrix", "file": "The Matrix (1999).mkv", "bytes": 4200, "kept": null, "returned": false}),
        ),
        ev(
            "kept_file_lost",
            "title",
            "movie-603",
            "system:import",
            json!({"kind": "movie", "tmdb_id": 603, "title": "The Matrix", "library": "lib-movies", "deleted": false, "why": "The kept file is gone"}),
        ),
        ev(
            "library_files_renamed",
            "title",
            "7",
            "user:owner@example.com",
            json!({"change": "6f1c", "action": "rename", "title_id": 7, "kind": "movie", "tmdb_id": 603, "title": "The Matrix", "library": "lib-movies", "library_name": "Movies", "bytes": 4200, "files": [{"name": "matrix.mkv", "to": "The Matrix (1999).mkv"}]}),
        ),
        ev(
            "file_edition_changed",
            "title",
            "7",
            "user:owner@example.com",
            json!({"title_id": 7, "kind": "movie", "tmdb_id": 603, "title": "The Matrix", "library": "lib-movies", "file": "The Matrix (1999) {edition-Extended}.mkv",
                   "from": {"key": "theatrical", "label": "Theatrical"}, "to": {"key": "extended", "label": "Extended"}, "wanted_before": null, "wanted_after": null}),
        ),
        ev(
            "library_files_deleted",
            "title",
            "7",
            "user:owner@example.com",
            json!({"change": "6f1c", "action": "delete", "title_id": 7, "kind": "movie", "tmdb_id": 603, "title": "The Matrix", "library": "lib-movies", "library_name": "Movies", "bytes": 4200, "files": [{"name": "The Matrix (1999).mkv", "to": null}]}),
        ),
        ev(
            "library_files_restored",
            "title",
            "7",
            "user:owner@example.com",
            json!({"change": "6f1c", "action": "delete", "title_id": 7, "kind": "movie", "tmdb_id": 603, "title": "The Matrix", "library": "lib-movies", "library_name": "Movies", "bytes": 4200, "files": [{"name": "The Matrix (1999).mkv", "to": null}]}),
        ),
        ev(
            "library_files_removed",
            "title",
            "7",
            "system:import",
            json!({"change": "6f1c", "action": "delete", "title_id": 7, "kind": "movie", "tmdb_id": 603, "title": "The Matrix", "library": "lib-movies", "library_name": null, "bytes": 4200, "kept": null, "files": [{"name": "The Matrix (1999).mkv", "to": null}]}),
        ),
    ]
}

/// The body every event of an import carries, with what the event adds.
fn import(extra: Value) -> Value {
    let mut b = json!({"import": 5, "name": "Breaking.Bad.S01E03.1080p.WEB-DL-GRP", "client": "qbittorrent",
                       "title": "Breaking Bad", "title_id": 7, "kind": "show", "tmdb_id": 1396, "season": 1,
                       "episodes": [3], "library": "lib-shows"});
    b.as_object_mut()
        .unwrap()
        .extend(extra.as_object().unwrap().clone());
    b
}

/// An import's events read as its steps, its wait and how it closed.
#[test]
fn an_import_reads_by_its_steps() {
    let names = names();
    let line = |kind: &str| {
        every_kind()
            .into_iter()
            .find(|e| e.kind == kind)
            .map(|e| journal_event(&e, &names).summary)
            .unwrap()
    };
    assert_eq!(line("import_started"), "Import started for Breaking Bad");
    assert_eq!(line("import_moved"), "Examined: 1 video file, 2 skipped");
    assert_eq!(
        line("import_waiting"),
        "Import waiting: Needs the library placement worker"
    );
    assert_eq!(line("import_closed"), "Import closed: Not an upgrade");
    assert_eq!(
        line("file_imported"),
        "Breaking Bad - S01E03.mkv into /shows/Breaking Bad (2008)/Season 01"
    );
}

/// A manager's act reads by its label: what it does, then why it failed.
#[test]
fn a_manager_s_act_reads_by_what_it_does() {
    let names = names();
    let act = |kind: &str, state: &str, error: Option<&str>| {
        let mut b = json!({"act": 12, "integration": "radarr", "action": "grab", "state": state,
                           "title_id": 7, "title": "Breaking Bad", "kind": "show", "tmdb_id": 1396,
                           "manager": "radarr", "manager_name": "Radarr HD",
                           "label": "Grab of Breaking.Bad.S01E03.1080p.WEB-DL-GRP",
                           "release": "Breaking.Bad.S01E03.1080p.WEB-DL-GRP"});
        if let Some(e) = error {
            b["error"] = json!(e);
            b["error_class"] = json!("absent");
        }
        journal_event(&ev(kind, "title", "7", "user:owner@example.org", b), &names).summary
    };
    assert_eq!(
        act("act_unknown", "unknown", Some("No clear answer")),
        "No clear answer from Radarr HD: Grab of Breaking.Bad.S01E03.1080p.WEB-DL-GRP"
    );
    assert_eq!(
        act("act_failed", "failed", Some("Not in queue")),
        "Failed on Radarr HD: Grab of Breaking.Bad.S01E03.1080p.WEB-DL-GRP \u{b7} Not in queue"
    );
    assert_eq!(
        act("act_confirmed", "confirmed", None),
        "Confirmed by Radarr HD: Grab of Breaking.Bad.S01E03.1080p.WEB-DL-GRP"
    );
}

#[test]
fn what_the_owner_asked_of_a_manager_reads_in_words() {
    let names = names();
    let by = |kind: &str| {
        every_kind()
            .into_iter()
            .find(|e| e.kind == kind)
            .map(|e| journal_event(&e, &names))
            .unwrap()
    };
    let searched = by("search_sent");
    assert_eq!(searched.kind, "release.searched");
    assert!(
        searched.summary.starts_with("Search accepted by "),
        "{}",
        searched.summary
    );
    let grabbed = by("release_grabbed");
    assert_eq!(grabbed.kind, "release.grabbed");
    assert!(
        grabbed
            .summary
            .ends_with(": Breaking.Bad.S01E03.1080p.WEB-DL-GRP"),
        "{}",
        grabbed.summary
    );
    assert_eq!(by("download_import_forced").kind, "download.forced");
    let dropped = by("download_queue_removed");
    assert_eq!(dropped.kind, "download.dropped");
    assert!(
        dropped.summary.ends_with(", release blocklisted"),
        "{}",
        dropped.summary
    );
}

/// A Native automatic search reads as what it decided: the release it took and sent, why the
/// release it took was not sent, or the decision's hold.
#[test]
fn an_automatic_search_reads_as_its_choice_or_its_hold() {
    let names = names();
    let mut e = every_kind()
        .into_iter()
        .find(|e| e.kind == "search_decided")
        .unwrap();
    let taken = journal_event(&e, &names);
    assert_eq!(taken.kind, "release.decided");
    assert_eq!(
        taken.summary,
        "Chosen from 12 releases: Breaking.Bad.S01E03.1080p.WEB-DL-GRP"
    );
    assert_eq!(taken.subject.label, "Breaking Bad S01E03");
    e.body["not_sent"] = json!("Needs write access to qBittorrent");
    e.body["act"] = Value::Null;
    assert_eq!(
        summary(&e, &names),
        "Chosen from 12 releases, not sent: Needs write access to qBittorrent"
    );
    e.body["action"] = json!("hold");
    e.body["not_sent"] = Value::Null;
    e.body["release"] = Value::Null;
    e.body["reason"] = json!({"code": "cutoff_met", "label": "Cutoff met"});
    assert_eq!(
        summary(&e, &names),
        "Nothing chosen from 12 releases: Cutoff met"
    );
    e.body["candidates"] = json!(0);
    e.body["reason"] = json!({"code": "no_releases", "label": "No releases"});
    assert_eq!(summary(&e, &names), "Nothing chosen: No releases");
}

#[test]
fn runs_and_channels_read_in_words() {
    let names = names();
    let by = |kind: &str| {
        every_kind()
            .into_iter()
            .find(|e| e.kind == kind)
            .map(|e| journal_event(&e, &names))
            .unwrap()
    };
    let done = by("processing_finished");
    assert_eq!(done.kind, "processing.finished");
    assert_eq!(
        done.summary,
        "Finished Convert to HEVC: Breaking Bad - S01E03.mkv, saved 516 MB"
    );
    assert_eq!(done.subject.label, "Breaking Bad S01E03");
    assert_eq!(done.actor.name, "The Bridge");
    let refused = by("processing_failed");
    assert_eq!(
        refused.summary,
        "Refused by The Bridge: the output is another title"
    );
    assert_eq!(
        (
            refused.subject.kind.as_str(),
            refused.subject.label.as_str()
        ),
        ("run", "Other.mkv")
    );
    assert_eq!(
        by("processing_stuck").summary,
        "Stuck in Rebuild audio for 8 d: Breaking Bad - S01E04.mkv"
    );
    let added = by("notification_channel_added");
    assert_eq!(added.kind, "notification.added");
    assert_eq!(added.summary, "Created: Slack");
    assert_eq!(
        (added.subject.kind.as_str(), added.subject.label.as_str()),
        ("channel", "Ops")
    );
    assert_eq!(
        by("notification_channel_changed").summary,
        "Changed: disabled and url"
    );
    assert_eq!(by("notification_channel_removed").summary, "Deleted");
    let report = by("demand_reported");
    assert_eq!(report.kind, "demand.reported");
    assert_eq!(report.subject.id, "show-42");
    assert_eq!(report.subject.label, "Original title");
    let replay = by("notification_delivery_requeued");
    assert_eq!(replay.kind, "notification.delivery_requeued");
    assert_eq!(replay.subject.label, "Ops");
    assert_eq!(replay.summary, "Queued a webhook replay");
    let tested = by("notification_channel_tested");
    assert_eq!(tested.kind, "notification.tested");
    assert_eq!(tested.summary, "Slack test to hooks.slack.com failed");
    let guides = by("guides_updated");
    assert_eq!(guides.kind, "guide.updated");
    assert_eq!(
        guides.summary,
        "Updated to 7316a2b: 1 added, 3 changed, 1 removed"
    );
    assert_eq!(
        (guides.subject.kind.as_str(), guides.subject.label.as_str()),
        ("guide", "TRaSH Guides")
    );
    assert_eq!(
        (guides.actor.kind.as_str(), guides.actor.name.as_str()),
        ("system", "Guide catalog")
    );
}

#[test]
fn a_protection_keeps_the_original_title_after_a_catalog_correction() {
    let mut names = names();
    for action in ["processing_protection_set", "processing_protection_cleared"] {
        let entry = ev(
            action,
            "title",
            "7",
            "user:owner@example.org",
            json!({"kind":"show","tmdb_id":1396,"title":"Original title"}),
        );
        names.titles.get_mut(&7).unwrap().tmdb_id = Some(999);
        let subject = journal_event(&entry, &names).subject;
        assert_eq!(subject.id, "show-1396");
        assert_eq!(subject.label, "Original title");
    }
}

#[test]
fn every_kind_the_server_writes_has_a_line_in_words() {
    let names = names();
    let events = every_kind();
    let stored: BTreeSet<&str> = KINDS.iter().map(|(k, _)| *k).collect();
    let covered: BTreeSet<&str> = events.iter().map(|e| e.kind.as_str()).collect();
    assert_eq!(stored, covered, "a body for every kind of the table");
    for e in &events {
        let line = summary(e, &names);
        assert!(!line.is_empty(), "{}", e.kind);
        assert!(
            !line.contains(&e.kind),
            "{} shows its raw kind: {line}",
            e.kind
        );
        assert_ne!(line, humanize(&e.kind), "{} has no line of its own", e.kind);
        assert!(
            !line.contains('\u{2014}') && !line.contains('\u{2013}'),
            "{}: {line}",
            e.kind
        );
        for word in ["held", "copies", "copy "] {
            assert!(!line.to_lowercase().contains(word), "{}: {line}", e.kind);
        }
        let j = journal_event(e, &names);
        assert!(
            j.kind.contains('.'),
            "{} is the page's word: {}",
            e.kind,
            j.kind
        );
        assert_eq!(j.code, e.kind);
    }
}

#[test]
fn journal_distinguishes_a_new_delivery_from_a_preview() {
    let mut item = ev(
        "request_intent_shadowed",
        "request_intent",
        "2",
        "requests:shadow",
        json!({"requested_by":"Viewer","gate":"approve","seasons":[1]}),
    );
    assert!(summary(&item, &names()).starts_with("Recorded, not sent"));
    item.body["queued"] = json!(true);
    assert!(summary(&item, &names()).starts_with("Queued for delivery"));
}

#[test]
fn lines_name_what_happened() {
    let names = names();
    let by = |kind: &str| {
        every_kind()
            .into_iter()
            .find(|e| e.kind == kind)
            .map(|e| journal_event(&e, &names))
            .unwrap()
    };
    let replaced = by("copy_replaced");
    assert_eq!(replaced.kind, "file.upgraded");
    assert_eq!(
        replaced.summary,
        "Upgraded to WEBDL-1080p by GRP, 3.00 GB, score 120, was HDTV-1080p by OLD, 3.00 GB, score 40"
    );
    assert_eq!(
        replaced.subject,
        JournalSubject {
            kind: "title".into(),
            id: "show-1396".into(),
            label: "Breaking Bad S01E03".into()
        }
    );
    let asked = by("request_added");
    assert_eq!(asked.summary, "Requested by Sam: seasons 1 and 2");
    assert_eq!(
        (asked.actor.kind.as_str(), asked.actor.name.as_str()),
        ("user", "Sam")
    );
    let approved = by("request_status_changed");
    assert_eq!(approved.kind, "request.approved");
    assert_eq!(approved.summary, "Approved, was pending");
    // Why it went offline, in short: the error's host, status and path stay on the event.
    let down = by("engine_down");
    assert_eq!(down.summary, "Went offline: Service error");
    assert_eq!(down.subject.kind, "integration");
    assert_eq!(down.actor.kind, "integration");
    assert_eq!(down.actor.name, "Radarr HD");
    assert_eq!(
        by("setting_changed").summary,
        "Changed from Singularr to Home Theater"
    );
    assert!(
        by("request_intent_shadowed")
            .summary
            .contains("Family Requests")
    );
    assert_eq!(
        by("request_intent_failed").summary,
        "Set failed, unreadable on Family Requests"
    );
    let account = by("request_account_removed");
    assert_eq!(
        (account.kind.as_str(), account.summary.as_str()),
        (
            "account.removed",
            "Removed from Seerr, no longer allowed on Family Requests"
        )
    );
    assert_eq!(
        (
            account.subject.kind.as_str(),
            account.subject.label.as_str()
        ),
        ("account", "Sam")
    );
    assert_eq!(by("policy_loaded").kind, "policy.changed");
    // What Singularr may do with an integration: the owner's change, about the integration.
    let allowed = by("integration_access_changed");
    assert_eq!(allowed.kind, "integration.access");
    assert_eq!(allowed.summary, "Access changed to write");
    assert_eq!(
        (allowed.subject.kind.as_str(), allowed.subject.id.as_str()),
        ("integration", "radarr")
    );
    assert_eq!(allowed.subject.label, "Radarr HD");
    assert_eq!(
        (allowed.actor.kind.as_str(), allowed.actor.id.as_str()),
        ("user", "owner@example.org")
    );
    // A service the owner connected on the page.
    let connected = by("service_connection_changed");
    assert_eq!(connected.kind, "integration.connection");
    assert_eq!(connected.summary, "Connected");
    assert_eq!(
        (
            connected.subject.kind.as_str(),
            connected.subject.id.as_str()
        ),
        ("integration", "opensubtitles")
    );
    // A file the owner sent to a flow: about the title, by the person, naming the file.
    // An act of the outbox: about its subject, in its integration's name, naming what it asked.
    assert_eq!(
        by("act_requested").summary,
        "Queued for The Bridge: Convert to HEVC for Breaking Bad - S01E03.mkv"
    );
    assert_eq!(by("act_unknown").kind, "act.unconfirmed");
    assert_eq!(
        by("act_unknown").summary,
        "No clear answer from The Bridge: Convert to HEVC for Breaking Bad - S01E03.mkv"
    );
    assert_eq!(
        by("act_failed").summary,
        "Failed on The Bridge: Convert to HEVC for Breaking Bad - S01E03.mkv \u{b7} Marked not sent"
    );
    assert_eq!(by("act_confirmed").subject.kind, "title");
    let sent = by("processing_sent");
    assert_eq!(sent.kind, "processing.sent");
    assert_eq!(
        sent.summary,
        "Accepted by The Bridge for Convert to HEVC: Breaking Bad - S01E03 - And the Bag's in the River.mkv"
    );
    assert_eq!(
        sent.subject,
        JournalSubject {
            kind: "title".into(),
            id: "show-1396".into(),
            label: "Breaking Bad S01E03".into()
        }
    );
    assert_eq!(
        (sent.actor.kind.as_str(), sent.actor.id.as_str()),
        ("user", "owner@example.org")
    );
    // What the setup pass found of a flow: a change in its worker, or what an apply that failed
    // since the last look left; a flow deleted.
    let changed = by("processing_flow_in_tdarr");
    assert_eq!(changed.kind, "flow.worker");
    assert!(
        changed.summary.contains("changed in"),
        "{}",
        changed.summary
    );
    let after_failure = ev(
        "processing_flow_in_tdarr",
        "flow",
        "convert-hevc",
        "sync",
        json!({"key": "convert-hevc", "name": "Convert to HEVC", "service": "worker", "from": "available",
               "to": "degraded", "apply": 4, "failure": {"act": 9, "label": "Write of singularr-convert-hevc-media", "reason": "Refused"}}),
    );
    let line = journal_event(&after_failure, &names).summary;
    assert!(
        line.ends_with(": apply 4 failed") && !line.contains("changed"),
        "{line}"
    );
    assert_eq!(
        by("processing_flow_removed").summary,
        "Flow Convert to HEVC deleted"
    );
    assert_eq!(by("processing_flow_removed").kind, "flow.removed");
    let taken_back = ev(
        "integration_access_changed",
        "engine",
        "radarr",
        "user:owner@example.org",
        json!({"integration": "radarr", "from": "act", "to": "read"}),
    );
    assert_eq!(
        journal_event(&taken_back, &names).summary,
        "Access changed to read-only"
    );
    let owner = by("key_created").actor;
    assert_eq!(
        (owner.kind.as_str(), owner.id.as_str()),
        ("user", "owner@example.org")
    );
    let scan = by("album_added");
    assert_eq!(scan.actor.kind, "system");
    assert_eq!(scan.summary, "Added: 1965, 9 tracks");
    assert_eq!(scan.cause.as_deref(), Some("e-41"));
    assert_eq!(scan.id, "e-42");
}

/// A title the catalog no longer holds keeps the TMDB id its event named.
#[test]
fn a_title_gone_from_the_catalog_keeps_its_page_id() {
    let e = ev(
        "title_removed",
        "title",
        "99",
        "sync:radarr",
        json!({"title_id": 99, "title": "Gone Movie", "kind": "movie", "tmdb_id": 603, "engine": "radarr", "gone_from_catalog": true}),
    );
    let j = journal_event(&e, &names());
    assert_eq!(j.subject.id, "movie-603");
    assert_eq!(j.summary, "Removed by Radarr HD");
}

/// A monitoring change reads as the choice in its library, with the choices below it that it
/// replaced; its scope is the subject's. A title monitoring brought into the catalog says so.
#[test]
fn a_monitoring_change_reads_as_the_choice_in_its_library() {
    let names = names();
    let body = json!({"title_id": 7, "kind": "show", "tmdb_id": 1396, "title": "Breaking Bad",
        "library": "series", "library_name": "Television", "season": null, "episode": null,
        "episodes": [], "before": null, "after": true, "replaced": []});
    let at = |body: &Value| {
        ev(
            "monitoring_changed",
            "title",
            "7",
            "user:owner@example.com",
            body.clone(),
        )
    };
    let j = journal_event(&at(&body), &names);
    assert_eq!(j.kind, "monitoring.changed");
    assert_eq!(j.summary, "Monitored in Television");
    assert_eq!(
        (j.subject.id.as_str(), j.subject.label.as_str()),
        ("show-1396", "Breaking Bad")
    );
    let mut off = body.clone();
    off["before"] = json!(true);
    off["after"] = json!(false);
    off["replaced"] = json!([{"season": 1, "episode": 2, "monitored": false},
        {"season": 2, "episode": null, "monitored": true}]);
    assert_eq!(
        summary(&at(&off), &names),
        "Unmonitored in Television, 2 choices replaced"
    );
    off["replaced"] = json!([{"season": 1, "episode": 2, "monitored": false}]);
    assert_eq!(
        summary(&at(&off), &names),
        "Unmonitored in Television, 1 choice replaced"
    );
    let mut one = body.clone();
    one["season"] = json!(1);
    one["episode"] = json!(3);
    one["episodes"] = json!([3]);
    assert_eq!(
        journal_event(&at(&one), &names).subject.label,
        "Breaking Bad S01E03"
    );
    let added = ev(
        "title_added",
        "title",
        "7",
        "user:owner@example.com",
        json!({"title_id": 7, "kind": "show", "tmdb_id": 1396, "title": "Breaking Bad",
            "new_to_catalog": true, "source": "monitoring", "library": "series",
            "library_name": "Television"}),
    );
    assert_eq!(
        summary(&added, &names),
        "Added when monitored in Television"
    );
}

/// A title given a profile of its own names it with its library; one that follows the library again,
/// or whose folder alone changed, says that.
#[test]
fn a_title_s_own_profile_reads_with_its_library() {
    let names = names();
    let side = |label: Option<&str>, folder: Option<&str>| json!({"profile": label.map(str::to_lowercase), "label": label, "folder": folder});
    for (before, after, words) in [
        (
            side(None, None),
            side(Some("UHD 4K"), None),
            "Profile UHD 4K in Television",
        ),
        (
            side(Some("UHD 4K"), None),
            side(None, None),
            "Profile of the library in Television",
        ),
        (
            side(Some("UHD 4K"), None),
            side(Some("UHD 4K"), Some("/library/shows-4k")),
            "Folder changed in Television",
        ),
    ] {
        let e = ev(
            "title_profile_changed",
            "title",
            "7",
            "user:owner@example.com",
            json!({"title_id": 7, "kind": "show", "tmdb_id": 1396, "title": "Breaking Bad",
                "library": "series", "library_name": "Television", "before": before, "after": after}),
        );
        let j = journal_event(&e, &names);
        assert_eq!(
            (j.kind.as_str(), j.summary.as_str()),
            ("title.profile", words)
        );
    }
}

/// A wanted title the media server lists for the first time reads as arrived, by the server that
/// listed it, and the kind's filter word finds it. A title only monitoring held reads as removed
/// from its library, or by its library's archiving; Remove from library reads the same as a
/// change of monitoring.
#[test]
fn a_wanted_title_arrives_and_leaves_in_monitoring_words() {
    let mut names = names();
    names
        .integrations
        .insert("plex".to_string(), "Plex".to_string());
    let arrived = ev(
        "title_added",
        "title",
        "7",
        "sync:plex",
        json!({"title_id": 7, "kind": "show", "title": "Breaking Bad", "tmdb_id": 1396,
            "engine": "plex", "new_to_catalog": false, "arrived": true,
            "gone_from_catalog": false}),
    );
    let j = journal_event(&arrived, &names);
    assert_eq!(
        (j.kind.as_str(), j.summary.as_str()),
        ("title.arrived", "Listed by Plex")
    );
    assert!(KINDS.contains(&("title_added", "title.arrived")));
    // Singularr's own reading of the library's folders names no service.
    for (kind, arrived, words) in [
        ("title_added", true, "In the library"),
        ("title_added", false, "Found in the library folders"),
        ("title_removed", false, "Gone from the library folders"),
    ] {
        let read = ev(
            kind,
            "title",
            "7",
            "sync:singularr",
            json!({"title_id": 7, "kind": "show", "title": "Breaking Bad", "tmdb_id": 1396,
                "engine": "singularr", "new_to_catalog": !arrived, "arrived": arrived,
                "gone_from_catalog": kind == "title_removed"}),
        );
        assert_eq!(journal_event(&read, &names).summary, words);
    }
    let removed = json!({"title_id": 7, "kind": "show", "title": "Breaking Bad", "tmdb_id": 1396,
        "library": "series", "library_name": "Television", "source": "monitoring",
        "gone_from_catalog": true});
    let at = |body: &Value| {
        ev(
            "title_removed",
            "title",
            "7",
            "user:owner@example.com",
            body.clone(),
        )
    };
    let j = journal_event(&at(&removed), &names);
    assert_eq!(
        (j.kind.as_str(), j.summary.as_str()),
        ("title.removed", "Removed from Television")
    );
    let mut archived = removed.clone();
    archived["archived"] = json!(true);
    assert_eq!(
        summary(&at(&archived), &names),
        "Removed when Television was archived"
    );
    let cleared = ev(
        "monitoring_changed",
        "title",
        "7",
        "user:owner@example.com",
        json!({"title_id": 7, "kind": "show", "tmdb_id": 1396, "title": "Breaking Bad",
            "library": "series", "library_name": "Television", "removed": true,
            "choices": [{"season": null, "episode": null, "monitored": true}]}),
    );
    let j = journal_event(&cleared, &names);
    assert_eq!(
        (j.kind.as_str(), j.summary.as_str()),
        ("monitoring.changed", "Removed from Television")
    );
}

/// A key is an actor by its id and its name; a key of before keys carried their id, by its name
/// alone. A key made with grants says them.
#[test]
fn a_key_is_named_by_its_id_and_its_name() {
    let by_key = ev(
        "key_revoked",
        "key",
        "3",
        "key:12:Home Assistant",
        json!({}),
    );
    let j = journal_event(&by_key, &names());
    assert_eq!(
        (
            j.actor.kind.as_str(),
            j.actor.id.as_str(),
            j.actor.name.as_str()
        ),
        ("key", "12", "Home Assistant")
    );
    let before = ev("key_revoked", "key", "3", "key:dashboard", json!({}));
    let j = journal_event(&before, &names());
    assert_eq!(
        (
            j.actor.kind.as_str(),
            j.actor.id.as_str(),
            j.actor.name.as_str()
        ),
        ("key", "dashboard", "dashboard")
    );
    assert_eq!(key_id_of("key:12"), Some(12));
    assert_eq!(key_id_of("key:dashboard"), None);
    assert_eq!(key_id_of("user:owner@example.org"), None);
    let made = ev(
        "key_created",
        "key",
        "12",
        "user:owner@example.org",
        json!({"name": "Home Assistant", "prefix": "mq_1", "grants": [
            {"area": "processing", "actions": {"tdarr": ["pause"]}}, {"area": "stats"}
        ]}),
    );
    assert_eq!(
        journal_event(&made, &names()).summary,
        "Created with grants processing (narrowed) and stats"
    );
    let plain = ev(
        "key_created",
        "key",
        "13",
        "user:owner@example.org",
        json!({"name": "Dashboard", "prefix": "mq_2", "grants": []}),
    );
    assert_eq!(journal_event(&plain, &names()).summary, "Created read-only");
}

#[test]
fn filters_read_both_the_page_s_words_and_the_stored_ones() {
    assert_eq!(seq("e-123"), Some(123));
    assert_eq!(seq("123"), Some(123));
    assert_eq!(seq("x"), None);
    assert_eq!(stored_actors("integration:radarr"), vec!["sync:radarr"]);
    assert_eq!(stored_actors("system:policy"), vec!["policy"]);
    assert_eq!(stored_actors("system:portal"), vec!["requests:shadow"]);
    assert_eq!(stored_actors("sync:radarr"), vec!["sync:radarr"]);
    for (_, word) in KINDS {
        assert!(word.contains('.'), "{word}");
    }
}

/// The keys the Journal page reads, from a reduced copy of its sample
/// (`web/data/journal.json`).
#[test]
fn an_event_answers_the_page_s_shape() {
    let sample: Value = serde_json::from_str(include_str!(
        "../../../tests/fixtures/contract_journal.json"
    ))
    .unwrap();
    let theirs = &sample["events"][0];
    let ours = serde_json::to_value(journal_event(&every_kind()[3], &names())).unwrap();
    for key in theirs.as_object().unwrap().keys() {
        assert!(ours.get(key).is_some(), "an event has no `{key}`");
    }
    for part in ["actor", "subject"] {
        for key in theirs[part].as_object().unwrap().keys() {
            assert!(ours[part].get(key).is_some(), "`{part}` has no `{key}`");
        }
    }
}

/// Seerr approves a request and sets its media to processing in one step: the journal files the
/// move out of pending as the approval, whatever word it moved to.
#[test]
fn an_approval_reads_as_one_whatever_word_seerr_moved_to() {
    let names = names();
    let moved = |from: &str, to: &str| {
        let e = ev(
            "request_status_changed",
            "request",
            "9",
            "sync:seerr",
            json!({"from": from, "to": to, "title": "Breaking Bad", "kind": "show", "tmdb_id": 1396}),
        );
        let j = journal_event(&e, &names);
        (j.kind, j.summary)
    };
    let pair = |kind: &str, summary: &str| (kind.to_string(), summary.to_string());
    assert_eq!(
        moved("pending", "processing"),
        pair("request.approved", "Approved and downloading, was pending")
    );
    assert_eq!(
        moved("pending", "available"),
        pair("request.approved", "Approved and available, was pending")
    );
    assert_eq!(
        moved("pending", "approved"),
        pair("request.approved", "Approved, was pending")
    );
    assert_eq!(
        moved("processing", "available"),
        pair("request.available", "Available, was downloading")
    );
    assert_eq!(
        moved("pending", "declined"),
        pair("request.declined", "Declined, was pending")
    );
}

/// Nit 3 of the re-review of #178: an account the start removed with the Seerr integration (taken
/// out of the configuration) reads as that, not as removed from Seerr.
#[test]
fn an_account_removed_with_the_integration_reads_as_that() {
    let names = names();
    let removed = |access: &str| {
        let e = ev(
            "request_account_removed",
            "account",
            "4",
            "config",
            json!({"site": "plex", "seerr_user_id": 4, "display_name": "Sam", "portal_access": access, "pruned": true}),
        );
        journal_event(&e, &names).summary
    };
    assert_eq!(
        removed("ended"),
        "Removed with the Seerr integration, no longer allowed on Family Requests"
    );
    assert_eq!(
        removed("kept"),
        "Removed with the Seerr integration, still allowed on Family Requests"
    );
    assert_eq!(removed("none"), "Removed with the Seerr integration");
}

/// Nit f of the re-review of #181: the libraries the upgrade made name it in a plain word, not by
/// its key.
#[test]
fn the_upgrade_reads_as_a_plain_word() {
    let e = ev(
        "library_created",
        "library",
        "lib-1",
        "upgrade:0067",
        json!({"kind": "music", "revision": 1}),
    );
    let actor = journal_event(&e, &names()).actor;
    assert_eq!(
        (actor.kind.as_str(), actor.id.as_str(), actor.name.as_str()),
        ("system", "upgrade:0067", "Upgrade")
    );
}

#[test]
fn queue_root_changes_name_the_folder_and_the_cache() {
    let key = crate::processing::setup::ROOTS;
    let root =
        |id: &str| json!({"id":id,"path":format!("/queue/{id}"),"cache":format!("/cache/{id}")});
    let change = |from: Value, to: Value, reset: bool| {
        let event = ev(
            "setting_changed",
            "setting",
            key,
            "owner",
            json!({"key":key,"scope":"instance","from":from,"to":to,"reset":reset}),
        );
        journal_event(&event, &names()).summary
    };
    assert_eq!(
        change(json!([]), json!([root("media"), root("tv")]), false),
        "Changed from none to media at /queue/media (cache /cache/media), tv at /queue/tv (cache /cache/tv)"
    );
    assert_eq!(
        change(json!([root("media")]), json!([root("tv")]), false),
        "Changed from media at /queue/media (cache /cache/media) to tv at /queue/tv (cache /cache/tv)"
    );
    assert_eq!(
        change(json!([root("tv")]), json!([]), true),
        "Reset to default: none"
    );
}

#[test]
fn every_owner_event_written_by_sign_in_is_in_the_journal_table() {
    let source = include_str!("../../../../crates/singularr-platform/src/signin/mod.rs");
    let mut emitted = BTreeSet::new();
    // The two console commands share one event writer. Follow its callers
    // as well as the literal event names, and flag a new shape for review.
    for call in source.split("journal::event(").skip(1) {
        let arg = call.trim_start();
        if arg.starts_with(r#"&format!("owner_{kind}_code_made")"#) {
            let mut found = false;
            for site in source.split(".new_code(").skip(1) {
                let kind = site.split(',').nth(1).unwrap().trim().trim_matches('"');
                emitted.insert(format!("owner_{kind}_code_made"));
                found = true;
            }
            assert!(found);
        } else {
            assert!(
                arg.starts_with("\"owner_"),
                "check the new sign-in event writer"
            );
            emitted.insert(arg.split('"').nth(1).unwrap().to_string());
        }
    }
    let mapped: BTreeSet<String> = KINDS
        .iter()
        .filter(|(_, word)| word.starts_with("signin."))
        .map(|(stored, _)| stored.to_string())
        .collect();
    assert!(!emitted.is_empty());
    assert_eq!(emitted, mapped);
    for event in every_kind().iter().filter(|e| emitted.contains(&e.kind)) {
        assert!(
            singularr_platform::store::OWNER_ONLY_SUBJECTS.contains(&event.subject_type.as_str())
        );
        let rendered = journal_event(event, &names());
        assert!(rendered.kind.starts_with("signin."));
        assert_eq!(rendered.subject.kind, "signin");
    }
}

#[test]
fn sign_in_history_names_the_effect_and_withholds_unexpected_fields() {
    let owner = |kind: &str, body| {
        journal_event(&ev(kind, "owner_account", "1", "console", body), &names())
    };
    let reset = owner(
        "owner_password_reset",
        json!({
            "sessions_ended": 2, "second_factor_removed": true, "password": "withhold-this"
        }),
    );
    assert!(reset.summary.contains("2 sessions"));
    assert!(reset.summary.contains("two-factor authentication"));
    assert!(
        !serde_json::to_string(&reset)
            .unwrap()
            .contains("withhold-this")
    );
    let signed = owner(
        "owner_signed_in",
        json!({"how":"withhold-this","token":"withhold-this"}),
    );
    assert!(
        !serde_json::to_string(&signed)
            .unwrap()
            .contains("withhold-this")
    );
    let codes = owner(
        "owner_recovery_codes_made",
        json!({"recovery_codes":["withhold-this"]}),
    );
    assert!(
        !serde_json::to_string(&codes)
            .unwrap()
            .contains("withhold-this")
    );
    assert_eq!(
        owner("owner_password_changed", json!({"sessions_ended":1})).summary,
        "Changed the owner password and ended 1 session"
    );
    assert_eq!(
        owner("owner_password_changed", json!({})).summary,
        "Changed the owner password"
    );
    assert_eq!(
        owner("owner_signed_in", json!({"how":"setup"})).summary,
        "Signed in after setup"
    );
}
