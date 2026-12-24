//! Whether a send or run may execute its collection's scripts: decided once per collection,
//! by asking the user in the shell window before the first send that needs scripts.

use crate::ui::PushToast as _;
use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::time::Duration;

use apinata_core::{
    GrantReview, ItemPath, ModuleGuard, ModuleRecord, RequestFile, ScriptDecision, ScriptFs,
    ScriptOptions, ScriptPhase, ScriptText, ScriptTextKind, ScriptTrust, VarContext,
    accepted_record, grant_review, is_hidden_char, is_variation_selector, plan_script_texts,
    script_texts_for,
};
use gpui_kit::{AnyWindowHandle, App, AsyncApp, Entity, Global};

use crate::app::AppState;
use crate::approvals::Approvals;
use crate::command::Planned;
use crate::confirm::{Ask, Choice, ask_question};
use crate::mcp_launch_dialog::Question;
use crate::script_grant_dialog::{self, GrantScript, GrantView};
use crate::script_prompt::kind_label;
use crate::settings::{RunScripts, SCRIPT_TIMEOUT_SECS};

/// What to do with a plan's scripts.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Gate {
    /// Run them.
    Run,
    /// Run none of them.
    Skip,
    /// Ask the user first.
    Ask,
}

/// Never or Blocked: Skip. Allowed: Run. Undecided: Ask when `needs`, else Run.
pub fn gate(setting: RunScripts, decision: Option<ScriptDecision>, needs: bool) -> Gate {
    if setting == RunScripts::Never {
        return Gate::Skip;
    }
    match decision {
        Some(ScriptDecision::Allowed) => Gate::Run,
        None if needs => Gate::Ask,
        None => Gate::Run,
        // Blocked, or a decision this build does not know, fails closed.
        Some(_) => Gate::Skip,
    }
}

/// For an undecided collection whose every script text is already approved (typed in the app),
/// `on` limited to the approved set so a script that shows up later cannot run; else `None`.
pub fn approved_only(
    hashes: &[String],
    approved: &BTreeSet<String>,
    on: ScriptOptions,
) -> Option<ScriptOptions> {
    let all = !hashes.is_empty() && hashes.iter().all(|h| approved.contains(h));
    all.then(|| on.only_approved(approved.clone()))
}

/// What the gate does for a collection that has a grant.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GrantStep {
    /// Scripts off.
    Skip,
    /// Run with `grants_only(granted, ModuleGuard::new(stored record))`.
    Run,
    /// Undecided, every text approved, review empty: `Run`, limited to the approved set.
    RunApproved,
    /// Allowed, review not empty: the grant dialog.
    Review,
    /// The trust question; `grants` adds the grant part (the review's list and choices).
    Ask {
        /// Whether the question also lists what the review needs accepted.
        grants: bool,
    },
}

/// The grant step for `gate` (`gate(setting, decision, needs)`), given whether every text is
/// approved and whether the grant review is empty.
pub fn grant_step(gate: Gate, all_approved: bool, review_empty: bool) -> GrantStep {
    match gate {
        Gate::Skip => GrantStep::Skip,
        Gate::Run if review_empty => GrantStep::Run,
        Gate::Run => GrantStep::Review,
        Gate::Ask if all_approved && review_empty => GrantStep::RunApproved,
        Gate::Ask => GrantStep::Ask {
            grants: !review_empty,
        },
    }
}

/// The options a run uses, with what to save after it.
pub struct Gated {
    /// The options the run uses.
    pub scripts: ScriptOptions,
    /// What to save once the run ends.
    pub admitted: Admitted,
}

impl Gated {
    fn plain(scripts: ScriptOptions) -> Gated {
        Gated {
            scripts,
            admitted: Admitted::none(),
        }
    }
}

/// The guard of a granted run with the trust file and collection it saves to; empty
/// otherwise.
pub struct Admitted(
    // The trust file, the canonical collection root and the run's guard.
    Option<(PathBuf, PathBuf, ModuleGuard)>,
);

impl Admitted {
    /// Nothing to save.
    pub fn none() -> Admitted {
        Admitted(None)
    }

