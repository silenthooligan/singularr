//! Current library facts for a paged catalog. The shared title index deliberately
//! merges sources, so scope readings at request time, including selection by id.
use super::{AppResult, AppState, PgConnection};
use crate::acquire::wanted::{self, Chosen};
use crate::metadata::records;
use singularr_core::policy::Policy;
use sqlx::FromRow;
use std::collections::{BTreeMap, HashMap, HashSet};

#[derive(FromRow)]
pub(super) struct Source {
    pub native: bool,
    id: String,
    manager: Option<String>,
    section: Option<String>,
    source: Option<String>,
    profile: Option<String>,
}

#[derive(Default)]
pub(super) struct Scope {
    pub source: Option<Source>,
    pub on: Vec<i64>,
    pub off: Vec<i64>,
    pub missing: Vec<i64>,
    pub below: Vec<i64>,
    pub counts: HashMap<i64, (i32, Option<i32>)>,
    pub profiles: HashMap<i64, String>,
}

impl Scope {
    pub fn show_state(&self, id: i64, current: &str) -> Option<&'static str> {
        if matches!(
            current,
            "attention" | "Needs attention" | "importing" | "downloading" | "requested"
        ) {
            return None;
        }
        let &(have, Some(total)) = self.counts.get(&id)? else {
            return None;
        };
        if total <= 0 {
            return None;
        }
        Some(if have == 0 {
            "missing"
        } else if have < total {
            "partial"
        } else {
            "available"
        })
    }

    pub fn manager(&self) -> Option<String> {
        self.source.as_ref().and_then(|s| s.manager.clone())
    }

    pub fn monitored(&self, id: i64) -> Option<bool> {
        if self.on.binary_search(&id).is_ok() {
            Some(true)
        } else if self.off.binary_search(&id).is_ok() {
            Some(false)
        } else {
            None
        }
    }
}

