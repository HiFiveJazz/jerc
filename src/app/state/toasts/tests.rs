use super::*;

#[test]
fn only_new_alert_revisions_create_toasts_and_progress_stays_context() {
    let now = Instant::now();
    let mut state = ToastState::default();
    assert!(!state.refresh(&StatusLine::context("Syncing…"), now));
    let status = StatusLine::notify("Message sent");
    assert!(state.refresh(&status, now));
    assert!(!state.refresh(&status, now));
    assert!(!state.refresh(&status.clone(), now));
    assert_eq!(state.history.len(), 1);
    assert!(state.history[0].deadline.is_some());
    assert!(!state.refresh(&StatusLine::context("ready"), now));
    assert_eq!(state.history.len(), 1);
}

#[test]
fn routine_statuses_never_popup_or_enter_history() {
    let now = Instant::now();
    let mut state = ToastState::default();
    let statuses = [
        StatusLine::info("Gmail connected"),
        StatusLine::temporary("account: Work", Duration::from_secs(2)),
        StatusLine::temporary("opened https://example.org", Duration::from_secs(3)),
        StatusLine::temporary("message archived", Duration::from_secs(2)),
        StatusLine::info("10 attachments loaded"),
    ];
    for status in statuses {
        assert!(!status.is_toast());
        assert!(!state.refresh(&status, now));
    }
    assert!(state.history.is_empty());

    // Opt-in success and error feedback remain visible even when ordinary
    // navigation immediately replaces the footer's text.
    let saved = StatusLine::notify_for("saved attachment", Duration::from_secs(5));
    let failure = StatusLine::temporary_error("could not open link", Duration::from_secs(8));
    assert!(state.refresh(&saved, now));
    assert!(state.refresh(&failure, now));
    for n in 0..HISTORY_LIMIT * 2 {
        assert!(!state.refresh(&StatusLine::info(format!("mailbox {n}")), now));
    }
    assert_eq!(state.history.len(), 2);
    assert!(state.history.iter().all(|entry| entry.deadline.is_some()));
    assert!(!state.history[0].is_error);
    assert!(state.history[1].is_error);
}

#[test]
fn duplicates_coalesce_without_extending_popup_lifetime() {
    let now = Instant::now();
    let mut state = ToastState::default();
    state.refresh(&StatusLine::error("Connection failed"), now);
    let deadline = state.history[0].deadline.unwrap();
    state.refresh(
        &StatusLine::error("Connection failed"),
        now + Duration::from_secs(1),
    );
    assert_eq!(state.history.len(), 1);
    assert_eq!(state.history[0].repeats, 2);
    assert_eq!(state.history[0].deadline, Some(deadline));
    assert!(state.refresh(&StatusLine::context("ready"), deadline));
    assert!(state.history[0].deadline.is_none());
    assert!(state.history_rows()[0].details.contains("Repeated 2 times"));
}

#[test]
fn history_and_visible_cards_are_bounded_and_informational_alerts_do_not_evict_errors() {
    let now = Instant::now();
    let mut state = ToastState::default();
    for n in 0..VISIBLE_LIMIT {
        state.refresh(&StatusLine::error(format!("error {n}")), now);
    }
    state.refresh(&StatusLine::notify("Message sent"), now);
    assert!(state.history.back().unwrap().deadline.is_none());
    assert_eq!(
        state
            .history
            .iter()
            .filter(|toast| toast.deadline.is_some())
            .count(),
        VISIBLE_LIMIT
    );
    for n in 0..HISTORY_LIMIT * 2 {
        state.refresh(&StatusLine::notify(format!("info {n}")), now);
    }
    assert_eq!(state.history.len(), HISTORY_LIMIT);
    assert!(state.history.back().unwrap().text.starts_with("info "));
    assert!(
        state
            .history
            .iter()
            .filter(|toast| toast.deadline.is_some())
            .count()
            <= VISIBLE_LIMIT
    );
}

#[test]
fn oversized_messages_are_utf8_safe_and_controls_do_not_enter_the_history() {
    let text = format!("line\n\x1b[31m{}", "界".repeat(MESSAGE_LIMIT));
    let result = bounded_text(&text);
    assert!(result.starts_with("line\n [31m"));
    assert!(!result.contains('\x1b'));
    assert!(result.ends_with("… (message too large)"));
    assert!(result.len() < MESSAGE_LIMIT + 40);
}

