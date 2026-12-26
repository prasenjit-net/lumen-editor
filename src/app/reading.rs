//! What the editor shows about lines besides their text: changes since the last
//! commit, who wrote the current line, and the Spotlight and Focus reading modes.
//! Git and large comparisons run on worker threads; nothing here edits a document.
use super::{LumenApp, output::BottomView};
use crate::{
    model::{Document, DocumentId, line_diff},
    services::source_control::{GitBlameLine, GitSnapshot},
};
use eframe::egui;
use lumen_editor_core::FoldRange;
use std::{
    collections::HashMap,
    ops::Range,
    path::{Path, PathBuf},
    sync::{
        Arc,
        mpsc::{self, Receiver, TryRecvError},
    },
    time::{Duration, Instant},
};

/// How long the caret stays on a line before Git is asked who wrote the file.
const CARET_REST: Duration = Duration::from_millis(350);
/// Large files are compared after typing pauses; small ones on every edit.
const DIFF_PAUSE: Duration = Duration::from_millis(250);
/// Old plus new text below this is compared at once, in well under a frame.
const DIFF_NOW_BYTES: usize = 96 * 1024;
/// How long a tab shows the tick after saving.
pub(crate) const SAVED_TICK: Duration = Duration::from_millis(1400);

/// A file at a commit: what the committed text and blame are cached for.
#[derive(Clone, Debug, PartialEq, Eq)]
struct Baseline {
    root: PathBuf,
    path: String,
    commit: String,
}

type BlameResult = Result<Vec<GitBlameLine>, String>;

struct Job<K, T> {
    key: K,
    receiver: Receiver<T>,
}

impl<K: PartialEq, T: Send + 'static> Job<K, T> {
    fn start(key: K, ctx: &egui::Context, work: impl FnOnce() -> T + Send + 'static) -> Self {
        let (sender, receiver) = mpsc::channel();
        let ctx = ctx.clone();
        std::thread::spawn(move || {
            let _ = sender.send(work());
            ctx.request_repaint();
        });
        Self { key, receiver }
    }
}

/// The finished result of `job`, clearing it; `None` while it is still running.
/// A worker that died yields `Some((key, None))` so it is not started again.
fn finished<K, T>(job: &mut Option<Job<K, T>>) -> Option<(K, Option<T>)> {
    let result = match job.as_ref()?.receiver.try_recv() {
        Ok(value) => Some(value),
        Err(TryRecvError::Disconnected) => None,
        Err(TryRecvError::Empty) => return None,
    };
    job.take().map(|job| (job.key, result))
}

/// Line information of one open document.
#[derive(Default)]
pub(crate) struct LineMarks {
    /// Set by the editor when it draws the document, so only visible files cost.
    pub(crate) visible: bool,
    /// Byte where each line starts, for `starts_revision`.
    starts: Vec<usize>,
    starts_revision: Option<u64>,
    committed: Option<(Baseline, Option<Arc<str>>)>,
    committed_job: Option<Job<Baseline, Option<String>>>,
    changes: Arc<Vec<line_diff::LineChange>>,
    compared: Option<(Baseline, u64)>,
    compare_job: Option<Job<(Baseline, u64), Vec<line_diff::LineChange>>>,
    edited: Option<(u64, Instant)>,
    blame: Option<((Baseline, u64), Vec<GitBlameLine>)>,
    blame_job: Option<Job<(Baseline, u64), BlameResult>>,
    caret: Option<(usize, Instant)>,
    /// Lines of each function the language server reported, for one revision.
    functions: Option<(u64, Vec<Range<usize>>)>,
    functions_asked: Option<u64>,
}

impl LineMarks {
    /// The 1-based line holding `byte`.
    pub(crate) fn line_of(&self, byte: usize) -> usize {
        self.starts.partition_point(|start| *start <= byte).max(1)
    }

    pub(crate) fn changes(&self) -> &[line_diff::LineChange] {
        &self.changes
    }

    pub(crate) fn index_lines(&mut self, document: &Document) {
        if self.starts_revision != Some(document.revision) {
            self.starts.clear();
            self.starts.push(0);
            let text = document.text.as_bytes();
            self.starts
                .extend(memchr_lines(text).map(|newline| newline + 1));
            self.starts_revision = Some(document.revision);
        }
    }

    /// Who last changed `line`, if that is known for exactly this text.
    pub(crate) fn blame(&self, document: &Document, line: usize) -> Option<&GitBlameLine> {
        if document.dirty || document.disk_changed {
            return None;
        }
        let ((_, revision), lines) = self.blame.as_ref()?;
        (*revision == document.revision)
            .then(|| lines.get(line - 1))
            .flatten()
    }

