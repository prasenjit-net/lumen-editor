//! Pure mappings between Codex app-server JSON and the common interface. No I/O
//! and no state: everything here is testable with plain JSON.

use std::path::PathBuf;

use lumen_agent_core::{
    AgentError, ItemId, NativeSessionRef, ProfileId, ProviderId, RequestToken, TurnId,
    api::{
        ApprovalDecisionId, AuthState, ConfigChoice, ConfigOption, ConfigPatch, ConfigRevision,
        InputBlock, SessionConfig, SessionSummary,
    },
    event::{
        AgentEvent, ApprovalChoice, ApprovalRequest, FileChange, FileChangeKind, ProposedEdit,
        ProposedEditKind, Question, QuestionOption, QuestionRequest, RiskLevel, TurnOutcome,
        TypedAnswer, Usage, combined_patch, replacement_hunk,
    },
    model::{
        ItemKind, MessagePhase, PlanEntry, PlanStatus, ToolCall, ToolKind, ToolStatus,
        TranscriptItem,
    },
};
use serde_json::{Value, json};

fn text<'a>(value: &'a Value, key: &str) -> Option<&'a str> {
    value.get(key).and_then(Value::as_str)
}

// ---------------------------------------------------------------- sessions

pub fn native_ref(profile: &ProfileId, thread_id: &str) -> NativeSessionRef {
    NativeSessionRef {
        provider: ProviderId::Codex,
        profile: profile.clone(),
        id: thread_id.to_string(),
    }
}

/// A `thread` object from `thread/list` or `thread/read`.
pub fn thread_summary(thread: &Value, profile: &ProfileId) -> Option<SessionSummary> {
    let id = text(thread, "id")?;
    let title = text(thread, "name")
        .filter(|name| !name.is_empty())
        .or_else(|| text(thread, "preview").filter(|preview| !preview.is_empty()))
        .map(str::to_string);
    Some(SessionSummary {
        native: native_ref(profile, id),
        title,
        workspace: text(thread, "cwd").map(PathBuf::from),
        last_activity: thread.get("updatedAt").and_then(Value::as_u64),
        archived: false,
    })
}

// ------------------------------------------------------------------- items

fn message_phase(item: &Value) -> MessagePhase {
    match text(item, "phase") {
        Some("commentary") => MessagePhase::Commentary,
        _ => MessagePhase::Final,
    }
}

fn tool_status(status: Option<&str>) -> ToolStatus {
    match status {
        Some("completed") => ToolStatus::Completed,
        Some("failed") => ToolStatus::Failed,
        Some("declined") => ToolStatus::Declined,
        Some("inProgress") => ToolStatus::Running,
        _ => ToolStatus::Running,
    }
}

fn change_kind(change: &Value) -> FileChangeKind {
    match change
        .get("kind")
        .and_then(|kind| kind.get("type"))
        .and_then(Value::as_str)
    {
        Some("add") => FileChangeKind::Created,
        Some("delete") => FileChangeKind::Deleted,
        _ => FileChangeKind::Modified,
    }
}

/// The tool shown for an item, for item types that are tool-like.
pub fn tool_call(item: &Value) -> Option<ToolCall> {
    match text(item, "type")? {
        "commandExecution" => {
            let mut call = ToolCall::new(
                ToolKind::Command,
                text(item, "command").unwrap_or("command"),
            );
            call.status = tool_status(text(item, "status"));
            call.exit_code = item
                .get("exitCode")
                .and_then(Value::as_i64)
                .map(|c| c as i32);
            if let Some(output) = text(item, "aggregatedOutput") {
                call.preview = output.to_string();
            }
            if let Some(cwd) = text(item, "cwd") {
                call.locations = vec![PathBuf::from(cwd)];
            }
            Some(call)
        }
        "fileChange" => {
            let changes = item.get("changes").and_then(Value::as_array);
            let mut call = ToolCall::new(ToolKind::FileEdit, "Edit files");
            call.status = tool_status(text(item, "status"));
            call.locations = changes
                .into_iter()
                .flatten()
                .filter_map(|change| text(change, "path").map(PathBuf::from))
                .collect();
            call.patch = combined_patch(&proposed_edits(item));
            Some(call)
        }
        "mcpToolCall" | "dynamicToolCall" => {
            let name = text(item, "tool")
                .or_else(|| text(item, "name"))
                .unwrap_or("tool");
            let mut call = ToolCall::new(ToolKind::Other, name);
            call.status = tool_status(text(item, "status"));
            Some(call)
        }
        "webSearch" => Some(ToolCall::new(
            ToolKind::Search,
            text(item, "query").unwrap_or("web search"),
        )),
        _ => None,
    }
}

/// The files a `fileChange` item changes. For a new or deleted file Codex sends
/// the file's text as it is, and hunks for any other; both become hunks here.
pub fn proposed_edits(item: &Value) -> Vec<ProposedEdit> {
    item.get("changes")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(|change| {
            let diff = text(change, "diff").unwrap_or_default();
            let moved = change
                .get("kind")
                .and_then(|kind| kind.get("move_path"))
                .and_then(Value::as_str);
            let (kind, diff) = match (change_kind(change), moved) {
                (FileChangeKind::Created, _) => {
                    (ProposedEditKind::Create, replacement_hunk("", diff))
                }
                (FileChangeKind::Deleted, _) => {
                    (ProposedEditKind::Delete, replacement_hunk(diff, ""))
                }
                (FileChangeKind::Modified, None) => (ProposedEditKind::Modify, diff.to_string()),
                (FileChangeKind::Modified, Some(to)) => {
                    // Codex repeats the new path after the hunks.
                    let told = format!("\n\nMoved to: {to}");
                    let hunks = diff.strip_suffix(told.as_str()).unwrap_or(diff);
                    (ProposedEditKind::MoveTo(to.into()), hunks.to_string())
                }
            };
            Some(ProposedEdit {
                path: PathBuf::from(text(change, "path")?),
                kind,
                diff,
            })
        })
        .collect()
}

