//! The email a person gets about their own request: three looks that come with Singularr, or the
//! owner's own HTML, and the words for each kind of update.
//!
//! - A template is HTML with fields: `{{title}}` is the field as text, `{{#poster}}..{{/poster}}`
//!   is kept only when the field is not empty. Nothing else is read as a command, so what a
//!   template can do is what a page of text can do.
//! - A field is always written as text. Words that came from outside (a title, a name) cannot
//!   become markup.
//! - A template that cannot be used never stops a mail: the shipped look goes out instead, and
//!   [`Built::fell_back`] says so.
//! - Every mail has a plain text part, and every HTML part says how to stop the mails.
//!
//! Pure: who is told, and the send, are the host's.

use crate::message::html;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

/// The most a template of the owner's may hold, in bytes. Gmail cuts a mail off at 102 KB.
pub const TEMPLATE_MAX: usize = 64 * 1024;
/// The most characters of a subject, a heading and a message the owner writes.
pub const SUBJECT_MAX: usize = 200;
pub const HEADING_MAX: usize = 120;
pub const MESSAGE_MAX: usize = 1000;

/// A kind of update a person can be told about.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
pub struct Kind {
    /// The stage of a request, or `automatic` for an approval by rule.
    pub id: &'static str,
    pub label: &'static str,
    /// Which of the person's two choices covers it: `decisions` or `ready`.
    pub choice: &'static str,
    /// Told unless the owner says otherwise.
    pub by_default: bool,
    pub heading: &'static str,
    pub message: &'static str,
    pub button: &'static str,
}

const fn kind(
    id: &'static str,
    label: &'static str,
    choice: &'static str,
    by_default: bool,
    heading: &'static str,
    message: &'static str,
    button: &'static str,
) -> Kind {
    Kind {
        id,
        label,
        choice,
        by_default,
        heading,
        message,
        button,
    }
}

const OPEN: &str = "Open the title";
const MINE: &str = "Open my requests";

/// Every kind, in the order a request goes through them.
pub const KINDS: [Kind; 9] = [
    kind(
        "created",
        "Request received",
        "decisions",
        false,
        "Request received",
        "Your request is waiting for an answer.",
        MINE,
    ),
    kind(
        "approved",
        "Approved by a person",
        "decisions",
        true,
        "Request approved",
        "Your request was approved. Singularr is looking for it now.",
        MINE,
    ),
    kind(
        "automatic",
        "Approved by a rule",
        "decisions",
        false,
        "Request approved",
        "Your request was approved right away. Singularr is looking for it now.",
        MINE,
    ),
    kind(
        "scopeChanged",
        "Approved in part",
        "decisions",
        true,
        "Request approved in part",
        "{{reason}}",
        MINE,
    ),
    kind(
        "declined",
        "Declined",
        "decisions",
        true,
        "Request declined",
        "{{reason}}",
        MINE,
    ),
    kind(
        "available",
        "Ready to watch",
        "ready",
        true,
        "Ready to watch",
        "It is in the library now. Enjoy!",
        OPEN,
    ),
    kind(
        "failed",
        "Could not be delivered",
        "ready",
        false,
        "Your request needs attention",
        "Something went wrong on the way. The server owner can look into it. You do not need to ask again.",
        MINE,
    ),
    kind(
        "unavailable",
        "No longer in the library",
        "ready",
        false,
        "No longer available",
        "It is no longer in the library.",
        OPEN,
    ),
    kind(
        "issueResolved",
        "Reported problem resolved",
        "decisions",
        true,
        "Problem resolved",
        "The problem you reported is marked as resolved. Try the title again, and report it once more if something is still wrong.",
        OPEN,
    ),
];

pub fn kind_of(id: &str) -> Option<&'static Kind> {
    KINDS.iter().find(|k| k.id == id)
}

/// The looks that come with Singularr: id, name and template.
pub const LOOKS: [(&str, &str, &str); 3] = [
    ("poster", "Poster", include_str!("letters/poster.html")),
    ("compact", "Compact", include_str!("letters/compact.html")),
    ("plain", "Plain", include_str!("letters/plain.html")),
];
/// The look of the owner's own template.
pub const OWN: &str = "own";

fn shipped(look: &str) -> &'static str {
    LOOKS
        .iter()
        .find(|(id, _, _)| *id == look)
        .unwrap_or(&LOOKS[0])
        .2
}

