//! One decision for interactive and automatic search.
//!
//! A release any source offers becomes one [`Candidate`] through [`assess`]: its identity is
//! settled first ([`identify`]: the title and year, the exact season and episode, the cut), then
//! it is scored in the library's quality profile ([`score`]) and compared with the current file
//! of the same cut ([`crate::policy::compare`]). Every reason it is not taken is kept. [`settle`]
//! settles the title of one release name across the sources that offer it. [`choose`] reads the
//! same candidates and returns the release to take or a hold with its reason. The interactive
//! list and the automatic search call the same functions.
//!
//! Unknown facts never help a release: a rule that reads a fact nobody stated earns no points
//! (through a `not` too), and the rules with points against it that unknown facts leave
//! undecided are not passed when, together, they could put it under the profile's minimum or
//! take away the margin it needs over the current file (a size range is never passed).

use crate::edition::{EditionList, EditionRead, normalize};
use crate::policy::{
    Action, Decision, EvalContext, Fact, Lane, MediaInfo, Policy, Truth, Verdict, compare, evaluate,
};
use crate::release::{self, EpisodeCoverage, MediaKind, ParsedRelease};
use serde::{Deserialize, Serialize};
use std::cmp::Ordering;
use std::collections::BTreeMap;

/// Another title of the same name, as the title database lists it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Namesake {
    pub year: Option<i32>,
    /// How many rated it there: how well it is known.
    pub votes: i64,
}

/// One name a title is released under.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Name {
    pub title: String,
    /// The other titles of this name. `None`: not asked for yet ([`Identity::asks`]).
    pub namesakes: Option<Vec<Namesake>>,
}

/// What the title database knows about a title's names.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Known {
    /// Every name it goes by, its own first.
    pub names: Vec<Name>,
    /// The years its releases may carry beside its own: those of its first releases.
    pub years: Vec<i32>,
    /// How many rated it, beside its namesakes' numbers.
    pub votes: i64,
}

impl Known {
    fn named(&self, key: &str) -> Option<&Name> {
        self.names.iter().find(|n| title_key(&n.title) == key)
    }

    /// Known well enough beside the title to be what a name means.
    fn near(&self, other: &Namesake) -> bool {
        other.votes.saturating_mul(10) >= self.votes
    }

    /// A name without its year could mean this other show: the name alone belongs to the first
    /// of its name, unless a later one is the better known.
    fn doubtful(&self, year: Option<i32>, other: &Namesake) -> bool {
        let first = year.zip(other.year).is_some_and(|(own, y)| own < y);
        self.near(other) && !(first && self.votes >= other.votes)
    }
}

/// What a search is for.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Wanted {
    pub title: String,
    pub year: Option<i32>,
    pub tmdb: Option<i64>,
    pub imdb: Option<i64>,
    pub tvdb: Option<i64>,
    /// The years of the other catalog titles with this name; `None` for one with no year.
    pub namesake_years: Vec<Option<i32>>,
    /// Its other names and namesakes. `None`: the title database did not answer.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub known: Option<Known>,
    /// A show's season and one episode of it. `None`: a movie.
    pub episode: Option<(i32, i32)>,
    /// The season of that episode, when a release that brings others of it too may be taken.
    /// `None`: a release of that episode alone.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub season: Option<Season>,
    /// The movie edition asked for, as written: `Director's Cut`, `directors-cut`.
    pub edition: Option<String>,
    /// The title's original language, an English name.
    pub language: Option<String>,
    /// The title's tags, for the protections that key on them.
    pub tags: Vec<String>,
}

impl Wanted {
    /// The keys a release of this title is found by ([`title_key`]), its own first.
    pub fn keys(&self) -> Vec<String> {
        let mut keys = vec![title_key(bare_title(&self.title).0), title_key(&self.title)];
        for name in self.known.iter().flat_map(|k| &k.names) {
            keys.push(title_key(&name.title));
        }
        let mut seen = std::collections::BTreeSet::new();
        keys.retain(|k| !k.is_empty() && seen.insert(k.clone()));
        keys
    }

    /// The key of the name a release goes by when it is one of this title's: its own before
    /// another. A release may give two (`Flow AKA Straume`).
    fn goes_by(&self, name: &str) -> Option<String> {
        let words = title_words(name).replace(" a k a ", " aka ");
        let mut given = vec![title_key(name)];
        if words.contains(" aka ") {
            given.extend(words.split(" aka ").map(title_key));
        }
        let mine = self.keys();
        mine.into_iter().find(|k| given.contains(k))
    }

    /// The edition asked for, as a key of `editions`: a key, label or alias of the list, else
    /// the edition the text names.
    pub fn cut(&self, editions: &EditionList) -> Option<String> {
        let text = self.edition.as_deref()?.trim();
        if text.is_empty() {
            return None;
        }
        editions
            .key_for(text)
            .or_else(|| editions.read_text(text).map(|r| r.key))
    }
}

/// A season as a library sees it, so a release that brings several of its episodes is judged for
/// each of them.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Season {
    /// Every episode the season lists, by its number.
    pub episodes: BTreeMap<i32, Slot>,
    /// A better file of the release may take the place of one held.
    pub better: bool,
}

/// One episode of a [`Season`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Slot {
    pub aired: bool,
    /// The library wants it: monitored, or asked for.
    pub wanted: bool,
    pub held: Holding,
}

impl Season {
    /// What was known of the season, as a fingerprint: [`Holding::fingerprint`] of each episode.
    pub fn fingerprint(&self) -> String {
        let mut lines = vec![self.better.to_string()];
        for (n, slot) in &self.episodes {
            let held = slot.held.fingerprint();
            lines.push(format!("{n} {} {} {held}", slot.aired, slot.wanted));
        }
        crate::guide::blob::sha1_hex(lines.join("\n").as_bytes())
    }
}

