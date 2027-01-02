//! Steps walked to their end the way the plugin walks them, with a node that answers from a table.

use std::collections::BTreeMap;

use serde_json::{Value, json};

use crate::step::{Act, Ask, Done, Got, Node, Reply, Seen, Tool, advance};

const DIR: &str = "/queue/flow/run-1";
const FILE: &str = "Night Harbor (2019) [WEBDL-1080p].mkv";

fn ask(index: usize, steps: Value) -> Ask {
    Ask {
        index,
        dir: DIR.to_string(),
        file: FILE.to_string(),
        run: json!({
            "schema": 2,
            "file": FILE,
            "steps": steps,
            "title": {"original_language": "jpn"},
        }),
        evidence: BTreeMap::new(),
        result: None,
        node: Node {
            name: "node-1".to_string(),
            ..Node::default()
        },
        seen: Vec::new(),
    }
}

/// A node: what ffprobe says of the source and of a file of `work`.
struct World {
    source: Value,
    made: Value,
    /// NVENC encodes a frame.
    nvenc: bool,
    /// What a file of a subtitle track holds, by the order they are asked in.
    texts: Vec<String>,
    acts: Vec<Act>,
}

fn world(source: Value) -> World {
    World {
        made: source.clone(),
        source,
        nvenc: false,
        texts: Vec::new(),
        acts: Vec::new(),
    }
}

