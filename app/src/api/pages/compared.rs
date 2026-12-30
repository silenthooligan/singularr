//! What a manager would take beside what Singularr took, for the titles that moved here from it.
//!
//! A manager that stays connected after its titles moved can go on searching with a download client
//! that fetches nothing. Its grabs then say what it would have done. They are in the history kept
//! of it ([`crate::lifecycle::history`]), and Singularr's own in `native_grabs`: nothing is asked
//! of the manager here, and nothing is sent.
//!
//! Each movie and each episode is compared by the newest grab of either side since the title moved.
//! Both releases are scored in the title's quality profile, by their names.

use super::cards::Cards;
use super::model::{Compared, ComparedCounts, ComparedManager, ComparedRow, ComparedSide};
use super::own::card;
use crate::acquire::grabs::cut_of;
use crate::api::state::AppState;
use crate::core::error::{AppError, AppResult};
use crate::lifecycle::claims;
use chrono::{DateTime, Duration, Utc};
use singularr_core::decision;
use singularr_core::edition::EditionList;
use singularr_core::policy::{EvalContext, Lane, Policy};
use singularr_core::release::{self, ParsedRelease};
use sqlx::PgPool;
use std::cmp::Ordering;
use std::collections::BTreeMap;

/// The days compared when none are named, and the most.
pub const DAYS: i64 = 30;
pub const MOST_DAYS: i64 = 90;
/// Rows of the answer. The counts are of all.
const ROWS: usize = 500;

/// The titles each manager gave up, with the library that has them now and since when. One brought
/// back is the manager's again. A title that library took on later counts from the first move, once
/// the manager lists it as well.
const MOVED: &str = "gave AS (
    SELECT x.manager, x.target AS library_id, x.kind, x.titles, x.created_at
      FROM monitoring_transfers x
      JOIN defined_libraries d ON d.id = x.target AND NOT d.archived
     WHERE x.restored_at IS NULL AND x.manager = ANY($1)),
 moved AS (
    SELECT DISTINCT ON (manager, library_id, kind, tmdb_id)
           manager, library_id, kind, tmdb_id, since
      FROM (SELECT g.manager, g.library_id, g.kind, n.tmdb_id, g.created_at AS since
              FROM gave g CROSS JOIN LATERAL unnest(g.titles) AS n (tmdb_id)
             UNION ALL
            SELECT f.manager, f.library_id, f.kind, m.tmdb_id, f.since
              FROM (SELECT manager, library_id, kind, min(created_at) AS since
                      FROM gave GROUP BY manager, library_id, kind) f
              JOIN native_monitoring m ON m.library_id = f.library_id AND m.kind = f.kind
              JOIN titles t ON t.kind = m.kind AND t.tmdb_id = m.tmdb_id
              JOIN title_engines e ON e.title_id = t.id AND e.engine = f.manager) x
     ORDER BY manager, library_id, kind, tmdb_id, since DESC)";

/// What one grab is for.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
struct Scope {
    manager: String,
    library: String,
    kind: String,
    tmdb: i64,
    /// None: a movie.
    episode: Option<(i32, i32)>,
}

#[derive(Debug, Clone, sqlx::FromRow)]
struct Grab {
    manager: String,
    library_id: String,
    kind: String,
    tmdb_id: i64,
    season: Option<i32>,
    episode: Option<i32>,
    release: String,
    edition: Option<String>,
    size: Option<i64>,
    indexer: Option<String>,
    at: DateTime<Utc>,
    act: Option<i64>,
}

impl Grab {
    /// None: a show's record without an episode, which names nothing to compare.
    fn scope(&self) -> Option<Scope> {
        let episode = self.season.zip(self.episode);
        (self.kind == "movie" || episode.is_some()).then(|| Scope {
            manager: self.manager.clone(),
            library: self.library_id.clone(),
            kind: self.kind.clone(),
            tmdb: self.tmdb_id,
            episode,
        })
    }
}

#[derive(sqlx::FromRow)]
struct About {
    library_id: String,
    library: String,
    kind: String,
    tmdb_id: i64,
    title_id: Option<i64>,
    title: Option<String>,
    language: Option<String>,
    tags: Vec<String>,
    profile: Option<String>,
}

#[derive(sqlx::FromRow)]
struct Check {
    library_id: String,
    tmdb_id: i64,
    season: Option<i32>,
    episode: Option<i32>,
    wanted: bool,
    reason: Option<String>,
    checked: bool,
}

