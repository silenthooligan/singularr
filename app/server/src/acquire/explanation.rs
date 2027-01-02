//! The input to a Native choice, never an instruction to send. An offer here is the
//! evaluator's type. There is no connector key, provider document, account or link.
//! An id authenticates the exact bytes against a historical reference in a search.
//! Reads expire at 30 days. Successful saves prune expired rows and keep the latest 256.
use super::{
    failed,
    native::{self, DecisionView, PartView, ReasonView, Results},
};
use crate::core::error::{AppError, AppResult};
use crate::policy::{ActivePolicy, PolicySource, hash_text};
use serde::{Deserialize, Serialize};
use singularr_core::{
    decision::{self, Holding, Judge, Profile, Wanted},
    edition::EditionList,
    policy::{Lane, Policy},
};
use sqlx::PgPool;
use utoipa::ToSchema;

const VERSION: u8 = 1;
const MAX_BYTES: usize = 524_288;
/// The most releases one explanation keeps: a search lists every one, its explanation the best.
const MAX_OFFERS: usize = 500;
/// The most work of one replay: the size of the policy for each release and file.
const MAX_WORK: usize = 8 * 1024 * 1024;

/// A small reference for the interactive list, background run and journal.
#[derive(Clone, Debug, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct Explanation {
    version: u8,
    trigger: String,
    id: Option<String>,
    unavailable: Option<String>,
}

impl Explanation {
    pub(crate) fn missing(trigger: &str, reason: &str) -> Self {
        Self {
            version: VERSION,
            trigger: trigger.to_owned(),
            id: None,
            unavailable: Some(reason.to_owned()),
        }
    }
}

#[derive(Serialize, Deserialize)]
struct Input {
    offer: decision::Offer,
    automatic: bool,
    refused: Option<decision::Reason>,
}

/// Search coverage uses local outcome labels and counts. No transport ids or error bodies.
#[derive(Serialize, Deserialize, ToSchema)]
pub struct DecisionSource {
    name: String,
    status: String,
    returned: usize,
    /// Its releases after the best ones, which the explanation does not keep.
    omitted: usize,
}

impl From<&native::SourceResult> for DecisionSource {
    fn from(source: &native::SourceResult) -> Self {
        let status = match source.status.as_str() {
            "Answered"
            | "Access refused"
            | "Rate limited"
            | "Timed out"
            | "Unsupported"
            | "Unverified"
            | native::NOT_AUTOMATIC
            | "Source limit reached"
            | "Search deadline reached" => &source.status,
            _ => "Unavailable",
        };
        Self {
            name: source.name.clone(),
            status: status.into(),
            returned: source.returned,
            omitted: 0,
        }
    }
}

#[derive(Serialize, Deserialize)]
struct Snapshot {
    version: u8,
    trigger: String,
    source: String,
    sources: Vec<DecisionSource>,
    excluded_by_client: usize,
    library: String,
    revision: i64,
    checked_revision: i64,
    wanted: Wanted,
    policy: Policy,
    hash: String,
    lane: String,
    checked_lane: Option<Lane>,
    checked_hash: Option<String>,
    editions: EditionList,
    held: Holding,
    checked: Holding,
    inputs: Vec<Input>,
    expected: String,
}

/// Only the same source, candidate and holding facts that went into the actual choice.
pub(crate) struct Search<'a> {
    pub trigger: &'a str,
    pub excluded_by_client: usize,
    pub source: &'a str,
    pub library: &'a str,
    pub revision: i64,
    pub checked_revision: i64,
    pub judge: Judge<'a>,
    pub checked_profile: Option<Profile<'a>>,
    pub checked: &'a Holding,
    pub results: &'a Results,
    pub decision: &'a DecisionView,
}

#[derive(Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
struct DecisionOffer {
    name: String,
    source: String,
    automatic: bool,
    priority: u8,
    seeders: Option<u32>,
    minimum_seeders: u32,
    identity: String,
    edition: Option<String>,
    quality: Option<String>,
    rank: Option<usize>,
    score: Option<i32>,
    floor: Option<i32>,
    parts: Vec<PartView>,
    reasons: Vec<ReasonView>,
    outcome: Option<ReasonView>,
    accepted: bool,
}

