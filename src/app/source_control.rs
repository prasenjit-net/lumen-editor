//! Asynchronous, read-only Git status and diff requests.
use super::undo::UndoStep;
use super::{
    LumenApp,
    command::Command,
    notices::{NoticeDraft, Severity},
    view_state::{Activity, CommitDraft},
};
use crate::services::source_control::{
    DiffSide, DiscardBackup, GitComparison, GitSnapshot, SourceControlService, UndoableCommit,
};
use crate::{app::view_state::ViewState, model::EditorState};
use eframe::egui;
use std::{
    path::PathBuf,
    sync::mpsc::{self, Receiver},
    time::Duration,
};

pub(crate) struct SourceControlJob {
    pub(super) receiver: Receiver<GitResult>,
    /// Mutations are never replaced or overlapped: dropping the receiver would
    /// hide the outcome of work that is still running.
    pub(super) mutating: bool,
}

const SOURCE_REFRESH_INTERVAL: Duration = Duration::from_secs(15);
/// With the pane closed the repository is read this many times less often.
const HIDDEN_REFRESH_FACTOR: u32 = 2;

/// Closing a diff discards only a clean document opened just for that preview.
/// A dirty document becomes a regular tab so unsaved work stays reachable.
pub(crate) fn close_diff_preview(editor: &mut EditorState, view: &mut ViewState) {
    let Some(diff) = view.source_control.diff.take() else {
        return;
    };
    if let Some(id) = diff.diff_only_document
        && let Some(index) = editor
            .files
            .iter()
            .position(|file| file.id == id && !file.dirty)
    {
        view.find.remove(&id);
        editor.close_file(index);
    }
    if editor.active_index().is_none() && !editor.files.is_empty() {
        editor.set_active_index(Some(editor.files.len() - 1));
    }
}

/// Every repository found for the opened folder, with per-repository failures
/// kept apart so one broken repository never blanks the others.
pub(super) struct RepositoryScan {
    pub(super) snapshots: Vec<GitSnapshot>,
    pub(super) errors: Vec<(PathBuf, String)>,
}

/// The remote and branch a "Publish Branch" action would use, or why it cannot.
pub(crate) fn publish_target(snapshot: &GitSnapshot) -> Result<(String, String), String> {
    use crate::services::source_control::GitHead;
    let branch = match &snapshot.head {
        GitHead::Attached(branch) => branch.clone(),
        GitHead::Unborn(_) => return Err("Make a first commit before publishing".into()),
        _ => return Err("Check out a branch before publishing".into()),
    };
    if snapshot.upstream.is_some() {
        return Err("This branch already tracks an upstream; use Push".into());
    }
    match snapshot.remotes.as_slice() {
        [] => Err("No remote is configured; add one with `git remote add` first".into()),
        [remote] => Ok((remote.name.clone(), branch)),
        _ => Err(
            "Several remotes are configured; publish with `git push -u <remote> <branch>`".into(),
        ),
    }
}

fn scan_repositories(
    service: &dyn SourceControlService,
    workspace: &std::path::Path,
) -> Result<RepositoryScan, String> {
    let mut scan = RepositoryScan {
        snapshots: Vec::new(),
        errors: Vec::new(),
    };
    for root in service.discover(workspace)? {
        match service.snapshot(&root) {
            Ok(Some(snapshot)) => scan.snapshots.push(snapshot),
            Ok(None) => {}
            Err(error) => scan.errors.push((root, error)),
        }
    }
    Ok(scan)
}

pub(super) enum GitResult {
    Repositories(PathBuf, Result<RepositoryScan, String>),
    Diff {
        root: PathBuf,
        path: PathBuf,
        side: DiffSide,
        result: Result<GitComparison, String>,
    },
    Operation(Result<String, String>),
    Commit {
        root: PathBuf,
        /// What was committed, and how to take it back when that is possible.
        result: Result<(String, Option<UndoableCommit>), String>,
        message: String,
    },
    Revert {
        root: PathBuf,
        paths: Vec<PathBuf>,
        result: Result<Option<DiscardBackup>, String>,
    },
    Undo {
        step: UndoStep,
        result: Result<(), String>,
    },
}

impl LumenApp {
    pub(crate) fn ensure_source_control(&mut self, ctx: &egui::Context) {
        if self.view.activity != Activity::SourceControl || !self.view.sidebar_visible {
            self.view.source_control.commit_focused = false;
            self.refresh_source_control_in_background(ctx);
            return;
        }
        self.ensure_repo_extras(ctx);
        if self.view.source_control.workspace != self.editor.workspace {
            self.refresh_source_control(ctx);
        } else if !self.view.source_control.commit_focused && self.source_control_job.is_none() {
            // Git has no portable notification for external index and worktree
            // changes. Poll only while this pane is visible and not being edited.
            let elapsed = self
                .view
                .source_control
                .last_refresh
                .map_or(SOURCE_REFRESH_INTERVAL, |last| last.elapsed());
            if elapsed >= SOURCE_REFRESH_INTERVAL {
                self.refresh_source_control(ctx);
            } else {
                ctx.request_repaint_after(SOURCE_REFRESH_INTERVAL - elapsed);
            }
        }
    }

    /// Keeps the change count, branch and Explorer markers current while the
    /// Source Control pane is closed: one read on opening a folder, then a slow
    /// poll. It never runs over a Git job and does nothing without a folder.
    fn refresh_source_control_in_background(&mut self, ctx: &egui::Context) {
        if self.editor.workspace.is_none() || self.source_control_job.is_some() {
            return;
        }
        let interval = SOURCE_REFRESH_INTERVAL * HIDDEN_REFRESH_FACTOR;
        let due = self.view.source_control.workspace != self.editor.workspace
            || self
                .view
                .source_control
                .last_refresh
                .is_none_or(|last| last.elapsed() >= interval);
        if due {
            self.refresh_source_control(ctx);
        } else if let Some(last) = self.view.source_control.last_refresh {
            ctx.request_repaint_after(interval.saturating_sub(last.elapsed()));
        }
    }

    /// True while a Git mutation is running. Reads must wait for its result
    /// (which refreshes the view itself) instead of replacing the job.
    pub(crate) fn source_mutation_in_flight(&self) -> bool {
        self.source_control_job
            .as_ref()
            .is_some_and(|job| job.mutating)
    }

    /// Switching or closing the workspace would drop a running mutation's
    /// outcome, so it waits until Git finishes.
    pub(crate) fn workspace_change_blocked_by_git(&mut self) -> bool {
        if self.source_mutation_in_flight() {
            self.view.status = "Wait for the current Git operation to finish".into();
            return true;
        }
        false
    }

