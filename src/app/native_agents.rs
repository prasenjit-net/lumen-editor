//! Workbench glue for the native agents: commands from the agent panel become
//! hub calls, and the hub is polled once per frame. File access, process
//! launching and persistence stay behind the hub and services.
use super::{LumenApp, chat_attachments};
use super::{agent_hub::QueueMove, agent_panel::ChatSuggestion};
use crate::model::agent_scheduler::Ticket;
use eframe::egui;
use lumen_agent_core::{
    ProviderId, RequestToken, SessionId,
    api::{ApprovalDecisionId, InputBlock, QuestionReply},
};
use std::time::Duration;

/// How often the UI re-polls while agent work is in flight and no event woke it.
/// How long quitting waits for agents to stop before closing anyway.
const QUIT_GRACE: Duration = Duration::from_secs(4);

const POLL_INTERVAL: Duration = Duration::from_millis(100);

/// A provider's unarchived sessions in a folder, most recently active first
/// (pins do not matter: this is the "latest" fallback, not the History order).
pub(crate) fn provider_sessions(
    hub: &super::agent_hub::AgentHub,
    provider: ProviderId,
    workspace: Option<&std::path::Path>,
) -> Vec<SessionId> {
    let mut rows: Vec<_> = hub
        .registry
        .listing(workspace, false)
        .into_iter()
        .filter(|record| record.provider == provider)
        .collect();
    rows.sort_by(|a, b| b.updated.cmp(&a.updated).then(b.id.cmp(&a.id)));
    rows.into_iter().map(|record| record.id).collect()
}

/// The folder chats work in: the open workspace, else the current directory,
/// with aliases and symlinks resolved to one workspace context.
pub(crate) fn chat_workspace_for(workspace: Option<&std::path::Path>) -> std::path::PathBuf {
    let folder = workspace
        .map(std::path::Path::to_path_buf)
        .or_else(|| std::env::current_dir().ok())
        .unwrap_or_else(|| ".".into());
    std::fs::canonicalize(&folder).unwrap_or(folder)
}

impl super::view_state::ViewState {
    /// Keep a provider tab's current session valid for this folder (see
    /// `AgentPanel::resolve_current`).
    pub(crate) fn resolve_agent_session(
        &mut self,
        provider: ProviderId,
        workspace: &std::path::Path,
    ) -> Option<SessionId> {
        let hub = self.native_agents.as_ref()?;
        let sessions = provider_sessions(hub, provider, Some(workspace));
        self.agent_panel.resolve_current(provider, &sessions)
    }
}

/// The configured program, or the bare name to search PATH for.
fn program(configured: &str, default: &str) -> String {
    let configured = configured.trim();
    if configured.is_empty() {
        default.into()
    } else {
        configured.into()
    }
}

impl LumenApp {
    pub(crate) fn toggle_agent_panel(&mut self) {
        if !self.view.settings.boolean("agent.enabled") {
            self.view.status = "Coding agents are turned off in Settings (agent.enabled)".into();
            self.view.agents.open = false;
            return;
        }
        self.view.agents.open = !self.view.agents.open;
        if self.view.agents.open {
            let provider = self.view.agent_panel.active_provider();
            self.view.agent_panel.select_provider(provider);
        }
    }

    /// The top bar's button. A chat that waits for you comes first, unless it is
    /// the one on screen; then the button shows and hides the panel.
    pub(super) fn open_agents(&mut self, ctx: &egui::Context) {
        let shown = self.shown_chat();
        let workspace = self.chat_workspace();
        let waiting = self
            .view
            .native_agents
            .as_ref()
            .filter(|_| self.view.settings.boolean("agent.enabled"))
            .and_then(|hub| hub.waiting_session(&workspace, shown));
        match waiting {
            Some(id) if shown != Some(id) => self.open_chat(id, ctx),
            _ => self.toggle_agent_panel(),
        }
    }

    /// The chat on screen, if the panel shows one.
    fn shown_chat(&self) -> Option<SessionId> {
        let provider = self.view.agent_panel.active_provider();
        (self.view.agents.open
            && self.view.agent_panel.mode(provider) == super::agent_panel::TabMode::Chat)
            .then(|| self.view.agent_panel.current(provider))
            .flatten()
    }

    /// Say that a chat which is not on screen waits for you, and open it from there.
    fn announce_waiting_chats(&mut self) {
        let Some(hub) = self.view.native_agents.as_mut() else {
            return;
        };
        let asked = hub.take_asked();
        let shown = self.shown_chat();
        for id in asked {
            let Some(hub) = self.view.native_agents.as_ref() else {
                return;
            };
            if shown == Some(id)
                || hub.status(id) != super::agent_hub::SessionStatus::NeedsAttention
            {
                continue;
            }
            let (Some(record), Some(live)) = (hub.registry.get(id), hub.live(id)) else {
                continue;
            };
            let wants = match live.model.pending_approvals.last() {
                Some(request) if request.plan.is_some() => "has a plan to review",
                Some(request) if !request.edits.is_empty() => "has an edit to review",
                Some(_) => "needs your permission",
                None => "has a question",
            };
            let notice = super::notices::NoticeDraft::new(
                super::notices::Severity::Info,
                format!("{} {wants}", record.provider.label()),
            )
            .detail(record.title.clone())
            .action("Review", super::command::Command::OpenChat(id))
            .key(format!("agent {}", id.0));
            self.announce(notice);
        }
    }

    /// Tab click: show that provider's chat (or History, as it was left).
    pub(super) fn agent_select_provider(&mut self, provider: ProviderId, ctx: &egui::Context) {
        self.view.agent_panel.select_provider(provider);
        if let Some(id) = self.resolve_provider_session(provider) {
            self.prepare_chat(id);
        }
        ctx.request_repaint();
    }

    /// The provider's current session for this folder, falling back to its most
    /// recent one when the remembered session was archived or is gone.
    pub(crate) fn resolve_provider_session(&mut self, provider: ProviderId) -> Option<SessionId> {
        let workspace = chat_workspace_for(self.editor.workspace.as_deref());
        self.view.resolve_agent_session(provider, &workspace)
    }

    /// Turn on the native Codex / Claude Code integration. Providers are launched
    /// lazily, so this costs nothing until a chat sends its first message.
    pub(crate) fn enable_native_agents(
        &mut self,
        ctx: &egui::Context,
        store: Option<std::path::PathBuf>,
    ) {
        use crate::services::native_agent_launcher::NativeChildLauncher;
        use lumen_agent_core::api::AgentBackend;
        let path = crate::services::login_path::merge_path(
            crate::services::login_path::cached_login_path().map(|p| p.as_os_str()),
            std::env::var_os("PATH").as_deref(),
        );
        // Programs are chosen in User settings only, never by a project file.
        let codex_program = self.view.settings.user_text("agent.native.codex_command");
        let claude_program = self.view.settings.user_text("agent.native.claude_command");
        let launcher = std::sync::Arc::new(NativeChildLauncher { path: Some(path) });
        let repaint = ctx.clone();
        let wake: lumen_agent_core::launcher::Wake =
            std::sync::Arc::new(move || repaint.request_repaint());
        // An unreadable index is left untouched: run with a fresh one and don't save.
        let (registry, store) = match store {
            Some(path) => match crate::services::agent_sessions_store::load(&path) {
                Ok(registry) => (registry, Some(path)),
                Err(error) => {
                    self.view.status = error;
                    (crate::model::agent_registry::Registry::new(), None)
                }
            },
            None => (crate::model::agent_registry::Registry::new(), None),
        };
        if let Some(provider) = store.as_deref().and_then(|path| {
            crate::services::agent_panel_store::load(
                &crate::services::agent_panel_store::path_beside(path),
            )
        }) {
            self.view.agent_panel.restore_provider(provider);
        }
        self.native_agents_store = store;
        self.native_transcripts_dir = crate::services::agent_transcripts_store::user_dir();
        let backends: Vec<(ProviderId, Box<dyn AgentBackend>)> = vec![
            (
                ProviderId::Codex,
                Box::new(lumen_agent_codex::CodexBackend::new(
                    launcher.clone(),
                    wake.clone(),
                    lumen_agent_codex::CodexConfig::new(program(&codex_program, "codex")),
                )),
            ),
            (
                ProviderId::Claude,
                Box::new(lumen_agent_claude::ClaudeBackend::new(
                    launcher,
                    wake,
                    lumen_agent_claude::ClaudeConfig::new(program(&claude_program, "claude")),
                )),
            ),
        ];
        self.view.native_agents = Some(super::agent_hub::AgentHub::new(backends, registry));
        for provider in ProviderId::ALL {
            self.check_agent_installed(provider);
        }
    }

    /// Look for the provider's program (as a chat would launch it) and remember
    /// whether it is there, so the panel can explain instead of failing at send.
    pub(crate) fn check_agent_installed(&mut self, provider: ProviderId) {
        let (setting, default) = match provider {
            ProviderId::Codex => ("agent.native.codex_command", "codex"),
            ProviderId::Claude => ("agent.native.claude_command", "claude"),
        };
        let name = program(&self.view.settings.user_text(setting), default);
        let path = crate::services::login_path::merge_path(
            crate::services::login_path::cached_login_path().map(|p| p.as_os_str()),
            std::env::var_os("PATH").as_deref(),
        );
        let found =
            crate::services::process_tree::resolve_program(&name, Some(path.as_os_str())).is_some();
        self.view
            .agent_panel
            .set_missing(provider, (!found).then_some(name));
    }

    pub(super) fn agent_recheck_install(&mut self, provider: ProviderId) {
        self.check_agent_installed(provider);
        self.view.status = if self.view.agent_panel.missing(provider).is_some() {
            format!("{} is still not installed", provider.label())
        } else {
            format!("Found {}", provider.label())
        };
    }

    pub(super) fn agent_open_install_page(&mut self, provider: ProviderId) {
        let url = crate::ui::agent_install::install_url(provider);
        self.view.status = match crate::services::open_external(url) {
            Ok(()) => format!("Opened {url}"),
            Err(error) => format!("Could not open {url}: {error}"),
        };
    }

    /// The window is closing for good. Agents are asked to stop first (turns
    /// interrupted, approvals declined, processes ended); the window closes when
    /// they report done or after a short deadline. Without agents it closes now.
    pub(crate) fn close_window(&mut self, ctx: &egui::Context) {
        if let Some(hub) = self.view.native_agents.as_mut()
            && !hub.is_shut_down()
        {
            if self.view.native_quit_deadline.is_none() {
                hub.begin_shutdown();
                self.view.native_quit_deadline = Some(std::time::Instant::now() + QUIT_GRACE);
                self.view.status = "Stopping agents…".into();
            }
            ctx.request_repaint();
            return;
        }
        self.view.allow_quit = true;
        ctx.send_viewport_cmd(egui::ViewportCommand::Close);
    }

    /// Closing the window should first stop running agents.
    pub(crate) fn native_agents_need_shutdown(&self) -> bool {
        self.view.native_quit_deadline.is_none()
            && self
                .view
                .native_agents
                .as_ref()
                .is_some_and(|hub| !hub.is_shut_down())
    }

