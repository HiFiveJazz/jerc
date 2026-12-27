//! Mouse input and panel interactions.

use super::*;

impl App {
    /// The only hover-driven views. Ordinary mail/reader motion is inert.
    pub fn mouse_hover_active(&self) -> bool {
        self.text_mouse_menu.is_some()
            || self.attachment_picker_visible
            || self.attachment_destination_picker.is_some()
    }

    /// Mouse movement is observational except for the three hover-driven
    /// selections. Do not render for unchanged hover rows.
    pub fn handle_mouse_redraw(&mut self, mouse: MouseEvent, width: u16, height: u16) -> bool {
        if !matches!(mouse.kind, MouseEventKind::Moved) {
            self.handle_mouse(mouse, width, height);
            return true;
        }
        let viewport = ratatui::layout::Rect::new(0, 0, width, height);
        let before = (
            self.text_mouse_menu_view(viewport),
            self.text_mouse_menu_hover(viewport),
            self.attachment_selection,
            self.attachment_destination_picker
                .as_ref()
                .map(|p| p.selected),
        );
        self.handle_mouse(mouse, width, height);
        let after = (
            self.text_mouse_menu_view(viewport),
            self.text_mouse_menu_hover(viewport),
            self.attachment_selection,
            self.attachment_destination_picker
                .as_ref()
                .map(|p| p.selected),
        );
        before != after
    }

