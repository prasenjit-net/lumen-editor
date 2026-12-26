//! "Ask to fix": a failed task or test run described in the message box of the
//! agent, for you to read, change and send. Nothing is sent from here.
use super::{
    LumenApp,
    task_runs::{RunId, TaskRun},
};
use eframe::egui;

/// Failed tests described one by one; more are only counted.
const MAX_FAILURES: usize = 10;
/// Lines and bytes kept from the end of the output.
const MAX_LINES: usize = 60;
const MAX_BYTES: usize = 6_000;

/// The end of `text`: whole lines, within both limits.
fn tail(text: &str) -> String {
    let mut kept = Vec::new();
    let mut bytes = 0;
    for line in text.trim_end().lines().rev().take(MAX_LINES) {
        bytes += line.len() + 1;
        if bytes > MAX_BYTES && !kept.is_empty() {
            break;
        }
        kept.push(line.trim_end());
    }
    kept.reverse();
    let mut text = kept.join("\n");
    if text.len() > MAX_BYTES {
        // One very long line: keep its end.
        let mut start = text.len() - MAX_BYTES;
        while !text.is_char_boundary(start) {
            start += 1;
        }
        text.drain(..start);
    }
    text
}

/// A Markdown fence longer than any run of backticks in `text`.
fn fenced(text: &str) -> String {
    let longest = text
        .split(|c| c != '`')
        .map(str::len)
        .max()
        .unwrap_or_default();
    let fence = "`".repeat(longest.max(2) + 1);
    format!("{fence}\n{text}\n{fence}")
}

/// What to ask about a run that failed; `None` when it did not.
pub(crate) fn fix_prompt(run: &TaskRun) -> Option<String> {
    let outcome = run.outcome()?;
    if !run.failed() {
        return None;
    }
    let failures = run.tests.failures();
    let failed = run.tests.counts().failed;
    if failures.is_empty() {
        let mut text = format!(
            "The task \"{}\" failed ({}). Find the cause and fix it.\n\nCommand:\n{}",
            run.label,
            outcome.summary(),
            fenced(&run.command_line)
        );
        let output = tail(&run.output_text());
        if !output.is_empty() {
            text.push_str(&format!("\n\nEnd of its output:\n{}", fenced(&output)));
        }
        return Some(text);
    }
    let noun = if failed == 1 { "test" } else { "tests" };
    let mut text = format!(
        "{failed} {noun} failed. Find the cause and fix it.\n\nCommand:\n{}",
        fenced(&run.command_line)
    );
    for failure in failures.iter().take(MAX_FAILURES) {
        text.push_str(&format!("\n\n{}", failure.name));
        if let Some(at) = &failure.location {
            text.push_str(&format!(" at {}:{}", at.path, at.line));
        }
        if !failure.message.trim().is_empty() {
            text.push_str(&format!("\n{}", fenced(&tail(&failure.message))));
        }
    }
    let more = failed.saturating_sub(MAX_FAILURES.min(failures.len()));
    if more > 0 {
        text.push_str(&format!("\n\nAnd {more} more."));
    }
    Some(text)
}

impl super::view_state::ViewState {
    /// Whether an agent can be asked about a failure at all.
    pub(crate) fn can_ask_agent(&self) -> bool {
        self.settings.boolean("agent.enabled") && self.native_agents.is_some()
    }
}

impl LumenApp {
    /// Describe a failed run in the current chat's message box, or in a new
    /// chat's when there is none. What is already written there stays above it.
    pub(super) fn ask_to_fix(&mut self, id: RunId, ctx: &egui::Context) {
        if !self.view.can_ask_agent() {
            self.view.status = "Coding agents are turned off in Settings (agent.enabled)".into();
            return;
        }
        let Some(prompt) = self.view.task_runs.get(id).and_then(fix_prompt) else {
            self.view.status = "There is no failure to ask about any more".into();
            return;
        };
        let provider = self.view.agent_panel.active_provider();
        match self.resolve_provider_session(provider) {
            Some(session) => self.open_chat(session, ctx),
            None => self.native_new_session(provider, ctx),
        }
        self.view.agents.open = true;
        let Some(session) = self.view.agent_panel.current(provider) else {
            // Not installed: the panel now says how to install it.
            return;
        };
        let draft = self.view.agent_panel.draft_mut(session);
        if !draft.trim().is_empty() {
            draft.truncate(draft.trim_end().len());
            draft.push_str("\n\n");
        }
        draft.push_str(&prompt);
        self.view.agent_panel.request_composer_focus();
        self.view.status = "Read the message, then send it".into();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_end_of_the_output_is_kept_in_whole_lines_within_the_limits() {
        let long: String = (0..500).map(|n| format!("line {n}\n")).collect();
        let kept = tail(&long);
        assert_eq!(kept.lines().count(), MAX_LINES);
        assert!(kept.starts_with("line 440") && kept.ends_with("line 499"));
        assert_eq!(tail(&"é".repeat(9_000)).len(), MAX_BYTES);
        assert_eq!(tail("a  \n\n"), "a");
    }

    #[test]
    fn output_with_backticks_cannot_close_its_own_fence() {
        assert_eq!(fenced("plain"), "```\nplain\n```");
        assert_eq!(fenced("```\nx\n```"), "````\n```\nx\n```\n````");
    }
}
