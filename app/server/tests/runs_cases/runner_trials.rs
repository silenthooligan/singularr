//! A trial of a flow the step runner makes (#750): planned, started, staged, read back, verified
//! and compared like one of Tdarr's own plugins, by the node's own verdicts. The codecs and the
//! database are real; only the node's work is simulated.
use super::*;
use singularr::processing::handback;
use singularr_core::flow::run::plan;

const FLOW_KEY: &str = "convert-hevc";

/// What the node leaves in a run folder: every step's record, and the joined output the result
/// names, with these bytes.
fn worked(folder: &str, bytes: &[u8]) -> PathBuf {
    let text = std::fs::read(Path::new(folder).join("run.json")).unwrap();
    let run: Value = serde_json::from_slice(&text).unwrap();
    assert_eq!(run["trial"], true, "{run}");
    assert_eq!(run["output"], json!({"to": "trial"}));
    assert!(run["manager"].is_null());
    for (i, step) in run["steps"].as_array().unwrap().iter().enumerate() {
        evidence(folder, i, step["kind"].as_str().unwrap(), true);
    }
    let output = Path::new(folder).join("work/Film (2001).mkv");
    std::fs::create_dir_all(output.parent().unwrap()).unwrap();
    std::fs::write(&output, bytes).unwrap();
    std::fs::write(
        Path::new(folder).join("result.json"),
        json!({"ok": true, "not_needed": false, "reason": null,
               "output": {"path": output, "size": bytes.len(), "streams": []},
               "toolkit": "singularr-runner 1.0.0", "node": "Tdarr-Node-5090",
               "ended": "2026-11-28T12:05:00Z"})
        .to_string(),
    )
    .unwrap();
    output
}