impl World {
    fn answer(&mut self, act: &Act) -> Got {
        let fine = Got {
            code: Some(0),
            took: 1.0,
            ..Got::default()
        };
        match act {
            Act::Size { .. } => Got {
                bytes: Some(1_000_000_000),
                ..Got::default()
            },
            Act::Take { .. } => Got {
                bytes: Some(400_000_000),
                ..Got::default()
            },
            Act::Text { .. } => Got {
                text: self.texts.remove(0),
                ..Got::default()
            },
            Act::Run {
                tool: Tool::Ffprobe,
                args,
                ..
            } => {
                let made = args.last().is_some_and(|p| p.contains("/work/"));
                let of = if made { &self.made } else { &self.source };
                Got {
                    text: of.to_string(),
                    ..fine
                }
            }
            Act::Run {
                tool: Tool::Mkvmerge,
                args,
                ..
            } if args[0] == "-J" => {
                let tracks: Vec<Value> = self.source["streams"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .enumerate()
                    .map(|(id, s)| {
                        let kind = s["codec_type"].as_str().unwrap();
                        let kind = if kind == "subtitle" {
                            "subtitles"
                        } else {
                            kind
                        };
                        json!({"id": id, "type": kind})
                    })
                    .collect();
                let text =
                    json!({"container": {"recognized": true, "supported": true}, "tracks": tracks});
                Got {
                    text: text.to_string(),
                    ..fine
                }
            }
            Act::Run { args, .. } if args.iter().any(|a| a == "lavfi") => Got {
                code: Some(if self.nvenc { 0 } else { 1 }),
                ..fine
            },
            Act::Run { .. } => Got {
                text: "frame=240\nout_time_us=10000000\n".to_string(),
                bytes: Some(1_250_000),
                ..fine
            },
            Act::Forget | Act::Sweep | Act::Drop { .. } => Got::default(),
        }
    }

    /// Walk a step to its end. Every answer goes through JSON, as it does with the plugin.
    fn walk(&mut self, mut ask: Ask) -> Done {
        for _ in 0..60 {
            let text = serde_json::to_string(&advance(&ask)).unwrap();
            match serde_json::from_str(&text).unwrap() {
                Reply::Do(act) => {
                    let got = self.answer(&act);
                    self.acts.push(act.clone());
                    ask.seen.push(Seen { act, got });
                }
                Reply::Done(done) => return *done,
                Reply::Refused(why) => panic!("refused: {why}"),
            }
        }
        panic!("the step has no end");
    }

    /// The arguments of the last program that wrote a file.
    fn wrote(&self, tool: Tool) -> Vec<String> {
        self.acts
            .iter()
            .rev()
            .find_map(|a| match a {
                Act::Run { tool: t, args, .. }
                    if *t == tool && args.iter().any(|a| a.ends_with(".part")) =>
                {
                    Some(args.clone())
                }
                _ => None,
            })
            .expect("a program that writes")
    }
}

/// `args` holds these one after the other.
fn has(args: &[String], want: &[&str]) -> bool {
    args.windows(want.len()).any(|w| w == want)
}

fn evidence(done: &Done) -> &Value {
    done.evidence.as_ref().expect("evidence")
}

/// A film with a Japanese and an English track, a commentary and two subtitles.
fn film() -> Value {
    json!({
        "format": {"duration": "100", "format_name": "matroska,webm", "start_time": "0"},
        "streams": [
            {"index": 0, "codec_type": "video", "codec_name": "h264", "width": 1920, "height": 1080,
             "pix_fmt": "yuv420p", "bit_rate": "8000000", "duration": "100"},
            {"index": 1, "codec_type": "audio", "codec_name": "dts", "profile": "DTS-HD MA", "channels": 8,
             "bit_rate": "4000000", "duration": "100", "tags": {"language": "eng"},
             "disposition": {"default": 1}},
            {"index": 2, "codec_type": "audio", "codec_name": "eac3", "channels": 6,
             "bit_rate": "448000", "duration": "100", "tags": {"language": "jpn"}},
            {"index": 3, "codec_type": "audio", "codec_name": "aac", "channels": 2,
             "duration": "100", "tags": {"language": "eng", "title": "Director's Commentary"}},
            {"index": 4, "codec_type": "subtitle", "codec_name": "subrip", "tags": {"language": "eng"}},
            {"index": 5, "codec_type": "subtitle", "codec_name": "hdmv_pgs_subtitle", "tags": {"language": "eng"}},
        ],
    })
}

fn one(kind: &str, settings: Value) -> Value {
    json!([{"kind": kind, "settings": settings}])
}

#[test]
fn a_check_passes_skips_or_stops_the_run() {
    let step = |outcome: &str, then: &str| {
        let mut w = world(film());
        w.walk(ask(
            0,
            json!([{
                "kind": "check",
                "settings": {"when": {}, "then": then, "reason": "Already HEVC"},
                "verdict": {"outcome": outcome, "value": "hevc"},
            }]),
        ))
    };
    let pass = step("pass", "skip");
    assert!(pass.ok && pass.result.is_none());
    let skip = step("skip", "skip");
    let result = skip.result.clone().unwrap();
    assert!(skip.ok);
    assert_eq!(result["not_needed"], true);
    assert_eq!(result["reason"], "Already HEVC");
    let stop = step("stop", "stop");
    assert!(!stop.ok);
    assert_eq!(evidence(&stop)["reason"], "Already HEVC");
    assert_eq!(stop.result.unwrap()["ok"], false);
    assert!(!step("stop", "skip").ok);
}

#[test]
fn a_run_that_is_not_needed_does_nothing_more() {
    let mut a = ask(0, one("audio", json!({})));
    a.result = Some(json!({"ok": true, "not_needed": true, "reason": "Already HEVC"}));
    let mut w = world(film());
    let done = w.walk(a);
    assert!(done.ok && done.result.is_none());
    assert_eq!(evidence(&done)["skipped"], true);
    assert!(w.acts.is_empty());
}

#[test]
fn a_step_done_in_an_earlier_pass_stays_done_while_its_files_do() {
    let steps = one("video", json!({"codec": "hevc", "quality": {"cq": 24}}));
    let mut a = ask(0, steps);
    let made = |size: u64| json!({"ok": true, "inputs": [], "outputs": [{"path": "work/video.mkv", "size": size}]});
    a.evidence = BTreeMap::from([(0, made(1_000_000_000))]);
    let mut w = world(film());
    let done = w.walk(a.clone());
    assert!(done.ok && done.evidence.is_none());
    assert_eq!(w.acts.len(), 1);
    // Its file has another size: the step is made again.
    a.evidence = BTreeMap::from([(0, made(5))]);
    assert!(world(film()).walk(a).evidence.is_some());
}

#[test]
fn a_video_is_encoded_on_the_card_or_on_the_processor() {
    let steps = one(
        "video",
        json!({"codec": "hevc", "quality": {"cq": 24}, "preset": "p5",
               "cap": {"of_source": 0.9}, "bit_depth": 10}),
    );
    let mut w = world(film());
    w.nvenc = true;
    let done = w.walk(ask(0, steps.clone()));
    assert!(done.ok, "{:?}", done.log);
    let args = w.wrote(Tool::Ffmpeg);
    for want in [
        ["-c:v", "hevc_nvenc"],
        ["-preset", "p5"],
        ["-cq", "24"],
        ["-maxrate", "7200000"],
        ["-pix_fmt", "p010le"],
        ["-map", "0:0"],
    ] {
        assert!(has(&args, &want), "{want:?} in {args:?}");
    }
    assert_eq!(
        evidence(&done)["measured"]["product"]["file"],
        "work/video.mkv"
    );
    assert_eq!(evidence(&done)["measured"]["frames"], 240);

    let mut w = world(film());
    assert!(w.walk(ask(0, steps)).ok);
    let args = w.wrote(Tool::Ffmpeg);
    for want in [
        ["-c:v", "libx265"],
        ["-preset", "fast"],
        ["-crf", "24"],
        ["-pix_fmt", "yuv420p10le"],
    ] {
        assert!(has(&args, &want), "{want:?} in {args:?}");
    }
}

#[test]
fn dolby_vision_is_copied_dropped_or_stops() {
    let mut source = film();
    source["streams"][0]["side_data_list"] =
        json!([{"side_data_type": "DOVI configuration record", "dv_profile": 8}]);
    let step = |word: Value, source: &Value| {
        let mut w = world(source.clone());
        w.made = film();
        let done = w.walk(ask(
            0,
            one(
                "video",
                json!({"codec": "hevc", "quality": {"cq": 24}, "dolby_vision": word}),
            ),
        ));
        (done, w)
    };
    let (copied, w) = step(json!("copy"), &source);
    assert_eq!(
        evidence(&copied)["measured"]["product"],
        json!({"kind": "video", "source": [0]})
    );
    assert!(!w.acts.iter().any(|a| matches!(a, Act::Take { .. })));
    assert!(!step(json!("stop"), &source).0.ok);
    assert!(step(json!("drop_rpu"), &source).0.ok);
    source["streams"][0]["side_data_list"][0]["dv_profile"] = json!(5);
    assert!(!step(json!("drop_rpu"), &source).0.ok);
}

#[test]
fn a_probe_picks_the_setting_by_its_highest_sample() {
    let steps = |threshold: u32| {
        one(
            "choose_by_probe",
            json!({
                "probe": {"codec": "hevc", "quality": {"cq": 24}},
                "threshold_kbps": threshold,
                "clean": {"codec": "hevc", "quality": {"cq": 24}},
                "grainy": {"codec": "hevc", "quality": {"cq": 30}},
            }),
        )
    };
    // 1,250,000 bytes in five seconds: 2,000 kbps.
    for (threshold, cq, word) in [(2000, "24", "clean"), (1999, "30", "grainy")] {
        let mut w = world(film());
        let done = w.walk(ask(0, steps(threshold)));
        assert!(done.ok, "{:?}", done.log);
        let measured = &evidence(&done)["measured"];
        assert_eq!(measured["chosen"], word);
        assert_eq!(measured["probe"]["peak_kbps"], 2000);
        assert_eq!(measured["probe"]["samples"].as_array().unwrap().len(), 3);
        assert!(has(&w.wrote(Tool::Ffmpeg), &["-crf", cq]));
    }
}

#[test]
fn the_original_language_is_kept_and_plays_first() {
    let mut w = world(film());
    let done = w.walk(ask(
        0,
        one(
            "audio",
            json!({"default": "original", "languages": {"original_and": ["en"]}, "codec": "opus",
                   "compat": {"codec": "eac3", "channels": "5.1", "kbps": 640},
                   "never_above_source": true, "commentary": "drop"}),
        ),
    ));
    assert!(done.ok, "{:?}", done.log);
    let out = &evidence(&done)["measured"]["tracks_out"];
    let row = |n: usize| {
        let t = &out[n];
        json!([
            t["from"],
            t["action"],
            t["codec"],
            t["channels"],
            t["kbps"],
            t["language"],
            t["default"]
        ])
    };
    // The Japanese track has 448 kbps, and what is made of it no more.
    assert_eq!(row(0), json!([2, "encode", "opus", 6, 448, "jpn", true]));
    assert_eq!(row(1), json!([2, "compat", "eac3", 6, 448, "jpn", false]));
    assert_eq!(row(2), json!([1, "encode", "opus", 8, 896, "eng", false]));
    assert_eq!(row(3), json!([1, "compat", "eac3", 6, 640, "eng", false]));
    assert_eq!(out.as_array().unwrap().len(), 4);
    assert_eq!(out[0]["title"], "Opus 5.1");
    let args = w.wrote(Tool::Ffmpeg);
    assert!(has(&args, &["-disposition:a:0", "default"]) && has(&args, &["-disposition:a:1", "0"]));
    assert_eq!(evidence(&done)["measured"]["dropped"][0]["index"], 3);
}

/// Tracks by their tags, the best one first.
fn tagged(tags: &[&str]) -> Value {
    let mut film = film();
    let mut streams = vec![film["streams"][0].clone()];
    for (n, tag) in tags.iter().enumerate() {
        let tags = if tag.is_empty() {
            json!({})
        } else {
            json!({"language": tag})
        };
        let channels = [8, 6, 2][n];
        streams.push(
            json!({"index": n + 1, "codec_type": "audio", "codec_name": "eac3",
            "channels": channels, "bit_rate": "448000", "duration": "100", "tags": tags}),
        );
    }
    film["streams"] = json!(streams);
    film
}

/// The choice Bridge made for the same tracks of a Japanese film, case by case: the tags, a language
/// kept beside the original, what is said in each track, the tracks kept with their languages, the
/// ones dropped with why, and the ones listened to.
#[test]
fn what_is_said_in_a_track_goes_before_its_tag() {
    type Case = (
        &'static [&'static str],
        &'static [&'static str],
        &'static [&'static str],
        &'static [(i64, &'static str)],
        &'static [(i64, &'static str)],
        &'static [i64],
    );
    const ELSEWHERE: &str = "its language was found in another track";
    let cases: [Case; 15] = [
        // One track carries the original's tag and nothing else is wanted: there is no choice.
        (
            &["jpn", "eng"],
            &[],
            &["en", "ja"],
            &[(1, "jpn")],
            &[(2, "language eng")],
            &[],
        ),
        (
            &["eng", "jpn"],
            &[],
            &["en", "ja"],
            &[(2, "jpn")],
            &[(1, "language eng")],
            &[],
        ),
        // A dub tagged as the original does not take its place.
        (
            &["jpn", ""],
            &[],
            &["en", "ja"],
            &[(2, "jpn")],
            &[(1, "speech eng")],
            &[1, 2],
        ),
        (
            &["", ""],
            &[],
            &["en", "ja"],
            &[(2, "jpn")],
            &[(1, "speech eng")],
            &[1, 2],
        ),
        // Nothing heard: the tag decides.
        (
            &["jpn", "jpn"],
            &[],
            &["und", "ja"],
            &[(1, "jpn")],
            &[(2, ELSEWHERE)],
            &[1],
        ),
        // No track is the original: the best one stays as it is tagged.
        (
            &["jpn", "jpn"],
            &[],
            &["en", "en"],
            &[(1, "jpn")],
            &[(2, "speech eng")],
            &[1, 2],
        ),
        // The tags rule out every track.
        (
            &["eng", "ger"],
            &[],
            &["en", "ja"],
            &[(2, "jpn")],
            &[(1, "speech eng")],
            &[1, 2],
        ),
        (
            &["eng", "ger"],
            &[],
            &["en", "de"],
            &[(1, "und")],
            &[(2, "speech deu")],
            &[1, 2],
        ),
        // The tags of two tracks are the wrong way round.
        (
            &["jpn", "eng"],
            &["eng"],
            &["en", "ja"],
            &[(2, "jpn"), (1, "eng")],
            &[],
            &[1, 2],
        ),
        (
            &["jpn", "eng"],
            &["eng"],
            &["ja", "en"],
            &[(1, "jpn"), (2, "eng")],
            &[],
            &[1, 2],
        ),
        (
            &["eng", "jpn", "eng"],
            &["eng"],
            &["fr", "ja", "en"],
            &[(2, "jpn"), (1, "eng")],
            &[(3, ELSEWHERE)],
            &[1, 2],
        ),
        (
            &["", "eng"],
            &["eng"],
            &["en", "en"],
            &[(1, "eng")],
            &[(2, "speech eng")],
            &[1, 2],
        ),
        (&["jpn"], &["eng"], &["en"], &[(1, "eng")], &[], &[1]),
        (&["eng"], &["eng"], &["ja"], &[(1, "jpn")], &[], &[1]),
        (&[""], &[], &["en"], &[(1, "und")], &[], &[1]),
    ];
    for (tags, more, said, kept, dropped, listened) in cases {
        let source = tagged(tags);
        let languages = if more.is_empty() {
            json!("original")
        } else {
            json!({"original_and": more})
        };
        let settings = json!({"languages": languages, "codec": "opus", "asr": true});
        let mut heard = BTreeMap::new();
        let mut order = Vec::new();
        while let Some(i) = crate::unheard(&source, &settings, Some("ja"), &heard) {
            order.push(i);
            heard.insert(i, said[i as usize - 1].to_string());
        }
        assert_eq!(order, listened, "{tags:?} {said:?}");
        let mut a = ask(0, one("audio", settings));
        a.run["heard"] = json!(heard);
        let done = world(source).walk(a);
        assert!(done.ok, "{:?}", done.log);
        let measured = &evidence(&done)["measured"];
        let rows = |of: &str, index: &str, word: &str| -> Vec<(i64, String)> {
            let rows = measured[of].as_array().unwrap().iter();
            rows.map(|t| {
                (
                    t[index].as_i64().unwrap(),
                    t[word].as_str().unwrap().to_string(),
                )
            })
            .collect()
        };
        let want = |of: &[(i64, &str)]| -> Vec<(i64, String)> {
            of.iter().map(|(i, w)| (*i, w.to_string())).collect()
        };
        assert_eq!(
            rows("tracks_out", "from", "language"),
            want(kept),
            "{tags:?} {said:?}"
        );
        assert_eq!(
            rows("dropped", "index", "why"),
            want(dropped),
            "{tags:?} {said:?}"
        );
        let told: Vec<i64> = measured["speech"]
            .as_array()
            .into_iter()
            .flatten()
            .map(|t| t["index"].as_i64().unwrap())
            .collect();
        assert_eq!(told, listened, "{tags:?} {said:?}");
    }
}

