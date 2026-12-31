//! What a download's subtitle file is by its name: the video it belongs to, its language and what
//! it is for, and the name it gets beside that video.
use crate::import::decide::slot_of;
use singularr_core::flow::languages::shortest;
use singularr_core::flow::run::language_code;

pub const UNCLEAR: &str = "Its video is not clear";

/// A video of the download: its path there, and its episodes as the import has them.
pub struct Video<'a> {
    pub relative: &'a str,
    pub season: Option<i32>,
    pub episodes: &'a [i32],
}

#[derive(Debug, Default, Clone, PartialEq, Eq, Hash)]
pub struct Named {
    /// `en`, or `pt-BR` for a region's.
    pub language: Option<String>,
    pub forced: bool,
    pub sdh: bool,
}

pub fn stem(relative: &str) -> &str {
    let name = relative.rsplit('/').next().unwrap_or(relative);
    name.rsplit_once('.').map_or(name, |(stem, _)| stem)
}

/// The video a subtitle file belongs to, by its place in `videos`, and what its name adds to the
/// video's: by the video's own name, by a folder of that name, by its episode, or as the subtitle
/// of the only video there is.
pub fn video_of<'a>(relative: &'a str, videos: &[Video<'_>]) -> Option<(usize, Option<&'a str>)> {
    let own = stem(relative);
    let adds = |v: &Video<'_>| {
        let rest = own
            .get(..stem(v.relative).len())
            .filter(|start| start.eq_ignore_ascii_case(stem(v.relative)))
            .map(|start| &own[start.len()..])?;
        (!rest.starts_with(|c: char| c.is_alphanumeric())).then_some(rest)
    };
    let one = |found: Vec<usize>| (found.len() == 1).then(|| found[0]);
    let longest = videos
        .iter()
        .filter(|v| adds(v).is_some())
        .map(|v| stem(v.relative).len())
        .max();
    if let Some(length) = longest {
        let all = (0..videos.len())
            .filter(|i| adds(&videos[*i]).is_some() && stem(videos[*i].relative).len() == length)
            .collect();
        return one(all).map(|i| (i, adds(&videos[i])));
    }
    let folders: Vec<&str> = relative.split('/').rev().skip(1).collect();
    let within = (0..videos.len())
        .filter(|i| {
            folders
                .iter()
                .any(|f| f.eq_ignore_ascii_case(stem(videos[*i].relative)))
        })
        .collect::<Vec<_>>();
    if !within.is_empty() {
        return one(within).map(|i| (i, None));
    }
    let (season, episodes) = slot_of(relative.rsplit('/').next().unwrap_or(relative));
    if !episodes.is_empty() {
        let of = (0..videos.len())
            .filter(|i| {
                let v = &videos[*i];
                (season.is_none() || season == v.season)
                    && v.episodes.iter().any(|e| episodes.contains(e))
            })
            .collect::<Vec<_>>();
        // An episode the download has no video for: not the only video's either.
        if !of.is_empty() || videos.iter().any(|v| !v.episodes.is_empty()) {
            return one(of).map(|i| (i, None));
        }
    }
    (videos.len() == 1).then_some((0, None))
}

/// Codes that are also words of a title or a release: a language only behind a video's own name.
const WORDS: [&str; 16] = [
    "am", "as", "be", "da", "el", "he", "hi", "id", "is", "it", "la", "my", "no", "or", "so", "to",
];

/// The language and what the subtitle is for, read from the end of its name. `adds`: what the name
/// has behind its video's, where it starts with it.
pub fn named(relative: &str, adds: Option<&str>) -> Named {
    let text = adds.unwrap_or_else(|| stem(relative));
    let words: Vec<String> = text
        .split(|c: char| !c.is_alphanumeric())
        .filter(|w| !w.is_empty())
        .map(str::to_lowercase)
        .collect();
    let mut out = Named::default();
    let (mut hearing, mut brazil) = (false, false);
    for word in words.iter().rev() {
        match word.as_str() {
            "forced" | "foreign" => out.forced = true,
            "sdh" | "cc" | "hearing" | "impaired" => out.sdh = true,
            "hi" => hearing = true,
            "br" | "brazil" | "brasil" | "brazilian" => brazil = true,
            "full" | "default" | "sub" | "subs" | "subtitle" | "subtitles" | "track" | "latin"
            | "latino" | "latinoamericano" | "america" | "american" | "european" | "castilian"
            | "simplified" | "traditional" | "canadian" | "hans" | "hant" | "us" | "gb" => {}
            w if w.bytes().all(|b| b.is_ascii_digit()) => {}
            w => {
                // A language's name says it; a code before it (`English (UK)`) was a region.
                if let Some(code) = language_code(w).and_then(shortest) {
                    out.language = Some(code);
                    break;
                }
                let code = shortest(w).filter(|_| adds.is_some() || !WORDS.contains(&w));
                match code {
                    Some(code) if out.language.is_none() => out.language = Some(code),
                    _ => break,
                }
            }
        }
    }
    if hearing {
        // `hi` beside a language is for the hearing impaired; alone it is Hindi.
        if out.language.is_some() {
            out.sdh = true;
        } else if adds.is_some() {
            out.language = Some("hi".to_string());
        }
    }
    if brazil && out.language.as_deref().is_none_or(|l| l == "pt") {
        out.language = Some("pt-BR".to_string());
    }
    out
}

