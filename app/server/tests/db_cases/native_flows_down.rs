//! The way back from 0091 (flows Tdarr's own plugins make, #254 S3): the down script gives back
//! the schema the migrations before it left, with an apply of two variants and a run of one in
//! place; the apply and the run stay. The upgrade then applies again.

use super::native_monitoring_down::{applied, schema};
use super::{TestDb, db};

/// The down script of 0091, read when the test runs.
const DOWN: &str = concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/rollback/0091_native_flows.sql"
);

/// An apply of a flow written as two variants, against a Tdarr and its plugin versions.
const APPLIED: &str = r#"
    BEGIN;
    SET LOCAL session_replication_role = replica;
    INSERT INTO processing_flow_applies
        (key, version, integration, flow, libraries, hash, applied_by, kind, state, removed,
         tdarr_version, plugins, more_flows)
        VALUES ('convert', 1, 'tdarr', '{"_id": "singularr-convert-v00000001"}', '[]', 'h',
                'user:owner@example.com', 'apply', 'applied', '{}', '3.10.00',
                '{"ffmpegCommandSetVideoEncoder": "2.0.0"}',
                '[{"_id": "singularr-convert-v00000002"}]');
    INSERT INTO processing_runs (id, integration, job_id, flow, state, created_at, queue_path, raw, variant)
        VALUES ('tdarr:r1', 'tdarr', 'r1', 'singularr-convert-v00000002', 'staged', now(),
                '/queue/convert/file.mkv', '{}', 'v00000002');
    COMMIT;
"#;

#[tokio::test]
async fn the_down_script_of_0091_gives_back_the_schema_before_it_and_the_upgrade_applies_again() {
    let Some(t) = TestDb::bare("native_flows_down").await else {
        return;
    };
    let p = &t.pool;
    db::MIGRATOR.run_to(90, p).await.unwrap();
    let before = schema(p).await;
    db::MIGRATOR
        .run_to(91, p)
        .await
        .expect("the upgrade applies");
    sqlx::raw_sql(APPLIED).execute(p).await.unwrap();

    let script = std::fs::read_to_string(DOWN).expect("server/rollback/0091_native_flows.sql");
    sqlx::raw_sql(sqlx::AssertSqlSafe(script))
        .execute(p)
        .await
        .expect("the down script applies");
    let after = schema(p).await;
    assert_eq!(after.len(), before.len());
    for ((name, was), (_, now)) in before.iter().zip(&after) {
        assert_eq!(now, was, "{name} differs after the down script");
    }
    assert!(!applied(p, 91).await);
    let kept: i64 = sqlx::query_scalar("SELECT count(*) FROM processing_flow_applies")
        .fetch_one(p)
        .await
        .unwrap();
    assert_eq!(kept, 1, "the apply stays");
    let run: (String, String) =
        sqlx::query_as("SELECT flow, state FROM processing_runs WHERE id='tdarr:r1'")
            .fetch_one(p)
            .await
            .unwrap();
    assert_eq!(
        run,
        (
            "singularr-convert-v00000002".to_string(),
            "staged".to_string()
        )
    );

    db::migrate(p).await.expect("the upgrade applies again");
    assert!(applied(p, 91).await);
    let variant: Option<String> =
        sqlx::query_scalar("SELECT variant FROM processing_runs WHERE id='tdarr:r1'")
            .fetch_one(p)
            .await
            .unwrap();
    assert_eq!(variant, None, "the previous schema did not store variants");
    t.drop_db().await;
}
