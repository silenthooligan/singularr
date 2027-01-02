//! Write what is known of the libraries' files where the rest of Singularr reads it: a library of
//! the source [`SINGULARR`], an item for each movie, edition or show (`title_server`) and a copy for
//! each file (`copies`). Always all libraries at once, in one transaction: a file that moved from
//! one to another is the other's at once.

use super::facts::Facts;
use super::{Library, ReadingDeps};
use crate::catalog::defined::HERE;
use crate::catalog::model::TitleKind;
use crate::catalog::server_files::{self, SectionFiles};
use crate::catalog::store::{self, ServerLibraryWrite, TitleServerWrite};
use crate::core::model::SINGULARR;
use crate::engines::ServerFile;
use chrono::{DateTime, NaiveDate, Utc};
use singularr_sdk::kinds::SubtitleTrack;
use sqlx::types::Json;
use sqlx::{AssertSqlSafe, PgConnection, PgPool};
use std::collections::{BTreeMap, HashMap, HashSet};

/// The libraries Singularr reads itself: their first reading is complete.
pub async fn own_libraries(pool: &PgPool) -> Result<HashSet<String>, sqlx::Error> {
    let ids: Vec<String> = sqlx::query_scalar(
        "SELECT d.id FROM defined_libraries d JOIN libraries l ON l.id = d.id AND l.integration = $1
         WHERE NOT d.archived AND d.definition->'choices'->>'mode' = 'native'",
    )
    .bind(SINGULARR)
    .fetch_all(pool)
    .await?;
    Ok(ids.into_iter().collect())
}

#[derive(Debug, sqlx::FromRow)]
struct Row {
    id: i64,
    library_id: String,
    path: String,
    size_bytes: i64,
    season: Option<i32>,
    episodes: Vec<i32>,
    air_date: Option<NaiveDate>,
    edition: Option<String>,
    #[sqlx(json)]
    subtitles: Vec<SubtitleTrack>,
    facts: Option<Json<Facts>>,
    /// What is in it is known, and is still so.
    read: bool,
    added_at: DateTime<Utc>,
    tmdb_id: Option<i64>,
    tvdb_id: Option<i64>,
    imdb_id: Option<String>,
    title: Option<String>,
    year: Option<i32>,
}

/// A title as the catalog has it.
#[derive(Debug, Clone, sqlx::FromRow)]
struct Title {
    id: i64,
    kind: String,
    tmdb_id: Option<i64>,
    tvdb_id: Option<i64>,
    imdb_id: Option<String>,
    title: String,
    year: Option<i32>,
}

/// An item as it is written now, with its title's ids.
#[derive(Debug, PartialEq, sqlx::FromRow)]
struct Held {
    rating_key: String,
    library_id: Option<String>,
    edition: Option<String>,
    added_at: Option<DateTime<Utc>>,
    tmdb_id: Option<i64>,
    tvdb_id: Option<i64>,
    imdb_id: Option<String>,
}

/// An item of a library: a show, or a movie in one edition.
struct Item {
    library: String,
    kind: TitleKind,
    title: Option<Title>,
    edition: Option<String>,
    added: DateTime<Utc>,
    of: Row,
}

fn key_of(r: &Row, edition: Option<&str>) -> Option<String> {
    let id = match (r.tmdb_id, r.tvdb_id, r.imdb_id.as_deref()) {
        (Some(id), _, _) => format!("tmdb:{id}"),
        (None, Some(id), _) => format!("tvdb:{id}"),
        (None, None, Some(id)) => format!("imdb:{id}"),
        (None, None, None) => return None,
    };
    Some(match edition {
        Some(edition) => format!("{id}/{}", edition.trim().to_lowercase()),
        None => id,
    })
}

