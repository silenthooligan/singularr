//! The AI service the owner brings, in OpenAI's interface (`singularr_sdk::ai`).
use crate::core::config::AiService;
use crate::core::outbound::{Body, OutRequest, Outbound, expect_ok};
use async_trait::async_trait;
use serde::Deserialize;
use serde_json::json;
use singularr_sdk::ai::{Ai, AiError, CHAT_PATH, MODELS_PATH};
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::OnceCell;

/// How long an answer may take. A model without a graphics card writes a few words a second.
const ANSWERING: Duration = Duration::from_secs(600);
/// The largest answer taken.
const ANSWER_MAX: usize = 2 << 20;

pub fn connect(service: &AiService, out: Outbound) -> Arc<dyn Ai> {
    Arc::new(Service {
        at: service.clone(),
        out,
        model: OnceCell::new(),
    })
}

struct Service {
    at: AiService,
    out: Outbound,
    /// The only model of a service, where none is named.
    model: OnceCell<String>,
}

#[derive(Deserialize)]
struct Models {
    data: Vec<Model>,
}

#[derive(Deserialize)]
struct Model {
    id: String,
}

#[derive(Deserialize)]
struct Answer {
    choices: Vec<Choice>,
}

#[derive(Deserialize)]
struct Choice {
    message: Message,
}

#[derive(Deserialize)]
struct Message {
    content: Option<String>,
}

impl Service {
    fn with_key(&self, req: OutRequest) -> OutRequest {
        match &self.at.key {
            Some(key) => req.header("Authorization", format!("Bearer {key}")),
            None => req,
        }
    }

    async fn models(&self) -> Result<Vec<Model>, AiError> {
        let url = format!("{}{MODELS_PATH}", self.at.url);
        let req = self.with_key(OutRequest::get(&url));
        let res = self.out.send_limited(req, ANSWER_MAX).await?;
        // A refused key is said as it is. Anything else without a list of models is no such service.
        if matches!(res.status, 401 | 403) {
            expect_ok(&url, &res)?;
        }
        let list: Option<Models> = serde_json::from_slice(&res.body).ok().filter(|_| res.ok());
        list.map(|m| m.data).ok_or(AiError::Another)
    }

    /// The model asked: the one named, or the only one there is.
    async fn model(&self) -> Result<String, AiError> {
        if let Some(named) = &self.at.model {
            return Ok(named.clone());
        }
        let only = || async {
            match self.models().await?.as_slice() {
                [one] => Ok(one.id.clone()),
                all => Err(AiError::Model(all.iter().map(|m| m.id.clone()).collect())),
            }
        };
        self.model.get_or_try_init(only).await.cloned()
    }
}

#[async_trait]
impl Ai for Service {
    async fn check(&self) -> Result<String, AiError> {
        self.models().await?;
        self.model().await
    }

    async fn answer(&self, rules: &str, text: &str) -> Result<String, AiError> {
        let body = json!({
            "model": self.model().await?,
            "messages": [{"role": "system", "content": rules}, {"role": "user", "content": text}],
            "stream": false,
        });
        let url = format!("{}{CHAT_PATH}", self.at.url);
        let req = OutRequest::post(&url, Body::Json(body.to_string())).timeout(ANSWERING);
        let res = self
            .out
            .send_limited(self.with_key(req), ANSWER_MAX)
            .await?;
        expect_ok(&url, &res)?;
        let answer: Answer = serde_json::from_slice(&res.body).map_err(|_| AiError::Decode)?;
        let first = answer.choices.into_iter().next();
        first.and_then(|c| c.message.content).ok_or(AiError::Decode)
    }
}