    /// Installs a fresh scan, keeping the selected repository when it still
    /// exists and otherwise choosing the one that encloses the opened folder.
    pub(super) fn apply_repository_scan(
        &mut self,
        workspace: &std::path::Path,
        scan: RepositoryScan,
    ) {
        let view = &mut self.view.source_control;
        let previous = view.snapshot.as_ref().map(|snapshot| snapshot.root.clone());
        view.repositories = scan.snapshots;
        view.repository_errors = scan.errors;
        let keep = previous
            .as_ref()
            .filter(|root| view.repositories.iter().any(|repo| &repo.root == *root))
            .cloned();
        let chosen = keep.or_else(|| {
            let canonical = crate::services::source_control::canonical_path(workspace);
            view.repositories
                .iter()
                .filter(|repo| {
                    workspace.starts_with(&repo.root)
                        || canonical
                            .as_ref()
                            .is_some_and(|path| path.starts_with(&repo.root))
                })
                .max_by_key(|repo| repo.root.components().count())
                .or(view.repositories.first())
                .map(|repo| repo.root.clone())
        });
        match chosen {
            Some(root) if previous.as_ref() == Some(&root) => {
                view.snapshot = view.repositories.iter().find(|r| r.root == root).cloned();
            }
            Some(root) => self.select_repository(root),
            None => {
                // Nothing left to act on; keep the draft for if it returns.
                if let (Some(previous), true) = (previous, !view.commit_message.is_empty()) {
                    view.parked_drafts.insert(
                        previous,
                        CommitDraft {
                            message: std::mem::take(&mut view.commit_message),
                            amend: std::mem::take(&mut view.amend_commit),
                        },
                    );
                }
                view.snapshot = None;
            }
        }
        // A History tab for a repository that no longer exists has nothing to show.
        // A repository that failed to read this time is only unavailable, not
        // gone, so its tab stays.
        let stale = self.view.history_dialog.as_ref().is_some_and(|dialog| {
            let view = &self.view.source_control;
            !view
                .repositories
                .iter()
                .any(|repo| repo.root == dialog.root)
                && !view
                    .repository_errors
                    .iter()
                    .any(|(root, _)| root == &dialog.root)
        });
        if stale {
            self.close_history_dialog();
        }
    }

    /// Makes `root` the repository every Source Control action targets, parking
    /// the current commit draft and restoring the draft parked for `root`.
    pub(crate) fn select_repository(&mut self, root: PathBuf) {
        if self.source_mutation_in_flight() {
            self.view.status = "Wait for the current Git operation to finish".into();
            return;
        }
        let Some(snapshot) = self
            .view
            .source_control
            .repositories
            .iter()
            .find(|repo| repo.root == root)
            .cloned()
        else {
            return;
        };
        if self.view.source_control.snapshot.as_ref().map(|s| &s.root) == Some(&root) {
            return;
        }
        close_diff_preview(&mut self.editor, &mut self.view);
        let view = &mut self.view.source_control;
        if let Some(previous) = view.snapshot.as_ref().map(|s| s.root.clone()) {
            let draft = CommitDraft {
                message: std::mem::take(&mut view.commit_message),
                amend: std::mem::take(&mut view.amend_commit),
            };
            if !draft.message.is_empty() || draft.amend {
                view.parked_drafts.insert(previous, draft);
            }
        }
        if let Some(draft) = view.parked_drafts.remove(&root) {
            view.commit_message = draft.message;
            view.amend_commit = draft.amend;
        }
        view.commit_error = None;
        view.error = None;
        view.snapshot = Some(snapshot);
    }

    /// Claims the single mutation slot, or explains why the action is refused.
    fn begin_source_mutation(&mut self) -> bool {
        if self.source_mutation_in_flight() {
            self.view.source_control.next_op = None;
            self.view.status = "Wait for the current Git operation to finish".into();
            return false;
        }
        self.source_control_job = None;
        self.view.source_control.loading = true;
        self.view.source_control.active_op = self.view.source_control.next_op.take();
        true
    }

    pub(crate) fn refresh_source_control(&mut self, ctx: &egui::Context) {
        if self.source_mutation_in_flight() {
            return;
        }
        self.source_control_job = None;
        let workspace_changed = self.view.source_control.workspace != self.editor.workspace;
        if workspace_changed {
            close_diff_preview(&mut self.editor, &mut self.view);
            self.close_history_dialog();
        }
        let view = &mut self.view.source_control;
        view.workspace = self.editor.workspace.clone();
        // Periodic refresh must not blank the panel while Git runs. Keeping the
        // last coherent snapshot also keeps virtual rows and hover state stable.
        if workspace_changed {
            view.snapshot = None;
        }
        view.error = None;
        view.last_refresh = Some(std::time::Instant::now());
        let Some(workspace) = view.workspace.clone() else {
            view.loading = false;
            return;
        };
        view.loading = true;
        let service = self.source_control_service.clone();
        let worker_ctx = ctx.clone();
        let (sender, receiver) = mpsc::channel();
        std::thread::spawn(move || {
            let result = scan_repositories(service.as_ref(), &workspace);
            let _ = sender.send(GitResult::Repositories(workspace, result));
            worker_ctx.request_repaint();
        });
        self.source_control_job = Some(SourceControlJob {
            receiver,
            mutating: false,
        });
        ctx.request_repaint_after(Duration::from_millis(100));
    }

    pub(crate) fn stage_source_paths(&mut self, paths: Vec<PathBuf>, ctx: &egui::Context) {
        self.run_source_operation(paths, ctx, "Staged changes", |service, root, paths| {
            service.stage(root, paths)
        });
    }

    pub(crate) fn unstage_source_paths(&mut self, paths: Vec<PathBuf>, ctx: &egui::Context) {
        self.run_source_operation(paths, ctx, "Unstaged changes", |service, root, paths| {
            service.unstage(root, paths)
        });
    }

    /// Pulls only when Lumen has no unsaved workspace buffers. A fast-forward
    /// pull may replace files on disk, so an in-memory dirty buffer must never
    /// be left silently diverged from the repository.
    pub(crate) fn pull_source_control(&mut self, ctx: &egui::Context) {
        let Some(root) = self
            .view
            .source_control
            .snapshot
            .as_ref()
            .map(|snapshot| snapshot.root.clone())
        else {
            return;
        };
        if self.editor.files.iter().any(|file| {
            file.dirty
                && file
                    .path
                    .as_ref()
                    .is_some_and(|path| path.starts_with(&root))
        }) {
            self.view.source_control.error = Some(
                "Save or discard unsaved workspace edits before pulling remote changes".into(),
            );
            return;
        }
        self.view.source_control.next_op = Some(super::view_state::GitOp::Pull);
        self.run_source_repo_operation(ctx, "Pulled latest changes", |service, root| {
            service.pull(root)
        });
    }

    /// Unsaved editor text under the repository would be silently overridden by
    /// (or committed stale into) an operation that rewrites or commits files.
    pub(crate) fn source_has_dirty_documents(&self) -> bool {
        let Some(snapshot) = &self.view.source_control.snapshot else {
            return false;
        };
        self.editor.files.iter().any(|file| {
            file.dirty
                && file
                    .path
                    .as_ref()
                    .is_some_and(|path| path.starts_with(&snapshot.root))
        })
    }

    /// Continue and skip run immediately; abort asks first because Git may be
    /// unable to restore everything it touched.
    pub(crate) fn request_source_operation(
        &mut self,
        action: crate::services::source_control::OperationAction,
        ctx: &egui::Context,
    ) {
        use crate::services::source_control::OperationAction;
        let Some(snapshot) = &self.view.source_control.snapshot else {
            return;
        };
        let state = snapshot.state;
        let Some(label) = state.label() else {
            self.view.source_control.error = Some("Nothing is in progress".into());
            return;
        };
        if self.source_has_dirty_documents() {
            self.view.source_control.error = Some(format!(
                "Save or discard unsaved edits in this repository before changing how {} ends",
                label.to_lowercase()
            ));
            return;
        }
        match action {
            OperationAction::Abort => self.view.source_control.abort_prompt = true,
            OperationAction::Continue
                if snapshot.changes.iter().any(|change| change.is_conflict()) =>
            {
                self.view.source_control.error =
                    Some("Resolve every conflict (and stage it) before continuing".into());
            }
            _ => self.run_source_operation_action(action, ctx),
        }
    }

    pub(crate) fn confirm_operation_abort(&mut self, ctx: &egui::Context) {
        self.view.source_control.abort_prompt = false;
        self.run_source_operation_action(
            crate::services::source_control::OperationAction::Abort,
            ctx,
        );
    }

