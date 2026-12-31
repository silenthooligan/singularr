//! The processing controller's flows in Tdarr (`.agent/topics/processing-controller.md`, section 7): what
//! a flow version writes there, what Tdarr holds under the flow's ids, Apply and Restore, and the
//! state of each flow in Tdarr.
//!
//! - **Documents.** A flow version compiles to one Tdarr flow and one library per queue root it
//!   serves (`flows::written`); the native form, one flow per variant, each with a library per
//!   root (S3 of #254). An apply keeps what it wrote, with the hash of it, and the Tdarr and
//!   plugin versions the native form wrote against.
//! - **Apply and Restore** write documents through the controller's acts (`controller_acts`): the
//!   apply's row and the flow's write in one transaction; each library, then the removal of a
//!   library of a root the flow no longer serves, in the transaction that confirms the flow. The
//!   row is `applied` once a read has found each document as written, `failed` the moment an act
//!   fails, with why. Restore writes the last applied documents again, the same way.
//! - **State.** A flow is Missing in Tdarr while it was never applied or one of the documents
//!   last applied is gone from Tdarr, Available while Tdarr holds them as written, Degraded once
//!   one was changed in Tdarr (a difference that counts, `singularr_core::flow::compare`).
//! - **The setup pass** reads Tdarr's libraries and flows at start and every half hour. After it,
//!   each flow in force is compared with its last apply, and a change of its state is one event of
//!   the flow, naming the apply that failed since the last look when one did; what the pass saw
//!   is kept in a marker of the worker. A flow that is Degraded or Missing after an apply is on
//!   the attention list.
//! - **A flow removed** turns its libraries' processing off at once (a `library-write` of each
//!   with `processLibrary` false). Each library is removed once no open run lies in its folders,
//!   the flow once no library is left: the removal goes on with each setup pass until Tdarr holds
//!   nothing of the flow.

use super::controller_acts::{
    self, FLOW_REMOVE, LIBRARY_REMOVE, LIBRARY_WRITE, document_key, label_of, lies_in, new, owned,
};
use super::flows;
use super::model::Run;
use super::store::{self, FlowApply, NewApply};
use crate::core::journal::{Journal, JournalTx, event};
use crate::core::markers;
use crate::core::outbox::{self, Act, EnqueueError, Enqueued, NewAct, Outbox};
use crate::engines::service::EngineSet;
use crate::engines::{
    DocumentAnswer, DocumentKind, EngineError, Processor, SetupDocuments, WorkerSetup,
};
use crate::settings::Settings;
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use singularr_core::flow::compare::{self, Difference};
use singularr_core::flow::compile::{
    Compiled, flow_id, flow_variant, library_id, library_parts, variant_flow_id, variant_library_id,
};
use sqlx::PgPool;
use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::{Duration, Instant};

/// How long Apply and Restore wait for their acts before they answer with the apply on its way.
pub const WAIT: Duration = Duration::from_secs(30);
/// How long a sent act is waited for more, for the read that confirms it.
const SETTLE: Duration = Duration::from_secs(10);
/// The places of one document a difference lists at most.
pub const SHOWN: usize = 100;
/// The marker of what the setup pass saw of each flow in Tdarr ([`Seen`]): its state and since
/// when, by key, and when it looked.
pub const SEEN: &str = "flows.tdarr";
/// The journal's kind of a flow whose state in Tdarr changed.
pub const IN_TDARR: &str = "processing_flow_in_tdarr";
/// The journal's kind of a flow removed.
pub const REMOVED: &str = "processing_flow_removed";
/// The kind of worker the controller writes to.
pub const WORKER: &str = "tdarr";

/// A flow's state in Tdarr.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub enum InTdarr {
    /// Never applied, or a document last applied is gone from Tdarr.
    Missing,
    /// Applied, and Tdarr holds what was written.
    Available,
    /// Applied, and changed in Tdarr since.
    Degraded,
    /// Tdarr's documents could not be read.
    Unknown,
}

impl InTdarr {
    pub fn as_str(self) -> &'static str {
        match self {
            InTdarr::Missing => "missing",
            InTdarr::Available => "available",
            InTdarr::Degraded => "degraded",
            InTdarr::Unknown => "unknown",
        }
    }
}

/// What is written to Tdarr for a flow: its flow, the flows of its other variants, and each
/// library with the queue root it serves.
#[derive(Debug, Clone, PartialEq)]
pub struct Documents {
    pub flow: Value,
    /// The flows of the other variants, in order: empty for a flow of one.
    pub more: Vec<Value>,
    pub libraries: Vec<(String, Value)>,
}

impl Documents {
    /// What the compiler writes.
    pub fn of_compiled(c: &Compiled) -> Documents {
        Documents {
            flow: c.flow.clone(),
            more: c.more.clone(),
            libraries: c
                .libraries
                .iter()
                .map(|l| (l.root.clone(), l.library.clone()))
                .collect(),
        }
    }

    /// What an apply wrote. A library entry that names no root or no document is left out.
    pub fn of_apply(a: &FlowApply) -> Documents {
        let libraries = a
            .libraries
            .as_array()
            .map(|all| {
                all.iter()
                    .filter_map(|e| {
                        Some((e["root"].as_str()?.to_string(), e.get("document")?.clone()))
                    })
                    .collect()
            })
            .unwrap_or_default();
        Documents {
            flow: a.flow.clone(),
            more: a.more_flows.as_array().cloned().unwrap_or_default(),
            libraries,
        }
    }

    /// The native form wrote these (S3 of #254): its flows end by moving the output beside the
    /// queue file, a Community plugin; the toolkit's run its launcher, the stock health check's
    /// only check.
    pub fn native(&self) -> bool {
        self.flows().all(|f| {
            f["flowPlugins"].as_array().is_some_and(|nodes| {
                nodes
                    .iter()
                    .any(|n| n["pluginName"] == singularr_core::flow::native::MOVE)
            })
        })
    }

    /// The step runner's form wrote these: Singularr's own plugin makes each step.
    pub fn runner(&self) -> bool {
        self.flows().all(|f| {
            f["flowPlugins"]
                .as_array()
                .is_some_and(|nodes| nodes.iter().any(singularr_core::flow::compile::is_step))
        })
    }

    /// A toolkit Apply keeps its launcher path even when the same steps could run
    /// natively. Every such node must still have its original launcher. Native and
    /// stock graphs have no toolkit nodes.
    pub fn launcher_matches(&self, launcher: Option<&str>) -> bool {
        self.flows().all(|flow| {
            flow["flowPlugins"]
                .as_array()
                .into_iter()
                .flatten()
                .filter(|node| node["pluginName"] == "runCli")
                .all(|node| {
                    launcher.is_some() && node["inputsDB"]["customCliPath"].as_str() == launcher
                })
        })
    }

