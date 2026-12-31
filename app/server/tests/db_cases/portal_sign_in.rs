//! Singularr Requests' sign-in and sign-out against the database, as the portal's own role: one
//! session for one Plex sign-in, sign-out of an existing session alone, the pruning of ended
//! sessions, what the role may not do in the database, and readiness on grants that are behind
//! the schema.

use super::*;
use singularr::face::routes::{FaceState, router as face_router};
use singularr::face::session::{new_token, token_sha256};
use singularr::requests::store as rs;

const PORTAL: &str = "https://requests.example.org";

/// The face's configuration in these tests.
fn face_config() -> singularr::core::config::RequestsFaceConfig {
    singularr::core::config::RequestsFaceConfig::from(&BTreeMap::from([
        (
            "SINGULARR_REQUESTS_DATABASE_URL",
            "postgres://x@127.0.0.1:1/x",
        ),
        (
            "SINGULARR_REQUESTS_SESSION_SECRET",
            "0123456789abcdef0123456789abcdef-test",
        ),
        ("SINGULARR_REQUESTS_PUBLIC_URL", PORTAL),
    ]))
    .unwrap()
}

/// The face over the portal role's pool, with plex.tv and TMDB answered by `recorded`.
fn face_app(face: &PgPool, recorded: Arc<Recorded>) -> axum::Router {
    face_router(FaceState::new(
        face_config(),
        face.clone(),
        Outbound::with_transport(Allowlist::for_requests_face(), recorded),
    ))
}

/// The text of an answer.
async fn text_of(res: axum::response::Response) -> String {
    let bytes = axum::body::to_bytes(res.into_body(), 1 << 20)
        .await
        .unwrap();
    String::from_utf8_lossy(&bytes).into_owned()
}

/// A request from a browser on the face's own page, as the listener hands it over.
pub(super) fn browser(method: &str, path: &str, cookie: Option<&str>) -> Request<Body> {
    let mut req = Request::builder()
        .method(method)
        .uri(path)
        .header("origin", PORTAL)
        .header("sec-fetch-site", "same-origin");
    if let Some(c) = cookie {
        req = req.header("cookie", c);
    }
    let mut req = req.body(Body::empty()).unwrap();
    let peer: std::net::SocketAddr = "192.0.2.40:40000".parse().unwrap();
    req.extensions_mut()
        .insert(axum::extract::ConnectInfo(peer));
    req
}

/// `name=value` of a cookie an answer sets, when it sets one with a value.
pub(super) fn cookie_set(res: &axum::response::Response, name: &str) -> Option<String> {
    res.headers()
        .get_all("set-cookie")
        .iter()
        .filter_map(|v| v.to_str().ok())
        .filter_map(|v| v.split(';').next())
        .find(|kv| kv.starts_with(&format!("{name}=")) && !kv.ends_with('='))
        .map(str::to_string)
}

/// The client identifier a sign-in start sends the browser to Plex with.
fn client_id_of(res: &axum::response::Response) -> String {
    let location = res.headers()["location"].to_str().unwrap();
    location
        .split_once("clientID=")
        .and_then(|(_, rest)| rest.split('&').next())
        .unwrap_or_else(|| panic!("no client identifier in {location}"))
        .to_string()
}

async fn rows_in(pool: &PgPool, table: &str) -> i64 {
    sqlx::query_scalar(sqlx::AssertSqlSafe(format!("SELECT count(*) FROM {table}")))
        .fetch_one(pool)
        .await
        .unwrap()
}

