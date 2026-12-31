//! A processing rule that names one of Singularr's flows (`.agent/topics/processing-pipelines.md`,
//! section 9): its service is `singularr` and its flow the flow's key. Its log's entry for a file
//! it would start is `shadow` while it is off, with the flow and the version it would queue; an
//! on rule queues a run of the flow's current applied version, of class `rule`, on the worker the
//! flow was last applied to, and its entry is `queued` with the run. A file is queued or sent
//! once, by any rule.
//!
//! A flow that is not in force, is a draft, is not recorded or is not applied as it is starts
//! nothing: the entry is `held`, with why ([`ready`]). The plan of each file is made as Process
//! makes it ([`Starter`], the API's), of the copy the rule matched: a file it would refuse is
//! held with the same words. A file is read once in a pass, whatever the rules that match it; its
//! whole content is read when its run is staged (`super::runs`), not when it is queued. A run in
//! a key's name is queued only while the key's grants cover the run's acts, as Process asks them
//! ([`key_held`]). A title Protected from processing is skipped, on or in shadow
//! (`super::protections`).

use super::controller::Documents;
use super::controller_acts::ENQUEUE;
use super::flows::{self, Folder, Origin};
use super::rules::{RuleFile, RuleRow};
use super::runs::{self, Ask, RULE};
use super::store;
use crate::core::model::{Area, Need};
use crate::core::outbox::Outbox;
use crate::engines::service::EngineSet;
use async_trait::async_trait;
use serde_json::Value;
use singularr_core::flow::compile::{Root, description};
use singularr_core::flow::run::Plan;
use sqlx::PgPool;

/// The service of a rule that names one of Singularr's flows.
pub use crate::core::model::SINGULARR;
/// Why a rule's flow starts nothing, in its log.
pub const FLOW_MISSING: &str = "Flow missing";
pub const NOT_RECORDED: &str = "Not recorded";
pub const NEEDS_APPLY: &str = "Needs Apply";
/// An on rule's run that could not be made here (no starter, the rule changed meanwhile).
pub const NOT_STARTED: &str = "Not started";
/// An on rule's entry for a file a rule queued or sent before.
pub const QUEUED_BEFORE: &str = "Queued before";

/// Whether a rule names one of Singularr's flows.
pub fn names_a_flow(rule: &RuleRow) -> bool {
    rule.service == SINGULARR
}

/// A flow a rule may start: in force, no draft, recorded, and last applied with its steps as they
/// are, to `worker`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Ready {
    pub key: String,
    pub name: String,
    pub version: i32,
    pub worker: String,
}

impl Ready {
    /// What a rule in shadow would queue, as its entry says it.
    pub fn would_queue(&self) -> String {
        format!("{}, version {}", self.name, self.version)
    }
}

/// Whether the flow `key` can be started, and on which worker; else why not, in a few words.
pub async fn ready(
    pool: &PgPool,
    origin: Origin,
    folder: Option<&Folder>,
    engines: &EngineSet,
    key: &str,
) -> Result<Result<Ready, String>, sqlx::Error> {
    let all = flows::in_force(pool, origin, folder).await?;
    let Some(found) = all.iter().find(|f| f.flow.key == key) else {
        return Ok(Err(FLOW_MISSING.to_string()));
    };
    let controller = folder.and_then(|f| f.controller.as_ref());
    let apply = store::last_apply(pool, key).await?;
    // The step runner is there when the flow was written for it, and the worker that has the flow
    // was not seen without it since.
    let runner = apply.as_ref().is_some_and(|a| {
        Documents::of_apply(a).runner()
            && flows::runner_fits(engines, &a.integration) != Some(false)
    });
    let at = flows::installation(controller, runner, flows::speech(engines));
    if let Some(draft) = found.flow.draft(&at) {
        return Ok(Err(draft.to_string()));
    }
    let Some(version) = found.version else {
        return Ok(Err(NOT_RECORDED.to_string()));
    };
    let expected = description(key, &found.flow.steps_hash());
    let Some(apply) = apply else {
        return Ok(Err(NEEDS_APPLY.to_string()));
    };
    let launcher = controller.and_then(|c| c.launcher.as_deref());
    if apply.flow["description"].as_str() != Some(expected.as_str())
        || !Documents::of_apply(&apply).launcher_matches(launcher)
    {
        return Ok(Err(NEEDS_APPLY.to_string()));
    }
    Ok(Ok(Ready {
        key: key.to_string(),
        name: found.flow.name.clone(),
        version,
        worker: apply.integration,
    }))
}

