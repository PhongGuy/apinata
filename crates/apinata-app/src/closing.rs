//! What counts as unsaved work, and the prompt that guards a window close or a collection
//! close: save everything in scope, discard it, or cancel.

use crate::ui::PushToast as _;
use std::cell::RefCell;
use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::rc::Rc;

use apinata_core::ItemPath;
use gpui_kit::{App, AsyncWindowContext, Entity, Global, WeakEntity, Window, WindowId};

use crate::command::{Command, NoticeKind, Target};
use crate::load_model::LoadModel;
use crate::runner_model::RunnerModel;
use crate::shell::Shell;
use crate::snapshot::{CollectionSnapshot, Content};
use crate::tab_area::TabArea;
use crate::tabs::{TabEntry, TabKind};
use crate::workspace::{Workspace, WorkspaceEvent, label_or_dir};
use crate::{confirm, dialog_guard, draft_store, save_draft, ui};

/// The unsaved work of one open collection.
#[derive(Debug, Clone, PartialEq)]
#[non_exhaustive]
pub struct Unsaved {
    /// The collection's root.
    pub root: PathBuf,
    /// Its unsaved targets, in `dirty_targets` order.
    pub targets: Vec<Target>,
    /// Commands sent to it and not yet applied.
    pub pending: u64,
    /// Its targets with held edits whose file is gone or no longer loads. Only the close flow
    /// fills it: no save can write them and no banner shows them.
    pub gone: Vec<Target>,
}

impl Unsaved {
    /// The unsaved state of the collection at `root`.
    pub fn new(root: PathBuf, targets: Vec<Target>, pending: u64) -> Self {
        Self {
            root,
            targets,
            pending,
            gone: Vec::new(),
        }
    }
}

/// What a close says about held edits, which no save writes.
pub const HELD_NOTE: &str =
    "Edits held back from a changed file stay open for you to apply or discard.";

/// What a close says about a value typed in an environment that the store has not taken.
pub const UNSTORED_NOTE: &str = "A secret typed in an environment is not stored yet.";

/// What a close removes.
#[derive(Debug, Clone, PartialEq)]
#[non_exhaustive]
pub enum CloseScope {
    /// The whole window.
    Window,
    /// One collection, by root.
    Collection(PathBuf),
}

/// The dirty documents of `content`: requests, then folders (each sorted by path), then the
/// collection, then environments in order. A dirty draft counts as a request; an untouched
/// one is clean, so a close discards it silently.
pub fn dirty_targets(content: &Content) -> Vec<Target> {
    let mut requests: Vec<_> = content.requests.iter().filter(|(_, v)| v.dirty).collect();
    requests.sort_by(|a, b| a.0.cmp(b.0));
    let mut folders: Vec<_> = content.folders.iter().filter(|(_, v)| v.dirty).collect();
    folders.sort_by(|a, b| a.0.cmp(b.0));
    let requests = requests
        .into_iter()
        .map(|(p, _)| Target::Request(p.clone()));
    let folders = folders.into_iter().map(|(p, _)| Target::Folder(p.clone()));
    let collection = content.collection.dirty.then_some(Target::Collection);
    let environments = content.environments.iter().filter(|e| e.dirty);
    requests
        .chain(folders)
        .chain(collection)
        .chain(environments.map(|e| Target::Environment(e.name.clone())))
        .collect()
}

/// Routes the window's close button through `confirm_close` for the whole window: a clean
/// window closes, otherwise the prompt opens and the platform close is refused.
pub fn install(
    workspace: Entity<Workspace>,
    tab_area: Entity<TabArea>,
    window: &mut Window,
    cx: &mut App,
) {
    let id = window.window_handle().window_id();
    cx.default_global::<TabAreas>()
        .0
        .insert(id, tab_area.downgrade());
    forget_on_close(cx);
    window.on_window_should_close(cx, move |window, cx| {
        // A close asked for while a tab close settles or asks waits for that to end.
        let id = window.window_handle().window_id();
        if cx.default_global::<Holding>().0.contains(&id) {
            cx.default_global::<Queued>()
                .0
                .insert(id, workspace.clone());
            return false;
        }
        request_window_close(&workspace, window, cx)
    });
}

// The window's close button: true when the platform may close now, false when a prompt or a
// run's stop flow took over.
fn request_window_close(workspace: &Entity<Workspace>, window: &mut Window, cx: &mut App) -> bool {
    take_in_drafts(&CloseScope::Window, window, cx);
    // Drafts written now are kept for after restart, so they need no prompt.
    draft_store::flush_now(None, cx);
    if prompting(window, cx) {
        return false;
    }
    if let Some(guard) = dialog_guard::top(window, cx)
        && guard.pending(cx)
    {
        ask_for_dialog(guard, workspace, window, cx);
        return false;
    }
    if actor_behind(workspace, None, cx)
        || holding(&CloseScope::Window, window, cx).is_some()
        || pending_secrets(&CloseScope::Window, window, cx).is_some()
    {
        confirm_close(workspace.clone(), CloseScope::Window, window, cx);
        return false;
    }
    if stop_for_unstored(&CloseScope::Window, window, cx) {
        return false;
    }
    if unsaved_in(workspace, &CloseScope::Window, window, cx).is_empty() {
        if runs_in_flight(window, cx).is_empty() {
            if !workspace.read(cx).has_teams() {
                release_unsent(window, cx);
                return true;
            }
            remove_window(workspace, window, cx);
            return false;
        }
        proceed(workspace, &CloseScope::Window, window, cx, &Kept::default());
        return false;
    }
    confirm_close(workspace.clone(), CloseScope::Window, window, cx);
    false
}