#[test]
fn a_language_heard_as_its_neighbor_is_still_the_original() {
    let settings = json!({"languages": "original", "codec": "opus", "asr": true});
    for (original, said) in [("no", "nn"), ("zho", "yue"), ("hr", "sr"), ("hi", "ur")] {
        let mut a = ask(0, one("audio", settings.clone()));
        a.run["title"] = json!({"original_language": original});
        a.run["heard"] = json!({"1": said, "2": "en"});
        let done = world(tagged(&["", ""])).walk(a);
        let kept = &evidence(&done)["measured"]["tracks_out"][0];
        assert_eq!(kept["from"], 1, "{original} {said}");
        assert_eq!(kept["language"], crate::media::language(original));
    }
}

#[test]
fn nobody_listens_where_the_tags_have_no_say() {
    let none = BTreeMap::new();
    for settings in [
        json!({"languages": "original"}),
        json!({"codec": "copy", "asr": true}),
        json!({"default": "keep", "asr": true}),
        json!({"asr": "yes"}),
    ] {
        assert_eq!(
            crate::unheard(&tagged(&["", ""]), &settings, Some("jpn"), &none),
            None,
            "{settings}"
        );
    }
    let asks = json!({"languages": "original", "asr": true});
    assert_eq!(crate::unheard(&tagged(&["", ""]), &asks, None, &none), None);
    assert_eq!(crate::unheard(&json!([]), &asks, Some("jpn"), &none), None);
    // A run handed over without it: the tags decide, and the run says so.
    let done = world(tagged(&["", "jpn"])).walk(ask(0, one("audio", asks)));
    let measured = &evidence(&done)["measured"];
    assert_eq!(measured["tracks_out"][0]["from"], 1);
    assert_eq!(
        measured["speech"],
        json!([{"index": 1, "tagged": "und", "heard": null}])
    );
    assert!(done.log.iter().any(|l| l.contains("not listened to")));
}

