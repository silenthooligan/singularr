//! What the provider is asked and how its answers are read, without a network or an account.
use serde_json::{Value, json};
use singularr_connector_subtitles::{Endpoint, OpenSubtitles, codes, language, search_path};
use singularr_sdk::async_trait;
use singularr_sdk::http::OutResponse;
use singularr_sdk::model::TitleKind;
use singularr_sdk::subtitles::{
    Allowance, OfferTitle, SubtitleError, SubtitleProvider, SubtitleQuery,
};
use std::sync::{Arc, Mutex};

#[derive(Default)]
struct Answers {
    /// Only a key: no account signs in.
    keyed: bool,
    list: Mutex<Vec<(u16, Value)>>,
    asked: Mutex<Vec<String>>,
}

impl Answers {
    fn of(list: Vec<(u16, Value)>) -> Arc<Answers> {
        Arc::new(Answers {
            list: Mutex::new(list),
            ..Answers::default()
        })
    }

    fn next(&self, asked: String) -> Result<OutResponse, SubtitleError> {
        self.asked.lock().unwrap().push(asked);
        let (status, body) = self.list.lock().unwrap().remove(0);
        Ok(OutResponse {
            status,
            headers: vec![],
            body: body.to_string().into_bytes(),
        })
    }

    fn asked(&self) -> Vec<String> {
        self.asked.lock().unwrap().clone()
    }
}

#[async_trait]
impl Endpoint for Answers {
    async fn renew(&self) {}
    fn signs_in(&self) -> bool {
        !self.keyed
    }
    async fn get(&self, path: &str, signed: bool) -> Result<OutResponse, SubtitleError> {
        self.next(format!("{}{path}", if signed { "signed " } else { "" }))
    }
    async fn download(&self, body: Value) -> Result<OutResponse, SubtitleError> {
        self.next(format!("download {body}"))
    }
    async fn file(&self, address: &str) -> Result<OutResponse, SubtitleError> {
        self.next(format!("file {address}"))
    }
}

fn movie() -> SubtitleQuery {
    SubtitleQuery {
        kind: TitleKind::Movie,
        tmdb: 603,
        imdb: None,
        episode: None,
        languages: vec!["pt".into(), "en".into()],
        forced: false,
        machine: false,
        hash: Some("8E245D9679D31E12".into()),
    }
}

fn entry(file: i64, change: Value) -> Value {
    let mut a = json!({
        "language":"en","release":"Film.1999.1080p.BluRay.x264-GRP","download_count":12,
        "hearing_impaired":false,"foreign_parts_only":false,"fps":23.976,"from_trusted":true,
        "ai_translated":false,"machine_translated":false,"moviehash_match":false,
        "upload_date":"2019-09-04T19:36:00Z",
        "feature_details":{"feature_type":"Movie","tmdb_id":603},
        "files":[{"file_id":file,"cd_number":1,"file_name":"film.srt"}]
    });
    for (key, value) in change.as_object().unwrap() {
        a[key] = value.clone();
    }
    json!({"id":"1","type":"subtitle","attributes":a})
}

#[test]
fn a_search_is_written_as_the_provider_wants_it() {
    assert_eq!(
        search_path(&movie(), 1),
        "/api/v1/subtitles?ai_translated=exclude&foreign_parts_only=exclude&languages=en,pt-br,pt-pt&moviehash=8e245d9679d31e12&tmdb_id=603&type=movie"
    );
    let episode = SubtitleQuery {
        kind: TitleKind::Show,
        tmdb: 1396,
        imdb: None,
        episode: Some((0, 3)),
        languages: vec!["pt-BR".into()],
        forced: true,
        machine: true,
        hash: None,
    };
    assert_eq!(
        search_path(&episode, 2),
        "/api/v1/subtitles?episode_number=3&foreign_parts_only=only&languages=pt-br&machine_translated=include&page=2&parent_tmdb_id=1396&season_number=0&type=episode"
    );
}

