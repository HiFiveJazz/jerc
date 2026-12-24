use super::*;

#[test]
fn attachment_picker_is_not_blocked_by_cached_mailbox_verification() {
    use crate::worker::WorkerHandle;
    use std::sync::mpsc::sync_channel;
    let root = tempfile::tempdir().unwrap();
    let (tx, _rx) = sync_channel(8);
    let worker = WorkerHandle::spawn(
        0,
        Box::new(crate::backend::MaildirBackend::new(root.path().into())),
        None,
        None,
        tx,
    );
    let config = crate::config::Config::single_maildir("Local".into(), root.path().to_path_buf());
    let mut app = super::App::new(&config, vec![worker]);
    let raw = b"From: Sender <sender@example.org>\r\nSubject: With files\r\n\r\nbody";
    let id = MessageId("cached-uid".into());
    let message =
        crate::mail::parse_summary(id.clone(), raw, raw.len() as u64, MessageFlags::empty())
            .unwrap();
    let account = app.account_mut().unwrap();
    account.current_mailbox = Some("INBOX".into());
    account.messages = vec![message];
    account.unverified_mailboxes.insert("INBOX".into());
    assert!(account.cached_mailbox_unverified());
    app.open_attachment_picker();
    assert_eq!(app.attachment_pending.as_ref(), Some(&id));
    let request_id = app
        .attachment_pending_request_id
        .expect("queued MIME check");
    assert!(!app.status.text.contains("requires server verification"));
    app.handle_worker_event(crate::worker::WorkerEvent {
        account: 0,
        request_id,
        kind: crate::worker::WorkerEventKind::AttachmentsLoaded {
            mailbox: "INBOX".into(),
            id,
            attachments: vec![crate::model::OutgoingAttachment {
                filename: "readme.txt".into(),
                content_type: "text/plain".into(),
                data: b"contents".to_vec(),
            }],
        },
    });
    assert!(app.attachment_picker_visible);
    assert_eq!(app.attachment_files[0].filename, "readme.txt");
}

#[test]
fn ctrl_a_does_not_open_attachment_browser_for_known_empty_mime() {
    use crate::worker::WorkerHandle;
    use std::sync::mpsc::sync_channel;
    let root = tempfile::tempdir().unwrap();
    let (tx, _rx) = sync_channel(8);
    let worker = WorkerHandle::spawn(
        0,
        Box::new(crate::backend::MaildirBackend::new(root.path().into())),
        None,
        None,
        tx,
    );
    let config = crate::config::Config::single_maildir("Local".into(), root.path().to_path_buf());
    let mut app = super::App::new(&config, vec![worker]);
    let raw = b"From: Sender <sender@example.org>\r\nSubject: No files\r\nContent-Type: text/plain; charset=utf-8\r\n\r\nHello";
    let id = MessageId("empty-attachment-test".into());
    let message =
        crate::mail::parse_summary(id.clone(), raw, raw.len() as u64, MessageFlags::empty())
            .unwrap();
    let body = crate::mail::parse_body(id.clone(), raw).unwrap();
    assert_eq!(body.attachment_count, 0);
    let account = app.account_mut().unwrap();
    account.current_mailbox = Some("INBOX".into());
    account.messages = vec![message];
    account.bodies.insert(id.clone(), body);
    account.unverified_mailboxes.remove("INBOX");
    app.open_attachment_picker();
    assert!(!app.attachment_picker_visible);
    assert!(app.attachment_pending.is_none());
    assert_eq!(app.status.text, "no attachments to preview");

    // If the MIME body is not cached, the worker checks it without
    // opening a blank popup. An empty result leaves the reader visible.
    app.account_mut().unwrap().bodies.clear();
    app.open_attachment_picker();
    assert!(!app.attachment_picker_visible);
    let request_id = app
        .attachment_pending_request_id
        .expect("attachment check queued");
    app.handle_worker_event(crate::worker::WorkerEvent {
        account: 0,
        request_id,
        kind: crate::worker::WorkerEventKind::AttachmentsLoaded {
            mailbox: "INBOX".into(),
            id,
            attachments: Vec::new(),
        },
    });
    assert!(!app.attachment_picker_visible);
    assert!(app.attachment_pending.is_none());
    assert_eq!(app.status.text, "no attachments to preview");
}

