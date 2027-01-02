//! What happened to the libraries, newest first, a page at a time: what Singularr did (its grabs,
//! imports, replacements, file changes and libraries taken over), what others did in the libraries'
//! folders, and what each manager says of itself, now or as it was kept
//! ([`crate::lifecycle::history`]).
//!
//! Every kind of record is one part of one query, each read by its own newest rows. A page ends at a
//! row and the next begins after it, so a list of any length is read to its end and a row that comes
//! meanwhile moves nothing.

use super::activity::{integration_name, parent, sentence};
use super::cards::Cards;
use super::labels;
use super::managers;
use super::model::{EpisodeLine, HistoryFile, HistoryPage, HistoryRow, TitleCard};
use crate::api::state::AppState;
use crate::core::error::{AppError, AppResult};
use crate::retention;
use chrono::{DateTime, Duration, Utc};
use serde::Deserialize;
use serde_json::{Value, json};
use singularr_core::release::{self, Quality};
use sqlx::types::Json;

/// The rows of one page when none are asked for, and at most.
pub const PAGE: i64 = 500;
/// A manager's newest records are asked of it for a page that begins this near to now: older ones
/// were kept long before.
const LIVE: Duration = Duration::days(2);

/// What can have happened.
const EVENTS: &[&str] = &[
    "grabbed",
    "imported",
    "upgraded",
    "processed",
    "changed",
    "renamed",
    "moved",
    "removed",
    "restored",
    "found",
    "read",
    "taken",
    "returned",
    "declined",
    "failed",
];

/// What of the history a caller wants.
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize, utoipa::IntoParams)]
#[into_params(parameter_in = Query)]
#[serde(deny_unknown_fields)]
pub struct HistoryQuery {
    /// What happened: one or several of the event words, comma-separated.
    pub what: Option<String>,
    /// How it came about: `download`, `person`, `flow`, `cleanup`, `outside`, `manager`, or a
    /// manager's id.
    pub by: Option<String>,
    /// A library Singularr manages. A manager does not say which library a record is about.
    pub library: Option<String>,
    /// `movie` or `show`.
    pub kind: Option<String>,
    /// Words of the title, the release or the file names; `S01E02` for an episode.
    pub q: Option<String>,
    /// The `next` of the page before.
    pub before: Option<String>,
    /// Rows, 1 to 500. Without it: 500.
    pub limit: Option<i64>,
}

const IMPORTED: &str = "('downloadFolderImported','movieFolderImported','seriesFolderImported')";
const REMOVED: &str = "('movieFileDeleted','episodeFileDeleted')";

/// A manager that gave the title to a Singularr library no longer finds a file where it was: the
/// library gave the file another name, or replaced it. The library's own rows say so, and a file
/// that really went is there as well (`library_outside_changes`).
const NOT_ITS_FILE: &str = "lower(coalesce(h.reason,''))='missingfromdisk'
    AND EXISTS (SELECT FROM monitoring_transfers x
        WHERE x.manager=h.manager AND x.kind=h.kind AND x.restored_at IS NULL
          AND x.created_at<=h.at
          AND (h.tmdb_id=ANY(x.titles) OR EXISTS (SELECT FROM native_monitoring m
                WHERE m.library_id=x.target AND m.kind=h.kind AND m.tmdb_id=h.tmdb_id)))";

