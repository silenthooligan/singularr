//! The native form (`.agent/topics/processing-pipelines.md`, sections 5.1, 7.2 and 10): each step
//! kind compiled to the table's plugins and inputs, against the JSON under `tests/native/`; the
//! catalog's versions in the nodes; variants and their ids; and hostile text that never reaches a
//! plugin input. A test that finds another document than its golden file prints the document it
//! found on one line after `GOLDEN <case>`, so the file can be written from it.

use serde_json::{Value, json};
use singularr_core::flow::compile::{self, Compiled, Form, Root, Target};
use singularr_core::flow::native::{self, Catalog};
use singularr_core::flow::run::{self, Facts};
use singularr_core::flow::{Flow, FlowError, Installation, NEEDS_RUNNER, Refusal, Runs, StepKind};
use std::path::{Path, PathBuf};

fn roots() -> Vec<Root> {
    vec![
        Root {
            id: "media".to_string(),
            path: "/srv/queue".to_string(),
            cache: "/srv/cache".to_string(),
            reserved: Vec::new(),
        },
        Root {
            id: "lib".to_string(),
            path: "/srv/lib/queue".to_string(),
            cache: "/srv/lib/cache".to_string(),
            reserved: Vec::new(),
        },
    ]
}

/// One input as a plugin declares it: its name, its type and the options of a dropdown.
fn input(name: &str, kind: &str, options: &[&str]) -> Value {
    json!({"name": name, "type": kind, "inputUI": {"type": if options.is_empty() { "text" } else { "dropdown" },
                                                 "options": options}})
}

/// The inputs each plugin of the table declares in the Community plugins Tdarr 3.10.00 runs, as
/// their sources (`FlowPluginsTs/CommunityFlowPlugins/...`) declare them.
fn declared(plugin: &str) -> Value {
    let x26x = [
        "veryslow",
        "slower",
        "slow",
        "medium",
        "fast",
        "faster",
        "veryfast",
        "superfast",
        "ultrafast",
    ];
    Value::Array(match plugin {
        native::INPUT => vec![
            input("fileAccessChecks", "boolean", &[]),
            input("pauseNodeIfAccessChecksFail", "boolean", &[]),
        ],
        native::ENCODER => vec![
            input("outputCodec", "string", &["hevc", "h264", "av1"]),
            input("ffmpegPresetEnabled", "boolean", &[]),
            input("ffmpegPreset", "string", &x26x),
            input("ffmpegQualityEnabled", "boolean", &[]),
            input("ffmpegQuality", "number", &[]),
            input("hardwareEncoding", "boolean", &[]),
            input(
                "hardwareType",
                "string",
                &["auto", "nvenc", "rkmpp", "qsv", "vaapi", "videotoolbox"],
            ),
            input("hardwareDecoding", "boolean", &[]),
            input("forceEncoding", "boolean", &[]),
        ],
        native::RESOLUTION => vec![input(
            "targetResolution",
            "string",
            &["480p", "720p", "1080p", "1440p", "4KUHD"],
        )],
        native::REMOVE_STREAM => vec![
            input(
                "codecType",
                "string",
                &["audio", "video", "subtitle", "any"],
            ),
            input("propertyToCheck", "string", &[]),
            input("valuesToRemove", "string", &[]),
            input(
                "condition",
                "string",
                &["includes", "not_includes", "equals", "not_equals"],
            ),
        ],
        native::ENSURE_AUDIO => vec![
            input(
                "audioEncoder",
                "string",
                &[
                    "aac",
                    "ac3",
                    "eac3",
                    "dca",
                    "flac",
                    "libopus",
                    "mp2",
                    "libmp3lame",
                    "truehd",
                ],
            ),
            input("language", "string", &[]),
            input("channels", "number", &["1", "2", "6", "8"]),
            input("enableBitrate", "boolean", &[]),
            input("bitrate", "string", &[]),
            input("enableSamplerate", "boolean", &[]),
            input("samplerate", "string", &[]),
        ],
        native::SET_CONTAINER => vec![
            input("container", "string", &["mkv", "mp4"]),
            input("forceConform", "boolean", &[]),
        ],
        native::HEALTH => vec![
            input("type", "string", &["quick", "thorough"]),
            input(
                "gpuAcceleration",
                "string",
                &["none", "nvenc", "qsv", "vaapi", "videotoolbox"],
            ),
        ],
        _ => Vec::new(),
    })
}

