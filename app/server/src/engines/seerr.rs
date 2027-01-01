//! Bind the Seerr connector to the configured origin and the checked host transport.

use super::RequestSite;
pub use super::model::SITE;
use crate::core::config::SeerrConfig;
use crate::core::outbound::{
    Body, CallKind, Class, OutRequest, OutResponse, Outbound, SendCheck, expect_ok,
};
use async_trait::async_trait;
use sha2::{Digest, Sha256};
pub use singularr_connector_requests::{
    API, BACKDROP_SIZE, KIND, POSTER_SIZE, RATINGS_WAIT_MAX, REGISTRATION, TMDB_IMAGES, calls,
    image_url, tmdb_path,
};
use singularr_connector_requests::{Connection, Endpoint, PAUSE_REQUESTS, Read};
use singularr_sdk::kinds::EngineError;
use std::sync::Arc;

pub fn connect(config: &SeerrConfig, out: Outbound) -> Option<Arc<dyn RequestSite>> {
    let endpoint = Configured {
        id: config.id.clone(),
        base: config.url.clone(),
        key: config.api_key.clone()?,
        out,
    };
    let request_url = format!("{}{API}/request", endpoint.base);
    Some((REGISTRATION.connect)(Connection {
        id: config.id.clone(),
        site: SITE.into(),
        request_identity: hex::encode(Sha256::digest(request_url.as_bytes())),
        endpoint: Arc::new(endpoint),
    }))
}

struct Configured {
    id: String,
    base: String,
    key: String,
    out: Outbound,
}

impl Configured {
    fn authorize(&self, req: OutRequest, class: Class) -> Result<OutRequest, EngineError> {
        self.out
            .admit_integration(&req, &self.id, &self.base, Some(class))?;
        Ok(req.header("X-Api-Key", self.key.clone()))
    }
}

#[async_trait]
impl Endpoint for Configured {
    async fn get(&self, path: &str, read: Read) -> Result<OutResponse, EngineError> {
        if !path.starts_with('/')
            || path.starts_with("//")
            || path.chars().any(char::is_control)
            || path.contains(['#', '\\'])
            || path
                .split('?')
                .next()
                .unwrap_or_default()
                .split('/')
                .any(|s| matches!(s, "." | "..") || s.contains('%'))
        {
            return Err(EngineError::NotSent {
                engine: self.id.clone(),
                message: "Check the request site path.".into(),
            });
        }
        let url = format!("{}{API}{path}", self.base);
        let mut req = self.authorize(OutRequest::get(&url), Class::Read)?;
        if matches!(read, Read::Ratings) {
            req = req
                .timeout(std::time::Duration::from_secs(3))
                .kind(CallKind::Ratings);
        }
        let res = self.out.send(req).await?;
        match (read, res.status) {
            (Read::Ratings, 429 | 404) | (Read::Media, 404) | (Read::Receipt, _) => (),
            _ => expect_ok(&url, &res)?,
        }
        Ok(res)
    }

    async fn submit(
        &self,
        body: &singularr_sdk::Value,
        check: &dyn SendCheck,
    ) -> Result<OutResponse, EngineError> {
        let url = format!("{}{API}/request", self.base);
        let req = self.authorize(
            OutRequest::post(&url, Body::Json(body.to_string())),
            Class::Act("request"),
        )?;
        let res = self.out.send_checked(req, check).await?;
        expect_ok(&url, &res)?;
        Ok(res)
    }

    async fn pause(
        &self,
        path: &str,
        body: &singularr_sdk::Value,
    ) -> Result<OutResponse, EngineError> {
        let url = format!("{}{API}{path}", self.base);
        let req = self.authorize(
            OutRequest::post(&url, Body::Json(body.to_string())),
            Class::Act(PAUSE_REQUESTS),
        )?;
        Ok(self.out.send(req).await?)
    }
}

#[cfg(test)]
mod submit {
    mod tests;
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core::outbound::recorded::Recorded;
    use crate::core::outbound::{Allowlist, Calls, Method, OutboundError};
    use singularr_sdk::model::{DiscoverList, TitleKind};

