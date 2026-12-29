//! A runner tab: bail, delay, tag filter, data file and start controls over a folder's or a
//! collection's run, a checklist of the plan until a run has rows (and again on demand), then
//! one row per planned request as a table row (method, name, status, time, result) with a
//! failed row's reason, grouped under a header per data row, and a summary counted from the
//! rows. A finished row opens its request's tab showing that row's result.

use crate::hidden_tokens::HiddenTokens as _;
use crate::ui::LockButton as _;
use crate::ui::SolidRing as _;
use crate::ui::wrapped_text_tooltip;
use std::path::PathBuf;
use std::sync::Arc;

use apinata_core::{
    GrpcCallSummary, ItemPath, Outcome, RequestResult, RunError, RunStop, SkipCause, StatusRule,
    Verdict, Warning, grpc_status_name,
};
use gpui_kit::component::IndexPath;
use gpui_kit::component::button::{Button, ButtonVariants};
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::list::ListItem;
use gpui_kit::component::select::{SelectEvent, SelectState};
use gpui_kit::component::{ActiveTheme as _, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::prelude::*;
use gpui_kit::{
    Action, AnyElement, App, Div, Entity, FocusHandle, Focusable, Hsla, PathPromptOptions, Rems,
    ScrollHandle, Subscription, TestSupportExt, Window, div, px, rems,
};

use crate::body_text;
use crate::load_model::{LoadModel, LoadSlot};
use crate::load_view::{self, LoadInputs};
use crate::response_pane::{
    check_counts, describe_error, redacted_assertion_line, shows_no_tests, test_line, tests_total,
};
use crate::runner_export::{ReportFormat, export_results};
use crate::runner_model::{
    PlannedRow, RowState, RunCall, RunCookies, RunRow, RunState, RunTarget, RunnerModel,
};
use crate::sentence_case::sentence_case;
use crate::style;
use crate::ui;
use crate::workspace::Workspace;

/// Opens a request's tab showing one runner row's result; the Shell handles it.
#[derive(Clone, Action)]
#[action(namespace = apinata, no_json)]
pub struct OpenRunResult {
    /// The root of the request's collection.
    pub root: PathBuf,
    /// The request's path in its collection.
    pub path: ItemPath,
    /// The row's result.
    pub result: Arc<RequestResult>,
}

// `RequestResult` is only `Clone`, so two actions are equal when they share one result.
impl PartialEq for OpenRunResult {
    fn eq(&self, other: &Self) -> bool {
        self.root == other.root
            && self.path == other.path
            && Arc::ptr_eq(&self.result, &other.result)
    }
}

impl std::fmt::Debug for OpenRunResult {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("OpenRunResult")
            .field("root", &self.root)
            .field("path", &self.path)
            .finish_non_exhaustive()
    }
}

/// The view of one runner tab.
pub struct RunnerView {
    model: Entity<RunnerModel>,
    selected: Option<usize>,
    options: Option<OptionInputs>,
    table_scroll: ScrollHandle,
    options_scroll: ScrollHandle,
    // Whether a past run's results step aside for the request checklist; a new run ends it.
    choosing: bool,
    // The tab's Tab stop: the first thing focus lands on, ahead of the controls.
    focus: FocusHandle,
    // The collection environment and global a run would use, as the tab last showed them.
    environments: (Option<String>, Option<String>),
    // A scope tab's load test, and whether the tab shows it instead of the run.
    load: Option<Entity<LoadModel>>,
    load_inputs: Option<LoadInputs>,
    load_mode: bool,
    _observer: Subscription,
    _workspace_observer: Subscription,
    _load_observers: Vec<Subscription>,
}

// The delay and tag inputs, made on first render since they need a window.
struct OptionInputs {
    delay: Entity<InputState>,
    iterations: Entity<InputState>,
    tags: Entity<InputState>,
    exclude_tags: Entity<InputState>,
    retries: Entity<InputState>,
    retry_delay: Entity<InputState>,
    parallel: Entity<InputState>,
    fail_select: Entity<ui::IdSelect>,
    _select_sub: Subscription,
    cookie_select: Entity<ui::IdSelect>,
    _cookie_sub: Subscription,
    _subs: [Subscription; 7],
}

impl RunnerView {
    /// A runner of `target`, a folder or `ItemPath::root()`, in the collection at `root`.
    pub fn new(
        workspace: Entity<Workspace>,
        root: PathBuf,
        target: ItemPath,
        cx: &mut Context<Self>,
    ) -> Self {
        let load = cx.new(|_| LoadModel::new(workspace.clone(), root.clone(), target.clone()));
        let model = cx.new(|_| RunnerModel::new(workspace, root, target));
        model.update(cx, |m, cx| m.restore_options(cx));
        let mut view = Self::with_model(model, cx);
        // Start's lock reads the app's one load slot, which a tab in any window may take or free.
        view._load_observers = vec![
            cx.observe(&load, |_, _, cx| cx.notify()),
            cx.observe_global::<LoadSlot>(|_, cx| cx.notify()),
        ];
        view.load = Some(load);
        view
    }

    /// A runner of a selection of items in the collection at `root`.
    pub fn for_items(
        workspace: Entity<Workspace>,
        root: PathBuf,
        items: Vec<ItemPath>,
        cx: &mut Context<Self>,
    ) -> Self {
        let model = cx.new(|_| RunnerModel::for_items(workspace, root, items));
        Self::with_model(model, cx)
    }

    fn with_model(model: Entity<RunnerModel>, cx: &mut Context<Self>) -> Self {
        model.update(cx, |m, cx| m.refresh_preview(cx));
        let observer = cx.observe(&model, |this, _, cx| this.sync(cx));
        // The title bar owns the environment choice, so the tab redraws only when it changes.
        let workspace = model.read(cx).workspace().clone();
        let workspace_observer = cx.observe(&workspace, |this: &mut Self, _, cx| {
            let now = Self::environments_of(&this.model, cx);
            if now != this.environments {
                this.environments = now;
                cx.notify();
            }
        });
        let environments = Self::environments_of(&model, cx);
        RunnerView {
            model,
            selected: None,
            options: None,
            table_scroll: ScrollHandle::new(),
            options_scroll: ScrollHandle::new(),
            choosing: false,
            focus: cx.focus_handle().tab_stop(true),
            environments,
            load: None,
            load_inputs: None,
            load_mode: false,
            _observer: observer,
            _workspace_observer: workspace_observer,
            _load_observers: Vec::new(),
        }
    }

    fn environments_of(model: &Entity<RunnerModel>, cx: &App) -> (Option<String>, Option<String>) {
        let m = model.read(cx);
        (m.selected_environment(cx), m.effective_global(cx))
    }

    /// The run this tab shows.
    pub fn model(&self) -> &Entity<RunnerModel> {
        &self.model
    }

    /// The tab's load test; only a folder or collection runner has one.
    pub fn load_model(&self) -> Option<&Entity<LoadModel>> {
        self.load.as_ref()
    }

    /// The last clicked row, by run position.
    pub fn selected(&self) -> Option<usize> {
        self.selected
    }

    /// The delay, tags and exclude tags inputs' placeholders, once the tab has rendered.
    pub fn option_placeholders(&self, cx: &App) -> Vec<String> {
        let Some(o) = &self.options else {
            return Vec::new();
        };
        [&o.delay, &o.tags, &o.exclude_tags, &o.iterations]
            .map(|i| i.read(cx).presentation().placeholder().to_string())
            .to_vec()
    }

    /// The delay and iterations inputs' current text, once the tab has rendered.
    pub fn number_field_texts(&self, cx: &App) -> Option<[String; 2]> {
        let o = self.options.as_ref()?;
        Some([&o.delay, &o.iterations].map(|i| i.read(cx).value().to_string()))
    }

    // Highlights the row; a finished one also opens its request showing this run's result.
    fn select(&mut self, ix: usize, window: &mut Window, cx: &mut Context<Self>) {
        self.selected = Some(ix);
        let model = self.model.read(cx);
        if let Some(RunRow {
            path,
            state: RowState::Done(result),
            ..
        }) = model.rows().get(ix)
        {
            let action = OpenRunResult {
                root: model.root().to_path_buf(),
                path: path.clone(),
                result: Arc::clone(result),
            };
            window.dispatch_action(action.boxed_clone(), cx);
        }
        cx.notify();
    }

    /// The retries and retry delay inputs' current text, once the tab has rendered.
    pub fn retry_field_texts(&self, cx: &App) -> Option<[String; 2]> {
        let o = self.options.as_ref()?;
        Some([&o.retries, &o.retry_delay].map(|i| i.read(cx).value().to_string()))
    }