    fn run_source_operation_action(
        &mut self,
        action: crate::services::source_control::OperationAction,
        ctx: &egui::Context,
    ) {
        use crate::services::source_control::OperationAction;
        let Some(state) = self
            .view
            .source_control
            .snapshot
            .as_ref()
            .map(|snapshot| snapshot.state)
        else {
            return;
        };
        let word = match action {
            OperationAction::Continue => "Continued",
            OperationAction::Skip => "Skipped step of",
            OperationAction::Abort => "Aborted",
        };
        let label = format!(
            "{word} {}",
            state.label().unwrap_or("operation").to_lowercase()
        );
        self.run_source_repo_operation(ctx, label, move |service, root| {
            service.operation(root, state, action)
        });
    }

    /// Keeps one side of a conflicted file and stages the result.
    pub(crate) fn resolve_source_conflict(
        &mut self,
        path: PathBuf,
        side: crate::services::source_control::ConflictSide,
        ctx: &egui::Context,
    ) {
        let Some(change) = self
            .view
            .source_control
            .snapshot
            .as_ref()
            .and_then(|snapshot| {
                snapshot
                    .changes
                    .iter()
                    .find(|change| change.path == path && change.is_conflict())
                    .cloned()
            })
        else {
            return;
        };
        let full_path = self
            .view
            .source_control
            .snapshot
            .as_ref()
            .map(|snapshot| snapshot.root.join(&change.path));
        if self
            .editor
            .files
            .iter()
            .any(|file| file.dirty && file.path.is_some() && file.path == full_path)
        {
            self.view.source_control.error =
                Some("Save or discard this file's editor changes before choosing a side".into());
            return;
        }
        self.run_source_repo_operation(ctx, "Resolved conflict", move |service, root| {
            service.resolve_conflict(root, &change, side)
        });
    }

    pub(crate) fn fetch_source_control(&mut self, ctx: &egui::Context) {
        self.view.source_control.next_op = Some(super::view_state::GitOp::Fetch);
        self.run_source_repo_operation(ctx, "Fetched remote changes", |service, root| {
            service.fetch(root)
        });
    }

    /// Publishes the current branch to its only configured remote and records
    /// it as the upstream. Lumen never picks between several remotes itself.
    pub(crate) fn publish_source_branch(&mut self, ctx: &egui::Context) {
        let Some(snapshot) = &self.view.source_control.snapshot else {
            return;
        };
        let (remote, branch) = match publish_target(snapshot) {
            Ok(target) => target,
            Err(error) => {
                self.view.source_control.error = Some(error);
                return;
            }
        };
        self.run_source_repo_operation(ctx, "Published branch", move |service, root| {
            service.publish(root, &remote, &branch)
        });
    }

    /// Creates a repository in the opened folder with the chosen initial branch.
    pub(crate) fn init_source_repository(&mut self, ctx: &egui::Context) {
        let Some(workspace) = self.editor.workspace.clone() else {
            return;
        };
        if self.view.source_control.snapshot.is_some() {
            return;
        }
        if !self.begin_source_mutation() {
            return;
        }
        self.view.source_control.error = None;
        let branch = match self.view.source_control.init_branch.trim() {
            "" => "main".to_owned(),
            branch => branch.to_owned(),
        };
        let service = self.source_control_service.clone();
        let worker_ctx = ctx.clone();
        let (sender, receiver) = mpsc::channel();
        std::thread::spawn(move || {
            let result = service
                .init(&workspace, &branch)
                .map(|_| format!("Initialized repository on branch {branch}"));
            let _ = sender.send(GitResult::Operation(result));
            worker_ctx.request_repaint();
        });
        self.source_control_job = Some(SourceControlJob {
            receiver,
            mutating: true,
        });
    }

    pub(crate) fn push_source_control(&mut self, ctx: &egui::Context) {
        self.view.source_control.next_op = Some(super::view_state::GitOp::Push);
        self.run_source_repo_operation(ctx, "Pushed local commits", |service, root| {
            service.push(root)
        });
    }

    pub(crate) fn request_source_revert(&mut self, paths: Vec<PathBuf>) {
        let Some(snapshot) = &self.view.source_control.snapshot else {
            return;
        };
        let paths: Vec<_> = paths
            .into_iter()
            .filter(|path| source_path_is_revertible(snapshot, path))
            .collect();
        if paths.is_empty() {
            self.view.source_control.error = Some(
                "Only tracked files already present in HEAD can be discarded. Untracked files are kept."
                    .into(),
            );
            return;
        }
        self.view.source_control.revert_prompt =
            Some(super::view_state::SourceRevertPrompt { paths, error: None });
    }

    pub(crate) fn confirm_source_revert(&mut self, ctx: &egui::Context) {
        let in_flight = self.source_mutation_in_flight();
        let Some(prompt) = &mut self.view.source_control.revert_prompt else {
            return;
        };
        let Some(snapshot) = &self.view.source_control.snapshot else {
            prompt.error =
                Some("Repository status is no longer available; refresh and try again".into());
            return;
        };
        let paths = prompt.paths.clone();
        if self.editor.files.iter().any(|file| {
            file.dirty
                && file.path.as_ref().is_some_and(|path| {
                    path.strip_prefix(&snapshot.root)
                        .is_ok_and(|relative| paths.contains(&relative.to_path_buf()))
                })
        }) {
            prompt.error =
                Some("Save or discard the open editor changes before discarding this file".into());
            return;
        }
        let root = snapshot.root.clone();
        if in_flight {
            prompt.error = Some("Wait for the current Git operation to finish".into());
            return;
        }
        self.run_source_job(ctx, move |service| {
            let result = service.revert_with_backup(&root, &paths);
            GitResult::Revert {
                root,
                paths,
                result,
            }
        });
    }

    /// Runs `work` as the one Git mutation. The caller has made sure none runs.
    pub(super) fn run_source_job(
        &mut self,
        ctx: &egui::Context,
        work: impl FnOnce(&dyn SourceControlService) -> GitResult + Send + 'static,
    ) {
        self.source_control_job = None;
        self.view.source_control.loading = true;
        let service = self.source_control_service.clone();
        let worker_ctx = ctx.clone();
        let (sender, receiver) = mpsc::channel();
        std::thread::spawn(move || {
            let _ = sender.send(work(service.as_ref()));
            worker_ctx.request_repaint();
        });
        self.source_control_job = Some(SourceControlJob {
            receiver,
            mutating: true,
        });
    }

    pub(crate) fn stage_source_hunk(&mut self, path: PathBuf, hunk: usize, ctx: &egui::Context) {
        let Some(root) = self
            .view
            .source_control
            .snapshot
            .as_ref()
            .map(|snapshot| snapshot.root.clone())
        else {
            return;
        };
        let Some(diff) = self.view.source_control.diff.as_ref() else {
            return;
        };
        if diff.path != path || diff.side != DiffSide::Working {
            return;
        }
        if diff.document.is_some_and(|id| {
            self.editor
                .files
                .iter()
                .any(|file| file.id == id && file.dirty)
        }) {
            self.view.status = "Save or discard editor edits before staging a hunk".into();
            return;
        }
        let Some(expected) = diff
            .comparison
            .as_ref()
            .ok()
            .and_then(|comparison| comparison.hunks.get(hunk))
            .map(|hunk| hunk.patch.clone())
        else {
            return;
        };
        if !self.begin_source_mutation() {
            return;
        }
        let service = self.source_control_service.clone();
        let worker_ctx = ctx.clone();
        let (sender, receiver) = mpsc::channel();
        std::thread::spawn(move || {
            let result = service
                .stage_hunk(&root, &root.join(&path), hunk, &expected)
                .map(|_| "Staged hunk".into());
            let _ = sender.send(GitResult::Operation(result));
            worker_ctx.request_repaint();
        });
        self.source_control_job = Some(SourceControlJob {
            receiver,
            mutating: true,
        });
    }

