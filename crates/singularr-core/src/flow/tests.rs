use super::compile::{self, Controller, Form, Root, Target};
use super::words::{self, Setting};
use super::*;
use crate::policy::EvalContext;
use crate::release::{VideoCodec, parse};
use serde_json::json;

/// The contract's example: today's HEVC conversion as a flow file (section 5), with release
/// groups of no installation's own.
const EXAMPLE: &str = r#"
[flow]
key = "convert-hevc"
name = "Convert to HEVC"
applies = { file = { not = { video_codec = ["H265"] } } }

[[step]]
kind = "video"
codec = "hevc"
quality = { cq = 23 }
cap = { of_source = 0.90 }
dolby_vision = "copy"
by_kind.episode.by_height = { "1080p" = { cap = { of_source = 0.90, max_kbps = 6000 } }, "2160p" = { cap = { of_source = 0.90, max_kbps = 16000 } } }

[[step]]
kind = "audio"
default = "original"
codec = "opus"
pass_target = true
never_above_source = true

[[step]]
kind = "subtitles"
drop_bitmap = true
retry_without = true

[[step]]
kind = "verify"
health = "quick"
tracks_agree = { share = 0.02 }
video_coverage = 0.90

[output]
name = "{title} ({year}) {edition} [{quality}][{audio}][{video}]-{group}"
group = ["GRP", "source", "ALT"]
to = "manager"
import_mode = "copy"
"#;

/// Every field a flow file has, set once.
const EVERYTHING: &str = r#"
[flow]
key = "every-field"
name = "Every field"
applies = { file = { resolution = ["2160p"], not = { group = ["TOP"] } }, libraries = ["movies"], managers = ["radarr"], height = { min = 720, max = 2160 }, dolby_vision_profile = [7, 8], video_kbps = { min = 1000 }, bitrate_kbps = { max = 90000 }, container = ["mkv"], audio_languages = ["eng"], default_audio_language = ["jpn"] }
managers = ["radarr", "sonarr"]
roots = ["plex"]
schedule = [{ days = ["sat", "sun"], from = 22, to = 6 }, { from = 1, to = 5 }]
why = { "verify.tracks_agree" = "Seconds here" }

[[step]]
kind = "check"
when = { dolby_vision_profile = [5] }
then = "stop"
reason = "Profile 5"

[[step]]
kind = "quality_search"
vmaf_pooled = 95.0
vmaf_sample = 93.5
cambi_rise = 0.5
ladder = { from = 18, to = 30, start = 23 }

[[step]]
kind = "video"
codec = "hevc"
quality = { cq = 22 }
cap = { of_source = 0.8, max_kbps = 20000 }
bit_depth = 10
preset = "p7"
scale = "1080p"
hdr = "keep"
dolby_vision = "drop_rpu"
by_height."2160p" = { quality = { qp = 20 } }
by_kind.movie = { preset = "p6", by_height = { "1080p" = { cap = { max_kbps = 9000 } } } }

[[step]]
kind = "audio"
default = "keep"
languages = { original_and = ["eng", "fra"] }
codec = "opus"
bitrates = { "2.0" = 160, "5.1" = 512 }
compat = { codec = "ac3", channels = "5.1", kbps = 448 }
pass_target = false
never_above_source = true
commentary = "keep"
lossless = "drop"
asr = false

[[step]]
kind = "subtitles"
keep_text = ["eng"]
drop_bitmap = true
flag_forced = true
retry_without = false

[[step]]
kind = "verify"
health = "thorough"
tracks_agree = 1.5
video_coverage = 0.95
size = { min_share = 0.1, max_share = 1.2 }

[output]
name = { movie = "{title} ({year})-{group}", episode = "{title} S{season}E{episode}-{group}" }
group = [{ group = "TOP", when = { file = { source = ["Remux"] }, bitrate_kbps = { min = 15000 } } }, "GRP", "source", "ALT"]
to = "manager"
after = [{ profile = "HD-1080p" }]
import_mode = "copy"

[[replaces]]
folder = "/srv/queue/movies-1080p"
kind = "movie"
height = "1080p"
why = { "video.quality" = "Decided on 27 Nov" }
"#;

/// A probe that picks one of two encodes, and a name that takes the grainy one with no probe.
const PROBE: &str = r#"
[flow]
key = "master"
name = "Master"

[[step]]
kind = "choose_by_probe"
probe = { codec = "hevc", quality = { cq = 20 } }
threshold_kbps = 10000
grainy_when = { file = { name = "grain" } }

[step.clean]
codec = "hevc"
quality = { qp = 20 }
by_height."1080p" = { quality = { cq = 20 }, cap = { max_kbps = 14000 } }

[step.grainy]
codec = "hevc"
quality = { qp = 20 }
by_height."1080p" = { quality = { vbr_kbps = 10000, peak_kbps = 14000 } }

[[step]]
kind = "verify"
health = "quick"

[output]
group = ["GRP"]
to = "manager"
"#;

fn example() -> Flow {
    Flow::from_toml(EXAMPLE).expect("the example reads")
}

/// The installation's queue roots: the first holds two folders already.
fn roots() -> Vec<Root> {
    vec![
        Root {
            id: "plex".to_string(),
            path: "/srv/media/queue".to_string(),
            cache: "/srv/media/transcode".to_string(),
            reserved: vec!["movies".to_string(), "shows".to_string()],
        },
        Root {
            id: "jellyfin".to_string(),
            path: "/srv/lib/queue/".to_string(),
            cache: "/srv/lib/transcode".to_string(),
            reserved: Vec::new(),
        },
    ]
}

fn with_toolkit(roots: &[Root]) -> Installation<'_> {
    Installation {
        toolkit: true,
        runner: StepRunner::WithSpeech,
        speech: false,
        roots,
        folder_libraries: &[],
    }
}

fn refused(flow: &Flow, at: &Installation<'_>) -> Option<Refusal> {
    match flow.check(at) {
        Err(FlowError::Refused(r)) => Some(r),
        _ => None,
    }
}

fn invalid_text(flow: &Flow) -> String {
    let r = roots();
    match flow.check(&with_toolkit(&r)) {
        Err(FlowError::Invalid(why) | FlowError::At(_, why)) => why,
        other => panic!("not refused as invalid: {other:?}"),
    }
}

#[test]
fn the_contract_s_example_reads_and_every_flow_writes_back_as_it_was() {
    let flow = example();
    assert_eq!(flow.key, "convert-hevc");
    assert_eq!(flow.steps.len(), 4);
    assert_eq!(
        flow.output.group,
        vec![
            Group::Fixed("GRP".to_string()),
            Group::Source,
            Group::Fixed("ALT".to_string())
        ]
    );
    assert_eq!(
        flow.verify().unwrap().tracks_agree,
        Some(Tolerance::Share(0.02))
    );
    for text in [EXAMPLE, EVERYTHING, PROBE] {
        let flow = Flow::from_toml(text).expect("reads");
        let written = flow.to_toml().expect("writes");
        assert_eq!(
            Flow::from_toml(&written).expect("reads back"),
            flow,
            "{written}"
        );
        let json = serde_json::to_value(&flow).unwrap();
        assert_eq!(Flow::from_json(json).unwrap(), flow);
    }
    let every = Flow::from_toml(EVERYTHING).unwrap();
    assert_eq!(
        every.steps.iter().map(|s| s.kind()).collect::<Vec<_>>(),
        vec![
            StepKind::Check,
            StepKind::QualitySearch,
            StepKind::Video,
            StepKind::Audio,
            StepKind::Subtitles,
            StepKind::Verify
        ]
    );
    assert_eq!(every.replaces[0].why["video.quality"], "Decided on 27 Nov");
    assert_eq!(every.why["verify.tracks_agree"], "Seconds here");
    assert_eq!(
        every.verify().unwrap().tracks_agree,
        Some(Tolerance::Seconds(1.5))
    );
    let Step::Video(v) = &every.steps[2] else {
        panic!("a video step");
    };
    assert_eq!(v.bit_depth, Some(BitDepth::Ten));
    let probe = Flow::from_toml(PROBE).unwrap();
    let Step::ChooseByProbe(p) = &probe.steps[0] else {
        panic!("a probe step");
    };
    assert_eq!(
        p.grainy_when.as_ref().and_then(|c| c.file.name.as_deref()),
        Some("grain")
    );
    // The flow language is strict: a field it does not know is refused, a step of no known kind
    // too.
    for wrong in [
        EXAMPLE.replace("cq = 23", "crf = 23"),
        EXAMPLE.replace("kind = \"audio\"", "kind = \"sound\""),
        EXAMPLE.replace("to = \"manager\"", "to = \"manager\"\nbitrate = 1"),
        EXAMPLE.replace("health = \"quick\"", "health = \"fast\""),
        EXAMPLE.replace("{ share = 0.02 }", "{ part = 0.02 }"),
    ] {
        assert!(
            matches!(Flow::from_toml(&wrong), Err(FlowError::Read(_))),
            "{wrong}"
        );
    }
    // Bit depth reads as a word or a number.
    for (text, want) in [
        ("\"source\"", BitDepth::Source),
        ("10", BitDepth::Ten),
        ("\"10\"", BitDepth::Ten),
    ] {
        let flow = Flow::from_toml(&EXAMPLE.replace(
            "quality = { cq = 23 }",
            &format!("quality = {{ cq = 23 }}\nbit_depth = {text}"),
        ))
        .unwrap();
        let Step::Video(v) = &flow.steps[0] else {
            panic!("a video step");
        };
        assert_eq!(v.bit_depth, Some(want));
    }
    assert!(Flow::from_toml(&EXAMPLE.replace("cq = 23 }", "cq = 23 }\nbit_depth = 8")).is_err());
    // Seconds read as a whole number too.
    let whole = Flow::from_toml(&EXAMPLE.replace("{ share = 0.02 }", "2")).unwrap();
    assert_eq!(
        whole.verify().unwrap().tracks_agree,
        Some(Tolerance::Seconds(2.0))
    );
}

#[test]
fn the_example_and_every_field_pass_the_checks_at_save() {
    let r = roots();
    let at = with_toolkit(&r);
    assert_eq!(example().check(&at), Ok(()));
    assert_eq!(Flow::from_toml(EVERYTHING).unwrap().check(&at), Ok(()));
    assert_eq!(Flow::from_toml(PROBE).unwrap().check(&at), Ok(()));
}

#[test]
fn a_smart_step_is_refused_where_no_node_runs_the_toolkit() {
    let r = roots();
    let stock = Installation {
        toolkit: false,
        runner: StepRunner::Unavailable,
        speech: false,
        roots: &r,
        folder_libraries: &[],
    };
    // The example's video caps by the source: a toolkit step.
    assert_eq!(
        refused(&example(), &stock),
        Some(Refusal::SmartWithoutToolkit {
            step: 1,
            kind: StepKind::Video
        })
    );
    // A flow of basic steps alone passes on a stock Tdarr: a check, video at one quality, audio
    // in one codec, image subtitles dropped, the health check.
    let basic = Flow {
        steps: vec![
            Step::Check(Box::new(Check {
                when: Condition {
                    dolby_vision_profile: vec![5],
                    ..Condition::default()
                },
                then: Then::Stop,
                reason: "Profile 5".to_string(),
            })),
            Step::Video(Video {
                codec: Some(Codec::Hevc),
                quality: Some(Quality {
                    cq: Some(23),
                    ..Quality::default()
                }),
                cap: Some(Cap {
                    of_source: None,
                    max_kbps: Some(8000),
                }),
                ..Video::default()
            }),
            Step::Audio(Audio {
                codec: Some(AudioCodec::Opus),
                ..Audio::default()
            }),
            Step::Subtitles(Subtitles {
                drop_bitmap: Some(true),
                ..Subtitles::default()
            }),
            Step::Verify(Verify {
                health: Some(Health::Quick),
                ..Verify::default()
            }),
        ],
        ..example()
    };
    assert_eq!(basic.check(&stock), Ok(()));
    // Each smart setting makes its step a toolkit step.
    let smart = [
        Step::ChooseByProbe(Box::new(ChooseByProbe {
            probe: Video {
                codec: Some(Codec::Hevc),
                quality: Some(Quality {
                    cq: Some(20),
                    ..Quality::default()
                }),
                ..Video::default()
            },
            threshold_kbps: 10000,
            clean: Video {
                codec: Some(Codec::Hevc),
                ..Video::default()
            },
            grainy: Video {
                codec: Some(Codec::Hevc),
                ..Video::default()
            },
            grainy_when: None,
        })),
        Step::Audio(Audio {
            codec: Some(AudioCodec::Opus),
            compat: Some(Compat {
                codec: CompatCodec::Eac3,
                channels: "5.1".to_string(),
                kbps: 640,
            }),
            ..Audio::default()
        }),
        Step::Subtitles(Subtitles {
            flag_forced: Some(true),
            ..Subtitles::default()
        }),
    ];
    for step in smart {
        let kind = step.kind();
        let mut flow = basic.clone();
        flow.steps
            .retain(|s| s.kind() != kind && s.kind() != StepKind::Video);
        flow.steps.push(step);
        // Verify follows every step that makes a part of the output.
        if let Some(at) = flow.steps.iter().position(|s| s.kind() == StepKind::Verify)
            && at + 1 < flow.steps.len()
        {
            let v = flow.steps.remove(at);
            flow.steps.push(v);
        }
        let n = flow.steps.iter().position(|s| s.kind() == kind).unwrap() + 1;
        assert_eq!(
            refused(&flow, &stock),
            Some(Refusal::SmartWithoutToolkit { step: n, kind }),
            "{kind:?}"
        );
        assert_eq!(flow.check(&with_toolkit(&r)), Ok(()), "{kind:?}");
    }
}

