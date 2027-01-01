//! A better file for a Native library, approved by the owner, or by the library's own setting
//! (`replacements::AUTOMATIC`). No retry enters this path. Preview, confirmation and delivery all
//! repeat the same checks, whoever approves.
use super::model::{Lengths, Named, Replaced};
use super::replacements::AUTOMATIC;
use super::{
    FileRow, Found, ImportDeps, ImportRow, Matched, Naming, Next, Title, Verdict, Verified,
    class_of, commit, conventions, decide, examine, hold, lane_for, mapped, matching, name, store,
    title_of, verify,
};
use crate::catalog::cuts;
use crate::core::auth::acts_as_owner;
use crate::core::error::{AppError, AppResult};
use crate::core::outbox::{Act, NewAct};
use crate::engines::access::{PLACE, PLACEMENT, REPLACE_IMPORT};
use serde::{Deserialize, Serialize};
use serde_json::json;
use singularr_platform::placement::{Content, Destination, Method, Placement, sampled_print};
use singularr_platform::storage::tree;
use std::path::Path;
use utoipa::ToSchema;

#[derive(Deserialize, ToSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct UpgradeAsk {
    pub ordinal: i32,
    /// Omit to preview. Return exactly that preview to approve.
    pub confirm: Option<UpgradeReview>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct UpgradeReview {
    pub import: i64,
    pub revision: i64,
    pub ordinal: i32,
    pub library: String,
    pub library_revision: i64,
    pub profile: String,
    pub policy: String,
    pub title: String,
    pub tmdb_id: i64,
    pub edition: Option<String>,
    pub season: Option<i32>,
    pub episodes: Vec<i32>,
    pub original: Replaced,
    pub source: String,
    pub version: String,
    pub print: String,
    pub bytes: i64,
    pub destination: String,
    pub reason: String,
    /// The two running times, where they say that this file is another cut than the original.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub lengths: Option<Lengths>,
    pub queued: bool,
}

pub(super) const CHANGED: &str = "The file, library or decision changed. Review this import again.";
pub(super) const NO_ACCESS: &str = "In Settings, open Integrations and enable placement and Native replacement for the placement worker.";

fn changed() -> AppError {
    AppError::bad_request(CHANGED)
}

fn ambiguous() -> AppError {
    AppError::bad_request("Replacement needs one matching movie cut or one exact episode.")
}

async fn authority(deps: &ImportDeps, row: &ImportRow) -> AppResult<()> {
    let access = &deps.access;
    access.refresh_actions(&deps.pool, PLACEMENT).await?;
    if deps.socket.is_none()
        || !access.allows(PLACEMENT, PLACE)
        || !access.allows(PLACEMENT, REPLACE_IMPORT)
    {
        return Err(AppError::Forbidden(NO_ACCESS.into()));
    }
    let mut tx = deps.pool.begin().await?;
    let held = crate::processing::protections::replacement_blocked(
        &mut tx,
        &row.kind,
        row.tmdb_id,
        deps.media.as_deref(),
    )
    .await?;
    let allowed: bool = sqlx::query_scalar(
        "SELECT EXISTS(SELECT FROM defined_libraries d WHERE d.id=$1 AND d.revision=$2 AND NOT d.archived
          AND d.definition->>'kind'=$3 AND d.definition->'choices'->>'mode'='native')")
        .bind(&row.library_id)
        .bind(row.library_revision)
        .bind(&row.kind)
        .fetch_one(&mut *tx)
        .await?;
    if held || !allowed {
        return Err(AppError::bad_request(
            "This title is protected or the library changed.",
        ));
    }
    Ok(())
}

struct AssessedTitle {
    id: Option<i64>,
    tags: Vec<String>,
}

impl AssessedTitle {
    // The owner can change a tag without changing the policy.
    // Lock its current rows after all dispatch waits and compare the inputs.
    async fn unchanged(
        &self,
        conn: &mut sqlx::PgConnection,
        row: &ImportRow,
    ) -> Result<bool, sqlx::Error> {
        let current = sqlx::query_scalar::<_, i64>(
            "SELECT id FROM titles WHERE kind=$1 AND tmdb_id=$2 LIMIT 2 FOR SHARE",
        )
        .bind(&row.kind)
        .bind(row.tmdb_id)
        .fetch_all(&mut *conn)
        .await?;
        if current.len() > 1 || current.first().copied() != self.id {
            return Ok(false);
        }
        let Some(id) = self.id else {
            return Ok(self.tags.is_empty());
        };
        for held in [
            "SELECT 1 FROM title_engines WHERE title_id=$1 FOR SHARE",
            "SELECT 1 FROM title_tags WHERE title_id=$1 FOR SHARE",
        ] {
            sqlx::query(held).bind(id).execute(&mut *conn).await?;
        }
        let canonical = |tags: Vec<String>| {
            tags.into_iter()
                .map(|s| s.trim().to_lowercase())
                .collect::<std::collections::BTreeSet<_>>()
        };
        let now = crate::catalog::tags::of(conn, id).await?;
        Ok(canonical(now) == canonical(self.tags.clone()))
    }
}