/// What the profile says of one side's release.
#[derive(Debug, Clone, PartialEq)]
struct Judged {
    quality: Option<String>,
    /// Its step on the profile's ladder, 0 best. None: the profile does not take it.
    rank: Option<usize>,
    score: i32,
    /// Why the profile does not take it.
    refused: Option<String>,
}

fn judge(policy: &Policy, lane: &Lane, parsed: &ParsedRelease, ctx: &EvalContext) -> Judged {
    let scored = decision::score(policy, lane, parsed, ctx);
    let refused = scored
        .profile_issues(lane, parsed, &mut Vec::new())
        .into_iter()
        .next()
        .map(|r| match r.detail {
            Some(detail) => format!("{}: {detail}", r.label),
            None => r.label,
        });
    Judged {
        quality: scored.verdict.quality,
        rank: scored.verdict.rank,
        score: scored.verdict.score,
        refused,
    }
}

/// Two names of one release: sources write the same one with dots, spaces or another case.
fn same_release(a: &str, b: &str) -> bool {
    let plain = |s: &str| -> String {
        s.chars()
            .filter(|c| c.is_alphanumeric())
            .flat_map(char::to_lowercase)
            .collect()
    };
    plain(a) == plain(b)
}

/// How what Singularr took compares with what the manager would take.
fn outcome(manager: Option<(&str, &Judged)>, own: Option<(&str, &Judged)>) -> &'static str {
    let (Some((theirs, a)), Some((ours, b))) = (manager, own) else {
        return if manager.is_some() {
            "manager"
        } else {
            "singularr"
        };
    };
    if same_release(theirs, ours) {
        return "same";
    }
    let step = |j: &Judged| j.rank.unwrap_or(usize::MAX);
    match step(b).cmp(&step(a)).then(a.score.cmp(&b.score)) {
        Ordering::Less => "better",
        Ordering::Equal => "equal",
        Ordering::Greater => "lower",
    }
}

/// Why Singularr did not take what the manager would: its profile's word on that release, else
/// what its own last search for it said.
fn why(judged: &Judged, check: Option<&Check>) -> String {
    if let Some(refused) = &judged.refused {
        return refused.clone();
    }
    match check {
        None => "Not searched yet".into(),
        Some(c) if !c.wanted => "Held already, or not monitored".into(),
        Some(c) => match &c.reason {
            Some(reason) => format!("Last search: {reason}"),
            None if c.checked => "Last search found nothing to take".into(),
            None => "Not searched yet".into(),
        },
    }
}

/// The newest grab of each scope. Of a movie's own grabs those of the edition the manager took
/// count first: another edition stands beside it and takes nothing's place.
fn newest(
    grabs: Vec<Grab>,
    prefer: impl Fn(&Scope, &Grab) -> bool,
) -> BTreeMap<Scope, (Grab, usize)> {
    let mut out: BTreeMap<Scope, (Grab, usize)> = BTreeMap::new();
    for grab in grabs {
        let Some(scope) = grab.scope() else { continue };
        let rank = |g: &Grab| (prefer(&scope, g), g.at);
        match out.get_mut(&scope) {
            Some((held, times)) => {
                *times += 1;
                if rank(&grab) > rank(held) {
                    *held = grab;
                }
            }
            None => {
                out.insert(scope, (grab, 1));
            }
        }
    }
    out
}

/// The managers whose titles moved here and that are still connected, with how many moved.
async fn moved(pool: &PgPool, managers: &[String]) -> Result<Vec<(String, i64)>, sqlx::Error> {
    sqlx::query_as(sqlx::AssertSqlSafe(format!(
        "WITH {MOVED} SELECT manager, count(*) FROM moved GROUP BY manager ORDER BY manager"
    )))
    .bind(managers)
    .fetch_all(pool)
    .await
}

/// The connected managers: the id and the name of each.
fn managers(state: &AppState) -> Vec<(String, String)> {
    let arrs = state.engines.arrs.iter();
    arrs.map(|a| {
        let id = a.engine().id.clone();
        let name = state.config.integration(&id).map(|i| i.name.clone());
        (id.clone(), name.unwrap_or(id))
    })
    .collect()
}

/// How many titles a connected manager gave up: whether there is anything to compare.
pub async fn total(state: &AppState) -> Result<i64, sqlx::Error> {
    let ids: Vec<String> = managers(state).into_iter().map(|(id, _)| id).collect();
    if ids.is_empty() {
        return Ok(0);
    }
    Ok(moved(&state.pool, &ids).await?.iter().map(|(_, n)| n).sum())
}

