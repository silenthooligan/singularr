//! A processed file of a library Singularr manages. No manager is asked: the placement worker puts
//! the verified output in the place of the file it was made from and keeps the original, by an
//! action of its own. The output takes the original's name, so its subtitles stay beside it; only
//! the extension can change. The import pass keeps the way back of the original and asks the media
//! server to look (`import::replacements`).
use super::*;
use crate::catalog::defined;
use crate::catalog::own::{self, Own, Told};
use crate::core::model::{Area, Need};
use crate::engines::access::{PLACE, PLACEMENT, REPLACE_PROCESSED};
use crate::import::changes::folder;
use crate::processing::protections;
use singularr_core::Lane;
use singularr_platform::placement::{Content, Destination, Placement};

/// The type a plan names such a library by, where a manager's stands otherwise.
pub const LIBRARY: &str = "library";
/// The placement worker may not replace a file with its processed version.
pub const READ_ONLY: &str = "Allow replacing processed files under the placement worker.";
/// The flow writes its output to a folder.
pub const FOLDER: &str = "This flow writes to a folder. Choose one that replaces the file.";
const CHANGED_SINCE: &str = "The file or its library changed. Review a new plan.";

/// The file of the library a run was planned for, in the place of a manager's ids.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct LibraryFile {
    /// Whose acts hand the output back: the placement worker's.
    pub integration: String,
    #[serde(rename = "type")]
    pub kind: String,
    /// The library's name.
    pub name: String,
    pub library: String,
    /// `movie` or `show`.
    pub title_kind: String,
    pub tmdb: i64,
    pub title: String,
    pub season: Option<i32>,
    pub episodes: Vec<i32>,
    pub edition: Option<String>,
    /// The quality profile the movie takes with the output ([`Follow`]).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub after: Option<Follow>,
}

/// What the flow's `after` asks for in a library Singularr manages, found before the run starts:
/// the profile, and the library's folder that goes with it for the title's later imports.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Follow {
    /// The profile's id, and the name people see.
    pub profile: String,
    pub label: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub folder: Option<(String, String)>,
}

/// The profile of these a flow names: by its name, its id, or the name of the manager's profile it
/// stands for, so a flow written for Radarr's profiles still fits once the library is Singularr's.
pub(crate) fn named_profile<'a>(lanes: &[&'a Lane], asked: &str) -> Option<&'a Lane> {
    let same = |have: &str| have.trim().eq_ignore_ascii_case(asked.trim());
    let of_manager = |l: &Lane| {
        l.arr_profiles
            .iter()
            .any(|p| same(p.split_once(':').map_or(p.as_str(), |(_, name)| name)))
    };
    let first = |is: &dyn Fn(&Lane) -> bool| lanes.iter().copied().find(|l| is(l));
    first(&|l| same(&l.label))
        .or_else(|| first(&|l| same(&l.id)))
        .or_else(|| first(&of_manager))
}

/// The library's folder at this path, as its definition writes it.
pub(crate) fn folder_at(library: &defined::DefinedLibrary, path: &str) -> Option<(String, String)> {
    let path = path.trim_end_matches('/');
    let destinations = &library.definition.destinations;
    destinations
        .iter()
        .find(|d| crate::import::destination_path(d) == path)
        .map(|d| (d.root.clone(), d.relative.clone()))
}

impl LibraryFile {
    /// The file a plan's frame names, when its library is Singularr's own.
    pub fn of(frame: &Value) -> Option<LibraryFile> {
        serde_json::from_value::<LibraryFile>(frame["manager"].clone())
            .ok()
            .filter(|f| f.kind == LIBRARY && f.integration == PLACEMENT)
    }
}

/// Whether an act puts a processed file in a library Singularr manages.
pub(crate) fn is_processed(act: &Act) -> bool {
    act.kind == PLACEMENT && act.integration == PLACEMENT && act.action == REPLACE_PROCESSED
}

/// What a key needs to have a library's file replaced by its processed version: the change of the
/// library's files that every such act needs.
pub const NEED: Need<'static> = Need::change(Area::Files, "files");

/// Why the worker may not replace a library's file now, as its switches stand.
pub(crate) fn not_allowed(engines: &EngineSet) -> Option<&'static str> {
    if engines.placement_socket.is_none() {
        Some("Connect the library placement worker.")
    } else if !engines.access.allows(PLACEMENT, PLACE)
        || !engines.access.allows(PLACEMENT, REPLACE_PROCESSED)
    {
        Some(READ_ONLY)
    } else {
        None
    }
}

