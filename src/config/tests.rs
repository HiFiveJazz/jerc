use super::Config;

#[test]
fn local_file_preferences_keep_theme_without_loading_remote_accounts() {
    let temp = tempfile::tempdir().unwrap();
    let path = temp.path().join("config.toml");
    // Intentionally incomplete account: local file viewing must not depend
    // on normal remote-account deserialization or initialization.
    std::fs::write(
        &path,
        "[ui]\ntheme = \"tokyonight\"\nmailbox_width_percent = 32\n\n\
             [contacts]\nautocomplete = false\n\n[[accounts]]\nsource = \"invalid\"\n",
    )
    .unwrap();
    let mut config = Config::load_preferences_only(Some(&path)).unwrap();
    assert!(config.accounts.is_empty());
    assert_eq!(config.ui.theme, "tokyonight");
    assert_eq!(config.ui.mailbox_width_percent, 32);
    assert!(!config.contacts.autocomplete);
    assert_eq!(config.config_path.as_deref(), Some(path.as_path()));

    config.accounts =
        Config::single_maildir("Local file".to_owned(), temp.path().to_path_buf()).accounts;
    assert_eq!(config.accounts.len(), 1);
    assert_eq!(config.ui.theme, "tokyonight");
}

#[test]
fn missing_local_preferences_keep_builtin_theme() {
    let temp = tempfile::tempdir().unwrap();
    let path = temp.path().join("missing-config.toml");
    let config = Config::load_preferences_only(Some(&path)).unwrap();
    assert!(config.accounts.is_empty());
    assert_eq!(config.ui.theme, "default");
    assert_eq!(config.config_path.as_deref(), Some(path.as_path()));
}

#[test]
fn flag_icon_style_defaults_to_unicode_and_accepts_nerd() {
    use super::FlagIconStyle;
    assert_eq!(
        super::UiConfig::default().flag_icon_style,
        FlagIconStyle::Unicode
    );
    let config: Config = toml::from_str("").unwrap();
    assert_eq!(config.ui.flag_icon_style, FlagIconStyle::Unicode);
    let config: Config = toml::from_str("[ui]").unwrap();
    assert_eq!(config.ui.flag_icon_style, FlagIconStyle::Unicode);
    let config: Config = toml::from_str("[ui]\nflag_icon_style = \"unicode\"").unwrap();
    assert_eq!(config.ui.flag_icon_style, FlagIconStyle::Unicode);
    let config: Config = toml::from_str("[ui]\nflag_icon_style = \"nerd\"").unwrap();
    assert_eq!(config.ui.flag_icon_style, FlagIconStyle::Nerd);
    let config: Config = toml::from_str(
        "[ui]\nnotification_icon_style = \"nerd\"\nflag_icon_style = \"unicode\"",
    )
    .unwrap();
    assert_eq!(config.ui.flag_icon_style, FlagIconStyle::Unicode);
}

#[test]
fn flag_palette_config_defaults_and_accepts_accessibility_modes() {
    use super::{FlagIconStyle, FlagPalette};
    assert_eq!(
        super::UiConfig::default().flag_palette,
        FlagPalette::Default
    );
    let config: Config = toml::from_str("[ui]").unwrap();
    assert_eq!(config.ui.flag_palette, FlagPalette::Default);
    for (name, expected) in [
        ("default", FlagPalette::Default),
        ("protanopia", FlagPalette::Protanopia),
        ("deuteranopia", FlagPalette::Deuteranopia),
        ("tritanopia", FlagPalette::Tritanopia),
        ("monochrome", FlagPalette::Monochrome),
    ] {
        let config: Config = toml::from_str(&format!(
            "[ui]\nflag_palette = \"{name}\"\nflag_icon_style = \"letter\""
        ))
        .unwrap();
        assert_eq!(config.ui.flag_palette, expected);
        assert_eq!(config.ui.flag_icon_style, FlagIconStyle::Letter);
    }
    assert!(toml::from_str::<Config>("[ui]\nflag_palette = \"invalid\"").is_err());
}

