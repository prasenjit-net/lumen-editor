//! What the commit button says: what it will do, or what is still missing.
use crate::services::source_control::{GitHead, GitSnapshot};

/// The length Git tools show a subject at without cutting it.
pub(super) const SUBJECT_LIMIT: usize = 72;

/// What stops a commit, or `None` when the button can be pressed.
pub(super) fn missing(snapshot: &GitSnapshot, message: &str, amend: bool) -> Option<&'static str> {
    if snapshot.changes.iter().any(|change| change.is_conflict()) {
        Some("Resolve the conflicts first")
    } else if amend {
        // An amend may only change the message, or keep it.
        None
    } else if staged_files(snapshot) == 0 {
        Some(if snapshot.changes.is_empty() {
            "Nothing to commit"
        } else {
            "Tick a file to include it"
        })
    } else if message.trim().is_empty() {
        Some("Write a message to commit")
    } else {
        None
    }
}

fn staged_files(snapshot: &GitSnapshot) -> usize {
    let staged = snapshot.changes.iter().filter(|change| change.is_staged());
    staged.count()
}

/// Longest first; the button shows the first one that fits.
pub(super) fn labels(snapshot: &GitSnapshot, amend: bool) -> Vec<String> {
    let count = staged_files(snapshot);
    let files = match count {
        0 => String::new(),
        1 => " 1 file".into(),
        _ => format!(" {count} files"),
    };
    if amend {
        let long = if count == 0 {
            "Amend last commit".into()
        } else {
            format!("Amend last commit with{files}")
        };
        return vec![long, "Amend".into()];
    }
    let mut labels = Vec::new();
    if let GitHead::Attached(branch) | GitHead::Unborn(branch) = &snapshot.head {
        labels.push(format!("Commit{files} to {branch}"));
    }
    labels.push(format!("Commit{files}"));
    labels.push("Commit".into());
    labels
}

/// Characters in the first line; it is what logs and lists show.
pub(super) fn subject_length(message: &str) -> usize {
    message.lines().next().unwrap_or_default().chars().count()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::services::source_control::{ChangeKind, GitChange};

    fn snapshot(changes: Vec<GitChange>) -> GitSnapshot {
        GitSnapshot {
            head: GitHead::Attached("main".into()),
            changes,
            ..Default::default()
        }
    }

    #[test]
    fn the_button_names_the_missing_step_in_order() {
        let mut conflict = GitChange::new("c.rs", 'U', 'U');
        conflict.kind = ChangeKind::Conflict;
        let staged = GitChange::new("a.rs", 'M', ' ');
        assert_eq!(
            missing(&snapshot(vec![]), "text", false),
            Some("Nothing to commit")
        );
        assert_eq!(
            missing(
                &snapshot(vec![GitChange::new("b.rs", '?', '?')]),
                "text",
                false
            ),
            Some("Tick a file to include it")
        );
        assert_eq!(
            missing(&snapshot(vec![staged.clone()]), " \n", false),
            Some("Write a message to commit")
        );
        assert_eq!(
            missing(&snapshot(vec![staged.clone()]), "text", false),
            None
        );
        assert_eq!(missing(&snapshot(vec![]), "", true), None);
        assert_eq!(
            missing(&snapshot(vec![staged, conflict]), "text", true),
            Some("Resolve the conflicts first")
        );
    }

    #[test]
    fn the_button_says_how_many_files_go_where() {
        let mut two = snapshot(vec![
            GitChange::new("a.rs", 'M', 'M'),
            GitChange::new("b.rs", 'A', ' '),
            GitChange::new("c.rs", ' ', 'M'),
        ]);
        assert_eq!(
            labels(&two, false),
            ["Commit 2 files to main", "Commit 2 files", "Commit"]
        );
        assert_eq!(
            labels(&two, true),
            ["Amend last commit with 2 files", "Amend"]
        );
        two.head = GitHead::Detached("abc".into());
        two.changes.truncate(1);
        assert_eq!(labels(&two, false), ["Commit 1 file", "Commit"]);
        assert_eq!(subject_length("héllo\nbody that is long"), 5);
        assert_eq!(subject_length(""), 0);
    }
}
