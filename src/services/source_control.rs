//! Read-only Git adapter. All paths passed to Git are argv values, never shell text.
#[cfg(windows)]
use std::os::windows::process::CommandExt;
use std::{
    collections::BTreeSet,
    fs,
    io::{Read, Write},
    path::{Component, Path, PathBuf},
    process::{Command, Stdio},
    time::{Duration, Instant},
};

#[cfg(windows)]
const CREATE_NO_WINDOW: u32 = 0x0800_0000;

const MAX_DIFF_BYTES: u64 = 256 * 1024;
const MAX_UNTRACKED_BYTES: u64 = 128 * 1024;

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct GitChange {
    pub(crate) path: PathBuf,
    pub(crate) index: char,
    pub(crate) worktree: char,
    pub(crate) kind: ChangeKind,
}

impl GitChange {
    /// An ordinary tracked or untracked change, as most callers and tests need.
    pub(crate) fn new(path: impl Into<PathBuf>, index: char, worktree: char) -> Self {
        Self {
            path: path.into(),
            index,
            worktree,
            kind: ChangeKind::Ordinary,
        }
    }

    pub(crate) fn is_conflict(&self) -> bool {
        matches!(self.kind, ChangeKind::Conflict)
    }

    /// Some of it is in the index, ready to commit.
    pub(crate) fn is_staged(&self) -> bool {
        !self.is_conflict() && !matches!(self.index, ' ' | '?')
    }

    /// Some of it is not in the index, so a commit would leave it out.
    pub(crate) fn is_unstaged(&self) -> bool {
        !self.is_conflict() && self.worktree != ' '
    }

    /// The paths that take this change out of the index as a whole. A rename
    /// also has the deletion of its old path there.
    pub(crate) fn unstage_paths(&self) -> Vec<PathBuf> {
        let mut paths = vec![self.path.clone()];
        if let ChangeKind::Renamed { from } = &self.kind {
            paths.push(from.clone());
        }
        paths
    }

    /// The comparison a click opens: what is not staged yet, if anything.
    pub(crate) fn main_side(&self) -> DiffSide {
        match (self.index, self.worktree) {
            ('?', _) => DiffSide::Untracked,
            (_, ' ') => DiffSide::Staged,
            _ => DiffSide::Working,
        }
    }

    pub(crate) fn is_submodule(&self) -> bool {
        matches!(self.kind, ChangeKind::Submodule(_))
    }
}

/// What kind of status record produced a change. Conflicts are never folded
/// into ordinary modified rows, and a rename keeps its source path.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) enum ChangeKind {
    #[default]
    Ordinary,
    Renamed {
        from: PathBuf,
    },
    Conflict,
    /// A gitlink. Staging it records the child's checked-out commit in the
    /// parent; the child's own files are never staged through the parent.
    Submodule(SubmoduleChange),
}

/// What differs inside a submodule, from the `S<c><m><u>` status field.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct SubmoduleChange {
    /// The checked-out commit differs from the one the parent records.
    pub(crate) commit: bool,
    pub(crate) modified_content: bool,
    pub(crate) untracked_content: bool,
}

impl SubmoduleChange {
    pub(crate) fn describe(self) -> String {
        let mut parts = Vec::new();
        if self.commit {
            parts.push("new commits");
        }
        if self.modified_content {
            parts.push("modified content");
        }
        if self.untracked_content {
            parts.push("untracked content");
        }
        if parts.is_empty() {
            "submodule".into()
        } else {
            format!("submodule: {}", parts.join(", "))
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) enum GitHead {
    /// A branch without commits yet.
    Unborn(String),
    Attached(String),
    Detached(String),
    #[default]
    Unknown,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct GitUpstream {
    pub(crate) name: String,
    /// `None` when Git does not report counts (for example, a deleted upstream).
    pub(crate) ahead_behind: Option<(u32, u32)>,
}

/// An operation Git is part-way through, discovered from the repository's
/// state files so operations started outside Lumen are visible too.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum RepoState {
    #[default]
    Clean,
    Merge,
    Rebase,
    CherryPick,
    Revert,
}

impl GitSnapshot {
    pub(crate) fn is_linked_worktree(&self) -> bool {
        !self.common_dir.as_os_str().is_empty() && self.git_dir != self.common_dir
    }

    /// Worktrees of one repository share refs and objects, so a ref change in
    /// one invalidates the others.
    pub(crate) fn shares_storage_with(&self, other: &GitSnapshot) -> bool {
        !self.common_dir.as_os_str().is_empty() && self.common_dir == other.common_dir
    }
}

/// How to move an in-progress merge, rebase, cherry-pick or revert forward.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum OperationAction {
    Continue,
    Skip,
    Abort,
}

/// Which side of a conflict to keep, in Git's `--ours`/`--theirs` terms. During a
/// rebase Git swaps what they mean, so the UI labels them per operation.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ConflictSide {
    Ours,
    Theirs,
}

impl RepoState {
    /// Button labels for choosing a side, correct for this operation.
    pub(crate) fn side_labels(self) -> (&'static str, &'static str) {
        match self {
            // The branch being rebased onto is "ours"; your replayed commit is "theirs".
            Self::Rebase => ("Use upstream version", "Use your commit's version"),
            _ => ("Use current branch version", "Use incoming version"),
        }
    }

    pub(crate) fn label(self) -> Option<&'static str> {
        match self {
            Self::Clean => None,
            Self::Merge => Some("Merging"),
            Self::Rebase => Some("Rebasing"),
            Self::CherryPick => Some("Cherry-picking"),
            Self::Revert => Some("Reverting"),
        }
    }
}

#[derive(Clone, Debug, Default)]
pub(crate) struct GitSnapshot {
    pub(crate) root: PathBuf,
    /// This worktree's git directory, and the directory holding the shared
    /// objects and refs. They differ for a linked worktree.
    pub(crate) git_dir: PathBuf,
    pub(crate) common_dir: PathBuf,
    /// Display label for the header; derived from `head`.
    pub(crate) branch: String,
    pub(crate) head: GitHead,
    /// Full id of the checked-out commit; `None` before the first one.
    pub(crate) head_commit: Option<String>,
    pub(crate) upstream: Option<GitUpstream>,
    pub(crate) state: RepoState,
    pub(crate) remotes: Vec<GitRemote>,
    /// Subject of the latest commit, shown as context when amending.
    pub(crate) last_commit: Option<String>,
    pub(crate) changes: Vec<GitChange>,
    /// Lines added and removed since the last commit, where they are known.
    pub(crate) line_counts: std::collections::BTreeMap<PathBuf, LineCounts>,
}

/// A local or remote-tracking branch for the branch picker.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct GitBranch {
    /// Short name: `feature/x` for a local branch, `origin/feature/x` for a remote one.
    pub(crate) name: String,
    pub(crate) remote: bool,
    pub(crate) current: bool,
    pub(crate) upstream: Option<String>,
    /// Another worktree that has this branch checked out, if any.
    pub(crate) checked_out_at: Option<PathBuf>,
    /// The commit the branch points at.
    pub(crate) commit: String,
}

/// One entry of the stash list, identified by its commit so an index shift
/// from another stash operation cannot redirect an action.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct GitStash {
    pub(crate) id: String,
    pub(crate) index: usize,
    pub(crate) message: String,
}

/// One commit of the log, identified by its full object id.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct GitCommit {
    pub(crate) id: String,
    pub(crate) parents: Vec<String>,
    pub(crate) author: String,
    /// Author date, seconds since the Unix epoch.
    pub(crate) time: i64,
    /// Branch, tag and HEAD decorations such as `HEAD -> main` or `tag: v1`.
    pub(crate) refs: Vec<String>,
    pub(crate) subject: String,
}

/// Fewest recent commits listed in the sidebar, when there are that many.
pub(crate) const RECENT_COMMITS: usize = 8;

/// Most commits listed per direction in the sidebar's Outgoing/Incoming lists.
pub(crate) const SYNC_LIMIT: usize = 50;

/// Commits that differ between a branch and its upstream.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct SyncCommits {
    pub(crate) outgoing: Vec<GitCommit>,
    pub(crate) incoming: Vec<GitCommit>,
}

/// What the history list is filtered by. Empty fields mean "no filter".
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct GitLogQuery {
    /// Matches commit messages, or a commit id when it is one.
    pub(crate) text: String,
    pub(crate) author: String,
    /// A repository-relative file whose history (following renames) to show.
    pub(crate) path: Option<String>,
    /// A branch or tag name to start from instead of HEAD.
    pub(crate) reference: Option<String>,
}

/// One line of `git blame`: the commit that last changed it.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct GitBlameLine {
    /// Full commit id; all zeros for a line not committed yet.
    pub(crate) commit: String,
    pub(crate) author: String,
    pub(crate) time: i64,
    pub(crate) summary: String,
    pub(crate) text: String,
}

impl GitBlameLine {
    pub(crate) fn is_uncommitted(&self) -> bool {
        self.commit.bytes().all(|b| b == b'0')
    }
}

/// One page of history anchored to a fixed starting commit, so refs that move
/// between pages cannot duplicate or skip rows.
#[derive(Clone, Debug, Default)]
pub(crate) struct GitLogPage {
    pub(crate) anchor: String,
    pub(crate) commits: Vec<GitCommit>,
    pub(crate) has_more: bool,
}

/// Everything shown when a commit is selected.
#[derive(Clone, Debug, Default)]
pub(crate) struct GitCommitDetails {
    pub(crate) message: String,
    pub(crate) committer: String,
    pub(crate) committed: i64,
    /// Changed files against the chosen parent (the first by default).
    pub(crate) files: Vec<GitCommitFile>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct GitCommitFile {
    /// Git's status letter, with a similarity score for renames (`R100`).
    pub(crate) status: String,
    pub(crate) path: String,
    /// The previous path of a rename or copy.
    pub(crate) old_path: Option<String>,
}

impl GitCommitFile {
    pub(crate) fn label(&self) -> String {
        match &self.old_path {
            Some(old) => format!("{}  {old} -> {}", self.status, self.path),
            None => format!("{}  {}", self.status, self.path),
        }
    }
}

/// How far `git reset` moves things.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ResetMode {
    /// Move HEAD only; the index and files stay.
    Soft,
    /// Move HEAD and reset the index; files stay.
    Mixed,
    /// Move HEAD, the index and tracked files; uncommitted tracked changes are lost.
    Hard,
}

/// A history-changing action. Every commit is a full object id, so nothing the
/// user types is ever read as an option or a revision expression.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum HistoryAction {
    Merge {
        target: String,
        /// Always create a merge commit, even when a fast-forward is possible.
        no_ff: bool,
    },
    CherryPick {
        commit: String,
        /// 0-based parent to diff against when the commit is a merge.
        parent: Option<usize>,
    },
    Revert {
        commit: String,
        parent: Option<usize>,
    },
    Reset {
        target: String,
        mode: ResetMode,
        /// Keep the current tip reachable from a new `lumen-backup/...` branch.
        backup: bool,
    },
    /// Overwrite `branch` on `remote` only if it still points at `expected`.
    ForcePush {
        remote: String,
        branch: String,
        expected: String,
    },
}

/// What an action would do right now, and the HEAD it was computed against.
/// Applying with a different HEAD is refused as stale.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct HistoryPlan {
    pub(crate) head: String,
    pub(crate) lines: Vec<String>,
    pub(crate) warnings: Vec<String>,
    /// Set when the action cannot run (for example, nothing to merge).
    pub(crate) blocked: Option<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct GitTag {
    pub(crate) name: String,
    /// The commit the tag points at.
    pub(crate) commit: String,
    pub(crate) annotated: bool,
    /// The tag message's first line, for annotated tags.
    pub(crate) message: String,
}

/// A configured remote. Fetch and push URLs are kept apart because they may
/// differ; both have embedded credentials removed for display.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct GitRemote {
    pub(crate) name: String,
    pub(crate) fetch_url: String,
    pub(crate) push_url: Option<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum DiffSide {
    Staged,
    Working,
    Untracked,
}

#[derive(Clone, Debug)]
pub(crate) struct GitComparison {
    pub(crate) base: String,
    pub(crate) changed: Option<String>,
    pub(crate) old_lines: BTreeSet<usize>,
    pub(crate) new_lines: BTreeSet<usize>,
    pub(crate) hunks: Vec<GitHunk>,
}

#[derive(Clone, Debug)]
pub(crate) struct GitHunk {
    pub(crate) header: String,
    /// The exact patch text the user was shown. Staging verifies it against a
    /// fresh diff so an external edit cannot redirect the action to other text.
    pub(crate) patch: String,
}

