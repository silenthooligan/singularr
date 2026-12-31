//! The subtitles on their way into the library, one at a time (#665).
//!
//! - **Timed** (`time`): a subtitle that came is held against the sound of its video before it is
//!   written. One that is late, or runs at another rate, is corrected. One for another cut is not
//!   written: the next best is looked for, unless the owner chose it. Where the sound does not settle
//!   it, it is written as it came.
//! - **Made** (`make`): a Whisper service writes a video down, stretch by stretch. Each part is kept,
//!   so a new start goes on where the last one stopped.
//! - **Translated** (`translate`): the AI service translates another subtitle of the video, some lines
//!   at a time ([`super::translating`]).
//!
//! The act that asked is settled as soon as its work is done.
use super::Subtitles;
use super::making::{self, Asked, Maker, called};
use super::schedule::{self, VideoRow, Want};
use super::translating;
use super::video::{CHANGED, Heard, Videos, speaks};
use crate::catalog::defined;
use crate::core::error::AppResult;
use crate::core::outbox::READS;
use crate::engines::access::{PLACEMENT, WHISPER, WHISPER_NAME};
use crate::import::subtitles::{FROM_WHISPER, FoundSubtitle, Timed, add_found};
use crate::workflows::Runtime;
use chrono::{DateTime, Utc};
use singularr_core::captions::{self, Caption};
use singularr_core::timing::{self, STEP, Sound, Timing};
use singularr_sdk::whisper::Whisper;
use sqlx::types::Json;
use sqlx::{PgConnection, PgPool};
use std::sync::Arc;
use std::time::Duration;

const EVERY: Duration = Duration::from_secs(5);
/// How long a piece of work is one worker's. After that another may take it up: the last one is gone.
const LEASE: &str = "45 minutes";
/// Tries without progress before a piece of work is given up.
pub(super) const TRIES: i32 = 4;
/// The wait after a service that did not answer, in minutes, for each try so far.
const AGAIN: i32 = 10;

/// The stretches of speech its language is named from, and their length in seconds.
const SAMPLES: usize = 3;
const SAMPLE: f64 = 30.0;

pub const OTHER_CUT: &str = "For another cut";
const NO_SPEECH: &str = "No speech found";
const UNCLEAR: &str = "Its spoken language is not clear";
const NO_ANSWER: &str = "The Whisper service did not answer";

#[derive(sqlx::FromRow)]
pub(super) struct Work {
    pub act_id: i64,
    task: String,
    library_id: String,
    video_id: i64,
    bytes: i64,
    pub language: String,
    scheduled: bool,
    found: Option<Json<FoundSubtitle>>,
    /// The subtitle to be timed, or the text that is translated.
    pub content: Option<Vec<u8>>,
    translate: bool,
    /// The language spoken, or the one of the text that is translated.
    pub spoken: Option<String>,
    pub parts: Json<Vec<String>>,
    pub tries: i32,
}

/// Keep a subtitle that came until it is timed.
pub async fn time(
    conn: &mut PgConnection,
    act: i64,
    video: i64,
    want: &Want,
    scheduled: bool,
    found: &FoundSubtitle,
) -> Result<(), sqlx::Error> {
    sqlx::query(
        "INSERT INTO subtitle_work(act_id,task,library_id,video_id,bytes,language,scheduled,found,
            content)
         VALUES($1,'time',$2,$3,$4,$5,$6,$7,$8) ON CONFLICT DO NOTHING",
    )
    .bind(act)
    .bind(&found.library_id)
    .bind(video)
    .bind(found.video_bytes)
    .bind(&want.language)
    .bind(scheduled)
    .bind(Json(found))
    .bind(&found.content)
    .execute(conn)
    .await?;
    Ok(())
}

pub(super) async fn make(
    conn: &mut PgConnection,
    act: i64,
    maker: Maker,
    video: &VideoRow,
    asked: &Asked,
) -> Result<(), sqlx::Error> {
    sqlx::query(
        "INSERT INTO subtitle_work(act_id,task,library_id,video_id,bytes,language,scheduled,
            translate)
         VALUES($1,$8,$2,$3,$4,$5,$6,$7) ON CONFLICT DO NOTHING",
    )
    .bind(act)
    .bind(&video.library_id)
    .bind(video.id)
    .bind(video.bytes)
    .bind(&asked.want.language)
    .bind(asked.scheduled)
    .bind(asked.translate)
    .bind(maker.task())
    .execute(conn)
    .await?;
    Ok(())
}

/// What a piece of work came to.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Came {
    Working,
    Recorded(i64),
    Failed(String),
}

