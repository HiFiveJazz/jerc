//! Explicit, on-demand Git operations. Never feed the rendered reader to Git.
use super::*;
use anyhow::{Context, Result, bail, ensure};
use std::sync::mpsc::{Receiver, TryRecvError};

#[derive(Clone, Debug, PartialEq, Eq)]
struct PatchTag {
    family: String,
    number: Option<(usize, usize)>,
}

fn patch_tag(subject: &str) -> Option<PatchTag> {
    let subject = subject.trim_start();
    if !subject.starts_with('[') {
        return None;
    }
    let (header, _) = subject[1..].split_once(']')?;
    let mut family = Vec::new();
    let mut number = None;
    let mut patch = false;
    for word in header.split_whitespace() {
        let word = word.to_ascii_lowercase();
        patch |= word == "patch";
        if let Some((a, b)) = word.split_once('/')
            && let (Ok(a), Ok(b)) = (a.parse::<usize>(), b.parse::<usize>())
        {
            if number.is_some() || b == 0 || a > b || b > 1000 {
                return None;
            }
            number = Some((a, b));
        } else {
            family.push(word);
        }
    }
    patch.then(|| PatchTag {
        family: family.join(" "),
        number,
    })
}

fn numbered_series(mut messages: Vec<&MessageSummary>) -> Result<Vec<&MessageSummary>> {
    ensure!(!messages.is_empty(), "select the patch messages first");
    let first = messages[0];
    let tag = patch_tag(&first.subject).context("selection includes a non-patch email")?;
    let (_, total) = tag.number.context("series needs numbered patch subjects")?;
    let mut seen = HashSet::new();
    for message in &messages {
        let current =
            patch_tag(&message.subject).context("selection includes a non-patch email")?;
        let (n, count) = current
            .number
            .context("series needs numbered patch subjects")?;
        ensure!(
            current.family == tag.family
                && count == total
                && message
                    .from_address
                    .eq_ignore_ascii_case(&first.from_address),
            "mixed patch revision, author or series size"
        );
        ensure!(seen.insert(n), "duplicate patch number {n}");
    }
    ensure!(
        (1..=total).all(|n| seen.contains(&n)),
        "incomplete series; select all {total} numbered patches (cover letter optional)"
    );
    messages.retain(|message| {
        patch_tag(&message.subject)
            .and_then(|tag| tag.number)
            .is_some_and(|(n, _)| n != 0)
    });
    messages.sort_by_key(|message| {
        patch_tag(&message.subject)
            .and_then(|tag| tag.number)
            .map(|(n, _)| n)
    });
    Ok(messages)
}

/// Only automatically gather messages with a common, explicit cover-letter ID.
/// If headers are missing or ambiguous, require the user to mark the series.
fn thread_series<'a>(
    selected: &'a MessageSummary,
    messages: &'a [MessageSummary],
) -> Vec<&'a MessageSummary> {
    let Some(tag) = patch_tag(&selected.subject) else {
        return Vec::new();
    };
    let Some((number, total)) = tag.number else {
        return Vec::new();
    };
    let cover = if number == 0 {
        selected.message_id.as_deref()
    } else {
        messages
            .iter()
            .find(|candidate| {
                candidate
                    .from_address
                    .eq_ignore_ascii_case(&selected.from_address)
                    && patch_tag(&candidate.subject).is_some_and(|other| {
                        other.family == tag.family && other.number == Some((0, total))
                    })
                    && candidate.message_id.as_ref().is_some_and(|id| {
                        selected.references.contains(id)
                            || selected.in_reply_to.as_ref() == Some(id)
                    })
            })
            .and_then(|candidate| candidate.message_id.as_deref())
    };
    let Some(cover) = cover else {
        return Vec::new();
    };
    messages
        .iter()
        .filter(|message| {
            message
                .from_address
                .eq_ignore_ascii_case(&selected.from_address)
                && patch_tag(&message.subject).is_some_and(|other| {
                    other.family == tag.family
                        && other.number.is_some_and(|(_, count)| count == total)
                })
                && (message.message_id.as_deref() == Some(cover)
                    || message.in_reply_to.as_deref() == Some(cover)
                    || message.references.iter().any(|id| id == cover))
        })
        .collect()
}

#[derive(Clone, Debug)]
pub(crate) struct Repository {
    pub(crate) root: PathBuf,
    pub(crate) branch: String,
    pub(crate) head: String,
    pub(crate) am_in_progress: bool,
}

fn git(root: &Path) -> ProcessCommand {
    let mut command = ProcessCommand::new("git");
    command
        .arg("-C")
        .arg(root)
        .env_remove("GIT_DIR")
        .env_remove("GIT_WORK_TREE")
        .env_remove("GIT_INDEX_FILE")
        .env_remove("GIT_COMMON_DIR")
        .env("GIT_TERMINAL_PROMPT", "0")
        .arg("-c")
        .arg("core.fsmonitor=false")
        .stdin(Stdio::null());
    command
}

