//! The wanted state of a title in a Native library (GitHub #20): what each monitoring choice
//! covers, and the one state each scope reads, in the words the product uses: Unmonitored; Not
//! released (a movie) or Not aired (an episode); Missing; In Plex (a movie) or Unverified (an
//! episode), its current file unknown; Can be upgraded; Available.
//!
//! What a Native library holds ([`holding`]) is read here, for native search and automatic search
//! as for the wanted state. Whether an episode has aired ([`aired`]) is the core's one rule
//! (`singularr_core::airing`, GitHub #12): the episode state a season's record gives the title
//! page goes by it too.

use crate::catalog::cuts::Cut;
use crate::catalog::{defined::DefinedLibrary, model::CopyQuery, store};
use crate::core::error::AppResult;
use crate::core::model::Paging;
use crate::metadata::record::Dates;
use crate::policy::held_context;
use chrono::{DateTime, NaiveDate, TimeDelta, Utc};
use serde::Serialize;
use singularr_core::airing::{day, ended};
use singularr_core::decision::{HeldFile, Holding};
use singularr_core::edition::EditionList;
use singularr_core::policy::{Lane, Policy, evaluate};
use sqlx::PgPool;
use std::collections::BTreeMap;
use utoipa::ToSchema;

/// Why a title the media server holds reads In Plex or Unverified: no file of it was read.
pub const UNKNOWN: &str = "Current file unknown";
/// Why a held file reads Available whatever its score: the library's quality profile is not in
/// the policy in force.
pub const NO_PROFILE: &str = "Quality profile unavailable";
/// Why a library holds nothing and takes no change.
pub const ARCHIVED: &str = "Library archived";

/// The state of a movie, a show, a season or an episode in a library.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub enum Wanted {
    /// No choice covers it.
    Unmonitored,
    /// A movie that is not out yet ([`released`]).
    Unreleased,
    /// An episode that has not aired ([`aired`]).
    Unaired,
    /// Nothing of it is held.
    Missing,
    /// A movie the media server holds whose file was not read.
    InPlex,
    /// An episode of a show the media server holds, its file not read.
    Unverified,
    /// A held file scores below the cutoff of the library's quality profile.
    Upgrade,
    /// A held file meets the cutoff.
    Available,
}

/// A scope's state and the reason beside it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Reading {
    pub state: Wanted,
    pub reason: Option<&'static str>,
}

impl Reading {
    pub fn of(state: Wanted) -> Self {
        Reading {
            state,
            reason: None,
        }
    }
}

/// Whether an episode has aired by `now`: the core's one rule ([`singularr_core::airing::aired`]).
/// Its date counts as passed once it has ended everywhere, at 12:00 UTC the day after (UTC-12,
/// the last time zone); an evening episode in the Americas is not searched before it airs, when
/// only fakes carry its name. No date, not aired.
pub use singularr_core::airing::aired;

/// The day a movie comes out for the home: the earlier of its digital and physical dates;
/// without either, 90 days after its theatrical date, else its general release date.
pub fn out_on(dates: &Dates) -> Option<NaiveDate> {
    let read = |d: &Option<String>| d.as_deref().and_then(day);
    let home = [read(&dates.digital), read(&dates.physical)]
        .into_iter()
        .flatten()
        .min();
    match home {
        Some(d) => Some(d),
        None => read(&dates.theatrical)
            .or_else(|| read(&dates.release))
            .and_then(|d| d.checked_add_signed(TimeDelta::days(90))),
    }
}

/// Whether a movie is out by `now`: once its day ([`out_on`]) has passed, as an air date does
/// ([`aired`]). No date, not out.
pub fn released(dates: &Dates, now: DateTime<Utc>) -> bool {
    out_on(dates).is_some_and(|d| ended(d, now))
}

/// A held file as a decision reads it: its name, its edition, the release as held, and what is
/// known of it beyond its name, read with the title's tags.
pub(crate) fn held_file(row: store::CopyRow, editions: &EditionList, tags: &[String]) -> HeldFile {
    let parsed = row.held();
    HeldFile {
        name: row
            .relative_path
            .rsplit(['/', '\\'])
            .next()
            .unwrap_or_default()
            .to_string(),
        edition: editions
            .read_text(&row.edition_label)
            .unwrap_or_else(|| editions.unmarked()),
        ctx: held_context(
            &row.relative_path,
            row.size_bytes,
            tags,
            row.original_language.as_deref(),
            &row.languages,
            row.media_info.as_ref(),
            row.indexer_flags.as_deref(),
        ),
        parsed,
    }
}