/// Whether the file's match holds: the same one the names give now, or, for a file the owner
/// matched by hand, episodes the season still lists.
fn matches_still(deps: &ImportDeps, row: &ImportRow, file: &FileRow, title: &Title) -> bool {
    if file.by_hand() {
        return if row.show() {
            file.season == row.season
                && !file.episodes.is_empty()
                && file.episodes.iter().all(|e| title.listed.contains(e))
        } else {
            file.cut.is_some()
        };
    }
    let mut examined = file.clone();
    examined.state = "examined".into();
    examined.cut = None;
    examined.episodes.clear();
    examined.season = None;
    let Matched::Files(rematched) =
        matching::match_files(row, vec![examined], title, &deps.editions)
    else {
        return false;
    };
    rematched.first().is_some_and(|f| {
        f.state == "matched"
            && f.episodes == file.episodes
            && f.season == file.season
            && f.cut == file.cut
    })
}

/// `saves`: the actor of a replacement about to be queued. The naming conventions of the
/// import's side are saved before its target is named (`policy::conventions`); a review and the
/// check before the worker is called save nothing.
async fn check(
    deps: &ImportDeps,
    row: &ImportRow,
    files: &[FileRow],
    file: &FileRow,
    saves: Option<&str>,
) -> AppResult<(UpgradeReview, Named, AssessedTitle)> {
    authority(deps, row).await?;
    let decision = file.decided().ok_or_else(changed)?;
    let original = decision.replaced.as_ref().ok_or_else(ambiguous)?;
    if !decision.accepted
        || !matches!(decision.outcome.as_str(), "better_quality" | "better_score")
        || files
            .iter()
            .filter(|f| f.to_import() && !super::model::kept(&f.state) && f.state != "not_needed")
            .count()
            != 1
    {
        return Err(ambiguous());
    }
    let listed = store::listed(&deps.pool, row).await?;
    if listed.as_ref().is_some_and(|l| {
        l.content_path != row.content_path
            || l.state == "moving"
            || l.status.as_deref() == Some("checking")
    }) {
        return Err(changed());
    }
    let library = hold(deps, row, listed.as_ref(), row.content_path.as_deref())
        .await?
        .map_err(|w| AppError::bad_request(w.reason))?;
    let (root, below) = mapped(deps, row.content_path.as_deref()).ok_or_else(changed)?;
    if !matches!(
        verify(&root, &below, files, listed.is_some()).await,
        Verified::Same
    ) {
        return Err(changed());
    }
    // A grab may predate the catalog. Resolve tags against today's unique
    // identity and never borrow a stale title link after a catalog rebuild.
    let current =
        sqlx::query_scalar::<_, i64>("SELECT id FROM titles WHERE kind=$1 AND tmdb_id=$2 LIMIT 2")
            .bind(&row.kind)
            .bind(row.tmdb_id)
            .fetch_all(&deps.pool)
            .await?;
    if current.len() > 1 || row.title_id.is_some_and(|id| current.first() != Some(&id)) {
        return Err(ambiguous());
    }
    let mut effective = row.clone();
    effective.title_id = current.first().copied();
    let (title, record) = title_of(deps, &effective)
        .await?
        .map_err(|w| AppError::bad_request(w.reason))?;
    if !matches_still(deps, row, file, &title) {
        return Err(ambiguous());
    }
    let found =
        decide::find_folder(&library.destinations, &title, &decide::Listings::default()).await;
    let Found::One(folder) = &found else {
        return Err(ambiguous());
    };
    let mut held = decide::held_files(folder, row.show(), &deps.probes)
        .await
        .ok_or_else(changed)?;
    let policy = deps.policy.current();
    let mut lane = policy.policy.lane(&row.profile).ok_or_else(changed)?;
    if !row.show() {
        decide::recorded(
            &deps.pool,
            &row.library_id,
            row.tmdb_id,
            &mut held,
            &deps.editions,
        )
        .await?;
        let cuts = cuts::of(&deps.pool, &row.library_id, row.tmdb_id).await?;
        lane = lane_for(&cuts, file, &policy.policy, lane);
    }
    let (verdict, fresh) = decide::decide_file(
        file,
        row,
        &title,
        &held,
        (&policy.policy, &policy.hash),
        lane,
        &deps.editions,
    )
    .await
    .map_err(|_| changed())?;
    let waits = [decide::UPGRADE_HELD, decide::OTHER_LENGTH];
    if !matches!(verdict, Verdict::Wait(why) if waits.contains(&why))
        || fresh != decision
        || decision.policy != policy.hash
    {
        return Err(changed());
    }
    let templates = conventions(deps, row.show(), saves)
        .await?
        .map_err(|w| AppError::bad_request(w.reason))?;
    let ctx = name::Context {
        row,
        title: &title,
        record: &record,
        conventions: &templates,
        editions: &deps.editions,
        destinations: &library.destinations,
        found: &found,
    };
    let Naming::Named { destination, named } = name::target(file, &ctx, Some(&original.path)).await
    else {
        return Err(AppError::bad_request(
            "Check the destination name, access and free space.",
        ));
    };
    if destination == original.path && file.size_bytes == Some(original.size) {
        return Err(AppError::bad_request(
            "The media server cannot distinguish these two files. Use a different target name.",
        ));
    }
    if !decide::consistent_ids(&named.file, &title)
        || !decide::unambiguous_name(&named.file, file, row)
        || Path::new(&original.path).parent() != Path::new(&destination).parent()
    {
        return Err(ambiguous());
    }
    Ok((
        UpgradeReview {
            import: row.id,
            revision: row.revision,
            ordinal: file.ordinal,
            library: row.library_id.clone(),
            library_revision: row.library_revision,
            profile: lane.id.clone(),
            policy: decision.policy,
            title: row.title.clone(),
            tmdb_id: row.tmdb_id,
            edition: file.cut_label.clone(),
            season: file.season,
            episodes: file.episodes.clone(),
            original: original.clone(),
            source: file.source.clone(),
            version: file.version.clone().ok_or_else(changed)?,
            print: file.print.clone().ok_or_else(changed)?,
            bytes: file.size_bytes.ok_or_else(changed)?,
            destination,
            reason: decision.label,
            lengths: decision.lengths,
            queued: false,
        },
        named,
        AssessedTitle {
            id: effective.title_id,
            tags: title.wanted.tags,
        },
    ))
}

