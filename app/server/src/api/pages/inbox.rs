//! Request history with typed row keys for synced requests, receipts and owner actions.
mod connected;
use super::model::{InboxCount, InboxEpisode, InboxNative, InboxWindow, RequestsPage};
use super::requests;
use crate::api::state::AppState;
use crate::core::error::{AppError, AppResult};
use crate::lifecycle::store::title_stages;
use crate::requests::store::inbox_rows;
use serde::Deserialize;
use utoipa::IntoParams;

#[derive(Default, Deserialize, IntoParams)]
#[into_params(parameter_in = Query)]
pub(super) struct InboxQuery {
    /// window for paged history, inbox for the legacy list, people for requester summaries, or omit for the combined legacy response.
    pub(super) view: Option<String>,
    /// Optional requester ID in the people or window view.
    pub(super) person: Option<String>,
    /// All words must match the title, requester, scope, status or quality target.
    q: Option<String>,
    /// all, waiting, attention, moving, available, declined or withdrawn.
    /// Attention includes failed deliveries, stalled work and missing files.
    status: Option<String>,
    movie_page: Option<u32>,
    show_page: Option<u32>,
    /// Zero hides the movie rows while keeping their totals. Maximum 250.
    movie_size: Option<u16>,
    /// Zero hides the show rows while keeping their totals. Maximum 250.
    show_size: Option<u16>,
    /// Column and direction, for example title:asc or at:desc.
    movie_sort: Option<String>,
    show_sort: Option<String>,
    /// Include a synced r-ID or an owner-visible connected-ID outside the window.
    focus: Option<String>,
    /// Limit the owner's window to Connected requests. Cannot be combined with focus.
    connected: Option<bool>,
    /// Include Native requests in the same counts, ordering and pages. Owner only.
    native: Option<bool>,
}

fn sorting(raw: Option<&str>, kind: &str) -> AppResult<(String, bool)> {
    let (column, direction) = raw
        .unwrap_or("at:desc")
        .split_once(':')
        .ok_or_else(|| AppError::bad_request("Choose a sort column and direction"))?;
    let direction = match direction {
        "asc" => "ASC",
        "desc" => "DESC",
        _ => return Err(AppError::bad_request("Invalid sort direction")),
    };
    let expr = match column {
        "title" => "lower(i.title)",
        "by" => "lower(i.person)",
        "at" => "i.at",
        "target" => "i.target",
        "status" => {
            "array_position(ARRAY['requested','pending','attention','failed','missing','approved','searching','downloading','importing','awaitingPlex','processing','partial','available','declined','withdrawn'],i.status)"
        }
        "what" if kind == "show" => "CASE WHEN i.episode IS NOT NULL THEN 1 ELSE library.asked END",
        "progress" if kind == "show" => {
            "CASE WHEN i.episode IS NOT NULL THEN (i.status='available')::int ELSE library.held::numeric/nullif(library.asked,0) END"
        }
        _ => return Err(AppError::bad_request("Invalid request sort column")),
    };
    // These identifiers and expressions are selected exclusively from literals above.
    Ok((
        format!("{expr} {direction} NULLS LAST"),
        matches!(column, "what" | "progress"),
    ))
}

pub(super) fn number(id: &str, prefix: &str) -> AppResult<i64> {
    id.strip_prefix(prefix)
        .and_then(|s| s.parse::<i64>().ok())
        .filter(|n| *n > 0)
        .ok_or_else(|| AppError::bad_request("Invalid request or requester ID"))
}

