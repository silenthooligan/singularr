//! Protected from processing (#254 S11): the protections routes and their grant, and the tag read
//! that protects the titles a manager tag keeps away, once.
use super::*;
use singularr::processing::protections;

const OWNER: [(&str, &str); 1] = [("x-auth-request-email", "owner@example.com")];
const DAMSEL: i64 = 763215;
const KINGDOM: i64 = 1495;
const AVATAR: i64 = 82452;

/// The recorded catalog with a processing service whose protecting tag is `bridge-keep`.
async fn protecting(name: &str) -> Option<(TestDb, AppState)> {
    let t = TestDb::new(name).await?;
    let recorded = Recorded::new();
    let journal = Journal::new();
    ledger_catalog(&t.pool, &journal, &recorded).await;
    let st = state_on(&t.pool, journal, &[("BRIDGE_URL", BRIDGE)], recorded);
    Some((t, st))
}

async fn tag(pool: &PgPool, tmdb: i64, tags: &str) {
    sqlx::query(
        "UPDATE title_engines SET tags = $2::text[]
         WHERE title_id = (SELECT id FROM titles WHERE tmdb_id = $1)",
    )
    .bind(tmdb)
    .bind(tags)
    .execute(pool)
    .await
    .unwrap();
}

/// A lost journal transaction rolls back both the state and the event.
#[tokio::test]
async fn protection_changes_commit_with_their_events() {
    struct Refuse;
    #[async_trait::async_trait]
    impl singularr::core::journal::Fence for Refuse {
        async fn check(&self, _: &mut sqlx::PgConnection) -> Result<(), sqlx::Error> {
            Err(sqlx::Error::Protocol("test journal refused".into()))
        }
    }
    let Some((t, st)) = protecting("protection_rollback").await else {
        return;
    };
    let pool = &t.pool;
    let failing = st.journal.fenced(std::sync::Arc::new(Refuse));
    let latest = || singularr::core::store::latest_event_id(pool);
    let before = latest().await.unwrap();
    assert!(
        protections::set(pool, &failing, "movie", KINGDOM, None, "owner")
            .await
            .is_err()
    );
    assert!(
        protections::of(pool, "movie", KINGDOM)
            .await
            .unwrap()
            .is_none()
    );
    assert_eq!(latest().await.unwrap(), before);
    let row = protections::set(pool, &st.journal, "movie", KINGDOM, None, "owner")
        .await
        .unwrap();
    let after = latest().await.unwrap();
    assert!(after > before);
    assert!(
        protections::clear(pool, &failing, "movie", KINGDOM, &[], "owner")
            .await
            .is_err()
    );
    assert_eq!(
        protections::of(pool, "movie", KINGDOM).await.unwrap(),
        Some(row)
    );
    assert_eq!(latest().await.unwrap(), after);
}

/// An early pass reads neither the marker nor a partial snapshot as final.
#[tokio::test]
async fn the_tag_read_waits_for_every_manager_catalog() {
    use singularr::lifecycle::claims;
    let Some(t) = TestDb::new("protection_first_read").await else {
        return;
    };
    let pool = &t.pool;
    let journal = Journal::new();
    let recorded = Recorded::new();
    let st = state_on(
        pool,
        journal.clone(),
        &[
            ("BRIDGE_URL", BRIDGE),
            ("RADARR_API_KEY", "k"),
            ("SONARR_API_KEY", "k"),
        ],
        recorded.clone(),
    );
    let read = || protections::read_ready_tags(pool, &st.engines);
    let unread = || protections::unread(pool, &st.engines);
    assert_eq!(read().await.unwrap(), 0);
    assert_eq!(unread().await.unwrap(), ["bridge-keep"]);
    ledger_catalog(pool, &journal, &recorded).await;
    tag(pool, KINGDOM, "{bridge-keep}").await;
    tag(pool, DAMSEL, "{bridge-keep}").await;
    let king = title_with_tmdb(pool, KINGDOM).await;
    let clear = title_with_tmdb(pool, DAMSEL).await;
    // The test catalog reads its files without the job that marks a full pass.
    sqlx::query("DELETE FROM markers WHERE name=$1")
        .bind(claims::FILES_FULL_AT)
        .execute(pool)
        .await
        .unwrap();
    for manager in ["radarr", "sonarr"] {
        assert_eq!(read().await.unwrap(), 0);
        assert!(
            protections::of(pool, "movie", KINGDOM)
                .await
                .unwrap()
                .is_none()
        );
        assert!(
            protections::protected(pool, king, &unread().await.unwrap())
                .await
                .unwrap()
        );
        claims::mark(
            &mut pool.acquire().await.unwrap(),
            manager,
            claims::FILES_FULL_AT,
            chrono::Utc::now(),
        )
        .await
        .unwrap();
        if manager == "radarr" {
            assert!(
                protections::clear(
                    pool,
                    &journal,
                    "movie",
                    DAMSEL,
                    &unread().await.unwrap(),
                    "owner"
                )
                .await
                .unwrap()
            );
        }
    }
    assert_eq!(read().await.unwrap(), 1);
    assert!(unread().await.unwrap().is_empty());
    assert!(protections::protected(pool, king, &[]).await.unwrap());
    assert!(!protections::protected(pool, clear, &[]).await.unwrap());
    assert_eq!(read().await.unwrap(), 0);
}

