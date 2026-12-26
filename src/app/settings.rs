//! Scope lifecycle, drafts and persistence orchestration. The form edits a draft
//! and asks for it to be saved; a draft outlives that only when it is invalid or
//! the file could not be written.
use super::LumenApp;
use lumen_settings_core::{
    self as settings, Layer, Scope, Setting, Value, catalog, parse, serialize, setting,
};
use std::{
    collections::BTreeMap,
    path::{Path, PathBuf},
    time::{Duration, Instant},
};

const THEME_SETTING: &str = "workbench.theme";
/// Repository-level settings that would hide a freshly chosen theme.
const REPO_THEME_SETTINGS: [&str; 2] = [THEME_SETTING, "editor.color_scheme"];

/// The choices offered by the quick theme menu, matching `workbench.theme`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ThemeChoice {
    Dark,
    Light,
    HighContrast,
    System,
}

impl ThemeChoice {
    pub(crate) const ALL: [Self; 4] = [Self::Dark, Self::Light, Self::HighContrast, Self::System];

    /// The stored `workbench.theme` value.
    pub(crate) fn value(self) -> &'static str {
        match self {
            Self::Dark => "dark",
            Self::Light => "light",
            Self::HighContrast => "high-contrast",
            Self::System => "system",
        }
    }
    pub(crate) fn label(self) -> &'static str {
        match self {
            Self::Dark => "Night",
            Self::Light => "Day",
            Self::HighContrast => "High Contrast",
            Self::System => "Follow System",
        }
    }
}

#[derive(Default)]
pub(crate) struct ConfigDraft {
    pub(crate) path: Option<PathBuf>,
    pub(crate) original: Option<String>,
    pub(crate) persisted: Layer,
    pub(crate) draft: Layer,
    pub(crate) error: Option<String>,
    pub(crate) warnings: Vec<String>,
    /// Why each setting still in the draft was refused, by setting ID.
    pub(crate) invalid: BTreeMap<String, String>,
    save_at: Option<Instant>,
}

/// When a change made in the form reaches the settings file.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum SaveWhen {
    /// A finished choice: a switch, a card, a reset.
    Now,
    /// Typing and dragging: once it pauses, so half a value is never saved.
    AfterPause,
}

const SAVE_PAUSE: Duration = Duration::from_millis(600);

