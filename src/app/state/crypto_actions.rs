//! Explicit contact verification and WKD requests, with no network calls on the UI thread.
use super::*;
use crate::openpgp::autocrypt::extensions::{self, PeerView};

pub(crate) struct CryptoPrompt {
    pub(crate) identity: String,
    pub(crate) contact: String,
    pub(crate) own: Option<String>,
    pub(crate) peer: Option<PeerView>,
    pub(crate) input: String,
}

impl App {
    pub(super) fn crypto_shortcut_available(&self) -> bool {
        self.setup.is_none()
            && self.confirmation.is_none()
            && self.contacts_modal.is_none()
            && self.patch_dialog.is_none()
            && self.flag_picker.is_none()
            && !self.help_visible
            && !self.theme_picker_visible
            && !self.attachment_picker_visible
            && !self.show_startup_warnings
            && !self.manual_review_visible
            && self.remove_account_confirmation.is_none()
            && self.detach_confirmation.is_none()
            && !self.draft_resume_prompt_open()
            && self.composer.as_ref().is_none_or(|c| {
                !c.sending
                    && !c.confirm_send
                    && !c.exit_prompt
                    && !c.help_visible
                    && !c.attachment_manager_open
                    && c.file_picker.is_none()
                    && !c.advanced_headers_open
            })
    }

    fn crypto_contacts(&self) -> anyhow::Result<(String, Vec<String>)> {
        let account = self
            .account()
            .ok_or_else(|| anyhow::anyhow!("No active account"))?;
        anyhow::ensure!(
            account
                .openpgp
                .as_ref()
                .is_some_and(|p| p.autocrypt_enabled()),
            "Enable Autocrypt for this account first"
        );
        let identity = account
            .from
            .parse::<lettre::message::Mailbox>()?
            .email
            .to_string();
        let contacts = if let Some(composer) = &self.composer {
            crate::outgoing::recipient_addresses(&composer.to, &composer.cc, &composer.bcc)?
        } else {
            vec![
                account
                    .selected_message()
                    .ok_or_else(|| anyhow::anyhow!("Select a message first"))?
                    .from_address
                    .clone(),
            ]
        };
        anyhow::ensure!(
            !contacts.is_empty() && contacts.len() <= 8,
            "Select one to eight recipients"
        );
        Ok((identity, contacts))
    }

    pub(super) fn open_crypto_prompt(&mut self) {
        let result = (|| -> anyhow::Result<CryptoPrompt> {
            let (identity, mut contacts) = self.crypto_contacts()?;
            anyhow::ensure!(contacts.len() == 1, "Select one contact to verify");
            let contact = contacts.remove(0);
            let config = self
                .account()
                .and_then(|a| a.openpgp.as_ref())
                .ok_or_else(|| anyhow::anyhow!("Autocrypt is disabled"))?;
            let own = extensions::own_fingerprint(&identity, config)?;
            let peer = extensions::peer_view(&identity, &contact)?;
            Ok(CryptoPrompt {
                identity,
                contact,
                own,
                peer,
                input: String::new(),
            })
        })();
        match result {
            Ok(prompt) => self.crypto_prompt = Some(prompt),
            Err(error) => self.status = StatusLine::error(error.to_string()),
        }
    }

    pub(super) fn lookup_crypto_recipients(&mut self) {
        match self.crypto_contacts() {
            Ok((identity, contacts)) => {
                self.post_crypto(ActionKind::AutocryptWkd { identity, contacts })
            }
            Err(error) => self.status = StatusLine::error(error.to_string()),
        }
    }

    fn post_crypto(&mut self, action: ActionKind) {
        if self
            .account()
            .is_some_and(|a| a.worker.post(action).is_ok())
        {
            self.status = StatusLine::info("OpenPGP request queued");
        } else {
            self.status = StatusLine::error("OpenPGP worker busy; try again");
        }
    }

    pub(super) fn handle_crypto_key(&mut self, key: KeyEvent) {
        let Some(prompt) = self.crypto_prompt.as_mut() else {
            return;
        };
        match key.code {
            KeyCode::Esc => self.crypto_prompt = None,
            KeyCode::Char('w')
                if key.modifiers.contains(KeyModifiers::CONTROL) && prompt.peer.is_none() =>
            {
                let action = ActionKind::AutocryptWkd {
                    identity: prompt.identity.clone(),
                    contacts: vec![prompt.contact.clone()],
                };
                self.crypto_prompt = None;
                self.post_crypto(action);
            }
            KeyCode::Enter if prompt.peer.is_some() => {
                let matches = prompt.peer.as_ref().is_some_and(|p| {
                    let expected = if p.conflict {
                        p.replacement.as_deref()
                    } else {
                        Some(p.fingerprint.as_str())
                    };
                    expected.is_some_and(|f| f.eq_ignore_ascii_case(&prompt.input))
                });
                if !matches {
                    self.status =
                        StatusLine::error("Fingerprint does not match; do not trust this key");
                    return;
                }
                let action = ActionKind::AutocryptVerify {
                    identity: prompt.identity.clone(),
                    contact: prompt.contact.clone(),
                    fingerprint: prompt.input.clone(),
                };
                self.crypto_prompt = None;
                self.post_crypto(action);
            }
            KeyCode::Backspace => {
                let _ = prompt.input.pop();
            }
            KeyCode::Char(c)
                if c.is_ascii_hexdigit()
                    && prompt.input.len() < 64
                    && !key
                        .modifiers
                        .intersects(KeyModifiers::CONTROL | KeyModifiers::ALT) =>
            {
                prompt.input.push(c.to_ascii_uppercase())
            }
            _ => {}
        }
    }
}
