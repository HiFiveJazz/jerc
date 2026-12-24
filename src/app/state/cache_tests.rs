use super::test_support::local_account_fixture;
use super::*;

#[test]
fn nearby_previews_favor_direction_with_bounded_normal_and_fast_windows() {
    assert_eq!(
        preview_neighbor_positions(5, 10, 1, false),
        vec![6, 7, 8, 9, 4, 3, 2, 1, 0]
    );
    assert_eq!(
        preview_neighbor_positions(5, 10, -1, false),
        vec![4, 3, 2, 1, 0, 6, 7, 8, 9]
    );
    let normal = preview_neighbor_positions(50, 200, 1, false);
    assert_eq!(&normal[..12], &(51..=62).collect::<Vec<_>>());
    assert_eq!(&normal[12..], &(44..=49).rev().collect::<Vec<_>>());
    assert_eq!(normal.len(), 18);
    let fast = preview_neighbor_positions(50, 200, -1, true);
    assert_eq!(&fast[..22], &(28..=49).rev().collect::<Vec<_>>());
    assert_eq!(&fast[22..], &(51..=58).collect::<Vec<_>>());
    assert_eq!(fast.len(), 30);
    assert_eq!(preview_neighbor_positions(0, 3, 1, false), vec![1, 2]);
    assert_eq!(preview_neighbor_positions(2, 3, -1, false), vec![1, 0]);
    assert!(preview_neighbor_positions(3, 3, 1, false).is_empty());
    assert!(preview_neighbor_positions(0, 0, -1, true).is_empty());
}

#[test]
fn smooth_scroll_prefetches_immediate_rows_then_destination_without_duplicates() {
    let positions = preview_travel_positions(5, 27, 100);
    assert_eq!(&positions[..7], &[5, 6, 7, 8, 27, 26, 28]);
    assert_eq!(
        positions.len(),
        positions
            .iter()
            .copied()
            .collect::<std::collections::HashSet<_>>()
            .len()
    );
    let backwards = preview_travel_positions(30, 8, 100);
    assert_eq!(&backwards[..7], &[30, 29, 28, 27, 8, 9, 7]);
    assert!(preview_travel_positions(100, 0, 100).is_empty());
    assert!(preview_travel_positions(0, 100, 100).is_empty());
    assert_eq!(preview_travel_positions(0, 0, 1), vec![0]);
}

#[test]
fn preview_size_budget_accounts_for_decoded_html_and_plain_text() {
    use super::preview_body_bytes;
    use crate::model::{HtmlLine, HtmlSpan, HtmlSpanStyle, MessageBody};
    let body = MessageBody {
        id: MessageId("test".into()),
        plain_text: Some("plain".into()),
        plain_fallback: None,
        html_source: Some("<p>html</p>".into()),
        html_text: Some("html".into()),
        html_lines: Some(std::sync::Arc::new(vec![HtmlLine {
            spans: vec![HtmlSpan {
                text: "rich".into(),
                style: HtmlSpanStyle {
                    link: Some("https://example.org".into()),
                    ..Default::default()
                },
            }],
        }])),
        html_renderer: None,
        openpgp: false,
        signature: Default::default(),
        html_render_width: 80,
        attachment_count: 0,
        attachment_names: Vec::new(),
    };
    assert_eq!(preview_body_bytes(&body), 5 + 11 + 4 + 4 + 19);
}

