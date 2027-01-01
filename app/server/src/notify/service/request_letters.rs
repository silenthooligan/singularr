//! Email to the people who request, by the owner's rules: which updates are told, the look of the
//! mail and its words. The queue and the sealed addresses are `requests::store::letters`; the
//! mail itself is made by `singularr_connector_notifications::letter`.
//!
//! - A person's address is opened for the one mail it is about to go to. It is never logged,
//!   never in the journal, and no answer of the API holds it.
//! - What a letter says, whom it is for and whether it is still wanted are read again just before
//!   it goes. A letter that may have arrived is never sent a second time.
use super::*;
use crate::core::smtp::{Mail, Mailbox};
use crate::requests::store::letters::{self, Due, People, Rules};
use crate::requests::store::updates::Update;
use singularr_connector_notifications::letter::{self, Built, Subject, Words};
use sqlx::types::Json;

/// Letters one round sends at most.
const LETTER_ROUND: usize = 20;
/// Seconds after a refusal before the next attempt. After the last the owner decides.
const LETTER_RETRY: [i64; 3] = [300, 3600, 21_600];
/// What the letters call the request site.
const SITE: &str = "Singularr Requests";

/// How a letter's send ended.
#[derive(Debug, PartialEq, Eq)]
enum Handed {
    Taken,
    /// The server surely does not have it, and why.
    Not(String),
    /// The server may have it.
    Unknown,
}

fn listed(words: &[String]) -> String {
    match words {
        [] => String::new(),
        [one] => one.clone(),
        [most @ .., last] => format!("{} and {last}", most.join(", ")),
    }
}

/// Seasons in words: `Season 1`, `Seasons 1, 2 and 3`, `Specials and season 1`.
fn seasons_in_words(seasons: &[i32]) -> String {
    let numbers: Vec<String> = seasons
        .iter()
        .filter(|n| **n != 0)
        .map(ToString::to_string)
        .collect();
    let regular = match numbers.len() {
        0 => String::new(),
        1 => format!("season {}", numbers[0]),
        _ => format!("seasons {}", listed(&numbers)),
    };
    let words = match (seasons.contains(&0), regular.is_empty()) {
        (true, true) => "specials".to_string(),
        (true, false) => format!("specials and {regular}"),
        (false, _) => regular,
    };
    let mut letters = words.chars();
    letters.next().map_or_else(String::new, |first| {
        first.to_uppercase().collect::<String>() + letters.as_str()
    })
}

/// The part of a title that was asked for, its edition and 4K.
fn details(u: &Update, edition: Option<&str>) -> String {
    let scope = match (u.episode_number, u.seasons.as_slice()) {
        (Some(episode), [season]) => format!("Season {season}, episode {episode}"),
        _ if u.kept.is_empty() || matches!(u.stage.as_str(), "created" | "declined") => {
            seasons_in_words(&u.seasons)
        }
        _ => seasons_in_words(&u.kept),
    };
    let edition = edition
        .map(str::trim)
        .filter(|e| !e.is_empty() && *e != "Any edition");
    [
        Some(scope.as_str()).filter(|s| !s.is_empty()),
        edition,
        u.is_4k.then_some("4K"),
    ]
    .into_iter()
    .flatten()
    .collect::<Vec<_>>()
    .join(" · ")
}

/// Why a request was declined or cut down, for the person who asked. The owner's own notes are
/// never part of it.
fn reason(u: &Update) -> String {
    let why = match u.decision.as_deref() {
        Some("rollingLimit") => {
            "You have used your request allowance. You can ask again when it renews."
        }
        Some("seasonLimit") => "You have reached your limit for this series.",
        Some("alreadyHeld") => "An earlier request already covers this.",
        Some("disabled") => "This kind of request is turned off for your account.",
        _ if u.stage == "declined" => "The server owner said no to this request.",
        _ => "",
    };
    if u.stage == "scopeChanged" && !u.kept.is_empty() {
        let kept = seasons_in_words(&u.kept);
        return format!("Only this part was approved: {kept}. {why}")
            .trim_end()
            .to_string();
    }
    why.to_string()
}

