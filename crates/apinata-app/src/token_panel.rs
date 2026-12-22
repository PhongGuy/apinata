//! The token panel under the OAuth 2.0 editor: the cached token's status and scopes, with
//! Get token, Refresh and Clear for the auth a request, a folder or the collection uses. The
//! access token itself shows masked, with reveal and copy.

use crate::ui::LockButton as _;
use crate::ui::SolidRing as _;
use std::path::PathBuf;
use std::time::{Duration, SystemTime};

use apinata_core::{
    AuthorizeOptions, CancelHandle, ItemPath, OAuth2Error, OAuth2Target, Persistence, RequestFile,
    RunPlan, TokenStatus, VarContext, Warning, clear_oauth2_token, oauth2_access_token,
    oauth2_authorize_warnings, oauth2_status, oauth2_token_warnings,
};
use gpui_kit::assets::IconName;
use gpui_kit::component::button::Button;
use gpui_kit::component::tooltip::Tooltip;
use gpui_kit::component::{ActiveTheme as _, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::prelude::*;
use gpui_kit::{
    App, ClipboardItem, Entity, FocusHandle, Result, Task, TestSupportExt, Window, div,
};

use crate::command::{Command, Target};
use crate::env_table::SECRET_HIDDEN;
use crate::send_model::plan_message;
use crate::workspace::Workspace;
use crate::{executor, oauth2_tokens, response_pane, settings, style, tokio_bridge, ui};

/// Where the panel's auth lives, read on every refresh (requests can be renamed).
pub type Locate = Box<dyn Fn(&App) -> Option<(PathBuf, Target)>>;

/// Run before Get token: the labels of the required fields left blank, which it marks.
pub type Check = Box<dyn Fn(&mut App) -> Vec<&'static str>>;

/// Run before every action: commits a secret still being typed, as Send does. It sends
/// through the editor, which refreshes this panel, so it runs outside the panel's update.
pub type Commit = std::rc::Rc<dyn Fn(&mut App)>;

/// The neutral line a sign-in the user cancelled leaves.
pub const CANCELLED: &str = "Sign-in cancelled";

// How often the status is read again, for the expiry countdown and environment switches.
const REREAD: Duration = Duration::from_secs(15);

enum Action {
    Get(AuthorizeOptions),
    Refresh,
    Clear,
}

// What the panel's auth is, resolved from the plan of its item.
enum Planned {
    Request(Box<RequestFile>),
    Folder(ItemPath),
    Collection,
}

impl Planned {
    fn target(&self) -> OAuth2Target<'_> {
        match self {
            Planned::Request(req) => OAuth2Target::Request(req),
            Planned::Folder(item) => OAuth2Target::Folder(item),
            Planned::Collection => OAuth2Target::Collection,
        }
    }
}

// How an action ended short: an error, or a sign-in the user cancelled, which is none.
enum Stopped {
    // The line shown, and the error's own text when the line rewords it.
    Failed(String, Option<String>),
    Cancelled,
}

// What a read finds: the token's status and its access token.
type Read = (Option<TokenStatus>, Option<String>);

// An action's stop, if it had one, the status read after it, and the hidden characters of
// what it sent or handed the browser.
type Outcome = (Option<Stopped>, Result<Read, String>, Vec<String>);

/// Shows the cached token of one auth and offers Get token, Refresh and Clear.
pub struct TokenPanel {
    workspace: Entity<Workspace>,
    locate: Locate,
    status: Option<TokenStatus>,
    token: Option<String>,
    token_revealed: bool,
    action_error: Option<String>,
    // The raw text behind a reworded action error, shown as its tooltip.
    action_detail: Option<String>,
    action_note: Option<&'static str>,
    // The hidden characters the last Get token or Refresh sent in its token request.
    warnings: Vec<String>,
    // The required fields Get token found blank and that are still blank; an edit keeps them.
    missing: Vec<&'static str>,
    check: Option<Check>,
    commit: Option<Commit>,
    read_error: Option<String>,
    memory_only: Option<String>,
    // A read can be replaced at any time; an action is never cut short by a read.
    read: Option<Task<()>>,
    action: Option<Task<()>>,
    reads_started: usize,
    // Get token's own focus, which a sign-in dialog it opened hands back on closing.
    get_focus: FocusHandle,
    _ticker: Task<()>,
}

