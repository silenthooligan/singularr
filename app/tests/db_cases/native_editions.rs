//! The editions of a movie in a Native library (#793): one held keeps its place whatever says which
//! edition it is, a file of another length waits for the owner, and the owner can say which edition
//! a file is and take that back. The placement worker runs as its own process.
use super::manager_history::{answer, run};
use super::native_files::{allow, finish, known, monitor, names};
use super::native_import::{FFMPEG, FILM, Fx, OWNER, feature_download, library, only, settle};
use super::native_import::{fixture_with, kinds_after, video};
use super::native_place::{allow_replacement, upgrade_request, with_worker};
use super::native_replacements::{self, read, rule};
use super::*;
use serde_json::{Value, json};
use std::path::{Path, PathBuf};

const FILES: &str = "/api/v1/acquire/libraries/films/files";
const PLAIN: &str = "Fixture Film (1999) [WEBDL-720p]-OLD.mkv";

fn folder(fx: &Fx) -> PathBuf {
    fx.movies.join("Films/Fixture Film (1999) {tmdb-4242}")
}

/// A video of this many seconds, one small picture a second.
fn lasting(path: &Path, seconds: u32) {
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    let made = std::process::Command::new(FFMPEG)
        .args([
            "-hide_banner",
            "-v",
            "error",
            "-nostdin",
            "-y",
            "-f",
            "lavfi",
            "-i",
        ])
        .arg(format!("testsrc2=size=320x240:rate=1:duration={seconds}"))
        .args(["-f", "lavfi", "-i"])
        .arg(format!(
            "sine=frequency=1000:sample_rate=8000:duration={seconds}"
        ))
        .args([
            "-c:v",
            "ffv1",
            "-c:a",
            "flac",
            "-metadata:s:a:0",
            "language=eng",
        ])
        .arg(path)
        .status()
        .expect("ffmpeg runs");
    assert!(made.success(), "ffmpeg made the test video");
}

async fn wanted(fx: &Fx) -> Vec<String> {
    sqlx::query_scalar(
        "SELECT key FROM native_title_editions WHERE library_id='films' ORDER BY key",
    )
    .fetch_all(fx.pool())
    .await
    .unwrap()
}

/// The edition the owner gave a file, and whether its row is there.
async fn given(fx: &Fx, file: &str) -> Option<String> {
    sqlx::query_scalar("SELECT edition_set FROM file_releases WHERE file=$1")
        .bind(file)
        .fetch_optional(fx.pool())
        .await
        .unwrap()
        .flatten()
}

async fn sent(fx: &Fx, path: &str, body: &Value, expected: StatusCode) -> Value {
    let app = routes::router(fx.st.clone());
    let (status, _, answer) = call(&app, "POST", path, OWNER, Some(&body.to_string())).await;
    assert_eq!(status, expected, "{answer}");
    answer
}

/// The library's file of the film as the owner sees it once it is said to be this edition.
async fn reviewed(fx: &Fx, path: &str, edition: &str) -> Value {
    let file: String = path.bytes().map(|b| format!("%{b:02X}")).collect();
    let query = format!("kind=movie&tmdb=4242&file={file}&edition={edition}");
    read(fx, &format!("{FILES}?{query}")).await["files"][0].clone()
}

async fn corrected(fx: &Fx, file: &Value, edition: &str, expected: StatusCode) -> Value {
    let body = json!({"kind": "movie", "tmdb": 4242, "season": null, "action": "rename",
        "files": [{"path": file["path"], "review": file["review"], "edition": edition}]});
    sent(fx, &format!("{FILES}/changes"), &body, expected).await
}

/// A file whose name says nothing is the Extended by the record kept of it: a plain release does
/// not compete with it, and stands beside it.
#[tokio::test]
async fn a_plain_release_never_takes_the_place_of_an_edition_only_the_record_names() {
    let Some(fx) = fixture_with("editions_record", &[]).await else {
        return;
    };
    known(&fx).await;
    video(&folder(&fx).join(PLAIN));
    sqlx::query(
        "INSERT INTO file_releases (title_id, file, made_from, made_edition)
         SELECT id, $1, 'Fixture.Film.1999.Extended.1080p.WEB-DL-GRP', 'Extended'
           FROM titles WHERE tmdb_id = 4242",
    )
    .bind(PLAIN)
    .execute(fx.pool())
    .await
    .unwrap();
    feature_download(&fx, "films", "EDIT1").await;
    settle(&fx.deps).await;
    let (row, files) = only(fx.pool()).await;
    let f = super::native_import::file(&files, &format!("{FILM}.mkv"));
    assert_eq!(
        (row.state.as_str(), f.decided().unwrap().outcome.as_str()),
        ("named", "edition_not_held"),
        "{files:?}"
    );
    fx.db.drop_db().await;
}

