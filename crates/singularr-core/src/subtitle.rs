//! How well an offered subtitle fits a video, and where the last line of one stands.
//!
//! A subtitle fits a video when its lines come at the right time. The same file by its hash fits.
//! Else the right movie or episode is most of the score, and the rest is what usually shares its
//! timing: the release group, the source, the frame rate and the cut.

use crate::release::{ParsedRelease, Source, parse};
use serde::{Deserialize, Serialize};

/// What the video is.
#[derive(Debug, Clone, Default)]
pub struct Video {
    /// Its release, or its own name where that is not known.
    pub release: ParsedRelease,
    /// Its cut as the library names it.
    pub edition: Option<String>,
    pub fps: Option<f64>,
}

/// What of an offer its score is made of.
#[derive(Debug, Clone, Copy, Default)]
pub struct Offered<'a> {
    pub release: &'a str,
    pub same_file: bool,
    pub trusted: bool,
    pub fps: Option<f64>,
    /// It has the captions for the hearing impaired that are wanted, or has none where none are.
    pub as_wanted: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Part {
    SameFile,
    Title,
    Group,
    Source,
    Resolution,
    FrameRate,
    Cut,
    Trusted,
    Captions,
}

impl Part {
    pub fn label(self) -> &'static str {
        match self {
            Part::SameFile => "Same file",
            Part::Title => "Title",
            Part::Group => "Release group",
            Part::Source => "Source",
            Part::Resolution => "Resolution",
            Part::FrameRate => "Frame rate",
            Part::Cut => "Cut",
            Part::Trusted => "Trusted uploader",
            Part::Captions => "Captions",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Points {
    pub part: Part,
    pub points: i32,
}

/// From 0 to 100, with what it is made of.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Score {
    pub total: i32,
    pub parts: Vec<Points>,
}

/// The right title and the same source: the least that is taken unless the owner says otherwise.
pub const LEAST: i32 = 72;

const SAME_FILE: i32 = 98;
const TITLE: i32 = 60;
const GROUP: i32 = 15;
const SOURCE: i32 = 12;
const RESOLUTION: i32 = 3;
const FRAME_RATE: i32 = 5;
const OTHER_RATE: i32 = -15;
const OTHER_CUT: i32 = -20;
const TRUSTED: i32 = 3;
const CAPTIONS: i32 = 2;

/// The sources whose files share their timing.
#[derive(PartialEq)]
enum Family {
    Disc,
    Web,
    Tv,
    Dvd,
    Theater,
}

fn family(source: Source) -> Family {
    match source {
        Source::BluRay | Source::Remux | Source::Disc => Family::Disc,
        Source::WebDl | Source::WebRip => Family::Web,
        Source::Tv => Family::Tv,
        Source::Dvd => Family::Dvd,
        _ => Family::Theater,
    }
}

/// The editions that run longer or shorter than the first one. A new transfer does not.
const CUTS: [&str; 9] = [
    "Extended",
    "Director's Cut",
    "Unrated",
    "Uncut",
    "Uncensored",
    "Final Cut",
    "Special Edition",
    "Ultimate",
    "Alternate Cut",
];

fn cuts(editions: &[String]) -> Vec<&'static str> {
    CUTS.into_iter()
        .filter(|cut| editions.iter().any(|e| e.eq_ignore_ascii_case(cut)))
        .collect()
}

fn words(text: &str) -> impl Iterator<Item = &str> {
    text.split(|c: char| !c.is_alphanumeric())
        .filter(|w| !w.is_empty())
}

