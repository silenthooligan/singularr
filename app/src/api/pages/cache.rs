//! Answers kept a short time in memory, so a page load does not ask a manager each time.
//!
//! What the managers alone know (their calendar, history and wanted lists) is asked on demand
//! with GET and kept for minutes; what the media server plays and what the processing services
//! work on are kept for seconds; the library tables, built from the database, are kept for half
//! a minute. A caller that asks while an answer is being made waits for it, so one page load
//! asks a manager once.

use crate::catalog::model::TitleKind;
use crate::engines::{CalendarEntry, HistoryEntry, ServerSession, WantedPage};
use chrono::NaiveDate;
use std::collections::HashMap;
use std::future::Future;
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio::sync::Mutex;

/// How long each answer is kept.
pub const LIBRARY_KEEP: Duration = Duration::from_secs(30);
pub const HISTORY_KEEP: Duration = Duration::from_secs(120);
pub const WANTED_KEEP: Duration = Duration::from_secs(300);
pub const CALENDAR_KEEP: Duration = Duration::from_secs(300);
pub const SESSIONS_KEEP: Duration = Duration::from_secs(10);
/// An answer that misses a manager that did not answer is kept a short time only.
pub const PARTIAL_KEEP: Duration = Duration::from_secs(20);

/// What a slot holds: when the answer was made, how long it is kept, and the answer.
type Held<T> = Option<(Instant, Duration, Arc<T>)>;

/// One remembered answer. It is let go when its keep time passes, not only replaced by the next
/// one, so a large answer (a whole library's table) is not resident while nobody asks (#228).
pub struct Slot<T> {
    cell: Arc<Mutex<Held<T>>>,
}

impl<T> Default for Slot<T> {
    fn default() -> Self {
        Slot {
            cell: Arc::new(Mutex::new(None)),
        }
    }
}

impl<T: Send + Sync + 'static> Slot<T> {
    /// The answer while it is fresh, else a new one from `fill`, which also says how long to
    /// keep it.
    pub async fn get<F, Fut, E>(&self, fill: F) -> Result<Arc<T>, E>
    where
        F: FnOnce() -> Fut,
        Fut: Future<Output = Result<(T, Duration), E>>,
    {
        self.get_if(|_| true, fill).await
    }

    /// A fresh index is usable only while its source revisions still agree.
    pub(super) async fn get_if<F, Fut, E>(
        &self,
        matches: impl FnOnce(&T) -> bool,
        fill: F,
    ) -> Result<Arc<T>, E>
    where
        F: FnOnce() -> Fut,
        Fut: Future<Output = Result<(T, Duration), E>>,
    {
        let mut cell = self.cell.lock().await;
        if let Some((at, keep, value)) = cell.as_ref()
            && at.elapsed() < *keep
            && matches(value)
        {
            return Ok(value.clone());
        }
        // A stale answer goes before the new one is made: the two are not held together.
        *cell = None;
        let (value, keep) = fill().await?;
        Ok(self.keep(&mut cell, value, keep))
    }

    /// The same for an answer that is always made.
    pub async fn make<F, Fut>(&self, fill: F) -> Arc<T>
    where
        F: FnOnce() -> Fut,
        Fut: Future<Output = (T, Duration)>,
    {
        let mut cell = self.cell.lock().await;
        if let Some((at, keep, value)) = cell.as_ref()
            && at.elapsed() < *keep
        {
            return value.clone();
        }
        *cell = None;
        let (value, keep) = fill().await;
        self.keep(&mut cell, value, keep)
    }

    /// Hold a new answer, and let it go when its keep time passes unless a newer one replaced
    /// it by then. Callers that hold it keep their own copy as long as they need it.
    fn keep(&self, cell: &mut Held<T>, value: T, keep: Duration) -> Arc<T> {
        let value = Arc::new(value);
        *cell = Some((Instant::now(), keep, value.clone()));
        let (slot, made) = (Arc::downgrade(&self.cell), Arc::downgrade(&value));
        tokio::spawn(async move {
            tokio::time::sleep(keep).await;
            let Some(slot) = slot.upgrade() else {
                return;
            };
            let mut cell = slot.lock().await;
            // The same answer, not a newer one: the weak reference keeps its place in memory,
            // so no newer answer can have its address.
            if cell
                .as_ref()
                .is_some_and(|(_, _, held)| std::ptr::eq(Arc::as_ptr(held), made.as_ptr()))
            {
                *cell = None;
            }
        });
        value
    }

    /// Whether the slot holds an answer now, fresh or not yet let go.
    #[cfg(test)]
    async fn holds(&self) -> bool {
        self.cell.lock().await.is_some()
    }
}

/// A body built once, with the tag that names it.
pub struct Built {
    pub body: Vec<u8>,
    pub etag: String,
}

