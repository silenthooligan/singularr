use super::{ReportedFolder, StorageObservation, StoragePurpose, row};
use std::future::Future;

fn unavailable(observer: &str) -> StorageObservation {
    row(
        observer,
        "Plex libraries",
        StoragePurpose::Optional,
        ReportedFolder::default(),
        "The current Plex connection could not be verified. Refresh after the connection update finishes.",
    )
}

/// Test immediately before the queued read gets to use a Plex adapter.
pub(super) async fn read<F: Future<Output = bool>>(
    id: &str,
    current: &impl Fn() -> F,
    sections: impl Future<Output = Vec<StorageObservation>>,
) -> Vec<StorageObservation> {
    if current().await {
        sections.await
    } else {
        vec![unavailable(id)]
    }
}

/// A replica may save a different server while Plex or another connector is answering.
/// Drop all observations about the retired server, including its name and folder count.
pub(super) fn discard<'a>(
    rows: &mut Vec<StorageObservation>,
    plex_ids: impl Iterator<Item = &'a str>,
) {
    let plex_ids: std::collections::HashSet<_> = plex_ids.collect();
    rows.retain(|r| {
        r.purpose != StoragePurpose::Optional || !plex_ids.contains(r.observer.as_str())
    });
    rows.push(unavailable("Plex"));
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core::storage::{StorageStatus, assess};

    #[tokio::test]
    async fn a_stale_or_unverifiable_generation_skips_the_queued_plex_read() {
        let rows = read("old", &|| std::future::ready(false), async {
            panic!("A retired Plex adapter was called")
        })
        .await;
        assert_eq!(rows.len(), 1);
        assert!(rows[0].path.is_none());
        let current = read("live", &|| std::future::ready(true), async {
            vec![row(
                "live",
                "Movies",
                StoragePurpose::Optional,
                ReportedFolder {
                    path: Some("/films".into()),
                    ..Default::default()
                },
                "Plex section",
            )]
        })
        .await;
        assert_eq!(current[0].path.as_deref(), Some("/films"));
    }

    #[test]
    fn rotation_during_reads_only_discards_plex_and_returns_one_actionable_unknown() {
        let observation = |id, purpose, path: &str| {
            row(
                id,
                "Movies",
                purpose,
                ReportedFolder {
                    path: Some(path.into()),
                    accessible: Some(true),
                    available_bytes: Some(100),
                },
                "Observed folder",
            )
        };
        let old = observation("old", StoragePurpose::Optional, "/previous-server");
        let other = observation("manager", StoragePurpose::Library, "/manager");
        let workspace = observation("Singularr", StoragePurpose::Library, "/native");
        let mut connected = vec![old.clone(), old, other];
        discard(&mut connected, ["old"].into_iter());
        let report = assess("connected".into(), None, vec![workspace], connected);
        let plex = report
            .rows
            .iter()
            .find(|r| r.observation.observer == "Plex")
            .unwrap();
        assert_eq!(plex.status, StorageStatus::Unknown);
        assert!(plex.next_action.is_some() && plex.observation.detail.contains("Refresh"));
        assert_eq!(
            (
                plex.observation.path.as_ref(),
                plex.observation.visible,
                plex.observation.writable,
                plex.observation.available_bytes
            ),
            (None, None, None, None)
        );
        let json = serde_json::to_string(&report).unwrap();
        assert!(!json.contains("previous-server") && !json.contains("\"old\""));
        assert!(json.contains("/manager") && json.contains("/native"));
    }
}