// Full reads use the same descriptor as the version and sampled identity check.
// The worker verifies both contents again before moving the original.
/// `held`: the library's own file, which may be a link.
fn content(
    root: &str,
    path: &str,
    version: &str,
    print: &str,
    bytes: i64,
    held: bool,
) -> Option<Content> {
    let relative = path.strip_prefix(&format!("{}/", root.trim_end_matches('/')))?;
    let open = if held { tree::held::open } else { tree::open };
    let file = open(Path::new(root), relative).ok()?;
    if examine::version(&file.metadata().ok()?) != version {
        return None;
    }
    let value = Content::read(&file).ok()?;
    (value.bytes == u64::try_from(bytes).ok()?
        && sampled_print(&file).ok()? == print
        && examine::version(&file.metadata().ok()?) == version)
        .then_some(value)
}

pub async fn review(
    deps: &ImportDeps,
    id: i64,
    ask: UpgradeAsk,
    actor: &str,
) -> AppResult<UpgradeReview> {
    if !acts_as_owner(actor) {
        return Err(AppError::Forbidden(
            "Only the owner can replace an imported file.".into(),
        ));
    }
    let row = store::one(&deps.pool, id)
        .await?
        .ok_or_else(|| AppError::not_found("Import missing."))?;
    let files = store::files(&deps.pool, id).await?;
    let file = files
        .iter()
        .find(|f| f.ordinal == ask.ordinal)
        .ok_or_else(changed)?;
    let waits = file.reason.as_deref().map(class_of);
    if row.state != "decided"
        || !super::replaces(waits)
        || row.wait_class.as_deref() != waits
        || file.state != "decided"
        || file.receipt.is_some()
    {
        return Err(changed());
    }
    // Another running time is most likely another cut: a person looks at it, never the setting.
    if actor == AUTOMATIC && waits != Some("upgrade_held") {
        return Err(AppError::bad_request(decide::OTHER_LENGTH));
    }
    let saves = ask.confirm.as_ref().map(|_| actor);
    let (mut preview, named, _) = check(deps, &row, &files, file, saves).await?;
    let Some(confirm) = ask.confirm else {
        return Ok(preview);
    };
    if preview != confirm {
        return Err(changed());
    }
    let root = named.root.clone();
    let (download, _) = mapped(deps, Some(&confirm.source)).ok_or_else(changed)?;
    let method = store::method_of(&deps.pool, &row).await?;
    if method == Method::Move && store::still_shared(&deps.pool, &row).await? {
        return Err(AppError::bad_request(super::STILL_SHARED));
    }
    let intent = tokio::task::spawn_blocking(move || {
        let old = &confirm.original;
        let expected = content(&root, &old.path, &old.version, &old.print, old.size, true)?;
        let output = content(
            &download,
            &confirm.source,
            &confirm.version,
            &confirm.print,
            confirm.bytes,
            false,
        )?;
        if expected == output {
            return None;
        }
        let intent = Placement {
            mode: Destination::Replace,
            id: uuid::Uuid::new_v4(),
            original: old.path.clone().into(),
            destination: confirm.destination.into(),
            staged: confirm.source.into(),
            expected: Some(expected),
            output,
            folders: 0,
            link: false,
            method: None,
        };
        Some(intent.arriving(method))
    })
    .await
    .ok()
    .flatten()
    .ok_or_else(changed)?;
    authority(deps, &row).await?;
    if deps.policy.current().hash != preview.policy {
        return Err(changed());
    }
    let automatic = actor == AUTOMATIC;
    let mut next = Next::of(&row, &files).to("placing").detail(
        if automatic {
            "Replacement within the library's daily limit, original kept"
        } else {
            "Owner approved replacement with recovery"
        }
        .into(),
    );
    next.within_limit = automatic;
    let target = next
        .files
        .iter_mut()
        .find(|f| f.ordinal == file.ordinal)
        .ok_or_else(changed)?;
    target.destination = Some(preview.destination.clone());
    target.convention = Some(json!(named));
    target.placement = Some(json!(intent));
    target.state = "placing".into();
    target.reason = None;
    target.content = Some(
        json!({"bytes":intent.output.bytes,"sha256":intent.output.sha256,"version":file.version}),
    );
    let request = json!({
        "import": id, "file": file.ordinal, "name": file.name(), "title": row.title,
        "library": row.library_id, "version": file.version, "placement": intent, "review": preview,
    });
    let act = NewAct {
        integration: PLACEMENT.into(),
        kind: PLACEMENT.into(),
        action: REPLACE_IMPORT.into(),
        key: format!("import:{id}:replace:{}:{}", file.ordinal, row.revision),
        ask: None,
        open_key: Some(format!("place:{}:{}", row.library_id, preview.destination)),
        request,
        subject: Some(("native_replacement".to_string(), row.id.to_string())),
        actor: actor.into(),
        caused_by: None,
    };
    next.acts.push((file.ordinal, act));
    if !commit(deps, &row, &files, next, actor).await? {
        return Err(changed());
    }
    preview.queued = true;
    Ok(preview)
}

