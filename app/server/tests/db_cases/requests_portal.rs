//! The Requests portal: its database role, kept by the full process, and a viewer's Plex sign-in.
use super::*;

async fn role_exists(pool: &PgPool, role: &str) -> bool {
    sqlx::query_scalar("SELECT EXISTS (SELECT 1 FROM pg_roles WHERE rolname::text = $1::text)")
        .bind(role)
        .fetch_one(pool)
        .await
        .unwrap()
}

/// Base64 (RFC 4648) back to bytes: the salt of a stored verifier.
fn base64_decoded(text: &str) -> Vec<u8> {
    const ALPHABET: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = Vec::new();
    let (mut held, mut bits) = (0u32, 0);
    for c in text.bytes().take_while(|c| *c != b'=') {
        let value = ALPHABET
            .iter()
            .position(|a| *a == c)
            .unwrap_or_else(|| panic!("not base64: {text}"));
        held = (held << 6) | value as u32;
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            out.push((held >> bits) as u8);
        }
    }
    out
}

#[tokio::test]
async fn the_face_role_reads_its_views_and_nothing_else() {
    let Some(t) = TestDb::new("facerole").await else {
        return;
    };
    let journal = Journal::new();
    let recorded = Recorded::new();
    recorded_catalog(&t.pool, &journal, &recorded).await;
    face_data(&t.pool).await;
    the_face_role_holds(t, &journal, &recorded).await;
}

