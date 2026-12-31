use super::*;
use crate::notify::model::{EVENTS, TEST};

/// The keys of RFC 8291's example: a point of the curve and 16 bytes.
const P256DH: &str =
    "BCVxsr7N_eNgVRqvHtD0zTZsEc6-VV-JvLexhqUzORcxaOzi6-AYWXvTBHm4bjyPjs7Vd8pZGH6SRpkNtoIAiw4";
const AUTH: &str = "BTBZMqHH6r4Tts7J_aSIgg";
const ENDPOINT: &str = "https://fcm.googleapis.com/fcm/send/device-address";

fn input() -> DeviceInput {
    DeviceInput {
        endpoint: ENDPOINT.into(),
        keys: DeviceKeysInput {
            p256dh: P256DH.into(),
            auth: AUTH.into(),
        },
        name: "Chrome on Windows".into(),
        origin: "https://singularr.example.com".into(),
        events: None,
    }
}

#[test]
fn a_device_is_kept_by_its_mark_and_told_what_waits_and_what_broke() {
    let v = check(&input()).unwrap_or_else(|e| panic!("{e:?}"));
    assert_eq!(v.name, "Chrome on Windows");
    assert_eq!(v.mark, mark(ENDPOINT));
    assert_eq!(v.mark.len(), 64);
    assert_eq!(v.events.len(), DEVICE_EVENTS.len(), "each is an event");
    assert!(v.events.iter().all(|id| EVENTS.iter().any(|e| e.id == id)));
    // What an answer shows holds neither the address nor a key.
    let shown = Value::Object(v.checked.settings.clone()).to_string();
    for secret in [ENDPOINT, "device-address", P256DH, AUTH] {
        assert!(!shown.contains(secret), "{secret}");
    }
    assert_eq!(
        v.checked.text("origin"),
        Some("https://singularr.example.com")
    );
}

#[test]
fn what_is_no_device_is_refused_by_its_field() {
    let refused = |change: &dyn Fn(&mut DeviceInput)| {
        let mut asked = input();
        change(&mut asked);
        match check(&asked) {
            Ok(_) => panic!("taken: {asked:?}"),
            Err(errors) => errors.into_keys().collect::<Vec<_>>(),
        }
    };
    assert_eq!(
        refused(&|d| d.endpoint = "https://10.0.0.61/push".into()),
        ["endpoint"]
    );
    assert_eq!(
        refused(&|d| d.endpoint = "https://fcm.googleapis.com.example.org/x".into()),
        ["endpoint"]
    );
    assert_eq!(refused(&|d| d.keys.p256dh = AUTH.into()), ["keys.p256dh"]);
    assert_eq!(
        refused(&|d| d.keys.p256dh = "not base64!".into()),
        ["keys.p256dh"]
    );
    assert_eq!(refused(&|d| d.keys.auth = "BTBZ".into()), ["keys.auth"]);
    assert_eq!(refused(&|d| d.name = " ".into()), ["name"]);
    for origin in ["http://singularr.example.com", "ftp://x", "", "singularr"] {
        assert_eq!(
            refused(&|d| d.origin = origin.into()),
            ["origin"],
            "{origin}"
        );
    }
    assert_eq!(
        refused(&|d| d.events = Some(vec!["no.event".into()])),
        ["events"]
    );
    // On the machine itself a browser allows push without https.
    let mut here = input();
    here.origin = "http://localhost:7300/settings".into();
    let v = check(&here).unwrap_or_else(|e| panic!("{e:?}"));
    assert_eq!(v.checked.text("origin"), Some("http://localhost:7300"));
}

#[test]
fn every_event_makes_a_message_that_fits_and_opens_a_page() {
    let v = check(&input()).unwrap_or_else(|e| panic!("{e:?}"));
    let at = "2026-12-30T22:00:00Z".parse().unwrap();
    for id in EVENTS.iter().map(|e| e.id).chain([TEST]) {
        let mut n = model::test_notice("Desk", ChannelType::Push, at);
        n.event = id.into();
        n.summary = "x".repeat(9000);
        let draft = (ChannelType::Push.registration().render)(&n);
        let sent = notice(&v.checked, draft, Some(12)).unwrap_or_else(|e| panic!("{id}: {e}"));
        assert!(sent.shown.len() <= push::NOTICE_MAX, "{id}");
        assert_eq!(
            sent.contact.as_deref(),
            Some("https://singularr.example.com")
        );
        let shown: Value = serde_json::from_slice(&sent.shown).unwrap();
        assert_eq!(shown["tag"], "d-12");
        assert!(!shown["path"].as_str().unwrap().is_empty(), "{id}");
    }
    // A title's notice opens the title.
    let mut n = model::test_notice("Desk", ChannelType::Push, at);
    n.event = "file.added".into();
    n.title = Some(model::Card {
        id: Some("movie-603".into()),
        kind: "movie".into(),
        title: "The Matrix".into(),
        year: Some(1999),
        poster: None,
    });
    let draft = (ChannelType::Push.registration().render)(&n);
    let shown: Value =
        serde_json::from_slice(&notice(&v.checked, draft, None).unwrap().shown).unwrap();
    assert_eq!(shown["path"], "title?id=movie-603");
    assert_eq!(shown["title"], "File imported: The Matrix (1999)");
    assert_eq!(shown["tag"], "test");
}

#[test]
fn a_device_is_gone_only_when_its_push_service_says_so() {
    for status in [404, 410] {
        assert!(gone(ChannelType::Push, Some(status)));
        assert!(!gone(ChannelType::Webhook, Some(status)));
    }
    for status in [
        None,
        Some(201),
        Some(400),
        Some(401),
        Some(403),
        Some(429),
        Some(500),
    ] {
        assert!(!gone(ChannelType::Push, status), "{status:?}");
    }
    assert_eq!(service_name(ENDPOINT), "Google");
    assert_eq!(service_name("https://web.push.apple.com/x"), "Apple");
    assert_eq!(service_name("https://example.org/x"), "Unknown");
}