/// 170 seconds against 100: most likely another edition. A library that replaces files by itself
/// leaves it to the owner, who sees both lengths and can take it.
#[tokio::test]
async fn a_file_of_another_length_waits_for_the_owner() {
    let Some((fx, _top, _worker)) = with_worker("editions_length").await else {
        return;
    };
    allow_replacement(&fx, true).await;
    known(&fx).await;
    lasting(&folder(&fx).join(PLAIN), 100);
    feature_download(&fx, "films", "EDIT2").await;
    lasting(&fx.downloads.join(FILM).join(format!("{FILM}.mkv")), 170);
    rule(
        &fx,
        "films",
        json!({"replaceMode": "auto", "replaceLimit": 5}),
    )
    .await;
    settle(&fx.deps).await;
    let (row, files) = only(fx.pool()).await;
    assert_eq!(
        (row.state.as_str(), row.wait_reason.as_deref()),
        ("decided", Some("Different running time")),
        "{files:?}"
    );
    native_replacements::finish(&fx).await;
    let before = names(&folder(&fx));
    assert_eq!(before, [PLAIN], "nothing was replaced");
    let review = upgrade_request(&fx, Value::Null, StatusCode::OK).await;
    assert_eq!(
        review["lengths"],
        json!({"file": 170, "held": 100}),
        "{review}"
    );
    upgrade_request(&fx, review, StatusCode::OK).await;
    native_replacements::finish(&fx).await;
    let now = names(&folder(&fx));
    assert!(now.len() == 1 && now[0].contains("WEBDL-1080p"), "{now:?}");
    fx.db.drop_db().await;
}

/// The owner says that the file is the Director's Cut: the review shows the name it gets, the
/// change writes it, the library wants that edition, and taking it back undoes all of it.
#[tokio::test]
async fn an_edition_set_by_hand_is_in_the_name_kept_and_taken_back() {
    let Some((fx, _top, _worker)) = with_worker("editions_hand").await else {
        return;
    };
    library(&fx, "films", "movie", "Films", true).await;
    known(&fx).await;
    monitor(&fx, "films", "movie", 4242).await;
    allow(&fx, true).await;
    video(&folder(&fx).join(PLAIN));
    let path = folder(&fx).join(PLAIN).display().to_string();

    let file = reviewed(&fx, &path, "directors-cut").await;
    assert_eq!(
        (&file["status"], &file["edition"]),
        (&json!("changed"), &json!("Director's Cut")),
        "{file}"
    );
    let to = file["proposed"].as_str().unwrap().to_string();
    assert!(to.contains("{edition-Director's Cut}"), "{to}");
    assert_eq!(names(&folder(&fx)), [PLAIN], "a review changes nothing");
    // The review is of that edition and no other.
    corrected(&fx, &file, "extended", StatusCode::BAD_REQUEST).await;
    corrected(&fx, &file, "directors-cut", StatusCode::ACCEPTED).await;
    finish(&fx).await;
    assert_eq!(names(&folder(&fx)), std::slice::from_ref(&to));
    assert_eq!(given(&fx, &to).await.as_deref(), Some("Director's Cut"));
    assert_eq!(wanted(&fx).await, ["directors-cut"]);
    assert_eq!(kinds_after(fx.pool(), "file_edition_changed").await, 1);

    let row = read(&fx, &format!("{FILES}/changes")).await["rows"][0].clone();
    let id = row["id"].to_string();
    let back = format!("/api/v1/acquire/file-changes/{}/undo", id.trim_matches('"'));
    sent(&fx, &back, &json!({}), StatusCode::ACCEPTED).await;
    finish(&fx).await;
    assert_eq!(names(&folder(&fx)), [PLAIN]);
    assert_eq!(given(&fx, PLAIN).await, None);
    assert_eq!(wanted(&fx).await, Vec::<String>::new());
    assert_eq!(kinds_after(fx.pool(), "file_edition_changed").await, 2);
    fx.db.drop_db().await;
}

