//! Settings: everything that configures Singularr, described as data ([`registry`] holds the
//! types of the fields; the app holds the fields), each value with where it comes from, and the
//! values saved in the interface ([`store`]). The configuration the fields read is the app's
//! ([`Described`]).
//!
//! A value in force comes from the environment, the instance file, a save in the interface, or
//! the default, in that order: a variable that is set wins, then the instance file's key, then a
//! saved value, then the default. A file of the configuration's own can pin a value as the
//! instance file does ([`Described::pinned`]). A value the environment or a file fixes is
//! read-only here and names the variable or the file. Saved values are kept in memory and read from the database at
//! start ([`Settings::reload`]); a save takes effect at once wherever the value is read through
//! this module ([`Settings::value`], [`Settings::text`], the metadata [`Locale`]).

pub mod model;
pub mod registry;
pub mod store;

use crate::auth::Caller;
use crate::config::{Env, PLACEHOLDER};
use crate::journal::{Journal, JournalTx, event};
use crate::model::{Area, Need, SAVE_SETTINGS};
use chrono::{DateTime, Utc};
use model::{
    ColumnView, FieldView, GroupView, InstanceValue, OptionView, SectionView, SettingsPatch,
    SettingsSaved, SettingsView,
};
use registry::{Cell, Fallback, Field, Kind};
use serde_json::{Value, json};
use sqlx::PgPool;
use std::collections::{BTreeMap, BTreeSet};
use std::sync::{Arc, PoisonError, RwLock};

/// The scope of the installation's own values.
pub const INSTANCE: &str = "instance";

/// What the settings read of the configuration they describe: its sections of fields and the
/// instance file it was read with. The app implements it for its configuration.
///
/// The mechanism also reads four names of its own. `general.language` and `general.region`
/// give the locale the metadata providers are asked in: en-US and US without them. The
/// instance file's `[workspace]` table holds the file keys that fix fields (`workspace.name`).
/// `TZ` is the default of a time zone field: UTC without it.
pub trait Described: Clone + Send + Sync + 'static {
    /// Every section of fields, in the order the Settings page shows them.
    fn sections() -> &'static [registry::Section<Self>];
    /// The instance file, when the configuration was read with one.
    fn instance_path(&self) -> Option<&str>;

    /// A setting constrained by the installed services, including after a configuration change.
    fn integration_value(&self, _key: &str) -> Option<Value> {
        None
    }

    /// A value a file of the configuration's own pins, beside the instance file: the value in
    /// force and the file's path. It reads `file` and is not editable, as the instance file's
    /// keys are. `None`: no file pins it.
    fn pinned(&self, _key: &str) -> Option<(Value, String)> {
        None
    }

    /// Why the installed services refuse a value a caller may otherwise save, in a few words:
    /// a value they cannot serve. `None` lets it be saved. The value in force is never refused:
    /// sending it again changes nothing.
    fn refuse(
        &self,
        _key: &str,
        _value: &Value,
    ) -> impl std::future::Future<Output = Option<String>> + Send {
        std::future::ready(None)
    }

    /// What saving a field's installation value needs: Singularr's `settings`, unless the
    /// configuration names another change for the field (the queue's, a source's) or keeps it
    /// for the owner alone.
    fn need_of(_key: &str) -> FieldNeed {
        FieldNeed::Grant(SAVE_SETTINGS)
    }
}

/// The language and the region the metadata providers are asked in. The metadata service holds
/// a clone, so a save of `general.language` or `general.region` reaches it at once.
#[derive(Clone)]
pub struct Locale(Arc<RwLock<LocaleValue>>);

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LocaleValue {
    /// `en-US`.
    pub language: String,
    /// `US`.
    pub region: String,
}

impl Locale {
    pub fn new(language: &str, region: &str) -> Locale {
        Locale(Arc::new(RwLock::new(LocaleValue {
            language: language.to_string(),
            region: region.to_string(),
        })))
    }

    pub fn get(&self) -> LocaleValue {
        self.0
            .read()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }

    pub fn language(&self) -> String {
        self.get().language
    }

    pub fn region(&self) -> String {
        self.get().region
    }

    fn set(&self, value: LocaleValue) {
        *self.0.write().unwrap_or_else(PoisonError::into_inner) = value;
    }
}

impl Default for Locale {
    fn default() -> Self {
        Locale::new("en-US", "US")
    }
}

/// What saving one of the installation's values needs, by its field: a grant (Singularr's
/// `settings`, unless the configuration names another change for the field), or the owner (and a
/// key with full control).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FieldNeed {
    Grant(Need<'static>),
    Owner,
}

