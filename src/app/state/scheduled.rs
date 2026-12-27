//! Inspect and cancel only unsent, durable scheduled messages.
use super::*;
use anyhow::Context;
use crate::outgoing::outbox::SendState;

#[derive(Clone)]
pub(crate) struct ScheduledRow {
    owner: usize,
    id: String,
    pub(crate) label: String,
    due: u64,
}

#[derive(Default)]
pub(crate) struct ScheduledView {
    pub(crate) selected: usize,
    pub(crate) rows: Vec<ScheduledRow>,
    pub(crate) confirm: bool,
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
                    .map(|date| date.with_timezone(&Local).format(if self.military_time { "%Y-%m-%d %H:%M %Z" } else { "%Y-%m-%d %I:%M %p %Z" }).to_string())
                    .unwrap_or_else(|| "invalid time".to_owned());
                view.rows.push(ScheduledRow {
                    owner, id: record.id.clone(), due,
                    label: format!("{}  |  {}  |  {}", time, account.name, record.message.subject),
                });
            }
        }
        view.rows.sort_by_key(|row| row.due);
        self.scheduled_view = Some(view);
    }

    pub(super) fn handle_scheduled_key(&mut self, key: KeyEvent) {
        let Some(view) = self.scheduled_view.as_mut() else { return; };
        if view.confirm {
            match key.code {
                KeyCode::Esc | KeyCode::Char('n') => view.confirm = false,
                KeyCode::Enter | KeyCode::Char('y') => {
                    if let Some(row) = view.rows.get(view.selected).cloned() {
                        self.cancel_scheduled(row);
                    }
                }
                _ => {}
            }
            return;
        }
        match key.code {
            KeyCode::Esc | KeyCode::Char('q') => self.scheduled_view = None,
            KeyCode::Up | KeyCode::Char('k') => view.selected = view.selected.saturating_sub(1),
            KeyCode::Down | KeyCode::Char('j') => view.selected = (view.selected + 1).min(view.rows.len().saturating_sub(1)),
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