/// None: there is no such work.
pub async fn came(pool: &PgPool, act: i64) -> Result<Option<Came>, sqlx::Error> {
    type Row = (Option<DateTime<Utc>>, Option<i64>, Option<String>);
    let row: Option<Row> =
        sqlx::query_as("SELECT done_at,subtitle_id,error FROM subtitle_work WHERE act_id=$1")
            .bind(act)
            .fetch_optional(pool)
            .await?;
    Ok(row.map(|(done, subtitle, error)| match (done, subtitle) {
        (None, _) => Came::Working,
        (Some(_), Some(id)) => Came::Recorded(id),
        (Some(_), None) => Came::Failed(error.unwrap_or_else(|| "Not made".to_string())),
    }))
}

/// The sound of the last video, for the next part of its work.
#[derive(Default)]
pub struct Last {
    of: Option<(String, i64)>,
    heard: Arc<Heard>,
}

impl Last {
    async fn hear(
        &mut self,
        videos: &dyn Videos,
        video: &VideoRow,
    ) -> Result<Arc<Heard>, &'static str> {
        let of = (video.path.clone(), video.bytes);
        if self.of.as_ref() != Some(&of) {
            *self = Last::default();
            self.heard = Arc::new(videos.heard(&video.path, video.bytes).await?);
            self.of = Some(of);
        }
        Ok(self.heard.clone())
    }
}

/// Why a piece of work ended without a subtitle, or stopped for now.
pub(super) enum Stop {
    /// Nothing came of it.
    Failed(String),
    /// It is for another cut: the next best is looked for.
    Cut,
    /// The service did not answer: the same again after a wait.
    Wait(String),
}

impl From<&str> for Stop {
    fn from(why: &str) -> Stop {
        Stop::Failed(why.to_string())
    }
}

/// One step of the oldest open work: a subtitle timed, or a part of one made. False: none is due.
/// While the workspace waits after a restore, nothing is done.
pub async fn step(s: &impl Runtime, last: &mut Last) -> AppResult<bool> {
    let pool = s.pool();
    let Some(subtitles) = s.engines().subtitles.clone() else {
        return Ok(false);
    };
    if crate::core::hold::held(pool).await?.is_some() {
        return Ok(false);
    }
    // A subtitle that is there already goes before one that takes an hour. Those being made take
    // turns: each is another service's.
    let work: Option<Work> = sqlx::query_as(sqlx::AssertSqlSafe(format!(
        "UPDATE subtitle_work SET tries=tries+1,next_at=now()+interval '{LEASE}'
         WHERE act_id=(SELECT act_id FROM subtitle_work WHERE done_at IS NULL AND next_at<=now()
             ORDER BY task<>'time',next_at,created_at LIMIT 1 FOR UPDATE SKIP LOCKED)
         RETURNING act_id,task,library_id,video_id,bytes,language,scheduled,found,content,translate,
            spoken,parts,tries"
    )))
    .fetch_optional(pool)
    .await?;
    let Some(work) = work else {
        return Ok(false);
    };
    let act = work.act_id;
    let maker = Maker::of(&work.task);
    let video = {
        let mut conn = pool.acquire().await?;
        schedule::video(&mut conn, work.video_id).await?
    };
    let video = video.filter(|v| v.bytes == work.bytes);
    let there = match &video {
        Some(v) => subtitles.videos.stands(&v.path, v.bytes).await,
        None => false,
    };
    let came = match (video.filter(|_| there), maker) {
        (None, _) => Err(CHANGED.into()),
        (Some(video), Some(Maker::Whisper)) => {
            write_down(s, &subtitles, &work, &video, last).await?
        }
        (Some(video), Some(Maker::Ai)) => {
            translating::translate(s, &subtitles, &work, &video).await?
        }
        (Some(video), None) => timed(&subtitles, &work, &video, last).await.map(Some),
    };
    match came {
        // One more part is done.
        Ok(None) => return Ok(true),
        Ok(Some(found)) => record(pool, &work, found).await?,
        Err(Stop::Wait(why)) if work.tries < TRIES => {
            sqlx::query(
                "UPDATE subtitle_work SET next_at=now()+make_interval(mins=>$2),error=$3
                 WHERE act_id=$1",
            )
            .bind(act)
            .bind(work.tries * AGAIN)
            .bind(why)
            .execute(pool)
            .await?;
            return Ok(true);
        }
        Err(stop) => {
            let mut tx = pool.begin().await?;
            let why = match &stop {
                Stop::Failed(why) => why.clone(),
                Stop::Wait(why) => {
                    if let Some(maker) = maker {
                        schedule::make_later(&mut tx, maker, act).await?;
                    }
                    why.clone()
                }
                Stop::Cut => {
                    if let Some(Json(found)) = &work.found
                        && let Some(file) = found.file_id
                    {
                        let episode = match found.episodes.as_slice() {
                            [episode] => found.season.map(|season| (season, *episode)),
                            _ => None,
                        };
                        schedule::refuse(
                            &mut tx,
                            &found.kind,
                            found.tmdb_id,
                            episode,
                            file,
                            OTHER_CUT,
                        )
                        .await?;
                    }
                    OTHER_CUT.to_string()
                }
            };
            schedule::not_taken(&mut tx, act, &why, matches!(stop, Stop::Cut)).await?;
            sqlx::query(
                "UPDATE subtitle_work SET done_at=now(),error=$2,content=NULL WHERE act_id=$1",
            )
            .bind(act)
            .bind(&why)
            .execute(&mut *tx)
            .await?;
            tx.commit().await?;
        }
    }
    if maker.is_some() {
        settle(s, act).await;
    }
    Ok(true)
}

