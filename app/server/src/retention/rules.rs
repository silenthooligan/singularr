//! The owner's rules for one library: what leaves, after how long, and how many a day.
use chrono::{DateTime, Utc};
use sqlx::{PgConnection, PgPool};

pub const OFF: &str = "off";
pub const TRIAL: &str = "trial";
pub const ON: &str = "on";

pub const REQUESTED: &str = "requested";
pub const EVERYTHING: &str = "everything";

#[derive(Debug, Clone, PartialEq, sqlx::FromRow)]
pub struct Saved {
    pub library_id: String,
    pub mode: String,
    pub scope: String,
    pub watched_days: Option<i32>,
    pub unplayed_days: Option<i32>,
    pub notice_days: i32,
    pub daily_limit: i32,
    pub revision: i64,
    pub changed_by: String,
    pub changed_at: DateTime<Utc>,
    pub passed_at: Option<DateTime<Utc>>,
    pub problem: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Rules {
    pub mode: String,
    /// `requested`: what viewers asked for and the owner did not; `everything`.
    pub scope: String,
    /// Days after the last play once every file was watched. None: watched is no reason.
    pub watched_days: Option<i32>,
    /// Days without a play. None: unplayed is no reason.
    pub unplayed_days: Option<i32>,
    /// The least days on the list before a title goes.
    pub notice_days: i32,
    /// Removals in any 24 hours.
    pub daily_limit: i32,
}

impl Default for Rules {
    fn default() -> Rules {
        Rules {
            mode: OFF.into(),
            scope: REQUESTED.into(),
            watched_days: Some(3),
            unplayed_days: Some(120),
            notice_days: 7,
            daily_limit: 5,
        }
    }
}

impl Rules {
    /// Why they cannot be saved.
    pub fn refused(&self) -> Option<&'static str> {
        if ![OFF, TRIAL, ON].contains(&self.mode.as_str()) {
            Some("Choose off, trial or on.")
        } else if ![REQUESTED, EVERYTHING].contains(&self.scope.as_str()) {
            Some("Choose what viewers requested, or everything.")
        } else if self.watched_days.is_some_and(|d| !(0..=365).contains(&d)) {
            Some("Choose from 0 to 365 days after a title was watched.")
        } else if self
            .unplayed_days
            .is_some_and(|d| !(30..=3650).contains(&d))
        {
            Some("Choose from 30 to 3650 days without a play.")
        } else if self.mode != OFF && self.watched_days.is_none() && self.unplayed_days.is_none() {
            Some("Choose at least one reason: watched or unplayed.")
        } else if !(1..=90).contains(&self.notice_days) {
            Some("Choose from 1 to 90 days of notice.")
        } else if !(1..=100).contains(&self.daily_limit) {
            Some("Choose from 1 to 100 removals a day.")
        } else {
            None
        }
    }
}

pub async fn read(conn: &mut PgConnection, library: &str) -> Result<Option<Saved>, sqlx::Error> {
    sqlx::query_as("SELECT * FROM library_retention WHERE library_id=$1")
        .bind(library)
        .fetch_optional(conn)
        .await
}

/// The libraries with rules, those passed longest ago first.
pub async fn active(pool: &PgPool) -> Result<Vec<Saved>, sqlx::Error> {
    sqlx::query_as(
        "SELECT r.* FROM library_retention r JOIN defined_libraries d ON d.id=r.library_id
         WHERE r.mode<>'off' AND NOT d.archived ORDER BY r.passed_at NULLS FIRST,r.library_id",
    )
    .fetch_all(pool)
    .await
}

/// Save the rules over the revision they were read at (0: none saved yet). None when another change
/// came first. Turned on, every title gets its whole notice again. Turned off, the list goes.
pub async fn save(
    conn: &mut PgConnection,
    library: &str,
    revision: i64,
    to: &Rules,
    actor: &str,
) -> Result<Option<Saved>, sqlx::Error> {
    let before = read(&mut *conn, library).await?;
    let saved: Option<Saved> = sqlx::query_as(if revision == 0 {
        "INSERT INTO library_retention(library_id,mode,scope,watched_days,unplayed_days,notice_days,
            daily_limit,changed_by) SELECT $1,$3,$4,$5,$6,$7,$8,$9 WHERE $2=0
         ON CONFLICT(library_id) DO NOTHING RETURNING *"
    } else {
        "UPDATE library_retention SET mode=$3,scope=$4,watched_days=$5,unplayed_days=$6,
            notice_days=$7,daily_limit=$8,changed_by=$9,changed_at=now(),revision=revision+1,
            problem=NULL,passed_at=NULL
         WHERE library_id=$1 AND revision=$2 RETURNING *"
    })
    .bind(library)
    .bind(revision)
    .bind(&to.mode)
    .bind(&to.scope)
    .bind(to.watched_days)
    .bind(to.unplayed_days)
    .bind(to.notice_days)
    .bind(to.daily_limit)
    .bind(actor)
    .fetch_optional(&mut *conn)
    .await?;
    if saved.is_none() {
        return Ok(None);
    }
    if to.mode == OFF {
        sqlx::query("DELETE FROM library_leaving WHERE library_id=$1 AND removing_at IS NULL")
            .bind(library)
            .execute(&mut *conn)
            .await?;
    } else if to.mode == ON && before.is_some_and(|b| b.mode != ON) {
        sqlx::query(
            "UPDATE library_leaving SET listed_at=now(),
                leaves_at=greatest(leaves_at,now()+make_interval(days=>$2))
             WHERE library_id=$1 AND removing_at IS NULL",
        )
        .bind(library)
        .bind(to.notice_days)
        .execute(&mut *conn)
        .await?;
    }
    Ok(saved)
}

/// The end of a pass, and why it removed nothing.
pub async fn passed(
    pool: &PgPool,
    library: &str,
    revision: i64,
    problem: Option<&str>,
) -> Result<(), sqlx::Error> {
    sqlx::query(
        "UPDATE library_retention SET passed_at=now(),problem=$3 WHERE library_id=$1 AND revision=$2",
    )
    .bind(library)
    .bind(revision)
    .bind(problem)
    .execute(pool)
    .await?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rules_need_a_reason_and_stay_in_their_ranges() {
        let good = || Rules {
            mode: ON.into(),
            ..Rules::default()
        };
        assert_eq!(good().refused(), None);
        assert_eq!(Rules::default().refused(), None);
        let wrong = [
            Rules {
                mode: "yes".into(),
                ..good()
            },
            Rules {
                scope: "some".into(),
                ..good()
            },
            Rules {
                watched_days: Some(-1),
                ..good()
            },
            Rules {
                unplayed_days: Some(29),
                ..good()
            },
            Rules {
                notice_days: 0,
                ..good()
            },
            Rules {
                daily_limit: 101,
                ..good()
            },
            Rules {
                watched_days: None,
                unplayed_days: None,
                ..good()
            },
        ];
        for rules in wrong {
            assert!(rules.refused().is_some(), "{rules:?}");
        }
        // Off, they may name no reason.
        let off = Rules {
            watched_days: None,
            unplayed_days: None,
            ..Rules::default()
        };
        assert_eq!(off.refused(), None);
    }
}
