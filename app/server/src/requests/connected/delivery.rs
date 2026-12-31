use super::*;
use crate::core::model::Area;
use crate::core::outbound::SendCheck;
use crate::core::outbox::{
    ACCESS, ConfirmBy, Confirmation, Deliver, Delivered, Held, Hold, Plan, Resend, UNAVAILABLE,
};
use async_trait::async_trait;
use sqlx::{Postgres, Transaction};
use std::sync::{Mutex, PoisonError};
use std::time::Duration as Wait;

fn subject(act: &Act) -> Option<i64> {
    let id = act.request.get("intent")?.as_i64()?;
    (id > 0
        && act.actor == ACTOR
        && act.kind == KIND
        && act.action == ACTION
        && act.subject_type.as_deref() == Some("request_intent")
        && act.subject_id.as_deref() == Some(id.to_string().as_str())
        && act.idempotency_key == format!("connected:{id}")
        && act.request == json!({"intent":id}))
    .then_some(id)
}

impl Delivery {
    async fn attached(
        &self,
        conn: &mut PgConnection,
        act: &Act,
    ) -> Result<Option<SiteRequestView>, sqlx::Error> {
        let Some(id) = subject(act) else {
            return Ok(None);
        };
        let Some(row) = store::intent_on(conn, id).await? else {
            return Ok(None);
        };
        let raw: Option<Value> = sqlx::query_scalar(
            "SELECT outcome -> '_delivery' -> 'before' FROM request_intents
             WHERE id=$1 AND outcome -> '_delivery' -> 'act' = to_jsonb($2::bigint)",
        )
        .bind(id)
        .bind(act.id)
        .fetch_optional(&mut *conn)
        .await?;
        let Some(before) =
            raw.and_then(|data| serde_json::from_value::<SiteRequestView>(data).ok())
        else {
            return Ok(None);
        };
        if !complete(&row, &before)
            || before.integration != act.integration
            || self.bound(&before).is_none()
            || viewer(conn, id, before.request.user_id).await?.is_none()
        {
            return Ok(None);
        }
        Ok(Some(before))
    }

    async fn load(&self, act: &Act) -> Option<SiteRequestView> {
        let mut conn = self.pool.acquire().await.ok()?;
        let before = self.attached(&mut conn, act).await.ok()??;
        let user = before.request.user_id;
        let account = viewer(&mut conn, subject(act)?, user).await.ok()??;
        drop(conn);
        self.bound(&before)?
            .requester_matches(user, account)
            .await
            .then_some(before)
    }
}

struct Authority<'a> {
    delivery: &'a Delivery,
    act: &'a Act,
    before: &'a SiteRequestView,
    lock: Mutex<Option<Transaction<'static, Postgres>>>,
}

impl Authority<'_> {
    async fn acquire(&self) -> Result<Option<Transaction<'static, Postgres>>, sqlx::Error> {
        let Some(id) = subject(self.act) else {
            return Ok(None);
        };
        let mut tx = self.delivery.pool.begin().await?;
        store::bound_lock_waits(&mut tx, intents::VIEWER_WAIT).await?;
        sqlx::query("SELECT lock_request_viewer(plex_account_id) FROM request_intents WHERE id=$1")
            .bind(id)
            .execute(&mut *tx)
            .await?;
        crate::engines::store::lock_access(&mut tx, &self.act.integration, false).await?;
        let sending: Option<i64> = sqlx::query_scalar(
            "SELECT a.id FROM acts a JOIN request_intents i ON i.id=$2
             WHERE a.id=$1 AND a.state='sending' AND a.attempts=1 FOR SHARE OF a,i",
        )
        .bind(self.act.id)
        .bind(id)
        .fetch_optional(&mut *tx)
        .await?;
        if sending.is_none()
            || !available(&mut tx, id).await?
            || !self
                .delivery
                .allowed(&mut tx, &self.act.integration, id)
                .await?
            || self.delivery.attached(&mut tx, self.act).await?.as_ref() != Some(self.before)
            || !recent(self.before.observed_at)
        {
            return Ok(None);
        }
        Ok(Some(tx))
    }
}

#[async_trait]
impl SendCheck for Authority<'_> {
    async fn allows(&self) -> bool {
        let Ok(Some(tx)) = self.acquire().await else {
            return false;
        };
        *self.lock.lock().unwrap_or_else(PoisonError::into_inner) = Some(tx);
        true
    }

    fn granted_at_dispatch(&self) -> bool {
        recent(self.before.observed_at)
            && self
                .delivery
                .engines
                .access
                .allows(&self.act.integration, ACTION)
    }
}

