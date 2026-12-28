use std::fs;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, anyhow};
use serde::Deserialize;
use url::Url;

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Config {
    /// A root-level empty login disables all OAuth login hints, including
    /// provisional accounts in the setup wizard.
    #[serde(
        default,
        rename = "login",
        deserialize_with = "deserialize_login_hints_disabled"
    )]
    pub disable_login_hints: bool,
    #[serde(default)]
    pub global: GlobalConfig,
    #[serde(default)]
    pub accounts: Vec<AccountConfig>,
    #[serde(default)]
    pub ui: UiConfig,
    #[serde(default)]
    pub contacts: ContactsConfig,
    #[serde(default)]
    pub patches: PatchesConfig,
    /// Source config file, used to persist user-selected UI settings without
    /// overriding the value with an unrelated state file.
    #[serde(skip)]
    pub config_path: Option<PathBuf>,
}

/// Defaults shared by all accounts, unless overridden by an account.
#[derive(Debug, Clone, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct GlobalConfig {
    pub send_delay_seconds: u64,
    pub military_time: bool,
    pub mailbox_icons: bool,
}

impl Default for GlobalConfig {
    fn default() -> Self {
        Self { send_delay_seconds: 5, military_time: false, mailbox_icons: false }
    }
}

fn deserialize_login_hints_disabled<'de, D>(deserializer: D) -> std::result::Result<bool, D::Error>
where
    D: serde::Deserializer<'de>,
{
    String::deserialize(deserializer).map(|login| login.is_empty())
}

/// Optional local Git repositories for applying received mail.
#[derive(Debug, Clone, Deserialize)]
#[serde(default)]
pub struct PatchesConfig {
    pub repositories: Vec<PatchRepository>,
    pub three_way: bool,
}

impl Default for PatchesConfig {
    fn default() -> Self {
        Self {
            repositories: Vec::new(),
            three_way: true,
        }
    }
}

#[derive(Debug, Clone, Deserialize)]
pub struct PatchRepository {
    pub name: String,
    pub path: PathBuf,
}

/// Optional native contacts policy. No network scopes or provider APIs.
#[derive(Debug, Clone, Deserialize)]
#[serde(default)]
pub struct ContactsConfig {
    pub autocomplete: bool,
    pub learn_from_inbox: bool,
    pub learn_from_sent: bool,
}

impl Default for ContactsConfig {
    fn default() -> Self {
        Self {
            autocomplete: true,
            learn_from_inbox: true,
            learn_from_sent: true,
        }
    }
}

