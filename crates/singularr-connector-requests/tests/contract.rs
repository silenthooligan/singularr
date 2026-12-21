use serde_json::{Value, json};
use singularr_connector_requests::{Connection, Endpoint, REGISTRATION, Read};
use singularr_sdk::async_trait;
use singularr_sdk::http::{Allowlist, Body, Method, OutResponse, SendCheck};
use singularr_sdk::kinds::{EngineError, SiteScope, SiteSubmission};
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

#[test]
fn request_action_has_only_the_declared_movie_and_season_shapes() {
    let calls = (REGISTRATION.calls)();
    let m = REGISTRATION.manifest;
    assert_eq!(m.type_id, "seerr");
    assert_eq!(m.env_prefixes, &["SEERR", "PLEXSEERR"]);
    assert_eq!(m.actions.len(), 1);
    assert_eq!(m.actions[0].id, "request");
    assert_eq!(calls.acts.len(), 2);
    for act in &calls.acts {
        assert_eq!(act.action, m.actions[0].id);
        assert_eq!(act.method, Method::Post);
        assert_eq!(act.path, "/api/v1/request");
    }

    let base = "https://requests.example.org/instance";
    let mut rules = Allowlist::default();
    rules.allow_integration("site", base, calls).unwrap();
    let accepts = |body: Value| {
        rules
            .check_call(
                Method::Post,
                &format!("{base}/api/v1/request"),
                &Body::Json(body.to_string()),
            )
            .is_ok()
    };
    let mut request = json!({"mediaType":"movie","mediaId":42,"userId":11,"is4k":false});
    assert!(!accepts(request.clone()));
    rules.switch("site").unwrap().set_actions(["request"]);
    assert!(accepts(request.clone()));
    request["mediaType"] = json!("tv");
    assert!(!accepts(request.clone()));
    request["seasons"] = json!([1, 2]);
    assert!(accepts(request.clone()));
    request["episodes"] = json!([3]);
    assert!(!accepts(request));
}

struct Permission(bool);
#[async_trait]
impl SendCheck for Permission {
    async fn allows(&self) -> bool {
        self.0
    }
}

#[derive(Default)]
struct Recorded {
    submissions: AtomicUsize,
}

fn response(status: u16, body: Value) -> OutResponse {
    OutResponse {
        status,
        body: body.to_string().into_bytes(),
        headers: vec![],
    }
}

#[async_trait]
impl Endpoint for Recorded {
    async fn get(&self, path: &str, read: Read) -> Result<OutResponse, EngineError> {
        match (path, read) {
            ("/status", Read::Standard) => Ok(response(200, json!({"version":"2"}))),
            ("/request/17", Read::Receipt) => Ok(response(
                200,
                json!({
                    "id":17,"type":"movie","is4k":false,"requestedBy":{"id":11},
                    "media":{"tmdbId":42,"mediaType":"movie"},"status":1
                }),
            )),
            _ => panic!("unexpected read {path}"),
        }
    }

    async fn submit(
        &self,
        body: &Value,
        check: &dyn SendCheck,
    ) -> Result<OutResponse, EngineError> {
        assert_eq!(
            *body,
            json!({"mediaType":"movie","mediaId":42,"userId":11,"is4k":false})
        );
        if !check.allows().await {
            return Err(EngineError::NotSent {
                engine: "site".into(),
                message: "revoked".into(),
            });
        }
        self.submissions.fetch_add(1, Ordering::SeqCst);
        Ok(response(201, json!({"id":17})))
    }
}

#[tokio::test]
async fn the_registration_forwards_authority_and_checks_the_receipt_separately() {
    let endpoint = Arc::new(Recorded::default());
    let site = (REGISTRATION.connect)(Connection {
        id: "site".into(),
        site: "plex".into(),
        request_identity: "target".into(),
        endpoint: endpoint.clone(),
    });
    assert_eq!(site.id(), "site");
    assert_eq!(site.site(), "plex");
    assert_eq!(site.request_endpoint().as_deref(), Some("target"));
    assert_eq!(site.status().await.unwrap().version.as_deref(), Some("2"));
    let mut request = SiteSubmission {
        user_id: 11,
        tmdb_id: 42,
        scope: SiteScope::Movie,
    };
    assert!(
        site.submit_request(&request, &Permission(false))
            .await
            .unwrap_err()
            .act_settled_no()
    );
    assert_eq!(endpoint.submissions.load(Ordering::SeqCst), 0);
    let id = site
        .submit_request(&request, &Permission(true))
        .await
        .unwrap();
    assert_eq!(id, 17);
    assert_eq!(
        site.request_status(id, &request)
            .await
            .unwrap()
            .request_status,
        1
    );
    request.user_id = 12;
    assert!(site.request_status(id, &request).await.is_err());
    assert_eq!(endpoint.submissions.load(Ordering::SeqCst), 1);
}
