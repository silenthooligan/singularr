//! The act `download-subtitles`: one subtitle from the provider, checked against its video and
//! handed to `import::subtitles` to be written.
//!
//! It is counted before it is asked for (`schedule::count`) and never asked for twice: an answer
//! that was lost costs the account's download, not a second one. What came waits in `subtitle_work`
//! for its timing where the library wants that.
use super::find::{Candidate, words};
use super::schedule::{self, VideoRow, Want};
use super::video::CHANGED;
use super::work;
use crate::catalog::defined;
use crate::core::journal::JournalTx;
use crate::core::model::{Area, Need, SINGULARR};
use crate::core::outbox::{
    ACCESS, Act, CANCELLED, ConfirmBy, Confirmation, Deliver, Delivered, EnqueueError, Enqueued,
    FAILED, Held, Hold, NewAct, Outbox, Plan, REFUSED, Resend, UNAVAILABLE, reason,
};
use crate::engines::access::{
    DOWNLOAD_SUBTITLES, OPENSUBTITLES, OPENSUBTITLES_NAME, PLACEMENT, WRITE_SUBTITLES,
};
use crate::engines::service::EngineSet;
use crate::import::subtitles::{FROM_PROVIDER, FoundSubtitle, add_found, utf8};
use crate::processing::sends::{NO_SYNC, SYNC_IS_OFF};
use async_trait::async_trait;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};
use singularr_core::dialogue;
use singularr_core::subtitle::length_differs;
use singularr_platform::placement::{is_text_subtitle, subtitle_format};
use singularr_sdk::subtitles::{SubtitleError, SubtitleFile};
use sqlx::PgPool;
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;
use uuid::Uuid;

pub const NOT_SET: &str = "Its key or account is not set";
pub const READ_ONLY: &str = "Downloads are off";
pub const NO_WRITES: &str = "Writing subtitles is off";
const NOT_TEXT: &str = "Not a text subtitle";

/// How long nothing is asked after a refused sign-in, and after a pause that names no end.
const REFUSED_FOR: i64 = 3600;
const PAUSED_FOR: i64 = 600;

const PLAN: Plan = Plan {
    confirm: ConfirmBy::AnswerOrRead {
        first: Duration::from_secs(10),
        every: Duration::from_secs(60),
        window: Duration::from_secs(120),
    },
    resend: Resend::Never,
    hold: Hold::UntilSettled,
};

/// What an act asks for.
#[derive(Debug, Clone, Serialize, Deserialize)]
struct Asked {
    video: i64,
    bytes: i64,
    file: i64,
    release: String,
    language: String,
    sdh: bool,
    score: i32,
    want: Want,
    scheduled: bool,
    /// The offer as it is shown.
    #[serde(default)]
    offer: Value,
}

/// One subtitle of a video on its way at a time, whoever brings it.
pub(super) fn key(video: &VideoRow, want: &Want) -> String {
    format!(
        "subtitle:{}:{}:{}:{}",
        video.library_id, video.path, want.language, want.form
    )
}

pub(super) fn subject(video: &VideoRow) -> Option<(String, String)> {
    Some((
        "native_files".to_string(),
        format!("subtitle-video-{}", video.id),
    ))
}

/// What an act for a video's subtitle holds: its video for the surfaces, and what is asked.
pub(super) fn request(video: &VideoRow, scheduled: bool, asked: Value) -> Value {
    json!({
        "library": video.library_id, "kind": video.kind, "tmdb_id": video.tmdb_id,
        "title": video.title, "season": video.season, "episodes": video.episodes,
        "files": [video.name()], "scheduled": scheduled, "asked": asked,
    })
}

/// The words of such an act: its video and the subtitle.
pub(super) fn said(act: &Act) -> Map<String, Value> {
    let mut out: Map<String, Value> = ["kind", "tmdb_id", "title", "library", "files"]
        .into_iter()
        .filter_map(|key| Some((key.to_string(), act.request.get(key)?.clone())))
        .collect();
    if let Ok(want) = serde_json::from_value::<Want>(act.request["asked"]["want"].clone()) {
        out.insert(
            "label".to_string(),
            json!(format!("{} subtitle", words(&want))),
        );
    }
    out
}

