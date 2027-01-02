//! What stands beside a library's file goes with it when another file takes its place.
//!
//! - **A better release took it** ([`beside`]): the subtitles and artwork under the old file's name
//!   are kept with the original, for as long as it is, and come back with it. No player would match
//!   them to the new file.
//! - **Its processed version took it**: the file gets the name its library gives it now, with the
//!   codecs it has since, and what carries the old name gets the new one with it.
//! - **The original came back**: so does what was kept with it. What was added beside the other
//!   file meanwhile is set aside, or named after the original when both are the same picture.
//!
//! Each is one more change of a title's files, sent by the same act, and none the owner asked for:
//! the switch of the replacement it follows allows it, and no page lists it.
use super::folder::{Of, now_at, under_way};
use super::*;
use crate::processing::model::OPEN_STATES;

/// The change's action in its record.
pub const FOLLOW: &str = "follow";
/// A change `c` that set files aside with a replaced one, as SQL. The others gave new names.
pub(super) const KEPT: &str = "(c.action='follow' AND c.files->0->>'to' IS NULL)";
/// Files set aside in one change: their paths fit the worker's request.
const ASIDE: usize = 20;

#[derive(Debug, sqlx::FromRow)]
struct Replaced {
    act_id: i64,
    /// A processing run's output took the original's place, not an import's file.
    processed: bool,
    library_id: String,
    kind: String,
    tmdb_id: i64,
    title: String,
    season: Option<i32>,
    episodes: Vec<i32>,
    original: String,
    installed: String,
    undone: bool,
    since: DateTime<Utc>,
}

impl Replaced {
    fn of(&self) -> Of<'_> {
        Of {
            library: &self.library_id,
            kind: &self.kind,
            tmdb: self.tmdb_id,
        }
    }

    /// The name that left and the one there now.
    fn names(&self) -> (&str, &str) {
        if self.undone {
            (&self.installed, &self.original)
        } else {
            (&self.original, &self.installed)
        }
    }
}

/// One change to queue, and the files its record names.
struct Beside {
    change: FileChange,
    files: Vec<ChangedFile>,
    /// What it sets aside.
    bytes: i64,
}

/// Everything that stands beside a file replaced or returned since the last look. Each such file is
/// named to `touched`.
pub(super) async fn pass(deps: &ImportDeps, touched: &mut Touched) -> Result<(), sqlx::Error> {
    let due: Vec<Replaced> = sqlx::query_as(
        "SELECT r.act_id,r.import_id IS NULL AS processed,r.library_id,r.kind,r.tmdb_id,r.title,
            r.season,r.episodes,r.original,r.installed,r.undone_at IS NOT NULL AS undone,
            coalesce(r.undone_at,r.replaced_at) AS since
         FROM native_replacements r JOIN defined_libraries d ON d.id=r.library_id AND NOT d.archived
              AND d.definition->'choices'->>'mode'='native'
         WHERE r.follow_at<=now() AND (r.undone_at IS NOT NULL OR NOT EXISTS (SELECT FROM acts a
            WHERE a.id=r.undo_act_id AND a.state NOT IN ('failed','cancelled')))
         ORDER BY r.follow_at,r.act_id LIMIT 20",
    )
    .fetch_all(&deps.pool)
    .await?;
    for r in due {
        if !replacements::may(&deps.access, r.processed) {
            continue;
        }
        {
            let mut conn = deps.pool.acquire().await?;
            if under_way(&mut conn, r.of(), None).await? || processing(&mut conn, &r).await? {
                continue;
            }
        }
        match beside(deps, &r).await? {
            Ok(sets) => {
                let of_library = touched.entry(r.library_id.clone()).or_default();
                of_library.extend([r.original.clone(), r.installed.clone()]);
                queue(deps, &r, sets).await?;
            }
            Err(why) => {
                tracing::info!(act = r.act_id, title = %r.title, why, "the files beside a replaced one wait");
                // A record or a folder that cannot be read now: later, for a week.
                sqlx::query(
                    "UPDATE native_replacements SET follow_at=CASE
                        WHEN coalesce(undone_at,replaced_at)>now()-interval '7 days'
                        THEN now()+interval '1 hour' END WHERE act_id=$1",
                )
                .bind(r.act_id)
                .execute(&deps.pool)
                .await?;
            }
        }
    }
    Ok(())
}

