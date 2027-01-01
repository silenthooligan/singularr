//! Preview is read-only. Apply, release, rollback and the move of open requests use the same
//! journal transaction and revision guard as ordinary policy edits.
use super::approvals::{self, ApprovalChange, ApprovalSettings};
use crate::core::journal::{Journal, JournalTx, event};
use crate::requests::{
    migration::{self, Accounts, Membership, SeerrExport, SeerrPlan},
    native,
    policy::{RequestDecision, RequestPolicy, RequestScenario},
};
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use serde_json::json;
use sqlx::{PgConnection, PgPool};
use std::collections::{BTreeMap, BTreeSet};
use utoipa::ToSchema;

#[derive(Debug, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SeerrPreviewInput {
    pub export: SeerrExport,
    /// False stages settings with household rules off. Never changes portal admission.
    pub enable: bool,
    /// Optional fictional usage and scope, as in the household policy simulator.
    #[serde(default)]
    pub samples: Vec<RequestScenario>,
}
#[derive(Deserialize, ToSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ApplySeerr {
    pub input: SeerrPreviewInput,
    pub preview_hash: String,
    pub revision: i64,
    pub acknowledge: BTreeSet<String>,
    pub confirm: bool,
}
#[derive(Deserialize, ToSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct TransferGuard {
    pub revision: i64,
    pub confirm: bool,
}
/// Giving requests back to Seerr.
#[derive(Deserialize, ToSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct TransferBack {
    pub revision: i64,
    pub confirm: bool,
    /// Leave the rules as they are now, edits made since the transfer included. Without it the
    /// rules from before the transfer come back, and a later edit refuses it.
    #[serde(default)]
    pub keep_rules: bool,
}
/// How a transfer ends.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Ending {
    /// For good: the rules and the requests that moved stay.
    Keep,
    /// Seerr takes its requests back.
    Back { keep_rules: bool },
}
#[derive(Debug, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct Comparison {
    pub account: String,
    pub previous: RequestDecision,
    pub proposed: RequestDecision,
    pub seerr: Option<RequestDecision>,
}
#[derive(Debug, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct TransferPreview {
    pub preview_hash: String,
    pub revision: i64,
    pub portal_revision: i64,
    pub currently_enabled: bool,
    pub enable: bool,
    pub plan: SeerrPlan,
    pub samples: Vec<Comparison>,
    pub history: i64,
    pub unmatched_history: i64,
    /// Seerr request numbers still outstanding and missing a safe local match.
    pub unmatched_in_flight: Vec<i64>,
    pub in_flight: i64,
    /// Of those, the ones that can go on as Singularr's own once it takes new requests: a
    /// Singularr library follows what was asked for. The others stay history.
    pub can_go_on: i64,
    pub active: Option<i64>,
}

/// What became of the requests Seerr had not filled.
#[derive(Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct OpenRequestsMoved {
    pub transfer: TransferReceipt,
    /// Now Singularr's own: it fills them and tells the people who asked.
    pub moved: i64,
    /// History only. Nothing holds them any more, so they can be asked for again.
    pub left: i64,
}

#[derive(Serialize, ToSchema, sqlx::FromRow)]
#[serde(rename_all = "camelCase")]
pub struct TransferReceipt {
    pub id: i64,
    pub previous_revision: i64,
    pub applied_revision: i64,
    pub last_revision: i64,
    /// End of the reservation interval for either rollback or retirement.
    pub reverted_revision: Option<i64>,
    pub kept_policy: bool,
    pub portal_revision: i64,
    pub applied_at: DateTime<Utc>,
    pub reverted_at: Option<DateTime<Utc>>,
    pub preview_hash: String,
    #[sqlx(json)]
    pub plan: SeerrPlan,
}

