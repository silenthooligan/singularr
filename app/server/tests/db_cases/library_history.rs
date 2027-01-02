//! One history of what happened to the libraries (#784): every kind of record has its row with what
//! happened and how it came about, the filters narrow it, and its pages go on to the oldest row.
use super::native_auto_search::setup;
use super::native_requests::scheduled_search::DONE;
use super::*;
use serde_json::{Value, json};

const OWNER: &[(&str, &str)] = &[("x-auth-request-email", "owner@example.com")];
const HISTORY: &str = "/api/v1/activity/history";

/// Beside [`DONE`]: an import by hand, one that was refused, a grab that was never sent, new names,
/// a folder's move, a removal by a rule and its way back, a replaced file taken back, a library
/// taken over from Radarr and given back, and what others did in the folders.
const MORE: &str = r#"
    INSERT INTO acts(integration,kind,action,idempotency_key,request_hash,request,actor,state,error,
            sent_at,settled_at)
        SELECT 'test','test','send','more-'||n,'','{}','user:o',
               CASE n WHEN 1 THEN 'failed' WHEN 5 THEN 'unknown' WHEN 6 THEN 'cancelled'
                    ELSE 'confirmed' END,
               CASE n WHEN 1 THEN 'the client refused it' END,now()-interval '265 seconds',
               now()-CASE n WHEN 6 THEN interval '268 seconds' ELSE interval '270 seconds' END
        FROM generate_series(1,6) n;
    INSERT INTO native_grabs(act_id,library_id,library_revision,library_name,kind,tmdb_id,title,
            episodes,profile,source,indexer_id,indexer,release_key,release,size_bytes,protocol,client,
            mark,searched_at,verdict)
        SELECT a.id,'films',1,'Films','movie',v.tmdb,v.word||' Film','{}','movies-hd','feed',1,'Feed',
               'k'||v.tmdb,v.word||'.Film.2003.1080p.WEB-DL.x264-GRP',5000,'torrent','qbit',
               'm'||v.tmdb,now(),'accepted'
        FROM (VALUES ('more-1',611,'Unsent'),('more-5',618,'Doubted'),('more-6',619,'Canceled'))
            AS v(key,tmdb,word) JOIN acts a ON a.idempotency_key=v.key;
    INSERT INTO native_imports(id,client,download_id,library_id,library_revision,kind,tmdb_id,title,
            episodes,profile,release,protocol,state,closed_at,closed_why)
        VALUES (903,'qbit','d3','films',1,'movie',612,'Handed Film','{}','movies-hd',
                'Handed.Film.2004.2160p.BluRay.x265-GRP','torrent','imported',now(),NULL),
               (904,'qbit','d4','films',1,'movie',613,'Refused Film','{}','movies-hd',
                'Refused.Film.2005.1080p.WEB-DL.x264-GRP','torrent','refused',
                now()-interval '250 seconds','it holds no video');
    INSERT INTO native_import_files(import_id,ordinal,relative,source,size_bytes,kind,episodes,
            destination,state,placed_at)
        VALUES (903,1,'h.mkv','/downloads/h.mkv',9000,'video','{}',
                '/library/films/Handed Film (2004)/Handed.Film.2004.2160p.BluRay.mkv','placed',
                now()-interval '260 seconds');
    INSERT INTO library_retention(library_id,mode,scope,watched_days,notice_days,daily_limit,changed_by)
        VALUES ('films','on','everything',3,7,5,'user:o');
    INSERT INTO library_leaving(library_id,kind,tmdb_id,title,reason,files,bytes,added_at,leaves_at,
            changes) VALUES ('films','movie',616,'Watched Film','watched',1,10,now(),now(),'{m4}');
    INSERT INTO native_file_changes(id,act_id,library_id,kind,tmdb_id,title,action,files,bytes,change,
            asked_by,done_at,undone_at)
        SELECT 'm'||n,a.id,v.library,v.kind,v.tmdb,v.title,v.action,v.files::jsonb,10,'{}',v.who,
               now()-v.done,now()-v.undone
        FROM (VALUES
            (2,'series','show',1396,'Fixture Show','rename',
             '[{"name":"old.S01E03.mkv","to":"Fixture Show S01E03.mkv","size":10,"season":1,
                "episodes":[3],"companions":[]}]','user:o',interval '240 seconds',NULL),
            (3,'films','movie',615,'Moved Film','move',
             '[{"name":"/library/films/Moved Film (2006)","to":"/library/more/Moved Film (2006)",
                "size":10,"episodes":[],"companions":[]}]','user:o',interval '230 seconds',NULL),
            (4,'films','movie',616,'Watched Film','delete',
             '[{"name":"Watched.Film.2007.1080p.WEB-DL.mkv","size":10,"episodes":[],
                "companions":[]}]','user:scheduled-retention',interval '220 seconds',
             interval '210 seconds')) AS v(n,library,kind,tmdb,title,action,files,who,done,undone)
        JOIN acts a ON a.idempotency_key='more-'||v.n;
    UPDATE native_replacements SET undone_at=now()-interval '200 seconds' WHERE import_id=902;
    INSERT INTO monitoring_transfers(target,manager,kind,titles,before_rows,after_rows,created_at,
            restored_at)
        VALUES ('films','radarr','movie','{1,2,3}','[]','[]',now()-interval '11 minutes',
                now()-interval '190 seconds');
    INSERT INTO library_folders(library_id,folder,tmdb_id,title,year,named_by)
        VALUES ('films','/library/films/Ripped Disc (1994)',617,'Ripped Disc',1994,'catalog');
    INSERT INTO library_outside_changes(library_id,at,what,folder,files,count,bytes)
        VALUES ('films',now()-interval '12 minutes','read','/library/films','[]',1200,7000),
               ('films',now()-interval '180 seconds','found','/library/films/Ripped Disc (1994)',
                '[{"name":"Ripped Disc 1994 Bluray-1080p.mkv"}]',1,7000),
               ('films',now()-interval '170 seconds','gone','/library/films/<img src=x onerror=a>',
                '[{"name":"<b>one</b>.mkv"},{"name":"two.mkv"}]',2,7000);