/// Whether a processing run is at the file that is in the place now.
async fn processing(conn: &mut PgConnection, r: &Replaced) -> Result<bool, sqlx::Error> {
    sqlx::query_scalar(
        "SELECT EXISTS (SELECT FROM processing_runs WHERE state=ANY($1) AND source_path=ANY($2))",
    )
    .bind(OPEN_STATES.as_slice())
    .bind([&r.original, &r.installed])
    .fetch_one(conn)
    .await
}

/// The subtitles beside a library's video that Singularr wrote: they follow an import's file by
/// their own records ([`subtitles`]).
async fn written(
    deps: &ImportDeps,
    library: &str,
    video: &str,
) -> Result<HashSet<String>, sqlx::Error> {
    let paths: Vec<String> = sqlx::query_scalar(
        "SELECT path FROM library_subtitles WHERE library_id=$1 AND video=$2 AND path IS NOT NULL
           AND state IN ('waiting','written','removing')",
    )
    .bind(library)
    .bind(video)
    .fetch_all(&deps.pool)
    .await?;
    Ok(paths.into_iter().collect())
}

/// What is to move now, from the disk and the subtitles' records. `Err`: why nobody can tell yet.
async fn beside(
    deps: &ImportDeps,
    r: &Replaced,
) -> Result<Result<Vec<Beside>, String>, sqlx::Error> {
    let (gone, here) = {
        let (gone, here) = r.names();
        let mut conn = deps.pool.acquire().await?;
        (
            now_at(&mut conn, r.of(), gone, r.since).await?,
            now_at(&mut conn, r.of(), here, r.since).await?,
        )
    };
    let processed_now = r.processed && !r.undone;
    let at = if processed_now { &here } else { &gone };
    let Some(root) = root_of(deps, &r.library_id, at).await? else {
        return Ok(Ok(Vec::new()));
    };
    let below = &at[root.len() + 1..];
    let (folder, name) = below.rsplit_once('/').unwrap_or(("", below));
    let listed = {
        let (root, folder) = (root.clone(), folder.to_string());
        blocking(move || tree::held::list(Path::new(&root), &folder, examine::ENTRIES)).await
    };
    let Ok(Ok(entries)) = listed else {
        return Ok(Err(name::UNAVAILABLE.to_string()));
    };
    let entries = entries.unwrap_or_default();
    let mut videos: Vec<&str> = entries
        .iter()
        .filter(|e| video(e))
        .map(|e| e.relative.as_str())
        .collect();
    // Its name is another file's again, or the processed file was changed since by something else.
    if videos.contains(&name) != processed_now {
        return Ok(Ok(Vec::new()));
    }
    if !processed_now {
        videos.push(name);
    }
    let ours = if r.processed {
        HashSet::new()
    } else {
        written(deps, &r.library_id, at).await?
    };
    let beside: Vec<&str> = entries
        .iter()
        .filter(|e| e.kind == EntryKind::File && !video(e))
        .map(|e| e.relative.as_str())
        .filter(|f| carried(f, &videos) == Some(name))
        .filter(|f| !ours.contains(&format!("{root}/{}", join(folder, f))))
        .collect();
    let rest = |f: &str| f[stem(name).len()..].to_string();
    let to = if processed_now {
        match name_now(deps, r, &here).await? {
            Ok(Some(to)) if to != name => to,
            Ok(_) => return Ok(Ok(Vec::new())),
            Err(why) => return Ok(Err(why)),
        }
    } else {
        here.rsplit('/').next().unwrap_or_default().to_string()
    };
    // The same picture under another name: what belongs to one belongs to the other.
    if r.processed {
        let mut names: Vec<(String, Option<String>)> = Vec::new();
        names.extend(processed_now.then(|| (name.to_string(), Some(to.clone()))));
        names.extend(
            beside
                .iter()
                .map(|f| (f.to_string(), Some(format!("{}{}", stem(&to), rest(f))))),
        );
        let taken = |to: &str| {
            entries.iter().any(|e| {
                e.relative.eq_ignore_ascii_case(to) && !names.iter().any(|(f, _)| *f == e.relative)
            })
        };
        let wanted = names.iter().filter_map(|(_, to)| to.as_deref());
        if names.is_empty() || wanted.clone().any(|n| taken(n) || name::usable(n).is_err()) {
            return Ok(Ok(Vec::new()));
        }
        return Ok(set(r, &root, folder, names, &beside).await.map(|s| vec![s]));
    }
    let mut out = Vec::new();
    for part in beside.chunks(ASIDE) {
        let names = part.iter().map(|f| (f.to_string(), None)).collect();
        match set(r, &root, folder, names, &[]).await {
            Ok(set) => out.push(set),
            Err(why) => return Ok(Err(why)),
        }
    }
    Ok(Ok(out))
}

