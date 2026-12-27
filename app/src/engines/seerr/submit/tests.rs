use super::super::{REGISTRATION, connect};
use crate::core::outbound::{Body, Calls, Method, SendCheck};
use serde_json::{Value, json};
use singularr_sdk::kinds::{SiteScope, SiteSubmission};

use crate::core::config::SeerrConfig;
use crate::core::outbound::{Access, Allowlist, Outbound, recorded::Recorded};
use crate::engines::RequestSite;
use async_trait::async_trait;
use std::collections::BTreeMap;
use std::sync::Arc;

const PATH: &str = "/api/v1/request";
const BASE: &str = "http://192.0.2.62:5055";
struct Authority(bool);
#[async_trait]
impl SendCheck for Authority {
    async fn allows(&self) -> bool {
        self.0
    }
}

fn bound(allow: Allowlist, out: Arc<Recorded>) -> Arc<dyn RequestSite> {
    connect(
        &SeerrConfig {
            id: "seerr".into(),
            url: BASE.into(),
            api_key: Some("test-key".into()),
        },
        Outbound::with_transport(allow, out),
    )
    .unwrap()
}

fn site() -> (Arc<dyn RequestSite>, Arc<Recorded>, Allowlist) {
    let out = Recorded::new();
    let mut allow = Allowlist::default();
    allow
        .allow_integration("seerr", BASE, (REGISTRATION.calls)())
        .unwrap();
    let client = bound(allow.clone(), out.clone());
    (client, out, allow)
}