    pub(crate) fn commit_source_control(&mut self, ctx: &egui::Context) {
        let message = self.view.source_control.commit_message.trim().to_owned();
        let amend = self.view.source_control.amend_commit;
        if message.is_empty() && !amend {
            self.view.source_control.commit_error = Some("Enter a commit message".into());
            self.view.source_control.commit_focus = true;
            return;
        }
        let Some(root) = self
            .view
            .source_control
            .snapshot
            .as_ref()
            .map(|snapshot| snapshot.root.clone())
        else {
            return;
        };
        self.view.source_control.next_op = Some(super::view_state::GitOp::Commit);
        if !self.begin_source_mutation() {
            return;
        }
        self.view.source_control.commit_error = None;
        let staged = self.staged_file_count();
        self.run_source_job(ctx, move |service| {
            let result = service.commit(&root, &message, amend).map(|()| {
                if amend {
                    ("Amended last commit".into(), None)
                } else {
                    let files = if staged == 1 { "file" } else { "files" };
                    (
                        format!("Committed {staged} {files}"),
                        service.undoable_commit(&root),
                    )
                }
            });
            GitResult::Commit {
                root,
                result,
                message,
            }
        });
    }

    fn staged_file_count(&self) -> usize {
        self.view
            .source_control
            .snapshot
            .as_ref()
            .map_or(0, |snapshot| {
                snapshot
                    .changes
                    .iter()
                    .filter(|change| change.is_staged())
                    .count()
            })
    }

    fn run_source_operation<F>(
        &mut self,
        paths: Vec<PathBuf>,
        ctx: &egui::Context,
        success: &'static str,
        operation: F,
    ) where
        F: FnOnce(
                &dyn crate::services::source_control::SourceControlService,
                &std::path::Path,
                &[PathBuf],
            ) -> Result<(), String>
            + Send
            + 'static,
    {
        let Some(root) = self
            .view
            .source_control
            .snapshot
            .as_ref()
            .map(|snapshot| snapshot.root.clone())
        else {
            return;
        };
        if !self.begin_source_mutation() {
            return;
        }
        self.view.source_control.error = None;
        let service = self.source_control_service.clone();
        let worker_ctx = ctx.clone();
        let (sender, receiver) = mpsc::channel();
        std::thread::spawn(move || {
            let result = operation(service.as_ref(), &root, &paths).map(|_| success.into());
            let _ = sender.send(GitResult::Operation(result));
            worker_ctx.request_repaint();
        });
        self.source_control_job = Some(SourceControlJob {
            receiver,
            mutating: true,
        });
    }

    pub(crate) fn run_source_repo_operation<F>(
        &mut self,
        ctx: &egui::Context,
        success: impl Into<String>,
        operation: F,
    ) where
        F: FnOnce(
                &dyn crate::services::source_control::SourceControlService,
                &std::path::Path,
            ) -> Result<(), String>
            + Send
            + 'static,
    {
        let Some(root) = self
            .view
            .source_control
            .snapshot
            .as_ref()
            .map(|snapshot| snapshot.root.clone())
        else {
            return;
        };
        if !self.begin_source_mutation() {
            return;
        }
        self.view.source_control.error = None;
        let success: String = success.into();
        let service = self.source_control_service.clone();
        let worker_ctx = ctx.clone();
        let (sender, receiver) = mpsc::channel();
        std::thread::spawn(move || {
            let result = operation(service.as_ref(), &root).map(|_| success);
            let _ = sender.send(GitResult::Operation(result));
            worker_ctx.request_repaint();
        });
        self.source_control_job = Some(SourceControlJob {
            receiver,
            mutating: true,
        });
    }

    pub(crate) fn show_source_diff(&mut self, path: PathBuf, side: DiffSide, ctx: &egui::Context) {
        let Some(snapshot) = &self.view.source_control.snapshot else {
            return;
        };
        if !snapshot.changes.iter().any(|change| {
            change.path == path
                && match side {
                    DiffSide::Staged => change.index != ' ' && change.index != '?',
                    DiffSide::Working => change.worktree != ' ' && change.worktree != '?',
                    DiffSide::Untracked => change.index == '?' && change.worktree == '?',
                }
        }) {
            return;
        }
        if self.source_mutation_in_flight() {
            return;
        }
        let root = snapshot.root.clone();
        self.source_control_job = None;
        self.view.source_control.loading = true;
        let service = self.source_control_service.clone();
        let worker_ctx = ctx.clone();
        let (sender, receiver) = mpsc::channel();
        std::thread::spawn(move || {
            let result = service.comparison(&root, &root.join(&path), side);
            let _ = sender.send(GitResult::Diff {
                root,
                path,
                side,
                result,
            });
            worker_ctx.request_repaint();
        });
        self.source_control_job = Some(SourceControlJob {
            receiver,
            mutating: false,
        });
        ctx.request_repaint_after(Duration::from_millis(100));
    }

    pub(crate) fn poll_source_control(&mut self, ctx: &egui::Context) {
        let Some(job) = &self.source_control_job else {
            return;
        };
        match job.receiver.try_recv() {
            Ok(GitResult::Repositories(workspace, result)) => {
                if self.view.source_control.workspace.as_ref() == Some(&workspace) {
                    match result {
                        Ok(scan) => {
                            self.apply_repository_scan(&workspace, scan);
                            // A commit, pull, switch or reset made here or elsewhere
                            // changes these; the History tab then re-reads.
                            self.reload_history_if_head_moved(ctx);
                        }
                        Err(error) => self.view.source_control.error = Some(error),
                    }
                    self.view.source_control.loading = false;
                }
                self.source_control_job = None;
            }
            Ok(GitResult::Diff {
                root,
                path,
                side,
                result,
            }) => {
                self.finish_source_diff(root, path, side, result);
                self.source_control_job = None;
            }
            Ok(GitResult::Operation(result)) => {
                self.view.source_control.loading = false;
                self.source_control_job = None;
                self.reconcile_clean_documents();
                // An open branch picker must show the branches as they are now.
                self.request_branches(ctx);
                self.request_stashes(ctx);
                self.request_tags(ctx);
                // Only a tag change leaves the branch, tip and counts alone, so
                // the history tab is reloaded for it here; everything else is
                // noticed when the refresh below is applied.
                if self.view.tags_dialog.is_some() {
                    self.reload_history(ctx);
                }
                self.invalidate_repo_extras();
                match result {
                    Ok(status) => {
                        self.view.status = status;
                        self.refresh_source_control(ctx);
                    }
                    Err(error) => {
                        // A failure can still leave a merge, rebase or partial
                        // change behind, so look at the repository again; the
                        // refresh clears the error, so set it afterwards.
                        self.refresh_source_control(ctx);
                        // A modal dialog hides the panel, so show the failure there too.
                        if let Some(dialog) = &mut self.view.stash_dialog {
                            dialog.error = Some(error.clone());
                        }
                        if let Some(dialog) = &mut self.view.branch_dialog {
                            dialog.error = Some(error.clone());
                        }
                        if let Some(dialog) = &mut self.view.tags_dialog {
                            dialog.error = Some(error.clone());
                        }
                        self.view.source_control.error = Some(error);
                    }
                }
            }
            Ok(GitResult::Commit {
                root,
                result,
                message,
            }) => {
                self.view.source_control.loading = false;
                self.source_control_job = None;
                self.reconcile_clean_documents();
                self.invalidate_repo_extras();
                match result {
                    Ok((title, undoable)) => {
                        let subject = message.lines().next().unwrap_or_default().to_owned();
                        let mut notice = NoticeDraft::new(Severity::Success, title).detail(subject);
                        if let Some(commit) = undoable {
                            let undo = self.offer_undo(UndoStep::Commit {
                                root,
                                commit,
                                message: message.clone(),
                            });
                            notice = notice.action("Undo", undo);
                        }
                        if self.can_push_after_commit() {
                            notice = notice.action("Push", Command::PushSourceControl);
                        }
                        self.announce(notice.key("commit"));
                        if self.view.source_control.commit_message.trim() == message {
                            self.view.source_control.commit_message.clear();
                            self.view.source_control.amend_commit = false;
                        }
                        self.view.source_control.commit_error = None;
                        self.refresh_source_control(ctx);
                    }
                    Err(error) => {
                        // Hooks may have changed files or the index before failing.
                        self.refresh_source_control(ctx);
                        self.view.source_control.commit_error = Some(error);
                    }
                }
            }
            Ok(GitResult::Undo { step, result }) => {
                self.view.source_control.loading = false;
                self.source_control_job = None;
                self.finish_git_undo(step, result, ctx);
            }
            Ok(GitResult::Revert {
                root,
                paths,
                result,
            }) => {
                self.view.source_control.loading = false;
                self.source_control_job = None;
                match result {
                    Ok(backup) => {
                        self.reload_reverted_documents(&paths);
                        close_diff_preview(&mut self.editor, &mut self.view);
                        self.view.source_control.revert_prompt = None;
                        let what = match paths.as_slice() {
                            [only] => crate::model::display_name(only),
                            many => format!("{} files", many.len()),
                        };
                        let mut notice = NoticeDraft::new(
                            Severity::Success,
                            format!("Discarded changes to {what}"),
                        );
                        if let Some(backup) = backup {
                            let undo = self.offer_undo(UndoStep::Discard { root, backup });
                            notice = notice.action("Undo", undo);
                        }
                        self.announce(notice);
                        self.refresh_source_control(ctx);
                    }
                    Err(error) => {
                        if let Some(prompt) = &mut self.view.source_control.revert_prompt {
                            prompt.error = Some(error);
                        } else {
                            self.view.source_control.error = Some(error);
                        }
                    }
                }
            }
            Err(mpsc::TryRecvError::Disconnected) => {
                self.view.source_control.loading = false;
                self.view.source_control.error = Some("Git request stopped unexpectedly".into());
                self.source_control_job = None;
            }
            Err(mpsc::TryRecvError::Empty) => {
                ctx.request_repaint_after(Duration::from_millis(100));
            }
        }
    }

