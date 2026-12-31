use super::*;
use crate::core::outbound::recorded::Recorded;
use crate::core::outbound::{Allowlist, Method};
use singularr_sdk::model::TitleKind;
use singularr_sdk::subtitles::{Downloaded, SubtitleQuery};

const LOGIN: &str = "api.opensubtitles.com/api/v1/login";
const USER: &str = "api.opensubtitles.com/api/v1/infos/user";
const DOWNLOAD: &str = "opensubtitles.com/api/v1/download";
const LINK: &str = "https://www.opensubtitles.com/download/AB12/subfile/film.srt";
const LEFT: &str = r#"{"data":{"allowed_downloads":20,"remaining_downloads":19}}"#;

fn at(recorded: &Arc<Recorded>, may_download: bool) -> Arc<dyn SubtitleProvider> {
    let account = SubtitleAccount {
        key: Some("the-key".into()),
        user: Some("the-user".into()),
        password: Some("the-password".into()),
    };
    with(&account, recorded, may_download)
}

fn with(
    account: &SubtitleAccount,
    recorded: &Arc<Recorded>,
    may_download: bool,
) -> Arc<dyn SubtitleProvider> {
    let mut allow = Allowlist::default();
    allow.allow_subtitles();
    if may_download {
        allow
            .switch(OPENSUBTITLES)
            .unwrap()
            .set_actions([DOWNLOAD_SUBTITLES]);
    }
    connect(account, Outbound::with_transport(allow, recorded.clone()))
}

fn token(name: &str, host: &str) -> String {
    json!({"token": name, "base_url": host, "status": 200}).to_string()
}

fn header<'a>(req: &'a OutRequest, name: &str) -> Option<&'a str> {
    let found = req.headers.iter().find(|(n, _)| n == name);
    found.map(|(_, v)| v.as_str())
}