/// One release as one source offers it.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Offer {
    pub name: String,
    pub size: Option<u64>,
    pub tmdb: Option<i64>,
    pub imdb: Option<i64>,
    pub tvdb: Option<i64>,
    pub flags: Option<Vec<String>>,
    /// Seeders as the source reports them; `None` when it reports none.
    pub seeders: Option<u32>,
    /// The source's name.
    pub source: String,
    /// The source's priority, 1 first.
    pub priority: u8,
    /// Fewer seeders than this refuse the release. 0 asks for none.
    pub minimum_seeders: u32,
}

/// A file the library holds for what is searched, and what is known of it.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct HeldFile {
    pub name: String,
    /// The release as held: the record first, the name for the rest.
    pub parsed: ParsedRelease,
    /// Its size, the probe of the file, its languages.
    pub ctx: EvalContext,
    pub edition: EditionRead,
}

/// What the library holds for what is searched.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum Holding {
    /// Nothing.
    Nothing,
    /// The title is held and its file was not read: nothing is known to compare with.
    Unread,
    /// The files of the movie, or of the one episode.
    Files(Vec<HeldFile>),
}

impl Holding {
    /// What is held, as a fingerprint: the same files, read the same way, give the same one.
    pub fn fingerprint(&self) -> String {
        let mut files: Vec<String> = match self {
            Holding::Nothing => return "nothing".to_string(),
            Holding::Unread => return "unread".to_string(),
            Holding::Files(files) => files
                .iter()
                .map(|f| serde_json::json!([f.name, f.parsed, f.ctx, f.edition]).to_string())
                .collect(),
        };
        files.sort();
        crate::guide::blob::sha1_hex(files.join("\n").as_bytes())
    }
}

/// What every offer of one search is judged with.
pub struct Judge<'a> {
    pub wanted: &'a Wanted,
    pub policy: &'a Policy,
    /// The policy's hash: the version of the rules the offers are judged by.
    pub policy_hash: &'a str,
    /// The library's quality profile.
    pub lane: &'a Lane,
    pub editions: &'a EditionList,
    /// What the library holds for what is searched.
    pub holding: &'a Holding,
}

/// What a candidate was judged against: the policy, by its hash, and what the library held, by
/// [`Holding::fingerprint`].
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Basis {
    pub policy: String,
    pub held: String,
}

/// The quality profile the automatic choice is made in now: the library's profile and the hash
/// of the policy it belongs to.
#[derive(Debug, Clone, Copy)]
pub struct Profile<'a> {
    pub lane: &'a Lane,
    pub policy: &'a str,
}

/// What a reason is about.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Kind {
    /// The title, the episode or the cut.
    Identity,
    /// The quality profile.
    Profile,
    /// The source's own terms: seeders.
    Source,
    /// The current file.
    Current,
}

/// Why a release is or is not taken, in a few words.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Reason {
    pub kind: Kind,
    pub code: String,
    pub label: String,
    /// One more line where the label needs it: the rule an unknown fact leaves undecided, the
    /// comparison with the current file.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub detail: Option<String>,
}

impl Reason {
    fn new(kind: Kind, code: &str, label: impl Into<String>) -> Reason {
        Reason {
            kind,
            code: code.to_string(),
            label: label.into(),
            detail: None,
        }
    }
    fn with(mut self, detail: impl Into<String>) -> Reason {
        self.detail = Some(detail.into());
        self
    }
}

/// How sure the identity is.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum Status {
    /// The title, the episode and the cut are the ones searched for.
    Matched,
    /// It may be: a person can choose it, the automatic search never does.
    Ambiguous,
    /// Another title, episode or cut. It is not scored.
    Mismatch,
}

/// What identified the title.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum MatchedBy {
    /// The source gave a provider ID that agrees.
    Id,
    /// The parsed name agrees with the title and the year.
    Name,
}

/// The identity of one release, settled before it is scored.
#[derive(Debug, Clone, PartialEq)]
pub struct Identity {
    pub status: Status,
    pub by: MatchedBy,
    /// The match in words, or the first reason against it: `Matched by provider ID`.
    pub label: String,
    /// The season and episodes the name gives.
    pub season: Option<i32>,
    pub episodes: Vec<i32>,
    /// The name is a season pack.
    pub pack: bool,
    /// The episodes it brings, when it brings others than the one searched for ([`Wanted::season`]).
    pub covers: Vec<i32>,
    /// The cut the name names, with the words that named it.
    pub edition: EditionRead,
    /// Every reason against the identity.
    pub reasons: Vec<Reason>,
    /// The name whose other titles decide it and were not asked for yet ([`Name::namesakes`]).
    pub asks: Option<String>,
}

/// A letter without its accent, as release names write it.
fn plain(c: char) -> Option<&'static str> {
    Some(match c {
        'à' | 'á' | 'â' | 'ã' | 'ä' | 'å' | 'ā' | 'ă' | 'ą' => "a",
        'æ' => "ae",
        'ç' | 'ć' | 'ĉ' | 'ċ' | 'č' => "c",
        'ď' | 'đ' | 'ð' => "d",
        'è' | 'é' | 'ê' | 'ë' | 'ē' | 'ĕ' | 'ė' | 'ę' | 'ě' => "e",
        'ĝ' | 'ğ' | 'ġ' | 'ģ' => "g",
        'ĥ' | 'ħ' => "h",
        'ì' | 'í' | 'î' | 'ï' | 'ĩ' | 'ī' | 'ĭ' | 'į' | 'ı' => "i",
        'ĵ' => "j",
        'ķ' => "k",
        'ĺ' | 'ļ' | 'ľ' | 'ł' => "l",
        'ñ' | 'ń' | 'ņ' | 'ň' => "n",
        'ò' | 'ó' | 'ô' | 'õ' | 'ö' | 'ø' | 'ō' | 'ŏ' | 'ő' => "o",
        'œ' => "oe",
        'ŕ' | 'ŗ' | 'ř' => "r",
        'ś' | 'ŝ' | 'ş' | 'š' | 'ș' => "s",
        'ß' => "ss",
        'ţ' | 'ť' | 'ŧ' | 'ț' => "t",
        'þ' => "th",
        'ù' | 'ú' | 'û' | 'ü' | 'ũ' | 'ū' | 'ŭ' | 'ů' | 'ű' | 'ų' => "u",
        'ŵ' => "w",
        'ý' | 'ÿ' | 'ŷ' => "y",
        'ź' | 'ż' | 'ž' => "z",
        '\'' | '’' | '‘' | '`' | '´' | 'ʻ' | 'ʼ' => "",
        '&' | '+' => " and ",
        _ => return None,
    })
}