#[test]
fn cache_invalidation_forgets_lru_but_preserves_last_known_folder_counts() {
    let (_root, mut app) = local_account_fixture();
    let account = app.account_mut().unwrap();
    let empty = crate::cache::CachedMailbox {
        thread_messages: Vec::new(),
        messages: Vec::new(),
        bodies: std::collections::HashMap::new(),
        message_index: 0,
        message_view_offset: 0,
        next_page_offset: 0,
        has_more: false,
        identity: Some(CacheIdentity::Imap(9)),
        uid_next: Some(10),
    };
    account.remember_mailbox("Drafts".into(), empty.clone());
    account.remember_mailbox("Sent".into(), empty);
    assert_eq!(account.warm_folder_order.len(), 2);
    account.current_mailbox = Some("INBOX".into());
    let mut draft = crate::model::Mailbox::new("Drafts", crate::model::MailboxRole::Drafts);
    draft.counts_known = true;
    draft.total = 7;
    draft.unread = 3;
    account.mailboxes.push(draft);

    account.forget_cached_folder("Drafts");
    assert!(!account.mailbox_cache.contains_key("Drafts"));
    assert_eq!(
        account
            .warm_folder_order
            .iter()
            .map(String::as_str)
            .collect::<Vec<_>>(),
        vec!["Sent"]
    );
    assert!(account.mailboxes.last().unwrap().counts_known);
    account.invalidate_remote_folder("Drafts");
    let draft = account.mailboxes.last().unwrap();
    assert!(draft.counts_known);
    assert_eq!((draft.total, draft.unread), (7, 3));
    assert_eq!(account.current_mailbox.as_deref(), Some("INBOX"));
}

#[test]
fn warming_deduplicates_existing_pages_and_ignores_unused_folders() {
    use crate::model::{Mailbox, MailboxRole};
    let (_dir, mut app) = local_account_fixture();
    let account = app.account_mut().unwrap();
    account.current_mailbox = Some("INBOX".into());
    account.mailboxes = vec![
        Mailbox::new("INBOX", MailboxRole::Inbox),
        Mailbox::new("Sent", MailboxRole::Sent),
        Mailbox::new("All Mail", MailboxRole::Archive),
        Mailbox::new("Custom", MailboxRole::Other),
    ];
    account.plan_mailbox_warming();
    account.plan_mailbox_warming();
    assert_eq!(
        account
            .mailbox_warm_queue
            .iter()
            .map(String::as_str)
            .collect::<Vec<_>>(),
        ["Sent"]
    );
    account.mailbox_warm_queue.clear();
    account.accept_warmed_mailbox(
        "Sent".into(),
        crate::model::MessagePage {
            messages: vec![],
            offset: 0,
            next_offset: 0,
            has_more: false,
        },
        Some(CacheIdentity::Imap(42)),
        None,
    );
    account.plan_mailbox_warming();
    assert!(account.mailbox_warm_queue.is_empty());
}

#[test]
fn warm_mailbox_event_caches_other_folders_without_changing_current_selection() {
    let (_dir, mut app) = local_account_fixture();
    let account = app.account_mut().unwrap();
    account.current_mailbox = Some("INBOX".into());
    account.mailboxes = vec![
        crate::model::Mailbox::new("INBOX", crate::model::MailboxRole::Inbox),
        crate::model::Mailbox::new("Sent", crate::model::MailboxRole::Sent),
        crate::model::Mailbox::new("Drafts", crate::model::MailboxRole::Drafts),
        crate::model::Mailbox::new("Trash", crate::model::MailboxRole::Trash),
    ];
    account.plan_mailbox_warming();
    assert_eq!(
        account
            .mailbox_warm_queue
            .iter()
            .map(String::as_str)
            .collect::<Vec<_>>(),
        ["Drafts", "Sent", "Trash"]
    );
    let raw = b"From: sender@example.org\r\nSubject: warm draft\r\n\r\nbody";
    let id = MessageId("imap-uid:12:7".into());
    let summary =
        crate::mail::parse_summary(id, raw, raw.len() as u64, MessageFlags::empty()).unwrap();
    let account = app.account_mut().unwrap();
    account.mailbox_warm_request = Some((1007, "Drafts".into()));
    app.handle_worker_event(crate::worker::WorkerEvent {
        account: 0,
        request_id: 1007,
        kind: crate::worker::WorkerEventKind::MailboxWarmed {
            name: "Drafts".into(),
            page: crate::model::MessagePage {
                messages: vec![summary],
                offset: 0,
                next_offset: 1,
                has_more: false,
            },
            identity: Some(CacheIdentity::Imap(12)),
            uid_next: Some(8),
        },
    });
    let account = app.account().unwrap();
    assert_eq!(account.current_mailbox.as_deref(), Some("INBOX"));
    assert!(account.messages.is_empty());
    assert_eq!(
        account.mailbox_cache["Drafts"].messages[0].subject,
        "warm draft"
    );
    assert_eq!(
        account.cache_identities.get("Drafts"),
        Some(&CacheIdentity::Imap(12))
    );
}

