//! Session-only notification queue. It does not persist credentials, server
//! errors or UI identities, and never changes the operation journals.
use super::*;

const HISTORY_LIMIT: usize = 64;
const VISIBLE_LIMIT: usize = 3;
const MESSAGE_LIMIT: usize = 16 * 1024;

#[derive(Debug, Clone)]
pub(crate) struct ToastEntry {
    pub id: u64,
    pub text: String,
    pub is_error: bool,
    pub repeats: u32,
    deadline: Option<Instant>,
}

impl ToastEntry {
    fn history_id(&self) -> String {
        format!("toast:{}", self.id)
    }
}

#[derive(Debug, Default)]
pub(super) struct ToastState {
    last_status: u64,
    history: VecDeque<ToastEntry>,
    /// A live operation card has no timeout and does not pollute history.
    send_progress: Option<ToastEntry>,
    hits: Vec<(ratatui::layout::Rect, u64)>,
}

fn bounded_text(text: &str) -> String {
    let mut end = text.len().min(MESSAGE_LIMIT);
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    let mut result: String = text[..end]
        .chars()
        .map(|ch| {
            if ch.is_control() && ch != '\n' && ch != '\t' {
                ' '
            } else {
                ch
            }
        })
        .collect();
    if end < text.len() {
        result.push_str("\n… (message too large)");
    }
    result
}

impl ToastState {
    fn update_send_progress(&mut self, text: Option<&str>) -> bool {
        if self.send_progress.as_ref().map(|entry| entry.text.as_str()) == text {
            return false;
        }
        self.send_progress = text.map(|text| ToastEntry {
            id: StatusLine::next_revision(),
            text: text.into(),
            is_error: false,
            repeats: 1,
            deadline: None,
        });
        true
    }

    fn refresh(&mut self, status: &StatusLine, now: Instant) -> bool {
        let mut changed = false;
        for toast in &mut self.history {
            if toast.deadline.is_some_and(|deadline| deadline <= now) {
                toast.deadline = None;
                changed = true;
            }
        }
        if self.last_status == status.revision {
            return changed;
        }
        self.last_status = status.revision;
        if !status.toast || status.text.trim().is_empty() {
            return changed;
        }

        let text = bounded_text(&status.text);
        // Repeated background failures update one card, not a new stack of
        // identical cards. Do not perpetually extend its visible lifetime.
        if let Some(existing) = self.history.iter_mut().rev().find(|toast| {
            toast.deadline.is_some() && toast.is_error == status.is_error && toast.text == text
        }) {
            existing.repeats = existing.repeats.saturating_add(1);
            return true;
        }

        let floor = if status.is_error { 8 } else { 4 };
        let reading_time = (text.chars().count() / 20).clamp(floor, 18);
        let duration = Duration::from_secs(reading_time as u64).max(
            status.expires_at.map_or(Duration::ZERO, |deadline| {
                deadline.saturating_duration_since(now)
            }),
        );
        let mut deadline = Some(now + duration);
        if self
            .history
            .iter()
            .filter(|toast| toast.deadline.is_some())
            .count()
            >= VISIBLE_LIMIT
        {
            // Prefer preserving errors over a burst of routine successes.
            if let Some(oldest_info) = self
                .history
                .iter_mut()
                .find(|toast| toast.deadline.is_some() && !toast.is_error)
            {
                oldest_info.deadline = None;
            } else if status.is_error {
                if let Some(oldest) = self
                    .history
                    .iter_mut()
                    .find(|toast| toast.deadline.is_some())
                {
                    oldest.deadline = None;
                }
            } else {
                deadline = None;
            }
        }

        self.history.push_back(ToastEntry {
            id: status.revision,
            text,
            is_error: status.is_error,
            repeats: 1,
            deadline,
        });
        while self.history.len() > HISTORY_LIMIT {
            self.history.pop_front();
        }
        true
    }

