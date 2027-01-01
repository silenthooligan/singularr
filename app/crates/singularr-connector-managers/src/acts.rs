//! The acts: each manager's actions, the one form of each call and the words of a refusal.
use super::*;

// Searching, importing and acting ----------------------------------------------------------------

/// The paths below the address for the calls beyond GET, each as `calls` declares it.
pub const RELEASE_PATH: &str = "/api/v3/release";
pub const COMMAND_PATH: &str = "/api/v3/command";
/// One item of the queue, by the manager's number of it.
pub(super) const QUEUE_ITEM_PATH: &str = "/api/v3/queue/{id}";
/// One movie's record.
pub(super) const MOVIE_PATH: &str = "/api/v3/movie/{id}";
/// The command that imports files as they are, whatever the manager's rules said of them.
pub(super) const MANUAL_IMPORT: &str = "ManualImport";
/// The managers' import modes, in their words ([`ImportMode`]).
pub const MODES: [&str; 3] = ["auto", "move", "copy"];
pub(super) const FLAGS: &[&str] = &["true", "false"];
/// The most movies or episodes one search command names.
pub const SEARCH_MAX: usize = 50;
/// The most files one import takes, and the most episodes one file holds.
pub(super) const IMPORT_MAX: usize = 100;
pub(super) const FILE_EPISODES_MAX: usize = 100;
/// How long an interactive search may take: it asks every indexer.
pub const SEARCH_TIMEOUT: Duration = Duration::from_secs(120);

/// Paths refused whatever the method, GET included, on both managers: shutting down and
/// restarting, restoring and deleting backups, and any write to a setting
/// (`/config/<part>/<id>`), a quality profile or definition, a custom format, a release or
/// delay profile. Making a backup and updating the manager are commands, and no command passes
/// but the searches and the manual import.
pub const NEVER: [&str; 12] = [
    "/api/v3/system/shutdown",
    "/api/v3/system/restart",
    "/api/v3/system/backup/",
    "/api/v3/config/{any}/{id}",
    "/api/v3/qualityprofile/{id}",
    "/api/v3/qualitydefinition/update",
    "/api/v3/qualitydefinition/{id}",
    "/api/v3/customformat/{id}",
    "/api/v3/customformat/bulk",
    "/api/v3/releaseprofile/{id}",
    "/api/v3/delayprofile/{id}",
    "/api/v3/delayprofile/reorder/{id}",
];
/// Radarr's paths that delete or edit movies or files in bulk. A movie's own record
/// (`/movie/{id}`) takes the declared `edit` alone: no other call but a GET passes there.
pub(super) const NEVER_RADARR: [&str; 3] = [
    "/api/v3/movie/editor",
    "/api/v3/moviefile/bulk",
    "/api/v3/moviefile/editor",
];
/// Sonarr's paths that delete or edit series or files in bulk, an episode's file, and its
/// language profiles. A series' own record (`/series/{id}`) is read when its monitoring moves to
/// a library here; no call beyond that GET is declared, so none passes.
pub(super) const NEVER_SONARR: [&str; 5] = [
    "/api/v3/series/editor",
    "/api/v3/episodefile/{id}",
    "/api/v3/episodefile/bulk",
    "/api/v3/episodefile/editor",
    "/api/v3/languageprofile/{id}",
];

/// The action that imports one processed file into its title, and the one that changes a movie.
pub const IMPORT_FILE: &str = "import-file";
pub const EDIT: &str = "edit";
pub const FOLDERS: &str = "manage-folders";
pub const IMPORT_EDIT: &str = "import-edit";
pub const DELETE_FILE: &str = "delete-file";
pub const MARK_FAILED: &str = "mark-failed";

/// What Singularr can do to Radarr beyond reading it, when the owner allows it. A new action
/// starts read for an integration whose access was saved per action.
pub const RADARR_ACTIONS: &[Action] = &[
    Action {
        id: "search",
        label: "Search for releases",
    },
    Action {
        id: "grab",
        label: "Grab a release",
    },
    Action {
        id: "import",
        label: "Import a refused download",
    },
    Action {
        id: "remove",
        label: "Remove a download",
    },
    Action {
        id: IMPORT_FILE,
        label: "Import a processed file",
    },
    Action {
        id: EDIT,
        label: "Change a movie's profile and folder",
    },
    Action {
        id: IMPORT_EDIT,
        label: "Edit movies from import rules (also requires movie editing)",
    },
    Action {
        id: DELETE_FILE,
        label: "Recycle a movie file from import rules",
    },
    Action {
        id: MARK_FAILED,
        label: "Mark a movie grab as failed from import rules",
    },
    Action {
        id: FOLDERS,
        label: "Add root folders and assign folders to missing movies",
    },
    Action {
        id: PAUSE_SEARCH,
        label: "Turn its own searching off and on",
    },
];

