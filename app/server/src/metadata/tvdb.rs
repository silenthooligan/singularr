//! The host reuses a TVDB session and renews at most once per GET.
//! An IMDb lookup can require a remote ID search followed by a title read.

use super::MetadataError;
use super::endpoints::request;
use crate::core::outbound::{Body, OutRequest, OutResponse, Outbound, expect_ok};
use async_trait::async_trait;
use serde::Deserialize;
use singularr_connector_metadata::{Connection, Endpoint, TVDB, tvdb::Tvdb};
use std::sync::Arc;
use tokio::sync::Mutex;

pub(super) fn connect(key: Option<String>, out: Outbound) -> Tvdb {
    (TVDB.connect)(Connection {
        configured: key.is_some(),
        endpoint: Arc::new(Session {
            key,
            out,
            token: Mutex::new(None),
        }),
    })
}

/// Whether TVDB takes this key: one sign-in.
pub(super) async fn sign_in(key: Option<String>, out: Outbound) -> Result<(), MetadataError> {
    let session = Session {
        key,
        out,
        token: Mutex::new(None),
    };
    session.login().await.map(|_| ())
}

struct Session {
    key: Option<String>,
    out: Outbound,
    token: Mutex<Option<String>>,
}

#[derive(Deserialize)]
struct Envelope<T> {
    data: Option<T>,
}

#[derive(Deserialize)]
struct RawLogin {
    token: String,
}

impl Session {
    async fn login(&self) -> Result<String, MetadataError> {
        let key = self
            .key
            .as_deref()
            .ok_or_else(|| MetadataError::Unsupported("TVDB is not connected".to_string()))?;
        let url = format!(
            "https://{}{}",
            TVDB.spec.host,
            TVDB.spec.login.expect("TVDB login")
        );
        let mut req = OutRequest::post(&url, Body::None);
        self.out.admit_provider(&req, TVDB.spec.id)?;
        req.body = Body::Json(serde_json::json!({ "apikey": key }).to_string());
        let res = self.out.send(req).await?;
        if res.status == 401 {
            return Err(MetadataError::Refused(
                "TVDB answered 401 to the sign-in".to_string(),
            ));
        }
        expect_ok(&url, &res)?;
        let parsed: Envelope<RawLogin> =
            serde_json::from_slice(&res.body).map_err(|e| MetadataError::Decode(e.to_string()))?;
        parsed
            .data
            .map(|d| d.token)
            .ok_or_else(|| MetadataError::Decode("the sign-in answer holds no token".to_string()))
    }
}

#[async_trait]
impl Endpoint for Session {
    async fn get(&self, path: &str) -> Result<OutResponse, MetadataError> {
        let req = request(&self.out, TVDB.spec, "/v4", path)?;
        let mut token = self.token.lock().await;
        for attempt in 0..2 {
            let bearer = match token.as_deref() {
                Some(t) => t.to_string(),
                None => {
                    let fresh = self.login().await?;
                    *token = Some(fresh.clone());
                    fresh
                }
            };
            let res = self
                .out
                .send(
                    req.clone()
                        .header("Authorization", format!("Bearer {bearer}")),
                )
                .await?;
            if res.status == 401 {
                *token = None;
                if attempt == 0 {
                    continue;
                }
                break;
            }
            if res.status != 404 {
                expect_ok(&req.url, &res)?;
            }
            return Ok(res);
        }
        Err(MetadataError::Refused("TVDB answered 401".to_string()))
    }
}