/// Ask for a chosen subtitle. None: one for the same video and want is on its way.
pub async fn ask(
    outbox: &Outbox,
    tx: &mut JournalTx,
    video: &VideoRow,
    want: &Want,
    chosen: &Candidate,
    scheduled: bool,
    actor: &str,
) -> Result<Option<Act>, sqlx::Error> {
    let shown = chosen.shown();
    let asked = Asked {
        video: video.id,
        bytes: video.bytes,
        file: chosen.offer.file,
        release: shown.release.clone(),
        language: chosen.offer.language.clone(),
        sdh: chosen.offer.sdh,
        score: chosen.score.total,
        want: want.clone(),
        scheduled,
        offer: json!(shown),
    };
    let new = NewAct {
        integration: OPENSUBTITLES.into(),
        kind: OPENSUBTITLES.into(),
        action: DOWNLOAD_SUBTITLES.into(),
        key: format!("subtitle:{}", Uuid::new_v4()),
        ask: None,
        open_key: Some(key(video, want)),
        request: request(video, scheduled, json!(asked)),
        subject: subject(video),
        actor: actor.to_string(),
        caused_by: None,
    };
    let act = match outbox.enqueue(tx, new).await {
        Ok(Enqueued::New(act) | Enqueued::Same(act)) => act,
        Ok(Enqueued::Open(_)) | Err(EnqueueError::Mismatch(_)) => return Ok(None),
        Err(EnqueueError::Db(e)) => return Err(e),
    };
    schedule::sent(tx.conn(), video.id, want, Some(&json!(shown)), act.id).await?;
    Ok(Some(act))
}

/// What a provider's error says, and for how long nothing more is asked of it.
pub fn problem(e: &SubtitleError) -> (String, Option<i64>) {
    match e {
        SubtitleError::Refused(why) => (why.clone(), Some(REFUSED_FOR)),
        SubtitleError::Pause(secs) => (
            "The provider asked for a pause".to_string(),
            Some(
                secs.and_then(|s| i64::try_from(s).ok())
                    .unwrap_or(PAUSED_FOR),
            ),
        ),
        SubtitleError::Spent(_) => (schedule::SPENT.to_string(), None),
        SubtitleError::NotSet(_) => (NOT_SET.to_string(), None),
        SubtitleError::Elsewhere => ("Its file is at an unknown address".to_string(), None),
        SubtitleError::Decode(_) => ("The provider's answer could not be read".to_string(), None),
        SubtitleError::Outbound(_) => ("No answer from the provider".to_string(), None),
    }
}

/// Keep what a provider's error means for the next question.
pub async fn note(pool: &PgPool, e: &SubtitleError) -> Result<String, sqlx::Error> {
    let (why, hold) = problem(e);
    let mut conn = pool.acquire().await?;
    if let SubtitleError::Spent(a) = e {
        schedule::allowance(&mut conn, a).await?;
    }
    if let Some(seconds) = hold {
        schedule::hold(&mut conn, seconds, &why).await?;
    }
    Ok(why)
}

/// Why the content is not a subtitle that fits, else its format and itself.
fn checked(
    file: SubtitleFile,
    seconds: Option<f64>,
    forced: bool,
) -> Result<(&'static str, Vec<u8>), &'static str> {
    let path = Path::new(&file.name);
    let content = utf8(file.content);
    let format = subtitle_format(path)
        .filter(|_| is_text_subtitle(path, &content))
        .ok_or(NOT_TEXT)?;
    let text = String::from_utf8_lossy(&content);
    match seconds.and_then(|s| length_differs(&text, s, forced)) {
        Some(why) => Err(why),
        None => Ok((format, content)),
    }
}

/// A subtitle with its dialogue alone. `None`: a format that is kept as it came, or a text that
/// would lose too much.
fn dialogue_of(format: &str, content: &[u8]) -> Option<Vec<u8>> {
    if !["srt", "vtt"].contains(&format) {
        return None;
    }
    dialogue::alone(std::str::from_utf8(content).ok()?).map(String::into_bytes)
}

struct Download {
    pool: PgPool,
    engines: Arc<EngineSet>,
    sync: bool,
}

pub fn with(acts: Outbox, pool: &PgPool, engines: &Arc<EngineSet>, sync: bool) -> Outbox {
    let delivery = Download {
        pool: pool.clone(),
        engines: engines.clone(),
        sync,
    };
    acts.deliver(OPENSUBTITLES, DOWNLOAD_SUBTITLES, Arc::new(delivery))
}

/// Why no subtitle may be downloaded and written now.
pub fn blocked(engines: &EngineSet) -> Option<&'static str> {
    if engines
        .subtitles
        .as_ref()
        .is_none_or(|s| s.provider.is_none())
    {
        Some(NOT_SET)
    } else if !engines.access.allows(OPENSUBTITLES, DOWNLOAD_SUBTITLES) {
        Some(READ_ONLY)
    } else if !engines.access.allows(PLACEMENT, WRITE_SUBTITLES) {
        Some(NO_WRITES)
    } else {
        None
    }
}