    // Each edit goes straight to the model; a delay that is not all digits is ignored.
    // The inputs are made just above when missing, so they are always present at the end.
    #[allow(clippy::expect_used)]
    fn options(&mut self, window: &mut Window, cx: &mut Context<Self>) -> &OptionInputs {
        if self.options.is_none() {
            let model = self.model.read(cx);
            // Placeholders show an example value; the labels beside the inputs name them.
            let texts = [
                (model.delay_ms().to_string(), "0"),
                (
                    model
                        .iteration_count()
                        .map(|n| n.to_string())
                        .unwrap_or_default(),
                    "1",
                ),
                (model.tags().to_owned(), "e.g. smoke, auth"),
                (model.exclude_tags().to_owned(), "e.g. slow"),
                (model.retries().to_string(), "2"),
                (model.retry_delay_ms().to_string(), "500"),
                (model.parallel().to_string(), "1"),
            ];
            let [
                delay,
                iterations,
                tags,
                exclude_tags,
                retries,
                retry_delay,
                parallel,
            ] = texts.map(|(text, hint)| {
                crate::hidden_tokens::input(window, cx, |s| s.placeholder(hint).default_value(text))
            });
            let watch = |input: &Entity<InputState>,
                         push: fn(&mut RunnerModel, String, &mut Context<RunnerModel>),
                         digits_only: bool,
                         window: &mut Window,
                         cx: &mut Context<Self>| {
                cx.subscribe_in(
                    input,
                    window,
                    move |this: &mut Self, input, event, window, cx| {
                        if matches!(event, InputEvent::Change) {
                            let text = input.read(cx).value().to_string();
                            // The number fields hold digits only; strip anything else and
                            // let the resulting change event carry the cleaned text.
                            if digits_only && !text.bytes().all(|b| b.is_ascii_digit()) {
                                let clean: String =
                                    text.chars().filter(char::is_ascii_digit).collect();
                                input.update(cx, |s, cx| s.set_value(clean, window, cx));
                                return;
                            }
                            this.model.update(cx, |m, cx| push(m, text, cx));
                        }
                    },
                )
            };
            let subs = [
                watch(
                    &delay,
                    |m, text, cx| {
                        // A cleared field means no delay; any other non-digit text is ignored.
                        if text.is_empty() {
                            m.set_delay_ms(0, cx);
                        } else if text.bytes().all(|b| b.is_ascii_digit())
                            && let Ok(ms) = text.parse()
                        {
                            m.set_delay_ms(ms, cx);
                        }
                    },
                    true,
                    window,
                    cx,
                ),
                watch(
                    &iterations,
                    |m, text, cx| {
                        // A cleared field means no limit; other non-digit text is ignored.
                        if text.is_empty() {
                            m.set_iteration_count(None, cx);
                        } else if text.bytes().all(|b| b.is_ascii_digit())
                            && let Ok(n) = text.parse()
                        {
                            m.set_iteration_count(Some(n), cx);
                        }
                    },
                    true,
                    window,
                    cx,
                ),
                watch(
                    &retries,
                    |m, text, cx| {
                        // A cleared field means no retries; other non-digit text is ignored.
                        if text.is_empty() {
                            m.set_retries(0, cx);
                        } else if text.bytes().all(|b| b.is_ascii_digit())
                            && let Ok(n) = text.parse()
                        {
                            m.set_retries(n, cx);
                        }
                    },
                    true,
                    window,
                    cx,
                ),
                watch(
                    &retry_delay,
                    |m, text, cx| {
                        if text.is_empty() {
                            m.set_retry_delay_ms(0, cx);
                        } else if text.bytes().all(|b| b.is_ascii_digit())
                            && let Ok(ms) = text.parse()
                        {
                            m.set_retry_delay_ms(ms, cx);
                        }
                    },
                    true,
                    window,
                    cx,
                ),
                watch(
                    &parallel,
                    |m, text, cx| {
                        // A cleared field sends in turn; the model holds the value to 1 to 64.
                        if text.is_empty() {
                            m.set_parallel(1, cx);
                        } else if let Ok(n) = text.parse() {
                            m.set_parallel(n, cx);
                        } else if text.bytes().all(|b| b.is_ascii_digit()) {
                            m.set_parallel(usize::MAX, cx);
                        }
                    },
                    true,
                    window,
                    cx,
                ),
                watch(&tags, RunnerModel::set_tags, false, window, cx),
                watch(
                    &exclude_tags,
                    RunnerModel::set_exclude_tags,
                    false,
                    window,
                    cx,
                ),
            ];
            let labels = ui::id_items(
                "run-fail-on-status",
                FAIL_ON_STATUS_CHOICES.iter().map(|(label, _)| *label),
            );
            let current = FAIL_ON_STATUS_CHOICES
                .iter()
                .position(|(_, rule)| *rule == self.model.read(cx).fail_on_status())
                .unwrap_or(0);
            let fail_select =
                cx.new(|cx| SelectState::new(labels, Some(IndexPath::new(current)), window, cx));
            let _select_sub = cx.subscribe_in(
                &fail_select,
                window,
                |this: &mut Self, _, event: &SelectEvent<Vec<ui::IdItem>>, _, cx| {
                    if let SelectEvent::Confirm(Some(label)) = event
                        && let Some((_, rule)) = FAIL_ON_STATUS_CHOICES
                            .iter()
                            .find(|(l, _)| *l == label.as_ref())
                    {
                        this.model
                            .update(cx, |m, cx| m.set_fail_on_status(*rule, cx));
                    }
                },
            );
            let labels = ui::id_items(
                "run-cookies",
                RUN_COOKIE_CHOICES.iter().map(|(label, _)| *label),
            );
            let current = RUN_COOKIE_CHOICES
                .iter()
                .position(|(_, jar)| *jar == self.model.read(cx).run_cookies())
                .unwrap_or(0);
            let cookie_select =
                cx.new(|cx| SelectState::new(labels, Some(IndexPath::new(current)), window, cx));
            let _cookie_sub = cx.subscribe_in(
                &cookie_select,
                window,
                |this: &mut Self, _, event: &SelectEvent<Vec<ui::IdItem>>, _, cx| {
                    if let SelectEvent::Confirm(Some(label)) = event
                        && let Some((_, jar)) = RUN_COOKIE_CHOICES
                            .iter()
                            .find(|(l, _)| *l == label.as_ref())
                    {
                        this.model.update(cx, |m, cx| m.set_run_cookies(*jar, cx));
                    }
                },
            );
            self.options = Some(OptionInputs {
                fail_select,
                _select_sub,
                cookie_select,
                _cookie_sub,
                delay,
                iterations,
                tags,
                exclude_tags,
                retries,
                retry_delay,
                parallel,
                _subs: subs,
            });
        }
        self.options
            .as_ref()
            .expect("the option inputs are made above when missing")
    }

    // Asks for one data file; a cancelled prompt leaves the current one.
    fn pick_data(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let reply = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: false,
            prompt: None,
        });
        cx.spawn_in(window, async move |this, cx| {
            let Some(paths) = crate::file_dialog::picked(reply, "choose a data file", cx).await
            else {
                return;
            };
            let _ = this.update(cx, |this, cx| {
                if let Some(path) = paths.into_iter().next() {
                    this.model
                        .update(cx, |m, cx| m.set_data_file(Some(path), cx));
                }
            });
        })
        .detach();
    }

    // Drops a selection that a new run cleared away, and shows a new run's results.
    fn sync(&mut self, cx: &mut Context<Self>) {
        let rows = self.model.read(cx).rows().len();
        if self.model.read(cx).is_running() {
            self.choosing = false;
        }
        if self.selected.is_some_and(|ix| ix >= rows) {
            self.selected = None;
        }
        cx.notify();
    }
}

/// The Result cell of a row waiting out the pause before a retry.
pub fn retrying_label(attempt: u32, of: u32) -> String {
    format!("Retrying, attempt {attempt} of {of}")
}

/// The Result cell of a finished row: `result_word`, then the send count when it was sent more
/// than once.
pub fn result_label(r: &RequestResult) -> String {
    match r.attempts() {
        0 | 1 => result_word(r).to_owned(),
        n => format!("{} ({n} attempts)", result_word(r)),
    }
}

// `retrying` is the model's (attempt, of) for this row while it waits out a retry pause.
fn state_label(state: &RowState, retrying: Option<(u32, u32)>) -> String {
    match (state, retrying) {
        (RowState::Queued, _) => "Queued".to_owned(),
        (RowState::Running, Some((attempt, of))) => retrying_label(attempt, of),
        (RowState::Running, None) => "Running".to_owned(),
        (RowState::Done(r), _) => result_label(r),
    }
}

/// The Result cell: "No tests" for a passed request with no checks, "Unverified" for one whose
/// checks were all skipped, else the outcome word.
pub fn result_word(r: &RequestResult) -> &'static str {
    if let Some(name) = passed_grpc_status(r) {
        name
    } else if shows_no_tests(r) {
        "No tests"
    } else if all_skipped(r) {
        "Unverified"
    } else {
        outcome_word(r.outcome)
    }
}

/// What skipped a finished row, for the line under "Not sent"; `None` for a row that was not
/// skipped or carries no cause.
pub fn skip_reason(r: &RequestResult) -> Option<&'static str> {
    if r.outcome != Outcome::Skipped {
        return None;
    }
    match r.skipped_by? {
        SkipCause::ScriptSkip => Some("Skipped by a script"),
        SkipCause::FirstFailure => Some("Stopped after the first failure"),
        SkipCause::ScriptStop => Some("Stopped by a script"),
        SkipCause::Cancelled => Some("Cancelled before the end"),
        _ => None,
    }
}

// A passed gRPC call's status name; core runs no checks on gRPC, so the status is the verdict.
fn passed_grpc_status(r: &RequestResult) -> Option<&'static str> {
    let code = r.grpc.as_ref()?.status?;
    (r.outcome == Outcome::Passed).then(|| grpc_status_name(code))
}

/// A row's name as the table and accessible names read it: `METHOD name`, or `MCP name › title`
/// for an MCP call, whose blank title reads as `#<index>`.
pub fn row_label(method: &str, name: &str, call: Option<&RunCall>) -> String {
    ui::display_safe(format!(
        "{} {}",
        method.to_ascii_uppercase(),
        row_name(name, call)
    ))
}

/// The Name cell: the item's name, followed by `› title` (or `› #<index>` for a blank title)
/// on an MCP call's row.
pub fn row_name(name: &str, call: Option<&RunCall>) -> String {
    // Both names come from the item's file; the row only draws them.
    ui::display_safe(match call {
        None => name.to_owned(),
        Some(c) => match c.title.trim() {
            "" => format!("{name} › #{}", c.index),
            title => format!("{name} › {title}"),
        },
    })
}

/// The Status cell: the reply's code, a gRPC call's status name (`no status` without one), or
/// an MCP call's `ok` / `isError` (empty when no result arrived).
pub fn row_status(r: &RequestResult) -> Option<String> {
    if let Some(m) = &r.mcp {
        return m
            .is_error
            .map(|e| if e { "isError" } else { "ok" }.to_owned());
    }
    if let Some(g) = &r.grpc {
        return Some(g.status.map_or("no status", grpc_status_name).to_owned());
    }
    r.response.as_ref().map(|resp| resp.status().to_string())
}

/// The Time cell: the reply's time, or a gRPC or MCP call's duration, as `format_time` writes them.
pub fn row_time(r: &RequestResult) -> Option<String> {
    if let Some(m) = &r.mcp {
        return m.duration.map(body_text::format_time);
    }
    if let Some(g) = &r.grpc {
        return Some(body_text::format_time(g.duration));
    }
    (r.response.as_ref()).map(|resp| body_text::format_time(resp.response_time()))
}

// The Status cell's colour: a gRPC call is OK or not, an MCP call is ok or isError, and a
// reply is coloured by its code class.
fn status_colour(r: &RequestResult, cx: &App) -> Option<Hsla> {
    if let Some(m) = &r.mcp {
        let tone = match m.is_error {
            Some(false) => ui::Tone::Success,
            Some(true) => ui::Tone::Danger,
            None => return None,
        };
        return Some(tone.colour(cx));
    }
    if let Some(g) = &r.grpc {
        let tone = if g.status == Some(0) {
            ui::Tone::Success
        } else {
            ui::Tone::Danger
        };
        return Some(tone.colour(cx));
    }
    (r.response.as_ref()).map(|resp| ui::status_class(resp.status()).color(cx))
}

/// A gRPC row's `N sent, M received` line; `None` for every other row.
pub fn row_counts(r: &RequestResult) -> Option<String> {
    (r.grpc.as_ref()).map(|g| format!("{} sent, {} received", g.sent, g.received))
}

// A passed request that had checks, none of which reached a verdict.
fn all_skipped(r: &RequestResult) -> bool {
    r.outcome == Outcome::Passed && r.is_untested() && !shows_no_tests(r)
}

/// A row's checks line when any check was skipped: the Tests tab's total, word for word.
pub fn row_checks(r: &RequestResult) -> Option<String> {
    (check_counts(r).skipped > 0)
        .then(|| tests_total(r))
        .flatten()
}

/// A row's warning line when a parallel run's cookie change went unseen by the requests sent
/// alongside it, else when a gRPC call's per-message hooks did not run; the opened result
/// lists every warning.
pub fn row_warning(r: &RequestResult) -> Option<String> {
    // The cookie warning wins because it says the run itself may be wrong.
    [
        Warning::ParallelCookiesUnseen,
        Warning::GrpcMessageHooksNotRun,
    ]
    .into_iter()
    .find(|w| r.warnings.contains(w))
    .map(|w| sentence_case(&w.to_string()))
}

/// A gRPC row's hidden-character warnings as displayed. Opening a gRPC row shows the call's
/// log rather than its result, so the row itself lists them.
pub fn row_hidden(r: &RequestResult) -> Vec<String> {
    if r.grpc.is_none() {
        return Vec::new();
    }
    let hidden = (r.warnings.iter()).filter(|w| {
        matches!(
            w,
            Warning::HiddenCharacter(_) | Warning::HiddenCharactersOmitted(_)
        )
    });
    hidden
        .map(|w| ui::display_safe(sentence_case(&w.to_string())))
        .collect()
}

/// Finished rows counted by their Result cell.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Tally {
    /// Passed: with a verdict, with every check skipped (`unverified`) or with no check
    /// (`no_tests`).
    pub passed: usize,
    /// Of `passed`, those whose checks were all skipped.
    pub unverified: usize,
    /// Failed.
    pub failed: usize,
    /// Errored.
    pub errored: usize,
    /// Never sent because the run bailed or was cancelled.
    pub not_sent: usize,
    /// Cancelled.
    pub cancelled: usize,
    /// Of `passed`, those with nothing checked.
    pub no_tests: usize,
    /// Assertions and script tests skipped across the finished rows.
    pub skipped_tests: usize,
    /// What ended the run early, which [`tally`] cannot see in the rows.
    pub stop: Option<RunStop>,
}

