use super::*;
use crate::core::outbound::SendCheck;
use singularr_sdk::kinds::{
    ImportEvidence, ImportMovie,
    ImportRecovery::{self, MarkFailed, Recycle},
    RecoveryReceipt,
};

struct Approved(bool);
#[async_trait]
impl SendCheck for Approved {
    async fn allows(&self) -> bool {
        self.0
    }
}

const MOVIE: &str = "/api/v3/movie/7";
const FILES: &str = "/api/v3/moviefile?movieId=7";
const BIN: &str = "/api/v3/config/mediamanagement";
const FILE: &str = "/api/v3/moviefile/98";
const GRAB: &str = "/api/v3/history/failed/41";
const MOVIES: &str = "&movieIds=7";
const DOWNLOAD: &str = "&downloadId=DX7";

fn at(second: i64) -> DateTime<Utc> {
    DateTime::from_timestamp(1_700_000_000 + second, 0).unwrap()
}

fn source() -> ImportEvidence {
    ImportEvidence {
        before: ImportMovie {
            integration: "radarr".into(),
            movie_id: 7,
            tmdb_id: 22,
            file_id: 98,
            relative_path: Some("example.mkv".into()),
            monitored: true,
            tags: vec![3],
            profile_id: 1,
            root: "/films".into(),
            path: "/films/Example".into(),
        },
        bytes: 1024,
        added: at(20),
        imported: at(20),
        import_id: 42,
        grab_id: 41,
        grabbed: at(10),
        download_id: "DX7".into(),
        started: at(25),
    }
}

fn deletion() -> RecoveryReceipt {
    RecoveryReceipt { id: 43, at: at(30) }
}

fn file() -> Value {
    json!({"id":98,"movieId":7,"relativePath":"example.mkv","path":"/films/Example/example.mkv","size":1024,"dateAdded":at(20)})
}

fn movie(gone: bool) -> Value {
    let mut m = json!({"id":7,"tmdbId":22,"movieFileId":98,"hasFile":true,"movieFile":file(),"monitored":true,"tags":[3],
        "qualityProfileId":1,"rootFolderPath":"/films","path":"/films/Example"});
    if gone {
        m["movieFileId"] = json!(0);
        m["movieFile"] = Value::Null;
        m["hasFile"] = json!(false);
    }
    m
}

fn page(removed: bool, failed: bool) -> Value {
    let mut rows = vec![
        json!({"id":42,"movieId":7,"date":at(20),"eventType":"downloadFolderImported","downloadId":"DX7","data":{"fileId":"98","importedPath":"/films/Example/example.mkv","size":"1024"}}),
        json!({"id":41,"movieId":7,"date":at(10),"eventType":"grabbed","sourceTitle":"Example.1080p","downloadId":"DX7","data":{}}),
    ];
    if removed {
        rows.insert(0,json!({"id":43,"movieId":7,"date":at(30),"eventType":"movieFileDeleted","sourceTitle":"example.mkv","data":{"reason":"Manual","size":"1024"}}));
    }
    if failed {
        rows.insert(0,json!({"id":44,"movieId":7,"date":at(40),"eventType":"downloadFailed","downloadId":"DX7","sourceTitle":"Example.1080p","data":{"message":"Manually marked as failed"}}));
    }
    json!({"page":1,"pageSize":100,"totalRecords":rows.len(),"records":rows})
}
fn stage(out: &Recorded, removed: bool, failed: bool) {
    let files = if removed { json!([]) } else { json!([file()]) };
    for (path, value) in [
        (MOVIE, movie(removed)),
        (FILES, files),
        (BIN, json!({"recycleBin":"/discard"})),
        (MOVIES, page(removed, failed)),
        (DOWNLOAD, page(false, failed)),
    ] {
        out.answer(Method::Get, path, 200, &value.to_string());
    }
}

fn manager() -> (Radarr, AccessSwitch, Arc<Recorded>) {
    let out = Recorded::new();
    let (client, switch) = acting(ArrKind::Radarr, out.clone());
    switch.set_actions([DELETE_FILE, MARK_FAILED]);
    stage(&out, false, false);
    out.answer(Method::Delete, FILE, 200, "");
    out.answer(Method::Post, GRAB, 200, "");
    (Radarr::new(client), switch, out)
}

fn writes(out: &Recorded) -> Vec<(Method, String)> {
    out.calls_sent()
        .into_iter()
        .filter(|c| c.method != Method::Get)
        .map(|c| {
            assert_eq!(c.body, Body::None);
            (c.method, c.url)
        })
        .collect()
}