/// A hostile or absurd bound of a verify step, as a stored flow can hold it (TOML writes `nan` and
/// `inf`), is refused at save at its own field: a negative, NaN or infinite number, a share above
/// 1 (or above 10 for a size), size bounds out of order or empty.
#[test]
fn a_hostile_verify_bound_is_refused_at_its_field() {
    let flow = |line: &str| {
        Flow::from_toml(&format!(
            r#"
[flow]
key = "v"
name = "V"

[[step]]
kind = "video"
codec = "hevc"
quality = {{ cq = 23 }}

[[step]]
kind = "verify"
{line}

[output]
to = "manager"
"#
        ))
        .unwrap_or_else(|e| panic!("{line}: {e:?}"))
    };
    assert_eq!(spot_of(&flow("tracks_agree = 0.5")), None);
    for (line, field) in [
        ("tracks_agree = -1", "tracks_agree"),
        ("tracks_agree = nan", "tracks_agree"),
        ("tracks_agree = inf", "tracks_agree"),
        ("tracks_agree = 4000", "tracks_agree"),
        ("tracks_agree = { share = 1.5 }", "tracks_agree"),
        ("tracks_agree = { share = -0.1 }", "tracks_agree"),
        ("tracks_agree = { share = nan }", "tracks_agree"),
        ("video_coverage = -0.5", "video_coverage"),
        ("video_coverage = 0", "video_coverage"),
        ("video_coverage = 1.5", "video_coverage"),
        ("video_coverage = nan", "video_coverage"),
        ("size = { min_share = -1 }", "size"),
        ("size = { max_share = nan }", "size"),
        ("size = { max_share = 11 }", "size"),
        ("size = { min_share = 0.9, max_share = 0.2 }", "size"),
        ("size = {}", "size"),
    ] {
        assert_eq!(
            spot_of(&flow(line)),
            Some(spot(Some(2), None, None, Some(field))),
            "{line}"
        );
    }
}

/// A verify step's tracks agree, video coverage and size share are Singularr's at the hand-back:
/// they need no toolkit, so a flow of basic steps with them passes on a stock Tdarr and is no
/// draft for them, and its verify step runs on Tdarr for its health check alone.
#[test]
fn a_verify_step_s_checks_need_no_toolkit() {
    let r = roots();
    let stock = Installation {
        toolkit: false,
        runner: StepRunner::Unavailable,
        speech: false,
        roots: &r,
        folder_libraries: &[],
    };
    let flow = Flow {
        steps: vec![
            Step::Video(Video {
                codec: Some(Codec::Hevc),
                quality: Some(Quality {
                    cq: Some(23),
                    ..Quality::default()
                }),
                ..Video::default()
            }),
            Step::Verify(Verify {
                health: Some(Health::Quick),
                tracks_agree: Some(Tolerance::Share(0.02)),
                video_coverage: Some(0.9),
                size: Some(SizeShare {
                    min_share: Some(0.1),
                    max_share: Some(0.9),
                }),
            }),
        ],
        ..example()
    };
    let verify = &flow.steps[1];
    assert!(!verify.is_smart());
    assert_eq!(verify.runs(), Runs::Tdarr);
    assert_eq!(flow.check(&stock), Ok(()));
    assert_eq!(flow.draft(&stock), None);
    // Without a health check the node has nothing of it to do: Singularr's alone.
    let mut checks_only = flow.clone();
    if let Step::Verify(v) = &mut checks_only.steps[1] {
        v.health = None;
    }
    assert_eq!(checks_only.steps[1].runs(), Runs::Singularr);
    assert_eq!(checks_only.check(&stock), Ok(()));
}

#[test]
fn copied_video_cannot_be_scaled() {
    let r = roots();
    let at = with_toolkit(&r);
    let mut flow = example();
    flow.steps[0] = Step::Video(Video {
        codec: Some(Codec::Copy),
        scale: Some(Scale::P1080),
        ..Video::default()
    });
    assert_eq!(
        refused(&flow, &at),
        Some(Refusal::CopyWithScale { step: 1 })
    );
    // Also when the scale or the copy comes from a height's settings.
    flow.steps[0] = Step::Video(Video {
        codec: Some(Codec::Copy),
        by_height: Some(Box::new(ByHeight {
            p2160: Some(Video {
                scale: Some(Scale::P1080),
                ..Video::default()
            }),
            ..ByHeight::default()
        })),
        ..Video::default()
    });
    assert_eq!(
        refused(&flow, &at),
        Some(Refusal::CopyWithScale { step: 1 })
    );
    flow.steps[0] = Step::Video(Video {
        codec: Some(Codec::Copy),
        ..Video::default()
    });
    assert_eq!(flow.check(&at), Ok(()));
}

#[test]
fn a_quality_search_cannot_sit_beside_dolby_vision_copied() {
    let r = roots();
    let at = with_toolkit(&r);
    let mut flow = example();
    flow.steps.insert(
        0,
        Step::QualitySearch(QualitySearch {
            vmaf_pooled: Some(95.0),
            ..QualitySearch::default()
        }),
    );
    // The example copies Dolby Vision.
    assert_eq!(
        refused(&flow, &at),
        Some(Refusal::QualitySearchWithDolbyVisionCopy { step: 1 })
    );
    let Step::Video(v) = &mut flow.steps[1] else {
        panic!("a video step");
    };
    v.dolby_vision = Some(DolbyVision::DropRpu);
    assert_eq!(flow.check(&at), Ok(()));
}

#[test]
fn a_flow_that_serves_a_folder_library_cannot_import_through_a_manager() {
    let r = roots();
    let folders = vec!["misc".to_string()];
    let at = Installation {
        toolkit: true,
        runner: StepRunner::WithSpeech,
        speech: false,
        roots: &r,
        folder_libraries: &folders,
    };
    // It takes no manager's files.
    let mut flow = example();
    flow.managers = Some(Vec::new());
    assert_eq!(refused(&flow, &at), Some(Refusal::ManagerForFolderLibrary));
    // It names a folder library.
    let mut flow = example();
    flow.applies.libraries = vec!["misc".to_string()];
    assert_eq!(refused(&flow, &at), Some(Refusal::ManagerForFolderLibrary));
    // The same spelling accepted by file selection.
    flow.applies.libraries = vec!["MiSc".to_string()];
    assert_eq!(refused(&flow, &at), Some(Refusal::ManagerForFolderLibrary));
    // In place, it may.
    flow.output.to = To::InPlace;
    flow.output.group = Vec::new();
    flow.output.import_mode = None;
    assert_eq!(flow.check(&at), Ok(()));
    // A library of a manager is no folder library.
    let mut flow = example();
    flow.applies.libraries = vec!["movies".to_string()];
    assert_eq!(flow.check(&at), Ok(()));
}

#[test]
fn a_key_names_no_folder_a_queue_root_it_serves_holds_already() {
    let r = roots();
    let at = with_toolkit(&r);
    let mut flow = example();
    flow.key = "movies".to_string();
    let why = invalid_text(&flow);
    assert!(why.contains("holds already"), "{why}");
    // A flow that serves another root alone may take the name.
    flow.roots = Some(vec!["jellyfin".to_string()]);
    assert_eq!(flow.check(&at), Ok(()));
}

#[test]
fn fields_out_of_their_range_are_refused_with_their_name() {
    let base = example();
    let mut cases: Vec<(Flow, &str)> = Vec::new();
    let mut f = base.clone();
    f.key = "Convert HEVC".to_string();
    cases.push((f, "`key`"));
    let mut f = base.clone();
    f.name = " ".to_string();
    cases.push((f, "`name`"));
    let mut f = base.clone();
    f.steps.clear();
    cases.push((f, "1 to 32 steps"));
    let mut f = base.clone();
    f.roots = Some(vec!["nas".to_string()]);
    cases.push((f, "not a queue root"));
    let mut f = base.clone();
    f.managers = Some((0..65).map(|i| format!("radarr{i}")).collect());
    cases.push((f, "`managers`"));
    let mut f = base.clone();
    f.schedule = vec![Window {
        days: Vec::new(),
        from: 5,
        to: 5,
    }];
    cases.push((f, "schedule window"));
    let mut f = base.clone();
    f.steps.insert(2, f.steps[1].clone());
    cases.push((f, "one audio step at most"));
    // Verify checks what is made before it.
    let mut f = base.clone();
    let verify = f.steps.remove(3);
    f.steps.insert(1, verify);
    cases.push((f, "verify follows every step"));
    let mut f = base.clone();
    f.steps[0] = Step::Video(Video::default());
    cases.push((f, "`codec`"));
    let mut f = base.clone();
    f.steps[0] = Step::Video(Video {
        codec: Some(Codec::Hevc),
        quality: Some(Quality {
            cq: Some(23),
            qp: Some(20),
            ..Quality::default()
        }),
        ..Video::default()
    });
    cases.push((f, "`quality`"));
    let mut f = base.clone();
    f.steps[0] = Step::Video(Video {
        codec: Some(Codec::Hevc),
        quality: Some(Quality {
            vbr_kbps: Some(10000),
            peak_kbps: Some(8000),
            ..Quality::default()
        }),
        ..Video::default()
    });
    cases.push((f, "`peak_kbps`"));
    let mut f = base.clone();
    f.steps[0] = Step::Video(Video {
        codec: Some(Codec::Hevc),
        cap: Some(Cap {
            of_source: Some(1.5),
            max_kbps: None,
        }),
        ..Video::default()
    });
    cases.push((f, "`of_source`"));
    // Copied video takes no quality, also where a height's settings copy it.
    let mut f = base.clone();
    f.steps[0] = Step::Video(Video {
        codec: Some(Codec::Hevc),
        quality: Some(Quality {
            cq: Some(23),
            ..Quality::default()
        }),
        by_height: Some(Box::new(ByHeight {
            p2160: Some(Video {
                codec: Some(Codec::Copy),
                ..Video::default()
            }),
            ..ByHeight::default()
        })),
        ..Video::default()
    });
    cases.push((f, "copied takes no quality"));
    let mut f = base.clone();
    f.steps[1] = Step::Audio(Audio::default());
    cases.push((f, "`codec` is opus or copy"));
    let mut f = base.clone();
    f.steps[1] = Step::Audio(Audio {
        codec: Some(AudioCodec::Opus),
        bitrates: [("surround".to_string(), 640)].into_iter().collect(),
        ..Audio::default()
    });
    cases.push((f, "`bitrates`"));
    let mut f = base.clone();
    f.steps[3] = Step::Verify(Verify::default());
    cases.push((f, "needs a check"));
    let mut f = base.clone();
    f.steps[3] = Step::Verify(Verify {
        tracks_agree: Some(Tolerance::Share(1.5)),
        ..Verify::default()
    });
    cases.push((f, "`tracks_agree.share`"));
    let probe = |grainy_when: Option<Condition>, preset: Option<&str>| {
        Step::ChooseByProbe(Box::new(ChooseByProbe {
            probe: Video {
                codec: Some(Codec::Hevc),
                quality: Some(Quality {
                    cq: Some(20),
                    ..Quality::default()
                }),
                preset: preset.map(str::to_string),
                ..Video::default()
            },
            threshold_kbps: 10000,
            clean: Video {
                codec: Some(Codec::Hevc),
                ..Video::default()
            },
            grainy: Video {
                codec: Some(Codec::Hevc),
                ..Video::default()
            },
            grainy_when,
        }))
    };
    let mut f = base.clone();
    f.steps[0] = probe(None, Some("p7"));
    cases.push((f, "`probe`"));
    let mut f = base.clone();
    f.steps[0] = probe(Some(Condition::default()), None);
    cases.push((f, "`over_when`"));
    // The policy's part of a condition: its pattern reads, its sizes are sizes.
    let mut f = base.clone();
    f.applies.file.name = Some("(unclosed".to_string());
    cases.push((f, "does not read"));
    let mut f = base.clone();
    f.applies.file.min_size_gb = Some(f64::NAN);
    cases.push((f, "0 GiB or more"));
    let mut f = base.clone();
    f.applies.file.min_size_gb = Some(2.0);
    f.applies.file.max_size_gb = Some(1.0);
    cases.push((f, "min_size_gb above"));
    let mut f = base.clone();
    f.output.name = Some(Name::One("{title} {resolution}".to_string()));
    cases.push((f, "`{resolution}` is not a token"));
    // A template's own text: no folder in a name, no hidden file.
    for text in [
        "{title}/{year}",
        "{title} \\ {year}",
        ".{title}",
        " .{title}",
    ] {
        let mut f = base.clone();
        f.output.name = Some(Name::One(text.to_string()));
        cases.push((f, "holds no `/`"));
    }
    let mut f = base.clone();
    f.output.to = To::InPlace;
    cases.push((f, "`import_mode`"));
    let mut f = base.clone();
    f.output.to = To::Folder;
    f.output.import_mode = None;
    cases.push((f, "`to = folder` takes a `folder`"));
    // A release group goes into a file's name: no space and no path separator.
    for word in ["Two words", "a/b", "a\\b"] {
        let mut f = base.clone();
        f.output.group = vec![Group::Fixed(word.to_string())];
        cases.push((f, "`group`"));
    }
    let mut f = base.clone();
    f.replaces = vec![Replaced {
        folder: "relative/path".to_string(),
        kind: None,
        height: None,
        why: BTreeMap::new(),
    }];
    cases.push((f, "`replaces`"));
    let mut f = base.clone();
    f.replaces = (0..65)
        .map(|i| Replaced {
            folder: format!("/srv/queue/{i}"),
            kind: None,
            height: None,
            why: BTreeMap::new(),
        })
        .collect();
    cases.push((f, "`replaces`"));
    for (flow, needle) in cases {
        let why = invalid_text(&flow);
        assert!(why.contains(needle), "`{why}` does not name {needle}");
    }
}

