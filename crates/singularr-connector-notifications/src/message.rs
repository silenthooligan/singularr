use super::model::{EVENTS, Notice, SUMMARY, Tone, artwork, group_of, label_of, tone_of};
use chrono::SecondsFormat;
use serde_json::{Value, json};

/// The words on the way back: to the title, or to the workspace when a message is about several.
fn open(n: &Notice) -> &'static str {
    if n.event == SUMMARY {
        "Open Singularr"
    } else {
        "Open title"
    }
}

/// A formatted notice before the host attaches the address or credentials.
pub enum Draft {
    Post(Value),
    Email {
        subject: String,
        text: String,
        html: String,
    },
    /// What a device shows. The host encrypts it.
    Push {
        title: String,
        body: String,
        /// The page of the installation a tap opens, relative to its own address.
        path: String,
        /// Shown without waiting for the device to wake by itself.
        urgent: bool,
    },
}

pub(crate) fn push_draft(n: &Notice) -> Draft {
    let headline = headline(n);
    let said = plain_text(n);
    Draft::Push {
        // A test and a notice without words of its own say one thing, not the same twice.
        body: if said == headline {
            String::new()
        } else {
            said
        },
        title: headline,
        path: page_of(n),
        urgent: tone_of(&n.event) == Tone::Bad,
    }
}

/// The page that shows what a notice is about: the title's own, else the one its group is on.
fn page_of(n: &Notice) -> String {
    let title = n.title.as_ref().and_then(|t| t.id.as_deref());
    if let Some(id) = title.filter(|id| id.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-'))
    {
        return format!("title?id={id}");
    }
    match group_id(&n.event) {
        "requests" => "requests",
        "downloads" => "activity",
        "library" => "library",
        "processing" => "processing",
        "system" if n.event.starts_with("integration.") => "settings#tab=integrations",
        "system" | SUMMARY => "journal",
        // A test: where the device was turned on.
        _ => "settings#tab=notifications",
    }
    .to_string()
}

pub(crate) fn email_draft(n: &Notice) -> Draft {
    Draft::Email {
        subject: headline(n),
        text: mail_text(n),
        html: mail_html(n),
    }
}
pub(crate) fn slack_draft(n: &Notice) -> Draft {
    Draft::Post(slack(n))
}
pub(crate) fn discord_draft(n: &Notice) -> Draft {
    Draft::Post(discord(n))
}
pub(crate) fn webhook_draft(n: &Notice) -> Draft {
    Draft::Post(webhook(n))
}
pub(crate) fn ntfy_draft(n: &Notice) -> Draft {
    Draft::Post(ntfy(n))
}
pub(crate) fn telegram_draft(n: &Notice) -> Draft {
    Draft::Post(telegram(n))
}
pub(crate) fn pushover_draft(n: &Notice) -> Draft {
    Draft::Post(pushover(n))
}
pub(crate) fn gotify_draft(n: &Notice) -> Draft {
    Draft::Post(gotify(n))
}
pub(crate) fn teams_draft(n: &Notice) -> Draft {
    Draft::Post(teams(n))
}
pub(crate) fn matrix_draft(n: &Notice) -> Draft {
    Draft::Post(matrix(n))
}
pub(crate) fn pushbullet_draft(n: &Notice) -> Draft {
    Draft::Post(pushbullet(n))
}
pub(crate) fn apprise_draft(n: &Notice) -> Draft {
    Draft::Post(apprise(n))
}

/// At most `max` characters, with `...` where it was cut.
pub fn cut(text: &str, max: usize) -> String {
    if text.chars().count() <= max {
        return text.to_string();
    }
    let mut out: String = text.chars().take(max.saturating_sub(3)).collect();
    out.push_str("...");
    out
}

/// The title with its year, or what the notice is about.
pub(crate) fn about(n: &Notice) -> String {
    match &n.title {
        Some(t) => match t.year {
            Some(year) => format!("{} ({year})", t.title),
            None => t.title.clone(),
        },
        None => n.subject.clone(),
    }
}

/// The first line of every message: `File upgraded: Breaking Bad (2008)`.
pub fn headline(n: &Notice) -> String {
    let label = label_of(&n.event);
    let about = about(n);
    if about.is_empty() {
        label.to_string()
    } else {
        format!("{label}: {about}")
    }
}

/// The body of a message: what happened, else what it is about, else the headline.
fn text_of(n: &Notice) -> String {
    if !n.summary.trim().is_empty() {
        return n.summary.clone();
    }
    let about = about(n);
    if about.is_empty() { headline(n) } else { about }
}

/// The poster's address, when it is on an artwork host the page's content policy allows.
fn poster(n: &Notice) -> Option<&str> {
    n.title
        .as_ref()
        .and_then(|t| t.poster.as_deref())
        .filter(|p| artwork(p))
}

/// The time in words every destination reads alike.
fn when(n: &Notice) -> String {
    n.at.format("%Y-%m-%d %H:%M UTC").to_string()
}

/// The group's id of an event, for the webhook's document.
fn group_id(event: &str) -> &'static str {
    EVENTS
        .iter()
        .find(|e| e.id == event)
        .map(|e| e.group)
        .unwrap_or(if event == SUMMARY { SUMMARY } else { "test" })
}