/// The library still holds this file of this title, read in the caller's transaction, which keeps
/// the library as it is.
async fn holds(
    conn: &mut PgConnection,
    file: &LibraryFile,
    title: i64,
    source: &str,
) -> Result<bool, sqlx::Error> {
    let found: Option<String> = sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
        "SELECT d.id FROM copies c JOIN titles t ON t.id=c.title_id
         JOIN defined_plex_sections p ON p.library=c.library_id AND p.source=c.engine
         JOIN defined_libraries d ON d.id=p.id AND NOT d.archived
              AND d.definition->'choices'->>'mode'='native'
         WHERE d.id=$1 AND c.title_id=$2 AND t.kind=$3 AND t.tmdb_id=$4
           AND c.season_number IS NOT DISTINCT FROM $5 AND c.episode_numbers=$6 AND {}=$7
         LIMIT 1 FOR SHARE OF d",
        defined::HERE
    )))
    .bind(&file.library)
    .bind(title)
    .bind(&file.title_kind)
    .bind(file.tmdb)
    .bind(file.season)
    .bind(&file.episodes)
    .bind(source)
    .fetch_optional(conn)
    .await?;
    Ok(found.is_some())
}

/// Why this file is not replaced now, with the switches, the title's protection and the library
/// held as they are until the caller's transaction ends. `None`: it may go on.
async fn refused_now(
    conn: &mut PgConnection,
    engines: &EngineSet,
    run: &Run,
    file: &LibraryFile,
) -> Result<Option<&'static str>, sqlx::Error> {
    engines.access.refresh_locked(conn, PLACEMENT).await?;
    if let Some(why) = not_allowed(engines) {
        return Ok(Some(why));
    }
    if protections::replacement_blocked(conn, &file.title_kind, file.tmdb, Some(engines)).await? {
        return Ok(Some(protections::PROTECTED));
    }
    let (Some(title), Some(source)) = (run.title_id, run.source_path.as_deref()) else {
        return Ok(Some(CHANGED_SINCE));
    };
    Ok((!holds(conn, file, title, source).await?).then_some(CHANGED_SINCE))
}

/// [`refused_now`] before the run goes to its worker, and before its output is placed.
pub(crate) async fn library_refused(
    pool: &PgPool,
    engines: &EngineSet,
    run: &Run,
    file: &LibraryFile,
) -> Result<Option<&'static str>, String> {
    let mut tx = pool.begin().await.map_err(db)?;
    let why = refused_now(&mut tx, engines, run, file).await.map_err(db)?;
    tx.commit().await.map_err(db)?;
    Ok(why)
}

/// The movie takes the profile the flow asked for, in the transaction that records its new file:
/// no search judges the one by the other's rules. A library that left meanwhile has no profile to
/// set. The title's folder goes to the profile's folder after it, where the placement worker may
/// move it. Answers what the run's page shows, with what the title had before.
pub(super) async fn follow(
    tx: &mut JournalTx,
    run: &Run,
    file: &LibraryFile,
) -> Result<Option<Value>, sqlx::Error> {
    let Some(next) = &file.after else {
        return Ok(None);
    };
    let Some(library) = defined::read(tx.conn(), &file.library).await? else {
        return Ok(None);
    };
    let before = held(tx.conn(), file).await?;
    let mut after = Own {
        profile: Some(next.profile.clone()),
        ..before.clone()
    };
    // Where the library keeps folders for its profiles, the title follows its profile there and
    // gets no folder of its own; one it has stays its own.
    let destinations = &library.definition.destinations;
    let by_profile = own::by_profile(destinations);
    let stays = by_profile && before.folder(destinations).is_some();
    if let Some((root, relative)) = next.folder.as_ref().filter(|_| !by_profile) {
        after.root = Some(root.clone());
        after.relative = Some(relative.clone());
    }
    let reason = format!(
        "Processed by {}",
        run.flow_name.as_deref().unwrap_or("a flow")
    );
    change(tx, run, file, &library, (&before, &after), &reason).await?;
    let to = next.folder.as_ref().filter(|_| !stays);
    if let (Some(to), Some(source)) = (to, run.source_path.as_deref()) {
        let of = (file.title_kind.as_str(), file.tmdb, file.title.as_str());
        let actor = run.requested_by.as_deref().unwrap_or("sync");
        folder::wish(tx.conn(), &library, of, source, to, actor).await?;
    }
    Ok(Some(
        json!({"profile": next.label, "done": true, "state": CONFIRMED,
        "before": before, "after": after}),
    ))
}

