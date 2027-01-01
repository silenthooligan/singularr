//! A title's folder moved to another folder of its library (#755), with everything in it: by the
//! owner from the title's files, or because its quality profile has a folder of its own: after a
//! flow or a person gave the title that profile, or an import. One act of the placement worker, recorded, finished and taken back like any other change
//! of a title's files.
use super::*;
use crate::catalog::defined::LibraryDestination;
use crate::core::journal::JournalTx;
use crate::engines::access::MOVE_FOLDERS;
use crate::import::destination_path;
use crate::processing::model::OPEN_STATES;
use singularr_platform::placement::FolderMove;
use sqlx::types::Json;

const WHOLE: &str = "A move takes the whole folder. Name no files.";
const CHOOSE: &str = "Choose the title's folder and where it goes.";
const ELSEWHERE: &str = "Choose another folder of this library.";
const PROCESSING: &str = "A file of this title is being processed.";
const RETURNING: &str = "A replaced original is on its way back.";
const OPEN_IMPORT: &str = "An import of this title is under way.";
const MOVED_SINCE: &str = "The title's folder moved since. Move it back first.";

/// A title of a library.
#[derive(Clone, Copy)]
pub(in crate::import) struct Of<'a> {
    pub library: &'a str,
    pub kind: &'a str,
    pub tmdb: i64,
}

/// The library's other folders: where a title's folder can go.
pub(super) fn others(destinations: &[LibraryDestination], folder: &str) -> Vec<String> {
    let here = folder.rsplit_once('/').map_or("", |(above, _)| above);
    let mut out: Vec<String> = destinations.iter().map(destination_path).collect();
    out.retain(|d| d != here);
    out
}

/// The title's folder a file lies in. `None`: it lies in the library's own folder.
fn folder_of(destinations: &[LibraryDestination], file: &str) -> Option<String> {
    let top = destinations
        .iter()
        .map(destination_path)
        .filter(|d| file.starts_with(&format!("{d}/")))
        .max_by_key(String::len)?;
    let (name, _) = file[top.len() + 1..].split_once('/')?;
    Some(format!("{top}/{name}"))
}

/// The folder under its own name in another folder. `None`: it is there already.
fn going(from: &str, to: &str) -> Option<FolderMove> {
    let (above, name) = from.rsplit_once('/')?;
    (above != to).then(|| FolderMove {
        from: from.into(),
        to: format!("{to}/{name}").into(),
    })
}

/// Whether the worker still has something to do with a change of this title's files, or with one
/// of the kind named.
pub(in crate::import) async fn under_way(
    conn: &mut PgConnection,
    of: Of<'_>,
    action: Option<&str>,
) -> Result<bool, sqlx::Error> {
    sqlx::query_scalar(
        "SELECT EXISTS (SELECT FROM native_file_changes c JOIN acts a ON a.id=c.act_id
            LEFT JOIN acts u ON u.id=c.undo_act_id
         WHERE c.library_id=$1 AND c.kind=$2 AND c.tmdb_id=$3
           AND ($4::text IS NULL OR c.action=$4)
           AND ((c.done_at IS NULL AND a.state NOT IN ('failed','cancelled'))
             OR (c.undone_at IS NULL AND u.state NOT IN ('failed','cancelled'))))",
    )
    .bind(of.library)
    .bind(of.kind)
    .bind(of.tmdb)
    .bind(action)
    .fetch_one(conn)
    .await
}

