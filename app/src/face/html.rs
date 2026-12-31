//! The pages of Singularr Requests, drawn on the server as plain HTML: no script, forms and
//! links only, so the pages work on any phone and the content security policy can forbid
//! every script. Every value that comes from outside goes through [`esc`].

use crate::engines::seerr::{POSTER_SIZE, image_url};
use crate::metadata::record::RatingSource;
use crate::metadata::tmdb::TmdbTitle;
use crate::requests::model::{FaceMyRequest, FaceRules, FaceSession};
use crate::requests::rules::seasons_text;
use std::sync::LazyLock;

pub(super) mod devices;
pub(super) mod letters;
mod placeholder;

/// Text for an HTML text node or a quoted attribute.
pub fn esc(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for c in text.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&#39;"),
            c => out.push(c),
        }
    }
    out
}

/// The stylesheet: the face's tokens (`tokens.css`), then its own rules.
pub static STYLESHEET: LazyLock<String> = LazyLock::new(|| {
    format!(
        "{}\n{}",
        include_str!("tokens.css"),
        include_str!("requests.css")
    )
});

/// Where the page is, for the navigation.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Here {
    Discover,
    Search,
    Title,
    MyRequests,
    Other,
}

/// What every signed-in page carries.
pub struct Shell<'a> {
    pub quality: crate::requests::targets::QualityOptions,
    pub person: &'a FaceSession,
    /// The owner face, linked for the owner only.
    pub owner_url: Option<&'a str>,
    pub here: Here,
    pub poster_sources: Option<Vec<&'static str>>,
}

impl Shell<'_> {
    fn format_link(&self) -> &'static str {
        if self.quality.selected {
            "?format=4k"
        } else {
            ""
        }
    }
    fn quality_field(&self) -> String {
        self.quality
            .four_k
            .filter(|_| self.quality.selected)
            .map(|n| format!(r#"<input type="hidden" name="request4k" value="{n}">"#))
            .unwrap_or_default()
    }
    fn quality_picker(&self, href: &str) -> String {
        if self.quality.four_k.is_none() {
            return String::new();
        }
        let (current, other, url) = if self.quality.selected {
            ("4K", "HD", href.to_string())
        } else {
            ("HD", "4K", format!("{href}?format=4k"))
        };
        format!(
            r#"<nav class="rq-quality" aria-label="Request quality"><span>Quality</span><strong aria-current="page">{current}</strong><a href="{url}">Switch to {other}</a></nav>"#
        )
    }
}

/// The words of a title's state. A title with no state is not here.
pub fn state_label(state: &str) -> &'static str {
    match state {
        "available" => "Available",
        "partial" => "Partially available",
        "inPlex" => "In Plex",
        "recorded" => "Recorded",
        "processing" => "Processing",
        "requested" => "Requested",
        _ => "",
    }
}

fn state_badge(state: Option<&str>) -> String {
    match state.map(|s| (s, state_label(s))) {
        Some((s, label)) if !label.is_empty() => {
            format!(
                r#" <span class="rq-state" data-state="{}">{label}</span>"#,
                esc(s)
            )
        }
        _ => String::new(),
    }
}

fn document(title: &str, nav: &str, main: &str, signin: bool) -> String {
    let (class, theme, picture, end_picture) = if signin {
        (
            r#" class="rq-signin""#,
            r##"<meta name="theme-color" media="(min-width: 1024px) and (prefers-color-scheme: light)" content="#f3eee7">
<meta name="theme-color" media="(min-width: 1024px)" content="#161311">"##,
            r#"<picture><source media="(min-width: 1024px) and (prefers-color-scheme: light)" srcset="/brand/requests-light.svg">"#,
            "</picture>",
        )
    } else {
        ("", "", "", "")
    };
    format!(
        r##"<!doctype html>
<html lang="en"{class}>
<head>
<meta charset="utf-8">
<meta name="viewport" content="width=device-width, initial-scale=1">
<meta name="robots" content="noindex, nofollow">
<meta name="referrer" content="same-origin">
<title>{} · Singularr Requests</title>
{theme}<meta name="theme-color" content="#0e0d15">
<link rel="icon" href="/brand/favicon.ico" sizes="48x48">
<link rel="icon" href="/brand/favicon.svg" type="image/svg+xml">
<link rel="apple-touch-icon" href="/brand/apple-touch-icon.png">
<link rel="manifest" href="/manifest.webmanifest" crossorigin="use-credentials">
<link rel="stylesheet" href="/assets/requests.css?v=devices-789">
</head>
<body>
<header class="rq-top"><a class="rq-brand" href="/">{picture}<img src="/brand/requests-dark.svg" alt="Singularr Requests" width="1232" height="178">{end_picture}</a>{nav}</header>
<main class="rq-main" id="main">
{main}
</main>
</body>
</html>
"##,
        esc(title)
    )
}