    fn functions(&self, revision: u64) -> Option<&[Range<usize>]> {
        self.functions
            .as_ref()
            .filter(|(at, functions)| *at == revision && !functions.is_empty())
            .map(|(_, functions)| functions.as_slice())
    }
}

fn memchr_lines(text: &[u8]) -> impl Iterator<Item = usize> + '_ {
    text.iter()
        .enumerate()
        .filter(|(_, byte)| **byte == b'\n')
        .map(|(index, _)| index)
}

/// Panels as they were before Focus mode hid them.
#[derive(Clone, Copy, Debug)]
pub(crate) struct BeforeFocus {
    sidebar: bool,
    agents: bool,
    bottom: Option<BottomView>,
    spotlight: bool,
}

#[derive(Default)]
pub(crate) struct Reading {
    pub(crate) spotlight: bool,
    pub(crate) focus: Option<BeforeFocus>,
    pub(crate) marks: HashMap<DocumentId, LineMarks>,
    /// When each document was last saved, for the brief tick in its tab.
    pub(crate) saved_at: HashMap<DocumentId, Instant>,
}

/// The repository of an open file: the innermost one, for a nested checkout.
fn baseline(repositories: &[GitSnapshot], path: &Path) -> Option<Baseline> {
    let repository = repositories
        .iter()
        .filter(|repository| path.starts_with(&repository.root))
        .max_by_key(|repository| repository.root.components().count())?;
    let commit = repository.head_commit.clone()?;
    let relative = path.strip_prefix(&repository.root).ok()?.to_str()?;
    Some(Baseline {
        root: repository.root.clone(),
        path: relative.replace('\\', "/"),
        commit,
    })
}

const FUNCTION_WORDS: [&str; 8] = [
    "fn", "func", "function", "def", "fun", "sub", "proc", "defp",
];
const BLOCK_WORDS: [&str; 22] = [
    "if",
    "for",
    "while",
    "loop",
    "switch",
    "match",
    "catch",
    "else",
    "try",
    "do",
    "with",
    "return",
    "impl",
    "struct",
    "enum",
    "trait",
    "class",
    "interface",
    "mod",
    "namespace",
    "unsafe",
    "select",
];

/// Whether a fold's first line reads like the start of a function. Used only
/// when no language server says so.
fn opens_function(header: &str) -> bool {
    let code = header.trim_start();
    let words = |text: &str| -> Vec<String> {
        text.split(|ch: char| !ch.is_alphanumeric() && ch != '_')
            .filter(|word| !word.is_empty())
            .map(str::to_owned)
            .collect()
    };
    let before_arguments = words(code.split('(').next().unwrap_or(code));
    if before_arguments
        .iter()
        .any(|word| FUNCTION_WORDS.contains(&word.as_str()))
    {
        return true;
    }
    // `int main(void) {`, `render() {`, `const go = (x) => {`
    let first = before_arguments.first().map(String::as_str);
    let called = code.contains('(')
        && code.trim_end().ends_with('{')
        && first.is_some_and(|word| !BLOCK_WORDS.contains(&word))
        // `} else if (x) {` and `foo(function () {` style calls are blocks.
        && !code.starts_with('}');
    called && (code.contains("=>") || code.contains(") ") || code.contains("){"))
}

/// The 1-based lines to keep lit for a caret on `line`: its function, with the
/// comments and attributes directly above it. `None` outside any function.
fn spotlight_lines(
    text: &str,
    line: usize,
    functions: Option<&[Range<usize>]>,
    folds: &[FoldRange],
) -> Option<Range<usize>> {
    let innermost = |ranges: &mut dyn Iterator<Item = Range<usize>>| {
        ranges
            .filter(|range| range.contains(&line))
            .min_by_key(|range| range.len())
    };
    let lines: Vec<&str> = text.lines().collect();
    let found = match functions {
        Some(functions) => innermost(&mut functions.iter().cloned()),
        None => innermost(
            &mut folds
                .iter()
                .filter(|fold| {
                    lines
                        .get(fold.header)
                        .is_some_and(|header| opens_function(header))
                })
                .map(|fold| fold.header + 1..fold.end + 2),
        ),
    }?;
    let mut start = found.start;
    while start > 1
        && lines.get(start - 2).is_some_and(|above| {
            let above = above.trim_start();
            ["//", "#[", "@", "/*", "*", "# "]
                .iter()
                .any(|mark| above.starts_with(mark))
        })
    {
        start -= 1;
    }
    Some(start..found.end)
}

impl Reading {
    /// Lines to keep lit in `document`, when Spotlight is on.
    pub(crate) fn spotlight(
        &self,
        document: &Document,
        folds: &[FoldRange],
    ) -> Option<Range<usize>> {
        if !self.spotlight {
            return None;
        }
        let marks = self.marks.get(&document.id)?;
        let (line, _) = marks.caret?;
        spotlight_lines(
            &document.text,
            line,
            marks.functions(document.revision),
            folds,
        )
    }