/// File changes a completed `fileChange` item reports.
pub fn file_changes(item: &Value, applied: bool) -> Vec<FileChange> {
    item.get("changes")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(|change| {
            Some(FileChange {
                path: PathBuf::from(text(change, "path")?),
                kind: change_kind(change),
                applied,
            })
        })
        .collect()
}

fn user_text(item: &Value) -> String {
    item.get("content")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(|block| text(block, "text"))
        .collect::<Vec<_>>()
        .join("\n")
}

/// A finished item as a transcript record (history reads), or `None` for item
/// kinds that are not part of the visible transcript (reasoning, hooks, ...).
pub fn transcript_item(item: &Value, turn: &TurnId) -> Option<TranscriptItem> {
    let id = ItemId(text(item, "id")?.to_string());
    let kind = match text(item, "type")? {
        "userMessage" => ItemKind::User(user_text(item)),
        "agentMessage" => ItemKind::Agent {
            text: text(item, "text").unwrap_or_default().to_string(),
            phase: message_phase(item),
            finished: true,
        },
        "plan" => ItemKind::Plan(plan_from_text(text(item, "text").unwrap_or_default())),
        _ => ItemKind::Tool(tool_call(item)?),
    };
    Some(TranscriptItem {
        id,
        turn: Some(turn.clone()),
        kind,
    })
}

fn plan_from_text(plan: &str) -> Vec<PlanEntry> {
    plan.lines()
        .filter(|line| !line.trim().is_empty())
        .map(|line| PlanEntry {
            text: line.trim().to_string(),
            status: PlanStatus::Pending,
        })
        .collect()
}

/// Events for `item/started`.
pub fn item_started(item: &Value) -> Vec<AgentEvent> {
    let Some(id) = text(item, "id") else {
        return Vec::new();
    };
    let item_id = ItemId(id.to_string());
    match text(item, "type") {
        Some("agentMessage") => vec![AgentEvent::MessageStarted {
            item: item_id,
            phase: message_phase(item),
        }],
        _ => match tool_call(item) {
            Some(call) => vec![AgentEvent::ToolStarted {
                item: item_id,
                call,
            }],
            None => Vec::new(),
        },
    }
}

/// Events for `item/completed`.
pub fn item_completed(item: &Value) -> Vec<AgentEvent> {
    let Some(id) = text(item, "id") else {
        return Vec::new();
    };
    let item_id = ItemId(id.to_string());
    match text(item, "type") {
        Some("agentMessage") => vec![AgentEvent::MessageFinished { item: item_id }],
        Some("fileChange") => {
            let status = tool_status(text(item, "status"));
            let mut events = vec![AgentEvent::ToolFinished {
                item: item_id,
                status,
            }];
            if status == ToolStatus::Completed {
                events.push(AgentEvent::FileChangesReported(file_changes(item, true)));
            }
            events
        }
        Some("commandExecution")
        | Some("mcpToolCall")
        | Some("dynamicToolCall")
        | Some("webSearch") => {
            let status = tool_status(text(item, "status"));
            let update = lumen_agent_core::model::ToolUpdate {
                exit_code: item
                    .get("exitCode")
                    .and_then(Value::as_i64)
                    .map(|c| c as i32),
                ..Default::default()
            };
            vec![
                AgentEvent::ToolUpdated {
                    item: item_id.clone(),
                    update,
                },
                AgentEvent::ToolFinished {
                    item: item_id,
                    status: if status == ToolStatus::Running {
                        ToolStatus::Completed
                    } else {
                        status
                    },
                },
            ]
        }
        _ => Vec::new(),
    }
}

// -------------------------------------------------------------- turns/usage

/// `codexErrorInfo` is either a bare string or `{ "<variant>": {...} }`.
fn error_info(error: &Value) -> Option<String> {
    match error.get("codexErrorInfo")? {
        Value::String(name) => Some(name.clone()),
        Value::Object(map) => map.keys().next().cloned(),
        _ => None,
    }
}

pub fn classify_error(error: &Value) -> AgentError {
    let message = text(error, "message")
        .unwrap_or("The agent reported an error")
        .to_string();
    match error_info(error).as_deref() {
        Some("unauthorized") => AgentError::AuthenticationRequired,
        Some("usageLimitExceeded" | "rateLimitExceeded" | "sessionBudgetExceeded") => {
            AgentError::RateLimited { retry_after: None }
        }
        _ => {
            let lower = message.to_lowercase();
            if lower.contains("not logged in") || lower.contains("sign in") || lower.contains("401")
            {
                AgentError::AuthenticationRequired
            } else if lower.contains("rate limit") || lower.contains("usage limit") {
                AgentError::RateLimited { retry_after: None }
            } else {
                AgentError::Provider { message }
            }
        }
    }
}

pub fn turn_outcome(turn: &Value) -> TurnOutcome {
    match text(turn, "status") {
        Some("completed") => TurnOutcome::Completed,
        Some("interrupted") => TurnOutcome::Interrupted,
        Some("failed") => {
            let error = turn.get("error").cloned().unwrap_or(Value::Null);
            match classify_error(&error) {
                AgentError::RateLimited { .. } => {
                    TurnOutcome::Limited(text(&error, "message").map(str::to_string))
                }
                other => TurnOutcome::Failed(other),
            }
        }
        // `inProgress` inside a completion event is a protocol surprise: say so.
        other => TurnOutcome::Failed(AgentError::Transport {
            detail: format!("unexpected turn status {other:?}"),
        }),
    }
}

pub fn usage(params: &Value) -> Usage {
    let total = params
        .get("tokenUsage")
        .and_then(|usage| usage.get("total"));
    let number = |key: &str| total.and_then(|t| t.get(key)).and_then(Value::as_u64);
    Usage {
        input_tokens: number("inputTokens"),
        output_tokens: number("outputTokens"),
        total_tokens: number("totalTokens"),
        context_window: params
            .get("tokenUsage")
            .and_then(|usage| usage.get("modelContextWindow"))
            .and_then(Value::as_u64),
    }
}

