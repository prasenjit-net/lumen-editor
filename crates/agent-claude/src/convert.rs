//! Pure mappings between Claude Code stream-json and the common interface.

use std::path::PathBuf;

use lumen_agent_core::{
    AgentError, RequestToken,
    api::{
        ApprovalDecisionId, AuthState, ConfigChoice, ConfigOption, ConfigRevision, InputBlock,
        QuestionAnswer, SessionConfig,
    },
    event::{
        ApprovalChoice, ApprovalRequest, PlanReview, ProposedEdit, ProposedEditKind, Question,
        QuestionOption, QuestionRequest, RiskLevel, TurnOutcome, TypedAnswer, Usage,
        replacement_hunk,
    },
    model::{ToolCall, ToolKind},
};
use serde_json::{Value, json};

fn text<'a>(value: &'a Value, key: &str) -> Option<&'a str> {
    value.get(key).and_then(Value::as_str)
}

// ------------------------------------------------------------------- tools

pub fn tool_kind(name: &str) -> ToolKind {
    match name {
        "Bash" | "BashOutput" | "KillShell" => ToolKind::Command,
        "Edit" | "Write" | "MultiEdit" | "NotebookEdit" => ToolKind::FileEdit,
        "Read" | "NotebookRead" => ToolKind::Read,
        "Glob" | "Grep" | "WebSearch" => ToolKind::Search,
        "WebFetch" => ToolKind::Fetch,
        "ExitPlanMode" => ToolKind::Plan,
        _ => ToolKind::Other,
    }
}

/// The file a tool call is about, if its input names one.
pub fn tool_paths(input: &Value) -> Vec<PathBuf> {
    ["file_path", "path", "notebook_path"]
        .iter()
        .filter_map(|key| text(input, key))
        .map(PathBuf::from)
        .collect()
}

/// A short title: the tool name plus the most telling input.
pub fn tool_title(name: &str, input: &Value) -> String {
    if name == "AskUserQuestion" {
        return asked_title(input);
    }
    if name == "ExitPlanMode" {
        return match text(input, "plan").and_then(lumen_agent_core::plan_title) {
            Some(title) => format!("Proposed a plan: {title}"),
            None => "Proposed a plan".to_string(),
        };
    }
    let detail = match name {
        "Bash" => text(input, "command").map(str::to_string),
        "Glob" | "Grep" => text(input, "pattern").map(str::to_string),
        "WebFetch" => text(input, "url").map(str::to_string),
        "WebSearch" => text(input, "query").map(str::to_string),
        "Task" => text(input, "description").map(str::to_string),
        _ => tool_paths(input).first().map(|p| p.display().to_string()),
    };
    match detail {
        Some(detail) if !detail.is_empty() => {
            let one_line: String = detail
                .lines()
                .next()
                .unwrap_or_default()
                .chars()
                .take(160)
                .collect();
            format!("{name} {one_line}")
        }
        _ => name.to_string(),
    }
}

/// What a file tool would change, read from its input. Empty for other tools
/// and for inputs that do not say (a notebook cell, for example).
pub fn proposed_edits(name: &str, input: &Value) -> Vec<ProposedEdit> {
    let Some(path) = text(input, "file_path").map(PathBuf::from) else {
        return Vec::new();
    };
    let every = |edit: &Value| {
        edit.get("replace_all")
            .and_then(Value::as_bool)
            .unwrap_or(false)
    };
    let replacement = |edit: &Value| {
        Some(replacement_hunk(
            text(edit, "old_string")?,
            text(edit, "new_string")?,
        ))
    };
    let edit = match name {
        "Edit" => replacement(input).map(|diff| (every(input), diff)),
        "MultiEdit" => input
            .get("edits")
            .and_then(Value::as_array)
            .filter(|edits| !edits.is_empty())
            .and_then(|edits| {
                // All or nothing: a part that cannot be read must not go unseen.
                let hunks: Option<Vec<String>> = edits.iter().map(replacement).collect();
                Some((edits.iter().any(every), hunks?.join("\n")))
            }),
        "Write" => {
            return text(input, "content")
                .map(|content| ProposedEdit {
                    path,
                    kind: ProposedEditKind::Overwrite,
                    diff: replacement_hunk("", content),
                })
                .into_iter()
                .collect();
        }
        _ => None,
    };
    edit.map(|(every, diff)| ProposedEdit {
        path,
        kind: if every {
            ProposedEditKind::ModifyEvery
        } else {
            ProposedEditKind::Modify
        },
        diff,
    })
    .into_iter()
    .collect()
}