fn checked(command: &mut ProcessCommand) -> Result<String> {
    let output = command
        .output()
        .context("could not execute Git; install git and check PATH")?;
    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        let stdout = String::from_utf8_lossy(&output.stdout);
        bail!(
            "Git exited with {}: {}\n{}",
            output.status,
            stderr.trim(),
            stdout.trim()
        );
    }
    Ok(String::from_utf8_lossy(&output.stdout)
        .trim_end_matches(['\r', '\n'])
        .to_owned())
}

fn git_path(root: &Path, name: &str) -> Result<PathBuf> {
    let path = checked(git(root).args(["rev-parse", "--git-path", name]))?;
    Ok(root.join(path))
}

fn inspect(path: &Path) -> Result<Repository> {
    let path = path
        .canonicalize()
        .context("repository directory does not exist")?;
    ensure!(path.is_dir(), "choose a directory");
    let root = PathBuf::from(checked(git(&path).args(["rev-parse", "--show-toplevel"]))?);
    let root = root.canonicalize()?;
    let head = checked(git(&root).args(["rev-parse", "--verify", "HEAD"]))?;
    let branch = checked(git(&root).args(["symbolic-ref", "--quiet", "--short", "HEAD"]))
        .context("detached HEAD; check out a local branch first")?;
    let am_in_progress = git_path(&root, "rebase-apply/applying")?.exists();
    if !am_in_progress {
        for name in [
            "rebase-apply",
            "rebase-merge",
            "MERGE_HEAD",
            "CHERRY_PICK_HEAD",
            "REVERT_HEAD",
            "sequencer",
            "BISECT_START",
        ] {
            ensure!(
                !git_path(&root, name)?.exists(),
                "another Git operation is in progress ({name})"
            );
        }
        ensure!(
            checked(git(&root).args([
                "status",
                "--porcelain=v1",
                "--untracked-files=normal",
                "--ignore-submodules=none"
            ]))?
            .is_empty(),
            "working tree or index is dirty; commit or stash changes first"
        );
    }
    Ok(Repository {
        root,
        branch,
        head,
        am_in_progress,
    })
}

fn expand_path(path: &Path) -> PathBuf {
    if let Ok(rest) = path.strip_prefix("~")
        && let Some(home) = dirs::home_dir()
    {
        return home.join(rest);
    }
    path.to_path_buf()
}

#[derive(Debug)]
pub(crate) struct PatchCompletion {
    pub(crate) root: PathBuf,
    pub(crate) branch: Option<String>,
    pub(crate) head: Option<String>,
    pub(crate) commits: Option<Vec<String>>,
    pub(crate) aborted: bool,
    pub(crate) resumed: bool,
    pub(crate) quit: bool,
}

#[derive(Debug)]
pub(crate) struct PatchStop {
    pub(crate) next: Option<usize>,
    pub(crate) total: Option<usize>,
    pub(crate) subject: String,
    pub(crate) branch: String,
    pub(crate) reason: String,
    pub(crate) unmerged: Vec<String>,
    pub(crate) detail: String,
}

fn stopped(root: &Path, detail: String) -> PatchStop {
    let read = |name: &str| {
        git_path(root, &format!("rebase-apply/{name}"))
            .ok()
            .and_then(|path| std::fs::read_to_string(path).ok())
    };
    let next = read("next").and_then(|value| value.trim().parse().ok());
    let total = read("last").and_then(|value| value.trim().parse().ok());
    let subject = read("final-commit")
        .and_then(|value| value.lines().next().map(str::to_owned))
        .unwrap_or_default();
    let branch =
        checked(git(root).args(["symbolic-ref", "--quiet", "--short", "HEAD"])).unwrap_or_default();
    let unmerged = checked(git(root).args(["diff", "--name-only", "--diff-filter=U"]))
        .unwrap_or_default()
        .lines()
        .map(str::to_owned)
        .collect::<Vec<_>>();
    let reason = if detail.contains("could not build fake ancestor")
        || detail.contains("sha1 information is lacking")
    {
        "Original file objects needed for the three-way merge are unavailable or unusable.".into()
    } else if !unmerged.is_empty() {
        "Merge conflicts require resolution.".into()
    } else {
        detail
            .lines()
            .find(|line| line.starts_with("error:") || line.starts_with("fatal:"))
            .unwrap_or("Git could not apply the current patch.")
            .to_owned()
    };
    PatchStop {
        next,
        total,
        subject,
        branch,
        reason,
        unmerged,
        detail,
    }
}

