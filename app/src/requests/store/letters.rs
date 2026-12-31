//! Email to the people who request (migration 0168): the owner's rules, the people's sealed
//! addresses, and the letters that wait.
//!
//! - The request site writes its viewer's address sealed with the public key the database gives
//!   it, and reads back only the address's first letter and domain.
//! - The full process alone opens an address, for the one mail it is about to send.
//! - A letter is marked uncertain before it goes. Only one that surely did not go is tried again.
use chrono::{DateTime, Utc};
use singularr_connector_notifications::letter::Words;
use singularr_platform::sealed_box;
use sqlx::PgPool;
use sqlx::types::Json;
use std::collections::BTreeMap;

/// What a person's address is sealed for: the person.
pub fn context(account: i64) -> String {
    format!("singularr/request-address/v1\0{account}")
}

/// An address as its owner recognizes it and nobody else learns it: `s…@example.org`.
pub fn masked(address: &str) -> Option<String> {
    let (local, domain) = address.split_once('@')?;
    let first = local.chars().next()?;
    (!domain.is_empty()).then(|| format!("{first}\u{2026}@{domain}"))
}

/// What a signed-in person can choose about their email. None: this installation sends none, or
/// this person's requests are not Singularr's own.
#[derive(Debug, Clone, PartialEq, Eq, sqlx::FromRow)]
pub struct Mine {
    public_key: Vec<u8>,
    /// Their address as [`masked`]. None: it comes with their next sign-in.
    pub shown: Option<String>,
    pub decisions: Option<bool>,
    pub ready: Option<bool>,
    /// Whether the owner sends any email of the two kinds.
    pub tells_decisions: bool,
    pub tells_ready: bool,
}

#[cfg(test)]
impl Mine {
    pub fn for_test(shown: Option<&str>) -> Mine {
        Mine {
            public_key: vec![0; 32],
            shown: shown.map(Into::into),
            decisions: shown.map(|_| true),
            ready: shown.map(|_| true),
            tells_decisions: true,
            tells_ready: true,
        }
    }
}

pub async fn of_session(pool: &PgPool, token: &str) -> Result<Option<Mine>, sqlx::Error> {
    let mut tx = super::as_session(pool, token).await?;
    let mine = sqlx::query_as("SELECT * FROM face_request_letters")
        .fetch_optional(&mut *tx)
        .await?;
    tx.commit().await?;
    Ok(mine)
}

/// False: the database refused the choice.
fn taken(made: Result<sqlx::postgres::PgQueryResult, sqlx::Error>) -> Result<bool, sqlx::Error> {
    match made {
        Ok(_) => Ok(true),
        Err(sqlx::Error::Database(e))
            if matches!(e.code().as_deref(), Some("28000" | "23514" | "55P03")) =>
        {
            Ok(false)
        }
        Err(e) => Err(e),
    }
}

/// Keep the address the person's own sign-in gave, when this installation sends letters. The
/// address is sealed here and dropped. False: it is not kept.
pub async fn keep_address(
    pool: &PgPool,
    token: &str,
    account: i64,
    address: &str,
    origin: &str,
) -> Result<bool, sqlx::Error> {
    let Some(shown) = masked(address) else {
        return Ok(false);
    };
    let mut tx = super::as_session(pool, token).await?;
    let mine: Option<Mine> = sqlx::query_as("SELECT * FROM face_request_letters")
        .fetch_optional(&mut *tx)
        .await?;
    let Some(sealed) = mine.and_then(|m| {
        sealed_box::seal(
            &m.public_key,
            context(account).as_bytes(),
            address.as_bytes(),
        )
        .ok()
    }) else {
        return Ok(false);
    };
    let made = sqlx::query(
        "INSERT INTO request_letter_choices (action, sealed, shown, origin)
         VALUES ('address', $1, $2, $3)",
    )
    .bind(sealed)
    .bind(shown)
    .bind(origin)
    .execute(&mut *tx)
    .await;
    let kept = taken(made)?;
    if kept {
        tx.commit().await?;
    }
    Ok(kept)
}

/// Which letters the signed-in person wants. Both off: none.
pub async fn choose(
    pool: &PgPool,
    token: &str,
    decisions: bool,
    ready: bool,
) -> Result<bool, sqlx::Error> {
    let mut tx = super::as_session(pool, token).await?;
    let made = sqlx::query(
        "INSERT INTO request_letter_choices (action, decisions, ready) VALUES ('choose', $1, $2)",
    )
    .bind(decisions)
    .bind(ready)
    .execute(&mut *tx)
    .await;
    let saved = taken(made)?;
    if saved {
        tx.commit().await?;
    }
    Ok(saved)
}

