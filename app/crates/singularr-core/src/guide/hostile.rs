//! What the readers do with a repository that is broken or hostile.
//!
//! An independent review of these readers (26 Nov 2026) brought the cases: files built to be
//! slow, a `metadata.json` that empties a catalog, markup put together to pass a reducer,
//! control characters in names, file names outside the alphabet. Each test states what comes
//! out. A time bound is loose: it tells one pass from one pass per element.

use super::catalog::{Catalog, Entry};
use super::item::{self, Item, NAME_MAX, TEXT_MAX};
use super::layout::{self, LayoutError, Limits, Listed, Role, Unread, Wanted};
use super::{
    App, Kind, Problem, UnreadKeys, blob, is_catalog_key, is_control, is_joiner, is_key, is_unseen,
    json, path_key, tables, text, text_of, view,
};
use std::time::{Duration, Instant};

const PATH: &str = "docs/json/radarr/cf/file-name.json";
const ONE_SPECIFICATION: &str = r#"[ { "name": "x", "implementation": "SourceSpecification",
    "negate": false, "required": false, "fields": { "value": 7 } } ]"#;

/// A custom format file with one more top-level member and its `name` as given, both written
/// as JSON.
fn format_file(name: &str, extra: &str) -> String {
    format!(
        r#"{{ "trash_id": "abc", "name": {name}, {extra} "trash_scores": {{ "default": 1 }},
            "specifications": {ONE_SPECIFICATION} }}"#
    )
}

fn read(kind: Kind, body: &str) -> item::Read {
    item::read(Some(App::Radarr), kind, PATH, body.as_bytes())
}

fn reason(read: &item::Read) -> &str {
    match &read.item {
        Err(problem) => problem.as_str(),
        Ok(_) => panic!("the file reads: {}", read.name),
    }
}

fn listed(path: &str, bytes: u64) -> Listed {
    Listed {
        path: path.into(),
        blob: blob::id(path.as_bytes()),
        bytes,
    }
}

// ---- one pass over data from outside ----------------------------------------------------

/// One custom format of 524,060 bytes, inside the limit of one file, whose `trash_scores`
/// holds 52,389 sets. Asking the object for each set by name took 3.85 s in an optimized
/// build.
#[test]
fn fifty_thousand_score_sets_read_in_one_pass() {
    let mut sets = String::new();
    for i in 0..52_389 {
        if i > 0 {
            sets.push(',');
        }
        sets.push_str(&format!("\"{i:05}\":0"));
    }
    let body = format!(
        r#"{{ "trash_id": "abc", "name": "A", "trash_scores": {{ {sets} }},
            "specifications": {ONE_SPECIFICATION} }}"#
    );
    assert!(body.len() as u64 <= Limits::DEFAULT.file_bytes);
    let start = Instant::now();
    let read = read(Kind::CustomFormat, &body);
    let took = start.elapsed();
    let Ok(Item::CustomFormat(format)) = read.item else {
        panic!("reads");
    };
    assert_eq!(format.scores.len(), 52_389);
    assert_eq!(format.scores.get("52388"), Some(&0));
    assert!(took < Duration::from_secs(10), "{took:?}");
}

/// The score sets are walked once, whatever the build: a reader that asked the object for
/// each set by name would ask once for each. The asks of one read are counted. They do not
/// grow with the number of sets.
#[test]
fn the_score_sets_are_not_asked_for_by_name() {
    let asks_for = |sets: usize| {
        let mut written = String::new();
        for i in 0..sets {
            if i > 0 {
                written.push(',');
            }
            written.push_str(&format!("\"{i:05}\":0"));
        }
        let body = format!(
            r#"{{ "trash_id": "abc", "name": "A", "trash_scores": {{ {written} }},
                "specifications": {ONE_SPECIFICATION} }}"#
        );
        json::ASKS.with(|asks| asks.set(0));
        let read = read(Kind::CustomFormat, &body);
        let Ok(Item::CustomFormat(format)) = read.item else {
            panic!("reads");
        };
        assert_eq!(format.scores.len(), sets);
        json::ASKS.with(|asks| asks.get())
    };
    let (few, many) = (asks_for(1), asks_for(2_000));
    assert_eq!(few, many, "an ask for each score set");
    assert!(few < 40, "{few}");
}

/// The two addresses a file carries keep the rule of what is shown as written: 4,096
/// characters at most, no control character. Whether a page may open one is another rule
/// ([`text::is_link`]).
#[test]
fn the_addresses_a_file_carries_keep_the_rule_of_texts() {
    let with_regex = |value: &str| {
        read(
            Kind::CustomFormat,
            &format_file("\"A\"", &format!("\"trash_regex\": \"{value}\",")),
        )
    };
    let Ok(Item::CustomFormat(format)) = with_regex("https://regex101.com/r/pFDRYM/1").item else {
        panic!("reads");
    };
    assert_eq!(
        format.regex_url.as_deref(),
        Some("https://regex101.com/r/pFDRYM/1")
    );
    assert_eq!(
        reason(&with_regex(&format!("https://x{}u0000y", '\\'))),
        "Control character: trash_regex"
    );
    assert_eq!(
        reason(&with_regex(&format!("https://x{}u202ey", '\\'))),
        "Control character: trash_regex"
    );
    assert_eq!(
        reason(&with_regex(&"u".repeat(TEXT_MAX + 1))),
        "Too long: trash_regex, more than 4096 characters"
    );
    // An address of any scheme reads: it is text. No page opens it.
    let Ok(Item::CustomFormat(format)) = with_regex("javascript:alert(1)").item else {
        panic!("reads");
    };
    let url = format.regex_url.expect("kept as text");
    assert!(!text::is_link(&url));

    let profile = |url: &str| {
        format!(
            r#"{{ "trash_id": "abc", "name": "P", "trash_url": "{url}", "group": 1,
                "upgradeAllowed": true, "cutoff": "Q", "minFormatScore": 0, "cutoffFormatScore": 1,
                "minUpgradeFormatScore": 1, "items": [ {{ "name": "Q", "allowed": true }} ],
                "formatItems": {{ "F": "def" }} }}"#
        )
    };
    assert!(
        read(
            Kind::QualityProfile,
            &profile("https://trash-guides.info/x")
        )
        .item
        .is_ok()
    );
    assert_eq!(
        reason(&read(
            Kind::QualityProfile,
            &profile(&format!("a{}nb", '\\'))
        )),
        "Control character: trash_url"
    );
    assert_eq!(
        reason(&read(
            Kind::QualityProfile,
            &profile(&"u".repeat(TEXT_MAX + 1))
        )),
        "Too long: trash_url, more than 4096 characters"
    );
}

/// `metadata.json` may name an app or a kind this build does not know: a new section of the
/// guide stops no pass. What it names is left unread and the key is noted, under the bound
/// of every unread key.
#[test]
fn metadata_notes_a_key_it_does_not_know_and_reads_the_rest() {
    let metadata = layout::metadata(
        br#"{ "$schema": "x", "version": 2,
            "json_paths": {
                "radarr": { "custom_formats": ["docs/json/radarr/cf"], "media_naming": ["docs/json/radarr/x"] },
                "sonarr": { "custom_formats": ["docs/json/sonarr/cf"] },
                "lidarr": { "custom_formats": ["docs/json/lidarr/cf"] },
                "a b": 1 } }"#,
        &Limits::DEFAULT,
    )
    .expect("reads");
    assert_eq!(
        metadata
            .paths
            .iter()
            .map(|named| (named.app, named.kind, named.path.as_str()))
            .collect::<Vec<_>>(),
        [
            (App::Radarr, Kind::CustomFormat, "docs/json/radarr/cf"),
            (App::Sonarr, Kind::CustomFormat, "docs/json/sonarr/cf"),
        ]
    );
    assert_eq!(
        metadata.unknown,
        UnreadKeys {
            names: vec![
                "json_paths.radarr.media_naming".into(),
                "json_paths.lidarr".into(),
                "version".into()
            ],
            more: 1
        }
    );
    assert!(metadata.names(App::Radarr, Kind::CustomFormat));
    assert!(!metadata.names(App::Radarr, Kind::Naming));
    // A file that knows every key notes none.
    let plain = layout::metadata(
        br#"{"json_paths":{"radarr":{"custom_formats":["docs/json/radarr/cf"]}}}"#,
        &Limits::DEFAULT,
    )
    .expect("reads");
    assert!(plain.unknown.is_empty());
    // Keys nobody knows alone name no path: such a file is refused as before.
    assert_eq!(
        layout::metadata(
            br#"{"json_paths":{"lidarr":{"custom_formats":["docs/json/lidarr/cf"]}}}"#,
            &Limits::DEFAULT
        ),
        Err(LayoutError::NoPaths)
    );
}