/// Write the libraries. `whole`: those this run read to the last file and folder; `None` when it
/// read a part of one, which says nothing of what is not there.
pub async fn publish(
    deps: &ReadingDeps,
    all: &[Library],
    whole: Option<&HashSet<String>>,
) -> Result<(), sqlx::Error> {
    let had = own_libraries(&deps.pool).await?;
    let ready = ready(&deps.pool).await?;
    let libraries: Vec<&Library> = all
        .iter()
        .filter(|l| had.contains(&l.id) || ready.contains(&l.id))
        .collect();
    if libraries.is_empty() && !written(&deps.pool).await? {
        return Ok(());
    }
    let ids: Vec<String> = libraries.iter().map(|l| l.id.clone()).collect();
    let mut tx = deps.journal.begin(&deps.pool).await?;
    store::lock_inventory(tx.conn()).await?;
    let observed: DateTime<Utc> = sqlx::query_scalar("SELECT clock_timestamp()")
        .fetch_one(tx.conn())
        .await?;
    let rows = rows(tx.conn(), &ids).await?;
    let titles = Titles::read(tx.conn()).await?;
    let days = days(tx.conn(), &rows, &titles).await?;

    // The items, by library and key, then their numbers.
    let kinds: HashMap<&str, TitleKind> =
        libraries.iter().map(|l| (l.id.as_str(), l.kind)).collect();
    let mut items: BTreeMap<(String, String), Item> = BTreeMap::new();
    let mut files: Vec<(ServerFile, (String, String))> = Vec::new();
    for r in rows {
        let Some(kind) = kinds.get(r.library_id.as_str()).copied() else {
            continue;
        };
        let edition = r.edition.clone().filter(|_| kind == TitleKind::Movie);
        let Some(key) = key_of(&r, edition.as_deref()) else {
            continue;
        };
        let at = (r.library_id.clone(), key);
        let title = titles.of(kind, &r).cloned();
        files.push((file(&r, edition.clone(), title.as_ref(), &days), at.clone()));
        let added = r.added_at;
        let item = items.entry(at).or_insert_with(|| Item {
            library: r.library_id.clone(),
            kind,
            title,
            edition,
            added,
            of: r,
        });
        item.added = item.added.min(added);
    }
    as_old_as_the_title(tx.conn(), &mut items).await?;
    let numbers = numbers(tx.conn(), items.keys()).await?;
    let mut writes = Vec::with_capacity(items.len());
    for (at, item) in &items {
        if let Some(number) = numbers.get(at) {
            writes.push(write_of(*number, item));
        }
    }
    tell_apart(&mut writes);

    // The libraries, and what stood for a library before its first reading.
    let sections: Vec<ServerLibraryWrite> = libraries
        .iter()
        .map(|l| ServerLibraryWrite {
            id: l.id.clone(),
            name: l.name.clone(),
            kind: l.kind.as_str().to_string(),
            integration: SINGULARR.to_string(),
            section_key: l.id.clone(),
            managed_by: None,
            locations: l.folders.iter().map(|(_, f)| f.clone()).collect(),
        })
        .collect();
    store::write_server_libraries(tx.conn(), SINGULARR, &sections).await?;
    let new: Vec<&&Library> = libraries.iter().filter(|l| !had.contains(&l.id)).collect();
    let mut touched: HashSet<i64> = HashSet::new();
    for library in &new {
        let taken: Vec<(i64, i64)> = files
            .iter()
            .filter(|(_, at)| at.0 == library.id)
            .filter_map(|(f, at)| Some((f.id, *numbers.get(at)?)))
            .collect();
        touched.extend(take_over(tx.conn(), &library.id, &taken).await?);
    }

    // A library that is Singularr's no more gives its titles up: what Plex lists stays, held
    // through Plex.
    let given_up: Vec<i64> = sqlx::query_scalar(
        "SELECT DISTINCT title_id FROM title_server WHERE server = $1 AND NOT (library_id = ANY($2))",
    )
    .bind(SINGULARR)
    .bind(&ids)
    .fetch_all(tx.conn())
    .await?;
    store::hand_to_plex(tx.conn(), &given_up).await?;

    // The items' titles. One that stands as it did is only seen again.
    let same = unchanged(tx.conn(), &writes).await?;
    let inventory =
        store::write_own_titles(tx.conn(), SINGULARR, &writes, &same, Some(observed)).await?;
    let mut held: Vec<SectionFiles> = libraries
        .iter()
        .map(|l| SectionFiles {
            library: l.id.clone(),
            kind: l.kind,
            lane: l.profile.clone(),
            episode_counts: Vec::new(),
            files: Some(Vec::new()),
        })
        .collect();
    let at: HashMap<&str, usize> = libraries
        .iter()
        .enumerate()
        .map(|(n, l)| (l.id.as_str(), n))
        .collect();
    for (mut f, of) in files {
        if let (Some(number), Some(n)) = (numbers.get(&of), at.get(of.0.as_str())) {
            f.item_key = number.to_string();
            held[*n].files.get_or_insert_default().push(f);
        }
    }
    let mut complete: Vec<(String, i64)> = Vec::new();
    for s in &mut held {
        s.episode_counts = episode_counts(s);
        let listed = s.files.as_deref().unwrap_or_default();
        if whole.is_some_and(|w| w.contains(&s.library))
            && listed.iter().all(|f| {
                f.readable
                    && f.width.is_some()
                    && f.height.is_some()
                    && (s.kind == TitleKind::Movie || !f.episodes.is_empty())
            })
        {
            complete.push((s.library.clone(), listed.len() as i64));
        }
    }
    server_files::write_server_files(tx.conn(), SINGULARR, held, &deps.assess).await?;
    server_files::refresh(tx.conn(), &deps.assess, &touched).await?;
    // Now that the library holds its titles, its media server's items hold them no more.
    sqlx::query(
        "UPDATE title_server ts SET native_holding = false
         FROM linked_server_sections s
         WHERE s.id = ANY($1) AND ts.library_id = s.library AND ts.server = s.source
           AND ts.native_holding
           AND EXISTS (SELECT FROM title_server o WHERE o.server = $2 AND o.library_id = s.id
                       AND o.title_id = ts.title_id AND o.native_holding)",
    )
    .bind(&ids)
    .bind(SINGULARR)
    .execute(tx.conn())
    .await?;
    leave(tx.conn(), &ids).await?;
    if whole.is_some() {
        crate::requests::native::inventory_checked(&mut tx, SINGULARR, &complete, observed).await?;
    }

    // What a first reading finds was there before: it is no news.
    let quiet = quiet(tx.conn(), &new).await?;
    let actor = format!("sync:{SINGULARR}");
    for some in inventory.events(SINGULARR, &actor, &quiet).chunks(300) {
        tx.append(some.to_vec()).await?;
    }
    tx.commit().await?;
    Ok(())
}

