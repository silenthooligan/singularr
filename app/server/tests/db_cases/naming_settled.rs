//! The naming conventions an import names by (#776). A kind the saved model holds is named so; a
//! kind it holds not is named as the side's manager names it, and saved so the first time, so
//! the name does not change when the manager is gone later; a manager that does not say how it
//! names files holds the import; with no manager the detailed preset names it and nothing is
//! saved. The stand-in Radarr answers `/config/naming` with formats no preset has.
use super::native_import::{
    FILM, Fx, deps_of, download, feature_download, file, film, fixture_with, grab, library, only,
    settle, video, wait_of,
};
use super::{Journal, Method, RADARR};
use singularr::import::ImportDeps;
use singularr::policy::conventions::{self, Side};
use singularr::policy::saved::{self, Change};
use singularr_core::convention;
use singularr_core::profile::{Colon, Convention, NameKind};

/// How the stand-in Radarr names files.
const NAMING: &str = r#"{"renameMovies":true,"replaceIllegalCharacters":true,
  "colonReplacementFormat":"smart",
  "standardMovieFormat":"{Movie Title} ({Release Year}) as-radarr {Quality Full}",
  "movieFolderFormat":"{Movie Title} [{Release Year}]","id":1}"#;
/// The same in Singularr's tokens.
const FOLDER: &str = "{Title} [{Year}]";
const NAMED: &str = "{Title} ({Year}) as-radarr {Quality}";

/// How a Radarr that removes colons names files.
const REMOVES: &str = r#"{"renameMovies":true,"replaceIllegalCharacters":true,
  "colonReplacementFormat":"delete",
  "standardMovieFormat":"{Movie Title} ({Release Year}) as-radarr {Quality Full}",
  "movieFolderFormat":"{Movie Title} [{Release Year}]","id":1}"#;

/// The fixture with a Radarr that is asked.
async fn with_radarr(name: &str) -> Option<Fx> {
    fixture_with(name, &[("RADARR_API_KEY", "fixture")]).await
}

fn says(fx: &Fx) {
    fx.recorded.answer(
        Method::Get,
        &format!("{RADARR}/api/v3/config/naming"),
        200,
        NAMING,
    );
}

/// The import pass with the managers a side's naming is taken from.
fn asking(fx: &Fx) -> ImportDeps {
    deps_of(&fx.st).with_media(fx.st.engines.clone())
}

/// How often Radarr was asked how it names files.
fn asked(fx: &Fx) -> usize {
    fx.recorded
        .urls_seen()
        .iter()
        .filter(|u| u.contains("/config/naming"))
        .count()
}

/// The saved conventions, by kind.
async fn held(fx: &Fx) -> Vec<Convention> {
    saved::latest(fx.pool())
        .await
        .unwrap()
        .map(|s| s.model.naming)
        .unwrap_or_default()
}

fn of(all: &[Convention], kind: NameKind) -> Option<&Convention> {
    all.iter().find(|c| c.kind == kind)
}

/// Where the only import's video goes.
async fn destination(fx: &Fx) -> String {
    let (row, files) = only(fx.pool()).await;
    file(&files, &format!("{FILM}.mkv"))
        .destination
        .clone()
        .unwrap_or_else(|| panic!("not named: {:?}", wait_of(&row)))
}

#[tokio::test]
async fn an_import_names_as_the_manager_does_and_saves_it_the_first_time() {
    let Some(fx) = with_radarr("naming_adopted").await else {
        return;
    };
    says(&fx);
    assert!(held(&fx).await.is_empty(), "nothing is saved at the start");
    feature_download(&fx, "films", "NAME1").await;
    settle(&asking(&fx)).await;
    let to = destination(&fx).await;
    assert!(
        to.contains("/Films/Fixture Film [1999]/Fixture Film (1999) as-radarr "),
        "{to}"
    );
    // The movie side is saved whole, as Radarr names it; the shows' side is not touched.
    let all = held(&fx).await;
    let kinds: Vec<NameKind> = all.iter().map(|c| c.kind).collect();
    assert_eq!(kinds, [NameKind::MovieFolder, NameKind::MovieFile]);
    for (kind, template) in [
        (NameKind::MovieFolder, FOLDER),
        (NameKind::MovieFile, NAMED),
    ] {
        let c = of(&all, kind).unwrap();
        assert_eq!(c.template, template);
        assert_eq!(c.preset.as_deref(), Some("from-radarr"));
        assert_eq!(c.rev, 0);
    }
    let last = saved::latest(fx.pool()).await.unwrap().unwrap();
    assert_eq!(
        (
            last.action.as_str(),
            last.subject.as_str(),
            last.saved_by.as_str()
        ),
        (conventions::ADOPTED, "naming:movies", "imports")
    );
    assert_eq!(asked(&fx), 1, "one ask names the side");

    // A second movie, with the manager still there: nothing is asked, nothing is saved again.
    let second = "Fixture.Film.1999.1080p.BluRay.x264-TWO";
    std::fs::create_dir_all(fx.movies.join("Films2")).unwrap();
    library(&fx, "films2", "movie", "Films2", true).await;
    video(&fx.downloads.join(second).join(format!("{second}.mkv")));
    let mut again = film("films2", "NAME2");
    again.release = second;
    grab(&fx, &again, "confirmed", true).await;
    download(&fx, "NAME2", &fx.content(second), 1.0).await;
    // The manager is gone: the pass has none to ask.
    settle(&deps_of(&fx.st)).await;
    // Each import of the library: where it stands, and the name its file has.
    let second: Vec<(String, Option<String>)> = sqlx::query_as(
        "SELECT concat_ws(' ', i.state, i.wait_class, i.wait_reason), f.destination
         FROM native_imports i LEFT JOIN native_import_files f ON f.import_id = i.id
         WHERE i.library_id = 'films2'",
    )
    .fetch_all(fx.pool())
    .await
    .unwrap();
    let to = second
        .iter()
        .find_map(|(_, to)| to.clone())
        .unwrap_or_else(|| panic!("the second import is not named: {second:?}"));
    assert!(
        to.contains("/Films2/Fixture Film [1999]/Fixture Film (1999) as-radarr "),
        "{to}"
    );
    assert_eq!(asked(&fx), 1);
    assert_eq!(
        saved::latest(fx.pool()).await.unwrap().unwrap().version,
        last.version,
        "a saved side is not saved again"
    );
    fx.db.drop_db().await;
}

