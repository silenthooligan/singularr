//! A Journal preview for a newly approved 4K movie. Read the catalog once
//! for the affected movies. Never ask a manager to edit or search here.
use super::{Change, HashMap, RequestFacts, StoredRequest, Value, json};
use crate::catalog::manager_rules::{folder_path, name};
use crate::catalog::movie_imports::ApprovalTarget;

fn approved(movie: &RequestFacts) -> bool {
    movie.kind == "movie"
        && movie.is_4k
        && movie.seerr_id > 0
        && movie.requested_by_id.is_some_and(|id| id > 0)
        && movie.tmdb_id.is_some_and(|id| id > 0)
        && movie.request_status == "approved"
        && matches!(movie.media_status.as_str(), "pending" | "processing")
        && matches!(movie.status.as_str(), "approved" | "processing")
}

fn same_request(before: &RequestFacts, after: &RequestFacts) -> bool {
    before.kind == after.kind
        && before.is_4k
        && before.request_status == "pending"
        && before.site == after.site
        && before.seerr_id == after.seerr_id
        && before.tmdb_id == after.tmdb_id
        && before.requested_at == after.requested_at
        && before.requested_by_id == after.requested_by_id
}

#[derive(sqlx::FromRow)]
struct Movie {
    tmdb_id: i64,
    title_id: i64,
    engine_title_id: i64,
    library_id: String,
    profile: Option<String>,
    path: Option<String>,
}

fn compare(target: &ApprovalTarget, title: Option<i64>, matches: &[Movie]) -> Value {
    let mut preview = json!({
        "mode": "shadow", "manager":target.manager, "profile":target.profile,
        "outcome":"missing",
    });
    let [movie] = matches else {
        if !matches.is_empty() {
            preview["outcome"] = json!("ambiguous");
        }
        return preview;
    };
    preview["outcome"] = json!("incomplete");
    if movie.engine_title_id <= 0
        || Some(movie.title_id) != title
        || movie.library_id != target.library
    {
        return preview;
    }
    let Some(profile) = movie.profile.as_deref().filter(|p| name(p)) else {
        return preview;
    };
    let Some(folder) = movie.path.as_deref().and_then(folder_path) else {
        return preview;
    };
    if folder == target.root {
        return preview;
    }
    let inside = folder
        .strip_prefix(&target.root)
        .is_some_and(|tail| tail.starts_with('/'));
    let edit = !profile.eq_ignore_ascii_case(&target.profile);
    preview["outcome"] = json!("preview");
    preview["changeProfile"] = json!(edit);
    preview["moveFolder"] = json!(!inside);
    preview["search"] = json!(true);
    preview
}

pub(super) async fn previews(
    conn: &mut sqlx::PgConnection,
    target: &ApprovalTarget,
    changes: &[Change],
    incoming: &[RequestFacts],
    stored: &[StoredRequest],
    uncertain: &std::collections::HashSet<i64>,
    first_read: impl Fn(&RequestFacts) -> bool,
) -> Result<HashMap<usize, Value>, sqlx::Error> {
    let before: HashMap<_, _> = stored.iter().map(|s| (s.id, &s.facts)).collect();
    let eligible: Vec<_> = changes
        .iter()
        .filter_map(|change| {
            let index = match *change {
                Change::Add(i) if !first_read(&incoming[i]) => i,
                Change::Status { id, new, ref from }
                    if from == "pending" && same_request(before.get(&id)?, &incoming[new]) =>
                {
                    new
                }
                _ => return None,
            };
            let movie = &incoming[index];
            (approved(movie) && !uncertain.contains(&movie.seerr_id)).then_some((
                index,
                movie.tmdb_id?,
                movie.title_id,
            ))
        })
        .collect();
    if eligible.is_empty() {
        return Ok(HashMap::new());
    }
    let ids: Vec<i64> = eligible.iter().map(|(_, id, _)| *id).collect();
    let rows: Vec<Movie> = sqlx::query_as(
        "SELECT t.tmdb_id, te.title_id, te.engine_title_id, te.library_id, te.profile, te.path
         FROM titles t JOIN title_engines te ON t.id=te.title_id
         WHERE t.kind='movie' AND t.tmdb_id=ANY($1) AND te.engine=$2",
    )
    .bind(ids)
    .bind(&target.manager)
    .fetch_all(conn)
    .await?;
    let mut by_movie: HashMap<i64, Vec<Movie>> = HashMap::new();
    for row in rows {
        by_movie.entry(row.tmdb_id).or_default().push(row);
    }
    Ok(eligible
        .into_iter()
        .map(|(index, id, title)| {
            let rows = by_movie.get(&id).map(Vec::as_slice).unwrap_or_default();
            (index, compare(target, title, rows))
        })
        .collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn target() -> ApprovalTarget {
        ApprovalTarget {
            manager: "movies".into(),
            library: "films".into(),
            profile: "Cinema".into(),
            root: "/films/uhd".into(),
        }
    }

    fn movie(path: &str) -> Movie {
        Movie {
            tmdb_id: 603,
            title_id: 5,
            engine_title_id: 12,
            library_id: "films".into(),
            profile: Some("Cinema".into()),
            path: Some(path.into()),
        }
    }

    #[test]
    fn preview_checks_folder_boundaries_and_never_guesses_a_target() {
        let t = target();
        for (folder, change) in [
            ("/films/uhd/Movie", false),
            ("/films/uhd-old/Movie", true),
            ("/films/hd/Film", true),
        ] {
            let p = compare(&t, Some(5), &[movie(folder)]);
            assert_eq!(p["changeProfile"], false);
            assert_eq!(p["moveFolder"], change);
            assert_eq!(p["search"], true);
        }
        let missing = compare(&t, Some(5), &[]);
        assert_eq!(missing["outcome"], "missing");
        let ambiguous = compare(&t, Some(5), &[movie("/one"), movie("/two")]);
        assert_eq!(ambiguous["outcome"], "ambiguous");
        assert!(ambiguous.get("search").is_none());
        let mut no_profile = movie("/films/hd/Test");
        no_profile.profile = None;
        let mut elsewhere = movie("/films/hd/Test");
        elsewhere.library_id = "other".into();
        for m in [
            movie("/films/uhd"),
            movie("/films/../other"),
            no_profile,
            elsewhere,
        ] {
            let p = compare(&t, Some(5), &[m]);
            assert_eq!(p["outcome"], "incomplete");
            assert!(p.get("changeProfile").is_none() && p.get("search").is_none());
        }
        assert_eq!(
            compare(&t, Some(6), &[movie("/films/hd/Test")])["outcome"],
            "incomplete"
        );
    }
}
