//! Rehearse a single recorded import. Never list a client, open storage or
//! request a scan. A receipt and a later matching server read are separate facts.
use super::{
    mapped_content,
    model::{FileRow, ImportRow},
    route_hold, store,
};
use chrono::{DateTime, Utc};
use serde::Serialize;
use sqlx::PgPool;
use std::collections::HashMap;
use utoipa::ToSchema;

#[derive(Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct FileEvidence {
    pub ordinal: i32,
    /// The workspace has read the source version, independent of the path mapping.
    pub source_read: bool,
    pub placement_act: Option<i64>,
    pub worker_receipt: bool,
    pub placement_verified_at: Option<DateTime<Utc>>,
    pub server_verified_at: Option<DateTime<Utc>>,
}

impl From<&FileRow> for FileEvidence {
    fn from(row: &FileRow) -> Self {
        let placed = row
            .placed_at
            .filter(|_| row.receipt.is_some() && super::model::kept(&row.state));
        let seen = row.in_server_at.filter(|at| {
            placed.is_some_and(|p| p <= *at)
                && row.state == "in_server"
                && row.plex_item.is_some()
                && row.plex_part.is_some()
        });
        Self {
            ordinal: row.ordinal,
            source_read: row.version.is_some(),
            placement_act: row.act_id,
            worker_receipt: row.receipt.is_some(),
            placement_verified_at: placed,
            server_verified_at: seen,
        }
    }
}

#[derive(Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct ImportEvidence {
    pub import_id: i64,
    pub revision: i64,
    pub library_revision: i64,
    pub updated_at: DateTime<Utc>,
    pub client: String,
    pub protocol: String,
    /// An older cached row may survive a short or partial listing.
    pub cached_listing: bool,
    pub observation: ListingRead,
    /// Recorded identity, category, content and path mapping from the cache.
    pub same_download: Option<bool>,
    pub category_kept: Option<bool>,
    pub claimed_by_manager: Option<bool>,
    pub client_reported_content: bool,
    /// Lexical path mapping only. It grants no permission and does not check the disk.
    pub mapped_to_workspace: bool,
    /// A conflict in the saved route or an unverified listing blocks the rehearsal.
    pub route_block: Option<&'static str>,
    pub recorded_wait: Option<String>,
    pub files: Vec<FileEvidence>,
}

#[derive(Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct ListingRead {
    pub last_pass_at: Option<DateTime<Utc>>,
    pub observed_at: Option<DateTime<Utc>>,
    pub listed: Option<bool>,
    pub ownership_settled: Option<bool>,
    pub block: Option<&'static str>,
}

pub(crate) async fn inspect(
    pool: &PgPool,
    downloads: Option<&str>,
    row: &ImportRow,
    observation: ListingRead,
) -> Result<Option<ImportEvidence>, sqlx::Error> {
    let listed = store::listed(pool, row).await?;
    let listing = listed.as_ref();
    let current = listing
        .filter(|l| l.same)
        .and_then(|l| l.content_path.as_deref());
    let saved = row.content_path.as_deref();
    let content = if row.state == "found" {
        current.or(saved)
    } else {
        saved
    };
    let held = route_hold(pool, downloads, &HashMap::new(), row, listing, content).await?;
    let block = held
        .err()
        .map(|w| w.class)
        .or_else(|| match (current, saved) {
            (Some(path), Some(previous))
                if row.state != "found"
                    && path.trim_end_matches('/') != previous.trim_end_matches('/') =>
            {
                Some("download_moved")
            }
            _ if listing.is_none() => Some("download_unlisted"),
            _ if current.is_none() => Some("content_unknown"),
            _ => None,
        });
    let files = store::files(pool, row.id).await?;
    // A concurrent change invalidates the projection, including any newer file rows.
    if store::one(pool, row.id)
        .await?
        .is_none_or(|r| r.revision != row.revision || r.library_revision != row.library_revision)
    {
        return Ok(None);
    }
    Ok(Some(ImportEvidence {
        import_id: row.id,
        revision: row.revision,
        library_revision: row.library_revision,
        updated_at: row.updated_at,
        client: row.client.clone(),
        protocol: row.protocol.clone(),
        cached_listing: listing.is_some(),
        same_download: listing.map(|d| d.same),
        category_kept: listing.map(|d| d.category_kept),
        claimed_by_manager: listing
            .filter(|_| {
                observation.listed == Some(true) && observation.ownership_settled == Some(true)
            })
            .map(|d| d.owner.is_some()),
        client_reported_content: current.is_some(),
        mapped_to_workspace: mapped_content(downloads, current).is_some(),
        route_block: block.or(observation.block),
        observation,
        recorded_wait: row.wait_class.clone(),
        files: files.iter().map(FileEvidence::from).collect(),
    }))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn a_receipt_does_not_prove_the_server_has_seen_the_file() {
        let mut f = FileRow::listed(1, "one.mkv", "source", "video", 123);
        let now = Utc::now();
        f.placed_at = Some(now);
        f.state = "placed".into();
        assert!(FileEvidence::from(&f).placement_verified_at.is_none());
        f.receipt = Some(serde_json::json!({"verified":true}));
        assert_eq!(FileEvidence::from(&f).placement_verified_at, Some(now));
        assert!(FileEvidence::from(&f).server_verified_at.is_none());
        f.state = "in_server".into();
        f.plex_item = Some("item".into());
        f.plex_part = Some("part".into());
        f.in_server_at = Some(now - chrono::Duration::seconds(1));
        assert!(FileEvidence::from(&f).server_verified_at.is_none());
        f.in_server_at = Some(now + chrono::Duration::seconds(2));
        assert_eq!(FileEvidence::from(&f).server_verified_at, f.in_server_at);
    }
}