/// Tdarr's catalog: every native plugin with the inputs it declares, the encoder at a version of
/// its own so a node is seen to take the catalog's.
fn catalog() -> Catalog {
    Catalog {
        tdarr: "3.10.00".to_string(),
        plugins: native::PLUGINS
            .iter()
            .map(|p| {
                let v = if *p == native::ENCODER {
                    "2.1.0"
                } else {
                    "1.0.0"
                };
                (p.to_string(), v.to_string())
            })
            .collect(),
        inputs: native::PLUGINS
            .iter()
            .map(|p| (p.to_string(), declared(p)))
            .collect(),
    }
}

fn template() -> Value {
    json!({"containerFilter": "mkv,mp4", "scannerThreadCount": 2, "decisionMaker": {}})
}

fn without_runner(roots: &[Root]) -> Installation<'_> {
    Installation {
        toolkit: false,
        runner: singularr_core::flow::StepRunner::Unavailable,
        speech: false,
        roots,
        folder_libraries: &[],
    }
}

fn flow(steps: Value) -> Flow {
    Flow::from_json(json!({"key": "native", "name": "Native", "steps": steps,
                           "output": {"to": "manager"}}))
    .expect("reads")
}

fn native_compile(f: &Flow, catalog: &Catalog) -> Result<Compiled, FlowError> {
    let roots = roots();
    let template = template();
    compile::compile(
        f,
        &Target {
            form: Form::Native,
            launcher: "",
            template: &template,
            roots: &roots,
            catalog: Some(catalog),
        },
    )
}

fn golden(case: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/native")
        .join(format!("{case}.json"))
}

#[test]
fn the_shipped_templates_compile_on_stock_tdarr() {
    let schema = singularr_core::flow::schema::schema();
    let mut graphs = json!({});
    let r = roots();
    let catalog = catalog();
    let library = template();
    for f in schema.templates {
        f.check_save(&without_runner(&r)).unwrap();
        assert_eq!(f.draft(&without_runner(&r)), None, "{}", f.key);
        // Placement refuses a plan without Verify, even when the worker can compile it.
        assert!(f.verify().is_some(), "{}", f.key);
        let form = if f.native() {
            Form::Native
        } else {
            Form::StockHealth
        };
        let target = Target {
            form,
            launcher: "",
            template: &library,
            roots: &r,
            catalog: Some(&catalog),
        };
        let compiled = compile::compile(f, &target).unwrap();
        let nodes: Vec<_> = compiled.flows().into_iter().map(table).collect();
        assert!(graphs.get(&f.key).is_none());
        graphs[&f.key] = json!(nodes);
    }
    let expected: Value = serde_json::from_str(include_str!("native/templates.json")).unwrap();
    if graphs != expected {
        println!("TEMPLATE_GRAPHS {graphs}");
    }
    assert_eq!(graphs, expected);
}

#[test]
fn templates_skip_files_already_at_the_target() {
    use singularr_core::release::VideoCodec;

    let templates = singularr_core::flow::schema::schema().templates;
    for (key, codec, height, outcome) in [
        ("convert-av1", VideoCodec::Av1, 720, run::SKIP),
        ("convert-av1", VideoCodec::H264, 720, run::RUN),
        ("convert-hevc", VideoCodec::H265, 1080, run::SKIP),
        ("convert-hevc", VideoCodec::Av1, 1080, run::RUN),
        ("downscale-1080p", VideoCodec::H264, 720, run::SKIP),
        ("downscale-1080p", VideoCodec::H264, 1080, run::SKIP),
        ("downscale-1080p", VideoCodec::H264, 2160, run::RUN),
    ] {
        let f = templates.iter().find(|f| f.key == key).unwrap();
        let mut facts = Facts {
            height: Some(height),
            width: Some(height * 16 / 9),
            ..Facts::default()
        };
        facts.release.video_codec = Some(codec);
        let plan = run::plan(f, &facts, &Default::default()).unwrap();
        assert_eq!(plan.outcome, outcome, "{key} at {height}p, {codec:?}");
    }
}

/// The plugins and inputs of a compiled flow's nodes, in order.
fn table(flow: &Value) -> Vec<Value> {
    flow["flowPlugins"]
        .as_array()
        .unwrap()
        .iter()
        .map(|n| json!({"plugin": n["pluginName"], "version": n["version"], "inputs": n["inputsDB"]}))
        .collect()
}