#[test]
fn received_attachment_help_is_searchable_and_keeps_viewer_open() {
    use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
    let config: crate::config::Config =
        toml::from_str("[[accounts]]\nname = \"Test\"\nsource = \"maildir:///tmp/mail\"").unwrap();
    let mut app = super::App::new(&config, vec![]);
    app.attachment_picker_visible = true;
    app.handle_key(KeyEvent::new(KeyCode::Char('?'), KeyModifiers::SHIFT));
    assert!(app.help_visible);
    assert!(app.attachment_picker_visible);
    app.handle_key(KeyEvent::new(KeyCode::Char('s'), KeyModifiers::NONE));
    assert_eq!(app.help_query, "s");
    assert!(app.help_matches().iter().any(|&index| {
        super::ATTACHMENT_HELP_ENTRIES[index]
            .description
            .contains("save")
    }));
    app.handle_key(KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE));
    assert!(!app.help_visible);
    assert!(app.attachment_picker_visible);
    app.handle_key(KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE));
    assert!(!app.attachment_picker_visible);
}

#[test]
fn detach_confirmation_can_restore_multiple_attachments() {
    use std::path::PathBuf;
    let config: crate::config::Config = toml::from_str("[ui]\n").unwrap();
    let mut app = super::App::new(&config, vec![]);
    let mut composer = super::Composer::new();
    composer.attachment_paths = ["first.png", "second.pdf", "third.txt"]
        .into_iter()
        .map(PathBuf::from)
        .collect();
    composer.attachment_manager_open = true;
    app.composer = Some(composer);
    app.detach_confirmation = Some(super::DetachConfirmation {
        paths: vec![PathBuf::from("first.png"), PathBuf::from("third.txt")],
        review: super::ReviewScroll::default(),
    });
    app.handle_detach_confirmation_key(crossterm::event::KeyEvent::new(
        crossterm::event::KeyCode::Char('y'),
        crossterm::event::KeyModifiers::NONE,
    ));
    let composer = app.composer.as_mut().unwrap();
    assert_eq!(composer.attachment_paths, vec![PathBuf::from("second.pdf")]);
    composer.undo_managed_attachment();
    composer.undo_managed_attachment();
    assert_eq!(
        composer.attachment_paths,
        vec![
            PathBuf::from("first.png"),
            PathBuf::from("second.pdf"),
            PathBuf::from("third.txt")
        ]
    );
}

#[test]
fn attachment_manager_detach_can_be_undone_in_original_order() {
    let mut composer = Composer::new();
    let a = PathBuf::from("/tmp/a.txt");
    let b = PathBuf::from("/other/place/b.txt");
    let c = PathBuf::from("/tmp/c.txt");
    composer.attachment_paths = vec![a.clone(), b.clone(), c.clone()];
    composer.attachment_manager_selected = 1;
    assert_eq!(composer.remove_managed_attachment(), Some(b.clone()));
    assert_eq!(composer.attachment_paths, vec![a.clone(), c.clone()]);
    assert_eq!(composer.undo_managed_attachment(), Some(b.clone()));
    assert_eq!(composer.attachment_paths, vec![a, b, c]);
    assert_eq!(composer.attachment_manager_selected, 1);
    assert_eq!(composer.undo_managed_attachment(), None);
}