impl ConfigDraft {
    /// Changes one setting of the form, or removes it with `None`.
    pub(crate) fn change(&mut self, id: &str, value: Option<Value>, when: SaveWhen) {
        match value {
            Some(value) => self.draft.insert(id.into(), value),
            None => self.draft.remove(id),
        };
        self.invalid.remove(id);
        self.save_at = Some(match when {
            SaveWhen::Now => Instant::now(),
            SaveWhen::AfterPause => Instant::now() + SAVE_PAUSE,
        });
    }
    /// A change is waiting for typing to pause.
    pub(crate) fn saving(&self) -> bool {
        self.save_at.is_some()
    }
    pub(crate) fn discard(&mut self) {
        self.draft = self.persisted.clone();
        self.invalid.clear();
        self.error = None;
        self.save_at = None;
    }
    pub(crate) fn pending(&self) -> usize {
        catalog()
            .filter(|setting| self.draft.get(setting.id) != self.persisted.get(setting.id))
            .count()
    }
}
#[derive(Default)]
pub(crate) struct SettingsState {
    /// Presence in the tab strip is independent of which editor is active.
    pub(crate) tab_open: bool,
    /// Whether the Settings view is currently active.
    pub(crate) open: bool,
    pub(crate) pending_quit: bool,
    pub(crate) focus_search: bool,
    pub(crate) query: String,
    pub(crate) category: String,
    pub(crate) scope: Scope,
    pub(crate) user: ConfigDraft,
    pub(crate) project: ConfigDraft,
    pub(crate) root: Option<PathBuf>,
    pub(crate) initialized: bool,
    projects: BTreeMap<PathBuf, ConfigDraft>,
    applied_sidebar: Option<bool>,
    applied_scale: Option<f64>,
    applied_theme: Option<(crate::ui::theme::Theme, bool)>,
}
impl SettingsState {
    pub(crate) fn has_drafts(&self) -> bool {
        self.user.pending() > 0
            || self.project.pending() > 0
            || self.projects.values().any(|config| config.pending() > 0)
    }
    pub(crate) fn discard_drafts(&mut self) {
        self.user.discard();
        self.project.discard();
        for config in self.projects.values_mut() {
            config.discard();
        }
        self.pending_quit = false;
    }
    pub(crate) fn selected(&self) -> &ConfigDraft {
        match self.scope {
            Scope::User => &self.user,
            Scope::Project => &self.project,
        }
    }
    pub(crate) fn selected_mut(&mut self) -> &mut ConfigDraft {
        match self.scope {
            Scope::User => &mut self.user,
            Scope::Project => &mut self.project,
        }
    }
    pub(crate) fn effective(
        &self,
        setting: &Setting,
        document: Option<&Path>,
    ) -> (Value, &'static str) {
        let project = self
            .root
            .as_ref()
            .filter(|root| !setting.document || document.is_none_or(|path| path.starts_with(root)));
        settings::resolve(
            setting,
            &self.user.persisted,
            project.map(|_| &self.project.persisted),
        )
    }
    pub(crate) fn number(&self, id: &str, document: Option<&Path>) -> f32 {
        match self.effective(setting(id), document).0 {
            Value::Number(value) => value as f32,
            _ => unreachable!(),
        }
    }
    pub(crate) fn boolean(&self, id: &str) -> bool {
        matches!(self.effective(setting(id), None).0, Value::Bool(true))
    }
    pub(crate) fn document_boolean(&self, id: &str, document: Option<&Path>) -> bool {
        matches!(self.effective(setting(id), document).0, Value::Bool(true))
    }
    pub(crate) fn font_family(&self, document: Option<&Path>) -> String {
        match self.effective(setting("editor.font_family"), document).0 {
            Value::Choice(value) => value,
            _ => unreachable!(),
        }
    }
    pub(crate) fn document_choice(&self, id: &str, document: Option<&Path>) -> String {
        match self.effective(setting(id), document).0 {
            Value::Choice(value) => value,
            _ => unreachable!(),
        }
    }
    pub(crate) fn choice(&self, id: &str) -> String {
        match self.effective(setting(id), None).0 {
            Value::Choice(value) => value,
            _ => unreachable!(),
        }
    }
    /// User-scope value only. Executable paths never come from a project file,
    /// so opening an untrusted folder cannot choose which program Lumen runs.
    pub(crate) fn user_text(&self, id: &str) -> String {
        match settings::resolve(setting(id), &self.user.persisted, None).0 {
            Value::Text(value) => value,
            _ => unreachable!(),
        }
    }
    /// Whether the open project's settings file sets a non-empty text value.
    pub(crate) fn project_text_override(&self, id: &str) -> bool {
        self.root.is_some()
            && matches!(self.project.persisted.get(id), Some(Value::Text(value)) if !value.trim().is_empty())
    }
    pub(crate) fn search_exclude(&self) -> String {
        match self.effective(setting("search.exclude"), None).0 {
            Value::Text(value) => value,
            _ => unreachable!(),
        }
    }
}

/// As much of `draft` as is valid on top of `saved`, and why the rest is not.
/// Some settings are only valid together (a line height and its font size), so
/// refused ones are tried again whenever another was accepted.
fn valid_part(
    saved: &Layer,
    draft: &Layer,
    validate: impl Fn(&Layer) -> Result<(), String>,
) -> (Layer, BTreeMap<String, String>) {
    if validate(draft).is_ok() {
        return (draft.clone(), BTreeMap::new());
    }
    let mut layer = saved.clone();
    let mut left: Vec<&str> = catalog()
        .map(|setting| setting.id)
        .filter(|id| draft.get(*id) != saved.get(*id))
        .collect();
    loop {
        let mut refused = BTreeMap::new();
        for id in &left {
            let mut next = layer.clone();
            match draft.get(*id) {
                Some(value) => next.insert((*id).into(), value.clone()),
                None => next.remove(*id),
            };
            match validate(&next) {
                Ok(()) => layer = next,
                Err(error) => {
                    refused.insert((*id).to_owned(), error);
                }
            }
        }
        if refused.len() == left.len() {
            return (layer, refused);
        }
        left.retain(|id| refused.contains_key(*id));
    }
}