/// Each step kind's flow, with what its graph holds.
fn cases() -> Vec<(&'static str, Value)> {
    vec![
        (
            "video-hevc",
            json!([{"kind": "video", "codec": "hevc", "quality": {"cq": 22}, "preset": "slow",
                    "bit_depth": 10}]),
        ),
        (
            "video-av1",
            json!([{"kind": "video", "codec": "av1", "quality": {"cq": 30}}]),
        ),
        (
            "video-copy",
            json!([{"kind": "video", "codec": "copy"},
                   {"kind": "subtitles", "drop_bitmap": true}]),
        ),
        (
            "audio-added-track",
            json!([{"kind": "audio", "codec": "copy", "lossless": "drop",
                    "compat": {"codec": "eac3", "channels": "5.1", "kbps": 640}}]),
        ),
        (
            "subtitles-by-codec",
            json!([{"kind": "subtitles", "drop_bitmap": true, "keep_text": false}]),
        ),
        (
            "container-mp4",
            json!([{"kind": "subtitles", "drop_bitmap": true},
                   {"kind": "container", "format": "mp4"}]),
        ),
        (
            "health",
            json!([{"kind": "check", "when": {"video_kbps": {"max": 2000}}, "then": "skip",
                    "reason": "Small already"},
                   {"kind": "video", "codec": "hevc", "quality": {"cq": 25}},
                   {"kind": "verify", "health": "quick"}]),
        ),
    ]
}

#[test]
fn each_native_step_kind_compiles_to_the_tables_plugins_and_inputs() {
    let bless = std::env::var_os("SINGULARR_BLESS").is_some();
    let mut wrong = Vec::new();
    for (case, steps) in cases() {
        let f = flow(steps);
        assert!(f.native(), "{case} is native");
        let r = roots();
        assert_eq!(f.check_save(&without_runner(&r)), Ok(()), "{case}");
        assert_eq!(f.draft(&without_runner(&r)), None, "{case} is no draft");
        let c = native_compile(&f, &catalog()).unwrap_or_else(|e| panic!("{case}: {e}"));
        // One variant: today's ids, a flow and a library per root.
        assert_eq!(c.flow["_id"], "singularr-native", "{case}");
        let ids: Vec<&str> = c
            .libraries
            .iter()
            .map(|l| l.library["_id"].as_str().unwrap())
            .collect();
        assert_eq!(
            ids,
            ["singularr-native-media", "singularr-native-lib"],
            "{case}"
        );
        assert!(c.more.is_empty() && c.variants.is_empty(), "{case}");
        // Every node is of the fixed list, at the catalog's version.
        for n in c.flow["flowPlugins"].as_array().unwrap() {
            let plugin = n["pluginName"].as_str().unwrap();
            assert!(native::PLUGINS.contains(&plugin), "{case}: {plugin}");
            assert_eq!(n["version"], catalog().plugins[plugin], "{case}: {plugin}");
            assert_eq!(n["sourceRepo"], "Community");
        }
        assert_eq!(
            c.plugins.contains_key(native::ENCODER),
            case.starts_with("video-h") || case.starts_with("video-a") || case == "health"
        );
        // It ends in the run folder: Move to original directory, never a library's folder.
        let nodes = table(&c.flow);
        assert_eq!(nodes.last().unwrap()["plugin"], native::MOVE, "{case}");
        assert_eq!(nodes[0]["plugin"], native::INPUT, "{case}");
        let got = json!({"nodes": nodes, "libraries": c.libraries.iter().map(|l| &l.library).collect::<Vec<_>>()});
        let path = golden(case);
        if bless {
            std::fs::write(&path, serde_json::to_string_pretty(&got).unwrap() + "\n").unwrap();
            continue;
        }
        let want: Option<Value> = std::fs::read_to_string(&path)
            .ok()
            .and_then(|t| serde_json::from_str(&t).ok());
        if want.as_ref() != Some(&got) {
            println!("GOLDEN {case} {got}");
            wrong.push(case);
        }
    }
    assert!(
        wrong.is_empty(),
        "other documents than tests/native: {wrong:?}"
    );
}

