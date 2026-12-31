//! SQL over the catalog's tables: `libraries`, `titles`, `title_engines`, `seasons`,
//! `episodes`, `copies`, `title_editions`, `untracked_files`, `movie_folder_scan` and
//! `native_monitoring`.

use super::ingest::{self, Assessment, EngineRef, FileFacts, TitleFacts};
use super::model::{
    ArrReading, CatalogCounts, CopyEdition, CopyQuery, CopyView, DiffCounts, EngineFacts,
    FolderScanStatus, Library, Season, SingularrReading, TitleAbout, TitleKind, TitleQuery,
    TitleSummary, VerdictView,
};
use super::{model, server_identity};
use crate::core::model::Paging;
use chrono::{DateTime, Utc};
use singularr_core::ParsedRelease;
use sqlx::types::Json;
use sqlx::{PgConnection, PgPool, Postgres, QueryBuilder};

mod copies;
mod editions;
mod monitoring;
mod pages;
mod server;
mod titles;
mod writes;

pub use copies::*;
pub use editions::*;
pub use monitoring::*;
pub use pages::*;
pub use server::*;
pub use titles::*;
pub use writes::*;

// Reads for the API ------------------------------------------------------------------------------

pub async fn libraries(pool: &PgPool) -> Result<Vec<Library>, sqlx::Error> {
    let mut conn = pool.acquire().await?;
    libraries_on(&mut conn).await
}

/// Every library a media server or a manager lists. A library whose folders Singularr reads is in
/// the owner's own list (`defined::active`).
pub(super) async fn libraries_on(conn: &mut PgConnection) -> Result<Vec<Library>, sqlx::Error> {
    sqlx::query_as::<_, Library>(
        "SELECT l.id, l.name, l.kind, l.integration, l.section_key, l.managed_by, l.locations,
                l.root_folders,
                COALESCE((SELECT array_agg(DISTINCT te.engine ORDER BY te.engine)
                          FROM title_engines te WHERE te.library_id = l.id), '{}') AS engines,
                (SELECT count(*) FROM (
                    SELECT title_id FROM title_engines WHERE library_id = l.id
                    UNION SELECT title_id FROM title_server WHERE library_id = l.id AND native_holding
                 ) members) AS titles,
                (SELECT count(*) FROM copies c WHERE c.library_id = l.id) AS copies,
                COALESCE((SELECT sum(c.size_bytes) FROM copies c
                          WHERE c.library_id = l.id), 0)::bigint AS size_bytes
         FROM libraries l WHERE l.integration IS DISTINCT FROM 'singularr'
         ORDER BY (l.section_key IS NULL), l.kind NULLS LAST, l.name, l.id",
    )
    .fetch_all(conn)
    .await
}
