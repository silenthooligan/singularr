//! Settings: everything that configures Singularr, described as data. The mechanism is the
//! platform's (`singularr_platform::settings`): the sources of a value, the saved values, the
//! views and the save. The fields are the app's ([`registry`]). The app's configuration hands
//! them to the mechanism.

pub mod registry;

use crate::core::config::Config;
use crate::core::model::{Area, Need};
use singularr_platform::settings::Described;
pub use singularr_platform::settings::{
    FieldNeed, INSTANCE, Locale, LocaleValue, PatchError, model, person, store, user_scope,
};

/// The settings of this process over the app's configuration and its fields.
pub type Settings = singularr_platform::settings::Settings<Config>;

impl Described for Config {
    fn sections() -> &'static [registry::Section] {
        registry::SECTIONS
    }

    fn integration_value(&self, key: &str) -> Option<serde_json::Value> {
        (key == "general.managementPath"
            && self.integrations.iter().any(|i| i.configured_manager()))
        .then(|| serde_json::json!("connected"))
    }

    fn instance_path(&self) -> Option<&str> {
        self.bootstrap.instance_path.as_deref()
    }

    /// The fields another change than Singularr's `settings` decides: the processing queue's
    /// limits and pauses (`processing: queue`, as `PATCH /api/v1/processing/queue`), the policy's
    /// source (`settings: profiles`, as its import), the flows' source (`processing: flows`, as
    /// theirs); the workspace's address the portal links to and the sign-out link stay the
    /// owner's alone.
    fn need_of(key: &str) -> FieldNeed {
        use crate::processing::runs;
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
            k if QUEUE.contains(&k) => FieldNeed::Grant(Need::change(Area::Processing, "queue")),
            crate::policy::saved::SOURCE => {
                FieldNeed::Grant(Need::change(Area::Settings, "profiles"))
            }
            crate::processing::flows::SOURCE => {
                FieldNeed::Grant(Need::change(Area::Processing, "flows"))
            }
            "general.url" | "general.signOutUrl" => FieldNeed::Owner,
            _ => FieldNeed::Grant(crate::core::model::SAVE_SETTINGS),
        }
    }
}

#[cfg(test)]
mod tests;
