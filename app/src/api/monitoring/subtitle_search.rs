//! Which subtitles each Native library wants, which are missing, and one looked for by hand. The
//! owner's alone: a download spends the provider's allowance and writes into the library.
use super::*;
use crate::engines::access::{
    AI, DOWNLOAD_SUBTITLES, MAKE_SUBTITLES, OPENSUBTITLES, PLACEMENT, TRANSLATE_SUBTITLES, WHISPER,
    WRITE_SUBTITLES,
};
use crate::subtitles::acts::{self, note};
use crate::subtitles::find::{self, Candidate, Rules, Shown};
use crate::subtitles::making::{self, Maker};
use crate::subtitles::schedule::{self, Schedule, Settings, VideoRow, Want};
use crate::subtitles::{video::Known, video::speaks};
use sqlx::types::Json as Stored;
use std::collections::HashSet;

const PAGE: i64 = 25;

/// Which subtitles the Native libraries want.
#[derive(Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub(super) struct SubtitleSchedules {
    libraries: Vec<LibrarySubtitles>,
    provider: SubtitleAccount,
    /// The provider's action download-subtitles is on.
    can_download: bool,
    /// The placement worker may write subtitles. Without it nothing is downloaded or made.
    can_write: bool,
    /// The variable of the Whisper service's address while it is not set. None: it is there.
    whisper_needs: Option<String>,
    /// Its action make-subtitles is on.
    can_make: bool,
    /// The variable of the AI service's address while it is not set. None: it is there.
    ai_needs: Option<String>,
    /// Its action translate-subtitles is on.
    can_translate: bool,
}

/// OpenSubtitles.com, and what its account may still download.
#[derive(Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
struct SubtitleAccount {
    /// The first variable not set. None: its key and account are there.
    needs: Option<String>,
    /// Downloads left, and those of a day, as it last said. None: not asked yet.
    remaining: Option<i64>,
    allowed: Option<i64>,
    resets_at: Option<DateTime<Utc>>,
    /// Nothing is asked until then, and why.
    hold_until: Option<DateTime<Utc>>,
    problem: Option<String>,
}

/// One library's settings. Without saved ones it is off, with revision 0.
#[derive(Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
struct LibrarySubtitles {
    library: String,
    name: String,
    /// `movie` or `show`.
    kind: String,
    /// It has a linked Plex library, which lists its videos.
    linked: bool,
    /// `off`; `trial`: chooses and downloads nothing; `on`.
    mode: String,
    wanted: Vec<Want>,
    /// The tracks inside a video that count: `any`, `text` or `none`.
    embedded: String,
    /// The least score out of 100 that is taken without asking.
    least: i32,
    /// Also those a machine translated.
    machine: bool,
    /// Subtitles downloaded or made in any 24 hours.
    daily_limit: i32,
    /// A found subtitle is held against the sound of its video before it is written.
    timing: bool,
    /// Whether one nobody offers is made from the sound: `off`; `transcribe`: in the language
    /// spoken; `translate`: also into English.
    whisper: String,
    /// Whether the AI service translates one nobody offers from another subtitle of the video.
    ai: bool,
    /// Days a weak subtitle is searched for again. 0: never.
    upgrade_days: i32,
    revision: i64,
    changed_at: Option<DateTime<Utc>>,
    /// The last pass, and why it searched nothing.
    passed_at: Option<DateTime<Utc>>,
    problem: Option<String>,
    counts: SubtitleCounts,
}

#[derive(Default, Serialize, ToSchema, sqlx::FromRow)]
#[serde(rename_all = "camelCase")]
struct SubtitleCounts {
    /// The library's videos, those read so far, and those whose subtitles are not known.
    videos: i64,
    read: i64,
    unclear: i64,
    /// Subtitles missing now, and those never searched for.
    missing: i64,
    waiting: i64,
    /// What a trial would have downloaded.
    trial: i64,
    /// Subtitles found in the last 7 days.
    taken: i64,
    /// Subtitles this schedule downloaded or had made in the last 24 hours.
    downloads: i64,
    /// Subtitles made from the sound in the last 7 days, those translated from another one, and those
    /// whose timing was corrected.
    made: i64,
    translated: i64,
    moved: i64,
    /// Subtitles that wait for their timing or are being made.
    working: i64,
}