#[tokio::test]
async fn the_key_and_the_account_go_only_where_they_belong() {
    let site = Recorded::new();
    site.answer(Method::Get, "/api/v1/subtitles?", 200, r#"{"data":[]}"#);
    site.answer(Method::Post, LOGIN, 200, &token("t1", OPENSUBTITLES_HOST));
    let link = json!({"link": LINK, "file_name": "film.srt", "remaining": 9}).to_string();
    site.answer(Method::Post, DOWNLOAD, 200, &link);
    site.answer(Method::Get, "www.opensubtitles.com/download/", 200, "text");
    let provider = at(&site, true);
    let query = SubtitleQuery {
        kind: TitleKind::Movie,
        tmdb: 603,
        imdb: None,
        episode: None,
        languages: vec!["en".into()],
        forced: false,
        machine: false,
        hash: None,
    };
    provider.search(&query).await.unwrap();
    let Downloaded { file, .. } = provider.download(42).await.unwrap();
    assert_eq!(file.unwrap().content, b"text");
    let sent = site.calls_sent();
    let seen: Vec<_> = sent
        .iter()
        .map(|r| {
            let of = |name| header(r, name).map(str::to_string);
            (of("Api-Key"), of("Authorization"))
        })
        .collect();
    let key = Some("the-key".to_string());
    assert_eq!(
        seen,
        [
            (key.clone(), None),
            (key.clone(), None),
            (key, Some("Bearer t1".to_string())),
            (None, None),
        ]
    );
    assert!(
        header(&sent[0], "User-Agent")
            .unwrap()
            .starts_with("Singularr v")
    );
}

#[tokio::test]
async fn nothing_is_downloaded_until_the_owner_allows_it() {
    let site = Recorded::new();
    site.answer(Method::Post, LOGIN, 200, &token("t1", OPENSUBTITLES_HOST));
    let refused = at(&site, false).download(42).await.unwrap_err();
    assert!(matches!(
        refused,
        SubtitleError::Outbound(OutboundError::NotAllowed { .. })
    ));
    assert!(
        site.calls_sent()
            .iter()
            .all(|r| !r.url.contains("/download"))
    );
}

#[tokio::test]
async fn a_refused_sign_in_is_not_repeated_until_the_owner_tests_it() {
    let site = Recorded::new();
    site.answer(Method::Post, LOGIN, 401, "");
    let provider = at(&site, true);
    for _ in 0..3 {
        let e = provider.allowance().await.unwrap_err();
        assert_eq!(e, SubtitleError::Refused(REFUSED_ACCOUNT.to_string()));
    }
    assert!(provider.download(1).await.is_err());
    assert_eq!(site.calls_sent().len(), 1);
    assert!(provider.check().await.is_err());
    assert_eq!(site.calls_sent().len(), 2);
    // Its words hold neither the user nor the password.
    let said = format!("{:?}", provider.allowance().await);
    assert!(!said.contains("the-user") && !said.contains("the-password"));
}

#[tokio::test]
async fn a_token_that_ran_out_is_renewed_once() {
    let site = Recorded::new();
    site.answer_once(
        Method::Post,
        LOGIN,
        200,
        &token("t1", OPENSUBTITLES_HOST),
        &[],
    );
    site.answer(Method::Post, LOGIN, 200, &token("t2", OPENSUBTITLES_HOST));
    site.answer_once(Method::Get, USER, 401, "", &[]);
    site.answer_once(Method::Get, USER, 200, LEFT, &[]);
    let provider = at(&site, true);
    assert_eq!(provider.allowance().await.unwrap().unwrap().remaining, 19);
    assert_eq!(site.calls_sent().len(), 4);
    // One the provider never takes ends after the second.
    site.answer(Method::Get, USER, 401, "");
    assert!(matches!(
        provider.allowance().await,
        Err(SubtitleError::Refused(_))
    ));
    assert_eq!(site.calls_sent().len(), 7);
}

/// Bazarr's way: the account signs in, and the program's key goes along.
#[tokio::test]
async fn an_account_signs_in_without_a_key_of_its_own() {
    let site = Recorded::new();
    site.answer(Method::Post, LOGIN, 200, &token("t1", OPENSUBTITLES_HOST));
    site.answer(Method::Get, USER, 200, LEFT);
    let account = SubtitleAccount {
        key: None,
        user: Some("the-user".into()),
        password: Some("the-password".into()),
    };
    assert_eq!(account.missing(), None);
    let left = with(&account, &site, false).check().await.unwrap().unwrap();
    assert_eq!((left.remaining, left.allowed), (19, Some(20)));
    let sent = site.calls_sent();
    assert_eq!(header(&sent[0], "Api-Key"), Some(account.key()));
    assert_eq!(header(&sent[1], "Authorization"), Some("Bearer t1"));
}

#[tokio::test]
async fn an_own_key_serves_without_an_account() {
    let site = Recorded::new();
    site.answer(Method::Get, "/api/v1/infos/formats", 200, r#"{"data":{}}"#);
    let link = json!({"link": LINK, "file_name": "film.srt", "remaining": 4}).to_string();
    site.answer(Method::Post, DOWNLOAD, 200, &link);
    site.answer(Method::Get, "www.opensubtitles.com/download/", 200, "text");
    let account = SubtitleAccount {
        key: Some("the-key".into()),
        ..SubtitleAccount::default()
    };
    assert_eq!(account.missing(), None);
    let provider = with(&account, &site, true);
    assert_eq!(provider.check().await, Ok(None));
    assert_eq!(provider.download(42).await.unwrap().allowance.remaining, 4);
    assert!(
        site.calls_sent()
            .iter()
            .all(|r| header(r, "Authorization").is_none() && !r.url.contains("/login"))
    );
}

#[test]
fn an_account_needs_its_user_and_its_password() {
    let of = |key: bool, user: bool, password: bool| {
        SubtitleAccount {
            key: key.then(|| "k".to_string()),
            user: user.then(|| "u".to_string()),
            password: password.then(|| "p".to_string()),
        }
        .missing()
    };
    let (user, password) = (
        Some("SINGULARR_OPENSUBTITLES_USER"),
        Some("SINGULARR_OPENSUBTITLES_PASSWORD"),
    );
    assert_eq!(of(false, false, false), user);
    assert_eq!(of(true, false, true), user);
    assert_eq!(of(false, true, false), password);
    assert_eq!(of(true, true, false), password);
}

#[tokio::test]
async fn a_sign_in_can_name_the_paid_host_and_no_other() {
    for (named, host) in [
        (OPENSUBTITLES_VIP_HOST, OPENSUBTITLES_VIP_HOST),
        ("example.com", OPENSUBTITLES_HOST),
    ] {
        let site = Recorded::new();
        site.answer(Method::Post, LOGIN, 200, &token("t1", named));
        site.answer(Method::Get, "/api/v1/infos/user", 200, LEFT);
        at(&site, true).allowance().await.unwrap();
        let last = site.calls_sent().last().unwrap().url.clone();
        assert_eq!(last, format!("https://{host}/api/v1/infos/user"));
    }
}

#[tokio::test]
async fn too_many_requests_end_the_call_with_the_pause_asked_for() {
    let site = Recorded::new();
    site.answer(Method::Post, LOGIN, 200, &token("t1", OPENSUBTITLES_HOST));
    site.answer_with(Method::Post, DOWNLOAD, 429, "", &[("retry-after", "7")]);
    let provider = at(&site, true);
    assert_eq!(
        provider.download(42).await.unwrap_err(),
        SubtitleError::Pause(Some(7))
    );
    // Asked once: the pass decides when it is asked again.
    assert_eq!(site.calls_sent().len(), 2);
}

#[tokio::test]
async fn a_file_that_is_gone_or_too_large_is_an_error_without_its_address() {
    for (status, body) in [(410, String::new()), (200, "x".repeat(SUBTITLE_MAX + 1))] {
        let site = Recorded::new();
        site.answer(Method::Post, LOGIN, 200, &token("t1", OPENSUBTITLES_HOST));
        let link = json!({"link": LINK, "file_name": "film.srt", "remaining": 9}).to_string();
        site.answer(Method::Post, DOWNLOAD, 200, &link);
        site.answer(
            Method::Get,
            "www.opensubtitles.com/download/",
            status,
            &body,
        );
        let got = at(&site, true).download(42).await.unwrap();
        assert_eq!(got.allowance.remaining, 9);
        let said = got.file.unwrap_err().to_string();
        assert!(!said.contains("AB12"), "{said}");
    }
}