// A dialog with unsaved edits answers first, holding the window close queued: Save or Don't
// save closes the dialog and lets the close run on, Cancel or a failed save drops it. A close
// asked while its prompt is up waits on that answer; one asked while another dialog sits over
// it is refused, as while a close prompt shows.
fn ask_for_dialog(
    guard: dialog_guard::GuardRef,
    workspace: &Entity<Workspace>,
    window: &mut Window,
    cx: &mut App,
) {
    let busy = guard.busy();
    if !busy && !guard.on_top(window, cx) {
        return;
    }
    let id = window.window_handle().window_id();
    hold(window, cx);
    cx.default_global::<Queued>()
        .0
        .insert(id, workspace.clone());
    let kept: dialog_guard::Then = Box::new(move |window, cx| {
        cx.default_global::<Queued>().0.remove(&id);
        unhold(window, cx);
    });
    if busy {
        guard.after_answer(window, cx, Box::new(unhold), kept);
    } else {
        guard.ask_to_close(window, cx, Box::new(unhold), kept);
    }
}

// Windows whose close is settling or whose tab prompt is open, and the window closes asked
// for meanwhile.
#[derive(Default)]
struct Holding(HashSet<WindowId>);

impl Global for Holding {}

#[derive(Default)]
struct Queued(std::collections::HashMap<WindowId, Entity<Workspace>>);

impl Global for Queued {}

/// Marks the window's tab close or discard as under way: a window close asked for now is
/// queued, and a box that holds its text back keeps doing so when the prompt takes its focus.
pub(crate) fn hold(window: &Window, cx: &mut App) {
    let id = window.window_handle().window_id();
    cx.default_global::<Holding>().0.insert(id);
}

/// Ends `hold`, then runs a window close that was asked for in the meantime.
pub(crate) fn unhold(window: &mut Window, cx: &mut App) {
    let id = window.window_handle().window_id();
    cx.default_global::<Holding>().0.remove(&id);
    // Deferred, since the tab area calls this from its own update and the close reads it.
    window.defer(cx, release_queued);
}

/// Drops a window close asked for during a hold: the close it waited on stopped to say
/// something, which a window closing next would take away unread.
pub(crate) fn drop_queued(window: &Window, cx: &mut App) {
    let id = window.window_handle().window_id();
    cx.default_global::<Queued>().0.remove(&id);
}

/// Whether a window close asked for during a hold is still waiting to run in window `id`.
pub fn close_queued(id: WindowId, cx: &App) -> bool {
    cx.try_global::<Queued>()
        .is_some_and(|q| q.0.contains_key(&id))
}

// A window gone by any route ends every close flow it had, so its queued close, which holds the
// workspace, and its marks go with it.
fn forget_on_close(cx: &mut App) {
    if cx.has_global::<Forgetting>() {
        return;
    }
    cx.set_global(Forgetting);
    cx.on_window_closed(|cx, id| {
        cx.default_global::<Queued>().0.remove(&id);
        cx.default_global::<Holding>().0.remove(&id);
        cx.default_global::<Prompting>().0.remove(&id);
        cx.default_global::<TabAreas>().0.remove(&id);
    })
    .detach();
}

struct Forgetting;

impl Global for Forgetting {}

// Runs the window close asked for during a hold, once no prompt is showing. A prompt still
// open leaves it queued for that prompt's end.
fn release_queued(window: &mut Window, cx: &mut App) {
    let id = window.window_handle().window_id();
    if prompting(window, cx) || cx.default_global::<Holding>().0.contains(&id) {
        return;
    }
    let Some(workspace) = cx.default_global::<Queued>().0.remove(&id) else {
        return;
    };
    if request_window_close(&workspace, window, cx) {
        remove_window(&workspace, window, cx);
    }
}

// Every window removal: once each team collection has pushed what it holds, or at once
// without one.
fn remove_window(workspace: &Entity<Workspace>, window: &mut Window, cx: &mut App) {
    release_unsent(window, cx);
    if !workspace.read(cx).has_teams() {
        window.remove_window();
        return;
    }
    let flushed = workspace.update(cx, |w, cx| w.flush_teams(cx));
    window
        .spawn(cx, async move |cx| {
            flushed.await;
            cx.update(|window, _| window.remove_window()).ok();
        })
        .detach();
}

// A `kept` callback shared by every step of one close flow, called at most once.
type Kept = Rc<RefCell<Option<Box<dyn FnOnce(&mut App)>>>>;

fn call_kept(kept: &Kept, cx: &mut App) {
    if let Some(f) = kept.borrow_mut().take() {
        f(cx);
    }
}

/// How long a close waits for an actor to apply the edits typed just before it.
pub const SETTLE: std::time::Duration = std::time::Duration::from_millis(750);

// Whether any collection in scope has a command the actor has not yet applied.
fn actor_behind(workspace: &Entity<Workspace>, only: Option<&std::path::Path>, cx: &App) -> bool {
    (workspace.read(cx).unsaved(only, cx).iter()).any(|u| u.pending > 0)
}

/// Whether any of `roots` has a command its actor has not yet applied.
pub fn roots_behind(workspace: &Entity<Workspace>, roots: &[PathBuf], cx: &App) -> bool {
    (workspace.read(cx).unsaved(None, cx).iter()).any(|u| u.pending > 0 && roots.contains(&u.root))
}

/// Holds a tab close while the actors of `roots` catch up, up to `SETTLE`, then calls `then`
/// on what they published. Window and collection closes settle the same way.
pub fn settle_roots(
    workspace: Entity<Workspace>,
    roots: Vec<PathBuf>,
    window: &mut Window,
    cx: &mut App,
    then: impl FnOnce(&mut Window, &mut App) + 'static,
) {
    settle(workspace, Reach::Roots(roots), window, cx, then);
}

// Which collections a settle watches.
enum Reach {
    Scope(CloseScope),
    Roots(Vec<PathBuf>),
}

impl Reach {
    fn behind(&self, workspace: &Entity<Workspace>, cx: &App) -> bool {
        match self {
            Reach::Scope(scope) => actor_behind(workspace, only(scope), cx),
            Reach::Roots(roots) => roots_behind(workspace, roots, cx),
        }
    }
}

