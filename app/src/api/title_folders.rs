//! The folders of a library Singularr reads: which title each holds, as far as the owner has to
//! know. Nothing here touches a file.
use super::routes::{ApiJson, ApiPath};
use super::state::AppState;
use crate::catalog::reading::{self, owner};
use crate::core::{
    auth::Caller,
    error::{AppError, AppResult},
    journal::event,
    schema::ProblemDoc,
};
use axum::{Extension, Json, extract::State};
use serde::{Deserialize, Serialize};
use serde_json::json;
use utoipa::ToSchema;

#[derive(Debug, Serialize, ToSchema)]
pub(super) struct TitleFolders {
    /// Folders without a title first, then those the owner decided on. 500 at most.
    folders: Vec<owner::TitleFolder>,
    /// Folders without a title.
    unnamed: i64,
    /// Videos that could not be read.
    unread: i64,
    /// Those videos, with why. 500 at most.
    #[serde(rename = "unreadFiles")]
    unread_files: Vec<owner::UnreadFile>,
}

async fn library(state: &AppState, id: &str) -> AppResult<reading::Library> {
    reading::libraries(&state.pool)
        .await?
        .into_iter()
        .find(|l| l.id == id)
        .ok_or_else(|| {
            AppError::not_found("Singularr manages no movie or show library of this id.")
        })
}

/// The folders of a library whose title Singularr does not know, with why, those whose title
/// the owner chose, and the videos that could not be read.
#[utoipa::path(get,path="/api/v1/libraries/{id}/title-folders",tag="catalog",params(("id"=String,Path)),
 responses((status=200,body=TitleFolders),(status=403,body=ProblemDoc),(status=404,body=ProblemDoc)))]
pub(super) async fn title_folders(
    State(s): State<AppState>,
    ApiPath(id): ApiPath<String>,
) -> AppResult<Json<TitleFolders>> {
    let library = library(&s, &id).await?;
    let totals = owner::totals(&s.pool)
        .await?
        .remove(&library.id)
        .unwrap_or_default();
    Ok(Json(TitleFolders {
        folders: owner::folders(&s.pool, &library.id).await?,
        unnamed: totals.unnamed,
        unread: totals.unread,
        unread_files: owner::unread(&s.pool, &library.id).await?,
    }))
}

/// The title of a folder. With neither field the folder is matched by its name again.
#[derive(Deserialize, ToSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(super) struct NameFolder {
    folder: String,
    /// The TMDB id of its movie or show.
    #[serde(default)]
    tmdb_id: Option<i64>,
    /// It holds no title: its files are left out of the library.
    #[serde(default)]
    ignore: bool,
}

/// Say which title a library's folder holds, or that it holds none. The files stay as they are.
#[utoipa::path(put,path="/api/v1/libraries/{id}/title-folders",tag="catalog",params(("id"=String,Path)),request_body=NameFolder,
 responses((status=200,body=owner::TitleFolder),(status=400,body=ProblemDoc),(status=403,body=ProblemDoc),(status=404,body=ProblemDoc)))]
pub(super) async fn name_title_folder(
    State(s): State<AppState>,
    Extension(caller): Extension<Caller>,
    ApiPath(id): ApiPath<String>,
    ApiJson(body): ApiJson<NameFolder>,
) -> AppResult<Json<owner::TitleFolder>> {
    let library = library(&s, &id).await?;
    if body.ignore && body.tmdb_id.is_some() {
        return Err(AppError::bad_request("Choose a title or none, not both."));
    }
    let record = match body.tmdb_id {
        Some(tmdb) => Some(
            s.metadata
                .records(&s.pool)
                .for_catalog(library.kind, tmdb, false)
                .await?
                .ok_or_else(|| AppError::bad_request("TMDB has no title of this id."))?,
        ),
        None => None,
    };
    let word = match &record {
        Some(title) => owner::Word::Title(title),
        None if body.ignore => owner::Word::None,
        None => owner::Word::Automatic,
    };
    let actor = caller.actor();
    let mut tx = s.journal.begin(&s.pool).await?;
    let Some(folder) = owner::say(tx.conn(), &library.id, &body.folder, word, &actor).await? else {
        return Err(AppError::not_found("This library has no such folder."));
    };
    tx.append_one(event(
        "library_folder_named",
        "library",
        &library.id,
        &actor,
        json!({"folder": folder.folder, "tmdb_id": folder.tmdb_id, "title": folder.title,
               "year": folder.year, "chosen": folder.chosen}),
    ))
    .await?;
    tx.commit().await?;
    reading::ask(&s.pool).await;
    Ok(Json(folder))
}