async fn counts(pool: &PgPool, library: &str) -> Result<SubtitleCounts, sqlx::Error> {
    let mut conn = pool.acquire().await?;
    let made = schedule::made(&mut conn, library).await?;
    sqlx::query_as(
        "SELECT v.*,w.*,t.*,
            $2::bigint AS downloads,
            (SELECT count(*) FROM subtitle_work WHERE library_id=$1 AND done_at IS NULL) AS working
         FROM (SELECT count(*) AS videos,count(read_at) AS read,
                count(problem) FILTER (WHERE read_at IS NOT NULL) AS unclear
               FROM subtitle_videos WHERE library_id=$1) v,
              (SELECT count(*) FILTER (WHERE missing) AS missing,
                count(*) FILTER (WHERE missing AND searched_at IS NULL) AS waiting,
                count(*) FILTER (WHERE missing AND outcome='trial') AS trial
               FROM subtitle_wants JOIN subtitle_videos ON subtitle_videos.id=video_id
               WHERE library_id=$1) w,
              (SELECT count(*) AS taken,count(*) FILTER (WHERE source='whisper') AS made,
                count(*) FILTER (WHERE source='ai') AS translated,
                count(*) FILTER (WHERE timing='moved') AS moved
               FROM library_subtitles WHERE library_id=$1 AND source<>'download' AND NOT carried
                 AND created_at>now()-interval '7 days' AND state<>'left_out') t",
    )
    .bind(library)
    .bind(made)
    .fetch_one(&mut *conn)
    .await
}

async fn shown(pool: &PgPool, library: &DefinedLibrary) -> AppResult<LibrarySubtitles> {
    let (saved, linked) = {
        let mut conn = pool.acquire().await?;
        let linked: bool =
            sqlx::query_scalar("SELECT EXISTS (SELECT FROM defined_plex_sections WHERE id=$1)")
                .bind(&library.id)
                .fetch_one(&mut *conn)
                .await?;
        (schedule::read(&mut conn, &library.id).await?, linked)
    };
    let default = Settings::default();
    let mut row = LibrarySubtitles {
        library: library.id.clone(),
        name: backlog::label(library_name(library)),
        kind: library.definition.kind.clone(),
        linked,
        mode: default.mode,
        wanted: default.wanted,
        embedded: default.embedded,
        least: default.least,
        machine: default.machine,
        daily_limit: default.daily_limit,
        timing: default.timing,
        whisper: default.whisper,
        ai: default.ai,
        upgrade_days: default.upgrade_days,
        revision: 0,
        changed_at: None,
        passed_at: None,
        problem: None,
        counts: counts(pool, &library.id).await?,
    };
    if let Some(s) = saved {
        row.mode = s.mode;
        row.wanted = s.wanted.0;
        row.embedded = s.embedded;
        row.least = s.least;
        row.machine = s.machine;
        row.daily_limit = s.daily_limit;
        row.timing = s.timing;
        row.whisper = s.whisper;
        row.ai = s.ai;
        row.upgrade_days = s.upgrade_days;
        row.revision = s.revision;
        row.changed_at = Some(s.changed_at);
        row.passed_at = s.passed_at;
        row.problem = s.problem.map(backlog::label);
    }
    Ok(row)
}

struct May {
    download: bool,
    write: bool,
    make: bool,
    translate: bool,
}

async fn may(s: &AppState) -> Result<May, sqlx::Error> {
    let access = &s.engines.access;
    for id in [OPENSUBTITLES, PLACEMENT, WHISPER, AI] {
        access.refresh_actions(&s.pool, id).await?;
    }
    Ok(May {
        download: access.allows(OPENSUBTITLES, DOWNLOAD_SUBTITLES),
        write: access.allows(PLACEMENT, WRITE_SUBTITLES),
        make: access.allows(WHISPER, MAKE_SUBTITLES),
        translate: access.allows(AI, TRANSLATE_SUBTITLES),
    })
}

/// Each active Native library's subtitle settings with its counts, and the provider's allowance as
/// last read. Reading it asks the provider nothing.
#[utoipa::path(get, path = "/api/v1/acquire/subtitles/schedules", tag = "acquire",
    responses((status = 200, body = SubtitleSchedules), (status = 401, body = ProblemDoc),
        (status = 403, body = ProblemDoc)))]
