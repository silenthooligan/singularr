//! Saved approval rules are separate from portal sign-in and forwarding.
//! Revisions are immutable. Only explicitly enabled revisions replace the legacy rules.

use crate::core::journal::{Journal, event};
use crate::requests::{
    model::RequestIntent,
    policy::{
        PolicyReason, QuotaCharge, RequestMedia, RequestPolicy, RequestQuality, RequestScenario,
        RequestVerdict, ViewerAdmission,
    },
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sqlx::{PgConnection, PgPool};
use utoipa::ToSchema;

#[derive(Debug, Serialize, ToSchema, sqlx::FromRow)]
#[serde(rename_all = "camelCase")]
pub struct ApprovalSettings {
    pub revision: i64,
    pub enabled: bool,
    #[sqlx(json)]
    pub policy: RequestPolicy,
}

#[derive(Deserialize, ToSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ApprovalChange {
    /// Revision read before editing. A stale edit cannot overwrite another person's changes.
    pub revision: i64,
    pub enabled: bool,
    pub policy: RequestPolicy,
    /// Required for activation, any active edit and the return to legacy rules.
    #[serde(default)]
    pub confirm: bool,
}

pub async fn settings(pool: &PgPool) -> Result<ApprovalSettings, sqlx::Error> {
    sqlx::query_as(
        "SELECT revision, enabled, policy FROM request_approval_current
                     JOIN request_approval_versions USING(revision)",
    )
    .fetch_one(pool)
    .await
}

pub async fn save(
    pool: &PgPool,
    journal: &Journal,
    actor: &str,
    change: ApprovalChange,
) -> Result<Option<ApprovalSettings>, sqlx::Error> {
    let mut tx = journal.begin(pool).await?;
    let saved = save_in(&mut tx, actor, change).await?;
    if saved.is_some() {
        tx.commit().await?;
    }
    Ok(saved)
}

pub(super) async fn save_in(
    tx: &mut crate::core::journal::JournalTx,
    actor: &str,
    change: ApprovalChange,
) -> Result<Option<ApprovalSettings>, sqlx::Error> {
    let Some((revision, active)): Option<(i64, bool)> = sqlx::query_as(
        "SELECT revision, enabled FROM request_approval_current c
           JOIN request_approval_versions USING(revision)
         WHERE revision=$1 FOR UPDATE OF c",
    )
    .bind(change.revision)
    .fetch_optional(tx.conn())
    .await?
    else {
        return Ok(None);
    };
    if (active || change.enabled) && !change.confirm {
        return Ok(None);
    }
    let saved: ApprovalSettings = sqlx::query_as(
        "INSERT INTO request_approval_versions (revision, enabled, policy)
         VALUES ($1::bigint+1, $2, $3) RETURNING revision, enabled, policy",
    )
    .bind(revision)
    .bind(change.enabled)
    .bind(sqlx::types::Json(&change.policy))
    .fetch_one(tx.conn())
    .await?;
    sqlx::query("UPDATE request_approval_current SET revision=$1 WHERE singleton")
        .bind(saved.revision)
        .execute(tx.conn())
        .await?;
    tx.append_one(event(
        "request_policy_saved",
        "request_policy",
        saved.revision,
        actor,
        json!({"revision":saved.revision,"enabled":saved.enabled,
               "groups":saved.policy.groups.len(),"assignments":saved.policy.viewers.len()}),
    ))
    .await?;
    Ok(Some(saved))
}

#[derive(Serialize, ToSchema, sqlx::FromRow)]
#[serde(rename_all = "camelCase")]
pub struct ApprovalReceipt {
    pub revision: i64,
    /// Eligibility now, including whether the viewer is still admitted and the request undecided.
    pub automatic_pending: bool,
    /// A viewer reserved a withdrawal. The historical policy decision is unchanged.
    pub withdrawn: bool,
    #[sqlx(json)]
    pub decision: crate::requests::policy::RequestDecision,
}

pub async fn receipt(pool: &PgPool, id: i64) -> Result<Option<ApprovalReceipt>, sqlx::Error> {
    sqlx::query_as(
        "SELECT i.approval_revision AS revision, i.outcome->'policy' AS decision,
                    EXISTS(SELECT FROM request_withdrawals w WHERE w.intent_id=i.id) AS withdrawn,
                    EXISTS (SELECT FROM request_automatic_intents a
                            JOIN native_request_states s USING(id)
                            WHERE a.id=i.id AND s.status='requested' AND NOT EXISTS(SELECT FROM request_withdrawals w WHERE w.intent_id=i.id)) AS automatic_pending
                  FROM request_intents i WHERE i.id=$1 AND i.outcome ? 'policy'",
    )
    .bind(id)
    .fetch_optional(pool)
    .await
}

