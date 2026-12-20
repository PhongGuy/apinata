//! Every notice the app showed lately, newest first, with the actions its toast offered. It
//! lives in memory only and keeps a notice's text as shown, never the raw message.

use std::cell::{Cell, RefCell};
use std::collections::VecDeque;
use std::path::{Path, PathBuf};
use std::rc::{Rc, Weak};
use std::time::SystemTime;

use gpui_kit::{App, AppContext as _, Context, Entity, Global, SharedString, Window};

use crate::sidebar::UNDO_DELETE_CAP;
use crate::ui::{KeyTip, ToastKind};
use crate::workspace::Workspace;

/// How many notices the log keeps; the oldest goes first.
pub const RECORD_CAP: usize = 100;

/// The most bytes one notice's text keeps, the mark that says it was cut included.
pub const TEXT_CAP: usize = 8 * 1024;

/// The most bytes every kept text takes together.
pub const TOTAL_TEXT_CAP: usize = 256 * 1024;

/// How many of the newest notices with actions keep them, since an undo may hold a whole
/// request; as many as the sidebar keeps deletes undoable.
pub const ACTION_CAP: usize = UNDO_DELETE_CAP;

/// What ends a text that was too long to keep whole.
pub const CUT_MARK: &str = "\u{2026} (cut)";

/// What a notice's action can still do.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ActionState {
    /// It can run.
    Ready,
    /// It ran, and runs once only.
    Used,
    /// It can no longer work: its collection closed, or what it acts on is gone.
    Gone,
}

type Applies = Rc<dyn Fn(&App) -> bool>;
type Run = Rc<dyn Fn(&mut Window, &mut App, Rearm)>;

// What an action holds until it is spent, which may be a whole request.
#[derive(Clone)]
struct Work {
    applies: Applies,
    run: Run,
}

/// One button of a notice, as data: its toast draws it and the log can offer it again later.
pub struct NoticeAction {
    id: &'static str,
    label: SharedString,
    key_tip: Option<fn(&App) -> KeyTip>,
    owner: Option<(PathBuf, u64)>,
    closed: bool,
    once: bool,
    work: Work,
}

impl NoticeAction {
    /// The action of the button `id`, reading `label`, which calls `run` once.
    pub fn new(
        id: &'static str,
        label: impl Into<SharedString>,
        run: impl Fn(&mut Window, &mut App, Rearm) + 'static,
    ) -> Self {
        Self {
            id,
            label: label.into(),
            key_tip: None,
            owner: None,
            closed: false,
            once: true,
            work: Work {
                applies: Rc::new(|_| true),
                run: Rc::new(run),
            },
        }
    }

    /// Lets the action run any number of times.
    pub fn reusable(mut self) -> Self {
        self.once = false;
        self
    }

    /// Names the button's key in its tooltip; read at each draw, so a rebound key shows at once.
    pub fn key_tip(mut self, tip: fn(&App) -> KeyTip) -> Self {
        self.key_tip = Some(tip);
        self
    }

    /// Ties the action to the open `generation` of the collection at `root`, `None` for one
    /// that closed already. It lapses for good when that instance closes, reopened or not.
    pub fn for_collection(
        mut self,
        workspace: &Entity<Workspace>,
        root: &Path,
        generation: Option<u64>,
    ) -> Self {
        let Some(generation) = generation else {
            self.closed = true;
            return self;
        };
        // As the workspace stores it, so the close it reports finds this action.
        let root = crate::workspace::absolute(root);
        self.owner = Some((root.clone(), generation));
        let workspace = workspace.downgrade();
        self.applies_while(move |cx| {
            (workspace.upgrade()).is_some_and(|w| w.read(cx).generation(&root) == Some(generation))
        })
    }

