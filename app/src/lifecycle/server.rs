//! The server pass: what a media server says, read every hour (`SINGULARR_SYNC_SERVER_SECS`).
//! Each media server (Plex, Jellyfin, Emby) has a pass of its own, through the same port.
//!
//! One pass reads the server's identity, its sections (written as libraries, each mapped to
//! the Radarr or Sonarr integration whose folders it holds), the items of every movie and show
//! section (matched to the catalog's titles: Rotten Tomatoes ratings, plays, the edition) and
//! the music of every music section (artists, albums, tracks). On the Native path, the files of
//! the movies and episodes of each section a Native library stands for (`catalog::server_files`):
//! a section whose episode listing fails keeps its files, and the pass goes on. Everything is
//! written in one transaction. A failed read preserves the files and invalidates gap evidence.

use super::sync::SyncDeps;
use crate::catalog::model::{Library, TitleKind};
use crate::catalog::server_files::{self, SectionFiles};
use crate::catalog::service as catalog;
use crate::catalog::store::{self as catalog_store, ServerLibraryWrite, TitleServerWrite};
use crate::engines::service::PassOk;
use crate::engines::{MediaServer, ServerSection};
use crate::music::store as music_store;
use serde_json::json;
use std::sync::Arc;
use std::time::Instant;

/// The last folder name of a path, lower case: `/media/movies` and `/movies` are both
/// `movies`. The managers and the server see the share at different mount points.
fn folder_name(path: &str) -> Option<String> {
    path.trim_end_matches(['/', '\\'])
        .rsplit(['/', '\\'])
        .next()
        .map(str::to_ascii_lowercase)
        .filter(|n| !n.is_empty())
}

/// The kind of library a section is: `movie`, `show`, `music`, `homevideo` (personal media) or
/// `photo`. Plex says `artist` for music and marks personal media by its agent (a movie section
/// with no metadata agent); the other adapters give the kind in these words already.
pub fn section_kind(s: &ServerSection) -> String {
    // Plex's two agents for personal media: the current one and the one before it.
    let personal = matches!(
        s.agent.as_deref(),
        Some("tv.plex.agents.none" | "com.plexapp.agents.none")
    );
    match s.kind.as_str() {
        "artist" => "music".to_string(),
        "movie" if personal => "homevideo".to_string(),
        other => other.to_string(),
    }
}

/// Whether a library is a plain video library: one the pages show as the files the media
/// server has, with no manager behind them. A section the server marks as personal media
/// (`homevideo`) is one; so is a movie or show section that no manager looks after, whatever
/// agent it has. The workspace record, the libraries panel and the recordings route all ask
/// this one rule, so they agree on which library that is.
pub fn plain_video(kind: Option<&str>, has_section: bool, managed: bool) -> bool {
    match kind {
        Some("homevideo") => true,
        Some("movie" | "show") => has_section && !managed,
        _ => false,
    }
}

/// A section as a library, mapped to the arr integration whose root folders it holds.
pub fn section_library(
    server: &str,
    s: &ServerSection,
    arr_libraries: &[Library],
) -> ServerLibraryWrite {
    let kind = section_kind(s);
    let mine: Vec<String> = s.locations.iter().filter_map(|l| folder_name(l)).collect();
    let managed_by = arr_libraries
        .iter()
        .filter(|l| l.section_key.is_none() && l.kind.as_deref() == Some(kind.as_str()))
        .find(|l| {
            l.root_folders
                .iter()
                .filter_map(|r| folder_name(r))
                .any(|r| mine.contains(&r))
        })
        .map(|l| l.integration.clone().unwrap_or_else(|| l.id.clone()));
    ServerLibraryWrite {
        id: format!("{server}-{}", s.key),
        name: s.title.clone(),
        kind,
        integration: server.to_string(),
        section_key: s.key.clone(),
        managed_by,
        locations: s.locations.clone(),
    }
}