/// The act of finished work, settled now and not at its next read.
async fn settle(s: &impl Runtime, act: i64) {
    let send: Result<Option<i32>, _> = sqlx::query_scalar("SELECT attempts FROM acts WHERE id=$1")
        .bind(act)
        .fetch_optional(s.pool())
        .await;
    if let Ok(Some(send)) = send
        && let Err(e) = s.outbox().confirm(act, send, READS).await
    {
        tracing::warn!(act, error = %e, "a made subtitle's act was not settled: its next read does it");
    }
}

/// The subtitle is recorded, to be written by the placement worker.
async fn record(pool: &PgPool, work: &Work, found: FoundSubtitle) -> Result<(), sqlx::Error> {
    let mut tx = pool.begin().await?;
    let library = defined::read(&mut tx, &work.library_id).await?;
    let score = found.score.unwrap_or_default();
    let id = add_found(&mut tx, library.as_ref(), found).await?;
    schedule::taken(&mut tx, work.act_id, id, score, !work.scheduled).await?;
    sqlx::query(
        "UPDATE subtitle_work SET done_at=now(),subtitle_id=$2,error=NULL,content=NULL,parts='[]'
         WHERE act_id=$1",
    )
    .bind(work.act_id)
    .bind(id)
    .execute(&mut *tx)
    .await?;
    tx.commit().await
}

// Timing -------------------------------------------------------------------------------------------

fn seconds(shift: f64) -> String {
    let way = if shift < 0.0 { "earlier" } else { "later" };
    format!("{:.1} s {way}", shift.abs())
}

/// What a comparison says, in words, and whether the text changes.
fn verdict(timing: Timing) -> (Timed, Option<(f64, f64)>) {
    let of = |is: &str, note: Option<String>| Timed {
        is: is.to_string(),
        note,
    };
    match timing {
        Timing::Right => (of("right", None), None),
        Timing::Moved { rate, shift } => {
            let by = seconds(shift);
            let note = if (rate - 1.0).abs() < 1e-6 {
                format!("Moved {by}")
            } else {
                format!("Moved {by}, to another frame rate")
            };
            (of("moved", Some(note)), Some((rate, shift)))
        }
        Timing::OtherCut => (of("other_cut", Some(OTHER_CUT.to_string())), None),
        Timing::Unsure(why) => (of("unsure", Some(why.to_string())), None),
    }
}

async fn timed(
    s: &Subtitles,
    work: &Work,
    video: &VideoRow,
    last: &mut Last,
) -> Result<FoundSubtitle, Stop> {
    let (Some(Json(found)), Some(content)) = (&work.found, &work.content) else {
        return Err("The subtitle is not there any more".into());
    };
    let mut found = found.clone();
    let text = String::from_utf8_lossy(content).into_owned();
    let (is, change) = match last.hear(&*s.videos, video).await {
        Ok(heard) => {
            let lines = timing::spoken(&text);
            let compared = tokio::task::spawn_blocking(move || {
                timing::compare(&Sound::of(&heard.levels), &lines)
            })
            .await
            .unwrap_or(Timing::Unsure(timing::NO_MATCH));
            verdict(compared)
        }
        // Without its sound it is written as it came.
        Err(why) => (
            Timed {
                is: "unsure".to_string(),
                note: Some(why.to_string()),
            },
            None,
        ),
    };
    if is.is == "other_cut" && work.scheduled {
        return Err(Stop::Cut);
    }
    found.content = match change {
        Some((rate, shift)) => timing::moved(&text, rate, shift).into_bytes(),
        None => content.clone(),
    };
    found.timing = Some(is);
    Ok(found)
}

