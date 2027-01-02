//! Only the owner can bind a destination. A receipt remembers what was chosen, so
//! a new configuration cannot transfer a pending request to a different library.
use crate::catalog::store::lock_inventory;
use crate::core::journal::{JournalTx, event};
use crate::requests::policy::RequestQuality;
use crate::{catalog::defined::DefinedLibrary, policy::ActivePolicy};
use serde::{Deserialize, Serialize};
use singularr_core::{Quality, Resolution, policy::Lane};
use sqlx::{PgConnection, PgPool};
use utoipa::ToSchema;

#[derive(Serialize, ToSchema, sqlx::FromRow)]
#[serde(rename_all = "camelCase")]
pub struct TargetBinding {
    pub kind: String,
    pub is_4k: bool,
    pub revision: i64,
    pub library: Option<String>,
    pub library_revision: Option<i64>,
    pub profile_hash: Option<String>,
}

#[derive(Deserialize, ToSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct TargetSelection {
    pub library: String,
    pub revision: i64,
    /// Policy snapshot returned by the destination check.
    pub profile_hash: String,
}

#[derive(Deserialize, ToSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct TargetChange {
    /// movie or show.
    pub kind: String,
    pub quality: RequestQuality,
    /// Current destination revision, even when clearing the selection.
    pub revision: i64,
    /// Supply a checked library, or null to clear the route.
    pub selection: Option<TargetSelection>,
    #[serde(default)]
    pub clear: bool,
    pub confirm: bool,
}

pub async fn bindings(pool: &PgPool) -> Result<Vec<TargetBinding>, sqlx::Error> {
    sqlx::query_as(
        "SELECT kind,is_4k,revision,library_id AS library,library_revision,profile_hash
        FROM request_targets ORDER BY kind,is_4k",
    )
    .fetch_all(pool)
    .await
}

pub(crate) async fn save(
    tx: &mut JournalTx,
    actor: &str,
    change: &TargetChange,
) -> Result<Option<TargetBinding>, sqlx::Error> {
    if !change.confirm {
        return Ok(None);
    }
    lock_inventory(tx.conn()).await?;
    let s = change.selection.as_ref();
    let row: Option<TargetBinding> = sqlx::query_as(
        "UPDATE request_targets t SET revision=t.revision+1,
          library_id=$4,library_revision=$5,profile_hash=$6
         WHERE kind=$1 AND is_4k=$2 AND revision=$3
          AND ($4::text IS NULL OR EXISTS (
            SELECT FROM defined_libraries d WHERE d.id=$4 AND d.revision=$5 AND NOT d.archived
            AND d.definition->>'kind'=t.kind AND d.definition->'choices'->>'mode'='native'
            FOR SHARE))
         RETURNING kind,is_4k,revision,library_id AS library,library_revision,profile_hash",
    )
    .bind(&change.kind)
    .bind(change.quality == RequestQuality::FourK)
    .bind(change.revision)
    .bind(s.map(|s| &s.library))
    .bind(s.map(|s| s.revision))
    .bind(s.map(|s| &s.profile_hash))
    .fetch_optional(tx.conn())
    .await?;
    if let Some(saved) = &row {
        tx.append_one(event(
            "request_target_saved",
            "request_target",
            saved.revision,
            actor,
            serde_json::json!({"kind":saved.kind,"quality":change.quality,"revision":saved.revision,
                "configured":saved.library.is_some()}),
        ))
        .await?;
    }
    Ok(row)
}

pub(crate) enum LadderIssue {
    ProfileMissing,
    MixedResolutions,
}

pub(crate) fn resolution(ladder: &[Vec<String>]) -> Result<RequestQuality, LadderIssue> {
    let mut selection = None;
    for label in ladder.iter().flatten() {
        let q = Quality::from_label(label).ok_or(LadderIssue::ProfileMissing)?;
        let quality = if q.resolution == Resolution::R2160 {
            RequestQuality::FourK
        } else {
            RequestQuality::Hd
        };
        if selection.is_some_and(|previous| previous != quality) {
            return Err(LadderIssue::MixedResolutions);
        }
        selection = Some(quality);
    }
    selection.ok_or(LadderIssue::ProfileMissing)
}

/// The qualities a library takes requests for, each with the profile that serves it: the
/// library's own first, then the profiles it keeps a folder for. One library can hold HD and 4K
/// titles, each title in one quality.
pub(crate) fn offered<'a>(
    library: &DefinedLibrary,
    policy: &'a ActivePolicy,
) -> Vec<(RequestQuality, &'a Lane)> {
    let definition = &library.definition;
    let mut out: Vec<(RequestQuality, &Lane)> = Vec::new();
    let kept = definition.destinations.iter().map(|d| d.profile.as_deref());
    for id in std::iter::once(definition.choices.profile.as_deref())
        .chain(kept)
        .flatten()
    {
        if let Some(lane) = policy.policy.lane(id)
            && let Ok(quality) = resolution(&lane.ladder)
            && !out.iter().any(|(q, _)| *q == quality)
        {
            out.push((quality, lane));
        }
    }
    out
}