// Holds a close while the actor catches up, then runs the close flow once on what it
// published. A slow actor is not waited for past `SETTLE`; the prompt then covers the rest.
fn settle_then(
    workspace: Entity<Workspace>,
    scope: CloseScope,
    window: &mut Window,
    cx: &mut App,
    then: impl FnOnce(&mut Window, &mut App) + 'static,
) {
    settle(workspace, Reach::Scope(scope), window, cx, then);
}

fn settle(
    workspace: Entity<Workspace>,
    reach: Reach,
    window: &mut Window,
    cx: &mut App,
    then: impl FnOnce(&mut Window, &mut App) + 'static,
) {
    let id = window.window_handle().window_id();
    cx.default_global::<Prompting>().0.insert(id);
    // A window close settling already owns the wait; only the other closes hold the window.
    if !matches!(reach, Reach::Scope(CloseScope::Window)) {
        cx.default_global::<Holding>().0.insert(id);
    }
    let (tx, rx) = async_channel::unbounded::<bool>();
    let changed = tx.clone();
    let observer = cx.observe(&workspace, move |_, _| {
        changed.try_send(false).ok();
    });
    let timer = cx.background_executor().timer(SETTLE);
    let deadline = window.spawn(cx, async move |_| {
        timer.await;
        tx.try_send(true).ok();
    });
    window
        .spawn(cx, async move |cx| {
            let _hold = (observer, deadline);
            loop {
                let behind = cx.update(|_, cx| reach.behind(&workspace, cx));
                if !matches!(behind, Ok(true)) {
                    break;
                }
                // A deadline or a closed channel ends the wait; any other wake looks again.
                if !matches!(rx.recv().await, Ok(false)) {
                    break;
                }
            }
            cx.update(|window, cx| {
                cx.default_global::<Prompting>().0.remove(&id);
                cx.default_global::<Holding>().0.remove(&id);
                then(window, cx);
                release_queued(window, cx);
            })
            .ok();
        })
        .detach();
}

/// Closes `scope` at once when nothing in it is unsaved; otherwise asks to save all, discard
/// or cancel. Does nothing while this window already shows a close prompt.
pub fn confirm_close(
    workspace: Entity<Workspace>,
    scope: CloseScope,
    window: &mut Window,
    cx: &mut App,
) {
    confirm_close_or_keep(workspace, scope, window, cx, |_| {});
}

/// As `confirm_close`, and calls `kept` when the flow ends with the scope still open: Cancel,
/// a dismissed prompt, a failed or incomplete save, or a prompt already showing.
pub fn confirm_close_or_keep(
    workspace: Entity<Workspace>,
    scope: CloseScope,
    window: &mut Window,
    cx: &mut App,
    kept: impl FnOnce(&mut App) + 'static,
) {
    take_in_drafts(&scope, window, cx);
    if !prompting(window, cx) && actor_behind(&workspace, only(&scope), cx) {
        let (w, s) = (workspace.clone(), scope.clone());
        settle_then(workspace, scope, window, cx, move |window, cx| {
            ask_to_close(w, s, Typed::Unsent, window, cx, kept)
        });
        return;
    }
    ask_to_close(workspace, scope, Typed::Unsent, window, cx, kept);
}

// Whether one close flow has sent the typing in environment rows to the store. A refused value
// counts as typing again, so after the first time only typing never sent makes it send.
#[derive(Clone, Copy, PartialEq)]
enum Typed {
    Unsent,
    /// `known`: a value had been refused before this flow, so the flow still has to stop for it.
    Sent {
        known: bool,
    },
}