#[derive(Serialize, ToSchema)]
struct DecisionFile {
    name: String,
    edition: String,
    quality: Option<String>,
    score: i32,
}

/// Offer numbers always refer to the original order, including in a preview.
#[derive(Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub(crate) struct DecisionAssessment {
    policy_hash: String,
    profile: String,
    minimum_score: i32,
    minimum_gain: i32,
    cutoff_score: i32,
    cutoff_quality: Option<String>,
    holding: String,
    files: Vec<DecisionFile>,
    offers: Vec<DecisionOffer>,
    decision: DecisionView,
}

pub(crate) fn assessment(
    judge: &Judge<'_>,
    results: &Results,
    decision: DecisionView,
) -> DecisionAssessment {
    assessed(judge, &results.offers, decision)
}

fn assessed(
    judge: &Judge<'_>,
    offers: &[native::Found],
    decision: DecisionView,
) -> DecisionAssessment {
    let lane = judge.lane;
    let (holding, files) = match judge.holding {
        Holding::Nothing => ("none", vec![]),
        Holding::Unread => ("unread", vec![]),
        Holding::Files(files) => (
            "files",
            files
                .iter()
                .map(|f| {
                    let v = singularr_core::policy::evaluate(judge.policy, lane, &f.parsed, &f.ctx);
                    DecisionFile {
                        name: f.name.clone(),
                        edition: f.edition.label.clone(),
                        quality: v.quality,
                        score: v.score,
                    }
                })
                .collect(),
        ),
    };
    DecisionAssessment {
        policy_hash: judge.policy_hash.to_owned(),
        profile: lane.id.clone(),
        minimum_score: lane.min_score,
        minimum_gain: lane.upgrade_step,
        cutoff_score: lane.cutoff_score,
        cutoff_quality: lane.cutoff_quality.clone(),
        holding: holding.into(),
        files,
        decision,
        offers: offers
            .iter()
            .map(|f| {
                let v = native::offer_view(f);
                DecisionOffer {
                    name: v.name,
                    source: v.source,
                    automatic: f.automatic,
                    priority: v.priority,
                    seeders: v.seeders,
                    minimum_seeders: f.candidate.offer.minimum_seeders,
                    identity: v.identity,
                    edition: v.edition,
                    quality: v.quality,
                    rank: f.candidate.rank,
                    score: v.score,
                    floor: f.candidate.floor,
                    parts: v.parts,
                    reasons: v.reasons,
                    outcome: v.outcome,
                    accepted: v.accepted,
                }
            })
            .collect(),
    }
}

impl Snapshot {
    fn assess(&self, proposal: Option<&ActivePolicy>) -> Option<DecisionAssessment> {
        let (policy, hash) = proposal.map_or((&self.policy, &self.hash), |p| (&p.policy, &p.hash));
        let lane = policy.lane(&self.lane)?;
        let judge = Judge {
            wanted: &self.wanted,
            policy,
            policy_hash: hash,
            lane,
            editions: &self.editions,
            holding: &self.held,
        };
        let mut results = Results::default();
        for input in &self.inputs {
            results.offers.push(native::Found {
                source: input.offer.source.clone(),
                automatic: input.automatic,
                connector: String::new(),
                indexer: 0,
                release: String::new(),
                protocol: None,
                candidate: decision::assess(&judge, &input.offer),
            });
        }
        decision::settle(results.offers.iter_mut().map(|f| &mut f.candidate));
        for (found, input) in results.offers.iter_mut().zip(&self.inputs) {
            if let Some(reason) = &input.refused {
                found.candidate.reasons.insert(0, reason.clone());
                found.candidate.accepted = false;
            }
        }
        let profile = if proposal.is_some() {
            Some(Profile { lane, policy: hash })
        } else {
            self.checked_lane
                .as_ref()
                .zip(self.checked_hash.as_deref())
                .map(|(lane, policy)| Profile { lane, policy })
        };
        let choice = native::decide(
            &results,
            profile,
            &self.checked,
            self.revision,
            self.checked_revision,
        );
        Some(assessment(&judge, &results, choice))
    }
}