/// The other direction is the refusal: a kind the catalog holds items of that a newer
/// `metadata.json` no longer names. An app left out, set to null or emptied is the same.
#[test]
fn a_catalog_names_the_kinds_a_newer_metadata_drops() {
    let entry = |app: App, kind: Kind, name: &str| {
        let folder = match kind {
            Kind::CustomFormat => "cf",
            _ => "naming",
        };
        Entry::no_text(
            &Wanted {
                app: Some(app),
                role: Role::Item(kind),
                path: format!("docs/json/{}/{folder}/{name}.json", app.key()),
                blob: blob::id(name.as_bytes()),
                bytes: 1,
            },
            Problem::new("Not UTF-8 text"),
        )
        .expect("an item")
    };
    let held = Catalog::build(vec![
        entry(App::Radarr, Kind::CustomFormat, "a"),
        entry(App::Radarr, Kind::Naming, "n"),
        entry(App::Sonarr, Kind::CustomFormat, "b"),
    ]);
    let dropped = |body: &str| {
        held.dropped_by(&layout::metadata(body.as_bytes(), &Limits::DEFAULT).expect("reads"))
    };
    let whole = r#"{"json_paths":{
        "radarr":{"custom_formats":["docs/json/radarr/cf"],"naming":["docs/json/radarr/naming"]},
        "sonarr":{"custom_formats":["docs/json/sonarr/cf"],"qualities":["docs/json/sonarr/q"]}}}"#;
    assert_eq!(dropped(whole), []);
    // An app set to null, left out or emptied.
    for body in [
        whole.replace(
            r#""sonarr":{"custom_formats":["docs/json/sonarr/cf"],"qualities":["docs/json/sonarr/q"]}"#,
            r#""sonarr":null"#,
        ),
        r#"{"json_paths":{"radarr":{"custom_formats":["docs/json/radarr/cf"],"naming":["docs/json/radarr/naming"]}}}"#.to_owned(),
        whole.replace(r#""custom_formats":["docs/json/sonarr/cf"],"#, r#""custom_formats":[],"#),
    ] {
        assert_eq!(dropped(&body), [(App::Sonarr, Kind::CustomFormat)], "{body}");
    }
    // A kind of an app left out or set to null.
    assert_eq!(
        dropped(&whole.replace(r#","naming":["docs/json/radarr/naming"]"#, "")),
        [(App::Radarr, Kind::Naming)]
    );
    assert_eq!(
        dropped(&whole.replace(r#"["docs/json/radarr/naming"]"#, "null")),
        [(App::Radarr, Kind::Naming)]
    );
    // A kind the catalog has no item of may come and go. An empty catalog misses nothing.
    assert_eq!(
        dropped(&whole.replace(r#","qualities":["docs/json/sonarr/q"]"#, "")),
        []
    );
    assert_eq!(
        Catalog::default().dropped_by(
            &layout::metadata(
                br#"{"json_paths":{"radarr":{"custom_formats":["docs/json/radarr/cf"]}}}"#,
                &Limits::DEFAULT
            )
            .expect("reads")
        ),
        []
    );
}

/// A `metadata.json` of 99,860 paths, 2 MiB. Dropping a repeated path by a search of the
/// list took 11.2 s in an optimized build. The limit of the file is lifted here: the walk
/// itself is measured.
#[test]
fn a_hundred_thousand_paths_of_metadata_read_in_one_pass() {
    let mut paths = String::new();
    for i in 0..99_860 {
        if i > 0 {
            paths.push(',');
        }
        paths.push_str(&format!("\"docs/json/a/{i:06}\""));
    }
    let body = format!(r#"{{"json_paths":{{"radarr":{{"custom_formats":[{paths}]}}}}}}"#);
    let wide = Limits {
        metadata_bytes: 4 * 1024 * 1024,
        ..Limits::DEFAULT
    };
    let start = Instant::now();
    let metadata = layout::metadata(body.as_bytes(), &wide).expect("reads");
    let took = start.elapsed();
    assert_eq!(metadata.paths.len(), 99_860);
    assert!(took < Duration::from_secs(10), "{took:?}");
    // Under the limit a pass uses, the same file is refused by its size: nothing of it is
    // parsed.
    let start = Instant::now();
    assert_eq!(
        layout::metadata(body.as_bytes(), &Limits::DEFAULT),
        Err(LayoutError::TooLarge {
            path: "metadata.json".into(),
            bytes: body.len() as u64,
            limit: 64 * 1024
        })
    );
    assert!(start.elapsed() < Duration::from_secs(1));
}

// ---- metadata.json under limits ---------------------------------------------------------

/// `metadata.json` is fetched before the limits of the other files can be checked. Its entry
/// in the listing is checked first: nothing is fetched for an entry that fails here.
#[test]
fn the_entry_of_metadata_is_checked_before_the_file_is_fetched() {
    let limits = Limits::DEFAULT;
    let entry = layout::metadata_file(&[listed("metadata.json", 922)], &limits).expect("fits");
    assert_eq!(
        (entry.role, entry.path.as_str(), entry.bytes),
        (Role::Metadata, "metadata.json", 922)
    );
    assert_eq!(
        layout::metadata_file(&[listed("metadata.json", 64 * 1024)], &limits).map(|f| f.bytes),
        Ok(64 * 1024)
    );
    assert_eq!(
        layout::metadata_file(&[listed("metadata.json", 50_000_000)], &limits),
        Err(LayoutError::TooLarge {
            path: "metadata.json".into(),
            bytes: 50_000_000,
            limit: 64 * 1024
        })
    );
    let bad_id = Listed {
        path: "metadata.json".into(),
        blob: "../../x".into(),
        bytes: 10,
    };
    assert_eq!(
        layout::metadata_file(&[bad_id], &limits),
        Err(LayoutError::BadId("metadata.json".into()))
    );
    assert_eq!(
        layout::metadata_file(
            &[listed("metadata.json", 10), listed("metadata.json", 10)],
            &limits
        ),
        Err(LayoutError::Twice("metadata.json".into()))
    );
    assert_eq!(
        layout::metadata_file(&[listed("docs/metadata.json", 10)], &limits),
        Err(LayoutError::NoMetadata)
    );
    // The same checks stand at the head of `wanted`.
    let metadata = layout::metadata(
        br#"{"json_paths":{"radarr":{"custom_formats":["docs/json/radarr/cf"]}}}"#,
        &limits,
    )
    .expect("reads");
    assert!(matches!(
        layout::wanted(&metadata, &[listed("metadata.json", 50_000_000)], &limits),
        Err(LayoutError::TooLarge { .. })
    ));
    // A body that is no text is refused by that name.
    assert_eq!(
        layout::metadata(&[0xff, 0xfe, 0x00], &limits)
            .unwrap_err()
            .to_string(),
        "metadata.json does not read: Not UTF-8 text"
    );
}

// ---- description text -------------------------------------------------------------------

/// The reducer is no sanitizer. These are the inputs of the review beside what comes out of
/// each. Most lose their markup. Some stay text that holds angle brackets or brackets: an
/// unclosed tag, an unclosed link. A page escapes every text of a guide, these too.
#[test]
fn hostile_markup_comes_out_as_this() {
    let cases = [
        // 1. A tag put together from two.
        ("<scr<b>ipt>alert(1)</scr</b>ipt>", "alert(1)"),
        ("<<b>img src=x onerror=alert(1)>", ""),
        // 2. A tag over two lines.
        ("<img src=x\nonerror=alert(1)>", ""),
        ("<a href=\"javascript:alert(1)\"\n>x</a>", "x"),
        // 3. A closing sign inside an attribute.
        ("<img alt=\">\" src=x onerror=alert(1)>", ""),
        // 4. A tag in a code span. A tag after one backtick.
        ("`<img src=x onerror=alert(1)>`", ""),
        ("` <script>alert(1)</script>", "alert(1)"),
        // 5. A tag written in entities, by name and by number, once and twice over. The
        // entities are decoded once, last: what they wrote is text and nothing reads it again.
        (
            "&lt;script&gt;alert(1)&lt;/script&gt;",
            "<script>alert(1)</script>",
        ),
        ("&#60;script&#62; &#x3c;b&#x3e;", "<script> <b>"),
        ("&amp;lt;script&amp;gt;", "&lt;script&gt;"),
        ("&amp;#38;lt;b&amp;#38;gt;", "&#38;lt;b&#38;gt;"),
        // 6. A comment put together from two.
        ("<!-<!---->- secret -->", ""),
        // 7. Macros of the guide's site and statements of its templates.
        ("{{ {{ x }} config.secret }}", ""),
        ("{{ {'a':1} }}", ""),
        ("{% include 'x' %}", ""),
        ("{{ config\n}}", ""),
        // 8. Include directives, one put together from two, one inside a line.
        ("{<b>! include-markdown \"x\" !}", ""),
        ("text --8<-- \"includes/x.md\"", "text"),
        // 9. Links: the address goes, whatever it is and however deep its parentheses.
        ("[a](javascript:alert((1)))", "a"),
        ("[[a](javascript:1)](javascript:2)", "a"),
        ("[![a](x)](javascript:alert(1))", "a"),
        ("[x]: javascript:alert(1)", ""),
        ("<javascript:alert(1)>", ""),
        // 10. A document type and a processing instruction.
        ("<!DOCTYPE html>", ""),
        ("<?php echo 1 ?>", ""),
        ("<![CDATA[<script>alert(1)</script>]]>", ""),
        // An escaped bracket is no tag in markdown. The tag goes all the same.
        ("\\<script\\>alert(1)\\</script\\>", "\\alert(1)\\"),
        // What stays is text. A tag never closed:
        (
            "<img src=x onerror=alert(1) ",
            "<img src=x onerror=alert(1)",
        ),
        (
            "<script src=//evil.example/x.js\ntext",
            "<script src=//evil.example/x.js\ntext",
        ),
        // A link never closed, a link over two lines, an address after a space:
        ("[a](javascript:alert(1)", "[a](javascript:alert(1)"),
        ("[a](javascript:\nalert(1))", "[a](javascript:\nalert(1))"),
        ("[a] (javascript:alert(1))", "[a] (javascript:alert(1))"),
        // A sign that is no markup:
        ("a < b and c > d", "a < b and c > d"),
        ("size <10 GB and >5 GB", "size <10 GB and >5 GB"),
    ];
    for (source, plain) in cases {
        assert_eq!(text::plain(source).as_str(), plain, "{source:?}");
    }
    // 11. A title takes the same path: one that was a tag alone is no title, one written in
    // entities is that text.
    let description = text::description("**<img src=x onerror=alert(1)>**\n\nbody");
    assert_eq!(description.title, None);
    assert_eq!(description.text, "body");
    let description = text::description("**&lt;img src=x onerror=alert(1)&gt;**\n\nbody");
    assert_eq!(
        description.title.as_deref(),
        Some("<img src=x onerror=alert(1)>")
    );
    let description = text::description("**<b>Bold</b> title**\n\nbody");
    assert_eq!(description.title.as_deref(), Some("Bold title"));
    // Tags nested deeper than any round count go in one walk.
    let deep = format!("{}{} end", "<a".repeat(5_000), ">".repeat(5_000));
    assert_eq!(text::plain(&deep).as_str(), "end");
}

/// An entity is decoded once, whatever stands inside it. Fifteen ampersands deep, the depth
/// that made a tag while the entities were read round after round, one level comes off and
/// the rest stays as written. So does any other depth.
#[test]
fn entities_nested_to_any_depth_lose_one_level() {
    for depth in [1usize, 2, 14, 15, 16, 50] {
        let source = format!(
            "&{0}lt;script&{0}gt;alert(1)&{0}lt;/script&{0}gt;",
            "amp;".repeat(depth)
        );
        let expected = format!(
            "&{0}lt;script&{0}gt;alert(1)&{0}lt;/script&{0}gt;",
            "amp;".repeat(depth - 1)
        );
        assert_eq!(text::plain(&source).as_str(), expected, "{depth}");
        let numbered = format!("&{}lt;b&gt;", "#38;".repeat(depth));
        let expected = format!("&{}lt;b>", "#38;".repeat(depth - 1));
        assert_eq!(text::plain(&numbered).as_str(), expected, "{depth}");
    }
    // An include of the guide's site written that way stays text too.
    assert_eq!(
        text::plain("&#123;! include-markdown \"x\" !&#125;").as_str(),
        "{! include-markdown \"x\" !}"
    );
    // A number that would write a control character writes nothing. A space that does not
    // break is a space.
    for (source, plain) in [
        ("a&#8;b", "ab"),
        ("a&#0;b&#x0;c", "abc"),
        ("a&#10;b&#x202e;c&#x85;d", "abcd"),
        ("a&nbsp;&nbsp;b", "a b"),
        ("&#x1F600; &#128512;", "\u{1f600} \u{1f600}"),
        ("&#1114112; &bogus; &#;", "&bogus; &#;"),
    ] {
        assert_eq!(text::plain(source).as_str(), plain, "{source}");
    }
}

/// A mark is followed through sixteen rounds: eight before the markdown is read and eight
/// after it. One nested deeper stays in the text. Here an attribute list of the guide's site
/// hides the name of a tag: each round frees one list, the round after the last one takes
/// the tag.
#[test]
fn a_mark_nested_deeper_than_the_rounds_stays_as_text() {
    assert_eq!(text::ROUNDS, 8);
    let nested = |depth: usize| format!("<{}{}b>bold", "{: ".repeat(depth), " }".repeat(depth));
    assert_eq!(text::plain(&nested(1)).as_str(), "bold");
    assert_eq!(text::plain(&nested(7)).as_str(), "bold");
    // The first eight rounds end with the tag bare. The rounds after the markdown take it.
    assert_eq!(text::plain(&nested(8)).as_str(), "bold");
    assert_eq!(text::plain(&nested(15)).as_str(), "bold");
    // One level more: the sixteenth round frees the tag and no round is left to take it.
    assert_eq!(text::plain(&nested(16)).as_str(), "<b>bold");
    assert_eq!(text::plain(&nested(17)).as_str(), "<{: }b>bold");
}

/// The markdown can put a tag together: a link's text between two angle brackets. The text is
/// stripped once more after the markdown is read.
#[test]
fn a_tag_the_markdown_put_together_goes_in_the_second_strip() {
    assert_eq!(
        text::plain("a <[img](x) src=x onerror=alert(1)> b").as_str(),
        "a b"
    );
    assert_eq!(text::plain("<[b](x)>bold<[/b](y)>").as_str(), "bold");
    // A bracket freed by its backslash is taken the same way.
    assert_eq!(text::plain("\\<b\\>bold").as_str(), "\\bold");
}

/// What stays a tag although it closes: one that holds a single quote mark and an empty line.
/// A tag ends in its paragraph. The quote mark keeps the first pattern from it. It comes
/// out as it went in, as text.
#[test]
fn a_tag_with_one_quote_mark_and_an_empty_line_stays_as_text() {
    for source in [
        "<img src=x\"\n\nonerror=alert(1)>",
        "<img src=x\"<br><br>onerror=alert(1)>",
        "<img src=x\"\n<!-- c -->\n\nonerror=alert(1)>",
    ] {
        assert_eq!(
            text::plain(source).as_str(),
            "<img src=x\"\n\nonerror=alert(1)>",
            "{source:?}"
        );
    }
    // Links nested deeper than the walks over a line leave the innermost as written.
    assert_eq!(
        text::plain("[[[[[a](javascript:1)](2)](3)](4)](5)").as_str(),
        "[a](javascript:1)"
    );
}

/// A control character of the source never reaches the text, wherever it stands: a tab is a
/// space, any other one is dropped.
#[test]
fn no_control_character_of_a_source_reaches_the_text() {
    assert_eq!(
        text::plain("a\u{1}b\u{202e}c\u{7f}d\u{85}e\u{0}f").as_str(),
        "abcdef"
    );
    assert_eq!(text::plain("a\tb").as_str(), "a b");
    assert_eq!(text::plain("a\r\nb\rc").as_str(), "a\nb\nc");
    let description = text::description("**T\u{202e}itle**\n\nbo\u{8}dy");
    assert_eq!(
        (description.title.as_deref(), description.text.as_str()),
        (Some("Title"), "body")
    );
}

/// The include mark of the guide's site counts at the start of a line or after a space. Inside
/// a word it is text.
#[test]
fn the_include_mark_counts_at_the_start_of_a_word() {
    assert_eq!(
        text::plain("ranges 5-8<-10 and 1--8<--2").as_str(),
        "ranges 5-8<-10 and 1--8<--2"
    );
    assert_eq!(
        text::plain("text --8<-- \"includes/x.md\"").as_str(),
        "text"
    );
    assert_eq!(
        text::plain("--8<-- \"includes/x.md\"\nmore").as_str(),
        "more"
    );
    assert_eq!(text::plain("a -8<- b").as_str(), "a b");
}

/// A title has a bound. So has the line under a name.
#[test]
fn a_title_and_a_summary_have_a_bound() {
    let description = text::description(&format!("**{}**\n\nbody", "t".repeat(500_000)));
    assert_eq!(
        description.title.map(|title| title.chars().count()),
        Some(text::LINE_MAX)
    );
    assert_eq!(text::LINE_MAX, 200);
    let line = "w".repeat(10_000);
    assert_eq!(text::summary(&line).chars().count(), 200);
    assert_eq!(text::summary(&"\u{e9}".repeat(300)).chars().count(), 200);
    assert_eq!(text::summary("Short one. Next."), "Short one.");
    // A cut line ends after a whole word, in an ellipsis. A line that fits is left alone.
    let words = text::summary(&"abc ".repeat(100));
    assert!(words.chars().count() <= 200, "{words}");
    assert!(words.ends_with("abc\u{2026}"), "{words}");
    let fits = "x".repeat(200);
    assert_eq!(text::summary(&fits), fits);
    assert_eq!(text::summary(&"x".repeat(199)).chars().count(), 199);
}

/// A description that opens with an admonition without a title has its first sentence in the
/// body under that head.
#[test]
fn a_summary_steps_over_the_head_of_an_untitled_admonition() {
    let plain = text::plain("!!! warning\n\n    Do not use this. It breaks.");
    assert_eq!(plain.as_str(), "Warning\n\nDo not use this. It breaks.");
    assert_eq!(text::summary(&plain), "Do not use this.");
    assert_eq!(text::summary("Note\n\nThe body. More."), "The body.");
    assert_eq!(text::summary("INFO\nThe body."), "The body.");
    // A head that is the whole text stays. So does a first line that is a sentence.
    assert_eq!(text::summary("Warning"), "Warning");
    assert_eq!(text::summary("Warning\n\n"), "Warning");
    assert_eq!(
        text::summary("Warning: read this.\n\nBody."),
        "Warning: read this."
    );
    assert_eq!(text::summary("Notes\n\nBody."), "Notes");
}

/// The four carriers of a description give the same kind of text: reduced, of one type. A
/// tag the author wrote in entities is that text.
#[test]
fn every_description_a_file_carries_is_reduced_as_it_is_read() {
    let markup =
        r#"<img src=x onerror=alert(1)><br><a href=\"javascript:alert(1)\">x</a> &lt;b&gt;y"#;
    let format = format_file(r#""A""#, &format!(r#""trash_description": "{markup}","#));
    let Ok(Item::CustomFormat(format)) = read(Kind::CustomFormat, &format).item else {
        panic!("reads");
    };
    assert_eq!(format.description.as_deref(), Some("x <b>y"));

    let group = format!(
        r#"{{ "trash_id": "abc", "name": "G", "trash_description": "{markup}", "default": "true",
            "custom_formats": [ {{ "trash_id": "def", "name": "F", "required": true }} ],
            "quality_profiles": {{ "include": {{ "P": "ghi" }} }} }}"#
    );
    let Ok(Item::FormatGroup(group)) = read(Kind::FormatGroup, &group).item else {
        panic!("reads");
    };
    assert_eq!(group.description.as_deref(), Some("x <b>y"));

    let profile = format!(
        r#"{{ "trash_id": "abc", "name": "P", "trash_description": "{markup}", "group": 1,
            "upgradeAllowed": true, "cutoff": "Q", "minFormatScore": 0, "cutoffFormatScore": 1,
            "minUpgradeFormatScore": 1, "items": [ {{ "name": "Q", "allowed": true }} ],
            "formatItems": {{ "F": "def" }} }}"#
    );
    let Ok(Item::QualityProfile(profile)) = read(Kind::QualityProfile, &profile).item else {
        panic!("reads");
    };
    assert_eq!(profile.description.as_deref(), Some("x <b>y"));

    let conflicts = format!(
        r#"{{ "custom_formats": [ {{ "abc": {{ "name": "A", "desc": "{markup}" }},
            "def": {{ "name": "B", "desc": "<br>" }} }} ] }}"#
    );
    let Ok(Item::Conflicts(conflicts)) = read(Kind::Conflicts, &conflicts).item else {
        panic!("reads");
    };
    assert_eq!(conflicts.sets[0][0].note.as_deref(), Some("x <b>y"));
    // A description that reduces to nothing is none.
    assert_eq!(conflicts.sets[0][1].note, None);

    let file = item::read(
        None,
        Kind::Description,
        "includes/cf-descriptions/a.md",
        b"**T**\n\n<img src=x onerror=alert(1)><br><a href=\"javascript:alert(1)\">x</a> &lt;b&gt;y",
    );
    let Ok(Item::Description(description)) = file.item else {
        panic!("reads");
    };
    assert_eq!(description.text, "x <b>y");
}