/// Text for HTML: `&`, `<`, `>` and quotes escaped.
pub fn html(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for c in text.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&#39;"),
            c => out.push(c),
        }
    }
    out
}

/// Text for Slack's mrkdwn: its three control characters escaped.
fn slack_text(text: &str) -> String {
    text.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
}

/// Text for markdown (Discord, Gotify): every character that marks something, escaped.
pub fn markdown(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for c in text.chars() {
        if matches!(
            c,
            '\\' | '*' | '_' | '~' | '`' | '|' | '>' | '#' | '[' | ']'
        ) {
            out.push('\\');
        }
        out.push(c);
    }
    out
}

pub fn slack(n: &Notice) -> Value {
    let about = about(n);
    let mut lines: Vec<String> = Vec::new();
    if !about.is_empty() {
        lines.push(match &n.link {
            Some(link) => format!("*<{}|{}>*", slack_text(link), slack_text(&about)),
            None => format!("*{}*", slack_text(&about)),
        });
    }
    if !n.summary.trim().is_empty() {
        lines.push(slack_text(&n.summary));
    }
    if lines.is_empty() {
        lines.push(slack_text(&headline(n)));
    }
    let mut section = json!({
        "type": "section",
        "text": {"type": "mrkdwn", "text": cut(&lines.join("\n"), 3000)},
    });
    if let Some(poster) = poster(n) {
        section["accessory"] =
            json!({"type": "image", "image_url": poster, "alt_text": cut(&about, 2000)});
    }
    let mut blocks = vec![
        json!({"type": "header", "text": {"type": "plain_text", "text": cut(label_of(&n.event), 150)}}),
        section,
    ];
    if !n.facts.is_empty() {
        let fields: Vec<Value> = n
            .facts
            .iter()
            .take(10)
            .map(|f| {
                json!({
                    "type": "mrkdwn",
                    "text": cut(&format!("*{}*\n{}", slack_text(&f.label), slack_text(&f.value)), 2000),
                })
            })
            .collect();
        blocks.push(json!({"type": "section", "fields": fields}));
    }
    blocks.push(json!({
        "type": "context",
        "elements": [{
            "type": "mrkdwn",
            "text": format!(
                "{} · <!date^{}^{{date_short_pretty}} {{time}}|{}>",
                group_of(&n.event),
                n.at.timestamp(),
                when(n)
            ),
        }],
    }));
    json!({"text": cut(&slack_text(&headline(n)), 3000), "blocks": blocks})
}

pub fn discord(n: &Notice) -> Value {
    let mut embed = json!({
        "title": cut(&markdown(&headline(n)), 256),
        "description": cut(&markdown(&text_of(n)), 4096),
        "color": tone_of(&n.event).color(),
        "timestamp": n.at.to_rfc3339_opts(SecondsFormat::Secs, true),
        "footer": {"text": group_of(&n.event)},
    });
    if let Some(link) = &n.link {
        embed["url"] = json!(link);
    }
    if let Some(poster) = poster(n) {
        embed["thumbnail"] = json!({"url": poster});
    }
    if !n.facts.is_empty() {
        embed["fields"] = Value::Array(
            n.facts
                .iter()
                .take(25)
                .map(|f| {
                    json!({
                        "name": cut(&f.label, 256),
                        "value": cut(&markdown(&f.value), 1024),
                        "inline": true,
                    })
                })
                .collect(),
        );
    }
    // No text of a message may ping anyone.
    json!({"embeds": [embed], "allowed_mentions": {"parse": []}})
}

