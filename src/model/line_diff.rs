//! Which lines of a text differ from an earlier version, for the change bars.
//! A shortest-edit diff (Myers) over whole lines, with a bound on the work.
use std::{collections::HashMap, ops::Range};

/// Past this many edits the differing middle is reported as one changed block.
/// The bars then say less, but a rewritten file never costs quadratic time.
const MAX_EDITS: usize = 800;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ChangeKind {
    Added,
    Modified,
    Removed,
}

/// `lines` are 1-based lines of the new text. For `Removed` the range is empty
/// and starts at the line that followed the removed ones.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct LineChange {
    pub(crate) kind: ChangeKind,
    pub(crate) lines: Range<usize>,
}

/// Compares line content only: `\r\n` equals `\n`, so a checkout that converts
/// line endings does not mark the whole file.
pub(crate) fn changed_lines(old: &str, new: &str) -> Vec<LineChange> {
    let mut ids: HashMap<&str, u32> = HashMap::new();
    let mut number = |line| {
        let next = ids.len() as u32;
        *ids.entry(line).or_insert(next)
    };
    let old: Vec<u32> = old.lines().map(&mut number).collect();
    let new: Vec<u32> = new.lines().map(&mut number).collect();
    let prefix = old.iter().zip(&new).take_while(|(a, b)| a == b).count();
    let suffix = old[prefix..]
        .iter()
        .rev()
        .zip(new[prefix..].iter().rev())
        .take_while(|(a, b)| a == b)
        .count();
    let (a, b) = (
        &old[prefix..old.len() - suffix],
        &new[prefix..new.len() - suffix],
    );
    let mut changes = Vec::new();
    let mut push = |old: Range<usize>, new: Range<usize>| {
        let kind = match (old.is_empty(), new.is_empty()) {
            (true, true) => return,
            (true, false) => ChangeKind::Added,
            (false, false) => ChangeKind::Modified,
            (false, true) => ChangeKind::Removed,
        };
        changes.push(LineChange {
            kind,
            lines: prefix + new.start + 1..prefix + new.end + 1,
        });
    };
    match matching_lines(a, b) {
        Some(matches) => {
            let (mut x, mut y) = (0, 0);
            for (i, j) in matches.into_iter().chain([(a.len(), b.len())]) {
                push(x..i, y..j);
                (x, y) = (i + 1, j + 1);
            }
        }
        None => push(0..a.len(), 0..b.len()),
    }
    changes
}

/// Pairs of equal lines on a shortest edit path, or `None` past `MAX_EDITS`.
fn matching_lines(a: &[u32], b: &[u32]) -> Option<Vec<(usize, usize)>> {
    if a.is_empty() || b.is_empty() {
        return Some(Vec::new());
    }
    let (n, m) = (a.len() as isize, b.len() as isize);
    let limit = (a.len() + b.len()).min(MAX_EDITS);
    let offset = limit as isize + 1;
    let mut furthest = vec![0isize; 2 * limit + 3];
    // The frontier before each round, enough to walk the path back.
    let mut rounds: Vec<Vec<isize>> = Vec::new();
    let at = |k: isize| (k + offset) as usize;
    for d in 0..=limit as isize {
        rounds.push(furthest[at(-d - 1)..=at(d + 1)].to_vec());
        for k in (-d..=d).step_by(2) {
            let down = k == -d || (k != d && furthest[at(k - 1)] < furthest[at(k + 1)]);
            let mut x = if down {
                furthest[at(k + 1)]
            } else {
                furthest[at(k - 1)] + 1
            };
            while x < n && x - k < m && a[x as usize] == b[(x - k) as usize] {
                x += 1;
            }
            furthest[at(k)] = x;
            if x >= n && x - k >= m {
                return Some(walk_back(&rounds, n, m));
            }
        }
    }
    None
}

