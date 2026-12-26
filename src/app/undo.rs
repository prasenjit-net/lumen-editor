//! Undo for results that can safely be taken back, offered on their notice.
//!
//! A step keeps what it needs from before the action. Everything is checked again
//! when Undo is pressed: a step that no longer applies changes nothing and says
//! why. Text edits have their own history in the editor and never come here.
use super::{
    LumenApp,
    command::Command,
    notices::{NoticeDraft, Severity},
    source_control::GitResult,
};
use crate::{
    model::{DocumentId, display_name},
    services::{
        TrashedEntry,
        source_control::{DiscardBackup, UndoableCommit},
    },
};
use eframe::egui;
use std::path::{Path, PathBuf};

/// Steps kept; the oldest goes first.
const MAX_STEPS: usize = 10;
/// Most text kept for undoing one replacement.
pub(crate) const MAX_REPLACE_BYTES: usize = 32 * 1024 * 1024;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct UndoId(u64);

/// One file a replacement wrote.
#[derive(Clone, Debug)]
pub(crate) struct ReplacedFile {
    pub(crate) path: PathBuf,
    pub(crate) before: String,
    pub(crate) after: String,
}

#[derive(Clone, Debug)]
pub(crate) enum UndoStep {
    Trash {
        entry: TrashedEntry,
        /// Tabs that closed because their file went away.
        closed: Vec<PathBuf>,
        /// The one of those that was in front.
        active: Option<PathBuf>,
        /// Unsaved tabs that lost their path, and what it was.
        detached: Vec<(DocumentId, PathBuf)>,
    },
    Discard {
        root: PathBuf,
        backup: DiscardBackup,
    },
    Commit {
        root: PathBuf,
        commit: UndoableCommit,
        message: String,
    },
    Replace {
        root: PathBuf,
        files: Vec<ReplacedFile>,
    },
}

#[derive(Default)]
pub(crate) struct UndoSteps {
    next: u64,
    steps: Vec<(UndoId, UndoStep)>,
}

impl UndoSteps {
    fn keep(&mut self, step: UndoStep) -> UndoId {
        self.next += 1;
        let id = UndoId(self.next);
        self.steps.push((id, step));
        if self.steps.len() > MAX_STEPS {
            self.steps.remove(0);
        }
        id
    }

    fn take(&mut self, id: UndoId) -> Option<UndoStep> {
        let index = self.steps.iter().position(|(known, _)| *known == id)?;
        Some(self.steps.remove(index).1)
    }
}

impl LumenApp {
    /// The command that takes `step` back, for the notice about it.
    pub(crate) fn offer_undo(&mut self, step: UndoStep) -> Command {
        Command::UndoResult(self.view.undo.keep(step))
    }

    pub(crate) fn undo_result(&mut self, id: UndoId, ctx: &egui::Context) {
        let Some(step) = self.view.undo.take(id) else {
            self.refuse_undo("It was too long ago");
            return;
        };
        match step {
            UndoStep::Trash {
                entry,
                closed,
                active,
                detached,
            } => self.undo_trash(&entry, closed, active, detached),
            UndoStep::Replace { root, files } => self.undo_replace(&root, files),
            UndoStep::Discard { .. } | UndoStep::Commit { .. } => self.undo_in_git(step, ctx),
        }
    }

    fn refuse_undo(&mut self, reason: impl Into<String>) {
        self.announce(NoticeDraft::new(Severity::Warning, "Could not undo").detail(reason));
    }

    fn undo_trash(
        &mut self,
        entry: &TrashedEntry,
        closed: Vec<PathBuf>,
        active: Option<PathBuf>,
        detached: Vec<(DocumentId, PathBuf)>,
    ) {
        let name = display_name(&entry.original);
        if let Err(error) = self.file_system.restore_trashed(entry) {
            self.refuse_undo(format!("{name} stays in the Trash: {error}"));
            return;
        }
        let front = self.editor.active_id();
        for (id, path) in detached {
            // Unsaved edits are still in the tab unless it was saved elsewhere.
            if let Some(index) = self.editor.index_of(id)
                && self.editor.files[index].path.is_none()
            {
                self.editor.files[index].relocate(path);
            }
        }
        for path in closed {
            self.open_file(path);
        }
        match (active, front) {
            (Some(path), _) => self.open_file(path),
            (None, Some(id)) => {
                self.editor.activate(id);
            }
            (None, None) => {}
        }
        self.view.status = format!("Restored {name}");
    }