// Even a typed title or flag can be an upstream URL. Reject the whole input,
// since editing text could change a rule match. Check object keys as well as values.
pub(crate) fn safe(value: &serde_json::Value) -> bool {
    use crate::core::safe_label as text;
    match value {
        serde_json::Value::String(s) => text(s),
        serde_json::Value::Array(a) => a.iter().all(safe),
        serde_json::Value::Object(m) => m.iter().all(|(k, v)| text(k) && safe(v)),
        _ => true,
    }
}

/// Before writing the compact journal, remove unsafe text at its leaves.
/// Keep request, act and decision identities even if upstream labels are unsafe.
pub(crate) fn protect_journal(value: &mut serde_json::Value) {
    match value {
        serde_json::Value::Object(fields) => fields.values_mut().for_each(protect_journal),
        serde_json::Value::Array(items) => items.iter_mut().for_each(protect_journal),
        serde_json::Value::String(_) if !safe(value) => *value = serde_json::Value::Null,
        _ => {}
    }
}

fn digest(a: &DecisionAssessment) -> Option<String> {
    serde_json::to_string(a).ok().map(|s| hash_text(&s))
}

// A short input can repeat long rule descriptions for every candidate. Bound
// that product before evaluating a preview or copying parts into history.
fn within_budget(policy: &Policy, offers: usize, holding: &Holding) -> bool {
    affordable(policy, holding).is_some_and(|most| offers <= most)
}

/// How many releases a replay of this policy can judge. None: not even the files it holds.
fn affordable(policy: &Policy, holding: &Holding) -> Option<usize> {
    let files = match holding {
        Holding::Files(f) => f.len(),
        _ => 0,
    };
    let size = serde_json::to_vec(policy).ok()?.len().max(1);
    let rows = MAX_WORK / size;
    (rows > 0).then(|| rows.checked_sub(files))?
}

/// The best releases, as many as an explanation can hold. None: the chosen one would not be there.
fn kept<'a>(s: &Search<'a>) -> Option<&'a [native::Found]> {
    let offers = &s.results.offers;
    let most = affordable(s.judge.policy, s.judge.holding)?.min(MAX_OFFERS);
    let kept = &offers[..offers.len().min(most)];
    s.decision
        .offer
        .is_none_or(|chosen| chosen < kept.len())
        .then_some(kept)
}

