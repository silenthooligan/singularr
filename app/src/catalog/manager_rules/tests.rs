use super::*;

fn root(profile: &str, path: &str) -> ProfileRoot {
    ProfileRoot {
        profile: profile.into(),
        root: path.into(),
    }
}

fn tag(fact: Fact, value: &str, label: &str) -> TagRule {
    TagRule {
        fact,
        value: value.into(),
        tag: label.into(),
    }
}

fn shadow() -> Settings {
    Settings {
        runtime: Mode::Shadow,
        folder: Mode::Shadow,
        release_tags: Mode::Shadow,
        profiles: vec![root("Cinema", "/movies/")],
        tags: vec![
            tag(Fact::Edition, "Extended", "extended"),
            tag(Fact::ReleaseGroup, "Ridge", "preferred"),
            tag(Fact::Edition, "Special", "preferred"),
        ],
        ..Settings::default()
    }
}

fn short() -> MovieImport<'static> {
    MovieImport {
        runtime_minutes: Some(100),
        duration_ms: Some(DurationMs::Measured(3_000_000)),
        origin: Origin::Grab,
        recycle_bin_confirmed: true,
        ..Default::default()
    }
}

#[test]
fn all_rules_default_to_off_and_can_be_enabled_individually() {
    let off = Rules::new(Settings::default()).unwrap();
    assert_eq!(off.evaluate(&short()), Review::default());
    let only = Rules::new(Settings {
        runtime: Mode::Shadow,
        ..Settings::default()
    })
    .unwrap();
    assert_eq!(
        only.evaluate(&short()),
        Review {
            runtime: Some(Runtime::ShortWouldHold),
            ..Default::default()
        }
    );
}

#[test]
fn compare_integer_milliseconds_at_the_minimum_runtime_and_cutoff() {
    let rules = Rules::new(shadow()).unwrap();
    let mut movie = short();
    for (minutes, duration, expected) in [
        (None, Some(1000), Runtime::MissingRuntime),
        (Some(0), Some(1000), Runtime::MissingRuntime),
        (Some(59), Some(1000), Runtime::BelowMinimum),
        (Some(60), None, Runtime::MissingDuration),
        (Some(60), Some(0), Runtime::MissingDuration),
        (Some(60), Some(2_519_999), Runtime::ShortWouldHold),
        (Some(60), Some(2_520_000), Runtime::LongEnough),
        (Some(60), Some(2_520_001), Runtime::LongEnough),
        (Some(u32::MAX), Some(u64::MAX), Runtime::LongEnough),
    ] {
        movie.runtime_minutes = minutes;
        movie.duration_ms = duration.map(DurationMs::Measured);
        assert_eq!(rules.evaluate(&movie).runtime, Some(expected));
    }
    let rules = Rules::new(Settings {
        minimum_minutes: 30,
        short_percent: 50,
        ..shadow()
    })
    .unwrap();
    movie.runtime_minutes = Some(30);
    movie.duration_ms = Some(DurationMs::Measured(900_000));
    assert_eq!(rules.runtime(&movie), Runtime::LongEnough);
    movie.duration_ms = Some(DurationMs::Measured(899_999));
    assert_eq!(rules.runtime(&movie), Runtime::ShortWouldHold);
}

#[test]
fn a_short_file_without_a_confirmed_grab_and_recycle_bin_is_report_only() {
    let rules = Rules::new(shadow()).unwrap();
    for origin in [
        Origin::Processed,
        Origin::Unknown,
        Origin::NoGrab,
        Origin::Grab,
    ] {
        for confirmed in [true, false] {
            let movie = MovieImport {
                origin,
                recycle_bin_confirmed: confirmed,
                ..short()
            };
            let expected = if confirmed && origin == Origin::Grab {
                Runtime::ShortWouldHold
            } else {
                Runtime::ShortReportOnly(origin)
            };
            assert_eq!(rules.runtime(&movie), expected);
        }
    }
}

