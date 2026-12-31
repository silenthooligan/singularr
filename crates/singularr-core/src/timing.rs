//! A text subtitle against the sound of its video (#665): whether its lines fall where the dialogue
//! is heard, and by how much to move them.
//!
//! - **The sound** ([`Sound`]): how loud the dialogue is every [`STEP`], next to its surroundings.
//! - **The lines** ([`spoken`]): when somebody speaks. Descriptions and songs are left out.
//! - **The comparison** ([`compare`]): the shift, up to a minute either way, and the frame rate at which
//!   the most lines meet the most sound. It counts only where it stands out from every other shift
//!   and where every part of the video finds the same one. Anything less changes nothing.
//!
//! The numbers of the rule come from a trial on 26 videos with their own subtitles, those of other
//! titles, and versions with a jump inside (#651).
use crate::subtitle::clock;

/// The time of one level, in seconds.
pub const STEP: f64 = 0.02;
/// How far a subtitle is moved at most, in seconds.
pub const REACH: f64 = 60.0;

/// When a line is on the screen, in seconds.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Line {
    pub from: f64,
    pub to: f64,
}

/// What a comparison came to.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Timing {
    /// The lines are where they belong.
    Right,
    /// They belong at `rate` times their time, `shift` seconds later.
    Moved { rate: f64, shift: f64 },
    /// One part of the video asks for another shift than the rest: made for another cut.
    OtherCut,
    /// The sound does not say. Nothing is changed.
    Unsure(&'static str),
}

pub const FEW_LINES: &str = "Too few lines to compare";
pub const NO_MATCH: &str = "The sound does not confirm it";

// The lines ----------------------------------------------------------------------------------------

/// Whether a line holds words somebody speaks: not a sound's description, not a song.
fn speaks(text: &str) -> bool {
    let mut until: Option<char> = None;
    for c in text.chars() {
        match until {
            Some(end) if c == end => until = None,
            Some(_) => {}
            None => match c {
                '<' => until = Some('>'),
                '{' => until = Some('}'),
                '[' => until = Some(']'),
                '(' => until = Some(')'),
                '♪' | '♫' => until = Some(c),
                c if c.is_alphanumeric() => return true,
                _ => {}
            },
        }
    }
    false
}

/// The time of a SubRip or WebVTT line: both ends and what follows them.
fn arrow(line: &str) -> Option<(&str, &str, &str)> {
    let (from, rest) = line.split_once("-->")?;
    let rest = rest.trim_start();
    let end = rest.find(char::is_whitespace).unwrap_or(rest.len());
    Some((from.trim(), &rest[..end], &rest[end..]))
}

/// The spoken lines of a SubRip, WebVTT or SubStation Alpha text, by their beginning.
pub fn spoken(text: &str) -> Vec<Line> {
    let mut out = Vec::new();
    let mut open: Option<(Line, String)> = None;
    let mut close = |open: &mut Option<(Line, String)>| {
        if let Some((line, said)) = open.take()
            && speaks(&said)
        {
            out.push(line);
        }
    };
    for raw in text.lines() {
        if let Some((from, to, _)) = arrow(raw) {
            close(&mut open);
            open = clock(from)
                .zip(clock(to))
                .map(|(from, to)| (Line { from, to }, String::new()));
        } else if let Some(fields) = raw.strip_prefix("Dialogue:") {
            let mut fields = fields.splitn(10, ',').skip(1);
            let (from, to) = (fields.next(), fields.next());
            open = from
                .and_then(clock)
                .zip(to.and_then(clock))
                .map(|(from, to)| {
                    let said = fields.last().unwrap_or_default().replace("\\N", " ");
                    (Line { from, to }, said)
                });
            close(&mut open);
        } else if raw.trim().is_empty() {
            close(&mut open);
        } else if let Some((_, said)) = &mut open {
            said.push_str(raw);
            said.push('\n');
        }
    }
    close(&mut open);
    out.retain(|l| l.to > l.from);
    out.sort_by(|a, b| a.from.total_cmp(&b.from));
    out
}

/// A time as its text was written: with hours or without, a comma or a point, so many decimals.
fn written(like: &str, seconds: f64) -> String {
    let point = if like.contains(',') { ',' } else { '.' };
    let places = like
        .rsplit_once([',', '.'])
        .map_or(3, |(_, d)| d.trim().len())
        .clamp(1, 3);
    let hour_places = like.trim().split(':').next().map_or(2, str::len);
    let whole = 10_u64.pow(places as u32);
    let units = (seconds.max(0.0) * whole as f64).round() as u64;
    let (seconds, part) = (units / whole, units % whole);
    let (h, m, s) = (seconds / 3600, seconds / 60 % 60, seconds % 60);
    if like.matches(':').count() == 2 {
        format!("{h:0hour_places$}:{m:02}:{s:02}{point}{part:0places$}")
    } else if h > 0 {
        format!("{h:02}:{m:02}:{s:02}{point}{part:0places$}")
    } else {
        format!("{m:02}:{s:02}{point}{part:0places$}")
    }
}

