//! Which editions of a movie a Native library wants (0154, #732): any, or each of a list. Each one
//! is missing, searched and upgraded by itself, and none replaces another. Nothing is searched or
//! removed by the choice: the library's schedule reads the movie again.
use super::*;
use crate::api::library_configuration::native_lanes;
use crate::catalog::cuts::{self, Cut};

#[derive(Debug, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(super) struct TitleEditions {
    /// The Native library's id.
    library: String,
    /// The editions wanted, by key or name, in place of those wanted before. A name the edition
    /// list does not know is an edition of its own. None: any edition.
    editions: Vec<String>,
    /// Quality profiles of single editions, each by the edition as `editions` names it. Null follows
    /// the title. An edition left out keeps the profile it has.
    #[serde(default)]
    profiles: BTreeMap<String, Option<String>>,
}

/// An edition of the edition list.
#[derive(Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub(super) struct EditionOption {
    key: String,
    label: String,
}

/// One edition of a movie in a library: wanted, held, or both.
#[derive(Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub(super) struct EditionMonitoring {
    pub(super) key: String,
    label: String,
    /// Chosen. An edition held but not chosen stays, and nothing better is looked for.
    wanted: bool,
    held: bool,
    /// Minutes its file runs longer (below zero: shorter) than the movie is listed with, when
    /// nothing says the file's edition and it is likely another one.
    pub(super) off_by: Option<i32>,
    /// The quality profile it has of its own. Null: the title's.
    profile: Option<String>,
    /// Null for one that is held and not wanted.
    state: Option<Wanted>,
    state_reason: Option<String>,
}

/// The editions a movie can be asked in.
pub(super) fn options(editions: &EditionList) -> Vec<EditionOption> {
    editions
        .editions
        .iter()
        .map(|e| EditionOption {
            key: e.key.clone(),
            label: e.label.clone(),
        })
        .collect()
}

/// A movie's editions in a library, in the list's order: those wanted with their states, and those
/// held beside them. With none chosen, the editions held.
pub(super) fn listed(
    wanted: &[Cut],
    held: &Holding,
    editions: &EditionList,
    state: impl Fn(&Holding, Option<&Cut>) -> Reading,
) -> Vec<EditionMonitoring> {
    let mut out: Vec<EditionMonitoring> = wanted
        .iter()
        .map(|cut| {
            let mine = wanted::of_cut(held, &cut.key);
            let read = state(&mine, Some(cut));
            EditionMonitoring {
                key: cut.key.clone(),
                label: cut.label.clone(),
                wanted: true,
                held: matches!(mine, Holding::Files(_)),
                off_by: None,
                profile: cut.profile.clone(),
                state: Some(read.state),
                state_reason: read.reason.map(str::to_string),
            }
        })
        .collect();
    if let Holding::Files(files) = held {
        for f in files {
            if out.iter().any(|e| e.key == f.edition.key) {
                continue;
            }
            let read = wanted
                .is_empty()
                .then(|| state(&wanted::of_cut(held, &f.edition.key), None));
            out.push(EditionMonitoring {
                key: f.edition.key.clone(),
                label: f.edition.label.clone(),
                wanted: false,
                held: true,
                off_by: None,
                profile: None,
                state: read.map(|r| r.state),
                state_reason: read.and_then(|r| r.reason).map(str::to_string),
            });
        }
    }
    out.sort_by_cached_key(|e| (editions.rank(&e.key), e.key.clone()));
    out
}

/// Choose which editions of a movie one Native library wants. Each is missing until it is held,
/// searched by the library's schedule and upgraded by itself; an edition never replaces another.
/// None leaves any edition to do. The files held stay whatever is chosen. The same request again
/// writes and journals nothing.
#[utoipa::path(put, path = "/api/v1/titles/{id}/monitoring/editions", tag = "acquire",
    params(("id" = String, Path, description = "movie and TMDB ID")),
    request_body = TitleEditions,
    responses((status = 200, description = "The library's choices and states now", body = TitleMonitoring),
        (status = 400, description = "An edition without a name, or too many", body = ProblemDoc),
        (status = 401, body = ProblemDoc),
        (status = 403, description = "A key without the change", body = ProblemDoc),
        (status = 404, description = "No such library", body = ProblemDoc),
        (status = 409, description = "The library is archived, of another kind, not Native, or does not keep the movie", body = ProblemDoc),
        (status = 422, description = "A show has no editions to choose", body = ProblemDoc)))]
