//! What the last actions reported, where each message goes, and how long it stays.
//!
//! One rule decides where a message goes. Routine results fade from the status
//! line. Results you may want to act on, and warnings, pop up as a toast for a
//! while. Errors stay in a toast until they are dismissed. Losing work is a
//! dialog, which is not handled here.
//!
//! No egui and no clock here: callers pass the current time, so the lifetime
//! rules are tested with synthetic time.
//!
//! Most code still reports through `view.status`. [`Notices::observe_status`]
//! turns each change of that text into a notice. A result with something to do
//! about it is posted with `LumenApp::announce` instead.
use super::command::Command;
use crate::model::output_log::LogLevel;

/// Seconds an information message stays fully visible in the status bar.
pub(crate) const STATUS_SECS: f64 = 5.0;
/// Seconds the message then takes to fade out.
pub(crate) const FADE_SECS: f64 = 0.4;
/// Seconds a warning toast, or one offering an action, stays on screen.
pub(crate) const ACTION_TOAST_SECS: f64 = 10.0;
/// Seconds any other toast stays on screen.
pub(crate) const TOAST_SECS: f64 = 5.0;
/// Least time a toast stays after the pointer or keyboard focus leaves it.
pub(crate) const LINGER_SECS: f64 = 4.0;
/// Most toasts shown at once; older ones stay in the notifications list.
pub(crate) const MAX_TOASTS: usize = 3;
/// Most actions one notice offers.
pub(crate) const MAX_ACTIONS: usize = 2;
const MAX_HISTORY: usize = 100;

/// Free-text status messages that report a finished action by its past tense.
fn reports_completion(status: &str) -> bool {
    const DONE: [&str; 12] = [
        "Saved",
        "Committed",
        "Pushed",
        "Pulled",
        "Fetched",
        "Published",
        "Staged",
        "Unstaged",
        "Created",
        "Stashed",
        "Dropped",
        "Resolved",
    ];
    DONE.iter().any(|word| status.starts_with(word))
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Severity {
    Info,
    Success,
    Warning,
    Error,
}

impl From<LogLevel> for Severity {
    fn from(level: LogLevel) -> Self {
        match level {
            LogLevel::Info => Self::Info,
            LogLevel::Warn => Self::Warning,
            LogLevel::Error => Self::Error,
        }
    }
}

/// Something to do about a notice, as an existing typed command.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct NoticeAction {
    pub(crate) label: &'static str,
    pub(crate) command: Command,
}

/// A result worth a toast, before it is given a time and an identity.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct NoticeDraft {
    pub(crate) severity: Severity,
    pub(crate) title: String,
    pub(crate) detail: Option<String>,
    pub(crate) actions: Vec<NoticeAction>,
    /// A newer notice with the same key takes this one's toast away.
    pub(crate) key: Option<String>,
}

impl NoticeDraft {
    pub(crate) fn new(severity: Severity, title: impl Into<String>) -> Self {
        Self {
            severity,
            title: title.into(),
            detail: None,
            actions: Vec::new(),
            key: None,
        }
    }

    pub(crate) fn detail(mut self, detail: impl Into<String>) -> Self {
        self.detail = Some(detail.into()).filter(|text| !text.is_empty());
        self
    }

    /// Adds an action; any beyond [`MAX_ACTIONS`] are left out.
    pub(crate) fn action(mut self, label: &'static str, command: Command) -> Self {
        if self.actions.len() < MAX_ACTIONS {
            self.actions.push(NoticeAction { label, command });
        }
        self
    }

