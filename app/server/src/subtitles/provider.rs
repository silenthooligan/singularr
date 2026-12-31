//! The session at OpenSubtitles.com: its key and account, the sign-in, and what a refusal means. The
//! protocol is the connector's (`singularr_connector_subtitles`).
//!
//! - A key goes with every call to the API: the owner's, else the one that names this program. The
//!   account goes only with a sign-in, and what may be downloaded is the account's. A file is read at
//!   its own address with neither.
//! - An owner's key without an account serves too, within what the provider allows that key.
//! - One sign-in serves until the provider no longer takes it. One that was refused is not tried
//!   again until the owner tests the connection or the process starts again: ten in a minute and
//!   the provider shuts the account out.
use crate::core::config::SubtitleAccount;
use crate::core::outbound::{Body, Class, OutRequest, OutResponse, Outbound, expect_ok};
use async_trait::async_trait;
use serde::Deserialize;
use serde_json::{Value, json};
use singularr_connector_subtitles::{Endpoint, OpenSubtitles};
use singularr_sdk::error::OutboundError;
use singularr_sdk::subtitles::{
    DOWNLOAD_PATH, DOWNLOAD_SUBTITLES, LOGIN_PATH, OPENSUBTITLES, OPENSUBTITLES_HOST,
    OPENSUBTITLES_VIP_HOST, SUBTITLE_MAX, SubtitleError, SubtitleProvider,
};
use std::sync::Arc;
use tokio::sync::Mutex;

const REFUSED_ACCOUNT: &str = "OpenSubtitles.com refused the account";
pub(crate) const REFUSED_KEY: &str = "OpenSubtitles.com refused the API key";
/// The provider wants the program and its version named this way.
const AGENT: &str = concat!("Singularr v", env!("CARGO_PKG_VERSION"));
/// The longest pause taken from an answer: a day, when its allowance starts again.
const PAUSE_MAX: u64 = 86_400;

pub fn connect(account: &SubtitleAccount, out: Outbound) -> Arc<dyn SubtitleProvider> {
    Arc::new(OpenSubtitles(Arc::new(Session {
        account: account.clone(),
        out,
        signed: Mutex::default(),
    })))
}

struct Session {
    account: SubtitleAccount,
    out: Outbound,
    signed: Mutex<Signed>,
}

#[derive(Default)]
struct Signed {
    /// The token and the host it is for.
    token: Option<(String, &'static str)>,
    refused: Option<&'static str>,
}

#[derive(Deserialize)]
struct Login {
    token: String,
    base_url: Option<String>,
}

/// How long the provider asks to be left alone.
fn pause(res: &OutResponse) -> Option<u64> {
    ["retry-after", "ratelimit-reset", "x-ratelimit-reset"]
        .into_iter()
        .find_map(|name| res.header(name)?.trim().parse().ok())
        .map(|secs: u64| secs.min(PAUSE_MAX))
}

impl Session {
    fn request(
        &self,
        host: &str,
        path: &str,
        body: Option<Value>,
    ) -> Result<OutRequest, SubtitleError> {
        let url = format!("https://{host}{path}");
        let (req, class) = match (&body, path) {
            (None, _) => (OutRequest::get(&url), Class::Read),
            (Some(_), DOWNLOAD_PATH) => (
                OutRequest::post(&url, Body::None),
                Class::Act(DOWNLOAD_SUBTITLES),
            ),
            (Some(_), _) => (OutRequest::post(&url, Body::None), Class::Read),
        };
        // The key is added once the call is known to go to the provider.
        self.out.admit_provider_as(&req, OPENSUBTITLES, class)?;
        let mut req = req
            .header("Api-Key", self.account.key())
            .header("User-Agent", AGENT)
            .header("Accept", "application/json");
        if let Some(body) = body {
            req.body = Body::Json(body.to_string());
        }
        Ok(req)
    }