/// The webhook's document. Its title card keeps a poster from an artwork host only.
pub fn webhook(n: &Notice) -> Value {
    let title = n.title.clone().map(|mut card| {
        card.poster = card.poster.filter(|p| artwork(p));
        card
    });
    let event_id = n
        .seq
        .filter(|seq| !n.test && *seq > 0)
        .map(|seq| format!("e-{seq}"));
    json!({
        "schemaVersion": 1,
        "eventId": event_id,
        "event": n.event,
        "label": label_of(&n.event),
        "group": group_id(&n.event),
        "test": n.test,
        "at": n.at,
        "kind": n.kind,
        "summary": n.summary,
        "subject": n.subject,
        "title": title,
        "facts": n.facts,
        "link": n.link,
        "journal": n.journal,
    })
}

/// The text of a message where a destination shows plain text: what happened, then the
/// facts, a line each.
fn plain_text(n: &Notice) -> String {
    let mut text = text_of(n);
    for f in &n.facts {
        text.push_str(&format!("\n{}: {}", f.label, f.value));
    }
    text
}

fn ntfy(n: &Notice) -> Value {
    let mut body = json!({
        "title": cut(&headline(n), 250),
        "message": cut(&plain_text(n), 4096),
        "priority": if tone_of(&n.event) == Tone::Bad { 4 } else { 3 },
    });
    if let Some(link) = &n.link {
        body["click"] = json!(link);
    }
    if let Some(poster) = poster(n) {
        body["icon"] = json!(poster);
    }
    body
}

fn telegram(n: &Notice) -> Value {
    let mut text = format!("<b>{}</b>", html(&headline(n)));
    if !n.summary.trim().is_empty() {
        text.push('\n');
        text.push_str(&html(&n.summary));
    }
    if !n.facts.is_empty() {
        text.push('\n');
        for f in &n.facts {
            text.push_str(&format!("\n<b>{}</b>: {}", html(&f.label), html(&f.value)));
        }
    }
    if let Some(link) = &n.link {
        text.push_str(&format!("\n\n<a href=\"{}\">{}</a>", html(link), open(n)));
    }
    let preview = match poster(n) {
        Some(poster) => json!({"url": poster, "prefer_small_media": true}),
        None => json!({"is_disabled": true}),
    };
    json!({
        "text": text,
        "parse_mode": "HTML",
        "link_preview_options": preview,
    })
}

fn pushover(n: &Notice) -> Value {
    let mut message = html(&text_of(n));
    for f in &n.facts {
        message.push_str(&format!("\n<b>{}</b>: {}", html(&f.label), html(&f.value)));
    }
    let mut body = json!({
        "title": cut(&headline(n), 250),
        "message": cut(&message, 1024),
        "html": 1,
        "timestamp": n.at.timestamp(),
    });
    if let Some(link) = &n.link {
        body["url"] = json!(link);
        body["url_title"] = json!(open(n));
    }
    body
}

fn gotify(n: &Notice) -> Value {
    let mut message = markdown(&text_of(n));
    if !n.facts.is_empty() {
        message.push('\n');
        for f in &n.facts {
            message.push_str(&format!(
                "  \n**{}**: {}",
                markdown(&f.label),
                markdown(&f.value)
            ));
        }
    }
    if let Some(link) = &n.link {
        message.push_str(&format!("\n\n[{}]({link})", open(n)));
    }
    let mut shown = json!({});
    if let Some(link) = &n.link {
        shown["click"] = json!({"url": link});
    }
    if let Some(poster) = poster(n) {
        shown["bigImageUrl"] = json!(poster);
    }
    json!({
        "title": cut(&headline(n), 250),
        "message": message,
        "priority": if tone_of(&n.event) == Tone::Bad { 8 } else { 5 },
        "extras": {
            "client::display": {"contentType": "text/markdown"},
            "client::notification": shown,
        },
    })
}