/// Why a listing of the server is refused, when it is far shorter than what the read model
/// holds: no section where there were some, or fewer than half of the items of a server
/// that had 20 or more matched. A small library may really be emptied, and a section may
/// really go; a server does not lose every section or half its titles between two passes.
/// After a change of credential or address nothing is known yet, but `kept` rows still hold
/// titles: a listing with no section, or no movie or show, is refused while they do. A shorter
/// listing is taken (a new token may see fewer libraries).
fn implausible_listing(
    known_sections: i64,
    known_items: i64,
    kept: i64,
    sections: usize,
    items: usize,
) -> Option<String> {
    if known_sections > 0 && sections == 0 {
        return Some(format!(
            "the server listed no section where {known_sections} are known; the answer was not applied"
        ));
    }
    if kept > 0 && items == 0 {
        let what = if sections == 0 {
            "no section"
        } else {
            "no movie or show"
        };
        return Some(format!(
            "the server listed {what} where {kept} items are kept from its previous credential or \
             address; the answer was not applied"
        ));
    }
    let items = i64::try_from(items).unwrap_or(i64::MAX);
    if known_items >= 20 && items.saturating_mul(2) < known_items {
        return Some(format!(
            "the server listed {items} items where {known_items} are known; the answer was not applied"
        ));
    }
    None
}

/// Whether the titles a server lists are the catalog's own on the Native path. Plex's always are.
/// Another server's are where no Plex is configured, or once a Native library stands for one of its
/// sections: a second server that only plays the same files brings in no titles of its own.
fn holds_titles(kind: &str, plex: bool, sources: bool) -> bool {
    kind == "plex" || !plex || sources
}

