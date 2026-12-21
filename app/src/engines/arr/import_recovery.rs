//! Two independent Radarr actions. The caller is responsible for proof
//! of the bytes, the source and a current rule decision. The connector
//! independently checks the manager's evidence before and after each call.
use super::import_edit::{Record, folder, id};
use super::*;
use crate::core::outbound::{CallKind, Class, SendCheck};
use singularr_sdk::kinds::{ImportEvidence, ImportRecovery, RecoveryReceipt as Event};
use std::collections::HashSet;

const LIMIT: usize = 100;
const SMALL: usize = 2 * 1024 * 1024;
const HISTORY: usize = 4 * 1024 * 1024;

fn positive_number(value: &Value, expected: i64) -> bool {
    expected > 0
        && (value.as_i64() == Some(expected)
            || value.as_str().is_some_and(|v| {
                !v.starts_with('0')
                    && v.bytes().all(|b| b.is_ascii_digit())
                    && v.parse::<i64>() == Ok(expected)
            }))
}

// Older deletion events may omit the file number. Never ignore a
// conflicting or malformed number when the manager supplies one.
fn file_number(data: &Value) -> Result<Option<i64>, ()> {
    let fields = data.as_object().ok_or(())?;
    let mut number = None;
    for (key, value) in fields {
        if !key.eq_ignore_ascii_case("fileId") && !key.eq_ignore_ascii_case("movieFileId") {
            continue;
        }
        let n = value
            .as_i64()
            .or_else(|| value.as_str()?.parse().ok())
            .ok_or(())?;
        if !id(n) || !positive_number(value, n) || number.is_some_and(|old| old != n) {
            return Err(());
        }
        number = Some(n);
    }
    Ok(number)
}

fn valid(s: &ImportEvidence) -> bool {
    let m = &s.before;
    let Some(relative) = &m.relative_path else {
        return false;
    };
    id(m.movie_id)
        && id(m.tmdb_id)
        && id(m.profile_id)
        && id(m.file_id)
        && s.bytes > 0
        && id(s.grab_id)
        && id(s.import_id)
        && s.grab_id < s.import_id
        && s.grabbed < s.imported
        && s.imported.timestamp() == s.added.timestamp()
        && s.imported <= s.started
        && s.started <= Utc::now()
        && !s.download_id.is_empty()
        && s.download_id.len() <= 200
        && s.download_id
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'-' | b'_' | b'.'))
        && folder(&m.root)
        && m.path.starts_with(&format!("{}/", m.root))
        && folder(&format!("{}/{relative}", m.path))
        && m.tags.len() <= TAGS_MAX
        && m.tags.iter().copied().all(id)
        && m.tags.iter().collect::<HashSet<_>>().len() == m.tags.len()
}

fn timestamp(v: &Value) -> Option<DateTime<Utc>> {
    v.as_str()?.parse().ok()
}

fn same_file(file: &Value, s: &ImportEvidence) -> bool {
    let m = &s.before;
    let Some(relative) = &m.relative_path else {
        return false;
    };
    file["id"] == m.file_id
        && file["movieId"] == m.movie_id
        && file["relativePath"].as_str() == Some(relative)
        && file["path"] == format!("{}/{relative}", m.path)
        && file["size"] == s.bytes
        && timestamp(&file["dateAdded"]) == Some(s.added)
}

// A page with missing or truncated records cannot exclude competing
// grabs. Use exact pages for the movie and the download independently.
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Page {
    page: usize,
    page_size: usize,
    total_records: usize,
    records: Vec<Record>,
    #[serde(flatten)]
    _extra: std::collections::BTreeMap<String, serde::de::IgnoredAny>,
}

#[derive(Default)]
struct Evidence {
    title: String,
    removed: Option<Event>,
    failed: Option<Event>,
}

