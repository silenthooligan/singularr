//! Where a download client's folders lie as the workspace sees them. A client in a container of
//! its own names a finished download by its own path (`/data/complete/Film`), and the workspace
//! sees the same folder under another (`/downloads/Film`). Nobody has to write that down: the
//! first finished download shows it. Its last folders are looked for below the completed
//! downloads folder, by name and by size; one place that fits is the client's folder, two are
//! none. From then on every path of that client is stored as the workspace sees it.
//!
//! Only the completed downloads folder is ever looked in, and no link is followed.

use crate::engines::ClientDownload;
use singularr_platform::storage::folders::valid_relative;
use singularr_platform::storage::tree::{self, EntryKind, Walked};
use sqlx::PgPool;
use std::path::{Path, PathBuf};

/// Folders directly below the completed downloads folder that are looked into at most.
const BASES: usize = 200;
/// How deep and how far a download's own folder is read for its size.
const DEPTH: usize = 6;
const ENTRIES: usize = 5000;

/// One folder of a client: as the client names it, and as the workspace sees it.
#[derive(Debug, Clone, PartialEq, Eq, sqlx::FromRow)]
pub struct ClientFolder {
    pub named: String,
    pub folder: String,
}

/// A client's path with `/` between its parts and none at its end. A client on Windows writes
/// `D:\Done\Film`.
fn plain(path: &str) -> String {
    let path = path.trim();
    let windows = path.starts_with(r"\\")
        || (path.as_bytes().get(1) == Some(&b':') && path.as_bytes().get(2) == Some(&b'\\'));
    let path = if windows {
        path.replace('\\', "/")
    } else {
        path.to_string()
    };
    path.trim_end_matches('/').to_string()
}

/// What of `path` lies below `folder`: empty for the folder itself.
fn below<'a>(path: &'a str, folder: &str) -> Option<&'a str> {
    let rest = path.strip_prefix(folder)?;
    (rest.is_empty() || rest.starts_with('/')).then_some(rest)
}

/// `path`, as the client names it, as the workspace sees it: by the longest folder that holds
/// it. A path in none of them stays as it is.
pub fn seen(folders: &[ClientFolder], path: &str) -> String {
    let named = plain(path);
    folders
        .iter()
        .filter_map(|f| Some((f, below(&named, &f.named)?)))
        .max_by_key(|(f, _)| f.named.len())
        .map_or_else(
            || path.to_string(),
            |(f, rest)| format!("{}{rest}", f.folder),
        )
}

/// The way back: a stored path as its client names it.
fn as_named(folders: &[ClientFolder], path: &str) -> String {
    folders
        .iter()
        .filter_map(|f| Some((f, below(path, &f.folder)?)))
        .max_by_key(|(f, _)| f.folder.len())
        .map_or_else(
            || path.to_string(),
            |(f, rest)| format!("{}{rest}", f.named),
        )
}

/// What a client's folders were found to be.
pub async fn of(pool: &PgPool, client: &str) -> Result<Vec<ClientFolder>, sqlx::Error> {
    sqlx::query_as("SELECT named, folder FROM client_folders WHERE client = $1 ORDER BY named")
        .bind(client)
        .fetch_all(pool)
        .await
}

/// A client's listing with its paths as the workspace sees them.
pub async fn translate(
    pool: &PgPool,
    client: &str,
    downloads: &mut [ClientDownload],
) -> Result<(), sqlx::Error> {
    let folders = of(pool, client).await?;
    if folders.is_empty() {
        return Ok(());
    }
    for path in downloads
        .iter_mut()
        .flat_map(|d| [&mut d.save_path, &mut d.content_path])
        .flatten()
    {
        *path = seen(&folders, path);
    }
    Ok(())
}

