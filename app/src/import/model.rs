//! Imports as stored and as the API shows them.

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use utoipa::ToSchema;

/// The states an import closes in.
pub const CLOSED: [&str; 5] = ["imported", "not_needed", "refused", "failed", "cancelled"];

/// The states of a file placed or past it: placed, then in the media server. A file in one is the
/// library's record of what it placed: its row, its receipt and what Plex showed of it stay as
/// they are, whatever an examination again, a Retry or Use current settings makes of the others
/// (review 2's N6 of #186).
pub const KEPT: [&str; 2] = ["placed", "in_server"];

/// A file placed or past it ([`KEPT`]).
pub fn kept(state: &str) -> bool {
    KEPT.contains(&state)
}

/// One import as stored.
#[derive(Debug, Clone, PartialEq, sqlx::FromRow)]
pub struct ImportRow {
    pub id: i64,
    pub grab_act_id: Option<i64>,
    pub client: String,
    pub download_id: String,
    pub library_id: String,
    pub library_revision: i64,
    pub kind: String,
    pub tmdb_id: i64,
    pub title_id: Option<i64>,
    pub title: String,
    pub year: Option<i32>,
    pub season: Option<i32>,
    pub episodes: Vec<i32>,
    pub edition: Option<String>,
    pub profile: String,
    pub request_id: Option<i64>,
    /// The portal request the grab served, when it served one (#66).
    pub intent_id: Option<i64>,
    pub release: String,
    pub protocol: String,
    pub content_path: Option<String>,
    pub size_bytes: Option<i64>,
    /// The download's save folder as listed when the import was made.
    pub save_path: Option<String>,
    pub state: String,
    pub wait_class: Option<String>,
    pub wait_reason: Option<String>,
    pub waiting_since: Option<DateTime<Utc>>,
    pub revision: i64,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
    pub closed_at: Option<DateTime<Utc>>,
    pub closed_why: Option<String>,
    /// Why its library did not replace the file by itself, when it was to.
    pub replace_problem: Option<String>,
    /// The owner who matched its files by hand.
    pub matched_by: Option<String>,
    /// How its files get into the library, when the owner chose it for this import.
    pub method: Option<String>,
    /// The files of its folder it takes, below its content; none: all of them.
    pub picked: Option<Vec<String>>,
    /// The owner who started it and takes what its files' names say they are.
    pub by_names: Option<String>,
    /// Where the owner's files came from, for names that do not say: `bluray`, `dvd`, `web` or
    /// `tv`.
    pub origin: Option<String>,
}

impl ImportRow {
    /// Not closed.
    pub fn open(&self) -> bool {
        !CLOSED.contains(&self.state.as_str())
    }

    /// A show's import.
    pub fn show(&self) -> bool {
        self.kind == "show"
    }

    /// Files of a folder the owner chose: no download client's.
    pub fn from_folder(&self) -> bool {
        self.protocol == FOLDER
    }

    /// Started by the owner for a download no grab names: nothing of it is placed before the
    /// owner matched its files, or said that their names are right.
    pub fn by_hand(&self) -> bool {
        self.grab_act_id.is_none()
    }
}

/// The client and the protocol of an import of files no download client brought.
pub const FOLDER: &str = "folder";

/// How a file the owner matched by hand says so (`matched_by`).
pub const HAND: &str = "hand";

/// One file of an import as stored.
#[derive(Debug, Clone, PartialEq, sqlx::FromRow)]
pub struct FileRow {
    pub ordinal: i32,
    pub relative: String,
    pub source: String,
    pub size_bytes: Option<i64>,
    pub version: Option<String>,
    pub print: Option<String>,
    /// How many names the file had when read: no part of its version.
    pub links: Option<i32>,
    pub kind: String,
    pub probe: Option<Value>,
    pub season: Option<i32>,
    pub episodes: Vec<i32>,
    pub cut: Option<String>,
    pub cut_label: Option<String>,
    pub matched_by: Option<String>,
    pub decision: Option<Value>,
    pub destination: Option<String>,
    pub convention: Option<Value>,
    pub state: String,
    pub reason: Option<String>,
    /// The owner who takes the file though the quality profile refuses it.
    pub confirmed_by: Option<String>,
    /// The source's content, read once at placement: bytes, SHA-256 and the version it was read
    /// from.
    pub content: Option<Value>,
    /// The placement intent, as the worker takes it.
    pub placement: Option<Value>,
    /// The act of that placement.
    pub act_id: Option<i64>,
    /// The worker's receipt of the installed file.
    pub receipt: Option<Value>,
    /// When the workspace read the installed file back and recorded it.
    pub placed_at: Option<DateTime<Utc>>,
    /// What Plex showed of the placed file: its item, the part and the item's edition title.
    pub plex_item: Option<String>,
    pub plex_part: Option<String>,
    pub plex_edition: Option<String>,
    /// When Plex was read to list the file under its title, episodes and cut.
    pub in_server_at: Option<DateTime<Utc>>,
}

