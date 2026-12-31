//! A person's own devices are told about their own requests: the device part of
//! [`super::request_mail`]'s updates. The queue is `requests::store::devices`.
//!
//! - Whose device it is, whether they still have access and what the update says are read again
//!   just before the send. Nothing is locked while a push service answers.
//! - A second send of one notice replaces the first on the device, so an attempt that was cut off
//!   is made again.
use super::*;
use crate::requests::store::devices::{self, Address, Claimed};
use crate::requests::store::updates::Update;
use singularr_platform::push::Shown;

/// Notices one round sends at most.
const DEVICE_ROUND: usize = 50;
/// Seconds after a failed attempt before the next. After the last the notice is given up.
const DEVICE_RETRY: [i64; 5] = [60, 300, 1800, 7200, 21_600];

/// What a device shows, and the page a tap opens.
#[derive(Debug, PartialEq, Eq)]
struct Words {
    title: String,
    body: String,
    path: String,
    tag: String,
    urgent: bool,
}

fn words(update: Option<&Update>) -> Words {
    let Some(u) = update else {
        return Words {
            title: "Notifications are on".into(),
            body: "This device is told when a request is answered and when a title is ready."
                .into(),
            path: "requests/updates".into(),
            tag: "test".into(),
            urgent: true,
        };
    };
    let ready = u.stage == "available";
    Words {
        title: u.headline().into(),
        body: match u.stage.as_str() {
            "declined" | "scopeChanged" => format!("{}. {}", u.subject(), u.summary()),
            _ => u.subject(),
        },
        path: if ready {
            let kind = if u.kind == "show" { "show" } else { "movie" };
            let format = if u.is_4k { "?format=4k" } else { "" };
            format!("{kind}/{}{format}", u.tmdb_id)
        } else {
            "requests/updates".into()
        },
        tag: format!("u-{}", u.id),
        urgent: false,
    }
}

/// What a notice's send came to.
enum Sent {
    Done,
    /// The push service refused it for good.
    Refused,
    /// The device is off at its push service.
    Gone,
    /// No answer, or one that asks to come back.
    Later,
}

fn judged(attempt: &Attempt) -> Sent {
    match attempt.status {
        _ if attempt.ok => Sent::Done,
        status if device::gone(ChannelType::Push, status) => Sent::Gone,
        Some(408 | 429 | 500..=599) => Sent::Later,
        Some(_) => Sent::Refused,
        None if attempt.refused => Sent::Refused,
        None => Sent::Later,
    }
}

impl Notifier {
    /// The device and the words of a notice, as they are now. None: nothing is sent, because the
    /// person's access ended or a later update says more. `Err(())`: the workspace is held.
    async fn device_notice(
        &self,
        claimed: &Claimed,
    ) -> Result<Result<Option<(Address, Words)>, ()>, sqlx::Error> {
        let mut tx = self.pool.begin().await?;
        if !request_mail::lock_access(&mut tx, claimed.account).await? {
            return Ok(Err(()));
        }
        let Some(address) = devices::address(&mut tx, claimed.device_id).await? else {
            return Ok(Ok(None));
        };
        let words = match claimed.update_id {
            None => Some(words(None)),
            Some(id) => devices::told(&mut tx, id)
                .await?
                .map(|update| words(Some(&update))),
        };
        tx.commit().await?;
        Ok(Ok(words.map(|words| (address, words))))
    }

    /// Send one notice to one device, listed in the way out for this message alone.
    async fn send_to_device(
        &self,
        device: i64,
        address: &Address,
        words: &Words,
        known: &Known,
    ) -> Attempt {
        let notice = match device::sealed_for(
            device::To {
                endpoint: &address.endpoint,
                p256dh: &address.p256dh,
                auth: &address.auth,
                origin: &address.origin,
            },
            &Shown {
                title: &words.title,
                body: &words.body,
                path: &words.path,
                tag: &words.tag,
            },
            words.urgent,
        ) {
            Ok(notice) => notice,
            Err(why) => {
                return Attempt {
                    refused: true,
                    ..Attempt::failed(&why)
                };
            }
        };
        let key = format!("request-device:{device}");
        let waits = format!("notify:push:{key}");
        let listed = Target::new("notify:push:requests", &address.endpoint)
            .ok()
            .map(|target| {
                self.out.targets().put(&key, target.waiting_as(&waits));
                Listed {
                    out: self.out.clone(),
                    key: key.clone(),
                    waits,
                }
            });
        // The address came from a person, not from the owner: it is judged as a key's.
        let attempt = self
            .push(&notice, Scope::Key, known, &key, &mut Vec::new())
            .await;
        drop(listed);
        attempt
    }