/// The words of a title as release names write them: lower case, without accents or
/// apostrophes, `&` as `and`: `Marvel's Agents` is `marvels agents`.
pub fn release_words(s: &str) -> Vec<String> {
    let mut text = String::with_capacity(s.len());
    for c in s.chars().flat_map(char::to_lowercase) {
        // A mark of its own over the letter before it.
        if ('\u{300}'..='\u{36f}').contains(&c) {
            continue;
        }
        match plain(c) {
            Some(p) => text.push_str(p),
            None if c.is_alphanumeric() => text.push(c),
            None => text.push(' '),
        }
    }
    text.split_whitespace().map(str::to_string).collect()
}

/// The key two names of one title share however a release writes them: its [`release_words`]
/// without `and` and `the`, a roman number as its digits, and no spaces: `Part II`, `Part Two`
/// and `Part 2` are one.
pub fn title_key(s: &str) -> String {
    let words = release_words(s);
    let filler = |w: &str| matches!(w, "and" | "the");
    let all = words.iter().all(|w| filler(w));
    let mut key = String::new();
    let mut part = false;
    for w in &words {
        if !all && filler(w) {
            continue;
        }
        key.push_str(match w.as_str() {
            "i" | "one" if part => "1",
            "two" if part => "2",
            "three" if part => "3",
            "four" if part => "4",
            "v" | "five" if part => "5",
            "ii" => "2",
            "iii" => "3",
            "iv" => "4",
            "vi" => "6",
            "vii" => "7",
            "viii" => "8",
            "ix" => "9",
            other => other,
        });
        part = matches!(
            w.as_str(),
            "part" | "chapter" | "volume" | "vol" | "episode"
        );
    }
    key
}

/// A title without the year a manager adds to tell it from another: `Invasion (2021)`.
pub fn bare_title(title: &str) -> (&str, Option<i32>) {
    let t = title.trim_end();
    let year = t
        .strip_suffix(')')
        .and_then(|rest| rest.rsplit_once('('))
        .filter(|(name, y)| !name.trim().is_empty() && y.len() == 4)
        .and_then(|(name, y)| Some((name.trim_end(), y.parse::<i32>().ok()?)));
    year.map_or((t, None), |(name, y)| (name, Some(y)))
}

/// The words of a title as names are compared: lower case, letters and digits.
pub fn title_words(s: &str) -> String {
    s.chars()
        .flat_map(char::to_lowercase)
        .map(|c| if c.is_alphanumeric() { c } else { ' ' })
        .collect::<String>()
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
}

/// The cuts a name names: its edition and every other cut it also names, leaving out the parts
/// of a combined one (`Unrated Extended`) and presentations (IMAX, Open Matte, Remastered).
pub fn cuts_named(editions: &EditionList, read: &EditionRead) -> Vec<String> {
    if !read.marked {
        return Vec::new();
    }
    let boundary = editions
        .others_before
        .as_deref()
        .map_or(usize::MAX, |k| editions.rank(k));
    let default = editions.default_edition().key.clone();
    let is_cut = |k: &str| k == default || editions.rank(k) < boundary;
    let own = normalize(&read.label);
    let own: Vec<&str> = own.split(' ').collect();
    let mut cuts = Vec::new();
    if is_cut(&read.key) {
        cuts.push(read.key.clone());
    }
    for k in &read.also {
        if !is_cut(k) || cuts.contains(k) {
            continue;
        }
        let label = editions.label(k).map_or_else(
            || k.trim_start_matches("other:").replace('-', " "),
            str::to_string,
        );
        if normalize(&label).split(' ').all(|w| own.contains(&w)) {
            continue;
        }
        cuts.push(k.clone());
    }
    cuts
}

/// The cuts a release must be: the edition asked for, else the cuts of the current files (a
/// release competes only with the file of its own cut). Empty: any.
fn wanted_cuts(wanted: &Wanted, holding: &Holding, editions: &EditionList) -> Vec<String> {
    if let Some(key) = wanted.cut(editions) {
        return vec![key];
    }
    if wanted.episode.is_some() {
        return Vec::new();
    }
    let mut keys = Vec::new();
    if let Holding::Files(files) = holding {
        for f in files {
            if !keys.contains(&f.edition.key) {
                keys.push(f.edition.key.clone());
            }
        }
    }
    keys
}