    const BASE: &str = "http://192.0.2.62:5055";

    fn allow() -> Allowlist {
        let mut allow = Allowlist::default();
        allow
            .allow_integration("seerr", BASE, (REGISTRATION.calls)())
            .unwrap();
        allow
    }

    fn seerr(recorded: Arc<Recorded>) -> Arc<dyn RequestSite> {
        let config = SeerrConfig {
            id: "seerr".to_string(),
            url: BASE.to_string(),
            api_key: Some("test-key".to_string()),
        };
        connect(&config, Outbound::with_transport(allow(), recorded)).unwrap()
    }

    fn fixture(name: &str) -> String {
        let path = format!("{}/tests/fixtures/{name}", env!("CARGO_MANIFEST_DIR"));
        std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("{path}: {e}"))
    }

    #[tokio::test]
    async fn site_credentials_are_bound_to_the_registered_read_path() {
        let mut rules = Allowlist::default();
        let recorded = Recorded::new();
        let base = format!("{BASE}/custom");
        rules
            .allow_integration("mirror", &base, (REGISTRATION.calls)())
            .unwrap();
        rules
            .allow_integration("other", &format!("{base}{API}/status"), Calls::default())
            .unwrap();
        let config = SeerrConfig {
            id: "mirror".to_string(),
            url: base,
            api_key: Some("test-key".into()),
        };
        let site = connect(&config, Outbound::with_transport(rules, recorded.clone())).unwrap();
        recorded.answer(
            Method::Get,
            "/custom/api/v1/status",
            200,
            r#"{"version":"2"}"#,
        );
        assert!(site.status().await.is_err());
        assert!(recorded.calls_sent().is_empty());

        // A nested service can also share the parent's label and read class.
        let mut nested = Allowlist::default();
        nested
            .allow_integration("mirror", &config.url, (REGISTRATION.calls)())
            .unwrap();
        nested
            .allow_integration(
                "mirror",
                &format!("{}{API}/status", config.url),
                Calls::default(),
            )
            .unwrap();
        let shadowed =
            connect(&config, Outbound::with_transport(nested, recorded.clone())).unwrap();
        assert!(shadowed.status().await.is_err());
        assert!(recorded.calls_sent().is_empty());

        let mut rules = Allowlist::default();
        rules
            .allow_integration("mirror", &config.url, (REGISTRATION.calls)())
            .unwrap();
        let site = connect(&config, Outbound::with_transport(rules, recorded.clone())).unwrap();
        assert_eq!(site.id(), "mirror");
        assert_eq!(site.status().await.unwrap().version.as_deref(), Some("2"));
        let sent = recorded.calls_sent();
        assert_eq!(sent.len(), 1);
        assert_eq!(sent[0].url, format!("{BASE}/custom/api/v1/status"));
        assert!(
            sent[0]
                .headers
                .iter()
                .any(|(name, value)| name.eq_ignore_ascii_case("X-Api-Key") && value == "test-key")
        );
    }

    #[tokio::test]
    async fn accounts_are_read_without_addresses() {
        let recorded = Recorded::new();
        recorded.answer(
            Method::Get,
            "/api/v1/user?take=50&skip=0",
            200,
            &fixture("seerr_users.json"),
        );
        let page = seerr(recorded.clone()).users(50, 0).await.unwrap();
        assert_eq!((page.total, page.unreadable), (Some(4), 1));
        assert_eq!(page.users.len(), 3);
        let owner = &page.users[0];
        assert_eq!(
            (
                owner.seerr_user_id,
                owner.display_name.as_str(),
                owner.plex_id
            ),
            (1, "Owner Account", Some(1_000_001))
        );
        // A friend whose display name is an address is named by a user name instead.
        let friend = &page.users[1];
        assert_eq!(friend.display_name, "brightfriend");
        assert_eq!(friend.plex_username.as_deref(), Some("brightfriend"));
        assert_eq!(
            friend.plex_id,
            Some(1_000_007),
            "an id sent as text reads too"
        );
        assert_eq!(friend.user_type, Some(1));
        // A local account has no Plex id.
        assert_eq!(page.users[2].plex_id, None);
        let debug = format!("{:?}", page.users);
        assert!(!debug.contains('@'), "no address is kept: {debug}");
        assert_eq!(recorded.methods_seen(), vec![Method::Get]);
    }

    /// The safety guarantee toward Seerr: approving, declining, requesting and clearing are
    /// refused before anything is sent.
    #[tokio::test]
    async fn a_read_only_site_rejects_submissions_and_other_changes() {
        let allow = allow();
        for (method, path) in [
            (Method::Post, "/api/v1/request"),
            (Method::Post, "/api/v1/request/2031/approve"),
            (Method::Post, "/api/v1/request/2031/decline"),
            (Method::Put, "/api/v1/request/2031"),
            (Method::Delete, "/api/v1/request/2031"),
            (Method::Delete, "/api/v1/media/77"),
            (Method::Post, "/api/v1/media/77/available"),
        ] {
            let err = allow.check(method, &format!("{BASE}{path}")).unwrap_err();
            assert!(
                matches!(err, OutboundError::NotListed { .. }),
                "{} {path} must be refused, got {err:?}",
                method.as_str()
            );
        }
        let recorded = Recorded::new();
        let out = Outbound::with_transport(allow, recorded.clone());
        let err = out
            .send(OutRequest::post(
                format!("{BASE}/api/v1/request/2031/approve"),
                Body::None,
            ))
            .await
            .unwrap_err();
        assert!(err.to_string().contains("not a listed call"));
        assert!(recorded.seen.lock().unwrap().is_empty(), "nothing was sent");
    }

    #[tokio::test]
    async fn requests_are_read_with_display_names_only() {
        let recorded = Recorded::new();
        recorded.answer(
            Method::Get,
            "/api/v1/request?take=100&skip=0",
            200,
            &fixture("seerr_requests.json"),
        );
        let s = seerr(recorded.clone());
        let page = s.requests(100, 0).await.unwrap();
        assert_eq!(page.total, Some(8));
        assert_eq!(page.requests.len(), 8);
        assert_eq!(page.unreadable, 0);
        let first = &page.requests[0];
        assert_eq!(
            (first.seerr_id, first.kind, first.request_status),
            (2031, TitleKind::Show, 1)
        );
        assert_eq!(first.seasons, vec![1, 2, 3, 4]);
        assert_eq!(first.requested_by, "maple.reed");
        assert_eq!(first.tvdb_id, Some(253463));
        // A 4K request carries the 4K tier's status, not the HD copy's.
        let uhd = &page.requests[1];
        assert!(uhd.is_4k);
        assert_eq!(uhd.media_status, 1);
        assert!(uhd.seasons.is_empty());
        // An account known only by its address is named by its id.
        let anonymous = page.requests.iter().find(|r| r.seerr_id == 1970).unwrap();
        assert_eq!(anonymous.requested_by, "user 9");
        let all = format!("{:?}", page.requests);
        assert!(!all.contains('@'), "no address is read: {all}");
        assert_eq!(recorded.methods_seen(), vec![Method::Get]);
        let urls = recorded.urls_seen();
        assert!(urls[0].contains("sort=added") && urls[0].contains("filter=all"));
    }

    #[tokio::test]
    async fn an_unreadable_request_is_counted_not_fatal() {
        let recorded = Recorded::new();
        recorded.answer(
            Method::Get,
            "/api/v1/request?",
            200,
            r#"{"pageInfo":{"results":3},"results":[
                {"id":1,"type":"movie","status":2,"createdAt":"2026-11-01T10:00:00.000Z","media":{"tmdbId":5,"status":3}},
                {"type":"movie","status":2},
                {"id":3,"type":"music","status":2,"createdAt":"2026-11-01T10:00:00.000Z"}
            ]}"#,
        );
        let page = seerr(recorded).requests(100, 0).await.unwrap();
        assert_eq!(
            (page.requests.len(), page.unreadable, page.total),
            (1, 2, Some(3))
        );
        assert_eq!(page.unreadable_ids, vec![3], "the one with an id is known");
        assert_eq!(page.requests[0].requested_by, "unknown");
    }

    /// A page without `pageInfo.results` has no total: it is not taken for the whole listing.
    #[tokio::test]
    async fn a_page_without_its_total_says_so() {
        let recorded = Recorded::new();
        recorded.answer(
            Method::Get,
            "/api/v1/request?",
            200,
            r#"{"results":[{"id":1,"type":"movie","status":2,"createdAt":"2026-11-01T10:00:00.000Z"}]}"#,
        );
        recorded.answer(
            Method::Get,
            "/api/v1/user?",
            200,
            r#"{"pageInfo":{"pages":1},"results":[{"id":1,"displayName":"Owner"}]}"#,
        );
        let site = seerr(recorded);
        let requests = site.requests(100, 0).await.unwrap();
        assert_eq!((requests.requests.len(), requests.total), (1, None));
        let users = site.users(100, 0).await.unwrap();
        assert_eq!((users.users.len(), users.total), (1, None));
    }

    #[tokio::test]
    async fn status_count_lookups_and_discover() {
        let recorded = Recorded::new();
        recorded.answer(
            Method::Get,
            "/api/v1/status",
            200,
            &fixture("seerr_status.json"),
        );
        recorded.answer(
            Method::Get,
            "/api/v1/request/count",
            200,
            &fixture("seerr_request_count.json"),
        );
        let media: serde_json::Value = serde_json::from_str(&fixture("seerr_media.json")).unwrap();
        for (path, body) in media.as_object().unwrap() {
            recorded.answer(
                Method::Get,
                &format!("/api/v1/{path}"),
                200,
                &body.to_string(),
            );
        }
        recorded.answer(Method::Get, "/api/v1/movie/424242", 404, "{}");
        let discover: serde_json::Value =
            serde_json::from_str(&fixture("seerr_discover.json")).unwrap();
        for (path, body) in discover.as_object().unwrap() {
            recorded.answer(
                Method::Get,
                &format!("/api/v1/{path}"),
                200,
                &body.to_string(),
            );
        }
        let s = seerr(recorded.clone());
        assert_eq!(s.status().await.unwrap().version.as_deref(), Some("2.7.3"));
        let count = s.count().await.unwrap();
        assert_eq!((count.total, count.pending), (8, Some(2)));

        let movie = s.media(TitleKind::Movie, 687163).await.unwrap().unwrap();
        assert_eq!(movie.title, "Project Hail Mary");
        assert_eq!(movie.year, Some(2026));
        assert_eq!(movie.poster_path.as_deref(), Some("/phm-poster.jpg"));
        let show = s.media(TitleKind::Show, 42009).await.unwrap().unwrap();
        assert_eq!(
            (show.title.as_str(), show.year),
            ("Black Mirror", Some(2011))
        );
        assert_eq!(show.tvdb_id, Some(253463));
        assert_eq!(s.media(TitleKind::Movie, 424242).await.unwrap(), None);

        let trending = s.discover(DiscoverList::Trending, 1).await.unwrap();
        assert_eq!(trending.total_results, 10000);
        assert!(
            trending.entries.iter().all(|e| e.title != "A Person"),
            "people are not titles"
        );
        assert!(trending.entries.iter().any(|e| e.kind == TitleKind::Show));
        let shows = s.discover(DiscoverList::PopularShows, 1).await.unwrap();
        assert!(shows.entries.iter().all(|e| e.kind == TitleKind::Show));
        let upcoming = s.discover(DiscoverList::UpcomingMovies, 1).await.unwrap();
        assert!(!upcoming.entries.is_empty());
        assert!(
            recorded.methods_seen().iter().all(|m| *m == Method::Get),
            "only GET was sent"
        );
        assert!(
            recorded
                .urls_seen()
                .iter()
                .any(|u| u.ends_with("/api/v1/discover/movies/upcoming?page=1"))
        );
    }

    #[tokio::test]
    async fn native_ratings_follow_each_kind_and_keep_the_publishers_separate() {
        let recorded = Recorded::new();
        recorded.answer(Method::Get, "/movie/42/ratingscombined", 200,
          r#"{"imdb":{"criticsScore":8.2,"criticsScoreCount":80,"url":"https://www.imdb.com/title/tt0042/?secret=x"},"rt":{"criticsScore":0,"criticsRating":"Rotten","audienceScore":98,"audienceRating":"Upright","url":"https://private.example/token"}}"#);
        recorded.answer(Method::Get, "/tv/42/ratings", 200,
          r#"{"criticsScore":101,"audienceScore":27,"audienceRating":"not-a-rating","url":"https://www.rottentomatoes.com/tv/example","imdb":{"criticsScore":8}}"#);
        recorded.answer(Method::Get, "/movie/41/ratingscombined", 404, "{}");
        let site = seerr(recorded.clone());
        let movie = site.ratings(TitleKind::Movie, 42).await.unwrap();
        assert_eq!(movie.len(), 3);
        let imdb = &movie[0];
        assert_eq!(
            (imdb.source.as_str(), imdb.score, imdb.scale, imdb.votes),
            ("imdb", 8.2, 10, Some(80))
        );
        assert_eq!(
            imdb.url.as_deref(),
            Some("https://www.imdb.com/title/tt0042")
        );
        assert_eq!(
            (
                movie[1].source.as_str(),
                movie[1].score,
                movie[1].scale,
                movie[1].url.as_ref()
            ),
            ("rtCritics", 0.0, 100, None)
        );
        use singularr_sdk::model::RtClassification::*;
        assert_eq!(movie[1].classification, Some(Rotten));
        assert_eq!(movie[2].classification, Some(Upright));
        let show = site.ratings(TitleKind::Show, 42).await.unwrap();
        assert_eq!(show[0].classification, None);
        assert_eq!(show.len(), 1);
        assert_eq!(
            (show[0].source.as_str(), show[0].score),
            ("rtAudience", 27.0)
        );
        assert_eq!(
            show[0].url.as_deref(),
            Some("https://www.rottentomatoes.com/tv/example")
        );
        assert!(site.ratings(TitleKind::Movie, 41).await.unwrap().is_empty());
        let calls = recorded.calls_sent();
        assert_eq!(calls.len(), 3);
        assert!(calls[0].url.ends_with("/movie/42/ratingscombined"));
        assert!(calls[1].url.ends_with("/tv/42/ratings"));
        assert!(calls.iter().all(|call| call.kind == CallKind::Ratings));
        assert!(recorded.methods_seen().iter().all(|m| *m == Method::Get));
    }

    #[tokio::test]
    async fn ratings_distinguish_reported_errors_empty_publishers_and_zero_scores() {
        let recorded = Recorded::new();
        let site = seerr(recorded.clone());
        for body in [
            r#"{"error":"temporary provider failure"}"#,
            r#"{"errors":[{"message":"temporarily unavailable"}]}"#,
            r#"{"rt":{"criticsScore":54},"imdb":{"success":false}}"#,
            r#"{"statusCode":503,"message":"provider unavailable"}"#,
            r#"{"status":"error","message":"provider unavailable"}"#,
        ] {
            recorded.answer_once(Method::Get, "/movie/42/ratingscombined", 200, body, &[]);
            assert!(matches!(
                site.ratings(TitleKind::Movie, 42).await,
                Err(EngineError::Decode { .. })
            ));
        }
        for body in ["{}", r#"{"rt":{},"imdb":null}"#] {
            recorded.answer_once(Method::Get, "/movie/42/ratingscombined", 200, body, &[]);
            assert!(site.ratings(TitleKind::Movie, 42).await.unwrap().is_empty());
        }
        recorded.answer_once(
            Method::Get,
            "/tv/42/ratings",
            200,
            r#"{"error":null,"errors":[],"audienceScore":0}"#,
            &[],
        );
        let scores = site.ratings(TitleKind::Show, 42).await.unwrap();
        assert_eq!(scores.len(), 1);
        assert_eq!(
            (scores[0].source.as_str(), scores[0].score),
            ("rtAudience", 0.0)
        );
    }
}