    /// Lets the action run only while `applies` holds too. It is asked when the action is
    /// drawn in a list or clicked, never as the notice is pushed.
    pub fn applies_while(mut self, applies: impl Fn(&App) -> bool + 'static) -> Self {
        let before = self.work.applies;
        self.work.applies = Rc::new(move |cx| before(cx) && applies(cx));
        self
    }
}

type Dismiss = Rc<dyn Fn(&mut Window, &mut App)>;
type Slot = RefCell<Option<Work>>;

// What an action's toast and row both show of it; it holds nothing worth freeing early.
struct Face {
    id: &'static str,
    label: SharedString,
    key_tip: Option<fn(&App) -> KeyTip>,
    owner: Option<(PathBuf, u64)>,
    once: bool,
    state: Cell<ActionState>,
    closed: Cell<bool>,
    dismiss: RefCell<Option<Dismiss>>,
}

/// An action its toast and its row in the log share, so using it in one uses it in both.
#[derive(Clone)]
pub(crate) struct SharedAction {
    face: Rc<Face>,
    slot: Rc<Slot>,
}

impl SharedAction {
    pub(crate) fn new(action: NoticeAction) -> Self {
        let face = Face {
            id: action.id,
            label: action.label,
            key_tip: action.key_tip,
            owner: action.owner,
            once: action.once,
            state: Cell::new(ActionState::Ready),
            closed: Cell::new(false),
            dismiss: RefCell::default(),
        };
        let shared = Self {
            face: Rc::new(face),
            slot: Rc::new(RefCell::new(Some(action.work))),
        };
        if action.closed {
            shared.face.close(&shared.slot);
        }
        shared
    }

    pub(crate) fn id(&self) -> &'static str {
        self.face.id
    }

    pub(crate) fn label(&self) -> SharedString {
        self.face.label.clone()
    }

    pub(crate) fn key_tip(&self, cx: &App) -> Option<KeyTip> {
        self.face.key_tip.map(|tip| tip(cx))
    }

    /// Notes how to close the toast that draws this action.
    pub(crate) fn shown_by(&self, dismiss: impl Fn(&mut Window, &mut App) + 'static) {
        let mut held = self.face.dismiss.borrow_mut();
        if held.is_none() {
            *held = Some(Rc::new(dismiss));
        }
    }

    /// Closes the toast and, once no view is being updated, runs the action if it still
    /// applies. It is marked used first, so a second use from anywhere finds nothing to run.
    pub(crate) fn perform(&self, window: &mut Window, cx: &mut App) {
        let work = self.take();
        let dismiss = self.face.dismiss.borrow().clone();
        if let Some(dismiss) = dismiss {
            dismiss(window, cx);
        }
        changed(cx);
        let Some(work) = work else {
            return;
        };
        let rearm = Rearm {
            face: Rc::clone(&self.face),
            slot: Rc::downgrade(&self.slot),
            work: work.clone(),
        };
        window.defer(cx, move |window, cx| {
            if (work.applies)(cx) {
                (work.run)(window, cx, rearm);
            } else if rearm.face.once {
                rearm.face.state.set(ActionState::Gone);
                changed(cx);
            }
        });
    }

    // What to run, if it can still run; one that runs once gives up its hold.
    fn take(&self) -> Option<Work> {
        if self.face.state.get() != ActionState::Ready {
            return None;
        }
        if !self.face.once {
            return self.slot.borrow().clone();
        }
        self.face.state.set(ActionState::Used);
        self.slot.borrow_mut().take()
    }
}

impl Face {
    // Ends the action for good with its collection, dropping what `slot` holds.
    fn close(&self, slot: &Slot) {
        self.closed.set(true);
        slot.borrow_mut().take();
        if self.state.get() == ActionState::Ready {
            self.state.set(ActionState::Gone);
        }
    }

    fn owned_by(&self, root: &Path, generation: u64) -> bool {
        (self.owner.as_ref()).is_some_and(|(r, g)| r == root && *g == generation)
    }
}

