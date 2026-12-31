//! What the owner wants of each library's subtitles, which are missing, and what each search came to.
use super::making::Maker;
use super::video::{Known, Track, holds};
use crate::catalog::defined::HERE;
use crate::core::outbox;
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use singularr_core::flow::languages::terminology;
use singularr_core::subtitle::LEAST;
use singularr_sdk::subtitles::{Allowance, DOWNLOAD_SUBTITLES, OPENSUBTITLES};
use sqlx::types::Json;
use sqlx::{PgConnection, PgPool};
use std::collections::HashSet;
use utoipa::ToSchema;

pub const OFF: &str = "off";
pub const TRIAL: &str = "trial";
pub const ON: &str = "on";

pub const FULL: &str = "full";
pub const SDH: &str = "sdh";
pub const FORCED: &str = "forced";

pub const EMBEDDED_ANY: &str = "any";
pub const EMBEDDED_TEXT: &str = "text";
pub const EMBEDDED_NONE: &str = "none";

pub const NEVER: &str = "off";
pub const TRANSCRIBE: &str = "transcribe";
pub const TRANSLATE: &str = "translate";

pub const DAILY_LIMIT: i32 = 20;
/// How long a weak subtitle is searched for again, in days.
pub const UPGRADE_DAYS: i32 = 7;
/// A subtitle with a lower score is a weak one, and one that takes its place has so many points
/// more.
pub const WEAK: i32 = 90;
pub const BETTER: i32 = 10;
/// The hours between two searches for a better one.
const BETTER_AGAIN: i32 = 24;
/// The searches that find nothing before one is made.
const SEARCHES_FIRST: i32 = 2;
/// How long after a try no other one is made: a video's sound does not change.
const MAKE_AGAIN: &str = "30 days";
/// The wanted subtitles of one library at most.
const WANTS: usize = 10;

/// How long a want rests after each search that took nothing: hours, longer each time.
const RESTS: [i64; 6] = [6, 24, 72, 168, 336, 720];
/// How long a video read is good for, and one that could not be read waits.
const READ_AGAIN: &str = "7 days";
const UNREAD_AGAIN: &str = "6 hours";
/// How often a library's videos are listed again, in minutes.
const LIST_AGAIN: i32 = 10;

/// One subtitle the owner wants of every video.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct Want {
    /// `en`, or `pt-BR` for a region's.
    pub language: String,
    /// `full`: the whole dialogue; `sdh`: with captions for the hearing impaired; `forced`: only the
    /// foreign parts.
    pub form: String,
}

#[derive(Debug, Clone, PartialEq, sqlx::FromRow)]
pub struct Schedule {
    pub library_id: String,
    pub mode: String,
    pub wanted: Json<Vec<Want>>,
    pub embedded: String,
    pub least: i32,
    pub machine: bool,
    pub daily_limit: i32,
    pub timing: bool,
    pub whisper: String,
    pub ai: bool,
    pub upgrade_days: i32,
    pub revision: i64,
    pub changed_by: String,
    pub changed_at: DateTime<Utc>,
    pub listed_at: Option<DateTime<Utc>>,
    pub passed_at: Option<DateTime<Utc>>,
    pub problem: Option<String>,
}

/// The owner's settings of one library.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Settings {
    pub mode: String,
    pub wanted: Vec<Want>,
    pub embedded: String,
    pub least: i32,
    pub machine: bool,
    pub daily_limit: i32,
    /// Hold a found subtitle against the sound of its video before it is written.
    pub timing: bool,
    /// `off`, `transcribe` or `translate`: whether one nobody offers is made.
    pub whisper: String,
    /// Whether one nobody offers is translated from another one of the video.
    pub ai: bool,
    /// Days a weak one is searched for again.
    pub upgrade_days: i32,
}

impl Default for Settings {
    fn default() -> Settings {
        Settings {
            mode: OFF.into(),
            wanted: Vec::new(),
            embedded: EMBEDDED_ANY.into(),
            least: LEAST,
            machine: false,
            daily_limit: DAILY_LIMIT,
            timing: true,
            whisper: NEVER.into(),
            ai: false,
            upgrade_days: UPGRADE_DAYS,
        }
    }
}

/// `en` or `pt-BR`, as this program writes them.
pub fn is_language(code: &str) -> bool {
    let (own, region) = code
        .split_once('-')
        .map_or((code, None), |(o, r)| (o, Some(r)));
    own.len() == 2
        && own.bytes().all(|b| b.is_ascii_lowercase())
        && terminology(own).is_some()
        && region.is_none_or(|r| r.len() == 2 && r.bytes().all(|b| b.is_ascii_uppercase()))
}

pub fn is_form(form: &str) -> bool {
    [FULL, SDH, FORCED].contains(&form)
}

impl Settings {
    /// Why they cannot be saved.
    pub fn refused(&self) -> Option<&'static str> {
        let each: HashSet<&Want> = self.wanted.iter().collect();
        if ![OFF, TRIAL, ON].contains(&self.mode.as_str()) {
            Some("Choose off, trial or on.")
        } else if self.wanted.len() > WANTS {
            Some("Choose up to 10 subtitles.")
        } else if self
            .wanted
            .iter()
            .any(|w| !is_language(&w.language) || !is_form(&w.form))
        {
            Some("Choose a language, and full, sdh or forced for each subtitle.")
        } else if each.len() != self.wanted.len() {
            Some("Each subtitle can be chosen once.")
        } else if self.mode != OFF && self.wanted.is_empty() {
            Some("Choose at least one subtitle.")
        } else if ![EMBEDDED_ANY, EMBEDDED_TEXT, EMBEDDED_NONE].contains(&self.embedded.as_str()) {
            Some("Choose any, text or none for the tracks inside a video.")
        } else if !(0..=100).contains(&self.least) {
            Some("Choose a minimum score from 0 to 100.")
        } else if !(1..=1000).contains(&self.daily_limit) {
            Some("Choose from 1 to 1000 subtitles a day.")
        } else if ![NEVER, TRANSCRIBE, TRANSLATE].contains(&self.whisper.as_str()) {
            Some("Choose off, transcribe or translate for Whisper.")
        } else if !(0..=90).contains(&self.upgrade_days) {
            Some("Choose from 0 to 90 days.")
        } else {
            None
        }
    }
}

