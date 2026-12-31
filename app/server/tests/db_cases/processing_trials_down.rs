//! A previous version must never clean a trial folder after a downgrade.

use super::native_monitoring_down::{applied, schema};
use super::{TestDb, db};

#[tokio::test]
async fn processing_trials_upgrade_and_rollback_keep_normal_runs_and_protect_trials() {
    let Some(t) = TestDb::bare("processing_trials_down").await else {
        return;
    };
    let p = &t.pool;
    db::MIGRATOR.run_to(96, p).await.unwrap();
    let before = schema(p).await;
    sqlx::query(
        "INSERT INTO processing_runs (id, integration, job_id, flow, state, created_at, raw)
         VALUES ('tdarr:old', 'tdarr', 'old', 'flow', 'checked', now(), '{}')",
    )
    .execute(p)
    .await
    .unwrap();
    db::MIGRATOR.run_to(97, p).await.unwrap();
    let script = include_str!("../../rollback/0097_processing_trials.sql");
    sqlx::raw_sql(script).execute(p).await.unwrap();
    assert!(!applied(p, 97).await);
    assert_eq!(schema(p).await, before);
    db::MIGRATOR.run_to(97, p).await.unwrap();
    let trial: bool =
        sqlx::query_scalar("SELECT trial FROM processing_runs WHERE id = 'tdarr:old'")
            .fetch_one(p)
            .await
            .unwrap();
    assert!(!trial);
    sqlx::query(
        r#"INSERT INTO processing_runs
             (id, integration, job_id, flow, state, created_at, raw, controller, flow_key,
              flow_version, class, plan, trial, source_path)
           VALUES ('tdarr:test', 'tdarr', 'test', 'flow', 'verifying', now(), '{}', true, 'flow',
                   1, 'hand', '{"native":true,"frame":{"native":true},"output":{"to":"manager"}}',
                   true, '/media/sample.mkv')"#,
    )
    .execute(p)
    .await
    .unwrap();
    let conflict = sqlx::query(
        "INSERT INTO processing_runs
             (id, integration, job_id, flow, state, created_at, raw, controller, flow_key,
              flow_version, class, source_path)
         VALUES ('tdarr:next', 'tdarr', 'next', 'flow', 'queued', now(), '{}', true, 'flow',
                 1, 'hand', '/media/sample.mkv')",
    )
    .execute(p)
    .await
    .unwrap_err();
    assert!(conflict.as_database_error().unwrap().is_unique_violation());
    for state in ["handing_back", "imported", "placed"] {
        let error = sqlx::query("UPDATE processing_runs SET state = $1 WHERE trial")
            .bind(state)
            .execute(p)
            .await
            .unwrap_err();
        assert_eq!(
            error.as_database_error().unwrap().code().as_deref(),
            Some("23514")
        );
    }
    let mut conn = p.acquire().await.unwrap();
    let error = sqlx::raw_sql(script).execute(&mut *conn).await.unwrap_err();
    assert!(
        error.to_string().contains("Processing trials remain"),
        "{error}"
    );
    sqlx::raw_sql("ROLLBACK").execute(&mut *conn).await.unwrap();
    drop(conn);
    assert!(applied(p, 97).await);
    t.drop_db().await;
}