/// What Singularr can do to Sonarr beyond reading it: Radarr's actions but the movie's change.
pub const SONARR_ACTIONS: &[Action] = &[
    Action {
        id: "search",
        label: "Search for releases",
    },
    Action {
        id: "grab",
        label: "Grab a release",
    },
    Action {
        id: "import",
        label: "Import a refused download",
    },
    Action {
        id: "remove",
        label: "Remove a download",
    },
    Action {
        id: IMPORT_FILE,
        label: "Import a processed file",
    },
    Action {
        id: PAUSE_SEARCH,
        label: "Turn its own searching off and on",
    },
];

/// The import modes of a processed file: moved or copied, never the manager's choice.
pub(super) const HANDBACK_MODES: [&str; 2] = ["move", "copy"];
/// The most tags one movie's change sets.
pub(super) const TAGS_MAX: usize = 100;

/// A search command by its name, with only these keys besides the name.
pub(super) fn search_command(name: &str, keys: &[&str]) -> BodyRule {
    let mut members = vec!["name"];
    members.extend_from_slice(keys);
    BodyRule::new().only("", &members).one_of("/name", &[name])
}

/// One file of a manual import, in the fields the manager's import takes for it.
pub(super) fn import_file_rule(kind: ArrKind) -> BodyRule {
    let rule = match kind {
        ArrKind::Radarr => BodyRule::new()
            .only(
                "",
                &[
                    "path",
                    "movieId",
                    "quality",
                    "languages",
                    "releaseGroup",
                    "downloadId",
                    "indexerFlags",
                ],
            )
            .id("/movieId"),
        ArrKind::Sonarr => BodyRule::new()
            .only(
                "",
                &[
                    "path",
                    "seriesId",
                    "episodeIds",
                    "quality",
                    "languages",
                    "releaseGroup",
                    "downloadId",
                    "indexerFlags",
                    "releaseType",
                ],
            )
            .id("/seriesId")
            .ids("/episodeIds", FILE_EPISODES_MAX),
    };
    rule.text("/path")
        .only("/quality", &["quality", "revision"])
        .text("/downloadId")
        .whole("/indexerFlags")
}

/// The one file of a processed file's import: a path, the title's ids, the quality, the
/// languages and the release group (none for an output without one), and no download (which a
/// refused download's import always names).
pub(super) fn processed_file_rule(kind: ArrKind) -> BodyRule {
    let rule = match kind {
        ArrKind::Radarr => BodyRule::new()
            .only(
                "",
                &["path", "movieId", "quality", "languages", "releaseGroup"],
            )
            .id("/movieId"),
        ArrKind::Sonarr => BodyRule::new()
            .only(
                "",
                &[
                    "path",
                    "seriesId",
                    "episodeIds",
                    "quality",
                    "languages",
                    "releaseGroup",
                ],
            )
            .id("/seriesId")
            .ids("/episodeIds", FILE_EPISODES_MAX),
    };
    rule.text("/path")
        .only("/quality", &["quality", "revision"])
}