    pub(crate) fn key(mut self, key: impl Into<String>) -> Self {
        self.key = Some(key.into());
        self
    }
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Notice {
    pub(crate) id: u64,
    pub(crate) severity: Severity,
    pub(crate) text: String,
    pub(crate) detail: Option<String>,
    pub(crate) actions: Vec<NoticeAction>,
    key: Option<String>,
    pub(crate) posted_at: f64,
    /// Wall-clock time it was posted, for the notifications list.
    pub(crate) clock: String,
    /// How many times the same message arrived in a row.
    pub(crate) count: u32,
    /// It pops up, and is kept in the notifications list.
    pub(crate) toast: bool,
    /// When its toast leaves by itself; `None` while it waits to be dismissed.
    expires_at: Option<f64>,
    /// Its toast is gone for good.
    pub(crate) dismissed: bool,
    /// Counted as seen by the notifications list.
    read: bool,
}

impl Notice {
    fn toast_showing(&self, now: f64) -> bool {
        self.toast && !self.dismissed && self.expires_at.is_none_or(|end| now < end)
    }
}

pub(crate) struct Notices {
    history: Vec<Notice>,
    next_id: u64,
    /// The last `view.status` text seen; `None` until the first observation, so
    /// the text the app starts with is not announced.
    seen_status: Option<String>,
    /// Announced since the last frame, waiting for that frame's time.
    announced: Vec<NoticeDraft>,
    /// Routine results stay in the status line (`workbench.quiet_results`).
    pub(crate) quiet: bool,
}

impl Default for Notices {
    fn default() -> Self {
        Self {
            history: Vec::new(),
            next_id: 0,
            seen_status: None,
            announced: Vec::new(),
            quiet: true,
        }
    }
}

impl Notices {
    /// Posts a plain message: a toast for warnings and errors, and for finished
    /// actions too when routine results are not kept quiet.
    pub(crate) fn post(&mut self, severity: Severity, text: impl Into<String>, now: f64) {
        let toast = match severity {
            Severity::Error | Severity::Warning => true,
            Severity::Success => !self.quiet,
            Severity::Info => false,
        };
        self.add(NoticeDraft::new(severity, text), toast, now);
    }

    /// Queues a result for a toast at the end of this frame.
    pub(crate) fn announce(&mut self, draft: NoticeDraft) {
        // The same words in `view.status` are this notice, not another one.
        self.seen_status = Some(draft.title.clone());
        self.announced.push(draft);
    }

    /// Posts everything announced since the last call.
    pub(crate) fn deliver(&mut self, now: f64) {
        for draft in std::mem::take(&mut self.announced) {
            self.add(draft, true, now);
        }
    }

    fn add(&mut self, draft: NoticeDraft, toast: bool, now: f64) {
        if draft.title.is_empty() {
            return;
        }
        let lifetime = if draft.severity == Severity::Warning || !draft.actions.is_empty() {
            ACTION_TOAST_SECS
        } else {
            TOAST_SECS
        };
        let expires_at = (draft.severity != Severity::Error).then_some(now + lifetime);
        if let Some(last) = self.history.last_mut()
            && !last.dismissed
            && last.severity == draft.severity
            && last.text == draft.title
            && last.detail == draft.detail
            && last.actions == draft.actions
        {
            last.count += 1;
            last.posted_at = now;
            last.expires_at = expires_at;
            last.read = false;
            return;
        }
        if draft.key.is_some() {
            for notice in &mut self.history {
                if notice.key == draft.key {
                    notice.dismissed = true;
                }
            }
        }
        self.next_id += 1;
        self.history.push(Notice {
            id: self.next_id,
            severity: draft.severity,
            text: draft.title,
            detail: draft.detail,
            actions: draft.actions,
            key: draft.key,
            posted_at: now,
            clock: chrono::Local::now().format("%H:%M").to_string(),
            count: 1,
            toast,
            expires_at,
            dismissed: false,
            read: false,
        });
        if self.history.len() > MAX_HISTORY {
            // Status text goes first, so it cannot push out what the list keeps.
            let oldest = self.history.iter().position(|notice| !notice.toast);
            self.history.remove(oldest.unwrap_or(0));
        }
    }