/// A colon in a title is written as the side's manager writes it (#778). The conventions taken
/// from a Radarr that removes colons remove them, also where that joins what stood around the
/// colon, and such a name still reads back as its title.
#[tokio::test]
async fn a_colon_in_a_title_is_written_as_the_manager_writes_it() {
    let Some(fx) = with_radarr("naming_colon").await else {
        return;
    };
    fx.recorded.answer(
        Method::Get,
        &format!("{RADARR}/api/v3/config/naming"),
        200,
        REMOVES,
    );
    library(&fx, "films", "movie", "Films", true).await;
    video(&fx.downloads.join(FILM).join(format!("{FILM}.mkv")));
    let mut spaced = film("films", "COLON1");
    spaced.title = "Fixture: Film";
    grab(&fx, &spaced, "confirmed", true).await;
    download(&fx, "COLON1", &fx.content(FILM), 1.0).await;
    settle(&asking(&fx)).await;
    let to = destination(&fx).await;
    // Smart would write `Fixture - Film`.
    assert!(
        to.contains("/Films/Fixture Film [1999]/Fixture Film (1999) as-radarr "),
        "{to}"
    );
    let all = held(&fx).await;
    for kind in [NameKind::MovieFolder, NameKind::MovieFile] {
        let c = of(&all, kind).unwrap();
        assert_eq!(
            (c.colon, c.preset.as_deref()),
            (Colon::Delete, Some("from-radarr")),
            "{kind:?}"
        );
    }

    // A colon with no space after it: the rule joins what stood around it, as Radarr does, and
    // the name is taken as the title's all the same.
    let tight = "3.10.to.Fixture.2007.1080p.BluRay.x264-TWO";
    std::fs::create_dir_all(fx.movies.join("Films2")).unwrap();
    library(&fx, "films2", "movie", "Films2", true).await;
    video(&fx.downloads.join(tight).join(format!("{tight}.mkv")));
    // The second title's record, which the match reads before anything is named.
    fx.recorded.answer(
        Method::Get,
        "https://api.themoviedb.org/3/movie/4243?",
        200,
        r#"{"id":4243,"title":"3:10 to Fixture","release_date":"2007-09-07","runtime":null,
            "imdb_id":"tt0004243","original_language":"en"}"#,
    );
    let mut joined = film("films2", "COLON2");
    joined.tmdb = 4243;
    joined.title = "3:10 to Fixture";
    joined.year = 2007;
    joined.release = tight;
    grab(&fx, &joined, "confirmed", true).await;
    download(&fx, "COLON2", &fx.content(tight), 1.0).await;
    settle(&asking(&fx)).await;
    let second: Vec<(String, Option<String>)> = sqlx::query_as(
        "SELECT concat_ws(' ', i.state, i.wait_class, i.wait_reason), f.destination
         FROM native_imports i LEFT JOIN native_import_files f ON f.import_id = i.id
         WHERE i.library_id = 'films2'",
    )
    .fetch_all(fx.pool())
    .await
    .unwrap();
    let to = second
        .iter()
        .find_map(|(_, to)| to.clone())
        .unwrap_or_else(|| panic!("the second import is not named: {second:?}"));
    assert!(
        to.contains("/Films2/310 to Fixture [2007]/310 to Fixture (2007) as-radarr "),
        "{to}"
    );
    fx.db.drop_db().await;
}