/// One Plex sign-in starts one session. Its PIN cookie, sent again, starts none. The Plex token
/// is signed out at plex.tv with the sign-in's own identifier, and a refusal there does not
/// fail the sign-in. The session names its sign-in by a hash of that identifier alone.
#[tokio::test]
async fn a_plex_sign_in_starts_one_session_and_gives_its_token_back() {
    let Some(t) = TestDb::new("pinonce").await else {
        return;
    };
    face_data(&t.pool).await;
    let (role, face) = face_role(&t).await;
    let recorded = Recorded::new();
    recorded.answer(
        Method::Post,
        "https://plex.tv/api/v2/pins",
        201,
        r#"{"id": 8181, "code": "qrst7890"}"#,
    );
    recorded.answer(
        Method::Get,
        "https://plex.tv/api/v2/pins/8181",
        200,
        r#"{"id": 8181, "code": "qrst7890", "authToken": "token-used-once"}"#,
    );
    recorded.answer(
        Method::Get,
        "https://plex.tv/api/v2/user",
        200,
        r#"{"id": 1000007, "username": "brightfriend", "email": "bright.friend@example.org", "confirmed": true}"#,
    );
    recorded.answer(
        Method::Delete,
        "https://plex.tv/api/v2/users/signout",
        500,
        "",
    );
    let app = face_app(&face, recorded.clone());
    let start = app
        .clone()
        .oneshot(browser("POST", "/signin", None))
        .await
        .unwrap();
    assert_eq!(start.status(), StatusCode::SEE_OTHER);
    let id = client_id_of(&start);
    let pin = cookie_set(&start, "__Host-mq_pin").expect("the PIN cookie");
    let back = app
        .clone()
        .oneshot(browser("GET", "/signin/plex", Some(&pin)))
        .await
        .unwrap();
    assert_eq!(back.status(), StatusCode::SEE_OTHER);
    assert!(
        cookie_set(&back, "__Host-mq_session").is_some(),
        "signed in"
    );

    // The same PIN cookie again: no second session.
    let again = app
        .clone()
        .oneshot(browser("GET", "/signin/plex", Some(&pin)))
        .await
        .unwrap();
    assert!(cookie_set(&again, "__Host-mq_session").is_none());
    assert_eq!(rows_in(&t.pool, "request_sessions").await, 1);

    // The token went back to plex.tv with the sign-in's own identifier.
    let calls = recorded.calls_sent();
    let given_back = calls
        .iter()
        .find(|c| c.method == Method::Delete)
        .expect("the token is signed out at plex.tv");
    let header = |name: &str| {
        given_back
            .headers
            .iter()
            .find(|(n, _)| n.eq_ignore_ascii_case(name))
            .map(|(_, v)| v.clone())
    };
    assert_eq!(header("X-Plex-Token").as_deref(), Some("token-used-once"));
    assert_eq!(header("X-Plex-Client-Identifier"), Some(id.clone()));
    let named: Option<String> = sqlx::query_scalar("SELECT sign_in_sha256 FROM request_sessions")
        .fetch_one(&t.pool)
        .await
        .unwrap();
    assert_eq!(named, Some(token_sha256(&id)));
    let stored: String =
        sqlx::query_scalar("SELECT string_agg(row_to_json(s)::text, ' ') FROM request_sessions s")
            .fetch_one(&t.pool)
            .await
            .unwrap();
    assert!(!stored.contains("token-used-once") && !stored.contains(&id));
    drop_role(t, &role, face).await;
}

/// Sign-out writes only for a session that exists: a cookie of no session, however often and
/// whatever it holds, writes nothing. The portal's role inserts no end marker itself. A
/// session is ended once.
#[tokio::test]
async fn sign_out_writes_only_for_a_session_that_exists() {
    let Some(t) = TestDb::new("signout").await else {
        return;
    };
    face_data(&t.pool).await;
    let (role, face) = face_role(&t).await;
    let app = face_app(&face, Recorded::new());
    for _ in 0..20 {
        let cookie = format!("__Host-mq_session={}", new_token());
        let res = app
            .clone()
            .oneshot(browser("POST", "/signout", Some(&cookie)))
            .await
            .unwrap();
        assert_eq!(res.status(), StatusCode::SEE_OTHER);
    }
    let res = app
        .clone()
        .oneshot(browser("POST", "/signout", None))
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::SEE_OTHER);
    assert_eq!(rows_in(&t.pool, "request_session_ends").await, 0);
    let e = sqlx::query("INSERT INTO request_session_ends (token_sha256) VALUES ($1)")
        .bind(token_sha256(&new_token()))
        .execute(&face)
        .await
        .unwrap_err();
    assert!(denied(&e), "the role writes no end marker itself: {e}");

    let token = new_token();
    rs::insert_session(
        &face,
        &token_sha256(&token),
        1_000_007,
        chrono::Utc::now() + chrono::Duration::days(1),
    )
    .await
    .unwrap();
    assert!(rs::face_session(&face, &token).await.unwrap().is_some());
    let cookie = format!("__Host-mq_session={token}");
    for _ in 0..2 {
        let res = app
            .clone()
            .oneshot(browser("POST", "/signout", Some(&cookie)))
            .await
            .unwrap();
        assert_eq!(res.status(), StatusCode::SEE_OTHER);
        assert_eq!(res.headers()["location"], "/signin");
    }
    assert!(rs::face_session(&face, &token).await.unwrap().is_none());
    assert_eq!(rows_in(&t.pool, "request_session_ends").await, 1);
    drop_role(t, &role, face).await;
}