    /// Merges `guard.admitted()` into the trust file with one `ScriptTrust::update`, under its
    /// lock, off the UI thread. Does nothing without a guard or when nothing was admitted;
    /// a failed write is dropped (the next run admits the entries again).
    pub async fn save(self, cx: &AsyncApp) {
        let Some((path, canon, guard)) = self.0 else {
            return;
        };
        let admitted = guard.admitted();
        if admitted.is_empty() {
            return;
        }
        // Only what this run admitted is merged, so entries recorded meanwhile by another run
        // or an accepted question stay as they are.
        let write = cx.background_executor().spawn(async move {
            ScriptTrust::update(&path, |store| store.record_modules(&canon, &admitted))
        });
        let _ = write.await;
    }
}

// The window the trust question opens in; tests and a backgrounded app have no active window.
struct ShellWindow(AnyWindowHandle);

impl Global for ShellWindow {}

/// Ask the trust question in `window`; `app::start` calls it for the shell window.
pub fn install(window: AnyWindowHandle, cx: &mut App) {
    cx.set_global(ShellWindow(window));
}

/// The window a send's dialogs open in: the shell window, else the active one, else any.
pub(crate) fn dialog_window(cx: &App) -> Option<AnyWindowHandle> {
    cx.try_global::<ShellWindow>()
        .map(|w| w.0)
        .or_else(|| cx.active_window())
        .or_else(|| cx.windows().first().copied())
}

// Choice indices of `trust_question`.
const RUN: usize = 0;
const NEVER: usize = 1;

/// The trust question: what scripts can do, with Don't run (this send only) as both default
/// and cancel.
pub fn trust_question() -> Ask {
    trust_question_for(false)
}

/// The paragraph the trust question's grant part adds under its detail.
pub const GRANT_PARAGRAPH: &str = "This collection lets its scripts load packages and use its \
    files. Run with packages and files gives these scripts that access; Run without packages \
    and files runs them without it.";

/// The trust question's grant part over the script-worded `ask`: the title stays, the detail
/// gains GRANT_PARAGRAPH after a blank line, and the choices become Run with packages and
/// files, Run without packages and files, Never and Don't run, with Don't run the default and
/// cancel.
pub fn grant_question(mut ask: Ask) -> Ask {
    let detail = ask.detail.take();
    let detail = detail.as_deref().unwrap_or_default();
    ask.detail = Some(format!("{detail}\n\n{GRANT_PARAGRAPH}").into());
    let never = ask.choices[NEVER].label.clone();
    let choice = |id, label: &str| Choice {
        id,
        label: label.to_owned().into(),
        danger: false,
    };
    ask.choices = vec![
        choice("script-trust-run", "Run with packages and files"),
        choice(
            "script-trust-run-ungranted",
            "Run without packages and files",
        ),
        Choice {
            id: "script-trust-never",
            label: never,
            danger: false,
        },
        choice("script-trust-skip", "Don't run"),
    ];
    ask.default = 3;
    ask.cancel = 3;
    ask
}

/// The grant dialog's detail for an Allowed collection.
pub const GRANT_REVIEW_DETAIL: &str = "This collection lets its scripts load packages and use \
    its files. These scripts, or modules they load, are new or changed since you last allowed \
    that.";

/// The scratch pad's directory, so a send can tell a scratch draft from a collection's request.
pub struct ScratchDir(pub PathBuf);

impl Global for ScratchDir {}

/// `trust_question`, worded for a scratch draft when `scratch`: it belongs to no collection.
pub fn trust_question_for(scratch: bool) -> Ask {
    let (title, detail, never) = if scratch {
        (
            "Run scripts from this draft?",
            "These scripts run on your computer and can read your variables, including \
             secrets. Run them only if you trust where they came from.",
            "Never for the scratch pad",
        )
    } else {
        (
            "Run scripts from this collection?",
            "These scripts run on your computer and can read this collection's variables, \
             including secrets. Run them only if you trust where this collection came from.",
            "Never for this collection",
        )
    };
    Ask {
        title: title.into(),
        detail: Some(detail.into()),
        // The safe default is the primary, so it sits last, at the footer's right edge.
        choices: vec![
            Choice {
                id: "script-trust-run",
                label: "Run scripts".into(),
                danger: false,
            },
            Choice {
                id: "script-trust-never",
                label: never.into(),
                danger: false,
            },
            Choice {
                id: "script-trust-skip",
                label: "Don't run".into(),
                danger: false,
            },
        ],
        default: 2,
        cancel: 2,
    }
}