/// A show TMDB has no record of is asked for by its IMDb id; without one it is not asked for.
#[tokio::test]
async fn a_show_tmdb_lacks_goes_by_its_imdb_id() {
    let q = SubtitleQuery {
        kind: TitleKind::Show,
        tmdb: singularr_sdk::numbers::Source::Tvdb(345246).number(),
        imdb: Some(6763664),
        episode: Some((2, 1)),
        hash: None,
        ..movie()
    };
    let path = search_path(&q, 1);
    assert!(path.contains("parent_imdb_id=6763664"), "{path}");
    assert!(!path.contains("tmdb_id"), "{path}");
    for (imdb, title) in [(6763664, OfferTitle::Same), (9, OfferTitle::Other)] {
        let about = json!({"feature_details":
            {"parent_tmdb_id": 72844, "parent_imdb_id": imdb, "season_number": 2, "episode_number": 1}});
        let answers = Answers::of(vec![(
            200,
            json!({"total_pages": 1, "data": [entry(1, about)]}),
        )]);
        let found = OpenSubtitles(answers).search(&q).await.unwrap();
        assert_eq!(found[0].title, title, "{imdb}");
    }
    let unknown = SubtitleQuery { imdb: None, ..q };
    let none = OpenSubtitles(Answers::of(vec![])).search(&unknown).await;
    assert_eq!(none, Ok(vec![]));
}

#[test]
fn languages_go_to_the_provider_s_codes_and_back() {
    assert_eq!(codes("zh"), ["zh-cn", "zh-tw"]);
    assert_eq!(codes("pt-BR"), ["pt-br"]);
    for (code, tag) in [
        ("en", Some("en")),
        ("pt-BR", Some("pt-BR")),
        ("zh-cn", Some("zh-CN")),
        ("ze", None),
        ("", None),
        ("en-us-x", None),
        ("../en", None),
    ] {
        assert_eq!(language(code).as_deref(), tag, "{code}");
    }
}

#[tokio::test]
async fn offers_are_read_and_checked_against_the_title() {
    let answers = Answers::of(vec![
        (
            200,
            json!({"total_pages":2,"data":[
                entry(1, json!({"moviehash_match":true})),
                entry(2, json!({"feature_details":{"tmdb_id":604}})),
                entry(3, json!({"feature_details":{"tmdb_id":null}, "ai_translated":true, "fps":0.0})),
                {"id":"broken"},
                entry(4, json!({"files":[]})),
            ]}),
        ),
        (
            200,
            json!({"total_pages":2,"data":[
                entry(1, json!({})),
                entry(5, json!({"release":" ","hearing_impaired":true,"files":[
                    {"file_id":5,"file_name":"Film.CD1.srt"},{"file_id":6,"file_name":null}]})),
                entry(7, json!({"language":"ze"})),
            ]}),
        ),
    ]);
    let found = OpenSubtitles(answers.clone())
        .search(&movie())
        .await
        .unwrap();
    assert_eq!(answers.asked().len(), 2);
    assert_eq!(
        found.iter().map(|o| o.file).collect::<Vec<_>>(),
        [1, 2, 3, 5]
    );
    assert!(found[0].same_file && found[0].trusted && !found[0].machine);
    assert_eq!(
        found.iter().map(|o| o.title).collect::<Vec<_>>(),
        [
            OfferTitle::Same,
            OfferTitle::Other,
            OfferTitle::Unknown,
            OfferTitle::Same
        ]
    );
    assert!(found[2].machine && found[2].fps.is_none());
    assert_eq!(
        (found[3].parts, found[3].release.as_str()),
        (2, "Film.CD1.srt")
    );
    assert!(found[3].sdh);
}

#[tokio::test]
async fn an_episode_is_the_same_only_with_its_show_season_and_number() {
    let q = SubtitleQuery {
        kind: TitleKind::Show,
        tmdb: 1396,
        imdb: None,
        episode: Some((1, 2)),
        hash: None,
        ..movie()
    };
    let about = |f: Value| entry(1, json!({"feature_details": f}));
    for (feature, title) in [
        (
            json!({"tmdb_id":9,"parent_tmdb_id":1396,"season_number":1,"episode_number":2}),
            OfferTitle::Same,
        ),
        (
            json!({"parent_tmdb_id":1396,"season_number":1,"episode_number":3}),
            OfferTitle::Other,
        ),
        (
            json!({"parent_tmdb_id":1396,"season_number":1}),
            OfferTitle::Unknown,
        ),
        (Value::Null, OfferTitle::Unknown),
    ] {
        let answers = Answers::of(vec![(
            200,
            json!({"total_pages":1,"data":[about(feature.clone())]}),
        )]);
        let found = OpenSubtitles(answers).search(&q).await.unwrap();
        assert_eq!(found[0].title, title, "{feature}");
    }
}