/// The records of the managers. The removal of a file because a better one came is part of that
/// import, at most ten minutes apart: the import becomes `upgraded` and names the quality it
/// replaced. Renames and ignored downloads name nothing and are left out, and so is a file a
/// manager misses in a library that is no longer its own.
fn by_managers(table: &str, only: &str) -> String {
    let same = |x: &str| {
        format!(
            "{x}.manager=h.manager AND {x}.engine_title_id=h.engine_title_id
             AND {x}.season IS NOT DISTINCT FROM h.season
             AND {x}.episode IS NOT DISTINCT FROM h.episode"
        )
    };
    let near = "interval '600 seconds'";
    format!(
        "SELECT 'h-'||h.manager||'-'||h.record_id AS id,h.at,
            CASE WHEN h.event='grabbed' THEN 'grabbed' WHEN h.event='downloadFailed' THEN 'failed'
                 WHEN h.event IN {REMOVED} THEN 'removed'
                 WHEN u.at IS NOT NULL THEN 'upgraded' ELSE 'imported' END AS event,
            'manager' AS how,h.manager AS via,NULL::text AS library,h.kind,h.tmdb_id,
            coalesce(h.title,t.title) AS title,coalesce(h.year,t.year) AS year,t.id AS title_id,
            h.season,CASE WHEN h.episode IS NULL THEN '{{}}'::integer[] ELSE ARRAY[h.episode] END
                AS episodes,h.episode_title,h.release,h.quality,h.indexer,h.path,NULL::text AS original,
            u.quality AS from_quality,h.reason,h.size,NULL::bigint AS act,NULL::jsonb AS files,
            NULL::bigint AS n,h.release_group AS grp
         FROM {table} h
         LEFT JOIN LATERAL (SELECT x.id,x.title,x.year FROM titles x WHERE x.id=coalesce(
             (SELECT min(k.id) FROM titles k WHERE k.kind=h.kind AND k.tmdb_id=h.tmdb_id),
             (SELECT min(e.title_id) FROM title_engines e
               WHERE e.engine=h.manager AND e.engine_title_id=h.engine_title_id))) t ON true
         LEFT JOIN LATERAL (SELECT d.at,d.quality FROM told d
             WHERE h.event IN {IMPORTED} AND {of_d} AND d.event IN {REMOVED}
               AND lower(d.reason)='upgrade' AND d.at BETWEEN h.at-{near} AND h.at+{near}
               AND NOT EXISTS (SELECT FROM told j WHERE {of_j} AND j.event IN {IMPORTED}
                                AND j.at>h.at AND j.at<=d.at+{near})
             ORDER BY d.at DESC LIMIT 1) u ON true
         WHERE (h.event IN ('grabbed','downloadFailed') OR h.event IN {IMPORTED}
                OR (h.event IN {REMOVED} AND NOT (lower(coalesce(h.reason,''))='upgrade'
                    AND EXISTS (SELECT FROM told i WHERE {of_i} AND i.event IN {IMPORTED}
                                 AND i.at BETWEEN h.at-{near} AND h.at+{near}))
                    AND NOT ({NOT_ITS_FILE})))
           {only}",
        of_d = same("d"),
        of_j = same("j"),
        of_i = same("i"),
    )
}