/// The manager's history names the edition of the release a file was made from, which its own name
/// lost.
#[tokio::test]
async fn the_history_gives_an_encoded_file_the_edition_of_its_release() {
    let Some(t) = TestDb::new("editions_history").await else {
        return;
    };
    let recorded = Recorded::new();
    record_radarr(
        &recorded,
        RADARR,
        &fixture("radarr_movie.json"),
        &fixture("radarr_moviefile.json"),
    );
    let with = [
        ("RADARR_API_KEY", "test-key"),
        ("SINGULARR_SYNC_JITTER_SECS", "0"),
    ];
    let st = state_on(&t.pool, Journal::new(), &with, recorded.clone());
    let (jobs, sync) = start_sync_jobs(&st).await;
    run(&t.pool, "radarr:titles").await;
    let (movie, file, size): (i64, String, i64) = sqlx::query_as(
        "SELECT c.engine_title_id, regexp_replace(c.relative_path,'^.*/',''), c.size_bytes
           FROM copies c JOIN titles t ON t.id=c.title_id
          WHERE c.engine='radarr' AND NOT c.edition_marked AND coalesce(c.arr_edition,'')=''
            AND t.tmdb_id IS NOT NULL ORDER BY c.id LIMIT 1",
    )
    .fetch_one(&t.pool)
    .await
    .unwrap();
    let import = |n: i64, release: &str, size: i64| {
        let at = chrono::DateTime::from_timestamp(1_790_000_000 + n * 60, 0).unwrap();
        json!({"id": n, "movieId": movie, "sourceTitle": release,
            "quality": {"quality": {"name": "WEBDL-1080p"}}, "date": at.to_rfc3339(),
            "eventType": "downloadFolderImported",
            "data": {"size": size.to_string(), "releaseGroup": "GRP"}})
    };
    let release = "Fixture.Film.DC.Roadshow.Version.2005.2160p.HEVC-GRP";
    let records = [
        import(
            9,
            "Fixture Film (2005) {tmdb-1} [WEBDL-1080p][HEVC]-[GRP]",
            size,
        ),
        import(8, release, size * 2),
    ];
    for (page, page_size) in [(1, 500), (1, 100)] {
        answer(&recorded, page, page_size, &records);
    }
    run(&t.pool, "radarr:history").await;
    jobs.stop().await;
    sync.stop();
    let kept: Vec<(String, Option<String>, Option<String>)> = sqlx::query_as(
        "SELECT file, made_from, made_edition FROM file_releases WHERE made_from IS NOT NULL",
    )
    .fetch_all(&t.pool)
    .await
    .unwrap();
    let label = "Director's Cut Roadshow".to_string();
    assert_eq!(kept, [(file, Some(release.to_string()), Some(label))]);
    t.drop_db().await;
}

/// Each edition is held to a quality profile of its own, back to the movie's when it is taken off.
/// A file whose length is not the listed one says so on the page and in the Movies view that lists
/// such files, until its edition is known.
#[tokio::test]
async fn an_edition_has_a_profile_and_a_length_of_its_own() {
    use super::native_monitoring::{file, first, item, pass, put_ok, setup, view};
    let Some(fx) = setup("editions_profile").await else {
        return;
    };
    let pool = &fx.t.pool;
    let on = json!({"library": "films", "changes": [{"monitored": true}]});
    put_ok(&fx, "movie-603", on).await;
    pass(pool, &[item("603", "movie", "s1", 603, None)]).await;
    let name = "Fixture.Film.1999.1080p.WEB-DL.x265-GRP";
    file(pool, 603, "s1", 1, None, name).await;
    let put = async |profiles: Value| {
        let body = json!({"library": "films", "editions": ["theatrical"], "profiles": profiles});
        let path = "/api/v1/titles/movie-603/monitoring/editions";
        let (status, _, answer) = call(&fx.app, "PUT", path, OWNER, Some(&body.to_string())).await;
        (status, first(&answer)["editions"][0].clone())
    };
    let (status, own) = put(json!({"theatrical": "movies-uhd"})).await;
    assert_eq!(status, StatusCode::OK, "{own}");
    assert_eq!(own["profile"], "movies-uhd", "{own}");
    assert_ne!(
        own["state"], "available",
        "a 1080p file is not what 4K asks for: {own}"
    );
    let (status, own) = put(json!({"theatrical": null})).await;
    assert_eq!(status, StatusCode::OK, "{own}");
    assert_eq!(
        (&own["profile"], &own["state"]),
        (&Value::Null, &json!("available")),
        "{own}"
    );
    let (status, _) = put(json!({"theatrical": "nothing-like-it"})).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);

    for sql in [
        "UPDATE titles SET runtime_minutes=136 WHERE tmdb_id=603",
        "INSERT INTO movie_browse_titles(title_id,sort_title,sort_key,item,facets,search_text)
         SELECT id,'a','a'::bytea,'{\"title\":\"Fixture Film\",\"files\":1}','{}','fixture' FROM titles
          WHERE tmdb_id=603",
        "UPDATE movie_browse_state SET ready=true,generation=1",
    ] {
        sqlx::query(sql).execute(pool).await.unwrap();
    }
    let runs = async |time: &str, marked: bool| {
        sqlx::query(
            "UPDATE copies SET media_info=jsonb_build_object('runTime',$1::text),edition_marked=$2",
        )
        .bind(time)
        .bind(marked)
        .execute(pool)
        .await
        .unwrap();
        // What the catalog's change does to the pages kept of the list.
        sqlx::query("UPDATE movie_browse_state SET generation=generation+1")
            .execute(pool)
            .await
            .unwrap();
        let answer = view(&fx.app, "movie-603", "").await;
        let path = "/api/v1/library/movies/browse?view=check";
        let (status, _, list) = call(&fx.app, "GET", path, OWNER, None).await;
        assert_eq!(status, StatusCode::OK, "{list}");
        (
            first(&answer)["editions"][0]["offBy"].clone(),
            list["total"].clone(),
        )
    };
    assert_eq!(runs("2:46:00", false).await, (json!(30), json!(1)));
    assert_eq!(runs("2:46:00", true).await, (Value::Null, json!(0)));
    // PAL, 4 % shorter.
    assert_eq!(runs("2:10:30", false).await, (Value::Null, json!(0)));
    fx.t.drop_db().await;
}
