//! Application bootstrap and cache restoration.

use super::*;

impl App {
    /// Final process exit only: network reads must not delay returning to the
    /// shell. The cache writers still perform their ordinary local flush.
    pub fn detach_network_workers_for_exit(&mut self) {
        for account in &mut self.accounts {
            account.persist_current_navigation();
            account.worker.detach_for_exit();
        }
    }

    pub fn new(config: &Config, workers: Vec<WorkerHandle>) -> Self {
        // A crash may bypass TempPath's normal cleanup. Best-effort removal
        // of old private attachment exports runs once, off the UI startup path.
        static ATTACHMENT_CLEANUP_ONCE: std::sync::Once = std::sync::Once::new();
        ATTACHMENT_CLEANUP_ONCE.call_once(|| {
            let _ = std::thread::Builder::new()
                .name("jerc-attachment-cleanup".into())
                .spawn(cleanup_stale_attachment_files);
        });
        let app_search_mode = config.ui.search_mode;
        let global_send_delay = config.global.send_delay_seconds;
        let threading_enabled = config.ui.threading;
        let accounts: Vec<AccountState> = config
            .accounts
            .iter()
            .zip(workers)
            .map(|(config, worker)| {
                let (snapshot, cache_writer) = cache::open(config);
                // Both remote protocols use protocol-aware cache keys.
                let kind = crate::backend::BackendKind::from_source(&config.source);
                let jmap = kind == Some(crate::backend::BackendKind::Jmap);
                let remote_cache =
                    kind.is_some_and(crate::backend::BackendKind::persistent_remote_cache);
                let body_store = cache_writer
                    .as_ref()
                    .filter(|_| remote_cache)
                    .map(cache::Writer::body_store);
                let raw_store = cache_writer
                    .as_ref()
                    .filter(|_| remote_cache)
                    .map(cache::Writer::raw_store);
                let (flag_store, deferred_flags) = cache::FlagStore::open(config);
                let deferred_seen = snapshot.deferred_seen.clone();
                let deferred_mutations = snapshot.deferred_mutations.clone();
                let (outbox_store, outbox) = crate::outgoing::outbox::Store::open(config);
                // A restored offline queue keeps its notice until the remote
                // operation is acknowledged. Fresh online actions aren't alerts.
                let offline_notice_mutations = deferred_mutations
                    .iter()
                    .filter(|entry| entry.state == cache::DeferredMutationState::Queued)
                    .map(mutation_notice_key)
                    .collect();
                let offline_notice_sends = outbox
                    .iter()
                    .filter(|entry| entry.state == crate::outgoing::outbox::SendState::Queued
                        && entry.remaining_delay().is_zero())
                    .map(|entry| entry.id.clone())
                    .collect();
                let cache_identities = snapshot
                    .folders
                    .iter()
                    .filter_map(|(name, folder)| {
                        folder
                            .identity
                            .clone()
                            .map(|identity| (name.clone(), identity))
                    })
                    .collect();
                let uid_nexts = snapshot
                    .folders
                    .iter()
                    .filter_map(|(name, folder)| {
                        folder.uid_next.map(|uid_next| (name.clone(), uid_next))
                    })
                    .collect();
                let unverified_mailboxes = snapshot.folders.keys().cloned().collect();
                let mut warm_names = snapshot.folders.keys().cloned().collect::<Vec<_>>();
                warm_names.sort();
                warm_names.retain(|name| name != &config.default_mailbox);
                warm_names.insert(0, config.default_mailbox.clone());
                warm_names.truncate(MAX_WARM_MAILBOXES);
                let warm_folder_order = warm_names
                    .into_iter()
                    .filter(|name| snapshot.folders.contains_key(name))
                    .collect::<VecDeque<_>>();
                let mut warm_folders = snapshot.folders;
                warm_folders.retain(|name, _| warm_folder_order.contains(name));
                let mut account = AccountState {
                    mailbox_placements: Vec::new(),
                    name: config.name.clone(),
                    send_delay: Duration::from_secs(config.send_delay_seconds.unwrap_or(global_send_delay).min(3600)),
                    default_mailbox: config.default_mailbox.clone(),
                    exclude_mailboxes: config.exclude_mailboxes.clone(),
                    from: crate::outgoing::sender_from_account(config),
                    signature: config.signature.clone(),
                    mailbox_signatures: config.mailbox_signatures.clone(),
                    outgoing_configured: config.outgoing.is_some(),
                    copy_to: config.copy_to.clone(),
                    openpgp: config.openpgp.clone(),
                    capabilities: None,
                    mailboxes: snapshot
                        .mailboxes
                        .into_iter()
                        .filter(|mailbox| {
                            !crate::config::mailbox_is_excluded(
                                &mailbox.name,
                                &config.exclude_mailboxes,
                            )
                        })
                        .collect(),
                    mailbox_index: 0,
                    mailbox_view_offset: 0,
                    mailbox_view_height: 1,
                    current_mailbox: None,
                    messages: Vec::new(),
                    message_index: 0,
                    preview_scroll: 0,
                    message_view_offset: 0,
                    message_view_height: 1,
                    smooth_message_target: None,
                    smooth_mailbox_target: None,
                    smooth_preview_target: None,
                    preview_max_scroll: 0,
                    prefer_html: true,
                    reader_html_width: None,
                    // Use the configured bounded header page size.
                    page_size: config.page_size.max(1),
                    next_page_offset: 0,
                    has_more: false,
                    page_inflight: None,
                    page_request_id: None,
                    body_request_id: None,
                    last_prefetch_window: None,
                    last_prefetch_anchor: None,
                    mailbox_cache: warm_folders,
                    warm_folder_order,
                    mailbox_warm_queue: VecDeque::new(),
                    mailbox_warm_request: None,
                    cache_writer,
                    body_store,
                    raw_store,
                    cache_identities,
                    uid_nexts,
                    unverified_mailboxes,
                    search_query: String::new(),
                    search_editing: false,
                    native_view: None,
                    local_thread_view: None,
                    threading_enabled,
                    local_thread_index: Default::default(),
                    expanded_threads: HashSet::new(),
                    inline_thread_extra: HashSet::new(),
                    inline_thread_requests: HashMap::new(),
                    search_mode: app_search_mode,
                    local_search_index: Default::default(),
                    bodies: HashMap::new(),
                    pending_bodies: HashSet::new(),
                    pending_seen: HashMap::new(),
                    pending_flag_colors: Vec::new(),
                    flag_store,
                    deferred_flags,
                    pending_seen_counts: HashMap::new(),
                    queued_seen: HashMap::new(),
                    count_baselines: HashMap::new(),
                    mutation_count_adjustments: HashMap::new(),
                    deferred_seen,
                    deferred_mutations,
                    inflight_deferred_mutations: HashMap::new(),
                    mutation_checkpoint_error: None,
                    offline_notice_mutations,
                    outbox_store,
                    outbox,
                    offline_notice_sends,
                    offline_incident_active: false,
                    offline_incident_number: 0,
                    inflight_outbox: HashMap::new(),
                    next_server_schedule_check: None,
                    outbox_checkpoint_error: None,
                    inflight_deferred_seen: HashMap::new(),
                    status_requests: MailboxStatusQueue::default(),
                    inbox_notifications: InboxNotifications::default(),
                    pending_inbox_refresh: false,
                    jmap,
                    graph: kind == Some(crate::backend::BackendKind::Graph),
                    last_periodic_poll: None,
                    pending_account_refresh: false,
                    push_list_inflight: false,
                    pending_mutation_labels: HashMap::new(),
                    mail_undo: VecDeque::new(),
                    waiting_mail_cache: Default::default(),
                    flat_row_cache: Default::default(),
                    mail_redo: VecDeque::new(),
                    undo_key: cache::account_cache_stem(config),
                    pending_undo_refresh: HashMap::new(),
                    pending_destination_refresh: HashMap::new(),
                    connecting: false,
                    connect_request_id: None,
                    mailbox_list_request_id: None,
                    abandoned_list_requests: VecDeque::new(),
                    sync_progress_at: None,
                    mailboxes_loading: false,
                    messages_loading: false,
                    last_scan_micros: None,
                    restore_message_index: None,
                    foreground_generation: worker.foreground_generation(),
                    worker,
                };
                if account.graph {
                    account.mailboxes.sort_by_key(|mailbox|
                        crate::backend::mailbox_sort_key(&mailbox.name, &mailbox.role));
                }
                if let Some(index) = account
                    .mailboxes
                    .iter()
                    .position(|m| m.name == account.default_mailbox)
                {
                    account.mailbox_index = index;
                }
                if let Some(name) = account
                    .selected_mailbox()
                    .map(|mailbox| mailbox.name.clone())
                {
                    let _ = account.restore_cached_mailbox(&name);
                }
                account
            })
            .collect();
        let mut themes = load_themes();
        let border_type = match config.ui.border_style {
            UiBorderStyle::Square => BorderType::Plain,
            UiBorderStyle::Rounded => BorderType::Rounded,
        };
        for theme in &mut themes {
            theme.border_type = border_type;
        }
        let theme_index = theme_index(&themes, &config.ui.theme);
        let contacts_path = ContactBook::default_path();
        let loaded_contacts = ContactBook::load(&contacts_path);
        let contacts_writable = loaded_contacts.is_ok();
        let contacts_warning = loaded_contacts.as_ref().err().map(|error| {
            format!("Contacts file could not be loaded; preserving it unchanged: {error:#}")
        });
        let mut contacts = loaded_contacts.unwrap_or_default();
        contacts.include_account_identities(&config.accounts);
        // Durable queue warnings are derived from live state by App::visible_warnings.
        // Keeping a startup-only snapshot left stale banners after reconnect.
        let mut startup_warnings = contacts_warning.into_iter().collect::<Vec<_>>();
        let keymap = config.config_path.as_deref().map(crate::app::keymap::Keymap::load)
            .transpose().unwrap_or_else(|error| {
                startup_warnings.push(format!("Keymap unavailable; using defaults: {error:#}"));
                None
            }).unwrap_or_default();
        let (notice_ack_store, acknowledged_warning_keys, notice_first_seen) =
            NoticeAcknowledgments::open(config.config_path.as_deref());
        let mut app = Self {
            accounts,
            schedule_input: None,
            military_time: config.global.military_time,
            mailbox_icons: config.global.mailbox_icons,
            global_view: None,
            scheduled_view: None,
            mailbox_edit_input: None,
            mailbox_edit_request: None,
            keymap,
            keymap_capture: false,
            account_index: 0,
            focus: Focus::Messages,
            status: StatusLine::context(if config.accounts.is_empty() { "" } else { "starting workers…" }),
            toasts: toasts::ToastState::default(),
            sync_spinner_frame: 0,
            startup_warnings,
            show_startup_warnings: false,
            acknowledged_warning_keys,
            notice_ack_store,
            notice_first_seen,
            notices: NoticeBrowser::default(),
            manual_review_visible: false,
            manual_review_selected: 0,
            manual_review_pending: None,
            should_quit: false,
            background_quit_allowed: false,
            setup: config.accounts.is_empty().then(|| SetupWizard::new(true)),
            remove_account_confirmation: None,
            pending_account_cleanup: Vec::new(),
            setup_config_path: config
                .config_path
                .clone()
                .unwrap_or_else(crate::config::default_config_path),
            setup_reload_requested: false,
            setup_sender: None,
            inbox_poll_interval: Duration::from_secs(config.ui.inbox_poll_seconds.clamp(5, 3600)),
            new_mail_sound_enabled: config.ui.new_mail_sound_enabled,
            new_mail_notifications_enabled: config.ui.new_mail_notifications,
            notification_icon_style: config.ui.notification_icon_style,
            new_mail_since_launch: 0,
            new_mail_sound_name: config.ui.new_mail_sound_name.clone(),
            new_mail_sound_file: config.ui.new_mail_sound_file.clone(),
            new_mail_notices: VecDeque::new(),
            mailbox_width_percent: crate::config::normalize_mailbox_width(
                config.ui.mailbox_width_percent,
            ),
            mailbox_restore_width_percent: config.ui.mailbox_width_percent.clamp(12, 50),
            mailbox_resizing: false,
            preview_width_percent: config.ui.preview_width_percent.clamp(25, 75),
            preview_resizing: false,
            panel_width_save_due: None,
            dirty_panel_widths: [false; 2],
            sidebar_visible: config.ui.mailbox_width_percent != 0,
            preview_split: false,
            message_open: false,
            reader_navigation: ReaderNavigation::default(),
            reader_mouse_links: crate::ui::ReaderMouseLinks::default(),
            text_mouse_drag: None,
            text_mouse_menu: None,
            reader_pending_inner_object: false,
            reader_line_count: 0,
            reader_view_height: 1,
            reader_scroll_follow_pending: false,
            image_picker: None,
            image_loader: None,
            image_runtime_tx: None,
            reader_image: None,
            reader_image_pending: None,
            reader_image_size_hint: None,
            reader_image_target_width: 48,
            reader_image_target_height: 18,
            reader_images_enabled: config.ui.remote_images,
            quoted_diff_highlighting: false,
            show_header_details: false,
            theme_config_path: config.config_path.clone(),
            patch_dialog: None,
            flag_picker: None,
            flag_icon_style: config.ui.flag_icon_style,
            flag_palette: config.ui.flag_palette,
            flag_labels: config
                .ui
                .flag_labels
                .clone()
                .map(|label| label.chars().filter(|c| !c.is_control()).take(24).collect()),
            patch_config: config.patches.clone(),
            attachment_picker_visible: false,
            attachment_selection: 0,
            attachment_files: Arc::new(Vec::new()),
            opened_attachment_files: VecDeque::new(),
            remote_attachment_refs: Vec::new(),
            remote_preview_request: None,
            remote_preview_file: None,
            remote_transfer_request: None,
            attachment_source: None,
            attachment_cache: VecDeque::new(),
            attachment_marked: HashSet::new(),
            attachment_visual_anchor: None,
            attachment_save_directory: config.ui.attachment_save_directory.clone(),
            attachment_destination_picker: None,
            attachment_new_folder: None,
            attachment_pending_count: 0,
            attachment_pending_g: false,
            attachment_smooth_target: None,
            attachment_preview_due: None,
            attachment_preview_inflight: HashSet::new(),
            attachment_preview_results: Arc::new(Mutex::new(VecDeque::new())),
            attachment_preview_cache: VecDeque::new(),
            attachment_pending: None,
            attachment_pending_request_id: None,
            attachment_preview: None,
            attachment_preview_identity: None,
            compose_file_preview_image: None,
            compose_file_preview_identity: None,
            help_visible: false,
            help_query: String::new(),
            help_selected: 0,
            help_scroll: 0,
            theme_picker_visible: false,
            theme_query: String::new(),
            theme_selected: theme_index,
            theme_scroll: 0,
            themes,
            theme_index,
            theme_before_picker: theme_index,
            count_prefix: None,
            visual_anchor: None,
            message_marked: HashSet::new(),
            visual_selection_style: config.ui.visual_selection_style,
            confirmation: None,
            detach_confirmation: None,
            composer: None,
            yank_register: None,
            contacts,
            contacts_modal: None,
            crypto_prompt: None,
            contacts_path,
            contacts_writable,
            contacts_autocomplete: config.contacts.autocomplete,
            contacts_learn_inbox: config.contacts.learn_from_inbox,
            contacts_learn_sent: config.contacts.learn_from_sent,
            contacts_dirty: false,
            contacts_save_due: None,
            contacts_save_task: None,
            pending_compose: None,
            pending_draft: None,
            pending_draft_replacements: HashMap::new(),
            pending_send: None,
            pending_send_recovery: None,
            detached_send: None,
            undo_checkpoint_path: mail_undo::checkpoint_path(config),
            contact_undo: VecDeque::new(),
            contact_redo: VecDeque::new(),
            resumed_draft_account: None,
        };
        app.restore_undo_checkpoint();
        app
    }
}
