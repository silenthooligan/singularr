//! The way back from 0156 (library rules): a rule that works through a library stays, switched
//! off, as one on request, in every version it had. The other rules are untouched, and the
//! upgrade applies again.

use super::native_monitoring_down::{applied, schema};
use super::{TestDb, db};

#[tokio::test]
async fn the_down_script_of_0156_keeps_a_library_rule_switched_off() {
    let Some(t) = TestDb::bare("library_rules_down").await else {
        return;
    };
    let p = &t.pool;
    db::MIGRATOR.run_to(155, p).await.unwrap();
    let before = schema(p).await;
    db::MIGRATOR.run_to(156, p).await.unwrap();
    sqlx::raw_sql(
        r#"INSERT INTO processing_rules (id, name, enabled, run_on, at_once, service, flow, created_by, updated_by)
           VALUES (1, 'Library', true, 'library', 3, 'singularr', 'convert', 'owner', 'owner'),
                  (2, 'Import', true, 'import', NULL, 'singularr', 'convert', 'owner', 'owner');
           INSERT INTO processing_rule_versions (rule_id, version, body, saved_by)
           VALUES (1, 1, '{"name":"Library","enabled":true,"when":"library","atOnce":3}', 'owner'),
                  (2, 1, '{"name":"Import","enabled":true,"when":"import"}', 'owner');
           INSERT INTO markers (scope, name, value) VALUES ('processing', 'library-rule-1', '{}'),
                  ('processing', 'manual-rule-2', '{}');"#,
    )
    .execute(p)
    .await
    .unwrap();
    // A limit belongs to a library rule, and every library rule has one.
    for bad in [
        "UPDATE processing_rules SET at_once = NULL WHERE id = 1",
        "UPDATE processing_rules SET at_once = 41 WHERE id = 1",
        "UPDATE processing_rules SET at_once = 3 WHERE id = 2",
    ] {
        assert!(sqlx::query(bad).execute(p).await.is_err(), "{bad}");
    }
    sqlx::raw_sql(include_str!("../../rollback/0156_library_rules.sql"))
        .execute(p)
        .await
        .unwrap();
    assert!(!applied(p, 156).await);
    assert_eq!(schema(p).await, before);
    let rules: Vec<(i64, bool, String)> =
        sqlx::query_as("SELECT id, enabled, run_on FROM processing_rules ORDER BY id")
            .fetch_all(p)
            .await
            .unwrap();
    assert_eq!(
        rules,
        [(1, false, "request".into()), (2, true, "import".into())]
    );
    let bodies: Vec<serde_json::Value> =
        sqlx::query_scalar("SELECT body FROM processing_rule_versions ORDER BY rule_id")
            .fetch_all(p)
            .await
            .unwrap();
    assert_eq!(
        bodies,
        [
            serde_json::json!({"name": "Library", "enabled": false, "when": "request"}),
            serde_json::json!({"name": "Import", "enabled": true, "when": "import"}),
        ]
    );
    let markers: Vec<String> = sqlx::query_scalar(
        "SELECT name FROM markers WHERE scope = 'processing' AND name LIKE '%-rule-%'",
    )
    .fetch_all(p)
    .await
    .unwrap();
    assert_eq!(markers, ["manual-rule-2"]);
    db::MIGRATOR.run_to(156, p).await.unwrap();
    assert!(applied(p, 156).await);
    t.drop_db().await;
}
