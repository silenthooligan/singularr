//! The installation's signing key for Web Push (VAPID, RFC 8292), in `push_signing_key`.
//!
//! - One key for the installation, made when it is first asked for. A browser subscribes a
//!   device with its public half, so a new key would orphan every device: the row is never
//!   replaced, and a key that does not open is an error, never a reason to make another.
//! - The private half is sealed with the installation's key, for this installation and this
//!   public half. A restore check opens it through [`context`] too (`backup`).
use crate::core::error::{AppError, AppResult};
use crate::engines::feeds::Sealer;
use singularr_platform::push::SigningKey;
use sqlx::{PgConnection, PgPool};

/// What the private half is sealed for.
pub fn context(installation: &str, public_key: &str) -> String {
    format!("singularr/push-key/v1\0{installation}\0{public_key}")
}

/// The key as stored: the installation, the public half and the sealed private half.
pub type Saved = (String, String, Vec<u8>);

/// The saved key, when one was made.
pub async fn saved(conn: &mut PgConnection) -> Result<Option<Saved>, sqlx::Error> {
    sqlx::query_as(
        "SELECT p.installation::text, k.public_key, k.sealed
         FROM push_signing_key k CROSS JOIN plex_connection p WHERE p.singleton",
    )
    .fetch_optional(conn)
    .await
}

fn unusable() -> AppError {
    AppError::Internal("Could not use the push signing key.".into())
}

fn opened(sealer: &Sealer, (installation, public_key, sealed): &Saved) -> AppResult<SigningKey> {
    let document = sealer
        .open(&context(installation, public_key), sealed)
        .ok_or_else(unusable)?;
    let key = SigningKey::read(&document).map_err(|_| unusable())?;
    if key.public() != *public_key {
        return Err(unusable());
    }
    Ok(key)
}

/// The installation's signing key. The first call makes it, and two that race agree on one: the
/// row is written once, and each reads what was written.
pub async fn signing_key(pool: &PgPool, sealer: &Sealer) -> AppResult<SigningKey> {
    let mut conn = pool.acquire().await?;
    if let Some(row) = saved(&mut conn).await? {
        return opened(sealer, &row);
    }
    let installation: String =
        sqlx::query_scalar("SELECT installation::text FROM plex_connection WHERE singleton")
            .fetch_one(&mut *conn)
            .await?;
    let document = SigningKey::generate().map_err(|_| unusable())?;
    let public_key = SigningKey::read(&document)
        .map_err(|_| unusable())?
        .public();
    let sealed = sealer
        .seal(&context(&installation, &public_key), &document)
        .ok_or_else(unusable)?;
    sqlx::query(
        "INSERT INTO push_signing_key (public_key, sealed) VALUES ($1, $2)
         ON CONFLICT (singleton) DO NOTHING",
    )
    .bind(&public_key)
    .bind(&sealed)
    .execute(&mut *conn)
    .await?;
    let row = saved(&mut conn).await?.ok_or_else(unusable)?;
    opened(sealer, &row)
}