#[test]
fn a_profile_root_is_a_folder_boundary_not_a_text_prefix() {
    let rules = Rules::new(shadow()).unwrap();
    let mut movie = MovieImport::default();
    assert_eq!(rules.folder(&movie), Folder::MissingProfile);
    movie.profile = Some("Other");
    assert_eq!(rules.folder(&movie), Folder::Unmapped);
    movie.profile = Some("CINEMA");
    assert_eq!(rules.folder(&movie), Folder::UnknownPath);
    for path in ["/movies", "/movies/", "/movies/Film (2002)", "/movies/a/b"] {
        movie.folder = Some(path);
        assert_eq!(rules.folder(&movie), Folder::Inside);
    }
    movie.folder = Some("/movies-extra/Film (2002)");
    assert_eq!(
        rules.folder(&movie),
        Folder::Outside {
            expected_root: "/movies".into()
        }
    );
    movie.folder = Some("/movies/../other");
    assert_eq!(rules.folder(&movie), Folder::UnknownPath);
}

#[test]
fn tag_changes_are_exact_idempotent_and_leave_other_tags_alone() {
    let rules = Rules::new(shadow()).unwrap();
    let current = vec!["Extended".into(), "personal".into()];
    let mut movie = MovieImport {
        tags: Some(&current),
        release_groups: Observed::known(&["RIDGE"]),
        editions: Observed::known(&["Standard"]),
        ..Default::default()
    };
    let change = rules.evaluate(&movie).tags.unwrap();
    assert_eq!(change.add, ["preferred"]);
    assert_eq!(change.remove, ["extended"]);
    let after = vec!["PREFERRED".into(), "personal".into()];
    movie.tags = Some(&after);
    assert_eq!(rules.tags(&movie), Tags::default());
    movie.release_groups = Observed::known(&["Ridgeway"]);
    assert_eq!(rules.tags(&movie).remove, ["preferred"]);
    movie.editions = Observed::known(&["Special"]);
    assert_eq!(rules.tags(&movie), Tags::default());
    movie.editions = Observed::known(&[]);
    assert_eq!(rules.tags(&movie).remove, ["preferred"]);
}

#[test]
fn incomplete_facts_do_not_remove_tags_or_prevent_a_positive_match() {
    let rules = Rules::new(shadow()).unwrap();
    let current = vec!["Extended".into(), "preferred".into()];
    let mut movie = MovieImport {
        tags: Some(&current),
        ..Default::default()
    };
    let change = rules.tags(&movie);
    assert!(change.remove.is_empty() && change.add.is_empty());
    assert_eq!(change.unknown, ["extended", "preferred"]);
    movie.release_groups = Observed::known(&["Ridge"]);
    movie.tags = Some(&[]);
    let change = rules.tags(&movie);
    assert_eq!(change.add, ["preferred"]);
    assert_eq!(change.unknown, ["extended"]);
    movie.tags = None;
    let change = rules.tags(&movie);
    assert_eq!(change.unknown, ["extended", "preferred"]);
    assert!(change.remove.is_empty() && change.add.is_empty());
}

