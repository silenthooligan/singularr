//! The subtitles nobody offers, made by a service the owner brings ([`Maker`]): the act
//! `make-subtitles` has a Whisper service write down the sound of the video, and
//! `translate-subtitles` has the AI service translate another subtitle the video has.
//!
//! The act puts the work on the queue ([`super::work`]), which goes through the video part by part,
//! and is confirmed once the subtitle is recorded.
use super::schedule::{self, Schedule, VideoRow, Want};
use super::video::CHANGED;
use super::{acts, find, work};
use crate::core::journal::JournalTx;
use crate::core::model::{Area, Need, SINGULARR};
use crate::core::outbox::{
    ACCESS, Act, CANCELLED, ConfirmBy, Confirmation, Deliver, Delivered, EnqueueError, Enqueued,
    FAILED, Held, Hold, NewAct, Outbox, Plan, REFUSED, Resend, UNAVAILABLE, reason,
};
use crate::engines::access::{
    AI, AI_NAME, MAKE_SUBTITLES, PLACEMENT, TRANSLATE_SUBTITLES, WHISPER, WHISPER_NAME,
    WRITE_SUBTITLES,
};
use crate::engines::service::EngineSet;
use crate::processing::sends::{NO_SYNC, SYNC_IS_OFF};
use async_trait::async_trait;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};
use sqlx::PgPool;
use std::sync::Arc;
use std::time::Duration;
use uuid::Uuid;

pub const NOT_SET: &str = "Its address is not set";

/// What makes a subtitle nobody offers.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Maker {
    Whisper,
    Ai,
}

impl Maker {
    /// The AI service first: it reads what another one already wrote down.
    pub const ALL: [Maker; 2] = [Maker::Ai, Maker::Whisper];

    pub fn id(self) -> &'static str {
        match self {
            Maker::Whisper => WHISPER,
            Maker::Ai => AI,
        }
    }

    fn name(self) -> &'static str {
        match self {
            Maker::Whisper => WHISPER_NAME,
            Maker::Ai => AI_NAME,
        }
    }

    fn action(self) -> &'static str {
        match self {
            Maker::Whisper => MAKE_SUBTITLES,
            Maker::Ai => TRANSLATE_SUBTITLES,
        }
    }

    /// What its work is called in `subtitle_work`.
    pub fn task(self) -> &'static str {
        match self {
            Maker::Whisper => "make",
            Maker::Ai => "translate",
        }
    }

    pub(super) fn of(task: &str) -> Option<Maker> {
        Maker::ALL.into_iter().find(|m| m.task() == task)
    }

    fn off(self) -> &'static str {
        match self {
            Maker::Whisper => "Making subtitles is off",
            Maker::Ai => "Translating subtitles is off",
        }
    }

    /// Whether a library's settings have it make those nobody offers.
    pub fn on(self, s: &Schedule) -> bool {
        match self {
            Maker::Whisper => s.whisper != schedule::NEVER,
            Maker::Ai => s.ai,
        }
    }
}

/// The worker settles an act as soon as its work is done. These reads are for one it could not.
const PLAN: Plan = Plan {
    confirm: ConfirmBy::Read {
        first: Duration::from_secs(300),
        every: Duration::from_secs(600),
        window: Duration::from_secs(6 * 3600),
    },
    resend: Resend::Never,
    hold: Hold::UntilSettled,
};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub(super) struct Asked {
    pub video: i64,
    pub bytes: i64,
    pub want: Want,
    /// Of the Whisper service: into English when another language is spoken.
    pub translate: bool,
    pub scheduled: bool,
}

/// Ask for a subtitle of a video to be made. None: one for the same video and want is on its way.
#[allow(clippy::too_many_arguments)]
pub async fn ask(
    outbox: &Outbox,
    tx: &mut JournalTx,
    maker: Maker,
    video: &VideoRow,
    want: &Want,
    translate: bool,
    scheduled: bool,
    actor: &str,
) -> Result<Option<Act>, sqlx::Error> {
    let asked = Asked {
        video: video.id,
        bytes: video.bytes,
        want: want.clone(),
        translate,
        scheduled,
    };
    let new = NewAct {
        integration: maker.id().into(),
        kind: maker.id().into(),
        action: maker.action().into(),
        key: format!("subtitle:{}", Uuid::new_v4()),
        ask: None,
        open_key: Some(acts::key(video, want)),
        request: acts::request(video, scheduled, json!(asked)),
        subject: acts::subject(video),
        actor: actor.to_string(),
        caused_by: None,
    };
    let act = match outbox.enqueue(tx, new).await {
        Ok(Enqueued::New(act) | Enqueued::Same(act)) => act,
        Ok(Enqueued::Open(_)) | Err(EnqueueError::Mismatch(_)) => return Ok(None),
        Err(EnqueueError::Db(e)) => return Err(e),
    };
    schedule::making(tx.conn(), maker, video.id, want, act.id).await?;
    Ok(Some(act))
}