// The close flow proper, on the published state after the actor has had its say.
fn ask_to_close(
    workspace: Entity<Workspace>,
    scope: CloseScope,
    typed: Typed,
    window: &mut Window,
    cx: &mut App,
    kept: impl FnOnce(&mut App) + 'static,
) {
    let kept: Kept = Rc::new(RefCell::new(Some(Box::new(kept))));
    draft_store::flush_now(only(&scope), cx);
    if prompting(window, cx) {
        call_kept(&kept, cx);
        return;
    }
    // Held typing is in no snapshot, so it goes through the Save check before anything else.
    if let Some(area) = holding(&scope, window, cx) {
        let id = window.window_handle().window_id();
        cx.default_global::<Prompting>().0.insert(id);
        let root = only(&scope).map(Path::to_path_buf);
        area.update(cx, |a, cx| {
            a.release_held(root.as_deref(), window, cx, move |released, window, cx| {
                cx.default_global::<Prompting>().0.remove(&id);
                if released {
                    // Boxed, since this flow instantiates itself.
                    let kept: Box<dyn FnOnce(&mut App)> = Box::new(move |cx| call_kept(&kept, cx));
                    confirm_close_or_keep(workspace, scope, window, cx, kept);
                } else {
                    call_kept(&kept, cx);
                }
                release_queued(window, cx);
            })
        });
        return;
    }
    // Typing in a saved row is no edit, so no question covers it: it is stored, and the flow
    // goes on once the store has answered, or stops below.
    if let Some(area) = pending_secrets(&scope, window, cx)
        && (typed == Typed::Unsent || newer_typing(&scope, window, cx))
    {
        let known = match typed {
            Typed::Unsent => area.read(cx).has_unstored_in(only(&scope), cx),
            Typed::Sent { known } => known,
        };
        area.update(cx, |a, cx| a.store_pending_secrets_in(only(&scope), cx));
        let (w, s) = (workspace.clone(), scope.clone());
        settle_then(workspace, scope, window, cx, move |window, cx| {
            // Boxed, since this flow instantiates itself.
            let kept: Box<dyn FnOnce(&mut App)> = Box::new(move |cx| call_kept(&kept, cx));
            ask_to_close(w, s, Typed::Sent { known }, window, cx, kept)
        });
        return;
    }
    let unsaved = unsaved_in(&workspace, &scope, window, cx);
    // A value refused just now goes with the question when there is one to ask, whose answer is
    // then the last word. Commands still pending alone are no question about it.
    let asks = unsaved
        .iter()
        .any(|u| !u.targets.is_empty() || !u.gone.is_empty());
    let in_question = asks && typed == Typed::Sent { known: false };
    if !in_question && stop_for_unstored(&scope, window, cx) {
        call_kept(&kept, cx);
        return;
    }
    let note = kept_drafts_note(workspace.read(cx), &scope, cx);
    if unsaved.is_empty() {
        // Nothing is lost, but a closing collection still says its drafts come back with it.
        if let (CloseScope::Collection(_), Some(note)) = (&scope, note) {
            window.push_toast(ui::info_toast(note), cx);
        }
        proceed(&workspace, &scope, window, cx, &kept);
        return;
    }
    let listed = listed_drafts(&workspace, &unsaved, window, cx);
    let mut detail = unsaved_detail(workspace.read(cx), &unsaved, &scope, cx);
    if let Some(note) = note {
        detail = format!("{detail} {note}");
    }
    // Also for a value that stopped a close already, since this question can drop it too.
    let unstored = |a: Entity<TabArea>| a.read(cx).lacks_stored_value_in(only(&scope), cx);
    if tab_area(window, cx).is_some_and(unstored) {
        detail = format!("{detail} {UNSTORED_NOTE}");
    }
    let id = window.window_handle().window_id();
    cx.default_global::<Prompting>().0.insert(id);
    let answer = confirm::ask(
        confirm::save_ask(
            "Save changes before closing?".into(),
            Some(detail.into()),
            "Don't save",
            "Save all",
        ),
        window,
        cx,
    );
    window
        .spawn(cx, async move |cx| {
            // A dialog dismissed unanswered errs, which keeps the scope like Cancel.
            let answer = answer.recv().await;
            // Save all asks about stored values first, still prompting, as the tab area's does.
            let answer = match answer {
                Ok(2) if !check_before_save(&scope, cx).await => Err(()),
                Ok(n) => Ok(n),
                Err(_) => Err(()),
            };
            cx.update(|_, cx| cx.default_global::<Prompting>().0.remove(&id))
                .ok();
            match answer {
                Ok(2) => {
                    save_all(workspace.clone(), scope.clone(), Rc::clone(&kept), cx).await;
                    // A closed window cannot update, and a closed collection is no longer
                    // listed, so only a scope still open reports itself as kept.
                    // A run prompt now open decides for itself.
                    cx.update(|window, cx| {
                        if still_open(&workspace, &scope, cx) && !prompting(window, cx) {
                            call_kept(&kept, cx)
                        }
                    })
                    .ok();
                }
                Ok(1) => {
                    // A listed draft's file, even one written while the prompt was open, would
                    // otherwise bring it back.
                    cx.update(|window, cx| {
                        draft_store::discard_listed(&listed, cx);
                        proceed(&workspace, &scope, window, cx, &kept)
                    })
                    .ok();
                }
                _ => {
                    cx.update(|_, cx| call_kept(&kept, cx)).ok();
                }
            }
            cx.update(release_queued).ok();
        })
        .detach();
}

// The windows showing a close prompt, so a second close request opens no second prompt.
#[derive(Default)]
struct Prompting(HashSet<WindowId>);

impl Global for Prompting {}

/// Whether any close or discard prompt, a tab's included, is open or settling in this window.
pub(crate) fn asking(window: &Window, cx: &App) -> bool {
    let id = window.window_handle().window_id();
    prompting(window, cx)
        || cx
            .try_global::<Holding>()
            .is_some_and(|h| h.0.contains(&id))
}

pub(crate) fn prompting(window: &Window, cx: &App) -> bool {
    let id = window.window_handle().window_id();
    cx.try_global::<Prompting>()
        .is_some_and(|p| p.0.contains(&id))
}

// The scripts typed in the editor of `target`, for the save that is about to be sent.
fn typed_for(
    window: &Window,
    root: &Path,
    target: &Target,
    cx: &App,
) -> Vec<crate::script_approve::SavedScript> {
    let shell = (window.root::<gpui_kit::base::Root>().flatten())
        .and_then(|root| root.read(cx).view().clone().downcast::<Shell>().ok());
    shell
        .map(|s| s.read(cx).tab_area().read(cx).typed_for(root, target, cx))
        .unwrap_or_default()
}

// The scripts typed in the draft being saved; approved once its write is confirmed.
fn draft_texts(
    window: &Window,
    root: &Path,
    draft: &ItemPath,
    cx: &App,
) -> Vec<crate::script_approve::SavedScript> {
    let shell = (window.root::<gpui_kit::base::Root>().flatten())
        .and_then(|root| root.read(cx).view().clone().downcast::<Shell>().ok());
    shell
        .map(|shell| {
            shell
                .read(cx)
                .tab_area()
                .read(cx)
                .draft_texts(root, draft, cx)
        })
        .unwrap_or_default()
}

// Puts the text typed in the boxes of the drafts in `scope` into the drafts, so their store keeps
// it with the rest. A prompt already open is about what was typed when it opened.
fn take_in_drafts(scope: &CloseScope, window: &Window, cx: &mut App) {
    if prompting(window, cx) {
        return;
    }
    if let Some(area) = tab_area(window, cx) {
        area.update(cx, |a, cx| a.take_in_drafts(only(scope), cx));
    }
}