    /// Posts `status` when it differs from the last text seen.
    pub(crate) fn observe_status(&mut self, status: &str, now: f64) {
        let Some(seen) = &self.seen_status else {
            self.seen_status = Some(status.to_owned());
            return;
        };
        if seen == status {
            return;
        }
        self.seen_status = Some(status.to_owned());
        let mut severity: Severity = crate::model::output_log::classify_status(status).into();
        if severity == Severity::Info && reports_completion(status) {
            severity = Severity::Success;
        }
        self.post(severity, status, now);
    }

    /// The newest notice still worth showing in the status bar, with its opacity.
    /// One that pops up is left to its toast.
    pub(crate) fn status_line(&self, now: f64) -> Option<(&Notice, f32)> {
        let notice = self.history.last().filter(|notice| !notice.toast)?;
        let age = now - notice.posted_at;
        if age >= STATUS_SECS + FADE_SECS {
            return None;
        }
        let opacity = if age <= STATUS_SECS {
            1.0
        } else {
            (1.0 - (age - STATUS_SECS) / FADE_SECS) as f32
        };
        Some((notice, opacity.clamp(0.0, 1.0)))
    }

    /// Toasts to draw, oldest first.
    pub(crate) fn toasts(&self, now: f64) -> Vec<&Notice> {
        let mut shown: Vec<&Notice> = self
            .history
            .iter()
            .filter(|notice| notice.toast_showing(now))
            .collect();
        let extra = shown.len().saturating_sub(MAX_TOASTS);
        shown.drain(..extra);
        shown
    }

    /// Keeps a toast from leaving while it is pointed at or has focus.
    pub(crate) fn hold(&mut self, id: u64, now: f64) {
        if let Some(end) = self.find(id).and_then(|notice| notice.expires_at.as_mut()) {
            *end = end.max(now + LINGER_SECS);
        }
    }

    pub(crate) fn dismiss(&mut self, id: u64) {
        if let Some(notice) = self.find(id) {
            notice.dismissed = true;
            notice.read = true;
        }
    }

    /// An action was chosen: it is not offered twice.
    pub(crate) fn act(&mut self, id: u64) {
        self.dismiss(id);
        if let Some(notice) = self.find(id) {
            notice.actions.clear();
        }
    }

    fn find(&mut self, id: u64) -> Option<&mut Notice> {
        self.history.iter_mut().find(|notice| notice.id == id)
    }

    /// Everything that popped up, newest first.
    pub(crate) fn list(&self) -> impl Iterator<Item = &Notice> {
        self.history.iter().rev().filter(|notice| notice.toast)
    }

    pub(crate) fn unread(&self) -> usize {
        self.list().filter(|notice| !notice.read).count()
    }

    pub(crate) fn mark_read(&mut self) {
        for notice in &mut self.history {
            notice.read = true;
        }
    }

    /// Empties the notifications list; the toasts it describes go too.
    pub(crate) fn clear(&mut self) {
        self.history.retain(|notice| !notice.toast);
    }

    /// Seconds until something visible changes, so idle frames stay idle.
    pub(crate) fn next_change(&self, now: f64) -> Option<f64> {
        let mut soonest: Option<f64> = None;
        let mut consider = |at: f64| {
            let wait = (at - now).max(0.0);
            soonest = Some(soonest.map_or(wait, |current| current.min(wait)));
        };
        if let Some((last, _)) = self.status_line(now) {
            // Fading needs frames; before that one wake-up at the fade start.
            consider(if now < last.posted_at + STATUS_SECS {
                last.posted_at + STATUS_SECS
            } else {
                now + 0.03
            });
        }
        for notice in &self.history {
            if notice.toast_showing(now)
                && let Some(end) = notice.expires_at
            {
                consider(end);
            }
        }
        soonest
    }