/// `fs::canonicalize` without Windows' `\\?\` verbatim prefix, so paths compare
/// equal to the ones Git reports (`C:/dir`) and display normally.
pub(crate) fn canonical_path(path: &Path) -> Option<PathBuf> {
    let canonical = fs::canonicalize(path).ok()?;
    #[cfg(windows)]
    {
        let text = canonical.to_string_lossy();
        if let Some(plain) = text.strip_prefix(r"\\?\")
            && plain.as_bytes().get(1) == Some(&b':')
        {
            return Some(PathBuf::from(plain));
        }
    }
    Some(canonical)
}

/// Directory names never searched for nested repositories.
const SKIPPED_DIRECTORIES: &[&str] = &["node_modules", "target", "vendor", "dist", "build"];
const MAX_DISCOVERY_DEPTH: usize = 4;
const MAX_DISCOVERY_DIRECTORIES: usize = 5000;

pub(crate) trait SourceControlService: Send + Sync {
    /// Every repository root relevant to the opened folder: the repository that
    /// contains it (if any) plus nested repositories found by a bounded walk.
    fn discover(&self, workspace: &Path) -> Result<Vec<PathBuf>, String>;
    fn snapshot(&self, workspace: &Path) -> Result<Option<GitSnapshot>, String>;
    fn diff(&self, root: &Path, path: &Path, side: DiffSide) -> Result<String, String>;
    fn comparison(&self, root: &Path, path: &Path, side: DiffSide)
    -> Result<GitComparison, String>;
    fn stage(&self, root: &Path, paths: &[PathBuf]) -> Result<(), String>;
    fn unstage(&self, root: &Path, paths: &[PathBuf]) -> Result<(), String>;
    /// Restore tracked paths and their index entries from HEAD. Deliberately
    /// excludes untracked files: source control must never emulate `git clean`.
    fn revert(&self, root: &Path, paths: &[PathBuf]) -> Result<(), String>;
    /// `revert`, keeping what the files were when they are small, plain files.
    fn revert_with_backup(
        &self,
        root: &Path,
        paths: &[PathBuf],
    ) -> Result<Option<DiscardBackup>, String>;
    /// Puts discarded files back unless one has changed since.
    fn restore_discarded(&self, root: &Path, backup: &DiscardBackup) -> Result<(), String>;
    fn commit(&self, root: &Path, message: &str, amend: bool) -> Result<(), String>;
    /// The current commit, when taking it back can be offered.
    fn undoable_commit(&self, root: &Path) -> Option<UndoableCommit>;
    /// Takes that commit off its branch and keeps its changes staged, unless the
    /// branch has moved or it was pushed.
    fn undo_commit(&self, root: &Path, commit: &UndoableCommit) -> Result<(), String>;
    fn pull(&self, root: &Path) -> Result<(), String>;
    fn push(&self, root: &Path) -> Result<(), String>;
    fn branches(&self, root: &Path) -> Result<Vec<GitBranch>, String>;
    /// Switches to a local branch, or creates a tracking branch for a remote one.
    fn switch_branch(&self, root: &Path, name: &str, remote: bool) -> Result<(), String>;
    fn create_branch(&self, root: &Path, name: &str) -> Result<(), String>;
    fn rename_branch(&self, root: &Path, from: &str, to: &str) -> Result<(), String>;
    /// Deletes a fully merged local branch (`git branch -d`); never forces.
    fn delete_branch(&self, root: &Path, name: &str) -> Result<(), String>;
    /// Continues, skips or aborts the in-progress operation. Invalid combinations
    /// (for example skipping a merge) are refused before Git runs.
    fn operation(
        &self,
        root: &Path,
        state: RepoState,
        action: OperationAction,
    ) -> Result<(), String>;
    /// Resolves one conflicted path by keeping a side and staging the result.
    fn resolve_conflict(
        &self,
        root: &Path,
        change: &GitChange,
        side: ConflictSide,
    ) -> Result<(), String>;
    /// Blame for the saved contents of `path` (relative to `root`), line by line.
    fn blame(&self, root: &Path, path: &str) -> Result<Vec<GitBlameLine>, String>;
    /// The text of `path` in `commit`, or `None` when it is not a text file there.
    fn committed_text(
        &self,
        root: &Path,
        path: &str,
        commit: &str,
    ) -> Result<Option<String>, String>;
    /// What `action` would do against the current repository state.
    fn plan_history_action(
        &self,
        root: &Path,
        action: &HistoryAction,
    ) -> Result<HistoryPlan, String>;
    /// Runs `action` only if HEAD is still `plan_head`. A conflict stops the
    /// operation in its in-progress state; nothing is retried or forced.
    fn apply_history_action(
        &self,
        root: &Path,
        action: &HistoryAction,
        plan_head: &str,
    ) -> Result<(), String>;
    fn tags(&self, root: &Path) -> Result<Vec<GitTag>, String>;
    /// Creates a lightweight tag, or an annotated one when `message` is given.
    fn create_tag(
        &self,
        root: &Path,
        name: &str,
        commit: &str,
        message: Option<&str>,
    ) -> Result<(), String>;
    fn delete_tag(&self, root: &Path, name: &str) -> Result<(), String>;
    /// Pushes one tag to an explicitly chosen remote.
    fn push_tag(&self, root: &Path, remote: &str, name: &str) -> Result<(), String>;
    /// The object id `branch` currently has on `remote`, or `None` if absent.
    fn remote_branch_tip(
        &self,
        root: &Path,
        remote: &str,
        branch: &str,
    ) -> Result<Option<String>, String>;
    /// Branch and tag names usable as a history starting point.
    fn history_refs(&self, root: &Path) -> Result<Vec<String>, String>;
    /// `limit` commits starting `skip` rows after `anchor` (`None` starts at HEAD
    /// or the query's reference and returns the resolved anchor for later pages).
    fn log(
        &self,
        root: &Path,
        query: &GitLogQuery,
        anchor: Option<&str>,
        skip: usize,
        limit: usize,
    ) -> Result<GitLogPage, String>;
    /// Details of commit `id`, with files compared against parent number
    /// `parent` (0-based; ignored for a root commit).
    fn commit_details(
        &self,
        root: &Path,
        id: &str,
        parent: usize,
    ) -> Result<GitCommitDetails, String>;
    /// A read-only before/after comparison of one file of a commit, against the
    /// same parent that `commit_details` used. Never touches the worktree.
    fn commit_comparison(
        &self,
        root: &Path,
        id: &str,
        parent: usize,
        file: &GitCommitFile,
    ) -> Result<GitComparison, String>;
    fn stashes(&self, root: &Path) -> Result<Vec<GitStash>, String>;
    /// Commits only on this branch (`outgoing`) and only on its upstream
    /// (`incoming`), newest first and bounded; empty without an upstream.
    fn sync_commits(&self, root: &Path) -> Result<SyncCommits, String>;
    /// Changed files of a stash as `(status, path)` pairs.
    fn stash_files(&self, root: &Path, id: &str) -> Result<Vec<(String, String)>, String>;
    fn stash_push(&self, root: &Path, message: &str, include_untracked: bool)
    -> Result<(), String>;
    /// Applies (and with `pop` removes after success) the stash with commit `id`.
    /// A stash that conflicts stays in the list.
    fn stash_apply(
        &self,
        root: &Path,
        id: &str,
        restore_index: bool,
        pop: bool,
    ) -> Result<(), String>;
    fn stash_drop(&self, root: &Path, id: &str) -> Result<(), String>;
    /// Fetches every remote and prunes deleted remote branches.
    fn fetch(&self, root: &Path) -> Result<(), String>;
    /// Pushes `branch` to `remote` and records it as the upstream.
    fn publish(&self, root: &Path, remote: &str, branch: &str) -> Result<(), String>;
    /// Clones `url` into the not-yet-existing `target`, reporting Git's progress
    /// lines. Setting `cancel` stops it. On cancellation or failure the
    /// partially created `target` is removed; it is only ever removed because
    /// this call verified it did not exist beforehand.
    fn clone_repository(
        &self,
        url: &str,
        target: &Path,
        cancel: &std::sync::atomic::AtomicBool,
        progress: &dyn Fn(String),
    ) -> Result<(), String>;
    /// Creates a repository in `directory` with an explicit initial branch.
    fn init(&self, directory: &Path, initial_branch: &str) -> Result<(), String>;
    fn stage_hunk(
        &self,
        root: &Path,
        path: &Path,
        hunk: usize,
        expected_patch: &str,
    ) -> Result<(), String>;
}

mod line_counts;
mod undo;
pub(crate) use line_counts::LineCounts;
pub(crate) use undo::{DiscardBackup, UndoableCommit};

pub(crate) struct LocalGit;

/// Parses `git log -z --format=%H %P %an %at %D %s` (fields joined by 0x1f).
fn parse_commits(text: &str) -> Vec<GitCommit> {
    text.split('\0')
        .filter(|record| !record.is_empty())
        .filter_map(|record| {
            let mut fields = record.split('\x1f');
            let id = fields.next()?.to_owned();
            let parents = fields
                .next()?
                .split_whitespace()
                .map(str::to_owned)
                .collect();
            let author = fields.next()?.to_owned();
            let time = fields.next()?.parse().ok()?;
            let refs = fields
                .next()?
                .split(", ")
                .filter(|name| !name.is_empty())
                .map(str::to_owned)
                .collect();
            let subject = fields.next()?.to_owned();
            Some(GitCommit {
                id,
                parents,
                author,
                time,
                refs,
                subject,
            })
        })
        .collect()
}

impl SourceControlService for LocalGit {
    fn discover(&self, workspace: &Path) -> Result<Vec<PathBuf>, String> {
        let mut roots = Vec::new();
        let enclosing = git_command(workspace)
            .args(["rev-parse", "--show-toplevel"])
            .output()
            .map_err(|error| format!("Could not start Git: {error}"))?;
        if enclosing.status.success() {
            let path = String::from_utf8(enclosing.stdout)
                .map_err(|_| "Git repository path is not UTF-8".to_owned())?;
            roots.push(PathBuf::from(path.trim_end_matches(['\r', '\n'])));
        }
        // Nested repositories never traverse symlinks and skip generated trees.
        let mut pending = vec![(workspace.to_path_buf(), 0usize)];
        let mut visited = 0;
        while let Some((directory, depth)) = pending.pop() {
            visited += 1;
            if visited > MAX_DISCOVERY_DIRECTORIES {
                break;
            }
            let Ok(entries) = fs::read_dir(&directory) else {
                continue;
            };
            for entry in entries.flatten() {
                let Ok(kind) = entry.file_type() else {
                    continue;
                };
                let name = entry.file_name();
                let name = name.to_string_lossy();
                if name == ".git" {
                    // A `.git` directory or file marks a worktree root.
                    if let Some(top) = canonical_path(&directory)
                        && directory != workspace
                    {
                        roots.push(top);
                    }
                } else if kind.is_dir()
                    && depth < MAX_DISCOVERY_DEPTH
                    && !name.starts_with('.')
                    && !SKIPPED_DIRECTORIES.contains(&name.as_ref())
                {
                    pending.push((entry.path(), depth + 1));
                }
            }
        }
        roots.sort();
        roots.dedup();
        Ok(roots)
    }

    fn snapshot(&self, workspace: &Path) -> Result<Option<GitSnapshot>, String> {
        let root = git_command(workspace)
            .args(["rev-parse", "--show-toplevel"])
            .output()
            .map_err(|error| format!("Could not start Git: {error}"))?;
        if !root.status.success() {
            return Ok(None);
        }
        let root = String::from_utf8(root.stdout)
            .map_err(|_| "Git repository path is not UTF-8".to_owned())?;
        let root = PathBuf::from(root.trim_end_matches(['\r', '\n']));
        let status = git_command(&root)
            .args([
                "--no-optional-locks",
                "status",
                "--porcelain=v2",
                "--branch",
                "-z",
                "--untracked-files=normal",
            ])
            .output()
            .map_err(|error| format!("Could not read Git status: {error}"))?;
        if !status.status.success() {
            return Err("Git status failed; check repository access".into());
        }
        let parsed = parse_status(&status.stdout)?;
        let branch = match &parsed.head {
            GitHead::Attached(name) => name.clone(),
            GitHead::Unborn(name) => format!("{name} (no commits yet)"),
            GitHead::Detached(oid) => format!("Detached HEAD at {}", &oid[..oid.len().min(7)]),
            GitHead::Unknown => "Detached HEAD".into(),
        };
        let (git_dir, common_dir) = git_directories(&root);
        let remotes = read_remotes(&root);
        let last_commit = last_commit_subject(&root);
        let unborn = matches!(parsed.head, GitHead::Unborn(_));
        let line_counts = line_counts::read(&root, unborn, &parsed.changes);
        Ok(Some(GitSnapshot {
            remotes,
            last_commit,
            state: repo_state(&git_dir),
            git_dir,
            common_dir,
            root,
            branch,
            head: parsed.head,
            head_commit: parsed.commit,
            upstream: parsed.upstream,
            changes: parsed.changes,
            line_counts,
        }))
    }

    fn diff(&self, root: &Path, path: &Path, side: DiffSide) -> Result<String, String> {
        let relative = path
            .strip_prefix(root)
            .map_err(|_| "Diff target is outside the repository".to_owned())?;
        if relative.as_os_str().is_empty()
            || !relative
                .components()
                .all(|component| matches!(component, Component::Normal(_)))
        {
            return Err("Diff target is not a repository file".into());
        }
        if side == DiffSide::Untracked {
            return untracked_preview(root, path, relative);
        }
        let mut command = git_command(root);
        command.args([
            "--no-optional-locks",
            "diff",
            "--no-ext-diff",
            "--no-textconv",
            "--no-color",
            "--unified=3",
        ]);
        if side == DiffSide::Staged {
            command.arg("--cached");
        }
        let mut child = command
            .arg("--")
            .arg(relative)
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .map_err(|error| format!("Could not start Git diff: {error}"))?;
        let mut bytes = Vec::new();
        if let Err(error) = child
            .stdout
            .take()
            .expect("piped stdout")
            .take(MAX_DIFF_BYTES + 1)
            .read_to_end(&mut bytes)
        {
            let _ = child.kill();
            let _ = child.wait();
            return Err(format!("Could not read Git diff: {error}"));
        }
        if bytes.len() as u64 > MAX_DIFF_BYTES {
            let _ = child.kill();
            let _ = child.wait();
            return Err("Diff exceeds the 256 KiB preview limit".into());
        }
        if !child
            .wait()
            .map_err(|error| format!("Could not finish Git diff: {error}"))?
            .success()
        {
            return Err("Git diff failed; refresh repository status".into());
        }
        String::from_utf8(bytes).map_err(|_| "Diff is not UTF-8 text".into())
    }

    fn comparison(
        &self,
        root: &Path,
        path: &Path,
        side: DiffSide,
    ) -> Result<GitComparison, String> {
        let relative = path
            .strip_prefix(root)
            .map_err(|_| "Diff target is outside the repository".to_owned())?;
        if relative.as_os_str().is_empty()
            || !relative
                .components()
                .all(|component| matches!(component, Component::Normal(_)))
        {
            return Err("Diff target is not a repository file".into());
        }
        let patch = self.diff(root, path, side)?;
        let name = relative
            .to_str()
            .ok_or_else(|| "Diff path is not UTF-8".to_owned())?;
        let base = match side {
            DiffSide::Untracked => String::new(),
            DiffSide::Working => read_git_blob(root, &format!(":{name}"))?,
            DiffSide::Staged => read_git_blob(root, &format!("HEAD:{name}"))?,
        };
        let changed = Some(match side {
            DiffSide::Staged => read_git_blob(root, &format!(":{name}"))?,
            DiffSide::Working | DiffSide::Untracked => read_worktree_text(path)?,
        });
        let (old_lines, new_lines) = changed_lines(&patch);
        Ok(GitComparison {
            base,
            changed,
            old_lines,
            new_lines,
            hunks: patch_hunks(&patch)
                .into_iter()
                .map(|patch| GitHunk {
                    header: patch
                        .lines()
                        .find(|line| line.starts_with("@@"))
                        .unwrap_or_default()
                        .to_owned(),
                    patch,
                })
                .collect(),
        })
    }

    fn stage(&self, root: &Path, paths: &[PathBuf]) -> Result<(), String> {
        git_paths(root, ["add", "--"], paths, "stage")
    }

    fn unstage(&self, root: &Path, paths: &[PathBuf]) -> Result<(), String> {
        let head = git_command(root)
            .args(["rev-parse", "--verify", "HEAD"])
            .output()
            .map_err(|error| format!("Could not inspect Git HEAD: {error}"))?;
        if head.status.success() {
            git_paths(root, ["restore", "--staged", "--"], paths, "unstage")
        } else {
            // An unborn repository has no HEAD for `restore --staged` to name.
            // Drop only the index entries and leave worktree files untouched.
            git_paths(root, ["rm", "--cached", "-f", "--"], paths, "unstage")
        }
    }

    fn revert(&self, root: &Path, paths: &[PathBuf]) -> Result<(), String> {
        git_paths(
            root,
            ["restore", "--source=HEAD", "--staged", "--worktree", "--"],
            paths,
            "discard changes to",
        )
    }

    fn revert_with_backup(
        &self,
        root: &Path,
        paths: &[PathBuf],
    ) -> Result<Option<DiscardBackup>, String> {
        undo::revert_with_backup(root, paths)
    }

    fn restore_discarded(&self, root: &Path, backup: &DiscardBackup) -> Result<(), String> {
        undo::restore_discarded(root, backup)
    }

    fn undoable_commit(&self, root: &Path) -> Option<UndoableCommit> {
        undo::undoable_commit(root)
    }

    fn undo_commit(&self, root: &Path, commit: &UndoableCommit) -> Result<(), String> {
        undo::undo_commit(root, commit)
    }

    fn commit(&self, root: &Path, message: &str, amend: bool) -> Result<(), String> {
        let message = message.trim();
        if message.is_empty() && !amend {
            return Err("Enter a commit message".into());
        }
        let mut command = git_command(root);
        command.args(["--no-optional-locks", "commit"]);
        if amend {
            command.arg("--amend");
            if message.is_empty() {
                command.arg("--no-edit");
            } else {
                command.args(["-m", message]);
            }
        } else {
            command.args(["-m", message]);
        }
        let output = command
            .output()
            .map_err(|error| format!("Could not start Git commit: {error}"))?;
        if output.status.success() {
            Ok(())
        } else {
            // Hooks may report their reason on either stream.
            let mut detail = output.stderr;
            detail.extend_from_slice(&output.stdout);
            Err(git_failure("Git commit failed", &detail))
        }
    }

    fn pull(&self, root: &Path) -> Result<(), String> {
        git_run(root, ["pull", "--ff-only"], "pull")
    }

    fn push(&self, root: &Path) -> Result<(), String> {
        git_run(root, ["push"], "push")
    }

    fn branches(&self, root: &Path) -> Result<Vec<GitBranch>, String> {
        let output = git_command(root)
            .args([
                "--no-optional-locks",
                "for-each-ref",
                "--format=%(refname)%00%(upstream:short)%00%(HEAD)%00%(worktreepath)%00%(objectname)",
                "refs/heads",
                "refs/remotes",
            ])
            .output()
            .map_err(|error| format!("Could not list branches: {error}"))?;
        if !output.status.success() {
            return Err(git_failure("Could not list branches", &output.stderr));
        }
        let own_root = canonical_path(root);
        let mut branches = Vec::new();
        for line in String::from_utf8_lossy(&output.stdout).lines() {
            let mut fields = line.split('\0');
            let (Some(refname), Some(upstream), Some(head), Some(worktree), Some(commit)) = (
                fields.next(),
                fields.next(),
                fields.next(),
                fields.next(),
                fields.next(),
            ) else {
                continue;
            };
            let (name, remote) = if let Some(name) = refname.strip_prefix("refs/heads/") {
                (name, false)
            } else if let Some(name) = refname.strip_prefix("refs/remotes/") {
                // `origin/HEAD` is a pointer, not a branch to switch to.
                if name.ends_with("/HEAD") {
                    continue;
                }
                (name, true)
            } else {
                continue;
            };
            let worktree = (!worktree.is_empty())
                .then(|| PathBuf::from(worktree))
                .filter(|path| canonical_path(path) != own_root);
            branches.push(GitBranch {
                name: name.to_owned(),
                remote,
                current: head == "*",
                upstream: (!upstream.is_empty()).then(|| upstream.to_owned()),
                checked_out_at: worktree,
                commit: commit.to_owned(),
            });
        }
        Ok(branches)
    }

    fn switch_branch(&self, root: &Path, name: &str, remote: bool) -> Result<(), String> {
        check_branch_name(root, name, remote)?;
        if remote {
            git_run(root, ["switch", "--track", name], "switch")
        } else {
            git_run(root, ["switch", name], "switch")
        }
    }

    fn create_branch(&self, root: &Path, name: &str) -> Result<(), String> {
        check_branch_name(root, name, false)?;
        git_run(root, ["switch", "--create", name], "create branch")
    }

    fn rename_branch(&self, root: &Path, from: &str, to: &str) -> Result<(), String> {
        check_branch_name(root, from, false)?;
        check_branch_name(root, to, false)?;
        git_run(root, ["branch", "--move", from, to], "rename branch")
    }

    fn delete_branch(&self, root: &Path, name: &str) -> Result<(), String> {
        check_branch_name(root, name, false)?;
        git_run(root, ["branch", "--delete", name], "delete branch")
    }

    fn operation(
        &self,
        root: &Path,
        state: RepoState,
        action: OperationAction,
    ) -> Result<(), String> {
        let command = match state {
            RepoState::Clean => {
                return Err("No merge, rebase, cherry-pick or revert is in progress".into());
            }
            RepoState::Merge => "merge",
            RepoState::Rebase => "rebase",
            RepoState::CherryPick => "cherry-pick",
            RepoState::Revert => "revert",
        };
        match (state, action) {
            (RepoState::Merge, OperationAction::Skip) => {
                Err("A merge cannot be skipped; abort it or resolve the conflicts".into())
            }
            // Finishing a merge is an ordinary commit that reuses the prepared message.
            (RepoState::Merge, OperationAction::Continue) => {
                git_run(root, ["commit", "--no-edit"], "merge commit")
            }
            (_, OperationAction::Continue) => git_run(
                root,
                [command, "--continue"],
                &format!("{command} continue"),
            ),
            (_, OperationAction::Skip) => {
                git_run(root, [command, "--skip"], &format!("{command} skip"))
            }
            (_, OperationAction::Abort) => {
                git_run(root, [command, "--abort"], &format!("{command} abort"))
            }
        }
    }

    fn resolve_conflict(
        &self,
        root: &Path,
        change: &GitChange,
        side: ConflictSide,
    ) -> Result<(), String> {
        if !change.is_conflict() {
            return Err("That file is not in conflict".into());
        }
        let paths = [change.path.clone()];
        // The chosen side may not have the file at all (deleted or never added).
        let xy = (change.index, change.worktree);
        let absent = match side {
            ConflictSide::Ours => matches!(xy, ('D', 'D') | ('D', 'U') | ('U', 'A')),
            ConflictSide::Theirs => matches!(xy, ('D', 'D') | ('U', 'D') | ('A', 'U')),
        };
        if absent {
            return git_paths(
                root,
                ["rm", "--quiet", "--"],
                &paths,
                "remove the conflicted file",
            );
        }
        let flag = match side {
            ConflictSide::Ours => "--ours",
            ConflictSide::Theirs => "--theirs",
        };
        match flag {
            "--ours" => git_paths(
                root,
                ["checkout", "--ours", "--"],
                &paths,
                "take our version of",
            )?,
            _ => git_paths(
                root,
                ["checkout", "--theirs", "--"],
                &paths,
                "take their version of",
            )?,
        }
        git_paths(root, ["add", "--"], &paths, "stage")
    }

    fn blame(&self, root: &Path, path: &str) -> Result<Vec<GitBlameLine>, String> {
        let relative = Path::new(path);
        if path.is_empty()
            || !relative
                .components()
                .all(|component| matches!(component, Component::Normal(_)))
        {
            return Err("Blame target is not a repository file".into());
        }
        let metadata = fs::symlink_metadata(root.join(relative))
            .map_err(|error| format!("Could not read {path}: {error}"))?;
        if !metadata.is_file() {
            return Err("Blame needs a regular file".into());
        }
        if metadata.len() > MAX_BLAME_BYTES {
            return Err("This file is too large to blame".into());
        }
        let output = git_command(root)
            .args(["--no-optional-locks", "blame", "--porcelain", "--"])
            .arg(path)
            .output()
            .map_err(|error| format!("Could not start Git blame: {error}"))?;
        if !output.status.success() {
            return Err(git_failure("Git blame failed", &output.stderr));
        }
        parse_blame(&String::from_utf8_lossy(&output.stdout))
    }

    fn committed_text(
        &self,
        root: &Path,
        path: &str,
        commit: &str,
    ) -> Result<Option<String>, String> {
        if path.is_empty() || !commit.bytes().all(|byte| byte.is_ascii_hexdigit()) {
            return Err("Committed file is not a repository file".into());
        }
        let mut child = git_command(root)
            .args(["--no-optional-locks", "show", &format!("{commit}:{path}")])
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .map_err(|error| format!("Could not start Git content read: {error}"))?;
        let mut bytes = Vec::new();
        let read = child
            .stdout
            .take()
            .expect("piped stdout")
            .take(MAX_COMMITTED_BYTES + 1)
            .read_to_end(&mut bytes);
        if read.is_err() || bytes.len() as u64 > MAX_COMMITTED_BYTES {
            let _ = child.kill();
            let _ = child.wait();
            return Err("Could not read the committed file".into());
        }
        let status = child
            .wait()
            .map_err(|error| format!("Could not finish Git content read: {error}"))?;
        Ok(status
            .success()
            .then(|| String::from_utf8(bytes).ok())
            .flatten())
    }

    fn plan_history_action(
        &self,
        root: &Path,
        action: &HistoryAction,
    ) -> Result<HistoryPlan, String> {
        let head = rev_parse(root, "HEAD^{commit}")
            .ok_or_else(|| "Make a first commit before changing history".to_owned())?;
        let short = |id: &str| id[..id.len().min(7)].to_owned();
        let subject_of = |id: &str| {
            git_command(root)
                .args(["--no-optional-locks", "log", "-1", "--format=%s", id, "--"])
                .output()
                .ok()
                .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_owned())
                .unwrap_or_default()
        };
        let mut plan = HistoryPlan {
            head: head.clone(),
            ..Default::default()
        };
        match action {
            HistoryAction::Merge { target, no_ff } => {
                check_commit(root, target)?;
                let incoming = rev_count(root, &format!("{head}..{target}"))?;
                let behind = rev_count(root, &format!("{target}..{head}"))?;
                if incoming == 0 {
                    plan.blocked = Some("Already up to date: nothing to merge".into());
                }
                plan.lines.push(format!(
                    "Merge {} (\"{}\") into the current branch",
                    short(target),
                    subject_of(target)
                ));
                plan.lines
                    .push(format!("{incoming} commit(s) will be added"));
                if behind == 0 && !no_ff {
                    plan.lines
                        .push("The branch fast-forwards; no merge commit is created".into());
                } else {
                    plan.lines.push("A merge commit is created".into());
                    plan.warnings
                        .push("Conflicts stop the merge so you can resolve or abort it".into());
                }
            }
            HistoryAction::CherryPick { commit, parent }
            | HistoryAction::Revert { commit, parent } => {
                check_commit(root, commit)?;
                let parents = commit_parent_count(root, commit)?;
                if parents > 1 && parent.is_none() {
                    plan.blocked =
                        Some("This is a merge commit: choose which parent to use".into());
                }
                if parent.is_some_and(|p| p >= parents.max(1)) {
                    plan.blocked = Some("That parent does not exist".into());
                }
                let verb = if matches!(action, HistoryAction::Revert { .. }) {
                    "Create a new commit that undoes"
                } else {
                    "Apply the changes of"
                };
                plan.lines.push(format!(
                    "{verb} {} (\"{}\") on top of the current branch",
                    short(commit),
                    subject_of(commit)
                ));
                let is_ancestor = git_command(root)
                    .args(["merge-base", "--is-ancestor", commit, &head])
                    .output()
                    .is_ok_and(|o| o.status.success());
                if is_ancestor && matches!(action, HistoryAction::CherryPick { .. }) {
                    plan.warnings
                        .push("This commit is already in the current history".into());
                }
                plan.warnings.push(
                    "Conflicts stop the operation so you can resolve, skip or abort it".into(),
                );
            }
            HistoryAction::Reset {
                target,
                mode,
                backup,
            } => {
                check_commit(root, target)?;
                let lost = rev_count(root, &format!("{target}..{head}"))?;
                plan.lines.push(format!(
                    "Move the current branch from {} to {} (\"{}\")",
                    short(&head),
                    short(target),
                    subject_of(target)
                ));
                plan.lines.push(
                    match mode {
                        ResetMode::Soft => "Soft: the index and your files stay as they are",
                        ResetMode::Mixed => "Mixed: staged changes become unstaged; files stay",
                        ResetMode::Hard => {
                            "Hard: the index and tracked files are reset to that commit"
                        }
                    }
                    .into(),
                );
                if lost > 0 {
                    plan.warnings
                        .push(format!("{lost} commit(s) will no longer be on this branch"));
                    if *backup {
                        plan.lines
                            .push("A lumen-backup/... branch keeps the current tip".into());
                    } else {
                        plan.warnings.push(
                            "No backup branch: recover them only through `git reflog`".into(),
                        );
                    }
                }
                if *mode == ResetMode::Hard {
                    let changed = tracked_change_count(root);
                    if changed > 0 {
                        plan.warnings.push(format!(
                            "Uncommitted changes to {changed} tracked file(s) are discarded and cannot be recovered"
                        ));
                    }
                    plan.warnings.push("Untracked files are kept".into());
                }
                if target == &head && *mode != ResetMode::Hard {
                    plan.blocked = Some("The branch already points at that commit".into());
                }
            }
            HistoryAction::ForcePush {
                remote,
                branch,
                expected,
            } => {
                check_remote(root, remote)?;
                check_branch_name(root, branch, false)?;
                check_object_id(expected)?;
                let local = rev_parse(root, &format!("refs/heads/{branch}^{{commit}}"))
                    .ok_or_else(|| format!("{branch} is not a local branch"))?;
                plan.head = head;
                plan.lines.push(format!(
                    "Force {branch} on {remote} from {} to {}",
                    short(expected),
                    short(&local)
                ));
                match rev_count(root, &format!("{local}..{expected}")) {
                    Ok(lost) => plan.warnings.push(format!(
                        "{lost} commit(s) on the remote will be overwritten"
                    )),
                    Err(_) => {
                        plan.blocked = Some(
                            "The remote's current commit is not in this repository; fetch first"
                                .into(),
                        );
                    }
                }
                plan.warnings.push(
                    "The push is refused if the remote branch moved since this was shown".into(),
                );
            }
        }
        Ok(plan)
    }

    fn apply_history_action(
        &self,
        root: &Path,
        action: &HistoryAction,
        plan_head: &str,
    ) -> Result<(), String> {
        let current = rev_parse(root, "HEAD^{commit}").unwrap_or_default();
        if current != plan_head {
            return Err("The repository changed since this was shown; review it again".into());
        }
        let blocked = self.plan_history_action(root, action)?.blocked;
        if let Some(reason) = blocked {
            return Err(reason);
        }
        match action {
            HistoryAction::Merge { target, no_ff } => {
                let mut args = vec!["merge", "--no-edit"];
                args.push(if *no_ff { "--no-ff" } else { "--ff" });
                args.push(target);
                git_run_args(root, &args, "merge")
            }
            HistoryAction::CherryPick { commit, parent } => {
                let number = parent.map(|p| (p + 1).to_string());
                let mut args = vec!["cherry-pick"];
                if let Some(number) = &number {
                    args.extend(["-m", number]);
                }
                args.push(commit);
                git_run_args(root, &args, "cherry-pick")
            }
            HistoryAction::Revert { commit, parent } => {
                let number = parent.map(|p| (p + 1).to_string());
                let mut args = vec!["revert", "--no-edit"];
                if let Some(number) = &number {
                    args.extend(["-m", number]);
                }
                args.push(commit);
                git_run_args(root, &args, "revert")
            }
            HistoryAction::Reset {
                target,
                mode,
                backup,
            } => {
                let lost = rev_count(root, &format!("{target}..{current}"))?;
                if *backup && lost > 0 {
                    let name = format!(
                        "lumen-backup/{}-{}",
                        chrono::Utc::now().format("%Y%m%d-%H%M%S"),
                        &current[..7]
                    );
                    check_branch_name(root, &name, false)?;
                    git_run_args(
                        root,
                        &["branch", "--", &name, &current],
                        "create backup branch",
                    )?;
                }
                let flag = match mode {
                    ResetMode::Soft => "--soft",
                    ResetMode::Mixed => "--mixed",
                    ResetMode::Hard => "--hard",
                };
                git_run_args(root, &["reset", flag, target], "reset")
            }
            HistoryAction::ForcePush {
                remote,
                branch,
                expected,
            } => {
                let lease = format!("--force-with-lease=refs/heads/{branch}:{expected}");
                let refspec = format!("refs/heads/{branch}:refs/heads/{branch}");
                git_run_args(root, &["push", &lease, remote, &refspec], "force push")
            }
        }
    }

    fn tags(&self, root: &Path) -> Result<Vec<GitTag>, String> {
        let output = git_command(root)
            .args([
                "--no-optional-locks",
                "for-each-ref",
                "--sort=-creatordate",
                "--format=%(refname:strip=2)%00%(objecttype)%00%(*objectname)%00%(objectname)%00%(contents:subject)",
                "refs/tags",
            ])
            .output()
            .map_err(|error| format!("Could not list tags: {error}"))?;
        if !output.status.success() {
            return Err(git_failure("Could not list tags", &output.stderr));
        }
        Ok(String::from_utf8_lossy(&output.stdout)
            .lines()
            .filter_map(|line| {
                let mut f = line.split('\0');
                let name = f.next()?.to_owned();
                let kind = f.next()?;
                let peeled = f.next()?;
                let object = f.next()?;
                let subject = f.next().unwrap_or_default().to_owned();
                let annotated = kind == "tag";
                Some(GitTag {
                    name,
                    commit: if annotated { peeled } else { object }.to_owned(),
                    annotated,
                    message: if annotated { subject } else { String::new() },
                })
            })
            .collect())
    }

    fn create_tag(
        &self,
        root: &Path,
        name: &str,
        commit: &str,
        message: Option<&str>,
    ) -> Result<(), String> {
        check_tag_name(root, name)?;
        check_commit(root, commit)?;
        match message.map(str::trim).filter(|m| !m.is_empty()) {
            Some(message) => git_run_args(
                root,
                &[
                    "tag",
                    "--annotate",
                    "--message",
                    message,
                    "--",
                    name,
                    commit,
                ],
                "create tag",
            ),
            None => git_run_args(root, &["tag", "--", name, commit], "create tag"),
        }
    }

    fn delete_tag(&self, root: &Path, name: &str) -> Result<(), String> {
        check_tag_name(root, name)?;
        git_run_args(root, &["tag", "--delete", "--", name], "delete tag")
    }

    fn push_tag(&self, root: &Path, remote: &str, name: &str) -> Result<(), String> {
        check_remote(root, remote)?;
        check_tag_name(root, name)?;
        let refspec = format!("refs/tags/{name}:refs/tags/{name}");
        git_run_args(root, &["push", remote, &refspec], "push tag")
    }

    fn remote_branch_tip(
        &self,
        root: &Path,
        remote: &str,
        branch: &str,
    ) -> Result<Option<String>, String> {
        check_remote(root, remote)?;
        check_branch_name(root, branch, false)?;
        let output = git_command(root)
            .args(["--no-optional-locks", "ls-remote", "--heads", remote])
            .arg(format!("refs/heads/{branch}"))
            .env("GIT_TERMINAL_PROMPT", "0")
            .output()
            .map_err(|error| format!("Could not ask the remote: {error}"))?;
        if !output.status.success() {
            return Err(git_failure("Could not ask the remote", &output.stderr));
        }
        Ok(String::from_utf8_lossy(&output.stdout)
            .lines()
            .next()
            .and_then(|line| line.split_whitespace().next())
            .map(str::to_owned))
    }

    fn history_refs(&self, root: &Path) -> Result<Vec<String>, String> {
        let output = git_command(root)
            .args([
                "--no-optional-locks",
                "for-each-ref",
                "--format=%(refname)",
                "refs/heads",
                "refs/remotes",
                "refs/tags",
            ])
            .output()
            .map_err(|error| format!("Could not list references: {error}"))?;
        if !output.status.success() {
            return Err(git_failure("Could not list references", &output.stderr));
        }
        Ok(String::from_utf8_lossy(&output.stdout)
            .lines()
            .filter_map(|name| {
                name.strip_prefix("refs/heads/")
                    .or_else(|| name.strip_prefix("refs/remotes/"))
                    .or_else(|| name.strip_prefix("refs/tags/"))
            })
            .filter(|name| !name.ends_with("/HEAD"))
            .map(str::to_owned)
            .collect())
    }

    fn log(
        &self,
        root: &Path,
        query: &GitLogQuery,
        anchor: Option<&str>,
        skip: usize,
        limit: usize,
    ) -> Result<GitLogPage, String> {
        let resolve = |spec: &str| -> Option<String> {
            git_command(root)
                .args([
                    "--no-optional-locks",
                    "rev-parse",
                    "--verify",
                    "--quiet",
                    spec,
                ])
                .output()
                .ok()
                .filter(|output| output.status.success())
                .map(|output| String::from_utf8_lossy(&output.stdout).trim().to_owned())
        };
        let text = query.text.trim();
        // A pasted commit id shows just that commit.
        let by_id = (anchor.is_none()
            && (4..=64).contains(&text.len())
            && text.bytes().all(|b| b.is_ascii_hexdigit()))
        .then(|| resolve(&format!("{text}^{{commit}}")))
        .flatten();
        let anchor = match (anchor, &by_id) {
            (Some(anchor), _) => {
                check_object_id(anchor)?;
                anchor.to_owned()
            }
            (None, Some(id)) => id.clone(),
            (None, None) => {
                match query.reference.as_deref() {
                    Some(name) if name.starts_with('-') || name.is_empty() => {
                        return Err("Invalid branch or tag name".into());
                    }
                    Some(name) => ["refs/heads/", "refs/remotes/", "refs/tags/"]
                        .iter()
                        .find_map(|prefix| resolve(&format!("{prefix}{name}^{{commit}}")))
                        .ok_or_else(|| format!("{name} is not a branch or tag"))?,
                    None => match resolve("HEAD") {
                        Some(head) => head,
                        // An unborn branch has no history yet.
                        None => return Ok(GitLogPage::default()),
                    },
                }
            }
        };
        let mut command = git_command(root);
        command
            .args(["--no-optional-locks", "log", "--decorate=short", "-z"])
            .arg(format!("--skip={skip}"))
            .arg(format!("-n{}", if by_id.is_some() { 1 } else { limit + 1 }))
            .arg("--format=%H%x1f%P%x1f%an%x1f%at%x1f%D%x1f%s");
        if by_id.is_none() {
            command.args(["--fixed-strings", "--regexp-ignore-case"]);
            if !text.is_empty() {
                command.arg(format!("--grep={text}"));
            }
            if !query.author.trim().is_empty() {
                command.arg(format!("--author={}", query.author.trim()));
            }
            if query.path.is_some() {
                command.arg("--follow");
            }
        }
        command.arg(&anchor).arg("--");
        if let (Some(path), None) = (&query.path, &by_id) {
            let valid = !path.is_empty()
                && Path::new(path)
                    .components()
                    .all(|component| matches!(component, Component::Normal(_)));
            if !valid {
                return Err("History path is not a repository file".into());
            }
            command.arg(path);
        }
        let output = command
            .output()
            .map_err(|error| format!("Could not read history: {error}"))?;
        if !output.status.success() {
            return Err(git_failure("Could not read history", &output.stderr));
        }
        let mut commits = parse_commits(&String::from_utf8_lossy(&output.stdout));
        let has_more = commits.len() > limit;
        commits.truncate(limit);
        Ok(GitLogPage {
            anchor,
            commits,
            has_more,
        })
    }

    fn commit_details(
        &self,
        root: &Path,
        id: &str,
        parent: usize,
    ) -> Result<GitCommitDetails, String> {
        check_object_id(id)?;
        let meta = git_command(root)
            .args([
                "--no-optional-locks",
                "log",
                "-1",
                "--format=%cn%x1f%ct%x1f%B",
                id,
                "--",
            ])
            .output()
            .map_err(|error| format!("Could not read commit: {error}"))?;
        if !meta.status.success() {
            return Err(git_failure("Could not read commit", &meta.stderr));
        }
        let text = String::from_utf8_lossy(&meta.stdout).into_owned();
        let mut fields = text.splitn(3, '\x1f');
        let committer = fields.next().unwrap_or_default().to_owned();
        let committed = fields
            .next()
            .and_then(|t| t.parse().ok())
            .unwrap_or_default();
        let message = fields.next().unwrap_or_default().trim_end().to_owned();
        // Compare with the first parent; a root commit against the empty tree.
        let mut command = git_command(root);
        command.args([
            "--no-optional-locks",
            "diff-tree",
            "-r",
            "-z",
            "--name-status",
            "-M",
        ]);
        let parent = git_command(root)
            .args([
                "--no-optional-locks",
                "rev-parse",
                "--verify",
                "--quiet",
                &format!("{id}^{}", parent + 1),
            ])
            .output()
            .ok()
            .filter(|output| output.status.success())
            .map(|output| String::from_utf8_lossy(&output.stdout).trim().to_owned());
        match &parent {
            Some(parent) => command.arg(parent).arg(id),
            None => command.args(["--root", id]),
        };
        let diff = command
            .output()
            .map_err(|error| format!("Could not read commit files: {error}"))?;
        if !diff.status.success() {
            return Err(git_failure("Could not read commit files", &diff.stderr));
        }
        let text = String::from_utf8_lossy(&diff.stdout).into_owned();
        let mut parts = text.split('\0').filter(|part| !part.is_empty());
        let mut files = Vec::new();
        // A root commit's first record is the commit id itself.
        let mut first = parent.is_none();
        while let Some(status) = parts.next() {
            if first {
                first = false;
                if status.len() >= 40 && status.bytes().all(|b| b.is_ascii_hexdigit()) {
                    continue;
                }
            }
            let Some(path) = parts.next() else { break };
            if status.starts_with('R') || status.starts_with('C') {
                let Some(new) = parts.next() else { break };
                files.push(GitCommitFile {
                    status: status.to_owned(),
                    path: new.to_owned(),
                    old_path: Some(path.to_owned()),
                });
            } else {
                files.push(GitCommitFile {
                    status: status.to_owned(),
                    path: path.to_owned(),
                    old_path: None,
                });
            }
        }
        Ok(GitCommitDetails {
            message,
            committer,
            committed,
            files,
        })
    }

    fn commit_comparison(
        &self,
        root: &Path,
        id: &str,
        parent: usize,
        file: &GitCommitFile,
    ) -> Result<GitComparison, String> {
        check_object_id(id)?;
        let relative_ok = |path: &str| {
            !path.is_empty()
                && Path::new(path)
                    .components()
                    .all(|component| matches!(component, Component::Normal(_)))
        };
        if !relative_ok(&file.path) || file.old_path.as_deref().is_some_and(|p| !relative_ok(p)) {
            return Err("Comparison target is not a repository file".into());
        }
        let parent_id = git_command(root)
            .args([
                "--no-optional-locks",
                "rev-parse",
                "--verify",
                "--quiet",
                &format!("{id}^{}", parent + 1),
            ])
            .output()
            .ok()
            .filter(|output| output.status.success())
            .map(|output| String::from_utf8_lossy(&output.stdout).trim().to_owned());
        let old_path = file.old_path.as_deref().unwrap_or(&file.path);
        let added = file.status.starts_with('A');
        let deleted = file.status.starts_with('D');
        let base = match &parent_id {
            Some(parent_id) if !added => read_git_blob(root, &format!("{parent_id}:{old_path}"))?,
            _ => String::new(),
        };
        let changed = if deleted {
            String::new()
        } else {
            read_git_blob(root, &format!("{id}:{}", file.path))?
        };
        let patch = match &parent_id {
            Some(parent_id) => {
                let mut command = git_command(root);
                command
                    .args([
                        "--no-optional-locks",
                        "diff",
                        "--no-color",
                        "--no-ext-diff",
                        "-M",
                    ])
                    .arg(parent_id)
                    .arg(id)
                    .arg("--")
                    .arg(old_path);
                if old_path != file.path {
                    command.arg(&file.path);
                }
                let output = command
                    .output()
                    .map_err(|error| format!("Could not compare commit: {error}"))?;
                if !output.status.success() {
                    return Err(git_failure("Could not compare commit", &output.stderr));
                }
                String::from_utf8_lossy(&output.stdout).into_owned()
            }
            None => {
                // A root commit is compared with the empty tree.
                let empty = git_command(root)
                    .args(["hash-object", "-t", "tree", "--stdin"])
                    .output()
                    .ok()
                    .map(|output| String::from_utf8_lossy(&output.stdout).trim().to_owned())
                    .filter(|hash| !hash.is_empty())
                    .ok_or_else(|| "Could not read the empty tree".to_owned())?;
                let output = git_command(root)
                    .args(["--no-optional-locks", "diff", "--no-color", "--no-ext-diff"])
                    .arg(&empty)
                    .arg(id)
                    .arg("--")
                    .arg(&file.path)
                    .output()
                    .map_err(|error| format!("Could not compare commit: {error}"))?;
                String::from_utf8_lossy(&output.stdout).into_owned()
            }
        };
        let (old_lines, new_lines) = changed_lines(&patch);
        Ok(GitComparison {
            base,
            changed: Some(changed),
            old_lines,
            new_lines,
            hunks: Vec::new(),
        })
    }

    fn sync_commits(&self, root: &Path) -> Result<SyncCommits, String> {
        let read = |range: &str| -> Result<Vec<GitCommit>, String> {
            let output = git_command(root)
                .args(["--no-optional-locks", "log", "--decorate=short", "-z"])
                .arg(format!("-n{SYNC_LIMIT}"))
                .arg("--format=%H%x1f%P%x1f%an%x1f%at%x1f%D%x1f%s")
                .arg(range)
                .arg("--")
                .output()
                .map_err(|error| format!("Could not read commits: {error}"))?;
            if !output.status.success() {
                return Err(git_failure("Could not read commits", &output.stderr));
            }
            Ok(parse_commits(&String::from_utf8_lossy(&output.stdout)))
        };
        // A branch without an upstream has nothing to compare against.
        let has_upstream = git_command(root)
            .args([
                "--no-optional-locks",
                "rev-parse",
                "--verify",
                "--quiet",
                "@{upstream}",
            ])
            .output()
            .is_ok_and(|output| output.status.success());
        if !has_upstream {
            return Ok(SyncCommits::default());
        }
        Ok(SyncCommits {
            outgoing: read("@{upstream}..HEAD")?,
            incoming: read("HEAD..@{upstream}")?,
        })
    }

    fn stashes(&self, root: &Path) -> Result<Vec<GitStash>, String> {
        let output = git_command(root)
            .args(["--no-optional-locks", "stash", "list", "--format=%H%x00%s"])
            .output()
            .map_err(|error| format!("Could not list stashes: {error}"))?;
        if !output.status.success() {
            return Err(git_failure("Could not list stashes", &output.stderr));
        }
        Ok(String::from_utf8_lossy(&output.stdout)
            .lines()
            .enumerate()
            .filter_map(|(index, line)| {
                let (id, message) = line.split_once('\0')?;
                Some(GitStash {
                    id: id.to_owned(),
                    index,
                    message: message.to_owned(),
                })
            })
            .collect())
    }

    fn stash_files(&self, root: &Path, id: &str) -> Result<Vec<(String, String)>, String> {
        let id = stash_commit(root, id)?;
        // Untracked files live in the stash's third parent, so list both.
        let tracked = git_command(root)
            .args([
                "--no-optional-locks",
                "stash",
                "show",
                "--name-status",
                "-z",
                &id,
            ])
            .output()
            .map_err(|error| format!("Could not read stash: {error}"))?;
        if !tracked.status.success() {
            return Err(git_failure("Could not read stash", &tracked.stderr));
        }
        let text = String::from_utf8_lossy(&tracked.stdout).into_owned();
        let mut parts = text.split('\0').filter(|part| !part.is_empty());
        let mut files = Vec::new();
        while let Some(status) = parts.next() {
            let Some(path) = parts.next() else { break };
            files.push((status.to_owned(), path.to_owned()));
        }
        let untracked = git_command(root)
            .args([
                "--no-optional-locks",
                "ls-tree",
                "-r",
                "--name-only",
                "-z",
                &format!("{id}^3"),
            ])
            .output();
        if let Ok(output) = untracked
            && output.status.success()
        {
            for path in String::from_utf8_lossy(&output.stdout)
                .split('\0')
                .filter(|path| !path.is_empty())
            {
                files.push(("U".to_owned(), path.to_owned()));
            }
        }
        Ok(files)
    }

    fn stash_push(
        &self,
        root: &Path,
        message: &str,
        include_untracked: bool,
    ) -> Result<(), String> {
        let before = self.stashes(root)?.len();
        let message = message.trim();
        let mut command = git_command_internal_pathspecs(root);
        command.args(["--no-optional-locks", "stash", "push"]);
        if include_untracked {
            command.arg("--include-untracked");
        }
        if !message.is_empty() {
            command.args(["--message", message]);
        }
        let output = command
            .output()
            .map_err(|error| format!("Could not start Git stash: {error}"))?;
        if !output.status.success() {
            return Err(git_failure("Git stash failed", &output.stderr));
        }
        // Git exits successfully when there was nothing to save.
        if self.stashes(root)?.len() == before {
            return Err("There are no local changes to stash".into());
        }
        Ok(())
    }

    fn stash_apply(
        &self,
        root: &Path,
        id: &str,
        restore_index: bool,
        pop: bool,
    ) -> Result<(), String> {
        let id = stash_commit(root, id)?;
        let mut args = vec![if pop { "pop" } else { "apply" }];
        if restore_index {
            args.push("--index");
        }
        // `pop` only accepts a stash reference, so resolve the commit to its
        // current position right before running.
        let reference = if pop { stash_reference(root, &id)? } else { id };
        args.push(&reference);
        let mut command = git_command_internal_pathspecs(root);
        command.args(["--no-optional-locks", "stash"]).args(&args);
        let output = command
            .output()
            .map_err(|error| format!("Could not start Git stash: {error}"))?;
        if output.status.success() {
            Ok(())
        } else {
            let mut detail = output.stderr;
            detail.extend_from_slice(&output.stdout);
            let kept = if pop { " The stash was kept." } else { "" };
            Err(format!(
                "{}{kept}",
                git_failure("Git stash apply failed", &detail)
            ))
        }
    }

    fn stash_drop(&self, root: &Path, id: &str) -> Result<(), String> {
        let id = stash_commit(root, id)?;
        let reference = stash_reference(root, &id)?;
        git_run(root, ["stash", "drop", &reference], "stash drop")
    }

    fn fetch(&self, root: &Path) -> Result<(), String> {
        git_run(root, ["fetch", "--all", "--prune"], "fetch")
    }

    fn publish(&self, root: &Path, remote: &str, branch: &str) -> Result<(), String> {
        for name in [remote, branch] {
            if name.is_empty() || name.starts_with('-') {
                return Err(format!("Invalid remote or branch name: {name}"));
            }
        }
        git_run(root, ["push", "--set-upstream", remote, branch], "publish")
    }

    fn clone_repository(
        &self,
        url: &str,
        target: &Path,
        cancel: &std::sync::atomic::AtomicBool,
        progress: &dyn Fn(String),
    ) -> Result<(), String> {
        use std::sync::{atomic::Ordering, mpsc};
        let url = url.trim();
        if url.is_empty() || url.starts_with('-') {
            return Err("Enter a repository URL or path".into());
        }
        if fs::symlink_metadata(target).is_ok() {
            return Err(format!("{} already exists", target.display()));
        }
        let mut command = Command::new("git");
        command
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::piped())
            .env_remove("GIT_DIR")
            .env_remove("GIT_WORK_TREE")
            .env("GIT_TERMINAL_PROMPT", "0")
            .args(["clone", "--progress", "--", url])
            .arg(target);
        #[cfg(windows)]
        command.creation_flags(CREATE_NO_WINDOW);
        let mut child = command
            .spawn()
            .map_err(|error| format!("Could not start Git clone: {error}"))?;
        let mut stderr = child.stderr.take().expect("piped stderr");
        let (sender, receiver) = mpsc::channel::<String>();
        let reader = std::thread::spawn(move || {
            // Progress rewrites one line with carriage returns.
            let mut line = Vec::new();
            let mut byte = [0u8; 1];
            while stderr.read(&mut byte).is_ok_and(|n| n == 1) {
                if byte[0] == b'\r' || byte[0] == b'\n' {
                    if !line.is_empty() {
                        let _ = sender.send(String::from_utf8_lossy(&line).into_owned());
                        line.clear();
                    }
                } else {
                    line.push(byte[0]);
                }
            }
            if !line.is_empty() {
                let _ = sender.send(String::from_utf8_lossy(&line).into_owned());
            }
        });
        let mut last_lines: Vec<String> = Vec::new();
        let status = loop {
            if cancel.load(Ordering::SeqCst) {
                let _ = child.kill();
                let _ = child.wait();
                let _ = reader.join();
                let _ = fs::remove_dir_all(target);
                return Err("Clone cancelled".into());
            }
            match receiver.recv_timeout(Duration::from_millis(50)) {
                Ok(line) => {
                    let line = redact_credentials(&line);
                    progress(line.clone());
                    last_lines.push(line);
                    if last_lines.len() > 6 {
                        last_lines.remove(0);
                    }
                }
                Err(mpsc::RecvTimeoutError::Timeout) => {}
                Err(mpsc::RecvTimeoutError::Disconnected) => {
                    break child
                        .wait()
                        .map_err(|error| format!("Could not finish Git clone: {error}"))?;
                }
            }
        };
        let _ = reader.join();
        if status.success() {
            Ok(())
        } else {
            let _ = fs::remove_dir_all(target);
            let detail = last_lines
                .iter()
                .rev()
                .find(|line| line.starts_with("fatal:") || line.starts_with("error:"))
                .or(last_lines.last())
                .cloned()
                .unwrap_or_default();
            Err(if detail.is_empty() {
                "Git clone failed".into()
            } else {
                format!("Git clone failed: {detail}")
            })
        }
    }

    fn init(&self, directory: &Path, initial_branch: &str) -> Result<(), String> {
        let branch = initial_branch.trim();
        let valid = !branch.is_empty()
            && !branch.starts_with('-')
            && git_command(directory)
                .args(["check-ref-format", "--branch", branch])
                .output()
                .is_ok_and(|output| output.status.success());
        if !valid {
            return Err(format!("\"{branch}\" is not a valid branch name"));
        }
        if directory.join(".git").exists() {
            return Err("This folder is already a Git repository".into());
        }
        let output = git_command(directory)
            .args(["init", "--quiet", "--initial-branch", branch])
            .output()
            .map_err(|error| format!("Could not start Git init: {error}"))?;
        if output.status.success() {
            Ok(())
        } else {
            Err(git_failure("Git init failed", &output.stderr))
        }
    }

    fn stage_hunk(
        &self,
        root: &Path,
        path: &Path,
        hunk: usize,
        expected_patch: &str,
    ) -> Result<(), String> {
        let patch = self.diff(root, path, DiffSide::Working)?;
        let Some(patch) = patch_hunks(&patch)
            .into_iter()
            .nth(hunk)
            .filter(|current| current == expected_patch)
        else {
            return Err(
                "That change hunk changed on disk since it was shown; refresh the diff".into(),
            );
        };
        let mut child = git_command(root)
            .args(["--no-optional-locks", "apply", "--cached", "--recount"])
            .stdin(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .map_err(|error| format!("Could not start Git hunk stage: {error}"))?;
        child
            .stdin
            .take()
            .expect("piped stdin")
            .write_all(patch.as_bytes())
            .map_err(|error| format!("Could not send hunk to Git: {error}"))?;
        let output = child
            .wait_with_output()
            .map_err(|error| format!("Could not finish Git hunk stage: {error}"))?;
        if output.status.success() {
            Ok(())
        } else {
            Err(git_failure("Git hunk stage failed", &output.stderr))
        }
    }
}