impl LumenApp {
    pub(crate) fn initialize_settings(&mut self, user_path: Option<PathBuf>) {
        self.view.settings.initialized = true;
        self.view.settings.user = ConfigDraft {
            path: user_path,
            ..Default::default()
        };
        self.load_settings(Scope::User);
        self.sync_project_settings();
    }
    pub(crate) fn sync_project_settings(&mut self) {
        if !self.view.settings.initialized || self.view.settings.root == self.editor.workspace {
            return;
        }
        // Still the previous project's file: finish what was being typed there.
        if self.view.settings.project.saving() {
            self.save_settings(Scope::Project);
        }
        let state = &mut self.view.settings;
        if let Some(previous) = state.root.take() {
            state
                .projects
                .insert(previous, std::mem::take(&mut state.project));
        }
        state.root = self.editor.workspace.clone();
        if let Some(root) = &state.root {
            if let Some(draft) = state.projects.remove(root) {
                state.project = draft;
                if state.project.pending() == 0 {
                    self.load_settings(Scope::Project);
                }
            } else {
                state.project = ConfigDraft {
                    path: Some(root.join(".lumen/settings.toml")),
                    ..Default::default()
                };
                self.load_settings(Scope::Project);
            }
        } else {
            state.project = ConfigDraft::default();
            state.scope = Scope::User;
        }
    }
    fn load_settings(&mut self, scope: Scope) {
        let config = match scope {
            Scope::User => &self.view.settings.user,
            Scope::Project => &self.view.settings.project,
        };
        let result = config
            .path
            .as_ref()
            .ok_or_else(|| "User home directory is unavailable.".to_string())
            .and_then(|path| self.settings_store.read(path))
            .and_then(|content| {
                let (layer, warnings) = parse(content.as_deref())?;
                match scope {
                    Scope::User => {
                        settings::validate_layers(&layer, None)?;
                        settings::validate_layers(
                            &layer,
                            self.view
                                .settings
                                .root
                                .as_ref()
                                .map(|_| &self.view.settings.project.persisted),
                        )?;
                    }
                    Scope::Project => {
                        settings::validate_layers(&self.view.settings.user.persisted, Some(&layer))?
                    }
                }
                Ok((content, layer, warnings))
            });
        let config = match scope {
            Scope::User => &mut self.view.settings.user,
            Scope::Project => &mut self.view.settings.project,
        };
        match result {
            Ok((content, layer, warnings)) => {
                config.original = content;
                config.persisted = layer.clone();
                config.draft = layer;
                config.error = None;
                config.warnings = warnings;
                config.invalid.clear();
            }
            Err(error) => config.error = Some(error), // Keep the last valid snapshot.
        }
    }
    /// Saves the selected scope's draft now, as far as it is valid.
    pub(crate) fn apply_settings(&mut self) {
        self.save_settings(self.view.settings.scope);
    }

    /// Saves drafts whose pause is over; called every frame.
    pub(crate) fn save_due_settings(&mut self, ctx: &eframe::egui::Context) {
        for scope in [Scope::User, Scope::Project] {
            let config = match scope {
                Scope::User => &self.view.settings.user,
                Scope::Project => &self.view.settings.project,
            };
            let Some(at) = config.save_at else { continue };
            match at.checked_duration_since(Instant::now()) {
                Some(left) if !left.is_zero() => ctx.request_repaint_after(left),
                _ => self.save_settings(scope),
            }
        }
    }

    /// Saves anything still waiting for a pause, before the window closes.
    pub(crate) fn flush_settings(&mut self) {
        for scope in [Scope::User, Scope::Project] {
            let waiting = match scope {
                Scope::User => self.view.settings.user.saving(),
                Scope::Project => self.view.settings.project.saving(),
            };
            if waiting {
                self.save_settings(scope);
            }
        }
    }