#[derive(Debug, Serialize, ToSchema, sqlx::FromRow)]
#[serde(rename_all = "camelCase")]
pub struct ImportedRequest {
    pub request_id: i64,
    pub seerr_user_id: i64,
    pub plex_account_id: String,
    pub kind: String,
    pub tmdb_id: i64,
    pub is_4k: bool,
    pub seasons: Vec<i32>,
    pub requested_at: DateTime<Utc>,
    pub status: String,
    pub released_revision: Option<i64>,
    /// The title and its year as the catalog or Seerr names it, in the receipt.
    #[sqlx(default)]
    pub title: Option<String>,
    /// Who asked, by the name Seerr has for them, in the receipt.
    #[sqlx(default)]
    pub person: Option<String>,
}

#[derive(Debug, thiserror::Error)]
pub enum TransferError {
    #[error("{0}")]
    Invalid(&'static str),
    #[error("{0}")]
    Conflict(&'static str),
    #[error(transparent)]
    Store(#[from] sqlx::Error),
}
use TransferError::{Conflict, Invalid};
type Result<T> = std::result::Result<T, TransferError>;

fn digest(value: &impl Serialize) -> Result<String> {
    use sha2::{Digest, Sha256};
    let bytes = serde_json::to_vec(value).map_err(|_| Invalid("Check the export format."))?;
    Ok(hex::encode(Sha256::digest(bytes)))
}

fn compare(
    input: &SeerrPreviewInput,
    previous: &RequestPolicy,
    plan: &SeerrPlan,
) -> Result<Vec<Comparison>> {
    if input.samples.len() > 24 {
        return Err(Invalid("Use at most 24 sample requests."));
    }
    if !plan.blockers.is_empty() {
        return Ok(Vec::new());
    }
    input
        .samples
        .iter()
        .map(|sample| {
            let account = sample.plex_account_id.clone();
            let before = previous.decide(sample).map_err(Invalid)?;
            let proposed = plan.policy.decide(sample).map_err(Invalid)?;
            let seerr = plan
                .members
                .iter()
                .find(|m| m.account.as_ref() == Some(&account))
                .map(|m| {
                    RequestPolicy {
                        defaults: m.seerr.clone(),
                        ..Default::default()
                    }
                    .decide(sample)
                })
                .transpose()
                .map_err(Invalid)?;
            Ok(Comparison {
                account,
                previous: before,
                proposed,
                seerr,
            })
        })
        .collect()
}

struct Built {
    preview: TransferPreview,
    history: Vec<ImportedRequest>,
}

async fn build(conn: &mut PgConnection, input: &SeerrPreviewInput) -> Result<Built> {
    let settings:ApprovalSettings=sqlx::query_as("SELECT revision,enabled,policy FROM request_approval_current JOIN request_approval_versions USING(revision)")
        .fetch_one(&mut *conn).await?;
    let portal_revision =
        sqlx::query_scalar::<_, i64>("SELECT revision FROM request_portal_policy")
            .fetch_one(&mut *conn)
            .await?;
    let active = sqlx::query_scalar::<_, i64>(
        "SELECT id FROM seerr_transfers WHERE reverted_revision IS NULL",
    )
    .fetch_optional(&mut *conn)
    .await?;
    let mapped = sqlx::query_as::<_, (i64, Option<i64>)>(
        "SELECT seerr_user_id,plex_id FROM seerr_users WHERE site='plex' ORDER BY seerr_user_id",
    )
    .fetch_all(&mut *conn)
    .await?
    .into_iter()
    .collect();
    let mut accounts = Accounts {
        mapped,
        ..Default::default()
    };
    let access=sqlx::query_as::<_,(i64,bool,String,i64)>("SELECT plex_account_id,allowed,source,generation FROM request_viewer_access ORDER BY plex_account_id")
        .fetch_all(&mut *conn).await?;
    for (id, allowed, source, _) in &access {
        accounts.sources.insert(
            *id,
            if !allowed {
                Membership::Blocked
            } else {
                match source.as_str() {
                    "native" => Membership::Individual,
                    "plex" => Membership::Shared,
                    _ => Membership::Inherited,
                }
            },
        );
    }
    let mut plan =
        migration::preview(&input.export, &settings.policy, &accounts).map_err(Invalid)?;
    if active.is_some() {
        plan.blockers.insert("transferAlreadyActive".into());
    }
    if input.enable {
        plan.warnings.insert("enableHouseholdRules".into());
    } else if settings.enabled {
        plan.blockers.insert("cannotDisableActiveRules".into());
    }
    let export_ids: BTreeSet<_> = input.export.users.iter().map(|u| u.id).collect();
    if accounts.mapped.keys().any(|k| !export_ids.contains(k)) {
        plan.warnings.insert("incompleteExport".into());
    }
    let mapped: BTreeMap<_, _> = plan
        .members
        .iter()
        .filter_map(|m| {
            let a = m.account.as_ref()?.parse::<i64>().ok()?;
            // A mirrored number is only meaningful when both sides agree on the identity.
            (accounts.mapped.get(&m.user) == Some(&Some(a))).then_some((m.user, a))
        })
        .collect();
    let ids: Vec<_> = mapped.keys().copied().collect();
    let history:Vec<ImportedRequest>=sqlx::query_as(
        "SELECT r.seerr_id AS request_id,u.seerr_user_id,u.plex_id::text AS plex_account_id,r.kind,r.tmdb_id,
           r.is_4k,r.seasons,r.requested_at,r.status,NULL::bigint AS released_revision
         FROM requests r JOIN seerr_users u ON u.site=r.site AND u.seerr_user_id=r.requested_by_id
         WHERE r.site='plex' AND u.seerr_user_id=ANY($1) AND r.tmdb_id>0
           AND r.seerr_id>0 AND r.status IN ('pending','approved','processing','available','removed','failed','declined')
           AND (r.kind='movie' OR (cardinality(r.seasons)>0 AND 0<=ALL(r.seasons)))
         ORDER BY r.seerr_id")
         .bind(&ids).fetch_all(&mut *conn).await?;
    let in_flight = history.iter().filter(|h| unfilled(h)).count() as i64;
    let copied: Vec<_> = history.iter().map(|h| h.request_id).collect();
    let skipped = sqlx::query_as::<_, (i64, String, serde_json::Value)>(
        "SELECT seerr_id,status,jsonb_build_array(requested_by_id,kind,tmdb_id,tvdb_id,
          is_4k,seasons,requested_at,request_status,media_status)
         FROM requests WHERE site='plex' AND NOT(seerr_id=ANY($1)) ORDER BY seerr_id",
    )
    .bind(&copied)
    .fetch_all(&mut *conn)
    .await?;
    let unmatched_history = skipped.len() as i64;
    let unmatched_in_flight: Vec<_> = skipped
        .iter()
        .filter(|(_, s, _)| !matches!(s.as_str(), "available" | "removed" | "failed" | "declined"))
        .map(|(id, _, _)| *id)
        .collect();
    if !unmatched_in_flight.is_empty() {
        plan.blockers.insert("finishUnmatchedRequests".into());
    }
    if in_flight != 0 {
        plan.warnings.insert("leaveInFlightWithSeerr".into());
    }
    if unmatched_history != 0 {
        plan.warnings.insert("skipUnmatchedHistory".into());
    }
    if history.is_empty() && skipped.is_empty() {
        plan.warnings.insert("noSyncedHistory".into());
    }
    let samples = compare(input, &settings.policy, &plan)?;
    let mut preview = TransferPreview {
        revision: settings.revision,
        portal_revision,
        currently_enabled: settings.enabled,
        enable: input.enable,
        plan,
        history: history.len() as i64,
        unmatched_history,
        unmatched_in_flight,
        in_flight,
        can_go_on: 0,
        active,
        samples,
        preview_hash: String::new(),
    };
    preview.preview_hash = digest(&(
        input,
        &preview,
        &accounts.mapped,
        &access,
        &history,
        &skipped,
    ))?;
    // Told, not bound: what is followed changes while a person reads, and the move looks again.
    let open: Vec<&ImportedRequest> = history.iter().filter(|h| unfilled(h)).collect();
    let followed = followed(conn, &open).await?;
    preview.can_go_on = open.iter().filter(|h| followed.scope(h).is_some()).count() as i64;
    Ok(Built { preview, history })
}

pub async fn preview(pool: &PgPool, input: &SeerrPreviewInput) -> Result<TransferPreview> {
    let mut tx = pool.begin().await?;
    sqlx::query("SET TRANSACTION ISOLATION LEVEL REPEATABLE READ, READ ONLY")
        .execute(&mut *tx)
        .await?;
    let built = build(&mut tx, input).await?;
    tx.commit().await?;
    Ok(built.preview)
}

pub async fn receipt(pool: &PgPool, id: i64) -> Result<Option<TransferReceipt>> {
    Ok(sqlx::query_as("SELECT * FROM seerr_transfers WHERE id=$1")
        .bind(id)
        .fetch_optional(pool)
        .await?)
}
pub async fn history(pool: &PgPool, id: i64, after: i64) -> Result<Vec<ImportedRequest>> {
    Ok(sqlx::query_as(
        "SELECT h.request_id,h.seerr_user_id,h.plex_account_id::text AS plex_account_id,h.kind,h.tmdb_id,
            h.is_4k,h.seasons,h.requested_at,h.status,h.released_revision,
            n.title||coalesce(' ('||n.year||')','') AS title,
            (SELECT u.display_name FROM seerr_users u
             WHERE u.site='plex' AND u.seerr_user_id=h.seerr_user_id) AS person
         FROM seerr_transfer_history h
         LEFT JOIN LATERAL (
            SELECT title,year FROM (
                SELECT title,year,1 AS place FROM titles WHERE kind=h.kind AND tmdb_id=h.tmdb_id
                UNION ALL
                SELECT title,year,2 FROM request_media WHERE kind=h.kind AND tmdb_id=h.tmdb_id
            ) named WHERE title IS NOT NULL ORDER BY place LIMIT 1) n ON true
         WHERE h.transfer_id=$1 AND h.request_id>$2 ORDER BY h.request_id LIMIT 100",
    )
    .bind(id)
    .bind(after)
    .fetch_all(pool)
    .await?)
}

pub async fn apply(
    pool: &PgPool,
    journal: &Journal,
    actor: &str,
    change: ApplySeerr,
) -> Result<TransferReceipt> {
    if !change.confirm {
        return Err(Conflict("Review and confirm the transfer."));
    }
    let export_hash = digest(&(&change.input, &change.acknowledge, change.revision))?;
    let mut tx = journal.begin(pool).await?;
    // A network retry returns the original receipt without recopying reservations.
    if let Some(saved)=sqlx::query_as::<_,TransferReceipt>(
        "SELECT * FROM seerr_transfers WHERE preview_hash=$1 AND export_hash=$2 AND reverted_revision IS NULL")
        .bind(&change.preview_hash).bind(&export_hash).fetch_optional(tx.conn()).await?{
        return Ok(saved)
    }
    super::bound_lock_waits(tx.conn(), std::time::Duration::from_secs(3)).await?;
    sqlx::query(
        "LOCK TABLE request_approval_current, request_portal_policy, request_viewer_grants,
         seerr_users, requests IN SHARE MODE",
    )
    .execute(tx.conn())
    .await?;
    let built = build(tx.conn(), &change.input).await?;
    let view = built.preview;
    if !view.plan.blockers.is_empty()
        || view.preview_hash != change.preview_hash
        || view.revision != change.revision
        || view.plan.warnings != change.acknowledge
    {
        return Err(Conflict(
            "Preview the current settings and review every warning before applying.",
        ));
    }
    let saved = approvals::save_in(
        &mut tx,
        actor,
        ApprovalChange {
            revision: view.revision,
            enabled: view.enable,
            policy: view.plan.policy.clone(),
            confirm: true,
        },
    )
    .await?
    .ok_or(Conflict("The approval rules changed."))?;
    let receipt:TransferReceipt=sqlx::query_as("INSERT INTO seerr_transfers(preview_hash,export_hash,previous_revision,applied_revision,last_revision,portal_revision,plan)
        VALUES($1,$2,$3,$4,$4,$5,$6) RETURNING *")
        .bind(&view.preview_hash).bind(&export_hash).bind(view.revision).bind(saved.revision).bind(view.portal_revision)
        .bind(sqlx::types::Json(&view.plan)).fetch_one(tx.conn()).await?;
    for part in built.history.chunks(500) {
        let mut q = sqlx::QueryBuilder::<sqlx::Postgres>::new(
            "INSERT INTO seerr_transfer_history(transfer_id,request_id,plex_account_id,seerr_user_id,kind,tmdb_id,is_4k,seasons,requested_at,status) ",
        );
        q.push_values(part, |mut b, h| {
            b.push_bind(receipt.id)
                .push_bind(h.request_id)
                .push_bind(&h.plex_account_id)
                .push_unseparated("::bigint")
                .push_bind(h.seerr_user_id)
                .push_bind(&h.kind)
                .push_bind(h.tmdb_id)
                .push_bind(h.is_4k)
                .push_bind(&h.seasons)
                .push_bind(h.requested_at)
                .push_bind(&h.status);
        });
        q.build().execute(tx.conn()).await?;
    }
    tx.append_one(event("seerr_transfer_applied","seerr_transfer",receipt.id,actor,json!({
        "revision":saved.revision,"enabled":saved.enabled,"history":view.history,"in_flight":view.in_flight,
        "skipped":view.unmatched_history,"warnings":view.plan.warnings
    }))).await?;
    tx.commit().await?;
    Ok(receipt)
}

fn unfilled(h: &ImportedRequest) -> bool {
    matches!(h.status.as_str(), "pending" | "approved" | "processing")
}

/// One choice of a library's monitoring: season, episode, whether it is wanted.
type ChoiceRow = (Option<i32>, Option<i32>, bool);

/// What the Singularr libraries follow of some titles: by kind and TMDB id, each library's choices.
struct Followed(BTreeMap<(String, i64), BTreeMap<String, Vec<ChoiceRow>>>);

impl Followed {
    /// The library that wants what was asked for, and the seasons it wants of it. A 4K request
    /// has none: it needs a 4K destination chosen for it.
    fn scope(&self, h: &ImportedRequest) -> Option<(&str, Vec<i32>)> {
        if h.is_4k {
            return None;
        }
        let libraries = self.0.get(&(h.kind.clone(), h.tmdb_id))?;
        libraries.iter().find_map(|(library, rows)| {
            if h.kind == "movie" {
                return native::covered(rows, None, None).then(|| (library.as_str(), Vec::new()));
            }
            let seasons: Vec<i32> = h
                .seasons
                .iter()
                .copied()
                .filter(|s| native::covered(rows, Some(*s), None))
                .collect();
            (!seasons.is_empty()).then_some((library.as_str(), seasons))
        })
    }
}

async fn followed(conn: &mut PgConnection, open: &[&ImportedRequest]) -> Result<Followed> {
    let (kinds, ids): (Vec<String>, Vec<i64>) =
        open.iter().map(|h| (h.kind.clone(), h.tmdb_id)).unzip();
    type Row = (String, i64, String, Option<i32>, Option<i32>, bool);
    let rows: Vec<Row> = sqlx::query_as(
        "SELECT m.kind, m.tmdb_id, m.library_id, m.season, m.episode, m.monitored
         FROM native_monitoring m JOIN defined_libraries d ON d.id = m.library_id
         WHERE NOT d.archived AND d.definition -> 'choices' ->> 'mode' = 'native'
           AND (m.kind, m.tmdb_id) IN (SELECT * FROM unnest($1::text[], $2::bigint[]))",
    )
    .bind(&kinds)
    .bind(&ids)
    .fetch_all(conn)
    .await?;
    let mut by_title = BTreeMap::new();
    for (kind, tmdb, library, season, episode, monitored) in rows {
        by_title
            .entry((kind, tmdb))
            .or_insert_with(BTreeMap::new)
            .entry(library)
            .or_insert_with(Vec::new)
            .push((season, episode, monitored));
    }
    Ok(Followed(by_title))
}

/// Make the requests Seerr had not filled Singularr's own, for the people who asked, once it
/// takes new requests. Only what a Singularr library already follows goes on: nothing is added,
/// searched or downloaded here, and nobody is told. The rest stays history, and none of them
/// keeps a title or a season from being asked for again. Repeating it moves nothing twice.
pub async fn go_on(
    pool: &PgPool,
    journal: &Journal,
    actor: &str,
    id: i64,
    guard: &TransferGuard,
) -> Result<OpenRequestsMoved> {
    let mut tx = journal.begin(pool).await?;
    super::bound_lock_waits(tx.conn(), std::time::Duration::from_secs(3)).await?;
    let own: bool =
        sqlx::query_scalar("SELECT singularr_only FROM request_portal_policy FOR SHARE")
            .fetch_one(tx.conn())
            .await?;
    if !own {
        return Err(Conflict("Let Singularr take new requests first."));
    }
    checked(&mut tx, id, guard, false).await?;
    let open: Vec<ImportedRequest> = sqlx::query_as(
        "SELECT request_id,seerr_user_id,plex_account_id::text AS plex_account_id,kind,tmdb_id,is_4k,
            seasons,requested_at,status,released_revision FROM seerr_transfer_history
         WHERE transfer_id=$1 AND released_revision IS NULL AND status IN ('pending','approved','processing')
         ORDER BY requested_at, request_id FOR UPDATE",
    )
    .bind(id)
    .fetch_all(tx.conn())
    .await?;
    if open.is_empty() {
        return Err(Conflict("No open request is left to move."));
    }
    // A later ask is judged without these: each either became a request of its own or is free.
    let revision = advance(&mut tx, actor, guard.revision, guard.revision).await?;
    let wanted = followed(tx.conn(), &open.iter().collect::<Vec<_>>()).await?;
    sqlx::query("SELECT set_config('singularr.seerr_transfer','open',true)")
        .execute(tx.conn())
        .await?;
    let mut moved = 0;
    for h in &open {
        let intent = match wanted.scope(h) {
            Some((library, seasons)) => own_request(&mut tx, actor, h, library, &seasons).await?,
            None => None,
        };
        moved += i64::from(intent.is_some());
        sqlx::query(
            "UPDATE seerr_transfer_history SET released_revision=$3, intent_id=$4
             WHERE transfer_id=$1 AND request_id=$2",
        )
        .bind(id)
        .bind(h.request_id)
        .bind(revision)
        .bind(intent)
        .execute(tx.conn())
        .await?;
    }
    sqlx::query("SELECT set_config('singularr.seerr_transfer','',true)")
        .execute(tx.conn())
        .await?;
    let transfer = reach(&mut tx, id, revision).await?;
    let left = open.len() as i64 - moved;
    tx.append_one(event(
        "seerr_requests_moved",
        "seerr_transfer",
        id,
        actor,
        json!({"revision":revision,"moved":moved,"left":left}),
    ))
    .await?;
    tx.commit().await?;
    Ok(OpenRequestsMoved {
        transfer,
        moved,
        left,
    })
}

/// One open request as Singularr's own, approved, dated when it was asked. It belongs to the access
/// the person has now: their own, or the one everyone on the Plex server gets at sign-in. None when
/// they have neither, or already asked Singularr for it.
async fn own_request(
    tx: &mut JournalTx,
    actor: &str,
    h: &ImportedRequest,
    library: &str,
    seasons: &[i32],
) -> Result<Option<i64>> {
    let outcome = json!({"stage":"transfer","sent":false,"owner":false,"would_send":null,
        "seerr_request":h.request_id,
        "gate":{"result":"approve","asked":h.seasons,"approved":seasons,"declined":[]}});
    let access: Option<(i64, i64, String)> = sqlx::query_as(
        "SELECT g.plex_account_id, g.generation, g.display_name
           FROM request_viewer_grants g WHERE g.plex_account_id = $1::bigint AND g.allowed
         UNION ALL
         (SELECT u.plex_id, -p.revision, u.display_name
            FROM seerr_users u JOIN request_portal_policy p ON p.plex_machine IS NOT NULL
           WHERE u.site = 'plex' AND u.plex_id = $1::bigint
             AND NOT EXISTS (SELECT FROM request_viewer_grants g WHERE g.plex_account_id = u.plex_id)
           ORDER BY u.seerr_user_id LIMIT 1)",
    )
    .bind(&h.plex_account_id)
    .fetch_optional(tx.conn())
    .await?;
    let Some((account, generation, name)) = access else {
        return Ok(None);
    };
    let made: Option<i64> = sqlx::query_scalar(
        "INSERT INTO request_intents(plex_account_id, viewer_generation, portal_revision, display_name,
                kind, tmdb_id, seasons, title, year, state, created_at, processed_at, outcome)
         SELECT $1, $2, p.revision, $3, $4, $5, $6, t.title, t.year, 'shadow', $7, now(), $8
         FROM request_portal_policy p
         LEFT JOIN LATERAL (SELECT title, year FROM titles WHERE kind = $4 AND tmdb_id = $5 LIMIT 1) t ON true
         WHERE NOT EXISTS (
             SELECT FROM request_intents i LEFT JOIN native_requests n ON n.intent_id = i.id
              WHERE i.plex_account_id = $1 AND i.kind = $4 AND i.tmdb_id = $5 AND NOT i.is_4k
                AND i.seerr_user_id IS NULL AND i.state IN ('new','shadow') AND NOT i.owner_declined
                AND n.state IS DISTINCT FROM 'declined' AND ($4 = 'movie' OR i.seasons && $6))
         RETURNING id",
    )
    .bind(account)
    .bind(generation)
    .bind(name)
    .bind(&h.kind)
    .bind(h.tmdb_id)
    .bind(seasons)
    .bind(h.requested_at)
    .bind(outcome)
    .fetch_optional(tx.conn())
    .await?;
    let Some(intent) = made else {
        return Ok(None);
    };
    // No search is asked for: the library's own schedule looks for what it follows.
    sqlx::query(
        "INSERT INTO native_requests(intent_id,library_id,seasons,state,decided_by)
         VALUES($1,$2,$3,'approved',$4)",
    )
    .bind(intent)
    .bind(library)
    .bind(seasons)
    .bind(actor)
    .execute(tx.conn())
    .await?;
    Ok(Some(intent))
}

/// The transfer follows a revision made for it, so its own changes never count as a later edit.
async fn reach(tx: &mut JournalTx, id: i64, revision: i64) -> Result<TransferReceipt> {
    Ok(sqlx::query_as(
        "UPDATE seerr_transfers SET last_revision=CASE WHEN last_revision=$2::bigint-1 THEN $2
            ELSE last_revision END WHERE id=$1 RETURNING *",
    )
    .bind(id)
    .bind(revision)
    .fetch_one(tx.conn())
    .await?)
}

async fn checked(
    tx: &mut JournalTx,
    id: i64,
    guard: &TransferGuard,
    rollback: bool,
) -> Result<TransferReceipt> {
    if !guard.confirm {
        return Err(Conflict("Review and confirm this change."));
    }
    sqlx::query_as("SELECT t.* FROM seerr_transfers t JOIN request_approval_current c ON c.revision=$2
        WHERE t.id=$1 AND (NOT $3 OR t.last_revision=c.revision) AND t.reverted_revision IS NULL FOR UPDATE OF c,t")
        .bind(id).bind(guard.revision).bind(rollback).fetch_optional(tx.conn()).await?
        .ok_or(Conflict("The transfer or household settings changed. Keep the later edits and review the saved policy."))
}

/// Opening a new revision keeps earlier requests on the reservations they saw.
async fn advance(tx: &mut JournalTx, actor: &str, current: i64, copy: i64) -> Result<i64> {
    let policy: ApprovalSettings = sqlx::query_as(
        "SELECT revision,enabled,policy FROM request_approval_versions WHERE revision=$1",
    )
    .bind(copy)
    .fetch_one(tx.conn())
    .await?;
    Ok(approvals::save_in(
        tx,
        actor,
        ApprovalChange {
            revision: current,
            policy: policy.policy,
            enabled: policy.enabled,
            confirm: true,
        },
    )
    .await?
    .ok_or(Conflict("The approval rules changed."))?
    .revision)
}

/// Close the reservation interval: for good, or because Seerr takes its requests back.
pub async fn close(
    pool: &PgPool,
    journal: &Journal,
    actor: &str,
    id: i64,
    guard: &TransferGuard,
    ending: Ending,
) -> Result<TransferReceipt> {
    let keep_policy = ending != Ending::Back { keep_rules: false };
    let mut tx = journal.begin(pool).await?;
    let old = checked(&mut tx, id, guard, !keep_policy).await?;
    let source = if keep_policy {
        guard.revision
    } else {
        old.previous_revision
    };
    let revision = advance(&mut tx, actor, guard.revision, source).await?;
    let receipt=sqlx::query_as("UPDATE seerr_transfers SET reverted_revision=$2,reverted_at=clock_timestamp(),kept_policy=$3 WHERE id=$1 RETURNING *")
        .bind(id).bind(revision).bind(keep_policy).fetch_one(tx.conn()).await?;
    if ending != Ending::Keep {
        // Seerr still has its own copy of the ones that are not filled yet. Nobody is told.
        sqlx::query(
            "WITH back AS (
                UPDATE native_requests n SET state='declined', library_id=NULL, search_asked_at=NULL,
                    reason='This request went back to where it was first made.', changed_at=now()
                FROM seerr_transfer_history h
                WHERE h.transfer_id=$1 AND h.intent_id=n.intent_id AND n.state IN ('approved','failed')
                RETURNING n.intent_id)
             UPDATE request_intents i SET owner_declined=true FROM back WHERE i.id=back.intent_id",
        )
        .bind(id)
        .execute(tx.conn())
        .await?;
    }
    tx.append_one(event(
        if ending == Ending::Keep {
            "seerr_transfer_retired"
        } else {
            "seerr_transfer_reverted"
        },
        "seerr_transfer",
        id,
        actor,
        json!({"revision":revision}),
    ))
    .await?;
    tx.commit().await?;
    Ok(receipt)
}

pub async fn release(
    pool: &PgPool,
    journal: &Journal,
    actor: &str,
    id: i64,
    request: i64,
    guard: &TransferGuard,
) -> Result<TransferReceipt> {
    let mut tx = journal.begin(pool).await?;
    let _saved = checked(&mut tx, id, guard, false).await?;
    let revision = advance(&mut tx, actor, guard.revision, guard.revision).await?;
    if sqlx::query("UPDATE seerr_transfer_history SET released_revision=$3
        WHERE transfer_id=$1 AND request_id=$2 AND released_revision IS NULL AND status IN ('pending','approved','processing','available')")
        .bind(id).bind(request).bind(revision).execute(tx.conn()).await?.rows_affected()!=1{
        return Err(Conflict("This reservation no longer needs release."))
    }
    let receipt = reach(&mut tx, id, revision).await?;
    tx.append_one(event(
        "seerr_reservation_released",
        "seerr_transfer",
        id,
        actor,
        json!({"revision":revision,"request":request}),
    ))
    .await?;
    tx.commit().await?;
    Ok(receipt)
}