struct Read {
    theirs: Vec<Grab>,
    ours: Vec<Grab>,
    about: Vec<About>,
    checks: Vec<Check>,
}

async fn read(pool: &PgPool, ids: &[String], since: DateTime<Utc>) -> Result<Read, sqlx::Error> {
    let theirs = sqlx::query_as(sqlx::AssertSqlSafe(format!(
        "WITH {MOVED}
         SELECT m.manager, m.library_id, m.kind, m.tmdb_id, h.season, h.episode, h.release,
                NULL::text AS edition, h.size, h.indexer, h.at, NULL::bigint AS act
           FROM moved m JOIN manager_history h ON h.manager = m.manager AND h.kind = m.kind
                AND h.tmdb_id = m.tmdb_id AND h.at >= greatest(m.since, $2)
          WHERE h.event = 'grabbed' AND h.release IS NOT NULL"
    )))
    .bind(ids)
    .bind(since)
    .fetch_all(pool)
    .await?;
    let ours = sqlx::query_as(sqlx::AssertSqlSafe(format!(
        "WITH {MOVED}
         SELECT m.manager, m.library_id, m.kind, m.tmdb_id, g.season, e.number AS episode,
                g.release, g.edition, g.size_bytes / greatest(cardinality(g.episodes), 1) AS size,
                g.indexer, coalesce(a.sent_at, g.created_at) AS at, g.act_id AS act
           FROM moved m JOIN native_grabs g ON g.library_id = m.library_id AND g.kind = m.kind
                AND g.tmdb_id = m.tmdb_id AND g.created_at >= greatest(m.since, $2)
           JOIN acts a ON a.id = g.act_id AND a.state IN ('sent', 'confirmed')
           LEFT JOIN LATERAL unnest(g.episodes) AS e (number) ON true"
    )))
    .bind(ids)
    .bind(since)
    .fetch_all(pool)
    .await?;
    let about = sqlx::query_as(sqlx::AssertSqlSafe(format!(
        "WITH {MOVED}
         SELECT DISTINCT ON (m.library_id, m.kind, m.tmdb_id) m.library_id, m.kind, m.tmdb_id,
                coalesce(d.definition->'choices'->>'displayName', '') AS library, t.id AS title_id,
                t.title, t.original_language AS language,
                coalesce(title_tags_of(t.id), '{{}}') AS tags,
                coalesce(p.profile, d.definition->'choices'->>'profile') AS profile
           FROM moved m JOIN defined_libraries d ON d.id = m.library_id
           LEFT JOIN native_title_profiles p ON p.library_id = m.library_id AND p.kind = m.kind
                AND p.tmdb_id = m.tmdb_id
           LEFT JOIN titles t ON t.kind = m.kind AND t.tmdb_id = m.tmdb_id
          WHERE EXISTS (SELECT FROM manager_history h WHERE h.kind = m.kind AND h.at >= $2
                           AND h.manager = m.manager AND h.tmdb_id = m.tmdb_id
                           AND h.event = 'grabbed')
             OR EXISTS (SELECT FROM native_grabs g WHERE g.library_id = m.library_id
                           AND g.kind = m.kind AND g.tmdb_id = m.tmdb_id AND g.created_at >= $2)
          ORDER BY m.library_id, m.kind, m.tmdb_id, t.id"
    )))
    .bind(ids)
    .bind(since)
    .fetch_all(pool)
    .await?;
    let checks = sqlx::query_as(sqlx::AssertSqlSafe(format!(
        "WITH {MOVED}
         SELECT DISTINCT ON (c.library_id, c.tmdb_id, c.season, c.episode) c.library_id, c.tmdb_id,
                c.season, c.episode, c.wanted, c.reason, c.checked_at IS NOT NULL AS checked
           FROM native_search_checks c
           JOIN moved m ON m.library_id = c.library_id AND m.tmdb_id = c.tmdb_id
          ORDER BY c.library_id, c.tmdb_id, c.season, c.episode, c.wanted DESC,
                   c.checked_at DESC NULLS LAST"
    )))
    .bind(ids)
    .fetch_all(pool)
    .await?;
    Ok(Read {
        theirs,
        ours,
        about,
        checks,
    })
}

/// One scope compared, before the episodes of one release are put in one row.
struct Line {
    scope: Scope,
    outcome: &'static str,
    manager: Option<ComparedSide>,
    own: Option<ComparedSide>,
    why: Option<String>,
}

