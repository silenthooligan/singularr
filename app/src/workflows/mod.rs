//! Shared Native operations. The caller supplies application resources, never a router.
//! Search slots and in-flight followers are process local. Acts, attempts, decisions,
//! approvals, failures and file receipts remain in their existing durable stores.

pub mod automatic;
pub(crate) mod comparison;
pub mod fulfillment;
pub(crate) mod grab;
pub mod recovery;
pub(crate) mod request_targets;
pub(crate) mod routes;
pub mod scheduled;
pub mod search;

use crate::core::config::Config;
use crate::core::error::AppError;
use crate::core::journal::Journal;
use crate::core::outbox::Outbox;
use crate::engines::service::EngineSet;
use crate::metadata::service::ProviderSet;
use crate::policy::PolicyHandle;
use sqlx::PgPool;
use std::sync::Arc;
use std::time::Duration;

/// One set of resources per running workspace. Clones share admission limits
/// and in-flight work across all commands and background tasks.
pub trait Runtime: Clone + Send + Sync + 'static {
    fn config(&self) -> &Config;
    fn pool(&self) -> &PgPool;
    fn journal(&self) -> &Journal;
    fn engines(&self) -> &Arc<EngineSet>;
    fn metadata(&self) -> &ProviderSet;
    fn policy(&self) -> &PolicyHandle;
    fn native_searches(&self) -> &automatic::Running;
    /// The owner's rules for the downloads of the grabs.
    fn download_rules(&self) -> crate::acquire::cleanup::Rules;
    /// How many days plays are kept. None: forever.
    fn plays_kept(&self) -> Option<i64>;
    /// What a change of a library's files needs.
    fn files(&self) -> crate::core::error::AppResult<crate::import::ImportDeps>;
    fn outbox(&self) -> Outbox;
}

pub(crate) const SEND_WAIT: Duration = Duration::from_secs(30);

/// Only public reasons belong in a request or a retry record.
pub(crate) fn reason(error: AppError) -> String {
    match error {
        AppError::Db(_) => "Database unavailable".into(),
        AppError::Internal(_) => "Internal error".into(),
        other => other.to_string(),
    }
}