/// What a Native library holds for what is searched: the files of its media server section for
/// the movie or the one episode, read with the title's tags. Without a matching file, a held
/// movie or an incomplete episode inventory leaves the file unknown.
pub async fn holding(
    pool: &PgPool,
    library: &DefinedLibrary,
    title_id: Option<i64>,
    episode: Option<(i32, i32)>,
    editions: &EditionList,
    tags: &[String],
) -> AppResult<Holding> {
    search_holding(pool, library, title_id, episode, editions, tags, None).await
}

/// A failed request may still need another edition. Require agreement
/// between the catalog, Plex, explicit tags and every named cut. The
/// winning display label alone hides secondary and conflicting names.
fn clearly_different(row: &store::CopyRow, editions: &EditionList, wanted: &str) -> bool {
    let key = &row.edition_key;
    if !row.edition_marked
        || key == wanted
        || editions.get(wanted).is_none()
        || editions.get(key).is_none()
    {
        return false;
    }
    // The owner said which it is.
    let given = row.edition_tag.as_deref();
    if given.and_then(|t| editions.read_by_hand(t)).is_some() {
        return true;
    }
    let agrees = |read: &singularr_core::edition::EditionRead| {
        let cuts = singularr_core::decision::cuts_named(editions, read);
        cuts.len() == 1 && cuts[0] == *key
    };
    if !editions
        .read_text(&row.edition_label)
        .as_ref()
        .is_some_and(agrees)
    {
        return false;
    }
    let name = row
        .relative_path
        .rsplit(['/', '\\'])
        .next()
        .unwrap_or_default();
    let mut evidence = false;
    for read in [
        row.arr_edition
            .as_deref()
            .and_then(|t| editions.read_text(t)),
        row.edition_tag
            .as_deref()
            .and_then(|t| editions.read_text(t)),
        Some(editions.read_release(&row.parsed())),
        Some(editions.read_release(&row.held())),
        Some(editions.read_file(name)),
    ]
    .into_iter()
    .flatten()
    .filter(|r| r.marked)
    {
        if !agrees(&read) {
            return false;
        }
        evidence = true;
    }
    evidence
}

/// For a requested movie replacement the same check runs before
/// searching, when making the decision and before queuing the grab.
pub(crate) async fn search_holding(
    pool: &PgPool,
    library: &DefinedLibrary,
    title_id: Option<i64>,
    episode: Option<(i32, i32)>,
    editions: &EditionList,
    tags: &[String],
    replacement: Option<&str>,
) -> AppResult<Holding> {
    let Some(title_id) = title_id else {
        return Ok(Holding::Nothing);
    };
    let section = store::native_section(pool, &library.id).await?;
    let mut files = Vec::new();
    if let Some(section) = section {
        let q = CopyQuery {
            library: Some(section),
            season: episode.map(|(season, _)| season),
            page: None,
            per_page: None,
        };
        for page in 1.. {
            let paging = Paging::new(Some(page), Some(200));
            let (rows, total) = store::title_copies(pool, title_id, &q, paging).await?;
            let read = i64::from(paging.page) * i64::from(paging.per_page);
            let last = rows.len() < paging.per_page as usize || read >= total;
            for row in rows {
                if episode.is_some_and(|(_, e)| !row.episode_numbers.contains(&e)) {
                    continue;
                }
                if replacement.is_some_and(|key| !clearly_different(&row, editions, key)) {
                    return Ok(Holding::Unread);
                }
                files.push(held_file(row, editions, tags));
            }
            if last {
                break;
            }
        }
    }
    if !files.is_empty() {
        return Ok(Holding::Files(files));
    }
    let unknown = if episode.is_some() {
        store::episode_unknown(pool, &library.id, title_id, episode, None).await?
    } else {
        store::native_holds(pool, &library.id, title_id).await?
    };
    Ok(
        if unknown || store::native_being_read(pool, &library.id).await? {
            Holding::Unread
        } else {
            Holding::Nothing
        },
    )
}

/// What a Native library holds of a whole show, read once: each episode's files in its media
/// server section, and whether gaps in the listing are unverified.
pub struct ShowHolding {
    files: BTreeMap<(i32, i32), Vec<HeldFile>>,
    held: bool,
}

