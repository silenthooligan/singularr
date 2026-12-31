//! The viewer's private timeline and the installation's request event feed.
//! Both are projections of the same transactional record. Neither reads a raw journal body.
use crate::core::journal::{Journal, event};
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use sqlx::PgPool;
use utoipa::ToSchema;

#[derive(sqlx::FromRow)]
pub struct Update {
    pub id: i64,
    pub intent_id: i64,
    pub stage: String,
    pub happened_at: DateTime<Utc>,
    pub kind: String,
    pub tmdb_id: i64,
    pub title: Option<String>,
    pub is_4k: bool,
    pub episode_number: Option<i32>,
    pub seasons: Vec<i32>,
    pub kept: Vec<i32>,
    pub decision: Option<String>,
}

impl Update {
    pub fn headline(&self) -> &'static str {
        match self.stage.as_str() {
            "created" => "Request received",
            "scopeChanged" => "Some seasons were left out",
            "approved" => "Approved",
            "reopened" => "Still approved",
            "declined" => "Declined",
            "withdrawn" => "Withdrawn",
            "issueOpened" => "Problem reported",
            "issueResolved" => "Problem resolved",
            "downloading" => "Downloading",
            "importing" => "Adding to the library",
            "available" => "Ready to watch",
            "unavailable" => "No longer available",
            _ => "Delivery needs attention",
        }
    }
    pub fn subject(&self) -> String {
        let title = self
            .title
            .as_deref()
            .filter(|t| t.len() <= 240 && !t.trim().is_empty() && !t.chars().any(char::is_control))
            .unwrap_or(if self.kind == "movie" {
                "Movie"
            } else {
                "Series"
            });
        let quality = if self.is_4k { "4K" } else { "HD" };
        let scope = if let (Some(episode), [s]) = (self.episode_number, self.seasons.as_slice()) {
            format!(" · S{s:02}E{episode:02}")
        } else if !self.seasons.is_empty() {
            let requested = if self.kept.is_empty()
                || matches!(self.stage.as_str(), "created" | "declined" | "scopeChanged")
            {
                &self.seasons
            } else {
                &self.kept
            };
            format!(" · {}", season_list(requested))
        } else {
            String::new()
        };
        format!("{title}{scope} · {quality}")
    }
    pub fn summary(&self) -> String {
        let why = match self.decision.as_deref() {
            Some("rollingLimit") => {
                "Your request allowance has been used. Try again when it renews."
            }
            Some("seasonLimit") => "Your limit for this series has been reached.",
            Some("alreadyHeld") => "A previous request already covers this selection.",
            Some("disabled") => "This type of request is turned off for your account.",
            _ => "Open My requests for details.",
        };
        match self.stage.as_str() {
            "scopeChanged" => format!("Kept {}. {why}", season_list(&self.kept)),
            "declined" => why.into(),
            "approved" if self.decision.as_deref() == Some("automaticApproval") => {
                "Your household rules approved this request automatically.".into()
            }
            "approved" => "Your request was approved. Follow its progress in My requests.".into(),
            "created" => "Check My requests for the decision.".into(),
            "withdrawn" => "This request has been withdrawn.".into(),
            "issueOpened" => "The owner can now check your report.".into(),
            "issueResolved" => "The owner marked your report resolved. Check the title and report again if necessary.".into(),
            "reopened" => {
                "Your selection is approved again. Singularr can look for another release.".into()
            }
            "downloading" => "Your selection is downloading.".into(),
            "importing" => "Your selection is being added to the library.".into(),
            "available" => "Your media server has listed this selection.".into(),
            "unavailable" => "Your media server no longer lists the full selection.".into(),
            _ => "The server owner can check this request. You do not need to submit it again."
                .into(),
        }
    }
}

fn season_list(seasons: &[i32]) -> String {
    seasons
        .iter()
        .map(|n| {
            if *n == 0 {
                "Specials".into()
            } else {
                format!("S{n:02}")
            }
        })
        .collect::<Vec<_>>()
        .join(", ")
}