/// The trust question for `texts` (each kind with its shown text): when only assertions or
/// variables need JavaScript, it names them, shows what runs and words Run and Never to match;
/// choice ids, default and what each answer stores are those of [`trust_question_for`].
pub fn trust_question_about<'a>(
    scratch: bool,
    texts: impl IntoIterator<Item = (&'a ScriptTextKind, &'a str)>,
) -> Ask {
    trust_question_quoting(scratch, texts, true)
}

/// [`trust_question_about`], whose detail quotes the expressions when `quote`, else refers to
/// the list below it, for a question whose list shows them.
pub fn trust_question_quoting<'a>(
    scratch: bool,
    texts: impl IntoIterator<Item = (&'a ScriptTextKind, &'a str)>,
    quote: bool,
) -> Ask {
    let mut ask = trust_question_for(scratch);
    let (mut assertions, mut variables, mut shown) = (false, false, Vec::new());
    for (kind, text) in texts {
        match kind {
            ScriptTextKind::AssertionLeft | ScriptTextKind::AssertionRight => assertions = true,
            ScriptTextKind::Variable { .. } => variables = true,
            // A script, or a kind this build does not know, keeps the script wording.
            _ => return ask,
        }
        shown.push(text);
    }
    let title = match (assertions, variables, shown.len()) {
        (_, _, 0) => return ask,
        (true, false, 1) => "This assertion runs JavaScript",
        (false, true, 1) => "This variable runs JavaScript",
        (true, false, _) => "These assertions run JavaScript",
        (false, true, _) => "These variables run JavaScript",
        _ => "These assertions and variables run JavaScript",
    };
    let mut list: Vec<String> = shown.iter().take(LISTED).map(|t| clipped(t)).collect();
    if shown.len() > LISTED {
        list.push(format!("{} more", shown.len() - LISTED));
    }
    let (verb, it, below) = if shown.len() == 1 {
        ("runs", "it", "The expression below")
    } else {
        ("run", "them", "The expressions below")
    };
    let subject = if quote {
        list.join(", ")
    } else {
        below.to_owned()
    };
    let (vars, scripts, run, never) = if scratch {
        (
            "your variables",
            "the scratch pad's scripts",
            "Run and trust the scratch pad",
            "Never run the scratch pad's JavaScript",
        )
    } else {
        (
            "this collection's variables",
            "this collection's scripts",
            "Run and trust this collection",
            "Never run this collection's JavaScript",
        )
    };
    // Run stores a decision for every script, so the detail and the Run label say so rather
    // than implying only these expressions are approved. Ids and order stay the script ones.
    ask.choices[RUN].label = run.into();
    ask.choices[NEVER].label = never.into();
    ask.title = title.into();
    ask.detail = Some(
        format!(
            "{subject} {verb} on your computer and can read {vars}, including secrets. Running {it} \
             also lets {scripts} run from now on."
        )
        .into(),
    );
    ask
}

/// The list a plain trust question over `texts` opens with when its detail would not show every
/// expression whole: each text masked as shown, its raw copy behind the reveal. `None` when the
/// question names no expressions, or names each one whole and unmasked.
pub fn trust_view(texts: &[ScriptText]) -> Option<GrantView> {
    let listed = |t: &ScriptText| {
        matches!(
            t.kind,
            ScriptTextKind::AssertionLeft
                | ScriptTextKind::AssertionRight
                | ScriptTextKind::Variable { .. }
        )
    };
    if texts.is_empty() || !texts.iter().all(listed) {
        return None;
    }
    // Whole means the detail quotes the text unchanged, so a collapsed line, a dropped
    // character or a cut counts as hidden just as a mask does.
    let whole =
        |t: &ScriptText| !t.masked && clipped(&t.text) == format!("\u{201c}{}\u{201d}", t.text);
    if texts.len() <= LISTED && texts.iter().all(whole) {
        return None;
    }
    let scripts = texts
        .iter()
        .map(|t| {
            let head = kind_label(&t.kind);
            if t.masked {
                GrantScript::masked(&head, &t.shown, &t.text)
            } else {
                GrantScript::new(&head, &t.text)
            }
        })
        .collect();
    Some(GrantView {
        scripts,
        modules: Vec::new(),
    })
}

