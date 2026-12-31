//! Names of the metrics Singularr publishes at /metrics, and the helpers that set them.
//! HTTP request counts and durations by route and status come from the axum-prometheus layer.

use std::time::Duration;

pub const SYNC_DURATION: &str = "singularr_sync_duration_seconds";
pub const SYNC_RUNS: &str = "singularr_sync_runs_total";
pub const ENGINE_UP: &str = "singularr_engine_up";
pub const TITLES: &str = "singularr_titles";
pub const COPIES: &str = "singularr_copies";
pub const DOWNLOADS: &str = "singularr_downloads";
pub const DOWNLOAD_ORPHANS: &str = "singularr_download_orphans";
pub const DOWNLOADS_STUCK: &str = "singularr_downloads_stuck";
pub const SHADOW_DISAGREEMENTS: &str = "singularr_shadow_disagreements";
/// The most connections each database pool of the process opens, by `pool`.
pub const DB_POOL_MAX: &str = "singularr_db_pool_max_connections";

/// One pass of one engine: how long it took and how it ended.
pub fn sync_pass(engine: &str, pass: &'static str, took: Duration, ok: bool) {
    metrics::histogram!(SYNC_DURATION, "engine" => engine.to_string(), "pass" => pass)
        .record(took.as_secs_f64());
    metrics::counter!(
        SYNC_RUNS,
        "engine" => engine.to_string(),
        "pass" => pass,
        "result" => if ok { "ok" } else { "error" }
    )
    .increment(1);
}

pub fn engine_up(engine: &str, up: bool) {
    metrics::gauge!(ENGINE_UP, "engine" => engine.to_string()).set(if up { 1.0 } else { 0.0 });
}

pub fn gauge(name: &'static str, value: i64) {
    metrics::gauge!(name).set(value as f64);
}

pub fn gauge_labeled(name: &'static str, label: &'static str, value_of: &str, value: i64) {
    metrics::gauge!(name, label => value_of.to_string()).set(value as f64);
}

/// One gauge under several labels.
pub fn set(name: &'static str, labels: &[(&'static str, &str)], value: f64) {
    metrics::gauge!(name, owned(labels)).set(value);
}

/// A total read from the records: it never goes back, also over a restart.
pub fn total(name: &'static str, labels: &[(&'static str, &str)], value: i64) {
    metrics::counter!(name, owned(labels)).absolute(u64::try_from(value).unwrap_or_default());
}

fn owned(labels: &[(&'static str, &str)]) -> Vec<metrics::Label> {
    labels
        .iter()
        .map(|(key, value)| metrics::Label::new(*key, value.to_string()))
        .collect()
}

/// The process's resident memory, in bytes: `VmRSS` of `/proc/self/status`.
pub const MEMORY_RESIDENT: &str = "process_resident_memory_bytes";
/// The anonymous part of it (the heap and the threads' stacks, no file): `Anonymous` of
/// `/proc/self/smaps_rollup`, else `RssAnon` of `/proc/self/status`.
pub const MEMORY_ANONYMOUS: &str = "process_resident_memory_anonymous_bytes";
/// The most it has been since the start: `VmHWM` of `/proc/self/status`.
pub const MEMORY_PEAK: &str = "process_resident_memory_peak_bytes";

/// The process's memory as Linux counts it, in bytes.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Memory {
    pub resident: Option<u64>,
    pub anonymous: Option<u64>,
    pub peak: Option<u64>,
}

/// A size in kibibytes as `/proc` writes it (`VmRSS:    123456 kB`), in bytes, by its field.
fn kib_field(text: &str, field: &str) -> Option<u64> {
    text.lines().find_map(|line| {
        let rest = line.strip_prefix(field)?.strip_prefix(':')?;
        let number = rest.split_whitespace().next()?;
        number.parse::<u64>().ok().map(|kib| kib * 1024)
    })
}

impl Memory {
    /// The numbers from the text of `/proc/self/status` and of `/proc/self/smaps_rollup`, when
    /// it could be read.
    pub fn parse(status: &str, rollup: Option<&str>) -> Memory {
        Memory {
            resident: kib_field(status, "VmRSS"),
            anonymous: rollup
                .and_then(|r| kib_field(r, "Anonymous"))
                .or_else(|| kib_field(status, "RssAnon")),
            peak: kib_field(status, "VmHWM"),
        }
    }

    /// This process's memory now. Nothing where `/proc` is not there.
    pub fn now() -> Memory {
        let Ok(status) = std::fs::read_to_string("/proc/self/status") else {
            return Memory::default();
        };
        let rollup = std::fs::read_to_string("/proc/self/smaps_rollup").ok();
        Memory::parse(&status, rollup.as_deref())
    }
}

/// Set the memory gauges from this process's numbers now. A scrape calls it before it renders,
/// so each scrape reads them fresh.
pub fn process_memory() {
    let memory = Memory::now();
    for (name, value) in [
        (MEMORY_RESIDENT, memory.resident),
        (MEMORY_ANONYMOUS, memory.anonymous),
        (MEMORY_PEAK, memory.peak),
    ] {
        if let Some(bytes) = value {
            metrics::gauge!(name).set(bytes as f64);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn memory_is_read_from_the_status_and_the_rollup() {
        let status = "Name:\tsingularrd\nVmPeak:\t 2300000 kB\nVmHWM:\t  840000 kB\nVmRSS:\t  250000 kB\nRssAnon:\t  200000 kB\nRssFile:\t   50000 kB\n";
        let rollup = "55d0c0a00000-7ffd5b3fe000 ---p 00000000 00:00 0                      [rollup]\nRss:              250100 kB\nAnonymous:        199000 kB\n";
        assert_eq!(
            Memory::parse(status, Some(rollup)),
            Memory {
                resident: Some(250_000 * 1024),
                anonymous: Some(199_000 * 1024),
                peak: Some(840_000 * 1024),
            }
        );
        // Without the rollup the status's own count of the anonymous part serves.
        assert_eq!(Memory::parse(status, None).anonymous, Some(200_000 * 1024));
        // A field must match whole: `VmRSS` is not `VmRSSx`, and nothing is read from nothing.
        assert_eq!(Memory::parse("VmRSSx: 5 kB\n", None), Memory::default());
        #[cfg(target_os = "linux")]
        {
            let now = Memory::now();
            assert!(now.resident.is_some_and(|b| b > 0));
            assert!(now.peak >= now.resident);
        }
    }
}
