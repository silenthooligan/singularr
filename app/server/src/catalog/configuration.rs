//! The owner's choices for a verified movie or show section. Discovery owns the source rows.
use super::model::Library;
use serde::{Deserialize, Serialize};
use sqlx::{PgConnection, PgPool};
use std::collections::BTreeMap;
use utoipa::ToSchema;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Binding {
    pub source: String,
    pub machine: String,
    pub section: String,
    pub kind: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Choices {
    /// Omit the override to follow the discovered section name.
    pub display_name: Option<String>,
    pub mode: Mode,
    pub manager: Option<String>,
    pub profile: Option<String>,
    pub visible: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, sqlx::Type, ToSchema)]
#[sqlx(type_name = "text", rename_all = "lowercase")]
#[serde(rename_all = "lowercase")]
pub enum Mode {
    Discovery,
    Native,
    Connected,
    Catalog,
}

#[derive(Debug, sqlx::FromRow)]
pub struct Section {
    pub library: String,
    pub observed_name: String,
    pub source: String,
    pub machine: String,
    pub section: String,
    pub kind: String,
    pub discovered_manager: Option<String>,
    pub configuration_id: Option<String>,
    pub revision: i64,
    pub display_name: Option<String>,
    pub mode: Mode,
    pub manager: Option<String>,
    pub profile: Option<String>,
    pub visible: bool,
}

impl Section {
    pub fn binding(&self) -> Binding {
        Binding {
            source: self.source.clone(),
            machine: self.machine.clone(),
            section: self.section.clone(),
            kind: self.kind.clone(),
        }
    }
    pub fn choices(&self) -> Choices {
        Choices {
            display_name: self.display_name.clone(),
            mode: self.mode,
            manager: self.manager.clone(),
            profile: self.profile.clone(),
            visible: self.visible,
        }
    }
    fn apply(&self, row: &mut Library) {
        if let Some(name) = &self.display_name {
            row.name.clone_from(name);
        }
        if self.mode != Mode::Discovery {
            row.managed_by.clone_from(&self.manager);
        }
    }
}

/// Apply choices only to presentation copies. Ingestion, file ownership and connector
/// dispatch continue to use the observed catalog and their own verified identities.
pub async fn presentation(
    pool: &PgPool,
) -> Result<(Vec<Library>, BTreeMap<String, Section>), sqlx::Error> {
    let mut tx = pool.begin().await?;
    sqlx::query("SET TRANSACTION ISOLATION LEVEL REPEATABLE READ READ ONLY")
        .execute(&mut *tx)
        .await?;
    let mut libraries = super::store::libraries_on(&mut tx).await?;
    let rows: Vec<Section> = sqlx::query_as("SELECT * FROM owner_library_sections")
        .fetch_all(&mut *tx)
        .await?;
    tx.commit().await?;
    let sections: BTreeMap<_, _> = rows.into_iter().map(|s| (s.library.clone(), s)).collect();
    for l in &mut libraries {
        if let Some(s) = sections.get(&l.id) {
            s.apply(l);
        }
    }
    Ok((libraries, sections))
}

pub async fn get(conn: &mut PgConnection, library: &str) -> Result<Option<Section>, sqlx::Error> {
    sqlx::query_as("SELECT * FROM owner_library_sections WHERE library=$1")
        .bind(library)
        .fetch_optional(conn)
        .await
}

/// The caller holds the inventory lock and has checked the binding and revision.
pub async fn put(
    conn: &mut PgConnection,
    s: &Section,
    c: &Choices,
) -> Result<(String, i64), sqlx::Error> {
    let result = sqlx::query_as(
        "INSERT INTO owner_library_configurations AS prev
        (source,machine,section,kind,display_name,mode,manager,profile,visible)
        VALUES ($1,$2,$3,$4,$5,$6,$7,$8,$9)
        ON CONFLICT(source,machine,section,kind) DO UPDATE SET revision=prev.revision+1,
           display_name=EXCLUDED.display_name,mode=EXCLUDED.mode,manager=EXCLUDED.manager,
           profile=EXCLUDED.profile,visible=EXCLUDED.visible RETURNING id::text,revision",
    )
    .bind(&s.source)
    .bind(&s.machine)
    .bind(&s.section)
    .bind(&s.kind)
    .bind(&c.display_name)
    .bind(c.mode)
    .bind(&c.manager)
    .bind(&c.profile)
    .bind(c.visible)
    .fetch_one(&mut *conn)
    .await?;
    // Refresh native holdings and both sides of a manager reassignment in the same commit.
    if c.display_name != s.display_name || c.mode != s.mode || c.manager != s.manager {
        sqlx::query("SELECT movie_browse_enqueue_sources('library',ARRAY[$1::text])")
            .bind(&s.library)
            .execute(&mut *conn)
            .await?;
        sqlx::query(
            "SELECT movie_browse_enqueue_sources('engine',ARRAY[$1::text,$2::text,$3::text])",
        )
        .bind(&s.discovered_manager)
        .bind(&s.manager)
        .bind(&c.manager)
        .execute(&mut *conn)
        .await?;
    }
    Ok(result)
}
