use super::*;
use crate::metadata::artwork::source::{Kind, Reference};
use crate::metadata::records::{localized, title_path};
use axum::http::header;
use axum::response::{IntoResponse, Response};
use std::path::Path;

mod browse;
pub(in crate::api) use browse::posters;

fn missing() -> AppError {
    AppError::not_found("No current image for this title.")
}

// Only the active language's title response may select the image. A
// search result, fallback catalog poster or path in a URL is insufficient.
async fn record(state: &AppState, kind: TitleKind, tmdb: i64) -> AppResult<Value> {
    if tmdb <= 0 {
        return Err(missing());
    }
    let locale = state.metadata.locale.get();
    let key = localized(&title_path(kind, tmdb), &locale.language);
    let raw = metadata_store::get(&state.pool, &key)
        .await?
        .and_then(|row| row.body)
        .ok_or_else(missing)?;
    if state.metadata.locale.get().language != locale.language || !matches_title(&raw, kind, tmdb) {
        return Err(missing());
    }
    Ok(raw)
}

fn matches_title(raw: &Value, kind: TitleKind, tmdb: i64) -> bool {
    let (name, media) = match kind {
        TitleKind::Movie => ("title", "movie"),
        TitleKind::Show => ("name", "tv"),
    };
    tmdb > 0
        && raw["id"].as_i64() == Some(tmdb)
        && raw[name].as_str().is_some_and(|s| !s.trim().is_empty())
        && raw
            .get("media_type")
            .is_none_or(|value| value.as_str() == Some(media))
}

fn reference(raw: &Value, role: &str) -> Option<Reference> {
    let (image, field) = match role {
        "poster" => (Kind::Poster, "poster_path"),
        "backdrop" => (Kind::Backdrop, "backdrop_path"),
        _ => return None,
    };
    Reference::recorded(image, raw[field].as_str()?)
}

pub(super) async fn attach(state: &AppState, kind: TitleKind, tmdb: i64, title: &mut TitleRecord) {
    if !title.rich {
        return;
    }
    // Keep existing catalog fallback behavior. Never pass an unverified
    // provider path to the browser, even on a cache error or a stale read.
    let poster = title.poster.take();
    let backdrop = title.backdrop.take();
    if title.tmdb != tmdb || title.kind != kind.as_str() {
        return;
    }
    let Ok(raw) = record(state, kind, tmdb).await else {
        return;
    };
    let data = Path::new(&state.config.geoip.data_dir);
    let mut images = Vec::new();
    for (role, prior) in [("poster", poster), ("backdrop", backdrop)] {
        let Some(image) = reference(&raw, role) else {
            continue;
        };
        if prior.as_deref() != raw[format!("{role}_path")].as_str() {
            continue;
        }
        // Release each verified rendition before reading the next image.
        let hash = image
            .local(&state.pool, data)
            .await
            .map(|p| singularr_platform::smtp::base64(&p.artwork.thumbhash));
        images.push(Candidate { role, image, hash });
    }
    if !images.is_empty()
        && let Ok(current) = record(state, kind, tmdb).await
    {
        publish(title, &current, images);
    }
}

struct Candidate {
    role: &'static str,
    image: Reference,
    hash: Option<String>,
}

// Revalidate both roles against the same localized record. No further
// image reads can race the first assignment.
fn publish(title: &mut TitleRecord, current: &Value, images: Vec<Candidate>) {
    for Candidate { role, image, hash } in images {
        if reference(current, role).as_ref() != Some(&image) {
            continue;
        }
        let url = Some(format!(
            "/api/v1/metadata/titles/{}/{}/artwork/{role}/{}",
            title.kind,
            title.tmdb,
            image.revision()
        ));
        match role {
            "poster" => (title.poster, title.poster_hash) = (url, hash),
            "backdrop" => (title.backdrop, title.backdrop_hash) = (url, hash),
            _ => {}
        }
    }
}

/// Read the current poster or backdrop selected by the owner's title record.
#[utoipa::path(get, path = "/api/v1/metadata/titles/{kind}/{tmdb}/artwork/{role}/{revision}", tag = "metadata",
    params(("kind" = String, Path, description = "movie or show"),
           ("tmdb" = i64, Path, description = "TMDB id"),
           ("role" = String, Path, description = "poster or backdrop"),
           ("revision" = String, Path, description = "Image revision from the current title")),
    responses((status = 200, description = "Verified local artwork", content(("image/jpeg"), ("image/png"), ("image/webp"))),
    (status = 401, body = ProblemDoc), (status = 403, body = ProblemDoc),
    (status = 404, body = ProblemDoc), (status = 502, body = ProblemDoc)))]
pub(super) async fn get_image(
    State(state): State<AppState>,
    ApiPath((kind, tmdb, role, revision)): ApiPath<(TitleKind, i64, String, String)>,
) -> AppResult<Response> {
    let raw = record(&state, kind, tmdb).await?;
    let image = reference(&raw, &role)
        .filter(|r| r.revision() == revision)
        .ok_or_else(missing)?;
    let data = Path::new(&state.config.geoip.data_dir);
    let unavailable = || AppError::Upstream("Could not load the title image.".to_owned());
    let picture = match image.local(&state.pool, data).await {
        Some(local) => local,
        None => {
            let stored = state
                .metadata
                .tmdb
                .title_image(&image, data)
                .await
                .map_err(|_| unavailable())?
                .ok_or_else(missing)?;
            image.link(&state.pool, &stored.id).await?;
            image
                .local(&state.pool, data)
                .await
                .ok_or_else(unavailable)?
        }
    };
    let latest = record(&state, kind, tmdb).await?;
    if reference(&latest, &role).as_ref() != Some(&image) {
        return Err(missing());
    }
    Ok((
        [
            (header::CONTENT_TYPE, picture.mime),
            (header::CACHE_CONTROL, "private, no-store"),
            (header::X_CONTENT_TYPE_OPTIONS, "nosniff"),
            (header::CONTENT_SECURITY_POLICY, "default-src 'none'"),
        ],
        picture.bytes,
    )
        .into_response())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_poster_changed_while_reading_the_backdrop_has_no_placeholder() {
        let mut current = serde_json::json!({"id": 819, "title":"Dock", "poster_path":"/dock.png", "backdrop_path":"/pier.png"});
        let mut title = crate::metadata::records::title_record(TitleKind::Movie, &current, "US");
        title.poster = None;
        title.backdrop = None;
        let images = ["poster", "backdrop"]
            .into_iter()
            .map(|role| Candidate {
                role,
                image: reference(&current, role).unwrap(),
                hash: Some(role.to_owned()),
            })
            .collect();
        current["poster_path"] = serde_json::json!("/boat.png");
        publish(&mut title, &current, images);
        assert!(title.poster.is_none() && title.poster_hash.is_none());
        assert!(title.backdrop.unwrap().contains("/backdrop/"));
        assert_eq!(title.backdrop_hash.as_deref(), Some("backdrop"));
    }
}
