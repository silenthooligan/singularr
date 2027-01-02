//! Compare a recorded catalog addition with one manager's bounded history.
//! Never use a match to authorize a hold or to identify the bytes on disk.
use super::{AppResult, Source, unavailable};
use crate::api::state::AppState;
use crate::catalog::model::TitleKind;
use crate::core::error::AppError;
use crate::engines::HistoryEntry;

#[derive(Debug, PartialEq, Eq, serde::Serialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub(crate) enum MovieHistory {
    MissingFacts,
    NoImport,
    Ambiguous,
    ImportOnly,
    RelatedGrab,
}

fn compare(source: &Source, entries: &[HistoryEntry]) -> MovieHistory {
    use MovieHistory::*;
    let Some(added) = source.added else {
        return MissingFacts;
    };
    let folder = source.folder.trim_end_matches('/');
    if added > source.at
        || !folder.starts_with('/')
        || source.relative_path.is_empty()
        || source.relative_path.starts_with('/')
        || source.engine_title_id <= 0
        || source.engine_file_id <= 0
        || folder[1..]
            .split('/')
            .chain(source.relative_path.split('/'))
            .any(|part| matches!(part, "" | "." | ".."))
    {
        return MissingFacts;
    }
    let path = format!("{folder}/{}", source.relative_path);
    let movie = Some(source.engine_title_id);
    let candidate = |e: &HistoryEntry| {
        e.event == "downloadFolderImported"
            && e.engine_title_id == movie
            && e.imported_path.as_deref() == Some(&path)
            && e.at.timestamp() == added.timestamp()
            && e.at <= source.at
            && e.size == Some(source.size_bytes)
    };
    let mut imports = entries.iter().enumerate().filter(|(_, e)| candidate(e));
    let Some((selected, import)) = imports.next() else {
        return NoImport;
    };
    if import.id <= 0
        || imports.next().is_some()
        || entries.iter().enumerate().any(|(i, e)| {
            i != selected
                && (e.id == import.id
                    || (e.at >= import.at
                        && ((e.engine_title_id == movie
                            && matches!(
                                e.event.as_str(),
                                "movieFileDeleted"
                                    | "movieFileRenamed"
                                    | "downloadFolderImported"
                                    | "movieFolderImported"
                            ))
                            || e.imported_path.as_deref() == Some(&path))))
        })
    {
        return Ambiguous;
    }
    let Some(download) = import
        .download_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    else {
        return ImportOnly;
    };
    let mut grab = false;
    for (i, e) in entries.iter().enumerate() {
        if i == selected
            || !e
                .download_id
                .as_deref()
                .is_some_and(|id| id.trim().eq_ignore_ascii_case(download))
        {
            continue;
        }
        if e.engine_title_id != movie
            || matches!(
                e.event.as_str(),
                "downloadFailed" | "downloadFolderImported" | "movieFolderImported"
            )
        {
            return Ambiguous;
        }
        if e.event == "grabbed" {
            if grab
                || e.id <= 0
                || e.id >= import.id
                || e.at >= import.at
                || entries
                    .iter()
                    .enumerate()
                    .any(|(other, r)| other != i && r.id == e.id)
            {
                return Ambiguous;
            }
            grab = true;
        }
    }
    if grab { RelatedGrab } else { ImportOnly }
}

pub(crate) async fn check(state: &AppState, id: i64) -> AppResult<MovieHistory> {
    let item = super::source(state, id).await?;
    let engine = state
        .engines
        .arr(&item.engine)
        .filter(|arr| {
            let info = arr.engine();
            info.id == item.engine && info.library == item.library && info.kind == TitleKind::Movie
        })
        .ok_or_else(unavailable)?;
    if item.added.is_none() {
        return Ok(MovieHistory::MissingFacts);
    }
    let events = engine
        .movie_import_history(500)
        .await
        .ok()
        .flatten()
        .ok_or_else(|| AppError::Upstream("Could not read movie history.".to_owned()))?;
    if super::source(state, id).await? != item {
        return Err(unavailable());
    }
    Ok(compare(&item, &events))
}

#[cfg(test)]
mod tests {
    use super::*;
    use MovieHistory::*;
    use chrono::{Duration, TimeZone, Utc};

