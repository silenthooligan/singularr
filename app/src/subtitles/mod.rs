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
pub mod acts;
pub mod find;
pub mod pass;
pub mod provider;
pub mod schedule;
pub mod video;

use singularr_sdk::subtitles::SubtitleProvider;
use std::sync::Arc;

/// Where missing subtitles are looked for, and the videos they are for.
#[derive(Clone)]
pub struct Subtitles {
    pub provider: Arc<dyn SubtitleProvider>,
    pub videos: Arc<dyn video::Videos>,
}

impl Subtitles {
    pub fn connect(
        config: &crate::core::config::Config,
        out: crate::core::outbound::Outbound,
    ) -> Subtitles {
        Subtitles {
            provider: provider::connect(&config.opensubtitles, out),
            videos: Arc::new(video::Disk::of(config)),
        }
    }
}