#[derive(Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AccountConfig {
    pub name: String,
    #[serde(default)]
    pub send_delay_seconds: Option<u64>,
    #[serde(default)]
    pub source: String,
    /// Plain email address for shorthand IMAP/SMTP configuration. Never needs
    /// URL escaping. Existing source/outgoing URIs continue to work unchanged.
    #[serde(default)]
    pub email: Option<String>,
    /// IMAP login identity, which may differ from the displayed email address.
    /// Applies to `source = "imap"` shorthand; full URIs keep their own username.
    #[serde(default)]
    pub imap_username: Option<String>,
    /// SMTP login identity, which may differ from the displayed email address.
    /// Applies to `outgoing = "smtp"`/`starttls`/`smtps` shorthand.
    #[serde(default)]
    pub smtp_username: Option<String>,
    /// Optional server overrides for non-preset providers. Hostnames only,
    /// without a scheme, username, port or password.
    #[serde(default)]
    pub imap_host: Option<String>,
    #[serde(default)]
    pub smtp_host: Option<String>,
    #[serde(default)]
    pub imap_port: Option<u16>,
    #[serde(default)]
    pub smtp_port: Option<u16>,
    #[serde(default = "default_mailbox")]
    pub default_mailbox: String,
    /// Folder names to hide from this account's mailbox sidebar. Supports
    /// exact names and case-insensitive `*`/`?` glob matches, e.g. `[Gmail]/Spam`.
    /// Hidden folders are not deleted or unsubscribed on the server.
    #[serde(default)]
    pub exclude_mailboxes: Vec<String>,
    /// Optional command that prints the account password/refresh token/access
    /// token on stdout. This supports external credential commands and avoids
    /// storing long-lived credentials in config.toml.
    #[serde(default)]
    pub source_cred_cmd: Option<String>,
    #[serde(default)]
    pub openpgp: Option<crate::openpgp::OpenPgpConfig>,
    /// RFC 5322 From value used for new outgoing messages, e.g.
    /// `Jazz Bhatia <jazz@example.com>`. If omitted, the SMTP username is used.
    #[serde(default)]
    pub from: Option<String>,
    /// Plain-text signature; an exact mailbox override wins, including empty values.
    #[serde(default)]
    pub signature: Option<String>,
    #[serde(default)]
    pub mailbox_signatures: std::collections::BTreeMap<String, String>,
    /// Optional outgoing transport: `graph` or `jmap` for native submission, or a
    /// secure SMTP URI (STARTTLS/implicit TLS) with optional authentication suffix.
    /// JMAP accounts with an SMTP URI prefer native submission if advertised.
    #[serde(default)]
    pub outgoing: Option<String>,
    /// Optional command that prints the outgoing password or OAuth refresh/access
    /// token. URI credentials take precedence, as configured.
    #[serde(default)]
    pub outgoing_cred_cmd: Option<String>,
    /// Per-account sent-copy policy. "" or "none" disables
    /// APPEND; a comma-separated folder list forces copies to those folders.
    /// When absent, use automatic behavior (Gmail server copy,
    /// otherwise use the first advertised Sent folder).
    #[serde(default)]
    pub copy_to: Option<String>,
    /// Browser-based native OAuth2 sign-in. No refresh token in this file.
    #[serde(default)]
    pub oauth: Option<OAuthConfig>,
    /// Number of message headers fetched per page.
    #[serde(default = "default_page_size")]
    pub page_size: usize,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct OAuthConfig {
    pub provider: String,
    /// Public client ID. Application publishers can instead embed one at build
    /// time (JERC_GOOGLE_CLIENT_ID / JERC_MICROSOFT_CLIENT_ID).
    #[serde(default)]
    pub client_id: Option<String>,
    /// Microsoft tenant, default: common. Not used for Google.
    #[serde(default)]
    pub tenant: Option<String>,
    /// Optional OAuth desktop public-client secret (Google may supply one).
    /// Not used as a security boundary; don't put user refresh tokens here.
    #[serde(default)]
    pub client_secret: Option<String>,
    /// Login flow: browser (local callback), nativeclient (manual URL), or
    /// devicecode (Microsoft sign-in code). Defaults to browser.
    #[serde(default)]
    pub flow: Option<String>,
    /// Optional browser redirect hostname. Choose only localhost or 127.0.0.1
    /// to match the redirect URI registered for *your* OAuth application.
    #[serde(default)]
    pub callback_host: Option<String>,
    /// Optional browser redirect path. Default: /oauth/callback.
    #[serde(default)]
    pub callback_path: Option<String>,
    /// Provider's consent-screen choice (e.g. select_account or consent).
    #[serde(default)]
    pub prompt: Option<String>,
    /// Override the browser sign-in hint. Defaults to the configured protocol
    /// login identity or email; an empty string disables prefill. A hint is
    /// not proof of which account was authenticated.
    #[serde(default)]
    pub login_hint: Option<String>,
    /// Override requested OAuth scopes (advanced; must include IMAP/SMTP
    /// permissions and offline access if those are needed).
    #[serde(default)]
    pub scope: Option<String>,
    /// Optional separate credential store for an OAuth experiment. Use a
    /// distinct value in a local fork so sign-in cannot replace production
    /// refresh tokens for an account with the same name.
    #[serde(default)]
    pub credential_namespace: Option<String>,
    /// HTTPS OAuth issuer for self-hosted/open-public-client providers.
    /// Required when provider = "open"; independent of the mail host.
    #[serde(default)]
    pub issuer: Option<String>,
}

