//! One list of rows for a comparison: unchanged lines once, removed lines above
//! the added ones that replace them, and long unchanged stretches folded.
use std::collections::BTreeSet;

/// Unchanged lines kept around each change.
const CONTEXT: usize = 3;

/// Line numbers start at 1.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum InlineRow {
    Same {
        old: usize,
        new: usize,
    },
    Removed(usize),
    Added(usize),
    /// This many unchanged lines are left out.
    Gap(usize),
}

/// `removed` and `added` are the changed lines of the old and new text, which
/// have `old_count` and `new_count` lines.
pub(crate) fn inline_rows(
    old_count: usize,
    new_count: usize,
    removed: &BTreeSet<usize>,
    added: &BTreeSet<usize>,
) -> Vec<InlineRow> {
    let mut rows = Vec::new();
    let mut same: Vec<InlineRow> = Vec::new();
    let (mut old, mut new) = (1, 1);
    let mut seen_change = false;
    while old <= old_count || new <= new_count {
        let taken = removed.contains(&old) && old <= old_count;
        let put = added.contains(&new) && new <= new_count;
        if taken || put {
            fold(&mut rows, &mut same, seen_change, true);
            seen_change = true;
        }
        if taken {
            rows.push(InlineRow::Removed(old));
            old += 1;
        } else if put {
            rows.push(InlineRow::Added(new));
            new += 1;
        } else {
            // One side running out first means the change sets do not match the
            // texts; the rest is still shown rather than dropped.
            if old > old_count {
                rows.append(&mut same);
                rows.push(InlineRow::Added(new));
            } else if new > new_count {
                rows.append(&mut same);
                rows.push(InlineRow::Removed(old));
            } else {
                same.push(InlineRow::Same { old, new });
            }
            old += 1;
            new += 1;
        }
    }
    fold(&mut rows, &mut same, seen_change, false);
    rows
}

/// Moves an unchanged stretch into `rows`, keeping only the context next to a
/// change before it and after it.
fn fold(rows: &mut Vec<InlineRow>, same: &mut Vec<InlineRow>, before: bool, after: bool) {
    let head = if before { CONTEXT } else { 0 };
    let tail = if after { CONTEXT } else { 0 };
    // A fold must save more than the row it takes.
    if same.len() <= head + tail + 1 {
        rows.append(same);
        return;
    }
    rows.extend_from_slice(&same[..head]);
    rows.push(InlineRow::Gap(same.len() - head - tail));
    rows.extend_from_slice(&same[same.len() - tail..]);
    same.clear();
}

#[cfg(test)]
mod tests {
    use super::*;
    use InlineRow::{Added, Gap, Removed, Same};

    fn set(lines: &[usize]) -> BTreeSet<usize> {
        lines.iter().copied().collect()
    }

    #[test]
    fn a_changed_line_shows_the_old_text_above_the_new() {
        let rows = inline_rows(3, 3, &set(&[2]), &set(&[2]));
        assert_eq!(
            rows,
            [
                Same { old: 1, new: 1 },
                Removed(2),
                Added(2),
                Same { old: 3, new: 3 }
            ]
        );
    }

    #[test]
    fn far_unchanged_lines_are_folded_and_numbers_stay_in_step() {
        let rows = inline_rows(40, 41, &set(&[]), &set(&[20]));
        assert_eq!(rows[0], Gap(16));
        assert_eq!(rows[1], Same { old: 17, new: 17 });
        assert_eq!(rows[4], Added(20));
        assert_eq!(rows[5], Same { old: 20, new: 21 });
        assert_eq!(rows[8], Gap(18));
        assert_eq!(rows.len(), 9);
    }

    #[test]
    fn new_deleted_and_unchanged_files_and_wrong_sets_are_all_shown() {
        assert_eq!(
            inline_rows(0, 2, &set(&[]), &set(&[1, 2])),
            [Added(1), Added(2)]
        );
        assert_eq!(inline_rows(1, 0, &set(&[1]), &set(&[])), [Removed(1)]);
        assert_eq!(inline_rows(9, 9, &set(&[]), &set(&[])), [Gap(9)]);
        assert_eq!(
            inline_rows(1, 2, &set(&[]), &set(&[])),
            [Same { old: 1, new: 1 }, Added(2)]
        );
    }
}
