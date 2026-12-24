use super::{
    notification_excerpt, notification_sound_file, notification_text, sound_directory,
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
