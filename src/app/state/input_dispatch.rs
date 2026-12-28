//! Top-level keyboard and command routing.

use super::*;

impl App {
    pub fn handle_key(&mut self, key: KeyEvent) {
        if self.scheduled_view.is_some() {
            if self.maybe_edit_keymap(key) { return; }
            let key = if self.scheduled_view.as_ref().is_some_and(|view| !view.help && !view.confirm) {
                self.keymap.translate("scheduled", key)
            } else { key };
            self.handle_scheduled_key(key);
            return;
        }
        if self.global_view.is_some() && !self.message_open && !self.help_visible && self.composer.is_none() {
            self.handle_global_key(key);
            return;
        }
        if let Some((owner, _)) = self.mailbox_edit_request {
            if self.accounts.get(owner).is_some_and(|account| account.worker.has_unacknowledged_writes()) {
                self.status = StatusLine::info("Waiting for mailbox change acknowledgement");
                return;
            }
            self.mailbox_edit_request = None;
            if let Some(account) = self.accounts.get_mut(owner) {
                account.abandon_mailbox_list();
                let _ = account.request_mailbox_list();
            }
            self.status = StatusLine::error("Mailbox change unconfirmed; check refreshed server list before retrying");
            return;
        }
        if self.mailbox_edit_input.is_some() {
            self.handle_mailbox_edit_key(key);
            return;
        }
        if self.schedule_input.is_some() {
            if self.maybe_edit_keymap(key) { return; }
            let key = if let Some(dialog) = &self.schedule_input && !dialog.help {
                self.keymap.translate(dialog.stage.keymap_context(), key)
            } else { key };
            self.handle_schedule_key(key);
            return;
        }
        // Never translate text typed into a search, compose field or modal.
        let context = if let Some(modal) = &self.contacts_modal {
            if modal.help || modal.searching || modal.edit.is_some() || modal.confirm_delete { "" } else { "contacts" }
        } else if self.crypto_prompt.is_some() || self.flag_picker.is_some()
            || self.patch_dialog.is_some() || self.setup.is_some()
            || self.draft_resume_prompt_open() || self.manual_review_visible || self.show_startup_warnings
            || self.attachment_picker_visible || self.remove_account_confirmation.is_some()
            || self.confirmation.is_some() || self.theme_picker_visible || self.help_visible
            || self.detach_confirmation.is_some() || self.text_mouse_menu.is_some()
            || self.account().is_some_and(|account| account.search_editing)
        {
            ""
        } else if let Some(composer) = &self.composer {
            if composer.sending || composer.exit_prompt || composer.help_visible
                || composer.attachment_manager_open || composer.file_picker.is_some()
                || composer.advanced_headers_open
            { "" }
            else if composer.confirm_send { "compose_review" }
            else if composer.mode == ComposeMode::Normal { "compose_normal" }
            else { "" }
        } else if self.message_open { "reader" } else { "mail" };
        if self.maybe_edit_keymap(key) {
            return;
        }
        let key = self.keymap.translate(context, key);
        if self.crypto_prompt.is_some() {
            self.handle_crypto_key(key);
            return;
        }
        if key.modifiers == KeyModifiers::ALT
            && matches!(key.code, KeyCode::Char('v' | 'w'))
            && self.crypto_shortcut_available()
        {
            if key.code == KeyCode::Char('v') {
                self.open_crypto_prompt();
            } else {
                self.lookup_crypto_recipients();
            }
            return;
        }

        if self.flag_picker.is_some() {
            if self.help_visible {
                self.handle_help_key(key);
                return;
            }
            self.handle_flag_picker_key(key);
            return;
        }
        self.text_mouse_drag = None;
        if self.text_mouse_menu.take().is_some() && key.code == KeyCode::Esc {
            return;
        }
        if self.patch_dialog.is_some() {
            self.handle_patch_key(key);
            return;
        }
        if self.setup.is_some() {
            self.handle_setup_key(key);
            return;
        }
        if key.modifiers.contains(KeyModifiers::ALT)
            && key.code == KeyCode::Char('c')
            && self.contacts_modal.is_none()
            && self.confirmation.is_none()
            && self.setup.is_none()
            && !self.attachment_picker_visible
            && !self.help_visible
            && !self.theme_picker_visible
            && !self.show_startup_warnings
            && self.remove_account_confirmation.is_none()
            && self.composer.as_ref().is_none_or(|c| {
                !c.sending
                    && !c.confirm_send
                    && !c.exit_prompt
                    && !c.help_visible
                    && !c.attachment_manager_open
                    && c.file_picker.is_none()
                    && !c.advanced_headers_open
            })
        {
            self.open_contacts();
            return;
        }
        if self.contacts_modal.is_some() {
            self.handle_contacts_key(key);
            return;
        }
        if self.draft_resume_prompt_open() {
            match key.code {
                KeyCode::Char('y' | 'Y') | KeyCode::Enter => self.resume_server_draft(),
                KeyCode::Char('n' | 'N') | KeyCode::Esc => {
                    self.pending_draft = None;
                    self.status = StatusLine::info("draft preview kept open");
                }
                _ => {}
            }
            return;
        }
        // Account actions share Alt shortcuts. Ctrl-a remains available for
        // the compose attachment picker, not the account setup wizard.
        if key.modifiers == KeyModifiers::ALT
            && key.code == KeyCode::Char('a')
            && self.composer.is_none()
            && self.confirmation.is_none()
            && !self.help_visible
            && !self.theme_picker_visible
            && !self.attachment_picker_visible
        {
            if self.send_slot_available() {
                self.setup = Some(SetupWizard::new(false));
            }
            return;
        }
        if self.manual_review_visible {
            self.handle_manual_review_key(key);
            return;
        }
        if self.show_startup_warnings {
            self.handle_notices_key(key);
            return;
        }
        if key.code == KeyCode::Char('!')
            && self.composer.is_none()
            && !self.attachment_picker_visible
            && !self.help_visible
            && !self.theme_picker_visible
            && self.confirmation.is_none()
        {
            self.inspect_warnings();
            return;
        }
        if self.attachment_picker_visible {
            self.handle_attachment_picker_key(key);
            return;
        }
        if self.composer.is_none()
            && !self.message_open
            && self.preview_split
            && key
                .modifiers
                .contains(KeyModifiers::ALT | KeyModifiers::SHIFT)
        {
            let adjustment = match key.code {
                KeyCode::Char('h') | KeyCode::Char('H') => Some(3_i32),
                KeyCode::Char('l') | KeyCode::Char('L') => Some(-3_i32),
                _ => None,
            };
            if let Some(adjustment) = adjustment {
                self.preview_width_percent =
                    (i32::from(self.preview_width_percent) + adjustment).clamp(25, 75) as u16;
                self.save_panel_width(crate::config::PanelWidth::Preview);
                return;
            }
        }
        if self.composer.is_none()
            && !self.message_open
            && self.confirmation.is_none()
            && self.remove_account_confirmation.is_none()
            && !self.help_visible
            && !self.theme_picker_visible
            && !self.account().is_some_and(|account| account.search_editing)
            && key.modifiers.contains(KeyModifiers::ALT)
            && !key.modifiers.contains(KeyModifiers::SHIFT)
        {
            let adjustment = match key.code {
                KeyCode::Char('h') => Some(-2_i32),
                KeyCode::Char('l') => Some(2_i32),
                _ => None,
            };
            if let Some(adjustment) = adjustment {
                if !self.sidebar_visible {
                    if adjustment > 0 {
                        self.set_mailbox_sidebar_width(self.mailbox_restore_width_percent);
                    }
                    return;
                }
                let width = if adjustment < 0 && self.mailbox_width_percent <= 12 {
                    0
                } else {
                    (i32::from(self.mailbox_width_percent) + adjustment).clamp(12, 50) as u16
                };
                self.set_mailbox_sidebar_width(width);
                return;
            }
        }
        if self.remove_account_confirmation.is_some() {
            self.handle_remove_account_confirmation_key(key);
            return;
        }
        if self.confirmation.is_some() {
            self.handle_confirmation_key(key);
            return;
        }
        if self.composer.is_some() {
            self.handle_composer_key(key);
            return;
        }
        if self.theme_picker_visible {
            self.handle_theme_picker_key(key);
            return;
        }
        if self.help_visible {
            self.handle_help_key(key);
            return;
        }
        if self.account().is_some_and(|account| account.search_editing) {
            self.handle_search_key(key);
            return;
        }
        if !self.message_open && key.modifiers == KeyModifiers::ALT {
            match key.code {
                KeyCode::Char('i') => { self.open_global_view(true); return; }
                KeyCode::Char('y') => { self.open_scheduled_view(); return; }
                _ => {}
            }
        }
        if !self.message_open {
            let edit = match (key.code, key.modifiers) {
                (KeyCode::Char('r'), KeyModifiers::ALT) => Some(MailboxEditorKind::Rename),
                (KeyCode::Char('['), KeyModifiers::NONE) => Some(MailboxEditorKind::Above),
                (KeyCode::Char(']'), KeyModifiers::NONE) => Some(MailboxEditorKind::Below),
                (KeyCode::Char('}'), _) if !key.modifiers.intersects(KeyModifiers::CONTROL | KeyModifiers::ALT) => Some(MailboxEditorKind::Delete),
                _ => None,
            };
            if let Some(kind) = edit {
                self.open_mailbox_editor(kind);
                return;
            }
        }
        // Alt-d removes the currently selected *local account*, never a remote
        // IMAP folder. Only available from the mailbox browser, with a prompt.
        if key.modifiers.contains(KeyModifiers::ALT)
            && key.code == KeyCode::Char('d')
            && !self.message_open
            && self.sidebar_visible
        {
            if self.send_slot_available()
                && let Some(account) = self.account()
            {
                self.remove_account_confirmation = Some(account.name.clone());
            }
            return;
        }
        if key.modifiers.contains(KeyModifiers::CONTROL) && key.code == KeyCode::Char('n') {
            self.restore_postponed_composer();
            return;
        }
        // Global account shortcuts work in the reader as well as the mailbox
        // list, but must not steal input from compose or modal dialogs.
        if key.modifiers.contains(KeyModifiers::ALT) {
            let command = command_for_key(key);
            if matches!(
                command,
                Command::NextAccount | Command::PreviousAccount | Command::SelectAccount(_)
            ) {
                self.handle_command(command);
                return;
            }
        }
        if key.modifiers.is_empty() && key.code == KeyCode::Char('z') {
            self.open_flag_picker();
            return;
        }
        if self.message_open && self.handle_reader_key(key) {
            return;
        }
        // Browser shortcuts take precedence even with split preview enabled.
        // The full reader retains o (link), O (original HTML) and t (HTML/plain text).
        if !self.message_open && key.modifiers.is_empty() {
            match key.code {
                KeyCode::Char('o') => {
                    self.count_prefix = None;
                    self.open_native_thread();
                    return;
                }
                KeyCode::Char('t') => {
                    self.count_prefix = None;
                    self.toggle_native_threads();
                    return;
                }
                _ => {}
            }
        }
        if !self.message_open
            && key.code == KeyCode::Char('O')
            && (key.modifiers.is_empty() || key.modifiers == KeyModifiers::SHIFT)
        {
            self.count_prefix = None;
            self.toggle_all_inline_threads();
            return;
        }
        self.handle_command(command_for_key(key));
    }

