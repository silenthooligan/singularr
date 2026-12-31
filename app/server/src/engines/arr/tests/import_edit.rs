use super::*;
use crate::core::outbound::SendCheck;
use singularr_sdk::kinds::{ImportEdit, ImportMovie};

const MOVIE: &str = "/api/v3/movie/7";
struct Current(bool);
#[async_trait]
impl SendCheck for Current {
    async fn allows(&self) -> bool {
        self.0
    }
}

struct Revoke(AccessSwitch);
#[async_trait]
impl SendCheck for Revoke {
    async fn allows(&self) -> bool {
        self.0.set_actions([EDIT]);
        true
    }
}

fn before() -> ImportMovie {
    ImportMovie {
        integration: "radarr".into(),
        movie_id: 7,
        tmdb_id: 22,
        file_id: 98,
        relative_path: Some("test.mkv".into()),
        monitored: false,
        tags: vec![3, 4],
        profile_id: 1,
        root: "/old".into(),
        path: "/old/Example (2004)".into(),
    }
}

fn movie() -> Value {
    json!({"id":7,"tmdbId":22,"movieFileId":98,"hasFile":true,"movieFile":{"id":98,"movieId":7,"relativePath":"test.mkv","path":"/old/Example (2004)/test.mkv"},
        "monitored":false,"tags":[4,3],"qualityProfileId":1,"rootFolderPath":"/old",
        "path":"/old/Example (2004)","title":"Example","extra":{"unknown":[3,4],"x":null}})
}

fn move_to(root: &str) -> ImportEdit {
    ImportEdit::Folder {
        root: root.into(),
        profile: Some((5, "Large".into())),
    }
}

fn manager() -> (Radarr, AccessSwitch, Arc<Recorded>) {
    manager_with(None, |out, _, _| out)
}