/// Whether anything was written here before.
async fn written(pool: &PgPool) -> Result<bool, sqlx::Error> {
    sqlx::query_scalar("SELECT EXISTS (SELECT FROM libraries WHERE integration = $1)")
        .bind(SINGULARR)
        .fetch_one(pool)
        .await
}

/// The libraries whose folders were all read, each file opened or tried, and no folder's title
/// still to be asked for.
async fn ready(pool: &PgPool) -> Result<HashSet<String>, sqlx::Error> {
    let ids: Vec<String> = sqlx::query_scalar(
        "SELECT d.id FROM defined_libraries d
         WHERE NOT d.archived AND d.definition->'choices'->>'mode' = 'native'
           AND EXISTS (SELECT FROM library_places p WHERE p.library_id = d.id)
           AND (SELECT count(*) FROM library_places p
                WHERE p.library_id = d.id AND p.read_at IS NOT NULL)
               = jsonb_array_length(d.definition->'destinations')
           AND NOT EXISTS (SELECT FROM library_files f WHERE f.library_id = d.id
                           AND f.reader = 0 AND f.tried_at IS NULL)
           AND NOT EXISTS (SELECT FROM library_folders l WHERE l.library_id = d.id
                           AND l.named_by IS NULL AND l.asked_at IS NULL AND l.problem IS NULL)",
    )
    .fetch_all(pool)
    .await?;
    Ok(ids.into_iter().collect())
}

/// The files that belong to a title. One that just came waits until it was opened.
async fn rows(conn: &mut PgConnection, libraries: &[String]) -> Result<Vec<Row>, sqlx::Error> {
    sqlx::query_as(
        "SELECT f.id, f.library_id, f.path, f.size_bytes, f.season, f.episodes, f.air_date,
                f.edition, f.subtitles, f.facts, f.reader > 0 AND f.facts IS NOT NULL AS read,
                f.added_at, l.tmdb_id, l.tvdb_id, l.imdb_id, l.title, l.year
         FROM library_files f JOIN library_folders l USING (library_id, folder)
         WHERE f.library_id = ANY($1)
           AND (f.reader > 0 OR f.tried_at IS NOT NULL OR f.facts IS NOT NULL)
         ORDER BY f.id",
    )
    .bind(libraries)
    .fetch_all(conn)
    .await
}

struct Titles {
    all: Vec<Title>,
    /// By kind, provider and id.
    ids: HashMap<(bool, u8, String), usize>,
}

