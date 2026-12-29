//! What one title has of its own in a Native library: a quality profile in place of the library's,
//! and the folder its new title folder is made in. Kept beside the choices (0144) and used by every
//! search, grab and import of the title in that library. Nothing is searched or moved by it: the
//! library's schedule reads the title again.
use super::*;
use crate::api::library_configuration::native_lanes;
use crate::import::destination_path;

#[derive(Debug, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(super) struct TitleProfile {
    /// The Native library's id.
    library: String,
    /// The title's own quality profile, by its id; null follows the library.
    #[serde(default)]
    profile: Option<String>,
    /// One of the library's folders, as its path, for the title's new folder; null takes the first
    /// with room. The owner's choice alone: a key leaves it out and it stays as it is.
    #[serde(default)]
    folder: Option<String>,
}

/// The quality profiles a title of a kind can have of its own.
pub(super) fn choices(s: &AppState, kind: TitleKind) -> Vec<ProfileChoice> {
    native_lanes(s, kind)
        .into_iter()
        .map(|(id, label)| ProfileChoice { id, label })
        .collect()
}

/// Give a title a quality profile, or a folder, of its own in one Native library, or let it follow
/// the library again. Every later search, grab and import of the title there uses it; its files stay
/// where they are. The same request again writes and journals nothing.
#[utoipa::path(put, path = "/api/v1/titles/{id}/profile", tag = "acquire",
    params(("id" = String, Path, description = "movie or show and TMDB ID")),
    request_body = TitleProfile,
    responses((status = 200, description = "The library's choices and states now", body = TitleMonitoring),
        (status = 400, description = "No such quality profile, or no folder of the library", body = ProblemDoc),
        (status = 401, body = ProblemDoc),
        (status = 403, description = "A key without the change, or one that names a folder", body = ProblemDoc),
        (status = 404, description = "No such library", body = ProblemDoc),
        (status = 409, description = "The library is archived, of another kind or not Native", body = ProblemDoc)))]
pub(super) async fn title_profile_put(
    State(s): State<AppState>,
    Extension(caller): Extension<Caller>,
    ApiPath(id): ApiPath<String>,
    ApiJson(body): ApiJson<TitleProfile>,
) -> AppResult<Response> {
    let (kind, tmdb) = title_of(&id)?;
    let by_owner = owner(&caller);
    if body.folder.is_some() && !by_owner {
        return Err(AppError::Forbidden(
            "A title's folder is the owner's choice alone.".into(),
        ));
    }
    let lanes = native_lanes(&s, kind);
    let label = |id: &Option<String>| {
        let id = id.as_ref()?;
        Some(
            lanes
                .iter()
                .find(|(lane, _)| lane == id)
                .map_or(id.clone(), |(_, label)| label.clone()),
        )
    };
    if let Some(profile) = &body.profile
        && !lanes.iter().any(|(id, _)| id == profile)
    {
        return Err(AppError::bad_request(
            "Choose an available quality profile for this title.",
        ));
    }
    // Read before the journal is held, as a change reads them. Nothing is written from either.
    let record = match s.metadata.records(&s.pool).title(kind, tmdb).await {
        Ok(record) => Some(record),
        Err(error) => {
            tracing::debug!(%error, tmdb, "title record unread for its profile");
            None
        }
    };
    let editions = edition_list(&s).ok();
    let actor = caller.actor();
    let mut tx = s.journal.begin(&s.pool).await?;
    let library = store::library_for_change(tx.conn(), &body.library)
        .await?
        .ok_or_else(|| AppError::not_found("This library does not exist."))?;
    if let Some(problem) = refused(&library, kind, Asks::Change) {
        return Ok(problem);
    }
    let before = own::of(tx.conn(), &library.id, kind.as_str(), &[tmdb])
        .await?
        .pop()
        .unwrap_or(Own {
            tmdb,
            ..Own::default()
        });
    let mut after = Own {
        tmdb,
        profile: body.profile,
        ..Own::default()
    };
    if let Some(folder) = &body.folder {
        let chosen = library
            .definition
            .destinations
            .iter()
            .find(|d| destination_path(d) == *folder)
            .ok_or_else(|| AppError::bad_request("Choose one of the library's folders."))?;
        after.root = Some(chosen.root.clone());
        after.relative = Some(chosen.relative.clone());
    } else if !by_owner {
        after.root.clone_from(&before.root);
        after.relative.clone_from(&before.relative);
    }
    let changed = own::set(
        tx.conn(),
        &library.id,
        kind.as_str(),
        std::slice::from_ref(&after),
        &actor,
    )
    .await?;
    if !changed.is_empty() {
        let ids = store::titles_by_tmdb(tx.conn(), kind.as_str(), tmdb).await?;
        let title_id = match ids.as_slice() {
            [id] => Some(*id),
            _ => None,
        };
        let title = match (&record, title_id) {
            (Some(record), _) => kept_title(&record.title, tmdb),
            (None, Some(id)) => kept_title(
                &store::title_name(tx.conn(), id).await?.unwrap_or_default(),
                tmdb,
            ),
            (None, None) => format!("TMDB {tmdb}"),
        };
        let side = |o: &Own| {
            json!({
                "profile": o.profile,
                "label": label(&o.profile),
                "folder": o.folder(&library.definition.destinations).map(destination_path),
            })
        };
        tx.append_one(event(
            "title_profile_changed",
            "title",
            title_id.map_or_else(|| format!("{}-{tmdb}", kind.as_str()), |id| id.to_string()),
            &actor,
            json!({
                "title_id": title_id,
                "kind": kind.as_str(),
                "tmdb_id": tmdb,
                "title": title,
                "library": library.id,
                "library_name": library_name(&library),
                "before": side(&before),
                "after": side(&after),
            }),
        ))
        .await?;
    }
    tx.commit().await?;
    let reads = Reads {
        owner: by_owner,
        read: match (&record, &editions) {
            (Some(record), Some(editions)) => Ok((record, editions)),
            (None, _) => Err(NO_RECORD),
            (Some(_), None) => Err(NO_EDITIONS),
        },
        named: &BTreeSet::new(),
        seasons: &mut SeasonRecords::new(),
    };
    let answer = view(&s, kind, tmdb, vec![library], reads).await?;
    Ok(([(header::CACHE_CONTROL, "private, no-store")], Json(answer)).into_response())
}