    /// Records where the caret is now; true when it moved to another line.
    pub(crate) fn caret_moved(&mut self, document: &Document) -> bool {
        let marks = self.marks.entry(document.id).or_default();
        marks.visible = true;
        marks.index_lines(document);
        let Some(buffer) = &document.editing else {
            return false;
        };
        let selections = buffer.selections();
        let line = marks.line_of(selections.selections()[selections.primary_index()].head);
        if marks.caret.is_some_and(|(at, _)| at == line) {
            return false;
        }
        marks.caret = Some((line, Instant::now()));
        true
    }

    pub(crate) fn caret_line(&self, document: DocumentId) -> Option<usize> {
        self.marks.get(&document)?.caret.map(|(line, _)| line)
    }

    /// Whether the tab should still show its saved tick, and for how long.
    pub(crate) fn saved_tick(&self, document: DocumentId) -> Option<Duration> {
        SAVED_TICK.checked_sub(self.saved_at.get(&document)?.elapsed())
    }
}

impl LumenApp {
    pub(crate) fn toggle_spotlight(&mut self) {
        self.view.reading.spotlight = !self.view.reading.spotlight;
        self.view.status = if self.view.reading.spotlight {
            "Spotlight on: only the current function is lit"
        } else {
            "Spotlight off"
        }
        .into();
    }

    /// Hides every panel and lights the current function, or puts everything
    /// back exactly as it was. Terminals and tasks keep running meanwhile.
    pub(crate) fn toggle_focus_mode(&mut self, ctx: &egui::Context) {
        super::output::clear_text_selection(ctx);
        let bottom = self.visible_bottom_view();
        if let Some(before) = self.view.reading.focus.take() {
            self.view.sidebar_visible = before.sidebar;
            self.view.agents.open = before.agents;
            self.view.reading.spotlight = before.spotlight;
            if bottom != before.bottom {
                self.view.terminal.open = false;
                self.view.output.open = false;
                self.view.problems.open = false;
                self.view.task_runs.panel_open = false;
                if before.bottom.is_some() {
                    self.view.bottom_restore = before.bottom;
                    self.toggle_bottom_panel(ctx);
                }
            }
            self.view.status = "Focus mode off".into();
            return;
        }
        self.view.reading.focus = Some(BeforeFocus {
            sidebar: self.view.sidebar_visible,
            agents: self.view.agents.open,
            bottom,
            spotlight: self.view.reading.spotlight,
        });
        self.view.sidebar_visible = false;
        self.view.agents.open = false;
        if bottom.is_some() {
            self.toggle_bottom_panel(ctx);
        }
        self.view.reading.spotlight = true;
        self.view.focus_editor = self.editor.active().is_some();
        self.view.status = format!(
            "Focus mode: press {} to bring the panels back",
            crate::ui::shortcut::primary(".")
        );
    }

    /// Opens the comparison for an open file, switching to its repository.
    pub(crate) fn show_file_changes(&mut self, path: &Path, ctx: &egui::Context) {
        let target = self
            .view
            .source_control
            .repositories
            .iter()
            .filter_map(|repository| {
                let (relative, side) = super::agent_panel::changed_file_diff(repository, path)?;
                Some((repository.root.clone(), relative, side))
            })
            .max_by_key(|(root, _, _)| root.components().count());
        let Some((root, relative, side)) = target else {
            self.view.status = "This file has no uncommitted changes".into();
            return;
        };
        self.select_repository(root);
        self.show_source_diff(relative, side, ctx);
    }

    pub(crate) fn note_saved(&mut self, document: DocumentId) {
        self.view.reading.saved_at.insert(document, Instant::now());
    }

    /// Starts and collects the background work behind the marks of every
    /// document drawn this frame.
    pub(crate) fn update_line_marks(&mut self, ctx: &egui::Context) {
        let files = &self.editor.files;
        let open = |id: &DocumentId| files.iter().any(|file| file.id == *id);
        self.view.reading.marks.retain(|id, _| open(id));
        self.view
            .reading
            .saved_at
            .retain(|id, at| open(id) && at.elapsed() < SAVED_TICK);
        for file in files {
            let Some(marks) = self.view.reading.marks.get_mut(&file.id) else {
                continue;
            };
            if !std::mem::take(&mut marks.visible) {
                continue;
            }
            let baseline = file
                .path
                .as_deref()
                .and_then(|path| baseline(&self.view.source_control.repositories, path));
            let Some(baseline) = baseline else {
                marks.changes = Arc::default();
                marks.compared = None;
                marks.blame = None;
                continue;
            };
            update_committed(marks, &baseline, &self.source_control_service, ctx);
            update_changes(marks, file, &baseline, ctx);
            if self
                .view
                .settings
                .document_boolean("editor.line_blame", file.path.as_deref())
            {
                update_blame(marks, file, &baseline, &self.source_control_service, ctx);
            }
        }
        self.request_functions();
    }