/// The search as it is stored: with the best releases that fit, always the chosen one.
fn encode(s: &Search<'_>) -> Result<String, &'static str> {
    let mut kept = kept(s).ok_or("sizeLimit")?;
    loop {
        let text = written(s, kept)?;
        if text.len() <= MAX_BYTES {
            return Ok(text);
        }
        // Long names, or a long policy beside them: as many as the size allows, and a few less.
        let fewer = kept.len() * MAX_BYTES / text.len() * 9 / 10;
        if fewer == 0 || s.decision.offer.is_some_and(|chosen| chosen >= fewer) {
            return Err("sizeLimit");
        }
        kept = &kept[..fewer];
    }
}

fn written(s: &Search<'_>, kept: &[native::Found]) -> Result<String, &'static str> {
    let judge = &s.judge;
    let original = assessed(judge, kept, s.decision.clone());
    let mut sources: Vec<DecisionSource> =
        s.results.sources.iter().map(DecisionSource::from).collect();
    for left in &s.results.offers[kept.len()..] {
        let of = |r: &native::SourceResult| {
            r.connector == left.connector && r.indexer == Some(left.indexer)
        };
        if let Some(n) = s.results.sources.iter().position(of) {
            sources[n].omitted += 1;
        }
    }
    let snapshot = Snapshot {
        version: VERSION,
        trigger: s.trigger.into(),
        source: s.source.into(),
        sources,
        excluded_by_client: s.excluded_by_client,
        library: s.library.into(),
        revision: s.revision,
        checked_revision: s.checked_revision,
        wanted: judge.wanted.clone(),
        policy: judge.policy.clone(),
        hash: judge.policy_hash.into(),
        lane: judge.lane.id.clone(),
        checked_lane: s.checked_profile.map(|p| p.lane.clone()),
        checked_hash: s.checked_profile.map(|p| p.policy.to_owned()),
        editions: judge.editions.clone(),
        held: judge.holding.clone(),
        checked: s.checked.clone(),
        inputs: kept
            .iter()
            .map(|f| Input {
                offer: f.candidate.offer.clone(),
                automatic: f.automatic,
                refused: f
                    .candidate
                    .reasons
                    .iter()
                    .find(|r| r.code == failed::CODE)
                    .cloned(),
            })
            .collect(),
        expected: digest(&original).ok_or("unreadable")?,
    };
    let text = serde_json::to_string(&snapshot).map_err(|_| "unreadable")?;
    if !safe(&serde_json::from_str(&text).map_err(|_| "unreadable")?) {
        return Err("unsafeText");
    }
    Ok(text)
}

pub(crate) async fn remember(pool: &PgPool, s: Search<'_>) -> Explanation {
    let text = match encode(&s) {
        Ok(t) => t,
        Err(reason) => return Explanation::missing(s.trigger, reason),
    };
    let id = hash_text(&text);
    if !matches!(
        tokio::time::timeout(std::time::Duration::from_secs(1), save(pool, &id, &text)).await,
        Ok(Ok(()))
    ) {
        return Explanation::missing(s.trigger, "storageUnavailable");
    }
    Explanation {
        version: VERSION,
        trigger: s.trigger.to_owned(),
        id: Some(id),
        unavailable: None,
    }
}

async fn save(pool: &PgPool, id: &str, text: &str) -> Result<(), sqlx::Error> {
    let mut tx = pool.begin().await?;
    sqlx::query("SET LOCAL lock_timeout = '250ms'")
        .execute(&mut *tx)
        .await?;
    sqlx::query("SET LOCAL statement_timeout = '500ms'")
        .execute(&mut *tx)
        .await?;
    // Serialize just the small history update to bound concurrent writers as well.
    sqlx::query("SELECT pg_advisory_xact_lock(hashtext('native_decisions'))")
        .execute(&mut *tx)
        .await?;
    sqlx::query(
        "INSERT INTO native_decisions(id,evidence) VALUES ($1,$2)
                 ON CONFLICT (id) DO UPDATE SET recorded_at=clock_timestamp()",
    )
    .bind(id)
    .bind(text)
    .execute(&mut *tx)
    .await?;
    sqlx::query("DELETE FROM native_decisions WHERE recorded_at < now() - interval '30 days'
                 OR id IN (SELECT id FROM native_decisions ORDER BY recorded_at DESC, id OFFSET 256)")
        .execute(&mut *tx).await?;
    tx.commit().await
}

#[derive(Serialize, ToSchema, Default)]
#[serde(rename_all = "camelCase")]
pub struct Replay {
    version: u8,
    unavailable: Option<String>,
    trigger: Option<String>,
    source: Option<String>,
    sources: Vec<DecisionSource>,
    excluded_by_client: Option<usize>,
    library: Option<String>,
    title: Option<String>,
    edition: Option<String>,
    season: Option<i32>,
    episode: Option<i32>,
    revision: Option<i64>,
    checked_revision: Option<i64>,
    checked_profile: Option<String>,
    checked_policy_hash: Option<String>,
    holding_changed: Option<bool>,
    historical: Option<DecisionAssessment>,
    preview: Option<DecisionAssessment>,
    preview_unavailable: Option<String>,
}

/// Evaluate only the frozen set. No engine, search slots, grants or send path here.
pub async fn replay(pool: &PgPool, id: &str, proposed: Option<&str>) -> AppResult<Replay> {
    let missing = |reason: &str| Replay {
        version: VERSION,
        unavailable: Some(reason.into()),
        ..Replay::default()
    };
    if id.len() != 64 || !id.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Err(AppError::bad_request("Invalid decision reference."));
    }
    let Some(text):Option<String>=sqlx::query_scalar(
        "SELECT evidence FROM native_decisions WHERE id=$1 AND recorded_at >= now() - interval '30 days'")
        .bind(id).fetch_optional(pool).await? else{return Ok(missing("missingOrExpired"))};
    if hash_text(&text) != id {
        return Ok(missing("changedEvidence"));
    }
    if !serde_json::from_str::<serde_json::Value>(&text).is_ok_and(|v| safe(&v)) {
        return Ok(missing("unsafeOrUnreadable"));
    }
    let Ok(s) = serde_json::from_str::<Snapshot>(&text) else {
        return Ok(missing("incompleteEvidence"));
    };
    if s.version != VERSION {
        return Ok(missing("unsupportedVersion"));
    }
    if !within_budget(&s.policy, s.inputs.len(), &s.held) {
        return Ok(missing("sizeLimit"));
    }
    let Some(history) = s.assess(None) else {
        return Ok(missing("missingProfile"));
    };
    if digest(&history).as_ref() != Some(&s.expected) {
        // A trimmed source may have supplied identity evidence, or the evaluator changed.
        return Ok(missing("cannotReproduce"));
    }
    let mut preview = None;
    let mut preview_unavailable = None;
    if let Some(input) = proposed {
        if input.len() > MAX_BYTES {
            return Err(AppError::bad_request("Proposed policy is too large."));
        }
        let policy = ActivePolicy::from_text(input, PolicySource::Builtin)
            .map_err(|_| AppError::bad_request("Invalid proposed policy."))?;
        if within_budget(&policy.policy, s.inputs.len(), &s.held) {
            preview = s.assess(Some(&policy));
            if preview.is_none() {
                preview_unavailable = Some("missingProfile".to_owned())
            }
        } else {
            preview_unavailable = Some("sizeLimit".into());
        }
    }
    Ok(Replay {
        version: VERSION,
        unavailable: None,
        trigger: Some(s.trigger),
        source: Some(s.source),
        sources: s.sources,
        excluded_by_client: Some(s.excluded_by_client),
        library: Some(s.library),
        title: Some(s.wanted.title),
        edition: s.wanted.edition,
        season: s.wanted.episode.map(|e| e.0),
        episode: s.wanted.episode.map(|e| e.1),
        revision: Some(s.revision),
        checked_revision: Some(s.checked_revision),
        checked_profile: s.checked_lane.map(|l| l.id),
        checked_policy_hash: s.checked_hash,
        holding_changed: Some(s.held.fingerprint() != s.checked.fingerprint()),
        historical: Some(history),
        preview,
        preview_unavailable,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_local_source_outcomes_and_bounded_policy_work_replay() {
        let mut source = native::SourceResult {
            name: "Feed".into(),
            connector: "private".into(),
            indexer: Some(77),
            status: native::NOT_AUTOMATIC.into(),
            returned: 0,
            more: false,
        };
        let automatic = serde_json::to_value(DecisionSource::from(&source)).unwrap();
        assert_eq!(automatic["status"], native::NOT_AUTOMATIC);
        assert!(automatic.get("indexer").is_none() && automatic.get("connector").is_none());
        source.status = "Answered".into();
        source.returned = 1;
        assert_eq!(DecisionSource::from(&source).returned, 1);
        source.status = "raw error".into();
        assert_eq!(DecisionSource::from(&source).status, "Unavailable");
        let mut policy = ActivePolicy::builtin().policy;
        assert!(within_budget(&policy, 200, &Holding::Nothing));
        policy.traits[0].why = "x".repeat(256 * 1024);
        assert!(!within_budget(&policy, 200, &Holding::Nothing));
    }

    #[test]
    fn typed_offers_are_still_untrusted() {
        assert!(safe(&serde_json::json!([
            "Face/Off",
            "Action / Adventure",
            "S01E02"
        ])));
        for text in [
            "https://feed.invalid/link",
            "magnet:?xt=opaque",
            "private?sig=hidden",
            "token=hidden",
            "Authorization: Bearer hidden",
            "ApiKey: hidden",
            "/mnt/private/file",
            "Cut C:/Users/fixture/movie.mkv",
            "Cut /srv/private/movie.mkv",
            "Cut token = fixture",
            "Cut COOKIE : fixture",
            "Cut (\\\\server\\fixture)",
            "https%3A%2F%2Fexample",
            "file?x=one&y=two",
        ] {
            let mut journal = serde_json::json!({"request":7,"offers":[{"name":text}]});
            assert!(!safe(&journal));
            protect_journal(&mut journal);
            assert!(journal["offers"][0]["name"].is_null());
            assert_eq!(journal["request"], 7);
        }
    }

    /// A search lists every release. Its explanation keeps the best that fit, says how many of
    /// each source it left out, and can be judged again.
    #[test]
    fn a_long_list_keeps_an_explanation_of_its_best_releases() {
        let active = ActivePolicy::builtin();
        let wanted = Wanted {
            title: "Night Harbor".into(),
            tmdb: Some(4242),
            year: Some(2019),
            ..Wanted::default()
        };
        let held = Holding::Nothing;
        let judge = || Judge {
            wanted: &wanted,
            policy: &active.policy,
            policy_hash: &active.hash,
            lane: active.policy.lane("movies-hd").unwrap(),
            editions: EditionList::shipped(),
            holding: &held,
        };
        let listed = |count: usize, words: &str| {
            let mut results = Results::default();
            for n in 0..count {
                let offer = decision::Offer {
                    name: format!("Night.Harbor.2019.{words}1080p.BluRay.x265-G{n}"),
                    size: Some(10 << 30),
                    source: "Recorded".into(),
                    priority: 10,
                    tmdb: Some(4242),
                    ..Default::default()
                };
                results.offers.push(native::Found {
                    source: offer.source.clone(),
                    connector: "feed".into(),
                    indexer: 1,
                    release: format!("{n}"),
                    protocol: None,
                    automatic: true,
                    candidate: decision::assess(&judge(), &offer),
                });
            }
            results.sources.push(native::SourceResult {
                name: "Recorded".into(),
                connector: "feed".into(),
                indexer: Some(1),
                status: "Answered".into(),
                returned: count,
                more: false,
            });
            native::order(&mut results);
            results
        };
        let stored = |results: &Results, chosen: Option<usize>| {
            let mut choice = native::decide(
                results,
                Some(Profile {
                    lane: judge().lane,
                    policy: &active.hash,
                }),
                &held,
                1,
                1,
            );
            choice.offer = chosen;
            encode(&Search {
                trigger: "interactive",
                excluded_by_client: 0,
                source: "prowlarr",
                library: "films",
                revision: 1,
                checked_revision: 1,
                judge: judge(),
                checked_profile: None,
                checked: &held,
                results,
                decision: &choice,
            })
        };
        // Short names: as many as a replay may judge. Long ones: as many as the store takes.
        for words in [String::new(), "Word.".repeat(190)] {
            let results = listed(700, &words);
            let text = stored(&results, Some(0)).unwrap();
            assert!(text.len() <= MAX_BYTES);
            let snapshot: Snapshot = serde_json::from_str(&text).unwrap();
            let kept = snapshot.inputs.len();
            assert!((50..=MAX_OFFERS).contains(&kept), "{kept}");
            assert_eq!(snapshot.sources[0].returned, 700);
            assert_eq!(snapshot.sources[0].omitted, 700 - kept);
            for (input, found) in snapshot.inputs.iter().zip(&results.offers) {
                assert_eq!(input.offer.name, found.candidate.offer.name);
            }
            // Without the release that was chosen there is nothing to explain.
            assert_eq!(stored(&results, Some(699)), Err("sizeLimit"));
        }
    }

    #[test]
    fn the_same_tied_offers_reproduce_across_triggers_without_transport_fields() {
        let active = ActivePolicy::builtin();
        let policy = &active.policy;
        let lane = policy.lane("movies-hd").unwrap();
        let wanted = Wanted {
            title: "Night Harbor".into(),
            tmdb: Some(4242),
            year: Some(2019),
            ..Wanted::default()
        };
        let editions = EditionList::shipped();
        let offer = decision::Offer {
            name: "Night.Harbor.2019.1080p.BluRay.x265-GRP".into(),
            size: Some(10 << 30),
            source: "Recorded".into(),
            priority: 10,
            tmdb: Some(4242),
            ..Default::default()
        };
        let held = Holding::Nothing;
        let judge = || Judge {
            wanted: &wanted,
            policy,
            policy_hash: &active.hash,
            lane,
            editions,
            holding: &held,
        };
        let mut results = Results::default();
        for i in 0..3 {
            results.offers.push(native::Found {
                source: offer.source.clone(),
                connector: "private-connector".into(),
                indexer: 1,
                release: format!("https://private.invalid/?key={i}"),
                protocol: None,
                automatic: i != 0,
                candidate: decision::assess(&judge(), &offer),
            });
        }
        decision::settle(results.offers.iter_mut().map(|f| &mut f.candidate));
        let checked = Some(Profile {
            lane,
            policy: &active.hash,
        });
        let choice = native::decide(&results, checked, &held, 1, 1);
        assert_eq!(choice.offer, Some(1));
        for trigger in ["interactive", "automatic", "request", "retry"] {
            let search = Search {
                trigger,
                excluded_by_client: 0,
                source: "collected",
                library: "films",
                revision: 1,
                checked_revision: 1,
                judge: judge(),
                checked_profile: checked,
                checked: &held,
                results: &results,
                decision: &choice,
            };
            let text = encode(&search).unwrap();
            assert!(!text.contains("private.invalid") && !text.contains("private-connector"));
            let mut snapshot: Snapshot = serde_json::from_str(&text).unwrap();
            assert_eq!(snapshot.trigger, trigger);
            let answer = snapshot.assess(None).unwrap();
            assert_eq!(digest(&answer).unwrap(), snapshot.expected);
            assert_eq!(answer.decision.offer, Some(1));
            assert!(!answer.offers[0].automatic);
            assert_eq!(answer.minimum_gain, 50);
            // The history keeps stable indices, even when a proposed codec
            // rule changes which failed offer would have ranked first.
            if trigger == "retry" {
                let failed = decision::Reason {
                    kind: decision::Kind::Source,
                    code: failed::CODE.into(),
                    label: "Failed".into(),
                    detail: None,
                };
                snapshot.inputs[1].refused = Some(failed.clone());
                snapshot.inputs[2].refused = Some(failed);
                snapshot.inputs[2].offer.name = "Night.Harbor.2019.1080p.BluRay.x264-GRP".into();
                let mut proposal = ActivePolicy::builtin();
                proposal
                    .policy
                    .lanes
                    .iter_mut()
                    .find(|p| p.id == lane.id)
                    .unwrap()
                    .points
                    .insert("video.hevc".into(), -100);
                proposal.hash = "proposed".into();
                assert_eq!(snapshot.assess(None).unwrap().decision.offer, Some(1));
                assert_eq!(
                    snapshot.assess(Some(&proposal)).unwrap().decision.offer,
                    Some(2)
                );
                continue;
            }
            snapshot.checked_hash = Some("changed".into());
            let changed = snapshot.assess(None).unwrap();
            assert_eq!(changed.decision.reason.code, "profile_changed");
            assert_ne!(digest(&changed).unwrap(), snapshot.expected);
        }
    }
}
