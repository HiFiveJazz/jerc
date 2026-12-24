use super::*;

fn summary(id: &str, subject: &str, parent: Option<&str>) -> MessageSummary {
    let raw = format!(
        "From: Patch Author <author@example.org>\r\nSubject: {subject}\r\nMessage-ID: <{id}@example.org>\r\n{}\r\nBody",
        parent.map_or_else(String::new, |p| format!(
            "In-Reply-To: <{p}@example.org>\r\nReferences: <{p}@example.org>\r\n"
        ))
    );
    crate::mail::parse_summary(
        MessageId(id.into()),
        raw.as_bytes(),
        raw.len() as u64,
        MessageFlags::empty(),
    )
    .unwrap()
}

#[test]
fn branch_input_does_not_consume_letters_as_confirmation_shortcuts() {
    let config: Config = toml::from_str("[ui]\n").unwrap();
    let mut app = App::new(&config, vec![]);
    app.patch_dialog = Some(Box::new(PatchDialog {
        stage: Stage::Confirm,
        account: 0,
        mailbox: String::new(),
        identity: None,
        selected: Vec::new(),
        repository: None,
        repository_index: 0,
        three_way: true,
        branch_name: None,
        action_index: 0,
        completion: None,
        detail: String::new(),
        patch_index: 0,
        pending_g: false,
        preview: String::new(),
        stop: None,
        temp: None,
        request: None,
        task: None,
        fetch_started: None,
        scroll: 0,
    }));
    let press =
        |app: &mut App, code| app.handle_patch_key(KeyEvent::new(code, KeyModifiers::NONE));
    press(&mut app, KeyCode::Char('n'));
    for ch in "linux/hal-test".chars() {
        press(&mut app, KeyCode::Char(ch));
    }
    let dialog = app.patch_dialog.as_ref().unwrap();
    assert_eq!(dialog.stage, Stage::NameBranch);
    assert_eq!(dialog.branch_name.as_deref(), Some("linux/hal-test"));
    assert!(dialog.three_way);
    press(&mut app, KeyCode::Esc);
    let dialog = app.patch_dialog.as_mut().unwrap();
    assert_eq!(dialog.stage, Stage::Confirm);
    assert!(dialog.branch_name.is_none());
    dialog.selected = (0..35)
        .map(|index| (MessageId(index.to_string()), format!("patch {index}")))
        .collect();
    press(&mut app, KeyCode::Char('G'));
    assert_eq!(app.patch_dialog.as_ref().unwrap().patch_index, 34);
    press(&mut app, KeyCode::Char('k'));
    assert_eq!(app.patch_dialog.as_ref().unwrap().patch_index, 33);
    press(&mut app, KeyCode::Char('g'));
    press(&mut app, KeyCode::Char('g'));
    assert_eq!(app.patch_dialog.as_ref().unwrap().patch_index, 0);
}

#[test]
fn patch_subject_recognizes_revisions_rfc_and_cover_letters_but_not_replies() {
    assert_eq!(
        patch_tag("[RFC PATCH v3 0/3] cover").unwrap().number,
        Some((0, 3))
    );
    assert_eq!(
        patch_tag("[PATCH stable 1/2] fix").unwrap().number,
        Some((1, 2))
    );
    assert!(patch_tag("[PATCH] fix").is_some());
    assert!(patch_tag("Re: [PATCH 1/2] review").is_none());
    assert!(patch_tag("[PATCH 4/3] malformed").is_none());
}

#[test]
fn numbered_series_orders_messages_and_excludes_cover() {
    let cover = summary("cover", "[PATCH v2 0/2] cover", None);
    let one = summary("one", "[PATCH v2 1/2] first", Some("cover"));
    let two = summary("two", "[PATCH v2 2/2] second", Some("cover"));
    let sorted = numbered_series(vec![&two, &cover, &one]).unwrap();
    assert_eq!(
        sorted
            .iter()
            .map(|message| message.id.0.as_str())
            .collect::<Vec<_>>(),
        ["one", "two"]
    );
    assert!(numbered_series(vec![&cover, &one]).is_err());
    assert!(numbered_series(vec![&one, &one, &two]).is_err());
    let wrong = summary("wrong", "[PATCH v3 2/2] second", None);
    assert!(numbered_series(vec![&one, &wrong]).is_err());
}