// Intake failure has no reservation. A delivery failure on an approved receipt is
// retryable, so it keeps its reservation until the work is retired. Each season is charged
// at the earliest surviving receipt for that viewer, title and quality. A second episode
// shares the reservation even if the first request is later declined. Count across titles,
// including pre-activation intake, without sending another viewer's facts to the evaluator.
async fn usage(conn: &mut PgConnection, id: i64) -> Result<Vec<QuotaCharge>, sqlx::Error> {
    let times: Vec<chrono::DateTime<chrono::Utc>> = sqlx::query_scalar(
        "WITH earlier AS (
             SELECT e.id, e.kind, e.created_at, e.tmdb_id, e.is_4k, e.seasons,
                    e.outcome->'gate'->'approved' AS kept
             FROM request_intents i
             JOIN request_intents e USING (plex_account_id,kind)
             LEFT JOIN native_requests n ON n.intent_id=e.id
             WHERE i.id=$1 AND e.seerr_user_id IS NULL AND e.state='shadow'
               AND (e.created_at,e.id)<(i.created_at,i.id)
               AND e.outcome->'gate'->>'result' IN ('approve','trim','exempt','not_gated')
               AND n.state IS DISTINCT FROM 'declined'
             UNION ALL
             SELECT NULL::bigint,h.kind,h.requested_at,h.tmdb_id,h.is_4k,h.seasons,to_jsonb(h.seasons)
             FROM request_intents i JOIN seerr_transfer_reservations h USING(plex_account_id,kind)
             WHERE i.id=$1 AND h.requested_at<=i.created_at
               AND i.approval_revision>=h.applied_revision
               AND (h.reverted_revision IS NULL OR i.approval_revision<h.reverted_revision)
               AND (h.released_revision IS NULL OR i.approval_revision<h.released_revision)
         ), charges AS (
             SELECT created_at FROM earlier WHERE kind='movie'
             UNION ALL
             SELECT min(created_at) FROM earlier CROSS JOIN LATERAL unnest(seasons) AS h(season)
             WHERE kind='show' AND kept @> to_jsonb(ARRAY[h.season])
             GROUP BY tmdb_id,is_4k,h.season
         )
         SELECT created_at FROM charges
         WHERE created_at > (SELECT created_at FROM request_intents WHERE id=$1) - interval '8760 hours'")
        .bind(id).fetch_all(conn).await?;
    Ok(times
        .into_iter()
        .map(|at| QuotaCharge { at, units: 1 })
        .collect())
}

fn explanation(decision: &crate::requests::policy::RequestDecision) -> String {
    let words: Vec<&str> = decision
        .reasons
        .iter()
        .map(|reason| match reason {
            PolicyReason::Blocked | PolicyReason::AdmissionRequired => {
                "Viewer access changed before this request could be processed."
            }
            PolicyReason::Disabled => "Your request settings do not allow this type of request.",
            PolicyReason::ImportedReservation => "A previous request covers this selection. Ask the owner to check that request before submitting another.",
            PolicyReason::AlreadyHeld => {
                "You already have a request for one or more of these seasons."
            }
            PolicyReason::SeasonLimit => "This request exceeded your season limit for this show.",
            PolicyReason::RollingLimit => "This request exceeded your rolling allowance.",
            PolicyReason::SameSeason => "This episode uses an existing season reservation.",
            PolicyReason::ManualReview => "The rules sent this request for owner review.",
            PolicyReason::AutomaticApproval => {
                "The rules allowed automatic approval at submission."
            }
            PolicyReason::EditionReview => "Your edition preference needs owner review.",
            PolicyReason::SeerrManaged => "Seerr manages this request.",
        })
        .collect();
    let mut text = words.join(" ");
    if !decision.kept_seasons.is_empty() && !decision.declined_seasons.is_empty() {
        let kept = decision
            .kept_seasons
            .iter()
            .map(|season| format!("S{season:02}"))
            .collect::<Vec<_>>();
        text.push_str(&format!(" Kept {}.", kept.join(", ")));
    }
    if decision.reasons.contains(&PolicyReason::RollingLimit)
        && let Some(next) = decision.next_expiry
    {
        text.push_str(&format!(
            " At submission, the next charge was due to expire {} UTC.",
            next.format("%Y-%m-%d %H:%M")
        ));
    }
    text
}