pub(crate) fn legacy_hd(library: &DefinedLibrary, policy: &ActivePolicy) -> bool {
    offered(library, policy)
        .iter()
        .any(|(quality, _)| *quality == RequestQuality::Hd)
}

/// The library a request without a chosen destination goes to: the only one of its kind that
/// Singularr manages. Beside others, one without a folder cannot take a file and does not count.
pub(crate) fn automatic<'a>(
    libraries: &'a [DefinedLibrary],
    kind: &str,
) -> Result<&'a DefinedLibrary, &'static str> {
    use crate::catalog::configuration::Mode;
    let all: Vec<_> = libraries
        .iter()
        .filter(|d| {
            !d.archived && d.definition.kind == kind && d.definition.choices.mode == Mode::Native
        })
        .collect();
    let with_folder: Vec<_> = all
        .iter()
        .copied()
        .filter(|d| !d.definition.destinations.is_empty())
        .collect();
    match (all.as_slice(), with_folder.as_slice()) {
        ([], _) => Err("Choose an active Singularr library before approving."),
        ([only], _) | (_, [only]) => Ok(*only),
        _ => Err("Select one checked library for this request."),
    }
}

/// None means a legacy, unbound request. Never turn stale proof into an unbound request.
#[derive(sqlx::FromRow)]
pub(crate) struct Pin {
    pub id: String,
    pub revision: i64,
    pub profile_hash: String,
    pub current: bool,
    pub checked: bool,
    pub is_4k: bool,
}
pub(crate) async fn pin(pool: &PgPool, id: i64) -> Result<Option<Pin>, sqlx::Error> {
    sqlx::query_as("SELECT i.target_library AS id, i.target_library_revision AS revision,
            i.target_profile_hash AS profile_hash, i.target_revision IS NOT NULL AS checked, i.is_4k,
            coalesce(i.target_revision,0)=0 OR EXISTS (
              SELECT FROM request_targets t WHERE t.kind=i.kind AND t.is_4k=i.is_4k
              AND t.revision=i.target_revision AND t.library_id=i.target_library
              AND t.library_revision=i.target_library_revision AND t.profile_hash=i.target_profile_hash
            ) AS current
            FROM request_intents i WHERE i.id=$1 AND i.target_library IS NOT NULL")
        .bind(id).fetch_optional(pool).await
}

/// Hold the route while committing monitoring. The inventory lock is taken first by both writers.
pub(crate) async fn matches(
    conn: &mut PgConnection,
    id: i64,
    selected: Option<(&str, i64)>,
    profile: Option<&str>,
    allow_legacy: bool,
) -> Result<bool, sqlx::Error> {
    sqlx::query_scalar(
        "SELECT (i.target_library IS NULL AND NOT i.is_4k AND $5)
           OR (i.target_library IS NOT NULL AND coalesce(i.target_revision,0)=0 AND NOT i.is_4k AND i.target_library=$2
               AND i.target_library_revision=$3 AND i.target_profile_hash=$4) OR EXISTS (
          SELECT FROM request_targets t WHERE t.kind=i.kind AND t.is_4k=i.is_4k
            AND t.revision=i.target_revision AND t.library_id=i.target_library AND t.library_id=$2
            AND t.library_revision=i.target_library_revision AND t.library_revision=$3
            AND t.profile_hash=i.target_profile_hash AND ($4::text IS NULL OR t.profile_hash=$4) FOR SHARE)
         FROM request_intents i WHERE i.id=$1",
    )
    .bind(id)
    .bind(selected.map(|c| c.0))
    .bind(selected.map(|c| c.1))
    .bind(profile)
    .bind(allow_legacy)
    .fetch_one(conn)
    .await
}

/// The import is already locked. Keep the same destination through a retry,
/// including retries from Download history. An in-flight file is left alone.
pub(crate) async fn can_reopen(
    conn: &mut PgConnection,
    id: i64,
    library: &str,
    revision: Option<i64>,
    policy: &ActivePolicy,
) -> Result<bool, sqlx::Error> {
    let library: Option<DefinedLibrary> = sqlx::query_as(
        "SELECT id,revision,archived,definition FROM defined_libraries
         WHERE id=$1 AND NOT archived FOR SHARE",
    )
    .bind(library)
    .fetch_optional(&mut *conn)
    .await?;
    let Some(library) = library else {
        return Ok(false);
    };
    if library.definition.choices.mode != crate::catalog::configuration::Mode::Native
        || revision.is_some_and(|r| r != library.revision)
    {
        return Ok(false);
    }
    matches(
        conn,
        id,
        Some((&library.id, library.revision)),
        Some(&policy.hash),
        legacy_hd(&library, policy),
    )
    .await
}

/// A signed-in viewer sees the quality and their own receipts, never the
/// destination identifiers, selected profile, another viewer or library paths.
#[derive(Clone, Copy, Default, Debug)]
pub struct QualityOptions {
    pub four_k: Option<i64>,
    pub whole: bool,
    pub episode: bool,
    pub selected: bool,
}

#[derive(Default)]
pub struct ViewerTarget {
    pub options: QualityOptions,
    pub scoped: bool,
    movie: bool,
    parts: std::collections::BTreeSet<(i32, i32)>,
    mine: Vec<crate::requests::model::FaceMyRequest>,
}

impl ViewerTarget {
    pub fn movie(&self) -> Option<&'static str> {
        if self.movie {
            Some("available")
        } else if self.mine.iter().any(|r| r.status != "declined") {
            Some("requested")
        } else {
            None
        }
    }
    pub fn season(&self, season: i32, total: i32) -> Option<&'static str> {
        if total > 0 && (1..=total).all(|ep| self.parts.contains(&(season, ep))) {
            return Some("available");
        }
        if self.mine.iter().any(|r| {
            r.episode_number.is_none() && r.seasons.contains(&season) && r.status != "declined"
        }) {
            return Some("requested");
        }
        self.parts
            .iter()
            .any(|(n, _)| *n == season)
            .then_some("partial")
    }
    pub fn episodes(&self, season: i32) -> std::collections::HashMap<i32, String> {
        let mut rows = std::collections::HashMap::new();
        for r in &self.mine {
            if let Some(ep) = r.episode_number
                && r.seasons == [season]
            {
                rows.entry(ep).or_insert_with(|| {
                    if r.needs_identity {
                        "needsIdentity".to_owned()
                    } else if matches!(r.status.as_str(), "new" | "shadow") {
                        "recorded".to_owned()
                    } else {
                        r.status.clone()
                    }
                });
            }
        }
        for &(s, ep) in &self.parts {
            if season == s {
                rows.insert(ep, "available".to_owned());
            }
        }
        rows
    }
}