#[test]
fn a_setting_the_native_form_cannot_express_keeps_the_step_runner() {
    let r = roots();
    for (field, step) in [
        (
            "quality",
            json!({"kind": "video", "codec": "hevc", "quality": {"qp": 20}}),
        ),
        (
            "cap",
            json!({"kind": "video", "codec": "hevc", "cap": {"max_kbps": 8000}}),
        ),
        (
            "preset",
            json!({"kind": "video", "codec": "hevc", "preset": "p7"}),
        ),
        (
            "preset",
            json!({"kind": "video", "codec": "av1", "preset": "slow"}),
        ),
        (
            "preset",
            json!({"kind": "video", "codec": "hevc", "by_height": {"2160p": {"preset": "placebo"}}}),
        ),
        ("codec", json!({"kind": "audio", "codec": "opus"})),
        (
            "never_above_source",
            json!({"kind": "audio", "codec": "copy", "never_above_source": true}),
        ),
        (
            "dubs",
            json!({"kind": "audio", "codec": "copy", "dubs": "drop"}),
        ),
        (
            "keep_text",
            json!({"kind": "subtitles", "keep_text": ["eng"]}),
        ),
        // Tdarr's Set video resolution scales up as well as down: a scale for files that may be
        // smaller than its target is the step runner's.
        (
            "scale",
            json!({"kind": "video", "codec": "hevc", "scale": "1080p"}),
        ),
        (
            "scale",
            json!({"kind": "video", "codec": "hevc", "by_height": {"1080p": {"scale": "1080p"}}}),
        ),
        // Tdarr's 10 bit plugin sets the profile main10, which x264 does not take.
        (
            "bit_depth",
            json!({"kind": "video", "codec": "h264", "bit_depth": 10}),
        ),
    ] {
        let f = flow(json!([step]));
        assert_eq!(f.steps[0].runs(), Runs::Runner, "{step}");
        assert_eq!(native::cannot(&f.steps[0]), Some(field), "{step}");
        assert!(!f.native(), "{step}");
        // A draft where no runner is installed: it saves, and Apply refuses it.
        assert_eq!(f.check_save(&without_runner(&r)), Ok(()), "{step}");
        let draft = f.draft(&without_runner(&r)).expect("a draft");
        assert_eq!(draft.to_string(), NEEDS_RUNNER);
        let e = native_compile(&f, &catalog()).unwrap_err();
        assert_eq!(
            e.spot().and_then(|s| s.field).as_deref(),
            Some(field),
            "{step}"
        );
    }
    // Video and audio made by one ffmpeg command need no join: no draft.
    let both = flow(
        json!([{"kind": "video", "codec": "hevc", "quality": {"cq": 23}},
                           {"kind": "audio", "codec": "copy"}]),
    );
    assert!(both.joins() && both.native());
    assert_eq!(both.draft(&without_runner(&r)), None);
}

#[test]
fn a_plugin_missing_from_the_catalog_refuses_the_compile_with_its_id() {
    let f = flow(json!([{"kind": "video", "codec": "hevc", "quality": {"cq": 22}}]));
    let mut c = catalog();
    c.plugins.remove(native::ENCODER);
    let e = native_compile(&f, &c).unwrap_err();
    assert_eq!(
        e.to_string(),
        "Needs the Tdarr plugin ffmpegCommandSetVideoEncoder"
    );
    // No catalog read: nothing is compiled.
    let roots = roots();
    let template = template();
    assert!(
        compile::compile(
            &f,
            &Target {
                form: Form::Native,
                launcher: "",
                template: &template,
                roots: &roots,
                catalog: None,
            },
        )
        .is_err()
    );
}

/// A video step with a quality per override: base cq 24, and `n` conditions of their own.
fn with_conditions(n: usize, by_height: bool) -> Flow {
    let conditions: Vec<Value> = (0..n)
        .map(|i| json!({"when": {"file": {"name": format!("part{i}")}}, "quality": {"cq": 30 + i}}))
        .collect();
    let mut video = json!({"kind": "video", "codec": "hevc", "quality": {"cq": 24}});
    if by_height {
        video["by_height"] = json!({"2160p": {"quality": {"cq": 20}}});
    }
    if n > 0 {
        video["by_condition"] = json!(conditions);
    }
    flow(json!([video]))
}