fn manager_with(
    overlap: Option<&str>,
    attach: impl FnOnce(Outbound, AccessSwitch, Arc<Recorded>) -> Outbound,
) -> (Radarr, AccessSwitch, Arc<Recorded>) {
    let recorded = Recorded::new();
    let (client, switch) = acting_with(ArrKind::Radarr, recorded.clone(), overlap, attach);
    switch.set_actions([EDIT, IMPORT_EDIT]);
    recorded.answer(
        Method::Get,
        "/rootfolder",
        200,
        r#"[{"path":"/new","accessible":true},{"path":"/old","accessible":true}]"#,
    );
    recorded.answer(
        Method::Get,
        "/qualityprofile",
        200,
        r#"[{"id":5,"name":"Large"}]"#,
    );
    recorded.answer(Method::Get, "/tag", 200, r#"[{"id":6,"label":"wide"}]"#);
    recorded.answer(Method::Get, MOVIE, 200, &movie().to_string());
    recorded.answer(Method::Put, MOVIE, 202, "{}");
    (Radarr::new(client), switch, recorded)
}

fn puts(recorded: &Recorded) -> Vec<(String, Value)> {
    recorded
        .sent
        .lock()
        .unwrap()
        .iter()
        .filter(|r| r.method == Method::Put)
        .map(|r| {
            let Body::Json(body) = &r.body else {
                panic!("expected a movie record")
            };
            (r.url.clone(), serde_json::from_str(body).unwrap())
        })
        .collect()
}

#[tokio::test]
async fn each_import_grant_must_belong_to_the_selected_manager() {
    let (engine, selected, out) = manager_with(None, |out, _, recorded| {
        let mut allow = out.allowlist().clone();
        allow
            .allow_integration("radarr", "http://192.0.2.40:7979", calls(ArrKind::Radarr))
            .unwrap();
        let other = allow
            .check(Method::Get, "http://192.0.2.40:7979/api/v3/movie/7")
            .unwrap()
            .1
            .access
            .clone();
        other.set_actions([EDIT, IMPORT_EDIT]);
        Outbound::with_transport(allow, recorded)
    });
    selected.set_actions([EDIT]);
    let result = engine
        .edit_import(&before(), &ImportEdit::Monitor, &Current(true))
        .await;
    assert!(
        puts(&out).is_empty(),
        "the selected manager lacks import-edit"
    );
    assert!(result.unwrap_err().act_settled_no());
    assert!(
        out.calls_sent().is_empty(),
        "no preflight without both grants"
    );

    selected.set_actions([EDIT, IMPORT_EDIT]);
    let result = engine
        .edit_import(&before(), &ImportEdit::Monitor, &Revoke(selected.clone()))
        .await;
    assert!(
        puts(&out).is_empty(),
        "the selected manager lost import-edit during the check"
    );
    assert!(result.unwrap_err().act_settled_no());

    selected.set_actions([EDIT, IMPORT_EDIT]);
    engine
        .edit_import(&before(), &ImportEdit::Monitor, &Current(true))
        .await
        .unwrap();
    assert_eq!(puts(&out).len(), 1);
}

#[tokio::test]
async fn import_changes_need_both_permissions_and_current_authority() {
    let (engine, switch, out) = manager();
    let change = ImportEdit::Monitor;
    for actions in [vec![], vec![EDIT], vec![IMPORT_EDIT]] {
        switch.set_actions(actions);
        assert!(
            engine
                .edit_import(&before(), &change, &Current(true))
                .await
                .unwrap_err()
                .act_settled_no()
        );
    }
    switch.set(Access::Act);
    assert!(
        engine
            .edit_import(&before(), &change, &Current(true))
            .await
            .is_err()
    );
    assert!(out.sent.lock().unwrap().is_empty());
    switch.set_actions([EDIT, IMPORT_EDIT]);
    assert!(
        engine
            .edit_import(&before(), &change, &Current(false))
            .await
            .unwrap_err()
            .act_settled_no()
    );
    assert!(
        engine
            .edit_import(&before(), &change, &Revoke(switch.clone()))
            .await
            .unwrap_err()
            .act_settled_no()
    );
    assert!(puts(&out).is_empty());
    assert!(switch.allows(EDIT));
}

#[tokio::test]
async fn one_change_preserves_the_record_and_needs_a_separate_read() {
    let mut monitored = movie();
    monitored["monitored"] = json!(true);
    let mut tagged = movie();
    tagged["tags"] = json!([4, 3, 6]);
    let mut moved = movie();
    moved["rootFolderPath"] = json!("/new");
    moved["path"] = json!("/new/Example (2004)");
    let mut upgraded = moved.clone();
    upgraded["qualityProfileId"] = json!(5);
    let mut profile = movie();
    profile["qualityProfileId"] = json!(5);
    for (edit, expected, moving) in [
        (ImportEdit::Monitor, monitored, false),
        (ImportEdit::AddTags(vec![(6, "wide".into())]), tagged, false),
        (
            ImportEdit::Folder {
                root: "/new".into(),
                profile: None,
            },
            moved,
            true,
        ),
        (move_to("/new"), upgraded, true),
        (move_to("/old"), profile, false),
    ] {
        let (engine, _, out) = manager();
        assert_eq!(
            engine
                .edit_import(&before(), &edit, &Current(true))
                .await
                .unwrap(),
            ManagerActed::Done { command: None }
        );
        let mut answer = expected.clone();
        assert_eq!(
            puts(&out),
            [(format!("{BASE_RADARR}{MOVIE}?moveFiles={moving}"), expected)]
        );
        assert!(
            !engine
                .import_edit_confirmed(&before(), &edit)
                .await
                .unwrap()
        );
        if moving {
            out.answer_once(Method::Get, MOVIE, 200, &answer.to_string(), &[]);
            assert!(
                !engine
                    .import_edit_confirmed(&before(), &edit)
                    .await
                    .unwrap()
            );
            answer["movieFile"]["path"] = json!("/new/Example (2004)/test.mkv");
        }
        answer["tags"].as_array_mut().unwrap().reverse();
        out.answer_once(Method::Get, MOVIE, 200, &answer.to_string(), &[]);
        assert!(
            engine
                .import_edit_confirmed(&before(), &edit)
                .await
                .unwrap()
        );
        for (field, wrong) in [
            ("movieFileId", json!(3)),
            ("tmdbId", json!(9)),
            ("id", json!(0)),
            ("tags", json!([4, 4])),
            ("path", json!("/other")),
            ("qualityProfileId", json!(100)),
        ] {
            let mut changed = answer.clone();
            changed[field] = wrong;
            out.answer_once(Method::Get, MOVIE, 200, &changed.to_string(), &[]);
            assert!(
                !engine
                    .import_edit_confirmed(&before(), &edit)
                    .await
                    .unwrap(),
                "{field}"
            );
        }
        assert_eq!(puts(&out).len(), 1);
    }
}

#[tokio::test]
async fn stale_movie_unsafe_move_or_unrecognized_labels_never_send() {
    let (engine, _, out) = manager();
    let mut another = before();
    another.integration = "another".into();
    assert!(
        engine
            .edit_import(&another, &ImportEdit::Monitor, &Current(true))
            .await
            .is_err()
    );
    assert!(out.sent.lock().unwrap().is_empty());
    for path in [
        "/old/../else",
        "/old",
        "/old/a/b",
        "/old//b",
        "/old/a\\b",
        "/other/file",
        "relative",
    ] {
        let mut stale = before();
        stale.path = path.into();
        assert!(
            engine
                .edit_import(&stale, &move_to("/new"), &Current(true))
                .await
                .is_err()
        );
    }
    for change in [
        move_to("/unknown"),
        move_to("/old/Example (2004)"),
        move_to("/new/../new"),
        ImportEdit::Folder {
            root: "/new".into(),
            profile: Some((5, "Other".into())),
        },
        ImportEdit::AddTags(vec![(6, "different".into())]),
        ImportEdit::AddTags(vec![(6, "wide".into()); 2]),
        ImportEdit::AddTags(vec![(3, "current".into())]),
    ] {
        assert!(
            engine
                .edit_import(&before(), &change, &Current(true))
                .await
                .is_err()
        );
    }
    for (field, wrong) in [
        ("id", json!(8)),
        ("tmdbId", json!(31)),
        ("movieFileId", json!(0)),
        ("hasFile", json!(false)),
        ("movieFile", json!({"id":98,"movieId":8})),
        ("monitored", json!(true)),
        ("path", json!("/old/Other")),
        ("qualityProfileId", json!(8)),
        ("tags", json!([3, 3])),
    ] {
        let mut row = movie();
        row[field] = wrong;
        out.answer_once(Method::Get, MOVIE, 200, &row.to_string(), &[]);
        assert!(
            engine
                .edit_import(&before(), &ImportEdit::Monitor, &Current(true))
                .await
                .unwrap_err()
                .act_settled_no(),
            "{field}"
        );
    }
    for path in [
        r#"[{"path":"/new","accessible":false}]"#,
        r#"[{"path":"/new","accessible":false,"accessible":true}]"#,
        r#"[{"path":"/new","accessible":true},{"path":"/new","accessible":true}]"#,
    ] {
        out.answer_once(Method::Get, "/rootfolder", 200, path, &[]);
        assert!(
            engine
                .edit_import(&before(), &move_to("/new"), &Current(true))
                .await
                .is_err()
        );
    }
    for key in ["id", "ID"] {
        let duplicate = format!(r#"{{"{key}":9,{}"#, &movie().to_string()[1..]);
        out.answer_once(Method::Get, MOVIE, 200, &duplicate, &[]);
        assert!(
            engine
                .edit_import(&before(), &ImportEdit::Monitor, &Current(true))
                .await
                .is_err()
        );
    }
    assert!(puts(&out).is_empty());
}

#[tokio::test]
async fn after_a_lost_answer_check_monitoring_without_a_second_edit() {
    let (engine, _, out) = manager();
    out.fail_once(Method::Put, MOVIE, "interrupted");
    let change = ImportEdit::Monitor;
    assert!(
        engine
            .edit_import(&before(), &change, &Current(true))
            .await
            .is_err()
    );
    let mut row = movie();
    row["monitored"] = json!(true);
    out.answer_once(Method::Get, MOVIE, 200, &row.to_string(), &[]);
    assert!(
        engine
            .import_edit_confirmed(&before(), &change)
            .await
            .unwrap()
    );
    assert_eq!(puts(&out).len(), 1);
}

#[tokio::test]
async fn duplicate_file_ids_and_stale_file_paths_are_never_evidence() {
    let (engine, _, out) = manager();
    let change = ImportEdit::Monitor;
    for (from, to) in [
        (r#""id":98"#, r#""id":3,"id":98"#),
        (r#""movieId":7"#, r#""movieID":9,"movieId":7"#),
        ("/old/Example (2004)/test.mkv", "/other/test.mkv"),
        (
            r#""relativePath":"test.mkv""#,
            r#""relativePath":"../test.mkv""#,
        ),
        ("test.mkv", "different.mkv"),
    ] {
        let raw = movie().to_string().replace(from, to);
        assert_ne!(raw, movie().to_string());
        out.answer_once(Method::Get, MOVIE, 200, &raw, &[]);
        assert!(
            engine
                .edit_import(&before(), &change, &Current(true))
                .await
                .unwrap_err()
                .act_settled_no()
        );
        let claimed = raw.replace(r#""monitored":false"#, r#""monitored":true"#);
        out.answer_once(Method::Get, MOVIE, 200, &claimed, &[]);
        assert!(
            !engine
                .import_edit_confirmed(&before(), &change)
                .await
                .unwrap_or(false)
        );
    }
    assert!(puts(&out).is_empty());
}

#[tokio::test]
async fn another_integration_cannot_supply_edit_evidence() {
    for (path, change) in [
        ("/api/v3/tag", ImportEdit::AddTags(vec![(6, "wide".into())])),
        ("/api/v3/qualityprofile", move_to("/new")),
        ("/api/v3/rootfolder", move_to("/new")),
        (MOVIE, ImportEdit::Monitor),
    ] {
        let (engine, _, out) = manager_with(Some(path), |out, _, _| out);
        assert!(
            engine
                .edit_import(&before(), &change, &Current(true))
                .await
                .unwrap_err()
                .act_settled_no()
        );
        assert!(
            engine
                .import_edit_confirmed(&before(), &change)
                .await
                .is_err()
        );
        assert!(puts(&out).is_empty());
        assert!(out.urls_seen().iter().all(|url| !url.contains(path)));
    }
}

#[tokio::test]
async fn monitoring_can_be_restored_only_on_the_expected_empty_movie() {
    let (engine, _, out) = manager();
    let mut empty = before();
    empty.file_id = 0;
    empty.relative_path = None;
    let mut current = movie();
    current["hasFile"] = json!(false);
    current["movieFileId"] = json!(0);
    current["movieFile"] = Value::Null;
    out.answer_once(Method::Get, MOVIE, 200, &current.to_string(), &[]);
    let edit = ImportEdit::Monitor;
    engine
        .edit_import(&empty, &edit, &Current(true))
        .await
        .unwrap();
    current["monitored"] = json!(true);
    out.answer_once(Method::Get, MOVIE, 200, &current.to_string(), &[]);
    assert!(engine.import_edit_confirmed(&empty, &edit).await.unwrap());
    assert!(!engine.import_edit_confirmed(&empty, &edit).await.unwrap());
    assert_eq!(puts(&out).len(), 1);
}

#[tokio::test]
async fn the_import_grant_must_survive_dispatch_admission() {
    use crate::core::outbound::DispatchAdmission;
    struct DuringPut(AccessSwitch, Arc<Recorded>);
    #[async_trait]
    impl DispatchAdmission for DuringPut {
        async fn acquire(&self) -> Option<Box<dyn Send>> {
            // The sole preflight read is complete when the edit arrives.
            if self.1.methods_seen() == [Method::Get] {
                self.0.set_actions([EDIT]);
            }
            Some(Box::new(()))
        }
    }
    let (engine, switch, out) = manager_with(None, |out, switch, recorded| {
        out.with_admission("radarr", Arc::new(DuringPut(switch, recorded)))
    });
    let result = engine
        .edit_import(&before(), &ImportEdit::Monitor, &Current(true))
        .await;
    assert!(switch.allows(EDIT));
    assert!(!switch.allows(IMPORT_EDIT));
    assert_eq!(out.methods_seen(), [Method::Get]);
    assert!(result.unwrap_err().act_settled_no());
}

fn tag_change(add: &[(i64, &str)], remove: &[(i64, &str)]) -> ImportEdit {
    let names = |tags: &[(i64, &str)]| tags.iter().map(|(n, s)| (*n, s.to_string())).collect();
    ImportEdit::ChangeTags {
        add: names(add),
        remove: names(remove),
    }
}

const LABELS: &str =
    r#"[{"id":3,"label":"extended"},{"id":4,"label":"personal"},{"id":6,"label":"preferred"}]"#;

#[tokio::test]
async fn mixed_tag_preview_preserves_other_tags_and_recovers_by_reading() {
    use crate::catalog::manager_rules::{
        Fact, Mode, MovieImport, Observed, Rules, Settings, TagRule,
    };
    let rules = Rules::new(Settings {
        release_tags: Mode::Shadow,
        tags: vec![
            TagRule {
                fact: Fact::Edition,
                value: "Extended".into(),
                tag: "extended".into(),
            },
            TagRule {
                fact: Fact::ReleaseGroup,
                value: "Ridge".into(),
                tag: "preferred".into(),
            },
        ],
        ..Settings::default()
    })
    .unwrap();
    let held = ["extended".into(), "personal".into()];
    let mut facts = MovieImport {
        tags: Some(&held),
        release_groups: Observed::known(&["Ridge"]),
        ..Default::default()
    };
    let incomplete = rules.evaluate(&facts).tags.unwrap();
    assert!(incomplete.remove.is_empty());
    assert_eq!(incomplete.unknown, ["extended"]);
    facts.editions = Observed::known(&["Standard"]);
    let selected = rules.evaluate(&facts).tags.unwrap();
    assert_eq!(selected.add, ["preferred"]);
    assert_eq!(selected.remove, ["extended"]);
    let edit = tag_change(&[(6, &selected.add[0])], &[(3, &selected.remove[0])]);
    let (engine, _, out) = manager();
    out.answer(Method::Get, "/tag", 200, LABELS);
    out.fail_once(Method::Put, MOVIE, "interrupted");
    assert!(
        engine
            .edit_import(&before(), &edit, &Current(true))
            .await
            .is_err()
    );
    let mut changed = movie();
    changed["tags"] = json!([4, 6]);
    assert_eq!(
        puts(&out),
        [(
            format!("{BASE_RADARR}{MOVIE}?moveFiles=false"),
            changed.clone()
        )]
    );
    assert!(
        !engine
            .import_edit_confirmed(&before(), &edit)
            .await
            .unwrap()
    );
    out.answer(Method::Get, MOVIE, 200, &changed.to_string());
    out.answer_once(
        Method::Get,
        "/tag",
        200,
        &LABELS.replace("extended", "reassigned"),
        &[],
    );
    assert!(
        !engine
            .import_edit_confirmed(&before(), &edit)
            .await
            .unwrap()
    );
    assert!(
        engine
            .import_edit_confirmed(&before(), &edit)
            .await
            .unwrap()
    );
    assert_eq!(puts(&out).len(), 1);
}

#[tokio::test]
async fn removals_need_current_membership_exact_labels_and_both_permissions() {
    let (engine, grant, out) = manager();
    out.answer(Method::Get, "/tag", 200, LABELS);
    let remove = tag_change(&[], &[(3, "extended")]);
    for permissions in [vec![EDIT], vec![IMPORT_EDIT]] {
        grant.set_actions(permissions);
        assert!(
            engine
                .edit_import(&before(), &remove, &Current(true))
                .await
                .is_err()
        );
    }
    assert!(out.calls_sent().is_empty());
    grant.set_actions([EDIT, IMPORT_EDIT]);
    let mut malformed = before();
    malformed.tags = vec![3, 3];
    assert!(
        engine
            .edit_import(&malformed, &remove, &Current(true))
            .await
            .is_err()
    );
    for label in ["../extended", "-extended", "extended|new", "external name"] {
        out.answer(Method::Get, "/tag", 200, &LABELS.replace("extended", label));
        assert!(
            engine
                .edit_import(&before(), &tag_change(&[], &[(3, label)]), &Current(true))
                .await
                .is_err()
        );
    }
    assert!(out.calls_sent().is_empty());
    out.answer(Method::Get, "/tag", 200, LABELS);
    for edit in [
        tag_change(&[], &[]),
        tag_change(&[], &[(6, "preferred")]),
        tag_change(&[], &[(3, "alias")]),
        tag_change(&[], &[(3, "extended"), (3, "extended")]),
        tag_change(&[(3, "extended")], &[(3, "extended")]),
        tag_change(&[(6, "preferred")], &[(4, "extended")]),
        tag_change(&[(4, "personal")], &[(3, "extended")]),
    ] {
        assert!(
            engine
                .edit_import(&before(), &edit, &Current(true))
                .await
                .is_err()
        );
    }
    for altered in [
        LABELS.replace("extended", "obsolete"),
        LABELS.replace("preferred", "Extended"),
    ] {
        out.answer_once(Method::Get, "/tag", 200, &altered, &[]);
        assert!(
            engine
                .edit_import(&before(), &remove, &Current(true))
                .await
                .is_err()
        );
    }
    let mut copy = movie();
    copy["tags"] = json!([4]);
    out.answer_once(Method::Get, MOVIE, 200, &copy.to_string(), &[]);
    assert!(
        engine
            .edit_import(&before(), &remove, &Current(true))
            .await
            .is_err()
    );
    assert!(
        engine
            .edit_import(&before(), &remove, &Current(false))
            .await
            .is_err()
    );
    assert!(puts(&out).is_empty());
    let mut last = before();
    last.tags = vec![3];
    copy["tags"] = json!([3]);
    out.answer(Method::Get, MOVIE, 200, &copy.to_string());
    engine
        .edit_import(&last, &remove, &Current(true))
        .await
        .unwrap();
    assert_eq!(puts(&out).len(), 1);
    assert_eq!(puts(&out)[0].1["tags"], json!([]));
}

#[tokio::test]
async fn manager_folders_require_a_real_directory_named_grant_and_readback() {
    let out = Recorded::new();
    let (client, switch) = acting(ArrKind::Radarr, out.clone());
    out.answer(
        Method::Get,
        "/system/status",
        200,
        r#"{"appName":"Radarr"}"#,
    );
    out.answer(Method::Get, "/rootfolder", 200, "[]");
    out.answer(Method::Get,"/filesystem",200,r#"{"directories":[{"path":"/media/Film & TV/"},{"path":"/media/../other/"},{"path":"/elsewhere/"},{"path":"/media/deeper/child/"}]}"#);
    out.answer(Method::Post, "/rootfolder", 201, "{}");
    let path = "/media/Film & TV";
    assert_eq!(client.folder_children("/media").await.unwrap(), [path]);
    for bad in [
        "",
        "/",
        "/media/.",
        "relative",
        "/media/../x",
        "/media/Missing",
        path,
    ] {
        assert!(client.save_manager_folder(bad, None).await.is_err());
    }
    let writes = || {
        out.sent
            .lock()
            .unwrap()
            .iter()
            .filter(|r| r.method == Method::Post)
            .count()
    };
    assert_eq!(writes(), 0);
    switch.set_actions([FOLDERS]);
    for response in [r#"{"appName":"Sonarr"}"#, "{}", r#"{"appName":"Other"}"#] {
        out.answer_once(Method::Get, "/system/status", 200, response, &[]);
        assert!(client.save_manager_folder(path, None).await.is_err());
        assert_eq!(writes(), 0);
    }
    assert!(
        client.save_manager_folder(path, None).await.is_err(),
        "an accepted post without readback is unconfirmed"
    );
    assert_eq!(writes(), 1);
    out.answer_once(Method::Get, "/rootfolder", 200, "[]", &[]);
    out.answer(
        Method::Get,
        "/rootfolder",
        200,
        r#"[{"path":"/media/Film & TV","accessible":true}]"#,
    );
    client.save_manager_folder(path, None).await.unwrap();
    assert!(client.save_manager_folder(path, None).await.is_err());
    assert_eq!(writes(), 2);
    let sent = out.sent.lock().unwrap();
    for r in sent.iter().filter(|r| r.method == Method::Post) {
        assert_eq!(r.url, format!("{BASE_RADARR}/api/v3/rootfolder"));
        let Body::Json(body) = &r.body else {
            panic!("root folder")
        };
        assert_eq!(
            serde_json::from_str::<Value>(body).unwrap(),
            json!({"path":path})
        );
    }
}

#[tokio::test]
async fn manager_folders_change_only_one_missing_movie_without_moving_files() {
    let out = Recorded::new();
    let (client, switch) = acting(ArrKind::Radarr, out.clone());
    out.answer(
        Method::Get,
        "/system/status",
        200,
        r#"{"appName":"Radarr"}"#,
    );
    out.answer(
        Method::Get,
        "/rootfolder",
        200,
        r#"[{"path":"/old","accessible":true},{"path":"/new","accessible":true}]"#,
    );
    out.answer(
        Method::Get,
        "/filesystem",
        200,
        r#"{"directories":[],"files":[]}"#,
    );
    out.answer(
        Method::Get,
        "/api/v3/movie",
        200,
        r#"[{"id":7,"tmdbId":22}]"#,
    );
    out.answer(Method::Get, MOVIE, 200, &movie().to_string());
    assert!(client.missing_movie(22).await.is_err());
    let mut row = movie();
    row["movieFile"] = Value::Null;
    row["movieFileId"] = json!(0);
    row["hasFile"] = json!(false);
    out.answer(Method::Get, MOVIE, 200, &row.to_string());
    let before = client.missing_movie(22).await.unwrap();
    out.answer(Method::Put, MOVIE, 202, "{}");
    for permission in [EDIT, FOLDERS] {
        switch.set_actions([permission]);
        assert!(
            client
                .save_manager_folder("/new", Some(&before))
                .await
                .is_err()
        );
    }
    switch.set_actions([FOLDERS, EDIT]);
    for listing in [
        r#"{"directories":[]}"#,
        r#"{"directories":[],"files":[{"path":"/new/Example (2004)"}]}"#,
        r#"{"directories":[{"path":"/NEW/Example (2004)/"}],"files":[]}"#,
        r#"{"directories":[{"path":"/elsewhere/unrelated/"}],"files":[]}"#,
    ] {
        out.answer_once(Method::Get, "/filesystem", 200, listing, &[]);
        assert!(
            client
                .save_manager_folder("/new", Some(&before))
                .await
                .is_err()
        );
        assert!(puts(&out).is_empty());
    }
    out.answer_once(Method::Get, MOVIE, 200, &movie().to_string(), &[]);
    assert!(
        client
            .save_manager_folder("/new", Some(&before))
            .await
            .is_err()
    );
    assert!(puts(&out).is_empty());
    out.answer_once(Method::Get, MOVIE, 200, &row.to_string(), &[]);
    row["rootFolderPath"] = json!("/new");
    row["path"] = json!("/new/Example (2004)");
    out.answer(Method::Get, MOVIE, 200, &row.to_string());
    client
        .save_manager_folder("/new", Some(&before))
        .await
        .unwrap();
    assert_eq!(
        puts(&out),
        [(format!("{BASE_RADARR}{MOVIE}?moveFiles=false"), row)]
    );
}