impl ShowHolding {
    /// How many episodes of a season have a file.
    pub fn in_season(&self, season: i32) -> usize {
        self.files.keys().filter(|(s, _)| *s == season).count()
    }

    /// Whether any episode of a season is held below its target ([`below_target`]).
    pub fn upgradable(&self, season: i32, policy: &Policy, lane: &Lane) -> bool {
        self.files.keys().any(|(s, e)| {
            *s == season && below_target(&self.episode(season, *e), policy, lane).is_some()
        })
    }

    /// What the library holds of one episode, as [`holding`] reads it.
    pub fn episode(&self, season: i32, episode: i32) -> Holding {
        match self.files.get(&(season, episode)) {
            Some(files) if !files.is_empty() => Holding::Files(files.clone()),
            _ if self.held => Holding::Unread,
            _ => Holding::Nothing,
        }
    }
}

/// What a Native library holds of a show: every file of it in the library's section, page by
/// page, each under the episodes it holds, read with the title's tags.
pub async fn show_holding(
    pool: &PgPool,
    library: &DefinedLibrary,
    title_id: Option<i64>,
    editions: &EditionList,
    tags: &[String],
) -> AppResult<ShowHolding> {
    let mut out = ShowHolding {
        files: BTreeMap::new(),
        held: false,
    };
    let Some(title_id) = title_id else {
        return Ok(out);
    };
    if let Some(section) = store::native_section(pool, &library.id).await? {
        let q = CopyQuery {
            library: Some(section),
            season: None,
            page: None,
            per_page: None,
        };
        for page in 1.. {
            let paging = Paging::new(Some(page), Some(200));
            let (rows, total) = store::title_copies(pool, title_id, &q, paging).await?;
            let read = i64::from(paging.page) * i64::from(paging.per_page);
            let last = rows.len() < paging.per_page as usize || read >= total;
            for row in rows {
                let Some(season) = row.season_number else {
                    continue;
                };
                let episodes = row.episode_numbers.clone();
                let file = held_file(row, editions, tags);
                for e in episodes {
                    out.files.entry((season, e)).or_default().push(file.clone());
                }
            }
            if last {
                break;
            }
        }
    }
    let read: Vec<_> = out.files.keys().copied().collect();
    out.held = store::episode_unknown(pool, &library.id, title_id, None, Some(&read)).await?
        || store::native_being_read(pool, &library.id).await?;
    Ok(out)
}

/// What a library chose for a title, by scope: the movie's or the whole show's own choice, each
/// season's and each episode's.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Chosen {
    pub title: Option<bool>,
    pub seasons: BTreeMap<i32, bool>,
    pub episodes: BTreeMap<(i32, i32), bool>,
}

impl Chosen {
    /// The choices of one library, from its rows.
    pub fn of<'r>(rows: impl IntoIterator<Item = &'r store::MonitoringRow>) -> Self {
        let mut c = Chosen::default();
        for r in rows {
            match (r.season, r.episode) {
                (None, _) => c.title = Some(r.monitored),
                (Some(s), None) => {
                    c.seasons.insert(s, r.monitored);
                }
                (Some(s), Some(e)) => {
                    c.episodes.insert((s, e), r.monitored);
                }
            }
        }
        c
    }

    /// A season's choice: its own, else the show's for a regular season; specials (season 0) are
    /// monitored one by one or as a season.
    pub fn season(&self, season: i32) -> bool {
        self.seasons
            .get(&season)
            .copied()
            .or(if season > 0 { self.title } else { None })
            .unwrap_or(false)
    }

    /// An episode's choice: its own, else its season's ([`Chosen::season`]).
    pub fn episode(&self, season: i32, episode: i32) -> bool {
        self.episodes
            .get(&(season, episode))
            .copied()
            .unwrap_or_else(|| self.season(season))
    }

    /// Whether any episode of a season can be monitored: its season's choice, or an episode's.
    pub fn touches(&self, season: i32) -> bool {
        self.season(season)
            || self
                .episodes
                .iter()
                .any(|((s, _), monitored)| *s == season && *monitored)
    }

    /// Whether any choice monitors anything of the title.
    pub fn any(&self) -> bool {
        self.title == Some(true)
            || self.seasons.values().any(|m| *m)
            || self.episodes.values().any(|m| *m)
    }
}

