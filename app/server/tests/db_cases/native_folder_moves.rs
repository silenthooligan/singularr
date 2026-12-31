//! A title's folder moved to another folder of its library (#755): with everything in it, by the
//! owner's word, and back. What was kept before the move waits until the folder is back, or goes
//! after its days all the same. The placement worker runs as its own process on the test's folders.
use super::library_reading::{outside, reader};
use super::native_files::{finish, known};
use super::native_import::{
    FILM, Fx, OWNER, deps_of, feature_download, kinds_after, library, settle, video, write,
};
use super::native_monitoring_down::{applied, schema};
use super::native_place::{allow_replacement, entries, look_now, with_worker};
use super::native_replacements::{self as replaced, days_pass, held_film, read, rule};
use super::{StatusCode, TestDb, call, db, routes};
use serde_json::{Value, json};
use singularr::import;
use std::path::PathBuf;

const NAME: &str = "Fixture Film (1999) {tmdb-4242}";
const CHANGES: &str = "/api/v1/acquire/libraries/films/files/changes";
const MOVED_SINCE: &str = "The title's folder moved since. Move it back first.";

/// The movie library with a second folder, `HD`, beside `Films`.
async fn two_folders(fx: &Fx) {
    library(fx, "films", "movie", "Films", true).await;
    second_folder(fx).await;
}

async fn second_folder(fx: &Fx) {
    std::fs::create_dir_all(fx.movies.join("HD")).unwrap();
    sqlx::query(
        "UPDATE defined_libraries SET revision=revision+1,
            definition=jsonb_set(definition,'{destinations,1}',$1) WHERE id='films'",
    )
    .bind(json!({"root": fx.movies.display().to_string(), "relative": "HD"}))
    .execute(fx.pool())
    .await
    .unwrap();
}

async fn post(fx: &Fx, path: &str, body: Option<Value>) -> (StatusCode, Value) {
    let app = routes::router(fx.st.clone());
    let body = body.map(|b| b.to_string());
    let (status, _, answer) = call(&app, "POST", path, OWNER, body.as_deref()).await;
    (status, answer)
}

async fn allow(fx: &Fx, actions: Value) {
    let app = routes::router(fx.st.clone());
    let body = json!({"actions": actions}).to_string();
    let at = "/api/v1/integrations/placement";
    let (status, _, detail) = call(&app, "PATCH", at, OWNER, Some(&body)).await;
    assert_eq!(status, StatusCode::OK, "{detail}");
}

async fn review(fx: &Fx) -> Value {
    read(
        fx,
        "/api/v1/acquire/libraries/films/files?kind=movie&tmdb=4242",
    )
    .await
}

/// The owner's ask to move the film's folder from one of the library's folders to another.
fn asked(fx: &Fx, from: &str, to: &str) -> Value {
    json!({"kind": "movie", "tmdb": 4242, "action": "move",
        "folder": fx.movies.join(from).join(NAME), "to": fx.movies.join(to)})
}

async fn moved(fx: &Fx, from: &str, to: &str) {
    let (status, answer) = post(fx, CHANGES, Some(asked(fx, from, to))).await;
    assert_eq!(
        (status, &answer["queued"]),
        (StatusCode::ACCEPTED, &json!(1)),
        "{answer}"
    );
    finish(fx).await;
}

/// The newest change of the library.
async fn last(fx: &Fx) -> Value {
    read(fx, CHANGES).await["rows"][0].clone()
}

async fn undo(fx: &Fx, change: &Value) -> (StatusCode, Value) {
    let id = change["id"].as_str().unwrap();
    post(fx, &format!("/api/v1/acquire/file-changes/{id}/undo"), None).await
}

fn film_folder(fx: &Fx) -> PathBuf {
    let folder = fx.movies.join("Films").join(NAME);
    video(&folder.join(format!("{FILM}.mkv")));
    write(&folder.join(format!("{FILM}.en.srt")), b"1\n");
    write(&folder.join("extras/trailer.txt"), b"trailer");
    folder
}

