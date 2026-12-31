//! Subtitles made from what a speech service wrote down (#665).
//!
//! The service gets the sound in stretches of some minutes, cut where nobody speaks, and answers each
//! with a SubRip text. What comes is made readable: a line stands while it is spoken and long enough
//! to read, a long one is split, and what was written over silence or over and over is left out.
use crate::subtitle::clock;
use crate::timing::STEP;

/// The length of a stretch in seconds, and how far its end moves to a quiet place.
pub const STRETCH: f64 = 600.0;
const NEAR: f64 = 30.0;
/// The quiet that is looked for at an end, in seconds.
const QUIET: f64 = 0.6;

/// The letters of one row, and the rows of a line.
const ROW: usize = 42;
const ROWS: usize = 2;
/// Letters read in a second, and the shortest time a line stands.
const READ: f64 = 20.0;
const LEAST: f64 = 1.0;
/// The time a line stays after its last word, and the gap to the next.
const AFTER: f64 = 0.4;
const GAP: f64 = 0.08;

/// How far below the loud voices speech still is, in decibels.
const SPEECH: f32 = 32.0;
/// The same, within one line, for its first and its last word.
const WORD: f32 = 20.0;
/// The same words so many times in a row are no speech.
const AGAIN: usize = 3;

/// One line: when it stands, in seconds, and its text.
#[derive(Debug, Clone, PartialEq)]
pub struct Caption {
    pub from: f64,
    pub to: f64,
    pub text: String,
}

fn at(seconds: f64) -> usize {
    (seconds / STEP).round().max(0.0) as usize
}

/// The levels between two moments.
fn between(levels: &[f32], from: f64, to: f64) -> &[f32] {
    let end = at(to).min(levels.len());
    &levels[at(from).min(end)..end]
}

fn loudest(levels: &[f32]) -> f32 {
    levels.iter().copied().fold(f32::NEG_INFINITY, f32::max)
}

/// The least level that counts as speech in a video: what lies that far below its loud voices is not.
pub fn floor(levels: &[f32]) -> f32 {
    let mut all: Vec<f32> = levels.to_vec();
    if all.is_empty() {
        return 0.0;
    }
    let loud = all.len() * 95 / 100;
    let (_, loud, _) = all.select_nth_unstable_by(loud, f32::total_cmp);
    *loud - SPEECH
}

/// The stretches a video is written down in: each from the end of the last, cut at the quietest place
/// near [`STRETCH`].
pub fn stretches(levels: &[f32]) -> Vec<(f64, f64)> {
    let whole = levels.len() as f64 * STEP;
    let mut out = Vec::new();
    let mut from = 0.0;
    while whole - from > STRETCH + NEAR {
        let first = at(from + STRETCH - NEAR);
        let near = &levels[first..at(from + STRETCH + NEAR).min(levels.len())];
        let wide = at(QUIET);
        let mut sum: f64 = near[..wide].iter().map(|l| f64::from(*l)).sum();
        let mut best = (sum, 0);
        for i in wide..near.len() {
            sum += f64::from(near[i]) - f64::from(near[i - wide]);
            if sum < best.0 {
                best = (sum, i + 1 - wide);
            }
        }
        let cut = (first + best.1 + wide / 2) as f64 * STEP;
        out.push((from, cut));
        from = cut;
    }
    if whole > from {
        out.push((from, whole));
    }
    out
}

/// The lines of a SubRip text, each on one row.
pub fn read(text: &str) -> Vec<Caption> {
    read_rows(text, ' ')
}

/// The lines of a SubRip or WebVTT text, their rows joined with `between`.
pub(crate) fn read_rows(text: &str, between: char) -> Vec<Caption> {
    let mut out: Vec<Caption> = Vec::new();
    let mut open = false;
    for line in text.lines().map(str::trim) {
        if let Some((from, to)) = line.split_once("-->") {
            let to = to.split_whitespace().next().unwrap_or_default();
            open = false;
            if let (Some(from), Some(to)) = (clock(from), clock(to)) {
                out.push(Caption {
                    from,
                    to,
                    text: String::new(),
                });
                open = true;
            }
        } else if line.is_empty() {
            open = false;
        } else if open && let Some(last) = out.last_mut() {
            if !last.text.is_empty() {
                last.text.push(between);
            }
            last.text.push_str(line);
        }
    }
    out.retain(|c| !c.text.is_empty() && c.to > c.from);
    out
}

/// The words alone, to tell the same line again.
fn bare(text: &str) -> String {
    text.chars()
        .filter(|c| c.is_alphanumeric())
        .flat_map(char::to_lowercase)
        .collect()
}