impl std::fmt::Debug for AccountConfig {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let scheme = self
            .source
            .split_once("://")
            .map_or("<invalid>", |(scheme, _)| scheme);
        f.debug_struct("AccountConfig")
            .field("name", &self.name)
            .field("source", &format_args!("{scheme}://<redacted>"))
            .field("email_configured", &self.email.is_some())
            .field("imap_username_configured", &self.imap_username.is_some())
            .field("smtp_username_configured", &self.smtp_username.is_some())
            .field("imap_host", &self.imap_host)
            .field("smtp_host", &self.smtp_host)
            .field("default_mailbox", &self.default_mailbox)
            .field(
                "source_cred_cmd",
                &self.source_cred_cmd.as_ref().map(|_| "<configured>"),
            )
            .field("openpgp_enabled", &self.openpgp.is_some())
            .field("from", &self.from)
            .field(
                "outgoing",
                &self.outgoing.as_ref().map(|value| {
                    let scheme = value
                        .split_once("://")
                        .map_or("<invalid>", |(scheme, _)| scheme);
                    format!("{scheme}://<redacted>")
                }),
            )
            .field(
                "outgoing_cred_cmd",
                &self.outgoing_cred_cmd.as_ref().map(|_| "<configured>"),
            )
            .field("copy_to", &self.copy_to)
            .field("oauth", &self.oauth.as_ref().map(|oauth| &oauth.provider))
            .field("exclude_mailboxes", &self.exclude_mailboxes)
            .field("page_size", &self.page_size)
            .finish()
    }
}

/// Glyph choice cannot be inferred reliably from a terminal's font. Default
/// to universally available Unicode and let Nerd Font users opt in.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum NotificationIconStyle {
    Nerd,
    #[default]
    Unicode,
}

/// Flag glyphs default to Unicode; Nerd Fonts and letters are alternatives.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum FlagIconStyle {
    Nerd,
    #[default]
    Unicode,
    Letter,
}

/// Local flag appearance only; never changes the server's color identifiers.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum FlagPalette {
    #[default]
    Default,
    Protanopia,
    Deuteranopia,
    Tritanopia,
    Monochrome,
}

/// How `/` filters messages in the mail list. Fuzzy matching ranks ordered
/// character matches first, while strict preserves the original substring filter.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum MailSearchMode {
    #[default]
    Fuzzy,
    Strict,
}

/// How visually selected or marked rows are painted in mail and contacts lists.
/// The active cursor row remains dark gray in gutter mode.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum VisualSelectionStyle {
    Row,
    #[default]
    Gutter,
}

/// Shape of rectangular application and popup borders. Does not change
/// column separators or the space reserved for any widget.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum UiBorderStyle {
    #[default]
    Square,
    Rounded,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct UiConfig {
    /// Width of the mailbox column while browsing. The message list consumes
    /// the remaining horizontal space.
    #[serde(default = "default_mailbox_width_percent")]
    pub mailbox_width_percent: u16,
    /// Right reader column width as a percentage of the space after the sidebar.
    #[serde(default = "default_preview_width_percent")]
    pub preview_width_percent: u16,
    /// Selected theme, authoritative on startup and updated by the picker.
    #[serde(default = "default_theme")]
    pub theme: String,
    /// Local presentation names for RFC 9979 colors, in protocol order.
    #[serde(default = "default_flag_labels")]
    pub flag_labels: [String; 7],
    /// `nerd` (default), `unicode` (standard glyph), or `letter` (mnemonic).
    #[serde(default)]
    pub flag_icon_style: FlagIconStyle,
    /// Local color-vision accessibility palette for flags.
    #[serde(default)]
    pub flag_palette: FlagPalette,
    /// Last successful received-attachment save directory.
    #[serde(default)]
    pub attachment_save_directory: Option<PathBuf>,
    /// Fetch remote HTML images automatically. Disabled by default because a
    /// direct image request can disclose the user's IP address and read time.
    /// Press `I` in the reader to opt in/out for the current session.
    #[serde(default)]
    pub remote_images: bool,
    /// Fallback Inbox STATUS polling interval in seconds. IMAP IDLE also
    /// watches the Inbox (and the active non-Inbox folder) when supported.
    #[serde(default = "default_inbox_poll_seconds")]
    pub inbox_poll_seconds: u64,
    /// Enable audio for new-mail notifications (custom file, sound theme,
    /// or terminal bell fallback).
    #[serde(default = "default_true")]
    pub new_mail_sound_enabled: bool,
    /// Desktop notification on a new Inbox count (after baseline is known).
    #[serde(default = "default_true")]
    pub new_mail_notifications: bool,
    /// `unicode` (●/○, default) or `nerd` (Material Design bell glyphs).
    #[serde(default)]
    pub notification_icon_style: NotificationIconStyle,
    /// Message-list `/` matching: `fuzzy` (default) or `strict` (substring).
    #[serde(default)]
    pub search_mode: MailSearchMode,
    /// Group known conversations in the mailbox by default.
    #[serde(default = "default_true")]
    pub threading: bool,
    /// `row` colors entire visual/marked mail and contacts rows; `gutter`
    /// colors only their left-side marker (default).
    #[serde(default)]
    pub visual_selection_style: VisualSelectionStyle,
    /// Outer borders: `square` (default) or `rounded`.
    #[serde(default)]
    pub border_style: UiBorderStyle,
    /// Optional freedesktop sound theme name; empty uses the terminal bell.
    #[serde(default = "default_mail_sound_name")]
    pub new_mail_sound_name: String,
    /// Optional explicit sound file, absolute or relative to config.toml.
    /// When absent, discover an audio file in the config's sounds directory.
    #[serde(default)]
    pub new_mail_sound_file: Option<String>,
}

