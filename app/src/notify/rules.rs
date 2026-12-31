//! What else narrows a channel beside its events and kinds, and when it is told. Pure: the
//! database reckons the local time ([`super::store::held_until`]).
//!
//! - **Libraries**: only what happens in these. An event that names no library (a request, an
//!   integration) reaches the channel all the same.
//! - **People**: only the requests of these. Every other event reaches the channel all the same.
//! - **Quiet hours**: what happens between the two times waits for the second.
//! - **Once a day**: everything waits for one time of the day.
//!
//! What waited goes as one message; a single notification goes as itself. Problems, the events
//! about something that broke or that waits for someone, go at once unless the owner says no.

use super::model::{Errors, Tone, event, tone_of};
use chrono::NaiveTime;
use serde::{Deserialize, Serialize};
use serde_json::Value;

/// The libraries or people one channel names at most.
const NAMED: usize = 200;

/// Between these two times, on the installation's clock (`22:00`, `07:00`). They may lie on two
/// days.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, utoipa::ToSchema)]
#[serde(deny_unknown_fields)]
pub struct Quiet {
    pub from: String,
    pub to: String,
}

/// The rules of one channel.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase", default, deny_unknown_fields)]
pub struct Rules {
    /// The libraries it is told about, by id. None: every library.
    pub libraries: Vec<String>,
    /// The people whose requests it is told about, by the name on the request. None: everyone.
    pub people: Vec<String>,
    /// What happens in these hours waits until they end.
    pub quiet: Option<Quiet>,
    /// Everything waits for this time of the day (`08:00`) and goes as one message.
    pub daily: Option<String>,
    /// Problems go at once all the same.
    pub problems_now: bool,
}

impl Default for Rules {
    fn default() -> Rules {
        Rules {
            libraries: Vec::new(),
            people: Vec::new(),
            quiet: None,
            daily: None,
            problems_now: true,
        }
    }
}

/// A time of the day as it is stored: `08:00`.
fn time(text: &str) -> Result<String, String> {
    NaiveTime::parse_from_str(text.trim(), "%H:%M")
        .map(|t| t.format("%H:%M").to_string())
        .map_err(|_| "A time like 08:00".to_string())
}

/// Names without the empty ones and without one twice, in their order.
fn names(given: &[String]) -> Result<Vec<String>, String> {
    let mut out: Vec<String> = Vec::new();
    for name in given.iter().map(|n| n.trim()).filter(|n| !n.is_empty()) {
        if name.chars().count() > 200 || name.chars().any(char::is_control) {
            return Err("One line, at most 200 characters".to_string());
        }
        if !out.iter().any(|o| o == name) {
            out.push(name.to_string());
        }
    }
    if out.len() > NAMED {
        return Err(format!("At most {NAMED}"));
    }
    Ok(out)
}

impl Rules {
    /// The rules as they are stored. The errors are by key: `rules.quiet`, `rules.daily`.
    pub fn check(&self) -> Result<Rules, Errors> {
        let mut errors = Errors::new();
        let mut say = |key: &str, why: String| {
            errors.insert(format!("rules.{key}"), why);
        };
        let libraries = names(&self.libraries).unwrap_or_else(|why| {
            say("libraries", why);
            Vec::new()
        });
        let people = names(&self.people).unwrap_or_else(|why| {
            say("people", why);
            Vec::new()
        });
        let quiet = self
            .quiet
            .as_ref()
            .and_then(|q| match (time(&q.from), time(&q.to)) {
                (Ok(from), Ok(to)) if from == to => {
                    say("quiet", "Two different times".to_string());
                    None
                }
                (Ok(from), Ok(to)) => Some(Quiet { from, to }),
                (Err(why), _) | (_, Err(why)) => {
                    say("quiet", why);
                    None
                }
            });
        let daily = self.daily.as_deref().and_then(|at| match time(at) {
            Ok(at) => Some(at),
            Err(why) => {
                say("daily", why);
                None
            }
        });
        if quiet.is_some() && daily.is_some() {
            say("daily", "Quiet hours or once a day, not both".to_string());
        }
        if errors.is_empty() {
            Ok(Rules {
                libraries,
                people,
                quiet,
                daily,
                problems_now: self.problems_now,
            })
        } else {
            Err(errors)
        }
    }

