//! The dialogue of a subtitle made for the hearing impaired: without the sounds and the names of
//! who speaks, for a library that wants plain subtitles (#769).
//!
//! What stands in brackets goes, a speaker's name in capitals before a colon goes, and so do lines
//! of notes alone. Everything else stays as it was written, markup and times included.
use crate::captions::wordless;

/// The letters of a speaker's name at most.
const NAME: usize = 30;
/// The share of the lines that must be left. A text that is all brackets is something else.
const LEFT: f64 = 0.4;

/// One line of the subtitle: its number and time as written, and its rows.
struct Cue<'a> {
    head: Vec<&'a str>,
    rows: Vec<String>,
}

enum Block<'a> {
    Cue(Cue<'a>),
    /// A header, a note or a style.
    Other(Vec<&'a str>),
}

fn blocks(text: &str) -> Vec<Block<'_>> {
    let mut out = Vec::new();
    let mut lines = Vec::new();
    for line in text.lines() {
        if line.trim().is_empty() {
            close(&mut out, std::mem::take(&mut lines));
        } else {
            lines.push(line);
        }
    }
    close(&mut out, lines);
    out
}

fn close<'a>(out: &mut Vec<Block<'a>>, lines: Vec<&'a str>) {
    let Some(first) = lines.first() else { return };
    let owned = |rows: &[&str]| -> Vec<String> { rows.iter().map(ToString::to_string).collect() };
    if let Some(at) = lines.iter().position(|l| l.contains("-->")) {
        out.push(Block::Cue(Cue {
            head: lines[..=at].to_vec(),
            rows: owned(&lines[at + 1..]),
        }));
        return;
    }
    let first = first.trim_start_matches('\u{feff}');
    let named = ["WEBVTT", "NOTE", "STYLE", "REGION"]
        .iter()
        .any(|n| first.starts_with(n));
    match out.last_mut() {
        // An empty row inside a line: what follows still belongs to it.
        Some(Block::Cue(cue)) if !named => cue.rows.extend(owned(&lines)),
        _ => out.push(Block::Other(lines)),
    }
}

/// A text without what stands in brackets. One that is never closed stays.
fn unbracketed(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(at) = rest.find(['[', '(']) {
        let close = if rest[at..].starts_with('[') {
            ']'
        } else {
            ')'
        };
        let Some(end) = rest[at..].find(close) else {
            break;
        };
        out.push_str(&rest[..at]);
        // The rows stay rows, and the markup inside stays whole.
        let inside = &rest[at..at + end];
        out.extend(inside.chars().filter(|c| *c == '\n'));
        out.push_str(&markup(inside));
        rest = &rest[at + end + 1..];
    }
    out.push_str(rest);
    out
}

/// The end of a tag that starts here: `<i>`, `</font>`, `{\an8}`.
fn tag(text: &str) -> Option<usize> {
    let mut next = text.chars();
    let (first, second) = (next.next()?, next.next()?);
    match first {
        '<' if second == '/' || second.is_ascii_alphabetic() => text.find('>').map(|n| n + 1),
        '{' if second == '\\' => text.find('}').map(|n| n + 1),
        _ => None,
    }
}

/// The tags of a text, and the text without them.
fn apart(text: &str) -> (String, String) {
    let (mut tags, mut words) = (String::new(), String::new());
    let mut rest = text;
    while let Some(c) = rest.chars().next() {
        let n = if let Some(n) = tag(rest) {
            tags.push_str(&rest[..n]);
            n
        } else {
            words.push(c);
            c.len_utf8()
        };
        rest = &rest[n..];
    }
    (tags, words)
}

/// The tags of a text that is taken out, without those that open and close within it.
fn markup(text: &str) -> String {
    let (mut tags, _) = apart(text);
    for (open, close) in [("<i>", "</i>"), ("<b>", "</b>"), ("<u>", "</u>")] {
        while let Some(at) = tags.find(open) {
            let after = at + open.len();
            let Some(end) = tags[after..].find(close) else {
                break;
            };
            tags = format!(
                "{}{}{}",
                &tags[..at],
                &tags[after..after + end],
                &tags[after + end + close.len()..]
            );
        }
    }
    tags
}

