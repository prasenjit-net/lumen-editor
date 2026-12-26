//! Taking back a commit or a discard. Each keeps what it needs beforehand and
//! checks, when asked, that nothing has changed since.
use super::{
    HistoryAction, LocalGit, RepoState, ResetMode, SourceControlService, commit_parent_count,
    git_command, git_directories, git_failure, repo_state, rev_parse,
};
use std::{
    fs, io,
    io::Write,
    path::{Path, PathBuf},
    process::Stdio,
};

/// Most file contents kept in memory for one discard.
const MAX_DISCARD_BYTES: u64 = 16 * 1024 * 1024;

/// The commit just made, on the branch it was made on.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct UndoableCommit {
    id: String,
    parent: String,
    /// `None` for a detached HEAD.
    branch: Option<String>,
}

/// What discarded files were before, and are now.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct DiscardBackup {
    paths: Vec<PathBuf>,
    before: Vec<FileState>,
    after: Vec<FileState>,
}

impl DiscardBackup {
    pub(crate) fn paths(&self) -> &[PathBuf] {
        &self.paths
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct FileState {
    contents: Option<Contents>,
    /// Mode and object of the staged version.
    staged: Option<(String, String)>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct Contents {
    bytes: Vec<u8>,
    executable: bool,
}

fn current_branch(root: &Path) -> Option<String> {
    git_command(root)
        .args(["--no-optional-locks", "symbolic-ref", "--quiet", "HEAD"])
        .output()
        .ok()
        .filter(|output| output.status.success())
        .map(|output| String::from_utf8_lossy(&output.stdout).trim().to_owned())
}

/// Some remote branch, as of the last fetch or push, already has this commit.
fn is_pushed(root: &Path, id: &str) -> Result<bool, String> {
    let contains = format!("--contains={id}");
    let output = git_command(root)
        .args([
            "--no-optional-locks",
            "for-each-ref",
            "--count=1",
            &contains,
            "refs/remotes",
        ])
        .output()
        .map_err(|error| format!("Could not check remote branches: {error}"))?;
    if !output.status.success() {
        return Err(git_failure(
            "Could not check remote branches",
            &output.stderr,
        ));
    }
    Ok(!output.stdout.is_empty())
}

/// The current commit when undoing it later can be offered: not the first one,
/// not a merge, and not on a remote.
pub(super) fn undoable_commit(root: &Path) -> Option<UndoableCommit> {
    let id = rev_parse(root, "HEAD^{commit}")?;
    if commit_parent_count(root, &id) != Ok(1) || is_pushed(root, &id) != Ok(false) {
        return None;
    }
    Some(UndoableCommit {
        parent: rev_parse(root, &format!("{id}^1"))?,
        id,
        branch: current_branch(root),
    })
}

/// Takes the commit off its branch and leaves its changes staged.
pub(super) fn undo_commit(root: &Path, commit: &UndoableCommit) -> Result<(), String> {
    let head = rev_parse(root, "HEAD^{commit}");
    if head.as_ref() != Some(&commit.id) || current_branch(root) != commit.branch {
        return Err("The branch has moved since that commit".into());
    }
    if repo_state(&git_directories(root).0) != RepoState::Clean {
        return Err("Finish or abort the current Git operation first".into());
    }
    if is_pushed(root, &commit.id)? {
        return Err("That commit is already pushed".into());
    }
    let reset = HistoryAction::Reset {
        target: commit.parent.clone(),
        mode: ResetMode::Soft,
        backup: false,
    };
    LocalGit.apply_history_action(root, &reset, &commit.id)
}

/// Discards like `revert`, keeping what the files were. No backup is made when a
/// file is not a plain one, or together they are over the size limit.
pub(super) fn revert_with_backup(
    root: &Path,
    paths: &[PathBuf],
) -> Result<Option<DiscardBackup>, String> {
    let before = capture(root, paths);
    LocalGit.revert(root, paths)?;
    let after = before.is_some().then(|| capture(root, paths)).flatten();
    Ok(before.zip(after).map(|(before, after)| DiscardBackup {
        paths: paths.to_vec(),
        before,
        after,
    }))
}

fn capture(root: &Path, paths: &[PathBuf]) -> Option<Vec<FileState>> {
    let mut budget = MAX_DISCARD_BYTES;
    let mut staged = staged_versions(root, paths)?;
    paths
        .iter()
        .map(|path| {
            Some(FileState {
                contents: read_contents(&root.join(path), &mut budget).ok()?,
                staged: staged.remove(path),
            })
        })
        .collect()
}

/// `None` for a missing file; an error for anything but a plain file.
fn read_contents(path: &Path, budget: &mut u64) -> io::Result<Option<Contents>> {
    let meta = match fs::symlink_metadata(path) {
        Ok(meta) => meta,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(error),
    };
    if !meta.is_file() || meta.len() > *budget {
        return Err(io::ErrorKind::Unsupported.into());
    }
    let bytes = fs::read(path)?;
    *budget = budget.saturating_sub(bytes.len() as u64);
    Ok(Some(Contents {
        bytes,
        executable: is_executable(&meta),
    }))
}

#[cfg(unix)]
fn is_executable(meta: &fs::Metadata) -> bool {
    use std::os::unix::fs::PermissionsExt;
    meta.permissions().mode() & 0o100 != 0
}

#[cfg(not(unix))]
fn is_executable(_: &fs::Metadata) -> bool {
    false
}

type Staged = std::collections::HashMap<PathBuf, (String, String)>;

/// The index entries of `paths`; `None` when one is unmerged or unreadable.
fn staged_versions(root: &Path, paths: &[PathBuf]) -> Option<Staged> {
    let output = git_command(root)
        .args(["--no-optional-locks", "ls-files", "--stage", "-z", "--"])
        .args(paths)
        .output()
        .ok()
        .filter(|output| output.status.success())?;
    let text = String::from_utf8(output.stdout).ok()?;
    text.split_terminator('\0')
        .map(|record| {
            let (entry, path) = record.split_once('\t')?;
            let mut fields = entry.split(' ');
            let (mode, object, stage) = (fields.next()?, fields.next()?, fields.next()?);
            (stage == "0").then(|| (PathBuf::from(path), (mode.to_owned(), object.to_owned())))
        })
        .collect()
}

/// Puts discarded files and their staged versions back.
pub(super) fn restore_discarded(root: &Path, backup: &DiscardBackup) -> Result<(), String> {
    if capture(root, &backup.paths).as_ref() != Some(&backup.after) {
        return Err(if backup.paths.len() == 1 {
            "The file has changed since".into()
        } else {
            "Some of the files have changed since".into()
        });
    }
    let real_root = fs::canonicalize(root).map_err(|error| error.to_string())?;
    for ((path, before), after) in backup.paths.iter().zip(&backup.before).zip(&backup.after) {
        write_back(
            &real_root,
            &root.join(path),
            before.contents.as_ref(),
            after.contents.as_ref(),
        )
        .map_err(|error| format!("Could not put {} back: {error}", path.display()))?;
    }
    restore_index(root, backup)
        .map_err(|error| format!("The contents are back, but not what was staged: {error}"))
}

fn write_back(
    root: &Path,
    path: &Path,
    before: Option<&Contents>,
    after: Option<&Contents>,
) -> io::Result<()> {
    if before == after {
        return Ok(());
    }
    let changed = || io::Error::new(io::ErrorKind::AlreadyExists, "it changed just now");
    let still = |expected: Option<&Contents>| {
        let mut budget = MAX_DISCARD_BYTES;
        matches!(read_contents(path, &mut budget), Ok(now) if now.as_ref() == expected)
    };
    let Some(before) = before else {
        // It was deleted before the discard; HEAD still has these contents.
        return if still(after) {
            fs::remove_file(path)
        } else {
            Err(changed())
        };
    };
    let parent = path.parent().ok_or(io::ErrorKind::NotFound)?;
    fs::create_dir_all(parent)?;
    if !fs::canonicalize(parent)?.starts_with(root) {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "its folder now leads outside the repository",
        ));
    }
    let mut staging = tempfile::NamedTempFile::new_in(parent)?;
    staging.write_all(&before.bytes)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = match fs::metadata(path) {
            Ok(meta) => meta.permissions().mode() & 0o777 & !0o111,
            Err(_) => 0o644,
        };
        let mode = if before.executable {
            mode | ((mode & 0o444) >> 2)
        } else {
            mode
        };
        staging
            .as_file()
            .set_permissions(fs::Permissions::from_mode(mode))?;
    }
    staging.as_file().sync_all()?;
    if after.is_none() {
        return staging
            .persist_noclobber(path)
            .map(|_| ())
            .map_err(|error| error.error);
    }
    if !still(after) {
        return Err(changed());
    }
    staging
        .persist(path)
        .map(|_| ())
        .map_err(|error| error.error)
}