#[test]
fn copied_audio_is_left_for_the_join_with_the_original_first() {
    let mut w = world(film());
    let done = w.walk(ask(
        0,
        one("audio", json!({"default": "original", "codec": "copy"})),
    ));
    let product = &evidence(&done)["measured"]["product"];
    assert_eq!(product["source"], json!([1, 2, 3]));
    assert_eq!(product["props"]["2"]["default"], true);
    assert_eq!(product["props"]["1"]["default"], false);
    // The language is not known: every track keeps its flag.
    let mut a = ask(
        0,
        one("audio", json!({"default": "original", "codec": "copy"})),
    );
    a.run["title"] = json!({});
    let done = world(film()).walk(a);
    assert_eq!(evidence(&done)["measured"]["product"]["props"], json!({}));
    // And where a step keeps audio by language, it fails.
    let mut a = ask(0, one("audio", json!({"languages": "original"})));
    a.run["title"] = json!({"original_language": null});
    assert!(!world(film()).walk(a).ok);
}

#[test]
fn copied_audio_leaves_the_dubs_beside_the_original_behind() {
    let settings = json!({"codec": "copy", "default": "original", "dubs": "drop"});
    // Untagged, the original a second time and another dub.
    let mut source = film();
    for (index, tag) in [(6, "und"), (7, "jpn"), (8, "fre")] {
        source["streams"].as_array_mut().unwrap().push(
            json!({"index": index, "codec_type": "audio", "codec_name": "aac", "channels": 2,
                   "duration": "100", "tags": {"language": tag}}),
        );
    }
    let done = world(source.clone()).walk(ask(0, one("audio", settings.clone())));
    let measured = &evidence(&done)["measured"];
    assert_eq!(measured["product"]["source"], json!([2, 6, 7, 3]));
    assert_eq!(
        measured["dropped"],
        json!([{"index": 1, "why": "a dub in eng"}, {"index": 8, "why": "a dub in fra"}])
    );
    assert_eq!(measured["product"]["props"]["2"]["default"], true);
    // Of two tracks of the original, the one the file plays first still does.
    source["streams"][7]["disposition"] = json!({"default": 1});
    let done = world(source.clone()).walk(ask(0, one("audio", settings.clone())));
    let props = &evidence(&done)["measured"]["product"]["props"];
    assert_eq!(
        (&props["7"]["default"], &props["2"]["default"]),
        (&json!(true), &json!(false))
    );
    // Not one track goes where none is tagged as the original, or it is not known.
    for original in [json!("kor"), Value::Null] {
        let mut a = ask(0, one("audio", settings.clone()));
        a.run["title"] = json!({"original_language": original});
        let done = world(source.clone()).walk(a);
        let measured = &evidence(&done)["measured"];
        assert_eq!(measured["product"]["source"], json!([1, 2, 6, 7, 8, 3]));
        assert_eq!(measured["dropped"], json!([]));
    }
}

