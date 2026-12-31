//! Settings: everything that configures Singularr, described as data. The mechanism is the
//! platform's (`singularr_platform::settings`): the sources of a value, the saved values, the
//! views and the save. The fields are the app's ([`registry`]). The app's configuration hands
//! them to the mechanism.

pub mod registry;

use crate::catalog::movie_imports as imports;
use crate::core::config::Config;
use crate::core::model::{Area, Need};
use singularr_platform::settings::Described;
pub use singularr_platform::settings::{
    FieldNeed, INSTANCE, Locale, LocaleValue, PatchError, model, person, store, user_scope,
};

/// The settings of this process over the app's configuration and its fields.
pub type Settings = singularr_platform::settings::Settings<Config>;

/// The configuration check's warning for a management path saved, or set in the instance file,
/// as the Connected stack while no Radarr or Sonarr is configured. The value stays; the pin in the
/// environment has the configuration's own warning.
pub fn path_warning(settings: &Settings) -> Option<String> {
    const KEY: &str = "general.managementPath";
    (settings.text(KEY).as_deref() == Some("connected")
        && settings.source_of(KEY) != Some("environment")
        && !settings
            .config()
            .integrations
            .iter()
            .any(|i| i.configured_manager()))
    .then(|| {
        "The management path is connected, but neither Radarr nor Sonarr is configured: the \
         Connected stack needs one for the catalog, search and import"
            .to_string()
    })
}

impl Described for Config {
    fn sections() -> &'static [registry::Section] {
        registry::SECTIONS
    }

    fn integration_value(&self, key: &str) -> Option<serde_json::Value> {
        (key == "general.managementPath"
            && self.integrations.iter().any(|i| i.configured_manager()))
        .then(|| serde_json::json!("connected"))
    }

    /// The Connected stack needs a configured Radarr or Sonarr to keep the catalog. Queue roots
    /// lie on the process's writable mounts, apart from each other and from the app's own
    /// folders, and a library scans at least one container.
    async fn refuse(&self, key: &str, value: &serde_json::Value) -> Option<String> {
        use crate::processing::setup;
        match key {
            "general.managementPath" => (value.as_str() == Some("connected")
                && !self.integrations.iter().any(|i| i.configured_manager()))
            .then(|| "Needs a configured Radarr or Sonarr".to_string()),
            imports::APPROVAL => imports::approval_target(self, value).err(),
            imports::PROFILES | imports::GROUPS | imports::EDITIONS => imports::refuse(key, value),
            setup::ROOTS => {
                let own = setup::own_folders(self);
                let value = value.clone();
                tokio::task::spawn_blocking(move || {
                    setup::refuse_roots(&value, &setup::Mounts::read(), &own)
                })
                .await
                .unwrap_or_else(|_| Some("Could not check the queue folders".to_string()))
            }
            setup::CONTAINERS => value
                .as_array()
                .is_some_and(Vec::is_empty)
                .then(|| "At least one container".to_string()),
            _ => None,
        }
    }

    /// The processing setup the flows folder's controller file names, as last read: the queue
    /// roots, and the library fields when it names a library template.
    fn pinned(&self, key: &str) -> Option<(serde_json::Value, String)> {
        use crate::processing::{flows, setup};
        if !key.starts_with("integrations.processing.") {
            return None;
        }
        let folder = flows::cached(self.flows_path.as_deref()?)?;
        setup::pinned(&folder, key)
    }

    fn instance_path(&self) -> Option<&str> {
        self.bootstrap.instance_path.as_deref()
    }

    /// The fields another change than Singularr's `settings` decides: the processing queue's
    /// limits and pauses (`processing: queue`, as `PATCH /api/v1/processing/queue`), the policy's
    /// source (`settings: profiles`, as its import), the flows' source (`processing: flows`, as
    /// theirs); the workspace's address the portal links to, the portal's address the workspace
    /// links to, the sign-out link and the management path (who decides what to grab and who
    /// writes the files) stay the owner's alone, as do the queue roots (where the server writes
    /// runs). The library defaults are the flows' change (`processing: flows`), as Apply is.
    fn need_of(key: &str) -> FieldNeed {
        use crate::processing::{runs, setup};
        const QUEUE: [&str; 8] = [
            runs::LIMIT_HAND,
            runs::LIMIT_RULE,
            runs::LIMIT_BATCH,
            runs::LIMIT_ALL,
            runs::PAUSED,
            runs::PAUSED_HAND,
            runs::PAUSED_RULE,
            runs::PAUSED_BATCH,
        ];
        match key {
            k if imports::FIELDS.contains(&k) => FieldNeed::Owner,
            k if QUEUE.contains(&k) => FieldNeed::Grant(Need::change(Area::Processing, "queue")),
            crate::policy::saved::SOURCE => {
                FieldNeed::Grant(Need::change(Area::Settings, "profiles"))
            }
            crate::processing::flows::SOURCE => {
                FieldNeed::Grant(Need::change(Area::Processing, "flows"))
            }
            k if setup::LIBRARY.iter().any(|(l, _)| *l == k) => {
                FieldNeed::Grant(Need::change(Area::Processing, "flows"))
            }
            // Where the owner's sign-out and the links between the workspace and the portal
            // lead: a key that saves settings must not point them at another site. The
            // management path decides who grabs and who writes the files.
            "general.url"
            | "general.signOutUrl"
            | "portal.url"
            | "general.managementPath"
            | setup::ROOTS => FieldNeed::Owner,
            _ => FieldNeed::Grant(crate::core::model::SAVE_SETTINGS),
        }
    }
}

#[cfg(test)]
mod tests;
