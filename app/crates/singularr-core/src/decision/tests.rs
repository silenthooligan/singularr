use super::*;
use crate::edition::EditionList;
use crate::policy::{Condition, EvalContext, Fact, MediaInfo, Policy, Truth};
use crate::release::{AudioCodec, HdrFormat, Resolution, Source, VideoCodec, parse};

/// A profile for movies that blocks H.264, rewards any codec but H.264 through a `not`, and
/// avoids files over 40 GB; and one for shows.
const POLICY: &str = r#"
name = "decision-test"
version = "1"

[[traits]]
id = "source.remux"
label = "Remux"
why = "The disc untouched"
category = "source"
when = { source = ["Remux"] }

[[traits]]
id = "source.bluray"
label = "Blu-ray encode"
why = "Encoded from the disc"
category = "source"
when = { source = ["BluRay"] }

[[traits]]
id = "source.webdl"
label = "WEB-DL"
why = "The stream as delivered"
category = "source"
when = { source = ["WebDl"] }

[[traits]]
id = "video.hevc"
label = "Picture: HEVC"
why = "Codec"
category = "video"
when = { video_codec = ["H265"] }

[[traits]]
id = "video.h264"
label = "Picture: H.264"
why = "Codec"
category = "video"
when = { video_codec = ["H264"] }

[[traits]]
id = "rule.not-h264"
label = "Any codec but H.264"
why = "Advanced rule"
category = "other"
when = { not = { video_codec = ["H264"] } }

[[traits]]
id = "release.fixed"
label = "Proper or repack"
why = "A fixed release"
category = "other"
when = { proper_or_repack = true }

[[traits]]
id = "size.movies.large"
label = "Size: above range"
why = "40 GB"
category = "size"
when = { min_size_gb = 40.0 }

[[lanes]]
id = "movies"
label = "Movies, 1080p"
ladder = [["Remux-1080p"], ["Bluray-1080p"], ["WEBDL-1080p", "WEBRip-1080p"]]
min_score = 0
upgrade_step = 20
cutoff_score = 140

[lanes.points]
"source.remux" = 100
"source.bluray" = 80
"source.webdl" = 60
"video.hevc" = 30
"video.h264" = -1000000
"rule.not-h264" = 15
"release.fixed" = 25
"size.movies.large" = -40

[[lanes]]
id = "shows"
label = "Shows, 1080p"
ladder = [["Bluray-1080p"], ["WEBDL-1080p", "WEBRip-1080p"]]
min_score = 0
upgrade_step = 10
cutoff_score = 400

[lanes.points]
"source.bluray" = 60
"source.webdl" = 50
"video.hevc" = 30
"release.fixed" = 25

[[protections]]
id = "keep"
label = "a title tagged keep is left as it is"
why = "Kept as it was imported"
tags = ["keep"]
"#;

/// A profile for shows that blocks other languages and Dolby Vision, as the profile editor
/// writes Block.
const BLOCKS: &str = r#"
name = "decision-blocks"
version = "1"

[[traits]]
id = "source.webdl"
label = "WEB-DL"
why = "The stream as delivered"
category = "source"
when = { source = ["WebDl"] }

[[traits]]
id = "languages.other"
label = "Languages: Other"
why = "Block"
category = "languages"
when = { original_language = false }

[[traits]]
id = "range.dv"
label = "Dynamic range: Dolby Vision"
why = "Block"
category = "range"
when = { hdr = ["DolbyVision"] }

[[lanes]]
id = "shows"
label = "Shows, 1080p"
ladder = [["WEBDL-1080p", "WEBRip-1080p"]]
min_score = 0

[lanes.points]
"source.webdl" = 50
"languages.other" = -1000000
"range.dv" = -1000000
"#;

/// A profile for movies with one quality step, small penalties on facts a name may leave out,
/// and a rule that reads the codec through a `not`.
const PENALTIES: &str = r#"
name = "decision-penalties"
version = "1"

[[traits]]
id = "source.bluray"
label = "Blu-ray encode"
why = "Encoded from the disc"
category = "source"
when = { source = ["BluRay"] }

[[traits]]
id = "source.webdl"
label = "WEB-DL"
why = "The stream as delivered"
category = "source"
when = { source = ["WebDl"] }

[[traits]]
id = "rule.not-av1"
label = "Any codec but AV1"
why = "Advanced rule"
category = "other"
when = { not = { video_codec = ["Av1"] } }

[[traits]]
id = "video.av1"
label = "Picture: AV1"
why = "Avoided"
category = "video"
when = { video_codec = ["Av1"] }

[[traits]]
id = "audio.aac"
label = "Sound: AAC"
why = "Avoided"
category = "audio"
when = { audio_codec = ["Aac"] }

[[lanes]]
id = "movies"
label = "Movies, 1080p"
ladder = [["Bluray-1080p", "WEBDL-1080p"]]
min_score = 0
upgrade_step = 20
cutoff_score = 1000

[lanes.points]
"source.bluray" = 120
"source.webdl" = 60
"rule.not-av1" = 30
"video.av1" = -40
"audio.aac" = -50
"#;

const GB: u64 = 1_073_741_824;

/// The policy hash the candidates of these tests are judged under.
const HASH: &str = "policy-1";

fn policy() -> Policy {
    Policy::from_toml(POLICY).unwrap()
}

fn editions() -> &'static EditionList {
    EditionList::shipped()
}

fn movie() -> Wanted {
    Wanted {
        title: "Night Harbor".into(),
        year: Some(2019),
        tmdb: Some(10),
        ..Wanted::default()
    }
}

fn show() -> Wanted {
    Wanted {
        title: "Quiet Coast".into(),
        year: Some(2018),
        tmdb: Some(20),
        tvdb: Some(77),
        episode: Some((1, 2)),
        ..Wanted::default()
    }
}

fn offer(name: &str) -> Offer {
    Offer {
        name: name.into(),
        size: Some(10 * GB),
        source: "Alpha".into(),
        priority: 25,
        ..Offer::default()
    }
}

fn held(name: &str) -> HeldFile {
    let parsed = parse(name);
    HeldFile {
        name: format!("{name}.mkv"),
        edition: editions().read_release(&parsed),
        parsed,
        ctx: EvalContext {
            size_bytes: Some(8 * GB),
            ..EvalContext::default()
        },
    }
}

fn judge_with(
    p: &Policy,
    lane: &str,
    wanted: &Wanted,
    holding: &Holding,
    offers: &[Offer],
) -> Vec<Candidate> {
    let judge = Judge {
        wanted,
        policy: p,
        policy_hash: HASH,
        lane: p.lane(lane).unwrap(),
        editions: editions(),
        holding,
    };
    offers.iter().map(|o| assess(&judge, o)).collect()
}

fn judge(lane: &str, wanted: &Wanted, holding: &Holding, offers: &[Offer]) -> Vec<Candidate> {
    judge_with(&policy(), lane, wanted, holding, offers)
}

/// The automatic choice in `lane` of `p`, whose hash is `hash` now.
fn choose_in(
    p: &Policy,
    hash: &str,
    lane: &str,
    holding: &Holding,
    candidates: &[Candidate],
) -> Choice {
    let profile = p.lane(lane).map(|lane| Profile { lane, policy: hash });
    choose(candidates, profile, holding, 3, 3)
}