impl TokenPanel {
    /// A panel for the auth `locate` finds; it reads the status at once and every 15 s.
    pub fn new(workspace: Entity<Workspace>, locate: Locate, cx: &mut Context<Self>) -> Self {
        let ticker = cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor().timer(REREAD).await;
                if this.update(cx, |p, cx| p.reread(cx)).is_err() {
                    break;
                }
            }
        });
        let mut panel = TokenPanel {
            workspace,
            locate,
            status: None,
            token: None,
            token_revealed: false,
            action_error: None,
            action_detail: None,
            action_note: None,
            warnings: Vec::new(),
            missing: Vec::new(),
            check: None,
            commit: None,
            read_error: None,
            memory_only: None,
            read: None,
            action: None,
            reads_started: 0,
            get_focus: cx.focus_handle(),
            _ticker: ticker,
        };
        panel.reread(cx);
        panel
    }

    /// Re-plan the target and re-read its status from the shared cache (loaded first).
    pub fn refresh(&mut self, cx: &mut Context<Self>) {
        if self.action.is_some() {
            return;
        }
        self.action_error = None;
        self.action_detail = None;
        self.action_note = None;
        self.warnings.clear();
        self.reread(cx);
    }

    /// Sets the check Get token runs first; blank required fields stop it with one message.
    pub fn set_check(&mut self, check: Check) {
        self.check = Some(check);
    }

    /// Sets the commit every action runs first, so it reads the secret being typed.
    pub fn set_commit(&mut self, commit: Commit) {
        self.commit = Some(commit);
    }

    /// Narrows the blank-field summary to `labels`, the fields still marked after an edit.
    pub fn set_missing(&mut self, labels: Vec<&'static str>, cx: &mut Context<Self>) {
        if self.missing != labels {
            self.missing = labels;
            cx.notify();
        }
    }

    /// Fetches a token, signing in through the browser for interactive grants.
    pub fn get_token(&mut self, cx: &mut Context<Self>) {
        if self.action.is_some() {
            return;
        }
        // Only an auth the panel acts on is checked; otherwise the action says why it cannot run.
        self.missing = match &self.check {
            Some(check) if (self.locate)(cx).is_some() => check(cx),
            _ => Vec::new(),
        };
        if !self.missing.is_empty() {
            self.action_error = None;
            self.action_detail = None;
            self.action_note = None;
            self.warnings.clear();
            return cx.notify();
        }
        let opener = Some(self.get_focus.downgrade());
        let how = crate::oauth2_signin::authorize_options_from(opener, cx);
        self.act(Action::Get(how), cx);
    }

    /// Exchanges the held refresh token for a new token.
    pub fn refresh_token(&mut self, cx: &mut Context<Self>) {
        self.act(Action::Refresh, cx);
    }

    /// Forgets the auth's cached tokens.
    pub fn clear(&mut self, cx: &mut Context<Self>) {
        self.act(Action::Clear, cx);
    }

    /// `status_line` of the last read status.
    pub fn status_text(&self) -> String {
        status_line(self.status.as_ref(), SystemTime::now())
    }

    /// `scope_line` of the last read status.
    pub fn scope_text(&self) -> Option<String> {
        scope_line(self.status.as_ref())
    }

    /// The access token as shown: masked until revealed; `None` when no token is held.
    pub fn token_text(&self) -> Option<String> {
        let token = self.token.as_ref()?;
        Some(if self.token_revealed {
            token.clone()
        } else {
            SECRET_HIDDEN.to_owned()
        })
    }

    /// Shows the access token itself when `on`, else its mask.
    pub fn set_token_revealed(&mut self, on: bool, cx: &mut Context<Self>) {
        self.token_revealed = on;
        cx.notify();
    }

    /// Copies the access token itself, masked or not.
    pub fn copy_token(&self, cx: &mut App) {
        if let Some(token) = &self.token {
            cx.write_to_clipboard(ClipboardItem::new_string(token.clone()));
        }
    }

    /// The last action's error, else its neutral note, else the cache's MemoryOnly reason.
    pub fn notice(&self) -> Option<String> {
        self.error()
            .or_else(|| self.action_note.map(str::to_owned))
            .or_else(|| self.memory_only.clone())
    }

    /// The last action's error, else the blank required fields, else the last status read's
    /// error.
    pub fn error(&self) -> Option<String> {
        self.action_error
            .clone()
            .or_else(|| (!self.missing.is_empty()).then(|| missing_message(&self.missing)))
            .or_else(|| self.read_error.clone())
    }

    /// The hidden characters the last Get token or Refresh sent in its token request.
    pub fn warnings(&self) -> &[String] {
        &self.warnings
    }

    /// The transport text behind the last action's error, which its tooltip shows.
    pub fn error_detail(&self) -> Option<String> {
        self.action_error.as_ref().and(self.action_detail.clone())
    }

    /// Whether any read or action is in flight, including the read made at creation.
    pub fn is_busy(&self) -> bool {
        self.read.is_some() || self.action.is_some()
    }

    /// How many status reads (runs without an action) have started.
    pub fn reads_started(&self) -> usize {
        self.reads_started
    }

    // A read keeps the last action's error, so the timer does not wipe it unseen.
    fn reread(&mut self, cx: &mut Context<Self>) {
        if self.action.is_some() {
            return;
        }
        self.read = self.run(None, cx).ok();
        if self.read.is_some() {
            self.reads_started += 1;
        }
        cx.notify();
    }

    // Typing still owed is committed first, deferred out of this update; its edit queues on
    // the collection actor ahead of the action's plan, so the plan reads it.
    fn act(&mut self, action: Action, cx: &mut Context<Self>) {
        if self.action.is_some() {
            return;
        }
        let Some(commit) = self.commit.clone() else {
            return self.start(action, cx);
        };
        let this = cx.weak_entity();
        cx.defer(move |cx| {
            commit(cx);
            let _ = this.update(cx, |p, cx| p.start(action, cx));
        });
    }

    // Actions are refused while one runs; starting one drops any read, which has no effects.
    fn start(&mut self, action: Action, cx: &mut Context<Self>) {
        if self.action.is_some() {
            return;
        }
        self.read = None;
        self.action_error = None;
        self.action_detail = None;
        self.action_note = None;
        self.warnings.clear();
        let Some(exec) = executor::shared(cx) else {
            self.action_error = Some("the HTTP client is not ready".into());
            return cx.notify();
        };
        match self.run(Some((action, exec)), cx) {
            Ok(task) => self.action = Some(task),
            Err(why) => self.action_error = Some(why),
        }
        cx.notify();
    }

    // Plans the target on its collection actor, then on tokio loads the cache, runs the
    // action if any and reads the status; the result lands in the slot that started it.
    // `Err` says why nothing could start.
    fn run(
        &mut self,
        action: Option<(Action, std::sync::Arc<apinata_core::Executor>)>,
        cx: &mut Context<Self>,
    ) -> Result<Task<()>, String> {
        if !tokio_bridge::is_running(cx) {
            return Err("the HTTP client is not ready".into());
        }
        let is_action = action.is_some();
        let signs_in = matches!(action, Some((Action::Get(_), _)));
        let (root, target) = (self.locate)(cx).ok_or("no OAuth 2.0 auth to act on")?;
        let item = match &target {
            Target::Request(item) | Target::Folder(item) => item.clone(),
            Target::Collection => ItemPath::root(),
            Target::Environment(_) => return Err("environments have no token".into()),
        };
        let (reply, answer) = async_channel::bounded(1);
        let plan = Command::Plan { item, reply };
        self.workspace
            .update(cx, |w, cx| w.send(&root, plan, cx))
            .ok_or("the collection was closed")?;
        let cache = oauth2_tokens::shared(cx);
        Ok(cx.spawn(async move |this, cx| {
            let planned = match answer.recv().await {
                Ok(Ok(planned)) => Ok(planned),
                Ok(Err(e)) => Err(plan_message(&e)),
                Err(_) => Err("the collection was closed".to_owned()),
            };
            // Requests that inherit their timeout take the Preferences default.
            let planned = match planned {
                Ok(p) => {
                    let ctx = this
                        .update(cx, |_, cx| settings::with_send_settings(&p.context, cx))
                        .unwrap_or_else(|_| p.context.clone());
                    planned_target(target, &p.plan).map(|which| (which, ctx))
                }
                Err(e) => Err(e),
            };
            let outcome = match planned {
                Err(e) => (None, Err(e), Vec::new()),
                Ok((which, ctx)) => {
                    // A look-alike sign-in URL is listed before the browser can open.
                    if signs_in {
                        let early = lines(&oauth2_authorize_warnings(which.target(), &ctx));
                        let _ = this.update(cx, |p, cx| {
                            p.warnings = early;
                            cx.notify();
                        });
                    }
                    let load = cache.clone();
                    let work = async move {
                        load.load().await;
                        perform(&which, &ctx, action).await
                    };
                    let task = cx.update(|cx| tokio_bridge::spawn(cx, work));
                    task.await
                        .unwrap_or_else(|e| (None, Err(e.to_string()), Vec::new()))
                }
            };
            let _ = this.update(cx, |p, cx| {
                p.apply(outcome, is_action, &cache.persistence());
                if is_action {
                    p.action = None;
                    // A token request may have stored cookies.
                    executor::jar_changed(cx);
                } else {
                    p.read = None;
                }
                cx.notify();
            });
        }))
    }

    fn apply(
        &mut self,
        (acted, status, warnings): Outcome,
        is_action: bool,
        persistence: &Persistence,
    ) {
        if is_action {
            self.warnings = warnings;
            (self.action_error, self.action_detail, self.action_note) = match acted {
                Some(Stopped::Failed(e, detail)) => (Some(e), detail, None),
                Some(Stopped::Cancelled) => (None, None, Some(CANCELLED)),
                None => (None, None, None),
            };
        }
        match status {
            Ok((status, token)) => {
                self.status = status;
                self.token = token;
                self.read_error = None;
            }
            Err(e) => {
                self.status = None;
                self.token = None;
                self.read_error = Some(e);
            }
        }
        // A token that comes after none starts masked again.
        if self.token.is_none() {
            self.token_revealed = false;
        }
        self.memory_only = match persistence {
            Persistence::MemoryOnly { reason } => Some(reason.clone()),
            _ => None,
        };
    }
}

