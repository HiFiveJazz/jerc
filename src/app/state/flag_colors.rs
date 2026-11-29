//! Server-backed colored flags. A picker snapshots stable identities, not row indices.
use super::*;
use crate::app::FLAG_PICKER_SHORTCUTS;
use crate::model::FlagColor;
use ratatui::layout::Rect;

pub(super) const FLAG_PICKER_HELP: &[crate::app::HelpEntry] = &[
    crate::app::HelpEntry {
        category: "Flag color",
        key: "c / 0",
        description: "clear flag",
    },
    crate::app::HelpEntry {
        category: "Flag color",
        key: "r / 1",
        description: "red flag",
    },
    crate::app::HelpEntry {
        category: "Flag color",
        key: "o / 2",
        description: "orange flag",
    },
    crate::app::HelpEntry {
        category: "Flag color",
        key: "y / 3",
        description: "yellow flag",
    },
    crate::app::HelpEntry {
        category: "Flag color",
        key: "g / 4",
        description: "green flag",
    },
    crate::app::HelpEntry {
        category: "Flag color",
        key: "b / 5",
        description: "blue flag",
    },
    crate::app::HelpEntry {
        category: "Flag color",
        key: "p / 6",
        description: "purple flag",
    },
    crate::app::HelpEntry {
        category: "Flag color",
        key: "a / 7",
        description: "gray flag",
    },
    crate::app::HelpEntry {
        category: "Flag color",
        key: "Enter",
        description: "apply selected color",
    },
    crate::app::HelpEntry {
        category: "Flag color",
        key: "Esc",
        description: "cancel picker",
    },
    crate::app::HelpEntry {
        category: "Flag color",
        key: "h / j / k / l",
        description: "navigate colors",
    },
    crate::app::HelpEntry {
        category: "Flag color",
        key: "Mouse click",
        description: "apply clicked color",
    },
];

fn flag_picker_choice(ch: char) -> Option<usize> {
    match ch {
        '0' => Some(FLAG_PICKER_SHORTCUTS.len() - 1),
        '1'..='7' => Some(usize::from(ch as u8 - b'1')),
        _ => FLAG_PICKER_SHORTCUTS
            .iter()
            .position(|shortcut| shortcut.eq_ignore_ascii_case(&ch)),
    }
}

pub(crate) struct FlagPicker {
    pub(crate) selected: usize,
    account: usize,
    mailbox: String,
    identity: CacheIdentity,
    ids: Vec<MessageId>,
}

/// Request correlation; durable desired state is stored separately.
pub(super) struct PendingFlagColor {
    pub(super) request_id: u64,
    pub(super) mailbox: String,
    pub(super) identity: CacheIdentity,
    pub(super) ids: Vec<MessageId>,
    pub(super) color: Option<FlagColor>,
}

impl AccountState {
    fn can_queue_flags(&self) -> bool {
        self.flag_store.is_some()
    }

    fn can_write_flags_now(&self) -> bool {
        !self.connecting
            && self.capabilities.is_some_and(|c| c.flags)
            && !self.cached_mailbox_unverified()
    }

    pub(super) fn has_blocking_quit_writes(&self) -> bool {
        let durable = self
            .pending_flag_colors
            .iter()
            .filter(|pending| {
                self.deferred_flags.iter().any(|entry| {
                    entry.mailbox == pending.mailbox
                        && entry.identity.same_generation(&pending.identity)
                        && entry.ids == pending.ids
                        && entry.color == pending.color
                })
            })
            .map(|pending| pending.request_id)
            .collect::<Vec<_>>();
        self.worker.has_unacknowledged_writes_except(&durable)
    }

    fn queue_flag_intent(&mut self, entry: cache::FlagIntent) -> std::io::Result<()> {
        let store = self
            .flag_store
            .as_ref()
            .ok_or_else(|| std::io::Error::other("flag journal unavailable"))?;
        // Only exact, consecutive duplicates are redundant. Preserve FIFO order
        // across other mutations and differently colored assignments.
        if self.deferred_flags.last() == Some(&entry) {
            return Ok(());
        }
        self.deferred_flags.push(entry);
        if let Err(error) = store.save(&self.deferred_flags) {
            self.deferred_flags.pop();
            return Err(error);
        }
        Ok(())
    }