/// The original is back in its place: so is the profile the movie had with it, unless somebody
/// gave it another one since.
pub(crate) async fn give_back(tx: &mut JournalTx, act: i64) -> Result<(), sqlx::Error> {
    let run: Option<String> = sqlx::query_scalar("SELECT request->>'run' FROM acts WHERE id=$1")
        .bind(act)
        .fetch_optional(tx.conn())
        .await?
        .flatten();
    let Some(id) = run else { return Ok(()) };
    let (Some(run), Some(p)) = (
        store::run_for_update(tx.conn(), &id).await?,
        store::papers_in(tx.conn(), &id).await?,
    ) else {
        return Ok(());
    };
    let hb = Handback::of(p.handback.as_ref());
    let Some(mut done) = hb.after.clone().filter(|_| hb.writer_act == Some(act)) else {
        return Ok(());
    };
    let own = |v: &Value| serde_json::from_value::<Own>(v.clone()).ok();
    let (Some(file), Some(before), Some(after)) = (
        LibraryFile::of(&p.plan.as_ref().map(frame_of).unwrap_or(Value::Null)),
        own(&done["before"]),
        own(&done["after"]),
    ) else {
        return Ok(());
    };
    let Some(library) = defined::read(tx.conn(), &file.library).await? else {
        return Ok(());
    };
    if held(tx.conn(), &file).await? != after {
        return Ok(());
    }
    let reason = "The original file is back";
    change(tx, &run, &file, &library, (&after, &before), reason).await?;
    done["state"] = json!("returned");
    done["done"] = json!(false);
    let hb = Handback {
        after: Some(done),
        ..hb
    };
    store::set_handback(tx.conn(), &id, &hb.value()).await
}

/// What the title has of its own in the file's library now.
async fn held(conn: &mut PgConnection, file: &LibraryFile) -> Result<Own, sqlx::Error> {
    let own = own::of(conn, &file.library, &file.title_kind, &[file.tmdb]).await?;
    Ok(own.into_iter().next().unwrap_or(Own {
        tmdb: file.tmdb,
        ..Own::default()
    }))
}

async fn change(
    tx: &mut JournalTx,
    run: &Run,
    file: &LibraryFile,
    library: &defined::DefinedLibrary,
    (before, after): (&Own, &Own),
    reason: &str,
) -> Result<(), sqlx::Error> {
    let actor = run.requested_by.as_deref().unwrap_or("sync");
    let wanted = std::slice::from_ref(after);
    let changed = own::set(tx.conn(), &file.library, &file.title_kind, wanted, actor).await?;
    if changed.is_empty() {
        return Ok(());
    }
    let named = file.after.as_ref();
    let label = |id: &str| {
        named
            .filter(|n| n.profile == id)
            .map_or_else(|| id.to_string(), |n| n.label.clone())
    };
    let told = Told {
        kind: &file.title_kind,
        title_id: run.title_id,
        title: &file.title,
        library,
        before,
        after,
        actor,
        reason: Some(reason),
    };
    tx.append_one(told.event(label)).await?;
    Ok(())
}

/// The original's name with the output's own extension.
fn target(original: &Path, output: &Path) -> Option<PathBuf> {
    let ext = output.extension()?.to_str()?.to_ascii_lowercase();
    if !matches!(ext.as_str(), "mkv" | "mp4" | "m4v" | "webm" | "mov") {
        return None;
    }
    let same = original
        .extension()
        .and_then(|e| e.to_str())
        .is_some_and(|e| e.eq_ignore_ascii_case(&ext));
    if same {
        return Some(original.to_path_buf());
    }
    let stem = original.file_stem()?.to_str()?;
    Some(original.with_file_name(format!("{stem}.{ext}")))
}