/// What the guide's own files hold today, as the page shows it.
#[test]
fn the_shapes_of_the_real_descriptions_read_clean() {
    // An image leaves nothing: its words are no sentence of the text.
    assert_eq!(
        text::plain("Text.\n\n![!Imax Enhanced Example](/Radarr/images/imax-e/imax-e.1.png)\n\n![!Imax Enhanced Example](/Radarr/images/imax-e/imax-e.2.png)").as_str(),
        "Text."
    );
    // A sentence that ends in a macro of a score would end in nothing: its line goes.
    assert_eq!(
        text::plain("This blocks x265.\n\nIn your quality profile use the following score for this Custom Format: `{{ radarr['cf']['x265-hd']['trash_scores']['default'] }}`\n\nMore.").as_str(),
        "This blocks x265.\n\nMore."
    );
    // The same sentence with the macro of a name keeps its line.
    assert_eq!(
        text::plain("See: {{ radarr['cf']['x265-hd']['name'] }}").as_str(),
        "See: x265-hd"
    );
    // An asterisk that marks no emphasis stays.
    for kept in [
        "*.mkv,*.mp4 and 2*3*4",
        "a * b * c",
        "5*",
        "*",
        "**",
        "rated ***",
    ] {
        assert_eq!(text::plain(kept).as_str(), kept, "{kept}");
    }
    assert_eq!(
        text::plain("**a** **b** *c* *d* and *e f*.").as_str(),
        "a b c d and e f."
    );
    // The head of a note keeps its words. Its title in quotes stands for them.
    assert_eq!(
        text::plain("!!! IMPORTANT read this line").as_str(),
        "IMPORTANT read this line"
    );
    assert_eq!(
        text::plain("!!! warning\n\n    Body.").as_str(),
        "Warning\n\nBody."
    );
    assert_eq!(
        text::plain("!!! danger \"Only in Sonarr v4.\"\n\n    Body.").as_str(),
        "Only in Sonarr v4.\n\nBody."
    );
    assert_eq!(text::plain("!!! note \"\"\n\n    Body.").as_str(), "Body.");
}

