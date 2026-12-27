//! Download client registrations. The host keeps credentials, sessions and the
//! checked transport. Endpoint methods expose only the protocol of that client.

#![forbid(unsafe_code)]

pub mod deluge;
mod manifests;
pub mod nzbget;
pub mod qbit;
pub mod sabnzbd;
pub mod transmission;

use chrono::{DateTime, TimeDelta, Utc};
use singularr_sdk::http::Calls;
use singularr_sdk::kinds::{ClientDownload, DownloadClient};
use singularr_sdk::manifest::Manifest;
use std::cmp::Reverse;
use std::sync::Arc;

/// How far back a usenet client's history is read, in days. A job that finished earlier is past
/// the window.
pub const HISTORY_DAYS: i64 = 7;

/// The jobs of a usenet client's history that its window holds, and the window's edge.
///
/// A job still being worked on (no completion time) is kept. Of the finished jobs, those that
/// completed in the last [`HISTORY_DAYS`] days are kept, newest first and at most `limit`. The
/// edge is the start of the window. When the client's answer held only part of its history
/// (`cut`) or `limit` left jobs out, the edge is the oldest finished job kept, if that is later.
pub fn history_window(
    jobs: Vec<ClientDownload>,
    now: DateTime<Utc>,
    limit: usize,
    cut: bool,
) -> (Vec<ClientDownload>, DateTime<Utc>) {
    let start = now - TimeDelta::days(HISTORY_DAYS);
    let (mut finished, mut kept): (Vec<ClientDownload>, Vec<ClientDownload>) =
        jobs.into_iter().partition(|j| j.completed_at.is_some());
    finished.retain(|j| j.completed_at.is_some_and(|t| t >= start));
    finished.sort_by_key(|j| Reverse(j.completed_at));
    let cut = cut || finished.len() > limit;
    finished.truncate(limit);
    let edge = match finished.last().and_then(|j| j.completed_at) {
        Some(oldest) if cut => oldest.max(start),
        _ => start,
    };
    kept.extend(finished);
    (kept, edge)
}

/// The host supplies only the selected protocol's endpoint.
pub trait Endpoints {
    fn qbit(&self) -> Option<Arc<dyn qbit::Endpoint>>;
    fn transmission(&self) -> Option<Arc<dyn transmission::Endpoint>>;
    fn deluge(&self) -> Option<Arc<dyn deluge::Endpoint>>;
    fn sabnzbd(&self) -> Option<Arc<dyn sabnzbd::Endpoint>>;
    fn nzbget(&self) -> Option<Arc<dyn nzbget::Endpoint>>;
}

pub struct Registration {
    pub manifest: &'static Manifest,
    pub calls: fn() -> Calls,
    pub connect: fn(String, &dyn Endpoints) -> Option<Arc<dyn DownloadClient>>,
}

pub const QBITTORRENT: Registration = Registration {
    manifest: &manifests::QBITTORRENT,
    calls: qbit::calls,
    connect: |id, endpoints| Some(Arc::new(qbit::Qbit::new(id, endpoints.qbit()?))),
};

pub const TRANSMISSION: Registration = Registration {
    manifest: &manifests::TRANSMISSION,
    calls: transmission::calls,
    connect: |id, endpoints| {
        Some(Arc::new(transmission::Transmission::new(
            id,
            endpoints.transmission()?,
        )))
    },
};

pub const DELUGE: Registration = Registration {
    manifest: &manifests::DELUGE,
    calls: deluge::calls,
    connect: |id, endpoints| Some(Arc::new(deluge::Deluge::new(id, endpoints.deluge()?))),
};

pub const SABNZBD: Registration = Registration {
    manifest: &manifests::SABNZBD,
    calls: sabnzbd::calls,
    connect: |id, endpoints| Some(Arc::new(sabnzbd::Sabnzbd::new(id, endpoints.sabnzbd()?))),
};

pub const NZBGET: Registration = Registration {
    manifest: &manifests::NZBGET,
    calls: nzbget::calls,
    connect: |id, endpoints| Some(Arc::new(nzbget::Nzbget::new(id, endpoints.nzbget()?))),
};

pub const ALL: &[Registration] = &[QBITTORRENT, TRANSMISSION, DELUGE, SABNZBD, NZBGET];
