//! The languages of a run's tracks, named by the owner's Whisper service before the run is handed
//! over (#753). The file, its sound and the database are real; the service answers by a list.
use super::*;
use async_trait::async_trait;
use singularr::subtitles::Subtitles;
use singularr::subtitles::video::Disk;
use singularr_core::flow::StepKind;
use singularr_core::flow::run::plan;
use singularr_sdk::whisper::{Whisper, WhisperError};

/// Says these languages, one a sample. After the last one it is gone.
#[derive(Default)]
struct Ears(std::sync::Mutex<(Vec<&'static str>, usize)>);

#[async_trait]
impl Whisper for Ears {
    async fn check(&self) -> Result<(), WhisperError> {
        Ok(())
    }

    async fn language(&self, speech: Vec<u8>) -> Result<String, WhisperError> {
        assert!(!speech.is_empty());
        let mut says = self.0.lock().unwrap();
        says.1 += 1;
        if says.0.is_empty() {
            return Err(WhisperError::Another);
        }
        match says.0.remove(0) {
            "" => Err(WhisperError::Decode),
            language => Ok(language.to_string()),
        }
    }

    async fn write(&self, _: Vec<u8>, _: &str, _: bool) -> Result<String, WhisperError> {
        panic!("nothing is written down")
    }
}

/// A picture and two tracks: the first and better one tagged English, the other with no tag.
fn two_tracks(path: &str) {
    let sound = |tone: u32| format!("sine=frequency={tone}:sample_rate=48000:duration=1");
    let made = std::process::Command::new(FFMPEG)
        .args(["-v", "error", "-nostdin", "-y"])
        .args([
            "-f",
            "lavfi",
            "-i",
            "testsrc2=size=320x240:rate=25:duration=1",
        ])
        .args(["-f", "lavfi", "-i", &sound(1000)])
        .args(["-f", "lavfi", "-i", &sound(500)])
        .args(["-map", "0:v", "-map", "1:a", "-map", "2:a", "-c:v", "ffv1"])
        .args(["-c:a", "flac", "-ac:a:0", "2", "-ac:a:1", "1"])
        .args(["-metadata:s:a:0", "language=eng", "-t", "1"])
        .arg(path)
        .status()
        .expect("ffmpeg runs");
    assert!(made.success(), "ffmpeg made the test file");
}

#[tokio::test]
async fn a_run_is_handed_over_with_what_is_said_in_its_tracks() {
    let Some(t) = TestDb::new("run_speech").await else {
        return;
    };
    let place = Place::new("run-speech");
    let controller = format!(
        "library_template = \"_library.json\"\n\n[[root]]\nid = \"plex\"\npath = \"{}\"\ncache = \"{}\"\n",
        place.queue(),
        place.at("media/transcode")
    );
    let extra = ("_controller.toml", controller.as_str());
    let (fake, st, _, mut deps) = applied(&t, &place, Some(extra), "convert-hevc", true).await;
    let source = place.source();
    two_tracks(&source);
    let size = std::fs::metadata(&source).unwrap().len();
    let folder = flows::read_folder(&place.at("flows"));
    let roots = &folder.controller.as_ref().unwrap().roots;
    let flow = &folder.flows[0].1;
    let print = runs::fingerprint(Path::new(&source), size).unwrap();
    let ears = Arc::new(Ears::default());
    let out = Outbound::with_transport(Allowlist::with_metadata_providers(), fake.clone());
    let mut engines = EngineSet::from_config(&st.config, &out);
    engines.subtitles = Some(Subtitles {
        provider: None,
        whisper: Some(ears.clone()),
        ai: None,
        videos: Arc::new(Disk::of(&st.config)),
    });
    deps.engines = Arc::new(engines);

    let mut prepared = plan(flow, &movie_facts(), &Default::default()).unwrap();
    prepared.runner = true;
    let audio = prepared
        .steps
        .iter()
        .position(|s| s.kind == StepKind::Audio)
        .unwrap();
    let cases: [(bool, &[&str], Value, usize); 5] = [
        // The track tagged as the original speaks German: the other one is asked too.
        (
            true,
            &["de", "de", "en", "en", "", "en"],
            json!({"1": "de", "2": "en"}),
            6,
        ),
        // The first one is the original: that settles it.
        (true, &["en", "en", "en"], json!({"1": "en"}), 3),
        // No two samples agree: the tag decides, and it says English.
        (true, &["de", "", "en"], json!({"1": "und"}), 3),
        // The service is gone: the run goes on without it.
        (true, &["de"], json!({}), 2),
        // The flow does not ask for it.
        (false, &["de"], Value::Null, 0),
    ];
    for (asr, says, heard, asked) in cases {
        prepared.steps[audio].settings =
            json!({"codec": "opus", "languages": "original", "asr": asr});
        *ears.0.lock().unwrap() = (says.to_vec(), 0);
        let ask = runs::Ask {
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
            source_size: size as i64,
            planned_print: Some(&print),
            root: &roots[0],
            title_id: None,
            season: None,
            episode: None,
            manager: None,
            original_language: Some("eng"),
            actor: ACTOR,
        };
        let runs::Started::Queued(queued) = runs::start(&t.pool, &st.journal, &ask).await.unwrap()
        else {
            panic!("{says:?}: no start");
        };
        assert!(
            runs::stage(&deps, &queued, roots).await.unwrap(),
            "{says:?}"
        );
        let run = Path::new(queued.run_folder.as_deref().unwrap()).join("run.json");
        let read = || -> Value { serde_json::from_slice(&std::fs::read(&run).unwrap()).unwrap() };
        assert_eq!(read()["heard"], heard, "{says:?}");
        assert_eq!(ears.0.lock().unwrap().1, asked, "{says:?}");
        // Staged again, as a retry is, it keeps what was heard, and asks again where nothing was.
        let state = "UPDATE processing_runs SET state=$2 WHERE id=$1";
        let set = |to: &'static str| sqlx::query(state).bind(&queued.id).bind(to);
        set("queued").execute(&t.pool).await.unwrap();
        assert!(
            runs::stage(&deps, &queued, roots).await.unwrap(),
            "{says:?}"
        );
        assert_eq!(read()["heard"], heard, "{says:?}");
        let again = usize::from(heard == json!({}));
        assert_eq!(ears.0.lock().unwrap().1, asked + again, "{says:?}");
        set("failed").execute(&t.pool).await.unwrap();
    }
    t.drop_db().await;
}
