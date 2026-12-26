//! Moving entries to the system Trash and taking exactly the same ones back.
//!
//! The `trash` crate can restore on Windows and Linux but not on macOS, so there
//! Finder is asked where it put the item. Going through Finder also keeps its own
//! Put Back working.
use std::{
    io,
    path::{Path, PathBuf},
};

/// An entry in the Trash that can be put back.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct TrashedEntry {
    /// Where it was.
    pub(crate) original: PathBuf,
    item: Item,
}

#[cfg(target_os = "macos")]
#[derive(Clone, Debug, PartialEq, Eq)]
struct Item {
    location: PathBuf,
    /// Device and file number: another file that took the name is not this one.
    identity: (u64, u64),
}

#[cfg(not(target_os = "macos"))]
type Item = std::ffi::OsString;

impl TrashedEntry {
    /// An entry for tests with an in-memory filesystem.
    #[cfg(test)]
    pub(crate) fn for_test(original: &Path) -> Self {
        Self {
            original: original.to_path_buf(),
            #[cfg(target_os = "macos")]
            item: Item {
                location: PathBuf::new(),
                identity: (0, 0),
            },
            #[cfg(not(target_os = "macos"))]
            item: Item::new(),
        }
    }
}

pub(super) fn taken() -> io::Error {
    io::Error::new(
        io::ErrorKind::AlreadyExists,
        "something else has that name now",
    )
}

pub(super) fn gone() -> io::Error {
    io::Error::new(io::ErrorKind::NotFound, "it is no longer in the Trash")
}

/// Moves `path` to the Trash. `None` when it went there but cannot be found again.
#[cfg(target_os = "macos")]
pub(super) fn put(path: &Path) -> io::Result<Option<TrashedEntry>> {
    use std::os::unix::fs::MetadataExt;
    // The move itself must fail loudly; not learning where it went must not.
    const SCRIPT: &str = "on run argv
set lumenItem to POSIX file (item 1 of argv)
tell application \"Finder\" to set lumenMoved to delete lumenItem
try
return POSIX path of (lumenMoved as alias)
on error
return \"\"
end try
end run";
    let source = std::fs::symlink_metadata(path)?;
    let location = PathBuf::from(finder(SCRIPT, &[path])?);
    let found = std::fs::symlink_metadata(&location).ok();
    let identity = (source.dev(), source.ino());
    Ok(found
        .filter(|meta| (meta.dev(), meta.ino()) == identity)
        .map(|_| TrashedEntry {
            original: path.to_path_buf(),
            item: Item { location, identity },
        }))
}

#[cfg(target_os = "macos")]
pub(super) fn restore(entry: &TrashedEntry) -> io::Result<()> {
    use std::os::unix::fs::MetadataExt;
    let Item { location, identity } = &entry.item;
    if std::fs::symlink_metadata(&entry.original).is_ok() {
        return Err(taken());
    }
    let meta = std::fs::symlink_metadata(location).map_err(|error| match error.kind() {
        io::ErrorKind::NotFound => gone(),
        _ => error,
    })?;
    if (meta.dev(), meta.ino()) != *identity {
        return Err(gone());
    }
    let parent = entry.original.parent().ok_or_else(gone)?;
    std::fs::create_dir_all(parent)?;
    match super::file_operations::rename_no_replace(location, &entry.original) {
        Err(error) if error.kind() == io::ErrorKind::AlreadyExists => Err(taken()),
        // macOS may keep apps out of the Trash; Finder can still reach it.
        Err(error) if error.kind() == io::ErrorKind::PermissionDenied => {
            restore_with_finder(location, &entry.original)
        }
        result => result,
    }
}

#[cfg(target_os = "macos")]
fn restore_with_finder(location: &Path, original: &Path) -> io::Result<()> {
    // Variables are prefixed because Finder reserves plain ones such as `target`.
    const SCRIPT: &str = "on run argv
set lumenItem to (POSIX file (item 1 of argv)) as alias
set lumenFolder to POSIX file (item 2 of argv)
tell application \"Finder\" to move lumenItem to folder lumenFolder
end run";
    let parent = original.parent().ok_or_else(gone)?;
    finder(SCRIPT, &[location, parent])?;
    let arrived = parent.join(location.file_name().ok_or_else(gone)?);
    if arrived == original {
        return Ok(());
    }
    super::file_operations::rename_no_replace(&arrived, original)
}