fn about(due: &Due, poster: String) -> Subject {
    let u = &due.update;
    let name = u
        .title
        .as_deref()
        .map(str::trim)
        .filter(|t| !t.is_empty() && t.len() <= 240)
        .unwrap_or(if u.kind == "movie" {
            "A movie"
        } else {
            "A series"
        });
    let origin = due.origin.trim_end_matches('/');
    let link = match u.stage.as_str() {
        "available" | "unavailable" | "issueResolved" => {
            let kind = if u.kind == "show" { "show" } else { "movie" };
            let format = if u.is_4k { "?format=4k" } else { "" };
            format!("{origin}/{kind}/{}{format}", u.tmdb_id)
        }
        _ => format!("{origin}/requests"),
    };
    Subject {
        title: match due.year.filter(|y| *y > 0) {
            Some(year) => format!("{name} ({year})"),
            None => name.to_string(),
        },
        details: details(u, due.edition.as_deref()),
        reason: reason(u),
        person: person(due.person.as_deref()),
        site: SITE.into(),
        poster,
        link,
        stop: format!("{origin}/requests/updates#email"),
    }
}

fn person(name: Option<&str>) -> String {
    name.map(str::trim)
        .filter(|n| !n.is_empty())
        .unwrap_or("you")
        .to_string()
}

/// The rule an update falls under.
fn kind_of(u: &Update) -> Option<&'static letter::Kind> {
    letter::kind_of(
        if u.stage == "approved" && u.decision.as_deref() == Some("automaticApproval") {
            "automatic"
        } else {
            &u.stage
        },
    )
}

/// The look of a letter as it is being written: saved rules, or what the owner's form holds.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Look {
    pub look: String,
    pub own_html: Option<String>,
    pub words: Words,
}

/// The owner's rules, and what they can choose from.
pub struct LetterView {
    pub rules: Rules,
    /// Email channels that the owner set up: id, name, sender, and whether it is on.
    pub servers: Vec<(i64, String, String, bool)>,
    pub people: People,
}

/// Whether letters can go out by this channel.
fn usable(channel: &ChannelRow) -> bool {
    channel.kind == "email"
        && Scope::of(&channel.destination_by) == Scope::Owner
        && Scope::of(&channel.updated_by) == Scope::Owner
}

/// What the owner's rules cannot be, by field.
fn checked_rules(rules: &Rules) -> Errors {
    let mut errors = Errors::new();
    for (field, kinds) in [("letters", &rules.letters), ("notices", &rules.notices)] {
        if kinds.iter().any(|k| letter::kind_of(k).is_none()) {
            errors.insert(field.into(), "Not a kind of update.".into());
        }
    }
    let known =
        rules.look == letter::OWN || letter::LOOKS.iter().any(|(id, _, _)| *id == rules.look);
    if !known {
        errors.insert("look".into(), "Not a look.".into());
    }
    match rules.own_html.as_deref() {
        Some(own) => {
            if let Some(why) = letter::template_problem(own) {
                errors.insert("ownHtml".into(), why);
            }
        }
        None if rules.look == letter::OWN => {
            errors.insert("ownHtml".into(), "Load your template first.".into());
        }
        None => {}
    }
    for (kind, words) in &rules.words.0 {
        if letter::kind_of(kind).is_none() {
            errors.insert(format!("words.{kind}"), "Not a kind of update.".into());
        } else if let Some((field, why)) = letter::words_problem(words) {
            errors.insert(format!("words.{kind}.{field}"), why);
        }
    }
    errors
}

/// Why `look` cannot be the letter for `kind`, by the same fields as the saved rules.
pub fn problems(kind: &str, look: &Look) -> Errors {
    let words = std::collections::BTreeMap::from([(kind.to_string(), look.words.clone())]);
    checked_rules(&rules_of(
        0,
        None,
        Vec::new(),
        Vec::new(),
        look.look.clone(),
        look.own_html.clone(),
        words,
    ))
}

/// A stored poster's address as a letter loads it. A manager stores TMDB's original, which is thirty
/// times the size of what the letter shows. Nothing from a host that holds no artwork.
fn letter_size(url: &str) -> String {
    use crate::metadata::artwork::source::{Kind, Reference};
    Reference::recorded(Kind::Poster, url)
        .map(|r| r.for_letter())
        .or_else(|| singularr_connector_notifications::artwork(url).then(|| url.to_string()))
        .unwrap_or_default()
}

impl Notifier {
    /// Give the request site the key it seals an address with. The site cannot make it.
    pub async fn publish_address_key(&self) -> AppResult<()> {
        let unusable = || AppError::Internal("The installation's key could not be used.".into());
        let key = self
            .sealer
            .as_ref()
            .and_then(|s| s.key(true))
            .ok_or_else(unusable)?;
        let public = key.request_address_public().map_err(|_| unusable())?;
        letters::set_public_key(&self.pool, &public).await?;
        Ok(())
    }

