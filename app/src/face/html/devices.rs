//! "Notifications" on the Updates page: this person's devices, and turning one on.
//!
//! The forms work as every form of this site does. Only the browser can subscribe a device, so
//! the script of this one block (`device.js`) fills the first form and sends it. Without it the
//! list, the test and turning off still work.
use super::esc;
use crate::requests::store::devices::{Devices, ViewerDevice};

/// The script of the block. The page that has it allows it in its content policy.
pub const SCRIPT: &str = include_str!("../device.js");

/// What a choice came to, by the word the address carries after it.
pub fn told(word: Option<&str>) -> Option<&'static str> {
    Some(match word? {
        "on" => "Notifications are on for this device. The first one is on its way.",
        "off" => "Notifications are off for that device.",
        "test" => "A test is on its way.",
        _ => return None,
    })
}

fn device(d: &ViewerDevice) -> String {
    let last = match (d.last_at, d.last_ok) {
        (Some(at), Some(false)) => format!(
            "The last notice did not arrive · {}",
            at.format("%-d %b %Y · %H:%M UTC")
        ),
        (Some(at), _) => format!("Last notice {}", at.format("%-d %b %Y · %H:%M UTC")),
        _ => format!("On since {}", d.created_at.format("%-d %b %Y · %H:%M UTC")),
    };
    format!(
        r#"<li data-mark="{mark}"><span><strong>{name}</strong> <span class="rq-here" data-here hidden>This device</span><span class="rq-facts">{last}</span></span>
        <form method="post" action="/requests/devices"><input type="hidden" name="device" value="{id}"><button class="rq-button rq-button--plain" type="submit" name="action" value="test" aria-label="Send a test to {name}">Send a test</button><button class="rq-button rq-button--plain" type="submit" name="action" value="off" aria-label="Turn off {name}">Turn off</button></form></li>"#,
        mark = esc(&d.mark),
        name = esc(&d.name),
        id = d.id
    )
}

/// The block. Nothing for a person whose requests are not Singularr's own: there is nothing to
/// tell them here.
pub fn block(devices: &Devices, word: Option<&str>) -> String {
    let Some(key) = &devices.key else {
        return String::new();
    };
    let note = told(word).map_or_else(String::new, |words| {
        format!(r#"<p class="rq-note" role="status">{words}</p>"#)
    });
    let list = if devices.mine.is_empty() {
        String::new()
    } else {
        format!(
            r#"<ul class="rq-list rq-devices" aria-label="Your devices">{}</ul>"#,
            devices.mine.iter().map(device).collect::<String>()
        )
    };
    format!(
        r#"{note}<section class="rq-mail" id="devices" data-key="{key}"><fieldset><legend>Notifications</legend>
        <p>Get a notice on your phone or computer when a request is answered and when it is ready to watch.</p>
        <form method="post" action="/requests/devices" data-turn-on hidden><input type="hidden" name="action" value="on"><input type="hidden" name="name"><input type="hidden" name="endpoint"><input type="hidden" name="p256dh"><input type="hidden" name="auth"><button class="rq-button" type="submit">Turn on for this device</button></form>
        <p class="rq-facts" data-why role="status" hidden></p><noscript><p class="rq-facts">Turning on a device needs JavaScript.</p></noscript>
        {list}</fieldset></section><script src="/assets/device.js?v=1" defer></script>"#,
        key = esc(key)
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::{TimeZone, Utc};

    fn mine(name: &str, last: Option<bool>) -> ViewerDevice {
        let at = Utc.with_ymd_and_hms(2026, 12, 31, 1, 5, 0).unwrap();
        ViewerDevice {
            id: 3,
            name: name.into(),
            mark: "ab".repeat(32),
            created_at: at,
            last_at: last.map(|_| at),
            last_ok: last,
        }
    }

    #[test]
    fn a_person_with_nothing_to_be_told_gets_no_block_and_no_script() {
        assert_eq!(block(&Devices::default(), Some("on")), "");
        let on = Devices {
            key: Some("BKey".into()),
            mine: vec![],
        };
        let html = block(&on, None);
        assert!(html.contains(r#"data-key="BKey""#) && html.contains("/assets/device.js"));
        assert!(!html.contains("<ul") && !html.contains("rq-note"));
        // A word nobody chose from is not repeated.
        assert!(!block(&on, Some("<b>")).contains("<b>"));
        assert!(block(&on, Some("off")).contains("Notifications are off for that device."));
    }

    #[test]
    fn a_device_is_named_as_text_and_says_how_its_last_notice_went() {
        let html = block(
            &Devices {
                key: Some("BKey".into()),
                mine: vec![
                    mine(r#"<i>"Mine"</i>"#, Some(true)),
                    mine("Chrome on Windows", Some(false)),
                    mine("Safari on iPhone", None),
                ],
            },
            None,
        );
        assert!(!html.contains("<i>"));
        assert!(html.contains("Last notice 31 Dec 2026 · 01:05 UTC"));
        assert!(html.contains("The last notice did not arrive"));
        assert!(html.contains("On since 31 Dec 2026"));
        assert_eq!(html.matches(r#"value="off""#).count(), 3);
    }

    #[test]
    fn the_script_asks_nothing_of_another_site() {
        for word in ["http://", "https://", "fetch(", "innerHTML", "eval("] {
            assert!(!SCRIPT.contains(word), "{word}");
        }
    }
}