/// The full process deletes sessions that ended or expired more than 30 days ago, except the
/// newest of each Plex account (its last sign-in), and every end marker no session holds. A
/// session's marker stays while the session does.
#[tokio::test]
async fn the_full_process_prunes_ended_and_expired_sessions() {
    let Some(t) = TestDb::new("prunesessions").await else {
        return;
    };
    face_data(&t.pool).await;
    let (role, face) = face_role(&t).await;
    let in_a_day = chrono::Utc::now() + chrono::Duration::days(1);
    let mut made = BTreeMap::new();
    for (name, account) in [
        ("old", 1_000_007_i64),
        ("recent", 1_000_007),
        ("live", 1_000_007),
        ("older", 1_000_009),
        ("last", 1_000_009),
    ] {
        let token = new_token();
        rs::insert_session(&face, &token_sha256(&token), account, in_a_day)
            .await
            .unwrap();
        made.insert(name, token_sha256(&token));
    }
    // Their ages, as the owner could have seen them: created and expired days ago, some ended.
    for (name, created, expires, ended) in [
        ("old", 70, 40, Some(45)),
        ("recent", 3, -20, Some(2)),
        ("older", 80, 50, None),
        ("last", 50, 20, Some(35)),
    ] {
        sqlx::query(
            "UPDATE request_sessions SET created_at = now() - make_interval(days => $2),
                    expires_at = now() - make_interval(days => $3)
             WHERE token_sha256 = $1",
        )
        .bind(&made[name])
        .bind(created)
        .bind(expires)
        .execute(&t.pool)
        .await
        .unwrap();
        if let Some(days) = ended {
            sqlx::query(
                "INSERT INTO request_session_ends (token_sha256, at)
                 VALUES ($1, now() - make_interval(days => $2))",
            )
            .bind(&made[name])
            .bind(days)
            .execute(&t.pool)
            .await
            .unwrap();
        }
    }
    // End markers of no session, as the sign-out of earlier versions wrote them for any cookie.
    for _ in 0..3 {
        sqlx::query("INSERT INTO request_session_ends (token_sha256) VALUES ($1)")
            .bind(token_sha256(&new_token()))
            .execute(&t.pool)
            .await
            .unwrap();
    }
    let pruned = rs::prune_sessions(&t.pool, chrono::Duration::days(30))
        .await
        .unwrap();
    assert_eq!(
        pruned,
        (2, 4),
        "two sessions; their one marker and three of no session"
    );
    let kept: Vec<String> =
        sqlx::query_scalar("SELECT token_sha256 FROM request_sessions ORDER BY token_sha256")
            .fetch_all(&t.pool)
            .await
            .unwrap();
    let mut want = vec![
        made["recent"].clone(),
        made["live"].clone(),
        made["last"].clone(),
    ];
    want.sort();
    assert_eq!(kept, want);
    let markers: Vec<String> =
        sqlx::query_scalar("SELECT token_sha256 FROM request_session_ends ORDER BY token_sha256")
            .fetch_all(&t.pool)
            .await
            .unwrap();
    let mut want = vec![made["recent"].clone(), made["last"].clone()];
    want.sort();
    assert_eq!(markers, want, "an ended session that is kept stays ended");
    assert_eq!(
        rs::prune_sessions(&t.pool, chrono::Duration::days(30))
            .await
            .unwrap(),
        (0, 0)
    );
    drop_role(t, &role, face).await;
}

/// What PostgreSQL gives every login of a database, the portal's role does not have here: it
/// takes no advisory lock (the journal's included), makes no temporary table and no large
/// object. Its own work still runs: a sign-in and a request take their locks as the owner.
#[tokio::test]
async fn the_portal_role_takes_no_lock_temporary_table_or_large_object() {
    let Some(t) = TestDb::new("portalpowers").await else {
        return;
    };
    face_data(&t.pool).await;
    let (role, face) = face_role(&t).await;
    for (statement, what) in [
        (
            "SELECT pg_advisory_lock(x'4d514a524e4c'::bigint)",
            "the journal's lock",
        ),
        ("SELECT pg_try_advisory_lock(1)", "an advisory lock"),
        (
            "SELECT pg_advisory_lock_shared(1)",
            "a shared advisory lock",
        ),
        (
            "SELECT pg_try_advisory_xact_lock(hashtextextended('singularr:settings:x', 0))",
            "a transaction's advisory lock",
        ),
        (
            "CREATE TEMPORARY TABLE portal_scratch (n integer)",
            "a temporary table",
        ),
        ("SELECT lo_create(0)", "a large object"),
        ("SELECT lo_creat(-1)", "a large object"),
        ("SELECT lo_from_bytea(0, '\\x00'::bytea)", "a large object"),
    ] {
        let e = sqlx::query(statement).execute(&face).await.unwrap_err();
        assert!(denied(&e), "{what}: {e}");
    }
    let token = new_token();
    rs::insert_session(
        &face,
        &token_sha256(&token),
        1_000_007,
        chrono::Utc::now() + chrono::Duration::days(1),
    )
    .await
    .expect("a sign-in takes the viewer's lock as the owner");
    rs::insert_intent(
        &face,
        &token,
        &rs::IntentWrite {
            episode_tmdb_id: None,
            episode_tvdb_id: None,
            kind: "movie",
            tmdb_id: 603,
            seasons: &[],
            episode_number: None,
            title: Some("The Matrix"),
            year: Some(1999),
        },
    )
    .await
    .expect("a request takes the viewer's lock as the owner");
    drop_role(t, &role, face).await;
}