impl FieldNeed {
    /// Whether this caller may save the value.
    pub fn allows(self, caller: &Caller) -> bool {
        match self {
            FieldNeed::Grant(need) => caller.allows(need),
            FieldNeed::Owner => caller.full(),
        }
    }

    /// [`FieldNeed::allows`] with why not, in a sentence.
    pub fn check(self, caller: &Caller, label: &str) -> Result<(), String> {
        match self {
            FieldNeed::Grant(need) => caller.may(need).map_err(|e| e.to_string()),
            FieldNeed::Owner if self.allows(caller) => Ok(()),
            FieldNeed::Owner => Err(format!("{label} is the owner's alone.")),
        }
    }
}

/// The scope of one person's own values.
pub fn user_scope(person: &str) -> String {
    format!("user:{person}")
}

/// The person behind a caller, for their own values: the owner's address. A key is a program
/// and has no own values.
pub fn person(caller: &Caller) -> Option<String> {
    match caller {
        Caller::Owner { email } => Some(email.clone()),
        Caller::Key { .. } => None,
    }
}

/// A set variable: trimmed, not empty and not the placeholder, as the configuration reads it.
fn set(env: &dyn Env, name: &str) -> Option<String> {
    env.get(name)
        .map(|v| v.trim().to_string())
        .filter(|v| !v.is_empty() && v != PLACEHOLDER)
}

/// Where one field's value in force comes from, for the installation.
#[derive(Debug, Clone, PartialEq)]
struct Resolved {
    value: Value,
    source: &'static str,
    env: Option<String>,
    file: Option<String>,
    /// The environment or the instance file fixes it.
    fixed: bool,
    /// A secret: whether it is set.
    set: Option<bool>,
}

/// Why a save was not made.
#[derive(Debug, thiserror::Error)]
pub enum PatchError {
    /// The caller may not save this.
    #[error("{0}")]
    Forbidden(String),
    /// Nothing was stored: why, by key.
    #[error("the save was refused")]
    Refused(BTreeMap<String, String>),
    #[error(transparent)]
    Db(#[from] sqlx::Error),
}

/// One value that changes in a save.
struct PlannedValue<C: 'static> {
    field: &'static Field<C>,
    scope: String,
    own: bool,
    new: Option<Value>,
}

/// A validated settings edit. The normal settings writer and compound operations share
/// its validation, database writes, journal events and post-commit cache publication.
pub struct PreparedPatch<'a, C: Described> {
    settings: &'a Settings<C>,
    values: Vec<PlannedValue<C>>,
    actor: String,
    _guard: tokio::sync::MutexGuard<'a, ()>,
}

/// The settings of this process: the configuration it started with, what the environment and
/// the instance file fix, and the values saved in the interface.
pub struct Settings<C: Described> {
    config: C,
    /// The registry's variables that are set, with their text. A secret's text is not kept.
    env: BTreeMap<String, Option<String>>,
    /// The instance file's keys that hold a value: `workspace.name`.
    file_keys: BTreeSet<String>,
    /// The process's time zone: the default of `general.timeZone`.
    zone: String,
    saved: RwLock<BTreeMap<(String, String), Value>>,
    /// One save at a time, so each change's `from` is the value it replaced.
    save_lock: tokio::sync::Mutex<()>,
    locale: Locale,
    started: DateTime<Utc>,
}

impl<C: Described> Settings<C> {
    /// The settings of this configuration, the environment it was read from and the instance
    /// file's text. Nothing saved is known until [`Settings::reload`].
    pub fn new(config: &C, env: &dyn Env, instance: Option<&str>) -> Settings<C> {
        let mut vars = BTreeMap::new();
        for f in registry::fields::<C>() {
            for var in f.env {
                if let Some(text) = set(env, var) {
                    vars.insert(var.to_string(), (!f.is_secret()).then_some(text));
                }
            }
        }
        let mut file_keys = BTreeSet::new();
        if let Some(Ok(table)) = instance.map(toml::from_str::<toml::Table>)
            && let Some(toml::Value::Table(workspace)) = table.get("workspace")
        {
            for (key, value) in workspace {
                if value.as_str().is_some_and(|s| !s.trim().is_empty()) {
                    file_keys.insert(format!("workspace.{key}"));
                }
            }
        }
        let zone = set(env, "TZ")
            .filter(|z| zone_name(z))
            .unwrap_or_else(|| "UTC".to_string());
        let settings = Settings {
            config: config.clone(),
            env: vars,
            file_keys,
            zone,
            saved: RwLock::new(BTreeMap::new()),
            save_lock: tokio::sync::Mutex::new(()),
            locale: Locale::default(),
            started: Utc::now(),
        };
        settings.apply_locale();
        settings
    }

