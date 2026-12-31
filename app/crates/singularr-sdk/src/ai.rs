//! A language model the owner brings. It translates subtitles nobody offers. Singularr brings none of
//! its own.
//!
//! One interface is spoken, OpenAI's chat completions, which Ollama, LM Studio, llama.cpp, vLLM,
//! LiteLLM and OpenRouter have too: [`CHAT_PATH`] and [`MODELS_PATH`].

use crate::error::OutboundError;
use crate::http::{BodyRule, Calls, Method};
use async_trait::async_trait;

pub const AI: &str = "ai";
pub const AI_NAME: &str = "AI service";

/// The act that has a subtitle translated.
pub const TRANSLATE_SUBTITLES: &str = "translate-subtitles";

pub const CHAT_PATH: &str = "/v1/chat/completions";
pub const MODELS_PATH: &str = "/v1/models";

/// Where the chat's calls are on a server that is another service too, below its address.
pub const CHAT_BELOW: &str = "/v1/chat";

/// What the service is asked: a rule and a text of ours, and one whole answer.
pub fn calls() -> Calls {
    Calls::default()
        .get(MODELS_PATH)
        .act_with(TRANSLATE_SUBTITLES, Method::Post, CHAT_PATH, chat())
}

/// The same below [`CHAT_BELOW`], beside a Whisper service at the same address: LocalAI, or
/// OpenAI's own. Each keeps its rule, and the owner's word for it. The list of models is asked
/// under the other's.
pub fn calls_beside() -> Calls {
    Calls::default().act_with(
        TRANSLATE_SUBTITLES,
        Method::Post,
        CHAT_PATH.trim_start_matches(CHAT_BELOW),
        chat(),
    )
}

fn chat() -> BodyRule {
    let message = BodyRule::new()
        .only("", &["role", "content"])
        .one_of("/role", &["system", "user"])
        .text("/content");
    BodyRule::new()
        .only("", &["model", "messages", "stream"])
        .text("/model")
        .each("/messages", 2, message)
        .equals("/stream", false.into())
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum AiError {
    #[error(transparent)]
    Outbound(#[from] OutboundError),
    #[error("the service's answer could not be read")]
    Decode,
    /// It answers, and is another service.
    #[error("the address is not an AI service with OpenAI's interface")]
    Another,
    /// Which model is meant is not said, and it has none or several.
    #[error("no model is named, and the service has {}", .0.len())]
    Model(Vec<String>),
}

#[async_trait]
pub trait Ai: Send + Sync {
    /// The model that is asked. For the owner's test: nothing is asked of it.
    async fn check(&self) -> Result<String, AiError>;
    /// The model's answer to a text under these rules.
    async fn answer(&self, rules: &str, text: &str) -> Result<String, AiError>;
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::http::{Allowlist, Body, Class};
    use serde_json::{Value, json};

    #[test]
    fn only_a_rule_and_a_text_go_out() {
        let mut allow = Allowlist::default();
        let at = "http://ai.test:11434";
        allow.allow_integration(AI, at, calls()).unwrap();
        let sent = |allow: &Allowlist, body: &Value| {
            let body = Body::Json(body.to_string());
            allow
                .classify(Method::Post, &format!("{at}{CHAT_PATH}"), &body)
                .map(|(_, _, class)| class)
        };
        let whole = json!({"model": "small", "stream": false, "messages": [
            {"role": "system", "content": "Translate."}, {"role": "user", "content": "Hello"}]});
        // Switched off, it is a listed call that may not go.
        assert!(matches!(
            sent(&allow, &whole),
            Err(OutboundError::NotAllowed { .. })
        ));
        allow.switch(AI).unwrap().set_actions([TRANSLATE_SUBTITLES]);
        assert_eq!(sent(&allow, &whole), Ok(Class::Act(TRANSLATE_SUBTITLES)));
        for (at, wrong) in [
            ("/stream", json!(true)),
            ("/model", json!("")),
            ("/messages", json!([])),
            ("/messages/0/role", json!("tool")),
            ("/messages/1/content", json!([{"type": "image_url"}])),
        ] {
            let mut body = whole.clone();
            *body.pointer_mut(at).unwrap() = wrong;
            assert!(
                matches!(sent(&allow, &body), Err(OutboundError::NotListed { .. })),
                "{body}"
            );
        }
        let mut more = whole;
        more["tools"] = json!([]);
        assert!(matches!(
            sent(&allow, &more),
            Err(OutboundError::NotListed { .. })
        ));
    }
}