/// An Adaptive Card, as a Teams workflow posts it. Every text is a run: Teams reads no marks in
/// it, so a title with a star or a bracket stays as it is, and nothing in it mentions anyone.
fn teams(n: &Notice) -> Value {
    let line =
        |runs: Vec<Value>| json!({"type": "RichTextBlock", "spacing": "Small", "inlines": runs});
    let run = |text: &str| json!({"type": "TextRun", "text": cut(text, 2000)});
    let color = match tone_of(&n.event) {
        Tone::Ok => "Good",
        Tone::Bad => "Attention",
        Tone::Warn => "Warning",
        Tone::Info | Tone::Proc => "Accent",
    };
    let mut words = vec![json!({"type": "RichTextBlock", "inlines": [
        {"type": "TextRun", "text": label_of(&n.event), "color": color, "weight": "Bolder", "size": "Small"},
    ]})];
    let about = about(n);
    if !about.is_empty() {
        words.push(line(vec![
            json!({"type": "TextRun", "text": cut(&about, 500), "weight": "Bolder", "size": "Medium"}),
        ]));
    }
    if !n.summary.trim().is_empty() {
        words.push(line(vec![run(&n.summary)]));
    }
    for f in &n.facts {
        words.push(line(vec![
            json!({"type": "TextRun", "text": format!("{}: ", f.label), "isSubtle": true}),
            run(&f.value),
        ]));
    }
    words.push(line(vec![
        json!({"type": "TextRun", "text": format!("{}, {}", group_of(&n.event), when(n)), "isSubtle": true, "size": "Small"}),
    ]));
    let body = match poster(n) {
        Some(src) => json!([{"type": "ColumnSet", "columns": [
            {"type": "Column", "width": "auto", "items": [
                {"type": "Image", "url": src, "width": "80px", "altText": cut(&about, 200)},
            ]},
            {"type": "Column", "width": "stretch", "items": words},
        ]}]),
        None => Value::Array(words),
    };
    let mut card = json!({
        "$schema": "http://adaptivecards.io/schemas/adaptive-card.json",
        "type": "AdaptiveCard",
        "version": "1.4",
        "body": body,
    });
    if let Some(link) = &n.link {
        card["actions"] = json!([{"type": "Action.OpenUrl", "title": open(n), "url": link}]);
    }
    json!({
        "type": "message",
        "attachments": [{
            "contentType": "application/vnd.microsoft.card.adaptive",
            "contentUrl": Value::Null,
            "content": card,
        }],
    })
}

/// A room message in plain text and in the HTML Matrix takes. It is `m.text`: clients stay silent
/// for an `m.notice`.
fn matrix(n: &Notice) -> Value {
    let mut text = headline(n);
    let mut formatted = format!("<strong>{}</strong>", html(&headline(n)));
    if !n.summary.trim().is_empty() {
        text.push_str(&format!("\n{}", n.summary));
        formatted.push_str(&format!("<br>{}", html(&n.summary)));
    }
    if !n.facts.is_empty() {
        formatted.push_str("<ul>");
        for f in &n.facts {
            text.push_str(&format!("\n{}: {}", f.label, f.value));
            formatted.push_str(&format!("<li>{}: {}</li>", html(&f.label), html(&f.value)));
        }
        formatted.push_str("</ul>");
    }
    if let Some(link) = &n.link {
        text.push_str(&format!("\n{}: {link}", open(n)));
        if n.facts.is_empty() {
            formatted.push_str("<br>");
        }
        formatted.push_str(&format!("<a href=\"{}\">{}</a>", html(link), open(n)));
    }
    json!({
        "msgtype": "m.text",
        "body": text,
        "format": "org.matrix.custom.html",
        "formatted_body": formatted,
        // No text of a message may ping anyone.
        "m.mentions": {},
    })
}

fn pushbullet(n: &Notice) -> Value {
    let mut body = json!({
        "type": "note",
        "title": cut(&headline(n), 250),
        "body": cut(&plain_text(n), 4096),
    });
    if let Some(link) = &n.link {
        body["type"] = json!("link");
        body["url"] = json!(link);
    }
    body
}