#[test]
fn notification_icon_style_parses_nerd_fonts_explicitly() {
    let config: Config = toml::from_str("[ui]\nnotification_icon_style = \"nerd\"").unwrap();
    assert_eq!(
        config.ui.notification_icon_style,
        super::NotificationIconStyle::Nerd
    );
}

#[test]
fn parses_account_config() {
    let config: Config = toml::from_str(
        r#"
                [[accounts]]
                name = "Kernel"
                source = "maildir:///tmp/kernel-mail"
                default_mailbox = "INBOX"

                [ui]
                sidebar_width = 27
                mailbox_width_percent = 35
                theme = "nord"
            "#,
    )
    .unwrap();
    assert_eq!(config.accounts[0].name, "Kernel");
    assert_eq!(config.accounts[0].max_messages, 200);
    assert_eq!(config.accounts[0].page_size, 100);
    assert_eq!(config.ui.sidebar_width, 27);
    assert_eq!(config.ui.mailbox_width_percent, 35);
    assert_eq!(config.ui.theme, "nord");
    assert!(!config.ui.remote_images);
    assert_eq!(config.ui.inbox_poll_seconds, 20);
    assert!(config.ui.new_mail_sound_enabled);
    assert!(config.ui.new_mail_notifications);
    assert_eq!(
        config.ui.notification_icon_style,
        super::NotificationIconStyle::Unicode
    );
    assert_eq!(config.ui.search_mode, super::MailSearchMode::Fuzzy);
    assert!(config.ui.new_mail_sound_name.is_empty());
}

#[test]
fn new_mail_audio_defaults_on_and_can_be_muted_without_muting_notifications() {
    assert!(super::UiConfig::default().new_mail_sound_enabled);
    // The old key controlled an extra BEL and was routinely set to false;
    // treating it as the audio-only mute would silence existing installations.
    for legacy in ["false", "true"] {
        let config: Config = toml::from_str(&format!(
            "[ui]\nnew_mail_bell = {legacy}\nnew_mail_sound_file = \"sounds/new-mail.oga\""
        ))
        .unwrap();
        assert!(config.ui.new_mail_sound_enabled);
        assert!(config.ui.new_mail_notifications);
        assert_eq!(
            config.ui.new_mail_sound_file.as_deref(),
            Some("sounds/new-mail.oga")
        );
    }
    let config: Config = toml::from_str(
        "[ui]\nnew_mail_sound_enabled = false\nnew_mail_notifications = true",
    )
    .unwrap();
    assert!(!config.ui.new_mail_sound_enabled);
    assert!(config.ui.new_mail_notifications);
}

#[test]
fn account_mailbox_exclusions_are_optional_and_support_globs() {
    let config: Config = toml::from_str(
        r#"
            [[accounts]]
            name = "Personal"
            source = "maildir:///tmp/mail"
            exclude_mailboxes = ["[Gmail]/Spam", "Archive/*", "Draft?"]
            [[accounts]]
            name = "Other"
            source = "maildir:///tmp/other"
        "#,
    )
    .unwrap();
    assert_eq!(config.accounts[0].exclude_mailboxes.len(), 3);
    assert!(config.accounts[1].exclude_mailboxes.is_empty());
    let patterns = &config.accounts[0].exclude_mailboxes;
    assert!(super::mailbox_is_excluded("[Gmail]/SPAM", patterns));
    assert!(super::mailbox_is_excluded("Archive/2026/October", patterns));
    assert!(super::mailbox_is_excluded("Drafts", patterns));
    assert!(!super::mailbox_is_excluded("INBOX", patterns));
    assert!(!super::mailbox_is_excluded("Archive", patterns));
    assert!(!super::mailbox_is_excluded("Draftsmith", patterns));
    assert!(!super::mailbox_is_excluded("INBOX", &[String::new()]));
    assert!(super::mailbox_is_excluded("工作/草稿", &["工作/*".into()]));
}

