//! Only two fresh complete reads of a previously confirmed part can release a reservation.
use super::*;

async fn observe(fx: &monitoring::Fx, at: i64, section: &str) -> usize {
    let pool = &fx.t.pool;
    let mut tx = fx.st.journal.begin(pool).await.unwrap();
    let n = native::reconcile_availability(
        &mut tx,
        "plex-a",
        &[section.to_owned()],
        Utc::now() + chrono::Duration::seconds(at),
    )
    .await
    .unwrap();
    tx.commit().await.unwrap();
    n
}

#[tokio::test]
async fn removal_requires_two_coherent_reads_and_reappearance_never_restarts_work() {
    let Some(fx) = monitoring::setup("availability_episode").await else {
        return;
    };
    let pool = &fx.t.pool;
    let portal = Portal::open(&fx.t).await;
    let first = portal.viewer(pool, 5001, "First", false).await;
    let id = portal
        .ask(&fx.st, &first, "show", 1396, &[2], Some(1))
        .await;
    approve(&fx.app, id).await;
    file(pool, 1396, "s2", 8121, Some((2, 1)), "Fixture.S02E01.1080p").await;
    visible_episodes(pool, 1396, &[8121]).await;
    sqlx::query(
        "UPDATE copies SET media_info='{\"resolution\":\"1920x1080\"}' WHERE engine_file_id=8121",
    )
    .execute(pool)
    .await
    .unwrap();
    sqlx::query(
        "UPDATE native_requests SET state='available',search_asked_at=NULL WHERE intent_id=$1",
    )
    .bind(id)
    .execute(pool)
    .await
    .unwrap();
    assert_eq!(observe(&fx, 1, "s2").await, 0);
    let armed: i64 =
        sqlx::query_scalar("SELECT count(*) FROM request_availability WHERE intent_id=$1")
            .bind(id)
            .fetch_one(pool)
            .await
            .unwrap();
    assert_eq!(armed, 1);
    visible_episodes(pool, 1396, &[]).await;
    assert_eq!(observe(&fx, 2, "s2").await, 0);
    assert_eq!(observe(&fx, 1, "s2").await, 0);
    assert_eq!(observe(&fx, 3, "s1").await, 0);
    assert_eq!(portal.both(&fx.app, &first, id).await, "available");
    assert_eq!(observe(&fx, 4, "s2").await, 1);
    assert_eq!(observe(&fx, 5, "s2").await, 0);
    assert_eq!(portal.both(&fx.app, &first, id).await, "removed");
    let next = portal
        .ask(&fx.st, &first, "show", 1396, &[2], Some(1))
        .await;
    assert_ne!(id, next);
    visible_episodes(pool, 1396, &[8121]).await;
    assert_eq!(observe(&fx, 6, "s2").await, 1);
    assert_eq!(observe(&fx, 7, "s2").await, 0);
    assert_eq!(portal.both(&fx.app, &first, id).await, "available");
    let seen: Vec<_> = rs::updates::feed(pool, 0)
        .await
        .unwrap()
        .into_iter()
        .filter(|row| {
            row.request_id == id
                && matches!(
                    row.event.as_str(),
                    "request.unavailable" | "request.available"
                )
        })
        .map(|row| row.event)
        .collect();
    assert_eq!(seen, vec!["request.unavailable", "request.available"]);
    let jobs: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM native_requests WHERE search_asked_at IS NOT NULL",
    )
    .fetch_one(pool)
    .await
    .unwrap();
    assert_eq!(jobs, 0);
    portal.close(fx.t).await;
}