/// Why a title's folder stays where it is now: something is about to read or write in it. A
/// better file that only waits for the owner is decided again after the move.
pub(super) async fn busy(
    conn: &mut PgConnection,
    of: Of<'_>,
    folder: &str,
) -> Result<Option<&'static str>, sqlx::Error> {
    if under_way(conn, of, None).await? {
        return Ok(Some(UNDER_WAY));
    }
    let (importing, returning, processing): (bool, bool, bool) = sqlx::query_as(
        "SELECT EXISTS (SELECT FROM native_imports WHERE library_id=$1 AND kind=$2 AND tmdb_id=$3
                AND state<>ALL($4) AND coalesce(wait_class,'')<>ALL($7)),
            EXISTS (SELECT FROM native_replacements r JOIN acts a ON a.id=r.undo_act_id
                WHERE r.library_id=$1 AND r.kind=$2 AND r.tmdb_id=$3 AND r.undone_at IS NULL
                  AND a.state NOT IN ('failed','cancelled')),
            EXISTS (SELECT FROM processing_runs WHERE state=ANY($5)
                AND starts_with(source_path,$6||'/'))",
    )
    .bind(of.library)
    .bind(of.kind)
    .bind(of.tmdb)
    .bind(CLOSED.as_slice())
    .bind(OPEN_STATES.as_slice())
    .bind(folder)
    .bind(crate::import::REPLACES.as_slice())
    .fetch_one(conn)
    .await?;
    Ok([
        (importing, OPEN_IMPORT),
        (returning, RETURNING),
        (processing, PROCESSING),
    ]
    .into_iter()
    .find_map(|(is, why)| is.then_some(why)))
}

/// The owner moves a title's folder to another folder of its library. Answers the change queued.
pub(super) async fn ask(
    deps: &ImportDeps,
    library: &str,
    kind: TitleKind,
    ask: &FileChangeAsk,
    actor: &str,
) -> AppResult<String> {
    if !ask.files.is_empty() || ask.stop_looking {
        return Err(AppError::bad_request(WHOLE));
    }
    let (Some(from), Some(to)) = (ask.folder.as_deref(), ask.to.as_deref()) else {
        return Err(AppError::bad_request(CHOOSE));
    };
    let none = Given::default();
    let looked = look(deps, library, kind, ask.tmdb, ask.season, &none, None).await?;
    if !looked.view.can_move {
        return Err(no_access(MOVE));
    }
    if let Some(why) = &looked.view.problem {
        return Err(AppError::bad_request(why.clone()));
    }
    let changed = || AppError::bad_request(CHANGED);
    if looked.view.folder.as_deref() != Some(from) {
        return Err(changed());
    }
    let folder = going(from, to)
        .filter(|_| looked.view.folders.iter().any(|f| f == to))
        .ok_or_else(|| AppError::bad_request(ELSEWHERE))?;
    let mut tx = deps.journal.begin(&deps.pool).await?;
    // Behind the journal's lock, where imports and other changes are queued too.
    let now = catalog::library_for_change(tx.conn(), library).await?;
    if now.is_none_or(|l| l.archived || l.revision != looked.library.revision) {
        return Err(changed());
    }
    let of = Of {
        library,
        kind: kind.as_str(),
        tmdb: ask.tmdb,
    };
    if let Some(why) = busy(tx.conn(), of, from).await? {
        return Err(AppError::bad_request(why));
    }
    let change = change_of(folder);
    match queue(deps, &mut tx, of, &looked.view.title, &change, actor).await {
        Ok(()) => {}
        Err(EnqueueError::Mismatch(_)) => return Err(changed()),
        Err(EnqueueError::Db(e)) => return Err(e.into()),
    }
    tx.commit().await?;
    Ok(change.id.to_string())
}

fn change_of(folder: FolderMove) -> FileChange {
    FileChange {
        id: Uuid::new_v4(),
        files: Vec::new(),
        folders: 0,
        folder: Some(folder),
    }
}

/// The folder as the change's row and the journal show it: where it was, and where it goes.
fn shown(folder: &FolderMove) -> ChangedFile {
    ChangedFile {
        name: folder.from.display().to_string(),
        to: Some(folder.to.display().to_string()),
        size: 0,
        season: None,
        episodes: Vec::new(),
        edition: None,
        corrected: None,
        companions: Vec::new(),
    }
}