pub fn plan_entries(params: &Value) -> Vec<PlanEntry> {
    params
        .get("plan")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(|entry| {
            let step = text(entry, "step")?;
            let status = match text(entry, "status") {
                Some("completed") => PlanStatus::Done,
                Some("inProgress") => PlanStatus::InProgress,
                _ => PlanStatus::Pending,
            };
            Some(PlanEntry {
                text: step.to_string(),
                status,
            })
        })
        .collect()
}

// -------------------------------------------------------------------- auth

/// A label that is safe to show: never an e-mail address or token.
pub fn auth_state(account_result: &Value) -> AuthState {
    match account_result.get("account") {
        Some(account) if !account.is_null() => {
            let label = match (text(account, "type"), text(account, "planType")) {
                (Some("chatgpt"), Some(plan)) => format!("ChatGPT ({plan})"),
                (Some("chatgpt"), None) => "ChatGPT".to_string(),
                (Some("apiKey"), _) => "API key".to_string(),
                (Some(other), _) => other.to_string(),
                _ => "signed in".to_string(),
            };
            AuthState::SignedIn { label }
        }
        Some(_) => AuthState::SignedOut,
        None => AuthState::Unknown,
    }
}

// ------------------------------------------------------------ config/models

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ModelInfo {
    pub id: String,
    pub label: String,
    pub is_default: bool,
    /// Reasoning levels this model accepts, with the server's description.
    pub efforts: Vec<(String, String)>,
    pub default_effort: Option<String>,
    /// The service tier that makes this model faster, when it offers one.
    pub fast_tier: Option<String>,
}

pub fn models(result: &Value) -> Vec<ModelInfo> {
    result
        .get("data")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter(|model| model.get("hidden").and_then(Value::as_bool) != Some(true))
        .filter_map(|model| {
            let id = text(model, "model").or_else(|| text(model, "id"))?;
            let efforts = model
                .get("supportedReasoningEfforts")
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
                .filter_map(|e| {
                    Some((
                        text(e, "reasoningEffort")?.to_string(),
                        text(e, "description").unwrap_or_default().to_string(),
                    ))
                })
                .collect();
            let fast_tier = model
                .get("serviceTiers")
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
                .find(|tier| {
                    text(tier, "id") == Some("priority") || text(tier, "name") == Some("Fast")
                })
                .and_then(|tier| text(tier, "id"))
                .map(str::to_string);
            Some(ModelInfo {
                id: id.to_string(),
                label: text(model, "displayName").unwrap_or(id).to_string(),
                is_default: model.get("isDefault").and_then(Value::as_bool) == Some(true),
                efforts,
                default_effort: text(model, "defaultReasoningEffort").map(str::to_string),
                fast_tier,
            })
        })
        .collect()
}

pub const SANDBOXES: [(&str, &str); 3] = [
    ("read-only", "Read only"),
    ("workspace-write", "Edit the workspace"),
    ("danger-full-access", "Full access (no sandbox)"),
];

pub const APPROVALS: [(&str, &str); 3] = [
    ("untrusted", "Ask for anything not known safe"),
    ("on-request", "Ask when the agent decides to"),
    ("never", "Never ask"),
];

pub const DEFAULT_SANDBOX: &str = "workspace-write";
pub const DEFAULT_APPROVAL: &str = "on-request";

/// The user's choices for a session. `effort` empty means the model's default.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Prefs {
    pub model: String,
    pub effort: String,
    pub fast: bool,
    pub sandbox: String,
    pub approval: String,
}

impl Prefs {
    pub fn new(model: &str, sandbox: &str, approval: &str) -> Self {
        Self {
            model: model.into(),
            effort: String::new(),
            fast: false,
            sandbox: sandbox.into(),
            approval: approval.into(),
        }
    }

    /// Drop choices the current model cannot honour: an unsupported effort goes
    /// back to the model's default and fast mode turns off without a fast tier.
    pub fn normalize(&mut self, models: &[ModelInfo]) {
        let Some(model) = models.iter().find(|m| m.id == self.model) else {
            return;
        };
        if !self.effort.is_empty()
            && !model.efforts.is_empty()
            && !model.efforts.iter().any(|(value, _)| *value == self.effort)
        {
            self.effort.clear();
        }
        if model.fast_tier.is_none() {
            self.fast = false;
        }
    }
}

/// The session's settings as advertised options. Effort and fast mode depend on
/// the chosen model, so they are rebuilt whenever it changes.
pub fn session_config(
    revision: u64,
    models: &[ModelInfo],
    prefs: &Prefs,
    effective_model: Option<&str>,
) -> SessionConfig {
    let known = models.iter().find(|m| m.id == prefs.model);
    let mut model_choices: Vec<ConfigChoice> = models
        .iter()
        .map(|m| ConfigChoice::new(m.id.clone(), m.label.clone()))
        .collect();
    if !prefs.model.is_empty() && known.is_none() {
        model_choices.insert(
            0,
            ConfigChoice::new(prefs.model.clone(), prefs.model.clone()),
        );
    }
    let simple = |pairs: &[(&str, &str)]| -> Vec<ConfigChoice> {
        pairs
            .iter()
            .map(|(v, l)| ConfigChoice::new(*v, *l))
            .collect()
    };
    let default_model = models
        .iter()
        .find(|m| m.is_default)
        .or(models.first())
        .map(|m| m.id.clone());
    let mut model = ConfigOption::select(
        "model",
        "Model",
        "The model that answers.",
        model_choices,
        prefs.model.clone(),
    );
    model.default = default_model;
    model.effective = effective_model.map(str::to_string);

    let model_default_effort = known.and_then(|m| m.default_effort.clone());
    let effort_choices: Vec<ConfigChoice> = known
        .map(|m| {
            m.efforts
                .iter()
                .map(|(value, description)| {
                    ConfigChoice::new(value.clone(), title_case(value))
                        .described(description.clone())
                })
                .collect()
        })
        .unwrap_or_default();
    let effort_current = if prefs.effort.is_empty() {
        model_default_effort.clone().unwrap_or_default()
    } else {
        prefs.effort.clone()
    };
    let mut effort = ConfigOption::select(
        "effort",
        "Reasoning",
        "How much reasoning the model spends before answering.",
        if effort_choices.is_empty() && !effort_current.is_empty() {
            vec![ConfigChoice::new(
                effort_current.clone(),
                title_case(&effort_current),
            )]
        } else {
            effort_choices.clone()
        },
        effort_current,
    );
    effort.default = model_default_effort;
    if effort_choices.is_empty() {
        effort.disabled = Some(if known.is_some() {
            "this model does not offer reasoning levels".into()
        } else {
            "this model's reasoning levels are unknown".into()
        });
    }

    let mut fast = ConfigOption::toggle(
        "fast",
        "Fast mode",
        "Priority processing: quicker answers that use more of your plan.",
        prefs.fast,
    );
    if known.is_none_or(|m| m.fast_tier.is_none()) {
        fast.disabled = Some("this model has no fast mode".into());
    }

    let mut sandbox = ConfigOption::select(
        "sandbox",
        "Sandbox",
        "What commands the agent may run without asking.",
        simple(&SANDBOXES),
        prefs.sandbox.clone(),
    );
    sandbox.default = Some(DEFAULT_SANDBOX.into());
    let mut approval = ConfigOption::select(
        "approval",
        "Approvals",
        "When the agent asks before acting.",
        simple(&APPROVALS),
        prefs.approval.clone(),
    );
    approval.default = Some(DEFAULT_APPROVAL.into());

    SessionConfig {
        revision: ConfigRevision(revision),
        options: vec![model, effort, fast, sandbox, approval],
    }
}