    /// Asks the language server for the active document's functions once per
    /// revision, while Spotlight needs them.
    fn request_functions(&mut self) {
        if !self.view.reading.spotlight {
            return;
        }
        let Some((id, revision)) = self.editor.active().map(|file| (file.id, file.revision)) else {
            return;
        };
        let Some(marks) = self.view.reading.marks.get(&id) else {
            return;
        };
        if marks.functions_asked == Some(revision) || !self.request_outline() {
            return;
        }
        if let Some(marks) = self.view.reading.marks.get_mut(&id) {
            marks.functions_asked = Some(revision);
        }
    }

    pub(crate) fn set_document_functions(
        &mut self,
        document: DocumentId,
        revision: u64,
        functions: Vec<Range<usize>>,
    ) {
        if let Some(marks) = self.view.reading.marks.get_mut(&document) {
            marks.functions = Some((revision, functions));
        }
    }
}

type GitService = Arc<dyn crate::services::source_control::SourceControlService>;

fn update_committed(
    marks: &mut LineMarks,
    baseline: &Baseline,
    service: &GitService,
    ctx: &egui::Context,
) {
    if let Some((key, text)) = finished(&mut marks.committed_job) {
        marks.committed = Some((key, text.flatten().map(Arc::from)));
    }
    let current = marks
        .committed
        .as_ref()
        .is_some_and(|(key, _)| key == baseline);
    if current || marks.committed_job.is_some() {
        return;
    }
    let (service, key) = (service.clone(), baseline.clone());
    marks.committed_job = Some(Job::start(baseline.clone(), ctx, move || {
        service
            .committed_text(&key.root, &key.path, &key.commit)
            .ok()
            .flatten()
    }));
}

fn update_changes(
    marks: &mut LineMarks,
    file: &Document,
    baseline: &Baseline,
    ctx: &egui::Context,
) {
    if let Some((key, changes)) = finished(&mut marks.compare_job) {
        marks.changes = Arc::new(changes.unwrap_or_default());
        marks.compared = Some(key);
    }
    let Some((_, committed)) = marks.committed.as_ref().filter(|(key, _)| key == baseline) else {
        return;
    };
    // Untracked and newly added files have nothing to compare with; marking
    // every line would say nothing.
    let Some(committed) = committed.clone() else {
        marks.changes = Arc::default();
        marks.compared = None;
        return;
    };
    let key = (baseline.clone(), file.revision);
    if marks.compared.as_ref() == Some(&key) {
        return;
    }
    if committed.len() + file.text.len() <= DIFF_NOW_BYTES {
        marks.compare_job = None;
        marks.changes = Arc::new(line_diff::changed_lines(&committed, &file.text));
        marks.compared = Some(key);
        // Drawn before this ran, so show the result without waiting for input.
        ctx.request_repaint();
        return;
    }
    let edited = match marks.edited {
        Some((revision, at)) if revision == file.revision => at,
        _ => {
            let now = Instant::now();
            marks.edited = Some((file.revision, now));
            now
        }
    };
    if marks.compare_job.is_some() {
        return;
    }
    let waited = edited.elapsed();
    if marks.compared.is_some() && waited < DIFF_PAUSE {
        ctx.request_repaint_after(DIFF_PAUSE - waited);
        return;
    }
    let text = file.text.clone();
    marks.compare_job = Some(Job::start(key, ctx, move || {
        line_diff::changed_lines(&committed, &text)
    }));
}

fn update_blame(
    marks: &mut LineMarks,
    file: &Document,
    baseline: &Baseline,
    service: &GitService,
    ctx: &egui::Context,
) {
    if let Some((key, lines)) = finished(&mut marks.blame_job) {
        // A failure (an untracked or oversized file) is remembered as no lines.
        let lines = lines.and_then(Result::ok).unwrap_or_default();
        marks.blame = Some((key, lines));
    }
    let key = (baseline.clone(), file.revision);
    let known = marks.blame.as_ref().is_some_and(|(at, _)| *at == key);
    if known || marks.blame_job.is_some() || file.dirty || file.disk_changed {
        return;
    }
    let Some((_, since)) = marks.caret else {
        return;
    };
    let rested = since.elapsed();
    if rested < CARET_REST {
        ctx.request_repaint_after(CARET_REST - rested);
        return;
    }
    let (service, target) = (service.clone(), baseline.clone());
    marks.blame_job = Some(Job::start(key, ctx, move || {
        service.blame(&target.root, &target.path)
    }));
}

#[cfg(test)]
mod tests;
