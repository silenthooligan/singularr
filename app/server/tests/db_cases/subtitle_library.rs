//! Inventory links cannot change libraries, expose paths or make a metadata request.
use super::{
    Area, Grant, StatusCode, call, get_ok, granted,
    native_monitoring::{OWNER, file, setup},
};

#[tokio::test]
async fn subtitle_inventory_reads_only_the_named_library_and_copy() {
    let Some(fx) = setup("subtitle_inventory").await else {
        return;
    };
    let pool = &fx.t.pool;
    sqlx::query(
        "INSERT INTO titles(ext_key,kind,tmdb_id,title,sort_title,year)
     VALUES('movie:603','movie',603,'Fixture film','fixture film',1999),
           ('show:1396','show',1396,'Fixture series','fixture series',2008)",
    )
    .execute(pool)
    .await
    .unwrap();
    for i in 1..=26 {
        file(
            pool,
            603,
            "s1",
            7000 + i,
            None,
            &format!("/private-root/Film-v{i}"),
        )
        .await;
    }
    file(
        pool,
        1396,
        "s2",
        7700,
        Some((0, 1)),
        "/private-root/Series.S00E01",
    )
    .await;
    sqlx::query(r#"UPDATE copies SET arr_edition='Extended', media_info='{"subtitleTracks":[{"language":"eng","external":false,"forced":true,"codec":"srt"}]}' WHERE engine_file_id=7001"#).execute(pool).await.unwrap();
    let path = "/api/v1/library/subtitles";
    let page = get_ok(&fx.app, &format!("{path}?library=films&q=fixture")).await;
    assert_eq!(page["libraries"].as_array().unwrap().len(), 2);
    assert_eq!(page["files"].as_array().unwrap().len(), 25);
    assert_eq!(page["more"], true);
    let first = &page["files"][0];
    assert_eq!(first["edition"], "Extended");
    assert_eq!(first["readable"], false);
    assert_eq!(first["file"], "Film-v1.mkv");
    assert_eq!(first["server"][0]["forced"], true);
    assert!(page["files"][1]["server"].is_null());
    assert!(!page.to_string().contains("private-root"));
    let next = get_ok(&fx.app, &format!("{path}?library=films&page=2")).await;
    assert_eq!(next["more"], false);
    assert_eq!(next["files"].as_array().unwrap().len(), 1);
    let series = get_ok(&fx.app, &format!("{path}?library=series")).await;
    assert_eq!(series["files"][0]["season"], 0);
    let copy = first["copy"].as_str().unwrap();
    let stamp = first["stamp"].as_str().unwrap();
    assert_eq!(stamp.len(), 64);
    let exact = get_ok(
        &fx.app,
        &format!("{path}?library=films&copy={copy}&stamp={stamp}"),
    )
    .await;
    assert_eq!(exact["files"][0], *first);
    sqlx::query("INSERT INTO title_server(server,rating_key,title_id,library_id,seen_at,readable_movie_parts)
        SELECT 'plex-a',id::text,id,'s1',now(),ARRAY[7001]::bigint[] FROM titles WHERE tmdb_id=603")
        .execute(pool).await.unwrap();
    let updated = get_ok(
        &fx.app,
        &format!("{path}?library=films&copy={copy}&stamp={stamp}"),
    )
    .await;
    assert_eq!(updated["files"][0]["readable"], true);
    let app = &fx.app;
    let denied = |args: String| async move {
        let (status, _, _) = call(app, "GET", &format!("{path}?{args}"), &OWNER, None).await;
        status
    };
    assert_eq!(
        denied(format!("library=series&copy={copy}&stamp={stamp}")).await,
        StatusCode::NOT_FOUND
    );
    assert_eq!(
        denied("library=films&page=0".into()).await,
        StatusCode::BAD_REQUEST
    );
    assert_eq!(
        denied(format!("library=films&copy={copy}")).await,
        StatusCode::BAD_REQUEST
    );
    sqlx::query("UPDATE copies SET arr_edition='Second cut' WHERE engine_file_id=7001")
        .execute(pool)
        .await
        .unwrap();
    assert_eq!(
        denied(format!("library=films&copy={copy}&stamp={stamp}")).await,
        StatusCode::NOT_FOUND
    );
    let (reader, _) = granted(
        &fx.st,
        "Library only",
        vec![Grant::only(Area::Library, &[])],
    )
    .await;
    sqlx::query(r#"UPDATE copies SET arr_edition='/private/PRIVATE',relative_path='a.mkv?token=PRIVATE',
     media_info='{"subtitleTracks":[{"codec":"x?token=PRIVATE","language":"PRIVATE@example.com"}]}' WHERE engine_file_id=7001"#).execute(pool).await.unwrap();
    sqlx::query("UPDATE titles SET title='/private/PRIVATE' WHERE tmdb_id=603")
        .execute(pool)
        .await
        .unwrap();
    let (status, _, data) = call(
        app,
        "GET",
        &format!("{path}?library=films"),
        &[("authorization", &reader)],
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert!(!data.to_string().contains("PRIVATE"));
    assert!(data["files"][0]["server"].is_null());
    assert_eq!(data["files"][0]["file"], "File name unavailable");
    sqlx::query("UPDATE defined_libraries SET revision=revision+1,archived=true WHERE id='films'")
        .execute(pool)
        .await
        .unwrap();
    assert_eq!(
        denied(format!("library=films&copy={copy}&stamp={stamp}")).await,
        StatusCode::NOT_FOUND
    );
    assert!(fx.recorded.calls_sent().is_empty());
    fx.t.drop_db().await;
}