#[test]
fn stale_background_folder_result_is_dropped_after_invalidation() {
    let (_dir, mut app) = local_account_fixture();
    let account = app.account_mut().unwrap();
    account.current_mailbox = Some("INBOX".into());
    account.mailbox_warm_request = Some((11, "Trash".into()));
    account.forget_cached_folder("Trash");
    assert!(account.mailbox_warm_request.is_none());
    app.handle_worker_event(crate::worker::WorkerEvent {
        account: 0,
        request_id: 11,
        kind: crate::worker::WorkerEventKind::MailboxWarmed {
            name: "Trash".into(),
            page: crate::model::MessagePage {
                messages: vec![],
                offset: 0,
                next_offset: 0,
                has_more: false,
            },
            identity: Some(CacheIdentity::Imap(1)),
            uid_next: Some(2),
        },
    });
    assert!(!app.account().unwrap().mailbox_cache.contains_key("Trash"));
}

#[test]
fn persistent_and_in_memory_snapshots_share_bounded_cursor_rules() {
    let (_root, mut app) = local_account_fixture();
    let account = app.account_mut().unwrap();
    let raw = b"From: Example <a@example.net>\r\nSubject: Test\r\n\r\nbody";
    let example = crate::mail::parse_summary(
        MessageId("one".into()),
        raw,
        raw.len() as u64,
        MessageFlags::empty(),
    )
    .unwrap();
    account.current_mailbox = Some("INBOX".into());
    account
        .cache_identities
        .insert("INBOX".into(), CacheIdentity::Imap(15));
    account.uid_nexts.insert("INBOX".into(), 600);
    account.messages = (0..405)
        .map(|i| {
            let mut item = example.clone();
            item.id = MessageId(format!("message-{i}"));
            item
        })
        .collect();
    account.message_index = 404;
    account.next_page_offset = 405;
    let snapshot = account.current_cache_snapshot().unwrap();
    assert_eq!(
        snapshot.messages.len(),
        crate::cache::MAX_MESSAGES_PER_FOLDER
    );
    assert_eq!(
        snapshot.message_index,
        crate::cache::MAX_MESSAGES_PER_FOLDER - 1
    );
    assert_eq!(
        snapshot.next_page_offset,
        crate::cache::MAX_MESSAGES_PER_FOLDER
    );
    assert!(snapshot.has_more);
    assert_eq!(snapshot.identity, Some(CacheIdentity::Imap(15)));
    assert_eq!(snapshot.uid_next, Some(600));
}