fn patch_hunks(patch: &str) -> Vec<String> {
    let mut header = Vec::new();
    let mut hunks = Vec::new();
    let mut current: Option<Vec<&str>> = None;
    for line in patch.lines() {
        if line.starts_with("@@") {
            if let Some(lines) = current.take() {
                hunks.push(lines);
            }
            current = Some(
                header
                    .iter()
                    .copied()
                    .chain(std::iter::once(line))
                    .collect(),
            );
        } else if let Some(lines) = &mut current {
            lines.push(line);
        } else {
            header.push(line);
        }
    }
    if let Some(lines) = current {
        hunks.push(lines);
    }
    hunks
        .into_iter()
        .map(|lines| format!("{}\n", lines.join("\n")))
        .collect()
}

fn git_paths<const N: usize>(
    root: &Path,
    args: [&str; N],
    paths: &[PathBuf],
    action: &str,
) -> Result<(), String> {
    if paths.is_empty() {
        return Err(format!("No files to {action}"));
    }
    if paths.iter().any(|path| {
        path.as_os_str().is_empty()
            || !path
                .components()
                .all(|component| matches!(component, Component::Normal(_)))
    }) {
        return Err(format!("Cannot {action} a path outside the repository"));
    }
    let output = git_command(root)
        .args(["--no-optional-locks"])
        .args(args)
        .args(paths)
        .output()
        .map_err(|error| format!("Could not start Git {action}: {error}"))?;
    if output.status.success() {
        Ok(())
    } else {
        Err(git_failure(&format!("Git {action} failed"), &output.stderr))
    }
}