/// The owner's rules as saved.
#[derive(Debug, Clone, sqlx::FromRow)]
pub struct Rules {
    pub channel_id: Option<i64>,
    pub letters: Vec<String>,
    pub notices: Vec<String>,
    pub look: String,
    pub own_html: Option<String>,
    pub words: Json<BTreeMap<String, Words>>,
    pub revision: i64,
}

const RULES: &str = "SELECT channel_id, letters, notices, look, own_html, words, revision
     FROM request_letter_settings";

pub async fn rules(pool: &PgPool) -> Result<Rules, sqlx::Error> {
    sqlx::query_as(RULES).fetch_one(pool).await
}

/// Save the rules over the revision they were read at. False: somebody saved others since.
pub async fn save(
    conn: &mut sqlx::PgConnection,
    rules: &Rules,
    actor: &str,
) -> Result<bool, sqlx::Error> {
    let saved = sqlx::query(
        "UPDATE request_letter_settings SET channel_id=$1, letters=$2, notices=$3, look=$4,
             own_html=$5, words=$6, revision=revision+1, updated_at=now(), updated_by=$7
         WHERE revision=$8",
    )
    .bind(rules.channel_id)
    .bind(&rules.letters)
    .bind(&rules.notices)
    .bind(&rules.look)
    .bind(&rules.own_html)
    .bind(&rules.words)
    .bind(actor)
    .bind(rules.revision)
    .execute(conn)
    .await?;
    Ok(saved.rows_affected() == 1)
}

/// How many of the people who can ask get email, chose none, or have to sign in once first.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, sqlx::FromRow)]
pub struct People {
    pub reached: i64,
    pub chose_none: i64,
    pub waiting: i64,
}

pub async fn people(pool: &PgPool) -> Result<People, sqlx::Error> {
    sqlx::query_as(
        "SELECT count(*) FILTER (WHERE d.decisions OR d.ready) AS reached,
                count(*) FILTER (WHERE NOT (d.decisions OR d.ready)) AS chose_none,
                count(*) FILTER (WHERE d.plex_account_id IS NULL) AS waiting
         FROM request_viewer_access a
         LEFT JOIN request_current_addresses d USING (plex_account_id)
         WHERE a.allowed AND a.seerr_user_id IS NULL",
    )
    .fetch_one(pool)
    .await
}

/// The public key the request site seals with. Addresses sealed for another key cannot be opened
/// any more: they go, and come again with the next sign-in.
pub async fn set_public_key(pool: &PgPool, key: &[u8; 32]) -> Result<(), sqlx::Error> {
    let mut tx = pool.begin().await?;
    let changed = sqlx::query(
        "UPDATE request_letter_settings SET public_key=$1 WHERE public_key IS DISTINCT FROM $1",
    )
    .bind(key.as_slice())
    .execute(&mut *tx)
    .await?;
    if changed.rows_affected() > 0 {
        sqlx::query("DELETE FROM request_addresses")
            .execute(&mut *tx)
            .await?;
    }
    tx.commit().await
}

/// A letter taken to be sent.
#[derive(Debug, Clone, Copy, sqlx::FromRow)]
pub(crate) struct Claimed {
    pub id: i64,
    pub account: i64,
    pub attempts: i32,
}