pub(super) async fn scope(
    db: &mut PgConnection,
    id: &str,
    kind: &str,
    acquire: bool,
    policy: &Policy,
) -> AppResult<Option<Scope>> {
    let Some(source) = sqlx::query_as::<_, Source>(
        "SELECT d.definition->'choices'->>'mode'='native' AS native,d.id,
                d.definition->'choices'->>'manager' AS manager,
                s.library AS section, s.source,
                d.definition->'choices'->>'profile' AS profile
           FROM defined_libraries d LEFT JOIN defined_plex_sections s ON d.id=s.id
          WHERE d.id=$1 AND NOT d.archived AND d.definition->>'kind'=$2
         UNION ALL
         SELECT coalesce(c.mode = 'native',false), w.id,
                CASE WHEN l.section_key IS NULL THEN l.integration ELSE w.managed_by END, w.id, l.integration, c.profile
           FROM workspace_library_sources w JOIN libraries l ON l.id=w.id
          LEFT JOIN owner_library_sections c ON c.library=w.id
          WHERE w.id=$1 AND l.kind=$2 AND (w.managed_by IS NOT NULL
                OR c.mode IN ('native','catalog') OR (l.section_key IS NULL AND l.integration IS NOT NULL))
            AND NOT EXISTS (SELECT FROM defined_libraries WHERE id=$1)
         LIMIT 1",
    )
    .bind(id)
    .bind(kind)
    .fetch_optional(&mut *db)
    .await? else { return Ok(None) };
    let mut out = Scope::default();
    if source.native && !acquire {
        // A library reader sees holdings, never another area's monitoring choices.
        return Ok(Some(out));
    }
    if source.native {
        // A TMDB id with several catalog records cannot identify a monitoring target.
        let rows: Vec<(i64, bool, bool, Option<String>)> = sqlx::query_as(
            "WITH choices AS (
                 SELECT tmdb_id,bool_or(monitored) AS active FROM native_monitoring
                 WHERE library_id=$1 AND kind=$2 GROUP BY tmdb_id
             )
             SELECT t.id,coalesce(c.active,false),NOT EXISTS(SELECT FROM title_server r WHERE r.title_id=t.id AND r.library_id=$3),
                    (SELECT p.profile FROM native_title_profiles p
                      WHERE p.library_id=$1 AND p.kind=$2 AND p.tmdb_id=t.tmdb_id)
               FROM titles t LEFT JOIN choices c USING (tmdb_id)
              WHERE t.kind=$2 AND (c.active IS NOT NULL OR t.id IN
                  (SELECT title_id FROM defined_plex_titles WHERE id=$1))
                AND NOT EXISTS (SELECT FROM titles x WHERE x.kind=t.kind
                    AND x.tmdb_id=t.tmdb_id AND x.id<>t.id)
              ORDER BY t.id",
        )
        .bind(id)
        .bind(kind)
        .bind(source.section.as_deref())
        .fetch_all(&mut *db)
        .await?;
        let name = |id: &str| policy.lane(id).map(|l| l.label.clone());
        let library = source.profile.as_deref().and_then(name);
        for (title, on, missing, own) in rows {
            if let Some(profile) = own.as_deref().and_then(name).or_else(|| library.clone()) {
                out.profiles.insert(title, profile);
            }
            if missing {
                out.missing.push(title);
            }
            if on {
                out.on.push(title);
            } else {
                out.off.push(title);
            }
        }
    } else if let Some(manager) = &source.manager {
        type ManagerRow = (i64, bool, i32, Option<i32>, Option<String>);
        let rows: Vec<ManagerRow> = sqlx::query_as(
            "SELECT e.title_id, e.monitored, e.file_count, e.episode_count, e.profile
             FROM title_engines e JOIN titles t ON t.id=e.title_id
             WHERE e.engine=$1 AND t.kind=$2 AND NOT EXISTS(
                 SELECT FROM title_engines x WHERE x.engine=e.engine AND x.title_id=e.title_id
                     AND x.engine_title_id<>e.engine_title_id)
             ORDER BY e.title_id",
        )
        .bind(manager)
        .bind(kind)
        .fetch_all(&mut *db)
        .await?;
        for (title, on, have, total, profile) in rows {
            if on {
                out.on.push(title);
            } else {
                out.off.push(title);
            }
            if have == 0 {
                out.missing.push(title);
            }
            out.counts.insert(title, (have, total));
            if let Some(profile) = profile.filter(|p| !p.is_empty()) {
                out.profiles.insert(title, profile);
            }
        }
    }
    out.source = Some(source);
    Ok(Some(out))
}