    pub fn handle_mouse(&mut self, mouse: MouseEvent, width: u16, height: u16) {
        if self.crypto_prompt.is_some() || self.schedule_input.is_some()
            || self.mailbox_edit_input.is_some() || self.mailbox_edit_request.is_some() || (self.global_view.is_some() && !self.message_open) || self.scheduled_view.is_some() {
            return;
        }
        if self.handle_toast_mouse(mouse) {
            return;
        }
        let viewport = ratatui::layout::Rect::new(0, 0, width, height);
        if self.flag_picker.is_some() {
            if self.help_visible {
                // Help is read-only here: global shortcuts must not apply a color.
                return;
            }
            self.handle_flag_picker_mouse(mouse, viewport);
            return;
        }
        if self.handle_text_mouse_menu(mouse, viewport) {
            return;
        }
        if matches!(mouse.kind, MouseEventKind::Down(MouseButton::Left))
            && mouse.modifiers.is_empty()
            && let Some(code) =
                crate::ui::confirmation_mouse_key(self, viewport, mouse.column, mouse.row)
        {
            self.mailbox_resizing = false;
            self.preview_resizing = false;
            if code == KeyCode::Char('s') && self.composer.as_ref().is_some_and(|c| c.confirm_send) {
                self.handle_composer_key(KeyEvent::new(code, KeyModifiers::NONE));
            } else {
                self.handle_key(KeyEvent::new(code, KeyModifiers::NONE));
            }
            return;
        }
        if self.handle_help_mouse(mouse, viewport) {
            return;
        }
        if self.patch_dialog.is_some()
            && (self
                .attachment_destination_picker
                .as_ref()
                .is_none_or(|picker| picker.help_visible)
                || mouse.row == 0)
        {
            return;
        }
        if self.setup.is_some() {
            let mut continue_clicked = false;
            let mut test_clicked = false;
            if matches!(mouse.kind, MouseEventKind::Down(MouseButton::Left)) {
                let wizard = self.setup.as_mut().expect("wizard exists");
                let (popup_width, popup_height) = wizard.popup_size(width, height);
                let popup_y = height.saturating_sub(popup_height) / 2;
                let popup_x = width.saturating_sub(popup_width) / 2;
                let header_height = wizard.header_rows();
                let list_y =
                    popup_y.saturating_add(1 + crate::setup::PROGRESS_ROWS + header_height);
                let list_height = usize::from(
                    popup_height.saturating_sub(5 + crate::setup::PROGRESS_ROWS + header_height),
                );
                let rows = wizard.display_rows();
                let selected_pos = rows.iter().position(|row|
                    matches!(row, crate::setup::SetupDisplayRow::Field(index) if *index == wizard.selected))
                    .unwrap_or(0);
                let first = selected_pos
                    .saturating_sub(list_height.saturating_sub(1))
                    .min(rows.len().saturating_sub(list_height));
                if mouse.column > popup_x && mouse.column < popup_x.saturating_add(popup_width) {
                    if mouse.row >= list_y
                        && usize::from(mouse.row - list_y) < list_height
                        && !wizard.authenticating
                        && !wizard.discovering
                        && !wizard.testing
                        && let Some(crate::setup::SetupDisplayRow::Field(field)) =
                            rows.get(first + usize::from(mouse.row - list_y))
                    {
                        wizard.selected = *field;
                    }
                    // The last interior row presents the primary Continue action.
                    let button_y = if wizard.saved {
                        // Confirmation button occupies the penultimate inner row.
                        popup_y.saturating_add(popup_height).saturating_sub(3)
                    } else {
                        // Primary button occupies the last inner row.
                        popup_y.saturating_add(popup_height).saturating_sub(2)
                    };
                    let label = if wizard.saved {
                        "Open account"
                    } else if wizard.step == crate::setup::SetupStep::Identity {
                        "Continue"
                    } else if wizard.authenticated || !wizard.uses_oauth() {
                        "Save and open account"
                    } else if wizard.login_failed {
                        "Retry sign-in"
                    } else {
                        "Continue to Browser Sign-In"
                    };
                    let button_width = (if wizard.saved {
                        26
                    } else {
                        (label.chars().count() as u16).saturating_add(6)
                    })
                    .min(popup_width.saturating_sub(2));
                    let inner_width = popup_width.saturating_sub(2);
                    let test_button_width = ("Test Configuration [F5]".chars().count() as u16) + 4;
                    let test_width = if !wizard.saved
                        && wizard.step == crate::setup::SetupStep::Settings
                        && inner_width >= button_width + test_button_width + 2
                    {
                        test_button_width
                    } else {
                        0
                    };
                    let gap = if test_width > 0 { 2 } else { 0 };
                    let total = test_width.saturating_add(gap).saturating_add(button_width);
                    let start_x = popup_x
                        .saturating_add(1)
                        .saturating_add(inner_width.saturating_sub(total) / 2);
                    let button_x = start_x.saturating_add(test_width + gap);
                    if mouse.row == button_y
                        && !wizard.authenticating
                        && !wizard.discovering
                        && !wizard.testing
                    {
                        if test_width > 0
                            && mouse.column >= start_x
                            && mouse.column < start_x.saturating_add(test_width)
                        {
                            test_clicked = true;
                        } else if mouse.column >= button_x
                            && mouse.column < button_x.saturating_add(button_width)
                        {
                            continue_clicked = true;
                        }
                    }
                }
            }
            if test_clicked {
                self.handle_setup_key(KeyEvent::new(KeyCode::F(5), KeyModifiers::NONE));
            }
            if continue_clicked {
                let key = if self.setup.as_ref().is_some_and(|wizard| wizard.saved) {
                    KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE)
                } else {
                    KeyEvent::new(KeyCode::Char('s'), KeyModifiers::CONTROL)
                };
                self.handle_setup_key(key);
            }
            return;
        }
        // Modal backgrounds are not actionable, even when a button is missed.
        if self.contacts_modal.is_some()
            || self.draft_resume_prompt_open()
            || self.detach_confirmation.is_some()
            || self.confirmation.is_some()
        {
            return;
        }
        if self.show_startup_warnings
            || self.manual_review_visible
            || self.remove_account_confirmation.is_some()
        {
            return;
        }
        // The rightmost footer bell is an action as well as a status indicator.
        // Never steal clicks from compose, confirmation, or other open dialogs.
        if height > 0
            && width >= crate::ui::NOTIFICATION_INDICATOR_WIDTH
            && mouse.row == height - 1
            && mouse.column < width
            && mouse.column >= width - crate::ui::NOTIFICATION_INDICATOR_WIDTH
            && self.composer.is_none()
            && !self.attachment_picker_visible
            && !self.help_visible
            && !self.theme_picker_visible
            && self.confirmation.is_none()
            && matches!(mouse.kind, MouseEventKind::Down(MouseButton::Left))
        {
            self.handle_command(Command::ToggleNotifications);
            return;
        }
        if mouse.row == 0
            && matches!(mouse.kind, MouseEventKind::Down(MouseButton::Left))
            && self.composer.is_none()
            && !self.attachment_picker_visible
            && !self.help_visible
            && !self.theme_picker_visible
            && self.confirmation.is_none()
        {
            let mut left = 0usize;
            for index in 0..self.accounts.len() {
                let cells =
                    unicode_width::UnicodeWidthStr::width(self.accounts[index].name.as_str()) + 2;
                if usize::from(mouse.column) >= left && usize::from(mouse.column) < left + cells {
                    self.select_account(index);
                    return;
                }
                left += cells;
                if index + 1 < self.accounts.len() {
                    left += 2;
                }
            }
            if let Some(label) = self.warning_banner_label() {
                let len = unicode_width::UnicodeWidthStr::width(label.as_str());
                if (left..left + len).contains(&usize::from(mouse.column)) {
                    self.inspect_warnings();
                    return;
                }
            }
        }
        if self.attachment_picker_visible || self.patch_dialog.is_some() {
            if self.help_visible {
                return;
            }
            if self.attachment_destination_picker.is_some() {
                let (_, _, files, _, footer) = crate::ui::attachment_destination_regions(
                    ratatui::layout::Rect::new(0, 0, width, height),
                );
                // Only the [s] Save here button is actionable; clicking
                // the Cancel instructions must never unexpectedly write files.
                if mouse.row == footer.y
                    && mouse.column >= footer.x
                    && mouse.column < footer.x.saturating_add(15)
                    && matches!(mouse.kind, MouseEventKind::Down(MouseButton::Left))
                {
                    if self.patch_dialog.is_some() {
                        self.choose_patch_directory();
                    } else {
                        self.save_selected_attachments();
                    }
                    return;
                }
                let Some(picker) = self.attachment_destination_picker.as_mut() else {
                    return;
                };
                match mouse.kind {
                    MouseEventKind::ScrollDown => picker.move_selection(3),
                    MouseEventKind::ScrollUp => picker.move_selection(-3),
                    MouseEventKind::Moved | MouseEventKind::Down(MouseButton::Left)
                        if mouse.column >= files.x
                            && mouse.column < files.right()
                            && mouse.row >= files.y
                            && mouse.row < files.bottom() =>
                    {
                        let visible = usize::from(files.height);
                        let start = picker
                            .selected
                            .saturating_sub(visible / 2)
                            .min(picker.entries.len().saturating_sub(visible));
                        let next = start
                            .saturating_add(usize::from(mouse.row - files.y))
                            .min(picker.entries.len().saturating_sub(1));
                        let already_selected = next == picker.selected;
                        if !already_selected {
                            picker.selected = next;
                            picker.refresh_preview();
                        } else if matches!(mouse.kind, MouseEventKind::Down(MouseButton::Left)) {
                            // Hover selects; clicking a selected folder enters it.
                            if let Some(entry) = picker.entries.get(next)
                                && entry.is_directory
                                && let Err(error) = picker.enter_directory(entry.path.clone())
                            {
                                self.status = StatusLine::error(format!("file browser: {error}"));
                            }
                        }
                    }
                    _ => {}
                }
                return;
            }
            let (_, list, _, _) =
                crate::ui::attachment_regions(ratatui::layout::Rect::new(0, 0, width, height));
            let inside_list = mouse.column >= list.x
                && mouse.column < list.x.saturating_add(list.width)
                && mouse.row > list.y
                && mouse.row < list.y.saturating_add(list.height);
            if inside_list
                && matches!(
                    mouse.kind,
                    MouseEventKind::Moved
                        | MouseEventKind::Down(MouseButton::Left)
                        | MouseEventKind::Drag(MouseButton::Left)
                )
            {
                let rows = usize::from(list.height.saturating_sub(1));
                let start = attachment_list_start(
                    self.attachment_selection,
                    self.attachment_files.len(),
                    rows,
                );
                self.move_attachment_selection(
                    start.saturating_add(usize::from(mouse.row - list.y).saturating_sub(1)),
                );
            }
            match mouse.kind {
                MouseEventKind::ScrollDown => {
                    self.move_attachment_selection(self.attachment_selection.saturating_add(3))
                }
                MouseEventKind::ScrollUp => {
                    self.move_attachment_selection(self.attachment_selection.saturating_sub(3))
                }
                _ => {}
            }
            return;
        }
        if self
            .composer
            .as_ref()
            .is_some_and(|composer| composer.confirm_send)
        {
            self.handle_text_mouse(mouse, viewport);
        }
        if let Some(composer) = self.composer.as_mut()
            && composer.confirm_send
        {
            if !composer.help_visible {
                let delta = match mouse.kind {
                    MouseEventKind::ScrollDown => 1,
                    MouseEventKind::ScrollUp => -1,
                    _ => 0,
                };
                if delta != 0 {
                    let code = if delta > 0 {
                        KeyCode::Down
                    } else {
                        KeyCode::Up
                    };
                    composer.send_preview.clear_pending_motion();
                    composer.handle_preview_motion(KeyEvent::new(code, KeyModifiers::NONE));
                }
            }
            self.mailbox_resizing = false;
            self.preview_resizing = false;
            return;
        }
        if self.composer.is_some() {
            if matches!(mouse.kind, MouseEventKind::Down(MouseButton::Left))
                && mouse.modifiers.is_empty()
                && self.composer.as_ref().is_some_and(|c| {
                    !c.sending
                        && !c.confirm_send
                        && !c.exit_prompt
                        && !c.help_visible
                        && !c.attachment_manager_open
                        && c.file_picker.is_none()
                        && !c.advanced_headers_open
                })
                && let Some(hit) =
                    crate::ui::contact_suggestion_mouse(self, viewport, mouse.column, mouse.row)
            {
                self.text_mouse_drag = None;
                if let Some(id) = hit {
                    self.accept_contact_suggestion(id);
                }
            } else {
                self.handle_text_mouse(mouse, viewport);
            }
            self.mailbox_resizing = false;
            self.preview_resizing = false;
            return;
        }
        if self.message_open {
            self.preview_resizing = false;
            self.handle_text_mouse(mouse, viewport);
            let key = match mouse.kind {
                MouseEventKind::ScrollDown => Some(KeyCode::Down),
                MouseEventKind::ScrollUp => Some(KeyCode::Up),
                _ => None,
            };
            if let Some(code) = key {
                self.handle_key(KeyEvent::new(code, KeyModifiers::NONE));
            }
            self.mailbox_resizing = false;
            return;
        }
        if self.composer.is_some()
            || self.help_visible
            || self.theme_picker_visible
            || self.confirmation.is_some()
        {
            self.mailbox_resizing = false;
            self.preview_resizing = false;
            return;
        }
        let sidebar_width = if self.sidebar_visible {
            crate::ui::mailbox_column_width(width, self.mailbox_width_percent)
        } else {
            0
        };
        let separator = sidebar_width.saturating_sub(1);
        let right_width = width.saturating_sub(sidebar_width);
        let preview_separator = sidebar_width.saturating_add(right_width.saturating_sub(
            crate::ui::preview_column_width(right_width, self.preview_width_percent),
        ));
        if self.preview_split {
            match mouse.kind {
                MouseEventKind::Down(MouseButton::Left)
                    if mouse.row > 0
                        && mouse.row < height.saturating_sub(1)
                        && mouse.column.abs_diff(preview_separator) <= 1 =>
                {
                    self.preview_resizing = true;
                    self.mailbox_resizing = false;
                    return;
                }
                MouseEventKind::Drag(MouseButton::Left) if self.preview_resizing => {
                    self.preview_width_percent =
                        preview_percent_at(mouse.column, sidebar_width, right_width);
                    return;
                }
                MouseEventKind::Up(MouseButton::Left) if self.preview_resizing => {
                    self.preview_resizing = false;
                    self.preview_width_percent =
                        preview_percent_at(mouse.column, sidebar_width, right_width);
                    self.save_panel_width(crate::config::PanelWidth::Preview);
                    self.flush_panel_widths(true);
                    return;
                }
                _ => {}
            }
        }
        if matches!(mouse.kind, MouseEventKind::Down(MouseButton::Left))
            && (mouse.modifiers.is_empty() || mouse.modifiers == KeyModifiers::CONTROL)
            && mouse.row > 0
            && mouse.row < height.saturating_sub(1)
            && (!self.sidebar_visible || mouse.column.abs_diff(separator) > 1)
            && !self.account().is_some_and(|account| account.search_editing)
        {
            if self.sidebar_visible && mouse.column < separator {
                if !mouse.modifiers.is_empty() {
                    return;
                }
                if let Some(account) = self.account() {
                    let start = account
                        .mailbox_view_offset
                        .min(account.mailboxes.len().saturating_sub(1));
                    let index = start.saturating_add(usize::from(mouse.row - 1));
                    if index < account.mailboxes.len() {
                        let delta = index as isize - account.mailbox_index as isize;
                        self.focus = Focus::Messages;
                        self.move_mailbox_list(delta);
                    }
                }
                return;
            }
            let list_right = if self.preview_split {
                preview_separator
            } else {
                width
            };
            if mouse.column >= sidebar_width && mouse.column < list_right {
                let area = ratatui::layout::Rect::new(
                    sidebar_width,
                    1,
                    list_right.saturating_sub(sidebar_width),
                    height.saturating_sub(2),
                );
                if let Some(delta) = crate::ui::message_mouse_delta(self, area, mouse.row) {
                    let arrow = crate::ui::thread_arrow_at(self, area, mouse.column, mouse.row);
                    self.focus = Focus::Messages;
                    self.count_prefix = None;
                    if mouse.modifiers == KeyModifiers::CONTROL {
                        // Select exactly the clicked row, not a Visual range,
                        // and do not advance or open the reader.
                        self.visual_anchor = None;
                        let id = self.account().and_then(|account| {
                            let visible = account.visible_message_indices_shared();
                            let current = visible
                                .iter()
                                .position(|&index| index == account.message_index)
                                .unwrap_or(0);
                            visible
                                .get(current.saturating_add_signed(delta))
                                .map(|&index| account.messages[index].id.clone())
                        });
                        if let Some(id) = id {
                            toggle_message_marks(&mut self.message_marked, &[id]);
                        }
                    } else {
                        self.move_selection(delta);
                        if arrow {
                            self.open_native_thread();
                        } else {
                            self.open_selection();
                        }
                    }
                }
                return;
            }
        }
        if mouse.row > 0 && mouse.row < height.saturating_sub(1) {
            let scrolling = match mouse.kind {
                MouseEventKind::ScrollDown => Some(true),
                MouseEventKind::ScrollUp => Some(false),
                _ => None,
            };
            if let Some(down) = scrolling {
                let mailbox = self.sidebar_visible && mouse.column < separator;
                let key = match (mailbox, down) {
                    (true, true) => KeyCode::Char('J'),
                    (true, false) => KeyCode::Char('K'),
                    (false, true) => KeyCode::Down,
                    (false, false) => KeyCode::Up,
                };
                self.handle_key(KeyEvent::new(key, KeyModifiers::NONE));
                return;
            }
        }
        if !self.sidebar_visible {
            self.mailbox_resizing = false;
            return;
        }
        match mouse.kind {
            MouseEventKind::Down(MouseButton::Left)
                if mouse.row > 0
                    && mouse.row < height.saturating_sub(1)
                    && mouse.column.abs_diff(separator) <= 1 =>
            {
                self.mailbox_resizing = true
            }
            MouseEventKind::Drag(MouseButton::Left) if self.mailbox_resizing => {
                self.mailbox_width_percent = mouse_width_percent(mouse.column, width);
            }
            MouseEventKind::Up(MouseButton::Left) if self.mailbox_resizing => {
                self.mailbox_resizing = false;
                self.mailbox_width_percent = mouse_width_percent(mouse.column, width);
                self.save_panel_width(crate::config::PanelWidth::Mailbox);
                self.flush_panel_widths(true);
            }
            _ => {}
        }
    }

    pub(super) fn click_reader_link(&mut self, viewport: ratatui::layout::Rect, x: u16, y: u16) {
        let Some((account_index, id, html, scroll, area)) =
            self.reader_mouse_links.context.as_ref()
        else {
            return;
        };
        if *account_index != self.account_index
            || area.width != viewport.width
            || area.height != viewport.height.saturating_sub(2)
        {
            return;
        }
        if !self.account().is_some_and(|account| {
            account.preview_scroll == *scroll
                && account
                    .selected_message()
                    .is_some_and(|message| &message.id == id)
                && account.selected_body().is_some_and(|body| {
                    (body.has_html_alternative() && account.prefer_html) == *html
                })
        }) {
            return;
        }
        let Some((_, row, column)) = self
            .reader_mouse_links
            .hits
            .iter()
            .find(|(rect, _, _)| {
                x >= rect.x && x < rect.right() && y >= rect.y && y < rect.bottom()
            })
            .copied()
        else {
            return;
        };
        self.reader_navigation.row = row;
        self.reader_navigation.column = column;
        self.reader_navigation.preferred_column = None;
        self.reader_navigation.smooth_target = None;
        self.reader_navigation.pending_g = false;
        self.reader_pending_inner_object = false;
        self.count_prefix = None;
        // Do not launch file:// or arbitrary registered handlers from an email.
        if self.link_under_reader_cursor().is_some_and(|url| {
            url.starts_with("http://") || url.starts_with("https://") || url.starts_with("mailto:")
        }) {
            self.open_reader_link();
        }
    }

    fn handle_help_mouse(&mut self, mouse: MouseEvent, viewport: ratatui::layout::Rect) -> bool {
        use crate::app::{NOTICE_HELP_ENTRIES, PICKER_HELP_ENTRIES};
        if self.setup.is_some()
            || self.confirmation.is_some()
            || self.detach_confirmation.is_some()
            || self.remove_account_confirmation.is_some()
            || self.draft_resume_prompt_open()
            || self.theme_picker_visible
            || self.manual_review_visible
        {
            return false;
        }
        let (entries, query, selected, scroll, context) = if let Some(modal) =
            self.contacts_modal.as_ref()
        {
            if !modal.help {
                return false;
            }
            (
                CONTACT_HELP_ENTRIES,
                modal.help_query.as_str(),
                modal.help_selected,
                modal.help_scroll,
                1,
            )
        } else if self.patch_dialog.is_some() || self.attachment_destination_picker.is_some() {
            let Some(picker) = self
                .attachment_destination_picker
                .as_ref()
                .filter(|p| p.help_visible)
            else {
                return false;
            };
            (
                if self.patch_dialog.is_some() {
                    crate::app::PATCH_DIRECTORY_HELP
                } else {
                    DESTINATION_HELP_ENTRIES
                },
                picker.help_query.as_str(),
                picker.help_selected,
                picker.help_scroll,
                2,
            )
        } else if self.show_startup_warnings {
            if !self.notices.help {
                return false;
            }
            (
                NOTICE_HELP_ENTRIES,
                self.notices.help_query.as_str(),
                self.notices.help_selected,
                self.notices.help_scroll,
                3,
            )
        } else if let Some(composer) = self.composer.as_ref() {
            if composer.help_visible {
                (
                    composer.compose_help_entries(),
                    composer.help_query.as_str(),
                    composer.help_selected,
                    composer.help_scroll,
                    4,
                )
            } else if let Some(picker) = composer.file_picker.as_ref().filter(|p| p.help_visible) {
                (
                    PICKER_HELP_ENTRIES,
                    picker.help_query.as_str(),
                    picker.help_selected,
                    picker.help_scroll,
                    5,
                )
            } else {
                return false;
            }
        } else if self.help_visible {
            (
                if self.attachment_picker_visible {
                    ATTACHMENT_HELP_ENTRIES
                } else {
                    HELP_ENTRIES
                },
                self.help_query.as_str(),
                self.help_selected,
                self.help_scroll,
                0,
            )
        } else {
            return false;
        };
        if self.keymap_capture { return true; }
        if !mouse.modifiers.is_empty()
            || !matches!(mouse.kind, MouseEventKind::Down(MouseButton::Left))
        {
            return true;
        }
        let Some(entry) = crate::ui::help_mouse_entry(
            viewport,
            entries,
            query,
            selected,
            scroll,
            mouse.column,
            mouse.row,
        ) else {
            return true;
        };
        // The global palette contains both browser and reader commands. Never
        // let a shared shortcut execute its unrelated meaning in another view.
        if context == 0
            && !self.attachment_picker_visible
            && ((entry.category == "Message"
                && !self.message_open
                && !matches!(entry.key, "Ctrl-a" | "e / E" | "Esc"))
                || (self.message_open
                    && (entry.category == "Mail actions"
                        || (entry.category == "Navigation"
                            && !matches!(entry.key, "gg / G" | "Ctrl-j / Ctrl-k")))))
        {
            return true;
        }
        if context == 1
            && self
                .contacts_modal
                .as_ref()
                .is_some_and(|modal| modal.edit.is_some() || modal.confirm_delete)
        {
            return true;
        }
        if context == 3 && (self.notices.detail.is_some() || !self.notices.confirming.is_empty()) {
            return true;
        }
        if context == 5
            && entry.key == "Enter (search)"
            && self
                .composer
                .as_ref()
                .and_then(|c| c.file_picker.as_ref())
                .is_none_or(|picker| picker.search_query.is_none())
        {
            return true;
        }
        if context == 1
            && entry.category == "Search"
            && entry.key == "Enter / Esc"
            && self
                .contacts_modal
                .as_ref()
                .is_none_or(|modal| !modal.searching)
        {
            return true;
        }
        if context == 4 {
            let composer = self.composer.as_ref().expect("compose help");
            if composer.attachment_manager_open
                || composer.advanced_headers_open
                || composer.sending
            {
                return true;
            }
            if entry.category == "Send preview" && !composer.confirm_send {
                return true;
            }
            if !composer.confirm_send
                && ((entry.key.contains("(normal)") && composer.mode != ComposeMode::Normal)
                    || (entry.key.contains("(insert") && composer.mode != ComposeMode::Insert)
                    || (entry.key.contains("body)") && composer.field != ComposeField::Body)
                    || (entry.key.contains("suggestion)") && composer.mode != ComposeMode::Insert)
                    || (entry.key.contains("(visual)") && composer.mode != ComposeMode::Visual)
                    || (entry.key.contains("then y") && composer.mode != ComposeMode::Visual)
                    || (entry.key == "C / Shift-C" && composer.mode == ComposeMode::Insert)
                    || (entry.key.starts_with("Tab / Shift-Tab")
                        && composer.field == ComposeField::Body))
            {
                return true;
            }
        }
        // These rows describe shortcuts inside another modal; clicking them
        // must not execute a same-letter command in the current browser.
        if matches!(entry.category, "Global search" | "Scheduled" | "Schedule") {
            return true;
        }
        let binding = if context == 0 && !self.attachment_picker_visible {
            self.keymap.display_key(if self.message_open { "reader" } else { "mail" }, &entry)
        } else if context == 1 {
            self.keymap.display_key("contacts", &entry)
        } else if context == 4 {
            self.keymap.display_key(if self.composer.as_ref().is_some_and(|c| c.confirm_send) { "compose_review" } else { "compose_normal" }, &entry)
        } else { entry.key.to_owned() };
        let Some(keys) = help_click_keys(&binding) else {
            return true;
        };
        // Close through the existing handler, which also clears modal state
        // and invalidates attachment graphics. Reuse the normal key actions.
        self.handle_key(KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE));
        // Never dispatch if closing the palette was intercepted by a modal.
        if self.help_visible
            || self.contacts_modal.as_ref().is_some_and(|m| m.help)
            || self.notices.help
            || self.composer.as_ref().is_some_and(|c| {
                c.help_visible || c.file_picker.as_ref().is_some_and(|p| p.help_visible)
            })
            || self
                .attachment_destination_picker
                .as_ref()
                .is_some_and(|p| p.help_visible)
        {
            return true;
        }
        if context == 4
            && (entry.key.contains("suggestion")
                || matches!(entry.key, "Ctrl-j / Ctrl-k" | "Ctrl-n / Ctrl-p"))
            && self.contact_suggestions().is_empty()
        {
            return true;
        }
        if context == 4 && entry.key == "Ctrl-p" && !self.contact_suggestions().is_empty() {
            return true;
        }
        for key in keys {
            self.handle_key(key);
        }
        true
    }
}