#[test]
fn variants_are_counted_at_save_named_by_their_settings_and_planned() {
    let r = roots();
    let none = without_runner(&r);
    // One variant: today's ids.
    let one = with_conditions(0, false);
    assert_eq!(native::variants(&one).len(), 1);
    // Two: a flow and a library per root each, named by the variant.
    let two = with_conditions(0, true);
    let all = native::variants(&two);
    assert_eq!(all.len(), 2);
    assert_eq!(two.check_save(&none), Ok(()));
    let c = native_compile(&two, &catalog()).unwrap();
    assert_eq!(c.variants.len(), 2);
    assert_eq!(c.more.len(), 1);
    assert_eq!(c.libraries.len(), 4);
    let (a, b) = (&c.variants[0], &c.variants[1]);
    assert_ne!(a, b);
    assert!(a.starts_with('v') && a.len() == 9);
    assert_eq!(c.flow["_id"], format!("singularr-native-{a}"));
    assert_eq!(c.more[0]["_id"], format!("singularr-native-{b}"));
    let ids: Vec<&str> = c
        .libraries
        .iter()
        .map(|l| l.library["_id"].as_str().unwrap())
        .collect();
    assert_eq!(
        ids,
        [
            format!("singularr-native-{a}-media"),
            format!("singularr-native-{a}-lib"),
            format!("singularr-native-{b}-media"),
            format!("singularr-native-{b}-lib"),
        ]
    );
    // Each variant's library runs its variant's flow; every library watches the flow's folder.
    assert_eq!(c.libraries[2].library["flowId"], c.more[0]["_id"]);
    assert_eq!(c.libraries[0].library["folder"], "/srv/queue/native");
    assert_eq!(c.libraries[2].library["folder"], "/srv/queue/native");
    // The variants' encoders hold each its quality.
    let quality = |f: &Value| {
        f["flowPlugins"]
            .as_array()
            .unwrap()
            .iter()
            .find(|n| n["pluginName"] == native::ENCODER)
            .unwrap()["inputsDB"]["ffmpegQuality"]
            .clone()
    };
    assert_eq!(quality(&c.flow), "24");
    assert_eq!(quality(&c.more[0]), "20");
    // The plan names a file's variant: a 2160p file the second, a 1080p file the first.
    let big = Facts {
        width: Some(3840),
        height: Some(2160),
        ..Facts::default()
    };
    let small = Facts {
        width: Some(1920),
        height: Some(1080),
        ..Facts::default()
    };
    let p = run::plan(&two, &big, &Default::default()).unwrap();
    assert_eq!(p.variant.as_deref(), Some(b.as_str()));
    let p = run::plan(&two, &small, &Default::default()).unwrap();
    assert_eq!(p.variant.as_deref(), Some(a.as_str()));
    assert_eq!(
        run::plan(&one, &small, &Default::default())
            .unwrap()
            .variant,
        None
    );
    // The ids read back.
    assert_eq!(
        compile::library_parts("native", &format!("singularr-native-{b}-lib")),
        Some((Some(b.clone()), "lib".to_string()))
    );
    assert_eq!(
        compile::library_parts("native", "singularr-native-media"),
        Some((None, "media".to_string()))
    );
    assert_eq!(
        compile::flow_variant("native", &format!("singularr-native-{a}")),
        Some(Some(a.clone()))
    );
    assert_eq!(
        compile::flow_variant("native", "singularr-native"),
        Some(None)
    );
    assert_eq!(compile::flow_variant("native", "singularr-other"), None);
    // Eight overrides of their own and the base: nine variants, refused at save.
    let nine = with_conditions(8, false);
    assert_eq!(native::variants(&nine).len(), 9);
    let Err(FlowError::Refused(Refusal::TooManyVariants { step: 1, count: 9 })) =
        nine.check_save(&none)
    else {
        panic!("nine variants are refused");
    };
    assert!(
        nine.check_save(&none)
            .unwrap_err()
            .to_string()
            .starts_with(native::TOO_MANY_VARIANTS)
    );
    // Eight are not; with the step runner nine are not either: its graph reads run.json.
    assert_eq!(with_conditions(7, false).check_save(&none), Ok(()));
    let toolkit = Installation {
        toolkit: true,
        runner: singularr_core::flow::StepRunner::WithSpeech,
        speech: false,
        roots: &r,
        folder_libraries: &[],
    };
    assert_eq!(nine.check_save(&toolkit), Ok(()));
    // Only the native plugins add a compatibility track beside copied audio.
    let copy = flow(
        json!([{"kind":"audio","codec":"copy","compat":{"codec":"aac","channels":"2.0","kbps":192}}]),
    );
    assert_eq!(copy.check_save(&none), Ok(()));
    assert!(copy.draft(&none).is_none());
    assert_eq!(
        copy.check_save(&toolkit)
            .unwrap_err()
            .spot()
            .and_then(|s| s.field)
            .as_deref(),
        Some("compat")
    );
    assert!(
        copy.draft(&toolkit)
            .unwrap()
            .to_string()
            .contains("compatibility")
    );
    // No key ends as a variant's id does.
    let mut odd = one.clone();
    odd.key = "native-v0123abcd".to_string();
    let refused = run::check_stored(&odd).unwrap_err().to_string();
    assert!(refused.contains("New flow"), "{refused}");
    assert!(!refused.contains("Edit the flow"), "{refused}");
    assert_eq!(
        odd.check_save(&none)
            .unwrap_err()
            .spot()
            .and_then(|s| s.field)
            .as_deref(),
        Some("key")
    );
}

/// Text a person writes, built to break out of a document, a command or a path.
const HOSTILE: [&str; 6] = [
    "x\"; rm -rf /",
    "${jndi:x}",
    "`id`",
    "../../etc/passwd",
    "q\u{7}zx",
    "{{{args.inputFileObj._id}}}",
];