/// Remote operations can hang on a stalled network or an unanswerable prompt.
const REMOTE_TIMEOUT: Duration = Duration::from_secs(300);

fn git_run<const N: usize>(root: &Path, args: [&str; N], action: &str) -> Result<(), String> {
    run_remote(
        git_command(root)
            .args(["--no-optional-locks"])
            .args(args)
            // No terminal exists to answer a credential prompt; fail instead
            // of waiting. Credential helpers and agents still work. Never open
            // an editor either (`--continue` would otherwise block on one).
            .env("GIT_TERMINAL_PROMPT", "0")
            .env("GIT_EDITOR", "true")
            .env("GIT_SEQUENCE_EDITOR", "true"),
        action,
        REMOTE_TIMEOUT,
    )
}

/// Runs a prepared Git command, draining its output concurrently and killing it
/// once `timeout` passes. A timeout is reported as an uncertain outcome because
/// the remote may have applied the change before the process was stopped.
fn run_remote(command: &mut Command, action: &str, timeout: Duration) -> Result<(), String> {
    let mut child = command
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|error| format!("Could not start Git {action}: {error}"))?;
    let drain = |stream: Option<Box<dyn Read + Send>>| {
        std::thread::spawn(move || {
            let mut bytes = Vec::new();
            if let Some(mut stream) = stream {
                let _ = stream.read_to_end(&mut bytes);
            }
            bytes
        })
    };
    let stdout = drain(child.stdout.take().map(|s| Box::new(s) as _));
    let stderr = drain(child.stderr.take().map(|s| Box::new(s) as _));
    let deadline = Instant::now() + timeout;
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break Ok(status),
            Ok(None) if Instant::now() >= deadline => {
                let _ = child.kill();
                let _ = child.wait();
                break Err(());
            }
            Ok(None) => std::thread::sleep(Duration::from_millis(25)),
            Err(error) => {
                return Err(format!("Could not finish Git {action}: {error}"));
            }
        }
    };
    let mut detail = stderr.join().unwrap_or_default();
    detail.extend(stdout.join().unwrap_or_default());
    match status {
        Ok(status) if status.success() => Ok(()),
        Ok(_) => Err(git_failure(&format!("Git {action} failed"), &detail)),
        Err(()) => Err(format!(
            "Git {action} timed out after {} seconds and was stopped; the remote may or may not have applied it. Refresh and check before retrying",
            timeout.as_secs()
        )),
    }
}

/// Only a full hexadecimal object id may reach Git as a revision, so UI input
/// can never be read as an option or a revision expression.
fn check_object_id(id: &str) -> Result<(), String> {
    if (id.len() == 40 || id.len() == 64) && id.bytes().all(|b| b.is_ascii_hexdigit()) {
        Ok(())
    } else {
        Err("Invalid commit id".into())
    }
}

/// Accepts only a full commit id that is still in the stash list.
fn stash_commit(root: &Path, id: &str) -> Result<String, String> {
    if id.len() < 40 || !id.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Err("Invalid stash".into());
    }
    stash_reference(root, id).map(|_| id.to_owned())
}

/// `stash@{n}` for the stash whose commit is `id`, or an error if it is gone.
fn stash_reference(root: &Path, id: &str) -> Result<String, String> {
    let output = git_command(root)
        .args(["--no-optional-locks", "stash", "list", "--format=%H"])
        .output()
        .map_err(|error| format!("Could not list stashes: {error}"))?;
    String::from_utf8_lossy(&output.stdout)
        .lines()
        .position(|line| line == id)
        .map(|index| format!("stash@{{{index}}}"))
        .ok_or_else(|| "That stash no longer exists; refresh the list".to_owned())
}

/// Resolves a revision expression to an object id, or `None`.
fn rev_parse(root: &Path, spec: &str) -> Option<String> {
    git_command(root)
        .args([
            "--no-optional-locks",
            "rev-parse",
            "--verify",
            "--quiet",
            spec,
        ])
        .output()
        .ok()
        .filter(|output| output.status.success())
        .map(|output| String::from_utf8_lossy(&output.stdout).trim().to_owned())
}

fn rev_count(root: &Path, range: &str) -> Result<usize, String> {
    let output = git_command(root)
        .args(["--no-optional-locks", "rev-list", "--count", range, "--"])
        .output()
        .map_err(|error| format!("Could not count commits: {error}"))?;
    if !output.status.success() {
        return Err(git_failure("Could not count commits", &output.stderr));
    }
    String::from_utf8_lossy(&output.stdout)
        .trim()
        .parse()
        .map_err(|_| "Unexpected commit count".to_owned())
}

/// A full object id that names an existing commit.
fn check_commit(root: &Path, id: &str) -> Result<(), String> {
    check_object_id(id)?;
    rev_parse(root, &format!("{id}^{{commit}}"))
        .map(|_| ())
        .ok_or_else(|| "That commit does not exist".to_owned())
}

fn commit_parent_count(root: &Path, id: &str) -> Result<usize, String> {
    let output = git_command(root)
        .args([
            "--no-optional-locks",
            "rev-list",
            "--parents",
            "-n",
            "1",
            id,
            "--",
        ])
        .output()
        .map_err(|error| format!("Could not read commit: {error}"))?;
    let text = String::from_utf8_lossy(&output.stdout).into_owned();
    Ok(text.split_whitespace().count().saturating_sub(1))
}

fn tracked_change_count(root: &Path) -> usize {
    git_command(root)
        .args([
            "--no-optional-locks",
            "diff",
            "--name-only",
            "-z",
            "HEAD",
            "--",
        ])
        .output()
        .map(|output| {
            output
                .stdout
                .split(|b| *b == 0)
                .filter(|p| !p.is_empty())
                .count()
        })
        .unwrap_or(0)
}

/// The remote must already be configured; its name is never parsed as an option.
fn check_remote(root: &Path, remote: &str) -> Result<(), String> {
    if remote.is_empty() || remote.starts_with('-') {
        return Err(format!("\"{remote}\" is not a configured remote"));
    }
    let output = git_command(root)
        .args(["--no-optional-locks", "remote"])
        .output()
        .map_err(|error| format!("Could not list remotes: {error}"))?;
    if String::from_utf8_lossy(&output.stdout)
        .lines()
        .any(|name| name == remote)
    {
        Ok(())
    } else {
        Err(format!("\"{remote}\" is not a configured remote"))
    }
}

fn check_tag_name(root: &Path, name: &str) -> Result<(), String> {
    let valid = !name.is_empty()
        && !name.starts_with('-')
        && git_command(root)
            .args(["check-ref-format", &format!("refs/tags/{name}")])
            .output()
            .is_ok_and(|output| output.status.success());
    if valid {
        Ok(())
    } else {
        Err(format!("\"{name}\" is not a valid tag name"))
    }
}

/// Like `git_run` for argument lists built at runtime.
fn git_run_args(root: &Path, args: &[&str], action: &str) -> Result<(), String> {
    run_remote(
        git_command(root)
            .args(["--no-optional-locks"])
            .args(args)
            .env("GIT_TERMINAL_PROMPT", "0")
            .env("GIT_EDITOR", "true")
            .env("GIT_SEQUENCE_EDITOR", "true"),
        action,
        REMOTE_TIMEOUT,
    )
}

/// Rejects names Git would parse as options or that are not valid ref names.
/// Remote-tracking names are validated as `refs/remotes/<name>`.
fn check_branch_name(root: &Path, name: &str, remote: bool) -> Result<(), String> {
    if name.is_empty() || name.starts_with('-') {
        return Err(format!("\"{name}\" is not a valid branch name"));
    }
    let valid = if remote {
        git_command(root)
            .args(["check-ref-format", &format!("refs/remotes/{name}")])
            .output()
    } else {
        git_command(root)
            .args(["check-ref-format", "--branch", name])
            .output()
    }
    .is_ok_and(|output| output.status.success());
    if valid {
        Ok(())
    } else {
        Err(format!("\"{name}\" is not a valid branch name"))
    }
}

/// Removes `user:password@` (or a bare token) from URLs in Git output so
/// credentials never reach the UI or logs.
fn redact_credentials(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(index) = rest.find("://") {
        let (head, tail) = rest.split_at(index + 3);
        out.push_str(head);
        let end = tail
            .find(|c: char| c.is_whitespace() || c == '/')
            .unwrap_or(tail.len());
        match tail[..end].rfind('@') {
            Some(at) => {
                out.push_str("***@");
                rest = &tail[at + 1..];
            }
            None => rest = tail,
        }
    }
    out.push_str(rest);
    out
}

fn git_failure(prefix: &str, stderr: &[u8]) -> String {
    let detail = redact_credentials(String::from_utf8_lossy(stderr).trim());
    if detail.is_empty() {
        prefix.into()
    } else {
        format!("{prefix}: {detail}")
    }
}

fn read_worktree_text(path: &Path) -> Result<String, String> {
    let metadata = match fs::symlink_metadata(path) {
        Ok(metadata) => metadata,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(String::new()),
        Err(error) => return Err(format!("Could not inspect working file: {error}")),
    };
    if !metadata.is_file() || metadata.file_type().is_symlink() {
        return Err("Working comparison supports regular files only".into());
    }
    if metadata.len() > MAX_DIFF_BYTES {
        return Err("Working file exceeds the 256 KiB comparison limit".into());
    }
    let mut bytes = Vec::new();
    fs::File::open(path)
        .map_err(|error| format!("Could not open working file: {error}"))?
        .take(MAX_DIFF_BYTES + 1)
        .read_to_end(&mut bytes)
        .map_err(|error| format!("Could not read working file: {error}"))?;
    if bytes.len() as u64 > MAX_DIFF_BYTES {
        return Err("Working file exceeds the 256 KiB comparison limit".into());
    }
    if bytes.contains(&0) {
        return Err("Binary working files have no text comparison".into());
    }
    String::from_utf8(bytes).map_err(|_| "Working file is not UTF-8 text".into())
}

fn changed_lines(patch: &str) -> (BTreeSet<usize>, BTreeSet<usize>) {
    let mut old = BTreeSet::new();
    let mut new = BTreeSet::new();
    let mut position = None;
    for line in patch.lines() {
        if let Some(header) = line.strip_prefix("@@ -") {
            let Some((old_range, remainder)) = header.split_once(' ') else {
                continue;
            };
            let Some(new_range) = remainder
                .strip_prefix('+')
                .and_then(|rest| rest.split(' ').next())
            else {
                continue;
            };
            position = old_range
                .split(',')
                .next()
                .and_then(|start| start.parse::<usize>().ok())
                .zip(
                    new_range
                        .split(',')
                        .next()
                        .and_then(|start| start.parse::<usize>().ok()),
                );
            continue;
        }
        let Some((old_line, new_line)) = &mut position else {
            continue;
        };
        if line.starts_with('-') {
            old.insert(*old_line);
            *old_line += 1;
        } else if line.starts_with('+') {
            new.insert(*new_line);
            *new_line += 1;
        } else if line.starts_with(' ') {
            *old_line += 1;
            *new_line += 1;
        }
    }
    (old, new)
}

fn read_git_blob(root: &Path, spec: &str) -> Result<String, String> {
    let mut child = git_command(root)
        .args(["--no-optional-locks", "show", spec])
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|error| format!("Could not start Git content read: {error}"))?;
    let mut bytes = Vec::new();
    if let Err(error) = child
        .stdout
        .take()
        .expect("piped stdout")
        .take(MAX_DIFF_BYTES + 1)
        .read_to_end(&mut bytes)
    {
        let _ = child.kill();
        let _ = child.wait();
        return Err(format!("Could not read Git content: {error}"));
    }
    if bytes.len() as u64 > MAX_DIFF_BYTES {
        let _ = child.kill();
        let _ = child.wait();
        return Err("Git content exceeds the 256 KiB comparison limit".into());
    }
    if !child
        .wait()
        .map_err(|error| format!("Could not finish Git content read: {error}"))?
        .success()
    {
        // A newly added file has no HEAD or index version yet.
        return Ok(String::new());
    }
    if bytes.contains(&0) {
        return Err("Binary Git content has no text comparison".into());
    }
    String::from_utf8(bytes).map_err(|_| "Git content is not UTF-8 text".into())
}

fn untracked_preview(root: &Path, path: &Path, relative: &Path) -> Result<String, String> {
    let metadata = fs::symlink_metadata(path)
        .map_err(|error| format!("Could not inspect untracked file: {error}"))?;
    if !metadata.is_file() || metadata.file_type().is_symlink() {
        return Err("Untracked preview supports regular files only".into());
    }
    if metadata.len() > MAX_UNTRACKED_BYTES {
        return Err("Untracked file exceeds the 128 KiB preview limit".into());
    }
    let resolved = fs::canonicalize(path)
        .map_err(|error| format!("Could not resolve untracked file: {error}"))?;
    let resolved_root = fs::canonicalize(root)
        .map_err(|error| format!("Could not resolve Git repository path: {error}"))?;
    if !resolved.starts_with(&resolved_root) {
        return Err("Untracked file resolves outside the repository".into());
    }
    let mut bytes = Vec::new();
    fs::File::open(path)
        .map_err(|error| format!("Could not open untracked file: {error}"))?
        .take(MAX_UNTRACKED_BYTES + 1)
        .read_to_end(&mut bytes)
        .map_err(|error| format!("Could not read untracked file: {error}"))?;
    if bytes.len() as u64 > MAX_UNTRACKED_BYTES {
        return Err("Untracked file exceeds the 128 KiB preview limit".into());
    }
    if bytes.contains(&0) {
        return Err("Binary untracked files have no text preview".into());
    }
    let text = String::from_utf8(bytes).map_err(|_| "Untracked file is not UTF-8 text")?;
    let name = format!("{:?}", relative.to_string_lossy());
    let count = text.split_inclusive('\n').count();
    let mut preview = format!(
        "diff --git a/{name} b/{name}\nnew file mode 100644\n--- /dev/null\n+++ b/{name}\n@@ -0,0 +1,{count} @@\n"
    );
    for line in text.split_inclusive('\n') {
        preview.push('+');
        preview.push_str(line);
        if !line.ends_with('\n') {
            preview.push('\n');
            preview.push_str("\\ No newline at end of file\n");
        }
        if preview.len() as u64 > MAX_DIFF_BYTES {
            return Err("Untracked diff exceeds the 256 KiB preview limit".into());
        }
    }
    Ok(preview)
}

fn git_command(root: &Path) -> Command {
    git_command_with(root, true)
}

/// For Git commands that receive no user-supplied paths but build their own
/// pathspecs internally (`stash --include-untracked` does). `--literal-pathspecs`
/// would make those internal pathspecs match nothing.
fn git_command_internal_pathspecs(root: &Path) -> Command {
    git_command_with(root, false)
}

fn git_command_with(root: &Path, literal_pathspecs: bool) -> Command {
    let mut command = Command::new("git");
    command
        .stdin(Stdio::null())
        .env_remove("GIT_DIR")
        .env_remove("GIT_WORK_TREE")
        .env_remove("GIT_INDEX_FILE")
        .env_remove("GIT_LITERAL_PATHSPECS");
    if literal_pathspecs {
        command.arg("--literal-pathspecs");
    }
    command.args(["-c", "core.fsmonitor=false", "-C"]).arg(root);
    // A GUI process has no console of its own on Windows. Without this flag,
    // each background Git invocation can briefly create a visible console
    // window. Keep all Git transport centralized here so refresh, diff, index
    // mutations, commits, and remote operations share the same behavior.
    #[cfg(windows)]
    command.creation_flags(CREATE_NO_WINDOW);
    command
}

const MAX_BLAME_BYTES: u64 = 1024 * 1024;
/// Committed text read for the editor's change bars.
const MAX_COMMITTED_BYTES: u64 = 4 * 1024 * 1024;

/// Parses `git blame --porcelain`: each source line is a `<sha> <orig> <final>`
/// header, optional author/summary lines (only the first time a commit
/// appears) and the line text after a tab.
fn parse_blame(text: &str) -> Result<Vec<GitBlameLine>, String> {
    use std::collections::HashMap;
    let mut known: HashMap<String, (String, i64, String)> = HashMap::new();
    let mut lines = Vec::new();
    let mut current: Option<String> = None;
    let mut pending = (String::new(), 0i64, String::new());
    for line in text.lines() {
        if let Some(content) = line.strip_prefix('\t') {
            let commit = current.take().ok_or("Unrecognized Git blame output")?;
            let (author, time, summary) = known
                .entry(commit.clone())
                .or_insert_with(|| std::mem::take(&mut pending))
                .clone();
            lines.push(GitBlameLine {
                commit,
                author,
                time,
                summary,
                text: content.to_owned(),
            });
        } else if let Some(author) = line.strip_prefix("author ") {
            pending.0 = author.to_owned();
        } else if let Some(time) = line.strip_prefix("author-time ") {
            pending.1 = time.parse().unwrap_or_default();
        } else if let Some(summary) = line.strip_prefix("summary ") {
            pending.2 = summary.to_owned();
        } else if current.is_none() {
            let first = line.split(' ').next().unwrap_or_default();
            if first.len() >= 40 && first.bytes().all(|b| b.is_ascii_hexdigit()) {
                current = Some(first.to_owned());
            }
        }
    }
    Ok(lines)
}

/// The `sub` field is `N...` for ordinary entries and `S<c><m><u>` for a
/// submodule, where each flag letter is set when that kind of change exists.
fn submodule_field(line: &str) -> Option<SubmoduleChange> {
    let field = line.split(' ').nth(2)?;
    let field = field.strip_prefix('S')?.as_bytes();
    Some(SubmoduleChange {
        commit: field.first() == Some(&b'C'),
        modified_content: field.get(1) == Some(&b'M'),
        untracked_content: field.get(2) == Some(&b'U'),
    })
}

struct ParsedStatus {
    head: GitHead,
    commit: Option<String>,
    upstream: Option<GitUpstream>,
    changes: Vec<GitChange>,
}

fn last_commit_subject(root: &Path) -> Option<String> {
    let output = git_command(root)
        .args(["--no-optional-locks", "log", "-1", "--format=%s"])
        .output()
        .ok()
        .filter(|output| output.status.success())?;
    let subject = String::from_utf8_lossy(&output.stdout).trim().to_owned();
    (!subject.is_empty()).then_some(subject)
}