/// The example with its condition `not` inside `not`, this deep.
fn nested(depth: usize) -> String {
    let mut inner = "{ group = [\"GRP\"] }".to_string();
    for _ in 0..depth {
        inner = format!("{{ not = {inner} }}");
    }
    EXAMPLE.replace(
        "applies = { file = { not = { video_codec = [\"H265\"] } } }",
        &format!("applies = {{ file = {inner} }}"),
    )
}

#[test]
fn a_condition_nested_too_deep_is_refused_before_it_is_read() {
    let r = roots();
    let at = with_toolkit(&r);
    let deepest = Flow::from_toml(&nested(DEEPEST_CONDITION)).expect("16 levels read");
    assert_eq!(deepest.check(&at), Ok(()));
    match Flow::from_toml(&nested(DEEPEST_CONDITION + 1)) {
        Err(FlowError::Invalid(why)) => assert!(why.contains("deeper than 16"), "{why}"),
        other => panic!("not refused: {other:?}"),
    }
    // The same in the JSON form.
    let mut json = serde_json::to_value(example()).unwrap();
    let mut condition = json!({"group": ["GRP"]});
    for _ in 0..=DEEPEST_CONDITION {
        condition = json!({ "not": condition });
    }
    json["applies"] = json!({ "file": condition });
    assert!(matches!(
        Flow::from_json(json),
        Err(FlowError::Invalid(why)) if why.contains("deeper than 16")
    ));
    // Before any parser reads it, a text nested deeper than a flow is refused: dotted keys,
    // brackets, `not` and `any` keys in all.
    let dotted = EXAMPLE.replace(
        "applies = { file = { not = { video_codec = [\"H265\"] } } }",
        "applies = { file = { not.not.not.not.not.not.not.not.not.not = { group = [\"GRP\"] } } }",
    );
    let brackets = format!("{EXAMPLE}\nx = {}{}\n", "[".repeat(40), "]".repeat(40));
    let keys = format!("{EXAMPLE}\n{}", "a = { not = 1, any = 2 }\n".repeat(40));
    for text in [dotted, brackets, keys] {
        match Flow::from_toml(&text) {
            Err(FlowError::Read(why)) => assert!(why.contains("nests deeper"), "{why}"),
            other => panic!("not refused: {other:?}"),
        }
    }
    // Strings and comments are no nesting.
    let quoted = EXAMPLE.replace(
        "name = \"Convert to HEVC\"",
        "name = \"Convert. . . . . . . . . . not any [[[[\" # not . . . . . . . . . . [[[[",
    );
    assert!(Flow::from_toml(&quoted).is_ok());
}

#[test]
fn a_file_gets_the_settings_of_its_height_and_kind() {
    let flow = example();
    let cap_of = |h: Option<Height>, k: Option<Kind>| {
        let steps = flow.resolve(h, k);
        let Step::Video(v) = &steps[0] else {
            panic!("a video step");
        };
        assert!(v.by_height.is_none() && v.by_kind.is_none());
        v.cap.unwrap()
    };
    let only_share = Cap {
        of_source: Some(0.9),
        max_kbps: None,
    };
    assert_eq!(cap_of(None, None), only_share);
    assert_eq!(cap_of(Some(Height::P1080), Some(Kind::Movie)), only_share);
    assert_eq!(
        cap_of(Some(Height::P1080), Some(Kind::Episode)),
        Cap {
            of_source: Some(0.9),
            max_kbps: Some(6000)
        }
    );
    assert_eq!(
        cap_of(Some(Height::P2160), Some(Kind::Episode)),
        Cap {
            of_source: Some(0.9),
            max_kbps: Some(16000)
        }
    );
    // A kind's own settings come after the height's, and the kind's height after both.
    let every = Flow::from_toml(EVERYTHING).unwrap();
    let steps = every.resolve(Some(Height::P1080), Some(Kind::Movie));
    let Step::Video(v) = &steps[2] else {
        panic!("a video step");
    };
    assert_eq!(v.preset.as_deref(), Some("p6"));
    assert_eq!(v.cap.unwrap().max_kbps, Some(9000));
    assert_eq!(v.quality.unwrap().cq, Some(22));
    let steps = every.resolve(Some(Height::P2160), Some(Kind::Movie));
    let Step::Video(v) = &steps[2] else {
        panic!("a video step");
    };
    assert_eq!(v.quality.unwrap().qp, Some(20));
    assert_eq!(v.cap.unwrap().max_kbps, Some(20000));
    assert_eq!(Height::of_frame(3840, 1600), Height::P2160);
    assert_eq!(Height::of_frame(1920, 1080), Height::P1080);
    assert_eq!(Height::of_frame(1440, 1800), Height::P2160);
}

#[test]
fn the_steps_hash_names_the_order_and_kinds_of_the_steps() {
    let flow = example();
    assert_eq!(flow.steps_hash(), "36691f90");
    let mut other = flow.clone();
    let Step::Video(v) = &mut other.steps[0] else {
        panic!("a video step");
    };
    v.quality = Some(Quality {
        cq: Some(26),
        ..Quality::default()
    });
    other.name = "Another name".to_string();
    assert_eq!(other.steps_hash(), flow.steps_hash());
    other.steps.swap(0, 1);
    assert_eq!(other.steps_hash(), "268d2918");
    // The health check is the toolkit's, no node of the graph: another one is the same graph.
    let mut thorough = flow.clone();
    let Step::Verify(v) = &mut thorough.steps[3] else {
        panic!("a verify step");
    };
    v.health = Some(Health::Thorough);
    assert_eq!(thorough.steps_hash(), flow.steps_hash());
    let Step::Verify(v) = &mut thorough.steps[3] else {
        panic!("a verify step");
    };
    v.health = None;
    assert_eq!(thorough.steps_hash(), flow.steps_hash());
    // All destinations use the same processing graph ending at Result.
    let mut in_place = flow.clone();
    in_place.output.to = To::InPlace;
    assert_eq!(in_place.steps_hash(), flow.steps_hash());
    let mut to_folder = flow.clone();
    to_folder.output.to = To::Folder;
    assert_eq!(to_folder.steps_hash(), in_place.steps_hash());
}

/// The toolkit's join holds what its steps made and nothing else, so such a file would be silent.
#[test]
fn the_toolkit_refuses_a_flow_that_makes_one_part() {
    let mut flow = example();
    flow.steps.remove(1);
    let (template, roots) = (json!({}), roots());
    let target = Target {
        form: Form::Toolkit,
        launcher: "/toolkit/run",
        template: &template,
        roots: &roots,
        catalog: None,
    };
    let refused = compile::compile(&flow, &target).err().unwrap().to_string();
    assert!(
        refused.contains("a video step and an audio step"),
        "{refused}"
    );
}

#[test]
fn a_run_joins_video_and_audio_after_the_last_step_that_makes_either() {
    let kinds = |flow: &Flow| {
        flow.run_steps()
            .iter()
            .map(|s| s.kind.id())
            .collect::<Vec<_>>()
            .join(",")
    };
    let flow = example();
    assert_eq!(kinds(&flow), "video,audio,subtitles,join,verify,result");
    let steps = flow.run_steps();
    assert_eq!(steps[3].step, None);
    assert_eq!(steps[4].step, Some(3));
    assert_eq!(steps[5].index, 5);
    // No verify: the join is last before the result.
    let mut no_verify = flow.clone();
    no_verify.steps.pop();
    assert_eq!(kinds(&no_verify), "video,audio,subtitles,join,result");
    // A check after the last step that makes a part: the join comes before it.
    let mut checked = no_verify.clone();
    checked.steps.push(Step::Check(Box::new(Check {
        when: Condition {
            dolby_vision_profile: vec![5],
            ..Condition::default()
        },
        then: Then::Stop,
        reason: "Profile 5".to_string(),
    })));
    assert_eq!(kinds(&checked), "video,audio,subtitles,join,check,result");
    // Video made and no audio step: the join takes the sound from the source.
    let mut video_only = flow.clone();
    video_only.steps.remove(1);
    assert_eq!(kinds(&video_only), "video,subtitles,join,verify,result");
    assert_ne!(video_only.steps_hash(), flow.steps_hash());
    for to in [To::InPlace, To::Folder] {
        let mut placed = flow.clone();
        placed.output.to = to;
        assert_eq!(kinds(&placed), "video,audio,subtitles,join,verify,result");
        assert_eq!(placed.steps_hash(), flow.steps_hash());
    }
}

fn value(settings: &[Setting], key: &str) -> Option<String> {
    settings
        .iter()
        .find(|s| s.key == key)
        .map(|s| s.value.clone())
}

#[test]
fn settings_read_in_words_one_per_key() {
    let flow = example();
    let s = words::settings(&flow, Some(Height::P1080), Some(Kind::Episode));
    assert_eq!(value(&s, "video.codec").as_deref(), Some("hevc"));
    assert_eq!(value(&s, "video.quality").as_deref(), Some("cq 23"));
    assert_eq!(
        value(&s, "video.cap").as_deref(),
        Some("0.90 of source, 6000 kbps")
    );
    assert_eq!(value(&s, "video.dolby_vision").as_deref(), Some("copy"));
    // The example takes no file already in HEVC: its video step never encodes one again.
    assert_eq!(value(&s, "video.same_codec"), None);
    assert_eq!(value(&s, "audio.pass_target").as_deref(), Some("yes"));
    assert_eq!(
        value(&s, "verify.tracks_agree").as_deref(),
        Some("2% of the longest track")
    );
    assert_eq!(value(&s, "verify.video_coverage").as_deref(), Some("0.90"));
    assert_eq!(
        value(&s, "output.group").as_deref(),
        Some("GRP, source, ALT")
    );
    assert_eq!(value(&s, "output.import_mode").as_deref(), Some("copy"));
    let mut keys: Vec<&str> = s.iter().map(|s| s.key.as_str()).collect();
    let all = keys.len();
    keys.sort_unstable();
    keys.dedup();
    assert_eq!(keys.len(), all, "a key twice");
    // Two size checks, one for every file and one at 2160p, read as the one that holds.
    let mut sized = flow.clone();
    for (max, resolution) in [
        (0.048828125, Vec::new()),
        (0.09765625, vec![Resolution::R2160]),
    ] {
        sized.steps.insert(
            0,
            Step::Check(Box::new(Check {
                when: Condition {
                    file: crate::policy::Condition {
                        max_size_gb: Some(max),
                        resolution,
                        ..crate::policy::Condition::default()
                    },
                    ..Condition::default()
                },
                then: Then::Skip,
                reason: "Small".to_string(),
            })),
        );
    }
    let at = |h| value(&words::settings(&sized, Some(h), None), "check.size");
    assert_eq!(at(Height::P1080).as_deref(), Some("skip, at most 50 MiB"));
    assert_eq!(at(Height::P2160).as_deref(), Some("skip, at most 100 MiB"));
    // Numbers keep every decimal a setting has, up to six.
    assert_eq!(words::size(1.5), "1.5 GiB");
    assert_eq!(words::size(0.05), "51.2 MiB");
    assert_eq!(words::number(2.0), "2");
    assert_eq!(words::number(0.5), "0.5");
    assert_eq!(words::share(0.9), "0.90");
    assert_eq!(words::share(0.904), "0.904");
    assert_eq!(words::share(1.0), "1.00");
    assert_eq!(words::tolerance(&Tolerance::Seconds(0.5)), "0.5 s");
    // Two values compare as numbers: alike only when their numbers are.
    assert!(words::same("0.90 of source", "0.9 of source"));
    assert!(!words::same("0.904 of source", "0.90 of source"));
    assert!(words::same("eac3 5.1 640 kbps", "eac3 5.1 640 kbps"));
    assert!(!words::same("cq 23", "cq 24"));
    assert!(!words::same("cq 23", "qp 23"));
    // A condition in words, and the empty one.
    assert_eq!(words::condition(&flow.applies), "not (video hevc)");
    assert_eq!(words::condition(&Condition::default()), "every file");
    let every = Flow::from_toml(EVERYTHING).unwrap();
    let s = words::settings(&every, Some(Height::P1080), Some(Kind::Movie));
    assert_eq!(
        value(&s, "output.group").as_deref(),
        Some("TOP (source Remux, bitrate at least 15000 kbps), GRP, source, ALT")
    );
    assert_eq!(
        value(&s, "audio.languages").as_deref(),
        Some("original and eng, fra")
    );
    assert_eq!(
        value(&s, "check.dolby_vision_profile").as_deref(),
        Some("stop, profile 5")
    );
    assert_eq!(value(&s, "verify.tracks_agree").as_deref(), Some("1.5 s"));
    // That flow takes any codec, so a file already in HEVC is encoded again.
    assert_eq!(value(&s, "video.same_codec").as_deref(), Some("encode"));
    // A probe says which files take the grainy settings without it.
    let probe = Flow::from_toml(PROBE).unwrap();
    let s = words::settings(&probe, Some(Height::P1080), None);
    assert_eq!(
        value(&s, "probe.grainy_when").as_deref(),
        Some("name has grain")
    );
    assert_eq!(
        value(&s, "grainy.quality").as_deref(),
        Some("vbr 10000 kbps, peak 14000 kbps")
    );
}

