//! A downgrade drops retry metadata, keeping the rule log intact.

use super::native_monitoring_down::{applied, schema};
use super::{TestDb, db};

#[tokio::test]
async fn import_receipts_rollback_preserves_log_history() {
    let Some(t) = TestDb::bare("import_receipts_down").await else {
        return;
    };
    let p = &t.pool;
    db::MIGRATOR.run_to(97, p).await.unwrap();
    let before = schema(p).await;
    db::MIGRATOR.run_to(98, p).await.unwrap();
    sqlx::raw_sql("WITH rule AS (INSERT INTO processing_rules (name,run_on,service,flow,created_by,updated_by)
        VALUES ('Test','import','singularr','convert','owner','owner') RETURNING id)
        INSERT INTO processing_rule_log (rule_id,rule_version,path,service,flow,outcome,import_identity)
        SELECT id,1,'/media/film.mkv','singularr','convert','held','[]' FROM rule").execute(p).await.unwrap();
    let script = include_str!("../../rollback/0098_import_receipts.sql");
    sqlx::raw_sql(script).execute(p).await.unwrap();
    assert!(!applied(p, 98).await);
    assert_eq!(schema(p).await, before);
    db::MIGRATOR.run_to(98, p).await.unwrap();
    assert!(applied(p, 98).await);
    let history:i64=sqlx::query_scalar("SELECT count(*) FROM processing_rule_log WHERE path='/media/film.mkv' AND outcome='held' AND import_identity IS NULL")
        .fetch_one(p).await.unwrap();
    assert_eq!(history, 1);
    t.drop_db().await;
}