/// How long the start of a row is that is no word: spaces, tags and the dash of who speaks.
fn lead(row: &str) -> usize {
    let mut at = 0;
    while let Some(c) = row[at..].chars().next() {
        if let Some(n) = tag(&row[at..]) {
            at += n;
        } else if c.is_whitespace() || is_dash(c) {
            at += c.len_utf8();
        } else {
            break;
        }
    }
    at
}

fn is_dash(c: char) -> bool {
    matches!(c, '-' | '\u{2010}'..='\u{2015}')
}

/// A row without the name of who speaks: `MAN 2: Go`, `- DR. LEE: No`.
fn unnamed(row: &str) -> String {
    let at = lead(row);
    let said = &row[at..];
    let named = said.find(':').filter(|n| {
        let name = &said[..*n];
        name.chars().count() <= NAME
            && name.chars().filter(|c| c.is_uppercase()).count() >= 2
            && name.chars().all(|c| {
                c.is_uppercase()
                    || c.is_numeric()
                    || c.is_whitespace()
                    || matches!(c, '.' | '\'' | '\u{2019}' | '#' | '&' | '-' | ',')
            })
            && said[n + 1..]
                .chars()
                .next()
                .is_none_or(|c| c.is_whitespace() || c == '<')
    });
    match named {
        Some(n) => format!("{}{}", &row[..at], said[n + 1..].trim_start()),
        None => row.to_string(),
    }
}

/// Whether a row is there only for its notes: `♪♪`.
fn notes(row: &str) -> bool {
    let (_, words) = apart(row);
    wordless(&words) && words.contains(['\u{266a}', '\u{266b}'])
}

/// The rows of one line that are left, or none.
fn cleaned(rows: &[String]) -> Vec<String> {
    let whole = rows.join("\n");
    let bare = unbracketed(&whole);
    let mut out: Vec<String> = Vec::new();
    let mut carried = String::new();
    for (was, row) in rows.iter().zip(bare.split('\n')) {
        let mut row = unnamed(row);
        let changed = row != *was;
        let (tags, words) = apart(&row);
        if notes(&row) || changed && !words.chars().any(char::is_alphanumeric) {
            carried.push_str(&markup(&tags));
            continue;
        }
        if changed {
            row = tidy(&row);
        }
        out.push(format!("{}{row}", std::mem::take(&mut carried)));
    }
    if let Some(last) = out.last_mut() {
        last.push_str(&carried);
    }
    // Two spoke and one is left: no dash tells them apart.
    let dashed = |rows: &[String]| {
        rows.iter()
            .filter(|r| {
                let (_, words) = apart(r);
                words.trim_start().starts_with(is_dash)
            })
            .count()
    };
    if out.len() == 1 && rows.len() > 1 && dashed(rows) > 1 && dashed(&out) == 1 {
        let row = &out[0];
        let at = lead(row);
        out[0] = format!("{}{}", apart(&row[..at]).0, &row[at..]);
    }
    out
}

/// A changed row without the gaps its description leaves.
fn tidy(row: &str) -> String {
    let mut out = String::with_capacity(row.len());
    let mut rest = row.trim();
    while let Some(n) = tag(rest) {
        out.push_str(&rest[..n]);
        rest = rest[n..].trim_start();
    }
    for c in rest.chars() {
        let gap = out.ends_with(' ');
        if gap && c.is_whitespace() {
            continue;
        }
        if gap && matches!(c, ',' | '.' | '!' | '?') {
            out.pop();
        }
        out.push(if c.is_whitespace() { ' ' } else { c });
    }
    out.replace(" </", "</")
}

