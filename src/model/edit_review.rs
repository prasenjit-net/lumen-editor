//! The file changes an agent asks to make, laid out as rows to read before
//! answering. Every file gets a row, also when no line of it can be shown: an
//! approval covers all of them.
use super::patch_view::{self, PatchLine};
use lumen_agent_core::{ProposedEdit, ProposedEditKind};

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum ReviewRow {
    File {
        /// The whole path as the agent gave it.
        path: String,
        /// "New", "Deleted" and so on; empty for an ordinary edit.
        label: String,
        added: usize,
        removed: usize,
    },
    Line(PatchLine),
    /// Something the lines alone would not tell.
    Note(&'static str),
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct EditReview {
    pub(crate) files: usize,
    pub(crate) added: usize,
    pub(crate) removed: usize,
    pub(crate) rows: Vec<ReviewRow>,
    /// Characters in the longest changed line, for the width to scroll over.
    pub(crate) widest: usize,
}

impl EditReview {
    pub(crate) fn new(edits: &[ProposedEdit]) -> Self {
        let mut review = Self {
            files: edits.len(),
            ..Self::default()
        };
        for edit in edits {
            review.add(edit);
        }
        review
    }

    fn add(&mut self, edit: &ProposedEdit) {
        let parsed = patch_view::parse(&edit.diff, std::slice::from_ref(&edit.path));
        let files = parsed.unwrap_or_default();
        let added = files.iter().map(|file| file.added).sum();
        let removed = files.iter().map(|file| file.removed).sum();
        self.added += added;
        self.removed += removed;
        let (label, note) = match &edit.kind {
            ProposedEditKind::Modify => (String::new(), None),
            ProposedEditKind::Create => ("New".into(), None),
            ProposedEditKind::Delete => ("Deleted".into(), None),
            ProposedEditKind::MoveTo(to) => (format!("Moved to {}", to.display()), None),
            ProposedEditKind::ModifyEvery => (
                "Every match".into(),
                Some("Replaced everywhere in the file"),
            ),
            ProposedEditKind::Overwrite => (
                "Whole file".into(),
                Some("The text it replaces is not shown"),
            ),
        };
        self.rows.push(ReviewRow::File {
            path: edit.path.display().to_string(),
            label,
            added,
            removed,
        });
        self.rows.extend(note.map(ReviewRow::Note));
        if files.is_empty() {
            let note = match (&edit.kind, edit.diff.trim().is_empty()) {
                (_, false) => "The changed lines could not be read",
                (ProposedEditKind::MoveTo(_), true) => "No lines change",
                (ProposedEditKind::Create | ProposedEditKind::Overwrite, true) => {
                    "The new file is empty"
                }
                (ProposedEditKind::Delete, true) => "The file is empty",
                _ => "The agent did not say which lines change",
            };
            self.rows.push(ReviewRow::Note(note));
        }
        for line in files.into_iter().flat_map(|file| file.lines) {
            self.widest = self.widest.max(line.text.chars().count());
            self.rows.push(ReviewRow::Line(line));
        }
    }

    /// "2 files to review"; one file is named instead.
    pub(crate) fn title(&self) -> String {
        if self.files == 1 {
            "Edit to review".into()
        } else {
            format!("{} files to review", self.files)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::patch_view::PatchLineKind;

    fn edit(path: &str, kind: ProposedEditKind, diff: &str) -> ProposedEdit {
        ProposedEdit {
            path: path.into(),
            kind,
            diff: diff.into(),
        }
    }

    #[test]
    fn every_file_has_a_row_even_when_none_of_its_lines_can_be_shown() {
        let review = EditReview::new(&[
            edit(
                "/w/a.rs",
                ProposedEditKind::Modify,
                "@@ -1 +1 @@\n-a\n+b\n+c",
            ),
            edit("/w/empty", ProposedEditKind::Create, ""),
            edit("/w/x", ProposedEditKind::MoveTo("/w/y".into()), ""),
            edit("/w/odd", ProposedEditKind::Modify, "Binary files differ"),
        ]);
        assert_eq!((review.files, review.added, review.removed), (4, 2, 1));
        assert_eq!(review.title(), "4 files to review");
        let files: Vec<_> = review
            .rows
            .iter()
            .filter_map(|row| match row {
                ReviewRow::File { path, label, .. } => Some((path.as_str(), label.as_str())),
                _ => None,
            })
            .collect();
        assert_eq!(
            files,
            [
                ("/w/a.rs", ""),
                ("/w/empty", "New"),
                ("/w/x", "Moved to /w/y"),
                ("/w/odd", "")
            ]
        );
        let notes: Vec<_> = review
            .rows
            .iter()
            .filter_map(|row| match row {
                ReviewRow::Note(note) => Some(*note),
                _ => None,
            })
            .collect();
        assert_eq!(
            notes,
            [
                "The new file is empty",
                "No lines change",
                "The changed lines could not be read"
            ]
        );
    }

    #[test]
    fn a_line_that_looks_like_a_file_header_is_still_a_change() {
        let diff = lumen_agent_core::replacement_hunk("-- old", "++ new");
        let review = EditReview::new(&[edit("/w/q.sql", ProposedEditKind::Modify, &diff)]);
        assert_eq!((review.added, review.removed), (1, 1));
        let lines: Vec<_> = review
            .rows
            .iter()
            .filter_map(|row| match row {
                ReviewRow::Line(line) => Some((line.kind, line.text.as_str())),
                _ => None,
            })
            .collect();
        assert_eq!(
            lines,
            [
                (PatchLineKind::Removed, "-- old"),
                (PatchLineKind::Added, "++ new")
            ]
        );
    }

    #[test]
    fn a_whole_file_write_says_that_the_old_text_is_not_shown() {
        let review = EditReview::new(&[edit("/w/a", ProposedEditKind::Overwrite, "@@\n+hi")]);
        assert_eq!(review.title(), "Edit to review");
        assert!(matches!(review.rows[1], ReviewRow::Note(note) if note.contains("not shown")));
    }
}