/// A patch the tool proposes, when its input carries one.
pub fn tool_patch(name: &str, input: &Value) -> Option<String> {
    // These tools change one file, which the tool call names already.
    let edit = proposed_edits(name, input).pop()?;
    (!edit.diff.is_empty()).then_some(edit.diff)
}

pub fn tool_call(name: &str, input: &Value, parent: Option<&str>) -> ToolCall {
    let mut call = ToolCall::new(tool_kind(name), tool_title(name, input));
    call.locations = tool_paths(input);
    call.patch = tool_patch(name, input);
    if call.kind == ToolKind::Plan {
        // The plan itself is what the transcript shows for it.
        call.preview = text(input, "plan").unwrap_or_default().to_string();
    }
    call.parent = parent.map(|id| lumen_agent_core::ItemId(id.to_string()));
    call
}

/// Text of a `tool_result` content (a string or an array of text blocks).
pub fn content_text(content: &Value) -> String {
    match content {
        Value::String(text) => text.clone(),
        Value::Array(blocks) => blocks
            .iter()
            .filter_map(|block| text(block, "text"))
            .collect::<Vec<_>>()
            .join("\n"),
        _ => String::new(),
    }
}

// -------------------------------------------------------------- turn results

pub fn turn_outcome(result: &Value, interrupt_requested: bool) -> TurnOutcome {
    let subtype = text(result, "subtype").unwrap_or_default();
    let is_error = result
        .get("is_error")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    // A failed run may carry its reasons in `errors` instead of `result`.
    let errors: Vec<&str> = result
        .get("errors")
        .and_then(Value::as_array)
        .map(|list| list.iter().filter_map(Value::as_str).collect())
        .unwrap_or_default();
    let message = text(result, "result")
        .map(str::to_string)
        .or_else(|| (!errors.is_empty()).then(|| errors.join("; ")));
    let status = result.get("api_error_status").and_then(Value::as_u64);
    match subtype {
        "success" if !is_error => TurnOutcome::Completed,
        _ if interrupt_requested && subtype == "error_during_execution" => TurnOutcome::Interrupted,
        _ => {
            let lower = message.clone().unwrap_or_default().to_lowercase();
            if status == Some(429) || lower.contains("rate limit") || lower.contains("usage limit")
            {
                TurnOutcome::Limited(message)
            } else if status == Some(401)
                || lower.contains("not logged in")
                || lower.contains("authentication")
            {
                TurnOutcome::Failed(AgentError::AuthenticationRequired)
            } else {
                TurnOutcome::Failed(AgentError::Provider {
                    message: message.map_or_else(
                        || format!("the turn ended with {subtype}"),
                        |m| {
                            if subtype.is_empty() || subtype == "success" {
                                m
                            } else {
                                format!("{m} ({subtype})")
                            }
                        },
                    ),
                })
            }
        }
    }
}

pub fn usage(result: &Value) -> Usage {
    let usage = result.get("usage");
    let number = |key: &str| usage.and_then(|u| u.get(key)).and_then(Value::as_u64);
    let input = number("input_tokens");
    let output = number("output_tokens");
    let cached = number("cache_read_input_tokens").unwrap_or(0)
        + number("cache_creation_input_tokens").unwrap_or(0);
    Usage {
        input_tokens: input.map(|i| i + cached),
        output_tokens: output,
        total_tokens: match (input, output) {
            (Some(i), Some(o)) => Some(i + cached + o),
            _ => None,
        },
        context_window: None,
    }
}