    /// Read the saved values from the database. Values of keys the registry no longer holds,
    /// or can no longer save, stay stored and are not used.
    pub async fn reload(&self, pool: &PgPool) -> Result<usize, sqlx::Error> {
        self.refresh_scopes(pool, None).await
    }

    /// Background workers also need changes saved on other replicas. Refresh
    /// instance values under the save lock without loading per-user settings.
    pub async fn fresh_instance_value(
        &self,
        pool: &PgPool,
        key: &str,
    ) -> Result<Value, sqlx::Error> {
        self.with_fresh_instance(pool, |settings| settings.value(key))
            .await
    }

    /// Resolve related values while the same instance read is held. A save or
    /// another refresh on this replica cannot split a worker's configuration.
    pub async fn with_fresh_instance<T>(
        &self,
        pool: &PgPool,
        project: impl FnOnce(&Self) -> T,
    ) -> Result<T, sqlx::Error> {
        let _guard = self.save_lock.lock().await;
        self.refresh_locked(pool, Some(&[INSTANCE.to_string()]))
            .await?;
        Ok(project(self))
    }

    /// A live API read observes commits from other servers and then resolves the caller's
    /// effective values with the usual environment, file and integration precedence.
    pub async fn fresh_view(
        &self,
        pool: &PgPool,
        caller: &Caller,
    ) -> Result<SettingsView, sqlx::Error> {
        let mut scopes = vec![INSTANCE.to_string()];
        if let Some(who) = person(caller) {
            scopes.push(user_scope(&who));
        }
        self.refresh_scopes(pool, Some(&scopes)).await?;
        Ok(self.view(caller))
    }

    async fn refresh_scopes(
        &self,
        pool: &PgPool,
        scopes: Option<&[String]>,
    ) -> Result<usize, sqlx::Error> {
        let _guard = self.save_lock.lock().await;
        self.refresh_locked(pool, scopes).await
    }

    async fn refresh_locked(
        &self,
        pool: &PgPool,
        scopes: Option<&[String]>,
    ) -> Result<usize, sqlx::Error> {
        let rows = store::for_scopes(pool, scopes).await?;
        let saved: BTreeMap<_, _> = rows
            .into_iter()
            .filter(|r| registry::field::<C>(&r.key).is_some_and(|f| f.saves))
            .map(|r| ((r.scope, r.key), r.value))
            .collect();
        let n = saved.len();
        {
            let mut cache = self.saved.write().unwrap_or_else(PoisonError::into_inner);
            if let Some(scopes) = scopes {
                cache.retain(|(scope, _), _| !scopes.contains(scope));
                cache.extend(saved);
            } else {
                *cache = saved;
            }
        }
        self.apply_locale();
        Ok(n)
    }

    /// Hold a value in memory as [`Settings::reload`] holds a saved row: a key the registry
    /// cannot save is left out. A saved language or region is put in force. Nothing is checked,
    /// written or journaled. The app's tests of its fields use it.
    #[cfg(feature = "testkit")]
    pub fn remember(&self, scope: &str, key: &str, value: Value) {
        if !registry::field::<C>(key).is_some_and(|f| f.saves) {
            return;
        }
        self.saved
            .write()
            .unwrap_or_else(PoisonError::into_inner)
            .insert((scope.to_string(), key.to_string()), value);
        self.apply_locale();
    }

    /// The configuration the process started with.
    pub fn config(&self) -> &C {
        &self.config
    }

    /// When this process started.
    pub fn started(&self) -> DateTime<Utc> {
        self.started
    }

    /// The language and region handle the metadata service reads.
    pub fn locale(&self) -> Locale {
        self.locale.clone()
    }

    /// The installation's value in force of a setting: `value("general.name")`. `null` for a
    /// secret, a key the registry does not hold, or a setting without a value.
    pub fn value(&self, key: &str) -> Value {
        registry::field::<C>(key)
            .map(|f| self.instance(f).value)
            .unwrap_or(Value::Null)
    }

    /// The installation's value of a setting past the pin of a file of the configuration's own
    /// ([`Described::pinned`]): what the environment, the instance file, an integration, a save
    /// or the default gives. The configuration merges what such a file leaves out with these, so a value the
    /// file pinned at its last read never comes back as the settings' own.
    pub fn unpinned(&self, key: &str) -> Value {
        registry::field::<C>(key)
            .map(|f| self.resolve(f, false).value)
            .unwrap_or(Value::Null)
    }

    /// [`Settings::value`] as text, when it is text that is not empty.
    pub fn text(&self, key: &str) -> Option<String> {
        match self.value(key) {
            Value::String(s) if !s.trim().is_empty() => Some(s),
            _ => None,
        }
    }