/// Handed to a running action, which may give itself back when it failed for a passing reason.
pub struct Rearm {
    face: Rc<Face>,
    slot: Weak<Slot>,
    work: Work,
}

impl Rearm {
    /// Makes the action ready again, unless its collection closed or nothing offers it now.
    pub fn again(self, cx: &mut App) {
        let slot = self.slot.upgrade().filter(|_| !self.face.closed.get());
        match slot {
            Some(slot) => {
                *slot.borrow_mut() = Some(self.work);
                self.face.state.set(ActionState::Ready);
            }
            None => self.face.state.set(ActionState::Gone),
        }
        changed(cx);
    }
}

// A row's hold on what its action would run: an older notice's action lives only as long as
// its toast.
enum Hold {
    Kept(Rc<Slot>),
    LetGo(Weak<Slot>),
}

/// An action as the log keeps it.
pub struct LoggedAction {
    face: Rc<Face>,
    hold: Hold,
}

impl LoggedAction {
    /// The id of its button.
    pub fn id(&self) -> &'static str {
        self.face.id
    }

    /// The words on its button.
    pub fn label(&self) -> SharedString {
        self.face.label.clone()
    }

    /// The tooltip naming its key, if it has one.
    pub fn key_tip(&self, cx: &App) -> Option<KeyTip> {
        self.face.key_tip.map(|tip| tip(cx))
    }

    /// What it can do now. It reads the app, so it is asked while nothing is being updated.
    pub fn state(&self, cx: &App) -> ActionState {
        let now = self.face.state.get();
        if now != ActionState::Ready {
            return now;
        }
        let work = self.slot().and_then(|slot| slot.borrow().clone());
        match work {
            Some(work) if (work.applies)(cx) => ActionState::Ready,
            _ => ActionState::Gone,
        }
    }

    fn slot(&self) -> Option<Rc<Slot>> {
        match &self.hold {
            Hold::Kept(slot) => Some(Rc::clone(slot)),
            Hold::LetGo(slot) => slot.upgrade(),
        }
    }

    fn let_go(&mut self) {
        if let Hold::Kept(slot) = &self.hold {
            self.hold = Hold::LetGo(Rc::downgrade(slot));
        }
    }
}

/// One notice.
pub struct NoticeRecord {
    /// Its number, unique in the session.
    pub id: u64,
    /// When it was last shown.
    pub at: SystemTime,
    /// How bad its news is; `None` for a neutral notice.
    pub kind: Option<ToastKind>,
    /// Its text as the toast showed it, cut at [`TEXT_CAP`].
    pub text: SharedString,
    /// How many times in a row it was shown.
    pub repeats: u32,
    /// What its toast offered, the main action first.
    pub actions: Vec<LoggedAction>,
    cut: bool,
}

/// The notices shown lately.
#[derive(Default)]
pub struct NoticeLog {
    records: VecDeque<NoticeRecord>,
    shown: u64,
    // Every action a toast or a row still offers, so a close reaches one whose row is gone.
    live: Vec<(Rc<Face>, Weak<Slot>)>,
    // The collection instances that closed, for a notice that lands after its own did.
    closed: Vec<(PathBuf, u64)>,
}

struct Shown(Entity<NoticeLog>);
impl Global for Shown {}

impl NoticeLog {
    /// Every kept notice, newest first.
    pub fn records(&self) -> impl Iterator<Item = &NoticeRecord> {
        self.records.iter()
    }

    /// Forgets every notice. A toast still showing keeps working.
    pub fn clear(&mut self, cx: &mut Context<Self>) {
        self.records.clear();
        cx.notify();
    }