/// On a server other programs share, the login that owns Singularr's database is no superuser:
/// its migrations cannot take the functions' powers from PUBLIC, the role script run by hand as
/// the superuser does. Then the portal's role has none of them and the owner keeps each one.
#[tokio::test]
async fn on_a_shared_server_the_owner_keeps_what_the_portal_loses() {
    let Some((t, tenant, superuser)) = owned_db("powers", false).await else {
        return;
    };
    let role = format!("mq_face_{}", uuid_like());
    sqlx::raw_sql(sqlx::AssertSqlSafe(portal_role::script_for(&role)))
        .execute(&superuser)
        .await
        .expect("deploy/requests-role.sql applies by hand");
    give_password(&superuser, &role, &portal_password()).await;
    let face = sign_in(&t.name, &role, &portal_password()).await;
    for statement in [
        "SELECT pg_advisory_lock(x'4d514a524e4c'::bigint)",
        "CREATE TEMPORARY TABLE portal_scratch (n integer)",
        "SELECT lo_create(0)",
    ] {
        let e = sqlx::query(statement).execute(&face).await.unwrap_err();
        assert!(denied(&e), "{statement}: {e}");
    }
    let mut owner = t.pool.begin().await.unwrap();
    sqlx::query("SELECT pg_advisory_xact_lock(x'4d514a524e4c'::bigint)")
        .execute(&mut *owner)
        .await
        .expect("the owner takes the journal's lock");
    sqlx::query("CREATE TEMPORARY TABLE owner_scratch (n integer) ON COMMIT DROP")
        .execute(&mut *owner)
        .await
        .expect("the owner makes a temporary table");
    owner.rollback().await.unwrap();
    let journal = Journal::new();
    let mut tx = journal.begin(&t.pool).await.unwrap();
    tx.append_one(singularr::core::journal::event(
        "title_removed",
        "title",
        7,
        "sync:radarr",
        serde_json::json!({}),
    ))
    .await
    .expect("the owner writes the journal");
    tx.commit().await.unwrap();
    face.close().await;
    superuser.close().await;
    let admin = t.admin.clone();
    t.drop_db().await;
    drop_roles(&admin, &[role.as_str(), tenant.as_str()]).await;
}

/// A portal role whose grants are behind the schema is not ready: the role the previous
/// release's script made (kept as a fixture), and a role that lost one view's grant. The
/// words of `/readyz` are fixed. This version's script makes it ready.
#[tokio::test]
async fn a_portal_role_behind_the_schema_is_not_ready() {
    let Some(t) = TestDb::new("stalerole").await else {
        return;
    };
    face_data(&t.pool).await;
    let readyz = |pool: &PgPool| {
        let app = face_app(pool, Recorded::new());
        async move {
            let res = app
                .oneshot(
                    Request::builder()
                        .uri("/readyz")
                        .body(Body::empty())
                        .unwrap(),
                )
                .await
                .unwrap();
            let status = res.status();
            let body = axum::body::to_bytes(res.into_body(), 1024).await.unwrap();
            (status, String::from_utf8_lossy(&body).into_owned())
        }
    };

    let (stale, old) = previous_face_role(&t).await;
    let ready = rs::face_ready(&old).await;
    assert!(matches!(ready, Err(rs::FaceNotReady::Role(_))), "{ready:?}");
    assert_eq!(
        readyz(&old).await,
        (StatusCode::SERVICE_UNAVAILABLE, "not ready".to_string())
    );
    old.close().await;

    let (role, face) = face_role(&t).await;
    rs::face_ready(&face)
        .await
        .expect("ready on this version's grants");
    assert_eq!(readyz(&face).await, (StatusCode::OK, "ready".to_string()));
    sqlx::query(sqlx::AssertSqlSafe(format!(
        "REVOKE SELECT ON face_episodes FROM {role}"
    )))
    .execute(&t.pool)
    .await
    .unwrap();
    let ready = rs::face_ready(&face).await;
    assert!(matches!(ready, Err(rs::FaceNotReady::Role(_))), "{ready:?}");
    assert_eq!(readyz(&face).await.0, StatusCode::SERVICE_UNAVAILABLE);
    face.close().await;
    let admin = t.admin.clone();
    t.drop_db().await;
    drop_roles(&admin, &[role.as_str(), stale.as_str()]).await;
}

/// A sign-in replayed at another portal process (or after a restart), whose memory of spent
/// sign-ins is its own, starts no second session: the database refuses a second session of one
/// sign-in, and the portal says the sign-in expired.
#[tokio::test]
async fn a_sign_in_replayed_at_another_portal_starts_nothing() {
    let Some(t) = TestDb::new("pinreplay").await else {
        return;
    };
    face_data(&t.pool).await;
    let (role, face) = face_role(&t).await;
    let recorded = Recorded::new();
    recorded.answer(
        Method::Post,
        "https://plex.tv/api/v2/pins",
        201,
        r#"{"id": 9191, "code": "cdef3456"}"#,
    );
    recorded.answer(
        Method::Get,
        "https://plex.tv/api/v2/pins/9191",
        200,
        r#"{"id": 9191, "code": "cdef3456", "authToken": "token-read-twice"}"#,
    );
    recorded.answer(
        Method::Get,
        "https://plex.tv/api/v2/user",
        200,
        r#"{"id": 1000007, "username": "brightfriend"}"#,
    );
    recorded.answer(
        Method::Delete,
        "https://plex.tv/api/v2/users/signout",
        204,
        "",
    );
    let first = face_app(&face, recorded.clone());
    let second = face_app(&face, recorded.clone());
    let start = first
        .clone()
        .oneshot(browser("POST", "/signin", None))
        .await
        .unwrap();
    let pin = cookie_set(&start, "__Host-mq_pin").expect("the PIN cookie");
    let back = first
        .clone()
        .oneshot(browser("GET", "/signin/plex", Some(&pin)))
        .await
        .unwrap();
    assert!(
        cookie_set(&back, "__Host-mq_session").is_some(),
        "signed in"
    );
    let replay = second
        .clone()
        .oneshot(browser("GET", "/signin/plex", Some(&pin)))
        .await
        .unwrap();
    assert_eq!(replay.status(), StatusCode::OK);
    assert!(
        cookie_set(&replay, "__Host-mq_session").is_none(),
        "no second session"
    );
    let words = text_of(replay).await;
    assert!(words.contains("Sign-in expired. Start again."), "{words}");
    assert_eq!(rows_in(&t.pool, "request_sessions").await, 1);
    drop_role(t, &role, face).await;
}