fn restore_index(root: &Path, backup: &DiscardBackup) -> Result<(), String> {
    let mut input = Vec::new();
    for ((path, before), after) in backup.paths.iter().zip(&backup.before).zip(&backup.after) {
        if before.staged == after.staged {
            continue;
        }
        let path = path.to_str().ok_or("a file name is not UTF-8")?;
        let entry = match (&before.staged, &after.staged) {
            (Some((mode, object)), _) => {
                // Git drops staged contents nothing refers to after some weeks.
                if rev_parse(root, &format!("{object}^{{blob}}")).is_none() {
                    return Err("Git no longer has the staged version".into());
                }
                format!("{mode} {object}\t{path}\0")
            }
            // Mode 0 takes the entry out of the index.
            (None, Some((_, object))) => {
                format!("0 {}\t{path}\0", "0".repeat(object.len()))
            }
            (None, None) => continue,
        };
        input.extend_from_slice(entry.as_bytes());
    }
    if input.is_empty() {
        return Ok(());
    }
    let mut child = git_command(root)
        .args(["update-index", "-z", "--index-info"])
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|error| error.to_string())?;
    let sent = child
        .stdin
        .take()
        .map_or(Ok(()), |mut stdin| stdin.write_all(&input));
    let output = child
        .wait_with_output()
        .map_err(|error| error.to_string())?;
    if !output.status.success() {
        return Err(git_failure("Git update-index failed", &output.stderr));
    }
    sent.map_err(|error| error.to_string())
}