#[derive(Debug)]
enum GitResult {
    Repository(Repository, Option<PatchStop>),
    Applied(PatchCompletion),
    Stopped(PatchStop),
    Preview(String),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Stage {
    Select,
    Repositories,
    Browse,
    Inspecting,
    Confirm,
    NameBranch,
    PreviewLoading,
    Preview,
    Fetching,
    Applying,
    Conflict,
    ConflictDetails,
    ConfirmQuit,
    Finished,
    Error,
}

pub(crate) struct PatchDialog {
    pub(crate) stage: Stage,
    account: usize,
    mailbox: String,
    identity: Option<CacheIdentity>,
    pub(crate) selected: Vec<(MessageId, String)>,
    pub(crate) repository: Option<Repository>,
    pub(crate) repository_index: usize,
    pub(crate) three_way: bool,
    pub(crate) branch_name: Option<String>,
    pub(crate) action_index: usize,
    pub(crate) completion: Option<PatchCompletion>,
    pub(crate) patch_index: usize,
    pending_g: bool,
    pub(crate) preview: String,
    pub(crate) stop: Option<PatchStop>,
    detail: String,
    temp: Option<Arc<tempfile::TempDir>>,
    request: Option<(u64, usize)>,
    task: Option<Receiver<Result<GitResult>>>,
    fetch_started: Option<Instant>,
    pub(crate) scroll: u16,
}

impl PatchDialog {
    pub(super) fn busy(&self) -> bool {
        self.task.is_some() || self.request.is_some()
    }
}

fn spawn_task(
    job: impl FnOnce() -> Result<GitResult> + Send + 'static,
) -> Result<Receiver<Result<GitResult>>> {
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::Builder::new()
        .name("jerc-git-am".into())
        .spawn(move || {
            let _ = tx.send(job());
        })?;
    Ok(rx)
}

/// Validate every original with Git's own MIME decoder before touching the tree.
fn validate_mail(root: &Path, directory: &Path, paths: &[PathBuf]) -> Result<()> {
    for (index, path) in paths.iter().enumerate() {
        let message = directory.join(format!("message-{index}"));
        let diff = directory.join(format!("diff-{index}"));
        checked(
            git(root)
                .arg("mailinfo")
                .arg(&message)
                .arg(&diff)
                .stdin(std::fs::File::open(path)?),
        )?;
        ensure!(
            std::fs::metadata(&diff)?.len() > 0,
            "email {} contains no Git-applicable patch",
            index + 1
        );
    }
    Ok(())
}

fn am_command(root: &Path, directory: &Path) -> ProcessCommand {
    let mut command = git(root);
    // Do not run hooks or invoke interactive signing from the TUI. The private
    // empty directory also avoids platform-specific /dev/null handling.
    command
        .arg("-c")
        .arg(format!("core.hooksPath={}", directory.display()))
        .arg("-c")
        .arg("commit.gpgSign=false")
        .arg("-c")
        .arg("rerere.enabled=false")
        .arg("am");
    command
}

/// Decode only the chosen original email; do not modify the repository or
/// retain all 35 (or more) patches in memory merely to review one.
fn read_patch_preview(root: &Path, temp: &tempfile::TempDir, index: usize) -> Result<String> {
    use std::io::Read;
    let message = temp.path().join("preview-message");
    let diff = temp.path().join("preview-diff");
    let metadata = checked(git(root).arg("mailinfo").arg(&message).arg(&diff).stdin(
        std::fs::File::open(temp.path().join(format!("{index:04}.eml")))?,
    ))?;
    let mut text = metadata;
    const LIMIT: u64 = 512 * 1024;
    let mut remaining = LIMIT;
    for path in [message, diff] {
        let mut bytes = Vec::new();
        std::fs::File::open(path)?
            .take(remaining + 1)
            .read_to_end(&mut bytes)?;
        let truncated = bytes.len() as u64 > remaining;
        bytes.truncate(remaining as usize);
        remaining -= bytes.len() as u64;
        text.push_str("\n\n");
        text.push_str(&String::from_utf8_lossy(&bytes));
        if truncated || remaining == 0 {
            text.push_str("\n… Preview truncated (512 KiB); original email is unchanged.");
            break;
        }
    }
    Ok(text)
}

fn apply_mail(
    repo: Repository,
    temp: Arc<tempfile::TempDir>,
    count: usize,
    three_way: bool,
    branch: Option<String>,
) -> Result<GitResult> {
    let paths = (0..count)
        .map(|n| temp.path().join(format!("{n:04}.eml")))
        .collect::<Vec<_>>();
    validate_mail(&repo.root, temp.path(), &paths)?;
    let now = inspect(&repo.root)?;
    ensure!(
        !now.am_in_progress && now.head == repo.head && now.branch == repo.branch,
        "repository changed since confirmation; reopen patch actions"
    );
    let hooks = temp.path().join("empty-hooks");
    std::fs::create_dir(&hooks)?;
    if let Some(branch) = branch.as_deref() {
        // Validate before switch; no option-like or previous-checkout syntax.
        ensure!(
            !branch.starts_with('-') && !branch.starts_with('@') && !branch.is_empty(),
            "invalid new branch name"
        );
        checked(git(&repo.root).args(["check-ref-format", "--branch", branch]))?;
        checked(
            git(&repo.root)
                .arg("-c")
                .arg(format!("core.hooksPath={}", hooks.display()))
                .args(["switch", "-c", branch]),
        )?;
    }
    let mut command = am_command(&repo.root, &hooks);
    command
        .arg(if three_way { "--3way" } else { "--no-3way" })
        .args(["--message-id", "--no-gpg-sign", "--"]);
    command.args(&paths);
    finish_am(&repo.root, checked(&mut command), &repo.head, false, false)
}

fn finish_am(
    root: &Path,
    result: Result<String>,
    before: &str,
    aborted: bool,
    resumed: bool,
) -> Result<GitResult> {
    let in_progress = git_path(root, "rebase-apply/applying")?.exists();
    if in_progress {
        return Ok(GitResult::Stopped(stopped(
            root,
            match result {
                Ok(text) => text,
                Err(error) => format!("{error:#}"),
            },
        )));
    }
    result?;
    // The mutation has already succeeded. A failed metadata query must not
    // turn success into a false application failure or invite a retry.
    let head = checked(git(root).args(["rev-parse", "--verify", "HEAD"])).ok();
    let branch = checked(git(root).args(["symbolic-ref", "--quiet", "--short", "HEAD"])).ok();
    let commits = if aborted {
        Some(Vec::new())
    } else {
        head.as_ref().and_then(|head| {
            checked(git(root).args([
                "log",
                "--reverse",
                "--format=%h %s",
                &format!("{before}..{head}"),
            ]))
            .ok()
            .map(|text| text.lines().map(str::to_owned).collect())
        })
    };
    Ok(GitResult::Applied(PatchCompletion {
        root: root.to_path_buf(),
        branch,
        head,
        commits,
        aborted,
        resumed,
        quit: false,
    }))
}

impl App {
    pub(super) fn open_patch_dialog(&mut self) {
        if self.focus == Focus::Mailboxes && !self.message_open {
            self.status = StatusLine::info("select a patch email first");
            return;
        }
        let Some(account) = self.account() else {
            return;
        };
        let Some(mailbox) = account.current_mailbox.clone() else {
            return;
        };
        if account.selected_message().is_none() {
            return;
        }
        self.patch_dialog = Some(Box::new(PatchDialog {
            stage: Stage::Select,
            account: self.account_index,
            identity: account
                .cache_identities
                .get(&mailbox)
                .map(CacheIdentity::generation),
            mailbox,
            selected: Vec::new(),
            repository: None,
            repository_index: 0,
            three_way: self.patch_config.three_way,
            branch_name: None,
            action_index: 0,
            completion: None,
            patch_index: 0,
            pending_g: false,
            preview: String::new(),
            stop: None,
            detail: String::new(),
            temp: None,
            request: None,
            task: None,
            fetch_started: None,
            scroll: 0,
        }));
    }