const INSERT: &str = "INSERT INTO native_file_changes(id,act_id,library_id,kind,tmdb_id,title,
        action,files,bytes,change,asked_by) VALUES($1,$2,$3,$4,$5,$6,'move',$7,0,$8,$9)
     ON CONFLICT (id) DO UPDATE SET act_id=excluded.act_id";

async fn insert(
    conn: &mut PgConnection,
    act: Option<i64>,
    of: Of<'_>,
    title: &str,
    change: &FileChange,
    actor: &str,
) -> Result<(), sqlx::Error> {
    let files: Vec<ChangedFile> = change.folder.iter().map(shown).collect();
    sqlx::query(INSERT)
        .bind(change.id.to_string())
        .bind(act)
        .bind(of.library)
        .bind(of.kind)
        .bind(of.tmdb)
        .bind(title)
        .bind(json!(files))
        .bind(json!(change))
        .bind(actor)
        .execute(conn)
        .await
        .map(|_| ())
}

/// The act of a move and its row, in the caller's transaction.
async fn queue(
    deps: &ImportDeps,
    tx: &mut JournalTx,
    of: Of<'_>,
    title: &str,
    change: &FileChange,
    actor: &str,
) -> Result<(), EnqueueError> {
    let id = change.id.to_string();
    let folder = change.folder.as_ref().and_then(|f| f.from.file_name());
    let act = NewAct {
        integration: PLACEMENT.into(),
        kind: PLACEMENT.into(),
        action: MOVE_FOLDERS.into(),
        key: format!("files:{id}"),
        ask: None,
        open_key: None,
        request: json!({
            "change": change, "of": MOVE, "library": of.library, "kind": of.kind,
            "tmdb_id": of.tmdb, "title": title,
            "files": folder.map(|name| name.to_string_lossy()).as_slice(),
        }),
        subject: Some((SUBJECT.to_string(), id)),
        actor: actor.into(),
        caused_by: None,
    };
    let act = match deps.outbox.enqueue(tx, act).await? {
        Enqueued::New(a) | Enqueued::Same(a) | Enqueued::Open(a) => a.id,
    };
    insert(tx.conn(), Some(act), of, title, change, actor).await?;
    Ok(())
}

// By the title's quality profile ------------------------------------------------------------------

/// The title's folder goes to the one the library keeps for its quality profile, when it lies in
/// another. A title with a folder of its own stays there, and so does one whose folder for the
/// profile is on another mount: no folder moves between mounts. `file`: one of the title's files,
/// else the library's record names one.
pub(crate) async fn follow_profile(
    conn: &mut PgConnection,
    library: &str,
    (kind, tmdb, title): (&str, i64, &str),
    file: Option<&str>,
    actor: &str,
) -> Result<(), sqlx::Error> {
    let Some(library) = defined::read(conn, library).await? else {
        return Ok(());
    };
    let destinations = &library.definition.destinations;
    if !own::by_profile(destinations) || library.definition.choices.mode != Mode::Native {
        return Ok(());
    }
    let mine = own::of(conn, &library.id, kind, &[tmdb]).await?.pop();
    if mine
        .as_ref()
        .is_some_and(|o| o.folder(destinations).is_some())
    {
        return Ok(());
    }
    let known: Option<String> = match file {
        Some(file) => Some(file.to_string()),
        None => sqlx::query_scalar(
            "SELECT f.path FROM library_files f JOIN library_folders l USING (library_id, folder)
                 WHERE f.library_id=$1 AND l.tmdb_id=$2 ORDER BY f.path LIMIT 1",
        )
        .bind(&library.id)
        .bind(tmdb)
        .fetch_optional(&mut *conn)
        .await?,
    };
    let Some(file) = known else {
        return Ok(());
    };
    let profile = mine.as_ref().and_then(|o| o.profile.as_deref()).or(library
        .definition
        .choices
        .profile
        .as_deref());
    let Some(to) = own::belongs(destinations, profile, &file)
        .filter(|d| file.starts_with(&format!("{}/", d.root.trim_end_matches('/'))))
    else {
        return Ok(());
    };
    let to = (to.root.clone(), to.relative.clone());
    wish(conn, &library, (kind, tmdb, title), &file, &to, actor).await
}