// Making -------------------------------------------------------------------------------------------

/// Where the speech of a video is densest, for its language: one place in each of its thirds.
fn samples(levels: &[f32]) -> Vec<(f64, f64)> {
    let floor = captions::floor(levels);
    let wide = (SAMPLE / STEP) as usize;
    let third = levels.len() / SAMPLES;
    if third <= wide {
        return vec![(0.0, (levels.len() as f64 * STEP).min(SAMPLE))];
    }
    (0..SAMPLES)
        .map(|n| {
            let part = &levels[n * third..(n + 1) * third];
            let spoken = |from: usize| part[from..from + wide].iter().filter(|l| **l > floor);
            let best = (0..part.len() - wide)
                .step_by(wide / 2)
                .max_by_key(|from| spoken(*from).count())
                .unwrap_or_default();
            ((n * third + best) as f64 * STEP, SAMPLE)
        })
        .collect()
}

/// The language spoken: the one its track names when one sample agrees, else the one most samples
/// name.
pub(crate) fn tongue(named: Option<&str>, heard: &[String]) -> Option<String> {
    let own = |l: &str| l.split('-').next().unwrap_or_default().to_string();
    if let Some(named) = named.map(own)
        && heard.contains(&named)
    {
        return Some(named);
    }
    let most = heard
        .iter()
        .max_by_key(|l| heard.iter().filter(|o| o == l).count())?;
    let count = heard.iter().filter(|o| *o == most).count();
    (count * 2 > heard.len()).then(|| most.clone())
}

fn stopped(e: &singularr_sdk::whisper::WhisperError) -> Stop {
    tracing::warn!(error = %e, "the Whisper service did not write a part down");
    Stop::Wait(NO_ANSWER.to_string())
}

/// The next part of a subtitle made from the sound. None: there are more.
async fn write_down(
    s: &impl Runtime,
    subtitles: &Subtitles,
    work: &Work,
    video: &VideoRow,
    last: &mut Last,
) -> AppResult<Result<Option<FoundSubtitle>, Stop>> {
    for id in [WHISPER, PLACEMENT] {
        s.engines().access.refresh_actions(s.pool(), id).await?;
    }
    if let Some(why) = making::blocked(s.engines(), Maker::Whisper) {
        return Ok(Err(why.into()));
    }
    let Some(whisper) = &subtitles.whisper else {
        return Ok(Err(making::NOT_SET.into()));
    };
    let heard = match last.hear(&*subtitles.videos, video).await {
        Ok(heard) => heard,
        Err(why) => return Ok(Err(why.into())),
    };
    let spoken = match &work.spoken {
        Some(spoken) => spoken.clone(),
        None => match name(&**whisper, &*subtitles.videos, work, video, &heard).await {
            Ok(spoken) => spoken,
            Err(stop) => return Ok(Err(stop)),
        },
    };
    let stretches = captions::stretches(&heard.levels);
    let done = work.parts.0.len();
    let mut parts = work.parts.0.clone();
    if let Some((from, to)) = stretches.get(done) {
        let translate = speaks(&spoken, &work.language) == Some(false);
        let speech = subtitles
            .videos
            .speech(&video.path, video.bytes, *from, to - from)
            .await;
        let speech = match speech {
            Ok(speech) => speech,
            Err(why) => return Ok(Err(why.into())),
        };
        match whisper.write(speech, &spoken, translate).await {
            Ok(text) => parts.push(timing::moved(&text, 1.0, *from)),
            Err(e) => return Ok(Err(stopped(&e))),
        }
        // Counted from here on: this part is not asked for again.
        sqlx::query(
            "UPDATE subtitle_work SET parts=$2,total=$3,spoken=$4,tries=0,error=NULL,
                next_at=now() WHERE act_id=$1",
        )
        .bind(work.act_id)
        .bind(Json(&parts))
        .bind(i32::try_from(stretches.len()).unwrap_or(i32::MAX))
        .bind(&spoken)
        .execute(s.pool())
        .await?;
        if parts.len() < stretches.len() {
            return Ok(Ok(None));
        }
    }
    let lines: Vec<Caption> = parts.iter().flat_map(|p| captions::read(p)).collect();
    let lines = captions::readable(&lines, &heard.levels);
    if lines.is_empty() {
        return Ok(Err(NO_SPEECH.into()));
    }
    Ok(Ok(Some(FoundSubtitle {
        release: WHISPER_NAME.to_string(),
        content: captions::srt(&lines).into_bytes(),
        timing: Some(Timed {
            is: "right".to_string(),
            note: None,
        }),
        ..FoundSubtitle::made(FROM_WHISPER, video, &work.language)
    })))
}