#[tokio::test]
async fn another_registration_cannot_receive_or_confirm_a_request() {
    let (_, out, mut allow) = site();
    let request = submission(SiteScope::Movie);
    allow.switch("seerr").unwrap().set_actions(["request"]);
    allow
        .allow_integration("other", &format!("{BASE}{PATH}/17"), Calls::default())
        .unwrap();
    let mut client = bound(allow.clone(), out.clone());
    out.answer(Method::Get, "/api/v1/request/17", 200, &movie().to_string());
    assert!(client.request_status(17, &request).await.is_err());

    allow
        .allow_integration("second", BASE, (REGISTRATION.calls)())
        .unwrap();
    allow.switch("second").unwrap().set_actions(["request"]);
    client = bound(allow, out.clone());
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
    let movie = json!({"mediaType":"movie","mediaId":42,"userId":11,"is4k":false});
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

const LIST: &str = "/request?take=2&skip=0&sort=added&filter=all&requestedBy=11";
const ONE: &str = "/request/17";

fn recent(rows: &[Value], total: u32) -> String {
    json!({
        "results": rows,
        "pageInfo": {"results":total,"page":1,"pageSize":2,"pages":total.div_ceil(2)}
    })
    .to_string()
}

fn dated(mut row: Value, id: i64, at: chrono::DateTime<chrono::Utc>) -> Value {
    row["id"] = json!(id);
    row["createdAt"] = json!(at);
    row
}

#[tokio::test]
async fn lost_receipt_survives_a_restart_without_a_second_post() {
    use chrono::{Duration, Utc};
    for (request, mut item) in [
        (submission(SiteScope::Movie), movie()),
        (submission(SiteScope::Seasons(vec![1, 3])), show()),
    ] {
        let (client, out, allow) = site();
        let grant = allow.switch("seerr").unwrap();
        grant.set_actions(["request"]);
        let prior = dated(movie(), 13, Utc::now() - Duration::hours(1));
        out.answer(
            Method::Get,
            LIST,
            200,
            &recent(std::slice::from_ref(&prior), 1),
        );
        let before = client.request_view(&request).await.unwrap();
        let stored = serde_json::to_string(&before).unwrap();
        assert!(!stored.contains(BASE) && !stored.contains("test-key"));
        let started = Utc::now();
        out.fail_once(Method::Post, PATH, "interrupted");
        assert!(
            client
                .submit_request(&request, &Authority(true))
                .await
                .is_err()
        );
        let loaded = serde_json::from_str(&stored).unwrap();
        if item["type"] == "tv" {
            item["seasons"][0]["status"] = json!(3);
            item["seasons"][1]["status"] = json!(2);
        }
        let exact = dated(item, 17, Utc::now());
        out.answer(Method::Get, LIST, 200, &recent(&[exact.clone(), prior], 2));
        out.answer(Method::Get, ONE, 200, &exact.to_string());
        grant.set(Access::Read);
        for _ in 0..2 {
            let (number, receipt) = client
                .recover_request(&request, &loaded, started)
                .await
                .unwrap()
                .unwrap();
            assert_eq!(number, 17);
            if exact["type"] == "tv" {
                assert_eq!(receipt.season_statuses.get(&3), Some(&Some(3)));
                assert_eq!(receipt.season_statuses.get(&1), Some(&Some(2)));
            }
        }
        let sent = out.calls_sent();
        assert_eq!(sent.iter().filter(|c| c.method != Method::Get).count(), 1);
        assert_eq!(sent.iter().filter(|c| c.url.ends_with(ONE)).count(), 2);
        assert_eq!(sent.iter().filter(|c| c.url.ends_with(LIST)).count(), 5);
    }
}

#[tokio::test]
async fn concurrent_or_older_receipts_cannot_be_adopted() {
    use chrono::{Duration, Utc};
    let (client, out, _) = site();
    let request = submission(SiteScope::Seasons(vec![1, 3]));
    let old_date = Utc::now() - Duration::days(1);
    let prior = dated(show(), 12, old_date);
    let original = recent(std::slice::from_ref(&prior), 1);
    out.answer(Method::Get, LIST, 200, &original);
    let before = client.request_view(&request).await.unwrap();
    let start = Utc::now();
    let exact = dated(show(), 17, Utc::now());
    let single = recent(&[exact.clone(), prior.clone()], 2);
    let two = recent(&[dated(show(), 18, Utc::now()), exact.clone()], 3);
    out.answer(Method::Get, ONE, 200, &exact.to_string());
    for value in [
        original,
        two.clone(),
        recent(&[dated(show(), 17, old_date), prior.clone()], 2),
        recent(
            &[dated(show(), 17, Utc::now()), dated(show(), 11, old_date)],
            2,
        ),
        recent(
            &[
                exact.clone(),
                dated(show(), 12, old_date - Duration::seconds(1)),
            ],
            2,
        ),
        recent(std::slice::from_ref(&exact), 1),
    ] {
        out.answer_once(Method::Get, LIST, 200, &value, &[]);
        assert!(
            client
                .recover_request(&request, &before, start)
                .await
                .unwrap()
                .is_none()
        );
    }
    out.answer_once(Method::Get, LIST, 200, &single, &[]);
    out.answer_once(Method::Get, LIST, 200, &two, &[]);
    assert!(
        client
            .recover_request(&request, &before, start)
            .await
            .unwrap()
            .is_none()
    );
    for (pointer, value) in [
        ("/media/tmdbId", json!(88)),
        ("/seasons/0/seasonNumber", json!(2)),
        ("/is4k", json!(true)),
        ("/requestedBy/id", json!(55)),
        ("/createdAt", json!(old_date)),
    ] {
        let mut wrong = exact.clone();
        *wrong.pointer_mut(pointer).unwrap() = value;
        out.answer_once(Method::Get, LIST, 200, &single, &[]);
        out.answer_once(Method::Get, ONE, 200, &wrong.to_string(), &[]);
        assert!(
            client
                .recover_request(&request, &before, start)
                .await
                .is_err()
        );
        out.answer_once(
            Method::Get,
            LIST,
            200,
            &recent(&[wrong, prior.clone()], 2),
            &[],
        );
        assert!(
            client
                .recover_request(&request, &before, start)
                .await
                .ok()
                .flatten()
                .is_none()
        );
    }
    assert!(out.calls_sent().iter().all(|c| c.method == Method::Get));
}

#[tokio::test]
async fn bad_or_unrelated_request_pages_are_never_used() {
    use chrono::{Duration, Utc};
    let (mut client, out, mut allow) = site();
    let request = submission(SiteScope::Movie);
    let at = Utc::now() - Duration::hours(1);
    let first = dated(movie(), 13, at);
    let second = dated(movie(), 12, at);
    let good = recent(&[first.clone(), second.clone()], 4);
    for (pointer, replacement) in [
        ("/pageInfo/pages", json!(4)),
        ("/pageInfo/page", json!(2)),
        ("/pageInfo/pageSize", json!(4)),
        ("/pageInfo/results", json!(0)),
        ("/results/0/requestedBy/id", json!(22)),
        ("/results/0/id", json!(12)),
        ("/results/1/id", json!(14)),
        ("/results/0/createdAt", json!("bad")),
        ("/results/1/createdAt", json!(Utc::now())),
    ] {
        let mut page: Value = serde_json::from_str(&good).unwrap();
        *page.pointer_mut(pointer).unwrap() = replacement;
        out.answer_once(Method::Get, LIST, 200, &page.to_string(), &[]);
        assert!(client.request_view(&request).await.is_err(), "{pointer}");
    }
    for broken in [
        recent(&[first], 4),
        good.replace(r#""page":1"#, r#""page":1,"page":1"#),
    ] {
        out.answer_once(Method::Get, LIST, 200, &broken, &[]);
        assert!(client.request_view(&request).await.is_err());
    }
    out.answer(Method::Get, LIST, 200, &recent(&[], 0));
    let before = client.request_view(&request).await.unwrap();
    let started = Utc::now();
    let exact = dated(movie(), 17, Utc::now());
    out.answer(
        Method::Get,
        LIST,
        200,
        &recent(std::slice::from_ref(&exact), 1),
    );
    out.answer(Method::Get, ONE, 200, &exact.to_string());
    assert!(
        client
            .recover_request(&request, &before, started)
            .await
            .unwrap()
            .is_some()
    );
    let n = out.calls_sent().len();
    let mut stale = before.clone();
    stale.observed_at = started - Duration::minutes(6);
    assert!(
        client
            .recover_request(&request, &stale, started)
            .await
            .is_err()
    );
    for wrong in [
        SiteSubmission {
            user_id: 12,
            ..request.clone()
        },
        SiteSubmission {
            tmdb_id: 55,
            ..request.clone()
        },
        submission(SiteScope::Seasons(vec![1])),
    ] {
        assert!(
            client
                .recover_request(&wrong, &before, started)
                .await
                .is_err()
        );
    }
    let mut broken = before.clone();
    broken.integration = "other".into();
    assert!(
        client
            .recover_request(&request, &broken, started)
            .await
            .is_err()
    );
    let mut other = before.clone();
    other.site = "other".into();
    assert!(
        client
            .recover_request(&request, &other, started)
            .await
            .is_err()
    );
    let mut moved = before.clone();
    moved.endpoint = "other".into();
    assert!(
        client
            .recover_request(&request, &moved, started)
            .await
            .is_err()
    );
    assert!(client.recover_request(&request, &before, at).await.is_err());
    allow
        .allow_integration("other", &format!("{BASE}{PATH}"), Calls::default())
        .unwrap();
    client = bound(allow, out.clone());
    assert!(client.request_view(&request).await.is_err());
    assert!(
        client
            .recover_request(&request, &before, started)
            .await
            .is_err()
    );
    assert_eq!(out.calls_sent().len(), n);
    assert!(out.calls_sent().iter().all(|c| c.method == Method::Get));
}

#[tokio::test]
async fn a_later_decision_cannot_confirm_an_earlier_approval() {
    use chrono::Utc;
    let (client, out, _) = site();
    let request = submission(SiteScope::Seasons(vec![1, 3]));
    out.answer(Method::Get, LIST, 200, &recent(&[], 0));
    let before = client.request_view(&request).await.unwrap();
    let started = Utc::now();
    let mut earlier = dated(show(), 17, Utc::now());
    earlier["seasons"][0]["status"] = json!(2);
    out.answer(Method::Get, ONE, 200, &earlier.to_string());
    for pointer in ["/status", "/seasons/0/status"] {
        let mut changed = earlier.clone();
        *changed.pointer_mut(pointer).unwrap() = json!(3);
        for row in [&earlier, &changed] {
            out.answer_once(
                Method::Get,
                LIST,
                200,
                &recent(std::slice::from_ref(row), 1),
                &[],
            );
        }
        assert!(
            client
                .recover_request(&request, &before, started)
                .await
                .unwrap()
                .is_none()
        );
    }
    assert!(out.calls_sent().iter().all(|c| c.method == Method::Get));
}