/// The score of an offer for the right title. Its uploader often names more releases than one: the
/// one that fits best counts.
pub fn score(video: &Video, offer: &Offered<'_>) -> Score {
    let mut parts = Vec::new();
    let mut add = |part, points: i32| {
        if points != 0 {
            parts.push(Points { part, points });
        }
    };
    if offer.same_file {
        add(Part::SameFile, SAME_FILE);
    } else {
        add(Part::Title, TITLE);
        let group = video.release.group.as_deref().filter(|g| {
            words(g).next().is_some() && words(offer.release).any(|w| w.eq_ignore_ascii_case(g))
        });
        add(Part::Group, if group.is_some() { GROUP } else { 0 });
        let mut held = video.release.editions.clone();
        if let Some(edition) = &video.edition {
            held.extend(crate::release::editions_from_text(edition));
        }
        let held = cuts(&held);
        let best = offer
            .release
            .split(['\n', '\r', '|'])
            .flat_map(|line| line.split(" / "))
            .filter(|line| !line.trim().is_empty())
            .map(|line| {
                let r = parse(line.trim());
                let same_source = r
                    .source
                    .zip(video.release.source)
                    .is_some_and(|(a, b)| family(a) == family(b));
                let same_size = r.resolution.is_some() && r.resolution == video.release.resolution;
                [
                    if same_source { SOURCE } else { 0 },
                    if same_size { RESOLUTION } else { 0 },
                    if cuts(&r.editions) == held {
                        0
                    } else {
                        OTHER_CUT
                    },
                ]
            })
            .max_by_key(|points| points.iter().sum::<i32>())
            .unwrap_or([0, 0, if held.is_empty() { 0 } else { OTHER_CUT }]);
        add(Part::Source, best[0]);
        add(Part::Resolution, best[1]);
        add(Part::Cut, best[2]);
        if let (Some(a), Some(b)) = (video.fps, offer.fps) {
            // 23.976 is also written 23.98. 24 is another one: seven seconds off after two hours.
            let same = (a - b).abs() < 0.012;
            add(Part::FrameRate, if same { FRAME_RATE } else { OTHER_RATE });
        }
        add(Part::Trusted, if offer.trusted { TRUSTED } else { 0 });
    }
    add(Part::Captions, if offer.as_wanted { CAPTIONS } else { 0 });
    Score {
        total: parts.iter().map(|p| p.points).sum::<i32>().clamp(0, 100),
        parts,
    }
}

/// `1:02:03,456`, `02:03.45`: in seconds.
pub(crate) fn clock(text: &str) -> Option<f64> {
    let mut total = 0.0;
    let mut fields = 0;
    for field in text.trim().split(':') {
        let n: f64 = field.replace(',', ".").parse().ok()?;
        if !(0.0..1000.0).contains(&n) {
            return None;
        }
        total = total * 60.0 + n;
        fields += 1;
    }
    (2..=3).contains(&fields).then_some(total)
}

/// When the last line of a text subtitle leaves the picture, in seconds, and how many lines there
/// are: SubRip, WebVTT, and the `Dialogue` lines of SubStation Alpha.
pub fn last_line(text: &str) -> Option<(f64, usize)> {
    let mut last: Option<f64> = None;
    let mut count = 0;
    for line in text.lines() {
        let end = if let Some((_, end)) = line.split_once("-->") {
            end.split_whitespace().next().and_then(clock)
        } else if let Some(fields) = line.strip_prefix("Dialogue:") {
            fields.split(',').nth(2).and_then(clock)
        } else {
            continue;
        };
        if let Some(end) = end {
            count += 1;
            last = Some(last.map_or(end, |l: f64| l.max(end)));
        }
    }
    last.map(|l| (l, count))
}

/// How much later than the end of the picture a last line may go, in seconds: a credit.
const OVER: f64 = 30.0;
/// How early the last line of the whole dialogue may be, as a part of the video.
const EARLY: f64 = 0.6;