fn default_flag_labels() -> [String; 7] {
    crate::model::FlagColor::ALL.map(|color| color.name().to_owned())
}

impl Default for UiConfig {
    fn default() -> Self {
        Self {
            mailbox_width_percent: default_mailbox_width_percent(),
            preview_width_percent: default_preview_width_percent(),
            theme: default_theme(),
            flag_labels: default_flag_labels(),
            flag_icon_style: FlagIconStyle::default(),
            flag_palette: FlagPalette::default(),
            attachment_save_directory: None,
            remote_images: false,
            inbox_poll_seconds: default_inbox_poll_seconds(),
            new_mail_sound_enabled: true,
            new_mail_notifications: true,
            notification_icon_style: NotificationIconStyle::default(),
            search_mode: MailSearchMode::default(),
            threading: true,
            visual_selection_style: VisualSelectionStyle::default(),
            border_style: UiBorderStyle::default(),
            new_mail_sound_name: default_mail_sound_name(),
            new_mail_sound_file: None,
        }
    }
}

/// True if a mailbox is excluded by any account-level pattern.
/// Literal IMAP folder names are matched in full; `*` matches any run of
/// characters, and `?` one character. Empty patterns match nothing.
#[must_use]
pub fn mailbox_is_excluded(name: &str, patterns: &[String]) -> bool {
    let name = name.to_lowercase();
    patterns.iter().any(|pattern| {
        if pattern.is_empty() {
            return false;
        }
        let pattern = pattern.to_lowercase();
        let chars: Vec<char> = name.chars().collect();
        let mut matched = vec![false; chars.len() + 1];
        matched[0] = true;
        for part in pattern.chars() {
            let mut next = vec![false; chars.len() + 1];
            match part {
                '*' => {
                    next[0] = matched[0];
                    for i in 1..=chars.len() {
                        next[i] = matched[i] || next[i - 1];
                    }
                }
                '?' => {
                    next[1..].copy_from_slice(&matched[..chars.len()]);
                }
                literal => {
                    for i in 1..=chars.len() {
                        next[i] = matched[i - 1] && chars[i - 1] == literal;
                    }
                }
            }
            matched = next;
        }
        matched[chars.len()]
    })
}

impl Config {
    pub fn load(path: Option<&Path>) -> Result<Self> {
        let path = path.map_or_else(default_config_path, Path::to_path_buf);
        let contents = fs::read_to_string(&path)
            .with_context(|| format!("reading config {}", path.display()))?;
        let mut config: Self = toml::from_str(&contents)
            .with_context(|| format!("parsing config {}", path.display()))?;
        config.config_path = Some(path);
        config.normalize_accounts();
        if config.accounts.is_empty() {
            return Err(anyhow!("config contains no [[accounts]] entries"));
        }
        Ok(config)
    }

    /// Only the interactive TUI may start with no account configuration.
    /// Explicit commands such as --oauth-probe still use strict `load()`.
    pub fn load_or_empty(path: Option<&Path>) -> Result<Self> {
        let path = path.map_or_else(default_config_path, Path::to_path_buf);
        match fs::read_to_string(&path) {
            Ok(contents) => {
                let mut config: Self = if contents.trim().is_empty() {
                    toml::from_str("[ui]\n")?
                } else {
                    toml::from_str(&contents)
                        .with_context(|| format!("parsing config {}", path.display()))?
                };
                config.config_path = Some(path);
                config.normalize_accounts();
                Ok(config)
            }
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(Self {
                disable_login_hints: false,
            global: GlobalConfig::default(),
                accounts: Vec::new(),
                ui: UiConfig::default(),
                contacts: ContactsConfig::default(),
                patches: PatchesConfig::default(),
                config_path: Some(path),
            }),
            Err(err) => Err(err).with_context(|| format!("reading config {}", path.display())),
        }
    }

