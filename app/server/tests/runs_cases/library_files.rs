//! Files of a library Singularr manages, processed (#703): no manager takes part. The placement
//! worker, the codecs and the database are real; the processor is recorded. The output takes the
//! place of the library's file, the original is kept as a replaced one's is and comes back, and a
//! rule for imports reads what Singularr imported.
use super::*;
use singularr::core::model::{Area, Grant, SINGULARR};
use singularr::import;
use singularr::processing::protections;
use singularr::processing::rules::{self, ON_IMPORT};
use singularr_sdk::testkit::Recorded;

const REPLACE: &str = "Allow replacing processed files under the placement worker.";

/// The movie of [`ruled`], held by a library Singularr manages and no manager. Its media server
/// sees the folder under another name.
async fn owned(name: &str) -> Option<Ruled> {
    owned_with(name, "").await
}

/// [`owned`], with these lines at the end of the flow's output.
async fn owned_with(name: &str, output: &str) -> Option<Ruled> {
    let r = ruled(name).await?;
    // The picture `encode_av1_for_run` checks for.
    assert!(make_movie_with_picture(
        &r.place.source(),
        "testsrc2=size=384x216:rate=25:duration=1"
    ));
    let pool = &r.t.pool;
    sqlx::raw_sql(
        "DELETE FROM copies; DELETE FROM title_engines;
         INSERT INTO engine_state (engine, kind) VALUES ('plex', 'plex') ON CONFLICT DO NOTHING;
         INSERT INTO libraries (id, name, kind, integration, section_key, machine_id, locations)
         VALUES ('plex-1', 'Films', 'movie', 'plex', '1', 'm1', '{/data/films}');",
    )
    .execute(pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO defined_libraries(id, creation_key, definition) VALUES ('films', 'films', $1)",
    )
    .bind(json!({"kind": "movie",
        "choices": {"displayName": "Films", "mode": "native", "manager": null,
                    "profile": "movies-hd", "visible": true},
        "destinations": [{"root": r.place.at("media/movies"), "relative": "",
                          "plexFolder": "/data/films"}],
        "plexSource": {"source": "plex", "machine": "m1", "section": "1", "kind": "movie"}}))
    .execute(pool)
    .await
    .unwrap();
    let held = serde_json::to_value(singularr_core::release::parse(NAME)).unwrap();
    sqlx::query(
        "INSERT INTO copies (title_id, library_id, engine, engine_title_id, engine_file_id,
                             relative_path, release_name, name_source, parsed, held, size_bytes)
         SELECT id, 'plex-1', 'plex', 9, 90, '/data/films/Film (2001)/' || $1, $1, 'file', $2, $2, $3
         FROM titles",
    )
    .bind(NAME)
    .bind(&held)
    .bind(std::fs::metadata(r.place.source()).unwrap().len() as i64)
    .execute(pool)
    .await
    .unwrap();
    // A flow whose output the test can encode.
    let steps = FLOW
        .replace("convert-hevc", "convert-av1")
        .replace("HEVC", "AV1")
        .replace("H265", "Av1")
        .replace("hevc", "av1")
        + output;
    std::fs::write(r.place.at("flows/convert-av1.toml"), steps).unwrap();
    flows::record_pinned(
        pool,
        &r.st.journal,
        &flows::read_folder(&r.place.at("flows")),
    )
    .await
    .unwrap();
    let (status, applied) = call(
        &r.app,
        "POST",
        "/api/v1/processing/flows/convert-av1/apply",
        Some(json!({})),
    )
    .await;
    assert!(status.is_success(), "{applied}");
    Some(r)
}

/// The placement worker may replace files with their processed version, or not.
async fn allow(r: &Ruled, level: Access) {
    r.st.engines
        .access
        .set_actions(
            &r.t.pool,
            &r.st.journal,
            ACTOR,
            "placement",
            &[
                ("place".to_string(), Access::Act),
                ("replace-processed".to_string(), level),
            ],
        )
        .await
        .unwrap();
}

fn ask() -> Value {
    json!({"title": "movie-603", "file": NAME, "flow": "convert-av1", "service": "tdarr"})
}