/// Sign-out of a session that has expired writes nothing: only a live session is ended.
#[tokio::test]
async fn sign_out_of_an_expired_session_writes_nothing() {
    let Some(t) = TestDb::new("expiredout").await else {
        return;
    };
    face_data(&t.pool).await;
    let (role, face) = face_role(&t).await;
    let token = new_token();
    rs::insert_session(
        &face,
        &token_sha256(&token),
        1_000_007,
        chrono::Utc::now() + chrono::Duration::days(1),
    )
    .await
    .unwrap();
    sqlx::query(
        "UPDATE request_sessions SET created_at = now() - interval '2 days',
                expires_at = now() - interval '1 minute'
         WHERE token_sha256 = $1",
    )
    .bind(token_sha256(&token))
    .execute(&t.pool)
    .await
    .unwrap();
    assert!(
        !rs::end_session(&face, &token).await.unwrap(),
        "an expired session is not ended again"
    );
    let res = face_app(&face, Recorded::new())
        .oneshot(browser(
            "POST",
            "/signout",
            Some(&format!("__Host-mq_session={token}")),
        ))
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::SEE_OTHER);
    assert_eq!(rows_in(&t.pool, "request_session_ends").await, 0);
    drop_role(t, &role, face).await;
}

/// Everything a connection sends until it ends, or `None` when it is still open after `wait`.
async fn closed_within(stream: &mut tokio::net::TcpStream, wait: Duration) -> Option<String> {
    use tokio::io::AsyncReadExt;
    let mut seen = Vec::new();
    let mut buf = [0u8; 1024];
    tokio::time::timeout(wait, async {
        loop {
            match stream.read(&mut buf).await {
                Ok(0) | Err(_) => break,
                Ok(n) => seen.extend_from_slice(&buf[..n]),
            }
        }
    })
    .await
    .ok()?;
    Some(String::from_utf8_lossy(&seen).into_owned())
}

/// The portal through its listener: a signed-in viewer's form whose body stops is answered at
/// the body's time, records nothing, and its connection closes.
#[tokio::test]
async fn a_signed_in_viewer_s_stalled_form_ends_at_its_time() {
    use tokio::io::AsyncWriteExt;
    let Some(t) = TestDb::new("stalledform").await else {
        return;
    };
    face_data(&t.pool).await;
    let (role, face) = face_role(&t).await;
    let token = new_token();
    rs::insert_session(
        &face,
        &token_sha256(&token),
        1_000_007,
        chrono::Utc::now() + chrono::Duration::days(1),
    )
    .await
    .unwrap();
    let limits = singularr::core::http::ServeLimits {
        first_head: Duration::from_secs(10),
        body: Duration::from_millis(500),
        ..singularr::face::routes::serve_limits(&face_config())
    };
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let server = tokio::spawn(singularr::core::http::serve(
        listener,
        face_app(&face, Recorded::new()),
        limits,
        std::future::pending(),
    ));
    let mut form = tokio::net::TcpStream::connect(addr).await.unwrap();
    form.write_all(
        format!(
            "POST /movie/603/request HTTP/1.1\r\nhost: requests.example.org\r\norigin: {PORTAL}\r\nsec-fetch-site: same-origin\r\ncookie: __Host-mq_session={token}\r\ncontent-type: application/x-www-form-urlencoded\r\ncontent-length: 16000\r\n\r\nseasons="
        )
        .as_bytes(),
    )
    .await
    .unwrap();
    let started = Instant::now();
    let seen = closed_within(&mut form, Duration::from_secs(5))
        .await
        .expect("a form whose body stops ends at its time, and so does its connection");
    assert!(seen.starts_with("HTTP/1.1 408"), "{seen}");
    assert!(
        started.elapsed() >= Duration::from_millis(300),
        "the body was waited for"
    );
    assert_eq!(rows_in(&t.pool, "request_intents").await, 0);
    server.abort();
    drop_role(t, &role, face).await;
}