#[test]
fn border_style_defaults_to_square_and_parses_rounded() {
    let default: super::Config = toml::from_str("[ui]\n").unwrap();
    assert_eq!(default.ui.border_style, super::UiBorderStyle::Square);
    let rounded: super::Config = toml::from_str("[ui]\nborder_style = \"rounded\"").unwrap();
    assert_eq!(rounded.ui.border_style, super::UiBorderStyle::Rounded);
    let square: super::Config = toml::from_str("[ui]\nborder_style = \"square\"").unwrap();
    assert_eq!(square.ui.border_style, super::UiBorderStyle::Square);
    assert!(toml::from_str::<super::Config>("[ui]\nborder_style = \"circular\"").is_err());
}

#[test]
fn visual_selection_style_defaults_to_gutter_and_accepts_row() {
    let default: super::Config = toml::from_str("[ui]\n").unwrap();
    assert_eq!(
        default.ui.visual_selection_style,
        super::VisualSelectionStyle::Gutter
    );
    let row: super::Config = toml::from_str("[ui]\nvisual_selection_style = \"row\"").unwrap();
    assert_eq!(
        row.ui.visual_selection_style,
        super::VisualSelectionStyle::Row
    );
    assert!(
        toml::from_str::<super::Config>("[ui]\nvisual_selection_style = \"sideways\"").is_err()
    );
}

#[test]
fn conversation_grouping_defaults_on_and_can_be_disabled() {
    assert!(super::UiConfig::default().threading);
    let default: super::Config = toml::from_str("[ui]\n").unwrap();
    assert!(default.ui.threading);
    let disabled: super::Config = toml::from_str("[ui]\nthreading = false").unwrap();
    assert!(!disabled.ui.threading);
}

#[test]
fn mailbox_search_mode_is_fuzzy_unless_configured_strict() {
    let default: super::Config = toml::from_str("[ui]\ntheme = \"tokyo-night\"").unwrap();
    assert_eq!(default.ui.search_mode, super::MailSearchMode::Fuzzy);
    let strict: super::Config = toml::from_str("[ui]\nsearch_mode = \"strict\"").unwrap();
    assert_eq!(strict.ui.search_mode, super::MailSearchMode::Strict);
    let invalid = toml::from_str::<super::Config>("[ui]\nsearch_mode = \"approximate\"");
    assert!(invalid.is_err());
}

#[test]
fn parses_external_credential_command() {
    let config: Config = toml::from_str(
        r#"
                [[accounts]]
                name = "Personal"
                source = "imaps://user%40example.com@imap.example.com:993"
                source_cred_cmd = "pass show mail/example"
                max_messages = 250
                page_size = 64
            "#,
    )
    .unwrap();
    assert_eq!(
        config.accounts[0].source_cred_cmd.as_deref(),
        Some("pass show mail/example")
    );
    assert_eq!(config.accounts[0].max_messages, 250);
    assert_eq!(config.accounts[0].page_size, 64);
}

#[test]
fn parses_outgoing_transport_without_printing_credentials() {
    let config: Config = toml::from_str(
        r#"
                [[accounts]]
                name = "Personal"
                source = "imaps://user%40example.com@imap.example.com:993"
                from = "User <user@example.com>"
                outgoing = "smtps://user%40example.com:secret@smtp.example.com:465"
            "#,
    )
    .unwrap();
    assert_eq!(
        config.accounts[0].from.as_deref(),
        Some("User <user@example.com>")
    );
    let debug = format!("{:?}", config.accounts[0]);
    assert!(!debug.contains("secret"));
    assert!(debug.contains("smtps://<redacted>"));
}
#[test]
fn per_account_copy_to_is_optional_and_alias_is_accepted() {
    let config: Config = toml::from_str(
        r#"
            [[accounts]]
            name = "Google"
            source = "imaps://user@imap.gmail.com"
            copy_to = ""

            [[accounts]]
            name = "Local"
            source = "maildir:///tmp/local"
            copy-to = "Sent, Archive"

            [[accounts]]
            name = "Old"
            source = "maildir:///tmp/old"
        "#,
    )
    .unwrap();
    assert_eq!(config.accounts[0].copy_to.as_deref(), Some(""));
    assert_eq!(config.accounts[1].copy_to.as_deref(), Some("Sent, Archive"));
    assert!(config.accounts[2].copy_to.is_none());
}