    fn patch_fail(&mut self, error: impl std::fmt::Display) {
        if let Some(dialog) = self.patch_dialog.as_mut() {
            dialog.stage = Stage::Error;
            dialog.detail = error.to_string();
            dialog.scroll = 0;
            dialog.request = None;
            dialog.fetch_started = None;
            dialog.temp = None;
            dialog.task = None;
        }
    }

    fn choose_patch_messages(&mut self, series: bool) -> Result<()> {
        let account = self.account().context("no account")?;
        let selected = account.selected_message().context("no selected message")?;
        let messages = if series {
            let candidates = if !self.message_marked.is_empty() || self.visual_anchor.is_some() {
                let ids = self.selected_message_ids();
                account
                    .messages
                    .iter()
                    .filter(|message| ids.contains(&message.id))
                    .collect()
            } else {
                thread_series(selected, &account.messages)
            };
            numbered_series(candidates)?
        } else {
            ensure!(
                !patch_tag(&selected.subject)
                    .is_some_and(|tag| tag.number.is_some_and(|(number, _)| number == 0)),
                "cover letter is not a patch; choose the series instead"
            );
            vec![selected]
        };
        let chosen = messages
            .into_iter()
            .map(|message| (message.id.clone(), message.subject.clone()))
            .collect();
        let dialog = self.patch_dialog.as_mut().context("no patch dialog")?;
        dialog.selected = chosen;
        dialog.patch_index = 0;
        dialog.branch_name = None;
        if self.patch_config.repositories.is_empty() {
            self.open_patch_browser()?;
        } else {
            dialog.stage = Stage::Repositories;
        }
        Ok(())
    }

    fn open_patch_browser(&mut self) -> Result<()> {
        let directory = dirs::home_dir()
            .or_else(|| std::env::current_dir().ok())
            .context("no home or current directory")?;
        self.attachment_destination_picker =
            Some(ComposeFilePicker::open_directory_only(directory)?);
        self.patch_dialog.as_mut().context("no patch dialog")?.stage = Stage::Browse;
        Ok(())
    }

    pub(super) fn cancel_patch_browser(&mut self) {
        if self.patch_config.repositories.is_empty() {
            self.patch_dialog = None;
        } else if let Some(dialog) = self.patch_dialog.as_mut() {
            dialog.stage = Stage::Repositories;
        }
    }