/// The user's choices read back from an advertised configuration.
pub fn prefs_of(config: &SessionConfig, models: &[ModelInfo]) -> Prefs {
    let current = |id: &str| {
        config
            .get(id)
            .map(|o| o.current.clone())
            .unwrap_or_default()
    };
    let model = current("model");
    let default_effort = models
        .iter()
        .find(|m| m.id == model)
        .and_then(|m| m.default_effort.clone())
        .unwrap_or_default();
    let effort = current("effort");
    Prefs {
        effort: if effort == default_effort {
            String::new()
        } else {
            effort
        },
        fast: current("fast") == "true",
        sandbox: current("sandbox"),
        approval: current("approval"),
        model,
    }
}

fn title_case(value: &str) -> String {
    let mut chars = value.chars();
    chars
        .next()
        .map(|first| first.to_uppercase().collect::<String>() + chars.as_str())
        .unwrap_or_default()
}

/// Apply a patch as a whole: dependent options are rebuilt for the model the patch
/// selects first, so a model and its effort can change together, and anything the
/// new model cannot honour falls back with the rest of the patch still applied.
pub fn apply_patch(
    current: &SessionConfig,
    models: &[ModelInfo],
    patch: &ConfigPatch,
    effective_model: Option<&str>,
) -> Result<SessionConfig, AgentError> {
    let mut prefs = prefs_of(current, models);
    let target = patch
        .values
        .iter()
        .find(|(id, _)| id == "model")
        .map(|(_, value)| value.clone())
        .or_else(|| {
            patch.resets.iter().any(|id| id == "model").then(|| {
                current
                    .get("model")
                    .and_then(|o| o.default.clone())
                    .unwrap_or_else(|| prefs.model.clone())
            })
        })
        .unwrap_or_else(|| prefs.model.clone());
    let sets_model = patch.values.iter().any(|(id, _)| id == "model");
    if sets_model && !models.is_empty() && !models.iter().any(|m| m.id == target) {
        return Err(AgentError::InvalidConfig {
            detail: format!("Model cannot be {target}"),
        });
    }
    prefs.model = target.clone();
    prefs.normalize(models);
    let provisional = session_config(current.revision.0, models, &prefs, effective_model);
    // The model itself is validated against the offered models.
    let mut staged = provisional.applying(patch)?;
    let mut next = prefs_of(&staged, models);
    next.normalize(models);
    let revision = staged.revision.0;
    staged = session_config(revision, models, &next, effective_model);
    Ok(staged)
}

/// `sandboxPolicy` for `turn/start` from a sandbox mode name.
pub fn sandbox_policy(mode: &str) -> Option<Value> {
    Some(match mode {
        "read-only" => json!({ "type": "readOnly" }),
        "workspace-write" => json!({ "type": "workspaceWrite" }),
        "danger-full-access" => json!({ "type": "dangerFullAccess" }),
        _ => return None,
    })
}

// ------------------------------------------------------------------- input

/// User input blocks as Codex input items. Anything Codex cannot take is
/// refused here, before a prompt is sent: nothing is silently dropped.
pub fn input_items(blocks: &[InputBlock]) -> Result<Vec<Value>, AgentError> {
    let mut items = Vec::with_capacity(blocks.len());
    for block in blocks {
        match block {
            InputBlock::Text(text) => items.push(json!({ "type": "text", "text": text })),
            InputBlock::FileReference { path } => {
                let name = path
                    .file_name()
                    .map(|n| n.to_string_lossy().into_owned())
                    .unwrap_or_default();
                items.push(
                    json!({ "type": "mention", "name": name, "path": path.to_string_lossy() }),
                );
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
                items.push(json!({
                    "type": "text",
                    "text": format!("{kind} from the editor: {origin}{rev}. This is context only and may be unsaved.\n```\n{text}\n```")
                }));
            }
            InputBlock::Image { .. } => {
                return Err(AgentError::Unsupported {
                    reason: "image attachments are not supported for Codex yet".into(),
                });
            }
        }
    }
    Ok(items)
}

// --------------------------------------------------------------- approvals

/// Choices Lumen offers for a command or file-change approval. The ids are the
/// provider's own decision names.
fn approval_choices(include_session: bool) -> Vec<ApprovalChoice> {
    let choice =
        |id: &str, label: &str, scope: &str, allows: bool, risk: RiskLevel| ApprovalChoice {
            id: ApprovalDecisionId(id.into()),
            label: label.into(),
            scope: scope.into(),
            allows,
            risk,
        };
    let mut choices = vec![choice(
        "accept",
        "Allow once",
        "this request only",
        true,
        RiskLevel::Medium,
    )];
    if include_session {
        choices.push(choice(
            "acceptForSession",
            "Allow for this session",
            "similar requests until the session ends",
            true,
            RiskLevel::High,
        ));
    }
    choices.push(choice(
        "decline",
        "Decline",
        "this request; the agent continues",
        false,
        RiskLevel::Low,
    ));
    choices.push(choice(
        "cancel",
        "Decline and stop",
        "this request and the turn",
        false,
        RiskLevel::Low,
    ));
    choices
}

