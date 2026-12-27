//! Running tasks: run state, the per-frame poller and the start/stop/restart
//! workflows. Processes live behind `TaskProcess`; the UI shows `TaskRuns` and
//! issues typed commands. Delayed events can only reach the run that owns the
//! process (runs are addressed by `RunId`, never by tab position or label).
use super::{
    LumenApp,
    command::Command,
    notices::{NoticeDraft, Severity},
};
use crate::{
    model::task_output::RunLog,
    services::task_process::{ExitReport, TaskEvent, TaskProcess},
};
use eframe::egui;
use lumen_task_core::{InputValue, ResolvedTask, SavePolicy, Scope, TaskDef, TaskKey};
use std::collections::HashMap;

/// Values collected for a run's declared inputs, keyed by the scope's file and id.
pub(crate) type InputMap = HashMap<(Scope, String), InputValue>;
use std::{
    path::PathBuf,
    time::{Duration, Instant},
};

/// Politeness window between "please stop" and killing the tree.
pub(crate) const STOP_GRACE: Duration = Duration::from_secs(3);
/// After the process exits, how long to wait for its pipes to close before
/// concluding that a leftover descendant is holding them open.
pub(crate) const DRAIN_DEADLINE: Duration = Duration::from_secs(2);
/// Output processed per frame across all runs.
pub(crate) const FRAME_BYTES: usize = 256 * 1024;
/// Retained text per run, and across all runs.
pub(crate) const RUN_LOG_BYTES: usize = 4 * 1024 * 1024;
pub(crate) const GLOBAL_LOG_BYTES: usize = 32 * 1024 * 1024;
/// Completed runs kept for inspection; active runs are never evicted.
pub(crate) const MAX_FINISHED_RUNS: usize = 20;
/// Concurrent running processes (settings will make this configurable, 1-32).
pub(crate) const MAX_ACTIVE_RUNS: usize = 4;
/// Problems kept per run; more are counted but not stored.
pub(crate) const MAX_PROBLEMS_PER_RUN: usize = 500;
/// Scrollback kept by a pseudo-terminal run (a bounded emulator, not a text log).
pub(crate) const PTY_HISTORY_LINES: usize = 2000;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(crate) struct RunId(u64);

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum RunOutcome {
    Succeeded(ExitReport),
    /// Exited with a code outside the task's allowed exit codes, or by signal.
    Failed(ExitReport),
    SpawnFailed(String),
    Cancelled,
    TimedOut,
    /// A task group in which every task succeeded.
    Completed,
    /// A task group that ended because the named task failed (or could not start).
    GroupFailed(String),
    /// A background task never printed its readiness text within this many seconds.
    NotReady(u32),
    /// A background task exited before becoming ready, whatever its exit code.
    ExitedEarly(ExitReport),
}

impl RunOutcome {
    pub(crate) fn is_success(&self) -> bool {
        matches!(self, Self::Succeeded(_) | Self::Completed)
    }