pub async fn read(conn: &mut PgConnection, library: &str) -> Result<Option<Schedule>, sqlx::Error> {
    sqlx::query_as("SELECT * FROM subtitle_schedules WHERE library_id=$1")
        .bind(library)
        .fetch_optional(conn)
        .await
}

/// The libraries that search, or try to.
pub async fn active(pool: &PgPool) -> Result<Vec<Schedule>, sqlx::Error> {
    sqlx::query_as(
        "SELECT s.* FROM subtitle_schedules s JOIN defined_libraries d ON d.id=s.library_id
         WHERE s.mode<>'off' AND NOT d.archived ORDER BY s.passed_at NULLS FIRST,s.library_id",
    )
    .fetch_all(pool)
    .await
}

/// Save the owner's settings over the revision they were read at (0: none saved yet). None when
/// another change came first. What a trial chose is due once downloads are on, and what took
/// nothing is due once more could be taken.
pub async fn save(
    conn: &mut PgConnection,
    library: &str,
    revision: i64,
    to: &Settings,
    actor: &str,
) -> Result<Option<Schedule>, sqlx::Error> {
    let before = read(&mut *conn, library).await?;
    let sql = if revision == 0 {
        "INSERT INTO subtitle_schedules
            (library_id,mode,wanted,embedded,least,machine,daily_limit,changed_by,timing,whisper,
             upgrade_days,ai)
         SELECT $1,$3,$4,$5,$6,$7,$8,$9,$10,$11,$12,$13 WHERE $2::bigint=0
         ON CONFLICT(library_id) DO NOTHING RETURNING *"
    } else {
        "UPDATE subtitle_schedules SET mode=$3,wanted=$4,embedded=$5,least=$6,machine=$7,
            daily_limit=$8,changed_by=$9,timing=$10,whisper=$11,upgrade_days=$12,ai=$13,
            changed_at=now(),revision=revision+1,problem=NULL,listed_at=NULL
         WHERE library_id=$1 AND revision=$2 RETURNING *"
    };
    let saved: Option<Schedule> = sqlx::query_as(sql)
        .bind(library)
        .bind(revision)
        .bind(&to.mode)
        .bind(Json(&to.wanted))
        .bind(&to.embedded)
        .bind(to.least)
        .bind(to.machine)
        .bind(to.daily_limit)
        .bind(actor)
        .bind(to.timing)
        .bind(&to.whisper)
        .bind(to.upgrade_days)
        .bind(to.ai)
        .fetch_optional(&mut *conn)
        .await?;
    if let (Some(before), Some(_)) = (before, &saved) {
        let mut again = Vec::new();
        if to.mode == ON && before.mode != ON {
            again.push("trial");
        }
        if to.least < before.least || to.machine && !before.machine {
            again.push("nothing");
        }
        sqlx::query(
            "UPDATE subtitle_wants w SET next_at=now() FROM subtitle_videos v
             WHERE v.id=w.video_id AND v.library_id=$1 AND w.outcome=ANY($2)",
        )
        .bind(library)
        .bind(&again)
        .execute(&mut *conn)
        .await?;
        // A video in another language can be written down now.
        if to.whisper == TRANSLATE && before.whisper != TRANSLATE {
            sqlx::query(
                "UPDATE subtitle_wants w SET make_at=NULL FROM subtitle_videos v
                 WHERE v.id=w.video_id AND v.library_id=$1",
            )
            .bind(library)
            .execute(&mut *conn)
            .await?;
        }
        // Turned on again, what did not come before is tried once more.
        if to.ai && !before.ai {
            sqlx::query(
                "UPDATE subtitle_wants w SET translate_at=NULL FROM subtitle_videos v
                 WHERE v.id=w.video_id AND v.library_id=$1",
            )
            .bind(library)
            .execute(&mut *conn)
            .await?;
        }
    }
    Ok(saved)
}

/// The end of a pass, and why it searched nothing.
pub async fn passed(
    pool: &PgPool,
    library: &str,
    problem: Option<&str>,
) -> Result<(), sqlx::Error> {
    sqlx::query("UPDATE subtitle_schedules SET passed_at=now(),problem=$2 WHERE library_id=$1")
        .bind(library)
        .bind(problem)
        .execute(pool)
        .await?;
    Ok(())
}

// The videos ---------------------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, sqlx::FromRow)]
pub struct VideoRow {
    pub id: i64,
    pub library_id: String,
    pub kind: String,
    pub tmdb_id: i64,
    pub title: String,
    pub season: Option<i32>,
    pub episodes: Vec<i32>,
    pub edition: Option<String>,
    pub path: String,
    pub bytes: i64,
    pub seconds: Option<f64>,
    pub fps: Option<f64>,
    pub hash: Option<String>,
    pub tracks: Option<Json<Vec<Track>>>,
    pub spoken: Option<String>,
}

impl VideoRow {
    /// The season and the episode of a file that holds one. A file of several is not looked for:
    /// a subtitle is one episode's.
    pub fn episode(&self) -> Option<(i32, i32)> {
        match (self.season, self.episodes.as_slice()) {
            (Some(season), [episode]) => Some((season, *episode)),
            _ => None,
        }
    }

    pub fn name(&self) -> &str {
        self.path.rsplit('/').next().unwrap_or(&self.path)
    }
}

const VIDEO: &str =
    "v.id,v.library_id,v.kind,v.tmdb_id,v.title,v.season,v.episodes,v.edition,v.path,
    v.bytes,v.seconds,v.fps,v.hash,v.tracks,v.spoken";

/// The files of a Native library as its media server lists them, each by its path on this host. `$1`
/// the library, `$2` one copy or NULL.
fn listed() -> String {
    format!(
        "SELECT DISTINCT ON (path) * FROM (
            SELECT p.id AS library_id,t.kind,t.tmdb_id,t.title,c.season_number AS season,
                c.episode_numbers AS episodes,
                coalesce(nullif(c.arr_edition,''),c.edition_label) AS edition,{HERE} AS path,
                c.size_bytes AS bytes,c.first_seen_at AS added_at,c.id
            FROM defined_plex_sections p JOIN defined_libraries d ON d.id=p.id
            JOIN copies c ON c.library_id=p.library AND c.engine=p.source
            JOIN titles t ON t.id=c.title_id AND t.kind=p.kind
            WHERE p.id=$1 AND d.definition->'choices'->>'mode'='native' AND t.tmdb_id IS NOT NULL
              AND c.size_bytes>0 AND starts_with(c.relative_path,'/')
              AND ($2::bigint IS NULL OR c.id=$2)) f
         ORDER BY path,id"
    )
}

