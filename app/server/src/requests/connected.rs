//! The scheduled worker can queue a fresh Connected request with a named
//! owner grant. A preview is never a source of work for the outbox.
use super::{intents, model::RequestIntent, store};
use crate::core::journal::{Journal, JournalTx};
use crate::core::outbox::{self, Act, EnqueueError, Enqueued, NewAct, Outbox};
use crate::engines::service::EngineSet;
use crate::engines::{RequestSite, SiteRequestView, SiteScope, SiteSubmission};
use chrono::{DateTime, Duration, Utc};
use serde_json::{Value, json};
use sqlx::{PgConnection, PgPool};
use std::sync::Arc;

mod delivery;

pub(crate) const KIND: &str = "request-site";
const ACTION: &str = "request";
const ACTOR: &str = "requests:connected";

#[derive(Clone)]
pub struct Delivery {
    pool: PgPool,
    engines: Arc<EngineSet>,
    sync: bool,
}

pub(super) struct Prepared<'a> {
    delivery: &'a Delivery,
    id: i64,
    before: SiteRequestView,
}

fn submission(intent: &RequestIntent) -> Option<SiteSubmission> {
    if intent.episode_number.is_some() || intent.site != "plex" {
        return None;
    }
    let scope = match intent.kind.as_str() {
        "movie" if intent.seasons.is_empty() => SiteScope::Movie,
        "show"
            if (1..=100).contains(&intent.seasons.len())
                && intent.seasons[0] > 0
                && intent.seasons.windows(2).all(|w| w[0] < w[1]) =>
        {
            SiteScope::Seasons(intent.seasons.clone())
        }
        _ => return None,
    };
    Some(SiteSubmission {
        user_id: intent.seerr_user_id?,
        tmdb_id: intent.tmdb_id,
        scope,
    })
}

fn complete(intent: &RequestIntent, before: &SiteRequestView) -> bool {
    let Some(outcome) = &intent.outcome else {
        return false;
    };
    let request = &before.request;
    let gate = &outcome["gate"];
    let mut body = json!({
        "mediaType": "movie", "mediaId": request.tmdb_id, "userId": request.user_id, "is4k": false,
    });
    if let SiteScope::Seasons(seasons) = &request.scope {
        body["mediaType"] = json!("tv");
        body["seasons"] = json!(seasons);
    }
    intent.state == "shadow"
        && before.site == intent.site
        && submission(intent).as_ref() == Some(request)
        && outcome["hold"].is_null()
        && matches!(
            gate["result"].as_str(),
            Some("approve" | "exempt" | "not_gated")
        )
        && gate["asked"] == json!(intent.seasons)
        && gate["approved"] == json!(intent.seasons)
        && gate["declined"] == json!([])
        && outcome["would_send"]
            == json!({
                "method":"POST","path":"/api/v1/request","site":intent.site,"body":body
            })
}

fn recent(at: DateTime<Utc>) -> bool {
    let age = Utc::now().signed_duration_since(at);
    age >= Duration::zero() && age <= Duration::minutes(5)
}

impl Delivery {
    pub fn new(pool: &PgPool, engines: &Arc<EngineSet>, sync: bool) -> Self {
        Self {
            pool: pool.clone(),
            engines: engines.clone(),
            sync,
        }
    }

    pub(crate) fn register(&self, acts: Outbox) -> Outbox {
        acts.deliver(KIND, ACTION, Arc::new(self.clone()))
    }

    fn outbox(&self, journal: &Journal) -> Outbox {
        self.register(Outbox::new(self.pool.clone(), journal.clone()))
    }

    pub async fn process(
        &self,
        journal: &Journal,
        rules: &super::rules::Rules,
    ) -> Result<intents::Handled, sqlx::Error> {
        // A peer may have enabled requests since this worker started.
        // Each new intent checks the committed grant in its own snapshot.
        let enabled = self.sync && self.selected("plex").is_some();
        intents::process_with(&self.pool, journal, rules, enabled.then_some(self)).await
    }