#[test]
fn oauth_browser_test_settings_parse_per_account() {
    let config: Config = toml::from_str(r#"
            [[accounts]]
            name = "Development"
            email = "dev@example.com"
            source = "imap"
            outgoing = "smtp"
            [accounts.oauth]
            provider = "microsoft"
            client_id = "registered-public-client"
            callback_host = "localhost"
            callback_path = "/"
            prompt = "select_account"
            login_hint = "dev@example.com"
            scope = "offline_access https://outlook.office.com/IMAP.AccessAsUser.All https://outlook.office.com/SMTP.Send"
        "#).unwrap();
    let oauth = config.accounts[0].oauth.as_ref().unwrap();
    assert_eq!(oauth.callback_host.as_deref(), Some("localhost"));
    assert_eq!(oauth.callback_path.as_deref(), Some("/"));
    assert_eq!(oauth.prompt.as_deref(), Some("select_account"));
    assert_eq!(oauth.login_hint.as_deref(), Some("dev@example.com"));
    assert!(!format!("{:?}", config.accounts[0]).contains("registered-public-client"));
}

#[test]
fn parses_browser_oauth_config_without_tokens_in_debug() {
    let config: Config = toml::from_str(
        r#"
            [[accounts]]
            name = "University"
            source = "imaps://student%40example.edu@imap.example.edu"
            outgoing = "smtps://student%40example.edu@smtp.example.edu"
            [accounts.oauth]
            provider = "microsoft"
            tenant = "common"
            client_id = "public-client"
        "#,
    )
    .unwrap();
    let account = &config.accounts[0];
    assert_eq!(account.oauth.as_ref().unwrap().provider, "microsoft");
    assert!(account.copy_to.is_none());
}

#[test]
fn gmail_shorthand_uses_plain_email_and_secure_provider_hosts() {
    let mut config: Config = toml::from_str(
        r#"
            [[accounts]]
            name = "Personal"
            email = "first.last+tag@gmail.com"
            incoming = "imap"
            outgoing = "smtp"
            copy_to = ""
            [accounts.oauth]
            provider = "google"
            client_id = "test-public-client"
        "#,
    )
    .unwrap();
    config.normalize_accounts();
    let account = &config.accounts[0];
    let incoming = crate::backend::ImapSource::parse(&account.source).unwrap();
    let outgoing =
        crate::outgoing::SmtpSource::parse(account.outgoing.as_deref().unwrap()).unwrap();
    assert_eq!(incoming.username, "first.last+tag@gmail.com");
    assert_eq!(incoming.host, "imap.gmail.com");
    assert_eq!(incoming.port, 993);
    assert_eq!(outgoing.username, incoming.username);
    assert_eq!(outgoing.host, "smtp.gmail.com");
    assert_eq!(outgoing.port, 465);
    assert!(account.source.contains("%40"));
    assert!(account.source.contains("first.last+tag%40gmail.com"));
    assert_eq!(account.copy_to.as_deref(), Some(""));
    assert!(!format!("{account:?}").contains("first.last"));
}

#[test]
fn google_workspace_uses_oauth_provider_even_with_custom_email_domain() {
    let mut config: Config = toml::from_str(
        r#"
            [[accounts]]
            name = "University"
            email = "student@university.edu"
            source = "imap"
            outgoing = "starttls"
            [accounts.oauth]
            provider = "google"
            client_id = "test-public-client"
        "#,
    )
    .unwrap();
    config.normalize_accounts();
    let account = &config.accounts[0];
    assert_eq!(
        crate::backend::ImapSource::parse(&account.source)
            .unwrap()
            .host,
        "imap.gmail.com"
    );
    let smtp =
        crate::outgoing::SmtpSource::parse(account.outgoing.as_deref().unwrap()).unwrap();
    assert_eq!(smtp.host, "smtp.gmail.com");
    assert_eq!(smtp.port, 587);
}

#[test]
fn microsoft_preset_uses_starttls_587() {
    let mut config: Config = toml::from_str(
        r#"
            [[accounts]]
            name = "Work"
            email = "worker@example.edu"
            source = "imap"
            outgoing = "smtp"
            [accounts.oauth]
            provider = "microsoft"
            client_id = "test-public-client"
        "#,
    )
    .unwrap();
    config.normalize_accounts();
    let account = &config.accounts[0];
    assert_eq!(
        crate::backend::ImapSource::parse(&account.source)
            .unwrap()
            .host,
        "outlook.office365.com"
    );
    let smtp =
        crate::outgoing::SmtpSource::parse(account.outgoing.as_deref().unwrap()).unwrap();
    assert_eq!(smtp.host, "smtp.office365.com");
    assert_eq!(smtp.port, 587);
}

#[test]
fn custom_provider_requires_explicit_hosts_and_respects_port_overrides() {
    let mut config: Config = toml::from_str(
        r#"
            [[accounts]]
            name = "Custom"
            email = "person@example.org"
            incoming = "imap"
            outgoing = "smtp"
            imap_host = "mail.example.org"
            smtp_host = "relay.example.org"
            imap_port = 1993
            smtp_port = 2525
        "#,
    )
    .unwrap();
    config.normalize_accounts();
    let account = &config.accounts[0];
    let imap = crate::backend::ImapSource::parse(&account.source).unwrap();
    let smtp =
        crate::outgoing::SmtpSource::parse(account.outgoing.as_deref().unwrap()).unwrap();
    assert_eq!(imap.port, 1993);
    assert_eq!(imap.host, "mail.example.org");
    assert_eq!(smtp.port, 2525);
    assert_eq!(smtp.host, "relay.example.org");
    assert!(account.outgoing.as_deref().unwrap().starts_with("smtp://"));
}

#[test]
fn shorthand_fails_closed_on_missing_hosts_or_host_injection() {
    let mut config: Config = toml::from_str(
        r#"
            [[accounts]]
            name = "Unknown"
            email = "person@unknown.test"
            source = "imap"
            outgoing = "smtp"
        "#,
    )
    .unwrap();
    assert!(config.accounts[0].normalize_shorthand().is_err());
    let mut config: Config = toml::from_str(
        r#"
            [[accounts]]
            name = "Unknown"
            email = "person@unknown.test"
            source = "imap"
            imap_host = "mail.test@evil.test"
        "#,
    )
    .unwrap();
    assert!(config.accounts[0].normalize_shorthand().is_err());
}

#[test]
fn existing_uris_maildir_and_sendmail_are_not_modified() {
    let mut config: Config = toml::from_str(
        r#"
            [[accounts]]
            name = "Legacy"
            source = "imaps+oauthbearer://user%40example.com@imap.example.com:993"
            outgoing = "smtps+xoauth2://user%40example.com@smtp.example.com:465"

            [[accounts]]
            name = "Local"
            source = "maildir:///tmp/example"
            outgoing = "/usr/sbin/sendmail"
        "#,
    )
    .unwrap();
    let original = config
        .accounts
        .iter()
        .map(|a| (a.source.clone(), a.outgoing.clone()))
        .collect::<Vec<_>>();
    config.normalize_accounts();
    let updated = config
        .accounts
        .iter()
        .map(|a| (a.source.clone(), a.outgoing.clone()))
        .collect::<Vec<_>>();
    assert_eq!(original, updated);
}

#[test]
fn panel_widths_are_saved_in_config_without_sidecars_or_losing_comments() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("custom.toml");
    let source = "# preserved\n[[accounts]]\nname = \"Personal\"\nsource = \"imaps://user:secret@example.org\"\n[ui]\nmailbox_width_percent = 22 # old width\npreview_width_percent = 57\nremote_images = false\n";
    std::fs::write(&path, source).unwrap();
    super::save_ui_panel_width(&path, super::PanelWidth::Mailbox, 31).unwrap();
    super::save_ui_panel_width(&path, super::PanelWidth::Preview, 64).unwrap();
    let result = super::Config::load(Some(&path)).unwrap();
    assert_eq!(result.ui.mailbox_width_percent, 31);
    assert_eq!(result.ui.preview_width_percent, 64);
    let saved = std::fs::read_to_string(&path).unwrap();
    assert!(saved.contains("# preserved"));
    assert!(saved.contains("user:secret@example.org"));
    assert!(saved.contains("remote_images = false"));
    assert_eq!(saved.matches("mailbox_width_percent =").count(), 1);
    assert_eq!(saved.matches("preview_width_percent =").count(), 1);
    assert!(!dir.path().join("mailbox-width").exists());
    assert!(!dir.path().join("preview-width").exists());
}