#[tokio::test]
async fn a_titles_folder_moves_with_everything_in_it_and_comes_back() {
    let Some((fx, _top, _worker)) = with_worker("folder_moves").await else {
        return;
    };
    two_folders(&fx).await;
    known(&fx).await;
    let folder = film_folder(&fx);
    let there = fx.movies.join("HD").join(NAME);
    let before = entries(&folder);
    // A subtitle Singularr wrote is known by its path.
    sqlx::query(
        "INSERT INTO library_subtitles(library_id,kind,tmdb_id,title,video,video_bytes,path,language,
            source,origin,release,bytes,sha256,state) VALUES('films','movie',4242,'Fixture Film',$1,1,$2,
            'en','download','en.srt','',2,'00','written')",
    )
    .bind(folder.join(format!("{FILM}.mkv")).display().to_string())
    .bind(folder.join(format!("{FILM}.en.srt")).display().to_string())
    .execute(fx.pool())
    .await
    .unwrap();
    let subtitle = async || -> (String, String) {
        sqlx::query_as("SELECT video,path FROM library_subtitles")
            .fetch_one(fx.pool())
            .await
            .unwrap()
    };

    // The review names the library's other folder. Nothing moves before the owner allows it.
    let seen = review(&fx).await;
    assert_eq!(seen["canMove"], false, "{seen}");
    assert_eq!(seen["folders"], json!([fx.movies.join("HD")]), "{seen}");
    assert_eq!(seen["folderKept"], Value::Null, "{seen}");
    let ask = asked(&fx, "Films", "HD");
    assert_eq!(
        post(&fx, CHANGES, Some(ask.clone())).await.0,
        StatusCode::FORBIDDEN
    );
    // Renaming and deleting are other permissions.
    allow(&fx, json!({"rename-files": "act", "delete-files": "act"})).await;
    assert_eq!(
        post(&fx, CHANGES, Some(ask.clone())).await.0,
        StatusCode::FORBIDDEN
    );
    allow(&fx, json!({"move-folders": "act"})).await;

    // Only the title's own folder, and only to a folder of the library.
    let with = |key: &str, value: Value| {
        let mut body = ask.clone();
        body[key] = value;
        body
    };
    let films = json!(fx.movies.join("Films"));
    for wrong in [
        with("to", json!(fx.movies.join("Elsewhere"))),
        with("to", films.clone()),
        with("to", Value::Null),
        with("folder", films),
        with("files", json!([{"path": "a", "review": "b"}])),
        with("action", json!("rename")),
    ] {
        let (status, answer) = post(&fx, CHANGES, Some(wrong.clone())).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{wrong}: {answer}");
    }
    // A file of it in a processing run holds it.
    sqlx::query(
        "INSERT INTO processing_runs(id,integration,job_id,flow,state,created_at,raw,controller,
            class,flow_key,flow_version,source_path)
         VALUES('held','tdarr','held','flow','queued',now(),'{}',true,'hand','flow',1,$1)",
    )
    .bind(folder.join(format!("{FILM}.mkv")).display().to_string())
    .execute(fx.pool())
    .await
    .unwrap();
    let why = "A file of this title is being processed.";
    assert_eq!(review(&fx).await["folderKept"], why);
    let (status, answer) = post(&fx, CHANGES, Some(ask.clone())).await;
    assert_eq!(
        (status, &answer["detail"]),
        (StatusCode::BAD_REQUEST, &json!(why))
    );
    sqlx::query("DELETE FROM processing_runs")
        .execute(fx.pool())
        .await
        .unwrap();
    assert_eq!(entries(&folder), before);

    let (status, answer) = post(&fx, CHANGES, Some(ask.clone())).await;
    assert_eq!(status, StatusCode::ACCEPTED, "{answer}");
    // Once is enough.
    assert_eq!(
        post(&fx, CHANGES, Some(ask)).await.0,
        StatusCode::BAD_REQUEST
    );
    finish(&fx).await;
    assert!(!folder.exists());
    assert_eq!(entries(&there), before);
    let row = last(&fx).await;
    assert_eq!(
        (&row["action"], &row["state"], &row["goesAt"]),
        (&json!("move"), &json!("done"), &Value::Null),
        "{row}"
    );
    assert_eq!(row["files"][0]["name"], json!(folder), "{row}");
    assert_eq!(row["files"][0]["to"], json!(there), "{row}");
    assert_eq!(kinds_after(fx.pool(), "library_files_renamed").await, 1);
    let (of, path) = subtitle().await;
    assert!(of.starts_with(there.to_str().unwrap()), "{of}");
    assert!(path.starts_with(there.to_str().unwrap()), "{path}");
    let seen = review(&fx).await;
    assert_eq!(
        (&seen["folder"], &seen["folders"]),
        (&json!(there), &json!([fx.movies.join("Films")])),
        "{seen}"
    );

    let (status, answer) = undo(&fx, &row).await;
    assert_eq!(status, StatusCode::ACCEPTED, "{answer}");
    finish(&fx).await;
    assert!(!there.exists());
    assert_eq!(entries(&folder), before);
    assert_eq!(last(&fx).await["state"], "restored");
    assert!(subtitle().await.1.starts_with(folder.to_str().unwrap()));
    fx.db.drop_db().await;
}

