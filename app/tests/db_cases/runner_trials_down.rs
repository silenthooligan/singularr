//! The way back from 0157 (trials of the step runner): refused while such a trial is kept, and
//! otherwise the schema as it was. The upgrade applies again.

use super::native_monitoring_down::{applied, schema};
use super::{TestDb, db};

#[tokio::test]
async fn the_down_script_of_0157_keeps_the_trials_of_the_step_runner() {
    let Some(t) = TestDb::bare("runner_trials_down").await else {
        return;
    };
    let p = &t.pool;
    let insert = "INSERT INTO processing_runs (id, integration, job_id, flow, state, created_at, raw, controller, class, flow_key, flow_version, trial, plan)
         VALUES ($1, 'tdarr', $1, 'flow', 'checked', now(), '{}', true, 'hand', 'flow', 1, true, $2)";
    let runner = serde_json::json!({"runner": true, "output": {"to": "manager"}, "frame": {"native": false}});
    let native =
        serde_json::json!({"native": true, "output": {"to": "manager"}, "frame": {"native": true}});
    let launcher = serde_json::json!({"output": {"to": "manager"}, "frame": {"native": false}});
    let add = |id: &'static str, plan: &serde_json::Value| {
        sqlx::query(insert).bind(id).bind(plan.clone()).execute(p)
    };
    db::MIGRATOR.run_to(156, p).await.unwrap();
    let before = schema(p).await;
    assert!(add("early", &runner).await.is_err());
    db::MIGRATOR.run_to(157, p).await.unwrap();
    add("native", &native).await.unwrap();
    add("runner", &runner).await.unwrap();
    assert!(add("launcher", &launcher).await.is_err());
    let down = include_str!("../../rollback/0157_runner_trials.sql");
    let mut conn = p.acquire().await.unwrap();
    let refused = sqlx::raw_sql(down)
        .execute(&mut *conn)
        .await
        .unwrap_err()
        .to_string();
    assert!(
        refused.contains("Trials of the step runner remain"),
        "{refused}"
    );
    sqlx::raw_sql("ROLLBACK").execute(&mut *conn).await.unwrap();
    drop(conn);
    assert!(applied(p, 157).await);
    sqlx::query("DELETE FROM processing_runs WHERE id = 'runner'")
        .execute(p)
        .await
        .unwrap();
    sqlx::raw_sql(down).execute(p).await.unwrap();
    assert!(!applied(p, 157).await);
    assert_eq!(schema(p).await, before);
    db::MIGRATOR.run_to(157, p).await.unwrap();
    assert!(applied(p, 157).await);
    t.drop_db().await;
}
