//! Manager folders are remote paths. Never resolve them on the workspace host.
use super::import_edit::{Record, id};
use super::*;

const MAX: usize = 4 << 20;
#[derive(Deserialize)]
pub struct ManagerRoot {
    pub path: String,
    pub accessible: Option<bool>,
}
#[derive(Deserialize)]
struct Listing {
    directories: Vec<Directory>,
    files: Option<Vec<Directory>>,
}
#[derive(Deserialize)]
struct Directory {
    path: String,
}

/// The public fields are the preview. Only the connector holds the original record.
pub struct MissingMovie {
    pub id: i64,
    pub tmdb: i64,
    pub title: String,
    pub path: String,
    pub root: String,
    record: Value,
}

fn separator(p: &str) -> char {
    if p.starts_with('/') { '/' } else { '\\' }
}
fn drive(p: &str) -> bool {
    p.len() >= 3 && p.as_bytes()[0].is_ascii_alphabetic() && p[1..].starts_with(":\\")
}
fn volume(p: &str) -> bool {
    p == "/" || (p.len() == 3 && drive(p))
}
fn clean(p: &str) -> bool {
    if p.len() > 2048
        || p.chars()
            .any(|c| c.is_control() || matches!(c,'\u{202a}'..='\u{202e}'|'\u{2066}'..='\u{2069}'))
    {
        return false;
    }
    if volume(p) {
        return true;
    }
    let tail = if let Some(rest) = p.strip_prefix('/') {
        rest
    } else if drive(p) {
        &p[3..]
    } else {
        return false;
    };
    tail.split(separator(p)).all(|s| {
        !s.is_empty() && s.trim() == s && !matches!(s, "." | "..") && !s.contains(['/', '\\', ':'])
    })
}
fn trim(p: &str) -> &str {
    if volume(p) {
        p
    } else {
        p.strip_suffix(separator(p)).unwrap_or(p)
    }
}
pub fn folder_parent(p: &str) -> Option<&str> {
    if p.is_empty() || !clean(p) {
        return None;
    }
    if volume(p) {
        return Some("");
    }
    let (parent, _) = p.rsplit_once(separator(p))?;
    Some(if parent.is_empty() {
        "/"
    } else if drive(p) && parent.len() == 2 {
        &p[..3]
    } else {
        parent
    })
}
fn overlaps(a: &str, b: &str) -> bool {
    let inside = |a: &str, b: &str| {
        a.strip_prefix(b)
            .is_some_and(|tail| tail.is_empty() || tail.starts_with(separator(b)))
    };
    if drive(a) && drive(b) {
        let (a, b) = (a.to_lowercase(), b.to_lowercase());
        inside(&a, &b) || inside(&b, &a)
    } else {
        inside(a, b) || inside(b, a)
    }
}

impl ArrClient {
    fn folder_error(&self) -> EngineError {
        EngineError::NotSent {
            engine: self.engine.id.clone(),
            message: "Review the manager and folder again.".into(),
        }
    }
    pub async fn manager_roots(&self) -> Result<Vec<ManagerRoot>, EngineError> {
        let mut roots: Vec<ManagerRoot> =
            self.get_limited("root folders", "/rootfolder", MAX).await?;
        for r in &mut roots {
            r.path = trim(&r.path).to_owned();
            if !clean(&r.path) || volume(&r.path) {
                return Err(self.folder_error());
            }
        }
        roots.sort_by(|a, b| a.path.cmp(&b.path));
        if roots.windows(2).any(|w| w[0].path == w[1].path) {
            return Err(self.folder_error());
        }
        Ok(roots)
    }
    pub async fn folder_children(&self, p: &str) -> Result<Vec<String>, EngineError> {
        if !p.is_empty() && !clean(p) {
            return Err(self.folder_error());
        }
        let directory = if p.is_empty() || volume(p) {
            p.to_owned()
        } else {
            format!("{p}{}", separator(p))
        };
        let found: Listing = self
            .get_limited(
                "manager folders",
                &format!(
                    "/filesystem?path={}&includeFiles=false",
                    encode_component(&directory)
                ),
                MAX,
            )
            .await?;
        let mut paths: Vec<_> = found
            .directories
            .iter()
            .filter_map(|d| {
                let child = trim(&d.path);
                let parent = folder_parent(child)?;
                let direct = parent == p || (p.is_empty() && parent == "/");
                (direct && child != p && child != "/").then(|| child.to_owned())
            })
            .collect();
        paths.sort();
        paths.dedup();
        Ok(paths)
    }
    // Browsing intentionally filters malformed entries. For a write, an
    // incomplete or mismatched view of the destination proves nothing.
    async fn check_vacancy(&self, root: &str, destination: &str) -> Result<(), EngineError> {
        let directory = format!("{root}{}", separator(root));
        let listing: Listing = self
            .get_limited(
                "destination contents",
                &format!(
                    "/filesystem?path={}&includeFiles=true",
                    encode_component(&directory)
                ),
                MAX,
            )
            .await?;
        let files = listing.files.ok_or_else(|| self.folder_error())?;
        let target = destination.to_lowercase();
        for entry in listing.directories.into_iter().chain(files) {
            let child = trim(&entry.path);
            if folder_parent(child) != Some(root) || child.to_lowercase() == target {
                return Err(self.folder_error());
            }
        }
        Ok(())
    }
    pub async fn missing_movie(&self, tmdb: i64) -> Result<MissingMovie, EngineError> {
        if self.engine.kind != TitleKind::Movie || !id(tmdb) {
            return Err(self.folder_error());
        }
        let movies: Vec<Record> = self
            .get_limited("movie", &format!("/movie?tmdbId={tmdb}"), MAX)
            .await?;
        let [Record(summary)] = movies.as_slice() else {
            return Err(self.folder_error());
        };
        let key = summary["id"]
            .as_i64()
            .filter(|n| id(*n))
            .ok_or_else(|| self.folder_error())?;
        if summary["tmdbId"] != tmdb {
            return Err(self.folder_error());
        }
        let Record(row) = self
            .get_limited("movie", &format!("/movie/{key}"), MAX)
            .await?;
        let path = row["path"].as_str().unwrap_or_default();
        let root = trim(row["rootFolderPath"].as_str().unwrap_or_default());
        let title = row["title"].as_str().unwrap_or_default();
        if row["id"] != key
            || row["tmdbId"] != tmdb
            || row["hasFile"] != false
            || row["movieFileId"] != 0
            || !row["movieFile"].is_null()
            || !row["monitored"].is_boolean()
            || !row["qualityProfileId"].as_i64().is_some_and(id)
            || !row["tags"].is_array()
            || !clean(root)
            || volume(root)
            || folder_parent(path) != Some(root)
            || title.is_empty()
            || title.len() > 512
        {
            return Err(self.folder_error());
        }
        Ok(MissingMovie {
            id: key,
            tmdb,
            title: title.into(),
            path: path.into(),
            root: root.into(),
            record: row,
        })
    }