/// A line without words: `[MUSIC]`, `(speaking German)`, `♪`.
pub(crate) fn wordless(text: &str) -> bool {
    let mut depth = 0_i32;
    let mut words = false;
    for c in text.chars() {
        match c {
            '[' | '(' | '*' if depth == 0 => depth = 1,
            ']' | ')' | '*' if depth == 1 => depth = 0,
            _ => words |= depth == 0 && c.is_alphanumeric(),
        }
    }
    !words
}

/// A text in pieces of up to two rows, cut after a sentence or a comma where one is near.
fn pieces(text: &str) -> Vec<String> {
    let most = ROW * ROWS;
    let mut out = Vec::new();
    let mut now = String::new();
    let mut rest: usize = text.chars().count();
    for word in text.split_whitespace() {
        let have = now.chars().count();
        let long = word.chars().count();
        let ends = now.ends_with(['.', '!', '?', ',', ';', ':', '\u{2026}']);
        if have > 0 && (have + 1 + long > most || ends && have * 2 >= most && rest > most / 2) {
            out.push(std::mem::take(&mut now));
        }
        if !now.is_empty() {
            now.push(' ');
        }
        now.push_str(word);
        rest = rest.saturating_sub(long + 1);
    }
    if !now.is_empty() {
        out.push(now);
    }
    out
}

/// A piece on two rows, the lower one no shorter where it can be.
fn rows(text: &str) -> String {
    let whole = text.chars().count();
    if whole <= ROW {
        return text.to_string();
    }
    let mut best: Option<(usize, usize)> = None;
    for (before, (i, c)) in text.char_indices().enumerate() {
        if c == ' ' {
            let after = whole - before - 1;
            let uneven = before.max(after);
            if best.is_none_or(|(b, _)| uneven < b) {
                best = Some((uneven, i));
            }
        }
    }
    match best {
        Some((_, i)) => format!("{}\n{}", &text[..i], &text[i + 1..]),
        None => text.to_string(),
    }
}

/// Where the words of a line begin and end within its time.
fn spoken(levels: &[f32], c: &Caption) -> (f64, f64) {
    let own = between(levels, c.from, c.to);
    let least = loudest(own) - WORD;
    let first = own.iter().position(|l| *l >= least);
    let last = own.iter().rposition(|l| *l >= least);
    match (first, last) {
        (Some(first), Some(last)) => (
            (c.from + first as f64 * STEP - 0.1).max(c.from),
            c.from + (last + 1) as f64 * STEP,
        ),
        _ => (c.from, c.to),
    }
}

/// The lines as they are shown: what was heard in a video of these levels.
pub fn readable(heard: &[Caption], levels: &[f32]) -> Vec<Caption> {
    let floor = floor(levels);
    let mut kept: Vec<(Caption, String)> = Vec::new();
    let mut heard: Vec<&Caption> = heard.iter().collect();
    heard.sort_by(|a, b| a.from.total_cmp(&b.from));
    for c in heard {
        if wordless(&c.text) || loudest(between(levels, c.from, c.to)) < floor {
            continue;
        }
        let words = bare(&c.text);
        let same = kept.iter().rev().take_while(|k| k.1 == words).count();
        if same + 1 >= AGAIN {
            continue;
        }
        kept.push((c.clone(), words));
    }
    let mut out: Vec<Caption> = Vec::new();
    for (i, (c, _)) in kept.iter().enumerate() {
        let next = kept.get(i + 1).map_or(f64::INFINITY, |(n, _)| n.from);
        let (from, to) = spoken(levels, c);
        let letters = c.text.chars().count() as f64;
        let to = (to + AFTER)
            .max(from + (letters / READ).max(LEAST))
            .min((next - GAP).max(from + 0.3));
        out.extend(split(from, to, &c.text));
    }
    out
}

/// A text as lines of up to two rows, each for its share of the time.
pub(crate) fn split(from: f64, to: f64, text: &str) -> Vec<Caption> {
    let parts = pieces(text);
    let all: usize = parts.iter().map(|p| p.chars().count()).sum();
    let mut start = from;
    let mut out = Vec::new();
    for part in parts {
        let share = part.chars().count() as f64 / all.max(1) as f64;
        let end = start + (to - from) * share;
        out.push(Caption {
            from: start,
            to: end,
            text: rows(&part),
        });
        start = end;
    }
    out
}

fn time(seconds: f64) -> String {
    let ms = (seconds.max(0.0) * 1000.0).round() as u64;
    format!(
        "{:02}:{:02}:{:02},{:03}",
        ms / 3_600_000,
        ms / 60_000 % 60,
        ms / 1000 % 60,
        ms % 1000
    )
}