/// A held file's state in the library's quality profile: Available at or above its cutoff, Can
/// be upgraded below it; Available with its reason when the profile cannot be read.
fn files_state(files: &[HeldFile], policy: &Policy, lane: Option<&Lane>) -> Reading {
    let Some(lane) = lane else {
        return Reading {
            state: Wanted::Available,
            reason: Some(NO_PROFILE),
        };
    };
    let best = files
        .iter()
        .map(|f| evaluate(policy, lane, &f.parsed, &f.ctx).score)
        .max();
    Reading::of(if best.is_some_and(|score| score >= lane.cutoff_score) {
        Wanted::Available
    } else {
        Wanted::Upgrade
    })
}

/// What a held file lacks of its quality profile's target.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Below {
    /// The cutoff quality ([`Lane::seeks_quality`]).
    Quality,
    /// Only the target score.
    Score,
}

/// What the one file of a movie or an episode lacks of the target of the library's quality
/// profile ([`Lane::seeks_better`]), so a better release may replace it. Never of one the policy
/// keeps whatever is offered, one of several files, nor a file that holds other episodes too: no
/// replacement could take their place.
pub fn below_target(held: &Holding, policy: &Policy, lane: &Lane) -> Option<Below> {
    let Holding::Files(files) = held else {
        return None;
    };
    let [file] = files.as_slice() else {
        return None;
    };
    if file.parsed.episodes.len() > 1 || policy.keeps(&file.parsed, &file.ctx) {
        return None;
    }
    let verdict = evaluate(policy, lane, &file.parsed, &file.ctx);
    if lane.seeks_quality(&verdict) {
        Some(Below::Quality)
    } else {
        lane.seeks_better(&verdict).then_some(Below::Score)
    }
}

/// What a library wants of a movie, one part per edition: each has a state, a search and a better
/// file of its own.
#[derive(Debug, Clone, PartialEq)]
pub struct Part {
    /// None: any edition.
    pub cut: Option<Cut>,
    /// What is held of it.
    pub held: Holding,
}

impl Part {
    /// The quality profile it is wanted in: its edition's own, else the one given.
    pub fn lane<'p>(&self, policy: &'p Policy, lane: Option<&'p Lane>) -> Option<&'p Lane> {
        lane_of(self.cut.as_ref(), policy, lane)
    }

    /// What its file lacks of the target ([`below_target`]). Nothing better is looked for in place
    /// of a file that is another edition first and only names this one too.
    pub fn below(&self, policy: &Policy, lane: &Lane) -> Option<Below> {
        let other = match (&self.cut, &self.held) {
            (Some(cut), Holding::Files(files)) => files.iter().any(|f| f.edition.key != cut.key),
            _ => false,
        };
        if other {
            None
        } else {
            below_target(&self.held, policy, lane)
        }
    }
}

/// The quality profile an edition is wanted in: its own, else the one of its title (`lane`). One
/// that left the policy leaves none, as a title's does.
pub fn lane_of<'p>(
    cut: Option<&Cut>,
    policy: &'p Policy,
    lane: Option<&'p Lane>,
) -> Option<&'p Lane> {
    match cut.and_then(|c| c.profile.as_deref()) {
        Some(own) => policy.lane(own),
        None => lane,
    }
}

/// What is held of one edition: its files, else those that name it beside another. A file whose
/// name says no edition is the default one.
pub fn of_cut(held: &Holding, key: &str) -> Holding {
    let Holding::Files(files) = held else {
        return held.clone();
    };
    let some = |keep: &dyn Fn(&HeldFile) -> bool| -> Vec<HeldFile> {
        files.iter().filter(|f| keep(f)).cloned().collect()
    };
    let mut mine = some(&|f| f.edition.key == key);
    if mine.is_empty() {
        mine = some(&|f| f.edition.also.iter().any(|k| k == key));
    }
    if mine.is_empty() {
        Holding::Nothing
    } else {
        Holding::Files(mine)
    }
}