    /// A caller's value of a setting: their own for a setting each person sets for themselves,
    /// else the installation's.
    pub fn value_for(&self, caller: &Caller, key: &str) -> Value {
        let Some(f) = registry::field::<C>(key) else {
            return Value::Null;
        };
        person(caller)
            .filter(|_| f.user)
            .and_then(|p| self.saved_value(&user_scope(&p), f.key))
            .unwrap_or_else(|| self.instance(f).value)
    }

    /// The variable that fixes a setting, when one does: `env_of("system.policyFile")`.
    pub fn env_of(&self, key: &str) -> Option<String> {
        registry::field::<C>(key).and_then(|f| self.instance(f).env)
    }

    /// Where the installation's value of a setting comes from: `environment`, `file`, `saved` or
    /// `default`. `None` for a key the registry does not hold.
    pub fn source_of(&self, key: &str) -> Option<&'static str> {
        registry::field::<C>(key).map(|f| self.instance(f).source)
    }

    fn saved_value(&self, scope: &str, key: &str) -> Option<Value> {
        self.saved
            .read()
            .unwrap_or_else(PoisonError::into_inner)
            .get(&(scope.to_string(), key.to_string()))
            .cloned()
    }

    /// A field's default when nothing fixes or saves its value.
    pub fn fallback(&self, default: Fallback<C>) -> Value {
        match default {
            Fallback::None => Value::Null,
            Fallback::Text(t) => json!(t),
            Fallback::Int(n) => json!(n),
            Fallback::Bool(b) => json!(b),
            Fallback::List(items) => json!(items),
            Fallback::TimeZone => json!(self.zone),
            Fallback::Of(read) => read(&self.config),
        }
    }

    /// Where the installation's value of a field comes from, and what it is.
    fn instance(&self, f: &Field<C>) -> Resolved {
        self.resolve(f, true)
    }

    /// [`Settings::instance`], with the pin of a file of the configuration's own or past it.
    fn resolve(&self, f: &Field<C>, pins: bool) -> Resolved {
        let set = f
            .is_secret()
            .then(|| f.env.iter().any(|v| self.env.contains_key(*v)));
        if let Some(var) = f.env.iter().find(|v| self.env.contains_key(**v)) {
            let value = if f.is_secret() {
                Value::Null
            } else {
                match f.read {
                    Some(read) => read(&self.config),
                    None => self
                        .env
                        .get(*var)
                        .cloned()
                        .flatten()
                        .map(Value::String)
                        .unwrap_or(Value::Null),
                }
            };
            return Resolved {
                value,
                source: "environment",
                env: Some(var.to_string()),
                file: None,
                fixed: true,
                set,
            };
        }
        if let Some(key) = f.file
            && self.file_keys.contains(key)
        {
            return Resolved {
                value: f.read.map(|read| read(&self.config)).unwrap_or(Value::Null),
                source: "file",
                env: None,
                file: self.config.instance_path().map(str::to_string),
                fixed: true,
                set,
            };
        }
        if pins && let Some((value, file)) = self.config.pinned(f.key) {
            return Resolved {
                value,
                source: "file",
                env: None,
                file: Some(file),
                fixed: true,
                set,
            };
        }
        if let Some(value) = self.config.integration_value(f.key) {
            return Resolved {
                value,
                source: "integration",
                env: None,
                file: None,
                fixed: true,
                set,
            };
        }
        if f.saves
            && let Some(value) = self.saved_value(INSTANCE, f.key)
        {
            return Resolved {
                value,
                source: "saved",
                env: None,
                file: None,
                fixed: false,
                set,
            };
        }
        let value = if f.is_secret() {
            Value::Null
        } else if f.saves {
            self.fallback(f.default)
        } else {
            f.read
                .map(|read| read(&self.config))
                .unwrap_or_else(|| self.fallback(f.default))
        };
        Resolved {
            value,
            source: "default",
            env: None,
            file: None,
            fixed: false,
            set,
        }
    }

    fn apply_locale(&self) {
        self.locale.set(LocaleValue {
            language: self
                .text("general.language")
                .unwrap_or_else(|| "en-US".to_string()),
            region: self
                .text("general.region")
                .unwrap_or_else(|| "US".to_string()),
        });
    }

    /// The whole schema with the values a caller sees. The values of private fields are
    /// withheld from a key without the `settings` grant; secrets are never sent. The
    /// installation's values are editable for the owner and a key whose grant covers Singularr's
    /// `settings`.
    pub fn view(&self, caller: &Caller) -> SettingsView {
        let who = person(caller);
        let see = caller.allows(Need::read(Area::Settings));
        SettingsView {
            sections: C::sections()
                .iter()
                .map(|s| SectionView {
                    id: s.id.to_string(),
                    label: s.label.to_string(),
                    summary: s.summary.to_string(),
                    panels: s.panels.iter().map(|p| p.to_string()).collect(),
                    groups: s
                        .groups
                        .iter()
                        .map(|g| GroupView {
                            id: g.id.to_string(),
                            label: g.label.to_string(),
                            help: g.help.to_string(),
                            fields: g
                                .fields
                                .iter()
                                .map(|f| {
                                    let save = C::need_of(f.key).allows(caller);
                                    self.field_view(f, who.as_deref(), see, save)
                                })
                                .collect(),
                        })
                        .collect(),
                })
                .collect(),
        }
    }

    /// One field as a caller is shown it: `see` the value of a private field, `save` the
    /// installation's value.
    fn field_view(&self, f: &Field<C>, who: Option<&str>, see: bool, save: bool) -> FieldView {
        let base = self.instance(f);
        let instance_editable = f.saves && !base.fixed && save;
        let (value, source, editable, instance) = if f.user {
            let inst = InstanceValue {
                value: base.value.clone(),
                source: base.source.to_string(),
                editable: instance_editable,
            };
            let mine = f.saves && who.is_some();
            match who.and_then(|p| self.saved_value(&user_scope(p), f.key)) {
                Some(own) => (own, "saved", mine, Some(inst)),
                None => (base.value.clone(), base.source, mine, Some(inst)),
            }
        } else {
            (base.value.clone(), base.source, instance_editable, None)
        };
        let withheld = f.private && !see;
        let (min, max, step, unit) = match f.kind {
            Kind::Number { min, max, unit } => (Some(min), Some(max), Some(1), unit),
            Kind::Duration { min } => (Some(min as i64), None, Some(1), None),
            Kind::Rows { max, .. } => (None, Some(max as i64), None, None),
            _ => (None, None, None, None),
        };
        FieldView {
            key: f.key.to_string(),
            label: f.label.to_string(),
            kind: f.kind.name().to_string(),
            value: (!f.is_secret()).then_some(if withheld { Value::Null } else { value }),
            default: (!f.is_secret()).then(|| self.fallback(f.default)),
            set: base.set,
            source: source.to_string(),
            env: base.env,
            file: base.file,
            editable,
            restart: f.restart,
            scope: if f.user { "user" } else { INSTANCE }.to_string(),
            help: f.help.to_string(),
            withheld,
            options: match f.kind {
                Kind::Select(choices) => Some(
                    choices
                        .iter()
                        .map(|c| OptionView {
                            value: c.value.to_string(),
                            label: c.label.to_string(),
                        })
                        .collect(),
                ),
                _ => None,
            },
            columns: match f.kind {
                Kind::Rows { columns, .. } => Some(
                    columns
                        .iter()
                        .map(|c| ColumnView {
                            key: c.key.to_string(),
                            label: c.label.to_string(),
                            kind: c.cell.name().to_string(),
                        })
                        .collect(),
                ),
                _ => None,
            },
            min,
            max,
            step,
            unit: unit.map(str::to_string),
            instance,
            part: None,
            placeholder: None,
        }
    }

    /// One field as a caller sees it, for a panel that shows it: `field("jobs.titles", &caller)`.
    pub fn field(&self, key: &str, caller: &Caller) -> Option<FieldView> {
        let f = registry::field::<C>(key)?;
        Some(self.field_view(
            f,
            person(caller).as_deref(),
            caller.allows(Need::read(Area::Settings)),
            C::need_of(f.key).allows(caller),
        ))
    }

    /// Why a field cannot be saved by anyone.
    fn not_saved(&self, f: &Field<C>) -> String {
        let r = self.instance(f);
        if r.source == "file"
            && let Some((_, path)) = self.config.pinned(f.key)
        {
            return format!("Set by the file {path}");
        }
        match (r.source, &r.env, &r.file) {
            ("environment", Some(var), _) => format!("Set by {var} in the environment"),
            ("file", _, Some(path)) => format!("Set by the instance file {path}"),
            ("integration", _, _) => "Set by the configured management services".to_string(),
            _ if !f.env.is_empty() => format!("Set with {} in the environment", f.env[0]),
            _ => "Read-only".to_string(),
        }
    }

    /// Validate and save values. All or nothing: one value that is refused stores none. Every
    /// change is a `setting_changed` event in the journal; a value sent as it already is
    /// changes nothing and is listed as unchanged.
    ///
    /// Each value is saved where it belongs: a field each person sets for themselves is the
    /// caller's own when the caller is a person, and the installation's otherwise; every other
    /// field is the installation's. `scope: user` asks for the caller's own values only,
    /// `scope: instance` for the installation's (a person's field then sets the default for
    /// everyone). Each of the installation's values needs what its field needs ([`Described::
    /// need_of`]): Singularr's `settings`, the queue's change for the queue's limits and pauses, a
    /// source's change for its switch, the owner for a field the owner alone sets.
    pub async fn patch(
        &self,
        pool: &PgPool,
        journal: &Journal,
        caller: &Caller,
        patch: &SettingsPatch,
    ) -> Result<SettingsSaved, PatchError> {
        let prepared = self.prepare_patch(caller, patch).await?;
        prepared.commit(journal.begin(pool).await?).await
    }

    /// Prepare before opening the journal transaction so settings writers always take locks
    /// in the same order. Dropping a prepared edit changes neither the database nor the cache.
    pub async fn prepare_patch<'a>(
        &'a self,
        caller: &Caller,
        patch: &SettingsPatch,
    ) -> Result<PreparedPatch<'a, C>, PatchError> {
        let asked = match patch.scope.as_deref().map(str::trim) {
            None | Some("") => None,
            Some(INSTANCE) => Some(false),
            Some("user") => Some(true),
            Some(other) => {
                return Err(PatchError::Refused(BTreeMap::from([(
                    "scope".to_string(),
                    format!("Either instance or user, not `{other}`"),
                )])));
            }
        };
        let who = person(caller);
        if asked == Some(true) && who.is_none() {
            return Err(PatchError::Forbidden(
                "An API key has no personal settings.".to_string(),
            ));
        }
        if patch.values.is_empty() {
            return Err(PatchError::Refused(BTreeMap::from([(
                "values".to_string(),
                "At least one setting required".to_string(),
            )])));
        }
        let mut errors = BTreeMap::new();
        // Each value with whether it is the caller's own.
        let mut planned: Vec<(&'static Field<C>, bool, Option<Value>)> = Vec::new();
        for (key, raw) in &patch.values {
            let Some(f) = registry::field::<C>(key) else {
                errors.insert(key.clone(), "Unknown setting".to_string());
                continue;
            };
            if asked == Some(true) && !f.user {
                errors.insert(key.clone(), "Not a personal setting".to_string());
                continue;
            }
            let own = f.user && who.is_some() && asked != Some(false);
            // Who may change a field comes first: a caller without the need is told so, whether
            // the field is fixed or not.
            if !own && let Err(why) = C::need_of(f.key).check(caller, f.label) {
                return Err(PatchError::Forbidden(why));
            }
            if !f.saves || (!own && self.instance(f).fixed) {
                errors.insert(key.clone(), self.not_saved(f));
                continue;
            }
            let value = if raw.is_null() {
                None
            } else {
                match validate(f, raw) {
                    Ok(v) => Some(v),
                    Err(why) => {
                        errors.insert(key.clone(), why);
                        continue;
                    }
                }
            };
            planned.push((f, own, value));
        }
        if !errors.is_empty() {
            return Err(PatchError::Refused(errors));
        }
        // An installation value the installed services cannot serve, a value taken away by
        // its default. The value in force again is no change.
        let mut refused = BTreeMap::new();
        for (f, _, new) in planned.iter().filter(|(_, own, _)| !own) {
            let value = new.clone().unwrap_or_else(|| self.fallback(f.default));
            if value != self.instance(f).value
                && let Some(why) = self.config.refuse(f.key, &value).await
            {
                refused.insert(f.key.to_string(), why);
            }
        }
        if !refused.is_empty() {
            return Err(PatchError::Refused(refused));
        }

        let own_scope = who.as_deref().map(user_scope);
        let values = planned
            .into_iter()
            .map(|(field, own, new)| PlannedValue {
                field,
                own,
                new,
                scope: if own {
                    own_scope.clone().unwrap_or_else(|| INSTANCE.into())
                } else {
                    INSTANCE.into()
                },
            })
            .collect();
        Ok(PreparedPatch {
            settings: self,
            values,
            actor: caller.actor(),
            _guard: self.save_lock.lock().await,
        })
    }
}