/// The name beside its video: `Film (2019).en.sdh.srt`, and `Film (2019).2.en.sdh.srt` for the
/// second of its kind.
pub fn beside(video: &str, named: &Named, number: usize, format: &str) -> String {
    let mut name = stem(video).to_string();
    if number > 1 {
        name.push_str(&format!(".{number}"));
    }
    if let Some(language) = &named.language {
        name.push('.');
        name.push_str(language);
    }
    if named.sdh {
        name.push_str(".sdh");
    }
    if named.forced {
        name.push_str(".forced");
    }
    format!("{name}.{format}")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn video<'a>(relative: &'a str, episodes: &'a [i32]) -> Video<'a> {
        Video {
            relative,
            season: (!episodes.is_empty()).then_some(1),
            episodes,
        }
    }

    #[test]
    fn a_subtitle_goes_to_the_one_video_it_names() {
        let film = [video("Film.2019.1080p-GRP.mkv", &[])];
        let of = |name, videos: &[Video<'_>]| video_of(name, videos).map(|(i, _)| i);
        for name in [
            "Film.2019.1080p-GRP.en.srt",
            "film.2019.1080p-grp.srt",
            "Subs/2_English.srt",
            "english.srt",
        ] {
            assert_eq!(of(name, &film), Some(0), "{name}");
        }
        let season = [
            video("Show.S01E01.1080p-GRP.mkv", &[1]),
            video("Show.S01E02.1080p-GRP.mkv", &[2]),
            video("Show.S01E03E04.1080p-GRP.mkv", &[3, 4]),
        ];
        for (name, at) in [
            ("Show.S01E02.1080p-GRP.en.srt", Some(1)),
            ("Subs/Show.S01E01.1080p-GRP/2_English.srt", Some(0)),
            ("Subs/show.s01e04.en.srt", Some(2)),
            ("Show.S01E07.en.srt", None),
            ("Show.S02E01.en.srt", None),
            ("English.srt", None),
        ] {
            assert_eq!(of(name, &season), at, "{name}");
        }
        // Two videos of one name, and a name that goes on: neither is taken for the other.
        let twins = [video("a/Film.mkv", &[]), video("b/Film.mp4", &[])];
        assert_eq!(of("a/Film.en.srt", &twins), None);
        let cuts = [video("Film.mkv", &[]), video("Film.Extended.mkv", &[])];
        assert_eq!(of("Film.Extended.en.srt", &cuts), Some(1));
        assert_eq!(of("Film.en.srt", &cuts), Some(0));
        assert_eq!(of("Films.en.srt", &cuts), None);
        assert_eq!(of("Other.en.srt", &[]), None);
    }

    #[test]
    fn a_name_says_the_language_and_what_it_is_for() {
        let read = |name: &str, adds: Option<&str>| {
            let n = named(name, adds);
            let mut said = n.language.unwrap_or_else(|| "-".into());
            if n.sdh {
                said.push_str(" sdh");
            }
            if n.forced {
                said.push_str(" forced");
            }
            said
        };
        for (adds, said) in [
            (".en", "en"),
            (".eng.HI", "en sdh"),
            (".hi", "hi"),
            (".it", "it"),
            (".pt-BR", "pt-BR"),
            (".pob.Brazilian", "pt-BR"),
            (".SDH.ger", "de sdh"),
            (".en.forced", "en forced"),
            (".English (UK)", "en"),
            (".zh-Hant", "zh"),
            (".director", "-"),
            ("", "-"),
        ] {
            assert_eq!(read("x.srt", Some(adds)), said, "{adds}");
        }
        for (name, said) in [
            ("Subs/2_English.srt", "en"),
            ("Subs/English (SDH).srt", "en sdh"),
            ("Subs/14_Spanish (Latin America).srt", "es"),
            ("Subs/3_eng,English [CC].srt", "en sdh"),
            ("Subs/Portuguese (Brazil).srt", "pt-BR"),
            ("Show.S01E01.WEB.H264-GRP.fre.srt", "fr"),
            ("Let It Be.srt", "-"),
            ("Film.2019.srt", "-"),
        ] {
            assert_eq!(read(name, None), said, "{name}");
        }
    }

    #[test]
    fn a_subtitle_is_named_after_its_video() {
        let name = |language: Option<&str>, forced, sdh, number| {
            let named = Named {
                language: language.map(str::to_string),
                forced,
                sdh,
            };
            beside("/movies/Film (2019)/Film (2019).mkv", &named, number, "srt")
        };
        assert_eq!(name(Some("en"), false, false, 1), "Film (2019).en.srt");
        assert_eq!(name(Some("en"), false, true, 2), "Film (2019).2.en.sdh.srt");
        assert_eq!(
            name(Some("pt-BR"), true, false, 1),
            "Film (2019).pt-BR.forced.srt"
        );
        assert_eq!(name(None, false, false, 1), "Film (2019).srt");
    }
}
