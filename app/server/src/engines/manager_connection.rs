//! A workspace key belongs to one explicitly provisioned, read-only manager.
//! The installation always owns the URL and service ID. Apply saved values only at startup.
use crate::core::config::{Config, Integration, integration_warnings};
use crate::core::error::{AppError, AppResult};
use crate::engines::feeds::Sealer;
use singularr_platform::credentials::CredentialKey;
use sqlx::{PgConnection, PgPool};

#[derive(sqlx::FromRow)]
pub struct Saved {
    pub installation: String,
    pub manager: String,
    pub kind: String,
    pub endpoint: String,
    pub display_name: Option<String>,
    pub revision: i64,
    pub sealed_key: Vec<u8>,
}

impl Saved {
    pub fn context(&self) -> String {
        format!(
            "singularr/manager/v1\0{}\0{}\0{}\0{}\0{}",
            self.installation, self.manager, self.kind, self.endpoint, self.revision
        )
    }

    pub(crate) fn matches(&self, service: &Integration) -> bool {
        self.manager == service.id
            && self.kind == service.kind.as_str()
            && service.url.as_deref() == Some(self.endpoint.as_str())
            && service.workspace_key.is_some()
    }

    pub(crate) fn open(&self, sealer: &Sealer) -> AppResult<String> {
        sealer
            .open(&self.context(), &self.sealed_key)
            .and_then(|b| String::from_utf8(b).ok())
            .ok_or_else(|| {
                AppError::Internal(
                    "Restore the original installation key before using this connection.".into(),
                )
            })
    }
}

/// What a save says where the installation was restored without its key.
const LOST_KEY: &str = "The key that protects this installation's saved passwords is missing. Put connection.key back from your backup, restart Singularr and try again.";

/// The installation's key, for a credential about to be saved. What is saved already has to open with
/// it: a key lost after a restore must not silently split the installation.
pub(crate) async fn installation_key(
    db: &mut PgConnection,
    sealer: &Sealer,
) -> AppResult<CredentialKey> {
    let key = sealer.key(false);
    let (opened, total) = crate::backup::open_sealed(db, key.as_ref()).await?;
    if opened != total {
        return Err(AppError::Forbidden(LOST_KEY.into()));
    }
    key.or_else(|| sealer.key(total == 0))
        .ok_or_else(|| AppError::Internal("The installation key is unavailable.".into()))
}

pub(crate) async fn read(db: &mut PgConnection, id: &str) -> AppResult<Option<Saved>> {
    Ok(sqlx::query_as("SELECT installation::text, manager, kind, m.endpoint, display_name, m.revision, sealed_key
                  FROM manager_connections m CROSS JOIN plex_connection p WHERE p.singleton AND manager=$1")
        .bind(id).fetch_optional(db).await?)
}

/// Invalid or mismatched rows stay offline. The old credential must never
/// follow an edited deployment address, even if the manager ID is unchanged.
pub async fn apply(pool: &PgPool, mut config: Config) -> AppResult<Config> {
    if !config
        .integrations
        .iter()
        .any(|i| i.workspace_key.is_some())
    {
        return Ok(config);
    }
    if !crate::core::config::workspace_addresses_distinct(&config.integrations) {
        return Err(AppError::Internal(
            "Workspace manager addresses overlap.".into(),
        ));
    }
    let initial = integration_warnings(config.management_path, &config.integrations);
    let mut db = pool.acquire().await?;
    let sealer = Sealer::of(&config);
    for service in &mut config.integrations {
        if service.workspace_key.is_none() {
            continue;
        }
        let Some(row) = read(&mut db, &service.id).await? else {
            continue;
        };
        if !row.matches(service) {
            tracing::warn!(manager=%service.id, "Manager endpoint changed. Saved key withheld.");
            continue;
        }
        let Ok(key) = row.open(&sealer) else {
            tracing::warn!(manager=%service.id, "Saved manager key unavailable");
            continue;
        };
        let Some(arr) = config.arrs.iter_mut().find(|a| a.id == service.id) else {
            continue;
        };
        let pin = service.workspace_key.as_mut().expect("workspace entry");
        if pin.name_editable
            && let Some(name) = row.display_name
        {
            service.name = name;
        }
        pin.revision = row.revision;
        arr.api_key = Some(key.clone());
        service.secret = Some(key);
        config.management_path = "connected";
    }
    config.warnings.retain(|warning| !initial.contains(warning));
    config.warnings.extend(integration_warnings(
        config.management_path,
        &config.integrations,
    ));
    Ok(config)
}