/// The portal role's checks on `t`, which holds the recorded catalog and `face_data`: a database
/// the migrations made, or one a backup was restored into (`backup`).
pub(super) async fn the_face_role_holds(t: TestDb, journal: &Journal, recorded: &Arc<Recorded>) {
    let (role, face) = face_role(&t).await;
    use singularr::requests::store as rs;

    // No table is readable: not the catalog, the keys, the journal, the requests with their
    // requesters, the accounts, the sessions, the intents, music or home movies, nor the plays
    // with the players' addresses.
    for table in [
        "setup_state",
        "artwork_references",
        "discover_items",
        "plex_connection",
        "episode_fulfillments",
        "episode_fulfillment_facts",
        "copies",
        "titles",
        "api_keys",
        "events",
        "requests",
        "seerr_users",
        "request_sessions",
        "request_viewer_grants",
        "request_viewer_access",
        "request_session_ends",
        "request_intents",
        "home_movies",
        "library_scans",
        "music_albums",
        "music_tracks",
        "title_editions",
        "untracked_files",
        "plays",
        "play_sources",
    ] {
        let e = sqlx::query(sqlx::AssertSqlSafe(format!(
            "SELECT 1 FROM {table} LIMIT 1"
        )))
        .execute(&face)
        .await
        .unwrap_err();
        assert!(denied(&e), "{table}: {e}");
    }
    let e = sqlx::query("SELECT requested_by, requested_by_id FROM requests")
        .execute(&face)
        .await
        .unwrap_err();
    assert!(denied(&e), "{e}");
    // The availability view has a state per title and nothing about who asked.
    let columns: Vec<String> = sqlx::query_scalar(
        "SELECT column_name::text FROM information_schema.columns
         WHERE table_name = 'face_availability' ORDER BY ordinal_position",
    )
    .fetch_all(&t.pool)
    .await
    .unwrap();
    assert_eq!(columns, vec!["kind", "tmdb_id", "state"]);
    let marks = rs::face_availability(&face, &[603, 999_001, 1396, 777, 424_242])
        .await
        .unwrap();
    let state = |id: i64| {
        marks
            .iter()
            .find(|(_, t, _)| *t == id)
            .map(|(_, _, s)| s.as_str())
    };
    assert_eq!(state(999_001), Some("requested"));
    assert_eq!(state(1396), Some("processing"));
    assert_eq!(
        state(777),
        None,
        "a 4K request does not count on the HD face"
    );
    assert_eq!(state(424_242), None);
    let seasons = rs::face_seasons(&face, 1396).await.unwrap();
    assert_eq!(
        seasons,
        vec![(1, "processing".to_string()), (2, "processing".to_string())]
    );
    assert_eq!(rs::face_discover(&face).await.unwrap().len(), 2);
    let rules = rs::face_rules(&face).await.unwrap().unwrap();
    assert_eq!(rules.max_seasons, 2);

    // The sign-in check names one account at a time.
    let friend = rs::face_account(&face, 1_000_007).await.unwrap().unwrap();
    assert_eq!(
        (
            friend.seerr_user_id,
            friend.display_name.as_str(),
            friend.is_owner
        ),
        (Some(7), "Bright Friend", false)
    );
    assert!(rs::face_account(&face, 1_000_404).await.unwrap().is_none());
    let none: Option<i64> = sqlx::query_scalar("SELECT seerr_user_id FROM face_account")
        .fetch_optional(&face)
        .await
        .unwrap();
    assert_eq!(none, None, "without a named account the view is empty");

    // A session: only for an account the Seerr integration knows; the Seerr account comes from the
    // database, whatever the face says.
    let token = singularr::face::session::new_token();
    let hash = singularr::face::session::token_sha256(&token);
    let in_a_month = chrono::Utc::now() + chrono::Duration::days(30);
    rs::insert_session(&face, &hash, 1_000_007, in_a_month)
        .await
        .unwrap();
    let stranger = singularr::face::session::new_token();
    assert!(
        rs::insert_session(
            &face,
            &singularr::face::session::token_sha256(&stranger),
            1_000_404,
            in_a_month
        )
        .await
        .is_err()
    );
    let e = sqlx::query("INSERT INTO request_sessions (token_sha256, plex_account_id, expires_at, seerr_user_id) VALUES ($1, 1000009, now(), 1)")
        .bind(singularr::face::session::token_sha256(&stranger))
        .execute(&face)
        .await
        .unwrap_err();
    assert!(denied(&e), "the face cannot name the Seerr account: {e}");
    let me = rs::face_session(&face, &token).await.unwrap().unwrap();
    assert_eq!(
        (
            me.plex_account_id,
            me.seerr_user_id,
            me.display_name.as_str()
        ),
        (1_000_007, Some(7), "Bright Friend")
    );
    assert!(rs::face_session(&face, &stranger).await.unwrap().is_none());
    assert!(rs::face_session(&face, "").await.unwrap().is_none());

    // An intent: who it is for comes from the session. HD only.
    let w = rs::IntentWrite {
        episode_tmdb_id: None,
        episode_tvdb_id: None,
        kind: "show",
        tmdb_id: 1396,
        seasons: &[3, 4, 5],
        episode_number: None,
        title: Some("Breaking Bad"),
        year: Some(2008),
    };
    rs::insert_intent(&face, &token, &w).await.unwrap();
    assert!(
        rs::insert_intent(&face, &stranger, &w).await.is_err(),
        "no session, no intent"
    );
    let e = sqlx::query(
        "INSERT INTO request_intents (kind, tmdb_id, is_4k) VALUES ('movie', 603, true)",
    )
    .execute(&face)
    .await
    .unwrap_err();
    assert!(denied(&e), "the face cannot ask for 4K: {e}");
    let e = sqlx::query(
        "INSERT INTO request_intents (kind, tmdb_id, state) VALUES ('movie', 603, 'shadow')",
    )
    .execute(&face)
    .await
    .unwrap_err();
    assert!(denied(&e), "{e}");
    let e = sqlx::query("UPDATE request_intents SET seasons = '{1}'")
        .execute(&face)
        .await
        .unwrap_err();
    assert!(denied(&e), "{e}");
    let row: (i64, i64, String, bool) =
        sqlx::query_as("SELECT plex_account_id, seerr_user_id, state, is_4k FROM request_intents")
            .fetch_one(&t.pool)
            .await
            .unwrap();
    assert_eq!(row, (1_000_007, 7, "new".to_string(), false));
    // The database itself refuses a 4K intent, whoever writes it.
    assert!(
        sqlx::query("UPDATE request_intents SET is_4k = true")
            .execute(&t.pool)
            .await
            .is_err()
    );

    // My requests: the friend's own, here and on the Plex site; not the other friend's.
    let mine = rs::face_my_requests(&face, &token).await.unwrap();
    assert_eq!(mine.len(), 2, "{mine:?}");
    assert!(
        mine.iter()
            .any(|r| r.source == "intent" && r.seasons == vec![3, 4, 5])
    );
    assert!(
        mine.iter()
            .any(|r| r.source == "seerr" && r.title.as_deref() == Some("Breaking Bad"))
    );
    assert!(mine.iter().all(|r| r.tmdb_id != Some(999_001)));
    // This exercise also runs after a real backup and restore.
    let (history, more) = rs::face_history(&face, &token, 1).await.unwrap();
    assert!(!more);
    assert_eq!(history.len(), mine.len());
    assert!(history.iter().all(|r| r.tmdb_id != Some(999_001)));
    assert!(
        rs::face_history(&face, &stranger, 1)
            .await
            .unwrap()
            .0
            .is_empty()
    );

    // The full process records what it would send, and never calls Seerr.
    let rules = request_rules();
    let handled = singularr::requests::intents::process_new(&t.pool, journal, &rules)
        .await
        .unwrap();
    assert_eq!(handled, 1);
    let page = singularr::requests::intents::list(&t.pool, Some("shadow"), None, None)
        .await
        .unwrap();
    assert_eq!(page.total, 1);
    let outcome = page.items[0].outcome.clone().unwrap();
    assert_eq!(outcome["sent"], false);
    // The friend holds seasons 1 and 2 through Seerr: the gate has no room for more, so
    // nothing would be sent.
    assert_eq!(outcome["gate"]["result"], "decline");
    assert!(outcome["would_send"].is_null());
    assert!(recorded.urls_seen().iter().all(|u| !u.contains("5055")));
    let events = kinds(&t.pool, 0).await;
    assert_eq!(count(&events, "request_intent_shadowed"), 1);
    let mine = rs::face_my_requests(&face, &token).await.unwrap();
    let intent = mine.iter().find(|r| r.source == "intent").unwrap();
    assert_eq!(
        (intent.status.as_str(), intent.gate.as_deref()),
        ("shadow", Some("decline"))
    );
    assert!(intent.gate_reason.is_some());
    assert!(
        singularr::requests::intents::list(&t.pool, Some("nonsense"), None, None)
            .await
            .is_err()
    );

    // Two episodes can share a season without sharing their request or availability.
    sqlx::query("INSERT INTO libraries (id,name) VALUES ('episode-fixture','Fixture library')")
        .execute(&t.pool)
        .await
        .unwrap();
    let tid: i64 = sqlx::query_scalar(
        "INSERT INTO titles (ext_key, kind, tmdb_id, title, sort_title)
         VALUES ('show:episode-fixture','show',876123,'Episode fixture','episode fixture') RETURNING id")
        .fetch_one(&t.pool).await.unwrap();
    sqlx::query("INSERT INTO seasons (title_id,season_number,total_episode_count) VALUES ($1,1,3)")
        .bind(tid)
        .execute(&t.pool)
        .await
        .unwrap();
    sqlx::query(
        "INSERT INTO copies (title_id,library_id,engine,engine_title_id,engine_file_id,
        season_number,episode_numbers,relative_path,release_name,name_source,parsed,held)
        VALUES ($1,'episode-fixture','sonarr',8123,8123,1,'{1}','episode.mkv','fixture','scene','{}','{}')",
    )
    .bind(tid)
    .execute(&t.pool)
    .await
    .unwrap();
    assert_eq!(
        rs::face_seasons(&face, 876123).await.unwrap(),
        vec![(1, "partial".into())]
    );
    assert_eq!(
        rs::face_availability(&face, &[876123]).await.unwrap()[0].2,
        "partial"
    );
    let ep = rs::IntentWrite {
        tmdb_id: 876123,
        seasons: &[1],
        episode_number: Some(2),
        ..w
    };
    rs::insert_intent(&face, &token, &ep).await.unwrap();
    rs::insert_intent(&face, &token, &ep).await.unwrap();
    let mine = rs::face_my_requests(&face, &token).await.unwrap();
    assert_eq!(
        mine.iter().filter(|r| r.episode_number == Some(2)).count(),
        1
    );
    let marks = rs::face_episode_states(&face, &token, 876123, 1)
        .await
        .unwrap();
    assert!(
        marks.contains(&(1, "catalogOnly".into())) && marks.contains(&(2, "needsIdentity".into()))
    );
    let other = rs::face_episode_states(&face, &stranger, 876123, 1)
        .await
        .unwrap();
    assert_eq!(other, vec![(1, "catalogOnly".into())]);
    for bad in [
        rs::IntentWrite {
            episode_number: Some(0),
            ..ep
        },
        rs::IntentWrite {
            seasons: &[1, 2],
            ..ep
        },
        rs::IntentWrite {
            kind: "movie",
            seasons: &[],
            ..ep
        },
    ] {
        assert!(rs::insert_intent(&face, &token, &bad).await.is_err());
    }

    // Sign-out ends the session, once.
    assert!(rs::end_session(&face, &token).await.unwrap());
    assert!(!rs::end_session(&face, &token).await.unwrap());
    assert!(rs::face_session(&face, &token).await.unwrap().is_none());
    assert!(
        rs::face_my_requests(&face, &token)
            .await
            .unwrap()
            .is_empty()
    );
    drop_role(t, &role, face).await;
}