/// A deleted file would come back into a folder the title has left: the folder goes back first.
#[tokio::test]
async fn a_deleted_file_waits_for_its_folder() {
    let Some((fx, _top, _worker)) = with_worker("folder_deleted").await else {
        return;
    };
    two_folders(&fx).await;
    known(&fx).await;
    allow(&fx, json!({"move-folders": "act", "delete-files": "act"})).await;
    let folder = film_folder(&fx);
    let before = entries(&folder);
    let seen = review(&fx).await;
    let file = &seen["files"][0];
    let body = json!({"kind": "movie", "tmdb": 4242, "action": "delete",
        "files": [{"path": file["path"], "review": file["review"]}]});
    let (status, answer) = post(&fx, CHANGES, Some(body)).await;
    assert_eq!(status, StatusCode::ACCEPTED, "{answer}");
    finish(&fx).await;
    let deletion = last(&fx).await;
    moved(&fx, "Films", "HD").await;
    let first = last(&fx).await;
    let (status, answer) = undo(&fx, &deletion).await;
    assert_eq!(
        (status, &answer["detail"]),
        (StatusCode::BAD_REQUEST, &json!(MOVED_SINCE))
    );
    assert!(!folder.exists());

    // Moved back by a second move, it stands where it was. The first one is no longer undone.
    moved(&fx, "HD", "Films").await;
    let (status, answer) = undo(&fx, &first).await;
    assert_eq!(
        (status, &answer["detail"]),
        (StatusCode::BAD_REQUEST, &json!(MOVED_SINCE))
    );
    let (status, answer) = undo(&fx, &deletion).await;
    assert_eq!(status, StatusCode::ACCEPTED, "{answer}");
    finish(&fx).await;
    assert_eq!(entries(&folder), before);
    fx.db.drop_db().await;
}

/// A replaced original cannot return into a folder the title has left. Its days run on: it is
/// removed beside the file at its new place.
#[tokio::test]
async fn a_replaced_original_waits_for_its_folder_and_goes_after_its_days() {
    for back in [true, false] {
        let Some((fx, _top, _worker)) = with_worker(&format!("folder_original_{back}")).await
        else {
            return;
        };
        allow_replacement(&fx, true).await;
        allow(&fx, json!({"move-folders": "act"})).await;
        let old = held_film(&fx, "MOVED1").await;
        known(&fx).await;
        rule(&fx, "films", json!({"replaceMode": "auto", "keepDays": 7})).await;
        replaced::finish(&fx).await;
        second_folder(&fx).await;
        // The import is under way until the library holds its file.
        let ask = asked(&fx, "Films", "HD");
        let (status, answer) = post(&fx, CHANGES, Some(ask)).await;
        assert_eq!(
            (status, &answer["detail"]),
            (
                StatusCode::BAD_REQUEST,
                &json!("An import of this title is under way.")
            )
        );
        let deps = deps_of(&fx.st).with_reading(&fx.st.config, reader(&fx).assess);
        look_now(&fx).await;
        settle(&deps).await;
        let list = "/api/v1/acquire/schedules/films/replacements";
        let act = read(&fx, list).await["rows"][0]["act"].clone();
        moved(&fx, "Films", "HD").await;
        let there = fx.movies.join("HD").join(NAME);
        assert!(there.exists());
        let way_back = format!("/api/v1/acquire/replacements/{act}/undo");
        let (status, answer) = post(&fx, &way_back, None).await;
        assert_eq!(
            (status, &answer["detail"]),
            (StatusCode::BAD_REQUEST, &json!(MOVED_SINCE))
        );
        if back {
            let (status, answer) = undo(&fx, &last(&fx).await).await;
            assert_eq!(status, StatusCode::ACCEPTED, "{answer}");
            finish(&fx).await;
            let (status, answer) = post(&fx, &way_back, None).await;
            assert_eq!(status, StatusCode::ACCEPTED, "{answer}");
            replaced::finish(&fx).await;
            let film = fx.movies.join("Films").join(NAME);
            let held: Vec<_> = std::fs::read_dir(film)
                .unwrap()
                .map(|e| std::fs::read(e.unwrap().path()).unwrap())
                .collect();
            assert!(held.contains(&old));
        } else {
            days_pass(&fx, 8).await;
            import::pass(&fx.deps).await.unwrap();
            let row = read(&fx, list).await["rows"][0].clone();
            assert_eq!(row["state"], "removed", "{row}");
            assert!(there.exists());
        }
        fx.db.drop_db().await;
    }
}