/// Remotes with their fetch and (when different) push URLs, from one
/// `git config` call. Credentials embedded in URLs are redacted.
fn read_remotes(root: &Path) -> Vec<GitRemote> {
    let Ok(output) = git_command(root)
        .args([
            "--no-optional-locks",
            "config",
            "--null",
            "--get-regexp",
            r"^remote\..*\.(url|pushurl)$",
        ])
        .output()
    else {
        return Vec::new();
    };
    let text = String::from_utf8_lossy(&output.stdout);
    let mut remotes: Vec<GitRemote> = Vec::new();
    for entry in text.split('\0').filter(|entry| !entry.is_empty()) {
        let Some((key, value)) = entry.split_once('\n') else {
            continue;
        };
        let Some(key) = key.strip_prefix("remote.") else {
            continue;
        };
        let (name, field) = if let Some(name) = key.strip_suffix(".pushurl") {
            (name, true)
        } else if let Some(name) = key.strip_suffix(".url") {
            (name, false)
        } else {
            continue;
        };
        let index = match remotes.iter().position(|remote| remote.name == name) {
            Some(index) => index,
            None => {
                remotes.push(GitRemote {
                    name: name.to_owned(),
                    ..Default::default()
                });
                remotes.len() - 1
            }
        };
        let value = redact_credentials(value);
        if field {
            remotes[index].push_url = Some(value);
        } else {
            remotes[index].fetch_url = value;
        }
    }
    remotes
}

/// Absolute git directory of this worktree and the shared common directory.
fn git_directories(root: &Path) -> (PathBuf, PathBuf) {
    let read = |args: &[&str]| {
        git_command(root)
            .args(["rev-parse"])
            .args(args)
            .output()
            .ok()
            .filter(|output| output.status.success())
            .and_then(|output| String::from_utf8(output.stdout).ok())
            .map(|text| PathBuf::from(text.trim_end_matches(['\r', '\n'])))
    };
    let git_dir = read(&["--absolute-git-dir"]).unwrap_or_default();
    // `--path-format` needs Git 2.31; without it the common dir may be relative
    // to the root, so resolve it here and compare canonical paths.
    let common = read(&["--git-common-dir"])
        .map(|path| {
            if path.is_absolute() {
                path
            } else {
                root.join(path)
            }
        })
        .and_then(|path| canonical_path(&path))
        .unwrap_or_else(|| git_dir.clone());
    let git_dir = canonical_path(&git_dir).unwrap_or(git_dir);
    (git_dir, common)
}

/// Reads the in-progress operation from state files in the git directory (for a
/// linked worktree that is not `<root>/.git`).
fn repo_state(dir: &Path) -> RepoState {
    let has = |name: &str| dir.join(name).exists();
    if has("rebase-merge") || has("rebase-apply") {
        RepoState::Rebase
    } else if has("MERGE_HEAD") {
        RepoState::Merge
    } else if has("CHERRY_PICK_HEAD") {
        RepoState::CherryPick
    } else if has("REVERT_HEAD") {
        RepoState::Revert
    } else {
        RepoState::Clean
    }
}