/// The identity of an offered release: the title (by provider ID, else by the parsed name, the
/// year and the catalog's namesakes), the exact season and episode, then the cut against
/// `cuts` (empty: any).
pub fn identify(
    wanted: &Wanted,
    offer: &Offer,
    parsed: &ParsedRelease,
    editions: &EditionList,
    cuts: &[String],
) -> Identity {
    let mut identity = Identity {
        status: Status::Matched,
        by: MatchedBy::Name,
        label: String::new(),
        season: parsed.season.map(i32::from),
        episodes: parsed.episodes.iter().copied().map(i32::from).collect(),
        pack: parsed.kind == MediaKind::SeasonPack,
        covers: Vec::new(),
        edition: editions.read_release(parsed),
        reasons: Vec::new(),
        asks: None,
    };
    let mismatch = |mut identity: Identity, code: &str, label: &str| {
        identity.status = Status::Mismatch;
        identity.label = label.to_string();
        identity.reasons = vec![Reason::new(Kind::Identity, code, label)];
        identity
    };
    let ambiguous = |identity: &mut Identity, code: &str, label: &str| {
        identity.status = Status::Ambiguous;
        identity
            .reasons
            .push(Reason::new(Kind::Identity, code, label));
    };
    for (asked, found) in [
        (wanted.tmdb, offer.tmdb),
        (wanted.imdb, offer.imdb),
        (wanted.tvdb, offer.tvdb),
    ] {
        if let (Some(asked), Some(found)) = (asked, found) {
            if asked != found {
                return mismatch(identity, "other_title_id", "Conflicting title ID");
            }
            identity.by = MatchedBy::Id;
        }
    }
    if identity.by == MatchedBy::Name {
        let Some(name) = parsed.title.as_deref() else {
            return mismatch(identity, "unconfirmed_title", "Title unconfirmed");
        };
        let Some(key) = wanted.goes_by(name) else {
            return mismatch(identity, "other_title", "Other title");
        };
        let year = parsed.year.map(i32::from);
        // The other titles of the name the release goes by, once they were asked for.
        let listed = wanted
            .known
            .as_ref()
            .and_then(|k| Some((k, k.named(&key)?)));
        let others = listed.and_then(|(k, n)| Some((k, n.namesakes.as_deref()?)));
        let own_year =
            wanted.year == year || bare_title(&wanted.title).1.is_some_and(|y| year == Some(y));
        let mut doubt = false;
        match (year, wanted.year) {
            (Some(y), Some(own)) if !own_year => {
                // A year beside the title's own: of its first showing, or a year off.
                let close =
                    (own - y).abs() <= 1 || listed.is_some_and(|(k, _)| k.years.contains(&y));
                let taken = others
                    .is_some_and(|(k, list)| list.iter().any(|o| o.year == Some(y) && k.near(o)));
                if listed.is_none() || !close || taken {
                    return mismatch(identity, "other_year", "Different release year");
                }
                doubt = others.is_none();
            }
            (Some(y), Some(_)) => {
                doubt = match (listed, others) {
                    (None, _) => false,
                    (Some(_), None) => key != title_key(bare_title(&wanted.title).0),
                    (_, Some((k, list))) => list.iter().any(|o| o.year == Some(y) && k.near(o)),
                };
            }
            // Episodes seldom carry their show's year: what else has the name decides.
            (None, own) if wanted.episode.is_some() && listed.is_some() => {
                doubt = others.is_none_or(|(k, list)| list.iter().any(|o| k.doubtful(own, o)));
            }
            // A namesake the catalog does not hold may fit a name without its year.
            _ => ambiguous(
                &mut identity,
                "unconfirmed_year",
                "Release year unconfirmed",
            ),
        }
        if doubt && others.is_none() {
            identity.asks = listed.map(|(_, n)| n.title.clone());
        }
        let twice = !wanted.namesake_years.is_empty()
            && (year.is_none()
                || wanted.year.is_none()
                || wanted
                    .namesake_years
                    .iter()
                    .any(|y| y.is_none() || *y == year));
        if doubt || twice {
            ambiguous(&mut identity, "another_title", "Another title could fit");
            // The title is doubted before its year.
            identity.reasons.rotate_right(1);
        }
    }
    if let Some((season, episode)) = wanted.episode {
        if parsed.last_season.is_some() {
            return mismatch(identity, "several_seasons", "Several seasons");
        }
        match EpisodeCoverage::compare(
            season,
            Some(episode),
            identity.season,
            &identity.episodes,
            identity.pack,
        ) {
            EpisodeCoverage::Matches => {}
            EpisodeCoverage::Different => {
                return mismatch(identity, "other_episode", "Other episode");
            }
            EpisodeCoverage::IncludesOtherEpisodes => {
                let Some(season) = &wanted.season else {
                    return mismatch(identity, "episode_bundle", "Includes other episodes");
                };
                let mut covers = identity.episodes.clone();
                if identity.pack {
                    covers = season.episodes.keys().copied().collect();
                }
                covers.sort_unstable();
                covers.dedup();
                if covers.iter().any(|n| !season.episodes.contains_key(n)) {
                    return mismatch(identity, "unlisted_episode", "Episode not listed");
                }
                identity.covers = covers;
            }
            EpisodeCoverage::Unconfirmed => {
                ambiguous(&mut identity, "unconfirmed_episode", "Episode unconfirmed");
            }
        }
    } else {
        if matches!(parsed.kind, MediaKind::Episode | MediaKind::SeasonPack) {
            return mismatch(identity, "tv_release", "TV release");
        }
        let named = cuts_named(editions, &identity.edition);
        if named.len() > 1 {
            ambiguous(&mut identity, "edition_ambiguous", "Edition ambiguous");
        } else if !cuts.is_empty() && !cuts.contains(&identity.edition.key) {
            if identity.edition.also.iter().any(|k| cuts.contains(k)) {
                ambiguous(&mut identity, "edition_ambiguous", "Edition ambiguous");
            } else {
                return mismatch(identity, "other_edition", "Different edition");
            }
        }
    }
    identity.label = identity_label(&identity);
    identity
}

/// The match in words, or the first reason against it.
fn identity_label(identity: &Identity) -> String {
    match (identity.reasons.first(), identity.by) {
        (Some(r), _) => r.label.clone(),
        (None, MatchedBy::Id) => "Matched by provider ID".to_string(),
        (None, MatchedBy::Name) => "Matched by release name".to_string(),
    }
}

/// One part of a score: a rule of the profile that matched, or a rule with points against the
/// release that an unknown fact leaves undecided and that is not passed.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Part {
    /// The rule: `Picture: Dolby Vision`, `Release groups: Remux, tier 1`.
    pub label: String,
    pub points: i32,
    /// Why the rule exists.
    pub why: String,
    /// What in the release made it match.
    pub evidence: String,
    /// The points count in the score. False: the rule read a fact nobody stated.
    pub counted: bool,
    /// The facts it read that nobody stated.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub unknown: Vec<Fact>,
}

/// A rule with points against a release, left undecided by unknown facts.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Undecided {
    pub label: String,
    pub why: String,
    pub points: i32,
    pub facts: Vec<Fact>,
    /// A rule of the size range: never passed by a release whose size is unknown.
    pub size: bool,
}