const LIST: &str = "INSERT INTO subtitle_videos
        (library_id,kind,tmdb_id,title,season,episodes,edition,path,bytes,added_at)
    SELECT library_id,kind,tmdb_id,title,season,episodes,edition,path,bytes,added_at FROM listed
    ON CONFLICT (library_id,path) DO UPDATE SET kind=excluded.kind,tmdb_id=excluded.tmdb_id,
        title=excluded.title,season=excluded.season,episodes=excluded.episodes,
        edition=excluded.edition
    WHERE (subtitle_videos.kind,subtitle_videos.tmdb_id,subtitle_videos.title,subtitle_videos.season,
           subtitle_videos.episodes,subtitle_videos.edition)
       IS DISTINCT FROM (excluded.kind,excluded.tmdb_id,excluded.title,excluded.season,
           excluded.episodes,excluded.edition)";

/// Bring a library's videos up to date with its files, every ten minutes, and at each pass while
/// none is listed: new ones come in, changed ones start over, gone ones go.
pub async fn list(pool: &PgPool, library: &str) -> Result<(), sqlx::Error> {
    let mut tx = pool.begin().await?;
    let due: Option<String> = sqlx::query_scalar(
        "UPDATE subtitle_schedules SET listed_at=now() WHERE library_id=$1
           AND (listed_at IS NULL OR listed_at<now()-make_interval(mins=>$2)
                OR NOT EXISTS (SELECT FROM subtitle_videos v WHERE v.library_id=$1))
         RETURNING library_id",
    )
    .bind(library)
    .bind(LIST_AGAIN)
    .fetch_optional(&mut *tx)
    .await?;
    if due.is_none() {
        return Ok(());
    }
    let listed = listed();
    sqlx::query(sqlx::AssertSqlSafe(format!(
        "WITH listed AS MATERIALIZED ({listed})
         DELETE FROM subtitle_videos v WHERE v.library_id=$1
           AND NOT EXISTS (SELECT FROM listed l WHERE l.path=v.path AND l.bytes=v.bytes)"
    )))
    .bind(library)
    .bind(None::<i64>)
    .execute(&mut *tx)
    .await?;
    sqlx::query(sqlx::AssertSqlSafe(format!(
        "WITH listed AS MATERIALIZED ({listed}) {LIST}"
    )))
    .bind(library)
    .bind(None::<i64>)
    .execute(&mut *tx)
    .await?;
    tx.commit().await
}

