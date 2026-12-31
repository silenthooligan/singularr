//! Exercise every registration without a database, network or stored credentials.
use serde_json::{Value, json};
use singularr_connector_notifications::{ChannelType, Draft, summary_notice, test_notice};

#[test]
fn panel_order_and_every_format_are_stable() {
    let expected = [
        "slack",
        "discord",
        "email",
        "webhook",
        "ntfy",
        "telegram",
        "pushover",
        "gotify",
        "teams",
        "matrix",
        "pushbullet",
        "apprise",
        "push",
    ];
    assert_eq!(ChannelType::ALL.map(ChannelType::as_str), expected);
    for (kind, id) in ChannelType::ALL.into_iter().zip(expected) {
        let reg = kind.registration();
        assert_eq!(reg.kind, kind);
        assert_eq!(ChannelType::parse(id), Some(kind));
        assert!(!reg.label.is_empty() && !reg.fields.is_empty());
        let n = test_notice("Desk <1>", kind, "2026-12-20T18:00:00Z".parse().unwrap());
        let draft = (reg.render)(&n);
        if kind == ChannelType::Email {
            let Draft::Email {
                subject,
                text,
                html,
            } = draft
            else {
                panic!("email expected")
            };
            assert!(subject.contains("Desk <1>") && text.contains("Desk <1>"));
            assert!(html.contains("Desk &lt;1&gt;") && !html.contains("Desk <1>"));
            continue;
        }
        if kind == ChannelType::Push {
            let Draft::Push {
                title,
                body,
                path,
                urgent,
            } = draft
            else {
                panic!("a device's notice expected")
            };
            assert_eq!(title, "Test message: Desk <1>");
            assert!(body.contains("Type: Device"));
            assert_eq!(
                (path.as_str(), urgent),
                ("settings#tab=notifications", false)
            );
            continue;
        }
        let Draft::Post(body) = draft else {
            panic!("JSON expected")
        };
        for key in [
            "token",
            "user",
            "topic",
            "chat_id",
            "secret",
            "signingSecret",
            "password",
            "room",
            "channel_tag",
            "tag",
        ] {
            assert!(body.get(key).is_none(), "{id} supplied {key}");
        }
        match kind {
            ChannelType::Slack => assert!(body["blocks"].is_array()),
            ChannelType::Discord => assert_eq!(body["allowed_mentions"]["parse"], json!([])),
            ChannelType::Webhook => {
                assert_eq!(body["test"], true);
                assert_eq!(body["schemaVersion"], 1);
                assert_eq!(body.get("eventId"), Some(&Value::Null));
            }
            ChannelType::Ntfy => assert_eq!(body["priority"], 3),
            ChannelType::Telegram => assert_eq!(body["parse_mode"], "HTML"),
            ChannelType::Pushover => assert_eq!(body["html"], 1),
            ChannelType::Gotify => assert!(body["message"].is_string()),
            ChannelType::Teams => {
                assert_eq!(body["attachments"][0]["content"]["type"], "AdaptiveCard");
                assert!(
                    !body.to_string().contains("\"TextBlock\""),
                    "marks are read there"
                );
            }
            ChannelType::Matrix => {
                assert_eq!(body["msgtype"], "m.text");
                assert_eq!(
                    body["body"],
                    "Test message: Desk <1>\nChannel: Desk <1>\nType: Matrix"
                );
                assert!(
                    body["formatted_body"]
                        .as_str()
                        .unwrap()
                        .contains("Desk &lt;1&gt;")
                );
            }
            ChannelType::Pushbullet => assert_eq!(body["type"], "note"),
            ChannelType::Apprise => assert_eq!(body["type"], "info"),
            ChannelType::Email | ChannelType::Push => unreachable!(),
        }
    }
}

/// Three notices of two kinds as one message: what happened, how often, and to what.
#[test]
fn a_summary_counts_each_kind_of_event_and_names_what_it_was_about() {
    let at = "2026-12-31T08:00:00Z".parse().unwrap();
    let one = |seq: i64, event: &str, subject: &str| {
        let mut n = test_notice("x", ChannelType::Ntfy, at);
        n.event = event.into();
        n.seq = Some(seq);
        n.subject = subject.into();
        n.facts.clear();
        n.test = false;
        n
    };
    let held = [
        one(5, "file.added", "Signal Coast"),
        one(9, "request.created", "Paper Moons"),
        one(7, "file.added", "Signal Coast"),
    ];
    let n = summary_notice(&held, at, Some("https://media.example.org".into()));
    assert_eq!(
        (n.event.as_str(), n.seq, n.test),
        ("summary", Some(9), false)
    );
    let facts: Vec<(&str, &str)> = n
        .facts
        .iter()
        .map(|f| (f.label.as_str(), f.value.as_str()))
        .collect();
    assert_eq!(
        facts,
        [
            ("Request created", "Paper Moons"),
            ("File imported (2)", "Signal Coast")
        ]
    );
    for kind in ChannelType::ALL {
        match (kind.registration().render)(&n) {
            Draft::Post(body) => {
                let text = body.to_string();
                assert!(text.contains("3 notifications"), "{kind:?}: {text}");
                assert!(text.contains("Paper Moons"), "{kind:?}: {text}");
                assert!(!text.contains("Open title"), "{kind:?}: {text}");
            }
            Draft::Email { subject, html, .. } => {
                assert_eq!(subject, "Summary: 3 notifications");
                assert!(html.contains("Open Singularr"));
            }
            Draft::Push { title, path, .. } => {
                assert_eq!(title, "Summary: 3 notifications");
                assert_eq!(path, "journal");
            }
        }
    }
    let many: Vec<_> = (0..9)
        .map(|i| one(i, "title.added", &format!("Title {i}")))
        .collect();
    let n = summary_notice(&many, at, None);
    assert_eq!(n.facts[0].label, "Title added (9)");
    assert_eq!(
        n.facts[0].value,
        "Title 0, Title 1, Title 2, Title 3, Title 4 and 4 more"
    );
}

#[test]
fn webhook_event_identity_survives_large_sequence_numbers() {
    let mut n = test_notice(
        "Desk",
        ChannelType::Webhook,
        "2026-12-20T18:00:00Z".parse().unwrap(),
    );
    n.test = false;
    n.seq = Some(i64::MAX);
    n.event = "demand.reported".into();
    let Draft::Post(body) = (ChannelType::Webhook.registration().render)(&n) else {
        panic!("webhook expected")
    };
    assert_eq!(body["eventId"], "e-9223372036854775807");
}