    fn opened_address(&self, account: i64, sealed: &[u8]) -> Option<Mailbox> {
        let key = self.sealer.as_ref()?.key(false)?;
        let address = key
            .open_request_address(letters::context(account).as_bytes(), sealed)
            .ok()?;
        Mailbox::parse(std::str::from_utf8(&address).ok()?).ok()
    }

    /// The poster of a title, from the hosts of artwork alone.
    async fn letter_poster(&self, kind: &str, tmdb_id: i64) -> String {
        let cached = crate::metadata::store::catalog_posters(&self.pool, &[kind], &[tmdb_id])
            .await
            .unwrap_or_default();
        if let Some((_, _, path)) = cached.first() {
            return format!("https://image.tmdb.org/t/p/w342{path}");
        }
        let stored: Option<String> = sqlx::query_scalar(
            "SELECT poster_url FROM titles WHERE kind=$1 AND tmdb_id=$2 AND poster_url IS NOT NULL
             LIMIT 1",
        )
        .bind(kind)
        .bind(tmdb_id)
        .fetch_optional(&self.pool)
        .await
        .unwrap_or_default();
        stored.map(|url| letter_size(&url)).unwrap_or_default()
    }

    /// Hand one letter to the mail server of `channel`.
    async fn hand_over(
        &self,
        channel: &ChannelRow,
        to: Vec<Mailbox>,
        built: Built,
        stop: String,
        known: &Known,
    ) -> Handed {
        let checked = checked_of(channel);
        let Some(mut server) = mail_server(&checked) else {
            return Handed::Not("The channel has no mail server.".into());
        };
        let Ok(from) = Mailbox::parse(checked.text("from").unwrap_or_default()) else {
            return Handed::Not("The channel has no sender.".into());
        };
        let scope = Scope::of(&channel.destination_by);
        match self
            .addresses(&server.host, server.port, scope, known)
            .await
        {
            Ok(addrs) => server.addrs = addrs,
            Err(why) => return Handed::Not(why.owner_words().to_string()),
        }
        let mail = Mail {
            from,
            to,
            subject: built.subject,
            text: built.text,
            html: Some(built.html),
            stop: Some(stop),
        };
        match tokio::time::timeout(ROUND_BUDGET, self.mail.send(&server, &mail)).await {
            Ok(Ok(_)) => Handed::Taken,
            Ok(Err(MailError::Refused(words))) => Handed::Not(words),
            Ok(Err(e @ MailError::Transport { handed: false, .. })) => Handed::Not(e.to_string()),
            _ => Handed::Unknown,
        }
    }

    /// The letter that waits first, as it is now, and the channel it goes out by. `Err(())`: the
    /// workspace is held.
    async fn letter_now(
        &self,
        claimed: letters::Claimed,
    ) -> Result<Result<Option<(Due, Rules, ChannelRow)>, ()>, sqlx::Error> {
        let mut tx = self.pool.begin().await?;
        if !request_mail::lock_access(&mut tx, claimed.account).await? {
            return Ok(Err(()));
        }
        let due = letters::due(&mut tx, claimed.id).await?;
        tx.commit().await?;
        let Some(due) = due else {
            return Ok(Ok(None));
        };
        let rules = letters::rules(&self.pool).await?;
        let channel = match rules.channel_id {
            Some(id) => store::channel(&self.pool, id).await?,
            None => None,
        };
        Ok(Ok(channel
            .filter(|c| c.enabled && usable(c))
            .map(|channel| (due, rules, channel))))
    }

