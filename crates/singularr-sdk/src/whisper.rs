//! A Whisper service the owner runs, which writes down what is spoken in a video. Singularr brings
//! none of its own.
//!
//! Two interfaces are spoken, and the service says which is its own:
//! - `whisper-asr-webservice`: [`WRITE_PATH`] and [`LANGUAGE_PATH`].
//! - OpenAI's, which speaches, faster-whisper-server, LocalAI and others have: [`OPEN_WRITE_PATH`] and
//!   [`OPEN_TRANSLATE_PATH`].
//!
//! Sound goes up as samples of 16 bits, one channel, 16,000 a second. A SubRip text comes back.

use crate::error::OutboundError;
use crate::http::{Calls, Method};
use async_trait::async_trait;

pub const WHISPER: &str = "whisper";
pub const WHISPER_NAME: &str = "Whisper";

/// The act that has a subtitle written down.
pub const MAKE_SUBTITLES: &str = "make-subtitles";

/// Writes speech down.
pub const WRITE_PATH: &str = "/asr";
/// Names the language of a stretch of speech.
pub const LANGUAGE_PATH: &str = "/detect-language";
/// Says what the service offers.
pub const ABOUT_PATH: &str = "/openapi.json";

/// Writes speech down, or names its language.
pub const OPEN_WRITE_PATH: &str = "/v1/audio/transcriptions";
/// Writes speech down in English.
pub const OPEN_TRANSLATE_PATH: &str = "/v1/audio/translations";
pub const OPEN_MODELS_PATH: &str = "/v1/models";

/// What is sent beside the sound in OpenAI's interface.
const FIELDS: [&str; 3] = ["model", "response_format", "language"];

/// The answer that says which language it heard. With it and no language given, the service is only
/// asked to name one.
pub const NAMED_ANSWER: &str = "verbose_json";

/// What the service is asked. Naming a language only reads: it goes out without the act that has a
/// subtitle written down.
pub fn calls() -> Calls {
    Calls::default()
        .get(ABOUT_PATH)
        .get(OPEN_MODELS_PATH)
        .read(Method::Post, LANGUAGE_PATH)
        .read_file(
            Method::Post,
            OPEN_WRITE_PATH,
            "file",
            &[("model", None), ("response_format", Some(NAMED_ANSWER))],
        )
        .act_file(MAKE_SUBTITLES, Method::Post, WRITE_PATH, "audio_file", &[])
        .act_file(
            MAKE_SUBTITLES,
            Method::Post,
            OPEN_WRITE_PATH,
            "file",
            &FIELDS,
        )
        .act_file(
            MAKE_SUBTITLES,
            Method::Post,
            OPEN_TRANSLATE_PATH,
            "file",
            &FIELDS,
        )
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum WhisperError {
    #[error(transparent)]
    Outbound(#[from] OutboundError),
    #[error("the service's answer could not be read")]
    Decode,
    /// It answers, and is another service.
    #[error("the address is not a Whisper service")]
    Another,
}

#[async_trait]
pub trait Whisper: Send + Sync {
    /// Whether the service is there. For the owner's test.
    async fn check(&self) -> Result<(), WhisperError>;
    /// The language of a stretch of speech: `en`.
    async fn language(&self, speech: Vec<u8>) -> Result<String, WhisperError>;
    /// What is said in a stretch of speech, as SubRip with its times from 0. In the language spoken,
    /// or in English.
    async fn write(
        &self,
        speech: Vec<u8>,
        language: &str,
        translate: bool,
    ) -> Result<String, WhisperError>;
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::http::{Allowlist, Body, Class, Part};

    fn part(name: &str, file: Option<&str>) -> Part {
        Part {
            name: name.into(),
            file_name: file.map(Into::into),
            content_type: None,
            bytes: vec![0],
        }
    }

    #[test]
    fn only_a_stretch_of_sound_and_its_fields_go_out() {
        let mut allow = Allowlist::default();
        let at = "http://whisper.test:9000";
        allow.allow_integration(WHISPER, at, calls()).unwrap();
        let sent = |allow: &Allowlist, path: &str, parts: Vec<Part>| {
            allow
                .classify(
                    Method::Post,
                    &format!("{at}{path}"),
                    &Body::Multipart(parts),
                )
                .map(|(_, _, class)| class)
        };
        let sound = || part("file", Some("speech.wav"));
        let whole = || vec![sound(), part("model", None), part("language", None)];
        // Switched off, it is a listed call that may not go.
        assert!(matches!(
            sent(&allow, OPEN_WRITE_PATH, whole()),
            Err(OutboundError::NotAllowed { .. })
        ));
        // To name a language it may: nothing is written down with it.
        let answer = |form: &str| Part {
            bytes: form.as_bytes().to_vec(),
            ..part("response_format", None)
        };
        let naming = |form: &str| vec![sound(), part("model", None), answer(form)];
        let read = |parts: Vec<Part>| sent(&allow, OPEN_WRITE_PATH, parts);
        assert_eq!(read(naming(NAMED_ANSWER)), Ok(Class::Read));
        assert_eq!(
            sent(
                &allow,
                LANGUAGE_PATH,
                vec![part("audio_file", Some("speech.raw"))]
            ),
            Ok(Class::Read)
        );
        let mut told = naming(NAMED_ANSWER);
        told.push(part("language", None));
        for written in [naming("srt"), told] {
            assert!(matches!(
                read(written),
                Err(OutboundError::NotAllowed { .. })
            ));
        }
        allow.switch(WHISPER).unwrap().set_actions([MAKE_SUBTITLES]);
        assert_eq!(
            sent(&allow, OPEN_WRITE_PATH, naming(NAMED_ANSWER)),
            Ok(Class::Read)
        );
        assert_eq!(
            sent(&allow, OPEN_WRITE_PATH, whole()),
            Ok(Class::Act(MAKE_SUBTITLES))
        );
        let asr = "/asr?encode=false&task=transcribe&language=en&output=srt";
        let one = vec![part("audio_file", Some("speech.raw"))];
        assert_eq!(sent(&allow, asr, one), Ok(Class::Act(MAKE_SUBTITLES)));
        for wrong in [
            vec![part("model", None)],
            vec![sound(), sound()],
            vec![part("other", Some("speech.wav"))],
            vec![sound(), part("prompt", None)],
            vec![sound(), part("model", None), part("model", None)],
        ] {
            assert!(matches!(
                sent(&allow, OPEN_WRITE_PATH, wrong),
                Err(OutboundError::NotListed { .. })
            ));
        }
    }
}
