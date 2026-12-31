use super::TestDb;
use sqlx::PgPool;

async fn title(pool: &PgPool, key: &str, kind: &str, tmdb: i64) -> i64 {
    sqlx::query_scalar(
        "INSERT INTO titles(ext_key,kind,tmdb_id,title,sort_title)
         VALUES ($1,$2,$3,$1,$1) RETURNING id",
    )
    .bind(key)
    .bind(kind)
    .bind(tmdb)
    .fetch_one(pool)
    .await
    .unwrap()
}

async fn dirty(pool: &PgPool) -> Vec<i64> {
    sqlx::query_scalar("SELECT title_id FROM movie_browse_dirty ORDER BY title_id")
        .fetch_all(pool)
        .await
        .unwrap()
}

async fn expand(pool: &PgPool) -> i64 {
    sqlx::query_scalar("SELECT movie_browse_expand_sources(100)")
        .fetch_one(pool)
        .await
        .unwrap()
}

#[tokio::test]
async fn browse_dirty_revisions_survive_refresh_races_rollback_and_title_deletion() {
    let Some(db) = TestDb::new("browse_dirty").await else {
        return;
    };
    let p = &db.pool;
    let first = title(p, "movie:one", "movie", 120).await;
    let second = title(p, "movie:two", "movie", 121).await;
    title(p, "show:one", "show", 120).await;
    assert_eq!(dirty(p).await, [first, second]);
    let prior: i64 =
        sqlx::query_scalar("SELECT revision FROM movie_browse_dirty WHERE title_id=$1")
            .bind(first)
            .fetch_one(p)
            .await
            .unwrap();
    sqlx::query("UPDATE titles SET updated_at=clock_timestamp() WHERE id=$1")
        .bind(first)
        .execute(p)
        .await
        .unwrap();
    let mut tx = p.begin().await.unwrap();
    assert_eq!(
        sqlx::query("DELETE FROM movie_browse_dirty WHERE title_id=$1 AND revision=$2")
            .bind(first)
            .bind(prior)
            .execute(&mut *tx)
            .await
            .unwrap()
            .rows_affected(),
        1
    );
    tx.rollback().await.unwrap();
    sqlx::query("UPDATE titles SET title='changed' WHERE id=$1")
        .bind(first)
        .execute(p)
        .await
        .unwrap();
    assert_eq!(
        sqlx::query("DELETE FROM movie_browse_dirty WHERE title_id=$1 AND revision=$2")
            .bind(first)
            .bind(prior)
            .execute(p)
            .await
            .unwrap()
            .rows_affected(),
        0
    );
    sqlx::query("INSERT INTO title_server(server,rating_key,title_id) VALUES ('plex','rk',$1)")
        .bind(first)
        .execute(p)
        .await
        .unwrap();
    sqlx::query("DELETE FROM movie_browse_dirty")
        .execute(p)
        .await
        .unwrap();
    sqlx::query("UPDATE title_server SET title_id=$1 WHERE server='plex'")
        .bind(second)
        .execute(p)
        .await
        .unwrap();
    assert_eq!(dirty(p).await, [first, second]);
    sqlx::query("DELETE FROM movie_browse_dirty")
        .execute(p)
        .await
        .unwrap();
    sqlx::query("DELETE FROM titles WHERE id=$1")
        .bind(second)
        .execute(p)
        .await
        .unwrap();
    assert_eq!(dirty(p).await, [second]);
    db.drop_db().await;
}

#[tokio::test]
async fn new_revisions_wake_deferred_titles_and_preserve_fifo_for_waiting_titles() {
    let Some(db) = TestDb::new("browse_queue_retry").await else {
        return;
    };
    let p = &db.pool;
    let deferred = title(p, "movie:deferred", "movie", 439).await;
    let waiting = title(p, "movie:waiting", "movie", 439).await;
    for provider_change in [false, true] {
        sqlx::query(
            "UPDATE movie_browse_dirty SET queued_at=CASE WHEN title_id=$1
             THEN 'infinity'::timestamptz ELSE '-infinity'::timestamptz END",
        )
        .bind(deferred)
        .execute(p)
        .await
        .unwrap();
        if provider_change {
            sqlx::query(
                "INSERT INTO metadata_cache(key,body) VALUES
                 ('/movie/439?append_to_response=credits','{\"id\":439,\"poster_path\":\"/new.jpg\"}')",
            )
            .execute(p)
            .await
            .unwrap();
            assert_eq!(expand(p).await, 1);
        } else {
            sqlx::query("UPDATE titles SET title=title||' changed'")
                .execute(p)
                .await
                .unwrap();
        }
        let eligible: Vec<(i64, bool)> = sqlx::query_as(
            "SELECT title_id,isfinite(queued_at) FROM movie_browse_dirty
             WHERE queued_at<=now() ORDER BY queued_at,title_id",
        )
        .fetch_all(p)
        .await
        .unwrap();
        assert_eq!(eligible, [(waiting, false), (deferred, true)]);
    }
    db.drop_db().await;
}

