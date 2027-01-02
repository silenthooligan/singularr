//! The files a media server holds for the sections Native libraries stand for (GitHub #20, "Read
//! the files Plex holds"). The server pass reads each part of every movie and episode of such a
//! section, in the listings it already asks for (the episodes in one more, `type=4`), and keeps
//! each as a copy of the section's library: engine the server, file id Plex's part id, title id
//! the movie's or the show's key (Jellyfin's ids as numbers, `engines::jellyfin::item_number`). The wanted state, the searches, the requests and the title page
//! read a held file there (`copies` of the section, `acquire::wanted::holding`).
//!
//! Plex's listing is the truth: a file it no longer lists leaves at the next pass whose listing
//! answered; a listing that failed, or that listed no file at all, changes nothing. A file a
//! Native import placed and Plex lists (its read-back recorded Plex's part) is that one copy,
//! named by the import's release. Only sections a Native library stands for, whichever the
//! workspace default is: the files of every other section come from its manager. A library handed
//! back to a manager loses the server's files at the next pass. While a manager still lists the
//! same files, the totals count each once (`counted_copies`).

use super::file_releases::{self, Released};
use super::ingest::{self, Assess, EngineRef, FileFacts, TitleContext};
use super::model::TitleKind;
use super::store::{self, CopyWrite};
use crate::core::model::SINGULARR;
use crate::engines::ServerFile;
use crate::engines::jellyfin::item_number;
use crate::releases::assess::file_name;
use serde::Serialize;
use serde_json::{Map, Value, json};
use singularr_core::edition::by_hand;
use sqlx::{PgConnection, PgPool};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::Arc;

/// A section of the server that a Native library stands for, as a pass read it.
#[derive(Debug, Clone, PartialEq)]
pub struct SectionFiles {
    /// The section's library (`plex-1`).
    pub library: String,
    pub kind: TitleKind,
    /// The Native library's quality profile: the lane its files are assessed in, but for a title
    /// with a profile of its own.
    pub lane: Option<String>,
    /// The positive episode count Plex reported for each show by its rating key.
    pub episode_counts: Vec<(String, i64)>,
    /// Every file the section's listings named; `None` when they could not be read.
    pub files: Option<Vec<ServerFile>>,
}

/// What a pass did with the files: read, added, changed and removed, and the sections whose
/// files could not be read (kept as they were).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize)]
pub struct FilesReport {
    pub read: usize,
    pub added: usize,
    pub changed: usize,
    pub removed: usize,
    pub unread_sections: usize,
}

/// A Native library that stands for a section of this server: its section by the server's
/// machine, key and kind, and its quality profile.
#[derive(Debug, Clone, PartialEq, Eq, sqlx::FromRow)]
pub struct NativeSource {
    pub machine: Option<String>,
    pub section: Option<String>,
    pub kind: Option<String>,
    pub library_kind: Option<String>,
    pub profile: Option<String>,
}

impl NativeSource {
    /// Whether it stands for this section (`kind` as the pass writes it: `movie`, `show`), as
    /// `defined_plex_sections` links them.
    pub fn stands_for(&self, machine: Option<&str>, section: &str, kind: &str) -> bool {
        machine.is_some_and(|m| !m.is_empty() && self.machine.as_deref() == Some(m))
            && self.section.as_deref() == Some(section)
            && self.kind.as_deref() == Some(kind)
            && self.library_kind.as_deref() == Some(kind)
    }
}

/// A library Singularr reads itself, in the words of a query over `defined_libraries`.
const READ_HERE: &str = "EXISTS (SELECT FROM libraries o
    WHERE o.id = defined_libraries.id AND o.integration = 'singularr')";