    /// Send the letters that wait. Returns how many it took.
    pub async fn send_letters(&self) -> Result<usize, sqlx::Error> {
        let start = Instant::now();
        let mut known = None;
        let mut taken = 0;
        while taken < LETTER_ROUND && start.elapsed() < ROUND_BUDGET {
            let Some(claimed) = letters::claim(&self.pool).await? else {
                break;
            };
            taken += 1;
            let (due, rules, channel) = match self.letter_now(claimed).await? {
                Ok(Some(found)) => found,
                Ok(None) => {
                    letters::ended(&self.pool, claimed.id, "cancelled", false).await?;
                    continue;
                }
                Err(()) => {
                    // Nothing went: it waits for the resume.
                    letters::again(&self.pool, claimed.id, 0).await?;
                    break;
                }
            };
            let Some(kind) = kind_of(&due.update) else {
                letters::ended(&self.pool, claimed.id, "cancelled", false).await?;
                continue;
            };
            let Some(to) = self.opened_address(claimed.account, &due.sealed) else {
                tracing::warn!(
                    letter = claimed.id,
                    "a person's address could not be opened; it comes again with their next sign-in"
                );
                letters::forget(&self.pool, claimed.account).await?;
                letters::ended(&self.pool, claimed.id, "cancelled", false).await?;
                continue;
            };
            let poster = self
                .letter_poster(&due.update.kind, due.update.tmdb_id)
                .await;
            let about = about(&due, poster);
            let words = rules.words.0.get(kind.id).cloned().unwrap_or_default();
            let built = letter::build(kind, &rules.look, rules.own_html.as_deref(), &words, &about);
            let fell_back = built.fell_back;
            if known.is_none() {
                known = Some(self.known().await);
            }
            let Some(known) = known.as_ref() else { break };
            let handed = self
                .hand_over(&channel, vec![to], built, about.stop, known)
                .await;
            let step = usize::try_from(claimed.attempts - 1).unwrap_or(usize::MAX);
            match (handed, LETTER_RETRY.get(step)) {
                (Handed::Taken, _) => {
                    letters::ended(&self.pool, claimed.id, "sent", fell_back).await?;
                }
                // It stays uncertain, and is not sent again.
                (Handed::Unknown, _) => {
                    tracing::warn!(
                        letter = claimed.id,
                        "a letter may not have arrived: the mail server did not answer to the end"
                    );
                }
                (Handed::Not(_), Some(seconds)) => {
                    letters::again(&self.pool, claimed.id, *seconds).await?;
                }
                // The server's words can name the address, so they are not logged.
                (Handed::Not(_), None) => {
                    tracing::warn!(letter = claimed.id, "the mail server refused a letter");
                    letters::ended(&self.pool, claimed.id, "refused", fell_back).await?;
                }
            }
        }
        Ok(taken)
    }

    pub async fn letter_rules(&self) -> Result<LetterView, sqlx::Error> {
        let (rules, channels, people) = tokio::try_join!(
            letters::rules(&self.pool),
            store::channels(&self.pool),
            letters::people(&self.pool),
        )?;
        let servers = channels
            .iter()
            .filter(|c| usable(c))
            .map(|c| {
                let from = checked_of(c).text("from").unwrap_or_default().to_string();
                (c.id, c.name.clone(), from, c.enabled)
            })
            .collect();
        Ok(LetterView {
            rules,
            servers,
            people,
        })
    }

    /// Save the owner's rules. `Ok(false)`: somebody saved others since they were read.
    pub async fn save_letter_rules(
        &self,
        mut rules: Rules,
        actor: &str,
    ) -> Result<bool, ChangeError> {
        rules.words.0.retain(|_, words| !words.is_empty());
        for kinds in [&mut rules.letters, &mut rules.notices] {
            kinds.sort();
            kinds.dedup();
        }
        let mut errors = checked_rules(&rules);
        if let Some(id) = rules.channel_id {
            let channel = store::channel(&self.pool, id).await?;
            if !channel.is_some_and(|c| c.enabled && usable(&c)) {
                errors.insert(
                    "server".into(),
                    "Choose an email channel that you set up and that is on.".into(),
                );
            }
        }
        if !errors.is_empty() {
            return Err(ChangeError::Invalid(errors));
        }
        let mut tx = self.journal.begin(&self.pool).await?;
        if !letters::save(tx.conn(), &rules, actor).await? {
            return Ok(false);
        }
        tx.append_one(event(
            "request_letters_changed",
            "request_letters",
            "rules",
            actor,
            json!({
                "server": rules.channel_id, "letters": rules.letters, "notices": rules.notices,
                "look": rules.look, "own_words": rules.words.0.keys().collect::<Vec<_>>(),
            }),
        ))
        .await?;
        tx.commit().await?;
        Ok(true)
    }