pub(super) async fn schedules(
    State(s): State<AppState>,
    Extension(caller): Extension<Caller>,
) -> AppResult<impl IntoResponse> {
    caller.owner_only("Library subtitles")?;
    let mut libraries = Vec::new();
    for kind in [TitleKind::Movie, TitleKind::Show] {
        for library in native_libraries(&s.pool, kind).await? {
            libraries.push(shown(&s.pool, &library).await?);
        }
    }
    let state = {
        let mut conn = s.pool.acquire().await?;
        schedule::provider(&mut conn).await?
    };
    let held = state.held(Utc::now());
    let may = may(&s).await?;
    Ok((
        [(header::CACHE_CONTROL, "private, no-store")],
        Json(SubtitleSchedules {
            libraries,
            provider: SubtitleAccount {
                needs: s.config.opensubtitles.missing().map(str::to_string),
                remaining: state.remaining,
                allowed: state.allowed,
                resets_at: state.resets_at,
                hold_until: state.hold_until.filter(|_| held.is_some()),
                problem: held.map(backlog::label),
            },
            can_download: may.download,
            can_write: may.write,
            whisper_needs: s
                .config
                .whisper
                .is_none()
                .then(|| "SINGULARR_WHISPER_URL".to_string()),
            can_make: may.make,
            ai_needs: s
                .config
                .ai
                .is_none()
                .then(|| "SINGULARR_AI_URL".to_string()),
            can_translate: may.translate,
        }),
    ))
}

#[derive(Deserialize, ToSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(super) struct SubtitleScheduleRequest {
    /// The revision the change was made over: 0 while none is saved.
    revision: i64,
    /// `off`, `trial` or `on`.
    mode: String,
    /// Up to 10. Each video should have every one of them.
    wanted: Vec<Want>,
    /// `any`, `text` or `none`.
    embedded: String,
    /// 0 to 100.
    least: i32,
    machine: bool,
    /// 1 to 1000.
    daily_limit: i32,
    timing: bool,
    /// `off`, `transcribe` or `translate`.
    whisper: String,
    ai: bool,
    /// 0 to 90.
    upgrade_days: i32,
}

/// Save which subtitles a library wants. The next pass, within a minute, goes by it. Turned off, a
/// download not yet asked for is not made. Journaled as `subtitle_schedule_changed`.
#[utoipa::path(put, path = "/api/v1/acquire/subtitles/schedules/{library}", tag = "acquire",
    params(("library" = String, Path, description = "The Native library's id")),
    request_body = SubtitleScheduleRequest,
    responses((status = 200, body = LibrarySubtitles), (status = 400, body = ProblemDoc),
        (status = 401, body = ProblemDoc), (status = 403, body = ProblemDoc),
        (status = 404, description = "No such library", body = ProblemDoc),
        (status = 409, description = "The library is archived or not Native, or the settings changed since they were read", body = ProblemDoc)))]
pub(super) async fn schedule_put(
    State(s): State<AppState>,
    Extension(caller): Extension<Caller>,
    ApiPath(id): ApiPath<String>,
    ApiJson(body): ApiJson<SubtitleScheduleRequest>,
) -> AppResult<Response> {
    caller.owner_only("Library subtitles")?;
    let actor = caller.actor();
    let to = Settings {
        mode: body.mode,
        wanted: body.wanted,
        embedded: body.embedded,
        least: body.least,
        machine: body.machine,
        daily_limit: body.daily_limit,
        timing: body.timing,
        whisper: body.whisper,
        ai: body.ai,
        upgrade_days: body.upgrade_days,
    };
    if let Some(why) = to.refused() {
        return Err(AppError::bad_request(why));
    }
    let mut tx = s.journal.begin(&s.pool).await?;
    let library = defined::read(tx.conn(), &id)
        .await?
        .ok_or_else(|| AppError::not_found("This library does not exist."))?;
    let kind = if library.definition.kind == "show" {
        TitleKind::Show
    } else {
        TitleKind::Movie
    };
    // A library no longer Native keeps its settings and can still turn them off.
    if let Some(problem) = refused(&library, kind, Asks::Change)
        && (library.archived || to.mode != schedule::OFF)
    {
        return Ok(problem);
    }
    let before = schedule::read(tx.conn(), &id).await?;
    let Some(saved) = schedule::save(tx.conn(), &id, body.revision, &to, &actor).await? else {
        return Ok(conflict_of(
            "Settings changed",
            "Another change was saved first. Refresh and try again.",
        ));
    };
    let settings = |s: &Schedule| {
        json!({"mode": s.mode, "wanted": s.wanted.0, "embedded": s.embedded, "least": s.least,
            "machine": s.machine, "daily_limit": s.daily_limit, "timing": s.timing,
            "whisper": s.whisper, "ai": s.ai, "upgrade_days": s.upgrade_days})
    };
    tx.append_one(event(
        "subtitle_schedule_changed",
        "library",
        &id,
        &actor,
        json!({"library": id, "library_name": library_name(&library),
            "before": before.as_ref().map(settings), "after": settings(&saved)}),
    ))
    .await?;
    tx.commit().await?;
    Ok(Json(shown(&s.pool, &library).await?).into_response())
}