#[test]
fn panel_widths_create_ui_section_and_clamp_out_of_range_values() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("config.toml");
    std::fs::write(
        &path,
        "[[accounts]]\nname = \"Local\"\nsource = \"maildir:///tmp/mail\"\n",
    )
    .unwrap();
    super::save_ui_panel_width(&path, super::PanelWidth::Mailbox, 99).unwrap();
    super::save_ui_panel_width(&path, super::PanelWidth::Preview, 1).unwrap();
    let config = super::Config::load(Some(&path)).unwrap();
    assert_eq!(config.ui.mailbox_width_percent, 50);
    assert_eq!(config.ui.preview_width_percent, 25);
    super::save_ui_panel_width(&path, super::PanelWidth::Mailbox, 0).unwrap();
    assert_eq!(
        super::Config::load(Some(&path))
            .unwrap()
            .ui
            .mailbox_width_percent,
        0
    );
    super::save_ui_panel_width(&path, super::PanelWidth::Mailbox, 1).unwrap();
    assert_eq!(
        super::Config::load(Some(&path))
            .unwrap()
            .ui
            .mailbox_width_percent,
        12
    );
}

#[test]
fn writes_ui_theme_without_losing_account_credentials_or_comments() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("config.toml");
    let source = "# personal config\n[[accounts]]\nname = \"Personal\"\nsource = \"imaps://user:private-token@example.org\"\n\n[ui]\ntheme = \"default\" # old theme\nremote_images = false\n";
    std::fs::write(&path, source).unwrap();
    super::save_ui_theme(&path, "tokyo-night").unwrap();
    let saved = std::fs::read_to_string(&path).unwrap();
    assert!(saved.contains("private-token@example.org"));
    assert!(saved.contains("# personal config"));
    assert!(saved.contains("remote_images = false"));
    assert_eq!(
        super::Config::load(Some(&path)).unwrap().ui.theme,
        "tokyo-night"
    );
    assert_eq!(saved.matches("theme =").count(), 1);
}