impl FileRow {
    /// A file of the download as listed, before anything is read of it.
    pub fn listed(ordinal: i32, relative: &str, source: &str, kind: &str, size: i64) -> FileRow {
        FileRow {
            ordinal,
            relative: relative.to_string(),
            source: source.to_string(),
            size_bytes: Some(size),
            version: None,
            print: None,
            links: None,
            kind: kind.to_string(),
            probe: None,
            season: None,
            episodes: Vec::new(),
            cut: None,
            cut_label: None,
            matched_by: None,
            decision: None,
            destination: None,
            convention: None,
            state: "listed".to_string(),
            reason: None,
            confirmed_by: None,
            content: None,
            placement: None,
            act_id: None,
            receipt: None,
            placed_at: None,
            plex_item: None,
            plex_part: None,
            plex_edition: None,
            in_server_at: None,
        }
    }

    /// The file's name: the last part of its path.
    pub fn name(&self) -> &str {
        self.relative.rsplit('/').next().unwrap_or(&self.relative)
    }

    /// What its probe read.
    pub fn probed(&self) -> Option<Probed> {
        self.probe
            .clone()
            .and_then(|v| serde_json::from_value(v).ok())
    }

    /// Its decision.
    pub fn decided(&self) -> Option<Decided> {
        self.decision
            .clone()
            .and_then(|v| serde_json::from_value(v).ok())
    }

    /// Where its name came from.
    pub fn named(&self) -> Option<Named> {
        self.convention
            .clone()
            .and_then(|v| serde_json::from_value(v).ok())
    }

    /// A file to import: a video the steps carry on, whatever step it stands at.
    pub fn to_import(&self) -> bool {
        self.kind == "video" && !matches!(self.state.as_str(), "skipped" | "refused")
    }

    /// The owner said what it is.
    pub fn by_hand(&self) -> bool {
        self.matched_by.as_deref() == Some(HAND)
    }

    /// A video the examination read in full: one the owner may match by hand.
    pub fn readable(&self) -> bool {
        self.kind == "video"
            && self.version.is_some()
            && self.print.is_some()
            && self.probe.is_some()
            && !kept(&self.state)
    }

    /// Set aside as no file to import, with why.
    pub fn skip(&mut self, why: &str) {
        self.state = "skipped".to_string();
        self.reason = Some(why.to_string());
    }

    /// Refused, with why: never placed.
    pub fn refuse(&mut self, why: &str) {
        self.state = "refused".to_string();
        self.reason = Some(why.to_string());
    }
}

/// What a probe of a video read, in the words the managers use for a file's media.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct Probed {
    /// The running time in seconds: the container's, else the picture's.
    pub seconds: Option<f64>,
    pub width: Option<u32>,
    pub height: Option<u32>,
    /// `HEVC`, `AVC`, `AV1`.
    pub video_codec: Option<String>,
    /// `DV HDR10`, `HDR10`, `HLG`; empty for SDR.
    pub dynamic_range: Option<String>,
    /// `EAC3 Atmos`, `TrueHD Atmos`, `DTS-HD MA`, `AAC`.
    pub audio_codec: Option<String>,
    /// `5.1`.
    pub audio_channels: Option<f64>,
    /// The audio tracks' languages as the file tags them: `eng`.
    #[serde(default)]
    pub languages: Vec<String>,
}

/// A part of a decision's score.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct ScorePart {
    pub label: String,
    pub points: i32,
    /// False: the rule read a fact nobody stated, and its points do not count.
    pub counted: bool,
}

/// A reason of a decision, in words.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct ReasonWords {
    pub code: String,
    pub label: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub detail: Option<String>,
}

/// The current file a replacement names, as the decision read it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct Replaced {
    pub path: String,
    pub size: i64,
    pub version: String,
    pub print: String,
}

/// The running times of a file and of the library's own it would replace, in seconds.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct Lengths {
    pub file: i64,
    pub held: i64,
}