// A request's auth is read from its planned, draft-aware file; a folder's or the
// collection's from a probe core places there.
fn planned_target(target: Target, plan: &RunPlan) -> Result<Planned, String> {
    Ok(match target {
        Target::Folder(item) => Planned::Folder(item),
        Target::Collection => Planned::Collection,
        _ => {
            let req = plan.requests().next().ok_or("the request was not found")?;
            Planned::Request(Box::new(req.clone()))
        }
    })
}

async fn perform(
    which: &Planned,
    ctx: &VarContext,
    action: Option<(Action, std::sync::Arc<apinata_core::Executor>)>,
) -> Outcome {
    let target = which.target();
    let cancel = CancelHandle::new();
    let fetches = matches!(action, Some((Action::Get(_) | Action::Refresh, _)));
    let acted = match action {
        None => Ok(()),
        Some((Action::Get(how), exec)) => {
            exec.fetch_token(target, ctx, &how, &cancel).await.map(drop)
        }
        Some((Action::Refresh, exec)) => exec.refresh_token(target, ctx, &cancel).await.map(drop),
        Some((Action::Clear, _)) => clear_oauth2_token(target, ctx).await.map(drop),
    };
    let status = oauth2_status(target, ctx)
        .and_then(|status| Ok((status, oauth2_access_token(target, ctx)?)))
        .map_err(|e| e.to_string());
    let stopped = acted.err().map(|e| match e {
        OAuth2Error::Cancelled => Stopped::Cancelled,
        // A transport failure reads as a failed send does; its raw text stays as the detail.
        e => {
            let raw = e.to_string();
            let text = match &e {
                OAuth2Error::Exec(x) => response_pane::transport_text(x),
                _ => None,
            };
            match text {
                Some(text) => Stopped::Failed(text, Some(raw)),
                None => Stopped::Failed(raw, None),
            }
        }
    });
    // A token request lists its hidden characters whether or not a token came back. A
    // cancelled sign-in may have sent none, so it lists only what the browser was handed.
    let warnings = match &stopped {
        _ if !fetches => Vec::new(),
        Some(Stopped::Cancelled) => lines(&oauth2_authorize_warnings(target, ctx)),
        _ => lines(&oauth2_token_warnings(target, ctx)),
    };
    (stopped, status, warnings)
}