#[derive(Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct RequestUpdate {
    pub version: u8,
    /// Stable across delivery attempts. De-duplicate by this ID within the installation.
    pub id: String,
    pub cursor: i64,
    pub request_id: i64,
    pub event: String,
    pub at: DateTime<Utc>,
    pub kind: String,
    pub tmdb_id: i64,
    pub is_4k: bool,
    pub seasons: Vec<i32>,
    pub kept: Vec<i32>,
    pub episode_number: Option<i32>,
    /// Only provided on the owner feed. A retry rechecks consent and freshness.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub can_replay: Option<bool>,
    pub mail_state: String,
    pub attempts: i32,
    pub attempted_at: Option<DateTime<Utc>>,
}

#[derive(sqlx::FromRow)]
struct FeedRow {
    #[sqlx(default)]
    can_replay: Option<bool>,
    event_id: i64,
    #[sqlx(flatten)]
    update: Update,
    mail_state: String,
    attempts: i32,
    attempted_at: Option<DateTime<Utc>>,
}

pub async fn feed(pool: &PgPool, after: i64) -> Result<Vec<RequestUpdate>, sqlx::Error> {
    feed_for(pool, after, false).await
}
pub async fn feed_for(
    pool: &PgPool,
    after: i64,
    owner: bool,
) -> Result<Vec<RequestUpdate>, sqlx::Error> {
    let rows: Vec<FeedRow> =
        sqlx::query_as("SELECT d.*,CASE WHEN $2 THEN d.mail_state='refused'
             AND NOT EXISTS (SELECT FROM request_updates n WHERE n.intent_id=d.intent_id AND n.id>d.id AND n.stage NOT IN ('issueOpened','issueResolved'))
             AND (EXISTS (SELECT FROM request_current_recipients r WHERE r.id=u.recipient_id AND r.verified_at IS NOT NULL
             AND CASE WHEN u.stage IN ('available','unavailable','failed') THEN r.availability AND r.availability_revision=u.consent_revision
             ELSE r.decisions AND r.decision_revision=u.consent_revision END)
             OR EXISTS (SELECT FROM request_letters l JOIN request_current_addresses a USING (plex_account_id) WHERE l.update_id=u.id)) END AS can_replay
             FROM request_update_details d JOIN request_updates u ON u.id=d.id WHERE d.id>$1 ORDER BY d.id LIMIT 100")
            .bind(after).bind(owner)
            .fetch_all(pool)
            .await?;
    Ok(rows.into_iter().map(RequestUpdate::from).collect())
}

impl From<FeedRow> for RequestUpdate {
    fn from(r: FeedRow) -> Self {
        let u = r.update;
        RequestUpdate {
            version: 1,
            id: format!("request-update-{}", u.id),
            cursor: u.id,
            request_id: u.intent_id,
            event: format!("request.{}", u.stage),
            at: u.happened_at,
            kind: u.kind,
            tmdb_id: u.tmdb_id,
            is_4k: u.is_4k,
            seasons: u.seasons,
            kept: u.kept,
            episode_number: u.episode_number,
            can_replay: r.can_replay,
            mail_state: r.mail_state,
            attempts: r.attempts,
            attempted_at: r.attempted_at,
        }
    }
}

pub(crate) async fn changes(
    pool: &PgPool,
    ids: &[i64],
) -> Result<std::collections::BTreeMap<i64, Vec<RequestUpdate>>, sqlx::Error> {
    let mut result = std::collections::BTreeMap::<i64, Vec<RequestUpdate>>::new();
    if ids.is_empty() {
        return Ok(result);
    }
    let rows: Vec<FeedRow> =
        sqlx::query_as("SELECT * FROM request_update_details WHERE event_id=ANY($1) ORDER BY id")
            .bind(ids)
            .fetch_all(pool)
            .await?;
    for r in rows {
        result.entry(r.event_id).or_default().push(r.into());
    }
    Ok(result)
}

pub async fn one(pool: &PgPool, id: i64) -> Result<Option<Update>, sqlx::Error> {
    sqlx::query_as("SELECT * FROM request_update_details WHERE id=$1")
        .bind(id)
        .fetch_optional(pool)
        .await
}

#[derive(sqlx::FromRow)]
pub struct MailSettings {
    pub id: i64,
    pub verified: bool,
    pub decisions: bool,
    pub availability: bool,
}

pub async fn inbox(
    pool: &PgPool,
    token: &str,
    before: Option<i64>,
) -> Result<(Vec<Update>, Option<MailSettings>), sqlx::Error> {
    let mut tx = super::as_session(pool, token).await?;
    let items=sqlx::query_as("SELECT * FROM face_request_updates WHERE ($1::bigint IS NULL OR id<$1) ORDER BY id DESC LIMIT 31")
        .bind(before).fetch_all(&mut *tx).await?;
    let settings = sqlx::query_as("SELECT * FROM face_request_mail")
        .fetch_optional(&mut *tx)
        .await?;
    tx.commit().await?;
    Ok((items, settings))
}

pub async fn choose(
    pool: &PgPool,
    token: &str,
    id: i64,
    proof: Option<&str>,
    decisions: bool,
    availability: bool,
) -> Result<bool, sqlx::Error> {
    let mut tx = super::as_session(pool, token).await?;
    match sqlx::query("INSERT INTO request_mail_choices(recipient,proof,decisions,availability) VALUES($1,$2,$3,$4)")
        .bind(id).bind(proof).bind(decisions).bind(availability).execute(&mut *tx).await {
        Ok(_)=>{tx.commit().await?;Ok(true)}
        Err(sqlx::Error::Database(e)) if e.code().as_deref()==Some("28000")=> Ok(false),
        Err(e)=>Err(e),
    }
}

/// Mail can only be retried on a definite refusal. A later outcome of the
/// same request supersedes it. No request, grant, search or import is changed.
pub async fn replay(
    pool: &PgPool,
    journal: &Journal,
    actor: &str,
    id: i64,
    attempts: i32,
) -> Result<bool, sqlx::Error> {
    let mut tx = journal.begin(pool).await?;
    let result=sqlx::query("UPDATE request_updates u SET mail_state='pending'
        WHERE id=$1 AND attempts=$2 AND mail_state='refused'
        AND NOT EXISTS (SELECT FROM request_updates n WHERE n.intent_id=u.intent_id AND n.id>u.id AND n.stage NOT IN ('issueOpened','issueResolved'))
        AND EXISTS (SELECT FROM request_current_recipients r WHERE r.id=u.recipient_id AND r.verified_at IS NOT NULL
          AND CASE WHEN u.stage IN ('available','unavailable','failed') THEN r.availability AND r.availability_revision=u.consent_revision
              ELSE r.decisions AND r.decision_revision=u.consent_revision END)")
        .bind(id).bind(attempts).execute(tx.conn()).await?;
    if result.rows_affected() != 1 && !super::letters::retry(tx.conn(), id, attempts).await? {
        return Ok(false);
    }
    tx.append_one(event(
        "request_mail_retried",
        "request_update",
        id,
        actor,
        serde_json::json!({"after_attempt":attempts}),
    ))
    .await?;
    tx.commit().await?;
    Ok(true)
}

#[derive(Deserialize, ToSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Invite {
    pub channel_id: i64,
    pub revision: DateTime<Utc>,
    pub confirm: bool,
}

#[derive(Serialize, ToSchema)]
pub struct RequestLetter {
    pub subject: String,
    pub body: String,
}

impl Update {
    pub fn letter(&self) -> RequestLetter {
        RequestLetter {
            subject: format!("{} · {}", self.headline(), self.subject()),
            body: format!(
                "{}\n\nSingularr Requests · Request #{} · Update #{}",
                self.summary(),
                self.intent_id,
                self.id
            ),
        }
    }
}

#[derive(Serialize, ToSchema, sqlx::FromRow)]
#[serde(rename_all = "camelCase")]
pub struct RequestRecipient {
    pub id: i64,
    pub account: String,
    pub channel_id: i64,
    pub current: bool,
    pub verified: bool,
    pub decisions: bool,
    pub availability: bool,
    pub expires_at: DateTime<Utc>,
}

pub async fn recipients(pool: &PgPool) -> Result<Vec<RequestRecipient>, sqlx::Error> {
    sqlx::query_as(
        "SELECT r.id,r.plex_account_id::text AS account,r.channel_id,
      c.id IS NOT NULL AND (r.verified_at IS NOT NULL OR r.expires_at>now()) AS current,
      r.verified_at IS NOT NULL AS verified,r.decisions,r.availability,r.expires_at
      FROM request_recipients r LEFT JOIN request_current_recipients c USING(id) ORDER BY r.id",
    )
    .fetch_all(pool)
    .await
}

pub async fn remove(
    pool: &PgPool,
    journal: &Journal,
    actor: &str,
    id: i64,
) -> Result<bool, sqlx::Error> {
    let mut tx = journal.begin(pool).await?;
    let deleted = sqlx::query("DELETE FROM request_recipients WHERE id=$1")
        .bind(id)
        .execute(tx.conn())
        .await?;
    if deleted.rows_affected() != 1 {
        return Ok(false);
    }
    sqlx::query("UPDATE request_updates SET mail_state='cancelled' WHERE recipient_id=$1 AND mail_state IN ('pending','refused')")
      .bind(id).execute(tx.conn()).await?;
    tx.append_one(event(
        "request_recipient_removed",
        "request_recipient",
        id,
        actor,
        serde_json::json!({}),
    ))
    .await?;
    tx.commit().await?;
    Ok(true)
}

#[derive(sqlx::FromRow)]
pub struct ViewerDecision {
    pub intent_id: i64,
    pub withdrawn: bool,
    pub can_withdraw: bool,
    pub verdict: Option<String>,
    pub charged: Option<String>,
    pub remaining: Option<String>,
    pub days: Option<String>,
    pub season_cap: Option<String>,
    pub preferred_edition: Option<String>,
    pub approved_edition: Option<String>,
    pub asked: Vec<i32>,
    pub kept: Vec<i32>,
}

pub async fn viewer_decisions(
    pool: &PgPool,
    token: &str,
    ids: &[i64],
) -> Result<Vec<ViewerDecision>, sqlx::Error> {
    let mut tx = super::as_session(pool, token).await?;
    let rows = sqlx::query_as("SELECT * FROM face_request_decisions WHERE intent_id=ANY($1)")
        .bind(ids)
        .fetch_all(&mut *tx)
        .await?;
    tx.commit().await?;
    Ok(rows)
}

pub async fn withdraw(pool: &PgPool, token: &str, id: i64) -> Result<bool, sqlx::Error> {
    let mut tx = super::as_session(pool, token).await?;
    match sqlx::query("INSERT INTO request_withdrawals(intent_id) VALUES($1)")
        .bind(id)
        .execute(&mut *tx)
        .await
    {
        Ok(_) => {
            tx.commit().await?;
            Ok(true)
        }
        Err(sqlx::Error::Database(e))
            if matches!(e.code().as_deref(), Some("28000" | "23505" | "55P03")) =>
        {
            Ok(false)
        }
        Err(e) => Err(e),
    }
}

#[derive(sqlx::FromRow, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct RequestIssue {
    id: i64,
    request_id: i64,
    category: String,
    title: Option<String>,
    kind: String,
    is_4k: bool,
    seasons: Vec<i32>,
    episode: Option<i32>,
    viewer: String,
    reported_at: DateTime<Utc>,
    resolved_at: Option<DateTime<Utc>>,
}