// How many expressions the trust question's detail quotes before "N more".
const LISTED: usize = 3;

// An author's expression as the dialog shows it, in quotes on one line: whitespace runs
// become one space and invisible or direction characters are dropped, so it cannot pose as
// dialog text; a long one is cut and says how much was hidden.
fn clipped(text: &str) -> String {
    const MAX: usize = 60;
    let kept: String = text
        .chars()
        .filter(|&c| c.is_whitespace() || !(is_hidden_char(c) || is_format_char(c)))
        .collect();
    let clean = kept.split_whitespace().collect::<Vec<_>>().join(" ");
    let count = clean.chars().count();
    if count <= MAX {
        return format!("\u{201c}{clean}\u{201d}");
    }
    let cut: String = clean.chars().take(MAX - 1).collect();
    format!(
        "\u{201c}{}\u{2026}\u{201d} ({} more characters)",
        cut.trim_end(),
        count - (MAX - 1)
    )
}

// Unicode format characters (Cf) and variation selectors that `is_hidden_char` leaves out.
fn is_format_char(c: char) -> bool {
    is_variation_selector(c)
        || matches!(
            c,
            '\u{0600}'..='\u{0605}'
                | '\u{06dd}'
                | '\u{070f}'
                | '\u{0890}'..='\u{0891}'
                | '\u{08e2}'
                | '\u{180e}'
                | '\u{fff9}'..='\u{fffb}'
                | '\u{110bd}'
                | '\u{110cd}'
                | '\u{13430}'..='\u{1343f}'
                | '\u{1bca0}'..='\u{1bca3}'
                | '\u{1d173}'..='\u{1d17a}'
        )
}

/// What the gate decided before anything is asked.
pub enum Prepared {
    /// Run with these options, asking nothing.
    Ready(Gated),
    /// Ask the trust question first.
    Ask(Box<TrustQuestion>),
}

/// The trust question still to ask; `ask` opens it and records the answer.
pub struct TrustQuestion {
    root: PathBuf,
    path: PathBuf,
    window: AnyWindowHandle,
    hashes: Vec<String>,
    off: ScriptOptions,
    on: ScriptOptions,
    scratch: bool,
    // The texts, whose kinds and shown copies word the question.
    about: Vec<ScriptText>,
    // Set when the collection has a grant: what Run accepts along with the decision.
    grant: Option<GrantPart>,
    asking: Asking,
}

// Which question asks: the trust question, or the grant dialog of an Allowed collection, whose
// Run accepts the grant part alone and whose every other answer runs without grants.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Asking {
    Trust,
    Grant,
}

// What answering a granted collection's trust question accepts, and whether the question
// lists it.
struct GrantPart {
    canon: PathBuf,
    segments: Vec<String>,
    granted: BTreeSet<String>,
    record: ModuleRecord,
    review: GrantReview,
    shown: bool,
}

impl GrantPart {
    // Runs the listed scripts without packages or files while earlier grants stand: only texts
    // granted before keep them, module loads stay held to the stored record, and new modules
    // under those texts are still recorded.
    fn without(&self, on: ScriptOptions, path: &Path) -> Gated {
        let guard = ModuleGuard::new(self.record.clone());
        Gated {
            scripts: on.grants_only(self.granted.clone(), guard.clone()),
            admitted: Admitted(Some((path.to_path_buf(), self.canon.clone(), guard))),
        }
    }
}

// The trust question's answer, by choice id.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Answer {
    Run,
    RunUngranted,
    Never,
    Skip,
}

/// Decides the script options for `planned` without asking. Without `AppState`, a script
/// trust path or a window to ask in, scripts stay off.
pub fn prepare(root: PathBuf, planned: &Planned, cx: &mut AsyncApp) -> Prepared {
    prepare_texts(root, plan_script_texts(&planned.plan, &planned.context), cx)
}

/// The after-call and tests texts of one MCP tab call, each keyed by `item`.
pub fn call_texts(
    item: &ItemPath,
    file: &RequestFile,
    ctx: &VarContext,
) -> Vec<(ItemPath, ScriptText)> {
    script_texts_for(file, ctx, &[ScriptPhase::PostResponse, ScriptPhase::Tests])
        .into_iter()
        .map(|text| (item.clone(), text))
        .collect()
}