/// The sections of this server whose libraries Singularr reads itself: their files are not taken
/// from the server, and its items bring in no titles.
pub async fn read_here(
    conn: impl sqlx::PgExecutor<'_>,
    server: &str,
) -> Result<HashSet<String>, sqlx::Error> {
    let ids: Vec<String> = sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
        "SELECT s.library FROM linked_server_sections s JOIN defined_libraries USING (id)
         WHERE s.source = $1 AND definition->'choices'->>'mode' = 'native' AND {READ_HERE}"
    )))
    .bind(server)
    .fetch_all(conn)
    .await?;
    Ok(ids.into_iter().collect())
}

/// The Native libraries, not archived, that stand for a section of the server `server` and whose
/// files are read there.
pub async fn native_sources(pool: &PgPool, server: &str) -> Result<Vec<NativeSource>, sqlx::Error> {
    sqlx::query_as(sqlx::AssertSqlSafe(format!(
        "SELECT definition->'plexSource'->>'machine' AS machine,
                definition->'plexSource'->>'section' AS section,
                definition->'plexSource'->>'kind' AS kind,
                definition->>'kind' AS library_kind,
                definition->'choices'->>'profile' AS profile
         FROM defined_libraries
         WHERE NOT archived AND definition->'choices'->>'mode' = 'native'
           AND definition->'plexSource'->>'source' = $1 AND NOT {READ_HERE}"
    )))
    .bind(server)
    .fetch_all(pool)
    .await
}

/// The audio codec in the words the policy and the pages read (`DTS-HD MA`, `truehd Atmos`): Plex
/// writes DTS as `dca`, Jellyfin and Emby as `dts`, and each tells its kinds apart by profile.
fn audio_name(codec: Option<&str>, profile: Option<&str>) -> Option<String> {
    let codec = codec?.trim();
    let profile = profile.unwrap_or("").trim().to_ascii_lowercase();
    if codec.eq_ignore_ascii_case("dca") || codec.eq_ignore_ascii_case("dts") {
        return Some(
            match profile.as_str() {
                p if p.contains(":x") || p == "x" => "DTS-X",
                p if p == "ma" || p.contains("hd ma") => "DTS-HD MA",
                p if p == "hra" || p.contains("hd hra") => "DTS-HD HRA",
                _ => "DTS",
            }
            .to_string(),
        );
    }
    if codec.is_empty() {
        return None;
    }
    Some(if profile.contains("atmos") {
        format!("{codec} Atmos")
    } else {
        codec.to_string()
    })
}

/// A language as a listing names it, in the managers' words: the servers write a code of three
/// letters (`eng`), a file one of two or three, with a region or without (`pt-br`), and Plex a name
/// where it has no code. A code that names no language gives none.
pub(crate) fn language_name(language: &str) -> Option<String> {
    use singularr_core::flow::languages::{common_name, is_code, terminology};
    let language = language.trim();
    let lower = language.to_ascii_lowercase();
    if lower == "pt-br" {
        return Some("Portuguese (Brazil)".to_string());
    }
    let code = match lower.split_once('-') {
        Some((code, _)) if (2..=3).contains(&code.len()) => code,
        _ => lower.as_str(),
    };
    match common_name(terminology(code).unwrap_or(code)) {
        Some(name) => Some(name.to_string()),
        None if language.is_empty() || is_code(code) => None,
        None => Some(language.to_string()),
    }
}

fn languages(listed: &[String]) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for name in listed.iter().filter_map(|l| language_name(l)) {
        if !out.contains(&name) {
            out.push(name);
        }
    }
    out
}

/// Channels a file counts without naming their layout, as a release names them: six are 5.1.
fn counted(channels: i32) -> Value {
    match channels {
        8 => json!(7.1),
        7 => json!(6.1),
        6 => json!(5.1),
        n => json!(n),
    }
}