// ----------------------------------------------------------------- approvals

pub const ALLOW: &str = "allow";
pub const DENY: &str = "deny";
/// Approve a plan and let the agent edit files without asking.
pub const PLAN_ACCEPT_EDITS: &str = "plan_accept_edits";
/// Approve a plan; the agent still asks before each edit.
pub const PLAN_APPROVE: &str = "plan_approve";
/// Leave the plan unapproved; the agent keeps planning.
pub const PLAN_KEEP: &str = "plan_keep";

/// The permission mode a plan decision switches to, in Claude Code's terms.
pub fn plan_mode(decision: &str) -> Option<&'static str> {
    match decision {
        PLAN_ACCEPT_EDITS => Some("acceptEdits"),
        PLAN_APPROVE => Some("default"),
        _ => None,
    }
}

pub fn approval_request(request: &Value, token: RequestToken) -> Option<ApprovalRequest> {
    let tool = text(request, "tool_name")?;
    let input = request.get("input").cloned().unwrap_or(Value::Null);
    let summary = text(request, "description")
        .filter(|d| !d.is_empty())
        .map(|d| format!("{tool}: {d}"))
        .unwrap_or_else(|| format!("Use {tool}"));
    let choice =
        |id: &str, label: &str, scope: &str, allows: bool, risk: RiskLevel| ApprovalChoice {
            id: ApprovalDecisionId(id.into()),
            label: label.into(),
            scope: scope.into(),
            allows,
            risk,
        };
    if tool == "ExitPlanMode" {
        return Some(ApprovalRequest {
            token,
            summary: "Plan ready for review".into(),
            command: None,
            paths: Vec::new(),
            choices: vec![
                choice(
                    PLAN_ACCEPT_EDITS,
                    "Approve and accept edits",
                    "the plan; the agent then edits files without asking",
                    true,
                    RiskLevel::Medium,
                ),
                choice(
                    PLAN_APPROVE,
                    "Approve",
                    "the plan; the agent asks before each edit",
                    true,
                    RiskLevel::Low,
                ),
                choice(
                    PLAN_KEEP,
                    "Keep planning",
                    "the plan stays unapproved and the agent keeps planning",
                    false,
                    RiskLevel::Low,
                ),
            ],
            edits: Vec::new(),
            plan: Some(PlanReview {
                text: text(&input, "plan").unwrap_or_default().to_string(),
                file: text(&input, "planFilePath")
                    .filter(|path| !path.is_empty())
                    .map(PathBuf::from),
            }),
        });
    }
    Some(ApprovalRequest {
        token,
        summary,
        command: (tool == "Bash")
            .then(|| text(&input, "command").map(str::to_string))
            .flatten(),
        paths: tool_paths(&input),
        choices: vec![
            choice(
                ALLOW,
                "Allow once",
                "this tool call only",
                true,
                RiskLevel::Medium,
            ),
            choice(
                DENY,
                "Deny",
                "this tool call; the agent continues",
                false,
                RiskLevel::Low,
            ),
        ],
        edits: proposed_edits(tool, &input),
        plan: None,
    })
}

// --------------------------------------------------------------- questions