/// A rule's run of one file, made before the pass's transaction: the plan as Process makes it.
/// The source's whole content is read when the run is staged.
#[derive(Debug, Clone)]
pub struct Prepared {
    pub worker: String,
    pub flow_key: String,
    pub flow_name: String,
    pub flow_version: i32,
    pub steps_hash: String,
    pub plan: Plan,
    pub source_path: String,
    pub source_size: i64,
    pub planned_print: Option<String>,
    pub root: Root,
    pub title_id: Option<i64>,
    pub season: Option<i32>,
    pub episode: Option<i32>,
    pub manager: Option<Value>,
    pub original_language: Option<&'static str>,
}

impl Prepared {
    /// Whether the source's sampled print could not be taken when the file was read: its size is
    /// not the catalog's, or it changed under the read. Even check-only runs stage the file.
    pub fn unsampled(&self) -> bool {
        self.planned_print.is_none()
    }

    /// The run's start, in the class `rule`, in the name of `actor`.
    pub fn ask<'a>(&'a self, chosen: &'a Value, actor: &'a str) -> Ask<'a> {
        Ask {
            service: &self.worker,
            flow_key: &self.flow_key,
            flow_name: &self.flow_name,
            flow_version: self.flow_version,
            steps_hash: &self.steps_hash,
            class: RULE,
            trial: None,
            plan: &self.plan,
            chosen,
            source_path: &self.source_path,
            source_size: self.source_size,
            planned_print: self.planned_print.as_deref(),
            root: &self.root,
            title_id: self.title_id,
            season: self.season,
            episode: self.episode,
            manager: self.manager.clone(),
            original_language: self.original_language,
            actor,
        }
    }
}

/// Who a rule's run is in the name of: the person or the key that asked for a run on request;
/// for an import, the key that last saved the rule, else the rule.
pub fn acting(rule: &RuleRow, asked: Option<&str>) -> String {
    asked
        .map(str::to_string)
        .or_else(|| {
            rule.updated_by
                .starts_with("key:")
                .then(|| rule.updated_by.clone())
        })
        .unwrap_or_else(|| format!("rule:{}", rule.id))
}

/// Why a run in a key's name may not be queued: the key is gone or revoked, or its grants leave
/// out Runs or an act the run makes (the worker's `enqueue`, then the
/// hand-back's acts, [`runs::handback_acts`]). `None` for the owner and a rule, whose acts no
/// grant holds.
pub async fn key_held(
    pool: &PgPool,
    actor: &str,
    p: &Prepared,
) -> Result<Option<String>, sqlx::Error> {
    if crate::core::auth::key_of_actor(actor).is_none() {
        return Ok(None);
    }
    let handback = match runs::handback_acts(&p.plan, p.manager.as_ref()) {
        Ok(acts) => acts,
        Err(why) => return Ok(Some(why.to_string())),
    };
    let mut needs = vec![
        Need::change(Area::Processing, "runs"),
        Need::act(Area::Processing, &p.worker, ENQUEUE),
    ];
    needs.extend(handback);
    Ok(Outbox::first_key_hold(pool, actor, &needs)
        .await?
        .map(|(need, held)| match need.does {
            Some((integration, action)) => format!("{} ({integration}: {action})", held.error),
            None => held.error.to_string(),
        }))
}

/// What makes the runs of a rule that names one of Singularr's flows: the API's, which plans a
/// file as Process does.
#[async_trait]
pub trait Starter: Send + Sync {
    /// The flow's standing ([`ready`]).
    async fn ready(&self, key: &str) -> Result<Ready, String>;
    /// The runs of one file through flows that are ready, one for each of `flows` in its order:
    /// the file read once, by the copy the rule matched, and planned through each flow; else why
    /// each would not start, in the words Process uses. Its whole content is not read. Nothing
    /// is written.
    async fn prepare(&self, file: &RuleFile, flows: &[&Ready]) -> Vec<Result<Prepared, String>>;
}
