//! OpenSubtitles.com over an endpoint the host holds: what is asked, and what an answer means. The
//! key, the account, the hosts and the limits stay in the host.

#![forbid(unsafe_code)]

use serde::Deserialize;
use serde_json::{Value, json};
use singularr_sdk::http::OutResponse;
use singularr_sdk::model::TitleKind;
use singularr_sdk::numbers::at_tmdb;
use singularr_sdk::subtitles::{
    ACCOUNT_PATH, Allowance, Downloaded, FORMATS_PATH, OPENSUBTITLES_FILES_HOST, OfferTitle,
    SEARCH_PATH, SubtitleError, SubtitleFile, SubtitleOffer, SubtitleProvider, SubtitleQuery,
};
use singularr_sdk::{DateTime, Utc, async_trait};
use std::sync::Arc;

/// Answers of one search read at most: 50 subtitles each, those for the same file first.
const PAGES: u32 = 3;

#[async_trait]
pub trait Endpoint: Send + Sync {
    /// Sign in again at the next call, also after a sign-in that was refused: the owner asks.
    async fn renew(&self);
    /// Whether it has an account. Without one only a key is known.
    fn signs_in(&self) -> bool;
    /// A read at the provider, with the account when `signed`.
    async fn get(&self, path: &str, signed: bool) -> Result<OutResponse, SubtitleError>;
    /// Ask for a file's address, with the account. Spends one download.
    async fn download(&self, body: Value) -> Result<OutResponse, SubtitleError>;
    /// Read a file at its address, without the key or the account.
    async fn file(&self, address: &str) -> Result<OutResponse, SubtitleError>;
}

pub struct OpenSubtitles(pub Arc<dyn Endpoint>);

#[derive(Deserialize)]
struct Page {
    #[serde(default)]
    total_pages: u32,
    data: Vec<Value>,
}

#[derive(Deserialize)]
struct Entry {
    attributes: Attributes,
}

#[derive(Deserialize)]
struct Attributes {
    language: Option<String>,
    release: Option<String>,
    download_count: Option<i64>,
    hearing_impaired: Option<bool>,
    foreign_parts_only: Option<bool>,
    fps: Option<f64>,
    from_trusted: Option<bool>,
    ai_translated: Option<bool>,
    machine_translated: Option<bool>,
    moviehash_match: Option<bool>,
    upload_date: Option<DateTime<Utc>>,
    feature_details: Option<Feature>,
    #[serde(default)]
    files: Vec<File>,
}

#[derive(Deserialize)]
struct Feature {
    tmdb_id: Option<i64>,
    parent_tmdb_id: Option<i64>,
    parent_imdb_id: Option<i64>,
    season_number: Option<i32>,
    episode_number: Option<i32>,
}

#[derive(Deserialize)]
struct File {
    file_id: i64,
    file_name: Option<String>,
}

#[derive(Deserialize)]
struct Account {
    data: AccountData,
}

#[derive(Deserialize)]
struct AccountData {
    allowed_downloads: Option<i64>,
    remaining_downloads: Option<i64>,
    downloads_count: Option<i64>,
}

#[derive(Deserialize)]
struct Link {
    link: Option<String>,
    file_name: Option<String>,
    remaining: Option<i64>,
    reset_time_utc: Option<DateTime<Utc>>,
}

fn decode<T: serde::de::DeserializeOwned>(res: &OutResponse) -> Result<T, SubtitleError> {
    serde_json::from_slice(&res.body).map_err(|e| SubtitleError::Decode(e.to_string()))
}

/// The provider's codes of a language: both forms of one it only has by region.
pub fn codes(language: &str) -> Vec<String> {
    match language.to_ascii_lowercase().as_str() {
        "pt" => vec!["pt-br".into(), "pt-pt".into()],
        "zh" => vec!["zh-cn".into(), "zh-tw".into()],
        "nb" => vec!["no".into()],
        code => vec![code.to_string()],
    }
}