    pub fn handle_command(&mut self, command: Command) {
        if self.status.expired() {
            self.status = StatusLine::context("ready");
        }

        match command {
            Command::Quit => {
                // Abrupt process exit could interrupt SMTP after the server
                // accepted DATA, or cut short a queued move/delete. Wait for
                // these tracked write operations, not for read-only fetching.
                if self.background_quit_allowed {
                    self.request_background_quit();
                } else if self.pending_send.is_some() || self.send_grace_deadline().is_some() {
                    self.status = StatusLine::info("message still sending");
                } else if self.detached_send.is_some() {
                    self.status =
                        StatusLine::error("Recover your unsent mail with Ctrl+n before quitting");
                } else if self.accounts.iter().any(|account| {
                    !account.pending_mutation_labels.is_empty()
                        || account.has_blocking_quit_writes()
                }) {
                    self.status = StatusLine::info("mailbox change still running");
                } else {
                    self.flush_contacts(true);
                    if self.contacts_dirty && self.contacts_writable {
                        return;
                    }
                    match self.save_undo_checkpoint() {
                        Ok(()) => self.should_quit = true,
                        Err(error) => {
                            self.status =
                                StatusLine::error(format!("cannot save undo history: {error}"))
                        }
                    }
                }
            }
            Command::NextAccount => self.change_account(1),
            Command::PreviousAccount => self.change_account(-1),
            Command::SelectAccount(index) => self.select_account(index),
            Command::Down => {
                let count = self.take_count(1);
                self.move_selection(isize::try_from(count).unwrap_or(isize::MAX));
            }
            Command::Up => {
                let count = self.take_count(1);
                self.move_selection(-isize::try_from(count).unwrap_or(isize::MAX));
            }
            Command::MailboxDown => {
                let count = self.take_count(1);
                self.move_mailbox_list(isize::try_from(count).unwrap_or(isize::MAX));
            }
            Command::MailboxUp => {
                let count = self.take_count(1);
                self.move_mailbox_list(-isize::try_from(count).unwrap_or(isize::MAX));
            }
            Command::SmoothMailboxDown => {
                self.count_prefix = None;
                self.start_smooth_mailbox_scroll(SMOOTH_MAILBOX_ROWS);
            }
            Command::SmoothMailboxUp => {
                self.count_prefix = None;
                self.start_smooth_mailbox_scroll(-SMOOTH_MAILBOX_ROWS);
            }
            Command::SmoothDown => {
                self.count_prefix = None;
                self.start_smooth_scroll(SMOOTH_SCROLL_ROWS);
            }
            Command::SmoothUp => {
                self.count_prefix = None;
                self.start_smooth_scroll(-SMOOTH_SCROLL_ROWS);
            }
            Command::PageDown => {
                let count = self.take_count(10);
                self.move_selection(isize::try_from(count).unwrap_or(isize::MAX));
            }
            Command::PageUp => {
                let count = self.take_count(10);
                self.move_selection(-isize::try_from(count).unwrap_or(isize::MAX));
            }
            Command::Top => {
                self.count_prefix = None;
                self.jump(false);
            }
            Command::Bottom => {
                self.count_prefix = None;
                self.jump(true);
            }
            Command::Open => {
                self.count_prefix = None;
                self.open_selection();
            }
            Command::ToggleVisual => {
                self.count_prefix = None;
                self.toggle_visual();
            }
            Command::ToggleMark => {
                self.count_prefix = None;
                if self.message_open {
                    // Preserve the old reader Space navigation behavior.
                    self.move_selection(10);
                } else {
                    self.toggle_message_mark();
                }
            }
            Command::ToggleSeen => {
                self.count_prefix = None;
                self.toggle_seen();
            }
            Command::Delete => {
                self.count_prefix = None;
                self.delete_selected();
            }
            Command::DeleteImmediate => {
                self.count_prefix = None;
                self.delete_selected_immediate();
            }
            Command::Archive => {
                self.count_prefix = None;
                self.archive_selected();
            }
            Command::UndoMail => {
                let count = self.take_count(1);
                for _ in 0..count {
                    if !self.undo_mail_action() || self.composer.is_some() {
                        break;
                    }
                }
            }
            Command::RedoMail => {
                let count = self.take_count(1);
                for _ in 0..count {
                    if !self.redo_mail_action() {
                        break;
                    }
                }
            }
            Command::ToggleSpam => {
                self.count_prefix = None;
                self.toggle_spam_selected();
            }
            Command::Attachments => {
                self.count_prefix = None;
                self.open_attachment_picker();
            }
            Command::Search => {
                self.count_prefix = None;
                self.begin_search();
            }
            Command::GlobalSearch => self.open_global_view(false),
            Command::ToggleThreads => self.toggle_native_threads(),
            Command::OpenThread => self.open_native_thread(),
            Command::ToggleSidebar => {
                self.count_prefix = None;
                let width = if self.sidebar_visible {
                    0
                } else {
                    self.mailbox_restore_width_percent
                };
                self.set_mailbox_sidebar_width(width);
            }
            Command::TogglePreviewSplit => {
                self.count_prefix = None;
                self.preview_split = !self.preview_split;
                let preview_split_enabled = self.preview_split;
                if self.global_view.is_some() {
                    return;
                }
                if let Some(account) = self.account_mut() {
                    account.last_prefetch_window = None;
                    if preview_split_enabled {
                        account.request_selected_body();
                        account.prefetch_near_cursor(1);
                        Self::mark_cached_selected_seen(account);
                    }
                }
            }
            Command::Refresh => {
                self.count_prefix = None;
                self.refresh();
            }
            Command::ToggleThemePicker => {
                self.count_prefix = None;
                self.open_theme_picker();
            }
            Command::ApplyPatch => {
                self.count_prefix = None;
                self.open_patch_dialog();
            }
            Command::ExportRaw => {
                self.count_prefix = None;
                self.export_selected_raw();
            }
            Command::ToggleHelp => {
                self.count_prefix = None;
                self.open_help();
            }
            Command::ToggleHtml => {
                self.count_prefix = None;
                self.toggle_html();
            }
            Command::ToggleQuotedDiff => {
                self.count_prefix = None;
                self.quoted_diff_highlighting = !self.quoted_diff_highlighting;
                self.status = StatusLine::temporary(
                    if self.quoted_diff_highlighting {
                        "quoted Git diff colors enabled"
                    } else {
                        "conversation quote colors enabled"
                    },
                    Duration::from_secs(2),
                );
            }
            Command::ToggleImages => {
                self.count_prefix = None;
                self.toggle_remote_images();
            }
            Command::ToggleNotifications => {
                self.count_prefix = None;
                self.new_mail_notifications_enabled = !self.new_mail_notifications_enabled;
                if !self.new_mail_notifications_enabled {
                    // Prevent previously queued messages from appearing after mute.
                    self.new_mail_notices.clear();
                    for account in &mut self.accounts {
                        account.inbox_notifications.clear_pending();
                    }
                    self.new_mail_since_launch = 0;
                } else {
                    for account in &mut self.accounts {
                        account.inbox_notifications.reset();
                    }
                }
                self.status = StatusLine::temporary(
                    if self.new_mail_notifications_enabled {
                        "new-mail notifications enabled"
                    } else {
                        "new-mail notifications muted"
                    },
                    Duration::from_secs(2),
                );
            }
            Command::ToggleNotificationSound => {
                self.count_prefix = None;
                self.new_mail_sound_enabled = !self.new_mail_sound_enabled;
                self.status = StatusLine::temporary(
                    if self.new_mail_sound_enabled {
                        "new-mail sound enabled"
                    } else {
                        "new-mail sound muted"
                    },
                    Duration::from_secs(2),
                );
            }
            Command::OpenOriginal => {
                self.count_prefix = None;
                self.open_original_html();
            }
            Command::Yank => {
                self.count_prefix = None;
                self.yank_reader_selection();
            }
            Command::Compose => {
                self.count_prefix = None;
                self.begin_compose();
            }
            Command::Reply => {
                self.count_prefix = None;
                self.begin_reply(false);
            }
            Command::ReplyQuoted => {
                self.count_prefix = None;
                self.begin_reply(true);
            }
            Command::Forward => {
                self.count_prefix = None;
                self.begin_forward();
            }
            Command::ReplyAll => {
                self.count_prefix = None;
                self.begin_reply_all();
            }
            Command::ReplyList => {
                self.count_prefix = None;
                self.begin_reply_list();
            }
            Command::Escape => {
                self.count_prefix = None;
                let had_selection = self.reader_navigation.visual_anchor.take().is_some()
                    | self.visual_anchor.take().is_some()
                    | !self.message_marked.is_empty();
                self.message_marked.clear();
                self.reader_navigation.visual_linewise = false;
                if had_selection {
                    self.status =
                        StatusLine::temporary("selection cleared", Duration::from_secs(1));
                } else if self.message_open {
                    self.close_message();
                } else if self.account().is_some_and(|a| a.native_view.is_some()) {
                    self.exit_native_view();
                } else if self
                    .account()
                    .is_some_and(AccountState::selected_inline_expanded)
                {
                    self.collapse_selected_thread();
                } else {
                    if let Some(account) = self.account_mut()
                        && !account.search_query.is_empty()
                    {
                        account.search_query.clear();
                        account.search_editing = false;
                        account.normalize_search_selection();
                    }
                    self.focus = Focus::Messages;
                }
            }
            Command::Digit(digit) => self.push_count_digit(digit),
            Command::None => {}
        }
    }
}