#[tokio::test]
async fn reports_are_personal_owner_resolved_and_publish_once_even_if_intake_is_late() {
    let Some(fx) = monitoring::setup("viewer_report").await else {
        return;
    };
    let pool = &fx.t.pool;
    let portal = Portal::open(&fx.t).await;
    let first = portal.viewer(pool, 5001, "First", false).await;
    let other = portal.viewer(pool, 5002, "Other", false).await;
    let id = portal.ask(&fx.st, &first, "movie", 603, &[], None).await;
    assert!(
        !rs::updates::report(&portal.face, &first, id, "audio")
            .await
            .unwrap()
    );
    approve(&fx.app, id).await;
    sqlx::query(
        "UPDATE native_requests SET state='available',search_asked_at=NULL WHERE intent_id=$1",
    )
    .bind(id)
    .execute(pool)
    .await
    .unwrap();
    assert!(
        !rs::updates::report(&portal.face, &other, id, "audio")
            .await
            .unwrap()
    );
    assert!(
        !rs::updates::report(&portal.face, &first, id, "invalid")
            .await
            .unwrap()
    );
    assert!(
        rs::updates::report(&portal.face, &first, id, "audio")
            .await
            .unwrap()
    );
    assert!(
        !rs::updates::report(&portal.face, &first, id, "video")
            .await
            .unwrap()
    );
    assert!(
        rs::updates::personal_issues(&portal.face, &other, &[id])
            .await
            .unwrap()
            .is_empty()
    );
    let path = "/api/v1/requests/issues";
    let issues = get_ok(&fx.app, path).await;
    assert_eq!(issues[0]["category"], "audio", "{issues}");
    assert_eq!(issues[0]["requestId"], id);
    let url = format!("{path}/{}/resolve", issues[0]["id"]);
    let (key, _) = super::super::granted(
        &fx.st,
        "Key",
        vec![super::super::Grant::whole(super::super::Area::Acquire)],
    )
    .await;
    let key = [("authorization", key.as_str())];
    let body = json!({"requestId":id,"confirm":true}).to_string();
    assert_eq!(
        call(&fx.app, "GET", path, &key, None).await.0,
        StatusCode::FORBIDDEN
    );
    assert_eq!(
        call(&fx.app, "POST", &url, &key, Some(&body)).await.0,
        StatusCode::FORBIDDEN
    );
    for code in [StatusCode::OK, StatusCode::CONFLICT] {
        assert_eq!(
            call(&fx.app, "POST", &url, &OWNER, Some(&body)).await.0,
            code
        );
    }
    intents::process_new(pool, &fx.st.journal, &request_rules())
        .await
        .unwrap();
    assert_eq!(get_ok(&fx.app, path).await, json!([]));
    let events: Vec<_> = rs::updates::feed(pool, 0)
        .await
        .unwrap()
        .into_iter()
        .filter(|u| u.event.starts_with("request.issue"))
        .map(|u| u.event)
        .collect();
    assert_eq!(events, vec!["request.issueOpened", "request.issueResolved"]);
    let mine = rs::updates::personal_issues(&portal.face, &first, &[id])
        .await
        .unwrap();
    assert!(mine[0].resolved_at.is_some());
    assert_eq!(portal.both(&fx.app, &first, id).await, "available");
    portal.close(fx.t).await;
}

/// A library keeps one file of a title. An HD request stays available when that file becomes 4K; a
/// 4K request is retired when only an HD file is left, and comes back with the 4K one. A file whose
/// dimensions are not known settles nothing.
#[tokio::test]
async fn hd_does_not_stand_for_4k_and_missing_dimensions_never_retire_a_request() {
    for four_k in [false, true] {
        let name = if four_k {
            "availability_4k"
        } else {
            "availability_hd"
        };
        let Some(fx) = monitoring::setup(name).await else {
            return;
        };
        let portal = Portal::open(&fx.t).await;
        let pool = &fx.t.pool;
        title(pool, "movie", 603, None, "Fixture Film").await;
        file(pool, 603, "s1", 9603, None, "Fixture.Film.1999.WEB-DL-GRP").await;
        readable(pool, 603, &[9603]).await;
        let measured = async |resolution: &str| {
            sqlx::query("UPDATE copies SET media_info=jsonb_build_object('resolution',$1::text) WHERE engine_file_id=9603")
                .bind(resolution).execute(pool).await.unwrap();
        };
        let (own, other, third) = if four_k {
            ("3840x2160", "1920x1080", "1280x720")
        } else {
            ("1920x1080", "3840x2160", "4096x2160")
        };
        measured(own).await;
        let token = portal.viewer(pool, 5001, "First Viewer", false).await;
        let id = portal.ask(&fx.st, &token, "movie", 603, &[], None).await;
        approve(&fx.app, id).await;
        if four_k {
            sqlx::query(
                "UPDATE request_intents SET is_4k=true,target_library='films',target_revision=1,
                     target_library_revision=(SELECT revision FROM defined_libraries WHERE id='films'),
                     target_profile_hash='fixture' WHERE id=$1",
            )
            .bind(id)
            .execute(pool)
            .await
            .unwrap();
        }
        pass(&fx.st).await;
        assert_eq!(portal.both(&fx.app, &token, id).await, "available");
        // Two complete readings in a row retire it; one that has it again brings it back.
        let retired = i64::from(four_k);
        for (at, resolution, transitions) in [
            (1, own, 0),
            (2, "", 0),
            (3, "unknown", 0),
            (4, other, 0),
            (5, other, retired),
            (6, third, 0),
            (7, own, retired),
        ] {
            measured(resolution).await;
            assert_eq!(
                i64::try_from(observe(&fx, at, "s1").await).unwrap(),
                transitions,
                "4K: {four_k}, observation {at}"
            );
            assert_eq!(
                portal.both(&fx.app, &token, id).await,
                if four_k && (5..=6).contains(&at) {
                    "removed"
                } else {
                    "available"
                },
                "4K: {four_k}, observation {at}"
            );
        }
        assert!(bodies(pool, "search_decided").await.is_empty());
        portal.close(fx.t).await;
    }
}