/// The library root a path lies below.
async fn root_of(
    deps: &ImportDeps,
    library: &str,
    path: &str,
) -> Result<Option<String>, sqlx::Error> {
    let mut conn = deps.pool.acquire().await?;
    Ok(defined::read(&mut conn, library)
        .await?
        .and_then(|l| root_above(&l, path)))
}

/// The name the library gives a processed file now. `Ok(None)`: it has none to give.
async fn name_now(
    deps: &ImportDeps,
    r: &Replaced,
    path: &str,
) -> Result<Result<Option<String>, String>, sqlx::Error> {
    let kind = if r.kind == TitleKind::Show.as_str() {
        TitleKind::Show
    } else {
        TitleKind::Movie
    };
    let given = Given::default();
    let looked = look(
        deps,
        &r.library_id,
        kind,
        r.tmdb_id,
        r.season,
        &given,
        Some(ACTOR),
    );
    let view = match looked.await {
        Ok(looked) => looked.view,
        Err(AppError::Db(e)) => return Err(e),
        Err(e) => return Ok(Err(e.to_string())),
    };
    if let Some(why) = view.problem {
        return Ok(Err(why));
    }
    Ok(match view.files.into_iter().find(|f| f.path == path) {
        None => Ok(None),
        // Its original is kept, which holds only a rename the owner asks for.
        Some(f) => match (f.proposed, f.reason) {
            (_, Some(why)) if why == IMPORTING => Err(why),
            (Some(to), _) => Ok(Some(to)),
            (None, Some(why)) => Err(why),
            (None, None) => Ok(None),
        },
    })
}

/// The files as they are now, for the worker, and their record: the video with what goes with it,
/// or each file by itself.
async fn set(
    r: &Replaced,
    root: &str,
    folder: &str,
    names: Vec<(String, Option<String>)>,
    beside: &[&str],
) -> Result<Beside, String> {
    let (root, folder) = (root.to_string(), folder.to_string());
    let asked = names.clone();
    let moved = blocking(move || {
        let full = |name: &str| PathBuf::from(format!("{root}/{}", join(&folder, name)));
        asked
            .iter()
            .map(|(from, to)| {
                let file = tree::held::open(Path::new(&root), &join(&folder, from)).ok()?;
                Some(Moved {
                    from: full(from),
                    to: to.as_deref().map(full),
                    bytes: file.metadata().ok()?.len(),
                    print: sampled_print(&file).ok()?,
                })
            })
            .collect::<Option<Vec<Moved>>>()
    })
    .await
    .ok()
    .flatten()
    .ok_or_else(|| name::UNAVAILABLE.to_string())?;
    let size = |i: usize| i64::try_from(moved[i].bytes).unwrap_or(i64::MAX);
    let renamed = names.iter().any(|(_, to)| to.is_some());
    // The video's record names the rest as what goes with it.
    let with = names
        .first()
        .is_some_and(|(f, _)| !beside.contains(&f.as_str()))
        && renamed;
    let files = names
        .iter()
        .enumerate()
        .take(if with { 1 } else { names.len() })
        .map(|(i, (from, to))| ChangedFile {
            name: from.clone(),
            to: to.clone(),
            size: size(i),
            season: r.season,
            episodes: r.episodes.clone(),
            edition: None,
            corrected: None,
            companions: beside
                .iter()
                .filter(|_| with)
                .map(|f| f.to_string())
                .collect(),
        })
        .collect();
    let bytes = if renamed {
        0
    } else {
        (0..moved.len()).map(size).sum()
    };
    let change = FileChange {
        id: Uuid::new_v4(),
        files: moved,
        folder: None,
        folders: 0,
    };
    if !change.fits() {
        return Err("Too many files carry its name".to_string());
    }
    Ok(Beside {
        change,
        files,
        bytes,
    })
}