/// The parts of a movie: each edition wanted; else each edition held, once there are several; else
/// the movie, in any edition.
pub fn parts(wanted: &[Cut], held: &Holding) -> Vec<Part> {
    let mut cuts = wanted.to_vec();
    if cuts.is_empty()
        && let Holding::Files(files) = held
    {
        cuts = files
            .iter()
            .map(|f| Cut::of(f.edition.key.clone(), f.edition.label.clone()))
            .collect();
        cuts.sort();
        cuts.dedup_by(|a, b| a.key == b.key);
        if cuts.len() < 2 {
            cuts.clear();
        }
    }
    if cuts.is_empty() {
        return vec![Part {
            cut: None,
            held: held.clone(),
        }];
    }
    cuts.into_iter()
        .map(|cut| Part {
            held: of_cut(held, &cut.key),
            cut: Some(cut),
        })
        .collect()
}

/// A movie's state over its [`parts`]: the first of Missing, Can be upgraded, In Plex, Available
/// and Not released that one of them reads.
pub fn movie_overall(
    monitored: bool,
    out: bool,
    parts: &[Part],
    policy: &Policy,
    lane: Option<&Lane>,
) -> Reading {
    overall(
        parts
            .iter()
            .map(|p| movie_state(monitored, out, &p.held, policy, p.lane(policy, lane))),
    )
    .unwrap_or(Reading::of(Wanted::Unmonitored))
}

/// The state of a movie, or of one edition of it, in a library: its choice, whether it is out
/// ([`released`]), what the library holds ([`holding`]) and the library's quality profile (`None`:
/// not in the policy in force).
pub fn movie_state(
    monitored: bool,
    out: bool,
    held: &Holding,
    policy: &Policy,
    lane: Option<&Lane>,
) -> Reading {
    if !monitored {
        return Reading::of(Wanted::Unmonitored);
    }
    match held {
        Holding::Files(files) => files_state(files, policy, lane),
        Holding::Unread => Reading {
            state: Wanted::InPlex,
            reason: Some(UNKNOWN),
        },
        Holding::Nothing if out => Reading::of(Wanted::Missing),
        Holding::Nothing => Reading::of(Wanted::Unreleased),
    }
}

/// An ordinal by itself cannot transfer an override to a different episode.
/// Keep both the old choice and any newly occupied slot visible for review.
pub(crate) fn calendar_issue(
    record: &crate::metadata::record::SeasonRecord,
    choices: &[store::MonitoringRow],
    library: &str,
) -> Option<&'static str> {
    let mut ids = BTreeMap::new();
    let mut numbers = BTreeMap::new();
    for row in &record.episodes {
        if row.number <= 0
            || numbers.insert(row.number, row.tmdb_episode_id).is_some()
            || row
                .tmdb_episode_id
                .is_some_and(|id| ids.insert(id, row.number).is_some())
        {
            return Some("Episode identity is ambiguous");
        }
    }
    for c in choices.iter().filter(|c| c.library_id == library) {
        let (Some(n), Some(e)) = (c.season, c.episode) else {
            continue;
        };
        if n == record.number
            && (c.episode_tmdb_id.is_none() || numbers.get(&e) != Some(&c.episode_tmdb_id))
            || c.episode_tmdb_id.is_some_and(|id| {
                ids.get(&id)
                    .is_some_and(|num| (n, e) != (record.number, *num))
            })
        {
            return Some("Review episode order and saved overrides");
        }
    }
    None
}

/// An episode's state in a library, as a movie's ([`movie_state`]) with its own words: Not aired
/// ([`aired`]) without a file, whatever the media server holds of the show; Unverified for an
/// aired episode when the media server's inventory is incomplete.
pub fn episode_state(
    monitored: bool,
    has_aired: bool,
    held: &Holding,
    policy: &Policy,
    lane: Option<&Lane>,
) -> Reading {
    if !monitored {
        return Reading::of(Wanted::Unmonitored);
    }
    match held {
        Holding::Files(files) => files_state(files, policy, lane),
        _ if !has_aired => Reading::of(Wanted::Unaired),
        Holding::Unread => Reading {
            state: Wanted::Unverified,
            reason: Some(UNKNOWN),
        },
        Holding::Nothing => Reading::of(Wanted::Missing),
    }
}

/// How much a state asks for: what a season or a show reads first.
fn urgency(state: Wanted) -> u8 {
    match state {
        Wanted::Missing => 0,
        Wanted::Upgrade => 1,
        Wanted::Unverified | Wanted::InPlex => 2,
        Wanted::Available => 3,
        Wanted::Unaired | Wanted::Unreleased => 4,
        Wanted::Unmonitored => 5,
    }
}