fn side(grab: &Grab, judged: &Judged, times: usize) -> ComparedSide {
    ComparedSide {
        release: grab.release.clone(),
        quality: judged.quality.clone(),
        score: judged.score,
        size: grab.size,
        indexer: grab.indexer.clone(),
        at: grab.at,
        times,
        act: grab.act,
    }
}

fn lines(read: Read, policy: &Policy, editions: &EditionList) -> Vec<Line> {
    let cut = |release: &str| editions.read_release(&release::parse(release)).key;
    let mut theirs = newest(read.theirs, |_, _| false);
    // A manager records one grab of a whole season once for each episode, each with the whole size.
    let mut brought: BTreeMap<(String, i64, String), i64> = BTreeMap::new();
    for (scope, (grab, _)) in &theirs {
        let key = (scope.manager.clone(), scope.tmdb, grab.release.clone());
        *brought.entry(key).or_default() += 1;
    }
    for (scope, (grab, _)) in &mut theirs {
        let key = (scope.manager.clone(), scope.tmdb, grab.release.clone());
        grab.size = grab
            .size
            .map(|n| n / brought.get(&key).copied().unwrap_or(1).max(1));
    }
    let ours = newest(read.ours, |scope, grab| {
        scope.episode.is_none()
            && theirs.get(scope).is_some_and(|(held, _)| {
                let own = cut_of(editions, grab.edition.as_deref());
                own.unwrap_or_else(|| cut(&grab.release)) == cut(&held.release)
            })
    });
    let about: BTreeMap<(&str, &str, i64), &About> = read
        .about
        .iter()
        .map(|a| ((a.library_id.as_str(), a.kind.as_str(), a.tmdb_id), a))
        .collect();
    let checks: BTreeMap<_, &Check> = read
        .checks
        .iter()
        .map(|c| {
            let scope = c.season.zip(c.episode);
            ((c.library_id.as_str(), c.tmdb_id, scope), c)
        })
        .collect();
    let mut scopes: Vec<&Scope> = theirs.keys().chain(ours.keys()).collect();
    scopes.sort();
    scopes.dedup();
    scopes
        .into_iter()
        .filter_map(|scope| {
            let title = about.get(&(scope.library.as_str(), scope.kind.as_str(), scope.tmdb))?;
            let lane = policy.lane(title.profile.as_deref()?)?;
            let judged = |g: &Grab| {
                let ctx = EvalContext {
                    size_bytes: g.size.and_then(|n| n.try_into().ok()),
                    title_tags: title.tags.clone(),
                    original_language: title.language.clone(),
                    ..EvalContext::default()
                };
                judge(policy, lane, &release::parse(&g.release), &ctx)
            };
            let theirs = theirs.get(scope).map(|(g, n)| (g, judged(g), *n));
            let ours = ours.get(scope).map(|(g, n)| (g, judged(g), *n));
            let said = |s: &Option<(&Grab, Judged, usize)>| {
                s.as_ref().map(|(g, j, _)| (g.release.clone(), j.clone()))
            };
            let (a, b) = (said(&theirs), said(&ours));
            let result = outcome(
                a.as_ref().map(|(r, j)| (r.as_str(), j)),
                b.as_ref().map(|(r, j)| (r.as_str(), j)),
            );
            let check = checks.get(&(scope.library.as_str(), scope.tmdb, scope.episode));
            Some(Line {
                scope: scope.clone(),
                outcome: result,
                why: match (&a, result) {
                    (Some((_, judged)), "manager") => Some(why(judged, check.copied())),
                    (Some((_, judged)), "better" | "lower") => judged.refused.clone(),
                    _ => None,
                },
                manager: theirs.map(|(g, j, n)| side(g, &j, n)),
                own: ours.map(|(g, j, n)| side(g, &j, n)),
            })
        })
        .collect()
}

/// Whether a line belongs in the row of the one before it: another episode of the season that the
/// same releases bring, with the same result.
fn joins(row: &ComparedRow, line: &Line) -> bool {
    let release = |s: &Option<ComparedSide>| s.as_ref().map(|s| s.release.clone());
    row.manager == line.scope.manager
        && row.library_id == line.scope.library
        && row.tmdb_id == line.scope.tmdb
        && row.season == line.scope.episode.map(|(season, _)| season)
        && row.season.is_some()
        && row.outcome == line.outcome
        && row.why == line.why
        && release(&row.theirs) == release(&line.manager)
        && release(&row.own) == release(&line.own)
}