fn decide_on(lane: &str, holding: &Holding, candidates: &[Candidate]) -> Choice {
    choose_in(&policy(), HASH, lane, holding, candidates)
}

fn codes(c: &Candidate) -> Vec<&str> {
    c.reasons.iter().map(|r| r.code.as_str()).collect()
}

fn taken(choice: &Choice) -> Option<(usize, &str)> {
    match choice {
        Choice::Take { index, reason } => Some((*index, reason.code.as_str())),
        Choice::Hold { .. } => None,
    }
}

fn held_for(choice: &Choice) -> Option<(&str, Option<usize>)> {
    match choice {
        Choice::Hold { reason, index } => Some((reason.code.as_str(), *index)),
        Choice::Take { .. } => None,
    }
}

#[test]
fn the_identity_is_settled_before_the_score() {
    let mut wanted = show();
    wanted.tvdb = None;
    wanted.tmdb = Some(10);
    let id = |w: &Wanted, o: &Offer| identify(w, o, &parse(&o.name), editions(), &[]);
    for (name, status, label) in [
        (
            "Quiet.Coast.2018.S01E02.1080p.WEB-DL",
            Status::Matched,
            "Matched by release name",
        ),
        (
            "Quiet.Coast.S01E01.1080p.WEB-DL",
            Status::Mismatch,
            "Other episode",
        ),
        (
            "Quiet.Coast.S01.1080p.WEB-DL",
            Status::Mismatch,
            "Includes other episodes",
        ),
        ("Other.Show.S01E02.WEB-DL", Status::Mismatch, "Other title"),
    ] {
        let found = id(&wanted, &offer(name));
        assert_eq!(
            (found.status, found.label.as_str()),
            (status, label),
            "{name}"
        );
    }
    // A provider ID that disagrees is another title, whatever the name says.
    let mut conflicting = offer("Quiet.Coast.S01E02.1080p.WEB-DL");
    conflicting.tmdb = Some(10);
    conflicting.imdb = Some(44);
    wanted.imdb = Some(33);
    let found = id(&wanted, &conflicting);
    assert_eq!(found.label, "Conflicting title ID");
    assert_eq!(found.status, Status::Mismatch);
    // An agreeing ID matches by ID and leaves the name's title aside.
    conflicting.imdb = Some(33);
    conflicting.name = "Different.Words.S01E02.1080p.WEB-DL".into();
    let found = id(&wanted, &conflicting);
    assert_eq!((found.status, found.by), (Status::Matched, MatchedBy::Id));
    assert_eq!(found.label, "Matched by provider ID");
    // By name, a namesake in the catalog makes it a title another record could fit.
    wanted.imdb = None;
    wanted.namesake_years.push(Some(2018));
    let found = id(&wanted, &offer("Quiet.Coast.S01E02.1080p.WEB-DL"));
    assert_eq!(found.status, Status::Ambiguous);
    assert_eq!(found.label, "Another title could fit");
    // A movie by name: the year decides, and a name without one is unconfirmed.
    let mut film = movie();
    film.tmdb = None;
    for (name, status, label) in [
        (
            "Night.Harbor.2019.1080p.BluRay",
            Status::Matched,
            "Matched by release name",
        ),
        (
            "Night.Harbor.2010.1080p.BluRay",
            Status::Mismatch,
            "Different release year",
        ),
        (
            "Night.Harbor.1080p.BluRay",
            Status::Ambiguous,
            "Release year unconfirmed",
        ),
        (
            "Night.Harbor.S01E01.1080p.BluRay",
            Status::Mismatch,
            "TV release",
        ),
    ] {
        let found = id(&film, &offer(name));
        assert_eq!(
            (found.status, found.label.as_str()),
            (status, label),
            "{name}"
        );
    }
}

#[test]
fn an_unknown_fact_earns_nothing_and_passes_no_rule_that_protects() {
    let candidates = judge(
        "movies",
        &movie(),
        &Holding::Nothing,
        &[
            offer("Night.Harbor.2019.1080p.BluRay.x265-GRP"),
            offer("Night.Harbor.2019.1080p.BluRay-GRP"),
            offer("Night.Harbor.2019.1080p.BluRay.x264-GRP"),
        ],
    );
    let [known, silent, blocked] = &candidates[..] else {
        unreachable!()
    };
    // Every fact known: Blu-ray 80, HEVC 30, any codec but H.264 15.
    assert!(known.accepted, "{:?}", known.reasons);
    assert_eq!(known.score, Some(125));
    assert!(
        known
            .parts
            .iter()
            .all(|p| p.counted && p.unknown.is_empty())
    );
    // The name says no codec: the `not` earns nothing, and the block on H.264 is not passed.
    assert!(!silent.accepted);
    assert_eq!(silent.score, Some(80));
    assert_eq!(codes(silent), ["unknown_video_codec"]);
    assert_eq!(silent.reasons[0].label, "Video codec unknown");
    assert_eq!(silent.reasons[0].detail.as_deref(), Some("Picture: H.264"));
    let not = silent
        .parts
        .iter()
        .find(|p| p.label == "Any codec but H.264")
        .unwrap();
    assert!(!not.counted);
    assert_eq!(not.unknown, [Fact::VideoCodec]);
    let block = silent
        .parts
        .iter()
        .find(|p| p.label == "Picture: H.264")
        .unwrap();
    assert!(!block.counted && block.points < 0);
    // A known H.264 is refused by its score.
    assert_eq!(codes(blocked), ["below_minimum"]);
    // The size range: a release whose size is not reported does not pass it.
    let mut no_size = offer("Night.Harbor.2019.1080p.BluRay.x265-GRP");
    no_size.size = None;
    let c = &judge("movies", &movie(), &Holding::Nothing, &[no_size])[0];
    assert_eq!(codes(c), ["unknown_size"]);
    assert_eq!(c.reasons[0].label, "Size unknown");
    assert_eq!(c.reasons[0].detail.as_deref(), Some("Size: above range"));
    // A release that does not pass is never taken.
    let choice = decide_on("movies", &Holding::Nothing, &candidates[1..]);
    assert_eq!(held_for(&choice), Some(("none_accepted", None)));
}