/// The decision on one file of an import.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct Decided {
    /// `no_file`, `edition_not_held`, `better_quality`, `better_score`, `held_outside`,
    /// `not_better`, `cutoff_met`, `lower_quality`, `protected`, or a refusal's code.
    pub outcome: String,
    /// The outcome in words: `No file held`, `Not an upgrade`.
    pub label: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub detail: Option<String>,
    /// Taken by the profile over the current file.
    pub accepted: bool,
    pub score: Option<i32>,
    pub quality: Option<String>,
    /// The quality profile, by its id.
    pub lane: Option<String>,
    /// The name the decision read: the file's, or the release's where the file's names no
    /// quality.
    pub name: String,
    #[serde(default)]
    pub parts: Vec<ScorePart>,
    #[serde(default)]
    pub reasons: Vec<ReasonWords>,
    /// The policy's hash and the fingerprint of the files the library held.
    pub policy: String,
    pub held: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub replaced: Option<Replaced>,
    /// The two running times, where they say that the replacement is of another cut.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub lengths: Option<Lengths>,
    /// The library holds no file in its place: no file of the episode, or of the cut.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub vacant: bool,
}

/// Where a file would go and what its name was rendered from.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Named {
    /// The destination's root, and the folders below it: the title's folder, a season's.
    pub root: String,
    pub folders: Vec<String>,
    pub file: String,
    /// The title's folder was there already.
    pub held_folder: bool,
    /// The convention: its kind (`movieFile`), template and revision.
    pub kind: String,
    pub template: String,
    pub rev: u32,
    /// The facts the name was rendered from.
    pub facts: Value,
}

/// The library an import is for, as it stands.
#[derive(Debug, Clone, PartialEq, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct ImportLibrary {
    pub id: String,
    pub name: String,
    /// The revision the import goes by: the grab's, or the current one the owner chose.
    pub revision: i64,
    /// The library's revision now.
    pub current: Option<i64>,
    pub archived: bool,
    /// The library is Native now.
    pub native: bool,
    /// The kind of media server the library is on: `plex`, `jellyfin`, `emby`.
    pub server: Option<String>,
}

/// One file of an import as the API shows it.
#[derive(Debug, Clone, PartialEq, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct ImportFileView {
    pub ordinal: i32,
    /// The file's name, in full.
    pub name: String,
    /// Below the download's content.
    pub relative: String,
    /// The path as the workspace sees it.
    pub source: String,
    pub size: Option<i64>,
    /// `video`, `sample`, `extra`, `subtitle`, `archive`, `disc`, `executable`, `incomplete`,
    /// `other`, `link`, `special`.
    pub kind: String,
    /// `listed`, `examined`, `matched`, `unmatched`, `decided`, `named`, `placing`, `placed`,
    /// `skipped`, `not_needed`, `refused`.
    pub state: String,
    pub reason: Option<String>,
    /// Its reason to wait needs nothing of the owner: an upgrade held, a protected file.
    pub expected: bool,
    pub season: Option<i32>,
    pub episodes: Vec<i32>,
    /// The cut, in words.
    pub edition: Option<String>,
    /// `id`, `name` or `release`: what identified the title; `hand`: the owner.
    pub matched_by: Option<String>,
    /// The owner takes it though the quality profile refuses it.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub confirmed: bool,
    pub decision: Option<Decided>,
    /// The name the file would have in the library, in full.
    pub target: Option<String>,
    /// Where it would go, in full.
    pub destination: Option<String>,
    pub probe: Option<Probed>,
    /// How the placement worker puts it there: `Copy` (a clone where the filesystem can),
    /// `Hard link`, `Symbolic link`, `Move` or, for a better file, `Replace`.
    pub mode: Option<String>,
    /// It was moved, and its source is still where it was: it could not be removed.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub left: bool,
    /// Its placement in words: `Placing`, `Placed`, `In Plex` (or the server's name), or why the
    /// installed file was not recorded.
    pub result: Option<String>,
    /// The worker's receipt of the installed file.
    pub receipt: Option<ImportReceipt>,
    /// The owner's recovery journal directory. A placement can be pending
    /// or refused even when it has a journal ID.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub recovery_folder: Option<String>,
    pub placed_at: Option<DateTime<Utc>>,
    /// The edition title Plex shows for the file, once Plex lists it.
    pub plex_edition: Option<String>,
    /// When Plex was read to list the file under its title, episodes and cut.
    pub in_server_at: Option<DateTime<Utc>>,
}

/// The placement worker's receipt of an installed file.
#[derive(Debug, Clone, PartialEq, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct ImportReceipt {
    /// The placement's id, as the worker's journal names it.
    pub id: String,
    /// The installed file, in full.
    pub path: String,
    pub bytes: u64,
    /// The SHA-256 the worker verified before installing.
    pub sha256: String,
}