#[test]
fn automatic_series_uses_explicit_cover_not_similar_subjects() {
    let messages = vec![
        summary("cover", "[PATCH v2 0/2] cover", None),
        summary("two", "[PATCH v2 2/2] second", Some("cover")),
        summary("one", "[PATCH v2 1/2] first", Some("cover")),
        summary("other", "[PATCH v2 2/2] unrelated", Some("other-cover")),
        summary("reply", "Re: [PATCH v2 1/2] first", Some("cover")),
    ];
    let sorted = numbered_series(thread_series(&messages[1], &messages)).unwrap();
    assert_eq!(sorted.len(), 2);
    assert_eq!(sorted[0].id.0, "one");
    assert_eq!(sorted[1].id.0, "two");
}

#[test]
fn patch_config_is_optional_and_browser_uses_directory_only_mode() {
    let config: Config = toml::from_str("[ui]\n").unwrap();
    assert!(config.patches.repositories.is_empty());
    assert!(config.patches.three_way);
    let configured: Config = toml::from_str("[patches]\nthree_way = false\n[[patches.repositories]]\nname = 'Linux'\npath = '~/GitHub/linux'\n").unwrap();
    assert_eq!(configured.patches.repositories.len(), 1);
    assert!(!configured.patches.three_way);
    let temp = tempfile::tempdir().unwrap();
    let picker = ComposeFilePicker::open_directory_only(temp.path().into()).unwrap();
    assert!(picker.directory_only);
}

fn repo_fixture() -> Option<(tempfile::TempDir, Repository, Arc<tempfile::TempDir>)> {
    if ProcessCommand::new("git")
        .arg("--version")
        .output()
        .is_err()
    {
        eprintln!("skipping Git integration test: git unavailable");
        return None;
    }
    let root = tempfile::tempdir().unwrap();
    let path = root.path();
    checked(git(path).args(["init", "-q", "-b", "main"])).unwrap();
    // Keep fixture checkouts byte-identical on every platform.
    checked(git(path).args(["config", "--local", "core.autocrlf", "false"])).unwrap();
    checked(git(path).args(["config", "--local", "core.eol", "lf"])).unwrap();
    checked(git(path).args(["config", "user.name", "Test Committer"])).unwrap();
    checked(git(path).args(["config", "user.email", "committer@example.org"])).unwrap();
    checked(git(path).args(["config", "commit.gpgSign", "false"])).unwrap();
    std::fs::write(path.join("file.txt"), "base\n").unwrap();
    checked(git(path).args(["add", "file.txt"])).unwrap();
    checked(git(path).args(["commit", "-qm", "base"])).unwrap();
    let repo = inspect(path).unwrap();
    std::fs::write(path.join("file.txt"), "changed\n").unwrap();
    checked(git(path).args([
        "commit",
        "-qam",
        "change",
        "--author=Patch Author <author@example.org>",
    ]))
    .unwrap();
    let patch = checked(git(path).args(["format-patch", "--stdout", "-1"])).unwrap();
    let (_, raw) = patch.split_once('\n').unwrap();
    let temp = Arc::new(tempfile::tempdir().unwrap());
    std::fs::write(temp.path().join("0000.eml"), format!("{raw}\n")).unwrap();
    checked(git(path).args(["reset", "--hard", &repo.head])).unwrap();
    Some((root, repo, temp))
}

#[test]
fn git_am_creates_commit_with_original_author_on_new_branch() {
    let Some((_root, repo, temp)) = repo_fixture() else {
        return;
    };
    let result = apply_mail(repo.clone(), temp, 1, true, Some("review/patch".into())).unwrap();
    let GitResult::Applied(receipt) = result else {
        panic!("expected completed application")
    };
    assert_eq!(receipt.branch.as_deref(), Some("review/patch"));
    assert_ne!(receipt.head.as_deref(), Some(repo.head.as_str()));
    let commits = receipt.commits.unwrap();
    assert_eq!(commits.len(), 1);
    assert!(commits[0].ends_with(" change"));
    assert!(!receipt.aborted);
    assert_eq!(
        checked(git(&repo.root).args(["log", "-1", "--format=%an <%ae>"])).unwrap(),
        "Patch Author <author@example.org>"
    );
    assert_eq!(
        checked(git(&repo.root).args(["branch", "--show-current"])).unwrap(),
        "review/patch"
    );
    assert_eq!(
        std::fs::read_to_string(repo.root.join("file.txt")).unwrap(),
        "changed\n"
    );
}