pub fn is_approval_method(method: &str) -> bool {
    matches!(
        method,
        "item/commandExecution/requestApproval" | "item/fileChange/requestApproval"
    )
}

/// `edits` is what the file change named by the request's `itemId` would do;
/// the request itself does not repeat it.
pub fn approval_request(
    method: &str,
    params: &Value,
    edits: Vec<ProposedEdit>,
    token: RequestToken,
) -> Option<ApprovalRequest> {
    match method {
        "item/commandExecution/requestApproval" => Some(ApprovalRequest {
            token,
            summary: text(params, "reason")
                .unwrap_or("Run a command")
                .to_string(),
            command: text(params, "command").map(str::to_string),
            paths: text(params, "cwd").map(PathBuf::from).into_iter().collect(),
            choices: approval_choices(true),
            edits: Vec::new(),
            plan: None,
        }),
        "item/fileChange/requestApproval" => Some(ApprovalRequest {
            token,
            summary: text(params, "reason").unwrap_or("Change files").to_string(),
            command: None,
            paths: text(params, "grantRoot")
                .map(PathBuf::from)
                .into_iter()
                .collect(),
            choices: approval_choices(true),
            edits,
            plan: None,
        }),
        _ => None,
    }
}

/// Whether a decision id is one we offered.
pub fn valid_decision(id: &str) -> bool {
    matches!(id, "accept" | "acceptForSession" | "decline" | "cancel")
}