    /// Read UI and contacts preferences without loading or validating remote
    /// accounts. Used for temporary local-file and standalone Maildir sessions:
    /// the user's theme/layout still apply, but no mail account is opened.
    pub fn load_preferences_only(path: Option<&Path>) -> Result<Self> {
        #[derive(Deserialize)]
        struct Preferences {
            #[serde(
                default,
                rename = "login",
                deserialize_with = "deserialize_login_hints_disabled"
            )]
            disable_login_hints: bool,
            #[serde(default)]
            global: GlobalConfig,
            #[serde(default)]
            ui: UiConfig,
            #[serde(default)]
            contacts: ContactsConfig,
            #[serde(default)]
            patches: PatchesConfig,
        }

        let path = path.map_or_else(default_config_path, Path::to_path_buf);
        let mut config = Self {
            disable_login_hints: false,
            global: GlobalConfig::default(),
            accounts: Vec::new(),
            ui: UiConfig::default(),
            contacts: ContactsConfig::default(),
            patches: PatchesConfig::default(),
            config_path: Some(path.clone()),
        };
        match fs::read_to_string(&path) {
            Ok(contents) if !contents.trim().is_empty() => {
                let preferences: Preferences = toml::from_str(&contents)
                    .with_context(|| format!("parsing config {}", path.display()))?;
                config.disable_login_hints = preferences.disable_login_hints;
                config.global = preferences.global;
                config.ui = preferences.ui;
                config.contacts = preferences.contacts;
                config.patches = preferences.patches;
            }
            Ok(_) => {}
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(error) => {
                return Err(error).with_context(|| format!("reading config {}", path.display()));
            }
        }
        Ok(config)
    }

    fn normalize_accounts(&mut self) {
        for account in &mut self.accounts {
            account.apply_global_login_policy(self.disable_login_hints);
            // Preserve multi-account recovery: a malformed shortcut must not
            // prevent an unrelated valid account from launching. Leave its
            // unexpanded scheme in place so the existing startup validation
            // can skip the bad incoming account or disable only its outgoing
            // transport (and show the warning in the TUI).
            let _ = account.normalize_shorthand();
        }
    }

    #[must_use]
    pub fn single_maildir(name: String, path: PathBuf) -> Self {
        Self {
            disable_login_hints: false,
            global: GlobalConfig::default(),
            accounts: vec![AccountConfig {
                name,
                source: format!("maildir://{}", path.display()),
                email: None,
                imap_username: None,
                smtp_username: None,
                imap_host: None,
                smtp_host: None,
                send_delay_seconds: None,
                imap_port: None,
                smtp_port: None,
                default_mailbox: default_mailbox(),
                exclude_mailboxes: Vec::new(),
                source_cred_cmd: None,
                openpgp: None,
                from: None,
                signature: None,
                mailbox_signatures: Default::default(),
                outgoing: None,
                outgoing_cred_cmd: None,
                copy_to: None,
                oauth: None,
                page_size: default_page_size(),
            }],
            ui: UiConfig::default(),
            contacts: ContactsConfig::default(),
            patches: PatchesConfig::default(),
            config_path: None,
        }
    }
}

/// Known provider settings. This is intentionally not a generic DNS guess:
/// custom domains must supply their actual mail hosts unless the user selected
/// an OAuth provider that tells us where their mailbox is hosted.
#[derive(Clone, Copy)]
enum MailPreset {
    Google,
    Microsoft365,
    OutlookCom,
}

impl MailPreset {
    fn for_account(account: &AccountConfig, email: &str) -> Option<Self> {
        Self::for_provider(email, account.oauth.as_ref().map(|oauth| oauth.provider.as_str()))
    }

    fn for_provider(email: &str, provider: Option<&str>) -> Option<Self> {
        let domain = email.rsplit_once('@')?.1.to_ascii_lowercase();
        let microsoft_consumer = matches!(
            domain.as_str(),
            "outlook.com" | "hotmail.com" | "live.com" | "msn.com"
        );
        match provider.map(str::to_ascii_lowercase) {
            Some(provider) if provider == "google" => Some(Self::Google),
            Some(provider) if provider == "microsoft" => Some(if microsoft_consumer {
                Self::OutlookCom
            } else {
                Self::Microsoft365
            }),
            _ => match domain.as_str() {
                "gmail.com" | "googlemail.com" => Some(Self::Google),
                _ if microsoft_consumer => Some(Self::OutlookCom),
                _ => None,
            },
        }
    }

