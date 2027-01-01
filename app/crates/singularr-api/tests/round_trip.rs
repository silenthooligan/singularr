//! What the server writes, the browser reads back whole: every type of the workspace answer, with
//! each optional part present and with each left out.

use chrono::{TimeZone, Utc};
use singularr_api::workspace::{
    Acting, Attention, Formats, Portal, Profile, RemovalHold, ServerName, Workspace,
    WorkspaceCounts, WorkspaceLibrary, WorkspaceUser,
};
use singularr_api::{ActionView, IntegrationView};

fn at(hour: u32) -> chrono::DateTime<Utc> {
    Utc.with_ymd_and_hms(2026, 12, 14, hour, 0, 0).unwrap()
}

fn sparse() -> Workspace {
    Workspace {
        name: "Singularr".into(),
        mode: "observe".into(),
        acting: vec![],
        user: WorkspaceUser {
            name: "owner@example.com".into(),
            role: "owner".into(),
        },
        libraries: vec![WorkspaceLibrary {
            management: None,
            native_search_revision: None,
            owner_defined: false,
            sidebar_hidden: false,
            id: "lib-1".into(),
            kind: "movie".into(),
            name: "Movies".into(),
            plex_key: None,
            manager: None,
            locations: vec![],
            titles: None,
            have: None,
            size: None,
            episodes: None,
            albums: None,
            artists: None,
            tracks: None,
        }],
        integrations: vec![],
        counts: WorkspaceCounts {
            attention: 0,
            queue: 0,
            requests_pending: 0,
            wanted: None,
            moved: None,
        },
        server: None,
        portal: None,
        requests_by: None,
        sign_out: None,
        attention: vec![Attention {
            id: "radarr".into(),
            kind: "integration".into(),
            title: "Radarr".into(),
            detail: "No answer".into(),
            tone: "bad".into(),
            since: None,
            act: None,
            page: None,
            hold_until: None,
            holds: vec![],
        }],
        profiles: vec![],
        formats: Formats {
            time_zone: String::new(),
            date: "D MMM YYYY".into(),
            time: "24h".into(),
        },
        generated: at(1),
    }
}

fn full() -> Workspace {
    let mut w = sparse();
    w.mode = "act".into();
    w.acting = vec![Acting {
        id: "bridge".into(),
        name: "Processing".into(),
    }];
    w.libraries[0] = WorkspaceLibrary {
        management: Some("native".into()),
        native_search_revision: Some(3),
        owner_defined: true,
        sidebar_hidden: true,
        plex_key: Some("1".into()),
        manager: Some("radarr".into()),
        locations: vec!["/media/movies".into()],
        titles: Some(10),
        have: Some(9),
        size: Some(1 << 40),
        episodes: Some(0),
        albums: Some(0),
        artists: Some(0),
        tracks: Some(0),
        ..w.libraries[0].clone()
    };
    w.integrations = vec![IntegrationView {
        id: "bridge".into(),
        kind: "bridge".into(),
        name: "Processing".into(),
        role: "processing".into(),
        state: "ok".into(),
        version: Some("1.2".into()),
        detail: "Read 3 flows".into(),
        access: "act".into(),
        access_source: "environment".into(),
        actions: vec![ActionView {
            id: "send".into(),
            label: "Send a file to a flow".into(),
            access: "act".into(),
        }],
    }];
    w.counts.wanted = Some(4);
    w.server = Some(ServerName {
        name: Some("Media".into()),
        version: Some("1.40".into()),
    });
    w.portal = Some(Portal {
        name: "Requests".into(),
        url: "https://requests.example.com".into(),
    });
    w.requests_by = Some("seerr".into());
    w.sign_out = Some("/oauth2/sign_out".into());
    w.attention[0] = Attention {
        since: Some(at(2)),
        act: Some(7),
        page: Some("movie-603".into()),
        holds: vec![RemovalHold {
            pass: "requests".into(),
            count: 2,
            since: at(3),
            set_since: at(4),
        }],
        ..w.attention[0].clone()
    };
    w.profiles = vec![Profile {
        id: "hd".into(),
        name: "HD".into(),
        label: "HD".into(),
        kind: Some("movie".into()),
        cutoff: Some(600),
        min_score: 0,
        upgrade_step: 10,
    }];
    w
}

#[test]
fn every_workspace_answer_reads_back_as_it_was_written() {
    for workspace in [sparse(), full()] {
        let json = serde_json::to_string(&workspace).unwrap();
        let back: Workspace = serde_json::from_str(&json).unwrap();
        assert_eq!(back, workspace, "{json}");
    }
}

#[test]
fn the_parts_left_out_when_empty_stay_out_of_the_json() {
    let json = serde_json::to_value(sparse()).unwrap();
    for key in ["server", "portal", "signOut"] {
        assert!(json.get(key).is_none(), "{key}: {json}");
    }
    let library = &json["libraries"][0];
    for key in [
        "nativeSearchRevision",
        "ownerDefined",
        "sidebarHidden",
        "titles",
        "tracks",
    ] {
        assert!(library.get(key).is_none(), "{key}: {library}");
    }
    let attention = &json["attention"][0];
    for key in ["since", "act", "page", "holds"] {
        assert!(attention.get(key).is_none(), "{key}: {attention}");
    }
    assert!(json["counts"].get("wanted").is_none());
    // The names the web client reads.
    assert_eq!(json["counts"]["requestsPending"], 0);
    assert_eq!(json["formats"]["timeZone"], "");
}

#[test]
fn an_integration_is_named_by_its_type_on_the_wire() {
    let json = serde_json::to_value(&full().integrations[0]).unwrap();
    assert_eq!(json["type"], "bridge");
    assert_eq!(json["accessSource"], "environment");
    assert_eq!(json["actions"][0]["label"], "Send a file to a flow");
}

#[test]
fn a_removal_hold_with_a_field_it_does_not_know_is_refused() {
    let mut hold = serde_json::json!({
        "pass": "requests",
        "count": 1,
        "since": "2026-12-14T03:00:00Z",
        "set_since": "2026-12-14T04:00:00Z"
    });
    assert!(serde_json::from_value::<RemovalHold>(hold.clone()).is_ok());
    hold["extra"] = serde_json::json!(1);
    assert!(serde_json::from_value::<RemovalHold>(hold).is_err());
}