/// The language spoken in a video, when a subtitle of the wanted one can be made of it.
async fn name(
    whisper: &dyn Whisper,
    videos: &dyn Videos,
    work: &Work,
    video: &VideoRow,
    heard: &Heard,
) -> Result<String, Stop> {
    let mut named = Vec::new();
    for (from, seconds) in samples(&heard.levels) {
        let speech = videos
            .speech(&video.path, video.bytes, from, seconds)
            .await?;
        named.push(whisper.language(speech).await.map_err(|e| stopped(&e))?);
    }
    let spoken = tongue(heard.language.as_deref(), &named).ok_or(UNCLEAR)?;
    let fits = speaks(&spoken, &work.language) != Some(false);
    if fits || work.translate && work.language.starts_with("en") {
        Ok(spoken)
    } else {
        Err(Stop::Failed(format!("Spoken in {}", called(&spoken))))
    }
}

/// The work: one piece after another, looked for every [`EVERY`], without an end.
pub async fn run(s: impl Runtime) {
    let mut last = Last::default();
    loop {
        match step(&s, &mut last).await {
            Ok(true) => continue,
            Ok(false) => {}
            Err(e) => tracing::warn!(error = %e, "a subtitle's work did not run"),
        }
        tokio::time::sleep(EVERY).await;
        // The sound of a film is some megabytes: kept only while there is work.
        if !matches!(waiting(s.pool()).await, Ok(true)) {
            last = Last::default();
        }
    }
}

async fn waiting(pool: &PgPool) -> Result<bool, sqlx::Error> {
    sqlx::query_scalar("SELECT EXISTS (SELECT FROM subtitle_work WHERE done_at IS NULL)")
        .fetch_one(pool)
        .await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_comparison_is_said_in_words() {
        let (right, change) = verdict(Timing::Right);
        assert_eq!((right.is.as_str(), change), ("right", None));
        let (moved, change) = verdict(Timing::Moved {
            rate: 1.0,
            shift: 2.44,
        });
        assert_eq!(moved.note.as_deref(), Some("Moved 2.4 s later"));
        assert_eq!(change, Some((1.0, 2.44)));
        let (moved, _) = verdict(Timing::Moved {
            rate: 25.0 / 23.976,
            shift: -23.86,
        });
        assert_eq!(
            moved.note.as_deref(),
            Some("Moved 23.9 s earlier, to another frame rate")
        );
        assert_eq!(verdict(Timing::OtherCut).0.is, "other_cut");
    }

    #[test]
    fn the_language_is_the_named_one_when_it_is_heard() {
        let heard = |l: &[&str]| l.iter().map(|s| (*s).to_string()).collect::<Vec<_>>();
        assert_eq!(
            tongue(Some("en"), &heard(&["en", "de", "de"])).as_deref(),
            Some("en")
        );
        // A wrong tag does not win over the sound.
        assert_eq!(
            tongue(Some("en"), &heard(&["de", "de", "fr"])).as_deref(),
            Some("de")
        );
        assert_eq!(
            tongue(Some("pt-BR"), &heard(&["pt"])).as_deref(),
            Some("pt")
        );
        assert_eq!(tongue(None, &heard(&["de", "en", "fr"])), None);
        assert_eq!(tongue(None, &[]), None);
    }

    #[test]
    fn the_language_is_named_from_where_people_speak() {
        let mut levels = vec![-60.0; (900.0 / STEP) as usize];
        let at = |s: f64| (s / STEP) as usize;
        for (from, to) in [(100.0, 140.0), (500.0, 540.0), (800.0, 850.0)] {
            levels[at(from)..at(to)].fill(-20.0);
        }
        let found = samples(&levels);
        assert_eq!(found.len(), SAMPLES);
        for ((from, _), near) in found.iter().zip([105.0, 505.0, 810.0]) {
            assert!((from - near).abs() <= 20.0, "{found:?}");
        }
        assert_eq!(samples(&levels[..at(20.0)]), [(0.0, 20.0)]);
    }

    #[test]
    fn a_value_is_read_back() {
        let found = serde_json::json!({"source":"opensubtitles","library_id":"films",
            "kind":"movie","tmdb_id":1,"title":"A","season":null,"episodes":[],"edition":null,
            "video":"/a.mkv","video_bytes":5,"language":"en","forced":false,"sdh":false,
            "release":"A","file_id":3,"score":80,"format":"srt","timing":null});
        let read: FoundSubtitle = serde_json::from_value(found).unwrap();
        assert_eq!((read.file_id, read.content.len()), (Some(3), 0));
    }
}