#[test]
fn copied_audio_gains_one_compatibility_track_beside_the_one_that_plays_first() {
    let settings =
        json!({"codec": "copy", "compat": {"codec": "ac3", "channels": "5.1", "kbps": 640}});
    let mut w = world(film());
    let done = w.walk(ask(0, one("audio", settings.clone())));
    let args = w.wrote(Tool::Ffmpeg);
    assert!(has(&args, &["-map", "0:1"]) && has(&args, &["-c:a:0", "copy"]));
    assert!(has(
        &args,
        &["-c:a:1", "ac3", "-b:a:1", "640k", "-ac:a:1", "6"]
    ));
    assert!(has(&args, &["-c:a:2", "copy"]) && has(&args, &["-c:a:3", "copy"]));
    assert_eq!(
        evidence(&done)["measured"]["product"],
        json!({"kind": "audio", "file": "work/audio.mka", "tracks": 4})
    );
    // The track that played first still does, and nothing else is set to.
    assert!(has(&args, &["-disposition:a:0", "default"]));
    assert!(has(&args, &["-disposition:a:1", "0"]));

    // A file that has such a track in that language is copied as it is.
    let mut has_it = film();
    has_it["streams"][2]["codec_name"] = json!("ac3");
    has_it["streams"][2]["tags"]["language"] = json!("eng");
    let mut w = world(has_it);
    let done = w.walk(ask(0, one("audio", settings)));
    assert_eq!(
        evidence(&done)["measured"]["product"]["source"],
        json!([1, 2, 3])
    );
}