impl Download {
    /// Whether the subtitle came and is recorded, or waits for its timing; else why not.
    async fn carry_out(&self, act: &Act) -> Result<Result<(), String>, sqlx::Error> {
        let Ok(asked) = serde_json::from_value::<Asked>(act.request["asked"].clone()) else {
            return Ok(Err("The request cannot be read".to_string()));
        };
        let Some(at) = &self.engines.subtitles else {
            return Ok(Err(NOT_SET.to_string()));
        };
        let Some(provider) = &at.provider else {
            return Ok(Err(NOT_SET.to_string()));
        };
        // The owner's switches as they are now, held until the subtitle is recorded.
        let mut tx = self.pool.begin().await?;
        for id in [OPENSUBTITLES, PLACEMENT] {
            self.engines.access.refresh_locked(&mut tx, id).await?;
        }
        if let Some(why) = blocked(&self.engines) {
            return Ok(Err(why.to_string()));
        }
        let video = schedule::video(&mut tx, asked.video).await?;
        let Some(video) = video.filter(|v| v.bytes == asked.bytes) else {
            return Ok(Err(CHANGED.to_string()));
        };
        if !at.videos.stands(&video.path, video.bytes).await {
            return Ok(Err(CHANGED.to_string()));
        }
        let counted = schedule::count(
            &self.pool,
            act.id,
            &video.library_id,
            asked.file,
            asked.scheduled,
        );
        if let Err(why) = counted.await? {
            return Ok(Err(why));
        }
        let got = match provider.download(asked.file).await {
            Ok(got) => got,
            Err(e) => {
                // Nothing was given out, unless its answer was lost: then it still counts.
                if !matches!(e, SubtitleError::Outbound(_) | SubtitleError::Decode(_)) {
                    schedule::uncount(&mut tx, act.id).await?;
                    tx.commit().await?;
                }
                return Ok(Err(note(&self.pool, &e).await?));
            }
        };
        schedule::allowance(&mut tx, &got.allowance).await?;
        let file = match got.file {
            Ok(file) => file,
            Err(e) => {
                tx.commit().await?;
                return Ok(Err(problem(&e).0));
            }
        };
        let forced = asked.want.form == schedule::FORCED;
        let (format, content) = match checked(file, video.seconds, forced) {
            Ok(checked) => checked,
            Err(why) => {
                schedule::refuse(
                    &mut tx,
                    &video.kind,
                    video.tmdb_id,
                    video.episode(),
                    asked.file,
                    why,
                )
                .await?;
                tx.commit().await?;
                return Ok(Err(why.to_string()));
            }
        };
        // A library that wants the dialogue gets it without the sounds and the speakers' names.
        let plain = match asked.want.form == schedule::FULL {
            true => dialogue_of(format, &content),
            false => None,
        };
        let sdh = asked.sdh && plain.is_none();
        let content = plain.unwrap_or(content);
        let found = FoundSubtitle {
            source: FROM_PROVIDER.to_string(),
            library_id: video.library_id,
            kind: video.kind,
            tmdb_id: video.tmdb_id,
            title: video.title,
            season: video.season,
            episodes: video.episodes,
            edition: video.edition,
            video: video.path,
            video_bytes: video.bytes,
            language: asked.language,
            forced,
            sdh,
            release: asked.release,
            file_id: Some(asked.file),
            score: Some(asked.score),
            content,
            format: format.to_string(),
            timing: None,
        };
        // The few lines of a forced subtitle say nothing about its timing.
        let timing = !forced
            && schedule::read(&mut tx, &found.library_id)
                .await?
                .is_none_or(|s| s.timing);
        if timing {
            let (want, scheduled) = (&asked.want, asked.scheduled);
            work::time(&mut tx, act.id, video.id, want, scheduled, &found).await?;
        } else {
            let library = defined::read(&mut tx, &found.library_id).await?;
            let id = add_found(&mut tx, library.as_ref(), found).await?;
            schedule::taken(&mut tx, act.id, id, asked.score, !asked.scheduled).await?;
        }
        tx.commit().await?;
        Ok(Ok(()))
    }
}

#[async_trait]
impl Deliver for Download {
    fn plan(&self, _act: &Act) -> Plan {
        PLAN
    }

    fn held(&self, _act: &Act) -> Option<Held> {
        if !self.sync {
            return Some(Held::new(SYNC_IS_OFF, NO_SYNC));
        }
        match blocked(&self.engines) {
            Some(NOT_SET) => Some(Held::new(NOT_SET, UNAVAILABLE)),
            Some(READ_ONLY) => Some(Held::new(READ_ONLY, ACCESS)),
            _ => None,
        }
    }

