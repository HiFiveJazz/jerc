use super::{
    dispatch_notification_audio, notification_excerpt, notification_sound_file,
    notification_sound_hint, notification_text, sound_directory,
};
use crate::app::NewMailNotice;

#[test]
fn sound_discovery_is_config_relative_deterministic_and_optional() {
    let root = tempfile::tempdir().unwrap();
    let config = root.path().join("config.toml");
    let sounds = sound_directory(&config);
    assert!(notification_sound_file(&config, None).is_none());
    std::fs::create_dir_all(&sounds).unwrap();
    std::fs::write(sounds.join("ignored.txt"), b"not audio").unwrap();
    assert!(notification_sound_file(&config, None).is_none());
    let other = sounds.join("a.ogg");
    std::fs::write(&other, b"fixture").unwrap();
    assert_eq!(notification_sound_file(&config, None), Some(other.clone()));
    let preferred = sounds.join("new-mail.oga");
    std::fs::write(&preferred, b"fixture").unwrap();
    assert_eq!(notification_sound_file(&config, None), Some(preferred));
    assert_eq!(
        notification_sound_file(&config, Some("sounds/a.ogg")),
        Some(other.clone())
    );
    assert_eq!(
        notification_sound_file(&config, Some(other.to_str().unwrap())),
        Some(other)
    );
    assert!(notification_sound_file(&config, Some("missing.oga")).is_none());
}

#[test]
fn includes_sender_subject_and_body_without_newlines_from_content() {
    let notice = NewMailNotice {
        account: "University".into(),
        count: 2,
        sender: "Professor\nSmith".into(),
        subject: "Office hours".into(),
        excerpt: "Please   review\n the notes.".into(),
    };
    let (title, body) = notification_text(&notice);
    assert_eq!(title, "Office hours");
    assert!(body.contains("From: Professor Smith"));
    assert!(body.contains("Please review the notes."));
    assert!(body.contains("+1 more"));
}

#[test]
fn generic_notification_reports_the_full_count() {
    let notice = NewMailNotice {
        account: "University".into(),
        count: 3,
        sender: String::new(),
        subject: String::new(),
        excerpt: String::new(),
    };
    let (title, body) = notification_text(&notice);
    assert_eq!(title, "New email · University");
    assert_eq!(body, "3 new message(s) in University");
}

#[test]
fn long_preview_is_bounded_by_chars() {
    assert!(notification_excerpt(&"界".repeat(240), 180).chars().count() <= 181);
}

// Exercise the production dispatch path with deterministic fake process
// launches. No desktop session, real audio, PATH changes or external commands.
fn audio_actions(
    enabled: bool,
    sound_name: &str,
    has_file: bool,
    player_starts: bool,
    desktop_starts: bool,
) -> Vec<String> {
    let mut actions = Vec::new();
    let bell = dispatch_notification_audio(
        &mut actions,
        enabled,
        sound_name,
        has_file.then_some(std::path::Path::new("new-mail.oga")),
        |actions, _| {
            actions.push("play-file".to_owned());
            player_starts
        },
        |actions, sound| {
            actions.push(notification_sound_hint(sound));
            desktop_starts
        },
    );
    if bell {
        actions.push("terminal-bell".to_owned());
    }
    actions
}

#[test]
fn muted_audio_sends_silent_banner_without_file_theme_or_bell() {
    for has_file in [false, true] {
        for sound_name in ["", "message-new-email"] {
            for desktop_starts in [false, true] {
                assert_eq!(
                    audio_actions(false, sound_name, has_file, true, desktop_starts),
                    ["boolean:suppress-sound:true"]
                );
            }
        }
    }
}

#[test]
fn custom_audio_wins_over_theme_and_bell_even_if_desktop_launch_fails() {
    for desktop_starts in [false, true] {
        for sound_name in ["", "message-new-email"] {
            assert_eq!(
                audio_actions(true, sound_name, true, true, desktop_starts),
                ["play-file", "boolean:suppress-sound:true"]
            );
        }
    }
}

#[test]
fn theme_is_used_only_when_custom_audio_cannot_be_launched() {
    assert_eq!(
        audio_actions(true, "message-new-email", true, false, true),
        ["play-file", "string:sound-name:message-new-email"]
    );
    assert_eq!(
        audio_actions(true, "message-new-email", false, false, true),
        ["string:sound-name:message-new-email"]
    );
}

#[test]
fn terminal_bell_is_the_last_resort_and_does_not_request_desktop_audio() {
    assert_eq!(
        audio_actions(true, "", false, false, true),
        ["boolean:suppress-sound:true", "terminal-bell"]
    );
    assert_eq!(
        audio_actions(true, "", true, false, true),
        ["play-file", "boolean:suppress-sound:true", "terminal-bell"]
    );
    assert_eq!(
        audio_actions(true, "message-new-email", true, false, false),
        [
            "play-file",
            "string:sound-name:message-new-email",
            "terminal-bell"
        ]
    );
}