/// Process the movie by hand up to the finished encode, which nothing handed back yet: the run and
/// the output's bytes.
async fn encoded(r: &Ruled) -> (String, Vec<u8>) {
    let (status, started) = call(&r.app, "POST", "/api/v1/processing/runs", Some(ask())).await;
    assert_eq!(status, StatusCode::CREATED, "{started}");
    let id = started["run"]["id"].as_str().unwrap().to_string();
    pass(r).await;
    let waiting = wait_for(&r.t.pool, &id, "waiting").await;
    let path = waiting.queue_path.unwrap();
    assert_eq!(
        std::fs::read(&path).unwrap(),
        std::fs::read(r.place.source()).unwrap()
    );
    let folder = waiting.run_folder.unwrap();
    let bytes = encode_av1_for_run(&r.t.pool, &id, &folder, &path, &r.place.source()).await;
    r.fake.record(
        &path,
        "singularr-convert-av1-plex",
        "Not required",
        Some(&id),
    );
    r.fake.worker(None);
    (id, bytes)
}

async fn pass(r: &Ruled) {
    let deps = deps_of(&r.st, &r.place);
    let tdarr = r.st.engines.processor("tdarr").unwrap().clone();
    Box::pin(runs::pass(&deps, &tdarr)).await.unwrap();
}

/// The act on the library's file is sent and its receipt read.
async fn settled(r: &Ruled, act: i64) {
    let sent = wait_act(&r.t.pool, act, "sent").await;
    every_act(&r.st)
        .confirm(act, sent.attempts, 1)
        .await
        .unwrap();
    wait_act(&r.t.pool, act, "confirmed").await;
}

async fn read(r: &Ruled, path: &str) -> Value {
    let (status, view) = call(&r.app, "GET", path, None).await;
    assert_eq!(status, StatusCode::OK, "{view}");
    view
}

#[tokio::test]
async fn a_processed_file_takes_its_place_in_the_library_and_the_original_comes_back() {
    let Some(r) = owned("library_processed").await else {
        return;
    };
    let pool = &r.t.pool;
    let original = std::fs::read(r.place.source()).unwrap();
    // Without the worker's permission the plan says what to allow, and nothing starts.
    let (status, plan) = call(&r.app, "POST", "/api/v1/processing/plans", Some(ask())).await;
    assert_eq!(status, StatusCode::OK, "{plan}");
    assert_eq!(
        (&plan["canRun"], &plan["why"]),
        (&json!(false), &json!(REPLACE))
    );
    let (status, refused) = call(&r.app, "POST", "/api/v1/processing/runs", Some(ask())).await;
    assert_eq!(status, StatusCode::CONFLICT, "{refused}");
    allow(&r, Access::Act).await;
    let (_, plan) = call(&r.app, "POST", "/api/v1/processing/plans", Some(ask())).await;
    assert_eq!(plan["canRun"], json!(true), "{plan}");

    // A key that may process but not change the library's files is refused; with both it may.
    let processing = Grant::whole(Area::Processing);
    let narrow = key_with(&r.st, "Processing", vec![processing.clone()]).await;
    let whole = key_with(&r.st, "Both", vec![processing, Grant::whole(Area::Files)]).await;
    let start = "/api/v1/processing/runs";
    let (status, refused) = call_as(
        &r.app,
        ("authorization", &narrow),
        "POST",
        start,
        Some(ask()),
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN, "{refused}");
    let (status, started) = call_as(
        &r.app,
        ("authorization", &whole),
        "POST",
        start,
        Some(ask()),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{started}");
    cancel_run(&r.app, started["run"]["id"].as_str().unwrap()).await;

    // The whole way by hand. No manager is asked for anything.
    let (id, processed) = encoded(&r).await;
    pass(&r).await;
    let act = store::one(pool, &id)
        .await
        .unwrap()
        .unwrap()
        .act_id
        .expect("an act places the output");
    settled(&r, act).await;
    let placed = outbox::act(pool, act).await.unwrap().unwrap();
    assert_eq!(
        (placed.integration.as_str(), placed.action.as_str()),
        ("placement", "replace-processed")
    );
    pass(&r).await;
    wait_for(pool, &id, "placed").await;
    assert_eq!(std::fs::read(r.place.source()).unwrap(), processed);
    assert!(r.fake.arr.posts.lock().unwrap().is_empty());

    // The import pass keeps the way back: listed with the library's replaced files.
    let imports = imports_of(&r.st);
    import::pass(&imports).await.unwrap();
    import::pass(&imports).await.unwrap();
    let list = "/api/v1/acquire/schedules/films/replacements";
    let rows = read(&r, list).await["rows"].clone();
    assert_eq!(rows.as_array().unwrap().len(), 1, "{rows}");
    let row = &rows[0];
    assert_eq!(
        (
            &row["act"],
            &row["import"],
            &row["state"],
            &row["automatic"]
        ),
        (&json!(act), &Value::Null, &json!("kept"), &json!(false)),
        "{row}"
    );
    assert_eq!(row["reason"], json!("Processed by Convert to AV1"));
    assert_eq!(
        (&row["originalBytes"], &row["bytes"]),
        (&json!(original.len()), &json!(processed.len()))
    );
    // It is not counted as one of the day's automatic replacements.
    let by_itself: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM native_replacements WHERE automatic AND import_id IS NOT NULL",
    )
    .fetch_one(pool)
    .await
    .unwrap();
    assert_eq!(by_itself, 0);
    // The room for kept originals of the processing settings does not touch this one.
    r.st.settings.remember(
        singularr_platform::settings::INSTANCE,
        singularr::processing::handback::KEEP_ORIGINALS,
        json!(86_400),
    );
    sqlx::query("UPDATE processing_runs SET finished_at=now()-interval '2 days' WHERE id=$1")
        .bind(&id)
        .execute(pool)
        .await
        .unwrap();
    let deps = deps_of(&r.st, &r.place);
    let released = singularr::processing::handback::release_retained(&deps)
        .await
        .unwrap();
    assert_eq!(released, 0);

    // The way back, once: the original stands there again.
    let undo = format!("/api/v1/acquire/replacements/{act}/undo");
    let (status, answer) = call(&r.app, "POST", &undo, None).await;
    assert_eq!(status, StatusCode::ACCEPTED, "{answer}");
    let back: i64 =
        sqlx::query_scalar("SELECT undo_act_id FROM native_replacements WHERE act_id=$1")
            .bind(act)
            .fetch_one(pool)
            .await
            .unwrap();
    settled(&r, back).await;
    import::pass(&imports).await.unwrap();
    assert_eq!(std::fs::read(r.place.source()).unwrap(), original);
    let rows = read(&r, list).await["rows"].clone();
    assert_eq!(rows[0]["state"], json!("returned"), "{rows}");
    r.done().await;
}

