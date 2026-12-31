//! Text subtitles written beside a Native library's videos (#660): from the download that brought
//! the video, while the owner allows it, and with the video through a replacement, a rename, a
//! deletion and their ways back. The placement worker runs as its own process on the test's folders.
use super::native_import::{
    FILM, Fx, Grab, OWNER, SHOW, download, film, grab, library, only, settle, snapshot, video,
    write,
};
use super::native_place::{entries, episode_name, grow, look_now, show_grab, with_worker};
use super::native_replacements::{finish, read, rule};
use super::{Area, Grant, StatusCode, call, granted, routes};
use serde_json::{Value, json};
use singularr::import::subtitles::beside_videos;
use std::path::{Path, PathBuf};

const OLD: &str = "Fixture.Film.1999.720p.WEB-DL.DDP5.1.H.264-OLD";

fn srt(line: &str) -> Vec<u8> {
    format!("1\r\n00:00:01,000 --> 00:00:02,500\r\n{line}\r\n").into_bytes()
}

/// The worker may place, replace, rename and delete, and write subtitles when `on`.
async fn allow(fx: &Fx, on: bool) {
    let body = json!({"actions": {"place": "act", "replace-import": "act", "rename-files": "act",
        "delete-files": "act", "write-subtitles": if on { "act" } else { "read" }}});
    let (status, _, detail) = call(
        &routes::router(fx.st.clone()),
        "PATCH",
        "/api/v1/integrations/placement",
        OWNER,
        Some(&body.to_string()),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{detail}");
}

/// A movie's download of this release with these subtitles, complete.
async fn release(fx: &Fx, name: &str, hash: &str, by: usize, subtitles: &[(&str, Vec<u8>)]) {
    let folder = fx.downloads.join(name);
    let file = folder.join(format!("{name}.mkv"));
    video(&file);
    grow(&file, by);
    for (path, content) in subtitles {
        write(&folder.join(path), content);
    }
    let g = Grab {
        release: name,
        ..film("films", hash)
    };
    grab(fx, &g, "confirmed", true).await;
    download(fx, hash, &fx.content(name), 1.0).await;
}

/// Name in the library or the download, state and reason of each subtitle, in the order they came.
async fn rows(fx: &Fx) -> Vec<(String, String, String)> {
    sqlx::query_as(
        "SELECT regexp_replace(coalesce(path,origin),'^.*/',''),state,coalesce(problem,'')
         FROM library_subtitles ORDER BY id",
    )
    .fetch_all(fx.pool())
    .await
    .unwrap()
}

/// The subtitles on disk below a folder, each with its content.
fn on_disk(folder: &Path) -> Vec<(String, Vec<u8>)> {
    entries(folder)
        .into_iter()
        .filter(|e| e.0.ends_with(".srt") || e.0.ends_with(".ass"))
        .map(|e| (e.0.rsplit('/').next().unwrap().to_string(), e.1))
        .collect()
}

fn pairs(of: &[(String, Vec<u8>)]) -> Vec<(&str, &[u8])> {
    of.iter().map(|(n, c)| (n.as_str(), c.as_slice())).collect()
}

/// Where the film's video is.
async fn placed(fx: &Fx) -> PathBuf {
    let at: String = sqlx::query_scalar(
        "SELECT destination FROM native_import_files WHERE placed_at IS NOT NULL
         ORDER BY placed_at DESC LIMIT 1",
    )
    .fetch_one(fx.pool())
    .await
    .unwrap();
    PathBuf::from(at)
}

fn stem(path: &Path) -> String {
    path.file_stem().unwrap().to_str().unwrap().to_string()
}

async fn post(fx: &Fx, path: &str, body: Option<Value>, expected: StatusCode) {
    let body = body.map(|b| b.to_string());
    let (status, _, answer) = call(
        &routes::router(fx.st.clone()),
        "POST",
        path,
        OWNER,
        body.as_deref(),
    )
    .await;
    assert_eq!(status, expected, "{answer}");
}

/// Two in English, one twice, one in Spanish as UTF-16, pictures and a text that is no subtitle:
/// the text ones are written once under the video's name, the others say why not, and the download
/// stays as it was.
#[tokio::test]
async fn a_downloads_text_subtitles_are_written_beside_its_video() {
    let Some((fx, _top, _worker)) = with_worker("subs_write").await else {
        return;
    };
    allow(&fx, true).await;
    library(&fx, "films", "movie", "Films", true).await;
    let spanish: Vec<u8> = [0xff, 0xfe]
        .into_iter()
        .chain(
            "1\r\n00:00:01,000 --> 00:00:02,500\r\n¿Qué?\r\n"
                .encode_utf16()
                .flat_map(u16::to_le_bytes),
        )
        .collect();
    release(
        &fx,
        FILM,
        "SUBS1",
        100,
        &[
            ("Subs/2_English.srt", srt("One")),
            ("Subs/3_English.srt", srt("Two")),
            ("Subs/4_English.srt", srt("One")),
            ("Subs/5_French.srt", b"nothing timed".to_vec()),
            ("Subs/6_German.sup", b"PG pictures".to_vec()),
            (&format!("{FILM}.es.srt"), spanish),
        ],
    )
    .await;
    let before = snapshot(&fx.downloads);
    finish(&fx).await;
    finish(&fx).await;
    assert_eq!(snapshot(&fx.downloads), before);
    let at = placed(&fx).await;
    let name = stem(&at);
    let (first, second, third) = (
        format!("{name}.2.en.srt"),
        format!("{name}.en.srt"),
        format!("{name}.es.srt"),
    );
    let disk = on_disk(&fx.movies);
    assert_eq!(
        pairs(&disk),
        [
            (first.as_str(), srt("Two").as_slice()),
            (second.as_str(), srt("One").as_slice()),
            (third.as_str(), srt("¿Qué?").as_slice()),
        ],
        "{:?}",
        rows(&fx).await
    );
    let all = rows(&fx).await;
    let left: Vec<(&str, &str)> = all
        .iter()
        .filter(|r| r.1 == "left_out")
        .map(|r| (r.0.as_str(), r.2.as_str()))
        .collect();
    assert_eq!(
        left,
        [
            ("4_English.srt", "Same content as another one"),
            ("5_French.srt", "Not a text subtitle"),
            ("6_German.sup", "Not a text subtitle"),
        ],
        "{all:?}"
    );
    // One act for all of them, whatever passes run after.
    let acts: Vec<(String, Value)> =
        sqlx::query_as("SELECT state,result FROM acts WHERE action='write-subtitles'")
            .fetch_all(fx.pool())
            .await
            .unwrap();
    assert_eq!(acts.len(), 1, "{acts:?}");
    let (state, result) = &acts[0];
    assert_eq!(
        (state.as_str(), &result["written"], &result["left_out"]),
        ("confirmed", &json!(3), &json!(0))
    );
    // Nothing of it is kept twice, in the record or in the recovery folder.
    let kept: i64 =
        sqlx::query_scalar("SELECT count(*) FROM library_subtitles WHERE content IS NOT NULL")
            .fetch_one(fx.pool())
            .await
            .unwrap();
    assert_eq!(kept, 0);
    let (row, _) = only(fx.pool()).await;
    let view = read(&fx, &format!("/api/v1/imports/{}", row.id)).await;
    let shown = view["subtitles"].as_array().unwrap();
    assert_eq!(shown.len(), 6, "{view}");
    assert_eq!(shown[1]["name"], second, "{view}");
    assert_eq!(shown[1]["origin"], "2_English.srt", "{view}");
    assert_eq!(shown[1]["language"], "en", "{view}");
    let video = at.display().to_string();
    let beside = beside_videos(fx.pool(), std::slice::from_ref(&video))
        .await
        .unwrap();
    assert_eq!(beside[&video].len(), 3);
    fx.db.drop_db().await;
}

/// Without the owner's permission nothing is written, then or once it is given. A file of the same
/// name that Singularr did not write stays.
#[tokio::test]
async fn nothing_is_written_unasked_or_over_another_file() {
    let Some((fx, _top, _worker)) = with_worker("subs_off").await else {
        return;
    };
    allow(&fx, false).await;
    library(&fx, "films", "movie", "Films", true).await;
    release(
        &fx,
        FILM,
        "OFF1",
        100,
        &[("Subs/2_English.srt", srt("One"))],
    )
    .await;
    finish(&fx).await;
    allow(&fx, true).await;
    finish(&fx).await;
    assert_eq!(on_disk(&fx.movies), []);
    let all = rows(&fx).await;
    assert_eq!(all.len(), 1, "{all:?}");
    assert_eq!(all[0].2, "Writing subtitles is off");
    fx.db.drop_db().await;

    let Some((fx, _top, _worker)) = with_worker("subs_taken").await else {
        return;
    };
    allow(&fx, true).await;
    library(&fx, "films", "movie", "Films", true).await;
    release(
        &fx,
        FILM,
        "OFF2",
        100,
        &[
            ("Subs/2_English.srt", srt("One")),
            ("Subs/3_French.srt", srt("Un")),
        ],
    )
    .await;
    settle(&fx.deps).await;
    let (_, files) = only(fx.pool()).await;
    let to = files
        .iter()
        .find_map(|f| f.destination.clone())
        .expect("its name is known");
    let own = PathBuf::from(to.replace(".mkv", ".en.srt"));
    write(&own, b"mine");
    finish(&fx).await;
    let disk = on_disk(&fx.movies);
    assert_eq!(disk.len(), 2, "{disk:?}");
    assert_eq!(std::fs::read(&own).unwrap(), b"mine");
    let all = rows(&fx).await;
    assert_eq!(
        (all[0].1.as_str(), all[1].1.as_str()),
        ("left_out", "written"),
        "{all:?}"
    );
    assert!(!all[0].2.is_empty());
    fx.db.drop_db().await;
}

/// Each episode of a season pack gets its own, from a folder of its name or a name of its own.
#[tokio::test]
async fn a_season_packs_subtitles_go_to_their_episodes() {
    let Some((fx, _top, _worker)) = with_worker("subs_season").await else {
        return;
    };
    allow(&fx, true).await;
    library(&fx, "series", "show", "Series", true).await;
    let folder = fx.downloads.join(SHOW);
    for n in 1..=2 {
        let file = folder.join(episode_name(n));
        video(&file);
        grow(&file, 100 + n as usize);
        let release = episode_name(n).replace(".mkv", "");
        write(
            &folder.join(format!("Subs/{release}/2_English.srt")),
            &srt(&format!("Episode {n}")),
        );
    }
    write(
        &folder.join("Subs/Fixture.Show.S01E02.fr.srt"),
        &srt("Deux"),
    );
    write(&folder.join("Subs/3_English.srt"), &srt("Whose"));
    let g = Grab {
        episodes: vec![1, 2],
        ..show_grab("PACK1")
    };
    grab(&fx, &g, "confirmed", true).await;
    download(&fx, "PACK1", &fx.content(SHOW), 1.0).await;
    for _ in 0..3 {
        finish(&fx).await;
    }
    let disk = on_disk(&fx.shows);
    let all = rows(&fx).await;
    assert_eq!(disk.len(), 3, "{disk:?} {all:?}");
    for (part, language, line) in [
        ("S01E01", ".en.srt", "Episode 1"),
        ("S01E02", ".en.srt", "Episode 2"),
        ("S01E02", ".fr.srt", "Deux"),
    ] {
        let found = disk
            .iter()
            .find(|(n, _)| n.contains(part) && n.ends_with(language));
        assert_eq!(found.map(|f| &f.1), Some(&srt(line)), "{part} {disk:?}");
    }
    let left: Vec<_> = all.iter().filter(|r| r.1 == "left_out").collect();
    assert_eq!(left.len(), 1, "{all:?}");
    assert_eq!(left[0].0, "3_English.srt");
    fx.db.drop_db().await;
}

/// A better file brings one of the two languages: that one takes the place of the old, the other
/// goes on beside the new file. The original comes back with both of its own.
#[tokio::test]
async fn subtitles_follow_a_replacement_and_its_way_back() {
    let Some((fx, _top, _worker)) = with_worker("subs_replace").await else {
        return;
    };
    allow(&fx, true).await;
    library(&fx, "films", "movie", "Films", true).await;
    release(
        &fx,
        OLD,
        "REPL1",
        100,
        &[
            ("Subs/2_English.srt", srt("Old")),
            ("Subs/3_French.srt", srt("Vieux")),
        ],
    )
    .await;
    finish(&fx).await;
    let original = placed(&fx).await;
    let before = on_disk(&fx.movies);
    assert_eq!(before.len(), 2, "{:?}", rows(&fx).await);

    sqlx::query("UPDATE native_imports SET closed_at=coalesce(closed_at,now()),state='imported'")
        .execute(fx.pool())
        .await
        .unwrap();
    rule(&fx, "films", json!({"replaceMode": "auto", "keepDays": 7})).await;
    release(
        &fx,
        FILM,
        "REPL2",
        400,
        &[("Subs/2_English.srt", srt("New"))],
    )
    .await;
    finish(&fx).await;
    finish(&fx).await;
    let new = placed(&fx).await;
    assert_ne!(new, original);
    assert!(!original.exists());
    let name = stem(&new);
    let disk = on_disk(&fx.movies);
    let (en, fr) = (format!("{name}.en.srt"), format!("{name}.fr.srt"));
    assert_eq!(
        pairs(&disk),
        [
            (en.as_str(), srt("New").as_slice()),
            (fr.as_str(), srt("Vieux").as_slice()),
        ],
        "{:?}",
        rows(&fx).await
    );
    let carried: Vec<String> =
        sqlx::query_scalar("SELECT language FROM library_subtitles WHERE carried")
            .fetch_all(fx.pool())
            .await
            .unwrap();
    assert_eq!(carried, ["fr"]);

    let act: i64 = sqlx::query_scalar("SELECT act_id FROM native_replacements")
        .fetch_one(fx.pool())
        .await
        .unwrap();
    let undo = format!("/api/v1/acquire/replacements/{act}/undo");
    post(&fx, &undo, None, StatusCode::ACCEPTED).await;
    finish(&fx).await;
    finish(&fx).await;
    assert!(original.exists());
    assert_eq!(on_disk(&fx.movies), before, "{:?}", rows(&fx).await);
    fx.db.drop_db().await;
}

/// A rename, a deletion and its way back take the subtitles along, in the record too: the owner can
/// still remove one afterwards. One that changed since stays.
#[tokio::test]
async fn subtitles_go_with_their_video_and_are_removed_on_request() {
    let Some((fx, _top, _worker)) = with_worker("subs_moves").await else {
        return;
    };
    allow(&fx, true).await;
    library(&fx, "films", "movie", "Films", true).await;
    sqlx::query(
        "INSERT INTO titles(ext_key,kind,tmdb_id,title,sort_title,year) VALUES
            ('movie:4242','movie',4242,'Fixture Film','fixture film',1999)",
    )
    .execute(fx.pool())
    .await
    .unwrap();
    release(
        &fx,
        FILM,
        "MOVE1",
        100,
        &[
            ("Subs/2_English.srt", srt("One")),
            ("Subs/3_French.srt", srt("Un")),
        ],
    )
    .await;
    finish(&fx).await;
    sqlx::query("UPDATE native_imports SET closed_at=coalesce(closed_at,now()),state='imported'")
        .execute(fx.pool())
        .await
        .unwrap();
    let at = placed(&fx).await;
    let first = on_disk(&fx.movies);
    assert_eq!(first.len(), 2);
    let states = async || -> Vec<(String, String)> {
        sqlx::query_as("SELECT state,path FROM library_subtitles ORDER BY id")
            .fetch_all(fx.pool())
            .await
            .unwrap()
    };

    let files = "/api/v1/acquire/libraries/films/files";
    let change = async |action: &str| {
        let review = read(&fx, &format!("{files}?kind=movie&tmdb=4242")).await;
        let f = &review["files"][0];
        let body = json!({"kind": "movie", "tmdb": 4242, "season": null, "action": action,
            "files": [{"path": f["path"], "review": f["review"]}]});
        post(
            &fx,
            &format!("{files}/changes"),
            Some(body),
            StatusCode::ACCEPTED,
        )
        .await;
        finish(&fx).await;
    };
    // The release's own name, so that the convention has something to rename.
    let folder = at.parent().unwrap();
    let other = folder.join(format!("{FILM}.mkv"));
    std::fs::rename(&at, &other).unwrap();
    for (name, _) in &first {
        let rest = name.strip_prefix(&stem(&at)).unwrap();
        std::fs::rename(folder.join(name), folder.join(format!("{FILM}{rest}"))).unwrap();
    }
    sqlx::query("UPDATE library_subtitles SET path=replace(path,$1,$2),video=replace(video,$1,$2)")
        .bind(stem(&at))
        .bind(FILM)
        .execute(fx.pool())
        .await
        .unwrap();
    change("rename").await;
    let named = on_disk(&fx.movies);
    assert_eq!(named.len(), 2, "{named:?}");
    assert!(named.iter().all(|(n, _)| !n.contains(FILM)), "{named:?}");
    for (state, path) in states().await {
        assert_eq!(state, "written");
        assert!(Path::new(&path).exists(), "{path}");
    }

    change("delete").await;
    assert_eq!(on_disk(&fx.movies), []);
    assert!(states().await.iter().all(|s| s.0 == "aside"));
    let id: String = sqlx::query_scalar("SELECT id FROM native_file_changes WHERE action='delete'")
        .fetch_one(fx.pool())
        .await
        .unwrap();
    let back = format!("/api/v1/acquire/file-changes/{id}/undo");
    post(&fx, &back, None, StatusCode::ACCEPTED).await;
    finish(&fx).await;
    assert_eq!(on_disk(&fx.movies), named);
    assert!(states().await.iter().all(|s| s.0 == "written"));

    let ids: Vec<i64> = sqlx::query_scalar("SELECT id FROM library_subtitles ORDER BY id")
        .fetch_all(fx.pool())
        .await
        .unwrap();
    let remove = |id: i64| format!("/api/v1/acquire/subtitles/{id}/remove");
    let (token, _) = granted(&fx.st, "operator", vec![Grant::whole(Area::Library)]).await;
    let key = [("authorization", token.as_str())];
    let app = routes::router(fx.st.clone());
    let (status, _, _) = call(&app, "POST", &remove(ids[0]), &key, None).await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    post(&fx, &remove(999_999), None, StatusCode::NOT_FOUND).await;
    allow(&fx, false).await;
    post(&fx, &remove(ids[0]), None, StatusCode::FORBIDDEN).await;
    allow(&fx, true).await;
    // The French one is somebody's own by now.
    let french = states().await[1].1.clone();
    std::fs::write(&french, b"corrected by hand").unwrap();
    for id in [ids[0], ids[0], ids[1]] {
        post(&fx, &remove(id), None, StatusCode::ACCEPTED).await;
    }
    look_now(&fx).await;
    finish(&fx).await;
    let disk = on_disk(&fx.movies);
    assert_eq!(disk.len(), 1, "{disk:?}");
    assert_eq!(std::fs::read(&french).unwrap(), b"corrected by hand");
    let all = rows(&fx).await;
    assert!(all.iter().all(|r| r.1 == "removed"), "{all:?}");
    assert_eq!(all[1].2, "Changed since Singularr wrote it, so it stays");
    fx.db.drop_db().await;
}
