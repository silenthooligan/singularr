//! Owner-defined library records. Archiving retires an identity while preserving it for old jobs.
use super::configuration::{Binding, Choices};
use serde::{Deserialize, Serialize};
use sqlx::{PgConnection, PgPool, types::Json};
use utoipa::ToSchema;

/// The kinds of library the owner adds, in the order Add library offers them: movies, shows,
/// music, home videos (personal recordings) and other videos (folders with no metadata source).
pub const KINDS: [&str; 5] = ["movie", "show", "music", "homevideo", "video"];

/// The kind of media server section a library of this kind stands for: home videos and other
/// videos both stand for a section of personal media.
pub fn section_kind(kind: &str) -> &str {
    if kind == "video" { "homevideo" } else { kind }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct LibraryDestination {
    /// The installation-declared root when this folder was selected.
    pub root: String,
    /// Directory below that root. Empty selects the mount itself.
    pub relative: String,
    /// The folder as the library's Plex section sees it: one of the section's locations or a
    /// folder below one, chosen in the library editor. A scan of a file placed here asks Plex for
    /// the folder below it. Absent: Plex is asked to scan the whole section.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub plex_folder: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct LibraryDefinition {
    /// `movie`, `show`, `music`, `homevideo` or `video`.
    pub kind: String,
    pub choices: Choices,
    pub destinations: Vec<LibraryDestination>,
    /// Verified Plex integration, server identity, section key and media type.
    #[serde(
        default,
        rename = "plexSource",
        skip_serializing_if = "Option::is_none"
    )]
    pub plex_source: Option<Binding>,
    /// The category the download client files this library's grabs under. Absent: the client's
    /// default.
    #[serde(
        default,
        rename = "downloadCategory",
        skip_serializing_if = "Option::is_none"
    )]
    pub download_category: Option<String>,
}

#[derive(Debug, Clone, Serialize, sqlx::FromRow, ToSchema)]
pub struct DefinedLibrary {
    pub id: String,
    pub revision: i64,
    pub archived: bool,
    #[sqlx(json)]
    pub definition: LibraryDefinition,
}

#[derive(Debug, sqlx::FromRow)]
pub struct ActiveLibrary {
    pub revision: i64,
    pub id: String,
    #[sqlx(json)]
    pub definition: LibraryDefinition,
    pub section_library: Option<String>,
    pub section_key: Option<String>,
    pub titles: i64,
}

pub async fn active(pool: &PgPool) -> Result<Vec<ActiveLibrary>, sqlx::Error> {
    sqlx::query_as(
        "SELECT d.id,d.revision,d.definition,s.library AS section_library,s.section AS section_key,
        (SELECT count(*) FROM defined_plex_titles t WHERE t.id=d.id) AS titles
        FROM defined_libraries d LEFT JOIN defined_plex_sections s ON s.id=d.id
        WHERE NOT d.archived ORDER BY lower(d.definition->'choices'->>'displayName'),d.id",
    )
    .fetch_all(pool)
    .await
}

#[derive(Serialize, ToSchema, sqlx::FromRow)]
#[serde(rename_all = "camelCase")]
pub struct PlexSourceOption {
    pub name: String,
    #[sqlx(json)]
    pub binding: Binding,
    pub linked_library: Option<String>,
    /// The folders of the section as Plex sees them, as the server pass last read them: a
    /// destination's Plex folder is one of them or lies below one.
    pub locations: Vec<String>,
}

pub async fn source_options(pool: &PgPool) -> Result<Vec<PlexSourceOption>, sqlx::Error> {
    sqlx::query_as(
        "SELECT s.observed_name AS name, jsonb_build_object('source',s.source,
        'machine',s.machine,'section',s.section,'kind',s.kind) AS binding, d.id AS linked_library,
        coalesce(l.locations, '{}') AS locations
        FROM linkable_plex_sections s LEFT JOIN defined_plex_sections d ON d.library=s.library
        LEFT JOIN libraries l ON l.id=s.library
        ORDER BY lower(s.observed_name),s.source,s.section",
    )
    .fetch_all(pool)
    .await
}

/// The folders of a linked Plex section as the server pass last read them; none when the
/// section is not observed.
pub async fn section_locations(
    conn: &mut PgConnection,
    binding: &Binding,
) -> Result<Vec<String>, sqlx::Error> {
    sqlx::query_scalar(
        "SELECT coalesce(l.locations, '{}') FROM linkable_plex_sections s
         JOIN libraries l ON l.id=s.library
         WHERE (s.source,s.machine,s.section,s.kind)=($1,$2,$3,$4)",
    )
    .bind(&binding.source)
    .bind(&binding.machine)
    .bind(&binding.section)
    .bind(&binding.kind)
    .fetch_optional(conn)
    .await
    .map(Option::unwrap_or_default)
}

pub async fn observed(conn: &mut PgConnection, binding: &Binding) -> Result<bool, sqlx::Error> {
    sqlx::query_scalar(
        "SELECT EXISTS(SELECT FROM linkable_plex_sections
        WHERE (source,machine,section,kind)=($1,$2,$3,$4))",
    )
    .bind(&binding.source)
    .bind(&binding.machine)
    .bind(&binding.section)
    .bind(&binding.kind)
    .fetch_one(conn)
    .await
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