/// A title took a profile with a folder of its own: its folder follows. Noted in the transaction
/// that gives it the profile, and queued by [`wanted`] once nothing is in the way.
pub(crate) async fn wish(
    conn: &mut PgConnection,
    library: &DefinedLibrary,
    (kind, tmdb, title): (&str, i64, &str),
    file: &str,
    to: &(String, String),
    actor: &str,
) -> Result<(), sqlx::Error> {
    let destinations = &library.definition.destinations;
    let to = destinations
        .iter()
        .find(|d| (&d.root, &d.relative) == (&to.0, &to.1))
        .map(destination_path);
    let folder = folder_of(destinations, file)
        .zip(to)
        .and_then(|(from, to)| going(&from, &to));
    let Some(folder) = folder else {
        return Ok(());
    };
    let of = Of {
        library: &library.id,
        kind,
        tmdb,
    };
    sqlx::query(
        "DELETE FROM native_file_changes
         WHERE act_id IS NULL AND library_id=$1 AND kind=$2 AND tmdb_id=$3",
    )
    .bind(of.library)
    .bind(of.kind)
    .bind(of.tmdb)
    .execute(&mut *conn)
    .await?;
    insert(conn, None, of, title, &change_of(folder), actor).await
}

/// Queue the moves noted by [`wish`]. One that still cannot go after a day is dropped, and so is
/// every one while the worker may not move folders: none waits for that switch.
pub(super) async fn wanted(deps: &ImportDeps) -> Result<(), sqlx::Error> {
    let allowed = deps.socket.is_some() && deps.access.allows(PLACEMENT, MOVE_FOLDERS);
    sqlx::query(
        "DELETE FROM native_file_changes
         WHERE act_id IS NULL AND (NOT $1 OR asked_at<now()-interval '1 day')",
    )
    .bind(allowed)
    .execute(&deps.pool)
    .await?;
    if !allowed || crate::core::hold::held(&deps.pool).await?.is_some() {
        return Ok(());
    }
    let rows: Vec<Row> = sqlx::query_as(sqlx::AssertSqlSafe(format!(
        "SELECT {ROW} FROM native_file_changes c WHERE c.act_id IS NULL ORDER BY c.asked_at LIMIT 20"
    )))
    .fetch_all(&deps.pool)
    .await?;
    for row in rows {
        let Some(folder) = &row.change.folder else {
            continue;
        };
        let from = folder.from.display().to_string();
        let to = folder.to.parent().map(|p| p.display().to_string());
        let mut tx = deps.journal.begin(&deps.pool).await?;
        let library = catalog::library_for_change(tx.conn(), &row.library_id).await?;
        let known = library.is_some_and(|l| {
            !l.archived
                && l.definition.choices.mode == Mode::Native
                && others(&l.definition.destinations, &from)
                    .iter()
                    .any(|d| Some(d) == to.as_ref())
        });
        if !known {
            sqlx::query("DELETE FROM native_file_changes WHERE id=$1 AND act_id IS NULL")
                .bind(&row.id)
                .execute(tx.conn())
                .await?;
            tx.commit().await?;
            continue;
        }
        let of = Of {
            library: &row.library_id,
            kind: &row.kind,
            tmdb: row.tmdb_id,
        };
        if busy(tx.conn(), of, &from).await?.is_some() {
            continue;
        }
        match queue(deps, &mut tx, of, &row.title, &row.change, &row.asked_by).await {
            Ok(()) => {
                tx.commit().await?;
            }
            Err(EnqueueError::Db(e)) => return Err(e),
            Err(e) => {
                tracing::warn!(change = %row.id, error = %e, "a folder's move was not queued")
            }
        }
    }
    Ok(())
}