pub(super) async fn title_editions_put(
    State(s): State<AppState>,
    Extension(caller): Extension<Caller>,
    ApiPath(id): ApiPath<String>,
    ApiJson(body): ApiJson<TitleEditions>,
) -> AppResult<Response> {
    let (kind, tmdb) = title_of(&id)?;
    if kind != TitleKind::Movie {
        return Ok(invalid("Only a movie has editions to choose."));
    }
    if body.editions.len() > cuts::MOST {
        return Err(AppError::bad_request("Choose at most 12 editions."));
    }
    if body.profiles.keys().any(|k| !body.editions.contains(k)) {
        return Err(AppError::bad_request(
            "Give a quality profile only to an edition you choose.",
        ));
    }
    let lanes = native_lanes(&s, kind);
    if let Some(unknown) = body.profiles.values().flatten().next().filter(|_| {
        let known = |p: &String| lanes.iter().any(|(id, _)| id == p);
        !body.profiles.values().flatten().all(known)
    }) {
        tracing::debug!(profile = %unknown, "no such quality profile for an edition");
        return Err(AppError::bad_request(
            "Choose an available quality profile.",
        ));
    }
    let editions = edition_list(&s)?;
    // Read before the journal is held, as a change reads it. Nothing is written from it.
    let record = match s.metadata.records(&s.pool).title(kind, tmdb).await {
        Ok(record) => Some(record),
        Err(error) => {
            tracing::debug!(%error, tmdb, "title record unread for its editions");
            None
        }
    };
    let actor = caller.actor();
    let mut tx = s.journal.begin(&s.pool).await?;
    let library = store::library_for_change(tx.conn(), &body.library)
        .await?
        .ok_or_else(|| AppError::not_found("This library does not exist."))?;
    if let Some(problem) = refused(&library, kind, Asks::Change) {
        return Ok(problem);
    }
    if !cuts::kept(tx.conn(), &library.id, tmdb).await? {
        return Ok(conflict_of(
            "Not in this library",
            "Monitor the movie in this library first.",
        ));
    }
    let mut known = cuts::of(tx.conn(), &library.id, tmdb).await?;
    known.extend(cuts::held(tx.conn(), &library.id, tmdb).await?);
    let mut wanted = Vec::with_capacity(body.editions.len());
    for text in &body.editions {
        // An edition of its own is known by its key only where the movie has it.
        let cut = match known.iter().find(|c| c.key == text.trim()) {
            Some(cut) => Some(cut.clone()),
            None => Cut::named(&editions, text),
        };
        let mut cut = cut.ok_or_else(|| AppError::bad_request(cuts::UNNAMED))?;
        if let Some(profile) = body.profiles.get(text) {
            cut.profile.clone_from(profile);
        }
        wanted.push(cut);
    }
    if let Some(before) = cuts::set(tx.conn(), &library.id, tmdb, &wanted, &actor).await? {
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
        let after = cuts::of(tx.conn(), &library.id, tmdb).await?;
        tx.append_one(event(
            "title_editions_changed",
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
                "before": before,
                "after": after,
            }),
        ))
        .await?;
    }
    tx.commit().await?;
    let reads = Reads {
        owner: owner(&caller),
        read: record.as_ref().map(|r| (r, &editions)).ok_or(NO_RECORD),
        named: &BTreeSet::new(),
        seasons: &mut SeasonRecords::new(),
    };
    let answer = view(&s, kind, tmdb, vec![library], reads).await?;
    Ok(([(header::CACHE_CONTROL, "private, no-store")], Json(answer)).into_response())
}