/// Look for a finished download that is not where its client's path says. `path` is its content
/// as stored, `size` what the client lists. One place that fits is written down as the client's
/// folder, and the stored paths of the client's downloads follow it. Whether that happened.
pub async fn find(
    pool: &PgPool,
    root: &str,
    client: &str,
    path: &str,
    size: i64,
    torrent: bool,
) -> Result<bool, sqlx::Error> {
    let known = of(pool, client).await?;
    let named = plain(&as_named(&known, path));
    let looked = {
        let (root, stored, named) = (PathBuf::from(root), path.to_string(), named.clone());
        tokio::task::spawn_blocking(move || {
            if there(&root, &stored) {
                None
            } else {
                look(&root, &named, size, torrent)
            }
        })
        .await
    };
    let Some(found) = looked.ok().flatten().filter(|f| !known.contains(f)) else {
        return Ok(false);
    };
    let mut now: Vec<ClientFolder> = known
        .iter()
        .filter(|f| f.named != found.named)
        .cloned()
        .collect();
    now.push(found.clone());
    let mut tx = pool.begin().await?;
    sqlx::query(
        "INSERT INTO client_folders (client, named, folder) VALUES ($1, $2, $3)
         ON CONFLICT (client, named) DO UPDATE SET folder = EXCLUDED.folder, found_at = now()",
    )
    .bind(client)
    .bind(&found.named)
    .bind(&found.folder)
    .execute(&mut *tx)
    .await?;
    // The stored rows were written by the folders known until now.
    let rows: Vec<(String, Option<String>, Option<String>)> = sqlx::query_as(
        "SELECT hash, save_path, content_path FROM downloads WHERE client = $1 FOR UPDATE",
    )
    .bind(client)
    .fetch_all(&mut *tx)
    .await?;
    let again = |p: &Option<String>| p.as_deref().map(|p| seen(&now, &as_named(&known, p)));
    let moved: Vec<(String, Option<String>, Option<String>)> = rows
        .into_iter()
        .filter_map(|(hash, save, content)| {
            let (new_save, new_content) = (again(&save), again(&content));
            (new_save != save || new_content != content).then_some((hash, new_save, new_content))
        })
        .collect();
    let hashes: Vec<&str> = moved.iter().map(|m| m.0.as_str()).collect();
    let saves: Vec<Option<&str>> = moved.iter().map(|m| m.1.as_deref()).collect();
    let contents: Vec<Option<&str>> = moved.iter().map(|m| m.2.as_deref()).collect();
    sqlx::query(
        "UPDATE downloads d SET save_path = n.save_path, content_path = n.content_path
         FROM unnest($2::text[], $3::text[], $4::text[]) AS n(hash, save_path, content_path)
         WHERE d.client = $1 AND d.hash = n.hash",
    )
    .bind(client)
    .bind(&hashes)
    .bind(&saves)
    .bind(&contents)
    .execute(&mut *tx)
    .await?;
    // An import keeps the save folder its client listed when it began.
    sqlx::query(
        "UPDATE native_imports i SET save_path = n.save_path
         FROM unnest($2::text[], $3::text[]) AS n(hash, save_path)
         WHERE i.client = $1 AND i.download_id = n.hash AND i.state = 'found'",
    )
    .bind(client)
    .bind(&hashes)
    .bind(&saves)
    .execute(&mut *tx)
    .await?;
    tx.commit().await?;
    tracing::info!(
        client,
        named = %found.named,
        folder = %found.folder,
        downloads = moved.len(),
        "a finished download showed where the client's folder lies here"
    );
    Ok(true)
}

/// Whether something lies at a stored path below the root.
fn there(root: &Path, path: &str) -> bool {
    root.to_str()
        .and_then(|r| below(path.trim_end_matches('/'), r.trim_end_matches('/')))
        .map(|rest| rest.trim_start_matches('/'))
        .filter(|rest| !rest.is_empty() && valid_relative(rest))
        .is_some_and(|rest| {
            !matches!(
                tree::walk(root, rest, 1, ENTRIES),
                Ok(Walked::Missing) | Err(_)
            )
        })
}

/// The folder a client's path stands for: the longest end of the path that lies in the completed
/// downloads folder, or in a folder directly below it, and is as large as the client lists. Two
/// different places that fit as well say nothing.
fn look(root: &Path, named: &str, size: i64, torrent: bool) -> Option<ClientFolder> {
    let parts: Vec<&str> = named.split('/').collect();
    let mut bases = vec![String::new()];
    if let Ok(Some(entries)) = tree::list(root, "", ENTRIES) {
        bases.extend(
            entries
                .into_iter()
                .filter(|e| e.kind == EntryKind::Folder && !e.relative.starts_with('.'))
                .map(|e| e.relative)
                .take(BASES),
        );
    }
    let top = root.to_str()?.trim_end_matches('/');
    // Each place that fits, with how many parts of its path agree.
    let mut fitting: Vec<(usize, String, ClientFolder)> = Vec::new();
    for base in &bases {
        // The first part is the root of the client's own files, or its drive.
        for from in 1..parts.len() {
            let end = parts[from..].join("/");
            if end.is_empty() || !valid_relative(&end) {
                continue;
            }
            let (place, folder) = if base.is_empty() {
                (end, top.to_string())
            } else {
                (format!("{base}/{end}"), format!("{top}/{base}"))
            };
            if fits(root, &place, size, torrent) {
                let named = parts[..from].join("/");
                fitting.push((parts.len() - from, place, ClientFolder { named, folder }));
                break;
            }
        }
    }
    let agree = fitting.iter().map(|(n, _, _)| *n).max()?;
    fitting.retain(|(n, _, _)| *n == agree);
    let (_, place, folder) = fitting.first().cloned()?;
    fitting
        .iter()
        .all(|(_, other, _)| *other == place)
        .then_some(folder)
}