    pub(super) fn choose_patch_directory(&mut self) {
        if let Some(picker) = self.attachment_destination_picker.take() {
            self.inspect_patch_repository(picker.directory);
        }
    }

    pub(super) fn choose_patch_directory_path(&mut self, path: PathBuf) {
        self.inspect_patch_repository(path);
    }

    fn inspect_patch_repository(&mut self, path: PathBuf) {
        let path = expand_path(&path);
        match spawn_task(move || {
            let repo = inspect(&path)?;
            let stop = repo
                .am_in_progress
                .then(|| stopped(&repo.root, String::new()));
            Ok(GitResult::Repository(repo, stop))
        }) {
            Ok(task) => {
                if let Some(dialog) = self.patch_dialog.as_mut() {
                    dialog.stage = Stage::Inspecting;
                    dialog.detail = "Checking local Git repository…".into();
                    dialog.task = Some(task);
                }
            }
            Err(error) => self.patch_fail(error),
        }
    }

    fn start_patch_fetch(&mut self) -> Result<()> {
        let dialog = self.patch_dialog.as_mut().context("no patch dialog")?;
        dialog.temp = Some(Arc::new(tempfile::tempdir()?));
        dialog.stage = Stage::Fetching;
        self.fetch_next_patch(0)
    }

    fn start_patch_preview(&mut self) -> Result<()> {
        let dialog = self.patch_dialog.as_mut().context("no patch dialog")?;
        if dialog.selected.is_empty() {
            return Ok(());
        }
        let index = dialog.patch_index;
        dialog.temp = Some(Arc::new(tempfile::tempdir()?));
        dialog.stage = Stage::PreviewLoading;
        dialog.scroll = 0;
        dialog.preview.clear();
        self.fetch_next_patch(index)
    }

    fn fetch_next_patch(&mut self, index: usize) -> Result<()> {
        let dialog = self.patch_dialog.as_mut().context("no patch dialog")?;
        let temp = dialog
            .temp
            .as_ref()
            .context("missing private patch directory")?;
        if index == dialog.selected.len() {
            let repo = dialog.repository.clone().context("no repository")?;
            let temp = Arc::clone(temp);
            let three_way = dialog.three_way;
            let branch = dialog.branch_name.clone();
            dialog.task = Some(spawn_task(move || {
                apply_mail(repo, temp, index, three_way, branch)
            })?);
            dialog.stage = Stage::Applying;
            dialog.detail = "Validating original MIME and applying with git am…".into();
            return Ok(());
        }
        let account = self
            .accounts
            .get(dialog.account)
            .context("account disappeared")?;
        let current = account.cache_identities.get(&dialog.mailbox);
        ensure!(
            !dialog
                .identity
                .as_ref()
                .is_some_and(|old| current.is_none_or(|new| !old.same_generation(new))),
            "mailbox identity changed; refusing recycled message IDs"
        );
        let id = dialog.selected[index].0.clone();
        ensure!(
            !current.is_some_and(|identity| !identity.accepts(&id)),
            "invalid message ID for current mailbox generation"
        );
        let cache = current.and_then(|identity| {
            account
                .raw_store
                .as_ref()
                .map(|store| (store.dir.clone(), identity.generation()))
        });
        let cache_only = account.capabilities.is_none()
            || account.unverified_mailboxes.contains(&dialog.mailbox);
        let request = account
            .worker
            .post(ActionKind::ExportRaw {
                mailbox: dialog.mailbox.clone(),
                id,
                path: temp.path().join(format!("{index:04}.eml")),
                cache,
                cache_only,
                keepalive: Some(Arc::clone(temp)),
            })
            .map_err(|_| anyhow::anyhow!("mail worker is busy; retry"))?;
        dialog.request = Some((request, index));
        dialog.fetch_started = Some(Instant::now());
        dialog.detail = format!(
            "Retrieving original email {} of {}…",
            index + 1,
            dialog.selected.len()
        );
        Ok(())
    }

    pub(super) fn handle_patch_export_event(&mut self, event: &WorkerEvent) -> bool {
        let Some(dialog) = self.patch_dialog.as_mut() else {
            return false;
        };
        let Some((request, index)) = dialog.request else {
            return false;
        };
        if event.account != dialog.account || event.request_id != request {
            return false;
        }
        match &event.kind {
            WorkerEventKind::MessageExported { .. } => {
                dialog.request = None;
                dialog.fetch_started = None;
                if dialog.stage == Stage::PreviewLoading {
                    let task = (|| -> Result<_> {
                        let temp =
                            Arc::clone(dialog.temp.as_ref().context("missing preview directory")?);
                        let root = dialog
                            .repository
                            .as_ref()
                            .context("no repository")?
                            .root
                            .clone();
                        spawn_task(move || {
                            read_patch_preview(&root, &temp, index).map(GitResult::Preview)
                        })
                    })();
                    match task {
                        Ok(task) => dialog.task = Some(task),
                        Err(error) => {
                            dialog.stage = Stage::Preview;
                            dialog.preview = error.to_string();
                            dialog.temp = None;
                        }
                    }
                } else if let Err(error) = self.fetch_next_patch(index + 1) {
                    self.patch_fail(error);
                }
                true
            }
            WorkerEventKind::Error(error) => {
                if dialog.stage == Stage::PreviewLoading {
                    dialog.stage = Stage::Preview;
                    dialog.preview = error.to_string();
                    dialog.request = None;
                    dialog.fetch_started = None;
                    dialog.temp = None;
                } else {
                    self.patch_fail(error);
                }
                false // keep ordinary network error handling intact
            }
            _ => false,
        }
    }