// What was kept before a move ----------------------------------------------------------------------

/// A path with its folder at another place.
fn carried_to(path: &str, from: &Path, to: &Path) -> String {
    match Path::new(path).strip_prefix(from) {
        Ok(rest) => to.join(rest).display().to_string(),
        Err(_) => path.to_string(),
    }
}

/// Where something of a title that stood at `path` is now, after the moves of its folder since,
/// those taken back included.
pub(in crate::import) async fn now_at(
    conn: &mut PgConnection,
    of: Of<'_>,
    path: &str,
    since: DateTime<Utc>,
) -> Result<String, sqlx::Error> {
    type Moved = (Json<FileChange>, DateTime<Utc>, Option<DateTime<Utc>>);
    let rows: Vec<Moved> = sqlx::query_as(
        "SELECT change,done_at,undone_at FROM native_file_changes
         WHERE library_id=$1 AND kind=$2 AND tmdb_id=$3 AND action='move' AND done_at IS NOT NULL
           AND coalesce(undone_at,done_at)>$4",
    )
    .bind(of.library)
    .bind(of.kind)
    .bind(of.tmdb)
    .bind(since)
    .fetch_all(conn)
    .await?;
    let mut steps: Vec<(DateTime<Utc>, &Path, &Path)> = Vec::new();
    for (change, done, undone) in &rows {
        let Some(folder) = &change.folder else {
            continue;
        };
        steps.push((*done, &folder.from, &folder.to));
        if let Some(undone) = undone {
            steps.push((*undone, &folder.to, &folder.from));
        }
    }
    steps.retain(|s| s.0 > since);
    steps.sort_by_key(|s| s.0);
    Ok(steps
        .into_iter()
        .fold(path.to_string(), |path, (_, from, to)| {
            carried_to(&path, from, to)
        }))
}

/// Why what a title had at `path` cannot return there now: its folder is on the move, or has
/// moved since.
pub(in crate::import) async fn in_the_way(
    conn: &mut PgConnection,
    of: Of<'_>,
    path: &str,
    since: DateTime<Utc>,
) -> Result<Option<&'static str>, sqlx::Error> {
    if under_way(conn, of, Some(MOVE)).await? {
        return Ok(Some(UNDER_WAY));
    }
    Ok((now_at(conn, of, path, since).await? != path).then_some(MOVED_SINCE))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(relative: &str) -> LibraryDestination {
        serde_json::from_value(json!({"root": "/media", "relative": relative})).unwrap()
    }

    #[test]
    fn a_folder_goes_under_its_own_name_to_the_librarys_other_folders() {
        let library = [at("4k"), at("4k/kept"), at("hd")];
        let film = "/media/4k/Film (1999)";
        assert_eq!(others(&library, film), ["/media/4k/kept", "/media/hd"]);
        for (file, folder) in [
            ("/media/4k/Film (1999)/Film.mkv", Some(film)),
            ("/media/4k/Film (1999)/Season 01/E.mkv", Some(film)),
            ("/media/4k/kept/Film/F.mkv", Some("/media/4k/kept/Film")),
            ("/media/4k/Film.mkv", None),
            ("/media/other/Film/Film.mkv", None),
        ] {
            assert_eq!(folder_of(&library, file).as_deref(), folder, "{file}");
        }
        let moved = going(film, "/media/hd").unwrap();
        assert_eq!(moved.to, Path::new("/media/hd/Film (1999)"));
        assert!(going(film, "/media/4k").is_none());
        let file = "/media/4k/Film (1999)/Film.mkv";
        assert_eq!(
            carried_to(file, &moved.from, &moved.to),
            "/media/hd/Film (1999)/Film.mkv"
        );
        let other = "/media/4k/Film (1999) II/Film.mkv";
        assert_eq!(carried_to(other, &moved.from, &moved.to), other);
    }
}
