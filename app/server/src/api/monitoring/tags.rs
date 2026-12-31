//! A title's tags (`catalog::tags`): its own, which are changed here, beside those its managers
//! give it. The rules that protect files from replacement go by both.
use super::*;
use crate::catalog::tags;

/// One tag of a title.
#[derive(Debug, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub(super) struct TagOnTitle {
    tag: String,
    /// The manager that gives it, for a tag that is changed there.
    #[serde(skip_serializing_if = "Option::is_none")]
    manager: Option<String>,
    /// Whether the title has it of its own.
    own: bool,
}

/// A tag the policy's protections go by.
#[derive(Debug, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub(super) struct ProtectingTag {
    tag: String,
    /// The protection's name.
    label: String,
}

/// The tags of a title.
#[derive(Debug, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub(super) struct TitleTags {
    tags: Vec<TagOnTitle>,
    /// The tags that protect a title's files from replacement.
    protecting: Vec<ProtectingTag>,
}

#[derive(Debug, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(super) struct OwnTags {
    /// The title's own tags from now on, at most 20 of at most 40 characters.
    tags: Vec<String>,
}

/// The catalog's title with this TMDB id; none when two of them have it.
async fn held(conn: &mut sqlx::PgConnection, kind: TitleKind, tmdb: i64) -> AppResult<Option<i64>> {
    match store::titles_by_tmdb(conn, kind.as_str(), tmdb)
        .await?
        .as_slice()
    {
        [id] => Ok(Some(*id)),
        [] => Err(AppError::not_found("This title is not in the library.")),
        _ => Ok(None),
    }
}

fn two_titles() -> Response {
    conflict_of("Two titles share this TMDB ID", CORRECT_MATCH)
}

async fn answer(s: &AppState, conn: &mut sqlx::PgConnection, id: i64) -> AppResult<Response> {
    let active = s.policy.current();
    let mut protecting: Vec<ProtectingTag> = Vec::new();
    for p in &active.policy.protections {
        for tag in &p.tags {
            let tag = tag.trim().to_lowercase();
            if !tag.is_empty() && !protecting.iter().any(|x| x.tag == tag) {
                protecting.push(ProtectingTag {
                    tag,
                    label: p.label.clone(),
                });
            }
        }
    }
    let tags = tags::listed(conn, id)
        .await?
        .into_iter()
        .map(|t| TagOnTitle {
            tag: t.tag,
            manager: t.manager,
            own: t.own,
        })
        .collect();
    Ok((
        [(header::CACHE_CONTROL, "private, no-store")],
        Json(TitleTags { tags, protecting }),
    )
        .into_response())
}

/// The tags of a title, and the tags that protect files from replacement.
#[utoipa::path(get, path = "/api/v1/titles/{id}/tags", tag = "acquire",
    params(("id" = String, Path, description = "movie or show and TMDB ID")),
    responses((status = 200, body = TitleTags),
        (status = 401, body = ProblemDoc),
        (status = 403, body = ProblemDoc),
        (status = 404, description = "The library does not hold the title", body = ProblemDoc),
        (status = 409, description = "Two titles of the library have this TMDB ID", body = ProblemDoc)))]
pub(super) async fn title_tags_get(
    State(s): State<AppState>,
    ApiPath(id): ApiPath<String>,
) -> AppResult<Response> {
    let (kind, tmdb) = title_of(&id)?;
    let mut conn = s.pool.acquire().await?;
    let Some(title) = held(&mut conn, kind, tmdb).await? else {
        return Ok(two_titles());
    };
    answer(&s, &mut conn, title).await
}

/// Give a title these tags of its own, in place of the ones it has. A manager's tags stay as the
/// manager has them. The title's files are assessed again with the new tags. The same request
/// again writes and journals nothing.
#[utoipa::path(put, path = "/api/v1/titles/{id}/tags", tag = "acquire",
    params(("id" = String, Path, description = "movie or show and TMDB ID")),
    request_body = OwnTags,
    responses((status = 200, body = TitleTags),
        (status = 400, description = "Too many tags, or one that is too long", body = ProblemDoc),
        (status = 401, body = ProblemDoc),
        (status = 403, body = ProblemDoc),
        (status = 404, description = "The library does not hold the title", body = ProblemDoc),
        (status = 409, description = "Two titles of the library have this TMDB ID", body = ProblemDoc)))]
pub(super) async fn title_tags_put(
    State(s): State<AppState>,
    Extension(caller): Extension<Caller>,
    ApiPath(id): ApiPath<String>,
    ApiJson(body): ApiJson<OwnTags>,
) -> AppResult<Response> {
    let (kind, tmdb) = title_of(&id)?;
    let own = tags::clean(&body.tags).map_err(AppError::bad_request)?;
    let actor = caller.actor();
    let mut tx = s.journal.begin(&s.pool).await?;
    let Some(title) = held(tx.conn(), kind, tmdb).await? else {
        return Ok(two_titles());
    };
    let before = tags::set(tx.conn(), title, &own, &actor).await?;
    if let Some(before) = &before {
        let name = store::title_name(tx.conn(), title).await?;
        tx.append_one(event(
            "title_tags_changed",
            "title",
            title.to_string(),
            &actor,
            json!({
                "title_id": title,
                "kind": kind.as_str(),
                "tmdb_id": tmdb,
                "title": name,
                "before": before,
                "after": own,
            }),
        ))
        .await?;
    }
    tx.commit().await?;
    if before.is_some() {
        crate::api::profiles::reassess_later(&s, None);
    }
    let mut conn = s.pool.acquire().await?;
    answer(&s, &mut conn, title).await
}
