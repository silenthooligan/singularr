//! The provider's offers for a video, each with its score and why it is not taken.
use super::schedule::{FORCED, FULL, SDH, VideoRow, Want};
use super::video::{Known, speaks};
use crate::catalog::model::TitleKind;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use singularr_core::flow::languages::{LANGUAGES, terminology};
use singularr_core::release::parse;
use singularr_core::subtitle::{Offered, Points, Score, Video, score};
use singularr_sdk::numbers::at_tmdb;
use singularr_sdk::subtitles::{
    OfferTitle, SubtitleError, SubtitleOffer, SubtitleProvider, SubtitleQuery,
};
use sqlx::PgConnection;
use std::collections::HashSet;
use utoipa::ToSchema;

/// What the owner lets be taken without asking.
#[derive(Debug, Clone, Copy)]
pub struct Rules {
    pub least: i32,
    /// Also those a machine translated.
    pub machine: bool,
}

#[derive(Debug, Clone)]
pub struct Candidate {
    pub offer: SubtitleOffer,
    pub score: Score,
    /// Why it is not taken without asking. None: it is.
    pub why: Option<String>,
}

/// An offer as it is shown and kept.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct Shown {
    /// What a download names.
    pub file: String,
    /// The releases its uploader says it fits.
    pub release: String,
    pub language: String,
    pub score: i32,
    /// What the score is made of.
    pub parts: Vec<ShownPart>,
    pub sdh: bool,
    pub forced: bool,
    pub machine: bool,
    pub trusted: bool,
    /// How often it was downloaded.
    pub downloads: i64,
    /// Why Singularr does not take it by itself.
    pub why: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, ToSchema)]
pub struct ShownPart {
    pub label: String,
    pub points: i32,
}

/// The release text at most, in characters: an uploader may write a page.
const RELEASE_MAX: usize = 300;

impl Candidate {
    pub fn shown(&self) -> Shown {
        let o = &self.offer;
        Shown {
            file: o.file.to_string(),
            release: release_line(&o.release),
            language: o.language.clone(),
            score: self.score.total,
            parts: self
                .score
                .parts
                .iter()
                .map(|Points { part, points }| ShownPart {
                    label: part.label().to_string(),
                    points: *points,
                })
                .collect(),
            sdh: o.sdh,
            forced: o.forced,
            machine: o.machine,
            trusted: o.trusted,
            downloads: o.downloads,
            why: self.why.clone(),
        }
    }

    pub fn kept(&self) -> Value {
        json!(self.shown())
    }
}

/// A release text on one line.
pub fn release_line(text: &str) -> String {
    let line: Vec<&str> = text
        .split(char::is_whitespace)
        .filter(|w| !w.is_empty())
        .collect();
    line.join(" ")
        .chars()
        .filter(|c| !c.is_control())
        .take(RELEASE_MAX)
        .collect()
}

/// The release a video came as: what its import was, else its own name.
pub async fn release_of(conn: &mut PgConnection, video: &VideoRow) -> Result<String, sqlx::Error> {
    let imported: Option<String> = sqlx::query_scalar(
        "SELECT i.release FROM native_import_files f JOIN native_imports i ON i.id=f.import_id
         WHERE f.destination=$1 AND f.placed_at IS NOT NULL AND i.release<>''
         ORDER BY f.placed_at DESC LIMIT 1",
    )
    .bind(&video.path)
    .fetch_optional(conn)
    .await?;
    Ok(imported.unwrap_or_else(|| {
        let name = video.name();
        name.rsplit_once('.')
            .map_or(name, |(stem, _)| stem)
            .to_string()
    }))
}

/// A video as the score takes it.
pub fn scored(release: &str, edition: Option<&str>, known: &Known) -> Video {
    Video {
        release: parse(release),
        edition: edition.map(str::to_string),
        fps: known.fps,
    }
}

/// IMDb's number of a video's show that TMDB has no record of: what a provider knows it by.
pub async fn imdb_of(
    conn: &mut PgConnection,
    video: &VideoRow,
) -> Result<Option<i64>, sqlx::Error> {
    if at_tmdb(video.tmdb_id).is_some() {
        return Ok(None);
    }
    let id: Option<String> = sqlx::query_scalar(
        "SELECT imdb_id FROM titles WHERE kind=$1 AND tmdb_id=$2 AND imdb_id IS NOT NULL
         ORDER BY id LIMIT 1",
    )
    .bind(&video.kind)
    .bind(video.tmdb_id)
    .fetch_optional(conn)
    .await?;
    Ok(id.and_then(|id| id.trim_start_matches("tt").parse().ok()))
}

