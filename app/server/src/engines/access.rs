//! What Singularr may do with each integration: the platform's access book
//! (`singularr_platform::access`), given the integrations of this configuration and the actions
//! their types declare.

use crate::core::config::{Config, IntegrationType};
use crate::core::outbound::{Allowlist, Grant};
pub use singularr_platform::access::*;
pub use singularr_sdk::ai::{AI, AI_NAME, TRANSLATE_SUBTITLES};
pub use singularr_sdk::subtitles::{DOWNLOAD_SUBTITLES, OPENSUBTITLES, OPENSUBTITLES_NAME};
pub use singularr_sdk::whisper::{MAKE_SUBTITLES, WHISPER, WHISPER_NAME};

/// The actions the adapter of a type declares, as its manifest lists them. None: Singularr can
/// only read the type.
pub fn actions_of(kind: IntegrationType) -> &'static [Action] {
    kind.manifest().actions
}

/// The placement worker as an integration: listed when its socket is configured.
pub const PLACEMENT: &str = "placement";
/// Place a download's file in a library.
pub const PLACE: &str = "place";
/// Replace one exact movie cut or single episode, after an owner's review or by the library's own
/// setting.
pub const REPLACE_IMPORT: &str = "replace-import";
/// Bring the original of a replacement back. Not a switch of its own: whoever may replace may undo.
pub const UNDO_REPLACEMENT: &str = "undo-replacement";

/// Rename a title's files in a library, after an owner's review.
pub const RENAME_FILES: &str = "rename-files";
/// Delete a title's files from a library, after an owner's review.
pub const DELETE_FILES: &str = "delete-files";
/// Move a title's folder to another folder of its library, for the owner or after a flow.
pub const MOVE_FOLDERS: &str = "move-folders";
/// Take one of these back. Not a switch of its own: it needs the one of what it undoes.
pub const UNDO_FILES: &str = "undo-files";
/// Write text subtitles beside the videos of a library, and take away those Singularr wrote.
pub const WRITE_SUBTITLES: &str = "write-subtitles";

/// Put a processed file in the place of the library's file it was made from. The original is kept
/// and can come back.
pub const REPLACE_PROCESSED: &str = "replace-processed";

/// An act on a library's files that only the owner reads and asks for.
pub fn replaces(action: &str) -> bool {
    matches!(
        action,
        REPLACE_IMPORT
            | UNDO_REPLACEMENT
            | RENAME_FILES
            | DELETE_FILES
            | MOVE_FOLDERS
            | UNDO_FILES
            | WRITE_SUBTITLES
            | REPLACE_PROCESSED
    )
}

/// Export a processed recording without removing the original.
pub const EXPORT_RECORDING: &str = "export-recording";
/// Replace a recording and keep the original for recovery.
pub const REPLACE_RECORDING: &str = "replace-recording";
/// Managed processing still requires the manager's `import-file`.
pub const PLACEMENT_ACTIONS: &[Action] = &[
    Action {
        id: PLACE,
        label: "Place a download's file in a library",
    },
    Action {
        id: REPLACE_IMPORT,
        label: "Replace a library's file and keep the original",
    },
    Action {
        id: RENAME_FILES,
        label: "Rename a library's files",
    },
    Action {
        id: DELETE_FILES,
        label: "Delete a library's files and keep them for recovery",
    },
    Action {
        id: MOVE_FOLDERS,
        label: "Move a title's folder to another folder of its library",
    },
    Action {
        id: WRITE_SUBTITLES,
        label: "Write subtitles beside a library's videos",
    },
    Action {
        id: REPLACE_PROCESSED,
        label: "Replace a library's file with its processed version",
    },
    Action {
        id: EXPORT_RECORDING,
        label: "Export recordings to a folder",
    },
    Action {
        id: REPLACE_RECORDING,
        label: "Replace recordings and keep the originals for recovery",
    },
];