/// The text with every line at `rate` times its time and `shift` seconds later. Nothing else in it
/// changes. A line that would begin before the video begins with it.
pub fn moved(text: &str, rate: f64, shift: f64) -> String {
    let to = |time: &str| clock(time).map(|t| written(time.trim(), t * rate + shift));
    let mut out = String::with_capacity(text.len() + 64);
    for raw in text.split_inclusive('\n') {
        let line = raw.trim_end_matches(['\n', '\r']);
        let end = &raw[line.len()..];
        let new = if let Some((from, until, rest)) = arrow(line) {
            to(from)
                .zip(to(until))
                .map(|(a, b)| format!("{a} --> {b}{rest}"))
        } else if line.starts_with("Dialogue:") || line.starts_with("Comment:") {
            let mut fields = line.splitn(4, ',');
            match (fields.next(), fields.next(), fields.next(), fields.next()) {
                (Some(layer), Some(from), Some(until), Some(rest)) => to(from)
                    .zip(to(until))
                    .map(|(a, b)| format!("{layer},{a},{b},{rest}")),
                _ => None,
            }
        } else {
            None
        };
        out.push_str(new.as_deref().unwrap_or(line));
        out.push_str(end);
    }
    out
}

// The sound ----------------------------------------------------------------------------------------

/// The levels' surroundings, in seconds: what is loud is loud next to them.
const AROUND: f64 = 20.0;
/// How far a level counts above or below its surroundings, in decibels.
const SWING: f32 = 12.0;

/// The mean of the values around each one, in a window of so many seconds.
fn evened(values: &[f32], seconds: f64) -> Vec<f32> {
    let half = ((seconds / STEP) as usize | 1) / 2;
    let Some((&first, &last)) = values.first().zip(values.last()) else {
        return Vec::new();
    };
    let at = |i: isize| -> f64 {
        if i < 0 {
            f64::from(first)
        } else {
            f64::from(values.get(i as usize).copied().unwrap_or(last))
        }
    };
    let half = half as isize;
    let mut sum: f64 = (-half..=half).map(at).sum();
    let count = (2 * half + 1) as f64;
    (0..values.len() as isize)
        .map(|i| {
            let mean = (sum / count) as f32;
            sum += at(i + half + 1) - at(i - half);
            mean
        })
        .collect()
}

/// How the dialogue of a video rises and falls, as running totals: what lies between two moments
/// is one subtraction.
#[derive(Debug, Clone, Default)]
pub struct Sound {
    totals: Vec<f64>,
}

impl Sound {
    /// From the level of every [`STEP`], in decibels.
    pub fn of(levels: &[f32]) -> Sound {
        let clipped: Vec<f32> = levels
            .iter()
            .map(|l| {
                if l.is_finite() {
                    l.clamp(-70.0, 0.0)
                } else {
                    -70.0
                }
            })
            .collect();
        let near = evened(&clipped, 0.1);
        let far = evened(&near, AROUND);
        let rises: Vec<f32> = near
            .iter()
            .zip(&far)
            .map(|(n, f)| (n - f).clamp(-SWING, SWING) / SWING)
            .collect();
        let around = evened(&rises, AROUND);
        let mut totals = Vec::with_capacity(rises.len() + 1);
        let mut total = 0.0;
        totals.push(total);
        for (rise, mean) in rises.iter().zip(&around) {
            total += f64::from(rise - mean);
            totals.push(total);
        }
        Sound { totals }
    }

    fn steps(&self) -> isize {
        self.totals.len() as isize - 1
    }

    pub fn seconds(&self) -> f64 {
        self.steps().max(0) as f64 * STEP
    }

    fn between(&self, from: isize, to: isize) -> f64 {
        let at = |i: isize| self.totals[i.clamp(0, self.steps()) as usize];
        at(to) - at(from)
    }
}

// The comparison -----------------------------------------------------------------------------------

/// The frame rates a subtitle may have been made at, next to the video's.
const RATES: [f64; 7] = [
    1.0,
    1001.0 / 1000.0,
    1000.0 / 1001.0,
    25.0 * 1001.0 / 24000.0,
    24000.0 / 25025.0,
    25.0 / 24.0,
    24.0 / 25.0,
];