    /// Re-read the parent before registering a directory. Re-read the movie before
    /// changing its future destination. A response alone never proves success.
    pub async fn save_manager_folder(
        &self,
        path: &str,
        movie: Option<&MissingMovie>,
    ) -> Result<(), EngineError> {
        if self.engine.kind != TitleKind::Movie || !clean(path) || volume(path) {
            return Err(self.folder_error());
        }
        if self.status().await?.app.as_deref() != Some("Radarr") {
            return Err(self.folder_error());
        }
        let roots = self.manager_roots().await?;
        if let Some(before) = movie {
            if !roots
                .iter()
                .any(|r| r.path == path && r.accessible == Some(true))
                || !roots.iter().any(|r| r.path == before.root)
                || overlaps(&before.root, path)
                || separator(path) != separator(&before.root)
            {
                return Err(self.folder_error());
            }
            let leaf = before
                .path
                .rsplit(separator(path))
                .next()
                .ok_or_else(|| self.folder_error())?;
            let dest = format!("{path}{}{leaf}", separator(path));
            if !clean(&dest) {
                return Err(self.folder_error());
            }
            self.check_vacancy(path, &dest).await?;
            let fresh = self.missing_movie(before.tmdb).await?;
            if fresh.record != before.record {
                return Err(self.folder_error());
            }
            let mut body = fresh.record;
            body["rootFolderPath"] = json!(path);
            body["path"] = json!(dest);
            self.out.save_folder(Some(fresh.id), body).await?;
            let after = self.missing_movie(before.tmdb).await?;
            if after.id != before.id
                || after.path != dest
                || after.root != path
                || ["qualityProfileId", "tags", "monitored"]
                    .iter()
                    .any(|&k| after.record[k] != before.record[k])
            {
                return Err(self.folder_error());
            }
        } else {
            if roots.iter().any(|r| overlaps(&r.path, path)) {
                return Err(self.folder_error());
            }
            let parent = folder_parent(path).ok_or_else(|| self.folder_error())?;
            if !self
                .folder_children(parent)
                .await?
                .iter()
                .any(|p| p == path)
            {
                return Err(self.folder_error());
            }
            self.out.save_folder(None, json!({"path":path})).await?;
            if !self
                .manager_roots()
                .await?
                .iter()
                .any(|r| r.path == path && r.accessible == Some(true))
            {
                return Err(self.folder_error());
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn only_absolute_folders_and_one_level_at_a_time() {
        assert_eq!(folder_parent("/mnt/movies"), Some("/mnt"));
        assert_eq!(folder_parent("D:\\Cinema"), Some("D:\\"));
        assert_eq!(folder_parent("D:\\"), Some(""));
        for bad in [
            "../../etc",
            "/mnt/./a",
            "/mnt/../a",
            "/mnt//a",
            "/mnt/a\\b",
            "C:relative",
            "//server/path",
            "/one\n",
        ] {
            assert_eq!(folder_parent(bad), None);
        }
        assert!(overlaps("/films", "/films/4k"));
        assert!(!overlaps("/films", "/films2"));
    }
}