#[derive(Deserialize, IntoParams)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[into_params(parameter_in = Query)]
pub(super) struct SubtitleResultsQuery {
    page: Option<u32>,
    /// `missing` (the default), `trial`, `taken`, `nothing`, `error`, or `unclear`: the videos
    /// whose subtitles are not known.
    show: Option<String>,
    /// Part of a title or a file name.
    q: Option<String>,
}

#[derive(Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub(super) struct SubtitleResults {
    library: String,
    page: u32,
    more: bool,
    rows: Vec<SubtitleResult>,
}

/// One wanted subtitle of a video, and what its last search came to.
#[derive(Serialize, ToSchema, sqlx::FromRow)]
#[serde(rename_all = "camelCase")]
struct SubtitleResult {
    /// The video, which names it to a search by hand.
    #[serde(serialize_with = "as_text")]
    #[schema(value_type = String)]
    video: i64,
    title: String,
    season: Option<i32>,
    episodes: Vec<i32>,
    edition: Option<String>,
    file: String,
    /// None: the video's subtitles are not known, and `reason` says why.
    language: Option<String>,
    /// `full`, `sdh` or `forced`.
    form: Option<String>,
    missing: Option<bool>,
    /// Searches so far, the last one, and the earliest next one while it is missing.
    searches: Option<i32>,
    searched_at: Option<DateTime<Utc>>,
    next_at: Option<DateTime<Utc>>,
    /// `taken`; `trial`: would have been downloaded; `nothing`; `error`.
    outcome: Option<String>,
    reason: Option<String>,
    /// The best one offered.
    #[schema(value_type = Option<Shown>)]
    offer: Option<Stored<Shown>>,
    /// Where the one taken is from: `opensubtitles`; `whisper`: made from the sound; `ai`: translated.
    source: Option<String>,
    /// Its timing against the sound: `right`, `moved`, `unsure` or `other_cut`, with by how much it
    /// was moved or why it is not settled.
    timing: Option<String>,
    timing_note: Option<String>,
    /// A better one is still searched for.
    better: bool,
    /// One is on its way: `download`; `timing`: it waits for the sound; `making`; `translating`.
    open: Option<String>,
    /// The parts of the video written down so far, and all of them.
    part: Option<i32>,
    parts: Option<i32>,
}

fn as_text<S: serde::Serializer>(id: &i64, s: S) -> Result<S::Ok, S::Error> {
    s.collect_str(id)
}

/// The wanted subtitles of a library's videos: those missing, or by what their last search came to.
#[utoipa::path(get, path = "/api/v1/acquire/subtitles/schedules/{library}/results", tag = "acquire",
    params(("library" = String, Path, description = "The Native library's id"), SubtitleResultsQuery),
    responses((status = 200, body = SubtitleResults), (status = 400, body = ProblemDoc),
        (status = 401, body = ProblemDoc), (status = 403, body = ProblemDoc)))]