    /// Its flows: the first variant's, then the others'.
    pub fn flows(&self) -> impl Iterator<Item = &Value> {
        std::iter::once(&self.flow).chain(self.more.iter())
    }

    /// A run must use the document paired with its own library, including on a retry.
    fn graph_for(&self, root: &str, library: &str, flow: &str) -> Option<&Value> {
        if !owned(flow)
            || !self
                .libraries
                .iter()
                .any(|(r, d)| r == root && d["_id"] == library && d["flowId"] == flow)
        {
            return None;
        }
        self.flows().find(|d| d["_id"] == flow)
    }

    /// The variants its flows are of, by their ids: `[None]` for a flow of one.
    pub fn variants(&self, key: &str) -> Vec<Option<String>> {
        let mut out: Vec<Option<String>> = self
            .flows()
            .filter_map(|f| flow_variant(key, f["_id"].as_str()?))
            .collect();
        if out.is_empty() {
            out.push(None);
        }
        out
    }

    /// The libraries as an apply keeps them: `[{root, id, document}]`.
    pub fn libraries_value(&self) -> Value {
        Value::Array(
            self.libraries
                .iter()
                .map(|(root, d)| json!({"root": root, "id": d["_id"], "document": d}))
                .collect(),
        )
    }

    /// The hash of what is written: SHA-256 of the documents with their members in order. The
    /// other variants' flows count only when there are some, so a flow of one keeps its hash.
    pub fn hash(&self) -> String {
        let mut doc = json!({"flow": self.flow, "libraries": self.libraries_value()});
        if !self.more.is_empty() {
            doc["more"] = Value::Array(self.more.clone());
        }
        hex::encode(Sha256::digest(doc.to_string().as_bytes()))
    }

    /// The queue roots its libraries serve, once each.
    pub fn roots(&self) -> Vec<String> {
        let mut out: Vec<String> = Vec::new();
        for (r, _) in &self.libraries {
            if !out.contains(r) {
                out.push(r.clone());
            }
        }
        out
    }
}

/// What Tdarr holds under a flow's ids: its flow (of one variant), the flows of its variants by
/// id, and each of its libraries by id.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Held {
    pub flow: Option<Value>,
    pub more: BTreeMap<String, Value>,
    pub libraries: BTreeMap<String, Value>,
}

impl Held {
    /// The flow Tdarr holds under this id of the flow `key`.
    pub fn flow_of(&self, key: &str, id: &str) -> Option<&Value> {
        if id == flow_id(key) {
            self.flow.as_ref()
        } else {
            self.more.get(id)
        }
    }
}

/// The ids of a flow's libraries of these variants at these queue roots, with their roots.
fn library_ids(key: &str, variants: &[Option<String>], roots: &[String]) -> Vec<(String, String)> {
    variants
        .iter()
        .flat_map(|v| {
            roots
                .iter()
                .map(move |r| (r.clone(), variant_library_id(key, v.as_deref(), r)))
        })
        .collect()
}

/// Every variant of one list and another, once each, in their order.
pub fn variants_of(first: &[Option<String>], then: &[Option<String>]) -> Vec<Option<String>> {
    let mut out: Vec<Option<String>> = Vec::new();
    for v in first.iter().chain(then) {
        if !out.contains(v) {
            out.push(v.clone());
        }
    }
    out
}

/// The variants of the flow `key` a setup read holds a flow or a library of. A variant's flow
/// whose removal failed is still in Tdarr: taken from here it is listed on the Tdarr tab, and
/// read back and removed again at the next Apply.
pub fn setup_variants(setup: &SetupDocuments, key: &str) -> Vec<Option<String>> {
    let mut out: Vec<Option<String>> = Vec::new();
    let flows = setup
        .flows
        .iter()
        .filter_map(|d| flow_variant(key, d["_id"].as_str()?));
    let libraries = setup
        .libraries
        .iter()
        .filter_map(|d| library_parts(key, d["_id"].as_str()?).map(|(v, _)| v));
    for v in flows.chain(libraries).filter(Option::is_some) {
        if !out.contains(&v) {
            out.push(v);
        }
    }
    out
}

/// [`setup_variants`] of the worker's last setup read; none before one.
pub fn read_variants(processor: &Arc<dyn Processor>, key: &str) -> Vec<Option<String>> {
    processor
        .setup()
        .map(|s| setup_variants(&s.documents, key))
        .unwrap_or_default()
}

/// The queue root a library of the flow `key` serves, by its id, of whichever variant.
pub fn root_of(key: &str, library: &str) -> Option<String> {
    library_parts(key, library).map(|(_, root)| root)
}

/// Every queue root of one list and another, once each, in their order.
pub fn roots_of(first: &[String], then: &[String]) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for r in first.iter().chain(then) {
        if !out.contains(r) {
            out.push(r.clone());
        }
    }
    out
}

/// What Tdarr holds under a flow's ids at these queue roots, read now, one document at a time.
pub async fn read_held(
    processor: &Arc<dyn Processor>,
    key: &str,
    variants: &[Option<String>],
    roots: &[String],
) -> Result<Held, EngineError> {
    let known = |a: DocumentAnswer| match a {
        DocumentAnswer::Known(d) => Some(d),
        DocumentAnswer::Absent | DocumentAnswer::NotOffered => None,
    };
    let mut held = Held::default();
    for v in variants {
        let id = variant_flow_id(key, v.as_deref());
        let found = known(processor.document(DocumentKind::Flow, &id).await?);
        match (v, found) {
            (None, found) => held.flow = found,
            (Some(_), Some(d)) => {
                held.more.insert(id, d);
            }
            (Some(_), None) => {}
        }
    }
    for (_, id) in library_ids(key, variants, roots) {
        if let Some(d) = known(processor.document(DocumentKind::Library, &id).await?) {
            held.libraries.insert(id, d);
        }
    }
    Ok(held)
}

/// A schedule or name edit can create a new version with the very same executable
/// graph. Use the admission check on the saved version before allowing that case.
pub(super) async fn applied_graph(pool: &PgPool, run: &Run) -> Result<Option<Value>, sqlx::Error> {
    let (Some(key), Some(library), Some(root)) = (&run.flow_key, &run.library, &run.root) else {
        return Ok(None);
    };
    let Some(applied) = store::last_apply(pool, key)
        .await?
        .filter(|a| a.integration == run.integration)
    else {
        return Ok(None);
    };
    let docs = Documents::of_apply(&applied);
    // A reapply between planning and delivery must not switch a saved
    // run between a native graph, the launcher's and the step runner's, even for a non-trial.
    let papers = store::papers(pool, &run.id).await?;
    let saved = papers.as_ref().and_then(|p| p.plan.as_ref());
    if saved.is_some_and(|p| {
        super::runs::native_plan(p) != docs.native() || (p["runner"] == true) != docs.runner()
    }) || (run.trial || saved.is_some_and(super::runs::native_plan))
        && (!(docs.native() || docs.runner()) || !docs.launcher_matches(None))
    {
        return Ok(None);
    }
    let Some(version) = run.flow_version else {
        return Ok(None);
    };
    if version != applied.version {
        let Some(flow) = store::version_body(pool, key, version)
            .await?
            .and_then(|v| singularr_core::flow::Flow::from_json(v).ok())
        else {
            return Ok(None);
        };
        if applied.flow["description"]
            != singularr_core::flow::compile::description(key, &flow.steps_hash())
            || (docs.native()
                && !singularr_core::flow::compile::native_written_now(
                    &flow,
                    &docs.flows().collect::<Vec<_>>(),
                ))
        {
            return Ok(None);
        }
    }
    Ok(docs.graph_for(root, library, &run.flow).cloned())
}