/// Counts the finished rows by their Result cell; queued and running rows are left out.
pub fn tally(rows: &[RunRow]) -> Tally {
    let mut t = Tally::default();
    for row in rows {
        let RowState::Done(r) = &row.state else {
            continue;
        };
        t.skipped_tests += check_counts(r).skipped;
        if all_skipped(r) {
            t.unverified += 1;
        }
        if shows_no_tests(r) {
            t.no_tests += 1;
        }
        let slot = match r.outcome {
            Outcome::Passed => &mut t.passed,
            Outcome::Failed => &mut t.failed,
            Outcome::Skipped => &mut t.not_sent,
            Outcome::Cancelled => &mut t.cancelled,
            _ => &mut t.errored,
        };
        *slot += 1;
    }
    t
}

/// "Environment: {name}, Global: {name}", with None for either that is not chosen.
fn environment_line(env: Option<&str>, global: Option<&str>) -> String {
    format!(
        "Environment: {}, Global: {}",
        env.unwrap_or("None"),
        global.unwrap_or("None")
    )
}

/// Why a run ended early, as the summary line words it.
fn stop_reason(stop: RunStop) -> Option<&'static str> {
    match stop {
        RunStop::FirstFailure => Some("stopped after the first failure"),
        RunStop::Cancelled => Some("cancelled before the end"),
        RunStop::Script => Some("stopped by a script"),
        _ => None,
    }
}

/// "{n} request(s): {p} passed ({u} unverified), {f} failed" then non-zero without tests,
/// errored, not sent, cancelled, then why the run stopped early in brackets, then
/// "; {k} check(s) skipped" when any check was skipped. A
/// request with no check is counted apart from `passed`; the unverified ones stay inside it.
pub fn summary_line(t: &Tally) -> String {
    let n = t.passed + t.failed + t.errored + t.not_sent + t.cancelled;
    let noun = if n == 1 { "request" } else { "requests" };
    let unverified = if t.unverified > 0 {
        format!(" ({} unverified)", t.unverified)
    } else {
        String::new()
    };
    let mut line = format!(
        "{n} {noun}: {} passed{unverified}, {} failed",
        t.passed.saturating_sub(t.no_tests),
        t.failed
    );
    let extras = [
        (t.no_tests, "without tests"),
        (t.errored, "errored"),
        (t.not_sent, "not sent"),
        (t.cancelled, "cancelled"),
    ];
    for (count, word) in extras.into_iter().filter(|(count, _)| *count > 0) {
        line.push_str(&format!(", {count} {word}"));
    }
    if let Some(why) = t.stop.and_then(stop_reason) {
        line.push_str(&format!(" ({why})"));
    }
    // Skipped checks are not requests, so they follow apart from the request counts.
    if t.skipped_tests > 0 {
        let noun = if t.skipped_tests == 1 {
            "check"
        } else {
            "checks"
        };
        line.push_str(&format!("; {} {noun} skipped", t.skipped_tests));
    }
    line
}

/// Danger with any failed or errored; Warning with anything unverified or any check skipped;
/// Success with a pass; else Muted.
pub fn summary_tone(t: &Tally) -> ui::Tone {
    if t.failed + t.errored > 0 {
        ui::Tone::Danger
    } else if t.unverified > 0 || t.skipped_tests > 0 {
        ui::Tone::Warning
    } else if t.passed > 0 {
        ui::Tone::Success
    } else {
        ui::Tone::Muted
    }
}

// The colour of a row's Result cell: semantic for a pass or a failure, muted otherwise.
fn row_tone(state: &RowState) -> ui::Tone {
    match state {
        RowState::Done(r) if passed_grpc_status(r).is_some() => ui::Tone::Success,
        RowState::Done(r) if all_skipped(r) => ui::Tone::Warning,
        RowState::Done(r) if shows_no_tests(r) => ui::Tone::Muted,
        RowState::Done(r) if r.outcome == Outcome::Passed => ui::Tone::Success,
        RowState::Done(r) if matches!(r.outcome, Outcome::Failed | Outcome::Errored) => {
            ui::Tone::Danger
        }
        _ => ui::Tone::Muted,
    }
}

fn outcome_word(outcome: Outcome) -> &'static str {
    match outcome {
        Outcome::Passed => "Passed",
        Outcome::Failed => "Failed",
        Outcome::Errored => "Errored",
        Outcome::Skipped => "Not sent",
        Outcome::Cancelled => "Cancelled",
        _ => "Done",
    }
}

// A run error as the response pane names it, redacted as the session log redacts it. The
// sentence quotes the error's own fields, such as a secret host. A server never reached reads
// as the short reach line the gRPC and MCP views use; `failure_detail` keeps the whole chain.
fn error_line(e: &RunError, r: &RequestResult, env: Option<&str>) -> String {
    if let Some(reach) = e.reach_failure() {
        return r.redact(&reach.to_string());
    }
    let view = describe_error(e, &r.redact(&e.to_string()), env);
    match view.sentence {
        Some(sentence) => r.redact(&format!("{}: {sentence}", view.title)),
        None => view.title.to_owned(),
    }
}

/// Why a finished row did not pass: the run error as the response pane names it, else a gRPC
/// call's `NAME: message`, else the first failing assertion, else the first failing test, else
/// an MCP tool's isError, else the outcome word. Script-derived text is redacted as the
/// session log redacts it.
pub fn failure_reason(r: &RequestResult, env: Option<&str>) -> Option<String> {
    if !matches!(
        r.outcome,
        Outcome::Failed | Outcome::Errored | Outcome::Cancelled
    ) {
        return None;
    }
    let detail = r
        .error
        .as_ref()
        .map(|e| error_line(e, r, env))
        .or_else(|| r.grpc.as_ref().and_then(grpc_failure))
        .or_else(|| {
            (r.assertions.iter())
                .find(|o| matches!(o.verdict(), Verdict::Fail { .. }))
                .map(|o| redacted_assertion_line(o, r).1)
        })
        .or_else(|| {
            (r.tests.iter())
                .find(|t| t.script_error || matches!(t.verdict, Verdict::Fail { .. }))
                .map(|t| r.redact(&test_line(t).1))
        })
        .or_else(|| contract_failure(r))
        .or_else(|| r.status_failure.map(|code| format!("Status {code}")))
        .or_else(|| {
            (r.mcp.as_ref().is_some_and(|m| m.is_error == Some(true)))
                .then(|| "The tool returned isError".to_owned())
        })
        .unwrap_or_else(|| outcome_word(r.outcome).to_owned());
    // A cancel in the pause before a retry hides the failure of the attempt before it.
    let earlier = (r.last_attempt_error.as_ref()).map(|e| error_line(e, r, env));
    // An error quotes names, hosts and server text; the line is only drawn.
    Some(ui::display_safe(match earlier {
        Some(earlier) => format!("{detail}; last attempt: {earlier}"),
        None => detail,
    }))
}

/// "Contract: N passed, N failed, N skipped" from core's summary of the run, so the app and
/// the CLI report the same counts; `None` when the run made no contract check.
pub fn contract_summary_line(summary: &apinata_core::Summary) -> Option<String> {
    let (passed, failed, skipped) = (
        summary.contract_passed,
        summary.contract_failed,
        summary.contract_skipped,
    );
    (passed + failed + skipped > 0)
        .then(|| format!("Contract: {passed} passed, {failed} failed, {skipped} skipped"))
}

// The first failed contract check of a failed row; a cancelled or errored row keeps its own
// reason, whatever its checks say.
fn contract_failure(r: &RequestResult) -> Option<String> {
    if r.outcome != Outcome::Failed {
        return None;
    }
    let check = (r.contract.as_ref()?.checks.iter())
        .find(|c| matches!(c.verdict, apinata_core::contract::ContractVerdict::Fail))?;
    let label = crate::tests_view::contract_label(check.kind).to_lowercase();
    Some(match check.failures.first() {
        Some(f) => format!(
            "Contract {label}: {}",
            crate::tests_view::contract_failure_line(f, r)
        ),
        None => format!("Contract {label}"),
    })
}

/// The whole error chain behind a finished row's short reach line, redacted as the reason is;
/// `None` when the reason already says all there is.
pub fn failure_detail(r: &RequestResult) -> Option<String> {
    let full = |e: &RunError| e.reach_failure().map(|_| r.redact(&e.to_string()));
    let now = r.error.as_ref().and_then(full);
    let earlier = r.last_attempt_error.as_ref().and_then(full);
    let whole = match (now, earlier) {
        (None, None) => None,
        (Some(now), None) => Some(now),
        (None, Some(earlier)) => Some(format!("last attempt: {earlier}")),
        (Some(now), Some(earlier)) => Some(format!("{now}; last attempt: {earlier}")),
    };
    whole.map(ui::display_safe)
}

// A gRPC call's status as the CLI writes it; core already masked and escaped the message.
fn grpc_failure(g: &GrpcCallSummary) -> Option<String> {
    let name = grpc_status_name(g.status?);
    Some(match g.message.as_str() {
        "" => name.to_owned(),
        message => format!("{name}: {message}"),
    })
}

/// "3 requests", "2 of 3 requests" when only some are checked, either followed by " for each
/// of 3 data rows" when a data file drives the run, or "No requests to run".
pub fn plan_count_text(checked: usize, requests: usize, rounds: Option<usize>) -> String {
    let plural = |n: usize, word: &str| format!("{n} {word}{}", if n == 1 { "" } else { "s" });
    if requests == 0 {
        return "No requests to run".to_owned();
    }
    let count = if checked == requests {
        plural(requests, "request")
    } else {
        format!("{checked} of {}", plural(requests, "request"))
    };
    match rounds {
        None => count,
        Some(r) => format!("{count} for each of {}", plural(r, "data row")),
    }
}

/// What a readable data file holds, for under its field: "3 rows: id, name".
pub fn data_summary_text(rows: usize, columns: &[&str]) -> String {
    let count = rows_text(rows);
    if columns.is_empty() {
        return count;
    }
    format!("{count}: {}", columns.join(", "))
}

/// The Iterations placeholder while a data file decides the count: "All 3 rows".
pub fn all_rows_text(rows: usize) -> String {
    if rows == 1 {
        "1 row".to_owned()
    } else {
        format!("All {rows} rows")
    }
}

/// How a typed iteration count caps a data file's rows, for under the Iterations field.
pub fn iterations_hint_text(count: usize, rows: usize) -> String {
    if count < rows {
        format!("Runs the first {count} of {rows} rows")
    } else if rows == 1 {
        "Runs the only row".to_owned()
    } else {
        format!("Runs all {rows} rows")
    }
}

// Column values are cut to this many characters in an iteration header; a row may hold tokens.
const HEADER_VALUE_CHARS: usize = 24;
const HEADER_COLUMNS: usize = 3;

/// An iteration's header, naming its data row's first values when the row is known:
/// "Iteration 2: id=2, name=beta".
pub fn iteration_header(index: usize, row: Option<&[(String, String)]>) -> String {
    let head = format!("Iteration {}", index + 1);
    let Some(row) = row.filter(|r| !r.is_empty()) else {
        return head;
    };
    let pairs: Vec<String> = (row.iter().take(HEADER_COLUMNS))
        .map(|(column, value)| {
            let value = if value.chars().count() > HEADER_VALUE_CHARS {
                let cut: String = value.chars().take(HEADER_VALUE_CHARS - 1).collect();
                format!("{cut}\u{2026}")
            } else {
                value.clone()
            };
            format!("{column}={value}")
        })
        .collect();
    format!("{head}: {}", pairs.join(", "))
}