    pub(super) fn advance_patch_dialog(&mut self) {
        let Some(dialog) = self.patch_dialog.as_mut() else {
            return;
        };
        if dialog
            .fetch_started
            .is_some_and(|started| started.elapsed() > Duration::from_secs(180))
        {
            if dialog.stage == Stage::PreviewLoading {
                dialog.stage = Stage::Preview;
                dialog.preview = "Email retrieval timed out.".into();
                dialog.request = None;
                dialog.fetch_started = None;
                dialog.temp = None;
            } else {
                self.patch_fail("raw email retrieval timed out; no Git operation started");
            }
            return;
        }
        let Some(task) = &dialog.task else { return };
        let result = match task.try_recv() {
            Ok(result) => result,
            Err(TryRecvError::Empty) => return,
            Err(TryRecvError::Disconnected) => Err(anyhow::anyhow!(
                "Git worker stopped unexpectedly; inspect the repository"
            )),
        };
        dialog.task = None;
        dialog.scroll = 0;
        match result {
            Ok(GitResult::Repository(repo, stop)) => {
                dialog.stop = stop;
                dialog.stage = if repo.am_in_progress {
                    Stage::Conflict
                } else {
                    Stage::Confirm
                };
                dialog.detail = if repo.am_in_progress {
                    "An existing git am operation is in progress. Resolve conflicts externally before continuing.".into()
                } else {
                    String::new()
                };
                dialog.repository = Some(repo);
            }
            Ok(GitResult::Applied(completion)) => {
                dialog.stage = Stage::Finished;
                dialog.completion = Some(completion);
                dialog.detail.clear();
                dialog.temp = None;
            }
            Ok(GitResult::Stopped(stop)) => {
                dialog.stage = Stage::Conflict;
                dialog.stop = Some(stop);
                dialog.temp = None;
            }
            Ok(GitResult::Preview(text)) => {
                dialog.stage = Stage::Preview;
                dialog.preview = text;
                dialog.temp = None;
            }
            Err(error) if dialog.stage == Stage::PreviewLoading => {
                dialog.stage = Stage::Preview;
                dialog.preview = format!("{error:#}");
                dialog.temp = None;
            }
            Err(error) => self.patch_fail(format!("{error:#}")),
        }
    }

    fn resume_patch(&mut self, action: &'static str) -> Result<()> {
        let dialog = self.patch_dialog.as_mut().context("no patch dialog")?;
        let root = dialog
            .repository
            .as_ref()
            .context("no repository")?
            .root
            .clone();
        dialog.task = Some(spawn_task(move || {
            ensure!(
                git_path(&root, "rebase-apply/applying")?.exists(),
                "no git am operation remains"
            );
            let before = checked(git(&root).args(["rev-parse", "--verify", "HEAD"]))?;
            let hooks = tempfile::tempdir()?;
            let result = checked(am_command(&root, hooks.path()).arg(action));
            let mut receipt = finish_am(&root, result, &before, action == "--abort", true)?;
            if action == "--quit"
                && let GitResult::Applied(completion) = &mut receipt
            {
                completion.quit = true;
            }
            Ok(receipt)
        })?);
        dialog.stage = Stage::Applying;
        dialog.detail = format!("git am {action}…");
        Ok(())
    }