// ---- control characters -----------------------------------------------------------------

#[test]
fn a_control_character_is_one_of_these() {
    for c in [
        '\u{0}', '\u{8}', '\n', '\r', '\t', '\u{1b}', '\u{7f}', '\u{80}', '\u{9f}', '\u{202a}',
        '\u{202e}', '\u{2066}', '\u{2069}', '\u{2028}', '\u{2029}',
    ] {
        assert!(is_control(c), "{:x}", c as u32);
    }
    for c in [
        ' ',
        'a',
        '\u{a0}',
        '\u{e9}',
        '\u{200b}',
        '\u{2067}',
        '\u{1f600}',
    ] {
        assert_eq!(is_control(c), c == '\u{2067}', "{:x}", c as u32);
    }
}

/// A name, a score set's name, a scheme's name, a slug, a specification's name, a quality's
/// name: each is stored or shown. One that holds a control character refuses its file. The
/// file keeps its place under its key and its file name.
#[test]
fn a_name_that_holds_a_control_character_refuses_its_file() {
    // A NUL, a line feed, a right-to-left override and a control of C1, as JSON writes them.
    for bad in ["A\\u0000B", "A\\nB", "A\\u202eB", "A\\u0085B", "A\\tB"] {
        let read = read(Kind::CustomFormat, &format_file(&format!("\"{bad}\""), ""));
        assert_eq!(reason(&read), "Control character: name", "{bad}");
        assert_eq!(
            (read.key.as_str(), read.name.as_str()),
            ("abc", "file-name")
        );

        let set = format_file("\"A\"", "").replace("\"default\"", &format!("\"{bad}\""));
        assert_eq!(
            reason(&read_as(Kind::CustomFormat, &set)),
            "Control character: a score set's name in trash_scores"
        );

        let named =
            format_file("\"A\"", "").replace("\"name\": \"x\"", &format!("\"name\": \"{bad}\""));
        assert_eq!(
            reason(&read_as(Kind::CustomFormat, &named)),
            "Control character: specifications[0].name"
        );

        let naming = format!(
            r#"{{ "folder": {{ "{bad}": "{{Movie Title}}" }}, "file": {{ "standard": "x" }} }}"#
        );
        assert_eq!(
            reason(&read_as(Kind::Naming, &naming)),
            "Control character: a scheme's name in folder"
        );
        let naming =
            format!(r#"{{ "folder": {{ "default": "{bad}" }}, "file": {{ "standard": "x" }} }}"#);
        assert_eq!(
            reason(&read_as(Kind::Naming, &naming)),
            "Control character: a template in folder"
        );

        let groups = format!(r#"[ {{ "name": "Standard", "profiles": {{ "{bad}": "abc" }} }} ]"#);
        assert_eq!(
            reason(&read_as(Kind::ProfileGroup, &groups)),
            "Control character: a name in [0].profiles"
        );

        let sizes = format!(
            r#"{{ "trash_id": "abc", "type": "movie", "qualities": [ {{ "quality": "{bad}", "min": 1, "preferred": 2, "max": 3 }} ] }}"#
        );
        assert_eq!(
            reason(&read_as(Kind::SizeTable, &sizes)),
            "Control character: qualities[0].quality"
        );
    }
    // A key is letters, digits and three signs alone: it never held one. The file then
    // stands under the token of its path.
    for bad in ["a\\u0000b", "a\\nb", ".", ".."] {
        let body = format_file("\"A\"", "").replace("\"abc\"", &format!("\"{bad}\""));
        let read = read_as(Kind::CustomFormat, &body);
        assert_eq!(reason(&read), "Not a key: trash_id", "{bad}");
        assert_eq!(read.key, path_key(PATH));
    }
}

/// A name shows something. Its outer spaces go. A name that is empty then, or made of
/// characters nobody sees, refuses its file. So does one that holds such a character. The
/// two joiners stay: Persian, the Indic scripts and emoji are written with them.
#[test]
fn a_name_shows_something() {
    let named = |name: &str| read(Kind::CustomFormat, &format_file(&format!("\"{name}\""), ""));
    // Outer spaces, a tab and a line break among them, are no part of a name.
    for (written, name) in [
        (" AMZN ", "AMZN"),
        ("\\tAMZN\\n", "AMZN"),
        ("\u{a0}A B\u{3000}", "A B"),
    ] {
        let read = named(written);
        assert!(read.item.is_ok(), "{written:?}");
        assert_eq!(read.name, name, "{written:?}");
        let Ok(Item::CustomFormat(format)) = read.item else {
            panic!("reads");
        };
        assert_eq!(format.name, name);
    }
    for empty in [
        "",
        " ",
        "   ",
        "\\t",
        "\\n \\t",
        "\u{200c}",
        "\u{200d} \u{200c}",
    ] {
        assert_eq!(reason(&named(empty)), "Empty value: name", "{empty:?}");
    }
    // A zero width space, a word joiner, a byte order mark, a soft hyphen, a filler, a tag
    // character and three marks of direction.
    for unseen in [
        '\u{200b}',
        '\u{2060}',
        '\u{feff}',
        '\u{ad}',
        '\u{3164}',
        '\u{e0041}',
        '\u{e007f}',
        '\u{200e}',
        '\u{200f}',
        '\u{61c}',
    ] {
        assert!(
            is_unseen(unseen) && !is_joiner(unseen),
            "{:x}",
            unseen as u32
        );
        for name in [
            format!("{unseen}"),
            format!("A{unseen}B"),
            format!("AB{unseen}"),
        ] {
            assert_eq!(
                reason(&named(&name)),
                "Unseen character: name",
                "{:x}",
                unseen as u32
            );
        }
    }
    // The joiners stay inside a name.
    for kept in [
        "\u{645}\u{6cc}\u{200c}\u{62e}\u{648}\u{627}\u{647}\u{645}",
        "\u{1f468}\u{200d}\u{1f469}",
    ] {
        assert!(is_unseen('\u{200c}') && is_joiner('\u{200c}') && is_joiner('\u{200d}'));
        let read = named(kept);
        assert_eq!(read.name, kept);
        assert!(read.item.is_ok());
    }
    // The other names keep the rule: a score set's, a scheme's, a quality's.
    let set = format_file("\"A\"", "").replace("\"default\"", "\" \u{200b}x \"");
    assert_eq!(
        reason(&read_as(Kind::CustomFormat, &set)),
        "Unseen character: a score set's name in trash_scores"
    );
    let set = format_file("\"A\"", "").replace("\"default\"", "\" anime \"");
    let Ok(Item::CustomFormat(format)) = read_as(Kind::CustomFormat, &set).item else {
        panic!("reads");
    };
    assert_eq!(format.scores.keys().collect::<Vec<_>>(), ["anime"]);
    let naming = r#"{ "folder": { "  ": "x" }, "file": { "standard": "x" } }"#;
    assert_eq!(
        reason(&read_as(Kind::Naming, naming)),
        "Empty value: a scheme's name in folder"
    );
}

fn read_as(kind: Kind, body: &str) -> item::Read {
    read(kind, body)
}

/// A reason is shown in a table, written to a log and stored in a text column. It is one
/// line, has no control character and holds 160 bytes at most, whatever it quotes.
#[test]
fn a_reason_is_one_bounded_line_whatever_it_quotes() {
    // A key nobody knows that holds a NUL.
    let read = read(
        Kind::CustomFormat,
        &format_file("\"A\"", r#""a\u0000b": 1,"#),
    );
    assert_eq!(reason(&read), "Unknown field: a b");
    // A kind of specification nobody knows that holds a line feed and a NUL.
    let body = format_file("\"A\"", "").replace("SourceSpecification", "A\\nB\\u0000C");
    assert_eq!(
        reason(&read_as(Kind::CustomFormat, &body)),
        "Unknown specification: A B C"
    );
    // A key of 300,000 characters, unknown and written twice.
    let long = "u".repeat(300_000);
    for body in [
        format_file("\"A\"", &format!("\"{long}\": 1,")),
        format!("{{\"{long}\":1,\"{long}\":2}}"),
    ] {
        let read = read_as(Kind::CustomFormat, &body);
        let Err(problem) = &read.item else {
            panic!("refused");
        };
        assert_eq!(problem.as_str().len(), Problem::MAX);
        // The reason holds no more memory than its bound.
        assert!(problem.held() <= Problem::MAX, "{}", problem.held());
    }
    // The server builds a reason by the same door.
    let problem = Problem::new(format!("line one\nline two\u{0}{}", "x".repeat(500)));
    assert_eq!(problem.as_str().len(), Problem::MAX);
    assert!(problem.as_str().starts_with("line one line two x"));
    assert!(!problem.as_str().chars().any(is_control));
    // A cut falls between two characters.
    let problem = Problem::new("\u{1f600}".repeat(100));
    assert_eq!(problem.as_str().chars().count(), 40);
    // A reason read back is bounded as a new one is.
    let read: Problem = serde_json::from_str(&format!("\"a\\nb{}\"", "y".repeat(500))).unwrap();
    assert_eq!(read.as_str().len(), Problem::MAX);
    assert!(read.as_str().starts_with("a by"));
}

/// A custom format whose one specification is a pattern of this kind, the pattern written as
/// JSON writes it.
fn pattern_file(implementation: &str, json_value: &str) -> String {
    format_file("\"A\"", "")
        .replace("SourceSpecification", implementation)
        .replace(
            r#"{ "value": 7 }"#,
            &format!(r#"{{ "value": "{json_value}" }}"#),
        )
}

/// A backslash, `u` and four hexadecimal digits: how a character nobody sees is written out.
fn written_out(digits: &str) -> String {
    format!("{}u{digits}", '\\')
}

/// A pattern is kept as the guide writes it. It may hold a backspace: two files of the pinned
/// copy write one where a word boundary was meant. Any other control character refuses the
/// file: a NUL written as a JSON escape is one. No saved model holds it.
#[test]
fn a_pattern_may_hold_a_backspace_and_no_other_control_character() {
    // A backspace, as JSON writes it: a backslash and `b`.
    let escapes = format!("{0}b(Vodes){0}b", '\\');
    for implementation in [
        "ReleaseTitleSpecification",
        "ReleaseGroupSpecification",
        "EditionSpecification",
    ] {
        let body = pattern_file(implementation, &escapes);
        let Ok(Item::CustomFormat(format)) = read_as(Kind::CustomFormat, &body).item else {
            panic!("reads");
        };
        let (item::Test::ReleaseTitle(pattern)
        | item::Test::ReleaseGroup(pattern)
        | item::Test::Edition(pattern)) = &format.specifications[0].test
        else {
            panic!("a pattern");
        };
        assert_eq!(pattern, "\u{8}(Vodes)\u{8}");
        // A NUL, a line feed, a tab, an escape, a right-to-left override, a control of C1.
        for other in ["u0000", "n", "t", "u001b", "u202e", "u0085", "u2028"] {
            let bad = pattern_file(implementation, &format!("a{}{other}b", '\\'));
            assert_eq!(
                reason(&read_as(Kind::CustomFormat, &bad)),
                "Control character: specifications[0].fields.value",
                "{implementation} {other}"
            );
        }
    }
    // Its length is held.
    let long = pattern_file("ReleaseTitleSpecification", &"v".repeat(TEXT_MAX + 1));
    assert_eq!(
        reason(&read_as(Kind::CustomFormat, &long)),
        "Too long: specifications[0].fields.value, more than 4096 characters"
    );
    assert!(
        read_as(
            Kind::CustomFormat,
            &pattern_file("ReleaseTitleSpecification", &"v".repeat(TEXT_MAX))
        )
        .item
        .is_ok()
    );
}

/// A pattern is shown so that a person reads what it matches: a character nobody sees is
/// written out as the escape a .NET pattern reads as that character. A backspace never shows
/// as a backslash and `b`: that is the edge of a word, another pattern.
#[test]
fn a_pattern_is_shown_with_every_unseen_character_written_out() {
    let boundary = format!("{0}b(Vodes){0}b", '\\');
    let backspace = "\u{8}(Vodes)\u{8}";
    let shown = text::escaped(backspace);
    assert_eq!(shown, format!("{0}(Vodes){0}", written_out("0008")));
    // The two patterns differ and are shown apart. A pattern without such a character is
    // shown as it is.
    assert_ne!(shown, boundary);
    assert_eq!(text::escaped(&boundary), boundary);
    // A control character, a mark of direction, a character of no width, a tag character (two
    // halves in UTF-16), a soft hyphen.
    for (unseen, digits) in [
        ('\u{0}', vec!["0000"]),
        ('\t', vec!["0009"]),
        ('\n', vec!["000a"]),
        ('\u{7f}', vec!["007f"]),
        ('\u{85}', vec!["0085"]),
        ('\u{ad}', vec!["00ad"]),
        ('\u{61c}', vec!["061c"]),
        ('\u{200b}', vec!["200b"]),
        ('\u{200c}', vec!["200c"]),
        ('\u{200d}', vec!["200d"]),
        ('\u{200e}', vec!["200e"]),
        ('\u{200f}', vec!["200f"]),
        ('\u{202e}', vec!["202e"]),
        ('\u{2060}', vec!["2060"]),
        ('\u{2066}', vec!["2066"]),
        ('\u{3164}', vec!["3164"]),
        ('\u{feff}', vec!["feff"]),
        ('\u{e0041}', vec!["db40", "dc41"]),
    ] {
        assert!(is_unseen(unseen), "{:x}", unseen as u32);
        let escape: String = digits.iter().map(|d| written_out(d)).collect();
        assert_eq!(
            text::escaped(&format!("a{unseen}b")),
            format!("a{escape}b"),
            "{:x}",
            unseen as u32
        );
        assert_eq!(text::visible(&format!("a{unseen}b")), format!("a{escape}b"));
    }
    // A backslash before such a character only made it a literal one: the escape says that
    // without it. Two backslashes are a backslash of their own and stay.
    assert_eq!(
        text::escaped("a\\\u{8}b"),
        format!("a{}b", written_out("0008"))
    );
    assert_eq!(
        text::escaped("a\\\\\u{8}b"),
        format!("a{0}{0}{1}b", '\\', written_out("0008"))
    );
    assert_eq!(
        text::escaped("[\\\u{200b}-]"),
        format!("[{}-]", written_out("200b"))
    );
    // A path is no pattern: its backslash stays where it is.
    assert_eq!(
        text::visible("a\\\u{8}b"),
        format!("a{0}{1}b", '\\', written_out("0008"))
    );
    // What a person sees is left alone.
    for seen in ["plain", "caf\u{e9} \u{1f600}", "a b", "\u{4e2d}\u{6587}"] {
        assert_eq!(text::escaped(seen), seen);
        assert_eq!(text::visible(seen), seen);
    }
}

/// A length is counted in characters.
#[test]
fn a_name_is_measured_in_characters() {
    let name = |n: usize| format_file(&format!("\"{}\"", "\u{e9}".repeat(n)), "");
    assert!(read(Kind::CustomFormat, &name(101)).item.is_ok());
    assert!(read(Kind::CustomFormat, &name(NAME_MAX)).item.is_ok());
    let over = read(Kind::CustomFormat, &name(NAME_MAX + 1));
    assert_eq!(reason(&over), "Too long: name, more than 200 characters");
    assert_eq!(over.name, "file-name");
    // The other names keep the same rule.
    let set = format_file("\"A\"", "").replace("\"default\"", &format!("\"{}\"", "s".repeat(201)));
    assert_eq!(
        reason(&read_as(Kind::CustomFormat, &set)),
        "Too long: a score set's name in trash_scores, more than 200 characters"
    );
    let naming = r#"{ "folder": { "": "x" }, "file": { "standard": "x" } }"#;
    assert_eq!(
        reason(&read_as(Kind::Naming, naming)),
        "Empty value: a scheme's name in folder"
    );
    let naming =
        r#"{ "folder": { "<script>alert(1)</script>": "x" }, "file": { "standard": "x" } }"#;
    // A name may hold any sign that is no control character: it is text, escaped where drawn.
    assert!(read_as(Kind::Naming, naming).item.is_ok());
}

// ---- a file that is no text -------------------------------------------------------------

#[test]
fn a_file_that_is_no_text_has_an_outcome() {
    assert_eq!(text_of(b"plain"), Ok("plain"));
    assert_eq!(
        text_of(&[0xff, 0xfe, 0x00]).unwrap_err().as_str(),
        "Not UTF-8 text"
    );
    assert_eq!(text_of(b"a\0b").unwrap_err().as_str(), "NUL character");
    for kind in [Kind::CustomFormat, Kind::Naming, Kind::Description] {
        let app = (kind != Kind::Description).then_some(App::Radarr);
        let read = item::read(app, kind, PATH, &[b'{', 0xc3, 0x28, b'}']);
        assert_eq!(reason(&read), "Not UTF-8 text");
        assert_eq!(
            (read.key.as_str(), read.name.as_str()),
            (path_key(PATH).as_str(), "file-name")
        );
        let read = item::read(app, kind, PATH, b"**T**\n\ntext\0more");
        assert_eq!(reason(&read), "NUL character");
    }
}

// ---- file names -------------------------------------------------------------------------

/// One file whose name this build does not read is one unread file with its reason. Every
/// other file is read. A file with the ending in other letters is named the same way.
#[test]
fn one_bad_file_name_hides_no_other() {
    let metadata = layout::metadata(
        br#"{"json_paths":{"radarr":{"custom_formats":["docs/json/radarr/cf"]}}}"#,
        &Limits::DEFAULT,
    )
    .expect("reads");
    let long = format!("{}.json", "a".repeat(124));
    let mut files = vec![
        listed("metadata.json", 10),
        listed("docs/json/radarr/cf/ok.json", 10),
        listed("includes/cf-descriptions/ok.md", 10),
        // Left out as before: another kind of file, a file deeper than its folder.
        listed("docs/json/radarr/cf/notes (old).txt", 10),
        listed("docs/json/radarr/cf/deeper/x y.json", 10),
    ];
    let outside = [
        "x265 (HD).json",
        "dts-hd+ma.json",
        "a,b.json",
        "\u{e9}.json",
        "a%2Fb.json",
        long.as_str(),
        ".json.json ",
    ];
    for name in outside {
        files.push(listed(&format!("docs/json/radarr/cf/{name}"), 10));
    }
    for name in ["X.JSON", "a.Json"] {
        files.push(listed(&format!("docs/json/radarr/cf/{name}"), 10));
    }
    files.push(listed("includes/cf-descriptions/a b.md", 10));
    files.push(listed("includes/cf-descriptions/B.MD", 10));
    let selection = layout::wanted(&metadata, &files, &Limits::DEFAULT).expect("the pass goes on");
    let read: Vec<&str> = selection.files.iter().map(|f| f.path.as_str()).collect();
    assert_eq!(
        read,
        [
            "metadata.json",
            "docs/json/radarr/cf/ok.json",
            "includes/cf-descriptions/ok.md"
        ]
    );
    let name = "File name not read: 1 to 128 letters, digits, dots, hyphens and underscores";
    let ending = |written: &str| format!("File ending not {written}");
    let unread = |app: Option<App>, kind: Kind, path: &str, reason: &str| Unread {
        app,
        kind,
        path: path.into(),
        reason: Problem::new(reason),
    };
    let format = |file: &str, reason: &str| {
        unread(
            Some(App::Radarr),
            Kind::CustomFormat,
            &format!("docs/json/radarr/cf/{file}"),
            reason,
        )
    };
    let mut expected = vec![
        format("X.JSON", &ending(".json")),
        format("a%2Fb.json", name),
        format("a,b.json", name),
        format("a.Json", &ending(".json")),
        format(&long, name),
        format("dts-hd+ma.json", name),
        format("x265 (HD).json", name),
        format("\u{e9}.json", name),
        unread(
            None,
            Kind::Description,
            "includes/cf-descriptions/B.MD",
            &ending(".md"),
        ),
        unread(
            None,
            Kind::Description,
            "includes/cf-descriptions/a b.md",
            name,
        ),
    ];
    // `.json.json ` ends in a space: its ending is another one. It is not a file of the kind.
    expected.sort_by(|a, b| a.path.cmp(&b.path));
    let mut got = selection.unread.clone();
    got.sort_by(|a, b| a.path.cmp(&b.path));
    assert_eq!(got, expected);
    // An unread file is a file of the catalog: it counts against the limit of files.
    let tight = Limits {
        files: 12,
        ..Limits::DEFAULT
    };
    assert_eq!(
        layout::wanted(&metadata, &files, &tight),
        Err(LayoutError::TooMany {
            count: 13,
            limit: 12
        })
    );
}

/// An unread file is a file of its own: its key is cut from its whole path, its path is kept
/// whole. Two names that differ in a character nobody sees, or after their first 160 bytes,
/// are two items. A page shows the path with such a character written out.
#[test]
fn two_unread_files_are_two_items_whatever_their_names_share() {
    let metadata = layout::metadata(
        br#"{"json_paths":{"radarr":{"custom_formats":["docs/json/radarr/cf"]}}}"#,
        &Limits::DEFAULT,
    )
    .expect("reads");
    let folder = "docs/json/radarr/cf";
    let long = "x".repeat(200);
    let names = [
        format!("{long}1.json"),
        format!("{long}2.json"),
        "a\u{1}b.json".to_owned(),
        "a\u{2}b.json".to_owned(),
        "a b.json".to_owned(),
        "a\tb.json".to_owned(),
        "a#b.json".to_owned(),
        "50%.json".to_owned(),
        "q?x=1.json".to_owned(),
        "back\\slash.json".to_owned(),
        format!("{}.json", "y".repeat(3_000)),
    ];
    let mut files = vec![listed("metadata.json", 10)];
    for name in &names {
        files.push(listed(&format!("{folder}/{name}"), 10));
    }
    let selection = layout::wanted(&metadata, &files, &Limits::DEFAULT).expect("the pass goes on");
    assert_eq!(selection.unread.len(), names.len());
    // The path of each is the listing's, whole.
    for (unread, name) in selection.unread.iter().zip({
        let mut sorted = names.to_vec();
        sorted.sort();
        sorted
    }) {
        assert_eq!(unread.path, format!("{folder}/{name}"));
    }
    let entries: Vec<Entry> = selection.unread.iter().map(Entry::unread).collect();
    let catalog = Catalog::build(entries.clone());
    assert_eq!(catalog.len(), names.len());
    assert!(catalog.twice().is_empty(), "{:?}", catalog.twice());
    for entry in &entries {
        // A key is a plain segment of an address: a tilde and twenty hexadecimal digits.
        assert!(
            is_catalog_key(&entry.key) && !is_key(&entry.key),
            "{}",
            entry.key
        );
        assert_eq!(entry.key.len(), 21);
        assert!(
            entry
                .key
                .bytes()
                .all(|b| b == b'~' || b.is_ascii_hexdigit())
        );
        assert_eq!(entry.blob, None);
        // What is stored and shown holds no character nobody sees.
        for text in [&entry.name, &entry.path] {
            assert!(!text.chars().any(is_unseen), "{text:?}");
        }
        assert!(entry.name.chars().count() <= NAME_MAX);
        assert!(entry.path.chars().count() <= layout::PATH_SHOWN);
    }
    let by_name = |name: &str| {
        let path = format!("{folder}/{name}");
        entries
            .iter()
            .find(|entry| entry.key == path_key(&path))
            .unwrap_or_else(|| panic!("{name:?} is an item"))
    };
    // A name of 205 characters is shown whole in the path and cut in the name.
    let first = by_name(&names[0]);
    assert_eq!(first.path, format!("{folder}/{}", names[0]));
    assert_eq!(first.name, "x".repeat(NAME_MAX));
    // A control character is written out. The two files stay apart.
    assert_eq!(
        by_name("a\u{1}b.json").path,
        format!("{folder}/a{}b.json", written_out("0001"))
    );
    assert_eq!(
        by_name("a\tb.json").path,
        format!("{folder}/a{}b.json", written_out("0009"))
    );
    assert_eq!(by_name("a b.json").path, format!("{folder}/a b.json"));
    // A path longer than a page shows is cut for showing. Its key is of the whole path.
    let longest = by_name(&names[10]);
    assert_eq!(longest.path.chars().count(), layout::PATH_SHOWN);

    // The link to a file is built from its whole path, each segment encoded. A path that
    // cannot be one has no link.
    let base = Some("https://github.com/TRaSH-Guides/Guides/blob/abc/");
    let link = |name: &str| {
        view::format(&catalog, App::Radarr, &by_name(name).key, base)
            .expect("opens by its key")
            .links
            .into_iter()
            .map(|link| (link.kind, link.url, link.open))
            .collect::<Vec<_>>()
    };
    let to = |file: &str| {
        vec![(
            "source",
            format!("https://github.com/TRaSH-Guides/Guides/blob/abc/{folder}/{file}"),
            true,
        )]
    };
    assert_eq!(link("a b.json"), to("a%20b.json"));
    assert_eq!(link("a#b.json"), to("a%23b.json"));
    assert_eq!(link("50%.json"), to("50%25.json"));
    assert_eq!(link("q?x=1.json"), to("q%3Fx%3D1.json"));
    assert_eq!(link(&names[0]), to(&names[0]));
    for none in [
        "a\u{1}b.json",
        "a\tb.json",
        "back\\slash.json",
        names[10].as_str(),
    ] {
        assert_eq!(link(none), vec![], "{none:?}");
    }
    // A row shows the path. No address carries it.
    let rows = view::formats(&catalog, App::Radarr);
    assert_eq!(rows.len(), names.len());
    for row in &rows {
        assert!(
            row.path.starts_with(folder) && !row.key.contains('/'),
            "{}",
            row.key
        );
        assert_eq!(row.status, view::Status::Refused);
    }
}

/// A file over the limit of one file is one unread file: no pass fails on it. A description
/// is such a file too. A license over the limit is left out. The totals still refuse a
/// listing.
#[test]
fn a_file_over_the_limit_of_one_file_is_one_unread_file() {
    let metadata = layout::metadata(
        br#"{"json_paths":{"radarr":{"custom_formats":["docs/json/radarr/cf"],
            "naming":["docs/json/radarr/naming.json"]}}}"#,
        &Limits::DEFAULT,
    )
    .expect("reads");
    let limit = Limits::DEFAULT.file_bytes;
    let files = [
        listed("metadata.json", 10),
        listed("LICENSE", limit + 1),
        listed("docs/json/radarr/cf/fits.json", limit),
        listed("docs/json/radarr/cf/large.json", limit + 1),
        listed("docs/json/radarr/naming.json", 600_000),
        listed("includes/cf-descriptions/fits.md", 10),
        listed("includes/cf-descriptions/large.md", 600_000),
    ];
    let selection = layout::wanted(&metadata, &files, &Limits::DEFAULT).expect("the pass goes on");
    assert_eq!(
        selection
            .files
            .iter()
            .map(|file| file.path.as_str())
            .collect::<Vec<_>>(),
        [
            "metadata.json",
            "docs/json/radarr/cf/fits.json",
            "includes/cf-descriptions/fits.md"
        ]
    );
    let unread: Vec<(Option<App>, Kind, &str, &str)> = selection
        .unread
        .iter()
        .map(|file| {
            (
                file.app,
                file.kind,
                file.path.as_str(),
                file.reason.as_str(),
            )
        })
        .collect();
    assert_eq!(
        unread,
        [
            (
                Some(App::Radarr),
                Kind::CustomFormat,
                "docs/json/radarr/cf/large.json",
                "Too large: 524289 bytes, the limit is 524288"
            ),
            (
                Some(App::Radarr),
                Kind::Naming,
                "docs/json/radarr/naming.json",
                "Too large: 600000 bytes, the limit is 524288"
            ),
            (
                None,
                Kind::Description,
                "includes/cf-descriptions/large.md",
                "Too large: 600000 bytes, the limit is 524288"
            ),
        ]
    );
    assert_eq!(selection.unread[0].reason.words(), "Too large");
    // An unread file counts as a file and for no byte.
    let tight = Limits {
        files: 5,
        total_bytes: 10 + limit + 10,
        ..Limits::DEFAULT
    };
    assert_eq!(
        layout::wanted(&metadata, &files, &tight),
        Err(LayoutError::TooMany { count: 6, limit: 5 })
    );
    let tight = Limits {
        total_bytes: 10 + limit + 9,
        ..Limits::DEFAULT
    };
    assert_eq!(
        layout::wanted(&metadata, &files, &tight),
        Err(LayoutError::TooMuch {
            bytes: 10 + limit + 10,
            limit: 10 + limit + 9
        })
    );
}

/// The keys of a file that this build does not read are text from outside: a key is kept by
/// name only if it keeps the rule of keys, eight names are kept at most, the others are
/// counted. No such key refuses its file.
#[test]
fn the_unread_keys_of_a_file_are_kept_under_a_bound() {
    // A key that holds a NUL and a right-to-left override, as JSON writes them. A key of
    // 300,000 letters. Two keys that keep the rule.
    let odd = format!(
        r#""trash_a{0}u0000b{0}u202ec": 1, "trash_{1}": 2, "trash_note": 3, "trash_reviewed": 4,"#,
        '\\',
        "k".repeat(300_000)
    );
    let Ok(Item::CustomFormat(format)) = read(Kind::CustomFormat, &format_file("\"A\"", &odd)).item
    else {
        panic!("reads");
    };
    assert_eq!(
        format.unread,
        UnreadKeys {
            names: vec!["trash_note".into(), "trash_reviewed".into()],
            more: 2
        }
    );
    assert_eq!(format.unread.line(), "trash_note trash_reviewed and 2 more");
    assert_eq!(format.unread.count(), 4);
    // 31,250 keys nobody reads: eight by name, the others by their number.
    let mut many = String::new();
    for i in 0..31_250 {
        many.push_str(&format!("\"trash_{i:05}\": 0, "));
    }
    let Ok(Item::CustomFormat(format)) =
        read(Kind::CustomFormat, &format_file("\"A\"", &many)).item
    else {
        panic!("reads");
    };
    assert_eq!(format.unread.names.len(), UnreadKeys::KEPT);
    assert_eq!(UnreadKeys::KEPT, 8);
    assert_eq!(format.unread.more, 31_242);
    assert_eq!(format.unread.names[0], "trash_00000");
    assert!(format.unread.line().ends_with(" and 31242 more"));
    assert!(format.unread.line().len() < 200);
    // A kind of episode nobody knows, by the same rule.
    let naming = format!(
        r#"{{ "series": {{ "default": "x" }}, "season": {{ "default": "x" }},
            "episodes": {{ "standard": {{ "default": "x" }}, "sports": {{ "default": "x" }},
                "sp{0}u0000orts{0}n": {{ "default": "x" }} }} }}"#,
        '\\'
    );
    let read = item::read(Some(App::Sonarr), Kind::Naming, PATH, naming.as_bytes());
    let Ok(Item::Naming(naming)) = read.item else {
        panic!("reads: {:?}", read.item);
    };
    assert_eq!(
        naming.unread,
        UnreadKeys {
            names: vec!["episodes.sports".into()],
            more: 1
        }
    );
    // A catalog names the keys of all its files once, under the same bound.
    let file = |name: &str, keys: &[&str]| {
        let extra: String = keys.iter().map(|key| format!("\"{key}\": 1, ")).collect();
        let body = format_file(&format!("\"{name}\""), &extra).replace("abc", name);
        Entry::read(
            &Wanted {
                app: Some(App::Radarr),
                role: Role::Item(Kind::CustomFormat),
                path: format!("docs/json/radarr/cf/{name}.json"),
                blob: blob::id(body.as_bytes()),
                bytes: body.len() as u64,
            },
            body.as_bytes(),
        )
        .expect("an item")
    };
    let catalog = Catalog::build(vec![
        file("one", &["trash_b", "trash_a"]),
        file("two", &["trash_a", "trash_c", "trash_\u{e9}"]),
    ]);
    assert_eq!(
        catalog.unread(),
        UnreadKeys {
            names: vec!["trash_a".into(), "trash_b".into(), "trash_c".into()],
            more: 1
        }
    );
    assert!(UnreadKeys::default().is_empty());
    assert_eq!(UnreadKeys::default().line(), "");
}