pub async fn viewer(
    pool: &PgPool,
    token: &str,
    kind: &str,
    tmdb: i64,
    four_k: bool,
) -> Result<ViewerTarget, sqlx::Error> {
    let mut tx = super::as_session(pool, token).await?;
    let target = viewer_on(&mut tx, kind, tmdb, four_k).await?;
    tx.commit().await?;
    Ok(target)
}

pub(super) async fn viewer_on(
    conn: &mut PgConnection,
    kind: &str,
    tmdb: i64,
    four_k: bool,
) -> Result<ViewerTarget, sqlx::Error> {
    let mut target = ViewerTarget::default();
    target.options.selected = four_k;
    let options: Vec<(bool, i64, bool, bool)> = sqlx::query_as(
        "SELECT is_4k,revision,whole,episode FROM face_request_targets WHERE kind=$1",
    )
    .bind(kind)
    .fetch_all(&mut *conn)
    .await?;
    for (quality, revision, whole, episode) in options {
        if quality && (whole || episode) {
            target.options.four_k = Some(revision);
            target.options.whole = whole;
            target.options.episode = episode;
        }
        if !four_k || quality {
            target.scoped = true;
        }
    }
    if target.scoped {
        let parts:Vec<(Option<i32>,Option<i32>)>=sqlx::query_as(
            "SELECT season_number,episode_number FROM face_target_parts WHERE kind=$1 AND tmdb_id=$2 AND is_4k=$3")
            .bind(kind).bind(tmdb).bind(four_k).fetch_all(&mut *conn).await?;
        target.movie = kind == "movie" && !parts.is_empty();
        target.parts = parts.into_iter().filter_map(|(s, e)| s.zip(e)).collect();
        target.mine=sqlx::query_as(sqlx::AssertSqlSafe(super::FACE_MY_REQUESTS.select(
            "WHERE kind=$1 AND tmdb_id=$2 AND is_4k=$3 AND source='intent'
             AND gate IS DISTINCT FROM 'decline' AND status NOT IN ('available','removed') AND (status<>'failed' OR (native AND gate IS NOT NULL)) ORDER BY id DESC")))
            .bind(kind).bind(tmdb).bind(four_k).fetch_all(&mut *conn).await?;
    }

    Ok(target)
}
