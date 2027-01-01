//! Owner-defined library records. Archiving retires an identity while preserving it for old jobs.
use super::configuration::{Binding, Choices};
use serde::{Deserialize, Serialize};
use singularr_platform::placement::Method;
use sqlx::{PgConnection, PgPool, types::Json};
use std::collections::HashMap;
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
    /// The quality profile whose titles live in this folder, by its id. Absent: the folder takes
    /// any title that has no folder kept for its profile.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub profile: Option<String>,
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
    /// How an import's file arrives: `copy`, a file of its own; `hardlink`, one more name of the
    /// source file; `symlink`, a link to it by its path; `move`, the source file itself. A hard
    /// link needs source and library under one mount and is refused elsewhere. Absent: a copy.
    #[serde(
        default,
        rename = "importMode",
        skip_serializing_if = "Option::is_none"
    )]
    pub import_mode: Option<ImportMode>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "lowercase")]
pub enum ImportMode {
    Copy,
    Hardlink,
    /// A link to the download's file by its path. The download stays where it is.
    Symlink,
    /// The download's file itself, which leaves its folder.
    Move,
}

impl ImportMode {
    pub fn parse(word: &str) -> Option<ImportMode> {
        match word {
            "copy" => Some(ImportMode::Copy),
            "hardlink" => Some(ImportMode::Hardlink),
            "symlink" => Some(ImportMode::Symlink),
            "move" => Some(ImportMode::Move),
            _ => None,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            ImportMode::Copy => "copy",
            ImportMode::Hardlink => "hardlink",
            ImportMode::Symlink => "symlink",
            ImportMode::Move => "move",
        }
    }
}

impl From<ImportMode> for Method {
    fn from(mode: ImportMode) -> Method {
        match mode {
            ImportMode::Copy => Method::Copy,
            ImportMode::Hardlink => Method::Hardlink,
            ImportMode::Symlink => Method::Symlink,
            ImportMode::Move => Method::Move,
        }
    }
}

#[derive(Debug, Clone, Serialize, sqlx::FromRow, ToSchema)]
pub struct DefinedLibrary {
    pub id: String,
    pub revision: i64,
    pub archived: bool,
    #[sqlx(json)]
    pub definition: LibraryDefinition,
}

impl DefinedLibrary {
    /// The name people see: the owner's, else the id.
    pub fn name(&self) -> String {
        self.definition
            .choices
            .display_name
            .clone()
            .filter(|n| !n.trim().is_empty())
            .unwrap_or_else(|| self.id.clone())
    }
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
        FROM defined_libraries d LEFT JOIN linked_server_sections s ON s.id=d.id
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
        FROM linkable_plex_sections s LEFT JOIN linked_server_sections d ON d.library=s.library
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

/// Where a file its media server lists is on this host: the copy `c` of the library `d`. The server
/// may see a destination's folder under another name, which the destination says. A path below none
/// of those folders is the same on both. A file Singularr read itself is where it says.
pub const HERE: &str = "CASE WHEN c.engine='singularr' THEN c.relative_path ELSE coalesce((
    SELECT concat_ws('/',rtrim(x->>'root','/'),nullif(trim(BOTH '/' FROM x->>'relative'),''))
        ||substr(c.relative_path,length(rtrim(x->>'plexFolder','/'))+1)
    FROM jsonb_array_elements(d.definition->'destinations') x
    WHERE starts_with(c.relative_path,rtrim(x->>'plexFolder','/')||'/')
    ORDER BY length(rtrim(x->>'plexFolder','/')) DESC LIMIT 1),c.relative_path) END";

/// The library Singularr manages that holds the copy `c` its media server lists, and the file on
/// this host ([`HERE`]): `own.library`, `own.folder` and `own.name`. No row for any other copy.
pub fn own_file() -> String {
    format!(
        "SELECT o.library,regexp_replace(o.path,'/[^/]*$','') AS folder,
            regexp_replace(o.path,'^.*/','') AS name
         FROM (SELECT d.id AS library,{HERE} AS path
               FROM defined_plex_sections p
               JOIN defined_libraries d ON d.id=p.id AND NOT d.archived
                    AND d.definition->'choices'->>'mode'='native'
               WHERE p.library=c.library_id AND p.source=c.engine) o"
    )
}

/// The library Singularr manages that holds a copy now: its id and its name.
pub async fn holder(
    conn: &mut PgConnection,
    copy: i64,
) -> Result<Option<(String, String)>, sqlx::Error> {
    sqlx::query_as(
        "SELECT d.id,d.definition->'choices'->>'displayName' FROM copies c
         JOIN defined_plex_sections p ON p.library=c.library_id AND p.source=c.engine
         JOIN defined_libraries d ON d.id=p.id AND NOT d.archived
              AND d.definition->'choices'->>'mode'='native'
         WHERE c.id=$1",
    )
    .bind(copy)
    .fetch_optional(conn)
    .await
}