impl ImportReceipt {
    fn of(v: &Value) -> Option<ImportReceipt> {
        Some(ImportReceipt {
            id: v["id"].as_str()?.to_string(),
            path: v["path"].as_str()?.to_string(),
            bytes: v["output"]["bytes"].as_u64()?,
            sha256: v["output"]["sha256"].as_str()?.to_string(),
        })
    }
}

/// One import as the API shows it.
#[derive(Debug, Clone, PartialEq, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct ImportView {
    pub id: i64,
    /// Compare this revision when retrying or canceling from the inspector.
    pub revision: i64,
    /// `found`, `examined`, `unmatched`, `matched`, `decided`, `named`, `placing`, `placed`;
    /// closed: `imported`, `not_needed`, `refused`, `failed`, `cancelled`.
    pub state: String,
    /// The state in words: `Importing`, `Waiting`, `Declined` (the library holds as good),
    /// `Refused`, `Failed`, `Canceled`, `Imported`.
    pub status: String,
    /// Why it waits, or why it closed.
    pub reason: Option<String>,
    /// What it waits for, as a stable code: `no_placement_worker`, `library_archived`.
    pub wait: Option<String>,
    /// It waits for nothing the owner can do (the stop of this part, a download its client
    /// finishes, an upgrade held): Activity reads it as Waiting, not as needing attention.
    pub expected: bool,
    /// Why the library did not replace the file by itself, while the import waits for that.
    pub not_replaced: Option<String>,
    pub since: Option<DateTime<Utc>>,
    /// `movie` or `show`.
    pub kind: String,
    pub title: String,
    pub year: Option<i32>,
    pub tmdb_id: i64,
    pub title_id: Option<i64>,
    pub season: Option<i32>,
    pub episodes: Vec<i32>,
    /// The cut the grab asked for.
    pub edition: Option<String>,
    pub profile: String,
    pub library: ImportLibrary,
    /// Started by the owner: no grab names the download.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub by_hand: bool,
    /// Files of a folder the owner chose: no download client brought them.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub from_folder: bool,
    /// The download client, by integration id, and the download's id there. For the files of a
    /// folder: `folder` and the first file.
    pub client: String,
    pub download_id: String,
    pub release: String,
    /// The download's file or folder, or the folder the files are in.
    pub content_path: Option<String>,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
    pub closed_at: Option<DateTime<Utc>>,
    pub files: Vec<ImportFileView>,
    /// The text subtitles of its download: each written beside its video, or left out with why.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub subtitles: Vec<super::subtitles::LibrarySubtitle>,
    /// What the owner can do now: `match`, `retry`, `cancel`, `use-current`. None of them once a
    /// file is placed; only `retry`, a look now, while one is placing.
    pub actions: Vec<String>,
}

/// The state of an import in words.
pub fn status(row: &ImportRow) -> &'static str {
    match row.state.as_str() {
        "imported" => "Imported",
        "not_needed" => "Declined",
        "refused" => "Refused",
        "failed" => "Failed",
        "cancelled" => "Canceled",
        "unmatched" => "Waiting",
        _ if row.wait_reason.is_some() => "Waiting",
        _ => "Importing",
    }
}

/// What the owner can do with an import now. Use current settings is offered while the library,
/// changed since, is Native and not archived. Once a placement is asked, the import goes on to
/// its end: Retry only looks again while it is placing, and a placed file is the library's. An
/// import that waits for Plex offers Scan again and Check again.
pub fn actions(row: &ImportRow, library: &ImportLibrary) -> Vec<String> {
    let mut out = Vec::new();
    if super::server::waits_for_plex(row) {
        out.push("scan".to_string());
        out.push("check".to_string());
    }
    if !matches!(row.state.as_str(), "imported" | "placed") {
        out.push("retry".to_string());
    }
    if row.open() && !placing(row) {
        out.push("cancel".to_string());
        if !library.archived
            && library.native
            && library.current.is_some_and(|c| c != row.library_revision)
        {
            out.push("use-current".to_string());
        }
    }
    out
}

/// A placement of the import is asked or done: it is `placing` or `placed`.
pub fn placing(row: &ImportRow) -> bool {
    matches!(row.state.as_str(), "placing" | "placed")
}

impl ImportFileView {
    /// Attach private placement evidence only to the owner's individual read.
    pub(crate) fn recovery(&mut self, file: &FileRow) {
        if self.mode.as_deref() != Some("Replace")
            || self.ordinal != file.ordinal
            || self.source != file.source
            || self.destination != file.destination
            || self.state != file.state
        {
            return;
        }
        let Some(p) = file
            .placement
            .as_ref()
            .filter(|p| p["expected"].is_object())
        else {
            return;
        };
        let (Some(id), Some(named)) = (
            p["id"].as_str().and_then(|s| s.parse::<uuid::Uuid>().ok()),
            file.named(),
        ) else {
            return;
        };
        self.recovery_folder = Some(format!(
            "{}/.singularr-recovery/{id}",
            named.root.trim_end_matches('/')
        ));
        self.receipt = file.receipt.as_ref().and_then(ImportReceipt::of);
    }