#[test]
fn persistent_snapshot_omits_rich_rows_without_discarding_live_previews() {
    let (_root, mut app) = local_account_fixture();
    let account = app.account_mut().unwrap();
    let id = MessageId("imap-uid:17:4".into());
    let raw = b"From: Test <test@example.org>\r\nSubject: HTML\r\n\r\nHello";
    let message =
        crate::mail::parse_summary(id.clone(), raw, raw.len() as u64, MessageFlags::empty())
            .unwrap();
    let mut body = crate::mail::parse_body(id.clone(), raw).unwrap();
    body.html_source = Some("<p>Hello</p>".into());
    body.html_lines = Some(std::sync::Arc::new(vec![crate::model::HtmlLine {
        spans: vec![crate::model::HtmlSpan {
            text: "Visible rich layout".into(),
            ..Default::default()
        }],
    }]));
    body.html_render_width = 72;
    account.current_mailbox = Some("INBOX".into());
    account
        .cache_identities
        .insert("INBOX".into(), CacheIdentity::Imap(17));
    account.messages = vec![message];
    account.bodies.insert(id.clone(), body);

    let live = account.current_cache_snapshot().unwrap();
    let persistent = account.persistent_cache_snapshot().unwrap();
    assert!(live.bodies[&id].html_lines.is_some());
    assert!(persistent.bodies[&id].html_lines.is_none());
    assert_eq!(persistent.bodies[&id].html_render_width, 0);
    assert!(account.bodies[&id].html_lines.is_some());
    assert_eq!(live.identity, persistent.identity);
    assert_eq!(live.messages.len(), persistent.messages.len());
}

#[test]
fn warmed_folder_refresh_moves_rich_previews_without_cloning_them() {
    let (_root, mut app) = local_account_fixture();
    let account = app.account_mut().unwrap();
    let id = MessageId("imap-uid:42:9".into());
    let raw = b"From: Test <test@example.org>\r\nSubject: Warm\r\n\r\nHello";
    let message =
        crate::mail::parse_summary(id.clone(), raw, raw.len() as u64, MessageFlags::empty())
            .unwrap();
    let mut body = crate::mail::parse_body(id.clone(), raw).unwrap();
    body.html_lines = Some(std::sync::Arc::new(vec![crate::model::HtmlLine {
        spans: vec![crate::model::HtmlSpan {
            text: "Preserved rich layout".repeat(1024),
            ..Default::default()
        }],
    }]));
    let cached = crate::cache::CachedMailbox {
        thread_messages: Vec::new(),
        messages: vec![message.clone()],
        bodies: std::iter::once((id.clone(), body)).collect(),
        message_index: 0,
        message_view_offset: 2,
        next_page_offset: 1,
        has_more: false,
        identity: Some(CacheIdentity::Imap(42)),
        uid_next: Some(10),
    };
    account.remember_mailbox("Drafts".into(), cached);
    let original_ptr = account.mailbox_cache["Drafts"].bodies[&id]
        .html_lines
        .as_ref()
        .unwrap()[0]
        .spans[0]
        .text
        .as_ptr();
    let page = crate::model::MessagePage {
        messages: vec![message.clone()],
        offset: 0,
        next_offset: 1,
        has_more: false,
    };
    account.accept_warmed_mailbox(
        "Drafts".into(),
        page,
        Some(CacheIdentity::Imap(42)),
        Some(11),
    );
    let refreshed = &account.mailbox_cache["Drafts"];
    assert_eq!(
        refreshed.bodies[&id].html_lines.as_ref().unwrap()[0].spans[0]
            .text
            .as_ptr(),
        original_ptr
    );
    assert_eq!(refreshed.message_view_offset, 2);
    assert_eq!(refreshed.uid_next, Some(11));

    // A server UIDVALIDITY change must still discard all old bodies.
    account.accept_warmed_mailbox(
        "Drafts".into(),
        crate::model::MessagePage {
            messages: vec![message],
            offset: 0,
            next_offset: 1,
            has_more: false,
        },
        Some(CacheIdentity::Imap(43)),
        Some(12),
    );
    assert!(account.mailbox_cache["Drafts"].bodies.is_empty());
}