/// The titles a manager tag keeps away are protected once, by the first read of the tag: a second
/// read changes nothing, a title a person cleared stays cleared, and a tag put on after the read
/// protects nothing for Singularr's flows.
#[tokio::test]
async fn the_tag_read_protects_the_tagged_titles_once_and_keeps_a_persons_clear() {
    let Some((t, st)) = protecting("processing_protections_tags").await else {
        return;
    };
    let pool = &t.pool;
    let app = routes::router(st.clone());
    tag(pool, KINGDOM, "{bridge-keep}").await;
    // The tag as its owner typed it in the manager: case and spaces do not matter.
    tag(pool, DAMSEL, "{\" Bridge-Keep\"}").await;
    let kingdom = title_with_tmdb(pool, KINGDOM).await;
    let damsel = title_with_tmdb(pool, DAMSEL).await;
    let avatar = title_with_tmdb(pool, AVATAR).await;
    let unread = protections::unread(pool, &st.engines).await.unwrap();
    assert_eq!(unread, vec!["bridge-keep".to_string()]);
    // Before the read, the tag stands for the protection of a title with no row.
    for (title, held) in [(kingdom, true), (damsel, true), (avatar, false)] {
        assert_eq!(
            protections::protected(pool, title, &unread).await.unwrap(),
            held,
            "title {title}"
        );
    }
    // The worker is absent. A retry must honor an unread manager tag before
    // consulting the worker, even for a failed run that predates the saved title key.
    sqlx::query(
        "INSERT INTO processing_runs (id,integration,job_id,flow,trigger_text,state,created_at,raw,
            requested_by,controller,flow_key,flow_version,class,title_id)
         VALUES ('worker:tagged','worker','tagged','flow','manual','failed',now(),'{}',
            'user:original',true,'flow',1,'hand',$1)",
    )
    .bind(damsel)
    .execute(pool)
    .await
    .unwrap();
    let retry = "/api/v1/processing/runs/worker:tagged/retry";
    let (status, _, denied) = call(&app, "POST", retry, &OWNER, None).await;
    assert_eq!(status, StatusCode::FORBIDDEN, "{denied}");
    assert_eq!(denied["detail"], protections::PROTECTED);
    assert_eq!(
        protections::unread(pool, &st.engines).await.unwrap(),
        unread
    );
    // A person clears one before any read: the clear holds against the read to come.
    let path = format!("/api/v1/processing/protections/movie-{DAMSEL}");
    let (status, _, body) = call(&app, "DELETE", &path, &OWNER, None).await;
    assert_eq!(status, StatusCode::NO_CONTENT, "{body}");
    let cleared = protections::of(pool, "movie", DAMSEL)
        .await
        .unwrap()
        .expect("the clear kept the row");
    assert!(!cleared.holds());
    assert_eq!(cleared.set_by, "tag:bridge-keep");
    assert!(!protections::protected(pool, damsel, &unread).await.unwrap());

    let row = singularr::processing::store::one(pool, "worker:tagged")
        .await
        .unwrap()
        .unwrap();
    assert!(
        !protections::retry_protected(&mut pool.acquire().await.unwrap(), &st.engines, &row)
            .await
            .unwrap()
    );

    // The read protects the tagged title that has no row, and only it.
    assert_eq!(protections::read_tags(pool, &unread).await.unwrap(), 1);
    let read = protections::of(pool, "movie", KINGDOM)
        .await
        .unwrap()
        .expect("the read protected the tagged title");
    assert!(read.holds());
    assert_eq!(
        (read.set_by.as_str(), read.reason.as_deref()),
        ("tag:bridge-keep", Some("Tag bridge-keep"))
    );
    let marker = singularr::core::markers::get(pool, "processing", protections::TAGS_READ)
        .await
        .unwrap();
    assert_eq!(marker, Some(serde_json::json!({"tags": ["bridge-keep"]})));
    // Read again: nothing changes, and the tag is read.
    assert_eq!(protections::read_tags(pool, &unread).await.unwrap(), 0);
    assert!(
        protections::unread(pool, &st.engines)
            .await
            .unwrap()
            .is_empty()
    );
    assert!(
        !protections::of(pool, "movie", DAMSEL)
            .await
            .unwrap()
            .unwrap()
            .holds()
    );

    // After the read, only Singularr's mark is honored: a tag put on later protects nothing.
    tag(pool, AVATAR, "{bridge-keep}").await;
    let unread = protections::unread(pool, &st.engines).await.unwrap();
    assert!(unread.is_empty());
    assert!(!protections::protected(pool, avatar, &unread).await.unwrap());
    assert_eq!(protections::read_tags(pool, &unread).await.unwrap(), 0);
    assert!(
        protections::of(pool, "show", AVATAR)
            .await
            .unwrap()
            .is_none()
    );
    tag(pool, AVATAR, "{}").await;

    // The marker lost, a read again finds every tagged title with a row: nothing changes.
    sqlx::query("DELETE FROM markers WHERE scope = 'processing' AND name = $1")
        .bind(protections::TAGS_READ)
        .execute(pool)
        .await
        .unwrap();
    let all = vec!["bridge-keep".to_string()];
    assert_eq!(protections::read_tags(pool, &all).await.unwrap(), 0);
    assert!(
        !protections::of(pool, "movie", DAMSEL)
            .await
            .unwrap()
            .unwrap()
            .holds(),
        "a person's clear stands"
    );
    assert_eq!(
        protections::of(pool, "movie", KINGDOM).await.unwrap(),
        Some(read)
    );

    // The list shows what holds now.
    let listed = get_ok(&app, "/api/v1/processing/protections").await;
    let titles: Vec<(&str, &str)> = listed["protections"]
        .as_array()
        .unwrap()
        .iter()
        .map(|p| (p["title"].as_str().unwrap(), p["by"].as_str().unwrap()))
        .collect();
    assert_eq!(titles, vec![("movie-1495", "tag:bridge-keep")]);
}