#[test]
fn image_subtitles_go_and_text_is_taken_from_the_source() {
    let done = world(film()).walk(ask(
        0,
        one(
            "subtitles",
            json!({"keep_text": ["en"], "drop_bitmap": true, "retry_without": true}),
        ),
    ));
    let measured = &evidence(&done)["measured"];
    assert_eq!(measured["product"]["source"], json!([4]));
    assert_eq!(measured["product"]["props"]["4"]["language"], "eng");
    assert_eq!(measured["dropped"][0]["why"], "image subtitles");
}

fn joining(parts: &[(&str, Value, Value)]) -> Ask {
    let mut steps: Vec<Value> = parts
        .iter()
        .map(|(kind, settings, _)| json!({"kind": kind, "settings": settings}))
        .collect();
    steps.push(json!({"kind": "join", "settings": {}}));
    let mut a = ask(parts.len(), json!(steps));
    a.evidence = parts
        .iter()
        .enumerate()
        .map(|(i, (.., product))| (i, json!({"ok": true, "measured": {"product": product}})))
        .collect();
    a
}

#[test]
fn the_join_copies_what_no_step_made() {
    let mut w = world(film());
    let mut a = joining(&[(
        "video",
        json!({}),
        json!({"kind": "video", "file": "work/video.mkv", "tracks": 1}),
    )]);
    a.run["output"] = json!({"name": "@options (2019) [HEVC]"});
    let done = w.walk(a);
    assert!(done.ok, "{:?}", done.log);
    let args = w.wrote(Tool::Mkvmerge);
    assert!(
        has(&args, &["--track-order", "0:0,1:1,1:2,1:3,1:4,1:5"]),
        "{args:?}"
    );
    assert!(has(&args, &["--title", "Night Harbor"]));
    assert!(has(
        &args,
        &[
            "--no-video",
            "--audio-tracks",
            "1,2,3",
            "--subtitle-tracks",
            "4,5"
        ]
    ));
    assert_eq!(
        evidence(&done)["measured"]["product"]["file"],
        "work/@options (2019) [HEVC].mkv"
    );
    // Its arguments go through a file.
    assert!(
        w.acts
            .iter()
            .any(|a| matches!(a, Act::Run { by_file: true, .. }))
    );
}