#[test]
fn an_upgrade_is_taken_only_above_the_current_file_and_under_the_cutoff() {
    let web = Holding::Files(vec![held("Night.Harbor.2019.1080p.WEB-DL.x265-GRP")]);
    let offers = [
        offer("Night.Harbor.2019.1080p.BluRay.x265-GRP"),
        offer("Night.Harbor.2019.1080p.WEB-DL.x265-OTHER"),
    ];
    let c = judge("movies", &movie(), &web, &offers);
    assert!(c[0].accepted);
    assert_eq!(c[0].outcome.as_ref().unwrap().code, "better_quality");
    assert_eq!(c[0].outcome.as_ref().unwrap().label, "Better quality");
    assert_eq!(codes(&c[1]), ["not_better"]);
    assert_eq!(
        taken(&decide_on("movies", &web, &c)),
        Some((0, "better_quality"))
    );
    // From outside the profile: below all it takes is a better quality; a better or unknown
    // file is named as outside, which no replacement goes ahead with.
    for (current, outcome) in [
        ("Night.Harbor.2019.DVDRip.x264-GRP", "better_quality"),
        ("Night.Harbor.2019.2160p.BluRay.x265-GRP", "held_outside"),
        ("Night.Harbor.2019.x265-GRP", "held_outside"),
    ] {
        let outside = Holding::Files(vec![held(current)]);
        let c = judge("movies", &movie(), &outside, &offers);
        assert_eq!(c[0].outcome.as_ref().unwrap().code, outcome, "{current}");
    }
    // A remux at the cutoff score (145 of 140): the same quality is refused, a lower one too.
    let remux = Holding::Files(vec![held("Night.Harbor.2019.1080p.BluRay.REMUX.x265-GRP")]);
    let offers = [
        offer("Night.Harbor.2019.REPACK.1080p.BluRay.REMUX.x265-GRP"),
        offer("Night.Harbor.2019.1080p.BluRay.x265-GRP"),
    ];
    let c = judge("movies", &movie(), &remux, &offers);
    assert_eq!(codes(&c[0]), ["cutoff_met"]);
    assert_eq!(codes(&c[1]), ["lower_quality"]);
    assert_eq!(
        held_for(&decide_on("movies", &remux, &c)),
        Some(("cutoff_met", None))
    );
    // With nothing held the best release is taken.
    let c = judge("movies", &movie(), &Holding::Nothing, &offers);
    assert_eq!(
        taken(&decide_on("movies", &Holding::Nothing, &c)),
        Some((0, "no_file"))
    );
}

/// Groups whose points lie close together, as a guide gives them, imported with no mode named.
#[test]
fn an_import_keeps_close_points_apart_and_a_file_gives_way_only_above_the_step() {
    use crate::profile::{self, ImportMode};
    let groups = [
        ("Gone", 1800),
        ("Gtwo", 1750),
        ("Gthree", 1700),
        ("Gfour", 1650),
        ("Gfive", 1600),
        ("Gsix", 1500),
    ];
    let mut text = String::from("name = \"close\"\nversion = \"1\"\n");
    for (group, _) in groups {
        text += &format!(
            "[[traits]]\nid = \"group.{group}\"\nlabel = \"{group}\"\nwhy = \"Group\"\n\
             category = \"group\"\nwhen = {{ group = [\"{group}\"] }}\n"
        );
    }
    text += "[[lanes]]\nid = \"movies-hd\"\nlabel = \"Movies\"\nladder = [[\"Bluray-1080p\"]]\n\
             min_score = 100\nupgrade_step = 75\ncutoff_score = 3000\n[lanes.points]\n";
    for (group, points) in groups {
        text += &format!("\"group.{group}\" = {points}\n");
    }
    let file = Policy::from_toml(&text).unwrap();
    let model = profile::import_as(&file, profile::guess_kind, ImportMode::default());
    let policy = profile::compile(&model, "1").unwrap();
    let name = |group: &str| format!("Night.Harbor.2019.1080p.BluRay.x265-{group}");
    let against = |current: &str| {
        let holding = Holding::Files(vec![held(&name(current))]);
        let c = judge_with(
            &policy,
            "movies-hd",
            &movie(),
            &holding,
            &[offer(&name("Gtwo"))],
        );
        let choice = choose_in(&policy, HASH, "movies-hd", &holding, &c);
        (c[0].score, taken(&choice).is_some())
    };
    for (group, points) in groups {
        let c = judge_with(
            &policy,
            "movies-hd",
            &movie(),
            &Holding::Nothing,
            &[offer(&name(group))],
        );
        assert_eq!(c[0].score, Some(points), "{group}");
    }
    // 1,750 points: not over 1,800, nor over 1,700 with a step of 75; over 1,650 it is.
    assert_eq!(against("Gone"), (Some(1750), false));
    assert_eq!(against("Gthree"), (Some(1750), false));
    assert_eq!(against("Gfour"), (Some(1750), true));
}

#[test]
fn a_proper_or_repack_is_judged_by_the_profile() {
    let web = Holding::Files(vec![held("Night.Harbor.2019.1080p.WEB-DL.x265-GRP")]);
    let c = judge(
        "movies",
        &movie(),
        &web,
        &[offer("Night.Harbor.2019.REPACK.1080p.WEB-DL.x265-GRP")],
    );
    assert!(c[0].accepted, "{:?}", c[0].reasons);
    assert!(
        c[0].parts
            .iter()
            .any(|p| p.label == "Proper or repack" && p.points == 25)
    );
    assert_eq!(
        taken(&decide_on("movies", &web, &c)),
        Some((0, "better_score"))
    );
    // Against a repack already held, another fixed release of the same quality is no upgrade.
    let fixed = Holding::Files(vec![held("Night.Harbor.2019.REPACK.1080p.WEB-DL.x265-GRP")]);
    let c = judge(
        "movies",
        &movie(),
        &fixed,
        &[offer("Night.Harbor.2019.PROPER.1080p.WEB-DL.x265-OTHER")],
    );
    assert_eq!(codes(&c[0]), ["not_better"]);
}

#[test]
fn one_release_from_two_sources_is_taken_from_the_preferred_source() {
    let name = "Night.Harbor.2019.1080p.BluRay.x265-GRP";
    let mut alpha = offer(name);
    alpha.priority = 30;
    let mut beta = offer(name);
    beta.source = "Beta".into();
    beta.priority = 10;
    for (offers, want) in [
        ([alpha.clone(), beta.clone()], 1),
        ([beta.clone(), alpha.clone()], 0),
    ] {
        let c = judge("movies", &movie(), &Holding::Nothing, &offers);
        assert_eq!(
            taken(&decide_on("movies", &Holding::Nothing, &c)),
            Some((want, "no_file"))
        );
    }
    // The same priority: more seeders, then the source's name.
    alpha.priority = 10;
    alpha.seeders = Some(40);
    beta.seeders = Some(4);
    let c = judge(
        "movies",
        &movie(),
        &Holding::Nothing,
        &[beta.clone(), alpha.clone()],
    );
    assert_eq!(
        taken(&decide_on("movies", &Holding::Nothing, &c)),
        Some((1, "no_file"))
    );
    alpha.seeders = Some(4);
    let c = judge("movies", &movie(), &Holding::Nothing, &[beta, alpha]);
    assert_eq!(
        taken(&decide_on("movies", &Holding::Nothing, &c)),
        Some((1, "no_file"))
    );
}

/// An offer of the show with its provider ID.
fn episode(name: &str) -> Offer {
    Offer {
        tvdb: Some(77),
        ..offer(name)
    }
}

#[test]
fn a_pack_never_stands_for_one_episode() {
    let offers = [
        episode("Quiet.Coast.S01.1080p.BluRay.x265-GRP"),
        episode("Quiet.Coast.S01E02.1080p.WEB-DL.x265-GRP"),
    ];
    let c = judge("shows", &show(), &Holding::Nothing, &offers);
    assert_eq!(c[0].identity.status, Status::Mismatch);
    assert_eq!(codes(&c[0]), ["episode_bundle"]);
    assert_eq!(c[0].score, None);
    assert!(c[1].accepted);
    assert_eq!(c[1].identity.episodes, [2]);
    assert_eq!(c[1].identity.season, Some(1));
    assert_eq!(
        taken(&decide_on("shows", &Holding::Nothing, &c)),
        Some((1, "no_file"))
    );
}