/// A signed-in page.
pub fn page(shell: &Shell<'_>, title: &str, main: &str) -> String {
    let link = |here: Here, href: &str, text: &str| {
        let current = if shell.here == here {
            r#" aria-current="page""#
        } else {
            ""
        };
        format!(r#"<a href="{href}"{current}>{text}</a>"#)
    };
    let owner = match (shell.person.is_owner, shell.owner_url) {
        (true, Some(url)) => format!(r#"<a href="{}">Singularr</a>"#, esc(url)),
        _ => String::new(),
    };
    let nav = format!(
        r#"<nav class="rq-nav" aria-label="Pages">{}{}{}{owner}<form method="post" action="/signout"><button class="rq-link-button" type="submit">Sign out</button></form></nav>"#,
        link(Here::Discover, "/", "Discover"),
        link(Here::Search, "/search", "Search"),
        link(Here::MyRequests, "/requests", "My requests"),
    );
    document(title, &nav, main, false)
}

/// A page for a person who is not signed in.
pub fn public_page(title: &str, main: &str) -> String {
    document(title, "", main, false)
}

fn signin_page(title: &str, main: &str) -> String {
    document(title, "", main, true)
}

/// The sign-in page.
pub fn signin(message: Option<&str>) -> String {
    let note = message
        .map(|m| format!(r#"<p class="rq-error" role="alert">{}</p>"#, esc(m)))
        .unwrap_or_default();
    signin_page(
        "Sign in",
        &format!(
            r#"<h1>Sign in</h1>
<p>Sign in with your Plex account to request movies and shows from this library.</p>
{note}
<form method="post" action="/signin"><button class="rq-button" type="submit">Sign in with Plex</button></form>
<p class="rq-facts">Plex confirms your identity and sends you back here. Singularr uses your Plex account ID to check access and find your requests.</p>"#
        ),
    )
}

/// Plex has verified this person. The owner can use their numeric account ID to admit them.
pub fn admission_required(plex_account_id: i64) -> String {
    signin_page(
        "Viewer access needed",
        &format!(
            r#"<h1>Viewer access needed</h1>
<p>Send your Plex account ID to the library owner so they can give you access to Requests.</p>
<p>Your Plex account ID <strong>{plex_account_id}</strong></p>
<form method="post" action="/signin"><button class="rq-button" type="submit">Sign in again</button></form>"#,
        ),
    )
}

/// The sign-in page with the share card a link preview shows. A shared address of the portal
/// leads anyone not signed in here, so this is the page a preview reads. `public_url` is the
/// portal's own origin: the card's address must be absolute.
pub fn signin_shared(public_url: &str) -> String {
    let card = format!(
        r#"<meta property="og:site_name" content="Singularr Requests">
<meta property="og:title" content="Singularr Requests">
<meta property="og:type" content="website">
<meta property="og:image" content="{0}/brand/share-card.png">
<meta property="og:image:width" content="1200">
<meta property="og:image:height" content="630">
<meta property="og:image:alt" content="Singularr Requests">
<meta name="twitter:card" content="summary_large_image">
</head>"#,
        esc(public_url.trim_end_matches('/'))
    );
    signin(None).replacen("</head>", &card, 1)
}

/// What a person just asked for, as the confirmation says it: "You requested Severance, season
/// 2". `None` without an intent to name.
fn request_scope(r: &FaceMyRequest) -> String {
    if let ([season], Some(episode)) = (r.seasons.as_slice(), r.episode_number) {
        format!(", S{season:02}E{episode:02}")
    } else if r.kind == "show" && !r.seasons.is_empty() {
        format!(", {}", seasons_text(&r.seasons))
    } else {
        String::new()
    }
}

pub fn requested(items: &[FaceMyRequest]) -> Option<String> {
    let r = items
        .iter()
        .filter(|r| r.source == "intent")
        .max_by_key(|r| (r.asked_at, r.id))?;
    let name = r
        .title
        .as_deref()
        .filter(|name| crate::core::safe_label(name))
        .unwrap_or("a title");
    let scope = request_scope(r);
    let quality = if r.is_4k { " in 4K" } else { "" };
    Some(format!("You requested {name}{scope}{quality}"))
}

/// While Plex has not confirmed the sign-in yet: the page asks again by itself.
pub fn waiting() -> String {
    signin_page(
        "Waiting for Plex",
        r#"<h1>Waiting for Plex</h1>
<p>Confirm the sign-in in the Plex window. This page checks again every few seconds.</p>
<p><a href="/signin/plex">Check now</a> or <a href="/signin">start again</a>.</p>"#,
    )
    .replacen(
        "<meta name=\"referrer\" content=\"same-origin\">",
        "<meta name=\"referrer\" content=\"same-origin\">\n<meta http-equiv=\"refresh\" content=\"3\">",
        1,
    )
}

/// One poster card, linked to its title page.
pub struct Card<'a> {
    pub kind: &'a str,
    pub tmdb_id: i64,
    pub title: &'a str,
    pub year: Option<i32>,
    pub poster_path: Option<&'a str>,
    pub poster_hash: Option<&'a str>,
    pub state: Option<&'a str>,
    pub ratings: &'a [RatingSource],
}

/// The address of a title page.
pub fn title_href(kind: &str, tmdb_id: i64) -> String {
    let segment = if kind == "show" { "show" } else { "movie" };
    format!("/{segment}/{tmdb_id}")
}

fn poster(path: Option<&str>, alt: &str, hash: Option<&str>) -> String {
    match image_url(path, POSTER_SIZE) {
        Some(url) => placeholder::under(
            format!(
                r#"<img class="rq-poster" src="{}" alt="{}" loading="lazy" width="342" height="513" referrerpolicy="no-referrer">"#,
                esc(&url),
                esc(alt)
            ),
            "rq-poster",
            hash,
        ),
        None => r#"<div class="rq-poster-none" aria-hidden="true"></div>"#.to_string(),
    }
}

// The wire keys stay stable for browser preferences. The labels are shared by the picker and cards.
pub const SOURCES: &[(&str, &str)] = &[
    ("rtCritics", "RT critics"),
    ("rtAudience", "RT audience"),
    ("imdb", "IMDb"),
    ("tmdb", "TMDB"),
    ("metacritic", "Metacritic"),
    ("trakt", "Trakt"),
    ("tvdb", "TheTVDB"),
];
const DEFAULT_SOURCES: &[&str] = &["rtCritics", "rtAudience", "imdb"];

fn rating_marks(
    facts: &[RatingSource],
    compact: bool,
    selection: Option<&[&str]>,
) -> (String, String) {
    let mut marks = Vec::new();
    let mut other_marks = Vec::new();
    let mut details = Vec::new();
    let mut fallback = None;
    let choices = selection.unwrap_or(DEFAULT_SOURCES);
    for &(id, label) in SOURCES {
        let scale = if matches!(id, "rtCritics" | "rtAudience" | "metacritic") {
            100
        } else {
            10
        };
        let Some(f) = facts.iter().find(|f| {
            f.source == id && f.scale == scale && (0.0..=f64::from(f.scale)).contains(&f.score)
        }) else {
            continue;
        };
        let value = if f.scale == 10 {
            format!("{:.1}/10", f.score)
        } else {
            let number = format!("{:.1}", f.score);
            let number = number.strip_suffix(".0").unwrap_or(&number);
            if matches!(id, "rtCritics" | "rtAudience") {
                format!("{number}%")
            } else {
                format!("{number}/100")
            }
        };
        let votes = f
            .votes
            .filter(|v| *v >= 0)
            .map(|v| format!(", {v} {}", if v == 1 { "vote" } else { "votes" }))
            .unwrap_or_default();
        if compact {
            let item = format!(
                r#"<span class="rq-rating" title="{label} {value}{votes}"><span class="rq-source" data-source="{id}">{label}</span> <b>{value}</b></span>"#
            );
            if choices.contains(&id) {
                marks.push(item);
            } else if fallback.is_none() {
                fallback = Some(item);
            }
            continue;
        }

        use singularr_sdk::model::RtClassification::*;
        let mark = match (id, f.classification) {
            ("rtCritics", Some(Rotten)) => "rt-rotten",
            ("rtCritics", Some(Fresh | CertifiedFresh)) => "rt-fresh",
            ("rtAudience", Some(Spilled)) => "rt-stale",
            ("rtAudience", Some(Upright)) => "rt-hot",
            ("rtCritics", _) if f.score < 60.0 => "rt-rotten",
            ("rtCritics", _) => "rt-fresh",
            ("rtAudience", _) if f.score < 60.0 => "rt-stale",
            ("rtAudience", _) => "rt-hot",
            (source, _) => source,
        };
        let strip_value = match id {
            "tmdb" => format!("{:.0}%", (100.0 * f.score / f64::from(f.scale)).round()),
            "imdb" => format!("{:.1}", f.score),
            _ => value.clone(),
        };
        let publisher = match id {
            "rtCritics" => "Rotten Tomatoes critics",
            "rtAudience" => "Rotten Tomatoes audience",
            _ => label,
        };
        let via = match f.via.as_str() {
            "seerr" => "Seerr",
            "plex" => "Plex",
            "radarr" => "Radarr",
            "sonarr" => "Sonarr",
            "tmdb" => "TMDB",
            _ => "",
        };
        let mut evidence = Vec::new();
        if !votes.is_empty() {
            evidence.push(votes.trim_start_matches(", ").to_string());
        }
        if !via.is_empty() {
            evidence.push(format!("Via {via}"));
        }
        if let Some(at) = f.observed_at {
            evidence.push(format!("Recorded {}", at.format("%d %b %Y")));
        }
        let description = [format!("{publisher} {value}"), evidence.join(", ")]
            .into_iter()
            .filter(|s| !s.is_empty())
            .collect::<Vec<_>>()
            .join(", ");
        let icon = if id == "metacritic" {
            r#"<small class="rq-rating-name" aria-hidden="true">MC</small>"#.to_string()
        } else {
            format!(
                r#"<svg class="rq-publisher-mark" data-publisher="{id}" aria-hidden="true" focusable="false"><use href="/brand/publisher-marks.svg?v=seerr-18a90b4#{mark}"></use></svg>"#
            )
        };
        let content = format!("{icon}<b>{strip_value}</b>");
        let url = f.publisher_url();
        let item = match &url {
            Some(u) => format!(
                r#"<a class="rq-rating" href="{}" aria-label="{description}" title="{description}" rel="noreferrer">{content}</a>"#,
                esc(u.as_str())
            ),
            None => format!(
                r#"<span class="rq-rating" role="img" aria-label="{description}" title="{description}">{content}</span>"#
            ),
        };
        if matches!(id, "rtCritics" | "rtAudience" | "imdb" | "tmdb") {
            marks.push(item);
        } else {
            other_marks.push(item);
        }
        let source = match url {
            Some(u) => format!(
                r#"<a href="{}" rel="noreferrer">{publisher}</a>"#,
                esc(u.as_str())
            ),
            None => publisher.into(),
        };
        details.push(format!(
            "<li><span>{source}</span> <b>{value}</b><small>{}</small></li>",
            evidence.join(" · ")
        ));
    }
    if !compact && !details.is_empty() {
        if marks.is_empty() {
            marks = other_marks;
        }
        return (
            format!(
                r#"<div class="media-ratings rq-ratings rq-ratings--strip">{}</div>"#,
                marks.join("")
            ),
            format!(
                r#"<details class="rq-rating-sources"><summary>Rating sources</summary><ul>{}</ul><a href="/brand/publisher-credits.txt">Publisher artwork credits</a></details>"#,
                details.join("")
            ),
        );
    }
    if marks.is_empty() && compact && selection.is_none() {
        marks.extend(fallback);
    }
    let badges = if marks.is_empty() {
        String::new()
    } else {
        format!(r#"<div class="rq-ratings">{}</div>"#, marks.join(""))
    };
    (badges, String::new())
}

fn poster_preferences(selection: Option<&[&str]>) -> String {
    let choices = selection.unwrap_or(DEFAULT_SOURCES);
    let fields: String = SOURCES.iter().map(|&(id,label)| {
        let checked = if choices.contains(&id) { " checked" } else { "" };
        format!(r#"<label><input type="checkbox" name="source" value="{id}"{checked}>{label}</label>"#)
    }).collect();
    format!(
        r#"<details class="rq-rating-prefs"><summary>Ratings on posters</summary><form method="post" action="/preferences/ratings"><fieldset><legend>Choose sources for this browser</legend>{fields}</fieldset><button class="rq-button" type="submit">Save choices</button></form></details>"#
    )
}

pub fn cards(items: &[Card<'_>], selection: Option<&[&str]>) -> String {
    if items.is_empty() {
        return r#"<p class="rq-facts">No titles</p>"#.to_string();
    }
    let mut out = String::from(r#"<ul class="rq-grid">"#);
    for c in items {
        let year = c
            .year
            .map(|y| format!(r#"<div class="rq-card-year">{y}</div>"#))
            .unwrap_or_default();
        let (ratings, _) = rating_marks(c.ratings, true, selection);
        out.push_str(&format!(
            r#"<li class="rq-card"><a href="{}">{}<div class="rq-card-title">{}{}</div>{year}{ratings}</a></li>"#,
            title_href(c.kind, c.tmdb_id),
            poster(c.poster_path, "", c.poster_hash),
            esc(c.title),
            state_badge(c.state)
        ));
    }
    out.push_str("</ul>");
    out
}

const SEARCH_SETUP: &str = r#"<p class="rq-note">Ask the library owner to connect TMDB to search for movies and shows. You can still open <a href="/requests">My requests</a>.</p>"#;

/// The signed-in landing page, including a fresh portal with no discovery lists yet.
pub fn discover(shell: &Shell<'_>, lists: &[(&str, Vec<Card<'_>>)], can_search: bool) -> String {
    let mut main = String::from("<h1>Discover</h1>");
    if can_search {
        if lists.iter().all(|(_, items)| items.is_empty()) {
            main.push_str("<p>Find a movie or show by its title to start a request.</p>");
        }
        main.push_str(r#"<form class="rq-search" method="get" action="/search" role="search"><input type="search" name="q" aria-label="Search movies and shows" placeholder="Search movies and shows"><button class="rq-button" type="submit">Search</button></form>"#);
    } else {
        main.push_str(SEARCH_SETUP);
    }
    main.push_str(REQUEST_GUIDANCE);
    if lists.iter().any(|(_, items)| !items.is_empty()) {
        main.push_str(&poster_preferences(shell.poster_sources.as_deref()));
    }
    for (label, items) in lists.iter().filter(|(_, items)| !items.is_empty()) {
        main.push_str(&format!(
            "<h2>{}</h2>{}",
            esc(label),
            cards(items, shell.poster_sources.as_deref())
        ));
    }
    page(shell, "Discover", &main)
}

pub fn search_setup(shell: &Shell<'_>) -> String {
    page(shell, "Search", &format!("<h1>Search</h1>{SEARCH_SETUP}"))
}

/// Search, with the words searched for and what TMDB found.
pub fn search(
    shell: &Shell<'_>,
    q: &str,
    results: Option<&[Card<'_>]>,
    error: Option<&str>,
) -> String {
    let mut main = format!(
        r#"<h1>Search</h1>
<form class="rq-search" method="get" action="/search" role="search"><input type="search" name="q" value="{}" aria-label="Search movies and shows" placeholder="Search movies and shows" autofocus><button class="rq-button" type="submit">Search</button></form>"#,
        esc(q)
    );
    if let Some(e) = error {
        main.push_str(&format!(
            r#"<p class="rq-error" role="alert">{}</p>"#,
            esc(e)
        ));
    }
    if let Some(results) = results {
        main.push_str(&cards(results, shell.poster_sources.as_deref()));
    }
    page(shell, "Search", &main)
}

/// Explain when the viewer's selection may go to the request service.
pub const REQUEST_GUIDANCE: &str = r#"<p class="rq-note">Request rules apply to movies, seasons and single episodes. Check My requests for the decision. If the owner enables delivery, movie and season requests can go to the request service in your name.</p>"#;

/// One season on a show's page, with its state.
pub struct SeasonRow<'a> {
    pub number: i32,
    /// The viewer's previous choice when the form needs confirmation.
    pub selected: Option<bool>,
    pub name: Option<&'a str>,
    pub episodes: i32,
    pub state: Option<&'a str>,
}

fn cast_section(members: &[crate::metadata::record::CastCredit]) -> String {
    if members.is_empty() {
        return String::new();
    }
    let group = |people: &[crate::metadata::record::CastCredit]| {
        let rows: String = people.iter().map(|p| {
            let image = image_url(p.photo.as_deref(), "w185").map(|url|
                format!(r#"<img class="rq-cast-img" src="{}" width="48" height="60" alt="" loading="lazy">"#,esc(&url))).unwrap_or_default();
            let role = if p.role.is_empty() { String::new() } else { format!("<small>{}</small>",esc(&p.role)) };
            format!(r#"<li>{image}<span><strong>{}</strong>{role}</span></li>"#,esc(&p.name))
        }).collect();
        format!(r#"<ul class="rq-cast">{rows}</ul>"#)
    };
    let (lead, more) = members.split_at(members.len().min(6));
    let rest = if more.is_empty() {
        String::new()
    } else {
        format!(
            r#"<details><summary>More cast ({})</summary>{}</details>"#,
            more.len(),
            group(more)
        )
    };
    format!(
        r#"<section class="rq-detail-section" id="cast"><h2>Cast</h2>{}{rest}</section>"#,
        group(lead)
    )
}

fn related_section(t: &TmdbTitle, selection: Option<&[&str]>) -> String {
    let mut seen = std::collections::HashSet::new();
    let key = (t.kind.as_str().to_string(), t.tmdb_id);
    seen.insert(key);
    let related: Vec<_> = t
        .details
        .recommended
        .iter()
        .chain(&t.details.similar)
        .filter_map(|r| {
            let (kind, id) = r.key()?;
            if id <= 0 || !matches!(kind.as_str(), "movie" | "show") || !seen.insert((kind, id)) {
                return None;
            }
            Some(Card {
                kind: &r.kind,
                tmdb_id: id,
                title: &r.title,
                year: r.year,
                poster_path: r.poster.as_deref(),
                poster_hash: t.details.artwork.poster(&r.kind, id, r.poster.as_deref()),
                state: r.state.as_deref(),
                ratings: &r.rating_sources,
            })
        })
        .take(12)
        .collect();
    if related.is_empty() {
        String::new()
    } else {
        format!(
            r#"<section class="rq-detail-section" id="related"><h2>Related titles</h2>{}</section>"#,
            cards(&related, selection)
        )
    }
}

/// A title page: overview, state, and the Request button (with the season picker and the
/// season gate's statement for a show).
pub fn title(
    shell: &Shell<'_>,
    t: &TmdbTitle,
    ratings: &[RatingSource],
    state: Option<&str>,
    seasons: &[SeasonRow<'_>],
    rules: Option<&FaceRules>,
    message: Option<&str>,
) -> String {
    let is_show = matches!(t.kind, crate::catalog::model::TitleKind::Show);
    let kind = if is_show { "show" } else { "movie" };
    let year = t.year.map(|year| format!(" · {year}")).unwrap_or_default();
    let overview = t
        .overview
        .as_deref()
        .map(|o| format!("<p>{}</p>", esc(o)))
        .unwrap_or_default();
    let note = message
        .map(|m| format!(r#"<p class="rq-note" role="status">{}</p>"#, esc(m)))
        .unwrap_or_default();
    let picker = shell.quality_picker(&title_href(kind, t.tmdb_id));
    let hidden = shell.quality_field();
    let quality = shell.format_link();
    let scope = if shell.quality.selected { " in 4K" } else { "" };
    let whole = !shell.quality.selected || shell.quality.whole;
    let action = format!("{}/request", title_href(kind, t.tmdb_id));
    let request = if is_show {
        let open: Vec<&SeasonRow<'_>> = seasons
            .iter()
            .filter(|s| s.number > 0 && matches!(s.state, None | Some("partial")))
            .collect();
        let rows: String = seasons
            .iter()
            .map(|s| {
                let browse = if matches!(s.state, None | Some("partial")) { "Choose an episode" } else { "View episodes" };
                let name = s.name.map(str::to_owned).unwrap_or_else(|| {
                    if s.number == 0 { "Specials".into() } else { format!("Season {}", s.number) }
                });
                let episodes = if s.episodes > 0 {
                    format!(r#" <span class="rq-card-year">{} episodes</span>"#, s.episodes)
                } else {
                    String::new()
                };
                if s.number == 0 {
                    return format!(r#"<div class="rq-season-row"><span class="rq-season"><span class="rq-season-name">{}{episodes}</span></span><a href="{}/season/0{quality}" aria-label="Choose an episode in Specials">Choose a special</a></div>"#, esc(&name), title_href("show", t.tmdb_id));
                }
                let input = if whole && matches!(s.state, None | Some("partial")) {
                    let checked = if s.selected.unwrap_or(open.len() == 1) { " checked" } else { "" };
                    format!(r#"<input type="checkbox" name="seasons" value="{}" id="season-{}"{checked}>"#, s.number, s.number)
                } else {
                    format!(r#"<input type="checkbox" disabled id="season-{}">"#, s.number)
                };
                format!(
                    r#"<div class="rq-season-row"><label class="rq-season" for="season-{}">{input}<span class="rq-season-name">{}{episodes}</span>{}</label><a href="{}/season/{}{quality}" aria-label="{browse} in season {}">{browse}</a></div>"#,
                    s.number,
                    esc(&name),
                    state_badge(s.state), title_href("show", t.tmdb_id), s.number, s.number
                )
            })
            .collect();
        let gate = match (shell.person.is_owner, rules) {
            _ if shell.person.seerr_user_id.is_none() => {
                "Your request limits apply. Check My requests for the seasons kept.".to_string()
            }
            (true, _) => "No season limit".to_string(),
            (false, Some(r)) if r.gated_sites.is_empty() => "No season limit".to_string(),
            (false, Some(r)) => format!("Season limit: {} per show", r.max_seasons),
            (false, None) => "Season limit applies".to_string(),
        };
        if seasons.is_empty() {
            r#"<p class="rq-facts">No seasons listed</p>"#.to_string()
        } else if !whole {
            format!(
                r#"<p class="rq-facts">Choose a single episode for 4K.</p><div class="rq-seasons">{rows}</div>"#
            )
        } else if open.is_empty() && seasons.iter().any(|s| s.number == 0) {
            format!(r#"<div class="rq-seasons">{rows}</div>"#)
        } else if open.is_empty() {
            format!(
                r#"<div class="rq-seasons">{rows}</div><p class="rq-facts">All seasons available or requested</p>"#
            )
        } else {
            // The button names the action and its scope: the one season open, or the ones picked.
            let button = if open.len() == 1 {
                "Request this season"
            } else {
                "Request selected seasons"
            };
            format!(
                r#"<form method="post" action="{action}">{hidden}<fieldset class="rq-seasons"><legend>Choose seasons to request</legend>{rows}</fieldset><p class="rq-facts">{}</p><button class="rq-button" type="submit">{button}{scope}</button></form>"#,
                esc(&gate)
            )
        }
    } else {
        match state {
            Some(s) if !state_label(s).is_empty() => format!(
                r#"<p><button class="rq-button" type="button" disabled>{}</button></p>"#,
                state_label(s)
            ),
            _ => {
                let choice = if shell.person.seerr_user_id.is_none() {
                    r#"<details class="rq-edition"><summary>Prefer a specific edition?</summary>
                    <label>Movie edition <select name="preference"><option value="">Any edition</option><option>Director's cut</option><option>Extended</option><option>Theatrical</option><option>Unrated</option></select></label>
                    <p class="rq-facts">A preference pauses automatic approval. The owner chooses the final edition.</p></details>"#
                } else {
                    ""
                };
                format!(
                    r#"<form method="post" action="{action}">{hidden}{choice}<button class="rq-button" type="submit">Request this movie{scope}</button></form>"#
                )
            }
        }
    };
    let (rating_strip, rating_sources) = rating_marks(ratings, false, None);
    let art = image_url(t.poster_path.as_deref(), POSTER_SIZE)
        .map(|url| {
            format!(
                r#"<img class="rq-title-poster" width="342" height="513" src="{}" alt="">"#,
                esc(&url)
            )
        })
        .unwrap_or_default();
    let backdrop = image_url(t.backdrop_path.as_deref(), "w780")
        .map(|url| {
            format!(
                r#"<img class="rq-title-backdrop" src="{}" alt="">"#,
                esc(&url)
            )
        })
        .unwrap_or_default();
    let art = if art.is_empty() {
        art
    } else {
        placeholder::under(
            art,
            "rq-title-poster",
            t.details
                .artwork
                .poster(kind, t.tmdb_id, t.poster_path.as_deref()),
        )
    };
    let backdrop = if backdrop.is_empty() {
        backdrop
    } else {
        placeholder::under(
            backdrop,
            "rq-title-backdrop",
            t.details
                .artwork
                .backdrop(kind, t.tmdb_id, t.backdrop_path.as_deref()),
        )
    };
    let visual = if art.is_empty() {
        ""
    } else {
        " rq-detail-hero--poster"
    };
    let cast = cast_section(&t.details.cast);
    let related = related_section(t, shell.poster_sources.as_deref());
    let seasons = if is_show {
        format!(
            r#"<section class="rq-detail-section" id="seasons"><h2>Seasons</h2>{request}</section>"#
        )
    } else {
        String::new()
    };
    let action = if is_show && !t.seasons.is_empty() {
        r##"<a class="rq-button" href="#seasons">Browse seasons</a>"##.to_string()
    } else if is_show {
        String::new()
    } else {
        request
    };
    let mut jumps = Vec::new();
    if !cast.is_empty() {
        jumps.push(r##"<a href="#cast">Cast</a>"##);
    }
    if !related.is_empty() {
        jumps.push(r##"<a href="#related">Related titles</a>"##);
    }
    let jumps = if jumps.is_empty() {
        String::new()
    } else {
        format!(
            r#"<nav aria-label="Title sections" class="rq-section-links">{}</nav>"#,
            jumps.join("")
        )
    };
    let tagline = t
        .details
        .tagline
        .as_deref()
        .map(|v| format!(r#"<p class="rq-tagline">{}</p>"#, esc(v)))
        .unwrap_or_default();
    let mut extra = Vec::new();
    if let Some(status) = &t.details.status {
        extra.push(("Status", status.clone()));
    }
    if let Some(c) = &t.details.certification {
        extra.push(("Certification", format!("{c} ({})", t.details.region)));
    }
    if let Some(m) = t.runtime {
        let runtime = if is_show {
            format!("{m} min per episode")
        } else if m < 60 {
            format!("{m} min")
        } else {
            format!("{} h {:02} min", m / 60, m % 60)
        };
        extra.push(("Runtime", runtime));
    }
    if !t.genres.is_empty() {
        extra.push(("Genres", t.genres.join(", ")));
    }
    if !t.details.networks.is_empty() {
        extra.push(("Network", t.details.networks.join(", ")));
    }
    if !t.details.studios.is_empty() {
        extra.push(("Studios", t.details.studios.join(", ")));
    }
    let extra = if extra.is_empty() {
        String::new()
    } else {
        let rows: String = extra
            .into_iter()
            .map(|(label, value)| format!(r#"<div class="media-fact"><dt>{label}</dt><dd class="media-fact-value">{}</dd></div>"#, esc(&value)))
            .collect();
        format!(r#"<dl class="rq-title-facts">{rows}</dl>"#)
    };
    let card = if extra.is_empty() && rating_strip.is_empty() {
        String::new()
    } else {
        format!(
            r#"<section class="media-facts" aria-label="Title details">{rating_strip}{extra}{rating_sources}</section>"#
        )
    };
    let summary = if tagline.is_empty() && overview.is_empty() {
        card
    } else {
        format!(r#"<div class="rq-title-summary"><div>{tagline}{overview}</div>{card}</div>"#)
    };
    let kind_label = if is_show { "Show" } else { "Movie" };
    let main = format!(
        r#"<article class="rq-detail"><header class="rq-detail-hero{visual}">{backdrop}{art}<div class="rq-title-heading"><p class="rq-type">{kind_label}{year}{}</p><h1>{}</h1></div><div class="rq-title-action">{picker}{action}{jumps}</div></header>{note}{REQUEST_GUIDANCE}{summary}{seasons}{cast}{related}</article>"#,
        state_badge(state),
        esc(&t.title)
    );
    page(shell, &t.title, &main)
}

pub fn episode_picker(
    shell: &Shell<'_>,
    tmdb: i64,
    season: &crate::metadata::record::SeasonRecord,
    states: &std::collections::HashMap<i32, String>,
    season_state: Option<&str>,
) -> String {
    let back = title_href("show", tmdb);
    let picker = shell.quality_picker(&format!("{back}/season/{}", season.number));
    let hidden = shell.quality_field();
    let quality = shell.format_link();
    let scope = if shell.quality.selected { " in 4K" } else { "" };
    let number = season.number;
    let synopsis = season
        .overview
        .as_deref()
        .map(|s| format!("<p>{}</p>", esc(s)))
        .unwrap_or_default();
    let aired = season
        .air_date
        .as_deref()
        .map(|s| format!(r#"<p class="rq-facts">First aired {}</p>"#, esc(s)))
        .unwrap_or_default();
    let heading = if number == 0 {
        season
            .name
            .as_deref()
            .filter(|s| !s.trim().is_empty())
            .unwrap_or("Specials")
            .to_owned()
    } else {
        format!("Season {number} episodes")
    };
    let mut main = format!(
        r#"<a href="{back}{quality}#seasons">Back to show</a><h1>{}</h1>{picker}{aired}{synopsis}<ul class="rq-list rq-episode-list">"#,
        esc(&heading)
    );
    for ep in &season.episodes {
        if ep.number < 1 {
            continue;
        }
        let n = ep.number;
        let title = ep.title.as_deref().map(esc).unwrap_or_default();
        let state = states
            .get(&n)
            .map(String::as_str)
            .or(season_state.filter(|s| matches!(*s, "requested" | "processing")));
        let action = match state {
            None | Some("catalogOnly" | "needsIdentity" | "declined")
                if shell.quality.selected && !shell.quality.episode =>
            {
                r#"<span class="rq-state">Choose the season for 4K</span>"#.to_owned()
            }
            None | Some("catalogOnly" | "needsIdentity" | "declined") => {
                let (caption, explanation) = match state {
                    Some("needsIdentity") => (
                        "Confirm episode",
                        "Confirm the episode for your existing request.",
                    ),
                    Some("catalogOnly") => (
                        "Request episode",
                        "In the catalog. Playback in Plex is unconfirmed.",
                    ),
                    // Declined by the owner (#66): the reason is in My requests, and the episode
                    // may be asked for again.
                    Some("declined") => ("Request again", "Declined. See My requests for why."),
                    _ => ("Request episode", ""),
                };
                match ep.tmdb_episode_id {
                    Some(id) => {
                        let note = if explanation.is_empty() {
                            String::new()
                        } else {
                            format!("<small>{explanation}</small>")
                        };
                        let verb = if state == Some("needsIdentity") {
                            "Confirm"
                        } else {
                            "Request"
                        };
                        format!(
                            r#"<form method="post" action="{back}/request">{hidden}<input type="hidden" name="seasons" value="{number}"><input type="hidden" name="episode_id" value="{id}">{note}<button class="rq-button" name="episode" value="{n}" aria-label="{verb} S{number:02}E{n:02}{scope}">{caption}{scope}</button></form>"#
                        )
                    }
                    None => "<span>Episode identity unavailable</span>".to_string(),
                }
            }
            Some(s) => {
                let label = match s {
                    "requested" => "Awaiting approval",
                    "approved" => "Approved",
                    "downloading" => "Downloading",
                    "importing" => "Import in progress",
                    "awaitingPlex" => "Imported · Waiting for Plex",
                    "available" => "Available",
                    "processing" => "Processing",
                    "recorded" => "Recorded",
                    "failed" => "Failed",
                    _ => "Status unavailable",
                };
                format!(
                    r#"<span class="rq-state" data-state="{}"><span class="rq-sr">S{number:02}E{n:02} status: </span>{label}</span>"#,
                    esc(s)
                )
            }
        };
        let date = ep.air_date.as_deref().map(esc);
        let runtime = ep.runtime.filter(|m| *m > 0).map(|m| format!("{m} min"));
        let facts = [date, runtime]
            .into_iter()
            .flatten()
            .collect::<Vec<_>>()
            .join(" · ");
        let meta = if facts.is_empty() {
            String::new()
        } else {
            format!(r#"<small class="rq-episode-facts">{facts}</small>"#)
        };
        let summary = ep
            .overview
            .as_deref()
            .map(|s| {
                format!(
                    r#"<details><summary>Episode overview</summary><p>{}</p></details>"#,
                    esc(s)
                )
            })
            .unwrap_or_default();
        main.push_str(&format!(r#"<li id="episode-{n}" tabindex="-1"><div><strong>S{number:02}E{n:02}</strong> {title}{meta}{summary}</div>{action}</li>"#));
    }
    main.push_str("</ul>");
    if season.episodes.is_empty() {
        main.push_str("<p>No episodes listed.</p>");
    }
    main.push_str(REQUEST_GUIDANCE);
    page(shell, &heading, &main)
}

/// The words of one of the person's requests.
fn request_status(r: &FaceMyRequest) -> String {
    // An episode request waiting for the owner asks its viewer to confirm the episode, Native or
    // not: an episode import through a manager may still take it.
    if r.needs_identity
        && matches!(r.status.as_str(), "requested" | "approved")
        && r.gate.as_deref() != Some("decline")
    {
        return "Confirm the episode to continue".into();
    }
    // A Native request reads the owner's state, in the same words.
    if r.native {
        return crate::requests::native::label(&r.status).to_string();
    }
    match (r.source.as_str(), r.status.as_str()) {
        ("intent", status)
            if r.kind == "show" && r.episode_number.is_some() && r.seasons.len() == 1 =>
        {
            match status {
                "requested" | "new" | "shadow" if r.gate.as_deref() == Some("decline") => {
                    "Outside request rules"
                }
                "requested" | "new" | "shadow" => "Awaiting owner approval",
                "approved" => "Approved",
                "importing" => "Import in progress",
                "awaitingPlex" => "Imported · Waiting for Plex",
                "available" => "Available in Plex",
                "declined" => "Outside request rules",
                "failed" => "Request intake failed",
                _ => "Awaiting an update",
            }
            .to_string()
        }
        ("intent", "connected_queued") => "Waiting to send".to_string(),
        ("intent", "connected_checking") => "Waiting for confirmation".to_string(),
        ("intent", "connected_not_sent") => "Request did not go through".to_string(),
        ("intent", "connected_split") => "Decisions by season".to_string(),
        ("intent", "connected_pending") => "Awaiting approval".to_string(),
        ("intent", "connected_approved") => "Approved".to_string(),
        ("intent", "connected_declined") => "Declined".to_string(),
        ("intent", "connected_failed") => "Failed".to_string(),
        ("intent", "connected_processing") => "Downloading".to_string(),
        ("intent", "connected_available") => "Available".to_string(),
        ("intent", "connected_removed") => "Removed".to_string(),
        ("intent", "connected_completed") => "Completed".to_string(),
        ("intent", status) if status.starts_with("connected_") => "Awaiting an update".to_string(),
        ("intent", "new") => "Requested, checking".to_string(),
        ("intent", "shadow") => match r.gate.as_deref() {
            Some("decline") => "Recorded · Outside request rules".to_string(),
            _ => "Recorded".to_string(),
        },
        ("intent", _) => "Requested, not checked".to_string(),
        (_, status) => match status {
            "pending" => "Requested".to_string(),
            "approved" => "Approved".to_string(),
            "processing" => "Downloading".to_string(),
            "available" => "Available".to_string(),
            "declined" => "Declined".to_string(),
            "failed" => "Failed".to_string(),
            "removed" => "Removed".to_string(),
            _ => "Awaiting an update".to_string(),
        },
    }
}

fn next_step(r: &FaceMyRequest) -> &'static str {
    if r.needs_identity
        && matches!(r.status.as_str(), "requested" | "approved")
        && r.gate.as_deref() != Some("decline")
    {
        return "Open the episode and check its title before confirming.";
    }
    if !r.native {
        return "";
    }
    match r.status.as_str() {
        "removed" => {
            "Plex no longer lists the full selection. Open the title to request missing items. If another edition or library prevents a request, use Report a problem here."
        }
        "requested" => "Waiting for a decision.",
        "approved" => "Waiting for a matching release.",
        "downloading" => "Delivery is in progress.",
        "importing" => "Waiting for the library to verify the files.",
        "failed" => "The library owner can check this request. You do not need to send it again.",
        "declined"
            if r.gate_reason
                .as_deref()
                .is_none_or(|reason| !crate::requests::native::household_message(reason)) =>
        {
            "Ask the library owner about this decision."
        }
        _ => "",
    }
}

/// The email choices of a person whom the owner invited to an address of their own.
pub(super) fn invited_address(m: &crate::requests::store::updates::MailSettings) -> String {
    let proof = if m.verified {
        ""
    } else {
        r#"<p>Enter the code from your invitation within 15 minutes. Choose which updates to receive.</p><label>Verification code <input name="code" required maxlength="32" autocomplete="one-time-code" spellcheck="false"></label>"#
    };
    let check = |value| if value { " checked" } else { "" };
    format!(
        r#"<form class="rq-mail" method="post" action="/requests/updates"><input type="hidden" name="recipient" value="{}">
            <fieldset><legend>Email updates</legend>{proof}
            <label><input name="decisions" type="checkbox" value="yes"{}> Approvals, declines and changes to your selection</label>
            <label><input name="availability" type="checkbox" value="yes"{}> Ready to watch, missing or delivery needs attention</label>
            <button class="rq-button" type="submit">Save preferences</button>
            <span class="rq-facts">Clear both to turn off email. Your updates stay here.</span></fieldset></form>"#,
        m.id,
        check(m.decisions),
        check(m.availability)
    )
}

pub(super) fn updates_page(
    shell: &Shell<'_>,
    updates: &[crate::requests::store::updates::Update],
    email: &str,
    saved: bool,
    watchlist: Option<&crate::requests::store::watchlists::Preference>,
    watch_saved: bool,
    devices: &str,
) -> String {
    let mut body = String::from(r#"<a href="/requests">My requests</a><h1>Updates</h1>"#);
    body.push_str(devices);
    if saved {
        body.push_str(r#"<p class="rq-note" role="status">Email choices saved.</p>"#)
    }
    if watchlist.is_none() {
        body.push_str(r#"<p class="rq-facts">Plex Watchlist requests are off. The server owner can allow them under Requests, then People.</p>"#);
    }
    if let Some(w) = watchlist {
        if watch_saved {
            body.push_str(r#"<p class="rq-note" role="status">Watchlist preferences saved.</p>"#);
        }
        let status = match w.last_result.as_deref() {
            Some("baseline") => "Starting list saved. Existing titles were skipped.",
            Some("paused") => {
                "Some additions are waiting. Check your requests and try signing in again."
            }
            Some("incomplete") => "Plex did not return a complete list. Nothing was requested.",
            Some("checked") => "Checked for new titles. See My requests for decisions.",
            _ if w.follow_movies || w.follow_shows => {
                "Sign in with Plex again to save your starting list."
            }
            _ => "Automatic requests are off.",
        };
        let mut choices = String::new();
        for (enabled, follow, key, label) in [
            (w.movies, w.follow_movies, "movie", "Movies"),
            (
                w.shows,
                w.follow_shows,
                "show",
                "Series · missing regular seasons",
            ),
        ] {
            if enabled {
                choices.push_str(&format!(r#"<label><input type="checkbox" name="follow" value="{key}"{}> {label}</label>"#,if follow{" checked"}else{""}));
            }
        }
        let when = w
            .checked_at
            .map(|t| format!(" Last check {} UTC.", t.format("%b %-d, %H:%M")))
            .unwrap_or_default();
        body.push_str(&format!(r#"<form class="rq-mail" method="post" action="/requests/watchlist">
          <input type="hidden" name="revision" value="{}"><fieldset><legend>Plex Watchlist</legend>
          <p>{status}{when}</p>
          <span class="rq-facts">After saving, the next Plex sign-in skips existing titles. Later sign-ins can request up to five new HD titles under your usual approval rules and limits. You can turn this off by clearing both choices.</span>
          {choices}<button class="rq-button" type="submit">Save Watchlist choices</button></fieldset></form>"#,w.revision));
    }
    body.push_str(email);
    if updates.is_empty() {
        body.push_str("<p>Your next request and its progress will appear here.</p>")
    }
    body.push_str(r#"<ol class="rq-list rq-updates" aria-label="Updates, newest first">"#);
    for update in updates.iter().take(30) {
        let kind = if update.kind == "show" {
            "show"
        } else {
            "movie"
        };
        let format = if update.is_4k { "?format=4k" } else { "" };
        body.push_str(&format!(r#"<li><span><strong>{}</strong><span class="rq-facts">{}</span></span>
             <span><a href="/{kind}/{}{format}">{}</a><span class="rq-facts">{}</span></span></li>"#,
             update.headline(),update.happened_at.format("%-d %b %Y · %H:%M UTC"),update.tmdb_id,esc(&update.subject()),esc(&update.summary())));
    }
    body.push_str("</ol>");
    if updates.len() > 30 {
        body.push_str(&format!(
            r#"<a href="/requests/updates?before={}">Older updates</a>"#,
            updates[29].id
        ));
    }
    page(shell, "Updates", &body)
}

/// My requests: the person's own, newest first.
pub fn my_requests(shell: &Shell<'_>, items: &[FaceMyRequest], message: Option<&str>) -> String {
    history_page(shell, items, message, 1, false)
}

pub(super) fn history_page(
    shell: &Shell<'_>,
    items: &[FaceMyRequest],
    message: Option<&str>,
    number: u32,
    more: bool,
) -> String {
    personal_history(shell, items, message, number, more, &[], &[])
}

fn decision_details(
    d: &crate::requests::store::updates::ViewerDecision,
    r: &FaceMyRequest,
) -> String {
    if d.withdrawn {
        return r#"<span class="rq-facts">You withdrew this request before approval. Any reserved allowance returns when the withdrawal finishes.</span>"#.into();
    }
    let mut facts = Vec::new();
    if let Some(cut) = &d.preferred_edition {
        facts.push(format!("Your preference · {cut}"));
    }
    if let Some(cut) = &d.approved_edition {
        facts.push(format!("Owner approved · {cut}"));
    }
    match d.verdict.as_deref() {
        Some("review") if d.preferred_edition.is_some() => {
            facts.push("Your edition preference required owner review.".to_owned())
        }
        Some("automatic") => facts.push("Your rules allowed automatic approval.".to_owned()),
        Some("review") => facts.push("Your rules required owner review.".to_owned()),
        Some("decline") => facts.push("This request did not meet your request rules.".to_owned()),
        _ => {}
    }
    if let Some(charge) = d.charged.as_deref().and_then(|s| s.parse::<u32>().ok()) {
        let remaining = d.remaining.as_deref().and_then(|s| s.parse::<u32>().ok());
        let days = d
            .days
            .as_deref()
            .and_then(|s| s.parse::<u16>().ok())
            .unwrap_or(7);
        let unit = if r.kind == "movie" { "movie" } else { "season" };
        let plural = if charge == 1 { "" } else { "s" };
        let rest = remaining.map_or_else(
            || "no rolling limit".to_owned(),
            |n| format!("{n} remaining in the {days}-day window"),
        );
        facts.push(format!(
            "At submission · {charge} {unit}{plural} counted · {rest}."
        ));
    }
    if d.kept != d.asked && !d.kept.is_empty() && r.episode_number.is_none() {
        facts.push(format!(
            "Asked for {}. Kept {}.",
            seasons_text(&d.asked),
            seasons_text(&d.kept)
        ));
    }
    if r.kind == "show"
        && let Some(cap) = d
            .season_cap
            .as_deref()
            .and_then(|s| s.parse::<u16>().ok())
            .filter(|x| *x > 0)
    {
        facts.push(format!("Limit for this show · {cap} seasons at a time."));
    }
    let mut text = facts
        .iter()
        .map(|s| format!(r#"<span class="rq-facts">{}</span>"#, esc(s)))
        .collect::<String>();
    if d.can_withdraw {
        text.push_str(&format!(r#"<details class="rq-withdraw"><summary>Withdraw request</summary>
        <form method="post" action="/requests/withdraw"><p>Withdraw this request before approval? Other viewers keep their requests.</p>
        <input type="hidden" name="request" value="{}"><button class="rq-button" name="confirm" value="yes" type="submit">Confirm withdrawal</button></form></details>"#,d.intent_id));
    }
    text
}

fn report_form(issue: &crate::requests::store::updates::PersonalIssue) -> String {
    let current = match issue.category.as_deref() {
        Some("audio") => "Audio",
        Some("video") => "Video",
        Some("subtitles") => "Subtitles",
        Some("missing") => "Missing file",
        Some("wrongTitle") => "Wrong title",
        _ => "",
    };
    if !current.is_empty() && issue.resolved_at.is_none() {
        return format!(r#"<span class="rq-facts">{current} · Reported to the owner</span>"#);
    }
    let resolved = if current.is_empty() {
        String::new()
    } else {
        format!(r#"<span class="rq-facts">{current} · Resolved by the owner</span>"#)
    };
    format!(
        r#"{resolved}<details class="rq-edition"><summary>Report a problem</summary>
      <form method="post" action="/requests/report"><input type="hidden" name="request" value="{}">
        <label>What went wrong? <select required name="category"><option value="">Choose a problem</option>
          <option value="video">Video</option><option value="audio">Audio</option>
          <option value="subtitles">Subtitles</option><option value="wrongTitle">Wrong title</option>
          <option value="missing">Missing file</option></select></label>
        <button class="rq-button" type="submit">Report to owner</button>
      </form></details>"#,
        issue.intent_id
    )
}

pub(super) fn personal_history(
    shell: &Shell<'_>,
    items: &[FaceMyRequest],
    message: Option<&str>,
    number: u32,
    more: bool,
    decisions: &[crate::requests::store::updates::ViewerDecision],
    issues: &[crate::requests::store::updates::PersonalIssue],
) -> String {
    let note = message
        .map(|m| format!(r#"<p class="rq-note" role="status">{}</p>"#, esc(m)))
        .unwrap_or_default();
    let list = if items.is_empty() {
        r#"<p class="rq-facts">No requests</p>"#.to_string()
    } else {
        let mut out = String::from(
            r#"<ul class="rq-list rq-my-requests" aria-label="Requests, newest first">"#,
        );
        for r in items {
            let name = r
                .title
                .as_deref()
                .filter(|name| crate::core::safe_label(name))
                .unwrap_or("A title");
            let year = r.year.map(|y| format!(" ({y})")).unwrap_or_default();
            let seasons = request_scope(r);
            let quality = if r.is_4k { ", 4K" } else { "" };
            let link = match r.tmdb_id {
                Some(id) => format!(
                    r#"<a href="{}{}">{}{}</a>"#,
                    title_href(&r.kind, id),
                    if r.native && r.is_4k {
                        "?format=4k"
                    } else {
                        ""
                    },
                    esc(name),
                    esc(&year)
                ),
                None => format!("{}{}", esc(name), esc(&year)),
            };
            let episode_link = match (
                r.kind.as_str(),
                r.tmdb_id,
                r.seasons.as_slice(),
                r.episode_number,
            ) {
                ("show", Some(id), [season], Some(ep)) => {
                    let label = if r.needs_identity
                        && matches!(r.status.as_str(), "requested" | "approved")
                        && r.gate.as_deref() != Some("decline")
                    {
                        "Confirm"
                    } else {
                        "View"
                    };
                    let quality = if r.is_4k && r.native {
                        "?format=4k"
                    } else {
                        ""
                    };
                    format!(
                        r#" <a href="/show/{id}/season/{season}{quality}#episode-{ep}">{label} S{season:02}E{ep:02}</a>"#
                    )
                }
                _ => String::new(),
            };
            let reason = r
                .gate_reason
                .as_deref()
                .filter(|text| {
                    r.source == "intent"
                        && crate::requests::native::household_message(text)
                        && if r.native {
                            r.status == "declined"
                                || (r.status == "requested" && !r.needs_identity)
                                || (r.gate.as_deref() == Some("trim") && r.status != "failed")
                        } else {
                            r.episode_number.is_none()
                        }
                })
                .map(|g| format!(r#"<span class="rq-facts">{}</span>"#, esc(g)))
                .unwrap_or_default();
            let step = match next_step(r) {
                "" => String::new(),
                why => format!(r#"<span class="rq-facts">{why}</span>"#),
            };
            let info = decisions
                .iter()
                .find(|d| r.source == "intent" && d.intent_id == r.id);
            let withdrawn = info.is_some_and(|d| d.withdrawn);
            let mut details = info.map(|d| decision_details(d, r)).unwrap_or_default();
            if info.is_some()
                && let Some(issue) = issues.iter().find(|i| i.intent_id == r.id)
            {
                details.push_str(&report_form(issue));
            }
            let (episode_link, reason, step) = if withdrawn {
                (String::new(), String::new(), String::new())
            } else {
                (episode_link, reason, step)
            };
            let status = r.status.strip_prefix("connected_").unwrap_or(&r.status);
            let status = match status {
                "requested" | "new" | "approved" | "pending" | "declined" | "removed"
                | "available" | "processing" | "failed" | "queued" | "importing"
                | "downloading" | "awaitingPlex" | "completed" | "shadow" | "checking"
                | "not_sent" | "split" => status,
                _ => "unknown",
            };
            out.push_str(&format!(
                r#"<li><div><strong>{link}</strong><span class="rq-facts">{}{}{} · {}</span>{episode_link}{reason}{step}{details}</div><span class="rq-request-status" data-status="{}">{}</span></li>"#,
                if r.kind == "show" { "Show" } else { "Movie" },
                esc(&seasons),
                quality,
                r.asked_at.format("%-d %b %Y"),
                if withdrawn {"withdrawn"}else{status},
                if withdrawn {"Withdrawn".to_string()}else{esc(&request_status(r))}
            ));
        }
        out.push_str("</ul>");
        out
    };
    let mut nav = String::new();
    if number > 1 {
        nav.push_str(&format!(
            r#"<a rel="prev" href="/requests?page={}">Newer requests</a> "#,
            number - 1
        ));
    }
    if more && number < u32::MAX {
        nav.push_str(&format!(
            r#"<a rel="next" href="/requests?page={}">Older requests</a>"#,
            number + 1
        ));
    }
    if !nav.is_empty() {
        nav = format!(r#"<nav aria-label="Request history">{nav}</nav>"#);
    }
    page(
        shell,
        "My requests",
        &format!(
            r#"<div class="rq-section-links"><h1>My requests</h1><a href="/requests/updates">Updates and notifications</a></div>{note}{list}{nav}"#
        ),
    )
}

/// A page that says one thing.
pub fn message(shell: Option<&Shell<'_>>, heading: &str, text: &str) -> String {
    let main = format!(
        r#"<h1>{}</h1><p>{}</p><p><a href="/">Back to Discover</a></p>"#,
        esc(heading),
        esc(text)
    );
    match shell {
        Some(s) => page(s, heading, &main),
        None => public_page(heading, &main),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::Utc;

    fn person(owner: bool) -> FaceSession {
        FaceSession {
            plex_account_id: 7,
            display_name: "<b>Friend</b>".to_string(),
            site: "plex".to_string(),
            seerr_user_id: Some(7),
            expires_at: Utc::now(),
            is_owner: owner,
        }
    }

    #[test]
    fn text_from_outside_is_escaped() {
        assert_eq!(
            esc(r#"<script>"x" & 'y'</script>"#),
            "&lt;script&gt;&quot;x&quot; &amp; &#39;y&#39;&lt;/script&gt;"
        );
        let p = person(false);
        let shell = Shell {
            quality: Default::default(),
            person: &p,
            owner_url: Some("https://singularr.example.org"),
            poster_sources: None,
            here: Here::Search,
        };
        let html = search(&shell, "\"><script>alert(1)</script>", None, None);
        assert!(!html.contains("<script>"));
        assert!(html.contains("&lt;script&gt;"));
        assert!(
            !html.contains("singularr.example.org"),
            "a friend sees no link to the owner face"
        );
        let o = person(true);
        let shell = Shell {
            quality: Default::default(),
            person: &o,
            owner_url: Some("https://singularr.example.org"),
            poster_sources: None,
            here: Here::Search,
        };
        assert!(search(&shell, "", None, None).contains(r#"href="https://singularr.example.org""#));
    }

    #[test]
    fn pages_carry_no_script_and_the_stylesheet_has_the_tokens() {
        let p = person(false);
        let shell = Shell {
            quality: Default::default(),
            person: &p,
            owner_url: None,
            poster_sources: None,
            here: Here::Discover,
        };
        let empty = discover(&shell, &[], true);
        assert!(empty.contains("Find a movie or show by its title"));
        assert!(!empty.contains("Ratings on posters"));
        let unconfigured = discover(&shell, &[], false);
        assert!(unconfigured.contains("connect TMDB"));
        assert!(!unconfigured.contains(r#"role="search""#));
        for html in [
            empty,
            unconfigured,
            signin(Some("x")),
            waiting(),
            my_requests(&shell, &[], None),
        ] {
            assert!(!html.contains("<script"), "{html}");
            assert!(html.contains("/assets/requests.css"));
        }
        assert!(STYLESHEET.contains(":root {"));
        assert!(STYLESHEET.contains(r#"font-family: "DM Sans""#));
        assert!(STYLESHEET.contains("--mq-accent: #bba4fd"));
        assert!(STYLESHEET.contains(".rq-grid"));
        assert!(waiting().contains(r#"http-equiv="refresh""#));
    }

    #[test]
    fn desktop_signin_theme_is_scoped_to_plex_entry_pages() {
        for page in [
            signin(None),
            signin(Some("Something <unexpected>")),
            signin_shared("https://example.org"),
            waiting(),
            admission_required(101),
        ] {
            assert!(page.contains(r#"<html lang="en" class="rq-signin">"#));
            assert!(page.contains("/brand/requests-light.svg"));
            assert!(!page.contains("<unexpected>"));
        }
        assert!(!public_page("Notice", "Message").contains("rq-signin"));
    }

    /// Render public fixture pages for tools/test_requests_signin.py.
    #[test]
    #[ignore = "desktop browser fixtures"]
    fn desktop_signin_examples() {
        let pages = [
            signin(None),
            signin(Some("Plex unavailable. Try again in a moment.")),
            waiting(),
            admission_required(123456789),
        ];
        for page in pages {
            println!("DESKTOP_SIGNIN {}", serde_json::to_string(&page).unwrap());
        }
    }

    fn a_title(kind: crate::catalog::model::TitleKind) -> TmdbTitle {
        TmdbTitle {
            details: Default::default(),
            kind,
            tmdb_id: 42,
            vote_average: None,
            vote_count: None,
            title: "Signal Coast".to_string(),
            year: Some(2026),
            overview: None,
            poster_path: None,
            backdrop_path: None,
            genres: Vec::new(),
            runtime: None,
            seasons: Vec::new(),
        }
    }

    #[test]
    fn the_request_buttons_name_what_they_ask_for() {
        use crate::catalog::model::TitleKind;
        let p = person(false);
        let shell = Shell {
            quality: Default::default(),
            person: &p,
            owner_url: None,
            poster_sources: None,
            here: Here::Discover,
        };
        let movie = title(
            &shell,
            &a_title(TitleKind::Movie),
            &[],
            None,
            &[],
            None,
            None,
        );
        assert!(movie.contains(">Request this movie<"), "{movie}");
        assert!(movie.contains(r#"src="/brand/requests-dark.svg""#));
        assert!(movie.contains(r#"href="/manifest.webmanifest""#));

        let row = |number, state| SeasonRow {
            selected: None,
            number,
            name: None,
            episodes: 8,
            state,
        };
        let one = [row(1, Some("available")), row(2, None)];
        let show = title(
            &shell,
            &a_title(TitleKind::Show),
            &[],
            None,
            &one,
            None,
            None,
        );
        assert!(show.contains(">Request this season<"), "{show}");
        assert!(
            show.contains(r#"value="2" id="season-2" checked>"#),
            "{show}"
        );
        let two = [row(1, None), row(2, None)];
        let show = title(
            &shell,
            &a_title(TitleKind::Show),
            &[],
            None,
            &two,
            None,
            None,
        );
        assert!(show.contains(">Request selected seasons<"), "{show}");
        assert!(!show.contains("checked"), "{show}");
    }

    #[test]
    #[ignore = "render pages for the desktop season confirmation check"]
    fn desktop_season_example() {
        let viewer = person(false);
        let shell = Shell {
            quality: Default::default(),
            person: &viewer,
            owner_url: None,
            poster_sources: None,
            here: Here::Title,
        };
        let row = |number, state, selected| SeasonRow {
            number,
            state,
            selected: Some(selected),
            name: None,
            episodes: 8,
        };
        let page = title(
            &shell,
            &a_title(crate::catalog::model::TitleKind::Show),
            &[],
            None,
            &[
                row(1, None, true),
                row(2, Some("requested"), false),
                row(3, None, false),
            ],
            None,
            Some("Some seasons could not be requested. Review your selection. Nothing was sent."),
        );
        println!("DESKTOP_SEASON {}", serde_json::to_string(&page).unwrap());
    }

    #[test]
    fn native_movies_are_held_and_native_series_keep_episode_requests_open() {
        use crate::catalog::model::TitleKind;
        let viewer = person(false);
        let shell = Shell {
            quality: Default::default(),
            person: &viewer,
            owner_url: None,
            poster_sources: None,
            here: Here::Title,
        };
        let movie = title(
            &shell,
            &a_title(TitleKind::Movie),
            &[],
            Some("inPlex"),
            &[],
            None,
            None,
        );
        assert!(movie.contains("disabled>In Plex</button>"));
        assert!(!movie.contains(">Request this movie<"));
        let season = SeasonRow {
            selected: None,
            number: 1,
            name: None,
            episodes: 1,
            state: None,
        };
        let show = title(
            &shell,
            &a_title(TitleKind::Show),
            &[],
            Some("inPlex"),
            &[season],
            None,
            None,
        );
        assert!(show.contains(">In Plex<"));
        assert!(
            show.contains(r#"href="/show/42/season/1" aria-label="Choose an episode in season 1""#)
        );
        assert!(show.contains(">Request this season<"));
    }

    #[test]
    fn specials_are_browsable_only_as_individual_episodes() {
        use crate::catalog::model::TitleKind;
        let viewer = person(false);
        let shell = Shell {
            quality: Default::default(),
            person: &viewer,
            owner_url: None,
            poster_sources: None,
            here: Here::Title,
        };
        let raw = serde_json::json!({"id":42,"name":"Signal Coast","seasons":[
            {"season_number":0,"name":"Winter <anthology>","episode_count":2},
            {"season_number":1,"name":"Part One","episode_count":8},
            {"season_number":-1,"name":"Invalid","episode_count":1}
        ]});
        let show = crate::metadata::tmdb::viewer_record(TitleKind::Show, 42, &raw, "US").unwrap();
        let rows: Vec<_> = show
            .seasons
            .iter()
            .map(|s| SeasonRow {
                selected: None,
                number: s.number,
                name: s.name.as_deref(),
                episodes: s.episodes,
                state: None,
            })
            .collect();
        let page = title(&shell, &show, &[], None, &rows, None, None);
        assert!(
            page.contains("Winter &lt;anthology&gt;")
                && page.contains("Part One")
                && !page.contains("Invalid")
        );
        assert!(
            page.contains(r#"href="/show/42/season/0""#)
                && !page.contains(r#"name="seasons" value="0""#)
        );
        assert!(page.contains(r#"name="seasons" value="1" id="season-1" checked"#));
        let only = title(&shell, &show, &[], None, &rows[..1], None, None);
        assert!(
            only.contains("Choose a special")
                && !only.contains("Request this season")
                && !only.contains("All seasons available")
        );
        let special = crate::metadata::records::season_record(
            42,
            0,
            &serde_json::json!({
            "season_number":0, "name":"Winter <anthology>", "episodes":[
                {"id":81,"episode_number":1,"name":"Part One"},{"id":83,"episode_number":3,"name":"Part Three"}]}),
        ).unwrap();
        let picker = episode_picker(
            &shell,
            42,
            &special,
            &[(1, "awaitingPlex".into())].into_iter().collect(),
            Some("partial"),
        );
        assert!(
            picker.contains("<h1>Winter &lt;anthology&gt;</h1>")
                && picker.contains("S00E01 status: ")
        );
        assert!(
            picker.contains("Request S00E03")
                && picker.contains(r#"name="seasons" value="0""#)
                && picker.contains(r#"name="episode_id" value="83""#)
                && !picker.contains("Request S00E01")
        );
        if let Some(directory) = std::env::var_os("SINGULARR_REVIEW_HTML") {
            let folder = std::path::PathBuf::from(directory);
            std::fs::write(folder.join("specials-title.html"), page).unwrap();
            std::fs::write(folder.join("specials-picker.html"), picker).unwrap();
        }
    }

    #[test]
    fn a_partial_season_offers_only_the_missing_episodes() {
        let person = person(false);
        let shell = Shell {
            quality: Default::default(),
            person: &person,
            owner_url: None,
            poster_sources: None,
            here: Here::Title,
        };
        let season = crate::metadata::records::season_record(
            42,
            1,
            &serde_json::json!({
                "season_number": 1, "episodes": [
                    {"id": 81, "episode_number": 1, "name": "First"}, {"id": 83, "episode_number": 3, "name": "<Third>"}
                ]
            }),
        ).unwrap();
        let held = [(1, "available".to_string())].into_iter().collect();
        let page = episode_picker(&shell, 42, &season, &held, Some("partial"));
        assert!(page.contains(r#"id="episode-3" tabindex="-1""#));
        assert!(page.contains("Request S01E03") && page.contains("&lt;Third&gt;"));
        assert!(!page.contains("Request S01E01") && !page.contains("S01E02"));
        assert!(page.contains("Available") && page.contains("movies, seasons and single episodes"));
        for (state, words) in [
            ("requested", "Awaiting approval"),
            ("approved", "Approved"),
            ("importing", "Import in progress"),
            ("awaitingPlex", "Imported · Waiting for Plex"),
            ("available", "Available"),
        ] {
            let states = [(1, state.to_owned())].into_iter().collect();
            let page = episode_picker(&shell, 42, &season, &states, Some("partial"));
            assert!(page.contains(words) && page.contains("S01E01 status: "));
            assert!(!page.contains("Request S01E01") && page.contains("Request S01E03"));
            if state == "awaitingPlex"
                && let Some(directory) = std::env::var_os("SINGULARR_REVIEW_HTML")
            {
                std::fs::write(
                    std::path::PathBuf::from(directory).join("viewer-picker.html"),
                    page,
                )
                .unwrap();
            }
        }
    }

    /// Requests fulfilled by Singularr (#66) on the season page and in My requests: Downloading and
    /// Failed read as such, an episode the owner declined may be asked again, and an episode request
    /// waiting for the owner asks its viewer to confirm the episode, as an episode request did
    /// before.
    #[test]
    fn native_episode_requests_read_their_own_states() {
        let viewer = person(false);
        let shell = Shell {
            quality: Default::default(),
            person: &viewer,
            owner_url: None,
            poster_sources: None,
            here: Here::Title,
        };
        let season = crate::metadata::records::season_record(
            42,
            1,
            &serde_json::json!({
                "season_number": 1, "episodes": [
                    {"id": 81, "episode_number": 1, "name": "First"}, {"id": 82, "episode_number": 2, "name": "Second"}
                ]
            }),
        )
        .unwrap();
        for (state, words) in [("downloading", "Downloading"), ("failed", "Failed")] {
            let states = [(1, state.to_owned())].into_iter().collect();
            let page = episode_picker(&shell, 42, &season, &states, None);
            assert!(
                page.contains("S01E01 status: ") && page.contains(words),
                "{state}"
            );
            assert!(!page.contains("Request S01E01") && !page.contains("Status unavailable"));
        }
        let states = [(1, "declined".to_owned())].into_iter().collect();
        let page = episode_picker(&shell, 42, &season, &states, None);
        assert!(page.contains("Declined") && page.contains("Request again"));
        assert!(page.contains("Request S01E01") && page.contains("Request S01E02"));

        let mut item = FaceMyRequest {
            needs_identity: true,
            source: "intent".into(),
            id: 10,
            kind: "show".into(),
            tmdb_id: Some(42),
            seasons: vec![1],
            episode_number: Some(1),
            title: Some("Signal Coast".into()),
            year: None,
            asked_at: Utc::now(),
            status: "requested".into(),
            gate: Some("approve".into()),
            gate_reason: Some("Within the season limit".into()),
            poster_path: None,
            is_4k: false,
            native: true,
        };
        assert_eq!(request_status(&item), "Confirm the episode to continue");
        let page = my_requests(&shell, std::slice::from_ref(&item), None);
        assert!(page.contains("Confirm S01E01") && !page.contains("Within the season limit"));
        item.needs_identity = false;
        item.gate_reason = Some("The rules allowed automatic approval at submission.".into());
        let page = my_requests(&shell, std::slice::from_ref(&item), None);
        assert!(
            page.contains("allowed automatic approval at submission")
                && page.contains("Waiting for a decision.")
                && !page.contains("owner will review")
        );
        item.status = "declined".into();
        item.gate_reason = Some("Not this one".into());
        let page = my_requests(&shell, std::slice::from_ref(&item), None);
        assert!(page.contains("Declined") && page.contains("Not this one"));
        item.status = "approved".into();
        item.gate = Some("trim".into());
        item.gate_reason = Some("Season 1 approved / Season 2 declined".into());
        let page = my_requests(&shell, std::slice::from_ref(&item), None);
        assert!(page.contains("Season 1 approved / Season 2 declined"));
        item.status = "available".into();
        item.gate_reason = Some("The rules sent this request for owner review. Kept S01.".into());
        let page = my_requests(&shell, std::slice::from_ref(&item), None);
        assert!(
            page.contains("Available")
                && page.contains("Kept S01.")
                && !page.contains("Waiting for a decision.")
                && !page.contains("Waiting for owner review")
        );
        item.status = "declined".into();
        item.gate = Some("decline".into());
        for private in [
            "Client secret: PRIVATE",
            "Auth: PRIVATE",
            "NZBGet failed",
            "Cannot import Movies/PRIVATE/movie.mkv",
            "Sonarr job 12",
            "/media/PRIVATE/file.mkv",
            "https://test.invalid/?token=PRIVATE",
            "PRIVATE@example.org",
        ] {
            item.gate_reason = Some(private.into());
            let page = history_page(&shell, std::slice::from_ref(&item), None, 2, true);
            assert!(!page.contains(private) && page.contains("Ask the library owner"));
            assert!(page.contains("/requests?page=1") && page.contains("/requests?page=3"));
        }
        item.status = "failed".into();
        item.gate_reason = Some("PRIVATE worker error".into());
        item.title = Some("https://test.invalid/?token=PRIVATE".into());
        let page = history_page(&shell, std::slice::from_ref(&item), None, 1, false);
        assert!(page.contains("library owner can check") && !page.contains("PRIVATE"));
        assert!(!requested(&[item]).unwrap().contains("PRIVATE"));
    }

    #[test]
    fn my_requests_explains_waiting_and_confirmed_site_decisions() {
        let viewer = person(false);
        let shell = Shell {
            quality: Default::default(),
            person: &viewer,
            owner_url: None,
            poster_sources: None,
            here: Here::MyRequests,
        };
        let mut item = FaceMyRequest {
            needs_identity: false,
            source: "intent".into(),
            id: 11,
            kind: "show".into(),
            tmdb_id: Some(44),
            seasons: vec![1, 2],
            episode_number: None,
            title: Some("Example & Co".into()),
            year: Some(2024),
            asked_at: Utc::now(),
            status: String::new(),
            gate: Some("approve".into()),
            gate_reason: None,
            poster_path: None,
            is_4k: false,
            native: false,
        };
        for (status, label) in [
            ("queued", "Waiting to send"),
            ("checking", "Waiting for confirmation"),
            ("not_sent", "Request did not go through"),
            ("pending", "Awaiting approval"),
            ("approved", "Approved"),
            ("declined", "Declined"),
            ("processing", "Downloading"),
            ("failed", "Failed"),
            ("removed", "Removed"),
            ("completed", "Completed"),
            ("available", "Available"),
            ("other", "Awaiting an update"),
        ] {
            item.status = format!("connected_{status}");
            assert_eq!(request_status(&item), label);
        }
        item.status = "connected_split".into();
        item.gate_reason = Some("Season 1 approved / Season 2 declined".into());
        let page = my_requests(&shell, std::slice::from_ref(&item), None);
        assert!(page.contains("Decisions by season"));
        assert!(page.contains("Season 1 approved / Season 2 declined"));
        assert!(page.contains("Example &amp; Co") && !page.contains("connected_"));
    }

    #[test]
    fn viewer_episode_progress_distinguishes_import_from_plex() {
        let viewer = person(false);
        let shell = Shell {
            quality: Default::default(),
            person: &viewer,
            owner_url: None,
            poster_sources: None,
            here: Here::MyRequests,
        };
        let mut item = FaceMyRequest {
            needs_identity: false,
            source: "intent".into(),
            id: 10,
            kind: "show".into(),
            tmdb_id: Some(42),
            seasons: vec![1],
            episode_number: Some(8),
            title: Some("Signal <Coast>".into()),
            year: Some(2024),
            asked_at: Utc::now(),
            status: "requested".into(),
            gate: None,
            gate_reason: Some("Superseded season rule".into()),
            poster_path: None,
            is_4k: false,
            native: false,
        };
        for (status, label) in [
            ("requested", "Awaiting owner approval"),
            ("approved", "Approved"),
            ("importing", "Import in progress"),
            ("awaitingPlex", "Imported · Waiting for Plex"),
            ("available", "Available in Plex"),
        ] {
            item.status = status.into();
            let page = my_requests(&shell, std::slice::from_ref(&item), None);
            assert!(page.contains(label) && page.contains("Signal &lt;Coast&gt;"));
            assert!(page.contains("/show/42/season/1#episode-8"));
            assert!(
                !page.contains("Superseded season rule")
                    && !page.contains("/api/v1")
                    && !page.contains("Confirm import")
            );
            if status != "available" {
                assert!(!page.contains("Available in Plex"));
            }
            if status == "awaitingPlex"
                && let Some(directory) = std::env::var_os("SINGULARR_REVIEW_HTML")
            {
                std::fs::write(
                    std::path::PathBuf::from(directory).join("viewer-episodes.html"),
                    page,
                )
                .unwrap();
            }
        }
        item.status = "requested".into();
        item.gate = Some("decline".into());
        assert_eq!(request_status(&item), "Outside request rules");
    }

    #[test]
    fn a_request_is_confirmed_in_the_person_s_words() {
        let ask = |id, kind: &str, seasons: Vec<i32>, minutes: i64| FaceMyRequest {
            needs_identity: false,
            source: "intent".to_string(),
            id,
            kind: kind.to_string(),
            tmdb_id: Some(42),
            seasons,
            episode_number: None,
            title: Some("Signal Coast".to_string()),
            year: Some(2026),
            asked_at: Utc::now() - chrono::Duration::minutes(minutes),
            status: "new".to_string(),
            gate: None,
            gate_reason: None,
            poster_path: None,
            is_4k: false,
            native: false,
        };
        assert_eq!(requested(&[]), None);
        let older = ask(1, "movie", vec![], 30);
        let mut episode = ask(2, "show", vec![1], 0);
        episode.episode_number = Some(2);
        assert_eq!(
            requested(&[episode]).as_deref(),
            Some("You requested Signal Coast, S01E02")
        );
        let newest = ask(2, "show", vec![2], 1);
        assert_eq!(
            requested(&[older.clone(), newest]).as_deref(),
            Some("You requested Signal Coast, season 2")
        );
        assert_eq!(
            requested(&[older]).as_deref(),
            Some("You requested Signal Coast")
        );
        let two = ask(3, "show", vec![1, 2], 0);
        assert_eq!(
            requested(&[two]).as_deref(),
            Some("You requested Signal Coast, seasons 1 and 2")
        );
    }

    #[test]
    fn viewer_rating_sources_follow_poster_choices() {
        use crate::catalog::model::TitleKind;
        let person = person(false);
        let mut shell = Shell {
            quality: Default::default(),
            person: &person,
            owner_url: None,
            here: Here::Discover,
            poster_sources: None,
        };
        let facts = vec![
            RatingSource::tmdb("show", 42, Some(8.1), Some(16)).unwrap(),
            RatingSource::new("rtCritics", "seerr", Some(0.0), Some(2), None).unwrap(),
            RatingSource::new("rtAudience", "seerr", Some(87.0), Some(30), None)
                .map(|mut r| {
                    r.classification = Some(singularr_sdk::model::RtClassification::Spilled);
                    r
                })
                .unwrap(),
            RatingSource::new("metacritic", "radarr", Some(75.0), None, None).unwrap(),
        ];
        let lists = vec![(
            "Popular shows",
            vec![Card {
                kind: "show",
                tmdb_id: 42,
                title: "Signal Coast",
                year: Some(2026),
                poster_path: None,
                poster_hash: None,
                state: None,
                ratings: &facts,
            }],
        )];
        let discover_html = discover(&shell, &lists, true);
        let cards_html = cards(&lists[0].1, None);
        assert!(cards_html.contains("RT critics</span> <b>0%</b>"));
        assert!(cards_html.contains("RT audience</span> <b>87%</b>"));
        assert!(!cards_html.contains("8.1/10") && !cards_html.contains("www.themoviedb.org"));
        shell.poster_sources = Some(vec!["tmdb"]);
        let selected_html = discover(&shell, &lists, true);
        let selected = cards(&lists[0].1, shell.poster_sources.as_deref());
        assert!(selected.contains("TMDB</span> <b>8.1/10</b>") && !selected.contains("RT critics"));
        assert!(!cards(&lists[0].1, Some(&[])).contains("rq-ratings"));
        let title_html = title(
            &shell,
            &a_title(TitleKind::Show),
            &facts,
            None,
            &[],
            None,
            None,
        );
        let article = title_html
            .split_once(r#"<article class="rq-detail">"#)
            .unwrap()
            .1;
        let (hero, record) = article.split_once("</header>").expect("title hero");
        assert!(!hero.contains("rq-ratings--strip"));
        assert!(record.contains(
            r#"class="media-facts" aria-label="Title details"><div class="media-ratings"#
        ));
        assert!(title_html.contains("TMDB 8.1/10, 16 votes"));
        for source in ["rt-rotten", "rt-stale", "tmdb"] {
            assert!(title_html.contains(&format!(
                "/brand/publisher-marks.svg?v=seerr-18a90b4#{source}"
            )));
        }
        assert!(
            title_html.contains("<b>81%</b>")
                && title_html.contains("<summary>Rating sources</summary>")
        );
        assert!(!title_html.contains("/brand/publisher-marks.svg?v=seerr-18a90b4#imdb"));
        assert!(!discover_html.contains("/brand/publisher-marks.svg"));
        assert!(title_html.contains("Metacritic</span> <b>75/100</b>"));
        assert!(title_html.contains("https://www.themoviedb.org/tv/42"));
        // Exercise the full strip beside a real poster in the script-free viewer.
        let mut poster_title = a_title(TitleKind::Show);
        poster_title.poster_path = Some("/fixture.jpg".into());
        let mut all_facts = facts.clone();
        all_facts.push(RatingSource::new("imdb", "plex", Some(6.1), None, None).unwrap());
        let poster_html = title(&shell, &poster_title, &all_facts, None, &[], None, None);
        assert!(poster_html.contains("seerr-18a90b4#imdb") && poster_html.contains("<b>6.1</b>"));
        if let Some(dir) = std::env::var_os("SINGULARR_REVIEW_HTML") {
            let dir = std::path::PathBuf::from(dir);
            for (name, content) in [
                ("discover.html", discover_html),
                ("selected.html", selected_html),
                ("title.html", title_html),
                ("viewer-title-publishers.html", poster_html),
            ] {
                std::fs::write(dir.join(name), content).unwrap();
            }
        }
    }

    #[test]
    fn rich_viewer_titles_show_only_supplied_public_metadata() {
        use crate::catalog::model::TitleKind;
        use crate::metadata::tmdb::viewer_record;
        use serde_json::json;
        let person = person(false);
        let shell = Shell {
            quality: Default::default(),
            person: &person,
            owner_url: None,
            here: Here::Title,
            poster_sources: None,
        };
        let show = json!({"id":42,"name":"Signal Coast","poster_path":"/poster.jpg","first_air_date":"2020-03-20",
            "episode_run_time":[47],"genres":[{"name":"Mystery"}],"networks":[{"id":14,"name":"Northern Television"}],
            "overview":"A radio engineer returns home.","seasons":[{"season_number":1,"episode_count":2,"name":"Season one"}],
            "content_ratings":{"results":[{"iso_3166_1":"US","rating":"TV-PG"},{"iso_3166_1":"GB","rating":"12"}]},
            "aggregate_credits":{"cast":[{"id":8,"name":"Arden Wells","roles":[{"character":"Robin","episode_count":4}]}]},
            "recommendations":{"results":[{"id":7,"name":"Quiet Hours","first_air_date":"2023-01-01"},{"id":42,"name":"Signal Coast"}]},
            "similar":{"results":[{"id":7,"name":"Quiet Hours"}]}});
        let mut movie = json!({"id":10,"title":"Crossing North","release_date":"2022-03-01","runtime":101,
            "credits":{"cast":[]},"release_dates":{"results":[{"iso_3166_1":"GB","release_dates":[{"type":3,"certification":"15"}]}]}});
        movie["credits"]["cast"] = json!(
            (1..=8)
                .map(
                    |n| json!({"id":n,"name":format!("Actor {n}"),"character":format!("Role {n}")})
                )
                .collect::<Vec<_>>()
        );
        assert!(viewer_record(TitleKind::Show, 100, &show, "GB").is_none());
        let s = viewer_record(TitleKind::Show, 42, &show, "GB").unwrap();
        let m = viewer_record(TitleKind::Movie, 10, &movie, "GB").unwrap();
        let sparse = viewer_record(
            TitleKind::Movie,
            8,
            &json!({"id":8,"title":"Untitled Project"}),
            "GB",
        )
        .unwrap();
        let rows = [SeasonRow {
            selected: None,
            number: 1,
            name: Some("Season one"),
            episodes: 2,
            state: Some("available"),
        }];
        let show_html = title(&shell, &s, &[], Some("available"), &rows, None, None);
        let movie_html = title(&shell, &m, &[], None, &[], None, None);
        let sparse_html = title(&shell, &sparse, &[], None, &[], None, None);
        for words in [
            "47 min per episode",
            "12 (GB)",
            "Arden Wells",
            "Robin",
            "Northern Television",
            "View episodes",
            "Browse seasons",
        ] {
            assert!(show_html.contains(words), "{words}");
        }
        assert!(show_html.contains(r#"<div class="media-fact"><dt>Network</dt><dd class="media-fact-value">Northern Television</dd>"#));
        let article = show_html
            .split_once(r#"<article class="rq-detail">"#)
            .unwrap()
            .1;
        let (hero, _) = article.split_once("</header>").expect("title hero");
        assert!(hero.contains("Browse seasons") && !hero.contains("media-facts"));
        assert_eq!(show_html.matches(r#"href="/show/7""#).count(), 1);
        assert!(!show_html.contains(r#"href="/show/42""#));
        for words in [
            "1 h 41 min",
            "15 (GB)",
            "Actor 8",
            "Role 8",
            "More cast (2)",
        ] {
            assert!(movie_html.contains(words), "{words}");
        }
        assert!(
            !sparse_html.contains("rq-title-poster")
                && !sparse_html.contains("Related titles")
                && !sparse_html.contains(">Cast<")
        );
        let season = crate::metadata::records::season_record(
            42,
            1,
            &json!({"season_number":1,"overview":"A coastal signal changes.","episodes":[
            {"episode_number":1,"name":"North","runtime":47,"air_date":"2020-03-20","overview":"An old receiver crackles."}]}),
        ).unwrap();
        let season_html = episode_picker(
            &shell,
            42,
            &season,
            &[(1, "available".into())].into_iter().collect(),
            Some("available"),
        );
        assert!(
            season_html.contains("An old receiver crackles.")
                && season_html.contains("2020-03-20")
                && !season_html.contains(">Request episode<")
        );
        if let Some(directory) = std::env::var_os("SINGULARR_REVIEW_HTML") {
            let directory = std::path::PathBuf::from(directory);
            for (name, html) in [
                ("show.html", show_html),
                ("movie.html", movie_html),
                ("sparse.html", sparse_html),
                ("season.html", season_html),
            ] {
                std::fs::write(directory.join(name), html).unwrap();
            }
        }
    }

    #[test]
    fn desktop_viewer_artwork() {
        let viewer = person(false);
        let shell = Shell {
            quality: Default::default(),
            person: &viewer,
            owner_url: None,
            poster_sources: None,
            here: Here::Title,
        };
        let fixture = |wide: bool| {
            let (w, h) = if wide { (40, 20) } else { (20, 30) };
            let rgba: Vec<u8> = (0..h)
                .flat_map(|y| {
                    (0..w).flat_map(move |x| {
                        if x + y < 24 {
                            [15, 70, 132, 255]
                        } else {
                            [180, 124, 61, 255]
                        }
                    })
                })
                .collect();
            singularr_platform::smtp::base64(
                &crate::metadata::thumbhash::encode(w, h, &rgba).unwrap(),
            )
        };
        let poster = fixture(false);
        let wide = fixture(true);
        let mut t = a_title(crate::catalog::model::TitleKind::Movie);
        t.poster_path = Some("/poster.png".into());
        t.backdrop_path = Some("/backdrop.png".into());
        let render = |t: &TmdbTitle| title(&shell, t, &[], None, &[], None, None);
        let plain = render(&t);
        assert!(!plain.contains("data-thumbhash"));
        let key = |path: &str| ("movie".to_owned(), 42, path.to_owned());
        t.details
            .artwork
            .posters
            .insert(key("/poster.png"), "invalid<value>".into());
        t.details
            .artwork
            .backdrops
            .insert(key("/backdrop.png"), "AAAAAAAA".into());
        assert_eq!(render(&t), plain);
        t.details
            .artwork
            .posters
            .insert(key("/poster.png"), poster.clone());
        t.details
            .artwork
            .backdrops
            .insert(key("/backdrop.png"), wide);
        let detail = render(&t);
        assert_eq!(detail.matches("data-thumbhash=").count(), 2);
        assert_eq!(detail.matches("<rect width=").count(), 2);
        let list = discover(
            &shell,
            &[(
                "Popular movies",
                vec![Card {
                    kind: "movie",
                    tmdb_id: 42,
                    title: "Signal Coast",
                    year: Some(2026),
                    poster_path: Some("/poster.png"),
                    poster_hash: Some(&poster),
                    state: None,
                    ratings: &[],
                }],
            )],
            true,
        );
        assert_eq!(list.matches("data-thumbhash=").count(), 1);
        for page in [&detail, &list] {
            assert!(!page.contains("<script") && !page.contains(" style="));
        }
        println!(
            "DESKTOP_VIEWER_ART {}",
            serde_json::json!({"detail":detail,"discover":list,"plain":plain,"csp":crate::face::routes::CSP})
        );
    }

    /// The Updates page as the site draws it, for `tools/test_request_devices.py` (its log, with
    /// `--nocapture`).
    #[test]
    fn the_updates_page_with_devices_for_the_browser_test() {
        use crate::requests::store::devices::{Devices, ViewerDevice};
        use chrono::TimeZone;
        let who = person(false);
        let shell = Shell {
            person: &who,
            quality: Default::default(),
            owner_url: None,
            poster_sources: None,
            here: Here::MyRequests,
        };
        let at = |minute| {
            chrono::Utc
                .with_ymd_and_hms(2026, 12, 31, 1, minute, 0)
                .unwrap()
        };
        let update = |id, stage: &str, title: &str| crate::requests::store::updates::Update {
            id,
            intent_id: id,
            stage: stage.into(),
            happened_at: at(4),
            kind: "movie".into(),
            tmdb_id: 603,
            title: Some(title.into()),
            is_4k: false,
            episode_number: None,
            seasons: vec![],
            kept: vec![],
            decision: None,
        };
        let updates = [
            update(2, "available", "Signal Coast"),
            update(
                1,
                "approved",
                "The Longest Title of a Movie Anyone Asked For This Winter",
            ),
        ];
        // The address of the browser test's device, and one of another browser.
        let device = |id, name: &str, endpoint: &str, last_ok| ViewerDevice {
            id,
            name: name.into(),
            mark: crate::notify::device::mark(endpoint),
            created_at: at(1),
            last_at: Some(at(3)),
            last_ok: Some(last_ok),
        };
        let mine = vec![
            device(
                8,
                "Chrome on Windows",
                "https://fcm.googleapis.com/fcm/send/this-device",
                true,
            ),
            device(
                7,
                "Safari on iPhone",
                "https://web.push.apple.com/another",
                false,
            ),
        ];
        let key = "BCVxsr7N_eNgVRqvHtD0zTZsEc6-VV-JvLexhqUzORcxaOzi6-AYWXvTBHm4bjyPjs7Vd8pZGH6SRpkNtoIAiw4";
        let mail = crate::requests::store::letters::Mine::for_test(Some("s\u{2026}@example.org"));
        let with = |mine: Vec<ViewerDevice>, word| {
            let devices = Devices {
                key: Some(key.into()),
                mine,
            };
            let block = devices::block(&devices, word);
            updates_page(
                &shell,
                &updates,
                &letters::block(Some(&mail)),
                false,
                None,
                false,
                &block,
            )
        };
        let off = with(vec![], None);
        assert_eq!(off.matches("<script").count(), 1);
        println!(
            "REQUEST_DEVICES {}",
            serde_json::json!({
                "csp": crate::face::routes::CSP_DEVICES,
                "none": updates_page(&shell, &updates, &letters::block(None), false, None, false, ""),
                "off": off,
                "on": with(mine, Some("on")),
            })
        );
    }

    #[test]
    fn a_title_card_links_to_its_page_with_its_state() {
        let html = cards(
            &[Card {
                kind: "show",
                tmdb_id: 1396,
                title: "A Show",
                year: Some(2008),
                poster_path: Some("/p.jpg"),
                poster_hash: None,
                state: Some("requested"),
                ratings: &[],
            }],
            None,
        );
        assert!(html.contains(r#"href="/show/1396""#));
        assert!(html.contains("https://image.tmdb.org/t/p/w342/p.jpg"));
        assert!(html.contains(">Requested<"));
        assert_eq!(state_label("none"), "");
    }
}