#[cfg(target_os = "macos")]
fn finder(script: &str, paths: &[&Path]) -> io::Result<String> {
    let output = std::process::Command::new("osascript")
        .args(["-e", script])
        .args(paths)
        .output()?;
    if !output.status.success() {
        let reason = String::from_utf8_lossy(&output.stderr);
        return Err(io::Error::other(reason.trim().to_owned()));
    }
    let text = String::from_utf8_lossy(&output.stdout);
    // Only the line ending is Finder's; a name may end in spaces.
    let text = text.strip_suffix('\n').unwrap_or(&text);
    Ok(text.strip_suffix('/').unwrap_or(text).to_owned())
}

/// Moves `path` to the Trash. `None` when it went there but cannot be found again.
#[cfg(any(windows, all(unix, not(target_os = "macos"))))]
pub(super) fn put(path: &Path) -> io::Result<Option<TrashedEntry>> {
    use trash::os_limited::list;
    let parent = path.parent().and_then(|parent| parent.canonicalize().ok());
    let place = parent.zip(path.file_name().map(ToOwned::to_owned));
    let before: Option<Vec<_>> = list()
        .ok()
        .map(|items| items.into_iter().map(|item| item.id).collect());
    trash::delete(path).map_err(io::Error::other)?;
    let (Some(before), Some((parent, name))) = (before, place) else {
        return Ok(None);
    };
    // The one item from this place that was not there a moment ago.
    let mut added: Vec<_> = list()
        .unwrap_or_default()
        .into_iter()
        .filter(|item| {
            item.name == name
                && !before.contains(&item.id)
                && item.original_parent.canonicalize().ok().as_ref() == Some(&parent)
        })
        .collect();
    Ok(added
        .pop()
        .filter(|_| added.is_empty())
        .map(|item| TrashedEntry {
            original: path.to_path_buf(),
            item: item.id,
        }))
}

#[cfg(any(windows, all(unix, not(target_os = "macos"))))]
pub(super) fn restore(entry: &TrashedEntry) -> io::Result<()> {
    if std::fs::symlink_metadata(&entry.original).is_ok() {
        return Err(taken());
    }
    let item = trash::os_limited::list()
        .map_err(io::Error::other)?
        .into_iter()
        .find(|item| item.id == entry.item)
        .ok_or_else(gone)?;
    match trash::os_limited::restore_all([item]) {
        Ok(()) => Ok(()),
        Err(trash::Error::RestoreCollision { .. }) => Err(taken()),
        Err(error) => Err(io::Error::other(error)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Uses the real Trash, so it runs only when asked for:
    /// `cargo test real_trash -- --ignored`. It leaves nothing behind.
    #[test]
    #[ignore = "moves files through the real Trash"]
    fn real_trash_gives_back_the_same_file_and_folder_and_refuses_when_unsafe() {
        // Finder does not move things into hidden folders.
        let directory = tempfile::Builder::new()
            .prefix("lumen-trash-")
            .tempdir()
            .unwrap();
        let file = directory.path().join("lumen trash \"test\".txt");
        std::fs::write(&file, "keep me").unwrap();
        let entry = put(&file).unwrap().expect("found again");
        assert!(!file.exists());
        // Another file took its place: nothing is overwritten.
        std::fs::write(&file, "newer").unwrap();
        assert_eq!(
            restore(&entry).unwrap_err().kind(),
            io::ErrorKind::AlreadyExists
        );
        assert_eq!(std::fs::read_to_string(&file).unwrap(), "newer");
        std::fs::remove_file(&file).unwrap();
        restore(&entry).unwrap();
        assert_eq!(std::fs::read_to_string(&file).unwrap(), "keep me");
        std::fs::rename(&file, directory.path().join("elsewhere.txt")).unwrap();
        assert_eq!(restore(&entry).unwrap_err().kind(), io::ErrorKind::NotFound);

        let folder = directory.path().join("lumen-trash-folder");
        std::fs::create_dir(&folder).unwrap();
        std::fs::write(folder.join("inside.txt"), "inside").unwrap();
        let entry = put(&folder).unwrap().expect("found again");
        assert!(!folder.exists());
        restore(&entry).unwrap();
        assert_eq!(
            std::fs::read_to_string(folder.join("inside.txt")).unwrap(),
            "inside"
        );

        // The way back when macOS keeps the app itself out of the Trash.
        #[cfg(target_os = "macos")]
        {
            let entry = put(&folder).unwrap().expect("found again");
            restore_with_finder(&entry.item.location, &folder).unwrap();
            assert!(folder.join("inside.txt").exists());
        }
    }
}