#[test]
fn offline_cached_reader_queues_seen_without_sending_unverified_uid() {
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
    let raw = b"From: Test <test@example.org>\r\nSubject: Cached\r\n\r\nOffline";
    let id = MessageId("imap-uid:100:5".into());
    let message =
        crate::mail::parse_summary(id.clone(), raw, raw.len() as u64, MessageFlags::empty())
            .unwrap();
    let body = crate::mail::parse_body(id.clone(), raw).unwrap();
    let account = app.account_mut().unwrap();
    account.current_mailbox = Some("INBOX".into());
    account.messages = vec![message];
    account.bodies.insert(id.clone(), body);
    account
        .cache_identities
        .insert("INBOX".into(), CacheIdentity::Imap(100));
    account.unverified_mailboxes.insert("INBOX".into());
    super::App::mark_cached_selected_seen(account);
    assert!(account.pending_seen.is_empty());
    assert_eq!(account.deferred_seen.len(), 1);
    assert_eq!(account.deferred_seen[0].id, id);
    assert!(account.deferred_seen[0].seen);
    assert!(!account.messages[0].unread());
    // Updating a pending preference coalesces it rather than creating a
    // second potentially conflicting network request.
    assert!(account.request_seen(account.messages[0].id.clone(), false));
    assert_eq!(account.deferred_seen.len(), 1);
    assert!(!account.deferred_seen[0].seen);
    assert!(account.messages[0].unread());
    // Even if a different generation has been verified, the old UID cannot
    // be submitted to the worker.
    account
        .cache_identities
        .insert("INBOX".into(), CacheIdentity::Imap(101));
    account.unverified_mailboxes.remove("INBOX");
    account.pump_deferred_seen();
    assert!(account.pending_seen.is_empty());
}

#[test]
fn restoring_cached_mailbox_reapplies_pending_offline_read_flags() {
    let (_root, mut app) = local_account_fixture();
    let account = app.account_mut().unwrap();
    let raw = b"From: Test <test@example.org>\r\nSubject: Cache\r\n\r\nOffline";
    let id = MessageId("imap-uid:19:8".into());
    let message =
        crate::mail::parse_summary(id.clone(), raw, raw.len() as u64, MessageFlags::empty())
            .unwrap();
    account
        .cache_identities
        .insert("INBOX".into(), CacheIdentity::Imap(19));
    account.unverified_mailboxes.insert("INBOX".into());
    account.deferred_seen.push(crate::cache::DeferredSeen {
        mailbox: "INBOX".into(),
        validity: 19,
        id: id.clone(),
        seen: true,
    });
    account.mailbox_cache.insert(
        "INBOX".into(),
        crate::cache::CachedMailbox {
            thread_messages: Vec::new(),
            messages: vec![message],
            bodies: std::collections::HashMap::new(),
            message_index: 0,
            message_view_offset: 0,
            next_page_offset: 1,
            has_more: false,
            identity: Some(CacheIdentity::Imap(19)),
            uid_next: Some(9),
        },
    );
    assert!(account.restore_cached_mailbox("INBOX"));
    assert_eq!(account.visible_message_indices(), vec![0]);
    assert!(!account.selected_message().unwrap().unread());
}

#[test]
fn cached_rows_keep_normal_colors_and_sync_is_footer_only() {
    use crate::worker::WorkerHandle;
    use ratatui::{Terminal, backend::TestBackend};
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
    let raw = b"From: Example <example@example.org>\r\nSubject: Jerc cached reader\r\n\r\nHello";
    let message = crate::mail::parse_summary(
        MessageId("cached-uid".into()),
        raw,
        raw.len() as u64,
        MessageFlags::empty(),
    )
    .unwrap();
    let account = app.account_mut().unwrap();
    account.current_mailbox = Some("INBOX".into());
    account.messages = vec![message];
    account.unverified_mailboxes.insert("INBOX".into());
    account.connecting = true;
    app.sidebar_visible = false;

    let mut terminal = Terminal::new(TestBackend::new(100, 12)).unwrap();
    terminal
        .draw(|frame| crate::ui::draw(frame, &mut app))
        .unwrap();
    let buffer = terminal.backend().buffer();
    let row = (0..100u16)
        .map(|x| buffer[(x, 1)].symbol())
        .collect::<Vec<_>>()
        .concat();
    assert!(
        row.contains("Jerc cached reader"),
        "mail starts at first row: {row}"
    );
    assert!(!row.contains("Cached mail"), "no cache banner: {row}");
    let subject_x = (0..100u16)
        .find(|&x| buffer[(x, 1)].symbol() == "J")
        .unwrap();
    let theme = app.theme();
    let subject_style = buffer[(subject_x, 1)].style();
    assert_eq!(
        subject_style.fg,
        theme.unread().fg,
        "mail must not be dimmed"
    );
    assert_eq!(subject_style.bg, Some(theme.popup_bg));
    let footer = (0..100u16)
        .map(|x| buffer[(x, 11)].symbol())
        .collect::<Vec<_>>()
        .concat();
    assert!(footer.contains("Syncing with server"), "footer: {footer}");
    assert!(footer.contains(app.sync_spinner()));

    let before = app.sync_spinner().to_owned();
    app.advance_sync_spinner();
    assert_ne!(app.sync_spinner(), before);
}