#[test]
fn legacy_attachment_manager_detach_can_be_undone() {
    let mut composer = Composer::new();
    composer.attachments = "/tmp/old-a.txt;/tmp/old-b.txt".to_owned();
    composer.attachment_manager_selected = 0;
    assert_eq!(
        composer.remove_managed_attachment(),
        Some(PathBuf::from("/tmp/old-a.txt"))
    );
    assert_eq!(composer.attachment_count(), 1);
    assert_eq!(
        composer.undo_managed_attachment(),
        Some(PathBuf::from("/tmp/old-a.txt"))
    );
    assert_eq!(composer.attachments, "/tmp/old-a.txt;/tmp/old-b.txt");
}

#[test]
fn smooth_picker_scroll_only_refreshes_preview_at_destination() {
    let temp = tempfile::tempdir().unwrap();
    for index in 0..30 {
        std::fs::write(
            temp.path().join(format!("file-{index:02}.txt")),
            format!("file content {index}"),
        )
        .unwrap();
    }
    let mut picker = super::ComposeFilePicker::open(temp.path().to_path_buf()).unwrap();
    let first = match &picker.preview {
        super::ComposeFilePreview::Text { lines, .. } => lines.clone(),
        other => panic!("expected text, got {other:?}"),
    };
    picker.queue_smooth_scroll(SMOOTH_SCROLL_ROWS);
    assert_eq!(picker.smooth_target, Some(SMOOTH_SCROLL_ROWS as usize));
    // Preview I/O is deferred through every intermediate animation frame.
    for _ in 0..(SMOOTH_SCROLL_ROWS as usize - 1) {
        picker.advance_smooth_scroll();
        assert!(picker.smooth_target.is_some());
        assert!(matches!(&picker.preview,
            super::ComposeFilePreview::Text { lines, .. } if lines == &first));
    }
    picker.advance_smooth_scroll();
    assert_eq!(picker.selected, SMOOTH_SCROLL_ROWS as usize);
    assert!(picker.smooth_target.is_none());
    assert!(matches!(&picker.preview,
        super::ComposeFilePreview::Text { lines, .. } if lines != &first));
}

#[test]
fn picker_has_parent_and_file_preview_and_count_navigation() {
    let temp = tempfile::tempdir().unwrap();
    std::fs::create_dir(temp.path().join("alpha")).unwrap();
    std::fs::write(temp.path().join("hello.txt"), b"hello from jerc").unwrap();
    let mut picker = super::ComposeFilePicker::open(temp.path().to_path_buf()).unwrap();
    let index = picker
        .entries
        .iter()
        .position(|entry| entry.name == "hello.txt")
        .unwrap();
    picker.move_selection(index as isize);
    assert!(matches!(
        picker.preview,
        super::ComposeFilePreview::Text { .. }
    ));
    assert!(!picker.parent_entries.is_empty());
    let mut composer = Composer::new();
    composer.file_picker = Some(picker);
    composer
        .file_picker_key(crossterm::event::KeyCode::Char('g'))
        .unwrap();
    composer
        .file_picker_key(crossterm::event::KeyCode::Char('g'))
        .unwrap();
    assert_eq!(composer.file_picker.as_ref().unwrap().selected, 0);
    composer
        .file_picker_key(crossterm::event::KeyCode::Char('G'))
        .unwrap();
    assert_eq!(composer.file_picker.as_ref().unwrap().selected, index);
}

#[test]
fn picker_handles_semicolon_names_and_restores_selected_files() {
    let temp = tempfile::tempdir().unwrap();
    std::fs::write(temp.path().join("report;v2.txt"), b"attachment test").unwrap();
    std::fs::create_dir(temp.path().join("folder")).unwrap();
    let mut picker = super::ComposeFilePicker::open(temp.path().to_path_buf()).unwrap();
    assert!(picker.entries[0].is_directory);
    let file_index = picker
        .entries
        .iter()
        .position(|entry| entry.name == "report;v2.txt")
        .unwrap();
    picker.selected = file_index;
    let mut composer = Composer::new();
    composer.file_picker = Some(picker);
    composer
        .file_picker_key(crossterm::event::KeyCode::Char(' '))
        .unwrap();
    assert_eq!(composer.attachment_count(), 1);
    let loaded = super::load_compose_attachments("", &composer.attachment_paths).unwrap();
    assert_eq!(loaded[0].filename, "report;v2.txt");
    assert_eq!(loaded[0].data.as_slice(), b"attachment test");
    // Space on the final file does not jump back to the previous item.
    composer.file_picker.as_mut().unwrap().selected = file_index;
    composer
        .file_picker_key(crossterm::event::KeyCode::Char(' '))
        .unwrap();
    assert_eq!(composer.attachment_count(), 0);
}