pub(super) const CHANGED: &str = "Changed in Tdarr";
pub(super) const UNCHECKED: &str = "Could not check the flow in Tdarr";

/// Read before queuing an act so a held run does not create another failed act on every pass.
pub(super) async fn flow_hold(
    pool: &PgPool,
    processor: &Arc<dyn Processor>,
    run: &Run,
) -> Result<Option<&'static str>, sqlx::Error> {
    let Some(expected) = applied_graph(pool, run).await? else {
        return Ok(Some(CHANGED));
    };
    // Delivery also checks the library's selected flow. A remapped library
    // must not let the same held job take the last worker slot on every pass.
    let Some(library) = run.library.as_deref() else {
        return Ok(Some(CHANGED));
    };
    match processor.document(DocumentKind::Library, library).await {
        Ok(DocumentAnswer::Known(doc)) => {
            if let Some(selected) = doc["flowId"].as_str()
                && owned(selected)
                && selected != run.flow
            {
                return Ok(Some(CHANGED));
            }
        }
        Ok(DocumentAnswer::NotOffered) | Err(_) => return Ok(Some(UNCHECKED)),
        // Delivery refuses a missing library or a link outside the owned set.
        Ok(DocumentAnswer::Absent) => {}
    }
    Ok(
        match processor.document(DocumentKind::Flow, &run.flow).await {
            Ok(DocumentAnswer::Known(live))
                if compare::same(&compare::flow_differences(&expected, &live)) =>
            {
                None
            }
            Ok(DocumentAnswer::Known(_) | DocumentAnswer::Absent) => Some(CHANGED),
            Ok(DocumentAnswer::NotOffered) | Err(_) => Some(UNCHECKED),
        },
    )
}

/// Confirm the selected root still runs the pinned read-only graph before a file reaches it.
pub async fn check_stock_documents(
    processor: &Arc<dyn Processor>,
    key: &str,
    root: &str,
    hash: &str,
    applied: &FlowApply,
) -> Result<(), String> {
    let needs_apply =
        "The applied Tdarr health flow or library changed. Review its Tdarr tab and apply again.";
    if applied.flow["description"] != singularr_core::flow::compile::description(key, hash) {
        return Err(needs_apply.into());
    }
    let mut expected = Documents::of_apply(applied);
    expected.libraries.retain(|(r, _)| r == root);
    if expected.libraries.len() != 1 {
        return Err(needs_apply.into());
    }
    let live = read_held(processor, key, &expected.variants(key), &[root.to_string()])
        .await
        .map_err(|_| UNCHECKED.to_string())?;
    if differences(key, &expected, &live)
        .iter()
        .any(|d| d.document == "flow" && !d.same())
    {
        return Err(CHANGED.into());
    }
    if state_of(key, Some(&expected), Some(&live)) != InTdarr::Available {
        return Err(needs_apply.into());
    }
    Ok(())
}

/// What Tdarr holds under a flow's ids, as its setup was last read: every variant's flow, and the
/// libraries of these variants at these roots.
pub fn held_in(
    setup: &WorkerSetup,
    key: &str,
    variants: &[Option<String>],
    roots: &[String],
) -> Held {
    Held {
        flow: setup.flow_document(&flow_id(key)).cloned(),
        more: setup
            .documents
            .flows
            .iter()
            .filter_map(|d| {
                let id = d["_id"].as_str()?;
                matches!(flow_variant(key, id), Some(Some(_))).then(|| (id.to_string(), d.clone()))
            })
            .collect(),
        libraries: library_ids(key, variants, roots)
            .into_iter()
            .filter_map(|(_, id)| Some((id.clone(), setup.library_document(&id)?.clone())))
            .collect(),
    }
}

/// One place a document differs, as the API shows it.
#[derive(Debug, Clone, PartialEq, Serialize, utoipa::ToSchema)]
pub struct ChangeView {
    /// A JSON pointer into the document: `/flowPlugins/3/inputsDB/cliArguments`.
    pub at: String,
    /// What was written there. `None`: nothing was.
    #[schema(value_type = Option<Object>)]
    pub written: Option<Value>,
    /// What Tdarr holds there. `None`: nothing.
    #[schema(value_type = Option<Object>)]
    pub live: Option<Value>,
    /// It changes what was written. A member only Tdarr holds does not.
    pub counts: bool,
}

impl From<Difference> for ChangeView {
    fn from(d: Difference) -> ChangeView {
        ChangeView {
            at: d.at,
            written: d.written,
            live: d.live,
            counts: d.counts,
        }
    }
}

/// One of a flow's documents, as written and as Tdarr holds it.
#[derive(Debug, Clone, PartialEq, Serialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct DocumentDifference {
    /// `flow` or `library`.
    pub document: String,
    pub id: String,
    /// The queue root a library serves.
    pub root: Option<String>,
    /// Tdarr holds a document of the id.
    pub in_tdarr: bool,
    /// It is one of the documents compared against. `false`: Tdarr holds it, and it is no longer
    /// written (a library of a root the flow no longer serves).
    pub written: bool,
    /// The differences that change what was written; 1 for a document missing on either side.
    pub counted: usize,
    /// The places it differs, the first [`SHOWN`].
    pub changes: Vec<ChangeView>,
    /// The places beyond those shown.
    pub more: usize,
}

impl DocumentDifference {
    /// Nothing written differs: Tdarr holds the document as written.
    pub fn same(&self) -> bool {
        self.counted == 0
    }
}

fn document_difference(
    kind: DocumentKind,
    id: &str,
    root: Option<&str>,
    written: Option<&Value>,
    live: Option<&Value>,
) -> DocumentDifference {
    let found: Vec<Difference> = match (written, live) {
        (Some(w), Some(l)) if kind == DocumentKind::Flow => compare::flow_differences(w, l),
        (Some(w), Some(l)) => compare::library_differences(w, l),
        _ => Vec::new(),
    };
    let counted = match (written, live) {
        (Some(_), Some(_)) => found.iter().filter(|d| d.counts).count(),
        _ => 1,
    };
    let more = found.len().saturating_sub(SHOWN);
    DocumentDifference {
        document: kind.as_str().to_string(),
        id: id.to_string(),
        root: root.map(str::to_string),
        in_tdarr: live.is_some(),
        written: written.is_some(),
        counted,
        changes: found
            .into_iter()
            .take(SHOWN)
            .map(ChangeView::from)
            .collect(),
        more,
    }
}