impl Page {
    fn evidence(&self, s: &ImportEvidence, by_download: bool) -> Option<Evidence> {
        if self.page != 1
            || self.page_size != LIMIT
            || self.total_records != self.records.len()
            || self.total_records > LIMIT
        {
            return None;
        }
        let m = &s.before;
        let relative = m.relative_path.as_ref()?;
        let path = format!("{}/{relative}", m.path);
        let mut result = Evidence::default();
        let mut seen = HashSet::new();
        let mut previous = Utc::now();
        let mut imported = false;
        let mut failed_title = None;
        for Record(row) in &self.records {
            let n = row["id"].as_i64()?;
            let at = timestamp(&row["date"])?;
            if !id(n)
                || !seen.insert(n)
                || at > previous
                || row["movieId"] != m.movie_id
                || !row["seriesId"].is_null()
                || !row["episodeId"].is_null()
            {
                return None;
            }
            previous = at;
            let event = row["eventType"].as_str()?;
            if (n == s.import_id || event == "movieFileDeleted" && n > s.import_id)
                && file_number(row).ok()?.is_some_and(|file| file != m.file_id)
            {
                return None;
            }
            let data = &row["data"];
            let download = match &row["downloadId"] {
                Value::String(d) if d.trim() == d && !d.is_empty() => {
                    d.eq_ignore_ascii_case(&s.download_id)
                }
                Value::Null => false,
                _ => return None,
            };
            if by_download && !download {
                return None;
            }
            if n == s.grab_id {
                if !download || at != s.grabbed || event != "grabbed" {
                    return None;
                }
                let title = row["sourceTitle"].as_str()?;
                if title.trim().is_empty() {
                    return None;
                }
                result.title = title.to_owned();
            } else if n == s.import_id {
                if !download
                    || at != s.imported
                    || event != "downloadFolderImported"
                    || data["importedPath"] != path
                    || !positive_number(&data["fileId"], m.file_id)
                    || file_number(data).ok()? != Some(m.file_id)
                    || !positive_number(&data["size"], s.bytes)
                {
                    return None;
                }
                imported = true;
            } else if event == "movieFileDeleted"
                && !by_download
                && n > s.import_id
                && at > s.imported
            {
                if !row["downloadId"].is_null()
                    || result.removed.is_some()
                    || data["reason"] != "Manual"
                    || file_number(data)
                        .ok()?
                        .is_some_and(|file| file != m.file_id)
                    || !positive_number(&data["size"], s.bytes)
                    || !(row["sourceTitle"] == path
                        || row["sourceTitle"].as_str() == Some(relative))
                {
                    return None;
                }
                result.removed = Some(Event { id: n, at });
            } else if event == "downloadFailed" && download && n > s.import_id && at > s.imported {
                if result.failed.is_some() || data["message"] != "Manually marked as failed" {
                    return None;
                }
                failed_title = Some(row["sourceTitle"].as_str()?);
                result.failed = Some(Event { id: n, at });
            } else {
                if download || n >= s.import_id || at >= s.imported {
                    return None;
                }
                // Even an earlier import can claim this file, including
                // another import within the file timestamp's resolution.
                if matches!(event, "downloadFolderImported" | "movieFolderImported")
                    && (file_number(data).ok()? == Some(m.file_id)
                        || file_number(row).ok()? == Some(m.file_id)
                        || (at.timestamp() == s.added.timestamp() && data["importedPath"] == path))
                {
                    return None;
                }
            }
        }
        (!result.title.is_empty()
            && imported
            && failed_title.is_none_or(|title| title == result.title))
        .then_some(result)
    }
}

fn call(source: &ImportEvidence, op: ImportRecovery) -> (&'static str, Method, String) {
    match op {
        ImportRecovery::Recycle => (
            DELETE_FILE,
            Method::Delete,
            format!("/moviefile/{}", source.before.file_id),
        ),
        ImportRecovery::MarkFailed(_) => (
            MARK_FAILED,
            Method::Post,
            format!("/history/failed/{}", source.grab_id),
        ),
    }
}

impl Radarr {
    fn cannot_recover(&self) -> EngineError {
        EngineError::NotSent {
            engine: self.client.engine.id.clone(),
            message: "Check the movie file, grab and recycle bin before continuing.".into(),
        }
    }

    async fn history_evidence(
        &self,
        source: &ImportEvidence,
    ) -> Result<Option<Evidence>, EngineError> {
        let page = |selector: &str| {
            format!(
                "/history?page=1&pageSize={LIMIT}&sortKey=date&sortDirection=descending&{selector}"
            )
        };
        let movies: Page = self
            .read_import(
                "movie history",
                &page(&format!("movieIds={}", source.before.movie_id)),
                HISTORY,
            )
            .await?;
        let Some(movie) = movies.evidence(source, false) else {
            return Ok(None);
        };
        let downloads: Page = self
            .read_import(
                "grab history",
                &page(&format!(
                    "downloadId={}",
                    encode_component(&source.download_id)
                )),
                HISTORY,
            )
            .await?;
        let Some(download) = downloads.evidence(source, true) else {
            return Ok(None);
        };
        Ok((movie.title == download.title && movie.failed == download.failed).then_some(movie))
    }

