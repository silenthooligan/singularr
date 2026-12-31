//! A title's tags. The rules that protect files from replacement and processing go by them. A manager
//! has its own; a title also has its own here (0148), which count the same. When a manager lets a
//! title go or is disconnected, its tags stay with the title.
use std::collections::HashMap;

use sqlx::PgConnection;

/// As many tags as one title has of its own, and how long one is.
pub const MOST: usize = 20;
pub const LONGEST: usize = 40;

/// One tag of a title and where it comes from.
#[derive(Debug, Clone, PartialEq, Eq, sqlx::FromRow)]
pub struct TitleTag {
    pub tag: String,
    /// The manager that gives it, for a tag that is changed there.
    pub manager: Option<String>,
    /// Whether the title has it of its own.
    pub own: bool,
}

/// Every tag of a title, its own and its managers', in lower case.
pub async fn of<'e>(
    db: impl sqlx::PgExecutor<'e>,
    title_id: i64,
) -> Result<Vec<String>, sqlx::Error> {
    sqlx::query_scalar("SELECT title_tags_of($1)")
        .bind(title_id)
        .fetch_one(db)
        .await
}

/// The tags of these titles, those without any left out.
pub async fn many(
    conn: &mut PgConnection,
    titles: &[i64],
) -> Result<HashMap<i64, Vec<String>>, sqlx::Error> {
    Ok(sqlx::query_as::<_, (i64, Vec<String>)>(
        "SELECT id, title_tags_of(id) FROM (
             SELECT title_id AS id FROM title_engines
              WHERE title_id = ANY($1) AND cardinality(tags) > 0
             UNION SELECT title_id FROM title_tags WHERE title_id = ANY($1)) tagged",
    )
    .bind(titles)
    .fetch_all(conn)
    .await?
    .into_iter()
    .collect())
}

/// The tags of a title with where each comes from.
pub async fn listed<'e>(
    db: impl sqlx::PgExecutor<'e>,
    title_id: i64,
) -> Result<Vec<TitleTag>, sqlx::Error> {
    sqlx::query_as(
        "SELECT tag, min(manager) AS manager, bool_or(own) AS own FROM (
             SELECT lower(btrim(x.tag)) AS tag, e.engine AS manager, false AS own
               FROM title_engines e CROSS JOIN LATERAL unnest(e.tags) AS x (tag) WHERE e.title_id = $1
             UNION ALL SELECT tag, NULL, true FROM title_tags WHERE title_id = $1) t
          WHERE tag <> '' GROUP BY tag ORDER BY tag",
    )
    .bind(title_id)
    .fetch_all(db)
    .await
}

/// The tags as they are kept: trimmed, in lower case, each once. The error says what is wrong.
pub fn clean(given: &[String]) -> Result<Vec<String>, String> {
    let mut tags: Vec<String> = given
        .iter()
        .map(|t| t.trim().to_lowercase())
        .filter(|t| !t.is_empty())
        .collect();
    tags.sort();
    tags.dedup();
    if tags.len() > MOST {
        return Err(format!("A title has at most {MOST} tags of its own."));
    }
    if tags.iter().any(|t| t.chars().count() > LONGEST) {
        return Err(format!("A tag has at most {LONGEST} characters."));
    }
    if tags
        .iter()
        .any(|t| t.chars().any(|c| c.is_control() || c == ','))
    {
        return Err("A tag has no comma and no line break.".into());
    }
    Ok(tags)
}

/// Give a title these tags of its own in place of the ones it has. What they were, when that
/// changed; its files are then due for another assessment.
pub async fn set(
    conn: &mut PgConnection,
    title_id: i64,
    tags: &[String],
    actor: &str,
) -> Result<Option<Vec<String>>, sqlx::Error> {
    let before: Vec<String> = sqlx::query_scalar(
        "SELECT tag FROM title_tags WHERE title_id = $1 ORDER BY tag FOR UPDATE",
    )
    .bind(title_id)
    .fetch_all(&mut *conn)
    .await?;
    if before == tags {
        return Ok(None);
    }
    sqlx::query("DELETE FROM title_tags WHERE title_id = $1 AND NOT tag = ANY($2)")
        .bind(title_id)
        .bind(tags)
        .execute(&mut *conn)
        .await?;
    sqlx::query(
        "INSERT INTO title_tags (title_id, tag, set_by) SELECT $1, tag, $3 FROM unnest($2::text[]) AS tag
         ON CONFLICT (title_id, tag) DO NOTHING",
    )
    .bind(title_id)
    .bind(tags)
    .bind(actor)
    .execute(&mut *conn)
    .await?;
    sqlx::query("UPDATE copies SET assessed_with = '' WHERE title_id = $1")
        .bind(title_id)
        .execute(conn)
        .await?;
    Ok(Some(before))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tags_are_kept_in_one_form() {
        let given = |t: &[&str]| t.iter().map(ToString::to_string).collect::<Vec<_>>();
        assert_eq!(
            clean(&given(&[" Open-Matte ", "keep", "KEEP", ""])).unwrap(),
            ["keep", "open-matte"]
        );
        assert!(clean(&given(&["a,b"])).is_err());
        assert!(clean(&[String::from("x").repeat(LONGEST + 1)]).is_err());
        let many: Vec<String> = (0..=MOST).map(|n| format!("tag-{n}")).collect();
        assert!(clean(&many).is_err());
    }
}