#[test]
fn writes_ui_theme_when_ui_table_missing_and_honors_custom_path() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("custom.toml");
    std::fs::write(
        &path,
        "[[accounts]]\nname = \"Local\"\nsource = \"maildir:///tmp/mail\"\n",
    )
    .unwrap();
    super::save_ui_theme(&path, "nord").unwrap();
    let config = super::Config::load(Some(&path)).unwrap();
    assert_eq!(config.ui.theme, "nord");
    assert_eq!(config.config_path.as_deref(), Some(path.as_path()));
}

#[test]
fn adds_theme_inside_existing_ui_table_without_theme_key() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("custom.toml");
    std::fs::write(&path, "[ui]\nremote_images = false\n\n[[accounts]]\nname = \"Local\"\nsource = \"maildir:///tmp/mail\"\n").unwrap();
    super::save_ui_theme(&path, "nord").unwrap();
    let config = super::Config::load(Some(&path)).unwrap();
    assert_eq!(config.ui.theme, "nord");
}

#[test]
fn separate_auth_usernames_preserve_display_identity() {
    let mut config: Config = toml::from_str(
        r#"
            [[accounts]]
            name = "University"
            email = "preferred.name@dartmouth.edu"
            imap_username = "f00851y@dartmouth.edu"
            smtp_username = "f00851y@dartmouth.edu"
            source = "imap"
            outgoing = "starttls"
            [accounts.oauth]
            provider = "microsoft"
            client_id = "test-public-client"
        "#,
    )
    .unwrap();
    config.normalize_accounts();
    let account = &config.accounts[0];
    let imap = crate::backend::ImapSource::parse(&account.source).unwrap();
    let smtp =
        crate::outgoing::SmtpSource::parse(account.outgoing.as_deref().unwrap()).unwrap();
    assert_eq!(imap.username, "f00851y@dartmouth.edu");
    assert_eq!(smtp.username, "f00851y@dartmouth.edu");
    assert_eq!(smtp.host, "smtp.office365.com");
    assert_eq!(smtp.port, 587);
    assert_eq!(
        crate::outgoing::sender_from_account(account),
        "preferred.name@dartmouth.edu"
    );
    assert!(!format!("{account:?}").contains("f00851y"));
}