impl<C: Described> PreparedPatch<'_, C> {
    /// Save the planned values and the caller's work as one commit, then update the in-process
    /// values. The caller may have already compared and locked its own row in this transaction.
    pub async fn commit(self, mut tx: JournalTx) -> Result<SettingsSaved, PatchError> {
        let mut saved = Vec::new();
        let mut unchanged = Vec::new();
        let mut restart = false;
        let mut events = Vec::new();
        // Values originate in a BTreeMap. Even on separate servers, overlapping patches lock
        // individual settings in a consistent order, including settings with no saved row yet.
        for c in &self.values {
            let previous = store::locked_value(tx.conn(), &c.scope, c.field.key).await?;
            if previous == c.new {
                unchanged.push(c.field.key.to_string());
                continue;
            }
            let fallback = if c.own {
                self.settings.instance(c.field).value
            } else {
                self.settings.fallback(c.field.default)
            };
            let from = previous.unwrap_or_else(|| fallback.clone());
            let to = c.new.clone().unwrap_or(fallback);
            match &c.new {
                Some(v) => store::put(tx.conn(), &c.scope, c.field.key, v, &self.actor).await?,
                None => store::remove(tx.conn(), &c.scope, c.field.key).await?,
            }
            events.push(event("setting_changed","setting",c.field.key,&self.actor,json!({
                "key":c.field.key,"label":c.field.label,"scope":if c.own {"user"} else {INSTANCE},
                "from":from,"to":to,"reset":c.new.is_none(),"restart":c.field.restart
            })));
            restart |= c.field.restart;
            saved.push(c.field.key.to_string());
        }
        if !events.is_empty() {
            tx.append(events).await?;
        }
        tx.commit().await?;
        {
            let mut cache = self
                .settings
                .saved
                .write()
                .unwrap_or_else(PoisonError::into_inner);
            for c in self.values {
                let key = (c.scope, c.field.key.to_string());
                match c.new {
                    Some(v) => {
                        cache.insert(key, v);
                    }
                    None => {
                        cache.remove(&key);
                    }
                }
            }
        }
        self.settings.apply_locale();
        Ok(SettingsSaved {
            saved,
            unchanged,
            restart,
        })
    }
}

