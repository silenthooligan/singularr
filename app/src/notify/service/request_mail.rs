//! Direct requester email uses the notification transport but no channel subscriptions.
//! Never put a confirmation code, email address or a mail server response in the journal.
use super::*;
use crate::requests::store::updates::{self, Invite, RequestLetter};

pub(crate) fn dedicated(channel: &ChannelRow) -> bool {
    channel.enabled
        && channel.kind == "email"
        && channel.events.is_empty()
        && Scope::of(&channel.destination_by) == Scope::Owner
        && Scope::of(&channel.updated_by) == Scope::Owner
        && checked_of(channel).list("to").len() == 1
}

async fn lock_channel(
    conn: &mut sqlx::PgConnection,
    id: i64,
) -> Result<Option<ChannelRow>, sqlx::Error> {
    Ok(
        sqlx::query_as("SELECT * FROM notification_channels WHERE id=$1 FOR SHARE")
            .bind(id)
            .fetch_optional(conn)
            .await?
            .filter(dedicated),
    )
}

pub(super) async fn lock_access(
    conn: &mut sqlx::PgConnection,
    account: i64,
) -> Result<bool, sqlx::Error> {
    if crate::core::hold::held_locked(&mut *conn).await?.is_some() {
        return Ok(false);
    }
    sqlx::query("SELECT revision FROM request_portal_policy FOR SHARE")
        .execute(&mut *conn)
        .await?;
    sqlx::query("SELECT lock_request_viewer($1)")
        .bind(account)
        .execute(&mut *conn)
        .await?;
    Ok(true)
}