    /// A commit just made can go straight to an upstream that has nothing new.
    fn can_push_after_commit(&self) -> bool {
        self.view
            .source_control
            .snapshot
            .as_ref()
            .and_then(|snapshot| snapshot.upstream.as_ref())
            .and_then(|upstream| upstream.ahead_behind)
            .is_some_and(|(_, behind)| behind == 0)
    }

    fn finish_source_diff(
        &mut self,
        root: PathBuf,
        path: PathBuf,
        side: DiffSide,
        mut result: Result<GitComparison, String>,
    ) {
        if !self
            .view
            .source_control
            .snapshot
            .as_ref()
            .is_some_and(|snapshot| snapshot.root == root)
        {
            return;
        }
        close_diff_preview(&mut self.editor, &mut self.view);
        let mut document = None;
        let mut diff_only_document = None;
        let mut opened_revision = None;
        if side != DiffSide::Staged && result.is_ok() {
            let full_path = root.join(&path);
            if full_path.is_file() {
                let was_open = self
                    .editor
                    .files
                    .iter()
                    .any(|file| file.path.as_deref() == Some(full_path.as_path()));
                self.open_file(full_path.clone());
                document = self
                    .editor
                    .active()
                    .filter(|file| file.path.as_deref() == Some(full_path.as_path()))
                    .map(|file| file.id);
                if !was_open {
                    diff_only_document = document;
                }
                opened_revision = self
                    .editor
                    .active()
                    .filter(|file| {
                        Some(file.id) == document
                            && result.as_ref().is_ok_and(|comparison| {
                                comparison.changed.as_deref() == Some(file.text.as_str())
                            })
                    })
                    .map(|file| file.revision);
                if document.is_none() {
                    result = Err("Could not open the changed file for editing".into());
                }
            } else if let Ok(comparison) = &mut result {
                // A deleted working file has an empty, read-only right side.
                comparison.changed = Some(String::new());
            }
        }
        self.view.leave_page_tabs();
        self.view.source_control.diff = Some(super::view_state::SourceDiffView {
            root,
            path,
            side,
            comparison: result.map(std::sync::Arc::new),
            document,
            diff_only_document,
            opened_revision,
            active: true,
        });
        if side == DiffSide::Staged {
            self.editor.set_active_index(None);
        }
        self.view.source_control.loading = false;
    }

    /// Brings clean open documents in line with the disk after a Git operation
    /// (pull, hook rewrites, partial failures). Dirty buffers are never touched;
    /// the regular changed-on-disk check flags them.
    fn reconcile_clean_documents(&mut self) {
        let Some(root) = self
            .view
            .source_control
            .snapshot
            .as_ref()
            .map(|snapshot| snapshot.root.clone())
        else {
            return;
        };
        for file in &mut self.editor.files {
            let Some(path) = &file.path else { continue };
            if file.dirty || !path.starts_with(&root) {
                continue;
            }
            if let Ok(text) = self.file_system.read_text(path)
                && text != file.text
            {
                file.reload_from_disk(text);
            }
        }
    }

    pub(super) fn reload_reverted_documents(&mut self, paths: &[PathBuf]) {
        let Some(root) = self
            .view
            .source_control
            .snapshot
            .as_ref()
            .map(|snapshot| &snapshot.root)
        else {
            return;
        };
        for file in &mut self.editor.files {
            let Some(path) = &file.path else { continue };
            let Ok(relative) = path.strip_prefix(root) else {
                continue;
            };
            if !paths.contains(&relative.to_path_buf()) {
                continue;
            }
            match self.file_system.read_text(path) {
                Ok(text) => file.reload_from_disk(text),
                Err(error) => {
                    self.view.status = format!(
                        "Discarded changes, but could not reload {}: {error}",
                        path.display()
                    );
                }
            }
        }
    }
}