#[derive(sqlx::FromRow)]
struct Intake {
    revision: i64,
    #[sqlx(json)]
    policy: RequestPolicy,
    plex_account_id: String,
    source: Option<String>,
    is_4k: bool,
}

/// Only for an unlinked request, after taking the viewer lock. None means the owner
/// has left this receipt on the legacy rules. A malformed scope must never fall back.
pub(in crate::requests) async fn evaluate(
    conn: &mut PgConnection,
    intent: &RequestIntent,
) -> Result<Option<Value>, sqlx::Error> {
    let Some(row): Option<Intake> = sqlx::query_as(
        "SELECT v.revision, v.policy, i.plex_account_id::text AS plex_account_id,
                i.is_4k, a.source
         FROM request_intents i JOIN request_approval_versions v ON v.revision=i.approval_revision
         LEFT JOIN request_viewer_access a ON a.plex_account_id=i.plex_account_id AND a.allowed
             AND a.generation=i.viewer_generation AND a.seerr_user_id IS NULL
         WHERE i.id=$1 AND i.seerr_user_id IS NULL AND v.enabled",
    )
    .bind(intent.id)
    .fetch_optional(&mut *conn)
    .await?
    else {
        return Ok(None);
    };
    let movie = intent.kind == "movie";
    let scenario = RequestScenario {
        plex_account_id: row.plex_account_id,
        admission: match row.source.as_deref() {
            Some("plex") => ViewerAdmission::PlexShare,
            Some("native") => ViewerAdmission::Individual,
            _ => ViewerAdmission::Unverified,
        },
        media: if movie {
            RequestMedia::Movie
        } else if intent.episode_number.is_some() {
            RequestMedia::Episode
        } else {
            RequestMedia::Seasons
        },
        quality: if row.is_4k {
            RequestQuality::FourK
        } else {
            RequestQuality::Hd
        },
        seasons: intent.seasons.clone(),
        episode_number: intent.episode_number,
        held_seasons: if movie {
            Vec::new()
        } else {
            super::held_policy_seasons(conn, intent.id).await?
        },
        usage: usage(conn, intent.id).await?,
        at: intent.asked_at,
    };
    let mut outcome = json!({"stage":"policy", "policy_revision":row.revision,
        "sent":false,"owner":false,"would_send":null,"note":"Singularr reviewed this request."});
    match row.policy.decide(&scenario) {
        Err(reason) => {
            outcome["gate"] = json!({"result":"decline","asked":intent.seasons,
                "approved":[],"declined":intent.seasons,"reason":reason});
        }
        Ok(mut d) => {
            // Keep quota accounting personal. No member can start a second
            // job for a selection still in the old queue. Check only kept
            // seasons, since the decision may have excluded earlier ones.
            if d.verdict!=RequestVerdict::Decline
                && sqlx::query_scalar::<_,bool>(
                    "SELECT EXISTS(SELECT FROM request_intents i
                     JOIN seerr_transfer_reservations h USING(kind,tmdb_id,is_4k)
                     WHERE i.id=$1 AND (i.kind='movie' OR $2::integer[] && h.seasons)
                      AND (h.status<>'available' OR i.plex_account_id=h.plex_account_id)
                      AND i.approval_revision>=h.applied_revision
                      AND (h.reverted_revision IS NULL OR i.approval_revision<h.reverted_revision)
                      AND (h.released_revision IS NULL OR i.approval_revision<h.released_revision))"
                ).bind(intent.id).bind(&d.kept_seasons).fetch_one(&mut *conn).await?{
                d.verdict=RequestVerdict::Decline;
                d.reasons=vec![PolicyReason::ImportedReservation];
                d.remaining_after=d.remaining_before;
                d.charge=0;
                d.kept_seasons.clear();
                d.declined_seasons.clone_from(&intent.seasons);
                d.next_expiry=None;
            }
            if intent.preferred_edition.is_some() && d.verdict == RequestVerdict::Automatic {
                d.verdict = RequestVerdict::Review;
                d.reasons.retain(|r| *r != PolicyReason::AutomaticApproval);
                d.reasons.push(PolicyReason::EditionReview);
            }
            let result = if d.verdict == RequestVerdict::Decline {
                "decline"
            } else if !d.declined_seasons.is_empty() {
                "trim"
            } else {
                "approve"
            };
            outcome["gate"] = json!({"result":result,"asked":intent.seasons,"approved":d.kept_seasons,
                "declined":d.declined_seasons,
                "reason":explanation(&d)});
            if d.verdict == RequestVerdict::Automatic {
                outcome["auto_approve"] = json!(true);
            }
            outcome["policy"] = json!(d);
        }
    }
    Ok(Some(outcome))
}