pub(super) async fn page(state: &AppState, owner: bool, q: InboxQuery) -> AppResult<RequestsPage> {
    let status = q.status.as_deref().unwrap_or("all");
    let movie_size = q.movie_size.unwrap_or(10);
    let show_size = q.show_size.unwrap_or(10);
    let words: Vec<_> =
        q.q.as_deref()
            .unwrap_or("")
            .split_whitespace()
            .map(str::to_lowercase)
            .collect();
    if !matches!(
        status,
        "all" | "waiting" | "attention" | "moving" | "available" | "declined" | "withdrawn"
    ) || movie_size > 250
        || show_size > 250
        || q.movie_page == Some(0)
        || q.show_page == Some(0)
        || words.len() > 64
        || q.q.as_deref().unwrap_or("").len() > 1024
    {
        return Err(AppError::bad_request("Invalid inbox filter or page size"));
    }
    let connected_only = q.connected.unwrap_or(false);
    if connected_only && (!owner || q.focus.is_some()) {
        return Err(AppError::bad_request("Invalid Connected request filter"));
    }
    let native_window = q.native.unwrap_or(false);
    if native_window && (!owner || connected_only) {
        return Err(AppError::bad_request("Invalid Native request filter"));
    }
    let show_manager =
        state.config.integrations.iter().any(|i| {
            i.kind == crate::core::config::IntegrationType::Sonarr && i.configured_manager()
        });
    let person = q.person.as_deref().map(|s| number(s, "u-")).transpose()?;
    let (focus, receipt_focus) = match q.focus.as_deref() {
        Some(id) if owner && id.starts_with("connected-") => {
            (None, Some(number(id, "connected-")?))
        }
        Some(id) => (Some(number(id, "r-")?), None),
        None => (None, None),
    };
    let (movies, _) = sorting(q.movie_sort.as_deref(), "movie")?;
    let (shows, seasons) = sorting(q.show_sort.as_deref(), "show")?;
    let sql = include_str!("../../requests/inbox.sql")
        .replace(
            "/*CONNECTED*/",
            include_str!("../../requests/connected/inbox.sql"),
        )
        .replace("/*MOVIE_SORT*/", &movies)
        .replace("/*SHOW_SORT*/", &shows)
        .replace("/*SEASON_SORT*/", if seasons { "true" } else { "false" });
    let mut stuck = Vec::new();
    let mut importing = Vec::new();
    let mut downloading = Vec::new();
    for m in title_stages(&state.pool).await? {
        if m.stuck {
            stuck.push(m.title_id);
        }
        if m.importing {
            importing.push(m.title_id);
        }
        if m.downloading {
            downloading.push(m.title_id);
        }
    }
    type Group = (
        String,
        String,
        i64,
        i64,
        Vec<String>,
        sqlx::types::Json<Vec<connected::Receipt>>,
    );
    let groups = sqlx::query_as::<_, Group>(sqlx::AssertSqlSafe(sql))
        .bind(owner)
        .bind(stuck)
        .bind(importing)
        .bind(downloading)
        .bind(person)
        .bind(words)
        .bind(status)
        .bind(i32::from(movie_size))
        .bind(i64::from(q.movie_page.unwrap_or(1)))
        .bind(i32::from(show_size))
        .bind(i64::from(q.show_page.unwrap_or(1)))
        .bind(receipt_focus)
        .bind(focus)
        .bind(connected_only)
        .bind(native_window)
        .fetch_all(&state.pool)
        .await?;
    let mut counts = Vec::new();
    let mut keys = Vec::new();
    let mut receipts = std::collections::BTreeMap::new();
    let mut focused_receipt = false;
    for (kind, bucket, overall, matched, ids, items) in groups {
        receipts.extend(items.0.into_iter().map(|r| (r.id, r)));
        if bucket == "focus" {
            focused_receipt = true;
        } else if bucket == "page" {
            keys.extend(ids);
        } else {
            counts.push(InboxCount {
                kind,
                bucket,
                overall,
                matched,
            });
        }
    }
    // The groups come in no order of their own.
    counts.sort_by(|a, b| (&a.kind, &a.bucket).cmp(&(&b.kind, &b.bucket)));
    let ids_for = |prefix: &str| -> Vec<i64> {
        keys.iter()
            .filter_map(|key| key.strip_prefix(prefix)?.parse().ok())
            .collect()
    };
    let mut synced = ids_for("r-");
    if let Some(id) = focus
        && !focused_receipt
        && !synced.contains(&id)
    {
        synced.push(id);
    }
    let native = if native_window {
        let ids = ids_for("native-");
        Some(if ids.is_empty() {
            Vec::new()
        } else {
            sqlx::query_as::<_, InboxNative>(
                "SELECT i.id,i.kind,i.tmdb_id,i.title,i.year,i.seasons,i.episode_number,i.is_4k,
                        coalesce(d.definition->'choices'->>'displayName',r.library_id,i.target_library) AS destination,
                        (n.status='requested' AND i.target_revision IS NULL AND EXISTS (
                            SELECT FROM defined_libraries candidate WHERE NOT candidate.archived AND
                            candidate.definition->>'kind'=i.kind AND candidate.definition->'choices'->>'mode'='native'
                            OFFSET 1)) AS choose_library,
                        i.display_name AS requested_by,i.created_at AS asked_at,i.state,
                        n.status AS native_state,n.reason AS native_reason,n.seasons AS native_seasons,
                        r.approved_edition AS native_edition,i.preferred_edition,
                        EXISTS(SELECT FROM request_withdrawals w WHERE w.intent_id=i.id) AS withdrawn,
                        ($2 AND NOT EXISTS(SELECT FROM request_withdrawals w WHERE w.intent_id=i.id) AND i.target_revision IS NULL AND n.status='requested' AND i.kind='show' AND i.episode_number IS NOT NULL
                            AND EXISTS (SELECT FROM episode_fulfillment_facts f WHERE f.id=i.id AND f.state='requested'))
                            AS manager_choice,
                        CASE WHEN i.outcome #>> '{gate,result}' = 'trim'
                             THEN i.outcome #>> '{gate,reason}' END AS trimmed
                 FROM request_intents i JOIN native_request_states n ON n.id=i.id
                 LEFT JOIN native_requests r ON r.intent_id=i.id
                 LEFT JOIN defined_libraries d ON d.id=coalesce(r.library_id,i.target_library) WHERE i.id=ANY($1)"
            ).bind(ids).bind(show_manager).fetch_all(&state.pool).await?
        })
    } else {
        None
    };
    let episodes = ids_for("episode-");
    let episodes = if episodes.is_empty() {
        Vec::new()
    } else {
        sqlx::query_as::<_, InboxEpisode>(
            "SELECT i.id,i.kind,i.tmdb_id,i.title,i.year,i.seasons,i.episode_number,
            i.display_name AS requested_by,i.created_at AS asked_at,f.state FROM request_intents i
            JOIN episode_fulfillment_facts f ON f.id=i.id WHERE i.id=ANY($1)",
        )
        .bind(episodes)
        .fetch_all(&state.pool)
        .await?
    };
    let rows = inbox_rows(&state.pool, &synced).await?;
    let mut answer = requests::enrich(state, rows, Vec::new(), true).await?;
    answer
        .requests
        .extend(receipts.into_values().map(connected::Receipt::item));
    answer.window = Some(InboxWindow {
        counts,
        native,
        order: keys,
        episodes,
    });
    Ok(answer)
}