/// What the environment lets a connection without a type of its own do. None: the owner's switches
/// decide. An action it does not have is left out, and said.
fn fixed(config: &Config, id: &str, actions: &[Action]) -> Option<Fixed> {
    let given = config.own_access.iter().find(|a| a.id == id)?;
    let grant = match &given.grant {
        Grant::Actions(ids) => {
            let (known, unknown): (Vec<String>, Vec<String>) = ids
                .iter()
                .cloned()
                .partition(|id| actions.iter().any(|a| a.id == id));
            if !unknown.is_empty() {
                tracing::warn!("{} names actions there are none of: {unknown:?}", given.var);
            }
            if known.is_empty() {
                Grant::Read
            } else {
                Grant::Actions(known)
            }
        }
        grant => grant.clone(),
    };
    Some(Fixed {
        grant,
        env: Some(given.var.to_string()),
        file: None,
    })
}

/// The placement worker's entry in the access book, when the configuration names its socket:
/// read-only until the owner chooses actions in Settings, or the environment names them.
pub fn placement(config: &Config) -> Option<Listed> {
    (config.placement_socket.is_some() && config.integration(PLACEMENT).is_none()).then(|| Listed {
        id: PLACEMENT.to_string(),
        name: "Placement worker".to_string(),
        actions: PLACEMENT_ACTIONS,
        fixed: fixed(config, PLACEMENT, PLACEMENT_ACTIONS),
    })
}

const SUBTITLE_ACTIONS: &[Action] = &[Action {
    id: DOWNLOAD_SUBTITLES,
    label: "Download subtitles within the account's daily allowance",
}];
const WHISPER_ACTIONS: &[Action] = &[Action {
    id: MAKE_SUBTITLES,
    label: "Make subtitles from a video's sound",
}];
const AI_ACTIONS: &[Action] = &[Action {
    id: TRANSLATE_SUBTITLES,
    label: "Translate subtitles into another language",
}];

/// The provider of subtitles, when its key and account are set: searched, and nothing downloaded
/// until the owner allows it.
pub fn subtitles(config: &Config) -> Option<Listed> {
    (config.opensubtitles.missing().is_none() && config.integration(OPENSUBTITLES).is_none()).then(
        || Listed {
            id: OPENSUBTITLES.to_string(),
            name: OPENSUBTITLES_NAME.to_string(),
            actions: SUBTITLE_ACTIONS,
            fixed: fixed(config, OPENSUBTITLES, SUBTITLE_ACTIONS),
        },
    )
}

/// The Whisper service, when its address is set: it writes nothing down until the owner allows it. A
/// flow that confirms a language by speech has it named without that.
pub fn whisper(config: &Config) -> Option<Listed> {
    (config.whisper.is_some() && config.integration(WHISPER).is_none()).then(|| Listed {
        id: WHISPER.to_string(),
        name: WHISPER_NAME.to_string(),
        actions: WHISPER_ACTIONS,
        fixed: fixed(config, WHISPER, WHISPER_ACTIONS),
    })
}

/// The AI service, when its address is set: nothing is sent to it until the owner allows it.
pub fn ai(config: &Config) -> Option<Listed> {
    (config.ai.is_some() && config.integration(AI).is_none()).then(|| Listed {
        id: AI.to_string(),
        name: AI_NAME.to_string(),
        actions: AI_ACTIONS,
        fixed: fixed(config, AI, AI_ACTIONS),
    })
}

/// The integrations of a configuration as the access book takes them: their ids and names, the
/// actions their types declare and what the configuration fixes; the placement worker, the provider
/// of subtitles, the Whisper service and the AI service last.
pub fn integrations(config: &Config) -> Vec<Listed> {
    let mut listed = configured(config);
    listed.extend(placement(config));
    listed.extend(subtitles(config));
    listed.extend(whisper(config));
    listed.extend(ai(config));
    listed
}