    /// `server`: the kind of media server its library is on.
    pub fn of(f: &FileRow, server: Option<&str>) -> ImportFileView {
        let named = f.named();
        ImportFileView {
            ordinal: f.ordinal,
            name: f.name().to_string(),
            relative: f.relative.clone(),
            source: f.source.clone(),
            size: f.size_bytes,
            kind: f.kind.clone(),
            state: f.state.clone(),
            reason: f.reason.clone(),
            expected: f
                .reason
                .as_deref()
                .is_some_and(|r| f.state == "decided" && super::expected(super::class_of(r))),
            season: f.season,
            episodes: f.episodes.clone(),
            edition: f.cut_label.clone(),
            matched_by: f.matched_by.clone(),
            confirmed: f.confirmed_by.is_some(),
            decision: f.decided(),
            target: named.map(|n| n.file),
            destination: f.destination.clone(),
            probe: f.probed(),
            mode: f.placement.as_ref().map(|p| {
                if p["expected"].is_object() {
                    "Replace".to_string()
                } else {
                    super::place::method_words(super::place::method_of(f)).to_string()
                }
            }),
            left: f.receipt.as_ref().is_some_and(|r| r["left"] == true),
            result: match f.state.as_str() {
                "placing" => Some(f.reason.clone().unwrap_or_else(|| "Placing".to_string())),
                "placed" => Some("Placed".to_string()),
                "in_server" => Some(super::server::words_of(server).shown.to_string()),
                _ => None,
            },
            recovery_folder: None,
            receipt: if f
                .placement
                .as_ref()
                .is_some_and(|p| p["expected"].is_object())
            {
                None
            } else {
                f.receipt.as_ref().and_then(ImportReceipt::of)
            },
            placed_at: f.placed_at,
            plex_edition: f.plex_edition.clone(),
            in_server_at: f.in_server_at,
        }
    }
}

impl ImportView {
    pub fn of(row: &ImportRow, files: &[FileRow], library: ImportLibrary) -> ImportView {
        let closed = !row.open();
        ImportView {
            id: row.id,
            revision: row.revision,
            state: row.state.clone(),
            status: status(row).to_string(),
            reason: if closed {
                row.closed_why.clone()
            } else {
                row.wait_reason.clone()
            },
            wait: row.wait_class.clone().filter(|_| !closed),
            expected: !closed && row.wait_class.as_deref().is_some_and(super::expected),
            not_replaced: row
                .replace_problem
                .clone()
                .filter(|_| !closed && super::replaces(row.wait_class.as_deref())),
            since: if closed {
                row.closed_at
            } else {
                row.waiting_since
            },
            kind: row.kind.clone(),
            title: row.title.clone(),
            year: row.year,
            tmdb_id: row.tmdb_id,
            title_id: row.title_id,
            season: row.season,
            episodes: row.episodes.clone(),
            edition: row.edition.clone(),
            profile: row.profile.clone(),
            by_hand: row.by_hand(),
            from_folder: row.from_folder(),
            actions: {
                let mut out = actions(row, &library);
                if super::manual::matchable(row, files) {
                    out.insert(0, "match".to_string());
                }
                out
            },
            files: files
                .iter()
                .map(|f| ImportFileView::of(f, library.server.as_deref()))
                .collect(),
            library,
            client: row.client.clone(),
            download_id: row.download_id.clone(),
            release: row.release.clone(),
            content_path: row.content_path.clone(),
            created_at: row.created_at,
            updated_at: row.updated_at,
            closed_at: row.closed_at,
            subtitles: Vec::new(),
        }
    }
}

/// The filters of `GET /api/v1/imports`.
#[derive(Debug, Clone, Default, Deserialize, utoipa::IntoParams)]
#[into_params(parameter_in = Query)]
pub struct ImportQuery {
    /// One state: `found`, `named`, `refused`, ...
    pub state: Option<String>,
    /// `true`: open imports alone; `false`: closed ones alone.
    pub open: Option<bool>,
    /// A library, by its id.
    pub library: Option<String>,
    /// What brought the files: a download client, by integration id, or `folder`.
    pub client: Option<String>,
    pub page: Option<u32>,
    pub per_page: Option<u32>,
}