/// Everything the provider has for these wants of one video. One question for the dialogue in every
/// language, one more for the foreign parts.
pub async fn offers(
    provider: &dyn SubtitleProvider,
    video: &VideoRow,
    imdb: Option<i64>,
    known: &Known,
    wants: &[&Want],
    machine: bool,
) -> Result<Vec<SubtitleOffer>, SubtitleError> {
    let Some(kind) = TitleKind::parse(&video.kind) else {
        return Ok(Vec::new());
    };
    let mut out = Vec::new();
    for forced in [false, true] {
        let mut languages: Vec<String> = wants
            .iter()
            .filter(|w| (w.form == FORCED) == forced)
            .map(|w| w.language.clone())
            .collect();
        languages.sort_unstable();
        languages.dedup();
        if languages.is_empty() {
            continue;
        }
        let query = SubtitleQuery {
            kind,
            tmdb: video.tmdb_id,
            imdb,
            episode: video.episode(),
            languages,
            forced,
            machine,
            hash: known.hash.clone(),
        };
        out.extend(provider.search(&query).await?);
    }
    Ok(out)
}

/// The offers for one want, the best first: those that are taken without asking before the others.
pub fn rank(
    offers: &[SubtitleOffer],
    want: &Want,
    video: &Video,
    rules: Rules,
    refused: &HashSet<i64>,
) -> Vec<Candidate> {
    let mut seen = HashSet::new();
    let mut out: Vec<Candidate> = offers
        .iter()
        .filter(|o| speaks(&o.language, &want.language) != Some(false))
        .filter(|o| o.forced == (want.form == FORCED))
        .filter(|o| seen.insert(o.file))
        .map(|o| {
            let score = score(
                video,
                &Offered {
                    release: &o.release,
                    same_file: o.same_file,
                    trusted: o.trusted,
                    fps: o.fps,
                    as_wanted: o.sdh == (want.form == SDH),
                },
            );
            let why = match o.title {
                OfferTitle::Other => Some("Another title".to_string()),
                OfferTitle::Unknown if !o.same_file => Some("Title not confirmed".to_string()),
                _ if o.parts != 1 => Some("In several parts".to_string()),
                _ if refused.contains(&o.file) => Some("Not taken before".to_string()),
                _ if want.form == SDH && !o.sdh => {
                    Some("No captions for the hearing impaired".to_string())
                }
                _ if speaks(&o.language, &want.language).is_none() => {
                    Some("Region not named".to_string())
                }
                _ if o.machine && !rules.machine => Some("Translated by a machine".to_string()),
                _ if score.total < rules.least => Some(format!("Score below {}", rules.least)),
                _ => None,
            };
            Candidate {
                offer: o.clone(),
                score,
                why,
            }
        })
        .collect();
    out.sort_by_key(|c| {
        std::cmp::Reverse((
            c.why.is_none(),
            c.score.total,
            // A person's before a machine's, then what more people took.
            !c.offer.machine,
            c.offer.trusted,
            c.offer.downloads,
        ))
    });
    out
}

/// Whether the owner may take an offer that is not taken without asking: the right title, whole.
pub fn takeable(c: &Candidate) -> bool {
    c.offer.title != OfferTitle::Other && c.offer.parts == 1
}

