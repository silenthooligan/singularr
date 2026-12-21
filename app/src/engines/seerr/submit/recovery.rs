//! Reconcile an interrupted acknowledgment by reading this account only.
//! A matching title somewhere on the site is insufficient. Demand a
//! single new receipt, a stable predecessor and a separate read by id.
use super::*;
use crate::engines::{RequestSite, SiteRequestView};
use chrono::{DateTime, Duration, Utc};
use sha2::{Digest, Sha256};

const TAKE: u32 = 2;

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Info {
    page: u32,
    pages: u32,
    page_size: u32,
    results: u32,
    #[serde(flatten)]
    _extra: Extra,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Recent {
    page_info: Info,
    results: Vec<Receipt>,
    #[serde(flatten)]
    _extra: Extra,
}

type Entry = (i64, DateTime<Utc>);

impl Recent {
    fn valid(&self, user: i64) -> bool {
        let info = &self.page_info;
        let now = Utc::now();
        info.page == 1
            && info.page_size == TAKE
            && info.pages == info.results.div_ceil(TAKE)
            && self.results.len() == info.results.min(TAKE) as usize
            && self.results.iter().all(|r| {
                valid_id(r.id)
                    && r.requested_by.id == user
                    && r.created_at.is_some_and(|date| date <= now)
            })
            && self
                .results
                .windows(2)
                .all(|pair| pair[0].id > pair[1].id && pair[0].created_at >= pair[1].created_at)
    }

    fn entry(&self, index: usize) -> Option<Entry> {
        let row = self.results.get(index)?;
        Some((row.id, row.created_at?))
    }

    fn candidate(&self, before: &SiteRequestView, started: DateTime<Utc>) -> Option<Entry> {
        let (id, created) = self.entry(0)?;
        (self.page_info.results == before.total.checked_add(1)?
            && self.entry(1) == before.newest
            && created >= started
            && created.signed_duration_since(started) <= Duration::minutes(5)
            && self.results.first()?.matches(id, &before.request))
        .then_some((id, created))
    }
}

impl Seerr {
    pub(in crate::engines::seerr) fn endpoint(&self) -> String {
        hex::encode(Sha256::digest(self.url("/request").as_bytes()))
    }

    pub(in crate::engines::seerr) async fn same_account(&self, user: i64, plex: i64) -> bool {
        #[derive(Deserialize)]
        struct Account {
            id: i64,
            #[serde(rename = "plexId")]
            plex: Value,
            #[serde(flatten)]
            _extra: Extra,
        }

        if !valid_id(user) || plex <= 0 {
            return false;
        }
        let path = format!("/user/{user}");
        let Ok((_, host, Class::Read)) =
            self.out
                .allowlist()
                .classify(Method::Get, &self.url(&path), &Body::None)
        else {
            return false;
        };
        if host.label != self.id {
            return false;
        }
        let Ok(res) = self.fetch(&path).await else {
            return false;
        };
        if res.status != 200 || res.body.len() > 1024 * 1024 {
            return false;
        }
        let Ok(account) = serde_json::from_slice::<Account>(&res.body) else {
            return false;
        };
        account.id == user
            && (account.plex.as_i64() == Some(plex)
                || account.plex.as_str() == Some(plex.to_string().as_str()))
    }

    async fn recent_for(&self, user: i64) -> Result<Recent, EngineError> {
        let path = format!("/request?take={TAKE}&skip=0&sort=added&filter=all&requestedBy={user}");
        let (_, host, class) = self
            .out
            .allowlist()
            .classify(Method::Get, &self.url(&path), &Body::None)
            .map_err(|_| self.unverified())?;
        if host.label != self.id || class != Class::Read {
            return Err(self.unverified());
        }
        let res = self.fetch(&path).await.map_err(|_| self.unverified())?;
        if res.status != 200 || res.body.len() > 1024 * 1024 {
            return Err(self.unverified());
        }
        let page: Recent = serde_json::from_slice(&res.body).map_err(|_| self.unverified())?;
        if !page.valid(user) {
            return Err(self.unverified());
        }
        Ok(page)
    }

    pub(in crate::engines::seerr) async fn before_submission(
        &self,
        request: &SiteSubmission,
    ) -> Result<SiteRequestView, EngineError> {
        if payload(request).is_none() {
            return Err(self.unverified());
        }
        let page = self.recent_for(request.user_id).await?;
        Ok(SiteRequestView {
            integration: self.id.clone(),
            site: self.site().to_owned(),
            endpoint: self.endpoint(),
            request: request.clone(),
            total: page.page_info.results,
            newest: page.entry(0),
            observed_at: Utc::now(),
        })
    }

    pub(in crate::engines::seerr) async fn after_interruption(
        &self,
        request: &SiteSubmission,
        before: &SiteRequestView,
        started: DateTime<Utc>,
    ) -> Result<Option<(i64, SiteReceipt)>, EngineError> {
        if payload(request).is_none()
            || request != &before.request
            || self.id != before.integration
            || self.site() != before.site
            || self.endpoint() != before.endpoint
            || before.observed_at > started
            || started > Utc::now()
            || started.signed_duration_since(before.observed_at) > Duration::minutes(5)
            || (before.total == 0) != before.newest.is_none()
            || before
                .newest
                .is_some_and(|(id, at)| !valid_id(id) || at > before.observed_at)
        {
            return Err(self.unverified());
        }
        let current = self.recent_for(request.user_id).await?;
        let Some((id, created)) = current.candidate(before, started) else {
            return Ok(None);
        };
        let receipt = self.verify_created(id, request, Some(created)).await?;
        let again = self.recent_for(request.user_id).await?;
        let same_decision = again.results.first().is_some_and(|current| {
            current.status == receipt.request_status
                && current
                    .seasons
                    .iter()
                    .all(|s| receipt.season_statuses.get(&s.season_number) == Some(&s.status))
        });
        Ok(
            (same_decision && again.candidate(before, started) == Some((id, created)))
                .then_some((id, receipt)),
        )
    }
}