/// What Singularr did, and what others did in its libraries' folders.
const OWN: &[&str] = &[
    "SELECT 'grab-'||g.act_id AS id,coalesce(a.sent_at,g.created_at) AS at,'grabbed' AS event,
        'download' AS how,NULL::text AS via,g.library_id AS library,g.kind,g.tmdb_id,g.title,g.year,
        NULL::bigint AS title_id,g.season,g.episodes,NULL::text AS episode_title,g.release,
        NULL::text AS quality,g.indexer,NULL::text AS path,NULL::text AS original,
        NULL::text AS from_quality,CASE a.state WHEN 'unknown' THEN 'Not confirmed by the client' END
            AS reason,g.size_bytes AS size,g.act_id AS act,NULL::jsonb AS files,NULL::bigint AS n,
        NULL::text AS grp
     FROM native_grabs g JOIN acts a ON a.id=g.act_id
     WHERE a.state NOT IN ('pending','sending','failed','cancelled')",
    // One that was never sent.
    "SELECT 'send-'||g.act_id,coalesce(a.settled_at,a.updated_at),'failed','download',NULL,
        g.library_id,g.kind,g.tmdb_id,g.title,g.year,NULL,g.season,g.episodes,NULL,g.release,NULL,
        g.indexer,NULL,NULL,NULL,
        coalesce(a.error,CASE a.state WHEN 'cancelled' THEN 'Canceled before it was sent'
            ELSE 'Not sent' END),
        g.size_bytes,g.act_id,NULL,NULL,NULL
     FROM native_grabs g JOIN acts a ON a.id=g.act_id
     WHERE a.state IN ('failed','cancelled') AND NOT EXISTS (SELECT FROM failed_releases f WHERE f.act_id=g.act_id)",
    "SELECT CASE WHEN i.grab_act_id IS NULL THEN 'hand-' ELSE 'file-' END||i.id||'-'||f.ordinal,
        f.placed_at,CASE WHEN r.act_id IS NULL THEN 'imported' ELSE 'upgraded' END,
        CASE WHEN i.grab_act_id IS NULL THEN 'person' ELSE 'download' END,NULL,i.library_id,i.kind,
        i.tmdb_id,i.title,i.year,NULL,coalesce(f.season,i.season),f.episodes,NULL,i.release,NULL,NULL,
        f.destination,r.original,NULL,r.reason,f.size_bytes,i.grab_act_id,NULL,NULL,NULL
     FROM native_import_files f JOIN native_imports i ON i.id=f.import_id
     LEFT JOIN native_replacements r ON r.import_id=f.import_id AND r.ordinal=f.ordinal
     WHERE f.placed_at IS NOT NULL AND f.kind='video'",
    // An import that ended without a file in the library: it failed, the library did not need it, or
    // a person canceled it.
    "SELECT 'import-'||i.id,i.closed_at,
        CASE WHEN i.state IN ('failed','refused') THEN 'failed' ELSE 'declined' END,
        CASE WHEN i.grab_act_id IS NULL THEN 'person' ELSE 'download' END,NULL,i.library_id,i.kind,
        i.tmdb_id,i.title,i.year,NULL,i.season,i.episodes,NULL,i.release,NULL,NULL,NULL,NULL,NULL,
        coalesce(i.closed_why,'Not imported'),i.size_bytes,i.grab_act_id,NULL,NULL,NULL
     FROM native_imports i WHERE i.closed_at IS NOT NULL
        AND i.state IN ('failed','refused','not_needed','cancelled')",
    "SELECT 'processed-'||r.act_id,r.replaced_at,'processed','flow',
        regexp_replace(r.reason,'^Processed by ',''),r.library_id,r.kind,r.tmdb_id,r.title,NULL,NULL,
        r.season,r.episodes,NULL,r.release,NULL,NULL,r.installed,NULL,NULL,r.reason,r.bytes,NULL,NULL,
        NULL,NULL
     FROM native_replacements r WHERE r.import_id IS NULL",
    "SELECT 'returned-'||r.act_id,r.undone_at,'restored','person',NULL,r.library_id,r.kind,r.tmdb_id,
        r.title,NULL,NULL,r.season,r.episodes,NULL,r.release,NULL,NULL,r.original,r.installed,NULL,
        'replacement',r.original_bytes,NULL,NULL,NULL,NULL
     FROM native_replacements r WHERE r.undone_at IS NOT NULL",
    "SELECT 'failed-'||f.act_id,f.failed_at,'failed','download',NULL,f.library_id,f.kind,f.tmdb_id,
        f.title,NULL,NULL,f.season,f.episodes,NULL,f.release,NULL,f.indexer,NULL,NULL,NULL,f.message,
        NULL,f.act_id,NULL,NULL,NULL
     FROM failed_releases f",
    // What a deletion, a new name or a folder's move did, and each that was taken back.
    "SELECT 'deleted-'||c.id,c.done_at,
        CASE c.action WHEN 'delete' THEN 'removed' WHEN 'move' THEN 'moved' ELSE 'renamed' END,
        CASE WHEN c.asked_by=$10 THEN 'cleanup' ELSE 'person' END,
        CASE WHEN c.asked_by=$10 THEN (SELECT l.reason FROM library_leaving l
             WHERE l.changes @> ARRAY[c.id] LIMIT 1) END,
        c.library_id,c.kind,c.tmdb_id,c.title,NULL,NULL,NULL,'{}',NULL,NULL,NULL,NULL,NULL,NULL,NULL,
        NULL,c.bytes,NULL,c.files,jsonb_array_length(c.files),NULL
     FROM native_file_changes c WHERE c.done_at IS NOT NULL AND c.action<>'follow'",
    "SELECT 'back-'||c.id,c.undone_at,'restored','person',NULL,c.library_id,c.kind,c.tmdb_id,c.title,
        NULL,NULL,NULL,'{}',NULL,NULL,NULL,NULL,NULL,NULL,NULL,c.action,c.bytes,NULL,c.files,
        jsonb_array_length(c.files),NULL
     FROM native_file_changes c WHERE c.undone_at IS NOT NULL AND c.action<>'follow'",
    "SELECT 'taken-'||x.id,x.created_at,'taken','person',x.manager,x.target,x.kind,NULL,NULL,NULL,NULL,
        NULL,'{}',NULL,NULL,NULL,NULL,NULL,NULL,NULL,NULL,NULL,NULL,NULL,cardinality(x.titles),NULL
     FROM monitoring_transfers x",
    "SELECT 'given-'||x.id,x.restored_at,'returned','person',x.manager,x.target,x.kind,NULL,NULL,NULL,
        NULL,NULL,'{}',NULL,NULL,NULL,NULL,NULL,NULL,NULL,NULL,NULL,NULL,NULL,cardinality(x.titles),NULL
     FROM monitoring_transfers x WHERE x.restored_at IS NOT NULL",
    "SELECT 'outside-'||o.id,o.at,CASE o.what WHEN 'gone' THEN 'removed' ELSE o.what END,
        'outside',NULL,o.library_id,d.definition->>'kind',coalesce(o.tmdb_id,l.tmdb_id),
        coalesce(o.title,l.title),coalesce(o.year,l.year),NULL,o.season,'{}',NULL,NULL,NULL,NULL,
        o.folder,NULL,NULL,NULL,o.bytes,NULL,o.files,o.count,NULL
     FROM library_outside_changes o JOIN defined_libraries d ON d.id=o.library_id
     LEFT JOIN library_folders l ON l.library_id=o.library_id AND l.folder=o.folder",
];

