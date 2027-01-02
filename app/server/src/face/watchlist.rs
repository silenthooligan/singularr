//! Check a consenting viewer's Plex Watchlist during their verified sign-in.
//! Keep the server token out of storage, background work and logs. A partial
//! list never establishes a baseline or submits a request.
use super::routes::FaceState;
use crate::catalog::model::TitleKind;
use crate::requests::store::{
    IntentWrite, Submitted,
    watchlists::{self, Preference},
};
use serde_json::Value;
const LIST: &str =
    "/library/sections/watchlist/all?X-Plex-Container-Start=0&X-Plex-Container-Size=500";

pub(super) enum Snapshot {
    Baseline(Vec<String>),
    Changes(Vec<(String, TitleKind, i64)>, bool),
}

fn entries(v: &Value, p: &Preference) -> Option<Vec<(String, TitleKind)>> {
    let c = &v["MediaContainer"];
    let total = c["totalSize"].as_u64()?;
    let rows = c["Metadata"]
        .as_array()
        .or_else(|| c["Video"].as_array())
        .map(Vec::as_slice)
        .unwrap_or_default();
    if total > 500
        || total != rows.len() as u64
        || (c.get("offset").is_some() && c["offset"].as_u64() != Some(0))
        || (c.get("size").is_some() && c["size"].as_u64() != Some(total))
    {
        return None;
    }
    let mut unique = std::collections::HashSet::new();
    let mut result = Vec::new();
    for item in rows {
        let kind = match item["type"].as_str()? {
            "movie" if p.follow_movies => TitleKind::Movie,
            "show" if p.follow_shows => TitleKind::Show,
            _ => continue,
        };
        let key = item["ratingKey"].as_str()?;
        if key.is_empty()
            || key.len() > 64
            || !key
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-'))
        {
            return None;
        }
        let id = format!("{}:{key}", kind.as_str());
        if !unique.insert(id.clone()) {
            return None;
        }
        if !p.seen.contains(&id) {
            result.push((id, kind));
        }
    }
    if p.baseline && result.len() > 1 {
        let start = p.scan_offset.unsigned_abs() as usize % result.len();
        result.rotate_left(start);
    }
    Some(result)
}

fn identity(v: &Value, key: &str, kind: TitleKind) -> Option<i64> {
    let [record] = v["MediaContainer"]["Metadata"].as_array()?.as_slice() else {
        return None;
    };
    if record["ratingKey"] != key || record["type"] != kind.as_str() {
        return None;
    }
    let mut ids = record["Guid"]
        .as_array()?
        .iter()
        .filter_map(|g| g["id"].as_str()?.strip_prefix("tmdb://"));
    let id = ids.next()?.parse::<i64>().ok().filter(|n| *n > 0)?;
    ids.next().is_none().then_some(id)
}

pub(super) async fn read(
    state: &FaceState,
    client: &str,
    token: &str,
    p: &Preference,
) -> Option<Snapshot> {
    let deadline = tokio::time::Instant::now() + std::time::Duration::from_millis(3500);
    let raw = state.plex.watchlist_read(client, token, LIST).await.ok()?;
    let entries = entries(&raw, p)?;
    if !p.baseline {
        return Some(Snapshot::Baseline(
            entries.into_iter().map(|(id, _)| id).collect(),
        ));
    }
    let mut ready = Vec::new();
    let mut paused = entries.len() > 5;
    // Give each lookup the full remaining budget. A stalled provider reply
    // must not consume a later item's slot or discard successful results.
    let checks = entries.into_iter().take(5).map(|(key, kind)| async move {
        let (_, rating) = key.split_once(':')?;
        let meta = tokio::time::timeout_at(
            deadline,
            state
                .plex
                .watchlist_read(client, token, &format!("/library/metadata/{rating}")),
        )
        .await;
        let id = identity(&meta.ok()?.ok()?, rating, kind)?;
        Some((key, kind, id))
    });
    for result in futures::future::join_all(checks).await {
        if let Some(item) = result {
            ready.push(item);
        } else {
            paused = true;
        }
    }
    Some(Snapshot::Changes(ready, paused))
}