// Read stored assessments in one batch. A score from an old policy or a different
// destination cannot prove a cutoff. For each episode use its best current file.
pub(super) async fn below(
    state: &AppState,
    db: &mut PgConnection,
    scope: Option<&Scope>,
    kind: &str,
) -> AppResult<HashSet<i64>> {
    // A withheld source must never fall back to a catalog-wide assessment.
    if scope.is_some_and(|c| c.source.is_none()) {
        return Ok(HashSet::new());
    }
    let policy = state.policy.current();
    let Some(hash) = policy.hash.get(..16) else {
        return Ok(HashSet::new());
    };
    let lanes = policy
        .policy
        .lanes
        .iter()
        .map(|l| l.id.as_str())
        .collect::<Vec<_>>();
    let cutoffs = policy
        .policy
        .lanes
        .iter()
        .map(|l| l.cutoff_score)
        .collect::<Vec<_>>();
    let source = scope.and_then(|s| s.source.as_ref());
    let native = source.is_some_and(|s| s.native);
    let manager = source.and_then(|s| s.manager.as_deref());
    if source.is_some() && !native && manager.is_none() {
        return Ok(HashSet::new());
    }
    let rows: Vec<i64> = sqlx::query_scalar(
        "SELECT DISTINCT c.title_id
           FROM copies c JOIN titles t ON t.id=c.title_id
           JOIN unnest($1::text[], $2::int[]) AS l(id,cutoff) ON l.id=c.lane
           CROSS JOIN LATERAL unnest(CASE WHEN t.kind='movie' THEN ARRAY[0] ELSE c.episode_numbers END) AS ep(number)
          WHERE t.kind=$3 AND c.mq_score IS NOT NULL AND c.assessed_with LIKE $4 || ':%'
            AND ($5::text IS NULL OR c.engine=$5)
            AND (NOT $6 OR (c.library_id=$7 AND c.engine=$8
                AND (t.kind<>'movie' OR NOT EXISTS (SELECT FROM native_title_editions e
                      WHERE e.library_id=$10 AND e.tmdb_id=t.tmdb_id) OR EXISTS (
                      SELECT FROM native_title_editions e WHERE e.library_id=$10
                         AND e.tmdb_id=t.tmdb_id AND e.key=c.edition_key))
                AND c.lane=coalesce((SELECT e.profile FROM native_title_editions e
                      WHERE t.kind='movie' AND e.library_id=$10 AND e.tmdb_id=t.tmdb_id
                        AND e.key=c.edition_key),(SELECT p.profile FROM native_title_profiles p
                      WHERE p.library_id=$10 AND p.kind=t.kind AND p.tmdb_id=t.tmdb_id),$9)
                AND NOT EXISTS (SELECT FROM titles x WHERE x.kind=t.kind AND x.tmdb_id=t.tmdb_id AND x.id<>t.id)
                AND (t.kind='movie' OR coalesce((
                  SELECT m.monitored FROM native_monitoring m
                   WHERE m.library_id=$10 AND m.kind=t.kind AND m.tmdb_id=t.tmdb_id
                     AND ((m.season IS NULL AND c.season_number>0) OR m.season=c.season_number)
                     AND (m.episode IS NULL OR m.episode=ep.number)
                  ORDER BY m.episode NULLS LAST, m.season NULLS LAST LIMIT 1),false))))
          GROUP BY c.title_id,c.library_id,c.lane,c.season_number,ep.number,
                   CASE WHEN t.kind='movie' AND $6 THEN c.edition_key END
         HAVING max(c.mq_score) < min(l.cutoff)",
    )
    .bind(lanes).bind(cutoffs).bind(kind).bind(hash).bind(manager).bind(native)
    .bind(source.and_then(|s|s.section.as_deref()))
    .bind(source.and_then(|s|s.source.as_deref()))
    .bind(source.and_then(|s|s.profile.as_deref()))
    .bind(source.map(|s|s.id.as_str()))
    .fetch_all(db).await?;
    Ok(rows.into_iter().collect())
}