fn rows_text(rows: usize) -> String {
    format!("{rows} row{}", if rows == 1 { "" } else { "s" })
}

/// The Run button's text: "Run", or with the checked count once it is known.
pub fn run_label(chosen: Option<usize>) -> String {
    match chosen {
        None => "Run".to_owned(),
        Some(1) => "Run 1 request".to_owned(),
        Some(n) => format!("Run {n} requests"),
    }
}

// Each nesting level of the plan preview indents this many rems.
const PLAN_INDENT: f32 = 1.25;

/// One line of the plan preview: a folder heading or a request, at its nesting depth.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PlanEntry {
    /// A folder, by its path in the collection.
    Folder {
        /// The folder's item path.
        path: String,
        /// How many shown folders enclose it.
        depth: usize,
    },
    /// A request, by its index in the preview.
    Request {
        /// The index into the preview rows.
        ix: usize,
        /// How many shown folders enclose it.
        depth: usize,
    },
}

/// The preview rows with a heading before each folder's run, in run order. Run order keeps a
/// folder's requests together, so a heading opens wherever a row's folders differ from the
/// row before. Folders at or above `scope`, the runner's own folder, are not shown.
pub fn plan_entries(rows: &[PlannedRow], scope: &str) -> Vec<PlanEntry> {
    let mut out = Vec::new();
    let mut open: Vec<String> = Vec::new();
    for (ix, row) in rows.iter().enumerate() {
        let path = row.path.as_str();
        let chain: Vec<String> = (path.match_indices('/'))
            .map(|(at, _)| path[..at].to_owned())
            .filter(|f| scope != f && !scope.starts_with(&format!("{f}/")))
            .collect();
        let kept = open.iter().zip(&chain).take_while(|(a, b)| a == b).count();
        for (depth, folder) in chain.iter().enumerate().skip(kept) {
            out.push(PlanEntry::Folder {
                path: folder.clone(),
                depth,
            });
        }
        out.push(PlanEntry::Request {
            ix,
            depth: chain.len(),
        });
        open = chain;
    }
    out
}

// A box's accessible name; the kit's box has no mixed state to report, so the name carries it.
fn partly_named(name: &str, mixed: bool) -> String {
    if mixed {
        format!("{name}, partly checked")
    } else {
        name.to_owned()
    }
}

// The indices of the preview rows under folder `path`.
fn folder_members(rows: &[PlannedRow], path: &str) -> Vec<usize> {
    let prefix = format!("{path}/");
    (rows.iter().enumerate())
        .filter(|(_, row)| row.path.as_str().starts_with(&prefix))
        .map(|(ix, _)| ix)
        .collect()
}

/// The "Fail on status" choices, in the order the select lists them.
pub const FAIL_ON_STATUS_CHOICES: [(&str, Option<StatusRule>); 4] = [
    ("Off", None),
    ("400 and above", Some(StatusRule::Error)),
    ("4xx only", Some(StatusRule::Client)),
    ("5xx only", Some(StatusRule::Server)),
];

/// The "Cookies" choices, in the order the select lists them.
pub const RUN_COOKIE_CHOICES: [(&str, RunCookies); 3] = [
    ("Shared jar", RunCookies::Shared),
    ("Empty jar", RunCookies::Empty),
    ("Copy of the shared jar", RunCookies::Copy),
];

const KEEP_COOKIES_TOOLTIP: &str = "Put the cookies the run set or changed into the shared jar; cookies it deleted stay there. A run on the shared jar always keeps them.";
const KEEP_VARIABLES_TOOLTIP: &str = "Off, the run works on a copy of the variables, and the values it sets are dropped when it ends.";
const TESTS_ONLY_TOOLTIP: &str = "Leave out requests with no enabled assertion and no test() call in their own scripts. Folder and collection tests do not count.";

// A muted caption naming the input beside it.
pub(crate) fn option_label(
    id: &'static str,
    text: &'static str,
    cx: &App,
) -> impl IntoElement + Styled {
    div()
        .id(id)
        .test_support()
        .aria_label(text)
        .text_color(cx.theme().muted_foreground)
        .child(text)
}

const RETRIES_HINT: &str =
    "Extra attempts after a transport error, a timeout, or a 502, 503 or 504. 0 turns retries off.";
const RETRY_DELAY_HINT: &str = "Wait this long between attempts.";
const PARALLEL_HINT: &str = "How many requests of each iteration are sent at once, 1 to 64. \
    Results stay in run order. A run whose requests set variables or steer the run is refused.";
const PARALLEL_DELAY_NOTE: &str = "Not used while Parallel is above 1";
const RETRY_UNSAFE_NOTE: &str =
    "A retried POST or PATCH may repeat a side effect on the server. Off by default.";
const RETRY_UNSAFE_TOOLTIP: &str = "By default only idempotent methods are retried. Turn this on only if the server tolerates duplicates.";

// An option label that explains itself on hover.
fn hinted_label(
    id: &'static str,
    text: &'static str,
    hint: &'static str,
    cx: &App,
) -> impl IntoElement + Styled {
    div()
        .id(id)
        .test_support()
        .aria_label(text)
        .text_color(cx.theme().muted_foreground)
        .child(text)
        .tooltip(ui::tooltip(move |window, cx| {
            gpui_kit::component::tooltip::Tooltip::new(hint).build(window, cx)
        }))
}

// One group of options; a narrow pane wraps it a whole option at a time.
pub(crate) fn option_row() -> Div {
    h_flex()
        .w_full()
        .flex_wrap()
        .gap_x_4()
        .gap_y_2()
        .items_center()
}

// An option as a fixed-width label column and a control column at least as wide as a form
// input, so options in the same column line up from row to row.
pub(crate) fn option_slot(label: Option<impl IntoElement>, control: impl IntoElement) -> Div {
    h_flex()
        .flex_none()
        .gap_2()
        .items_center()
        .child(
            div()
                .flex_none()
                .w(style::RUN_OPTION_LABEL_WIDTH)
                .children(label),
        )
        .child(
            h_flex()
                .flex_none()
                .min_w(style::FORM_INPUT_WIDTH)
                .child(control),
        )
}

// An option slot with an optional note under its control. With a note the label stays
// centred on the control's line, so a row of top-aligned slots keeps its controls level.
fn noted_slot(label: impl IntoElement, control: impl IntoElement, note: Option<AnyElement>) -> Div {
    let Some(note) = note else {
        return option_slot(Some(label), control);
    };
    h_flex()
        .flex_none()
        .gap_2()
        .items_start()
        .child(
            h_flex()
                .flex_none()
                .w(style::RUN_OPTION_LABEL_WIDTH)
                .h(style::INPUT_HEIGHT)
                .items_center()
                .child(label),
        )
        .child(
            v_flex()
                .flex_none()
                .min_w(style::FORM_INPUT_WIDTH)
                .gap_1()
                .child(
                    h_flex()
                        .min_h(style::INPUT_HEIGHT)
                        .items_center()
                        .child(control),
                )
                .child(note),
        )
}

// A cell when the row has a value, else an empty one that keeps the columns aligned.
fn cell_or_gap(cell_el: Option<impl IntoElement>, width: Rems) -> AnyElement {
    match cell_el {
        Some(el) => el.into_any_element(),
        None => cell(width).into_any_element(),
    }
}

// A list that takes only the room the pane has left and scrolls past it, so whatever
// follows it (the summary, the dock) is never painted over.
fn shrink_scroll(
    id: &'static str,
) -> impl ParentElement + IntoElement + StatefulInteractiveElement + Styled + use<> {
    div()
        .id(id)
        .test_support()
        .w_full()
        .flex_initial()
        .min_h_0()
        .overflow_scroll()
}

// A results or plan list of `rows` rows: it shrinks long before the options do, down to a
// floor that a short list stays under, so it is never padded.
fn list_box<E: Styled>(mut el: E, rows: usize) -> E {
    let floor = (style::RUN_ROW_FLOOR.0 * (rows + 1) as f32).min(style::RUN_LIST_FLOOR.0);
    el = el.flex_initial().min_h(gpui_kit::Rems(floor));
    el.style().flex_shrink = Some(style::RUN_LIST_SHRINK);
    el
}

// A fixed-width table cell; the header and every row share these widths so columns align.
fn cell(width: Rems) -> Div {
    div()
        .w(width)
        .flex_none()
        .overflow_hidden()
        .whitespace_nowrap()
}