/// What the server read of a file, under the keys of a manager's probe (`policy::media_from_arr`
/// and the title page read these): the codecs, the depth and the range, the channels, the frame
/// size, the container, the run time and the languages, each where the server gives it.
pub fn media_info(f: &ServerFile) -> Option<Value> {
    let mut m = Map::new();
    let mut put = |key: &str, value: Option<Value>| {
        if let Some(v) = value {
            m.insert(key.to_string(), v);
        }
    };
    put("videoCodec", f.video_codec.clone().map(Value::from));
    put(
        "audioCodec",
        audio_name(f.audio_codec.as_deref(), f.audio_profile.as_deref()).map(Value::from),
    );
    put("videoBitDepth", f.bit_depth.map(Value::from));
    if let Some(range) = &f.range {
        put(
            "videoDynamicRange",
            Some(if range.is_empty() { "" } else { "HDR" }.into()),
        );
        let kind = if range == "HDR" { "" } else { range };
        put("videoDynamicRangeType", Some(kind.into()));
    }
    let layout = f.audio_layout.as_ref().and_then(|l| l.parse::<f64>().ok());
    put(
        "audioChannels",
        layout
            .map(Value::from)
            .or_else(|| f.audio_channels.map(counted)),
    );
    put(
        "resolution",
        f.width
            .zip(f.height)
            .map(|(w, h)| Value::from(format!("{w}x{h}"))),
    );
    put("container", f.container.clone().map(Value::from));
    put("bitrate", f.bitrate.map(Value::from));
    put(
        "runTime",
        f.duration_ms.map(|ms| {
            let s = ms / 1000;
            Value::from(format!("{}:{:02}:{:02}", s / 3600, (s / 60) % 60, s % 60))
        }),
    );
    put(
        "audioLanguages",
        Some(languages(&f.audio_languages))
            .filter(|l| !l.is_empty())
            .map(|l| Value::from(l.join("/"))),
    );
    put(
        "mainAudioLanguages",
        f.main_audio_languages
            .as_ref()
            .map(|l| Value::from(languages(l).join("/"))),
    );
    put(
        "mainAudio",
        f.main_audio.as_ref().map(|all| {
            all.iter()
                .filter_map(|(codec, profile)| audio_name(Some(codec), profile.as_deref()))
                .collect()
        }),
    );
    put("unmarkedForced", f.unmarked_forced.map(Value::from));
    put(
        "defaultAudioLanguage",
        f.default_audio_language
            .as_deref()
            .and_then(language_name)
            .map(Value::from),
    );
    put(
        "subtitles",
        Some(languages(&f.subtitle_languages))
            .filter(|l| !l.is_empty())
            .map(|l| Value::from(l.join("/"))),
    );
    put(
        "subtitleTracks",
        f.subtitle_tracks.as_ref().map(|tracks| {
            let mut tracks = tracks.clone();
            for t in &mut tracks {
                t.language = t.language.as_deref().and_then(language_name);
            }
            json!(tracks)
        }),
    );
    (!m.is_empty()).then_some(Value::Object(m))
}

/// The titles a pass matched in a section, by the server's key: the title and its original
/// language.
type Titles = HashMap<String, (i64, Option<String>, Option<i64>)>;

/// The files a section holds, by the server's part id: the title and the facts' hash.
type Held = HashMap<i64, (i64, i64, String)>;

/// A file a Native import placed and Plex lists: the import's release and the file's path in
/// the download.
struct Imported {
    kind: String,
    release: String,
    relative: String,
}

/// A file as the catalog assesses it, with what is known of its release. A placed file is named by
/// its import (the release of a movie, the file's own name in the download for an episode), one a
/// manager imported as that manager recorded it. Plex's edition title comes before a manager's.
pub fn file_facts(f: &ServerFile, released: Released) -> FileFacts {
    FileFacts {
        indexer_flags: None,
        engine_file_id: f.id,
        season_number: f.season,
        episode_numbers: f.episodes.clone(),
        episode_name: None,
        relative_path: f.path.clone(),
        scene_name: released.scene_name,
        original_path: released.original_path,
        size_bytes: f.size.unwrap_or(0),
        date_added: f.added,
        arr_quality: released.quality,
        arr_group: released.release_group,
        arr_edition: f.edition.clone().or(released.edition),
        arr_proper: released.proper,
        arr_repack: released.repack,
        arr_custom_formats: Vec::new(),
        arr_score: None,
        languages: languages(&f.audio_languages),
        recorded_languages: released.languages,
        media_info: media_info(f),
    }
}