/// `English`, or `English, forced`, for a line of the journal.
pub fn words(want: &Want) -> String {
    let own = want.language.split('-').next().unwrap_or_default();
    // `Spanish; Castilian`, `Greek (1453-)`: the first name.
    let name = terminology(own)
        .and_then(|code| LANGUAGES.iter().find(|(c, _)| *c == code))
        .map_or(own, |(_, name)| {
            name.split([';', '(', ',']).next().unwrap_or(name).trim()
        });
    let region = want
        .language
        .split_once('-')
        .map(|(_, r)| format!(" ({r})"));
    let form = match want.form.as_str() {
        FULL => "",
        SDH => ", SDH",
        _ => ", forced",
    };
    format!("{name}{}{form}", region.unwrap_or_default())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn offer(file: i64, release: &str) -> SubtitleOffer {
        SubtitleOffer {
            file,
            language: "en".into(),
            release: release.into(),
            title: OfferTitle::Same,
            same_file: false,
            forced: false,
            sdh: false,
            machine: false,
            trusted: false,
            fps: None,
            parts: 1,
            downloads: 0,
            uploaded_at: None,
        }
    }

    fn want(language: &str, form: &str) -> Want {
        Want {
            language: language.into(),
            form: form.into(),
        }
    }

    const RULES: Rules = Rules {
        least: 72,
        machine: false,
    };

    fn ranked(
        offers: &[SubtitleOffer],
        want: &Want,
        refused: &[i64],
    ) -> Vec<(i64, Option<String>)> {
        let video = scored("Film.2020.1080p.BluRay.x264-GRP", None, &Known::default());
        rank(
            offers,
            want,
            &video,
            RULES,
            &refused.iter().copied().collect(),
        )
        .into_iter()
        .map(|c| (c.offer.file, c.why))
        .collect()
    }

    #[test]
    fn the_right_title_in_the_right_language_is_taken() {
        let bluray = "Film.2020.1080p.BluRay.x264-GRP";
        let offers = [
            offer(1, "Film.2020.WEB-DL"),
            offer(2, bluray),
            SubtitleOffer {
                title: OfferTitle::Other,
                ..offer(3, bluray)
            },
            SubtitleOffer {
                title: OfferTitle::Unknown,
                ..offer(4, bluray)
            },
            SubtitleOffer {
                machine: true,
                ..offer(5, bluray)
            },
            SubtitleOffer {
                parts: 2,
                ..offer(6, bluray)
            },
            SubtitleOffer {
                language: "fr".into(),
                ..offer(7, bluray)
            },
            SubtitleOffer {
                forced: true,
                ..offer(8, bluray)
            },
            offer(9, bluray),
        ];
        let got = ranked(&offers, &want("en", FULL), &[9]);
        assert_eq!(got[0], (2, None));
        let why = |file: i64| {
            got.iter()
                .find(|(f, _)| *f == file)
                .map(|(_, why)| why.as_deref().unwrap_or_default())
        };
        assert_eq!(why(1), Some("Score below 72"));
        assert_eq!(why(3), Some("Another title"));
        assert_eq!(why(4), Some("Title not confirmed"));
        assert_eq!(why(5), Some("Translated by a machine"));
        assert_eq!(why(6), Some("In several parts"));
        assert_eq!(why(9), Some("Not taken before"));
        assert_eq!(why(7), None);
        assert_eq!(why(8), None);
    }

    #[test]
    fn the_same_file_comes_first_and_captions_only_where_they_are_wanted() {
        let bluray = "Film.2020.1080p.BluRay.x264-GRP";
        let offers = [
            offer(1, bluray),
            SubtitleOffer {
                same_file: true,
                sdh: true,
                ..offer(2, "")
            },
            SubtitleOffer {
                sdh: true,
                ..offer(3, bluray)
            },
        ];
        let files = |form| -> Vec<i64> {
            ranked(&offers, &want("en", form), &[])
                .into_iter()
                .filter(|(_, why)| why.is_none())
                .map(|(file, _)| file)
                .collect()
        };
        assert_eq!(files(FULL), [2, 1, 3]);
        assert_eq!(files(SDH), [2, 3]);
        assert!(files(FORCED).is_empty());
    }

    #[test]
    fn a_region_is_the_one_that_was_asked_for() {
        let bluray = "Film.2020.1080p.BluRay.x264-GRP";
        let of = |file, language: &str| SubtitleOffer {
            language: language.into(),
            ..offer(file, bluray)
        };
        let offers = [of(1, "pt-PT"), of(2, "pt"), of(3, "pt-BR")];
        let got = ranked(&offers, &want("pt-BR", FULL), &[]);
        assert_eq!(got[0], (3, None));
        assert_eq!(got[1], (2, Some("Region not named".into())));
        assert_eq!(got.len(), 2);
        assert_eq!(ranked(&offers, &want("pt", FULL), &[]).len(), 3);
    }

    #[test]
    fn words_name_the_language_and_the_form() {
        assert_eq!(words(&want("en", FULL)), "English");
        assert_eq!(words(&want("pt-BR", FORCED)), "Portuguese (BR), forced");
        assert_eq!(release_line(" A.B\r\nC.D\t/ E "), "A.B C.D / E");
    }
}
