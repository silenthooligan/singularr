//! Missing subtitles, looked for at a provider (#662).
//!
//! - **What the owner wants** ([`schedule`]): per library the languages, which tracks count, the least
//!   score, off, a trial or on, and the downloads a day. No row is off.
//! - **What is missing** ([`video`], [`schedule`]): the library's videos as its media server lists
//!   them, each read once and again before a search: its length, its hash, its tracks and the files
//!   beside it. One whose subtitles are not known is not looked for.
//! - **The choice** ([`find`]): the provider's offers for the right title, each with its score.
//! - **The pass** ([`pass`]): new videos first, each want again after a longer wait. In a trial the
//!   choice is recorded and nothing is downloaded.
//! - **The download** ([`acts`]): an act of its own, counted before it is asked for. What comes is
//!   checked against the video and written beside it by `import::subtitles`.
//! - **The timing** ([`work`]): what comes is held against the sound of its video first, and corrected
//!   or refused (#665).
//! - **What nobody offers** ([`making`]): a Whisper service the owner brings writes it down from the
//!   sound ([`whisper`]), or their AI service translates another subtitle of the video ([`ai`],
//!   [`translating`]).
//! - **A better one**: a weak subtitle is searched for again for some days.
pub mod acts;
pub mod ai;
pub mod find;
pub mod making;
pub mod pass;
pub mod provider;
pub mod schedule;
mod translating;
pub mod video;
pub mod whisper;
pub mod work;

use singularr_sdk::ai::Ai;
use singularr_sdk::subtitles::SubtitleProvider;
use singularr_sdk::whisper::Whisper;
use std::sync::Arc;
use tokio::task::JoinHandle;

/// Where missing subtitles are looked for, and the videos they are for.
#[derive(Clone)]
pub struct Subtitles {
    /// None: its key or account is not set.
    pub provider: Option<Arc<dyn SubtitleProvider>>,
    /// Writes down what nobody offers. None: its address is not set.
    pub whisper: Option<Arc<dyn Whisper>>,
    /// Translates what nobody offers. None: its address is not set.
    pub ai: Option<Arc<dyn Ai>>,
    pub videos: Arc<dyn video::Videos>,
}

impl Subtitles {
    /// None: neither a provider nor a service that makes them is set.
    pub fn connect(
        config: &crate::core::config::Config,
        out: &crate::core::outbound::Outbound,
    ) -> Option<Subtitles> {
        let provider = crate::engines::access::subtitles(config)
            .map(|_| provider::connect(&config.opensubtitles, out.clone()));
        let whisper = config
            .whisper
            .as_ref()
            .filter(|_| crate::engines::access::whisper(config).is_some())
            .map(|service| whisper::connect(service, out.clone()));
        let ai = config
            .ai
            .as_ref()
            .filter(|_| crate::engines::access::ai(config).is_some())
            .map(|service| ai::connect(service, out.clone()));
        (provider.is_some() || whisper.is_some() || ai.is_some()).then(|| Subtitles {
            provider,
            whisper,
            ai,
            videos: Arc::new(video::Disk::of(config)),
        })
    }
}

/// The searches, and the work on what they bring. Stop both by aborting the handle.
pub fn spawn(s: impl crate::workflows::Runtime) -> JoinHandle<()> {
    tokio::spawn(async move {
        tokio::join!(pass::run(s.clone()), work::run(s));
    })
}