/// Text that is not empty, at most `max` characters and without control characters.
fn plain(text: &str, max: usize) -> Result<(), String> {
    if text.is_empty() {
        return Err("Value required".to_string());
    }
    if text.chars().count() > max {
        return Err(format!("At most {max} characters"));
    }
    if text.chars().any(char::is_control) {
        return Err("No line breaks or control characters".to_string());
    }
    Ok(())
}

/// An absolute `http://` or `https://` address without its trailing `/`, or with `relative` a
/// path on this site (`/oauth2/sign_out`).
fn address(text: &str, relative: bool) -> Result<String, String> {
    plain(text, 500)?;
    if text.chars().any(char::is_whitespace) {
        return Err("No spaces in an address".to_string());
    }
    if relative && text.starts_with('/') && !text.starts_with("//") {
        return Ok(text.to_string());
    }
    let rest = text
        .strip_prefix("https://")
        .or_else(|| text.strip_prefix("http://"));
    match rest {
        Some(r) if !r.is_empty() && !r.starts_with('/') && !r.contains('@') => {
            Ok(text.trim_end_matches('/').to_string())
        }
        _ if relative => {
            Err("Address starting with https:// or http://, or a path starting with /".to_string())
        }
        _ => Err("Address starting with https:// or http://".to_string()),
    }
}

