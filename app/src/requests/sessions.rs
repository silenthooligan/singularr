//! The portal's sessions, kept by the full process: a job prunes the ones that ended or expired
//! long ago and the end markers no session holds (`store::prune_sessions`).
//!
//! What is kept: every live session; every session that ended (signed out, revoked) or expired
//! less than [`KEPT_DAYS`] days ago; the newest session of each Plex account whatever its age,
//! which is that account's last sign-in on the owner's Viewer access; and the end marker of each
//! session that is kept, so an ended session stays ended. Everything else goes: an end marker of
//! no session at once (earlier versions wrote one for any cookie at sign-out), an older session
//! of an account [`KEPT_DAYS`] days after it ended or expired.

use crate::core::runtime::{Cx, Done, Failed, Handler};
use sqlx::PgPool;
use std::time::Duration;

/// The schedule of the pruning.
pub const JOB: &str = "singularr:portal-sessions";

/// The kind of the pruning's job: its handler.
pub const KIND: &str = "requests.sessions";

/// How long an ended or expired session is kept.
pub const KEPT_DAYS: i64 = 30;

/// How often the pruning runs.
pub const EVERY: Duration = Duration::from_secs(6 * 3600);

/// The wait before the first run after the first start.
pub const FIRST_WAIT: Duration = Duration::from_secs(600);

/// `requests.sessions`: [`super::store::prune_sessions`] with [`KEPT_DAYS`].
pub struct SessionsJob {
    pub pool: PgPool,
}

#[async_trait::async_trait]
impl Handler for SessionsJob {
    async fn run(&self, _cx: Cx) -> Result<Done, Failed> {
        match super::store::prune_sessions(&self.pool, chrono::Duration::days(KEPT_DAYS)).await {
            Ok((sessions, markers)) => {
                if sessions + markers > 0 {
                    tracing::info!(sessions, markers, "the portal's old sessions were pruned");
                }
                Ok(Done::from(format!(
                    "{}, {}",
                    crate::core::units::counted(sessions as i64, "session", "sessions"),
                    crate::core::units::counted(markers as i64, "end marker", "end markers")
                )))
            }
            Err(e) => {
                tracing::warn!(error = %e, "the portal's old sessions were not pruned");
                Err(Failed::from(e.to_string()))
            }
        }
    }
}