// Only evaluate aired episodes in the library's cached season records. Never
// call a provider from a browse query or infer absence from an incomplete scan.
pub(super) async fn native_episodes(
    state: &AppState,
    db: &mut PgConnection,
    library: &str,
    scope: &mut Scope,
) -> AppResult<HashSet<i64>> {
    type ChoiceRow = (i64, i64, Option<i32>, Option<i32>, bool);
    let choices: Vec<ChoiceRow> = sqlx::query_as(
        "SELECT t.id, t.tmdb_id, m.season, m.episode, m.monitored FROM native_monitoring m
         JOIN titles t ON t.kind=m.kind AND t.tmdb_id=m.tmdb_id
         WHERE m.library_id=$1 AND m.kind='show'
         AND NOT EXISTS (SELECT FROM titles x WHERE x.kind=t.kind AND x.tmdb_id=t.tmdb_id AND x.id<>t.id)",
    ).bind(library).fetch_all(&mut *db).await?;
    let mut targets = HashMap::new();
    for (id, tmdb, season, episode, enabled) in choices {
        let c: &mut Chosen = targets.entry((id, tmdb)).or_default();
        match (season, episode) {
            (None, _) => c.title = Some(enabled),
            (Some(s), None) => {
                c.seasons.insert(s, enabled);
            }
            (Some(s), Some(e)) => {
                c.episodes.insert((s, e), enabled);
            }
        }
    }
    if targets.is_empty() {
        return Ok(HashSet::new());
    }
    let language = state.metadata.records(&state.pool).language;
    let cache: Vec<(String, serde_json::Value)> = sqlx::query_as(
        "SELECT key, jsonb_build_object('season_number',body->'season_number','episodes',(
             SELECT jsonb_agg(jsonb_build_object('episode_number',e->'episode_number','air_date',e->'air_date'))
             FROM jsonb_array_elements(CASE WHEN jsonb_typeof(body->'episodes')='array' THEN body->'episodes' ELSE '[]' END) e))
         FROM metadata_cache WHERE key LIKE '/tv/%/season/%'
         AND body IS NOT NULL AND split_part(key,'/',3)=ANY($1::text[])
         AND split_part(key,'?',2)=$2",
    ).bind(targets.keys().map(|(_,tmdb)|tmdb.to_string()).collect::<Vec<_>>()).bind(records::localized("/tv/0/season/0",&language).split_once('?').map_or("",|(_,query)|query).to_owned()).fetch_all(&mut *db).await?;
    let facts: Vec<(i64, Option<i32>, i64)> = sqlx::query_as(
        "SELECT t.title_id, min(t.listed_episodes)::int, count(*)
         FROM defined_plex_sections d JOIN title_server t ON t.server=d.source AND t.library_id=d.library
         WHERE d.id=$1 GROUP BY t.title_id",
    ).bind(library).fetch_all(&mut *db).await?;
    let files: Vec<(i64, i32, i32)> = sqlx::query_as(
        "SELECT DISTINCT c.title_id,c.season_number,e.number FROM defined_plex_sections d
         JOIN copies c ON c.library_id=d.library AND c.engine=d.source
         CROSS JOIN LATERAL unnest(c.episode_numbers) e(number)
         WHERE d.id=$1 AND c.season_number>=0 AND e.number>0",
    )
    .bind(library)
    .fetch_all(&mut *db)
    .await?;
    let mut held = BTreeMap::<i64, HashSet<(i32, i32)>>::new();
    for (id, s, e) in files {
        held.entry(id).or_default().insert((s, e));
    }
    let incomplete: HashSet<i64> = facts
        .into_iter()
        .filter_map(|(id, total, rows)| {
            (rows != 1
                || total.map(i64::from) != Some(held.get(&id).map_or(0, |set| set.len() as i64)))
            .then_some(id)
        })
        .collect();
    let mut missing = HashSet::new();
    let mut aired = HashMap::<i64, HashSet<(i32, i32)>>::new();
    let now = chrono::Utc::now();
    let targets: HashMap<_, _> = targets
        .into_iter()
        .map(|((id, tmdb), c)| (tmdb, (id, c)))
        .collect();
    for (key, body) in cache {
        let Some(tmdb) = key.split('/').nth(2).and_then(|s| s.parse::<i64>().ok()) else {
            continue;
        };
        let Some((id, c)) = targets.get(&tmdb) else {
            continue;
        };
        if incomplete.contains(id) {
            continue;
        }
        let Some(n) = body["season_number"]
            .as_i64()
            .and_then(|n| i32::try_from(n).ok())
        else {
            continue;
        };
        if key != records::localized(&records::season_path(tmdb, n), &language) {
            continue;
        }
        let Some(season) = records::season_record(tmdb, n, &body) else {
            continue;
        };
        for ep in &season.episodes {
            if ep.number <= 0 || !wanted::aired(ep.air_date.as_deref(), now) {
                continue;
            }
            let pair = (n, ep.number);
            let have = held.get(id).is_some_and(|set| set.contains(&pair));
            if c.episode(n, ep.number) || have {
                aired.entry(*id).or_default().insert(pair);
                if !have {
                    missing.insert(*id);
                }
            }
        }
    }
    for (id, episodes) in aired {
        let have = held
            .get(&id)
            .map_or(0, |files| files.intersection(&episodes).count());
        scope
            .counts
            .insert(id, (have as i32, Some(episodes.len() as i32)));
    }
    // The stored seasons are those somebody opened or a search read. What the catalog counts of
    // the whole show goes first.
    let whole: Vec<(i64, i32, i32)> =
        sqlx::query_as("SELECT title_id, have, episodes FROM own_episodes WHERE title_id=ANY($1)")
            .bind(targets.values().map(|(id, _)| *id).collect::<Vec<_>>())
            .fetch_all(db)
            .await?;
    for (id, have, episodes) in whole {
        if have < episodes {
            missing.insert(id);
        } else {
            missing.remove(&id);
        }
        scope.counts.insert(id, (have, Some(episodes)));
    }
    Ok(missing)
}