    pub(super) fn pump_deferred_flags(&mut self) {
        if self.connecting
            || self.mailboxes_loading
            || self.capabilities.is_none_or(|c| !c.flags)
            || !self.pending_flag_colors.is_empty()
        {
            return;
        }
        let Some(entry) = self.deferred_flags.first() else {
            return;
        };
        // The backend validates the saved identity before touching any IDs.
        if let Ok(request_id) = self.worker.post(ActionKind::SetFlagColor {
            mailbox: entry.mailbox.clone(),
            identity: entry.identity.clone(),
            ids: entry.ids.clone(),
            color: entry.color,
        }) {
            self.pending_flag_colors.push(PendingFlagColor {
                request_id,
                mailbox: entry.mailbox.clone(),
                identity: entry.identity.clone(),
                ids: entry.ids.clone(),
                color: entry.color,
            });
        }
    }

    pub(super) fn finish_flag_request(
        &mut self,
        request_id: u64,
        retry: bool,
    ) -> std::io::Result<()> {
        let Some(index) = self
            .pending_flag_colors
            .iter()
            .position(|pending| pending.request_id == request_id)
        else {
            return Ok(());
        };
        let pending = self.pending_flag_colors.remove(index);
        if retry {
            return Ok(());
        }
        if self.deferred_flags.first().is_some_and(|entry| {
            entry.mailbox == pending.mailbox
                && entry.identity.same_generation(&pending.identity)
                && entry.ids == pending.ids
                && entry.color == pending.color
        }) {
            let entry = self.deferred_flags.remove(0);
            if let Some(store) = &self.flag_store
                && let Err(error) = store.save(&self.deferred_flags)
            {
                self.deferred_flags.insert(0, entry);
                return Err(error);
            }
        }
        Ok(())
    }

    pub(crate) fn display_flag_colors(&self, message: &MessageSummary) -> MessageFlags {
        let mut flags = message.flags;
        if self.pending_flag_colors.is_empty() && self.deferred_flags.is_empty() {
            return flags;
        }
        let Some(mailbox) = self.current_mailbox.as_ref() else {
            return flags;
        };
        let Some(identity) = self.cache_identities.get(mailbox) else {
            return flags;
        };
        // The newest local intent wins even while an older request is in flight.
        if let Some(pending) = self.deferred_flags.iter().rev().find(|pending| {
            pending.mailbox == *mailbox
                && pending.identity.same_generation(identity)
                && pending.ids.contains(&message.id)
        }) {
            flags.set_flag_color(pending.color);
            return flags;
        }
        if let Some(pending) = self.pending_flag_colors.iter().rev().find(|pending| {
            pending.mailbox == *mailbox
                && pending.identity.same_generation(identity)
                && pending.ids.contains(&message.id)
        }) {
            flags.set_flag_color(pending.color);
        }
        flags
    }
}

impl App {
    pub(crate) fn flag_label(&self, color: FlagColor) -> &str {
        let name = self.flag_labels[color as usize].trim();
        if name.is_empty() { color.name() } else { name }
    }

    pub(super) fn open_flag_picker(&mut self) {
        self.count_prefix = None;
        let Some(account) = self.account() else {
            return;
        };
        let Some(mailbox) = account.current_mailbox.as_ref() else {
            return;
        };
        let Some(identity) = account.cache_identities.get(mailbox) else {
            self.status =
                StatusLine::error("colored flags require a verified IMAP or JMAP mailbox");
            return;
        };
        if account.capabilities.is_some_and(|c| !c.flags)
            || account.native_view.is_some()
            || (!account.can_queue_flags() && !account.can_write_flags_now())
        {
            self.status = StatusLine::error("open a connected, verified mailbox to change flags");
            return;
        }
        let ids = if self.message_open {
            account
                .selected_message()
                .map(|m| vec![m.id.clone()])
                .unwrap_or_default()
        } else {
            self.selected_message_ids()
        };
        if ids.is_empty() {
            return;
        }
        if ids.len() > 128 {
            self.status = StatusLine::error("select at most 128 messages to change flags");
            return;
        }
        if !ids.iter().all(|id| identity.accepts(id)) {
            self.status = StatusLine::error("message identity changed; refresh before flagging");
            return;
        }
        let selected = account
            .selected_message()
            .and_then(|m| account.display_flag_colors(m).flag_color())
            .map_or(0, |color| color as usize);
        self.flag_picker = Some(FlagPicker {
            selected,
            account: self.account_index,
            mailbox: mailbox.clone(),
            identity: identity.generation(),
            ids,
        });
    }