#[tokio::test]
async fn a_trial_of_the_step_runner_is_verified_compared_and_kept() {
    let Some(t) = TestDb::new("runner_trial").await else {
        return;
    };
    let place = Place::new("runner-trial");
    let controller = format!(
        "library_template = \"_library.json\"\n\n[[root]]\nid = \"plex\"\npath = \"{}\"\ncache = \"{}\"\n",
        place.queue(),
        place.at("media/transcode")
    );
    let extra = ("_controller.toml", controller.as_str());
    let (fake, st, app, deps) = applied(&t, &place, Some(extra), FLOW_KEY, true).await;
    let source = place.source();
    let original = std::fs::read(&source).unwrap();
    let folder = flows::read_folder(&place.at("flows"));
    let roots = &folder.controller.as_ref().unwrap().roots;
    let flow = &folder.flows[0].1;
    assert!(!flow.native());

    // The owner is offered a trial, and it starts.
    let ask = json!({"title": "movie-603", "file": NAME, "flow": FLOW_KEY, "service": "tdarr"});
    let (_, view) = call(&app, "POST", "/api/v1/processing/plans", Some(ask.clone())).await;
    assert_eq!(view["plan"]["runner"], true, "{view}");
    assert_eq!(view["canTrial"], true, "{view}");
    let mut body = ask;
    body["trial"] = json!(true);
    let (status, started) = call(&app, "POST", "/api/v1/processing/runs", Some(body)).await;
    assert_eq!(status, StatusCode::CREATED, "{started}");
    let first = started["run"]["id"].as_str().unwrap().to_string();

    // The later ones start below the API, which holds a source for one open run.
    let mut prepared = plan(flow, &movie_facts(), &Default::default()).unwrap();
    prepared.runner = true;
    let print = runs::fingerprint(Path::new(&source), original.len() as u64).unwrap();
    let again = runs::Ask {
        service: "tdarr",
        flow_key: &flow.key,
        flow_name: &flow.name,
        flow_version: 1,
        steps_hash: &flow.steps_hash(),
        class: runs::HAND,
        trial: Some(&singularr::catalog::store::TrialSource {
            library: "movies".into(),
            engine: "radarr".into(),
            engine_title: MOVIE,
            edition: String::new(),
            season: None,
            episodes: vec![],
        }),
        plan: &prepared,
        chosen: &json!({}),
        source_path: &source,
        source_size: original.len() as i64,
        planned_print: Some(&print),
        root: &roots[0],
        title_id: None,
        season: None,
        episode: None,
        manager: None,
        original_language: None,
        actor: ACTOR,
    };
    let tdarr = st.engines.processor("tdarr").unwrap();
    for case in ["kept", "swapped", "folder", "source"] {
        let id = if case == "kept" {
            first.clone()
        } else {
            let runs::Started::Queued(queued) =
                runs::start(&t.pool, &st.journal, &again).await.unwrap()
            else {
                panic!("{case}: no start");
            };
            queued.id.clone()
        };
        let queued = store::one(&t.pool, &id).await.unwrap().unwrap();
        assert!(queued.trial);
        assert!(runs::stage(&deps, &queued, roots).await.unwrap(), "{case}");
        let folder = queued.run_folder.as_deref().unwrap();
        let output = worked(folder, &original);
        match case {
            // The folder of the output is a link to another one.
            "folder" => {
                let work = output.parent().unwrap();
                let away = place.top.join("elsewhere");
                std::fs::rename(work, &away).unwrap();
                std::os::unix::fs::symlink(&away, work).unwrap();
            }
            // The output is the library's own file under a second name.
            "source" => {
                std::fs::remove_file(&output).unwrap();
                std::fs::hard_link(&source, &output).unwrap();
            }
            _ => {}
        }
        fake.record(
            queued.queue_path.as_deref().unwrap(),
            queued.library.as_deref().unwrap(),
            "Not required",
            None,
        );
        let waiting = store::move_run(
            &mut t.pool.acquire().await.unwrap(),
            &id,
            &["staged"],
            "waiting",
            None,
        )
        .await
        .unwrap()
        .unwrap();
        runs::follow(&deps, tdarr, &waiting, &[]).await.unwrap();
        let read = store::one(&t.pool, &id).await.unwrap().unwrap();
        if matches!(case, "folder" | "source") {
            assert_eq!(read.state, "failed", "{case}: {:?}", read.detail);
            assert_eq!(
                read.detail.as_deref(),
                Some("Cannot identify the trial output")
            );
            continue;
        }
        assert_eq!(read.state, "verifying", "{case}: {:?}", read.detail);
        if case == "swapped" {
            let other = output.with_extension("other");
            std::fs::write(&other, &original).unwrap();
            std::fs::rename(&other, &output).unwrap();
            handback::pass(&deps_of(&st, &place), "tdarr")
                .await
                .unwrap();
            let after = store::one(&t.pool, &id).await.unwrap().unwrap();
            assert_eq!(after.state, "failed");
            let why = after.detail.unwrap();
            assert!(why.contains("changed after encoding"), "{why}");
            // Without its files it cannot be verified again.
            let url = format!("/api/v1/processing/runs/{id}/remove-files");
            let (status, given) = call(&app, "POST", &url, None).await;
            assert_eq!(status, StatusCode::OK, "{given}");
            assert!(!Path::new(folder).exists());
            assert!(runs::retry(&deps, None, &id, ACTOR).await.is_err());
            continue;
        }

        // The node's own verdict counts: a verification that did not pass there fails the trial.
        let verify = "UPDATE processing_run_steps SET evidence = jsonb_set(evidence, '{ok}', $2)
                      WHERE run = $1 AND kind = 'verify'";
        for (ok, state) in [(false, "failed"), (true, "checked")] {
            sqlx::query(verify)
                .bind(&id)
                .bind(json!(ok))
                .execute(&t.pool)
                .await
                .unwrap();
            let deps = deps_of(&st, &place);
            if ok {
                runs::retry(&deps, None, &id, ACTOR).await.unwrap();
            }
            handback::pass(&deps, "tdarr").await.unwrap();
            let after = store::one(&t.pool, &id).await.unwrap().unwrap();
            assert_eq!(after.state, state, "{:?}", after.detail);
        }
        let url = format!("/api/v1/processing/runs/{id}");
        let (status, detail) = call(&app, "GET", &url, None).await;
        assert_eq!(status, StatusCode::OK, "{detail}");
        let comparison = &detail["controller"]["comparison"];
        assert_eq!(comparison["verified"], true, "{detail}");
        for file in ["source", "output"] {
            assert_eq!(comparison[file]["bytes"], original.len(), "{detail}");
            assert_eq!(comparison[file]["streams"].as_array().unwrap().len(), 2);
        }
        let papers = store::papers(&t.pool, &id).await.unwrap().unwrap();
        assert!(papers.handback.unwrap()["import"].is_null());
        assert_eq!(std::fs::read(&output).unwrap(), original);

        // Its files stay until the owner removes them; what was measured stays after.
        let later = chrono::Utc::now() + chrono::Duration::days(400);
        let swept = store::controller_leftovers(&t.pool, later, later, 50)
            .await
            .unwrap();
        assert!(swept.iter().all(|r| r.id != id));
        assert_eq!(detail["controller"]["canRemoveFiles"], true, "{detail}");
        assert_eq!(store::kept_outputs(&t.pool).await.unwrap().0, 1);
        let remove = format!("{url}/remove-files");
        let (status, given) = call(&app, "POST", &remove, None).await;
        assert_eq!(status, StatusCode::OK, "{given}");
        assert!(!Path::new(folder).exists());
        assert_eq!(store::kept_outputs(&t.pool).await.unwrap().0, 0);
        let (_, after) = call(&app, "GET", &url, None).await;
        assert_eq!(after["controller"]["run"]["folderRemoved"], true, "{after}");
        assert_eq!(after["controller"]["canRemoveFiles"], false);
        for part in ["source", "current", "output", "verified"] {
            assert_eq!(after["controller"]["comparison"][part], comparison[part]);
        }
        let (status, _) = call(&app, "POST", &remove, None).await;
        assert_eq!(status, StatusCode::CONFLICT);
    }
    // Nothing of a trial was asked of the manager, and the library's file is what it was.
    assert!(fake.arr.commands.lock().unwrap().is_empty());
    assert_eq!(std::fs::read(&source).unwrap(), original);
    t.drop_db().await;
}