/// The state of a season from its episodes', or of a show from its seasons': the first of
/// Missing, Can be upgraded, Unverified, Available and Not aired that a monitored part reads,
/// with that part's reason; `None` when no part is monitored.
pub fn overall(parts: impl IntoIterator<Item = Reading>) -> Option<Reading> {
    parts
        .into_iter()
        .filter(|r| r.state != Wanted::Unmonitored)
        .min_by_key(|r| urgency(r.state))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(text: &str) -> DateTime<Utc> {
        DateTime::parse_from_rfc3339(text).unwrap().to_utc()
    }

    /// A date has aired once it has ended everywhere: at 12:00 UTC the next day.
    #[test]
    fn an_episode_airs_once_its_date_has_ended_everywhere() {
        let date = Some("2026-12-07");
        assert!(!aired(date, at("2026-12-07T23:59:00Z")));
        assert!(!aired(date, at("2026-12-08T11:59:59Z")));
        assert!(aired(date, at("2026-12-08T12:00:00Z")));
        assert!(aired(date, at("2027-01-01T00:00:00Z")));
        assert!(!aired(None, at("2027-01-01T00:00:00Z")));
        assert!(!aired(Some("2026-13-40"), at("2027-01-01T00:00:00Z")));
    }

    fn dates(theatrical: Option<&str>, digital: Option<&str>, physical: Option<&str>) -> Dates {
        Dates {
            theatrical: theatrical.map(str::to_string),
            digital: digital.map(str::to_string),
            physical: physical.map(str::to_string),
            ..Dates::default()
        }
    }

    /// A movie is out once its digital or physical date has passed, the earlier one; without
    /// either, 90 days after it came to theaters, else after its general release date.
    #[test]
    fn a_movie_is_out_at_home_or_ninety_days_after_theaters() {
        let now = at("2026-12-08T12:00:00Z");
        // At home yesterday, wherever the theaters were.
        assert!(released(&dates(None, Some("2026-12-07"), None), now));
        assert!(released(
            &dates(Some("2026-12-01"), Some("2027-02-01"), Some("2026-12-07")),
            now
        ));
        // At home later: not out, though the theaters were long ago.
        assert!(!released(
            &dates(Some("2026-01-01"), Some("2027-01-01"), None),
            now
        ));
        // Theaters only: 90 days on.
        assert!(released(&dates(Some("2026-09-08"), None, None), now));
        assert!(!released(&dates(Some("2026-09-09"), None, None), now));
        let general = Dates {
            release: Some("2026-09-01".into()),
            ..Dates::default()
        };
        assert!(released(&general, now));
        assert!(!released(&Dates::default(), now));
    }

    /// An episode follows its own choice, else its season's, else the show's; specials never
    /// follow the show.
    #[test]
    fn a_choice_covers_what_is_below_it() {
        let rows = [
            (None, None, true),
            (Some(2), None, false),
            (Some(1), Some(2), false),
            (Some(2), Some(1), true),
        ]
        .map(|(season, episode, monitored)| store::MonitoringRow {
            library_id: "series".into(),
            season,
            episode,
            episode_tmdb_id: None,
            monitored,
            set_by: "user:owner@example.com".into(),
            set_at: Utc::now(),
        });
        let c = Chosen::of(&rows);
        assert!(c.episode(1, 1) && !c.episode(1, 2) && c.episode(1, 3));
        assert!(c.episode(2, 1) && !c.episode(2, 2));
        assert!(!c.season(0) && !c.episode(0, 1));
        assert!(c.touches(2) && !c.touches(0) && c.any());
        assert!(!Chosen::default().any());
    }

    /// A season reads the state that asks the most of its monitored episodes.
    #[test]
    fn a_season_reads_what_asks_the_most() {
        let unverified = Reading {
            state: Wanted::Unverified,
            reason: Some(UNKNOWN),
        };
        let parts = [
            Reading::of(Wanted::Available),
            unverified,
            Reading::of(Wanted::Unaired),
            Reading::of(Wanted::Unmonitored),
        ];
        assert_eq!(overall(parts), Some(unverified));
        assert_eq!(
            overall([Reading::of(Wanted::Unaired), Reading::of(Wanted::Missing)]),
            Some(Reading::of(Wanted::Missing))
        );
        assert_eq!(overall([Reading::of(Wanted::Unmonitored)]), None);
    }
}