// ---- the limits -------------------------------------------------------------------------

fn wanted_of(files: &[Wanted]) -> Vec<(Option<App>, Role, &str)> {
    files
        .iter()
        .map(|f| (f.app, f.role, f.path.as_str()))
        .collect()
}

/// A file read as two kinds is one file to fetch and two readings. The limits count the
/// readings: what is parsed is what must be bounded.
#[test]
fn a_file_read_as_two_kinds_is_one_file_to_fetch_and_two_readings() {
    let metadata = layout::metadata(
        br#"{"json_paths":{
            "radarr":{"custom_formats":["docs/json/a/b"],"custom_format_groups":["docs/json/a/b"]},
            "sonarr":{"custom_formats":["docs/json/a/b"]}}}"#,
        &Limits::DEFAULT,
    )
    .expect("reads");
    let files = [
        listed("metadata.json", 100),
        listed("docs/json/a/b/x.json", 1_000),
    ];
    let selection = layout::wanted(&metadata, &files, &Limits::DEFAULT).expect("fits");
    assert_eq!(
        wanted_of(&selection.files),
        [
            (None, Role::Metadata, "metadata.json"),
            (
                Some(App::Radarr),
                Role::Item(Kind::CustomFormat),
                "docs/json/a/b/x.json"
            ),
            (
                Some(App::Radarr),
                Role::Item(Kind::FormatGroup),
                "docs/json/a/b/x.json"
            ),
            (
                Some(App::Sonarr),
                Role::Item(Kind::CustomFormat),
                "docs/json/a/b/x.json"
            ),
        ]
    );
    let fetch: Vec<&str> = Wanted::to_fetch(&selection.files)
        .iter()
        .map(|f| f.path.as_str())
        .collect();
    assert_eq!(fetch, ["metadata.json", "docs/json/a/b/x.json"]);
    // Four readings of 3,100 bytes: the limits count them all.
    let fits = Limits {
        files: 4,
        file_bytes: 1_000,
        total_bytes: 3_100,
        metadata_bytes: 100,
    };
    assert!(layout::wanted(&metadata, &files, &fits).is_ok());
    assert_eq!(
        layout::wanted(&metadata, &files, &Limits { files: 3, ..fits }),
        Err(LayoutError::TooMany { count: 4, limit: 3 })
    );
    assert_eq!(
        layout::wanted(
            &metadata,
            &files,
            &Limits {
                total_bytes: 3_099,
                ..fits
            }
        ),
        Err(LayoutError::TooMuch {
            bytes: 3_100,
            limit: 3_099
        })
    );
}

