use super::{DownloadEvidence, MappingAssessment, StorageObservation, StoragePurpose};
use std::collections::BTreeMap;
use std::net::IpAddr;

/// Normalize a deployment hostname for correlation. Loopback, wildcard and link-local
/// addresses refer to the reporting process's own network namespace.
pub fn download_host(host: &str) -> Option<String> {
    let host = host.strip_suffix('.').unwrap_or(host);
    let unbracketed = host.strip_prefix('[').and_then(|s| s.strip_suffix(']'));
    if let Ok(ip) = unbracketed.unwrap_or(host).parse::<IpAddr>() {
        let ip = ip.to_canonical();
        let local = match ip {
            IpAddr::V4(ip) => ip.is_link_local(),
            IpAddr::V6(ip) => ip.is_unicast_link_local(),
        };
        return (!local && !ip.is_loopback() && !ip.is_unspecified()).then(|| ip.to_string());
    }
    let valid = host.len() <= 253
        && host.split('.').all(|part| {
            !part.is_empty()
                && part.len() <= 63
                && part
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'))
        });
    let key = host.to_ascii_lowercase();
    (valid && key != "localhost" && !key.ends_with(".localhost")).then_some(key)
}

#[derive(PartialEq, Eq)]
enum Syntax {
    Posix,
    Drive,
    Unc,
}

struct RemotePath<'a> {
    syntax: Syntax,
    parts: Vec<&'a str>,
}

impl<'a> RemotePath<'a> {
    // Parse the remote namespace, regardless of the OS that runs Singularr. Dot segments
    // can traverse symlinks, so evidence containing them stays unresolved.
    fn parse(path: &'a str) -> Option<Self> {
        if path.len() > 4096 || path.contains("://") || path.chars().any(char::is_control) {
            return None;
        }
        let bytes = path.as_bytes();
        let (syntax, parts): (_, Vec<_>) =
            if let Some(rest) = path.strip_prefix(r"\\").or_else(|| path.strip_prefix("//")) {
                let parts: Vec<_> = rest.split(['/', '\\']).filter(|p| !p.is_empty()).collect();
                if parts.len() < 2
                    || parts[0].contains(['@', '?', ':'])
                    || rest.starts_with(['/', '\\'])
                {
                    return None;
                }
                (Syntax::Unc, parts)
            } else if bytes.len() >= 3
                && bytes[0].is_ascii_alphabetic()
                && bytes[1] == b':'
                && matches!(bytes[2], b'/' | b'\\')
            {
                (
                    Syntax::Drive,
                    path.split(['/', '\\']).filter(|p| !p.is_empty()).collect(),
                )
            } else if path.starts_with('/') {
                (
                    Syntax::Posix,
                    path.split('/').filter(|p| !p.is_empty()).collect(),
                )
            } else {
                return None;
            };
        if parts.iter().any(|p| matches!(*p, "." | "..")) {
            return None;
        }
        Some(Self { syntax, parts })
    }

    fn covers(&self, path: &Self) -> bool {
        self.parts.len() <= path.parts.len()
            && self.parts.iter().zip(&path.parts).all(|(a, b)| {
                if self.syntax == Syntax::Posix {
                    a == b
                } else {
                    a.eq_ignore_ascii_case(b)
                }
            })
    }
}

type Advice = (MappingAssessment, String, &'static str);

fn mapping_advice(
    clients: &BTreeMap<String, Option<&StorageObservation>>,
    host: &str,
    prefix: &str,
) -> Advice {
    let Some(client) = download_host(host).and_then(|key| clients.get(&key)) else {
        return (
            MappingAssessment::UnresolvedClient,
            "This rule could not be linked to a configured download client.".into(),
            "Compare the download host in this manager's rule with the configured client address.",
        );
    };
    let Some(client) = client else {
        return (
            MappingAssessment::AmbiguousClient,
            "The download host has multiple possible client folders.".into(),
            "Check which client and completed folder this manager uses for a specific job.",
        );
    };
    let id = &client.observer;
    let completed = client.path.as_deref().and_then(RemotePath::parse);
    let Some((prefix, completed)) = RemotePath::parse(prefix)
        .zip(completed)
        .filter(|(a, b)| a.syntax == b.syntax)
    else {
        return (
            MappingAssessment::UncomparablePath,
            format!(
                "The remote prefix could not be compared with the completed folder reported by {id}."
            ),
            "Check the client's completed folder and the remote prefix in the manager.",
        );
    };
    if prefix.covers(&completed) {
        (
            MappingAssessment::CoversDefault,
            format!("The remote prefix covers the default download folder reported by {id}."),
            "Check that the manager can read a completed file through its mapped folder.",
        )
    } else if completed.covers(&prefix) {
        (
            MappingAssessment::Subfolder,
            format!(
                "This rule covers a subfolder of the default download folder reported by {id}."
            ),
            "Check whether the completed job uses that subfolder.",
        )
    } else {
        (
            MappingAssessment::Disjoint,
            format!(
                "The remote prefix does not cover the default download folder reported by {id}."
            ),
            "Check the job's completed folder, this manager's other path mappings and its volume mounts.",
        )
    }
}

/// Collect every configured client first, even clients that could not report a folder. A
/// second service on the same host must prevent attribution even when it was offline.
pub(super) fn check(rows: &[StorageObservation]) -> Vec<Option<Advice>> {
    let mut clients = BTreeMap::new();
    for row in rows
        .iter()
        .filter(|r| r.purpose == StoragePurpose::Downloads)
    {
        if let Some(DownloadEvidence::Client { host }) = &row.download_evidence
            && let Some(key) = download_host(host)
        {
            clients
                .entry(key)
                .and_modify(|found: &mut Option<&StorageObservation>| {
                    if found.is_some_and(|r| r.observer != row.observer || r.path != row.path) {
                        *found = None;
                    }
                })
                .or_insert(Some(row));
        }
    }
    rows.iter()
        .map(|row| match &row.download_evidence {
            Some(DownloadEvidence::Mapping {
                host,
                remote_prefix,
            }) if row.purpose == StoragePurpose::Downloads => {
                Some(mapping_advice(&clients, host, remote_prefix))
            }
            _ => None,
        })
        .collect()
}