/// Take the letter that is due first and mark it uncertain. A worker that stops now leaves it
/// so, and it is not sent again.
pub(crate) async fn claim(pool: &PgPool) -> Result<Option<Claimed>, sqlx::Error> {
    let mut tx = pool.begin().await?;
    if crate::core::hold::held_locked(&mut *tx).await?.is_some() {
        return Ok(None);
    }
    let claimed = sqlx::query_as(
        "UPDATE request_letters SET state='uncertain', attempts=attempts+1,
                attempted_at=clock_timestamp()
         WHERE id=(SELECT q.id FROM request_letters q WHERE q.state='pending' AND q.next_at<=now()
                   ORDER BY q.next_at, q.id LIMIT 1 FOR UPDATE SKIP LOCKED)
         RETURNING id, plex_account_id AS account, attempts",
    )
    .fetch_optional(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok(claimed)
}

/// What a letter says, and to whom, as it is just before the send.
#[derive(sqlx::FromRow)]
pub(crate) struct Due {
    #[sqlx(flatten)]
    pub update: super::updates::Update,
    pub year: Option<i32>,
    pub person: Option<String>,
    pub edition: Option<String>,
    pub sealed: Vec<u8>,
    pub origin: String,
}

/// The letter, when it is still wanted and still true: the person has the access they signed in
/// with, wants this kind, the owner still sends it, and no later update of the request says more.
/// A download that failed and is tried again takes nothing back from an approval.
pub(crate) async fn due(
    conn: &mut sqlx::PgConnection,
    letter: i64,
) -> Result<Option<Due>, sqlx::Error> {
    sqlx::query_as(
        "SELECT d.*, i.year, i.display_name AS person, a.sealed, a.origin,
                coalesce((SELECT n.approved_edition FROM native_requests n
                          WHERE n.intent_id=i.id AND n.state<>'declined'), i.preferred_edition)
                    AS edition
         FROM request_letters l
         JOIN request_update_details d ON d.id=l.update_id
         JOIN request_intents i ON i.id=d.intent_id AND i.plex_account_id=l.plex_account_id
         JOIN request_current_addresses a ON a.plex_account_id=l.plex_account_id
             AND a.generation=i.viewer_generation AND a.portal_revision=i.portal_revision
         JOIN request_letter_server v
             ON request_update_kind(d.stage, d.decision)=ANY(v.letters)
         WHERE l.id=$1 AND l.state='uncertain'
           AND CASE WHEN request_kind_is_ready(d.stage) THEN a.ready ELSE a.decisions END
           AND (d.stage='issueResolved' OR NOT EXISTS (
               SELECT FROM request_updates n WHERE n.intent_id=d.intent_id AND n.id>d.id
               AND n.stage NOT IN ('downloading','importing','issueOpened','issueResolved')
               AND NOT (d.stage IN ('approved','scopeChanged') AND n.stage IN ('failed','reopened'))))",
    )
    .bind(letter)
    .fetch_optional(conn)
    .await
}

/// How a letter ended: `sent`, `refused`, `cancelled` or, when that is not known, `uncertain`.
pub(crate) async fn ended(
    pool: &PgPool,
    letter: i64,
    state: &str,
    fell_back: bool,
) -> Result<(), sqlx::Error> {
    sqlx::query(
        "UPDATE request_letters SET state=$2, fell_back=$3 WHERE id=$1 AND state='uncertain'",
    )
    .bind(letter)
    .bind(state)
    .bind(fell_back)
    .execute(pool)
    .await?;
    Ok(())
}

/// The mail server surely did not take the letter: it goes again after `seconds`.
pub(crate) async fn again(pool: &PgPool, letter: i64, seconds: i64) -> Result<(), sqlx::Error> {
    sqlx::query(
        "UPDATE request_letters SET state='pending', next_at=now()+make_interval(secs => $2::float8)
         WHERE id=$1 AND state='uncertain'",
    )
    .bind(letter)
    .bind(seconds)
    .execute(pool)
    .await?;
    Ok(())
}

/// An address that does not open is of no use: the person's next sign-in brings it again.
pub(crate) async fn forget(pool: &PgPool, account: i64) -> Result<(), sqlx::Error> {
    sqlx::query("DELETE FROM request_addresses WHERE plex_account_id=$1")
        .bind(account)
        .execute(pool)
        .await?;
    Ok(())
}

/// When the next letter is due.
pub(crate) async fn next_due(pool: &PgPool) -> Result<Option<DateTime<Utc>>, sqlx::Error> {
    sqlx::query_scalar("SELECT min(next_at) FROM request_letters WHERE state='pending'")
        .fetch_one(pool)
        .await
}

/// A refused letter goes again when the owner says so and it is still the last word on its
/// request. `attempts` is what the owner saw.
pub(crate) async fn retry(
    conn: &mut sqlx::PgConnection,
    update: i64,
    attempts: i32,
) -> Result<bool, sqlx::Error> {
    let done = sqlx::query(
        "UPDATE request_letters l SET state='pending', next_at=now()
         WHERE l.update_id=$1 AND l.attempts=$2 AND l.state='refused'
           AND EXISTS (SELECT FROM request_current_addresses a
                       WHERE a.plex_account_id=l.plex_account_id)
           AND NOT EXISTS (SELECT FROM request_updates u JOIN request_updates n
                   ON n.intent_id=u.intent_id AND n.id>u.id
                   AND n.stage NOT IN ('issueOpened','issueResolved')
               WHERE u.id=l.update_id)",
    )
    .bind(update)
    .bind(attempts)
    .execute(conn)
    .await?;
    Ok(done.rows_affected() == 1)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_shown_address_names_its_first_letter_and_its_domain() {
        assert_eq!(masked("sam@example.org").unwrap(), "s\u{2026}@example.org");
        assert_eq!(masked("s@example.org").unwrap(), "s\u{2026}@example.org");
        for bad in ["", "sam", "@example.org", "sam@"] {
            assert_eq!(masked(bad), None, "{bad}");
        }
        assert_ne!(context(1), context(11));
    }
}