pub async fn compared(state: &AppState, days: i64) -> AppResult<Compared> {
    let known = managers(state);
    let ids: Vec<String> = known.iter().map(|(id, _)| id.clone()).collect();
    let since = Utc::now() - Duration::days(days.clamp(1, MOST_DAYS));
    let counts = moved(&state.pool, &ids).await?;
    let mut managers = Vec::new();
    for (id, titles) in counts {
        managers.push(ComparedManager {
            name: known
                .iter()
                .find(|(known, _)| *known == id)
                .map_or_else(|| id.clone(), |(_, name)| name.clone()),
            read_at: claims::marked_at(&state.pool, &id, claims::HISTORY_LOADED).await?,
            id,
            titles,
        });
    }
    let mut out = Compared {
        since,
        managers,
        counts: ComparedCounts::default(),
        compared: Vec::new(),
        more: false,
    };
    if out.managers.is_empty() {
        return Ok(out);
    }
    let read = read(&state.pool, &ids, since).await?;
    let titles: Vec<i64> = read.about.iter().filter_map(|a| a.title_id).collect();
    let cards = Cards::of_titles(&state.pool, &titles).await?;
    let named: BTreeMap<_, _> = read
        .about
        .iter()
        .map(|a| {
            let key = (a.library_id.clone(), a.kind.clone(), a.tmdb_id);
            let title = a.title.clone().unwrap_or_else(|| "Unknown title".into());
            (key, (a.library.clone(), a.title_id, title))
        })
        .collect();
    let editions = crate::policy::load_editions(&state.config.editions_path)
        .map(|(editions, _)| editions.list)
        .map_err(|_| AppError::Internal("The edition list could not be read.".into()))?;
    let active = state.policy.current();
    let mut rows: Vec<ComparedRow> = Vec::new();
    for line in lines(read, &active.policy, &editions) {
        out.counts.add(line.outcome);
        if let Some(row) = rows.last_mut().filter(|row| joins(row, &line)) {
            row.episodes.extend(line.scope.episode.map(|(_, n)| n));
            continue;
        }
        let s = &line.scope;
        let key = (s.library.clone(), s.kind.clone(), s.tmdb);
        let (library, title_id, title) = named.get(&key).cloned().unwrap_or_default();
        let scope = s
            .episode
            .map_or_else(String::new, |(s, e)| format!("-s{s}e{e}"));
        let at = [&line.manager, &line.own]
            .into_iter()
            .flatten()
            .map(|side| side.at)
            .max();
        rows.push(ComparedRow {
            id: format!("c-{}-{}-{}{scope}", s.manager, s.library, s.tmdb),
            at: at.unwrap_or(since),
            title: card(&cards, title_id, &s.kind, s.tmdb, &title),
            manager: s.manager.clone(),
            library_id: s.library.clone(),
            library,
            tmdb_id: s.tmdb,
            season: s.episode.map(|(season, _)| season),
            episodes: s.episode.map(|(_, n)| n).into_iter().collect(),
            outcome: line.outcome.to_string(),
            kind: line.scope.kind,
            theirs: line.manager,
            own: line.own,
            why: line.why,
        });
    }
    rows.sort_by(|a, b| b.at.cmp(&a.at).then_with(|| a.id.cmp(&b.id)));
    out.more = rows.len() > ROWS;
    rows.truncate(ROWS);
    out.compared = rows;
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::policy::ActivePolicy;

    fn grab(release: &str, episode: Option<(i32, i32)>, minutes: i64) -> Grab {
        Grab {
            manager: "radarr".into(),
            library_id: "lib".into(),
            kind: if episode.is_some() { "show" } else { "movie" }.into(),
            tmdb_id: 603,
            season: episode.map(|(s, _)| s),
            episode: episode.map(|(_, e)| e),
            release: release.into(),
            edition: None,
            size: Some(8_000_000_000),
            indexer: Some("An Indexer".into()),
            at: DateTime::from_timestamp(1_790_000_000 + minutes * 60, 0).unwrap(),
            act: None,
        }
    }

    fn about(kind: &str) -> About {
        About {
            library_id: "lib".into(),
            library: "Films".into(),
            kind: kind.into(),
            tmdb_id: 603,
            title_id: Some(1),
            title: Some("Fixture Film".into()),
            language: Some("English".into()),
            tags: vec![],
            profile: Some(
                if kind == "movie" {
                    "movies-hd"
                } else {
                    "shows-hd"
                }
                .into(),
            ),
        }
    }

    fn of(theirs: Vec<Grab>, ours: Vec<Grab>, checks: Vec<Check>) -> Vec<Line> {
        let kind = theirs.first().or(ours.first()).unwrap().kind.clone();
        let read = Read {
            theirs,
            ours,
            about: vec![about(&kind)],
            checks,
        };
        lines(
            read,
            &ActivePolicy::builtin().policy,
            EditionList::shipped(),
        )
    }

    fn check(wanted: bool, reason: Option<&str>) -> Check {
        Check {
            library_id: "lib".into(),
            tmdb_id: 603,
            season: None,
            episode: None,
            wanted,
            reason: reason.map(Into::into),
            checked: true,
        }
    }

    const BLURAY: &str = "Fixture.Film.2004.1080p.BluRay.x264-GRP";
    const WEB: &str = "Fixture.Film.2004.720p.WEB-DL.x264-GRP";

    /// The same release under another spelling is the same; another one is weighed in the profile.
    #[test]
    fn two_releases_are_weighed_in_the_titles_profile() {
        let spaced = BLURAY.replace('.', " ").to_lowercase();
        let one = |a: &str, b: &str| {
            let lines = of(vec![grab(a, None, 0)], vec![grab(b, None, 5)], vec![]);
            assert_eq!(lines.len(), 1);
            lines[0].outcome
        };
        assert_eq!(one(BLURAY, &spaced), "same");
        assert_eq!(one(WEB, BLURAY), "better");
        assert_eq!(one(BLURAY, WEB), "lower");
        assert_eq!(one(BLURAY, &BLURAY.replace("GRP", "OTHER")), "equal");
    }

    /// One side alone, and what kept Singularr from it: the profile first, then the last search.
    #[test]
    fn a_grab_of_the_manager_alone_says_why() {
        let alone = |release: &str, checks: Vec<Check>| {
            let mut lines = of(vec![grab(release, None, 0)], vec![], checks);
            let line = lines.remove(0);
            assert_eq!(line.outcome, "manager");
            line.why.unwrap()
        };
        let refused = alone("Fixture.Film.2004.CAM.x264-GRP", vec![check(true, None)]);
        assert_eq!(refused, "Pre-release");
        assert_eq!(alone(BLURAY, vec![]), "Not searched yet");
        let held = vec![check(false, None)];
        assert_eq!(alone(BLURAY, held), "Held already, or not monitored");
        let lower = vec![check(true, Some("Not an upgrade"))];
        assert_eq!(alone(BLURAY, lower), "Last search: Not an upgrade");
        let own = of(vec![], vec![grab(BLURAY, None, 0)], vec![]);
        assert_eq!((own[0].outcome, own[0].why.as_deref()), ("singularr", None));
    }

    /// The newest grab of a side counts, and how often it took one. Another edition stands beside
    /// the film: the one the manager took is compared with its like.
    #[test]
    fn the_newest_grab_of_the_same_edition_is_compared() {
        let theirs = vec![grab(WEB, None, 0), grab(BLURAY, None, 30)];
        let mut other = grab(
            "Fixture.Film.2004.Directors.Cut.1080p.BluRay.x264-GRP",
            None,
            60,
        );
        other.edition = Some("Director's Cut".into());
        let lines = of(theirs, vec![grab(BLURAY, None, 31), other], vec![]);
        assert_eq!(lines.len(), 1);
        assert_eq!(lines[0].outcome, "same");
        assert_eq!(lines[0].manager.as_ref().unwrap().times, 2);
    }

    /// A season release is one row of its episodes, each judged by the size of one.
    #[test]
    fn the_episodes_of_one_release_join() {
        let pack = "Fixture.Show.S01.1080p.BluRay.x265-GRP";
        let theirs: Vec<Grab> = (1..=4).map(|n| grab(pack, Some((1, n)), 0)).collect();
        let ours: Vec<Grab> = (1..=3).map(|n| grab(pack, Some((1, n)), 9)).collect();
        let lines = of(theirs, ours, vec![]);
        let seen: Vec<_> = lines.iter().map(|l| l.outcome).collect();
        assert_eq!(seen, ["same", "same", "same", "manager"]);
        for line in &lines {
            assert_eq!(line.manager.as_ref().unwrap().size, Some(2_000_000_000));
        }
    }
}
