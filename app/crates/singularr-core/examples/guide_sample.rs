//! Write the sample of the Guides tab from the pinned copy of the guide, through the functions
//! the server's routes answer with.
//!
//! `cargo run -p singularr-core --example guide_sample`
//!
//! Reads `third_party/trash-guides`. Rewrites `web/data/guides.json` (the demo's record),
//! `server/tests/fixtures/contract_guides.json` (its reduced copy) and
//! `server/tests/fixtures/guides_sample.sha1` (the demo's record by its SHA-1, as `sha1sum -c`
//! reads it). With `--check` nothing is written: the run exits 1 if a file differs from what
//! it would write. The gate runs that check in a tree without `web/data`: there the demo's
//! record is held by its digest alone.
//!
//! `guides.json` holds each route's answer in that route's shape: `guides` (GET /guides),
//! `items.<app>.<kind>` (GET /guides/items) and `item.<app>.<kind>.<key>` (GET
//! /guides/items/{app}/{kind}/{key}). The reduced copy has one record of each shape: a table
//! of it is the route's answer with its rows cut to the first. A test of the server holds the
//! routes to it (`api::guides`).

use serde_json::{Map, Value, json};
use singularr_core::guide::catalog::{Catalog, Entry};
use singularr_core::guide::layout::{self, Limits};
use singularr_core::guide::{App, Kind, blob, text, view};
use std::path::Path;
use std::process::ExitCode;

const ROOT: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/../..");
const COPY: &str = "third_party/trash-guides";
const SAMPLE: &str = "web/data/guides.json";
const CONTRACT: &str = "server/tests/fixtures/contract_guides.json";
const DIGEST: &str = "server/tests/fixtures/guides_sample.sha1";
const REPOSITORY: &str = "TRaSH-Guides/Guides";
/// The format the reduced copy holds: it has a description, points in several score sets, a
/// group and profiles.
const FORMAT: &str = "Remux Tier 01";

/// A moment later the same day, for the sample's last check: three hours on, the day's last
/// hour at most. `2026-11-26T10:54:57Z` gives `2026-11-26T13:54:57Z`.
fn later(date: &str) -> String {
    let hour: u32 = date
        .get(11..13)
        .and_then(|hour| hour.parse().ok())
        .expect("SOURCE.txt holds a date as 2026-11-26T10:54:57Z");
    format!("{}{:02}{}", &date[..11], (hour + 3).min(23), &date[13..])
}