#[test]
fn picker_visual_range_attaches_files_after_count_motion() {
    let temp = tempfile::tempdir().unwrap();
    for index in 0..7 {
        std::fs::write(temp.path().join(format!("{index}.txt")), b"hi").unwrap();
    }
    let mut composer = Composer::new();
    composer.file_picker = Some(super::ComposeFilePicker::open(temp.path().to_path_buf()).unwrap());
    let key = |ch| crossterm::event::KeyCode::Char(ch);
    composer.file_picker_key(key('v')).unwrap();
    composer.file_picker_key(key('5')).unwrap();
    composer.file_picker_key(key('j')).unwrap();
    assert_eq!(composer.file_picker.as_ref().unwrap().selected, 5);
    assert_eq!(
        composer.file_picker.as_ref().unwrap().visual_anchor,
        Some(0)
    );
    composer
        .file_picker_key(crossterm::event::KeyCode::Enter)
        .unwrap();
    assert_eq!(composer.attachment_count(), 6);
    assert!(
        composer
            .file_picker
            .as_ref()
            .unwrap()
            .visual_anchor
            .is_none()
    );
    // Re-selecting the same range does not add duplicates.
    composer.file_picker_key(key('g')).unwrap();
    composer.file_picker_key(key('g')).unwrap();
    composer.file_picker_key(key('v')).unwrap();
    composer.file_picker_key(key('5')).unwrap();
    composer.file_picker_key(key('j')).unwrap();
    composer
        .file_picker_key(crossterm::event::KeyCode::Enter)
        .unwrap();
    assert_eq!(composer.attachment_count(), 6);
}

#[test]
fn picker_space_advances_and_stays_at_end_and_search_help_is_local() {
    let temp = tempfile::tempdir().unwrap();
    for name in ["a.txt", "b.txt", "c.txt"] {
        std::fs::write(temp.path().join(name), b"ok").unwrap();
    }
    let mut composer = Composer::new();
    composer.file_picker = Some(super::ComposeFilePicker::open(temp.path().to_path_buf()).unwrap());
    let key = |ch| crossterm::event::KeyCode::Char(ch);
    composer.file_picker_key(key(' ')).unwrap();
    assert_eq!(composer.file_picker.as_ref().unwrap().selected, 1);
    composer.file_picker_key(key(' ')).unwrap();
    assert_eq!(composer.file_picker.as_ref().unwrap().selected, 2);
    composer.file_picker_key(key(' ')).unwrap();
    assert_eq!(composer.file_picker.as_ref().unwrap().selected, 2);
    assert_eq!(composer.attachment_count(), 3);
    composer.file_picker_key(key(' ')).unwrap();
    assert_eq!(composer.file_picker.as_ref().unwrap().selected, 2);
    assert_eq!(composer.attachment_count(), 2);
    composer.file_picker_key(key('?')).unwrap();
    composer.file_picker_key(key('v')).unwrap();
    assert!(composer.file_picker.as_ref().unwrap().help_visible);
    assert_eq!(composer.file_picker.as_ref().unwrap().help_query, "v");
    composer
        .file_picker_key(crossterm::event::KeyCode::Esc)
        .unwrap();
    assert!(!composer.file_picker.as_ref().unwrap().help_visible);
    composer.file_picker_key(key('v')).unwrap();
    composer
        .file_picker_key(crossterm::event::KeyCode::Esc)
        .unwrap();
    assert!(
        composer
            .file_picker
            .as_ref()
            .unwrap()
            .visual_anchor
            .is_none()
    );
}