    fn save_settings(&mut self, scope: Scope) {
        let state = &self.view.settings;
        let (config, other) = match scope {
            Scope::User => (&state.user, &state.project),
            Scope::Project => (&state.project, &state.user),
        };
        let validate = |layer: &Layer| match scope {
            Scope::User => settings::validate_layers(layer, None).and_then(|()| {
                settings::validate_layers(layer, state.root.as_ref().map(|_| &other.persisted))
            }),
            Scope::Project => settings::validate_layers(&other.persisted, Some(layer)),
        };
        let (layer, invalid) = valid_part(&config.persisted, &config.draft, validate);
        let result = if layer == config.persisted {
            Ok(None)
        } else {
            self.write_config_layer(scope, &layer).map(Some)
        };
        let config = match scope {
            Scope::User => &mut self.view.settings.user,
            Scope::Project => &mut self.view.settings.project,
        };
        config.save_at = None;
        config.invalid = invalid;
        match result {
            Ok(content) => {
                config.error = None;
                if let Some(content) = content {
                    config.original = Some(content);
                    config.persisted = layer;
                    self.view.status = format!("{} settings saved", scope.label());
                }
            }
            Err(error) => config.error = Some(error),
        }
    }
    /// Serialize `layer` into the scope's config file, keeping comments and
    /// unknown keys. Returns the new file content.
    fn write_config_layer(&self, scope: Scope, layer: &Layer) -> Result<String, String> {
        let state = &self.view.settings;
        let config = match scope {
            Scope::User => &state.user,
            Scope::Project => &state.project,
        };
        let path = config
            .path
            .as_ref()
            .ok_or("No settings path is available for this scope.")?;
        // Avoid overwriting an unsaved config document through a second surface.
        if self
            .editor
            .files
            .iter()
            .any(|file| file.path.as_ref() == Some(path))
        {
            return Err("The config file is open in the editor. Edit and save it there, or close its tab before changing settings here. Its text and history have been preserved.".into());
        }
        let content = serialize(config.original.as_deref(), layer)?;
        self.settings_store.write(
            path,
            if scope == Scope::Project {
                state.root.as_deref()
            } else {
                None
            },
            config.original.as_deref(),
            &content,
        )?;
        Ok(content)
    }
    /// Quick theme switch: sets the theme in the user config and clears the
    /// open repository's own theme overrides, which would otherwise win. Other
    /// pending edits in the settings form are left alone.
    pub(crate) fn set_color_theme(&mut self, choice: ThemeChoice) {
        if !self.view.settings.initialized {
            return;
        }
        let state = &self.view.settings;
        let mut user = state.user.persisted.clone();
        user.insert(THEME_SETTING.into(), Value::Choice(choice.value().into()));
        let mut project = state.project.persisted.clone();
        let cleared = REPO_THEME_SETTINGS
            .iter()
            .filter(|id| project.remove(**id).is_some())
            .count();
        let project_layer = state.root.as_ref().map(|_| &project);
        let result = settings::validate_layers(&user, project_layer)
            .and_then(|()| self.write_config_layer(Scope::User, &user));
        let content = match result {
            Ok(content) => content,
            Err(error) => {
                self.view.settings.user.error = Some(error.clone());
                self.view.status = format!("Could not set theme: {error}");
                return;
            }
        };
        let config = &mut self.view.settings.user;
        config.original = Some(content);
        config.persisted = user;
        config.error = None;
        config
            .draft
            .insert(THEME_SETTING.into(), Value::Choice(choice.value().into()));
        self.view.status = format!("Color theme: {}", choice.label());
        if cleared == 0 || self.view.settings.root.is_none() {
            return;
        }
        match self.write_config_layer(Scope::Project, &project) {
            Ok(content) => {
                let config = &mut self.view.settings.project;
                config.original = Some(content);
                config.persisted = project;
                config.error = None;
                for id in REPO_THEME_SETTINGS {
                    config.draft.remove(id);
                }
                self.view.status = format!(
                    "Color theme: {} (repository theme overrides removed)",
                    choice.label()
                );
            }
            Err(error) => {
                self.view.settings.project.error = Some(error.clone());
                self.view.status = format!(
                    "Color theme: {}, but the repository override remains: {error}",
                    choice.label()
                );
            }
        }
    }
    pub(crate) fn reload_settings(&mut self) {
        if self.view.settings.selected().pending() != 0 {
            self.view.settings.selected_mut().error =
                Some("Discard the unsaved changes before reloading. They have been kept.".into());
        } else {
            self.load_settings(self.view.settings.scope);
        }
    }
    pub(crate) fn settings_file_saved(&mut self, path: &Path) {
        for scope in [Scope::User, Scope::Project] {
            let config = match scope {
                Scope::User => &self.view.settings.user,
                Scope::Project => &self.view.settings.project,
            };
            if config.path.as_deref() == Some(path) {
                if config.pending() == 0 {
                    self.load_settings(scope);
                } else {
                    self.view.status = "Config saved; the settings form has unsaved changes. Discard them and reload to use the file.".into();
                }
            }
        }
    }
    pub(crate) fn apply_workbench_settings(&mut self, ctx: &eframe::egui::Context) {
        if !self.view.settings.initialized {
            return;
        }
        let choice = self.view.settings.choice("workbench.theme");
        let theme = crate::ui::theme::Theme::resolve(&choice, ctx.system_theme());
        let follow_system = choice == "system";
        if self.view.settings.applied_theme != Some((theme, follow_system)) {
            crate::ui::theme::configure_theme(ctx, theme, follow_system);
            self.view.settings.applied_theme = Some((theme, follow_system));
        }
        // `configure_theme` themes the title bar through winit; the menu bar is
        // drawn by muda and follows here. It only redraws when the theme changes.
        #[cfg(target_os = "windows")]
        if let Some(menu) = &self.native_menu {
            menu.set_theme(theme);
        }
        let sidebar = self.view.settings.boolean("workbench.sidebar_visible");
        if self.view.settings.applied_sidebar != Some(sidebar) {
            self.view.sidebar_visible = sidebar;
            self.view.settings.applied_sidebar = Some(sidebar);
        }
        crate::ui::theme::set_roomy_rows(
            ctx,
            self.view.settings.choice("workbench.density") == "roomy",
        );
        crate::ui::theme::set_reduce_motion(
            ctx,
            self.view.settings.boolean("workbench.reduce_motion"),
        );
        self.view.notices.quiet = self.view.settings.boolean("workbench.quiet_results");
        let scale = f64::from(self.view.settings.number("workbench.ui_scale", None));
        if self.view.settings.applied_scale != Some(scale) {
            ctx.set_zoom_factor(scale as f32);
            self.view.settings.applied_scale = Some(scale);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::services::settings::SettingsStore;
    use std::{cell::RefCell, rc::Rc};
    #[derive(Default)]
    struct MemoryStore {
        files: BTreeMap<PathBuf, String>,
        writes: usize,
        fail: bool,
    }
    #[derive(Clone, Default)]
    struct Store(Rc<RefCell<MemoryStore>>);
    impl SettingsStore for Store {
        fn read(&self, path: &Path) -> Result<Option<String>, String> {
            Ok(self.0.borrow().files.get(path).cloned())
        }
        fn write(
            &self,
            path: &Path,
            _: Option<&Path>,
            expected: Option<&str>,
            content: &str,
        ) -> Result<(), String> {
            let mut state = self.0.borrow_mut();
            if state.fail {
                return Err("permission denied".into());
            }
            if state.files.get(path).map(String::as_str) != expected {
                return Err("external conflict".into());
            }
            state.files.insert(path.into(), content.into());
            state.writes += 1;
            Ok(())
        }
    }
    fn fixture() -> (LumenApp, Store) {
        let store = Store::default();
        let mut app = LumenApp {
            settings_store: Box::new(store.clone()),
            ..Default::default()
        };
        app.initialize_settings(Some(PathBuf::from("/user/.lumen/settings.toml")));
        (app, store)
    }
    #[test]
    fn theme_apply_failure_cancel_and_system_changes_preserve_editor_and_drafts() {
        use crate::ui::theme::{self, Theme};
        let (mut app, store) = fixture();
        let ctx = eframe::egui::Context::default();
        theme::configure_ui(&ctx);
        app.editor.new_file();
        app.editor.files[0].text = "unsaved text".into();
        app.editor.files[0].dirty = true;
        let document = app.editor.files[0].id;
        let focus = super::super::editor_action::text_widget_id(document);
        ctx.memory_mut(|memory| memory.request_focus(focus));
        app.view
            .settings
            .user
            .draft
            .insert("workbench.theme".into(), Value::Choice("light".into()));
        app.apply_workbench_settings(&ctx);
        assert_eq!(theme::current(&ctx.style().visuals), Theme::Dark);
        store.0.borrow_mut().fail = true;
        app.apply_settings();
        app.apply_workbench_settings(&ctx);
        assert_eq!(theme::current(&ctx.style().visuals), Theme::Dark);
        assert!(app.view.settings.has_drafts());
        store.0.borrow_mut().fail = false;
        app.apply_settings();
        app.apply_workbench_settings(&ctx);
        assert_eq!(theme::current(&ctx.style().visuals), Theme::Light);
        assert!(ctx.memory(|memory| memory.has_focus(focus)));
        app.view.settings.user.draft.insert(
            "workbench.theme".into(),
            Value::Choice("high-contrast".into()),
        );
        app.view.settings.discard_drafts();
        app.apply_workbench_settings(&ctx);
        assert_eq!(theme::current(&ctx.style().visuals), Theme::Light);
        app.view
            .settings
            .user
            .draft
            .insert("workbench.theme".into(), Value::Choice("system".into()));
        app.apply_settings();
        app.view
            .settings
            .user
            .draft
            .insert("editor.font_size".into(), Value::Number(15.0));
        for (system, expected) in [
            (eframe::egui::Theme::Dark, Theme::Dark),
            (eframe::egui::Theme::Light, Theme::Light),
        ] {
            let _ = ctx.run(
                eframe::egui::RawInput {
                    system_theme: Some(system),
                    ..Default::default()
                },
                |ctx| app.apply_workbench_settings(ctx),
            );
            assert_eq!(theme::current(&ctx.style().visuals), expected);
            assert_eq!(app.view.settings.user.pending(), 1);
        }
        assert_eq!(app.editor.files[0].id, document);
        assert_eq!(app.editor.files[0].text, "unsaved text");
        assert!(app.editor.files[0].dirty);
    }

    #[test]
    fn project_editor_scheme_is_local_to_workspace_documents() {
        let (mut app, store) = fixture();
        store.0.borrow_mut().files.insert(
            "/project/.lumen/settings.toml".into(),
            "[workbench]\ntheme = 'high-contrast'\n[editor]\ncolor_scheme = 'lumen-light'\n".into(),
        );
        app.editor.workspace = Some("/project".into());
        app.sync_project_settings();
        let ctx = eframe::egui::Context::default();
        app.apply_workbench_settings(&ctx);
        assert_eq!(
            crate::ui::theme::current(&ctx.style().visuals),
            crate::ui::theme::Theme::HighContrast
        );
        assert_eq!(
            app.view
                .settings
                .document_choice("editor.color_scheme", Some(Path::new("/project/main.rs"))),
            "lumen-light"
        );
        assert_eq!(
            app.view
                .settings
                .document_choice("editor.color_scheme", Some(Path::new("/other/main.rs"))),
            "workbench"
        );
    }

    #[test]
    fn quick_theme_sets_the_user_theme_and_clears_only_the_repository_overrides() {
        let (mut app, store) = fixture();
        store.0.borrow_mut().files.insert(
            "/project/.lumen/settings.toml".into(),
            "# repo\n[workbench]\ntheme = 'high-contrast'\n[editor]\ncolor_scheme = 'lumen-light'\nfont_size = 15\n".into(),
        );
        app.editor.workspace = Some("/project".into());
        app.sync_project_settings();
        let ctx = eframe::egui::Context::default();
        app.set_color_theme(ThemeChoice::Light);
        app.apply_workbench_settings(&ctx);
        assert_eq!(
            crate::ui::theme::current(&ctx.style().visuals),
            crate::ui::theme::Theme::Light
        );
        let files = store.0.borrow().files.clone();
        assert!(files[Path::new("/user/.lumen/settings.toml")].contains("theme = \"light\""));
        let project = &files[Path::new("/project/.lumen/settings.toml")];
        assert!(!project.contains("theme") && !project.contains("color_scheme"));
        assert!(project.contains("# repo") && project.contains("font_size = 15"));
        assert!(!app.view.settings.has_drafts());
    }

    #[test]
    fn quick_theme_leaves_a_repository_without_overrides_untouched_and_reports_failures() {
        let (mut app, store) = fixture();
        app.editor.workspace = Some("/project".into());
        app.sync_project_settings();
        app.set_color_theme(ThemeChoice::HighContrast);
        assert_eq!(store.0.borrow().writes, 1, "no project file is created");
        assert!(
            !store
                .0
                .borrow()
                .files
                .contains_key(Path::new("/project/.lumen/settings.toml"))
        );
        store.0.borrow_mut().fail = true;
        app.set_color_theme(ThemeChoice::Dark);
        assert_eq!(app.view.settings.choice("workbench.theme"), "high-contrast");
        assert!(app.view.status.contains("Could not set theme"));
    }

    #[test]
    fn a_choice_saves_at_once_and_typing_saves_after_a_pause() {
        let (mut app, store) = fixture();
        let ctx = eframe::egui::Context::default();
        let user = |app: &mut LumenApp, id: &str, value, when| {
            app.view.settings.user.change(id, Some(value), when);
        };
        user(
            &mut app,
            "editor.indent_guides",
            Value::Bool(false),
            SaveWhen::Now,
        );
        app.save_due_settings(&ctx);
        assert_eq!(store.0.borrow().writes, 1);
        assert!(!app.view.settings.boolean("editor.indent_guides"));

        user(
            &mut app,
            "search.exclude",
            Value::Text("gen".into()),
            SaveWhen::AfterPause,
        );
        app.save_due_settings(&ctx);
        user(
            &mut app,
            "search.exclude",
            Value::Text("generated".into()),
            SaveWhen::AfterPause,
        );
        app.save_due_settings(&ctx);
        assert_eq!(store.0.borrow().writes, 1, "still typing");
        app.view.settings.user.save_at = Some(Instant::now());
        app.save_due_settings(&ctx);
        app.save_due_settings(&ctx);
        assert_eq!(store.0.borrow().writes, 2);
        assert_eq!(app.view.settings.search_exclude(), "generated");
        assert!(!app.view.settings.has_drafts());

        app.view
            .settings
            .user
            .change("search.exclude", None, SaveWhen::Now);
        app.save_due_settings(&ctx);
        assert!(
            !app.view
                .settings
                .user
                .persisted
                .contains_key("search.exclude")
        );
    }

    #[test]
    fn an_invalid_value_stays_with_its_error_while_other_changes_are_saved() {
        let (mut app, store) = fixture();
        let ctx = eframe::egui::Context::default();
        let config = &mut app.view.settings.user;
        config.change("editor.font_size", Some(Value::Number(30.0)), SaveWhen::Now);
        config.change(
            "editor.indent_guides",
            Some(Value::Bool(false)),
            SaveWhen::Now,
        );
        app.save_due_settings(&ctx);
        let config = &app.view.settings.user;
        assert_eq!(config.draft["editor.font_size"], Value::Number(30.0));
        assert_eq!(
            config.invalid.keys().collect::<Vec<_>>(),
            ["editor.font_size"]
        );
        assert!(!app.view.settings.boolean("editor.indent_guides"));
        let path = Path::new("/user/.lumen/settings.toml");
        assert!(!store.0.borrow().files[path].contains("font_size"));

        // Not retried by itself; a taller line then makes both valid.
        app.save_due_settings(&ctx);
        assert_eq!(store.0.borrow().writes, 1);
        let config = &mut app.view.settings.user;
        config.change(
            "editor.line_height",
            Some(Value::Number(40.0)),
            SaveWhen::Now,
        );
        app.save_due_settings(&ctx);
        assert!(app.view.settings.user.invalid.is_empty());
        assert_eq!(app.view.settings.number("editor.font_size", None), 30.0);
    }

    #[test]
    fn a_file_changed_elsewhere_is_not_overwritten_and_the_change_is_kept() {
        let (mut app, store) = fixture();
        let ctx = eframe::egui::Context::default();
        let path = PathBuf::from("/user/.lumen/settings.toml");
        let theirs = "[editor]\nfont_size = 12\n".to_owned();
        store
            .0
            .borrow_mut()
            .files
            .insert(path.clone(), theirs.clone());
        let config = &mut app.view.settings.user;
        config.change(
            "editor.indent_guides",
            Some(Value::Bool(false)),
            SaveWhen::Now,
        );
        app.save_due_settings(&ctx);
        assert_eq!(store.0.borrow().files[&path], theirs);
        assert!(app.view.settings.user.error.is_some());
        assert_eq!(app.view.settings.user.pending(), 1);
        app.view.settings.user.discard();
        app.reload_settings();
        assert_eq!(app.view.settings.number("editor.font_size", None), 12.0);
    }

    #[test]
    fn switching_project_or_quitting_saves_what_was_being_typed() {
        let (mut app, store) = fixture();
        app.editor.workspace = Some("/first".into());
        app.sync_project_settings();
        let typed = || Some(Value::Text("dist".into()));
        let config = &mut app.view.settings.project;
        config.change("search.exclude", typed(), SaveWhen::AfterPause);
        app.editor.workspace = Some("/second".into());
        app.sync_project_settings();
        let first = PathBuf::from("/first/.lumen/settings.toml");
        assert!(store.0.borrow().files[&first].contains("dist"));

        let config = &mut app.view.settings.user;
        config.change("search.exclude", typed(), SaveWhen::AfterPause);
        app.flush_settings();
        assert!(!app.view.settings.has_drafts());
    }

    #[test]
    fn project_priority_outside_files_and_no_discovery_or_implicit_creation() {
        let (mut app, store) = fixture();
        store.0.borrow_mut().files.insert(
            "/project/.lumen/settings.toml".into(),
            "[editor]\nfont_size = 16\n".into(),
        );
        app.editor.workspace = Some("/project".into());
        app.sync_project_settings();
        assert_eq!(
            app.view
                .settings
                .number("editor.font_size", Some(Path::new("/project/src/a.rs"))),
            16.0
        );
        assert_eq!(app.view.settings.number("editor.font_size", None), 16.0);
        assert_eq!(
            app.view
                .settings
                .number("editor.font_size", Some(Path::new("/elsewhere/a.rs"))),
            14.0
        );
        assert_eq!(store.0.borrow().writes, 0);
        app.editor.workspace = None;
        app.sync_project_settings();
        assert_eq!(
            app.view
                .settings
                .number("editor.font_size", Some(Path::new("/project/src/a.rs"))),
            14.0
        );
    }
    #[test]
    fn drafts_are_separate_and_project_switch_does_not_discard_them() {
        let (mut app, _) = fixture();
        app.view
            .settings
            .user
            .draft
            .insert("editor.font_size".into(), Value::Number(15.0));
        app.editor.workspace = Some("/first".into());
        app.sync_project_settings();
        app.view
            .settings
            .project
            .draft
            .insert("editor.font_size".into(), Value::Number(16.0));
        app.editor.workspace = Some("/second".into());
        app.sync_project_settings();
        assert_eq!(app.view.settings.project.pending(), 0);
        app.editor.workspace = Some("/first".into());
        app.sync_project_settings();
        assert_eq!(app.view.settings.project.pending(), 1);
        assert_eq!(app.view.settings.user.pending(), 1);
    }
    #[test]
    fn failed_save_reload_and_invalid_layers_keep_valid_state_and_drafts() {
        let (mut app, store) = fixture();
        app.view
            .settings
            .user
            .draft
            .insert("editor.font_size".into(), Value::Number(16.0));
        store.0.borrow_mut().fail = true;
        app.apply_settings();
        assert_eq!(app.view.settings.number("editor.font_size", None), 14.0);
        assert_eq!(app.view.settings.user.pending(), 1);
        app.reload_settings();
        assert_eq!(app.view.settings.user.pending(), 1);
        store.0.borrow_mut().fail = false;
        app.apply_settings();
        assert_eq!(app.view.settings.number("editor.font_size", None), 16.0);
        assert_eq!(app.view.settings.user.pending(), 0);
        store.0.borrow_mut().files.insert(
            "/user/.lumen/settings.toml".into(),
            "[editor]\nfont_size = 'invalid'".into(),
        );
        app.reload_settings();
        assert_eq!(app.view.settings.number("editor.font_size", None), 16.0);
        assert!(app.view.settings.user.error.is_some());
    }
    #[test]
    fn config_tabs_and_geometry_errors_never_overwrite_or_mutate_documents() {
        let (mut app, store) = fixture();
        let path = app.view.settings.user.path.clone().unwrap();
        let mut document = crate::model::Document::from_path(path, "# unsaved config".into());
        document.dirty = true;
        let id = document.id;
        app.editor.files.push(document);
        app.view
            .settings
            .user
            .draft
            .insert("editor.font_size".into(), Value::Number(16.0));
        app.apply_settings();
        assert_eq!(store.0.borrow().writes, 0);
        assert_eq!(app.editor.files[0].text, "# unsaved config");
        assert!(app.editor.files[0].dirty);
        assert_eq!(app.editor.files[0].id, id);
        app.editor.files.clear();
        app.view
            .settings
            .user
            .draft
            .insert("editor.font_size".into(), Value::Number(30.0));
        app.apply_settings();
        assert_eq!(store.0.borrow().writes, 0);
        assert_eq!(app.view.settings.number("editor.font_size", None), 14.0);
    }
}
