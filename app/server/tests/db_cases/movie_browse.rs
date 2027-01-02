//! The indexed route reads only its projection. Fixtures deliberately have no catalog backing.
use super::{Journal, Recorded, StatusCode, TestDb, call, get_ok, routes, state_on, table_rows};
use serde_json::{Value, json};

const BROWSE: &str = "/api/v1/library/movies/browse";

#[tokio::test]
async fn movie_browse_pages_filters_counts_and_selection() {
    let Some(db) = TestDb::new("movie_browse_queries").await else {
        return;
    };
    let pool = &db.pool;
    let app = routes::router(state_on(pool, Journal::new(), &[], Recorded::new()));
    assert_eq!(get_ok(&app, BROWSE).await["ready"], false);
    sqlx::query("INSERT INTO libraries(id,name) VALUES ('archive','Film Archive')")
        .execute(pool)
        .await
        .unwrap();
    for (id, sort, item, facets, text) in [
        (
            1,
            Some(1u8),
            json!({"title":"The Echo","id":"movie-1","monitored":true,"state":"available","files":1,"size":10,"nativeLibraries":["archive"],"library":"Road","editions":["Theatrical"],"cutoffMet":false,"added":chrono::Utc::now(),"ratingSources":[{"source":"imdb","scale":10,"score":8.1}]}),
            json!({"library":["archive"],"genre":["Drama"],"video":["HEVC"],"imdb":["8.1"]}),
            "the echo drama hevc x265",
        ),
        (
            2,
            Some(1u8),
            json!({"title":"An Echo","id":"movie-1","state":"missing","files":0,"size":0,"nativeLibraries":[],"library":"Film Archive","editions":[],"monitored":false,"added":"2000-01-01T00:00:00Z"}),
            json!({"library":["Film Archive"],"genre":["Drama","Comedy"]}),
            "an echo drama comedy",
        ),
        (
            3,
            Some(2u8),
            json!({"title":"Adventure","id":null,"state":"inPlex","files":null,"nativeLibraries":["road"],"library":"Film Archive","editions":[],"added":"2000-01-01T00:00:00.500Z"}),
            json!({"library":["road"],"genre":["Action"]}),
            "adventure action",
        ),
        (
            4,
            None,
            json!({"title":"!!!","id":"movie-4","state":"available","files":2,"size":42,"nativeLibraries":["archive","road"],"editions":["Cut","Final"],"ratingSources":[{"source":"rtCritics","scale":100,"score":86}]}),
            json!({"library":["archive","road"],"genre":["Comedy"],"video":["HEVC","H.264"],"rt":["86"],"_terms":["dv"]}),
            "!!! hevc h.264 x264 dv",
        ),
    ] {
        // A shared prefix must never hide the remaining key or the provider tie-break.
        let key = sort.map(|suffix| {
            let mut key = vec![23u8; 256];
            key.push(suffix);
            key
        });
        sqlx::query("INSERT INTO movie_browse_titles(title_id,sort_title,sort_key,item,facets,search_text) VALUES($1,$2,$3,$4,$5,$6)")
            .bind(i64::from(id)).bind(if id==1 { "b" } else { "a" }).bind(key)
            .bind(item).bind(facets).bind(text).execute(pool).await.unwrap();
    }
    sqlx::query("UPDATE movie_browse_state SET ready=true,generation=1")
        .execute(pool)
        .await
        .unwrap();
    let query = |s: &str| format!("{BROWSE}?{s}");
    let rows = |v: &Value| -> Vec<String> {
        table_rows(v)
            .iter()
            .map(|r| r["selectionId"].as_str().unwrap().to_string())
            .collect()
    };
    let first = get_ok(&app, &query("size=1")).await;
    assert_eq!(first["total"], 4);
    assert_eq!(first["libraryBytes"], 52);
    assert_eq!(
        first["views"],
        json!({"all":4,"missing":1,"below":1,"recent":1,"unreleased":0,"monitored":1,"wanted":0,"unmonitored":1,"editions":1,"check":0})
    );
    assert_eq!(rows(&first), ["local-movie-2"]);
    let watching = get_ok(&app, &query("view=monitored")).await;
    assert_eq!(rows(&watching), ["local-movie-1"]);
    // Its file could score higher, and it is here: not wanted.
    assert!(rows(&get_ok(&app, &query("view=wanted")).await).is_empty());
    let better = get_ok(&app, &query("view=below")).await;
    assert_eq!(rows(&better), ["local-movie-1"]);
    assert!(first.get("ids").is_none());
    let second = get_ok(&app, &query("size=1&page=2&select=ids")).await;
    assert_eq!(rows(&second), ["local-movie-1"]);
    assert_eq!(table_rows(&first)[0]["id"], table_rows(&second)[0]["id"]);
    assert_eq!(
        second["ids"],
        json!([
            "local-movie-2",
            "local-movie-1",
            "local-movie-3",
            "local-movie-4"
        ])
    );
    // A light block skips only the counts, even when a full first page is already cached.
    for args in ["size=100", "size=1&page=2&select=ids", "size=1&q=echo"] {
        let mut full = get_ok(&app, &query(args)).await;
        assert!(full["facets"]["genre"].is_object());
        let block = get_ok(&app, &query(&format!("{args}&facets=false"))).await;
        assert_eq!(get_ok(&app, &query(args)).await, full);
        full["facets"] = json!({});
        assert_eq!(block, full);
    }
    let last = get_ok(&app, &query("size=1&page=9223372036854775807")).await;
    assert_eq!(rows(&last), ["local-movie-4"]);
    assert_eq!(
        rows(&get_ok(&app, &query("sort=title&dir=desc")).await),
        [
            "local-movie-3",
            "local-movie-2",
            "local-movie-1",
            "local-movie-4"
        ]
    );
    assert_eq!(
        rows(&get_ok(&app, &query("sort=size&dir=desc")).await),
        [
            "local-movie-4",
            "local-movie-1",
            "local-movie-2",
            "local-movie-3"
        ]
    );
    assert_eq!(
        rows(&get_ok(&app, &query("sort=added&dir=desc")).await),
        [
            "local-movie-1",
            "local-movie-3",
            "local-movie-2",
            "local-movie-4"
        ]
    );
    let scoped = get_ok(&app, &query("library=archive&view=missing")).await;
    assert_eq!(rows(&scoped), ["local-movie-2"]);
    assert_eq!(scoped["libraryTotal"], 3);
    assert_eq!(scoped["sources"], json!(["rtCritics", "imdb"]));
    assert_eq!(scoped["facets"]["genre"], json!({"Comedy":1,"Drama":1}));
    assert_eq!(rows(&get_ok(&app, &query("q=DV")).await), ["local-movie-4"]);
    assert_eq!(
        rows(&get_ok(&app, &query("q=x265%20echo")).await),
        ["local-movie-1"]
    );
    let local = get_ok(&app, &query("q=dvent")).await;
    assert_eq!(rows(&local), ["local-movie-3"]);
    assert!(table_rows(&local)[0]["id"].is_null());
    assert_eq!(get_ok(&app, &query("q=%25")).await["total"], 0);
    let filtered = get_ok(
        &app,
        &query(concat!(
            "filters=%7B%22genre%22%3A%5B%22Drama%22%5D%2C%22video%22%3A%5B%22HEVC%22%5D%7D",
            "&select=ids"
        )),
    )
    .await;
    assert_eq!(filtered["ids"], json!(["local-movie-1"]));
    // Genre counts consider the selected codec; codec counts consider the selected genre.
    assert_eq!(filtered["facets"]["genre"], json!({"Comedy":1,"Drama":1}));
    assert_eq!(filtered["facets"]["video"], json!({"HEVC":1}));
    let rating = get_ok(
        &app,
        &query("filters=%7B%22imdb%22%3A%5B%22min%3D8%22%2C%22max%3D9%22%5D%7D"),
    )
    .await;
    assert_eq!(rows(&rating), ["local-movie-1"]);
    for invalid in [
        "size=0",
        "page=0",
        "sort=unknown",
        "view=unknown",
        "select=all",
        "filters=bad",
        "filters=%7B%22rt%22%3A%5B%22max%3D101%22%5D%7D",
    ] {
        let (status, _, _) = call(
            &app,
            "GET",
            &query(invalid),
            &[("x-auth-request-email", "owner@example.com")],
            None,
        )
        .await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{invalid}");
    }
    let cached = get_ok(&app, BROWSE).await;
    assert_eq!(cached["total"], 4);
    sqlx::query("DELETE FROM movie_browse_titles WHERE title_id=4")
        .execute(pool)
        .await
        .unwrap();
    sqlx::query("UPDATE movie_browse_state SET generation=2")
        .execute(pool)
        .await
        .unwrap();
    let changed = get_ok(&app, BROWSE).await;
    assert_eq!(changed["total"], 3);
    assert_eq!(changed["sources"], json!(["imdb"]));
    // A different manager supplied the projected profile and file. The
    // selected manager has its own profile and has not imported the movie.
    sqlx::raw_sql("UPDATE libraries SET kind='movie',section_key='1',managed_by='theater' WHERE id='archive';
        INSERT INTO titles(id,ext_key,kind,title,sort_title) VALUES(1,'echo','movie','Echo','echo');
        INSERT INTO title_engines(engine,engine_title_id,title_id,library_id,profile,monitored,file_count)
            VALUES ('theater',1,1,'archive','UHD',true,0),('other',2,1,'archive','HD',false,1);
        UPDATE movie_browse_titles SET item=item || '{\"profile\":\"HD\",\"score\":99}'::jsonb,
            facets=facets || '{\"profile\":[\"HD\"],\"range\":[\"HDR\"],\"depth\":[\"10\"],\"channels\":[\"6\"]}'::jsonb WHERE title_id=1;")
        .execute(pool).await.unwrap();
    let local = get_ok(&app, &query("library=archive&view=wanted&sort=profile")).await;
    assert_eq!(local["facets"]["profile"], json!({"UHD":1}));
    let movie = &table_rows(&local)[0];
    assert_eq!(movie["profile"], "UHD");
    assert_eq!(movie["state"], "missing");
    assert_eq!(movie["files"], 0);
    assert!(movie["score"].is_null());
    let selected = get_ok(
        &app,
        &query("library=archive&filters=%7B%22profile%22%3A%5B%22UHD%22%5D%7D&select=ids"),
    )
    .await;
    assert_eq!(selected["ids"], json!(["local-movie-1"]));
    for key in ["range", "depth", "channels"] {
        assert!(local["facets"][key].is_null());
    }
    let hdr = get_ok(
        &app,
        &query(
            "library=archive&view=missing&filters=%7B%22range%22%3A%5B%22HDR%22%5D%7D&select=ids",
        ),
    )
    .await;
    assert_eq!(hdr["ids"], json!([]));
    for state in ["attention", "importing", "downloading", "requested"] {
        sqlx::query("UPDATE movie_browse_titles SET item=jsonb_set(item,'{state}',to_jsonb($1::text)) WHERE title_id=1")
            .bind(state).execute(pool).await.unwrap();
        let active = get_ok(&app, &query("library=archive&view=wanted")).await;
        assert_eq!(table_rows(&active)[0]["state"], state);
    }
    db.drop_db().await;
}
