//! One deliberate owner start for an indexed video, after a destination check.
use super::*;
use crate::engines::access::PLACEMENT;
use crate::homemovies::facts::{self, CheckedSource};
use crate::processing::controller_acts::ENQUEUE;
use sha2::{Digest, Sha256};

pub(super) struct ReadyRecording {
    pub plan: Plan,
    pub root: Root,
    pub worker: String,
    pub apply: i64,
}

impl ReadyRecording {
    pub(super) async fn confirmation(
        &self,
        state: &AppState,
        saved: &flows::InForce,
        source: &CheckedSource,
        id: i64,
    ) -> Option<String> {
        let action = crate::processing::handback::recording_action(&self.plan)?;
        let access = &state.engines.access;
        access
            .refresh_actions(&state.pool, &self.worker)
            .await
            .ok()?;
        if !state.config.sync.enabled
            || !access.allows(&self.worker, ENQUEUE)
            || !access
                .refresh_named(&state.pool, PLACEMENT, action)
                .await
                .ok()?
        {
            return None;
        }
        let bytes = serde_json::to_vec(&(
            source.recording(id),
            &saved.flow.key,
            saved.version?,
            &self.worker,
            self.apply,
            &self.root,
            &self.plan,
        ))
        .ok()?;
        Some(hex::encode(Sha256::digest(bytes)))
    }
}

#[derive(Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct RecordingRequest {
    pub flow: String,
    /// The confirmation from the most recent destination check for this flow.
    pub confirmation: String,
}

fn changed() -> AppError {
    AppError::bad_request(
        "The recording, flow or permissions changed. Check the destination again.",
    )
}

/// Start one owner-approved recording. The saved flow supplies the worker and destination.
#[utoipa::path(post,path="/api/v1/home-movies/{id}/process",tag="home_movies",
    request_body=RecordingRequest,params(("id"=i64,Path,description="Recording id")),
    responses((status=202,body=ControllerRunView),(status=400,body=ProblemDoc),
    (status=401,body=ProblemDoc),(status=403,body=ProblemDoc),(status=404,body=ProblemDoc)))]
pub async fn process_recording(
    State(state): State<AppState>,
    Extension(caller): Extension<Caller>,
    ApiPath(id): ApiPath<i64>,
    ApiJson(body): ApiJson<RecordingRequest>,
) -> AppResult<(StatusCode, Json<ControllerRunView>)> {
    caller.owner_only("Processing a recording")?;
    let (_, facts, source) = facts::facts(&state.pool, &state.config, id).await?;
    let path = source.path();
    let path = path.to_str().ok_or_else(changed)?;
    let current = installed(&state).await?;
    let saved = current
        .flows
        .iter()
        .find(|s| s.flow.key == body.flow)
        .ok_or_else(changed)?;
    let flow = &saved.flow;
    if current.source_unread
        || flow.managers.as_ref().is_some_and(|ids| !ids.is_empty())
        || (!flow.applies.is_empty() && flow.applies.matches(&facts.file_facts()).is_none())
    {
        return Err(changed());
    }
    let ready = recording_placement(&state, &current, saved, &facts, path)
        .await?
        .map_err(|_| changed())?;
    if ready
        .confirmation(&state, saved, &source, id)
        .await
        .as_ref()
        != Some(&body.confirmation)
    {
        return Err(changed());
    }
    let (print, content) = source.contents().await?;
    source.recheck(&state.pool, &state.config, id).await?;
    // Reading the file can take minutes. Recheck the applied version, paths,
    // permissions and the file before claiming this source.
    let latest = recording_placement(&state, &current, saved, &facts, path)
        .await?
        .map_err(|_| changed())?;
    if latest
        .confirmation(&state, saved, &source, id)
        .await
        .as_ref()
        != Some(&body.confirmation)
    {
        return Err(changed());
    }
    source.recheck(&state.pool, &state.config, id).await?;
    let recording = source.recording(id);
    let actor = caller.actor();
    let hash = flow.steps_hash();
    let chosen = json!({});
    let ask = Ask {
        service: &latest.worker,
        flow_key: &flow.key,
        flow_name: &flow.name,
        flow_version: saved.version.ok_or_else(changed)?,
        steps_hash: &hash,
        class: runs::HAND,
        trial: None,
        plan: &latest.plan,
        chosen: &chosen,
        source_path: path,
        source_size: recording.size(),
        planned_print: Some(&print),
        root: &latest.root,
        title_id: None,
        season: None,
        episode: None,
        manager: None,
        original_language: None,
        actor: &actor,
    };
    let mut tx = state.journal.begin(&state.pool).await?;
    let Started::Queued(run) = runs::queue_source(
        &mut tx,
        &state.pool,
        &ask,
        Some(content),
        Some((&recording, latest.apply)),
    )
    .await?
    else {
        return Err(changed());
    };
    tx.commit().await?;
    Ok((StatusCode::ACCEPTED, Json(ControllerRunView::of(&run))))
}