/// The paths on this host ([`HERE`]) of those copies that media servers list for owner-defined
/// libraries, by copy.
pub async fn here(pool: &PgPool, copies: &[i64]) -> Result<HashMap<i64, String>, sqlx::Error> {
    if copies.is_empty() {
        return Ok(HashMap::new());
    }
    let found: Vec<(i64, String)> = sqlx::query_as(sqlx::AssertSqlSafe(format!(
        "SELECT c.id,{HERE} FROM copies c
         JOIN defined_plex_sections p ON p.library=c.library_id AND p.source=c.engine
         JOIN defined_libraries d ON d.id=p.id WHERE c.id=ANY($1)"
    )))
    .bind(copies)
    .fetch_all(pool)
    .await?;
    Ok(found.into_iter().collect())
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

/// Bring an archived library back under `d`, its definition as it may stand now.
pub async fn restore(
    conn: &mut PgConnection,
    id: &str,
    revision: i64,
    d: &LibraryDefinition,
) -> Result<Option<DefinedLibrary>, sqlx::Error> {
    sqlx::query_as("UPDATE defined_libraries SET archived=false,definition=$3,revision=revision+1 WHERE id=$1 AND revision=$2 AND archived RETURNING id,revision,archived,definition")
        .bind(id).bind(revision).bind(Json(d)).fetch_optional(conn).await
}

/// Consistent inputs to the library readiness projection. Unlike the editor,
/// it also needs archived definitions, missing links and duplicate observations.
pub(crate) struct Inventory {
    pub definitions: Vec<DefinedLibrary>,
    pub sections: Vec<ObservedSection>,
    pub observations: Vec<Observation>,
    pub held: bool,
}

#[derive(sqlx::FromRow)]
pub(crate) struct ObservedSection {
    #[sqlx(flatten)]
    pub section: super::configuration::Section,
    pub linkable: bool,
    pub observed_at: chrono::DateTime<chrono::Utc>,
    pub latest: bool,
}

#[derive(sqlx::FromRow)]
pub(crate) struct Observation {
    pub integration: String,
    pub ok: bool,
    pub last_run_at: chrono::DateTime<chrono::Utc>,
    pub last_ok_at: Option<chrono::DateTime<chrono::Utc>>,
}

/// Four reads irrespective of the number of libraries. Keep the tuple used by
/// defined_plex_sections intact. A missing machine identity cannot prove a link.
pub(crate) async fn inventory(pool: &PgPool) -> Result<Inventory, sqlx::Error> {
    let mut tx = pool.begin().await?;
    sqlx::query("SET TRANSACTION ISOLATION LEVEL REPEATABLE READ READ ONLY")
        .execute(&mut *tx)
        .await?;
    let data = inventory_in(&mut tx).await?;
    tx.commit().await?;
    Ok(data)
}

/// Use the caller's snapshot for a comparison that also reads title and queue evidence.
pub(crate) async fn inventory_in(conn: &mut PgConnection) -> Result<Inventory, sqlx::Error> {
    let definitions = sqlx::query_as(
        "SELECT id, revision, archived, definition FROM defined_libraries ORDER BY id",
    )
    .fetch_all(&mut *conn)
    .await?;
    // The server writes all listed sections with the same transaction timestamp.
    // An older section can remain while copies still refer to it. Include incomplete
    // observations but only accept a definition match from the typed Plex view.
    let sections = sqlx::query_as(
        "WITH seen AS (
            SELECT l.*,max(l.updated_at) OVER (PARTITION BY l.integration) AS last_listing
            FROM libraries l WHERE l.section_key IS NOT NULL
              AND l.integration IS DISTINCT FROM 'singularr'
        )
        SELECT l.id AS library,l.name AS observed_name,coalesce(l.integration,'') AS source,
               coalesce(l.machine_id,'') AS machine,l.section_key AS section,l.kind,
               l.managed_by AS discovered_manager,p.library IS NOT NULL AS linkable,
               l.updated_at AS observed_at,l.updated_at=l.last_listing AS latest,
               c.id::text AS configuration_id,coalesce(c.revision,0) AS revision,c.display_name,
               coalesce(c.mode,'discovery') AS mode,c.manager,c.profile,coalesce(c.visible,true) AS visible
        FROM seen l LEFT JOIN linkable_plex_sections p ON p.library=l.id
        LEFT JOIN owner_library_configurations c ON (c.source,c.machine,c.section,c.kind)
          =(l.integration,l.machine_id,l.section_key,l.kind)
        WHERE l.kind IN ('movie','show','music','homevideo') ORDER BY l.id"
    ).fetch_all(&mut *conn).await?;
    let observations = sqlx::query_as(
        "SELECT integration, ok, last_run_at, last_ok_at FROM integration_health WHERE pass = 'server'",
    )
    .fetch_all(&mut *conn)
    .await?;
    let held = crate::core::hold::held(&mut *conn).await?.is_some();
    Ok(Inventory {
        definitions,
        sections,
        observations,
        held,
    })
}