#[test]
fn picker_slash_search_accepts_current_match_and_tab_opens_folder() {
    let temp = tempfile::tempdir().unwrap();
    for name in ["photos-2025", "photos-2026", "notes"] {
        std::fs::create_dir(temp.path().join(name)).unwrap();
    }
    std::fs::write(temp.path().join("photos.txt"), b"hello").unwrap();
    let mut composer = Composer::new();
    composer.file_picker = Some(super::ComposeFilePicker::open(temp.path().to_path_buf()).unwrap());
    let key = |ch| crossterm::event::KeyCode::Char(ch);
    composer.file_picker_key(key('/')).unwrap();
    for ch in "photos".chars() {
        composer.file_picker_key(key(ch)).unwrap();
    }
    let picker = composer.file_picker.as_ref().unwrap();
    assert_eq!(picker.search_matches().len(), 2); // folder results take precedence
    assert_eq!(picker.entries[picker.selected].name, "photos-2025");
    composer
        .file_picker_key(crossterm::event::KeyCode::Down)
        .unwrap();
    let picker = composer.file_picker.as_ref().unwrap();
    assert_eq!(picker.entries[picker.selected].name, "photos-2026");
    composer
        .file_picker_key(crossterm::event::KeyCode::Enter)
        .unwrap();
    let picker = composer.file_picker.as_ref().unwrap();
    assert_eq!(picker.entries[picker.selected].name, "photos-2026");
    assert!(picker.search_query.is_none());
    // Enter should return to normal motion, so l opens the highlighted folder.
    composer.file_picker_key(key('l')).unwrap();
    let picker = composer.file_picker.as_ref().unwrap();
    assert!(picker.directory.ends_with("photos-2026"));
    composer.file_picker_key(key('/')).unwrap();
    composer
        .file_picker_key(crossterm::event::KeyCode::Esc)
        .unwrap();
    assert!(
        composer
            .file_picker
            .as_ref()
            .unwrap()
            .search_query
            .is_none()
    );
    assert!(composer.file_picker.is_some());
}

#[test]
fn picker_visual_x_detaches_multiple_files_without_touching_others() {
    let temp = tempfile::tempdir().unwrap();
    for name in ["a.txt", "b.txt", "c.txt"] {
        std::fs::write(temp.path().join(name), b"ok").unwrap();
    }
    let mut composer = Composer::new();
    composer.file_picker = Some(super::ComposeFilePicker::open(temp.path().to_path_buf()).unwrap());
    let key = |ch| crossterm::event::KeyCode::Char(ch);
    composer.file_picker_key(key('v')).unwrap();
    composer.file_picker_key(key('2')).unwrap();
    composer.file_picker_key(key('j')).unwrap();
    composer
        .file_picker_key(crossterm::event::KeyCode::Enter)
        .unwrap();
    assert_eq!(composer.attachment_count(), 3);
    composer.file_picker_key(key('g')).unwrap();
    composer.file_picker_key(key('g')).unwrap();
    composer.file_picker_key(key('v')).unwrap();
    composer.file_picker_key(key('j')).unwrap();
    composer.file_picker_key(key('x')).unwrap();
    assert_eq!(composer.attachment_count(), 1);
    assert_eq!(composer.attachment_paths[0].file_name().unwrap(), "c.txt");
    assert!(
        composer
            .file_picker
            .as_ref()
            .unwrap()
            .visual_anchor
            .is_none()
    );
}