    /// Send what waits for the devices of the people who ask. Returns how many it took.
    pub async fn send_device_notices(&self) -> Result<usize, sqlx::Error> {
        let start = Instant::now();
        let mut known = None;
        let mut taken = 0;
        while taken < DEVICE_ROUND && start.elapsed() < ROUND_BUDGET {
            let Some(claimed) = devices::claim(&self.pool).await? else {
                break;
            };
            taken += 1;
            let (address, words) = match self.device_notice(&claimed).await? {
                Ok(Some(found)) => found,
                Ok(None) => {
                    devices::ended(&self.pool, &claimed, None).await?;
                    continue;
                }
                Err(()) => break,
            };
            if known.is_none() {
                known = Some(self.known().await);
            }
            let Some(known) = known.as_ref() else { break };
            let attempt = self
                .send_to_device(claimed.device_id, &address, &words, known)
                .await;
            let step = usize::try_from(claimed.attempts - 1).unwrap_or(usize::MAX);
            match (judged(&attempt), DEVICE_RETRY.get(step)) {
                (Sent::Done, _) => devices::ended(&self.pool, &claimed, Some(true)).await?,
                (Sent::Gone, _) => {
                    devices::gone(&self.pool, claimed.device_id, &address.endpoint).await?;
                }
                (Sent::Later, Some(seconds)) => {
                    devices::again(&self.pool, claimed.id, *seconds).await?;
                }
                (Sent::Later | Sent::Refused, _) => {
                    tracing::warn!(
                        device = claimed.device_id,
                        status = attempt.status,
                        "a notice for a viewer's device was given up"
                    );
                    devices::ended(&self.pool, &claimed, Some(false)).await?;
                }
            }
        }
        Ok(taken)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn update(stage: &str, kind: &str, is_4k: bool) -> Update {
        Update {
            id: 41,
            intent_id: 7,
            stage: stage.into(),
            happened_at: Utc::now(),
            kind: kind.into(),
            tmdb_id: 603,
            title: Some("A Title".into()),
            is_4k,
            episode_number: None,
            seasons: if kind == "show" { vec![1, 2] } else { vec![] },
            kept: if kind == "show" { vec![1] } else { vec![] },
            decision: Some("rollingLimit".into()),
        }
    }

    #[test]
    fn a_notice_says_what_happened_and_opens_the_page_that_shows_it() {
        let ready = words(Some(&update("available", "movie", true)));
        assert_eq!(ready.title, "Ready to watch");
        assert_eq!(ready.body, "A Title · 4K");
        assert_eq!(ready.path, "movie/603?format=4k");
        assert_eq!(ready.tag, "u-41");
        let less = words(Some(&update("scopeChanged", "show", false)));
        assert_eq!(less.title, "Some seasons were left out");
        assert!(less.body.starts_with("A Title · S01, S02 · HD. Kept S01."));
        assert_eq!(less.path, "requests/updates");
        assert_eq!(words(None).tag, "test");
        // Each is a notice a device's service worker accepts.
        for w in [ready, less, words(None)] {
            let shown = Shown {
                title: &w.title,
                body: &w.body,
                path: &w.path,
                tag: &w.tag,
            };
            assert!(shown.bytes().is_ok(), "{w:?}");
        }
    }

    #[test]
    fn a_device_that_is_gone_is_let_go_and_a_busy_service_is_asked_again() {
        let answered = |status| Attempt {
            ok: status == 201,
            status: Some(status),
            detail: String::new(),
            ms: 0,
            refused: false,
        };
        assert!(matches!(judged(&answered(201)), Sent::Done));
        for status in [404, 410] {
            assert!(matches!(judged(&answered(status)), Sent::Gone));
        }
        for status in [429, 500, 503] {
            assert!(matches!(judged(&answered(status)), Sent::Later));
        }
        for status in [400, 403, 413] {
            assert!(matches!(judged(&answered(status)), Sent::Refused));
        }
        assert!(matches!(judged(&Attempt::failed("No answer")), Sent::Later));
        let kept = Attempt {
            refused: true,
            ..Attempt::failed("Address not allowed")
        };
        assert!(matches!(judged(&kept), Sent::Refused));
        // Given up within a day: a push service keeps nothing longer.
        assert!(DEVICE_RETRY.iter().sum::<i64>() < i64::from(device::KEPT_SECS));
    }
}