    /// A title to show a letter with: the one asked for last, else a movie of the library.
    async fn sample(&self, kind: &letter::Kind) -> Result<Subject, sqlx::Error> {
        let found: Option<(String, String, Option<i32>, i64)> = sqlx::query_as(
            "(SELECT kind, title, year, tmdb_id FROM request_intents
              WHERE title IS NOT NULL ORDER BY id DESC LIMIT 1)
             UNION ALL
             (SELECT kind, title, year, tmdb_id FROM titles
              WHERE kind='movie' AND tmdb_id IS NOT NULL ORDER BY id DESC LIMIT 1)
             LIMIT 1",
        )
        .fetch_optional(&self.pool)
        .await?;
        let (title_kind, title, year, id) =
            found.unwrap_or(("movie".into(), "Your movie".into(), None, 0));
        let show = title_kind == "show";
        let update = Update {
            id: 0,
            intent_id: 0,
            stage: if kind.id == "automatic" {
                "approved"
            } else {
                kind.id
            }
            .into(),
            happened_at: Utc::now(),
            kind: title_kind.clone(),
            tmdb_id: id,
            title: Some(title),
            is_4k: false,
            episode_number: None,
            seasons: if show { vec![1, 2] } else { Vec::new() },
            kept: if show { vec![1] } else { Vec::new() },
            decision: matches!(kind.id, "declined" | "scopeChanged")
                .then(|| "rollingLimit".to_string()),
        };
        let poster = self.letter_poster(&title_kind, id).await;
        Ok(about(
            &Due {
                update,
                year,
                person: Some("Sam".into()),
                edition: None,
                sealed: Vec::new(),
                origin: "https://requests.example.org".into(),
            },
            poster,
        ))
    }

    /// The letter for `kind` as `look` makes it, with a title of this library. Nothing is sent.
    pub async fn preview_letter(
        &self,
        kind: &letter::Kind,
        look: &Look,
    ) -> Result<Built, sqlx::Error> {
        let about = self.sample(kind).await?;
        Ok(letter::build(
            kind,
            &look.look,
            look.own_html.as_deref(),
            &look.words,
            &about,
        ))
    }

    /// Send the owner the letter as `look` makes it, to the recipients of the email channel.
    pub async fn test_letter(
        &self,
        channel: i64,
        kind: &letter::Kind,
        look: &Look,
        by: &str,
    ) -> Result<TestOutcome, ChangeError> {
        self.not_held().await?;
        let channel = store::channel(&self.pool, channel)
            .await?
            .filter(usable)
            .ok_or(ChangeError::NotFound)?;
        self.admit_test(by)?;
        let to: Vec<Mailbox> = checked_of(&channel)
            .list("to")
            .iter()
            .filter_map(|t| Mailbox::parse(t).ok())
            .collect();
        let started = Instant::now();
        let built = self.preview_letter(kind, look).await?;
        let known = self.known().await;
        let handed = if to.is_empty() {
            Handed::Not("The channel has no recipients.".into())
        } else {
            let stop = "https://requests.example.org/requests/updates#email".to_string();
            self.hand_over(&channel, to, built, stop, &known).await
        };
        Ok(TestOutcome {
            ok: handed == Handed::Taken,
            status: None,
            detail: match handed {
                Handed::Taken => "Sent to the channel's recipients".into(),
                Handed::Not(words) => words,
                Handed::Unknown => "The mail server did not answer to the end".into(),
            },
            ms: i64::try_from(started.elapsed().as_millis()).unwrap_or(i64::MAX),
            delivery: None,
        })
    }
}