fn lines(warnings: &[Warning]) -> Vec<String> {
    warnings.iter().map(ToString::to_string).collect()
}

// "A is empty", "A and B are empty" or "A, B and C are empty".
fn missing_message(labels: &[&str]) -> String {
    match labels {
        [] => String::new(),
        [one] => format!("{one} is empty"),
        [rest @ .., last] => format!("{} and {last} are empty", rest.join(", ")),
    }
}

/// "Scopes granted: <scope>" when the provider named at least one scope.
pub fn scope_line(status: Option<&TokenStatus>) -> Option<String> {
    let scope = status?.scope.as_deref()?.trim();
    (!scope.is_empty()).then(|| format!("Scopes granted: {scope}"))
}

/// "No token", "Valid, expires in 54 min", "Valid, expires in 2 h 5 min",
/// "Valid, expires in less than a minute", "Valid, no expiry" or "Expired";
/// ", has a refresh token" appended when one is held.
pub fn status_line(status: Option<&TokenStatus>, now: SystemTime) -> String {
    let Some(status) = status else {
        return "No token".to_owned();
    };
    let mut line = if status.is_expired(now) {
        "Expired".to_owned()
    } else {
        match status.expires_at {
            None => "Valid, no expiry".to_owned(),
            Some(end) => {
                // Minutes round down, so the countdown never promises more than is left.
                let minutes = end.duration_since(now).unwrap_or_default().as_secs() / 60;
                match (minutes / 60, minutes % 60) {
                    (0, 0) => "Valid, expires in less than a minute".to_owned(),
                    (0, m) => format!("Valid, expires in {m} min"),
                    (h, 0) => format!("Valid, expires in {h} h"),
                    (h, m) => format!("Valid, expires in {h} h {m} min"),
                }
            }
        }
    };
    if status.has_refresh_token {
        line.push_str(", has a refresh token");
    }
    line
}