/// Verify the output and ask the worker to put it in its place. Only the worker's receipt of that
/// one act closes the run.
pub(super) async fn place(
    deps: &RunsDeps,
    run: &Run,
    p: &mut Papers,
    file: &LibraryFile,
) -> Result<bool, String> {
    if let Some(why) = library_refused(&deps.pool, &deps.engines, run, file).await? {
        return new_plan(deps, run, p, why).await;
    }
    if p.plan.output.to == To::Folder {
        return new_plan(deps, run, p, FOLDER).await;
    }
    let roots = deps.roots().await;
    let Some(root) = roots
        .iter()
        .find(|r| Some(r.id.as_str()) == run.root.as_deref() && owned_run_folder(run, &r.path))
    else {
        return new_plan(deps, run, p, "Queue root unavailable").await;
    };
    let Some((path, size)) = output_of(run, &p.hb, &p.result) else {
        let why = "No verified output in the run folder";
        return fail(deps, run, &p.hb, VERIFY, why).await;
    };
    let original = PathBuf::from(run.source_path.as_deref().unwrap_or_default());
    let Some(destination) = target(&original, &path) else {
        return new_plan(deps, run, p, "The output is no video of a known type").await;
    };
    let (Ok(expected), Some(actor)) = (
        serde_json::from_value::<Content>(p.frame["source_content"].clone()),
        run.requested_by.clone(),
    ) else {
        return new_plan(deps, run, p, CHANGED_SINCE).await;
    };
    let output = match verified_output(deps, run, p, &path).await {
        Ok(content) => content,
        Err(e) => return fail_at(deps, run, &p.hb, VERIFY, e.step, &e.why).await,
    };
    let writer = Placement {
        mode: Destination::Replace,
        id: uuid::Uuid::new_v4(),
        original,
        destination,
        staged: path,
        expected: Some(expected),
        output,
        folders: 0,
        link: false,
        method: None,
    };
    let act = NewAct {
        integration: PLACEMENT.into(),
        kind: PLACEMENT.into(),
        action: REPLACE_PROCESSED.into(),
        key: format!("processed:{}:{}", run.id, writer.id),
        ask: None,
        open_key: Some(format!(
            "place:{}:{}",
            file.library,
            writer.destination.display()
        )),
        request: json!({
            "run": run.id, "phase": "place", "writer": writer,
            "name": file_name(&writer.destination.to_string_lossy()), "size": size,
            "flow": run.flow_key, "flow_name": run.flow_name, "class": run.class,
            "root": root.path, "title": file.title, "title_id": run.title_id, "file": file,
        }),
        subject: Some(("native_replacement".into(), run.id.clone())),
        actor,
        caused_by: None,
    };
    let mut tx = deps.journal.begin(&deps.pool).await.map_err(db)?;
    let Some(now) = store::run_for_update(tx.conn(), &run.id)
        .await
        .map_err(db)?
    else {
        return Ok(false);
    };
    if now.state != HANDING_BACK || now.act_id.is_some() || now.cancel_asked_at.is_some() {
        return Ok(false);
    }
    // Another act on this file (a better release, a way back) goes first.
    let id = match deps.outbox().enqueue(&mut tx, act).await {
        Ok(Enqueued::Open(_)) | Err(EnqueueError::Mismatch(_)) => return Ok(false),
        Ok(item) => item.act().id,
        Err(EnqueueError::Db(e)) => return Err(db(e)),
    };
    p.hb.import = Some(json!({"act": id, "mode": REPLACE_PROCESSED}));
    store::set_run_act(tx.conn(), &run.id, Some(id))
        .await
        .map_err(db)?;
    store::set_handback(tx.conn(), &run.id, &p.hb.value())
        .await
        .map_err(db)?;
    tx.commit().await.map_err(db)?;
    Ok(true)
}