/// The import pass of a server that knows the movie at TMDB and has no manager to name files as.
fn naming(r: &Ruled) -> import::ImportDeps {
    let tmdb = Recorded::new();
    tmdb.answer(
        Method::Get,
        "https://api.themoviedb.org/3/movie/603?",
        200,
        &json!({"id": 603, "title": "Film", "release_date": "2001-05-01", "runtime": null,
                "original_language": "en"})
        .to_string(),
    );
    let out = Outbound::with_transport(Allowlist::with_metadata_providers(), tmdb);
    let mut config = r.st.config.clone();
    config.tmdb_token = Some("test-token".to_string());
    let mut deps = imports_of(&r.st);
    deps.metadata = Arc::new(ProviderSet::from_config(&config, &out));
    deps.media = None;
    deps
}

/// A converted file is named by what it is now, and the subtitle beside it goes with it. Once the
/// original is back, so are both names.
#[tokio::test]
async fn a_processed_file_gets_the_name_of_what_it_is_and_takes_its_subtitle_along() {
    let Some(r) = owned("library_processed_name").await else {
        return;
    };
    let pool = &r.t.pool;
    allow(&r, Access::Act).await;
    let folder = Path::new(&r.place.source()).parent().unwrap().to_path_buf();
    let names = || {
        let mut all: Vec<String> = std::fs::read_dir(&folder)
            .unwrap()
            .map(|e| e.unwrap().file_name().into_string().unwrap())
            .collect();
        all.sort();
        all
    };
    let old = NAME.strip_suffix(".mkv").unwrap();
    std::fs::write(folder.join(format!("{old}.en.srt")), b"1\n").unwrap();
    let before = names();
    let (id, processed) = encoded(&r).await;
    pass(&r).await;
    let run = store::one(pool, &id).await.unwrap().unwrap();
    let act = run.act_id.expect("an act places the output");
    settled(&r, act).await;
    pass(&r).await;
    wait_for(pool, &id, "placed").await;
    assert_eq!(names(), before);

    let imports = naming(&r);
    let following = async || -> i64 {
        sqlx::query_scalar(
            "SELECT act_id FROM native_file_changes WHERE action='follow' AND done_at IS NULL",
        )
        .fetch_one(pool)
        .await
        .unwrap()
    };
    import::pass(&imports).await.unwrap();
    settled(&r, following().await).await;
    import::pass(&imports).await.unwrap();
    let now = names();
    assert_eq!(now.len(), 2, "{now:?}");
    let new = now[1].strip_suffix(".mkv").unwrap();
    assert!(new.starts_with("Film (2001) [Bluray-1080p]"), "{new}");
    assert!(new.contains("[AV1]") && new.contains("[Opus"), "{new}");
    assert!(!new.contains("x264") && !new.contains("DTS"), "{new}");
    assert!(new.ends_with("-GRP"), "{new}");
    assert_eq!(now[0], format!("{new}.en.srt"));
    let at = folder.join(&now[1]);
    assert_eq!(std::fs::read(&at).unwrap(), processed);
    let installed: String = sqlx::query_scalar("SELECT installed FROM native_replacements")
        .fetch_one(pool)
        .await
        .unwrap();
    assert_eq!(Path::new(&installed), at);
    // Nobody asked for the new name by itself, and nothing is left to rename.
    let renames: i64 =
        sqlx::query_scalar("SELECT count(*) FROM events WHERE kind='library_files_renamed'")
            .fetch_one(pool)
            .await
            .unwrap();
    assert_eq!(renames, 0);
    import::pass(&imports).await.unwrap();
    assert_eq!(names(), now);

    let undo = format!("/api/v1/acquire/replacements/{act}/undo");
    let (status, answer) = call(&r.app, "POST", &undo, None).await;
    assert_eq!(status, StatusCode::ACCEPTED, "{answer}");
    let back: i64 =
        sqlx::query_scalar("SELECT undo_act_id FROM native_replacements WHERE act_id=$1")
            .bind(act)
            .fetch_one(pool)
            .await
            .unwrap();
    settled(&r, back).await;
    import::pass(&imports).await.unwrap();
    settled(&r, following().await).await;
    import::pass(&imports).await.unwrap();
    assert_eq!(names(), before);
    r.done().await;
}

