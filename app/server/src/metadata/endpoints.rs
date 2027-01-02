//! Bind metadata reads to a fixed service before adding the host's credential.

use crate::core::outbound::{OutRequest, OutResponse, Outbound, expect_ok};
use async_trait::async_trait;
use singularr_connector_metadata::{Connection, Endpoint, TMDB, tmdb::Tmdb};
use singularr_sdk::metadata::{MetadataError, ProviderSpec};
use std::sync::Arc;

pub(super) fn request(
    out: &Outbound,
    spec: &ProviderSpec,
    prefix: &str,
    path: &str,
) -> Result<OutRequest, MetadataError> {
    if !path.starts_with('/')
        || path.starts_with("//")
        || path.contains(['#', '\\'])
        || path.chars().any(char::is_control)
        || path
            .split('?')
            .next()
            .unwrap_or_default()
            .split('/')
            .any(|s| matches!(s, "." | "..") || s.contains('%'))
    {
        return Err(MetadataError::Unsupported("Invalid metadata path".into()));
    }
    let req = OutRequest::get(format!("https://{}{prefix}{path}", spec.host));
    out.admit_provider(&req, spec.id)?;
    Ok(req)
}

struct MovieDatabase {
    token: Option<String>,
    out: Outbound,
}

pub(super) fn tmdb(token: Option<String>, out: Outbound) -> Tmdb {
    (TMDB.connect)(Connection {
        configured: token.is_some(),
        endpoint: Arc::new(MovieDatabase { token, out }),
    })
}

#[async_trait]
impl Endpoint for MovieDatabase {
    async fn get(&self, path: &str) -> Result<OutResponse, MetadataError> {
        let token = self
            .token
            .as_deref()
            .ok_or_else(|| MetadataError::Unsupported("TMDB is not connected".to_string()))?;
        let req = request(&self.out, TMDB.spec, "/3", path)?;
        let url = req.url.clone();
        let res = self
            .out
            .send(
                req.header("Authorization", format!("Bearer {token}"))
                    .header("Accept", "application/json"),
            )
            .await?;
        match res.status {
            401 | 403 => {
                return Err(MetadataError::Refused(format!(
                    "TMDB answered {}",
                    res.status
                )));
            }
            404 => (),
            _ => expect_ok(&url, &res)?,
        }
        Ok(res)
    }
}