#[test]
fn picker_visual_space_detaches_only_when_every_file_is_attached() {
    let temp = tempfile::tempdir().unwrap();
    std::fs::create_dir(temp.path().join("0folder")).unwrap();
    for name in ["a.txt", "b.txt", "c.txt"] {
        std::fs::write(temp.path().join(name), b"hello").unwrap();
    }
    let mut composer = Composer::new();
    composer.file_picker = Some(super::ComposeFilePicker::open(temp.path().to_path_buf()).unwrap());
    let key = |ch| crossterm::event::KeyCode::Char(ch);
    assert!(composer.file_picker.as_ref().unwrap().entries[0].is_directory);
    // Attach a and b while selecting a directory too (which must be ignored).
    composer.file_picker_key(key('v')).unwrap();
    composer.file_picker_key(key('2')).unwrap();
    composer.file_picker_key(key('j')).unwrap();
    composer
        .file_picker_key(crossterm::event::KeyCode::Enter)
        .unwrap();
    assert_eq!(composer.attachment_count(), 2);
    composer.file_picker_key(key('g')).unwrap();
    composer.file_picker_key(key('g')).unwrap();
    composer.file_picker_key(key('v')).unwrap();
    composer.file_picker_key(key('2')).unwrap();
    composer.file_picker_key(key('j')).unwrap();
    composer.file_picker_key(key(' ')).unwrap();
    assert_eq!(composer.attachment_count(), 0); // folder is ignored
    assert!(
        composer
            .file_picker
            .as_ref()
            .unwrap()
            .visual_anchor
            .is_none()
    );

    // A mixed range should attach the missing file without detaching an
    // already attached file.
    composer.file_picker_key(key('g')).unwrap();
    composer.file_picker_key(key('g')).unwrap();
    composer.file_picker_key(key('v')).unwrap();
    composer.file_picker_key(key('j')).unwrap();
    composer.file_picker_key(key(' ')).unwrap();
    assert_eq!(composer.attachment_count(), 1); // a.txt only
    composer.file_picker_key(key('g')).unwrap();
    composer.file_picker_key(key('g')).unwrap();
    composer.file_picker_key(key('v')).unwrap();
    composer.file_picker_key(key('2')).unwrap();
    composer.file_picker_key(key('j')).unwrap();
    composer.file_picker_key(key(' ')).unwrap();
    assert_eq!(composer.attachment_count(), 2); // a.txt and b.txt
    assert!(composer.attachment_paths.iter().all(|path| path.is_file()));
}

#[test]
fn picker_pdf_previews_are_deferred_and_stale_results_are_cached_not_displayed() {
    let temp = tempfile::tempdir().unwrap();
    let pdf = temp.path().join("a.pdf");
    let text = temp.path().join("b.txt");
    std::fs::write(&pdf, b"%PDF-1.4\n").unwrap();
    std::fs::write(&text, b"text file").unwrap();
    let mut picker = super::ComposeFilePicker::open(temp.path().to_path_buf()).unwrap();
    assert!(matches!(
        picker.preview,
        super::ComposeFilePreview::Loading(_)
    ));
    assert!(picker.pdf_preview_due.is_some());
    // Navigate away before the debounce expires: no converter was started.
    picker.move_selection(1);
    assert!(picker.pdf_preview_due.is_none());
    assert!(picker.pdf_preview_inflight.is_empty());
    assert!(matches!(
        picker.preview,
        super::ComposeFilePreview::Text { .. }
    ));
    // Pretend an earlier conversion completed while the selection changed.
    picker.pdf_preview_inflight.insert(pdf.clone());
    picker
        .pdf_preview_results
        .lock()
        .unwrap()
        .push_back((pdf.clone(), Ok(vec![7, 8, 9])));
    picker.advance_pdf_preview();
    assert!(matches!(
        picker.preview,
        super::ComposeFilePreview::Text { .. }
    ));
    assert!(picker.pdf_preview_inflight.is_empty());
    picker.move_selection(-1);
    assert!(
        matches!(picker.preview, super::ComposeFilePreview::Image(ref bytes) if bytes == &[7, 8, 9])
    );
    assert!(picker.pdf_preview_due.is_none());
}