/// Whether a condition holds for a file of this name, and nothing else known of it.
fn holds(c: &Condition, name: &str) -> bool {
    let release = parse(name);
    let ctx = EvalContext::default();
    let facts = FileFacts {
        release: &release,
        ctx: &ctx,
        library: None,
        manager: None,
        height: None,
        dolby_vision_profile: None,
        video_kbps: None,
        bitrate_kbps: None,
        container: None,
        audio_languages: &[],
        default_audio_language: None,
    };
    c.matches(&facts).is_some()
}

#[test]
fn a_name_check_reads_alike_with_tdarr_s_only_when_it_matches_alike() {
    let named = |pattern: &str| Condition {
        file: crate::policy::Condition {
            name: Some(pattern.to_string()),
            ..crate::policy::Condition::default()
        },
        ..Condition::default()
    };
    // A pattern matches in any case: a mark of three letters finds a title that holds them.
    assert!(holds(&named("ENC"), "Encanto (2021).mkv"));
    // The mark the output's name ends with, letter for letter, finds the marked file alone.
    let mark = named(r"(?-i)-ENC(\.[^.]+)?$");
    assert!(!holds(&mark, "Encanto (2021).mkv"));
    assert!(holds(&mark, "Encanto (2021)-ENC.mkv"));
    assert!(holds(&mark, "Encanto (2021)-ENC"));
    assert!(!holds(&mark, "Encanto (2021)-enc.mkv"));
    // Tdarr's check holds when the name holds a term letter for letter: its terms read as such
    // a pattern, so they read alike with a flow's only when they match alike.
    assert_eq!(words::literal_pattern("ENC, OLD"), "(?-i)ENC|OLD");
    assert_ne!(
        words::check_name(&words::literal_pattern("ENC"), Then::Skip),
        words::check_name("ENC", Then::Skip)
    );
}

#[test]
fn a_condition_holds_on_the_facts_a_file_has() {
    let release = parse("Movie (1999) [Bluray-2160p][DV HDR10][TrueHD Atmos 7.1][HEVC]-GRP.mkv");
    let ctx = EvalContext::default();
    let languages = vec!["eng".to_string(), "jpn".to_string()];
    let facts = FileFacts {
        release: &release,
        ctx: &ctx,
        library: Some("movies-4k"),
        manager: Some("radarr"),
        height: Some(1600),
        dolby_vision_profile: Some(5),
        video_kbps: Some(52000),
        bitrate_kbps: Some(60000),
        container: Some("mkv"),
        audio_languages: &languages,
        default_audio_language: Some("eng"),
    };
    let profile_5 = Condition {
        dolby_vision_profile: vec![5],
        ..Condition::default()
    };
    assert_eq!(
        profile_5.matches(&facts).as_deref(),
        Some("Dolby Vision profile 5")
    );
    let tall = Condition {
        height: Some(Range {
            min: Some(2000),
            max: None,
        }),
        ..Condition::default()
    };
    assert_eq!(tall.matches(&facts), None);
    let mixed = Condition {
        file: crate::policy::Condition {
            video_codec: vec![VideoCodec::H265],
            ..crate::policy::Condition::default()
        },
        libraries: vec!["movies-4k".to_string()],
        audio_languages: vec!["JPN".to_string()],
        container: vec!["mkv".to_string()],
        ..Condition::default()
    };
    let why = mixed.matches(&facts).expect("matches");
    assert!(why.starts_with("library movies-4k"), "{why}");
    assert!(why.contains("audio jpn") && why.contains("H265"), "{why}");
    // A fact that is not known matches nothing that asks for it.
    let unknown = FileFacts {
        dolby_vision_profile: None,
        ..facts
    };
    assert_eq!(profile_5.matches(&unknown), None);
    assert_eq!(
        Condition::default().matches(&facts).as_deref(),
        Some("always")
    );
}

#[test]
fn a_schedule_window_holds_its_hours_and_may_run_past_midnight() {
    let w = Window {
        days: vec![Day::Sat],
        from: 22,
        to: 6,
    };
    assert!(w.holds(Day::Sat, 23) && w.holds(Day::Sat, 2));
    assert!(!w.holds(Day::Sat, 12) && !w.holds(Day::Fri, 23));
    let day = Window {
        days: Vec::new(),
        from: 9,
        to: 17,
    };
    assert!(day.holds(Day::Mon, 9) && !day.holds(Day::Mon, 17));
}

#[test]
fn templates_name_known_tokens_alone() {
    assert_eq!(
        template_tokens("{title} ({year})-{group}"),
        Ok(vec!["title", "year", "group"])
    );
    assert!(template_tokens("{title").is_err());
    assert!(template_tokens("title}").is_err());
    assert!(template_tokens("{ti{tle}").is_err());
    assert!(template_tokens("{resolution}").is_err());
    assert_eq!(template_tokens("plain"), Ok(Vec::new()));
    assert_eq!(
        template_text("{title} ({year}) [{video} HUSH]-[{group}]"),
        " () [ HUSH]-[]"
    );
    assert_eq!(template_text("a {b"), "a ");
}

#[test]
fn stock_health_checks_compile_only_the_verified_native_graph() {
    let template = json!({"decisionMaker":{"settingsPlugin":true},"folderToFolderConversion":true,
        "folderToFolderConversionDeleteSource":true,"copyIfConditionsMet":true});
    let roots = roots();
    let target = Target {
        form: Form::StockHealth,
        launcher: "",
        roots: &roots[..1],
        template: &template,
        catalog: None,
    };
    let make = |mode| {
        Flow::from_json(json!({"key":"health","name":"Check health",
        "steps":[{"kind":"verify","health":mode}],"output":{"to":"check_only"}}))
        .unwrap()
    };
    let mut hashes = Vec::new();
    for mode in ["quick", "thorough"] {
        let flow = make(mode);
        flow.check(&Installation {
            toolkit: false,
            runner: StepRunner::Unavailable,
            speech: false,
            roots: &roots,
            folder_libraries: &[],
        })
        .unwrap();
        let compiled = compile::compile(&flow, &target).unwrap();
        let nodes = compiled.flow["flowPlugins"].as_array().unwrap();
        assert_eq!(nodes.len(), 2);
        assert_eq!(nodes[0]["pluginName"], "inputFile");
        assert_eq!(
            nodes[0]["inputsDB"],
            json!({"fileAccessChecks":"false","pauseNodeIfAccessChecksFail":"false"})
        );
        assert_eq!(nodes[1]["pluginName"], "runHealthCheck");
        assert_eq!(
            nodes[1]["inputsDB"],
            json!({"type":mode,"gpuAcceleration":"none"})
        );
        assert!(
            nodes
                .iter()
                .all(|n| n["sourceRepo"] == "Community" && n["version"] == "1.0.0")
        );
        assert_eq!(
            compiled.flow["flowEdges"],
            json!([{"id":"e1","source":"input","sourceHandle":"1","target":nodes[1]["id"]}])
        );
        let lib = &compiled.libraries[0].library;
        for key in [
            "processHealthChecks",
            "folderToFolderConversion",
            "folderToFolderConversionDeleteSource",
            "copyIfConditionsMet",
        ] {
            assert_eq!(lib[key], false, "{key}");
        }
        assert_eq!(lib["processTranscodes"], true);
        assert_eq!(lib["decisionMaker"]["settingsPlugin"], false);
        assert_eq!(lib["decisionMaker"]["settingsFlows"], true);
        assert_eq!(flow.run_steps().len(), 1);
        hashes.push(compiled.steps_hash);
    }
    assert_ne!(hashes[0], hashes[1]);
    assert!(
        compile::compile(
            &make("quick"),
            &Target {
                roots: &[],
                ..target
            }
        )
        .is_err()
    );
    assert!(
        compile::compile(
            &make("quick"),
            &Target {
                template: &json!({"decisionMaker":false}),
                ..target
            }
        )
        .is_err()
    );
    assert!(compile::compile(&example(), &target).is_err());
}

#[test]
fn the_compiler_writes_one_flow_and_a_library_per_root() {
    let flow = example();
    let template = json!({
        "_id": "abc", "name": "Old", "folder": "/old", "flowId": "old", "cache": "/old/cache",
        "containerFilter": "mkv,mp4", "folderWatching": true, "scanOnStart": true,
        "scheduledScanFindNew": true, "holdNewFiles": true, "foldersToIgnore": "sample,trailer",
        "processLibrary": false, "output": "/elsewhere", "totalTranscodeCount": 9.0,
        "sizeDiff": 1.5, "scanFound": "Files found:3", "createdAt": 1,
        "decisionMaker": {"settingsFlows": false, "settingsPlugin": true},
        "processHealthChecks": true, "priority": 4,
    });
    let roots = roots();
    let target = Target {
        form: Form::Toolkit,
        launcher: "/toolkit/run",
        template: &template,
        roots: &roots,
        catalog: None,
    };
    let out = compile::compile(&flow, &target).expect("compiles");
    let f = &out.flow;
    assert_eq!(f["_id"], "singularr-convert-hevc");
    assert_eq!(f["name"], "Convert to HEVC (Singularr)");
    assert_eq!(
        f["description"],
        "Singularr flow convert-hevc, steps 36691f90"
    );
    let nodes = f["flowPlugins"].as_array().unwrap();
    let names: Vec<&str> = nodes.iter().map(|n| n["name"].as_str().unwrap()).collect();
    assert_eq!(
        names,
        vec![
            "Input",
            "Video",
            "Audio",
            "Subtitles",
            "Join",
            "Verify",
            "Result"
        ]
    );
    // One column, 150 px apart, each step a toolkit node with its index.
    for (i, n) in nodes.iter().enumerate() {
        assert_eq!(n["position"], json!({"x": 0, "y": 150 * i}));
    }
    let video = &nodes[1]["inputsDB"];
    assert_eq!(nodes[1]["pluginName"], "runCli");
    assert_eq!(video["customCliPath"], "/toolkit/run");
    assert_eq!(video["useCustomCliPath"], "true");
    assert_eq!(
        video["cliArguments"],
        "step 0 --file \"{{{args.originalLibraryFile._id}}}\""
    );
    // No step makes an output file of Tdarr's, Result included: the working file stays the
    // queue file, and the graph ends at Result, with no health check and no Set Original File.
    for n in &nodes[1..] {
        let inputs = &n["inputsDB"];
        assert_eq!(n["pluginName"], "runCli", "{n}");
        assert_eq!(inputs["outputFileBecomesWorkingFile"], "false", "{n}");
        assert_eq!(inputs["doesCommandCreateOutputFile"], "false", "{n}");
        assert_eq!(inputs["userOutputFilePath"], "", "{n}");
    }
    assert_eq!(
        nodes[6]["inputsDB"]["cliArguments"],
        "step 5 --file \"{{{args.originalLibraryFile._id}}}\""
    );
    let mut placed = flow.clone();
    placed.output.to = To::InPlace;
    let out = compile::compile(&placed, &target).unwrap();
    assert_eq!(out.flow["flowPlugins"], f["flowPlugins"]);
    assert_eq!(out.flow["flowEdges"], f["flowEdges"]);
    assert_eq!(out.steps_hash, flow.steps_hash());
    assert_eq!(nodes.last().unwrap()["name"], "Result");
    let edges = f["flowEdges"].as_array().unwrap();
    assert_eq!(edges.len(), nodes.len() - 1);
    for (e, pair) in edges.iter().zip(nodes.windows(2)) {
        assert_eq!(e["source"], pair[0]["id"]);
        assert_eq!(e["target"], pair[1]["id"]);
        assert_eq!(e["sourceHandle"], "1");
    }
    // A library per root: the template's, with the compiler's fields.
    assert_eq!(out.libraries.len(), 2);
    let lib = &out.libraries[1].library;
    assert_eq!(out.libraries[1].root, "jellyfin");
    assert_eq!(lib["_id"], "singularr-convert-hevc-jellyfin");
    assert_eq!(lib["name"], "Convert to HEVC (Singularr)");
    assert_eq!(lib["folder"], "/srv/lib/queue/convert-hevc");
    assert_eq!(lib["cache"], "/srv/lib/transcode");
    assert_eq!(lib["output"], ".");
    assert_eq!(lib["flowId"], "singularr-convert-hevc");
    assert_eq!(lib["containerFilter"], "mkv,mp4");
    // Files reach it as Singularr sends them: no watching, no scan, no hold, no work files.
    assert_eq!(lib["folderWatching"], false);
    assert_eq!(lib["scanOnStart"], false);
    assert_eq!(lib["scheduledScanFindNew"], false);
    assert_eq!(lib["holdNewFiles"], false);
    assert_eq!(lib["foldersToIgnore"], "/work/");
    assert_eq!(lib["processLibrary"], true);
    // The toolkit's verify does the health check, not Tdarr.
    assert_eq!(lib["processHealthChecks"], false);
    assert_eq!(lib["priority"], 4);
    assert_eq!(lib["decisionMaker"]["settingsFlows"], true);
    assert_eq!(lib["decisionMaker"]["settingsPlugin"], false);
    for gone in ["totalTranscodeCount", "sizeDiff", "scanFound", "createdAt"] {
        assert!(lib.get(gone).is_none(), "{gone}");
    }
    let schedule = lib["schedule"].as_array().unwrap();
    assert_eq!(schedule.len(), 168);
    assert_eq!(schedule[0], json!({"_id": "Sun:00-01", "checked": true}));
    assert_eq!(schedule[23]["_id"], "Sun:23-00");
    assert_eq!(schedule[4 * 24]["_id"], "Thur:00-01");
    // A flow that names its roots gets those alone; a schedule checks its hours alone.
    let mut plex_only = flow.clone();
    plex_only.roots = Some(vec!["plex".to_string()]);
    plex_only.schedule = vec![Window {
        days: vec![Day::Sun],
        from: 1,
        to: 3,
    }];
    let out = compile::compile(&plex_only, &target).unwrap();
    assert_eq!(out.libraries.len(), 1);
    let checked: Vec<&str> = out.libraries[0].library["schedule"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|s| s["checked"] == true)
        .map(|s| s["_id"].as_str().unwrap())
        .collect();
    assert_eq!(checked, vec!["Sun:01-02", "Sun:02-03"]);
    plex_only.roots = Some(vec!["nas".to_string()]);
    assert!(compile::compile(&plex_only, &target).is_err());
    // Settings stay out of the documents: a save of another quality writes the same ones.
    let mut other = flow.clone();
    let Step::Video(v) = &mut other.steps[0] else {
        panic!("a video step");
    };
    v.quality = Some(Quality {
        cq: Some(30),
        ..Quality::default()
    });
    let again = compile::compile(&other, &target).unwrap();
    let first = compile::compile(&flow, &target).unwrap();
    assert_eq!(again, first);
    // The health check is the toolkit's: another one writes the same documents and hash.
    let mut thorough = flow.clone();
    let Step::Verify(v) = &mut thorough.steps[3] else {
        panic!("a verify step");
    };
    v.health = Some(Health::Thorough);
    let other = compile::compile(&thorough, &target).unwrap();
    assert_eq!(other, first);
    // Another order of the steps is another graph and another hash.
    let mut swapped = flow.clone();
    swapped.steps.swap(0, 1);
    let other = compile::compile(&swapped, &target).unwrap();
    assert_ne!(other.flow, first.flow);
    assert_ne!(other.steps_hash, first.steps_hash);
    // A template is a library without its own fields, counters and history.
    let t = compile::template_of(&template).unwrap();
    for gone in [
        "_id",
        "name",
        "folder",
        "flowId",
        "cache",
        "sizeDiff",
        "createdAt",
    ] {
        assert!(t.get(gone).is_none(), "{gone}");
    }
    assert_eq!(t["containerFilter"], "mkv,mp4");
}