/// The words a row is found by.
const WORDS: &str =
    "concat_ws(' ',b.title,b.release,b.indexer,b.path,b.original,b.reason,b.quality,
    b.grp,b.files::text,CASE WHEN b.season IS NOT NULL THEN
        'S'||CASE WHEN b.season<10 THEN '0' ELSE '' END||b.season
        ||coalesce((SELECT string_agg('E'||CASE WHEN e<10 THEN '0' ELSE '' END||e,'' ORDER BY e)
                    FROM unnest(b.episodes) e),'') END)";

fn sql() -> String {
    let part = |rows: &str| {
        format!(
            "(SELECT * FROM ({rows}) b
              WHERE ($1::timestamptz IS NULL
                     OR (b.at<=$1 AND (b.at<$1 OR b.id COLLATE \"C\"<$2)))
                AND ($3::text[] IS NULL OR b.event=ANY($3))
                AND ($4::text IS NULL OR b.how=$4 OR (b.how='manager' AND b.via=$4))
                AND ($5::text IS NULL OR b.library=$5)
                AND ($6::text IS NULL OR b.kind=$6)
                AND {WORDS} ILIKE ALL($7::text[])
              ORDER BY b.at DESC,b.id COLLATE \"C\" DESC LIMIT $8)"
        )
    };
    let kept = by_managers("manager_history", "");
    let live = by_managers(
        "live",
        "AND NOT EXISTS (SELECT FROM manager_history k
             WHERE k.manager=h.manager AND k.record_id=h.record_id AND k.at=h.at)",
    );
    let own = OWN.iter().enumerate().map(|(n, rows)| {
        // The first part names the columns; an empty one has its type here.
        let names = if n == 0 {
            String::new()
        } else {
            format!("(id,{COLUMNS})")
        };
        format!("SELECT 'h-singularr-'||o.id AS id,{TYPED} FROM ({rows}) o{names}")
    });
    let parts: Vec<String> = own.chain([kept, live]).map(|r| part(&r)).collect();
    format!(
        "WITH live AS MATERIALIZED (
             SELECT * FROM jsonb_to_recordset($9) AS x(manager text,record_id bigint,at timestamptz,
                 kind text,event text,engine_title_id bigint,tmdb_id bigint,title text,year integer,
                 season integer,episode integer,episode_title text,release text,quality text,
                 release_group text,size bigint,indexer text,reason text,path text)),
         told AS NOT MATERIALIZED (
             SELECT manager,engine_title_id,season,episode,at,event,reason,quality FROM manager_history
             UNION ALL
             SELECT manager,engine_title_id,season,episode,at,event,reason,quality FROM live)
         SELECT b.id,{COLUMNS},
             CASE WHEN b.library IS NOT NULL THEN (SELECT coalesce(
                 nullif(d.definition->'choices'->>'displayName',''),d.id)
                 FROM defined_libraries d WHERE d.id=b.library) END AS library_name,
             coalesce(b.title_id,(SELECT min(t.id) FROM titles t
                 WHERE t.kind=b.kind AND t.tmdb_id=b.tmdb_id)) AS known
         FROM ({}) b ORDER BY b.at DESC,b.id COLLATE \"C\" DESC LIMIT $8",
        parts.join(" UNION ALL ")
    )
}

const COLUMNS: &str = "at,event,how,via,library,kind,tmdb_id,title,year,title_id,season,episodes,\
    episode_title,release,quality,indexer,path,original,from_quality,reason,size,act,files,n,grp";

const TYPED: &str = "o.at,o.event::text,o.how::text,o.via::text,o.library::text,o.kind::text,\
    o.tmdb_id::bigint,o.title::text,o.year::integer,o.title_id::bigint,o.season::integer,\
    o.episodes::integer[],o.episode_title::text,o.release::text,o.quality::text,o.indexer::text,\
    o.path::text,o.original::text,o.from_quality::text,o.reason::text,o.size::bigint,o.act::bigint,\
    o.files::jsonb,o.n::bigint,o.grp::text";

#[derive(Debug, Clone, Default, Deserialize)]
struct File {
    #[serde(default)]
    name: String,
    to: Option<String>,
    season: Option<i32>,
    #[serde(default)]
    episodes: Vec<i32>,
}

#[derive(sqlx::FromRow)]
struct Row {
    id: String,
    at: DateTime<Utc>,
    event: String,
    how: String,
    via: Option<String>,
    library: Option<String>,
    library_name: Option<String>,
    kind: String,
    tmdb_id: Option<i64>,
    title: Option<String>,
    year: Option<i32>,
    season: Option<i32>,
    episodes: Vec<i32>,
    episode_title: Option<String>,
    release: Option<String>,
    quality: Option<String>,
    indexer: Option<String>,
    path: Option<String>,
    original: Option<String>,
    from_quality: Option<String>,
    reason: Option<String>,
    size: Option<i64>,
    act: Option<i64>,
    files: Option<Json<Vec<File>>>,
    n: Option<i64>,
    grp: Option<String>,
    known: Option<i64>,
}

/// The newest records of the managers that answer, as the query reads them.
async fn live(state: &AppState) -> Value {
    let lists = managers::history(state).await;
    lists
        .iter()
        .flat_map(|l| {
            l.entries.iter().map(|e| {
                json!({
                    "manager": l.engine, "record_id": e.id, "at": e.at, "kind": l.kind.as_str(),
                    "event": e.event, "engine_title_id": e.engine_title_id,
                    "season": e.episode.as_ref().map(|x| x.season),
                    "episode": e.episode.as_ref().map(|x| x.number),
                    "episode_title": e.episode.as_ref().and_then(|x| x.title.clone()),
                    "release": e.source_title, "quality": e.quality, "release_group": e.group,
                    "size": e.size, "indexer": e.indexer, "reason": e.reason,
                    "path": e.imported_path,
                })
            })
        })
        .collect()
}

/// A page's end, as the next one is asked for.
fn cursor(at: DateTime<Utc>, id: &str) -> String {
    format!("{}~{id}", at.timestamp_micros())
}

fn after(cursor: &str) -> Option<(DateTime<Utc>, String)> {
    let (at, id) = cursor.split_once('~')?;
    let at = DateTime::from_timestamp_micros(at.parse().ok()?)?;
    (!id.is_empty() && id.len() <= 300 && !id.chars().any(char::is_control))
        .then(|| (at, id.to_string()))
}

/// One page of the history.
pub async fn page(state: &AppState, query: &HistoryQuery) -> AppResult<HistoryPage> {
    let bad = |what: &str| AppError::bad_request(what);
    let some = |v: &Option<String>| v.clone().filter(|v| !v.is_empty());
    let what = match some(&query.what) {
        Some(words) => {
            let words: Vec<String> = words.split(',').map(str::to_string).collect();
            if words.iter().any(|w| !EVENTS.contains(&w.as_str())) {
                return Err(bad("Unknown event"));
            }
            Some(words)
        }
        None => None,
    };
    let kind = some(&query.kind);
    if kind
        .as_deref()
        .is_some_and(|k| !["movie", "show"].contains(&k))
    {
        return Err(bad("Choose movie or show"));
    }
    let limit = query.limit.unwrap_or(PAGE);
    if !(1..=PAGE).contains(&limit) {
        return Err(bad("Ask for 1 to 500 rows"));
    }
    let before = match some(&query.before) {
        Some(c) => Some(after(&c).ok_or_else(|| bad("Unknown page"))?),
        None => None,
    };
    let words: Vec<String> = query
        .q
        .as_deref()
        .unwrap_or_default()
        .split_whitespace()
        .take(12)
        .map(|w| {
            let plain = w
                .replace('\\', "\\\\")
                .replace('%', "\\%")
                .replace('_', "\\_");
            format!("%{plain}%")
        })
        .collect();
    let recent = before
        .as_ref()
        .is_none_or(|(at, _)| *at > Utc::now() - LIVE);
    let told = if recent { live(state).await } else { json!([]) };
    let mut rows: Vec<Row> = sqlx::query_as(sqlx::AssertSqlSafe(sql()))
        .bind(before.as_ref().map(|b| b.0))
        .bind(before.as_ref().map(|b| b.1.as_str()))
        .bind(what)
        .bind(some(&query.by))
        .bind(some(&query.library))
        .bind(kind)
        .bind(words)
        .bind(limit + 1)
        .bind(Json(told))
        .bind(retention::ACTOR)
        .fetch_all(&state.pool)
        .await?;
    let more = rows.len() as i64 > limit;
    rows.truncate(usize::try_from(limit).unwrap_or(0));
    let next = more
        .then(|| rows.last().map(|r| cursor(r.at, &r.id)))
        .flatten();
    let ids: Vec<i64> = rows.iter().filter_map(|r| r.known).collect();
    let cards = Cards::of_titles(&state.pool, &ids).await?;
    let imports: Vec<i64> = rows.iter().filter_map(|r| import_of(&r.id)).collect();
    let seeding = seeding(&state.pool, &imports).await?;
    Ok(HistoryPage {
        history: rows
            .into_iter()
            .map(|r| {
                let client = import_of(&r.id).and_then(|i| seeding.get(&i));
                let seeding = integration_name(state, client.map(String::as_str));
                HistoryRow {
                    seeding,
                    ..r.view(state, &cards)
                }
            })
            .collect(),
        next,
    })
}

/// The import a row is of.
fn import_of(row: &str) -> Option<i64> {
    let rest = row.strip_prefix("h-singularr-")?;
    ["file-", "hand-", "import-"]
        .iter()
        .find_map(|p| rest.strip_prefix(p))?
        .split('-')
        .next()?
        .parse()
        .ok()
}

/// The client that still seeds what each of these imports brought, by import.
async fn seeding(
    pool: &sqlx::PgPool,
    imports: &[i64],
) -> Result<std::collections::HashMap<i64, String>, sqlx::Error> {
    if imports.is_empty() {
        return Ok(std::collections::HashMap::new());
    }
    let rows: Vec<(i64, String)> = sqlx::query_as(
        "SELECT DISTINCT ON (i.id) i.id, d.client
         FROM native_imports i LEFT JOIN native_grabs g ON g.act_id = i.grab_act_id
         JOIN downloads d ON d.protocol = 'torrent' AND d.progress >= 1 AND d.absent_since IS NULL
          AND CASE WHEN i.protocol = 'folder' THEN d.content_path = i.content_path
                   ELSE d.client = i.client AND d.hash = i.download_id
                        AND coalesce(d.added_at = g.download_added_at, true) END
         WHERE i.id = ANY($1)
         ORDER BY i.id, d.client",
    )
    .bind(imports)
    .fetch_all(pool)
    .await?;
    Ok(rows.into_iter().collect())
}

/// The quality a path's file name says.
fn quality_of(path: &str) -> Option<String> {
    release::parse(labels::file_name(path))
        .quality()
        .map(Quality::label)
}

/// `1 file`, `3 files`.
fn counted(n: i64, one: &str) -> String {
    if n == 1 {
        format!("1 {one}")
    } else {
        format!("{n} {one}s")
    }
}

impl Row {
    fn view(mut self, state: &AppState, cards: &Cards) -> HistoryRow {
        let files = self.files.take().map(|f| f.0).unwrap_or_default();
        if self.season.is_none()
            && let Some(first) = files.first()
            && files.iter().all(|f| f.season == first.season)
        {
            self.season = first.season;
            if let [one] = files.as_slice() {
                self.episodes.clone_from(&one.episodes);
            }
        }
        let release = self.release.clone().unwrap_or_default();
        let read = release::parse(&release);
        let quality = self
            .quality
            .clone()
            .or_else(|| read.quality().map(Quality::label))
            .or_else(|| match files.as_slice() {
                [one] => quality_of(one.to.as_deref().unwrap_or(&one.name)),
                _ => self.path.as_deref().and_then(quality_of),
            });
        let detail = format!("{}{}", self.covers(), self.words(state, &release, &files));
        let manager = self.how == "manager";
        let via = self.via.as_deref().map(|v| match self.how.as_str() {
            "manager" => integration_name(state, Some(v)).unwrap_or_else(|| v.to_string()),
            "cleanup" if v == "watched" => "Watched".to_string(),
            "cleanup" => "Not played".to_string(),
            "flow" => v.to_string(),
            _ => integration_name(state, Some(v)).unwrap_or_else(|| v.to_string()),
        });
        let title = self.card(cards, &release);
        HistoryRow {
            title,
            episode: match (self.season, self.episodes.as_slice()) {
                (Some(season), [number]) => Some(EpisodeLine {
                    season,
                    number: *number,
                    title: self.episode_title,
                }),
                _ => None,
            },
            source: quality
                .as_deref()
                .and_then(labels::source_of_quality)
                .map(str::to_string),
            from: self.from_quality.or_else(|| match self.event.as_str() {
                "upgraded" => self.original.as_deref().and_then(quality_of),
                _ => None,
            }),
            group: self.grp.or(if manager { None } else { read.group }),
            files: files
                .into_iter()
                .map(|f| HistoryFile {
                    name: f.name,
                    to: f.to,
                })
                .collect(),
            id: self.id,
            at: self.at,
            kind: self.kind,
            event: self.event,
            by: self.how,
            via,
            library: self.library_name.or(self.library),
            quality,
            detail,
            size: self.size,
            indexer: self.indexer,
            act: self.act,
            seeding: None,
        }
    }

    /// The title's card; of one the catalog does not hold what the record says. A row about a
    /// library is named by it.
    fn card(&self, cards: &Cards, release: &str) -> TitleCard {
        if let Some(card) = self.known.and_then(|id| cards.card(id)) {
            return card;
        }
        let name = self.title.clone().or_else(|| match self.event.as_str() {
            "read" | "taken" | "returned" => self.library_name.clone(),
            // A folder whose title is not known yet.
            _ if self.how == "outside" => self
                .path
                .as_deref()
                .map(|p| labels::file_name(p).to_string()),
            _ => None,
        });
        TitleCard {
            id: self
                .title
                .as_ref()
                .and_then(|_| labels::title_id(&self.kind, self.tmdb_id)),
            kind: self.kind.clone(),
            title: name.unwrap_or_else(|| {
                if release.is_empty() {
                    "Unknown title".to_string()
                } else {
                    release.to_string()
                }
            }),
            year: self.year,
            poster: None,
            rating: None,
            rating_sources: Vec::new(),
            state: None,
        }
    }

    /// What a row of several episodes covers: `Season 2, 8 episodes. `.
    fn covers(&self) -> String {
        match (self.season, self.episodes.len()) {
            (Some(season), 0) => format!("Season {season}. "),
            (Some(season), n) if n > 1 => format!("Season {season}, {n} episodes. "),
            _ => String::new(),
        }
    }

    fn words(&self, state: &AppState, release: &str, files: &[File]) -> String {
        let n = self.n.unwrap_or(files.len() as i64);
        let path = self.path.as_deref().unwrap_or_default();
        let why = || self.reason.as_deref().map(sentence);
        let whom = || integration_name(state, self.via.as_deref()).unwrap_or_default();
        let titles = |n: i64| counted(n, if self.kind == "show" { "show" } else { "movie" });
        match (self.event.as_str(), self.how.as_str()) {
            ("grabbed", _) => {
                let doubt = why().map(|w| format!("{w}. ")).unwrap_or_default();
                match &self.indexer {
                    Some(from) => format!("{doubt}From {from}: {release}"),
                    None => format!("{doubt}{release}"),
                }
            }
            ("imported" | "upgraded", _) if !path.is_empty() => {
                format!("{} into {}", labels::file_name(path), parent(path))
            }
            ("processed", _) => self.reason.clone().unwrap_or_default(),
            ("read", _) => format!("{} in {path}", counted(n, "file")),
            ("found", _) => match files {
                [one] => format!("{} in {path}", one.name),
                _ => format!("{} in {path}", counted(n, "file")),
            },
            ("changed", _) => match files {
                [one] => format!("{} replaced in {path}", one.name),
                _ => format!("{} replaced in {path}", counted(n, "file")),
            },
            ("renamed", _) => match files {
                [File { to: Some(to), .. }] => to.clone(),
                _ => format!("{} renamed", counted(n, "file")),
            },
            ("moved", _) => match files {
                [
                    File {
                        name, to: Some(to), ..
                    },
                ] => format!("{name} to {to}"),
                _ => "Folder moved".to_string(),
            },
            ("removed", "outside") => match files {
                [one] => format!("{} is gone from {path}", one.name),
                _ => format!("{} gone from {path}", counted(n, "file")),
            },
            ("removed", "person" | "cleanup") => format!("{} deleted", counted(n, "file")),
            ("restored", _) => match (self.reason.as_deref(), files) {
                (Some("replacement"), _) => format!("{} is back", labels::file_name(path)),
                (Some("rename"), _) => format!("{} back under the old name", counted(n, "file")),
                (Some("move"), [one, ..]) => format!("Folder back in {}", parent(&one.name)),
                _ => format!("{} back", counted(n, "file")),
            },
            ("taken", _) => format!("{} taken over from {}", titles(n), whom()),
            ("returned", _) => format!("{} given back to {}", titles(n), whom()),
            _ => why().unwrap_or_else(|| release.to_string()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_page_ends_where_the_next_begins() {
        let at = DateTime::from_timestamp_micros(1_798_000_000_123_456).unwrap();
        assert_eq!(
            after(&cursor(at, "h-radarr-7")),
            Some((at, "h-radarr-7".to_string()))
        );
        for bad in ["", "7", "x~h-1", "1~", "99999999999999999999~h-1", "1~h\n1"] {
            assert_eq!(after(bad), None, "{bad:?}");
        }
    }

    /// Every part of the query has the same columns, and each row's number of the parameters.
    #[test]
    fn the_parts_agree() {
        let sql = sql();
        assert_eq!(sql.matches("LIMIT $8").count(), OWN.len() + 3);
        assert!(sql.contains("$10") && !sql.contains("$11"));
    }
}