/// Verify the queued file against the current decision and lock both grants
/// through the worker call. A later owner action cannot reuse this decision.
pub(super) async fn before_send(
    deps: &ImportDeps,
    act: &Act,
    intent: &Placement,
) -> AppResult<sqlx::Transaction<'static, sqlx::Postgres>> {
    if act.action != REPLACE_IMPORT
        || !acts_as_owner(&act.actor)
        || intent.mode != Destination::Replace
        || intent.expected.is_none()
        || intent.folders != 0
    {
        return Err(changed());
    }
    let prior: UpgradeReview =
        serde_json::from_value(act.request["review"].clone()).map_err(|_| changed())?;
    let row = store::one(&deps.pool, prior.import)
        .await?
        .ok_or_else(changed)?;
    let files = store::files(&deps.pool, row.id).await?;
    let file = files
        .iter()
        .find(|f| f.ordinal == prior.ordinal && f.act_id == Some(act.id))
        .ok_or_else(changed)?;
    if row.state != "placing"
        || file.state != "placing"
        || file.placement.as_ref() != Some(&json!(intent))
        || intent.original != Path::new(&prior.original.path)
        || intent.destination != Path::new(&prior.destination)
        || intent.staged != Path::new(&prior.source)
    {
        return Err(changed());
    }
    let (mut fresh, named, assessed) = check(deps, &row, &files, file, None).await?;
    fresh.revision = prior.revision;
    if fresh != prior || file.named() != Some(named) {
        return Err(changed());
    }
    let mut tx = deps.pool.begin().await?;
    deps.access.refresh_locked(&mut tx, PLACEMENT).await?;
    let active: Option<i64> = sqlx::query_scalar(
        "SELECT revision FROM defined_libraries WHERE id=$1 AND NOT archived FOR SHARE",
    )
    .bind(&row.library_id)
    .fetch_optional(&mut *tx)
    .await?;
    let held = crate::processing::protections::replacement_blocked(
        &mut tx,
        &row.kind,
        row.tmdb_id,
        deps.media.as_deref(),
    )
    .await?;
    if held
        || (act.actor == AUTOMATIC && super::replacements::asks(&mut tx, &row.library_id).await?)
        || !assessed.unchanged(&mut tx, &row).await?
        || active != Some(row.library_revision)
        || deps.policy.current().hash != prior.policy
        || !deps.access.allows(PLACEMENT, PLACE)
        || !deps.access.allows(PLACEMENT, REPLACE_IMPORT)
    {
        return Err(changed());
    }
    Ok(tx)
}