impl Notifier {
    /// Only a definite pre-delivery refusal is replayable. The SMTP server
    /// may have accepted a message before a transport failure reached us.
    async fn private_letter(
        &self,
        channel: &ChannelRow,
        letter: RequestLetter,
        known: &Known,
    ) -> &'static str {
        let checked = checked_of(channel);
        let Some(mut server) = mail_server(&checked) else {
            return "refused";
        };
        let html = letter
            .body
            .replace('&', "&amp;")
            .replace('<', "&lt;")
            .replace('>', "&gt;")
            .replace('\n', "<br>");
        let Ok(mail) = message::mail(
            &checked,
            letter.subject,
            letter.body,
            format!("<p>{html}</p>"),
        ) else {
            return "refused";
        };
        let Ok(addrs) = self
            .addresses(
                &server.host,
                server.port,
                Scope::of(&channel.destination_by),
                known,
            )
            .await
        else {
            return "refused";
        };
        server.addrs = addrs;
        match tokio::time::timeout(ROUND_BUDGET, self.mail.send(&server, &mail)).await {
            Ok(Ok(_)) => "sent",
            Ok(Err(MailError::Refused(_) | MailError::Transport { handed: false, .. })) => {
                "refused"
            }
            _ => "uncertain",
        }
    }

    /// A fresh, explicit owner action. The portal completes the second half.
    pub async fn invite_request_recipient(
        &self,
        actor: &str,
        account: i64,
        invite: &Invite,
    ) -> Result<bool, sqlx::Error> {
        if !invite.confirm || Scope::of(actor) != Scope::Owner || self.admit_test(actor).is_err() {
            return Ok(false);
        }
        let known = self.known().await;
        let mut tx = self.pool.begin().await?;
        if !lock_access(&mut tx, account).await? {
            return Ok(false);
        }
        let Some(channel) = lock_channel(&mut tx, invite.channel_id).await? else {
            return Ok(false);
        };
        if channel.updated_at != invite.revision {
            return Ok(false);
        }
        let code = uuid::Uuid::new_v4().simple().to_string();
        let digest = crate::face::session::token_sha256(&code);
        let recipient:Option<i64>=sqlx::query_scalar("INSERT INTO request_recipients
             (plex_account_id,generation,portal_revision,channel_id,channel_revision,proof_hash,expires_at)
             SELECT a.plex_account_id,a.generation,p.revision,$2,$3,$4,clock_timestamp()+interval '15 minutes'
             FROM request_viewer_access a CROSS JOIN request_portal_policy p
             WHERE a.allowed AND a.plex_account_id=$1 AND a.seerr_user_id IS NULL
             ON CONFLICT DO NOTHING RETURNING id")
            .bind(account).bind(channel.id).bind(channel.updated_at).bind(digest)
            .fetch_optional(&mut *tx).await?;
        let Some(id) = recipient else {
            return Ok(false);
        };
        let letter = RequestLetter {
            subject: "Confirm email for Singularr Requests".into(),
            body: format!(
                "Sign in with Plex and open My requests, then Updates. Enter this code within 15 minutes.\n\n{code}\n\nIf you did not ask for email, ignore this message."
            ),
        };
        if self.private_letter(&channel, letter, &known).await != "sent" {
            return Ok(false);
        }
        tx.commit().await?;
        let mut log = self.journal.begin(&self.pool).await?;
        log.append_one(event(
            "request_recipient_invited",
            "request_recipient",
            id,
            actor,
            json!({"channel_id":channel.id}),
        ))
        .await?;
        log.commit().await?;
        Ok(true)
    }

    /// Claim first, then validate again while holding the recipient, channel
    /// and access locks through the send. A dropped worker leaves uncertain.
    async fn claim_request_letter(&self) -> Result<Option<(i64, i64)>, sqlx::Error> {
        let mut tx = self.pool.begin().await?;
        if crate::core::hold::held_locked(&mut *tx).await?.is_some() {
            return Ok(None);
        }
        let claim=sqlx::query_as("UPDATE request_updates u SET mail_state='uncertain',attempted_at=clock_timestamp(),attempts=attempts+1
             FROM request_intents i WHERE i.id=u.intent_id AND u.id=(
               SELECT q.id FROM request_updates q WHERE q.mail_state='pending' AND NOT EXISTS(
                 SELECT FROM request_updates earlier WHERE earlier.intent_id=q.intent_id AND earlier.id<q.id
                  AND (earlier.mail_state='pending' OR (earlier.mail_state='uncertain' AND earlier.attempted_at>now()-interval '1 minute')))
               ORDER BY q.id LIMIT 1 FOR UPDATE OF q SKIP LOCKED)
             RETURNING u.id,i.plex_account_id").fetch_optional(&mut *tx).await?;
        tx.commit().await?;
        Ok(claim)
    }

    pub async fn send_request_updates(&self) -> Result<usize, sqlx::Error> {
        let mut count = 0;
        let start = Instant::now();
        let mut known = None;
        while count < 20 && start.elapsed() < ROUND_BUDGET {
            let Some((id, account)) = self.claim_request_letter().await? else {
                break;
            };
            if known.is_none() {
                known = Some(self.known().await)
            }
            let mut tx = self.pool.begin().await?;
            if !lock_access(&mut tx, account).await? {
                break;
            }
            // Lock the physical rows first. A concurrent change must be
            // visible to the fresh access check in the following statement.
            let channel_id: Option<i64> = sqlx::query_scalar(
                "SELECT r.channel_id FROM request_recipients r
                JOIN request_updates u ON u.recipient_id=r.id WHERE u.id=$1 AND r.plex_account_id=$2
                FOR SHARE OF r",
            )
            .bind(id)
            .bind(account)
            .fetch_optional(&mut *tx)
            .await?;
            let mut result = "cancelled";
            if let Some(channel_id) = channel_id
                && let Some(channel) = lock_channel(&mut tx, channel_id).await?
                && let Some(known) = known.as_ref()
            {
                let current:Option<updates::Update>=sqlx::query_as("SELECT d.* FROM request_update_details d
                    JOIN request_updates u ON u.id=d.id
                    JOIN request_current_recipients r ON r.id=u.recipient_id
                    JOIN request_intents i ON i.id=u.intent_id AND i.plex_account_id=r.plex_account_id
                     AND i.viewer_generation=r.generation AND i.portal_revision=r.portal_revision
                    WHERE u.id=$1 AND u.mail_state='uncertain' AND r.verified_at IS NOT NULL
                      AND ((u.attempts=1 AND u.stage NOT IN ('available','unavailable','failed')) OR NOT EXISTS (SELECT FROM request_updates n WHERE n.intent_id=u.intent_id AND n.id>u.id AND n.stage NOT IN ('issueOpened','issueResolved')))
                      AND CASE WHEN u.stage IN ('available','unavailable','failed') THEN r.availability AND r.availability_revision=u.consent_revision
              ELSE r.decisions AND r.decision_revision=u.consent_revision END
                    FOR UPDATE OF u")
                    .bind(id).fetch_optional(&mut *tx).await?;
                if let Some(update) = current {
                    result = self.private_letter(&channel, update.letter(), known).await;
                }
            }
            sqlx::query(
                "UPDATE request_updates SET mail_state=$2 WHERE id=$1 AND mail_state='uncertain'",
            )
            .bind(id)
            .bind(result)
            .execute(&mut *tx)
            .await?;
            tx.commit().await?;
            count += 1;
        }
        Ok(count)
    }
}

/// Optional channel notifications contain the public, scoped projection only.
/// Signed webhook replay retains the outer event ID and every inner update ID.
pub(super) async fn notices(
    pool: &PgPool,
    ids: &[i64],
) -> Result<std::collections::BTreeMap<i64, Notice>, sqlx::Error> {
    let mut result = std::collections::BTreeMap::new();
    for (seq, items) in updates::changes(pool, ids).await? {
        let Some(last) = items.last() else { continue };
        result.insert(
            seq,
            Notice {
                event: "request.updates".into(),
                seq: Some(seq),
                at: last.at,
                kind: Some(last.kind.clone()),
                summary: items
                    .iter()
                    .map(|item| item.event.as_str())
                    .collect::<Vec<_>>()
                    .join(" · "),
                subject: format!("Request #{}", last.request_id),
                title: None,
                facts: Vec::new(),
                link: None,
                journal: json!({"version":1,"updates":items}),
                test: false,
            },
        );
    }
    Ok(result)
}