/// One folder named under every kind of both apps: 3,998 files of 8,000 bytes would be read
/// 14 times each, 448 MB to parse. The limits refuse the listing.
#[test]
fn a_folder_named_under_every_kind_does_not_pass_the_limits() {
    let kinds: Vec<String> = Kind::ALL
        .iter()
        .filter_map(|kind| kind.metadata_key())
        .map(|key| format!("\"{key}\": [\"docs/json/a/b\"]"))
        .collect();
    let body = format!(
        r#"{{"json_paths":{{"radarr":{{{0}}},"sonarr":{{{0}}}}}}}"#,
        kinds.join(",")
    );
    let metadata = layout::metadata(body.as_bytes(), &Limits::DEFAULT).expect("reads");
    assert_eq!(metadata.paths.len(), 14);
    let mut files = vec![listed("metadata.json", 10)];
    for i in 0..3_998 {
        files.push(listed(&format!("docs/json/a/b/{i}.json"), 8_000));
    }
    assert_eq!(
        layout::wanted(&metadata, &files, &Limits::DEFAULT),
        Err(LayoutError::TooMany {
            count: 1 + 14 * 3_998,
            limit: 4_000
        })
    );
    // 285 files: 3,991 readings pass the count. Their 31,920,010 bytes pass the total.
    files.truncate(286);
    assert!(layout::wanted(&metadata, &files, &Limits::DEFAULT).is_ok());
    let small = Limits {
        total_bytes: 31_920_009,
        ..Limits::DEFAULT
    };
    assert_eq!(
        layout::wanted(&metadata, &files, &small),
        Err(LayoutError::TooMuch {
            bytes: 31_920_010,
            limit: 31_920_009
        })
    );
}