#[tokio::test]
async fn the_full_process_keeps_the_portal_role() {
    // Platform step A4: after the migrations, with a portal password set, the full process runs
    // deploy/requests-role.sql for the portal's role. The password reaches the database as a
    // SCRAM-SHA-256 verifier computed in process. A second start changes nothing. A grant the
    // role lost is back at the next start. A login that may not create roles gets one warning
    // naming the script. The checks of the role's views are the_face_role_reads_its_views_and_nothing_else,
    // on a role made the same way (face_role).
    let Some(t) = TestDb::new("portalrole").await else {
        return;
    };
    face_data(&t.pool).await;
    let role = format!("mq_face_{}", uuid_like());
    let password = portal_password();
    let config = portal_config(&role);
    let unset = PortalRoleConfig {
        role: Some(role.clone()),
        password: None,
    };
    assert_eq!(portal_role::keep(&t.pool, &unset).await, Kept::NotAsked);
    assert!(!role_exists(&t.pool, &role).await);

    assert_eq!(
        portal_role::keep(&t.pool, &config).await,
        Kept::Created { role: role.clone() }
    );
    let attributes: (bool, bool, bool, bool, bool, bool, bool, i32) = sqlx::query_as(
        "SELECT rolcanlogin, rolsuper, rolinherit, rolcreaterole, rolcreatedb, rolreplication,
                rolbypassrls, rolconnlimit
         FROM pg_roles WHERE rolname::text = $1::text",
    )
    .bind(&role)
    .fetch_one(&t.pool)
    .await
    .unwrap();
    assert_eq!(
        attributes,
        (true, false, false, false, false, false, false, 10),
        "a login and nothing more, at most 10 connections"
    );
    // The password is the verifier the process sent, kept as it was: computed again from its own
    // salt and iterations it is the same text. A password the server had hashed itself would
    // not be.
    let stored: String =
        sqlx::query_scalar("SELECT rolpassword FROM pg_authid WHERE rolname::text = $1::text")
            .bind(&role)
            .fetch_one(&t.pool)
            .await
            .unwrap();
    let (iterations, salt) = stored
        .strip_prefix("SCRAM-SHA-256$")
        .and_then(|rest| rest.split_once('$'))
        .and_then(|(head, _)| head.split_once(':'))
        .map(|(i, s)| (i.parse::<u32>().unwrap(), base64_decoded(s)))
        .unwrap_or_else(|| panic!("not a SCRAM-SHA-256 verifier: {stored}"));
    assert_eq!((iterations, salt.len()), (4096, 16));
    assert_eq!(
        portal_role::verifier(&password, &salt, iterations).as_deref(),
        Some(stored.as_str())
    );
    assert!(!stored.contains(&password));

    // A second start changes nothing: the role, its password and its grants are as they were.
    let before = role_state(&t.pool, &role).await;
    for grant in [
        "rel face_rules ",
        "rel face_my_requests ",
        "col request_intents.kind ",
        "col request_sessions.token_sha256 ",
        "schema public ",
        "db  ",
        "role ",
    ] {
        assert!(
            before.iter().any(|line| line.starts_with(grant)),
            "{grant}: {before:#?}"
        );
    }
    assert!(
        !before.iter().any(|line| line.starts_with("rel requests ")),
        "{before:#?}"
    );
    let granted = Kept::Granted {
        role: role.clone(),
        password_set: false,
    };
    assert_eq!(portal_role::keep(&t.pool, &config).await, granted);
    assert_eq!(role_state(&t.pool, &role).await, before);

    // A grant the role does not hold, such as the view of a later migration, is there after the
    // next start.
    sqlx::query(sqlx::AssertSqlSafe(format!(
        "REVOKE SELECT ON face_rules FROM {role}"
    )))
    .execute(&t.pool)
    .await
    .unwrap();
    assert_ne!(role_state(&t.pool, &role).await, before);
    assert_eq!(portal_role::keep(&t.pool, &config).await, granted);
    assert_eq!(role_state(&t.pool, &role).await, before);

    // The role signs in with the password over TCP. It reads its views. It reads no table.
    let face = sign_in(&t.name, &role, &password).await;
    let rules = singularr::requests::store::face_rules(&face)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(rules.max_seasons, 2);
    let irregular = serde_json::json!([
        {"source":"imdb","score":8.3,"scale":10,"via":"seerr","url":"https://service.invalid/status?fixture=private","extra":"fixture-only","votes":"not a count"},
        {"source":"trakt","score":7.2,"scale":10,"via":"private-instance-name"},
        {"source":"rtAudience","score":{"internal":"fixture"},"scale":100,"via":"seerr"}
    ]);
    sqlx::query("INSERT INTO request_rating_sets(connector,kind,tmdb_id,readings,retry_at) VALUES('fixture-site','movie',42,$1,now())")
        .bind(irregular).execute(&t.pool).await.unwrap();
    let visible: Vec<serde_json::Value> = sqlx::query_scalar(
        "SELECT reading FROM face_rating_sources WHERE kind='movie' AND tmdb_id=42",
    )
    .fetch_all(&face)
    .await
    .unwrap();
    assert_eq!(
        visible,
        vec![serde_json::json!({"source":"imdb","score":8.3,"scale":10,"via":"seerr"})]
    );
    singularr::requests::store::face_ratings(&face, &[("movie".into(), 42)])
        .await
        .unwrap();
    let private = sqlx::query("SELECT connector FROM request_rating_sets LIMIT 1")
        .execute(&face)
        .await
        .unwrap_err();
    assert!(denied(&private), "{private}");
    let e = sqlx::query("SELECT 1 FROM requests LIMIT 1")
        .execute(&face)
        .await
        .unwrap_err();
    assert!(denied(&e), "{e}");

    // A role that is no portal role is left alone: this login itself, a role with more than a
    // login, a word SQL reserves.
    let me: String = sqlx::query_scalar("SELECT current_user::text")
        .fetch_one(&t.pool)
        .await
        .unwrap();
    let strong = format!("mq_strong_{}", uuid_like());
    sqlx::query(sqlx::AssertSqlSafe(format!(
        "CREATE ROLE {strong} LOGIN CREATEDB"
    )))
    .execute(&t.pool)
    .await
    .unwrap();
    for (other, why) in [
        (me.as_str(), "this database login itself"),
        (strong.as_str(), "more than a login"),
        ("user", "a word SQL reserves"),
    ] {
        let kept = portal_role::keep(&t.pool, &portal_config(other)).await;
        assert!(
            matches!(&kept, Kept::Warning(w) if w.contains(why) && w.contains("deploy/requests-role.sql")),
            "{other}: {kept:?}"
        );
    }
    assert!(
        role_state(&t.pool, &strong)
            .await
            .iter()
            .all(|line| line.starts_with("role ")),
        "no grant to a role that is no portal role"
    );

    // An existing role is taken only when it looks like a portal role. Each of these is one
    // warning, its grants left as they are.
    let id = uuid_like();
    let nologin = format!("mq_nologin_{id}");
    let group = format!("mq_group_{id}");
    let member = format!("mq_member_{id}");
    let owner = format!("mq_objowner_{id}");
    for statement in [
        format!("CREATE ROLE {nologin} NOLOGIN"),
        format!("CREATE ROLE {group} LOGIN"),
        format!("CREATE ROLE {member} LOGIN"),
        format!("GRANT {group} TO {member}"),
        format!("CREATE ROLE {owner} LOGIN"),
        "CREATE TABLE owned_by_another (id int)".to_string(),
        format!("ALTER TABLE owned_by_another OWNER TO {owner}"),
    ] {
        sqlx::query(sqlx::AssertSqlSafe(statement))
            .execute(&t.pool)
            .await
            .unwrap();
    }
    for (other, why) in [
        (nologin.as_str(), "may not log in"),
        (group.as_str(), "members other than this login"),
        (member.as_str(), "memberships of its own"),
        (owner.as_str(), "the owner of objects in the schema public"),
        ("pg_monitor", "a name PostgreSQL keeps"),
    ] {
        let kept = portal_role::keep(&t.pool, &portal_config(other)).await;
        assert!(
            matches!(&kept, Kept::Warning(w) if w.contains(why)),
            "{other}: {kept:?}"
        );
        assert!(
            role_state(&t.pool, other)
                .await
                .iter()
                .all(|line| line.starts_with("role ")),
            "{other} got a grant"
        );
    }

    // A login that may not create roles: the missing role is one warning naming the script. The
    // start goes on without it.
    let plain = format!("mq_login_{}", uuid_like());
    sqlx::query(sqlx::AssertSqlSafe(format!("CREATE ROLE {plain} LOGIN")))
        .execute(&t.pool)
        .await
        .unwrap();
    give_password(&t.pool, &plain, LOGIN_PASSWORD).await;
    let as_plain = sign_in(&t.name, &plain, LOGIN_PASSWORD).await;
    let missing = format!("mq_face_{}", uuid_like());
    let kept = portal_role::keep(&as_plain, &portal_config(&missing)).await;
    let Kept::Warning(warning) = &kept else {
        panic!("{kept:?}");
    };
    for part in ["deploy/requests-role.sql", "CREATEROLE", missing.as_str()] {
        assert!(warning.contains(part), "{part}: {warning}");
    }
    assert!(!warning.contains(&password));
    assert!(!role_exists(&t.pool, &missing).await);
    as_plain.close().await;

    face.close().await;
    let admin = t.admin.clone();
    t.drop_db().await;
    drop_roles(
        &admin,
        &[
            role.as_str(),
            strong.as_str(),
            plain.as_str(),
            nologin.as_str(),
            member.as_str(),
            group.as_str(),
            owner.as_str(),
        ],
    )
    .await;
}

