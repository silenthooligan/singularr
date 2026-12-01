//! Owner-defined library records. Archiving retires an identity while preserving it for old jobs.
use super::configuration::Choices;
use serde::{Deserialize, Serialize};
use sqlx::{PgConnection, PgPool, types::Json};
use utoipa::ToSchema;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct LibraryDestination {
    /// The installation-declared root when this folder was selected.
    pub root: String,
    /// Directory below that root. Empty selects the mount itself.
    pub relative: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct LibraryDefinition {
    pub kind: String,
    pub choices: Choices,
    pub destinations: Vec<LibraryDestination>,
}

#[derive(Debug, Clone, Serialize, sqlx::FromRow, ToSchema)]
pub struct DefinedLibrary {
    pub id: String,
    pub revision: i64,
    pub archived: bool,
    #[sqlx(json)]
    pub definition: LibraryDefinition,
}

pub async fn active(pool: &PgPool) -> Result<Vec<DefinedLibrary>, sqlx::Error> {
    sqlx::query_as("SELECT id,revision,archived,definition FROM defined_libraries WHERE NOT archived ORDER BY lower(definition->'choices'->>'displayName'),id")
        .fetch_all(pool).await
}

pub async fn read(
    conn: &mut PgConnection,
    id: &str,
) -> Result<Option<DefinedLibrary>, sqlx::Error> {
    sqlx::query_as("SELECT id,revision,archived,definition FROM defined_libraries WHERE id=$1")
        .bind(id)
        .fetch_optional(conn)
        .await
}

pub async fn at(
    conn: &mut PgConnection,
    id: &str,
    revision: i64,
) -> Result<Option<DefinedLibrary>, sqlx::Error> {
    sqlx::query_as("SELECT library_id AS id,revision,archived,definition FROM defined_library_revisions WHERE library_id=$1 AND revision=$2")
        .bind(id).bind(revision).fetch_optional(conn).await
}

pub async fn insert(
    conn: &mut PgConnection,
    key: &str,
    d: &LibraryDefinition,
) -> Result<Option<DefinedLibrary>, sqlx::Error> {
    sqlx::query_as("INSERT INTO defined_libraries(creation_key,definition) VALUES($1,$2) ON CONFLICT(creation_key) DO NOTHING RETURNING id,revision,archived,definition")
        .bind(key).bind(Json(d)).fetch_optional(conn).await
}

pub async fn replay(
    conn: &mut PgConnection,
    key: &str,
    d: &LibraryDefinition,
) -> Result<Option<DefinedLibrary>, sqlx::Error> {
    sqlx::query_as(
        "SELECT d.id,d.revision,d.archived,d.definition FROM defined_libraries d
        JOIN defined_library_revisions first ON first.library_id=d.id AND first.revision=1
        WHERE d.creation_key=$1 AND first.definition=$2",
    )
    .bind(key)
    .bind(Json(d))
    .fetch_optional(conn)
    .await
}

pub async fn change(
    conn: &mut PgConnection,
    id: &str,
    revision: i64,
    d: &LibraryDefinition,
) -> Result<Option<DefinedLibrary>, sqlx::Error> {
    sqlx::query_as("UPDATE defined_libraries SET definition=$3,revision=revision+1 WHERE id=$1 AND revision=$2 AND NOT archived RETURNING id,revision,archived,definition")
        .bind(id).bind(revision).bind(Json(d)).fetch_optional(conn).await
}

pub async fn archive(
    conn: &mut PgConnection,
    id: &str,
    revision: i64,
) -> Result<Option<DefinedLibrary>, sqlx::Error> {
    sqlx::query_as("UPDATE defined_libraries SET archived=true,revision=revision+1 WHERE id=$1 AND revision=$2 AND NOT archived RETURNING id,revision,archived,definition")
        .bind(id).bind(revision).fetch_optional(conn).await
}