fn source_path_is_revertible(snapshot: &GitSnapshot, path: &std::path::Path) -> bool {
    snapshot.changes.iter().any(|change| {
        change.path == path
            && change.index != '?'
            && change.index != 'A'
            && (change.index != ' ' || change.worktree != ' ')
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        app::command::Command,
        model::Document,
        services::source_control::{GitChange, GitSnapshot},
    };

    fn comparison() -> GitComparison {
        GitComparison {
            base: "saved\n".into(),
            changed: None,
            old_lines: [1].into(),
            new_lines: [1].into(),
            hunks: Vec::new(),
        }
    }

    fn app_with_change(root: &std::path::Path, path: &std::path::Path) -> LumenApp {
        let mut app = LumenApp::default();
        app.editor.workspace = Some(root.to_path_buf());
        app.view.source_control.workspace = Some(root.to_path_buf());
        app.view.source_control.snapshot = Some(GitSnapshot {
            root: root.to_path_buf(),
            branch: "main".into(),
            changes: vec![GitChange::new(path.to_path_buf(), 'M', 'M')],
            ..Default::default()
        });
        app
    }

    #[test]
    fn staging_does_not_clear_commit_draft() {
        let mut app = app_with_change(
            std::path::Path::new("/workspace"),
            std::path::Path::new("src/main.rs"),
        );
        app.view.source_control.commit_message = "Keep this draft".into();
        app.view.source_control.amend_commit = true;
        let (sender, receiver) = mpsc::channel();
        sender
            .send(GitResult::Operation(Ok("Staged changes".into())))
            .unwrap();
        app.source_control_job = Some(SourceControlJob {
            receiver,
            mutating: false,
        });
        app.poll_source_control(&egui::Context::default());
        assert_eq!(app.view.source_control.commit_message, "Keep this draft");
        assert!(app.view.source_control.amend_commit);
    }

    #[test]
    fn automatic_refresh_waits_while_commit_message_is_focused() {
        let mut app = app_with_change(
            std::path::Path::new("/workspace"),
            std::path::Path::new("src/main.rs"),
        );
        app.view.activity = Activity::SourceControl;
        app.view.sidebar_visible = true;
        app.view.source_control.last_refresh =
            Some(std::time::Instant::now() - SOURCE_REFRESH_INTERVAL);
        app.view.source_control.commit_focused = true;
        let ctx = egui::Context::default();
        app.ensure_source_control(&ctx);
        assert!(app.source_control_job.is_none());

        app.view.source_control.commit_focused = false;
        app.ensure_source_control(&ctx);
        assert!(app.source_control_job.is_some());
    }

    #[test]
    fn a_closed_pane_refreshes_in_the_background_only_when_due_and_never_over_a_job() {
        let mut app = app_with_change(
            std::path::Path::new("/workspace"),
            std::path::Path::new("src/main.rs"),
        );
        app.view.activity = Activity::Explorer;
        let ctx = egui::Context::default();
        // Fresh data: nothing to do.
        app.view.source_control.last_refresh = Some(std::time::Instant::now());
        app.ensure_source_control(&ctx);
        assert!(app.source_control_job.is_none());
        // Stale by the slower interval: one read starts.
        app.view.source_control.last_refresh =
            Some(std::time::Instant::now() - SOURCE_REFRESH_INTERVAL * HIDDEN_REFRESH_FACTOR);
        app.ensure_source_control(&ctx);
        assert!(app.source_control_job.is_some());
        // A running job is left alone.
        let job_before = app.source_control_job.is_some();
        app.view.source_control.last_refresh = None;
        app.ensure_source_control(&ctx);
        assert_eq!(app.source_control_job.is_some(), job_before);
        // No folder, no reads.
        let mut empty = LumenApp::default();
        empty.ensure_source_control(&ctx);
        assert!(empty.source_control_job.is_none());
    }

    fn repo(root: &str, branch: &str) -> GitSnapshot {
        GitSnapshot {
            root: root.into(),
            branch: branch.into(),
            ..Default::default()
        }
    }

    #[test]
    fn scan_selects_the_enclosing_repository_and_keeps_failures_separate() {
        let mut app = LumenApp::default();
        let workspace = std::path::Path::new("/w/app");
        app.apply_repository_scan(
            workspace,
            RepositoryScan {
                snapshots: vec![repo("/w", "outer"), repo("/w/app/inner", "inner")],
                errors: vec![("/w/broken".into(), "boom".into())],
            },
        );
        let view = &app.view.source_control;
        assert_eq!(
            view.snapshot.as_ref().unwrap().root,
            std::path::Path::new("/w")
        );
        assert_eq!(view.repositories.len(), 2);
        assert_eq!(view.repository_errors.len(), 1);
    }

    #[test]
    fn a_history_tab_closes_when_its_repository_disappears_from_a_scan() {
        let mut app = LumenApp::default();
        let ctx = egui::Context::default();
        let scan = |roots: &[&str]| RepositoryScan {
            snapshots: roots.iter().map(|root| repo(root, "main")).collect(),
            errors: Vec::new(),
        };
        let workspace = std::path::Path::new("/w");
        app.apply_repository_scan(workspace, scan(&["/w/a", "/w/b"]));
        app.select_repository("/w/b".into());
        app.open_history_dialog(&ctx);
        assert!(app.view.history_dialog.is_some() && app.view.history_active);

        app.apply_repository_scan(workspace, scan(&["/w/a", "/w/b"]));
        assert!(
            app.view.history_dialog.is_some(),
            "a rescan that still has the repository keeps the tab"
        );
        app.apply_repository_scan(workspace, scan(&["/w/a"]));
        assert!(app.view.history_dialog.is_none());
        assert!(!app.view.history_active);
    }

    #[test]
    fn switching_repository_parks_and_restores_each_commit_draft() {
        let mut app = LumenApp::default();
        app.apply_repository_scan(
            std::path::Path::new("/w"),
            RepositoryScan {
                snapshots: vec![repo("/w/a", "main"), repo("/w/b", "dev")],
                errors: Vec::new(),
            },
        );
        assert_eq!(
            app.view.source_control.snapshot.as_ref().unwrap().root,
            std::path::Path::new("/w/a")
        );
        app.view.source_control.commit_message = "draft for a".into();
        app.select_repository("/w/b".into());
        assert_eq!(app.view.source_control.commit_message, "");
        app.view.source_control.commit_message = "draft for b".into();
        app.select_repository("/w/a".into());
        assert_eq!(app.view.source_control.commit_message, "draft for a");
        // A refresh keeps the selection and its draft.
        app.apply_repository_scan(
            std::path::Path::new("/w"),
            RepositoryScan {
                snapshots: vec![repo("/w/a", "main"), repo("/w/b", "dev")],
                errors: Vec::new(),
            },
        );
        assert_eq!(app.view.source_control.commit_message, "draft for a");
        app.select_repository("/w/b".into());
        assert_eq!(app.view.source_control.commit_message, "draft for b");
    }

    #[test]
    fn a_vanished_repository_parks_its_draft_and_falls_back() {
        let mut app = LumenApp::default();
        let workspace = std::path::Path::new("/w");
        app.apply_repository_scan(
            workspace,
            RepositoryScan {
                snapshots: vec![repo("/w/a", "main"), repo("/w/b", "dev")],
                errors: Vec::new(),
            },
        );
        app.view.source_control.commit_message = "keep".into();
        app.apply_repository_scan(
            workspace,
            RepositoryScan {
                snapshots: vec![repo("/w/b", "dev")],
                errors: Vec::new(),
            },
        );
        assert_eq!(
            app.view.source_control.snapshot.as_ref().unwrap().root,
            std::path::Path::new("/w/b")
        );
        assert_eq!(app.view.source_control.commit_message, "");
        app.apply_repository_scan(
            workspace,
            RepositoryScan {
                snapshots: vec![repo("/w/a", "main"), repo("/w/b", "dev")],
                errors: Vec::new(),
            },
        );
        app.select_repository("/w/a".into());
        assert_eq!(app.view.source_control.commit_message, "keep");
    }

    #[test]
    fn a_file_is_owned_by_the_deepest_repository_never_the_outer_one() {
        let mut app = LumenApp::default();
        app.apply_repository_scan(
            std::path::Path::new("/w"),
            RepositoryScan {
                snapshots: vec![repo("/w", "outer"), repo("/w/inner", "inner")],
                errors: Vec::new(),
            },
        );
        let view = &app.view.source_control;
        let owner = |path: &str| {
            view.owning_snapshot(std::path::Path::new(path))
                .unwrap()
                .branch
                .clone()
        };
        assert_eq!(owner("/w/inner/src/a.rs"), "inner");
        assert_eq!(owner("/w/top.rs"), "outer");
        assert!(
            view.owning_snapshot(std::path::Path::new("/elsewhere/a.rs"))
                .is_none()
        );
    }

    #[test]
    fn publish_target_requires_a_branch_without_upstream_and_exactly_one_remote() {
        use crate::services::source_control::{GitHead, GitRemote, GitUpstream};
        let remote = |name: &str| GitRemote {
            name: name.into(),
            fetch_url: format!("https://example.com/{name}.git"),
            push_url: None,
        };
        let base = GitSnapshot {
            head: GitHead::Attached("feature".into()),
            remotes: vec![remote("origin")],
            ..Default::default()
        };
        assert_eq!(
            publish_target(&base).unwrap(),
            ("origin".to_owned(), "feature".to_owned())
        );
        let mut two = base.clone();
        two.remotes.push(remote("backup"));
        assert!(
            publish_target(&two)
                .unwrap_err()
                .contains("Several remotes")
        );
        let mut none = base.clone();
        none.remotes.clear();
        assert!(publish_target(&none).unwrap_err().contains("No remote"));
        let mut tracked = base.clone();
        tracked.upstream = Some(GitUpstream {
            name: "origin/feature".into(),
            ahead_behind: Some((0, 0)),
        });
        assert!(publish_target(&tracked).unwrap_err().contains("already"));
        let mut unborn = base.clone();
        unborn.head = GitHead::Unborn("main".into());
        assert!(
            publish_target(&unborn)
                .unwrap_err()
                .contains("first commit")
        );
        let mut detached = base;
        detached.head = GitHead::Detached("abc".into());
        assert!(publish_target(&detached).unwrap_err().contains("Check out"));
    }

    fn conflicted_app(state: crate::services::source_control::RepoState) -> LumenApp {
        use crate::services::source_control::ChangeKind;
        let mut conflict = GitChange::new("both.rs", 'U', 'U');
        conflict.kind = ChangeKind::Conflict;
        let mut app = LumenApp::default();
        app.view.source_control.snapshot = Some(GitSnapshot {
            root: "/repo".into(),
            state,
            changes: vec![conflict],
            ..Default::default()
        });
        app
    }

    #[test]
    fn continue_waits_for_conflicts_abort_asks_and_unsaved_edits_block_everything() {
        use crate::services::source_control::{OperationAction, RepoState};
        let ctx = egui::Context::default();
        let mut app = conflicted_app(RepoState::Rebase);
        app.request_source_operation(OperationAction::Continue, &ctx);
        assert!(app.source_control_job.is_none());
        assert!(
            app.view
                .source_control
                .error
                .as_deref()
                .unwrap()
                .contains("Resolve every conflict")
        );
        app.request_source_operation(OperationAction::Abort, &ctx);
        assert!(app.view.source_control.abort_prompt, "abort asks first");
        assert!(app.source_control_job.is_none());
        let mut clean = conflicted_app(RepoState::Clean);
        clean.request_source_operation(OperationAction::Abort, &ctx);
        assert!(!clean.view.source_control.abort_prompt);
        assert_eq!(
            clean.view.source_control.error.as_deref(),
            Some("Nothing is in progress")
        );
        let mut dirty = conflicted_app(RepoState::Merge);
        let mut document = Document::from_path("/repo/both.rs".into(), "saved".into());
        document.text = "edited".into();
        document.record_text_change();
        dirty.editor.files.push(document);
        dirty.request_source_operation(OperationAction::Abort, &ctx);
        assert!(!dirty.view.source_control.abort_prompt);
        assert!(
            dirty
                .view
                .source_control
                .error
                .as_deref()
                .unwrap()
                .contains("unsaved")
        );
        dirty.resolve_source_conflict(
            "both.rs".into(),
            crate::services::source_control::ConflictSide::Ours,
            &ctx,
        );
        assert!(dirty.source_control_job.is_none());
        assert!(
            dirty
                .view
                .source_control
                .error
                .as_deref()
                .unwrap()
                .contains("editor changes")
        );
    }

    #[test]
    fn a_running_mutation_is_not_replaced_by_refresh_diff_or_another_mutation() {
        let root = std::path::Path::new("/workspace");
        let mut app = app_with_change(root, std::path::Path::new("src/main.rs"));
        let (sender, receiver) = mpsc::channel();
        app.source_control_job = Some(SourceControlJob {
            receiver,
            mutating: true,
        });
        let ctx = egui::Context::default();
        app.refresh_source_control(&ctx);
        app.show_source_diff("src/main.rs".into(), DiffSide::Working, &ctx);
        app.stage_source_paths(vec!["src/main.rs".into()], &ctx);
        assert_eq!(
            app.view.status,
            "Wait for the current Git operation to finish"
        );
        // The original job is still the one polled, so its result is not lost.
        sender
            .send(GitResult::Operation(Ok("Committed changes".into())))
            .unwrap();
        app.poll_source_control(&ctx);
        assert_eq!(app.view.status, "Committed changes");
    }

    #[test]
    fn switching_or_closing_the_workspace_waits_for_a_running_mutation() {
        let root = std::path::Path::new("/workspace");
        let mut app = app_with_change(root, std::path::Path::new("src/main.rs"));
        let (_sender, receiver) = mpsc::channel();
        app.source_control_job = Some(SourceControlJob {
            receiver,
            mutating: true,
        });
        app.close_folder();
        assert_eq!(app.editor.workspace.as_deref(), Some(root));
        assert!(app.source_control_job.is_some());
        assert_eq!(
            app.view.status,
            "Wait for the current Git operation to finish"
        );
    }

    #[test]
    fn clean_documents_reload_after_an_operation_but_dirty_ones_are_kept() {
        let directory = tempfile::tempdir().unwrap();
        let root = directory.path().to_path_buf();
        std::fs::write(root.join("clean.txt"), "new from pull\n").unwrap();
        std::fs::write(root.join("dirty.txt"), "new from pull\n").unwrap();
        let mut app = app_with_change(&root, std::path::Path::new("clean.txt"));
        app.editor
            .files
            .push(Document::from_path(root.join("clean.txt"), "old\n".into()));
        let mut dirty = Document::from_path(root.join("dirty.txt"), "old\n".into());
        dirty.text = "my edit\n".into();
        dirty.record_text_change();
        app.editor.files.push(dirty);
        let (sender, receiver) = mpsc::channel();
        app.source_control_job = Some(SourceControlJob {
            receiver,
            mutating: true,
        });
        sender
            .send(GitResult::Operation(Err("partial failure".into())))
            .unwrap();
        app.poll_source_control(&egui::Context::default());
        assert_eq!(app.editor.files[0].text, "new from pull\n");
        assert!(!app.editor.files[0].dirty);
        assert_eq!(app.editor.files[1].text, "my edit\n");
        assert!(app.editor.files[1].dirty);
    }

    #[test]
    fn pull_rejects_unsaved_workspace_documents() {
        let root = std::path::Path::new("/workspace");
        let mut app = app_with_change(root, std::path::Path::new("src/main.rs"));
        let mut document = Document::from_path(root.join("src/main.rs"), "saved".into());
        document.text = "unsaved".into();
        document.record_text_change();
        app.editor.files.push(document);

        app.pull_source_control(&egui::Context::default());

        assert!(app.source_control_job.is_none());
        assert_eq!(
            app.view.source_control.error.as_deref(),
            Some("Save or discard unsaved workspace edits before pulling remote changes")
        );
    }

    #[test]
    fn unstage_all_keeps_working_changes_visible() {
        let directory = tempfile::tempdir().unwrap();
        let root = directory.path();
        let git = |args: &[&str]| {
            let output = std::process::Command::new("git")
                .arg("-C")
                .arg(root)
                .args(args)
                .output()
                .unwrap();
            assert!(
                output.status.success(),
                "{}",
                String::from_utf8_lossy(&output.stderr)
            );
        };
        git(&["init", "--quiet"]);
        std::fs::write(root.join("one.rs"), "original\n").unwrap();
        git(&["add", "--", "one.rs"]);
        git(&[
            "-c",
            "user.name=Test",
            "-c",
            "user.email=test@example.invalid",
            "commit",
            "--quiet",
            "-m",
            "initial",
        ]);
        std::fs::write(root.join("one.rs"), "changed\n").unwrap();
        std::fs::write(root.join("two.rs"), "new\n").unwrap();
        git(&["add", "--", "one.rs", "two.rs"]);

        let mut app = LumenApp::default();
        app.editor.workspace = Some(root.to_path_buf());
        app.view.source_control.workspace = Some(root.to_path_buf());
        app.view.source_control.snapshot = app.source_control_service.snapshot(root).unwrap();
        app.view.source_control.commit_message = "Draft stays here".into();
        let paths = app
            .view
            .source_control
            .snapshot
            .as_ref()
            .unwrap()
            .changes
            .iter()
            .map(|change| change.path.clone())
            .collect();
        let ctx = egui::Context::default();
        app.unstage_source_paths(paths, &ctx);
        // Completing an operation schedules a second asynchronous status refresh.
        // Windows Git process startup is slower than the old one-second polling
        // window, so wait for the complete operation within a bounded deadline.
        let deadline = std::time::Instant::now() + Duration::from_secs(5);
        while app.source_control_job.is_some() && std::time::Instant::now() < deadline {
            app.poll_source_control(&ctx);
            if app.source_control_job.is_some() {
                std::thread::sleep(Duration::from_millis(10));
            }
        }
        assert!(app.source_control_job.is_none(), "Git operation timed out");
        assert!(app.view.source_control.error.is_none());
        let snapshot = app.view.source_control.snapshot.as_ref().unwrap();
        assert_eq!(snapshot.changes.len(), 2);
        assert!(
            snapshot
                .changes
                .iter()
                .all(|change| change.index == ' ' || change.index == '?')
        );
        assert!(snapshot.changes.iter().any(|change| change.worktree == 'M'));
        assert!(snapshot.changes.iter().any(|change| change.index == '?'));
        assert_eq!(app.view.source_control.commit_message, "Draft stays here");
    }

    #[test]
    fn only_head_backed_tracked_changes_can_be_discarded() {
        let root = tempfile::tempdir().unwrap();
        let snapshot = GitSnapshot {
            root: root.path().to_path_buf(),
            branch: "main".into(),
            changes: vec![
                GitChange::new("modified.rs", ' ', 'M'),
                GitChange::new("staged.rs", 'M', ' '),
                GitChange::new("added.rs", 'A', ' '),
                GitChange::new("new.rs", '?', '?'),
            ],
            ..Default::default()
        };
        assert!(source_path_is_revertible(
            &snapshot,
            std::path::Path::new("modified.rs")
        ));
        assert!(source_path_is_revertible(
            &snapshot,
            std::path::Path::new("staged.rs")
        ));
        assert!(!source_path_is_revertible(
            &snapshot,
            std::path::Path::new("added.rs")
        ));
        assert!(!source_path_is_revertible(
            &snapshot,
            std::path::Path::new("new.rs")
        ));
    }

    #[test]
    fn working_comparison_reuses_dirty_document_without_changing_it() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("file.rs");
        std::fs::write(&path, "on disk\n").unwrap();
        let mut app = app_with_change(directory.path(), std::path::Path::new("file.rs"));
        let mut document = Document::from_path(path, "on disk\n".into());
        document.text = "unsaved edit\n".into();
        document.record_text_change();
        let id = document.id;
        app.editor.files.push(document);

        app.finish_source_diff(
            directory.path().to_path_buf(),
            PathBuf::from("file.rs"),
            DiffSide::Working,
            Ok(comparison()),
        );

        assert_eq!(app.editor.files.len(), 1);
        assert_eq!(app.editor.files[0].text, "unsaved edit\n");
        assert!(app.editor.files[0].dirty);
        let diff = app.view.source_control.diff.as_ref().unwrap();
        assert_eq!(diff.document, Some(id));
        assert_eq!(diff.diff_only_document, None);
        assert_eq!(diff.opened_revision, None);
        assert!(diff.active);
    }

    #[test]
    fn staged_comparison_is_read_only_and_does_not_open_document() {
        let directory = tempfile::tempdir().unwrap();
        let mut app = app_with_change(directory.path(), std::path::Path::new("file.rs"));
        app.finish_source_diff(
            directory.path().to_path_buf(),
            PathBuf::from("file.rs"),
            DiffSide::Staged,
            Ok(comparison()),
        );
        assert!(app.editor.files.is_empty());
        let diff = app.view.source_control.diff.as_ref().unwrap();
        assert_eq!(diff.document, None);
        assert_eq!(diff.diff_only_document, None);
        assert!(diff.active);
    }

    #[test]
    fn refresh_preserves_open_comparison_in_same_workspace() {
        let directory = tempfile::tempdir().unwrap();
        let mut app = app_with_change(directory.path(), std::path::Path::new("file.rs"));
        app.finish_source_diff(
            directory.path().to_path_buf(),
            PathBuf::from("file.rs"),
            DiffSide::Staged,
            Ok(comparison()),
        );
        let previous = app.view.source_control.snapshot.clone().unwrap();
        app.refresh_source_control(&egui::Context::default());
        assert!(app.view.source_control.diff.is_some());
        assert_eq!(
            app.view.source_control.snapshot.as_ref().unwrap().changes,
            previous.changes
        );
    }

    #[test]
    fn git_open_is_diff_only_until_explorer_opens_the_file() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("file.rs");
        std::fs::write(&path, "on disk\n").unwrap();
        let mut app = app_with_change(directory.path(), std::path::Path::new("file.rs"));
        app.finish_source_diff(
            directory.path().to_path_buf(),
            PathBuf::from("file.rs"),
            DiffSide::Working,
            Ok(comparison()),
        );
        let id = app.editor.active().unwrap().id;
        assert_eq!(
            app.view
                .source_control
                .diff
                .as_ref()
                .unwrap()
                .diff_only_document,
            Some(id)
        );
        app.open_file(path);
        assert_eq!(app.editor.files.len(), 1);
        let diff = app.view.source_control.diff.as_ref().unwrap();
        assert_eq!(diff.diff_only_document, None);
        assert!(!diff.active);
    }

    #[test]
    fn closing_diff_drops_clean_preview_but_keeps_dirty_edit() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("file.rs");
        std::fs::write(&path, "on disk\n").unwrap();
        let mut app = app_with_change(directory.path(), std::path::Path::new("file.rs"));
        let open = |app: &mut LumenApp| {
            app.finish_source_diff(
                directory.path().to_path_buf(),
                PathBuf::from("file.rs"),
                DiffSide::Working,
                Ok(comparison()),
            );
        };
        open(&mut app);
        close_diff_preview(&mut app.editor, &mut app.view);
        assert!(app.editor.files.is_empty());
        open(&mut app);
        let file = app.editor.files.last_mut().unwrap();
        file.text.push_str("unsaved\n");
        file.record_text_change();
        close_diff_preview(&mut app.editor, &mut app.view);
        assert_eq!(app.editor.files.len(), 1);
        assert!(app.editor.files[0].dirty);
        assert!(app.view.source_control.diff.is_none());
    }

    #[test]
    fn close_editor_command_closes_diff_tab_without_discarding_dirty_buffer() {
        let directory = tempfile::tempdir().unwrap();
        std::fs::write(directory.path().join("file.rs"), "on disk\n").unwrap();
        let mut app = app_with_change(directory.path(), std::path::Path::new("file.rs"));
        app.finish_source_diff(
            directory.path().to_path_buf(),
            PathBuf::from("file.rs"),
            DiffSide::Working,
            Ok(comparison()),
        );
        let document = app.editor.files.last_mut().unwrap();
        document.text.push_str("unsaved\n");
        document.record_text_change();
        app.execute(Command::CloseEditor, &egui::Context::default());
        assert!(app.view.source_control.diff.is_none());
        assert!(app.view.pending_close.is_none());
        assert!(app.editor.active().unwrap().dirty);
    }
}