/// An `item/tool/requestUserInput` as questions, with the ids the answers are
/// keyed by. `None` when it asks nothing or a question has no id.
pub fn question_request(
    params: &Value,
    token: RequestToken,
) -> Option<(QuestionRequest, Vec<String>)> {
    let list = params.get("questions").and_then(Value::as_array)?;
    let flag = |question: &Value, camel: &str, snake: &str| {
        question
            .get(camel)
            .or_else(|| question.get(snake))
            .and_then(Value::as_bool)
            .unwrap_or(false)
    };
    let mut questions = Vec::with_capacity(list.len());
    for question in list {
        let options: Vec<QuestionOption> = question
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
            .collect();
        // Without options the only way to answer is to type.
        let typed = if flag(question, "isSecret", "is_secret") {
            TypedAnswer::Secret
        } else if options.is_empty() || flag(question, "isOther", "is_other") {
            TypedAnswer::Text
        } else {
            TypedAnswer::None
        };
        questions.push(Question {
            id: text(question, "id")?.to_string(),
            header: text(question, "header").unwrap_or_default().to_string(),
            prompt: text(question, "question")
                .unwrap_or("The agent has a question")
                .to_string(),
            options,
            multiple: false,
            typed,
        });
    }
    if questions.is_empty() {
        return None;
    }
    let ids = questions.iter().map(|q| q.id.clone()).collect();
    Some((QuestionRequest { token, questions }, ids))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn profile() -> ProfileId {
        ProfileId::default_profile()
    }

    #[test]
    fn thread_summaries_prefer_the_name_then_the_preview_and_never_invent_fields() {
        let thread = json!({"id":"t1","preview":"Remember tangerine","cwd":"/w","updatedAt":1792392914,"name":null});
        let s = thread_summary(&thread, &profile()).unwrap();
        assert_eq!(s.title.as_deref(), Some("Remember tangerine"));
        assert_eq!(
            (s.workspace, s.last_activity),
            (Some(PathBuf::from("/w")), Some(1792392914))
        );
        let named = json!({"id":"t1","preview":"x","name":"Lumen spike"});
        assert_eq!(
            thread_summary(&named, &profile()).unwrap().title.as_deref(),
            Some("Lumen spike")
        );
        let bare = thread_summary(&json!({"id":"t2"}), &profile()).unwrap();
        assert_eq!(
            (bare.title, bare.workspace, bare.last_activity),
            (None, None, None)
        );
        assert!(thread_summary(&json!({"nope":1}), &profile()).is_none());
        assert_eq!(bare.native.provider, ProviderId::Codex);
    }

    #[test]
    fn a_command_item_maps_to_a_tool_and_finishes_with_its_status_and_exit_code() {
        let started = json!({"type":"commandExecution","id":"exec-1","command":"/bin/zsh -lc \"ls\"","cwd":"/w","status":"inProgress"});
        let events = item_started(&started);
        let [AgentEvent::ToolStarted { item, call }] = events.as_slice() else {
            panic!("{events:?}")
        };
        assert_eq!(item.0, "exec-1");
        assert_eq!(
            (call.kind, call.status),
            (ToolKind::Command, ToolStatus::Running)
        );
        assert!(call.title.contains("zsh"));
        let done =
            json!({"type":"commandExecution","id":"exec-1","status":"declined","exitCode":null});
        let events = item_completed(&done);
        assert!(matches!(
            events.last(),
            Some(AgentEvent::ToolFinished {
                status: ToolStatus::Declined,
                ..
            })
        ));
        let ok = json!({"type":"commandExecution","id":"exec-1","status":"completed","exitCode":0});
        let events = item_completed(&ok);
        assert!(
            matches!(&events[0], AgentEvent::ToolUpdated { update, .. } if update.exit_code == Some(0))
        );
    }

    #[test]
    fn file_changes_are_reported_only_when_applied_and_carry_patches() {
        let item = json!({"type":"fileChange","id":"fc1","status":"completed",
            "changes":[{"path":"a.rs","kind":{"type":"add"},"diff":"x"},{"path":"b.rs","kind":{"type":"update"},"diff":"@@ -1 +1 @@\n-a\n+b\n"},{"path":"c.rs","kind":{"type":"delete"},"diff":""}]});
        let call = tool_call(&item).unwrap();
        assert_eq!(
            call.locations,
            vec![
                PathBuf::from("a.rs"),
                PathBuf::from("b.rs"),
                PathBuf::from("c.rs")
            ]
        );
        assert_eq!(
            call.patch.as_deref(),
            Some(
                "diff --git a/a.rs b/a.rs\n--- /dev/null\n+++ b/a.rs\n@@\n+x\n\
                 diff --git a/b.rs b/b.rs\n--- a/b.rs\n+++ b/b.rs\n@@ -1 +1 @@\n-a\n+b"
            )
        );
        let events = item_completed(&item);
        let Some(AgentEvent::FileChangesReported(changes)) = events.last() else {
            panic!("{events:?}")
        };
        assert_eq!(
            changes.iter().map(|c| c.kind).collect::<Vec<_>>(),
            [
                FileChangeKind::Created,
                FileChangeKind::Modified,
                FileChangeKind::Deleted
            ]
        );
        assert!(changes.iter().all(|c| c.applied));
        let declined = json!({"type":"fileChange","id":"fc1","status":"declined","changes":[]});
        assert!(
            !item_completed(&declined)
                .iter()
                .any(|e| matches!(e, AgentEvent::FileChangesReported(_)))
        );
    }

    #[test]
    fn agent_messages_map_with_their_phase_and_history_items_have_stable_ids() {
        let commentary = json!({"type":"agentMessage","id":"m1","text":"","phase":"commentary"});
        assert!(matches!(
            &item_started(&commentary)[0],
            AgentEvent::MessageStarted {
                phase: MessagePhase::Commentary,
                ..
            }
        ));
        let final_answer =
            json!({"type":"agentMessage","id":"m2","text":"ok","phase":"final_answer"});
        assert!(matches!(
            &item_started(&final_answer)[0],
            AgentEvent::MessageStarted {
                phase: MessagePhase::Final,
                ..
            }
        ));
        let turn = TurnId("turn".into());
        let t = transcript_item(&final_answer, &turn).unwrap();
        assert_eq!((t.id.0.as_str(), t.turn.as_ref()), ("m2", Some(&turn)));
        assert!(matches!(t.kind, ItemKind::Agent { ref text, finished: true, .. } if text == "ok"));
        let user = json!({"type":"userMessage","id":"u1","content":[{"type":"text","text":"hi"},{"type":"text","text":"there"}]});
        assert!(
            matches!(transcript_item(&user, &turn).unwrap().kind, ItemKind::User(ref t) if t == "hi\nthere")
        );
        assert!(transcript_item(&json!({"type":"reasoning","id":"r1"}), &turn).is_none());
        assert!(item_started(&json!({"type":"reasoning","id":"r1"})).is_empty());
    }

    #[test]
    fn turn_outcomes_distinguish_completed_interrupted_limited_and_failed() {
        assert_eq!(
            turn_outcome(&json!({"status":"completed"})),
            TurnOutcome::Completed
        );
        assert_eq!(
            turn_outcome(&json!({"status":"interrupted"})),
            TurnOutcome::Interrupted
        );
        let limited = turn_outcome(
            &json!({"status":"failed","error":{"message":"slow down","codexErrorInfo":"usageLimitExceeded"}}),
        );
        assert!(matches!(limited, TurnOutcome::Limited(Some(m)) if m == "slow down"));
        let auth = turn_outcome(
            &json!({"status":"failed","error":{"message":"x","codexErrorInfo":"unauthorized"}}),
        );
        assert_eq!(
            auth,
            TurnOutcome::Failed(AgentError::AuthenticationRequired)
        );
        let model = turn_outcome(
            &json!({"status":"failed","error":{"message":"The 'gpt-6.1-sol' model is not supported when using Codex with a ChatGPT account.","codexErrorInfo":{"badRequest":{}}}}),
        );
        assert!(
            matches!(model, TurnOutcome::Failed(AgentError::Provider { message }) if message.contains("not supported"))
        );
        assert!(matches!(
            turn_outcome(&json!({"status":"inProgress"})),
            TurnOutcome::Failed(AgentError::Transport { .. })
        ));
        let text_only =
            turn_outcome(&json!({"status":"failed","error":{"message":"You are not logged in"}}));
        assert_eq!(
            text_only,
            TurnOutcome::Failed(AgentError::AuthenticationRequired)
        );
    }

    #[test]
    fn usage_and_plans_are_read_defensively() {
        let u = usage(
            &json!({"tokenUsage":{"total":{"totalTokens":16666,"inputTokens":16000,"outputTokens":666},"modelContextWindow":200000}}),
        );
        assert_eq!(
            (
                u.total_tokens,
                u.input_tokens,
                u.output_tokens,
                u.context_window
            ),
            (Some(16666), Some(16000), Some(666), Some(200000))
        );
        assert_eq!(usage(&json!({})), Usage::default());
        let plan = plan_entries(
            &json!({"plan":[{"step":"a","status":"completed"},{"step":"b","status":"inProgress"},{"step":"c","status":"pending"},{"nope":1}]}),
        );
        assert_eq!(
            plan.iter().map(|p| p.status).collect::<Vec<_>>(),
            [
                PlanStatus::Done,
                PlanStatus::InProgress,
                PlanStatus::Pending
            ]
        );
    }

    #[test]
    fn auth_labels_never_contain_the_email_address() {
        let signed_in = auth_state(
            &json!({"account":{"type":"chatgpt","email":"me@example.com","planType":"plus"}}),
        );
        assert_eq!(
            signed_in,
            AuthState::SignedIn {
                label: "ChatGPT (plus)".into()
            }
        );
        assert_eq!(auth_state(&json!({"account":null})), AuthState::SignedOut);
        assert_eq!(auth_state(&json!({})), AuthState::Unknown);
        assert_eq!(
            auth_state(&json!({"account":{"type":"apiKey"}})),
            AuthState::SignedIn {
                label: "API key".into()
            }
        );
    }

    #[test]
    fn config_lists_models_without_hidden_ones_and_keeps_an_unlisted_current_model() {
        let list = models(&json!({"data":[
            {"id":"gpt-a","model":"gpt-a","displayName":"GPT-A","hidden":false},
            {"id":"gpt-h","model":"gpt-h","displayName":"Hidden","hidden":true},
            {"id":"gpt-b","displayName":"GPT-B"}]}));
        assert_eq!(
            list.iter().map(|m| m.id.as_str()).collect::<Vec<_>>(),
            ["gpt-a", "gpt-b"]
        );
        let config = session_config(
            3,
            &list,
            &Prefs::new("gpt-z", "read-only", "on-request"),
            None,
        );
        assert_eq!(config.revision, ConfigRevision(3));
        let model = config.get("model").unwrap();
        assert_eq!(model.current, "gpt-z");
        assert_eq!(
            model.choices[0].value, "gpt-z",
            "the configured model is selectable even when unlisted"
        );
        assert_eq!(config.get("sandbox").unwrap().choices.len(), 3);
        assert_eq!(
            sandbox_policy("workspace-write"),
            Some(json!({"type":"workspaceWrite"}))
        );
        assert_eq!(sandbox_policy("nope"), None);
    }

    #[test]
    fn input_blocks_become_codex_items_and_unsupported_ones_fail_before_sending() {
        let items = input_items(&[
            InputBlock::Text("hi".into()),
            InputBlock::FileReference {
                path: "/w/src/a.rs".into(),
            },
            InputBlock::SelectionSnapshot {
                origin: "a.rs".into(),
                revision: Some(4),
                text: "let x;".into(),
            },
        ])
        .unwrap();
        assert_eq!(items[0], json!({"type":"text","text":"hi"}));
        assert_eq!(
            items[1],
            json!({"type":"mention","name":"a.rs","path":"/w/src/a.rs"})
        );
        let snap = items[2]["text"].as_str().unwrap();
        assert!(
            snap.contains("Selection from the editor: a.rs (editor revision 4)")
                && snap.contains("may be unsaved")
                && snap.contains("let x;")
        );
        let err = input_items(&[
            InputBlock::Text("x".into()),
            InputBlock::Image {
                media_type: "image/png".into(),
                bytes: vec![1],
            },
        ])
        .unwrap_err();
        assert!(matches!(err, AgentError::Unsupported { .. }));
    }

    fn token() -> RequestToken {
        RequestToken {
            provider: ProviderId::Codex,
            profile: profile(),
            session: lumen_agent_core::SessionId(1),
            turn: TurnId("t".into()),
            generation: lumen_agent_core::RuntimeGeneration(1),
            native: "0".into(),
        }
    }

    #[test]
    fn proposed_edits_keep_every_file_and_turn_whole_files_into_hunks() {
        let edits = proposed_edits(&json!({"changes": [
            {"path": "new.sql", "kind": {"type": "add"}, "diff": "-- a comment\n"},
            {"path": "empty.txt", "kind": {"type": "add"}, "diff": ""},
            {"path": "old.rs", "kind": {"type": "delete"}, "diff": "gone\n"},
            {"path": "a.rs", "kind": {"type": "update", "move_path": "b.rs"},
             "diff": "@@ -1 +1 @@\n-a\n+b\n\n\nMoved to: b.rs"},
            {"path": "c.rs", "kind": {"type": "update", "move_path": "d.rs"}, "diff": "\n\nMoved to: d.rs"},
        ]}));
        let seen: Vec<_> = edits
            .iter()
            .map(|e| (e.path.to_str().unwrap(), e.kind.clone(), e.diff.as_str()))
            .collect();
        assert_eq!(
            seen,
            [
                ("new.sql", ProposedEditKind::Create, "@@\n+-- a comment"),
                ("empty.txt", ProposedEditKind::Create, ""),
                ("old.rs", ProposedEditKind::Delete, "@@\n-gone"),
                (
                    "a.rs",
                    ProposedEditKind::MoveTo("b.rs".into()),
                    "@@ -1 +1 @@\n-a\n+b\n"
                ),
                ("c.rs", ProposedEditKind::MoveTo("d.rs".into()), ""),
            ]
        );
    }

    #[test]
    fn command_and_file_approvals_offer_scoped_choices_and_unknown_methods_are_not_approvals() {
        let params = json!({"reason":"Allow creating note.txt in the workspace? The filesystem is currently read-only.","command":"/bin/zsh -lc \"printf 'hi' > note.txt\"","cwd":"/w"});
        let request = approval_request(
            "item/commandExecution/requestApproval",
            &params,
            vec![],
            token(),
        )
        .unwrap();
        assert!(request.summary.starts_with("Allow creating note.txt"));
        assert_eq!(
            request.command.as_deref(),
            Some("/bin/zsh -lc \"printf 'hi' > note.txt\"")
        );
        let ids: Vec<_> = request.choices.iter().map(|c| c.id.0.as_str()).collect();
        assert_eq!(ids, ["accept", "acceptForSession", "decline", "cancel"]);
        assert!(request.choices[0].allows && !request.choices[2].allows);
        assert_eq!(request.choices[1].risk, RiskLevel::High);
        assert!(request.choices.iter().all(|c| valid_decision(&c.id.0)));
        let file = approval_request(
            "item/fileChange/requestApproval",
            &json!({"reason":"edit","grantRoot":"/w"}),
            vec![],
            token(),
        )
        .unwrap();
        assert!(file.command.is_none() && file.paths == vec![PathBuf::from("/w")]);
        assert!(
            approval_request(
                "item/permissions/requestApproval",
                &json!({}),
                vec![],
                token()
            )
            .is_none()
        );
        assert!(
            is_approval_method("item/fileChange/requestApproval")
                && !is_approval_method("item/tool/call")
        );
        assert!(
            !valid_decision("acceptWithExecpolicyAmendment"),
            "amendments are never offered"
        );
    }

    #[test]
    fn questions_map_with_their_options_and_how_they_can_be_typed() {
        let request = json!({"questions":[
            {"id":"q1","header":"Pick","question":"Which?","isOther":true,
             "options":[{"label":"a","description":"first"},{"label":"b","description":""}]},
            {"id":"q2","header":"","question":"Name?"},
            {"id":"q3","header":"Key","question":"Token?","isSecret":true},
            {"id":"q4","header":"","question":"Sure?","options":[{"label":"yes"}]}]});
        let (request, ids) = question_request(&request, token()).unwrap();
        assert_eq!(ids, ["q1", "q2", "q3", "q4"]);
        let first = &request.questions[0];
        assert_eq!(
            (first.header.as_str(), first.prompt.as_str()),
            ("Pick", "Which?")
        );
        assert_eq!(
            first.options,
            [
                QuestionOption {
                    label: "a".into(),
                    description: "first".into()
                },
                QuestionOption {
                    label: "b".into(),
                    description: String::new()
                },
            ]
        );
        let typed: Vec<TypedAnswer> = request.questions.iter().map(|q| q.typed).collect();
        assert_eq!(
            typed,
            [
                TypedAnswer::Text,
                TypedAnswer::Text,
                TypedAnswer::Secret,
                TypedAnswer::None
            ],
            "other, free text, secret, options only"
        );
        assert!(question_request(&json!({"questions": []}), token()).is_none());
        assert!(
            question_request(&json!({"questions": [{"question": "no id"}]}), token()).is_none()
        );
    }

    fn catalog() -> Vec<ModelInfo> {
        models(&json!({"data":[
            {"id":"big","model":"big","displayName":"Big","isDefault":true,
             "defaultReasoningEffort":"medium",
             "supportedReasoningEfforts":[
                {"reasoningEffort":"low","description":"quick"},
                {"reasoningEffort":"medium","description":"balanced"},
                {"reasoningEffort":"high","description":"thorough"}],
             "serviceTiers":[{"id":"priority","name":"Fast","description":"2x"}]},
            {"id":"small","model":"small","displayName":"Small",
             "defaultReasoningEffort":"low",
             "supportedReasoningEfforts":[{"reasoningEffort":"low","description":"only"}]}
        ]}))
    }

    fn base() -> SessionConfig {
        session_config(
            1,
            &catalog(),
            &Prefs::new("big", "workspace-write", "on-request"),
            None,
        )
    }

    #[test]
    fn effort_and_fast_come_from_the_selected_models_metadata() {
        let config = base();
        let effort = config.get("effort").unwrap();
        assert_eq!(effort.current, "medium", "the model's default");
        assert_eq!(effort.default.as_deref(), Some("medium"));
        assert_eq!(effort.choices.len(), 3);
        assert_eq!(effort.choices[1].description, "balanced");
        assert!(config.get("fast").unwrap().disabled.is_none());
        let small = session_config(
            1,
            &catalog(),
            &Prefs::new("small", "workspace-write", "on-request"),
            None,
        );
        assert!(
            small.get("fast").unwrap().disabled.is_some(),
            "no fast tier"
        );
        assert_eq!(small.get("effort").unwrap().choices.len(), 1);
    }

    #[test]
    fn a_model_and_an_effort_can_change_together_and_unsupported_choices_fall_back() {
        let models = catalog();
        let high =
            apply_patch(&base(), &models, &ConfigPatch::set("effort", "high"), None).unwrap();
        assert_eq!(high.get("effort").unwrap().current, "high");
        let on = apply_patch(&high, &models, &ConfigPatch::set("fast", "true"), None).unwrap();
        assert!(on.get("fast").unwrap().is_on());
        // Switching to a model that has neither: effort returns to its default, fast turns off.
        let small = apply_patch(&on, &models, &ConfigPatch::set("model", "small"), None).unwrap();
        assert_eq!(small.get("model").unwrap().current, "small");
        assert_eq!(small.get("effort").unwrap().current, "low");
        assert!(!small.get("fast").unwrap().is_on());
        assert_eq!(small.revision, ConfigRevision(base().revision.0 + 3));
        // A model and an effort only that model has, in one patch.
        let both = apply_patch(
            &small,
            &models,
            &ConfigPatch {
                values: vec![
                    ("model".into(), "big".into()),
                    ("effort".into(), "high".into()),
                ],
                resets: Vec::new(),
            },
            None,
        )
        .unwrap();
        assert_eq!(both.get("effort").unwrap().current, "high");
    }

    #[test]
    fn unknown_models_and_unsupported_efforts_reject_the_whole_patch() {
        let models = catalog();
        let before = base();
        for patch in [
            ConfigPatch::set("model", "mystery"),
            ConfigPatch::set("effort", "extreme"),
            ConfigPatch {
                values: vec![
                    ("model".into(), "small".into()),
                    ("effort".into(), "high".into()),
                ],
                resets: Vec::new(),
            },
        ] {
            assert!(
                apply_patch(&before, &models, &patch, None).is_err(),
                "{patch:?}"
            );
        }
        let small =
            apply_patch(&before, &models, &ConfigPatch::set("model", "small"), None).unwrap();
        assert!(apply_patch(&small, &models, &ConfigPatch::set("fast", "true"), None).is_err());
    }

    #[test]
    fn reset_returns_effort_to_the_models_default_and_model_to_the_servers_default() {
        let models = catalog();
        let low = apply_patch(&base(), &models, &ConfigPatch::set("effort", "low"), None).unwrap();
        let reset = apply_patch(&low, &models, &ConfigPatch::reset("effort"), None).unwrap();
        assert_eq!(reset.get("effort").unwrap().current, "medium");
        let small =
            apply_patch(&reset, &models, &ConfigPatch::set("model", "small"), None).unwrap();
        let back = apply_patch(&small, &models, &ConfigPatch::reset("model"), None).unwrap();
        assert_eq!(back.get("model").unwrap().current, "big");
    }

    #[test]
    fn the_effective_model_is_reported_without_changing_the_choice() {
        let config = session_config(
            1,
            &catalog(),
            &Prefs::new("big", "workspace-write", "on-request"),
            Some("big-2026"),
        );
        let option = config.get("model").unwrap();
        assert_eq!(
            (option.current.as_str(), option.effective.as_deref()),
            ("big", Some("big-2026"))
        );
    }
}