    async fn file_state(&self, source: &ImportEvidence, gone: bool) -> Result<bool, EngineError> {
        let mut expected = source.before.clone();
        if gone {
            expected.file_id = 0;
            expected.relative_path = None;
        }
        let movie: Record = self
            .read_import(
                "current movie",
                &format!("/movie/{}", expected.movie_id),
                SMALL,
            )
            .await?;
        if !movie.matches(&expected) || (!gone && !same_file(&movie.0["movieFile"], source)) {
            return Ok(false);
        }
        let files: Vec<Record> = self
            .read_import(
                "movie files",
                &format!("/moviefile?movieId={}", expected.movie_id),
                SMALL,
            )
            .await?;
        Ok(if gone {
            files.is_empty()
        } else {
            files.len() == 1 && same_file(&files[0].0, source)
        })
    }

    async fn bin_for(&self, source: &ImportEvidence) -> Result<bool, EngineError> {
        let settings: Record = self
            .read_import("movie recycle bin", "/config/mediamanagement", 64 * 1024)
            .await?;
        let Some(bin) = settings.0["recycleBin"].as_str() else {
            return Ok(false);
        };
        let folder_path = &source.before.path;
        Ok(folder(bin)
            && bin != folder_path
            && !bin.starts_with(&format!("{folder_path}/"))
            && !folder_path.starts_with(&format!("{bin}/")))
    }

    async fn permitted_recovery(
        &self,
        source: &ImportEvidence,
        op: ImportRecovery,
    ) -> Result<bool, EngineError> {
        let Some(evidence) = self.history_evidence(source).await? else {
            return Ok(false);
        };
        if evidence.failed.is_some() {
            return Ok(false);
        }
        match op {
            ImportRecovery::Recycle => Ok(evidence.removed.is_none()
                && self.file_state(source, false).await?
                && self.bin_for(source).await?),
            ImportRecovery::MarkFailed(prior) => Ok(evidence.removed == Some(prior)
                && prior.at <= source.started
                && self.file_state(source, true).await?),
        }
    }

    pub(super) async fn submit_recovery(
        &self,
        source: &ImportEvidence,
        op: ImportRecovery,
        check: &dyn SendCheck,
    ) -> Result<ManagerActed, EngineError> {
        let (action, method, path) = call(source, op);
        let url = format!("{}/api/v3{path}", self.client.base);
        if !valid(source) || source.before.integration != self.client.engine.id {
            return Err(self.cannot_recover());
        }
        let (_, host, class) = self
            .client
            .out
            .allowlist()
            .classify(method, &url, &Body::None)?;
        if host.label != source.before.integration
            || class != Class::Act(action)
            || !self
                .permitted_recovery(source, op)
                .await
                .map_err(|_| self.cannot_recover())?
        {
            return Err(self.cannot_recover());
        }
        let req = OutRequest {
            method,
            url: url.clone(),
            headers: vec![("X-Api-Key".into(), self.client.api_key.clone())],
            body: Body::None,
            timeout: None,
            kind: CallKind::Other,
        };
        let res = self.client.out.send_checked(req, check).await?;
        expect_ok(&url, &res)?;
        if res.status != 200 {
            return Err(self.unconfirmed());
        }
        Ok(ManagerActed::Done { command: None })
    }

    fn unconfirmed(&self) -> EngineError {
        EngineError::Decode {
            engine: self.client.engine.id.clone(),
            what: "import recovery",
            message: "The movie manager did not confirm the action.".into(),
        }
    }

    pub(super) async fn verify_recovery(
        &self,
        source: &ImportEvidence,
        op: ImportRecovery,
    ) -> Result<Option<Event>, EngineError> {
        if !valid(source) || source.before.integration != self.client.engine.id {
            return Ok(None);
        }
        let Some(evidence) = self
            .history_evidence(source)
            .await
            .map_err(|_| self.unconfirmed())?
        else {
            return Ok(None);
        };
        let Some(removed) = evidence.removed else {
            return Ok(None);
        };
        let receipt = match op {
            ImportRecovery::Recycle if evidence.failed.is_none() => Some(removed),
            ImportRecovery::MarkFailed(prior) if prior == removed && prior.at <= source.started => {
                evidence
                    .failed
                    .filter(|f| f.id > removed.id && f.at >= removed.at)
            }
            _ => None,
        };
        let Some(receipt) = receipt.filter(|r| r.at >= source.started) else {
            return Ok(None);
        };
        Ok(self
            .file_state(source, true)
            .await
            .map_err(|_| self.unconfirmed())?
            .then_some(receipt))
    }
}