#[tokio::test]
async fn an_existing_portal_role_needs_no_createrole() {
    // As on a shared database server. The database belongs to a login without CREATEROLE. That
    // login applies the migrations and signs in over TCP with a password. The portal's role was
    // made by hand with the script as the server's superuser, its password set as psql's
    // \password sets it. The login keeps the role: its grants again, no warning, its password
    // as it is.
    let Some((t, tenant, superuser)) = owned_db("tenant", false).await else {
        return;
    };
    let role = format!("mq_face_{}", uuid_like());
    sqlx::raw_sql(sqlx::AssertSqlSafe(portal_role::script_for(&role)))
        .execute(&superuser)
        .await
        .expect("deploy/requests-role.sql applies by hand");
    give_password(&superuser, &role, &portal_password()).await;
    let before = role_state(&superuser, &role).await;
    assert!(
        before
            .iter()
            .any(|line| line.starts_with("rel face_discover ")),
        "{before:#?}"
    );
    let config = portal_config(&role);
    let granted = Kept::Granted {
        role: role.clone(),
        password_set: false,
    };
    assert_eq!(portal_role::keep(&t.pool, &config).await, granted);
    assert_eq!(role_state(&superuser, &role).await, before);
    // The grants are the owner's to give: a lost one is back at the next start.
    sqlx::query(sqlx::AssertSqlSafe(format!(
        "REVOKE SELECT ON face_discover FROM {role}"
    )))
    .execute(&t.pool)
    .await
    .unwrap();
    assert_eq!(portal_role::keep(&t.pool, &config).await, granted);
    assert_eq!(role_state(&superuser, &role).await, before);
    // Without the password too: the installation signs the site in with an address of its own.
    // The role serves the site already, so a start gives it what this version needs. Its
    // password stays.
    let unset = |name: &str| PortalRoleConfig {
        role: Some(name.to_string()),
        password: None,
    };
    sqlx::query(sqlx::AssertSqlSafe(format!(
        "REVOKE SELECT ON face_discover, face_request_letters FROM {role}"
    )))
    .execute(&t.pool)
    .await
    .unwrap();
    assert_ne!(role_state(&superuser, &role).await, before);
    assert_eq!(portal_role::keep(&t.pool, &unset(&role)).await, granted);
    assert_eq!(role_state(&superuser, &role).await, before);
    // A role that never served the site, the database's owner and a superuser: left alone.
    let stranger = format!("mq_face_{}", uuid_like());
    sqlx::query(sqlx::AssertSqlSafe(format!("CREATE ROLE {stranger} LOGIN")))
        .execute(&superuser)
        .await
        .unwrap();
    for name in [
        stranger.as_str(),
        tenant.as_str(),
        "postgres",
        "no_such_role",
    ] {
        let as_it_was = role_state(&superuser, name).await;
        assert_eq!(
            portal_role::keep(&t.pool, &unset(name)).await,
            Kept::NotAsked,
            "{name}"
        );
        assert_eq!(role_state(&superuser, name).await, as_it_was, "{name}");
    }
    let face = sign_in(&t.name, &role, &portal_password()).await;
    assert!(
        singularr::requests::store::face_discover(&face)
            .await
            .unwrap()
            .is_empty()
    );
    let e = sqlx::query("SELECT 1 FROM copies LIMIT 1")
        .execute(&face)
        .await
        .unwrap_err();
    assert!(denied(&e), "{e}");
    face.close().await;

    // Its password changed by hand: the configured one does not sign in, and this login may not
    // set it. One warning names psql's \password. Its grants stay as they were.
    give_password(&superuser, &role, "a-password-set-elsewhere").await;
    let kept = portal_role::keep(&t.pool, &config).await;
    assert!(
        matches!(&kept, Kept::Warning(w) if w.contains("\\password") && w.contains("may not change")),
        "{kept:?}"
    );
    let grants = |state: Vec<String>| -> Vec<String> {
        state
            .into_iter()
            .filter(|line| !line.starts_with("role "))
            .collect()
    };
    assert_eq!(
        grants(role_state(&superuser, &role).await),
        grants(before.clone())
    );

    // A missing role: one warning naming the script.
    let missing = format!("mq_face_{}", uuid_like());
    let kept = portal_role::keep(&t.pool, &portal_config(&missing)).await;
    assert!(
        matches!(&kept, Kept::Warning(w) if w.contains("deploy/requests-role.sql") && w.contains("CREATEROLE")),
        "{kept:?}"
    );
    assert!(!role_exists(&superuser, &missing).await);

    // The database's owner is no portal role.
    let kept = portal_role::keep(&superuser, &portal_config(&tenant)).await;
    assert!(
        matches!(&kept, Kept::Warning(w) if w.contains("the owner of this database")),
        "{kept:?}"
    );

    superuser.close().await;
    let admin = t.admin.clone();
    t.drop_db().await;
    drop_roles(&admin, &[role.as_str(), stranger.as_str(), tenant.as_str()]).await;
}