/// The video of one catalog copy, listed now if it was not: for a search by hand.
pub async fn of_copy(
    pool: &PgPool,
    library: &str,
    copy: i64,
) -> Result<Option<VideoRow>, sqlx::Error> {
    let listed = listed();
    let mut tx = pool.begin().await?;
    sqlx::query(sqlx::AssertSqlSafe(format!(
        "WITH listed AS MATERIALIZED ({listed})
         DELETE FROM subtitle_videos v USING listed l
         WHERE v.library_id=$1 AND v.path=l.path AND v.bytes<>l.bytes"
    )))
    .bind(library)
    .bind(copy)
    .execute(&mut *tx)
    .await?;
    sqlx::query(sqlx::AssertSqlSafe(format!(
        "WITH listed AS MATERIALIZED ({listed}) {LIST}"
    )))
    .bind(library)
    .bind(copy)
    .execute(&mut *tx)
    .await?;
    let row = sqlx::query_as(sqlx::AssertSqlSafe(format!(
        "WITH listed AS MATERIALIZED ({listed})
         SELECT {VIDEO} FROM subtitle_videos v JOIN listed l ON l.path=v.path WHERE v.library_id=$1"
    )))
    .bind(library)
    .bind(copy)
    .fetch_optional(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok(row)
}

pub async fn video(conn: &mut PgConnection, id: i64) -> Result<Option<VideoRow>, sqlx::Error> {
    sqlx::query_as(sqlx::AssertSqlSafe(format!(
        "SELECT {VIDEO} FROM subtitle_videos v WHERE v.id=$1"
    )))
    .bind(id)
    .fetch_optional(conn)
    .await
}

/// The videos due to be read, those never read and the newest first.
pub async fn unread(
    pool: &PgPool,
    library: &str,
    limit: i64,
) -> Result<Vec<VideoRow>, sqlx::Error> {
    sqlx::query_as(sqlx::AssertSqlSafe(format!(
        "SELECT {VIDEO} FROM subtitle_videos v WHERE v.library_id=$1 AND v.next_at<=now()
         ORDER BY v.read_at NULLS FIRST,v.added_at DESC,v.id LIMIT $2"
    )))
    .bind(library)
    .bind(limit)
    .fetch_all(pool)
    .await
}

/// The videos whose wants were worked out for settings that changed since.
pub async fn outdated(
    pool: &PgPool,
    schedule: &Schedule,
    limit: i64,
) -> Result<Vec<VideoRow>, sqlx::Error> {
    sqlx::query_as(sqlx::AssertSqlSafe(format!(
        "SELECT {VIDEO} FROM subtitle_videos v WHERE v.library_id=$1 AND v.tracks IS NOT NULL
           AND v.revision<>$2 ORDER BY v.id LIMIT $3"
    )))
    .bind(&schedule.library_id)
    .bind(schedule.revision)
    .bind(limit)
    .fetch_all(pool)
    .await
}

/// The tracks as they will be once what Singularr is about to write and remove is done. One that
/// came with a replaced file does not count: it was found for another video.
async fn as_written(
    conn: &mut PgConnection,
    path: &str,
    tracks: &[Track],
) -> Result<Vec<Track>, sqlx::Error> {
    let ours: Vec<(Option<String>, bool, bool, String, bool)> = sqlx::query_as(
        "SELECT language,forced,sdh,state,carried AND source<>'download' FROM library_subtitles
         WHERE video=$1 AND state IN ('waiting','written','removing')",
    )
    .bind(path)
    .fetch_all(conn)
    .await?;
    let mut out = tracks.to_vec();
    for (language, forced, sdh, state, borrowed) in ours {
        let same = |t: &Track| {
            t.file
                && t.forced == forced
                && t.sdh == sdh
                && t.language.as_ref().map(|l| l.to_lowercase())
                    == language.as_ref().map(|l| l.to_lowercase())
        };
        let on_disk = out.iter().position(same);
        match (state.as_str(), on_disk) {
            ("removing", Some(at)) => {
                out.remove(at);
            }
            (_, Some(at)) if borrowed => {
                out.remove(at);
            }
            ("waiting", None) if !borrowed => out.push(Track {
                language,
                forced,
                sdh,
                text: true,
                file: true,
            }),
            _ => {}
        }
    }
    Ok(out)
}

/// A video as it was just read, and which of a schedule's subtitles it misses. Returns those.
pub async fn known(
    pool: &PgPool,
    schedule: Option<&Schedule>,
    video: &VideoRow,
    read: Result<&Known, &'static str>,
) -> Result<Vec<Want>, sqlx::Error> {
    let mut tx = pool.begin().await?;
    match read {
        Ok(k) => {
            sqlx::query(sqlx::AssertSqlSafe(format!(
                "UPDATE subtitle_videos SET read_at=now(),next_at=now()+interval '{READ_AGAIN}',
                    seconds=$2,fps=$3,hash=$4,tracks=$5,spoken=$6,problem=NULL WHERE id=$1"
            )))
            .bind(video.id)
            .bind(k.seconds)
            .bind(k.fps)
            .bind(&k.hash)
            .bind(Json(&k.tracks))
            .bind(&k.spoken)
            .execute(&mut *tx)
            .await?;
        }
        Err(why) => {
            sqlx::query(sqlx::AssertSqlSafe(format!(
                "UPDATE subtitle_videos SET read_at=now(),next_at=now()+interval '{UNREAD_AGAIN}',
                    tracks=NULL,problem=$2 WHERE id=$1"
            )))
            .bind(video.id)
            .bind(why)
            .execute(&mut *tx)
            .await?;
            tx.commit().await?;
            return Ok(Vec::new());
        }
    }
    let missing = match (schedule, read) {
        (Some(schedule), Ok(k)) => work_out(&mut tx, schedule, video, &k.tracks).await?,
        _ => Vec::new(),
    };
    tx.commit().await?;
    Ok(missing)
}

/// Work a video's wants out again for changed settings, from what was read of it.
pub async fn again(
    pool: &PgPool,
    schedule: &Schedule,
    video: &VideoRow,
) -> Result<(), sqlx::Error> {
    let tracks = video
        .tracks
        .as_ref()
        .map(|t| t.0.clone())
        .unwrap_or_default();
    let mut tx = pool.begin().await?;
    work_out(&mut tx, schedule, video, &tracks).await?;
    tx.commit().await
}

const UNCLEAR: &str = "A track without a language";
const SEVERAL: &str = "Several episodes in one file";

async fn work_out(
    conn: &mut PgConnection,
    schedule: &Schedule,
    video: &VideoRow,
    tracks: &[Track],
) -> Result<Vec<Want>, sqlx::Error> {
    let tracks = as_written(conn, &video.path, tracks).await?;
    let mut missing = Vec::new();
    let mut problem = None;
    let searchable = video.kind == "movie" || video.episode().is_some();
    let (mut languages, mut forms, mut lacks) = (Vec::new(), Vec::new(), Vec::new());
    for want in &schedule.wanted.0 {
        let lack = match holds(&tracks, want, &schedule.embedded) {
            Some(true) => false,
            Some(false) if searchable => true,
            Some(false) => {
                problem = Some(SEVERAL);
                false
            }
            None => {
                problem = Some(UNCLEAR);
                false
            }
        };
        if lack {
            missing.push(want.clone());
        }
        languages.push(want.language.clone());
        forms.push(want.form.clone());
        lacks.push(lack);
    }
    sqlx::query(
        "DELETE FROM subtitle_wants w WHERE video_id=$1 AND NOT EXISTS (
             SELECT FROM unnest($2::text[],$3::text[]) AS n(language,form)
             WHERE n.language=w.language AND n.form=w.form)",
    )
    .bind(video.id)
    .bind(&languages)
    .bind(&forms)
    .execute(&mut *conn)
    .await?;
    sqlx::query(
        "INSERT INTO subtitle_wants(video_id,language,form,missing)
         SELECT $1,n.language,n.form,n.missing FROM unnest($2::text[],$3::text[],$4::boolean[])
              AS n(language,form,missing)
         ON CONFLICT (video_id,language,form) DO UPDATE SET missing=excluded.missing,
            next_at=CASE WHEN excluded.missing THEN now() ELSE subtitle_wants.next_at END,
            searches=CASE WHEN excluded.missing THEN 0 ELSE subtitle_wants.searches END,
            act_id=NULL,better_act=NULL,subtitle_id=NULL
         WHERE subtitle_wants.missing<>excluded.missing",
    )
    .bind(video.id)
    .bind(&languages)
    .bind(&forms)
    .bind(&lacks)
    .execute(&mut *conn)
    .await?;
    sqlx::query("UPDATE subtitle_videos SET problem=$2,revision=$3 WHERE id=$1")
        .bind(video.id)
        .bind(problem)
        .bind(schedule.revision)
        .execute(&mut *conn)
        .await?;
    Ok(missing)
}

// The searches -------------------------------------------------------------------------------------

/// A want whose subtitle is a weak one Singularr put there: a better one is still looked for, for so
/// many days. Not one the owner chose.
fn weak(days: &str) -> String {
    format!(
        "NOT w.missing AND w.outcome='taken' AND NOT w.by_hand AND w.better_act IS NULL
         AND w.score<{WEAK} AND w.taken_at>now()-make_interval(days=>{days})
         AND EXISTS (SELECT FROM library_subtitles l WHERE l.id=w.subtitle_id AND l.state='written')"
    )
}