// The drafts among `unsaved` that go when they are not saved, as `(root, item, key)`. One the
// store keeps is there only for text its box could not send, and stays without that text; a
// typed secret still takes its draft with it.
fn listed_drafts(
    workspace: &Entity<Workspace>,
    unsaved: &[Unsaved],
    window: &Window,
    cx: &App,
) -> Vec<(PathBuf, ItemPath, ItemPath)> {
    let w = workspace.read(cx);
    let unkept = w.unsaved(None, cx);
    let area = tab_area(window, cx);
    let goes = |root: &PathBuf, target: &Target| {
        (unkept.iter()).any(|u| u.root == *root && u.targets.contains(target))
            || (area.as_ref()).is_some_and(|a| a.read(cx).types_secret(root, target, cx))
    };
    (unsaved.iter())
        .flat_map(|u| u.targets.iter().map(move |t| (&u.root, t)))
        .filter_map(|(root, target)| match target {
            Target::Request(item) if item.is_draft() && goes(root, target) => {
                Some((root.clone(), item.clone(), w.draft_key(root, item)?))
            }
            _ => None,
        })
        .collect()
}

fn only(scope: &CloseScope) -> Option<&std::path::Path> {
    match scope {
        CloseScope::Window => None,
        CloseScope::Collection(root) => Some(root),
    }
}

fn still_open(workspace: &Entity<Workspace>, scope: &CloseScope, cx: &App) -> bool {
    match scope {
        CloseScope::Window => true,
        CloseScope::Collection(root) => workspace
            .read(cx)
            .collections()
            .iter()
            .any(|c| c.root() == root),
    }
}

fn proceed(
    workspace: &Entity<Workspace>,
    scope: &CloseScope,
    window: &mut Window,
    cx: &mut App,
    kept: &Kept,
) {
    match scope {
        CloseScope::Window => {
            let runs = runs_in_flight(window, cx);
            if runs.is_empty() {
                remove_window(workspace, window, cx);
            } else {
                ask_to_stop_runs(workspace.clone(), runs, Rc::clone(kept), window, cx);
            }
        }
        CloseScope::Collection(root) => workspace.update(cx, |w, cx| w.close(root, cx)),
    }
}

/// A collection run or a load test still going in a closing window.
pub(crate) enum InFlight {
    /// A runner tab's collection run.
    Run(Entity<RunnerModel>),
    /// A runner tab's load test.
    Load(Entity<LoadModel>),
}

impl InFlight {
    /// Stops the run or the load test.
    pub(crate) fn cancel(&self, cx: &mut App) {
        match self {
            Self::Run(m) => m.update(cx, |m, cx| m.cancel(cx)),
            Self::Load(m) => m.update(cx, |m, cx| m.cancel(cx)),
        }
    }
}

// The runs and load tests still going in this window's runner tabs; a single send does not
// count. The tab area comes from a registry, since a close may start inside an update of the
// shell.
fn runs_in_flight(window: &Window, cx: &App) -> Vec<InFlight> {
    let Some(area) = tab_area(window, cx) else {
        return Vec::new();
    };
    let area = area.read(cx);
    let runs = area.running_runs(cx).into_iter().map(InFlight::Run);
    runs.chain(area.running_loads(cx).into_iter().map(InFlight::Load))
        .collect()
}

// The window outlives its close, until the platform removes it or a team's push ends, so its
// unsent work is ended once the close is decided.
fn release_unsent(window: &Window, cx: &mut App) {
    if let Some(area) = tab_area(window, cx) {
        area.update(cx, |a, cx| a.release_unsent(cx));
    }
}

fn tab_area(window: &Window, cx: &App) -> Option<Entity<TabArea>> {
    let id = window.window_handle().window_id();
    cx.try_global::<TabAreas>()?.0.get(&id)?.upgrade()
}

/// The tab areas of all open windows.
pub(crate) fn tab_areas(cx: &App) -> Vec<Entity<TabArea>> {
    (cx.try_global::<TabAreas>().into_iter())
        .flat_map(|areas| areas.0.values().filter_map(WeakEntity::upgrade))
        .collect()
}

/// Sends the edits that the boxes of `tab` still hold back, as a blur would.
pub(crate) fn commit_typing(tab: crate::tabs::TabId, cx: &mut App) {
    for area in tab_areas(cx) {
        area.update(cx, |a, cx| a.commit_typing(tab, cx));
    }
}

// The tab area when `scope` has variable typing only the table holds.
fn holding(scope: &CloseScope, window: &Window, cx: &App) -> Option<Entity<TabArea>> {
    tab_area(window, cx).filter(|a| a.read(cx).holds_typing_in(only(scope), cx))
}

// The tab area when an environment tab in `scope` has secret typing the store can take now.
fn pending_secrets(scope: &CloseScope, window: &Window, cx: &App) -> Option<Entity<TabArea>> {
    tab_area(window, cx).filter(|a| a.read(cx).has_pending_secrets_in(only(scope), cx))
}

// Whether an environment tab in `scope` has secret typing no close or save has sent yet.
fn newer_typing(scope: &CloseScope, window: &Window, cx: &App) -> bool {
    tab_area(window, cx).is_some_and(|a| a.read(cx).has_newer_typing_in(only(scope), cx))
}

// Whether an environment tab in `scope` stops the close for a typed value that was not stored.
fn stop_for_unstored(scope: &CloseScope, window: &Window, cx: &mut App) -> bool {
    let inside = |e: &TabEntry| only(scope).is_none_or(|root| e.root == root);
    tab_area(window, cx)
        .is_some_and(|a| a.update(cx, |a, cx| a.stop_for_unstored(inside, window, cx)))
}

