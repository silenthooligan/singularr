//! The way back from 0096 (owner second factor sealed): the down script gives back the schema
//! the migrations before it left, and the owner account stays. It refuses, and changes nothing,
//! while the account holds a sealed authenticator key, and once a migration was applied after
//! 96.

use super::native_monitoring_down::{applied, schema};
use super::{TestDb, db};
use sqlx::PgPool;

/// The down script of 0096, read when the test runs.
const DOWN: &str = concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/rollback/0096_owner_second_factor_sealed.sql"
);

/// The owner account, with no second factor.
const ACCOUNT: &str = "INSERT INTO owner_account (id, email, password_hash, password_changed_at,
                                                  created_at)
                       VALUES (1, 'owner@example.com', 'a test hash', now(), now())";

/// The down script run on its own connection: its error, when it refused. A refusal leaves the
/// script's transaction open, and it is rolled back here.
async fn down(pool: &PgPool, script: &str) -> Option<String> {
    let mut conn = pool.acquire().await.unwrap();
    match sqlx::raw_sql(sqlx::AssertSqlSafe(script.to_string()))
        .execute(&mut *conn)
        .await
    {
        Ok(_) => None,
        Err(e) => {
            sqlx::raw_sql("ROLLBACK").execute(&mut *conn).await.unwrap();
            Some(e.to_string())
        }
    }
}

async fn emails(pool: &PgPool) -> Vec<String> {
    sqlx::query_scalar("SELECT email FROM owner_account")
        .fetch_all(pool)
        .await
        .unwrap()
}

#[tokio::test]
async fn the_down_script_of_0096_gives_back_the_schema_before_it_and_refuses_over_a_sealed_key() {
    let Some(t) = TestDb::bare("owner_sealed_down").await else {
        return;
    };
    let p = &t.pool;
    db::MIGRATOR.run_to(95, p).await.unwrap();
    let before = schema(p).await;
    db::MIGRATOR
        .run_to(96, p)
        .await
        .expect("the upgrade applies");
    sqlx::query(ACCOUNT).execute(p).await.unwrap();

    let script =
        std::fs::read_to_string(DOWN).expect("server/rollback/0096_owner_second_factor_sealed.sql");
    // A sealed key: the version before cannot open it, so the script refuses and changes nothing.
    sqlx::query("UPDATE owner_account SET totp_key_sealed = '\\x0102'::bytea")
        .execute(p)
        .await
        .unwrap();
    let refused = down(p, &script).await.expect("the script refuses");
    assert!(
        refused.contains("the down script of 0096 refuses: the owner account holds a sealed"),
        "{refused}"
    );
    assert!(applied(p, 96).await, "the refusal changed nothing");
    sqlx::query("UPDATE owner_account SET totp_key_sealed = NULL, totp_pending_sealed = '\\x03'")
        .execute(p)
        .await
        .unwrap();
    assert!(down(p, &script).await.is_some(), "a key being set up");
    assert!(applied(p, 96).await, "the refusal changed nothing");

    // With the second factor off it applies, and the account stays.
    sqlx::query("UPDATE owner_account SET totp_pending_sealed = NULL")
        .execute(p)
        .await
        .unwrap();
    assert_eq!(down(p, &script).await, None);
    let after = schema(p).await;
    assert_eq!(after.len(), before.len());
    for ((name, was), (_, now)) in before.iter().zip(&after) {
        assert_eq!(now, was, "{name} differs after the down script");
    }
    assert!(!applied(p, 96).await);
    assert_eq!(emails(p).await, ["owner@example.com"]);

    db::migrate(p).await.expect("the upgrade applies again");
    assert!(applied(p, 96).await);
    // A migration applied after 96: the script refuses and changes nothing.
    sqlx::query(
        "INSERT INTO _sqlx_migrations
             (version, description, success, checksum, execution_time, installed_on)
         SELECT (SELECT max(version) + 1 FROM _sqlx_migrations), 'another branch', true,
                '\\x00'::bytea, 0, installed_on + interval '1 second'
         FROM _sqlx_migrations WHERE version = 96",
    )
    .execute(p)
    .await
    .unwrap();
    let refused = down(p, &script).await.expect("the script refuses");
    assert!(
        refused.contains("the down script of 0096 refuses: a migration was applied after 96"),
        "{refused}"
    );
    assert!(applied(p, 96).await);
    let column: bool = sqlx::query_scalar(
        "SELECT EXISTS (SELECT FROM information_schema.columns
                        WHERE table_name = 'owner_account' AND column_name = 'totp_key_sealed')",
    )
    .fetch_one(p)
    .await
    .unwrap();
    assert!(column, "the refusal changed nothing");
    t.drop_db().await;
}