/// Why a subtitle's lines do not fit a video of this length. `forced`: only its foreign parts, which
/// may end anywhere.
pub fn length_differs(text: &str, seconds: f64, forced: bool) -> Option<&'static str> {
    let Some((last, count)) = last_line(text) else {
        return Some("It has no lines");
    };
    if last > seconds + OVER {
        Some("It is longer than the video")
    } else if !forced && (last < seconds * EARLY || count < 10 && seconds > 1200.0) {
        Some("It ends long before the video")
    } else {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn video(name: &str) -> Video {
        Video {
            release: parse(name),
            edition: None,
            fps: Some(23.976),
        }
    }

    fn total(video: &Video, offer: Offered<'_>) -> i32 {
        score(video, &offer).total
    }

    fn named(release: &str) -> Offered<'_> {
        Offered {
            release,
            ..Offered::default()
        }
    }

    #[test]
    fn the_same_file_is_the_best_and_the_same_source_is_enough() {
        let v = video("Film.2019.1080p.BluRay.x264-GRP");
        let same = Offered {
            same_file: true,
            as_wanted: true,
            ..named("whatever")
        };
        assert_eq!(total(&v, same), 100);
        assert_eq!(
            total(
                &v,
                Offered {
                    trusted: true,
                    fps: Some(23.98),
                    as_wanted: true,
                    ..named("Film.2019.1080p.BluRay.x264-GRP")
                }
            ),
            100
        );
        // Another release of the same source, and one of another.
        assert_eq!(total(&v, named("Film 2019 720p BRRip XviD-OTHER")), LEAST);
        assert!(total(&v, named("Film.2019.1080p.WEB-DL.H264-OTHER")) < LEAST);
        // Nothing but the title.
        assert_eq!(total(&v, named("")), 60);
    }

    #[test]
    fn the_best_of_several_releases_counts() {
        let v = video("Film.2019.2160p.WEB-DL.DDP5.1.H265-GRP");
        for release in [
            "Film.2019.720p.HDTV-A\nFilm.2019.2160p.WEBRip-GRP",
            "Film.2019.720p.HDTV-A / Film.2019.2160p.WEB-GRP",
        ] {
            assert_eq!(total(&v, named(release)), 90, "{release}");
        }
        // A group is a whole word.
        assert_eq!(total(&v, named("Film.2019.WEB-DL-GRPX")), 72);
    }

    #[test]
    fn another_cut_or_frame_rate_takes_points_away() {
        let v = video("Film.2019.Extended.1080p.BluRay.x264-GRP");
        let same = total(&v, named("Film.2019.EXTENDED.1080p.BluRay.x264-GRP"));
        assert_eq!(same, 90);
        assert_eq!(
            total(&v, named("Film.2019.1080p.BluRay.x264-GRP")),
            same - 20
        );
        let mut by_library = video("Film.2019.1080p.BluRay.x264-GRP");
        by_library.edition = Some("Extended".into());
        assert_eq!(
            total(&by_library, named("Film.2019.1080p.BluRay.x264-GRP")),
            70
        );
        // A new transfer runs as long.
        let v = video("Film.1999.Remastered.1080p.BluRay.x264-GRP");
        assert_eq!(total(&v, named("Film.1999.1080p.BluRay.x264-GRP")), 90);
        let rate = |fps| Offered {
            fps: Some(fps),
            ..named("Film.1999.1080p.BluRay.x264-GRP")
        };
        assert_eq!(total(&v, rate(23.976)), 95);
        assert_eq!(total(&v, rate(24.0)), 75);
        assert_eq!(total(&v, rate(25.0)), 75);
        let read = score(&v, &rate(25.0));
        assert!(read.parts.contains(&Points {
            part: Part::FrameRate,
            points: -15
        }));
    }

    #[test]
    fn the_last_line_is_read_from_each_format() {
        let srt =
            "1\n00:00:01,000 --> 00:00:02,500\nA\n\n2\n01:30:00,000 --> 01:30:02,000 X1:40\nB\n";
        assert_eq!(last_line(srt), Some((5402.0, 2)));
        assert_eq!(
            last_line("WEBVTT\n\n00:01.000 --> 00:02.000 align:start\nA"),
            Some((2.0, 1))
        );
        assert_eq!(
            last_line("[Events]\nDialogue: 0,0:10:00.00,0:10:02.50,Default,,0,0,0,,A, b"),
            Some((602.5, 1))
        );
        for text in ["", "no --> times", "1\n99999:00:00 --> 99999:00:01"] {
            assert_eq!(last_line(text), None, "{text}");
        }
    }

    #[test]
    fn lines_that_do_not_fit_the_video_are_refused() {
        let lines = |count: usize, last: usize| -> String {
            (1..=count)
                .map(|n| {
                    let at = last * n / count;
                    format!(
                        "{n}\n0:0:0,0 --> {}:{}:{},0\nA\n\n",
                        at / 3600,
                        at / 60 % 60,
                        at % 60
                    )
                })
                .collect()
        };
        assert_eq!(length_differs(&lines(900, 7000), 7200.0, false), None);
        assert!(length_differs(&lines(900, 7300), 7200.0, false).is_some());
        assert!(length_differs(&lines(900, 3000), 7200.0, false).is_some());
        assert!(length_differs(&lines(5, 7000), 7200.0, false).is_some());
        assert_eq!(length_differs(&lines(5, 3000), 7200.0, true), None);
        assert!(length_differs("", 7200.0, true).is_some());
    }
}
