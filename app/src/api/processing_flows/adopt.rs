//! Read only the settings the compiler can reproduce. Nothing from the worker is
//! accepted as a document to write. The normal compiler builds every document.
use super::*;
use singularr_core::flow::{Quality, compare, native};

fn setting(step: &mut Step, plugin: &str, input: &Value) -> Option<()> {
    match (step, plugin) {
        (Step::Verify(v), native::HEALTH) => {
            v.health = Some(serde_json::from_value(input["type"].clone()).ok()?);
        }
        (Step::Container(c), native::SET_CONTAINER) => {
            c.format = Some(serde_json::from_value(input["container"].clone()).ok()?);
        }
        (Step::Video(v), native::ENCODER) => {
            v.codec = Some(serde_json::from_value(input["outputCodec"].clone()).ok()?);
            v.preset = match input["ffmpegPresetEnabled"].as_str()? {
                "true" => Some(input["ffmpegPreset"].as_str()?.to_owned()),
                "false" => None,
                _ => return None,
            };
            v.quality = match input["ffmpegQualityEnabled"].as_str()? {
                "true" => Some(Quality {
                    cq: Some(input["ffmpegQuality"].as_str()?.parse().ok()?),
                    ..Quality::default()
                }),
                "false" => None,
                _ => return None,
            };
        }
        (Step::Audio(a), native::ENSURE_AUDIO) => {
            let track = a.compat.as_mut()?;
            track.codec = serde_json::from_value(input["audioEncoder"].clone()).ok()?;
            track.kbps = input["bitrate"].as_str()?.strip_suffix('k')?.parse().ok()?;
            track.channels = match input["channels"].as_str()? {
                "1" => "1.0",
                "2" => "2.0",
                "6" => "5.1",
                "8" => "7.1",
                _ => return None,
            }
            .into();
        }
        _ => return None,
    }
    Some(())
}

fn bad_node(i: usize, node: &Value) -> String {
    let plugin = node["pluginName"].as_str().unwrap_or("Missing plugin");
    let name: String = plugin
        .chars()
        .filter(|c| !c.is_control())
        .take(72)
        .collect();
    format!(
        "Node {} ({name}) cannot be represented by the flow editor.",
        i + 1
    )
}

/// A plugin input has a unique owning step. Labels, links and IDs are never
/// inferred. Every changed node must round-trip through the step compiler.
fn read_graph(flow: &mut Flow, original: &Value, live: &Value) -> Result<(), String> {
    let before = original["flowPlugins"]
        .as_array()
        .ok_or("Missing applied graph")?;
    let after = live["flowPlugins"]
        .as_array()
        .ok_or("Missing worker graph")?;
    for i in 0..before.len().max(after.len()) {
        let (Some(a), Some(b)) = (before.get(i), after.get(i)) else {
            return Err(bad_node(i, after.get(i).unwrap_or(&Value::Null)));
        };
        let err = || bad_node(i, b);
        let plugin = b["pluginName"].as_str().ok_or_else(err)?;
        if !native::PLUGINS.contains(&plugin)
            || !compare::same(&compare::differences(a, b, &["inputsDB"]))
        {
            return Err(err());
        }
        let input = &b["inputsDB"];
        if &a["inputsDB"] == input {
            continue;
        }
        let step = flow
            .steps
            .iter_mut()
            .find(|s| {
                matches!(
                    (s, plugin),
                    (Step::Verify(_), native::HEALTH)
                        | (Step::Container(_), native::SET_CONTAINER)
                        | (Step::Video(_), native::ENCODER)
                        | (Step::Audio(_), native::ENSURE_AUDIO)
                )
            })
            .ok_or_else(err)?;
        setting(step, plugin, input).ok_or_else(err)?;
        let encoded = match step {
            Step::Verify(v) => native::health_node(v.health.ok_or_else(err)?),
            Step::Container(c) => native::container_node(Some(c)),
            _ => native::nodes(step)
                .into_iter()
                .find(|n| n.plugin == plugin)
                .ok_or_else(err)?,
        };
        if &encoded.inputs != input || native::cannot(step).is_some() {
            return Err(err());
        }
    }
    if original["flowEdges"] != live["flowEdges"]
        || !compare::same(&compare::differences(original, live, &["flowPlugins"]))
    {
        return Err(
            "The worker changed the connections or flow details. Restore the applied flow first."
                .into(),
        );
    }
    Ok(())
}