"#;

async fn answer(app: &axum::Router, query: &str) -> Value {
    get_ok(app, &format!("{HISTORY}{query}")).await
}

fn ids(page: &Value) -> Vec<String> {
    let rows = page["history"].as_array().unwrap().iter();
    rows.map(|r| r["id"].as_str().unwrap().to_string())
        .collect()
}

#[tokio::test]
async fn every_kind_of_record_says_what_happened_and_how() {
    let Some(fx) = setup("history_rows").await else {
        return;
    };
    for rows in [DONE, MORE] {
        sqlx::raw_sql(rows).execute(&fx.t.pool).await.unwrap();
    }
    let app = &fx.app;
    let all = answer(app, "").await;
    let word = |r: &Value, key: &str| r[key].as_str().unwrap_or("-").to_string();
    let read: Vec<[String; 5]> = all["history"]
        .as_array()
        .unwrap()
        .iter()
        .map(|r| {
            [
                word(r, "event"),
                word(r, "by"),
                word(r, "via"),
                word(&r["title"], "title"),
                word(r, "detail"),
            ]
        })
        .collect();
    let film = "/library/films/Fixture Film (1999)";
    let expected: Vec<[String; 5]> = [
        [
            "removed",
            "outside",
            "-",
            "<img src=x onerror=a>",
            "2 files gone from /library/films/<img src=x onerror=a>",
        ],
        [
            "found",
            "outside",
            "-",
            "Ripped Disc",
            "Ripped Disc 1994 Bluray-1080p.mkv in /library/films/Ripped Disc (1994)",
        ],
        [
            "returned",
            "person",
            "Radarr",
            "Films",
            "3 movies given back to Radarr",
        ],
        [
            "restored",
            "person",
            "-",
            "Fixture Film",
            "Fixture.Film.1999.720p.WEB-DL.mkv is back",
        ],
        ["restored", "person", "-", "Watched Film", "1 file back"],
        [
            "removed",
            "cleanup",
            "Watched",
            "Watched Film",
            "1 file deleted",
        ],
        [
            "moved",
            "person",
            "-",
            "Moved Film",
            "/library/films/Moved Film (2006) to /library/more/Moved Film (2006)",
        ],
        [
            "renamed",
            "person",
            "-",
            "Breaking Bad",
            "Fixture Show S01E03.mkv",
        ],
        ["failed", "person", "-", "Refused Film", "It holds no video"],
        [
            "imported",
            "person",
            "-",
            "Handed Film",
            "Handed.Film.2004.2160p.BluRay.mkv into /library/films/Handed Film (2004)",
        ],
        [
            "grabbed",
            "download",
            "-",
            "Doubted Film",
            "Not confirmed by the client. From Feed: Doubted.Film.2003.1080p.WEB-DL.x264-GRP",
        ],
        [
            "failed",
            "download",
            "-",
            "Canceled Film",
            "Canceled before it was sent",
        ],
        [
            "failed",
            "download",
            "-",
            "Unsent Film",
            "The client refused it",
        ],
        ["removed", "person", "-", "Fourth Film", "2 files deleted"],
        ["failed", "download", "-", "Third Film", "Not completed"],
        [
            "processed",
            "flow",
            "Convert",
            "Second Film",
            "Processed by Convert",
        ],
        [
            "upgraded",
            "download",
            "-",
            "Fixture Film",
            &format!("Fixture.Film.1999.1080p.BluRay.mkv into {film}"),
        ],
        [
            "imported",
            "download",
            "-",
            "Breaking Bad",
            "Fixture.Show.S01E02.mkv into /library/series/Fixture Show/Season 01",
        ],
        [
            "grabbed",
            "download",
            "-",
            "Breaking Bad",
            "Season 1, 2 episodes. From Feed: Fixture.Show.S01.1080p.WEB-DL.x264-GRP",
        ],
        [
            "taken",
            "person",
            "Radarr",
            "Films",
            "3 movies taken over from Radarr",
        ],
        [
            "read",
            "outside",
            "-",
            "Films",
            "1200 files in /library/films",
        ],
    ]
    .iter()
    .map(|r| r.map(str::to_string))
    .collect();
    assert_eq!(read, expected, "{all:#}");
    assert!(all.get("next").is_none(), "{all}");
    let rows = all["history"].as_array().unwrap();
    // A new name shows both; the episode is the file's.
    assert_eq!(
        rows[7]["files"],
        json!([{"name": "old.S01E03.mkv", "to": "Fixture Show S01E03.mkv"}])
    );
    assert_eq!(rows[7]["episode"], json!({"season": 1, "number": 3}));
    assert_eq!(
        (&rows[7]["library"], &rows[1]["library"]),
        (&json!("Series"), &json!("Films"))
    );
    assert_eq!(rows[1]["title"]["id"], "movie-617");
    assert_eq!(rows[1]["quality"], "Bluray-1080p");
    // What belongs to a delivery opens it.
    let act: i64 = sqlx::query_scalar("SELECT id FROM acts WHERE idempotency_key='done-1'")
        .fetch_one(&fx.t.pool)
        .await
        .unwrap();
    assert_eq!(
        (&rows[17]["act"], &rows[18]["act"]),
        (&json!(act), &json!(act))
    );

    // The pages are the same rows, none twice and none left out.
    for size in [1, 4, 7] {
        let mut read = Vec::new();
        let mut before = String::new();
        loop {
            let page = answer(app, &format!("?limit={size}{before}")).await;
            let some = ids(&page);
            assert!(!some.is_empty() && some.len() <= size, "{page}");
            read.extend(some);
            let Some(next) = page["next"].as_str() else {
                break;
            };
            before = format!("&before={}", next.replace('~', "%7E"));
        }
        assert_eq!(read, ids(&all), "pages of {size}");
    }

    // Each filter alone, and together with the pages.
    let count = async |query: &str| ids(&answer(app, query).await).len();
    for (query, rows) in [
        ("?what=imported,upgraded,found", 4),
        ("?what=failed", 4),
        ("?what=failed&limit=2", 2),
        ("?by=person", 9),
        ("?by=outside", 3),
        ("?by=cleanup", 1),
        ("?by=flow", 1),
        ("?by=manager", 0),
        ("?library=series", 3),
        ("?kind=show", 3),
        ("?kind=movie&by=download&what=failed", 3),
        ("?q=ripped", 1),
        ("?q=s01e03", 1),
        // The import and its way back.
        ("?q=fixture%20bluray", 2),
        // A sign of the query language is a letter here.
        ("?q=%25", 0),
        ("?q=_", 0),
    ] {
        assert_eq!(count(query).await, rows, "{query}");
    }
    for bad in [
        "?what=played",
        "?kind=music",
        "?limit=0",
        "?limit=501",
        "?limit=x",
        "?before=7",
        "?before=x~y",
        "?since=1",
    ] {
        let (status, _, body) = call(app, "GET", &format!("{HISTORY}{bad}"), OWNER, None).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{bad}: {body}");
    }

    // The way back from 0163 leaves what every other record says.
    sqlx::raw_sql(crate::rollbacks::back_to(162))
        .execute(&fx.t.pool)
        .await
        .unwrap();
    let gone: Option<String> =
        sqlx::query_scalar("SELECT to_regclass('library_outside_changes')::text")
            .fetch_one(&fx.t.pool)
            .await
            .unwrap();
    assert_eq!(gone, None);
    fx.t.drop_db().await;
}