pub(super) async fn results(
    State(s): State<AppState>,
    Extension(caller): Extension<Caller>,
    ApiPath(id): ApiPath<String>,
    ApiQuery(q): ApiQuery<SubtitleResultsQuery>,
) -> AppResult<impl IntoResponse> {
    caller.owner_only("Library subtitles")?;
    let page = q.page.unwrap_or(1);
    let show = q.show.as_deref().unwrap_or("missing");
    let which = match show {
        "missing" => "w.missing",
        "taken" => "w.outcome='taken'",
        "trial" | "nothing" | "error" => "w.missing AND w.outcome=$2",
        "unclear" => "v.problem IS NOT NULL AND v.read_at IS NOT NULL",
        _ => return Err(AppError::bad_request("Choose a page and one outcome.")),
    };
    let query = q.q.as_deref().unwrap_or("").trim();
    if page == 0 || page > 1_000_000 || query.len() > 200 {
        return Err(AppError::bad_request("Choose a page and one outcome."));
    }
    let wants = if show == "unclear" { "false" } else { "true" };
    let mut rows: Vec<SubtitleResult> = sqlx::query_as(sqlx::AssertSqlSafe(format!(
        "SELECT v.id AS video,v.title,v.season,v.episodes,v.edition,
            regexp_replace(v.path,'^.*/','') AS file,w.language,w.form,w.missing,w.searches,
            w.searched_at,CASE WHEN w.missing AND s.mode<>'off' THEN w.next_at END AS next_at,
            w.outcome,coalesce(w.reason,CASE WHEN w.id IS NULL THEN v.problem END) AS reason,
            w.offer,l.source,l.timing,l.timing_note,
            w.better_act IS NULL AND NOT w.by_hand AND NOT w.missing AND w.score<$6
                AND w.taken_at>now()-make_interval(days=>s.upgrade_days)
                AND l.state='written' IS TRUE AS better,
            CASE WHEN k.task='time' AND k.done_at IS NULL THEN 'timing'
                 WHEN k.task='make' AND k.done_at IS NULL THEN 'making'
                 WHEN k.task='translate' AND k.done_at IS NULL THEN 'translating'
                 WHEN w.missing AND w.act_id IS NOT NULL OR w.better_act IS NOT NULL
                 THEN 'download' END AS open,
            CASE WHEN k.done_at IS NULL THEN jsonb_array_length(k.parts) END AS part,
            CASE WHEN k.done_at IS NULL THEN k.total END AS parts
         FROM subtitle_videos v JOIN subtitle_schedules s USING (library_id)
         LEFT JOIN subtitle_wants w ON w.video_id=v.id AND {wants}
         LEFT JOIN library_subtitles l ON l.id=w.subtitle_id
         LEFT JOIN subtitle_work k ON k.act_id=coalesce(w.better_act,w.act_id)
         WHERE v.library_id=$1 AND ($2::text IS NOT NULL) AND ({which})
           AND ($3='' OR strpos(lower(v.title),lower($3))>0
                OR strpos(lower(regexp_replace(v.path,'^.*/','')),lower($3))>0)
         ORDER BY w.searched_at DESC NULLS LAST,v.added_at DESC,v.id,w.id LIMIT $4 OFFSET $5"
    )))
    .bind(&id)
    .bind(show)
    .bind(query)
    .bind(PAGE + 1)
    .bind((i64::from(page) - 1) * PAGE)
    .bind(schedule::WEAK)
    .fetch_all(&s.pool)
    .await?;
    let more = rows.len() > PAGE as usize;
    rows.truncate(PAGE as usize);
    for row in &mut rows {
        for text in [&mut row.title, &mut row.file] {
            *text = backlog::label(std::mem::take(text));
        }
        row.edition = row.edition.take().map(backlog::label);
        row.reason = row.reason.take().map(backlog::label);
        if let Some(offer) = &mut row.offer {
            offer.0.release = backlog::label(std::mem::take(&mut offer.0.release));
        }
    }
    Ok((
        [(header::CACHE_CONTROL, "private, no-store")],
        Json(SubtitleResults {
            library: id,
            page,
            more,
            rows,
        }),
    ))
}

// By hand ------------------------------------------------------------------------------------------

#[derive(Deserialize, ToSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(super) struct SubtitleSearch {
    library: String,
    /// The video, as the results name it, or else its copy, as the library's subtitles name it.
    #[serde(default)]
    video: Option<String>,
    #[serde(default)]
    copy: Option<String>,
    language: String,
    /// `full`, `sdh` or `forced`.
    form: String,
}

#[derive(Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub(super) struct SubtitleOffers {
    /// The video, which names it to a download.
    video: String,
    title: String,
    season: Option<i32>,
    episodes: Vec<i32>,
    file: String,
    /// The release its score is held against.
    release: String,
    /// Its length and its frame rate, where they are known.
    seconds: Option<f64>,
    fps: Option<f64>,
    /// The best first. Those with a `why` are not taken without asking.
    offers: Vec<SubtitleChoice>,
}

#[derive(Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
struct SubtitleChoice {
    #[serde(flatten)]
    offer: Shown,
    /// The owner can download it.
    takeable: bool,
}