    fn undo_replace(&mut self, root: &Path, files: Vec<ReplacedFile>) {
        for file in &files {
            let name = display_name(&file.path);
            let open_edits = self
                .editor
                .files
                .iter()
                .any(|open| open.dirty && open.path.as_deref() == Some(file.path.as_path()));
            if open_edits {
                self.refuse_undo(format!("{name} has unsaved edits"));
                return;
            }
            match self.file_system.read_text(&file.path) {
                Ok(text) if text == file.after => {}
                Ok(_) => {
                    self.refuse_undo(format!("{name} has changed since"));
                    return;
                }
                Err(error) => {
                    self.refuse_undo(format!("{name} could not be read: {error}"));
                    return;
                }
            }
        }
        let count = files.len();
        let mut restored = 0;
        let mut failure = None;
        for file in files {
            let result = self.file_system.write_workspace_replace(
                root,
                &file.path,
                &file.after,
                &file.before,
            );
            if let Err(error) = result {
                failure = Some(format!("{}: {error}", display_name(&file.path)));
                continue;
            }
            restored += 1;
            for open in &mut self.editor.files {
                if open.path.as_deref() == Some(file.path.as_path()) {
                    open.reload_from_disk(file.before.clone());
                }
            }
        }
        match failure {
            None => self.view.status = "Replacement undone".into(),
            Some(reason) => self.announce(
                NoticeDraft::new(
                    Severity::Error,
                    format!("Put back {restored} of {count} files"),
                )
                .detail(reason),
            ),
        }
    }

    /// Commits and discards run on the Git worker, in the repository they were
    /// made in, which is selected first.
    fn undo_in_git(&mut self, step: UndoStep, ctx: &egui::Context) {
        let (UndoStep::Discard { root, .. } | UndoStep::Commit { root, .. }) = &step else {
            return;
        };
        let root = root.clone();
        if self.source_mutation_in_flight() {
            // Nothing is wrong with the step, so it is offered again.
            let undo = self.offer_undo(step);
            self.announce(
                NoticeDraft::new(Severity::Warning, "Could not undo yet")
                    .detail("Wait for the current Git operation to finish")
                    .action("Undo", undo),
            );
            return;
        }
        let selected = |app: &Self| {
            app.view
                .source_control
                .snapshot
                .as_ref()
                .is_some_and(|snapshot| snapshot.root == root)
        };
        if !selected(self) {
            self.select_repository(root.clone());
        }
        if !selected(self) {
            self.refuse_undo(format!("{} is not open", display_name(&root)));
            return;
        }
        if let UndoStep::Discard { backup, .. } = &step {
            let edited = self.editor.files.iter().find(|file| {
                file.dirty
                    && file.path.as_ref().is_some_and(|path| {
                        path.strip_prefix(&root)
                            .is_ok_and(|relative| backup.paths().iter().any(|p| p == relative))
                    })
            });
            if let Some(file) = edited {
                let reason = format!("{} has unsaved edits", file.name);
                self.refuse_undo(reason);
                return;
            }
        }
        self.run_source_job(ctx, move |service| {
            let result = match &step {
                UndoStep::Commit { root, commit, .. } => service.undo_commit(root, commit),
                UndoStep::Discard { root, backup } => service.restore_discarded(root, backup),
                UndoStep::Trash { .. } | UndoStep::Replace { .. } => Ok(()),
            };
            GitResult::Undo { step, result }
        });
    }