#[tokio::test]
async fn committed_rating_changes_resolve_movie_membership_created_by_another_writer() {
    let Some(db) = TestDb::new("browse_provider_race").await else {
        return;
    };
    let p = &db.pool;
    // The provider observation arrives first but is invisible when the catalog row is indexed.
    let mut provider = p.begin().await.unwrap();
    sqlx::query(
        "INSERT INTO request_rating_sets(connector,kind,tmdb_id,readings,retry_at)
                 VALUES ('test','movie',440,'[]',now())",
    )
    .execute(&mut *provider)
    .await
    .unwrap();
    let matched = title(p, "movie:440", "movie", 440).await;
    title(p, "show:440", "show", 440).await;
    title(p, "movie:441", "movie", 441).await;
    sqlx::query("DELETE FROM movie_browse_dirty")
        .execute(p)
        .await
        .unwrap();
    assert_eq!(expand(p).await, 0);
    provider.commit().await.unwrap();
    assert_eq!(expand(p).await, 1);
    assert_eq!(dirty(p).await, [matched]);
    sqlx::query("DELETE FROM movie_browse_dirty")
        .execute(p)
        .await
        .unwrap();
    sqlx::query("UPDATE request_rating_sets SET retry_at=now()+interval '1 day'")
        .execute(p)
        .await
        .unwrap();
    assert_eq!(expand(p).await, 0);
    sqlx::query(
        "INSERT INTO metadata_cache(key,body) VALUES
        ('/movie/440?append_to_response=credits','{\"id\":440,\"poster_path\":\"/new.jpg\"}'),
        ('/tv/440?append_to_response=credits','{\"id\":440,\"vote_average\":8}')",
    )
    .execute(p)
    .await
    .unwrap();
    assert_eq!(expand(p).await, 1);
    assert_eq!(dirty(p).await, [matched]);
    db.drop_db().await;
}

#[tokio::test]
async fn late_native_rating_reaches_peers_of_a_newly_assigned_provider_id() {
    let Some(db) = TestDb::new("browse_rating_identity").await else {
        return;
    };
    let p = &db.pool;
    let contributor: i64 = sqlx::query_scalar(
        "INSERT INTO titles(ext_key,kind,title,sort_title)
         VALUES ('plex:entry','movie','entry','entry') RETURNING id",
    )
    .fetch_one(p)
    .await
    .unwrap();
    let peer = title(p, "manager:entry", "movie", 557).await;
    sqlx::query(
        "INSERT INTO title_server(server,rating_key,title_id,server_kind,critic_image,critic_rating)
         VALUES ('plex','rk',$1,'plex','imdb://image.rating',7)",
    )
    .bind(contributor)
    .execute(p)
    .await
    .unwrap();
    expand(p).await;
    sqlx::query("DELETE FROM movie_browse_dirty")
        .execute(p)
        .await
        .unwrap();

    // Fix the connector snapshot just before another writer supplies the TMDB ID.
    let mut connector = p.begin().await.unwrap();
    sqlx::query("SET TRANSACTION ISOLATION LEVEL REPEATABLE READ")
        .execute(&mut *connector)
        .await
        .unwrap();
    let old_id: Option<i64> = sqlx::query_scalar("SELECT tmdb_id FROM titles WHERE id=$1")
        .bind(contributor)
        .fetch_one(&mut *connector)
        .await
        .unwrap();
    assert_eq!(old_id, None);
    sqlx::query("UPDATE titles SET tmdb_id=557 WHERE id=$1")
        .bind(contributor)
        .execute(p)
        .await
        .unwrap();
    expand(p).await;
    // The first refresh has read the old rating for both movies and acknowledged the queue.
    sqlx::query("DELETE FROM movie_browse_dirty")
        .execute(p)
        .await
        .unwrap();
    sqlx::query("UPDATE title_server SET critic_rating=8 WHERE server='plex' AND rating_key='rk'")
        .execute(&mut *connector)
        .await
        .unwrap();
    connector.commit().await.unwrap();
    assert_eq!(expand(p).await, 1);
    assert_eq!(dirty(p).await, [contributor, peer]);
    db.drop_db().await;
}