    fn history_rows(&self) -> Vec<NoticeRow> {
        self.history
            .iter()
            .rev()
            .map(|toast| {
                let mut details = toast.text.clone();
                if toast.repeats > 1 {
                    details.push_str(&format!("\n\nRepeated {} times", toast.repeats));
                }
                let first = toast.text.lines().next().unwrap_or_default();
                let mut summary: String = first.chars().take(120).collect();
                if first.chars().count() > 120 || toast.text.contains('\n') {
                    summary.push('…');
                }
                NoticeRow {
                    id: toast.history_id(),
                    level: if toast.is_error { "Error" } else { "Info" },
                    kind: "Toast",
                    account: "Jerc".into(),
                    summary,
                    details,
                    review: None,
                    first_seen: toast.id,
                }
            })
            .collect()
    }

    fn dismiss_history(&mut self, ids: &[String]) -> bool {
        let before = self.history.len();
        self.history
            .retain(|toast| !ids.contains(&toast.history_id()));
        self.history.len() != before
    }
}

impl App {
    /// Cheap revision check on ordinary frames; only new statuses allocate.
    pub(crate) fn refresh_toasts(&mut self, now: Instant) -> bool {
        let progress = if self.send_grace_deadline().is_some() {
            if self
                .detached_send
                .as_ref()
                .is_some_and(|held| held.account == self.account_index)
            {
                Some("Sending… (u to undo)")
            } else {
                Some("Sending… (switch back to undo)")
            }
        } else if self.pending_send.is_some()
            || self
                .accounts
                .iter()
                .any(|account| !account.inflight_outbox.is_empty())
        {
            Some("Sending…")
        } else {
            None
        };
        let progress_changed = self.toasts.update_send_progress(progress);
        self.toasts.refresh(&self.status, now) || progress_changed
    }

    pub(crate) fn toast_deadline(&self) -> Option<Instant> {
        self.toasts
            .history
            .iter()
            .filter_map(|toast| toast.deadline)
            .min()
    }

    pub(crate) fn visible_toasts(&self) -> impl Iterator<Item = &ToastEntry> {
        // Prioritize errors if limited terminal height can only fit one card.
        let errors = self
            .toasts
            .history
            .iter()
            .rev()
            .filter(|toast| toast.deadline.is_some() && toast.is_error);
        let info = self
            .toasts
            .history
            .iter()
            .rev()
            .filter(|toast| toast.deadline.is_some() && !toast.is_error);
        errors
            .chain(self.toasts.send_progress.iter())
            .chain(info)
            .take(VISIBLE_LIMIT)
    }

    pub(crate) fn has_visible_toasts(&self) -> bool {
        self.visible_toasts().next().is_some()
    }

    pub(crate) fn set_toast_hits(&mut self, hits: Vec<(ratatui::layout::Rect, u64)>) {
        self.toasts.hits = hits;
    }

    /// Click to hide a completed alert, retaining history. A live send
    /// remains visible until it completes (clicking it never cancels a send).
    pub(super) fn handle_toast_mouse(&mut self, mouse: MouseEvent) -> bool {
        if matches!(mouse.kind, MouseEventKind::Moved) {
            return false;
        }
        let Some((_, id)) = self.toasts.hits.iter().find(|(area, _)| {
            mouse.column >= area.x
                && mouse.column < area.right()
                && mouse.row >= area.y
                && mouse.row < area.bottom()
        }) else {
            return false;
        };
        if matches!(mouse.kind, MouseEventKind::Down(MouseButton::Left))
            && let Some(toast) = self.toasts.history.iter_mut().find(|toast| toast.id == *id)
        {
            toast.deadline = None;
        }
        // Never click through an obscured mail row or dialog button.
        true
    }

    pub(super) fn toast_history_rows(&self) -> Vec<NoticeRow> {
        self.toasts.history_rows()
    }

    pub(super) fn dismiss_toast_history(&mut self, ids: &[String]) -> bool {
        self.toasts.dismiss_history(ids)
    }

    pub(crate) fn inherit_toasts(&mut self, previous: &mut Self) {
        self.toasts = std::mem::take(&mut previous.toasts);
        self.toasts.hits.clear();
    }
}

#[cfg(test)]
mod tests;