#[test]
fn cached_preview_neoscroll_and_body_fetch_do_not_rewrite_mailbox_index() {
    use crate::worker::{WorkerEvent, WorkerEventKind};
    let (root, mut app) = local_account_fixture();
    let path = root.path().join("index.json");
    let raw = b"From: Test <test@example.org>\r\nSubject: Cached\r\n\r\nOffline";
    app.preview_split = true;
    app.focus = Focus::Messages;
    {
        let account = app.account_mut().unwrap();
        account.current_mailbox = Some("INBOX".into());
        account
            .cache_identities
            .insert("INBOX".into(), CacheIdentity::Imap(41));
        account.cache_writer = Some(crate::cache::test_cache_writer(path.clone()));
        account.threading_enabled = false;
        account.has_more = false;
        account.next_page_offset = 60;
        account.message_view_height = 10;
        let mut flags = MessageFlags::empty();
        flags.set(MessageFlags::SEEN, true);
        for uid in 1..=60 {
            let id = MessageId(format!("imap-uid:41:{uid}"));
            account.messages.push(
                crate::mail::parse_summary(id.clone(), raw, raw.len() as u64, flags).unwrap(),
            );
            account
                .bodies
                .insert(id.clone(), crate::mail::parse_body(id, raw).unwrap());
        }
        account.persist_current_cache();
        // Flush the initial index, then reopen the real cache writer.
        drop(account.cache_writer.take());
        account.cache_writer = Some(crate::cache::test_cache_writer(path.clone()));
    }
    let original = std::fs::read(&path).unwrap();
    #[cfg(unix)]
    let inode = {
        use std::os::unix::fs::MetadataExt;
        std::fs::metadata(&path).unwrap().ino()
    };
    for target in [59, 0, 59, 0, 59, 30] {
        app.account_mut().unwrap().smooth_message_target = Some(target);
        for _ in 0..60 {
            app.advance_animation();
        }
        assert_eq!(app.account().unwrap().message_index, target);
    }
    // A selected-body completion saves the body, not a new folder index.
    let id = app
        .account()
        .unwrap()
        .selected_message()
        .unwrap()
        .id
        .clone();
    {
        let account = app.account_mut().unwrap();
        account.bodies.remove(&id);
        account.body_request_id = Some(77);
    }
    app.handle_worker_event(WorkerEvent {
        account: 0,
        request_id: 77,
        kind: WorkerEventKind::BodyLoaded(crate::mail::parse_body(id.clone(), raw).unwrap()),
    });
    let account = app.account_mut().unwrap();
    assert!(account.bodies.contains_key(&id));
    account.persist_current_navigation();
    drop(account.cache_writer.take());
    assert_eq!(std::fs::read(&path).unwrap(), original);
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        assert_eq!(std::fs::metadata(&path).unwrap().ino(), inode);
    }
    assert_eq!(
        crate::cache::read_snapshot(&path).unwrap().folders["INBOX"].message_index,
        30
    );
}