impl TokenPanel {
    // The access token on one line, cut short when long, then its eye and copy buttons.
    fn token_row(&self, text: String, cx: &mut Context<Self>) -> impl IntoElement {
        let revealed = self.token_revealed;
        let (face, icon, words) = if revealed {
            ("oauth2-token-hide", IconName::EyeOff, "Hide token")
        } else {
            ("oauth2-token-reveal", IconName::Eye, "Show token")
        };
        h_flex()
            .id("oauth2-token-value-row")
            .gap(style::SPACE_2)
            .items_center()
            .child(
                div()
                    .id("oauth2-token-value")
                    .test_support()
                    .aria_label(text.clone())
                    .min_w_0()
                    .max_w(style::WIDE_INPUT_WIDTH)
                    .truncate()
                    .text_size(style::TEXT_SMALL)
                    .child(text),
            )
            .child(
                ui::swap_icon_button("oauth2-token-eye", face, icon, words, cx)
                    .on_click(cx.listener(move |p, _, _, cx| p.set_token_revealed(!revealed, cx))),
            )
            .child(
                ui::icon_button("oauth2-token-copy", IconName::Copy, "Copy token", None, cx)
                    .on_click(cx.listener(|p, _, _, cx| p.copy_token(cx))),
            )
    }
}

impl Render for TokenPanel {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let busy = self.is_busy();
        let can_refresh = self.status.as_ref().is_some_and(|s| s.has_refresh_token);
        let small = |id: &'static str, text: String| {
            div()
                .id(id)
                .test_support()
                .text_size(style::TEXT_SMALL)
                .child(text)
        };
        // A failure reads as an error; the memory-only reason is information and stays muted.
        // A reworded error keeps the raw text it came from as its tooltip.
        let detail = self.action_error.as_ref().and(self.action_detail.clone());
        let error = self.error().map(|text| {
            small("oauth2-token-error", text.clone())
                .aria_label(text)
                .text_color(cx.theme().danger)
                .when_some(detail, |d, detail| {
                    d.tooltip(ui::tooltip(move |window, cx| {
                        Tooltip::new(detail.clone()).build(window, cx)
                    }))
                })
        });
        let note = self.action_note.map(|text| {
            small("oauth2-token-note", text.to_owned())
                .aria_label(text)
                .text_color(cx.theme().muted_foreground)
        });
        // Hidden characters warn like a send's, one accessible line each.
        let warning = cx.theme().warning;
        let warnings: Vec<_> = (self.warnings.iter().enumerate())
            .map(|(ix, text)| {
                div()
                    .id(("oauth2-token-warning", ix))
                    .test_support()
                    .aria_label(text.clone())
                    .text_size(style::TEXT_SMALL)
                    .text_color(warning)
                    .child(text.clone())
            })
            .collect();
        let notice = self.memory_only.clone().map(|text| {
            small("oauth2-token-notice", text.clone())
                .aria_label(text)
                .text_color(cx.theme().muted_foreground)
        });
        // The title row sits on the form grid, so "Token" lines up with the field labels; the
        // status, scope and error lines grow below the buttons in the field column.
        v_flex().id("oauth2-token-panel").child(ui::form_row(
            "oauth2-token-row",
            "Token",
            v_flex()
                .gap_2()
                .child(
                    h_flex()
                        .gap(style::SPACE_2)
                        .child(
                            Button::new("oauth2-get-token")
                                .solid_ring(cx)
                                .label("Get token")
                                .track_focus(&self.get_focus)
                                .lock(busy, cx)
                                .on_click(cx.listener(|p, _, _, cx| p.get_token(cx))),
                        )
                        .when(can_refresh, |row| {
                            row.child(
                                Button::new("oauth2-refresh-token")
                                    .solid_ring(cx)
                                    .label("Refresh")
                                    .lock(busy, cx)
                                    .on_click(cx.listener(|p, _, _, cx| p.refresh_token(cx))),
                            )
                        })
                        .child(
                            Button::new("oauth2-clear-token")
                                .solid_ring(cx)
                                .label("Clear")
                                .lock(busy, cx)
                                .on_click(cx.listener(|p, _, _, cx| p.clear(cx))),
                        ),
                )
                .child(small("oauth2-token-status", self.status_text()))
                .children(self.token_text().map(|text| self.token_row(text, cx)))
                .children(
                    self.scope_text()
                        .map(|text| small("oauth2-token-scope", text)),
                )
                .children(error)
                .children(warnings)
                .children(note)
                .children(notice),
        ))
    }
}