pub(super) struct Candidate {
    pub flow: Flow,
    pub docs: Documents,
    pub tdarr: Option<String>,
    pub plugins: Value,
}

pub(super) async fn candidate(
    state: &AppState,
    f: &InForce,
    folder: Option<&Folder>,
    worker: &Arc<dyn Processor>,
    last: &FlowApply,
    held: &Held,
) -> Result<Candidate, String> {
    if flows::origin(&state.settings) == Origin::File {
        return Err("Pinned by the flows folder".into());
    }
    if f.version != Some(last.version) {
        return Err("A newer version is saved. Review it before replacing the worker flow.".into());
    }
    let docs = Documents::of_apply(last);
    let mut flow = f.flow.clone();
    let mut observed = docs.clone();
    for document in std::iter::once(&mut observed.flow).chain(&mut observed.more) {
        let id = document["_id"]
            .as_str()
            .filter(|s| controller_acts::owned(s))
            .ok_or("Unknown worker flow")?;
        let live = held.flow_of(&flow.key, id).ok_or("Missing worker flow")?;
        read_graph(&mut flow, document, live)?;
        for (node, edited) in document["flowPlugins"]
            .as_array_mut()
            .ok_or("Missing graph")?
            .iter_mut()
            .zip(live["flowPlugins"].as_array().ok_or("Missing graph")?)
        {
            node["inputsDB"] = edited["inputsDB"].clone();
        }
    }
    if docs == observed
        || controller::differences(&flow.key, &docs, held)
            .iter()
            .any(|d| !d.written || !d.in_tdarr || (d.document == "library" && !d.same()))
    {
        return Err("Only changes to the applied flow's plugin settings can be adopted.".into());
    }
    let (compiled, tdarr) = written_with(state, &flow, folder, Some(worker)).await?;
    let built = Documents::of_compiled(&compiled);
    // The stock health mode is part of the description's step hash. It is the
    // only derived field that changes when quick becomes thorough or vice versa.
    for old in std::iter::once(&mut observed.flow).chain(&mut observed.more) {
        old["description"] = Value::String(singularr_core::flow::compile::description(
            &flow.key,
            &flow.steps_hash(),
        ));
    }
    if observed != built {
        for (a, b) in observed.flows().zip(built.flows()) {
            if let Some(nodes) = a["flowPlugins"].as_array() {
                for (i, node) in nodes.iter().enumerate() {
                    if node != &b["flowPlugins"][i] {
                        return Err(bad_node(i, node));
                    }
                }
            }
        }
        return Err("The edited settings would change other variants or libraries. Review the flow in the editor.".into());
    }
    Ok(Candidate {
        flow,
        docs: built,
        tdarr,
        plugins: serde_json::to_value(compiled.plugins).unwrap_or_default(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn only_the_reproducible_encoder_settings_are_adopted() {
        let mut flow = Flow::from_json(json!({
            "key": "native", "name": "Native",
            "steps": [{"kind": "video", "codec": "hevc", "quality": {"cq": 25}}],
            "output": {"to": "manager"}
        }))
        .expect("reads");
        let encoder = |f: &Flow| {
            native::nodes(&f.steps[0])
                .into_iter()
                .find(|n| n.plugin == native::ENCODER)
                .expect("encoder")
                .inputs
        };
        let old = json!({"flowPlugins": [{
            "pluginName": native::ENCODER, "version": "1", "inputsDB": encoder(&flow)
        }], "flowEdges": []});
        let mut edited = old.clone();
        edited["flowPlugins"][0]["inputsDB"]["ffmpegQuality"] = json!("23");
        read_graph(&mut flow, &old, &edited).expect("a supported edit");
        assert_eq!(encoder(&flow), edited["flowPlugins"][0]["inputsDB"]);

        let mut extra = edited.clone();
        extra["flowPlugins"][0]["inputsDB"]["extra"] = json!("1");
        assert!(read_graph(&mut flow, &old, &extra).is_err());
        edited["flowPlugins"][0]["version"] = json!("2");
        assert!(read_graph(&mut flow, &old, &edited).is_err());
    }
}