/// A release scored in a profile with what is unknown kept apart.
#[derive(Debug, Clone, PartialEq)]
pub struct Scored {
    /// The verdict, without the points an unknown fact earned.
    pub verdict: Verdict,
    /// Every rule that matched, counted or not.
    pub parts: Vec<Part>,
    /// The rules with points against the release that unknown facts leave undecided.
    pub undecided: Vec<Undecided>,
}

impl Scored {
    /// Profile checks shared by the draft preview and the acquisition decision.
    /// A missing size cannot clear a size rule. Other missing facts can stop
    /// eligibility when their penalties together would cross the minimum.
    pub fn profile_issues(
        &self,
        lane: &Lane,
        parsed: &ParsedRelease,
        parts: &mut Vec<Part>,
    ) -> Vec<Reason> {
        let mut issues = profile_reasons(lane, parsed, &self.verdict);
        let under = self.floor() < lane.min_score;
        not_passed(
            Kind::Profile,
            self.undecided.iter().filter(|u| under || u.size),
            &mut issues,
            parts,
        );
        issues
    }

    /// The score with every undecided rule against the release held: the least it may be worth.
    pub fn floor(&self) -> i32 {
        self.undecided.iter().fold(self.verdict.score, |score, u| {
            score.saturating_add(u.points)
        })
    }
}

/// Score a release in a profile: [`crate::policy::evaluate`], then the points a rule earned on
/// an unknown fact taken out, and the rules with points against it read for the facts nobody
/// stated.
pub fn score(policy: &Policy, lane: &Lane, r: &ParsedRelease, ctx: &EvalContext) -> Scored {
    let mut verdict = evaluate(policy, lane, r, ctx);
    let rule = |id: &str| policy.traits.iter().find(|t| t.id == id);
    let mut parts = Vec::new();
    let mut kept = Vec::new();
    for item in std::mem::take(&mut verdict.trace) {
        let truth = rule(&item.trait_id).map_or(Truth::Yes, |t| t.when.truth(r, ctx));
        let counted = item.points <= 0 || !truth.is_unknown();
        parts.push(Part {
            label: item.label.clone(),
            points: item.points,
            why: item.why.clone(),
            evidence: item.evidence.clone(),
            counted,
            unknown: truth.facts().to_vec(),
        });
        if counted {
            kept.push(item);
        }
    }
    verdict.trace = kept;
    verdict.score = verdict.trace.iter().map(|t| t.points).sum();
    let mut undecided = Vec::new();
    for t in &policy.traits {
        let Some(points) = lane.points_of(&t.id, ctx) else {
            continue;
        };
        if points >= 0 || verdict.trace.iter().any(|x| x.trait_id == t.id) {
            continue;
        }
        if let Truth::Unknown(facts) = t.when.truth(r, ctx) {
            undecided.push(Undecided {
                label: t.label.clone(),
                why: t.why.clone(),
                points,
                facts,
                size: t.category == "size",
            });
        }
    }
    Scored {
        verdict,
        parts,
        undecided,
    }
}

/// One release as the decision reads it.
#[derive(Debug, Clone, PartialEq)]
pub struct Candidate {
    pub offer: Offer,
    pub parsed: ParsedRelease,
    pub ctx: EvalContext,
    pub identity: Identity,
    /// The profile it was scored in. `None`: not scored (another title, episode or cut).
    pub lane: Option<String>,
    pub quality: Option<String>,
    /// Its step on the profile's ladder, 0 best.
    pub rank: Option<usize>,
    pub score: Option<i32>,
    /// The score with every undecided rule against the release held: the least it may be
    /// worth ([`Scored::floor`]). The order of preference reads it.
    pub floor: Option<i32>,
    pub parts: Vec<Part>,
    /// Every reason it is not taken: identity, profile, source and current file.
    pub reasons: Vec<Reason>,
    /// What taking it would do to the current file: `No file held`, `Better quality`.
    pub outcome: Option<Reason>,
    /// The episodes a grab of it is for: the one searched for, and of a release of several those
    /// it fills or betters; every one it brings while it is not taken. None: a movie.
    pub episodes: Vec<i32>,
    /// Taken by the profile, from a matched identity, over the current file.
    pub accepted: bool,
    /// The policy and the files it was judged against.
    pub basis: Basis,
}

/// The reasons that doubt only the title, which a provider ID settles.
const TITLE_DOUBTS: [&str; 2] = ["another_title", "unconfirmed_year"];

impl Candidate {
    /// Only an ambiguous identity stands in its way: a person may choose it, and the
    /// automatic search holds rather than pass it for a lesser release.
    pub fn contends(&self) -> bool {
        self.identity.status == Status::Ambiguous
            && self.reasons.iter().all(|r| r.kind == Kind::Identity)
    }

    /// An episode that only its title is doubted for: it does not hold the search back from a
    /// release whose title is told.
    fn only_title_doubted(&self) -> bool {
        self.identity.season.is_some()
            && self
                .identity
                .reasons
                .iter()
                .all(|r| TITLE_DOUBTS.contains(&r.code.as_str()))
    }

    /// The title confirmed by a provider ID another source gave for the same release name.
    fn confirm_title(&mut self) {
        let doubt =
            |r: &Reason| r.kind == Kind::Identity && TITLE_DOUBTS.contains(&r.code.as_str());
        self.identity.by = MatchedBy::Id;
        self.identity.asks = None;
        self.identity.reasons.retain(|r| !doubt(r));
        self.reasons.retain(|r| !doubt(r));
        self.restate();
    }

    /// The title put in doubt by a provider ID another source gave for the same release name.
    fn doubt_title(&mut self) {
        if self
            .identity
            .reasons
            .iter()
            .any(|r| r.code == "another_title")
        {
            return;
        }
        let r = Reason::new(Kind::Identity, "another_title", "Another title could fit");
        self.identity.reasons.insert(0, r.clone());
        self.reasons.insert(0, r);
        self.restate();
    }