#[tokio::test]
async fn recover_only_the_exact_file_then_its_grab() {
    let (engine, _, out) = manager();
    let mut s = source();
    let fail = MarkFailed(deletion());
    assert!(
        engine
            .recover_import(&s, fail, &Approved(true))
            .await
            .is_err()
    );
    engine
        .recover_import(&s, Recycle, &Approved(true))
        .await
        .unwrap();
    assert_eq!(
        engine.import_recovery_confirmed(&s, Recycle).await.unwrap(),
        None
    );
    stage(&out, true, false);
    assert_eq!(
        engine.import_recovery_confirmed(&s, Recycle).await.unwrap(),
        Some(deletion())
    );
    s.started = at(35);
    assert!(
        engine
            .recover_import(&s, Recycle, &Approved(true))
            .await
            .is_err()
    );
    assert!(
        engine
            .recover_import(
                &s,
                MarkFailed(RecoveryReceipt { id: 93, at: at(30) }),
                &Approved(true)
            )
            .await
            .is_err()
    );
    engine
        .recover_import(&s, fail, &Approved(true))
        .await
        .unwrap();
    assert_eq!(
        engine.import_recovery_confirmed(&s, fail).await.unwrap(),
        None
    );
    stage(&out, true, true);
    assert_eq!(
        engine.import_recovery_confirmed(&s, fail).await.unwrap(),
        Some(RecoveryReceipt { id: 44, at: at(40) })
    );
    assert!(
        engine
            .recover_import(&s, fail, &Approved(true))
            .await
            .is_err()
    );
    assert_eq!(
        writes(&out),
        [
            (Method::Delete, format!("{BASE_RADARR}{FILE}")),
            (Method::Post, format!("{BASE_RADARR}{GRAB}"))
        ]
    );
}

#[tokio::test]
async fn named_permission_and_final_authority_are_required_for_each_action() {
    for (op, other) in [
        (Recycle, MARK_FAILED),
        (MarkFailed(deletion()), DELETE_FILE),
    ] {
        let (engine, switch, out) = manager();
        let mut s = source();
        if matches!(op, ImportRecovery::MarkFailed(_)) {
            stage(&out, true, false);
            s.started = at(35);
        }
        switch.set(Access::Act);
        assert!(
            engine
                .recover_import(&s, op, &Approved(true))
                .await
                .is_err()
        );
        switch.set_actions([other]);
        assert!(
            engine
                .recover_import(&s, op, &Approved(true))
                .await
                .is_err()
        );
        assert!(out.methods_seen().is_empty());
        switch.set_actions([DELETE_FILE, MARK_FAILED]);
        assert!(
            engine
                .recover_import(&s, op, &Approved(false))
                .await
                .unwrap_err()
                .act_settled_no()
        );
        assert!(writes(&out).is_empty());
        let mut wrong = s.clone();
        wrong.before.integration = "elsewhere".into();
        assert!(
            engine
                .recover_import(&wrong, op, &Approved(true))
                .await
                .is_err()
        );
        assert!(
            engine
                .import_recovery_confirmed(&wrong, op)
                .await
                .unwrap()
                .is_none()
        );
        assert!(writes(&out).is_empty());
    }
}

#[tokio::test]
async fn uncertain_or_replaced_imports_stay_report_only() {
    let (engine, _, out) = manager();
    let s = source();
    for location in [
        Value::Null,
        json!(""),
        json!("  "),
        json!("relative"),
        json!("/films/Example"),
        json!("/films/Example/trash"),
        json!("/films"),
        json!("/discard/../other"),
    ] {
        out.answer_once(
            Method::Get,
            BIN,
            200,
            &json!({"recycleBin":location}).to_string(),
            &[],
        );
        assert!(
            engine
                .recover_import(&s, Recycle, &Approved(true))
                .await
                .is_err()
        );
    }
    for (field, changed) in [
        ("id", json!(88)),
        ("movieId", json!(8)),
        ("size", json!(900)),
        ("dateAdded", json!(at(11))),
        ("relativePath", json!("other.mkv")),
        ("path", json!("/other/example.mkv")),
    ] {
        let mut other = file();
        other[field] = changed;
        out.answer_once(Method::Get, FILES, 200, &json!([other]).to_string(), &[]);
        assert!(
            engine
                .recover_import(&s, Recycle, &Approved(true))
                .await
                .is_err(),
            "{field}"
        );
    }
    let mut duplicate = page(false, false);
    let mut other = duplicate["records"][1].clone();
    other["id"] = json!(40);
    duplicate["records"].as_array_mut().unwrap().push(other);
    duplicate["totalRecords"] = json!(3);
    for selector in [MOVIES, DOWNLOAD] {
        out.answer_once(Method::Get, selector, 200, &duplicate.to_string(), &[]);
        assert!(
            engine
                .recover_import(&s, Recycle, &Approved(true))
                .await
                .is_err()
        );
        for (pointer, val) in [
            ("/totalRecords", json!(3)),
            ("/records/0/eventType", json!("movieFileRenamed")),
            ("/records/0/data/importedPath", json!("/other")),
            ("/records/0/data/size", json!("200")),
            ("/records/0/data/fileId", json!("99")),
            ("/records/0/data/fileId", Value::Null),
            ("/records/1/sourceTitle", json!("Other.1080p")),
            ("/records/0/date", json!(at(23))),
            ("/records/1/movieId", json!(8)),
            ("/records/1/downloadId", json!("other")),
            ("/records/1/eventType", json!("downloadFailed")),
            ("/records/1/id", json!(42)),
            ("/records/1/date", json!(at(27))),
        ] {
            let mut changed = page(false, false);
            *changed.pointer_mut(pointer).unwrap() = val;
            out.answer_once(Method::Get, selector, 200, &changed.to_string(), &[]);
            assert!(
                engine
                    .recover_import(&s, Recycle, &Approved(true))
                    .await
                    .is_err(),
                "{pointer}"
            );
        }
    }
    assert!(writes(&out).is_empty());
}