/// Each document written against what Tdarr holds of its id, the flows first (one per variant),
/// then each library; then each library Tdarr holds of the flow that is not written, then each
/// flow of a variant no longer written.
pub fn differences(key: &str, written: &Documents, held: &Held) -> Vec<DocumentDifference> {
    let mut out = Vec::new();
    let mut flows = Vec::new();
    for w in written.flows() {
        let id = w["_id"]
            .as_str()
            .map_or_else(|| flow_id(key), str::to_string);
        out.push(document_difference(
            DocumentKind::Flow,
            &id,
            None,
            Some(w),
            held.flow_of(key, &id),
        ));
        flows.push(id);
    }
    let mut listed = Vec::new();
    for (root, d) in &written.libraries {
        let id = d["_id"]
            .as_str()
            .map_or_else(|| library_id(key, root), str::to_string);
        out.push(document_difference(
            DocumentKind::Library,
            &id,
            Some(root),
            Some(d),
            held.libraries.get(&id),
        ));
        listed.push(id);
    }
    for (id, d) in held
        .libraries
        .iter()
        .filter(|(id, _)| !listed.contains(*id))
    {
        out.push(document_difference(
            DocumentKind::Library,
            id,
            root_of(key, id).as_deref(),
            None,
            Some(d),
        ));
    }
    let base = flow_id(key);
    let gone = held
        .flow
        .iter()
        .map(|d| (&base, d))
        .chain(held.more.iter())
        .filter(|(id, _)| !flows.contains(*id));
    for (id, d) in gone {
        out.push(document_difference(
            DocumentKind::Flow,
            id,
            None,
            None,
            Some(d),
        ));
    }
    out
}

/// A flow's state in Tdarr: against what was last applied, by what Tdarr holds. `None` held:
/// Tdarr could not be read.
pub fn state_of(key: &str, applied: Option<&Documents>, held: Option<&Held>) -> InTdarr {
    let Some(applied) = applied else {
        return InTdarr::Missing;
    };
    let Some(held) = held else {
        return InTdarr::Unknown;
    };
    let found = differences(key, applied, held);
    if found.iter().any(|d| d.written && !d.in_tdarr) {
        InTdarr::Missing
    } else if found.iter().any(|d| d.written && !d.same()) {
        InTdarr::Degraded
    } else {
        InTdarr::Available
    }
}

/// What a write of a flow's documents asks: an apply of the version, or a restore.
pub struct Ask<'a> {
    pub key: &'a str,
    pub version: i32,
    /// `apply` or `restore`.
    pub kind: &'a str,
    pub written: &'a Documents,
    /// A reviewed edit, together with the applied row on which it was based.
    pub adopting: Option<(&'a singularr_core::flow::Flow, i64)>,
    /// The libraries removed with it: of a root the flow no longer serves, or of a variant it no
    /// longer makes. A variant's flow no longer written is removed once the apply is applied.
    pub remove: &'a [String],
    /// The Tdarr version and the plugin versions the native form wrote against.
    pub tdarr_version: Option<&'a str>,
    pub plugins: &'a Value,
    /// The worker's integration id.
    pub service: &'a str,
    pub actor: &'a str,
}

/// How a write of a flow's documents ended, or where it stands.
#[derive(Debug, Clone)]
pub enum Outcome {
    /// A queued or running native job still depends on this graph and its libraries.
    StockRunOpen,
    OverlappingFlow,
    AdoptionChanged,
    /// Every act confirmed: what Tdarr holds after, read again, against what was written. `None`:
    /// Tdarr could not be read back.
    Done {
        apply: Box<FlowApply>,
        read_back: Option<Vec<DocumentDifference>>,
    },
    /// Its acts are on their way.
    Pending {
        apply: Box<FlowApply>,
    },
    /// An act failed or was cancelled: the apply failed. No act: another change of one of its
    /// libraries held it back after its flow was written (the apply's `failure` says which).
    Failed {
        apply: Box<FlowApply>,
        act: Option<Box<Act>>,
    },
    /// Another change of one of its documents is on its way: nothing was written.
    Busy {
        act: Box<Act>,
    },
}

