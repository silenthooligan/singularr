//! Initial eligibility for a Native search or grab. A background job uses the current
//! definition. An interactive command also pins the revision the owner saw.
//!
//! A match identifies the profile to evaluate. It grants no permission to send, and
//! does not replace the revision, policy and file checks after discovery.

use crate::catalog::{configuration::Mode, defined::DefinedLibrary, model::TitleKind};
use singularr_core::policy::{Lane, Policy};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Block {
    Changed,
    NotNative,
    WrongKind,
    ProfileUnavailable,
}

pub(crate) fn profile<'p>(
    library: &DefinedLibrary,
    revision: Option<i64>,
    kind: TitleKind,
    policy: &'p Policy,
) -> Result<&'p Lane, Block> {
    if library.archived || revision.is_some_and(|r| r != library.revision) {
        return Err(Block::Changed);
    }
    let choices = &library.definition.choices;
    if choices.mode != Mode::Native {
        return Err(Block::NotNative);
    }
    if library.definition.kind != kind.as_str() {
        return Err(Block::WrongKind);
    }
    choices
        .profile
        .as_deref()
        .and_then(|id| policy.lane(id))
        .ok_or(Block::ProfileUnavailable)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::catalog::{configuration::Choices, defined::LibraryDefinition};
    use crate::policy::ActivePolicy;

    fn library(kind: &str, profile: &str) -> DefinedLibrary {
        DefinedLibrary {
            id: "test".into(),
            revision: 4,
            archived: false,
            definition: LibraryDefinition {
                kind: kind.into(),
                choices: Choices {
                    display_name: None,
                    mode: Mode::Native,
                    manager: None,
                    profile: Some(profile.into()),
                    visible: true,
                },
                destinations: vec![],
                plex_source: None,
                download_category: None,
                import_mode: None,
            },
        }
    }

    #[test]
    fn the_same_profile_serves_interactive_and_background_work() {
        let policy = ActivePolicy::builtin();
        for (kind, id) in [
            (TitleKind::Movie, "movies-hd"),
            (TitleKind::Show, "shows-hd"),
        ] {
            let mut l = library(kind.as_str(), id);
            for revision in [Some(4), None] {
                let lane = profile(&l, revision, kind, &policy.policy).unwrap();
                assert_eq!(lane.id, id);
            }
            for missing in [None, Some("removed".into())] {
                l.definition.choices.profile = missing;
                for revision in [Some(4), None] {
                    assert_eq!(
                        profile(&l, revision, kind, &policy.policy).err(),
                        Some(Block::ProfileUnavailable)
                    );
                }
            }
        }
    }

    #[test]
    fn only_the_requested_media_kind_can_match() {
        let policy = ActivePolicy::builtin();
        for source in ["movie", "show", "music", "homevideo", "video", "", "other"] {
            let l = library(source, "movies-hd");
            for kind in [TitleKind::Movie, TitleKind::Show] {
                if source != kind.as_str() {
                    for revision in [Some(4), None] {
                        assert_eq!(
                            profile(&l, revision, kind, &policy.policy).err(),
                            Some(Block::WrongKind)
                        );
                    }
                }
            }
        }
    }

    #[test]
    fn a_changed_or_unmanaged_library_stops_before_profile_lookup() {
        let policy = ActivePolicy::builtin();
        let mut l = library("movie", "removed");
        let reason = |l: &DefinedLibrary, revision| {
            profile(l, revision, TitleKind::Movie, &policy.policy).err()
        };
        for mode in [Mode::Connected, Mode::Catalog, Mode::Discovery] {
            l.definition.choices.mode = mode;
            assert_eq!(reason(&l, Some(3)), Some(Block::Changed));
            assert_eq!(reason(&l, Some(4)), Some(Block::NotNative));
            assert_eq!(reason(&l, None), Some(Block::NotNative));
        }
        l.definition.choices.mode = Mode::Native;
        l.archived = true;
        assert_eq!(reason(&l, None), Some(Block::Changed));
        assert_eq!(reason(&l, Some(4)), Some(Block::Changed));
    }
}
