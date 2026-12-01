use super::{LibrarySummary, MovieBrowse};
use chrono::{DateTime, Utc};
use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};

struct Current<T> {
    measured: DateTime<Utc>,
    expires: DateTime<Utc>,
    value: Arc<T>,
}

type Values<K, T> = BTreeMap<(i64, K), Current<T>>;
type Scope = (Option<String>, Option<String>);

/// Entries are immutable within a committed generation and time window. Locks protect
/// the map only. Competing cold reads can both finish using their own database snapshots.
pub(super) struct Entries<K, T, const LIMIT: usize>(Mutex<Values<K, T>>);

impl<K, T, const LIMIT: usize> Default for Entries<K, T, LIMIT> {
    fn default() -> Self {
        Self(Mutex::default())
    }
}

impl<K: Ord + Clone, T, const LIMIT: usize> Entries<K, T, LIMIT> {
    pub(super) fn get(&self, generation: i64, key: K, at: DateTime<Utc>) -> Option<Arc<T>> {
        let values = self.0.lock().unwrap_or_else(|e| e.into_inner());
        let entry = values.get(&(generation, key))?;
        (entry.measured <= at && at < entry.expires).then(|| entry.value.clone())
    }

    pub(super) fn put(
        &self,
        generation: i64,
        key: K,
        measured: DateTime<Utc>,
        expires: DateTime<Utc>,
        value: T,
    ) -> Arc<T> {
        let value = Arc::new(value);
        let now = Utc::now();
        let mut values = self.0.lock().unwrap_or_else(|e| e.into_inner());
        if expires <= now
            || values
                .last_key_value()
                .is_some_and(|((g, _), _)| *g > generation)
        {
            return value;
        }
        values.retain(|(g, _), entry| *g == generation && entry.expires > now);
        let key = (generation, key);
        if values.len() >= LIMIT
            && !values.contains_key(&key)
            && let Some((oldest, _)) = values.iter().min_by_key(|(_, entry)| entry.measured)
        {
            let oldest = oldest.clone();
            values.remove(&oldest);
        }
        values.insert(
            key,
            Current {
                measured,
                expires,
                value: value.clone(),
            },
        );
        value
    }
}

/// Three unfiltered saved views at five common page sizes. The library cache also holds
/// section-specific counts, bytes and rating publishers for arbitrary searches and pages.
#[derive(Default)]
pub(in crate::api::pages) struct BrowseCache {
    pub(super) pages: Entries<(String, i64), MovieBrowse, 15>,
    pub(super) libraries: Entries<Scope, LibrarySummary, 32>,
}