#[cfg(test)]
mod tests {
    use super::super::tests::{git_ok, git_output, init_repo};
    use super::*;

    fn repo() -> tempfile::TempDir {
        let root = tempfile::tempdir().unwrap();
        init_repo(root.path());
        fs::write(root.path().join("a.txt"), "one\n").unwrap();
        fs::write(root.path().join("b.txt"), "bee\n").unwrap();
        git_ok(root.path(), &["add", "-A"]);
        git_ok(root.path(), &["commit", "-qm", "First"]);
        root
    }

    fn commit(root: &Path, text: &str) -> UndoableCommit {
        fs::write(root.join("a.txt"), text).unwrap();
        LocalGit.stage(root, &["a.txt".into()]).unwrap();
        LocalGit.commit(root, "Second", false).unwrap();
        undoable_commit(root).expect("can be undone")
    }

    fn status(root: &Path) -> String {
        git_output(root, &["status", "--porcelain"])
    }

    #[test]
    fn undoing_a_commit_leaves_its_changes_staged() {
        let root = repo();
        let root = root.path();
        let first = rev_parse(root, "HEAD").unwrap();
        let made = commit(root, "two\n");
        undo_commit(root, &made).unwrap();
        assert_eq!(rev_parse(root, "HEAD").unwrap(), first);
        assert_eq!(status(root), "M  a.txt\n");
        assert!(undo_commit(root, &made).is_err(), "only once");
    }

    #[test]
    fn a_commit_is_kept_when_the_branch_moved_or_it_was_pushed() {
        let root = repo();
        let root = root.path();
        assert_eq!(undoable_commit(root), None, "the first commit");
        let made = commit(root, "two\n");
        // Another branch at the same commit is not the one it was made on.
        git_ok(root, &["switch", "-qc", "other"]);
        assert!(undo_commit(root, &made).unwrap_err().contains("moved"));
        git_ok(root, &["switch", "-q", "-"]);
        let next = commit(root, "three\n");
        assert!(undo_commit(root, &made).unwrap_err().contains("moved"));
        git_ok(root, &["update-ref", "refs/remotes/origin/main", "HEAD"]);
        assert!(undo_commit(root, &next).unwrap_err().contains("pushed"));
        assert_eq!(undoable_commit(root), None, "already pushed");
        assert_eq!(rev_parse(root, "HEAD").unwrap(), next.id);
    }

