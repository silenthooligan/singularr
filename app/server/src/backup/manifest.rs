//! A backup's manifest (`manifest.json`), format 1: what the backup holds, read in the snapshot
//! of its dump, and its seal.
//!
//! The file is the manifest as indented JSON whose last member is `"hmac"`: HMAC-SHA256, in
//! lower-case hex, of the manifest's bytes as they are without that member, under the key the
//! connection key derives for manifests (`CredentialKey::seal_manifest`). Every byte of the file
//! counts: a change to the manifest fails the seal, and a change around the seal makes the file
//! no manifest. The dump's digest is in the manifest, so the seal holds the dump too.

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use singularr_platform::credentials::CredentialKey;
use std::collections::BTreeMap;

/// The format this program writes and reads.
pub const FORMAT: u32 = 1;
/// The manifest's file in a backup's folder.
pub const FILE: &str = "manifest.json";
/// The dump's file in a backup's folder: `pg_dump --format=custom`.
pub const DUMP: &str = "database.dump";

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Manifest {
    pub format: u32,
    /// The program that made it: `singularrd <version> (build <id>)`.
    pub program: String,
    /// When its snapshot was taken.
    pub taken_at: DateTime<Utc>,
    /// The database server's version.
    pub server: String,
    /// The installation id (`plex_connection.installation`), where the table exists.
    pub installation: Option<String>,
    /// Every applied migration, by version.
    pub migrations: Vec<Migration>,
    /// The extensions of the database, which a restore must be able to make.
    pub extensions: Vec<Extension>,
    /// The session settings the tables' rows were read under.
    pub session: BTreeMap<String, String>,
    /// Every table of the schema `public` whose rows the dump holds, by name.
    pub tables: Vec<Table>,
    /// The tables whose rows the dump leaves out. Their definitions are in it.
    pub left_out: Vec<String>,
    /// The values of each sealed column, by column.
    pub sealed: Vec<Sealed>,
    pub dump: Dump,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Migration {
    pub version: i64,
    pub description: String,
    /// Its checksum as `_sqlx_migrations` holds it, in hex.
    pub checksum: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Extension {
    pub name: String,
    pub version: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Table {
    pub name: String,
    pub rows: i64,
    /// SHA-256 of its rows as `COPY ... TO STDOUT` gives them in order, in hex. `None`: counted
    /// only, a table without a primary key whose columns cannot all be ordered.
    pub sha256: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Sealed {
    /// `table.column`.
    pub column: String,
    pub values: i64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Dump {
    pub file: String,
    pub bytes: u64,
    /// SHA-256 of the file, in hex.
    pub sha256: String,
}

/// The longest text of a manifest a line shows, in characters.
const SHOWN_MAX: usize = 200;

/// Text a manifest names, or a tool printed, as a line shows it: every control character (an
/// escape sequence's start, a line end) as `?`, and at most [`SHOWN_MAX`] characters. A manifest
/// that is not yet verified, or not verified at all, reaches the terminal and the record only
/// this way.
pub fn shown(text: &str) -> String {
    let mut out: String = text
        .chars()
        .take(SHOWN_MAX)
        .map(|c| if c.is_control() { '?' } else { c })
        .collect();
    if text.chars().nth(SHOWN_MAX).is_some() {
        out.push_str("...");
    }
    out
}

/// What comes between the manifest's last member and its seal, and after the seal.
const SEAL_OPEN: &[u8] = b",\n  \"hmac\": \"";
const SEAL_CLOSE: &[u8] = b"\"\n}\n";

/// The file of `manifest`, sealed with `key`.
pub fn sealed(manifest: &Manifest, key: &CredentialKey) -> Vec<u8> {
    let body = serde_json::to_vec_pretty(manifest).expect("a manifest is JSON");
    let tag = key.seal_manifest(&body);
    // The body ends with its closing brace on a line of its own: the seal goes in before it.
    let open = body
        .strip_suffix(b"\n}")
        .expect("an object ends with its brace");
    let mut file = Vec::with_capacity(body.len() + SEAL_OPEN.len() + 64 + SEAL_CLOSE.len());
    file.extend_from_slice(open);
    file.extend_from_slice(SEAL_OPEN);
    file.extend_from_slice(hex::encode(tag).as_bytes());
    file.extend_from_slice(SEAL_CLOSE);
    file
}

/// A manifest read from its file, its seal not yet checked.
#[derive(Debug, Clone)]
pub struct Opened {
    pub manifest: Manifest,
    /// The bytes the seal covers.
    body: Vec<u8>,
    tag: [u8; 32],
}

impl Opened {
    /// Whether the seal is the one `key` makes for these bytes.
    pub fn verifies(&self, key: &CredentialKey) -> bool {
        key.opens_manifest(&self.body, &self.tag)
    }
}

const NOT_ONE: &str =
    "manifest.json is not a sealed manifest: the file is damaged or not a backup's";

/// The manifest of a file: the seal taken off, the rest read as format 1. `Err` says what the
/// file is not.
pub fn open(file: &[u8]) -> Result<Opened, String> {
    let rest = file.strip_suffix(SEAL_CLOSE).ok_or(NOT_ONE)?;
    let split = rest.len().checked_sub(64).ok_or(NOT_ONE)?;
    let (head, hex_tag) = rest.split_at(split);
    // Lower case only: another case of the same digits would be another file with the same seal.
    if !hex_tag
        .iter()
        .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(b))
    {
        return Err(NOT_ONE.to_string());
    }
    let mut tag = [0u8; 32];
    hex::decode_to_slice(hex_tag, &mut tag).map_err(|_| NOT_ONE)?;
    let head = head.strip_suffix(SEAL_OPEN).ok_or(NOT_ONE)?;
    let mut body = Vec::with_capacity(head.len() + 2);
    body.extend_from_slice(head);
    body.extend_from_slice(b"\n}");
    let format = serde_json::from_slice::<serde_json::Value>(&body)
        .ok()
        .and_then(|v| v.get("format").and_then(serde_json::Value::as_u64));
    match format {
        Some(f) if f == u64::from(FORMAT) => {}
        Some(f) => {
            return Err(format!(
                "The backup's manifest is of format {f}: this program reads format {FORMAT}"
            ));
        }
        None => return Err(NOT_ONE.to_string()),
    }
    let manifest: Manifest = serde_json::from_slice(&body)
        .map_err(|e| format!("manifest.json is damaged: {}", shown(&e.to_string())))?;
    if manifest.dump.file != DUMP {
        return Err(format!(
            "The manifest names the dump {}: a backup's dump is {DUMP}",
            shown(&manifest.dump.file)
        ));
    }
    Ok(Opened {
        manifest,
        body,
        tag,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::Path;

    fn key(byte: &str) -> CredentialKey {
        CredentialKey::load(Path::new("."), Some(byte.repeat(32).as_str()), false).unwrap()
    }

    fn sample() -> Manifest {
        Manifest {
            format: FORMAT,
            program: "singularrd 0.0.0 (build test)".into(),
            taken_at: DateTime::from_timestamp(1_800_000_000, 0).unwrap(),
            server: "18.1".into(),
            installation: Some("00000000-0000-4000-8000-000000000001".into()),
            migrations: vec![Migration {
                version: 0,
                description: "setup lifecycle".into(),
                checksum: "ab".repeat(48),
            }],
            extensions: vec![Extension {
                name: "pg_trgm".into(),
                version: "1.6".into(),
            }],
            session: BTreeMap::from([("TimeZone".into(), "UTC".into())]),
            tables: vec![
                Table {
                    name: "settings".into(),
                    rows: 2,
                    sha256: Some("cd".repeat(32)),
                },
                Table {
                    name: "notes".into(),
                    rows: 1,
                    sha256: None,
                },
            ],
            left_out: vec!["search_state".into()],
            sealed: vec![Sealed {
                column: "plex_connection.sealed_token".into(),
                values: 1,
            }],
            dump: Dump {
                file: DUMP.into(),
                bytes: 4096,
                sha256: "ef".repeat(32),
            },
        }
    }

    #[test]
    fn a_sealed_manifest_opens_as_written_under_its_key_alone() {
        let file = sealed(&sample(), &key("11"));
        let text = std::str::from_utf8(&file).unwrap();
        assert!(text.ends_with("\"\n}\n"), "{text}");
        // The file is JSON, its seal the last member.
        let value: serde_json::Value = serde_json::from_slice(&file).unwrap();
        assert_eq!(value["hmac"].as_str().unwrap().len(), 64);
        assert_eq!(value["tables"][1]["sha256"], serde_json::Value::Null);
        let opened = open(&file).unwrap();
        assert_eq!(opened.manifest, sample());
        assert!(opened.verifies(&key("11")));
        assert!(!opened.verifies(&key("22")));
    }

    #[test]
    fn every_byte_of_the_file_counts() {
        let file = sealed(&sample(), &key("11"));
        for at in 0..file.len() {
            let mut changed = file.clone();
            changed[at] ^= 0x01;
            if let Ok(opened) = open(&changed) {
                assert!(!opened.verifies(&key("11")), "byte {at} changed and sealed");
            }
        }
        // A seal in upper case is another file.
        let text = String::from_utf8(file).unwrap();
        let hmac = serde_json::from_str::<serde_json::Value>(&text).unwrap()["hmac"]
            .as_str()
            .unwrap()
            .to_string();
        let upper = text.replace(&hmac, &hmac.to_uppercase());
        assert!(open(upper.as_bytes()).is_err());
    }

    #[test]
    fn another_format_or_a_member_this_format_lacks_is_refused() {
        let file = String::from_utf8(sealed(&sample(), &key("11")))
            .unwrap()
            .replacen("\"format\": 1", "\"format\": 2", 1);
        assert!(open(file.as_bytes()).unwrap_err().contains("format 2"));
        let extra = String::from_utf8(sealed(&sample(), &key("11")))
            .unwrap()
            .replacen("\"format\": 1,", "\"format\": 1,\n  \"key\": \"00\",", 1);
        assert!(open(extra.as_bytes()).unwrap_err().contains("damaged"));
    }

    /// Review N2: what an unverified manifest names reaches the terminal and the record as
    /// printable text: no escape sequence.
    #[test]
    fn what_a_manifest_names_is_shown_printable() {
        let mut m = sample();
        m.dump.file = "\u{1b}[2J".into();
        let e = open(&sealed(&m, &key("11"))).unwrap_err();
        assert!(!e.contains('\u{1b}'), "{e:?}");
        let extra = String::from_utf8(sealed(&sample(), &key("11")))
            .unwrap()
            .replacen("\"format\": 1,", "\"format\": 1,\n  \"\\u001b[2J\": 0,", 1);
        let e = open(extra.as_bytes()).unwrap_err();
        assert!(!e.contains('\u{1b}'), "{e:?}");
    }
}