/// The rules as the owner's form gives them.
pub fn rules_of(
    revision: i64,
    server: Option<i64>,
    letters: Vec<String>,
    notices: Vec<String>,
    look: String,
    own_html: Option<String>,
    words: std::collections::BTreeMap<String, Words>,
) -> Rules {
    Rules {
        channel_id: server,
        letters,
        notices,
        look,
        own_html: own_html.filter(|t| !t.trim().is_empty()),
        words: Json(words),
        revision,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn update(stage: &str, kind: &str) -> Update {
        Update {
            id: 41,
            intent_id: 7,
            stage: stage.into(),
            happened_at: Utc::now(),
            kind: kind.into(),
            tmdb_id: 603,
            title: Some("A Title".into()),
            is_4k: false,
            episode_number: None,
            seasons: if kind == "show" {
                vec![0, 1, 2, 3]
            } else {
                vec![]
            },
            kept: if kind == "show" { vec![1] } else { vec![] },
            decision: None,
        }
    }

    fn due(update: Update) -> Due {
        Due {
            update,
            year: Some(1999),
            person: Some(" Sam ".into()),
            edition: Some("Director's cut".into()),
            sealed: vec![],
            origin: "https://requests.example.org/".into(),
        }
    }

    #[test]
    fn seasons_read_as_a_person_says_them() {
        for (seasons, words) in [
            (vec![], ""),
            (vec![0], "Specials"),
            (vec![2], "Season 2"),
            (vec![1, 2, 3], "Seasons 1, 2 and 3"),
            (vec![0, 1], "Specials and season 1"),
        ] {
            assert_eq!(seasons_in_words(&seasons), words);
        }
    }

    #[test]
    fn a_letter_names_the_title_its_part_and_the_page_that_shows_it() {
        let ready = about(&due(update("available", "movie")), String::new());
        assert_eq!(ready.title, "A Title (1999)");
        assert_eq!(ready.details, "Director's cut");
        assert_eq!(ready.person, "Sam");
        assert_eq!(ready.link, "https://requests.example.org/movie/603");
        assert_eq!(
            ready.stop,
            "https://requests.example.org/requests/updates#email"
        );
        let mut less = update("scopeChanged", "show");
        less.decision = Some("seasonLimit".into());
        less.is_4k = true;
        let less = about(
            &Due {
                edition: None,
                ..due(less)
            },
            String::new(),
        );
        assert_eq!(less.details, "Season 1 · 4K");
        assert_eq!(less.link, "https://requests.example.org/requests");
        assert_eq!(
            less.reason,
            "Only this part was approved: Season 1. You have reached your limit for this series."
        );
        assert_eq!(
            reason(&update("declined", "movie")),
            "The server owner said no to this request."
        );
        // A name of its own is not needed.
        let mut bare = due(update("approved", "movie"));
        bare.update.title = None;
        bare.year = None;
        bare.person = None;
        let bare = about(&bare, String::new());
        assert_eq!(
            (bare.title.as_str(), bare.person.as_str()),
            ("A movie", "you")
        );
    }

    #[test]
    fn an_approval_by_rule_has_a_rule_of_its_own() {
        let mut u = update("approved", "movie");
        assert_eq!(kind_of(&u).unwrap().id, "approved");
        u.decision = Some("automaticApproval".into());
        assert_eq!(kind_of(&u).unwrap().id, "automatic");
        assert!(kind_of(&update("downloading", "movie")).is_none());
    }

    #[test]
    fn rules_that_cannot_be_are_named_by_field() {
        let rules = |look: &str, own: Option<&str>, words| {
            rules_of(
                1,
                None,
                vec!["available".into()],
                vec![],
                look.into(),
                own.map(Into::into),
                words,
            )
        };
        assert!(checked_rules(&rules("poster", None, Default::default())).is_empty());
        assert!(checked_rules(&rules("own", None, Default::default())).contains_key("ownHtml"));
        // A template of no words is none.
        assert!(
            checked_rules(&rules("own", Some("  "), Default::default())).contains_key("ownHtml")
        );
        assert!(
            checked_rules(&rules("own", Some("<script>{{title}}"), Default::default()))
                .contains_key("ownHtml")
        );
        assert!(checked_rules(&rules("own", Some("{{title}}"), Default::default())).is_empty());
        assert!(checked_rules(&rules("glitter", None, Default::default())).contains_key("look"));
        let words = |kind: &str, subject: &str| {
            std::collections::BTreeMap::from([(
                kind.to_string(),
                Words {
                    subject: subject.into(),
                    ..Words::default()
                },
            )])
        };
        assert!(
            checked_rules(&rules("poster", None, words("available", "{{nope}}")))
                .contains_key("words.available.subject")
        );
        assert!(
            checked_rules(&rules("poster", None, words("nope", "x"))).contains_key("words.nope")
        );
        let mut bad = rules("poster", None, Default::default());
        bad.letters.push("downloading".into());
        assert!(checked_rules(&bad).contains_key("letters"));
    }

    #[test]
    fn a_letter_loads_a_poster_in_the_size_it_shows() {
        let small = "https://image.tmdb.org/t/p/w342/abc123.jpg";
        for stored in ["original", "w500", "w342"] {
            let url = format!("https://image.tmdb.org/t/p/{stored}/abc123.jpg");
            assert_eq!(letter_size(&url), small, "{stored}");
        }
        let other = "https://artworks.thetvdb.com/banners/posters/1.jpg";
        assert_eq!(letter_size(other), other);
        assert_eq!(letter_size("https://tracker.example/poster.jpg"), "");
    }
}