#[test]
fn a_file_with_nothing_to_change_is_not_written_again() {
    let mut source = film();
    source["streams"].as_array_mut().unwrap().truncate(5);
    source["streams"][2]["disposition"] = json!({"default": 1});
    source["streams"][1]["disposition"] = json!({});
    // The steps of a flow that strips, over what each of them took from the source.
    let strips = |audio: Value, subtitles: Value| {
        joining(&[
            (
                "video",
                json!({"codec": "copy"}),
                json!({"kind": "video", "source": [0]}),
            ),
            (
                "audio",
                json!({"codec": "copy", "dubs": "drop"}),
                json!({"kind": "audio", "source": audio, "props": {
                    "1": {"default": false}, "2": {"default": true}, "3": {"default": false}}}),
            ),
            (
                "subtitles",
                json!({"drop_bitmap": true, "flag_forced": true}),
                json!({"kind": "subtitles", "source": [4], "props": {"4": subtitles}}),
            ),
        ])
    };
    let as_it_is = || strips(json!([1, 2, 3]), json!({"default": false, "forced": false}));
    let mut w = world(source.clone());
    let done = w.walk(as_it_is());
    let result = done.result.unwrap();
    assert_eq!(
        (&result["ok"], &result["not_needed"], &result["reason"]),
        (&json!(true), &json!(true), &json!("Nothing to change"))
    );
    assert!(!w.acts.iter().any(|a| matches!(a, Act::Take { .. })));
    // A track fewer, a flag more, another name or another container: it is written.
    let mut renamed = as_it_is();
    renamed.run["output"] = json!({"name": "Night Harbor (2019) [HEVC]"});
    let mut other = source.clone();
    other["format"]["format_name"] = json!("mov,mp4,m4a,3gp,3g2,mj2");
    // A flow that asks for no choice of tracks wants the file written anew.
    let plain = joining(&[(
        "video",
        json!({"codec": "copy"}),
        json!({"kind": "video", "source": [0]}),
    )]);
    for (source, a) in [
        (
            source.clone(),
            strips(json!([2, 3]), json!({"default": false, "forced": false})),
        ),
        (
            source.clone(),
            strips(json!([1, 2, 3]), json!({"default": false, "forced": true})),
        ),
        (source.clone(), renamed),
        (other, as_it_is()),
        (source, plain),
    ] {
        let mut w = world(source);
        let done = w.walk(a);
        assert!(done.ok && w.acts.iter().any(|a| matches!(a, Act::Take { .. })));
    }
}