/// An `AskUserQuestion` input as questions. Claude always accepts an answer
/// in the user's own words, and matches answers by the question text, which is
/// used as the id. `None` when there is no question to show.
pub fn question_request(input: &Value, token: RequestToken) -> Option<QuestionRequest> {
    let list = input.get("questions").and_then(Value::as_array)?;
    let mut questions = Vec::with_capacity(list.len());
    for question in list {
        let prompt = text(question, "question").filter(|q| !q.trim().is_empty())?;
        questions.push(Question {
            id: prompt.to_string(),
            header: text(question, "header").unwrap_or_default().to_string(),
            prompt: prompt.to_string(),
            options: question
                .get("options")
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
                .filter_map(|option| {
                    Some(QuestionOption {
                        label: text(option, "label")?.to_string(),
                        description: text(option, "description").unwrap_or_default().to_string(),
                    })
                })
                .collect(),
            multiple: question
                .get("multiSelect")
                .and_then(Value::as_bool)
                .unwrap_or(false),
            typed: TypedAnswer::Text,
        });
    }
    (!questions.is_empty()).then_some(QuestionRequest { token, questions })
}

/// The tool input to allow an `AskUserQuestion` with: the original input plus
/// `answers`, keyed by question text. A multiple-choice answer is a list of
/// labels (and any typed words); a single answer is one string.
pub fn answered(input: &Value, answers: &[QuestionAnswer]) -> Value {
    let questions = input
        .get("questions")
        .and_then(Value::as_array)
        .map(Vec::as_slice)
        .unwrap_or_default();
    let mut map = serde_json::Map::new();
    for (question, answer) in questions.iter().zip(answers) {
        let Some(prompt) = text(question, "question") else {
            continue;
        };
        let values = answer.values();
        let multiple = question
            .get("multiSelect")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        let value = if multiple {
            json!(values)
        } else {
            json!(values.join(", "))
        };
        map.insert(prompt.to_string(), value);
    }
    let mut updated = match input {
        Value::Object(fields) => fields.clone(),
        _ => serde_json::Map::new(),
    };
    updated.insert("answers".into(), Value::Object(map));
    Value::Object(updated)
}

/// "Asked: Output, Access" from the questions' headers.
fn asked_title(input: &Value) -> String {
    let questions = input
        .get("questions")
        .and_then(Value::as_array)
        .map(Vec::as_slice)
        .unwrap_or_default();
    let headers: Vec<&str> = questions
        .iter()
        .filter_map(|q| text(q, "header"))
        .filter(|h| !h.trim().is_empty())
        .collect();
    match (headers.is_empty(), questions.len()) {
        (false, _) => format!("Asked: {}", headers.join(", ")),
        (true, 1) => "Asked a question".to_string(),
        (true, count) => format!("Asked {count} questions"),
    }
}

// ------------------------------------------------------------------ config

pub const MODELS: [(&str, &str); 5] = [
    ("default", "Default"),
    ("fable", "Fable"),
    ("opus", "Opus"),
    ("sonnet", "Sonnet"),
    ("haiku", "Haiku"),
];

/// Reasoning effort levels the CLI accepts with `--effort`; `default` passes none.
pub const EFFORTS: [(&str, &str); 6] = [
    ("default", "Default"),
    ("low", "Low"),
    ("medium", "Medium"),
    ("high", "High"),
    ("xhigh", "Extra high"),
    ("max", "Max"),
];

/// The permission modes offered. `bypassPermissions` is deliberately absent: it
/// would let the agent act without any approval, so it stays a deliberate
/// choice in Claude Code itself.
pub const MODES: [(&str, &str); 5] = [
    ("manual", "Ask before each action"),
    ("acceptEdits", "Accept edits"),
    ("plan", "Plan only"),
    ("auto", "Auto"),
    ("dontAsk", "Don't ask"),
];

pub const DEFAULT_MODE: &str = "manual";

/// A permission mode Claude Code reports, as Lumen names it: Claude Code's
/// `default` is the mode Lumen calls `manual`.
pub fn lumen_mode(mode: &str) -> &str {
    match mode {
        "default" => DEFAULT_MODE,
        other => other,
    }
}

/// The user's choices for a session; `default` means "let Claude Code decide".
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Prefs {
    pub model: String,
    pub effort: String,
    pub mode: String,
}

impl Default for Prefs {
    fn default() -> Self {
        Self {
            model: "default".into(),
            effort: "default".into(),
            mode: DEFAULT_MODE.into(),
        }
    }
}