#[tokio::test]
async fn a_manager_that_does_not_say_how_it_names_files_holds_the_import() {
    let Some(fx) = with_radarr("naming_waits").await else {
        return;
    };
    fx.recorded.fail(
        Method::Get,
        &format!("{RADARR}/api/v3/config/naming"),
        "timed out",
    );
    feature_download(&fx, "films", "WAIT1").await;
    let deps = asking(&fx);
    settle(&deps).await;
    let (row, files) = only(fx.pool()).await;
    assert_eq!(
        (row.wait_class.as_deref(), row.wait_reason.as_deref()),
        (Some("naming_unread"), Some("Radarr naming unavailable"))
    );
    // Nothing is named by another format meanwhile, and nothing is saved.
    assert!(files.iter().all(|f| f.destination.is_none()), "{files:?}");
    assert!(held(&fx).await.is_empty());
    // It mostly clears by itself: Activity shows it, no channel is told.
    assert!(!singularr::import::needs_owner("naming_unread"));
    assert!(!singularr::import::expected("naming_unread"));

    // The manager answers: the next look names the file as it does.
    says(&fx);
    sqlx::query("UPDATE native_imports SET next_look_at = NULL")
        .execute(fx.pool())
        .await
        .unwrap();
    settle(&deps).await;
    let to = destination(&fx).await;
    assert!(to.contains("/Films/Fixture Film [1999]/"), "{to}");
    assert_eq!(
        of(&held(&fx).await, NameKind::MovieFile).map(|c| c.template.as_str()),
        Some(NAMED)
    );
    fx.db.drop_db().await;
}

#[tokio::test]
async fn a_saved_convention_is_never_replaced_by_a_manager_s() {
    let Some(fx) = with_radarr("naming_kept").await else {
        return;
    };
    says(&fx);
    // The owner saved the movie folder; the movie file is not saved yet.
    let own = "{Title} kept by the owner";
    let in_force = fx.st.policy.current();
    saved::change(
        fx.pool(),
        &Journal::new(),
        Change {
            action: "naming_saved",
            subject: "naming:movieFolder",
            actor: "user:owner@example.com",
        },
        || saved::imported(&in_force.policy, &fx.st.config, None),
        |m| {
            m.naming = vec![Convention {
                kind: NameKind::MovieFolder,
                template: own.to_string(),
                preset: None,
                rev: 1,
                colon: Colon::Smart,
            }];
            Ok(())
        },
    )
    .await
    .unwrap();
    feature_download(&fx, "films", "KEPT1").await;
    settle(&asking(&fx)).await;
    let to = destination(&fx).await;
    assert!(
        to.contains("/Films/Fixture Film kept by the owner/Fixture Film (1999) as-radarr "),
        "{to}"
    );
    let all = held(&fx).await;
    let folder = of(&all, NameKind::MovieFolder).unwrap();
    assert_eq!(
        (
            folder.template.as_str(),
            folder.preset.as_deref(),
            folder.rev
        ),
        (own, None, 1)
    );
    assert_eq!(
        of(&all, NameKind::MovieFile).map(|c| c.template.as_str()),
        Some(NAMED)
    );
    fx.db.drop_db().await;
}

#[tokio::test]
async fn without_a_manager_the_detailed_preset_names_and_nothing_is_saved() {
    // Radarr is listed without a key: none is asked.
    let Some(fx) = fixture_with("naming_default", &[]).await else {
        return;
    };
    feature_download(&fx, "films", "DFLT1").await;
    settle(&asking(&fx)).await;
    let to = destination(&fx).await;
    assert!(
        to.contains("/Films/Fixture Film (1999) {tmdb-4242}/"),
        "{to}"
    );
    assert!(held(&fx).await.is_empty());
    assert_eq!(asked(&fx), 0);
    // A review of the side says the same and saves nothing.
    let now = conventions::look(fx.pool(), &fx.st.engines.arrs, Side::Movies)
        .await
        .unwrap();
    assert!(now.adopt.is_empty() && now.from.is_none());
    assert_eq!(now.conventions, convention::defaults());
    fx.db.drop_db().await;
}

#[tokio::test]
async fn a_review_of_the_side_says_what_would_be_saved_and_saves_nothing() {
    let Some(fx) = with_radarr("naming_review").await else {
        return;
    };
    says(&fx);
    let now = conventions::look(fx.pool(), &fx.st.engines.arrs, Side::Movies)
        .await
        .unwrap();
    assert_eq!(now.from.as_deref(), Some("radarr"));
    let adopt: Vec<(NameKind, &str)> = now
        .adopt
        .iter()
        .map(|c| (c.kind, c.template.as_str()))
        .collect();
    assert_eq!(
        adopt,
        [
            (NameKind::MovieFolder, FOLDER),
            (NameKind::MovieFile, NAMED)
        ]
    );
    // Every kind is answered: the shows' by the detailed preset, with no Sonarr to ask.
    assert_eq!(now.conventions.len(), NameKind::ALL.len());
    assert!(held(&fx).await.is_empty());
    // The shows' side has no manager: nothing to save.
    let shows = conventions::look(fx.pool(), &fx.st.engines.arrs, Side::Shows)
        .await
        .unwrap();
    assert!(shows.adopt.is_empty());
    fx.db.drop_db().await;
}