/// Whether what lies at `place` is as large as the client lists: one file of a torrent to the
/// byte; a folder no smaller, and no more than its archives unpacked would make it. A usenet
/// job's size is that of its archives, so half of it is enough.
fn fits(root: &Path, place: &str, size: i64, torrent: bool) -> bool {
    let least = if torrent { size } else { size / 2 };
    let most = size.saturating_mul(2).saturating_add(64 << 20);
    match tree::walk(root, place, DEPTH, ENTRIES) {
        Ok(Walked::File(n)) => i64::try_from(n).is_ok_and(|n| {
            n > 0
                && if torrent {
                    n == size
                } else {
                    (least..=most).contains(&n)
                }
        }),
        Ok(Walked::Folder { entries, .. }) => {
            let held = entries
                .iter()
                .filter(|e| e.kind == EntryKind::File)
                .fold(0_i64, |sum, e| {
                    sum.saturating_add(i64::try_from(e.size).unwrap_or(i64::MAX))
                });
            held > 0 && (least..=most).contains(&held)
        }
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn folder(named: &str, folder: &str) -> ClientFolder {
        ClientFolder {
            named: named.into(),
            folder: folder.into(),
        }
    }

    #[test]
    fn a_path_is_told_by_the_longest_folder_that_holds_it() {
        let folders = [
            folder("/data", "/downloads"),
            folder("/data/tv", "/downloads/shows"),
            folder("D:/Done", "/downloads/pc"),
        ];
        for (named, here) in [
            ("/data/Film", "/downloads/Film"),
            ("/data/tv/Show/", "/downloads/shows/Show"),
            ("/data", "/downloads"),
            ("/database/Film", "/database/Film"),
            (r"D:\Done\Film", "/downloads/pc/Film"),
            ("/elsewhere/Film", "/elsewhere/Film"),
        ] {
            assert_eq!(seen(&folders, named), here, "{named}");
        }
        assert_eq!(as_named(&folders, "/downloads/shows/Show"), "/data/tv/Show");
        assert_eq!(as_named(&folders, "/downloads/Film"), "/data/Film");
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn a_finished_download_shows_the_client_s_folder() {
        let root = &std::env::temp_dir().join(format!("mq-client-folders-{}", std::process::id()));
        let at = |rest: &str| format!("{}{rest}", root.display());
        let write = |path: &str, size: usize| {
            let path = root.join(path);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, vec![7_u8; size]).unwrap();
        };
        write("movies/Film.2001/film.mkv", 5000);
        write("complete/tv/Show.S01E01.mkv", 700);
        // The same names, the client's folder below or beside the one the workspace has.
        assert_eq!(
            look(root, "/data/movies/Film.2001", 5000, true),
            Some(folder("/data", &at("")))
        );
        assert_eq!(
            look(root, "/tv/Show.S01E01.mkv", 700, true),
            Some(folder("", &at("/complete")))
        );
        assert_eq!(
            look(root, "/done/Show.S01E01.mkv", 700, true),
            None,
            "a folder deeper than one level is not looked for"
        );
        // Another size, another name: not this download.
        assert_eq!(look(root, "/data/movies/Film.2001", 9000, true), None);
        assert_eq!(look(root, "/tv/Show.S01E01.mkv", 699, true), None);
        assert_eq!(look(root, "/data/movies/Other", 5000, true), None);
        // A usenet job lists its archives' size.
        assert_eq!(
            look(root, "/nzb/Film.2001", 6000, false),
            Some(folder("/nzb", &at("/movies")))
        );
        // A path that climbs out is none.
        assert_eq!(look(root, "/data/../movies/..", 5000, true), None);
        // The same download in two places: neither, unless more of one's path agrees.
        write("kept/Film.2001/film.mkv", 5000);
        assert_eq!(look(root, "/data/Film.2001", 5000, true), None);
        assert_eq!(
            look(root, "/data/movies/Film.2001", 5000, true),
            Some(folder("/data", &at("")))
        );
        std::fs::remove_dir_all(root).unwrap();
    }
}