/// Scaled down, a movie of a 4K profile would be below its cutoff, and the search would fetch 4K
/// again: it takes the profile the flow names, with the file, and gives it back with the original.
#[tokio::test]
async fn a_processed_movie_takes_the_profile_its_flow_names_and_returns_it_with_the_original() {
    let after = "after = [{ profile = \"uhd-4k\" }]\n";
    let Some(r) = owned_with("library_profile", after).await else {
        return;
    };
    let pool = &r.t.pool;
    // The folder the controller file gives this profile is one of the library's.
    let controller = r.place.at("flows/_controller.toml");
    let mut text = std::fs::read_to_string(&controller).unwrap();
    text.push_str(&format!(
        "\n[profile_roots]\n\"Movies UHD\" = \"{}/\"\n",
        r.place.at("media/movies")
    ));
    std::fs::write(&controller, text).unwrap();
    allow(&r, Access::Act).await;
    let (_, plan) = call(&r.app, "POST", "/api/v1/processing/plans", Some(ask())).await;
    assert_eq!(plan["canRun"], json!(true), "{plan}");
    assert_eq!(
        plan["title"]["manager"]["after"],
        json!({"profile": "movies-uhd", "label": "Movies UHD",
            "folder": [r.place.at("media/movies"), ""]}),
        "{plan}"
    );
    let own = async || -> Option<(Option<String>, Option<String>)> {
        sqlx::query_as("SELECT profile, folder_root FROM native_title_profiles WHERE tmdb_id=603")
            .fetch_optional(pool)
            .await
            .unwrap()
    };
    let changes = async || -> Vec<Value> {
        sqlx::query_scalar("SELECT body FROM events WHERE kind='title_profile_changed' ORDER BY id")
            .fetch_all(pool)
            .await
            .unwrap()
    };
    let imports = imports_of(&r.st);
    let placed = async || {
        let (id, _) = encoded(&r).await;
        assert_eq!(own().await, None, "nothing changes before the file does");
        pass(&r).await;
        let act = store::one(pool, &id).await.unwrap().unwrap().act_id;
        settled(&r, act.expect("an act places the output")).await;
        let set = Some((Some("movies-uhd".into()), Some(r.place.at("media/movies"))));
        assert_eq!(own().await, set);
        pass(&r).await;
        wait_for(pool, &id, "placed").await;
        import::pass(&imports).await.unwrap();
        import::pass(&imports).await.unwrap();
        (id, act.unwrap())
    };
    let undone = async |act: i64| {
        let undo = format!("/api/v1/acquire/replacements/{act}/undo");
        let (status, answer) = call(&r.app, "POST", &undo, None).await;
        assert_eq!(status, StatusCode::ACCEPTED, "{answer}");
        let back: i64 =
            sqlx::query_scalar("SELECT undo_act_id FROM native_replacements WHERE act_id=$1")
                .bind(act)
                .fetch_one(pool)
                .await
                .unwrap();
        settled(&r, back).await;
        import::pass(&imports).await.unwrap();
    };

    let (id, act) = placed().await;
    let told = changes().await;
    assert_eq!(told.len(), 1, "{told:?}");
    assert_eq!(
        (
            &told[0]["before"]["label"],
            &told[0]["after"]["label"],
            &told[0]["reason"]
        ),
        (
            &Value::Null,
            &json!("Movies UHD"),
            &json!("Processed by Convert to AV1")
        ),
        "{told:?}"
    );
    let view = read(&r, &format!("/api/v1/processing/runs/{id}")).await;
    let shown = &view["controller"]["handback"]["after"];
    assert_eq!(
        (&shown["profile"], &shown["done"]),
        (&json!("Movies UHD"), &json!(true)),
        "{view}"
    );
    undone(act).await;
    assert_eq!(own().await, None);
    let told = changes().await;
    assert_eq!(told.len(), 2, "{told:?}");
    assert_eq!(told[1]["reason"], json!("The original file is back"));

    // A profile somebody chose since stays, whatever happens to the file.
    let (_, act) = placed().await;
    sqlx::query("UPDATE native_title_profiles SET profile='movies-hd' WHERE tmdb_id=603")
        .execute(pool)
        .await
        .unwrap();
    undone(act).await;
    assert_eq!(own().await.unwrap().0.as_deref(), Some("movies-hd"));
    r.done().await;
}