impl Focusable for RunnerView {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl Render for RunnerView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let mode = self.mode_toggle(cx);
        if self.load_mode
            && let Some(load) = self.load.clone()
        {
            if self.load_inputs.is_none() {
                self.load_inputs = Some(LoadInputs::new(&load, window, cx));
            }
            let panel = (self.load_inputs.as_ref())
                .map(|inputs| load_view::panel(&load, &self.model, inputs, cx));
            return self
                .frame(window)
                .child(self.environment_note(cx))
                .children(mode)
                .children(panel)
                .into_any_element();
        }
        let inputs = self.options(window, cx);
        let (delay, iterations, tags, exclude_tags, retries, retry_delay) = (
            inputs.delay.clone(),
            inputs.iterations.clone(),
            inputs.tags.clone(),
            inputs.exclude_tags.clone(),
            inputs.retries.clone(),
            inputs.retry_delay.clone(),
        );
        let parallel = inputs.parallel.clone();
        let fail_select = inputs.fail_select.clone();
        let cookie_select = inputs.cookie_select.clone();
        // While a data file decides the count, the empty Iterations field says how many rows.
        let rows = self.model.read(cx).data_summary().map(|(rows, _)| rows);
        let hint = rows.map_or_else(|| "1".to_owned(), all_rows_text);
        if iterations.read(cx).presentation().placeholder() != hint.as_str() {
            iterations.update(cx, |s, cx| s.set_placeholder(hint, window, cx));
        }
        let model = self.model.read(cx);
        let data_name = model.data_file().map(|path| {
            let name = (path.file_name().unwrap_or(path.as_os_str()))
                .to_string_lossy()
                .into_owned();
            if model.data_file_missing() {
                format!("{name} (missing)")
            } else {
                name
            }
        });
        let m4 = self.model.clone();
        // Every field takes the one control width, so each column reads as one edge.
        let field = |state: &Entity<InputState>, id: &'static str| {
            ui::padded_input(
                Input::new(state)
                    .hidden_tokens()
                    .unmarked_badge(id, state, cx)
                    .id(id)
                    .w(style::FORM_INPUT_WIDTH)
                    .bg(ui::field_fill(false, cx)),
                state,
            )
        };
        let running = model.is_running();
        let (m1, m2, m3) = (self.model.clone(), self.model.clone(), self.model.clone());
        let m5 = self.model.clone();
        let (m6, m7) = (self.model.clone(), self.model.clone());
        let m8 = self.model.clone();
        // Options sit in columns of a fixed label and control width, a row per group: what
        // runs, how often, and what counts as a failure. A narrow pane wraps whole
        // options, so the columns still line up. A pane too short for them and the list's
        // floor caps them, and they scroll under a visible bar.
        let bail = ui::checkbox("run-bail", model.bail())
            .label("Stop after the first failure")
            .on_click(move |on: &bool, _, cx| m1.update(cx, |m, cx| m.set_bail(*on, cx)));
        let tests_only = ui::checkbox("run-tests-only", model.tests_only())
            .label("Only requests with tests")
            .tooltip(TESTS_ONLY_TOOLTIP)
            .on_click(move |on: &bool, _, cx| m8.update(cx, |m, cx| m.set_tests_only(*on, cx)));
        // Keeping cookies only means something for a run on its own jar.
        let keep_cookies = ui::checkbox("run-keep-cookies", model.keep_cookies())
            .label("Keep cookies after the run")
            .disabled(model.run_cookies() == RunCookies::Shared)
            .tooltip(KEEP_COOKIES_TOOLTIP)
            .on_click(move |on: &bool, _, cx| m6.update(cx, |m, cx| m.set_keep_cookies(*on, cx)));
        let keep_variables = ui::checkbox("run-keep-variables", model.keep_variables())
            .label("Keep variable values set by the run")
            .tooltip(KEEP_VARIABLES_TOOLTIP)
            .on_click(move |on: &bool, _, cx| m7.update(cx, |m, cx| m.set_keep_variables(*on, cx)));
        let data_error = model.data_error().map(sentence_case);
        let danger = cx.theme().danger;
        let data = h_flex()
            .min_w_0()
            .gap_2()
            .items_center()
            .child(
                div()
                    .relative()
                    .child(
                        Button::new("run-data-file")
                            .solid_ring(cx)
                            .label("Choose file…")
                            .on_click(
                                cx.listener(|this, _, window, cx| this.pick_data(window, cx)),
                            ),
                    )
                    .when(data_error.is_some(), |d| {
                        d.child(ui::danger_ring("run-data-ring".into(), danger))
                    }),
            )
            .children(data_name.map(|name| {
                // A long file name is cut short so Clear stays inside the pane.
                h_flex()
                    .min_w_0()
                    .gap_1()
                    .items_center()
                    .child(
                        div()
                            .id("run-data-name")
                            .test_support()
                            .aria_label(name.clone())
                            .min_w_0()
                            .max_w(style::FORM_INPUT_WIDTH)
                            .truncate()
                            .text_size(style::TEXT_CONTROL)
                            .child(name),
                    )
                    .child(
                        Button::new("run-data-clear")
                            .solid_ring(cx)
                            .label("Clear")
                            .on_click(move |_, _, cx| {
                                m4.update(cx, |m, cx| m.set_data_file(None, cx))
                            }),
                    )
            }));
        // The checkbox sits on the fields' line, and its warning wraps under it.
        let retry_unsafe = v_flex()
            .min_w_0()
            .max_w(style::RUN_RETRY_UNSAFE_WIDTH)
            .gap_1()
            .child(
                h_flex().min_h(style::INPUT_HEIGHT).items_center().child(
                    ui::checkbox("run-retry-unsafe", model.retry_unsafe())
                        .label("Also retry POST and PATCH")
                        .tooltip(RETRY_UNSAFE_TOOLTIP)
                        .on_click(move |on: &bool, _, cx| {
                            m5.update(cx, |m, cx| m.set_retry_unsafe(*on, cx))
                        }),
                ),
            )
            .child(
                div()
                    .id("run-retry-unsafe-note")
                    .test_support()
                    .min_w_0()
                    .whitespace_normal()
                    .aria_label(RETRY_UNSAFE_NOTE)
                    .text_size(style::TEXT_SMALL)
                    .text_color(cx.theme().muted_foreground)
                    .child(RETRY_UNSAFE_NOTE),
            );
        // The file's rows or its error sit under the Data file field, and a typed count's
        // effect on those rows under Iterations. A missing file already says so in its name.
        let note = |id: &'static str, text: String, color| {
            div()
                .id(id)
                .test_support()
                .aria_label(text.clone())
                .max_w(style::FORM_INPUT_WIDTH)
                .whitespace_normal()
                .text_size(style::TEXT_SMALL)
                .text_color(color)
                .child(text)
                .into_any_element()
        };
        let muted = cx.theme().muted_foreground;
        let data_note = match (model.data_summary(), data_error) {
            (Some((rows, columns)), _) => Some(note(
                "run-data-summary",
                data_summary_text(rows, &columns),
                muted,
            )),
            (None, Some(why)) if !model.data_file_missing() => {
                Some(note("run-data-error", why, danger))
            }
            _ => None,
        };
        let iterations_note = (model.iteration_count())
            .zip(model.data_summary().map(|(rows, _)| rows))
            .map(|(count, rows)| {
                note(
                    "run-iterations-hint",
                    iterations_hint_text(count, rows),
                    muted,
                )
            });
        // A parallel run sends without pauses, so the delay is locked and says why.
        let parallel_run = model.parallel() > 1;
        let delay_note =
            parallel_run.then(|| note("run-delay-note", PARALLEL_DELAY_NOTE.to_owned(), muted));
        let noted = data_note.is_some() || iterations_note.is_some() || delay_note.is_some();
        let options = v_flex()
            .id("run-options")
            .test_support()
            .w_full()
            .flex_initial()
            .min_h_0()
            .pr(style::SCROLLBAR_GUTTER)
            .overflow_y_scroll()
            .track_scroll(&self.options_scroll)
            .gap_2()
            .child(
                option_row()
                    .child(option_slot(
                        Some(option_label("run-tags-label", "Tags", cx)),
                        field(&tags, "run-tags"),
                    ))
                    .child(option_slot(
                        Some(option_label("run-exclude-tags-label", "Exclude tags", cx)),
                        field(&exclude_tags, "run-exclude-tags"),
                    )),
            )
            .child(
                h_flex()
                    .w_full()
                    .gap_2()
                    .child(div().flex_none().w(style::RUN_OPTION_LABEL_WIDTH))
                    .child(tests_only),
            )
            .child(
                option_row()
                    .when(noted, |row| row.items_start())
                    .child(noted_slot(
                        option_label("run-iterations-label", "Iterations", cx),
                        field(&iterations, "run-iterations"),
                        iterations_note,
                    ))
                    .child(noted_slot(
                        option_label("run-delay-label", "Delay (ms)", cx),
                        ui::padded_input(
                            Input::new(&delay)
                                .hidden_tokens()
                                .unmarked_badge("run-delay", &delay, cx)
                                .id("run-delay")
                                .w(style::FORM_INPUT_WIDTH)
                                .disabled(parallel_run)
                                .bg(ui::field_fill(parallel_run, cx)),
                            &delay,
                        ),
                        delay_note,
                    ))
                    // Last in its row: a chosen file's name widens it.
                    .child(noted_slot(
                        option_label("run-data-label", "Data file", cx),
                        data,
                        data_note,
                    )),
            )
            .child(option_row().child(option_slot(
                Some(hinted_label(
                    "run-parallel-label",
                    "Parallel",
                    PARALLEL_HINT,
                    cx,
                )),
                field(&parallel, "run-parallel"),
            )))
            .child(
                option_row().child(option_slot(
                    Some(option_label(
                        "run-fail-on-status-label",
                        "Fail on status",
                        cx,
                    )),
                    ui::select_field(&fail_select)
                        .id("run-fail-on-status")
                        .w(style::FORM_INPUT_WIDTH),
                )),
            )
            // The checkbox carries its own text, so it gets a row under the control column.
            .child(
                h_flex()
                    .w_full()
                    .gap_2()
                    .child(div().flex_none().w(style::RUN_OPTION_LABEL_WIDTH))
                    .child(bail),
            )
            // What the run starts from and what it leaves behind: cookies, then variables.
            .child(
                option_row()
                    .child(option_slot(
                        Some(option_label("run-cookies-label", "Cookies", cx)),
                        ui::select_field(&cookie_select)
                            .id("run-cookies")
                            .w(style::FORM_INPUT_WIDTH),
                    ))
                    .child(option_slot(
                        None::<Div>,
                        h_flex()
                            .min_h(style::INPUT_HEIGHT)
                            .items_center()
                            .child(keep_cookies),
                    )),
            )
            .child(
                h_flex()
                    .w_full()
                    .gap_2()
                    .child(div().flex_none().w(style::RUN_OPTION_LABEL_WIDTH))
                    .child(keep_variables),
            )
            // The retry options read as one group: how many, how far apart, and for which methods.
            .child(
                option_row()
                    .items_start()
                    .child(option_slot(
                        Some(hinted_label(
                            "run-retries-label",
                            "Retries",
                            RETRIES_HINT,
                            cx,
                        )),
                        field(&retries, "run-retries"),
                    ))
                    .child(option_slot(
                        Some(hinted_label(
                            "run-retry-delay-label",
                            "Retry delay (ms)",
                            RETRY_DELAY_HINT,
                            cx,
                        )),
                        field(&retry_delay, "run-retry-delay"),
                    ))
                    .child(option_slot(None::<Div>, retry_unsafe)),
            );
        // The export buttons appear once a run exists and work once it has finished.
        let finished = matches!(model.state(), RunState::Finished(_));
        let exports = (running || finished).then(|| {
            let button = |id: &'static str, format: ReportFormat| {
                let m = self.model.clone();
                Button::new(id)
                    .solid_ring(cx)
                    .label(format.label())
                    .lock(!finished, cx)
                    .on_click(move |_, window, cx| export_results(&m, format, window, cx))
            };
            h_flex()
                .gap_1()
                .items_center()
                .child(option_label("run-export-label", "Export", cx))
                .child(button("run-export-junit", ReportFormat::Junit))
                .child(button("run-export-json", ReportFormat::Json))
                .child(button("run-export-html", ReportFormat::Html))
        });
        // Shown only for a finished run that has failures to run again.
        let rerunnable = finished && !model.failed_items().is_empty();
        let m4 = self.model.clone();
        // The checked count, once the plan has arrived; a plan with no requests at all keeps
        // Run open so its load errors can still be reported.
        let chosen = (model.preview_loaded() && !model.preview().is_empty())
            .then(|| model.checked_count(cx));
        // Once a run has results, one button swaps them for the checklist and back; the
        // results are kept until the next run replaces them.
        let has_results = !model.rows().is_empty()
            || matches!(model.state(), RunState::Running | RunState::Finished(_));
        let choosing = self.choosing && has_results && !running;
        let toggle = (has_results && !running).then(|| {
            let text = if choosing {
                "Show results"
            } else {
                "Change selection"
            };
            // One id for both labels, so focus stays on the button after a press.
            Button::new("run-selection-toggle")
                .solid_ring(cx)
                .label(text)
                .on_click(cx.listener(|this, _, _, cx| {
                    this.choosing = !this.choosing;
                    cx.notify();
                }))
        });
        // The action row never scrolls, so Run stays in view however short the pane.
        let actions = h_flex()
            .id("run-actions")
            .test_support()
            .w_full()
            .flex_none()
            .justify_end()
            .gap_2()
            .children(toggle)
            .child(div().flex_1())
            .children(exports)
            .when(running, |d| {
                d.child(
                    Button::new("run-cancel")
                        .solid_ring(cx)
                        .label("Cancel")
                        .on_click(move |_, _, cx| m3.update(cx, |m, cx| m.cancel(cx))),
                )
            })
            .when(rerunnable, |d| {
                d.child(
                    Button::new("run-rerun-failed")
                        .solid_ring(cx)
                        .label("Re-run failed")
                        // It takes Cancel's place when a planning re-run is cancelled, so the
                        // second click of a double click there must not run again.
                        .on_click(move |event, _, cx| {
                            if event.click_count() < 2 {
                                m4.update(cx, |m, cx| m.rerun_failed(cx));
                            }
                        }),
                )
            })
            .child(
                Button::new("run-start")
                    .solid_ring(cx)
                    .primary()
                    .min_w(style::SEND_SLOT_WIDTH)
                    .label(run_label(chosen))
                    .lock_filled(running || chosen == Some(0), cx)
                    .on_click(move |_, _, cx| {
                        m2.update(cx, |m, cx| m.start(cx));
                    }),
            );
        let environment = self.environment_note(cx);
        let options_box = v_flex()
            .id("run-options-box")
            .test_support()
            .relative()
            .w_full()
            .flex_initial()
            .min_h(style::INPUT_HEIGHT)
            .child(options)
            .children(ui::scroll_bar_y(
                "run-options-scrollbar",
                &self.options_scroll,
            ));
        let waiting = model.is_waiting().then(|| {
            option_label("run-waiting", "Waiting for your answer", cx).text_size(style::TEXT_SMALL)
        });
        // Until a run produces rows, or while the user changes the selection, the tab lists
        // what Run would send.
        let previewing = !has_results || choosing;
        let plan = previewing.then(|| {
            let preview = model.preview();
            let count = plan_count_text(
                chosen.unwrap_or(preview.len()),
                preview.len(),
                model.preview_rounds(),
            );
            let checked: Vec<bool> = (preview.iter())
                .map(|row| model.is_checked(&row.path, cx))
                .collect();
            let scope = match model.target() {
                RunTarget::Scope(item) => item.as_str().to_owned(),
                RunTarget::Items(_) => String::new(),
            };
            let entries = plan_entries(preview, &scope);
            let folder_names = model.folder_names(cx);
            let muted = cx.theme().muted_foreground;
            let rows = entries.iter().enumerate().map(|(k, entry)| match entry {
                PlanEntry::Folder { path, depth } => {
                    let members = folder_members(preview, path);
                    let on = members.iter().filter(|&&ix| checked[ix]).count();
                    let items: Vec<ItemPath> =
                        members.iter().map(|&ix| preview[ix].path.clone()).collect();
                    let name = (folder_names.get(path).cloned())
                        .unwrap_or_else(|| path.rsplit('/').next().unwrap_or(path).to_owned());
                    let mixed = on > 0 && on < members.len();
                    let a11y = partly_named(&name, mixed);
                    let m = self.model.clone();
                    h_flex()
                        .id(("run-plan-folder", k))
                        .test_support()
                        .aria_label(name.clone())
                        .pl(rems(0.75 + PLAN_INDENT * *depth as f32))
                        .gap_2()
                        .child(
                            ui::checkbox(("run-plan-folder-check", k), on == members.len())
                                .mixed(mixed)
                                .accessible_name(a11y)
                                .on_click(move |on: &bool, _, cx| {
                                    m.update(cx, |m, cx| m.set_checked(&items, *on, cx))
                                }),
                        )
                        .child(name)
                        .into_any_element()
                }
                PlanEntry::Request { ix, depth } => {
                    let (ix, row) = (*ix, &preview[*ix]);
                    let text = row_label(&row.method, &row.name, row.call.as_ref());
                    let (m, item) = (self.model.clone(), [row.path.clone()]);
                    ListItem::new(("run-plan-item", ix))
                        .pl(rems(0.75 + PLAN_INDENT * *depth as f32))
                        .child(
                            h_flex()
                                .id(("run-plan-row", ix))
                                .test_support()
                                .aria_label(text.clone())
                                .gap_2()
                                .child(
                                    ui::checkbox(("run-plan-check", ix), checked[ix])
                                        .accessible_name(text)
                                        .on_click(move |on: &bool, _, cx| {
                                            m.update(cx, |m, cx| m.set_checked(&item, *on, cx))
                                        }),
                                )
                                .child(ui::method_tag(&row.method))
                                // An unticked request's name dims, so the rows that will run
                                // stand out; the id says which for tests.
                                .child(
                                    div()
                                        .id((
                                            if checked[ix] {
                                                "run-plan-name"
                                            } else {
                                                "run-plan-name-off"
                                            },
                                            ix,
                                        ))
                                        .test_support()
                                        .when(!checked[ix], |d| d.text_color(muted))
                                        .child(row_name(&row.name, row.call.as_ref())),
                                ),
                        )
                        .into_any_element()
                }
            });
            let on = checked.iter().filter(|c| **c).count();
            let all: Vec<ItemPath> = preview.iter().map(|row| row.path.clone()).collect();
            let m = self.model.clone();
            let select_all = (!preview.is_empty()).then(|| {
                let mixed = on > 0 && on < preview.len();
                ui::checkbox("run-select-all", on == preview.len())
                    .mixed(mixed)
                    .label("Select all")
                    .accessible_name(partly_named("Select all", mixed))
                    .on_click(move |on: &bool, _, cx| {
                        m.update(cx, |m, cx| m.set_checked(&all, *on, cx))
                    })
            });
            list_box(shrink_scroll("run-plan"), entries.len()).child(
                v_flex()
                    .gap_1()
                    .child(
                        h_flex().gap_4().items_center().children(select_all).child(
                            div()
                                .id("run-plan-count")
                                .test_support()
                                .aria_label(count.clone())
                                .text_size(style::TEXT_SMALL)
                                .text_color(cx.theme().muted_foreground)
                                .child(count),
                        ),
                    )
                    .children(rows),
            )
        });
        // Skips read as muted notes, as the sidebar marks those requests; a file that did not
        // load is a warning.
        let skipped = model.skipped().iter().enumerate().map(|(k, note)| {
            div()
                .id(("run-skipped", k))
                .test_support()
                .aria_label(note.clone())
                .text_size(style::TEXT_SMALL)
                .text_color(cx.theme().muted_foreground)
                .child(note.clone())
        });
        let errors = model.load_errors().iter().enumerate().map(|(k, e)| {
            div()
                .id(("run-load-error", k))
                .test_support()
                .aria_label(e.clone())
                .text_color(ui::Tone::Warning.colour(cx))
                .child(e.clone())
        });
        // A description that could not be loaded leaves the run unchecked; it is said once.
        let contract_note = model.contract_note().map(|note| {
            div()
                .id("run-contract-note")
                .test_support()
                .aria_label(note.to_owned())
                .text_color(ui::Tone::Warning.colour(cx))
                .child(note.to_owned())
        });
        let notice = (!model.unsaved().is_empty()).then(|| {
            let text = format!(
                "Unsaved edits are not part of this run: {}",
                model.unsaved().join(", ")
            );
            div()
                .id("runner-unsaved-notice")
                .test_support()
                .aria_label(text.clone())
                .text_size(style::TEXT_SMALL)
                .text_color(cx.theme().muted_foreground)
                .child(text)
        });
        let stale = (model.results_stale() && !model.is_running()).then(|| {
            option_label(
                "run-stale",
                "Results from the last run. Run again to apply the changed options.",
                cx,
            )
            .text_size(style::TEXT_SMALL)
        });
        let has_errors = !model.load_errors().is_empty()
            || !model.skipped().is_empty()
            || model.contract_note().is_some();
        let row_count = model.rows().len();
        let view = cx.entity();
        let muted = cx.theme().muted_foreground;
        let col = style::SHORT_FORM_LABEL_WIDTH;
        // The header pads like a list item so its columns sit over the rows'.
        let header = (!model.rows().is_empty() && !previewing).then(|| {
            h_flex()
                .id("run-table-header")
                .test_support()
                .px_3()
                .gap_2()
                .text_size(style::TEXT_SMALL)
                .text_color(muted)
                .child(cell(col).child("Method"))
                .child(
                    div()
                        .id("run-table-name")
                        .test_support()
                        .flex_1()
                        .min_w(style::RUN_NAME_MIN_WIDTH)
                        .child("Name"),
                )
                .child(cell(col).child("Status"))
                .child(cell(col).child("Time"))
                .child(cell(style::RUN_RESULT_WIDTH).child("Result"))
        });
        let env = model.selected_environment(cx);
        let mut rows = Vec::new();
        for (ix, row) in model.rows().iter().enumerate() {
            // A header leads the first row of each data row's iteration.
            if let Some(i) = row.iteration
                && (ix == 0 || model.rows()[ix - 1].iteration != row.iteration)
            {
                let text = iteration_header(i, model.iteration_row(i));
                rows.push(
                    div()
                        .id(("run-iteration", i))
                        .test_support()
                        .aria_label(text.clone())
                        .text_size(style::TEXT_SMALL)
                        .text_color(muted)
                        .child(text)
                        .into_any_element(),
                );
            }
            let view = view.clone();
            let name = row_label(&row.method, &row.name, row.call.as_ref());
            // The reason sits on its own line so a long one wraps instead of widening the row.
            let (skip, reason, checks, counts, warning, status, time, colour) = match &row.state {
                RowState::Done(r) => (
                    skip_reason(r).map(str::to_owned),
                    failure_reason(r, env.as_deref()),
                    row_checks(r),
                    row_counts(r),
                    row_warning(r),
                    row_status(r),
                    row_time(r),
                    status_colour(r, cx),
                ),
                _ => (None, None, None, None, None, None, None, None),
            };
            // A gRPC row's hidden characters, one line each and read out whole; every detail
            // cell below draws its text line by line.
            let hidden = match &row.state {
                RowState::Done(r) => Some(row_hidden(r).join("\n")).filter(|t| !t.is_empty()),
                _ => None,
            };
            // The whole chain behind a short reach line stays readable on hover.
            let detail = match &row.state {
                RowState::Done(r) => failure_detail(r),
                _ => None,
            };
            let status = status.map(|text| {
                cell(col)
                    .id(("run-status", ix))
                    .test_support()
                    .aria_label(text.clone())
                    .when_some(colour, |d, c| d.text_color(c))
                    .child(text)
            });
            let time = time.map(|text| {
                cell(col)
                    .id(("run-time", ix))
                    .test_support()
                    .aria_label(text.clone())
                    .text_color(muted)
                    .child(text)
            });
            let result = state_label(&row.state, model.retrying(ix));
            let item = ListItem::new(("run-row", ix))
                .selected(self.selected == Some(ix))
                .on_click(move |_, window, cx| view.update(cx, |v, cx| v.select(ix, window, cx)))
                .child(
                    v_flex()
                        .child(
                            h_flex()
                                .gap_2()
                                .child(
                                    cell(col)
                                        .id(("run-method", ix))
                                        .test_support()
                                        .child(ui::method_tag(&row.method)),
                                )
                                .child(
                                    div()
                                        .id(("run-name", ix))
                                        .test_support()
                                        .aria_label(name)
                                        .flex_1()
                                        .min_w(style::RUN_NAME_MIN_WIDTH)
                                        .truncate()
                                        .child(row_name(&row.name, row.call.as_ref())),
                                )
                                // A result folded in by "Re-run failed" says so beside its name.
                                .when(row.rerun, |d| {
                                    d.child(
                                        div()
                                            .id(("run-rerun", ix))
                                            .test_support()
                                            .aria_label("Re-run")
                                            .flex_none()
                                            .text_size(style::TEXT_SMALL)
                                            .text_color(muted)
                                            .child("re-run"),
                                    )
                                })
                                .child(cell_or_gap(status, col))
                                .child(cell_or_gap(time, col))
                                .child(
                                    cell(style::RUN_RESULT_WIDTH)
                                        .id(("run-outcome", ix))
                                        .test_support()
                                        .aria_label(result.clone())
                                        .text_color(row_tone(&row.state).colour(cx))
                                        .child(result),
                                ),
                        )
                        // An empty Method cell indents each detail line under the Name.
                        .children(
                            [
                                ("run-skip", skip),
                                ("run-reason", reason),
                                ("run-checks", checks),
                                ("run-counts", counts),
                                ("run-warning", warning),
                                ("run-hidden", hidden),
                            ]
                            .into_iter()
                            .filter_map(|(id, text)| Some((id, text?)))
                            .map(|(id, text)| {
                                let full = detail.clone().filter(|_| id == "run-reason");
                                h_flex().gap_2().child(cell(col)).child(
                                    div()
                                        .id((id, ix))
                                        .test_support()
                                        .aria_label(text.clone())
                                        .flex_1()
                                        .min_w_0()
                                        .text_size(style::TEXT_SMALL)
                                        .text_color(muted)
                                        .when_some(full, |d, full| {
                                            d.tooltip(wrapped_text_tooltip(
                                                format!("run-reason-tooltip-{ix}"),
                                                full,
                                            ))
                                        })
                                        .children(
                                            (text.split('\n'))
                                                .map(|line| div().child(line.to_owned()))
                                                .collect::<Vec<_>>(),
                                        ),
                                )
                            }),
                        ),
                );
            rows.push(item.into_any_element());
        }
        // Core's contract counts for a finished run, one line under its summary.
        let contract_summary = match model.state() {
            RunState::Finished(summary) => contract_summary_line(summary).map(|line| {
                let tone = if summary.contract_failed > 0 {
                    ui::Tone::Danger.colour(cx)
                } else {
                    cx.theme().muted_foreground
                };
                div()
                    .id("run-contract-summary")
                    .test_support()
                    .aria_label(line.clone())
                    .text_color(tone)
                    .child(line)
            }),
            _ => None,
        };
        let status = match model.state() {
            RunState::Finished(summary) => {
                let t = Tally {
                    stop: summary.stop,
                    ..tally(model.rows())
                };
                Some(("run-summary", summary_line(&t), Some(summary_tone(&t))))
            }
            RunState::Cancelled => Some(("run-summary", "Cancelled".to_owned(), None)),
            RunState::Failed(message) => Some(("run-failed", message.clone(), None)),
            RunState::Idle | RunState::Planning | RunState::Running => None,
        };
        self.frame(window)
            .child(environment)
            .children(mode)
            .child(actions)
            .child(options_box)
            // A line under the options, so the list scrolling up below them stops at an edge.
            .child(
                div()
                    .id("run-list-divider")
                    .test_support()
                    .flex_none()
                    .h(px(1.))
                    .w_full()
                    .bg(cx.theme().border),
            )
            // One-line status keeps its height, so the list always starts below it; load
            // errors can run long, so they alone shrink and scroll.
            .children(waiting.map(|d| d.flex_none()))
            .children(notice.map(|d| d.flex_none()))
            .children(stale.map(|d| d.flex_none()))
            .when(has_errors, |d| {
                d.child(
                    shrink_scroll("run-notes").child(
                        v_flex()
                            .gap_2()
                            .children(skipped)
                            .children(errors)
                            .children(contract_note),
                    ),
                )
            })
            .children(plan)
            .when(!rows.is_empty() && !previewing, |d| {
                // Below its least width the table scrolls sideways in its own area, so the
                // Name column never collapses.
                // A sideways scrollbar under the box says columns are hidden, wherever the visible ones end.
                d.child(
                    list_box(div().relative().w_full(), row_count)
                        .flex()
                        .flex_col()
                        .child(
                            shrink_scroll("run-table")
                                .track_scroll(&self.table_scroll)
                                .child(
                                    v_flex()
                                        .min_w(style::RUN_TABLE_MIN_WIDTH)
                                        .pr(style::SCROLLBAR_GUTTER)
                                        .gap(style::run_row_gap(cx))
                                        .children(header)
                                        .children(rows),
                                ),
                        )
                        .children(ui::scroll_bar_x("run-table-scrollbar", &self.table_scroll))
                        .children(ui::scroll_bar_y(
                            "run-table-scrollbar-y",
                            &self.table_scroll,
                        )),
                )
            })
            .children(status.map(|(id, text, tone)| {
                div()
                    .flex_none()
                    .id(id)
                    .test_support()
                    .aria_label(text.clone())
                    .when_some(tone, |d, tone| d.text_color(tone.colour(cx)))
                    .child(text)
            }))
            .children(contract_summary.map(|d| d.flex_none()))
            .into_any_element()
    }
}

