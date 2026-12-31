use super::*;
use serde_json::json;
use std::collections::BTreeMap;

/// Every value the catalog's media info held, and the managers' other words, with the names
/// they read as (`tests/data/media.json`).
fn cases() -> Value {
    serde_json::from_str(include_str!("../../tests/data/media.json")).unwrap()
}

fn list<'a>(v: &'a Value, key: &str) -> &'a [Value] {
    v[key].as_array().unwrap()
}

#[test]
fn every_video_codec_the_catalog_holds_reads_as_one_name() {
    for c in list(&cases(), "video") {
        let read = read(&json!({ "videoCodec": c["in"] }));
        assert_eq!(
            read.video.as_ref().map(Video::name),
            c["name"].as_str(),
            "{c}"
        );
    }
    // Words that are one codec are one value: a filter of H.264 holds them all.
    assert_eq!(Video::read("x264"), Video::read("AVC"));
    assert_eq!(Video::read("x265"), Video::read("h265"));
    assert_eq!(Video::read("WMV"), Some(Video::Other("WMV".to_string())));
}

#[test]
fn every_audio_codec_reads_with_its_object_format() {
    for c in list(&cases(), "audio") {
        let read = read(&json!({ "audioCodec": c["in"] }));
        assert_eq!(
            read.audio.map(|a| a.name()).as_deref(),
            c["name"].as_str(),
            "{c}"
        );
    }
    let atmos = Audio::read("TrueHD Atmos").unwrap();
    assert_eq!(atmos.codec, AudioCodec::TrueHd);
    assert_eq!(atmos.object, Some(Object::Atmos));
    let x = Audio::read("DTS-X").unwrap();
    assert_eq!(
        (x.codec, x.object),
        (AudioCodec::DtsHdMa, Some(Object::DtsX))
    );
}

#[test]
fn channels_read_as_a_layout_and_a_bare_count_stays_a_count() {
    for c in list(&cases(), "channels") {
        let read = read(&json!({ "audioChannels": c["in"] }));
        assert_eq!(
            read.channels.map(|ch| ch.name()).as_deref(),
            c["name"].as_str(),
            "{c}"
        );
    }
    // A number written with its point is a layout: 5.0 is five channels, not a count of five.
    let info: Value = serde_json::from_str(r#"{"audioChannels": 5.0}"#).unwrap();
    assert_eq!(
        read(&info).channels,
        Some(Channels::Layout { main: 5, low: 0 })
    );
}

#[test]
fn bit_depth_and_languages_read_as_the_manager_gives_them() {
    let all = cases();
    for c in list(&all, "bitDepth") {
        let read = read(&json!({ "videoBitDepth": c["in"] }));
        assert_eq!(read.bit_depth.map(u64::from), c["out"].as_u64(), "{c}");
    }
    for c in list(&all, "languages") {
        let read = read(&json!({ "audioLanguages": c["in"] }));
        let want: Vec<String> = serde_json::from_value(c["out"].clone()).unwrap();
        assert_eq!(read.languages, want, "{c}");
    }
}

#[test]
fn every_dynamic_range_reads_as_one_name() {
    for c in list(&cases(), "range") {
        let mut info = json!({
            "videoDynamicRange": c["in"][0],
            "videoDynamicRangeType": c["in"][1],
        });
        if c["video"] == json!(true) {
            info["videoCodec"] = json!("x265");
        }
        assert_eq!(
            read(&info).range.map(|r| r.name()).as_deref(),
            c["name"].as_str(),
            "{c}"
        );
    }
    // The profile, where a probe knows it, is part of the name.
    let dv = read(&json!({"videoCodec": "x265", "videoDynamicRangeType": "DV HDR10"}))
        .with_dolby_vision_profile(8);
    assert_eq!(dv.names().range.as_deref(), Some("DV P8 HDR10"));
    let sdr =
        read(&json!({"videoCodec": "x265", "videoDynamicRange": ""})).with_dolby_vision_profile(8);
    assert_eq!(sdr.names().range.as_deref(), Some("SDR"));
    assert!(dv.range.unwrap().is_hdr() && !Range::Sdr.is_hdr());
}

#[test]
fn a_whole_file_reads_into_its_names() {
    for c in list(&cases(), "files") {
        let facts = read(&c["info"]);
        assert_eq!(
            serde_json::to_value(facts.names()).unwrap(),
            c["names"],
            "{c}"
        );
        let want: Vec<String> = serde_json::from_value(c["languages"].clone()).unwrap();
        assert_eq!(facts.languages, want, "{c}");
    }
    assert!(read(&Value::Null).is_empty());
    assert!(read(&json!({})).is_empty());
}

#[test]
fn every_name_reads_back_as_its_own_value() {
    let names = words();
    for v in [
        Video::H264,
        Video::Hevc,
        Video::Av1,
        Video::Vc1,
        Video::Mpeg2,
        Video::Mpeg4Part2,
        Video::Vp9,
    ] {
        assert_eq!(Video::read(v.name()), Some(v.clone()));
    }
    for (name, _) in &names {
        let video = Video::read(name).filter(|v| !matches!(v, Video::Other(_)));
        let audio = Audio::read(name).filter(|a| !matches!(a.codec, AudioCodec::Other(_)));
        let range = Range::read("", name, true).filter(|r| !matches!(r, Range::Other(_)));
        let back = video
            .map(|v| v.name().to_string())
            .or(audio.map(|a| a.name()))
            .or(range.map(|r| r.name()));
        assert_eq!(back.as_deref(), Some(name.as_str()), "{name}");
    }
    let p8 = Range::read("HDR", "DV P8 HDR10", true).unwrap();
    assert_eq!(p8.name(), "DV P8 HDR10");
}

#[test]
fn the_words_a_search_finds_each_name_by_are_the_cases_words() {
    let served: BTreeMap<String, Vec<String>> = words()
        .into_iter()
        .map(|(n, w)| (n, w.iter().map(|x| x.to_string()).collect()))
        .collect();
    let want: BTreeMap<String, Vec<String>> =
        serde_json::from_value(cases()["words"].clone()).unwrap();
    assert_eq!(served, want);
    // Each word is lower case, and none is the name itself: a search matches the name already.
    for (name, list) in &served {
        for w in list {
            assert_eq!(*w, w.to_lowercase(), "{name}");
            assert_ne!(*w, name.to_lowercase(), "{name}");
        }
    }
}