#[test]
fn an_ambiguous_episode_holds_the_choice_when_it_ranks_first() {
    // By ID, a name with an air date and no season: the episode is not confirmed.
    let mut dated = offer("Quiet.Coast.2026.11.20.1080p.BluRay.x265-GRP");
    dated.tvdb = Some(77);
    let exact = episode("Quiet.Coast.S01E02.1080p.WEB-DL.x265-GRP");
    let c = judge("shows", &show(), &Holding::Nothing, &[exact.clone(), dated]);
    assert_eq!(c[1].identity.status, Status::Ambiguous);
    assert!(c[1].contends() && !c[1].accepted);
    assert_eq!(codes(&c[1]), ["unconfirmed_episode"]);
    assert_eq!(
        held_for(&decide_on("shows", &Holding::Nothing, &c)),
        Some(("unconfirmed_episode", Some(1)))
    );
    // Ranked below a confirmed release it changes nothing.
    let mut lesser = offer("Quiet.Coast.2026.11.20.1080p.WEB-DL.AAC-GRP");
    lesser.tvdb = Some(77);
    let c = judge("shows", &show(), &Holding::Nothing, &[lesser, exact]);
    assert_eq!(
        taken(&decide_on("shows", &Holding::Nothing, &c)),
        Some((1, "no_file"))
    );
}

#[test]
fn the_cut_travels_with_the_search_and_the_upgrade() {
    let p = policy();
    let lane = p.lane("movies").unwrap();
    let dc = offer("Night.Harbor.2019.Directors.Cut.1080p.BluRay.x265-GRP");
    let plain = offer("Night.Harbor.2019.1080p.BluRay.x265-GRP");
    // Asked for the Director's Cut: the plain release is another cut.
    let mut wanted = movie();
    wanted.edition = Some("Director's Cut".into());
    let c = judge(
        "movies",
        &wanted,
        &Holding::Nothing,
        &[dc.clone(), plain.clone()],
    );
    assert!(c[0].accepted);
    assert_eq!(c[0].identity.edition.label, "Director's Cut");
    assert!(c[0].identity.edition.evidence.is_some());
    assert_eq!(codes(&c[1]), ["other_edition"]);
    assert_eq!(c[1].score, None);
    // Asked for nothing, with a theatrical file held: an upgrade must be of the held cut.
    let web = Holding::Files(vec![held("Night.Harbor.2019.1080p.WEB-DL.x265-GRP")]);
    let c = judge("movies", &movie(), &web, &[dc.clone(), plain]);
    assert_eq!(codes(&c[0]), ["other_edition"]);
    assert_eq!(
        taken(&decide_on("movies", &web, &c)),
        Some((1, "better_quality"))
    );
    // Asked for the Director's Cut with only the theatrical cut held: nothing of it is held.
    let c = judge("movies", &wanted, &web, &[dc]);
    assert_eq!(c[0].outcome.as_ref().unwrap().code, "edition_not_held");
    // A name that names two cuts is ambiguous, and holds the choice when it ranks first.
    let mut two = parse("Night.Harbor.2019.1080p.BluRay.REMUX.x265-GRP");
    two.editions = vec!["Theatrical".into(), "Director's Cut".into()];
    let film = movie();
    let search = Judge {
        wanted: &film,
        policy: &p,
        policy_hash: HASH,
        lane,
        editions: editions(),
        holding: &Holding::Nothing,
    };
    let ambiguous = assess_parsed(&search, &offer(&two.raw), two);
    assert_eq!(codes(&ambiguous), ["edition_ambiguous"]);
    let clear = assess(&search, &offer("Night.Harbor.2019.1080p.BluRay.x265-GRP"));
    assert_eq!(
        held_for(&choose(
            &[clear, ambiguous],
            Some(Profile { lane, policy: HASH }),
            &Holding::Nothing,
            1,
            1
        )),
        Some(("edition_ambiguous", Some(1)))
    );
}

#[test]
fn the_choice_holds_without_its_profile_library_or_current_file() {
    let p = policy();
    let c = judge(
        "movies",
        &movie(),
        &Holding::Nothing,
        &[offer("Night.Harbor.2019.1080p.BluRay.x265-GRP")],
    );
    let lane = p.lane("movies").map(|lane| Profile { lane, policy: HASH });
    let code = |choice: Choice| held_for(&choice).map(|(code, _)| code.to_string());
    assert_eq!(
        code(choose(&c, None, &Holding::Nothing, 3, 3)).as_deref(),
        Some("profile_unavailable")
    );
    let shows = p.lane("shows").map(|lane| Profile { lane, policy: HASH });
    assert_eq!(
        code(choose(&c, shows, &Holding::Nothing, 3, 3)).as_deref(),
        Some("profile_changed")
    );
    assert_eq!(
        code(choose(&c, lane, &Holding::Nothing, 3, 4)).as_deref(),
        Some("library_changed")
    );
    assert_eq!(
        code(choose(&c, lane, &Holding::Unread, 3, 3)).as_deref(),
        Some("current_unknown")
    );
    assert_eq!(
        code(choose(&[], lane, &Holding::Nothing, 3, 3)).as_deref(),
        Some("no_releases")
    );
    assert_eq!(
        taken(&choose(&c, lane, &Holding::Nothing, 3, 3)),
        Some((0, "no_file"))
    );
    // A title another catalog record could fit is held too.
    let mut wanted = movie();
    wanted.tmdb = None;
    wanted.namesake_years.push(None);
    let c = judge(
        "movies",
        &wanted,
        &Holding::Nothing,
        &[offer("Night.Harbor.2019.1080p.BluRay.x265-GRP")],
    );
    assert_eq!(
        held_for(&choose(&c, lane, &Holding::Nothing, 3, 3)),
        Some(("another_title", Some(0)))
    );
}

#[test]
fn the_order_never_depends_on_the_order_the_sources_answered_in() {
    let names = [
        "Night.Harbor.2019.1080p.WEB-DL.x265-GRP",
        "Night.Harbor.2019.1080p.BluRay.REMUX.x265-GRP",
        "Night.Harbor.2019.1080p.BluRay-GRP",
        "Night.Harbor.2010.1080p.BluRay.x265-GRP",
        "Night.Harbor.2019.1080p.BluRay.x265-GRP",
    ];
    let forward: Vec<Offer> = names.into_iter().map(offer).collect();
    let mut backward = forward.clone();
    backward.reverse();
    let order = |offers: &[Offer]| {
        let mut c = judge("movies", &movie(), &Holding::Nothing, offers);
        c.sort_by(prefer);
        c.into_iter().map(|c| c.offer.name).collect::<Vec<_>>()
    };
    let first = order(&forward);
    assert_eq!(first, order(&backward));
    assert_eq!(first[0], names[1]);
    assert_eq!(first[1], names[4]);
    assert_eq!(first[2], names[0]);
}

