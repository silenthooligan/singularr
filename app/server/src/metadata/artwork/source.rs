//! Artwork for a TMDB image chosen by the server from an eligible record.
//! Neither workspace nor Requests clients supply an origin, path or id.
use super::{Artwork, Budget, SOURCE_LIMIT, invalid, keep};
use crate::core::outbound::{OutRequest, Outbound, OutboundError, TMDB_IMAGE_HOST};
use std::io;
use std::path::Path;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Poster,
    Backdrop,
}

#[derive(Debug, PartialEq, Eq)]
pub struct Reference {
    kind: Kind,
    name: String,
}

impl Reference {
    /// Accept provider file names or their recorded HTTPS variants. A width
    /// in an earlier title record does not choose the fetch size.
    pub fn recorded(kind: Kind, value: &str) -> Option<Self> {
        let name = if let Some(path) = value.strip_prefix('/') {
            path
        } else {
            let path = value.strip_prefix(&format!("https://{TMDB_IMAGE_HOST}/t/p/"))?;
            let (size, name) = path.split_once('/')?;
            if !matches!(
                size,
                "original" | "w92" | "w154" | "w185" | "w300" | "w342" | "w500" | "w780" | "w1280"
            ) {
                return None;
            }
            name
        };
        let (stem, ext) = name.rsplit_once('.')?;
        if name.len() > 246
            || !stem.starts_with(|c: char| c.is_ascii_alphanumeric())
            || !stem
                .bytes()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'-' | b'_'))
            || !matches!(ext, "jpg" | "jpeg" | "png" | "webp")
        {
            return None;
        }
        Some(Self {
            kind,
            name: name.to_owned(),
        })
    }

    /// This key describes the provider image, never permission to read it.
    pub fn key(&self) -> String {
        let size = match self.kind {
            Kind::Poster => "w500",
            Kind::Backdrop => "w1280",
        };
        format!("https://{TMDB_IMAGE_HOST}/t/p/{size}/{}", self.name)
    }

    /// The address of the size a letter shows, whatever size was recorded.
    pub fn for_letter(&self) -> String {
        format!("https://{TMDB_IMAGE_HOST}/t/p/w342/{}", self.name)
    }

    /// One bounded read without the metadata API token. A missing image
    /// should leave the current page's normal plain fallback.
    pub async fn fetch(
        &self,
        out: &Outbound,
        data: &Path,
        budget: Budget,
    ) -> io::Result<Option<Artwork>> {
        // The transport releases its slot when it returns the bytes. Bound
        // the response buffers and blocking decoders together, even if the
        // owner leaves the page while an image is being written.
        static SLOTS: tokio::sync::Semaphore = tokio::sync::Semaphore::const_new(2);
        let permit = SLOTS.acquire().await.map_err(|_| invalid())?;
        let req = OutRequest::get(self.key()).header("Accept", "image/jpeg, image/png, image/webp");
        let response = out
            .send_limited(req, SOURCE_LIMIT)
            .await
            .map_err(|e| match e {
                OutboundError::TooLarge { .. } => io::Error::from(io::ErrorKind::FileTooLarge),
                _ => io::Error::other("Artwork provider unavailable"),
            })?;
        if response.status == 404 {
            return Ok(None);
        }
        if response.status != 200 {
            return Err(invalid());
        }
        let declared = response
            .header("content-type")
            .ok_or_else(invalid)?
            .to_owned();
        let data = data.to_owned();
        tokio::task::spawn_blocking(move || {
            let _permit = permit;
            keep(&data, &declared, &response.body, budget)
        })
        .await
        .map_err(|_| invalid())?
        .map(Some)
    }
}