    const fn imap_host(self) -> &'static str {
        match self {
            Self::Google => "imap.gmail.com",
            Self::Microsoft365 | Self::OutlookCom => "outlook.office365.com",
        }
    }

    const fn smtp_host(self) -> &'static str {
        match self {
            Self::Google => "smtp.gmail.com",
            Self::Microsoft365 => "smtp.office365.com",
            Self::OutlookCom => "smtp-mail.outlook.com",
        }
    }

    const fn smtp_starttls(self) -> bool {
        !matches!(self, Self::Google)
    }
}

/// Same preset resolution as the config loader; wizard uses this to avoid
/// writing settings whose effective values are already known.
pub(crate) fn preset_mail_hosts(email: &str, provider: &str) -> Option<(&'static str, &'static str)> {
    MailPreset::for_provider(email, Some(provider)).map(|preset| (preset.imap_host(), preset.smtp_host()))
}

impl AccountConfig {
    /// Suppress both inferred and explicitly configured hints at runtime.
    /// Keep the original account settings on disk so removing the opt-out
    /// restores the previous behavior without rewriting any accounts.
    pub(crate) fn apply_global_login_policy(&mut self, disabled: bool) {
        if disabled && let Some(oauth) = self.oauth.as_mut() {
            oauth.login_hint = Some(String::new());
        }
    }

    /// Expand user-friendly shorthand at load time. Everything downstream still
    /// receives the same fully qualified URIs and OAuth settings as before.
    pub(crate) fn normalize_shorthand(&mut self) -> Result<()> {
        let email = self
            .email
            .as_deref()
            .map(str::trim)
            .filter(|email| !email.is_empty());
        if let Some(value) = email {
            let Some((local, domain)) = value.rsplit_once('@') else {
                return Err(anyhow!(
                    "email must be a complete address, e.g. you@example.com"
                ));
            };
            if local.is_empty()
                || local.contains('@')
                || !valid_hostname(domain)
                || value
                    .chars()
                    .any(|ch| ch.is_whitespace() || ch.is_control())
            {
                return Err(anyhow!("email must be a valid, unescaped email address"));
            }
        }
        for (label, value) in [
            ("imap_username", self.imap_username.as_deref()),
            ("smtp_username", self.smtp_username.as_deref()),
        ] {
            if let Some(username) = value
                && (username.trim().is_empty()
                    || username != username.trim()
                    || username.chars().any(char::is_control))
            {
                return Err(anyhow!("{label} must be a nonempty single-line login name"));
            }
        }
        let preset = email.and_then(|email| MailPreset::for_account(self, email));

        let incoming = if self.source.trim().is_empty() && email.is_some() {
            "imap"
        } else {
            self.source.trim()
        };
        if incoming == "graph" {
            anyhow::ensure!(email.is_some(), "email is required for Microsoft Graph");
            let oauth = self.oauth.as_mut().ok_or_else(|| anyhow!("Microsoft Graph requires OAuth"))?;
            anyhow::ensure!(oauth.provider.eq_ignore_ascii_case("microsoft"), "Graph requires Microsoft OAuth");
            oauth.credential_namespace.get_or_insert_with(|| "graph".to_owned());
            self.source = "graph".to_owned();
            anyhow::ensure!(self.outgoing.as_deref().is_none_or(|value| value == "graph"),
                "Graph accounts use native outgoing = \"graph\"; SMTP needs an Outlook-scoped token");
            self.outgoing = Some("graph".to_owned());
            return Ok(());
        }
        if matches!(
            incoming,
            "imap"
                | "imaps"
                | "imaps+login"
                | "imaps+xoauth2"
                | "imaps+oauthbearer"
                | "imap+starttls"
                | "imap+starttls+login"
                | "imap+starttls+xoauth2"
                | "imap+starttls+oauthbearer"
        ) {
            let email = email.ok_or_else(|| anyhow!("email is required when source = 'imap'"))?;
            let host = self
                .imap_host
                .as_deref()
                .or_else(|| preset.map(MailPreset::imap_host))
                .ok_or_else(|| anyhow!("unknown mail provider: set imap_host for this account"))?;
            let port = self
                .imap_port
                .unwrap_or(if incoming.starts_with("imap+starttls") {
                    143
                } else {
                    993
                });
            let scheme = match incoming {
                "imap" => "imaps",
                other => other,
            };
            let username = self.imap_username.as_deref().unwrap_or(email);
            self.source = build_mail_uri(scheme, username, host, port)?;
        } else if incoming.is_empty() {
            return Err(anyhow!(
                "missing incoming mail source; set email and source = 'imap', or use an IMAP/Maildir URI"
            ));
        }

        if let Some(outgoing) = self
            .outgoing
            .as_deref()
            .map(|value| value.trim().to_owned())
        {
            match outgoing.as_str() {
                "none" => self.outgoing = None,
                "smtp" | "smtps" | "starttls" | "smtp+none" | "smtps+none" | "smtp+plain"
                | "smtps+plain" | "smtp+login" | "smtps+login" => {
                    let email =
                        email.ok_or_else(|| anyhow!("email is required for outgoing = 'smtp'"))?;
                    let host = self
                        .smtp_host
                        .as_deref()
                        .or_else(|| preset.map(MailPreset::smtp_host))
                        .ok_or_else(|| {
                            anyhow!("unknown mail provider: set smtp_host for this account")
                        })?;
                    let starttls = match outgoing.as_str() {
                        "smtps" => false,
                        "starttls" => true,
                        value if value.starts_with("smtps+") => false,
                        value if value.starts_with("smtp+") => true,
                        _ => self.smtp_port.map_or_else(
                            || preset.is_none_or(MailPreset::smtp_starttls),
                            |port| port != 465,
                        ),
                    };
                    let scheme = match outgoing.as_str() {
                        "smtp" | "starttls" | "smtps" => {
                            if starttls {
                                "smtp"
                            } else {
                                "smtps"
                            }
                        }
                        other => other,
                    };
                    let port = self.smtp_port.unwrap_or(if starttls { 587 } else { 465 });
                    let username = self.smtp_username.as_deref().unwrap_or(email);
                    self.outgoing = Some(build_mail_uri(scheme, username, host, port)?);
                }
                _ => {} // Keep existing full SMTP and sendmail URLs untouched.
            }
        }
        Ok(())
    }
}