#[test]
fn a_condition_reads_in_three_values() {
    let known = {
        let mut r = parse("Night.Harbor.2019.1080p.BluRay.x265-GRP");
        r.resolution = Some(Resolution::R1080);
        r.source = Some(Source::BluRay);
        r.video_codec = Some(VideoCodec::H265);
        r.hdr = vec![HdrFormat::Hdr10];
        r.audio_codec = Some(AudioCodec::TrueHd);
        r.atmos = true;
        r.audio_channels = Some("7.1".into());
        r.languages = vec!["English".into()];
        r
    };
    let ctx = EvalContext {
        size_bytes: Some(20 * GB),
        original_language: Some("English".into()),
        ..EvalContext::default()
    };
    let conditions = [
        Condition {
            resolution: vec![Resolution::R2160],
            ..Condition::default()
        },
        Condition {
            video_codec: vec![VideoCodec::H265],
            ..Condition::default()
        },
        Condition {
            not: Some(Box::new(Condition {
                video_codec: vec![VideoCodec::H264],
                ..Condition::default()
            })),
            ..Condition::default()
        },
        Condition {
            hdr: vec![HdrFormat::DolbyVision],
            ..Condition::default()
        },
        Condition {
            sdr: Some(true),
            ..Condition::default()
        },
        Condition {
            audio_codec: vec![AudioCodec::TrueHd],
            atmos: Some(true),
            channels: vec!["7.1".into()],
            ..Condition::default()
        },
        Condition {
            original_language: Some(false),
            ..Condition::default()
        },
        Condition {
            max_size_gb: Some(15.0),
            ..Condition::default()
        },
        Condition {
            any: vec![
                Condition {
                    source: vec![Source::Remux],
                    ..Condition::default()
                },
                Condition {
                    group: vec!["GRP".into()],
                    ..Condition::default()
                },
            ],
            ..Condition::default()
        },
    ];
    // Every fact known: the three values agree with the scoring's reading.
    for c in &conditions {
        let truth = c.truth(&known, &ctx);
        assert!(!truth.is_unknown(), "{c:?}");
        assert_eq!(
            truth == Truth::Yes,
            c.matches(&known, &ctx).is_some(),
            "{c:?}"
        );
    }
    // A name that says nothing: the scoring's `not` holds, the three values do not decide.
    let silent = parse("Night.Harbor.2019");
    let bare = EvalContext::default();
    let not = &conditions[2];
    assert!(not.matches(&silent, &bare).is_some());
    assert_eq!(
        not.truth(&silent, &bare),
        Truth::Unknown(vec![Fact::VideoCodec])
    );
    let either = Condition {
        any: vec![
            conditions[1].clone(),
            Condition {
                source: vec![Source::BluRay],
                ..Condition::default()
            },
        ],
        ..Condition::default()
    };
    assert_eq!(
        either.truth(&silent, &bare),
        Truth::Unknown(vec![Fact::Source, Fact::VideoCodec])
    );
    assert_eq!(
        conditions[7].truth(&silent, &bare),
        Truth::Unknown(vec![Fact::Size])
    );
    // A known fact that fails decides the whole, whatever else is unknown.
    let r1080 = parse("Night.Harbor.2019.1080p");
    let both = Condition {
        resolution: vec![Resolution::R2160],
        video_codec: vec![VideoCodec::H264],
        ..Condition::default()
    };
    assert_eq!(both.truth(&r1080, &bare), Truth::No);
    // The file's probe states what the name does not.
    let probed = EvalContext {
        media: Some(MediaInfo {
            video_codec: Some(VideoCodec::H265),
            ..MediaInfo::default()
        }),
        ..EvalContext::default()
    };
    assert_eq!(conditions[1].truth(&silent, &probed), Truth::Yes);
    assert_eq!(not.truth(&silent, &probed), Truth::Yes);
}

#[test]
fn a_name_that_states_no_language_or_hdr_word_is_read_as_the_rules_read_it() {
    let silent = parse("Quiet.Coast.S01E02.1080p.WEB-DL.DDP5.1.H.264-GRP");
    let english = EvalContext {
        original_language: Some("English".into()),
        ..EvalContext::default()
    };
    let dub = Condition {
        original_language: Some(false),
        ..Condition::default()
    };
    let original = Condition {
        original_language: Some(true),
        ..Condition::default()
    };
    let dv = Condition {
        hdr: vec![HdrFormat::DolbyVision],
        ..Condition::default()
    };
    let sdr = Condition {
        sdr: Some(true),
        ..Condition::default()
    };
    // No language stated: no dub, and no claim of the original language. No HDR word: SDR.
    for (c, truth) in [
        (&dub, Truth::No),
        (&original, Truth::No),
        (&dv, Truth::No),
        (&sdr, Truth::Yes),
    ] {
        assert_eq!(c.truth(&silent, &english), truth, "{c:?}");
        assert_eq!(
            c.matches(&silent, &english).is_some(),
            truth == Truth::Yes,
            "{c:?}"
        );
    }
    // With the title's original language unknown, a name that states none is still no dub; one
    // that states a language cannot be told from a dub.
    let bare = EvalContext::default();
    assert_eq!(dub.truth(&silent, &bare), Truth::No);
    let german = parse("Quiet.Coast.S01E02.1080p.GERMAN.WEB-DL.DDP5.1.H.264-GRP");
    assert_eq!(german.languages, ["German"]);
    assert_eq!(
        dub.truth(&german, &bare),
        Truth::Unknown(vec![Fact::Languages])
    );
    assert_eq!(dub.truth(&german, &english), Truth::Yes);
    assert_eq!(original.truth(&german, &english), Truth::No);
    // A profile that blocks other languages and Dolby Vision takes the release, and refuses the
    // dub by its score.
    let p = Policy::from_toml(BLOCKS).unwrap();
    let mut wanted = show();
    wanted.language = Some("English".into());
    let mut plain = offer("Quiet.Coast.S01E02.1080p.WEB-DL.DDP5.1.H.264-GRP");
    plain.tvdb = Some(77);
    let mut dubbed = offer("Quiet.Coast.S01E02.1080p.GERMAN.WEB-DL.DDP5.1.H.264-GRP");
    dubbed.tvdb = Some(77);
    let c = judge_with(&p, "shows", &wanted, &Holding::Nothing, &[plain, dubbed]);
    assert!(c[0].accepted, "{:?}", c[0].reasons);
    assert_eq!(c[0].score, Some(50));
    assert!(c[0].parts.iter().all(|p| p.counted && p.unknown.is_empty()));
    assert_eq!(codes(&c[1]), ["below_minimum"]);
}

