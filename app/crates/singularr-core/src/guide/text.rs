//! A text of a guide, reduced to plain text.
//!
//! The guide writes its descriptions for its own site: markdown with HTML tags, comments,
//! include directives, macros of the site and admonition blocks. Here such a text is data from
//! outside. [`plain`] drops what it knows as markup and renders nothing: no tag, no link and
//! no image it finds reaches a page.
//!
//! It is no sanitizer. What it gives back is text ([`Plain`]). That text may still hold angle
//! brackets, brackets and braces: a tag never closed, a mark nested deeper than the reducer
//! follows, a sign that is no markup at all. Whoever draws it escapes it, as any text from
//! outside. The tests state what comes out of hostile input, case by case.

use super::{is_control, is_unseen};
use regex::Regex;
use serde::Serialize;
use std::fmt;
use std::sync::LazyLock;

fn pattern(text: &str) -> Regex {
    Regex::new(text).expect("a pattern of this module, checked by its tests")
}

static COMMENT: LazyLock<Regex> = LazyLock::new(|| pattern(r"(?s)<!--.*?(?:-->|\z)"));
static BREAK: LazyLock<Regex> = LazyLock::new(|| pattern(r"(?i)<br\s*/?>"));
static AUTOLINK: LazyLock<Regex> = LazyLock::new(|| pattern(r"<(https?://[^<>\s]+)>"));
/// A tag whose attribute values may hold `>` between quotes.
static TAG: LazyLock<Regex> =
    LazyLock::new(|| pattern(r#"<[A-Za-z/!?](?:[^<>"']|"[^"]*"|'[^']*')*>"#));
static INCLUDE: LazyLock<Regex> = LazyLock::new(|| pattern(r"(?s)\{!.*?!\}"));
static SNIPPET_BLOCK: LazyLock<Regex> = LazyLock::new(|| {
    pattern(r"(?m)^[ \t]*-{1,3}8<-{1,3}[ \t]*\n(?:[^\n]*\n)*?[ \t]*-{1,3}8<-{1,3}[ \t]*$")
});
/// The include mark of the guide's site, at the start of a line or after a space: `--8<--`
/// inside a word is text (`5-8<-10`).
static SNIPPET: LazyLock<Regex> =
    LazyLock::new(|| pattern(r#"(?m)(^|[ \t])-{1,3}8<-{1,3}(?:[ \t]*(?:"[^"\n]*"|'[^'\n]*'))?"#));
static STATEMENT: LazyLock<Regex> = LazyLock::new(|| pattern(r"(?s)\{%.*?%\}|\{#[^\n]*?#\}"));
static MACRO: LazyLock<Regex> = LazyLock::new(|| pattern(r"\{\{[^{}]*\}\}"));
static MACRO_ANY: LazyLock<Regex> = LazyLock::new(|| pattern(r"(?s)\{\{.*?\}\}"));
/// A line that ends with a colon and a macro of the site: `... score: {{ ... }}`.
static MACRO_LINE: LazyLock<Regex> =
    LazyLock::new(|| pattern(r"(?m)^[^\n]*:[ \t]*`?(\{\{[^{}\n]*\}\})`?[ \t]*$"));
static QUOTED: LazyLock<Regex> = LazyLock::new(|| pattern(r"'([^']*)'"));
static ATTRIBUTES: LazyLock<Regex> = LazyLock::new(|| pattern(r"\{\s*[:.#][^{}\n]*\}"));
static ENTITY: LazyLock<Regex> = LazyLock::new(|| {
    pattern(r"&(?:#([0-9]{1,7})|#[xX]([0-9a-fA-F]{1,6})|(lt|gt|amp|quot|apos|nbsp));")
});
static ADMONITION: LazyLock<Regex> = LazyLock::new(|| pattern(r"^(?:!!!|\?\?\?)\+?[ \t]*(.*)$"));
static ADMONITION_TITLE: LazyLock<Regex> =
    LazyLock::new(|| pattern(r#"^[\w-]*(?:[ \t]+[\w-]+)*[ \t]*"(.*)"[ \t]*$"#));
static REFERENCE: LazyLock<Regex> = LazyLock::new(|| pattern(r"\[([^\]]+)\]\[[^\]]*\]"));
static DEFINITION: LazyLock<Regex> = LazyLock::new(|| pattern(r"^ {0,3}\[[^\]]+\]:\s*\S"));
static UNDERLINED: LazyLock<Regex> =
    LazyLock::new(|| pattern(r"(^|[^\w])_(\S(?:[^_]*\S)?)_($|[^\w])"));
static ESCAPE: LazyLock<Regex> = LazyLock::new(|| pattern(r"\\([\\`*_{}\[\]()#+.!<>|-])"));
static SPACES: LazyLock<Regex> = LazyLock::new(|| pattern(r"[ \t]{2,}"));
static HEADING: LazyLock<Regex> = LazyLock::new(|| pattern(r"^#{1,6}\s+"));
static RULE: LazyLock<Regex> = LazyLock::new(|| pattern(r"^(?:-{3,}|\*{3,}|_{3,})$"));
static TABLE_RULE: LazyLock<Regex> = LazyLock::new(|| pattern(r"^\|?[\s:|-]*-[\s:|-]*\|[\s:|-]*$"));
static BULLET: LazyLock<Regex> = LazyLock::new(|| pattern(r"^[*+]\s+"));
static TITLE: LazyLock<Regex> = LazyLock::new(|| pattern(r"^\*\*(.+)\*\*$"));

/// How often one removal of markup is repeated over a text ([`strip`]). One round takes every
/// tag, comment, include and macro it finds, nested ones too. A further round takes what the
/// round before uncovered: a mark put together from two.
///
/// A text is stripped twice: before its markdown is read and after it. So a mark is followed
/// through twice this many rounds at most. One nested deeper stays in the text, as text.
pub(crate) const ROUNDS: usize = 8;

/// Plain text from outside: a text of a guide after [`plain`].
///
/// The reducer dropped the markup it knows. The text is not markup-free by promise: it may
/// hold angle brackets and any other sign. Escape it where it is drawn, as any text from
/// outside. It holds no control character but the line break.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Default, Serialize)]
#[serde(transparent)]
pub struct Plain(String);

impl Plain {
    pub fn as_str(&self) -> &str {
        &self.0
    }

    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    pub fn into_string(self) -> String {
        self.0
    }
}

impl std::ops::Deref for Plain {
    type Target = str;

    fn deref(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for Plain {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl PartialEq<str> for Plain {
    fn eq(&self, other: &str) -> bool {
        self.0 == other
    }
}

impl PartialEq<&str> for Plain {
    fn eq(&self, other: &&str) -> bool {
        self.0 == *other
    }
}

/// The longest title of a description and the longest line under a name in a table, in
/// characters. A longer one is cut there.
pub const LINE_MAX: usize = 200;

/// A text of `max` characters at most. A longer one is cut and ends in an ellipsis: after its
/// last whole word where one ends in the last thirty characters, else between two characters.
fn cut(text: String, max: usize) -> String {
    let Some((end, _)) = text.char_indices().nth(max.saturating_sub(1)) else {
        return text;
    };
    if text[end..].chars().nth(1).is_none() {
        return text;
    }
    let kept = &text[..end];
    let word = kept
        .char_indices()
        .rev()
        .take(30)
        .find(|(_, c)| c.is_whitespace())
        .map_or(kept, |(at, _)| &kept[..at]);
    format!("{}\u{2026}", word.trim_end())
}

/// A description file of the guide: the bold line it opens with and the text under it.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Description {
    /// The line the file opens with if that line is bold: the format's name in full,
    /// [`LINE_MAX`] characters at most.
    pub title: Option<Plain>,
    /// The rest. Paragraphs are apart by one empty line.
    pub text: Plain,
}

/// Reads a description file of the guide.
pub fn description(source: &str) -> Description {
    let text = strip(heads(&clean(source)));
    let lines: Vec<&str> = text.lines().map(str::trim).collect();
    let first = lines.iter().position(|line| !line.is_empty());
    let title = first.and_then(|at| {
        TITLE
            .captures(lines[at])
            .map(|found| (at, cut(finish(vec![inline(found[1].trim())]), LINE_MAX)))
    });
    match title {
        Some((at, title)) if !title.is_empty() => Description {
            title: Some(Plain(title)),
            text: Plain(finish(markdown(&lines[at + 1..]))),
        },
        _ => Description {
            title: None,
            text: Plain(finish(markdown(&lines))),
        },
    }
}

/// Any text of the guide as plain text: a description a JSON file carries, a file's text.
pub fn plain(source: &str) -> Plain {
    let text = strip(heads(&clean(source)));
    let lines: Vec<&str> = text.lines().map(str::trim).collect();
    Plain(finish(markdown(&lines)))
}

/// A source with line feeds alone between its lines and no control character: a tab becomes
/// a space, any other one is dropped.
fn clean(source: &str) -> String {
    let source = source.replace("\r\n", "\n").replace('\r', "\n");
    source
        .chars()
        .filter_map(|c| match c {
            '\n' => Some('\n'),
            '\t' => Some(' '),
            c if is_control(c) => None,
            c => Some(c),
        })
        .collect()
}

/// The head of an admonition (`!!! note "Title"`) becomes its title, written as the guide
/// writes it. A head without a title in quotes leaves its own words (`!!! warning` leaves
/// `Warning`). An empty title leaves nothing. A line that ends with a colon and a macro
/// that stands for no word is dropped: the sentence would end in nothing.
fn heads(source: &str) -> String {
    let mut out = String::with_capacity(source.len());
    for line in source.lines() {
        let trimmed = line.trim();
        if trimmed.starts_with("!!!") || trimmed.starts_with("???") {
            let rest = ADMONITION
                .captures(trimmed)
                .and_then(|found| found.get(1))
                .map_or("", |rest| rest.as_str().trim());
            match ADMONITION_TITLE.captures(rest) {
                Some(found) => out.push_str(found[1].trim()),
                None => {
                    let mut letters = rest.chars();
                    if let Some(first) = letters.next() {
                        out.extend(first.to_uppercase());
                        out.push_str(letters.as_str());
                    }
                }
            }
        } else {
            out.push_str(line);
        }
        out.push('\n');
    }
    MACRO_LINE
        .replace_all(&out, |found: &regex::Captures<'_>| {
            if macro_word(&found[1]).is_empty() {
                String::new()
            } else {
                found[0].to_owned()
            }
        })
        .into_owned()
}

/// What is markup of HTML or of the guide's site goes, over the whole text, until a round
/// changes nothing or [`ROUNDS`] are done.
fn strip(mut text: String) -> String {
    for _ in 0..ROUNDS {
        let next = strip_once(&text);
        if next == text {
            break;
        }
        text = next;
    }
    text
}

fn strip_once(text: &str) -> String {
    let text = COMMENT.replace_all(text, "");
    let text = BREAK.replace_all(&text, "\n");
    let text = AUTOLINK.replace_all(&text, "$1");
    let text = TAG.replace_all(&text, "");
    let text = tags(&text);
    let text = INCLUDE.replace_all(&text, "");
    let text = SNIPPET_BLOCK.replace_all(&text, "");
    let text = SNIPPET.replace_all(&text, "$1");
    let text = STATEMENT.replace_all(&text, "");
    let text = MACRO.replace_all(&text, |found: &regex::Captures<'_>| macro_word(&found[0]));
    let text = MACRO_ANY.replace_all(&text, "");
    ATTRIBUTES.replace_all(&text, "").into_owned()
}

/// Every run from a `<` that opens a tag to the next `>`, nested runs with it, in one walk.
/// A `<` opens a tag before a letter, `/`, `!` or `?`. A tag ends in its paragraph: an
/// empty line closes none and forgets the ones that are open.
fn tags(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut open: Vec<usize> = Vec::new();
    let mut chars = text.chars().peekable();
    let mut last = '\0';
    while let Some(c) = chars.next() {
        match c {
            '<' if chars
                .peek()
                .is_some_and(|next| next.is_ascii_alphabetic() || "/!?".contains(*next)) =>
            {
                open.push(out.len());
                out.push(c);
            }
            '>' if !open.is_empty() => {
                let start = open.pop().unwrap_or(out.len());
                out.truncate(start);
            }
            '\n' if last == '\n' => {
                open.clear();
                out.push(c);
            }
            c => out.push(c),
        }
        last = c;
    }
    out
}

/// What stands for a macro of the guide's site. `{{ radarr['cf']['sdr']['name'] }}` stands for
/// the name of the custom format in the file `sdr.json`: the file's name is kept. Any other
/// macro stands for nothing.
fn macro_word(text: &str) -> String {
    let words: Vec<&str> = QUOTED
        .captures_iter(text)
        .filter_map(|found| found.get(1))
        .map(|word| word.as_str())
        .collect();
    match words.as_slice() {
        [.., word, "name"] => (*word).to_owned(),
        _ => String::new(),
    }
}

/// The entities HTML needs written out, the space that does not break and a character by
/// its number. A number of a control character writes nothing.
///
/// They are decoded once, as the last step, after every tag is gone ([`finish`]). Nothing
/// reads what they wrote: an author who wrote a tag by its entities gets that tag as text,
/// and an entity that writes an ampersand before another entity leaves that one as written.
/// No depth of nesting makes a tag that is then taken for markup.
fn entities(text: &str) -> String {
    if !text.contains('&') {
        return text.to_owned();
    }
    ENTITY
        .replace_all(text, |found: &regex::Captures<'_>| {
            let numbered = |digits: &str, radix: u32| {
                u32::from_str_radix(digits, radix)
                    .ok()
                    .and_then(char::from_u32)
                    .filter(|c| !is_control(*c))
                    .map(String::from)
                    .unwrap_or_default()
            };
            if let Some(digits) = found.get(1) {
                return numbered(digits.as_str(), 10);
            }
            if let Some(digits) = found.get(2) {
                return numbered(digits.as_str(), 16);
            }
            match &found[3] {
                "lt" => "<",
                "gt" => ">",
                "amp" => "&",
                "quot" => "\"",
                "apos" => "'",
                _ => " ",
            }
            .to_owned()
        })
        .into_owned()
}

/// The markdown of each line, once: block marks dropped, inline marks dropped.
fn markdown(lines: &[&str]) -> Vec<String> {
    let mut out = Vec::with_capacity(lines.len());
    for line in lines {
        let mut line = *line;
        // A code fence, a rule, the rule of a table, the definition of a reference.
        if line.starts_with("```")
            || line.starts_with("~~~")
            || RULE.is_match(line)
            || TABLE_RULE.is_match(line)
            || DEFINITION.is_match(line)
        {
            continue;
        }
        while let Some(rest) = line.strip_prefix('>') {
            line = rest.trim_start();
        }
        let line = HEADING.replace(line, "");
        let line = BULLET.replace(&line, "- ");
        out.push(inline(&line));
    }
    out
}

/// One line without its inline markdown. The text of a code span is kept as written.
fn inline(line: &str) -> String {
    let mut out = String::with_capacity(line.len());
    for (at, part) in line.split('`').enumerate() {
        if at % 2 == 1 {
            out.push_str(part);
            continue;
        }
        let part = links(part);
        let part = REFERENCE.replace_all(&part, "$1");
        let part = emphasis(&part, 2);
        let part = emphasis(&part, 1);
        let part = UNDERLINED.replace_all(&part, "$1$2$3");
        let part = ESCAPE.replace_all(&part, "$1");
        out.push_str(&part);
    }
    out
}

/// The links and images of a line. A link leaves its text, an image leaves nothing. A link
/// in a link's text is read on the next of a few walks.
fn links(line: &str) -> String {
    let mut text = line.to_owned();
    for _ in 0..4 {
        let next = links_once(&text);
        if next == text {
            break;
        }
        text = next;
    }
    text
}

/// One walk over a line: `[text](address)` with brackets and parentheses that pair, to any
/// depth. The pairs are found in one pass each.
fn links_once(line: &str) -> String {
    let bytes = line.as_bytes();
    let pairs = |open: u8, close: u8| {
        let mut partner = vec![usize::MAX; bytes.len()];
        let mut stack = Vec::new();
        for (at, byte) in bytes.iter().enumerate() {
            if *byte == open {
                stack.push(at);
            } else if *byte == close
                && let Some(start) = stack.pop()
            {
                partner[start] = at;
            }
        }
        partner
    };
    let (brackets, parentheses) = (pairs(b'[', b']'), pairs(b'(', b')'));
    let mut out = String::with_capacity(line.len());
    let mut at = 0;
    while at < bytes.len() {
        let close = if bytes[at] == b'[' {
            brackets[at]
        } else {
            usize::MAX
        };
        let end = match bytes.get(close.wrapping_add(1)) {
            Some(b'(') if close != usize::MAX => parentheses[close + 1],
            _ => usize::MAX,
        };
        if end == usize::MAX {
            // Not a link here: this character as it is. The walk steps over whole characters.
            let width = line[at..].chars().next().map_or(1, char::len_utf8);
            out.push_str(&line[at..at + width]);
            at += width;
            continue;
        }
        if out.ends_with('!') {
            // An image: nothing of it is text.
            out.pop();
        } else {
            out.push_str(line[at + 1..close].trim_start_matches('!'));
        }
        at = end + 1;
    }
    out
}

/// The text without the `*` marks of emphasis: runs of `width` asterisks around words.
///
/// A run opens after the start, a space or a sign, before a letter, a digit or an opening
/// sign. A run closes after anything but a space, before the end, a space or a sign. So
/// `*.mkv` and `2*3*4` keep their asterisks. Every run is looked at once.
fn emphasis(text: &str, width: usize) -> String {
    let chars: Vec<char> = text.chars().collect();
    // The runs of asterisks of this width: where each starts.
    let mut runs = Vec::new();
    let mut at = 0;
    while at < chars.len() {
        if chars[at] != '*' {
            at += 1;
            continue;
        }
        let start = at;
        while at < chars.len() && chars[at] == '*' {
            at += 1;
        }
        if at - start == width {
            runs.push(start);
        }
    }
    if runs.len() < 2 {
        return text.to_owned();
    }
    let opens = |start: usize| {
        let before = start.checked_sub(1).map(|i| chars[i]);
        let after = chars.get(start + width).copied();
        before.is_none_or(|c| !c.is_alphanumeric())
            && after.is_some_and(|c| !c.is_whitespace() && !".,;:!?)]}".contains(c))
    };
    let closes = |start: usize| {
        let before = start.checked_sub(1).map(|i| chars[i]);
        let after = chars.get(start + width).copied();
        before.is_some_and(|c| !c.is_whitespace()) && after.is_none_or(|c| !c.is_alphanumeric())
    };
    let mut dropped = vec![false; chars.len()];
    let mut n = 0;
    while n + 1 < runs.len() {
        if !opens(runs[n]) {
            n += 1;
            continue;
        }
        // The nearest later run that closes. Runs passed over are not looked at again.
        let Some(found) = (n + 1..runs.len()).find(|m| closes(runs[*m])) else {
            break;
        };
        for start in [runs[n], runs[found]] {
            dropped[start..start + width].fill(true);
        }
        n = found + 1;
    }
    chars
        .iter()
        .zip(&dropped)
        .filter(|(_, dropped)| !**dropped)
        .map(|(c, _)| *c)
        .collect()
}

/// The lines as one text. What the markdown uncovered is stripped once more: a tag put
/// together by a link's text, a bracket freed by its backslash. The entities are decoded
/// then, once. Each line is trimmed, a run of spaces is one, a run of empty lines is one, no
/// empty line stands first or last.
fn finish(lines: Vec<String>) -> String {
    let text = entities(&strip(lines.join("\n")));
    let mut out: Vec<String> = Vec::new();
    for line in text.lines() {
        let line = SPACES.replace_all(line.trim(), " ").into_owned();
        if line.is_empty() && out.last().is_none_or(|last| last.is_empty()) {
            continue;
        }
        out.push(line);
    }
    while out.last().is_some_and(|last| last.is_empty()) {
        out.pop();
    }
    out.join("\n")
}

/// One character nobody sees, written out: a backslash, `u` and four hexadecimal digits. A
/// character above U+FFFF is written as its two halves in UTF-16, each that way.
fn write_out(out: &mut String, c: char) {
    let mut units = [0u16; 2];
    for unit in c.encode_utf16(&mut units) {
        out.push('\\');
        out.push('u');
        out.push_str(&format!("{unit:04x}"));
    }
}

/// A text with every character nobody sees written out ([`is_unseen`]): a control character,
/// a mark of direction, a character of no width, a tag character. The path of a file is
/// shown this way.
pub fn visible(text: &str) -> String {
    if !text.chars().any(is_unseen) {
        return text.to_owned();
    }
    let mut out = String::with_capacity(text.len() + 8);
    for c in text.chars() {
        if is_unseen(c) {
            write_out(&mut out, c);
        } else {
            out.push(c);
        }
    }
    out
}

/// A pattern as a person can read it: every character nobody sees is written out as the
/// escape a .NET pattern reads as that same character (a backslash, `u` and four hexadecimal
/// digits). The text shown matches what the pattern matches.
///
/// A backspace is never shown as a backslash and `b`: outside a set of characters that
/// reads as the edge of a word: another pattern. A backslash that stands before
/// such a character only makes it a literal one. The escape says that already: the backslash
/// is left out.
pub fn escaped(text: &str) -> String {
    if !text.chars().any(is_unseen) {
        return text.to_owned();
    }
    let mut out = String::with_capacity(text.len() + 8);
    // The backslashes that stand directly before the character at hand.
    let mut slashes = 0usize;
    for c in text.chars() {
        if is_unseen(c) {
            if slashes % 2 == 1 {
                out.pop();
            }
            write_out(&mut out, c);
            slashes = 0;
            continue;
        }
        slashes = if c == '\\' { slashes + 1 } else { 0 };
        out.push(c);
    }
    out
}

/// The first sentence of a plain text: the line under a name in a table.
///
/// It reads the first paragraph. A sentence ends at `.`, `!` or `?` before the end of the
/// paragraph, or before a space and a capital letter, a digit or an opening mark. A list
/// item's dash is left out.
pub fn first_sentence(text: &str) -> &str {
    let paragraph = text.split("\n\n").next().unwrap_or("");
    let line = paragraph.lines().next().unwrap_or("").trim();
    let line = line.strip_prefix("- ").unwrap_or(line);
    let bytes = line.as_bytes();
    for (at, byte) in bytes.iter().enumerate() {
        if !matches!(byte, b'.' | b'!' | b'?') {
            continue;
        }
        let rest = &line[at + 1..];
        let next = rest.trim_start();
        let spaced = next.len() < rest.len();
        let opens = next
            .chars()
            .next()
            .is_some_and(|c| c.is_uppercase() || c.is_ascii_digit() || "\"'([".contains(c));
        if next.is_empty() || (spaced && opens) {
            return &line[..=at];
        }
    }
    line
}

/// The words the reducer leaves for the head of an admonition that has no title: the kinds
/// of admonition the guide's site knows, each with a capital ([`heads`]).
const ADMONITIONS: [&str; 27] = [
    "Note",
    "Abstract",
    "Summary",
    "Tldr",
    "Info",
    "Todo",
    "Tip",
    "Hint",
    "Important",
    "Success",
    "Check",
    "Done",
    "Question",
    "Help",
    "Faq",
    "Warning",
    "Caution",
    "Attention",
    "Failure",
    "Fail",
    "Missing",
    "Danger",
    "Error",
    "Bug",
    "Example",
    "Quote",
    "Cite",
];

/// The line under a name in a table: the first sentence of a plain text, [`LINE_MAX`]
/// characters at most.
///
/// A first line that ends with a colon leads into a list. The first item of that list goes
/// with it: `Groups that: Have built a strong reputation.` A text that opens with the head of
/// an admonition without a title (`Warning` on a line of its own) has its first sentence in
/// the body under that head.
pub fn summary(text: &str) -> String {
    let text = match text.split_once('\n') {
        Some((head, body))
            if !body.trim().is_empty()
                && ADMONITIONS
                    .iter()
                    .any(|word| word.eq_ignore_ascii_case(head.trim())) =>
        {
            body.trim_start()
        }
        _ => text,
    };
    let first = first_sentence(text);
    if !first.ends_with(':') {
        return cut(first.to_owned(), LINE_MAX);
    }
    let item = text
        .lines()
        .skip(1)
        .map(str::trim)
        .find(|line| !line.is_empty())
        .and_then(|line| line.strip_prefix("- "));
    cut(
        match item {
            Some(item) => format!("{first} {}", first_sentence(item)),
            None => first.to_owned(),
        },
        LINE_MAX,
    )
}

/// The hosts a page may open an address of the guide on.
pub const LINK_HOSTS: [&str; 3] = ["github.com", "trash-guides.info", "regex101.com"];

/// Whether a page may open an address of the guide as a link: `https` on one of
/// [`LINK_HOSTS`]. It has no user and no port. It is visible ASCII without a quote, an angle
/// bracket or a backslash, 2,048 characters at most. Any other address is shown as text.
pub fn is_link(url: &str) -> bool {
    let Some(rest) = url.strip_prefix("https://") else {
        return false;
    };
    if url.len() > 2048
        || !url.bytes().all(|b| b.is_ascii_graphic())
        || url.contains(['"', '\'', '<', '>', '\\', '`'])
    {
        return false;
    }
    let host = rest.split(['/', '?', '#']).next().unwrap_or("");
    LINK_HOSTS.contains(&host)
}

/// The name and the copyright line of a license text: its first line and its first line
/// that starts with the word Copyright.
pub fn license_lines(text: &str) -> (Option<String>, Option<String>) {
    let short = |line: &str| {
        line.chars()
            .filter(|c| !is_control(*c))
            .take(200)
            .collect::<String>()
    };
    let mut lines = text.lines().map(str::trim).filter(|line| !line.is_empty());
    let name = lines.clone().next().map(short);
    let copyright = lines
        .find(|line| {
            line.get(..9)
                .is_some_and(|start| start.eq_ignore_ascii_case("copyright"))
        })
        .map(short);
    (name, copyright)
}