/// Offers listed at most.
const OFFERS: usize = 50;

struct Asked {
    video: VideoRow,
    known: Known,
    want: Want,
    release: String,
    ranked: Vec<Candidate>,
}

/// The video a request by hand names, and the subtitle it wants, or why neither can be.
async fn named(
    s: &AppState,
    body: &SubtitleSearch,
) -> AppResult<Result<(VideoRow, Want), Response>> {
    let want = Want {
        language: body.language.clone(),
        form: body.form.clone(),
    };
    if !schedule::is_language(&want.language) || !schedule::is_form(&want.form) {
        return Err(AppError::bad_request(
            "Choose a language, and full, sdh or forced.",
        ));
    }
    let id = |text: &str| {
        text.parse::<i64>()
            .ok()
            .filter(|n| *n > 0)
            .ok_or_else(|| AppError::bad_request("Choose one video."))
    };
    if !s.config.sync.enabled {
        return Ok(Err(conflict_of(
            "Integration sync is off",
            "Turn on integration sync to search for subtitles.",
        )));
    }
    let video = match (&body.video, &body.copy) {
        (Some(video), None) => {
            let mut conn = s.pool.acquire().await?;
            schedule::video(&mut conn, id(video)?).await?
        }
        (None, Some(copy)) => schedule::of_copy(&s.pool, &body.library, id(copy)?).await?,
        _ => return Err(AppError::bad_request("Choose one video.")),
    };
    let video = video
        .filter(|v| v.library_id == body.library)
        .ok_or_else(|| AppError::not_found("This video is no longer in the library."))?;
    if video.kind == "show" && video.episode().is_none() {
        return Ok(Err(conflict_of(
            "Several episodes in one file",
            "A subtitle is for one episode.",
        )));
    }
    Ok(Ok((video, want)))
}

/// Read the video and ask the provider for everything it has of the wanted subtitle.
async fn look(s: &AppState, body: &SubtitleSearch) -> AppResult<Result<Asked, Response>> {
    let at = s.engines.subtitles.clone();
    let Some((provider, videos)) = at.and_then(|at| Some((at.provider?, at.videos))) else {
        return Ok(Err(conflict_of(
            "Not configured",
            "Set the key and the account of OpenSubtitles.com first.",
        )));
    };
    let (video, want) = match named(s, body).await? {
        Ok(named) => named,
        Err(problem) => return Ok(Err(problem)),
    };
    let (saved, held) = {
        let mut conn = s.pool.acquire().await?;
        (
            schedule::read(&mut conn, &body.library).await?,
            schedule::provider(&mut conn).await?.held(Utc::now()),
        )
    };
    if let Some(why) = held {
        return Ok(Err(conflict_of("No search now", &why)));
    }
    let read = videos.read(&video.path, video.bytes).await;
    schedule::known(
        &s.pool,
        saved.as_ref().filter(|s| s.mode != schedule::OFF),
        &video,
        read.as_ref().map_err(|e| *e),
    )
    .await?;
    let known = match read {
        Ok(known) => known,
        Err(why) => return Ok(Err(conflict_of("Video not read", why))),
    };
    // Those a machine translated are listed too, and marked.
    let found = match find::offers(&*provider, &video, &known, &[&want], true).await {
        Ok(found) => found,
        Err(e) => return Err(AppError::Upstream(note(&s.pool, &e).await?)),
    };
    let mut conn = s.pool.acquire().await?;
    let release = find::release_of(&mut conn, &video).await?;
    let refused: HashSet<i64> = schedule::refused(&mut conn, &video).await?;
    let default = Settings::default();
    let rules = Rules {
        least: saved.as_ref().map_or(default.least, |s| s.least),
        machine: saved.as_ref().map_or(default.machine, |s| s.machine),
    };
    let scored = find::scored(&release, video.edition.as_deref(), &known);
    let ranked = find::rank(&found, &want, &scored, rules, &refused);
    Ok(Ok(Asked {
        video,
        known,
        want,
        release,
        ranked,
    }))
}

/// Look for a subtitle of one video. It downloads nothing and spends nothing of the allowance.
#[utoipa::path(post, path = "/api/v1/acquire/subtitles/search", tag = "acquire",
    request_body = SubtitleSearch,
    responses((status = 200, body = SubtitleOffers), (status = 400, body = ProblemDoc),
        (status = 401, body = ProblemDoc), (status = 403, body = ProblemDoc),
        (status = 404, description = "No such video in the library", body = ProblemDoc),
        (status = 409, description = "It cannot be searched for now", body = ProblemDoc),
        (status = 502, description = "The provider did not answer as expected", body = ProblemDoc)))]