/// Write a flow's documents to the worker: the apply's row and the flow's write in one
/// transaction; each library's write and each removal follow in the transaction that confirms the
/// flow's (`controller_acts`), so no library is written for a flow Tdarr did not keep. Nothing is
/// asked while another change of one of its documents is on its way. Wait for its acts up to
/// [`WAIT`]: once every one is confirmed, what Tdarr holds is read again against what was written.
pub async fn write(
    pool: &PgPool,
    journal: &Journal,
    outbox: &Outbox,
    processor: &Arc<dyn Processor>,
    ask: &Ask<'_>,
) -> Result<Outcome, sqlx::Error> {
    let libraries = ask.written.libraries_value();
    let hash = ask.written.hash();
    let mut tx = journal.begin(pool).await?;
    store::lock_flow(tx.conn(), ask.key).await?;
    if store::overlapping_flow(tx.conn(), ask.key, ask.service).await? {
        return Ok(Outcome::OverlappingFlow);
    }
    let restoring = (ask.kind == "restore").then_some((ask.version, hash.as_str()));
    let usage = store::stock_use(tx.conn(), ask.key, ask.service, restoring).await?;
    if usage.blocks_restore || (usage.open && restoring.is_none()) {
        return Ok(Outcome::StockRunOpen);
    }
    // Another change of one of its libraries on its way: nothing of this one is written. The
    // transaction is dropped unwritten.
    let keys = ask
        .written
        .libraries
        .iter()
        .filter_map(|(_, d)| d["_id"].as_str())
        .chain(ask.remove.iter().map(String::as_str))
        .map(|id| document_key(ask.service, DocumentKind::Library, id));
    for key in keys {
        if let Some(act) = outbox::store::open_by_key(tx.conn(), &key).await? {
            return Ok(Outcome::Busy { act: Box::new(act) });
        }
    }
    let version = if let Some((flow, last)) = ask.adopting {
        if flow.key != ask.key || !store::can_adopt(tx.conn(), ask.key, ask.version, last).await? {
            return Ok(Outcome::AdoptionChanged);
        }
        flows::save_in(&mut tx, flow, "saved", ask.actor).await?
    } else {
        ask.version
    };
    let id = store::insert_apply(
        tx.conn(),
        &NewApply {
            key: ask.key,
            version,
            integration: ask.service,
            flow: &ask.written.flow,
            libraries: &libraries,
            hash: &hash,
            by: ask.actor,
            kind: ask.kind,
            removed: ask.remove,
            tdarr_version: ask.tdarr_version,
            plugins: ask.plugins,
            more_flows: &Value::Array(ask.written.more.clone()),
        },
    )
    .await?;
    // Every variant's flow is written first; their libraries follow once each flow is confirmed.
    let mut first = Vec::new();
    for document in ask.written.flows() {
        let flow = new::flow_write(ask.service, id, ask.key, document, ask.actor);
        match outbox.enqueue(&mut tx, flow).await {
            Ok(Enqueued::New(act)) => first.push(act.id),
            Ok(Enqueued::Open(act) | Enqueued::Same(act)) => {
                return Ok(Outcome::Busy { act: Box::new(act) });
            }
            Err(EnqueueError::Mismatch(act)) => return Ok(Outcome::Busy { act }),
            Err(EnqueueError::Db(e)) => return Err(e),
        }
    }
    store::set_apply_acts(tx.conn(), id, &first).await?;
    tx.commit().await?;

    // Each act as the apply names it: the flow's, then the ones its confirmation enqueued.
    let began = Instant::now();
    let mut waited: Vec<i64> = Vec::new();
    let apply = loop {
        let row = store::apply_by_id(pool, id)
            .await?
            .ok_or(sqlx::Error::RowNotFound)?;
        let left = WAIT.saturating_sub(began.elapsed());
        if row.state != "pending" || left.is_zero() {
            break row;
        }
        let Some(next) = row.acts.iter().copied().find(|a| !waited.contains(a)) else {
            break row;
        };
        outbox::rested(pool, next, SETTLE, left).await?;
        waited.push(next);
    };
    let apply = Box::new(apply);
    match apply.state.as_str() {
        "applied" => {
            let removed: Vec<String> = ask
                .remove
                .iter()
                .filter_map(|l| root_of(ask.key, l))
                .collect();
            let roots = roots_of(&ask.written.roots(), &removed);
            let gone: Vec<Option<String>> = ask
                .remove
                .iter()
                .filter_map(|r| library_parts(ask.key, r).map(|(v, _)| v))
                .collect();
            let variants = variants_of(
                &variants_of(&ask.written.variants(ask.key), &gone),
                &read_variants(processor, ask.key),
            );
            let read_back = match read_held(processor, ask.key, &variants, &roots).await {
                Ok(held) => Some(differences(ask.key, ask.written, &held)),
                Err(e) => {
                    tracing::warn!(flow = %ask.key, error = %e, "Tdarr could not be read back after an apply");
                    None
                }
            };
            // A variant's flow no longer written, whose libraries the apply removed: removed now,
            // as far as it goes. What stays is listed on the Tdarr tab and goes with the next.
            let orphans: Vec<String> = read_back
                .iter()
                .flatten()
                .filter(|d| d.document == "flow" && !d.written && d.in_tdarr)
                .map(|d| d.id.clone())
                .collect();
            if !orphans.is_empty() {
                let mut tx = journal.begin(pool).await?;
                for id in &orphans {
                    let act = new::flow_remove(ask.service, None, ask.key, id, ask.actor);
                    if let Err(EnqueueError::Db(e)) = outbox.enqueue(&mut tx, act).await {
                        return Err(e);
                    }
                }
                tx.commit().await?;
            }
            Ok(Outcome::Done { apply, read_back })
        }
        "failed" => {
            for id in &apply.acts {
                if let Some(act) = outbox::act(pool, *id).await?
                    && matches!(act.state.as_str(), outbox::FAILED | outbox::CANCELLED)
                {
                    return Ok(Outcome::Failed {
                        apply,
                        act: Some(Box::new(act)),
                    });
                }
            }
            Ok(Outcome::Failed { apply, act: None })
        }
        _ => Ok(Outcome::Pending { apply }),
    }
}

/// The flows in force with what the installation's controller file says: each one's key, name and
/// the queue roots of the installation.
async fn in_force(
    pool: &PgPool,
    settings: &Settings,
    flows_path: Option<&str>,
) -> Result<(Vec<flows::InForce>, Vec<String>), sqlx::Error> {
    let folder = Some(flows::setup(flows_path, settings, false).await);
    let roots = folder
        .as_deref()
        .and_then(|f| f.controller.as_ref())
        .map(|c| c.root_ids())
        .unwrap_or_default();
    let all = flows::in_force(pool, flows::origin(settings), folder.as_deref()).await?;
    Ok((all, roots))
}

/// What the setup pass saw of each flow in a worker, and when it last looked: the worker's
/// marker [`SEEN`].
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Seen {
    pub at: Option<DateTime<Utc>>,
    pub flows: BTreeMap<String, SeenFlow>,
}

/// One flow's state in Tdarr as the setup pass saw it, and since when.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SeenFlow {
    /// `missing`, `available` or `degraded`.
    pub state: String,
    pub since: DateTime<Utc>,
}

/// What the setup pass last saw of each flow in a worker. Nothing before its first look.
pub async fn seen(pool: &PgPool, service: &str) -> Result<Seen, sqlx::Error> {
    Ok(markers::get(pool, service, SEEN)
        .await?
        .and_then(|v| serde_json::from_value(v).ok())
        .unwrap_or_default())
}

/// After the setup pass read Tdarr's libraries and flows: each flow in force against its last
/// apply. A flow whose state changed since the last look is one `processing_flow_in_tdarr` event;
/// an apply of it that failed since then is named in it, as what explains the change. What was
/// seen, and when, is the worker's marker [`SEEN`]. Answers how many changed. Nothing for a
/// worker the controller does not write to, or one whose setup was not read.
pub async fn look(
    pool: &PgPool,
    journal: &Journal,
    settings: &Settings,
    flows_path: Option<&str>,
    processor: &Arc<dyn Processor>,
) -> Result<usize, sqlx::Error> {
    if processor.kind() != WORKER {
        return Ok(0);
    }
    let Some(setup) = processor.setup() else {
        return Ok(0);
    };
    let (all, roots) = in_force(pool, settings, flows_path).await?;
    let applies = store::last_applies(pool).await?;
    let before = seen(pool, processor.id()).await?;
    let at = Utc::now();
    let mut now = Seen {
        at: Some(at),
        flows: BTreeMap::new(),
    };
    let mut changed: Vec<(String, String, String, String)> = Vec::new();
    for f in &all {
        let key = &f.flow.key;
        let applied = applies
            .iter()
            .find(|a| &a.key == key && a.integration == processor.id())
            .map(Documents::of_apply);
        let probe = roots_of(
            &roots,
            &applied.as_ref().map(Documents::roots).unwrap_or_default(),
        );
        let variants = applied
            .as_ref()
            .map_or_else(|| vec![None], |a| a.variants(key));
        let held = held_in(&setup, key, &variants, &probe);
        let state = state_of(key, applied.as_ref(), Some(&held))
            .as_str()
            .to_string();
        let since = match before.flows.get(key) {
            Some(b) if b.state == state => b.since,
            Some(b) => {
                changed.push((
                    key.clone(),
                    f.flow.name.clone(),
                    b.state.clone(),
                    state.clone(),
                ));
                at
            }
            // A flow seen the first time is no change: what it is now is what the next look
            // compares.
            None => at,
        };
        now.flows.insert(key.clone(), SeenFlow { state, since });
    }
    let mut tx = journal.begin(pool).await?;
    for (key, name, from, to) in &changed {
        let failed = store::last_failed_apply(pool, key, processor.id(), before.at).await?;
        let mut body = json!({"key": key, "name": name, "service": processor.id(),
                              "from": from, "to": to});
        if let Some(a) = &failed {
            body["apply"] = json!(a.id);
            body["failure"] = a.failure.clone().unwrap_or(Value::Null);
        }
        tx.append_one(event(IN_TDARR, "flow", key.as_str(), "sync", body))
            .await?;
    }
    let value = serde_json::to_value(&now).unwrap_or(Value::Null);
    markers::put(tx.conn(), processor.id(), SEEN, &value).await?;
    tx.commit().await?;
    Ok(changed.len())
}