/// No sum of sizes passes the limit of its type: sizes come from outside.
#[test]
fn the_sum_of_the_sizes_cannot_overflow() {
    let metadata = layout::metadata(
        br#"{"json_paths":{"radarr":{"custom_formats":["docs/json/radarr/cf"]}}}"#,
        &Limits::DEFAULT,
    )
    .expect("reads");
    let files = [
        listed("metadata.json", 10),
        listed("docs/json/radarr/cf/a.json", u64::MAX / 2),
        listed("docs/json/radarr/cf/b.json", u64::MAX / 2),
        listed("docs/json/radarr/cf/c.json", u64::MAX / 2),
    ];
    let wide = Limits {
        files: 10,
        file_bytes: u64::MAX,
        total_bytes: 1_000,
        metadata_bytes: 10,
    };
    assert_eq!(
        layout::wanted(&metadata, &files, &wide),
        Err(LayoutError::TooMuch {
            bytes: u64::MAX,
            limit: 1_000
        })
    );
}

// ---- keys, trees, tables ----------------------------------------------------------------

/// A key becomes a segment of an address: the two segments that climb are no keys.
#[test]
fn a_key_is_no_dot_segment() {
    assert!(!is_key("."));
    assert!(!is_key(".."));
    for ok in ["...", "a.b", ".a", "a.", "9c38ebb7384dada637be8899efa68e6f"] {
        assert!(is_key(ok), "{ok}");
    }
}

