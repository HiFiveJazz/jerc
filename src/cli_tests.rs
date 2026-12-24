use super::*;
use clap::error::ErrorKind;

#[test]
fn help_shows_all_options_with_common_flags_first() {
    for flag in ["-h", "--help"] {
        let err = Cli::try_parse_from(["jerc", flag]).unwrap_err();
        assert_eq!(err.kind(), ErrorKind::DisplayHelp);
        let help = err.to_string();
        for option in [
            "-c, --config",
            "-m, --maildir",
            "-n, --name",
            "-v, --version",
        ] {
            assert!(help.contains(option), "missing {option}: {help}");
        }
        for option in [
            "--oauth-login",
            "--oauth-build-info",
            "--oauth-inspect",
            "--oauth-probe",
            "--oauth-probe-smtp-challenge",
            "--discover-email",
            "--discover-provider",
            "--discover-username",
            "--discover-oauth-account",
            "--headless-check",
        ] {
            assert!(help.contains(option), "missing {option}: {help}");
        }
        assert!(!help.contains("--help-all"));
        let order = [
            "-h, --help",
            "-v, --version",
            "-c, --config",
            "-m, --maildir",
            "-n, --name",
        ];
        for pair in order.windows(2) {
            let first = help.find(pair[0]).expect("missing common option");
            let second = help.find(pair[1]).expect("missing common option");
            assert!(
                first < second,
                "{} should appear before {}: {help}",
                pair[0],
                pair[1]
            );
        }
    }
}

#[test]
fn unix_style_entry_points_parse_without_shifting_existing_flags() {
    assert_eq!(
        Cli::try_parse_from(["jerc", "-a", "Personal"])
            .unwrap()
            .account
            .as_deref(),
        Some("Personal")
    );
    assert!(Cli::try_parse_from(["jerc", "--offline"]).unwrap().offline);
    assert!(
        Cli::try_parse_from(["jerc", "--check-config"])
            .unwrap()
            .check_config
    );
    assert_eq!(
        Cli::try_parse_from(["jerc", "a.patch"])
            .unwrap()
            .input
            .as_deref(),
        Some("a.patch")
    );
    assert_eq!(
        Cli::try_parse_from(["jerc", "--draft-patch", "a.patch"])
            .unwrap()
            .draft_patch,
        Some(PathBuf::from("a.patch"))
    );
    assert_eq!(
        Cli::try_parse_from(["jerc", "mailto:a@example.org", "--attach", "a.txt"])
            .unwrap()
            .attach,
        vec![PathBuf::from("a.txt")]
    );
    assert_eq!(
        Cli::try_parse_from(["jerc", "-"]).unwrap().input.as_deref(),
        Some("-")
    );
    assert!(Cli::try_parse_from(["jerc", "--draft-patch", "a.patch", "b.eml"]).is_err());
}

#[test]
fn version_is_available_on_both_short_flags_and_long_flag() {
    for flag in ["-v", "-V", "--version"] {
        let err = Cli::try_parse_from(["jerc", flag]).unwrap_err();
        assert_eq!(err.kind(), ErrorKind::DisplayVersion, "{flag}");
        assert!(err.to_string().contains(env!("CARGO_PKG_VERSION")));
    }
}

#[test]
fn legacy_diagnostics_and_short_options_remain_accepted() {
    // Neither help nor version should be a required option.
    assert!(Cli::try_parse_from(["jerc"]).is_ok());
    assert_eq!(
        Cli::try_parse_from(["jerc", "-c", "custom.toml"])
            .unwrap()
            .config,
        Some(PathBuf::from("custom.toml")),
    );
    assert_eq!(
        Cli::try_parse_from(["jerc", "-m", "Maildir", "-n", "LocalMail"])
            .unwrap()
            .name,
        "LocalMail",
    );
    assert_eq!(
        Cli::try_parse_from(["jerc", "--oauth-probe", "Personal"])
            .unwrap()
            .oauth_probe
            .as_deref(),
        Some("Personal"),
    );
    assert_eq!(
        Cli::try_parse_from(["jerc", "--help-all"])
            .unwrap_err()
            .kind(),
        ErrorKind::UnknownArgument
    );
}