/// Interpret the primary advertised shortcut. Multiple alternative actions
/// retain their keyboard-only secondary shortcut; placeholders are not keys.
fn help_click_keys(label: &str) -> Option<Vec<KeyEvent>> {
    if label == "?" || label == "Mouse wheel" {
        return None;
    }
    let first = if label.contains("then y") {
        "y"
    } else {
        label.split(" / ").next()?
    };
    let first = first.split_whitespace().next()?;
    if matches!(first, "gg" | "yy") {
        return Some(
            first
                .chars()
                .map(|ch| KeyEvent::new(KeyCode::Char(ch), KeyModifiers::NONE))
                .collect(),
        );
    }
    let mut modifiers = KeyModifiers::NONE;
    let mut key = first;
    while let Some((prefix, rest)) = key.split_once('-') {
        match prefix {
            "Ctrl" => modifiers |= KeyModifiers::CONTROL,
            "Alt" => modifiers |= KeyModifiers::ALT,
            "Shift" => modifiers |= KeyModifiers::SHIFT,
            _ => break,
        }
        key = rest;
    }
    let code = match key {
        "Enter" => KeyCode::Enter,
        "Esc" => KeyCode::Esc,
        "Space" => KeyCode::Char(' '),
        "Tab" => KeyCode::Tab,
        "Backspace" => KeyCode::Backspace,
        "Home" => KeyCode::Home,
        "End" => KeyCode::End,
        "PageUp" => KeyCode::PageUp,
        "PageDown" => KeyCode::PageDown,
        "↑" => KeyCode::Up,
        "↓" => KeyCode::Down,
        "←" => KeyCode::Left,
        "→" => KeyCode::Right,
        _ => {
            let mut chars = key.chars();
            let ch = chars.next()?;
            if chars.next().is_some() {
                return None;
            }
            KeyCode::Char(ch)
        }
    };
    Some(vec![KeyEvent::new(code, modifiers)])
}