#[tokio::test]
async fn a_portal_role_with_another_password_gets_the_configured_one() {
    // The database's owner may create roles. It made the portal's role at the first start. Then
    // the role's password changed outside Singularr. The next start sets the configured one
    // (password_set). The start after changes nothing. The portal signs in with SCRAM-SHA-256.
    let Some((t, owner, superuser)) = owned_db("creator", true).await else {
        return;
    };
    let role = format!("mq_face_{}", uuid_like());
    let config = portal_config(&role);
    assert_eq!(
        portal_role::keep(&t.pool, &config).await,
        Kept::Created { role: role.clone() }
    );
    give_password(&superuser, &role, "a-password-set-elsewhere").await;
    assert!(refused(&t.name, &role, &portal_password()).await);
    assert_eq!(
        portal_role::keep(&t.pool, &config).await,
        Kept::Granted {
            role: role.clone(),
            password_set: true
        }
    );
    let stored = role_state(&superuser, &role).await;
    assert_eq!(
        portal_role::keep(&t.pool, &config).await,
        Kept::Granted {
            role: role.clone(),
            password_set: false
        }
    );
    assert_eq!(role_state(&superuser, &role).await, stored);
    let face = sign_in(&t.name, &role, &portal_password()).await;
    assert!(
        singularr::requests::store::face_discover(&face)
            .await
            .unwrap()
            .is_empty()
    );
    face.close().await;
    assert!(refused(&t.name, &role, "a-password-set-elsewhere").await);

    superuser.close().await;
    let admin = t.admin.clone();
    t.drop_db().await;
    drop_roles(&admin, &[role.as_str(), owner.as_str()]).await;
}

