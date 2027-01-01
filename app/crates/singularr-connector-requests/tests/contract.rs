use serde_json::{Value, json};
use singularr_connector_requests::{Connection, Endpoint, PAUSE_REQUESTS, REGISTRATION, Read};
use singularr_sdk::async_trait;
use singularr_sdk::http::{Allowlist, Body, Method, OutResponse, SendCheck};
use singularr_sdk::kinds::{EngineError, RequestSite, SiteScope, SiteSubmission};
use singularr_sdk::upkeep::Work;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

#[test]
fn request_action_has_only_the_declared_movie_and_season_shapes() {
    let calls = (REGISTRATION.calls)();
    let m = REGISTRATION.manifest;
    assert_eq!(m.type_id, "seerr");
    assert_eq!(m.env_prefixes, &["SEERR", "PLEXSEERR"]);
    let actions: Vec<&str> = m.actions.iter().map(|a| a.id).collect();
    assert_eq!(actions, ["request", PAUSE_REQUESTS]);
    let (asks, pauses): (Vec<_>, Vec<_>) = calls.acts.iter().partition(|a| a.action == "request");
    assert_eq!((asks.len(), pauses.len()), (2, 2));
    for act in asks {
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

#[test]
fn turning_asking_off_reaches_the_two_permission_fields_and_nothing_else() {
    let base = "https://requests.example.org";
    let mut rules = Allowlist::default();
    rules
        .allow_integration("site", base, (REGISTRATION.calls)())
        .unwrap();
    let accepts = |rules: &Allowlist, path: &str, body: Value| {
        let url = format!("{base}/api/v1{path}");
        rules
            .check_call(Method::Post, &url, &Body::Json(body.to_string()))
            .is_ok()
    };
    let (one, all) = ("/user/3/settings/permissions", "/settings/main");
    rules.switch("site").unwrap().set_actions(["request"]);
    assert!(!accepts(&rules, one, json!({"permissions": 0})));
    rules.switch("site").unwrap().set_actions([PAUSE_REQUESTS]);
    assert!(accepts(&rules, one, json!({"permissions": 0})));
    assert!(accepts(&rules, all, json!({"defaultPermissions": 32})));
    for (path, body) in [
        (one, json!({"permissions": "0"})),
        (one, json!({"permissions": 0, "email": "x"})),
        (one, json!({})),
        (all, json!({"defaultPermissions": 32, "apiKey": "x"})),
        (all, json!({"applicationUrl": "x"})),
        ("/user/3/settings/main", json!({"permissions": 0})),
        (
            "/request",
            json!({"mediaType":"movie","mediaId":42,"userId":11,"is4k":false}),
        ),
    ] {
        assert!(!accepts(&rules, path, body.clone()), "{path} {body}");
    }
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

    async fn pause(&self, path: &str, _: &Value) -> Result<OutResponse, EngineError> {
        panic!("unexpected change {path}")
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

/// A site with its accounts and its default, as it holds them.
struct Site {
    people: Mutex<Vec<(i64, u32)>>,
    default: Mutex<u32>,
    sent: Mutex<Vec<String>>,
    refuses: Mutex<Option<u16>>,
}

#[async_trait]
impl Endpoint for Site {
    async fn get(&self, path: &str, _: Read) -> Result<OutResponse, EngineError> {
        if path == "/settings/main" {
            let may = *self.default.lock().unwrap();
            return Ok(response(
                200,
                json!({"apiKey":"do-not-repeat","defaultPermissions":may}),
            ));
        }
        assert!(path.starts_with("/user?"), "{path}");
        let people = self.people.lock().unwrap();
        let results: Vec<Value> = people
            .iter()
            .map(
                |(id, may)| json!({"id":id,"permissions":may,"displayName":format!("Person {id}")}),
            )
            .collect();
        Ok(response(
            200,
            json!({"pageInfo":{"results":results.len()},"results":results}),
        ))
    }

    async fn submit(&self, _: &Value, _: &dyn SendCheck) -> Result<OutResponse, EngineError> {
        panic!("nothing is asked for")
    }

    async fn pause(&self, path: &str, body: &Value) -> Result<OutResponse, EngineError> {
        self.sent.lock().unwrap().push(format!("{path} {body}"));
        if let Some(status) = *self.refuses.lock().unwrap() {
            return Ok(response(status, json!({"message":"do-not-repeat"})));
        }
        if path == "/settings/main" {
            *self.default.lock().unwrap() = body["defaultPermissions"].as_u64().unwrap() as u32;
        } else {
            let id: i64 = path.split('/').nth(2).unwrap().parse().unwrap();
            let mut people = self.people.lock().unwrap();
            people.iter_mut().find(|p| p.0 == id).unwrap().1 =
                body["permissions"].as_u64().unwrap() as u32;
        }
        Ok(response(200, json!({"apiKey":"do-not-repeat"})))
    }
}

/// The first account, an administrator, one who may ask for HD with approval, and one who may do
/// something else only.
fn site() -> (Arc<Site>, Arc<dyn RequestSite>) {
    let held = Arc::new(Site {
        people: Mutex::new(vec![(1, 32), (2, 2 | 32), (3, 32 | 1024 | 128), (4, 8192)]),
        default: Mutex::new(32),
        sent: Mutex::default(),
        refuses: Mutex::default(),
    });
    let site = (REGISTRATION.connect)(Connection {
        id: "site".into(),
        site: "plex".into(),
        request_identity: "target".into(),
        endpoint: held.clone(),
    });
    (held, site)
}

#[tokio::test]
async fn asking_goes_off_for_everyone_but_administrators_and_comes_back_as_it_was() {
    let (held, site) = site();
    let asking = site.pausable().unwrap();
    assert_eq!(asking.action(), PAUSE_REQUESTS);
    let was = asking.work().await.unwrap();
    let shown: Vec<(&str, &str, bool)> = was
        .iter()
        .map(|w| (w.id.as_str(), w.name.as_str(), w.on))
        .collect();
    assert_eq!(
        shown,
        [
            ("3", "Person 3", true),
            ("4", "Person 4", false),
            ("new", "People who sign in for the first time", true)
        ]
    );
    let on: Vec<Work> = was.into_iter().filter(|w| w.on).collect();
    assert!(asking.turn(&on, false).await.unwrap().is_empty());
    assert_eq!(
        *held.sent.lock().unwrap(),
        [
            r#"/user/3/settings/permissions {"permissions":128}"#,
            r#"/settings/main {"defaultPermissions":0}"#
        ]
    );
    assert!(asking.work().await.unwrap().iter().all(|w| !w.on));

    // Another right given there meanwhile stays, beside those that come back.
    held.people.lock().unwrap()[2].1 = 128 | 4_194_304;
    assert!(asking.turn(&on, true).await.unwrap().is_empty());
    assert_eq!(
        *held.people.lock().unwrap(),
        [
            (1, 32),
            (2, 2 | 32),
            (3, 32 | 1024 | 128 | 4_194_304),
            (4, 8192)
        ]
    );
    assert_eq!(*held.default.lock().unwrap(), 32);

    // Someone made an administrator, or gone, since: nothing of theirs is touched.
    assert!(asking.turn(&on, false).await.unwrap().is_empty());
    held.people.lock().unwrap()[2].1 = 2;
    held.people.lock().unwrap().pop();
    assert!(asking.turn(&on, true).await.unwrap().is_empty());
    assert_eq!(held.people.lock().unwrap()[2], (3, 2));
}

#[tokio::test]
async fn a_refused_key_stops_at_the_first_account_and_repeats_nothing() {
    let (held, site) = site();
    *held.refuses.lock().unwrap() = Some(403);
    let asking = site.pausable().unwrap();
    let was = asking.work().await.unwrap();
    let why = asking.turn(&was, false).await.unwrap_err();
    assert!(matches!(why, EngineError::NotSent { .. }), "{why}");
    assert!(why.to_string().contains("403") && !why.to_string().contains("do-not-repeat"));
    assert_eq!(held.sent.lock().unwrap().len(), 1);
}
