//! Compare persisted run measurements with the most recent matching library scan.
//! No paths supplied by a caller and no manager or worker reads.

use super::{Run, catalog_store, file_name, runs, store};
use serde::Serialize;
use serde_json::Value;
use utoipa::ToSchema;

#[derive(Debug, Clone, PartialEq, Serialize, ToSchema)]
pub struct TrialComparison {
    pub source: TrialFile,
    pub current: TrialFile,
    pub output: TrialFile,
    /// Recorded at verification time. The retained file is never opened from this route.
    pub verified: bool,
    pub reason: String,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, ToSchema)]
pub struct TrialFile {
    pub name: Option<String>,
    pub bytes: Option<i64>,
    pub seconds: Option<f64>,
    pub streams: Vec<String>,
    pub note: Option<String>,
}

fn measured(path: Option<&str>, bytes: Option<i64>, duration: &Value, tracks: &Value) -> TrialFile {
    let seconds = duration.as_f64().filter(|n| *n > 0.0);
    let streams: Vec<_> = tracks
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|track| {
            let kind = match track["kind"].as_str()? {
                "video" => "Video",
                "audio" => "Audio",
                _ => return None,
            };
            Some(match track["language"].as_str() {
                Some(lang) => format!("{kind} {lang}"),
                None => kind.to_string(),
            })
        })
        .collect();
    let note =
        (seconds.is_none() || streams.is_empty()).then(|| "Measurements unavailable.".into());
    TrialFile {
        name: path.map(|p| file_name(p).to_string()),
        bytes,
        seconds,
        streams,
        note,
    }
}

fn runtime(info: &Value) -> Option<f64> {
    let fields: Vec<_> = info["runTime"].as_str()?.trim().split(':').collect();
    let [hours, minutes, seconds] = fields.as_slice() else {
        return None;
    };
    let hours = hours.parse::<u32>().ok()?;
    let minutes = minutes.parse::<u32>().ok()?;
    let seconds = seconds.parse::<f64>().ok()?;
    let total = f64::from(hours) * 3600.0 + f64::from(minutes) * 60.0 + seconds;
    (minutes < 60 && (0.0..60.0).contains(&seconds) && total > 0.0).then_some(total)
}

async fn current(pool: &sqlx::PgPool, run: &Run, frame: &Value) -> Result<TrialFile, sqlx::Error> {
    let missing = |note: &str| TrialFile {
        note: Some(note.into()),
        ..TrialFile::default()
    };
    let (Some(title), Ok(source)) = (
        run.title_id,
        serde_json::from_value::<catalog_store::TrialSource>(frame["trial_source"].clone()),
    ) else {
        return Ok(missing("No saved library match."));
    };
    let rows = source.current(pool, title).await?;
    let [copy] = rows.as_slice() else {
        return Ok(missing(if rows.is_empty() {
            "No matching file in the latest library scan."
        } else {
            "Several files match this title and edition."
        }));
    };
    let info = copy.media_info.as_ref().unwrap_or(&Value::Null);
    let seconds = runtime(info);
    let streams: Vec<_> = [("Video", "videoCodec"), ("Audio", "audioCodec")]
        .into_iter()
        .filter_map(|(label, key)| {
            let codec = info[key].as_str()?.trim();
            (!codec.is_empty()).then(|| format!("{label} {codec}"))
        })
        .collect();
    let note = if seconds.is_none() || streams.len() < 2 {
        "The latest scan has incomplete media details."
    } else {
        "Codecs from the latest library scan."
    };
    Ok(TrialFile {
        name: Some(file_name(&copy.relative_path).to_string()),
        bytes: Some(copy.size_bytes),
        seconds,
        streams,
        note: Some(note.into()),
    })
}

pub(super) async fn compare(
    pool: &sqlx::PgPool,
    run: &Run,
    papers: Option<&store::RunPapers>,
) -> Result<TrialComparison, sqlx::Error> {
    let plan = papers.and_then(|p| p.plan.as_ref()).unwrap_or(&Value::Null);
    let frame = &plan[runs::FRAME];
    let source = measured(
        run.source_path.as_deref(),
        run.source_size,
        &frame["source_video_seconds"],
        &frame["source_tracks"],
    );
    let current = current(pool, run, frame).await?;
    let result = papers
        .and_then(|p| p.result.as_ref())
        .unwrap_or(&Value::Null);
    let evidence = papers
        .and_then(|p| p.handback.as_ref())
        .map(|hb| &hb["verified"])
        .unwrap_or(&Value::Null);
    let checked = run.state == crate::processing::model::CHECKED;
    let saved = checked
        && result["ok"] == true
        && evidence["content"]["bytes"] == evidence["bytes"]
        && evidence["content"]["sha256"]
            .as_str()
            .is_some_and(|digest| {
                digest.len() == 64 && digest.bytes().all(|b| b.is_ascii_hexdigit())
            })
        && evidence["file"]["size"] == evidence["bytes"]
        && result["output"]["size"] == evidence["bytes"]
        && evidence["file"] == result["output"]["version"]["file"]
        && result["output"]["path"].as_str().is_some()
        && result["output"]["path"].as_str() == run.output_path.as_deref()
        && evidence["bytes"]
            .as_i64()
            .is_some_and(|n| n > 0 && Some(n) == run.output_size);
    let proof = if saved { evidence } else { &Value::Null };
    let output = measured(
        run.output_path.as_deref(),
        run.output_size,
        &proof["video_seconds"],
        &proof["tracks"],
    );
    let verified =
        saved && output.seconds.is_some() && output.streams.iter().any(|s| s.starts_with("Video"));
    let reason = if verified && run.files_unwanted_at.is_some() {
        "Verification passed. The files of the trial were removed."
    } else if verified {
        "Verification passed. The output stays in the run folder."
    } else if checked {
        "Verification evidence is missing or incomplete."
    } else if run.state == crate::processing::model::FAILED {
        run.detail
            .as_deref()
            .unwrap_or("The trial failed before verification finished.")
    } else if run.is_open() {
        "Waiting for verification. The library file stays in place."
    } else {
        "The trial ended without a verified output."
    };
    Ok(TrialComparison {
        source,
        current,
        output,
        verified,
        reason: reason.to_string(),
    })
}