impl RunnerView {
    // The tab's frame, which holds its Tab stop.
    fn frame(&self, window: &Window) -> impl ParentElement + IntoElement + use<> {
        v_flex()
            .id("runner")
            .test_support()
            .track_focus(&self.focus)
            .size_full()
            .p(style::PANE_INSET)
            .pl(style::tab_content_inset(window))
            .pt(style::tab_content_inset(window))
            .gap_2()
    }

    // Runs use the environments the title bar has chosen, so the tab names them read-only.
    fn environment_note(&self, cx: &App) -> impl IntoElement + use<> {
        let (env, global) = &self.environments;
        let text = environment_line(env.as_deref(), global.as_deref());
        div()
            .id("run-environment")
            .test_support()
            .aria_label(text.clone())
            .flex_none()
            .text_size(style::TEXT_SMALL)
            .text_color(cx.theme().muted_foreground)
            .child(text)
    }

    // Run or Load test, on a tab that has a load test; a selection tab has none.
    fn mode_toggle(&self, cx: &mut Context<Self>) -> Option<ui::Segmented> {
        self.load.as_ref()?;
        let view = cx.entity().downgrade();
        Some(
            ui::segmented(
                "run-mode",
                ["Run", "Load test"],
                usize::from(self.load_mode),
                move |ix, _, cx| {
                    let _ = view.update(cx, |v, cx| {
                        v.load_mode = *ix == 1;
                        cx.notify();
                    });
                },
            )
            .ids(["run-mode-run", "run-mode-load"]),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::{
        ItemPath, Outcome, RequestResult, RowState, RunRow, Tally, all_rows_text,
        contract_summary_line, data_summary_text, failure_detail, failure_reason, iteration_header,
        iterations_hint_text, plan_count_text, result_word, row_checks, row_tone, skip_reason,
        summary_line, summary_tone, tally,
    };
    use crate::ui::Tone;
    use apinata_core::{Assertion, AssertionOutcome, RunStop, SkipCause, Verdict};
    use std::sync::Arc;

    fn bare(outcome: Outcome) -> RequestResult {
        let path = ItemPath::new("a.yml").expect("a valid item path");
        RequestResult::from_parts(path, "a", outcome, None, Vec::new())
    }

    #[test]
    fn a_skipped_row_says_what_skipped_it() {
        let with = |cause| {
            let mut r = bare(Outcome::Skipped);
            r.skipped_by = cause;
            r
        };
        assert_eq!(skip_reason(&with(None)), None);
        assert_eq!(
            skip_reason(&with(Some(SkipCause::ScriptSkip))),
            Some("Skipped by a script")
        );
        assert_eq!(
            skip_reason(&with(Some(SkipCause::FirstFailure))),
            Some("Stopped after the first failure")
        );
        assert_eq!(
            skip_reason(&with(Some(SkipCause::ScriptStop))),
            Some("Stopped by a script")
        );
        assert_eq!(
            skip_reason(&with(Some(SkipCause::Cancelled))),
            Some("Cancelled before the end")
        );
        assert_eq!(result_word(&with(Some(SkipCause::ScriptSkip))), "Not sent");
        let mut passed = bare(Outcome::Passed);
        passed.skipped_by = Some(SkipCause::ScriptSkip);
        assert_eq!(skip_reason(&passed), None);
    }

    #[test]
    fn a_row_with_no_detail_still_names_its_outcome() {
        assert_eq!(
            failure_reason(&bare(Outcome::Failed), None).as_deref(),
            Some("Failed")
        );
        assert_eq!(
            failure_reason(&bare(Outcome::Errored), None).as_deref(),
            Some("Errored")
        );
        assert_eq!(
            failure_reason(&bare(Outcome::Cancelled), None).as_deref(),
            Some("Cancelled")
        );
        assert_eq!(failure_reason(&bare(Outcome::Passed), None), None);
    }

    #[test]
    fn a_run_error_reads_as_its_friendly_title_and_sentence() {
        use apinata_core::{ConnectCause, ExecError, ResolveError, RunError};
        let mut r = bare(Outcome::Errored);
        r.error = Some(RunError::Exec(ExecError::connect(
            "http://127.0.0.1:1/",
            "tcp connect error",
            ConnectCause::Refused,
        )));
        assert_eq!(
            failure_reason(&r, None).as_deref(),
            Some("Couldn't reach 127.0.0.1:1: connection refused")
        );
        let full = failure_detail(&r).expect("the whole chain");
        assert!(full.contains("tcp connect error"), "{full}");
        r.error = Some(RunError::Resolve(ResolveError::UndefinedVariable {
            name: "missing".into(),
            hint: None,
        }));
        assert_eq!(
            failure_reason(&r, Some("dev")).as_deref(),
            Some("Undefined variable: missing is not defined in dev.")
        );
        assert_eq!(failure_detail(&r), None);
    }

    #[test]
    fn a_retrying_row_names_its_attempt() {
        assert_eq!(super::retrying_label(2, 3), "Retrying, attempt 2 of 3");
    }

    #[test]
    fn a_cancel_in_the_pause_adds_the_failure_of_the_attempt_before() {
        use apinata_core::{ConnectCause, ExecError, RunError};
        let mut r = bare(Outcome::Cancelled);
        r.error = Some(RunError::Exec(ExecError::Cancelled));
        r.last_attempt_error = Some(RunError::Exec(ExecError::connect(
            "http://127.0.0.1:1/",
            "tcp connect error",
            ConnectCause::Refused,
        )));
        let reason = failure_reason(&r, None).expect("a reason");
        assert!(reason.contains("cancelled; last attempt: "), "{reason}");
        assert!(
            reason.ends_with("last attempt: Couldn't reach 127.0.0.1:1: connection refused"),
            "{reason}"
        );
        r.last_attempt_error = None;
        assert!(!failure_reason(&r, None).unwrap().contains("last attempt"));
    }

    #[test]
    fn a_declined_network_prompt_reads_as_a_cancel_in_the_row() {
        use apinata_core::{ExecError, RunError};
        let mut r = bare(Outcome::Cancelled);
        r.error = Some(RunError::Exec(ExecError::NetworkDeclined));
        let reason = failure_reason(&r, None).expect("a reason");
        assert!(!reason.contains("failed"), "{reason}");
        assert!(
            reason.starts_with("Cancelled") && reason.contains("not confirmed"),
            "{reason}"
        );
    }

    #[test]
    fn the_data_texts_read_naturally_for_one_row() {
        assert_eq!(data_summary_text(1, &["id"]), "1 row: id");
        assert_eq!(all_rows_text(1), "1 row");
        assert_eq!(iterations_hint_text(3, 1), "Runs the only row");
        assert_eq!(iteration_header(0, None), "Iteration 1");
    }

    #[test]
    fn the_plan_count_reads_naturally() {
        assert_eq!(plan_count_text(0, 0, None), "No requests to run");
        assert_eq!(plan_count_text(1, 1, None), "1 request");
        assert_eq!(plan_count_text(3, 3, None), "3 requests");
        assert_eq!(plan_count_text(2, 3, None), "2 of 3 requests");
        assert_eq!(plan_count_text(0, 1, None), "0 of 1 request");
        assert_eq!(
            plan_count_text(2, 2, Some(1)),
            "2 requests for each of 1 data row"
        );
        assert_eq!(
            plan_count_text(1, 1, Some(3)),
            "1 request for each of 3 data rows"
        );
        assert_eq!(
            plan_count_text(1, 2, Some(3)),
            "1 of 2 requests for each of 3 data rows"
        );
    }

    #[test]
    fn the_run_button_names_the_checked_count() {
        use super::run_label;
        assert_eq!(run_label(None), "Run");
        assert_eq!(run_label(Some(0)), "Run 0 requests");
        assert_eq!(run_label(Some(1)), "Run 1 request");
        assert_eq!(run_label(Some(7)), "Run 7 requests");
    }

    #[test]
    fn plan_entries_head_each_folder_once_below_the_scope() {
        use super::{PlanEntry, PlannedRow, plan_entries};
        let rows: Vec<PlannedRow> = ["f/g/x.yml", "f/y.yml", "h/z.yml", "a.yml"]
            .iter()
            .map(|p| PlannedRow {
                path: ItemPath::new(p).expect("a valid item path"),
                name: (*p).to_owned(),
                method: "get".to_owned(),
                call: None,
            })
            .collect();
        let folder = |path: &str, depth| PlanEntry::Folder {
            path: path.to_owned(),
            depth,
        };
        let request = |ix, depth| PlanEntry::Request { ix, depth };
        assert_eq!(
            plan_entries(&rows, ""),
            [
                folder("f", 0),
                folder("f/g", 1),
                request(0, 2),
                request(1, 1),
                folder("h", 0),
                request(2, 1),
                request(3, 0),
            ]
        );
        // A runner of folder f shows no heading for f itself.
        assert_eq!(
            plan_entries(&rows[..2], "f"),
            [folder("f/g", 0), request(0, 1), request(1, 0)]
        );
    }

    fn checked(outcome: Outcome, verdict: Verdict) -> RequestResult {
        let path = ItemPath::new("a.yml").expect("a valid item path");
        let a = AssertionOutcome::new(
            Assertion::new("res.status", "eq", Some("200".into())),
            verdict,
        );
        RequestResult::from_parts(path, "a", outcome, None, vec![a])
    }

    fn row(state: RowState) -> RunRow {
        RunRow {
            path: ItemPath::new("a.yml").expect("a valid item path"),
            name: "a".into(),
            method: "GET".into(),
            state,
            iteration: None,
            rerun: false,
            call: None,
        }
    }

    fn done(r: RequestResult) -> RunRow {
        row(RowState::Done(Arc::new(r)))
    }

    #[test]
    fn an_unchecked_pass_reads_no_tests() {
        assert_eq!(result_word(&bare(Outcome::Passed)), "No tests");
        assert_eq!(
            result_word(&checked(Outcome::Passed, Verdict::Pass)),
            "Passed"
        );
        assert_eq!(
            result_word(&checked(Outcome::Failed, Verdict::fail("500", None))),
            "Failed"
        );
        assert_eq!(result_word(&bare(Outcome::Errored)), "Errored");
        assert_eq!(result_word(&bare(Outcome::Skipped)), "Not sent");
        assert_eq!(result_word(&bare(Outcome::Cancelled)), "Cancelled");
    }

    #[test]
    fn the_summary_counts_rows_not_core_passes() {
        let rows = [
            done(checked(Outcome::Passed, Verdict::Pass)),
            done(bare(Outcome::Passed)),
            done(checked(Outcome::Failed, Verdict::fail("500", None))),
            done(bare(Outcome::Errored)),
            row(RowState::Queued),
        ];
        let t = tally(&rows);
        let want = Tally {
            passed: 2,
            failed: 1,
            errored: 1,
            no_tests: 1,
            ..Tally::default()
        };
        assert_eq!(t, want);
        assert_eq!(
            summary_line(&t),
            "4 requests: 1 passed, 1 failed, 1 without tests, 1 errored"
        );
        assert_eq!(summary_tone(&t), Tone::Danger);
        let green = tally(&[done(checked(Outcome::Passed, Verdict::Pass))]);
        assert_eq!(summary_line(&green), "1 request: 1 passed, 0 failed");
        assert_eq!(summary_tone(&green), Tone::Success);
        let unchecked = tally(&[done(bare(Outcome::Passed))]);
        assert_eq!(
            summary_line(&unchecked),
            "1 request: 0 passed, 0 failed, 1 without tests"
        );
        assert_eq!(summary_tone(&unchecked), Tone::Success);
    }

    fn scripts_off(r: RequestResult) -> RequestResult {
        use apinata_core::{ScriptPhase, TestOutcome};
        let mut r = r;
        r.tests = vec![TestOutcome::new(
            ScriptPhase::Tests,
            "this request's tests",
            Verdict::skipped("scripts are off"),
        )];
        r
    }

    #[test]
    fn skipped_tests_are_stated_as_the_tests_tab_states_them() {
        let r = scripts_off(checked(Outcome::Passed, Verdict::Pass));
        assert_eq!(
            row_checks(&r).as_deref(),
            Some("1 passed, 0 failed, 1 skipped")
        );
        assert_eq!(
            row_checks(&checked(Outcome::Passed, Verdict::Pass)),
            None,
            "nothing skipped, nothing to add"
        );
        let t = tally(&[done(r), done(checked(Outcome::Passed, Verdict::Pass))]);
        assert_eq!(t.skipped_tests, 1);
        assert_eq!(
            summary_line(&t),
            "2 requests: 2 passed, 0 failed; 1 check skipped"
        );
        assert_eq!(summary_tone(&t), Tone::Warning);
        // A request whose every check was skipped is not "No tests".
        let all_skipped = scripts_off(bare(Outcome::Passed));
        assert_eq!(result_word(&all_skipped), "Unverified");
        assert_eq!(
            row_checks(&all_skipped).as_deref(),
            Some("0 passed, 0 failed, 1 skipped")
        );
        let two = tally(&[
            done(all_skipped.clone()),
            done(all_skipped),
            done(bare(Outcome::Passed)),
        ]);
        assert_eq!(
            summary_line(&two),
            "3 requests: 2 passed (2 unverified), 0 failed, 1 without tests; 2 checks skipped"
        );
        assert_eq!(
            (two.passed, two.unverified, two.no_tests, two.not_sent),
            (3, 2, 1, 0)
        );
        assert_eq!(summary_tone(&two), Tone::Warning);
    }

    #[test]
    fn unsent_requests_read_as_not_sent_and_do_not_double_count_unverified() {
        let rows = [
            done(scripts_off(bare(Outcome::Passed))),
            done(bare(Outcome::Skipped)),
            done(bare(Outcome::Cancelled)),
        ];
        let t = tally(&rows);
        assert_eq!(
            summary_line(&t),
            "3 requests: 1 passed (1 unverified), 0 failed, 1 not sent, 1 cancelled; 1 check skipped"
        );
        assert_eq!(row_tone(&rows[0].state), Tone::Warning);
        assert_eq!(summary_tone(&tally(&rows[1..2])), Tone::Muted);
        let failed = tally(&[
            done(bare(Outcome::Failed)),
            done(scripts_off(bare(Outcome::Passed))),
        ]);
        assert_eq!(summary_tone(&failed), Tone::Danger);
    }

    #[test]
    fn a_stopped_run_says_why_after_its_counts() {
        let mut rows = vec![
            done(checked(Outcome::Passed, Verdict::Pass)),
            done(checked(Outcome::Failed, Verdict::Pass)),
        ];
        rows.extend((0..28).map(|_| done(bare(Outcome::Skipped))));
        let t = Tally {
            stop: Some(RunStop::FirstFailure),
            ..tally(&rows)
        };
        assert_eq!(
            summary_line(&t),
            "30 requests: 1 passed, 1 failed, 28 not sent (stopped after the first failure)"
        );
        let script = Tally {
            stop: Some(RunStop::Script),
            ..tally(&rows[..1])
        };
        assert_eq!(
            summary_line(&script),
            "1 request: 1 passed, 0 failed (stopped by a script)"
        );
    }

    const PETS_SPEC: &str = r#"{"openapi":"3.0.3","info":{"title":"p","version":"1"},"paths":{"/pets":{"get":{"responses":{"200":{"description":"ok","content":{"application/json":{"schema":{"type":"object","required":["items"],"properties":{"items":{"type":"array","items":{"type":"object","required":["id"],"properties":{"id":{"type":"integer"}}}}}}}}}}}}}}"#;

    /// A result with `outcome` whose answer `body` to `url`, sent to `sent`, was checked
    /// against `PETS_SPEC`.
    fn contract_checked(outcome: Outcome, url: &str, sent: &str, body: &str) -> RequestResult {
        let dir = tempfile::tempdir().expect("tempdir");
        let root = "opencollection: 1.0.0\ninfo:\n  name: c\n";
        std::fs::write(dir.path().join("opencollection.yml"), root).expect("root");
        let c = apinata_core::Collection::open(dir.path()).expect("opens");
        let contract =
            apinata_core::contract::Contract::parse(&c, PETS_SPEC.as_bytes()).expect("parses");
        let path = ItemPath::new("a.yml").expect("a valid item path");
        let response = apinata_core::Response::new(200)
            .with_header("Content-Type", "application/json")
            .with_text_body(body);
        let report = contract.check(
            &path,
            url,
            sent,
            apinata_core::contract::WrittenPathFit::Exact,
            "GET",
            &response,
        );
        let mut r = RequestResult::from_parts(path, "a", outcome, Some(response), Vec::new());
        r.contract = Some(report);
        r
    }

    const BAD: &str = r#"{"items":[{"id":"x"}]}"#;
    const BAD_LINE: &str = "Contract body: /items/0/id: expected integer, found string (/paths/~1pets/get/responses/200/content/application~1json/schema/properties/items/items/properties/id/type)";
    const SENT_PETS: &str = "http://127.0.0.1:9/pets";

    #[test]
    fn a_failed_row_names_its_first_failed_contract_check() {
        let r = contract_checked(Outcome::Failed, "{{base}}/pets", SENT_PETS, BAD);
        assert_eq!(failure_reason(&r, None).as_deref(), Some(BAD_LINE));
    }

    #[test]
    fn a_cancelled_row_stays_cancelled_whatever_its_checks_say() {
        let r = contract_checked(Outcome::Cancelled, "{{base}}/pets", SENT_PETS, BAD);
        assert_eq!(result_word(&r), "Cancelled");
        assert_eq!(failure_reason(&r, None).as_deref(), Some("Cancelled"));
    }

    #[test]
    fn an_errored_row_keeps_its_own_reason_whatever_its_checks_say() {
        let r = contract_checked(Outcome::Errored, "{{base}}/pets", SENT_PETS, BAD);
        assert_eq!(result_word(&r), "Errored");
        assert_eq!(failure_reason(&r, None).as_deref(), Some("Errored"));
    }

    // Core never fails a check without a failure, but a kept response can rebuild into one.
    #[test]
    fn a_failed_check_with_no_listed_failure_names_only_its_kind() {
        use apinata_core::contract::{
            ContractCheck, ContractCheckKind, ContractReport, ContractVerdict,
        };
        let path = ItemPath::new("a.yml").expect("a valid item path");
        let mut r = RequestResult::from_parts(path, "a", Outcome::Failed, None, Vec::new());
        let check = ContractCheck::new(ContractCheckKind::Status, ContractVerdict::Fail, vec![]);
        r.contract = Some(ContractReport::new(None, None, vec![check]));
        assert_eq!(failure_reason(&r, None).as_deref(), Some("Contract status"));
    }

    #[test]
    fn a_row_with_no_matching_operation_is_unverified_with_a_skipped_check() {
        let owners = "http://127.0.0.1:1/owners";
        let r = contract_checked(Outcome::Passed, owners, owners, "{}");
        assert_eq!(result_word(&r), "Unverified");
        assert_eq!(
            row_checks(&r).as_deref(),
            Some("0 passed, 0 failed, 1 skipped")
        );
        let t = tally(&[done(r)]);
        assert_eq!((t.unverified, t.skipped_tests), (1, 1));
        assert_eq!(summary_tone(&t), Tone::Warning);
    }

    #[test]
    fn the_contract_line_is_cores_summary() {
        let mut summary = apinata_core::Summary::default();
        assert_eq!(contract_summary_line(&summary), None);
        summary.contract_passed = 2;
        summary.contract_failed = 1;
        assert_eq!(
            contract_summary_line(&summary).as_deref(),
            Some("Contract: 2 passed, 1 failed, 0 skipped")
        );
    }
}