pub(super) async fn search(
    State(s): State<AppState>,
    Extension(caller): Extension<Caller>,
    ApiJson(body): ApiJson<SubtitleSearch>,
) -> AppResult<Response> {
    caller.owner_only("Library subtitles")?;
    let asked = match look(&s, &body).await? {
        Ok(asked) => asked,
        Err(problem) => return Ok(problem),
    };
    let file = asked.video.name().to_string();
    let offers = asked
        .ranked
        .iter()
        .take(OFFERS)
        .map(|c| {
            let mut offer = c.shown();
            offer.release = backlog::label(offer.release);
            SubtitleChoice {
                offer,
                takeable: find::takeable(c),
            }
        })
        .collect();
    Ok((
        [(header::CACHE_CONTROL, "private, no-store")],
        Json(SubtitleOffers {
            video: asked.video.id.to_string(),
            title: backlog::label(asked.video.title),
            season: asked.video.season,
            episodes: asked.video.episodes,
            file: backlog::label(file),
            release: backlog::label(asked.release),
            seconds: asked.known.seconds,
            fps: asked.known.fps,
            offers,
        }),
    )
        .into_response())
}

#[derive(Deserialize, ToSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(super) struct SubtitleTake {
    library: String,
    /// The video, as the search named it.
    video: String,
    language: String,
    /// `full`, `sdh` or `forced`.
    form: String,
    /// The offer's file.
    file: String,
}

#[derive(Serialize, ToSchema)]
pub(super) struct SubtitleTaken {
    /// Its act.
    act: String,
}

/// Download one offered subtitle and write it beside its video. The offer is looked up again first.
/// It spends one download of the provider's account. Not a part of the library's daily limit.
#[utoipa::path(post, path = "/api/v1/acquire/subtitles/take", tag = "acquire",
    request_body = SubtitleTake,
    responses((status = 202, description = "The download is on its way", body = SubtitleTaken),
        (status = 400, body = ProblemDoc),
        (status = 401, body = ProblemDoc), (status = 403, body = ProblemDoc),
        (status = 404, description = "No such video in the library", body = ProblemDoc),
        (status = 409, description = "It cannot be downloaded now", body = ProblemDoc),
        (status = 502, description = "The provider did not answer as expected", body = ProblemDoc)))]
pub(super) async fn take(
    State(s): State<AppState>,
    Extension(caller): Extension<Caller>,
    ApiJson(body): ApiJson<SubtitleTake>,
) -> AppResult<Response> {
    caller.owner_only("Library subtitles")?;
    may(&s).await?;
    if let Some(why) = acts::blocked(&s.engines) {
        return Ok(conflict_of(
            why,
            "In Settings, open Integrations and allow subtitles to be downloaded and written.",
        ));
    }
    let search = SubtitleSearch {
        library: body.library,
        video: Some(body.video),
        copy: None,
        language: body.language,
        form: body.form,
    };
    let asked = match look(&s, &search).await? {
        Ok(asked) => asked,
        Err(problem) => return Ok(problem),
    };
    let chosen = asked
        .ranked
        .iter()
        .find(|c| c.offer.file.to_string() == body.file);
    let Some(chosen) = chosen.filter(|c| find::takeable(c)) else {
        return Ok(conflict_of(
            "No longer offered",
            "Search again and choose another subtitle.",
        ));
    };
    let mut tx = s.journal.begin(&s.pool).await?;
    let act = acts::ask(
        &s.outbox(),
        &mut tx,
        &asked.video,
        &asked.want,
        chosen,
        false,
        &caller.actor(),
    )
    .await?;
    let Some(act) = act else {
        return Ok(conflict_of(
            "On its way",
            "A subtitle for this video is being downloaded.",
        ));
    };
    tx.commit().await?;
    Ok((
        StatusCode::ACCEPTED,
        Json(SubtitleTaken {
            act: act.id.to_string(),
        }),
    )
        .into_response())
}