// The unsaved work in scope, counting text a tab's box holds back, not yet sent, as its tab's
// target, so the prompt asks about it while the typing stays out of the store. Whether a close
// asks and whether Save all is done both read this, or a close could ask again and again.
fn unsaved_in(
    workspace: &Entity<Workspace>,
    scope: &CloseScope,
    window: &Window,
    cx: &App,
) -> Vec<Unsaved> {
    let mut unsaved = workspace.read(cx).unsaved(only(scope), cx);
    let typed = tab_area(window, cx)
        .map(|a| a.read(cx).unsent_targets(only(scope), cx))
        .unwrap_or_default();
    for (root, target) in typed {
        match unsaved.iter_mut().find(|u| u.root == root) {
            Some(u) if u.targets.contains(&target) => {}
            Some(u) => u.targets.push(target),
            None => unsaved.push(Unsaved::new(root, vec![target], 0)),
        }
    }
    for (root, gone) in workspace.read(cx).held_for_gone(only(scope), cx) {
        match unsaved.iter_mut().find(|u| u.root == root) {
            Some(u) => u.gone = gone,
            None => unsaved.push(Unsaved {
                gone,
                ..Unsaved::new(root, Vec::new(), 0)
            }),
        }
    }
    unsaved
}

// Each window's tab area, for the run check at close.
#[derive(Default)]
struct TabAreas(std::collections::HashMap<WindowId, WeakEntity<TabArea>>);

impl Global for TabAreas {}

// Last step of a window close: stop the runs and close, or keep the window as it is.
fn ask_to_stop_runs(
    workspace: Entity<Workspace>,
    runs: Vec<InFlight>,
    kept: Kept,
    window: &mut Window,
    cx: &mut App,
) {
    let id = window.window_handle().window_id();
    cx.default_global::<Prompting>().0.insert(id);
    let answer = confirm::ask(confirm::stop_run_ask(), window, cx);
    window
        .spawn(cx, async move |cx| {
            let answer = answer.recv().await;
            cx.update(|window, cx| {
                cx.default_global::<Prompting>().0.remove(&id);
                if answer == Ok(1) {
                    for run in &runs {
                        run.cancel(cx);
                    }
                    remove_window(&workspace, window, cx);
                } else {
                    call_kept(&kept, cx);
                }
                release_queued(window, cx);
            })
            .ok();
        })
        .detach();
}

/// The close prompt's detail line for `unsaved` when closing `scope`: the changed documents by
/// name, then where they are, naming the scratch pad as itself and one closing collection as
/// this one. Ends with `HELD_NOTE` when one of them has held edits a banner still shows, which
/// those of a file that is gone have not.
pub fn unsaved_detail(
    workspace: &Workspace,
    unsaved: &[Unsaved],
    scope: &CloseScope,
    cx: &App,
) -> String {
    let names: Vec<String> = (unsaved.iter())
        .flat_map(|u| {
            let snapshot = workspace.snapshot(&u.root, cx);
            (u.targets.iter())
                .map(move |t| target_name(&u.root, snapshot.as_deref(), t))
                .chain(u.gone.iter().map(gone_name))
        })
        .collect();
    let held = unsaved.iter().any(|u| {
        (workspace.snapshot(&u.root, cx))
            .is_some_and(|s| u.targets.iter().any(|t| s.stale.contains_key(t)))
    });
    if let CloseScope::Collection(root) = scope
        && !workspace.is_scratch(root)
    {
        return with_held_note(detail_in(&names, Some("this collection")), held);
    }
    let scratch = unsaved.iter().any(|u| workspace.is_scratch(&u.root));
    let collections = unsaved
        .iter()
        .filter(|u| !workspace.is_scratch(&u.root))
        .count();
    with_held_note(close_detail(&names, collections, scratch), held)
}

/// `detail`, followed by `HELD_NOTE` when `held`.
pub(crate) fn with_held_note(detail: String, held: bool) -> String {
    match held {
        true => format!("{detail} {HELD_NOTE}"),
        false => detail,
    }
}

// The file of a target the app has no item for any more: a request or folder by its path in
// the collection, an environment by its file's name.
fn gone_name(target: &Target) -> String {
    match target {
        Target::Request(item) => item.as_str().to_owned(),
        Target::Folder(item) => format!("{}/folder.yml", item.as_str()),
        Target::Collection => "opencollection.yml".to_owned(),
        Target::Environment(name) => format!("{name}.yml"),
    }
}

/// The sentence for a collection that closed without asking: the held edits of `gone`, whose
/// files are gone or broken, went with it. `None` without any.
pub(crate) fn dropped_note(gone: &[Target]) -> Option<String> {
    let names: Vec<String> = gone.iter().map(gone_name).collect();
    let (files, one) = (joined(&names)?, names.len() == 1);
    let why = gone_reason(one);
    Some(format!(
        "Edits held back for {files} were dropped, because {why}."
    ))
}

fn gone_reason(one: bool) -> &'static str {
    match one {
        true => "the file is gone or no longer loads",
        false => "the files are gone or no longer load",
    }
}

// The name a close prompt shows for `target`: its own name, else its file or folder name.
pub(crate) fn target_name(
    root: &Path,
    snapshot: Option<&CollectionSnapshot>,
    target: &Target,
) -> String {
    let content = snapshot.map(|s| &s.content);
    let last = |item: &ItemPath| {
        item.as_str()
            .rsplit('/')
            .next()
            .unwrap_or_default()
            .to_owned()
    };
    match target {
        Target::Request(item) => (content.and_then(|c| c.requests.get(item)))
            .map_or_else(|| last(item), |r| r.name.clone()),
        Target::Folder(item) => {
            (content.and_then(|c| c.folders.get(item)?.name.clone())).unwrap_or_else(|| last(item))
        }
        Target::Collection => {
            let name = content.and_then(|c| c.collection.name.as_deref());
            label_or_dir(name, root).to_string()
        }
        Target::Environment(name) => name.clone(),
    }
}