#[test]
fn a_controller_file_names_its_launcher_template_and_roots() {
    let c = Controller::from_toml(
        r#"
launcher = "/toolkit/run"
library_template = "_tdarr-library.json"

[[root]]
id = "plex"
path = "/srv/media/queue"
cache = "/srv/media/transcode"
reserved = ["movies", "shows"]

[profile_roots]
"HD-1080p" = "/srv/media/movies"
"#,
    )
    .unwrap();
    assert_eq!(
        c.profile_roots.get("HD-1080p").map(String::as_str),
        Some("/srv/media/movies")
    );
    assert_eq!(c.launcher.as_deref(), Some("/toolkit/run"));
    assert_eq!(c.root_ids(), vec!["plex".to_string()]);
    assert_eq!(c.roots[0].reserved, vec!["movies", "shows"]);
    for wrong in [
        "[[root]]\nid = \"Plex\"\npath = \"/a\"\ncache = \"/b\"\n",
        // A hyphen in a root's id would let two flows and roots make one library id.
        "[[root]]\nid = \"media-1\"\npath = \"/a\"\ncache = \"/b\"\n",
        "[[root]]\nid = \"plex\"\npath = \"a\"\ncache = \"/b\"\n",
        "[[root]]\nid = \"plex\"\npath = \"/a\"\ncache = \"/b\"\nreserved = [\"a/b\"]\n",
        "launcher = \"toolkit\"\n",
        "launch = \"/toolkit/run\"\n",
        // The template is a file beside the controller file.
        "library_template = \"../library.json\"\n",
        "library_template = \"/etc/library.json\"\n",
        "library_template = \"sub/library.json\"\n",
        // A profile's root folder is an absolute path.
        "[profile_roots]\n\"HD-1080p\" = \"movies\"\n",
    ] {
        assert!(Controller::from_toml(wrong).is_err(), "{wrong}");
    }
    assert!(valid_root_id("plex") && valid_root_id("lib2"));
    assert!(!valid_root_id("lib-2") && !valid_root_id(""));
}

/// Where a flow's check places its first problem.
fn spot_of(flow: &Flow) -> Option<Spot> {
    let r = roots();
    flow.check(&with_toolkit(&r)).err().and_then(|e| e.spot())
}

fn spot(step: Option<usize>, part: Option<&str>, over: Option<&str>, field: Option<&str>) -> Spot {
    Spot {
        step,
        part: part.map(str::to_string),
        over: over.map(str::to_string),
        field: field.map(str::to_string),
    }
}

#[test]
fn a_problem_is_placed_at_its_step_its_column_and_its_field() {
    let mut f = example();
    f.key = "Bad Key".to_string();
    assert_eq!(spot_of(&f), Some(spot(None, None, None, Some("key"))));
    // A quality out of range for episodes at 2160p: the video step, that column, its quality.
    let mut f = example();
    let Step::Video(v) = &mut f.steps[0] else {
        panic!("a video step");
    };
    let episode = v
        .by_kind
        .as_mut()
        .and_then(|k| k.episode.as_mut())
        .expect("the example sets episodes apart");
    episode.by_height.as_mut().expect("by height").p2160 = Some(Video {
        quality: Some(Quality {
            cq: Some(70),
            ..Quality::default()
        }),
        ..Video::default()
    });
    assert_eq!(
        spot_of(&f),
        Some(spot(Some(1), None, Some("episode 2160p"), Some("quality")))
    );
    // A height's own column.
    let mut f = example();
    f.steps[0] = Step::Video(Video {
        codec: Some(Codec::Hevc),
        by_height: Some(Box::new(ByHeight {
            p1080: Some(Video {
                cap: Some(Cap {
                    of_source: Some(2.0),
                    max_kbps: None,
                }),
                ..Video::default()
            }),
            ..ByHeight::default()
        })),
        ..Video::default()
    });
    assert_eq!(
        spot_of(&f),
        Some(spot(Some(1), None, Some("1080p"), Some("cap")))
    );
    // A refusal at save: copied video that is scaled.
    let mut f = example();
    f.steps[0] = Step::Video(Video {
        codec: Some(Codec::Copy),
        scale: Some(Scale::P1080),
        ..Video::default()
    });
    assert_eq!(spot_of(&f), Some(spot(Some(1), None, None, Some("scale"))));
    // The audio step's bitrates, a probe's clean settings, a check's condition.
    let mut f = example();
    f.steps[1] = Step::Audio(Audio {
        codec: Some(AudioCodec::Opus),
        bitrates: [("surround".to_string(), 640)].into_iter().collect(),
        ..Audio::default()
    });
    assert_eq!(
        spot_of(&f),
        Some(spot(Some(2), None, None, Some("bitrates")))
    );
    let mut f = Flow::from_toml(PROBE).unwrap();
    let Step::ChooseByProbe(p) = &mut f.steps[0] else {
        panic!("a probe step");
    };
    p.clean.quality = Some(Quality {
        cq: Some(70),
        ..Quality::default()
    });
    assert_eq!(
        spot_of(&f),
        Some(spot(Some(1), Some("under"), None, Some("quality")))
    );
    let mut f = example();
    f.steps.insert(
        0,
        Step::Check(Box::new(Check {
            when: Condition::default(),
            then: Then::Skip,
            reason: "Small".to_string(),
        })),
    );
    assert_eq!(spot_of(&f), Some(spot(Some(1), None, None, Some("when"))));
    // A step kind twice is placed at the second.
    let mut f = example();
    f.steps.insert(2, f.steps[1].clone());
    assert_eq!(spot_of(&f), Some(spot(Some(3), None, None, None)));
    // The flow's own fields and the output's.
    let mut f = example();
    f.applies.file.name = Some("(unclosed".to_string());
    assert_eq!(spot_of(&f), Some(spot(None, None, None, Some("applies"))));
    let mut f = example();
    f.output.name = Some(Name::One("{title} {resolution}".to_string()));
    assert_eq!(
        spot_of(&f),
        Some(spot(None, None, None, Some("output.name")))
    );
    let mut f = example();
    f.output.to = To::Folder;
    assert_eq!(
        spot_of(&f),
        Some(spot(None, None, None, Some("output.folder")))
    );
    let mut f = example();
    f.output.to = To::InPlace;
    assert_eq!(spot_of(&f), Some(spot(None, None, None, Some("output.to"))));
    // A placed problem says what an unplaced one said.
    let mut f = example();
    f.output.to = To::InPlace;
    assert!(invalid_text(&f).contains("`import_mode`"));
    // A problem before a flow is read has no place.
    let deep = Flow::from_toml(&nested(DEEPEST_CONDITION + 1)).unwrap_err();
    assert_eq!(deep.spot(), None);
}

/// A flow's JSON form with one step, an output and what it applies to.
fn flow_json(
    step: serde_json::Value,
    output: serde_json::Value,
    applies: serde_json::Value,
) -> serde_json::Value {
    json!({"key": "new-flow", "name": "New flow", "applies": applies, "steps": [step], "output": output})
}

#[test]
fn every_new_step_of_the_form_passes_the_checks_at_save() {
    let r = roots();
    let at = with_toolkit(&r);
    let form = schema::schema();
    let kinds: Vec<&str> = form.steps.iter().map(|s| s.kind).collect();
    assert_eq!(
        kinds,
        [
            "check",
            "video",
            "choose_by_probe",
            "quality_search",
            "audio",
            "subtitles",
            "container",
            "verify"
        ]
    );
    for step in &form.steps {
        let flow = Flow::from_json(flow_json(
            step.start.clone(),
            json!({"to": "manager"}),
            json!({}),
        ))
        .unwrap_or_else(|e| panic!("{}: {e}", step.kind));
        assert_eq!(flow.steps[0].kind().id(), step.kind);
        // The probe's threshold has no default: a person sets it, and save asks for it at its
        // field.
        let flow = if step.kind == "choose_by_probe" {
            assert_eq!(
                flow.check(&at).err().and_then(|e| e.spot()),
                Some(spot(Some(1), None, None, Some("threshold_kbps")))
            );
            let mut set = step.start.clone();
            set["threshold_kbps"] = json!(10000);
            Flow::from_json(flow_json(set, json!({"to": "manager"}), json!({}))).unwrap()
        } else {
            flow
        };
        assert_eq!(flow.check(&at), Ok(()), "{}", step.kind);
        // At most one of each kind but the check, as the checks at save hold it.
        assert_eq!(step.most.is_none(), step.kind == "check", "{}", step.kind);
        // Its line in a list names settings of its own.
        let own: Vec<&str> = step
            .groups
            .iter()
            .flat_map(|g| g.fields.iter().map(|f| f.key))
            .collect();
        for key in &step.summary {
            assert!(own.contains(key), "{}: {key}", step.kind);
        }
    }
    let added: Vec<&str> = form.added.iter().map(|a| a.kind).collect();
    assert_eq!(added, ["join", "result"]);
    assert_eq!(form.tokens, NAME_TOKENS.to_vec());
}

/// The members of a JSON object.
fn members(v: &serde_json::Value) -> Vec<String> {
    v.as_object()
        .map(|o| o.keys().cloned().collect())
        .unwrap_or_default()
}

