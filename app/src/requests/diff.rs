//! Compare what a Seerr site lists now with what is stored for it, and decide what happens to
//! the stored rows a listing lacks. Pure, so the sync's decisions are tested without a database.

use chrono::{DateTime, Utc};

/// One request as a row holds it: everything a pass writes.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "ssr", derive(sqlx::FromRow))]
pub struct RequestFacts {
    pub site: String,
    pub seerr_id: i64,
    /// `movie` or `show`.
    pub kind: String,
    pub tmdb_id: Option<i64>,
    pub tvdb_id: Option<i64>,
    pub is_4k: bool,
    pub request_status: String,
    pub media_status: String,
    /// The one-word status.
    pub status: String,
    pub requested_by: String,
    pub requested_by_id: Option<i64>,
    pub requested_at: DateTime<Utc>,
    pub seerr_updated_at: Option<DateTime<Utc>>,
    pub seasons: Vec<i32>,
    pub title_id: Option<i64>,
}

/// A stored request: its row id and its facts.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "ssr", derive(sqlx::FromRow))]
pub struct StoredRequest {
    pub id: i64,
    #[cfg_attr(feature = "ssr", sqlx(flatten))]
    pub facts: RequestFacts,
}

/// What to do with one request.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Change {
    /// A request the site lists and Singularr does not hold. The index is into the incoming
    /// requests.
    Add(usize),
    /// The one-word status moved; `from` is the stored one.
    Status { id: i64, new: usize, from: String },
    /// Something else changed (seasons, the catalog link, Seerr's own update time).
    Update { id: i64, new: usize },
    /// A stored request the site no longer lists.
    Remove(i64),
}

/// The changes that turn `stored` into `incoming`, by Seerr id. Removals are left out when
/// `removals` is false (a pass that may have missed a request must not remove it).
pub fn diff(stored: &[StoredRequest], incoming: &[RequestFacts], removals: bool) -> Vec<Change> {
    use std::collections::{HashMap, HashSet};
    let by_id: HashMap<i64, &StoredRequest> =
        stored.iter().map(|s| (s.facts.seerr_id, s)).collect();
    let listed: HashSet<i64> = incoming.iter().map(|r| r.seerr_id).collect();
    let mut changes = Vec::new();
    for (index, new) in incoming.iter().enumerate() {
        match by_id.get(&new.seerr_id) {
            None => changes.push(Change::Add(index)),
            Some(old) if old.facts.status != new.status => changes.push(Change::Status {
                id: old.id,
                new: index,
                from: old.facts.status.clone(),
            }),
            Some(old) if old.facts != *new => changes.push(Change::Update {
                id: old.id,
                new: index,
            }),
            Some(_) => {}
        }
    }
    if removals {
        changes.extend(
            stored
                .iter()
                .filter(|s| !listed.contains(&s.facts.seerr_id))
                .map(|s| Change::Remove(s.id)),
        );
    }
    changes
}

/// A listing this much shorter than what is stored is short: a site that answers with a
/// fraction of its requests or accounts must not read as a mass removal at once.
pub fn short(known: usize, listed: usize) -> bool {
    known >= 20 && listed * 2 < known
}

/// How many complete reads in a row must list the same short or doubtful listing before the
/// rows it lacks are removed: the read that first shows it and two that confirm it, ten minutes
/// apart at the default interval of five, and [`HOLD_MINUTES`] since those rows were first lacked
/// together. A site that answers with a fraction of its rows while it starts or restores rarely
/// gives the same fraction three times in a row, and a real removal (accounts deleted at the
/// site, which keep their portal access until then) is applied within about fifteen minutes.
pub const REPEATS: i32 = 3;

/// How long the same rows are held at least, however quick the reads: a job run by hand three
/// times in a row, or an interval of a minute, does not apply a short listing at once, nor the
/// rows a hold that keeps changing lacks now.
pub const HOLD_MINUTES: i64 = 10;

