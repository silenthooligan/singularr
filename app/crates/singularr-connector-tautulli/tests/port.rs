use singularr_connector_tautulli::{Endpoint, PAGE_MAX, REGISTRATION};
use singularr_sdk::NaiveDate;
use singularr_sdk::async_trait;
use singularr_sdk::error::OutboundError;
use singularr_sdk::http::{OutResponse, QueryEndpoint, check_calls};
use singularr_sdk::kinds::{EngineError, PlayHistory};
use std::sync::{Arc, Mutex};

type Query = Vec<(String, String)>;

struct Reply {
    body: &'static str,
    queries: Mutex<Vec<Query>>,
}

impl Endpoint for Reply {
    fn scrubbed(&self, text: &str) -> String {
        text.to_owned()
    }
}

#[async_trait]
impl QueryEndpoint for Reply {
    async fn get(&self, params: &[(&str, String)]) -> Result<OutResponse, OutboundError> {
        self.queries.lock().unwrap().push(
            params
                .iter()
                .map(|(k, v)| ((*k).to_string(), v.clone()))
                .collect(),
        );
        Ok(OutResponse {
            status: 200,
            headers: vec![],
            body: self.body.as_bytes().to_vec(),
        })
    }
}

fn adapter(body: &'static str) -> (Box<dyn PlayHistory>, Arc<Reply>) {
    let endpoint = Arc::new(Reply {
        body,
        queries: Mutex::default(),
    });
    let adapter = (REGISTRATION.connect)("family-history".into(), endpoint.clone());
    (Box::new(adapter), endpoint)
}

#[test]
fn manifest_and_read_commands_conform_to_the_sdk() {
    let m = REGISTRATION.manifest;
    singularr_sdk::testkit::check_manifest(m).unwrap();
    check_calls(&(REGISTRATION.calls)()).unwrap();
    assert_eq!(m.type_id, "tautulli");
    assert!(m.actions.is_empty());
}

#[tokio::test]
async fn paging_uses_source_rows_and_passes_filters_as_data() {
    let (connector, endpoint) = adapter(
        r#"{"response":{"result":"success","data":{"recordsFiltered":"12","data":[{},{"row_id":"8","title":"The Lake","started":"100","media_type":"episode","media_index":"2"}]}}}"#,
    );
    let day = NaiveDate::from_ymd_opt(2026, 11, 6).unwrap();
    let page = connector.plays(3, u32::MAX, Some(day)).await.unwrap();
    assert_eq!(connector.id(), "family-history");
    assert_eq!((page.received, page.plays.len(), page.total), (2, 1, 12));
    assert_eq!((page.plays[0].id, page.plays[0].episode), (8, Some(2)));
    connector.plays(9, 0, None).await.unwrap();
    let calls = endpoint.queries.lock().unwrap();
    assert_eq!(
        calls[0],
        [
            ("cmd".into(), "get_history".into()),
            ("grouping".into(), "0".into()),
            ("start".into(), "3".into()),
            ("length".into(), PAGE_MAX.to_string()),
            ("after".into(), "2026-11-06".into()),
        ]
    );
    assert!(calls[1].contains(&("length".into(), "1".into())));
    assert!(!calls[1].iter().any(|(key, _)| key == "after"));
}

#[tokio::test]
async fn successful_empty_lists_are_distinct_from_incomplete_responses() {
    let (history, _) =
        adapter(r#"{"response":{"result":"success","data":{"data":[],"recordsFiltered":0}}}"#);
    assert_eq!(history.plays(0, 20, None).await.unwrap().received, 0);
    let (users, _) = adapter(r#"{"response":{"result":"success","data":[]}}"#);
    assert!(users.users().await.unwrap().is_empty());
    for body in [
        r#"{"response":{"result":"success"}}"#,
        r#"{"response":{"result":"success","data":"upstream text"}}"#,
    ] {
        let (bad, _) = adapter(body);
        assert!(matches!(
            bad.plays(0, 20, None).await,
            Err(EngineError::Decode {
                what: "history",
                ..
            })
        ));
        assert!(matches!(
            bad.users().await,
            Err(EngineError::Decode { what: "users", .. })
        ));
        assert!(matches!(
            bad.status().await,
            Err(EngineError::Decode { what: "info", .. })
        ));
    }
}

#[tokio::test]
async fn info_and_users_are_native_reads() {
    let (connector, info) =
        adapter(r#"{"response":{"result":"success","data":{"tautulli_version":"v2.15.2"}}}"#);
    assert_eq!(
        connector.status().await.unwrap().version.as_deref(),
        Some("v2.15.2")
    );
    assert!(info.queries.lock().unwrap()[0].contains(&("cmd".into(), "get_tautulli_info".into())));
    let (connector, users) = adapter(
        r#"{"response":{"result":"success","data":[{"user_id":"9","friendly_name":"Alex","is_admin":1}]}}"#,
    );
    let people = connector.users().await.unwrap();
    assert_eq!(
        (people[0].id, people[0].name.as_deref(), people[0].admin),
        (9, Some("Alex"), true)
    );
    assert!(users.queries.lock().unwrap()[0].contains(&("cmd".into(), "get_users".into())));
}