/// A time zone name: `UTC`, or an area and a place such as `Europe/Berlin` or
/// `America/Argentina/Buenos_Aires`.
fn zone_name(text: &str) -> bool {
    if text == "UTC" || text == "GMT" {
        return true;
    }
    let parts: Vec<&str> = text.split('/').collect();
    text.len() <= 64
        && (2..=3).contains(&parts.len())
        && parts[0].starts_with(|c: char| c.is_ascii_uppercase())
        && parts.iter().all(|p| {
            !p.is_empty()
                && p.chars()
                    .all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '+' | '-'))
        })
}

/// A language tag as the metadata providers take it: `en`, `en-US`, `pt-BR`, `es-419`.
fn language(text: &str) -> Result<String, String> {
    let bad = || "Language tag such as en-US, de-DE or pt-BR".to_string();
    let (lang, area) = match text.split_once('-') {
        Some((l, a)) => (l, Some(a)),
        None => (text, None),
    };
    if !(2..=3).contains(&lang.len()) || !lang.chars().all(|c| c.is_ascii_alphabetic()) {
        return Err(bad());
    }
    let lang = lang.to_ascii_lowercase();
    match area {
        None => Ok(lang),
        Some(a) if a.len() == 2 && a.chars().all(|c| c.is_ascii_alphabetic()) => {
            Ok(format!("{lang}-{}", a.to_ascii_uppercase()))
        }
        Some(a) if a.len() == 3 && a.chars().all(|c| c.is_ascii_digit()) => {
            Ok(format!("{lang}-{a}"))
        }
        Some(_) => Err(bad()),
    }
}

/// An absolute path as a cell of a `rows` field holds it: on one line, starting with `/`, with
/// no empty, `.` or `..` part, and without its trailing `/`.
fn absolute(text: &str) -> Result<String, String> {
    plain(text, 500)?;
    if !text.starts_with('/') {
        return Err("Absolute path starting with /".to_string());
    }
    let trimmed = text.trim_end_matches('/');
    if trimmed.is_empty() {
        return Err("A folder below /".to_string());
    }
    if trimmed
        .split('/')
        .skip(1)
        .any(|part| part.is_empty() || part == "." || part == "..")
    {
        return Err("No empty, . or .. part in a path".to_string());
    }
    Ok(trimmed.to_string())
}

