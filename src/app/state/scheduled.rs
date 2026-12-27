//! Inspect and cancel only unsent, durable scheduled messages.
use super::*;
use anyhow::Context;
use crate::outgoing::outbox::SendState;

#[derive(Clone)]
pub(crate) struct ScheduledRow {
    owner: usize,
    id: String,
    pub(crate) sender: String,
    pub(crate) subject: String,
    pub(crate) date: String,
    due: u64,
}

#[derive(Default)]
pub(crate) struct ScheduledView {
    pub(crate) selected: usize,
    pub(crate) rows: Vec<ScheduledRow>,
    pub(crate) confirm: bool,
    pub(crate) scroll: usize,
    pub(crate) height: usize,
    pub(crate) smooth_target: Option<usize>,
    pub(crate) detail: bool,
    pub(crate) detail_scroll: u16,
    pub(crate) help: bool,
    pub(crate) help_query: String,
    pub(crate) help_selected: usize,
    pub(crate) help_scroll: usize,
    pending_g: bool,
}

impl App {
    pub(super) fn open_scheduled_view(&mut self) {
        let mut view = ScheduledView::default();
        for (owner, account) in self.accounts.iter().enumerate() {
            for record in &account.outbox {
                if record.state != SendState::Queued || account.inflight_outbox.values().any(|id| id == &record.id) {
                    continue;
                }
                let Some(due) = record.not_before_ms else { continue; };
                // Short undo-send delays are also durable, and can safely be
                // cancelled by the same mechanism while still queued.
                let time = DateTime::<Utc>::from_timestamp_millis(due.min(i64::MAX as u64) as i64)
                    .map(|date| date.with_timezone(&Local).format(if self.military_time { "%b %d %H:%M" } else { "%b %d %I:%M %p" }).to_string())
                    .unwrap_or_else(|| "invalid time".to_owned());
                view.rows.push(ScheduledRow {
                    owner, id: record.id.clone(), due,
                    sender: record.message.to.clone(),
                    subject: record.message.subject.clone(),
                    date: time,
                });
            }
        }
        view.rows.sort_by_key(|row| row.due);
        self.scheduled_view = Some(view);
        self.status = StatusLine::context("Scheduled Email");
    }

    pub(crate) fn scheduled_message(&self) -> Option<&OutgoingMessage> {
        let view = self.scheduled_view.as_ref()?;
        let row = view.rows.get(view.selected)?;
        self.accounts.get(row.owner)?.outbox.iter()
            .find(|entry| entry.id == row.id && entry.state == SendState::Queued)
            .map(|entry| &entry.message)
    }