    fn restate(&mut self) {
        self.identity.status = if self.identity.reasons.is_empty() {
            Status::Matched
        } else {
            Status::Ambiguous
        };
        self.identity.label = identity_label(&self.identity);
        self.accepted = self.identity.status == Status::Matched && self.reasons.is_empty();
    }
}

/// One release name offered by several sources is one release, and its title is settled once:
/// a provider ID one source gives, and none contradicts, confirms the copies the other sources
/// matched only by name; provider IDs that contradict the title leave those copies open to
/// another title.
pub fn settle<'a>(candidates: impl IntoIterator<Item = &'a mut Candidate>) {
    let mut all: Vec<&mut Candidate> = candidates.into_iter().collect();
    // For each name: an ID agrees, an ID contradicts.
    let mut names: BTreeMap<String, (bool, bool)> = BTreeMap::new();
    for c in &all {
        let conflict = c
            .identity
            .reasons
            .iter()
            .any(|r| r.code == "other_title_id");
        let seen = names.entry(c.offer.name.to_lowercase()).or_default();
        seen.0 |= c.identity.by == MatchedBy::Id && !conflict;
        seen.1 |= conflict;
    }
    for c in &mut all {
        if c.identity.by != MatchedBy::Name || c.identity.status == Status::Mismatch {
            continue;
        }
        match names.get(&c.offer.name.to_lowercase()) {
            Some((_, true)) => c.doubt_title(),
            Some((true, false)) => c.confirm_title(),
            _ => {}
        }
    }
}

/// The outcome of a comparison with the current file, by code and label.
const OUTCOMES: [(&str, &str); 9] = [
    ("no_file", "No file held"),
    ("edition_not_held", "Edition not held"),
    ("better_quality", "Better quality"),
    ("better_score", "Better score"),
    ("held_outside", "Current file outside quality profile"),
    ("protected", "Protected"),
    ("lower_quality", "Lower quality"),
    ("cutoff_met", "Cutoff met"),
    ("not_better", "Not an upgrade"),
];

fn outcome(code: &str) -> &'static str {
    OUTCOMES
        .iter()
        .find(|(c, _)| *c == code)
        .map_or("Not an upgrade", |(_, label)| *label)
}

/// Whether a current file from outside the lane is of a quality below all it takes.
fn below(lane: &Lane, held: &Verdict) -> bool {
    held.quality
        .as_deref()
        .and_then(release::Quality::from_label)
        .is_some_and(|q| lane.improves_on(q))
}

/// The comparison with the current file as a reason: taken (`no_file`, `better_quality`) or not.
fn compared(d: &Decision, lane: &Lane, other_cuts_held: bool) -> (Reason, bool) {
    let c_rank = d.candidate.rank;
    let h_rank = d.held.as_ref().and_then(|h| h.rank);
    let code = if d.blocked_by.is_some() {
        "protected"
    } else {
        match d.action {
            Action::Grab if other_cuts_held => "edition_not_held",
            Action::Grab => "no_file",
            Action::Upgrade => match (h_rank, c_rank) {
                (None, _) if d.held.as_ref().is_some_and(|h| below(lane, h)) => "better_quality",
                (None, _) => "held_outside",
                (Some(h), Some(c)) if c < h => "better_quality",
                _ => "better_score",
            },
            Action::Hold => match (h_rank, c_rank) {
                (Some(h), Some(c)) if c > h => "lower_quality",
                (Some(h), Some(c)) if c < h => "cutoff_met",
                _ if d
                    .held
                    .as_ref()
                    .is_some_and(|h| h.score >= lane.cutoff_score) =>
                {
                    "cutoff_met"
                }
                _ => "not_better",
            },
        }
    };
    let taken = matches!(
        code,
        "no_file" | "edition_not_held" | "better_quality" | "better_score" | "held_outside"
    );
    let mut reason = Reason::new(Kind::Current, code, outcome(code));
    if let Some(sentence) = d.reasons.first() {
        reason = reason.with(sentence.clone());
    }
    (reason, taken)
}

/// The labels of the reasons the profile gives.
fn profile_reasons(lane: &Lane, parsed: &ParsedRelease, v: &Verdict) -> Vec<Reason> {
    let mut reasons = Vec::new();
    if v.rank.is_none() {
        reasons.push(if parsed.source.is_some_and(|s| s.is_prerelease()) {
            Reason::new(Kind::Profile, "prerelease", "Pre-release")
        } else if let Some(q) = &v.quality {
            Reason::new(Kind::Profile, "not_in_profile", "Not in quality profile").with(q.clone())
        } else {
            Reason::new(Kind::Profile, "unknown_quality", "Quality unknown")
        });
    }
    if v.score < lane.min_score {
        reasons.push(
            Reason::new(Kind::Profile, "below_minimum", "Below minimum score")
                .with(format!("{} against {}", v.score, lane.min_score)),
        );
    }
    reasons
}

/// Undecided rules not passed: a reason each (`Audio codec unknown`, the rule in the detail)
/// and a part each, its points not counted.
fn not_passed<'a>(
    kind: Kind,
    rules: impl IntoIterator<Item = &'a Undecided>,
    reasons: &mut Vec<Reason>,
    parts: &mut Vec<Part>,
) {
    for u in rules {
        let fact = u.facts.first().copied().unwrap_or(Fact::Source);
        reasons.push(Reason::new(kind, fact.code(), fact.unknown()).with(u.label.clone()));
        parts.push(Part {
            label: u.label.clone(),
            points: u.points,
            why: u.why.clone(),
            evidence: String::new(),
            counted: false,
            unknown: u.facts.clone(),
        });
    }
}

/// The file a release competes with: of its own cut for a movie, the one that holds the episode
/// for a show; the best of them when there are several. A held file is scored as the Connected
/// decision scores it ([`evaluate`]): what its name does not state is not held against it.
fn against<'a>(
    policy: &Policy,
    lane: &Lane,
    files: &'a [HeldFile],
    identity: &Identity,
    episode: bool,
) -> Option<(&'a HeldFile, Verdict)> {
    files
        .iter()
        .filter(|f| episode || f.edition.key == identity.edition.key)
        .map(|f| (f, evaluate(policy, lane, &f.parsed, &f.ctx)))
        .min_by(|(_, a), (_, b)| {
            let rank = |v: &Verdict| v.rank.unwrap_or(usize::MAX);
            rank(a).cmp(&rank(b)).then_with(|| b.score.cmp(&a.score))
        })
}