#[tokio::test]
async fn recover_lost_acknowledgments_by_reading_only_new_exact_events() {
    let (engine, _, out) = manager();
    let mut s = source();
    out.fail_once(Method::Delete, FILE, "interrupted");
    assert!(
        engine
            .recover_import(&s, Recycle, &Approved(true))
            .await
            .is_err()
    );
    stage(&out, true, false);
    for (pointer, val) in [
        ("/records/0/date", json!(at(23))),
        ("/records/0/data/reason", json!("Upgrade")),
        ("/records/0/sourceTitle", json!("wrong.mkv")),
    ] {
        let mut changed = page(true, false);
        *changed.pointer_mut(pointer).unwrap() = val;
        out.answer_once(Method::Get, MOVIES, 200, &changed.to_string(), &[]);
        assert!(
            engine
                .import_recovery_confirmed(&s, Recycle)
                .await
                .unwrap()
                .is_none()
        );
    }
    out.answer_once(Method::Get, FILES, 200, &json!([file()]).to_string(), &[]);
    assert!(
        engine
            .import_recovery_confirmed(&s, Recycle)
            .await
            .unwrap()
            .is_none()
    );
    let removed = engine
        .import_recovery_confirmed(&s, Recycle)
        .await
        .unwrap()
        .unwrap();
    s.started = at(35);
    let op = MarkFailed(removed);
    out.fail_once(Method::Post, GRAB, "interrupted");
    assert!(
        engine
            .recover_import(&s, op, &Approved(true))
            .await
            .is_err()
    );
    stage(&out, true, true);
    for (pointer, val) in [
        ("/records/0/data/message", json!("Failed download detected")),
        ("/records/0/sourceTitle", json!("Other.1080p")),
    ] {
        let mut changed = page(false, true);
        *changed.pointer_mut(pointer).unwrap() = val;
        out.answer_once(Method::Get, DOWNLOAD, 200, &changed.to_string(), &[]);
        assert!(
            engine
                .import_recovery_confirmed(&s, op)
                .await
                .unwrap()
                .is_none(),
            "{pointer}"
        );
    }
    out.answer_once(
        Method::Get,
        DOWNLOAD,
        200,
        &page(false, false).to_string(),
        &[],
    );
    assert!(
        engine
            .import_recovery_confirmed(&s, op)
            .await
            .unwrap()
            .is_none()
    );
    let confirmed = engine
        .import_recovery_confirmed(&s, op)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(confirmed.id, 44);
    assert_eq!(writes(&out).len(), 2);
}

#[tokio::test]
async fn overlapping_integrations_never_receive_a_key_or_supply_evidence() {
    for route in ["/api/v3/history", MOVIE, "/api/v3/moviefile", BIN] {
        let (mut engine, _, out) = manager();
        let mut allow = engine.client.out.allowlist().clone();
        allow
            .allow_integration("other", &format!("{BASE_RADARR}{route}"), Calls::default())
            .unwrap();
        engine.client.out = Outbound::with_transport(allow, out.clone());
        assert!(
            engine
                .recover_import(&source(), Recycle, &Approved(true))
                .await
                .is_err()
        );
        assert!(out.urls_seen().iter().all(|url| !url.contains(route)));
        assert!(writes(&out).is_empty());
    }
}