/// A tree gives regular files alone. A link's bytes are a path: it is no file to read.
#[test]
fn a_tree_gives_regular_files_alone() {
    let tree =
        |entries: &str| format!(r#"{{ "sha": "x", "tree": [ {entries} ], "truncated": false }}"#);
    let entry = |path: &str, mode: &str| {
        format!(
            r#"{{ "path": "{path}", "mode": "{mode}", "type": "blob", "sha": "68311aa1ae9165db32afeed68788eabef83d1af0", "size": 11 }}"#
        )
    };
    let listing = layout::github_tree(
        tree(
            &[
                entry("a.json", "100644"),
                entry("run.sh", "100755"),
                entry("docs/json/radarr/cf/link.json", "120000"),
                entry("odd.json", "100664"),
            ]
            .join(","),
        )
        .as_bytes(),
    )
    .expect("reads");
    let paths: Vec<&str> = listing.iter().map(|f| f.path.as_str()).collect();
    assert_eq!(paths, ["a.json", "run.sh"]);
    // An entry without a mode is no entry of GitHub's.
    let no_mode = tree(
        r#"{ "path": "a", "type": "blob", "sha": "68311aa1ae9165db32afeed68788eabef83d1af0", "size": 1 }"#,
    );
    assert_eq!(
        layout::github_tree(no_mode.as_bytes())
            .unwrap_err()
            .as_str(),
        "tree[0].mode is not text"
    );
    // GitHub's own word for a refusal is the reason.
    assert_eq!(
        layout::github_tree(br#"{ "message": "Not Found", "status": "404" }"#)
            .unwrap_err()
            .as_str(),
        "GitHub answered: Not Found"
    );
    assert_eq!(
        layout::github_tree(&[0xff]).unwrap_err().as_str(),
        "Not UTF-8 text"
    );
}

/// A note of the guide in the conflicts file is listed as unread, as in every other kind.
#[test]
fn a_note_of_the_guide_in_the_conflicts_is_unread() {
    let body = r#"{ "trash_new_rule": { "a": 1 }, "custom_formats": [] }"#;
    let Ok(Item::Conflicts(conflicts)) = read(Kind::Conflicts, body).item else {
        panic!("reads");
    };
    assert_eq!(conflicts.unread.names, ["trash_new_rule"]);
    assert_eq!(
        reason(&read_as(
            Kind::Conflicts,
            r#"{ "new_rule": 1, "custom_formats": [] }"#
        )),
        "Unknown field: new_rule"
    );
}

/// Every number of every table beside its name. The tables state the managers' own numbers:
/// two names swapped would pass a test that asks for names alone.
#[test]
fn every_number_of_every_table_has_this_name() {
    type Rows = &'static [(i64, &'static str)];
    let resolutions: Rows = &[
        (0, "Unknown"),
        (360, "360p"),
        (480, "480p"),
        (540, "540p"),
        (576, "576p"),
        (720, "720p"),
        (1080, "1080p"),
        (2160, "2160p"),
    ];
    let languages: Rows = &[
        (-2, "Original"),
        (0, "Unknown"),
        (1, "English"),
        (2, "French"),
        (3, "Spanish"),
        (4, "German"),
        (5, "Italian"),
        (6, "Danish"),
        (7, "Dutch"),
        (8, "Japanese"),
        (9, "Icelandic"),
        (10, "Chinese"),
        (11, "Russian"),
        (12, "Polish"),
        (13, "Vietnamese"),
        (14, "Swedish"),
        (15, "Norwegian"),
        (16, "Finnish"),
        (17, "Turkish"),
        (18, "Portuguese"),
        (19, "Flemish"),
        (20, "Greek"),
        (21, "Korean"),
        (22, "Hungarian"),
        (23, "Hebrew"),
        (24, "Lithuanian"),
        (25, "Czech"),
    ];
    let radarr: [(&str, Vec<(i64, &str)>); 5] = [
        (
            "source",
            vec![
                (0, "Unknown"),
                (1, "CAM"),
                (2, "TELESYNC"),
                (3, "TELECINE"),
                (4, "WORKPRINT"),
                (5, "DVD"),
                (6, "TV"),
                (7, "WEBDL"),
                (8, "WEBRIP"),
                (9, "BLURAY"),
            ],
        ),
        (
            "modifier",
            vec![
                (0, "None"),
                (1, "Regional"),
                (2, "Screener"),
                (3, "RawHD"),
                (4, "BRDisk"),
                (5, "Remux"),
            ],
        ),
        ("resolution", resolutions.to_vec()),
        (
            "flag",
            vec![
                (1, "Freeleech"),
                (2, "Halfleech"),
                (4, "DoubleUpload"),
                (8, "PTP Golden"),
                (16, "PTP Approved"),
                (32, "Internal"),
                (64, "AHD Internal"),
                (128, "Scene"),
                (256, "Freeleech75"),
                (512, "Freeleech25"),
                (1024, "AHD UserRelease"),
                (2048, "Nuked"),
            ],
        ),
        (
            "language",
            [languages, &[(-1, "Any"), (26, "Hindi"), (27, "Romanian")]].concat(),
        ),
    ];
    let sonarr: [(&str, Vec<(i64, &str)>); 5] = [
        (
            "source",
            vec![
                (0, "Unknown"),
                (1, "Television"),
                (2, "TelevisionRaw"),
                (3, "Web"),
                (4, "WebRip"),
                (5, "DVD"),
                (6, "Bluray"),
                (7, "BlurayRaw"),
            ],
        ),
        ("resolution", resolutions.to_vec()),
        (
            "flag",
            vec![
                (1, "Freeleech"),
                (2, "Halfleech"),
                (4, "DoubleUpload"),
                (8, "Internal"),
                (16, "Scene"),
                (32, "Freeleech75"),
                (64, "Freeleech25"),
                (128, "Nuked"),
                (256, "Subtitles"),
            ],
        ),
        (
            "release type",
            vec![
                (0, "Unknown"),
                (1, "SingleEpisode"),
                (2, "MultiEpisode"),
                (3, "SeasonPack"),
                (4, "MultiSeasonPack"),
            ],
        ),
        (
            "language",
            [languages, &[(26, "Arabic"), (27, "Hindi")]].concat(),
        ),
    ];
    assert_eq!(tables::all(App::Radarr), radarr);
    assert_eq!(tables::all(App::Sonarr), sonarr);
    // 90 entries in ten tables, each reached through its function.
    let mut entries = 0;
    for (app, tables) in [(App::Radarr, &radarr), (App::Sonarr, &sonarr)] {
        for (table, rows) in tables.iter() {
            for (number, name) in rows {
                let got = match *table {
                    "source" => tables::source(app, *number),
                    "modifier" => tables::modifier(*number),
                    "resolution" => tables::resolution(*number),
                    "flag" => tables::indexer_flag(app, *number),
                    "release type" => tables::release_type(*number),
                    _ => tables::language(app, *number),
                };
                assert_eq!(got, Some(*name), "{} {table} {number}", app.key());
                entries += 1;
            }
        }
    }
    // The resolutions and the shared languages are counted for both apps.
    assert_eq!(entries - 8 - 27, 90);
}

// ---- the words of a reason ---------------------------------------------------------------

/// A reason opens with the words a person sees: a few, the first with a capital, none of them
/// a place in the file. This reads the readers' own source: every reason they can give keeps
/// the form, a new one too.
#[test]
fn every_reason_of_the_readers_opens_with_its_words() {
    let literal = regex::Regex::new(r#"Problem::new\(\s*(?:format!\(\s*)?"([^"]*)""#).unwrap();
    let mut seen = 0;
    for (file, source) in [
        ("item.rs", include_str!("item.rs")),
        ("json.rs", include_str!("json.rs")),
    ] {
        for found in literal.captures_iter(source) {
            let text = &found[1];
            // The reason of a broken rule is put together from the rule's words: see below.
            if text.starts_with("{why}") {
                continue;
            }
            let words = super::words_of(text);
            seen += 1;
            assert!(
                words.chars().next().is_some_and(char::is_uppercase),
                "{file}: {text}"
            );
            assert!(words.split(' ').count() <= 4, "{file}: {text}");
            assert!(
                !words.contains(['{', '}', '.', '[', ']', '_', ':']),
                "{file}: {text}"
            );
        }
    }
    assert!(seen >= 25, "{seen}");
    // The rules of names and texts.
    let named = |name: &str| reason_of_name(name);
    assert_eq!(named(""), "Empty value: name");
    assert_eq!(named("A\\nB"), "Control character: name");
    assert_eq!(named("A\u{200b}B"), "Unseen character: name");
    assert_eq!(
        named(&"n".repeat(NAME_MAX + 1)),
        "Too long: name, more than 200 characters"
    );
    // A reason that is its words alone has no detail.
    let problem = Problem::new("Not UTF-8 text");
    assert_eq!(
        (problem.words(), problem.detail()),
        ("Not UTF-8 text", None)
    );
    let problem = Problem::new("Missing field: trash_id");
    assert_eq!(
        (problem.words(), problem.detail()),
        ("Missing field", Some("trash_id"))
    );
    let problem = Problem::new("Unknown field: a: b");
    assert_eq!(
        (problem.words(), problem.detail()),
        ("Unknown field", Some("a: b"))
    );
    // The reasons of a file that is not read for its name or its size.
    let metadata = layout::metadata(
        br#"{"json_paths":{"radarr":{"custom_formats":["docs/json/radarr/cf"]}}}"#,
        &Limits::DEFAULT,
    )
    .expect("reads");
    let files = [
        listed("metadata.json", 10),
        listed("docs/json/radarr/cf/a b.json", 10),
        listed("docs/json/radarr/cf/A.JSON", 10),
        listed("docs/json/radarr/cf/big.json", 600_000),
    ];
    let selection = layout::wanted(&metadata, &files, &Limits::DEFAULT).expect("goes on");
    let mut words: Vec<&str> = selection
        .unread
        .iter()
        .map(|file| file.reason.words())
        .collect();
    words.sort_unstable();
    assert_eq!(
        words,
        ["File ending not .json", "File name not read", "Too large"]
    );
}

fn reason_of_name(name: &str) -> String {
    reason(&read(
        Kind::CustomFormat,
        &format_file(&format!("\"{name}\""), ""),
    ))
    .to_owned()
}
