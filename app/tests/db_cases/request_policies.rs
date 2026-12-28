use super::*;

#[tokio::test]
async fn request_policy_preview_is_owner_only_and_leaves_no_receipt_or_grant() {
    let Some(t) = TestDb::new("request_policy_preview").await else {
        return;
    };
    let state = state(&t.pool, Journal::new());
    let (token, _) = granted(&state, "All permissions", vec![Grant::whole(Area::All)]).await;
    let app = routes::router(state);
    let path = "/api/v1/requests/policies/simulate";
    let key = [("authorization", token.as_str())];
    let owner = [("x-auth-request-email", "owner@example.com")];
    let body = r#"{"policy":{"defaults":{"seasons":"automatic","seasonsPerShow":2}},"scenario":{"media":"seasons","quality":"hd","admission":"plexShare","plexAccountId":"1007","seasons":[3,2,1],"at":"2026-01-08T10:00:00Z"}}"#;
    assert_eq!(
        call(&app, "POST", path, &[], Some(body)).await.0,
        StatusCode::UNAUTHORIZED
    );
    let (status, _, problem) = call(&app, "POST", path, &key, Some(body)).await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    assert!(
        problem["detail"]
            .as_str()
            .unwrap()
            .contains("Only the owner may simulate request policies."),
        "{problem}"
    );
    let (status, _, d) = call(&app, "POST", path, &owner, Some(body)).await;
    assert_eq!(status, StatusCode::OK, "{d}");
    assert_eq!(d["verdict"], "automatic");
    assert_eq!(d["actionSource"], "default");
    assert_eq!(d["keptSeasons"], serde_json::json!([1, 2]));
    assert_eq!(d["declinedSeasons"], serde_json::json!([3]));
    assert_eq!(
        d["reasons"],
        serde_json::json!(["seasonLimit", "automaticApproval"])
    );
    assert_eq!(d, call(&app, "POST", path, &owner, Some(body)).await.2);
    let invalid = body.replace("1007", "01007");
    assert_eq!(
        call(&app, "POST", path, &owner, Some(&invalid)).await.0,
        StatusCode::BAD_REQUEST
    );
    let counts:(i64,i64,i64)=sqlx::query_as("SELECT (SELECT count(*) FROM request_intents), (SELECT count(*) FROM request_viewer_grants), (SELECT revision FROM request_portal_policy)")
        .fetch_one(&t.pool).await.unwrap();
    assert_eq!(counts, (0, 0, 1));
    t.drop_db().await;
}