#[test]
fn patch_preview_decodes_original_without_modifying_repository() {
    let Some((_root, repo, temp)) = repo_fixture() else {
        return;
    };
    let preview = read_patch_preview(&repo.root, &temp, 0).unwrap();
    assert!(preview.contains("-base"));
    assert!(preview.contains("+changed"));
    assert_eq!(inspect(&repo.root).unwrap().head, repo.head);
}

#[test]
fn quit_preserves_applied_commits_and_does_not_apply_remaining_patches() {
    let Some((_root, repo, temp)) = repo_fixture() else {
        return;
    };
    let raw = std::fs::read_to_string(temp.path().join("0000.eml")).unwrap();
    // First patch applies, second attempts to change the same original
    // content differently, and third must never be applied by --quit.
    std::fs::write(
        temp.path().join("0001.eml"),
        raw.replace("+changed", "+different"),
    )
    .unwrap();
    std::fs::write(temp.path().join("0002.eml"), raw).unwrap();
    let GitResult::Stopped(stop) = apply_mail(repo.clone(), temp, 3, false, None).unwrap()
    else {
        panic!("expected stopped series")
    };
    assert_eq!(stop.next, Some(2));
    assert_eq!(stop.total, Some(3));
    let before_quit = checked(git(&repo.root).args(["rev-parse", "HEAD"])).unwrap();
    assert_ne!(before_quit, repo.head);
    let hooks = tempfile::tempdir().unwrap();
    checked(am_command(&repo.root, hooks.path()).arg("--quit")).unwrap();
    assert!(
        !git_path(&repo.root, "rebase-apply/applying")
            .unwrap()
            .exists()
    );
    assert_eq!(
        checked(git(&repo.root).args(["rev-parse", "HEAD"])).unwrap(),
        before_quit
    );
}

#[test]
fn git_am_rejects_dirty_tree_and_non_patch_before_changes() {
    let Some((_root, repo, temp)) = repo_fixture() else {
        return;
    };
    std::fs::write(repo.root.join("untracked"), "dirty").unwrap();
    assert!(inspect(&repo.root).is_err());
    assert!(apply_mail(repo.clone(), Arc::clone(&temp), 1, true, None).is_err());
    std::fs::remove_file(repo.root.join("untracked")).unwrap();
    std::fs::write(
        temp.path().join("0000.eml"),
        "From: Test <test@example.org>\nSubject: No patch\n\nHello.\n",
    )
    .unwrap();
    assert!(apply_mail(repo.clone(), temp, 1, true, None).is_err());
    assert_eq!(inspect(&repo.root).unwrap().head, repo.head);
}

#[test]
fn git_am_conflict_is_detected_and_can_be_aborted() {
    let Some((_root, repo, temp)) = repo_fixture() else {
        return;
    };
    std::fs::write(repo.root.join("file.txt"), "conflicting\n").unwrap();
    checked(git(&repo.root).args(["commit", "-qam", "conflict"])).unwrap();
    let repo = inspect(&repo.root).unwrap();
    assert!(matches!(
        apply_mail(repo.clone(), temp, 1, true, None).unwrap(),
        GitResult::Stopped(_)
    ));
    assert!(inspect(&repo.root).unwrap().am_in_progress);
    let hooks = tempfile::tempdir().unwrap();
    assert!(matches!(
        finish_am(
            &repo.root,
            checked(am_command(&repo.root, hooks.path()).arg("--abort")),
            &repo.head,
            true,
            true
        )
        .unwrap(),
        GitResult::Applied(_)
    ));
    assert_eq!(inspect(&repo.root).unwrap().head, repo.head);
    assert_eq!(
        std::fs::read_to_string(repo.root.join("file.txt")).unwrap(),
        "conflicting\n"
    );
}