#[test]
fn invalid_settings_identify_the_field_and_row() {
    let reject = |settings| {
        Rules::new(settings)
            .err()
            .expect("must refuse invalid settings")
    };
    for percent in [0, 100, 101] {
        assert_eq!(
            reject(Settings {
                short_percent: percent,
                ..shadow()
            })
            .field,
            "shortPercent"
        );
    }
    assert_eq!(
        reject(Settings {
            minimum_minutes: 0,
            ..shadow()
        })
        .field,
        "minimumMinutes"
    );
    for path in [
        "",
        "/",
        "relative",
        "/movies/../private",
        "/movies//other",
        "/a/./b",
        "/bad\npath",
        "/a\\b",
        "/<tag>",
    ] {
        let e = reject(Settings {
            profiles: vec![root("Cinema", path)],
            ..shadow()
        });
        assert_eq!((e.field, e.row), ("profiles", Some(1)), "{path}");
    }
    for label in [
        "", "../bad", " fields", "-option", "x\ny", "a,b", "<img>", "a;b", "a/b",
    ] {
        let e = reject(Settings {
            tags: vec![tag(Fact::ReleaseGroup, "Ridge", label)],
            ..shadow()
        });
        assert_eq!((e.field, e.row), ("tags", Some(1)), "{label}");
    }
    let mut settings = shadow();
    settings.profiles.push(root("cinema", "/another"));
    assert_eq!(reject(settings).row, Some(2));
    let mut settings = shadow();
    settings
        .tags
        .push(tag(Fact::ReleaseGroup, "RIDGE", "Preferred"));
    assert_eq!(reject(settings).row, Some(4));
}

#[test]
fn manager_time_is_report_only_and_malformed_clocks_supply_no_evidence() {
    for (clock, ms) in [
        ("1:43:34", 6_214_000),
        ("43:34", 2_614_000),
        ("1:00:00.9", 3_600_900),
        ("00:01.1234567", 1_123),
    ] {
        assert_eq!(
            DurationMs::from_manager(clock),
            Some(DurationMs::Reported(ms))
        );
    }
    for bad in [
        "",
        "0",
        "01:60",
        "-1:02",
        "1:00:01:01",
        "0:60:01",
        "00:00",
        "10:00.",
        "10:00.0x",
        "18446744073709551615:00",
    ] {
        assert_eq!(DurationMs::from_manager(bad), None, "{bad}");
    }
    let movie = MovieImport {
        duration_ms: DurationMs::from_manager("00:01:00"),
        ..short()
    };
    assert_eq!(
        Rules::new(shadow()).unwrap().runtime(&movie),
        Runtime::ShortReportedByManager
    );
}

#[test]
fn one_file_can_match_several_editions_and_one_source_cannot_clear_the_other() {
    let settings = Settings {
        tags: vec![
            tag(Fact::Edition, "Extended", "extended"),
            tag(Fact::Edition, "Open Matte", "open-matte"),
        ],
        ..shadow()
    };
    let rules = Rules::new(settings).unwrap();
    let mut movie = MovieImport {
        tags: Some(&[]),
        editions: Observed::known(&["Open Matte", "Extended", "EXTENDED"]),
        ..Default::default()
    };
    assert_eq!(rules.tags(&movie).add, ["extended", "open-matte"]);
    let owned = vec!["open-matte".into()];
    movie.tags = Some(&owned);
    movie.editions = Observed {
        names: &["Extended"],
        complete: false,
    };
    let proposal = rules.tags(&movie);
    assert_eq!(proposal.add, ["extended"]);
    assert_eq!(proposal.unknown, ["open-matte"]);
    assert!(proposal.remove.is_empty());
    movie.editions = Observed::known(&["Extended", " "]);
    assert!(rules.tags(&movie).remove.is_empty());
    movie.editions = Observed::known(&["Extended"]);
    assert_eq!(rules.tags(&movie).remove, ["open-matte"]);
}

#[test]
fn shadow_requires_a_map_only_for_the_selected_rule() {
    for (field, folder, release_tags) in [
        ("profiles", Mode::Shadow, Mode::Off),
        ("tags", Mode::Off, Mode::Shadow),
    ] {
        let problem = Rules::new(Settings {
            folder,
            release_tags,
            ..Default::default()
        })
        .err()
        .unwrap();
        assert_eq!((problem.field, problem.row), (field, None));
    }
    assert!(
        Rules::new(Settings {
            folder: Mode::Off,
            profiles: vec![],
            ..shadow()
        })
        .is_ok()
    );
    assert!(
        Rules::new(Settings {
            release_tags: Mode::Off,
            tags: vec![],
            ..shadow()
        })
        .is_ok()
    );
}