pub fn session_config(revision: u64, prefs: &Prefs) -> SessionConfig {
    let choices = |pairs: &[(&str, &str)]| -> Vec<ConfigChoice> {
        pairs
            .iter()
            .map(|(v, l)| ConfigChoice::new(*v, *l))
            .collect()
    };
    SessionConfig {
        revision: ConfigRevision(revision),
        options: vec![
            ConfigOption::select(
                "model",
                "Model",
                "Used from the next message: the session restarts with it.",
                choices(&MODELS),
                prefs.model.clone(),
            )
            .with_default("default"),
            ConfigOption::select(
                "effort",
                "Effort",
                "How much reasoning to spend. Default lets the model choose.",
                choices(&EFFORTS),
                prefs.effort.clone(),
            )
            .with_default("default"),
            ConfigOption::select(
                "permission_mode",
                "Permissions",
                "Whether the agent asks before editing files or running commands.",
                choices(&MODES),
                prefs.mode.clone(),
            )
            .with_default(DEFAULT_MODE),
        ],
    }
}

/// What the running process reported about itself in its `init` message, as
/// `(model, permission mode)`. Used to show the effective value next to the
/// requested one; either can be missing.
pub fn init_report(init: &Value) -> (Option<String>, Option<String>) {
    (
        text(init, "model").map(str::to_string),
        text(init, "permissionMode").map(str::to_string),
    )
}

// ------------------------------------------------------------- input & auth

pub fn input_blocks(blocks: &[InputBlock]) -> Result<Vec<Value>, AgentError> {
    let mut out = Vec::with_capacity(blocks.len());
    for block in blocks {
        match block {
            InputBlock::Text(text) => out.push(json!({"type": "text", "text": text})),
            // `@path` is Claude Code's own file mention syntax.
            InputBlock::FileReference { path } => {
                out.push(json!({"type": "text", "text": format!("@{}", path.display())}))
            }
            InputBlock::TextSnapshot {
                origin,
                revision,
                text,
            }
            | InputBlock::SelectionSnapshot {
                origin,
                revision,
                text,
            } => {
                let kind = if matches!(block, InputBlock::TextSnapshot { .. }) {
                    "File"
                } else {
                    "Selection"
                };
                let rev = revision
                    .map(|r| format!(" (editor revision {r})"))
                    .unwrap_or_default();
                out.push(json!({"type": "text", "text": format!(
                    "{kind} from the editor: {origin}{rev}. This is context only and may be unsaved.\n```\n{text}\n```")}));
            }
            InputBlock::Image { media_type, bytes } => {
                if bytes.is_empty() {
                    return Err(AgentError::Unsupported {
                        reason: "an image attachment is empty".into(),
                    });
                }
                out.push(json!({"type": "image", "source": {
                    "type": "base64", "media_type": media_type, "data": base64(bytes)}}));
            }
        }
    }
    Ok(out)
}

/// Standard padded base64 (the only encoding the image source accepts).
fn base64(bytes: &[u8]) -> String {
    const ALPHABET: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(bytes.len().div_ceil(3) * 4);
    for chunk in bytes.chunks(3) {
        let n = chunk
            .iter()
            .enumerate()
            .fold(0u32, |acc, (i, b)| acc | (u32::from(*b) << (16 - 8 * i)));
        for i in 0..4 {
            if i <= chunk.len() {
                out.push(ALPHABET[(n >> (18 - 6 * i) & 63) as usize] as char);
            } else {
                out.push('=');
            }
        }
    }
    out
}

/// `claude auth status` JSON, reduced to a label that is safe to show (no e-mail).
pub fn auth_state(status: &Value) -> AuthState {
    match status.get("loggedIn").and_then(Value::as_bool) {
        Some(true) => {
            let label = match text(status, "authMethod") {
                Some("claude.ai") => "Claude account".to_string(),
                Some("apiKey") | Some("api_key") => "API key".to_string(),
                Some(other) => other.to_string(),
                None => "signed in".to_string(),
            };
            AuthState::SignedIn { label }
        }
        Some(false) => AuthState::SignedOut,
        None => AuthState::Unknown,
    }
}

