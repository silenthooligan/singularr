//! The step runner's form: Singularr's own plugin in each node, at the version Tdarr has, reading
//! its step in `run.json`. What the plugin does with a step is `crates/singularr-runner`'s.

use serde_json::{Value, json};
use singularr_core::flow::compile::{self, Compiled, Form, Root, STEP_PLUGIN, Target};
use singularr_core::flow::native::Catalog;
use singularr_core::flow::{Flow, FlowError, Installation, StepRunner};
use std::collections::BTreeMap;

fn flow(steps: Value) -> Flow {
    Flow::from_json(json!({"key": "own", "name": "Own", "steps": steps,
                           "output": {"to": "manager"}}))
    .expect("reads")
}

fn made(f: &Flow, installed: Option<&str>) -> Result<Compiled, FlowError> {
    let roots = [Root {
        id: "media".to_string(),
        path: "/srv/queue".to_string(),
        cache: "/srv/cache".to_string(),
        reserved: Vec::new(),
    }];
    let template = json!({"containerFilter": "mkv,mp4"});
    let catalog = Catalog {
        tdarr: "3.10.00".to_string(),
        plugins: installed
            .map(|v| (STEP_PLUGIN.to_string(), v.to_string()))
            .into_iter()
            .collect(),
        inputs: BTreeMap::new(),
    };
    compile::compile(
        f,
        &Target {
            form: Form::Runner,
            launcher: "",
            template: &template,
            roots: &roots,
            catalog: Some(&catalog),
        },
    )
}

/// The steps of a graph: each node's id, plugin, version and inputs.
fn steps(c: &Compiled) -> Vec<Value> {
    c.flow["flowPlugins"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|n| compile::is_step(n))
        .map(|n| json!([n["id"], n["version"], n["inputsDB"]]))
        .collect()
}

#[test]
fn each_step_is_a_node_of_the_installed_plugin_with_its_number() {
    let f = flow(json!([
        {"kind": "check", "when": {"file": {"max_size_gb": 0.05}}, "then": "skip", "reason": "Small"},
        {"kind": "video", "codec": "hevc", "quality": {"cq": 22}, "cap": {"of_source": 0.7}},
        {"kind": "container", "format": "mkv"},
        {"kind": "verify", "health": "quick"}
    ]));
    let c = made(&f, Some("1.2.0")).unwrap();
    // One part was made, so the join puts it with the source's own tracks.
    assert_eq!(
        steps(&c),
        vec![
            json!(["step-0-check", "1.2.0", {"step": "0"}]),
            json!(["step-1-video", "1.2.0", {"step": "1"}]),
            json!(["step-2-join", "1.2.0", {"step": "2"}]),
            json!(["step-3-container", "1.2.0", {"step": "3"}]),
            json!(["step-4-verify", "1.2.0", {"step": "4"}]),
            json!(["step-5-result", "1.2.0", {"step": "5"}]),
        ]
    );
    assert_eq!(
        c.plugins,
        BTreeMap::from([(STEP_PLUGIN.to_string(), "1.2.0".to_string())])
    );
    assert!(c.more.is_empty() && c.libraries.len() == 1);
    // Nothing a person wrote reaches a node: the plugin reads the settings in run.json.
    assert!(!c.flow.to_string().contains("0.7"));
}

#[test]
fn the_form_needs_the_plugin_and_makes_no_quality_search() {
    let video = json!({"kind": "video", "codec": "hevc", "cap": {"of_source": 0.7}});
    let f = flow(json!([video.clone(), {"kind": "verify", "health": "quick"}]));
    assert!(made(&f, None).is_err());
    assert!(made(&f, Some("1.0.0")).is_ok());
    let search = flow(json!([{"kind": "quality_search", "vmaf_pooled": 95.0}, video]));
    let why = made(&search, Some("1.0.0")).unwrap_err().to_string();
    assert!(why.contains("Choose by probe"), "{why}");
}

#[test]
fn a_flow_that_gains_its_join_has_another_hash() {
    let own = flow(json!([{"kind": "video", "codec": "hevc", "cap": {"of_source": 0.7}}]));
    let stock = flow(json!([{"kind": "video", "codec": "hevc"}]));
    assert!(own.joins() && !stock.joins());
    assert_ne!(own.steps_hash(), stock.steps_hash());
    // Video and audio made apart always had one: their hash stays what it was.
    let both = |cap: Value| {
        let mut video = json!({"kind": "video", "codec": "hevc"});
        if !cap.is_null() {
            video["cap"] = cap;
        }
        flow(json!([video, {"kind": "audio", "codec": "copy"}]))
    };
    assert_eq!(
        both(json!({"of_source": 0.7})).steps_hash(),
        both(Value::Null).steps_hash()
    );
}

#[test]
fn the_step_runner_ends_a_draft_and_speech_needs_a_service() {
    let f = flow(json!([{"kind": "audio", "codec": "opus"}]));
    let spoken = flow(json!([{"kind": "audio", "codec": "opus", "asr": true}]));
    let at = Installation {
        runner: StepRunner::Steps,
        ..Installation::default()
    };
    assert!(f.draft(&Installation::default()).is_some());
    assert_eq!(f.draft(&at), None);
    assert!(spoken.draft(&at).is_some());
    let hears = Installation { speech: true, ..at };
    assert_eq!(spoken.draft(&hears), None);
    assert_eq!(spoken.check(&hears), Ok(()));
    // It saves before Tdarr has the step runner, as a draft like any other.
    let before = Installation {
        speech: true,
        ..Installation::default()
    };
    assert_eq!(spoken.check_save(&before), Ok(()));
    assert!(spoken.draft(&before).is_some());
}