/// The movie library's second folder takes the titles of one quality profile.
async fn keep_for(fx: &Fx, profile: &str) {
    sqlx::query(
        "UPDATE defined_libraries SET revision=revision+1,
            definition=jsonb_set(definition,'{destinations,1,profile}',to_jsonb($1::text))
         WHERE id='films'",
    )
    .bind(profile)
    .execute(fx.pool())
    .await
    .unwrap();
}

/// The film with a quality profile, or a folder, of its own; null follows the library.
async fn give(fx: &Fx, profile: Option<&str>, folder: Option<&str>) {
    let app = routes::router(fx.st.clone());
    let body = json!({"library": "films", "profile": profile,
        "folder": folder.map(|f| fx.movies.join(f))})
    .to_string();
    let at = "/api/v1/titles/movie-4242/profile";
    let (status, _, answer) = call(&app, "PUT", at, OWNER, Some(&body)).await;
    assert_eq!(status, StatusCode::OK, "{answer}");
}

/// Every move so far: who asked for it, and whether it is done.
async fn moves(fx: &Fx) -> Vec<(String, bool)> {
    sqlx::query_as("SELECT asked_by,done_at IS NOT NULL FROM native_file_changes ORDER BY asked_at")
        .fetch_all(fx.pool())
        .await
        .unwrap()
}

/// A title given a profile the library keeps a folder for goes there with its folder, and back
/// with the profile. A folder chosen for the title itself wins.
#[tokio::test]
async fn a_titles_folder_goes_where_its_quality_profile_has_one() {
    let Some((fx, _top, _worker)) = with_worker("folder_profile").await else {
        return;
    };
    two_folders(&fx).await;
    keep_for(&fx, "movies-uhd").await;
    known(&fx).await;
    let folder = film_folder(&fx);
    let there = fx.movies.join("HD").join(NAME);
    let before = entries(&folder);
    sqlx::query(
        "WITH l AS (INSERT INTO library_folders(library_id,folder,tmdb_id,named_by)
                    VALUES('films',$1,4242,'id'))
         INSERT INTO library_files(library_id,path,folder,size_bytes,modified_at)
         VALUES('films',$1||'/film.mkv',$1,1,now())",
    )
    .bind(folder.display().to_string())
    .execute(fx.pool())
    .await
    .unwrap();

    // While the worker may not move folders, nothing waits for that switch.
    give(&fx, Some("movies-uhd"), None).await;
    finish(&fx).await;
    assert!(folder.exists() && moves(&fx).await.is_empty());

    allow(&fx, json!({"move-folders": "act"})).await;
    give(&fx, None, None).await;
    finish(&fx).await;
    assert!(folder.exists() && moves(&fx).await.is_empty());
    give(&fx, Some("movies-uhd"), None).await;
    import::pass(&fx.deps).await.unwrap();
    finish(&fx).await;
    assert_eq!(entries(&there), before);
    assert!(!folder.exists());
    let done = moves(&fx).await;
    assert_eq!(done.len(), 1, "{done:?}");
    assert!(done[0].0.starts_with("user:") && done[0].1, "{done:?}");
    // The owner takes it back, and it stays.
    let (status, answer) = undo(&fx, &last(&fx).await).await;
    assert_eq!(status, StatusCode::ACCEPTED, "{answer}");
    finish(&fx).await;
    import::pass(&fx.deps).await.unwrap();
    finish(&fx).await;
    assert_eq!(entries(&folder), before);

    // A folder of its own wins over the one of its profile.
    give(&fx, None, None).await;
    give(&fx, Some("movies-uhd"), Some("Films")).await;
    import::pass(&fx.deps).await.unwrap();
    finish(&fx).await;
    assert!(folder.exists());
    assert_eq!(moves(&fx).await.len(), 1);
    fx.db.drop_db().await;
}