fn main() -> ExitCode {
    let check = std::env::args().any(|arg| arg == "--check");
    let root = Path::new(ROOT);
    let copy = root.join(COPY);
    let read = |path: &str| {
        std::fs::read_to_string(copy.join(path)).unwrap_or_else(|e| panic!("{COPY}/{path}: {e}"))
    };
    let source = read("SOURCE.txt");
    let field = |name: &str| {
        source
            .lines()
            .find_map(|line| line.strip_prefix(name))
            .map(str::trim)
            .unwrap_or_else(|| panic!("SOURCE.txt has no line {name}"))
            .to_string()
    };
    let (commit, date) = (field("Commit"), field("Date"));

    let limits = Limits::DEFAULT;
    let listing = layout::github_tree(read("listing.json").as_bytes()).expect("the listing reads");
    let metadata =
        layout::metadata(read(layout::METADATA).as_bytes(), &limits).expect("metadata.json reads");
    let selection = layout::wanted(&metadata, &listing, &limits).expect("the layout holds");
    let catalog = Catalog::build(
        selection
            .files
            .iter()
            .filter_map(|file| Entry::read(file, read(&file.path).as_bytes()))
            .collect(),
    );
    let tables = view::Tables::of(&catalog);
    let base = format!("https://github.com/{REPOSITORY}/blob/{commit}/");
    let revision = Some(commit.as_str());
    let (name, copyright) = text::license_lines(&read(layout::LICENSE));
    let checked = later(&date);
    // The answer of GET /guides. The source's row is the sample's own: a check that fetched
    // the pinned commit the day it was made.
    let guides = json!({
        "sources": [{
            "id": "trash",
            "label": "TRaSH Guides",
            "kind": "github",
            "location": format!("{REPOSITORY}@master"),
            "link": format!("https://github.com/{REPOSITORY}"),
            "revision": commit,
            "revisedAt": date,
            "checkedAt": checked,
            "changedAt": checked,
            "lastError": null,
            "unread": null,
            "license": { "name": name, "copyright": copyright },
        }],
        "apps": tables.summary,
        "job": "singularr:guides",
        "download": true,
        "canCheck": true,
        "canImport": false,
    });

    let (mut items, mut item) = (Map::new(), Map::new());
    let (mut few_items, mut one_item) = (Map::new(), Map::new());
    for app in App::ALL {
        let (mut pages, mut first) = (Map::new(), Map::new());
        let (mut opened, mut one) = (Map::new(), Map::new());
        for kind in view::TABLES {
            // GET /guides/items: the whole table, then its answer cut to the first row.
            let page = tables
                .answer(app, kind, revision, None)
                .expect("each of the four kinds has a table");
            let few = tables
                .answer(app, kind, revision, Some(1))
                .expect("each of the four kinds has a table");
            let rows = page["items"].as_array().expect("a table has rows").clone();
            pages.insert(kind.key().to_string(), page);
            first.insert(kind.key().to_string(), few);
            // GET /guides/items/{app}/{kind}/{key}: every item of a kind that opens.
            let mut all = Map::new();
            for row in &rows {
                let key = row["key"].as_str().expect("a row has a key");
                let answer = view::answer_item(&catalog, app, kind, key, Some(&base), revision);
                if let Some(Some(answer)) = answer {
                    all.insert(key.to_string(), answer);
                }
            }
            if all.is_empty() {
                continue;
            }
            let shown = match kind {
                Kind::CustomFormat => rows
                    .iter()
                    .find(|row| row["name"] == FORMAT)
                    .unwrap_or_else(|| panic!("{} has no format {FORMAT}", app.key())),
                _ => &rows[0],
            };
            let key = shown["key"].as_str().expect("a row has a key");
            one.insert(kind.key().to_string(), json!({ key: all[key].clone() }));
            opened.insert(kind.key().to_string(), Value::Object(all));
        }
        items.insert(app.key().to_string(), Value::Object(pages));
        few_items.insert(app.key().to_string(), Value::Object(first));
        item.insert(app.key().to_string(), Value::Object(opened));
        one_item.insert(app.key().to_string(), Value::Object(one));
    }

    let sample = json!({ "guides": guides, "items": items, "item": item });
    let contract = json!({
        "_note": "A reduced copy of web/data/guides.json: one record of each shape, as the routes \
                  answer over third_party/trash-guides. Written by the example guide_sample of \
                  singularr-core.",
        "guides": guides,
        "items": few_items,
        "item": one_item,
    });
    let sample = serde_json::to_string(&sample).expect("a JSON value is text") + "\n";
    let contract = serde_json::to_string_pretty(&contract).expect("a JSON value is text") + "\n";
    let digest = format!("{}  {SAMPLE}\n", blob::sha1_hex(sample.as_bytes()));
    let mut differ = false;
    for (path, text) in [(SAMPLE, &sample), (CONTRACT, &contract), (DIGEST, &digest)] {
        let file = root.join(path);
        if check {
            // The gate's tree has no `web/data`. The digest beside the reduced copy holds the
            // demo's record there. A tree that has the file holds it to the text itself.
            if path == SAMPLE && !file.exists() {
                println!("{path}: not in this tree, held by {DIGEST}");
                continue;
            }
            let held = std::fs::read_to_string(&file).unwrap_or_default();
            let same = held.replace("\r\n", "\n") == *text;
            println!("{path}: {}", if same { "as written" } else { "differs" });
            differ |= !same;
        } else {
            if let Some(folder) = file.parent() {
                std::fs::create_dir_all(folder).unwrap_or_else(|e| panic!("{path}: {e}"));
            }
            std::fs::write(&file, text).unwrap_or_else(|e| panic!("{path}: {e}"));
            println!("{path}: {} bytes", text.len());
        }
    }
    if differ {
        ExitCode::FAILURE
    } else {
        ExitCode::SUCCESS
    }
}