#[tokio::test]
async fn an_answer_of_another_shape_is_an_error_and_an_empty_one_is_not() {
    let search = |body: Value| async move {
        OpenSubtitles(Answers::of(vec![(200, body)]))
            .search(&movie())
            .await
    };
    assert_eq!(search(json!({"total_pages":0,"data":[]})).await, Ok(vec![]));
    for body in [
        json!({"data":[{"id":1}]}),
        json!({"errors":["x"]}),
        json!([]),
    ] {
        assert!(matches!(search(body).await, Err(SubtitleError::Decode(_))));
    }
}

const LINK: &str = "https://www.opensubtitles.com/download/AB12/subfile/film.srt";

#[tokio::test]
async fn a_download_follows_only_the_provider_s_own_address() {
    let given = |link: &str| {
        json!({"link":link,"file_name":"film.srt","requests":3,"remaining":17,
               "message":"","reset_time":"","reset_time_utc":"2026-12-29T06:00:53.000Z"})
    };
    let answers = Answers::of(vec![(200, given(LINK)), (200, json!("text"))]);
    let got = OpenSubtitles(answers.clone()).download(42).await.unwrap();
    assert_eq!(got.allowance.remaining, 17);
    assert_eq!(
        got.allowance.resets_at.unwrap().to_rfc3339(),
        "2026-12-29T06:00:53+00:00"
    );
    assert_eq!(got.file.unwrap().name, "film.srt");
    assert_eq!(
        answers.asked(),
        [
            r#"download {"file_id":42}"#.to_string(),
            format!("file {LINK}")
        ]
    );
    for link in [
        "http://www.opensubtitles.com/download/AB12/subfile/film.srt",
        "https://www.opensubtitles.com.example/download/AB12/subfile/film.srt",
        "https://www.opensubtitles.com@example.com/download/AB12/subfile/film.srt",
        "https://www.opensubtitles.com:8443/download/AB12/subfile/film.srt",
        "https://www.opensubtitles.com/api/v1/download",
        "https://127.0.0.1/download/AB12/subfile/film.srt",
        "file:///etc/passwd",
        "",
    ] {
        let answers = Answers::of(vec![(200, given(link))]);
        let got = OpenSubtitles(answers.clone()).download(42).await.unwrap();
        // The download is spent all the same.
        assert_eq!(
            (got.allowance.remaining, got.file),
            (17, Err(SubtitleError::Elsewhere)),
            "{link}"
        );
        assert_eq!(answers.asked().len(), 1);
    }
}

#[tokio::test]
async fn a_used_up_day_says_when_it_ends() {
    let answers = Answers::of(vec![(
        406,
        json!({"requests":21,"remaining":-1,"message":"You have downloaded your allowed 20 subtitles",
               "reset_time_utc":"2026-12-29T06:00:53.000Z"}),
    )]);
    let spent = OpenSubtitles(answers).download(42).await.unwrap_err();
    let SubtitleError::Spent(Allowance {
        remaining: 0,
        resets_at: Some(at),
        ..
    }) = spent
    else {
        panic!("{spent:?}");
    };
    assert_eq!(at.to_rfc3339(), "2026-12-29T06:00:53+00:00");
}

#[tokio::test]
async fn the_allowance_is_the_account_s() {
    let read = |body: Value| async move {
        let answers = Answers::of(vec![(200, body)]);
        let got = OpenSubtitles(answers.clone()).allowance().await;
        assert_eq!(answers.asked(), ["signed /api/v1/infos/user"]);
        got
    };
    let of = |remaining| {
        Ok(Some(Allowance {
            remaining,
            allowed: Some(20),
            resets_at: None,
        }))
    };
    assert_eq!(
        read(json!({"data":{"allowed_downloads":20,"remaining_downloads":19,"downloads_count":1}}))
            .await,
        of(19)
    );
    assert_eq!(
        read(json!({"data":{"allowed_downloads":20,"downloads_count":25}})).await,
        of(0)
    );
    assert!(matches!(
        read(json!({"data":{}})).await,
        Err(SubtitleError::Decode(_))
    ));
}

#[tokio::test]
async fn a_key_without_an_account_is_only_seen_to_be_taken() {
    let answers = Arc::new(Answers {
        keyed: true,
        list: Mutex::new(vec![(200, json!({"data":{"output_formats":["srt"]}}))]),
        ..Answers::default()
    });
    assert_eq!(OpenSubtitles(answers.clone()).check().await, Ok(None));
    assert_eq!(answers.asked(), ["/api/v1/infos/formats"]);
}