    pub(crate) fn poll_native_agents(&mut self, ctx: &egui::Context) {
        self.prepare_visible_chat();
        let Some(hub) = self.view.native_agents.as_mut() else {
            return;
        };
        hub.tick();
        self.announce_waiting_chats();
        let Some(hub) = self.view.native_agents.as_mut() else {
            return;
        };
        if let Some(dir) = &self.native_transcripts_dir {
            for (provider, native, items) in hub.take_dirty_transcripts() {
                if let Err(error) =
                    crate::services::agent_transcripts_store::save(dir, provider, &native, &items)
                {
                    self.view.status = error;
                }
            }
        }
        if let Some(provider) = self.view.agent_panel.take_provider_change()
            && let Some(index) = &self.native_agents_store
        {
            // Forgetting the tab is harmless, so a failed write is not reported.
            let _ = crate::services::agent_panel_store::save(
                &crate::services::agent_panel_store::path_beside(index),
                provider,
            );
        }
        if self.view.native_quit_deadline.is_some() {
            ctx.request_repaint_after(Duration::from_millis(50));
        }
        if let Some(deadline) = self.view.native_quit_deadline
            && (hub.is_shut_down() || std::time::Instant::now() >= deadline)
        {
            self.view.native_quit_deadline = None;
            self.view.allow_quit = true;
            ctx.send_viewport_cmd(egui::ViewportCommand::Close);
            return;
        }
        if hub.registry_dirty
            && let Some(path) = &self.native_agents_store
        {
            match crate::services::agent_sessions_store::save(path, &hub.registry) {
                Ok(()) => hub.registry_dirty = false,
                Err(error) => {
                    // Say it once; the next change retries the save.
                    hub.registry_dirty = false;
                    self.view.status = error;
                }
            }
        }
        if hub.wants_repaint() {
            ctx.request_repaint_after(POLL_INTERVAL);
        }
    }

    /// The chat the panel shows must have its saved conversation loaded, however
    /// it came to be shown: a tab click does this itself, but at startup the
    /// remembered tab is simply there.
    fn prepare_visible_chat(&mut self) {
        if !self.view.agents.open || self.view.native_agents.is_none() {
            return;
        }
        let provider = self.view.agent_panel.active_provider();
        if self.view.agent_panel.mode(provider) != super::agent_panel::TabMode::Chat {
            return;
        }
        if let Some(id) = self.resolve_provider_session(provider)
            && self
                .view
                .native_agents
                .as_ref()
                .is_some_and(|hub| !hub.transcript_loaded(id))
        {
            self.prepare_chat(id);
        }
    }

    /// The folder a new chat works in: the open workspace, else the current directory.
    fn chat_workspace(&self) -> std::path::PathBuf {
        chat_workspace_for(self.editor.workspace.as_deref())
    }

    pub(super) fn native_new_session(&mut self, provider: ProviderId, ctx: &egui::Context) {
        if let Some(name) = self.view.agent_panel.missing(provider) {
            self.view.status = format!("{name} is not installed; see the {} tab", provider.label());
            return;
        }
        let workspace = self.chat_workspace();
        let Some(hub) = self.view.native_agents.as_mut() else {
            self.view.status = "Native agents are not enabled".into();
            return;
        };
        let id = hub.create_session(provider, workspace);
        self.open_chat(id, ctx);
    }

    pub(super) fn open_chat(&mut self, id: SessionId, ctx: &egui::Context) {
        let known = self
            .view
            .native_agents
            .as_ref()
            .is_some_and(|hub| hub.registry.get(id).is_some());
        if !known {
            return;
        }
        let provider = self
            .view
            .native_agents
            .as_ref()
            .and_then(|hub| hub.registry.get(id))
            .map(|record| record.provider);
        let Some(provider) = provider else {
            return;
        };
        self.prepare_chat(id);
        self.view.agents.open = true;
        self.view.agent_panel.show_session(provider, id);
        ctx.request_repaint();
    }

    /// Load the cached transcript and start the session's backend if it is not ready.
    fn prepare_chat(&mut self, id: SessionId) {
        self.load_cached_transcript(id);
        if let Some(hub) = self.view.native_agents.as_mut() {
            hub.ensure_ready(id);
        }
    }

    /// Show what was said in this chat the last time, read from the cache. Done
    /// once per session per run, and only into an empty conversation.
    fn load_cached_transcript(&mut self, id: SessionId) {
        let Some(hub) = self.view.native_agents.as_mut() else {
            return;
        };
        if hub.transcript_loaded(id) {
            return;
        }
        let key = hub
            .registry
            .get(id)
            .and_then(|r| r.native.clone().map(|native| (r.provider, native)));
        let (Some(dir), Some((provider, native))) = (&self.native_transcripts_dir, key) else {
            hub.restore_transcript(id, Vec::new());
            return;
        };
        match crate::services::agent_transcripts_store::load(dir, provider, &native) {
            Ok(items) => hub.restore_transcript(id, items),
            Err(error) => {
                // Leave the file alone and start this chat's view empty.
                hub.restore_transcript(id, Vec::new());
                self.view.status = error;
            }
        }
    }

    pub(super) fn chat_send(&mut self, id: SessionId) {
        let text = self.view.agent_panel.take_draft(id);
        let attachments = self.view.agent_panel.take_attachments(id);
        if text.trim().is_empty() && attachments.is_empty() {
            self.view.agent_panel.restore_draft(id, text);
            return;
        }
        let Some(hub) = self.view.native_agents.as_mut() else {
            self.view.agent_panel.restore_draft(id, text);
            self.view.agent_panel.restore_attachments(id, attachments);
            return;
        };
        let mut input = Vec::new();
        if !text.trim().is_empty() {
            input.push(InputBlock::Text(text.clone()));
        }
        match chat_attachments::blocks(&*self.file_system, &attachments) {
            Ok(blocks) => input.extend(blocks),
            Err(error) => {
                // A moved or oversized file stops the send; the draft and chips stay.
                self.view.agent_panel.restore_draft(id, text);
                self.view.agent_panel.restore_attachments(id, attachments);
                self.view.status = error.to_string();
                return;
            }
        }
        if let Err(error) = hub.send(id, input) {
            // Nothing was sent: keep what the user typed and attached.
            self.view.agent_panel.restore_draft(id, text);
            self.view.agent_panel.restore_attachments(id, attachments);
            self.view.status = format!("Could not send the message: {error:?}");
        }
    }

    pub(super) fn chat_stop(&mut self, id: SessionId) {
        if let Some(hub) = self.view.native_agents.as_mut() {
            hub.interrupt(id);
        }
    }

    pub(super) fn chat_cancel_queued(&mut self, id: SessionId, ticket: Ticket) {
        if let Some(hub) = self.view.native_agents.as_mut() {
            hub.cancel_queued(id, ticket);
        }
    }

    pub(super) fn chat_edit_queued(&mut self, id: SessionId, ticket: Ticket, text: &str) {
        let saved = self
            .view
            .native_agents
            .as_mut()
            .is_some_and(|hub| hub.edit_queued(id, ticket, text));
        if !saved {
            self.view.status =
                "That message already started or is empty; it was not changed".into();
        }
    }

    pub(super) fn chat_move_queued(&mut self, id: SessionId, ticket: Ticket, direction: QueueMove) {
        let moved = self
            .view
            .native_agents
            .as_mut()
            .is_some_and(|hub| hub.move_queued(id, ticket, direction));
        if !moved {
            self.view.status = "That message cannot move any further".into();
        }
    }

    /// Fill an empty composer with a starting prompt. An existing draft is never
    /// replaced, and nothing is sent: the user reviews the text first.
    pub(super) fn chat_suggest(&mut self, id: SessionId, suggestion: ChatSuggestion) {
        if !self.view.agent_panel.draft_mut(id).trim().is_empty() {
            self.view.status = "Clear the message box first; your draft was kept".into();
            return;
        }
        if suggestion.needs_repository() && self.view.source_control.snapshot.is_none() {
            self.view.status = "Open a folder with a Git repository to review changes".into();
            return;
        }
        *self.view.agent_panel.draft_mut(id) = suggestion.prompt().to_string();
        self.view.agent_panel.request_composer_focus();
    }

    pub(super) fn chat_approval(
        &mut self,
        id: SessionId,
        token: RequestToken,
        decision: ApprovalDecisionId,
        note: Option<String>,
    ) {
        if let Some(hub) = self.view.native_agents.as_mut() {
            hub.reply_approval(id, token, decision, note);
        }
    }

    pub(super) fn chat_answer(&mut self, id: SessionId, token: RequestToken, reply: QuestionReply) {
        if let Some(hub) = self.view.native_agents.as_mut() {
            hub.reply_question(id, token, reply);
        }
    }

    pub(super) fn chat_set_config(&mut self, id: SessionId, option: String, value: String) {
        let Some(hub) = self.view.native_agents.as_mut() else {
            return;
        };
        let patch = lumen_agent_core::api::ConfigPatch {
            values: vec![(option, value)],
            ..Default::default()
        };
        if !hub.set_config(id, patch) {
            self.view.status = "The session is not ready yet; try again in a moment".into();
        }
    }

    pub(super) fn chat_reset_config(&mut self, id: SessionId, option: String) {
        let Some(hub) = self.view.native_agents.as_mut() else {
            return;
        };
        if !hub.set_config(id, lumen_agent_core::api::ConfigPatch::reset(option)) {
            self.view.status = "The session is not ready yet; try again in a moment".into();
        }
    }

    /// After the open folder changed: chats of other folders are stopped and
    /// their processes released.
    pub(super) fn release_agents_outside_workspace(&mut self) {
        let workspace = self.chat_workspace();
        if let Some(hub) = self.view.native_agents.as_mut() {
            hub.release_outside(&workspace);
        }
    }

    pub(super) fn archive_chat(&mut self, id: SessionId) {
        if let Some(hub) = self.view.native_agents.as_mut() {
            hub.archive(id);
        }
        // The tab that was showing it falls back to the provider's latest chat.
        for provider in ProviderId::ALL {
            self.resolve_provider_session(provider);
        }
    }

    pub(super) fn rename_chat(&mut self, id: SessionId, title: &str) {
        let Some(hub) = self.view.native_agents.as_mut() else {
            return;
        };
        if hub.registry.rename(id, title) {
            hub.registry_dirty = true;
        } else {
            self.view.status = "A chat title cannot be empty".into();
        }
    }