fn refused() -> Delivered {
    Delivered::No {
        class: UNAVAILABLE.into(),
        error: "Check the request site, viewer and access.".into(),
        result: None,
    }
}

#[async_trait]
impl Deliver for Delivery {
    fn plan(&self, _: &Act) -> Plan {
        Plan {
            confirm: ConfirmBy::Read {
                first: Wait::from_secs(3),
                every: Wait::from_secs(10),
                window: Wait::from_secs(600),
            },
            resend: Resend::Never,
            hold: Hold::UntilSettled,
        }
    }

    fn area(&self, _: &Act) -> Area {
        Area::Library
    }
    fn accepts_manual_confirmation(&self, _: &Act) -> bool {
        false
    }
    fn accepts_manual_failure(&self, _: &Act) -> bool {
        false
    }
    fn settles_by_hand_while_checking(&self, _: &Act) -> bool {
        false
    }

    fn held(&self, act: &Act) -> Option<Held> {
        let access = self.engines.access.of(&act.integration);
        (!self.sync || subject(act).is_none() || (!access.editable() && !access.allows(ACTION)))
            .then(|| Held::new("Request access is off", ACCESS))
    }

    async fn send(&self, act: &Act) -> Delivered {
        if self.held(act).is_some()
            || act.state != outbox::SENDING
            || act.attempts != 1
            || !self
                .engines
                .access
                .refresh_named(&self.pool, &act.integration, ACTION)
                .await
                .unwrap_or(false)
        {
            return refused();
        }
        let Some(before) = self.load(act).await else {
            return refused();
        };
        let Some(site) = self.bound(&before) else {
            return refused();
        };
        let guard = Authority {
            delivery: self,
            act,
            before: &before,
            lock: Mutex::new(None),
        };
        let result = site.submit_request(&before.request, &guard).await;
        drop(guard);
        match result {
            Ok(number) => Delivered::Answered(json!({"number":number})),
            Err(err) if err.act_settled_no() => refused(),
            Err(_) => Delivered::Unknown {
                error: "Checking the request site for a receipt.".into(),
                result: None,
            },
        }
    }

    async fn confirm(&self, act: &Act) -> Result<Confirmation, String> {
        let Some(before) = self.load(act).await else {
            return Ok(Confirmation::NotYet);
        };
        let Some(service) = self.bound(&before) else {
            return Ok(Confirmation::NotYet);
        };
        let found = match &act.result {
            Some(answer) => {
                let Some(number) = answer["number"].as_i64() else {
                    return Ok(Confirmation::NotYet);
                };
                if before.newest.is_some_and(|(id, _)| number <= id) {
                    return Ok(Confirmation::NotYet);
                }
                service
                    .request_status(number, &before.request)
                    .await
                    .ok()
                    .map(|r| (number, r))
            }
            None if act.state == outbox::UNKNOWN => {
                let Some(sent) = act.sent_at else {
                    return Ok(Confirmation::NotYet);
                };
                service
                    .recover_request(&before.request, &before, sent)
                    .await
                    .ok()
                    .flatten()
            }
            _ => None,
        };
        let Some((number, receipt)) = found else {
            return Ok(Confirmation::NotYet);
        };
        if receipt.season_statuses.values().any(Option::is_none) {
            return Ok(Confirmation::NotYet);
        }
        Ok(Confirmation::Done(json!({
            "number":number, "status":receipt.request_status,
            "seasons":receipt.season_statuses,
        })))
    }

    async fn changed(&self, tx: &mut JournalTx, act: &Act) -> Result<(), sqlx::Error> {
        let Some(id) = subject(act) else {
            return Ok(());
        };
        let confirmed = act.state == outbox::CONFIRMED;
        let receipt = act
            .result
            .as_ref()
            .and_then(|r| r.get("confirmed"))
            .filter(|_| confirmed);
        let note = match act.state.as_str() {
            outbox::CONFIRMED => "The request site has this request.",
            outbox::FAILED | outbox::CANCELLED => "The request did not go through.",
            _ => "Checking the request site for a receipt.",
        };
        let status = json!({
            "connected":{"state":act.state,"receipt":receipt},
            "sent":confirmed, "note":note,
        });
        sqlx::query(
            "UPDATE request_intents SET outcome = outcome || $3
             WHERE id=$1 AND outcome -> '_delivery' -> 'act'=to_jsonb($2::bigint)",
        )
        .bind(id)
        .bind(act.id)
        .bind(status)
        .execute(tx.conn())
        .await?;
        Ok(())
    }
}