/// Have a subtitle of one video made from its sound by the Whisper service: in the language spoken,
/// or in English. Not a part of the library's daily limit.
#[utoipa::path(post, path = "/api/v1/acquire/subtitles/make", tag = "acquire",
    request_body = SubtitleSearch,
    responses((status = 202, description = "It is being made", body = SubtitleTaken),
        (status = 400, body = ProblemDoc),
        (status = 401, body = ProblemDoc), (status = 403, body = ProblemDoc),
        (status = 404, description = "No such video in the library", body = ProblemDoc),
        (status = 409, description = "It cannot be made now", body = ProblemDoc)))]
pub(super) async fn make(
    State(s): State<AppState>,
    Extension(caller): Extension<Caller>,
    ApiJson(body): ApiJson<SubtitleSearch>,
) -> AppResult<Response> {
    caller.owner_only("Library subtitles")?;
    may(&s).await?;
    if let Some(why) = making::blocked(&s.engines, Maker::Whisper) {
        return Ok(conflict_of(
            why,
            "Set the address of the Whisper service. In Settings, open Integrations and allow \
             subtitles to be made and written.",
        ));
    }
    if body.form != schedule::FULL {
        return Err(AppError::bad_request(
            "Only a full subtitle can be made from the sound.",
        ));
    }
    let (video, want) = match named(&s, &body).await? {
        Ok(named) => named,
        Err(problem) => return Ok(problem),
    };
    let english = speaks(&want.language, "en") == Some(true);
    let other = video
        .spoken
        .as_deref()
        .is_some_and(|l| speaks(l, &want.language) == Some(false));
    if other && !english {
        return Ok(conflict_of(
            "Another language is spoken",
            "A subtitle can be made in the language spoken, or in English.",
        ));
    }
    asked_for(&s, &caller, Maker::Whisper, &video, &want, english).await
}

/// Have a subtitle of one video translated by the AI service from another one the video has. Not a
/// part of the library's daily limit.
#[utoipa::path(post, path = "/api/v1/acquire/subtitles/translate", tag = "acquire",
    request_body = SubtitleSearch,
    responses((status = 202, description = "It is being translated", body = SubtitleTaken),
        (status = 400, body = ProblemDoc),
        (status = 401, body = ProblemDoc), (status = 403, body = ProblemDoc),
        (status = 404, description = "No such video in the library", body = ProblemDoc),
        (status = 409, description = "It cannot be translated now", body = ProblemDoc)))]
pub(super) async fn translate(
    State(s): State<AppState>,
    Extension(caller): Extension<Caller>,
    ApiJson(body): ApiJson<SubtitleSearch>,
) -> AppResult<Response> {
    caller.owner_only("Library subtitles")?;
    may(&s).await?;
    if let Some(why) = making::blocked(&s.engines, Maker::Ai) {
        return Ok(conflict_of(
            why,
            "Set the address of the AI service. In Settings, open Integrations and allow \
             subtitles to be translated and written.",
        ));
    }
    if body.form != schedule::FULL {
        return Err(AppError::bad_request(
            "Only a full subtitle can be translated.",
        ));
    }
    let (video, want) = match named(&s, &body).await? {
        Ok(named) => named,
        Err(problem) => return Ok(problem),
    };
    let text = video.tracks.iter().flat_map(|t| &t.0).any(|t| {
        let other = |l: &str| speaks(l, &want.language) == Some(false);
        t.text && !t.forced && t.language.as_deref().is_some_and(other)
    });
    if !text {
        return Ok(conflict_of(
            "No text to translate",
            "The video needs a text subtitle in another language. PGS and VobSub are pictures.",
        ));
    }
    asked_for(&s, &caller, Maker::Ai, &video, &want, false).await
}

async fn asked_for(
    s: &AppState,
    caller: &Caller,
    maker: Maker,
    video: &VideoRow,
    want: &Want,
    english: bool,
) -> AppResult<Response> {
    let mut tx = s.journal.begin(&s.pool).await?;
    let actor = caller.actor();
    let act = making::ask(
        &s.outbox(),
        &mut tx,
        maker,
        video,
        want,
        english,
        false,
        &actor,
    )
    .await?;
    let Some(act) = act else {
        return Ok(conflict_of(
            "On its way",
            "A subtitle for this video is being downloaded or made.",
        ));
    };
    tx.commit().await?;
    Ok((
        StatusCode::ACCEPTED,
        Json(SubtitleTaken {
            act: act.id.to_string(),
        }),
    )
        .into_response())
}