/// The movie's folder follows its profile into the folder that goes with it, where the worker may
/// move it, and goes back before the original does. Without that permission nothing waits for it.
#[tokio::test]
async fn a_processed_movies_folder_follows_its_profile_and_returns_before_the_original() {
    let after = "after = [{ profile = \"uhd-4k\" }]\n";
    let Some(r) = owned_with("library_folder", after).await else {
        return;
    };
    let pool = &r.t.pool;
    let uhd = r.place.at("media/movies/UHD");
    std::fs::create_dir_all(&uhd).unwrap();
    sqlx::query(
        "UPDATE defined_libraries SET revision=revision+1,
            definition=jsonb_set(definition,'{destinations,1}',$1) WHERE id='films'",
    )
    .bind(
        json!({"root": r.place.at("media/movies"), "relative": "UHD",
        "plexFolder": "/data/films/UHD"}),
    )
    .execute(pool)
    .await
    .unwrap();
    let controller = r.place.at("flows/_controller.toml");
    let mut text = std::fs::read_to_string(&controller).unwrap();
    text.push_str(&format!("\n[profile_roots]\n\"Movies UHD\" = \"{uhd}\"\n"));
    std::fs::write(&controller, text).unwrap();
    let original = std::fs::read(r.place.source()).unwrap();
    let source = PathBuf::from(r.place.source());
    let (folder, name) = (source.parent().unwrap(), source.file_name().unwrap());
    let there = Path::new(&uhd).join(folder.file_name().unwrap());
    let imports = imports_of(&r.st);
    // The movie processed: the act that placed it, and the bytes it has now.
    let placed = async || -> (i64, Vec<u8>) {
        let (id, bytes) = encoded(&r).await;
        pass(&r).await;
        let act = store::one(pool, &id).await.unwrap().unwrap().act_id;
        settled(&r, act.expect("an act places the output")).await;
        pass(&r).await;
        wait_for(pool, &id, "placed").await;
        import::pass(&imports).await.unwrap();
        import::pass(&imports).await.unwrap();
        (act.unwrap(), bytes)
    };
    let move_act = async || -> Vec<(String, Option<i64>, Option<i64>)> {
        sqlx::query_as("SELECT id,act_id,undo_act_id FROM native_file_changes")
            .fetch_all(pool)
            .await
            .unwrap()
    };
    let undone = async |act: i64| {
        let undo = format!("/api/v1/acquire/replacements/{act}/undo");
        let (status, answer) = call(&r.app, "POST", &undo, None).await;
        assert_eq!(status, StatusCode::ACCEPTED, "{answer}");
        let back: i64 =
            sqlx::query_scalar("SELECT undo_act_id FROM native_replacements WHERE act_id=$1")
                .bind(act)
                .fetch_one(pool)
                .await
                .unwrap();
        settled(&r, back).await;
        import::pass(&imports).await.unwrap();
        assert_eq!(std::fs::read(&source).unwrap(), original);
    };

    allow(&r, Access::Act).await;
    let (act, bytes) = placed().await;
    assert!(
        move_act().await.is_empty(),
        "nothing waits for the permission"
    );
    assert_eq!(std::fs::read(&source).unwrap(), bytes);
    undone(act).await;

    r.st.engines
        .access
        .set_actions(
            pool,
            &r.st.journal,
            ACTOR,
            "placement",
            &[("move-folders".to_string(), Access::Act)],
        )
        .await
        .unwrap();
    let (act, bytes) = placed().await;
    let asked = move_act().await;
    assert_eq!(asked.len(), 1, "{asked:?}");
    settled(&r, asked[0].1.expect("its act is queued")).await;
    import::pass(&imports).await.unwrap();
    assert!(!folder.exists());
    assert_eq!(std::fs::read(there.join(name)).unwrap(), bytes);

    // The original cannot return into a folder that is gone: the folder goes back first.
    let undo = format!("/api/v1/acquire/replacements/{act}/undo");
    let (status, answer) = call(&r.app, "POST", &undo, None).await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{answer}");
    assert_eq!(
        answer["detail"],
        "The title's folder moved since. Move it back first."
    );
    let undo = format!("/api/v1/acquire/file-changes/{}/undo", asked[0].0);
    let (status, answer) = call(&r.app, "POST", &undo, None).await;
    assert_eq!(status, StatusCode::ACCEPTED, "{answer}");
    let back = move_act().await[0].2.expect("its way back is queued");
    settled(&r, back).await;
    import::pass(&imports).await.unwrap();
    assert_eq!(std::fs::read(&source).unwrap(), bytes);
    undone(act).await;
    let own: i64 = sqlx::query_scalar("SELECT count(*) FROM native_title_profiles")
        .fetch_one(pool)
        .await
        .unwrap();
    assert_eq!(own, 0, "the profile went back with the original");
    assert_eq!(move_act().await.len(), 1);
    r.done().await;
}