#[test]
fn every_member_a_flow_has_is_a_field_of_the_form() {
    let form = schema::schema();
    let keys = |fields: &[schema::Field]| -> Vec<String> {
        fields.iter().map(|f| f.key.to_string()).collect()
    };
    let condition = keys(&form.condition);
    let in_condition = |c: &serde_json::Value, at: &str| {
        for m in members(c) {
            if m == "file" {
                for inner in members(&c["file"]) {
                    // `not` and `any` hold conditions of these fields.
                    if inner != "not" && inner != "any" {
                        assert!(
                            condition.contains(&format!("file.{inner}")),
                            "{at}.file.{inner}"
                        );
                    }
                }
            } else {
                assert!(condition.contains(&m), "{at}.{m}");
            }
        }
    };
    for text in [EVERYTHING, PROBE, EXAMPLE] {
        let flow = serde_json::to_value(Flow::from_toml(text).unwrap()).unwrap();
        // The flow's own members: the form edits these, and keeps the rest as they are.
        for m in members(&flow) {
            let edited = keys(&form.flow).contains(&m) || keys(&form.applies).contains(&m);
            let kept = ["applies", "steps", "output", "schedule", "replaces", "why"];
            assert!(edited || kept.contains(&m.as_str()), "{m}");
        }
        in_condition(&flow["applies"], "applies");
        for m in members(&flow["output"]) {
            assert!(keys(&form.output).contains(&m), "output.{m}");
        }
        for group in flow["output"]["group"].as_array().into_iter().flatten() {
            if group.is_object() {
                in_condition(&group["when"], "output.group.when");
            }
        }
        for step in flow["steps"].as_array().unwrap() {
            let kind = step["kind"].as_str().unwrap();
            let f = form.steps.iter().find(|s| s.kind == kind).unwrap();
            for g in &f.groups {
                let settings = if g.at.is_empty() { step } else { &step[g.at] };
                let mut seen = members(settings);
                if g.at.is_empty() {
                    // The members that hold the other groups.
                    seen.retain(|m| m != "kind" && !f.groups.iter().any(|x| x.at == m.as_str()));
                }
                for m in seen {
                    if g.columns && (m == "by_height" || m == "by_kind") {
                        continue;
                    }
                    assert!(keys(&g.fields).contains(&m), "{kind}.{}.{m}", g.at);
                }
                if !g.columns {
                    continue;
                }
                // Every override sits in a column, with settings of the group.
                for c in &form.columns {
                    let mut over = settings;
                    for p in &c.path {
                        over = &over[*p];
                    }
                    for m in members(over) {
                        if m != "by_height" {
                            assert!(keys(&g.fields).contains(&m), "{kind} {}: {m}", c.id);
                        }
                    }
                }
                for h in members(&settings["by_height"]) {
                    assert!(form.columns.iter().any(|c| c.id == h), "{kind}: {h}");
                }
                for k in members(&settings["by_kind"]) {
                    assert!(form.columns.iter().any(|c| c.id == k), "{kind}: {k}");
                }
            }
            for m in ["when", "grainy_when", "over_when"] {
                in_condition(&step[m], m);
            }
        }
    }
}

#[test]
fn every_choice_of_the_form_reads_as_a_value_of_the_model() {
    let form = schema::schema();
    let video = form.steps[1].start.clone();
    let manager = json!({"to": "manager"});
    for f in &form.steps {
        for g in &f.groups {
            for field in g.fields.iter().filter(|x| x.kind == "choice") {
                for c in &field.choices {
                    let mut step = f.start.clone();
                    if g.at.is_empty() {
                        step[field.key] = c.value.clone();
                    } else {
                        step[g.at][field.key] = c.value.clone();
                    }
                    let read = Flow::from_json(flow_json(step, manager.clone(), json!({})));
                    assert!(
                        read.is_ok(),
                        "{} {}: {}: {read:?}",
                        f.kind,
                        field.key,
                        c.value
                    );
                }
            }
        }
    }
    for field in form.output.iter().filter(|x| x.kind == "choice") {
        for c in &field.choices {
            let mut output = manager.clone();
            output[field.key] = c.value.clone();
            let read = Flow::from_json(flow_json(video.clone(), output, json!({})));
            assert!(read.is_ok(), "output.{}: {}: {read:?}", field.key, c.value);
        }
    }
    for field in &form.condition {
        let value = match field.kind {
            "choices" => json!(
                field
                    .choices
                    .iter()
                    .map(|c| c.value.clone())
                    .collect::<Vec<_>>()
            ),
            "flag" => json!(true),
            "words" => json!(["x"]),
            "range" => json!({"min": 1, "max": 2}),
            "number" if field.step == Some(1.0) => json!(1),
            "number" => json!(1.5),
            "text" => json!("x"),
            other => panic!("{}: a condition's field of type {other}", field.key),
        };
        let mut applies = json!({});
        match field.key.split_once('.') {
            Some((outer, inner)) => applies[outer][inner] = value,
            None => applies[field.key] = value,
        }
        let read = Flow::from_json(flow_json(video.clone(), manager.clone(), applies.clone()));
        assert!(read.is_ok(), "{applies}: {read:?}");
        // A field that can be negated is the policy's, which `not` holds.
        assert!(
            !field.negate || field.key.starts_with("file."),
            "{}",
            field.key
        );
    }
}

#[test]
fn a_setting_in_a_column_of_the_form_reaches_the_files_of_that_column() {
    let form = schema::schema();
    assert_eq!(form.columns.len(), 8);
    for c in &form.columns {
        // The quality 30 in the column, written along its path.
        let mut over = json!({"quality": {"cq": 30}});
        for p in c.path.iter().rev() {
            let mut m = serde_json::Map::new();
            m.insert((*p).to_string(), over);
            over = serde_json::Value::Object(m);
        }
        let mut step = json!({"kind": "video", "codec": "hevc", "quality": {"cq": 23}});
        step[c.path[0]] = over[c.path[0]].clone();
        let flow = Flow::from_json(flow_json(step, json!({"to": "manager"}), json!({}))).unwrap();
        let Step::Video(v) = &flow.steps[0] else {
            panic!("a video step");
        };
        for h in Height::ALL {
            for k in Kind::ALL {
                let holds = c.height.is_none_or(|x| x == h.label())
                    && c.kind.is_none_or(|x| x == k.label());
                let cq = v.resolve(Some(h), Some(k)).quality.and_then(|q| q.cq);
                assert_eq!(
                    cq,
                    Some(if holds { 30 } else { 23 }),
                    "{} at {} {}",
                    c.id,
                    k.label(),
                    h.label()
                );
            }
        }
    }
}

/// An installation where no node runs the step runner.
fn without_runner(roots: &[Root]) -> Installation<'_> {
    Installation {
        toolkit: false,
        runner: StepRunner::Unavailable,
        speech: false,
        roots,
        folder_libraries: &[],
    }
}

/// A flow of one step, to the manager, from its JSON form.
fn one_step(step: serde_json::Value) -> Flow {
    Flow::from_json(flow_json(step, json!({"to": "manager"}), json!({}))).expect("reads")
}

/// Where a step of this JSON form runs, as the model says.
fn runs_of(step: serde_json::Value) -> Runs {
    one_step(step).steps[0].runs()
}

/// The step with a setting written at its path.
fn with_setting(
    step: &serde_json::Value,
    path: &[&str],
    value: serde_json::Value,
) -> serde_json::Value {
    let mut out = step.clone();
    let mut at = &mut out;
    for p in &path[..path.len() - 1] {
        if at.get(*p).is_none() {
            at[*p] = json!({});
        }
        at = &mut at[*p];
    }
    at[path[path.len() - 1]] = value;
    out
}

/// A value of a move: its first value, else one it does not except.
fn moved_value(m: &schema::Move) -> serde_json::Value {
    if let Some(v) = m.values.first() {
        return v.clone();
    }
    match m.path.last().copied() {
        Some("of_source") => json!(0.9),
        Some("languages") => json!("original"),
        Some("keep_text") => json!(["eng"]),
        Some("health") => json!("thorough"),
        Some("qp") => json!(20),
        Some("preset") => json!("slow"),
        Some("vbr_kbps" | "max_kbps") => json!(8000),
        other => panic!("no value for {other:?}"),
    }
}

#[test]
fn video_presets_move_the_step_for_the_same_codecs_in_the_form_and_model() {
    let form = schema::schema();
    let video = form.steps.iter().find(|s| s.kind == "video").unwrap();
    for codec in ["hevc", "h264", "av1"] {
        for preset in PRESETS {
            let step = json!({"kind": "video", "codec": codec, "preset": preset});
            let moved = video.moves.iter().find(|m| {
                m.path == ["preset"]
                    && (m.values.is_empty() || m.values.contains(&step["preset"]))
                    && !m.except.contains(&step["preset"])
                    && m.with
                        .as_ref()
                        .is_none_or(|w| w.values.contains(&step[w.key]))
            });
            assert_eq!(
                moved.map_or(video.runs, |m| m.runs),
                runs_of(step.clone()),
                "{step}"
            );
        }
    }
}

#[test]
fn every_kind_of_the_form_says_where_it_runs_as_the_model_does() {
    let form = schema::schema();
    let mut outcomes: std::collections::BTreeMap<&str, Vec<Runs>> = Default::default();
    for f in &form.steps {
        // Its new step runs where the form says, unless a move holds for it.
        let start = runs_of(f.start.clone());
        let moved = f.moves.iter().find(|m| {
            let mut at = &f.start;
            for p in &m.path {
                at = &at[*p];
            }
            !at.is_null()
                && (m.values.contains(at) || (m.values.is_empty() && !m.except.contains(at)))
        });
        assert_eq!(
            start,
            moved.map_or(f.runs, |m| m.runs),
            "{} as it starts",
            f.kind
        );
        outcomes.entry(f.kind).or_default().push(start);
        // Each move takes the step where it says, alone.
        let mut bare = f.start.clone();
        for m in &f.moves {
            bare = with_setting(&bare, &m.path, serde_json::Value::Null);
        }
        assert_eq!(runs_of(bare.clone()), f.runs, "{} with no move", f.kind);
        outcomes.entry(f.kind).or_default().push(f.runs);
        for m in &f.moves {
            // A move that holds with another setting: that setting at the step, as the form says.
            let bare = match &m.with {
                Some(w) => with_setting(&bare, &[w.key], w.values[0].clone()),
                None => bare.clone(),
            };
            if let Some(w) = &m.with {
                // Without the other setting it does not move the step.
                let alone = with_setting(&f.start, &m.path, moved_value(m));
                assert_ne!(
                    alone[w.key], w.values[0],
                    "{} starts without {}",
                    f.kind, w.key
                );
                assert_eq!(runs_of(alone), f.runs, "{} with {:?} alone", f.kind, m.path);
            }
            let step = with_setting(&bare, &m.path, moved_value(m));
            let runs = runs_of(step.clone());
            assert_eq!(runs, m.runs, "{} with {:?}: {step}", f.kind, m.path);
            outcomes.entry(f.kind).or_default().push(runs);
            // A setting that moves video moves it from any column too, but a column of the height
            // the move is not at.
            if f.groups.iter().any(|g| g.at.is_empty() && g.columns) {
                for column in [
                    vec!["by_height", "2160p"],
                    vec!["by_kind", "episode"],
                    vec!["by_kind", "movie", "by_height", "1080p"],
                    vec!["by_kind", "movie", "by_height", "2160p"],
                ] {
                    let path: Vec<&str> = column.iter().chain(m.path.iter()).copied().collect();
                    let step = with_setting(&bare, &path, moved_value(m));
                    let height =
                        (column[column.len() - 2] == "by_height").then(|| column[column.len() - 1]);
                    let want = if m.not_at_height.is_some() && m.not_at_height == height {
                        f.runs
                    } else {
                        m.runs
                    };
                    assert_eq!(runs_of(step), want, "{} in {column:?}", f.kind);
                }
                let mut step = bare.clone();
                step["by_condition"] = json!([with_setting(
                    &json!({"when": {"file": {"name": "grain"}}}),
                    &m.path,
                    moved_value(m)
                )]);
                assert_eq!(runs_of(step), m.runs, "{} by condition", f.kind);
            }
        }
    }
    let both = [Runs::Tdarr, Runs::Runner];
    let want: [(&str, &[Runs]); 8] = [
        ("check", &[Runs::Singularr]),
        ("video", &both),
        ("choose_by_probe", &[Runs::Runner]),
        ("quality_search", &[Runs::Runner]),
        ("audio", &both),
        ("subtitles", &both),
        ("container", &[Runs::Tdarr]),
        ("verify", &[Runs::Singularr, Runs::Tdarr]),
    ];
    for (kind, runs) in want {
        let mut seen = outcomes.remove(kind).unwrap_or_else(|| panic!("{kind}"));
        seen.sort_by_key(|r| r.id());
        seen.dedup();
        let mut runs = runs.to_vec();
        runs.sort_by_key(|r| r.id());
        assert_eq!(seen, runs, "{kind}");
    }
    assert!(outcomes.is_empty(), "{outcomes:?}");
    // Verify decodes on Tdarr; with no health check its checks are Singularr's at the hand-back.
    assert_eq!(
        runs_of(json!({"kind": "verify", "video_coverage": 0.9})),
        Runs::Singularr
    );
    // The steps the compiler adds.
    let added: Vec<(&str, Runs)> = form.added.iter().map(|a| (a.kind, a.runs)).collect();
    assert_eq!(added, [("join", Runs::Runner), ("result", Runs::Tdarr)]);
    // A setting that copies audio, adds a compatibility track and drops lossless tracks by
    // codec stays on Tdarr; the example's video caps by the source and runs in the step runner.
    assert_eq!(
        runs_of(json!({"kind": "audio", "codec": "copy", "lossless": "drop"})),
        Runs::Tdarr
    );
    assert_eq!(example().steps[0].runs(), Runs::Runner);
    // As the form says it, a page reads it.
    let served = serde_json::to_value(&form).unwrap();
    assert_eq!(served["steps"][1]["runs"], "tdarr");
    assert_eq!(
        served["steps"][1]["moves"][1]["values"],
        json!(["copy", "drop_rpu"])
    );
}