/// The close prompt's detail line for the changed documents `names` across `collections`
/// collections and, when `scratch`, the scratch pad; past two names the rest are counted, and
/// no names means only pending writes. One collection alone goes unsaid.
pub fn close_detail(names: &[String], collections: usize, scratch: bool) -> String {
    let plural =
        |n: usize, one: &str, many: &str| format!("{n} {}", if n == 1 { one } else { many });
    let mut places = Vec::new();
    if collections > 0 || !scratch {
        places.push(plural(collections, "collection", "collections"));
    }
    if scratch {
        places.push("the scratch pad".to_owned());
    }
    let places = places.join(" and ");
    if names.is_empty() {
        return format!("Changes to {places} are still being applied.");
    }
    detail_in(
        names,
        (collections > 1 || scratch).then_some(places.as_str()),
    )
}

// The detail line naming the changed documents `names`, said to be in `places` when given.
fn detail_in(names: &[String], places: Option<&str>) -> String {
    let Some(subject) = name_list(names) else {
        let places = places.unwrap_or("this collection");
        return format!("Changes to {places} are still being applied.");
    };
    let verb = if names.len() == 1 { "has" } else { "have" };
    match places {
        Some(places) => format!("{subject} {verb} unsaved changes in {places}."),
        None => format!("{subject} {verb} unsaved changes."),
    }
}

// `names` quoted for a sentence, as `joined` lists them.
fn name_list(names: &[String]) -> Option<String> {
    let quoted: Vec<String> = names.iter().map(|n| format!("\"{n}\"")).collect();
    joined(&quoted)
}

// `names` for a sentence: one or two in full, past that the first and a count.
fn joined(names: &[String]) -> Option<String> {
    match names {
        [] => None,
        [one] => Some(one.clone()),
        [a, b] => Some(format!("{a} and {b}")),
        [first, rest @ ..] => Some(format!("{first} and {} others", rest.len())),
    }
}

/// The line telling the user that the dirty drafts in `scope`, which a close leaves out of its
/// prompt, are kept and come back: next time for the window and the scratch pad, on reopening
/// for a collection. `None` when `scope` holds no such draft.
pub fn kept_drafts_note(workspace: &Workspace, scope: &CloseScope, cx: &App) -> Option<String> {
    let names = workspace.kept_drafts(only(scope), cx);
    let subject = name_list(&names)?;
    let (verb, kept, reopen) = if names.len() == 1 {
        ("is", "a draft", "reopens")
    } else {
        ("are", "drafts", "reopen")
    };
    let when = match scope {
        CloseScope::Collection(root) if !workspace.is_scratch(root) => {
            "when you open this collection again"
        }
        _ => "next time",
    };
    Some(format!(
        "{subject} {verb} kept as {kept} and {reopen} {when}."
    ))
}

// The tab area's Save check over the environment tabs in scope, which then stores their secret
// typing; false on a Cancel, a failed read or a window gone meanwhile.
async fn check_before_save(scope: &CloseScope, cx: &mut AsyncWindowContext) -> bool {
    let (tx, rx) = async_channel::bounded::<bool>(1);
    let root = only(scope).map(Path::to_path_buf);
    let started = cx.update(|window, cx| match tab_area(window, cx) {
        Some(area) => area.update(cx, |a, cx| {
            a.check_before_save(root.as_deref(), window, cx, move |go, _, _| {
                tx.try_send(go).ok();
            })
        }),
        None => {
            tx.try_send(true).ok();
        }
    });
    started.is_ok() && rx.recv().await.unwrap_or(false)
}

