use super::{
    AppError, AppResult, ComparisonQuery, PgConnection, Runtime, Serialize, ToSchema, items,
};
use crate::{
    acquire::{explanation, native, service::releases_key, wanted},
    catalog::store,
    policy::ActivePolicy,
};
use singularr_core::{
    decision::{self, Holding, Judge, Offer, Profile, Wanted},
    policy,
};

#[derive(Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub(super) struct ScoreComparison {
    copy_id: i64,
    manager_score: Option<i32>,
    manager_formats: Vec<ManagerFormat>,
    held_points: Vec<HeldPoint>,
    search_age_seconds: Option<u64>,
    manager_offers: Vec<ManagerOffer>,
    native: explanation::DecisionAssessment,
}

#[derive(Serialize, ToSchema)]
struct ManagerFormat {
    name: String,
    bindings: Vec<String>,
}

#[derive(Serialize, ToSchema)]
struct HeldPoint {
    rule: String,
    label: String,
    points: i32,
    why: String,
}

#[derive(Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
struct ManagerOffer {
    score: Option<i32>,
    approved: bool,
    temporary: bool,
    reasons: Vec<String>,
    formats: Vec<ManagerFormat>,
}

// Compare only an explicitly selected manager copy. The policy applies to
// this sample; it does not change the profile assigned to the destination.
pub(super) async fn compare(
    conn: &mut PgConnection,
    s: &impl Runtime,
    active: &ActivePolicy,
    q: &ComparisonQuery,
    title: &items::ComparisonTitle,
    native_profile: Option<&str>,
) -> AppResult<Option<ScoreComparison>> {
    let Some(copy_id) = q.copy_id else {
        return Ok(None);
    };
    let bad =
        || AppError::bad_request("Select one file from the chosen manager and exact title scope.");
    let row = store::copy_in(conn, copy_id).await?.ok_or_else(bad)?;
    let episode = q.season.zip(q.episode);
    if row.title_id != title.id
        || row.engine != q.manager
        || row.library_id != q.library
        || title.manager_ids.as_slice() != [row.engine_title_id]
        || row.season_number != q.season
        || row.kind == "show"
            && q.episode
                .is_none_or(|e| row.episode_numbers.as_slice() != [e])
    {
        return Err(bad());
    }
    let lane = match native_profile {
        Some(id) => active.policy.lane(id),
        None => title
            .profile
            .as_deref()
            .and_then(|p| items::binding(&active.policy, &q.manager, p)),
    };
    let Some(lane) = lane else { return Ok(None) };
    if title.group == "duplicate" || title.tmdb_id.is_none_or(|id| id <= 0) {
        return Ok(None);
    }
    let editions = crate::policy::load_editions(&s.config().editions_path)
        .map_err(|_| AppError::bad_request("Check the edition rules before comparing files."))?
        .0;
    let manager_score = row.arr_score;
    let formats = |names: Vec<String>| {
        names
            .into_iter()
            .map(|name| ManagerFormat {
                bindings: active
                    .policy
                    .traits_for_arr_format(&q.manager, &name)
                    .iter()
                    .map(|t| t.id.clone())
                    .collect(),
                name,
            })
            .collect()
    };
    let manager_formats = formats(row.arr_custom_formats.clone());
    let remote = row.engine_title_id;
    let file = wanted::held_file(row, &editions.list, &title.tags);
    if episode.is_none() && decision::cuts_named(&editions.list, &file.edition).len() > 1 {
        return Ok(None);
    }
    let namesake_years = sqlx::query_scalar(
        "SELECT year FROM titles WHERE id<>$1 AND lower(title)=lower($2) AND kind=$3",
    )
    .bind(title.id)
    .bind(&title.title)
    .bind(if episode.is_some() { "show" } else { "movie" })
    .fetch_all(&mut *conn)
    .await?;
    let wanted = Wanted {
        season: None,
        title: title.title.clone(),
        year: title.year,
        tmdb: title.tmdb_id,
        tvdb: title.tvdb_id,
        imdb: title
            .imdb_id
            .as_deref()
            .and_then(|v| v.trim_start_matches("tt").parse().ok()),
        namesake_years,
        known: None,
        episode,
        edition: episode.is_none().then(|| file.edition.key.clone()),
        language: title.original_language.clone(),
        tags: title.tags.clone(),
    };
    let verdict = policy::evaluate(&active.policy, lane, &file.parsed, &file.ctx);
    let held_points = verdict
        .trace
        .into_iter()
        .map(|p| HeldPoint {
            rule: p.trait_id,
            label: p.label,
            points: p.points,
            why: p.why,
        })
        .collect();
    let holding = Holding::Files(vec![file]);
    let judge = Judge {
        wanted: &wanted,
        policy: &active.policy,
        policy_hash: &active.hash,
        lane,
        editions: &editions.list,
        holding: &holding,
    };
    let mut results = native::Results::default();
    let mut manager_offers = Vec::new();
    let search = |copy| {
        s.engines().searches.sample(
            &releases_key(title.id, &q.manager, remote, copy),
            (q.season, q.episode),
        )
    };
    let sample = search(copy_id).or_else(|| search(0));
    let search_age_seconds = sample.as_ref().map(|(age, _)| *age);
    if let Some((_, releases)) = sample {
        for r in releases {
            let offer = Offer {
                name: r.name,
                size: r.size.and_then(|n| n.try_into().ok()),
                flags: r.indexer_flags,
                seeders: r.seeders.and_then(|n| n.try_into().ok()),
                source: r.indexer.unwrap_or_else(|| "Manager search".into()),
                priority: 1,
                ..Offer::default()
            };
            let manager = ManagerOffer {
                score: r.score,
                approved: r.approved,
                temporary: r.temporarily_rejected,
                reasons: r.rejections,
                formats: formats(r.formats),
            };
            // Never forward transport ids, links, raw offers or unsafe rejection details.
            if !explanation::safe(&serde_json::json!([&manager, &offer])) {
                continue;
            }
            manager_offers.push(manager);
            results.offers.push(native::Found {
                source: offer.source.clone(),
                automatic: true,
                connector: String::new(),
                indexer: 0,
                release: String::new(),
                protocol: None,
                candidate: decision::assess(&judge, &offer),
            });
        }
    }
    decision::settle(results.offers.iter_mut().map(|f| &mut f.candidate));
    let decision = native::decide(
        &results,
        Some(Profile {
            lane,
            policy: &active.hash,
        }),
        &holding,
        1,
        1,
    );
    let preview = ScoreComparison {
        copy_id,
        manager_score,
        manager_formats,
        held_points,
        search_age_seconds,
        manager_offers,
        native: explanation::assessment(&judge, &results, decision),
    };
    Ok(explanation::safe(&serde_json::json!(&preview)).then_some(preview))
}