/// `2.1.212 (Claude Code)` -> `2.1.212`.
pub fn parse_version(output: &str) -> Option<String> {
    let first = output.split_whitespace().next()?;
    first
        .chars()
        .next()
        .is_some_and(|c| c.is_ascii_digit())
        .then(|| first.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    use lumen_agent_core::{ProfileId, ProviderId, RuntimeGeneration, SessionId, TurnId};

    fn token() -> RequestToken {
        RequestToken {
            provider: ProviderId::Claude,
            profile: ProfileId::default_profile(),
            session: SessionId(1),
            turn: TurnId("turn-1".into()),
            generation: RuntimeGeneration(1),
            native: "req".into(),
        }
    }

    #[test]
    fn tools_get_a_kind_a_one_line_title_locations_and_a_patch() {
        let write = json!({"file_path": "/w/note.txt", "content": "hi\nthere"});
        let call = tool_call("Write", &write, Some("toolu_parent"));
        assert_eq!(call.kind, ToolKind::FileEdit);
        assert_eq!(call.title, "Write /w/note.txt");
        assert_eq!(call.locations, vec![PathBuf::from("/w/note.txt")]);
        assert_eq!(call.patch.as_deref(), Some("@@\n+hi\n+there"));
        assert_eq!(call.parent.as_ref().unwrap().0, "toolu_parent");
        let edit = tool_call(
            "Edit",
            &json!({"file_path": "a", "old_string": "x\ny", "new_string": "z"}),
            None,
        );
        assert_eq!(edit.patch.as_deref(), Some("@@\n-x\n-y\n+z"));
        let bash = tool_call(
            "Bash",
            &json!({"command": "cargo build\n&& echo done"}),
            None,
        );
        assert_eq!(
            (bash.kind, bash.title.as_str()),
            (ToolKind::Command, "Bash cargo build")
        );
        assert_eq!(tool_title("Grep", &json!({"pattern": "TODO"})), "Grep TODO");
        assert_eq!(tool_title("Mystery", &json!({})), "Mystery");
        assert_eq!(tool_kind("WebFetch"), ToolKind::Fetch);
        assert!(tool_title("Bash", &json!({"command": "x".repeat(500)})).len() < 200);
    }

    #[test]
    fn asking_reads_as_what_was_asked() {
        let ask =
            |questions: Value| tool_title("AskUserQuestion", &json!({ "questions": questions }));
        assert_eq!(
            ask(
                json!([{"question": "a?", "header": "Output"}, {"question": "b?", "header": "Access"}])
            ),
            "Asked: Output, Access"
        );
        assert_eq!(ask(json!([{"question": "a?"}])), "Asked a question");
        assert_eq!(
            ask(json!([{"question": "a?"}, {"question": "b?", "header": " "}])),
            "Asked 2 questions"
        );
    }

    #[test]
    fn tool_result_content_may_be_text_or_blocks() {
        assert_eq!(
            content_text(&json!("Denied by the spike client.")),
            "Denied by the spike client."
        );
        assert_eq!(
            content_text(
                &json!([{"type": "text", "text": "a"}, {"type": "image"}, {"type": "text", "text": "b"}])
            ),
            "a\nb"
        );
        assert_eq!(content_text(&Value::Null), "");
    }

    #[test]
    fn results_map_to_completed_interrupted_limited_and_failed() {
        assert_eq!(
            turn_outcome(&json!({"subtype": "success", "is_error": false}), false),
            TurnOutcome::Completed
        );
        let interrupted = json!({"subtype": "error_during_execution", "is_error": true});
        assert_eq!(turn_outcome(&interrupted, true), TurnOutcome::Interrupted);
        assert!(
            matches!(
                turn_outcome(&interrupted, false),
                TurnOutcome::Failed(AgentError::Provider { .. })
            ),
            "an unrequested error is a failure"
        );
        let limited = json!({"subtype": "success", "is_error": true, "api_error_status": 429, "result": "Rate limit reached"});
        assert!(
            matches!(turn_outcome(&limited, false), TurnOutcome::Limited(Some(m)) if m.contains("Rate limit"))
        );
        let auth = json!({"subtype": "success", "is_error": true, "result": "Not logged in · Please run /login"});
        assert_eq!(
            turn_outcome(&auth, false),
            TurnOutcome::Failed(AgentError::AuthenticationRequired)
        );
        let max_turns = turn_outcome(
            &json!({"subtype": "error_max_turns", "is_error": true}),
            false,
        );
        assert!(
            matches!(max_turns, TurnOutcome::Failed(AgentError::Provider { message }) if message.contains("error_max_turns"))
        );
    }

    #[test]
    fn usage_counts_cached_input_and_stays_unknown_when_absent() {
        let u = usage(
            &json!({"usage": {"input_tokens": 2, "cache_read_input_tokens": 21521, "cache_creation_input_tokens": 9870, "output_tokens": 166}}),
        );
        assert_eq!(
            (u.input_tokens, u.output_tokens, u.total_tokens),
            (Some(31393), Some(166), Some(31559))
        );
        assert_eq!(usage(&json!({})), Usage::default());
    }

    #[test]
    fn an_edit_request_says_what_would_change_or_nothing_at_all() {
        let ask = |tool: &str, input: Value| {
            approval_request(&json!({"tool_name": tool, "input": input}), token())
                .unwrap()
                .edits
        };
        let edits = ask(
            "Edit",
            json!({"file_path": "/w/q.sql", "old_string": "-- old", "new_string": "-- new\nselect"}),
        );
        assert_eq!(edits.len(), 1);
        assert_eq!(edits[0].kind, ProposedEditKind::Modify);
        assert_eq!(edits[0].diff, "@@\n--- old\n+-- new\n+select");
        let every = ask(
            "Edit",
            json!({"file_path": "/w/a", "old_string": "a", "new_string": "b", "replace_all": true}),
        );
        assert_eq!(every[0].kind, ProposedEditKind::ModifyEvery);
        let write = ask("Write", json!({"file_path": "/w/a", "content": "hi"}));
        assert_eq!(
            (&write[0].kind, write[0].diff.as_str()),
            (&ProposedEditKind::Overwrite, "@@\n+hi")
        );
        let several = json!({"file_path": "/w/a", "edits": [
            {"old_string": "a", "new_string": "b"}, {"old_string": "c", "new_string": "d"}]});
        assert_eq!(ask("MultiEdit", several)[0].diff, "@@\n-a\n+b\n@@\n-c\n+d");
        // A part that cannot be read would go unseen, so none of it is shown.
        let unreadable = json!({"file_path": "/w/a", "edits": [
            {"old_string": "a", "new_string": "b"}, {"old_string": "c"}]});
        assert!(ask("MultiEdit", unreadable).is_empty());
        let cell = json!({"notebook_path": "/w/n.ipynb", "new_source": "x"});
        assert!(ask("NotebookEdit", cell).is_empty());
    }

    #[test]
    fn permission_requests_offer_only_allow_once_and_deny() {
        let request = json!({"subtype": "can_use_tool", "tool_name": "Bash", "input": {"command": "rm -rf build"},
            "description": "Remove the build directory", "permission_suggestions": [{"type": "setMode", "mode": "acceptEdits"}]});
        let approval = approval_request(&request, token()).unwrap();
        assert_eq!(approval.summary, "Bash: Remove the build directory");
        assert_eq!(approval.command.as_deref(), Some("rm -rf build"));
        assert_eq!(
            approval
                .choices
                .iter()
                .map(|c| c.id.0.as_str())
                .collect::<Vec<_>>(),
            [ALLOW, DENY]
        );
        assert!(approval.choices[0].allows && !approval.choices[1].allows);
        assert!(approval.edits.is_empty());
        let write = approval_request(
            &json!({"tool_name": "Write", "input": {"file_path": "/w/a"}}),
            token(),
        )
        .unwrap();
        assert_eq!(
            (write.summary.as_str(), write.command, write.paths),
            ("Use Write", None, vec![PathBuf::from("/w/a")])
        );
        assert!(approval_request(&json!({"subtype": "can_use_tool"}), token()).is_none());
    }

    #[test]
    fn base64_matches_the_standard_vectors() {
        assert_eq!(base64(b""), "");
        assert_eq!(base64(b"f"), "Zg==");
        assert_eq!(base64(b"fo"), "Zm8=");
        assert_eq!(base64(b"foo"), "Zm9v");
        assert_eq!(base64(b"foob"), "Zm9vYg==");
    }

    #[test]
    fn input_blocks_become_content_and_empty_images_fail_before_sending() {
        let blocks = input_blocks(&[
            InputBlock::Text("hi".into()),
            InputBlock::FileReference {
                path: "/w/a.rs".into(),
            },
            InputBlock::TextSnapshot {
                origin: "a.rs".into(),
                revision: None,
                text: "fn x() {}".into(),
            },
        ])
        .unwrap();
        assert_eq!(blocks[0], json!({"type": "text", "text": "hi"}));
        assert_eq!(blocks[1], json!({"type": "text", "text": "@/w/a.rs"}));
        let snap = blocks[2]["text"].as_str().unwrap();
        assert!(
            snap.contains("File from the editor: a.rs.")
                && snap.contains("may be unsaved")
                && snap.contains("fn x() {}")
        );
        let image = input_blocks(&[InputBlock::Image {
            media_type: "image/png".into(),
            bytes: b"foo".to_vec(),
        }])
        .unwrap();
        assert_eq!(
            image[0],
            json!({"type": "image", "source": {
                "type": "base64", "media_type": "image/png", "data": "Zm9v"}})
        );
        assert!(matches!(
            input_blocks(&[InputBlock::Image {
                media_type: "image/png".into(),
                bytes: vec![]
            }]),
            Err(AgentError::Unsupported { .. })
        ));
    }

    #[test]
    fn auth_and_version_parsing_never_expose_the_email() {
        let status =
            json!({"loggedIn": true, "authMethod": "claude.ai", "email": "me@example.com"});
        assert_eq!(
            auth_state(&status),
            AuthState::SignedIn {
                label: "Claude account".into()
            }
        );
        assert_eq!(
            auth_state(&json!({"loggedIn": false})),
            AuthState::SignedOut
        );
        assert_eq!(auth_state(&json!({})), AuthState::Unknown);
        assert_eq!(
            parse_version("2.1.212 (Claude Code)\n"),
            Some("2.1.212".into())
        );
        assert_eq!(parse_version("error: not found"), None);
        assert_eq!(parse_version(""), None);
    }

    #[test]
    fn config_offers_models_and_permission_modes_without_bypass() {
        let prefs = Prefs {
            model: "sonnet".into(),
            mode: "plan".into(),
            ..Prefs::default()
        };
        let config = session_config(2, &prefs);
        assert_eq!(config.revision, ConfigRevision(2));
        assert_eq!(config.get("model").unwrap().current, "sonnet");
        assert_eq!(config.get("effort").unwrap().current, "default");
        let modes: Vec<_> = config
            .get("permission_mode")
            .unwrap()
            .choices
            .iter()
            .map(|c| c.value.as_str())
            .collect();
        assert_eq!(modes, ["manual", "acceptEdits", "plan", "auto", "dontAsk"]);
        assert!(!modes.contains(&"bypassPermissions"));
    }
}