fn walk_back(rounds: &[Vec<isize>], n: isize, m: isize) -> Vec<(usize, usize)> {
    let (mut x, mut y) = (n, m);
    let mut matches = Vec::new();
    for (d, before) in rounds.iter().enumerate().rev() {
        let d = d as isize;
        let at = |k: isize| before[(k + d + 1) as usize];
        let k = x - y;
        let down = k == -d || (k != d && at(k - 1) < at(k + 1));
        let from = if down { k + 1 } else { k - 1 };
        // Round zero starts at the origin rather than from an earlier edit.
        let (start_x, start_y) = if d == 0 {
            (0, 0)
        } else {
            (at(from), at(from) - from)
        };
        let edited = if d == 0 {
            0
        } else if down {
            start_x
        } else {
            start_x + 1
        };
        while x > edited && y > 0 {
            x -= 1;
            y -= 1;
            matches.push((x as usize, y as usize));
        }
        (x, y) = (start_x, start_y);
    }
    matches.reverse();
    matches
}

#[cfg(test)]
mod tests {
    use super::*;

    fn kinds(old: &str, new: &str) -> Vec<(ChangeKind, Range<usize>)> {
        changed_lines(old, new)
            .into_iter()
            .map(|change| (change.kind, change.lines))
            .collect()
    }

    #[test]
    fn additions_edits_and_removals_are_told_apart() {
        use ChangeKind::*;
        assert!(kinds("a\nb\n", "a\nb\n").is_empty());
        assert_eq!(kinds("a\nb\n", "a\nx\nb\n"), [(Added, 2..3)]);
        assert_eq!(kinds("a\nb\nc\n", "a\nB\nc\n"), [(Modified, 2..3)]);
        assert_eq!(kinds("a\nb\nc\n", "a\nc\n"), [(Removed, 2..2)]);
        assert_eq!(kinds("a\nb\n", "a\n"), [(Removed, 2..2)]);
        assert_eq!(kinds("", "a\nb\n"), [(Added, 1..3)]);
        assert_eq!(
            kinds("a\nb\nc\nd\ne\nf\n", "a\nB\nc\ne\nf\ng\n"),
            [(Modified, 2..3), (Removed, 4..4), (Added, 6..7)]
        );
    }

    #[test]
    fn converted_line_endings_are_not_changes() {
        assert!(kinds("a\nb\n", "a\r\nb\r\n").is_empty());
        assert_eq!(
            kinds("a\nb\n", "a\r\nc\r\n"),
            [(ChangeKind::Modified, 2..3)]
        );
    }

    /// The unmarked lines must be exactly a common subsequence of both texts.
    #[test]
    fn unmarked_lines_are_common_to_both_texts_for_many_small_inputs() {
        let mut seed = 7u32;
        let mut next = |bound: u32| {
            seed = seed.wrapping_mul(1_103_515_245).wrapping_add(12_345);
            (seed >> 16) % bound
        };
        for _ in 0..3_000 {
            let text = |next: &mut dyn FnMut(u32) -> u32| -> Vec<String> {
                (0..next(9)).map(|_| next(4).to_string()).collect()
            };
            let (old, new) = (text(&mut next), text(&mut next));
            let changes = changed_lines(&old.join("\n"), &new.join("\n"));
            let marked = |line: usize| changes.iter().any(|change| change.lines.contains(&line));
            let kept: Vec<_> = (1..=new.len())
                .filter(|line| !marked(*line))
                .map(|line| &new[line - 1])
                .collect();
            let mut rest = old.iter();
            assert!(
                kept.iter().all(|line| rest.any(|old| old == *line)),
                "{old:?} -> {new:?}: {changes:?}"
            );
            assert_eq!(
                kept.len(),
                common(&old, &new),
                "{old:?} -> {new:?}: {changes:?}"
            );
        }
    }

    fn common(a: &[String], b: &[String]) -> usize {
        let mut table = vec![vec![0; b.len() + 1]; a.len() + 1];
        for i in 0..a.len() {
            for j in 0..b.len() {
                table[i + 1][j + 1] = if a[i] == b[j] {
                    table[i][j] + 1
                } else {
                    table[i][j + 1].max(table[i + 1][j])
                };
            }
        }
        table[a.len()][b.len()]
    }

    #[test]
    fn a_rewritten_large_file_is_one_block_and_stays_quick() {
        let old: String = (0..40_000).map(|line| format!("old {line}\n")).collect();
        let new: String = (0..40_000).map(|line| format!("new {line}\n")).collect();
        let started = std::time::Instant::now();
        assert_eq!(kinds(&old, &new), [(ChangeKind::Modified, 1..40_001)]);
        assert!(started.elapsed() < std::time::Duration::from_secs(5));
    }
}