/// Write the files of the sections Native libraries stand for, inside the pass's transaction.
/// `sections` holds every such section of the server, read or not: a file of this server in any
/// other library leaves. A section read lists every file it keeps; a file of a title the pass did
/// not match is not kept.
pub async fn write_server_files(
    conn: &mut PgConnection,
    server: &str,
    mut sections: Vec<SectionFiles>,
    assess: &Arc<dyn Assess>,
) -> Result<FilesReport, sqlx::Error> {
    let mut report = FilesReport::default();
    // A library whose first reading ended while the server was asked is Singularr's to list.
    let here = read_here(&mut *conn, server).await?;
    sections.retain(|s| !here.contains(&s.library));
    file_releases::forget(&mut *conn).await?;
    let libraries: Vec<String> = sections.iter().map(|s| s.library.clone()).collect();
    let mut touched: HashSet<i64> = HashSet::new();
    // The files of libraries no Native library stands for any more.
    let gone: Vec<(i64, String)> = sqlx::query_as(
        "DELETE FROM copies c WHERE c.engine = $1 AND NOT (c.library_id = ANY($2))
         RETURNING c.title_id, COALESCE((SELECT kind FROM titles WHERE id = c.title_id), '')",
    )
    .bind(server)
    .bind(&libraries)
    .fetch_all(&mut *conn)
    .await?;
    report.removed += gone.len();
    touched.extend(gone.iter().filter(|(_, k)| k == "movie").map(|(id, _)| *id));
    if sections.is_empty() {
        refresh(conn, assess, &touched).await?;
        return Ok(report);
    }
    // A part number can be reused by a different machine or title. Match against
    // the library revision that actually received this import, even after a rebind.
    let placed = if server == SINGULARR {
        "SELECT DISTINCT ON (o.library_id, t.id, o.id)
                o.library_id, t.id, o.id::text, i.kind, i.release, f.relative
         FROM native_import_files f
         JOIN native_imports i ON i.id = f.import_id
         JOIN library_files o ON o.library_id = i.library_id AND o.path = f.destination
         JOIN titles t ON t.kind = i.kind AND t.tmdb_id = i.tmdb_id
         WHERE $1 = 'singularr'
         ORDER BY o.library_id, t.id, o.id, i.id DESC"
    } else {
        "SELECT DISTINCT ON (l.id, t.id, f.plex_part)
                l.id, t.id, f.plex_part, i.kind, i.release, f.relative
         FROM native_import_files f
         JOIN native_imports i ON i.id = f.import_id
         JOIN defined_library_revisions d
           ON d.library_id = i.library_id AND d.revision = i.library_revision
         JOIN libraries l ON l.integration = $1
           AND l.machine_id = d.definition->'plexSource'->>'machine'
           AND l.section_key = d.definition->'plexSource'->>'section'
           AND l.kind = d.definition->'plexSource'->>'kind' AND l.kind = i.kind
         JOIN titles t ON t.kind = i.kind AND t.tmdb_id = i.tmdb_id
         WHERE f.plex_part IS NOT NULL AND f.plex_item IS DISTINCT FROM 'singularr'
           AND d.definition->'plexSource'->>'source' = $1
         ORDER BY l.id, t.id, f.plex_part, i.id DESC"
    };
    let imported: HashMap<(String, i64, String), Imported> =
        sqlx::query_as::<_, (String, i64, String, String, String, String)>(placed)
            .bind(server)
            .fetch_all(&mut *conn)
            .await?
            .into_iter()
            .map(|(library, title, part, kind, release, relative)| {
                (
                    (library, title, part),
                    Imported {
                        kind,
                        release,
                        relative,
                    },
                )
            })
            .collect();
    // First every section's files Plex no longer lists leave, then the files it lists are
    // written: a file Plex moved from one section to another is the other's at once.
    let mut read: Vec<(SectionFiles, Titles, Held)> = Vec::new();
    for mut section in sections {
        let Some(files) = section.files.as_ref() else {
            report.unread_sections += 1;
            continue;
        };
        let named = files.len();
        report.read += named;
        // The titles the pass matched in this section, by the server's key.
        let titles: Titles = sqlx::query_as::<_, (String, i64, Option<String>, Option<i64>)>(
            "SELECT ts.rating_key, ts.title_id, t.original_language,
                    CASE WHEN t.kind = 'movie' THEN t.tmdb_id END
             FROM title_server ts JOIN titles t ON t.id = ts.title_id AND t.kind = $3
             WHERE ts.server = $1 AND ts.library_id = $2",
        )
        .bind(server)
        .bind(&section.library)
        .bind(section.kind.as_str())
        .fetch_all(&mut *conn)
        .await?
        .into_iter()
        .map(|(key, id, language, movie)| (key, (id, language, movie)))
        .collect();
        // A file of a title the pass did not match is not kept.
        let mut files = section.files.take().unwrap_or_default();
        files.retain(|f| titles.contains_key(&f.item_key));
        // A server's listing that named no file at all removes nothing. Singularr's own reading
        // has told an empty folder from one that is not there.
        if named > 0 || server == SINGULARR {
            let listed: Vec<i64> = files.iter().map(|f| f.id).collect();
            let dropped: Vec<i64> = sqlx::query_scalar(
                "DELETE FROM copies WHERE engine = $1 AND library_id = $2
                   AND NOT (engine_file_id = ANY($3))
                 RETURNING title_id",
            )
            .bind(server)
            .bind(&section.library)
            .bind(&listed)
            .fetch_all(&mut *conn)
            .await?;
            report.removed += dropped.len();
            if section.kind == TitleKind::Movie {
                touched.extend(dropped);
            }
        }
        // A listed part may be offline. Keep the readable ids from this
        // pass separate from the copies retained for catalog comparisons.
        if !files.is_empty() {
            let (keys, parts): (Vec<_>, Vec<_>) = files
                .iter()
                .filter(|f| f.readable)
                .map(|f| (f.item_key.clone(), f.id))
                .unzip();
            sqlx::query(
                "UPDATE title_server t SET
                      readable_movie_parts = CASE WHEN $5='movie' THEN f.parts END,
                      readable_episode_parts = CASE WHEN $5='show' THEN f.parts END
                 FROM (SELECT key, array_agg(part) AS parts
                       FROM unnest($3::text[], $4::bigint[]) AS listed(key, part)
                       GROUP BY key) f
                 WHERE t.server=$1 AND t.library_id=$2 AND t.rating_key=f.key",
            )
            .bind(server)
            .bind(&section.library)
            .bind(keys)
            .bind(parts)
            .bind(section.kind.as_str())
            .execute(&mut *conn)
            .await?;
        }
        // Each refreshed title starts without coverage. Only a nonempty
        // episode listing from this same pass can supply it. Check the
        // distinct readable episodes against the count when using it.
        if !files.is_empty() && !section.episode_counts.is_empty() {
            let (keys, counts): (Vec<_>, Vec<_>) = section.episode_counts.drain(..).unzip();
            sqlx::query(
                "UPDATE title_server t SET listed_episodes = e.episodes
                 FROM unnest($3::text[], $4::bigint[]) AS e(key, episodes)
                 WHERE t.server=$1 AND t.library_id=$2 AND t.rating_key=e.key",
            )
            .bind(server)
            .bind(&section.library)
            .bind(keys)
            .bind(counts)
            .execute(&mut *conn)
            .await?;
        }
        section.files = Some(files);
        read.push((section, titles, HashMap::new()));
    }
    for (section, _, held) in &mut read {
        *held = sqlx::query_as::<_, (i64, i64, i64, String)>(
            "SELECT engine_file_id, title_id, engine_title_id, facts_hash FROM copies
             WHERE engine = $1 AND library_id = $2",
        )
        .bind(server)
        .bind(&section.library)
        .fetch_all(&mut *conn)
        .await?
        .into_iter()
        .map(|(file, title, item, hash)| (file, (title, item, hash)))
        .collect();
    }
    let stamp = assess.stamp();
    let mut assessed = 0usize;
    for (section, titles, held) in &read {
        let engine = EngineRef {
            id: server.to_string(),
            library: section.library.clone(),
            kind: section.kind,
        };
        let own: HashMap<i64, String> = sqlx::query_as::<_, (i64, String)>(
            "SELECT t.id,p.profile FROM native_title_profiles p
             JOIN defined_plex_sections s ON s.id=p.library_id
             JOIN defined_libraries d ON d.id=p.library_id
              AND d.definition->'choices'->>'mode'='native'
             JOIN titles t ON t.kind=p.kind AND t.tmdb_id=p.tmdb_id
             WHERE s.library=$1 AND p.profile IS NOT NULL",
        )
        .bind(&section.library)
        .fetch_all(&mut *conn)
        .await?
        .into_iter()
        .collect();
        // A movie's editions with a quality profile of their own.
        let mut own_cuts: HashMap<i64, BTreeMap<String, String>> = HashMap::new();
        for (title, key, profile) in sqlx::query_as::<_, (i64, String, String)>(
            "SELECT t.id,e.key,e.profile FROM native_title_editions e
             JOIN defined_plex_sections s ON s.id=e.library_id
             JOIN defined_libraries d ON d.id=e.library_id
              AND d.definition->'choices'->>'mode'='native'
             JOIN titles t ON t.kind='movie' AND t.tmdb_id=e.tmdb_id
             WHERE s.library=$1 AND e.profile IS NOT NULL",
        )
        .bind(&section.library)
        .fetch_all(&mut *conn)
        .await?
        {
            own_cuts.entry(title).or_default().insert(key, profile);
        }
        let tagged: Vec<i64> = titles.values().map(|(id, ..)| *id).collect();
        let tags = super::tags::many(&mut *conn, &tagged).await?;
        let released = file_releases::of_titles(&mut *conn, &tagged).await?;
        for f in section.files.iter().flatten() {
            let Some((title_id, language, movie)) = titles.get(&f.item_key) else {
                continue;
            };
            let title_id = *title_id;
            let kept = released
                .get(&title_id)
                .and_then(|files| files.get(file_name(&f.path)));
            // The edition the owner gave the file stands in for what the file says of itself.
            let given = kept
                .and_then(|r| r.edition_set.as_deref())
                .filter(|_| section.kind == TitleKind::Movie)
                .map(by_hand);
            let released =
                match imported.get(&(section.library.clone(), title_id, f.id.to_string())) {
                    Some(i) if i.kind == "movie" => Released {
                        scene_name: Some(i.release.clone()),
                        ..Released::default()
                    },
                    Some(i) => Released {
                        original_path: Some(i.relative.clone()),
                        ..Released::default()
                    },
                    None => kept.cloned().unwrap_or_default(),
                };
            let facts = file_facts(f, released);
            let mut lane = own
                .get(&title_id)
                .map(String::as_str)
                .or(section.lane.as_deref());
            let mut ctx = TitleContext {
                engine: server,
                lane,
                tags: tags.get(&title_id).map_or(&[], Vec::as_slice),
                original_language: language.as_deref(),
                movie: *movie,
            };
            // A movie's own title inside the file may name the edition.
            let tag = given.as_deref().or(f
                .title_tag
                .as_deref()
                .filter(|_| section.kind == TitleKind::Movie));
            let mut hash = ingest::file_facts_hash(&facts, &ctx);
            if let Some(tag) = tag {
                hash = ingest::hash_json(&(hash, tag));
            }
            let cuts = own_cuts.get(&title_id);
            if let Some(cuts) = cuts {
                hash = ingest::hash_json(&(hash, cuts));
            }
            let before = held.get(&f.id);
            let item = item_number(&f.item_key).unwrap_or(0);
            if before.is_some_and(|(t, key, h)| *t == title_id && *key == item && *h == hash) {
                continue;
            }
            let mut assessment = assess.assess_with_tag(&facts, &ctx, tag);
            if let Some(profile) = cuts.and_then(|c| c.get(&assessment.edition.key)) {
                lane = Some(profile);
                ctx.lane = lane;
                assessment = assess.assess_with_tag(&facts, &ctx, tag);
            }
            assessment.compared_with_nothing();
            assessed += 1;
            if assessed.is_multiple_of(64) {
                tokio::task::yield_now().await;
            }
            store::insert_copy(
                conn,
                &CopyWrite {
                    engine: &engine,
                    title_id,
                    engine_title_id: item,
                    lane,
                    file: &facts,
                    assessment: &assessment,
                    facts_hash: &hash,
                    edition_tag: tag,
                    stamp: &stamp,
                },
            )
            .await?;
            if before.is_some() {
                report.changed += 1;
            } else {
                report.added += 1;
            }
            if section.kind == TitleKind::Movie {
                touched.insert(title_id);
                if let Some((old, _, _)) = before {
                    touched.insert(*old);
                }
            }
        }
    }
    refresh(conn, assess, &touched).await?;
    Ok(report)
}