pub async fn issues(pool: &PgPool, after: i64) -> Result<Vec<RequestIssue>, sqlx::Error> {
    sqlx::query_as("SELECT r.id,i.id AS request_id,r.category,i.title,i.kind,i.is_4k,n.seasons,n.episode,
        i.display_name AS viewer,r.reported_at,r.resolved_at
        FROM request_issues r JOIN request_intents i ON i.id=r.intent_id JOIN native_requests n USING(intent_id)
        WHERE r.id>$1 AND r.resolved_at IS NULL ORDER BY r.id LIMIT 100")
        .bind(after).fetch_all(pool).await
}

#[derive(sqlx::FromRow)]
pub struct PersonalIssue {
    pub intent_id: i64,
    pub category: Option<String>,
    pub resolved_at: Option<DateTime<Utc>>,
}
pub async fn personal_issues(
    pool: &PgPool,
    token: &str,
    ids: &[i64],
) -> Result<Vec<PersonalIssue>, sqlx::Error> {
    let mut tx = super::as_session(pool, token).await?;
    let rows = sqlx::query_as("SELECT * FROM face_request_issues WHERE intent_id=ANY($1)")
        .bind(ids)
        .fetch_all(&mut *tx)
        .await?;
    tx.commit().await?;
    Ok(rows)
}
pub async fn report(
    pool: &PgPool,
    token: &str,
    id: i64,
    category: &str,
) -> Result<bool, sqlx::Error> {
    let mut tx = super::as_session(pool, token).await?;
    match sqlx::query("INSERT INTO request_issues(intent_id,category) VALUES ($1,$2)")
        .bind(id)
        .bind(category)
        .execute(&mut *tx)
        .await
    {
        Ok(_) => {
            tx.commit().await?;
            Ok(true)
        }
        Err(sqlx::Error::Database(e))
            if matches!(
                e.code().as_deref(),
                Some("23514" | "28000" | "23505" | "55P03")
            ) =>
        {
            Ok(false)
        }
        Err(e) => Err(e),
    }
}

async fn issue_event(
    tx: &mut crate::core::journal::JournalTx,
    id: i64,
    intent: i64,
    actor: &str,
    stage: &str,
) -> Result<(), sqlx::Error> {
    let row = tx
        .append_one(event(
            "request_issue_changed",
            "request_intent",
            intent,
            actor,
            serde_json::json!({"issue":id,"stage":stage}),
        ))
        .await?;
    // Issue alerts belong in the inbox and signed feed. They are not an opt-in to mail.
    sqlx::query(
        "INSERT INTO request_updates(event_id,intent_id,stage,happened_at)
        SELECT id,$1,$2,at FROM events WHERE id=$3",
    )
    .bind(intent)
    .bind(stage)
    .bind(row.id)
    .execute(tx.conn())
    .await?;
    Ok(())
}

async fn announce(tx: &mut crate::core::journal::JournalTx, id: i64) -> Result<(), sqlx::Error> {
    let pending: Option<i64> = sqlx::query_scalar(
        "UPDATE request_issues SET announced_at=clock_timestamp()
        WHERE id=$1 AND announced_at IS NULL RETURNING intent_id",
    )
    .bind(id)
    .fetch_optional(tx.conn())
    .await?;
    if let Some(intent) = pending {
        issue_event(tx, id, intent, "requests:viewer", "issueOpened").await?;
    }
    Ok(())
}

pub async fn publish_issues(pool: &PgPool, journal: &Journal) -> Result<(), sqlx::Error> {
    let ids: Vec<i64> = sqlx::query_scalar(
        "SELECT id FROM request_issues WHERE announced_at IS NULL ORDER BY id LIMIT 100",
    )
    .fetch_all(pool)
    .await?;
    if ids.is_empty() {
        return Ok(());
    }
    let mut tx = journal.begin(pool).await?;
    for id in ids {
        announce(&mut tx, id).await?;
    }
    tx.commit().await?;
    Ok(())
}

pub async fn resolve(
    pool: &PgPool,
    journal: &Journal,
    actor: &str,
    id: i64,
    request: i64,
) -> Result<bool, sqlx::Error> {
    let mut tx = journal.begin(pool).await?;
    let closed = sqlx::query(
        "UPDATE request_issues SET resolved_at=clock_timestamp()
        WHERE id=$1 AND intent_id=$2 AND resolved_at IS NULL",
    )
    .bind(id)
    .bind(request)
    .execute(tx.conn())
    .await?
    .rows_affected();
    if closed != 1 {
        return Ok(false);
    }
    announce(&mut tx, id).await?;
    issue_event(&mut tx, id, request, actor, "issueResolved").await?;
    tx.commit().await?;
    Ok(true)
}