/// Setting and clearing a protection needs the `processing` grant's `protections`: a key without
/// the area is refused, a key whose grant covers only `runs` can neither set nor clear one, and
/// one whose grant covers `protections` can. What is wrong with a request is a 400 or a 404.
#[tokio::test]
async fn a_protection_needs_the_processing_grant_and_a_runs_key_cannot_clear_one() {
    let Some((t, st)) = protecting("processing_protections_grant").await else {
        return;
    };
    let pool = &t.pool;
    let app = routes::router(st.clone());
    use singularr::core::store as events;
    let before = events::latest_event_id(pool).await.unwrap();
    let kingdom = format!("/api/v1/processing/protections/movie-{KINGDOM}");
    let damsel = format!("/api/v1/processing/protections/movie-{DAMSEL}");
    let (status, _, set) = call(
        &app,
        "PUT",
        &kingdom,
        &OWNER,
        Some(r#"{"reason":"  Kept as the theatrical master  "}"#),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{set}");
    assert_eq!(
        (&set["title"], &set["reason"]),
        (
            &serde_json::json!("movie-1495"),
            &serde_json::json!("Kept as the theatrical master")
        )
    );
    let owner_set = protections::of(pool, "movie", KINGDOM)
        .await
        .unwrap()
        .unwrap();
    assert!(owner_set.holds());

    let (runs, _) = granted(
        &st,
        "Runs",
        vec![Grant::only(Area::Processing, &[(SINGULARR, &["runs"])])],
    )
    .await;
    let (other, _) = granted(&st, "No processing", all_but(&[Area::Processing])).await;
    for key in [&runs, &other] {
        let auth = [("authorization", key.as_str())];
        let (status, _, refused) = call(&app, "PUT", &damsel, &auth, Some("{}")).await;
        assert_eq!(status, StatusCode::FORBIDDEN, "{refused}");
        let (status, _, refused) = call(&app, "DELETE", &kingdom, &auth, None).await;
        assert_eq!(status, StatusCode::FORBIDDEN, "{refused}");
    }
    assert!(
        protections::of(pool, "movie", DAMSEL)
            .await
            .unwrap()
            .is_none()
    );
    assert_eq!(
        protections::of(pool, "movie", KINGDOM).await.unwrap(),
        Some(owner_set.clone()),
        "a key that may not clear left the protection as it was"
    );

    let (keeper, keeper_id) = granted(
        &st,
        "Keeper",
        vec![Grant::only(
            Area::Processing,
            &[(SINGULARR, &["protections"])],
        )],
    )
    .await;
    let auth = [("authorization", keeper.as_str())];
    let (status, _, set) = call(&app, "PUT", &damsel, &auth, Some("{}")).await;
    assert_eq!(status, StatusCode::OK, "{set}");
    assert_eq!(set["reason"], serde_json::Value::Null);
    let by_key = protections::of(pool, "movie", DAMSEL)
        .await
        .unwrap()
        .unwrap();
    assert!(
        by_key.set_by.starts_with("key:") && by_key.set_by.contains(&keeper_id.to_string()),
        "{}",
        by_key.set_by
    );
    let (status, _, listed) =
        call(&app, "GET", "/api/v1/processing/protections", &auth, None).await;
    assert_eq!(status, StatusCode::OK, "{listed}");
    assert_eq!(listed["protections"].as_array().unwrap().len(), 2);
    let (status, _, body) = call(&app, "DELETE", &damsel, &auth, None).await;
    assert_eq!(status, StatusCode::NO_CONTENT, "{body}");
    let (status, _, body) = call(&app, "DELETE", &damsel, &auth, None).await;
    assert_eq!(status, StatusCode::NOT_FOUND, "a second clear: {body}");
    let cleared = protections::of(pool, "movie", DAMSEL)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(cleared.cleared_by.as_deref(), Some(by_key.set_by.as_str()));

    // Setting the title again replaces the current row but not who cleared it.
    let (status, _, again) = call(&app, "PUT", &damsel, &OWNER, Some("{}")).await;
    assert_eq!(status, StatusCode::OK, "{again}");
    let history: Vec<_> = events::events_after(pool, before, 100)
        .await
        .unwrap()
        .into_iter()
        .filter(|e| e.kind.starts_with("processing_protection_"))
        .collect();
    assert_eq!(
        history.len(),
        4,
        "forbidden calls and a second clear leave no event"
    );
    let actor = owner_set.set_by.as_str();
    let keeper = by_key.set_by.as_str();
    let id = title_with_tmdb(pool, DAMSEL).await.to_string();
    for (change, (action, who)) in history.iter().zip([
        ("processing_protection_set", actor),
        ("processing_protection_set", keeper),
        ("processing_protection_cleared", keeper),
        ("processing_protection_set", actor),
    ]) {
        assert_eq!(change.kind, action);
        assert_eq!(change.actor, who);
        assert_eq!(change.subject_type, "title");
        assert!(change.body.get("reason").is_none());
        assert!(!change.body.to_string().contains("theatrical master"));
    }
    for event in &history[1..] {
        assert_eq!(event.subject_id, id);
        assert_eq!(event.body["tmdb_id"], DAMSEL);
        assert_eq!(event.body["title"], "Damsel");
    }
    let cleared = get_ok(&app, "/api/v1/journal?kind=processing.unprotected").await;
    assert_eq!(cleared["events"].as_array().unwrap().len(), 1);
    assert_eq!(
        cleared["events"][0]["summary"],
        "Processing protection removed"
    );
    assert_eq!(
        cleared["events"][0]["subject"]["id"],
        format!("movie-{DAMSEL}")
    );

    // What is wrong with a request.
    let long = format!(r#"{{"reason":"{}"}}"#, "x".repeat(201));
    for (method, path, body, want) in [
        (
            "PUT",
            kingdom.as_str(),
            Some(long.as_str()),
            StatusCode::BAD_REQUEST,
        ),
        (
            "PUT",
            kingdom.as_str(),
            Some(r#"{"reason":"one\ntwo"}"#),
            StatusCode::BAD_REQUEST,
        ),
        (
            "PUT",
            kingdom.as_str(),
            Some(r#"{"why":"a field it does not know"}"#),
            StatusCode::BAD_REQUEST,
        ),
        (
            "PUT",
            "/api/v1/processing/protections/film-1495",
            Some("{}"),
            StatusCode::BAD_REQUEST,
        ),
        (
            "PUT",
            "/api/v1/processing/protections/movie-0",
            Some("{}"),
            StatusCode::BAD_REQUEST,
        ),
        (
            "PUT",
            "/api/v1/processing/protections/movie-999999",
            Some("{}"),
            StatusCode::NOT_FOUND,
        ),
        (
            "DELETE",
            "/api/v1/processing/protections/show-999999",
            None,
            StatusCode::NOT_FOUND,
        ),
    ] {
        let (status, _, answer) = call(&app, method, path, &OWNER, body).await;
        assert_eq!(status, want, "{method} {path} {body:?}: {answer}");
    }
    assert_eq!(
        protections::of(pool, "movie", KINGDOM).await.unwrap(),
        Some(owner_set),
        "a refused request changed nothing"
    );
}