    pub(crate) fn summary(&self) -> String {
        match self {
            Self::Succeeded(report) => format!("Succeeded ({})", report.describe()),
            Self::Failed(report) => format!("Failed ({})", report.describe()),
            Self::SpawnFailed(message) => format!("Could not start: {message}"),
            Self::Cancelled => "Stopped".into(),
            Self::TimedOut => "Timed out and was stopped".into(),
            Self::Completed => "Completed".into(),
            Self::GroupFailed(label) => format!("Stopped: '{label}' failed"),
            Self::NotReady(seconds) => format!("Not ready within {seconds}s; stopped"),
            Self::ExitedEarly(report) => {
                format!("Exited before becoming ready ({})", report.describe())
            }
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum StopReason {
    User,
    Timeout,
    Restart,
    Close,
    Quit,
    Workspace,
    /// A sibling failed under the group's fail-fast policy.
    Group,
    /// A background task did not become ready in time.
    Readiness,
}

/// Whether a background task has printed its readiness text yet.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Readiness {
    /// Not a background task, or one without a readiness pattern.
    NotApplicable,
    Waiting {
        pattern: String,
        deadline: Instant,
    },
    Ready,
    TimedOut,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum RunState {
    Running,
    /// A stop was requested; waiting for the process to confirm it exited.
    Stopping,
    Finished(RunOutcome),
}

pub(crate) struct TaskRun {
    pub(crate) id: RunId,
    pub(crate) key: TaskKey,
    pub(crate) label: String,
    pub(crate) cwd: PathBuf,
    /// The command line shown in the tab tooltip (a snapshot, never re-resolved).
    pub(crate) command_line: String,
    pub(crate) workspace: Option<PathBuf>,
    /// A task group's own tab: no process, only the group's progress log.
    pub(crate) summary: bool,
    /// The task group this run belongs to (its parent summary or a child).
    pub(crate) invocation: Option<super::task_graph::InvocationId>,
    pub(crate) started: Instant,
    pub(crate) started_at: String,
    pub(crate) ended: Option<Instant>,
    pub(crate) state: RunState,
    pub(crate) log: RunLog,
    pub(crate) readiness: Readiness,
    matcher: Option<lumen_task_core::Matcher>,
    /// Problems found in this run's output (see the Problems panel).
    pub(crate) problems: Vec<lumen_task_core::Problem>,
    /// How many matched beyond `MAX_PROBLEMS_PER_RUN`.
    pub(crate) problems_dropped: usize,
    /// What `cargo test` reported in this run's output; empty for anything else.
    pub(crate) tests: lumen_task_core::TestReport,
    /// A terminal run's plain-text shadow, scanned line by line.
    ready_scan: Option<RunLog>,
    /// Pseudo-terminal runs render through an emulator instead of the text log.
    terminal: Option<lumen_terminal_core::Terminal>,
    /// The emulator's screen as of the last output, rebuilt only when it changed.
    pub(crate) screen: Option<std::sync::Arc<lumen_terminal_core::Screen>>,
    screen_dirty: bool,
    /// Rows and columns the PTY and emulator currently have.
    pub(crate) pty_size: (u16, u16),
    resolved: ResolvedTask,
    process: Option<Box<dyn TaskProcess>>,
    exit: Option<ExitReport>,
    exited_at: Option<Instant>,
    closed_streams: u8,
    stop: Option<StopReason>,
    stop_requested_at: Option<Instant>,
    forced: bool,
    pub(super) restart_after: bool,
}

impl TaskRun {
    pub(crate) fn is_active(&self) -> bool {
        !matches!(self.state, RunState::Finished(_))
    }

    pub(super) fn new_summary(
        key: TaskKey,
        label: String,
        order: String,
        workspace: Option<PathBuf>,
        invocation: super::task_graph::InvocationId,
        now: Instant,
        log: RunLog,
    ) -> Self {
        Self {
            id: RunId(0),
            key,
            label,
            cwd: workspace.clone().unwrap_or_default(),
            command_line: order,
            workspace,
            summary: true,
            invocation: Some(invocation),
            started: now,
            started_at: chrono::Local::now().format("%H:%M:%S").to_string(),
            ended: None,
            state: RunState::Running,
            log,
            matcher: None,
            problems: Vec::new(),
            problems_dropped: 0,
            tests: Default::default(),
            readiness: Readiness::NotApplicable,
            ready_scan: None,
            terminal: None,
            screen: None,
            screen_dirty: false,
            pty_size: (0, 0),
            resolved: ResolvedTask {
                label: String::new(),
                program: lumen_task_core::Program::Shell {
                    command: String::new(),
                },
                cwd: PathBuf::new(),
                env: Default::default(),
                unset_env: Vec::new(),
                transport: lumen_task_core::Transport::Pipe,
                exit_codes: vec![0],
                timeout_seconds: None,
                is_background: false,
                ready_pattern: None,
                ready_timeout_seconds: None,
                secrets: Vec::new(),
                problem_matcher: None,
            },
            process: None,
            exit: None,
            exited_at: None,
            closed_streams: 0,
            stop: None,
            stop_requested_at: None,
            forced: false,
            restart_after: false,
        }
    }

    /// It ended badly by itself: not while it runs, and not when it was stopped.
    pub(crate) fn failed(&self) -> bool {
        self.outcome()
            .is_some_and(|outcome| !outcome.is_success() && *outcome != RunOutcome::Cancelled)
    }

    pub(crate) fn outcome(&self) -> Option<&RunOutcome> {
        match &self.state {
            RunState::Finished(outcome) => Some(outcome),
            _ => None,
        }
    }

    pub(crate) fn is_pty(&self) -> bool {
        self.terminal.is_some()
    }

    /// What the running program asked of the keyboard.
    pub(super) fn input_mode(&self) -> lumen_terminal_core::InputMode {
        self.terminal
            .as_ref()
            .map(lumen_terminal_core::Terminal::input_mode)
            .unwrap_or_default()
    }

    /// Whether keyboard input can reach this run right now.
    pub(crate) fn accepts_input(&self) -> bool {
        self.is_pty() && matches!(self.state, RunState::Running)
    }

    pub(crate) fn has_output(&self) -> bool {
        match &self.terminal {
            Some(_) => self
                .screen
                .as_ref()
                .is_some_and(|screen| (0..screen.rows).any(|row| !screen.line(row).is_empty())),
            None => !self.log.is_empty(),
        }
    }

    /// Retained output as text, for Copy.
    pub(crate) fn output_text(&self) -> String {
        match &self.terminal {
            Some(terminal) => terminal.text(),
            None => self.log.text(),
        }
    }

    pub(crate) fn elapsed(&self, now: Instant) -> Duration {
        self.ended
            .unwrap_or(now)
            .saturating_duration_since(self.started)
    }
}

#[derive(Default)]
pub(crate) struct TaskRuns {
    pub(super) runs: Vec<TaskRun>,
    next_id: u64,
    pub(super) invocations: Vec<super::task_graph::Invocation>,
    pub(super) next_invocation: u64,
    /// The run whose tab is shown in the bottom panel.
    pub(crate) selected: Option<RunId>,
    /// Whether the task output panel is showing.
    pub(crate) panel_open: bool,
    /// Whether the Tests panel is showing.
    pub(crate) tests_open: bool,
    /// Focus the interactive terminal on the next frame (set when a run is shown).
    pub(crate) focus_canvas: bool,
    /// The task most recently started, for Rerun Last Task.
    pub(crate) last: Option<TaskKey>,
    /// Recently started tasks, newest first, for the palette (kept in memory only).
    pub(crate) recent: Vec<TaskKey>,
    /// Runs to remove from the panel as soon as they finish (Stop and Close).
    pub(crate) close_when_finished: Vec<RunId>,
}

impl TaskRuns {
    pub(crate) fn runs(&self) -> &[TaskRun] {
        &self.runs
    }

    pub(crate) fn get(&self, id: RunId) -> Option<&TaskRun> {
        self.runs.iter().find(|run| run.id == id)
    }

    pub(super) fn get_mut(&mut self, id: RunId) -> Option<&mut TaskRun> {
        self.runs.iter_mut().find(|run| run.id == id)
    }

    pub(crate) fn selected_run(&self) -> Option<&TaskRun> {
        self.get(self.selected?)
    }

    /// The newest run that reported tests; the Tests panel shows this one.
    pub(crate) fn tests_run(&self) -> Option<&TaskRun> {
        self.runs.iter().rev().find(|run| !run.tests.is_empty())
    }

    /// The newest run of a task, going or finished.
    pub(crate) fn latest_for(&self, key: &TaskKey) -> Option<&TaskRun> {
        self.runs.iter().rev().find(|run| run.key == *key)
    }

    pub(crate) fn active_count(&self) -> usize {
        self.runs.iter().filter(|run| run.is_active()).count()
    }

    /// Running processes: what the concurrency limit counts (a group's summary
    /// tab has no process).
    pub(crate) fn active_process_count(&self) -> usize {
        self.runs
            .iter()
            .filter(|run| run.is_active() && !run.summary)
            .count()
    }

    /// The label of the group a child run belongs to, if its summary tab exists.
    pub(crate) fn parent_label(&self, id: RunId) -> Option<String> {
        let run = self.get(id)?;
        if run.summary {
            return None;
        }
        let group = run.invocation?;
        self.runs
            .iter()
            .find(|candidate| candidate.summary && candidate.invocation == Some(group))
            .map(|parent| parent.label.clone())
    }

    /// Remember a task as the most recent one.
    pub(crate) fn note_started(&mut self, key: &TaskKey) {
        self.last = Some(key.clone());
        self.recent.retain(|other| other != key);
        self.recent.insert(0, key.clone());
        self.recent.truncate(10);
    }

    /// Whether a run belongs to a group that is still going (its tab must stay).
    pub(super) fn in_live_group(&self, id: RunId) -> bool {
        self.get(id)
            .and_then(|run| run.invocation)
            .is_some_and(|group| self.invocations.iter().any(|inv| inv.id == group))
    }

    pub(crate) fn active_for(&self, key: &TaskKey) -> Option<&TaskRun> {
        self.runs
            .iter()
            .find(|run| run.is_active() && run.key == *key)
    }

    /// Tab title: the label, with `· #n` when several runs share a label.
    pub(crate) fn title(&self, id: RunId) -> String {
        let Some(run) = self.get(id) else {
            return String::new();
        };
        let same: Vec<_> = self.runs.iter().filter(|r| r.label == run.label).collect();
        if same.len() < 2 {
            return run.label.clone();
        }
        let position = same.iter().position(|r| r.id == id).unwrap_or(0) + 1;
        format!("{} · #{position}", run.label)
    }

    pub(super) fn insert(&mut self, mut run: TaskRun) -> RunId {
        self.next_id += 1;
        run.id = RunId(self.next_id);
        let id = run.id;
        self.runs.push(run);
        id
    }

    /// Remove a finished run; active runs must be stopped first.
    pub(crate) fn remove_finished(&mut self, id: RunId) -> bool {
        let Some(position) = self.runs.iter().position(|run| run.id == id) else {
            return false;
        };
        if self.runs[position].is_active() {
            return false;
        }
        self.runs.remove(position);
        if self.selected == Some(id) {
            self.selected = self.runs.last().map(|run| run.id);
        }
        true
    }

    /// Drop the oldest finished runs beyond the count and global text budgets.
    fn enforce_retention(&mut self) {
        loop {
            let finished = self.runs.iter().filter(|run| !run.is_active()).count();
            let bytes: usize = self.runs.iter().map(|run| run.log.retained_bytes()).sum();
            if finished <= MAX_FINISHED_RUNS && bytes <= GLOBAL_LOG_BYTES {
                return;
            }
            let Some(oldest) = self.runs.iter().find(|run| !run.is_active()).map(|r| r.id) else {
                return;
            };
            self.remove_finished(oldest);
        }
    }
}

/// A command line for display: program and arguments, or the shell command.
pub(super) fn command_line(task: &ResolvedTask) -> String {
    let line = match &task.program {
        lumen_task_core::Program::Process { program, args } => std::iter::once(program.as_str())
            .chain(args.iter().map(String::as_str))
            .collect::<Vec<_>>()
            .join(" "),
        lumen_task_core::Program::Shell { command } => command.clone(),
    };
    // Secret input values never appear in a preview, tooltip or log.
    task.redact(&line)
}

impl LumenApp {
    /// Resolve and start a task (and everything it depends on) by key, or stage the
    /// review/save prompt first. Nothing launches until the whole graph validated
    /// and resolved.
    pub(crate) fn run_task(&mut self, key: TaskKey, ctx: &egui::Context) {
        self.run_task_with(key, InputMap::new(), ctx);
    }

    /// `run_task` with the input values already collected. Inputs still needed are
    /// asked for first; cancelling that prompt starts nothing.
    pub(crate) fn run_task_with(&mut self, key: TaskKey, inputs: InputMap, ctx: &egui::Context) {
        let plan = match self.plan_for_run(&key, &inputs) {
            Ok(super::task_graph::PlanResult::Ready(plan)) => plan,
            Ok(super::task_graph::PlanResult::NeedsInputs(prompts)) => {
                self.view.task_inputs = Some(PendingInputs {
                    key,
                    prompts,
                    collected: inputs,
                });
                return;
            }
            Err(message) => {
                self.view.status = message;
                return;
            }
        };
        if plan.root_single
            && let Some(active) = self.view.task_runs.active_for(&key)
        {
            let id = active.id;
            self.show_task_run(id);
            self.view.status = format!(
                "'{}' is already running; use Restart to run it again",
                plan.label
            );
            return;
        }
        // Different invocations never silently share a process: a single-instance
        // task that is already running blocks a group that needs it.
        if let Some(node) = plan.nodes.iter().find(|node| {
            node.key != key
                && node.single
                && node.resolved.is_some()
                && self.view.task_runs.active_for(&node.key).is_some()
        }) {
            self.view.status = format!(
                "Cannot run '{}': '{}' is already running",
                plan.label, node.label
            );
            return;
        }
        if self.view.task_runs.active_process_count() >= MAX_ACTIVE_RUNS {
            self.view.status =
                format!("Too many tasks are running ({MAX_ACTIVE_RUNS}); stop one first");
            return;
        }
        let review: Vec<ReviewItem> =
            plan.nodes
                .iter()
                .filter_map(|node| {
                    let resolved = node.resolved.as_ref()?;
                    let untrusted =
                        node.key.scope == lumen_task_core::Scope::Workspace
                            && self.editor.workspace.as_deref().is_some_and(|root| {
                                !self.task_trust.is_trusted(root, &node.digest)
                            });
                    untrusted.then(|| ReviewItem {
                        label: node.label.clone(),
                        command_line: command_line(resolved),
                        cwd: resolved.cwd.display().to_string(),
                        env_names: resolved.env.keys().cloned().collect(),
                        digest: node.digest.clone(),
                    })
                })
                .collect();
        let save = plan.save_policy();
        let dirty = if save == SavePolicy::None {
            Vec::new()
        } else {
            self.dirty_saved_documents()
        };
        if !review.is_empty() || (save == SavePolicy::Prompt && !dirty.is_empty()) {
            self.view.task_pending = Some(PendingTaskRun {
                plan,
                review,
                dirty_files: dirty,
            });
            return;
        }
        if save == SavePolicy::Save && !self.save_dirty_documents().is_empty() {
            self.view.status = "Not run: some files could not be saved".into();
            return;
        }
        self.start_plan(plan, ctx);
    }

    pub(super) fn resolve_for_run(
        &self,
        key: &TaskKey,
        def: &TaskDef,
        inputs: &InputMap,
    ) -> Result<ResolvedTask, String> {
        let active_file = self
            .editor
            .active()
            .and_then(|document| document.path.clone());
        let user_base = self
            .task_user_path
            .as_deref()
            .and_then(std::path::Path::parent)
            .map(std::path::Path::to_path_buf);
        let env = |name: &str| std::env::var(name).ok();
        let ctx = lumen_task_core::ResolveContext {
            workspace: self.editor.workspace.as_deref(),
            active_file: active_file.as_deref(),
            user_base: user_base.as_deref(),
            platform: lumen_task_core::Platform::current(),
            env: &env,
            inputs: &|id: &str| inputs.get(&(key.scope, id.to_string())).cloned(),
        };
        lumen_task_core::resolve(def, key.scope, &ctx).map_err(|error| error.to_string())
    }

    /// Dirty documents that have a path on disk (untitled buffers are never saved
    /// implicitly: a task cannot see them and no path is invented).
    pub(crate) fn dirty_saved_documents(&self) -> Vec<String> {
        self.editor
            .files
            .iter()
            .filter(|document| document.dirty && document.path.is_some())
            .map(|document| document.name.clone())
            .collect()
    }

    /// Save every dirty file that has a path; returns the names that stayed dirty.
    pub(crate) fn save_dirty_documents(&mut self) -> Vec<String> {
        let active = self.editor.active_index();
        for index in 0..self.editor.files.len() {
            if self.editor.files[index].dirty && self.editor.files[index].path.is_some() {
                self.editor.set_active_index(Some(index));
                self.save_active();
            }
        }
        self.editor.set_active_index(active);
        self.dirty_saved_documents()
    }

    /// Answer the review/save prompt. `save_first` writes dirty files before the run.
    pub(crate) fn confirm_pending_task(&mut self, save_first: bool, ctx: &egui::Context) {
        let Some(pending) = self.view.task_pending.take() else {
            return;
        };
        if save_first && !self.save_dirty_documents().is_empty() {
            self.view.status = "Not run: some files could not be saved".into();
            return;
        }
        if let Some(root) = self.editor.workspace.clone() {
            for item in &pending.review {
                if let Err(message) = self.task_trust.trust(&root, &item.digest) {
                    // Not being able to remember the review must not block this run.
                    self.view.status = format!("Could not remember the review: {message}");
                }
            }
        }
        self.start_plan(pending.plan, ctx);
    }

    /// Take the answers and continue the run; an incomplete prompt does nothing.
    pub(crate) fn submit_task_inputs(&mut self, ctx: &egui::Context) {
        if !self
            .view
            .task_inputs
            .as_ref()
            .is_some_and(PendingInputs::complete)
        {
            return;
        }
        let Some(pending) = self.view.task_inputs.take() else {
            return;
        };
        let mut values = pending.collected;
        for prompt in pending.prompts {
            values.insert(
                (prompt.scope, prompt.id),
                InputValue {
                    secret: prompt.kind == lumen_task_core::InputKind::Secret,
                    value: prompt.value,
                },
            );
        }
        self.run_task_with(pending.key, values, ctx);
    }

    /// Cancelling starts nothing; typed values are dropped.
    pub(crate) fn cancel_task_inputs(&mut self) {
        self.view.task_inputs = None;
    }

    pub(crate) fn cancel_pending_task(&mut self) {
        self.view.task_pending = None;
    }

    /// Launch a resolved task. A spawn failure is a visible, finished run, not a
    /// silent status line.
    pub(crate) fn start_run(
        &mut self,
        key: TaskKey,
        resolved: ResolvedTask,
        ctx: &egui::Context,
        reveal: bool,
        invocation: Option<super::task_graph::InvocationId>,
    ) -> RunId {
        // Dedicated output reuse: a rerun replaces that task's completed tab.
        let finished: Vec<RunId> = self
            .view
            .task_runs
            .runs
            .iter()
            .filter(|run| !run.is_active() && run.key == key)
            .map(|run| run.id)
            .collect();
        let finished: Vec<RunId> = finished
            .into_iter()
            .filter(|id| !self.view.task_runs.in_live_group(*id))
            .collect();
        let reuse = self.last_reuse(&key);
        if reuse == lumen_task_core::OutputReuse::Dedicated {
            for id in finished {
                self.view.task_runs.remove_finished(id);
            }
        }
        let repaint = ctx.clone();
        let wake: crate::services::language_server::ServerWake =
            std::sync::Arc::new(move || repaint.request_repaint());
        let path = self.task_search_path();
        let launched =
            self.task_launcher
                .launch(&resolved, &self.task_shell, path.as_deref(), wake);
        let now = Instant::now();
        let mut run = TaskRun {
            id: RunId(0),
            key: key.clone(),
            label: resolved.label.clone(),
            cwd: resolved.cwd.clone(),
            command_line: command_line(&resolved),
            workspace: self.editor.workspace.clone(),
            summary: false,
            invocation,
            started: now,
            started_at: chrono::Local::now().format("%H:%M:%S").to_string(),
            ended: None,
            state: RunState::Running,
            log: RunLog::new(RUN_LOG_BYTES),
            matcher: None,
            problems: Vec::new(),
            problems_dropped: 0,
            tests: Default::default(),
            readiness: match &resolved.ready_pattern {
                Some(pattern) => Readiness::Waiting {
                    pattern: pattern.clone(),
                    deadline: now
                        + Duration::from_secs(u64::from(
                            resolved.ready_timeout_seconds.unwrap_or(60),
                        )),
                },
                None => Readiness::NotApplicable,
            },
            ready_scan: None,
            terminal: None,
            screen: None,
            screen_dirty: false,
            pty_size: (
                crate::services::task_process::PTY_ROWS,
                crate::services::task_process::PTY_COLUMNS,
            ),
            resolved,
            process: None,
            exit: None,
            exited_at: None,
            closed_streams: 0,
            stop: None,
            stop_requested_at: None,
            forced: false,
            restart_after: false,
        };
        if let Some(spec) = &run.resolved.problem_matcher {
            match lumen_task_core::Matcher::new(spec) {
                Ok(matcher) => run.matcher = Some(matcher),
                Err(message) => run.log.push(
                    crate::model::task_output::Stream::Stderr,
                    format!("Problem matcher disabled: {message}\n").as_bytes(),
                ),
            }
        }
        match launched {
            Ok(process) => {
                if process.is_pty() {
                    run.ready_scan = Some(RunLog::new(64 * 1024));
                }
                if process.is_pty() {
                    run.terminal = Some(lumen_terminal_core::Terminal::with_history(
                        usize::from(run.pty_size.0),
                        usize::from(run.pty_size.1),
                        PTY_HISTORY_LINES,
                    ));
                }
                run.process = Some(process);
                self.view.status = format!("Running '{}'", run.label);
            }
            Err(message) => {
                run.ended = Some(now);
                run.state = RunState::Finished(RunOutcome::SpawnFailed(message.clone()));
                run.log.push(
                    crate::model::task_output::Stream::Stderr,
                    format!("{message}\n").as_bytes(),
                );
                run.log.finish();
                self.view.status = message;
            }
        }
        let id = self.view.task_runs.insert(run);
        if invocation.is_none() {
            self.view.task_runs.note_started(&key);
        }
        if reveal {
            self.reveal_task_run(id, &key);
        }
        self.view.task_runs.enforce_retention();
        id
    }

    /// Output reuse policy of the task's current definition (default: dedicated).
    fn last_reuse(&self, key: &TaskKey) -> lumen_task_core::OutputReuse {
        self.view
            .tasks
            .get(key)
            .map(TaskDef::effective_reuse)
            .unwrap_or(lumen_task_core::OutputReuse::Dedicated)
    }

    fn reveal_task_run(&mut self, id: RunId, key: &TaskKey) {
        let reveal = self
            .view
            .tasks
            .get(key)
            .map(TaskDef::effective_reveal)
            .unwrap_or(lumen_task_core::Reveal::Always);
        self.view.task_runs.selected = Some(id);
        if reveal == lumen_task_core::Reveal::Always {
            self.show_task_run(id);
        }
    }

    /// The PATH tasks see: login-shell directories first on platforms where a GUI
    /// app does not inherit them.
    fn task_search_path(&self) -> Option<std::ffi::OsString> {
        if !self.task_login_path {
            return None;
        }
        Some(crate::services::login_path::merge_path(
            crate::services::login_path::cached_login_path().map(|path| path.as_os_str()),
            std::env::var_os("PATH").as_deref(),
        ))
    }

    /// Make a run's tab the visible bottom panel.
    pub(crate) fn show_task_run(&mut self, id: RunId) {
        if self.view.task_runs.get(id).is_none() {
            return;
        }
        self.view.task_runs.selected = Some(id);
        self.view.close_bottom_views();
        self.view.task_runs.panel_open = true;
        // An interactive run takes the keyboard, like opening the Terminal does.
        self.view.task_runs.focus_canvas = self
            .view
            .task_runs
            .get(id)
            .is_some_and(TaskRun::accepts_input);
    }

    /// Send keyboard input to an interactive run; anything else is refused.
    pub(crate) fn send_task_input(&mut self, id: RunId, bytes: &[u8]) {
        let Some(run) = self.view.task_runs.get_mut(id) else {
            return;
        };
        if !run.accepts_input() {
            return;
        }
        let result = run
            .process
            .as_mut()
            .map_or(Err("The task is not running".into()), |p| p.write(bytes));
        if let Err(message) = result {
            self.view.status = message;
        }
    }

    /// Match the PTY and its emulator to the panel's measured size.
    pub(crate) fn resize_task_terminal(&mut self, id: RunId, rows: u16, columns: u16) {
        let (rows, columns) = (rows.max(1), columns.max(1));
        let Some(run) = self.view.task_runs.get_mut(id) else {
            return;
        };
        if !run.is_pty() || run.pty_size == (rows, columns) {
            return;
        }
        run.pty_size = (rows, columns);
        if let Some(terminal) = &mut run.terminal {
            terminal.resize(usize::from(rows), usize::from(columns));
            run.screen_dirty = true;
        }
        if run.is_active()
            && let Some(process) = run.process.as_mut()
            && let Err(message) = process.resize(rows, columns)
        {
            self.view.status = message;
        }
        // Rebuild now: the next frame draws at the new size.
        refresh_screen(run);
    }

    pub(crate) fn stop_task_run(&mut self, id: RunId, reason: StopReason) {
        let Some(run) = self.view.task_runs.get_mut(id) else {
            return;
        };
        if reason == StopReason::Quit {
            // Quitting wins over a pending restart.
            run.restart_after = false;
        }
        if !run.is_active() || run.stop.is_some() {
            return;
        }
        if run.summary {
            // A group has no process: winding it down stops its children.
            run.stop.get_or_insert(reason);
            self.stop_invocation(id, reason);
            return;
        }
        run.stop.get_or_insert(reason);
        run.state = RunState::Stopping;
        run.stop_requested_at = Some(Instant::now());
        let delivered = run
            .process
            .as_mut()
            .is_some_and(|process| process.request_stop());
        if !delivered && run.exit.is_none() {
            // The polite request could not be delivered; the grace timer still
            // escalates to a forced stop, and we say so rather than imply success.
            self.view.status = format!(
                "Could not ask '{}' to stop politely; it will be killed shortly",
                self.view
                    .task_runs
                    .get(id)
                    .map(|r| r.label.clone())
                    .unwrap_or_default()
            );
        }
    }

    /// Stop, wait for confirmed termination, then run the task again.
    pub(crate) fn restart_task_run(&mut self, id: RunId, ctx: &egui::Context) {
        // Restarting a task that belongs to a running group restarts the group.
        let id = self
            .view
            .task_runs
            .get(id)
            .filter(|run| !run.summary)
            .and_then(|run| run.invocation)
            .and_then(|group| {
                self.view
                    .task_runs
                    .invocations
                    .iter()
                    .find(|inv| inv.id == group)
                    .map(|inv| inv.parent)
            })
            .unwrap_or(id);
        let Some(run) = self.view.task_runs.get_mut(id) else {
            return;
        };
        if run.is_active() {
            run.restart_after = true;
            self.stop_task_run(id, StopReason::Restart);
        } else {
            let key = run.key.clone();
            self.run_task(key, ctx);
        }
    }

    /// Remove a finished run, or ask before stopping an active one.
    pub(crate) fn close_task_run(&mut self, id: RunId) {
        let Some(run) = self.view.task_runs.get(id) else {
            return;
        };
        if run.is_active() {
            self.view.task_run_close_prompt = Some(id);
        } else {
            self.view.task_runs.remove_finished(id);
        }
    }

    pub(crate) fn clear_task_output(&mut self, id: RunId) {
        if let Some(run) = self.view.task_runs.get_mut(id) {
            run.log.clear();
            if let Some(terminal) = &mut run.terminal {
                terminal.clear();
                run.screen_dirty = true;
                refresh_screen(run);
            }
        }
    }

    /// Stop everything for application exit; completion is polled.
    pub(crate) fn stop_all_task_runs(&mut self, reason: StopReason) {
        let ids: Vec<RunId> = self
            .view
            .task_runs
            .runs
            .iter()
            .filter(|run| run.is_active())
            .map(|run| run.id)
            .collect();
        for id in ids {
            self.stop_task_run(id, reason);
        }
    }

    /// Workspace-scope runs started under the current folder that are still going.
    pub(crate) fn workspace_runs_active(&self) -> Vec<RunId> {
        self.view
            .task_runs
            .runs
            .iter()
            .filter(|run| {
                run.is_active()
                    && run.key.scope == lumen_task_core::Scope::Workspace
                    && run.workspace == self.editor.workspace
            })
            .map(|run| run.id)
            .collect()
    }

    /// Ask before a folder change strands running workspace tasks. Returns true
    /// when the change must wait for the user's answer.
    pub(crate) fn guard_workspace_change(&mut self, target: Option<PathBuf>) -> bool {
        if self
            .view
            .task_workspace_switch
            .as_ref()
            .is_some_and(|p| p.stopping)
        {
            return false;
        }
        if target == self.editor.workspace || self.workspace_runs_active().is_empty() {
            return false;
        }
        self.view.task_workspace_switch = Some(PendingWorkspaceSwitch {
            target,
            stopping: false,
        });
        true
    }

    pub(crate) fn confirm_workspace_switch(&mut self) {
        let Some(pending) = &mut self.view.task_workspace_switch else {
            return;
        };
        pending.stopping = true;
        for id in self.workspace_runs_active() {
            self.stop_task_run(id, StopReason::Workspace);
        }
    }

    pub(crate) fn cancel_workspace_switch(&mut self) {
        self.view.task_workspace_switch = None;
    }

    /// Ask before quitting with tasks running. True when quit must wait.
    pub(crate) fn guard_quit_for_tasks(&mut self) -> bool {
        if self.view.task_runs.active_count() == 0 {
            return false;
        }
        if self.view.task_quit.is_none() {
            self.view.task_quit = Some(PendingTaskQuit { deadline: None });
        }
        true
    }

    pub(crate) fn confirm_task_quit(&mut self, now: Instant) {
        let Some(pending) = &mut self.view.task_quit else {
            return;
        };
        pending.deadline = Some(now + STOP_GRACE + Duration::from_secs(3));
        self.stop_all_task_runs(StopReason::Quit);
    }

    pub(crate) fn cancel_task_quit(&mut self) {
        self.view.task_quit = None;
    }

    /// Finish transitions that were waiting for runs to stop.
    fn advance_task_transitions(&mut self, now: Instant, ctx: &egui::Context) {
        if let Some(pending) = &self.view.task_workspace_switch
            && pending.stopping
            && self.workspace_runs_active().is_empty()
        {
            let target = pending.target.clone();
            match target {
                Some(folder) => self.open_folder_path(folder),
                None => self.close_folder(),
            }
            self.view.task_workspace_switch = None;
        }
        if let Some(pending) = &self.view.task_quit
            && let Some(deadline) = pending.deadline
            && (self.view.task_runs.active_count() == 0 || now >= deadline)
        {
            // Past the deadline, whatever is left is dropped (which kills its tree).
            self.view.task_quit = None;
            self.view.task_runs.runs.retain(|run| !run.is_active());
            self.request_quit(ctx);
        }
    }

    /// Per-frame: drain output within the budget, notice exits, escalate stops,
    /// enforce timeouts and publish final results. Cheap when nothing is running.
    pub(crate) fn poll_task_runs(&mut self, ctx: &egui::Context) {
        self.poll_task_runs_at(Instant::now(), ctx);
    }

    pub(crate) fn poll_task_runs_at(&mut self, now: Instant, ctx: &egui::Context) {
        let active = self.view.task_runs.active_count();
        if active == 0 {
            self.advance_task_transitions(now, ctx);
            return;
        }
        ctx.request_repaint_after(Duration::from_millis(100));
        let budget = FRAME_BYTES / self.view.task_runs.active_process_count().max(1);
        let mut finished = Vec::new();
        let mut restarts = Vec::new();
        for run in self
            .view
            .task_runs
            .runs
            .iter_mut()
            .filter(|r| r.is_active())
        {
            if poll_run(run, now, budget) {
                finished.push(run.id);
            }
            if !run.is_active()
                && run.restart_after
                && run.outcome() == Some(&RunOutcome::Cancelled)
            {
                restarts.push(run.key.clone());
            }
        }
        for id in finished {
            self.report_finished_run(id);
        }
        self.advance_invocations(now, ctx);
        for key in restarts {
            self.run_task(key, ctx);
        }
        let done: Vec<RunId> = self
            .view
            .task_runs
            .close_when_finished
            .iter()
            .copied()
            .filter(|id| {
                self.view
                    .task_runs
                    .get(*id)
                    .is_none_or(|run| !run.is_active())
            })
            .collect();
        for id in done {
            self.view
                .task_runs
                .close_when_finished
                .retain(|other| *other != id);
            self.view.task_runs.remove_finished(id);
        }
        self.view.task_runs.enforce_retention();
        self.advance_task_transitions(now, ctx);
    }

    /// Say how a run ended. A failure pops up with a way to its output; a run
    /// that is part of a group leaves that to the group.
    pub(super) fn report_finished_run(&mut self, id: RunId) {
        let Some(run) = self.view.task_runs.get(id) else {
            return;
        };
        let Some(outcome) = run.outcome() else {
            return;
        };
        let mut detail = outcome.summary();
        let found = run.problems.len() + run.problems_dropped;
        if found > 0 {
            let noun = if found == 1 { "problem" } else { "problems" };
            detail.push_str(&format!(", {found} {noun} found"));
        }
        let counts = run.tests.counts();
        if counts.failed > 0 {
            let total = counts.total() + run.tests.waiting();
            detail = format!("{} of {total} tests failed", counts.failed);
        }
        let failed = run.failed();
        let quiet = self.view.notices.quiet || *outcome == RunOutcome::Cancelled;
        let part_of_group = self.view.task_runs.parent_label(id).is_some();
        if part_of_group || (quiet && !failed) {
            self.view.status = format!("'{}': {detail}", run.label);
            return;
        }
        let (severity, title) = if failed {
            (Severity::Error, format!("{} failed", run.label))
        } else {
            (Severity::Success, format!("{} finished", run.label))
        };
        let key = format!("task {:?} {}", run.key.scope, run.key.id);
        let tested = self.view.task_runs.tests_run().map(|run| run.id) == Some(id);
        let show = if tested {
            Command::ShowTests
        } else {
            Command::ShowTaskRun(id)
        };
        let mut notice = NoticeDraft::new(severity, title)
            .detail(detail)
            .action("Show", show)
            .key(key);
        if failed && self.view.can_ask_agent() {
            notice = notice.action("Ask to fix", Command::AskToFix(id));
        }
        self.announce(notice);
    }

    /// Open a problem's file at its line and column.
    pub(crate) fn open_task_problem(&mut self, path: PathBuf, line: usize, column: usize) {
        self.open_file(path.clone());
        let Some(file) = self
            .editor
            .active()
            .filter(|file| file.path.as_ref() == Some(&path))
        else {
            // open_file already reported why (missing file, unreadable, ...).
            return;
        };
        let byte = super::navigation::location_byte(&file.text, line, column);
        self.view.pending_goto = Some((file.id, byte));
        self.view.focus_editor = true;
    }

    /// Go to a failed test's location, or to the run's output when it has none.
    pub(crate) fn open_test_failure(&mut self, id: RunId, failure: usize) {
        let Some(run) = self.view.task_runs.get(id) else {
            return;
        };
        let Some(failure) = run.tests.failures().get(failure) else {
            return;
        };
        let Some(at) = &failure.location else {
            self.show_task_run(id);
            return;
        };
        let path = locate_problem_file(&at.path, &run.cwd, run.workspace.as_deref());
        let (line, column) = (at.line as usize, at.column as usize);
        self.open_task_problem(path.into(), line, column);
    }

    /// Forget the problems of finished runs and of running background tasks (a
    /// watcher never finishes). Other running tasks keep theirs.
    pub(crate) fn clear_task_problems(&mut self) {
        for run in self
            .view
            .task_runs
            .runs
            .iter_mut()
            .filter(|run| !run.is_active() || run.resolved.is_background)
        {
            run.problems.clear();
            run.problems_dropped = 0;
        }
    }

    /// Write the retained output (with its truncation notice, if any) to a file the
    /// user picks. It is only what Lumen kept, never a full raw log.
    pub(crate) fn save_task_output(&mut self, id: RunId) {
        let Some(run) = self.view.task_runs.get(id) else {
            return;
        };
        let (text, name) = (
            run.output_text(),
            format!(
                "{}-output.txt",
                run.label.replace(['/', '\\', ':', '\0'], "-")
            ),
        );
        let Some(path) = self.dialogs.save_as(&name) else {
            return; // cancelled: nothing changes
        };
        self.view.status = match self.file_system.write_text(&path, &text) {
            Ok(()) => format!("Saved task output to {}", path.display()),
            Err(error) => format!("Could not save task output: {error}"),
        };
    }

    pub(crate) fn copy_task_output(&mut self, id: RunId, ctx: &egui::Context) {
        if let Some(run) = self.view.task_runs.get(id) {
            let text = run.output_text();
            ctx.copy_text(text);
            self.view.status = "Copied task output".into();
        }
    }
}

/// Make a printed path absolute. Tools print paths relative to the task's working
/// directory, but cargo prints them relative to the workspace root, so when the
/// first guess does not exist the workspace root is tried.
fn locate_problem_file(
    printed: &str,
    cwd: &std::path::Path,
    workspace: Option<&std::path::Path>,
) -> String {
    let path = std::path::Path::new(printed);
    if path.is_absolute() {
        return printed.to_string();
    }
    let from_cwd = cwd.join(path);
    match workspace.map(|root| root.join(path)) {
        Some(from_root) if !from_cwd.exists() && from_root.exists() => {
            from_root.display().to_string()
        }
        _ => from_cwd.display().to_string(),
    }
}

fn feed(run: &mut TaskRun, stream: crate::model::task_output::Stream, bytes: &[u8]) {
    let lines = match &mut run.terminal {
        Some(terminal) => {
            terminal.feed(bytes);
            run.screen_dirty = true;
            match &mut run.ready_scan {
                Some(scan) => scan.push_lines(stream, bytes),
                None => Vec::new(),
            }
        }
        None => run.log.push_lines(stream, bytes),
    };
    for line in &lines {
        run.tests.feed_line(line);
    }
    if let Some(matcher) = &mut run.matcher {
        for line in lines {
            if let Some(mut problem) = matcher.feed_line(&line) {
                problem.path =
                    locate_problem_file(&problem.path, &run.cwd, run.workspace.as_deref());
                if run.problems.len() >= MAX_PROBLEMS_PER_RUN {
                    if !run.resolved.is_background {
                        run.problems_dropped += 1;
                        continue;
                    }
                    // A watcher keeps running: keep the newest, forget the oldest.
                    run.problems.remove(0);
                    run.problems_dropped += 1;
                }
                run.problems.push(problem);
            }
        }
    }
}

/// Rebuild the cached screen if output arrived since the last build.
fn refresh_screen(run: &mut TaskRun) {
    if run.screen_dirty
        && let Some(terminal) = &run.terminal
    {
        run.screen = Some(std::sync::Arc::new(terminal.screen()));
        run.screen_dirty = false;
    }
}

/// Advance one run; returns whether it just finished.
fn poll_run(run: &mut TaskRun, now: Instant, budget: usize) -> bool {
    // The process is detached from the run while it is polled so output can be
    // fed into the run's log or emulator without aliasing the borrow.
    let Some(mut process) = run.process.take() else {
        return false;
    };
    let finished = poll_run_with(run, process.as_mut(), now, budget);
    if run.is_active() {
        run.process = Some(process);
    }
    finished
}

fn poll_run_with(
    run: &mut TaskRun,
    process: &mut dyn TaskProcess,
    now: Instant,
    budget: usize,
) -> bool {
    for event in process.drain(budget) {
        match event {
            TaskEvent::Output(stream, bytes) => feed(run, stream, &bytes),
            TaskEvent::Closed(_) => run.closed_streams += 1,
        }
    }
    refresh_screen(run);
    if run.exit.is_none() {
        match process.try_exit() {
            Ok(Some(report)) => {
                run.exit = Some(report);
                run.exited_at = Some(now);
            }
            Ok(None) => {}
            Err(message) => {
                run.log.push(
                    crate::model::task_output::Stream::Stderr,
                    format!("{message}\n").as_bytes(),
                );
            }
        }
    }
    if let Some(limit) = run.resolved.timeout_seconds
        && run.stop.is_none()
        && run.exit.is_none()
        && now.saturating_duration_since(run.started) >= Duration::from_secs(u64::from(limit))
    {
        run.stop = Some(StopReason::Timeout);
        run.state = RunState::Stopping;
        run.stop_requested_at = Some(now);
        process.request_stop();
    }
    if let Readiness::Waiting { pattern, deadline } = run.readiness.clone() {
        let window = (pattern.len() * 4).max(4096);
        let seen = match &run.ready_scan {
            Some(scan) => scan.tail_text(window),
            None => run.log.tail_text(window),
        };
        if seen.contains(&pattern) {
            run.readiness = Readiness::Ready;
        } else if now >= deadline && run.exit.is_none() && run.stop.is_none() {
            // A readiness wait always ends: an unready service is stopped, not left
            // half-started for dependents to wait on.
            run.readiness = Readiness::TimedOut;
            run.stop = Some(StopReason::Readiness);
            run.state = RunState::Stopping;
            run.stop_requested_at = Some(now);
            process.request_stop();
        }
    }
    if run.exit.is_none()
        && !run.forced
        && let Some(requested) = run.stop_requested_at
        && now.saturating_duration_since(requested) >= STOP_GRACE
    {
        run.forced = true;
        process.force_stop();
    }
    let Some(exited) = run.exit else {
        return false;
    };
    let drained = run.closed_streams >= 2;
    let overdue = run
        .exited_at
        .is_some_and(|at| now.saturating_duration_since(at) >= DRAIN_DEADLINE);
    if !(drained || overdue) {
        return false;
    }
    if !drained {
        // A descendant outlived the process and holds the pipes open: stop
        // waiting for output and take the leftovers down with the tree.
        process.force_stop();
    }
    // Everything already queued is delivered before the final summary.
    loop {
        let events = process.drain(usize::MAX);
        if events.is_empty() {
            break;
        }
        for event in events {
            if let TaskEvent::Output(stream, bytes) = event {
                feed(run, stream, &bytes);
            }
        }
    }
    refresh_screen(run);
    run.log.finish();
    let outcome = match run.stop {
        Some(StopReason::Timeout) => RunOutcome::TimedOut,
        Some(StopReason::Readiness) => {
            RunOutcome::NotReady(run.resolved.ready_timeout_seconds.unwrap_or(60))
        }
        Some(_) => RunOutcome::Cancelled,
        None if matches!(run.readiness, Readiness::Waiting { .. }) => {
            RunOutcome::ExitedEarly(exited)
        }
        None => match exited {
            ExitReport::Code(code) if run.resolved.exit_codes.contains(&code) => {
                RunOutcome::Succeeded(exited)
            }
            other => RunOutcome::Failed(other),
        },
    };
    run.ended = Some(now);
    run.state = RunState::Finished(outcome);
    true
}

/// A folder change waiting for the user to decide what happens to running tasks.
pub(crate) struct PendingWorkspaceSwitch {
    /// The folder to open, or `None` for Close Folder.
    pub(crate) target: Option<PathBuf>,
    /// The user chose to stop the tasks; the switch happens once they have.
    pub(crate) stopping: bool,
}

/// Quit waiting on running tasks.
pub(crate) struct PendingTaskQuit {
    /// The user chose to stop them; quit continues once they have (or at the deadline).
    pub(crate) deadline: Option<Instant>,
}

/// One value the run prompt asks for.
pub(crate) struct InputPrompt {
    pub(crate) scope: Scope,
    pub(crate) id: String,
    pub(crate) prompt: String,
    pub(crate) kind: lumen_task_core::InputKind,
    pub(crate) options: Vec<String>,
    /// What the user has typed or chosen; masked in the dialog for secrets and
    /// dropped as soon as the prompt is answered. Never written anywhere.
    pub(crate) value: String,
}

/// A run waiting for input values.
pub(crate) struct PendingInputs {
    pub(crate) key: TaskKey,
    pub(crate) prompts: Vec<InputPrompt>,
    pub(crate) collected: InputMap,
}

impl PendingInputs {
    /// Every prompt has an acceptable value (a secret or choice cannot be empty).
    pub(crate) fn complete(&self) -> bool {
        self.prompts.iter().all(|prompt| match prompt.kind {
            lumen_task_core::InputKind::Text => true,
            lumen_task_core::InputKind::Secret => !prompt.value.is_empty(),
            lumen_task_core::InputKind::Choice => prompt.options.contains(&prompt.value),
        })
    }
}

/// One command the first-run review shows.
pub(crate) struct ReviewItem {
    pub(crate) label: String,
    pub(crate) command_line: String,
    pub(crate) cwd: String,
    pub(crate) env_names: Vec<String>,
    pub(crate) digest: String,
}

/// A run waiting on the review / unsaved-files prompt.
pub(crate) struct PendingTaskRun {
    pub(crate) plan: super::task_graph::StartPlan,
    /// Workspace commands not reviewed yet (empty when nothing needs review).
    pub(crate) review: Vec<ReviewItem>,
    pub(crate) dirty_files: Vec<String>,
}

impl PendingTaskRun {
    pub(crate) fn needs_review(&self) -> bool {
        !self.review.is_empty()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        app::command::Command,
        model::{Document, task_output::Stream},
        services::task_process::fake::FakeTaskLauncher,
    };
    use lumen_task_core::Scope;
    use std::sync::Arc;

    struct Harness {
        app: LumenApp,
        fake: FakeTaskLauncher,
        ctx: egui::Context,
        root: tempfile::TempDir,
    }

    const TASKS: &str = r#"schema_version = 1

[[tasks]]
id = "build"
label = "Build"
type = "process"
command = "cargo"
args = ["build"]
save = "none"

[[tasks]]
id = "slow"
label = "Slow"
type = "shell"
command = "sleep 100"
save = "none"
timeout_seconds = 2
transport = "pipe"

[[tasks]]
id = "term"
label = "Term"
type = "shell"
command = "echo hi"
save = "none"

[[tasks]]
id = "multi"
label = "Multi"
type = "process"
command = "echo"
save = "none"
instance_policy = "parallel"
exit_codes = [0, 3]
"#;

    impl Harness {
        fn new() -> Self {
            let root = tempfile::tempdir().unwrap();
            let path = crate::services::tasks::workspace_path(root.path());
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(&path, TASKS).unwrap();
            let fake = FakeTaskLauncher::default();
            let mut app = LumenApp::default();
            app.editor.workspace = Some(root.path().to_path_buf());
            app.task_launcher = Arc::new(fake.clone());
            app.task_user_path = Some(root.path().join("home/.lumen/tasks.toml"));
            Self {
                app,
                fake,
                ctx: egui::Context::default(),
                root,
            }
        }

        fn key(id: &str) -> TaskKey {
            TaskKey::new(Scope::Workspace, id)
        }

        fn run(&mut self, id: &str) {
            self.app.execute(Command::RunTask(Self::key(id)), &self.ctx);
        }

        fn poll_at(&mut self, at: Instant) {
            self.app.poll_task_runs_at(at, &self.ctx);
        }

        fn run_at(&self, index: usize) -> &TaskRun {
            &self.app.view.task_runs.runs()[index]
        }

        fn finish(&mut self, process: usize, code: i32) {
            let state = self.fake.process(process);
            let mut state = state.lock().unwrap();
            state.exit = Some(ExitReport::Code(code));
            state.queued.push(TaskEvent::Closed(Stream::Stdout));
            state.queued.push(TaskEvent::Closed(Stream::Stderr));
        }

        fn trust_everything(&mut self) {
            // Workspace tasks are reviewed on first run; most tests are about running.
            let path = crate::services::tasks::workspace_path(self.root.path());
            let file = lumen_task_core::parse(&std::fs::read_to_string(path).unwrap()).unwrap();
            for def in &file.tasks {
                let digest = lumen_task_core::execution_digest(def);
                self.app
                    .task_trust
                    .trust(self.root.path(), &digest)
                    .unwrap();
            }
        }

        /// Replace the workspace tasks file and trust everything in it.
        fn write_tasks(&mut self, body: &str) {
            let path = crate::services::tasks::workspace_path(self.root.path());
            std::fs::write(&path, format!("schema_version = 1\n{body}")).unwrap();
            self.trust_everything();
        }

        /// Report a child process as finished (exit code, pipes closed).
        fn complete(&mut self, process: usize, code: i32) {
            self.finish(process, code);
            self.poll_at(Instant::now());
        }

        fn launched_labels(&self) -> Vec<String> {
            self.fake
                .launched
                .lock()
                .unwrap()
                .iter()
                .map(|t| t.label.clone())
                .collect()
        }

        fn summary(&self) -> &TaskRun {
            self.app
                .view
                .task_runs
                .runs()
                .iter()
                .find(|run| run.summary)
                .expect("a group tab")
        }
    }

    const FAILING: &[u8] =
        include_bytes!("../../crates/task-core/src/fixtures/cargo_test_failing.txt");

    #[test]
    fn asking_to_fix_writes_the_failure_below_the_draft_and_sends_nothing() {
        use lumen_agent_core::{ProviderId, testing::FakeBackend};
        let mut h = Harness::new();
        h.trust_everything();
        let backend = Box::new(FakeBackend::new(ProviderId::Codex));
        h.app.view.native_agents = Some(crate::app::agent_hub::AgentHub::new(
            vec![(ProviderId::Codex, backend)],
            crate::model::agent_registry::Registry::new(),
        ));
        h.app.view.agent_panel.restore_provider(ProviderId::Codex);
        h.run("build");
        let output = TaskEvent::Output(Stream::Stdout, FAILING.to_vec());
        h.fake.process(0).lock().unwrap().queued.push(output);
        let id = h.run_at(0).id;
        h.app.execute(Command::AskToFix(id), &h.ctx);
        assert!(!h.app.view.agents.open, "a run still going has not failed");
        h.finish(0, 101);
        h.poll_at(Instant::now());
        h.app.view.notices.deliver(0.0);
        let notice = h.app.view.notices.list().next().unwrap();
        assert_eq!(notice.actions[1].command, Command::AskToFix(id));

        h.app.execute(Command::AskToFix(id), &h.ctx);
        let chat = h.app.view.agent_panel.visible_chat().expect("a new chat");
        let draft = h.app.view.agent_panel.draft(chat).to_owned();
        assert!(draft.starts_with("3 tests failed."), "{draft}");
        assert!(
            draft.contains("tests::adds_wrong at src/lib.rs:"),
            "{draft}"
        );
        *h.app.view.agent_panel.draft_mut(chat) = "Mine first.\n".into();
        h.app.execute(Command::AskToFix(id), &h.ctx);
        let draft = h.app.view.agent_panel.draft(chat);
        assert!(
            draft.starts_with("Mine first.\n\n3 tests failed."),
            "{draft}"
        );
        let hub = h.app.view.native_agents.as_ref().unwrap();
        assert!(
            hub.live(chat).unwrap().prompts.is_empty(),
            "nothing is sent"
        );
    }

    #[test]
    fn a_failed_task_is_described_by_its_command_and_the_end_of_its_output() {
        let mut h = Harness::new();
        h.trust_everything();
        h.run("build");
        let output = TaskEvent::Output(Stream::Stderr, b"error: no such file\n".to_vec());
        h.fake.process(0).lock().unwrap().queued.push(output);
        h.finish(0, 2);
        h.poll_at(Instant::now());
        let prompt = crate::app::ask_fix::fix_prompt(h.run_at(0)).unwrap();
        assert!(prompt.contains("failed (") && prompt.contains("```\nerror: no such file\n```"));
        h.run("build");
        h.finish(1, 0);
        h.poll_at(Instant::now());
        let run = h.app.view.task_runs.runs().last().unwrap();
        assert_eq!(crate::app::ask_fix::fix_prompt(run), None);
    }

    #[test]
    fn cargo_test_output_becomes_a_report_that_opens_the_failing_line() {
        let mut h = Harness::new();
        h.trust_everything();
        std::fs::create_dir(h.root.path().join("src")).unwrap();
        std::fs::write(h.root.path().join("src/lib.rs"), "line\n".repeat(30)).unwrap();
        // "term" is a pseudo-terminal, whose text goes through an emulator.
        for (index, task) in ["build", "term"].into_iter().enumerate() {
            h.run(task);
            let output = TaskEvent::Output(Stream::Stdout, FAILING.to_vec());
            h.fake.process(index).lock().unwrap().queued.push(output);
            h.finish(index, 101);
            h.poll_at(Instant::now());
            let run = h.app.view.task_runs.tests_run().expect("a test report");
            assert_eq!((run.id, run.tests.counts().failed), (h.run_at(index).id, 3));
            h.app.view.notices.deliver(0.0);
            let notice = h.app.view.notices.list().last().unwrap();
            assert_eq!(notice.detail.as_deref(), Some("3 of 8 tests failed"));
            assert_eq!(notice.actions[0].command, Command::ShowTests);
            assert_eq!(notice.actions.len(), 1, "no agent to ask");
        }

        let run = h.app.view.task_runs.tests_run().unwrap();
        let names: Vec<_> = run
            .tests
            .failures()
            .iter()
            .map(|f| f.name.clone())
            .collect();
        let (id, at) = (run.id, |name: &str| {
            names.iter().position(|n| n == name).unwrap()
        });
        h.app.execute(
            Command::OpenTestFailure(id, at("tests::adds_wrong")),
            &h.ctx,
        );
        let file = h.app.editor.active().expect("the test's file opens");
        assert_eq!(file.name, "lib.rs");
        assert_eq!(h.app.view.pending_goto.as_ref().unwrap().1, 10 * 5 + 4);

        h.app.execute(
            Command::OpenTestFailure(id, at("tests::returns_error")),
            &h.ctx,
        );
        assert!(
            h.app.view.task_runs.panel_open,
            "without a location its output is shown"
        );
        let files = h.app.editor.files.len();
        h.app.execute(Command::OpenTestFailure(id, 99), &h.ctx);
        assert_eq!(
            h.app.editor.files.len(),
            files,
            "a stale entry does nothing"
        );
    }

    #[test]
    fn a_reviewed_task_runs_with_a_resolved_command_streams_output_and_reports_success() {
        let mut h = Harness::new();
        h.trust_everything();
        h.run("build");
        let launched = h.fake.launched.lock().unwrap().clone();
        assert_eq!(launched.len(), 1);
        assert_eq!(
            launched[0].program,
            lumen_task_core::Program::Process {
                program: "cargo".into(),
                args: vec!["build".into()]
            }
        );
        assert_eq!(launched[0].cwd, h.root.path());
        assert!(h.app.view.task_runs.panel_open && h.app.view.task_runs.selected.is_some());
        assert!(!h.app.view.terminal.open && !h.app.view.output.open);
        assert!(matches!(h.run_at(0).state, RunState::Running));

        h.fake
            .process(0)
            .lock()
            .unwrap()
            .queued
            .push(TaskEvent::Output(
                Stream::Stdout,
                b"Compiling\nDone".to_vec(),
            ));
        let now = Instant::now();
        h.poll_at(now);
        assert_eq!(h.run_at(0).log.lines().len(), 1);
        assert_eq!(h.run_at(0).log.partial()[0].text, "Done");
        assert!(
            h.run_at(0).is_active(),
            "output alone does not finish a run"
        );
        h.finish(0, 0);
        h.poll_at(now);
        let run = h.run_at(0);
        assert_eq!(
            run.outcome(),
            Some(&RunOutcome::Succeeded(ExitReport::Code(0)))
        );
        assert!(
            run.log.text().contains("Done"),
            "the unfinished last line is flushed at the end"
        );
        assert!(h.app.view.status.contains("Succeeded"));
    }

    #[test]
    fn exit_codes_are_judged_against_the_allowed_list() {
        let mut h = Harness::new();
        h.trust_everything();
        h.run("build");
        h.finish(0, 2);
        h.poll_at(Instant::now());
        assert_eq!(
            h.run_at(0).outcome(),
            Some(&RunOutcome::Failed(ExitReport::Code(2)))
        );
        h.run("multi");
        h.finish(1, 3);
        h.poll_at(Instant::now());
        assert!(
            h.app
                .view
                .task_runs
                .runs()
                .iter()
                .any(|r| r.label == "Multi" && r.outcome().is_some_and(RunOutcome::is_success))
        );
        // A signal that was not requested is a failure, not a clean stop.
        h.run("build");
        {
            let state = h.fake.process(2);
            let mut state = state.lock().unwrap();
            state.exit = Some(ExitReport::Signal(11));
            state.queued.push(TaskEvent::Closed(Stream::Stdout));
            state.queued.push(TaskEvent::Closed(Stream::Stderr));
        }
        h.poll_at(Instant::now());
        let build = h
            .app
            .view
            .task_runs
            .runs()
            .iter()
            .find(|r| r.label == "Build")
            .unwrap();
        assert_eq!(
            build.outcome(),
            Some(&RunOutcome::Failed(ExitReport::Signal(11)))
        );
    }

    #[test]
    fn a_spawn_failure_is_a_visible_finished_run_with_its_message() {
        let mut h = Harness::new();
        h.trust_everything();
        *h.fake.fail_with.lock().unwrap() = Some("'cargo' was not found on PATH".into());
        h.run("build");
        let run = h.run_at(0);
        assert!(
            matches!(run.outcome(), Some(RunOutcome::SpawnFailed(m)) if m.contains("not found"))
        );
        assert!(run.log.text().contains("not found on PATH"));
        assert!(h.app.view.task_runs.panel_open);
        assert_eq!(h.app.view.task_runs.active_count(), 0);
    }

    #[test]
    fn a_single_instance_task_reveals_its_active_run_instead_of_starting_another() {
        let mut h = Harness::new();
        h.trust_everything();
        h.run("build");
        let first = h.app.view.task_runs.selected;
        h.app.view.task_runs.panel_open = false;
        h.run("build");
        assert_eq!(h.fake.launched.lock().unwrap().len(), 1);
        assert_eq!(h.app.view.task_runs.selected, first);
        assert!(h.app.view.task_runs.panel_open, "the active run is shown");
        assert!(h.app.view.status.contains("already running"));
        // parallel tasks may overlap and get distinct tab titles
        h.run("multi");
        h.run("multi");
        assert_eq!(h.fake.launched.lock().unwrap().len(), 3);
        let ids: Vec<_> = h
            .app
            .view
            .task_runs
            .runs()
            .iter()
            .map(|r| h.app.view.task_runs.title(r.id))
            .collect();
        assert_eq!(ids, ["Build", "Multi · #1", "Multi · #2"]);
    }

    #[test]
    fn dedicated_output_replaces_the_finished_tab_and_never_an_active_one() {
        let mut h = Harness::new();
        h.trust_everything();
        h.run("build");
        h.finish(0, 0);
        h.poll_at(Instant::now());
        h.app.view.tasks.stale = false;
        h.run("build");
        assert_eq!(
            h.app.view.task_runs.runs().len(),
            1,
            "the old tab was replaced"
        );
        assert!(h.run_at(0).is_active());
    }

    #[test]
    fn stopping_waits_for_confirmed_exit_then_escalates_to_a_kill_after_the_grace() {
        let mut h = Harness::new();
        h.trust_everything();
        h.run("build");
        h.fake.process(0).lock().unwrap().ignores_stop = true;
        let start = Instant::now();
        let id = h.run_at(0).id;
        h.app.execute(Command::StopTaskRun(id), &h.ctx);
        assert_eq!(h.fake.process(0).lock().unwrap().stop_requests, 1);
        assert!(matches!(h.run_at(0).state, RunState::Stopping));
        h.poll_at(start + Duration::from_millis(500));
        assert!(
            h.run_at(0).is_active(),
            "no confirmation yet, so not stopped"
        );
        assert_eq!(h.fake.process(0).lock().unwrap().force_stops, 0);
        h.poll_at(start + STOP_GRACE + Duration::from_millis(50));
        assert_eq!(h.fake.process(0).lock().unwrap().force_stops, 1);
        // The kill is confirmed by the exit report plus closed pipes.
        {
            let state = h.fake.process(0);
            state
                .lock()
                .unwrap()
                .queued
                .push(TaskEvent::Closed(Stream::Stdout));
            state
                .lock()
                .unwrap()
                .queued
                .push(TaskEvent::Closed(Stream::Stderr));
        }
        h.poll_at(start + STOP_GRACE + Duration::from_millis(100));
        assert_eq!(h.run_at(0).outcome(), Some(&RunOutcome::Cancelled));
        // A stop request for an already finished run changes nothing.
        h.app.execute(Command::StopTaskRun(id), &h.ctx);
        assert_eq!(h.fake.process(0).lock().unwrap().stop_requests, 1);
    }

    #[test]
    fn a_cooperative_process_stops_without_being_killed() {
        let mut h = Harness::new();
        h.trust_everything();
        h.run("build");
        let id = h.run_at(0).id;
        h.app.execute(Command::StopTaskRun(id), &h.ctx);
        {
            let state = h.fake.process(0);
            state
                .lock()
                .unwrap()
                .queued
                .push(TaskEvent::Closed(Stream::Stdout));
            state
                .lock()
                .unwrap()
                .queued
                .push(TaskEvent::Closed(Stream::Stderr));
        }
        h.poll_at(Instant::now());
        assert_eq!(h.run_at(0).outcome(), Some(&RunOutcome::Cancelled));
        assert_eq!(h.fake.process(0).lock().unwrap().force_stops, 0);
    }

    #[test]
    fn restart_launches_again_only_after_the_old_process_is_confirmed_gone() {
        let mut h = Harness::new();
        h.trust_everything();
        h.run("build");
        let id = h.run_at(0).id;
        h.fake.process(0).lock().unwrap().ignores_stop = true;
        h.app.execute(Command::RestartTaskRun(id), &h.ctx);
        h.poll_at(Instant::now());
        assert_eq!(
            h.fake.launched.lock().unwrap().len(),
            1,
            "still waiting for the old one"
        );
        {
            let state = h.fake.process(0);
            let mut state = state.lock().unwrap();
            state.exit = Some(ExitReport::Signal(15));
            state.queued.push(TaskEvent::Closed(Stream::Stdout));
            state.queued.push(TaskEvent::Closed(Stream::Stderr));
        }
        h.poll_at(Instant::now());
        assert_eq!(h.fake.launched.lock().unwrap().len(), 2);
        assert_eq!(h.app.view.task_runs.runs().len(), 1);
        assert!(h.run_at(0).is_active());
        // Restarting a finished run is just running it again.
        h.finish(1, 0);
        h.poll_at(Instant::now());
        let id = h.run_at(0).id;
        h.app.execute(Command::RestartTaskRun(id), &h.ctx);
        assert_eq!(h.fake.launched.lock().unwrap().len(), 3);
    }

    #[test]
    fn a_timeout_requests_a_stop_and_is_reported_as_a_timeout() {
        let mut h = Harness::new();
        h.trust_everything();
        h.run("slow");
        let start = Instant::now();
        h.poll_at(start + Duration::from_secs(1));
        assert_eq!(h.fake.process(0).lock().unwrap().stop_requests, 0);
        h.poll_at(start + Duration::from_secs(3));
        assert_eq!(h.fake.process(0).lock().unwrap().stop_requests, 1);
        {
            let state = h.fake.process(0);
            state
                .lock()
                .unwrap()
                .queued
                .push(TaskEvent::Closed(Stream::Stdout));
            state
                .lock()
                .unwrap()
                .queued
                .push(TaskEvent::Closed(Stream::Stderr));
        }
        h.poll_at(start + Duration::from_secs(3));
        assert_eq!(h.run_at(0).outcome(), Some(&RunOutcome::TimedOut));
    }

    #[test]
    fn output_queued_at_exit_is_delivered_and_a_pipe_held_open_ends_at_the_deadline() {
        let mut h = Harness::new();
        h.trust_everything();
        h.run("build");
        let start = Instant::now();
        {
            let state = h.fake.process(0);
            let mut state = state.lock().unwrap();
            state.exit = Some(ExitReport::Code(0));
            // Only stdout closed; a descendant keeps stderr open.
            state
                .queued
                .push(TaskEvent::Output(Stream::Stdout, b"last words\n".to_vec()));
            state.queued.push(TaskEvent::Closed(Stream::Stdout));
        }
        h.poll_at(start);
        assert!(h.run_at(0).is_active(), "waiting for the other pipe");
        assert!(h.run_at(0).log.text().contains("last words"));
        h.poll_at(start + DRAIN_DEADLINE + Duration::from_millis(10));
        assert_eq!(
            h.run_at(0).outcome(),
            Some(&RunOutcome::Succeeded(ExitReport::Code(0)))
        );
        assert_eq!(
            h.fake.process(0).lock().unwrap().force_stops,
            1,
            "leftover descendants are taken down"
        );
    }

    #[test]
    fn output_is_processed_within_a_per_frame_budget() {
        let mut h = Harness::new();
        h.trust_everything();
        h.run("build");
        {
            let state = h.fake.process(0);
            let mut state = state.lock().unwrap();
            for _ in 0..100 {
                state
                    .queued
                    .push(TaskEvent::Output(Stream::Stdout, vec![b'x'; 8 * 1024]));
            }
        }
        h.poll_at(Instant::now());
        let queued = h.fake.process(0).lock().unwrap().queued.len();
        assert!(
            queued > 0 && queued < 100,
            "one frame took a bounded share, left {queued}"
        );
        for _ in 0..10 {
            h.poll_at(Instant::now());
        }
        assert!(
            h.fake.process(0).lock().unwrap().queued.is_empty(),
            "later frames drain the rest"
        );
    }

    #[test]
    fn workspace_tasks_are_reviewed_once_per_definition_and_user_tasks_are_not() {
        let mut h = Harness::new();
        h.run("build");
        assert!(
            h.fake.launched.lock().unwrap().is_empty(),
            "nothing runs before the review"
        );
        let pending = h.app.view.task_pending.as_ref().expect("review prompt");
        assert!(pending.needs_review() && pending.review[0].command_line == "cargo build");
        h.app.execute(Command::CancelTaskRun, &h.ctx);
        assert!(h.app.view.task_pending.is_none() && h.fake.launched.lock().unwrap().is_empty());
        h.run("build");
        h.app.execute(Command::ConfirmTaskRun(false), &h.ctx);
        assert_eq!(h.fake.launched.lock().unwrap().len(), 1);
        h.finish(0, 0);
        h.poll_at(Instant::now());
        h.run("build");
        assert_eq!(
            h.fake.launched.lock().unwrap().len(),
            2,
            "trusted: no second prompt"
        );
        h.finish(1, 0);
        h.poll_at(Instant::now());
        // Editing what the task executes means reviewing it again.
        let path = crate::services::tasks::workspace_path(h.root.path());
        let text = std::fs::read_to_string(&path)
            .unwrap()
            .replace("args = [\"build\"]", "args = [\"build\", \"--release\"]");
        std::fs::write(&path, text).unwrap();
        h.run("build");
        assert!(h.app.view.task_pending.is_some());
        assert_eq!(h.fake.launched.lock().unwrap().len(), 2);
        h.app.execute(Command::CancelTaskRun, &h.ctx);
        // A personal task is explicit execution and is not reviewed.
        let user_path = h.app.task_user_path.clone().unwrap();
        std::fs::create_dir_all(user_path.parent().unwrap()).unwrap();
        std::fs::write(&user_path, "schema_version = 1\n[[tasks]]\nid = \"mine\"\nlabel = \"Mine\"\ntype = \"process\"\ncommand = \"echo\"\nsave = \"none\"\n").unwrap();
        h.app
            .execute(Command::RunTask(TaskKey::new(Scope::User, "mine")), &h.ctx);
        assert!(h.app.view.task_pending.is_none());
        assert_eq!(h.fake.launched.lock().unwrap().len(), 3);
    }

    #[test]
    fn unsaved_files_prompt_and_each_answer_is_honored() {
        let mut h = Harness::new();
        h.trust_everything();
        let path = crate::services::tasks::workspace_path(h.root.path());
        let text = std::fs::read_to_string(&path).unwrap().replacen(
            "save = \"none\"",
            "save = \"prompt\"",
            1,
        );
        std::fs::write(&path, text).unwrap();
        let file = h.root.path().join("a.rs");
        std::fs::write(&file, "old").unwrap();
        let mut document = Document::from_path(file.clone(), "old".into());
        document.text = "new".into();
        document.dirty = true;
        h.app.editor.files.push(document);
        h.app.editor.set_active_index(Some(0));
        // The edited definition changed the digest (save is not execution-affecting) so trust holds.
        h.run("build");
        let pending = h
            .app
            .view
            .task_pending
            .as_ref()
            .expect("prompt for unsaved files");
        assert_eq!(pending.dirty_files, ["a.rs"]);
        assert!(!pending.needs_review());
        assert!(h.fake.launched.lock().unwrap().is_empty());
        h.app.execute(Command::ConfirmTaskRun(false), &h.ctx);
        assert_eq!(
            h.fake.launched.lock().unwrap().len(),
            1,
            "run without saving"
        );
        assert_eq!(
            std::fs::read_to_string(&file).unwrap(),
            "old",
            "files untouched"
        );
        h.finish(0, 0);
        h.poll_at(Instant::now());
        h.run("build");
        h.app.execute(Command::ConfirmTaskRun(true), &h.ctx);
        assert_eq!(std::fs::read_to_string(&file).unwrap(), "new");
        assert!(!h.app.editor.files[0].dirty);
        assert_eq!(h.fake.launched.lock().unwrap().len(), 2);
    }

    #[test]
    fn save_all_policy_saves_first_and_a_failed_save_blocks_the_run() {
        let mut h = Harness::new();
        h.trust_everything();
        let path = crate::services::tasks::workspace_path(h.root.path());
        let text = std::fs::read_to_string(&path).unwrap().replacen(
            "save = \"none\"",
            "save = \"save\"",
            1,
        );
        std::fs::write(&path, text).unwrap();
        let file = h.root.path().join("b.rs");
        std::fs::write(&file, "disk").unwrap();
        let mut document = Document::from_path(file.clone(), "disk".into());
        document.text = "edited".into();
        document.dirty = true;
        h.app.editor.files.push(document);
        h.app.editor.set_active_index(Some(0));
        h.run("build");
        assert_eq!(std::fs::read_to_string(&file).unwrap(), "edited");
        assert_eq!(h.fake.launched.lock().unwrap().len(), 1);
        h.finish(0, 0);
        h.poll_at(Instant::now());
        // The disk copy changed behind Lumen's back: the save is refused, nothing runs.
        std::fs::write(&file, "someone else").unwrap();
        h.app.editor.files[0].text = "mine".into();
        h.app.editor.files[0].dirty = true;
        h.run("build");
        assert_eq!(
            h.fake.launched.lock().unwrap().len(),
            1,
            "no run when files could not be saved"
        );
        assert!(h.app.view.status.contains("could not be saved"));
        assert_eq!(std::fs::read_to_string(&file).unwrap(), "someone else");
    }

    #[test]
    fn unresolvable_variables_and_compound_tasks_do_not_start() {
        let mut h = Harness::new();
        let path = crate::services::tasks::workspace_path(h.root.path());
        let mut text = std::fs::read_to_string(&path).unwrap();
        text.push_str("\n[[tasks]]\nid = \"needs-file\"\nlabel = \"Needs file\"\ntype = \"process\"\ncommand = \"cat\"\nargs = [\"${file}\"]\nsave = \"none\"\n\n[[tasks]]\nid = \"all\"\nlabel = \"All\"\ntype = \"compound\"\ndepends_on = [\"build\"]\n");
        std::fs::write(&path, text).unwrap();
        h.run("needs-file");
        assert!(h.fake.launched.lock().unwrap().is_empty() && h.app.view.task_pending.is_none());
        assert!(
            h.app.view.status.contains("needs a saved file"),
            "{}",
            h.app.view.status
        );
        h.run("ghost");
        assert!(h.app.view.status.contains("no longer exists"));
        assert!(h.app.view.task_runs.runs().is_empty());
    }

    #[test]
    fn the_concurrency_limit_is_enforced_with_an_explanation() {
        let mut h = Harness::new();
        h.trust_everything();
        for _ in 0..MAX_ACTIVE_RUNS {
            h.run("multi");
        }
        assert_eq!(h.fake.launched.lock().unwrap().len(), MAX_ACTIVE_RUNS);
        h.run("multi");
        assert_eq!(h.fake.launched.lock().unwrap().len(), MAX_ACTIVE_RUNS);
        assert!(h.app.view.status.contains("Too many tasks"));
    }

    #[test]
    fn completed_history_is_bounded_and_active_runs_are_never_evicted() {
        let mut h = Harness::new();
        h.trust_everything();
        h.run("slow");
        let slow = h.run_at(0).id;
        for n in 0..(MAX_FINISHED_RUNS + 5) {
            h.run("multi");
            let index = h.fake.launched.lock().unwrap().len() - 1;
            h.finish(index, 0);
            h.poll_at(Instant::now());
            let _ = n;
        }
        let finished = h
            .app
            .view
            .task_runs
            .runs()
            .iter()
            .filter(|r| !r.is_active())
            .count();
        assert!(finished <= MAX_FINISHED_RUNS, "{finished}");
        assert!(
            h.app
                .view
                .task_runs
                .get(slow)
                .is_some_and(TaskRun::is_active)
        );
    }

    #[test]
    fn closing_a_finished_tab_removes_it_and_an_active_one_asks_first() {
        let mut h = Harness::new();
        h.trust_everything();
        h.run("build");
        let id = h.run_at(0).id;
        h.app.execute(Command::CloseTaskRun(id), &h.ctx);
        assert_eq!(h.app.view.task_run_close_prompt, Some(id));
        assert_eq!(h.app.view.task_runs.runs().len(), 1);
        h.app.execute(Command::CancelCloseTaskRun, &h.ctx);
        assert!(
            h.app.view.task_run_close_prompt.is_none()
                && h.fake.process(0).lock().unwrap().stop_requests == 0
        );
        h.app.execute(Command::CloseTaskRun(id), &h.ctx);
        h.app.execute(Command::StopAndCloseTaskRun(id), &h.ctx);
        assert_eq!(h.fake.process(0).lock().unwrap().stop_requests, 1);
        assert_eq!(
            h.app.view.task_runs.runs().len(),
            1,
            "removed only once it has stopped"
        );
        {
            let state = h.fake.process(0);
            state
                .lock()
                .unwrap()
                .queued
                .push(TaskEvent::Closed(Stream::Stdout));
            state
                .lock()
                .unwrap()
                .queued
                .push(TaskEvent::Closed(Stream::Stderr));
        }
        h.poll_at(Instant::now());
        assert!(h.app.view.task_runs.runs().is_empty());
        // A finished tab closes at once.
        h.run("build");
        h.finish(1, 0);
        h.poll_at(Instant::now());
        let id = h.run_at(0).id;
        h.app.execute(Command::CloseTaskRun(id), &h.ctx);
        assert!(
            h.app.view.task_runs.runs().is_empty() && h.app.view.task_run_close_prompt.is_none()
        );
    }

    #[test]
    fn clear_and_copy_act_on_the_named_run_only() {
        let mut h = Harness::new();
        h.trust_everything();
        h.run("build");
        h.run("multi");
        let (a, b) = (h.run_at(0).id, h.run_at(1).id);
        for process in 0..2 {
            h.fake
                .process(process)
                .lock()
                .unwrap()
                .queued
                .push(TaskEvent::Output(
                    Stream::Stdout,
                    format!("run{process}\n").into_bytes(),
                ));
        }
        h.poll_at(Instant::now());
        h.app.execute(Command::ClearTaskOutput(a), &h.ctx);
        assert!(h.app.view.task_runs.get(a).unwrap().log.is_empty());
        assert!(
            h.app
                .view
                .task_runs
                .get(b)
                .unwrap()
                .log
                .text()
                .contains("run1")
        );
        h.app.execute(Command::CopyTaskOutput(b), &h.ctx);
        assert_eq!(h.app.view.status, "Copied task output");
    }

    #[test]
    fn quitting_with_running_tasks_asks_stops_them_then_continues_the_quit() {
        let mut h = Harness::new();
        h.trust_everything();
        h.run("build");
        h.app.request_quit(&h.ctx);
        assert!(h.app.view.task_quit.is_some() && !h.app.view.allow_quit);
        assert_eq!(
            h.fake.process(0).lock().unwrap().stop_requests,
            0,
            "asking stops nothing"
        );
        h.app.execute(Command::CancelTaskQuit, &h.ctx);
        assert!(h.app.view.task_quit.is_none() && h.run_at(0).is_active());

        h.app.request_quit(&h.ctx);
        h.app.execute(Command::ConfirmTaskQuit, &h.ctx);
        assert_eq!(h.fake.process(0).lock().unwrap().stop_requests, 1);
        assert!(
            !h.app.view.allow_quit,
            "not until the process is confirmed gone"
        );
        {
            let state = h.fake.process(0);
            state
                .lock()
                .unwrap()
                .queued
                .push(TaskEvent::Closed(Stream::Stdout));
            state
                .lock()
                .unwrap()
                .queued
                .push(TaskEvent::Closed(Stream::Stderr));
        }
        h.poll_at(Instant::now());
        assert!(
            h.app.view.allow_quit,
            "quit continued once nothing was running"
        );
        assert!(h.app.view.task_quit.is_none());
    }

    #[test]
    fn a_task_that_will_not_stop_does_not_hold_the_quit_forever() {
        let mut h = Harness::new();
        h.trust_everything();
        h.run("build");
        h.fake.process(0).lock().unwrap().ignores_stop = true;
        h.app.request_quit(&h.ctx);
        let start = Instant::now();
        h.app.confirm_task_quit(start);
        h.poll_at(start + Duration::from_secs(1));
        assert!(!h.app.view.allow_quit);
        h.poll_at(start + STOP_GRACE + Duration::from_secs(4));
        assert!(
            h.app.view.allow_quit,
            "past the deadline the leftovers are dropped"
        );
        assert_eq!(h.app.view.task_runs.active_count(), 0);
        assert!(
            h.fake.process(0).lock().unwrap().dropped,
            "dropping the run releases its process"
        );
    }

    #[test]
    fn changing_folder_with_running_workspace_tasks_asks_and_only_then_switches() {
        let mut h = Harness::new();
        h.trust_everything();
        let other = tempfile::tempdir().unwrap();
        h.run("build");
        h.app.open_folder_path(other.path().to_path_buf());
        assert_eq!(
            h.app.editor.workspace.as_deref(),
            Some(h.root.path()),
            "not switched yet"
        );
        assert!(h.app.view.task_workspace_switch.is_some());
        h.app.execute(Command::CancelWorkspaceSwitch, &h.ctx);
        assert!(h.app.view.task_workspace_switch.is_none() && h.run_at(0).is_active());

        h.app.open_folder_path(other.path().to_path_buf());
        h.app.execute(Command::ConfirmWorkspaceSwitch, &h.ctx);
        assert_eq!(h.fake.process(0).lock().unwrap().stop_requests, 1);
        assert_eq!(
            h.app.editor.workspace.as_deref(),
            Some(h.root.path()),
            "waits for the stop"
        );
        {
            let state = h.fake.process(0);
            state
                .lock()
                .unwrap()
                .queued
                .push(TaskEvent::Closed(Stream::Stdout));
            state
                .lock()
                .unwrap()
                .queued
                .push(TaskEvent::Closed(Stream::Stderr));
        }
        h.poll_at(Instant::now());
        assert_eq!(h.app.editor.workspace.as_deref(), Some(other.path()));
        assert!(h.app.view.task_workspace_switch.is_none());
        assert_eq!(h.run_at(0).outcome(), Some(&RunOutcome::Cancelled));
    }

    #[test]
    fn close_folder_asks_too_and_unrelated_changes_do_not() {
        let mut h = Harness::new();
        h.trust_everything();
        h.run("build");
        // Reopening the same folder is not a change.
        h.app.open_folder_path(h.root.path().to_path_buf());
        assert!(h.app.view.task_workspace_switch.is_none());
        h.app.execute(Command::CloseFolder, &h.ctx);
        assert!(h.app.view.task_workspace_switch.is_some() && h.app.editor.workspace.is_some());
        h.app.execute(Command::CancelWorkspaceSwitch, &h.ctx);
        // With nothing running a folder closes at once.
        h.finish(0, 0);
        h.poll_at(Instant::now());
        h.app.execute(Command::CloseFolder, &h.ctx);
        assert!(h.app.editor.workspace.is_none());
    }

    #[test]
    fn personal_task_runs_do_not_block_a_folder_change() {
        let mut h = Harness::new();
        let user_path = h.app.task_user_path.clone().unwrap();
        std::fs::create_dir_all(user_path.parent().unwrap()).unwrap();
        std::fs::write(&user_path, "schema_version = 1\n[[tasks]]\nid = \"mine\"\nlabel = \"Mine\"\ntype = \"process\"\ncommand = \"echo\"\nsave = \"none\"\n").unwrap();
        h.app
            .execute(Command::RunTask(TaskKey::new(Scope::User, "mine")), &h.ctx);
        assert_eq!(h.app.view.task_runs.active_count(), 1);
        let other = tempfile::tempdir().unwrap();
        h.app.open_folder_path(other.path().to_path_buf());
        assert_eq!(h.app.editor.workspace.as_deref(), Some(other.path()));
        assert!(h.run_at(0).is_active(), "the personal task keeps running");
    }

    #[test]
    fn rerun_last_default_group_and_selected_commands_find_their_task() {
        let mut h = Harness::new();
        h.trust_everything();
        h.app.execute(Command::RerunLastTask, &h.ctx);
        assert!(h.app.view.status.contains("No task has been run"));
        h.app.execute(Command::RunSelectedTask, &h.ctx);
        assert!(h.app.view.status.contains("Select a task"));
        h.app.execute(Command::RunDefaultTask("build"), &h.ctx);
        assert!(h.app.view.status.contains("No default build task"));
        let path = crate::services::tasks::workspace_path(h.root.path());
        let text = std::fs::read_to_string(&path).unwrap().replacen(
            "args = [\"build\"]",
            "args = [\"build\"]\ngroup = \"build\"\nis_default = true",
            1,
        );
        std::fs::write(&path, text).unwrap();
        h.trust_everything();
        h.app.execute(Command::RunDefaultTask("build"), &h.ctx);
        assert_eq!(h.fake.launched.lock().unwrap().len(), 1);
        h.finish(0, 0);
        h.poll_at(Instant::now());
        h.app.execute(Command::RerunLastTask, &h.ctx);
        assert_eq!(h.fake.launched.lock().unwrap().len(), 2);
        h.app
            .execute(Command::SelectTask(Harness::key("multi")), &h.ctx);
        h.app.execute(Command::RunSelectedTask, &h.ctx);
        assert_eq!(h.fake.launched.lock().unwrap().len(), 3);
        h.app.execute(Command::ShowRunningTasks, &h.ctx);
        assert_eq!(
            h.app.view.activity,
            crate::app::view_state::Activity::RunDebug
        );
    }

    #[test]
    fn shell_tasks_default_to_a_terminal_that_renders_escape_sequences() {
        let mut h = Harness::new();
        h.trust_everything();
        h.run("term");
        assert!(h.fake.launched.lock().unwrap()[0].transport == lumen_task_core::Transport::Pty);
        assert!(h.run_at(0).is_pty() && h.run_at(0).accepts_input());
        assert!(!h.run_at(0).has_output());
        h.fake
            .process(0)
            .lock()
            .unwrap()
            .queued
            .push(TaskEvent::Output(
                Stream::Stdout,
                b"\x1b[31mred\x1b[0m text\r\nsecond".to_vec(),
            ));
        h.poll_at(Instant::now());
        let run = h.run_at(0);
        let screen = run.screen.as_ref().expect("screen rebuilt after output");
        assert_eq!(screen.line(0), "red text");
        assert_eq!(screen.line(1), "second");
        assert_ne!(
            screen.cell(0, 0).unwrap().foreground,
            lumen_terminal_core::TerminalColor::Named(256),
            "colour reached the emulator"
        );
        assert!(
            run.has_output() && run.log.is_empty(),
            "no raw log for a terminal run"
        );
        assert_eq!(run.output_text(), "red text\nsecond\n");
        // A pipe run is not interactive and keeps the text log.
        h.run("build");
        let pipe = h
            .app
            .view
            .task_runs
            .runs()
            .iter()
            .find(|r| r.label == "Build")
            .unwrap();
        assert!(!pipe.is_pty() && !pipe.accepts_input());
    }

    #[test]
    fn keyboard_input_reaches_only_a_running_terminal_run() {
        let mut h = Harness::new();
        h.trust_everything();
        h.run("term");
        let id = h.run_at(0).id;
        h.app
            .execute(Command::SendTaskInput(id, b"ls\r".to_vec()), &h.ctx);
        assert_eq!(h.fake.process(0).lock().unwrap().written, b"ls\r");
        h.fake.process(0).lock().unwrap().write_error = Some("pipe broke".into());
        h.app
            .execute(Command::SendTaskInput(id, b"x".to_vec()), &h.ctx);
        assert_eq!(h.app.view.status, "pipe broke");
        h.fake.process(0).lock().unwrap().write_error = None;
        // A pipe run never receives input.
        h.run("build");
        let pipe = h.app.view.task_runs.runs()[1].id;
        h.app
            .execute(Command::SendTaskInput(pipe, b"x".to_vec()), &h.ctx);
        assert!(h.fake.process(1).lock().unwrap().written.is_empty());
        // Once finished, input is dropped rather than written to a dead process.
        h.finish(0, 0);
        h.poll_at(Instant::now());
        h.app
            .execute(Command::SendTaskInput(id, b"late".to_vec()), &h.ctx);
        assert_eq!(h.fake.process(0).lock().unwrap().written, b"ls\r");
    }

    #[test]
    fn the_terminal_follows_the_measured_panel_size_and_ignores_no_ops() {
        let mut h = Harness::new();
        h.trust_everything();
        h.run("term");
        let id = h.run_at(0).id;
        assert_eq!(h.fake.process(0).lock().unwrap().size, None);
        h.app
            .execute(Command::ResizeTaskTerminal(id, 30, 90), &h.ctx);
        assert_eq!(h.fake.process(0).lock().unwrap().size, Some((30, 90)));
        assert_eq!(h.run_at(0).pty_size, (30, 90));
        h.fake.process(0).lock().unwrap().size = None;
        h.app
            .execute(Command::ResizeTaskTerminal(id, 30, 90), &h.ctx);
        assert_eq!(
            h.fake.process(0).lock().unwrap().size,
            None,
            "an unchanged size is not re-sent"
        );
        h.app.execute(Command::ResizeTaskTerminal(id, 0, 0), &h.ctx);
        assert_eq!(h.run_at(0).pty_size, (1, 1), "never below one cell");
        h.run("build");
        let pipe = h.app.view.task_runs.runs()[1].id;
        h.app
            .execute(Command::ResizeTaskTerminal(pipe, 10, 10), &h.ctx);
        assert!(h.fake.process(1).lock().unwrap().size.is_none());
    }

    #[test]
    fn clear_copy_and_focus_apply_to_terminal_runs_too() {
        let mut h = Harness::new();
        h.trust_everything();
        h.run("term");
        let id = h.run_at(0).id;
        assert!(
            h.app.view.task_runs.focus_canvas,
            "an interactive run takes the keyboard"
        );
        h.fake
            .process(0)
            .lock()
            .unwrap()
            .queued
            .push(TaskEvent::Output(Stream::Stdout, b"hello\r\n".to_vec()));
        h.poll_at(Instant::now());
        h.app.execute(Command::CopyTaskOutput(id), &h.ctx);
        assert_eq!(h.app.view.status, "Copied task output");
        h.app.execute(Command::ClearTaskOutput(id), &h.ctx);
        assert!(!h.run_at(0).has_output());
        assert_eq!(h.run_at(0).output_text(), "");
        h.app.view.task_runs.focus_canvas = false;
        h.run("build");
        assert!(
            !h.app.view.task_runs.focus_canvas,
            "pipe runs do not steal focus"
        );
    }

    /// `n` simple process tasks A.. with the given extra TOML lines per task, then
    /// a compound task `all`.
    fn group_file(extra: &[(&str, &str)], all: &str) -> String {
        let mut body = String::new();
        for (id, more) in extra {
            let label = id.to_uppercase();
            body.push_str(&format!(
                "\n[[tasks]]\nid = \"{id}\"\nlabel = \"{label}\"\ntype = \"process\"\ncommand = \"echo\"\nargs = [\"{id}\"]\nsave = \"none\"\n{more}\n"
            ));
        }
        body.push_str(&format!(
            "\n[[tasks]]\nid = \"all\"\nlabel = \"All\"\ntype = \"compound\"\n{all}\n"
        ));
        body
    }

    #[test]
    fn a_sequence_runs_one_task_at_a_time_in_order_and_the_group_reports_completion() {
        let mut h = Harness::new();
        h.write_tasks(&group_file(
            &[("a", ""), ("b", ""), ("c", "")],
            "depends_on = [\"a\", \"b\", \"c\"]\ndepends_order = \"sequence\"",
        ));
        h.run("all");
        assert_eq!(h.launched_labels(), ["A"], "only the first starts");
        assert!(h.summary().is_active() && h.app.view.task_runs.selected == Some(h.summary().id));
        h.complete(0, 0);
        assert_eq!(h.launched_labels(), ["A", "B"]);
        h.complete(1, 0);
        assert_eq!(h.launched_labels(), ["A", "B", "C"]);
        assert!(h.summary().is_active(), "not done until the last one is");
        h.complete(2, 0);
        let summary = h.summary();
        assert_eq!(summary.outcome(), Some(&RunOutcome::Completed));
        let text = summary.log.text();
        for needle in ["[start] A", "[ok] A", "[start] C", "[ok] C", "Completed"] {
            assert!(text.contains(needle), "{needle} in {text}");
        }
        // The parent and each child have their own tabs; children know their parent.
        let runs = h.app.view.task_runs.runs();
        assert_eq!(runs.len(), 4);
        let child = runs.iter().find(|r| r.label == "B").unwrap();
        assert_eq!(
            h.app.view.task_runs.parent_label(child.id).as_deref(),
            Some("All")
        );
        assert!(h.app.view.status.contains("Completed"));
    }

    #[test]
    fn parallel_dependencies_start_together_and_a_shared_dependency_runs_once() {
        let mut h = Harness::new();
        h.write_tasks(&group_file(
            &[
                ("build", ""),
                ("t1", "depends_on = [\"build\"]"),
                ("t2", "depends_on = [\"build\"]"),
            ],
            "depends_on = [\"t1\", \"t2\", \"build\"]\ndepends_order = \"parallel\"",
        ));
        h.run("all");
        assert_eq!(
            h.launched_labels(),
            ["BUILD"],
            "the shared prerequisite first, once"
        );
        h.complete(0, 0);
        assert_eq!(
            h.launched_labels(),
            ["BUILD", "T1", "T2"],
            "siblings run side by side"
        );
        h.complete(1, 0);
        h.complete(2, 0);
        assert_eq!(
            h.launched_labels().iter().filter(|l| *l == "BUILD").count(),
            1
        );
        assert_eq!(h.summary().outcome(), Some(&RunOutcome::Completed));
    }

    #[test]
    fn fail_fast_stops_running_siblings_and_skips_what_has_not_started() {
        let mut h = Harness::new();
        h.write_tasks(&group_file(
            &[("a", ""), ("b", ""), ("c", ""), ("d", ""), ("e", "")],
            "depends_on = [\"a\", \"b\", \"c\", \"d\", \"e\"]\ndepends_order = \"parallel\"",
        ));
        h.run("all");
        assert_eq!(
            h.launched_labels().len(),
            MAX_ACTIVE_RUNS,
            "limited by the concurrency cap"
        );
        h.complete(0, 1);
        assert_eq!(
            h.fake.process(1).lock().unwrap().stop_requests,
            1,
            "siblings are stopped"
        );
        assert_eq!(h.fake.process(2).lock().unwrap().stop_requests, 1);
        assert_eq!(h.fake.process(3).lock().unwrap().stop_requests, 1);
        assert_eq!(h.launched_labels().len(), MAX_ACTIVE_RUNS, "E never starts");
        for process in 1..4 {
            h.complete(process, 0);
        }
        let summary = h.summary();
        assert_eq!(
            summary.outcome(),
            Some(&RunOutcome::GroupFailed("A".into()))
        );
        assert!(
            summary.log.text().contains("[skipped] E"),
            "{}",
            summary.log.text()
        );
    }

    #[test]
    fn the_continue_policy_lets_independent_tasks_finish_and_skips_only_dependents() {
        let mut h = Harness::new();
        h.write_tasks(&group_file(
            &[("a", ""), ("b", ""), ("after_a", "depends_on = [\"a\"]")],
            "depends_on = [\"a\", \"b\", \"after_a\"]\ndepends_order = \"parallel\"\non_failure = \"continue\"",
        ));
        h.run("all");
        assert_eq!(h.launched_labels(), ["A", "B"]);
        h.complete(0, 2);
        assert_eq!(
            h.fake.process(1).lock().unwrap().stop_requests,
            0,
            "B is left alone"
        );
        assert!(h.summary().is_active());
        h.complete(1, 0);
        let summary = h.summary();
        assert_eq!(
            summary.outcome(),
            Some(&RunOutcome::GroupFailed("A".into()))
        );
        assert!(summary.log.text().contains("[skipped] AFTER_A"));
        assert_eq!(h.launched_labels(), ["A", "B"], "the dependent never ran");
    }

    #[test]
    fn a_task_that_cannot_start_fails_the_group() {
        let mut h = Harness::new();
        h.write_tasks(&group_file(
            &[("a", ""), ("b", "")],
            "depends_on = [\"a\", \"b\"]\ndepends_order = \"sequence\"",
        ));
        h.run("all");
        *h.fake.fail_with.lock().unwrap() = Some("cannot spawn b".into());
        h.complete(0, 0);
        let summary = h.summary();
        assert_eq!(
            summary.outcome(),
            Some(&RunOutcome::GroupFailed("B".into()))
        );
        let b = h
            .app
            .view
            .task_runs
            .runs()
            .iter()
            .find(|r| r.label == "B")
            .unwrap();
        assert!(matches!(b.outcome(), Some(RunOutcome::SpawnFailed(_))));
    }

    #[test]
    fn the_concurrency_limit_queues_tasks_and_starts_them_as_slots_free() {
        let mut h = Harness::new();
        h.write_tasks(&group_file(
            &[
                ("a", ""),
                ("b", ""),
                ("c", ""),
                ("d", ""),
                ("e", ""),
                ("f", ""),
            ],
            "depends_on = [\"a\", \"b\", \"c\", \"d\", \"e\", \"f\"]\ndepends_order = \"parallel\"",
        ));
        h.run("all");
        assert_eq!(h.launched_labels().len(), MAX_ACTIVE_RUNS);
        h.complete(0, 0);
        assert_eq!(
            h.launched_labels().len(),
            MAX_ACTIVE_RUNS + 1,
            "one finished, one more starts"
        );
        h.complete(1, 0);
        assert_eq!(h.launched_labels().len(), 6);
        for process in 2..6 {
            h.complete(process, 0);
        }
        assert_eq!(h.summary().outcome(), Some(&RunOutcome::Completed));
        assert_eq!(h.app.view.task_runs.active_count(), 0);
    }

    #[test]
    fn stopping_a_group_stops_its_children_skips_the_rest_and_ends_stopped() {
        let mut h = Harness::new();
        h.write_tasks(&group_file(
            &[("a", ""), ("b", "")],
            "depends_on = [\"a\", \"b\"]\ndepends_order = \"sequence\"",
        ));
        h.run("all");
        let parent = h.summary().id;
        h.app.execute(Command::StopTaskRun(parent), &h.ctx);
        assert_eq!(h.fake.process(0).lock().unwrap().stop_requests, 1);
        assert!(matches!(h.summary().state, RunState::Stopping));
        h.poll_at(Instant::now());
        h.complete(0, 0);
        assert_eq!(h.summary().outcome(), Some(&RunOutcome::Cancelled));
        assert_eq!(h.launched_labels(), ["A"], "B never started");
        assert!(h.summary().log.text().contains("[skipped] B"));
    }

    #[test]
    fn restarting_a_group_or_one_of_its_children_runs_the_whole_group_again() {
        let mut h = Harness::new();
        h.write_tasks(&group_file(
            &[("a", ""), ("b", "")],
            "depends_on = [\"a\", \"b\"]\ndepends_order = \"parallel\"",
        ));
        h.run("all");
        let child = h
            .app
            .view
            .task_runs
            .runs()
            .iter()
            .find(|r| r.label == "A")
            .unwrap()
            .id;
        h.app.execute(Command::RestartTaskRun(child), &h.ctx);
        assert_eq!(
            h.fake.process(0).lock().unwrap().stop_requests,
            1,
            "the group is wound down"
        );
        assert_eq!(
            h.launched_labels().len(),
            2,
            "no new process until the group has stopped"
        );
        h.complete(0, 0);
        h.complete(1, 0);
        assert_eq!(
            h.launched_labels().len(),
            4,
            "the whole group started again"
        );
        assert_eq!(
            h.app
                .view
                .task_runs
                .runs()
                .iter()
                .filter(|r| r.summary)
                .count(),
            1
        );
    }

    #[test]
    fn the_review_covers_every_workspace_command_in_the_group_before_anything_starts() {
        let mut h = Harness::new();
        let path = crate::services::tasks::workspace_path(h.root.path());
        std::fs::write(
            &path,
            format!(
                "schema_version = 1\n{}",
                group_file(&[("a", ""), ("b", "")], "depends_on = [\"a\", \"b\"]")
            ),
        )
        .unwrap();
        h.run("all");
        let pending = h.app.view.task_pending.as_ref().expect("review prompt");
        assert_eq!(pending.review.len(), 2, "both commands are listed");
        assert_eq!(pending.plan.label, "All");
        assert!(h.fake.launched.lock().unwrap().is_empty());
        h.app.execute(Command::ConfirmTaskRun(false), &h.ctx);
        assert_eq!(h.launched_labels(), ["A"]);
        h.complete(0, 0);
        h.complete(1, 0);
        // Both are trusted now, so the group runs again without a prompt.
        h.run("all");
        assert!(h.app.view.task_pending.is_none());
    }

    #[test]
    fn a_bad_graph_aborts_before_any_process_starts() {
        let mut h = Harness::new();
        h.write_tasks(&group_file(
            &[("a", ""), ("bad", "cwd = \"${fileDirname}\"")],
            "depends_on = [\"a\", \"bad\"]",
        ));
        h.run("all");
        assert!(
            h.fake.launched.lock().unwrap().is_empty(),
            "nothing started"
        );
        assert!(
            h.app.view.status.contains("'BAD'") && h.app.view.status.contains("saved file"),
            "{}",
            h.app.view.status
        );

        // A cycle is caught when the file is read: the whole file is refused.
        let path = crate::services::tasks::workspace_path(h.root.path());
        std::fs::write(
            &path,
            format!(
                "schema_version = 1\n{}",
                group_file(
                    &[("a", "depends_on = [\"b\"]"), ("b", "depends_on = [\"a\"]")],
                    "depends_on = [\"a\"]"
                )
            ),
        )
        .unwrap();
        h.run("all");
        assert!(
            h.app.view.status.contains("has problems") && h.app.view.status.contains("cycle"),
            "{}",
            h.app.view.status
        );
        assert!(h.fake.launched.lock().unwrap().is_empty());
    }

    #[test]
    fn a_task_with_dependencies_runs_them_first_then_itself_and_compounds_nest() {
        let mut h = Harness::new();
        h.write_tasks(&group_file(
            &[("a", ""), ("b", "depends_on = [\"a\"]"), ("c", "")],
            "depends_on = [\"b\", \"c\"]\ndepends_order = \"sequence\"",
        ));
        h.run("b");
        assert_eq!(
            h.launched_labels(),
            ["A"],
            "a process task waits for its dependency"
        );
        h.complete(0, 0);
        h.complete(1, 0);
        assert_eq!(h.summary().outcome(), Some(&RunOutcome::Completed));
        // A compound that depends on a compound: the middle node only orders.
        let mut h = Harness::new();
        h.write_tasks(&format!(
            "{}\n[[tasks]]\nid = \"top\"\nlabel = \"Top\"\ntype = \"compound\"\ndepends_on = [\"all\", \"c\"]\ndepends_order = \"sequence\"\n",
            group_file(&[("a", ""), ("c", "")], "depends_on = [\"a\"]")
        ));
        h.run("top");
        assert_eq!(h.launched_labels(), ["A"]);
        h.complete(0, 0);
        assert_eq!(
            h.launched_labels(),
            ["A", "C"],
            "the nested compound completed instantly"
        );
        h.complete(1, 0);
        assert_eq!(h.summary().outcome(), Some(&RunOutcome::Completed));
    }

    #[test]
    fn an_already_running_group_or_member_is_not_started_twice() {
        let mut h = Harness::new();
        h.write_tasks(&group_file(
            &[("a", ""), ("b", "")],
            "depends_on = [\"a\", \"b\"]\ndepends_order = \"parallel\"",
        ));
        h.run("all");
        let launched = h.fake.launched.lock().unwrap().len();
        h.app.view.task_runs.panel_open = false;
        h.run("all");
        assert_eq!(h.fake.launched.lock().unwrap().len(), launched);
        assert!(h.app.view.task_runs.panel_open && h.app.view.status.contains("already running"));
        // A member that is running on its own blocks a group that needs it.
        let mut h = Harness::new();
        h.write_tasks(&group_file(
            &[("a", ""), ("b", "")],
            "depends_on = [\"a\", \"b\"]",
        ));
        h.run("a");
        h.run("all");
        assert_eq!(h.launched_labels(), ["A"]);
        assert!(
            h.app.view.status.contains("'A' is already running"),
            "{}",
            h.app.view.status
        );
    }

    #[test]
    fn quitting_stops_a_whole_group_and_its_children() {
        let mut h = Harness::new();
        h.write_tasks(&group_file(
            &[("a", ""), ("b", "")],
            "depends_on = [\"a\", \"b\"]\ndepends_order = \"parallel\"",
        ));
        h.run("all");
        h.app.request_quit(&h.ctx);
        assert!(h.app.view.task_quit.is_some());
        h.app.execute(Command::ConfirmTaskQuit, &h.ctx);
        for process in 0..2 {
            assert_eq!(h.fake.process(process).lock().unwrap().stop_requests, 1);
            h.finish(process, 0);
        }
        h.poll_at(Instant::now());
        h.poll_at(Instant::now());
        assert!(h.app.view.allow_quit);
    }

    #[test]
    fn a_workspace_group_can_include_a_personal_task_by_explicit_reference_only() {
        let mut h = Harness::new();
        let user_path = h.app.task_user_path.clone().unwrap();
        std::fs::create_dir_all(user_path.parent().unwrap()).unwrap();
        std::fs::write(
            &user_path,
            "schema_version = 1\n[[tasks]]\nid = \"lint\"\nlabel = \"Personal lint\"\ntype = \"process\"\ncommand = \"echo\"\nargs = [\"lint\"]\ncwd = \"/\"\nsave = \"none\"\n",
        )
        .unwrap();
        h.write_tasks(&group_file(
            &[("a", "")],
            "depends_on = [\"a\", \"user:lint\"]\ndepends_order = \"sequence\"",
        ));
        h.run("all");
        assert_eq!(h.launched_labels(), ["A"]);
        h.complete(0, 0);
        assert_eq!(h.launched_labels(), ["A", "Personal lint"]);
        assert!(
            h.app.view.task_pending.is_none(),
            "personal tasks are not reviewed"
        );
        h.complete(1, 0);
        assert_eq!(h.summary().outcome(), Some(&RunOutcome::Completed));
        // Without the explicit prefix the same id would mean a workspace task.
        let path = crate::services::tasks::workspace_path(h.root.path());
        std::fs::write(
            &path,
            format!(
                "schema_version = 1\n{}",
                group_file(&[("a", "")], "depends_on = [\"lint\"]")
            ),
        )
        .unwrap();
        h.run("all");
        assert!(
            h.app.view.status.contains("problems") || h.app.view.status.contains("unknown"),
            "{}",
            h.app.view.status
        );
    }

    const SERVICE: &str = "is_background = true\n[tasks.background]\nready_pattern = \"Local:\"\nready_timeout_seconds = 5";

    fn say(h: &mut Harness, process: usize, text: &str) {
        h.fake
            .process(process)
            .lock()
            .unwrap()
            .queued
            .push(TaskEvent::Output(Stream::Stdout, text.as_bytes().to_vec()));
    }

    #[test]
    fn a_background_task_becomes_ready_when_its_text_appears_even_split_across_chunks() {
        let mut h = Harness::new();
        h.write_tasks(&group_file(&[("dev", SERVICE)], "depends_on = [\"dev\"]"));
        h.run("dev");
        assert!(matches!(h.run_at(0).readiness, Readiness::Waiting { .. }));
        say(&mut h, 0, "compiling...\n  Loc");
        h.poll_at(Instant::now());
        assert!(matches!(h.run_at(0).readiness, Readiness::Waiting { .. }));
        say(&mut h, 0, "al: http://localhost:3000\n");
        h.poll_at(Instant::now());
        assert_eq!(h.run_at(0).readiness, Readiness::Ready);
        assert!(
            h.run_at(0).is_active(),
            "a service keeps running once ready"
        );
    }

    #[test]
    fn readiness_in_a_terminal_run_matches_through_colour_codes() {
        let mut h = Harness::new();
        h.write_tasks(
            "\n[[tasks]]\nid = \"dev\"\nlabel = \"Dev\"\ntype = \"shell\"\ncommand = \"serve\"\nsave = \"none\"\nis_background = true\n[tasks.background]\nready_pattern = \"Local:\"\n",
        );
        h.run("dev");
        assert!(h.run_at(0).is_pty());
        say(&mut h, 0, "\x1b[32mLo");
        say(&mut h, 0, "cal:\x1b[0m http://x\r\n");
        h.poll_at(Instant::now());
        assert_eq!(h.run_at(0).readiness, Readiness::Ready);
    }

    #[test]
    fn a_service_that_is_never_ready_is_stopped_and_reported_not_left_half_started() {
        let mut h = Harness::new();
        h.write_tasks(&group_file(&[("dev", SERVICE)], "depends_on = [\"dev\"]"));
        h.run("dev");
        let start = Instant::now();
        h.poll_at(start + Duration::from_secs(3));
        assert_eq!(h.fake.process(0).lock().unwrap().stop_requests, 0);
        h.poll_at(start + Duration::from_secs(6));
        assert_eq!(
            h.fake.process(0).lock().unwrap().stop_requests,
            1,
            "the wait is finite"
        );
        assert_eq!(h.run_at(0).readiness, Readiness::TimedOut);
        h.complete(0, 0);
        assert_eq!(h.run_at(0).outcome(), Some(&RunOutcome::NotReady(5)));
    }

    #[test]
    fn exiting_before_ready_is_a_failure_even_with_exit_code_zero() {
        let mut h = Harness::new();
        h.write_tasks(&group_file(&[("dev", SERVICE)], "depends_on = [\"dev\"]"));
        h.run("dev");
        h.complete(0, 0);
        assert!(matches!(
            h.run_at(0).outcome(),
            Some(RunOutcome::ExitedEarly(ExitReport::Code(0)))
        ));
        assert!(!h.run_at(0).outcome().unwrap().is_success());
    }

    #[test]
    fn dependents_wait_for_readiness_and_the_group_stays_open_for_its_services() {
        let mut h = Harness::new();
        h.write_tasks(&group_file(
            &[("dev", SERVICE), ("test", "")],
            "depends_on = [\"dev\", \"test\"]\ndepends_order = \"sequence\"",
        ));
        h.run("all");
        assert_eq!(h.launched_labels(), ["DEV"]);
        h.poll_at(Instant::now());
        assert_eq!(h.launched_labels(), ["DEV"], "spawned is not ready");
        say(&mut h, 0, "Local: http://x\n");
        h.poll_at(Instant::now());
        assert_eq!(
            h.launched_labels(),
            ["DEV", "TEST"],
            "ready releases the dependent"
        );
        assert!(h.summary().log.text().contains("[ready] DEV"));
        h.complete(1, 0);
        assert!(h.summary().is_active(), "the group owns a running service");
        assert!(
            h.summary()
                .log
                .text()
                .contains("background tasks are still running")
        );
        let parent = h.summary().id;
        h.app.execute(Command::StopTaskRun(parent), &h.ctx);
        assert_eq!(h.fake.process(0).lock().unwrap().stop_requests, 1);
        h.complete(0, 0);
        assert_eq!(
            h.summary().outcome(),
            Some(&RunOutcome::Completed),
            "all work was done"
        );
    }

    #[test]
    fn a_service_dying_while_dependents_run_fails_the_group_under_fail_fast() {
        let mut h = Harness::new();
        h.write_tasks(&group_file(
            &[("dev", SERVICE), ("test", "")],
            "depends_on = [\"dev\", \"test\"]\ndepends_order = \"sequence\"",
        ));
        h.run("all");
        say(&mut h, 0, "Local: up\n");
        h.poll_at(Instant::now());
        assert_eq!(h.launched_labels(), ["DEV", "TEST"]);
        h.complete(0, 0); // the service exits cleanly while the test still runs
        assert_eq!(
            h.fake.process(1).lock().unwrap().stop_requests,
            1,
            "dependents are stopped"
        );
        h.complete(1, 0);
        let summary = h.summary();
        assert_eq!(
            summary.outcome(),
            Some(&RunOutcome::GroupFailed("DEV".into()))
        );
        assert!(
            summary
                .log
                .text()
                .contains("stopped while other tasks still needed it")
        );
    }

    #[test]
    fn a_service_that_never_gets_ready_fails_the_group_and_skips_its_dependents() {
        let mut h = Harness::new();
        h.write_tasks(&group_file(
            &[("dev", SERVICE), ("test", "")],
            "depends_on = [\"dev\", \"test\"]\ndepends_order = \"sequence\"",
        ));
        h.run("all");
        let start = Instant::now();
        h.poll_at(start + Duration::from_secs(6));
        h.complete(0, 0);
        let summary = h.summary();
        assert_eq!(
            summary.outcome(),
            Some(&RunOutcome::GroupFailed("DEV".into()))
        );
        assert_eq!(h.launched_labels(), ["DEV"], "the dependent never ran");
        assert!(summary.log.text().contains("[skipped] TEST"));
    }

    #[test]
    fn graphs_whose_services_would_fill_every_slot_are_refused_up_front() {
        let mut h = Harness::new();
        let services: Vec<(String, &str)> = (0..MAX_ACTIVE_RUNS)
            .map(|n| (format!("s{n}"), SERVICE))
            .collect();
        let extra: Vec<(&str, &str)> = services
            .iter()
            .map(|(id, more)| (id.as_str(), *more))
            .collect();
        let deps: Vec<String> = services.iter().map(|(id, _)| format!("\"{id}\"")).collect();
        h.write_tasks(&group_file(
            &extra,
            &format!("depends_on = [{}]", deps.join(", ")),
        ));
        h.run("all");
        assert!(h.fake.launched.lock().unwrap().is_empty());
        assert!(
            h.app.view.status.contains("no room"),
            "{}",
            h.app.view.status
        );
        // Room for the services plus one foreground task is fine.
        let mut h = Harness::new();
        let mut tasks: Vec<(String, &str)> = (0..MAX_ACTIVE_RUNS - 1)
            .map(|n| (format!("s{n}"), SERVICE))
            .collect();
        tasks.push(("fg".into(), ""));
        let extra: Vec<(&str, &str)> = tasks
            .iter()
            .map(|(id, more)| (id.as_str(), *more))
            .collect();
        let deps: Vec<String> = tasks.iter().map(|(id, _)| format!("\"{id}\"")).collect();
        h.write_tasks(&group_file(
            &extra,
            &format!(
                "depends_on = [{}]\ndepends_order = \"parallel\"",
                deps.join(", ")
            ),
        ));
        h.run("all");
        assert!(
            !h.fake.launched.lock().unwrap().is_empty(),
            "{}",
            h.app.view.status
        );
    }

    const WITH_INPUTS: &str = r#"
[[inputs]]
id = "env"
type = "choice"
prompt = "Environment"
options = ["staging", "prod"]
default = "staging"

[[inputs]]
id = "token"
type = "secret"
prompt = "API token"

[[tasks]]
id = "deploy"
label = "Deploy"
type = "process"
command = "deploy"
args = ["--env", "${input:env}", "--token=${input:token}"]
save = "none"

[tasks.env]
API_TOKEN = "${input:token}"

[[tasks]]
id = "smoke"
label = "Smoke"
type = "process"
command = "smoke"
args = ["${input:env}"]
save = "none"

[[tasks]]
id = "release"
label = "Release"
type = "compound"
depends_on = ["deploy", "smoke"]
"#;

    fn answer(h: &mut Harness, id: &str, value: &str) {
        let pending = h.app.view.task_inputs.as_mut().expect("an input prompt");
        pending
            .prompts
            .iter_mut()
            .find(|p| p.id == id)
            .unwrap()
            .value = value.into();
    }

    #[test]
    fn declared_inputs_are_asked_once_before_anything_resolves_and_cancel_starts_nothing() {
        let mut h = Harness::new();
        h.write_tasks(WITH_INPUTS);
        h.run("deploy");
        let pending = h.app.view.task_inputs.as_ref().expect("prompt");
        let ids: Vec<_> = pending.prompts.iter().map(|p| p.id.as_str()).collect();
        assert_eq!(ids, ["env", "token"]);
        assert_eq!(
            pending.prompts[0].value, "staging",
            "the default is preselected"
        );
        assert!(!pending.complete(), "an empty secret is not an answer");
        assert!(h.fake.launched.lock().unwrap().is_empty());
        h.app.execute(Command::SubmitTaskInputs, &h.ctx);
        assert!(
            h.app.view.task_inputs.is_some(),
            "an incomplete prompt does nothing"
        );
        h.app.execute(Command::CancelTaskInputs, &h.ctx);
        assert!(h.app.view.task_inputs.is_none() && h.fake.launched.lock().unwrap().is_empty());
        assert!(h.app.view.task_pending.is_none() && h.app.view.task_runs.runs().is_empty());
    }

    #[test]
    fn submitted_inputs_reach_the_command_and_secrets_stay_out_of_every_display() {
        let mut h = Harness::new();
        // Not trusted yet, so the review prompt appears after the inputs.
        let path = crate::services::tasks::workspace_path(h.root.path());
        std::fs::write(&path, format!("schema_version = 1\n{WITH_INPUTS}")).unwrap();
        h.run("deploy");
        answer(&mut h, "env", "prod");
        answer(&mut h, "token", "hunter2");
        // The unreviewed command is shown with the secret masked.
        h.app.execute(Command::SubmitTaskInputs, &h.ctx);
        let pending = h.app.view.task_pending.as_ref().expect("review prompt");
        let shown = pending.review[0].command_line.clone();
        assert!(
            shown.contains("--env prod") && shown.contains("--token=••••"),
            "{shown}"
        );
        assert!(!shown.contains("hunter2"));
        h.app.execute(Command::ConfirmTaskRun(false), &h.ctx);
        let launched = h.fake.launched.lock().unwrap()[0].clone();
        let lumen_task_core::Program::Process { args, .. } = &launched.program else {
            panic!()
        };
        assert_eq!(
            args,
            &["--env", "prod", "--token=hunter2"],
            "the process gets the real value"
        );
        assert_eq!(launched.env["API_TOKEN"], "hunter2");
        let run = h.run_at(0);
        assert!(run.command_line.contains("••••") && !run.command_line.contains("hunter2"));
        assert!(
            h.app.view.task_inputs.is_none(),
            "typed values are dropped once used"
        );
        assert!(!h.app.view.status.contains("hunter2"));
    }

    #[test]
    fn a_group_asks_for_a_shared_input_once_and_every_task_sees_the_same_value() {
        let mut h = Harness::new();
        h.write_tasks(WITH_INPUTS);
        h.run("release");
        let ids: Vec<_> = h
            .app
            .view
            .task_inputs
            .as_ref()
            .unwrap()
            .prompts
            .iter()
            .map(|p| p.id.clone())
            .collect();
        assert_eq!(
            ids,
            ["env", "token"],
            "env is shared by two tasks but asked once"
        );
        answer(&mut h, "env", "prod");
        answer(&mut h, "token", "t0k");
        h.app.execute(Command::SubmitTaskInputs, &h.ctx);
        h.app.execute(Command::ConfirmTaskRun(false), &h.ctx);
        h.complete(0, 0);
        let launched = h.fake.launched.lock().unwrap().clone();
        let [deploy, smoke] = [&launched[0], &launched[1]];
        let lumen_task_core::Program::Process { args, .. } = &smoke.program else {
            panic!()
        };
        assert_eq!(args, &["prod"]);
        assert_eq!(deploy.label, "Deploy");
        let log = h.summary().log.text();
        assert!(
            !log.contains("t0k"),
            "the group log never shows the secret: {log}"
        );
        // Running again asks again: values are per run.
        h.complete(1, 0);
        h.run("release");
        assert!(h.app.view.task_inputs.is_some());
    }

    #[test]
    fn an_undeclared_input_makes_the_file_invalid_instead_of_running_with_a_blank() {
        let mut h = Harness::new();
        h.write_tasks(WITH_INPUTS);
        let path = crate::services::tasks::workspace_path(h.root.path());
        let text = std::fs::read_to_string(&path)
            .unwrap()
            .replace("${input:env}\"]\nsave", "${input:oops}\"]\nsave");
        std::fs::write(&path, text).unwrap();
        h.run("smoke");
        assert!(h.app.view.task_inputs.is_none() && h.fake.launched.lock().unwrap().is_empty());
        assert!(
            h.app.view.status.contains("not declared"),
            "{}",
            h.app.view.status
        );
    }

    const RUSTC_OUTPUT: &str = "warning: unused variable: `x`\n --> src/main.rs:3:9\n  |\nerror[E0425]: cannot find value `y`\n  --> src/lib.rs:10:5\n";

    #[test]
    fn matched_problems_are_collected_across_chunks_and_do_not_change_success() {
        let mut h = Harness::new();
        h.write_tasks(&group_file(
            &[("check", "problem_matcher = \"cargo\"")],
            "depends_on = [\"check\"]",
        ));
        h.run("check");
        // Split mid-line: the second chunk completes the location line.
        let (first, second) = RUSTC_OUTPUT.split_at(RUSTC_OUTPUT.find("src/lib").unwrap() + 4);
        say(&mut h, 0, first);
        h.poll_at(Instant::now());
        assert_eq!(
            h.run_at(0).problems.len(),
            1,
            "the first problem is complete already"
        );
        say(&mut h, 0, second);
        h.poll_at(Instant::now());
        let problems = &h.run_at(0).problems;
        assert_eq!(problems.len(), 2);
        assert_eq!(
            (
                problems[1].path.as_str(),
                problems[1].line,
                problems[1].column
            ),
            (h.run_at(0).cwd.join("src/lib.rs").to_str().unwrap(), 10, 5)
        );
        // Matching errors does not make the task fail: the exit code decides.
        h.complete(0, 0);
        assert_eq!(
            h.run_at(0).outcome(),
            Some(&RunOutcome::Succeeded(ExitReport::Code(0)))
        );
        assert!(
            h.app.view.status.contains("2 problems found"),
            "{}",
            h.app.view.status
        );
    }

    #[test]
    fn terminal_runs_are_matched_through_colour_codes() {
        let mut h = Harness::new();
        h.write_tasks(
            "\n[[tasks]]\nid = \"t\"\nlabel = \"T\"\ntype = \"shell\"\ncommand = \"make\"\nsave = \"none\"\nproblem_matcher = \"gcc\"\n",
        );
        h.run("t");
        assert!(h.run_at(0).is_pty());
        say(
            &mut h,
            0,
            "\x1b[1msrc/a.c:12:5:\x1b[0m \x1b[31merror:\x1b[0m expected ';'\r\n",
        );
        h.poll_at(Instant::now());
        assert_eq!(h.run_at(0).problems.len(), 1);
        assert_eq!(h.run_at(0).problems[0].message, "expected ';'");
    }

    #[test]
    fn a_rerun_replaces_its_own_problems_and_leaves_other_tasks_alone() {
        let mut h = Harness::new();
        h.write_tasks(&group_file(
            &[
                ("a", "problem_matcher = \"gcc\""),
                ("b", "problem_matcher = \"gcc\""),
            ],
            "depends_on = [\"a\"]",
        ));
        h.run("a");
        h.run("b");
        say(&mut h, 0, "a.c:1:1: error: first\n");
        say(&mut h, 1, "b.c:2:2: error: other\n");
        h.poll_at(Instant::now());
        h.complete(0, 1);
        h.complete(1, 1);
        h.run("a");
        say(&mut h, 2, "a.c:9:9: warning: second\n");
        h.poll_at(Instant::now());
        let runs = h.app.view.task_runs.runs();
        let a = runs.iter().find(|r| r.label == "A").unwrap();
        let b = runs.iter().find(|r| r.label == "B").unwrap();
        assert_eq!(
            a.problems.len(),
            1,
            "the old tab (and its problems) were replaced"
        );
        assert_eq!(a.problems[0].message, "second");
        assert_eq!(
            b.problems[0].message, "other",
            "another task's problems stay"
        );
    }

    #[test]
    fn problems_are_bounded_and_clear_only_touches_finished_runs() {
        let mut h = Harness::new();
        h.write_tasks(&group_file(
            &[
                ("a", "problem_matcher = \"gcc\""),
                ("b", "problem_matcher = \"gcc\""),
            ],
            "depends_on = [\"a\"]",
        ));
        h.run("a");
        let mut text = String::new();
        for n in 0..(MAX_PROBLEMS_PER_RUN + 20) {
            text.push_str(&format!("f.c:{}:1: error: e{n}\n", n + 1));
        }
        say(&mut h, 0, &text);
        for _ in 0..10 {
            h.poll_at(Instant::now());
        }
        assert_eq!(h.run_at(0).problems.len(), MAX_PROBLEMS_PER_RUN);
        assert_eq!(h.run_at(0).problems_dropped, 20);
        h.complete(0, 1);
        h.app.view.notices.deliver(0.0);
        let notice = h.app.view.notices.toasts(0.0)[0].clone();
        assert!(
            notice
                .detail
                .unwrap()
                .contains(&format!("{} problems", MAX_PROBLEMS_PER_RUN + 20))
        );
        assert_eq!(notice.actions[0].label, "Show");
        h.run("b");
        say(&mut h, 1, "b.c:1:1: error: live\n");
        h.poll_at(Instant::now());
        h.app.execute(Command::ClearTaskProblems, &h.ctx);
        let runs = h.app.view.task_runs.runs();
        assert!(
            runs.iter()
                .find(|r| r.label == "A")
                .unwrap()
                .problems
                .is_empty()
        );
        assert_eq!(
            runs.iter().find(|r| r.label == "B").unwrap().problems.len(),
            1,
            "running tasks keep theirs"
        );
    }

    #[test]
    fn a_background_task_keeps_its_newest_problems_and_clear_reaches_it_while_running() {
        let mut h = Harness::new();
        h.write_tasks(&format!(
            "\n[[tasks]]\nid = \"w\"\nlabel = \"W\"\ntype = \"process\"\ncommand = \"watch\"\nsave = \"none\"\nproblem_matcher = \"gcc\"\n{SERVICE}\n"
        ));
        h.trust_everything();
        h.run("w");
        let mut text = String::new();
        for n in 0..(MAX_PROBLEMS_PER_RUN + 5) {
            text.push_str(&format!("f.c:{}:1: error: e{n}\n", n + 1));
        }
        say(&mut h, 0, &text);
        for _ in 0..10 {
            h.poll_at(Instant::now());
        }
        let run = h.run_at(0);
        assert_eq!(run.problems.len(), MAX_PROBLEMS_PER_RUN);
        assert_eq!(
            run.problems.last().unwrap().message,
            format!("e{}", MAX_PROBLEMS_PER_RUN + 4)
        );
        assert_eq!(run.problems[0].message, "e5", "the oldest were forgotten");
        h.app.execute(Command::ClearTaskProblems, &h.ctx);
        assert!(h.run_at(0).problems.is_empty());
    }

    #[test]
    fn opening_a_task_problem_opens_the_file_at_its_line_and_column() {
        let mut h = Harness::new();
        let file = h.root.path().join("src.c");
        std::fs::write(&file, "one\ntwo three\nfour\n").unwrap();
        h.app
            .execute(Command::OpenTaskProblem(file.clone(), 2, 5), &h.ctx);
        assert_eq!(
            h.app.editor.active().unwrap().path.as_deref(),
            Some(file.as_path())
        );
        let (id, byte) = h.app.view.pending_goto.expect("a caret move is queued");
        assert_eq!(id, h.app.editor.active().unwrap().id);
        assert_eq!(
            &h.app.editor.active().unwrap().text[byte..byte + 5],
            "three"
        );
        // A missing file reports and moves nothing.
        h.app.view.pending_goto = None;
        h.app.execute(
            Command::OpenTaskProblem(h.root.path().join("nope.c"), 1, 1),
            &h.ctx,
        );
        assert!(h.app.view.pending_goto.is_none());
    }

    struct PickPath(Option<PathBuf>);

    impl crate::services::FileDialogs for PickPath {
        fn open_file(&self) -> Option<PathBuf> {
            None
        }
        fn open_folder(&self) -> Option<PathBuf> {
            None
        }
        fn save_as(&self, _name: &str) -> Option<PathBuf> {
            self.0.clone()
        }
    }

    #[test]
    fn saving_output_writes_what_was_retained_and_cancel_or_failure_changes_nothing() {
        let mut h = Harness::new();
        h.trust_everything();
        h.run("build");
        let id = h.run_at(0).id;
        say(&mut h, 0, "line one\nline two\n");
        h.poll_at(Instant::now());
        let target = h.root.path().join("out.txt");
        h.app.dialogs = Box::new(PickPath(None));
        h.app.execute(Command::SaveTaskOutput(id), &h.ctx);
        assert!(!target.exists(), "cancelling writes nothing");
        h.app.dialogs = Box::new(PickPath(Some(target.clone())));
        h.app.execute(Command::SaveTaskOutput(id), &h.ctx);
        assert_eq!(
            std::fs::read_to_string(&target).unwrap(),
            "line one\nline two\n"
        );
        assert!(h.app.view.status.contains("Saved task output"));
        // An unwritable destination is reported, not swallowed.
        h.app.dialogs = Box::new(PickPath(Some(h.root.path().join("missing-dir/out.txt"))));
        h.app.execute(Command::SaveTaskOutput(id), &h.ctx);
        assert!(
            h.app.view.status.contains("Could not save task output"),
            "{}",
            h.app.view.status
        );
    }

    #[test]
    fn recently_started_tasks_are_remembered_newest_first_and_bounded() {
        let mut h = Harness::new();
        h.trust_everything();
        h.run("build");
        h.finish(0, 0);
        h.poll_at(Instant::now());
        h.run("multi");
        h.finish(1, 0);
        h.poll_at(Instant::now());
        h.run("build");
        let recent: Vec<_> = h
            .app
            .view
            .task_runs
            .recent
            .iter()
            .map(|k| k.id.as_str())
            .collect();
        assert_eq!(
            recent,
            ["build", "multi"],
            "a repeat moves to the front without duplicating"
        );
        let mut runs = TaskRuns::default();
        for n in 0..25 {
            runs.note_started(&TaskKey::new(Scope::Workspace, format!("t{n}")));
        }
        assert_eq!(runs.recent.len(), 10);
        assert_eq!(runs.recent[0].id, "t24");
    }
}

#[cfg(test)]
mod problem_location_tests {
    use super::*;

    #[test]
    fn a_printed_path_falls_back_to_the_workspace_root_when_the_cwd_has_no_such_file() {
        let root = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(root.path().join("src")).unwrap();
        std::fs::create_dir_all(root.path().join("crate_a/src")).unwrap();
        std::fs::write(root.path().join("src/lib.rs"), "").unwrap();
        std::fs::write(root.path().join("crate_a/src/own.rs"), "").unwrap();
        let cwd = root.path().join("crate_a");
        let at = |printed: &str| locate_problem_file(printed, &cwd, Some(root.path()));
        assert_eq!(
            at("src/own.rs"),
            cwd.join("src/own.rs").display().to_string()
        );
        assert_eq!(
            at("src/lib.rs"),
            root.path().join("src/lib.rs").display().to_string()
        );
        assert_eq!(
            at("src/gone.rs"),
            cwd.join("src/gone.rs").display().to_string()
        );
        let absolute = std::env::temp_dir().join("abs_x.rs").display().to_string();
        assert_eq!(at(&absolute), absolute);
    }
}