/// One offered release judged: its identity, its score in the profile, every reason it is not
/// taken, and what taking it would do to the current file.
pub fn assess(judge: &Judge<'_>, offer: &Offer) -> Candidate {
    let parsed = release::parse(&offer.name);
    assess_parsed(judge, offer, parsed)
}

/// [`assess`] on a name already parsed.
fn assess_parsed(judge: &Judge<'_>, offer: &Offer, parsed: ParsedRelease) -> Candidate {
    assess_in(judge, offer, parsed, None)
}

/// [`assess`] of a file on disk, its name already parsed: what a probe of the file read stands
/// where the name is silent, as it does for a held file. Native import judges each file of a
/// download with it.
pub fn assess_file(
    judge: &Judge<'_>,
    offer: &Offer,
    parsed: ParsedRelease,
    media: Option<MediaInfo>,
) -> Candidate {
    assess_in(judge, offer, parsed, media)
}

fn assess_in(
    judge: &Judge<'_>,
    offer: &Offer,
    parsed: ParsedRelease,
    media: Option<MediaInfo>,
) -> Candidate {
    let Judge {
        wanted,
        policy,
        policy_hash,
        lane,
        editions,
        holding,
    } = *judge;
    let cuts = wanted_cuts(wanted, holding, editions);
    let identity = identify(wanted, offer, &parsed, editions, &cuts);
    let episodes = match wanted.episode {
        Some((_, n)) if identity.covers.is_empty() => vec![n],
        _ => identity.covers.clone(),
    };
    let ctx = EvalContext {
        // A release of several episodes is judged by the size of one.
        size_bytes: offer
            .size
            .map(|n| n / u64::try_from(episodes.len().max(1)).unwrap_or(1)),
        title_tags: wanted.tags.clone(),
        original_language: wanted.language.clone(),
        indexer_flags: offer.flags.clone(),
        media,
        ..EvalContext::default()
    };
    let mut c = Candidate {
        offer: offer.clone(),
        quality: parsed.quality().map(|q| q.label()),
        reasons: identity.reasons.clone(),
        parsed,
        ctx,
        identity,
        lane: None,
        rank: None,
        score: None,
        floor: None,
        parts: Vec::new(),
        outcome: None,
        episodes,
        accepted: false,
        basis: Basis {
            policy: policy_hash.to_string(),
            held: holding.fingerprint(),
        },
    };
    if c.identity.status == Status::Mismatch {
        return c;
    }
    let scored = score(policy, lane, &c.parsed, &c.ctx);
    let floor = scored.floor();
    c.parts.clone_from(&scored.parts);
    let mut refused = scored.profile_issues(lane, &c.parsed, &mut c.parts);
    if offer.minimum_seeders > 0 {
        match offer.seeders {
            Some(n) if n < offer.minimum_seeders => refused.push(
                Reason::new(Kind::Source, "below_seeders", "Below minimum seeders")
                    .with(format!("{n} of {}", offer.minimum_seeders)),
            ),
            None => refused.push(Reason::new(
                Kind::Source,
                "unknown_seeders",
                "Seeder count unknown",
            )),
            Some(_) => {}
        }
    }
    c.lane = Some(lane.id.clone());
    c.rank = scored.verdict.rank;
    c.score = Some(scored.verdict.score);
    c.floor = Some(floor);
    if refused.is_empty() {
        let files: &[HeldFile] = match holding {
            Holding::Files(files) => files,
            _ => &[],
        };
        if !matches!(holding, Holding::Unread) {
            match versus(policy, lane, files, &c, wanted.episode.is_some(), &scored) {
                Versus::Taken(reason) => c.outcome = Some(reason),
                Versus::Doubtful => {
                    not_passed(Kind::Current, &scored.undecided, &mut refused, &mut c.parts);
                }
                Versus::Refused(reason) => refused.push(reason),
            }
        }
    }
    if refused.is_empty() && !c.identity.covers.is_empty() {
        match several(judge, &c, &scored) {
            Ok(episodes) => c.episodes = episodes,
            Err(reason) => {
                c.outcome = None;
                refused.push(reason);
            }
        }
    }
    c.reasons.extend(refused);
    c.accepted = c.identity.status == Status::Matched && c.reasons.is_empty();
    c
}

/// A release against the files held for one movie or episode.
enum Versus {
    Taken(Reason),
    /// Better by its score alone, without the margin once every undecided rule is held against it.
    Doubtful,
    Refused(Reason),
}

fn versus(
    policy: &Policy,
    lane: &Lane,
    files: &[HeldFile],
    c: &Candidate,
    episode: bool,
    scored: &Scored,
) -> Versus {
    let held = against(policy, lane, files, &c.identity, episode);
    let margin = held
        .as_ref()
        .map(|(_, v)| v.score.saturating_add(lane.upgrade_step));
    let d = compare(
        policy,
        lane,
        held.as_ref().map(|(f, v)| (&f.parsed, &f.ctx, v.clone())),
        &c.parsed,
        &c.ctx,
        scored.verdict.clone(),
    );
    let (reason, taken) = compared(&d, lane, held.is_none() && !files.is_empty());
    if reason.code == "better_score" && margin.is_some_and(|m| scored.floor() < m) {
        Versus::Doubtful
    } else if taken {
        Versus::Taken(reason)
    } else {
        Versus::Refused(reason)
    }
}