/// Text a setting may hold that must never reach a node as an argument.
const HOSTILE: [&str; 6] = ["; rm -rf /", "-i http://x", "../", "'", "\"", "\n"];

/// Every string in a JSON document, with the member that holds it.
fn strings<'a>(v: &'a serde_json::Value, key: &'a str, out: &mut Vec<(&'a str, &'a str)>) {
    match v {
        serde_json::Value::String(s) => out.push((key, s)),
        serde_json::Value::Array(a) => a.iter().for_each(|x| strings(x, key, out)),
        serde_json::Value::Object(o) => o.iter().for_each(|(k, x)| strings(x, k, out)),
        _ => {}
    }
}

#[test]
fn a_hostile_preset_or_language_is_refused_at_its_field() {
    let r = roots();
    let at = with_toolkit(&r);
    let spot_at = |flow: &Flow| match flow.check_save(&at) {
        Err(e) => e.spot(),
        Ok(()) => None,
    };
    for h in HOSTILE {
        // The preset, of the step and of a column.
        let mut f = example();
        let Step::Video(v) = &mut f.steps[0] else {
            panic!("a video step");
        };
        v.preset = Some(h.to_string());
        assert_eq!(
            spot_at(&f),
            Some(spot(Some(1), None, None, Some("preset"))),
            "{h:?}"
        );
        let mut f = example();
        let Step::Video(v) = &mut f.steps[0] else {
            panic!("a video step");
        };
        v.by_height = Some(Box::new(ByHeight {
            p2160: Some(Video {
                preset: Some(format!("p7{h}")),
                ..Video::default()
            }),
            ..ByHeight::default()
        }));
        assert_eq!(
            spot_at(&f),
            Some(spot(Some(1), None, Some("2160p"), Some("preset"))),
            "{h:?}"
        );
        // A language: the audio's, the subtitles', a condition's.
        let mut f = example();
        let Step::Audio(a) = &mut f.steps[1] else {
            panic!("an audio step");
        };
        a.languages = Some(Languages::OriginalAnd(vec![
            "eng".to_string(),
            h.to_string(),
        ]));
        assert_eq!(
            spot_at(&f),
            Some(spot(Some(2), None, None, Some("languages"))),
            "{h:?}"
        );
        let mut f = example();
        f.steps[2] = Step::Subtitles(Subtitles {
            keep_text: Some(TextTracks::Languages(vec![format!("eng{h}")])),
            ..Subtitles::default()
        });
        assert_eq!(
            spot_at(&f),
            Some(spot(Some(3), None, None, Some("keep_text"))),
            "{h:?}"
        );
        let mut f = example();
        f.applies.audio_languages = vec![h.to_string()];
        assert_eq!(
            spot_at(&f),
            Some(spot(None, None, None, Some("applies"))),
            "{h:?}"
        );
        let mut f = example();
        f.steps.insert(
            0,
            Step::Check(Box::new(Check {
                when: Condition {
                    default_audio_language: vec![format!("jpn {h}")],
                    ..Condition::default()
                },
                then: Then::Skip,
                reason: "Japanese".to_string(),
            })),
        );
        assert_eq!(
            spot_at(&f),
            Some(spot(Some(1), None, None, Some("when"))),
            "{h:?}"
        );
    }
}

#[test]
fn a_hostile_reason_name_or_template_is_data_that_never_reaches_a_compiled_document() {
    let r = roots();
    let at = with_toolkit(&r);
    for h in HOSTILE {
        // The reason, the name and a name template are data: kept, and never in a document the
        // compiler writes but the name, as the flow's display name.
        let reason = format!("Small {h} file");
        let name = format!("Convert {h} now");
        let template = format!("{{title}} {h} ({{year}})");
        let mut f = example();
        f.name = name.clone();
        f.steps.insert(
            0,
            Step::Check(Box::new(Check {
                when: Condition {
                    file: crate::policy::Condition {
                        max_size_gb: Some(0.05),
                        ..crate::policy::Condition::default()
                    },
                    ..Condition::default()
                },
                then: Then::Skip,
                reason: reason.clone(),
            })),
        );
        f.output.name = Some(Name::One(template.clone()));
        // A template holds no folder and no control character: `/` and a newline are refused at
        // its field, the rest is kept.
        let kept = match f.check_save(&at) {
            Ok(()) => true,
            Err(e) => {
                assert!(h.contains('/') || h.contains('\n'), "{h:?}: {e}");
                assert_eq!(e.spot(), Some(spot(None, None, None, Some("output.name"))));
                f.output.name = None;
                assert_eq!(f.check_save(&at), Ok(()), "{h:?}");
                false
            }
        };
        let template_json = json!({});
        let target = Target {
            form: Form::Toolkit,
            launcher: "/toolkit/run",
            template: &template_json,
            roots: &r,
            catalog: None,
        };
        let out = compile::compile(&f, &target).expect("compiles");
        let docs = json!([
            out.flow,
            out.libraries.iter().map(|l| &l.library).collect::<Vec<_>>()
        ]);
        let mut all = Vec::new();
        strings(&docs, "", &mut all);
        let display = format!("{name} (Singularr)");
        for (key, s) in all {
            assert!(!s.contains(&reason), "{h:?}: {key} = {s:?}");
            assert!(!kept || !s.contains(&template), "{h:?}: {key} = {s:?}");
            if s.contains(&name) {
                assert_eq!((key, s), ("name", display.as_str()), "{h:?}");
            }
        }
        // The reason and the template reach the run's plan as the flow holds them.
        let p = run::plan(&f, &run::Facts::default(), &Default::default()).unwrap();
        assert_eq!(p.checks[0].reason.as_deref(), Some(reason.as_str()));
    }
}

#[test]
fn a_name_template_holds_no_control_character() {
    let r = roots();
    let at = with_toolkit(&r);
    for c in ['\n', '\r', '\t', '\u{0}', '\u{1b}', '\u{7f}', '\u{85}'] {
        let within = format!("{{title}}{c}({{year}})");
        let at_end = format!("{{title}} ({{year}}){c}");
        let names = [
            Name::One(within.clone()),
            Name::One(at_end),
            Name::ByKind {
                movie: Some("{title} ({year})".to_string()),
                episode: Some(within),
            },
        ];
        for name in names {
            let mut f = example();
            f.output.name = Some(name.clone());
            let e = f.check_save(&at).expect_err("refused");
            assert_eq!(
                e.spot(),
                Some(spot(None, None, None, Some("output.name"))),
                "{name:?}"
            );
            assert!(e.to_string().contains("control character"), "{name:?}: {e}");
        }
    }
    // Text that is no control character is kept as data.
    let mut f = example();
    f.output.name = Some(Name::One("{title} ({year}) 'a' \"b\" ; c".to_string()));
    assert_eq!(f.check_save(&at), Ok(()));
}

#[test]
fn a_stored_probe_with_the_old_words_reads_and_is_written_with_the_new() {
    let flow = Flow::from_toml(PROBE).expect("the old words read");
    let Step::ChooseByProbe(p) = &flow.steps[0] else {
        panic!("a probe step");
    };
    assert_eq!(p.clean.quality.and_then(|q| q.qp), Some(20));
    assert!(p.grainy_when.is_some());
    let toml = flow.to_toml().unwrap();
    for word in ["[step.under]", "[step.over]", "over_when"] {
        assert!(toml.contains(word), "{word}: {toml}");
    }
    for word in ["clean", "grainy"] {
        assert!(!toml.contains(word), "{word}: {toml}");
    }
    let json = serde_json::to_value(&flow).unwrap();
    let mut written = members(&json["steps"][0]);
    written.sort();
    assert_eq!(
        written,
        [
            "kind",
            "over",
            "over_when",
            "probe",
            "threshold_kbps",
            "under"
        ]
    );
    // Written with the new words, it reads back as it was; the JSON form takes both.
    assert_eq!(Flow::from_toml(&toml).unwrap(), flow);
    assert_eq!(Flow::from_json(json).unwrap(), flow);
    // The toolkit's run.json, schema 2, keeps its own words.
    let p = run::plan(&flow, &run::Facts::default(), &Default::default()).unwrap();
    let mut schema_2 = members(&p.steps[0].settings);
    schema_2.sort();
    assert_eq!(
        schema_2,
        ["clean", "grainy", "grainy_when", "probe", "threshold_kbps"]
    );
    // The threshold has no default: a probe without one reads, and save refuses it at its field.
    let mut f = flow.clone();
    let Step::ChooseByProbe(p) = &mut f.steps[0] else {
        panic!("a probe step");
    };
    p.threshold_kbps = 0;
    assert_eq!(
        spot_of(&f),
        Some(spot(Some(1), None, None, Some("threshold_kbps")))
    );
    let text = PROBE.replace("threshold_kbps = 10000\n", "");
    let read = Flow::from_toml(&text).expect("reads without a threshold");
    assert_eq!(read, f);
}

#[test]
fn a_stored_free_text_preset_reads_and_save_refuses_it_at_its_field() {
    let text = EXAMPLE.replace(
        "dolby_vision = \"copy\"",
        "dolby_vision = \"copy\"\npreset = \"hq\"",
    );
    let flow = Flow::from_toml(&text).expect("a stored preset outside the list reads");
    let Step::Video(v) = &flow.steps[0] else {
        panic!("a video step");
    };
    assert_eq!(v.preset.as_deref(), Some("hq"));
    let r = roots();
    let e = flow.check_save(&with_toolkit(&r)).unwrap_err();
    assert_eq!(e.spot(), Some(spot(Some(1), None, None, Some("preset"))));
    assert!(e.to_string().contains("`preset`"), "{e}");
    // Each preset of the list passes; the form offers the list.
    for p in PRESETS {
        let mut f = flow.clone();
        let Step::Video(v) = &mut f.steps[0] else {
            panic!("a video step");
        };
        v.preset = Some(p.to_string());
        assert_eq!(f.check_save(&with_toolkit(&r)), Ok(()), "{p}");
    }
    let form = schema::schema();
    let preset = form.steps[1].groups[0]
        .fields
        .iter()
        .find(|f| f.key == "preset")
        .unwrap();
    assert_eq!(preset.kind, "choice");
    let offered: Vec<&str> = preset
        .choices
        .iter()
        .filter_map(|c| c.value.as_str())
        .collect();
    assert_eq!(offered, PRESETS);
    // A language is a code of the list, which the form offers.
    assert_eq!(form.languages.len(), languages::LANGUAGES.len());
    assert!(languages::is_code("eng") && languages::is_code("ger") && languages::is_code("deu"));
    assert!(!languages::is_code("en") && !languages::is_code("ENG") && !languages::is_code("qaa"));
    let mut f = example();
    let Step::Audio(a) = &mut f.steps[1] else {
        panic!("an audio step");
    };
    a.languages = Some(Languages::OriginalAnd(vec!["en".to_string()]));
    assert_eq!(
        spot_of(&f),
        Some(spot(Some(2), None, None, Some("languages")))
    );
}

#[test]
fn asr_is_refused_at_save_where_no_integration_offers_speech_recognition() {
    let r = roots();
    let asr = |on: bool| {
        let mut f = example();
        let Step::Audio(a) = &mut f.steps[1] else {
            panic!("an audio step");
        };
        a.asr = Some(on);
        f
    };
    let e = asr(true).check_save(&without_runner(&r)).unwrap_err();
    assert_eq!(e.spot(), Some(spot(Some(2), None, None, Some("asr"))));
    assert!(e.to_string().contains("Whisper"), "{e}");
    // Off, it saves; the toolkit confirms a language by speech of its own.
    assert_eq!(asr(false).check_save(&without_runner(&r)), Ok(()));
    assert_eq!(asr(true).check_save(&with_toolkit(&r)), Ok(()));
}

#[test]
fn a_toolkit_flag_does_not_grant_execution_or_speech() {
    let toolkit_only = Installation {
        toolkit: true,
        ..Installation::default()
    };
    let worker = Installation {
        runner: StepRunner::Steps,
        ..Installation::default()
    };
    let speech = Installation {
        runner: StepRunner::WithSpeech,
        ..Installation::default()
    };
    let flow = example();
    assert_eq!(flow.check_save(&toolkit_only), Ok(()));
    assert!(matches!(
        flow.draft(&toolkit_only),
        Some(Refusal::NeedsRunner { .. })
    ));
    assert_eq!(refused(&flow, &toolkit_only), flow.draft(&toolkit_only));
    assert_eq!(flow.draft(&worker), None);
    assert_eq!(flow.check(&worker), Ok(()));
    let mut spoken = flow.clone();
    let Step::Audio(audio) = &mut spoken.steps[1] else {
        panic!("expected audio");
    };
    audio.asr = Some(true);
    assert_eq!(spoken.check_save(&speech), Ok(()));
    assert_eq!(spoken.draft(&speech), None);
    // Stored values must still be readable when the worker changes.
    assert!(run::check_stored(&spoken).is_ok());
    for at in [&toolkit_only, &worker] {
        let error = spoken.check_save(at).unwrap_err();
        assert_eq!(error.spot(), Some(spot(Some(2), None, None, Some("asr"))));
        assert_eq!(spoken.draft(at), Some(Refusal::NeedsSpeech { step: 2 }));
    }
    let native = one_step(json!({"kind": "audio", "codec": "copy"}));
    assert_eq!(native.draft(&Installation::default()), None);
    assert_eq!(native.draft(&worker), None);
}

