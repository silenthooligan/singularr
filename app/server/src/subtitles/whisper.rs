//! The Whisper service the owner runs, in either of the interfaces `singularr_sdk::whisper` names. It
//! is asked once which is its own.
use crate::core::config::WhisperService;
use crate::core::outbound::{Body, OutRequest, OutResponse, Outbound, Part, expect_ok};
use async_trait::async_trait;
use serde::Deserialize;
use serde_json::Value;
use singularr_core::flow::languages::{LANGUAGES, shortest};
use singularr_sdk::whisper::{
    ABOUT_PATH, LANGUAGE_PATH, NAMED_ANSWER, OPEN_MODELS_PATH, OPEN_TRANSLATE_PATH,
    OPEN_WRITE_PATH, WRITE_PATH, Whisper, WhisperError,
};
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::OnceCell;

/// How long a stretch of speech may take to be written down, and its language to be named. A service
/// without a graphics card takes about as long as the speech is.
const WRITING: Duration = Duration::from_secs(1500);
const NAMING: Duration = Duration::from_secs(300);
/// The largest text taken for one stretch.
const TEXT_MAX: usize = 4 << 20;

pub fn connect(service: &WhisperService, out: Outbound) -> Arc<dyn Whisper> {
    Arc::new(Service {
        at: service.clone(),
        out,
        speaks: OnceCell::new(),
    })
}

/// The interface of a service.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Speaks {
    /// `whisper-asr-webservice`'s.
    Asr,
    /// OpenAI's.
    Open,
}

struct Service {
    at: WhisperService,
    out: Outbound,
    speaks: OnceCell<Speaks>,
}

#[derive(Deserialize)]
struct Named {
    #[serde(alias = "language")]
    language_code: String,
}

/// Which interface a service describes. One that describes neither, or nothing, is taken for
/// OpenAI's: those that have it often describe nothing.
fn described(res: &OutResponse) -> Speaks {
    let about: Option<Value> = serde_json::from_slice(&res.body).ok().filter(|_| res.ok());
    let has = |path: &str| {
        about
            .as_ref()
            .is_some_and(|a| a["paths"][path]["post"].is_object())
    };
    if has(WRITE_PATH) && !has(OPEN_WRITE_PATH) {
        Speaks::Asr
    } else {
        Speaks::Open
    }
}

/// `en` of `en`, `eng` or `English`.
fn code(language: &str) -> Option<String> {
    let given = language.trim().to_ascii_lowercase();
    if let Some(code) = shortest(&given) {
        return Some(code);
    }
    // `English, Old` is a language too: the one in use has the code of two letters.
    LANGUAGES
        .iter()
        .filter(|(_, names)| {
            names
                .split([';', ',', '('])
                .any(|name| name.trim().eq_ignore_ascii_case(&given))
        })
        .filter_map(|(code, _)| shortest(code))
        .min_by_key(String::len)
}

/// Samples as a WAV file.
fn wav(samples: Vec<u8>) -> Vec<u8> {
    const RATE: u32 = singularr_platform::media::sound::SPEECH_RATE;
    let long = samples.len() as u32;
    let mut out = Vec::with_capacity(samples.len() + 44);
    out.extend_from_slice(b"RIFF");
    out.extend_from_slice(&(long + 36).to_le_bytes());
    out.extend_from_slice(b"WAVEfmt ");
    out.extend_from_slice(&16_u32.to_le_bytes());
    // PCM, one channel.
    out.extend_from_slice(&[1, 0, 1, 0]);
    out.extend_from_slice(&RATE.to_le_bytes());
    out.extend_from_slice(&(RATE * 2).to_le_bytes());
    // Two bytes a sample, of 16 bits.
    out.extend_from_slice(&[2, 0, 16, 0]);
    out.extend_from_slice(b"data");
    out.extend_from_slice(&long.to_le_bytes());
    out.extend(samples);
    out
}

fn field(name: &str, value: &str) -> Part {
    Part {
        name: name.into(),
        file_name: None,
        content_type: None,
        bytes: value.as_bytes().to_vec(),
    }
}

impl Service {
    fn with_key(&self, req: OutRequest) -> OutRequest {
        match &self.at.key {
            Some(key) => req.header("Authorization", format!("Bearer {key}")),
            None => req,
        }
    }

    async fn get(&self, path: &str) -> Result<OutResponse, WhisperError> {
        let req = self.with_key(OutRequest::get(format!("{}{path}", self.at.url)));
        Ok(self.out.send_limited(req, TEXT_MAX).await?)
    }

    async fn speaks(&self) -> Result<Speaks, WhisperError> {
        self.speaks
            .get_or_try_init(|| async { Ok(described(&self.get(ABOUT_PATH).await?)) })
            .await
            .copied()
    }

    async fn post(
        &self,
        path: &str,
        parts: Vec<Part>,
        limit: Duration,
    ) -> Result<Vec<u8>, WhisperError> {
        let url = format!("{}{path}", self.at.url);
        let req = OutRequest::post(&url, Body::Multipart(parts)).timeout(limit);
        let res = self.out.send_limited(self.with_key(req), TEXT_MAX).await?;
        expect_ok(&url, &res)?;
        Ok(res.body)
    }