/// A SubRip or WebVTT text with its dialogue alone, or as it is when there is nothing else in it.
/// `None`: too little would be left of it.
pub fn alone(text: &str) -> Option<String> {
    let parts = blocks(text);
    let mut changed = false;
    let (mut all, mut left) = (0_u32, 0_u32);
    let mut out = String::with_capacity(text.len());
    for part in &parts {
        let cue = match part {
            Block::Cue(cue) => cue,
            Block::Other(lines) => {
                out.push_str(&lines.join("\n"));
                out.push_str("\n\n");
                continue;
            }
        };
        all += 1;
        let rows = cleaned(&cue.rows);
        changed |= rows != cue.rows;
        if rows.is_empty() && !cue.rows.is_empty() {
            continue;
        }
        left += 1;
        // SubRip counts its lines.
        let counted = cue.head.len() == 2
            && cue.head[0]
                .trim_start_matches('\u{feff}')
                .trim()
                .bytes()
                .all(|b| b.is_ascii_digit());
        if counted {
            out.push_str(&left.to_string());
            out.push('\n');
            out.push_str(cue.head[1]);
        } else {
            out.push_str(&cue.head.join("\n"));
        }
        out.push('\n');
        for row in rows {
            out.push_str(&row);
            out.push('\n');
        }
        out.push('\n');
    }
    if !changed {
        return Some(text.to_string());
    }
    (f64::from(left) >= f64::from(all) * LEFT).then_some(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rows(text: &str) -> Vec<String> {
        let rows: Vec<String> = text.split('\n').map(ToString::to_string).collect();
        cleaned(&rows)
    }

    #[test]
    fn sounds_and_names_go_and_the_dialogue_stays() {
        for (was, is) in [
            ("[door creaks]", &[][..]),
            ("(MUSIC PLAYING)", &[]),
            ("\u{266a}\u{266a}", &[]),
            ("<i>[wind howling]</i>", &[]),
            ("[door\ncreaks] Who is it?", &["Who is it?"]),
            ("JOHN: Come in.", &["Come in."]),
            ("MAN 2 (on radio): Go, go!", &["Go, go!"]),
            ("- [sighs]\n- Not again.", &["Not again."]),
            ("- MARY: No.\n- DR. LEE: Yes.", &["- No.", "- Yes."]),
            ("<i>[on TV] Good evening.</i>", &["<i>Good evening.</i>"]),
            ("<i>[on TV]\nGood evening.</i>", &["<i>Good evening.</i>"]),
            ("<i>Good evening. [bell]</i>", &["<i>Good evening.</i>"]),
            ("Well [coughs], maybe.", &["Well, maybe."]),
            // The words of a song are sung.
            (
                "\u{266a} Hello, darkness \u{266a}",
                &["\u{266a} Hello, darkness \u{266a}"],
            ),
        ] {
            assert_eq!(rows(was), is, "{was}");
        }
    }

    #[test]
    fn what_only_looks_like_one_stays() {
        for same in [
            "Meet me at 10:30.",
            "He said: go.",
            "- Yes.\n- No.",
            "...",
            "I [never closed",
            "A: the first one.",
            "WE HAVE TO GO",
            "<i>Two rows,\none voice.</i>",
        ] {
            assert_eq!(rows(same).join("\n"), same);
        }
    }

    #[test]
    fn a_subtitle_keeps_its_times_and_is_counted_again() {
        let srt = "\u{feff}1\r\n00:00:01,000 --> 00:00:02,000\r\n[thunder]\r\n\r\n\
                   2\r\n00:00:03,000 --> 00:00:04,000\r\nANNA: Hello.\r\n\r\n\
                   3\r\n00:00:05,000 --> 00:00:06,000\r\nHi.\r\n";
        assert_eq!(
            alone(srt).unwrap(),
            "1\n00:00:03,000 --> 00:00:04,000\nHello.\n\n2\n00:00:05,000 --> 00:00:06,000\nHi.\n\n"
        );
        let vtt = "WEBVTT\n\nNOTE made by hand\n\n00:01.000 --> 00:02.000\n[thunder] Run!\n";
        assert_eq!(
            alone(vtt).unwrap(),
            "WEBVTT\n\nNOTE made by hand\n\n00:01.000 --> 00:02.000\nRun!\n\n"
        );
        // Nothing to take out: the same bytes.
        let plain = "1\r\n00:00:03,000 --> 00:00:04,000\r\nHello.\r\n\r\n";
        assert_eq!(alone(plain).unwrap(), plain);
        // A text all in brackets is no list of sounds.
        let all = "1\n00:00:03,000 --> 00:00:04,000\n(Hello.)\n\n";
        assert_eq!(alone(all), None);
    }
}
