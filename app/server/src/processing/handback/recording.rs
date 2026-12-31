//! A plain recording is authorized by its own placement action. It has no
//! manager. Neither a download grant nor a missing manager selects this path.
use super::*;
use crate::engines::access::{EXPORT_RECORDING, PLACEMENT, REPLACE_RECORDING};
use crate::homemovies::facts::Recording;
use singularr_platform::placement::{Content, Destination, Placement};

pub(crate) fn recording_action(plan: &Plan) -> Option<&'static str> {
    if !plan.output.after.is_empty() || runs::placement_plan_issue(plan).is_some() {
        return None;
    }
    match plan.output.to {
        To::InPlace => Some(REPLACE_RECORDING),
        To::Folder if plan.output.remove_source != Some(true) => Some(EXPORT_RECORDING),
        _ => None,
    }
}

pub(crate) fn is_recording(act: &Act) -> bool {
    act.kind == PLACEMENT
        && act.integration == PLACEMENT
        && matches!(act.action.as_str(), EXPORT_RECORDING | REPLACE_RECORDING)
}

async fn same_flow(conn: &mut sqlx::PgConnection, run: &Run, frame: &Value) -> bool {
    let (Some(key), Some(version), Some(apply)) = (
        run.flow_key.as_deref(),
        run.flow_version,
        frame["recording_apply"].as_i64(),
    ) else {
        return false;
    };
    store::same_worker_apply(conn, key, version, &run.integration, apply)
        .await
        .unwrap_or(false)
}

pub(crate) async fn recording_allowed(
    pool: &PgPool,
    engines: &EngineSet,
    run: &Run,
    frame: &Value,
    plan: &Plan,
) -> bool {
    let Ok(input) = serde_json::from_value::<Recording>(frame["recording"].clone()) else {
        return false;
    };
    let (Some(action), Some(source)) = (recording_action(plan), run.source_path.as_deref()) else {
        return false;
    };
    run.controller
        && run.class.as_deref() == Some(runs::HAND)
        && !run.trial
        && run.title_id.is_none()
        && frame["manager"].is_null()
        && frame["source_content"].is_object()
        && engines.placement_socket.is_some()
        && engines
            .access
            .refresh_named(pool, PLACEMENT, action)
            .await
            .unwrap_or(false)
        && input.current(pool, &engines.recording_mounts, source).await
        && match pool.begin().await {
            Ok(mut tx) => same_flow(&mut tx, run, frame).await,
            Err(_) => false,
        }
}

fn target(plan: &Plan, original: &Path, output: &Path) -> Option<(Destination, PathBuf)> {
    let ext = output.extension()?.to_str()?;
    if !matches!(
        ext.to_ascii_lowercase().as_str(),
        "mkv" | "mp4" | "m4v" | "webm" | "mov" | "avi" | "ts" | "m2ts"
    ) {
        return None;
    }
    let name = original.file_stem()?.to_str()?;
    let file = file_for(Some(plan.output.name.as_deref().unwrap_or(name)), output);
    if Path::new(&file).file_name()?.to_str()? != file || file.contains('\\') {
        return None;
    }
    match recording_action(plan)? {
        EXPORT_RECORDING => {
            let folder = Path::new(plan.output.folder.as_deref()?);
            if !folder.is_absolute() || Some(folder) == original.parent() {
                return None;
            }
            Some((Destination::CopyToFolder, folder.join(file)))
        }
        REPLACE_RECORDING => Some((Destination::Replace, original.with_file_name(file))),
        _ => None,
    }
}