/// Parses `git status --porcelain=v2 --branch -z`. Header records start with
/// `# `; `1`/`2`/`u`/`?` records carry changes. Paths follow a fixed number of
/// space-separated fields, so they may contain spaces.
fn parse_status(bytes: &[u8]) -> Result<ParsedStatus, String> {
    let bad = || "Unrecognized Git status record".to_owned();
    let text = |bytes: &[u8]| {
        std::str::from_utf8(bytes)
            .map(str::to_owned)
            .map_err(|_| "A Git path is not UTF-8".to_owned())
    };
    let mut head = GitHead::Unknown;
    let mut oid = String::new();
    let mut upstream: Option<GitUpstream> = None;
    let mut changes = Vec::new();
    let mut records = bytes
        .split(|byte| *byte == 0)
        .filter(|record| !record.is_empty());
    while let Some(record) = records.next() {
        let line = text(record)?;
        if let Some(header) = line.strip_prefix("# ") {
            let (key, value) = header.split_once(' ').ok_or_else(bad)?;
            match key {
                "branch.oid" => oid = value.to_owned(),
                "branch.head" => {
                    head = if value == "(detached)" {
                        GitHead::Detached(String::new())
                    } else if oid == "(initial)" {
                        GitHead::Unborn(value.to_owned())
                    } else {
                        GitHead::Attached(value.to_owned())
                    };
                }
                "branch.upstream" => {
                    upstream = Some(GitUpstream {
                        name: value.to_owned(),
                        ahead_behind: None,
                    });
                }
                "branch.ab" => {
                    let (ahead, behind) = value.split_once(' ').ok_or_else(bad)?;
                    let ahead = ahead.strip_prefix('+').and_then(|n| n.parse().ok());
                    let behind = behind.strip_prefix('-').and_then(|n| n.parse().ok());
                    if let (Some(upstream), Some(ahead), Some(behind)) =
                        (&mut upstream, ahead, behind)
                    {
                        upstream.ahead_behind = Some((ahead, behind));
                    }
                }
                _ => {}
            }
            continue;
        }
        let kind = line.as_bytes()[0];
        let xy = || {
            let xy = line.as_bytes().get(2..4).ok_or_else(bad)?;
            // v2 marks an unchanged side with '.'; the rest of Lumen uses ' '.
            let side = |byte: u8| if byte == b'.' { ' ' } else { byte as char };
            Ok::<_, String>((side(xy[0]), side(xy[1])))
        };
        match kind {
            b'?' => {
                let path = line.get(2..).ok_or_else(bad)?;
                changes.push(GitChange::new(path, '?', '?'));
            }
            b'1' => {
                let (index, worktree) = xy()?;
                // 1 XY sub mH mI mW hH hI path
                let path = line.splitn(9, ' ').nth(8).ok_or_else(bad)?;
                let mut change = GitChange::new(path, index, worktree);
                if let Some(sub) = submodule_field(&line) {
                    change.kind = ChangeKind::Submodule(sub);
                }
                changes.push(change);
            }
            b'2' => {
                let (index, worktree) = xy()?;
                // 2 XY sub mH mI mW hH hI Xscore path, then the source path.
                let path = line.splitn(10, ' ').nth(9).ok_or_else(bad)?;
                let from = text(records.next().ok_or_else(bad)?)?;
                let mut change = GitChange::new(path, index, worktree);
                change.kind = ChangeKind::Renamed {
                    from: PathBuf::from(from),
                };
                changes.push(change);
            }
            b'u' => {
                let (index, worktree) = xy()?;
                // u XY sub m1 m2 m3 mW h1 h2 h3 path
                let path = line.splitn(11, ' ').nth(10).ok_or_else(bad)?;
                let mut change = GitChange::new(path, index, worktree);
                change.kind = ChangeKind::Conflict;
                changes.push(change);
            }
            _ => return Err(bad()),
        }
    }
    if let GitHead::Detached(name) = &mut head {
        *name = oid.clone();
    }
    let commit = (!oid.is_empty() && oid != "(initial)").then_some(oid);
    Ok(ParsedStatus {
        head,
        commit,
        upstream,
        changes,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    #[test]
    fn nul_status_preserves_spaces_and_newlines() {
        let parsed =
            parse_status(b"1 .M N... 100644 100644 100644 a b with space.rs\0? line\nbreak.rs\0")
                .unwrap();
        let changes = parsed.changes;
        assert_eq!(changes[0].path, PathBuf::from("with space.rs"));
        assert_eq!((changes[0].index, changes[0].worktree), (' ', 'M'));
        assert_eq!(changes[1].path, PathBuf::from("line\nbreak.rs"));
        assert_eq!(changes[1].index, '?');
    }

    #[test]
    fn porcelain_v2_headers_renames_and_conflicts_are_typed() {
        let parsed = parse_status(
            b"# branch.oid abcdef0123\0# branch.head main\0# branch.upstream origin/main\0# branch.ab +2 -1\0\
2 R. N... 100644 100644 100644 a b R100 new name.rs\0old name.rs\0\
u UU N... 100644 100644 100644 100644 a b c both.rs\0",
        )
        .unwrap();
        assert_eq!(parsed.head, GitHead::Attached("main".into()));
        let upstream = parsed.upstream.unwrap();
        assert_eq!(upstream.name, "origin/main");
        assert_eq!(upstream.ahead_behind, Some((2, 1)));
        assert_eq!(parsed.changes[0].path, PathBuf::from("new name.rs"));
        assert_eq!(
            parsed.changes[0].kind,
            ChangeKind::Renamed {
                from: PathBuf::from("old name.rs")
            }
        );
        assert!(parsed.changes[1].is_conflict());
        assert_eq!(parsed.changes[1].path, PathBuf::from("both.rs"));
        assert_eq!(
            (parsed.changes[1].index, parsed.changes[1].worktree),
            ('U', 'U')
        );
    }

    #[test]
    fn unborn_and_detached_heads_are_distinct_states() {
        let unborn = parse_status(b"# branch.oid (initial)\0# branch.head trunk\0").unwrap();
        assert_eq!(unborn.head, GitHead::Unborn("trunk".into()));
        assert!(unborn.upstream.is_none());
        let detached =
            parse_status(b"# branch.oid 1234567890\0# branch.head (detached)\0").unwrap();
        assert_eq!(detached.head, GitHead::Detached("1234567890".into()));
    }

    #[test]
    fn a_missing_upstream_count_leaves_the_upstream_without_numbers() {
        let parsed =
            parse_status(b"# branch.oid abc\0# branch.head main\0# branch.upstream origin/gone\0")
                .unwrap();
        assert_eq!(parsed.upstream.unwrap().ahead_behind, None);
    }

    #[test]
    fn local_git_discovers_repo_and_keeps_status_and_diff_read_only() {
        let directory = tempfile::tempdir().unwrap();
        let root = directory.path();
        let git = |args: &[&str]| {
            let output = Command::new("git")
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
        fs::write(root.join("file name.rs"), "old\n").unwrap();
        git(&["add", "--", "file name.rs"]);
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
        fs::write(root.join("file name.rs"), "new\n").unwrap();
        fs::write(root.join("untracked.rs"), "new\n").unwrap();
        let service = LocalGit;
        let snapshot = service.snapshot(root).unwrap().unwrap();
        // Windows canonicalization adds an extended-length prefix that Git's
        // `--show-toplevel` output does not use; compare the resolved paths.
        assert_eq!(
            fs::canonicalize(&snapshot.root).unwrap(),
            fs::canonicalize(root).unwrap()
        );
        assert!(
            snapshot
                .changes
                .iter()
                .any(|change| change.path == Path::new("file name.rs") && change.worktree == 'M')
        );
        assert!(
            snapshot
                .changes
                .iter()
                .any(|change| change.path == Path::new("untracked.rs") && change.index == '?')
        );
        let diff = service
            .diff(
                &snapshot.root,
                &snapshot.root.join("file name.rs"),
                DiffSide::Working,
            )
            .unwrap();
        assert!(diff.contains("+new"));
        let comparison = service
            .comparison(
                &snapshot.root,
                &snapshot.root.join("file name.rs"),
                DiffSide::Working,
            )
            .unwrap();
        assert_eq!(comparison.base, "old\n");
        assert_eq!(comparison.changed.as_deref(), Some("new\n"));
        assert!(comparison.new_lines.contains(&1));
        let untracked = service
            .diff(
                &snapshot.root,
                &snapshot.root.join("untracked.rs"),
                DiffSide::Untracked,
            )
            .unwrap();
        assert!(untracked.contains("+++ b/\"untracked.rs\""));
        assert!(untracked.contains("+new"));
        let untracked_comparison = service
            .comparison(
                &snapshot.root,
                &snapshot.root.join("untracked.rs"),
                DiffSide::Untracked,
            )
            .unwrap();
        assert!(untracked_comparison.base.is_empty());
        assert_eq!(untracked_comparison.changed.as_deref(), Some("new\n"));
        git(&["add", "--", "file name.rs"]);
        let staged = service
            .comparison(
                &snapshot.root,
                &snapshot.root.join("file name.rs"),
                DiffSide::Staged,
            )
            .unwrap();
        assert_eq!(staged.base, "old\n");
        assert_eq!(staged.changed.as_deref(), Some("new\n"));
        assert_eq!(
            fs::read_to_string(root.join("file name.rs")).unwrap(),
            "new\n"
        );
    }

    #[test]
    fn hunk_parser_marks_content_that_looks_like_patch_headers() {
        let (old, new) =
            changed_lines("--- a/file\n+++ b/file\n@@ -1,1 +1,1 @@\n--- old text\n+++ new text\n");
        assert_eq!(old, [1].into());
        assert_eq!(new, [1].into());
    }

    #[test]
    fn untracked_preview_rejects_binary_and_escape_paths() {
        let directory = tempfile::tempdir().unwrap();
        let root = fs::canonicalize(directory.path()).unwrap();
        fs::write(root.join("binary"), b"hello\0world").unwrap();
        let service = LocalGit;
        assert!(
            service
                .diff(&root, &root.join("binary"), DiffSide::Untracked)
                .unwrap_err()
                .contains("Binary")
        );
        assert!(
            service
                .diff(&root, &root.join("../outside"), DiffSide::Untracked)
                .is_err()
        );
    }

    #[test]
    fn stage_unstage_and_commit_are_scoped_to_requested_paths() {
        let directory = tempfile::tempdir().unwrap();
        let root = directory.path();
        let git = |args: &[&str]| {
            let output = Command::new("git")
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
        git(&["config", "core.autocrlf", "false"]);
        git(&["config", "user.name", "Test"]);
        git(&["config", "user.email", "test@example.invalid"]);
        fs::write(root.join("one.rs"), "one\n").unwrap();
        fs::write(root.join("two.rs"), "two\n").unwrap();
        let service = LocalGit;
        service.stage(root, &[PathBuf::from("one.rs")]).unwrap();
        let snapshot = service.snapshot(root).unwrap().unwrap();
        assert!(
            snapshot
                .changes
                .iter()
                .any(|change| change.path == Path::new("one.rs") && change.index == 'A')
        );
        assert!(
            snapshot
                .changes
                .iter()
                .any(|change| change.path == Path::new("two.rs") && change.index == '?')
        );
        fs::write(root.join("one.rs"), "edited after staging\n").unwrap();
        service.unstage(root, &[PathBuf::from("one.rs")]).unwrap();
        assert_eq!(
            fs::read_to_string(root.join("one.rs")).unwrap(),
            "edited after staging\n"
        );
        assert!(
            service
                .snapshot(root)
                .unwrap()
                .unwrap()
                .changes
                .iter()
                .all(|change| change.index != 'A')
        );
        service.stage(root, &[PathBuf::from("one.rs")]).unwrap();
        service.commit(root, "add one", false).unwrap();
        let snapshot = service.snapshot(root).unwrap().unwrap();
        assert!(
            snapshot
                .changes
                .iter()
                .any(|change| change.path == Path::new("two.rs") && change.index == '?')
        );
        assert!(
            snapshot
                .changes
                .iter()
                .all(|change| change.path != Path::new("one.rs"))
        );
    }

    #[test]
    fn revert_restores_only_requested_tracked_paths_and_keeps_untracked_files() {
        let directory = tempfile::tempdir().unwrap();
        let root = directory.path();
        let git = |args: &[&str]| {
            let output = Command::new("git")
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
        git(&["config", "core.autocrlf", "false"]);
        git(&["config", "user.name", "Test"]);
        git(&["config", "user.email", "test@example.invalid"]);
        fs::write(root.join("one.rs"), "one\n").unwrap();
        fs::write(root.join("two.rs"), "two\n").unwrap();
        git(&["add", "--", "one.rs", "two.rs"]);
        git(&["commit", "--quiet", "-m", "initial"]);

        fs::write(root.join("one.rs"), "changed once\n").unwrap();
        fs::write(root.join("two.rs"), "changed twice\n").unwrap();
        git(&["add", "--", "one.rs"]);
        fs::write(root.join("new.rs"), "untracked\n").unwrap();

        LocalGit.revert(root, &[PathBuf::from("one.rs")]).unwrap();

        assert_eq!(fs::read_to_string(root.join("one.rs")).unwrap(), "one\n");
        assert_eq!(
            fs::read_to_string(root.join("two.rs")).unwrap(),
            "changed twice\n"
        );
        assert_eq!(
            fs::read_to_string(root.join("new.rs")).unwrap(),
            "untracked\n"
        );
        let snapshot = LocalGit.snapshot(root).unwrap().unwrap();
        assert!(
            snapshot
                .changes
                .iter()
                .any(|change| change.path == Path::new("two.rs"))
        );
        assert!(
            snapshot
                .changes
                .iter()
                .any(|change| change.path == Path::new("new.rs") && change.index == '?')
        );
        assert!(
            snapshot
                .changes
                .iter()
                .all(|change| change.path != Path::new("one.rs"))
        );
    }

    #[test]
    fn stage_hunk_only_updates_the_requested_hunk_in_the_index() {
        let directory = tempfile::tempdir().unwrap();
        let root = directory.path();
        let git = |args: &[&str]| {
            let output = Command::new("git")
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
        git(&["config", "user.name", "Test"]);
        git(&["config", "user.email", "test@example.invalid"]);
        let initial = "one\n2\n3\n4\n5\n6\n7\n8\n9\nten\n11\n12\n13\n14\n15\n";
        fs::write(root.join("file.txt"), initial).unwrap();
        git(&["add", "--", "file.txt"]);
        git(&["commit", "--quiet", "-m", "initial"]);
        let changed = "ONE\n2\n3\n4\n5\n6\n7\n8\n9\nten\n11\n12\n13\n14\nFIFTEEN\n";
        fs::write(root.join("file.txt"), changed).unwrap();
        let service = LocalGit;
        let root = fs::canonicalize(root).unwrap();
        let comparison = service
            .comparison(&root, &root.join("file.txt"), DiffSide::Working)
            .unwrap();
        assert_eq!(comparison.hunks.len(), 2);
        let stale = comparison.hunks[0].patch.clone();
        // An external edit that changes the first hunk must be rejected rather
        // than staged under the old preview.
        fs::write(root.join("file.txt"), changed.replacen("ONE", "EDITED", 1)).unwrap();
        let error = service
            .stage_hunk(&root, &root.join("file.txt"), 0, &stale)
            .unwrap_err();
        assert!(error.contains("changed on disk"), "{error}");
        assert!(
            service
                .diff(&root, &root.join("file.txt"), DiffSide::Staged)
                .unwrap()
                .is_empty()
        );
        fs::write(root.join("file.txt"), changed).unwrap();
        service
            .stage_hunk(&root, &root.join("file.txt"), 0, &stale)
            .unwrap();
        let staged = service
            .diff(&root, &root.join("file.txt"), DiffSide::Staged)
            .unwrap();
        assert!(staged.contains("+ONE"));
        assert!(!staged.contains("+FIFTEEN"));
        let working = service
            .diff(&root, &root.join("file.txt"), DiffSide::Working)
            .unwrap();
        assert!(working.contains("+FIFTEEN"));
        assert!(!working.contains("+ONE"));
    }

    pub(super) fn init_repo(root: &Path) {
        let git = |args: &[&str]| {
            let output = Command::new("git")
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
        git(&["config", "core.autocrlf", "false"]);
        git(&["config", "user.name", "Test"]);
        git(&["config", "user.email", "test@example.invalid"]);
        git(&["config", "commit.gpgsign", "false"]);
    }

    #[test]
    fn discovery_finds_enclosing_sibling_and_nested_repositories_but_skips_generated_trees() {
        let directory = tempfile::tempdir().unwrap();
        let top = canonical_path(directory.path()).unwrap();
        init_repo(&top);
        for name in [
            "libs/a",
            "libs/b",
            "node_modules/pkg",
            "deep/x/y/z/w/too_deep",
        ] {
            fs::create_dir_all(top.join(name)).unwrap();
            init_repo(&top.join(name));
        }
        // A subfolder opened inside the outer repository sees only what is below it.
        let found = LocalGit.discover(&top.join("libs")).unwrap();
        assert_eq!(
            found,
            vec![top.clone(), top.join("libs/a"), top.join("libs/b")]
        );
        // Opening the root also reports the skipped-depth/generated trees as absent.
        let found = LocalGit.discover(&top).unwrap();
        assert!(found.contains(&top.join("libs/a")));
        assert!(
            !found
                .iter()
                .any(|root| root.starts_with(top.join("node_modules")))
        );
        assert!(!found.iter().any(|root| root.ends_with("too_deep")));
    }

    #[test]
    fn a_folder_without_a_repository_has_no_roots_unless_repositories_are_nested() {
        let directory = tempfile::tempdir().unwrap();
        let top = canonical_path(directory.path()).unwrap();
        assert!(LocalGit.discover(&top).unwrap().is_empty());
        fs::create_dir_all(top.join("one")).unwrap();
        init_repo(&top.join("one"));
        assert_eq!(LocalGit.discover(&top).unwrap(), vec![top.join("one")]);
    }

    #[test]
    fn submodule_status_flags_are_parsed_from_the_sub_field() {
        let parsed = parse_status(
            b"1 .M SCMU 160000 160000 160000 a b child\0\
1 .M N... 100644 100644 100644 a b plain.rs\0",
        )
        .unwrap();
        assert_eq!(
            parsed.changes[0].kind,
            ChangeKind::Submodule(SubmoduleChange {
                commit: true,
                modified_content: true,
                untracked_content: true
            })
        );
        assert!(parsed.changes[0].is_submodule());
        assert_eq!(parsed.changes[1].kind, ChangeKind::Ordinary);
        assert!(SubmoduleChange::default().describe().contains("submodule"));
    }

    #[test]
    fn linked_worktrees_share_storage_but_have_their_own_state() {
        let directory = tempfile::tempdir().unwrap();
        let top = canonical_path(directory.path()).unwrap();
        let main = top.join("main");
        fs::create_dir_all(&main).unwrap();
        init_repo(&main);
        let git = |dir: &Path, args: &[&str]| {
            let output = Command::new("git")
                .arg("-C")
                .arg(dir)
                .args(args)
                .output()
                .unwrap();
            assert!(
                output.status.success(),
                "{}",
                String::from_utf8_lossy(&output.stderr)
            );
        };
        fs::write(main.join("f.txt"), "x\n").unwrap();
        git(&main, &["add", "--", "f.txt"]);
        git(&main, &["commit", "-q", "-m", "init"]);
        let linked = top.join("linked");
        git(
            &main,
            &[
                "worktree",
                "add",
                "-q",
                "-b",
                "side",
                linked.to_str().unwrap(),
            ],
        );
        let a = LocalGit.snapshot(&main).unwrap().unwrap();
        let b = LocalGit.snapshot(&linked).unwrap().unwrap();
        assert!(!a.is_linked_worktree());
        assert!(b.is_linked_worktree());
        assert!(a.shares_storage_with(&b));
        assert_ne!(a.git_dir, b.git_dir);
        assert_eq!(b.head, GitHead::Attached("side".into()));
        // A merge started in the linked worktree is invisible to the main one.
        fs::write(
            b.git_dir.join("MERGE_HEAD"),
            "0000000000000000000000000000000000000000\n",
        )
        .unwrap();
        assert_eq!(
            LocalGit.snapshot(&linked).unwrap().unwrap().state,
            RepoState::Merge
        );
        assert_eq!(
            LocalGit.snapshot(&main).unwrap().unwrap().state,
            RepoState::Clean
        );
    }

    #[test]
    fn a_real_submodule_is_discovered_and_reported_in_its_parent() {
        let directory = tempfile::tempdir().unwrap();
        let top = canonical_path(directory.path()).unwrap();
        let child = top.join("child_src");
        let parent = top.join("parent");
        fs::create_dir_all(&child).unwrap();
        fs::create_dir_all(&parent).unwrap();
        init_repo(&child);
        init_repo(&parent);
        let git = |dir: &Path, args: &[&str]| {
            let output = Command::new("git")
                .arg("-C")
                .arg(dir)
                .args(["-c", "protocol.file.allow=always"])
                .args(args)
                .output()
                .unwrap();
            assert!(
                output.status.success(),
                "{}",
                String::from_utf8_lossy(&output.stderr)
            );
        };
        fs::write(child.join("c.txt"), "c\n").unwrap();
        git(&child, &["add", "--", "c.txt"]);
        git(&child, &["commit", "-q", "-m", "child"]);
        git(
            &parent,
            &["submodule", "add", "-q", child.to_str().unwrap(), "mod"],
        );
        git(&parent, &["commit", "-q", "-m", "add submodule"]);
        fs::write(parent.join("mod/new.txt"), "untracked\n").unwrap();
        let roots = LocalGit.discover(&parent).unwrap();
        assert_eq!(roots, vec![parent.clone(), parent.join("mod")]);
        let snapshot = LocalGit.snapshot(&parent).unwrap().unwrap();
        let change = snapshot
            .changes
            .iter()
            .find(|change| change.path == Path::new("mod"))
            .expect("dirty submodule is listed");
        let ChangeKind::Submodule(sub) = &change.kind else {
            panic!("expected a submodule change: {change:?}");
        };
        assert!(sub.untracked_content);
    }

    #[test]
    fn a_repository_above_the_opened_folder_owns_it() {
        let directory = tempfile::tempdir().unwrap();
        let top = canonical_path(directory.path()).unwrap();
        init_repo(&top);
        let inner = top.join("a/b");
        fs::create_dir_all(&inner).unwrap();
        fs::write(inner.join("x.txt"), "x\n").unwrap();
        assert_eq!(LocalGit.discover(&inner).unwrap(), vec![top.clone()]);
        let snapshot = LocalGit.snapshot(&inner).unwrap().unwrap();
        assert_eq!(snapshot.root, top);
        assert!(
            snapshot.changes.iter().any(|c| c.path.starts_with("a")) // untracked dirs are reported collapsed
        );
    }

    #[test]
    fn credentials_in_urls_are_redacted_from_output() {
        assert_eq!(
            redact_credentials("fatal: https://user:secret@example.com/r.git denied"),
            "fatal: https://***@example.com/r.git denied"
        );
        assert_eq!(
            redact_credentials("ssh://git@host/x and https://tok@h/y"),
            "ssh://***@host/x and https://***@h/y"
        );
        assert_eq!(redact_credentials("no urls here"), "no urls here");
        assert_eq!(
            redact_credentials("https://example.com/a@b"),
            "https://example.com/a@b"
        );
    }

    pub(super) fn git_ok(dir: &Path, args: &[&str]) {
        git_output(dir, args);
    }

    pub(super) fn git_output(dir: &Path, args: &[&str]) -> String {
        let output = Command::new("git")
            .arg("-C")
            .arg(dir)
            .args(args)
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "{args:?}: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        String::from_utf8_lossy(&output.stdout).into_owned()
    }

    #[test]
    fn remotes_report_separate_push_urls_without_credentials() {
        let directory = tempfile::tempdir().unwrap();
        let root = directory.path();
        init_repo(root);
        git_ok(
            root,
            &["remote", "add", "origin", "https://u:pw@example.com/a.git"],
        );
        git_ok(
            root,
            &[
                "remote",
                "set-url",
                "--push",
                "origin",
                "git@example.com:a.git",
            ],
        );
        git_ok(root, &["remote", "add", "backup", "/srv/backup.git"]);
        let mut remotes = read_remotes(root);
        remotes.sort_by(|a, b| a.name.cmp(&b.name));
        assert_eq!(remotes[0].name, "backup");
        assert_eq!(remotes[0].push_url, None);
        assert_eq!(remotes[1].fetch_url, "https://***@example.com/a.git");
        assert_eq!(
            remotes[1].push_url.as_deref(),
            Some("git@example.com:a.git")
        );
    }

    #[test]
    fn publish_and_fetch_work_against_a_local_bare_remote() {
        let directory = tempfile::tempdir().unwrap();
        let top = canonical_path(directory.path()).unwrap();
        let bare = top.join("remote.git");
        fs::create_dir_all(&bare).unwrap();
        git_ok(&bare, &["init", "--quiet", "--bare"]);
        let work = top.join("work");
        fs::create_dir_all(&work).unwrap();
        init_repo(&work);
        git_ok(&work, &["checkout", "-q", "-b", "main"]);
        fs::write(work.join("f.txt"), "one\n").unwrap();
        git_ok(&work, &["add", "--", "f.txt"]);
        git_ok(&work, &["commit", "-q", "-m", "first"]);
        git_ok(&work, &["remote", "add", "origin", bare.to_str().unwrap()]);
        let before = LocalGit.snapshot(&work).unwrap().unwrap();
        assert!(before.upstream.is_none());
        assert_eq!(before.last_commit.as_deref(), Some("first"));
        LocalGit.publish(&work, "origin", "main").unwrap();
        let after = LocalGit.snapshot(&work).unwrap().unwrap();
        assert_eq!(after.upstream.as_ref().unwrap().name, "origin/main");
        // A second clone commits; fetch brings the count behind without merging.
        let other = top.join("other");
        git_ok(
            &top,
            &[
                "clone",
                "-q",
                "-b",
                "main",
                bare.to_str().unwrap(),
                other.to_str().unwrap(),
            ],
        );
        git_ok(&other, &["config", "user.name", "T"]);
        git_ok(&other, &["config", "user.email", "t@example.invalid"]);
        git_ok(&other, &["config", "commit.gpgsign", "false"]);
        fs::write(other.join("g.txt"), "two\n").unwrap();
        git_ok(&other, &["add", "--", "g.txt"]);
        git_ok(&other, &["commit", "-q", "-m", "second"]);
        git_ok(&other, &["push", "-q", "origin", "main"]);
        LocalGit.fetch(&work).unwrap();
        let fetched = LocalGit.snapshot(&work).unwrap().unwrap();
        assert_eq!(fetched.upstream.unwrap().ahead_behind, Some((0, 1)));
        assert_eq!(fetched.last_commit.as_deref(), Some("first"));
        assert!(!work.join("g.txt").exists());
    }

    #[test]
    fn sync_commits_lists_what_is_only_local_and_only_upstream() {
        let directory = tempfile::tempdir().unwrap();
        let top = canonical_path(directory.path()).unwrap();
        let bare = top.join("remote.git");
        fs::create_dir_all(&bare).unwrap();
        git_ok(&bare, &["init", "--quiet", "--bare"]);
        let work = top.join("work");
        fs::create_dir_all(&work).unwrap();
        init_repo(&work);
        git_ok(&work, &["checkout", "-q", "-b", "main"]);
        fs::write(work.join("f.txt"), "one\n").unwrap();
        git_ok(&work, &["add", "--", "f.txt"]);
        git_ok(&work, &["commit", "-q", "-m", "first"]);
        // No upstream yet: nothing to compare against, and no error.
        assert_eq!(
            LocalGit.sync_commits(&work).unwrap(),
            SyncCommits::default()
        );
        git_ok(&work, &["remote", "add", "origin", bare.to_str().unwrap()]);
        LocalGit.publish(&work, "origin", "main").unwrap();
        assert_eq!(
            LocalGit.sync_commits(&work).unwrap(),
            SyncCommits::default()
        );

        fs::write(work.join("f.txt"), "two\n").unwrap();
        git_ok(&work, &["commit", "-q", "-am", "local only"]);
        let other = top.join("other");
        git_ok(
            &top,
            &[
                "clone",
                "-q",
                "-b",
                "main",
                bare.to_str().unwrap(),
                other.to_str().unwrap(),
            ],
        );
        git_ok(&other, &["config", "user.name", "T"]);
        git_ok(&other, &["config", "user.email", "t@example.invalid"]);
        git_ok(&other, &["config", "commit.gpgsign", "false"]);
        fs::write(other.join("g.txt"), "x\n").unwrap();
        git_ok(&other, &["add", "--", "g.txt"]);
        git_ok(&other, &["commit", "-q", "-m", "remote only"]);
        git_ok(&other, &["push", "-q", "origin", "main"]);
        LocalGit.fetch(&work).unwrap();

        let sync = LocalGit.sync_commits(&work).unwrap();
        let subjects = |commits: &[GitCommit]| {
            commits
                .iter()
                .map(|c| c.subject.clone())
                .collect::<Vec<_>>()
        };
        assert_eq!(subjects(&sync.outgoing), ["local only"]);
        assert_eq!(subjects(&sync.incoming), ["remote only"]);
        assert_eq!(sync.outgoing[0].id.len(), 40);
    }

    #[test]
    fn publish_rejects_option_like_names_and_fetch_without_remote_reports_failure() {
        let directory = tempfile::tempdir().unwrap();
        let root = directory.path();
        init_repo(root);
        assert!(LocalGit.publish(root, "--force", "main").is_err());
        assert!(LocalGit.publish(root, "origin", "").is_err());
        // With no remote there is nothing to fetch; no panic and no hang.
        let _ = LocalGit.fetch(root);
    }

    #[test]
    fn init_uses_the_chosen_branch_and_refuses_bad_names_and_existing_repositories() {
        let directory = tempfile::tempdir().unwrap();
        let root = canonical_path(directory.path()).unwrap();
        assert!(LocalGit.init(&root, "bad name").is_err());
        assert!(LocalGit.init(&root, "--bare").is_err());
        assert!(!root.join(".git").exists());
        LocalGit.init(&root, "trunk").unwrap();
        let snapshot = LocalGit.snapshot(&root).unwrap().unwrap();
        assert_eq!(snapshot.head, GitHead::Unborn("trunk".into()));
        assert!(
            LocalGit
                .init(&root, "trunk")
                .unwrap_err()
                .contains("already")
        );
    }

    #[test]
    fn multiline_commit_messages_keep_their_body() {
        let directory = tempfile::tempdir().unwrap();
        let root = directory.path();
        init_repo(root);
        fs::write(root.join("a.txt"), "a\n").unwrap();
        LocalGit.stage(root, &[PathBuf::from("a.txt")]).unwrap();
        LocalGit
            .commit(root, "Subject line\n\nBody paragraph.\n", false)
            .unwrap();
        let output = Command::new("git")
            .arg("-C")
            .arg(root)
            .args(["log", "-1", "--format=%B"])
            .output()
            .unwrap();
        let message = String::from_utf8_lossy(&output.stdout);
        assert!(
            message.starts_with("Subject line\n\nBody paragraph."),
            "{message}"
        );
    }

    fn repo_with_commit(root: &Path) {
        init_repo(root);
        git_ok(root, &["checkout", "-q", "-b", "main"]);
        fs::write(root.join("f.txt"), "base\n").unwrap();
        git_ok(root, &["add", "--", "f.txt"]);
        git_ok(root, &["commit", "-q", "-m", "base"]);
    }

    #[test]
    fn branches_can_be_created_listed_switched_renamed_and_safely_deleted() {
        let directory = tempfile::tempdir().unwrap();
        let root = canonical_path(directory.path()).unwrap();
        repo_with_commit(&root);
        LocalGit.create_branch(&root, "feature/a").unwrap();
        let listed = LocalGit.branches(&root).unwrap();
        assert!(listed.iter().any(|b| b.name == "feature/a" && b.current));
        assert!(
            listed.iter().all(|b| b.commit.len() == 40),
            "branches carry their commit id"
        );
        assert!(listed.iter().any(|b| b.name == "main" && !b.current));
        // Unmerged work is protected from deletion.
        fs::write(root.join("f.txt"), "feature\n").unwrap();
        git_ok(&root, &["commit", "-q", "-am", "feature work"]);
        LocalGit.switch_branch(&root, "main", false).unwrap();
        let error = LocalGit.delete_branch(&root, "feature/a").unwrap_err();
        assert!(error.contains("not fully merged"), "{error}");
        LocalGit
            .rename_branch(&root, "feature/a", "feature/b")
            .unwrap();
        let names: Vec<_> = LocalGit
            .branches(&root)
            .unwrap()
            .into_iter()
            .map(|b| b.name)
            .collect();
        assert!(
            names.contains(&"feature/b".to_owned()) && !names.contains(&"feature/a".to_owned())
        );
        git_ok(&root, &["merge", "-q", "feature/b"]);
        LocalGit.delete_branch(&root, "feature/b").unwrap();
    }

    #[test]
    fn option_like_and_invalid_branch_names_are_rejected_before_running_git() {
        let directory = tempfile::tempdir().unwrap();
        let root = canonical_path(directory.path()).unwrap();
        repo_with_commit(&root);
        for name in ["--force", "-x", "", "bad name", "a..b", "ends.lock"] {
            assert!(LocalGit.create_branch(&root, name).is_err(), "{name}");
            assert!(
                LocalGit.switch_branch(&root, name, false).is_err(),
                "{name}"
            );
        }
        assert!(LocalGit.rename_branch(&root, "main", "-bad").is_err());
        assert!(LocalGit.delete_branch(&root, "--force").is_err());
    }

    #[test]
    fn switching_refuses_to_overwrite_local_edits_and_keeps_them() {
        let directory = tempfile::tempdir().unwrap();
        let root = canonical_path(directory.path()).unwrap();
        repo_with_commit(&root);
        LocalGit.create_branch(&root, "other").unwrap();
        fs::write(root.join("f.txt"), "other\n").unwrap();
        git_ok(&root, &["commit", "-q", "-am", "other"]);
        LocalGit.switch_branch(&root, "main", false).unwrap();
        fs::write(root.join("f.txt"), "my unsaved-on-disk edit\n").unwrap();
        assert!(LocalGit.switch_branch(&root, "other", false).is_err());
        assert_eq!(
            fs::read_to_string(root.join("f.txt")).unwrap(),
            "my unsaved-on-disk edit\n"
        );
        assert!(
            LocalGit
                .branches(&root)
                .unwrap()
                .iter()
                .any(|b| b.name == "main" && b.current)
        );
    }

    #[test]
    fn remote_branches_create_tracking_branches_and_occupied_branches_are_reported() {
        let directory = tempfile::tempdir().unwrap();
        let top = canonical_path(directory.path()).unwrap();
        let bare = top.join("remote.git");
        fs::create_dir_all(&bare).unwrap();
        git_ok(&bare, &["init", "--quiet", "--bare"]);
        let work = top.join("work");
        fs::create_dir_all(&work).unwrap();
        repo_with_commit(&work);
        git_ok(&work, &["remote", "add", "origin", bare.to_str().unwrap()]);
        git_ok(&work, &["branch", "shared"]);
        git_ok(&work, &["push", "-q", "origin", "main", "shared"]);
        git_ok(&work, &["fetch", "-q"]);
        git_ok(&work, &["branch", "--delete", "shared"]);
        let listed = LocalGit.branches(&work).unwrap();
        assert!(listed.iter().any(|b| b.name == "origin/shared" && b.remote));
        assert!(!listed.iter().any(|b| b.name.ends_with("/HEAD")));
        LocalGit
            .switch_branch(&work, "origin/shared", true)
            .unwrap();
        let listed = LocalGit.branches(&work).unwrap();
        let shared = listed.iter().find(|b| b.name == "shared").unwrap();
        assert!(shared.current);
        assert_eq!(shared.upstream.as_deref(), Some("origin/shared"));
        // A second worktree sees `shared` as occupied by the first.
        let linked = top.join("linked");
        git_ok(
            &work,
            &[
                "worktree",
                "add",
                "-q",
                "-b",
                "side",
                linked.to_str().unwrap(),
            ],
        );
        let from_linked = LocalGit.branches(&linked).unwrap();
        let occupied = from_linked.iter().find(|b| b.name == "shared").unwrap();
        assert_eq!(
            occupied.checked_out_at.as_deref().and_then(canonical_path),
            Some(work.clone())
        );
        let own = from_linked.iter().find(|b| b.name == "side").unwrap();
        assert!(own.checked_out_at.is_none() && own.current);
    }

    /// main and `other` both change f.txt differently; the merge of `other`
    /// into main stops in a conflict.
    fn conflicted_merge(root: &Path) {
        repo_with_commit(root);
        git_ok(root, &["checkout", "-q", "-b", "other"]);
        fs::write(root.join("f.txt"), "other\n").unwrap();
        git_ok(root, &["commit", "-q", "-am", "other"]);
        git_ok(root, &["checkout", "-q", "main"]);
        fs::write(root.join("f.txt"), "main\n").unwrap();
        git_ok(root, &["commit", "-q", "-am", "main"]);
        let merge = Command::new("git")
            .arg("-C")
            .arg(root)
            .args(["merge", "other"])
            .output()
            .unwrap();
        assert!(!merge.status.success());
    }

    fn only_conflict(root: &Path) -> GitChange {
        let snapshot = LocalGit.snapshot(root).unwrap().unwrap();
        snapshot
            .changes
            .into_iter()
            .find(|change| change.is_conflict())
            .expect("a conflict")
    }

    #[test]
    fn choosing_a_side_resolves_the_conflict_and_the_merge_can_be_continued() {
        let directory = tempfile::tempdir().unwrap();
        let root = canonical_path(directory.path()).unwrap();
        conflicted_merge(&root);
        // Continuing with unresolved conflicts is refused by Git and changes nothing.
        assert!(
            LocalGit
                .operation(&root, RepoState::Merge, OperationAction::Continue)
                .is_err()
        );
        assert_eq!(
            LocalGit.snapshot(&root).unwrap().unwrap().state,
            RepoState::Merge
        );
        LocalGit
            .resolve_conflict(&root, &only_conflict(&root), ConflictSide::Theirs)
            .unwrap();
        assert_eq!(fs::read_to_string(root.join("f.txt")).unwrap(), "other\n");
        LocalGit
            .operation(&root, RepoState::Merge, OperationAction::Continue)
            .unwrap();
        let snapshot = LocalGit.snapshot(&root).unwrap().unwrap();
        assert_eq!(snapshot.state, RepoState::Clean);
        assert!(snapshot.changes.is_empty());
    }

    #[test]
    fn aborting_a_merge_restores_the_branch_and_skip_is_refused_for_merges() {
        let directory = tempfile::tempdir().unwrap();
        let root = canonical_path(directory.path()).unwrap();
        conflicted_merge(&root);
        assert!(
            LocalGit
                .operation(&root, RepoState::Merge, OperationAction::Skip)
                .is_err()
        );
        LocalGit
            .operation(&root, RepoState::Merge, OperationAction::Abort)
            .unwrap();
        assert_eq!(fs::read_to_string(root.join("f.txt")).unwrap(), "main\n");
        assert_eq!(
            LocalGit.snapshot(&root).unwrap().unwrap().state,
            RepoState::Clean
        );
        assert!(
            LocalGit
                .operation(&root, RepoState::Clean, OperationAction::Abort)
                .is_err()
        );
    }

    #[test]
    fn rebase_conflicts_can_be_resolved_continued_skipped_and_aborted() {
        let directory = tempfile::tempdir().unwrap();
        let root = canonical_path(directory.path()).unwrap();
        repo_with_commit(&root);
        git_ok(&root, &["checkout", "-q", "-b", "topic"]);
        fs::write(root.join("f.txt"), "topic\n").unwrap();
        git_ok(&root, &["commit", "-q", "-am", "topic"]);
        git_ok(&root, &["checkout", "-q", "main"]);
        fs::write(root.join("f.txt"), "main\n").unwrap();
        git_ok(&root, &["commit", "-q", "-am", "main"]);
        git_ok(&root, &["checkout", "-q", "topic"]);
        let start = || {
            let _ = Command::new("git")
                .arg("-C")
                .arg(&root)
                .args(["rebase", "main"])
                .output()
                .unwrap();
        };
        // Abort returns to the original branch state.
        start();
        assert_eq!(
            LocalGit.snapshot(&root).unwrap().unwrap().state,
            RepoState::Rebase
        );
        LocalGit
            .operation(&root, RepoState::Rebase, OperationAction::Abort)
            .unwrap();
        assert_eq!(fs::read_to_string(root.join("f.txt")).unwrap(), "topic\n");
        // Skip drops the conflicting commit.
        start();
        LocalGit
            .operation(&root, RepoState::Rebase, OperationAction::Skip)
            .unwrap();
        assert_eq!(fs::read_to_string(root.join("f.txt")).unwrap(), "main\n");
        assert_eq!(
            LocalGit.snapshot(&root).unwrap().unwrap().state,
            RepoState::Clean
        );
        // Reset to try continue: pick "ours" (upstream side) and continue.
        git_ok(&root, &["reset", "-q", "--hard", "topic@{1}"]);
        start();
        LocalGit
            .resolve_conflict(&root, &only_conflict(&root), ConflictSide::Ours)
            .unwrap();
        assert_eq!(fs::read_to_string(root.join("f.txt")).unwrap(), "main\n");
        LocalGit
            .operation(&root, RepoState::Rebase, OperationAction::Continue)
            .unwrap();
        assert_eq!(
            LocalGit.snapshot(&root).unwrap().unwrap().state,
            RepoState::Clean
        );
    }

    #[test]
    fn choosing_the_deleting_side_removes_the_file_and_the_other_side_keeps_it() {
        let directory = tempfile::tempdir().unwrap();
        let root = canonical_path(directory.path()).unwrap();
        repo_with_commit(&root);
        git_ok(&root, &["checkout", "-q", "-b", "other"]);
        fs::write(root.join("f.txt"), "changed on other\n").unwrap();
        git_ok(&root, &["commit", "-q", "-am", "modify"]);
        git_ok(&root, &["checkout", "-q", "main"]);
        git_ok(&root, &["rm", "-q", "--", "f.txt"]);
        git_ok(&root, &["commit", "-q", "-m", "delete"]);
        let merge = Command::new("git")
            .arg("-C")
            .arg(&root)
            .args(["merge", "other"])
            .output()
            .unwrap();
        assert!(!merge.status.success());
        let conflict = only_conflict(&root);
        assert_eq!((conflict.index, conflict.worktree), ('D', 'U'));
        // "Ours" deleted the file, so keeping ours removes it.
        LocalGit
            .resolve_conflict(&root, &conflict, ConflictSide::Ours)
            .unwrap();
        assert!(!root.join("f.txt").exists());
        LocalGit
            .operation(&root, RepoState::Merge, OperationAction::Abort)
            .unwrap();
        let _ = Command::new("git")
            .arg("-C")
            .arg(&root)
            .args(["merge", "other"])
            .output()
            .unwrap();
        LocalGit
            .resolve_conflict(&root, &only_conflict(&root), ConflictSide::Theirs)
            .unwrap();
        assert_eq!(
            fs::read_to_string(root.join("f.txt")).unwrap(),
            "changed on other\n"
        );
    }

    #[test]
    fn side_labels_swap_meaning_for_a_rebase() {
        assert_eq!(
            RepoState::Merge.side_labels().0,
            "Use current branch version"
        );
        assert_eq!(RepoState::Rebase.side_labels().0, "Use upstream version");
        assert!(RepoState::Rebase.side_labels().1.contains("your commit"));
        let plain = GitChange::new("a.rs", 'M', ' ');
        assert!(
            LocalGit
                .resolve_conflict(Path::new("."), &plain, ConflictSide::Ours)
                .is_err()
        );
    }

    #[test]
    fn stash_push_list_inspect_apply_pop_and_drop_work_by_commit_id() {
        let directory = tempfile::tempdir().unwrap();
        let root = canonical_path(directory.path()).unwrap();
        repo_with_commit(&root);
        assert!(
            LocalGit
                .stash_push(&root, "", false)
                .unwrap_err()
                .contains("no local changes")
        );
        fs::write(root.join("f.txt"), "tracked edit\n").unwrap();
        fs::write(root.join("new.txt"), "untracked\n").unwrap();
        // Untracked files are only stashed when explicitly requested.
        LocalGit.stash_push(&root, "first", false).unwrap();
        assert!(root.join("new.txt").exists());
        assert_eq!(fs::read_to_string(root.join("f.txt")).unwrap(), "base\n");
        fs::write(root.join("f.txt"), "second edit\n").unwrap();
        LocalGit.stash_push(&root, "with untracked", true).unwrap();
        assert!(!root.join("new.txt").exists());
        let stashes = LocalGit.stashes(&root).unwrap();
        assert_eq!(stashes.len(), 2);
        assert!(stashes[0].message.contains("with untracked"));
        let files = LocalGit.stash_files(&root, &stashes[0].id).unwrap();
        assert!(
            files
                .iter()
                .any(|(status, path)| status == "M" && path == "f.txt")
        );
        assert!(
            files
                .iter()
                .any(|(status, path)| status == "U" && path == "new.txt")
        );
        // Apply keeps the stash; pop removes it.
        LocalGit
            .stash_apply(&root, &stashes[0].id, false, false)
            .unwrap();
        assert_eq!(
            fs::read_to_string(root.join("f.txt")).unwrap(),
            "second edit\n"
        );
        assert_eq!(LocalGit.stashes(&root).unwrap().len(), 2);
        git_ok(&root, &["checkout", "-q", "--", "f.txt"]);
        fs::remove_file(root.join("new.txt")).unwrap();
        LocalGit
            .stash_apply(&root, &stashes[0].id, false, true)
            .unwrap();
        assert_eq!(LocalGit.stashes(&root).unwrap().len(), 1);
        // The remaining entry shifted to index 0; the old id still finds it.
        LocalGit.stash_drop(&root, &stashes[1].id).unwrap();
        assert!(LocalGit.stashes(&root).unwrap().is_empty());
        let error = LocalGit.stash_drop(&root, &stashes[1].id).unwrap_err();
        assert!(error.contains("no longer exists"), "{error}");
        assert!(LocalGit.stash_drop(&root, "stash@{0}").is_err());
    }

    #[test]
    fn a_conflicting_pop_keeps_the_stash() {
        let directory = tempfile::tempdir().unwrap();
        let root = canonical_path(directory.path()).unwrap();
        repo_with_commit(&root);
        fs::write(root.join("f.txt"), "stashed\n").unwrap();
        LocalGit.stash_push(&root, "work", false).unwrap();
        fs::write(root.join("f.txt"), "committed elsewhere\n").unwrap();
        git_ok(&root, &["commit", "-q", "-am", "diverge"]);
        let id = LocalGit.stashes(&root).unwrap()[0].id.clone();
        let error = LocalGit.stash_apply(&root, &id, false, true).unwrap_err();
        assert!(error.contains("The stash was kept"), "{error}");
        assert_eq!(LocalGit.stashes(&root).unwrap().len(), 1);
    }

    #[test]
    fn log_pages_are_anchored_so_new_commits_do_not_shift_later_pages() {
        let directory = tempfile::tempdir().unwrap();
        let root = canonical_path(directory.path()).unwrap();
        assert!(
            LocalGit
                .log(&root, &GitLogQuery::default(), None, 0, 10)
                .is_err()
                || LocalGit
                    .log(&root, &GitLogQuery::default(), None, 0, 10)
                    .unwrap()
                    .commits
                    .is_empty()
        );
        repo_with_commit(&root);
        assert!(
            LocalGit
                .log(&root, &GitLogQuery::default(), None, 0, 10)
                .unwrap()
                .commits
                .len()
                == 1
        );
        for n in 1..=5 {
            fs::write(root.join("f.txt"), format!("{n}\n")).unwrap();
            git_ok(&root, &["commit", "-q", "-am", &format!("commit {n}")]);
        }
        git_ok(&root, &["tag", "v1"]);
        let first = LocalGit
            .log(&root, &GitLogQuery::default(), None, 0, 4)
            .unwrap();
        assert_eq!(first.commits.len(), 4);
        assert!(first.has_more);
        assert_eq!(first.commits[0].subject, "commit 5");
        assert!(first.commits[0].refs.iter().any(|r| r.contains("main")));
        assert!(first.commits[0].refs.iter().any(|r| r == "tag: v1"));
        assert_eq!(first.commits[0].author, "Test");
        // A commit made after page one must not push rows into page two.
        fs::write(root.join("f.txt"), "late\n").unwrap();
        git_ok(&root, &["commit", "-q", "-am", "late"]);
        let second = LocalGit
            .log(&root, &GitLogQuery::default(), Some(&first.anchor), 4, 4)
            .unwrap();
        assert_eq!(second.commits.len(), 2);
        assert!(!second.has_more);
        assert_eq!(second.commits[0].subject, "commit 1");
        let ids: Vec<_> = first
            .commits
            .iter()
            .chain(&second.commits)
            .map(|c| &c.id)
            .collect();
        let mut unique = ids.clone();
        unique.sort();
        unique.dedup();
        assert_eq!(unique.len(), ids.len(), "no duplicated rows across pages");
        assert!(
            LocalGit
                .log(&root, &GitLogQuery::default(), Some("--all"), 0, 4)
                .is_err()
        );
        assert!(
            LocalGit
                .log(&root, &GitLogQuery::default(), Some("HEAD"), 0, 4)
                .is_err()
        );
    }

    #[test]
    fn commit_details_cover_root_rename_and_merge_commits() {
        let directory = tempfile::tempdir().unwrap();
        let root = canonical_path(directory.path()).unwrap();
        repo_with_commit(&root);
        let page = LocalGit
            .log(&root, &GitLogQuery::default(), None, 0, 5)
            .unwrap();
        let root_commit = &page.commits[0];
        assert!(root_commit.parents.is_empty());
        let details = LocalGit.commit_details(&root, &root_commit.id, 0).unwrap();
        assert_eq!(details.files[0].label(), "A  f.txt");
        assert_eq!(details.message, "base");
        git_ok(&root, &["mv", "f.txt", "g.txt"]);
        git_ok(&root, &["commit", "-q", "-m", "rename\n\nBody text."]);
        let renamed = LocalGit
            .log(&root, &GitLogQuery::default(), None, 0, 1)
            .unwrap()
            .commits
            .remove(0);
        let details = LocalGit.commit_details(&root, &renamed.id, 0).unwrap();
        assert_eq!(details.files[0].label(), "R100  f.txt -> g.txt");
        assert_eq!(details.message, "rename\n\nBody text.");
        // A merge reports its changes against the first parent.
        git_ok(&root, &["checkout", "-q", "-b", "side"]);
        fs::write(root.join("side.txt"), "s\n").unwrap();
        git_ok(&root, &["add", "--", "side.txt"]);
        git_ok(&root, &["commit", "-q", "-m", "side"]);
        git_ok(&root, &["checkout", "-q", "main"]);
        fs::write(root.join("main.txt"), "m\n").unwrap();
        git_ok(&root, &["add", "--", "main.txt"]);
        git_ok(&root, &["commit", "-q", "-m", "main work"]);
        git_ok(
            &root,
            &["merge", "-q", "--no-ff", "-m", "merge side", "side"],
        );
        let merge = LocalGit
            .log(&root, &GitLogQuery::default(), None, 0, 1)
            .unwrap()
            .commits
            .remove(0);
        assert_eq!(merge.parents.len(), 2);
        let details = LocalGit.commit_details(&root, &merge.id, 0).unwrap();
        assert_eq!(details.files[0].label(), "A  side.txt");
        // Against the second parent the merge instead brings in main's file.
        let second = LocalGit.commit_details(&root, &merge.id, 1).unwrap();
        assert_eq!(second.files[0].label(), "A  main.txt");
        assert!(LocalGit.commit_details(&root, "HEAD", 0).is_err());
    }

    #[test]
    fn commit_comparisons_are_read_only_and_cover_modify_add_delete_rename_and_root() {
        let directory = tempfile::tempdir().unwrap();
        let root = canonical_path(directory.path()).unwrap();
        repo_with_commit(&root);
        let first = LocalGit
            .log(&root, &GitLogQuery::default(), None, 0, 1)
            .unwrap()
            .commits
            .remove(0);
        let details = LocalGit.commit_details(&root, &first.id, 0).unwrap();
        let cmp = LocalGit
            .commit_comparison(&root, &first.id, 0, &details.files[0])
            .unwrap();
        assert_eq!(cmp.base, "");
        assert_eq!(cmp.changed.as_deref(), Some("base\n"));
        assert!(cmp.new_lines.contains(&1));
        fs::write(root.join("f.txt"), "base\nmore\n").unwrap();
        fs::write(root.join("keep.txt"), "k\n").unwrap();
        git_ok(&root, &["add", "--", "keep.txt"]);
        git_ok(&root, &["commit", "-q", "-am", "modify and add"]);
        let second = LocalGit
            .log(&root, &GitLogQuery::default(), None, 0, 1)
            .unwrap()
            .commits
            .remove(0);
        let details = LocalGit.commit_details(&root, &second.id, 0).unwrap();
        let modified = details.files.iter().find(|f| f.path == "f.txt").unwrap();
        let cmp = LocalGit
            .commit_comparison(&root, &second.id, 0, modified)
            .unwrap();
        assert_eq!(cmp.base, "base\n");
        assert_eq!(cmp.changed.as_deref(), Some("base\nmore\n"));
        assert!(cmp.new_lines.contains(&2) && cmp.old_lines.is_empty());
        git_ok(&root, &["mv", "keep.txt", "moved.txt"]);
        git_ok(&root, &["rm", "-q", "--", "f.txt"]);
        git_ok(&root, &["commit", "-q", "-m", "rename and delete"]);
        let third = LocalGit
            .log(&root, &GitLogQuery::default(), None, 0, 1)
            .unwrap()
            .commits
            .remove(0);
        let details = LocalGit.commit_details(&root, &third.id, 0).unwrap();
        let renamed = details
            .files
            .iter()
            .find(|f| f.path == "moved.txt")
            .unwrap();
        assert_eq!(renamed.old_path.as_deref(), Some("keep.txt"));
        let cmp = LocalGit
            .commit_comparison(&root, &third.id, 0, renamed)
            .unwrap();
        assert_eq!(
            (cmp.base.as_str(), cmp.changed.as_deref()),
            ("k\n", Some("k\n"))
        );
        let deleted = details.files.iter().find(|f| f.path == "f.txt").unwrap();
        let cmp = LocalGit
            .commit_comparison(&root, &third.id, 0, deleted)
            .unwrap();
        assert_eq!(cmp.changed.as_deref(), Some(""));
        assert!(cmp.old_lines.contains(&1));
        // Reading history never changes the worktree or index.
        assert!(
            LocalGit
                .snapshot(&root)
                .unwrap()
                .unwrap()
                .changes
                .is_empty()
        );
        // Paths cannot leave the repository.
        let escape = GitCommitFile {
            status: "M".into(),
            path: "../outside".into(),
            old_path: None,
        };
        assert!(
            LocalGit
                .commit_comparison(&root, &third.id, 0, &escape)
                .is_err()
        );
        assert!(
            LocalGit
                .commit_comparison(&root, "HEAD", 0, deleted)
                .is_err()
        );
    }

    #[test]
    fn merge_comparisons_follow_the_chosen_parent_and_binary_files_are_not_previewed() {
        let directory = tempfile::tempdir().unwrap();
        let root = canonical_path(directory.path()).unwrap();
        repo_with_commit(&root);
        git_ok(&root, &["checkout", "-q", "-b", "side"]);
        fs::write(root.join("f.txt"), "side\n").unwrap();
        fs::write(root.join("bin.dat"), [0u8, 1, 2, 0, 255]).unwrap();
        git_ok(&root, &["add", "--", "bin.dat"]);
        git_ok(&root, &["commit", "-q", "-am", "side change"]);
        git_ok(&root, &["checkout", "-q", "main"]);
        fs::write(root.join("other.txt"), "o\n").unwrap();
        git_ok(&root, &["add", "--", "other.txt"]);
        git_ok(&root, &["commit", "-q", "-m", "main change"]);
        git_ok(&root, &["merge", "-q", "--no-ff", "-m", "merge", "side"]);
        let merge = LocalGit
            .log(&root, &GitLogQuery::default(), None, 0, 1)
            .unwrap()
            .commits
            .remove(0);
        let first = LocalGit.commit_details(&root, &merge.id, 0).unwrap();
        let f_vs_main = first.files.iter().find(|f| f.path == "f.txt").unwrap();
        let cmp = LocalGit
            .commit_comparison(&root, &merge.id, 0, f_vs_main)
            .unwrap();
        assert_eq!(
            (cmp.base.as_str(), cmp.changed.as_deref()),
            ("base\n", Some("side\n"))
        );
        let second = LocalGit.commit_details(&root, &merge.id, 1).unwrap();
        assert!(second.files.iter().all(|f| f.path != "f.txt"));
        let other = second.files.iter().find(|f| f.path == "other.txt").unwrap();
        let cmp = LocalGit
            .commit_comparison(&root, &merge.id, 1, other)
            .unwrap();
        assert_eq!(cmp.changed.as_deref(), Some("o\n"));
        let binary = first.files.iter().find(|f| f.path == "bin.dat").unwrap();
        assert!(
            LocalGit
                .commit_comparison(&root, &merge.id, 0, binary)
                .is_err()
        );
    }

    fn commit_as(root: &Path, author: &str, message: &str) {
        git_ok(
            root,
            &[
                "-c",
                &format!("user.name={author}"),
                "commit",
                "-q",
                "-am",
                message,
            ],
        );
    }

    #[test]
    fn history_filters_by_message_author_reference_path_and_commit_id() {
        let directory = tempfile::tempdir().unwrap();
        let root = canonical_path(directory.path()).unwrap();
        repo_with_commit(&root);
        fs::write(root.join("f.txt"), "1\n").unwrap();
        commit_as(&root, "Alice", "Fix the Parser bug");
        git_ok(&root, &["tag", "v1"]);
        git_ok(&root, &["checkout", "-q", "-b", "topic"]);
        fs::write(root.join("f.txt"), "2\n").unwrap();
        commit_as(&root, "Bob", "Add feature (wip)");
        git_ok(&root, &["checkout", "-q", "main"]);
        let query = |f: &dyn Fn(&mut GitLogQuery)| {
            let mut query = GitLogQuery::default();
            f(&mut query);
            LocalGit.log(&root, &query, None, 0, 50).unwrap()
        };
        // Case-insensitive, literal message search (parentheses are not regex).
        assert_eq!(query(&|q| q.text = "parser".into()).commits.len(), 1);
        assert_eq!(
            query(&|q| q.text = "(wip)".into()).commits.len(),
            0,
            "wip is on topic only"
        );
        assert_eq!(query(&|q| q.author = "alice".into()).commits.len(), 1);
        // A reference changes the starting point.
        let topic = query(&|q| q.reference = Some("topic".into()));
        assert_eq!(topic.commits[0].subject, "Add feature (wip)");
        assert_eq!(topic.commits.len(), 3);
        assert_eq!(query(&|q| q.reference = Some("v1".into())).commits.len(), 2);
        assert!(
            LocalGit
                .log(
                    &root,
                    &GitLogQuery {
                        reference: Some("--all".into()),
                        ..Default::default()
                    },
                    None,
                    0,
                    5
                )
                .is_err()
        );
        assert!(
            LocalGit
                .log(
                    &root,
                    &GitLogQuery {
                        reference: Some("nope".into()),
                        ..Default::default()
                    },
                    None,
                    0,
                    5
                )
                .is_err()
        );
        // A full or abbreviated id shows exactly that commit.
        let head = LocalGit
            .log(&root, &GitLogQuery::default(), None, 0, 1)
            .unwrap()
            .commits
            .remove(0);
        let by_id = query(&|q| q.text = head.id[..8].to_owned());
        assert_eq!(by_id.commits.len(), 1);
        assert_eq!(by_id.commits[0].id, head.id);
        // Option-like search text is data, not a flag.
        assert!(
            LocalGit
                .log(
                    &root,
                    &GitLogQuery {
                        text: "--all".into(),
                        ..Default::default()
                    },
                    None,
                    0,
                    5
                )
                .unwrap()
                .commits
                .is_empty()
        );
        let refs = LocalGit.history_refs(&root).unwrap();
        assert!(refs.contains(&"topic".to_owned()) && refs.contains(&"v1".to_owned()));
    }

    #[test]
    fn file_history_follows_renames_and_rejects_bad_paths() {
        let directory = tempfile::tempdir().unwrap();
        let root = canonical_path(directory.path()).unwrap();
        repo_with_commit(&root);
        fs::write(root.join("f.txt"), "base\nsecond line\nthird line\n").unwrap();
        commit_as(&root, "A", "edit before rename");
        git_ok(&root, &["mv", "f.txt", "renamed.txt"]);
        git_ok(&root, &["commit", "-q", "-m", "rename"]);
        fs::write(root.join("other.txt"), "x\n").unwrap();
        git_ok(&root, &["add", "--", "other.txt"]);
        git_ok(&root, &["commit", "-q", "-m", "unrelated"]);
        let history = LocalGit
            .log(
                &root,
                &GitLogQuery {
                    path: Some("renamed.txt".into()),
                    ..Default::default()
                },
                None,
                0,
                20,
            )
            .unwrap();
        let subjects: Vec<_> = history.commits.iter().map(|c| c.subject.as_str()).collect();
        assert_eq!(subjects, ["rename", "edit before rename", "base"]);
        for bad in ["../x", "/abs", "", "a/../../b"] {
            let query = GitLogQuery {
                path: Some(bad.into()),
                ..Default::default()
            };
            assert!(LocalGit.log(&root, &query, None, 0, 5).is_err(), "{bad}");
        }
    }

    #[test]
    fn blame_attributes_lines_and_marks_uncommitted_ones() {
        let directory = tempfile::tempdir().unwrap();
        let root = canonical_path(directory.path()).unwrap();
        repo_with_commit(&root);
        fs::write(root.join("f.txt"), "base\nadded by bob\n").unwrap();
        commit_as(&root, "Bob", "bob's line");
        fs::write(root.join("f.txt"), "base\nadded by bob\nlocal edit\n").unwrap();
        let lines = LocalGit.blame(&root, "f.txt").unwrap();
        assert_eq!(lines.len(), 3);
        assert_eq!(
            (lines[0].author.as_str(), lines[0].summary.as_str()),
            ("Test", "base")
        );
        assert_eq!(
            (lines[1].author.as_str(), lines[1].text.as_str()),
            ("Bob", "added by bob")
        );
        assert!(lines[2].is_uncommitted() && lines[2].text == "local edit");
        assert!(!lines[0].is_uncommitted() && lines[0].commit.len() == 40);
        assert!(LocalGit.blame(&root, "../f.txt").is_err());
        assert!(LocalGit.blame(&root, "missing.txt").is_err());
        fs::write(
            root.join("big.txt"),
            vec![b'x'; (MAX_BLAME_BYTES as usize) + 1],
        )
        .unwrap();
        assert!(
            LocalGit
                .blame(&root, "big.txt")
                .unwrap_err()
                .contains("too large")
        );
    }

    #[test]
    fn blame_parser_reuses_commit_details_for_repeated_commits() {
        let id = "a".repeat(40);
        let text = format!(
            "{id} 1 1 2\nauthor Ann\nauthor-time 100\nsummary first\nfilename f\n\tone\n{id} 2 2\n\ttwo\n"
        );
        let lines = parse_blame(&text).unwrap();
        assert_eq!(lines.len(), 2);
        assert_eq!(lines[1].author, "Ann");
        assert_eq!(lines[1].time, 100);
        assert_eq!(lines[1].text, "two");
        assert!(parse_blame("\tstray").is_err());
    }

    fn head_id(root: &Path) -> String {
        rev_parse(root, "HEAD^{commit}").unwrap()
    }

    fn run_action(root: &Path, action: &HistoryAction) -> Result<(), String> {
        let plan = LocalGit.plan_history_action(root, action)?;
        LocalGit.apply_history_action(root, action, &plan.head)
    }

    /// main: base -> m1; topic: base -> t1 (diverged).
    fn diverged(root: &Path) -> (String, String) {
        repo_with_commit(root);
        git_ok(root, &["checkout", "-q", "-b", "topic"]);
        fs::write(root.join("t.txt"), "t\n").unwrap();
        git_ok(root, &["add", "--", "t.txt"]);
        git_ok(root, &["commit", "-q", "-m", "t1"]);
        let topic = head_id(root);
        git_ok(root, &["checkout", "-q", "main"]);
        fs::write(root.join("m.txt"), "m\n").unwrap();
        git_ok(root, &["add", "--", "m.txt"]);
        git_ok(root, &["commit", "-q", "-m", "m1"]);
        (head_id(root), topic)
    }

    #[test]
    fn merge_plans_describe_fast_forward_merge_commit_and_nothing_to_do() {
        let directory = tempfile::tempdir().unwrap();
        let root = canonical_path(directory.path()).unwrap();
        let (main_tip, topic) = diverged(&root);
        let plan = LocalGit
            .plan_history_action(
                &root,
                &HistoryAction::Merge {
                    target: topic.clone(),
                    no_ff: false,
                },
            )
            .unwrap();
        assert_eq!(plan.head, main_tip);
        assert!(
            plan.lines
                .iter()
                .any(|l| l.contains("1 commit(s) will be added"))
        );
        assert!(
            plan.lines
                .iter()
                .any(|l| l.contains("merge commit is created"))
        );
        assert!(plan.blocked.is_none());
        run_action(
            &root,
            &HistoryAction::Merge {
                target: topic.clone(),
                no_ff: false,
            },
        )
        .unwrap();
        assert_eq!(
            LocalGit
                .log(&root, &GitLogQuery::default(), None, 0, 1)
                .unwrap()
                .commits[0]
                .parents
                .len(),
            2
        );
        let again = LocalGit
            .plan_history_action(
                &root,
                &HistoryAction::Merge {
                    target: topic,
                    no_ff: false,
                },
            )
            .unwrap();
        assert!(again.blocked.unwrap().contains("Already up to date"));
    }

    #[test]
    fn a_fast_forward_merge_creates_no_commit_unless_no_ff_is_chosen() {
        let directory = tempfile::tempdir().unwrap();
        let root = canonical_path(directory.path()).unwrap();
        repo_with_commit(&root);
        git_ok(&root, &["checkout", "-q", "-b", "ahead"]);
        fs::write(root.join("a.txt"), "a\n").unwrap();
        git_ok(&root, &["add", "--", "a.txt"]);
        git_ok(&root, &["commit", "-q", "-m", "ahead"]);
        let ahead = head_id(&root);
        git_ok(&root, &["checkout", "-q", "main"]);
        let plan = LocalGit
            .plan_history_action(
                &root,
                &HistoryAction::Merge {
                    target: ahead.clone(),
                    no_ff: false,
                },
            )
            .unwrap();
        assert!(plan.lines.iter().any(|l| l.contains("fast-forwards")));
        run_action(
            &root,
            &HistoryAction::Merge {
                target: ahead.clone(),
                no_ff: false,
            },
        )
        .unwrap();
        assert_eq!(head_id(&root), ahead);
        git_ok(&root, &["reset", "-q", "--hard", "HEAD~1"]);
        run_action(
            &root,
            &HistoryAction::Merge {
                target: ahead,
                no_ff: true,
            },
        )
        .unwrap();
        assert_eq!(
            LocalGit
                .log(&root, &GitLogQuery::default(), None, 0, 1)
                .unwrap()
                .commits[0]
                .parents
                .len(),
            2
        );
    }

    #[test]
    fn a_conflicting_merge_stops_in_the_merge_state_and_stale_plans_are_refused() {
        let directory = tempfile::tempdir().unwrap();
        let root = canonical_path(directory.path()).unwrap();
        repo_with_commit(&root);
        git_ok(&root, &["checkout", "-q", "-b", "other"]);
        fs::write(root.join("f.txt"), "other\n").unwrap();
        git_ok(&root, &["commit", "-q", "-am", "other"]);
        let other = head_id(&root);
        git_ok(&root, &["checkout", "-q", "main"]);
        fs::write(root.join("f.txt"), "main\n").unwrap();
        git_ok(&root, &["commit", "-q", "-am", "main"]);
        let action = HistoryAction::Merge {
            target: other,
            no_ff: false,
        };
        let plan = LocalGit.plan_history_action(&root, &action).unwrap();
        // Another commit lands after the plan was shown.
        fs::write(root.join("late.txt"), "l\n").unwrap();
        git_ok(&root, &["add", "--", "late.txt"]);
        git_ok(&root, &["commit", "-q", "-m", "late"]);
        let stale = LocalGit
            .apply_history_action(&root, &action, &plan.head)
            .unwrap_err();
        assert!(stale.contains("changed since"), "{stale}");
        assert!(LocalGit.snapshot(&root).unwrap().unwrap().state == RepoState::Clean);
        let error = run_action(&root, &action).unwrap_err();
        assert!(error.to_lowercase().contains("conflict"), "{error}");
        assert_eq!(
            LocalGit.snapshot(&root).unwrap().unwrap().state,
            RepoState::Merge
        );
    }

    #[test]
    fn cherry_pick_and_revert_need_a_parent_for_merge_commits() {
        let directory = tempfile::tempdir().unwrap();
        let root = canonical_path(directory.path()).unwrap();
        let (_, topic) = diverged(&root);
        run_action(
            &root,
            &HistoryAction::CherryPick {
                commit: topic.clone(),
                parent: None,
            },
        )
        .unwrap();
        assert!(root.join("t.txt").exists());
        let picked = head_id(&root);
        run_action(
            &root,
            &HistoryAction::Revert {
                commit: picked,
                parent: None,
            },
        )
        .unwrap();
        assert!(!root.join("t.txt").exists());
        git_ok(
            &root,
            &["merge", "-q", "--no-ff", "-m", "merge topic", &topic],
        );
        let merge = head_id(&root);
        let plan = LocalGit
            .plan_history_action(
                &root,
                &HistoryAction::Revert {
                    commit: merge.clone(),
                    parent: None,
                },
            )
            .unwrap();
        assert!(plan.blocked.unwrap().contains("choose which parent"));
        assert!(
            run_action(
                &root,
                &HistoryAction::Revert {
                    commit: merge.clone(),
                    parent: None
                }
            )
            .is_err()
        );
        assert!(
            run_action(
                &root,
                &HistoryAction::Revert {
                    commit: merge.clone(),
                    parent: Some(5)
                }
            )
            .is_err()
        );
        run_action(
            &root,
            &HistoryAction::Revert {
                commit: merge,
                parent: Some(0),
            },
        )
        .unwrap();
        assert!(!root.join("t.txt").exists());
        assert!(
            run_action(
                &root,
                &HistoryAction::CherryPick {
                    commit: "HEAD".into(),
                    parent: None
                }
            )
            .is_err()
        );
    }

    #[test]
    fn reset_modes_move_head_and_a_backup_branch_keeps_the_old_tip() {
        let directory = tempfile::tempdir().unwrap();
        let root = canonical_path(directory.path()).unwrap();
        repo_with_commit(&root);
        let base = head_id(&root);
        for n in 1..=2 {
            fs::write(root.join("f.txt"), format!("{n}\n")).unwrap();
            git_ok(&root, &["commit", "-q", "-am", &format!("c{n}")]);
        }
        let tip = head_id(&root);
        // Soft keeps the change staged.
        run_action(
            &root,
            &HistoryAction::Reset {
                target: base.clone(),
                mode: ResetMode::Soft,
                backup: false,
            },
        )
        .unwrap();
        assert_eq!(head_id(&root), base);
        assert_eq!(fs::read_to_string(root.join("f.txt")).unwrap(), "2\n");
        assert!(
            LocalGit
                .snapshot(&root)
                .unwrap()
                .unwrap()
                .changes
                .iter()
                .any(|c| c.index == 'M')
        );
        git_ok(&root, &["reset", "-q", "--hard", &tip]);
        // Mixed unstages but keeps files.
        run_action(
            &root,
            &HistoryAction::Reset {
                target: base.clone(),
                mode: ResetMode::Mixed,
                backup: false,
            },
        )
        .unwrap();
        assert!(
            LocalGit
                .snapshot(&root)
                .unwrap()
                .unwrap()
                .changes
                .iter()
                .all(|c| c.index == ' ')
        );
        git_ok(&root, &["reset", "-q", "--hard", &tip]);
        // Hard warns about uncommitted work, discards it, and keeps a backup branch.
        fs::write(root.join("f.txt"), "uncommitted\n").unwrap();
        fs::write(root.join("untracked.txt"), "keep me\n").unwrap();
        let action = HistoryAction::Reset {
            target: base.clone(),
            mode: ResetMode::Hard,
            backup: true,
        };
        let plan = LocalGit.plan_history_action(&root, &action).unwrap();
        assert!(plan.warnings.iter().any(|w| w.contains("2 commit(s)")));
        assert!(
            plan.warnings
                .iter()
                .any(|w| w.contains("1 tracked file(s)"))
        );
        assert!(
            plan.warnings
                .iter()
                .any(|w| w.contains("Untracked files are kept"))
        );
        LocalGit
            .apply_history_action(&root, &action, &plan.head)
            .unwrap();
        assert_eq!(fs::read_to_string(root.join("f.txt")).unwrap(), "base\n");
        assert!(root.join("untracked.txt").exists());
        let backups: Vec<_> = LocalGit
            .branches(&root)
            .unwrap()
            .into_iter()
            .filter(|b| b.name.starts_with("lumen-backup/"))
            .collect();
        assert_eq!(backups.len(), 1);
        assert_eq!(
            rev_parse(&root, &format!("refs/heads/{}", backups[0].name)).unwrap(),
            tip
        );
        let noop = LocalGit
            .plan_history_action(
                &root,
                &HistoryAction::Reset {
                    target: base,
                    mode: ResetMode::Soft,
                    backup: false,
                },
            )
            .unwrap();
        assert!(noop.blocked.is_some());
    }

    #[test]
    fn tags_can_be_created_listed_pushed_and_deleted() {
        let directory = tempfile::tempdir().unwrap();
        let top = canonical_path(directory.path()).unwrap();
        let bare = top.join("remote.git");
        fs::create_dir_all(&bare).unwrap();
        git_ok(&bare, &["init", "--quiet", "--bare"]);
        let work = top.join("work");
        fs::create_dir_all(&work).unwrap();
        repo_with_commit(&work);
        git_ok(&work, &["remote", "add", "origin", bare.to_str().unwrap()]);
        let commit = head_id(&work);
        LocalGit.create_tag(&work, "v1", &commit, None).unwrap();
        LocalGit
            .create_tag(&work, "v2", &commit, Some("Release two\n\nDetails"))
            .unwrap();
        let tags = LocalGit.tags(&work).unwrap();
        let v1 = tags.iter().find(|t| t.name == "v1").unwrap();
        let v2 = tags.iter().find(|t| t.name == "v2").unwrap();
        assert!(!v1.annotated && v1.commit == commit);
        assert!(v2.annotated && v2.commit == commit && v2.message == "Release two");
        assert!(
            LocalGit.create_tag(&work, "v1", &commit, None).is_err(),
            "no silent overwrite"
        );
        for bad in ["-x", "", "a b", "x..y"] {
            assert!(
                LocalGit.create_tag(&work, bad, &commit, None).is_err(),
                "{bad}"
            );
        }
        assert!(LocalGit.create_tag(&work, "v3", "HEAD", None).is_err());
        assert!(LocalGit.push_tag(&work, "nowhere", "v1").is_err());
        assert!(LocalGit.push_tag(&work, "--all", "v1").is_err());
        LocalGit.push_tag(&work, "origin", "v2").unwrap();
        let remote_tags = Command::new("git")
            .arg("-C")
            .arg(&bare)
            .args(["tag"])
            .output()
            .unwrap();
        assert_eq!(String::from_utf8_lossy(&remote_tags.stdout).trim(), "v2");
        LocalGit.delete_tag(&work, "v1").unwrap();
        assert!(LocalGit.tags(&work).unwrap().iter().all(|t| t.name != "v1"));
        assert!(LocalGit.delete_tag(&work, "v1").is_err());
    }

    #[test]
    fn force_with_lease_overwrites_only_the_commit_that_was_shown() {
        let directory = tempfile::tempdir().unwrap();
        let top = canonical_path(directory.path()).unwrap();
        let bare = top.join("remote.git");
        fs::create_dir_all(&bare).unwrap();
        git_ok(&bare, &["init", "--quiet", "--bare"]);
        let work = top.join("work");
        fs::create_dir_all(&work).unwrap();
        repo_with_commit(&work);
        git_ok(&work, &["remote", "add", "origin", bare.to_str().unwrap()]);
        fs::write(work.join("f.txt"), "second\n").unwrap();
        git_ok(&work, &["commit", "-q", "-am", "second"]);
        git_ok(&work, &["push", "-q", "-u", "origin", "main"]);
        let remote_tip = LocalGit
            .remote_branch_tip(&work, "origin", "main")
            .unwrap()
            .unwrap();
        assert_eq!(remote_tip, head_id(&work));
        assert!(
            LocalGit
                .remote_branch_tip(&work, "origin", "absent")
                .unwrap()
                .is_none()
        );
        // Rewrite local history (amend), so a plain push would be rejected.
        git_ok(&work, &["commit", "-q", "--amend", "-m", "second amended"]);
        assert!(
            Command::new("git")
                .arg("-C")
                .arg(&work)
                .args(["push"])
                .output()
                .unwrap()
                .status
                .code()
                != Some(0)
        );
        let action = HistoryAction::ForcePush {
            remote: "origin".into(),
            branch: "main".into(),
            expected: remote_tip.clone(),
        };
        let plan = LocalGit.plan_history_action(&work, &action).unwrap();
        assert!(
            plan.warnings
                .iter()
                .any(|w| w.contains("1 commit(s) on the remote will be overwritten"))
        );
        // Someone else pushes first, so the lease no longer matches.
        let other = top.join("other");
        git_ok(
            &top,
            &[
                "clone",
                "-q",
                "-b",
                "main",
                bare.to_str().unwrap(),
                other.to_str().unwrap(),
            ],
        );
        git_ok(&other, &["config", "user.name", "O"]);
        git_ok(&other, &["config", "user.email", "o@example.invalid"]);
        git_ok(&other, &["config", "commit.gpgsign", "false"]);
        fs::write(other.join("o.txt"), "o\n").unwrap();
        git_ok(&other, &["add", "--", "o.txt"]);
        git_ok(&other, &["commit", "-q", "-m", "theirs"]);
        git_ok(&other, &["push", "-q", "origin", "main"]);
        let rejected = LocalGit
            .apply_history_action(&work, &action, &plan.head)
            .unwrap_err();
        assert!(rejected.contains("force push failed"), "{rejected}");
        assert_ne!(
            LocalGit
                .remote_branch_tip(&work, "origin", "main")
                .unwrap()
                .unwrap(),
            head_id(&work)
        );
        // After re-reading the remote tip the push goes through.
        let fresh = LocalGit
            .remote_branch_tip(&work, "origin", "main")
            .unwrap()
            .unwrap();
        git_ok(&work, &["fetch", "-q"]);
        let action = HistoryAction::ForcePush {
            remote: "origin".into(),
            branch: "main".into(),
            expected: fresh,
        };
        run_action(&work, &action).unwrap();
        assert_eq!(
            LocalGit
                .remote_branch_tip(&work, "origin", "main")
                .unwrap()
                .unwrap(),
            head_id(&work)
        );
        // An unknown remote tip blocks the plan instead of guessing.
        let unknown = HistoryAction::ForcePush {
            remote: "origin".into(),
            branch: "main".into(),
            expected: "1".repeat(40),
        };
        assert!(
            LocalGit
                .plan_history_action(&work, &unknown)
                .unwrap()
                .blocked
                .is_some()
        );
    }

    #[test]
    fn a_real_merge_conflict_is_reported_as_a_conflict_in_a_merge_state() {
        let directory = tempfile::tempdir().unwrap();
        let root = directory.path();
        init_repo(root);
        let git = |args: &[&str]| {
            Command::new("git")
                .arg("-C")
                .arg(root)
                .args(args)
                .output()
                .unwrap()
        };
        git(&["checkout", "-q", "-b", "main"]);
        fs::write(root.join("f.txt"), "base\n").unwrap();
        git(&["add", "--", "f.txt"]);
        git(&["commit", "-q", "-m", "base"]);
        git(&["checkout", "-q", "-b", "other"]);
        fs::write(root.join("f.txt"), "other\n").unwrap();
        git(&["commit", "-q", "-am", "other"]);
        git(&["checkout", "-q", "main"]);
        fs::write(root.join("f.txt"), "main\n").unwrap();
        git(&["commit", "-q", "-am", "main"]);
        assert!(!git(&["merge", "other"]).status.success());
        let snapshot = LocalGit.snapshot(root).unwrap().unwrap();
        assert_eq!(snapshot.state, RepoState::Merge);
        assert_eq!(snapshot.head, GitHead::Attached("main".into()));
        let change = &snapshot.changes[0];
        assert!(change.is_conflict());
        assert_eq!((change.index, change.worktree), ('U', 'U'));
    }

    #[test]
    fn a_staged_rename_is_reported_with_its_source() {
        let directory = tempfile::tempdir().unwrap();
        let root = directory.path();
        init_repo(root);
        fs::write(
            root.join("old.txt"),
            "content that is long enough to match\n",
        )
        .unwrap();
        let git = |args: &[&str]| {
            Command::new("git")
                .arg("-C")
                .arg(root)
                .args(args)
                .output()
                .unwrap()
        };
        git(&["add", "--", "old.txt"]);
        git(&["commit", "-q", "-m", "init"]);
        git(&["mv", "old.txt", "new.txt"]);
        let snapshot = LocalGit.snapshot(root).unwrap().unwrap();
        assert_eq!(snapshot.changes[0].path, Path::new("new.txt"));
        assert_eq!(
            snapshot.changes[0].kind,
            ChangeKind::Renamed {
                from: PathBuf::from("old.txt")
            }
        );
    }

    #[cfg(unix)]
    #[test]
    fn commit_runs_hooks_and_reports_their_output() {
        use std::os::unix::fs::PermissionsExt;
        let directory = tempfile::tempdir().unwrap();
        let root = directory.path();
        init_repo(root);
        let hook = root.join(".git/hooks/pre-commit");
        fs::write(&hook, "#!/bin/sh\necho hook says no\nexit 1\n").unwrap();
        fs::set_permissions(&hook, fs::Permissions::from_mode(0o755)).unwrap();
        fs::write(root.join("a.txt"), "a\n").unwrap();
        let service = LocalGit;
        service.stage(root, &[PathBuf::from("a.txt")]).unwrap();
        let error = service.commit(root, "blocked", false).unwrap_err();
        assert!(error.contains("hook says no"), "{error}");
        // The staged change survives so the caller can keep the draft and retry.
        assert!(
            service
                .snapshot(root)
                .unwrap()
                .unwrap()
                .changes
                .iter()
                .any(|change| change.path == Path::new("a.txt") && change.index == 'A')
        );
    }

    #[cfg(unix)]
    #[test]
    fn wildcard_file_names_are_targeted_literally() {
        let directory = tempfile::tempdir().unwrap();
        let root = directory.path();
        init_repo(root);
        fs::write(root.join("*.txt"), "star\n").unwrap();
        fs::write(root.join("a.txt"), "a\n").unwrap();
        fs::write(root.join(":(top)b.txt"), "magic\n").unwrap();
        let service = LocalGit;
        service
            .stage(
                root,
                &[PathBuf::from("*.txt"), PathBuf::from(":(top)b.txt")],
            )
            .unwrap();
        let changes = service.snapshot(root).unwrap().unwrap().changes;
        let staged = |name: &str| {
            changes
                .iter()
                .any(|change| change.path == Path::new(name) && change.index == 'A')
        };
        assert!(staged("*.txt"));
        assert!(staged(":(top)b.txt"));
        assert!(!staged("a.txt"), "a glob must not stage other files");
    }

    #[cfg(unix)]
    #[test]
    fn remote_commands_time_out_and_report_an_uncertain_outcome() {
        let mut command = Command::new("sleep");
        command.arg("30");
        let started = Instant::now();
        let error = run_remote(&mut command, "push", Duration::from_millis(200)).unwrap_err();
        assert!(started.elapsed() < Duration::from_secs(10));
        assert!(error.contains("timed out"), "{error}");
        assert!(error.contains("may or may not"), "{error}");
    }

    #[test]
    fn amend_keeps_or_replaces_the_latest_commit_message() {
        let directory = tempfile::tempdir().unwrap();
        let root = directory.path();
        let git = |args: &[&str]| {
            let output = Command::new("git")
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
            output
        };
        git(&["init", "--quiet"]);
        git(&["config", "user.name", "Test"]);
        git(&["config", "user.email", "test@example.invalid"]);
        fs::write(root.join("file.txt"), "first\n").unwrap();
        let service = LocalGit;
        service.stage(root, &[PathBuf::from("file.txt")]).unwrap();
        service.commit(root, "initial", false).unwrap();
        fs::write(root.join("file.txt"), "second\n").unwrap();
        service.stage(root, &[PathBuf::from("file.txt")]).unwrap();
        service.commit(root, "", true).unwrap();
        assert_eq!(
            String::from_utf8(git(&["log", "-1", "--pretty=%s"]).stdout)
                .unwrap()
                .trim(),
            "initial"
        );
        service.commit(root, "renamed", true).unwrap();
        assert_eq!(
            String::from_utf8(git(&["log", "-1", "--pretty=%s"]).stdout)
                .unwrap()
                .trim(),
            "renamed"
        );
    }
}