    async fn asr(
        &self,
        path: &str,
        query: &str,
        speech: Vec<u8>,
        limit: Duration,
    ) -> Result<Vec<u8>, WhisperError> {
        let part = Part {
            name: "audio_file".into(),
            file_name: Some("speech.raw".into()),
            content_type: Some("application/octet-stream".into()),
            bytes: speech,
        };
        self.post(&format!("{path}?encode=false{query}"), vec![part], limit)
            .await
    }

    async fn open(
        &self,
        path: &str,
        answer: &str,
        language: Option<&str>,
        speech: Vec<u8>,
        limit: Duration,
    ) -> Result<Vec<u8>, WhisperError> {
        let mut parts = vec![
            Part {
                name: "file".into(),
                file_name: Some("speech.wav".into()),
                content_type: Some("audio/wav".into()),
                bytes: wav(speech),
            },
            field("model", &self.at.model),
            field("response_format", answer),
        ];
        parts.extend(language.map(|l| field("language", l)));
        self.post(path, parts, limit).await
    }
}

#[async_trait]
impl Whisper for Service {
    async fn check(&self) -> Result<(), WhisperError> {
        let about = self.get(ABOUT_PATH).await?;
        if described(&about) == Speaks::Asr {
            return Ok(());
        }
        let models = self.get(OPEN_MODELS_PATH).await?;
        // A refused key is said as it is. Anything else without a list of models is no such service.
        if matches!(models.status, 401 | 403) {
            expect_ok(&format!("{}{OPEN_MODELS_PATH}", self.at.url), &models)?;
        }
        let list: Option<Value> = serde_json::from_slice(&models.body).ok();
        if models.ok() && list.is_some_and(|l| l["data"].is_array()) {
            Ok(())
        } else {
            Err(WhisperError::Another)
        }
    }

    async fn language(&self, speech: Vec<u8>) -> Result<String, WhisperError> {
        let body = match self.speaks().await? {
            Speaks::Asr => self.asr(LANGUAGE_PATH, "", speech, NAMING).await?,
            Speaks::Open => {
                self.open(OPEN_WRITE_PATH, NAMED_ANSWER, None, speech, NAMING)
                    .await?
            }
        };
        let named: Named = serde_json::from_slice(&body).map_err(|_| WhisperError::Decode)?;
        code(&named.language_code).ok_or(WhisperError::Decode)
    }

    async fn write(
        &self,
        speech: Vec<u8>,
        language: &str,
        translate: bool,
    ) -> Result<String, WhisperError> {
        let body = match (self.speaks().await?, translate) {
            (Speaks::Asr, _) => {
                let task = if translate { "translate" } else { "transcribe" };
                let query = format!("&task={task}&language={language}&output=srt");
                self.asr(WRITE_PATH, &query, speech, WRITING).await?
            }
            (Speaks::Open, false) => {
                self.open(OPEN_WRITE_PATH, "srt", Some(language), speech, WRITING)
                    .await?
            }
            (Speaks::Open, true) => {
                self.open(OPEN_TRANSLATE_PATH, "srt", None, speech, WRITING)
                    .await?
            }
        };
        String::from_utf8(body).map_err(|_| WhisperError::Decode)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn answer(status: u16, body: &str) -> OutResponse {
        OutResponse {
            status,
            headers: Vec::new(),
            body: body.as_bytes().to_vec(),
        }
    }

    #[test]
    fn a_service_is_taken_as_it_describes_itself() {
        let asr = r#"{"paths":{"/asr":{"post":{}},"/detect-language":{"post":{}}}}"#;
        let open = r#"{"paths":{"/v1/audio/transcriptions":{"post":{}}}}"#;
        let both = r#"{"paths":{"/asr":{"post":{}},"/v1/audio/transcriptions":{"post":{}}}}"#;
        assert_eq!(described(&answer(200, asr)), Speaks::Asr);
        for other in [
            answer(200, open),
            answer(200, both),
            answer(404, "Not Found"),
            answer(200, "<html>"),
            answer(500, asr),
        ] {
            assert_eq!(described(&other), Speaks::Open);
        }
    }

    #[test]
    fn a_language_is_read_as_a_code_or_a_name() {
        for given in ["en", "EN", "eng", "English", "english"] {
            assert_eq!(code(given).as_deref(), Some("en"), "{given}");
        }
        assert_eq!(code("german").as_deref(), Some("de"));
        assert_eq!(code("spanish").as_deref(), Some("es"));
        assert_eq!(code(""), None);
    }

    #[test]
    fn samples_become_a_wav_file() {
        let file = wav(vec![1, 0, 2, 0]);
        assert_eq!(file.len(), 48);
        assert_eq!(&file[..4], b"RIFF");
        assert_eq!(file[4..8], 40_u32.to_le_bytes());
        assert_eq!(&file[8..16], b"WAVEfmt ");
        assert_eq!(file[24..28], 16_000_u32.to_le_bytes());
        assert_eq!(file[40..44], 4_u32.to_le_bytes());
        assert_eq!(file[44..], [1, 0, 2, 0]);
    }
}