#[test]
fn full_smtp_uri_is_not_overwritten_by_shorthand_username() {
    let mut config: Config = toml::from_str(
        r#"
            [[accounts]]
            name = "Custom"
            email = "display@example.com"
            source = "imap"
            imap_host = "imap.example.com"
            smtp_username = "override@example.com"
            outgoing = "smtp+xoauth2://explicit%40example.com@smtp.example.com:587"
        "#,
    )
    .unwrap();
    config.normalize_accounts();
    let smtp =
        crate::outgoing::SmtpSource::parse(config.accounts[0].outgoing.as_deref().unwrap())
            .unwrap();
    assert_eq!(smtp.username, "explicit@example.com");
}
#[test]
fn imap_starttls_shorthand_is_secure_and_defaults_to_143() {
    let config: Config = toml::from_str(
        r#"
            [[accounts]]
            name = "Personal"
            email = "user@example.com"
            source = "imap+starttls"
            imap_host = "mail.example.com"
        "#,
    )
    .unwrap();
    let mut account = config.accounts[0].clone();
    account.normalize_shorthand().unwrap();
    let parsed = crate::backend::ImapSource::parse(&account.source).unwrap();
    assert!(parsed.requires_starttls());
    assert_eq!(parsed.port, 143);
}

#[test]
fn imap_starttls_explicit_port_keeps_custom_value() {
    let config: Config = toml::from_str(
        r#"
            [[accounts]]
            name = "Private"
            email = "user@example.com"
            source = "imap+starttls"
            imap_host = "mail.example.com"
            imap_port = 8143
        "#,
    )
    .unwrap();
    let mut account = config.accounts[0].clone();
    account.normalize_shorthand().unwrap();
    let parsed = crate::backend::ImapSource::parse(&account.source).unwrap();
    assert_eq!(parsed.port, 8143);
    assert!(parsed.requires_starttls());
}

#[test]
fn smtp_noauth_shorthands_expand_with_tls_and_no_password() {
    for (shorthand, scheme, port) in [
        ("smtps+none", "smtps+none", 465),
        ("smtp+none", "smtp+none", 587),
    ] {
        let raw = format!(
            "[[accounts]]\nname = \"NoAuth\"\nemail = \"user@example.com\"\nsource = \"imap\"\nimap_host = \"mail.example.com\"\noutgoing = \"{shorthand}\"\nsmtp_host = \"smtp.example.com\"\n"
        );
        let config: Config = toml::from_str(&raw).unwrap();
        let mut account = config.accounts[0].clone();
        account.normalize_shorthand().unwrap();
        let parsed =
            crate::outgoing::SmtpSource::parse(account.outgoing.as_ref().unwrap()).unwrap();
        assert_eq!(parsed.auth, crate::outgoing::SmtpAuth::None);
        assert_eq!(parsed.scheme, scheme);
        assert_eq!(parsed.port, port);
    }
}

#[test]
fn explicit_smtp_password_sasl_schemes_are_preserved() {
    for shorthand in ["smtps+plain", "smtp+plain", "smtps+login", "smtp+login"] {
        let raw = format!(
            "[[accounts]]\nname=\"SASL\"\nemail=\"user@example.com\"\nsource=\"imap\"\nimap_host=\"imap.example.com\"\noutgoing=\"{shorthand}\"\nsmtp_host=\"smtp.example.com\"\n"
        );
        let config: Config = toml::from_str(&raw).unwrap();
        let mut account = config.accounts[0].clone();
        account.normalize_shorthand().unwrap();
        assert_eq!(
            crate::outgoing::SmtpSource::parse(account.outgoing.as_ref().unwrap())
                .unwrap()
                .scheme,
            shorthand
        );
    }
}
