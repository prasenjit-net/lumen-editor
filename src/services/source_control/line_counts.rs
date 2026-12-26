//! Added and removed lines per changed file, for the bars in the Changes list.
//! They only decorate the list: a failed read leaves files without a bar.
use super::{GitChange, git_command};
use std::{
    collections::BTreeMap,
    fs,
    io::Read,
    path::{Path, PathBuf},
};

/// With more changed files than this, counting would slow every refresh down.
const MAX_FILES: usize = 1_000;
const MAX_UNTRACKED_FILES: usize = 200;
const MAX_UNTRACKED_BYTES: u64 = super::MAX_UNTRACKED_BYTES;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct LineCounts {
    pub(crate) added: usize,
    pub(crate) removed: usize,
}

/// Everything that differs from the last commit, staged or not. `unborn` means
/// there is no commit yet to compare with.
pub(super) fn read(
    root: &Path,
    unborn: bool,
    changes: &[GitChange],
) -> BTreeMap<PathBuf, LineCounts> {
    let mut counts = BTreeMap::new();
    if changes.is_empty() || changes.len() > MAX_FILES {
        return counts;
    }
    if changes.iter().any(|change| change.index != '?') {
        let mut command = git_command(root);
        command.args([
            "--no-optional-locks",
            "diff",
            "--numstat",
            "-z",
            "-M",
            "--no-ext-diff",
            "--no-textconv",
            "--no-color",
            "--no-relative",
        ]);
        command.arg(if unborn { "--cached" } else { "HEAD" });
        if let Ok(output) = command.arg("--").output()
            && output.status.success()
        {
            counts = parse(&output.stdout);
        }
    }
    let untracked = changes.iter().filter(|change| change.index == '?');
    for change in untracked.take(MAX_UNTRACKED_FILES) {
        if let Some(added) = untracked_lines(&root.join(&change.path)) {
            counts.insert(change.path.clone(), LineCounts { added, removed: 0 });
        }
    }
    counts
}

/// `added TAB removed TAB path NUL`, or for a rename an empty path followed by
/// the old and the new path. A binary file has `-` for both counts.
fn parse(bytes: &[u8]) -> BTreeMap<PathBuf, LineCounts> {
    let mut counts = BTreeMap::new();
    let mut fields = bytes.split(|byte| *byte == 0);
    while let Some(record) = fields.next() {
        let Ok(record) = std::str::from_utf8(record) else {
            continue;
        };
        let mut parts = record.splitn(3, '\t');
        let (Some(added), Some(removed), Some(path)) = (parts.next(), parts.next(), parts.next())
        else {
            continue;
        };
        let path = if path.is_empty() {
            let _old = fields.next();
            fields.next().and_then(|new| std::str::from_utf8(new).ok())
        } else {
            Some(path)
        };
        if let (Some(path), Ok(added), Ok(removed)) = (path, added.parse(), removed.parse()) {
            counts.insert(path.into(), LineCounts { added, removed });
        }
    }
    counts
}

/// Lines of a small regular text file; links, folders and binaries have none.
fn untracked_lines(path: &Path) -> Option<usize> {
    let metadata = fs::symlink_metadata(path).ok()?;
    if !metadata.is_file() || metadata.len() > MAX_UNTRACKED_BYTES {
        return None;
    }
    let mut bytes = Vec::new();
    fs::File::open(path)
        .ok()?
        .take(MAX_UNTRACKED_BYTES)
        .read_to_end(&mut bytes)
        .ok()?;
    (!bytes.contains(&0)).then(|| bytes.split_inclusive(|byte| *byte == b'\n').count())
}

#[cfg(test)]
mod tests {
    use super::super::{LocalGit, SourceControlService};
    use super::*;

    fn counts(added: usize, removed: usize) -> LineCounts {
        LineCounts { added, removed }
    }

    #[test]
    fn renames_binaries_and_odd_names_are_read_from_numstat() {
        let parsed = parse(
            b"3\t1\tsrc/a.rs\x001\t0\t\x00old name.rs\0new\tname.rs\0-\t-\tlogo.png\x000\t9\tgone.rs\0",
        );
        assert_eq!(parsed.len(), 3, "{parsed:?}");
        assert_eq!(parsed[Path::new("src/a.rs")], counts(3, 1));
        assert_eq!(parsed[Path::new("new\tname.rs")], counts(1, 0));
        assert_eq!(parsed[Path::new("gone.rs")], counts(0, 9));
        assert!(parse(b"").is_empty() && parse(b"nonsense\0").is_empty());
    }

    #[test]
    fn a_snapshot_counts_staged_unstaged_and_new_files_together() {
        let directory = tempfile::tempdir().unwrap();
        let root = directory.path();
        let git = |args: &[&str]| {
            let output = git_command(root).args(args).output().unwrap();
            assert!(output.status.success(), "{args:?}: {output:?}");
        };
        git(&["init", "-q"]);
        git(&["config", "core.autocrlf", "false"]);
        git(&["config", "user.name", "Test"]);
        git(&["config", "user.email", "test@example.invalid"]);
        let read = || LocalGit.snapshot(root).unwrap().unwrap().line_counts;
        fs::write(root.join("both.txt"), "one\ntwo\n").unwrap();
        git(&["add", "."]);
        assert_eq!(
            read()[Path::new("both.txt")],
            counts(2, 0),
            "before the first commit"
        );
        git(&["commit", "-qm", "first"]);
        assert!(read().is_empty());

        fs::write(root.join("both.txt"), "one\nTWO\n").unwrap();
        git(&["add", "."]);
        fs::write(root.join("both.txt"), "one\nTWO\nthree\n").unwrap();
        fs::write(root.join("new.txt"), "a\nb").unwrap();
        fs::write(root.join("new.bin"), b"a\0b").unwrap();
        let read = read();
        assert_eq!(read[Path::new("both.txt")], counts(2, 1));
        assert_eq!(read[Path::new("new.txt")], counts(2, 0));
        assert!(!read.contains_key(Path::new("new.bin")));
    }
}