    pub(super) fn handle_flag_picker_key(&mut self, key: KeyEvent) {
        if key
            .modifiers
            .intersects(KeyModifiers::CONTROL | KeyModifiers::ALT)
        {
            return;
        }
        let Some(picker) = self.flag_picker.as_mut() else {
            return;
        };
        match key.code {
            KeyCode::Esc => self.flag_picker = None,
            KeyCode::Char('?') => self.open_help(),
            KeyCode::Char('j' | 'l') | KeyCode::Down | KeyCode::Right => {
                picker.selected = (picker.selected + 1) % 8
            }
            KeyCode::Char('k' | 'h') | KeyCode::Up | KeyCode::Left => {
                picker.selected = (picker.selected + 7) % 8
            }
            KeyCode::Enter => {
                let selected = picker.selected;
                self.apply_flag_picker(selected);
            }
            KeyCode::Char(ch) => {
                if let Some(choice) = flag_picker_choice(ch) {
                    self.apply_flag_picker(choice);
                }
            }
            _ => {}
        }
    }

    pub(super) fn handle_flag_picker_mouse(&mut self, mouse: MouseEvent, viewport: Rect) {
        if !matches!(mouse.kind, MouseEventKind::Down(MouseButton::Left))
            || !mouse.modifiers.is_empty()
        {
            return;
        }
        let Some(picker) = self.flag_picker.as_ref() else {
            return;
        };
        let (area, first) = crate::ui::flag_picker_region(viewport, picker.selected);
        if mouse.column > area.x
            && mouse.column < area.right().saturating_sub(1)
            && mouse.row > area.y
            && mouse.row < area.bottom().saturating_sub(1)
        {
            let row = first + usize::from(mouse.row - area.y - 1);
            if row < 8 {
                self.apply_flag_picker(row);
            }
        }
    }

