//! TVmaze redirects are returned to the provider as data. The next call stays at TVmaze.

use super::MetadataError;
use super::endpoints::request;
use crate::core::outbound::{OutResponse, Outbound, expect_ok};
use async_trait::async_trait;
use singularr_connector_metadata::{Connection, Endpoint, TVMAZE, tvmaze::Tvmaze};
use std::sync::Arc;

struct Reader(Outbound);

pub(super) fn connect(out: Outbound) -> Tvmaze {
    (TVMAZE.connect)(Connection {
        configured: true,
        endpoint: Arc::new(Reader(out)),
    })
}

#[async_trait]
impl Endpoint for Reader {
    async fn get(&self, path: &str) -> Result<OutResponse, MetadataError> {
        let req = request(&self.0, TVMAZE.spec, "", path)?;
        let url = req.url.clone();
        let res = self.0.send(req).await?;
        match res.status {
            301 | 302 | 307 | 308 if path.starts_with("/lookup/shows?") => (),
            404 => (),
            _ => expect_ok(&url, &res)?,
        }
        Ok(res)
    }
}