    fn selected(&self, site: &str) -> Option<&Arc<dyn RequestSite>> {
        let mut configured = self
            .engines
            .request_sites
            .iter()
            .filter(|s| s.site().eq_ignore_ascii_case(site));
        let first = configured.next()?;
        (configured.next().is_none() && site == first.site()).then_some(first)
    }

    fn bound(&self, before: &SiteRequestView) -> Option<&Arc<dyn RequestSite>> {
        let service = self.selected(&before.site)?;
        (service.id() == before.integration
            && service.request_endpoint().as_ref() == Some(&before.endpoint))
        .then_some(service)
    }

    /// Local permission to attempt a *new* linked request. The worker
    /// still checks each account, grant snapshot and live service at dispatch.
    pub(crate) async fn forwarding_permitted(&self) -> Result<bool, sqlx::Error> {
        let Some(service) = self.selected("plex") else {
            return Ok(false);
        };
        let access = self.engines.access.of(service.id());
        if !self.sync || (!access.editable() && !access.allows(ACTION)) {
            return Ok(false);
        }
        sqlx::query_scalar(
            "SELECT EXISTS (SELECT FROM request_worker w
             WHERE w.run_id=$1 AND ($2 OR EXISTS (
                SELECT FROM integration_access a WHERE a.integration=$3
                  AND a.action='request' AND a.access='act')))",
        )
        .bind(self.engines.request_run.get())
        .bind(access.fixed())
        .bind(service.id())
        .fetch_one(&self.pool)
        .await
    }

    async fn allowed(
        &self,
        conn: &mut PgConnection,
        integration: &str,
        intent: i64,
    ) -> Result<bool, sqlx::Error> {
        let access = self.engines.access.of(integration);
        if !self.sync || (!access.editable() && !access.allows(ACTION)) {
            return Ok(false);
        }
        // A fixed policy can mask a saved grant. Require the same active run
        // in both modes, plus the original saved grant when access is editable.
        // The final send check holds the run row through dispatch.
        sqlx::query_scalar(
            "SELECT EXISTS (
                 SELECT FROM request_intents i JOIN request_worker w
                     ON w.run_id=i.request_grants->>'run'
                 WHERE i.id=$1 AND w.run_id=$2 AND ($3 OR EXISTS (
                     SELECT FROM integration_access a
                     WHERE a.integration=$4 AND a.action='request' AND a.access='act'
                       AND i.request_grants->'saved'->a.integration = to_jsonb(extract(epoch FROM a.saved_at))
                 )) FOR SHARE OF w
             )",
        )
        .bind(intent)
        .bind(self.engines.request_run.get())
        .bind(access.fixed())
        .bind(integration)
        .fetch_one(conn)
        .await
    }

    pub(super) async fn prepare(
        &self,
        intent: &RequestIntent,
    ) -> Result<Option<Prepared<'_>>, sqlx::Error> {
        let Some(request) = submission(intent) else {
            return Ok(None);
        };
        let Some(service) = self.selected(&intent.site) else {
            return Ok(None);
        };
        if intent.state != "new" || !recent(intent.asked_at) || !self.sync {
            return Ok(None);
        }
        let account = {
            let mut conn = self.pool.acquire().await?;
            if !self.allowed(&mut conn, service.id(), intent.id).await? {
                return Ok(None);
            }
            viewer(&mut conn, intent.id, request.user_id).await?
        };
        let Some(plex) = account else { return Ok(None) };
        if !service.requester_matches(request.user_id, plex).await {
            return Ok(None);
        }
        let Ok(before) = service.request_view(&request).await else {
            return Ok(None);
        };
        if before.request != request || before.site != intent.site || self.bound(&before).is_none()
        {
            return Ok(None);
        }
        Ok(Some(Prepared {
            delivery: self,
            id: intent.id,
            before,
        }))
    }
}