impl Titles {
    async fn read(conn: &mut PgConnection) -> Result<Titles, sqlx::Error> {
        let all: Vec<Title> = sqlx::query_as(
            "SELECT id, kind, tmdb_id, tvdb_id, imdb_id, title, year FROM titles
             WHERE kind IN ('movie', 'show') ORDER BY id DESC",
        )
        .fetch_all(conn)
        .await?;
        let mut ids = HashMap::new();
        for (at, t) in all.iter().enumerate() {
            let movie = t.kind == "movie";
            for (provider, id) in [
                (0, t.tmdb_id.map(|n| n.to_string())),
                (1, t.tvdb_id.map(|n| n.to_string())),
                (2, t.imdb_id.clone()),
            ] {
                if let Some(id) = id {
                    ids.insert((movie, provider, id), at);
                }
            }
        }
        Ok(Titles { all, ids })
    }

    fn of(&self, kind: TitleKind, r: &Row) -> Option<&Title> {
        let movie = kind == TitleKind::Movie;
        [
            (0, r.tmdb_id.map(|n| n.to_string())),
            (1, r.tvdb_id.map(|n| n.to_string())),
            (2, r.imdb_id.clone()),
        ]
        .into_iter()
        .filter_map(|(provider, id)| self.ids.get(&(movie, provider, id?)))
        .map(|at| &self.all[*at])
        .next()
    }
}

/// The episodes of a day, by title.
type Days = HashMap<(i64, NaiveDate), (i32, Vec<i32>)>;

/// Which episodes the files named by their air date hold.
async fn days(conn: &mut PgConnection, rows: &[Row], titles: &Titles) -> Result<Days, sqlx::Error> {
    let of: Vec<i64> = rows
        .iter()
        .filter(|r| r.air_date.is_some() && r.episodes.is_empty())
        .filter_map(|r| titles.of(TitleKind::Show, r))
        .map(|t| t.id)
        .collect();
    if of.is_empty() {
        return Ok(Days::new());
    }
    let found: Vec<(i64, NaiveDate, i32, i32)> = sqlx::query_as(
        "SELECT title_id, day, season, episode FROM title_days
         WHERE title_id = ANY($1) AND what = 'episode' ORDER BY title_id, day, season, episode",
    )
    .bind(&of)
    .fetch_all(conn)
    .await?;
    let mut out = Days::new();
    for (title, day, season, episode) in found {
        let (of, numbers) = out.entry((title, day)).or_insert((season, Vec::new()));
        if *of == season {
            numbers.push(episode);
        }
    }
    // Two episodes of one day: the date does not say which.
    out.retain(|_, (_, numbers)| numbers.len() == 1);
    Ok(out)
}

/// A file as a server's listing has it.
fn file(r: &Row, edition: Option<String>, title: Option<&Title>, days: &Days) -> ServerFile {
    let (mut season, mut episodes) = (r.season, r.episodes.clone());
    if episodes.is_empty()
        && let (Some(day), Some(title)) = (r.air_date, title)
        && let Some((of, numbers)) = days.get(&(title.id, day))
    {
        (season, episodes) = (Some(*of), numbers.clone());
    }
    let mut out = ServerFile {
        id: r.id,
        readable: r.read,
        season,
        episodes,
        path: r.path.clone(),
        size: Some(r.size_bytes),
        container: r.path.rsplit_once('.').map(|(_, ext)| ext.to_lowercase()),
        edition,
        added: Some(r.added_at),
        ..ServerFile::default()
    };
    if let Some(Json(facts)) = &r.facts {
        facts.clone().onto(&mut out, r.subtitles.clone());
    }
    out
}

/// An item is as old as its title in the catalog, here or on a media server: a better file does not
/// make the title new, nor does a server that is gone. Rules for cleanup read the files' own days.
async fn as_old_as_the_title(
    conn: &mut PgConnection,
    items: &mut BTreeMap<(String, String), Item>,
) -> Result<(), sqlx::Error> {
    let first: HashMap<i64, DateTime<Utc>> = sqlx::query_as::<_, (i64, DateTime<Utc>)>(
        "SELECT title_id, min(added_at) FROM title_server
         WHERE title_id IS NOT NULL AND added_at IS NOT NULL GROUP BY title_id",
    )
    .fetch_all(conn)
    .await?
    .into_iter()
    .collect();
    for item in items.values_mut() {
        if let Some(day) = item.title.as_ref().and_then(|t| first.get(&t.id)) {
            item.added = item.added.min(*day);
        }
    }
    Ok(())
}