    fn area(&self, _act: &Act) -> Area {
        Area::Acquire
    }

    fn need<'a>(&self, _act: &'a Act) -> Need<'a> {
        Need::act(Area::Files, SINGULARR, "subtitles")
    }

    // What came of it is read from the record: no person's word is needed.
    fn accepts_manual_confirmation(&self, _act: &Act) -> bool {
        false
    }

    async fn send(&self, act: &Act) -> Delivered {
        match self.carry_out(act).await {
            Ok(Ok(())) => Delivered::Answered(json!({})),
            Ok(Err(why)) => Delivered::No {
                error: why,
                class: REFUSED.to_string(),
                result: None,
            },
            Err(_) => Delivered::Unknown {
                error: "Database unavailable".to_string(),
                result: None,
            },
        }
    }

    async fn confirm(&self, act: &Act) -> Result<Confirmation, String> {
        let came: bool = sqlx::query_scalar(
            "SELECT EXISTS (SELECT FROM subtitle_downloads
                 WHERE act_id=$1 AND subtitle_id IS NOT NULL)
             OR EXISTS (SELECT FROM subtitle_work WHERE act_id=$1)",
        )
        .bind(act.id)
        .fetch_one(&self.pool)
        .await
        .map_err(|e| e.to_string())?;
        Ok(if came {
            Confirmation::Done(json!({}))
        } else {
            Confirmation::Absent
        })
    }

    fn words(&self, act: &Act) -> Map<String, Value> {
        let mut out = said(act);
        out.insert("name".to_string(), json!(OPENSUBTITLES_NAME));
        out
    }

    fn not_done(&self, _act: &Act) -> String {
        "Not downloaded".to_string()
    }

    async fn changed(&self, tx: &mut JournalTx, act: &Act) -> Result<(), sqlx::Error> {
        if [FAILED, CANCELLED].contains(&act.state.as_str()) {
            let why = reason(act.error_class.as_deref(), act.error.as_deref());
            schedule::not_taken(tx.conn(), act.id, &why, false).await?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn file(name: &str, text: &str) -> SubtitleFile {
        SubtitleFile {
            name: name.into(),
            content: text.as_bytes().to_vec(),
        }
    }

    /// A line every ten seconds up to a minute mark.
    fn lines(minutes: i32) -> String {
        (0..minutes * 6)
            .map(|n| {
                let at = n * 10;
                let (h, m, s) = (at / 3600, at / 60 % 60, at % 60);
                format!(
                    "{}\n{h:02}:{m:02}:{s:02},000 --> {h:02}:{m:02}:{s:02},900\nText\n\n",
                    n + 1
                )
            })
            .collect()
    }

    #[test]
    fn only_a_text_that_fits_the_video_is_kept() {
        let hour = Some(3600.0);
        assert_eq!(
            checked(file("a.srt", &lines(58)), hour, false).unwrap().0,
            "srt"
        );
        assert_eq!(
            checked(file("a.srt", "<html>no</html>"), hour, false),
            Err(NOT_TEXT)
        );
        assert_eq!(
            checked(file("a.zip", &lines(58)), hour, false),
            Err(NOT_TEXT)
        );
        assert!(checked(file("a.srt", &lines(90)), hour, false).is_err());
        assert!(checked(file("a.srt", &lines(20)), hour, false).is_err());
        assert!(checked(file("a.srt", &lines(20)), hour, true).is_ok());
        // Without a length there is nothing to hold it against.
        assert!(checked(file("a.srt", &lines(20)), None, false).is_ok());
    }

    #[test]
    fn the_dialogue_is_kept_alone_where_the_format_is_read() {
        let one = |text: &str| format!("1\n00:00:01,000 --> 00:00:02,000\n{text}\n\n");
        let said = |format, text: &str| {
            dialogue_of(format, one(text).as_bytes()).map(|b| String::from_utf8(b).unwrap())
        };
        assert_eq!(said("srt", "[thunder] Run!"), Some(one("Run!")));
        assert_eq!(said("srt", "Run!"), Some(one("Run!")));
        assert_eq!(said("srt", "[thunder]"), None);
        assert_eq!(said("ass", "[thunder] Run!"), None);
    }

    #[test]
    fn a_refused_account_and_a_pause_hold_the_next_question_back() {
        assert_eq!(
            problem(&SubtitleError::Refused("No".into())),
            ("No".into(), Some(3600))
        );
        assert_eq!(problem(&SubtitleError::Pause(Some(30))).1, Some(30));
        assert_eq!(problem(&SubtitleError::Pause(None)).1, Some(600));
        assert_eq!(problem(&SubtitleError::Decode("x".into())).1, None);
    }
}