#[test]
fn unknown_penalties_count_together_and_against_the_current_file() {
    let p = Policy::from_toml(PENALTIES).unwrap();
    // Two unknown penalties, 40 and 50, under a release that scores 60: together they could put
    // it under the minimum of 0, so neither is passed.
    let c = judge_with(
        &p,
        "movies",
        &movie(),
        &Holding::Nothing,
        &[offer("Night.Harbor.2019.1080p.WEB-DL-GRP")],
    );
    assert_eq!(c[0].score, Some(60));
    assert!(!c[0].accepted);
    assert_eq!(codes(&c[0]), ["unknown_video_codec", "unknown_audio_codec"]);
    // Against the current file (90): 150 beats it by the upgrade step of 20 only if the unknown
    // penalty of 50 does not hold, so it is not taken. Known facts, it is.
    let web = Holding::Files(vec![held("Night.Harbor.2019.1080p.WEB-DL.DDP5.1.x264-GRP")]);
    let offers = [
        offer("Night.Harbor.2019.1080p.BluRay.x264-GRP"),
        offer("Night.Harbor.2019.1080p.BluRay.DDP5.1.x264-GRP"),
    ];
    let c = judge_with(&p, "movies", &movie(), &web, &offers);
    assert_eq!((c[0].score, c[1].score), (Some(150), Some(150)));
    assert_eq!(codes(&c[0]), ["unknown_audio_codec"]);
    assert!(c[1].accepted, "{:?}", c[1].reasons);
    assert_eq!(c[1].outcome.as_ref().unwrap().code, "better_score");
    // The current file is scored as the Connected decision scores it: its name does not state
    // its codec and keeps the points of the rule that reads the codec through a `not` (90).
    let silent = Holding::Files(vec![held("Night.Harbor.2019.1080p.WEB-DL.DDP5.1-GRP")]);
    let c = judge_with(
        &p,
        "movies",
        &movie(),
        &silent,
        &[offer("Night.Harbor.2019.1080p.WEB-DL.DDP5.1.x264-OTHER")],
    );
    assert_eq!(c[0].score, Some(90));
    assert_eq!(codes(&c[0]), ["not_better"]);
}

#[test]
fn the_choice_holds_when_the_profile_or_the_current_file_changed_since_the_search() {
    let bluray = offer("Night.Harbor.2019.1080p.BluRay.x265-GRP");
    let c = judge(
        "movies",
        &movie(),
        &Holding::Nothing,
        std::slice::from_ref(&bluray),
    );
    assert_eq!(
        taken(&decide_on("movies", &Holding::Nothing, &c)),
        Some((0, "no_file"))
    );
    // A file imported between the search and the decision.
    let now = Holding::Files(vec![held("Night.Harbor.2019.1080p.BluRay.x265-GRP")]);
    assert_eq!(
        held_for(&decide_on("movies", &now, &c)),
        Some(("current_changed", None))
    );
    // Judged against one file, another held now.
    let web = Holding::Files(vec![held("Night.Harbor.2019.1080p.WEB-DL.x265-GRP")]);
    let c = judge("movies", &movie(), &web, std::slice::from_ref(&bluray));
    assert_eq!(
        taken(&decide_on("movies", &web, &c)),
        Some((0, "better_quality"))
    );
    assert_eq!(
        held_for(&decide_on("movies", &now, &c)),
        Some(("current_changed", None))
    );
    // The profile edited under the same id: its minimum raised above the release's score.
    let c = judge("movies", &movie(), &Holding::Nothing, &[bluray]);
    assert_eq!(c[0].score, Some(125));
    let mut edited = policy();
    edited
        .lanes
        .iter_mut()
        .find(|l| l.id == "movies")
        .unwrap()
        .min_score = 200;
    assert_eq!(
        held_for(&choose_in(
            &edited,
            "policy-2",
            "movies",
            &Holding::Nothing,
            &c
        )),
        Some(("profile_changed", None))
    );
    assert_eq!(
        taken(&choose_in(&policy(), HASH, "movies", &Holding::Nothing, &c)),
        Some((0, "no_file"))
    );
}

#[test]
fn a_combined_cut_that_holds_the_cut_asked_for_is_ambiguous() {
    let mut wanted = movie();
    wanted.edition = Some("Extended".into());
    let cuts = vec![wanted.cut(editions()).unwrap()];
    assert_eq!(cuts, ["extended"]);
    let o = offer("Night.Harbor.2019.Unrated.Extended.1080p.BluRay.x265-GRP");
    let found = identify(&wanted, &o, &parse(&o.name), editions(), &cuts);
    assert_eq!(found.edition.key, "other:unrated-extended");
    assert_eq!(found.edition.also, ["extended", "unrated"]);
    assert_eq!(
        (found.status, found.label.as_str()),
        (Status::Ambiguous, "Edition ambiguous")
    );
    // A person may choose it; the automatic search holds on it when it ranks first.
    let c = judge("movies", &wanted, &Holding::Nothing, &[o]);
    assert!(c[0].contends() && c[0].score.is_some());
    assert_eq!(
        held_for(&decide_on("movies", &Holding::Nothing, &c)),
        Some(("edition_ambiguous", Some(0)))
    );
}

#[test]
fn a_show_matched_by_name_needs_its_year() {
    let mut wanted = show();
    wanted.tvdb = None;
    let id = |w: &Wanted, o: &Offer| identify(w, o, &parse(&o.name), editions(), &[]);
    // A text-only source: a catalog without the namesake cannot rule out another show.
    let bare = id(&wanted, &offer("Quiet.Coast.S01E02.1080p.WEB-DL.x265-GRP"));
    assert_eq!(
        (bare.status, bare.label.as_str()),
        (Status::Ambiguous, "Release year unconfirmed")
    );
    let dated = id(
        &wanted,
        &offer("Quiet.Coast.2018.S01E02.1080p.WEB-DL.x265-GRP"),
    );
    assert_eq!((dated.status, dated.by), (Status::Matched, MatchedBy::Name));
    let other = id(
        &wanted,
        &offer("Quiet.Coast.2021.S01E02.1080p.WEB-DL.x265-GRP"),
    );
    assert_eq!(
        (other.status, other.label.as_str()),
        (Status::Mismatch, "Different release year")
    );
    // An ID settles it.
    wanted.tvdb = Some(77);
    let mut by_id = offer("Quiet.Coast.S01E02.1080p.WEB-DL.x265-GRP");
    by_id.tvdb = Some(77);
    let found = id(&wanted, &by_id);
    assert_eq!((found.status, found.by), (Status::Matched, MatchedBy::Id));
    // The automatic search takes a release whose title is told before a better one by name
    // alone, and holds when there is only the latter.
    let by_name = offer("Quiet.Coast.S01E02.1080p.BluRay.x265-GRP");
    let c = judge(
        "shows",
        &show(),
        &Holding::Nothing,
        &[by_name.clone(), by_id],
    );
    assert_eq!(
        taken(&decide_on("shows", &Holding::Nothing, &c)),
        Some((1, "no_file"))
    );
    let c = judge("shows", &show(), &Holding::Nothing, &[by_name]);
    assert_eq!(
        held_for(&decide_on("shows", &Holding::Nothing, &c)),
        Some(("unconfirmed_year", Some(0)))
    );
}

/// Other titles of a name: the year and the votes of each.
type Others = [(i32, i64)];

/// What the title database says of a title: its names with the other titles of each.
fn known(votes: i64, names: &[(&str, Option<&Others>)]) -> Option<Known> {
    let others = |list: &Others| {
        let of = list.iter().map(|(y, votes)| Namesake {
            year: Some(*y),
            votes: *votes,
        });
        of.collect()
    };
    Some(Known {
        votes,
        years: Vec::new(),
        names: names
            .iter()
            .map(|(title, list)| Name {
                title: title.to_string(),
                namesakes: list.map(others),
            })
            .collect(),
    })
}

