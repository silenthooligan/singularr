//! Standard movie and whole-season submissions only. Keep receipt reads
//! independent so an interrupted acknowledgment never needs a second POST.
use super::Seerr;
use crate::core::outbound::{
    Body, BodyRule, Calls, Class, Method, OutRequest, SendCheck, expect_ok,
};
use crate::engines::{EngineError, SiteReceipt, SiteScope, SiteSubmission};
use serde::Deserialize;
use serde_json::{Value, json};
use std::collections::BTreeMap;

mod recovery;
#[cfg(test)]
mod tests;

const PATH: &str = "/api/v1/request";
const MAX: usize = 100;

pub fn calls() -> Calls {
    let base = BodyRule::new()
        .id("/mediaId")
        .id("/userId")
        .equals("/is4k", json!(false));
    let movie = base
        .clone()
        .only("", &["mediaType", "mediaId", "userId", "is4k"])
        .equals("/mediaType", json!("movie"));
    let tv = base
        .only("", &["mediaType", "mediaId", "userId", "is4k", "seasons"])
        .equals("/mediaType", json!("tv"))
        .ids("/seasons", MAX);
    Calls::default()
        .act_with_query("request", Method::Post, PATH, movie, &[])
        .act_with_query("request", Method::Post, PATH, tv, &[])
}

fn valid_id(id: i64) -> bool {
    (1..=i64::from(i32::MAX)).contains(&id)
}

fn payload(request: &SiteSubmission) -> Option<Value> {
    if !valid_id(request.user_id) || !valid_id(request.tmdb_id) {
        return None;
    }
    let mut body = json!({"mediaType":"movie","mediaId":request.tmdb_id,"is4k":false,"userId":request.user_id});
    if let SiteScope::Seasons(seasons) = &request.scope {
        if seasons.is_empty()
            || seasons.len() > MAX
            || seasons[0] <= 0
            || !seasons.windows(2).all(|s| s[0] < s[1])
        {
            return None;
        }
        body["mediaType"] = json!("tv");
        body["seasons"] = json!(seasons);
    }
    Some(body)
}

// Require objects even if a positional array could fit the field order.
// Serde rejects duplicate named fields. Discard all other data, including
// account details, without copying any of them to an error message.
type Extra = BTreeMap<String, serde::de::IgnoredAny>;

#[derive(Deserialize)]
struct Number {
    id: i64,
    #[serde(flatten)]
    _extra: Extra,
}
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Media {
    tmdb_id: i64,
    media_type: String,
    #[serde(flatten)]
    _extra: Extra,
}
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Season {
    season_number: i32,
    status: Option<i32>,
    #[serde(flatten)]
    _extra: Extra,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Receipt {
    id: i64,
    created_at: Option<chrono::DateTime<chrono::Utc>>,
    status: i32,
    #[serde(rename = "type")]
    kind: String,
    is4k: bool,
    requested_by: Number,
    media: Media,
    #[serde(default)]
    seasons: Vec<Season>,
    #[serde(default, deserialize_with = "reported_count")]
    season_count: Option<usize>,
    #[serde(flatten)]
    _extra: Extra,
}

// Some versions omit the count. If supplied it must be an integer,
// including when the server returns an empty array for a movie.
fn reported_count<'de, D: serde::Deserializer<'de>>(d: D) -> Result<Option<usize>, D::Error> {
    usize::deserialize(d).map(Some)
}

impl Receipt {
    fn matches(&self, id: i64, request: &SiteSubmission) -> bool {
        let (kind, expected): (&str, &[i32]) = match &request.scope {
            SiteScope::Movie => ("movie", &[]),
            SiteScope::Seasons(values) => ("tv", values),
        };
        if self.id != id
            || self.is4k
            || self.requested_by.id != request.user_id
            || self.kind != kind
            || self.media.media_type != kind
            || self.media.tmdb_id != request.tmdb_id
            || !(1..=5).contains(&self.status)
            || self.seasons.len() != expected.len()
            || self.season_count.is_some_and(|n| n != self.seasons.len())
            || self
                .seasons
                .iter()
                .any(|s| s.status.is_some_and(|status| !(1..=5).contains(&status)))
        {
            return false;
        }
        let mut seasons: Vec<_> = self.seasons.iter().map(|s| s.season_number).collect();
        seasons.sort_unstable();
        seasons == expected
    }
}

impl Seerr {
    fn unverified(&self) -> EngineError {
        EngineError::Decode {
            engine: self.id.clone(),
            what: "request receipt",
            message: "The site did not confirm the request.".into(),
        }
    }

    pub(super) async fn submit(
        &self,
        request: &SiteSubmission,
        check: &dyn SendCheck,
    ) -> Result<i64, EngineError> {
        let body = payload(request).ok_or_else(|| EngineError::NotSent {
            engine: self.id.clone(),
            message: "Check the requester, title and season selection.".into(),
        })?;
        let url = self.url("/request");
        let out = OutRequest::post(&url, Body::Json(body.to_string()))
            .header("X-Api-Key", self.api_key.clone());
        let (_, site, class) = self.out.allowlist().classify(out.method, &url, &out.body)?;
        if site.label != self.id || class != Class::Act("request") {
            return Err(EngineError::NotSent {
                engine: self.id.clone(),
                message: "Check the request site address.".into(),
            });
        }
        let res = self.out.send_checked(out, check).await?;
        expect_ok(&url, &res)?;
        if res.status != 201 {
            return Err(self.unverified());
        }
        let number: Number = serde_json::from_slice(&res.body).map_err(|_| self.unverified())?;
        if !valid_id(number.id) {
            return Err(self.unverified());
        }
        Ok(number.id)
    }

    pub(super) async fn verify(
        &self,
        id: i64,
        request: &SiteSubmission,
    ) -> Result<SiteReceipt, EngineError> {
        self.verify_created(id, request, None).await
    }

    async fn verify_created(
        &self,
        id: i64,
        request: &SiteSubmission,
        created: Option<chrono::DateTime<chrono::Utc>>,
    ) -> Result<SiteReceipt, EngineError> {
        if !valid_id(id) || payload(request).is_none() {
            return Err(self.unverified());
        }
        let path = format!("/request/{id}");
        let (_, site, class) = self
            .out
            .allowlist()
            .classify(Method::Get, &self.url(&path), &Body::None)
            .map_err(|_| self.unverified())?;
        if site.label != self.id || class != Class::Read {
            return Err(self.unverified());
        }
        let res = self.fetch(&path).await.map_err(|_| self.unverified())?;
        if res.status != 200 {
            return Err(self.unverified());
        }
        let receipt: Receipt = serde_json::from_slice(&res.body).map_err(|_| self.unverified())?;
        if !receipt.matches(id, request) || (created.is_some() && receipt.created_at != created) {
            return Err(self.unverified());
        }
        Ok(SiteReceipt {
            request_status: receipt.status,
            season_statuses: receipt
                .seasons
                .into_iter()
                .map(|s| (s.season_number, s.status))
                .collect(),
        })
    }
}