async fn pick(
    state: &FaceState,
    token: &str,
    revision: i64,
    key: String,
    kind: TitleKind,
    id: i64,
) -> Option<()> {
    let t = state.tmdb().details(kind, id).await.ok()??;
    if t.kind != kind || t.tmdb_id != id {
        return None;
    }
    let counts: Vec<_> = t
        .seasons
        .iter()
        .filter(|s| s.number > 0 && s.episodes > 0)
        .map(|s| (s.number, s.episodes))
        .collect();
    if kind == TitleKind::Show && counts.is_empty() {
        return None;
    }
    let w = IntentWrite {
        episode_tmdb_id: None,
        episode_tvdb_id: None,
        kind: kind.as_str(),
        tmdb_id: id,
        seasons: &[],
        episode_number: None,
        title: Some(&t.title),
        year: t.year,
    };
    let result = watchlists::submit(
        &state.pool,
        token,
        revision,
        "claim",
        &[key],
        Some((&w, &counts)),
    )
    .await
    .ok()?;
    (result == Submitted::Recorded).then_some(())
}

pub(super) async fn apply(
    state: FaceState,
    token: String,
    revision: i64,
    snapshot: Option<Snapshot>,
) {
    let command = match snapshot {
        None => "incomplete",
        Some(Snapshot::Baseline(items)) => {
            let _ =
                watchlists::submit(&state.pool, &token, revision, "baseline", &items, None).await;
            return;
        }
        Some(Snapshot::Changes(items, mut paused)) => {
            for (key, kind, id) in items {
                if pick(&state, &token, revision, key, kind, id)
                    .await
                    .is_none()
                {
                    paused = true;
                }
            }
            if paused { "paused" } else { "checked" }
        }
    };
    let _ = watchlists::submit(&state.pool, &token, revision, command, &[], None).await;
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn watchlist_needs_a_complete_list_and_only_follows_authorized_kinds() {
        let p = Preference {
            revision: 1,
            movies: true,
            shows: true,
            follow_movies: true,
            follow_shows: false,
            baseline: true,
            seen: vec!["movie:old".into()],
            scan_offset: 0,
            checked_at: None,
            last_result: None,
        };
        let six = json!({"MediaContainer":{"totalSize":6,"Metadata":(0..6).map(|n|json!({"type":"movie","ratingKey":n.to_string()})).collect::<Vec<_>>()}});
        let mut p = p;
        assert_eq!(entries(&six, &p).unwrap()[0].0, "movie:0");
        let two = json!({"MediaContainer":{"totalSize":2,"Metadata":[
            {"type":"movie","ratingKey":"slow"},{"type":"movie","ratingKey":"ready"}]}});
        p.scan_offset = 1;
        assert_eq!(entries(&two, &p).unwrap()[0].0, "movie:ready");
        p.scan_offset = 5;
        assert_eq!(entries(&six, &p).unwrap()[0].0, "movie:5");
        let mut v = json!({"MediaContainer":{"totalSize":3,"size":3,"offset":0,"Video":[
            {"type":"show","ratingKey":"show1"},{"type":"movie","ratingKey":"old"},{"type":"movie","ratingKey":"new"}
        ]}});
        let items = entries(&v, &p).unwrap();
        assert_eq!(items.len(), 1);
        assert_eq!(items[0].0, "movie:new");
        for (key, val) in [
            ("totalSize", json!(4)),
            ("size", json!(1)),
            ("offset", json!(-1)),
            ("offset", json!(1)),
        ] {
            let mut broken = v.clone();
            broken["MediaContainer"][key] = val;
            assert!(entries(&broken, &p).is_none());
        }
        for key in ["old", "../key", "a?b", ""] {
            v["MediaContainer"]["Video"][2]["ratingKey"] = json!(key);
            assert!(entries(&v, &p).is_none());
        }
    }

    #[test]
    fn watchlist_metadata_must_identify_one_matching_title() {
        let mut v = json!({"MediaContainer":{"Metadata":[{"type":"show","ratingKey":"abc","Guid":[{"id":"tmdb://17"}]}]}});
        assert_eq!(identity(&v, "abc", TitleKind::Show), Some(17));
        assert_eq!(identity(&v, "other", TitleKind::Show), None);
        assert_eq!(identity(&v, "abc", TitleKind::Movie), None);
        v["MediaContainer"]["Metadata"][0]["Guid"] = json!([{"id":"tmdb://17"},{"id":"tmdb://18"}]);
        assert_eq!(identity(&v, "abc", TitleKind::Show), None);
    }
}