#[test]
fn manage_attachments_removes_files_from_unrelated_directories() {
    let mut composer = Composer::new();
    let first = std::path::PathBuf::from("/tmp/one/first.txt");
    let second = std::path::PathBuf::from("/home/example/elsewhere/second.txt");
    composer.attachment_paths = vec![first, second.clone()];
    composer.attachment_manager_selected = 0;
    assert_eq!(
        composer
            .remove_managed_attachment()
            .unwrap()
            .file_name()
            .unwrap(),
        "first.txt"
    );
    assert_eq!(composer.attachment_paths, vec![second]);
    assert_eq!(composer.attachment_manager_selected, 0);
    composer.attachments = "/tmp/legacy/old.txt".to_owned();
    composer.attachment_manager_selected = 1;
    assert_eq!(
        composer
            .remove_managed_attachment()
            .unwrap()
            .file_name()
            .unwrap(),
        "old.txt"
    );
    assert_eq!(composer.attachment_count(), 1);
}

#[test]
fn picker_recognizes_image_files_for_terminal_preview() {
    let temp = tempfile::tempdir().unwrap();
    let mut png = std::io::Cursor::new(Vec::new());
    image::DynamicImage::new_rgb8(1, 1)
        .write_to(&mut png, image::ImageFormat::Png)
        .unwrap();
    std::fs::write(temp.path().join("photo.png"), png.into_inner()).unwrap();
    let picker = super::ComposeFilePicker::open(temp.path().to_path_buf()).unwrap();
    match &picker.preview {
        super::ComposeFilePreview::Image(bytes) => {
            assert!(image::load_from_memory(bytes).is_ok())
        }
        preview => panic!("expected a decodable image, got {preview:?}"),
    }
    assert!(super::compose_image_extension(&temp.path().join("a.WEBP")));
}

#[test]
fn picker_detects_known_source_file_mime_types() {
    let temp = tempfile::tempdir().unwrap();
    for (name, expected) in [
        ("Cargo.toml", "application/toml"),
        ("Cargo.lock", "text/plain"),
        ("lib.rs", "text/plain"),
        ("sample.json", "application/json"),
        ("LICENSE", "text/plain"),
    ] {
        let path = temp.path().join(name);
        std::fs::write(&path, "content").unwrap();
        assert_eq!(
            super::load_compose_file(&path).unwrap().content_type,
            expected
        );
    }
}

#[test]
fn picker_attached_files_are_encoded_as_mime_parts() {
    let temp = tempfile::tempdir().unwrap();
    let file = temp.path().join("hello.txt");
    std::fs::write(&file, b"hello attachment content").unwrap();
    let files = super::load_compose_attachments("", &[file]).unwrap();
    let message = crate::model::OutgoingMessage {
        from: "sender@example.com".to_owned(),
        to: "receiver@example.com".to_owned(),
        cc: String::new(),
        bcc: String::new(),
        subject: "attachment smoke test".to_owned(),
        body: "See the attachment".to_owned(),
        html_body: None,
        attachments: files,
        custom_headers: Vec::new(),
        in_reply_to: None,
        references: Vec::new(),
        forwarded_raw: None,
        openpgp: None,
    };
    let raw = crate::outgoing::build_outgoing(&message, "sender@example.com")
        .unwrap()
        .formatted();
    let wire = String::from_utf8_lossy(&raw);
    assert!(wire.contains("multipart/mixed"));
    assert!(wire.contains("hello.txt"));
    assert!(wire.contains("Content-Disposition: attachment"));
}

#[test]
fn compose_selected_file_paths_survive_postponed_draft_encoding() {
    let mut composer = Composer::new();
    composer
        .attachment_paths
        .push(std::path::PathBuf::from("/tmp/a file.pdf"));
    let bytes = serde_json::to_vec(&composer).unwrap();
    let restored: Composer = serde_json::from_slice(&bytes).unwrap();
    assert_eq!(restored.attachment_paths, composer.attachment_paths);
    assert!(restored.file_picker.is_none());
    assert!(!restored.advanced_headers_open);
}