    pub(super) fn handle_patch_key(&mut self, key: KeyEvent) {
        if self.attachment_destination_picker.is_some() {
            self.handle_attachment_destination_key(key);
            return;
        }
        let Some(dialog) = self.patch_dialog.as_mut() else {
            return;
        };
        let code = key.code;
        if dialog.task.is_some() {
            return;
        }
        if dialog.request.is_some() {
            if code == KeyCode::Esc {
                if dialog.stage == Stage::PreviewLoading {
                    dialog.stage = Stage::Confirm;
                    dialog.request = None;
                    dialog.fetch_started = None;
                    dialog.temp = None;
                } else {
                    self.patch_dialog = None;
                }
            }
            return;
        }
        if code == KeyCode::Esc {
            if dialog.stage == Stage::NameBranch {
                dialog.stage = Stage::Confirm;
                dialog.branch_name = None;
            } else if dialog.stage == Stage::Preview {
                dialog.stage = Stage::Confirm;
                dialog.preview.clear();
                dialog.scroll = 0;
            } else if matches!(dialog.stage, Stage::ConflictDetails | Stage::ConfirmQuit) {
                dialog.stage = Stage::Conflict;
                dialog.scroll = 0;
            } else {
                self.patch_dialog = None;
            }
            return;
        }
        if code != KeyCode::Char('g') {
            dialog.pending_g = false;
        }
        if matches!(
            dialog.stage,
            Stage::Preview
                | Stage::ConflictDetails
                | Stage::Conflict
                | Stage::Error
                | Stage::Finished
        ) {
            match code {
                KeyCode::Char('j') | KeyCode::Down => {
                    dialog.scroll = dialog.scroll.saturating_add(
                        if key.modifiers.contains(KeyModifiers::CONTROL) {
                            22
                        } else {
                            1
                        },
                    );
                    return;
                }
                KeyCode::Char('k') | KeyCode::Up => {
                    dialog.scroll = dialog.scroll.saturating_sub(
                        if key.modifiers.contains(KeyModifiers::CONTROL) {
                            22
                        } else {
                            1
                        },
                    );
                    return;
                }
                KeyCode::Char('G') => {
                    dialog.scroll = u16::MAX;
                    return;
                }
                KeyCode::Char('g') => {
                    if dialog.pending_g {
                        dialog.scroll = 0;
                    }
                    dialog.pending_g = !dialog.pending_g;
                    return;
                }
                KeyCode::PageDown => {
                    dialog.scroll = dialog.scroll.saturating_add(8);
                    return;
                }
                KeyCode::PageUp => {
                    dialog.scroll = dialog.scroll.saturating_sub(8);
                    return;
                }
                _ => {}
            }
        }
        let result = match dialog.stage {
            Stage::Select => match code {
                KeyCode::Char('j') | KeyCode::Down => {
                    dialog.action_index = (dialog.action_index + 1).min(1);
                    Ok(())
                }
                KeyCode::Char('k') | KeyCode::Up => {
                    dialog.action_index = dialog.action_index.saturating_sub(1);
                    Ok(())
                }
                KeyCode::Char('a') => self.choose_patch_messages(false),
                KeyCode::Char('s') => self.choose_patch_messages(true),
                KeyCode::Enter => {
                    let series = dialog.action_index == 1;
                    self.choose_patch_messages(series)
                }
                _ => Ok(()),
            },
            Stage::Repositories => match code {
                KeyCode::Char('j') | KeyCode::Down => {
                    dialog.repository_index =
                        (dialog.repository_index + 1).min(self.patch_config.repositories.len());
                    Ok(())
                }
                KeyCode::Char('k') | KeyCode::Up => {
                    dialog.repository_index = dialog.repository_index.saturating_sub(1);
                    Ok(())
                }
                KeyCode::Char('b') => self.open_patch_browser(),
                KeyCode::Enter => {
                    if let Some(repo) = self.patch_config.repositories.get(dialog.repository_index)
                    {
                        self.inspect_patch_repository(repo.path.clone());
                        Ok(())
                    } else {
                        self.open_patch_browser()
                    }
                }
                _ => Ok(()),
            },
            Stage::Confirm if key.modifiers.contains(KeyModifiers::ALT) => Ok(()),
            Stage::Confirm if key.modifiers.contains(KeyModifiers::CONTROL) => {
                let delta = match code {
                    KeyCode::Char('j') => 22,
                    KeyCode::Char('k') => -22,
                    _ => 0,
                };
                dialog.patch_index = dialog
                    .patch_index
                    .saturating_add_signed(delta)
                    .min(dialog.selected.len().saturating_sub(1));
                Ok(())
            }
            Stage::Confirm => match code {
                KeyCode::Char('j') | KeyCode::Down | KeyCode::PageDown => {
                    let delta = if code == KeyCode::PageDown { 8 } else { 1 };
                    dialog.patch_index = dialog
                        .patch_index
                        .saturating_add(delta)
                        .min(dialog.selected.len().saturating_sub(1));
                    dialog.pending_g = false;
                    Ok(())
                }
                KeyCode::Char('k') | KeyCode::Up | KeyCode::PageUp => {
                    dialog.patch_index = dialog
                        .patch_index
                        .saturating_sub(if code == KeyCode::PageUp { 8 } else { 1 });
                    dialog.pending_g = false;
                    Ok(())
                }
                KeyCode::Char('g') => {
                    if dialog.pending_g {
                        dialog.patch_index = 0;
                    }
                    dialog.pending_g = !dialog.pending_g;
                    Ok(())
                }
                KeyCode::Char('G') => {
                    dialog.patch_index = dialog.selected.len().saturating_sub(1);
                    dialog.pending_g = false;
                    Ok(())
                }
                KeyCode::Enter => {
                    if let Err(error) = self.start_patch_preview()
                        && let Some(dialog) = self.patch_dialog.as_mut()
                    {
                        dialog.stage = Stage::Preview;
                        dialog.preview = error.to_string();
                        dialog.temp = None;
                    }
                    Ok(())
                }
                KeyCode::Char('a') => {
                    dialog.branch_name = None;
                    self.start_patch_fetch()
                }
                KeyCode::Char('n') => {
                    dialog.branch_name = Some(String::new());
                    dialog.stage = Stage::NameBranch;
                    Ok(())
                }
                KeyCode::Char('t') | KeyCode::Char(' ') => {
                    dialog.three_way = !dialog.three_way;
                    Ok(())
                }
                _ => Ok(()),
            },
            Stage::NameBranch => {
                let Some(branch) = dialog.branch_name.as_mut() else {
                    return;
                };
                match code {
                    KeyCode::Backspace => {
                        branch.pop();
                        Ok(())
                    }
                    KeyCode::Enter if !branch.trim().is_empty() => self.start_patch_fetch(),
                    KeyCode::Char(ch)
                        if !key
                            .modifiers
                            .intersects(KeyModifiers::CONTROL | KeyModifiers::ALT) =>
                    {
                        branch.push(ch);
                        Ok(())
                    }
                    _ => Ok(()),
                }
            }
            Stage::Conflict => match code {
                KeyCode::Char('c') => self.resume_patch("--continue"),
                KeyCode::Char('s') => self.resume_patch("--skip"),
                KeyCode::Char('A') => self.resume_patch("--abort"),
                KeyCode::Char('S') => {
                    dialog.stage = Stage::ConfirmQuit;
                    Ok(())
                }
                KeyCode::Char('d') => {
                    dialog.stage = Stage::ConflictDetails;
                    dialog.scroll = 0;
                    Ok(())
                }
                _ => Ok(()),
            },
            Stage::ConfirmQuit => match code {
                KeyCode::Char('y') => self.resume_patch("--quit"),
                KeyCode::Char('n') => {
                    dialog.stage = Stage::Conflict;
                    Ok(())
                }
                _ => Ok(()),
            },
            Stage::Error | Stage::Finished => {
                if code == KeyCode::Enter {
                    self.patch_dialog = None;
                }
                Ok(())
            }
            _ => Ok(()),
        };
        if let Err(error) = result {
            self.patch_fail(error);
        }
    }