#[test]
fn the_join_is_made_again_without_subtitles_when_a_track_is_lost() {
    let parts = |retry: bool| {
        joining(&[
            ("video", json!({}), json!({"kind": "video", "source": [0]})),
            (
                "subtitles",
                json!({"retry_without": retry}),
                json!({"kind": "subtitles", "source": [4], "props": {"4": {"default": true, "forced": false}}}),
            ),
        ])
    };
    let mut w = world(film());
    w.made["streams"][1]["duration"] = json!("50");
    let done = w.walk(parts(true));
    assert_eq!(
        evidence(&done)["measured"]["retried_without_subtitles"],
        true
    );
    assert!(has(&w.wrote(Tool::Mkvmerge), &["--no-subtitles"]));
    let mut w = world(film());
    w.made["streams"][1]["duration"] = json!("50");
    let done = w.walk(parts(false));
    assert!(done.ok && has(&w.wrote(Tool::Mkvmerge), &["--default-track-flag", "4:1"]));
}

#[test]
fn a_source_that_starts_late_keeps_step_with_what_was_made() {
    let mut source = film();
    source["format"]["start_time"] = json!("1.4");
    let mut w = world(source);
    let product = json!({"kind": "video", "file": "work/video.mkv", "tracks": 1});
    let done = w.walk(joining(&[("video", json!({}), product)]));
    assert_eq!(
        evidence(&done)["measured"]["sync_ms"],
        json!({"source": 0, "work": 1400})
    );
    assert!(has(&w.wrote(Tool::Mkvmerge), &["--sync", "0:1400"]));
}

#[test]
fn the_output_is_decoded_and_named() {
    let mut a = ask(
        1,
        json!([
            {"kind": "join", "settings": {}},
            {"kind": "verify", "settings": {"health": "quick"}},
            {"kind": "result", "settings": {}},
        ]),
    );
    a.evidence = BTreeMap::from([(
        0,
        json!({"ok": true, "measured": {"product": {"kind": "output", "file": "work/Out.mkv"}}}),
    )]);
    let mut w = world(film());
    let done = w.walk(a.clone());
    assert!(done.ok, "{:?}", done.log);
    assert_eq!(evidence(&done)["measured"]["checks"][0]["ok"], true);
    let decoded = w.acts.iter().filter(|a| {
        matches!(
            a,
            Act::Run {
                tool: Tool::Ffmpeg,
                ..
            }
        )
    });
    assert_eq!(decoded.count(), 3);
    a.index = 2;
    let result = world(film()).walk(a).result.unwrap();
    assert_eq!(result["ok"], true);
    assert_eq!(result["output"]["path"], format!("{DIR}/work/Out.mkv"));
    assert_eq!(result["output"]["streams"].as_array().unwrap().len(), 6);
}

#[test]
fn a_run_that_names_another_file_or_an_unknown_setting_starts_nothing() {
    let refused = |a: &Ask| matches!(advance(a), Reply::Refused(_));
    let good = ask(0, one("audio", json!({})));
    assert!(!refused(&good));
    for (key, value) in [
        ("schema", json!(1)),
        ("file", json!("other.mkv")),
        ("steps", json!([])),
        ("steps", json!([{"kind": "shell", "settings": {}}])),
    ] {
        let mut a = good.clone();
        a.run[key] = value;
        assert!(refused(&a), "{key}");
    }
    let mut a = good.clone();
    a.file = "../run.json".to_string();
    a.run["file"] = json!("../run.json");
    assert!(refused(&a));
    let mut w = world(film());
    let done = w.walk(ask(0, one("audio", json!({"arguments": "-f"}))));
    assert!(!done.ok && !w.acts.iter().any(|a| matches!(a, Act::Run { .. })));
    // An answer to something that was not asked.
    let mut a = good;
    a.seen.push(Seen {
        act: Act::Forget,
        got: Got::default(),
    });
    assert!(refused(&a));
}
