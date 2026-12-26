//! Turns what is known about a document's lines into marks around its text: change
//! bars, the note after a line, the overview strip and the spotlight.
use super::{Workbench, git_history_tab::relative_time, theme};
use crate::{
    model::line_diff::{self, ChangeKind},
    services::source_control::GitBlameLine,
};
use eframe::egui::Color32;
use lumen_editor_surface::{
    CurrentLine, Decorations, LineChange, LineNote, Spotlight, StripLane, StripMark,
};
use lumen_language_services::diagnostics::DiagnosticSeverity;
use std::collections::BTreeMap;

/// How much of an unlit line the spotlight's veil covers.
const VEIL: f32 = 0.68;

pub(super) fn severity_color(colors: &theme::Palette, severity: DiagnosticSeverity) -> Color32 {
    match severity {
        DiagnosticSeverity::Error => colors.error,
        DiagnosticSeverity::Warning => colors.warning,
        _ => colors.info,
    }
}

fn change_mark(colors: &theme::Palette, change: &line_diff::LineChange) -> LineChange {
    LineChange {
        lines: change.lines.clone(),
        color: match change.kind {
            ChangeKind::Added => colors.success,
            ChangeKind::Modified => colors.info,
            ChangeKind::Removed => colors.error,
        },
        removed: change.kind == ChangeKind::Removed,
    }
}

/// "Ada, 5 d ago: Fix the parser", or that the line is not committed.
fn blame_note(line: &GitBlameLine, now: i64) -> String {
    if line.is_uncommitted() {
        return "Not committed yet".into();
    }
    format!(
        "{}, {}: {}",
        line.author,
        relative_time(now, line.time),
        line.summary
    )
}

impl Workbench<'_> {
    pub(super) fn line_decorations(&self, index: usize, colors: &theme::Palette) -> Decorations {
        let file = &self.editor.files[index];
        let mut decorations = Decorations {
            current_line: Some(CurrentLine {
                band: theme::current_line(colors),
                number: colors.lamp_text,
            }),
            ..Default::default()
        };
        // A comparison already colors its lines and has its own scrolling.
        if self.view.source_control.diff_scroll_hook {
            return decorations;
        }
        let Some(marks) = self.view.reading.marks.get(&file.id) else {
            return decorations;
        };
        decorations.changes = marks
            .changes()
            .iter()
            .map(|change| change_mark(colors, change))
            .collect();
        let mut strip: Vec<_> = decorations
            .changes
            .iter()
            .map(|change| StripMark {
                lines: change.lines.clone(),
                color: change.color,
                lane: StripLane::Changes,
            })
            .collect();
        if let Some(find) = self.view.find.get(&file.id).filter(|find| find.open) {
            let mut last = 0;
            for range in &find.matches {
                let line = marks.line_of(range.start);
                if line != last {
                    strip.push(StripMark {
                        lines: line..line + 1,
                        color: colors.lamp_line,
                        lane: StripLane::Findings,
                    });
                    last = line;
                }
            }
        }
        // One note per line: the most serious problem there.
        let mut problems: BTreeMap<usize, (DiagnosticSeverity, &str)> = BTreeMap::new();
        for diagnostic in self
            .view
            .language_server_diagnostics
            .get(&file.id)
            .into_iter()
            .flatten()
        {
            let line = marks.line_of(diagnostic.range.start.min(file.text.len()));
            let entry = (diagnostic.severity, diagnostic.message.as_str());
            problems
                .entry(line)
                .and_modify(|current| {
                    if entry.0 < current.0 {
                        *current = entry;
                    }
                })
                .or_insert(entry);
        }
        let mut ranked: Vec<_> = problems.iter().collect();
        ranked.sort_by_key(|(_, (severity, _))| std::cmp::Reverse(*severity));
        strip.extend(ranked.into_iter().map(|(line, (severity, _))| StripMark {
            lines: *line..*line + 1,
            color: severity_color(colors, *severity),
            lane: StripLane::Findings,
        }));
        decorations.strip = Some(strip);
        let caret = self.view.reading.caret_line(file.id);
        if let Some(line) = caret.filter(|line| !problems.contains_key(line))
            && self
                .view
                .settings
                .document_boolean("editor.line_blame", file.path.as_deref())
            && let Some(blame) = marks
                .blame(file, line)
                .filter(|blame| !blame.text.trim().is_empty())
        {
            let now = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map_or(0, |elapsed| elapsed.as_secs() as i64);
            decorations.notes.push(LineNote {
                line,
                text: blame_note(blame, now),
                color: colors.muted,
            });
        }
        decorations
            .notes
            .extend(problems.iter().map(|(line, (severity, message))| LineNote {
                line: *line,
                text: message.lines().next().unwrap_or_default().to_owned(),
                color: severity_color(colors, *severity),
            }));
        let folds = self
            .view
            .fold_tabs
            .get(&file.id)
            .map_or(&[][..], |folds| folds.ranges.as_slice());
        if self.editor.active_id() == Some(file.id) {
            decorations.spotlight =
                self.view
                    .reading
                    .spotlight(file, folds)
                    .map(|lines| Spotlight {
                        lines,
                        veil: colors.bg.gamma_multiply(VEIL),
                    });
        }
        decorations
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn blame_notes_name_the_author_age_and_commit() {
        let mut line = GitBlameLine {
            commit: "a".repeat(40),
            author: "Ada".into(),
            time: 1_000,
            summary: "Fix the parser".into(),
            text: "x".into(),
        };
        assert_eq!(
            blame_note(&line, 1_000 + 5 * 86_400),
            "Ada, 5 d ago: Fix the parser"
        );
        line.commit = "0".repeat(40);
        assert_eq!(blame_note(&line, 2_000), "Not committed yet");
    }
}
