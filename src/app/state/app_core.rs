//! Core account access and startup-facing state
use super::*;

impl App {
    #[must_use]
    pub fn draft_resume_prompt_open(&self) -> bool {
        self.pending_draft
            .as_ref()
            .is_some_and(|pending| pending.composer.is_some())
    }

    #[must_use]
    pub fn account(&self) -> Option<&AccountState> {
        self.accounts.get(self.account_index)
    }

    pub fn account_mut(&mut self) -> Option<&mut AccountState> {
        self.accounts.get_mut(self.account_index)
    }

    #[must_use]
    pub fn theme(&self) -> &Theme {
        &self.themes[self.theme_index.min(self.themes.len().saturating_sub(1))]
    }

    /// The active account's initial mailbox/connection work runs independently
    /// from the cached reader. Keep this a *display* signal, not a UI gate.
    #[must_use]
    pub fn syncing_with_server(&self) -> bool {
        self.account()
            .is_some_and(AccountState::syncing_with_server)
    }

    #[must_use]
    pub fn sync_spinner(&self) -> &'static str {
        const FRAMES: [&str; 8] = ["⠋", "⠙", "⠹", "⠸", "⠼", "⠴", "⠦", "⠧"];
        FRAMES[self.sync_spinner_frame % FRAMES.len()]
    }

    pub fn advance_sync_spinner(&mut self) {
        self.sync_spinner_frame = self.sync_spinner_frame.wrapping_add(1);
    }

    #[must_use]
    pub fn inbox_poll_interval(&self) -> Duration {
        if self.inbox_poll_interval == Duration::from_secs(20)
            && self.accounts.iter().any(|account| account.graph)
        {
            Duration::from_secs(5)
        } else {
            self.inbox_poll_interval
        }
    }

    /// Audio-only mute, independent of the desktop notification toggle.
    #[must_use]
    pub fn new_mail_sound_enabled(&self) -> bool {
        self.new_mail_sound_enabled
    }

    /// Keep the session mute choice across an in-place account reload.
    pub(crate) fn inherit_notification_sound(&mut self, previous: &Self) {
        self.new_mail_sound_enabled = previous.new_mail_sound_enabled;
    }

    /// Only known count increases trigger notifications; never notify on initial sync.
    pub fn take_new_mail_notice(&mut self) -> Option<NewMailNotice> {
        self.new_mail_notices.pop_front()
    }

    /// Master switch for desktop notifications and their associated audio.
    pub fn notifications_enabled(&self) -> bool {
        self.new_mail_notifications_enabled
    }

    pub fn notification_icon_style(&self) -> crate::config::NotificationIconStyle {
        self.notification_icon_style
    }

    /// Count only arrivals detected during this session; older unread mail is
    /// not incorrectly presented as a new notification.
    pub fn new_mail_count(&self) -> usize {
        self.new_mail_since_launch
    }

    pub fn new_mail_sound_name(&self) -> &str {
        &self.new_mail_sound_name
    }
    pub fn new_mail_sound_file(&self) -> Option<&str> {
        self.new_mail_sound_file.as_deref()
    }

    pub fn bootstrap(&mut self) {
        self.reconnect_offline_accounts();
    }

    /// Offline launch still opens on-disk Maildir accounts while never
    /// creating a remote connection or replaying queued offline writes.
    pub fn bootstrap_local_only(&mut self, config: &crate::config::Config) {
        for (state, account) in self.accounts.iter_mut().zip(&config.accounts) {
            if crate::backend::BackendKind::from_source(&account.source)
                == Some(crate::backend::BackendKind::Maildir)
            {
                state.request_connect();
            }
        }
    }
}