    /// Whether it leaves out some libraries or people.
    pub fn narrows(&self) -> bool {
        !self.libraries.is_empty() || !self.people.is_empty()
    }

    /// Whether an event may wait at all.
    pub fn may_hold(&self) -> bool {
        self.quiet.is_some() || self.daily.is_some()
    }

    /// Whether this event waits while the channel is held: a problem does not, unless the owner
    /// wants it to.
    pub fn holds(&self, event: &str) -> bool {
        self.may_hold() && !(self.problems_now && tone_of(event) == Tone::Bad)
    }

    /// Whether the channel is told about an event with this journal body.
    pub fn lets_through(&self, id: &str, body: &Value) -> bool {
        let named = |key: &str| body.get(key).and_then(Value::as_str);
        let library = self.libraries.is_empty()
            || named("library").is_none_or(|l| self.libraries.iter().any(|x| x == l));
        let person = self.people.is_empty()
            || event(id).is_none_or(|e| e.group != "requests")
            || named("requested_by").is_none_or(|p| self.people.iter().any(|x| x == p));
        library && person
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn rules(value: Value) -> Rules {
        serde_json::from_value(value).unwrap()
    }

    #[test]
    fn a_channel_without_rules_hears_everything_at_once() {
        let r = rules(json!({}));
        assert_eq!(r, Rules::default());
        assert!(r.problems_now && !r.may_hold() && !r.holds("file.added"));
        assert!(r.lets_through("file.added", &json!({"library": "films"})));
    }

    #[test]
    fn times_are_read_and_the_two_ways_to_wait_exclude_each_other() {
        let ok = rules(
            json!({"quiet": {"from": "22:00", "to": " 7:05"}, "people": ["Sam", " ", "Sam"]}),
        )
        .check()
        .unwrap();
        assert_eq!(
            ok.quiet,
            Some(Quiet {
                from: "22:00".into(),
                to: "07:05".into()
            })
        );
        assert_eq!(ok.people, ["Sam"]);
        let why = |value: Value| rules(value).check().unwrap_err();
        assert_eq!(
            why(json!({"daily": "25:00"}))["rules.daily"],
            "A time like 08:00"
        );
        assert_eq!(
            why(json!({"quiet": {"from": "08:00", "to": "8:00"}}))["rules.quiet"],
            "Two different times"
        );
        assert_eq!(
            why(json!({"quiet": {"from": "22:00", "to": "07:00"}, "daily": "08:00"}))["rules.daily"],
            "Quiet hours or once a day, not both"
        );
        assert!(serde_json::from_value::<Rules>(json!({"hourly": true})).is_err());
    }

    #[test]
    fn libraries_and_people_narrow_only_what_names_them() {
        let r = rules(json!({"libraries": ["films"], "people": ["Sam"]}));
        assert!(r.lets_through("file.added", &json!({"library": "films"})));
        assert!(!r.lets_through("file.added", &json!({"library": "series"})));
        assert!(r.lets_through("integration.down", &json!({})));
        assert!(r.lets_through("request.created", &json!({"requested_by": "Sam"})));
        assert!(!r.lets_through("request.created", &json!({"requested_by": "Alex"})));
        // A run someone started is no request.
        assert!(r.lets_through("processing.sent", &json!({"requested_by": "sync"})));
    }

    #[test]
    fn a_problem_waits_only_when_the_owner_says_so() {
        let r = rules(json!({"daily": "08:00"}));
        assert!(r.holds("file.added") && !r.holds("integration.down"));
        let all = rules(json!({"daily": "08:00", "problemsNow": false}));
        assert!(all.holds("integration.down"));
    }
}