    pub(crate) fn patch_dialog_text(
        &self,
    ) -> Option<(&'static str, Vec<String>, &'static str, u16)> {
        let dialog = self.patch_dialog.as_ref()?;
        let mut lines = Vec::new();
        let (title, footer) = match dialog.stage {
            Stage::Select => {
                lines.push("a  Apply selected email".into());
                lines.push("s  Apply complete numbered series (thread or marked emails)".into());
                ("Patch actions", "")
            }
            Stage::Repositories => {
                for (index, repo) in self.patch_config.repositories.iter().enumerate() {
                    lines.push(format!(
                        "{} {} — {}",
                        if index == dialog.repository_index {
                            ">"
                        } else {
                            " "
                        },
                        repo.name,
                        repo.path.display()
                    ));
                }
                lines.push(format!(
                    "{} Browse directories…",
                    if dialog.repository_index == self.patch_config.repositories.len() {
                        ">"
                    } else {
                        " "
                    }
                ));
                ("Choose Git repository", "")
            }
            Stage::Confirm => {
                if let Some(repo) = &dialog.repository {
                    lines.push(format!("Repository: {}", repo.root.display()));
                    lines.push(format!("Branch: {}", repo.branch));
                    lines.push(format!("HEAD: {}", repo.head));
                    lines.push("Working tree: clean".into());
                }
                lines.push(format!(
                    "Three-way merge: {}",
                    if dialog.three_way { "yes" } else { "no" }
                ));
                lines.push(format!("{} email(s):", dialog.selected.len()));
                lines.extend(dialog.selected.iter().map(|(_, subject)| subject.clone()));
                ("Confirm git am", "")
            }
            Stage::Conflict => ("git am stopped", "[c] Continue · [s] Skip · [A] Abort"),
            Stage::Finished => ("Git operation completed", ""),
            Stage::Error => ("Patch operation failed", ""),
            Stage::PreviewLoading => ("Loading patch", ""),
            Stage::Fetching => ("Retrieving original messages", ""),
            _ => ("Patch operation", ""),
        };
        if dialog.stage == Stage::Conflict
            && let Some(repo) = &dialog.repository
        {
            lines.push(format!("Repository: {}", repo.root.display()));
            lines.push("Resolve and stage conflicts in your local tree before continuing.".into());
        }
        lines.extend(dialog.detail.lines().map(str::to_owned));
        let scroll = if dialog.stage == Stage::Repositories {
            u16::try_from(dialog.repository_index.saturating_sub(4)).unwrap_or(u16::MAX)
        } else {
            dialog.scroll
        };
        Some((title, lines, footer, scroll))
    }
}

#[cfg(test)]
mod tests {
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
}