/// The removals a pass holds back after a complete read.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Held {
    /// The site's ids of the stored rows the read did not list, sorted.
    pub ids: Vec<i64>,
    /// Complete reads in a row that listed the same.
    pub reads: i32,
    /// When holding began: it stays when the rows held change. `None` while nothing is held.
    pub since: Option<DateTime<Utc>>,
    /// When the rows held now were first lacked together: a read that lacks other rows sets it.
    /// `None` while nothing is held.
    pub set_since: Option<DateTime<Utc>>,
}

/// What one complete read does with the stored rows it lacks (`missing`): the ids to remove now,
/// and what is held after it. A listing that is neither short nor doubtful (an entry without an
/// id may be one of the missing rows) removes them at once. Otherwise they are held, and removed
/// when [`REPEATS`] complete reads in a row lacked the same rows and they were first lacked
/// [`HOLD_MINUTES`] ago or more. A read that lacks other rows starts the count and the minutes
/// again; holding goes on from when it began.
pub fn hold(
    held: &Held,
    mut missing: Vec<i64>,
    doubtful: bool,
    now: DateTime<Utc>,
) -> (Vec<i64>, Held) {
    missing.sort_unstable();
    missing.dedup();
    if missing.is_empty() || !doubtful {
        return (missing, Held::default());
    }
    let same = held.ids == missing;
    let reads = if same {
        (held.reads + 1).min(REPEATS)
    } else {
        1
    };
    let set_since = held.set_since.filter(|_| same).unwrap_or(now);
    if reads >= REPEATS && now - set_since >= chrono::Duration::minutes(HOLD_MINUTES) {
        return (missing, Held::default());
    }
    (
        Vec::new(),
        Held {
            ids: missing,
            reads,
            since: Some(held.since.unwrap_or(now)),
            set_since: Some(set_since),
        },
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::TimeZone;

    fn facts(id: i64, status: &str) -> RequestFacts {
        RequestFacts {
            site: "plex".into(),
            seerr_id: id,
            kind: "movie".into(),
            tmdb_id: Some(id * 10),
            tvdb_id: None,
            is_4k: false,
            request_status: "approved".into(),
            media_status: "processing".into(),
            status: status.into(),
            requested_by: "maple.reed".into(),
            requested_by_id: Some(4),
            requested_at: Utc.with_ymd_and_hms(2026, 11, 1, 10, 0, 0).unwrap(),
            seerr_updated_at: None,
            seasons: vec![],
            title_id: None,
        }
    }

    #[test]
    fn new_moved_changed_and_gone_requests_are_told_apart() {
        let stored = vec![
            StoredRequest {
                id: 1,
                facts: facts(10, "processing"),
            },
            StoredRequest {
                id: 2,
                facts: facts(11, "processing"),
            },
            StoredRequest {
                id: 3,
                facts: facts(12, "processing"),
            },
            StoredRequest {
                id: 4,
                facts: facts(13, "processing"),
            },
        ];
        let mut linked = facts(11, "processing");
        linked.title_id = Some(77);
        let incoming = vec![
            facts(10, "available"),
            linked,
            facts(12, "processing"),
            facts(14, "pending"),
        ];
        let changes = diff(&stored, &incoming, true);
        assert_eq!(
            changes,
            vec![
                Change::Status {
                    id: 1,
                    new: 0,
                    from: "processing".into()
                },
                Change::Update { id: 2, new: 1 },
                Change::Add(3),
                Change::Remove(4),
            ]
        );
        assert!(!diff(&stored, &incoming, false).contains(&Change::Remove(4)));
    }

    #[test]
    fn a_short_listing_is_told_apart() {
        assert!(!short(10, 0), "a small site may empty");
        assert!(short(1500, 700));
        assert!(!short(1500, 800));
    }

    /// The rule of F1 and F2: a short or doubtful listing holds its removals until the same
    /// listing repeats; a full one removes at once; another listing starts the count again.
    #[test]
    fn a_held_removal_goes_once_the_same_listing_repeats() {
        let at = |minute: u32| Utc.with_ymd_and_hms(2026, 12, 7, 10, minute, 0).unwrap();
        let none = Held::default();
        assert_eq!(
            hold(&none, vec![3, 1], false, at(0)),
            (vec![1, 3], none.clone())
        );
        assert_eq!(hold(&none, vec![], true, at(0)), (vec![], none.clone()));
        let (now, first) = hold(&none, vec![3, 1, 3], true, at(0));
        assert!(now.is_empty());
        assert_eq!(
            (first.ids.clone(), first.reads, first.since),
            (vec![1, 3], 1, Some(at(0)))
        );
        let (now, second) = hold(&first, vec![1, 3], true, at(5));
        assert!(now.is_empty());
        assert_eq!((second.reads, second.since), (2, Some(at(0))));
        // A read that lacks more rows starts the count and the minutes again; holding goes on
        // from when it began.
        let (now, other) = hold(&second, vec![1, 3, 4], true, at(10));
        assert!(now.is_empty());
        assert_eq!(
            (other.reads, other.since, other.set_since),
            (1, Some(at(0)), Some(at(10)))
        );
        let (_, again) = hold(&other, vec![1, 3, 4], true, at(15));
        assert_eq!(
            hold(&again, vec![4, 3, 1], true, at(20)),
            (vec![1, 3, 4], none)
        );
        // The same is the same rows, not as many: other rows of the same number start again.
        let (_, two) = hold(&first, vec![1, 3], true, at(5));
        let (now, swapped) = hold(&two, vec![2, 4], true, at(30));
        assert!(now.is_empty(), "other rows of the same number");
        assert_eq!(
            (swapped.ids, swapped.reads, swapped.since),
            (vec![2, 4], 1, Some(at(0)))
        );
    }

    /// S4 of the review of #178: three reads in seconds (a job run by hand, an interval of a
    /// minute) do not apply a hold; it lasts ten minutes as well. N2 of its re-review: the ten
    /// minutes count from when the rows held now were first lacked, so a hold past ten minutes
    /// whose rows change keeps the new rows through three quick reads.
    #[test]
    fn a_hold_lasts_ten_minutes_however_quick_the_reads() {
        let at = |minute: u32, second: u32| {
            Utc.with_ymd_and_hms(2026, 12, 7, 10, minute, second)
                .unwrap()
        };
        let mut held = Held::default();
        for second in 0..3 {
            let (now, next) = hold(&held, vec![1, 2], true, at(0, second));
            assert!(now.is_empty(), "read {} at second {second}", second + 1);
            held = next;
        }
        assert_eq!((held.reads, held.since), (3, Some(at(0, 0))));
        let (now, held) = hold(&held, vec![1, 2], true, at(9, 59));
        assert!(now.is_empty(), "nine minutes and 59 seconds");
        assert_eq!(
            hold(&held, vec![1, 2], true, at(10, 0)),
            (vec![1, 2], Held::default())
        );

        let (_, mut held) = hold(&Held::default(), vec![1, 2], true, at(0, 0));
        for second in 0..3 {
            let (now, next) = hold(&held, vec![3, 4], true, at(30, second));
            assert!(
                now.is_empty(),
                "read {} of other rows, 30 minutes on",
                second + 1
            );
            held = next;
        }
        assert_eq!(
            (held.reads, held.since),
            (3, Some(at(0, 0))),
            "holding began at 10:00"
        );
        let (now, held) = hold(&held, vec![3, 4], true, at(39, 59));
        assert!(
            now.is_empty(),
            "nine minutes and 59 seconds of the other rows"
        );
        assert_eq!(
            hold(&held, vec![3, 4], true, at(40, 0)),
            (vec![3, 4], Held::default())
        );
    }
}