#[test]
fn hostile_text_never_reaches_a_plugin_input() {
    let r = roots();
    let none = without_runner(&r);
    for bad in HOSTILE {
        // Kept as data: the flow's name and a check's reason reach no plugin input.
        let mut f = flow(json!([
            {"kind": "check", "when": {"video_kbps": {"max": 2000}}, "then": "skip",
             "reason": bad.replace('\u{7}', "")},
            {"kind": "video", "codec": "hevc", "quality": {"cq": 25}}]));
        f.name = format!("Native {}", bad.replace('\u{7}', ""));
        if f.check_save(&none).is_ok() {
            let c = native_compile(&f, &catalog()).unwrap();
            for n in c.flow["flowPlugins"].as_array().unwrap() {
                let inputs = n["inputsDB"].to_string();
                assert!(
                    !inputs.contains(&bad.replace('\u{7}', "")),
                    "{bad} in {inputs}"
                );
            }
        }
        // Refused at save at their fields: a preset, a language, a name template.
        for (field, step, output) in [
            (
                "preset",
                json!({"kind": "video", "codec": "hevc", "preset": bad}),
                json!({"to": "manager"}),
            ),
            (
                "keep_text",
                json!({"kind": "subtitles", "keep_text": [bad]}),
                json!({"to": "manager"}),
            ),
            (
                "output.name",
                json!({"kind": "video", "codec": "hevc"}),
                json!({"to": "manager", "name": format!("{{title}} {bad}")}),
            ),
        ] {
            let stored = Flow::from_json(json!({"key": "native", "name": "Native",
                                                "steps": [step], "output": output}));
            let Ok(stored) = stored else { continue };
            if field == "output.name" && !bad.contains(['/', '\u{7}']) && !bad.contains('{') {
                // A name template takes quotes and the like as text: it names a file, never an
                // input.
                continue;
            }
            let e = stored.check_save(&none).unwrap_err();
            assert_eq!(
                e.spot().and_then(|s| s.field).as_deref(),
                Some(field),
                "{bad}"
            );
            // A version stored before the checks is refused at the plan, at the same field.
            let Err(run::PlanError::Stored { why, .. }) =
                run::plan(&stored, &Facts::default(), &Default::default())
            else {
                panic!("{bad} at {field} is refused at the plan");
            };
            assert!(why.contains(&format!("`{field}`")), "{why}");
            assert!(why.ends_with("Edit the flow and save it again."), "{why}");
        }
    }
}

#[test]
fn a_stored_value_outside_the_list_is_the_flows_own_not_the_chosen_one() {
    // Stored before S1's checks: a language outside ISO 639-2 under audio settings a person
    // chooses for one run. The plan names the flow's own setting and the remedy.
    let stored = Flow::from_json(json!({"key": "native", "name": "Native",
        "steps": [{"kind": "audio", "codec": "copy",
                   "languages": {"original_and": ["english"]}}],
        "output": {"to": "manager"}}))
    .unwrap();
    let chosen = run::Chosen::from([(
        "audio".to_string(),
        json!({"commentary": "keep"}).as_object().unwrap().clone(),
    )]);
    let Err(run::PlanError::Stored { key, why }) = run::plan(&stored, &Facts::default(), &chosen)
    else {
        panic!("refused");
    };
    // It names the flow, so a list of every flow's plans can say which one it is.
    assert_eq!(key, "native");
    assert!(
        why.starts_with("The flow Native's setting `languages` is refused"),
        "{why}"
    );
    assert!(!why.contains("chosen"), "{why}");
    // A flow saved through the API today plans as it did.
    let fine = flow(
        json!([{"kind": "video", "codec": "hevc", "quality": {"cq": 22}},
                           {"kind": "verify", "health": "quick"}]),
    );
    let p = run::plan(&fine, &Facts::default(), &Default::default()).unwrap();
    assert_eq!(p.outcome, run::RUN);
    assert!(p.steps.iter().any(|s| s.kind == StepKind::Verify));
}