/// The number of every item: the one it has, or a new one.
async fn numbers<'a>(
    conn: &mut PgConnection,
    items: impl Iterator<Item = &'a (String, String)>,
) -> Result<HashMap<(String, String), i64>, sqlx::Error> {
    let (libraries, keys): (Vec<String>, Vec<String>) = items.cloned().unzip();
    sqlx::query(
        "INSERT INTO library_items (library_id, key)
         SELECT x.library, x.key FROM unnest($1::text[], $2::text[]) AS x(library, key)
         ON CONFLICT (library_id, key) DO NOTHING",
    )
    .bind(&libraries)
    .bind(&keys)
    .execute(&mut *conn)
    .await?;
    let found: Vec<(String, String, i64)> =
        sqlx::query_as("SELECT library_id, key, id FROM library_items WHERE library_id = ANY($1)")
            .bind(&libraries)
            .fetch_all(conn)
            .await?;
    Ok(found.into_iter().map(|(l, k, id)| ((l, k), id)).collect())
}

/// An item as the catalog takes it: in the words it has the title in already.
fn write_of(number: i64, item: &Item) -> TitleServerWrite {
    let (r, t) = (&item.of, item.title.as_ref());
    TitleServerWrite {
        server_kind: SINGULARR,
        rating_sources: Vec::new(),
        rating_key: number.to_string(),
        title: t
            .map(|t| t.title.clone())
            .or_else(|| r.title.clone())
            .unwrap_or_default(),
        year: t.map_or(r.year, |t| t.year),
        kind: item.kind.as_str().to_string(),
        library_id: item.library.clone(),
        tmdb: t.map_or(r.tmdb_id, |t| t.tmdb_id.or(r.tmdb_id)),
        tvdb: t.map_or(r.tvdb_id, |t| t.tvdb_id),
        imdb: t.map_or_else(|| r.imdb_id.clone(), |t| t.imdb_id.clone()),
        listed: Default::default(),
        critic_rating: None,
        critic_image: None,
        audience_rating: None,
        audience_image: None,
        plays: 0,
        last_played: None,
        edition: item.edition.clone(),
        added_at: Some(item.added),
    }
}

/// Two titles of TMDB may carry one IMDb or TVDB id. The TMDB id says which is which here; with the
/// shared id beside it the catalog could tell neither and would list no file of both.
fn tell_apart(writes: &mut [TitleServerWrite]) {
    type Shared = HashMap<(String, u8, String), HashSet<i64>>;
    fn other(w: &TitleServerWrite) -> [Option<(String, u8, String)>; 2] {
        [
            w.tvdb.map(|id| (w.kind.clone(), 0, id.to_string())),
            w.imdb.clone().map(|id| (w.kind.clone(), 1, id)),
        ]
    }
    let mut titles = Shared::new();
    for w in writes.iter() {
        if let Some(tmdb) = w.tmdb {
            for id in other(w).into_iter().flatten() {
                titles.entry(id).or_default().insert(tmdb);
            }
        }
    }
    titles.retain(|_, of| of.len() > 1);
    for w in writes.iter_mut().filter(|w| w.tmdb.is_some()) {
        let [tvdb, imdb] = other(w).map(|id| id.is_some_and(|id| titles.contains_key(&id)));
        if tvdb {
            w.tvdb = None;
        }
        if imdb {
            w.imdb = None;
        }
    }
}

/// The items that are written as they are already.
async fn unchanged(
    conn: &mut PgConnection,
    writes: &[TitleServerWrite],
) -> Result<HashSet<String>, sqlx::Error> {
    let held: Vec<Held> = sqlx::query_as(
        "SELECT ts.rating_key, ts.library_id, ts.edition, ts.added_at,
                t.tmdb_id, t.tvdb_id, t.imdb_id
         FROM title_server ts JOIN titles t ON t.id = ts.title_id
         WHERE ts.server = $1 AND ts.native_holding",
    )
    .bind(SINGULARR)
    .fetch_all(conn)
    .await?;
    let held: HashMap<&str, &Held> = held.iter().map(|h| (h.rating_key.as_str(), h)).collect();
    Ok(writes
        .iter()
        .filter(|w| {
            held.get(w.rating_key.as_str()).is_some_and(|h| {
                h.library_id.as_deref() == Some(&w.library_id)
                    && h.edition == w.edition
                    && h.added_at == w.added_at
                    && (h.tmdb_id, h.tvdb_id, &h.imdb_id) == (w.tmdb, w.tvdb, &w.imdb)
            })
        })
        .map(|w| w.rating_key.clone())
        .collect())
}