#[test]
fn names_are_one_however_a_release_writes_them() {
    for (title, release) in [
        ("Valerie's Day", "Valeries Day"),
        ("Don’t Look Back", "Dont Look Back"),
        ("Rosa & Ines", "Rosa and Ines"),
        ("The Café Noir", "Cafe Noir"),
        ("Æther Flux", "Aether Flux"),
        ("The Long Road: Part 2", "The Long Road - Part II"),
        ("Night Tide: Part Two", "Night Tide Part 2"),
        ("S.H.O.R.E.", "SHORE"),
        ("Over·There", "Over-There"),
    ] {
        assert_eq!(title_key(title), title_key(release), "{title}");
    }
    for (one, other) in [
        ("Rocky Coast", "Rocky Coast II"),
        ("The The", "And"),
        ("Night Harbor", "Night Harbour"),
        ("I Am Here", "1 Am Here"),
    ] {
        assert_ne!(title_key(one), title_key(other), "{one}");
    }
    assert_eq!(bare_title("Invasive (2021)"), ("Invasive", Some(2021)));
    assert_eq!(bare_title("Ghost House (US)"), ("Ghost House (US)", None));
    assert_eq!(bare_title("(1984)"), ("(1984)", None));
}

#[test]
fn an_episode_without_a_year_is_taken_unless_another_show_could_be_meant() {
    let mut wanted = show();
    wanted.tvdb = None;
    let year = wanted.year.unwrap();
    let told = |w: &Wanted, name: &str| {
        let i = identify(w, &offer(name), &parse(name), editions(), &[]);
        (i.status, i.label)
    };
    let bare = "Quiet.Coast.S01E02.1080p.WEB-DL.x265-GRP";
    let doubted = (Status::Ambiguous, "Another title could fit".to_string());
    let matched = (Status::Matched, "Matched by release name".to_string());
    for (votes, others, expected) in [
        // Alone, or beside a show hardly anybody knows.
        (500, &[][..], &matched),
        (500, &[(year - 9, 12)][..], &matched),
        // A well known one of the name before it, or a better known one after it.
        (500, &[(year - 9, 60)][..], &doubted),
        (500, &[(year + 3, 900)][..], &doubted),
        // The first of its name and the better known: a later one carries its year.
        (500, &[(year + 3, 200)][..], &matched),
        // Neither known: nothing tells.
        (0, &[(year - 1, 0)][..], &doubted),
    ] {
        wanted.known = known(votes, &[("Quiet Coast", Some(others))]);
        assert_eq!(&told(&wanted, bare), expected, "{votes} {others:?}");
    }
    // The year or the country tells it, whoever else has the name.
    wanted.known = known(
        500,
        &[
            ("Quiet Coast", Some(&[(year - 9, 900)])),
            ("Quiet Coast UK", Some(&[])),
        ],
    );
    let dated = format!("Quiet.Coast.{year}.S01E02.1080p.WEB-DL.x265-GRP");
    assert_eq!(told(&wanted, &dated), matched);
    assert_eq!(told(&wanted, "Quiet.Coast.UK.S01E02.1080p.WEB-DL"), matched);
    assert_eq!(told(&wanted, bare), doubted);
    // The catalog's title may carry the year itself.
    wanted.title = format!("Quiet Coast ({year})");
    assert_eq!(told(&wanted, &dated), matched);
    // Nobody asked who else goes by the name: it is asked for.
    wanted.known = known(500, &[("Quiet Coast", None)]);
    let i = identify(&wanted, &offer(bare), &parse(bare), editions(), &[]);
    assert_eq!(i.status, Status::Ambiguous);
    assert_eq!(i.asks.as_deref(), Some("Quiet Coast"));
}

#[test]
fn a_movie_is_found_by_its_other_names_and_years() {
    let mut wanted = movie();
    wanted.tmdb = None;
    let year = wanted.year.unwrap();
    let told = |w: &Wanted, name: &str| {
        let i = identify(w, &offer(name), &parse(name), editions(), &[]);
        (i.status, i.label)
    };
    let matched = (Status::Matched, "Matched by release name".to_string());
    let other_year = (Status::Mismatch, "Different release year".to_string());
    let before = format!("Night.Harbor.{}.1080p.BluRay", year - 1);
    // Without the title database only the title's own year counts.
    assert_eq!(told(&wanted, &before), other_year);
    wanted.known = known(
        500,
        &[
            ("Night Harbor", Some(&[(year - 1, 3)])),
            ("Redeemed", None),
            ("Puerto de noche", Some(&[(year, 300)])),
        ],
    );
    // Shown the year before, and nobody means the other movie of that year.
    assert_eq!(told(&wanted, &before), matched);
    wanted.known.as_mut().unwrap().names[0].namesakes = Some(vec![Namesake {
        year: Some(year - 1),
        votes: 90,
    }]);
    assert_eq!(told(&wanted, &before), other_year);
    // Two years off only when it was shown then.
    let early = format!("Night.Harbor.{}.1080p.BluRay", year - 2);
    assert_eq!(told(&wanted, &early), other_year);
    wanted.known.as_mut().unwrap().years = vec![year - 2];
    assert_eq!(told(&wanted, &early), matched);
    // Another name: who else goes by it has to be known, and may be the one that is meant.
    let renamed = format!("Redeemed.{year}.1080p.BluRay");
    let i = identify(&wanted, &offer(&renamed), &parse(&renamed), editions(), &[]);
    assert_eq!(
        (i.status, i.asks.as_deref()),
        (Status::Ambiguous, Some("Redeemed"))
    );
    wanted.known.as_mut().unwrap().names[1].namesakes = Some(Vec::new());
    assert_eq!(told(&wanted, &renamed), matched);
    let shared = format!("Puerto.de.noche.{year}.1080p.BluRay");
    assert_eq!(told(&wanted, &shared).0, Status::Ambiguous);
    // Two names in one release: one of them is the title's own.
    let both = format!("Night.Harbor.AKA.Puerto.de.noche.{year}.1080p.BluRay");
    assert_eq!(told(&wanted, &both), matched);
}

#[test]
fn a_title_tag_protects_the_current_file() {
    let mut wanted = movie();
    wanted.tags = vec!["keep".into()];
    let bluray = offer("Night.Harbor.2019.1080p.BluRay.x265-GRP");
    let web = Holding::Files(vec![held("Night.Harbor.2019.1080p.WEB-DL.x265-GRP")]);
    let c = judge("movies", &wanted, &web, std::slice::from_ref(&bluray));
    assert_eq!(codes(&c[0]), ["protected"]);
    assert!(
        c[0].reasons[0]
            .detail
            .as_deref()
            .is_some_and(|d| d.contains("a title tagged keep"))
    );
    assert_eq!(
        held_for(&decide_on("movies", &web, &c)),
        Some(("protected", None))
    );
    // With nothing held, the tag protects nothing.
    let c = judge("movies", &wanted, &Holding::Nothing, &[bluray]);
    assert_eq!(
        taken(&decide_on("movies", &Holding::Nothing, &c)),
        Some((0, "no_file"))
    );
}