/// What an Apprise server passes on: plain text, which it turns into each service's own form.
fn apprise(n: &Notice) -> Value {
    let mut text = plain_text(n);
    if let Some(link) = &n.link {
        text.push_str(&format!("\n{}: {link}", open(n)));
    }
    json!({
        "title": cut(&headline(n), 250),
        "body": cut(&text, 8000),
        "type": match tone_of(&n.event) {
            Tone::Ok => "success",
            Tone::Bad => "failure",
            Tone::Warn => "warning",
            Tone::Info | Tone::Proc => "info",
        },
        "format": "text",
    })
}

/// The text part of an email.
fn mail_text(n: &Notice) -> String {
    let mut text = format!("{}\n\n{}\n", headline(n), text_of(n));
    if !n.facts.is_empty() {
        text.push('\n');
        for f in &n.facts {
            text.push_str(&format!("{}: {}\n", f.label, f.value));
        }
    }
    if let Some(link) = &n.link {
        text.push_str(&format!("\n{}: {link}\n", open(n)));
    }
    text.push_str(&format!("\n{}, {}\n", group_of(&n.event), when(n)));
    text
}

/// The HTML part of an email: one card, with the poster beside the words when there is one.
fn mail_html(n: &Notice) -> String {
    const MUTED: &str = "color:#7a6a5d";
    let mut facts = String::new();
    for f in &n.facts {
        facts.push_str(&format!(
            "<tr><td style=\"padding:2px 16px 2px 0;{MUTED}\">{}</td><td style=\"padding:2px 0\">{}</td></tr>",
            html(&f.label),
            html(&f.value)
        ));
    }
    let facts = if facts.is_empty() {
        String::new()
    } else {
        format!(
            "<table role=\"presentation\" cellpadding=\"0\" cellspacing=\"0\" style=\"font-size:13px;line-height:1.5\">{facts}</table>"
        )
    };
    let poster = poster(n)
        .map(|src| {
            format!(
                "<td valign=\"top\" width=\"96\" style=\"padding:0 16px 0 0\"><img src=\"{}\" width=\"80\" alt=\"{}\" style=\"display:block;border-radius:4px\"></td>",
                html(src),
                html(&about(n))
            )
        })
        .unwrap_or_default();
    let link = n
        .link
        .as_ref()
        .map(|href| {
            format!(
                "<p style=\"margin:16px 0 0\"><a href=\"{}\" style=\"display:inline-block;padding:8px 14px;border-radius:4px;background:#5daeff;color:#ffffff;text-decoration:none;font-size:13px\">{}</a></p>",
                html(href),
                open(n)
            )
        })
        .unwrap_or_default();
    let about = about(n);
    let heading = if about.is_empty() {
        html(label_of(&n.event))
    } else {
        html(&about)
    };
    let summary = if n.summary.trim().is_empty() {
        String::new()
    } else {
        format!(
            "<p style=\"margin:0 0 12px;font-size:14px;line-height:1.5\">{}</p>",
            html(&n.summary)
        )
    };
    format!(
        "<!doctype html><html><head><meta charset=\"utf-8\"><title>{title}</title></head>\
<body style=\"margin:0;padding:24px;background:#f4efe9;color:#2d2421;font-family:-apple-system,'Segoe UI',Roboto,Helvetica,Arial,sans-serif\">\
<table role=\"presentation\" cellpadding=\"0\" cellspacing=\"0\" width=\"100%\" style=\"max-width:560px;margin:0 auto;background:#ffffff;border:1px solid #e3d9cc;border-radius:6px\"><tr><td style=\"padding:20px\">\
<p style=\"margin:0 0 12px;font-size:12px;{MUTED}\">{group} · {label}</p>\
<table role=\"presentation\" cellpadding=\"0\" cellspacing=\"0\"><tr>{poster}<td valign=\"top\">\
<h1 style=\"margin:0 0 6px;font-size:18px;line-height:1.3\">{heading}</h1>{summary}{facts}{link}</td></tr></table>\
<p style=\"margin:16px 0 0;font-size:12px;{MUTED}\">{at}</p>\
</td></tr></table></body></html>",
        title = html(&headline(n)),
        group = html(group_of(&n.event)),
        label = html(label_of(&n.event)),
        at = html(&when(n)),
    )
}