/// Verify the completed media before creating the worker intent. Only a
/// matching receipt for that intent can close this run.
pub(super) async fn place(deps: &RunsDeps, run: &Run, p: &mut Papers) -> Result<bool, String> {
    let refusal = "The recording or its permission changed. Check the destination again.";
    if !recording_allowed(&deps.pool, &deps.engines, run, &p.frame, &p.plan).await {
        return new_plan(deps, run, p, refusal).await;
    }
    let roots = deps.roots().await;
    let Some(root) = roots
        .iter()
        .find(|r| Some(r.id.as_str()) == run.root.as_deref() && owned_run_folder(run, &r.path))
    else {
        return new_plan(deps, run, p, "Queue root unavailable").await;
    };
    let Some((path, size)) = output_of(run, &p.hb, &p.result) else {
        return fail(
            deps,
            run,
            &p.hb,
            VERIFY,
            "No verified output in the run folder",
        )
        .await;
    };
    let original = PathBuf::from(run.source_path.as_deref().unwrap_or_default());
    let Some((mode, destination)) = target(&p.plan, &original, &path) else {
        return new_plan(
            deps,
            run,
            p,
            "Review the recording output name and destination.",
        )
        .await;
    };
    let Some(action) = recording_action(&p.plan) else {
        return new_plan(deps, run, p, refusal).await;
    };
    let Ok(expected) = serde_json::from_value::<Content>(p.frame["source_content"].clone()) else {
        return new_plan(deps, run, p, refusal).await;
    };
    let output = match verified_output(deps, run, p, &path).await {
        Ok(content) => content,
        Err(e) => return fail_at(deps, run, &p.hb, VERIFY, e.step, &e.why).await,
    };
    let writer = Placement {
        mode,
        id: uuid::Uuid::new_v4(),
        original,
        destination,
        staged: path,
        expected: Some(expected),
        output,
        folders: 0,
        link: false,
        method: None,
    };
    let name = writer
        .destination
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or_default();
    let Some(actor) = run.requested_by.clone() else {
        return new_plan(deps, run, p, refusal).await;
    };
    let act = NewAct {
        integration: PLACEMENT.into(),
        kind: PLACEMENT.into(),
        action: action.into(),
        key: format!("recording:{}:{}", run.id, writer.id),
        ask: None,
        open_key: Some(format!("recording:{}", run.id)),
        request: json!({"run":run.id,"phase":"place","writer":writer,"name":name,"size":size,
            "flow":run.flow_key,"flow_name":run.flow_name,"root":root.path}),
        subject: Some(("recording_run".into(), run.id.clone())),
        actor,
        caused_by: None,
    };
    let mut tx = deps.journal.begin(&deps.pool).await.map_err(db)?;
    let Some(now) = store::run_for_update(tx.conn(), &run.id)
        .await
        .map_err(db)?
    else {
        return Ok(false);
    };
    if now.state != HANDING_BACK || now.act_id.is_some() || now.cancel_asked_at.is_some() {
        return Ok(false);
    }
    let id = match deps.outbox().enqueue(&mut tx, act).await {
        Ok(Enqueued::Open(_)) | Err(EnqueueError::Mismatch(_)) => return Ok(false),
        Ok(item) => item.act().id,
        Err(EnqueueError::Db(e)) => return Err(db(e)),
    };
    p.hb.import = Some(json!({"act":id,"mode":action}));
    store::set_run_act(tx.conn(), &run.id, Some(id))
        .await
        .map_err(db)?;
    store::set_handback(tx.conn(), &run.id, &p.hb.value())
        .await
        .map_err(db)?;
    tx.commit().await.map_err(db)?;
    Ok(true)
}

impl HandbackActs {
    /// Fetch the current recording again at delivery. Never accept a caller's
    /// paths. The worker also compares both full file hashes under its roots.
    pub(super) async fn send_recording(&self, act: &Act) -> Delivered {
        let refused = || {
            no(
                "The recording, output or permission changed. Check the destination again.",
                REFUSED,
            )
        };
        let Ok(run) = self.run_of(act).await else {
            return refused();
        };
        let Ok(Some(p)) = papers(&self.pool, &run.id).await else {
            return refused();
        };
        if !self.sync
            || !is_recording(act)
            || act.state != outbox::SENDING
            || recording_action(&p.plan) != Some(&act.action)
            || !recording_allowed(&self.pool, &self.engines, &run, &p.frame, &p.plan).await
        {
            return refused();
        }
        let Ok(writer) = serde_json::from_value::<Placement>(act.request["writer"].clone()) else {
            return refused();
        };
        let Some((output, _)) = output_of(&run, &p.hb, &p.result) else {
            return refused();
        };
        let Some(source) = run.source_path.as_deref().map(Path::new) else {
            return refused();
        };
        let Some((mode, to)) = target(&p.plan, source, &output) else {
            return refused();
        };
        let Some(verified) = p.hb.verified.as_ref() else {
            return refused();
        };
        if writer.mode != mode
            || writer.original != source
            || writer.destination != to
            || writer.staged != output
            || writer.folders != 0
            || json!(writer.expected) != p.frame["source_content"]
            || verified["content"] != json!(writer.output)
            || act.request["phase"] != "place"
            || !act.request["root"]
                .as_str()
                .is_some_and(|root| owned_run_folder(&run, root))
        {
            return refused();
        }
        // Serialize the last access check with a revocation, and hold the run
        // and action while submitting this single recoverable placement.
        let Ok(mut tx) = self.pool.begin().await else {
            return refused();
        };
        if !same_flow(&mut tx, &run, &p.frame).await
            || crate::engines::store::lock_access(&mut tx, PLACEMENT, false)
                .await
                .is_err()
        {
            return refused();
        }
        let allowed = sqlx::query_scalar::<_, i64>(
            "SELECT a.id FROM acts a JOIN processing_runs r ON r.act_id=a.id
              JOIN integration_access g ON g.integration=$3 AND g.action=$4 AND g.access='act'
             WHERE a.id=$1 AND a.state='sending' AND r.id=$2 AND r.state='handing_back'
               AND r.cancel_asked_at IS NULL FOR SHARE OF a,r,g",
        )
        .bind(act.id)
        .bind(&run.id)
        .bind(PLACEMENT)
        .bind(&act.action)
        .fetch_optional(&mut *tx)
        .await;
        if !matches!(allowed, Ok(Some(_))) {
            return refused();
        }
        let Ok(input) = serde_json::from_value::<Recording>(p.frame["recording"].clone()) else {
            return refused();
        };
        if !input
            .locked_current(&mut tx, &self.engines.recording_mounts)
            .await
        {
            return refused();
        }
        let result = self.writer(act, true).await;
        drop(tx);
        match result {
            Ok(Some(receipt)) => Delivered::Answered(json!({"writer":receipt})),
            Err(e) if e.kind() == std::io::ErrorKind::InvalidData => refused(),
            _ => Delivered::Unknown {
                error: "Waiting for the placement receipt".into(),
                result: None,
            },
        }
    }
}