async fn viewer(conn: &mut PgConnection, id: i64, user: i64) -> Result<Option<i64>, sqlx::Error> {
    sqlx::query_scalar(
        "SELECT i.plex_account_id FROM request_intents i JOIN request_viewer_access a USING (plex_account_id)
           WHERE i.id=$1 AND i.site='plex' AND a.allowed AND a.generation=i.viewer_generation
             AND NOT i.is_4k AND NOT i.owner_declined AND i.episode_number IS NULL
             AND a.seerr_user_id=i.seerr_user_id AND i.seerr_user_id=$2
             AND 1=(SELECT count(*) FROM seerr_users u
                    WHERE u.site=i.site AND u.plex_id=i.plex_account_id)",
    )
    .bind(id)
    .bind(user)
    .fetch_optional(conn)
    .await
}

// Count previous receipts before the next sync as well as current site
// decisions. A second season must not use a slot the first already took.
async fn available(conn: &mut PgConnection, id: i64) -> Result<bool, sqlx::Error> {
    Ok(reservations(conn, id).await?.0)
}

pub(super) async fn held_seasons(
    conn: &mut PgConnection,
    id: i64,
) -> Result<Vec<i32>, sqlx::Error> {
    Ok(reservations(conn, id).await?.1)
}

async fn reservations(conn: &mut PgConnection, id: i64) -> Result<(bool, Vec<i32>), sqlx::Error> {
    sqlx::query_as(
        "WITH target AS (
            SELECT * FROM request_intents WHERE id=$1
         ), synced AS (
            -- A name can reserve a slot under the existing season rule.
            -- Only a matched account number can supersede a receipt.
            SELECT CASE WHEN r.requested_by_id=i.seerr_user_id THEN r.seerr_id END AS seerr_id,
                   r.seasons, r.request_status, r.media_status
            FROM requests r JOIN target i ON r.site=i.site AND r.tmdb_id=i.tmdb_id
              AND (r.requested_by_id=i.seerr_user_id OR (i.kind='show' AND r.requested_by_id IS NULL
                   AND lower(r.requested_by)=lower(i.display_name)))
              AND r.kind=i.kind AND NOT r.is_4k
         ), previous AS (
            SELECT prior.seasons, prior.outcome #>> '{connected,state}' AS state,
                   prior.outcome #> '{connected,receipt,seasons}' AS decisions,
                   CASE prior.outcome #>> '{connected,receipt,status}'
                       WHEN '1' THEN 'pending' WHEN '2' THEN 'approved' WHEN '3' THEN 'declined'
                       WHEN '4' THEN 'failed' WHEN '5' THEN 'completed' END AS status,
                   prior.outcome #>> '{connected,receipt,number}' AS number
            FROM request_intents prior JOIN target i
              ON prior.seerr_user_id=i.seerr_user_id AND prior.site=i.site
             AND prior.kind=i.kind AND prior.tmdb_id=i.tmdb_id AND prior.id<>i.id
            WHERE prior.outcome ? 'connected'
         ), receipts AS (
            SELECT p.*, r.request_status AS current_status, r.media_status
            FROM previous p LEFT JOIN synced r ON r.seerr_id::text=p.number AND r.seasons=p.seasons
            WHERE p.state='confirmed'
         ), held AS (
            -- The sync stores one aggregate decision. When it has not
            -- changed, keep using the verified decisions for each season.
            SELECT s.seasons FROM synced s
             WHERE (s.request_status IN ('pending','approved')
                OR (s.request_status='completed' AND s.media_status IN
                    ('pending','processing','partially_available','available')))
               AND NOT EXISTS (SELECT FROM receipts p WHERE p.number=s.seerr_id::text
                     AND p.current_status=p.status)
            UNION ALL
            SELECT ARRAY(SELECT n FROM unnest(p.seasons) n
                          WHERE coalesce(p.decisions ->> n::text,'') NOT IN ('3','4'))
            FROM receipts p WHERE (cardinality(p.seasons)>0 OR p.status IN ('pending','approved','completed'))
              AND (p.current_status IS NULL OR p.current_status=p.status
                   OR p.current_status NOT IN ('declined','failed'))
              AND (p.current_status IS DISTINCT FROM 'completed' OR p.media_status IN
                    ('pending','processing','partially_available','available'))
         )
         SELECT NOT EXISTS (SELECT FROM previous WHERE state IN ('pending','sent','unknown'))
            AND NOT EXISTS (SELECT FROM synced WHERE request_status NOT IN
                    ('pending','approved','declined','failed','completed')
                 OR (i.kind='show' AND cardinality(seasons)=0
                     AND request_status NOT IN ('declined','failed')))
            AND NOT EXISTS (SELECT FROM held h WHERE i.kind='movie' OR h.seasons && i.seasons)
            AND (i.outcome #>> '{gate,result}' IS DISTINCT FROM 'approve'
                 OR cardinality(i.seasons) + cardinality(slots.seasons)
                    <= (i.outcome #>> '{gate,limit}')::integer),
            slots.seasons
         FROM target i CROSS JOIN (
            SELECT ARRAY(SELECT DISTINCT n FROM held h CROSS JOIN LATERAL unnest(h.seasons) n
                         ORDER BY n) AS seasons
         ) slots",
    )
    .bind(id)
    .fetch_one(conn)
    .await
}

impl Prepared<'_> {
    pub(super) async fn enqueue(
        &self,
        tx: &mut JournalTx,
        journal: &Journal,
    ) -> Result<bool, sqlx::Error> {
        let Some(intent) = store::intent_on(tx.conn(), self.id).await? else {
            return Ok(false);
        };
        let before = &self.before;
        let integration = &before.integration;
        if !complete(&intent, before) || !recent(before.observed_at) || !recent(intent.asked_at) {
            return Ok(false);
        }
        // Intake already holds the viewer lock. Check for a change
        // since the account read, including a revoke followed by a grant.
        crate::engines::store::lock_access(tx.conn(), integration, false).await?;
        if !self
            .delivery
            .allowed(tx.conn(), integration, intent.id)
            .await?
            || viewer(tx.conn(), intent.id, before.request.user_id)
                .await?
                .is_none()
        {
            return Ok(false);
        }

        if !available(tx.conn(), intent.id).await? {
            return Ok(false);
        }

        // One show for this account at a time, even for overlapping
        // season sets. A different intent never inherits the first reply.
        let same = json!([
            intent.site,
            before.request.user_id,
            intent.kind,
            intent.tmdb_id
        ]);
        let open = outbox::request_hash(integration, ACTION, &same);
        let new = NewAct {
            integration: integration.clone(),
            kind: KIND.into(),
            action: ACTION.into(),
            key: format!("connected:{}", intent.id),
            ask: None,
            open_key: Some(format!("connected:{open}")),
            request: json!({"intent":intent.id}),
            subject: Some(("request_intent".into(), intent.id.to_string())),
            actor: ACTOR.into(),
            caused_by: None,
        };
        let id = match self.delivery.outbox(journal).enqueue(tx, new).await {
            Ok(Enqueued::New(act)) => act.id,
            Ok(Enqueued::Open(_)) => return Ok(false),
            Ok(Enqueued::Same(_)) | Err(EnqueueError::Mismatch(_)) => {
                return Err(sqlx::Error::Protocol(
                    "Connected request key already used".into(),
                ));
            }
            Err(EnqueueError::Db(e)) => return Err(e),
        };
        let updated = sqlx::query(
            "UPDATE request_intents SET outcome = outcome || $2
             WHERE id=$1 AND state='shadow' AND NOT (outcome ? '_delivery')",
        )
        .bind(self.id)
        .bind(json!({
            "_delivery":{"act":id,"before":before},
            "connected":{"state":"pending"},
            "note":"Waiting to send the request.",
        }))
        .execute(tx.conn())
        .await?;
        if updated.rows_affected() != 1 {
            return Err(sqlx::Error::Protocol(
                "Could not attach the connected request".into(),
            ));
        }
        Ok(true)
    }
}