/// Finding 9 of review 1: a scale only for 2160p files is native (each such file is larger than
/// 1080p, so Tdarr's plugin scales it down), in that variant alone; and every input written is
/// held to what the plugin declares in the catalog at the version written.
#[test]
fn each_input_is_held_to_the_plugins_declared_inputs_and_scale_only_scales_down() {
    let f = flow(
        json!([{"kind": "video", "codec": "hevc", "quality": {"cq": 24},
                         "by_height": {"2160p": {"scale": "1080p"}}}]),
    );
    assert!(f.native());
    let c = native_compile(&f, &catalog()).unwrap();
    assert_eq!(c.variants.len(), 2);
    let scaled: Vec<bool> = c
        .flows()
        .iter()
        .map(|d| table(d).iter().any(|n| n["plugin"] == native::RESOLUTION))
        .collect();
    assert_eq!(scaled.iter().filter(|s| **s).count(), 1, "{scaled:?}");
    // A file of the 1080p class (720p is one) plans the variant that does not scale.
    let small = run::plan(
        &f,
        &Facts {
            width: Some(1280),
            height: Some(720),
            ..Facts::default()
        },
        &Default::default(),
    )
    .unwrap();
    let big = run::plan(
        &f,
        &Facts {
            width: Some(3840),
            height: Some(2160),
            ..Facts::default()
        },
        &Default::default(),
    )
    .unwrap();
    let of = |v: &Option<String>| {
        let id = format!("singularr-native-{}", v.as_deref().unwrap());
        c.flows()
            .into_iter()
            .find(|d| d["_id"] == id.as_str())
            .unwrap()
            .clone()
    };
    assert!(
        !table(&of(&small.variant))
            .iter()
            .any(|n| n["plugin"] == native::RESOLUTION)
    );
    assert!(
        table(&of(&big.variant))
            .iter()
            .any(|n| n["plugin"] == native::RESOLUTION)
    );

    // An input the plugin no longer declares, or a value its dropdown does not offer: refused,
    // naming the plugin and the input.
    let hevc = flow(json!([{"kind": "video", "codec": "hevc", "preset": "slow"}]));
    let mut renamed = catalog();
    renamed.inputs.insert(
        native::ENCODER.to_string(),
        Value::Array(
            declared(native::ENCODER)
                .as_array()
                .unwrap()
                .iter()
                .filter(|i| i["name"] != "ffmpegPreset")
                .cloned()
                .collect(),
        ),
    );
    let why = native_compile(&hevc, &renamed).unwrap_err().to_string();
    assert!(
        why.contains("ffmpegCommandSetVideoEncoder 2.1.0 takes no input `ffmpegPreset`"),
        "{why}"
    );
    let mp4 =
        flow(json!([{"kind": "video", "codec": "hevc"}, {"kind": "container", "format": "mp4"}]));
    let mut narrow = catalog();
    narrow.inputs.insert(
        native::SET_CONTAINER.to_string(),
        json!([{"name": "container", "type": "string", "inputUI": {"options": ["mkv"]}},
               {"name": "forceConform", "type": "boolean"}]),
    );
    let why = native_compile(&mp4, &narrow).unwrap_err().to_string();
    assert!(
        why.contains(
            "ffmpegCommandSetContainer 1.0.0 does not take `mp4` for its input `container`"
        ),
        "{why}"
    );
    let mut typed = catalog();
    typed.inputs.insert(
        native::INPUT.to_string(),
        json!([{"name": "fileAccessChecks", "type": "number"},
               {"name": "pauseNodeIfAccessChecksFail", "type": "boolean"}]),
    );
    assert!(native_compile(&hevc, &typed).is_err());
    let mut unread = catalog();
    unread.inputs.remove(native::EXECUTE);
    let why = native_compile(&hevc, &unread).unwrap_err().to_string();
    assert!(why.contains("ffmpegCommandExecute"), "{why}");
    // The encoder runs on the node's CPU: the quality is a constant rate factor there.
    let enc = table(&native_compile(&hevc, &catalog()).unwrap().flow)
        .into_iter()
        .find(|n| n["plugin"] == native::ENCODER)
        .unwrap();
    assert_eq!(enc["inputs"]["hardwareEncoding"], "false");
}

/// Finding 2 of review 1: what the native form wrote is part of what applied means. A setting
/// saved since, or a variant the written flows lack, is not applied until applied again.
#[test]
fn a_native_flow_saved_with_another_quality_is_not_applied_until_applied() {
    let applied = flow(json!([{"kind": "video", "codec": "hevc", "quality": {"cq": 24}}]));
    let written = native_compile(&applied, &catalog()).unwrap();
    assert!(compile::native_written_now(&applied, &written.flows()));
    let saved = flow(json!([{"kind": "video", "codec": "hevc", "quality": {"cq": 30}}]));
    // The steps are the same kinds: the description alone would call it applied.
    assert_eq!(saved.steps_hash(), applied.steps_hash());
    assert!(!compile::native_written_now(&saved, &written.flows()));
    let again = native_compile(&saved, &catalog()).unwrap();
    assert!(compile::native_written_now(&saved, &again.flows()));
    // The catalog's versions are not settings: another version of a plugin is still applied.
    let mut newer = catalog();
    newer
        .plugins
        .insert(native::ENCODER.to_string(), "3.0.0".to_string());
    let other = native_compile(&saved, &newer).unwrap();
    assert!(compile::native_written_now(&saved, &other.flows()));
    // Two variants: a variant the written flows lack is not applied.
    let two = flow(
        json!([{"kind": "video", "codec": "hevc", "quality": {"cq": 24},
                           "by_height": {"2160p": {"codec": "h264"}}}]),
    );
    let both = native_compile(&two, &catalog()).unwrap();
    assert!(compile::native_written_now(&two, &both.flows()));
    assert!(!compile::native_written_now(&two, &[&both.flow]));
    assert!(!compile::native_written_now(&two, &written.flows()));
}