/// The fields a template and the owner's words can use, and what each one is.
pub const FIELDS: [(&str, &str); 12] = [
    ("heading", "What happened, in a few words"),
    ("title", "The title with its year"),
    ("details", "The seasons, the episode or the edition, and 4K"),
    ("message", "The sentence for this kind of email"),
    ("reason", "Why a request was declined or cut down"),
    ("person", "The name of the person who asked"),
    ("poster", "The address of the poster image"),
    ("link", "The page the button opens"),
    ("button", "The words on the button"),
    ("site", "The name of your request site"),
    ("stop", "The page where a person chooses their emails"),
    ("subject", "The subject line"),
];
/// What the owner's words can use: a word cannot hold itself.
pub const WORD_FIELDS: [&str; 5] = ["title", "details", "reason", "person", "site"];

/// The owner's words for one kind of update. What is empty is the shipped text.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase", deny_unknown_fields)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
pub struct Words {
    #[serde(skip_serializing_if = "String::is_empty")]
    pub subject: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub heading: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub message: String,
}

impl Words {
    pub fn is_empty(&self) -> bool {
        self == &Words::default()
    }
}

/// What one mail is about.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Subject {
    pub title: String,
    pub details: String,
    pub reason: String,
    pub person: String,
    pub site: String,
    /// The poster's address. The host gives one only from a host of artwork.
    pub poster: String,
    pub link: String,
    pub stop: String,
}

/// A mail ready to be addressed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Built {
    pub subject: String,
    pub text: String,
    pub html: String,
    /// The owner's own template could not be used, so this is the first shipped look.
    pub fell_back: bool,
}

type Values<'a> = BTreeMap<&'a str, String>;

/// One piece of a template.
#[derive(Debug, PartialEq, Eq)]
enum Piece<'t> {
    Text(&'t str),
    Field(&'t str),
    /// Kept only when the field is not empty.
    When(&'t str, Vec<Piece<'t>>),
}

/// How many parts may lie in each other. No real mail needs more, and none may exhaust the stack.
const DEPTH: usize = 8;

/// The text a template's pieces are made of, or what is wrong with it in a sentence.
fn pieces<'t>(
    mut rest: &'t str,
    known: &[&str],
    inside: Option<&str>,
    depth: usize,
) -> Result<(Vec<Piece<'t>>, &'t str), String> {
    let mut out = Vec::new();
    loop {
        let Some(at) = rest.find("{{") else {
            if let Some(name) = inside {
                return Err(format!("The part {{{{#{name}}}}} has no end."));
            }
            out.push(Piece::Text(rest));
            return Ok((out, ""));
        };
        out.push(Piece::Text(&rest[..at]));
        let after = &rest[at + 2..];
        let Some(end) = after.find("}}") else {
            return Err("A field starts with {{ and has no }}.".into());
        };
        let tag = after[..end].trim();
        rest = &after[end + 2..];
        let (mark, name) = match tag.as_bytes().first() {
            Some(b'#' | b'/') => tag.split_at(1),
            _ => ("", tag),
        };
        let name = name.trim();
        if !known.contains(&name) {
            let shown: String = name.chars().take(40).collect();
            return Err(format!("There is no field named \u{201c}{shown}\u{201d}."));
        }
        match mark {
            "" => out.push(Piece::Field(name)),
            "#" => {
                if depth == DEPTH {
                    return Err("Too many parts lie in each other.".into());
                }
                let (inner, left) = pieces(rest, known, Some(name), depth + 1)?;
                out.push(Piece::When(name, inner));
                rest = left;
            }
            _ if inside == Some(name) => return Ok((out, rest)),
            _ => return Err(format!("{{{{/{name}}}}} ends a part that is not open.")),
        }
    }
}

fn write(pieces: &[Piece<'_>], values: &Values<'_>, escape: bool, out: &mut String) {
    let value = |name: &str| values.get(name).map_or("", String::as_str);
    for piece in pieces {
        match piece {
            Piece::Text(text) => out.push_str(text),
            Piece::Field(name) if escape => out.push_str(&html(value(name))),
            Piece::Field(name) => out.push_str(value(name)),
            Piece::When(name, inner) => {
                if !value(name).trim().is_empty() {
                    write(inner, values, escape, out);
                }
            }
        }
    }
}

fn all_fields() -> Vec<&'static str> {
    FIELDS.iter().map(|(name, _)| *name).collect()
}