/// Work the editions of the movies whose files changed out again.
pub(super) async fn refresh(
    conn: &mut PgConnection,
    assess: &Arc<dyn Assess>,
    titles: &HashSet<i64>,
) -> Result<(), sqlx::Error> {
    if titles.is_empty() {
        return Ok(());
    }
    let default_edition = assess.default_edition();
    let mut ids: Vec<i64> = titles.iter().copied().collect();
    ids.sort_unstable();
    for id in ids {
        store::refresh_editions(conn, id, &default_edition).await?;
    }
    Ok(())
}

/// The report as the pass's counts carry it.
pub fn counts(report: &FilesReport) -> Value {
    json!(report)
}

#[cfg(test)]
mod tests {
    use super::*;
    use singularr_sdk::kinds::SubtitleTrack;

    fn file() -> ServerFile {
        ServerFile {
            id: 26051,
            item_key: "1605".into(),
            path:
                "/data/movies/Fixture Second (2001)/Fixture.Second.2001.1080p.WEB-DL.x264-GRP.mkv"
                    .into(),
            size: Some(3_221_225_472),
            container: Some("mkv".into()),
            width: Some(1920),
            height: Some(1080),
            video_codec: Some("h264".into()),
            audio_codec: Some("dca".into()),
            audio_profile: Some("ma".into()),
            audio_channels: Some(6),
            duration_ms: Some(7_265_000),
            audio_languages: vec!["English".into(), "Spanish".into()],
            edition: Some("Director's Cut".into()),
            ..ServerFile::default()
        }
    }