impl HandbackActs {
    /// Everything is read again before the worker is asked, and held while it works. It also
    /// compares both whole files below its own roots.
    pub(super) async fn send_processed(&self, act: &Act) -> Delivered {
        let changed = || no(CHANGED_SINCE, REFUSED);
        let run = match self.run_of(act).await {
            Ok(run) => run,
            Err(stop) => return stop,
        };
        let Ok(Some(p)) = papers(&self.pool, &run.id).await else {
            return changed();
        };
        let (Some(file), Ok(writer)) = (
            LibraryFile::of(&p.frame),
            serde_json::from_value::<Placement>(act.request["writer"].clone()),
        ) else {
            return changed();
        };
        let (Some((output, _)), Some(source)) = (
            output_of(&run, &p.hb, &p.result),
            run.source_path.as_deref().map(Path::new),
        ) else {
            return changed();
        };
        if act.state != outbox::SENDING
            || act.request["phase"] != "place"
            || p.plan.output.to == To::Folder
            || writer.mode != Destination::Replace
            || writer.original != source
            || Some(&writer.destination) != target(source, &output).as_ref()
            || writer.staged != output
            || writer.folders != 0
            || json!(writer.expected) != p.frame["source_content"]
            || p.hb.verified.as_ref().map(|v| &v["content"]) != Some(&json!(writer.output))
            || !act.request["root"]
                .as_str()
                .is_some_and(|root| owned_run_folder(&run, root))
        {
            return changed();
        }
        // The switches, the title's protection, the library, the run and the act as they are now,
        // held through the call.
        let held = async {
            let mut tx = self.pool.begin().await?;
            if let Some(why) = refused_now(&mut tx, &self.engines, &run, &file).await? {
                return Ok(Err(why));
            }
            let open: Option<i64> = sqlx::query_scalar(
                "SELECT a.id FROM acts a JOIN processing_runs r ON r.act_id=a.id
                 WHERE a.id=$1 AND a.state='sending' AND r.id=$2 AND r.state='handing_back'
                   AND r.cancel_asked_at IS NULL FOR SHARE OF a,r",
            )
            .bind(act.id)
            .bind(&run.id)
            .fetch_optional(&mut *tx)
            .await?;
            Ok::<_, sqlx::Error>(open.map(|_| tx).ok_or(CHANGED_SINCE))
        };
        let _held = match held.await {
            Ok(Ok(tx)) => tx,
            Ok(Err(READ_ONLY)) => return no(READ_ONLY, ACCESS),
            Ok(Err(why)) => return no(why, REFUSED),
            Err(_) => return no("Cannot verify the placement settings", REFUSED),
        };
        self.submit(act).await
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_output_takes_the_original_s_name_and_only_its_own_extension() {
        let to = |original: &str, output: &str| {
            target(Path::new(original), Path::new(output)).map(|p| p.display().to_string())
        };
        let film = "/films/A Film (2001)/A Film (2001) [Bluray-1080p]-GRP";
        assert_eq!(
            to(&format!("{film}.mkv"), "/queue/work/out.mkv"),
            Some(format!("{film}.mkv"))
        );
        // The case of an extension is not a change of name.
        assert_eq!(
            to(&format!("{film}.MKV"), "/queue/work/out.mkv"),
            Some(format!("{film}.MKV"))
        );
        assert_eq!(
            to(&format!("{film}.avi"), "/queue/work/out.MKV"),
            Some(format!("{film}.mkv"))
        );
        // A name with dots keeps them, and what is no video goes nowhere.
        assert_eq!(
            to("/films/A.Film.2001.ts", "/queue/work/out.mkv"),
            Some("/films/A.Film.2001.mkv".into())
        );
        assert_eq!(to(&format!("{film}.mkv"), "/queue/work/out.txt"), None);
        assert_eq!(to(&format!("{film}.mkv"), "/queue/work/out"), None);
    }

    #[test]
    fn a_profile_is_found_by_its_name_before_its_id() {
        let mut lanes = crate::policy::ActivePolicy::builtin().policy.lanes;
        lanes.retain(|l| l.id.starts_with("movies"));
        let found = |lanes: &[Lane], asked: &str| {
            let lanes: Vec<&Lane> = lanes.iter().collect();
            named_profile(&lanes, asked).map(|l| l.id.clone())
        };
        for asked in ["movies hd ", "MOVIES-HD", "hd-1080P"] {
            assert_eq!(
                found(&lanes, asked).as_deref(),
                Some("movies-hd"),
                "{asked}"
            );
        }
        assert_eq!(found(&lanes, "UHD-4K").as_deref(), Some("movies-uhd"));
        assert_eq!(found(&lanes, "SD"), None);
        lanes[1].label = "movies-hd".into();
        assert_eq!(found(&lanes, "movies-hd").as_deref(), Some("movies-uhd"));
    }

    #[test]
    fn only_a_library_of_singularr_s_own_is_read_from_a_plan() {
        let file = json!({"integration": "placement", "type": "library", "name": "Films",
            "library": "films", "title_kind": "movie", "tmdb": 603, "title": "A Film",
            "season": null, "episodes": [], "edition": null});
        assert!(LibraryFile::of(&json!({"manager": file})).is_some());
        let mut other = file.clone();
        other["integration"] = json!("radarr");
        assert!(LibraryFile::of(&json!({"manager": other})).is_none());
        let radarr = json!({"integration": "radarr", "type": "radarr", "movie": 1, "file": 2});
        assert!(LibraryFile::of(&json!({"manager": radarr})).is_none());
        assert!(LibraryFile::of(&json!({})).is_none());
    }
}