/// What mail programs drop or refuse. A mail with one of these is not shown as it was made.
const REFUSED: [(&str, &str); 7] = [
    ("<script", "a script"),
    ("<iframe", "a frame"),
    ("<object", "an embedded object"),
    ("<embed", "an embedded object"),
    ("<form", "a form"),
    ("<base", "a base address"),
    ("javascript:", "a script address"),
];

/// Whether a tag of `text` (in lower case) has an attribute that runs a script: `onload=` and
/// its kind, outside of the text between tags.
fn runs_a_script(text: &str) -> bool {
    text.split('<').skip(1).any(|part| {
        let tag = part.split('>').next().unwrap_or_default();
        tag.split(|c: char| c.is_ascii_whitespace() || matches!(c, '"' | '\'' | '/'))
            .any(|word| {
                word.strip_prefix("on")
                    .and_then(|w| w.split_once('='))
                    .is_some_and(|(name, _)| {
                        !name.is_empty() && name.bytes().all(|b| b.is_ascii_lowercase())
                    })
            })
    })
}

/// What keeps the owner's own template from being used, in a sentence. None: it can be.
pub fn template_problem(template: &str) -> Option<String> {
    if template.trim().is_empty() {
        return Some("The template is empty.".into());
    }
    if template.len() > TEMPLATE_MAX {
        return Some(
            "The template is larger than 64 KB. Link images instead of embedding them.".into(),
        );
    }
    let lower = template.to_ascii_lowercase();
    if let Some((_, what)) = REFUSED.iter().find(|(tag, _)| lower.contains(tag)) {
        return Some(format!(
            "The template holds {what}. Mail programs remove it."
        ));
    }
    if runs_a_script(&lower) {
        return Some("The template holds a script. Mail programs remove it.".into());
    }
    match pieces(template, &all_fields(), None, 0) {
        Err(why) => Some(why),
        Ok((found, _)) if !says(&found, &["title", "subject", "message"]) => {
            Some("The template shows neither the title nor the message.".into())
        }
        Ok(_) => None,
    }
}

/// Whether one of `names` is written somewhere.
fn says(pieces: &[Piece<'_>], names: &[&str]) -> bool {
    pieces.iter().any(|p| match p {
        Piece::Field(name) => names.contains(name),
        Piece::When(_, inner) => says(inner, names),
        Piece::Text(_) => false,
    })
}

/// What is wrong with the owner's words for a kind: the field and a sentence.
pub fn words_problem(words: &Words) -> Option<(&'static str, String)> {
    for (key, text, most) in [
        ("subject", &words.subject, SUBJECT_MAX),
        ("heading", &words.heading, HEADING_MAX),
        ("message", &words.message, MESSAGE_MAX),
    ] {
        if text.chars().count() > most {
            return Some((key, format!("Use at most {most} characters.")));
        }
        if key != "message" && text.chars().any(char::is_control) {
            return Some((key, "Use one line.".into()));
        }
        if let Err(why) = pieces(text, &WORD_FIELDS, None, 0) {
            return Some((key, why));
        }
    }
    None
}

/// A text of the owner's with its fields filled in. One that cannot be read is the shipped one.
fn filled(own: &str, shipped: &str, values: &Values<'_>) -> String {
    let text = if own.trim().is_empty() { shipped } else { own };
    let read =
        pieces(text, &WORD_FIELDS, None, 0).or_else(|_| pieces(shipped, &WORD_FIELDS, None, 0));
    let mut out = String::new();
    if let Ok((found, _)) = read {
        write(&found, values, false, &mut out);
    }
    out
}

fn one_line(text: &str) -> String {
    text.split(|c: char| c.is_whitespace() || c.is_control())
        .filter(|w| !w.is_empty())
        .collect::<Vec<_>>()
        .join(" ")
}

/// The way to stop the mails, for a template that does not say it.
fn stop_line(stop: &str) -> String {
    format!(
        "<p style=\"margin:24px 16px;text-align:center;font-family:sans-serif;font-size:13px;line-height:19px\"><a href=\"{}\">Choose which emails you get</a></p>",
        html(stop)
    )
}

fn with_stop(mut page: String, stop: &str) -> String {
    let line = stop_line(stop);
    // ASCII lower case keeps every byte in place, so the position fits the page.
    match page.to_ascii_lowercase().rfind("</body>") {
        Some(at) => page.insert_str(at, &line),
        None => page.push_str(&line),
    }
    page
}

fn plain(values: &Values<'_>) -> String {
    let v = |name: &str| values.get(name).map_or("", String::as_str);
    let mut text = format!("{}: {}\n", v("heading"), v("title"));
    if !v("details").is_empty() {
        text.push_str(v("details"));
        text.push('\n');
    }
    text.push_str(&format!("\n{}\n", v("message")));
    if !v("link").is_empty() {
        text.push_str(&format!("\n{}: {}\n", v("button"), v("link")));
    }
    text.push_str(&format!(
        "\n{}\nChoose which emails you get: {}\n",
        v("site"),
        v("stop")
    ));
    text
}

/// The mail for one kind of update. `own`: the owner's template, used when `look` is [`OWN`].
pub fn build(kind: &Kind, look: &str, own: Option<&str>, words: &Words, about: &Subject) -> Built {
    let mut values: Values<'_> = BTreeMap::from([
        ("title", one_line(&about.title)),
        ("details", one_line(&about.details)),
        ("reason", one_line(&about.reason)),
        ("person", one_line(&about.person)),
        ("site", one_line(&about.site)),
        ("poster", about.poster.clone()),
        ("link", about.link.clone()),
        ("stop", about.stop.clone()),
        ("button", kind.button.to_string()),
    ]);
    let heading = one_line(&filled(&words.heading, kind.heading, &values));
    let message = filled(&words.message, kind.message, &values);
    values.insert("message", message.trim().to_string());
    let subject = one_line(&filled(&words.subject, "", &values));
    values.insert(
        "subject",
        if subject.is_empty() {
            format!("{heading}: {}", values["title"])
        } else {
            subject
        },
    );
    values.insert("heading", heading);

    let known = all_fields();
    let own = (look == OWN)
        .then(|| own.filter(|t| template_problem(t).is_none()))
        .flatten();
    let fell_back = look == OWN && own.is_none();
    let template = own.unwrap_or_else(|| shipped(look));
    let mut page = String::with_capacity(template.len() + 1024);
    let mut stops = false;
    if let Ok((found, _)) = pieces(template, &known, None, 0) {
        write(&found, &values, true, &mut page);
        stops = says(&found, &["stop"]);
    }
    if !stops {
        page = with_stop(page, &values["stop"]);
    }
    Built {
        subject: values["subject"].clone(),
        text: plain(&values),
        html: page,
        fell_back,
    }
}