/// A new title is made in the folder kept for its quality profile. One that stands in another
/// folder goes there once an import of it is in the library.
#[tokio::test]
async fn an_import_brings_a_title_to_the_folder_of_its_profile() {
    let Some((fx, _top, _worker)) = with_worker("folder_import").await else {
        return;
    };
    feature_download(&fx, "films", "KEPT1").await;
    second_folder(&fx).await;
    keep_for(&fx, "movies-hd").await;
    // Grabbed for the library as it is now.
    sqlx::query("UPDATE native_grabs SET library_revision=3")
        .execute(fx.pool())
        .await
        .unwrap();
    settle(&fx.deps).await;
    let at: Option<String> = sqlx::query_scalar("SELECT destination FROM native_import_files")
        .fetch_one(fx.pool())
        .await
        .unwrap();
    let there = fx.movies.join("HD").join(NAME);
    assert!(
        at.as_deref()
            .is_some_and(|at| at.starts_with(there.to_str().unwrap())),
        "{at:?}"
    );
    fx.db.drop_db().await;

    let Some((fx, _top, _worker)) = with_worker("folder_import_held").await else {
        return;
    };
    allow_replacement(&fx, true).await;
    allow(&fx, json!({"move-folders": "act"})).await;
    held_film(&fx, "KEPT2").await;
    known(&fx).await;
    rule(&fx, "films", json!({"replaceMode": "auto", "keepDays": 7})).await;
    replaced::finish(&fx).await;
    second_folder(&fx).await;
    keep_for(&fx, "movies-hd").await;
    let folder = fx.movies.join("Films").join(NAME);
    assert!(folder.exists() && moves(&fx).await.is_empty());
    let deps = deps_of(&fx.st).with_reading(&fx.st.config, reader(&fx).assess);
    look_now(&fx).await;
    settle(&deps).await;
    import::pass(&fx.deps).await.unwrap();
    finish(&fx).await;
    let there = fx.movies.join("HD").join(NAME);
    assert!(there.exists() && !folder.exists());
    assert_eq!(moves(&fx).await.len(), 1);
    // Read again, the folder it moved to holds nothing others put there.
    singularr::catalog::reading::pass(&reader(&fx))
        .await
        .unwrap();
    assert!(outside(&fx).await.iter().all(|(what, _)| what == "read"));
    fx.db.drop_db().await;
}

/// The way back from 0158: refused while a move is recorded, and otherwise the schema as it was.
#[tokio::test]
async fn the_down_script_of_0158_keeps_the_moves_of_folders() {
    let Some(t) = TestDb::bare("folder_moves_down").await else {
        return;
    };
    let p = &t.pool;
    db::MIGRATOR.run_to(157, p).await.unwrap();
    let before = schema(p).await;
    db::MIGRATOR.run_to(158, p).await.unwrap();
    let row =
        "INSERT INTO native_file_changes(id,act_id,library_id,kind,tmdb_id,title,action,files,
            bytes,change,asked_by)
         VALUES($1,$2,'films','movie',603,'Film',$3,'[]',0,'{}','sync')";
    let add = |id: &'static str, act: Option<i64>, action: &'static str| {
        sqlx::query(row).bind(id).bind(act).bind(action).execute(p)
    };
    add("asked", None, "move").await.unwrap();
    assert!(add("no-act", None, "delete").await.is_err());
    let act: i64 = sqlx::query_scalar(
        "INSERT INTO acts(integration,kind,action,idempotency_key,request_hash,request,actor)
         VALUES('placement','placement','move-folders','files:m','h','{}','sync') RETURNING id",
    )
    .fetch_one(p)
    .await
    .unwrap();
    add("moved", Some(act), "move").await.unwrap();
    let down = include_str!("../../rollback/0158_folder_moves.sql");
    let mut conn = p.acquire().await.unwrap();
    let refused = sqlx::raw_sql(down)
        .execute(&mut *conn)
        .await
        .unwrap_err()
        .to_string();
    assert!(
        refused.contains("Moves of folders are recorded"),
        "{refused}"
    );
    sqlx::raw_sql("ROLLBACK").execute(&mut *conn).await.unwrap();
    drop(conn);
    assert!(applied(p, 158).await);
    sqlx::query("DELETE FROM native_file_changes WHERE id='moved'")
        .execute(p)
        .await
        .unwrap();
    sqlx::raw_sql(down).execute(p).await.unwrap();
    assert!(!applied(p, 158).await);
    assert_eq!(schema(p).await, before);
    db::MIGRATOR.run_to(158, p).await.unwrap();
    assert!(applied(p, 158).await);
    t.drop_db().await;
}