    fn fixture() -> (Source, HistoryEntry, HistoryEntry) {
        let added = Utc.with_ymd_and_hms(2026, 11, 1, 9, 45, 0).unwrap();
        let source = Source {
            at: added + Duration::minutes(5),
            added: Some(added),
            engine: "movies".into(),
            library: "cinema".into(),
            folder: "/films/Pier/".into(),
            relative_path: "Pier.mkv".into(),
            size_bytes: 1234,
            engine_title_id: 99,
            engine_file_id: 18,
            marker: String::new(),
        };
        let import = HistoryEntry {
            id: 10,
            event: "downloadFolderImported".into(),
            engine_title_id: Some(99),
            download_id: Some("one".into()),
            size: Some(1234),
            at: added,
            imported_path: Some("/films/Pier/Pier.mkv".into()),
            episode: None,
            release_guid: None,
            source_title: None,
            quality: None,
            group: None,
            indexer: None,
            reason: None,
            file_id: None,
            source_file: None,
        };
        let grab = HistoryEntry {
            id: 9,
            event: "grabbed".into(),
            at: added - Duration::minutes(7),
            imported_path: None,
            ..import.clone()
        };
        (source, import, grab)
    }

    #[test]
    fn an_import_needs_the_movie_path_size_and_addition_time() {
        let (mut source, import, grab) = fixture();
        assert_eq!(
            compare(&source, &[grab.clone(), import.clone()]),
            RelatedGrab
        );
        for other in [
            HistoryEntry {
                engine_title_id: Some(1),
                ..import.clone()
            },
            HistoryEntry {
                imported_path: Some("/films/Other/Pier.mkv".into()),
                ..import.clone()
            },
            HistoryEntry {
                size: Some(1233),
                ..import.clone()
            },
            HistoryEntry {
                size: None,
                ..import.clone()
            },
            HistoryEntry {
                at: import.at - Duration::seconds(1),
                ..import.clone()
            },
        ] {
            assert_eq!(compare(&source, &[other, grab.clone()]), NoImport);
        }
        let both = [import, grab];
        source.relative_path = "../Pier.mkv".into();
        assert_eq!(compare(&source, &both), MissingFacts);
        source.relative_path = "Pier.mkv".into();
        source.added = None;
        assert_eq!(compare(&source, &both), MissingFacts);
    }

    #[test]
    fn repeated_grab_ids_and_mixed_case_conflicts_are_ambiguous() {
        let (source, import, grab) = fixture();
        for extra in [
            HistoryEntry {
                download_id: Some("else".into()),
                ..grab.clone()
            },
            HistoryEntry {
                id: 8,
                download_id: Some("ONE".into()),
                ..grab.clone()
            },
            HistoryEntry {
                id: 11,
                download_id: Some("One".into()),
                event: "downloadFailed".into(),
                ..grab.clone()
            },
        ] {
            assert_eq!(
                compare(&source, &[import.clone(), grab.clone(), extra]),
                Ambiguous
            );
        }
    }
    #[test]
    fn one_grab_of_the_same_download_ignores_case_and_outer_spaces() {
        let (source, import, mut grab) = fixture();
        grab.download_id = Some(" oNe ".into());
        assert_eq!(compare(&source, &[grab, import]), RelatedGrab);
    }
    #[test]
    fn do_not_pick_a_grab_when_the_history_disagrees() {
        let (source, import, grab) = fixture();
        assert_eq!(compare(&source, std::slice::from_ref(&import)), ImportOnly);
        assert_eq!(
            compare(
                &source,
                &[
                    HistoryEntry {
                        download_id: None,
                        ..import.clone()
                    },
                    grab.clone()
                ]
            ),
            ImportOnly
        );
        assert_eq!(
            compare(
                &source,
                &[
                    import.clone(),
                    HistoryEntry {
                        download_id: Some("else".into()),
                        ..grab.clone()
                    }
                ]
            ),
            ImportOnly
        );
        for extra in [
            import.clone(),
            grab.clone(),
            HistoryEntry {
                id: 8,
                engine_title_id: Some(3),
                ..grab.clone()
            },
            HistoryEntry {
                id: 11,
                event: "downloadFailed".into(),
                ..grab.clone()
            },
            HistoryEntry {
                id: 12,
                event: "movieFileDeleted".into(),
                at: import.at + Duration::seconds(2),
                download_id: None,
                ..grab.clone()
            },
        ] {
            assert_eq!(
                compare(&source, &[extra, import.clone(), grab.clone()]),
                Ambiguous
            );
        }
        let late = HistoryEntry {
            at: import.at + Duration::seconds(2),
            ..grab
        };
        assert_eq!(compare(&source, &[import, late]), Ambiguous);
    }
}