struct Make {
    maker: Maker,
    pool: PgPool,
    engines: Arc<EngineSet>,
    sync: bool,
}

pub fn with(acts: Outbox, pool: &PgPool, engines: &Arc<EngineSet>, sync: bool) -> Outbox {
    Maker::ALL.into_iter().fold(acts, |acts, maker| {
        let delivery = Make {
            maker,
            pool: pool.clone(),
            engines: engines.clone(),
            sync,
        };
        acts.deliver(maker.id(), maker.action(), Arc::new(delivery))
    })
}

/// Why no subtitle may be made and written now.
pub fn blocked(engines: &EngineSet, maker: Maker) -> Option<&'static str> {
    let set = engines.subtitles.as_ref().is_some_and(|s| match maker {
        Maker::Whisper => s.whisper.is_some(),
        Maker::Ai => s.ai.is_some(),
    });
    if !set {
        Some(NOT_SET)
    } else if !engines.access.allows(maker.id(), maker.action()) {
        Some(maker.off())
    } else if !engines.access.allows(PLACEMENT, WRITE_SUBTITLES) {
        Some(acts::NO_WRITES)
    } else {
        None
    }
}

impl Make {
    async fn begin(&self, act: &Act) -> Result<Result<(), String>, sqlx::Error> {
        let Ok(asked) = serde_json::from_value::<Asked>(act.request["asked"].clone()) else {
            return Ok(Err("The request cannot be read".to_string()));
        };
        let mut tx = self.pool.begin().await?;
        for id in [self.maker.id(), PLACEMENT] {
            self.engines.access.refresh_locked(&mut tx, id).await?;
        }
        if let Some(why) = blocked(&self.engines, self.maker) {
            return Ok(Err(why.to_string()));
        }
        let video = schedule::video(&mut tx, asked.video).await?;
        let Some(video) = video.filter(|v| v.bytes == asked.bytes) else {
            return Ok(Err(CHANGED.to_string()));
        };
        if asked.scheduled {
            let on = schedule::read(&mut tx, &video.library_id)
                .await?
                .filter(|s| s.mode == schedule::ON && self.maker.on(s));
            let Some(on) = on else {
                return Ok(Err("Turned off".to_string()));
            };
            if schedule::day_full(&mut tx, &on).await? {
                return Ok(Err(schedule::LIMIT.to_string()));
            }
        }
        work::make(&mut tx, act.id, self.maker, &video, &asked).await?;
        tx.commit().await?;
        Ok(Ok(()))
    }
}

#[async_trait]
impl Deliver for Make {
    fn plan(&self, _act: &Act) -> Plan {
        PLAN
    }

    fn held(&self, _act: &Act) -> Option<Held> {
        if !self.sync {
            return Some(Held::new(SYNC_IS_OFF, NO_SYNC));
        }
        match blocked(&self.engines, self.maker) {
            Some(NOT_SET) => Some(Held::new(NOT_SET, UNAVAILABLE)),
            Some(why) if why == self.maker.off() => Some(Held::new(why, ACCESS)),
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

    fn accepts_manual_failure(&self, _act: &Act) -> bool {
        false
    }

    async fn send(&self, act: &Act) -> Delivered {
        match self.begin(act).await {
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
        Ok(
            match work::came(&self.pool, act.id)
                .await
                .map_err(|e| e.to_string())?
            {
                None => Confirmation::Absent,
                Some(work::Came::Working) => Confirmation::NotYet,
                Some(work::Came::Recorded(id)) => Confirmation::Done(json!({ "subtitle": id })),
                Some(work::Came::Failed(why)) => Confirmation::Failed(why),
            },
        )
    }

    fn words(&self, act: &Act) -> Map<String, Value> {
        let mut out = acts::said(act);
        out.insert("name".to_string(), json!(self.maker.name()));
        out
    }

    fn not_done(&self, _act: &Act) -> String {
        "Not made".to_string()
    }

    async fn changed(&self, tx: &mut JournalTx, act: &Act) -> Result<(), sqlx::Error> {
        if [FAILED, CANCELLED].contains(&act.state.as_str()) {
            let why = reason(act.error_class.as_deref(), act.error.as_deref());
            schedule::not_taken(tx.conn(), act.id, &why, false).await?;
        }
        Ok(())
    }
}

/// A language's name, or its code where it has none here.
pub(super) fn called(language: &str) -> String {
    find::words(&Want {
        language: language.to_string(),
        form: schedule::FULL.to_string(),
    })
}