/// One document of a flow being removed, and where its removal stands.
#[derive(Debug, Clone, PartialEq, Serialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct RemovalStep {
    /// `flow` or `library`.
    pub document: String,
    pub id: String,
    /// `off` (its processing is being turned off), `removing`, or `waiting` (`reason` says for
    /// what).
    pub step: String,
    /// The act on its way for it.
    pub act: Option<i64>,
    pub reason: Option<String>,
}

impl RemovalStep {
    fn of(
        kind: DocumentKind,
        id: &str,
        step: &str,
        act: Option<i64>,
        reason: Option<&str>,
    ) -> Self {
        RemovalStep {
            document: kind.as_str().to_string(),
            id: id.to_string(),
            step: step.to_string(),
            act,
            reason: reason.map(str::to_string),
        }
    }

    /// It went out now: an act of it was enqueued.
    pub fn sent(&self) -> bool {
        self.step != "waiting"
    }
}

/// Why a removal pass did not run: Tdarr could not be read, or the database failed.
#[derive(Debug, thiserror::Error)]
pub enum RemovalError {
    #[error(transparent)]
    Unread(#[from] EngineError),
    #[error(transparent)]
    Db(#[from] sqlx::Error),
}

/// A folder of a document, without its last `/`.
fn folder_of(document: &Value) -> Option<String> {
    document["folder"]
        .as_str()
        .map(|f| f.trim_end_matches('/').to_string())
        .filter(|f| !f.is_empty())
}

/// An open run lies in one of these folders.
fn runs_in(open: &[Run], folders: &[String]) -> bool {
    open.iter().any(|r| {
        r.queue_path
            .as_deref()
            .is_some_and(|p| folders.iter().any(|f| lies_in(p, f)))
    })
}

/// Enqueue one act of a removal: the step it is, or what holds it.
async fn removal_act(
    sender: &Outbox,
    tx: &mut JournalTx,
    mut act: NewAct,
    kind: DocumentKind,
    id: &str,
    step: &str,
) -> Result<RemovalStep, sqlx::Error> {
    act.request["retiring"] = json!(true);
    let what = label_of(&act.action, &act.request);
    Ok(match sender.enqueue(tx, act).await {
        Ok(Enqueued::New(a)) => RemovalStep::of(kind, id, step, Some(a.id), None),
        Ok(Enqueued::Same(a) | Enqueued::Open(a)) => RemovalStep::of(
            kind,
            id,
            "waiting",
            Some(a.id),
            Some(format!("{} is on its way", controller_acts::label(&a)).as_str()),
        ),
        Err(EnqueueError::Mismatch(a)) => RemovalStep::of(
            kind,
            id,
            "waiting",
            Some(a.id),
            Some(format!("{what}: another request holds its key").as_str()),
        ),
        Err(EnqueueError::Db(e)) => return Err(e),
    })
}

/// One pass of a flow's removal in Tdarr, as Tdarr reads now. A library of the flow that still
/// processes is turned off (its document as last applied, else as Tdarr holds it without
/// Tdarr's own members, with `processLibrary` false); one turned off is removed once no open run
/// lies in its folder as Tdarr holds it or as it was written; the flow once no library of it is
/// left and no open run lies in a folder its libraries were written with. An action read waits.
/// One change of a document at a time: a document whose change is on its way waits for it.
/// Answers each document Tdarr holds of the flow, with what became of it now: none once Tdarr
/// holds nothing of it.
pub async fn removal_pass(
    pool: &PgPool,
    journal: &Journal,
    engines: &Arc<EngineSet>,
    processor: &Arc<dyn Processor>,
    key: &str,
    actor: &str,
) -> Result<Vec<RemovalStep>, RemovalError> {
    processor.read_setup().await?;
    let Some(setup) = processor.setup() else {
        return Ok(Vec::new());
    };
    let service = processor.id();
    // Every flow of the flow's, of whichever variant.
    let flows: Vec<String> = setup
        .documents
        .flows
        .iter()
        .filter_map(|d| d["_id"].as_str())
        .filter(|id| flow_variant(key, id).is_some())
        .map(str::to_string)
        .collect();
    let written: BTreeMap<String, Value> = store::worker_apply(pool, key, service)
        .await?
        .map(|a| {
            Documents::of_apply(&a)
                .libraries
                .into_iter()
                .filter_map(|(_, d)| Some((d["_id"].as_str()?.to_string(), d)))
                .collect()
        })
        .unwrap_or_default();
    let held: Vec<&Value> = setup
        .documents
        .libraries
        .iter()
        .filter(|l| {
            l["_id"].as_str().is_some_and(|id| {
                owned(id)
                    && (l["flowId"]
                        .as_str()
                        .is_some_and(|f| flow_variant(key, f).is_some())
                        || written.contains_key(id))
            })
        })
        .collect();
    let open = store::open(pool).await?;
    let allowed = |action: &str| engines.access.allows(service, action);
    let read_only =
        |action: &str| format!("{} is read-only", engines.access.of(service).label(action));
    let sender = controller_acts::with(
        Outbox::new(pool.clone(), journal.clone()),
        pool,
        journal,
        engines,
        true,
    );
    let mut tx = journal.begin(pool).await?;
    store::lock_flow(tx.conn(), key).await?;
    if !store::still_removed(tx.conn(), key).await?
        || store::overlapping_flow(tx.conn(), key, service).await?
    {
        return Ok(Vec::new());
    }
    let mut steps = Vec::new();
    for l in &held {
        let id = l["_id"].as_str().unwrap_or_default();
        let on = l["processLibrary"].as_bool() != Some(false);
        let action = if on { LIBRARY_WRITE } else { LIBRARY_REMOVE };
        let mut folders: Vec<String> = folder_of(l).into_iter().collect();
        folders.extend(written.get(id).and_then(folder_of));
        if !on && runs_in(&open, &folders) {
            steps.push(RemovalStep::of(
                DocumentKind::Library,
                id,
                "waiting",
                None,
                Some("A run is open in its folder"),
            ));
            continue;
        }
        if !allowed(action) {
            steps.push(RemovalStep::of(
                DocumentKind::Library,
                id,
                "waiting",
                None,
                Some(read_only(action).as_str()),
            ));
            continue;
        }
        let step = if on {
            let mut document = written.get(id).cloned().unwrap_or_else(|| {
                let mut d = (*l).clone();
                if let Some(m) = d.as_object_mut() {
                    for member in compare::TDARR_OWN {
                        m.remove(member);
                    }
                }
                d
            });
            document["processLibrary"] = json!(false);
            let mut act = new::library_write(
                service,
                None,
                key,
                &root_of(key, id).unwrap_or_default(),
                &document,
                actor,
            );
            act.request["off"] = json!(true);
            removal_act(&sender, &mut tx, act, DocumentKind::Library, id, "off").await?
        } else {
            let act = new::library_remove(service, None, key, id, actor);
            removal_act(&sender, &mut tx, act, DocumentKind::Library, id, "removing").await?
        };
        steps.push(step);
    }
    for flow in &flows {
        let flow = flow.as_str();
        let folders: Vec<String> = written.values().filter_map(folder_of).collect();
        let step = if !held.is_empty() {
            RemovalStep::of(
                DocumentKind::Flow,
                flow,
                "waiting",
                None,
                Some("Its libraries go first"),
            )
        } else if runs_in(&open, &folders) {
            RemovalStep::of(
                DocumentKind::Flow,
                flow,
                "waiting",
                None,
                Some("A run is open in a folder of its libraries"),
            )
        } else if !allowed(FLOW_REMOVE) {
            RemovalStep::of(
                DocumentKind::Flow,
                flow,
                "waiting",
                None,
                Some(read_only(FLOW_REMOVE).as_str()),
            )
        } else {
            let act = new::flow_remove(service, None, key, flow, actor);
            removal_act(&sender, &mut tx, act, DocumentKind::Flow, flow, "removing").await?
        };
        steps.push(step);
    }
    tx.commit().await?;
    Ok(steps)
}

/// A flow's removal in Tdarr carried as far as it goes now: passes of [`removal_pass`], each
/// after the acts of the one before rested, [`WAIT`] at most in all. What is left waits for the
/// setup pass.
pub async fn remove_now(
    pool: &PgPool,
    journal: &Journal,
    engines: &Arc<EngineSet>,
    processor: &Arc<dyn Processor>,
    key: &str,
    actor: &str,
) -> Result<Vec<RemovalStep>, RemovalError> {
    let began = Instant::now();
    let mut steps = removal_pass(pool, journal, engines, processor, key, actor).await?;
    // Off, then removed, then the flow: three passes carry a flow with no open run all the way.
    for _ in 0..3 {
        let sent: Vec<i64> = steps
            .iter()
            .filter(|s| s.sent())
            .filter_map(|s| s.act)
            .collect();
        if sent.is_empty() {
            break;
        }
        for act in sent {
            let left = WAIT.saturating_sub(began.elapsed());
            if left.is_zero() {
                return Ok(steps);
            }
            outbox::rested(pool, act, SETTLE, left).await?;
        }
        steps = removal_pass(pool, journal, engines, processor, key, actor).await?;
    }
    Ok(steps)
}

/// The flows removed whose documents Tdarr still holds: each one's removal carried on, after the
/// setup pass. Answers how many acts went out.
pub async fn carry_removals(
    pool: &PgPool,
    journal: &Journal,
    engines: &Arc<EngineSet>,
    processor: &Arc<dyn Processor>,
) -> Result<usize, RemovalError> {
    if processor.kind() != WORKER {
        return Ok(0);
    }
    let mut sent = 0;
    for key in store::removed_flows(pool).await? {
        if !store::ever_applied(pool, &key, processor.id()).await? {
            continue;
        }
        let steps = removal_pass(pool, journal, engines, processor, &key, "sync").await?;
        sent += steps.iter().filter(|s| s.sent()).count();
    }
    Ok(sent)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn written() -> Documents {
        Documents {
            flow: json!({"_id": "singularr-a", "name": "A (Singularr)", "flowPlugins": [{"id": "input"}]}),
            more: Vec::new(),
            libraries: vec![(
                "plex".to_string(),
                json!({"_id": "singularr-a-plex", "folder": "/q/a", "flowId": "singularr-a"}),
            )],
        }
    }

    #[test]
    fn an_applied_toolkit_graph_still_needs_the_launcher_it_names() {
        let mut docs = written();
        docs.flow["flowPlugins"] = json!([
            {"pluginName":"inputFile"},
            {"pluginName":"runCli","inputsDB":{"customCliPath":"/tools/run"}}
        ]);
        assert!(docs.launcher_matches(Some("/tools/run")));
        assert!(!docs.launcher_matches(None));
        assert!(!docs.launcher_matches(Some("/tools/other")));
        docs.flow["flowPlugins"] = json!([{"pluginName":"runHealthCheck"}]);
        assert!(docs.launcher_matches(None));
        docs.flow["flowPlugins"] = json!([{"pluginName":singularr_core::flow::native::MOVE}]);
        assert!(docs.native());
        assert!(docs.launcher_matches(None));
    }

    #[test]
    fn a_flow_is_missing_available_or_degraded_by_what_tdarr_holds() {
        let w = written();
        let all = Held {
            flow: Some(w.flow.clone()),
            more: BTreeMap::new(),
            libraries: BTreeMap::from([("singularr-a-plex".to_string(), w.libraries[0].1.clone())]),
        };
        assert_eq!(state_of("a", None, Some(&all)), InTdarr::Missing);
        assert_eq!(state_of("a", Some(&w), None), InTdarr::Unknown);
        assert_eq!(state_of("a", Some(&w), Some(&all)), InTdarr::Available);
        // Tdarr's own counters change nothing written.
        let mut counted = all.clone();
        counted.libraries.get_mut("singularr-a-plex").unwrap()["totalTranscodeCount"] = json!(4);
        assert_eq!(state_of("a", Some(&w), Some(&counted)), InTdarr::Available);
        // A library moved in Tdarr: Degraded, at its place.
        let mut moved = all.clone();
        moved.libraries.get_mut("singularr-a-plex").unwrap()["folder"] = json!("/elsewhere");
        assert_eq!(state_of("a", Some(&w), Some(&moved)), InTdarr::Degraded);
        let found = differences("a", &w, &moved);
        assert_eq!(found.len(), 2);
        assert!(found[0].same());
        assert_eq!(
            (found[1].counted, found[1].changes[0].at.as_str()),
            (1, "/folder")
        );
        // The flow gone: Missing.
        let mut gone = all.clone();
        gone.flow = None;
        assert_eq!(state_of("a", Some(&w), Some(&gone)), InTdarr::Missing);
        // A library Tdarr holds of a root no longer written is listed apart, and does not change
        // the state of what was written.
        let mut more = all.clone();
        more.libraries.insert(
            "singularr-a-lib".to_string(),
            json!({"_id": "singularr-a-lib", "folder": "/l/a"}),
        );
        assert_eq!(state_of("a", Some(&w), Some(&more)), InTdarr::Available);
        let found = differences("a", &w, &more);
        assert_eq!(found.len(), 3);
        assert_eq!(
            (
                found[2].written,
                found[2].in_tdarr,
                found[2].root.as_deref()
            ),
            (false, true, Some("lib"))
        );
        assert_eq!(root_of("a", "singularr-a-plex").as_deref(), Some("plex"));
        assert_eq!(root_of("a", "singularr-b-plex"), None);
    }

    /// Finding 11 of review 1: a variant's flow whose removal failed stays in Tdarr with no
    /// library. The setup read names it, so the Tdarr tab and the next Apply read it back, list
    /// it as no longer written, and the Apply removes it. Another flow's variant is never taken.
    #[test]
    fn a_stale_variant_flow_is_taken_from_the_setup_read() {
        let stale = "singularr-a-v0000000c";
        let setup = SetupDocuments {
            flows: vec![
                json!({"_id": "singularr-a", "flowPlugins": []}),
                json!({"_id": stale, "flowPlugins": []}),
                json!({"_id": "singularr-a-b-v0000000d", "flowPlugins": []}),
                json!({"_id": "other", "flowPlugins": []}),
            ],
            libraries: vec![json!({"_id": "singularr-a-v0000000e-plex", "flowId": "x"})],
        };
        assert_eq!(
            setup_variants(&setup, "a"),
            vec![Some("v0000000c".to_string()), Some("v0000000e".to_string())]
        );
        let w = written();
        let variants = variants_of(&w.variants("a"), &setup_variants(&setup, "a"));
        assert!(variants.contains(&Some("v0000000c".to_string())));
        let mut held = Held {
            flow: Some(w.flow.clone()),
            more: BTreeMap::new(),
            libraries: w
                .libraries
                .iter()
                .map(|(_, d)| (d["_id"].as_str().unwrap().to_string(), d.clone()))
                .collect(),
        };
        held.more
            .insert(stale.to_string(), json!({"_id": stale, "flowPlugins": []}));
        let found = differences("a", &w, &held);
        let listed = found
            .iter()
            .find(|d| d.id == stale)
            .expect("the stale flow is listed");
        assert!(listed.document == "flow" && !listed.written && listed.in_tdarr);
        // What was written is all there: the stale flow does not change its state.
        assert_eq!(state_of("a", Some(&w), Some(&held)), InTdarr::Available);
    }

    /// Two variants (S3 of #254): each flow and each library is compared under its own id; the
    /// flow of one variant a former apply wrote is listed as no longer written, and the state of
    /// what is written does not hang on it.
    #[test]
    fn a_flow_of_two_variants_is_compared_flow_by_flow() {
        let (a, b) = ("singularr-a-v0000000a", "singularr-a-v0000000b");
        let w = Documents {
            flow: json!({"_id": a, "flowPlugins": []}),
            more: vec![json!({"_id": b, "flowPlugins": []})],
            libraries: vec![
                (
                    "plex".to_string(),
                    json!({"_id": format!("{a}-plex"), "flowId": a}),
                ),
                (
                    "plex".to_string(),
                    json!({"_id": format!("{b}-plex"), "flowId": b}),
                ),
            ],
        };
        assert_eq!(
            w.variants("a"),
            vec![Some("v0000000a".to_string()), Some("v0000000b".to_string())]
        );
        assert_eq!(w.roots(), vec!["plex"]);
        let second = format!("{b}-plex");
        assert_eq!(w.graph_for("plex", &second, b), w.more.first());
        assert!(w.graph_for("plex", &second, a).is_none());
        assert!(w.graph_for("other", &second, b).is_none());
        let one = written();
        assert_eq!(one.variants("a"), vec![None]);
        assert_ne!(
            w.hash(),
            Documents {
                more: Vec::new(),
                ..w.clone()
            }
            .hash()
        );
        let mut held = Held {
            flow: Some(one.flow.clone()),
            more: BTreeMap::from([
                (a.to_string(), w.flow.clone()),
                (b.to_string(), w.more[0].clone()),
            ]),
            libraries: w
                .libraries
                .iter()
                .map(|(_, d)| (d["_id"].as_str().unwrap().to_string(), d.clone()))
                .collect(),
        };
        assert_eq!(state_of("a", Some(&w), Some(&held)), InTdarr::Available);
        let found = differences("a", &w, &held);
        let listed: Vec<(&str, &str, bool)> = found
            .iter()
            .map(|d| (d.document.as_str(), d.id.as_str(), d.written))
            .collect();
        assert_eq!(
            listed,
            vec![
                ("flow", a, true),
                ("flow", b, true),
                ("library", "singularr-a-v0000000a-plex", true),
                ("library", "singularr-a-v0000000b-plex", true),
                ("flow", "singularr-a", false),
            ]
        );
        assert_eq!(found[2].root.as_deref(), Some("plex"));
        held.more.remove(b);
        assert_eq!(state_of("a", Some(&w), Some(&held)), InTdarr::Missing);
        assert_eq!(
            root_of("a", "singularr-a-v0000000b-plex").as_deref(),
            Some("plex")
        );
        assert_eq!(
            variants_of(&[None], &[Some("v1".into()), None]),
            vec![None, Some("v1".to_string())]
        );
    }

    #[test]
    fn what_is_written_has_one_hash_whatever_the_order_of_its_members() {
        let w = written();
        let mut other = w.clone();
        other.flow = json!({"flowPlugins": [{"id": "input"}], "name": "A (Singularr)", "_id": "singularr-a"});
        assert_eq!(w.hash(), other.hash());
        assert_eq!(w.hash().len(), 64);
        other.flow["name"] = json!("B (Singularr)");
        assert_ne!(w.hash(), other.hash());
        // An apply keeps its libraries with their roots and ids, and gives them back.
        let kept = w.libraries_value();
        assert_eq!(kept[0]["id"], "singularr-a-plex");
        assert_eq!(kept[0]["root"], "plex");
        assert_eq!(
            roots_of(&["plex".into()], &["lib".into(), "plex".into()]),
            vec!["plex", "lib"]
        );
    }
}