    pub(super) fn pin_chat(&mut self, id: SessionId, pinned: bool) {
        if let Some(hub) = self.view.native_agents.as_mut() {
            hub.registry.set_pinned(id, pinned);
            hub.registry_dirty = true;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        app::{agent_hub::AgentHub, command::Command},
        model::{Document, agent_registry::Registry},
    };
    use eframe::egui;
    use lumen_agent_core::{api::AgentBackend, testing::FakeBackend};

    fn fixture() -> (LumenApp, egui::Context) {
        let mut app = LumenApp::default();
        app.editor.workspace = Some(std::env::temp_dir());
        app.editor
            .files
            .push(Document::from_path("a.rs".into(), "fn a() {}".into()));
        app.editor.set_active_index(Some(0));
        let backends: Vec<(ProviderId, Box<dyn AgentBackend>)> = vec![
            (
                ProviderId::Codex,
                Box::new(FakeBackend::new(ProviderId::Codex)),
            ),
            (
                ProviderId::Claude,
                Box::new(FakeBackend::new(ProviderId::Claude)),
            ),
        ];
        app.view.native_agents = Some(AgentHub::new(backends, Registry::new()));
        app.view.agents.open = true;
        let ctx = egui::Context::default();
        crate::ui::theme::configure_ui(&ctx);
        (app, ctx)
    }

    fn frame(app: &mut LumenApp, ctx: &egui::Context, width: f32) -> egui::FullOutput {
        // A floating panel is measured, unseen, in the first frame it opens.
        frame_with_events(app, ctx, width, vec![]);
        frame_with_events(app, ctx, width, vec![])
    }

    fn frame_with_events(
        app: &mut LumenApp,
        ctx: &egui::Context,
        width: f32,
        events: Vec<egui::Event>,
    ) -> egui::FullOutput {
        ctx.run(
            egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(width, 700.0),
                )),
                events,
                ..Default::default()
            },
            |ctx| {
                app.render_component(ctx, |w| w.agent_panel(ctx));
                app.render_component(ctx, |w| w.editor(ctx));
            },
        )
    }

    fn has_text(output: &egui::FullOutput, needle: &str) -> bool {
        output
            .shapes
            .iter()
            .any(|s| matches!(&s.shape, egui::Shape::Text(t) if t.galley.job.text.contains(needle)))
    }

    fn settle(app: &mut LumenApp, ctx: &egui::Context) {
        for _ in 0..50 {
            app.poll_native_agents(ctx);
            std::thread::sleep(Duration::from_millis(2));
        }
    }

    #[test]
    fn a_new_chat_opens_in_the_panel_and_never_in_the_editor_strip() {
        let (mut app, ctx) = fixture();
        app.view.agents.open = false;
        app.execute(Command::NativeNewSession(ProviderId::Claude), &ctx);
        let id = app
            .view
            .agent_panel
            .visible_chat()
            .expect("the chat is shown in the panel");
        assert!(app.view.agents.open, "creating a chat reveals the panel");
        assert_eq!(app.view.agent_panel.active_provider(), ProviderId::Claude);
        assert!(!app.view.page_tab_active(), "the editor area is untouched");
        let output = frame(&mut app, &ctx, 1000.0);
        assert!(has_text(&output, "Claude Code"), "provider tab");
        assert!(has_text(&output, "Codex"), "every provider has a tab");
        assert!(has_text(&output, "Ask Claude Code anything"));
        assert!(
            has_text(&output, "New chat"),
            "the session title heads the chat"
        );
        assert!(
            app.view
                .native_agents
                .as_ref()
                .unwrap()
                .registry
                .get(id)
                .is_some()
        );
        assert_eq!(app.view.agent_panel.visible_chat(), Some(id));
    }

    #[test]
    fn sending_a_draft_runs_a_turn_and_shows_the_conversation() {
        let (mut app, ctx) = fixture();
        app.execute(Command::NativeNewSession(ProviderId::Codex), &ctx);
        let id = app.view.agent_panel.visible_chat().unwrap();
        app.execute(Command::ChatSend(id), &ctx);
        assert!(
            app.view
                .native_agents
                .as_ref()
                .unwrap()
                .live(id)
                .unwrap()
                .prompts
                .is_empty(),
            "blank drafts are not sent"
        );
        app.view
            .agent_panel
            .draft_mut(id)
            .push_str("hello fake agent");
        app.execute(Command::ChatSend(id), &ctx);
        assert_eq!(app.view.agent_panel.draft(id), "", "the draft is consumed");
        settle(&mut app, &ctx);
        let output = frame(&mut app, &ctx, 1000.0);
        assert!(has_text(&output, "hello fake agent"));
        let hub = app.view.native_agents.as_ref().unwrap();
        assert_eq!(hub.status(id), crate::app::agent_hub::SessionStatus::Idle);
        assert!(hub.registry_dirty);
    }

    struct Picks(Vec<std::path::PathBuf>);
    impl crate::services::FileDialogs for Picks {
        fn open_file(&self) -> Option<std::path::PathBuf> {
            None
        }
        fn open_folder(&self) -> Option<std::path::PathBuf> {
            None
        }
        fn save_as(&self, _: &str) -> Option<std::path::PathBuf> {
            None
        }
        fn pick_attachments(&self) -> Vec<std::path::PathBuf> {
            self.0.clone()
        }
    }

    fn scratch(name: &str) -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!("lumen-attach-{}-{name}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn user_messages(app: &LumenApp, id: SessionId) -> Vec<String> {
        app.view
            .native_agents
            .as_ref()
            .unwrap()
            .live(id)
            .unwrap()
            .model
            .items
            .iter()
            .filter_map(|i| match &i.kind {
                lumen_agent_core::model::ItemKind::User(t) => Some(t.clone()),
                _ => None,
            })
            .collect()
    }

    #[test]
    fn attached_files_and_images_are_sent_with_the_message_and_clear_afterwards() {
        let dir = scratch("send");
        let note = dir.join("note.rs");
        let shot = dir.join("shot.dat");
        std::fs::write(&note, "fn n() {}").unwrap();
        std::fs::write(&shot, b"\x89PNG\r\n\x1a\nrest").unwrap();
        let (mut app, ctx) = fixture();
        app.dialogs = Box::new(Picks(vec![note.clone(), shot.clone()]));
        app.execute(Command::NativeNewSession(ProviderId::Claude), &ctx);
        let id = app.view.agent_panel.visible_chat().unwrap();
        settle(&mut app, &ctx);
        app.execute(Command::ChatAttach(id), &ctx);
        let kinds: Vec<_> = app
            .view
            .agent_panel
            .attachments(id)
            .iter()
            .map(|a| a.image_type)
            .collect();
        assert_eq!(
            kinds,
            [None, Some("image/png")],
            "type comes from the bytes"
        );
        frame(&mut app, &ctx, 1000.0);
        let output = frame(&mut app, &ctx, 1000.0);
        assert!(has_text(&output, "note.rs"), "chips show the file name");
        assert!(has_text(&output, "shot.dat"));

        // Attachments alone are enough to send.
        app.execute(Command::ChatSend(id), &ctx);
        assert!(
            app.view.agent_panel.attachments(id).is_empty(),
            "chips clear on send"
        );
        settle(&mut app, &ctx);
        let shown = user_messages(&app, id).join("\n");
        assert!(shown.contains(&format!("@{}", note.display())) && shown.contains("image/png"));
        std::fs::remove_dir_all(dir).ok();
    }

    #[test]
    fn a_cancelled_picker_and_refused_files_attach_nothing() {
        let dir = scratch("refuse");
        let file = dir.join("a.txt");
        std::fs::write(&file, "x").unwrap();
        let (mut app, ctx) = fixture();
        app.execute(Command::NativeNewSession(ProviderId::Claude), &ctx);
        let id = app.view.agent_panel.visible_chat().unwrap();
        app.dialogs = Box::new(Picks(Vec::new()));
        app.execute(Command::ChatAttach(id), &ctx);
        assert!(app.view.agent_panel.attachments(id).is_empty());

        app.attach_paths(id, vec![dir.clone(), dir.join("missing.txt")]);
        assert!(app.view.agent_panel.attachments(id).is_empty());
        assert!(app.view.status.contains("Could not read") || app.view.status.contains("folder"));

        app.attach_paths(id, vec![file.clone(), file.clone()]);
        assert_eq!(
            app.view.agent_panel.attachments(id).len(),
            1,
            "no duplicates"
        );
        assert!(app.view.status.contains("already attached"));
        app.execute(Command::ChatDetach(id, file), &ctx);
        assert!(app.view.agent_panel.attachments(id).is_empty());
        std::fs::remove_dir_all(dir).ok();
    }

    #[test]
    fn a_file_gone_before_sending_keeps_the_draft_and_chips() {
        let dir = scratch("gone");
        let file = dir.join("a.txt");
        std::fs::write(&file, "x").unwrap();
        let (mut app, ctx) = fixture();
        app.execute(Command::NativeNewSession(ProviderId::Claude), &ctx);
        let id = app.view.agent_panel.visible_chat().unwrap();
        app.attach_paths(id, vec![file.clone()]);
        app.view.agent_panel.draft_mut(id).push_str("look at this");
        std::fs::remove_file(&file).unwrap();
        app.execute(Command::ChatSend(id), &ctx);
        assert_eq!(app.view.agent_panel.draft(id), "look at this");
        assert_eq!(app.view.agent_panel.attachments(id).len(), 1);
        assert!(app.view.status.contains("gone"));
        assert!(user_messages(&app, id).is_empty(), "nothing was sent");
        std::fs::remove_dir_all(dir).ok();
    }

    #[test]
    fn history_lists_one_providers_sessions_and_archiving_falls_back() {
        let (mut app, ctx) = fixture();
        app.execute(Command::NativeNewSession(ProviderId::Codex), &ctx);
        let codex = app.view.agent_panel.visible_chat().unwrap();
        app.execute(Command::NativeNewSession(ProviderId::Claude), &ctx);
        let claude = app.view.agent_panel.visible_chat().unwrap();
        app.execute(Command::NativeNewSession(ProviderId::Claude), &ctx);
        let newest_claude = app.view.agent_panel.visible_chat().unwrap();
        assert_ne!(claude, newest_claude);
        app.execute(Command::AgentSelectProvider(ProviderId::Codex), &ctx);
        assert_eq!(app.view.agent_panel.visible_chat(), Some(codex));
        app.execute(Command::AgentToggleHistory(ProviderId::Codex), &ctx);
        for width in [700.0, 1000.0, 1600.0] {
            let output = frame(&mut app, &ctx, width);
            assert!(has_text(&output, "Back to chat"), "width {width}");
            assert!(has_text(&output, "Previous chats"));
        }
        // Claude's tab still shows its own current chat, in chat mode.
        app.execute(Command::AgentSelectProvider(ProviderId::Claude), &ctx);
        assert_eq!(app.view.agent_panel.visible_chat(), Some(newest_claude));
        app.execute(Command::PinChat(codex, true), &ctx);
        assert!(
            app.view
                .native_agents
                .as_ref()
                .unwrap()
                .registry
                .get(codex)
                .unwrap()
                .pinned
        );
        app.execute(Command::ArchiveChat(newest_claude), &ctx);
        assert_eq!(
            app.view.agent_panel.current(ProviderId::Claude),
            Some(claude),
            "falls back to the provider's other session"
        );
        app.execute(Command::ArchiveChat(claude), &ctx);
        assert_eq!(app.view.agent_panel.current(ProviderId::Claude), None);
        let output = frame(&mut app, &ctx, 1000.0);
        assert!(has_text(&output, "Start chat"), "empty state is offered");
        let hub = app.view.native_agents.as_ref().unwrap();
        assert_eq!(hub.registry.listing(None, false).len(), 1);
    }

    #[test]
    fn renaming_a_session_keeps_the_title_and_refuses_empty_ones() {
        let (mut app, ctx) = fixture();
        app.execute(Command::NativeNewSession(ProviderId::Codex), &ctx);
        let id = app.view.agent_panel.visible_chat().unwrap();
        app.execute(Command::RenameChat(id, "  Release notes ".into()), &ctx);
        let title = |app: &LumenApp| {
            app.view
                .native_agents
                .as_ref()
                .unwrap()
                .registry
                .get(id)
                .unwrap()
                .title
                .clone()
        };
        assert_eq!(title(&app), "Release notes");
        app.execute(Command::RenameChat(id, "   ".into()), &ctx);
        assert_eq!(title(&app), "Release notes");
        assert!(app.view.status.contains("cannot be empty"));
    }

    #[test]
    fn chat_commands_without_native_agents_do_nothing() {
        let mut app = LumenApp::default();
        let ctx = egui::Context::default();
        app.execute(Command::NativeNewSession(ProviderId::Codex), &ctx);
        app.execute(Command::OpenChat(SessionId(1)), &ctx);
        assert_eq!(app.view.agent_panel.current(ProviderId::Codex), None);
        assert!(app.view.status.contains("not enabled"));
    }

    #[test]
    fn the_chat_header_offers_the_session_settings_and_changing_one_applies_it() {
        let (mut app, ctx) = fixture();
        app.execute(Command::NativeNewSession(ProviderId::Claude), &ctx);
        let id = app.view.agent_panel.visible_chat().unwrap();
        settle(&mut app, &ctx);
        let output = frame(&mut app, &ctx, 1000.0);
        assert!(has_text(&output, "Fast"), "the model selector is shown");
        assert!(
            !has_text(&output, "Verbose"),
            "other options are behind the configuration menu"
        );
        app.execute(
            Command::ChatSetConfig(id, "model".into(), "smart".into()),
            &ctx,
        );
        settle(&mut app, &ctx);
        let output = frame(&mut app, &ctx, 1000.0);
        assert!(has_text(&output, "Smart"), "the selector shows the change");
        let hub = app.view.native_agents.as_ref().unwrap();
        let config = hub.live(id).unwrap().model.config.as_ref().unwrap();
        assert_eq!(config.get("model").unwrap().current, "smart");
    }

    #[test]
    fn the_composer_fits_a_narrow_agent_panel() {
        let (mut app, ctx) = fixture();
        app.execute(Command::NativeNewSession(ProviderId::Codex), &ctx);
        for width in [260.0_f32, 340.0, 700.0] {
            frame(&mut app, &ctx, width);
            let output = frame(&mut app, &ctx, width);
            let mut found = false;
            for clipped in &output.shapes {
                if let egui::Shape::Text(text) = &clipped.shape
                    && text.galley.job.text.contains("Send")
                {
                    found = true;
                    let right = text.pos.x + text.galley.size().x;
                    assert!(
                        right <= width,
                        "Send ends at {right}, past a {width}px window"
                    );
                }
            }
            assert!(found, "composer drawn at {width}");
        }
    }

    #[test]
    fn panel_header_and_controls_keep_their_edges_at_every_window_width() {
        let (mut app, ctx) = fixture();
        app.execute(Command::NativeNewSession(ProviderId::Codex), &ctx);
        settle(&mut app, &ctx);
        let mut right_gaps = Vec::new();
        for width in [700.0_f32, 1000.0, 1600.0] {
            // Only the panel: narrow windows draw it over the editor's own buttons.
            let mut draw = || {
                ctx.run(
                    egui::RawInput {
                        screen_rect: Some(egui::Rect::from_min_size(
                            egui::Pos2::ZERO,
                            egui::vec2(width, 700.0),
                        )),
                        ..Default::default()
                    },
                    |ctx| app.render_component(ctx, |w| w.agent_panel(ctx)),
                )
            };
            draw();
            let output = draw();
            let rect_of = |needle: &str| {
                output
                    .shapes
                    .iter()
                    .find_map(|clipped| match &clipped.shape {
                        egui::Shape::Text(text) if text.galley.job.text.contains(needle) => {
                            Some(text.galley.rect.translate(text.pos.to_vec2()))
                        }
                        _ => None,
                    })
                    .unwrap_or_else(|| panic!("{needle:?} not drawn at width {width}"))
            };
            let tab = rect_of("Codex");
            let close = rect_of(crate::icon::X);
            let history = rect_of(crate::icon::HISTORY);
            let new_chat = rect_of(crate::icon::PLUS);
            assert!(tab.left() > width - 380.0, "tabs stay in the panel");
            assert!(tab.right() < close.left(), "tabs left of the close action");
            assert!(history.right() < new_chat.left(), "stable button order");
            assert!(new_chat.right() <= width && close.right() <= width);
            right_gaps.push(width - new_chat.right());
        }
        assert!(
            right_gaps
                .windows(2)
                .all(|pair| (pair[0] - pair[1]).abs() < 1.0),
            "the buttons stay anchored to the right edge: {right_gaps:?}"
        );
    }

    #[test]
    fn wide_content_never_widens_the_panel() {
        let (mut app, ctx) = fixture();
        app.execute(Command::NativeNewSession(ProviderId::Codex), &ctx);
        let id = app.view.agent_panel.visible_chat().unwrap();
        let tab_left = |output: &egui::FullOutput| {
            output
                .shapes
                .iter()
                .find_map(|clipped| match &clipped.shape {
                    egui::Shape::Text(text) if text.galley.job.text == "Codex" => Some(text.pos.x),
                    _ => None,
                })
        };
        frame(&mut app, &ctx, 1000.0);
        let before = tab_left(&frame(&mut app, &ctx, 1000.0)).expect("tab drawn");
        let long = "x".repeat(600);
        app.view
            .agent_panel
            .draft_mut(id)
            .push_str(&format!("{long} {long}"));
        app.execute(Command::ChatSend(id), &ctx);
        settle(&mut app, &ctx);
        for _ in 0..3 {
            frame(&mut app, &ctx, 1000.0);
        }
        let after = tab_left(&frame(&mut app, &ctx, 1000.0)).expect("tab drawn");
        assert!(
            (before - after).abs() < 1.0,
            "panel edge moved from {before} to {after}"
        );
    }

    #[test]
    fn session_rows_have_a_spoken_name_with_their_status() {
        let (mut app, ctx) = fixture();
        ctx.enable_accesskit();
        app.execute(Command::NativeNewSession(ProviderId::Codex), &ctx);
        app.execute(Command::AgentToggleHistory(ProviderId::Codex), &ctx);
        settle(&mut app, &ctx);
        let mut labels = Vec::new();
        for _ in 0..3 {
            let output = frame(&mut app, &ctx, 1000.0);
            labels.extend(
                output
                    .platform_output
                    .accesskit_update
                    .iter()
                    .flat_map(|update| update.nodes.iter())
                    .filter_map(|(_, node)| node.label().map(str::to_owned)),
            );
        }
        assert!(
            labels.iter().any(|label| label.starts_with("New chat, ")),
            "{labels:?}"
        );
    }

    #[test]
    fn messages_are_told_apart_and_permissions_and_working_state_are_clear() {
        let (mut app, ctx) = fixture();
        app.execute(Command::NativeNewSession(ProviderId::Codex), &ctx);
        let id = app.view.agent_panel.visible_chat().unwrap();
        app.view
            .agent_panel
            .draft_mut(id)
            .push_str("approve: touch file");
        app.execute(Command::ChatSend(id), &ctx);
        settle(&mut app, &ctx);
        for width in [620.0, 1000.0, 1800.0] {
            frame(&mut app, &ctx, width);
            let output = frame(&mut app, &ctx, width);
            assert!(
                has_text(&output, "approve: touch file"),
                "your message, in its bubble, at {width}"
            );
            assert!(has_text(&output, "Codex"), "agent label at {width}");
            assert!(has_text(&output, "Permission needed"), "{width}");
            assert!(
                has_text(&output, "1 approval needed"),
                "the pinned strip flags the pending approval at {width}"
            );
            // The turn is waiting on a permission, so a new message queues.
            assert!(has_text(&output, "Queue"), "composer at {width}");
            assert!(has_text(&output, "Fast"), "model selector at {width}");
        }
        let request = app
            .view
            .native_agents
            .as_ref()
            .unwrap()
            .live(id)
            .unwrap()
            .model
            .pending_approvals[0]
            .clone();
        let allow = request
            .choices
            .iter()
            .find(|c| c.allows)
            .unwrap()
            .id
            .clone();
        app.execute(Command::ChatApproval(id, request.token, allow, None), &ctx);
        app.view
            .agent_panel
            .draft_mut(id)
            .push_str("slow: keep going");
        app.execute(Command::ChatSend(id), &ctx);
        settle(&mut app, &ctx);
        let output = frame(&mut app, &ctx, 1000.0);
        assert!(has_text(&output, "Working"), "a clear working state");
        assert!(
            has_text(&output, "Stop"),
            "stop replaces nothing but is offered"
        );
        app.execute(Command::ChatStop(id), &ctx);
        settle(&mut app, &ctx);
        let output = frame(&mut app, &ctx, 1000.0);
        assert!(!has_text(&output, "Working"));
        assert!(!has_text(&output, "Stop"));
    }

    /// Where text reading exactly `needle` is drawn, if it is visible.
    fn exact_text_rect(output: &egui::FullOutput, needle: &str) -> Option<egui::Rect> {
        output.shapes.iter().find_map(|shape| match &shape.shape {
            egui::Shape::Text(text) if text.galley.job.text == needle => {
                let rect = text.galley.rect.translate(text.pos.to_vec2());
                shape.clip_rect.contains_rect(rect).then_some(rect)
            }
            _ => None,
        })
    }

    fn click_at(app: &mut LumenApp, ctx: &egui::Context, at: egui::Pos2) {
        frame_with_events(app, ctx, 1000.0, vec![egui::Event::PointerMoved(at)]);
        for pressed in [true, false] {
            frame_with_events(
                app,
                ctx,
                1000.0,
                vec![egui::Event::PointerButton {
                    pos: at,
                    button: egui::PointerButton::Primary,
                    pressed,
                    modifiers: egui::Modifiers::NONE,
                }],
            );
        }
    }

    /// A frame after panels and scroll areas have taken their new sizes, which
    /// they read from the frame before.
    fn settled_frame(app: &mut LumenApp, ctx: &egui::Context) -> egui::FullOutput {
        frame(app, ctx, 1000.0);
        frame(app, ctx, 1000.0);
        frame(app, ctx, 1000.0)
    }

    fn click_text(app: &mut LumenApp, ctx: &egui::Context, needle: &str) -> egui::FullOutput {
        let output = settled_frame(app, ctx);
        let at = exact_text_rect(&output, needle)
            .unwrap_or_else(|| panic!("{needle:?} is on screen"))
            .center();
        click_at(app, ctx, at);
        settled_frame(app, ctx)
    }

    fn press(app: &mut LumenApp, ctx: &egui::Context, key: egui::Key, modifiers: egui::Modifiers) {
        frame_with_events(
            app,
            ctx,
            1000.0,
            vec![egui::Event::Key {
                key,
                physical_key: None,
                pressed: true,
                repeat: false,
                modifiers,
            }],
        );
    }

    /// The card's Skip button: the close glyph on the row of its step count.
    fn skip_button(output: &egui::FullOutput) -> egui::Pos2 {
        let step = visible_text_rect(output, "/2").expect("the step count");
        output
            .shapes
            .iter()
            .find_map(|shape| match &shape.shape {
                egui::Shape::Text(text) if text.galley.job.text == crate::icon::X => {
                    let rect = text.galley.rect.translate(text.pos.to_vec2());
                    (rect.left() > step.right() && (rect.center().y - step.center().y).abs() < 6.0)
                        .then_some(rect.center())
                }
                _ => None,
            })
            .expect("Skip beside the step count")
    }

    /// A chat whose agent has just asked the scripted two questions.
    fn asked_chat(app: &mut LumenApp, ctx: &egui::Context) -> SessionId {
        app.execute(Command::NativeNewSession(ProviderId::Codex), ctx);
        let id = app.view.agent_panel.visible_chat().unwrap();
        app.view.agent_panel.draft_mut(id).push_str("ask: pick");
        app.execute(Command::ChatSend(id), ctx);
        settle(app, ctx);
        settled_frame(app, ctx);
        id
    }

    fn agent_said(app: &LumenApp, id: SessionId) -> Vec<String> {
        app.view
            .native_agents
            .as_ref()
            .unwrap()
            .live(id)
            .unwrap()
            .model
            .items
            .iter()
            .filter_map(|item| match &item.kind {
                lumen_agent_core::model::ItemKind::Agent { text, .. } => Some(text.clone()),
                _ => None,
            })
            .collect()
    }

    #[test]
    fn an_agents_questions_are_answered_one_at_a_time_above_the_message_box() {
        let (mut app, ctx) = fixture();
        let id = asked_chat(&mut app, &ctx);
        let output = frame(&mut app, &ctx, 1000.0);
        for text in ["Pick", "Which one?", "1/2", "The first", "The second"] {
            assert!(has_text(&output, text), "{text}");
        }
        assert!(
            !has_text(&output, "Which extras?"),
            "one question at a time"
        );
        assert!(
            !has_text(&output, "cannot show questions"),
            "the question is shown, not refused"
        );
        let question = exact_text_rect(&output, "Which one?").unwrap();
        let send = visible_text_rect(&output, "Queue").expect("the composer");
        assert!(
            question.bottom() < send.top(),
            "docked above the message box"
        );
        // Next waits for an answer; choosing one moves on.
        let output = click_text(&mut app, &ctx, "Next");
        assert!(has_text(&output, "Which one?"), "nothing chosen yet");
        click_text(&mut app, &ctx, "b");
        let output = click_text(&mut app, &ctx, "Next");
        for text in [
            "Which extras?",
            "2/2",
            "Choose any that apply",
            "Back",
            "Submit",
        ] {
            assert!(has_text(&output, text), "{text}");
        }
        // Several answers toggle; Back keeps what was chosen.
        click_text(&mut app, &ctx, "x");
        click_text(&mut app, &ctx, "y");
        click_text(&mut app, &ctx, "x");
        click_text(&mut app, &ctx, "Back");
        click_text(&mut app, &ctx, "Next");
        click_text(&mut app, &ctx, "Submit");
        settle(&mut app, &ctx);
        let output = frame(&mut app, &ctx, 1000.0);
        assert_eq!(agent_said(&app, id), ["answers: b | y"]);
        assert!(!has_text(&output, "Which extras?"), "the card is gone");
        assert!(
            app.view
                .native_agents
                .as_ref()
                .unwrap()
                .live(id)
                .unwrap()
                .model
                .pending_questions
                .is_empty()
        );
    }

    #[test]
    fn typed_words_answer_a_question_and_skipping_lets_the_agent_carry_on() {
        let (mut app, ctx) = fixture();
        let id = asked_chat(&mut app, &ctx);
        let output = frame(&mut app, &ctx, 1000.0);
        let field = visible_text_rect(&output, "Or type your own answer").expect("a typed answer");
        click_at(&mut app, &ctx, field.center());
        frame_with_events(
            &mut app,
            &ctx,
            1000.0,
            vec![egui::Event::Text("my own".into())],
        );
        press(&mut app, &ctx, egui::Key::Enter, egui::Modifiers::NONE);
        let output = frame(&mut app, &ctx, 1000.0);
        assert!(
            has_text(&output, "Which extras?"),
            "Enter in the field moves on"
        );
        let output = settled_frame(&mut app, &ctx);
        click_at(&mut app, &ctx, skip_button(&output));
        settle(&mut app, &ctx);
        assert_eq!(agent_said(&app, id), ["answers: skipped"]);
    }

    #[test]
    fn keys_answer_only_while_the_card_has_focus() {
        let (mut app, ctx) = fixture();
        let id = asked_chat(&mut app, &ctx);
        frame(&mut app, &ctx, 1000.0);
        // Typing in the message box is not taken by the card.
        app.view.agent_panel.request_composer_focus();
        frame(&mut app, &ctx, 1000.0);
        frame_with_events(&mut app, &ctx, 1000.0, vec![egui::Event::Text("2".into())]);
        press(&mut app, &ctx, egui::Key::Num2, egui::Modifiers::NONE);
        frame(&mut app, &ctx, 1000.0);
        assert_eq!(
            app.view.agent_panel.draft(id),
            "2",
            "the digit went to the draft"
        );
        let output = frame(&mut app, &ctx, 1000.0);
        assert!(
            has_text(&output, "1/2"),
            "no answer was chosen by the digit"
        );
        // With an option focused, digits choose and the arrows move.
        click_text(&mut app, &ctx, "a");
        press(&mut app, &ctx, egui::Key::Num2, egui::Modifiers::NONE);
        press(&mut app, &ctx, egui::Key::Enter, egui::Modifiers::COMMAND);
        let output = frame(&mut app, &ctx, 1000.0);
        assert!(
            has_text(&output, "Which extras?"),
            "Ctrl/Cmd+Enter moves on"
        );
        press(&mut app, &ctx, egui::Key::Num1, egui::Modifiers::NONE);
        press(&mut app, &ctx, egui::Key::ArrowDown, egui::Modifiers::NONE);
        press(&mut app, &ctx, egui::Key::Space, egui::Modifiers::NONE);
        press(&mut app, &ctx, egui::Key::Enter, egui::Modifiers::COMMAND);
        settle(&mut app, &ctx);
        assert_eq!(agent_said(&app, id), ["answers: b | x, y"]);
        // Escape skips, again only from the card.
        app.view.agent_panel.draft_mut(id).clear();
        app.view.agent_panel.draft_mut(id).push_str("ask: again");
        app.execute(Command::ChatSend(id), &ctx);
        settle(&mut app, &ctx);
        click_text(&mut app, &ctx, "b");
        press(&mut app, &ctx, egui::Key::Escape, egui::Modifiers::NONE);
        settle(&mut app, &ctx);
        assert_eq!(agent_said(&app, id).last().unwrap(), "answers: skipped");
    }

    /// A chat whose agent has just proposed the scripted plan.
    fn planned_chat(app: &mut LumenApp, ctx: &egui::Context) -> SessionId {
        app.execute(Command::NativeNewSession(ProviderId::Codex), ctx);
        let id = app.view.agent_panel.visible_chat().unwrap();
        app.view
            .agent_panel
            .draft_mut(id)
            .push_str("plan: a scanner");
        app.execute(Command::ChatSend(id), ctx);
        settle(app, ctx);
        settled_frame(app, ctx);
        id
    }

    /// The glyph drawn on the same row as, and right of, the text `beside`.
    fn glyph_beside(output: &egui::FullOutput, beside: &str, glyph: &str) -> egui::Pos2 {
        let anchor = exact_text_rect(output, beside).expect("the anchor text");
        output
            .shapes
            .iter()
            .find_map(|shape| match &shape.shape {
                egui::Shape::Text(text) if text.galley.job.text == glyph => {
                    let rect = text.galley.rect.translate(text.pos.to_vec2());
                    (rect.left() > anchor.right()
                        && (rect.center().y - anchor.center().y).abs() < 6.0)
                        .then_some(rect.center())
                }
                _ => None,
            })
            .expect("the glyph beside it")
    }

    #[test]
    fn a_proposed_plan_is_read_above_the_message_box_and_approved() {
        let (mut app, ctx) = fixture();
        let id = planned_chat(&mut app, &ctx);
        let output = settled_frame(&mut app, &ctx);
        for text in [
            "Scanner",
            "Context",
            "Read the build files.",
            "Open",
            "Approve and accept edits",
            "Approve",
            "Keep planning",
            "Feedback for the agent (optional)",
        ] {
            assert!(has_text(&output, text), "{text}");
        }
        assert!(
            !has_text(&output, "Permission needed") && !has_text(&output, "approval needed"),
            "the plan is reviewed in its card, not as a tool approval"
        );
        let body = visible_text_rect(&output, "Read the build files.").unwrap();
        let composer = visible_text_rect(&output, "Queue").expect("the composer");
        assert!(
            body.bottom() < composer.top(),
            "docked above the message box"
        );
        click_text(&mut app, &ctx, "Approve and accept edits");
        settle(&mut app, &ctx);
        let output = settled_frame(&mut app, &ctx);
        assert_eq!(agent_said(&app, id), ["plan: plan_accept_edits"]);
        assert!(!has_text(&output, "Keep planning"), "the card is gone");
        assert!(
            has_text(&output, "proposed a plan"),
            "the finished steps name the plan"
        );
    }

    #[test]
    fn feedback_keeps_the_agent_planning_and_the_plan_folds_away() {
        let (mut app, ctx) = fixture();
        let id = planned_chat(&mut app, &ctx);
        // Folding keeps the title and the choices.
        let output = settled_frame(&mut app, &ctx);
        click_at(
            &mut app,
            &ctx,
            glyph_beside(&output, "Scanner", crate::icon::CARET_DOWN),
        );
        let output = settled_frame(&mut app, &ctx);
        assert!(!has_text(&output, "Read the build files."), "folded");
        assert!(has_text(&output, "Scanner") && has_text(&output, "Approve"));
        click_at(
            &mut app,
            &ctx,
            glyph_beside(&output, "Scanner", crate::icon::CARET_RIGHT),
        );
        let output = settled_frame(&mut app, &ctx);
        assert!(has_text(&output, "Read the build files."), "unfolded");
        // Open goes to the plan's file.
        click_text(&mut app, &ctx, "Open");
        assert!(
            app.view.status.contains("scanner.md"),
            "{}",
            app.view.status
        );
        // Feedback goes with the refusal, which then says so.
        let field = visible_text_rect(&output, "Feedback for the agent").unwrap();
        click_at(&mut app, &ctx, field.center());
        frame_with_events(
            &mut app,
            &ctx,
            1000.0,
            vec![egui::Event::Text("Use cobra".into())],
        );
        let output = settled_frame(&mut app, &ctx);
        assert!(!has_text(&output, "Keep planning") && has_text(&output, "Send feedback"));
        click_text(&mut app, &ctx, "Send feedback");
        settle(&mut app, &ctx);
        assert_eq!(agent_said(&app, id), ["plan: plan_keep with Use cobra"]);
    }

    fn visible_text_rect(output: &egui::FullOutput, needle: &str) -> Option<egui::Rect> {
        output.shapes.iter().find_map(|shape| match &shape.shape {
            egui::Shape::Text(text) if text.galley.job.text.contains(needle) => {
                let rect = text.galley.rect.translate(text.pos.to_vec2());
                shape.clip_rect.contains_rect(rect).then_some(rect)
            }
            _ => None,
        })
    }

    #[test]
    fn provider_status_keeps_tab_geometry_and_announces_the_background_session() {
        let (mut app, ctx) = fixture();
        ctx.enable_accesskit();
        app.execute(Command::NativeNewSession(ProviderId::Codex), &ctx);
        let codex = app.view.agent_panel.visible_chat().unwrap();
        app.execute(Command::NativeNewSession(ProviderId::Claude), &ctx);
        frame(&mut app, &ctx, 1000.0);
        let output = frame(&mut app, &ctx, 1000.0);
        let before = visible_text_rect(&output, "Claude Code").unwrap();
        app.view
            .agent_panel
            .draft_mut(codex)
            .push_str("approve: inspect background request");
        app.execute(Command::ChatSend(codex), &ctx);
        settle(&mut app, &ctx);
        let output = frame(&mut app, &ctx, 1000.0);
        assert_eq!(visible_text_rect(&output, "Claude Code").unwrap(), before);
        // By its size: a floating panel fades in, so its colors differ a little.
        let dot = output.shapes.iter().find_map(|shape| match &shape.shape {
            egui::Shape::Circle(circle) if circle.radius == 4.0 => Some(circle.center),
            _ => None,
        });
        assert!(dot.unwrap().y < 35.0, "status belongs to the tab");
        let names: Vec<_> = output
            .platform_output
            .accesskit_update
            .iter()
            .flat_map(|update| &update.nodes)
            .filter_map(|(_, node)| node.label())
            .collect();
        assert!(
            names
                .iter()
                .any(|name| name.contains("Codex: Needs your answer")
                    && name.contains("inspect background request")),
            "{names:?}"
        );
        assert_eq!(app.view.agent_panel.active_provider(), ProviderId::Claude);
    }

    #[test]
    fn replies_render_as_markdown_and_wrap_at_every_panel_width() {
        let bullet = "a list item long enough that it cannot fit on one line of the panel";
        for width in [240.0, 380.0, 580.0] {
            let (mut app, ctx) = fixture();
            ctx.data_mut(|data| {
                data.insert_persisted(
                    egui::Id::new("agent_panel"),
                    egui::containers::panel::PanelState {
                        rect: egui::Rect::from_min_size(
                            egui::pos2(1000.0 - width, 0.0),
                            egui::vec2(width, 700.0),
                        ),
                    },
                )
            });
            app.execute(Command::NativeNewSession(ProviderId::Codex), &ctx);
            let id = app.view.agent_panel.visible_chat().unwrap();
            app.view.agent_panel.draft_mut(id).push_str(&format!(
                "\n\n- **Bold lead:** {bullet}\n\n| Column | Another |\n|---|---|\n| a | b |"
            ));
            app.execute(Command::ChatSend(id), &ctx);
            settle(&mut app, &ctx);
            let mut output = frame(&mut app, &ctx, 1000.0);
            for _ in 0..3 {
                output = frame(&mut app, &ctx, 1000.0);
            }
            let panel_left = 1000.0 - width;
            // The reply's list item: its own galley, without the "- " the user typed.
            let item = output
                .shapes
                .iter()
                .find_map(|shape| match &shape.shape {
                    egui::Shape::Text(text) if text.galley.job.text.starts_with("Bold lead:") => {
                        Some((text.galley.clone(), text.pos))
                    }
                    _ => None,
                })
                .unwrap_or_else(|| panic!("rendered list item at {width}"));
            let rect = item.0.rect.translate(item.1.to_vec2());
            assert!(rect.left() > panel_left, "inside the panel at {width}");
            assert!(
                rect.right() <= 1000.0,
                "ends at {} at {width}",
                rect.right()
            );
            if width < 400.0 {
                assert!(item.0.rows.len() > 1, "wraps at {width}");
            }
            assert!(has_text(&output, "Column"), "the table renders at {width}");
            // The reply's text never shows raw table syntax (the user's own message does).
            let raw_reply = output.shapes.iter().any(|shape| {
                matches!(&shape.shape, egui::Shape::Text(t)
                    if t.galley.job.text.starts_with("echo:") && t.galley.job.text.contains("|---|"))
            });
            assert!(!raw_reply, "table syntax shown raw at {width}");
        }
    }

    #[test]
    fn approval_navigation_is_pinned_reveals_the_request_and_disappears_after_stop() {
        for width in [240.0, 300.0, 600.0] {
            let (mut app, ctx) = fixture();
            ctx.style_mut(|style| style.scroll_animation = egui::style::ScrollAnimation::none());
            ctx.data_mut(|data| {
                data.insert_persisted(
                    egui::Id::new("agent_panel"),
                    egui::containers::panel::PanelState {
                        rect: egui::Rect::from_min_size(
                            egui::pos2(1000.0 - width, 0.0),
                            egui::vec2(width, 700.0),
                        ),
                    },
                )
            });
            app.execute(Command::NativeNewSession(ProviderId::Codex), &ctx);
            let id = app.view.agent_panel.visible_chat().unwrap();
            app.view
                .agent_panel
                .draft_mut(id)
                .push_str(&format!("approve: {}", "Review this change.\n".repeat(80)));
            app.execute(Command::ChatSend(id), &ctx);
            settle(&mut app, &ctx);
            for _ in 0..4 {
                frame(&mut app, &ctx, 1000.0);
            }
            // Read old content. The pinned entry point remains visible while the
            // permission card is below the viewport.
            let pointer = egui::pos2(1000.0 - width / 2.0, 150.0);
            frame_with_events(
                &mut app,
                &ctx,
                1000.0,
                vec![
                    egui::Event::PointerMoved(pointer),
                    egui::Event::MouseWheel {
                        unit: egui::MouseWheelUnit::Point,
                        delta: egui::vec2(0.0, 20000.0),
                        modifiers: egui::Modifiers::NONE,
                    },
                ],
            );
            for _ in 0..30 {
                frame(&mut app, &ctx, 1000.0);
            }
            let output = frame(&mut app, &ctx, 1000.0);
            assert!(
                visible_text_rect(&output, "Permission needed").is_none(),
                "scrolled away at {width}"
            );
            assert!(
                visible_text_rect(&output, "1 approval needed").is_some(),
                "pinned count at {width}"
            );
            // The chat title also contains "Review", so match the button's text exactly.
            let review = output
                .shapes
                .iter()
                .find_map(|shape| match &shape.shape {
                    egui::Shape::Text(text) if text.galley.job.text == "Review" => {
                        Some(text.galley.rect.translate(text.pos.to_vec2()).center())
                    }
                    _ => None,
                })
                .unwrap();
            frame_with_events(
                &mut app,
                &ctx,
                1000.0,
                vec![egui::Event::PointerMoved(review)],
            );
            for pressed in [true, false] {
                frame_with_events(
                    &mut app,
                    &ctx,
                    1000.0,
                    vec![egui::Event::PointerButton {
                        pos: review,
                        button: egui::PointerButton::Primary,
                        pressed,
                        modifiers: egui::Modifiers::NONE,
                    }],
                );
            }
            frame(&mut app, &ctx, 1000.0);
            let output = frame(&mut app, &ctx, 1000.0);
            assert!(
                visible_text_rect(&output, "Permission needed").is_some(),
                "request revealed at {width}"
            );
            assert_eq!(
                app.view
                    .native_agents
                    .as_ref()
                    .unwrap()
                    .live(id)
                    .unwrap()
                    .model
                    .pending_approvals
                    .len(),
                1,
                "review never approves"
            );
            app.execute(Command::ChatStop(id), &ctx);
            settle(&mut app, &ctx);
            let output = frame(&mut app, &ctx, 1000.0);
            assert!(
                !has_text(&output, "1 approval needed"),
                "cancelled request removed"
            );
            app.execute(Command::NativeNewSession(ProviderId::Claude), &ctx);
            let output = frame(&mut app, &ctx, 1000.0);
            assert!(
                !has_text(&output, "1 approval needed"),
                "navigation does not leak to another session"
            );
        }
    }

    fn asked(app: &mut LumenApp, ctx: &egui::Context, prompt: &str) -> SessionId {
        app.execute(Command::NativeNewSession(ProviderId::Codex), ctx);
        let id = app.view.agent_panel.visible_chat().unwrap();
        app.view.agent_panel.draft_mut(id).push_str(prompt);
        app.execute(Command::ChatSend(id), ctx);
        settle(app, ctx);
        id
    }

    #[test]
    fn an_edit_shows_every_file_before_it_is_allowed_and_says_editing_until_then() {
        let (mut app, ctx) = fixture();
        let id = asked(&mut app, &ctx, "edit: scan");
        let output = settled_frame(&mut app, &ctx);
        for text in [
            "2 files to review",
            "Not applied yet",
            "scan.rs",
            "-     old_call();",
            "+     new_call();",
            "scan.md",
            "New",
            "+ How scanning works",
        ] {
            assert!(has_text(&output, text), "{text}");
        }
        click_text(&mut app, &ctx, "Allow once");
        settle(&mut app, &ctx);
        let hub = app.view.native_agents.as_ref().unwrap();
        assert!(hub.live(id).unwrap().model.pending_approvals.is_empty());
        let output = settled_frame(&mut app, &ctx);
        assert!(!has_text(&output, "Not applied yet"));
    }

    #[test]
    fn a_chat_that_waits_off_screen_is_announced_and_the_agents_button_goes_to_it() {
        let (mut app, ctx) = fixture();
        let id = asked(&mut app, &ctx, "slow: start");
        app.execute(Command::ChatStop(id), &ctx);
        settle(&mut app, &ctx);
        app.view.agent_panel.draft_mut(id).push_str("edit: scan");
        app.execute(Command::ChatSend(id), &ctx);
        app.execute(Command::ToggleAgentPanel, &ctx);
        settle(&mut app, &ctx);
        app.view.notices.deliver(0.0);
        let notice = app.view.notices.list().next().expect("a notice").clone();
        assert_eq!(notice.text, "Codex has an edit to review");
        assert_eq!(notice.actions[0].command, Command::OpenChat(id));
        assert_eq!(app.view.notices.list().count(), 1, "said once");

        // From another provider's tab it switches; on screen it hides the panel.
        app.execute(Command::NativeNewSession(ProviderId::Claude), &ctx);
        app.execute(Command::OpenAgents, &ctx);
        assert_eq!(app.view.agent_panel.visible_chat(), Some(id));
        assert!(app.view.agents.open);
        app.execute(Command::OpenAgents, &ctx);
        assert!(!app.view.agents.open);
        app.execute(Command::OpenAgents, &ctx);
        assert!(app.view.agents.open);
    }

    #[test]
    fn opening_a_chat_gives_the_message_box_the_keyboard_docked_or_floating() {
        for width in [700.0, 1400.0] {
            let (mut app, ctx) = fixture();
            app.view.agents.open = false;
            frame(&mut app, &ctx, width);
            app.execute(Command::NativeNewSession(ProviderId::Codex), &ctx);
            let id = app.view.agent_panel.visible_chat().unwrap();
            for _ in 0..2 {
                frame(&mut app, &ctx, width);
            }
            let typed = vec![egui::Event::Text("hello".into())];
            frame_with_events(&mut app, &ctx, width, typed);
            assert_eq!(app.view.agent_panel.draft(id), "hello", "at {width}");
        }
    }

    #[test]
    fn a_request_on_screen_is_not_announced_as_well() {
        let (mut app, ctx) = fixture();
        asked(&mut app, &ctx, "approve: x");
        app.view.notices.deliver(0.0);
        assert_eq!(app.view.notices.list().count(), 0);
    }

    #[test]
    fn quitting_stops_the_agents_first_and_closes_when_they_are_done() {
        let (mut app, ctx) = fixture();
        app.execute(Command::NativeNewSession(ProviderId::Claude), &ctx);
        let id = app.view.agent_panel.visible_chat().unwrap();
        app.view
            .agent_panel
            .draft_mut(id)
            .push_str("slow: long running");
        app.execute(Command::ChatSend(id), &ctx);
        settle(&mut app, &ctx);
        assert!(app.native_agents_need_shutdown());
        app.close_window(&ctx);
        assert!(!app.view.allow_quit, "not closed while agents are stopping");
        assert!(app.view.native_quit_deadline.is_some());
        assert!(
            !app.native_agents_need_shutdown(),
            "a second close request goes through"
        );
        settle(&mut app, &ctx);
        assert!(app.view.allow_quit, "closed once they reported done");
        assert!(app.view.native_quit_deadline.is_none());
    }

    #[test]
    fn quitting_without_native_agents_closes_immediately() {
        let mut app = LumenApp::default();
        let ctx = egui::Context::default();
        assert!(!app.native_agents_need_shutdown());
        app.close_window(&ctx);
        assert!(app.view.allow_quit);
    }

    #[test]
    fn a_conversation_is_still_there_after_the_app_is_closed_and_reopened() {
        let dir = std::env::temp_dir().join(format!("lumen-reopen-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let (mut app, ctx) = fixture();
        app.native_transcripts_dir = Some(dir.clone());
        app.execute(Command::NativeNewSession(ProviderId::Codex), &ctx);
        let id = app.view.agent_panel.visible_chat().unwrap();
        app.view
            .agent_panel
            .draft_mut(id)
            .push_str("remember the tangerine");
        app.execute(Command::ChatSend(id), &ctx);
        // Wait for the turn to finish and the cache file to be written.
        for _ in 0..1000 {
            app.poll_native_agents(&ctx);
            let finished = app.view.native_agents.as_ref().unwrap().status(id)
                == crate::app::agent_hub::SessionStatus::Idle
                && dir.exists()
                && std::fs::read_dir(&dir).is_ok_and(|mut d| d.next().is_some());
            if finished {
                break;
            }
            std::thread::sleep(Duration::from_millis(2));
        }
        let registry = app.view.native_agents.as_ref().unwrap().registry.to_json();

        // A new run: same index file, same cache folder, fresh agents.
        let (mut app, ctx) = fixture();
        app.native_transcripts_dir = Some(dir.clone());
        app.view.native_agents.as_mut().unwrap().registry =
            crate::model::agent_registry::Registry::from_json(&registry).unwrap();
        assert!(app.view.native_agents.as_ref().unwrap().live(id).is_none());
        app.execute(Command::OpenChat(id), &ctx);
        frame(&mut app, &ctx, 1000.0);
        let output = frame(&mut app, &ctx, 1000.0);
        assert!(
            has_text(&output, "remember the tangerine"),
            "the user's message"
        );
        let live = app.view.native_agents.as_ref().unwrap().live(id).unwrap();
        assert!(
            live.model.items.len() >= 2,
            "the answer too: {:?}",
            live.model.items
        );
        // Opening again does not duplicate anything.
        let count = live.model.items.len();
        app.execute(Command::OpenChat(id), &ctx);
        let live = app.view.native_agents.as_ref().unwrap().live(id).unwrap();
        assert_eq!(live.model.items.len(), count);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn the_remembered_tab_shows_its_conversation_at_startup_without_a_click() {
        let dir = std::env::temp_dir().join(format!("lumen-startup-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let (mut app, ctx) = fixture();
        app.native_transcripts_dir = Some(dir.clone());
        app.execute(Command::NativeNewSession(ProviderId::Codex), &ctx);
        let id = app.view.agent_panel.visible_chat().unwrap();
        app.view
            .agent_panel
            .draft_mut(id)
            .push_str("remember the kumquat");
        app.execute(Command::ChatSend(id), &ctx);
        for _ in 0..1000 {
            app.poll_native_agents(&ctx);
            if app.view.native_agents.as_ref().unwrap().status(id)
                == crate::app::agent_hub::SessionStatus::Idle
                && std::fs::read_dir(&dir).is_ok_and(|d| {
                    d.flatten().any(|f| {
                        std::fs::read_to_string(f.path()).is_ok_and(|t| t.contains("echo:"))
                    })
                })
            {
                break;
            }
            std::thread::sleep(Duration::from_millis(2));
        }
        let registry = app.view.native_agents.as_ref().unwrap().registry.to_json();

        let (mut app, ctx) = fixture();
        app.native_transcripts_dir = Some(dir.clone());
        app.view.native_agents.as_mut().unwrap().registry =
            crate::model::agent_registry::Registry::from_json(&registry).unwrap();
        app.view.agent_panel.restore_provider(ProviderId::Codex);
        app.view.agents.open = true;
        app.poll_native_agents(&ctx);
        frame(&mut app, &ctx, 1000.0);
        let output = frame(&mut app, &ctx, 1000.0);
        assert!(has_text(&output, "remember the kumquat"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_missing_program_is_explained_with_an_install_link_and_starts_no_chat() {
        let (mut app, ctx) = fixture();
        app.view.agents.open = true;
        app.view.agent_panel.restore_provider(ProviderId::Claude);
        app.view
            .agent_panel
            .set_missing(ProviderId::Claude, Some("claude".into()));
        let output = frame(&mut app, &ctx, 1000.0);
        assert!(has_text(&output, "is not installed"));
        assert!(has_text(&output, "Open install instructions"));
        app.execute(Command::NativeNewSession(ProviderId::Claude), &ctx);
        assert!(
            app.view.agent_panel.visible_chat().is_none(),
            "no chat was started"
        );
        assert!(app.view.status.contains("not installed"));
        // Another provider is unaffected.
        assert!(app.view.agent_panel.missing(ProviderId::Codex).is_none());
    }

    fn seeded_chat(app: &mut LumenApp, ctx: &egui::Context, provider: ProviderId) -> SessionId {
        app.execute(Command::NativeNewSession(provider), ctx);
        app.view.agent_panel.visible_chat().expect("chat shown")
    }

    fn tool_item(
        id: &str,
        kind: lumen_agent_core::model::ToolKind,
        status: lumen_agent_core::model::ToolStatus,
        title: &str,
    ) -> lumen_agent_core::model::TranscriptItem {
        let mut call = lumen_agent_core::model::ToolCall::new(kind, title);
        call.status = status;
        lumen_agent_core::model::TranscriptItem {
            id: lumen_agent_core::ItemId(id.into()),
            turn: None,
            kind: lumen_agent_core::model::ItemKind::Tool(call),
        }
    }

    #[test]
    fn the_chat_names_its_session_and_folder_and_follows_provider_switches() {
        let (mut app, ctx) = fixture();
        let claude = seeded_chat(&mut app, &ctx, ProviderId::Claude);
        let codex = seeded_chat(&mut app, &ctx, ProviderId::Codex);
        let hub = app.view.native_agents.as_mut().unwrap();
        hub.registry.rename(claude, "Fix the login redirect");
        hub.registry.rename(codex, "Profile the indexer");
        for (provider, title) in [
            (ProviderId::Claude, "Fix the login redirect"),
            (ProviderId::Codex, "Profile the indexer"),
        ] {
            app.execute(Command::AgentSelectProvider(provider), &ctx);
            frame(&mut app, &ctx, 1000.0);
            let output = frame(&mut app, &ctx, 1000.0);
            assert!(has_text(&output, title), "{title}");
        }
        let output = frame(&mut app, &ctx, 240.0);
        assert!(
            has_text(&output, "Profile the indexer"),
            "narrow width keeps the row"
        );
    }

    #[test]
    fn suggestions_fill_an_empty_draft_without_sending_and_never_replace_a_draft() {
        let (mut app, ctx) = fixture();
        let id = seeded_chat(&mut app, &ctx, ProviderId::Claude);
        let output = frame(&mut app, &ctx, 1000.0);
        assert!(has_text(&output, "Explain this folder"));
        assert!(has_text(&output, "Review my changes"));
        app.execute(
            Command::ChatSuggest(id, ChatSuggestion::ExplainFolder),
            &ctx,
        );
        assert_eq!(
            app.view.agent_panel.draft_mut(id).as_str(),
            ChatSuggestion::ExplainFolder.prompt()
        );
        let hub = app.view.native_agents.as_ref().unwrap();
        assert!(
            hub.live(id).is_none_or(|l| l.prompts.is_empty()),
            "nothing is sent"
        );
        // A second suggestion cannot overwrite what is now in the box.
        app.execute(
            Command::ChatSuggest(id, ChatSuggestion::ReviewChanges),
            &ctx,
        );
        assert_eq!(
            app.view.agent_panel.draft_mut(id).as_str(),
            ChatSuggestion::ExplainFolder.prompt()
        );
        assert!(app.view.status.contains("draft was kept"));
    }

    #[test]
    fn reviewing_changes_needs_a_repository_and_leaves_the_draft_empty_without_one() {
        let (mut app, ctx) = fixture();
        let id = seeded_chat(&mut app, &ctx, ProviderId::Codex);
        app.view.source_control.snapshot = None;
        app.execute(
            Command::ChatSuggest(id, ChatSuggestion::ReviewChanges),
            &ctx,
        );
        assert!(app.view.agent_panel.draft_mut(id).is_empty());
        assert!(app.view.status.contains("Git repository"));
    }

    #[test]
    fn queue_commands_change_only_pending_messages_and_report_stale_ones() {
        let (mut app, ctx) = fixture();
        let id = seeded_chat(&mut app, &ctx, ProviderId::Claude);
        let send = |app: &mut LumenApp, text: &str| {
            *app.view.agent_panel.draft_mut(id) = text.into();
            app.execute(Command::ChatSend(id), &ctx);
        };
        send(&mut app, "first");
        send(&mut app, "second");
        send(&mut app, "third");
        let tickets: Vec<_> = app
            .view
            .native_agents
            .as_ref()
            .unwrap()
            .live(id)
            .unwrap()
            .prompts
            .iter()
            .map(|p| p.ticket)
            .collect();
        let queued_text = |app: &LumenApp| -> Vec<String> {
            app.view
                .native_agents
                .as_ref()
                .unwrap()
                .live(id)
                .unwrap()
                .prompts
                .iter()
                .map(|p| match &p.input[0] {
                    InputBlock::Text(t) => t.clone(),
                    _ => String::new(),
                })
                .collect()
        };
        app.execute(Command::ChatMoveQueued(id, tickets[2], QueueMove::Up), &ctx);
        assert_eq!(queued_text(&app), ["first", "third", "second"]);
        app.execute(
            Command::ChatEditQueued(id, tickets[1], "third edited".into()),
            &ctx,
        );
        assert_eq!(queued_text(&app), ["first", "third edited", "second"]);
        // The active message cannot be edited or moved; the user is told.
        app.view.status.clear();
        app.execute(
            Command::ChatEditQueued(id, tickets[0], "hijack".into()),
            &ctx,
        );
        assert_eq!(queued_text(&app)[0], "first");
        assert!(app.view.status.contains("already started"));
        app.view.status.clear();
        app.execute(Command::ChatMoveQueued(id, tickets[1], QueueMove::Up), &ctx);
        assert_eq!(queued_text(&app)[0], "first");
        assert!(app.view.status.contains("cannot move"));
    }

    #[test]
    fn the_queue_shows_its_count_and_an_edit_can_be_cancelled_without_changes() {
        let (mut app, ctx) = fixture();
        let id = seeded_chat(&mut app, &ctx, ProviderId::Claude);
        for text in ["first", "second", "third"] {
            *app.view.agent_panel.draft_mut(id) = text.into();
            app.execute(Command::ChatSend(id), &ctx);
        }
        frame(&mut app, &ctx, 1000.0);
        let output = frame(&mut app, &ctx, 1000.0);
        assert!(has_text(&output, "Queue · 2 pending"));
        let ticket = app
            .view
            .native_agents
            .as_ref()
            .unwrap()
            .live(id)
            .unwrap()
            .prompts[1]
            .ticket;
        app.view
            .agent_panel
            .set_queue_edit(Some(crate::app::agent_panel::QueueEdit {
                session: id,
                ticket,
                text: "second".into(),
                focus: true,
                had_focus: false,
            }));
        frame(&mut app, &ctx, 1000.0);
        let output = frame(&mut app, &ctx, 1000.0);
        assert!(has_text(&output, "Save") && has_text(&output, "Cancel"));
        let key = egui::Event::Key {
            key: egui::Key::Escape,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: egui::Modifiers::NONE,
        };
        frame_with_events(&mut app, &ctx, 1000.0, vec![key]);
        assert!(
            app.view.agent_panel.queue_edit().is_none(),
            "Escape ends the edit"
        );
        let live = app.view.native_agents.as_ref().unwrap().live(id).unwrap();
        assert_eq!(
            live.prompts[1].input,
            vec![InputBlock::Text("second".into())]
        );
        // A message that left the queue makes an open edit harmless.
        app.view
            .agent_panel
            .set_queue_edit(Some(crate::app::agent_panel::QueueEdit {
                session: id,
                ticket,
                text: "late".into(),
                focus: false,
                had_focus: false,
            }));
        app.execute(Command::ChatCancelQueued(id, ticket), &ctx);
        frame(&mut app, &ctx, 1000.0);
        assert!(app.view.agent_panel.queue_edit().is_none());
    }

    #[test]
    fn finished_reads_collapse_into_one_summary_and_expand_in_order() {
        use lumen_agent_core::model::{ToolKind, ToolStatus};
        let (mut app, ctx) = fixture();
        let id = seeded_chat(&mut app, &ctx, ProviderId::Claude);
        let items = vec![
            tool_item("a", ToolKind::Read, ToolStatus::Completed, "Read alpha.rs"),
            tool_item("b", ToolKind::Read, ToolStatus::Completed, "Read beta.rs"),
            tool_item("c", ToolKind::Search, ToolStatus::Completed, "Grep gamma"),
            tool_item("d", ToolKind::Read, ToolStatus::Failed, "Read delta.rs"),
        ];
        app.view
            .native_agents
            .as_mut()
            .unwrap()
            .restore_transcript(id, items);
        frame(&mut app, &ctx, 1000.0);
        let output = frame(&mut app, &ctx, 1000.0);
        assert!(has_text(&output, "Read 2 files · 1 search"));
        assert!(!has_text(&output, "Read alpha.rs"), "collapsed");
        assert!(has_text(&output, "Read delta.rs"), "failures stay visible");
        let group = egui::Id::new(("chat_explored", id.0, "a"));
        ctx.data_mut(|d| d.insert_temp(group, true));
        let output = frame(&mut app, &ctx, 1000.0);
        for title in ["Read alpha.rs", "Read beta.rs", "Grep gamma"] {
            assert!(has_text(&output, title), "{title} reachable when expanded");
        }
    }

    #[test]
    fn edits_show_file_names_counts_and_actions_and_bad_patches_fall_back_to_text() {
        use lumen_agent_core::model::{ItemKind, ToolKind, ToolStatus};
        let (mut app, ctx) = fixture();
        let id = seeded_chat(&mut app, &ctx, ProviderId::Codex);
        let mut good = tool_item(
            "good",
            ToolKind::FileEdit,
            ToolStatus::Completed,
            "Edit files",
        );
        let mut bad = tool_item(
            "bad",
            ToolKind::FileEdit,
            ToolStatus::Completed,
            "Edit other",
        );
        if let ItemKind::Tool(call) = &mut good.kind {
            call.patch = Some("@@ -1 +1 @@\n-old line\n+new line".into());
            call.locations = vec!["/w/src/main.rs".into()];
        }
        if let ItemKind::Tool(call) = &mut bad.kind {
            call.patch = Some("Begin Patch: not a unified diff".into());
        }
        app.view
            .native_agents
            .as_mut()
            .unwrap()
            .restore_transcript(id, vec![good, bad]);
        for key in ["good", "bad"] {
            let tool = egui::Id::new(("chat_tool", id.0, key));
            ctx.data_mut(|d| d.insert_temp(tool, true));
        }
        frame(&mut app, &ctx, 1000.0);
        let output = frame(&mut app, &ctx, 1000.0);
        assert!(has_text(&output, "main.rs"));
        assert!(has_text(&output, "new line") && has_text(&output, "old line"));
        assert!(has_text(&output, "Open") && has_text(&output, "Diff"));
        assert!(has_text(&output, "could not be read as a diff"));
        assert!(has_text(&output, "Begin Patch: not a unified diff"));
    }

    #[test]
    fn history_search_filters_by_title_groups_by_recency_and_offers_a_way_out() {
        let (mut app, ctx) = fixture();
        let a = seeded_chat(&mut app, &ctx, ProviderId::Claude);
        let b = seeded_chat(&mut app, &ctx, ProviderId::Claude);
        let hub = app.view.native_agents.as_mut().unwrap();
        hub.registry.rename(a, "Database migration");
        hub.registry.rename(b, "Login redirect");
        hub.registry.set_pinned(b, true);
        app.execute(Command::AgentToggleHistory(ProviderId::Claude), &ctx);
        frame(&mut app, &ctx, 1000.0);
        let output = frame(&mut app, &ctx, 1000.0);
        assert!(has_text(&output, "Pinned"));
        assert!(has_text(&output, "Database migration") && has_text(&output, "Login redirect"));
        app.view.agent_panel.history_query_mut().push_str("MIGRA");
        let output = frame(&mut app, &ctx, 1000.0);
        assert!(has_text(&output, "Database migration"));
        assert!(!has_text(&output, "Login redirect"));
        assert_eq!(
            app.view.agent_panel.current(ProviderId::Claude),
            Some(b),
            "selection keeps its identity"
        );
        app.view.agent_panel.history_query_mut().push_str("zzz");
        let output = frame(&mut app, &ctx, 1000.0);
        assert!(has_text(&output, "No Claude Code chats match"));
        assert!(has_text(&output, "Clear search"));
        app.execute(Command::AgentBackToChat(ProviderId::Claude), &ctx);
        assert!(app.view.agent_panel.history_query_mut().is_empty());
    }

    #[test]
    fn reading_old_messages_is_not_interrupted_and_navigation_reaches_the_latest() {
        use lumen_agent_core::model::{ItemKind, TranscriptItem};
        let (mut app, ctx) = fixture();
        ctx.style_mut(|style| style.scroll_animation = egui::style::ScrollAnimation::none());
        let id = seeded_chat(&mut app, &ctx, ProviderId::Claude);
        let items = (0..40)
            .map(|n| TranscriptItem {
                id: lumen_agent_core::ItemId(format!("u{n}")),
                turn: None,
                kind: ItemKind::User(format!("message {n}")),
            })
            .collect();
        app.view
            .native_agents
            .as_mut()
            .unwrap()
            .restore_transcript(id, items);
        for _ in 0..4 {
            frame(&mut app, &ctx, 1000.0);
        }
        let output = frame(&mut app, &ctx, 1000.0);
        assert!(
            visible_text_rect(&output, "message 39").is_some(),
            "starts at the end"
        );
        assert!(
            !has_text(&output, "Latest"),
            "nothing to jump to at the end"
        );
        // Trackpad-sized steps apply at once. One large wheel notch would be
        // smoothed over many frames, and its tail would cancel later jumps, as a
        // user's own scrolling rightly does.
        let pointer = egui::pos2(850.0, 300.0);
        let wheel = (0..500).map(|_| egui::Event::MouseWheel {
            unit: egui::MouseWheelUnit::Point,
            delta: egui::vec2(0.0, 7.0),
            modifiers: egui::Modifiers::NONE,
        });
        frame_with_events(
            &mut app,
            &ctx,
            1000.0,
            std::iter::once(egui::Event::PointerMoved(pointer))
                .chain(wheel)
                .collect(),
        );
        for _ in 0..4 {
            frame(&mut app, &ctx, 1000.0);
        }
        let output = frame(&mut app, &ctx, 1000.0);
        assert!(
            visible_text_rect(&output, "message 0").is_some(),
            "scrolled to the top"
        );
        assert!(has_text(&output, "Latest"));
        // The message timeline sits in the transcript's left gutter: a column of
        // dots, one per message (sampled, since forty do not all fit).
        let dots: Vec<egui::Pos2> = {
            let circles: Vec<egui::Pos2> = output
                .shapes
                .iter()
                .filter_map(|shape| match &shape.shape {
                    egui::Shape::Circle(circle) if circle.radius <= 3.0 => Some(circle.center),
                    _ => None,
                })
                .collect();
            let column = circles
                .iter()
                .map(|dot| dot.x)
                .max_by_key(|x| circles.iter().filter(|dot| dot.x == *x).count())
                .expect("timeline dots");
            circles.into_iter().filter(|dot| dot.x == column).collect()
        };
        assert!(dots.len() >= 10, "a dot column: {}", dots.len());
        assert!(!has_text(&output, "Prev") && !has_text(&output, "Next"));
        // A reply arrives while the user is reading the start: it is announced,
        // and the viewport stays where it was.
        *app.view.agent_panel.draft_mut(id) = "hello".into();
        app.execute(Command::ChatSend(id), &ctx);
        settle(&mut app, &ctx);
        for _ in 0..4 {
            frame(&mut app, &ctx, 1000.0);
        }
        let output = frame(&mut app, &ctx, 1000.0);
        assert!(
            visible_text_rect(&output, "message 0").is_some(),
            "reading position kept"
        );
        assert!(has_text(&output, "2 new"), "new content is flagged");
        // Choosing a message from the timeline moves the reading position to it.
        let button = |output: &egui::FullOutput, label: &str| {
            output.shapes.iter().find_map(|shape| match &shape.shape {
                egui::Shape::Text(t) if t.galley.job.text.contains(label) => {
                    Some(t.galley.rect.translate(t.pos.to_vec2()).center())
                }
                _ => None,
            })
        };
        let click = |app: &mut LumenApp, at: egui::Pos2| {
            frame_with_events(app, &ctx, 1000.0, vec![egui::Event::PointerMoved(at)]);
            for pressed in [true, false] {
                frame_with_events(
                    app,
                    &ctx,
                    1000.0,
                    vec![egui::Event::PointerButton {
                        pos: at,
                        button: egui::PointerButton::Primary,
                        pressed,
                        modifiers: egui::Modifiers::NONE,
                    }],
                );
            }
            for _ in 0..3 {
                frame(app, &ctx, 1000.0);
            }
        };
        let handle = dots[dots.len() / 2];
        frame_with_events(
            &mut app,
            &ctx,
            1000.0,
            vec![egui::Event::PointerMoved(handle)],
        );
        // The list lays itself out, then scrolls once to the dot under the pointer.
        for _ in 0..3 {
            frame(&mut app, &ctx, 1000.0);
        }
        let listed = frame(&mut app, &ctx, 1000.0);
        // The list's row is the leftmost "message 9" (the bubble is at the right).
        let row = listed
            .shapes
            .iter()
            .filter_map(|shape| match &shape.shape {
                egui::Shape::Text(t) if t.galley.job.text == "message 9" => {
                    Some(t.galley.rect.translate(t.pos.to_vec2()).center())
                }
                _ => None,
            })
            .min_by(|a, b| a.x.total_cmp(&b.x))
            .expect("the list names message 9");
        assert!(row.x < handle.x + 300.0, "listed beside the handle");
        click(&mut app, row);
        let output = frame(&mut app, &ctx, 1000.0);
        assert!(
            visible_text_rect(&output, "message 0").is_none(),
            "the timeline moved the reading position forward"
        );
        assert!(
            visible_text_rect(&output, "message 9").is_some(),
            "to the chosen message"
        );
        click(&mut app, button(&output, "2 new").unwrap());
        let output = frame(&mut app, &ctx, 1000.0);
        assert!(
            visible_text_rect(&output, "hello").is_some(),
            "jumped to the latest"
        );
        assert!(!has_text(&output, "Latest") && !has_text(&output, "2 new"));
    }
}