/// Lines a comparison needs.
const LEAST: usize = 60;
/// A line counts for so many seconds at most.
const LONGEST: f64 = 6.0;
/// How far the best shift must stand out: in standard deviations of all others, and how much of it
/// the next best may reach.
const FIRM: f64 = 6.0;
const RIVAL: f64 = 0.6;
/// How much firmer another frame rate must be than the video's own.
const RATE_GAIN: f64 = 1.25;
/// The same for a half of the video, for one that says otherwise, for a quarter that says otherwise,
/// and what a quarter must at least show at the shift of the whole.
const HALF: f64 = 4.0;
const SURE: f64 = 5.0;
const BACK: f64 = 2.0;
/// How close the parts must agree, in seconds. Closer with another frame rate: a jump looks like a
/// slow drift.
const NEAR: f64 = 0.7;
const TIGHT: f64 = 0.4;
/// Less than this is not worth a change, and within what the sound can tell.
const SMALL: f64 = 0.25;
/// Shifts this close to the best one belong to it, in seconds.
const AWAY: f64 = 3.0;

const REACH_STEPS: isize = (REACH / STEP) as isize;

fn step(seconds: f64) -> isize {
    (seconds / STEP).round() as isize
}

/// How much sound the lines of each quarter meet at every shift.
type Quarters = [Vec<f64>; 4];

fn quarters(sound: &Sound, lines: &[Line], rate: f64) -> Quarters {
    let mut spans: Vec<(isize, isize)> = Vec::with_capacity(lines.len());
    for line in lines {
        let from = step(line.from * rate);
        let to = step(line.to.min(line.from + LONGEST) * rate);
        match spans.last_mut() {
            Some(last) if from <= last.1 => last.1 = last.1.max(to),
            _ => spans.push((from, to)),
        }
    }
    let shifts = (2 * REACH_STEPS + 1) as usize;
    let mut out: Quarters = std::array::from_fn(|_| vec![0.0; shifts]);
    let steps = sound.steps().max(1);
    for (from, to) in spans {
        let quarter = (4 * from / steps).clamp(0, 3) as usize;
        for (at, met) in out[quarter].iter_mut().enumerate() {
            let shift = at as isize - REACH_STEPS;
            *met += sound.between(from + shift, to + shift);
        }
    }
    out
}

/// The best shift and how far it stands out.
#[derive(Debug, Clone, Copy)]
struct Peak {
    shift: f64,
    strength: f64,
    rival: f64,
    mean: f64,
    spread: f64,
}

fn peak(met: &[f64]) -> Peak {
    let best = met
        .iter()
        .enumerate()
        .max_by(|a, b| a.1.total_cmp(b.1))
        .map_or(0, |(at, _)| at);
    let away = step(AWAY) as usize;
    let far = || {
        met.iter()
            .enumerate()
            .filter(|(at, _)| at.abs_diff(best) >= away)
            .map(|(_, v)| *v)
    };
    let count = far().count().max(1) as f64;
    let mean = far().sum::<f64>() / count;
    let spread = (far().map(|v| (v - mean).powi(2)).sum::<f64>() / count).sqrt();
    let top = met.get(best).copied().unwrap_or_default();
    let nothing = spread <= f64::EPSILON || top <= 0.0;
    Peak {
        shift: (best as isize - REACH_STEPS) as f64 * STEP,
        strength: if nothing { 0.0 } else { (top - mean) / spread },
        rival: if nothing {
            1.0
        } else {
            far().fold(f64::MIN, f64::max) / top
        },
        mean,
        spread: if nothing { 1.0 } else { spread },
    }
}

fn together(quarters: &[Vec<f64>]) -> Vec<f64> {
    let mut out = quarters[0].clone();
    for quarter in &quarters[1..] {
        for (total, met) in out.iter_mut().zip(quarter) {
            *total += met;
        }
    }
    out
}