    fn push(&mut self, text: SharedString, kind: Option<ToastKind>, actions: &[SharedAction]) {
        self.live.retain(|(_, slot)| slot.strong_count() > 0);
        for SharedAction { face, slot } in actions {
            if self.closed.iter().any(|(r, g)| face.owned_by(r, *g)) {
                face.close(slot);
            }
            self.live.push((Rc::clone(face), Rc::downgrade(slot)));
        }
        let (text, cut) = cut_text(text);
        let at = SystemTime::now();
        // Two cut texts may differ in what was cut, so they never count as one notice.
        if let Some(last) = self.records.front_mut()
            && actions.is_empty()
            && last.actions.is_empty()
            && !(cut || last.cut)
            && (last.kind, &last.text) == (kind, &text)
        {
            last.repeats += 1;
            last.at = at;
            return;
        }
        self.shown += 1;
        let actions = (actions.iter())
            .map(|a| LoggedAction {
                face: Rc::clone(&a.face),
                hold: Hold::Kept(Rc::clone(&a.slot)),
            })
            .collect();
        self.records.push_front(NoticeRecord {
            id: self.shown,
            at,
            kind,
            text,
            repeats: 1,
            actions,
            cut,
        });
        self.trim();
    }

    // Drops the oldest notices past the caps, then the actions of all but the newest that
    // have any.
    fn trim(&mut self) {
        self.records.truncate(RECORD_CAP);
        let mut bytes: usize = self.records.iter().map(|r| r.text.len()).sum();
        while bytes > TOTAL_TEXT_CAP {
            bytes -= self.records.pop_back().map_or(bytes, |r| r.text.len());
        }
        let acting = self.records.iter_mut().filter(|r| !r.actions.is_empty());
        for action in acting.skip(ACTION_CAP).flat_map(|r| &mut r.actions) {
            action.let_go();
        }
    }
}

// `text` within `TEXT_CAP`, marked when it was cut, and whether it was.
fn cut_text(text: SharedString) -> (SharedString, bool) {
    if text.len() <= TEXT_CAP {
        return (text, false);
    }
    let end = text.floor_char_boundary(TEXT_CAP - CUT_MARK.len());
    (format!("{}{CUT_MARK}", &text[..end]).into(), true)
}

/// The app's notice log.
pub fn log(cx: &mut App) -> Entity<NoticeLog> {
    if let Some(shown) = cx.try_global::<Shown>() {
        return shown.0.clone();
    }
    let log = cx.new(|_| NoticeLog::default());
    cx.set_global(Shown(log.clone()));
    log
}

// Redraws whatever shows the log, since an action changed without it.
fn changed(cx: &mut App) {
    log(cx).update(cx, |_, cx| cx.notify());
}

/// Keeps a notice that is being shown. It runs inside other views' updates, so it never asks
/// whether an action applies.
pub(crate) fn record(
    text: SharedString,
    kind: Option<ToastKind>,
    actions: &[SharedAction],
    cx: &mut App,
) {
    log(cx).update(cx, |log, cx| {
        log.push(text, kind, actions);
        cx.notify();
    });
}

/// Ends every action of the closed `generation` of the collection at `root`, dropping what
/// each holds; the notices stay.
pub(crate) fn collection_closed(root: &Path, generation: u64, cx: &mut App) {
    log(cx).update(cx, |log, cx| {
        for (face, slot) in log
            .live
            .iter()
            .filter(|(f, _)| f.owned_by(root, generation))
        {
            match slot.upgrade() {
                Some(slot) => face.close(&slot),
                None => face.closed.set(true),
            }
        }
        log.closed.push((root.to_path_buf(), generation));
        cx.notify();
    });
}

/// Runs the action `action` of the notice `record`, closing its toast. Nothing happens when
/// either is gone, or the action was used or no longer applies.
pub fn run(record: u64, action: &str, window: &mut Window, cx: &mut App) {
    let log = log(cx).read(cx);
    let found = (log.records().find(|r| r.id == record))
        .and_then(|r| r.actions.iter().find(|a| a.id() == action))
        .and_then(|a| {
            Some(SharedAction {
                face: Rc::clone(&a.face),
                slot: a.slot()?,
            })
        });
    if let Some(action) = found {
        action.perform(window, cx);
    }
}
