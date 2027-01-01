//! Where each library stands in the sidebar, and whether it shows there: the same for every
//! browser, and apart from the library's own settings, so that arranging them changes no library.
use sqlx::{PgConnection, PgPool};
use std::collections::HashMap;

/// A library's place, and whether it is hidden.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Place {
    pub position: i32,
    pub hidden: bool,
}

pub async fn places(pool: &PgPool) -> Result<HashMap<String, Place>, sqlx::Error> {
    let rows: Vec<(String, i32, bool)> =
        sqlx::query_as("SELECT library_id, position, hidden FROM library_sidebar")
            .fetch_all(pool)
            .await?;
    Ok(rows
        .into_iter()
        .map(|(id, position, hidden)| (id, Place { position, hidden }))
        .collect())
}

/// Put `rows` in the saved order, those without a place after the others as they came, and hide
/// what is hidden.
pub fn arrange<T>(
    rows: &mut [T],
    places: &HashMap<String, Place>,
    id: impl Fn(&T) -> &str,
    hide: impl Fn(&mut T, bool),
) {
    rows.sort_by_key(|r| places.get(id(r)).map_or(i32::MAX, |p| p.position));
    for row in rows {
        if let Some(place) = places.get(id(row)).copied() {
            hide(row, place.hidden);
        }
    }
}

/// Save the whole sidebar: each library's id with whether it is hidden, in order.
pub async fn save(conn: &mut PgConnection, rows: &[(String, bool)]) -> Result<(), sqlx::Error> {
    sqlx::query("DELETE FROM library_sidebar")
        .execute(&mut *conn)
        .await?;
    let (ids, hidden): (Vec<&str>, Vec<bool>) = rows.iter().map(|(i, h)| (i.as_str(), *h)).unzip();
    sqlx::query(
        "INSERT INTO library_sidebar (library_id, position, hidden)
         SELECT x.id, (x.n - 1)::integer, x.hidden
         FROM unnest($1::text[], $2::boolean[]) WITH ORDINALITY x(id, hidden, n)",
    )
    .bind(&ids)
    .bind(&hidden)
    .execute(conn)
    .await
    .map(|_| ())
}

/// A library's own settings say now whether it shows: its place follows, where it has one.
pub async fn shown(conn: &mut PgConnection, id: &str, visible: bool) -> Result<(), sqlx::Error> {
    sqlx::query("UPDATE library_sidebar SET hidden = NOT $2 WHERE library_id = $1")
        .bind(id)
        .bind(visible)
        .execute(conn)
        .await
        .map(|_| ())
}