/// Where the spoken lines belong next to a video's sound.
pub fn compare(sound: &Sound, lines: &[Line]) -> Timing {
    if lines.len() < LEAST {
        return Timing::Unsure(FEW_LINES);
    }
    let mut best: Option<(Peak, Quarters, f64)> = None;
    let mut own = 0.0;
    for rate in RATES {
        let met = quarters(sound, lines, rate);
        let whole = peak(&together(&met));
        let better = match &best {
            None => {
                own = whole.strength;
                true
            }
            Some((so_far, _, _)) => {
                whole.strength > so_far.strength && whole.strength >= RATE_GAIN * own
            }
        };
        if better {
            best = Some((whole, met, rate));
        }
    }
    let Some((whole, met, rate)) = best else {
        return Timing::Unsure(NO_MATCH);
    };
    let near = if rate == 1.0 { NEAR } else { TIGHT };
    let halves = [peak(&together(&met[..2])), peak(&together(&met[2..]))];
    let sure = |p: &Peak| p.strength >= SURE && p.rival <= RIVAL;
    if halves.iter().all(sure) && (halves[0].shift - halves[1].shift).abs() > 2.0 * near {
        return Timing::OtherCut;
    }
    if whole.strength < FIRM || whole.rival > RIVAL || halves.iter().any(|h| h.strength < HALF) {
        return Timing::Unsure(NO_MATCH);
    }
    let apart = |p: &Peak| (p.shift - whole.shift).abs() > near;
    let each: Vec<Peak> = met.iter().map(|q| peak(q)).collect();
    if halves.iter().any(apart) || each.iter().any(|q| q.strength >= SURE && apart(q)) {
        return Timing::OtherCut;
    }
    let at = step(whole.shift) + REACH_STEPS;
    let close = step(NEAR);
    let backed = met.iter().zip(&each).all(|(met, own)| {
        let from = (at - close).max(0) as usize;
        let to = ((at + close + 1) as usize).min(met.len());
        let there = met[from..to].iter().copied().fold(f64::MIN, f64::max);
        (there - own.mean) / own.spread >= BACK
    });
    if !backed {
        Timing::Unsure(NO_MATCH)
    } else if rate == 1.0 && whole.shift.abs() < SMALL {
        Timing::Right
    } else {
        Timing::Moved {
            rate,
            shift: whole.shift,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Numbers that look random and are the same in every run.
    struct Dice(u64);

    impl Dice {
        fn roll(&mut self) -> f64 {
            self.0 = self
                .0
                .wrapping_mul(6_364_136_223_846_793_005)
                .wrapping_add(1_442_695_040_888_963_407);
            (self.0 >> 33) as f64 / (1_u64 << 31) as f64
        }
    }

    /// A film of so many minutes: its spoken lines, and a sound that is louder while they are heard,
    /// with noise, music and lines nobody wrote down.
    fn film(minutes: usize, seed: u64) -> (Vec<Line>, Vec<f32>) {
        let mut dice = Dice(seed);
        let end = minutes as f64 * 60.0;
        let mut lines = Vec::new();
        let mut at = 5.0;
        while at < end - 10.0 {
            let long = 0.8 + 3.0 * dice.roll();
            lines.push(Line {
                from: at,
                to: at + long,
            });
            at += long + 0.2 + 5.0 * dice.roll() * dice.roll();
            if dice.roll() < 0.04 {
                at += 20.0 * dice.roll();
            }
        }
        let mut levels: Vec<f32> = (0..step(end))
            .map(|i| {
                let music = 6.0 * (i as f64 / 700.0).sin();
                (-46.0 + music + 10.0 * dice.roll()) as f32
            })
            .collect();
        for line in &lines {
            if dice.roll() < 0.1 {
                continue;
            }
            for level in &mut levels[step(line.from) as usize..step(line.to) as usize] {
                *level += (12.0 * dice.roll()) as f32;
            }
        }
        (lines, levels)
    }

    fn at(lines: &[Line], f: impl Fn(f64) -> f64) -> Vec<Line> {
        lines
            .iter()
            .map(|l| Line {
                from: f(l.from),
                to: f(l.to),
            })
            .filter(|l| l.from >= 0.0)
            .collect()
    }

    fn close(got: Timing, rate: f64, shift: f64) -> bool {
        matches!(got, Timing::Moved { rate: r, shift: s }
            if (r - rate).abs() < 1e-9 && (s - shift).abs() < 0.1)
    }

    #[test]
    fn lines_go_back_to_where_they_are_heard() {
        for (minutes, seed) in [(22, 1), (45, 2), (110, 3)] {
            let (lines, levels) = film(minutes, seed);
            let sound = Sound::of(&levels);
            assert_eq!(compare(&sound, &lines), Timing::Right, "{minutes}");
            for late in [-31.0, -1.2, 0.6, 7.0, 55.0] {
                let got = compare(&sound, &at(&lines, |t| t + late));
                assert!(close(got, 1.0, -late), "{minutes} min, {late} s: {got:?}");
            }
        }
    }

    #[test]
    fn a_subtitle_made_at_another_frame_rate_is_stretched_back() {
        let (lines, levels) = film(100, 4);
        let sound = Sound::of(&levels);
        for rate in &RATES[1..] {
            let got = compare(&sound, &at(&lines, |t| t / rate + 3.0));
            assert!(close(got, *rate, -3.0 * rate), "{rate}: {got:?}");
        }
    }

    #[test]
    fn a_jump_inside_is_another_cut_and_another_title_is_nothing() {
        let (lines, levels) = film(100, 5);
        let sound = Sound::of(&levels);
        for (minute, jump) in [(30.0, 12.0), (50.0, 2.0), (70.0, 5.0)] {
            let got = compare(
                &sound,
                &at(&lines, |t| if t > minute * 60.0 { t + jump } else { t }),
            );
            assert_eq!(got, Timing::OtherCut, "{jump} s after {minute} min");
        }
        for seed in 6..12 {
            let (other, _) = film(100, seed);
            assert_eq!(compare(&sound, &other), Timing::Unsure(NO_MATCH), "{seed}");
        }
    }

    #[test]
    fn too_little_says_nothing() {
        let (lines, levels) = film(40, 13);
        let sound = Sound::of(&levels);
        assert_eq!(compare(&sound, &lines[..59]), Timing::Unsure(FEW_LINES));
        for silent in [Vec::new(), vec![-90.0; 5], vec![f32::NEG_INFINITY; 120_000]] {
            let got = compare(&Sound::of(&silent), &lines);
            assert_eq!(got, Timing::Unsure(NO_MATCH));
        }
        assert_eq!(Sound::of(&levels).seconds(), 2400.0);
        assert_eq!(Sound::default().seconds(), 0.0);
    }

    #[test]
    fn what_nobody_speaks_is_left_out() {
        let srt = "1\r\n00:00:01,000 --> 00:00:02,500\r\n<i>Hello</i>\r\n- there\r\n\r\n\
                   2\r\n00:00:03,000 --> 00:00:04,000\r\n[door slams]\r\n\r\n\
                   3\r\n00:00:05,000 --> 00:00:06,000\r\n♪ La la la ♪\r\n\r\n\
                   4\r\n00:00:07,000 --> 00:00:08,000\r\n(sighs) No.\r\n";
        let from = |text: &str| -> Vec<f64> { spoken(text).iter().map(|l| l.from).collect() };
        assert_eq!(from(srt), [1.0, 7.0]);
        let vtt = "WEBVTT\n\nNOTE made by hand\n\n00:07.000 --> 00:08.000 align:start\nB\n\n\
                   01:00:01.000 --> 01:00:02.000\nC\n";
        assert_eq!(from(vtt), [7.0, 3601.0]);
        let ass = "[Events]\nFormat: Layer, Start, End, Style, Name, MarginL, MarginR, MarginV, Effect, Text\n\
                   Dialogue: 0,0:00:09.50,0:00:11.00,Default,,0,0,0,,{\\an8}Up, there\\Nand down\n\
                   Dialogue: 0,0:00:12.00,0:00:13.00,Sign,,0,0,0,,{\\pos(1,2)}\n\
                   Comment: 0,0:00:14.00,0:00:15.00,Default,,0,0,0,,Not shown\n";
        assert_eq!(from(ass), [9.5]);
        assert!(from("no subtitle at all").is_empty());
    }

    #[test]
    fn only_the_times_of_a_text_change() {
        let srt = "1\r\n00:00:01,000 --> 00:00:02,500 X1:5\r\nAt 00:00:01,000 --> it says\r\n\r\n\
                   2\r\n01:59:59,900 --> 02:00:00,100\r\nHello";
        assert_eq!(
            moved(srt, 1.0, 1.25),
            "1\r\n00:00:02,250 --> 00:00:03,750 X1:5\r\nAt 00:00:01,000 --> it says\r\n\r\n\
             2\r\n02:00:01,150 --> 02:00:01,350\r\nHello"
        );
        assert_eq!(
            moved("00:59.500 --> 01:00.500 line:0\nA\n", 1.0, -59.75),
            "00:00.000 --> 00:00.750 line:0\nA\n"
        );
        assert_eq!(
            moved("59:59.500 --> 59:59.900\n", 1.0, 1.0),
            "01:00:00.500 --> 01:00:00.900\n"
        );
        let ass = "Style: Default,Arial\nDialogue: 0,0:00:10.00,0:00:12.50,Default,,0,0,0,,A, b\n\
                   Comment: 0,0:01:40.00,0:01:41.00,Default,,0,0,0,,c";
        assert_eq!(
            moved(ass, 25.0 / 24.0, 0.0),
            "Style: Default,Arial\nDialogue: 0,0:00:10.42,0:00:13.02,Default,,0,0,0,,A, b\n\
             Comment: 0,0:01:44.17,0:01:45.21,Default,,0,0,0,,c"
        );
        assert_eq!(moved(srt, 1.0, 0.0), srt);
    }
}