/// The rows of a `rows` field: a list of objects, each with exactly the columns' keys and a
/// text value for each, checked by its column's cell. Why not names the row, from 1, and the
/// column.
fn rows(
    raw: &Value,
    columns: &[registry::Column],
    max: usize,
) -> Result<Vec<serde_json::Map<String, Value>>, String> {
    let Some(items) = raw.as_array() else {
        return Err("List of rows expected".to_string());
    };
    if items.len() > max {
        return Err(format!("At most {max} rows"));
    }
    let keys = columns.iter().map(|c| c.key).collect::<Vec<_>>().join(", ");
    let mut out = Vec::with_capacity(items.len());
    for (i, item) in items.iter().enumerate() {
        let n = i + 1;
        let Some(cells) = item.as_object() else {
            return Err(format!("Row {n}: {keys} expected"));
        };
        if cells.len() != columns.len()
            || !cells
                .keys()
                .all(|k| columns.iter().any(|c| c.key == k.as_str()))
        {
            return Err(format!("Row {n}: {keys} expected"));
        }
        let mut row = serde_json::Map::new();
        for c in columns {
            let at = |why: String| format!("Row {n}, {}: {why}", c.label);
            let text = cells
                .get(c.key)
                .and_then(Value::as_str)
                .map(str::trim)
                .ok_or_else(|| at("Text expected".to_string()))?;
            let value = match c.cell {
                Cell::Text => plain(text, 120).map(|()| text.to_string()),
                Cell::Path => absolute(text),
            }
            .map_err(at)?;
            row.insert(c.key.to_string(), json!(value));
        }
        out.push(row);
    }
    Ok(out)
}

/// A value checked against its field's type, as it is stored.
pub fn validate<C>(f: &Field<C>, raw: &Value) -> Result<Value, String> {
    let text = || {
        raw.as_str()
            .map(str::trim)
            .ok_or_else(|| "Text expected".to_string())
    };
    let value = match f.kind {
        Kind::Text => {
            let t = text()?;
            plain(t, 120)?;
            json!(t)
        }
        Kind::Url { relative } => json!(address(text()?, relative)?),
        Kind::Path => {
            let t = text()?;
            plain(t, 500)?;
            if !t.starts_with('/') {
                return Err("Absolute path starting with /".to_string());
            }
            json!(t)
        }
        Kind::Select(choices) => {
            let t = text()?;
            match choices.iter().find(|c| c.value == t) {
                Some(c) => json!(c.value),
                None => {
                    return Err(format!(
                        "One of: {}",
                        choices
                            .iter()
                            .map(|c| c.value)
                            .collect::<Vec<_>>()
                            .join(", ")
                    ));
                }
            }
        }
        Kind::Bool => match raw.as_bool() {
            Some(b) => json!(b),
            None => return Err("true or false expected".to_string()),
        },
        Kind::Number { min, max, .. } => match raw.as_i64() {
            Some(n) if (min..=max).contains(&n) => json!(n),
            _ => return Err(format!("Whole number from {min} to {max}")),
        },
        Kind::Duration { min } => match raw.as_u64() {
            Some(n) if n >= min => json!(n),
            _ => return Err(format!("Whole seconds, at least {min}")),
        },
        Kind::List => {
            let Some(items) = raw.as_array() else {
                return Err("List of text expected".to_string());
            };
            let mut out = Vec::new();
            for item in items {
                let Some(t) = item.as_str().map(str::trim) else {
                    return Err("List of text expected".to_string());
                };
                plain(t, 500)?;
                let checked = match f.check {
                    Some(check) => check(t)?,
                    None => t.to_string(),
                };
                if let Some(max) = f.distinct_max {
                    if out.contains(&checked) {
                        continue;
                    }
                    if out.len() >= max {
                        return Err(format!("Choose at most {max} different entries."));
                    }
                }
                out.push(checked);
            }
            return Ok(json!(out));
        }
        Kind::Rows { columns, max } => json!(rows(raw, columns, max)?),
        Kind::Timezone => {
            let t = text()?;
            if !zone_name(t) {
                return Err("Time zone name such as Europe/Berlin or UTC".to_string());
            }
            json!(t)
        }
        Kind::Language => json!(language(text()?)?),
        Kind::Secret => {
            return Err("Set in the environment".to_string());
        }
    };
    match (f.check, value.as_str()) {
        (Some(check), Some(s)) => check(s).map(Value::String),
        _ => Ok(value),
    }
}