    pub(super) fn handle_scheduled_key(&mut self, key: KeyEvent) {
        let Some(view) = self.scheduled_view.as_mut() else { return; };
        if view.help {
            if crate::app::help_palette::handle_help_key(key, SCHEDULED_HELP,
                &mut view.help_query, &mut view.help_selected, &mut view.help_scroll,
                crate::app::help_palette::HelpKeys::MODAL) { view.help = false; }
            return;
        }
        if key.code == KeyCode::Char('?') {
            view.help = true; view.help_query.clear(); view.help_selected = 0; view.help_scroll = 0;
            return;
        }
        if view.confirm {
            match key.code {
                KeyCode::Esc | KeyCode::Char('n') => view.confirm = false,
                KeyCode::Enter | KeyCode::Char('y') => {
                    if let Some(row) = view.rows.get(view.selected).cloned() { self.cancel_scheduled(row); }
                }
                _ => {}
            }
            return;
        }
        if view.detail {
            match key.code {
                KeyCode::Esc | KeyCode::Char('q') => view.detail = false,
                KeyCode::Char('j') | KeyCode::Down => view.detail_scroll = view.detail_scroll.saturating_add(1),
                KeyCode::Char('k') | KeyCode::Up => view.detail_scroll = view.detail_scroll.saturating_sub(1),
                KeyCode::PageDown => view.detail_scroll = view.detail_scroll.saturating_add(view.height.max(1) as u16),
                KeyCode::PageUp => view.detail_scroll = view.detail_scroll.saturating_sub(view.height.max(1) as u16),
                KeyCode::Char('g') => view.detail_scroll = 0,
                _ => {}
            }
            return;
        }
        if key.modifiers.contains(KeyModifiers::CONTROL) {
            match key.code {
                KeyCode::Char('j' | 'k') => {
                    let delta = if key.code == KeyCode::Char('j') { SMOOTH_SCROLL_ROWS } else { -SMOOTH_SCROLL_ROWS };
                    view.smooth_target = Some(bounded_index(view.smooth_target.unwrap_or(view.selected), view.rows.len(), delta));
                }
                KeyCode::Char('r') => self.open_scheduled_view(),
                _ => {}
            }
            return;
        }
        view.smooth_target = None;
        match key.code {
            KeyCode::Esc | KeyCode::Char('q') => self.scheduled_view = None,
            KeyCode::Up | KeyCode::Char('k') => view.selected = view.selected.saturating_sub(1),
            KeyCode::Down | KeyCode::Char('j') => view.selected = (view.selected + 1).min(view.rows.len().saturating_sub(1)),
            KeyCode::PageUp => view.selected = view.selected.saturating_sub(view.height.max(1)),
            KeyCode::PageDown => view.selected = (view.selected + view.height.max(1)).min(view.rows.len().saturating_sub(1)),
            KeyCode::Char('g') if view.pending_g => { view.selected = 0; view.pending_g = false; }
            KeyCode::Char('g') => view.pending_g = true,
            KeyCode::Char('G') => view.selected = view.rows.len().saturating_sub(1),
            KeyCode::Enter if !view.rows.is_empty() => { view.detail = true; view.detail_scroll = 0; }
            KeyCode::Char('d') if !view.rows.is_empty() => view.confirm = true,
            KeyCode::Char('r') => self.open_scheduled_view(),
            _ => {}
        }
    }

    fn cancel_scheduled(&mut self, row: ScheduledRow) {
        let result = (|| -> anyhow::Result<()> {
            let account = self.accounts.get_mut(row.owner).context("account changed")?;
            anyhow::ensure!(!account.inflight_outbox.values().any(|id| id == &row.id)
                && account.outbox.iter().any(|entry| entry.id == row.id
                    && entry.state == SendState::Queued && entry.not_before_ms == Some(row.due)),
                "scheduled email is no longer waiting; cancellation refused");
            let next = account.outbox.iter().filter(|entry| entry.id != row.id).cloned().collect::<Vec<_>>();
            account.outbox_store.as_ref().context("outbox unavailable")?.save(&next)?;
            account.outbox = next;
            account.offline_notice_sends.remove(&row.id);
            Ok(())
        })();
        self.open_scheduled_view();
        self.status = match result {
            Ok(()) => StatusLine::info("Scheduled email cancelled and discarded"),
            Err(error) => StatusLine::error(format!("Cannot cancel email: {error:#}")),
        };
    }
}


pub(crate) const SCHEDULED_HELP: &[crate::app::HelpEntry] = &[
    crate::app::HelpEntry { category: "Navigation", key: "j / k", description: "move down / up" },
    crate::app::HelpEntry { category: "Navigation", key: "Ctrl-j / Ctrl-k", description: "smooth scroll" },
    crate::app::HelpEntry { category: "Navigation", key: "gg / G", description: "first / last email" },
    crate::app::HelpEntry { category: "Navigation", key: "PageUp / PageDown", description: "page up / down" },
    crate::app::HelpEntry { category: "Actions", key: "Enter", description: "inspect scheduled draft" },
    crate::app::HelpEntry { category: "Actions", key: "d", description: "cancel and discard (confirm)" },
    crate::app::HelpEntry { category: "Actions", key: "r", description: "refresh scheduled emails" },
    crate::app::HelpEntry { category: "Window", key: "Esc", description: "back / close" },
];