/// A manager goes on looking for the files of the titles it gave to Singularr. What it misses there
/// has another name or was replaced, so it is no removal. Before the move, for a title it kept, after
/// the move back, and for any other reason it is one.
#[tokio::test]
async fn a_file_a_manager_misses_after_the_move_is_no_removal() {
    let Some(fx) = setup("history_missed").await else {
        return;
    };
    sqlx::raw_sql(
        "INSERT INTO monitoring_transfers(target,manager,kind,titles,before_rows,after_rows,
                created_at)
            VALUES ('films','radarr','movie','{701,702}','[]','[]',now()-interval '60 minutes');
         INSERT INTO native_monitoring(library_id,kind,tmdb_id,monitored,set_by)
            VALUES ('films','movie',704,true,'user:o');
         INSERT INTO manager_history(manager,record_id,at,kind,event,engine_title_id,tmdb_id,title,
                reason)
            VALUES ('radarr',1,now()-interval '90 minutes','movie','movieFileDeleted',1,701,
                    'Before the move','MissingFromDisk'),
                   ('radarr',2,now()-interval '30 minutes','movie','movieFileDeleted',1,701,
                    'After the move','MissingFromDisk'),
                   ('radarr',3,now()-interval '29 minutes','movie','movieFileDeleted',2,702,
                    'By hand','Manual'),
                   ('radarr',4,now()-interval '28 minutes','movie','movieFileDeleted',3,703,
                    'Kept by Radarr','MissingFromDisk'),
                   ('radarr',5,now()-interval '27 minutes','movie','movieFileDeleted',4,704,
                    'Added in Singularr','MissingFromDisk'),
                   ('radarr',6,now()-interval '26 minutes','movie','movieFileDeleted',5,NULL,
                    'Without a number','MissingFromDisk');",
    )
    .execute(&fx.t.pool)
    .await
    .unwrap();
    let removed = answer(&fx.app, "?by=radarr&what=removed").await;
    assert_eq!(
        ids(&removed),
        ["h-radarr-6", "h-radarr-4", "h-radarr-3", "h-radarr-1"]
    );
    sqlx::raw_sql("UPDATE monitoring_transfers SET restored_at=now()")
        .execute(&fx.t.pool)
        .await
        .unwrap();
    let removed = answer(&fx.app, "?by=radarr&what=removed").await;
    assert_eq!(removed["history"].as_array().unwrap().len(), 6);
    fx.t.drop_db().await;
}