/// The videos with a missing subtitle due, those never searched and the newest first, then those
/// that waited longest, then those with a weak one. None whose subtitle is on its way.
pub async fn due(
    pool: &PgPool,
    schedule: &Schedule,
    limit: i64,
) -> Result<Vec<VideoRow>, sqlx::Error> {
    sqlx::query_as(sqlx::AssertSqlSafe(format!(
        "SELECT {VIDEO} FROM subtitle_videos v JOIN (
             SELECT w.video_id,bool_or(w.missing) AS missing,min(w.searches) AS searches,
                min(w.next_at) AS next_at
             FROM subtitle_wants w
             WHERE w.next_at<=now() AND (w.missing AND w.act_id IS NULL OR {})
             GROUP BY w.video_id) w ON w.video_id=v.id
         WHERE v.library_id=$1 AND v.tracks IS NOT NULL
         ORDER BY w.missing DESC,w.searches=0 DESC,CASE WHEN w.searches=0 THEN v.added_at END DESC,
            w.next_at,v.id
         LIMIT $2",
        weak("$3")
    )))
    .bind(&schedule.library_id)
    .bind(limit)
    .bind(schedule.upgrade_days)
    .fetch_all(pool)
    .await
}

/// A want taken for a search.
#[derive(Debug, Clone, PartialEq)]
pub struct Claimed {
    pub id: i64,
    pub want: Want,
    /// The score of the weak one that is there. None: it is missing.
    pub beat: Option<i32>,
}

/// Take a video's due wants: they rest from here on, so no second pass asks for them.
pub async fn claim(
    pool: &PgPool,
    schedule: &Schedule,
    video: i64,
) -> Result<Vec<Claimed>, sqlx::Error> {
    let taken: Vec<(i64, String, String, Option<i32>)> =
        sqlx::query_as(sqlx::AssertSqlSafe(format!(
            "UPDATE subtitle_wants w SET searches=searches+missing::integer,searched_at=now(),
                next_at=now()+make_interval(hours=>CASE WHEN missing THEN
                    ($2::integer[])[least(searches+1,array_length($2::integer[],1))]
                    ELSE {BETTER_AGAIN} END)
             WHERE video_id=$1 AND next_at<=now() AND (w.missing AND w.act_id IS NULL OR {})
             RETURNING id,language,form,CASE WHEN NOT missing THEN score END",
            weak("$3")
        )))
        .bind(video)
        .bind(RESTS.map(|h| h as i32).as_slice())
        .bind(schedule.upgrade_days)
        .fetch_all(pool)
        .await?;
    Ok(taken
        .into_iter()
        .map(|(id, language, form, beat)| Claimed {
            id,
            want: Want { language, form },
            beat,
        })
        .collect())
}

/// Give a claim back: the provider was not asked, or did not answer.
pub async fn unclaim(pool: &PgPool, wants: &[i64]) -> Result<(), sqlx::Error> {
    sqlx::query(
        "UPDATE subtitle_wants SET searches=greatest(searches-missing::integer,0),
            next_at=now()+interval '10 minutes' WHERE id=ANY($1)",
    )
    .bind(wants)
    .execute(pool)
    .await?;
    Ok(())
}

/// What a search came to that downloads nothing: `trial` or `nothing`, with the best offer and why.
pub async fn came(
    pool: &PgPool,
    want: i64,
    outcome: &str,
    reason: Option<&str>,
    offer: Option<&Value>,
) -> Result<(), sqlx::Error> {
    sqlx::query("UPDATE subtitle_wants SET outcome=$2,reason=$3,offer=$4 WHERE id=$1")
        .bind(want)
        .bind(outcome)
        .bind(reason)
        .bind(offer)
        .execute(pool)
        .await?;
    Ok(())
}

/// A subtitle is on its way for a want, whoever asked for it. The one that is there stays until then.
pub async fn sent(
    conn: &mut PgConnection,
    video: i64,
    want: &Want,
    offer: Option<&Value>,
    act: i64,
) -> Result<(), sqlx::Error> {
    sqlx::query(
        "UPDATE subtitle_wants SET
            offer=CASE WHEN missing THEN coalesce($4,offer) ELSE offer END,
            reason=CASE WHEN missing THEN NULL ELSE reason END,
            act_id=CASE WHEN missing THEN $5 ELSE act_id END,
            better_act=CASE WHEN NOT missing THEN $5 END
         WHERE video_id=$1 AND language=$2 AND form=$3",
    )
    .bind(video)
    .bind(&want.language)
    .bind(&want.form)
    .bind(offer)
    .bind(act)
    .execute(conn)
    .await?;
    Ok(())
}

/// The subtitle of an act is recorded, to be written.
pub async fn taken(
    conn: &mut PgConnection,
    act: i64,
    subtitle: i64,
    score: i32,
    by_hand: bool,
) -> Result<(), sqlx::Error> {
    sqlx::query("UPDATE subtitle_downloads SET subtitle_id=$2 WHERE act_id=$1")
        .bind(act)
        .bind(subtitle)
        .execute(&mut *conn)
        .await?;
    // The days a weak one is searched for again count from the first.
    sqlx::query(sqlx::AssertSqlSafe(format!(
        "UPDATE subtitle_wants SET missing=false,outcome='taken',reason=NULL,subtitle_id=$2,
            score=$3,by_hand=$4,act_id=$1,better_act=NULL,
            taken_at=CASE WHEN better_act=$1 THEN coalesce(taken_at,now()) ELSE now() END,
            next_at=now()+make_interval(hours=>{BETTER_AGAIN}),
            offer=(SELECT nullif(request->'asked'->'offer','null') FROM acts WHERE id=$1)
         WHERE act_id=$1 OR better_act=$1"
    )))
    .bind(act)
    .bind(subtitle)
    .bind(score)
    .bind(by_hand)
    .execute(conn)
    .await?;
    Ok(())
}

/// Searches in a row that may each take another subtitle for another cut.
const CUTS: i32 = 3;

/// The subtitle did not come. `next`: another one is looked for at once, a few times.
pub async fn not_taken(
    conn: &mut PgConnection,
    act: i64,
    why: &str,
    next: bool,
) -> Result<(), sqlx::Error> {
    sqlx::query(sqlx::AssertSqlSafe(format!(
        "UPDATE subtitle_wants SET outcome=CASE WHEN missing THEN 'error' ELSE outcome END,
            reason=CASE WHEN missing THEN $2 ELSE reason END,
            next_at=CASE WHEN $3 AND searches<={CUTS} THEN now() ELSE next_at END,
            act_id=CASE WHEN act_id=$1 THEN NULL ELSE act_id END,better_act=NULL
         WHERE act_id=$1 AND missing OR better_act=$1"
    )))
    .bind(act)
    .bind(why)
    .bind(next)
    .execute(conn)
    .await?;
    Ok(())
}