// Saves every dirty file in scope, then names each dirty draft in its Save dialog over its own
// tab, one at a time; a cancelled dialog keeps everything open. Then closes once nothing in
// scope is unsaved. It gives up, leaving everything open, on a Failed notice for one of its
// saves, or when nothing is pending any more and something is still unsaved, as after a save
// conflict or with held edits; that item then comes to the front. It also stops once for a draft
// whose secret nothing refers to, as only a notice in this window tells of it.
async fn save_all(
    workspace: Entity<Workspace>,
    scope: CloseScope,
    kept: Kept,
    cx: &mut AsyncWindowContext,
) {
    let (tx, rx) = async_channel::unbounded::<bool>();
    let ids = Rc::new(RefCell::new(HashSet::new()));
    // The requests that drafts became, by their collection.
    let named = Rc::new(RefCell::new(Vec::new()));
    let started = cx.update(|window, cx| {
        // Text the boxes hold back becomes edits now, each ahead of the save that writes it.
        let unsaved = unsaved_in(&workspace, &scope, window, cx);
        if let Some(area) = tab_area(window, cx) {
            area.update(cx, |a, cx| a.send_unsent(only(&scope), cx));
        }
        let mut drafts = Vec::new();
        for u in unsaved {
            for target in u.targets {
                // A draft has no file to save in place; `Command::Save` would only fail.
                if let Target::Request(item) = &target
                    && item.is_draft()
                {
                    drafts.push((u.root.clone(), item.clone()));
                    continue;
                }
                // Typed text is approved only once this write is confirmed.
                let texts = typed_for(window, &u.root, &target, cx);
                let id = workspace.update(cx, |w, cx| {
                    let id = w.send(&u.root, Command::Save(target.clone()), cx);
                    w.approve_when_saved(&u.root, id, Some(target), texts);
                    id
                });
                ids.borrow_mut().extend(id.map(|id| (u.root.clone(), id)));
            }
        }
        let changed = tx.clone();
        let observer = cx.observe(&workspace, move |_, _| {
            changed.try_send(false).ok();
        });
        let failed = tx.clone();
        let watched = Rc::clone(&ids);
        let saved_as = Rc::clone(&named);
        let notices = cx.subscribe(&workspace, move |_, e: &WorkspaceEvent, _| {
            if let WorkspaceEvent::Notices { root, notices, .. } = e {
                let to = notices.iter().filter_map(|n| match &n.kind {
                    NoticeKind::Moved { from, to } if from.is_draft() => Some(to),
                    _ => None,
                });
                (saved_as.borrow_mut()).extend(to.map(|to| (root.clone(), to.clone())));
            }
            if let WorkspaceEvent::Notices { root, notices, .. } = e
                && notices.iter().any(|n| {
                    matches!(n.kind, NoticeKind::Failed { .. })
                        && watched.borrow().contains(&(root.clone(), n.command))
                })
            {
                failed.try_send(true).ok();
            }
        });
        ([observer, notices], drafts)
    });
    let Ok((_subscriptions, drafts)) = started else {
        return;
    };
    let mut left_behind = false;
    for (root, draft) in drafts {
        let asked = cx.update(|window, cx| {
            workspace.update(cx, |w, cx| w.open_item(&root, draft.clone(), false, cx));
            save_draft::ask_for(&workspace, &root, draft.clone(), window, cx)
        });
        let Ok(Some(answer)) = asked else {
            return;
        };
        let Ok(Some(save_as)) = answer.recv().await else {
            return;
        };
        let sent = cx.update(|window, cx| {
            // A save in the same collection keeps the secret and tells of it itself.
            if save_as.target.is_some() && holds_only_unused_secrets(&workspace, &root, &draft, cx)
            {
                left_behind = true;
                window.push_toast(ui::warning_toast(left_behind_text(&save_as.name)), cx);
            }
            let texts = draft_texts(window, &root, &draft, cx);
            let id = save_draft::send_with(&workspace, &root, draft, save_as, texts.clone(), cx);
            workspace.update(cx, |w, _| w.approve_when_saved(&root, id, None, texts));
            id
        });
        ids.borrow_mut()
            .extend(sent.ok().flatten().map(|id| (root.clone(), id)));
    }
    // A stopped actor refuses its saves without a further update, so look once right away.
    tx.try_send(false).ok();
    drop(tx);
    while let Ok(failed) = rx.recv().await {
        if failed {
            cx.update(|window, cx| stop_for_unstored(&scope, window, cx))
                .ok();
            return;
        }
        let verdict = cx.update(|window, cx| {
            let unsaved = unsaved_in(&workspace, &scope, window, cx);
            if unsaved.iter().any(|u| u.pending > 0) {
                return false;
            }
            if stop_for_unstored(&scope, window, cx) {
                return true;
            }
            // The window takes keys while the saves run, and no save covers a secret typed then,
            // so the close starts over for it.
            let typed = newer_typing(&scope, window, cx) || holding(&scope, window, cx).is_some();
            if !unsaved.is_empty() {
                show_unsaved(&workspace, &unsaved, window, cx);
            } else if left_behind || still_held(&workspace, &named.borrow(), cx) {
                // Nothing is unsaved any more, so the next close goes through.
            } else if typed {
                let kept = Rc::clone(&kept);
                let kept = move |cx: &mut App| call_kept(&kept, cx);
                confirm_close_or_keep(workspace.clone(), scope.clone(), window, cx, kept);
            } else {
                proceed(&workspace, &scope, window, cx, &kept);
            }
            true
        });
        if !matches!(verdict, Ok(false)) {
            return;
        }
    }
}

// Whether one of the requests `named`, just saved from a draft, has a secret still held for it.
fn still_held(workspace: &Entity<Workspace>, named: &[(PathBuf, ItemPath)], cx: &App) -> bool {
    named.iter().any(|(root, item)| {
        (workspace.read(cx).snapshot(root, cx))
            .is_some_and(|s| s.holds_any_secret(&Target::Request(item.clone())))
    })
}

// Whether the app holds a secret for `draft` and nothing in the draft refers to one.
fn holds_only_unused_secrets(
    workspace: &Entity<Workspace>,
    root: &Path,
    draft: &ItemPath,
    cx: &App,
) -> bool {
    let target = Target::Request(draft.clone());
    (workspace.read(cx).snapshot(root, cx))
        .is_some_and(|s| s.holds_any_secret(&target) && !s.secrets_unsaved.contains(&target))
}

fn left_behind_text(name: &str) -> String {
    format!(
        "A secret typed in the draft of \"{name}\" is not stored and does not move along, because \
         nothing in it refers to the secret. Enter it in the saved request if you still need it."
    )
}

// Brings the first item Save all left unsaved to the front, where its banner or its mark tells
// what to do. Edits of a file that is gone have no tab, so a notice says how to go on.
fn show_unsaved(
    workspace: &Entity<Workspace>,
    unsaved: &[Unsaved],
    window: &mut Window,
    cx: &mut App,
) {
    let first = (unsaved.iter()).find_map(|u| Some((u, u.targets.first()?)));
    if let Some((Unsaved { root, targets, .. }, target)) = first {
        let tab = workspace.update(cx, |w, cx| match target.clone() {
            Target::Request(item) => w.open_item(root, item, false, cx),
            Target::Folder(item) => w.open_settings(root, TabKind::Folder(item), cx),
            Target::Collection => w.open_settings(root, TabKind::Collection, cx),
            Target::Environment(_) => w.open_settings(root, TabKind::Environments, cx),
        });
        // One tab holds every environment and marks none of them, so it also has to select one.
        if let (Target::Environment(_), Some(tab), Some(area)) = (target, tab, tab_area(window, cx))
        {
            let names: Vec<String> = (targets.iter())
                .filter_map(|t| match t {
                    Target::Environment(name) => Some(name.clone()),
                    _ => None,
                })
                .collect();
            area.update(cx, |a, cx| {
                a.show_unsaved_environment(tab, &names, window, cx)
            });
        }
        return;
    }
    let names: Vec<String> = (unsaved.iter())
        .flat_map(|u| u.gone.iter().map(gone_name))
        .collect();
    let Some(files) = name_list(&names) else {
        return;
    };
    let one = names.len() == 1;
    let why = gone_reason(one);
    let back = match one {
        true => "Bring it back to keep them",
        false => "Bring them back to keep the edits",
    };
    let text = format!(
        "Edits to {files} can't be saved, because {why}. {back}, or close again and choose \
         Don't save."
    );
    window.push_toast(ui::warning_toast(text), cx);
}