/// [`prepare`] over an explicit list of the texts that would run.
pub fn prepare_texts(
    root: PathBuf,
    texts: Vec<(ItemPath, ScriptText)>,
    cx: &mut AsyncApp,
) -> Prepared {
    let Some((setting, secs, path, window, scratch)) = cx.update(|cx| {
        let state = cx.try_global::<AppState>()?;
        let settings = state.settings.read(cx).get();
        let (setting, secs) = (settings.run_scripts, settings.script_timeout_secs);
        let path = state.approvals.read(cx).script_trust()?.to_path_buf();
        let scratch = cx
            .try_global::<ScratchDir>()
            .is_some_and(|d| d.0 == crate::workspace::absolute(&root));
        Some((setting, secs, path, dialog_window(cx), scratch))
    }) else {
        return Prepared::Ready(Gated::plain(ScriptOptions::new()));
    };
    // A store that fails to load still lets the user answer, but only for this send, and
    // grants no packages or file access.
    let store = ScriptTrust::load(&path).ok();
    // Every options value below is cloned from this base, so each scripts-on path carries
    // the collection's grants.
    let on = limited(secs)
        .enabled(true)
        .packages(store.as_ref().is_some_and(|s| s.packages(&root)))
        .files(store.as_ref().map_or(ScriptFs::Off, |s| s.script_fs(&root)));
    // Scripts off carry no grants at all.
    let off = on
        .clone()
        .packages(false)
        .files(ScriptFs::Off)
        .enabled(false);
    let decision = store.as_ref().and_then(|s| s.decision(&root));
    let hashes: Vec<String> = texts.iter().map(|(_, t)| t.hash.clone()).collect();
    let step = gate(setting, decision, !texts.is_empty());
    let has_grant = on.allows_packages() || !matches!(on.script_fs(), ScriptFs::Off);
    let mut grant = None;
    let mut asking = Asking::Trust;
    if let Some(store) = store.as_ref().filter(|_| has_grant) {
        // Packages and files go only to texts a human accepted, and module loads are held to
        // the stored record; any other text runs without them.
        let canon = std::fs::canonicalize(&root).unwrap_or_else(|_| root.clone());
        let segments: Vec<_> = texts
            .iter()
            .filter(|(_, t)| matches!(t.kind, ScriptTextKind::Script { .. }))
            .cloned()
            .collect();
        let review = grant_review(store, &canon, &segments);
        let review_empty = segments.is_empty() || review.is_empty();
        let approved = store.approved(&root);
        let all_approved = !hashes.is_empty() && hashes.iter().all(|h| approved.contains(h));
        let granted = |opts: ScriptOptions| {
            let guard = ModuleGuard::new(store.module_record(&canon));
            Gated {
                scripts: opts.grants_only(store.granted(&canon), guard.clone()),
                admitted: Admitted(Some((path.clone(), canon.clone(), guard))),
            }
        };
        match grant_step(step, all_approved, review_empty) {
            GrantStep::Skip => return Prepared::Ready(Gated::plain(off)),
            GrantStep::Run => return Prepared::Ready(granted(on)),
            GrantStep::RunApproved => {
                return Prepared::Ready(granted(on.only_approved(approved)));
            }
            GrantStep::Review => asking = Asking::Grant,
            GrantStep::Ask { .. } => {}
        }
        // Both questions list the review exactly when it holds something to accept.
        grant = Some(GrantPart {
            segments: segments.iter().map(|(_, t)| t.hash.clone()).collect(),
            granted: store.granted(&canon),
            record: store.module_record(&canon),
            canon,
            review,
            shown: !review_empty,
        });
    } else {
        match step {
            Gate::Run => return Prepared::Ready(Gated::plain(on)),
            Gate::Skip => return Prepared::Ready(Gated::plain(off)),
            Gate::Ask => {}
        }
        // Scripts the user typed here are all approved already: run them without asking, but
        // only them, and leave the decision undecided.
        if let Some(store) = &store
            && let Some(opts) = approved_only(&hashes, &store.approved(&root), on.clone())
        {
            return Prepared::Ready(Gated::plain(opts));
        }
    }
    // With nowhere to ask, the grant dialog's scripts run without new grants and the trust
    // question's not at all.
    let Some(window) = window else {
        return Prepared::Ready(match (asking, &grant) {
            (Asking::Grant, Some(part)) => part.without(on, &path),
            _ => Gated::plain(off),
        });
    };
    let about = texts.iter().map(|(_, t)| t.clone()).collect();
    Prepared::Ask(Box::new(TrustQuestion {
        root,
        path,
        window,
        hashes,
        off,
        on,
        scratch,
        about,
        grant,
        asking,
    }))
}

