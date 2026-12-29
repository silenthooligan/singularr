//! A subtitle translated by the AI service from another one of its video (#673).
//!
//! The first step picks the text and keeps it with the work. Each next one has some lines translated
//! and keeps them, so a new start goes on where the last one stopped. An answer that does not hold
//! every line is not used: fewer lines are asked for (`singularr_core::translation`).
use super::Subtitles;
use super::making::{self, Maker, called};
use super::schedule::VideoRow;
use super::video::{At, Text, Videos, speaks};
use super::work::{Stop, TRIES, Work};
use crate::core::error::AppResult;
use crate::engines::access::PLACEMENT;
use crate::import::subtitles::{FROM_AI, FoundSubtitle, Timed};
use crate::workflows::Runtime;
use singularr_core::captions::{self, Caption};
use singularr_core::translation::{self as lines, BATCH, BEFORE};
use singularr_sdk::ai::Ai;
use sqlx::PgPool;
use sqlx::types::Json;

/// The fewest lines asked for at once when an answer could not be used.
const LEAST: usize = 5;
/// The texts of a video that are read before it is given up: one inside it is read with the whole
/// file.
const READ: usize = 3;

pub const NO_TEXT: &str = "No text to translate";
const NO_ANSWER: &str = "The AI service did not answer";
const UNUSABLE: &str = "The AI service's answer could not be used";

/// The texts in the order they are tried: in the language spoken, in English, in any other; without
/// descriptions of the sounds first.
fn best(mut texts: Vec<Text>, wanted: &str, spoken: Option<&str>) -> Vec<Text> {
    texts.retain(|t| speaks(&t.language, wanted) == Some(false));
    let own = |t: &Text, language: &str| speaks(&t.language, language) != Some(false);
    texts.sort_by_key(|t| {
        let language = if spoken.is_some_and(|s| own(t, s)) {
            0
        } else {
            1 + u8::from(!own(t, "en"))
        };
        (language, t.sdh, matches!(t.at, At::Inside(_)))
    });
    texts
}

/// Whether so many lines are a video's whole dialogue: at least one a minute. The signs alone are
/// fewer.
fn whole(read: &[Caption]) -> bool {
    read.last()
        .is_some_and(|l| read.len() as f64 * 60.0 >= l.to)
}

/// The text the work starts from, with its language. A translation is never translated again.
async fn source(
    pool: &PgPool,
    videos: &dyn Videos,
    work: &Work,
    video: &VideoRow,
) -> AppResult<Result<(String, Vec<Caption>), Stop>> {
    let texts = match videos.texts(&video.path, video.bytes).await {
        Ok(texts) => texts,
        Err(why) => return Ok(Err(why.into())),
    };
    let ours: Vec<String> = sqlx::query_scalar(
        "SELECT path FROM library_subtitles WHERE video=$1 AND source=$2 AND path IS NOT NULL",
    )
    .bind(&video.path)
    .bind(FROM_AI)
    .fetch_all(pool)
    .await?;
    let texts = best(texts, &work.language, video.spoken.as_deref())
        .into_iter()
        .filter(|t| !matches!(&t.at, At::Beside(file) if ours.contains(file)));
    let mut why = NO_TEXT;
    for t in texts.take(READ) {
        match videos.text(&video.path, video.bytes, &t.at).await {
            Ok(text) => {
                let read = lines::lines(&text, t.sdh);
                if whole(&read) {
                    return Ok(Ok((t.language, read)));
                }
            }
            Err(e) => why = e,
        }
    }
    Ok(Err(why.into()))
}

/// Ask for the next lines, for fewer when an answer cannot be used.
async fn ask(
    ai: &dyn Ai,
    title: &str,
    rules: &str,
    before: &[(&str, &str)],
    rest: &[Caption],
) -> Result<Vec<String>, &'static str> {
    let mut most = BATCH;
    loop {
        let batch = &rest[..most.min(rest.len())];
        let question = lines::question(title, before, batch);
        let answer = ai.answer(rules, &question).await.map_err(|e| {
            tracing::warn!(error = %e, "the AI service did not translate some lines");
            NO_ANSWER
        })?;
        if let Some(new) = lines::answered(&answer, batch) {
            return Ok(new);
        }
        if most <= LEAST {
            return Err(UNUSABLE);
        }
        most /= 2;
    }
}