/// Lines as a SubRip file.
pub fn srt(lines: &[Caption]) -> String {
    use std::fmt::Write;
    let mut out = String::new();
    for (i, c) in lines.iter().enumerate() {
        let _ = write!(
            out,
            "{}\n{} --> {}\n{}\n\n",
            i + 1,
            time(c.from),
            time(c.to),
            c.text
        );
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Quiet, with a voice in these stretches.
    fn sound(seconds: f64, voices: &[(f64, f64)]) -> Vec<f32> {
        let mut out = vec![-60.0; at(seconds)];
        for (from, to) in voices {
            let end = at(*to).min(out.len());
            out[at(*from)..end].fill(-20.0);
        }
        out
    }

    fn caption(from: f64, to: f64, text: &str) -> Caption {
        Caption {
            from,
            to,
            text: text.into(),
        }
    }

    #[test]
    fn a_video_is_cut_where_nobody_speaks() {
        // Voices all the way, and one quiet second near each end.
        let sound = sound(1500.0, &[(0.0, 590.0), (591.0, 1210.0), (1211.0, 1500.0)]);
        let cuts = stretches(&sound);
        assert_eq!(cuts.len(), 3, "{cuts:?}");
        assert!((590.0..591.0).contains(&cuts[0].1), "{cuts:?}");
        assert!((1210.0..1211.0).contains(&cuts[1].1), "{cuts:?}");
        assert_eq!(cuts[1].0, cuts[0].1);
        assert!((cuts[2].1 - 1500.0).abs() < 1e-6);
        // A short one is one stretch, and nothing is none.
        assert_eq!(stretches(&sound[..at(620.0)]).len(), 1);
        assert!(stretches(&[]).is_empty());
    }

    #[test]
    fn a_text_is_read_by_its_times() {
        let text = "1\n00:00:01,000 --> 00:00:02,500\nOne\ntwo\n\n2\n00:01:00,000 --> 00:00:59,000\n\
                    Backwards\n\nnoise\n3\n00:01:01.250 --> 00:01:02.000 X1:0\nThree\n";
        assert_eq!(
            read(text),
            [caption(1.0, 2.5, "One two"), caption(61.25, 62.0, "Three")]
        );
    }

    #[test]
    fn a_line_stands_while_it_is_spoken_and_long_enough_to_read() {
        let sound = sound(100.0, &[(4.0, 6.0), (30.0, 30.3), (30.9, 33.0)]);
        let heard = [
            // Its time begins long before its first word.
            caption(0.0, 7.0, "Here at last."),
            caption(30.0, 30.6, "A line that takes a while to read."),
            caption(30.8, 33.0, "Next."),
        ];
        let lines = readable(&heard, &sound);
        assert_eq!(lines.len(), 3);
        assert!((lines[0].from - 3.9).abs() < 0.05, "{lines:?}");
        assert!((lines[0].to - 6.4).abs() < 0.05, "{lines:?}");
        // It does not stand into the next one.
        assert!(lines[1].to <= lines[2].from, "{lines:?}");
        assert!(lines[2].to - lines[2].from >= LEAST);
    }

    #[test]
    fn what_nobody_said_is_left_out() {
        let sound = sound(100.0, &[(1.0, 20.0)]);
        let mut heard = vec![
            caption(1.0, 3.0, "Hello there."),
            caption(3.0, 5.0, "[Music]"),
            caption(5.0, 6.0, "\u{266a} \u{266a}"),
            // Over silence.
            caption(50.0, 55.0, "Thank you for watching."),
        ];
        for n in 0..8 {
            let from = 8.0 + f64::from(n);
            heard.push(caption(from, from + 1.0, "I'm sorry."));
        }
        let lines = readable(&heard, &sound);
        let said: Vec<&str> = lines.iter().map(|l| l.text.as_str()).collect();
        assert_eq!(said, ["Hello there.", "I'm sorry.", "I'm sorry."]);
    }

    #[test]
    fn a_long_line_is_split_into_two_rows_each() {
        let text = "When the first of them came over the hill we did not know what they were, and \
                    nobody said a word until the last one had gone by. Then somebody laughed.";
        let sound = sound(30.0, &[(1.0, 11.0)]);
        let lines = readable(&[caption(1.0, 11.0, text)], &sound);
        assert!(lines.len() >= 2, "{lines:?}");
        for l in &lines {
            assert!(l.text.lines().count() <= ROWS, "{l:?}");
            assert!(
                l.text.lines().all(|r| r.chars().count() <= ROW + 8),
                "{l:?}"
            );
        }
        assert!(lines.windows(2).all(|w| w[0].to <= w[1].from + 1e-9));
        let joined: Vec<&str> = lines
            .iter()
            .flat_map(|l| l.text.split_whitespace())
            .collect();
        assert_eq!(joined, text.split_whitespace().collect::<Vec<_>>());
        assert!(srt(&lines).starts_with("1\n00:00:01,000 --> 00:00:"));
        assert_eq!(read(&srt(&lines)).len(), lines.len());
    }
}