    #[cfg(test)]
    pub(crate) fn history(&self) -> &[Notice] {
        &self.history
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_status_text_the_app_starts_with_is_not_announced() {
        let mut notices = Notices::default();
        notices.observe_status("Ready", 0.0);
        assert!(notices.history().is_empty());
        notices.observe_status("Ready", 1.0);
        assert!(notices.history().is_empty());
        notices.observe_status("Opened folder", 2.0);
        assert_eq!(notices.history().len(), 1);
    }

    #[test]
    fn information_fades_after_five_seconds_and_is_gone_after_the_fade() {
        let mut notices = Notices::default();
        notices.post(Severity::Info, "Explorer refreshed", 10.0);
        assert_eq!(notices.status_line(14.9).map(|(_, o)| o), Some(1.0));
        let fading = notices.status_line(15.2).map(|(_, o)| o).unwrap();
        assert!(fading > 0.0 && fading < 1.0, "{fading}");
        assert!(notices.status_line(15.5).is_none());
        assert!(notices.toasts(10.1).is_empty(), "information never pops up");
    }

    #[test]
    fn an_error_toast_survives_until_it_is_dismissed() {
        let mut notices = Notices::default();
        notices.observe_status("Ready", 0.0);
        notices.observe_status("Could not pull: network unreachable", 1.0);
        assert_eq!(notices.toasts(1.0).len(), 1);
        assert_eq!(notices.toasts(61.0).len(), 1, "still there after a minute");
        let id = notices.toasts(61.0)[0].id;
        notices.dismiss(id);
        assert!(notices.toasts(61.0).is_empty());
    }

    #[test]
    fn completed_actions_are_successes_and_other_text_stays_information() {
        let mut notices = Notices::default();
        notices.observe_status("Ready", 0.0);
        notices.observe_status("Pushed local commits", 1.0);
        notices.observe_status("Explorer refreshed", 2.0);
        let severities: Vec<_> = notices.history().iter().map(|n| n.severity).collect();
        assert_eq!(severities, [Severity::Success, Severity::Info]);
    }

    #[test]
    fn warnings_pop_up_for_ten_seconds() {
        let mut notices = Notices::default();
        notices.post(Severity::Warning, "Save cancelled", 0.0);
        assert_eq!(notices.toasts(9.9).len(), 1);
        assert!(notices.toasts(10.1).is_empty());
    }

    #[test]
    fn repeats_coalesce_and_only_three_toasts_show() {
        let mut notices = Notices::default();
        notices.post(Severity::Error, "Failed to save", 0.0);
        notices.post(Severity::Error, "Failed to save", 1.0);
        assert_eq!(notices.history().len(), 1);
        assert_eq!(notices.history()[0].count, 2);
        for n in 0..4 {
            notices.post(Severity::Error, format!("Error {n}"), 2.0);
        }
        let shown = notices.toasts(3.0);
        assert_eq!(shown.len(), MAX_TOASTS);
        assert_eq!(shown.last().unwrap().text, "Error 3");
    }

    #[test]
    fn an_idle_notice_center_asks_for_no_repaint() {
        let mut notices = Notices::default();
        assert_eq!(notices.next_change(0.0), None);
        notices.post(Severity::Error, "Failed", 0.0);
        assert_eq!(notices.next_change(1000.0), None, "errors are static");
        notices.post(Severity::Info, "Saved", 1000.0);
        let wait = notices.next_change(1000.0).unwrap();
        assert!((wait - STATUS_SECS).abs() < 1e-9);
    }

    fn undoable(title: &str) -> NoticeDraft {
        NoticeDraft::new(Severity::Success, title).action("Undo", Command::RefreshExplorer)
    }

    #[test]
    fn an_announced_result_pops_up_once_even_when_the_status_says_the_same() {
        let mut notices = Notices::default();
        notices.observe_status("Ready", 0.0);
        notices.announce(undoable("Committed 2 files"));
        notices.deliver(1.0);
        notices.observe_status("Committed 2 files", 1.0);
        assert_eq!(notices.history().len(), 1);
        assert_eq!(notices.toasts(1.0).len(), 1);
        assert!(notices.status_line(1.0).is_none(), "the toast says it");
        assert_eq!(notices.toasts(10.9).len(), 1);
        assert!(notices.toasts(11.1).is_empty());
        assert_eq!(notices.list().count(), 1, "still in the list");
    }

    #[test]
    fn a_toast_does_not_leave_while_it_is_held() {
        let mut notices = Notices::default();
        notices.announce(undoable("Moved a file"));
        notices.deliver(0.0);
        let id = notices.toasts(0.0)[0].id;
        notices.hold(id, 9.5);
        assert_eq!(notices.toasts(13.4).len(), 1);
        assert!(notices.toasts(13.6).is_empty());
        // Holding it early never shortens the time it has.
        notices.announce(undoable("Moved another file"));
        notices.deliver(20.0);
        let id = notices.toasts(20.0)[0].id;
        notices.hold(id, 20.5);
        assert_eq!(notices.toasts(29.9).len(), 1);
    }

    #[test]
    fn a_keyed_notice_replaces_the_toast_of_the_one_before() {
        let mut notices = Notices::default();
        let run = |title: &str| NoticeDraft::new(Severity::Error, title).key("run test");
        notices.announce(run("1 test failed"));
        notices.deliver(0.0);
        notices.announce(run("2 tests failed"));
        notices.deliver(1.0);
        let shown: Vec<_> = notices.toasts(2.0).iter().map(|n| &n.text).collect();
        assert_eq!(shown, ["2 tests failed"]);
        assert_eq!(notices.list().count(), 2);
    }

    #[test]
    fn unread_counts_what_popped_up_until_the_list_is_opened_or_it_is_dismissed() {
        let mut notices = Notices::default();
        notices.post(Severity::Info, "Explorer refreshed", 0.0);
        notices.post(Severity::Error, "Push failed", 0.0);
        notices.announce(undoable("Committed 1 file"));
        notices.deliver(0.0);
        assert_eq!(notices.unread(), 2);
        let id = notices.toasts(0.0)[0].id;
        notices.dismiss(id);
        assert_eq!(notices.unread(), 1);
        notices.mark_read();
        assert_eq!(notices.unread(), 0);
        notices.clear();
        assert_eq!(notices.list().count(), 0);
        assert!(notices.toasts(0.0).is_empty());
    }

    #[test]
    fn a_chosen_action_is_not_offered_again_and_at_most_two_are_kept() {
        let mut notices = Notices::default();
        notices.announce(
            undoable("Committed 1 file")
                .action("Push", Command::PushSourceControl)
                .action("More", Command::ShowOutput),
        );
        notices.deliver(0.0);
        let notice = notices.toasts(0.0)[0].clone();
        assert_eq!(notice.actions.len(), MAX_ACTIONS);
        notices.act(notice.id);
        assert!(notices.toasts(0.0).is_empty());
        assert!(notices.list().all(|notice| notice.actions.is_empty()));
    }

    #[test]
    fn routine_results_pop_up_only_when_they_are_not_kept_quiet() {
        let mut notices = Notices::default();
        notices.observe_status("Ready", 0.0);
        notices.observe_status("Saved", 1.0);
        assert!(notices.toasts(1.0).is_empty());
        notices.quiet = false;
        notices.observe_status("Pushed local commits", 2.0);
        assert_eq!(notices.toasts(2.0).len(), 1);
        notices.observe_status("Explorer refreshed", 3.0);
        assert_eq!(notices.toasts(3.0).len(), 1, "information stays quiet");
    }

    #[test]
    fn status_text_never_pushes_a_notification_out_of_the_list() {
        let mut notices = Notices::default();
        notices.announce(undoable("Moved a file"));
        notices.deliver(0.0);
        for n in 0..MAX_HISTORY * 2 {
            notices.post(Severity::Info, format!("Status {n}"), 1.0);
        }
        assert_eq!(notices.history().len(), MAX_HISTORY);
        assert_eq!(notices.list().count(), 1);
    }
}
