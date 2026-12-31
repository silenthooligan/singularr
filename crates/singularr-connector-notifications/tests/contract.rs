//! Exercise every registration without a database, network or stored credentials.
use serde_json::{Value, json};
use singularr_connector_notifications::{ChannelType, Draft, test_notice};

#[test]
fn panel_order_and_the_nine_formats_are_stable() {
    let expected = [
        "slack", "discord", "email", "webhook", "ntfy", "telegram", "pushover", "gotify", "push",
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
            ChannelType::Email | ChannelType::Push => unreachable!(),
        }
    }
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