/// A provider's code as this program writes it: `en`, `pt-BR`. None for one of its own (`ze`, two
/// languages at once).
pub fn language(code: &str) -> Option<String> {
    let mut parts = code.split('-');
    let own = parts.next()?.to_ascii_lowercase();
    let region = parts.next();
    if parts.next().is_some()
        || !matches!(own.len(), 2 | 3)
        || !own.bytes().all(|b| b.is_ascii_lowercase())
        || matches!(own.as_str(), "ze" | "ea" | "sp")
    {
        return None;
    }
    match region {
        None => Some(own),
        Some(r) if r.len() == 2 && r.bytes().all(|b| b.is_ascii_alphabetic()) => {
            Some(format!("{own}-{}", r.to_ascii_uppercase()))
        }
        Some(_) => None,
    }
}

/// The search of a query: its parameters in order, in lower case and without a default one, or the
/// provider answers with another address.
pub fn search_path(q: &SubtitleQuery, page: u32) -> String {
    let mut languages: Vec<String> = q.languages.iter().flat_map(|l| codes(l)).collect();
    languages.sort_unstable();
    languages.dedup();
    let mut args: Vec<(&str, String)> = vec![
        (
            "foreign_parts_only",
            if q.forced { "only" } else { "exclude" }.into(),
        ),
        ("languages", languages.join(",")),
    ];
    if q.machine {
        args.push(("machine_translated", "include".into()));
    } else {
        args.push(("ai_translated", "exclude".into()));
    }
    if let Some(hash) = &q.hash {
        args.push(("moviehash", hash.to_ascii_lowercase()));
    }
    match (q.kind, q.episode) {
        (TitleKind::Show, Some((season, episode))) => args.extend([
            match (at_tmdb(q.tmdb), q.imdb) {
                (None, Some(imdb)) => ("parent_imdb_id", imdb.to_string()),
                _ => ("parent_tmdb_id", q.tmdb.to_string()),
            },
            ("season_number", season.to_string()),
            ("episode_number", episode.to_string()),
        ]),
        _ => args.push(("tmdb_id", q.tmdb.to_string())),
    }
    args.push((
        "type",
        if q.kind == TitleKind::Movie {
            "movie"
        } else {
            "episode"
        }
        .into(),
    ));
    if page > 1 {
        args.push(("page", page.to_string()));
    }
    args.sort_unstable();
    let text: Vec<String> = args.into_iter().map(|(k, v)| format!("{k}={v}")).collect();
    format!("{SEARCH_PATH}?{}", text.join("&"))
}

fn title_of(q: &SubtitleQuery, f: Option<&Feature>) -> OfferTitle {
    let Some(f) = f else {
        return OfferTitle::Unknown;
    };
    let said = match q.episode {
        Some((season, episode)) => vec![
            match at_tmdb(q.tmdb) {
                Some(ours) => f.parent_tmdb_id.map(|id| id == ours),
                None => f.parent_imdb_id.zip(q.imdb).map(|(id, ours)| id == ours),
            },
            f.season_number.map(|n| n == season),
            f.episode_number.map(|n| n == episode),
        ],
        None => vec![f.tmdb_id.map(|id| id == q.tmdb)],
    };
    if said.contains(&Some(false)) {
        OfferTitle::Other
    } else if said.contains(&None) {
        OfferTitle::Unknown
    } else {
        OfferTitle::Same
    }
}