/// Finding 3 of review 1: a native run of a file with Dolby Vision stops where an encoding video
/// step's setting is stop or unset; the toolkit's plan reads as before (its node makes the stop).
#[test]
fn a_dolby_vision_file_stops_a_native_run_that_encodes_video() {
    let f = flow(json!([{"kind": "video", "codec": "hevc", "quality": {"cq": 24}}]));
    let facts = Facts {
        width: Some(3840),
        height: Some(2160),
        dolby_vision_profile: Some(8),
        ..Facts::default()
    };
    let toolkit = run::plan(&f, &facts, &Default::default()).unwrap();
    assert_eq!(toolkit.outcome, run::RUN);
    assert!(!toolkit.native);
    let mut native = toolkit.clone();
    run::hold_native(&mut native, &facts);
    assert!(native.native);
    assert_eq!(native.outcome, run::STOP);
    assert_eq!(
        native.reason.as_deref(),
        Some(format!("{} (profile 8).", run::NATIVE_DOLBY_VISION).as_str())
    );
    // No Dolby Vision, or video copied: it runs.
    let mut plain = run::plan(
        &f,
        &Facts {
            dolby_vision_profile: None,
            ..facts.clone()
        },
        &Default::default(),
    )
    .unwrap();
    run::hold_native(&mut plain, &Facts::default());
    assert_eq!(plain.outcome, run::RUN);
    let copy =
        flow(json!([{"kind": "video", "codec": "copy"}, {"kind": "container", "format": "mkv"}]));
    let mut copied = run::plan(&copy, &facts, &Default::default()).unwrap();
    run::hold_native(&mut copied, &facts);
    assert_eq!(copied.outcome, run::RUN);
}

/// Finding 10 of review 1: Ensure audio stream makes the added track from English audio, else
/// untagged audio, else none; the plan says so for a file with neither.
#[test]
fn the_plan_says_when_no_compatibility_track_will_be_added() {
    let f = flow(json!([{"kind": "audio", "codec": "copy",
                         "compat": {"codec": "aac", "channels": "2.0", "kbps": 192}}]));
    let japanese = Facts {
        audio_languages: vec!["jpn".to_string()],
        ..Facts::default()
    };
    let mut p = run::plan(&f, &japanese, &Default::default()).unwrap();
    run::hold_native(&mut p, &japanese);
    let audio = p.steps.iter().find(|s| s.kind == StepKind::Audio).unwrap();
    let note = audio.note.as_deref().expect("a note");
    assert!(
        note.starts_with("No compatibility track will be added"),
        "{note}"
    );
    assert!(note.ends_with("this file's audio is jpn."), "{note}");
    for fine in [
        Facts {
            audio_languages: vec!["jpn".to_string(), "eng".to_string()],
            ..Facts::default()
        },
        Facts {
            audio_languages: vec!["jpn".to_string()],
            audio_untagged: true,
            ..Facts::default()
        },
    ] {
        let mut p = run::plan(&f, &fine, &Default::default()).unwrap();
        run::hold_native(&mut p, &fine);
        assert!(p.steps.iter().all(|s| s.note.is_none()), "{fine:?}");
    }
    // The toolkit's plan carries no note.
    let toolkit = run::plan(&f, &japanese, &Default::default()).unwrap();
    assert!(toolkit.steps.iter().all(|s| s.note.is_none()));
}

/// Finding 4 of review 1: a variant's flow or library of the flow `a-b` is never the flow `a`'s.
#[test]
fn a_variant_of_the_flow_a_b_is_never_one_of_the_flow_a() {
    let id = "singularr-a-b-v0123abcd";
    assert_eq!(compile::flow_variant("a", id), None);
    assert_eq!(
        compile::flow_variant("a-b", id),
        Some(Some("v0123abcd".to_string()))
    );
    assert_eq!(
        compile::flow_variant("a", "singularr-a-v0123abcd"),
        Some(Some("v0123abcd".to_string()))
    );
    assert_eq!(compile::flow_variant("a", "singularr-a"), Some(None));
    assert_eq!(
        compile::library_parts("a", "singularr-a-b-v0123abcd-media"),
        None
    );
    assert_eq!(
        compile::library_parts("a-b", "singularr-a-b-v0123abcd-media"),
        Some((Some("v0123abcd".to_string()), "media".to_string()))
    );
}