#[tokio::test]
async fn a_friend_signs_in_with_plex_and_asks_for_a_movie() {
    // End to end as the face's own role: the sign-in and every signed-in page go through the
    // views of migration 0005, which read the transaction settings `marquee.session_token` and
    // `marquee.plex_account` by name. A rename on either side fails this test.
    let Some(t) = TestDb::new("facesignin").await else {
        return;
    };
    face_data(&t.pool).await;
    let (role, face) = face_role(&t).await;
    let recorded = Recorded::new();
    recorded.answer(
        Method::Post,
        "https://plex.tv/api/v2/pins",
        201,
        r#"{"id": 4242, "code": "abcd1234"}"#,
    );
    recorded.answer(
        Method::Get,
        "https://plex.tv/api/v2/pins/4242",
        200,
        r#"{"id": 4242, "code": "abcd1234", "authToken": "plex-token"}"#,
    );
    recorded.answer(
        Method::Get,
        "https://plex.tv/api/v2/user",
        200,
        r#"{"id": 1000007, "username": "brightfriend", "email": "friend@example.org"}"#,
    );
    recorded.answer(
        Method::Get,
        "/movie/603?append_to_response=credits,release_dates,recommendations,similar",
        200,
        r#"{"id":603,"title":"The Matrix","release_date":"1999-03-31","overview":"A hacker learns the truth.","runtime":136,"credits":{"cast":[{"id":7,"name":"A Performer","character":"Neo"}]},"recommendations":{"results":[{"id":604,"title":"Another Movie"}]}}"#,
    );
    recorded.answer(
        Method::Get,
        "https://api.themoviedb.org/3/movie/603",
        200,
        r#"{"id": 603, "title": "The Matrix", "release_date": "1999-03-31", "overview": "A hacker learns the truth.", "runtime": 136, "genres": [{"name": "Action"}], "poster_path": "/m.jpg"}"#,
    );
    let config = singularr::core::config::RequestsFaceConfig::from(&BTreeMap::from([
        (
            "SINGULARR_REQUESTS_DATABASE_URL",
            "postgres://x@127.0.0.1:1/x",
        ),
        (
            "SINGULARR_REQUESTS_SESSION_SECRET",
            "0123456789abcdef0123456789abcdef-test",
        ),
        ("SINGULARR_TMDB_TOKEN", "tmdb-test-token"),
        (
            "SINGULARR_REQUESTS_PUBLIC_URL",
            "https://requests.example.org",
        ),
    ]))
    .unwrap();
    let out = Outbound::with_transport(Allowlist::for_requests_face(), recorded.clone());
    let app = singularr::face::routes::router(singularr::face::routes::FaceState::new(
        config,
        face.clone(),
        out,
    ));
    let send = |method: &str, path: &str, cookie: Option<&str>, body: Option<&str>| {
        let mut req = Request::builder()
            .method(method)
            .uri(path)
            .header("origin", "https://requests.example.org")
            .header("sec-fetch-site", "same-origin");
        if let Some(c) = cookie {
            req = req.header("cookie", c);
        }
        if body.is_some() {
            req = req.header("content-type", "application/x-www-form-urlencoded");
        }
        let req = req
            .body(Body::from(body.unwrap_or("").to_string()))
            .unwrap();
        let app = app.clone();
        async move {
            let res = app.oneshot(req).await.unwrap();
            let status = res.status();
            let headers = res.headers().clone();
            let bytes = axum::body::to_bytes(res.into_body(), 1 << 20)
                .await
                .unwrap();
            (
                status,
                headers,
                String::from_utf8_lossy(&bytes).into_owned(),
            )
        }
    };
    let cookie_of = |headers: &axum::http::HeaderMap, name: &str| -> Option<String> {
        headers
            .get_all("set-cookie")
            .iter()
            .filter_map(|v| v.to_str().ok())
            .find(|v| v.starts_with(&format!("{name}=")) && !v.starts_with(&format!("{name};")))
            .and_then(|v| v.split(';').next())
            .map(str::to_string)
            .filter(|kv| !kv.ends_with('='))
    };

    // Not signed in: every page goes to the sign-in.
    let (status, headers, _) = send("GET", "/", None, None).await;
    assert_eq!(status, StatusCode::SEE_OTHER);
    assert_eq!(headers["location"], "/signin");
    let (status, headers, body) = send("GET", "/signin", None, None).await;
    assert_eq!(status, StatusCode::OK);
    assert!(body.contains("Sign in with Plex"));
    assert!(
        headers["content-security-policy"]
            .to_str()
            .unwrap()
            .contains("default-src 'none'")
    );

    // Start: a PIN, a signed cookie, and off to Plex.
    let (status, headers, _) = send("POST", "/signin", None, Some("")).await;
    assert_eq!(status, StatusCode::SEE_OTHER);
    let location = headers["location"].to_str().unwrap();
    assert!(
        location.starts_with("https://app.plex.tv/auth#?clientID="),
        "{location}"
    );
    assert!(location.contains("forwardUrl=https%3A%2F%2Frequests.example.org%2Fsignin%2Fplex"));
    let pin = cookie_of(&headers, "__Host-mq_pin").expect("the PIN cookie");
    let raw = headers
        .get_all("set-cookie")
        .iter()
        .map(|v| v.to_str().unwrap().to_string())
        .collect::<Vec<_>>()
        .join("\n");
    assert!(raw.contains("Secure") && raw.contains("HttpOnly") && raw.contains("SameSite=Lax"));
    assert!(!raw.to_ascii_lowercase().contains("domain="));

    // Back from Plex: the account is named, the token dropped, the session starts.
    let (status, headers, _) = send(
        "GET",
        "/signin/plex",
        Some(&format!("_oauth2_proxy=gate; {pin}")),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::SEE_OTHER);
    assert_eq!(headers["location"], "/");
    let session = cookie_of(&headers, "__Host-mq_session").expect("the session cookie");
    let stored: Vec<String> = sqlx::query_scalar("SELECT token_sha256 FROM request_sessions")
        .fetch_all(&t.pool)
        .await
        .unwrap();
    let token = session.split_once('=').unwrap().1.to_string();
    assert_eq!(
        stored,
        vec![singularr::face::session::token_sha256(&token)],
        "only the hash is stored"
    );
    let everything: String =
        sqlx::query_scalar("SELECT string_agg(row_to_json(s)::text, ' ') FROM request_sessions s")
            .fetch_one(&t.pool)
            .await
            .unwrap();
    assert!(!everything.contains("plex-token") && !everything.contains('@'));

    // Signed in: Discover, a title page, a request.
    let (status, _, body) = send("GET", "/", Some(&session), None).await;
    assert_eq!(status, StatusCode::OK);
    assert!(body.contains("The Matrix") && body.contains("A Movie Not Yet Held"));
    assert!(
        body.contains(">Requested<"),
        "the other friend's request shows as a state"
    );
    assert!(!body.contains("Other Friend"), "never by whom");
    assert!(
        !body.contains("singularr.example.org"),
        "a friend sees no link to the owner face"
    );
    let (status, _, body) = send("GET", "/movie/603", Some(&session), None).await;
    assert_eq!(status, StatusCode::OK);
    assert!(body.contains("A hacker learns the truth.") && body.contains(">Request this movie<"));
    assert!(body.contains("in your name") && !body.contains("recorded for reference"));
    assert!(
        body.contains("A Performer")
            && body.contains("Neo")
            && body.contains(r#"href="/movie/604""#)
    );
    // 4K is refused, and so is a request from another site.
    let (status, _, _) = send(
        "POST",
        "/movie/603/request",
        Some(&session),
        Some("is4k=true"),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    let (status, _, _) = send("POST", "/movie/603/request?4k=1", Some(&session), Some("")).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    let cross = Request::builder()
        .method("POST")
        .uri("/movie/603/request")
        .header("cookie", &session)
        .header("sec-fetch-site", "cross-site")
        .body(Body::empty())
        .unwrap();
    assert_eq!(
        app.clone().oneshot(cross).await.unwrap().status(),
        StatusCode::FORBIDDEN
    );
    let (status, headers, _) = send("POST", "/movie/603/request", Some(&session), Some("")).await;
    assert_eq!(status, StatusCode::SEE_OTHER);
    assert_eq!(headers["location"], "/requests?asked=1");
    let (status, _, body) = send("GET", "/requests?asked=1", Some(&session), None).await;
    assert_eq!(status, StatusCode::OK);
    assert!(!body.contains("Test run"));
    assert!(
        body.contains("You requested The Matrix. Check the status below."),
        "the confirmation names what was asked for"
    );
    let asked: (i64, String, bool) =
        sqlx::query_as("SELECT tmdb_id, kind, is_4k FROM request_intents")
            .fetch_one(&t.pool)
            .await
            .unwrap();
    assert_eq!(asked, (603, "movie".to_string(), false));
    // The full process records what it would send: the movie, in HD, as the friend's account.
    let journal = Journal::new();
    singularr::requests::intents::process_new(&t.pool, &journal, &request_rules())
        .await
        .unwrap();
    let outcome: serde_json::Value =
        sqlx::query_scalar("SELECT outcome FROM request_intents WHERE tmdb_id = 603")
            .fetch_one(&t.pool)
            .await
            .unwrap();
    let body = &outcome["would_send"]["body"];
    assert_eq!(
        (
            body["mediaType"].as_str(),
            body["mediaId"].as_i64(),
            body["userId"].as_i64(),
            body["is4k"].as_bool()
        ),
        (Some("movie"), Some(603), Some(7), Some(false))
    );
    assert_eq!(outcome["sent"], false);
    // Nothing reached Seerr or any engine.
    assert!(
        recorded
            .urls_seen()
            .iter()
            .all(|u| u.contains("plex.tv") || u.contains("themoviedb.org"))
    );

    recorded.answer(
        Method::Get,
        "https://api.themoviedb.org/3/tv/876123",
        200,
        r#"{"id":876123,"name":"Test Show","seasons":[{"season_number":1,"episode_count":2}]}"#,
    );
    recorded.answer(Method::Get, "https://api.themoviedb.org/3/tv/876123/season/1", 200,
        r#"{"season_number":1,"episodes":[{"id":81,"episode_number":1,"name":"Pilot"},{"id":83,"episode_number":3,"name":"Follow-up"}]}"#);
    recorded.answer(
        Method::Get,
        "https://api.themoviedb.org/3/tv/876123/season/1/episode/3/external_ids",
        200,
        r#"{"id":83,"tvdb_id":803}"#,
    );
    let (status, _, page) = send("GET", "/show/876123", Some(&session), None).await;
    assert_eq!(status, StatusCode::OK);
    assert!(page.contains(r#"href="/show/876123/season/1""#));
    let (status, _, page) = send("GET", "/show/876123/season/1", Some(&session), None).await;
    assert_eq!(status, StatusCode::OK);
    assert!(page.contains("Request S01E03"));
    assert_eq!(
        send(
            "POST",
            "/show/876123/request?episode=3",
            Some(&session),
            Some("seasons=1")
        )
        .await
        .0,
        StatusCode::BAD_REQUEST
    );
    let broad: i64 =
        sqlx::query_scalar("SELECT count(*) FROM request_intents WHERE tmdb_id = 876123")
            .fetch_one(&t.pool)
            .await
            .unwrap();
    assert_eq!(broad, 0);
    for form in [
        "seasons=1&episode=2",
        "seasons=1&episode=0",
        "seasons=1&seasons=1&episode=3",
    ] {
        assert_eq!(
            send("POST", "/show/876123/request", Some(&session), Some(form))
                .await
                .0,
            StatusCode::BAD_REQUEST
        );
    }
    let (status, headers, _) = send(
        "POST",
        "/show/876123/request",
        Some(&session),
        Some("seasons=1&episode=3&episode_id=83"),
    )
    .await;
    assert_eq!(status, StatusCode::SEE_OTHER);
    let location = headers["location"].to_str().unwrap();
    assert_eq!(location, "/requests?asked=1&show=876123&season=1&episode=3");
    let (_, _, receipt) = send("GET", location, Some(&session), None).await;
    assert!(receipt.contains("S01E03") && receipt.contains("Track its progress here."));
    let (_, _, page) = send("GET", "/show/876123/season/1", Some(&session), None).await;
    assert!(
        page.contains("Awaiting approval")
            && !page.contains("Request S01E03")
            && page.contains("Request S01E01")
    );

    // Two seasons selected. A different viewer requests one before submission.
    recorded.answer(
        Method::Get,
        "https://api.themoviedb.org/3/tv/876124",
        200,
        r#"{"id":876124,"name":"Seasons","seasons":[{"season_number":1,"episode_count":2},{"season_number":2,"episode_count":3},{"season_number":3,"episode_count":1}]}"#,
    );
    let (_, _, before) = send("GET", "/show/876124", Some(&session), None).await;
    assert!(before.contains(r#"name="seasons" value="2""#));
    let (status, _, preview) = send("GET", "/show/876124?season=2", Some(&session), None).await;
    assert_eq!(status, StatusCode::OK);
    assert!(preview.contains("Review the selected season"));
    assert!(preview.contains(r#"id="season-2" checked"#));
    assert!(!preview.contains(r#"id="season-1" checked"#));
    assert!(!preview.contains(r#"id="season-3" checked"#));
    sqlx::query(
        "INSERT INTO requests (site, seerr_id, kind, tmdb_id, is_4k, request_status, media_status,
                               status, requested_by, requested_by_id, requested_at,
                               seerr_updated_at, seasons)
         VALUES ('plex', 9989, 'show', 876124, false, 'pending', 'pending', 'pending',
                 'other', 42, now(), now(), ARRAY[2])",
    )
    .execute(&t.pool)
    .await
    .unwrap();
    for form in [
        "seasons=1&seasons=2",
        "seasons=1&seasons=99",
        "seasons=1&seasons=bad",
    ] {
        let (status, _, confirmation) =
            send("POST", "/show/876124/request", Some(&session), Some(form)).await;
        assert_eq!(status, StatusCode::OK);
        assert!(confirmation.contains("Review your selection"));
        assert!(confirmation.contains(r#"id="season-1" checked"#));
        assert!(confirmation.contains(r#"disabled id="season-2""#));
        assert!(!confirmation.contains(r#"id="season-3" checked"#));
        let pending: i64 =
            sqlx::query_scalar("SELECT count(*) FROM request_intents WHERE tmdb_id = 876124")
                .fetch_one(&t.pool)
                .await
                .unwrap();
        assert_eq!(pending, 0);
    }
    // With only one season left, an empty selection must stay empty.
    sqlx::query(
        "UPDATE requests SET seasons = ARRAY[2, 3] WHERE site = 'plex' AND seerr_id = 9989",
    )
    .execute(&t.pool)
    .await
    .unwrap();
    for query in [
        "season=2",
        "season=4",
        "season=0",
        "season=",
        "season=no",
        "season=1&season=2",
        "season=1&episode=2",
        "season=1&seasons=2",
        "season=1&quality=4K",
        "episode=2",
        "quality=4K",
        "season=01",
    ] {
        let (status, _, preview) = send(
            "GET",
            &format!("/show/876124?{query}"),
            Some(&session),
            None,
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        assert!(
            preview.contains("That season cannot be requested"),
            "{query}"
        );
        assert!(!preview.contains(r#"id="season-1" checked"#), "{query}");
    }
    let (_, _, ready) = send("GET", "/show/876124?season=1", Some(&session), None).await;
    assert!(ready.contains(r#"id="season-1" checked"#));
    let pending: i64 =
        sqlx::query_scalar("SELECT count(*) FROM request_intents WHERE tmdb_id = 876124")
            .fetch_one(&t.pool)
            .await
            .unwrap();
    assert_eq!(pending, 0);
    for form in ["seasons=2", ""] {
        let (status, _, confirmation) =
            send("POST", "/show/876124/request", Some(&session), Some(form)).await;
        assert_eq!(status, StatusCode::OK);
        assert!(confirmation.contains(r#"id="season-1">"#));
        assert!(confirmation.contains(r#"disabled id="season-3""#));
    }
    let (status, _, _) = send(
        "POST",
        "/show/876124/request",
        Some(&session),
        Some("seasons=1&seasons=1"),
    )
    .await;
    assert_eq!(status, StatusCode::SEE_OTHER);
    let asked: Vec<Vec<i32>> =
        sqlx::query_scalar("SELECT seasons FROM request_intents WHERE tmdb_id = 876124")
            .fetch_all(&t.pool)
            .await
            .unwrap();
    assert_eq!(asked, [vec![1]]);

    // Sign-out ends it.
    let (status, headers, _) = send("POST", "/signout", Some(&session), Some("")).await;
    assert_eq!(status, StatusCode::SEE_OTHER);
    assert_eq!(headers["location"], "/signin");
    let (status, _, _) = send("GET", "/", Some(&session), None).await;
    assert_eq!(status, StatusCode::SEE_OTHER);

    // A Plex account the Seerr integration does not know is refused.
    let unknown = Recorded::new();
    unknown.answer(
        Method::Get,
        "https://plex.tv/api/v2/pins/4243",
        200,
        r#"{"id": 4243, "authToken": "t"}"#,
    );
    unknown.answer(
        Method::Get,
        "https://plex.tv/api/v2/user",
        200,
        r#"{"id": 1000404, "username": "stranger"}"#,
    );
    let config = singularr::core::config::RequestsFaceConfig::from(&BTreeMap::from([
        (
            "SINGULARR_REQUESTS_DATABASE_URL",
            "postgres://x@127.0.0.1:1/x",
        ),
        (
            "SINGULARR_REQUESTS_SESSION_SECRET",
            "0123456789abcdef0123456789abcdef-test",
        ),
        (
            "SINGULARR_REQUESTS_PUBLIC_URL",
            "https://requests.example.org",
        ),
    ]))
    .unwrap();
    let pin = singularr::face::session::pin_cookie_value(
        &config.session_secret,
        4243,
        &singularr::face::session::new_client_id(),
        chrono::Utc::now().timestamp() + 600,
    );
    let other = singularr::face::routes::router(singularr::face::routes::FaceState::new(
        config,
        face.clone(),
        Outbound::with_transport(Allowlist::for_requests_face(), unknown),
    ));
    let req = Request::builder()
        .uri("/signin/plex")
        .header("cookie", format!("__Host-mq_pin={pin}"))
        .body(Body::empty())
        .unwrap();
    let res = other.oneshot(req).await.unwrap();
    assert_eq!(res.status(), StatusCode::FORBIDDEN);
    assert!(
        res.headers()
            .get_all("set-cookie")
            .iter()
            .all(|v| !v.to_str().unwrap().starts_with("__Host-mq_session="))
    );
    drop_role(t, &role, face).await;
}
