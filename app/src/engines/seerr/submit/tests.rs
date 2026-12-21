use super::*;
use crate::core::config::SeerrConfig;
use crate::core::outbound::{Access, Allowlist, Outbound, recorded::Recorded};
use crate::engines::RequestSite;
use async_trait::async_trait;
use std::sync::Arc;

const BASE: &str = "http://192.0.2.62:5055";
struct Authority(bool);
#[async_trait]
impl SendCheck for Authority {
    async fn allows(&self) -> bool {
        self.0
    }
}

fn site() -> (Seerr, Arc<Recorded>, Allowlist) {
    let out = Recorded::new();
    let mut allow = Allowlist::default();
    allow.allow_integration("seerr", BASE, calls()).unwrap();
    let config = SeerrConfig {
        id: "seerr".into(),
        url: BASE.into(),
        api_key: Some("test-key".into()),
    };
    let client = Seerr::new(
        &config,
        Outbound::with_transport(allow.clone(), out.clone()),
    )
    .unwrap();
    (client, out, allow)
}

#[tokio::test]
async fn another_registration_cannot_receive_or_confirm_a_request() {
    let (mut client, out, mut allow) = site();
    let request = submission(SiteScope::Movie);
    allow.switch("seerr").unwrap().set_actions(["request"]);
    allow
        .allow_integration("other", &format!("{BASE}{PATH}/17"), Calls::default())
        .unwrap();
    client.out = Outbound::with_transport(allow.clone(), out.clone());
    out.answer(Method::Get, "/api/v1/request/17", 200, &movie().to_string());
    assert!(client.request_status(17, &request).await.is_err());

    allow.allow_integration("second", BASE, calls()).unwrap();
    allow.switch("second").unwrap().set_actions(["request"]);
    client.out = Outbound::with_transport(allow, out.clone());
    out.answer(Method::Post, PATH, 201, r#"{"id":17}"#);
    assert!(
        client
            .submit_request(&request, &Authority(true))
            .await
            .unwrap_err()
            .act_settled_no()
    );
    assert!(out.sent.lock().unwrap().is_empty());
}

#[tokio::test]
async fn revoking_request_during_the_caller_check_stops_the_submission() {
    struct Revoke(crate::core::outbound::AccessSwitch);
    #[async_trait]
    impl SendCheck for Revoke {
        async fn allows(&self) -> bool {
            self.0.set(Access::Read);
            true
        }
    }
    let (client, out, allow) = site();
    let grant = allow.switch("seerr").unwrap();
    grant.set_actions(["request"]);
    out.answer(Method::Post, PATH, 201, r#"{"id":17}"#);
    let result = client
        .submit_request(&submission(SiteScope::Movie), &Revoke(grant))
        .await;
    assert!(out.sent.lock().unwrap().is_empty());
    assert!(result.unwrap_err().act_settled_no());
}

fn submission(scope: SiteScope) -> SiteSubmission {
    SiteSubmission {
        user_id: 11,
        tmdb_id: 42,
        scope,
    }
}

fn movie() -> Value {
    json!({"id":17,"type":"movie","is4k":false,"requestedBy":{"id":11},"media":{"tmdbId":42,"mediaType":"movie"},"status":1})
}

fn show() -> Value {
    json!({"id":17,"type":"tv","is4k":false,"requestedBy":{"id":11},"media":{"tmdbId":42,"mediaType":"tv"},"status":2,"seasons":[{"seasonNumber":3},{"seasonNumber":1}]})
}

#[tokio::test]
async fn request_needs_explicit_permission_and_a_current_mapping() {
    let (client, out, allow) = site();
    let request = submission(SiteScope::Movie);
    let access = allow.switch("seerr").unwrap();
    for level in [Access::Read, Access::Act] {
        access.set(level);
        assert!(
            client
                .submit_request(&request, &Authority(true))
                .await
                .unwrap_err()
                .act_settled_no()
        );
    }
    access.set_actions(["request"]);
    assert!(
        client
            .submit_request(&request, &Authority(false))
            .await
            .unwrap_err()
            .act_settled_no()
    );
    for invalid in [
        SiteSubmission {
            user_id: 0,
            ..request.clone()
        },
        SiteSubmission {
            tmdb_id: i64::MAX,
            ..request.clone()
        },
        submission(SiteScope::Seasons(vec![])),
        submission(SiteScope::Seasons(vec![0])),
        submission(SiteScope::Seasons(vec![3, 3])),
        submission(SiteScope::Seasons((1..=101).collect())),
    ] {
        assert!(
            client
                .submit_request(&invalid, &Authority(true))
                .await
                .unwrap_err()
                .act_settled_no()
        );
    }
    assert!(out.seen.lock().unwrap().is_empty());
}

#[test]
fn the_site_never_accepts_overrides_or_approval() {
    let (_, _, allow) = site();
    allow.switch("seerr").unwrap().set_actions(["request"]);
    let movie = payload(&submission(SiteScope::Movie)).unwrap();
    let check = |suffix: &str, value: &Value| {
        allow
            .check_call(
                Method::Post,
                &format!("{BASE}{PATH}{suffix}"),
                &Body::Json(value.to_string()),
            )
            .is_ok()
    };
    assert!(check("", &movie));
    for (key, value) in [
        ("mediaType", json!("tv")),
        ("seasons", json!([1])),
        ("is4k", json!(true)),
        ("userId", json!(0)),
        ("mediaId", json!(-1)),
        ("profileId", json!(2)),
        ("serverId", json!(1)),
        ("rootFolder", json!("/test")),
        ("isAutoRequest", json!(true)),
        ("status", json!(2)),
        ("requestedBy", json!({"id":1})),
        ("episodes", json!([2])),
    ] {
        let mut altered = movie.clone();
        altered[key] = value;
        assert!(!check("", &altered), "{key}");
    }
    for suffix in ["?userId=1", "/17/approve", "/17/decline", "/17"] {
        assert!(!check(suffix, &movie))
    }
    for method in [Method::Delete, Method::Put] {
        assert!(
            allow
                .check_call(
                    method,
                    &format!("{BASE}{PATH}/17"),
                    &Body::Json(movie.to_string())
                )
                .is_err()
        );
    }
}

#[tokio::test]
async fn acknowledge_only_the_same_request_and_requester() {
    for (scope, expected, receipt, status) in [
        (
            SiteScope::Movie,
            json!({"mediaType":"movie","mediaId":42,"userId":11,"is4k":false}),
            movie(),
            1,
        ),
        (
            SiteScope::Seasons(vec![1, 3]),
            json!({"mediaType":"tv","mediaId":42,"userId":11,"is4k":false,"seasons":[1,3]}),
            show(),
            2,
        ),
    ] {
        let (client, out, allow) = site();
        allow.switch("seerr").unwrap().set_actions(["request"]);
        let request = submission(scope);
        out.answer(Method::Post, PATH, 201, r#"{"id":17}"#);
        out.answer(Method::Get, "/api/v1/request/17", 200, &receipt.to_string());
        let id = client
            .submit_request(&request, &Authority(true))
            .await
            .unwrap();
        assert_eq!(id, 17);
        let confirmed = client.request_status(id, &request).await.unwrap();
        assert_eq!(confirmed.request_status, status);
        match request.scope {
            SiteScope::Movie => assert!(confirmed.season_statuses.is_empty()),
            SiteScope::Seasons(_) => assert_eq!(
                confirmed.season_statuses,
                BTreeMap::from([(1, None), (3, None)])
            ),
        }
        let sent = out.sent.lock().unwrap();
        assert_eq!(sent.len(), 2);
        let Body::Json(body) = &sent[0].body else {
            panic!("expected JSON")
        };
        assert_eq!(serde_json::from_str::<Value>(body).unwrap(), expected);
        assert_eq!(sent[0].url, format!("{BASE}{PATH}"));
        assert_eq!(sent[1].url, format!("{BASE}{PATH}/17"));
    }
}

#[tokio::test]
async fn approval_of_the_request_does_not_override_a_season_decision() {
    let (client, out, _) = site();
    let mut answer = show();
    answer["seasonCount"] = json!(2);
    answer["seasons"][0]["status"] = json!(3);
    answer["seasons"][1]["status"] = json!(5);
    out.answer(Method::Get, "/api/v1/request/17", 200, &answer.to_string());
    let receipt = client
        .request_status(17, &submission(SiteScope::Seasons(vec![1, 3])))
        .await
        .unwrap();
    assert_eq!(receipt.request_status, 2);
    assert_eq!(
        receipt.season_statuses,
        BTreeMap::from([(1, Some(5)), (3, Some(3))])
    );
}

#[tokio::test]
async fn missing_or_ambiguous_receipts_cannot_confirm_a_submission() {
    let request = submission(SiteScope::Seasons(vec![1, 3]));
    let mut replies = vec![
        movie().to_string(),
        "[17]".into(),
        r#"{"id":17,"id":18}"#.into(),
    ];
    for (path, value) in [
        ("/id", json!(18)),
        ("/status", json!(0)),
        ("/type", json!("movie")),
        ("/media/tmdbId", json!(43)),
        ("/media/mediaType", json!("movie")),
        ("/requestedBy/id", json!(12)),
        ("/requestedBy", json!([11])),
        ("/is4k", json!(true)),
        ("/is4k", Value::Null),
        ("/seasons", json!([{"seasonNumber":1}])),
        ("/seasons/0", json!([3])),
        ("/seasons/0/seasonNumber", json!(1)),
        (
            "/seasons",
            json!([{"seasonNumber":1},{"seasonNumber":3},{"seasonNumber":3}]),
        ),
    ] {
        let mut value_out = show();
        *value_out.pointer_mut(path).unwrap() = value;
        replies.push(value_out.to_string());
    }
    for count in [json!(3), json!(1), json!("2"), json!(-1), Value::Null] {
        let mut inconsistent = show();
        inconsistent["seasonCount"] = count;
        replies.push(inconsistent.to_string());
    }
    let mut tier = show();
    tier.as_object_mut().unwrap().remove("is4k");
    replies.push(tier.to_string());
    for body in replies {
        let (client, out, _) = site();
        out.answer(Method::Get, "/api/v1/request/17", 200, &body);
        assert!(
            !client
                .request_status(17, &request)
                .await
                .unwrap_err()
                .act_settled_no()
        );
        assert!(
            out.seen
                .lock()
                .unwrap()
                .iter()
                .all(|(method, _)| *method == Method::Get)
        );
    }
    for (status, body) in [
        (201, "{}"),
        (201, "[17]"),
        (201, r#"{"id":17,"id":18}"#),
        (200, r#"{"id":17}"#),
    ] {
        let (client, out, allow) = site();
        allow.switch("seerr").unwrap().set_actions(["request"]);
        out.answer(Method::Post, PATH, status, body);
        assert!(
            !client
                .submit_request(&request, &Authority(true))
                .await
                .unwrap_err()
                .act_settled_no()
        );
        assert_eq!(out.seen.lock().unwrap().len(), 1);
    }
}

#[tokio::test]
async fn interrupted_answers_do_not_trigger_a_second_submission() {
    let (client, out, allow) = site();
    allow.switch("seerr").unwrap().set_actions(["request"]);
    out.fail(Method::Post, PATH, "connection lost");
    let request = submission(SiteScope::Movie);
    assert!(
        client
            .submit_request(&request, &Authority(true))
            .await
            .is_err()
    );
    assert_eq!(out.sent.lock().unwrap().len(), 1);
    let (client, out, allow) = site();
    allow.switch("seerr").unwrap().set_actions(["request"]);
    out.answer(Method::Post, PATH, 201, r#"{"id":17}"#);
    out.answer(Method::Get, "/api/v1/request/17", 404, "{}");
    let id = client
        .submit_request(&request, &Authority(true))
        .await
        .unwrap();
    assert!(
        !client
            .request_status(id, &request)
            .await
            .unwrap_err()
            .act_settled_no()
    );
    assert!(
        !client
            .request_status(id, &request)
            .await
            .unwrap_err()
            .act_settled_no()
    );
    assert_eq!(
        out.sent
            .lock()
            .unwrap()
            .iter()
            .filter(|call| call.method == Method::Post)
            .count(),
        1
    );
}
