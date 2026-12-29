//! The act `make-subtitles`: one subtitle written down from the sound of its video by a Whisper
//! service.
//!
//! The act puts the work on the queue ([`super::work`]), which goes through the video part by part,
//! and is confirmed once the subtitle is recorded.
use super::schedule::{self, VideoRow, Want};
use super::video::CHANGED;
use super::{acts, find, work};
use crate::core::journal::JournalTx;
use crate::core::model::Area;
use crate::core::outbox::{
    ACCESS, Act, CANCELLED, ConfirmBy, Confirmation, Deliver, Delivered, EnqueueError, Enqueued,
    FAILED, Held, Hold, NewAct, Outbox, Plan, REFUSED, Resend, UNAVAILABLE, reason,
};
use crate::engines::access::{MAKE_SUBTITLES, PLACEMENT, WHISPER, WHISPER_NAME, WRITE_SUBTITLES};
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
pub const READ_ONLY: &str = "Making subtitles is off";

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
    /// Into English when another language is spoken.
    pub translate: bool,
    pub scheduled: bool,
}

/// Ask for a subtitle of a video to be made. None: one for the same video and want is on its way.
pub async fn ask(
    outbox: &Outbox,
    tx: &mut JournalTx,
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
        integration: WHISPER.into(),
        kind: WHISPER.into(),
        action: MAKE_SUBTITLES.into(),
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
    schedule::making(tx.conn(), video.id, want, act.id).await?;
    Ok(Some(act))
}

struct Make {
    pool: PgPool,
    engines: Arc<EngineSet>,
    sync: bool,
}

pub fn with(acts: Outbox, pool: &PgPool, engines: &Arc<EngineSet>, sync: bool) -> Outbox {
    let delivery = Make {
        pool: pool.clone(),
        engines: engines.clone(),
        sync,
    };
    acts.deliver(WHISPER, MAKE_SUBTITLES, Arc::new(delivery))
}

/// Why no subtitle may be made and written now.
pub fn blocked(engines: &EngineSet) -> Option<&'static str> {
    if engines
        .subtitles
        .as_ref()
        .is_none_or(|s| s.whisper.is_none())
    {
        Some(NOT_SET)
    } else if !engines.access.allows(WHISPER, MAKE_SUBTITLES) {
        Some(READ_ONLY)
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
        for id in [WHISPER, PLACEMENT] {
            self.engines.access.refresh_locked(&mut tx, id).await?;
        }
        if let Some(why) = blocked(&self.engines) {
            return Ok(Err(why.to_string()));
        }
        let video = schedule::video(&mut tx, asked.video).await?;
        let Some(video) = video.filter(|v| v.bytes == asked.bytes) else {
            return Ok(Err(CHANGED.to_string()));
        };
        if asked.scheduled {
            let on = schedule::read(&mut tx, &video.library_id)
                .await?
                .filter(|s| s.mode == schedule::ON && s.whisper != schedule::NEVER);
            let Some(on) = on else {
                return Ok(Err("Turned off".to_string()));
            };
            if schedule::day_full(&mut tx, &on).await? {
                return Ok(Err(schedule::LIMIT.to_string()));
            }
        }
        work::make(&mut tx, act.id, &video, &asked).await?;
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
        match blocked(&self.engines) {
            Some(NOT_SET) => Some(Held::new(NOT_SET, UNAVAILABLE)),
            Some(READ_ONLY) => Some(Held::new(READ_ONLY, ACCESS)),
            _ => None,
        }
    }

    fn area(&self, _act: &Act) -> Area {
        Area::Acquire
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
        out.insert("name".to_string(), json!(WHISPER_NAME));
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