/// One manager's list.
#[derive(Debug, Clone)]
pub struct ManagerList<T> {
    /// The integration id.
    pub engine: String,
    pub kind: TitleKind,
    pub entries: Vec<T>,
}

/// One manager's two wanted lists.
#[derive(Debug, Clone)]
pub struct ManagerWanted {
    pub engine: String,
    pub kind: TitleKind,
    pub missing: WantedPage,
    pub cutoff: WantedPage,
}

pub type Calendars = Vec<ManagerList<CalendarEntry>>;

/// The calendars kept, by their first and last day.
type CalendarSlots = HashMap<(NaiveDate, NaiveDate), Arc<Slot<Calendars>>>;

/// Everything the page routes keep.
#[derive(Default)]
pub struct PageCache {
    pub(super) movie_browse: super::browse::BrowseCache,
    pub movies: Slot<Built>,
    pub movie_posters: Slot<Built>,
    pub movie_poster_window: Slot<Built>,
    pub shows: Slot<Built>,
    pub(super) show_index: Slot<super::browse::shows::Index>,
    pub history: Slot<Vec<ManagerList<HistoryEntry>>>,
    pub wanted: Slot<Vec<ManagerWanted>>,
    calendars: std::sync::Mutex<CalendarSlots>,
    /// `None`: no media server is configured.
    pub sessions: Slot<Option<Vec<ServerSession>>>,
    /// How each processing service answers now, and what their workers are on: filled and
    /// kept by `api::processing`.
    pub processing: Slot<crate::processing::service::Live>,
    /// What each manager said of how it names files and of the custom formats it writes into
    /// names, and the naming previews running: kept by `api::naming`.
    pub(crate) naming: crate::api::naming::NamingBook,
}

impl PageCache {
    /// The slot of one span of days. A handful of spans are kept; more start over.
    pub fn calendar(&self, from: NaiveDate, to: NaiveDate) -> Arc<Slot<Calendars>> {
        let mut map = self
            .calendars
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if map.len() >= 16 && !map.contains_key(&(from, to)) {
            map.clear();
        }
        map.entry((from, to)).or_default().clone()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};

    #[tokio::test]
    async fn an_answer_is_made_once_while_it_is_fresh() {
        let slot: Slot<usize> = Slot::default();
        let made = AtomicUsize::new(0);
        for _ in 0..3 {
            let v = slot
                .get(|| async {
                    Ok::<_, ()>((made.fetch_add(1, Ordering::SeqCst), Duration::from_secs(60)))
                })
                .await
                .unwrap();
            assert_eq!(*v, 0);
        }
        assert_eq!(made.load(Ordering::SeqCst), 1);
        // An answer kept for no time is made again; a failure keeps nothing.
        let short: Slot<usize> = Slot::default();
        short
            .get(|| async { Ok::<_, ()>((1, Duration::ZERO)) })
            .await
            .unwrap();
        assert!(
            short
                .get(|| async { Err::<(usize, Duration), _>(()) })
                .await
                .is_err()
        );
        let again = short
            .get(|| async { Ok::<_, ()>((2, Duration::from_secs(60))) })
            .await
            .unwrap();
        assert_eq!(*again, 2);
        let cache = PageCache::default();
        let d = NaiveDate::from_ymd_opt(2026, 11, 16).unwrap();
        assert!(Arc::ptr_eq(&cache.calendar(d, d), &cache.calendar(d, d)));
    }

    /// An answer is let go when its keep time passes, though nobody asks again; one replaced
    /// before then is let go on its own time.
    #[tokio::test]
    async fn an_answer_is_let_go_when_its_keep_time_passes() {
        let slot: Slot<Vec<u8>> = Slot::default();
        let held = slot
            .make(|| async { (vec![7; 1024], Duration::from_millis(40)) })
            .await;
        assert!(slot.holds().await);
        tokio::time::sleep(Duration::from_millis(200)).await;
        assert!(!slot.holds().await, "the answer stayed past its keep time");
        // A caller that still holds the answer keeps its own copy.
        assert_eq!(held.len(), 1024);
        // The first answer's time passes after a second one replaced it: the second stays.
        let short: Slot<usize> = Slot::default();
        short.make(|| async { (1, Duration::ZERO) }).await;
        let second = short.make(|| async { (2, Duration::from_secs(60)) }).await;
        assert_eq!(*second, 2);
        tokio::time::sleep(Duration::from_millis(100)).await;
        assert!(short.holds().await);
        // A failed fill holds nothing.
        let failed: Slot<usize> = Slot::default();
        assert!(
            failed
                .get(|| async { Err::<(usize, Duration), _>(()) })
                .await
                .is_err()
        );
        assert!(!failed.holds().await);
    }
}