#[tokio::test]
async fn two_downloads_claiming_the_same_file_cannot_authorize_removal() {
    let (engine, _, out) = manager();
    let mut history = page(false, false);
    let mut older = history["records"][0].clone();
    older["id"] = json!(39);
    older["date"] = json!(at(4));
    older["downloadId"] = json!("Other");
    history["records"].as_array_mut().unwrap().push(older);
    history["totalRecords"] = json!(3);
    out.answer(Method::Get, MOVIES, 200, &history.to_string());
    let result = engine
        .recover_import(&source(), Recycle, &Approved(true))
        .await;
    assert!(writes(&out).is_empty());
    assert!(result.is_err());
}

#[tokio::test]
async fn a_competing_import_in_the_same_second_is_ambiguous_even_without_a_file_id() {
    let (engine, _, out) = manager();
    let mut s = source();
    s.imported = at(20) + chrono::Duration::milliseconds(500);
    for selector in [MOVIES, DOWNLOAD] {
        let mut history = page(false, false);
        history["records"][0]["date"] = json!(s.imported);
        if selector == MOVIES {
            let mut older = history["records"][0].clone();
            older["id"] = json!(40);
            older["date"] = json!(at(20) + chrono::Duration::milliseconds(100));
            older["downloadId"] = json!("Other");
            older["data"].as_object_mut().unwrap().remove("fileId");
            history["records"].as_array_mut().unwrap().insert(1, older);
            history["totalRecords"] = json!(3);
        }
        out.answer(Method::Get, selector, 200, &history.to_string());
    }
    let result = engine.recover_import(&s, Recycle, &Approved(true)).await;
    assert!(writes(&out).is_empty());
    assert!(result.is_err());
}

fn removal_with(id: Value) -> String {
    let mut changed = page(true, false);
    changed["records"][0]["data"]["fileId"] = id;
    changed.to_string()
}

#[tokio::test]
async fn a_deletion_with_a_conflicting_file_number_cannot_confirm_recovery() {
    let (engine, _, out) = manager();
    stage(&out, true, false);
    for id in [
        json!("99"),
        json!(0),
        Value::Null,
        json!("098"),
        json!(true),
    ] {
        out.answer(Method::Get, MOVIES, 200, &removal_with(id));
        assert!(
            engine
                .import_recovery_confirmed(&source(), Recycle)
                .await
                .unwrap()
                .is_none()
        );
    }
    out.answer(Method::Get, MOVIES, 200, &removal_with(json!("98")));
    assert_eq!(
        engine
            .import_recovery_confirmed(&source(), Recycle)
            .await
            .unwrap(),
        Some(deletion())
    );
    assert!(writes(&out).is_empty());
}

#[tokio::test]
async fn a_conflicting_deletion_cannot_authorize_marking_the_grab_failed() {
    let (engine, _, out) = manager();
    stage(&out, true, false);
    let mut s = source();
    s.started = at(35);
    out.answer(Method::Get, MOVIES, 200, &removal_with(json!("99")));
    let result = engine
        .recover_import(&s, MarkFailed(deletion()), &Approved(true))
        .await;
    assert!(writes(&out).is_empty());
    assert!(result.is_err());
}

#[tokio::test]
async fn mark_failed_waits_for_the_same_deletion_and_an_empty_movie() {
    let (engine, _, out) = manager();
    stage(&out, true, false);
    let mut s = source();
    s.started = at(35);
    let op = MarkFailed(deletion());
    for (url, changed) in [
        (MOVIE, movie(false)),
        (FILES, json!([file()])),
        (MOVIES, page(false, false)),
        (DOWNLOAD, page(false, true)),
    ] {
        out.answer_once(Method::Get, url, 200, &changed.to_string(), &[]);
        assert!(
            engine
                .recover_import(&s, op, &Approved(true))
                .await
                .is_err()
        );
    }
    for key in ["id", "ID"] {
        let duplicate = page(true, false)
            .to_string()
            .replace(r#""id":41"#, &format!(r#""{key}":68,"id":41"#));
        out.answer_once(Method::Get, MOVIES, 200, &duplicate, &[]);
        assert!(
            engine
                .recover_import(&s, op, &Approved(true))
                .await
                .is_err()
        );
    }
    stage(&out, true, true);
    for selector in [MOVIES, DOWNLOAD] {
        for (pointer, value) in [
            ("/records/0/downloadId", json!("unrelated")),
            ("/records/0/movieId", json!(8)),
            ("/records/0/eventType", json!("grabbed")),
            ("/records/0/date", json!(at(32))),
        ] {
            let mut wrong = page(selector == MOVIES, true);
            *wrong.pointer_mut(pointer).unwrap() = value;
            out.answer_once(Method::Get, selector, 200, &wrong.to_string(), &[]);
            assert!(
                engine
                    .import_recovery_confirmed(&s, op)
                    .await
                    .unwrap()
                    .is_none()
            );
        }
    }
    assert!(writes(&out).is_empty());
}