/// The changes and what comes back with an original, while the replacement still stands as it was
/// read.
async fn queue(deps: &ImportDeps, r: &Replaced, sets: Vec<Beside>) -> Result<(), sqlx::Error> {
    let mut tx = deps.journal.begin(&deps.pool).await?;
    let same: Option<bool> = sqlx::query_scalar(
        "SELECT (undone_at IS NOT NULL)=$2 AND installed=$3 FROM native_replacements
         WHERE act_id=$1 AND follow_at IS NOT NULL FOR UPDATE",
    )
    .bind(r.act_id)
    .bind(r.undone)
    .bind(&r.installed)
    .fetch_optional(tx.conn())
    .await?;
    if same != Some(true) || under_way(tx.conn(), r.of(), None).await? {
        return Ok(());
    }
    if r.undone {
        let kept: Vec<String> = sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
            "SELECT c.id FROM native_file_changes c WHERE c.replacement=$1 AND {KEPT}
               AND c.asked_at<$2 AND c.done_at IS NOT NULL AND c.undone_at IS NULL AND c.purged_at IS NULL ORDER BY c.act_id"
        )))
        .bind(r.act_id)
        .bind(r.since)
        .fetch_all(tx.conn())
        .await?;
        for id in kept {
            match ask_back(deps, &mut tx, &id, ACTOR).await {
                Ok(()) => {}
                Err(AppError::Db(e)) => return Err(e),
                Err(e) => {
                    tracing::warn!(change = %id, error = %e, "the files kept with an original did not come back");
                }
            }
        }
    }
    for set in sets {
        insert(deps, &mut tx, r, set).await?;
    }
    sqlx::query("UPDATE native_replacements SET follow_at=NULL WHERE act_id=$1")
        .bind(r.act_id)
        .execute(tx.conn())
        .await?;
    tx.commit().await?;
    Ok(())
}

async fn insert(
    deps: &ImportDeps,
    tx: &mut JournalTx,
    r: &Replaced,
    set: Beside,
) -> Result<(), sqlx::Error> {
    let id = set.change.id.to_string();
    let act = NewAct {
        integration: PLACEMENT.into(),
        kind: PLACEMENT.into(),
        action: RENAME_FILES.into(),
        key: format!("files:{id}"),
        ask: None,
        open_key: None,
        request: json!({
            "change": set.change, "of": FOLLOW, "processed": r.processed, "library": r.library_id,
            "kind": r.kind, "tmdb_id": r.tmdb_id, "title": r.title,
            "files": set.files.iter().map(|f| &f.name).collect::<Vec<_>>(),
        }),
        subject: Some((SUBJECT.to_string(), id.clone())),
        actor: ACTOR.into(),
        caused_by: None,
    };
    let act = match deps.outbox.enqueue(tx, act).await {
        Ok(Enqueued::New(a) | Enqueued::Same(a) | Enqueued::Open(a)) => a.id,
        // The change's own fresh ID names no other.
        Err(EnqueueError::Mismatch(_)) => return Ok(()),
        Err(EnqueueError::Db(e)) => return Err(e),
    };
    sqlx::query(
        "INSERT INTO native_file_changes(id,act_id,library_id,kind,tmdb_id,title,action,files,
            bytes,change,asked_by,replacement) VALUES($1,$2,$3,$4,$5,$6,$7,$8,$9,$10,$11,$12)",
    )
    .bind(&id)
    .bind(act)
    .bind(&r.library_id)
    .bind(&r.kind)
    .bind(r.tmdb_id)
    .bind(&r.title)
    .bind(FOLLOW)
    .bind(json!(set.files))
    .bind(set.bytes)
    .bind(json!(set.change))
    .bind(ACTOR)
    .bind(r.act_id)
    .execute(tx.conn())
    .await
    .map(|_| ())
}

/// The worker finished a change that followed a replacement: the replacement's file is known by
/// its new name, and so is each subtitle that moved.
pub(super) async fn done(conn: &mut PgConnection, change: &FileChange) -> Result<(), sqlx::Error> {
    let id = change.id.to_string();
    for (from, to) in change
        .files
        .iter()
        .filter_map(|f| Some((&f.from, f.to.as_ref()?)))
    {
        let (from, to) = (from.display().to_string(), to.display().to_string());
        sqlx::query(
            "UPDATE native_replacements r SET installed=$3 FROM native_file_changes c
             WHERE c.id=$1 AND r.act_id=c.replacement AND r.undone_at IS NULL AND r.installed=$2",
        )
        .bind(&id)
        .bind(&from)
        .bind(&to)
        .execute(&mut *conn)
        .await?;
        sqlx::query("UPDATE library_subtitles SET path=$2 WHERE path=$1 AND state<>'aside'")
            .bind(&from)
            .bind(&to)
            .execute(&mut *conn)
            .await?;
    }
    Ok(())
}
