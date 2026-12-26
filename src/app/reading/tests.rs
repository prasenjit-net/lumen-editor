use super::*;
use crate::{app::command::Command, model::line_diff::ChangeKind};
use std::process::Command as Process;

fn folds(text: &str, language: lumen_editor_core::syntax::Language) -> Vec<FoldRange> {
    lumen_editor_core::discover_folds(text, language)
}

const RUST: &str = "\
use std::fmt;

/// Says hello.
#[inline]
fn hello(name: &str) {
    if name.is_empty() {
        return;
    }
    println!(\"{name}\");
}

impl Thing {
    fn run(&self) {
        for x in 0..3 {
            work(x);
        }
    }
}
";

#[test]
fn spotlight_lights_the_function_with_its_comments_and_not_the_block_or_impl() {
    let ranges = folds(RUST, lumen_editor_core::syntax::Language::Rust);
    let lit = |line| spotlight_lines(RUST, line, None, &ranges);
    assert_eq!(lit(7), Some(3..11), "inside the if, the whole function");
    assert_eq!(lit(5), Some(3..11));
    assert_eq!(lit(15), Some(13..18), "the method, not the loop or impl");
    assert_eq!(lit(1), None);
    assert_eq!(lit(12), None, "the impl line is in no function");
}

#[test]
fn the_language_servers_functions_win_over_folds() {
    let ranges = folds(RUST, lumen_editor_core::syntax::Language::Rust);
    let functions = [5..11, 13..18];
    assert_eq!(
        spotlight_lines(RUST, 7, Some(&functions), &ranges),
        Some(3..11)
    );
    assert_eq!(spotlight_lines(RUST, 11, Some(&functions), &ranges), None);
}

#[test]
fn function_openings_are_recognised_across_languages() {
    for header in [
        "pub(crate) async fn go<T>(x: T) -> u8 {",
        "func (s *Server) Run() error {",
        "def run(self):",
        "export default function App() {",
        "const go = (x) => {",
        "int main(void) {",
        "  render() {",
        "public static void main(String[] args) {",
        "fun greet(name: String) {",
    ] {
        assert!(opens_function(header), "{header}");
    }
    for header in [
        "if (x) {",
        "} else if (x) {",
        "while (true) {",
        "for (int i = 0; i < 3; i++) {",
        "switch (kind) {",
        "impl Display for Thing {",
        "struct Point {",
        "class Foo(Base):",
        "{",
        "\"scripts\": {",
    ] {
        assert!(!opens_function(header), "{header}");
    }
}

fn snapshot(root: &str, commit: Option<&str>) -> GitSnapshot {
    GitSnapshot {
        root: root.into(),
        head_commit: commit.map(str::to_owned),
        ..Default::default()
    }
}

#[test]
fn a_nested_repository_owns_its_files_and_an_unborn_one_has_no_baseline() {
    let repositories = [snapshot("/w", Some("aa")), snapshot("/w/lib", Some("bb"))];
    let found = baseline(&repositories, Path::new("/w/lib/src/a.rs")).unwrap();
    assert_eq!(
        (found.path.as_str(), found.commit.as_str()),
        ("src/a.rs", "bb")
    );
    assert_eq!(
        baseline(&repositories, Path::new("/w/library.rs"))
            .unwrap()
            .commit,
        "aa"
    );
    assert!(baseline(&repositories, Path::new("/elsewhere/a.rs")).is_none());
    assert!(baseline(&[snapshot("/w", None)], Path::new("/w/a.rs")).is_none());
}

struct Repo {
    _directory: tempfile::TempDir,
    root: PathBuf,
}

impl Repo {
    fn new(text: &str) -> Self {
        let directory = tempfile::tempdir().unwrap();
        let root = crate::services::source_control::canonical_path(directory.path()).unwrap();
        let repo = Self {
            _directory: directory,
            root,
        };
        repo.git(&["init", "-q"]);
        repo.git(&["config", "core.autocrlf", "false"]);
        std::fs::write(repo.file(), text).unwrap();
        repo.git(&["add", "a.txt"]);
        repo.git(&["commit", "-q", "-m", "First draft"]);
        repo
    }

    fn file(&self) -> PathBuf {
        self.root.join("a.txt")
    }

    fn git(&self, args: &[&str]) {
        let output = Process::new("git")
            .arg("-C")
            .arg(&self.root)
            .args([
                "-c",
                "user.name=Ada",
                "-c",
                "user.email=ada@example.invalid",
            ])
            .args(["-c", "commit.gpgsign=false"])
            .args(args)
            .output()
            .unwrap();
        assert!(output.status.success(), "{output:?}");
    }

    fn app(&self) -> LumenApp {
        let mut app = LumenApp::default();
        let text = std::fs::read_to_string(self.file()).unwrap();
        app.editor
            .files
            .push(Document::from_path(self.file(), text));
        app.editor.files[0].enable_shared_editing();
        app.editor.set_active_index(Some(0));
        self.refresh(&mut app);
        app
    }

    fn refresh(&self, app: &mut LumenApp) {
        use crate::services::source_control::{LocalGit, SourceControlService};
        let snapshot = LocalGit.snapshot(&self.root).unwrap().unwrap();
        app.view.source_control.repositories = vec![snapshot.clone()];
        app.view.source_control.snapshot = Some(snapshot);
    }
}

/// Runs frames of mark-keeping until `done`, as an open editor would.
fn settle(app: &mut LumenApp, what: &str, done: impl Fn(&LumenApp) -> bool) {
    let ctx = egui::Context::default();
    let deadline = Instant::now() + Duration::from_secs(20);
    loop {
        app.view.reading.caret_moved(&app.editor.files[0]);
        app.update_line_marks(&ctx);
        if done(app) {
            return;
        }
        assert!(Instant::now() < deadline, "timed out waiting for {what}");
        std::thread::sleep(Duration::from_millis(5));
    }
}

fn marks(app: &LumenApp) -> &LineMarks {
    &app.view.reading.marks[&app.editor.files[0].id]
}

fn insert(app: &mut LumenApp, text: &str) {
    let file = &mut app.editor.files[0];
    file.editing.as_mut().unwrap().type_text(text, 0.0).unwrap();
    file.sync_shared_editing();
}

#[test]
fn unsaved_edits_get_bars_and_hide_blame_until_saved() {
    let repo = Repo::new("one\ntwo\n");
    let mut app = repo.app();
    let blame = |app: &LumenApp, line| {
        marks(app)
            .blame(&app.editor.files[0], line)
            .map(|line| (line.author.clone(), line.summary.clone()))
    };
    settle(&mut app, "blame", |app| blame(app, 1).is_some());
    assert_eq!(blame(&app, 1), Some(("Ada".into(), "First draft".into())));
    assert_eq!(blame(&app, 9), None);
    assert!(marks(&app).changes().is_empty());

    insert(&mut app, "zero\n");
    settle(&mut app, "bars", |app| !marks(app).changes().is_empty());
    let change = &marks(&app).changes()[0];
    assert_eq!(
        (change.kind, change.lines.clone()),
        (ChangeKind::Added, 1..2)
    );
    assert_eq!(blame(&app, 1), None, "lines moved; the old answer is wrong");

    app.save_active();
    settle(&mut app, "blame of the saved text", |app| {
        blame(app, 2).is_some()
    });
    let file = &app.editor.files[0];
    assert!(marks(&app).blame(file, 1).unwrap().is_uncommitted());
    assert_eq!(blame(&app, 2).unwrap().0, "Ada");
    assert!(app.view.reading.saved_tick(file.id).is_some());

    repo.git(&["commit", "-q", "-a", "-m", "Second"]);
    repo.refresh(&mut app);
    settle(&mut app, "bars to clear after the commit", |app| {
        marks(app).changes().is_empty() && blame(app, 1).is_some_and(|line| line.1 == "Second")
    });
}

#[test]
fn a_large_file_is_compared_in_the_background() {
    let text: String = (0..9_000).map(|line| format!("line {line}\n")).collect();
    let repo = Repo::new(&text);
    let mut app = repo.app();
    assert!(text.len() * 2 > DIFF_NOW_BYTES);
    insert(&mut app, "zero\n");
    settle(&mut app, "bars", |app| !marks(app).changes().is_empty());
    assert_eq!(marks(&app).changes().len(), 1);
}

#[test]
fn untracked_files_and_files_outside_a_repository_have_no_marks() {
    let repo = Repo::new("one\n");
    let mut app = repo.app();
    let other = repo.root.join("new.txt");
    std::fs::write(&other, "x\ny\n").unwrap();
    app.editor.files[0] = Document::from_path(other, "x\ny\n".into());
    settle(&mut app, "the committed text", |app| {
        marks(app).committed.is_some()
    });
    assert!(marks(&app).changes().is_empty());

    app.editor.files[0] = Document::from_path("/nowhere/at/all.txt".into(), "x\n".into());
    settle(&mut app, "one frame", |_| true);
    assert!(marks(&app).committed_job.is_none() && marks(&app).blame_job.is_none());
}

#[test]
fn turning_blame_off_starts_no_blame() {
    let repo = Repo::new("one\n");
    let mut app = repo.app();
    app.view.settings.user.persisted.insert(
        "editor.line_blame".into(),
        lumen_settings_core::Value::Bool(false),
    );
    settle(&mut app, "the committed text", |app| {
        marks(app).committed.is_some()
    });
    std::thread::sleep(CARET_REST);
    settle(&mut app, "one frame", |_| true);
    assert!(marks(&app).blame.is_none() && marks(&app).blame_job.is_none());
}

#[test]
fn focus_mode_hides_every_panel_and_restores_exactly_what_was_open() {
    let ctx = egui::Context::default();
    for (sidebar, agents, problems, spotlight) in [
        (true, true, true, false),
        (false, true, false, true),
        (true, false, false, false),
    ] {
        let mut app = LumenApp::default();
        app.view.sidebar_visible = sidebar;
        app.view.agents.open = agents;
        app.view.problems.open = problems;
        app.view.reading.spotlight = spotlight;
        let state = |app: &LumenApp| {
            (
                app.view.sidebar_visible,
                app.view.agents.open,
                app.view.problems.open,
                app.view.reading.spotlight,
            )
        };
        let before = state(&app);
        app.execute(Command::ToggleFocusMode, &ctx);
        assert_eq!(state(&app), (false, false, false, true));
        // Opening something meanwhile does not change what comes back.
        app.execute(Command::ToggleSidebar, &ctx);
        app.execute(Command::ShowOutput, &ctx);
        app.execute(Command::ToggleFocusMode, &ctx);
        assert_eq!(state(&app), before);
        assert!(!app.view.output.open && !app.view.terminal.open);
    }
}

#[test]
fn show_changes_explains_when_there_are_none() {
    let repo = Repo::new("one\n");
    let mut app = repo.app();
    let ctx = egui::Context::default();
    app.execute(Command::ShowFileChanges(repo.file()), &ctx);
    assert!(app.view.status.contains("no uncommitted changes"));
    std::fs::write(repo.file(), "two\n").unwrap();
    repo.refresh(&mut app);
    app.execute(Command::ShowFileChanges(repo.file()), &ctx);
    assert!(
        app.view.source_control.loading,
        "the comparison is being read"
    );
}