/// The calls beyond GET the adapter makes, all of them acts ([`RADARR_ACTIONS`]), each in its one
/// form: a grab names a release by its guid and indexer and nothing else; a search is one of
/// the manager's search commands with its ids and nothing else (Radarr `MoviesSearch`; Sonarr
/// `EpisodeSearch`, `SeasonSearch`, `SeriesSearch`); an import is the manual import command
/// with its files and an import mode; a removal is one queue item, with its two choices in the
/// query. Any other command name (a rename, a backup, an update, a refresh) is no listed call.
/// And the paths refused whatever the method ([`NEVER`]).
pub fn calls(kind: ArrKind) -> Calls {
    let grab = BodyRule::new()
        .only("", &["guid", "indexerId"])
        .text("/guid")
        .id("/indexerId");
    let searches = match kind {
        ArrKind::Radarr => {
            vec![search_command("MoviesSearch", &["movieIds"]).ids("/movieIds", SEARCH_MAX)]
        }
        ArrKind::Sonarr => vec![
            search_command("EpisodeSearch", &["episodeIds"]).ids("/episodeIds", SEARCH_MAX),
            search_command("SeasonSearch", &["seriesId", "seasonNumber"])
                .id("/seriesId")
                .whole("/seasonNumber"),
            search_command("SeriesSearch", &["seriesId"]).id("/seriesId"),
        ],
    };
    let import = BodyRule::new()
        .only("", &["name", "files", "importMode"])
        .one_of("/name", &[MANUAL_IMPORT])
        .one_of("/importMode", &MODES)
        .each("/files", IMPORT_MAX, import_file_rule(kind));
    // A processed file: one file, moved or copied.
    let import_file = BodyRule::new()
        .only("", &["name", "files", "importMode"])
        .one_of("/name", &[MANUAL_IMPORT])
        .one_of("/importMode", &HANDBACK_MODES)
        .each("/files", 1, processed_file_rule(kind));
    let rescan = match kind {
        ArrKind::Radarr => search_command("RescanMovie", &["movieId"]).id("/movieId"),
        ArrKind::Sonarr => search_command("RescanSeries", &["seriesId"]).id("/seriesId"),
    };
    let calls = searches
        .into_iter()
        .fold(
            Calls::default().act_with("grab", Method::Post, RELEASE_PATH, grab),
            |calls, rule| calls.act_with("search", Method::Post, COMMAND_PATH, rule),
        )
        .act_with("import", Method::Post, COMMAND_PATH, import)
        .act_with(IMPORT_FILE, Method::Post, COMMAND_PATH, import_file)
        .act_with(IMPORT_FILE, Method::Post, COMMAND_PATH, rescan)
        .act_with(
            PAUSE_SEARCH,
            Method::Put,
            INDEXERS_PATH,
            BodyRule::new()
                .only("", &["ids", "enableRss", "enableAutomaticSearch"])
                .ids("/ids", INDEXERS_MAX)
                .flag("/enableRss")
                .flag("/enableAutomaticSearch"),
        )
        .act_query(
            "remove",
            Method::Delete,
            QUEUE_ITEM_PATH,
            &[
                ("removeFromClient", QueryValue::OneOf(FLAGS)),
                ("blocklist", QueryValue::OneOf(FLAGS)),
            ],
        );
    // A movie's change: its whole record, with its id, profile, folder, tags and monitoring,
    // and whether its files move. What may differ from the record read is held at the send.
    let calls = match kind {
        ArrKind::Radarr => calls
            .act_with(
                FOLDERS,
                Method::Post,
                "/api/v3/rootfolder",
                BodyRule::new().only("", &["path"]).text("/path"),
            )
            .act_with_query(
                EDIT,
                Method::Put,
                MOVIE_PATH,
                BodyRule::new()
                    .id("/id")
                    .id("/qualityProfileId")
                    .text("/path")
                    .text("/rootFolderPath")
                    .flag("/monitored")
                    .scalars("/tags", TAGS_MAX),
                &[("moveFiles", QueryValue::Flag)],
            )
            .act_record(DELETE_FILE, Method::Delete, "/api/v3/moviefile")
            .act_record(MARK_FAILED, Method::Post, "/api/v3/history/failed"),
        ArrKind::Sonarr => calls,
    };
    let titles: &[&str] = match kind {
        ArrKind::Radarr => &NEVER_RADARR,
        ArrKind::Sonarr => &NEVER_SONARR,
    };
    NEVER
        .iter()
        .chain(titles)
        .fold(calls, |calls, path| calls.never(path))
}

/// A quality as the managers take it back: its quality and its revision, nothing else.
pub(super) fn quality_only(q: &Value) -> Value {
    json!({"quality": q.get("quality"), "revision": q.get("revision")})
}

/// One file of a manual import as the command takes it.
pub(super) fn import_file_body(kind: ArrKind, f: &ImportFile) -> Value {
    let mut body = json!({
        "path": f.path,
        "quality": f.quality.as_ref().map(quality_only),
        "languages": f.languages,
        "downloadId": f.download_id,
        "indexerFlags": f.indexer_flags,
    });
    match kind {
        ArrKind::Radarr => body["movieId"] = json!(f.title_id),
        ArrKind::Sonarr => {
            body["seriesId"] = json!(f.title_id);
            body["episodeIds"] = json!(f.episode_ids);
            if let Some(t) = &f.release_type {
                body["releaseType"] = json!(t);
            }
        }
    }
    if let Some(group) = &f.release_group {
        body["releaseGroup"] = json!(group);
    }
    body
}

/// The name of the manager's command an act sends, for a search or an import.
pub fn command_name(act: &ManagerAct) -> Option<&'static str> {
    match act {
        ManagerAct::RescanMovie { .. } => Some("RescanMovie"),
        ManagerAct::RescanSeries { .. } => Some("RescanSeries"),
        ManagerAct::SearchMovies { .. } => Some("MoviesSearch"),
        ManagerAct::SearchEpisodes { .. } => Some("EpisodeSearch"),
        ManagerAct::SearchSeason { .. } => Some("SeasonSearch"),
        ManagerAct::SearchSeries { .. } => Some("SeriesSearch"),
        ManagerAct::Import { .. } | ManagerAct::ImportFile { .. } => Some(MANUAL_IMPORT),
        ManagerAct::Grab { .. } | ManagerAct::Remove { .. } | ManagerAct::Edit { .. } => None,
    }
}