    #[test]
    fn a_track_names_its_language_in_the_words_of_the_audio() {
        let track = |language: &str| SubtitleTrack {
            language: Some(language.into()),
            codec: Some("srt".into()),
            external: Some(false),
            forced: None,
        };
        let f = ServerFile {
            subtitle_tracks: Some(vec![
                track("ger"),
                track("und"),
                track("Klingon"),
                track("en"),
                track("en-US"),
                track("pt-BR"),
            ]),
            ..file()
        };
        let info = media_info(&f).unwrap();
        let named: Vec<&Value> = info["subtitleTracks"]
            .as_array()
            .unwrap()
            .iter()
            .map(|t| &t["language"])
            .collect();
        assert_eq!(
            named,
            [
                &json!("German"),
                &Value::Null,
                &json!("Klingon"),
                &json!("English"),
                &json!("English"),
                &json!("Portuguese (Brazil)")
            ]
        );
    }

    #[test]
    fn a_plex_file_reads_as_a_probe_and_its_edition_as_a_manager_s() {
        let f = file();
        let facts = file_facts(&f, Released::default());
        assert_eq!(
            facts.media_info,
            Some(
                json!({"videoCodec": "h264", "audioCodec": "DTS-HD MA", "audioChannels": 5.1,
                "resolution": "1920x1080", "container": "mkv", "runTime": "2:01:05",
                "audioLanguages": "English/Spanish"})
            )
        );
        assert_eq!(
            (
                facts.arr_edition.as_deref(),
                facts.arr_quality,
                facts.size_bytes
            ),
            (Some("Director's Cut"), None, 3_221_225_472)
        );
        let policy = crate::policy::media_from_arr(facts.media_info.as_ref().unwrap()).unwrap();
        assert_eq!(
            policy,
            singularr_core::MediaInfo::from_arr("h264", "", "DTS-HD MA", Some(5.1), "1920x1080")
        );
        for (codec, profile, word) in [
            ("dca", None, "DTS"),
            ("dca", Some("hra"), "DTS-HD HRA"),
            ("DCA", Some("dts:x"), "DTS-X"),
            ("eac3", None, "eac3"),
        ] {
            assert_eq!(audio_name(Some(codec), profile).as_deref(), Some(word));
        }
        assert_eq!(media_info(&ServerFile::default()), None);
        // By their codes, in the managers' words, each once. A track without a language says nothing.
        let mut spoken = file();
        spoken.audio_languages = ["ger", "gre", "nob", "nor", "und", "zxx", " "]
            .map(String::from)
            .to_vec();
        assert_eq!(
            file_facts(&spoken, Released::default()).languages,
            ["German", "Greek", "Norwegian"]
        );
        // Nothing is said of a range nobody read. Once read, no range is SDR.
        let names = |f: &ServerFile| singularr_core::media::read(&media_info(f).unwrap()).names();
        let mut f = file();
        assert_eq!((names(&f).range, names(&f).bit_depth), (None, None));
        for (range, name) in [
            ("", "SDR"),
            ("DV HDR10Plus", "DV HDR10+"),
            ("HDR", "HDR"),
            ("HLG", "HLG"),
        ] {
            f.read_streams(&singularr_sdk::kinds::FileStreams {
                bit_depth: Some(10),
                range: Some(range.into()),
                audio_layout: Some("5.1".into()),
                ..Default::default()
            });
            let names = names(&f);
            assert_eq!(names.range.as_deref(), Some(name));
            assert_eq!(
                (names.bit_depth, names.channels.as_deref()),
                (Some(10), Some("5.1"))
            );
        }
        assert_eq!(f.audio_profile.as_deref(), Some("ma"));
    }

    #[test]
    fn a_library_stands_for_the_section_of_its_machine_key_and_kind() {
        let source = NativeSource {
            machine: Some("m1".into()),
            section: Some("1".into()),
            kind: Some("movie".into()),
            library_kind: Some("movie".into()),
            profile: Some("movies-hd".into()),
        };
        assert!(source.stands_for(Some("m1"), "1", "movie"));
        assert!(!source.stands_for(Some("m2"), "1", "movie"));
        assert!(!source.stands_for(None, "1", "movie"));
        assert!(!source.stands_for(Some("m1"), "2", "movie"));
        assert!(!source.stands_for(Some("m1"), "1", "show"));
    }
}
