//! Withdraw one local receipt before approval without cancelling shared work.
use super::*;
use rs::updates::{viewer_decisions, withdraw};

#[tokio::test]
async fn private_withdrawal_releases_only_the_right_viewers_reservation_once() {
    let Some(fx) = monitoring::setup("private_withdrawal").await else {
        return;
    };
    let pool = &fx.t.pool;
    let portal = Portal::open(&fx.t).await;
    let token = portal.viewer(pool, 5001, "First", false).await;
    let other = portal.viewer(pool, 5002, "Second", false).await;
    let first = portal.ask(&fx.st, &token, "movie", 603, &[], None).await;
    let second = portal.ask(&fx.st, &other, "movie", 603, &[], None).await;
    approve(&fx.app, second).await;
    let notes = viewer_decisions(&portal.face, &token, &[first, second])
        .await
        .unwrap();
    assert_eq!(notes.len(), 1);
    assert_eq!(notes[0].intent_id, first);
    assert!(notes[0].can_withdraw);
    for (who, which) in [(&other, first), (&token, second), (&other, second)] {
        assert!(!withdraw(&portal.face, who, which).await.unwrap());
    }
    let (a, b) = tokio::join!(
        withdraw(&portal.face, &token, first),
        withdraw(&portal.face, &token, first)
    );
    assert_ne!(a.unwrap(), b.unwrap());
    let notes = viewer_decisions(&portal.face, &token, &[first])
        .await
        .unwrap();
    assert!(notes[0].withdrawn && !notes[0].can_withdraw);
    let page = get_ok(
        &fx.app,
        "/api/v1/requests?view=window&native=true&status=withdrawn&movie_size=10",
    )
    .await;
    assert_eq!(page["window"]["order"], json!([format!("native-{first}")]));
    assert_eq!(page["window"]["native"][0]["withdrawn"], true);
    let waiting = get_ok(
        &fx.app,
        "/api/v1/requests?view=window&native=true&status=waiting&movie_size=10",
    )
    .await;
    assert_eq!(waiting["window"]["order"], json!([]));
    assert_ne!(act(&fx.app, first, "approve", None).await.0, StatusCode::OK);
    for _ in 0..2 {
        intents::process_new(pool, &fx.st.journal, &request_rules())
            .await
            .unwrap();
    }
    assert!(!withdraw(&portal.face, &token, first).await.unwrap());
    let timeline = rs::updates::feed(pool, 0).await.unwrap();
    assert_eq!(
        timeline
            .iter()
            .filter(|u| u.request_id == first && u.event == "request.withdrawn")
            .count(),
        1
    );
    let state: Vec<(i64, String)> =
        sqlx::query_as("SELECT intent_id,state FROM native_requests ORDER BY intent_id")
            .fetch_all(pool)
            .await
            .unwrap();
    assert_eq!(
        state,
        vec![(first, "declined".into()), (second, "approved".into())]
    );
    assert!(
        rs::updates::inbox(&portal.face, &other, None)
            .await
            .unwrap()
            .0
            .iter()
            .all(|u| u.intent_id != first)
    );
    let fresh = portal.ask(&fx.st, &token, "movie", 603, &[], None).await;
    assert_ne!(first, fresh);
    portal.close(fx.t).await;
}

#[tokio::test]
async fn approval_and_withdrawal_have_only_one_winner() {
    let Some(fx) = monitoring::setup("withdrawal_race").await else {
        return;
    };
    let pool = &fx.t.pool;
    let portal = Portal::open(&fx.t).await;
    let token = portal.viewer(pool, 5001, "First", false).await;
    let id = portal.ask(&fx.st, &token, "movie", 603, &[], None).await;
    let (withdrawn, (status, _)) = tokio::join!(
        withdraw(&portal.face, &token, id),
        act(&fx.app, id, "approve", None)
    );
    let withdrawn = withdrawn.unwrap();
    assert_ne!(withdrawn, status == StatusCode::OK);
    intents::process_new(pool, &fx.st.journal, &request_rules())
        .await
        .unwrap();
    let state: String = sqlx::query_scalar("SELECT state FROM native_requests WHERE intent_id=$1")
        .bind(id)
        .fetch_one(pool)
        .await
        .unwrap();
    assert_eq!(state, if withdrawn { "declined" } else { "approved" });
    let queue: i64 =
        sqlx::query_scalar("SELECT count(*) FROM request_withdrawals WHERE settled_at IS NULL")
            .fetch_one(pool)
            .await
            .unwrap();
    assert_eq!(queue, 0);
    portal.close(fx.t).await;
}

#[tokio::test]
async fn a_withdrawn_episode_disappears_from_the_manager_alternative_immediately() {
    let Some(fx) = monitoring::setup("withdrawn_episode").await else {
        return;
    };
    let pool = &fx.t.pool;
    let portal = Portal::open(&fx.t).await;
    let token = portal.viewer(pool, 5001, "First", false).await;
    let id = portal
        .ask(&fx.st, &token, "show", 1396, &[2], Some(1))
        .await;
    let path = format!("/api/v1/requests/intents/{id}/episode");
    let window = "/api/v1/requests?view=window&status=waiting&show_size=10";
    let detail = get_ok(&fx.app, &path).await;
    assert_eq!(detail["allowed"]["approve"], true, "{detail}");
    assert!(withdraw(&portal.face, &token, id).await.unwrap());
    for _ in 0..2 {
        assert_eq!(
            call(&fx.app, "GET", &path, &OWNER, None).await.0,
            StatusCode::CONFLICT
        );
        let page = get_ok(&fx.app, window).await;
        assert_eq!(page["window"]["order"], json!([]), "{page}");
        assert!(
            native::intent(pool, id)
                .await
                .unwrap()
                .unwrap()
                .episode_state
                .is_none()
        );
        intents::process_new(pool, &fx.st.journal, &request_rules())
            .await
            .unwrap();
    }
    portal.close(fx.t).await;
}