/// The episodes a release of several fills or betters, the one searched for among them, or why it
/// is not taken: one of them has not aired, or more than half of them would be of no use.
fn several(judge: &Judge<'_>, c: &Candidate, scored: &Scored) -> Result<Vec<i32>, Reason> {
    let covers = &c.identity.covers;
    let (Some((_, asked)), Some(season)) = (judge.wanted.episode, &judge.wanted.season) else {
        return Ok(covers.clone());
    };
    if covers.iter().any(|n| !season.episodes[n].aired) {
        return Err(Reason::new(Kind::Current, "not_all_aired", "Not all aired"));
    }
    let used = |n: &i32| {
        let slot = &season.episodes[n];
        *n == asked
            || slot.wanted
                && match &slot.held {
                    Holding::Nothing => true,
                    Holding::Unread => false,
                    // No release takes the place of several files, or of one that holds others too.
                    Holding::Files(files) => {
                        season.better
                            && files.len() == 1
                            && files[0].parsed.episodes.len() <= 1
                            && matches!(
                                versus(judge.policy, judge.lane, files, c, true, scored),
                                Versus::Taken(_)
                            )
                    }
                }
    };
    let used: Vec<i32> = covers.iter().copied().filter(used).collect();
    if used.len() * 2 < covers.len() {
        return Err(
            Reason::new(Kind::Current, "few_episodes", "Few episodes wanted").with(format!(
                "{} of {}",
                used.len(),
                covers.len()
            )),
        );
    }
    Ok(used)
}

/// The order of preference: the releases that are taken, or that only an ambiguous identity
/// stops, first, by their step on the ladder, their score with every undecided rule against
/// them held (a release that may lose 60 points to what its name leaves open does not pass a
/// known one for them), the episodes they bring, the source's priority, the seeders; then the rest by that score. The
/// name and the source settle the rest, so the order never depends on the order the sources
/// answered in.
pub fn prefer(a: &Candidate, b: &Candidate) -> Ordering {
    let class = |c: &Candidate| u8::from(!(c.accepted || c.contends()));
    let rank = |c: &Candidate| c.rank.unwrap_or(usize::MAX);
    let score = |c: &Candidate| c.floor.or(c.score).map_or(i64::MIN, i64::from);
    let first = class(a).cmp(&class(b));
    let by_profile = if class(a) == 0 && class(b) == 0 {
        rank(a).cmp(&rank(b)).then_with(|| score(b).cmp(&score(a)))
    } else {
        score(b).cmp(&score(a))
    };
    first
        .then(by_profile)
        .then_with(|| b.episodes.len().cmp(&a.episodes.len()))
        .then_with(|| a.offer.priority.cmp(&b.offer.priority))
        .then_with(|| b.offer.seeders.cmp(&a.offer.seeders))
        .then_with(|| a.offer.name.cmp(&b.offer.name))
        .then_with(|| a.offer.source.cmp(&b.offer.source))
}

/// What the automatic search does with one search's candidates.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Choice {
    /// Take this candidate, for this reason (`No file held`, `Better quality`).
    Take { index: usize, reason: Reason },
    /// Take nothing. `index`: the candidate that made it hold, where one did.
    Hold {
        reason: Reason,
        index: Option<usize>,
    },
}

fn hold(code: &str, label: &str, index: Option<usize>) -> Choice {
    Choice::Hold {
        reason: Reason::new(Kind::Current, code, label),
        index,
    }
}

/// The automatic decision on the candidates of one search: the release to take, or a hold with
/// its reason. `profile` is the library's quality profile now with its policy's hash (`None`:
/// unavailable), `holding` what the library holds now, `searched` the library revision the
/// candidates were assessed at and `current` the revision now. It holds, and never picks, when
/// the profile is unavailable or not the one the candidates were judged by (another profile, or
/// the same one edited), the library changed, the current file was not read or is not the one
/// the candidates were judged against, nothing is taken, or the best release is ambiguous (the
/// episode, the cut, a title another record could fit).
pub fn choose(
    candidates: &[Candidate],
    profile: Option<Profile<'_>>,
    holding: &Holding,
    searched: i64,
    current: i64,
) -> Choice {
    let Some(Profile { lane, policy }) = profile else {
        return hold("profile_unavailable", "Quality profile unavailable", None);
    };
    if candidates
        .iter()
        .any(|c| c.lane.as_deref().is_some_and(|l| l != lane.id) || c.basis.policy != policy)
    {
        return hold("profile_changed", "Quality profile changed", None);
    }
    if searched != current {
        return hold("library_changed", "Library changed", None);
    }
    if matches!(holding, Holding::Unread) {
        return hold("current_unknown", "Current file unknown", None);
    }
    let held = holding.fingerprint();
    if candidates.iter().any(|c| c.basis.held != held) {
        return hold("current_changed", "Current file changed", None);
    }
    let mut order: Vec<usize> = (0..candidates.len()).collect();
    order.sort_by(|a, b| prefer(&candidates[*a], &candidates[*b]));
    let told = candidates.iter().any(|c| c.accepted);
    let best = order.into_iter().find(|i| {
        let c = &candidates[*i];
        c.accepted || (c.contends() && !(told && c.only_title_doubted()))
    });
    match best {
        Some(i) if candidates[i].accepted => Choice::Take {
            index: i,
            reason: candidates[i]
                .outcome
                .clone()
                .unwrap_or_else(|| Reason::new(Kind::Current, "no_file", outcome("no_file"))),
        },
        Some(i) => {
            let why = candidates[i].identity.reasons.first();
            Choice::Hold {
                reason: why.cloned().unwrap_or_else(|| {
                    Reason::new(Kind::Identity, "ambiguous", "Identity unconfirmed")
                }),
                index: Some(i),
            }
        }
        None if candidates.is_empty() => hold("no_releases", "No releases", None),
        None => {
            let reasons = || candidates.iter().flat_map(|c| &c.reasons);
            if let Some(protected) = reasons().find(|r| r.code == "protected") {
                Choice::Hold {
                    reason: protected.clone(),
                    index: None,
                }
            } else if reasons().any(|r| r.code == "cutoff_met") {
                hold("cutoff_met", "Cutoff met", None)
            } else {
                hold("none_accepted", "No accepted release", None)
            }
        }
    }
}

#[cfg(test)]
mod tests;