/// The subtitles that came and were not written after all: they are missing again.
pub async fn settle(pool: &PgPool) -> Result<(), sqlx::Error> {
    sqlx::query(
        "UPDATE subtitle_wants w SET missing=true,outcome='error',reason=s.problem,act_id=NULL,
            better_act=NULL,subtitle_id=NULL,next_at=now()+interval '6 hours'
         FROM library_subtitles s
         WHERE s.id=w.subtitle_id AND NOT w.missing AND s.state='left_out'",
    )
    .execute(pool)
    .await?;
    Ok(())
}

// What is made --------------------------------------------------------------------------------------

/// The video is spoken in the wanted language.
const OWN: &str = "split_part(v.spoken,'-',1)=split_part(w.language,'-',1)";
/// It has a text to translate: the whole dialogue in another language.
const TEXT: &str = "EXISTS (SELECT FROM jsonb_array_elements(v.tracks) t
    WHERE (t->>'text')::boolean AND NOT (t->>'forced')::boolean
      AND split_part(t->>'language','-',1)<>split_part(w.language,'-',1))";

/// The next missing subtitle for one of the makers: the whole dialogue, searched for and not found.
/// One at a time: none while it makes another. `searched`: a provider is asked first.
///
/// - The Whisper service: of a video spoken in its language, or in any when it may be translated into
///   English and the AI service has no text for it.
/// - The AI service: of a video with a text in another language, unless the Whisper service can write
///   down what is said.
pub async fn unmade(
    pool: &PgPool,
    schedule: &Schedule,
    maker: Maker,
    searched: bool,
) -> Result<Option<(VideoRow, Want)>, sqlx::Error> {
    let open: bool = sqlx::query_scalar(
        "SELECT EXISTS (SELECT FROM acts WHERE integration=$1 AND state=ANY($2))
             OR EXISTS (SELECT FROM subtitle_work WHERE task=$3 AND done_at IS NULL)",
    )
    .bind(maker.id())
    .bind(outbox::OPEN.as_slice())
    .bind(maker.task())
    .fetch_one(pool)
    .await?;
    if open {
        return Ok(None);
    }
    let (at, fits) = match maker {
        Maker::Whisper => (
            "make_at",
            format!(
                "(v.spoken IS NULL OR {OWN} OR $3 AND split_part(w.language,'-',1)='en'
                    AND NOT ($4 AND w.translate_at IS NULL AND {TEXT}))"
            ),
        ),
        Maker::Ai => (
            "translate_at",
            format!("$4 AND {TEXT} AND ({OWN} AND w.make_at IS NULL AND ($3 OR $5)) IS NOT TRUE"),
        ),
    };
    let found: Option<(i64, String, String)> = sqlx::query_as(sqlx::AssertSqlSafe(format!(
        "SELECT v.id,w.language,w.form FROM subtitle_wants w JOIN subtitle_videos v ON v.id=w.video_id
         WHERE v.library_id=$1 AND v.tracks IS NOT NULL AND w.missing AND w.form='full'
           AND w.act_id IS NULL AND w.searches>=$2 AND (w.{at} IS NULL OR w.{at}<=now())
           AND $5::boolean IS NOT NULL AND {fits}
         ORDER BY v.added_at DESC,v.id LIMIT 1"
    )))
    .bind(&schedule.library_id)
    .bind(if searched { SEARCHES_FIRST } else { 0 })
    .bind(schedule.whisper == TRANSLATE)
    .bind(schedule.ai)
    .bind(schedule.whisper == TRANSCRIBE)
    .fetch_optional(pool)
    .await?;
    let Some((id, language, form)) = found else {
        return Ok(None);
    };
    let mut conn = pool.acquire().await?;
    Ok(video(&mut conn, id)
        .await?
        .map(|v| (v, Want { language, form })))
}

/// Until when a maker rests for a want.
fn rests(maker: Maker) -> &'static str {
    match maker {
        Maker::Whisper => "make_at",
        Maker::Ai => "translate_at",
    }
}

/// One is being made for a want: no other one is for a while.
pub async fn making(
    conn: &mut PgConnection,
    maker: Maker,
    video: i64,
    want: &Want,
    act: i64,
) -> Result<(), sqlx::Error> {
    sent(&mut *conn, video, want, None, act).await?;
    sqlx::query(sqlx::AssertSqlSafe(format!(
        "UPDATE subtitle_wants SET {}=now()+interval '{MAKE_AGAIN}'
         WHERE video_id=$1 AND language=$2 AND form=$3",
        rests(maker)
    )))
    .bind(video)
    .bind(&want.language)
    .bind(&want.form)
    .execute(conn)
    .await?;
    Ok(())
}

/// The service was not there: it may be asked again in a few hours.
pub async fn make_later(
    conn: &mut PgConnection,
    maker: Maker,
    act: i64,
) -> Result<(), sqlx::Error> {
    sqlx::query(sqlx::AssertSqlSafe(format!(
        "UPDATE subtitle_wants SET {}=now()+interval '6 hours'
         WHERE act_id=$1 OR better_act=$1",
        rests(maker)
    )))
    .bind(act)
    .execute(conn)
    .await?;
    Ok(())
}

/// The provider's subtitles not taken for a movie or an episode.
pub async fn refused(
    conn: &mut PgConnection,
    video: &VideoRow,
) -> Result<HashSet<i64>, sqlx::Error> {
    let (season, episode) = video.episode().unzip();
    let ids: Vec<i64> = sqlx::query_scalar(
        "SELECT file_id FROM subtitle_refusals WHERE kind=$1 AND tmdb_id=$2
           AND season IS NOT DISTINCT FROM $3 AND episode IS NOT DISTINCT FROM $4",
    )
    .bind(&video.kind)
    .bind(video.tmdb_id)
    .bind(season)
    .bind(episode)
    .fetch_all(conn)
    .await?;
    Ok(ids.into_iter().collect())
}