fn valid_hostname(host: &str) -> bool {
    !host.is_empty()
        && host.len() <= 253
        && !host.starts_with('.')
        && !host.ends_with('.')
        && host.split('.').all(|label| {
            !label.is_empty()
                && label.len() <= 63
                && !label.starts_with('-')
                && !label.ends_with('-')
                && label
                    .bytes()
                    .all(|ch| ch.is_ascii_alphanumeric() || ch == b'-')
        })
}

/// Use Url's userinfo encoder; an email address remains plain text in TOML and
/// is escaped only inside the generated URL. No credential is ever inserted.
fn build_mail_uri(scheme: &str, username: &str, host: &str, port: u16) -> Result<String> {
    if !valid_hostname(host) || port == 0 {
        return Err(anyhow!("invalid mail server hostname or port"));
    }
    let mut url = Url::parse(&format!("{scheme}://{host}:{port}"))
        .context("constructing secure mail server URI")?;
    url.set_username(username)
        .map_err(|()| anyhow!("invalid email address for mail server URI"))?;
    Ok(url.to_string())
}

/// Which divider width to save. These are the only supported writable
/// percentage keys, preventing untrusted input from becoming a TOML key.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PanelWidth {
    Mailbox,
    Preview,
}

/// Zero hides the mailbox sidebar; nonzero widths retain the usual bounds.
pub(crate) fn normalize_mailbox_width(width: u16) -> u16 {
    if width == 0 { 0 } else { width.clamp(12, 50) }
}

/// Persist a resized panel in the same config used for theme selection.
/// Existing account settings and comments outside the edited line survive.
pub fn save_ui_panel_width(path: &Path, panel: PanelWidth, width: u16) -> Result<()> {
    let (key, value) = match panel {
        PanelWidth::Mailbox => ("mailbox_width_percent", normalize_mailbox_width(width)),
        PanelWidth::Preview => ("preview_width_percent", width.clamp(25, 75)),
    };
    save_ui_setting(path, key, &value.to_string())
}

