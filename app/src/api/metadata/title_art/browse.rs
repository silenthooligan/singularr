//! Owner poster placeholders on the current page. The cache of page rows
//! is shared, so no caller-specific fields may be stored there.
use super::*;
use std::collections::HashMap;

async fn current(
    state: &AppState,
    kind: TitleKind,
    language: &str,
    ids: &[i64],
) -> HashMap<i64, String> {
    let keys: Vec<_> = ids
        .iter()
        .map(|&id| localized(&title_path(kind, id), language))
        .collect();
    // Project only the fields that identify the localized title and its
    // poster. Preserve the distinction between absent and null media type.
    let records = sqlx::query_as::<_,(i64,Value)>(
        "SELECT page.id, jsonb_build_object(
            'id',c.body->'id','title',c.body->'title','name',c.body->'name',
            'poster_path',c.body->'poster_path')
            || CASE WHEN c.body ? 'media_type' THEN jsonb_build_object('media_type',c.body->'media_type')
                    ELSE '{}'::jsonb END
         FROM unnest($1::bigint[],$2::text[]) page(id,key)
         JOIN metadata_cache c ON c.key=page.key"
    ).bind(ids).bind(keys).fetch_all(&state.pool).await.unwrap_or_default();
    records
        .into_iter()
        .filter_map(|(id, raw)| {
            if !matches_title(&raw, kind, id) {
                return None;
            }
            Some((id, reference(&raw, "poster")?.revision()))
        })
        .collect()
}

pub(in crate::api) async fn posters(
    state: &AppState,
    caller: &Caller,
    kind: TitleKind,
    columns: &mut Vec<String>,
    rows: &mut [Vec<Value>],
) {
    if rows.is_empty()
        || rows.len() > 250
        || crate::api::gates::decide(
            caller,
            "get",
            Some("/metadata/titles/{kind}/{tmdb}/artwork/{role}/{revision}"),
        )
        .is_err()
    {
        return;
    }
    let index = |name: &str| columns.iter().position(|key| key == name);
    let (Some(id), Some(poster)) = (index("id"), index("poster")) else {
        return;
    };
    let prefix = format!("{}-", kind.as_str());
    let candidates: Vec<_> = rows
        .iter()
        .enumerate()
        .filter_map(|(position, row)| {
            let tmdb = row
                .get(id)?
                .as_str()?
                .strip_prefix(&prefix)?
                .parse::<i64>()
                .ok()?;
            let revision =
                Reference::recorded(Kind::Poster, row.get(poster)?.as_str()?)?.revision();
            (tmdb > 0).then_some((position, tmdb, revision))
        })
        .collect();
    if candidates.is_empty() {
        return;
    }
    let language = state.metadata.locale.get().language.clone();
    let ids: Vec<_> = candidates.iter().map(|(_, tmdb, _)| *tmdb).collect();
    let active = current(state, kind, &language, &ids).await;
    let revisions: Vec<_> = candidates
        .iter()
        .filter(|(_, tmdb, r)| active.get(tmdb) == Some(r))
        .map(|(_, _, r)| r.clone())
        .collect();
    let data = Path::new(&state.config.geoip.data_dir);
    let hashes =
        crate::metadata::artwork::references::placeholders(&state.pool, data, &revisions).await;
    if hashes.is_empty() {
        return;
    }
    let latest = current(state, kind, &language, &ids).await;
    if state.metadata.locale.get().language != language {
        return;
    }
    let mut found = vec![Value::Null; rows.len()];
    for (position, tmdb, r) in candidates {
        if active.get(&tmdb) != Some(&r) || latest.get(&tmdb) != Some(&r) {
            continue;
        }
        if let Some(hash) = hashes.get(&r) {
            rows[position][poster] = Value::String(format!(
                "/api/v1/metadata/titles/{}/{tmdb}/artwork/poster/{r}",
                kind.as_str()
            ));
            found[position] = Value::String(hash.clone());
        }
    }
    if found.iter().any(Value::is_string) {
        columns.push("posterHash".to_owned());
        for (row, hash) in rows.iter_mut().zip(found) {
            row.push(hash);
        }
    }
}