/// One pass over the server.
pub async fn server_pass(deps: &SyncDeps, server: &Arc<dyn MediaServer>) -> Result<PassOk, String> {
    let result = inventory(deps, server).await;
    if result.is_err() {
        // Even a failure before the first section was listed invalidates
        // the previous proof of absence. Never discard a known copy.
        let mut tx = deps.pool.begin().await.map_err(|e| e.to_string())?;
        sqlx::query("DELETE FROM request_inventory_checks WHERE server=$1")
            .bind(server.id())
            .execute(&mut *tx)
            .await
            .map_err(|e| e.to_string())?;
        sqlx::query("UPDATE title_server SET listed_episodes=NULL, readable_movie_parts=NULL, readable_episode_parts=NULL
                     WHERE server=$1 AND (listed_episodes IS NOT NULL OR readable_movie_parts IS NOT NULL OR readable_episode_parts IS NOT NULL)")
            .bind(server.id())
            .execute(&mut *tx)
            .await
            .map_err(|e| e.to_string())?;
        deps.journal
            .check_fence(&mut tx)
            .await
            .map_err(|e| e.to_string())?;
        tx.commit().await.map_err(|e| e.to_string())?;
    }
    result
}

async fn inventory(deps: &SyncDeps, server: &Arc<dyn MediaServer>) -> Result<PassOk, String> {
    let started = Instant::now();
    let identity = server.identity().await.map_err(|e| e.to_string())?;
    let took = started.elapsed();
    if server.kind() == "plex" {
        crate::requests::store::check_enrollment_server(
            &deps.pool,
            server.id(),
            identity.machine_id.as_deref(),
        )
        .await
        .map_err(|e| e.to_string())?;
    }
    let sections = server.sections().await.map_err(|e| e.to_string())?;
    let arr_libraries = catalog::libraries(&deps.pool)
        .await
        .map_err(|e| e.to_string())?;
    let libraries: Vec<ServerLibraryWrite> = sections
        .iter()
        .map(|s| section_library(server.id(), s, &arr_libraries))
        .collect();
    let native_path = deps.settings.text("general.managementPath").as_deref() == Some("native");
    // The sections Native libraries stand for: their files are read on either path. A library can
    // be Singularr's while Radarr and Sonarr stay connected for the others.
    let sources = server_files::native_sources(&deps.pool, server.id())
        .await
        .map_err(|e| e.to_string())?;
    let native = native_path
        && holds_titles(
            server.kind(),
            deps.engines.plex_server().is_some(),
            !sources.is_empty(),
        );
    // Their titles are the catalog's own on the Connected path too, and theirs alone.
    let own_sections: std::collections::HashSet<String> = sections
        .iter()
        .zip(&libraries)
        .filter(|(s, lib)| {
            sources
                .iter()
                .any(|n| n.stands_for(identity.machine_id.as_deref(), &s.key, &lib.kind))
        })
        .map(|(_, lib)| lib.id.clone())
        .collect();
    let own = if native {
        catalog_store::OwnTitles::All
    } else {
        catalog_store::OwnTitles::Sections(&own_sections)
    };
    // Compare approvals with the database clock before requesting any
    // listings. Another section can hold up the write after a movie was read.
    let observed = if native || !own_sections.is_empty() {
        Some(
            sqlx::query_scalar("SELECT clock_timestamp()")
                .fetch_one(&deps.pool)
                .await
                .map_err(|e| e.to_string())?,
        )
    } else {
        None
    };
    let mut complete = Vec::new();
    let mut expected = Vec::new();
    let mut held: Vec<SectionFiles> = Vec::new();
    let mut titles: Vec<TitleServerWrite> = Vec::new();
    let mut artists = Vec::new();
    let mut albums = Vec::new();
    let mut tracks = Vec::new();
    for (s, lib) in sections.iter().zip(&libraries) {
        match lib.kind.as_str() {
            "movie" | "show" => {
                let source = sources
                    .iter()
                    .find(|n| n.stands_for(identity.machine_id.as_deref(), &s.key, &lib.kind));
                let mut files: Option<Vec<_>> = source.map(|_| Vec::new());
                let mut episode_counts = Vec::new();
                let mut coherent = true;
                let mut keys = std::collections::HashSet::new();
                let listed = if source.is_some() {
                    server.library_items(s).await
                } else {
                    server.items(s).await
                };
                for item in listed.map_err(|e| e.to_string())? {
                    if item.kind != lib.kind {
                        coherent = false;
                        continue;
                    }
                    if source.is_some() {
                        coherent &= item.tmdb.is_some()
                            && item.listed.is_empty()
                            && keys.insert(item.rating_key.clone());
                        if lib.kind == "movie" {
                            coherent &= item.complete_versions
                                && item.files.as_ref().is_some_and(|f| !f.is_empty());
                        }
                    }
                    if let (Some(all), Some(listed)) = (files.as_mut(), item.files) {
                        all.extend(listed);
                    }
                    if source.is_some()
                        && lib.kind == "show"
                        && item.listed.is_empty()
                        && let Some(count) = item.episodes.filter(|count| *count > 0)
                    {
                        episode_counts.push((item.rating_key.clone(), count));
                    }
                    titles.push(TitleServerWrite {
                        title: item.title,
                        year: item.year,
                        server_kind: server.kind(),
                        rating_sources: item.rating_sources,
                        rating_key: item.rating_key,
                        kind: lib.kind.clone(),
                        library_id: lib.id.clone(),
                        tmdb: item.tmdb,
                        tvdb: item.tvdb,
                        imdb: item.imdb,
                        listed: item.listed,
                        critic_rating: item.critic_rating,
                        critic_image: item.critic_image,
                        audience_rating: item.audience_rating,
                        audience_image: item.audience_image,
                        plays: item.plays,
                        last_played: item.last_played,
                        edition: item.edition,
                        added_at: item.added,
                    });
                }
                if let Some(source) = source {
                    let kind = if lib.kind == "show" {
                        // A listing of the episodes that fails keeps the section's files.
                        files = match server.episode_inventory(s).await {
                            Ok(Some(listed)) => {
                                // A server that counts its episodes in this listing tells them
                                // from the ones it only knows of.
                                if let Some(counted) = &listed.episode_counts {
                                    episode_counts = counted
                                        .iter()
                                        .filter(|(key, count)| **count > 0 && keys.contains(*key))
                                        .map(|(key, count)| (key.clone(), *count))
                                        .collect();
                                }
                                episode_counts
                                    .retain(|(key, _)| listed.readable_shows.contains(key));
                                // Rows with no usable parts are absent from files. Require
                                // the parser's per-show result and distinct episode totals too.
                                let mut episodes = std::collections::HashMap::<
                                    &str,
                                    std::collections::HashSet<_>,
                                >::new();
                                for f in &listed.files {
                                    if let Some(season) = f.season {
                                        for &number in &f.episodes {
                                            episodes
                                                .entry(&f.item_key)
                                                .or_default()
                                                .insert((season, number));
                                        }
                                    }
                                }
                                coherent &= listed.complete_versions
                                    && keys.len() == episode_counts.len()
                                    && keys.len() == episodes.len()
                                    && episode_counts.iter().all(|(k, n)| {
                                        episodes
                                            .get(k.as_str())
                                            .is_some_and(|rows| rows.len() as i64 == *n)
                                    });
                                Some(listed.files)
                            }
                            Ok(None) => None,
                            Err(e) => {
                                tracing::warn!(server = server.id(), section = %s.key,
                                    error = %e, "the episodes' files could not be read");
                                None
                            }
                        };
                        TitleKind::Show
                    } else {
                        TitleKind::Movie
                    };
                    if coherent
                        && files.as_ref().is_some_and(|items| {
                            !items.is_empty()
                                && items
                                    .iter()
                                    .all(|f| f.readable && f.width.is_some() && f.height.is_some())
                        })
                    {
                        complete.push(lib.id.clone());
                        expected.push(files.as_ref().map_or(0, Vec::len) as i64);
                    }
                    held.push(SectionFiles {
                        library: lib.id.clone(),
                        kind,
                        lane: source.profile.clone(),
                        episode_counts,
                        files,
                    });
                }
            }
            "music" => {
                artists.extend(server.artists(&s.key).await.map_err(|e| e.to_string())?);
                albums.extend(server.albums(&s.key).await.map_err(|e| e.to_string())?);
                tracks.extend(server.tracks(&s.key).await.map_err(|e| e.to_string())?);
            }
            _ => {}
        }
    }
    // A server that answers an empty or a cut listing (it is starting, its answer changed
    // shape) must not empty the read model: an answer far shorter than what is stored is
    // refused whole, the way a manager's listing is. The next pass tries again.
    let (known_sections, known_items, kept) = catalog_store::server_counts(&deps.pool, server.id())
        .await
        .map_err(|e| e.to_string())?;
    if let Some(why) = implausible_listing(
        known_sections,
        known_items,
        kept,
        libraries.len(),
        titles.len(),
    ) {
        return Err(why);
    }
    let streams = crate::catalog::streams::complete(&deps.pool, server.as_ref(), &mut held)
        .await
        .map_err(|e| e.to_string())?;
    let listed = crate::catalog::streams::listed(&held);
    let write = async {
        let mut tx = deps.journal.begin(&deps.pool).await?;
        catalog_store::lock_inventory(tx.conn()).await?;
        let gone =
            catalog_store::write_server_libraries(tx.conn(), server.id(), &libraries).await?;
        catalog_store::write_server_machine(tx.conn(), server.id(), identity.machine_id.as_deref())
            .await?;
        let inventory =
            catalog_store::write_title_server_at(tx.conn(), server.id(), &titles, own, observed)
                .await?;
        sqlx::query("DELETE FROM request_inventory_checks WHERE server=$1")
            .bind(server.id())
            .execute(tx.conn())
            .await?;
        let files =
            server_files::write_server_files(tx.conn(), server.id(), held, &deps.assess).await?;
        crate::catalog::streams::keep(tx.conn(), server.id(), listed.as_deref(), &streams).await?;
        if let Some(at) = observed {
            // A catalog mismatch cannot prove absence either. Compare the actual
            // usable inventory with the server's complete listing.
            let checked:Vec<String>=sqlx::query_scalar(
                "INSERT INTO request_inventory_checks(server,library_id,library_revision,observed_at)
                 SELECT p.source,d.id,d.revision,$3 FROM defined_plex_sections p JOIN defined_libraries d ON d.id=p.id
                 JOIN unnest($2::text[],$4::bigint[]) AS e(library,expected) ON e.library=p.library
                 WHERE p.source=$1 AND e.expected=(SELECT count(*) FROM request_plex_parts q
                     WHERE q.library=p.id AND q.is_4k IS NOT NULL)
                 ON CONFLICT(library_id) DO UPDATE SET server=excluded.server,library_revision=excluded.library_revision,
                     observed_at=excluded.observed_at
                 RETURNING library_id")
                .bind(server.id()).bind(&complete).bind(at).bind(&expected).fetch_all(tx.conn()).await?;
            let complete: Vec<String> =
                sqlx::query_scalar("SELECT library FROM defined_plex_sections WHERE id=ANY($1)")
                    .bind(checked)
                    .fetch_all(tx.conn())
                    .await?;
            crate::requests::native::reconcile_availability(&mut tx, server.id(), &complete, at)
                .await?;
        }
        music_store::replace_server_music(tx.conn(), server.id(), &artists, &albums, &tracks)
            .await?;
        let actor = format!("sync:{}", server.id());
        // A wanted title the server lists for the first time (`arrived`, Native monitoring) is a
        // title added that is not new to the catalog: the notifier sends it as a new title.
        for (kind, arrived, changes) in [
            ("title_added", false, &inventory.added),
            ("title_added", true, &inventory.arrived),
            ("title_updated", false, &inventory.updated),
            ("title_removed", false, &inventory.removed),
        ] {
            for chunk in changes.chunks(300) {
                let events = chunk
                    .iter()
                    .map(|change| {
                        let mut body = json!({
                            "title_id": change.id,
                            "kind": change.kind,
                            "title": change.title,
                            "tmdb_id": change.tmdb_id,
                            "engine": server.id(),
                            "new_to_catalog": kind == "title_added" && !arrived,
                            "gone_from_catalog": kind == "title_removed",
                        });
                        if arrived {
                            body["arrived"] = json!(true);
                        }
                        crate::core::journal::event(kind, "title", change.id, &actor, body)
                    })
                    .collect();
                tx.append(events).await?;
            }
        }
        tx.commit().await?;
        Ok::<_, sqlx::Error>((gone, inventory.matched, files))
    };
    let (gone, matched, files) = write.await.map_err(|e| e.to_string())?;
    Ok(PassOk {
        took,
        version: identity.version,
        counts: json!({
            "sections": libraries.len(),
            "sections_removed": gone,
            "items": titles.len(),
            "titles_matched": matched,
            "artists": artists.len(),
            "albums": albums.len(),
            "tracks": tracks.len(),
            // The files of the sections Native libraries stand for (`catalog::server_files`).
            "files": server_files::counts(&files),
            "plex_pass": identity.plex_pass,
            // The server's own name and platform, for the workspace (`server.name`).
            "name": identity.name,
            "platform": identity.platform,
        }),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn library(id: &str, kind: &str, roots: &[&str]) -> Library {
        Library {
            id: id.to_string(),
            name: id.to_string(),
            kind: Some(kind.to_string()),
            integration: Some(id.to_string()),
            section_key: None,
            managed_by: None,
            locations: Vec::new(),
            root_folders: roots.iter().map(|r| r.to_string()).collect(),
            engines: vec![id.to_string()],
            titles: 0,
            copies: 0,
            size_bytes: 0,
        }
    }

    fn section(
        key: &str,
        kind: &str,
        title: &str,
        agent: &str,
        locations: &[&str],
    ) -> ServerSection {
        ServerSection {
            key: key.to_string(),
            kind: kind.to_string(),
            title: title.to_string(),
            agent: Some(agent.to_string()),
            locations: locations.iter().map(|l| l.to_string()).collect(),
        }
    }

    #[test]
    fn sections_are_mapped_to_the_arr_whose_folders_they_hold() {
        let arrs = [
            library("radarr", "movie", &["/media/movies", "/media/4kmovies"]),
            library("sonarr", "show", &["/media/tv"]),
        ];
        let movies = section_library(
            "plex",
            &section(
                "1",
                "movie",
                "Movies",
                "tv.plex.agents.movie",
                &["/4kmovies", "/movies/"],
            ),
            &arrs,
        );
        assert_eq!(
            (
                movies.id.as_str(),
                movies.kind.as_str(),
                movies.managed_by.as_deref()
            ),
            ("plex-1", "movie", Some("radarr"))
        );
        let shows = section_library(
            "plex",
            &section("2", "show", "Shows", "tv.plex.agents.series", &["/tv"]),
            &arrs,
        );
        assert_eq!(shows.managed_by.as_deref(), Some("sonarr"));
        let home = section_library(
            "plex",
            &section(
                "5",
                "movie",
                "Home Movies",
                "tv.plex.agents.none",
                &["/homemovies"],
            ),
            &arrs,
        );
        assert_eq!((home.kind.as_str(), home.managed_by), ("homevideo", None));
        // The agent before the current one marks personal media too.
        let older = section_library(
            "plex",
            &section(
                "7",
                "movie",
                "Tapes",
                "com.plexapp.agents.none",
                &["/tapes"],
            ),
            &arrs,
        );
        assert_eq!(older.kind, "homevideo");
        // A video section no manager looks after is a plain video library whatever its agent
        // is; one a manager looks after is not, and neither is music.
        assert!(plain_video(Some("homevideo"), true, false));
        assert!(plain_video(Some("homevideo"), false, false));
        assert!(plain_video(Some("movie"), true, false));
        assert!(plain_video(Some("show"), true, false));
        assert!(!plain_video(Some("movie"), true, true));
        assert!(!plain_video(Some("movie"), false, false));
        assert!(!plain_video(Some("music"), true, false));
        assert!(!plain_video(None, true, false));
        // A listing far shorter than what is stored is refused; a small or a real change is not.
        assert!(implausible_listing(4, 4700, 0, 0, 0).is_some_and(|w| w.contains("no section")));
        assert!(implausible_listing(4, 4700, 0, 4, 2000).is_some_and(|w| w.contains("2000 items")));
        assert!(implausible_listing(4, 4700, 0, 3, 4600).is_none());
        assert!(implausible_listing(4, 12, 0, 4, 0).is_none());
        assert!(implausible_listing(0, 0, 0, 0, 0).is_none());
        assert!(implausible_listing(0, 0, 0, 4, 4700).is_none());
        // After a change of credential or address, rows kept from before still hold titles: a
        // listing with nothing in it is refused, a shorter one is taken.
        assert!(implausible_listing(0, 0, 12, 0, 0).is_some_and(|w| w.contains("no section")));
        assert!(
            implausible_listing(0, 0, 12, 3, 0).is_some_and(|w| w.contains("no movie or show"))
        );
        assert!(implausible_listing(0, 0, 12, 3, 1).is_none());
        let music = section_library(
            "plex",
            &section("6", "artist", "Music", "tv.plex.agents.music", &["/music"]),
            &arrs,
        );
        assert_eq!((music.kind.as_str(), music.managed_by), ("music", None));
    }
}