#[test]
fn a_flow_with_a_runner_step_saves_as_a_draft_that_apply_refuses() {
    let r = roots();
    let none = without_runner(&r);
    // The example's video caps by the source: a step of the step runner.
    let flow = example();
    assert_eq!(flow.check_save(&none), Ok(()));
    let draft = flow.draft(&none).expect("a draft");
    assert_eq!(
        draft,
        Refusal::NeedsRunner {
            step: Some(1),
            kind: StepKind::Video
        }
    );
    assert_eq!(draft.to_string(), "Needs the step runner");
    assert_eq!(draft.spot(), spot(Some(1), None, None, None));
    assert_eq!(flow.needs_runner(), Some((Some(1), StepKind::Video)));
    // Where a node runs it, it is no draft.
    assert_eq!(flow.draft(&with_toolkit(&r)), None);
    // A flow Tdarr's own plugins make is no draft either.
    let native = one_step(json!({"kind": "video", "codec": "hevc", "quality": {"cq": 23}}));
    assert_eq!(native.draft(&none), None);
    // The other refusals at save still hold where no node runs the runner.
    let mut f = example();
    f.steps[0] = Step::Video(Video {
        codec: Some(Codec::Copy),
        scale: Some(Scale::P1080),
        ..Video::default()
    });
    assert_eq!(
        f.check_save(&none),
        Err(FlowError::Refused(Refusal::CopyWithScale { step: 1 }))
    );
}

#[test]
fn a_flow_whose_parts_tdarr_makes_needs_no_join_and_is_no_draft_without_a_launcher() {
    let r = roots();
    let none = without_runner(&r);
    // Every step of its own runs on Tdarr, and video and audio are made apart: the plan adds a
    // join, which the toolkit form runs in the step runner. The native form makes video, audio
    // and the container in one ffmpeg command, so the flow is no draft (S3 of #254).
    let flow = Flow::from_json(json!({"key": "new-flow", "name": "New flow",
        "steps": [{"kind": "video", "codec": "hevc", "quality": {"cq": 23}},
                  {"kind": "audio", "codec": "copy"},
                  {"kind": "verify", "health": "quick"}],
        "output": {"to": "manager"}}))
    .expect("reads");
    assert!(flow.steps.iter().all(|s| s.runs() == Runs::Tdarr));
    assert!(flow.joins());
    assert_eq!(flow.needs_runner(), Some((None, StepKind::Join)));
    assert!(flow.native());
    assert_eq!(flow.check_save(&none), Ok(()));
    assert_eq!(flow.draft(&none), None);
    assert_eq!(flow.draft(&with_toolkit(&r)), None);
    // The refusal a join would give still reads at the steps.
    let draft = Refusal::NeedsRunner {
        step: None,
        kind: StepKind::Join,
    };
    let toolkit_only = Installation {
        toolkit: true,
        ..none
    };
    assert_eq!(flow.draft(&toolkit_only), Some(draft.clone()));
    assert_eq!(draft.to_string(), "Needs the step runner");
    assert_eq!(draft.spot(), spot(None, None, None, Some("steps")));
    // Without the audio step nothing is joined.
    let mut alone = flow.clone();
    alone.steps.remove(1);
    assert_eq!(alone.needs_runner(), None);
    assert_eq!(alone.draft(&none), None);
    // A step the native form cannot make keeps the draft, at that step.
    let capped = Flow::from_json(json!({"key": "new-flow", "name": "New flow",
        "steps": [{"kind": "video", "codec": "hevc", "quality": {"qp": 20}},
                  {"kind": "audio", "codec": "copy"}],
        "output": {"to": "manager"}}))
    .expect("reads");
    assert!(!capped.native());
    assert_eq!(
        capped.draft(&none),
        Some(Refusal::NeedsRunner {
            step: Some(1),
            kind: StepKind::Video
        })
    );
}

#[test]
fn the_first_override_by_condition_that_holds_for_a_file_wins() {
    let step = json!({"kind": "video", "codec": "hevc", "quality": {"cq": 23},
    "by_height": {"2160p": {"quality": {"cq": 25}}},
    "by_condition": [
        {"when": {"file": {"name": "grain"}}, "quality": {"cq": 18}},
        {"when": {"audio_languages": ["jpn"]}, "quality": {"cq": 20}, "preset": "p7"}
    ]});
    let flow = one_step(step.clone());
    let r = roots();
    assert_eq!(flow.check_save(&with_toolkit(&r)), Ok(()));
    let Step::Video(v) = &flow.steps[0] else {
        panic!("a video step");
    };
    let cq_of = |name: &str, languages: &[&str]| {
        let release = parse(name);
        let ctx = EvalContext::default();
        let languages: Vec<String> = languages.iter().map(|l| l.to_string()).collect();
        let file = FileFacts {
            release: &release,
            ctx: &ctx,
            library: None,
            manager: None,
            height: None,
            dolby_vision_profile: None,
            video_kbps: None,
            bitrate_kbps: None,
            container: None,
            audio_languages: &languages,
            default_audio_language: None,
        };
        let (out, taken) = v.resolve_file(Some(Height::P2160), None, &file);
        (out.quality.and_then(|q| q.cq), taken)
    };
    // Both hold: the first wins. Each alone. Neither: the height's.
    assert_eq!(cq_of("Film.grain.mkv", &["jpn"]), (Some(18), Some(0)));
    assert_eq!(cq_of("Film.mkv", &["jpn"]), (Some(20), Some(1)));
    assert_eq!(cq_of("Film.grain.mkv", &["eng"]), (Some(18), Some(0)));
    assert_eq!(cq_of("Film.mkv", &["eng"]), (Some(25), None));
    // The plan records the overrides it asked, up to the one it took, and writes its settings.
    let facts = run::Facts {
        name: "Film.mkv".to_string(),
        release: parse("Film.mkv"),
        audio_languages: vec!["jpn".to_string()],
        ..run::Facts::default()
    };
    let p = run::plan(&flow, &facts, &Default::default()).unwrap();
    let asked: Vec<(&str, &str)> = p
        .checks
        .iter()
        .map(|c| (c.what.as_str(), c.outcome.as_str()))
        .collect();
    assert_eq!(asked, [("by_condition", "pass"), ("by_condition", "taken")]);
    assert_eq!(p.steps[0].settings["quality"], json!({"cq": 20}));
    assert_eq!(p.steps[0].settings["preset"], "p7");
    assert!(p.steps[0].settings.get("by_condition").is_none());
    // An override's problems are placed in its column.
    let mut bad = step.clone();
    bad["by_condition"][1]["when"] = json!({});
    assert_eq!(
        spot_of(&one_step(bad)),
        Some(spot(Some(1), None, Some("condition 2"), Some("when")))
    );
    let mut bad = step.clone();
    bad["by_condition"][0]["preset"] = json!("fastest");
    assert_eq!(
        spot_of(&one_step(bad)),
        Some(spot(Some(1), None, Some("condition 1"), Some("preset")))
    );
    let mut bad = step.clone();
    bad["by_condition"][0]["by_height"] = json!({"1080p": {"quality": {"cq": 30}}});
    assert_eq!(
        spot_of(&one_step(bad)),
        Some(spot(
            Some(1),
            None,
            Some("condition 1"),
            Some("by_condition")
        ))
    );
    let mut bad = step.clone();
    bad["when"] = json!({"file": {"name": "x"}});
    assert_eq!(
        spot_of(&one_step(bad)),
        Some(spot(Some(1), None, None, Some("by_condition")))
    );
    let mut bad = step.clone();
    bad["by_condition"] = json!(vec![
        json!({"when": {"file": {"name": "x"}}, "quality": {"cq": 20}});
        MOST_CONDITIONS + 1
    ]);
    assert_eq!(
        spot_of(&one_step(bad)),
        Some(spot(Some(1), None, None, Some("by_condition")))
    );
    // A copy with scale is refused where an override sets it.
    let mut bad = step;
    bad["codec"] = json!("copy");
    bad["quality"] = serde_json::Value::Null;
    bad["by_height"] = serde_json::Value::Null;
    bad["by_condition"] = json!([{"when": {"file": {"name": "x"}}, "scale": "1080p"}]);
    assert_eq!(
        one_step(bad).check_save(&with_toolkit(&r)),
        Err(FlowError::Refused(Refusal::CopyWithScale { step: 1 }))
    );
}

/// The overrides by condition in a flow file: the form of a pinned file and of the export.
#[test]
fn overrides_by_condition_are_written_to_a_flow_file_and_read_back_as_they_were() {
    let r = roots();
    let at = with_toolkit(&r);
    let video = one_step(
        json!({"kind": "video", "codec": "hevc", "quality": {"cq": 23},
        "by_height": {"2160p": {"quality": {"cq": 25}}},
        "by_condition": [
            {"when": {"file": {"name": "grain"}}, "quality": {"cq": 18}},
            {"when": {"audio_languages": ["jpn"], "video_kbps": {"min": 20000}},
             "quality": {"cq": 20}, "preset": "p7", "cap": {"max_kbps": 16000}}
        ]}),
    );
    // A probe's settings under the threshold hold overrides of their own.
    let probe = one_step(json!({"kind": "choose_by_probe",
        "probe": {"codec": "hevc", "quality": {"cq": 20}}, "threshold_kbps": 10000,
        "under": {"codec": "hevc", "quality": {"qp": 20},
                  "by_condition": [{"when": {"file": {"name": "anime"}}, "quality": {"qp": 24}}]},
        "over": {"codec": "hevc", "quality": {"qp": 22}}}));
    for flow in [&video, &probe] {
        assert_eq!(flow.check_save(&at), Ok(()));
        let text = flow.to_toml().expect("writes");
        assert!(text.contains("by_condition"), "{text}");
        assert_eq!(&Flow::from_toml(&text).expect("reads back"), flow, "{text}");
    }
    // A file written by hand reads as the same flow.
    let text = r#"
[flow]
key = "new-flow"
name = "New flow"

[[step]]
kind = "video"
codec = "hevc"
quality = { cq = 23 }
by_height."2160p" = { quality = { cq = 25 } }

[[step.by_condition]]
when = { file = { name = "grain" } }
quality = { cq = 18 }

[[step.by_condition]]
when = { audio_languages = ["jpn"], video_kbps = { min = 20000 } }
quality = { cq = 20 }
preset = "p7"
cap = { max_kbps = 16000 }

[output]
to = "manager"
"#;
    assert_eq!(Flow::from_toml(text).expect("reads"), video);
}

#[test]
fn the_container_is_a_step_of_its_own() {
    let r = roots();
    let at = with_toolkit(&r);
    // Matroska with a 1 ms timestamp scale by default.
    let mut f = example();
    f.steps.insert(3, Step::Container(Container::default()));
    assert_eq!(f.check_save(&at), Ok(()));
    assert_eq!(f.steps[3].runs(), Runs::Tdarr);
    assert_eq!(
        value(&words::settings(&f, None, None), "container.format").as_deref(),
        Some("mkv")
    );
    let json = serde_json::to_value(&f).unwrap();
    assert_eq!(json["steps"][3], json!({"kind": "container"}));
    assert_eq!(Flow::from_json(json).unwrap(), f);
    // It follows every step that makes a part of the output, and verify follows it.
    let mut before = example();
    before
        .steps
        .insert(1, Step::Container(Container::default()));
    assert_eq!(spot_of(&before), Some(spot(Some(2), None, None, None)));
    let mut after = example();
    after.steps.push(Step::Container(Container::default()));
    assert_eq!(spot_of(&after), Some(spot(Some(4), None, None, None)));
    // MP4 holds no image subtitles: a flow drops them first.
    let mut mp4 = example();
    mp4.steps.insert(
        3,
        Step::Container(Container {
            format: Some(Format::Mp4),
        }),
    );
    assert_eq!(mp4.check_save(&at), Ok(()));
    mp4.steps[2] = Step::Subtitles(Subtitles {
        flag_forced: Some(true),
        ..Subtitles::default()
    });
    assert_eq!(
        spot_of(&mp4),
        Some(spot(Some(4), None, None, Some("format")))
    );
    // The toolkit writes Matroska of its own: Apply of a flow with a container step refuses it.
    let template = json!({});
    let target = Target {
        form: Form::Toolkit,
        launcher: "/toolkit/run",
        template: &template,
        roots: &r,
        catalog: None,
    };
    let e = compile::compile(&f, &target).unwrap_err();
    assert_eq!(e.spot(), Some(spot(Some(4), None, None, None)));
    assert!(e.to_string().contains("container step"), "{e}");
}
