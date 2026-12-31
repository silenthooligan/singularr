//! Apply the Native decision to a pasted release and the matching file of a selected title.
//! A sample, a different cut or an unclear identity cannot answer a replacement question.

use super::{HeldFile, file_name, held_release};
use serde_json::{Value, json};
use singularr_core::decision::{self, Holding, Judge, Offer, Status, Wanted};
use singularr_core::edition::EditionList;
use singularr_core::policy::{Lane, Policy};
use singularr_core::release::ParsedRelease;

pub(super) struct Preview<'a> {
    pub policy: &'a Policy,
    pub lane: &'a Lane,
    pub editions: &'a EditionList,
    pub files: &'a [HeldFile],
    pub namesakes: Vec<Option<i32>>,
    pub show: bool,
}

fn unknown(reason: &str) -> Value {
    json!({"decision": "unknown", "reason": reason})
}

impl Preview<'_> {
    pub(super) fn current(&self, release: &ParsedRelease) -> Value {
        let Some(first) = self.files.first() else {
            return unknown("No current file");
        };
        if first.kind != if self.show { "show" } else { "movie" } {
            return unknown("Different media type");
        }
        let episode = if self.show {
            let (Some(season), [ep]) = (release.season, release.episodes.as_slice()) else {
                return unknown("Single episode required");
            };
            Some((i32::from(season), i32::from(*ep)))
        } else {
            None
        };
        let cut = self.editions.read_release(release);
        let edition_of = |file: &HeldFile| {
            self.editions
                .read_text(&file.edition_label)
                .unwrap_or_else(|| self.editions.unmarked())
        };
        let mut matching = self.files.iter().filter(|file| match episode {
            Some((s, ep)) => file.season_number == Some(s) && file.episode_numbers.contains(&ep),
            None => edition_of(file).key == cut.key,
        });
        let Some(file) = matching.next() else {
            return unknown(if self.show {
                "No matching episode in preview"
            } else {
                "No matching edition in preview"
            });
        };
        if matching.next().is_some() {
            return unknown("Multiple matching files");
        }
        if self.show && file.episode_numbers.len() != 1 {
            return unknown("Shared episode file");
        }
        let edition = edition_of(file);
        if !self.show && decision::cuts_named(self.editions, &edition).len() > 1 {
            return unknown("Current edition unclear");
        }
        let (parsed, ctx) = held_release(file);
        if parsed.quality().is_none() {
            return unknown("Current quality unknown");
        }
        let held = singularr_core::policy::evaluate(self.policy, self.lane, &parsed, &ctx);
        let next = (held.rank.is_some() && held.score < self.lane.cutoff_score).then(|| {
            held.score
                .saturating_add(self.lane.upgrade_step)
                .max(self.lane.min_score)
        });
        let name = file_name(&file.relative_path);
        let holding = Holding::Files(vec![decision::HeldFile {
            name: name.clone(),
            parsed,
            ctx,
            edition,
        }]);
        let wanted = Wanted {
            title: file.title.clone(),
            year: file.year,
            namesake_years: self.namesakes.clone(),
            // The file is this title's: a release of it need not carry a show's year.
            known: Some(decision::Known {
                names: vec![decision::Name {
                    title: file.title.clone(),
                    namesakes: Some(Vec::new()),
                }],
                ..decision::Known::default()
            }),
            episode,
            language: file.original_language.clone(),
            tags: file.tags.clone(),
            ..Wanted::default()
        };
        let result = decision::assess_file(
            &Judge {
                wanted: &wanted,
                policy: self.policy,
                policy_hash: "preview",
                lane: self.lane,
                editions: self.editions,
                holding: &holding,
            },
            &Offer {
                name: release.raw.clone(),
                ..Offer::default()
            },
            release.clone(),
            None,
        );
        if result.identity.status != Status::Matched {
            return unknown(&result.identity.label);
        }
        let Some(reason) = result.reasons.first().or(result.outcome.as_ref()) else {
            return unknown("Decision unavailable");
        };
        let decision = match reason.code.as_str() {
            "better_score" | "better_quality" | "held_outside" if result.accepted => "upgrade",
            "not_better" | "lower_quality" | "cutoff_met" | "protected" | "not_in_profile"
            | "below_minimum" | "prerelease" => "keep",
            _ => "unknown",
        };
        json!({
            "file": name,
            "score": held.score,
            "rank": held.rank,
            "quality": held.quality,
            "sameRankTarget": next,
            "decision": decision,
            "reason": reason.label,
            "detail": reason.detail,
        })
    }
}
