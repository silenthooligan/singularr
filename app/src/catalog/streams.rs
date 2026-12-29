//! What a file's streams say: the bit depth, the dynamic range, the audio layout and the languages.
//! Plex's listings leave them out. A pass reads them from the items themselves, a batch at a time,
//! and keeps them, so that the next pass asks only for the files that are new or changed.

use super::server_files::SectionFiles;
use crate::engines::MediaServer;
use singularr_sdk::kinds::{FileStreams, STREAM_ITEMS, ServerFile};
use sqlx::types::Json;
use sqlx::{PgConnection, PgPool};
use std::collections::{HashMap, HashSet};
use std::time::Duration;
use tokio::time::Instant;

/// How many batches are read at a time, and how long a pass starts new ones. The rest wait for the
/// next pass.
const AT_ONCE: usize = 3;
const READING: Duration = Duration::from_secs(120);

/// A file's streams as this pass read them, and the file they were read of.
#[derive(Debug, Clone, PartialEq)]
pub struct Read {
    part: i64,
    size: Option<i64>,
    changed: Option<i64>,
    streams: FileStreams,
}

fn changed(f: &ServerFile) -> Option<i64> {
    f.streams_at.as_ref().and_then(|at| at.changed)
}

/// Complete the files whose listing left out their streams: from what an earlier pass kept, else
/// from the server. A server that does not answer costs these facts only.
pub async fn complete(
    pool: &PgPool,
    server: &dyn MediaServer,
    sections: &mut [SectionFiles],
) -> Result<Vec<Read>, sqlx::Error> {
    let mut files: Vec<&mut ServerFile> = sections
        .iter_mut()
        .filter_map(|s| s.files.as_mut())
        .flatten()
        .filter(|f| f.streams_at.is_some())
        .collect();
    if files.is_empty() {
        return Ok(Vec::new());
    }
    let kept: HashMap<i64, (Option<i64>, Option<i64>, FileStreams)> =
        sqlx::query_as::<_, (i64, Option<i64>, Option<i64>, Json<FileStreams>)>(
            "SELECT part, size, changed, streams FROM server_file_streams WHERE server = $1",
        )
        .bind(server.id())
        .fetch_all(pool)
        .await?
        .into_iter()
        .map(|(part, size, changed, Json(streams))| (part, (size, changed, streams)))
        .collect();
    let mut keys: Vec<String> = Vec::new();
    let mut asked: HashSet<String> = HashSet::new();
    for f in &mut files {
        let known = kept.get(&f.id).filter(|(size, _, _)| *size == f.size);
        if let Some((_, _, streams)) = known {
            f.read_streams(streams);
        }
        if known.is_none_or(|(_, at, _)| *at != changed(f))
            && let Some(at) = &f.streams_at
            && asked.insert(at.key.clone())
        {
            keys.push(at.key.clone());
        }
    }
    let until = Instant::now() + READING;
    let mut got: HashMap<i64, FileStreams> = HashMap::new();
    'reads: for group in keys.chunks(STREAM_ITEMS * AT_ONCE) {
        if Instant::now() >= until {
            break;
        }
        let mut asked = Vec::with_capacity(AT_ONCE);
        for batch in group.chunks(STREAM_ITEMS) {
            asked.push(server.file_streams(batch));
        }
        for read in futures::future::join_all(asked).await {
            match read {
                Ok(streams) => got.extend(streams),
                Err(e) => {
                    tracing::warn!(server = server.id(), error = %e, "the files' streams could not be read");
                    break 'reads;
                }
            }
        }
    }
    let mut out = Vec::new();
    for f in files {
        if let Some(streams) = got.remove(&f.id) {
            f.read_streams(&streams);
            out.push(Read {
                part: f.id,
                size: f.size,
                changed: changed(f),
                streams,
            });
        }
    }
    Ok(out)
}

/// The files of the sections, once every one of them was read.
pub fn listed(sections: &[SectionFiles]) -> Option<Vec<i64>> {
    let mut out = Vec::new();
    for s in sections {
        out.extend(s.files.as_ref()?.iter().map(|f| f.id));
    }
    Some(out)
}

/// Keep what the pass read, and forget the files the server lists no more.
pub async fn keep(
    conn: &mut PgConnection,
    server: &str,
    listed: Option<&[i64]>,
    read: &[Read],
) -> Result<(), sqlx::Error> {
    if let Some(listed) = listed {
        sqlx::query("DELETE FROM server_file_streams WHERE server = $1 AND NOT (part = ANY($2))")
            .bind(server)
            .bind(listed)
            .execute(&mut *conn)
            .await?;
    }
    for some in read.chunks(1000) {
        sqlx::query(
            "INSERT INTO server_file_streams (server, part, size, changed, streams)
             SELECT $1, * FROM unnest($2::bigint[], $3::bigint[], $4::bigint[], $5::jsonb[])
             ON CONFLICT (server, part) DO UPDATE SET size = excluded.size,
                changed = excluded.changed, streams = excluded.streams, read_at = now()",
        )
        .bind(server)
        .bind(some.iter().map(|r| r.part).collect::<Vec<_>>())
        .bind(some.iter().map(|r| r.size).collect::<Vec<_>>())
        .bind(some.iter().map(|r| r.changed).collect::<Vec<_>>())
        .bind(
            some.iter()
                .map(|r| Json(r.streams.clone()))
                .collect::<Vec<_>>(),
        )
        .execute(&mut *conn)
        .await?;
    }
    Ok(())
}