#[tokio::test]
async fn a_flow_that_names_no_profile_here_starts_nothing() {
    let after = "after = [{ profile = \"HD-480p\" }]\n";
    let Some(r) = owned_with("library_no_profile", after).await else {
        return;
    };
    allow(&r, Access::Act).await;
    let (_, plan) = call(&r.app, "POST", "/api/v1/processing/plans", Some(ask())).await;
    assert_eq!(
        (&plan["canRun"], &plan["why"]),
        (&json!(false), &json!("No quality profile HD-480p")),
        "{plan}"
    );
    let (status, refused) = call(&r.app, "POST", "/api/v1/processing/runs", Some(ask())).await;
    assert_eq!(status, StatusCode::CONFLICT, "{refused}");
    r.done().await;
}

#[tokio::test]
async fn a_processed_file_is_not_placed_once_something_changed() {
    let Some(r) = owned("library_refused").await else {
        return;
    };
    let pool = &r.t.pool;
    let kept = std::fs::read(r.place.source()).unwrap();
    allow(&r, Access::Act).await;
    // The permission withdrawn while the processor worked.
    let (id, _) = encoded(&r).await;
    allow(&r, Access::Read).await;
    pass(&r).await;
    let run = wait_for(pool, &id, "refused").await;
    assert_eq!((run.act_id, run.detail.as_deref()), (None, Some(REPLACE)));
    allow(&r, Access::Act).await;
    // The title protected meanwhile.
    let (id, _) = encoded(&r).await;
    protections::set(pool, &r.st.journal, "movie", 603, None, ACTOR)
        .await
        .unwrap();
    pass(&r).await;
    let run = wait_for(pool, &id, "refused").await;
    assert_eq!(
        (run.act_id, run.detail.as_deref()),
        (None, Some(protections::PROTECTED))
    );
    assert_eq!(std::fs::read(r.place.source()).unwrap(), kept);
    sqlx::query("DELETE FROM processing_protections")
        .execute(pool)
        .await
        .unwrap();
    // Another tool changed the library's file: the worker compares it whole and leaves both.
    let (id, _) = encoded(&r).await;
    let mut other = kept.clone();
    let at = other.len() / 2;
    for byte in &mut other[at..at + 64] {
        *byte = !*byte;
    }
    std::fs::write(r.place.source(), &other).unwrap();
    pass(&r).await;
    if let Some(act) = store::one(pool, &id).await.unwrap().unwrap().act_id {
        wait_act(pool, act, "failed").await;
    }
    pass(&r).await;
    let run = store::one(pool, &id).await.unwrap().unwrap();
    assert!(
        matches!(run.state.as_str(), "refused" | "failed"),
        "{} {:?}",
        run.state,
        run.detail
    );
    assert_eq!(std::fs::read(r.place.source()).unwrap(), other);
    let replaced: i64 = sqlx::query_scalar("SELECT count(*) FROM native_replacements")
        .fetch_one(pool)
        .await
        .unwrap();
    assert_eq!(replaced, 0);
    r.done().await;
}