    /// The Git worker is done with [`Self::undo_in_git`].
    pub(super) fn finish_git_undo(
        &mut self,
        step: UndoStep,
        result: Result<(), String>,
        ctx: &egui::Context,
    ) {
        self.invalidate_repo_extras();
        match (step, result) {
            (UndoStep::Commit { message, .. }, Ok(())) => {
                let draft = &mut self.view.source_control.commit_message;
                // Whatever has been typed since stays, below the old message.
                *draft = if draft.trim().is_empty() {
                    message
                } else {
                    format!("{message}\n\n{draft}")
                };
                self.view.status = "Commit undone, message kept".into();
            }
            (UndoStep::Discard { backup, .. }, Ok(())) => {
                self.reload_reverted_documents(backup.paths());
                self.view.status = "Discarded changes are back".into();
            }
            (_, Err(reason)) => self.refuse_undo(reason),
            (_, Ok(())) => {}
        }
        self.refresh_source_control(ctx);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_newest_steps_are_kept_and_each_is_used_once() {
        let mut steps = UndoSteps::default();
        let step = || UndoStep::Replace {
            root: PathBuf::new(),
            files: Vec::new(),
        };
        let first = steps.keep(step());
        let ids: Vec<_> = (0..MAX_STEPS).map(|_| steps.keep(step())).collect();
        assert!(steps.take(first).is_none());
        assert!(steps.take(ids[0]).is_some());
        assert!(steps.take(ids[0]).is_none());
    }

    fn waiting(app: &mut LumenApp) -> Vec<super::super::notices::Notice> {
        app.view.notices.deliver(0.0);
        app.view.notices.list().cloned().collect()
    }

    /// Press the newest notice's Undo.
    fn press_undo(app: &mut LumenApp, ctx: &egui::Context) {
        let notice = waiting(app).remove(0);
        let undo = notice
            .actions
            .iter()
            .find(|action| action.label == "Undo")
            .unwrap_or_else(|| panic!("no Undo on {notice:?}"))
            .command
            .clone();
        app.view.notices.act(notice.id);
        app.execute(undo, ctx);
    }

    fn settle(app: &mut LumenApp, ctx: &egui::Context) {
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(20);
        while app.source_control_job.is_some() {
            assert!(std::time::Instant::now() < deadline, "Git took too long");
            app.poll_source_control(ctx);
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
    }

    fn git(root: &Path, args: &[&str]) -> String {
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
        String::from_utf8_lossy(&output.stdout).into_owned()
    }

    fn repository() -> (tempfile::TempDir, PathBuf, LumenApp, egui::Context) {
        let folder = tempfile::tempdir().unwrap();
        let root = crate::services::source_control::canonical_path(folder.path()).unwrap();
        git(&root, &["init", "-q"]);
        for (key, value) in [
            ("core.autocrlf", "false"),
            ("user.name", "Test"),
            ("user.email", "test@example.invalid"),
            ("commit.gpgsign", "false"),
        ] {
            git(&root, &["config", key, value]);
        }
        std::fs::write(root.join("a.txt"), "one\n").unwrap();
        git(&root, &["add", "-A"]);
        git(&root, &["commit", "-qm", "First"]);
        let mut app = LumenApp::default();
        app.editor.workspace = Some(root.clone());
        let ctx = egui::Context::default();
        (folder, root, app, ctx)
    }

    fn refresh(app: &mut LumenApp, ctx: &egui::Context) {
        app.refresh_source_control(ctx);
        settle(app, ctx);
    }

    #[test]
    fn undoing_a_commit_returns_its_message_above_a_newer_draft() {
        let (_folder, root, mut app, ctx) = repository();
        std::fs::write(root.join("a.txt"), "two\n").unwrap();
        git(&root, &["add", "a.txt"]);
        refresh(&mut app, &ctx);
        app.view.source_control.commit_message = "Second".into();
        app.commit_source_control(&ctx);
        settle(&mut app, &ctx);
        let notice = waiting(&mut app).remove(0);
        assert_eq!(notice.text, "Committed 1 file");
        assert_eq!(notice.detail.as_deref(), Some("Second"));
        assert!(app.view.source_control.commit_message.is_empty());
        app.view.source_control.commit_message = "next idea".into();
        press_undo(&mut app, &ctx);
        settle(&mut app, &ctx);
        assert_eq!(
            app.view.source_control.commit_message,
            "Second\n\nnext idea"
        );
        assert_eq!(git(&root, &["log", "--format=%s"]), "First\n");
        assert_eq!(git(&root, &["status", "--porcelain"]), "M  a.txt\n");
    }

    #[test]
    fn a_refused_commit_undo_says_why_and_leaves_the_draft_alone() {
        let (_folder, root, mut app, ctx) = repository();
        std::fs::write(root.join("a.txt"), "two\n").unwrap();
        git(&root, &["add", "a.txt"]);
        refresh(&mut app, &ctx);
        app.view.source_control.commit_message = "Second".into();
        app.commit_source_control(&ctx);
        settle(&mut app, &ctx);
        git(&root, &["commit", "-q", "--allow-empty", "-m", "Third"]);
        press_undo(&mut app, &ctx);
        settle(&mut app, &ctx);
        let notice = waiting(&mut app).remove(0);
        assert_eq!(notice.severity, Severity::Warning);
        assert!(notice.detail.unwrap().contains("moved"));
        assert!(app.view.source_control.commit_message.is_empty());
        assert_eq!(
            git(&root, &["log", "--format=%s"]),
            "Third\nSecond\nFirst\n"
        );
    }

    #[test]
    fn an_amended_or_first_commit_offers_no_undo() {
        let (_folder, root, mut app, ctx) = repository();
        refresh(&mut app, &ctx);
        app.view.source_control.amend_commit = true;
        app.view.source_control.commit_message = "Renamed".into();
        app.commit_source_control(&ctx);
        settle(&mut app, &ctx);
        assert_eq!(git(&root, &["log", "--format=%s"]), "Renamed\n");
        let notice = waiting(&mut app).remove(0);
        assert!(notice.actions.is_empty(), "{notice:?}");
    }

    #[test]
    fn a_discard_comes_back_in_the_file_and_its_open_tab() {
        let (_folder, root, mut app, ctx) = repository();
        let path = root.join("a.txt");
        std::fs::write(&path, "edited\n").unwrap();
        refresh(&mut app, &ctx);
        app.open_file(path.clone());
        app.request_source_revert(vec!["a.txt".into()]);
        app.confirm_source_revert(&ctx);
        settle(&mut app, &ctx);
        assert_eq!(app.editor.files[0].text, "one\n");
        press_undo(&mut app, &ctx);
        settle(&mut app, &ctx);
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "edited\n");
        assert_eq!(app.editor.files[0].text, "edited\n");
        assert!(!app.editor.files[0].dirty);
    }

    #[test]
    fn a_discard_is_not_undone_under_unsaved_edits_or_during_git_work() {
        let (_folder, root, mut app, ctx) = repository();
        let path = root.join("a.txt");
        std::fs::write(&path, "edited\n").unwrap();
        refresh(&mut app, &ctx);
        app.open_file(path.clone());
        app.request_source_revert(vec!["a.txt".into()]);
        app.confirm_source_revert(&ctx);
        settle(&mut app, &ctx);
        // While Git is busy the same Undo is offered again.
        let (_sender, receiver) = std::sync::mpsc::channel();
        app.source_control_job = Some(super::super::source_control::SourceControlJob {
            receiver,
            mutating: true,
        });
        press_undo(&mut app, &ctx);
        app.source_control_job = None;
        app.editor.files[0].text = "typing".into();
        app.editor.files[0].dirty = true;
        press_undo(&mut app, &ctx);
        settle(&mut app, &ctx);
        let notice = waiting(&mut app).remove(0);
        assert!(notice.detail.unwrap().contains("unsaved edits"));
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "one\n");
        assert_eq!(app.editor.files[0].text, "typing");
    }
}