/// The call that makes an act, as [`calls`] declares it: the method, the path (with its query)
/// below the address, and the body. `None` for an act this manager does not take (a movie
/// search on Sonarr).
pub(super) fn act_call(kind: ArrKind, act: &ManagerAct) -> Option<(Method, String, Option<Value>)> {
    let command = |body: Value| Some((Method::Post, COMMAND_PATH.to_string(), Some(body)));
    match (act, kind) {
        (ManagerAct::RescanMovie { movie }, ArrKind::Radarr) => {
            command(json!({"name": "RescanMovie", "movieId": movie}))
        }
        (ManagerAct::RescanSeries { series }, ArrKind::Sonarr) => {
            command(json!({"name": "RescanSeries", "seriesId": series}))
        }
        (ManagerAct::Grab { guid, indexer_id }, _) => Some((
            Method::Post,
            RELEASE_PATH.to_string(),
            Some(json!({"guid": guid, "indexerId": indexer_id})),
        )),
        (ManagerAct::SearchMovies { movies }, ArrKind::Radarr) => {
            command(json!({"name": "MoviesSearch", "movieIds": movies}))
        }
        (ManagerAct::SearchEpisodes { episodes }, ArrKind::Sonarr) => {
            command(json!({"name": "EpisodeSearch", "episodeIds": episodes}))
        }
        (ManagerAct::SearchSeason { series, season }, ArrKind::Sonarr) => {
            command(json!({"name": "SeasonSearch", "seriesId": series, "seasonNumber": season}))
        }
        (ManagerAct::SearchSeries { series }, ArrKind::Sonarr) => {
            command(json!({"name": "SeriesSearch", "seriesId": series}))
        }
        (ManagerAct::Import { files, mode }, kind) => command(json!({
            "name": MANUAL_IMPORT,
            "files": files.iter().map(|f| import_file_body(kind, f)).collect::<Vec<_>>(),
            "importMode": mode.as_str(),
        })),
        (ManagerAct::ImportFile { file, mode }, _) => command(json!({
            "name": MANUAL_IMPORT,
            "files": [file],
            "importMode": mode.as_str(),
        })),
        (
            ManagerAct::Edit {
                movie,
                record,
                move_files,
            },
            ArrKind::Radarr,
        ) => Some((
            Method::Put,
            format!("/api/v3/movie/{movie}?moveFiles={move_files}"),
            Some(record.clone()),
        )),
        (
            ManagerAct::Remove {
                queue_id,
                blocklist,
            },
            _,
        ) => Some((
            Method::Delete,
            format!("/api/v3/queue/{queue_id}?removeFromClient=true&blocklist={blocklist}"),
            None,
        )),
        _ => None,
    }
}

/// What a manager said when it did not take an act: its message, from the shapes it answers
/// with (a text, an object with a message, a list of validation errors).
pub(super) fn refusal_words(res: &OutResponse) -> String {
    let said = serde_json::from_slice::<Value>(&res.body).ok();
    let words = said
        .as_ref()
        .and_then(|v| match v {
            Value::String(s) => Some(s.clone()),
            Value::Array(items) => items.iter().find_map(|i| {
                i.get("errorMessage")
                    .and_then(Value::as_str)
                    .map(str::to_string)
            }),
            Value::Object(_) => ["message", "errorMessage", "description"]
                .iter()
                .find_map(|k| v.get(*k).and_then(Value::as_str).map(str::to_string)),
            _ => None,
        })
        .unwrap_or_else(|| res.text());
    words.trim().chars().take(300).collect()
}

/// How a refused download is imported, from what the queue says of its download client: a
/// torrent goes on seeding from its files, and a client that moves an imported download to a
/// category of its own keeps them too, so both are copied (a hardlink where the file system
/// allows one); a usenet download is moved; anything else is left to the manager.
pub fn import_mode(entry: &QueueEntry) -> ImportMode {
    let protocol = entry.protocol.as_deref().unwrap_or_default();
    if entry.post_import_category || protocol.eq_ignore_ascii_case("torrent") {
        ImportMode::Copy
    } else if protocol.eq_ignore_ascii_case("usenet") {
        ImportMode::Move
    } else {
        ImportMode::Auto
    }
}