/// The episodes each show has here: a show nobody else counts is held as far as its files go.
fn episode_counts(section: &SectionFiles) -> Vec<(String, i64)> {
    if section.kind != TitleKind::Show {
        return Vec::new();
    }
    let mut out: BTreeMap<&str, HashSet<(i32, i32)>> = BTreeMap::new();
    for f in section.files.iter().flatten() {
        if let Some(season) = f.season {
            let of = out.entry(&f.item_key).or_default();
            of.extend(f.episodes.iter().map(|n| (season, *n)));
        }
    }
    out.into_iter()
        .filter(|(_, of)| !of.is_empty())
        .map(|(key, of)| (key.to_string(), of.len() as i64))
        .collect()
}

/// A library's first reading: the copies its media server's listing left keep their rows where the
/// file is the same, and the rest go. The titles whose copies went.
async fn take_over(
    conn: &mut PgConnection,
    library: &str,
    files: &[(i64, i64)],
) -> Result<Vec<i64>, sqlx::Error> {
    let (ids, items): (Vec<i64>, Vec<i64>) = files.iter().copied().unzip();
    sqlx::query(AssertSqlSafe(format!(
        "UPDATE copies o SET engine = $2, library_id = $1, engine_file_id = x.file,
                engine_title_id = x.item, relative_path = x.path
         FROM (SELECT DISTINCT ON (f.id) f.id AS file, n.item, f.path, c.id AS copy
               FROM copies c
               JOIN linked_server_sections s ON s.library = c.library_id AND s.source = c.engine
               JOIN defined_libraries d ON d.id = s.id
               JOIN library_files f ON f.library_id = d.id AND f.path = {HERE}
               JOIN unnest($3::bigint[], $4::bigint[]) AS n(file, item) ON n.file = f.id
               WHERE d.id = $1
               ORDER BY f.id, c.id) x
         WHERE o.id = x.copy"
    )))
    .bind(library)
    .bind(SINGULARR)
    .bind(&ids)
    .bind(&items)
    .execute(&mut *conn)
    .await?;
    sqlx::query_scalar(
        "DELETE FROM copies c USING linked_server_sections s, titles t
         WHERE s.id = $1 AND c.library_id = s.library AND c.engine = s.source
           AND t.id = c.title_id AND s.kind IN ('movie', 'show')
         RETURNING c.title_id",
    )
    .bind(library)
    .fetch_all(conn)
    .await
}

/// A library that is Singularr's no more, or is archived, leaves: its media server or its manager
/// lists its files again.
async fn leave(conn: &mut PgConnection, libraries: &[String]) -> Result<(), sqlx::Error> {
    for (table, column) in [
        ("request_inventory_checks", "library_id"),
        ("section_evidence", "library"),
    ] {
        sqlx::query(AssertSqlSafe(format!(
            "DELETE FROM {table} WHERE {column} IN
                 (SELECT id FROM libraries WHERE integration = $1 AND NOT (id = ANY($2)))"
        )))
        .bind(SINGULARR)
        .bind(libraries)
        .execute(&mut *conn)
        .await?;
    }
    sqlx::query("DELETE FROM libraries WHERE integration = $1 AND NOT (id = ANY($2))")
        .bind(SINGULARR)
        .bind(libraries)
        .execute(&mut *conn)
        .await?;
    // Its files are read anew if it comes back.
    for table in ["library_files", "library_places"] {
        sqlx::query(AssertSqlSafe(format!(
            "DELETE FROM {table} x WHERE NOT EXISTS (
                 SELECT FROM defined_libraries d WHERE d.id = x.library_id AND NOT d.archived
                    AND d.definition->'choices'->>'mode' = 'native')"
        )))
        .execute(&mut *conn)
        .await?;
    }
    Ok(())
}

/// The titles only these libraries hold.
async fn quiet(conn: &mut PgConnection, new: &[&&Library]) -> Result<HashSet<i64>, sqlx::Error> {
    if new.is_empty() {
        return Ok(HashSet::new());
    }
    let ids: Vec<&str> = new.iter().map(|l| l.id.as_str()).collect();
    let titles: Vec<i64> = sqlx::query_scalar(
        "SELECT DISTINCT title_id FROM title_server WHERE server = $1 AND library_id = ANY($2)",
    )
    .bind(SINGULARR)
    .bind(&ids)
    .fetch_all(conn)
    .await?;
    Ok(titles.into_iter().collect())
}