/// Persist the theme into the user's TOML config instead of a sidecar state
/// file, preserving unrelated settings, account credentials and comments.
pub fn save_ui_theme(path: &Path, theme: &str) -> Result<()> {
    let quoted = toml::Value::String(theme.to_owned()).to_string();
    save_ui_setting(path, "theme", &quoted)
}

/// Persist the attachment destination in the active config file.
pub fn save_ui_attachment_directory(path: &Path, directory: &Path) -> Result<()> {
    let directory = directory
        .to_str()
        .ok_or_else(|| anyhow!("attachment directory is not valid Unicode"))?;
    let quoted = toml::Value::String(directory.to_owned()).to_string();
    save_ui_setting(path, "attachment_save_directory", &quoted)
}

/// Shared atomic writer for trusted [ui] settings. Prevent partial writes and
/// validate TOML before replacing a user's working configuration.
fn save_ui_setting(path: &Path, key: &str, value: &str) -> Result<()> {
    use std::io::Write;

    let file_path =
        fs::canonicalize(path).with_context(|| format!("resolving config {}", path.display()))?;
    let original = fs::read_to_string(&file_path)
        .with_context(|| format!("reading config {}", file_path.display()))?;
    let setting_line = format!("{key} = {value}\n");
    let mut updated = String::with_capacity(original.len() + setting_line.len() + 48);
    let mut in_ui = false;
    let mut found_ui = false;
    let mut replaced = false;
    for line in original.lines() {
        let trimmed = line.trim();
        if trimmed.starts_with('[') {
            if in_ui && !replaced {
                updated.push_str(&setting_line);
                replaced = true;
            }
            in_ui = trimmed.split('#').next().unwrap_or("").trim() == "[ui]";
            found_ui |= in_ui;
        }
        if in_ui
            && !trimmed.starts_with('#')
            && line
                .split_once('=')
                .is_some_and(|(existing, _)| existing.trim() == key)
        {
            updated.push_str(&setting_line);
            replaced = true;
        } else {
            updated.push_str(line);
            updated.push('\n');
        }
    }
    if in_ui && !replaced {
        updated.push_str(&setting_line);
    } else if !found_ui {
        updated.push_str("\n[ui]\n");
        updated.push_str(&setting_line);
    }
    if updated == original {
        return Ok(());
    }
    toml::from_str::<Config>(&updated).context("validating updated UI config")?;
    let parent = file_path
        .parent()
        .ok_or_else(|| anyhow!("config path has no directory"))?;
    let mut staging = tempfile::NamedTempFile::new_in(parent)
        .with_context(|| format!("staging config in {}", parent.display()))?;
    staging
        .as_file()
        .set_permissions(fs::metadata(&file_path)?.permissions())?;
    staging.write_all(updated.as_bytes())?;
    staging.flush()?;
    staging
        .persist(&file_path)
        .map_err(|error| anyhow!("saving config {}: {}", file_path.display(), error.error))?;
    Ok(())
}

#[must_use]
pub fn default_config_path() -> PathBuf {
    crate::paths::config_dir()
        .unwrap_or_else(|| PathBuf::from(".").join("jerc"))
        .join("config.toml")
}

fn default_mailbox() -> String {
    "INBOX".to_owned()
}

const fn default_inbox_poll_seconds() -> u64 {
    20
}

const fn default_page_size() -> usize {
    100
}

const fn default_mailbox_width_percent() -> u16 {
    22
}

const fn default_preview_width_percent() -> u16 {
    57
}

fn default_true() -> bool {
    true
}

fn default_mail_sound_name() -> String {
    String::new()
}

fn default_theme() -> String {
    "default".to_owned()
}

#[cfg(test)]
mod tests;


#[cfg(test)]
mod global_preference_tests {
    use super::*;
    #[test]
    fn global_send_delay_defaults_and_account_override() {
        let empty: Config = toml::from_str("").unwrap();
        assert_eq!(empty.global.send_delay_seconds, 5);
        assert!(!empty.global.military_time);
        let config: Config = toml::from_str("[global]\nsend_delay_seconds = 12\nmilitary_time = true\n[[accounts]]\nname = 'work'\nsend_delay_seconds = 0\n[[accounts]]\nname = 'home'").unwrap();
        assert!(config.global.military_time);
        assert_eq!(config.accounts[0].send_delay_seconds, Some(0));
        assert_eq!(config.accounts[1].send_delay_seconds.unwrap_or(config.global.send_delay_seconds), 12);
    }
}