// Withdraws the open question when `ask` is dropped unanswered, as a cancelled call drops it.
struct WithdrawOnDrop {
    window: AnyWindowHandle,
    question: Option<Question>,
    cx: AsyncApp,
}

impl Drop for WithdrawOnDrop {
    fn drop(&mut self) {
        let Some(question) = self.question.take() else {
            return;
        };
        let window = self.window;
        // Spawned, not run here: the drop may come from inside an entity update.
        self.cx
            .spawn(async move |cx| {
                cx.update(|cx| {
                    let _ = window.update(cx, |_, w, cx| question.withdraw(w, cx));
                });
            })
            .detach();
    }
}

impl TrustQuestion {
    /// Asks in the shell window and records the answer; a dialog that goes away unanswered
    /// skips this send and records nothing, as does Don't run.
    pub async fn ask(self, cx: &mut AsyncApp) -> Gated {
        let TrustQuestion {
            root,
            path,
            window,
            hashes,
            off,
            on,
            scratch,
            about,
            grant,
            asking,
        } = self;
        // The grant part opens the scrolling grant view, as does a plain question whose detail
        // hides part of what Run approves, so Run waits for the reveal.
        let (question, view) = match (grant.as_ref().filter(|part| part.shown), asking) {
            (Some(part), Asking::Grant) => {
                let view = GrantView::from_review(&part.review);
                let mut ask = script_grant_dialog::grant_ask_for(&view);
                ask.detail = Some(GRANT_REVIEW_DETAIL.into());
                (ask, Some(view))
            }
            (Some(part), Asking::Trust) => (
                grant_question(trust_question_for(scratch)),
                Some(GrantView::from_review(&part.review)),
            ),
            (None, _) => {
                // A listed view shows the texts, so the detail does not quote them again.
                let view = trust_view(&about);
                let shown = about.iter().map(|t| (&t.kind, t.shown.as_str()));
                let ask = trust_question_quoting(scratch, shown, view.is_none());
                (ask, view)
            }
        };
        // An unanswered grant dialog runs the scripts without new grants; an unanswered trust
        // question skips them.
        let unanswered = match (asking, &grant) {
            (Asking::Grant, Some(part)) => part.without(on.clone(), &path),
            _ => Gated::plain(off.clone()),
        };
        let ids: Vec<&'static str> = question.choices.iter().map(|c| c.id).collect();
        let Ok((answer, dialog)) = window.update(cx, |_, window, cx| match view {
            Some(view) => script_grant_dialog::open(question, view, window, cx),
            None => ask_question(question, window, cx),
        }) else {
            return unanswered;
        };
        let mut guard = WithdrawOnDrop {
            window,
            question: Some(dialog),
            cx: cx.clone(),
        };
        let answer = answer.recv().await;
        guard.question = None;
        let Ok(answer) = answer else {
            return unanswered;
        };
        let answer = match ids.get(answer).copied() {
            Some("script-trust-run" | "script-grant-run") => Answer::Run,
            Some("script-trust-run-ungranted") => Answer::RunUngranted,
            Some("script-trust-never") => Answer::Never,
            _ => Answer::Skip,
        };
        if asking == Asking::Grant && answer != Answer::Run {
            return unanswered;
        }
        // Run accepts the segments along with the decision, and the module changes only when
        // the question listed them; unseen changes stay under review.
        let accepted = grant
            .as_ref()
            .filter(|_| answer == Answer::Run)
            .map(|part| {
                let record = if part.shown {
                    accepted_record(&part.record, &part.review.modules)
                } else {
                    part.record.clone()
                };
                (part, record)
            });
        // Only the run answers and Never store anything; Don't run and Escape skip this send
        // alone. A failed write still answers this send, but the views must not show it.
        let mut stored = match answer {
            Answer::Run | Answer::RunUngranted => Some(ScriptDecision::Allowed),
            Answer::Never => Some(ScriptDecision::Blocked),
            Answer::Skip => None,
        };
        if stored.is_some() {
            // The guard still holds the stored record, but only a listed change is written back.
            let granting = accepted.as_ref().map(|(part, record)| {
                let modules = part.shown.then_some(record);
                (part.canon.as_path(), part.segments.as_slice(), modules)
            });
            let decide = asking == Asking::Trust;
            if let Err(e) = record(&path, &root, answer, decide, &hashes, granting) {
                stored = None;
                let text = format!("Could not save your script choice: {e}");
                let _ = window.update(cx, |_, window, cx| {
                    let toast = crate::ui::kind_toast(crate::ui::ToastKind::Error, text);
                    window.push_toast(toast, cx);
                });
            }
        }
        // Views of the trust file follow the approvals model, so the answer shows at once.
        cx.update(|cx| {
            if let Some(state) = cx.try_global::<AppState>() {
                let approvals = state.approvals.clone();
                approvals.update(cx, |a, cx| match stored {
                    Some(d) => a.note_script_decision(&root, Some(d), cx),
                    None => cx.notify(),
                });
            }
        });
        match (answer, accepted) {
            (Answer::Run, Some((part, record))) => {
                let mut granted = part.granted.clone();
                granted.extend(part.segments.iter().cloned());
                let guard = ModuleGuard::new(record);
                Gated {
                    scripts: on.grants_only(granted, guard.clone()),
                    admitted: Admitted(Some((path, part.canon.clone(), guard))),
                }
            }
            (Answer::Run, None) => Gated::plain(on),
            (Answer::RunUngranted, _) => match &grant {
                Some(part) => part.without(on, &path),
                None => Gated::plain(off),
            },
            _ => Gated::plain(off),
        }
    }
}