#[test]
fn one_release_name_settles_its_title_across_sources() {
    // A text-only source with the better priority and a source that gives the title's ID offer
    // the same release; the catalog knows a namesake without a year.
    let mut wanted = movie();
    wanted.namesake_years.push(None);
    let name = "Night.Harbor.2019.1080p.BluRay.x265-GRP";
    let text = Offer {
        priority: 10,
        ..offer(name)
    };
    let by_id = Offer {
        source: "Beta".into(),
        priority: 30,
        tmdb: Some(10),
        ..offer(name)
    };
    let mut c = judge(
        "movies",
        &wanted,
        &Holding::Nothing,
        &[text.clone(), by_id.clone()],
    );
    assert_eq!(codes(&c[0]), ["another_title"]);
    assert_eq!(
        held_for(&decide_on("movies", &Holding::Nothing, &c)),
        Some(("another_title", Some(0)))
    );
    settle(c.iter_mut());
    assert!(c[0].accepted, "{:?}", c[0].reasons);
    assert_eq!(
        (c[0].identity.by, c[0].identity.label.as_str()),
        (MatchedBy::Id, "Matched by provider ID")
    );
    assert_eq!(
        taken(&decide_on("movies", &Holding::Nothing, &c)),
        Some((0, "no_file"))
    );
    // A provider ID that names another title: the copy by name could be that title.
    let other = Offer {
        tmdb: Some(11),
        ..by_id
    };
    let mut c = judge("movies", &movie(), &Holding::Nothing, &[text, other]);
    assert!(c[0].accepted);
    settle(c.iter_mut());
    assert_eq!(codes(&c[0]), ["another_title"]);
    assert_eq!(
        held_for(&decide_on("movies", &Holding::Nothing, &c)),
        Some(("another_title", Some(0)))
    );
}

#[test]
fn a_release_is_preferred_by_what_it_may_be_worth() {
    // 120 with two undecided penalties (40 and 50) may be worth 30: a release known to be worth
    // 90 ranks before it, and is the one taken.
    let p = Policy::from_toml(PENALTIES).unwrap();
    let offers = [
        offer("Night.Harbor.2019.1080p.BluRay-GRP"),
        offer("Night.Harbor.2019.1080p.WEB-DL.DDP5.1.x264-GRP"),
    ];
    let c = judge_with(&p, "movies", &movie(), &Holding::Nothing, &offers);
    assert!(c[0].accepted, "{:?}", c[0].reasons);
    assert!(c[1].accepted, "{:?}", c[1].reasons);
    assert_eq!((c[0].score, c[0].floor), (Some(120), Some(30)));
    assert_eq!((c[1].score, c[1].floor), (Some(90), Some(90)));
    assert_eq!(prefer(&c[1], &c[0]), std::cmp::Ordering::Less);
    assert_eq!(
        taken(&choose_in(&p, HASH, "movies", &Holding::Nothing, &c)),
        Some((1, "no_file"))
    );
}

/// Episodes 1 to 4 of the show's season, all aired, wanted and missing.
fn season() -> Season {
    let slot = Slot {
        aired: true,
        wanted: true,
        held: Holding::Nothing,
    };
    Season {
        episodes: (1..=4).map(|n| (n, slot.clone())).collect(),
        better: false,
    }
}

/// Judge one release for episode 2 of a season, nothing of that episode held.
fn of_season(name: &str, season: Season) -> Candidate {
    let wanted = Wanted {
        season: Some(season),
        ..show()
    };
    judge("shows", &wanted, &Holding::Nothing, &[episode(name)]).remove(0)
}

const PACK: &str = "Quiet.Coast.S01.1080p.BluRay.x265-GRP";

#[test]
fn a_season_release_is_taken_for_every_episode_it_fills() {
    let c = of_season(PACK, season());
    assert!(c.accepted, "{:?}", c.reasons);
    assert_eq!(c.episodes, [1, 2, 3, 4]);
    // Judged by the size of one episode, not of the whole.
    assert_eq!(c.ctx.size_bytes, Some(10 * GB / 4));
    let c = of_season("Quiet.Coast.S01E02E03.1080p.BluRay.x265-GRP", season());
    assert!(c.accepted);
    assert_eq!(c.episodes, [2, 3]);
    // One that names an episode the season does not list, or several seasons, is not it.
    let c = of_season("Quiet.Coast.S01E02-E05.1080p.BluRay.x265-GRP", season());
    assert_eq!(codes(&c), ["unlisted_episode"]);
    let c = of_season("Quiet Coast S01-S03 1080p BluRay x265-GRP", season());
    assert_eq!(codes(&c), ["several_seasons"]);
    // Before a single episode of the same quality and score.
    let wanted = Wanted {
        season: Some(season()),
        ..show()
    };
    let mut both = judge(
        "shows",
        &wanted,
        &Holding::Nothing,
        &[
            episode("Quiet.Coast.S01E02.1080p.BluRay.x265-GRP"),
            episode(PACK),
        ],
    );
    both.sort_by(prefer);
    assert_eq!(both[0].episodes, [1, 2, 3, 4]);
}

#[test]
fn a_season_release_is_not_taken_for_a_few_episodes_nor_before_all_aired() {
    let mut few = season();
    for n in [1, 3, 4] {
        few.episodes.get_mut(&n).unwrap().wanted = false;
    }
    let c = of_season(PACK, few.clone());
    assert_eq!(codes(&c), ["few_episodes"]);
    assert_eq!(c.reasons[0].detail.as_deref(), Some("1 of 4"));
    assert_eq!((c.outcome, c.accepted), (None, false));
    // A person who takes it anyway takes what it brings.
    assert_eq!(c.episodes, [1, 2, 3, 4]);
    // Half of them is enough, and only those are taken.
    few.episodes.get_mut(&4).unwrap().wanted = true;
    let c = of_season(PACK, few);
    assert!(c.accepted);
    assert_eq!(c.episodes, [2, 4]);
    let mut airing = season();
    airing.episodes.get_mut(&4).unwrap().aired = false;
    let c = of_season(PACK, airing.clone());
    assert_eq!(codes(&c), ["not_all_aired"]);
    assert!(of_season("Quiet.Coast.S01E01-E03.1080p.BluRay.x265-GRP", airing).accepted);
}

#[test]
fn a_season_release_betters_held_episodes_only_where_it_may() {
    let web = Holding::Files(vec![held("Quiet.Coast.S01E01.1080p.WEB-DL.x265-GRP")]);
    let disc = Holding::Files(vec![held("Quiet.Coast.S01E03.1080p.BluRay.x265-GRP")]);
    let mut s = season();
    s.episodes.get_mut(&1).unwrap().held = web.clone();
    s.episodes.get_mut(&3).unwrap().held = disc;
    assert_eq!(of_season(PACK, s.clone()).episodes, [2, 4]);
    let before = s.fingerprint();
    s.better = true;
    assert_eq!(of_season(PACK, s.clone()).episodes, [1, 2, 4]);
    // An episode not read, one of two files, or one whose file holds another too stays.
    let two = held("Quiet.Coast.S01E03E04.1080p.WEB-DL.x265-GRP");
    s.episodes.get_mut(&1).unwrap().held = Holding::Unread;
    s.episodes.get_mut(&3).unwrap().held = Holding::Files(vec![two]);
    assert_eq!(of_season(PACK, s.clone()).episodes, [2, 4]);
    assert_ne!(before, s.fingerprint());
}
