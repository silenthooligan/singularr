//! The runner's version and its sources move together. An installed plugin is told from this
//! build's by the version alone, so a changed rule under an old version would never reach a node.

use sha2::{Digest, Sha256};
use singularr_runner::VERSION;
use std::path::Path;

/// The version these sources were given, and the digest of their code. After a change to a rule or
/// the plugin: raise `VERSION` (and `OLDEST` when an older runner would make a step another way than
/// the flow says), then write both here. The failing test prints the digest.
const HELD: (&str, &str) = ("1.0.0", "fb923d7861d5ef33");

/// The code of a file: every line that is not empty and not a comment of its own.
fn code(path: &Path) -> String {
    std::fs::read_to_string(path)
        .unwrap()
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty() && !l.starts_with("//"))
        .map(|l| format!("{l}\n"))
        .collect()
}

#[test]
fn a_changed_rule_or_plugin_has_a_version_of_its_own() {
    let here = Path::new(env!("CARGO_MANIFEST_DIR"));
    let mut files: Vec<_> = std::fs::read_dir(here.join("src"))
        .unwrap()
        .map(|f| f.unwrap().path())
        .filter(|f| f.file_name().is_some_and(|n| n != "tests.rs"))
        .collect();
    files.sort();
    files.push(here.join("plugin/index.js"));
    let mut digest = Sha256::new();
    for file in &files {
        digest.update(code(file));
    }
    let digest: String = digest
        .finalize()
        .iter()
        .take(8)
        .map(|b| format!("{b:02x}"))
        .collect();
    assert_eq!(
        (VERSION, digest.as_str()),
        HELD,
        "raise the step runner's version with its sources"
    );
}
