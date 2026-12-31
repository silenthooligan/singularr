//! What is said in the audio tracks of a run's source, named before the step runner chooses among
//! them (#753).
//!
//! A flow can have the language of a track confirmed by its speech: a dub tagged as the original then
//! does not take the original's place. The Tdarr node listens to nothing. Before a run is handed over,
//! Singularr cuts short samples out of a track and the Whisper service the owner connected names their
//! language, which goes into the run's `run.json`. Which track is next, and whether one is needed at
//! all, the step runner's own rules say ([`singularr_runner::unheard`]), so what is listened to is what
//! the choice looks at.
//!
//! A service that does not answer never fails a run: the tracks' tags decide, and the run says so.

use std::collections::BTreeMap;
use std::fs::File;
use std::time::Duration;

use serde_json::{Value, json};
use singularr_core::flow::StepKind;
use singularr_core::flow::run::Plan;
use singularr_platform::media::{Probe, Stream, sound};
use singularr_sdk::whisper::{Whisper, WhisperError};
use tokio::time::{Instant, timeout_at};

use crate::subtitles::video::probe;
use crate::subtitles::work::tongue;

/// Where in the film the samples are, as shares of its length, and how long each is in seconds: past
/// the opening and before the credits.
const PLACES: [f64; 3] = [0.15, 0.5, 0.85];
const SAMPLE: f64 = 30.0;
/// The most tracks listened to for one run, and the longest that takes. The run waits meanwhile.
const TRACKS: usize = 8;
const LONGEST: Duration = Duration::from_secs(600);
/// No language could be named.
const NONE: &str = "und";

/// The settings of the plan's audio step, where it has a language confirmed by speech.
fn asks(plan: &Plan) -> Option<&Value> {
    plan.steps
        .iter()
        .find(|s| s.kind == StepKind::Audio && s.settings["asr"] == true)
        .map(|s| &s.settings)
}

/// What was heard, for `run.json`: the language of each track listened to, by its stream. `None`: the
/// plan asks for nothing, or its file does not read, which its probe says later.
pub async fn heard(
    whisper: Option<&dyn Whisper>,
    source: &str,
    plan: &Plan,
    original: Option<&str>,
) -> Option<Value> {
    let settings = asks(plan)?;
    let whisper = whisper?;
    let file = tokio::fs::File::open(source).await.ok()?.into_std().await;
    let read = probe(file.try_clone().ok()?).await?;
    let media = serde_json::to_value(&read).ok()?;
    let end = Instant::now() + LONGEST;
    let mut heard: BTreeMap<i64, String> = BTreeMap::new();
    while heard.len() < TRACKS {
        let Some(index) = singularr_runner::unheard(&media, settings, original, &heard) else {
            break;
        };
        let Some(track) = read.streams.iter().find(|s| i64::from(s.index) == index) else {
            break;
        };
        match timeout_at(end, name(whisper, &file, &read, track)).await {
            Ok(Ok(language)) => {
                heard.insert(index, language);
            }
            Ok(Err(e)) => {
                tracing::warn!(error = %e, "the Whisper service named no language of a run's track");
                break;
            }
            Err(_) => {
                tracing::warn!("the Whisper service took too long for a run's tracks");
                break;
            }
        }
    }
    Some(json!(heard))
}

/// The language most samples of a track name.
async fn name(
    whisper: &dyn Whisper,
    file: &File,
    probe: &Probe,
    track: &Stream,
) -> Result<String, WhisperError> {
    let long = probe.format.seconds().unwrap_or_default();
    let mut named = Vec::new();
    for place in PLACES {
        let sample = match file.try_clone() {
            Ok(file) => sound::speech(file, track, long * place, SAMPLE).await.ok(),
            Err(_) => None,
        };
        // A stretch without sound, or one the service cannot place, names nothing.
        let language = match sample.filter(|s| !s.is_empty()) {
            None => NONE.to_string(),
            Some(sample) => match whisper.language(sample).await {
                Ok(language) => language,
                Err(WhisperError::Decode) => NONE.to_string(),
                Err(e) => return Err(e),
            },
        };
        named.push(language);
    }
    Ok(tongue(None, &named).unwrap_or_else(|| NONE.to_string()))
}