    #[test]
    fn a_discard_comes_back_with_what_was_staged_and_what_was_not() {
        let root = repo();
        let root = root.path();
        fs::write(root.join("a.txt"), "staged\n").unwrap();
        git_ok(root, &["add", "a.txt"]);
        fs::write(root.join("a.txt"), "staged\nand more\n").unwrap();
        git_ok(root, &["rm", "-q", "b.txt"]);
        let before = status(root);
        assert_eq!(before, "MM a.txt\nD  b.txt\n");
        let paths = ["a.txt".into(), "b.txt".into()];
        let backup = revert_with_backup(root, &paths).unwrap().unwrap();
        assert_eq!(status(root), "");
        assert_eq!(fs::read_to_string(root.join("a.txt")).unwrap(), "one\n");
        restore_discarded(root, &backup).unwrap();
        assert_eq!(status(root), before);
        assert_eq!(
            fs::read_to_string(root.join("a.txt")).unwrap(),
            "staged\nand more\n"
        );
        assert_eq!(git_output(root, &["show", ":a.txt"]), "staged\n");
        assert!(!root.join("b.txt").exists());
    }

    #[test]
    fn a_discarded_rename_gets_its_new_file_back() {
        let root = repo();
        let root = root.path();
        git_ok(root, &["mv", "a.txt", "c.txt"]);
        let backup = revert_with_backup(root, &["c.txt".into()])
            .unwrap()
            .unwrap();
        assert!(!root.join("c.txt").exists());
        restore_discarded(root, &backup).unwrap();
        assert_eq!(fs::read_to_string(root.join("c.txt")).unwrap(), "one\n");
        assert_eq!(status(root), "R  a.txt -> c.txt\n");
    }

    #[test]
    fn a_discard_is_not_undone_over_newer_work() {
        let root = repo();
        let root = root.path();
        for name in ["a.txt", "b.txt"] {
            fs::write(root.join(name), "edited\n").unwrap();
        }
        let paths = ["a.txt".into(), "b.txt".into()];
        let backup = revert_with_backup(root, &paths).unwrap().unwrap();
        fs::write(root.join("b.txt"), "newer\n").unwrap();
        let error = restore_discarded(root, &backup).unwrap_err();
        assert!(error.contains("changed since"), "{error}");
        assert_eq!(fs::read_to_string(root.join("a.txt")).unwrap(), "one\n");
        assert_eq!(fs::read_to_string(root.join("b.txt")).unwrap(), "newer\n");
    }

    #[cfg(unix)]
    #[test]
    fn a_link_is_discarded_without_an_undo_and_executables_stay_executable() {
        use std::os::unix::fs::PermissionsExt;
        let root = repo();
        let root = root.path();
        let script = root.join("a.txt");
        fs::set_permissions(&script, fs::Permissions::from_mode(0o755)).unwrap();
        let backup = revert_with_backup(root, &["a.txt".into()])
            .unwrap()
            .unwrap();
        assert!(!is_executable(&fs::metadata(&script).unwrap()));
        restore_discarded(root, &backup).unwrap();
        assert!(is_executable(&fs::metadata(&script).unwrap()));

        fs::remove_file(root.join("b.txt")).unwrap();
        std::os::unix::fs::symlink("a.txt", root.join("b.txt")).unwrap();
        assert_eq!(revert_with_backup(root, &["b.txt".into()]).unwrap(), None);
        assert_eq!(fs::read_to_string(root.join("b.txt")).unwrap(), "bee\n");
    }

    #[test]
    fn contents_over_the_limit_are_discarded_without_an_undo() {
        let root = repo();
        let root = root.path();
        let file = fs::File::create(root.join("a.txt")).unwrap();
        file.set_len(MAX_DISCARD_BYTES + 1).unwrap();
        assert_eq!(revert_with_backup(root, &["a.txt".into()]).unwrap(), None);
        assert_eq!(fs::read_to_string(root.join("a.txt")).unwrap(), "one\n");
    }
}