#[tokio::test]
async fn a_rule_for_imports_queues_what_singularr_imported() {
    use singularr::processing::triggers::Starter;
    let Some(r) = owned("library_rule").await else {
        return;
    };
    let pool = &r.t.pool;
    allow(&r, Access::Act).await;
    let starter = singularr::api::processing_runs::RuleStarter(r.st.clone());
    let policy = ActivePolicy::builtin().policy;
    let outbox = r.st.outbox();
    let read = async || {
        rules::import_pass_with(
            pool,
            &r.st.journal,
            &r.st.engines,
            &policy,
            true,
            &outbox,
            Some(&starter as &dyn Starter),
        )
        .await
        .unwrap();
    };
    // The first pass only marks where the rules start to read.
    read().await;
    let imported = async || {
        let copy: i64 = sqlx::query_scalar("SELECT id FROM copies")
            .fetch_one(pool)
            .await
            .unwrap();
        let mut tx = r.st.journal.begin(pool).await.unwrap();
        tx.append_one(singularr::core::journal::event(
            "copy_imported",
            "copy",
            copy.to_string(),
            "system:imports",
            json!({"copy_id": copy}),
        ))
        .await
        .unwrap();
        tx.commit().await.unwrap();
        read().await;
    };
    // A key that may not change the library's files holds its rule's file, with why.
    let key = key_with(
        &r.st,
        "Rules",
        vec![Grant::only(
            Area::Processing,
            &[(SINGULARR, &["rules", "runs"]), ("tdarr", &["enqueue"])],
        )],
    )
    .await;
    let held = r
        .rule(("authorization", &key), "By a key", ON_IMPORT, &["plex-1"])
        .await;
    imported().await;
    let (path, outcome, detail, run) = r.newest(held).await;
    assert_eq!(
        (path, outcome.as_str(), run),
        (r.place.source(), "held", None),
        "{detail:?}"
    );
    assert!(
        detail
            .as_deref()
            .is_some_and(|d| d.starts_with("Not in the key's grants")),
        "{detail:?}"
    );
    // The owner's rule queues one run of the file as it lies on this host.
    let rule = r.rule(OWNER, "Convert", ON_IMPORT, &["plex-1"]).await;
    imported().await;
    let (path, outcome, detail, run) = r.newest(rule).await;
    assert_eq!(
        (path, outcome.as_str()),
        (r.place.source(), "queued"),
        "{detail:?}"
    );
    let run = store::one(pool, &run.unwrap()).await.unwrap().unwrap();
    assert_eq!(run.class.as_deref(), Some("rule"));
    let frame = store::papers(pool, &run.id)
        .await
        .unwrap()
        .unwrap()
        .plan
        .unwrap()["frame"]["manager"]
        .clone();
    assert_eq!(
        (&frame["type"], &frame["library"], &frame["tmdb"]),
        (&json!("library"), &json!("films"), &json!(603)),
        "{frame}"
    );
    r.done().await;
}