#[test]
fn expiry_and_history_dismissal_never_change_active_notice_metadata() {
    let config: Config = toml::from_str("[ui]").unwrap();
    let mut app = App::new(&config, vec![]);
    app.startup_warnings.push("configuration issue".into());
    let before = app.notice_rows().len();
    let keys = app.acknowledged_warning_keys.clone();
    let now = Instant::now();
    app.status = StatusLine::error("A long server error\nwith a new line");
    assert!(app.refresh_toasts(now));
    assert_eq!(app.visible_toasts().count(), 1);
    let deadline = app.toast_deadline().unwrap();
    assert!(app.refresh_toasts(deadline));
    assert_eq!(app.visible_toasts().count(), 0);
    assert_eq!(app.notice_rows().len(), before);

    // Tab switches the existing notice reader to session history.
    app.show_startup_warnings = true;
    app.handle_notices_key(KeyEvent::new(KeyCode::Tab, KeyModifiers::NONE));
    assert!(app.notices.toast_history);
    let rows = app.filtered_notices();
    assert_eq!(rows.len(), 1);
    assert!(rows[0].details.contains("with a new line"));
    app.handle_notices_key(KeyEvent::new(KeyCode::Char('D'), KeyModifiers::SHIFT));
    assert!(app.filtered_notices().is_empty());
    assert_eq!(app.acknowledged_warning_keys, keys);
    app.handle_notices_key(KeyEvent::new(KeyCode::Tab, KeyModifiers::NONE));
    assert!(!app.notices.toast_history);
    assert_eq!(app.filtered_notices().len(), before);
}

#[test]
fn clicking_a_toast_hides_the_card_but_keeps_the_details() {
    use ratatui::layout::Rect;
    let config: Config = toml::from_str("[ui]").unwrap();
    let mut app = App::new(&config, vec![]);
    app.status = StatusLine::error("could not save");
    app.refresh_toasts(Instant::now());
    let id = app.visible_toasts().next().unwrap().id;
    app.set_toast_hits(vec![(Rect::new(50, 1, 29, 4), id)]);
    assert!(app.handle_toast_mouse(MouseEvent {
        kind: MouseEventKind::Down(MouseButton::Left),
        column: 60,
        row: 2,
        modifiers: KeyModifiers::NONE,
    }));
    assert!(!app.has_visible_toasts());
    assert_eq!(app.toast_history_rows()[0].details, "could not save");
}

#[test]
fn reload_preserves_session_history_and_visible_deadlines() {
    let config: Config = toml::from_str("[ui]").unwrap();
    let mut app = App::new(&config, vec![]);
    app.status = StatusLine::error("server rejected command");
    app.refresh_toasts(Instant::now());
    let deadline = app.toast_deadline();
    let mut replacement = App::new(&config, vec![]);
    replacement.inherit_toasts(&mut app);
    assert_eq!(replacement.toast_history_rows().len(), 1);
    assert_eq!(replacement.toast_deadline(), deadline);
    assert!(app.toast_history_rows().is_empty());
}

#[test]
fn send_progress_survives_navigation_and_never_expires_or_enters_history() {
    let (_root, mut app) = super::super::test_support::local_account_fixture();
    let now = Instant::now();
    app.detached_send = Some(DetachedSend {
        autocrypt: None,
        account: 0,
        composer: Composer::new(),
        resumed_local_draft: false,
    });
    assert!(app.accounts[0].stage_send_undo());
    assert!(app.refresh_toasts(now));
    assert_eq!(
        app.visible_toasts().next().unwrap().text,
        "Sending… (u to undo)"
    );
    assert!(app.toast_history_rows().is_empty());
    assert!(app.toast_deadline().is_none());

    // Simulate the scheduler posting the staged send to its worker.
    app.accounts[0].mail_undo.clear();
    app.pending_send = Some((0, 42));
    assert!(app.refresh_toasts(now + Duration::from_secs(10)));
    assert_eq!(app.visible_toasts().next().unwrap().text, "Sending…");
    app.status = StatusLine::temporary("account: Personal", Duration::from_secs(2));
    assert!(!app.refresh_toasts(now + Duration::from_secs(60)));
    assert_eq!(app.visible_toasts().next().unwrap().text, "Sending…");
    assert!(app.toast_history_rows().is_empty());

    app.pending_send = None;
    app.detached_send = None;
    app.status = StatusLine::notify("Email sent");
    assert!(app.refresh_toasts(now + Duration::from_secs(61)));
    assert_eq!(app.visible_toasts().count(), 1);
    assert_eq!(app.visible_toasts().next().unwrap().text, "Email sent");
    assert_eq!(app.toast_history_rows().len(), 1);
}
