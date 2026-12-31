//! The real worker derives the browse record, serves it across restarts, and replays edits.
use super::{Journal, Recorded, TestDb, get_ok, routes, state_on, table_rows};
use std::time::Duration;

const BROWSE: &str = "/api/v1/library/movies/browse";

async fn wait_for_titles(app: &axum::Router, expected: &[&str]) {
    tokio::time::timeout(Duration::from_secs(30), async {
        loop {
            let page = get_ok(app, BROWSE).await;
            let titles: Vec<_> = table_rows(&page)
                .into_iter()
                .filter_map(|row| row["title"].as_str().map(str::to_owned))
                .collect();
            if page["ready"] == true && titles == expected {
                break;
            }
            tokio::time::sleep(Duration::from_millis(75)).await;
        }
    })
    .await
    .expect("movie browse must converge to the committed inventory");
}

#[tokio::test]
async fn movie_browse_worker_resumes_committed_edits_and_removals_after_restart() {
    let Some(db) = TestDb::new("browse_worker_restart").await else {
        return;
    };
    let pool = &db.pool;
    sqlx::query(
        "INSERT INTO titles(ext_key,kind,tmdb_id,title,sort_title)
       VALUES ('movie:100','movie',100,'The Film 10','film 10'),
              ('movie:200','movie',200,'Film 2','film 2'),
              ('show:300','show',300,'A show','a show')",
    )
    .execute(pool)
    .await
    .unwrap();
    let make_state = || state_on(pool, Journal::new(), &[], Recorded::new());
    let first = make_state();
    let app = routes::router(first.clone());
    let worker = singularr::api::pages::spawn_movie_browse(first);
    wait_for_titles(&app, &["Film 2", "The Film 10"]).await;
    worker.abort();
    let _ = worker.await;

    sqlx::query(
        "UPDATE titles SET title='Updated film',sort_title='updated film' WHERE tmdb_id=100",
    )
    .execute(pool)
    .await
    .unwrap();
    sqlx::query("DELETE FROM titles WHERE tmdb_id=200")
        .execute(pool)
        .await
        .unwrap();

    // New process and empty in-memory response cache, still serving the last durable rows.
    let restarted = make_state();
    let app = routes::router(restarted.clone());
    wait_for_titles(&app, &["Film 2", "The Film 10"]).await;
    let worker = singularr::api::pages::spawn_movie_browse(restarted);
    wait_for_titles(&app, &["Updated film"]).await;
    assert_eq!(
        get_ok(&app, &format!("{BROWSE}?q=Updated")).await["total"],
        1
    );
    worker.abort();
    let _ = worker.await;
    db.drop_db().await;
}

#[tokio::test]
async fn bad_browse_record_does_not_block_healthy_changes_and_a_repair_retries_immediately() {
    let Some(db) = TestDb::new("browse_retry_single").await else {
        return;
    };
    let pool = &db.pool;
    let state = state_on(pool, Journal::new(), &[], Recorded::new());
    let app = routes::router(state.clone());
    let worker = singularr::api::pages::spawn_movie_browse(state);
    wait_for_titles(&app, &[]).await;
    sqlx::query("ALTER TABLE movie_browse_titles ADD CHECK (item->>'title' <> 'Needs repair')")
        .execute(pool)
        .await
        .unwrap();
    sqlx::query(
        "INSERT INTO titles(ext_key,kind,tmdb_id,title,sort_title)
        VALUES ('m1','movie',301,'Needs repair','bad'), ('m2','movie',302,'Healthy','healthy')",
    )
    .execute(pool)
    .await
    .unwrap();
    wait_for_titles(&app, &["Healthy"]).await;
    let deferred: bool = sqlx::query_scalar(
        "SELECT queued_at>now() FROM movie_browse_dirty d
        JOIN titles t ON t.id=d.title_id WHERE t.ext_key='m1'",
    )
    .fetch_one(pool)
    .await
    .unwrap();
    assert!(deferred);
    sqlx::query("UPDATE titles SET title='Fixed' WHERE ext_key='m1'")
        .execute(pool)
        .await
        .unwrap();
    wait_for_titles(&app, &["Fixed", "Healthy"]).await;
    worker.abort();
    let _ = worker.await;
    db.drop_db().await;
}