    fn apply_flag_picker(&mut self, selected: usize) {
        let Some(picker) = self.flag_picker.take() else {
            return;
        };
        let Some(account) = self.accounts.get_mut(picker.account) else {
            return;
        };
        if picker.account != self.account_index
            || account.current_mailbox.as_deref() != Some(picker.mailbox.as_str())
            || account.capabilities.is_some_and(|c| !c.flags)
            || (!account.can_queue_flags() && !account.can_write_flags_now())
            || account.native_view.is_some()
            || !account
                .cache_identities
                .get(&picker.mailbox)
                .is_some_and(|id| id.same_generation(&picker.identity))
            || picker
                .ids
                .iter()
                .any(|id| !account.messages.iter().any(|m| &m.id == id))
        {
            self.status = StatusLine::error("mailbox changed; reopen the flag picker");
            return;
        }
        let color = FlagColor::ALL.get(selected).copied();
        let total = picker.ids.len();
        if account.can_queue_flags() {
            self.status = match account.queue_flag_intent(cache::FlagIntent {
                mailbox: picker.mailbox,
                identity: picker.identity,
                ids: picker.ids,
                color,
            }) {
                Ok(()) => {
                    account.pump_deferred_flags();
                    if !self.message_open {
                        self.visual_anchor = None;
                        self.message_marked.clear();
                    }
                    StatusLine::temporary(
                        format!("updated {total} message flag(s)"),
                        Duration::from_secs(2),
                    )
                }
                Err(error) => StatusLine::error(format!("flag change not saved: {error}")),
            };
            return;
        }
        // Without durable storage, retain the original online-only safety path.
        // Keep queued UI state bounded, and never show a write that was not
        // accepted by the worker. Writes use its existing FIFO mutation queue.
        if account.pending_flag_colors.len() >= 8 {
            self.status = StatusLine::error("flag updates pending; retry after synchronization");
            return;
        }
        self.status = match account.worker.post(ActionKind::SetFlagColor {
            mailbox: picker.mailbox.clone(),
            identity: picker.identity.clone(),
            ids: picker.ids.clone(),
            color,
        }) {
            Ok(request_id) => {
                account.pending_flag_colors.push(PendingFlagColor {
                    request_id,
                    mailbox: picker.mailbox,
                    identity: picker.identity,
                    ids: picker.ids,
                    color,
                });
                if !self.message_open {
                    self.visual_anchor = None;
                    self.message_marked.clear();
                }
                StatusLine::info(format!("updating {total} message flag(s)…"))
            }
            Err(_) => StatusLine::error("flag update could not be queued; worker busy"),
        };
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn picker_letter_shortcuts_match_colors_and_numeric_aliases() {
        for (index, (key, color)) in [
            ('r', FlagColor::Red),
            ('o', FlagColor::Orange),
            ('y', FlagColor::Yellow),
            ('g', FlagColor::Green),
            ('b', FlagColor::Blue),
            ('p', FlagColor::Purple),
            ('a', FlagColor::Gray),
        ]
        .into_iter()
        .enumerate()
        {
            assert_eq!(FlagColor::ALL[flag_picker_choice(key).unwrap()], color);
            assert_eq!(flag_picker_choice(key.to_ascii_uppercase()), Some(index));
            assert_eq!(
                flag_picker_choice(char::from(b'1' + index as u8)),
                Some(index)
            );
        }
        assert_eq!(flag_picker_choice('c'), Some(7));
        assert_eq!(flag_picker_choice('0'), Some(7));
        for key in ['h', 'j', 'k', 'l', '?', 'z', '8', '9'] {
            assert_eq!(flag_picker_choice(key), None);
        }
    }

    #[test]
    fn picker_letter_keys_dispatch_immediately_without_enter() {
        let config: crate::config::Config = toml::from_str("[ui]\n").unwrap();
        let mut app = App::new(&config, vec![]);
        for key in FLAG_PICKER_SHORTCUTS {
            app.flag_picker = Some(FlagPicker {
                selected: 0,
                account: 0,
                mailbox: "INBOX".into(),
                identity: CacheIdentity::Imap(1),
                ids: vec![],
            });
            app.handle_key(KeyEvent::new(KeyCode::Char(key), KeyModifiers::CONTROL));
            assert!(app.flag_picker.is_some());
            app.handle_key(KeyEvent::new(KeyCode::Char(key), KeyModifiers::NONE));
            // Applying consumes the picker even when no account is available.
            assert!(app.flag_picker.is_none(), "shortcut {key} did not apply");
        }
    }

    #[test]
    fn picker_help_returns_to_original_selection() {
        let config: crate::config::Config = toml::from_str("[ui]\n").unwrap();
        let mut app = App::new(&config, vec![]);
        app.flag_picker = Some(FlagPicker {
            selected: 4,
            account: 0,
            mailbox: "INBOX".into(),
            identity: CacheIdentity::Imap(1),
            ids: vec![],
        });
        app.handle_key(KeyEvent::new(KeyCode::Char('?'), KeyModifiers::NONE));
        assert!(app.help_visible);
        assert_eq!(app.active_help_entries(), FLAG_PICKER_HELP);
        app.handle_key(KeyEvent::new(KeyCode::Char('j'), KeyModifiers::NONE));
        assert_eq!(app.flag_picker.as_ref().unwrap().selected, 4);
        app.handle_key(KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE));
        assert!(!app.help_visible);
        assert_eq!(app.flag_picker.as_ref().unwrap().selected, 4);
        app.handle_key(KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE));
        assert!(app.flag_picker.is_none());
    }
}
