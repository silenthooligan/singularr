//! Admission policy belongs to the workspace. Only an active revision is visible to Requests.
use chrono::{DateTime, Utc};
use sqlx::PgPool;

#[derive(serde::Serialize, utoipa::ToSchema, sqlx::FromRow)]
#[serde(rename_all = "camelCase")]
pub struct PortalPolicy {
    pub revision: i64,
    pub singularr_only: bool,
    pub auto_enroll: bool,
    /// Household approval rules replace individual automatic switches for new Singularr requests.
    pub household_rules: bool,
    pub active: bool,
    pub server: Option<String>,
    pub machine: Option<String>,
    pub connection_revision: i64,
    pub inherited: i64,
}

#[derive(serde::Deserialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct PolicyChange {
    pub revision: i64,
    pub singularr_only: bool,
    pub auto_enroll: bool,
    pub machine: Option<String>,
    pub connection_revision: i64,
}

pub async fn portal_policy(
    pool: &PgPool,
    server: Option<&str>,
) -> Result<PortalPolicy, sqlx::Error> {
    sqlx::query_as(
        "SELECT p.revision, p.singularr_only, p.plex_machine IS NOT NULL AS auto_enroll,
                (SELECT enabled FROM request_approval_current JOIN request_approval_versions USING(revision)) AS household_rules,
                EXISTS (SELECT FROM face_plex_enrollment) AND p.plex_server IS NOT DISTINCT FROM $1::text AS active,
                $1::text AS server, c.revision AS connection_revision,
                (SELECT machine FROM request_plex_server WHERE integration=$1) AS machine,
                (SELECT count(DISTINCT u.plex_id) FROM seerr_users u WHERE u.site='plex' AND u.plex_id>0
                    AND NOT EXISTS (SELECT FROM request_viewer_grants g WHERE g.plex_account_id=u.plex_id)) AS inherited
         FROM request_portal_policy p CROSS JOIN plex_connection c",
    )
    .bind(server)
    .fetch_one(pool)
    .await
}

/// Serialize policy changes with session creation, including the first session for an ID.
/// The caller checks the live server identity before taking the locks.
pub async fn change_portal_policy(
    pool: &PgPool,
    server: Option<&str>,
    change: &PolicyChange,
) -> Result<bool, sqlx::Error> {
    let mut tx = pool.begin().await?;
    let revision: i64 = sqlx::query_scalar("SELECT revision FROM plex_connection FOR SHARE")
        .fetch_one(&mut *tx)
        .await?;
    if revision != change.connection_revision {
        return Ok(false);
    }
    let changed = sqlx::query(
        "UPDATE request_portal_policy SET revision=revision+1, singularr_only=$2,
            plex_server=CASE WHEN $3 THEN $4 ELSE NULL END,
            plex_machine=CASE WHEN $3 THEN $5 ELSE NULL END,
            plex_revision=CASE WHEN $3 THEN $6::bigint ELSE NULL END
         WHERE revision=$1 AND (NOT $3 OR ($2 AND EXISTS (
             SELECT FROM request_plex_server WHERE integration=$4 AND machine=$5)))",
    )
    .bind(change.revision)
    .bind(change.singularr_only)
    .bind(change.auto_enroll)
    .bind(server)
    .bind(&change.machine)
    .bind(revision)
    .execute(&mut *tx)
    .await?;
    if changed.rows_affected() != 1 {
        return Ok(false);
    }
    sqlx::query(
        "INSERT INTO request_session_ends(token_sha256)
         SELECT token_sha256 FROM request_sessions WHERE expires_at > now()
         ON CONFLICT DO NOTHING",
    )
    .execute(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok(true)
}

/// A changed Plex identity invalidates the binding even when the replacement
/// server has too few items for the inventory pass to accept its listing.
pub async fn check_enrollment_server(
    pool: &PgPool,
    server: &str,
    machine: Option<&str>,
) -> Result<(), sqlx::Error> {
    sqlx::query(
        "UPDATE request_portal_policy SET plex_revision=-1, revision=revision+1
         WHERE plex_server=$1 AND plex_revision>=0 AND plex_machine IS DISTINCT FROM $2",
    )
    .bind(server)
    .bind(machine)
    .execute(pool)
    .await?;
    Ok(())
}

/// No enrollment inventory or token is available through this view.
pub async fn enrollment_revision(pool: &PgPool) -> Result<Option<i64>, sqlx::Error> {
    sqlx::query_scalar("SELECT revision FROM face_plex_enrollment")
        .fetch_optional(pool)
        .await
}

pub struct VerifiedShares {
    pub revision: i64,
    pub name: Option<String>,
    pub servers: Vec<String>,
}

/// The transaction-local account and server IDs come only from the same Plex PIN.
/// The INSERT trigger checks the live binding and a block under the viewer lock.
pub async fn start_shared_session(
    pool: &PgPool,
    token_sha256: &str,
    id: i64,
    expires: DateTime<Utc>,
    pin: &str,
    shares: &VerifiedShares,
) -> Result<(), sqlx::Error> {
    let mut tx = pool.begin().await?;
    let proof = serde_json::json!({
        "pin":pin, "account":id, "revision":shares.revision,
        "name":shares.name, "servers":shares.servers,
    });
    sqlx::query("SELECT set_config('singularr.plex_admission',$1,true)")
        .bind(proof.to_string())
        .execute(&mut *tx)
        .await?;
    sqlx::query(sqlx::AssertSqlSafe(
        super::REQUEST_SESSIONS.insert("VALUES ($1, $2, $3, $4)"),
    ))
    .bind(token_sha256)
    .bind(id)
    .bind(expires)
    .bind(pin)
    .execute(&mut *tx)
    .await?;
    tx.commit().await
}