pub async fn refuse(
    conn: &mut PgConnection,
    kind: &str,
    tmdb: i64,
    episode: Option<(i32, i32)>,
    file: i64,
    why: &str,
) -> Result<(), sqlx::Error> {
    let (season, episode) = episode.unzip();
    sqlx::query(
        "INSERT INTO subtitle_refusals(kind,tmdb_id,season,episode,file_id,why)
         VALUES($1,$2,$3,$4,$5,$6) ON CONFLICT ON CONSTRAINT subtitle_refusals_scope DO NOTHING",
    )
    .bind(kind)
    .bind(tmdb)
    .bind(season)
    .bind(episode)
    .bind(file)
    .bind(why)
    .execute(conn)
    .await?;
    Ok(())
}

/// The owner took a found subtitle away: it is not taken again, and its video is read again soon.
pub async fn removed(
    conn: &mut PgConnection,
    kind: &str,
    tmdb: i64,
    episode: Option<(i32, i32)>,
    file: i64,
    video: &str,
) -> Result<(), sqlx::Error> {
    refuse(&mut *conn, kind, tmdb, episode, file, "Removed").await?;
    sqlx::query("UPDATE subtitle_videos SET next_at=now() WHERE path=$1")
        .bind(video)
        .execute(conn)
        .await?;
    Ok(())
}

// The provider -------------------------------------------------------------------------------------

#[derive(Debug, Clone, Default, PartialEq, sqlx::FromRow)]
pub struct ProviderState {
    pub remaining: Option<i64>,
    pub allowed: Option<i64>,
    pub resets_at: Option<DateTime<Utc>>,
    pub read_at: Option<DateTime<Utc>>,
    pub hold_until: Option<DateTime<Utc>>,
    pub problem: Option<String>,
}

pub const SPENT: &str = "No downloads left today";
pub const LIMIT: &str = "Daily limit reached";

impl ProviderState {
    /// Why nothing at all is asked now.
    pub fn held(&self, now: DateTime<Utc>) -> Option<String> {
        self.hold_until.filter(|at| *at > now).map(|_| {
            self.problem
                .clone()
                .unwrap_or_else(|| "The provider asked for a pause".to_string())
        })
    }

    /// Whether the account's downloads are used up until a time that has not come, once those on
    /// their way are made.
    pub fn spent(&self, now: DateTime<Utc>, open: i64) -> bool {
        self.remaining.is_some_and(|n| n <= open)
            && match (self.resets_at, self.read_at) {
                (Some(at), _) => at > now,
                // It named no time: asked again an hour later.
                (None, Some(read)) => now - read < chrono::Duration::hours(1),
                (None, None) => false,
            }
    }
}

pub async fn provider(conn: &mut PgConnection) -> Result<ProviderState, sqlx::Error> {
    Ok(sqlx::query_as(
        "SELECT remaining,allowed,resets_at,read_at,hold_until,problem FROM subtitle_provider",
    )
    .fetch_optional(conn)
    .await?
    .unwrap_or_default())
}

/// The account's allowance as the provider just named it. It answered: what held it back is over.
pub async fn allowance(conn: &mut PgConnection, a: &Allowance) -> Result<(), sqlx::Error> {
    sqlx::query(
        "INSERT INTO subtitle_provider(id,remaining,allowed,resets_at,read_at)
         VALUES($1,$2,$3,$4,now())
         ON CONFLICT(id) DO UPDATE SET remaining=excluded.remaining,
            allowed=coalesce(excluded.allowed,subtitle_provider.allowed),
            resets_at=CASE WHEN excluded.resets_at IS NOT NULL THEN excluded.resets_at
                WHEN subtitle_provider.resets_at>now() THEN subtitle_provider.resets_at END,
            read_at=now(),hold_until=NULL,problem=NULL",
    )
    .bind(OPENSUBTITLES)
    .bind(a.remaining)
    .bind(a.allowed)
    .bind(a.resets_at)
    .execute(conn)
    .await?;
    Ok(())
}

/// Forget what was known of the provider: another account, or none, is connected now.
pub async fn forget_provider(conn: &mut PgConnection) -> Result<(), sqlx::Error> {
    sqlx::query("DELETE FROM subtitle_provider WHERE id=$1")
        .bind(OPENSUBTITLES)
        .execute(conn)
        .await?;
    Ok(())
}

/// The provider answered and named no allowance: what held it back is over.
pub async fn answered(conn: &mut PgConnection) -> Result<(), sqlx::Error> {
    sqlx::query("UPDATE subtitle_provider SET hold_until=NULL,problem=NULL WHERE id=$1")
        .bind(OPENSUBTITLES)
        .execute(conn)
        .await?;
    Ok(())
}

/// Ask the provider nothing for so many seconds, and why.
pub async fn hold(conn: &mut PgConnection, seconds: i64, why: &str) -> Result<(), sqlx::Error> {
    sqlx::query(
        "INSERT INTO subtitle_provider(id,hold_until,problem)
         VALUES($1,now()+make_interval(secs=>$2),$3)
         ON CONFLICT(id) DO UPDATE SET hold_until=excluded.hold_until,problem=excluded.problem",
    )
    .bind(OPENSUBTITLES)
    .bind(seconds as f64)
    .bind(why)
    .execute(conn)
    .await?;
    Ok(())
}

/// The downloads on their way that are not counted yet: of a library's schedule, and all of them.
async fn open(conn: &mut PgConnection, library: &str) -> Result<(i64, i64), sqlx::Error> {
    sqlx::query_as(
        "SELECT count(*) FILTER (WHERE a.request->>'library'=$1 AND a.request->>'scheduled'='true'),
                count(*)
         FROM acts a WHERE a.integration=$2 AND a.action=$3 AND a.state=ANY($4)
           AND NOT EXISTS (SELECT FROM subtitle_downloads d WHERE d.act_id=a.id)",
    )
    .bind(library)
    .bind(OPENSUBTITLES)
    .bind(DOWNLOAD_SUBTITLES)
    .bind(outbox::OPEN.as_slice())
    .fetch_one(conn)
    .await
}