/// The next part of a translation. None: there are more.
pub(super) async fn translate(
    s: &impl Runtime,
    subtitles: &Subtitles,
    work: &Work,
    video: &VideoRow,
) -> AppResult<Result<Option<FoundSubtitle>, Stop>> {
    for id in [Maker::Ai.id(), PLACEMENT] {
        s.engines().access.refresh_actions(s.pool(), id).await?;
    }
    if let Some(why) = making::blocked(s.engines(), Maker::Ai) {
        return Ok(Err(why.into()));
    }
    let Some(ai) = &subtitles.ai else {
        return Ok(Err(making::NOT_SET.into()));
    };
    let parts = |lines: usize| i32::try_from(lines.div_ceil(BATCH)).unwrap_or(i32::MAX);
    let (Some(content), Some(from)) = (&work.content, &work.spoken) else {
        let (language, read) = match source(s.pool(), &*subtitles.videos, work, video).await? {
            Ok(found) => found,
            Err(stop) => return Ok(Err(stop)),
        };
        sqlx::query(
            "UPDATE subtitle_work SET content=$2,spoken=$3,total=$4,tries=0,error=NULL,next_at=now()
             WHERE act_id=$1",
        )
        .bind(work.act_id)
        .bind(captions::srt(&read).into_bytes())
        .bind(&language)
        .bind(parts(read.len()))
        .execute(s.pool())
        .await?;
        return Ok(Ok(None));
    };
    let read = lines::lines(&String::from_utf8_lossy(content), false);
    let mut translated: Vec<String> = work
        .parts
        .iter()
        .filter_map(|p| serde_json::from_str::<Vec<String>>(p).ok())
        .flatten()
        .collect();
    let done = translated.len().min(read.len());
    if done < read.len() {
        let before: Vec<(&str, &str)> = (done.saturating_sub(BEFORE)..done)
            .map(|n| (read[n].text.as_str(), translated[n].as_str()))
            .collect();
        let rules = lines::rules(&called(from), &called(&work.language));
        let new = match ask(&**ai, &video.title, &rules, &before, &read[done..]).await {
            Ok(new) => new,
            // The same model answers no better a day later.
            Err(UNUSABLE) if work.tries >= TRIES => return Ok(Err(UNUSABLE.into())),
            Err(why) => return Ok(Err(Stop::Wait(why.to_string()))),
        };
        let mut all = work.parts.0.clone();
        all.push(serde_json::to_string(&new).unwrap_or_default());
        translated.extend(new);
        let left = read.len() - translated.len();
        // Counted from here on: these lines are not asked for again.
        sqlx::query(
            "UPDATE subtitle_work SET parts=$2,total=$3,tries=0,error=NULL,next_at=now()
             WHERE act_id=$1",
        )
        .bind(work.act_id)
        .bind(Json(&all))
        .bind(
            i32::try_from(all.len())
                .unwrap_or(i32::MAX)
                .saturating_add(parts(left)),
        )
        .execute(s.pool())
        .await?;
        if left > 0 {
            return Ok(Ok(None));
        }
    }
    let found = FoundSubtitle {
        release: called(from),
        content: captions::srt(&lines::shown(&read, &translated)).into_bytes(),
        // It has the times of the one it was made from, which plays with this video.
        timing: Some(Timed {
            is: "right".to_string(),
            note: None,
        }),
        ..FoundSubtitle::made(FROM_AI, video, &work.language)
    };
    Ok(Ok(Some(found)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_language_spoken_is_translated_from_first() {
        let text = |language: &str, sdh: bool, at: At| Text {
            language: language.into(),
            sdh,
            at,
        };
        let beside = |name: &str| At::Beside(name.into());
        let all = vec![
            text("fr", false, beside("fr")),
            text("en", true, beside("en.sdh")),
            text("en", false, At::Inside(3)),
            text("de", false, beside("de")),
            text("en", false, beside("en")),
            text("ja", true, At::Inside(2)),
        ];
        let order = |wanted: &str, spoken: Option<&str>| -> Vec<At> {
            best(all.clone(), wanted, spoken)
                .into_iter()
                .map(|t| t.at)
                .collect()
        };
        assert_eq!(
            order("de", Some("ja")),
            [
                At::Inside(2),
                beside("en"),
                At::Inside(3),
                beside("en.sdh"),
                beside("fr")
            ]
        );
        assert_eq!(
            order("en", None),
            [beside("fr"), beside("de"), At::Inside(2)]
        );
        assert!(best(vec![text("pt", false, beside("pt"))], "pt-BR", None).is_empty());
    }

    #[test]
    fn the_signs_alone_are_no_dialogue() {
        let every = |seconds: f64, n: usize| -> Vec<Caption> {
            (1..=n)
                .map(|i| Caption {
                    from: i as f64 * seconds - 1.0,
                    to: i as f64 * seconds,
                    text: "A".into(),
                })
                .collect()
        };
        assert!(whole(&every(8.0, 700)));
        assert!(!whole(&every(300.0, 24)));
        assert!(!whole(&[]));
    }
}