fn configured(config: &Config) -> Vec<Listed> {
    config
        .integrations
        .iter()
        .map(|i| {
            let actions = actions_of(i.kind);
            let from_file = i.source != "environment";
            if actions.is_empty() && i.access.as_ref().is_some_and(|g| *g != Grant::Read) {
                tracing::warn!(
                    integration = %i.id,
                    "{} says act, and Singularr has no action for a {} integration: it is read",
                    i.access_var,
                    i.kind.as_str()
                );
            }
            Listed {
                id: i.id.clone(),
                name: i.name.clone(),
                actions,
                fixed: i.access.clone().map(|grant| Fixed {
                    grant,
                    env: (!from_file).then(|| i.access_var.clone()),
                    file: config.bootstrap.instance_path.clone().filter(|_| from_file),
                }),
            }
        })
        .collect()
}

/// The book of a configuration, over the switches of its allowlist. Nothing saved is known
/// until [`AccessBook::load`].
pub fn access_book(config: &Config, allow: &Allowlist) -> AccessBook {
    AccessBook::new(integrations(config), allow)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core::outbound::{Access, Calls, Method};
    use serde_json::json;
    use std::collections::BTreeMap;

    const BRIDGE: &str = "http://10.0.0.60:8787";

    fn config(extra: &[(&'static str, &'static str)], file: Option<&str>) -> Config {
        let mut env = BTreeMap::from([
            ("DATABASE_URL", "postgres://x@127.0.0.1:1/x"),
            ("RADARR_URL", "http://10.0.0.61:7878"),
            ("RADARR_API_KEY", "k"),
        ]);
        env.extend(extra.iter().copied());
        Config::with_instance(&env, file.map(|text| ("/srv/instance.toml", text))).unwrap()
    }

    /// The allowlist of a bridge at its address, with the one act it takes.
    fn listed(id: &str) -> Allowlist {
        let mut allow = Allowlist::default();
        allow
            .allow_integration(
                id,
                BRIDGE,
                Calls::default().act("send", Method::Post, "/stage"),
            )
            .unwrap();
        allow
    }

    fn may_stage(allow: &Allowlist) -> bool {
        allow
            .check(Method::Post, &format!("{BRIDGE}/stage"))
            .is_ok()
    }

    #[test]
    fn the_environment_fixes_what_the_worker_and_whisper_may_do() {
        let socket = ("SINGULARR_PLACEMENT_SOCKET", "/run/worker.sock");
        let whisper = ("SINGULARR_WHISPER_URL", "http://10.0.0.72:9001");
        let book = |extra: &[_]| {
            let mut all = vec![socket, whisper];
            all.extend_from_slice(extra);
            access_book(&config(&all, None), &Allowlist::default())
        };
        // Nothing said: read, and the owner's switches decide.
        let open = book(&[]);
        assert!(!open.of(PLACEMENT).fixed() && !open.of(WHISPER).fixed());
        assert_eq!(open.of(PLACEMENT).of(PLACE), Access::Read);

        let given = book(&[
            (
                "SINGULARR_PLACEMENT_ACCESS",
                "place,replace-import,format-disk",
            ),
            ("SINGULARR_WHISPER_ACCESS", "make-subtitles"),
            ("SINGULARR_AI_URL", "http://10.0.0.71:11434/v1"),
            ("SINGULARR_AI_ACCESS", "translate-subtitles"),
        ]);
        let worker = given.of(PLACEMENT);
        assert_eq!(
            worker.fixed_by().as_deref(),
            Some("SINGULARR_PLACEMENT_ACCESS in the environment")
        );
        assert_eq!(worker.of(PLACE), Access::Act);
        assert_eq!(worker.of(REPLACE_IMPORT), Access::Act);
        assert_eq!(worker.of(DELETE_FILES), Access::Read);
        assert_eq!(given.of(WHISPER).of(MAKE_SUBTITLES), Access::Act);
        assert_eq!(given.of(AI).of(TRANSLATE_SUBTITLES), Access::Act);

        // `act` leaves out what has to be named, and a word that is neither gives reading only.
        let act = book(&[("SINGULARR_PLACEMENT_ACCESS", "act")]);
        assert_eq!(act.of(PLACEMENT).of(PLACE), Access::Act);
        assert_eq!(act.of(PLACEMENT).of(DELETE_FILES), Access::Read);
        let wrong = config(&[socket, ("SINGULARR_PLACEMENT_ACCESS", "all of it")], None);
        assert!(
            wrong
                .warnings
                .iter()
                .any(|w| w.contains("SINGULARR_PLACEMENT_ACCESS"))
        );
        let wrong = access_book(&wrong, &Allowlist::default());
        assert!(wrong.of(PLACEMENT).fixed());
        assert_eq!(wrong.of(PLACEMENT).of(PLACE), Access::Read);
    }

    #[test]
    fn only_a_type_whose_adapter_declares_actions_can_act() {
        for &kind in IntegrationType::ALL {
            let actions = actions_of(kind);
            assert_eq!(
                !actions.is_empty(),
                matches!(
                    kind,
                    IntegrationType::Bridge
                        | IntegrationType::Tdarr
                        | IntegrationType::Radarr
                        | IntegrationType::Sonarr
                        | IntegrationType::Qbittorrent
                        | IntegrationType::Transmission
                        | IntegrationType::Deluge
                        | IntegrationType::Sabnzbd
                        | IntegrationType::Nzbget
                        | IntegrationType::Seerr
                        | IntegrationType::Bazarr
                        | IntegrationType::Maintainerr
                        | IntegrationType::Cleanuparr
                        | IntegrationType::Plex
                        | IntegrationType::Jellyfin
                        | IntegrationType::Emby
                ),
                "{}",
                kind.as_str()
            );
        }
        // The managers: search, grab, import a refused download, remove a download, import a
        // processed file; and Radarr's change of a movie.
        let ids = |kind| -> Vec<&str> { actions_of(kind).iter().map(|a| a.id).collect() };
        // A media server: the Native import's scan of a library folder (import part 3).
        for kind in [
            IntegrationType::Plex,
            IntegrationType::Jellyfin,
            IntegrationType::Emby,
        ] {
            assert_eq!(ids(kind), ["scan"]);
        }
        assert_eq!(
            ids(IntegrationType::Radarr),
            [
                "search",
                "grab",
                "import",
                "remove",
                "import-file",
                "edit",
                "import-edit",
                "delete-file",
                "mark-failed",
                "manage-folders",
                "pause-search"
            ]
        );
        assert_eq!(
            ids(IntegrationType::Sonarr),
            [
                "search",
                "grab",
                "import",
                "remove",
                "import-file",
                "pause-search"
            ]
        );
        assert_eq!(ids(IntegrationType::Seerr), ["request", "pause-requests"]);
        // A service Singularr takes a job over from: only its own work off, and on again.
        for kind in [
            IntegrationType::Bazarr,
            IntegrationType::Maintainerr,
            IntegrationType::Cleanuparr,
        ] {
            assert_eq!(ids(kind), ["pause-work"]);
        }
        // The two download clients that add a release.
        assert_eq!(
            ids(IntegrationType::Qbittorrent),
            ["grab", "remove-download"]
        );
        assert_eq!(ids(IntegrationType::Sabnzbd), ["grab"]);
        assert_eq!(
            actions_of(IntegrationType::Bridge),
            &[Action {
                id: "send",
                label: "Send a file to a flow"
            }]
        );
        let state = AccessState::read_only();
        assert!(!state.fixed() && !state.editable() && state.action_views().is_empty());
        assert_eq!(state.fixed_by(), None);
    }

    #[test]
    fn the_access_is_read_by_default_and_the_configuration_fixes_it() {
        // By default: read, and the owner may change it.
        let c = config(&[("BRIDGE_URL", BRIDGE)], None);
        let allow = listed("bridge");
        let book = access_book(&c, &allow);
        let bridge = book.of("bridge");
        assert_eq!((bridge.access, bridge.source), (Access::Read, "default"));
        assert!(bridge.editable() && !bridge.fixed());
        assert_eq!(
            serde_json::to_value(bridge.action_views()).unwrap(),
            json!([{"id": "send", "label": "Send a file to a flow", "access": "read"}])
        );
        assert!(book.acting().is_empty() && !may_stage(&allow));
        // A manager can be acted on and is read until that is allowed; what the configuration
        // does not list is read.
        let radarr = book.of("radarr");
        assert_eq!((radarr.access, radarr.source), (Access::Read, "default"));
        assert!(!radarr.actions.is_empty() && radarr.editable());
        assert_eq!(book.of("nothing"), AccessState::read_only());

        // The environment fixes it, and the host rule lets the act through at once.
        let c = config(&[("BRIDGE_URL", BRIDGE), ("BRIDGE_ACCESS", "act")], None);
        let allow = listed("bridge");
        let book = access_book(&c, &allow);
        let bridge = book.of("bridge");
        assert_eq!(
            (bridge.access, bridge.source, bridge.env.as_deref()),
            (Access::Act, "environment", Some("BRIDGE_ACCESS"))
        );
        assert!(bridge.fixed() && !bridge.editable());
        assert_eq!(
            bridge.fixed_by().as_deref(),
            Some("BRIDGE_ACCESS in the environment")
        );
        assert_eq!(
            book.acting(),
            vec![("bridge".to_string(), "Bridge".to_string())]
        );
        assert!(may_stage(&allow));
        // It can fix reading too.
        let c = config(&[("BRIDGE_URL", BRIDGE), ("BRIDGE_ACCESS", "read")], None);
        let allow = listed("bridge");
        let bridge = access_book(&c, &allow).of("bridge");
        assert_eq!(
            (bridge.access, bridge.source),
            (Access::Read, "environment")
        );
        assert!(!may_stage(&allow));

        // The instance file fixes it for an integration it lists, and is named.
        let file = "[[integration]]\nid = \"bridge\"\ntype = \"bridge\"\nname = \"Bridge\"\nurl = \"http://10.0.0.60:8787\"\naccess = \"act\"\n";
        let c = config(&[], Some(file));
        let allow = listed("bridge");
        let book = access_book(&c, &allow);
        let bridge = book.of("bridge");
        assert_eq!(
            (bridge.access, bridge.source, bridge.file.as_deref()),
            (Access::Act, "file", Some("/srv/instance.toml"))
        );
        assert_eq!(bridge.env, None);
        assert_eq!(
            bridge.fixed_by().as_deref(),
            Some("the instance file /srv/instance.toml")
        );
        assert_eq!(
            book.acting(),
            vec![("bridge".to_string(), "Bridge".to_string())]
        );
        assert!(may_stage(&allow));

        // A fixed blanket grant cannot authorize a Seerr request.
        let c = config(
            &[
                ("SEERR_URL", "http://10.0.0.62:5055"),
                ("SEERR_API_KEY", "k"),
                ("SEERR_ACCESS", "act"),
            ],
            None,
        );
        let book = access_book(&c, &Allowlist::default());
        let seerr = book.of("seerr");
        assert_eq!((seerr.access, seerr.source), (Access::Read, "environment"));
        assert!(book.acting().is_empty());
        // A manager's access is fixed by the environment like any other.
        let c = config(&[("RADARR_ACCESS", "act")], None);
        let book = access_book(&c, &Allowlist::default());
        let radarr = book.of("radarr");
        assert_eq!(
            (radarr.access, radarr.source, radarr.env.as_deref()),
            (Access::Act, "environment", Some("RADARR_ACCESS"))
        );
    }
}