/// The subtitles a library's schedule downloaded or had made in the last 24 hours.
pub async fn made(conn: &mut PgConnection, library: &str) -> Result<i64, sqlx::Error> {
    sqlx::query_scalar(
        "SELECT (SELECT count(*) FROM subtitle_downloads
                 WHERE library_id=$1 AND scheduled AND asked_at>now()-interval '24 hours')
              + (SELECT count(*) FROM subtitle_work WHERE library_id=$1 AND scheduled
                 AND task<>'time' AND created_at>now()-interval '24 hours')",
    )
    .bind(library)
    .fetch_one(conn)
    .await
}

/// Whether a library's schedule had its day's subtitles.
pub async fn day_full(conn: &mut PgConnection, schedule: &Schedule) -> Result<bool, sqlx::Error> {
    Ok(made(conn, &schedule.library_id).await? >= i64::from(schedule.daily_limit))
}

/// Why a library may not have another download now. None: it may.
pub async fn full(
    conn: &mut PgConnection,
    schedule: &Schedule,
) -> Result<Option<String>, sqlx::Error> {
    let state = provider(&mut *conn).await?;
    let now = Utc::now();
    if let Some(why) = state.held(now) {
        return Ok(Some(why));
    }
    let (own, all) = open(&mut *conn, &schedule.library_id).await?;
    if state.spent(now, all) {
        return Ok(Some(SPENT.to_string()));
    }
    let made = made(conn, &schedule.library_id).await?;
    Ok((made + own >= i64::from(schedule.daily_limit)).then(|| LIMIT.to_string()))
}

/// Count a download before it is asked for: once per act, and only while the provider's allowance
/// and, for a scheduled one, the library's day leave room. Else why not.
pub async fn count(
    pool: &PgPool,
    act: i64,
    library: &str,
    file: i64,
    scheduled: bool,
) -> Result<Result<(), String>, sqlx::Error> {
    let mut tx = pool.begin().await?;
    sqlx::query("SELECT pg_advisory_xact_lock(hashtextextended('subtitle_downloads',662))")
        .execute(&mut *tx)
        .await?;
    let state = provider(&mut tx).await?;
    let now = Utc::now();
    if let Some(why) = state.held(now) {
        return Ok(Err(why));
    }
    if state.spent(now, 0) {
        return Ok(Err(SPENT.to_string()));
    }
    if scheduled {
        let Some(schedule) = read(&mut tx, library).await?.filter(|s| s.mode == ON) else {
            return Ok(Err("Turned off".to_string()));
        };
        if made(&mut tx, library).await? >= i64::from(schedule.daily_limit) {
            return Ok(Err(LIMIT.to_string()));
        }
    }
    let new = sqlx::query(
        "INSERT INTO subtitle_downloads(act_id,library_id,file_id,scheduled) VALUES($1,$2,$3,$4)
         ON CONFLICT DO NOTHING",
    )
    .bind(act)
    .bind(library)
    .bind(file)
    .bind(scheduled)
    .execute(&mut *tx)
    .await?
    .rows_affected();
    if new == 0 {
        return Ok(Err("Already asked for".to_string()));
    }
    // Until the provider names the new number.
    sqlx::query("UPDATE subtitle_provider SET remaining=remaining-1 WHERE remaining>0")
        .execute(&mut *tx)
        .await?;
    tx.commit().await?;
    Ok(Ok(()))
}

/// The provider gave nothing out for this act: it does not count, and the account has it back.
pub async fn uncount(conn: &mut PgConnection, act: i64) -> Result<(), sqlx::Error> {
    sqlx::query(
        "WITH gone AS (DELETE FROM subtitle_downloads WHERE act_id=$1 AND subtitle_id IS NULL
             RETURNING act_id)
         UPDATE subtitle_provider SET remaining=remaining+1 WHERE EXISTS (SELECT FROM gone)",
    )
    .bind(act)
    .execute(conn)
    .await?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn settings_that_make_no_sense_are_refused() {
        let want = |language: &str, form: &str| Want {
            language: language.into(),
            form: form.into(),
        };
        let good = Settings {
            mode: ON.into(),
            wanted: vec![want("en", FULL), want("pt-BR", FORCED)],
            ..Settings::default()
        };
        assert_eq!(good.refused(), None);
        assert_eq!(Settings::default().refused(), None);
        let with = |f: &dyn Fn(&mut Settings)| {
            let mut s = good.clone();
            f(&mut s);
            s.refused().is_some()
        };
        assert!(with(&|s| s.mode = "auto".into()));
        assert!(with(&|s| s.wanted.clear()));
        assert!(with(&|s| s.wanted = vec![want("en", FULL); 2]));
        assert!(with(&|s| s.wanted = vec![want("en", "captions")]));
        for language in ["", "eng", "EN", "xx", "pt-br", "pt-BRA", "en&x=1", "../e"] {
            assert!(
                with(&|s| s.wanted = vec![want(language, FULL)]),
                "{language}"
            );
        }
        assert!(with(&|s| s.embedded = "some".into()));
        assert!(with(&|s| s.least = 101));
        assert!(with(&|s| s.daily_limit = 0));
        assert!(with(&|s| s.whisper = "always".into()));
        assert!(with(&|s| s.upgrade_days = 91));
    }

    #[test]
    fn a_used_up_allowance_ends_when_the_provider_said() {
        let now = Utc::now();
        let hour = chrono::Duration::hours(1);
        let state = |remaining, resets_at, read_at| ProviderState {
            remaining,
            resets_at,
            read_at,
            ..ProviderState::default()
        };
        assert!(!state(None, None, None).spent(now, 0));
        assert!(!state(Some(1), Some(now + hour), Some(now)).spent(now, 0));
        assert!(state(Some(1), Some(now + hour), Some(now)).spent(now, 1));
        assert!(state(Some(0), Some(now + hour), Some(now)).spent(now, 0));
        assert!(!state(Some(0), Some(now - hour), Some(now)).spent(now, 0));
        assert!(state(Some(0), None, Some(now)).spent(now, 0));
        assert!(!state(Some(0), None, Some(now - hour * 2)).spent(now, 0));
        let held = ProviderState {
            hold_until: Some(now + hour),
            problem: Some("Refused".into()),
            ..ProviderState::default()
        };
        assert_eq!(held.held(now).as_deref(), Some("Refused"));
        assert_eq!(held.held(now + hour * 2), None);
    }
}