/// On a database made before PostgreSQL 15, every login may create tables in `public`. The
/// portal's login may not here: migration 0062 and the role script take it from every login but
/// the owner, and the start's check of the role's powers names it while it is given.
#[tokio::test]
async fn on_a_database_made_before_postgresql_15_the_portal_makes_no_table() {
    let Some(t) = TestDb::bare("oldpublic").await else {
        return;
    };
    sqlx::query("GRANT CREATE ON SCHEMA public TO PUBLIC")
        .execute(&t.pool)
        .await
        .unwrap();
    db::migrate(&t.pool).await.expect("the migrations apply");
    face_data(&t.pool).await;
    let (role, face) = face_role(&t).await;
    let e = sqlx::query("CREATE TABLE portal_made (n integer)")
        .execute(&face)
        .await
        .unwrap_err();
    assert!(denied(&e), "{e}");
    assert!(!rs::face_has_public_powers(&face).await.unwrap());
    sqlx::query("GRANT CREATE ON SCHEMA public TO PUBLIC")
        .execute(&t.pool)
        .await
        .unwrap();
    assert!(
        rs::face_has_public_powers(&face).await.unwrap(),
        "the start's check names it"
    );
    sqlx::raw_sql(sqlx::AssertSqlSafe(portal_role::script_for(&role)))
        .execute(&t.pool)
        .await
        .expect("the role script applies");
    assert!(!rs::face_has_public_powers(&face).await.unwrap());
    sqlx::query("CREATE TABLE owner_made (n integer)")
        .execute(&t.pool)
        .await
        .expect("the owner keeps it");
    drop_role(t, &role, face).await;
}

/// Where the role script ran as postgres, the advisory locks are the owner's alone. A login
/// that is not the owner of Singularr's tables is told so before it migrates, with the owner's
/// name and the script; the owner migrates.
#[tokio::test]
async fn a_login_that_may_not_take_the_owner_s_locks_is_told_before_it_migrates() {
    let Some((t, tenant, superuser)) = owned_db("lockowner", false).await else {
        return;
    };
    let role = format!("mq_face_{}", uuid_like());
    sqlx::raw_sql(sqlx::AssertSqlSafe(portal_role::script_for(&role)))
        .execute(&superuser)
        .await
        .expect("deploy/requests-role.sql applies by hand");
    let other = format!("mq_other_{}", uuid_like());
    sqlx::query(sqlx::AssertSqlSafe(format!("CREATE ROLE {other} LOGIN")))
        .execute(&superuser)
        .await
        .unwrap();
    give_password(&superuser, &other, LOGIN_PASSWORD).await;
    let as_other = sign_in(&t.name, &other, LOGIN_PASSWORD).await;
    let e = db::migrate(&as_other).await.unwrap_err().to_string();
    assert!(
        e.contains("deploy/requests-role.sql") && e.contains(&tenant) && e.contains(&other),
        "{e}"
    );
    db::migrate(&t.pool).await.expect("the owner migrates");
    as_other.close().await;
    superuser.close().await;
    let admin = t.admin.clone();
    t.drop_db().await;
    drop_roles(&admin, &[role.as_str(), other.as_str(), tenant.as_str()]).await;
}

/// The doctor reads the portal's role from the owner's login: no role, a role behind this
/// version (the previous release's script), and a role that matches it.
#[tokio::test]
async fn the_doctor_reads_the_portal_role_s_state_from_the_owner() {
    let Some(t) = TestDb::new("rolestate").await else {
        return;
    };
    face_data(&t.pool).await;
    assert_eq!(
        rs::role_state(&t.pool, "mq_no_such_role").await.unwrap(),
        None
    );
    let (stale, old) = previous_face_role(&t).await;
    let state = rs::role_state(&t.pool, &stale)
        .await
        .unwrap()
        .expect("the role exists");
    assert!(
        state
            .missing
            .iter()
            .any(|m| m == "request_sessions.sign_in_sha256"),
        "{state:?}"
    );
    assert!(
        state.missing.iter().any(|m| m == "end_face_session()"),
        "{state:?}"
    );
    assert!(state.inserts_end_markers, "{state:?}");
    old.close().await;
    let (role, face) = face_role(&t).await;
    assert_eq!(
        rs::role_state(&t.pool, &role).await.unwrap(),
        Some(rs::RoleState::default()),
        "this version's role lacks nothing, holds nothing more"
    );
    face.close().await;
    let admin = t.admin.clone();
    t.drop_db().await;
    drop_roles(&admin, &[role.as_str(), stale.as_str()]).await;
}