    async fn login(&self) -> Result<(String, &'static str), SubtitleError> {
        let (Some(user), Some(password)) = (&self.account.user, &self.account.password) else {
            return Err(SubtitleError::NotSet(
                self.account
                    .missing()
                    .unwrap_or("SINGULARR_OPENSUBTITLES_USER"),
            ));
        };
        let body = json!({ "username": user, "password": password });
        let req = self.request(OPENSUBTITLES_HOST, LOGIN_PATH, Some(body))?;
        let url = req.url.clone();
        let res = self.out.send(req).await?;
        match res.status {
            400 | 401 => return Err(SubtitleError::Refused(REFUSED_ACCOUNT.to_string())),
            403 => return Err(SubtitleError::Refused(REFUSED_KEY.to_string())),
            429 => return Err(SubtitleError::Pause(pause(&res))),
            _ => expect_ok(&url, &res)?,
        }
        // The answer holds the token: what cannot be read of it is not repeated.
        let login: Login = serde_json::from_slice(&res.body)
            .map_err(|_| SubtitleError::Decode("the sign-in answer holds no token".to_string()))?;
        let vip = login
            .base_url
            .as_deref()
            .map(|b| b.trim_start_matches("https://").trim_end_matches('/'))
            == Some(OPENSUBTITLES_VIP_HOST);
        Ok((
            login.token,
            if vip {
                OPENSUBTITLES_VIP_HOST
            } else {
                OPENSUBTITLES_HOST
            },
        ))
    }

    /// A call with the key alone.
    async fn keyed(&self, path: &str, body: Option<Value>) -> Result<OutResponse, SubtitleError> {
        let req = self.request(OPENSUBTITLES_HOST, path, body)?;
        let url = req.url.clone();
        let res = self.out.send(req).await?;
        self.answer(&url, res)
    }

    /// A call with the account, where there is one. A token the provider no longer takes is renewed
    /// once.
    async fn signed(&self, path: &str, body: Option<Value>) -> Result<OutResponse, SubtitleError> {
        if !self.account.signs_in() {
            return self.keyed(path, body).await;
        }
        let mut signed = self.signed.lock().await;
        for renewed in [false, true] {
            if let Some(why) = signed.refused {
                return Err(SubtitleError::Refused(why.to_string()));
            }
            let (token, host) = match &signed.token {
                Some(token) => token.clone(),
                None => match self.login().await {
                    Ok(token) => {
                        signed.token = Some(token.clone());
                        token
                    }
                    Err(SubtitleError::Refused(why)) => {
                        signed.refused = Some(if why == REFUSED_KEY {
                            REFUSED_KEY
                        } else {
                            REFUSED_ACCOUNT
                        });
                        return Err(SubtitleError::Refused(why));
                    }
                    Err(e) => return Err(e),
                },
            };
            let req = self
                .request(host, path, body.clone())?
                .header("Authorization", format!("Bearer {token}"));
            let url = req.url.clone();
            let res = self.out.send(req).await?;
            match res.status {
                401 => {
                    signed.token = None;
                    if renewed {
                        break;
                    }
                }
                _ => return self.answer(&url, res),
            }
        }
        Err(SubtitleError::Refused(
            "OpenSubtitles.com does not take its own sign-in".to_string(),
        ))
    }

    fn answer(&self, url: &str, res: OutResponse) -> Result<OutResponse, SubtitleError> {
        match res.status {
            // No downloads left: the answer says until when.
            406 => Ok(res),
            401 | 403 => Err(SubtitleError::Refused(REFUSED_KEY.to_string())),
            429 => Err(SubtitleError::Pause(pause(&res))),
            _ => {
                expect_ok(url, &res)?;
                Ok(res)
            }
        }
    }
}

#[async_trait]
impl Endpoint for Session {
    fn signs_in(&self) -> bool {
        self.account.signs_in()
    }

    async fn renew(&self) {
        *self.signed.lock().await = Signed::default();
    }

    async fn get(&self, path: &str, signed: bool) -> Result<OutResponse, SubtitleError> {
        if signed {
            self.signed(path, None).await
        } else {
            self.keyed(path, None).await
        }
    }

    async fn download(&self, body: Value) -> Result<OutResponse, SubtitleError> {
        self.signed(DOWNLOAD_PATH, Some(body)).await
    }

    async fn file(&self, address: &str) -> Result<OutResponse, SubtitleError> {
        let req = OutRequest::get(address).header("User-Agent", AGENT);
        let res = match self.out.send_limited(req, SUBTITLE_MAX).await {
            Ok(res) => res,
            Err(
                OutboundError::BadUrl(_)
                | OutboundError::HostNotAllowed { .. }
                | OutboundError::NotListed { .. },
            ) => return Err(SubtitleError::Elsewhere),
            Err(e) => return Err(e.into()),
        };
        // Its address is as good as the file: an error does not repeat it.
        if !res.ok() {
            return Err(SubtitleError::Decode(format!(
                "the file answered {}",
                res.status
            )));
        }
        Ok(res)
    }
}

#[cfg(test)]
mod tests;