fn offer(q: &SubtitleQuery, a: Attributes) -> Option<SubtitleOffer> {
    let first = a.files.first()?;
    // The name of the file says the release where its uploader did not.
    let release = [a.release.as_deref(), first.file_name.as_deref()]
        .into_iter()
        .flatten()
        .map(str::trim)
        .find(|s| !s.is_empty())
        .unwrap_or_default()
        .to_string();
    Some(SubtitleOffer {
        file: first.file_id,
        language: language(a.language.as_deref()?)?,
        release,
        title: title_of(q, a.feature_details.as_ref()),
        same_file: a.moviehash_match == Some(true),
        forced: a.foreign_parts_only == Some(true),
        sdh: a.hearing_impaired == Some(true),
        machine: a.machine_translated == Some(true) || a.ai_translated == Some(true),
        trusted: a.from_trusted == Some(true),
        fps: a.fps.filter(|f| (10.0..=120.0).contains(f)),
        parts: a.files.len(),
        downloads: a.download_count.unwrap_or(0).max(0),
        uploaded_at: a.upload_date,
    })
}

/// An address of the provider's own files, and of nothing else.
fn own(address: &str) -> bool {
    address
        .strip_prefix("https://")
        .and_then(|rest| rest.strip_prefix(OPENSUBTITLES_FILES_HOST))
        .is_some_and(|path| path.starts_with("/download/"))
}

#[async_trait]
impl SubtitleProvider for OpenSubtitles {
    async fn search(&self, wanted: &SubtitleQuery) -> Result<Vec<SubtitleOffer>, SubtitleError> {
        // A title no id here names cannot be asked for.
        if wanted.languages.is_empty() || (at_tmdb(wanted.tmdb).is_none() && wanted.imdb.is_none())
        {
            return Ok(Vec::new());
        }
        let mut out: Vec<SubtitleOffer> = Vec::new();
        for page in 1..=PAGES {
            let res = self.0.get(&search_path(wanted, page), false).await?;
            let answer: Page = decode(&res)?;
            let count = answer.data.len();
            // An entry of another shape is left out. All of them of another shape is no answer.
            let read: Vec<Attributes> = answer
                .data
                .into_iter()
                .filter_map(|v| serde_json::from_value::<Entry>(v).ok())
                .map(|e| e.attributes)
                .collect();
            if count > 0 && read.is_empty() {
                return Err(SubtitleError::Decode("no entry could be read".to_string()));
            }
            out.extend(read.into_iter().filter_map(|a| offer(wanted, a)));
            if count == 0 || page >= answer.total_pages {
                break;
            }
        }
        let mut seen = std::collections::HashSet::new();
        out.retain(|o| seen.insert(o.file));
        Ok(out)
    }

    async fn check(&self) -> Result<Option<Allowance>, SubtitleError> {
        self.0.renew().await;
        self.allowance().await
    }

    async fn allowance(&self) -> Result<Option<Allowance>, SubtitleError> {
        if !self.0.signs_in() {
            self.0.get(FORMATS_PATH, false).await?;
            return Ok(None);
        }
        let account: Account = decode(&self.0.get(ACCOUNT_PATH, true).await?)?;
        let d = account.data;
        let remaining = d
            .remaining_downloads
            .or_else(|| Some(d.allowed_downloads? - d.downloads_count?))
            .ok_or_else(|| SubtitleError::Decode("the account names no allowance".to_string()))?;
        Ok(Some(Allowance {
            remaining: remaining.max(0),
            allowed: d.allowed_downloads,
            resets_at: None,
        }))
    }

    async fn download(&self, file: i64) -> Result<Downloaded, SubtitleError> {
        let res = self.0.download(json!({ "file_id": file })).await?;
        let answer: Link = decode(&res)?;
        let allowance = Allowance {
            remaining: answer.remaining.unwrap_or(0).max(0),
            allowed: None,
            resets_at: answer.reset_time_utc,
        };
        // Without an address nothing was given out: the day's downloads are used.
        let Some(link) = answer.link.filter(|_| res.status != 406) else {
            return Err(SubtitleError::Spent(allowance));
        };
        let file = if own(&link) {
            self.0.file(&link).await.map(|res| SubtitleFile {
                name: answer.file_name.unwrap_or_default(),
                content: res.body,
            })
        } else {
            Err(SubtitleError::Elsewhere)
        };
        Ok(Downloaded { allowance, file })
    }
}