// Every write of one answer, under the trust file's lock so entries written elsewhere
// survive; a store that fails to load is never overwritten. `granting` is the canonical root,
// the segment hashes and, when the question listed module changes, the accepted record of a Run
// in a granted collection; without
// `decide` a Run writes only those, leaving the decision and approvals as they are.
fn record(
    path: &Path,
    root: &Path,
    answer: Answer,
    decide: bool,
    hashes: &[String],
    granting: Option<(&Path, &[String], Option<&ModuleRecord>)>,
) -> Result<(), apinata_core::TrustError> {
    ScriptTrust::update(path, |store| match answer {
        Answer::Run | Answer::RunUngranted => {
            if decide {
                store.set_decision(root, Some(ScriptDecision::Allowed));
                store.approve(root, hashes.iter().map(String::as_str));
            }
            if let Some((canon, segments, modules)) = granting {
                store.grant(canon, segments);
                if let Some(modules) = modules {
                    store.accept_modules(canon, modules);
                }
            }
        }
        Answer::Never => store.set_decision(root, Some(ScriptDecision::Blocked)),
        Answer::Skip => {}
    })
}

// Scripts off under the time limit `secs`. A hand-edited settings file may hold a limit the
// Preferences row would refuse, so it is clamped to that row's range.
fn limited(secs: u32) -> ScriptOptions {
    let (low, high) = (*SCRIPT_TIMEOUT_SECS.start(), *SCRIPT_TIMEOUT_SECS.end());
    ScriptOptions::new().timeout(Duration::from_secs(secs.clamp(low, high).into()))
}

/// Clears `root`'s Blocked decision so the next send asks again, and tells the approvals
/// model so every trust view follows. On an error the collection stays blocked and the text
/// says why.
pub(crate) fn ask_again(
    approvals: &Entity<Approvals>,
    root: &Path,
    cx: &mut App,
) -> Result<(), String> {
    let Some(path) = approvals.read(cx).script_trust().map(Path::to_path_buf) else {
        return Err("no script trust file".to_owned());
    };
    ScriptTrust::update(&path, |store| store.set_decision(root, None))
        .map_err(|e| e.to_string())?;
    approvals.update(cx, |a, cx| a.note_script_decision(root, None, cx));
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_out_of_range_limit_is_clamped() {
        let secs = |n: u64| ScriptOptions::new().timeout(Duration::from_secs(n));
        assert_eq!(limited(0), secs(1));
        assert_eq!(limited(u32::MAX), secs(3600));
        assert_eq!(limited(90), secs(90));
    }
}