async fn plex_return(face: &PgPool, resources: &str, status: u16) -> axum::response::Response {
    let recorded = Recorded::new();
    for (method, path, code, body) in [
        (Method::Post, "pins", 201, r#"{"id":27,"code":"fixture"}"#),
        (
            Method::Get,
            "pins/27",
            200,
            r#"{"authToken":"sign-in-token"}"#,
        ),
        (
            Method::Get,
            "user",
            200,
            r#"{"id":1000007,"username":"River"}"#,
        ),
        (Method::Get, "resources", status, resources),
        (Method::Delete, "users/signout", 204, ""),
    ] {
        recorded.answer(
            method,
            &format!("https://plex.tv/api/v2/{path}"),
            code,
            body,
        );
    }
    let app = face_app(face, recorded.clone());
    let res = app
        .clone()
        .oneshot(browser("POST", "/signin", None))
        .await
        .unwrap();
    let pin = cookie_set(&res, "__Host-mq_pin").unwrap();
    let response = app
        .oneshot(browser("GET", "/signin/plex", Some(&pin)))
        .await
        .unwrap();
    assert_eq!(recorded.calls_sent().last().unwrap().method, Method::Delete);
    response
}

#[tokio::test]
async fn shared_plex_sign_in_checks_the_right_server_and_replaces_seerr_routing() {
    let Some(t) = TestDb::new("plex_share").await else {
        return;
    };
    face_data(&t.pool).await;
    let (role, face) = face_role(&t).await;
    assert!(rs::enrollment_revision(&face).await.unwrap().is_none());
    let before = super::viewer_access::sign_viewer(&face, 1_000_007)
        .await
        .unwrap();
    sqlx::query(
        "INSERT INTO libraries(id,name,kind,integration,machine_id,section_key)
                 VALUES ('films','Films','movie','plex','machine','1')",
    )
    .execute(&t.pool)
    .await
    .unwrap();
    let data = Recorded::new();
    data.answer(
        Method::Get,
        &format!("{PLEX}/"),
        200,
        r#"{"MediaContainer":{"machineIdentifier":"machine"}}"#,
    );
    let state = state_on(
        &t.pool,
        Journal::new(),
        &[("PLEX_URL", PLEX), ("PLEX_TOKEN", "fixture")],
        data,
    );
    let (token, _) = granted(&state, "All permissions", vec![Grant::whole(Area::All)]).await;
    let app = routes::router(state);
    let path = "/api/v1/requests/viewers/policy";
    let key = [("authorization", token.as_str())];
    let owner = [("x-auth-request-email", "owner@example.com")];
    let save = Some(
        r#"{"revision":1,"connectionRevision":0,"machine":"machine","singularrOnly":true,"autoEnroll":true}"#,
    );
    assert_eq!(
        call(&app, "GET", path, &key, None).await.0,
        StatusCode::FORBIDDEN
    );
    assert_eq!(
        call(&app, "PUT", path, &key, save).await.0,
        StatusCode::FORBIDDEN
    );
    let initial = get_ok(&app, path).await;
    assert_eq!(initial["autoEnroll"], false);
    assert_eq!(initial["inherited"], 3);
    let (status, _, policy) = call(&app, "PUT", path, &owner, save).await;
    assert_eq!(status, StatusCode::OK, "{policy}");
    assert_eq!(policy["active"], true);
    assert_eq!(rs::enrollment_revision(&face).await.unwrap(), Some(2));
    assert!(rs::face_session(&face, &before).await.unwrap().is_none());
    assert!(rs::face_account(&face, 1_000_007).await.unwrap().is_none());
    let share = r#"[{"clientIdentifier":"machine","product":"Plex Media Server","provides":"server","owned":false,"accessToken":"server-token"}]"#;
    let other = share.replace("machine", "wrong");
    assert_eq!(
        plex_return(&face, &other, 200).await.status(),
        StatusCode::FORBIDDEN
    );
    assert_eq!(
        plex_return(&face, "[]", 503).await.status(),
        StatusCode::BAD_GATEWAY
    );
    let signed = plex_return(&face, share, 200).await;
    assert_eq!(signed.status(), StatusCode::SEE_OTHER);
    let cookie = cookie_set(&signed, "__Host-mq_session").unwrap();
    let raw = cookie.split_once('=').unwrap().1;
    let who = rs::face_session(&face, raw).await.unwrap().unwrap();
    assert!(!who.is_owner);
    assert!(who.seerr_user_id.is_none());
    assert!(who.expires_at <= chrono::Utc::now() + chrono::Duration::hours(1));
    assert_eq!(rows_in(&t.pool, "request_viewer_grants").await, 0);
    let list = rs::portal_viewers(&t.pool).await.unwrap();
    assert_eq!(list.len(), 1);
    assert_eq!(list[0].source, "plex");
    assert!(!list[0].auto_approve);
    let intent = super::viewer_access::ask_show(&face, raw, &[1], None).await;
    let receipt = singularr::requests::native::intent(&t.pool, intent)
        .await
        .unwrap()
        .unwrap();
    assert!(receipt.seerr_user_id.is_none());
    assert!(
        !singularr::requests::native::auto_approves(&mut t.pool.acquire().await.unwrap(), intent)
            .await
            .unwrap()
    );
    // Opting into household approvals never promotes pre-activation receipts or creates
    // a persistent grant. A verified new receipt can use the default for shared viewers.
    let approval_path = "/api/v1/requests/policies";
    let enabled = r#"{"revision":1,"enabled":true,"confirm":true,"policy":{"defaults":{"episodes":"automatic"}}}"#;
    let (status, _, body) = call(&app, "PUT", approval_path, &owner, Some(enabled)).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let shared = super::viewer_access::ask_show(&face, raw, &[2], Some(1)).await;
    singularr::requests::intents::process_new(&t.pool, &Journal::new(), &request_rules())
        .await
        .unwrap();
    let decision = get_ok(&app, &format!("{approval_path}/decisions/{shared}")).await;
    assert_eq!(decision["decision"]["verdict"], "automatic", "{decision}");
    assert_eq!(decision["decision"]["actionSource"], "default");
    assert_eq!(
        call(
            &app,
            "GET",
            &format!("{approval_path}/decisions/{intent}"),
            &owner,
            None
        )
        .await
        .0,
        StatusCode::NOT_FOUND
    );
    assert_eq!(rows_in(&t.pool, "request_viewer_grants").await, 0);
    assert!(
        sqlx::query_scalar::<_, bool>(
            "SELECT EXISTS (SELECT FROM request_automatic_intents WHERE id=$1)"
        )
        .bind(shared)
        .fetch_one(&t.pool)
        .await
        .unwrap()
    );
    // Conflict with either a second synced server or a playback identity closes
    // current sessions and denies fresh sign-in against the old inventory.
    for (setup, clear) in [
        (
            "INSERT INTO libraries(id,name,kind,integration,machine_id,section_key)
             VALUES ('different','Other','show','plex','replacement','2')",
            "DELETE FROM libraries WHERE id='different'",
        ),
        (
            r#"INSERT INTO markers(scope,name,value) VALUES('plex','plays.machine','{"id":"replacement"}')"#,
            "DELETE FROM markers WHERE scope='plex' AND name='plays.machine'",
        ),
    ] {
        sqlx::query(setup).execute(&t.pool).await.unwrap();
        assert!(rs::face_session(&face, raw).await.unwrap().is_none());
        assert!(rs::enrollment_revision(&face).await.unwrap().is_none());
        assert_eq!(
            plex_return(&face, share, 200).await.status(),
            StatusCode::FORBIDDEN
        );
        sqlx::query(clear).execute(&t.pool).await.unwrap();
    }
    // An active session must not vouch for the next sign-in.
    assert_eq!(
        plex_return(&face, "[]", 200).await.status(),
        StatusCode::FORBIDDEN
    );
    assert!(
        super::viewer_access::sign_viewer(&face, 1_000_007)
            .await
            .is_err()
    );
    rs::set_portal_viewer(&t.pool, 1_000_007, "Blocked", false)
        .await
        .unwrap();
    assert!(rs::face_session(&face, raw).await.unwrap().is_none());
    assert_eq!(
        plex_return(&face, share, 200).await.status(),
        StatusCode::FORBIDDEN
    );
    assert!(
        !sqlx::query_scalar::<_, bool>(
            "SELECT EXISTS (SELECT FROM request_automatic_intents WHERE id=$1)"
        )
        .bind(shared)
        .fetch_one(&t.pool)
        .await
        .unwrap()
    );
    // A later explicit grant cannot promote a pending shared request.
    rs::set_portal_viewer(&t.pool, 1_000_007, "River", true)
        .await
        .unwrap();
    assert!(
        rs::set_auto_approve(&t.pool, 1_000_007, true)
            .await
            .unwrap()
    );
    assert!(
        !singularr::requests::native::auto_approves(&mut t.pool.acquire().await.unwrap(), intent)
            .await
            .unwrap()
    );
    singularr::requests::intents::process_new(&t.pool, &Journal::new(), &request_rules())
        .await
        .unwrap();
    assert!(
        singularr::requests::native::auto_due(&t.pool, 10)
            .await
            .unwrap()
            .is_empty()
    );
    rs::set_portal_viewer(&t.pool, 1_000_007, "Blocked", false)
        .await
        .unwrap();
    let stale =
        Some(r#"{"revision":1,"connectionRevision":0,"singularrOnly":true,"autoEnroll":false}"#);
    assert_eq!(
        call(&app, "PUT", path, &owner, stale).await.0,
        StatusCode::CONFLICT
    );
    rs::check_enrollment_server(&t.pool, "plex", Some("replacement"))
        .await
        .unwrap();
    assert!(rs::enrollment_revision(&face).await.unwrap().is_none());
    sqlx::query("UPDATE plex_connection SET revision=revision+1")
        .execute(&t.pool)
        .await
        .unwrap();
    assert!(rs::enrollment_revision(&face).await.unwrap().is_none());
    let disable =
        Some(r#"{"revision":3,"connectionRevision":1,"singularrOnly":false,"autoEnroll":false}"#);
    assert_eq!(
        call(&app, "PUT", path, &owner, disable).await.0,
        StatusCode::OK
    );
    assert!(rs::face_account(&face, 1_000_009).await.unwrap().is_some());
    assert!(rs::face_account(&face, 1_000_007).await.unwrap().is_none());
    assert!(rs::face_session(&face, &before).await.unwrap().is_none());
    drop_role(t, &role, face).await;
}