#[tokio::test]
async fn plex_inventory_clocks_only_reindex_movies_with_competing_rating_observations() {
    let Some(db) = TestDb::new("browse_plex_poll").await else {
        return;
    };
    let p = &db.pool;
    let movie = title(p, "same-movie", "movie", 551).await;
    let insert = "INSERT INTO title_server(server,rating_key,title_id,server_kind,critic_image,critic_rating)
        VALUES ('plex',$1,$2,'plex','imdb://image.rating',8)";
    sqlx::query(insert)
        .bind("first")
        .bind(movie)
        .execute(p)
        .await
        .unwrap();
    expand(p).await;
    sqlx::query("DELETE FROM movie_browse_dirty")
        .execute(p)
        .await
        .unwrap();
    let touch = "UPDATE title_server SET seen_at=clock_timestamp() WHERE server='plex' AND rating_key='first'";
    sqlx::query(touch).execute(p).await.unwrap();
    assert_eq!(expand(p).await, 1);
    assert!(dirty(p).await.is_empty());
    sqlx::query(insert)
        .bind("second")
        .bind(movie)
        .execute(p)
        .await
        .unwrap();
    expand(p).await;
    sqlx::query("DELETE FROM movie_browse_dirty")
        .execute(p)
        .await
        .unwrap();
    sqlx::query(touch).execute(p).await.unwrap();
    assert_eq!(expand(p).await, 1);
    assert_eq!(dirty(p).await, [movie]);
    db.drop_db().await;
}

#[tokio::test]
async fn browse_library_moves_and_policy_changes_schedule_only_the_required_refresh() {
    let Some(db) = TestDb::new("browse_sources").await else {
        return;
    };
    let p = &db.pool;
    let movie = title(p, "managed", "movie", 541).await;
    let other = title(p, "other", "movie", 542).await;
    sqlx::query("INSERT INTO libraries(id,name,section_key,managed_by) VALUES ('browse-section','Section','10','radarr')")
        .execute(p).await.unwrap();
    sqlx::query("INSERT INTO libraries(id,name) VALUES ('browse-manager','Manager Library')")
        .execute(p)
        .await
        .unwrap();
    sqlx::query(
        "INSERT INTO title_engines(engine,engine_title_id,title_id,library_id)
                 VALUES ('radarr',1,$1,'browse-manager'),('other',1,$2,'browse-manager')",
    )
    .bind(movie)
    .bind(other)
    .execute(p)
    .await
    .unwrap();
    expand(p).await;
    sqlx::query("DELETE FROM movie_browse_dirty")
        .execute(p)
        .await
        .unwrap();
    sqlx::query("UPDATE libraries SET name='Renamed' WHERE id='browse-section'")
        .execute(p)
        .await
        .unwrap();
    assert_eq!(expand(p).await, 2);
    assert_eq!(dirty(p).await, [movie]);
    sqlx::query(
        "UPDATE movie_browse_state SET ready=true,bootstrap_complete=true,bootstrap_cursor=90,policy_hash='1-icu2.4:active'",
    )
    .execute(p)
    .await
    .unwrap();
    sqlx::query("INSERT INTO policy_versions(hash,name,version,source,text) VALUES ('active','one','1','file','same policy')")
        .execute(p).await.unwrap();
    let completed: bool = sqlx::query_scalar("SELECT bootstrap_complete FROM movie_browse_state")
        .fetch_one(p)
        .await
        .unwrap();
    assert!(
        completed,
        "reactivating the identical policy keeps the completed scan"
    );
    sqlx::query("INSERT INTO settings(scope,key,value,saved_by) VALUES ('instance','system.policySource','\"saved\"','test')")
        .execute(p).await.unwrap();
    let state: (bool, bool, i64) =
        sqlx::query_as("SELECT ready,bootstrap_complete,bootstrap_cursor FROM movie_browse_state")
            .fetch_one(p)
            .await
            .unwrap();
    assert_eq!(state, (true, false, 0));
    db.drop_db().await;
}

#[tokio::test]
async fn browse_schema_rollback_preserves_catalog_and_previous_migration_history() {
    let Some(db) = TestDb::bare("browse_revert").await else {
        return;
    };
    let p = &db.pool;
    singularr::core::db::MIGRATOR.run_to(50, p).await.unwrap();
    let movie = title(p, "retained", "movie", 551).await;
    // Full binary ICU keys and provider ties can jointly exceed PostgreSQL's btree tuple limit.
    sqlx::query(
        "INSERT INTO movie_browse_titles(title_id,item,facets,search_text,sort_key,sort_title)
         SELECT $1,'{\"plays\":0}','{}','',
           decode(string_agg(md5('key'||n::text),'' ORDER BY n),'hex'),
           string_agg(md5('title'||n::text),'' ORDER BY n) FILTER (WHERE n<=64)
         FROM generate_series(1,128) n",
    )
    .bind(movie)
    .execute(p)
    .await
    .unwrap();
    sqlx::raw_sql(include_str!("../../rollback/0050_movie_browse_index.sql"))
        .execute(p)
        .await
        .unwrap();
    let state: (Option<String>,i64,i64) = sqlx::query_as(
        "SELECT to_regclass('movie_browse_titles')::text, (SELECT max(version) FROM _sqlx_migrations),
         (SELECT id FROM titles WHERE ext_key='retained')",
    ).fetch_one(p).await.unwrap();
    assert_eq!(state, (None, 49, movie));
    singularr::core::db::migrate(p).await.unwrap();
    assert!(dirty(p).await.is_empty());
    db.drop_db().await;
}