/// A letter as a mail program in dark (or light) shows it, for a preview that does not depend on
/// the owner's own screen.
pub fn themed(page: &str, dark: bool) -> String {
    let mut out = String::with_capacity(page.len());
    let mut rest = page;
    // `@media (prefers-color-scheme: dark)`, whatever its spaces and its case.
    while let Some(at) = rest.to_ascii_lowercase().find("(prefers-color-scheme") {
        let Some(end) = rest[at..].find(')') else {
            break;
        };
        let asks_dark = rest[at..at + end].to_ascii_lowercase().contains("dark");
        out.push_str(&rest[..at]);
        out.push_str(if asks_dark == dark {
            "(min-width:0)"
        } else {
            "(max-width:0)"
        });
        rest = &rest[at + end + 1..];
    }
    out.push_str(rest);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    /// What Settings shows in the demo and in its browser test (`web/data/request-mail.json`): the
    /// kinds, the looks and the fields as this code has them, and a letter of each look. To write it
    /// again: run this test with `--nocapture` and take the line after `REQUEST_MAIL`.
    #[test]
    fn the_sample_shows_what_this_code_says() {
        let poster = "data:image/svg+xml,%3Csvg xmlns='http://www.w3.org/2000/svg' width='342' height='513'%3E%3Crect width='342' height='513' fill='%23274156'/%3E%3Ccircle cx='171' cy='190' r='74' fill='%23e8a33d'/%3E%3Cpath d='M0 330h342v183H0z' fill='%231c2f3f'/%3E%3C/svg%3E";
        let about = Subject {
            title: "Signal Coast (2024)".into(),
            details: "Director's Cut · 4K".into(),
            reason: String::new(),
            person: "Sam".into(),
            site: "Singularr Requests".into(),
            poster: poster.into(),
            link: "https://requests.example.org/movie/603?format=4k".into(),
            stop: "https://requests.example.org/requests/updates#email".into(),
        };
        let ready = kind_of("available").unwrap();
        let mut previews = serde_json::Map::new();
        for (look, _, _) in LOOKS {
            let built = build(ready, look, None, &Words::default(), &about);
            for (scheme, dark) in [("light", false), ("dark", true)] {
                previews.insert(
                    format!("{look}-{scheme}"),
                    serde_json::json!({"subject": built.subject, "text": built.text,
                        "html": themed(&built.html, dark)}),
                );
            }
        }
        let says = serde_json::json!({
            "view": {
                "rules": {"revision": 1, "server": 1,
                    "letters": KINDS.iter().filter(|k| k.by_default).map(|k| k.id).collect::<Vec<_>>(),
                    "notices": KINDS.iter().filter(|k| k.by_default).map(|k| k.id).collect::<Vec<_>>(),
                    "look": "poster", "ownHtml": null, "words": {}},
                "servers": [{"id": 1, "name": "House mail", "from": "singularr@example.org", "on": true}],
                "kinds": KINDS,
                "looks": LOOKS.iter().map(|(id, label, html)|
                    serde_json::json!({"id": id, "label": label, "html": html})).collect::<Vec<_>>(),
                "fields": FIELDS.iter().map(|(name, about)|
                    serde_json::json!({"name": name, "about": about, "inWords": WORD_FIELDS.contains(name)})).collect::<Vec<_>>(),
                "people": {"reached": 4, "choseNone": 1, "waiting": 2},
            },
            "previews": previews,
        });
        println!("REQUEST_MAIL {says}");
        let sample: serde_json::Value =
            serde_json::from_str(include_str!("letters/sample.json")).unwrap();
        assert_eq!(sample, says);
    }

    fn about() -> Subject {
        Subject {
            title: "Kingdom of Heaven (2005)".into(),
            details: "Director's Cut · 4K".into(),
            reason: "Your request allowance has been used.".into(),
            person: "Sam".into(),
            site: "Singularr Requests".into(),
            poster: "https://image.tmdb.org/t/p/w342/a.jpg".into(),
            link: "https://requests.example.org/movie/1495".into(),
            stop: "https://requests.example.org/requests/updates#email".into(),
        }
    }

    fn of(id: &str) -> &'static Kind {
        kind_of(id).unwrap()
    }

    #[test]
    fn every_look_makes_every_letter_with_a_way_to_stop() {
        for (look, _, template) in LOOKS {
            assert_eq!(template_problem(template), None, "{look}");
            for kind in &KINDS {
                let made = build(kind, look, None, &Words::default(), &about());
                assert!(!made.fell_back);
                assert!(!made.html.contains("{{"), "{look} {}", kind.id);
                assert!(made.html.contains("Kingdom of Heaven (2005)"));
                assert!(made.html.contains("/requests/updates#email"));
                assert_eq!(made.html.matches("Choose which emails you get").count(), 1);
                assert!(made.text.contains("Kingdom of Heaven (2005)"));
                assert!(made.text.contains("/requests/updates#email"));
                assert!(made.subject.ends_with(": Kingdom of Heaven (2005)"));
            }
        }
    }

    #[test]
    fn a_field_is_text_wherever_it_comes_from() {
        let mut bad = about();
        bad.title = "<img src=x onerror=alert(1)>\r\nBcc: x@example.org".into();
        bad.person = "\"><script>".into();
        let made = build(of("available"), "poster", None, &Words::default(), &bad);
        assert!(!made.html.contains("<img src=x") && !made.html.contains("<script"));
        assert!(!made.subject.contains('\n') && !made.subject.contains('\r'));
        // A title that looks like a field stays the title.
        bad.title = "{{stop}}".into();
        let made = build(of("available"), "plain", None, &Words::default(), &bad);
        assert!(made.html.contains("Ready to watch: {{stop}}"));
    }

    #[test]
    fn a_part_without_its_field_is_left_out() {
        let mut bare = about();
        bare.poster.clear();
        bare.details.clear();
        let made = build(of("available"), "poster", None, &Words::default(), &bare);
        assert!(!made.html.contains("<img") && !made.html.contains("{{"));
        assert!(
            made.text
                .starts_with("Ready to watch: Kingdom of Heaven (2005)\n\n")
        );
    }

    #[test]
    fn the_owner_s_words_replace_the_shipped_ones() {
        let words = Words {
            subject: "{{title}} is here".into(),
            heading: "Movie night".into(),
            message: "Hi {{person}}, {{title}} is on the server.".into(),
        };
        assert_eq!(words_problem(&words), None);
        let made = build(of("available"), "compact", None, &words, &about());
        assert_eq!(made.subject, "Kingdom of Heaven (2005) is here");
        assert!(made.html.contains("Movie night: Kingdom of Heaven (2005)"));
        assert!(
            made.html
                .contains("Hi Sam, Kingdom of Heaven (2005) is on the server.")
        );
        // A reason is the shipped message of a refusal.
        let made = build(of("declined"), "plain", None, &Words::default(), &about());
        assert!(made.text.contains("Your request allowance has been used."));
    }

    #[test]
    fn words_that_cannot_be_used_are_named() {
        let words = |subject: &str, message: &str| Words {
            subject: subject.into(),
            message: message.into(),
            ..Words::default()
        };
        assert_eq!(words_problem(&words("{{titel}}", "")).unwrap().0, "subject");
        assert_eq!(
            words_problem(&words("two\nlines", "")).unwrap().0,
            "subject"
        );
        assert_eq!(words_problem(&words("", "two\nlines")), None);
        // A message cannot hold itself.
        assert_eq!(
            words_problem(&words("", "{{message}}")).unwrap().0,
            "message"
        );
        assert!(words_problem(&words(&"a".repeat(SUBJECT_MAX + 1), "")).is_some());
    }

    #[test]
    fn a_template_of_the_owner_s_is_used_and_gets_a_way_to_stop() {
        let own = "<html><body><h1>{{ title }}</h1>{{#details}}<p>{{details}}</p>{{/details}}</BODY></html>";
        assert_eq!(template_problem(own), None);
        let made = build(of("available"), OWN, Some(own), &Words::default(), &about());
        assert!(!made.fell_back);
        assert!(
            made.html
                .starts_with("<html><body><h1>Kingdom of Heaven (2005)</h1>")
        );
        assert!(
            made.html
                .contains("Choose which emails you get</a></p></BODY></html>")
        );
        let bare = build(
            of("available"),
            OWN,
            Some("{{title}}"),
            &Words::default(),
            &about(),
        );
        assert!(bare.html.contains("Choose which emails you get"));
    }

    #[test]
    fn a_template_that_cannot_be_used_is_named_and_the_shipped_look_goes_out() {
        let long = format!("{{{{title}}}}{}", "a".repeat(TEMPLATE_MAX));
        let deep = format!("{}{{{{title}}}}", "{{#title}}".repeat(DEPTH + 1));
        for (template, says) in [
            ("", "empty"),
            (long.as_str(), "64 KB"),
            ("<p>{{titel}}</p>", "titel"),
            ("<p>{{title</p>", "no }}"),
            ("{{#title}}<b>", "no end"),
            ("{{title}}{{/title}}", "not open"),
            ("{{#title}}{{#details}}{{/title}}{{/details}}", "not open"),
            ("<p>Hello</p>", "neither"),
            ("{{title}}<SCRIPT>1</SCRIPT>", "a script"),
            ("<form>{{title}}</form>", "a form"),
            ("<a href=\"JavaScript:x()\">{{title}}</a>", "script address"),
            ("<img src=x onerror=x()>{{title}}", "a script"),
            (deep.as_str(), "Too many"),
        ] {
            let why = template_problem(template).unwrap_or_default();
            assert!(why.contains(says), "{template:.40}: {why}");
            let made = build(
                of("available"),
                OWN,
                Some(template),
                &Words::default(),
                &about(),
            );
            assert!(made.fell_back);
            assert!(made.html.contains("Kingdom of Heaven (2005)"));
        }
        assert!(build(of("available"), OWN, None, &Words::default(), &about()).fell_back);
        // Words between tags are not attributes.
        assert_eq!(template_problem("<p>{{title}} is on=now</p>"), None);
    }

    #[test]
    fn a_preview_shows_the_letter_in_the_light_that_is_asked_for() {
        let page = "<style>@media (prefers-color-scheme: dark) { a{} } @media (Prefers-Color-Scheme:light){ b{} }</style>";
        assert_eq!(
            themed(page, true),
            "<style>@media (min-width:0) { a{} } @media (max-width:0){ b{} }</style>"
        );
        assert_eq!(
            themed(page, false),
            "<style>@media (max-width:0) { a{} } @media (min-width:0){ b{} }</style>"
        );
        assert_eq!(
            themed("(prefers-color-scheme", true),
            "(prefers-color-scheme"
        );
    }
}
