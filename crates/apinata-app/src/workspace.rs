//! The open collections of the window: opening, closing and restoring them, the only path
//! that sends them commands, and the session's open and recent lists.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::SystemTime;

use apinata_core::import::{
    ImportReport, ImportedEnvironment, ImportedRequest, add_global_environment,
};
use apinata_core::team::{
    Block, ConflictCopies, EventsConfig, EventsEnd, Identity, Replaced, Role, TeamAuth, TeamConfig,
    TeamNotice, TeamState, TeamStatus, TeamSync, follow_events,
};
use apinata_core::{
    CommitError, DiscardError, DotenvGit, DraftSnapshot, EnvOverlay, EnvVariable, GIT_TIMEOUT,
    GitError, GitOptions, GitState, GlobalEnvironments, IdentityScope, ItemPath, OpenError,
    PullRange, RequestKind, RuntimeVars, ScriptPhase, SecretName, SecretRenames, SecretStore,
    StageState, Staged, SubmoduleNotes, WorkspaceFile, collection_status_with, commit, discard,
    ignore_dotenv, init_repo, is_workspace_dir, set_identity, stage, undo_discard, unstage,
};
use gpui_kit::{App, AppContext, Context, Entity, EventEmitter, SharedString, Subscription, Task};

use crate::actor::Faults;
use crate::applog::{self, Area};
use crate::busy::{BusyState, BusyTracker};
use crate::closing::{Unsaved, dirty_targets, target_name};
use crate::command::{Command, Field, Notice, NoticeKind, Target, TreeOp};
use crate::draft_store;
use crate::git_status::{
    GitChanges, RefreshGate, after_refresh, commit_failure_text, staged_change_note,
};
use crate::history_key::new_history_key;
use crate::last_response::{StoreOp, enqueue};
use crate::mock_server::{self, MockServers, MockState};
use crate::model::CollectionModel;
use crate::persisted::Persisted;
use crate::prompt_vars::PromptMemory;
use crate::session::{
    SavedExample, SavedExampleTab, SavedPanel, SavedPanelKind, SavedTab, Session,
};
use crate::snapshot::{
    CollectionSnapshot, ConfigView, Content, DiskState, LoadErrorKind, RequestView, RowKind,
    Waiting,
};
use crate::tabs::{TabEntry, TabId, TabKind, Tabs};
use crate::team_renames::RenameRows;
use crate::team_text::clash_text;
use crate::watch::rules::{WatchMsg, translate};
use crate::watch::set::{EventHandler, Watch, WatchError, WatchFactory};
use crate::watch::watcher::CollectionWatcher;

/// What happened to the workspace's collections.
#[derive(Debug, Clone, PartialEq)]
pub enum WorkspaceEvent {
    /// The collection at this root delivered its first snapshot.
    Opened(PathBuf),
    /// The collection at `root` could not be opened and was dropped.
    OpenFailed {
        /// The root that failed.
        root: PathBuf,
        /// Why, for an error dialog.
        message: String,
    },
    /// The folder at `root` is empty, so a collection could be created there; it was dropped.
    EmptyFolder {
        /// The empty folder.
        root: PathBuf,
    },
    /// The collection at `root` is in the legacy .bru format and was dropped unopened.
    LegacyFormat {
        /// The legacy root.
        root: PathBuf,
    },
    /// The actor of the collection at `root` reported these notices, each exactly once.
    Notices {
        /// The collection's root.
        root: PathBuf,
        /// The notices, in command order.
        notices: Vec<Notice>,
        /// The open generation that reported them; see [`CollectionEntry::generation`].
        generation: u64,
    },
    /// Every notice of `root` up to command `acked` has been delivered; emitted after each
    /// snapshot, so editors drop their bookkeeping of those commands here and never sooner.
    Delivered {
        /// The collection's root.
        root: PathBuf,
        /// The snapshot's acknowledged command id.
        acked: u64,
        /// The open generation the snapshot belongs to.
        generation: u64,
    },
    /// Request or folder settings tabs of `root` closed because their items vanished from the
    /// collection.
    TabsClosed {
        /// The collection's root.
        root: PathBuf,
        /// The items whose tabs closed, in tab order.
        items: Vec<ItemPath>,
        /// How many tabs closed; a runner tab holds several items, so this can be fewer.
        tabs: usize,
    },
    /// A draft opened as the active tab with this id; its editor should take focus.
    DraftOpened(TabId),
    /// Members of the run-selection or folder runner tab with this id left or came back, so
    /// its list is stale.
    SelectionChanged(TabId),
    /// The breadcrumb asked for this request of `root` to be renamed, through the sidebar's
    /// rename so Undo in sidebar covers it.
    RenameItem {
        /// The collection's root.
        root: PathBuf,
        /// The request to rename.
        item: ItemPath,
        /// The typed name, trimmed and checked against its siblings.
        name: String,
    },
    /// A broken file's tab asked for this file of `root` to be deleted, through the sidebar's
    /// delete so it goes to the trash with the usual Undo.
    DeleteItem {
        /// The collection's root.
        root: PathBuf,
        /// The file to delete.
        item: ItemPath,
    },
    /// The breadcrumb asked to show this folder of `root` in the sidebar.
    RevealFolder {
        /// The collection's root.
        root: PathBuf,
        /// The folder to reveal.
        folder: ItemPath,
    },
    /// The shared request split ratio changed, so every open editor should lay out again.
    SplitRatio,
    /// A Revert of `target` of `root` was just sent, from anywhere; editors drop typing and
    /// choices shown but never sent for it before any later input can store them.
    Reverted {
        /// The collection's root.
        root: PathBuf,
        /// The file reverted.
        target: Target,
    },
    /// Opening a folder as a reference workspace failed or skipped something; the text says what.
    FolderNotice(String),
    /// Opening the collection at `root` added `.env` to its `.gitignore`, or found `.env`
    /// tracked by git; the text says which, in one line.
    DotenvNotice {
        /// The collection's root.
        root: PathBuf,
        /// What happened, for a notice.
        message: String,
    },
    /// The mock server of the collection at `root` did not start, so its toggle is off.
    MockFailed {
        /// The collection's root.
        root: PathBuf,
        /// Why, for display.
        message: String,
    },
    /// A reload or start of the mock of the collection at `root` dropped the chosen fault
    /// scenario, so the server now runs without one.
    MockScenarioCleared {
        /// The collection's root.
        root: PathBuf,
        /// Core's warning, for a notice.
        message: String,
    },
    /// The mock server of the collection at `root` found port `from` in use and runs on `to`.
    MockMoved {
        /// The collection's root.
        root: PathBuf,
        /// The remembered port it could not bind.
        from: u16,
        /// The port it runs on instead.
        to: u16,
    },
    /// The team sync loop of the collection at `root` reported a new status.
    TeamStatus {
        /// The collection's root.
        root: PathBuf,
    },
    /// A pull that reached the collection at `root` outside team mode left stored secrets under
    /// renamed variables; its rows are in [`Workspace::secret_renames`].
    SecretRenames {
        /// The collection's root.
        root: PathBuf,
    },
    /// The team sync loop of the collection at `root` became blocked, or blocked differently.
    TeamProblem {
        /// The collection's root.
        root: PathBuf,
    },
    /// The team of the collection at `root` replaced its history, and files here changed with it.
    TeamReplaced {
        /// The collection's root.
        root: PathBuf,
    },
    /// Team sync of the collection at `root` leaves these folders out, since each is a repository
    /// of its own, and nobody was told yet in this run of the app.
    TeamLeftOut {
        /// The collection's root.
        root: PathBuf,
        /// As in `TeamStatus::left_out`.
        folders: Vec<String>,
    },
    /// A commit of team sync in the collection at `root` left these submodules out, or took them at a
    /// version that may lack the team's last update, and nobody was told yet in this run of the app.
    TeamSubmodules {
        /// The collection's root.
        root: PathBuf,
        /// As in `TeamStatus::submodules`, with only what is new.
        notes: SubmoduleNotes,
    },
    /// The read-only team collection at `root` refused its first edit or write of this loop,
    /// or a replace, kind conversion or environment import.
    TeamReadOnly {
        /// The collection's root.
        root: PathBuf,
    },
    /// Watching the collection at `root`, or the global directory, stopped; changes on disk
    /// need a manual reload.
    WatchFailed {
        /// The collection's root, or the global directory.
        root: PathBuf,
        /// Why, for display.
        message: String,
    },
}

// Why the global directory is re-read: asked for (opening the editor, the picker) or the
// watcher noticing another program's change.
#[derive(Clone, Copy, PartialEq, Eq)]
enum ReloadCause {
    Asked,
    Watched,
}

/// One change to the global environments, applied by [`Workspace::edit_globals`].
#[non_exhaustive]
#[derive(Clone)]
pub enum GlobalOp {
    /// Create an environment with this name.
    Create(String),
    /// Copy an environment, its stored secret values included, under a fresh name.
    Duplicate(String),
    /// Rename an environment; those extending it follow, and its secrets move.
    Rename {
        /// The current name.
        from: String,
        /// The new name.
        to: String,
    },
    /// Delete an environment and its stored secrets.
    Delete(String),
    /// Make a saved variable secret or plain, moving its value between file and store.
    SetSecret {
        /// The environment.
        name: String,
        /// The variable.
        variable: String,
        /// The requested state.
        secret: bool,
    },
    /// Replace `name`'s variables, save the file, then store each (variable, value) secret.
    Save {
        /// The environment.
        name: String,
        /// Its new variables, in file order.
        variables: Vec<EnvVariable>,
        /// Secret values to store, as (variable, value).
        secrets: Vec<(String, String)>,
    },
    /// Set an environment's colour, `None` clearing it, and save the file.
    SetColor {
        /// The environment.
        name: String,
        /// `#rgb` or `#rrggbb`, or none.
        color: Option<String>,
    },
    /// Remove named orphans of an environment. Warnings become the error text.
    RemoveOrphans {
        /// The environment.
        name: String,
        /// The orphans to remove.
        names: Vec<String>,
    },
    /// Remove named stored secrets of an environment with no file. Warnings become the error
    /// text; refused if the environment has a file again.
    RemoveFileless {
        /// The environment.
        name: String,
        /// The variables to remove.
        names: Vec<String>,
    },
    /// Add an imported environment as a new global one, its secret values stored.
    Import {
        /// The parsed environment.
        env: Box<ImportedEnvironment>,
        /// Receives the import's report once it is written.
        reply: async_channel::Sender<ImportReport>,
    },
}

// Save's secret values are plaintext, so only their variable names are printed.
impl std::fmt::Debug for GlobalOp {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            GlobalOp::Create(name) => f.debug_tuple("Create").field(name).finish(),
            GlobalOp::Rename { from, to } => (f.debug_struct("Rename"))
                .field("from", from)
                .field("to", to)
                .finish(),
            GlobalOp::Duplicate(name) => f.debug_tuple("Duplicate").field(name).finish(),
            GlobalOp::Delete(name) => f.debug_tuple("Delete").field(name).finish(),
            GlobalOp::SetSecret {
                name,
                variable,
                secret,
            } => (f.debug_struct("SetSecret"))
                .field("name", name)
                .field("variable", variable)
                .field("secret", secret)
                .finish(),
            GlobalOp::Save {
                name,
                variables,
                secrets,
            } => {
                let secrets: Vec<&str> = secrets.iter().map(|(v, _)| v.as_str()).collect();
                (f.debug_struct("Save"))
                    .field("name", name)
                    .field("variables", variables)
                    .field("secrets", &secrets)
                    .finish_non_exhaustive()
            }
            GlobalOp::SetColor { name, color } => (f.debug_struct("SetColor"))
                .field("name", name)
                .field("color", color)
                .finish(),
            GlobalOp::RemoveOrphans { name, names } => (f.debug_struct("RemoveOrphans"))
                .field("name", name)
                .field("names", names)
                .finish(),
            GlobalOp::RemoveFileless { name, names } => (f.debug_struct("RemoveFileless"))
                .field("name", name)
                .field("names", names)
                .finish(),
            GlobalOp::Import { env, .. } => (f.debug_struct("Import"))
                .field("name", &env.name)
                .finish_non_exhaustive(),
        }
    }
}

impl GlobalOp {
    // Where the active name goes after this op succeeds: a rename moves it, a delete drops it.
    fn carry(&self, name: Option<String>) -> Option<String> {
        match self {
            GlobalOp::Rename { from, to } if name.as_ref() == Some(from) => Some(to.clone()),
            GlobalOp::Delete(gone) if name.as_ref() == Some(gone) => None,
            _ => name,
        }
    }

    // Applies the op to a fresh open of `dir`, then reopens it so the published set is what
    // the directory now holds; secrets are stored only after the file saved.
    fn apply(&self, dir: PathBuf, store: &dyn SecretStore) -> Result<GlobalEnvironments, String> {
        fn text(e: impl std::fmt::Display) -> String {
            e.to_string()
        }
        let mut globals = GlobalEnvironments::open(&dir).map_err(text)?;
        match self {
            GlobalOp::Create(name) => drop(globals.create_environment(name, store).map_err(text)?),
            GlobalOp::Duplicate(from) => {
                drop(globals.duplicate_environment(from, store).map_err(text)?)
            }
            GlobalOp::Rename { from, to } => {
                drop(globals.rename_environment(from, to, store).map_err(text)?)
            }
            GlobalOp::Delete(name) => drop(globals.delete_environment(name, store).map_err(text)?),
            GlobalOp::SetSecret {
                name,
                variable,
                secret,
            } => drop(
                globals
                    .set_variable_secret(name, variable, *secret, store)
                    .map_err(text)?,
            ),
            GlobalOp::Save {
                name,
                variables,
                secrets,
            } => {
                let Some(env) = globals.environment_mut(name) else {
                    return Err(globals.environment_not_found(name).to_string());
                };
                env.set_variables(variables.clone());
                env.save().map_err(text)?;
                for (variable, value) in secrets {
                    let key = globals.secret_key(name, variable);
                    store.set(&key, value).map_err(text)?;
                }
            }
            GlobalOp::SetColor { name, color } => {
                let Some(env) = globals.environment_mut(name) else {
                    return Err(globals.environment_not_found(name).to_string());
                };
                env.set_color(color.clone());
                env.save().map_err(text)?;
            }
            GlobalOp::RemoveOrphans { name, names } | GlobalOp::RemoveFileless { name, names } => {
                let warnings = match self {
                    GlobalOp::RemoveOrphans { .. } => {
                        globals.remove_orphaned_secrets(name, names, store)
                    }
                    _ => globals.remove_fileless_secrets(name, names, store),
                }
                .map_err(text)?;
                if !warnings.is_empty() {
                    let warnings: Vec<String> = warnings.iter().map(text).collect();
                    return Err(warnings.join("; "));
                }
            }
            GlobalOp::Import { env, reply } => {
                let (_, report) = add_global_environment(&mut globals, env, store).map_err(text)?;
                let _ = reply.try_send(report);
            }
        }
        GlobalEnvironments::open(dir).map_err(text)
    }
}

/// The answer of [`Workspace::global_secrets_to_tidy`]: the orphans, when an environment was
/// named, and the fileless groups.
pub type GlobalTidy = (
    Option<Result<Vec<String>, String>>,
    Result<Vec<crate::orphan_section::FilelessGroup>, String>,
);

/// One collection the workspace holds open.
pub struct CollectionEntry {
    root: PathBuf,
    model: Entity<CollectionModel>,
    opened: bool,
    busy: bool,
    tracker: BusyTracker,
    recheck: Option<Task<()>>,
    watcher: Option<CollectionWatcher>,
    dirs: BTreeSet<PathBuf>,
    watch_failed: Option<String>,
    pump: Option<Task<()>>,
    env_sent: u64,
    // Git status: the latest state, the one-run gate, finished runs, and the largest write
    // command whose reply should refresh it.
    git: Option<Arc<GitChanges>>,
    git_gate: RefreshGate,
    git_runs: u64,
    git_write: Option<u64>,
    // Whether the last status found no repository and no `.git` at the root, so a new one may
    // be made there.
    init_offered: bool,
    // Whether this open has made sure git ignores `.env`; checked once, so a rule taken out by
    // hand stays out.
    dotenv_checked: bool,
    // Unique per open in the session, so it tells this entry from a reopened one.
    generation: u64,
    team: Option<Team>,
    // The clashes being settled, by path; each channel closes once the disk work is done. Kept
    // here, not in `team`, which a restart of the loop replaces.
    settling: BTreeMap<String, async_channel::Receiver<()>>,
    // What the watcher asked for while the team loop was rewriting the tree.
    held: Option<HeldReload>,
    // The secret rename rows the last ask found, until the range they answer is cleared.
    renames: Option<RenameRows>,
    // The last HEAD seen, so a move forward from it reads as a pull; the one-run gate of that
    // check, the checks finished, and the switch count and adopt mark that keep the app's own
    // branch switches from reading as pulls.
    seen_head: Option<String>,
    head_gate: RefreshGate,
    pull_checks: u64,
    switches: u64,
    adopt_head: bool,
    _observer: Subscription,
}

/// What holds a collection read-only while git rewrites its files.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Hold {
    // A branch switch: the HEAD it lands on is the app's own.
    Switch,
    // A pull: its new HEAD is someone else's work, and watcher reloads wait for it.
    Pull,
}

/// Why rename rows are asked for: a pull outside team mode widens and announces them, anything
/// else refreshes them quietly.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Ask {
    Pull,
    Refresh,
}

/// Git for the collections that open before [`Workspace::set_git`].
pub struct StartGit(pub GitOptions);

impl gpui_kit::Global for StartGit {}

/// Watcher requests held back while a team pull rewrites the tree, so a half-merged file never
/// reaches the snapshot; an empty one still owes a git refresh.
#[derive(Default)]
struct HeldReload {
    paths: BTreeSet<PathBuf>,
    all: bool,
}

/// What kind of team clash the editor cannot settle on its own.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ClashKind {
    /// A conflict copy of a file the editor cannot open as a request draft.
    Copy,
    /// A file deleted here and changed by a teammate; their file came back.
    DeletedLocally,
}

/// One clash of a team collection, at `rel` under its root.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Clash {
    /// The `/`-separated path under the collection root.
    pub rel: String,
    /// What clashed.
    pub kind: ClashKind,
}

/// How the user settles a [`Clash`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ClashAnswer {
    /// Put the local side in place.
    UseMine,
    /// Keep the teammate's file and drop the local side.
    KeepTheirs,
    /// Delete the file again.
    DeleteAgain,
    /// Delete the file with no trash, once the user confirmed it.
    DeleteWithoutTrash,
}

/// A collection's team sync loop, the status it last reported, and the tasks that feed it.
struct Team {
    sync: Arc<TeamSync>,
    copies: ConflictCopies,
    status: TeamStatus,
    role: Role,
    // A pending `()` after an events connect, for whoever re-reads the role then; the sender
    // stays here so a renewed events stream signals the same receiver.
    connects: async_channel::Receiver<()>,
    connected: async_channel::Sender<()>,
    // A caller's task that lives exactly as long as this loop.
    watch: Option<Task<()>>,
    // Copies the actor could not open as drafts, and the unsettled conflicted local deletes
    // read from the marks beside the copies.
    unplaced: BTreeSet<String>,
    deleted: BTreeSet<String>,
    // The clashes as last checked against the disk; renders read this, never the files.
    clashes: Vec<Clash>,
    // Whether a refused edit already raised the read-only notice for this loop.
    told_read_only: bool,
    // The replaced history last announced, and whether the window is closing, when nobody would see
    // a notice; the next start tells it then.
    told: Option<Replaced>,
    closing: bool,
    // The block last announced, kept through the retries that pass back into it.
    problem: Option<Block>,
    // A pull landed since the last rename ask, so the next settled status asks again.
    ask_renames: bool,
    _pump: Task<()>,
    _events: Option<Task<Result<(), crate::tokio_bridge::JoinError>>>,
}

impl CollectionEntry {
    // Whether its first snapshot has landed, so it counts as open.
    pub(crate) fn opened(&self) -> bool {
        self.opened
    }

    /// The collection's absolute root.
    pub fn root(&self) -> &Path {
        &self.root
    }

    /// Whether the collection's actor has stalled on pending commands.
    pub fn busy(&self) -> bool {
        self.busy
    }

    /// Whether a panic stopped the collection's actor, so every command to it fails.
    pub fn stopped(&self, cx: &App) -> bool {
        self.model.read(cx).stopped()
    }

    /// The open generation: unique for every open of a collection in this session, so
    /// state kept for one instance is never taken for a reopened one's.
    pub fn generation(&self) -> u64 {
        self.generation
    }
}

/// A pending request to show an environment with a new variable row.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EnvIntent {
    /// The environment to select; `None` with `create`.
    pub select: Option<String>,
    /// The variable to add, or to focus when the environment already has it.
    pub add_var: String,
    /// The collection has no environment: start naming a new one first.
    pub create: bool,
}

// A root's kept drafts reopening: those still to answer, the wanted draft's history key, the
// saved active tab and the tab active when they were sent, which picks the active tab at the end.
struct Restoring {
    pending: usize,
    active_draft: Option<String>,
    saved_active: Option<TabId>,
    at_send: Option<TabId>,
}

/// A tab a delete into the trash closed: what it showed, where it stood and how.
struct TrashedTab {
    index: usize,
    kind: TabKind,
    preview: bool,
    pinned: bool,
    active: bool,
}

/// Script texts typed in the app, approved once the write of `command` is confirmed.
struct AwaitedApproval {
    root: PathBuf,
    command: u64,
    // The file the write is meant to leave present; `None` for a draft, whose write is
    // confirmed by the actor's `Moved` notice.
    target: Option<Target>,
    texts: Vec<crate::script_approve::SavedScript>,
}

/// One git write for `Workspace::run_git_write`; the path `"."` stages the collection.
#[derive(Clone, Debug)]
pub enum GitWrite {
    /// Stage these paths, relative to the collection.
    Stage(Vec<PathBuf>),
    /// Unstage these paths, relative to the collection.
    Unstage(Vec<PathBuf>),
    /// Stage the whole collection, then unstage these paths again.
    StageAllBut(Vec<PathBuf>),
    /// Commit what is staged with this message.
    Commit(String),
    /// Throw away the changes to this collection-relative file, its version going to the trash.
    Discard(PathBuf),
    /// Reverse an earlier discard from the trash.
    UndoDiscard(apinata_core::Discarded),
    /// Save git's name and email at `scope`, then commit what is staged with `message`.
    CommitAs {
        /// The author and committer name.
        name: String,
        /// The author and committer email.
        email: String,
        /// Where git keeps them.
        scope: IdentityScope,
        /// The commit message.
        message: String,
    },
    /// Make the collection, outside any repository, a new repository with `.env` ignored.
    Init,
}

/// How a git write ended.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum GitWriteDone {
    /// A stage, unstage or undone discard went through.
    Done,
    /// The stage went through, with something to say about it.
    LeftOut {
        /// These collection-relative files still have a conflict and were left out.
        conflicts: Vec<PathBuf>,
        /// Names the submodules left out and says what to do, and those staged at a version that may
        /// lack the team's last update.
        submodules: Option<String>,
    },
    /// The file's changes were discarded; what an undo needs to bring them back.
    Discarded(apinata_core::Discarded),
    /// The commit landed.
    Committed {
        /// The abbreviated id of the new commit.
        short_id: String,
        /// The commit's subject line.
        subject: String,
    },
    /// The write was refused or failed; the text is shown to the user as is.
    Failed(String),
    /// Git has no name and email to commit with; nothing ran.
    NeedsIdentity,
    /// The name or email was not saved, so nothing was committed; the reason, in plain words.
    IdentityRefused(String),
}

// What a notice said about a folder or submodule of a team collection.
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
enum Told {
    // A repository of its own, left out.
    Repository,
    // A submodule left out.
    LeftOut,
    // A submodule committed at a version that may lack the team's last update.
    Behind,
}

// How a stage ended, with the conflicted files and the submodules to tell about. Once staged, a
// submodule is no move of the person's anymore, so no later commit would say what it may lack.
fn staged_done(staged: Result<Staged, GitError>) -> GitWriteDone {
    match staged {
        Ok(done) => {
            let notes = &done.submodules;
            let texts = [notes.left_out_text(), notes.staged_behind_text()];
            let texts: Vec<String> = texts.into_iter().flatten().collect();
            let submodules = (!texts.is_empty()).then(|| texts.join(" "));
            match (done.conflicts, submodules) {
                (conflicts, None) if conflicts.is_empty() => GitWriteDone::Done,
                (conflicts, submodules) => GitWriteDone::LeftOut {
                    conflicts,
                    submodules,
                },
            }
        }
        Err(e) => GitWriteDone::Failed(e.to_string()),
    }
}

// A workspace folder opened read-only: the collections it listed, its environments, and the
// one of them that is active as the global. The active name is never persisted.
struct ReferenceWorkspace {
    name: String,
    dir: PathBuf,
    roots: Vec<PathBuf>,
    envs: Option<Arc<GlobalEnvironments>>,
    active: Option<String>,
}

const WORKSPACE_SUFFIX: &str = " (workspace)";

/// A trash that is never there: the default of a workspace given none, so deletes ask first
/// and are permanent.
#[derive(Debug, Default)]
pub struct NoTrash;

impl apinata_core::Trash for NoTrash {
    fn available(&self) -> bool {
        false
    }

    fn trash(
        &self,
        _: &std::path::Path,
    ) -> Result<apinata_core::TrashHandle, apinata_core::TrashError> {
        Err(apinata_core::TrashError::Unavailable(
            "no trash is configured".into(),
        ))
    }

    fn restore(&self, _: &apinata_core::TrashHandle) -> Result<(), apinata_core::TrashError> {
        Err(apinata_core::TrashError::Unavailable(
            "no trash is configured".into(),
        ))
    }
}

// A draft of `from`, shown in `tab`, that the collection at `target` wrote as `saved`.
struct CrossWritten {
    from: PathBuf,
    draft: ItemPath,
    tab: TabId,
    target: PathBuf,
    saved: ItemPath,
}

/// The window's open collections and its session.
pub struct Workspace {
    store: Arc<dyn SecretStore>,
    // Where deleted items go; none by default, so a delete asks and is permanent.
    trash: Arc<dyn apinata_core::Trash>,
    open_faults: Faults,
    // The collection the user just opened, which the shell reveals once its first snapshot lands.
    reveal_pending: Option<PathBuf>,
    // Bound folders whose team resume is asking the server, so a second trigger starts no
    // second loop.
    team_resumes: HashSet<PathBuf>,
    // In-flight resumes a sign-in overtook; each resumes again once it lands.
    team_reruns: HashSet<PathBuf>,
    // Loops of closed collections still pushing, so a reopen waits for them and a quit too.
    team_closing: HashMap<PathBuf, Arc<TeamSync>>,
    // What was told of each collection's repositories and submodules in this run of the app. Not
    // kept in `Team`, which a new sign-in or role replaces.
    told_left_out: HashSet<(PathBuf, String, Told)>,
    session: Entity<Persisted<Session>>,
    collections: Vec<CollectionEntry>,
    tabs: Tabs,
    factory: Option<WatchFactory>,
    // `CreateDraft` commands sent by `new_draft`, by root and command id, awaiting `Created`;
    // ids restart with each actor, so a closed root's entries are dropped.
    drafts: HashSet<(PathBuf, u64)>,
    // Reopened drafts among `drafts`: the history key and kept send their tab takes on open.
    draft_keys: HashMap<(PathBuf, u64), (ItemPath, Option<u64>)>,
    // Saved drafts by root and old history key, to the file they became, so a send that was
    // in flight at the save is kept under the saved request.
    saved_drafts: HashMap<(PathBuf, ItemPath), ItemPath>,
    // Saves of a draft into another collection, by target root and command id, to the source
    // root, draft and tab; the target's `Created` notice finishes the move.
    cross_saves: HashMap<(PathBuf, u64), (PathBuf, ItemPath, TabId)>,
    /// Cross saves that were written, until the source has applied what was still sent to it.
    cross_written: Vec<CrossWritten>,
    // Per open run-selection tab, the members already missing after the last prune, so a
    // close only weighs the members that leave in its own delivery.
    selection_gone: HashMap<TabId, HashSet<ItemPath>>,
    // Per open runner or run-selection tab, what its plan lists after the last prune of its
    // root, so a request that leaves, returns, or changes a shown field re-plans the list.
    runner_members: HashMap<TabId, RunnerRecord>,
    // Per collection root, the requests a runner's checkboxes leave out. Kept for the app's
    // lifetime only, and as exclusions so a request added later starts checked.
    run_unchecked: HashMap<PathBuf, HashSet<ItemPath>>,
    // Typed script texts waiting for the write they ride on to be confirmed.
    awaiting: Vec<AwaitedApproval>,
    // Imports among `drafts`: applied to the draft once it is created.
    draft_imports: HashMap<(PathBuf, u64), ImportedRequest>,
    // Kept sends a reopened draft's editor shows once it is built.
    kept_views: HashMap<TabId, u64>,
    // The tab a root's restore activated from its saved active tab, which a later root's
    // restore leaves active.
    restored_active: Option<TabId>,
    // Roots whose kept drafts are reopening, until the last one answers.
    restoring: HashMap<PathBuf, Restoring>,
    // The `CreateDraftFrom` commands a restore sent, by root and command id, with the file slot
    // of the kept draft each reopens.
    restore_ids: HashMap<(PathBuf, u64), u32>,
    // Commands of a sidebar batch, by root and id, whose notices the batch summarises instead
    // of the shell toasting each one.
    batched: HashSet<(PathBuf, u64)>,
    // The tabs each delete into the trash closed, by root and trash ticket, so restoring
    // that ticket puts them back; `restores` maps a sent Restore's command id to its ticket.
    trashed_tabs: HashMap<(PathBuf, u64), Vec<TrashedTab>>,
    restores: HashMap<(PathBuf, u64), u64>,
    // The global environments directory, its latest loaded snapshot and the active name.
    global_dir: Option<PathBuf>,
    // The hidden scratch collection's directory, once the app names it.
    scratch_dir: Option<PathBuf>,
    globals: Option<Arc<GlobalEnvironments>>,
    selected_global: Option<String>,
    // Bumped by every load and edit; a load result older than this is dropped.
    global_gen: u64,
    // Whether a load has succeeded, which is when the session's saved global applies.
    global_loaded: bool,
    // Set when a directory is named and cleared once a load or edit of it reports back, so
    // secret checks never run against another directory's environments.
    global_pending: bool,
    // Edits waiting for the one drain task, which runs them in order while `global_draining`;
    // each carries where its outcome goes.
    global_queue: VecDeque<(GlobalOp, async_channel::Sender<Result<(), String>>)>,
    global_draining: bool,
    // A reload asked for while edits drain; it runs once the queue empties, so its read
    // never precedes an edit's write.
    global_reload_waiting: Option<ReloadCause>,
    // Whether the latest published global snapshot came from the directory's watcher.
    globals_watched: bool,
    global_error: Option<String>,
    // The watch on the global directory and the task reloading it after each batch.
    global_watch: Option<(Box<dyn Watch>, Task<()>)>,
    // The reference workspace opened last, read-only, whose environments join the picker.
    reference: Option<ReferenceWorkspace>,
    // Counts the commands that change a document's content, so autosave can tell an edit
    // from a save, reload or conflict.
    edit_generation: u64,
    // The edit generation of the last edit sent for each target, by absolute root.
    edited: HashMap<(PathBuf, Target), u64>,
    // How git runs for status, `None` while git is off.
    git_options: Option<GitOptions>,
    // Roots a branch switch or pull holds read-only: edits and writes to them are refused.
    switching: BTreeMap<PathBuf, Hold>,
    // The next open generation; see `CollectionEntry::generation`.
    generations: u64,
    // The request pane's share of every opened split in this window; in memory only.
    split_ratio: f32,
    // The script phase last chosen per request, by absolute root and item; in memory only.
    script_sides: HashMap<(PathBuf, ItemPath), ScriptPhase>,
    // "Add to environment" requests waiting for an environment editor, by absolute root.
    env_intents: HashMap<PathBuf, EnvIntent>,
    // Each collection's mock server, stopped when its collection closes.
    mocks: MockServers,
}

impl EventEmitter<WorkspaceEvent> for Workspace {}

impl Workspace {
    /// An empty workspace that reads secrets from `store` and records roots in `session`.
    pub fn new(
        store: Arc<dyn SecretStore>,
        session: Entity<Persisted<Session>>,
        _cx: &mut Context<Self>,
    ) -> Self {
        Workspace {
            store,
            trash: Arc::new(NoTrash),
            open_faults: Faults::default(),
            reveal_pending: None,
            team_resumes: HashSet::new(),
            team_reruns: HashSet::new(),
            team_closing: HashMap::new(),
            told_left_out: HashSet::new(),
            session,
            collections: Vec::new(),
            tabs: Tabs::new(),
            factory: None,
            drafts: HashSet::new(),
            draft_imports: HashMap::new(),
            draft_keys: HashMap::new(),
            saved_drafts: HashMap::new(),
            cross_saves: HashMap::new(),
            cross_written: Vec::new(),
            selection_gone: HashMap::new(),
            runner_members: HashMap::new(),
            run_unchecked: HashMap::new(),
            awaiting: Vec::new(),
            kept_views: HashMap::new(),
            restored_active: None,
            restoring: HashMap::new(),
            restore_ids: HashMap::new(),
            batched: HashSet::new(),
            trashed_tabs: HashMap::new(),
            restores: HashMap::new(),
            global_dir: None,
            scratch_dir: None,
            globals: None,
            selected_global: None,
            global_gen: 0,
            global_loaded: false,
            global_pending: false,
            global_queue: VecDeque::new(),
            global_draining: false,
            global_reload_waiting: None,
            globals_watched: false,
            global_error: None,
            global_watch: None,
            reference: None,
            edit_generation: 0,
            edited: HashMap::new(),
            git_options: None,
            switching: BTreeMap::new(),
            generations: 0,
            split_ratio: crate::style::DEFAULT_SPLIT_RATIO,
            script_sides: HashMap::new(),
            env_intents: HashMap::new(),
            mocks: MockServers::default(),
        }
    }

    /// The request pane's share of an opened request split, 0.5 until a divider is dragged.
    pub fn split_ratio(&self) -> f32 {
        self.split_ratio
    }

    /// Records a dragged split's request share, clamped to 0.05..=0.95; a NaN is ignored. A
    /// changed ratio emits [`WorkspaceEvent::SplitRatio`] so every open editor redraws.
    pub fn set_split_ratio(&mut self, ratio: f32, cx: &mut Context<Self>) {
        if ratio.is_nan() {
            return;
        }
        let ratio = ratio.clamp(0.05, 0.95);
        if ratio != self.split_ratio {
            self.split_ratio = ratio;
            cx.emit(WorkspaceEvent::SplitRatio);
        }
    }

    /// The script phase last chosen for the request `item` of `root`, if one was.
    pub fn script_side(&self, root: &Path, item: &ItemPath) -> Option<ScriptPhase> {
        self.script_sides
            .get(&(absolute(root), item.clone()))
            .copied()
    }

    /// Records the script phase chosen for the request `item` of `root`.
    pub fn set_script_side(&mut self, root: &Path, item: ItemPath, side: ScriptPhase) {
        self.script_sides.insert((absolute(root), item), side);
    }

    /// Delete into `trash` from now on. Collections opened earlier keep the trash they opened with.
    pub fn set_trash(&mut self, trash: Arc<dyn apinata_core::Trash>) {
        self.open_faults.trash = Some(Arc::clone(&trash));
        self.trash = trash;
    }

    /// Whether a delete can go to a trash with an Undo, rather than being permanent.
    pub fn trash_available(&self) -> bool {
        self.trash.available()
    }

    /// The secret store every collection of this workspace reads and writes.
    pub fn store(&self) -> &Arc<dyn SecretStore> {
        &self.store
    }

    /// The session this workspace records into.
    pub fn session(&self) -> &Entity<Persisted<Session>> {
        &self.session
    }

    /// Whether the runners of the collection at `root` include request `item`; all are
    /// included until unchecked.
    pub fn run_checked(&self, root: &Path, item: &ItemPath) -> bool {
        !self
            .run_unchecked
            .get(root)
            .is_some_and(|set| set.contains(item))
    }

    /// The requests the runners of the collection at `root` leave out.
    pub fn run_unchecked(&self, root: &Path) -> HashSet<ItemPath> {
        self.run_unchecked.get(root).cloned().unwrap_or_default()
    }

    // Moves the runner choice of `from`, or of everything under it when it is a folder, to `to`.
    fn follow_run_move(&mut self, root: &Path, from: &ItemPath, to: &ItemPath) {
        if let Some(set) = self.run_unchecked.get_mut(root) {
            *set = (set.drain())
                .map(|item| crate::stale::rebase(&item, from, to).unwrap_or(item))
                .collect();
        }
    }

    /// Checks or unchecks `items` in the runners of the collection at `root`.
    pub fn set_run_checked(&mut self, root: &Path, items: &[ItemPath], on: bool) {
        let set = self.run_unchecked.entry(root.to_path_buf()).or_default();
        for item in items {
            if on {
                set.remove(item);
            } else {
                set.insert(item.clone());
            }
        }
    }

    /// The open collections, in the order they were opened.
    pub fn collections(&self) -> &[CollectionEntry] {
        &self.collections
    }

    /// Test-only: the actor faults given to collections opened from now on.
    #[doc(hidden)]
    pub fn set_open_faults(&mut self, faults: Faults) {
        self.open_faults = faults;
    }

    /// Opens a folder from the Open collection prompt: a reference workspace when it holds
    /// `workspace.yml` and no `opencollection.yml`, else the collection at `path`.
    pub fn open_path(&mut self, path: PathBuf, cx: &mut Context<Self>) {
        if is_workspace_dir(&path) && !path.join("opencollection.yml").is_file() {
            self.open_reference(path, cx);
        } else {
            self.open(path, cx);
        }
    }

    /// `open_path` for a collection the user asked for: one not open before is marked so the
    /// shell reveals it once it has loaded; see [`Workspace::take_reveal`].
    pub fn open_revealed(&mut self, path: PathBuf, cx: &mut Context<Self>) {
        let root = absolute(&path);
        let was_open = self.entry(&root).is_some();
        self.open_path(path, cx);
        self.reveal_pending = (!was_open && self.entry(&root).is_some()).then_some(root);
    }

    /// Whether `root` is the collection `open_revealed` last opened; true only once.
    pub fn take_reveal(&mut self, root: &Path) -> bool {
        self.reveal_pending
            .take_if(|r| r.as_path() == root)
            .is_some()
    }

    /// Opens each launch root with `open_path`, so a workspace folder works as well as a
    /// collection; roots already open are skipped.
    pub fn open_roots(&mut self, roots: Vec<PathBuf>, cx: &mut Context<Self>) {
        for root in roots {
            self.open_path(root, cx);
        }
    }

    // Opens every listed collection that is a directory and loads the workspace's
    // environments, replacing any reference workspace open before.
    fn open_reference(&mut self, dir: PathBuf, cx: &mut Context<Self>) {
        let file = match WorkspaceFile::open(&dir) {
            Ok(file) => file,
            Err(e) => {
                cx.emit(WorkspaceEvent::FolderNotice(e.to_string()));
                return;
            }
        };
        let mut roots = Vec::new();
        let mut missing = Vec::new();
        for c in file.collections() {
            if c.root().is_dir() {
                roots.push(absolute(c.root()));
            } else {
                missing.push(c.name().to_owned());
            }
        }
        if file.skipped() > 0 {
            missing.push(format!("{} invalid entries", file.skipped()));
        }
        if !missing.is_empty() {
            cx.emit(WorkspaceEvent::FolderNotice(format!(
                "Workspace {} skipped: {}",
                file.name(),
                missing.join(", ")
            )));
        }
        let had_active = self.reference.as_ref().is_some_and(|r| r.active.is_some());
        if roots.is_empty() {
            self.reference = None;
            self.save_workspace(None, cx);
            if had_active {
                self.broadcast_globals(cx);
            }
            cx.emit(WorkspaceEvent::FolderNotice(format!(
                "Workspace {} lists no collection that can be opened",
                file.name()
            )));
            cx.notify();
            return;
        }
        self.reference = Some(ReferenceWorkspace {
            name: file.name().to_owned(),
            dir: absolute(&dir),
            roots: roots.clone(),
            envs: None,
            active: None,
        });
        self.save_workspace(Some(absolute(&dir)), cx);
        if had_active {
            self.broadcast_globals(cx);
        }
        for root in roots {
            self.open(root, cx);
        }
        let key = absolute(&dir);
        let loaded = cx.background_spawn(async move { file.environments() });
        cx.spawn(async move |this, cx| {
            let loaded = loaded.await;
            this.update(cx, |w, cx| w.apply_reference_envs(key, loaded, cx))
        })
        .detach();
        cx.notify();
    }

    // Keeps the loaded environments only while the workspace they came from is still open.
    fn apply_reference_envs(
        &mut self,
        dir: PathBuf,
        loaded: Result<GlobalEnvironments, OpenError>,
        cx: &mut Context<Self>,
    ) {
        let Some(r) = self.reference.as_mut().filter(|r| r.dir == dir) else {
            return;
        };
        match loaded {
            Ok(envs) => r.envs = Some(Arc::new(envs)),
            Err(e) => cx.emit(WorkspaceEvent::FolderNotice(format!(
                "Workspace environments not loaded: {e}"
            ))),
        }
        cx.notify();
    }

    /// The name of the open reference workspace.
    pub fn reference_workspace_name(&self) -> Option<&str> {
        self.reference.as_ref().map(|r| r.name.as_str())
    }

    /// What the global picker lists: the profile names, then `<name> (workspace)` for each
    /// environment of the open reference workspace.
    pub fn global_picker_items(&self) -> Vec<String> {
        let mut items = self.global_environments();
        let envs = self.reference.as_ref().and_then(|r| r.envs.as_ref());
        for e in envs.into_iter().flat_map(|g| g.environments()) {
            items.push(format!("{}{WORKSPACE_SUFFIX}", e.name()));
        }
        items
    }

    /// The picker item of the active global.
    pub fn selected_picker_item(&self) -> Option<String> {
        match self.reference.as_ref().and_then(|r| r.active.as_ref()) {
            Some(name) => Some(format!("{name}{WORKSPACE_SUFFIX}")),
            None => self.selected_global.clone(),
        }
    }

    /// Activates the picker item `item` (a profile name, or `<name> (workspace)`), and
    /// broadcasts it; anything not listed selects none.
    pub fn select_picker_item(&mut self, item: &str, cx: &mut Context<Self>) {
        // A workspace label wins a clash with a profile name, so both stay selectable by
        // their own plain names.
        let workspace = item.strip_suffix(WORKSPACE_SUFFIX).filter(|n| {
            (self.reference.as_ref().and_then(|r| r.envs.as_ref()))
                .is_some_and(|g| g.environment(n).is_some())
        });
        let profile = self.is_global(item).then(|| item.to_owned());
        if let Some(name) = workspace.map(str::to_owned) {
            if let Some(r) = self.reference.as_mut() {
                r.active = Some(name);
            }
            self.broadcast_globals(cx);
            cx.notify();
        } else {
            self.select_global_environment(profile, cx);
        }
    }

    /// Opens the collection at `root`, made absolute; does nothing when it is already open.
    pub fn open(&mut self, root: PathBuf, cx: &mut Context<Self>) {
        let root = absolute(&root);
        if self.entry(&root).is_some() {
            return;
        }
        let at_start = || cx.try_global::<StartGit>().map(|git| git.0.clone());
        let git = self.git_options.clone().or_else(at_start);
        let model = CollectionModel::open_with_git(
            root.clone(),
            Arc::clone(&self.store),
            git,
            self.open_faults.clone(),
            cx,
        );
        // Each instance's events carry its own generation, since a subscriber that looked the
        // root up when the event arrives could find a reopened instance instead.
        let (key, generation) = (root.clone(), self.generations);
        let observer = cx.observe(&model, move |this, model, cx| {
            this.changed(&key, generation, model, cx)
        });
        self.collections.push(CollectionEntry {
            root: root.clone(),
            model,
            opened: false,
            busy: false,
            tracker: BusyTracker::default(),
            recheck: None,
            watcher: None,
            dirs: BTreeSet::new(),
            watch_failed: None,
            pump: None,
            env_sent: 0,
            git: None,
            git_gate: RefreshGate::default(),
            git_runs: 0,
            git_write: None,
            init_offered: false,
            dotenv_checked: false,
            generation,
            team: None,
            settling: BTreeMap::new(),
            held: None,
            renames: None,
            seen_head: None,
            head_gate: RefreshGate::default(),
            pull_checks: 0,
            switches: 0,
            adopt_head: false,
            _observer: observer,
        });
        self.generations += 1;
        if let Some(globals) = self.global_selection() {
            self.send(&root, Command::SetGlobalEnvironment(Some(globals)), cx);
        }
        cx.notify();
    }

    /// Closes the collection at `root`, ending its actor, and drops it from the session's
    /// open list; it stays in recents.
    pub fn close(&mut self, root: &Path, cx: &mut Context<Self>) {
        let root = absolute(root);
        if let Some(generation) = self.generation(&root) {
            crate::notice_log::collection_closed(&root, generation, cx);
        }
        let team = (self.entry_mut(&root))
            .and_then(|e| Some((e.team.take()?, std::mem::take(&mut e.settling))));
        self.collections.retain(|c| c.root != root);
        self.tabs.retain(|e| e.root != root);
        if self.tabs.chosen_root() == Some(root.as_path()) {
            self.tabs.choose_root(None);
        }
        self.edited.retain(|(r, _), _| *r != root);
        self.drafts.retain(|(r, _)| *r != root);
        self.draft_keys.retain(|(r, _), _| *r != root);
        self.saved_drafts.retain(|(r, _), _| *r != root);
        self.awaiting.retain(|a| a.root != root);
        self.cross_saves
            .retain(|(target, _), (from, _, _)| *target != root && *from != root);
        self.cross_written
            .retain(|w| w.from != root && w.target != root);
        self.draft_imports.retain(|(r, _), _| *r != root);
        self.env_intents.remove(&root);
        self.script_sides.retain(|(r, _), _| *r != root);
        self.restoring.remove(&root);
        self.restore_ids.retain(|(r, _), _| *r != root);
        self.batched.retain(|(r, _)| *r != root);
        self.trashed_tabs.retain(|(r, _), _| *r != root);
        self.restores.retain(|(r, _), _| *r != root);
        self.run_unchecked.remove(&root);
        self.mocks.stop(&root, cx);
        let tabs = &self.tabs;
        self.kept_views.retain(|t, _| tabs.get(*t).is_some());
        self.forget_open(&root, cx);
        draft_store::return_root(&root, cx);
        self.release_reference(&root, cx);
        if let Some((team, settling)) = team {
            self.flush_closed(root, team.sync, settling.into_values().collect(), cx);
        }
        cx.notify();
    }

    // A closed collection's loop commits and pushes what it holds before it stops, as a
    // window close does; a reopen in the meantime resumes only once the push is done. Each
    // clash in `settling` reaches the disk first, so its answer is in that commit.
    fn flush_closed(
        &mut self,
        root: PathBuf,
        sync: Arc<TeamSync>,
        settling: Vec<async_channel::Receiver<()>>,
        cx: &mut Context<Self>,
    ) {
        self.team_closing.insert(root.clone(), Arc::clone(&sync));
        let flushed = cx.background_spawn(async move {
            for settled in settling {
                // Nothing is ever sent: this ends when the work drops its side.
                settled.recv().await.ok();
            }
            sync.flush(GIT_TIMEOUT)
        });
        cx.spawn(async move |this, cx| {
            flushed.await;
            let _ = this.update(cx, |w, cx| {
                w.team_closing.remove(&root);
                if w.entry(&root).is_some_and(|e| e.opened && e.team.is_none()) {
                    crate::team_mode::resume(w, &root, cx);
                }
            });
        })
        .detach();
    }

    // A saved typed link allows its address for later sessions, replacing a kept Never on its
    // host. The write is off the main thread; a failure is only logged, and the next session asks.
    fn remember_saved_links(&mut self, root: &Path, notices: &[Notice], cx: &mut Context<Self>) {
        let origins: Vec<apinata_core::DescriptionOrigin> = (notices.iter())
            .filter_map(|n| match &n.kind {
                NoticeKind::ContractLinkSaved { origin } => Some(origin.clone()),
                _ => None,
            })
            .collect();
        if origins.is_empty() {
            return;
        }
        let Some(approvals) = cx
            .try_global::<crate::app::AppState>()
            .map(|s| s.approvals.clone())
        else {
            return;
        };
        let Some(path) = approvals.read(cx).script_trust().map(Path::to_path_buf) else {
            return;
        };
        let root = root.to_path_buf();
        let written = cx.background_spawn(async move {
            apinata_core::ScriptTrust::update(path, |t| {
                for origin in &origins {
                    t.set_contract_fetch_origin(&root, origin, Some(true));
                }
            })
        });
        // The views are told through the approvals, since the collection may close meanwhile.
        cx.spawn(async move |_, cx| match written.await {
            Ok(()) => approvals.update(cx, |a, cx| a.note_contract_answers(cx)),
            Err(e) => {
                let text = format!("the saved description link's address was not kept: {e}");
                applog::report(log::Level::Warn, Area::Files, &text);
            }
        })
        .detach();
    }

    /// Whether the closed collection at `root` still has its team loop pushing.
    pub(crate) fn team_closing(&self, root: &Path) -> bool {
        self.team_closing.contains_key(root)
    }

    // Drops the reference workspace once the last collection it listed is closed.
    fn release_reference(&mut self, root: &Path, cx: &mut Context<Self>) {
        let Some(r) = self.reference.as_mut() else {
            return;
        };
        if !r.roots.iter().any(|x| x == root) {
            return;
        }
        let open = |x: &PathBuf| self.collections.iter().any(|c| &c.root == x);
        if r.roots.iter().any(open) {
            return;
        }
        let was_active = r.active.is_some();
        self.reference = None;
        self.save_workspace(None, cx);
        if was_active {
            self.broadcast_globals(cx);
        }
    }

    /// Marks these command ids of `root` as part of a batch, so the shell leaves their notices
    /// to the batch's summary.
    pub fn track_batch(&mut self, root: &Path, ids: &[u64]) {
        let root = absolute(root);
        self.batched
            .extend(ids.iter().map(|id| (root.clone(), *id)));
    }

    /// Whether `command` of `root` was tracked by `track_batch`; each id answers true once.
    pub fn take_batched(&mut self, root: &Path, command: u64) -> bool {
        self.batched.remove(&(absolute(root), command))
    }

    /// Whether `command` of `root` is tracked by `track_batch`, which leaves it tracked.
    pub fn is_batched(&self, root: &Path, command: u64) -> bool {
        self.batched.contains(&(absolute(root), command))
    }

    /// Reopens the saved workspace folder, then every collection root the session had open.
    /// The workspace goes first so its environments are listed; a folder that no longer opens
    /// drops out of the session. The workspace's environment selection is not restored.
    pub fn restore(&mut self, cx: &mut Context<Self>) {
        let (dirs, roots) = {
            let s = self.session.read(cx).get();
            (s.workspaces.clone(), s.open.clone())
        };
        // Opening a workspace records it again, so only the ones that still open survive.
        self.save_workspace(None, cx);
        let (live, gone): (Vec<PathBuf>, Vec<PathBuf>) =
            dirs.into_iter().partition(|d| is_workspace_dir(d));
        for dir in &gone {
            let why = if dir.is_dir() {
                "no longer has a workspace.yml"
            } else {
                "no longer exists"
            };
            cx.emit(WorkspaceEvent::FolderNotice(format!(
                "Workspace folder {} {why}, so it was not reopened",
                dir.display()
            )));
        }
        // A workspace folder is never a collection root. Under a vanished one only collections
        // still on disk reopen, so the missing ones add no failure on top of the notice.
        let roots: Vec<PathBuf> = roots
            .into_iter()
            .filter(|r| {
                r.join("opencollection.yml").is_file() || !gone.iter().any(|g| r.starts_with(g))
            })
            .filter(|r| !(is_workspace_dir(r) && !r.join("opencollection.yml").is_file()))
            .collect();
        self.session.update(cx, |p, cx| {
            p.update(cx, |s| s.open.retain(|o| roots.contains(o)))
        });
        self.open_roots(live, cx);
        self.open_roots(roots, cx);
        // Unsent drafts of the scratch survive a restart, so it reopens when the store has any.
        let scratch = self.scratch_dir.clone();
        if let Some(scratch) = scratch
            && cx
                .try_global::<draft_store::Drafts>()
                .is_some_and(|d| d.0.read(cx).holds(&scratch))
        {
            self.open_scratch(cx);
        }
    }

    /// Names the directory of the hidden scratch collection; it is not opened until needed.
    pub fn set_scratch_dir(&mut self, dir: PathBuf, cx: &mut Context<Self>) {
        self.scratch_dir = Some(absolute(&dir));
        cx.set_global(crate::script_gate::ScratchDir(absolute(&dir)));
    }

    /// The hidden scratch collection's directory, as `is_scratch` compares it.
    pub fn scratch_dir(&self) -> Option<PathBuf> {
        self.scratch_dir.clone()
    }

    /// Whether `root` is the hidden scratch collection.
    pub fn is_scratch(&self, root: &Path) -> bool {
        self.scratch_dir.as_deref() == Some(absolute(root).as_path())
    }

    /// The open collections the user opened, without the scratch.
    pub fn user_collections(&self) -> Vec<&CollectionEntry> {
        self.collections
            .iter()
            .filter(|c| !self.is_scratch(&c.root))
            .collect()
    }

    /// Whether the session lists a recent collection that is not open now.
    pub fn has_closed_recents(&self, cx: &App) -> bool {
        let open = self.user_collections();
        (self.session.read(cx).get().recent.iter())
            .any(|r| !open.iter().any(|c| c.root.as_path() == r.as_path()))
    }

    /// Creates or repairs the scratch collection and opens it; `None`, with a notice when the
    /// directory could not be made, if no scratch directory is set.
    pub fn open_scratch(&mut self, cx: &mut Context<Self>) -> Option<PathBuf> {
        let dir = self.scratch_dir.clone()?;
        if let Err(message) = crate::scratch::ensure(&dir) {
            cx.emit(WorkspaceEvent::FolderNotice(format!(
                "The scratch pad could not be opened: {message}"
            )));
            return None;
        }
        self.open(dir.clone(), cx);
        Some(dir)
    }

    /// Opens the scratch and asks it for a new untitled draft at its root; `None` when the
    /// scratch could not be opened.
    pub fn new_scratch_request(&mut self, cx: &mut Context<Self>) -> Option<u64> {
        let root = self.open_scratch(cx)?;
        self.new_draft(&root, ItemPath::root(), cx)
    }

    /// Whether the scratch holds a tab or an unsaved draft, which the user would lose.
    pub fn scratch_has_work(&self, cx: &App) -> bool {
        let Some(dir) = &self.scratch_dir else {
            return false;
        };
        self.tabs.entries().iter().any(|t| t.root == *dir)
            || self
                .snapshot(dir, cx)
                .is_some_and(|s| s.content.requests.keys().any(ItemPath::is_draft))
    }

    /// The collections the sidebar lists: the user's, and the scratch only while it holds work.
    pub fn listed_collections(&self, cx: &App) -> Vec<&CollectionEntry> {
        let scratch = self.scratch_has_work(cx);
        (self.collections.iter())
            .filter(|c| scratch || !self.is_scratch(&c.root))
            .collect()
    }

    /// Whether the window shows the welcome state: no user collection and no scratch work.
    pub fn shows_empty_state(&self, cx: &App) -> bool {
        self.user_collections().is_empty() && !self.scratch_has_work(cx)
    }

    // Keeps the session's single workspace folder in step with `self.reference`.
    fn save_workspace(&mut self, dir: Option<PathBuf>, cx: &mut Context<Self>) {
        let want: Vec<PathBuf> = dir.into_iter().collect();
        if self.session.read(cx).get().workspaces == want {
            return;
        }
        self.session
            .update(cx, |p, cx| p.update(cx, |s| s.workspaces = want));
    }

    /// Sends `command` to the collection at `root` and returns its id, or `None` when that
    /// collection is not open or a branch switch holds it read-only.
    pub fn send(&mut self, root: &Path, command: Command, cx: &mut Context<Self>) -> Option<u64> {
        self.send_from(root, command, None, cx)
    }

    /// As [`send`](Self::send), for content built from the snapshot `basis`; see
    /// [`CollectionModel::send_from`].
    pub fn send_from(
        &mut self,
        root: &Path,
        command: Command,
        basis: Option<u64>,
        cx: &mut Context<Self>,
    ) -> Option<u64> {
        let held = matches!(
            command,
            Command::Edit { .. }
                | Command::Env(_)
                | Command::ApplyImport { .. }
                | Command::HoldImportSecrets { .. }
                | Command::Save(_)
                | Command::Overwrite(_)
                | Command::Revert(_)
                | Command::DiscardStale(_)
                | Command::Replace { .. }
                | Command::ConvertKind { .. }
                | Command::UndoConvert { .. }
                | Command::ImportEnvironment { .. }
                | Command::ApplyUpdate { .. }
        ) || match &command {
            // A draft restored as unsaved only adds in-memory work and writes no file, so it
            // may land mid-switch; every other tree change writes files and waits.
            Command::Tree(TreeOp::CreateDraftFrom { unsaved: true, .. }) => false,
            Command::Tree(_) => true,
            _ => false,
        };
        if held && self.is_switching(root) {
            return None;
        }
        // Dropping drafts writes nothing, so a read-only folder still allows it.
        let drops = matches!(
            command,
            Command::Revert(_)
                | Command::DiscardStale(_)
                | Command::Tree(TreeOp::DiscardDraft { .. })
        );
        if held && !drops && self.is_team_read_only(root) {
            let picked = matches!(
                command,
                Command::Replace { .. }
                    | Command::ConvertKind { .. }
                    | Command::ImportEnvironment { .. }
            );
            self.tell_read_only(root, picked, cx);
            return None;
        }
        let model = self.entry(root)?.model.clone();
        let changes_env = matches!(command, Command::SelectEnvironment(_) | Command::Env(_));
        // Discarding held edits counts, so autosave looks again at the target it had skipped.
        let edits = matches!(
            command,
            Command::Edit { .. }
                | Command::Env(_)
                | Command::ApplyImport { .. }
                | Command::DiscardStale(_)
        );
        let writes = matches!(
            command,
            Command::Save(_) | Command::Overwrite(_) | Command::Tree(_)
        );
        let edited = match &command {
            Command::Edit { target, .. } => Some(target.clone()),
            Command::ApplyImport { item, .. } => Some(Target::Request(item.clone())),
            _ => None,
        };
        let reverts = match &command {
            Command::Revert(target) => Some(target.clone()),
            _ => None,
        };
        // A discard counts too: the draft it drops may be all that kept an old value in use.
        let env_written = matches!(
            command,
            Command::Env(_)
                | Command::Save(Target::Environment(_))
                | Command::Overwrite(Target::Environment(_))
                | Command::Revert(Target::Environment(_))
        );
        let ticket_op = match &command {
            Command::Tree(TreeOp::Restore { ticket }) => Some((true, *ticket)),
            Command::Tree(TreeOp::ForgetTrash { ticket }) => Some((false, *ticket)),
            _ => None,
        };
        let id = model.update(cx, |m, _| m.send_from(command, basis));
        // A restore reopens its ticket's tabs once it lands; a forgotten ticket never will.
        match ticket_op {
            Some((true, ticket)) => {
                self.restores.insert((absolute(root), id), ticket);
            }
            Some((false, ticket)) => {
                self.trashed_tabs.remove(&(absolute(root), ticket));
            }
            None => {}
        }
        if writes && let Some(entry) = self.entry_mut(root) {
            entry.git_write = entry.git_write.max(Some(id));
        }
        if edits {
            self.edit_generation += 1;
            if let Some(target) = edited {
                let at = (absolute(root), target);
                self.edited.insert(at, self.edit_generation);
            }
            cx.notify();
        }
        if let Some(target) = reverts {
            let root = absolute(root);
            cx.emit(WorkspaceEvent::Reverted { root, target });
        }
        if changes_env && let Some(entry) = self.entry_mut(root) {
            entry.env_sent = id;
        }
        // The actor runs commands in order, so this ask already sees the environment change.
        if env_written {
            self.ask_secret_renames(root, cx);
        }
        self.check_busy(root, cx);
        Some(id)
    }

    /// Whether the folder at `root` takes no edits now: a branch switch holds it, or the team
    /// has it read-only, which is told as for an edit refused there.
    pub fn refuses_edits(&mut self, root: &Path, cx: &mut Context<Self>) -> bool {
        let locked = self.is_team_read_only(root);
        if locked {
            self.tell_read_only(root, false, cx);
        }
        locked || self.is_switching(root)
    }

    // Autosaves and typing say so once per loop; an action the user `picked` says so every time.
    fn tell_read_only(&mut self, root: &Path, picked: bool, cx: &mut Context<Self>) {
        let Some(team) = self.entry_mut(root).and_then(|e| e.team.as_mut()) else {
            return;
        };
        if !std::mem::replace(&mut team.told_read_only, true) || picked {
            cx.emit(WorkspaceEvent::TeamReadOnly {
                root: root.to_path_buf(),
            });
        }
    }

    /// Writes the draft at `draft` of the collection `from` into `target` as the request `name`
    /// in `parent`, then discards the draft and closes its tab once `target` confirms; a failed
    /// write keeps the draft. A draft that refers to a secret only the app holds is refused with a
    /// notice, since the file would refer to a value `target` does not have. Returns the command
    /// id in `target`, or `None` when it was refused or the draft, its tab or the target is gone.
    #[allow(clippy::too_many_arguments)]
    pub fn save_draft_into(
        &mut self,
        from: &Path,
        draft: ItemPath,
        target: &Path,
        parent: ItemPath,
        name: String,
        texts: Vec<crate::script_approve::SavedScript>,
        cx: &mut Context<Self>,
    ) -> Option<u64> {
        let snapshot = self.request(from, &draft, cx)?.snapshot.clone()?;
        let kind = TabKind::Request(draft.clone());
        let tab = (self.tabs.entries().iter())
            .find(|e| e.root == from && e.kind == kind)?
            .id;
        if self.holds_secret(from, &draft, cx) {
            self.update_tabs(cx, |t| {
                t.activate(tab);
            });
            cx.emit(WorkspaceEvent::FolderNotice(format!(
                "\"{name}\" was not saved: it has a secret that is not stored yet, which can't \
                 move to another collection. Take the secret out of the draft, save it, then \
                 enter the secret in the saved request."
            )));
            return None;
        }
        let op = TreeOp::SaveSnapshot {
            parent,
            name,
            snapshot: (*snapshot).clone(),
        };
        let id = self.send(target, Command::Tree(op), cx)?;
        // The typed scripts are vouched for in the target, once its write is confirmed.
        self.approve_when_saved(target, Some(id), None, texts);
        self.cross_saves
            .insert((target.to_path_buf(), id), (from.to_path_buf(), draft, tab));
        Some(id)
    }

    // Whether the draft at `draft` refers to a secret only the app holds.
    fn holds_secret(&self, root: &Path, draft: &ItemPath, cx: &App) -> bool {
        let target = Target::Request(draft.clone());
        (self.snapshot(root, cx)).is_some_and(|s| s.secrets_unsaved.contains(&target))
    }

    // Finishes the written cross saves whose source has applied every command sent to it, so its
    // snapshot shows a secret typed while the target was writing.
    fn finish_cross_saves(&mut self, cx: &mut Context<Self>) {
        let written = std::mem::take(&mut self.cross_written);
        let (ready, rest): (Vec<_>, Vec<_>) = written.into_iter().partition(|w| {
            (self.entry(&w.from)).is_none_or(|entry| entry.model.read(cx).pending() == 0)
        });
        self.cross_written = rest;
        for written in ready {
            self.finish_cross_save(written, cx);
        }
    }

    // The target wrote the snapshot: the source draft and its tab have served, unless the draft
    // holds a secret by now, which discarding it would lose.
    fn finish_cross_save(&mut self, written: CrossWritten, cx: &mut Context<Self>) {
        let CrossWritten {
            from,
            draft,
            tab,
            target,
            saved,
        } = written;
        if self.holds_secret(&from, &draft, cx) {
            let snapshot = self.snapshot(&target, cx);
            let name = target_name(&target, snapshot.as_deref(), &Target::Request(saved));
            self.update_tabs(cx, |t| {
                t.activate(tab);
            });
            cx.emit(WorkspaceEvent::FolderNotice(format!(
                "\"{name}\" was saved, but its draft stays open: a secret typed since is not \
                 stored yet. Enter the secret in the saved request, then close the draft and \
                 choose Don't save."
            )));
            return;
        }
        self.send(&from, Command::Tree(TreeOp::DiscardDraft { draft }), cx);
        let key = self.tabs.history_key(tab).cloned();
        self.update_tabs(cx, |t| {
            t.close(tab);
        });
        if let Some(key) = key
            && !self.draft_key_held_dirty(&key, cx)
        {
            draft_store::discard(&key, cx);
        }
        // The draft's tab closed with the save, so show the request it became.
        self.open_item(&target, saved, false, cx);
    }

    /// Approves `texts`, typed in the app, once the write `command` asked for is confirmed
    /// (see `settle_approvals`); a failed or held write approves nothing.
    pub fn approve_when_saved(
        &mut self,
        root: &Path,
        command: Option<u64>,
        target: Option<Target>,
        texts: Vec<crate::script_approve::SavedScript>,
    ) {
        if let Some(command) = command {
            self.awaiting.push(AwaitedApproval {
                root: root.to_path_buf(),
                command,
                target,
                texts,
            });
        }
    }

    // Settles the waiting approvals the snapshot just acknowledged, against its notices.
    fn settle_approvals(&mut self, root: &Path, notices: &[Notice], cx: &mut Context<Self>) {
        let Some(snapshot) = self.snapshot(root, cx) else {
            self.awaiting.retain(|a| a.root != root);
            return;
        };
        let (done, rest): (Vec<_>, Vec<_>) = std::mem::take(&mut self.awaiting)
            .into_iter()
            .partition(|a| a.root == root && snapshot.acked >= a.command);
        self.awaiting = rest;
        for a in done {
            let about = |n: &&Notice| n.command == a.command;
            let refused = notices.iter().filter(about).any(|n| {
                matches!(
                    n.kind,
                    NoticeKind::Failed { .. }
                        | NoticeKind::NotFound(_)
                        | NoticeKind::Stale(_)
                        | NoticeKind::Unsupported { .. }
                )
            });
            let written = match &a.target {
                Some(t) => {
                    crate::autosave::disk_of(&snapshot.content, t) == Some(DiskState::Present)
                }
                None => notices
                    .iter()
                    .filter(about)
                    .any(|n| matches!(n.kind, NoticeKind::Moved { .. } | NoticeKind::Created(_))),
            };
            if written && !refused {
                crate::script_approve::approve_saved(root, a.texts, cx);
            }
        }
    }

    /// Rises by one for each `Command::Edit`, `Command::Env`, `Command::ApplyImport` or
    /// `Command::DiscardStale` sent; nothing else moves it.
    pub fn edit_generation(&self) -> u64 {
        self.edit_generation
    }

    /// The edit generation of the last `Command::Edit` or `Command::ApplyImport` sent for
    /// `target` of the collection at `root`, 0 for none since it was opened.
    pub fn edited_at(&self, root: &Path, target: &Target) -> u64 {
        let key = (absolute(root), target.clone());
        self.edited.get(&key).copied().unwrap_or(0)
    }

    /// Makes `name` the active environment of the collection at `root`, or clears it with
    /// `None`; the session follows once the actor acknowledges. `None` when not open.
    pub fn select_environment(
        &mut self,
        root: &Path,
        name: Option<String>,
        cx: &mut Context<Self>,
    ) -> Option<u64> {
        self.send(root, Command::SelectEnvironment(name), cx)
    }

    /// The environment names of the collection at `root` in its latest snapshot, in order.
    pub fn environments(&self, root: &Path, cx: &App) -> Vec<String> {
        self.snapshot(root, cx).map_or_else(Vec::new, |s| {
            s.content
                .environments
                .iter()
                .map(|e| e.name.clone())
                .collect()
        })
    }

    /// The colour text of the environment `name` of the collection at `root`, if it sets one.
    pub fn environment_color(&self, root: &Path, name: &str, cx: &App) -> Option<String> {
        let snapshot = self.snapshot(root, cx)?;
        let env = snapshot
            .content
            .environments
            .iter()
            .find(|e| e.name == name)?;
        env.color.clone()
    }

    /// The active environment of the collection at `root` in its latest snapshot.
    pub fn selected_environment(&self, root: &Path, cx: &App) -> Option<String> {
        self.snapshot(root, cx)?.selected_environment.clone()
    }

    /// Use `dir` for global environments and load it off the main thread; once loaded, the
    /// session's saved global becomes active, or none (and the session forgets it) when gone.
    pub fn set_global_dir(&mut self, dir: PathBuf, cx: &mut Context<Self>) {
        self.global_dir = Some(dir);
        self.global_pending = true;
        self.sync_global_watch(cx);
        self.reload_globals(cx);
    }

    // Watches the global directory while there is a factory, so another program's edit is
    // reloaded as a collection's is; one that cannot be watched is read on demand only.
    fn sync_global_watch(&mut self, cx: &mut Context<Self>) {
        self.global_watch = None;
        let (Some(factory), Some(dir)) = (self.factory.clone(), self.global_dir.clone()) else {
            return;
        };
        // The platform watcher needs an existing directory, and the CLI or another window may
        // write the first file into this config directory; an empty one costs nothing.
        let _ = std::fs::create_dir_all(&dir);
        let (tx, batches) = async_channel::unbounded();
        // Batches are read as a collection's are, so the reload's own opens and closes ask for
        // nothing and only the watch limit stops watching.
        let (root, real_root) = (
            dir.clone(),
            std::fs::canonicalize(&dir).unwrap_or(dir.clone()),
        );
        let handler: EventHandler =
            Box::new(move |result| match translate(result, &root, &real_root) {
                None => {}
                Some(WatchMsg::Failed(message)) => drop(tx.try_send(Some(message))),
                Some(_) => drop(tx.try_send(None)),
            });
        let placed = factory(handler).and_then(|mut watch| match watch.watch(&dir) {
            Ok(()) => Ok(watch),
            Err(WatchError::Failed(message)) => Err(message),
            Err(WatchError::Unwatchable) => Err(format!("cannot watch {}", dir.display())),
        });
        let watch = match placed {
            Ok(watch) => watch,
            Err(message) => {
                cx.emit(WorkspaceEvent::WatchFailed { root: dir, message });
                cx.notify();
                return;
            }
        };
        let failed_root = dir.clone();
        let pump = cx.spawn(async move |this, cx| {
            // A failure drained with pending changes still reloads them before it is reported.
            while let Ok(first) = batches.recv().await {
                let (mut failed, mut changed) = (None, false);
                for batch in
                    std::iter::once(first).chain(std::iter::from_fn(|| batches.try_recv().ok()))
                {
                    match batch {
                        Some(message) => failed = failed.or(Some(message)),
                        None => changed = true,
                    }
                }
                let go_on = this.update(cx, |w, cx| {
                    if changed {
                        w.load_globals(ReloadCause::Watched, cx);
                    }
                    let Some(message) = failed else {
                        return true;
                    };
                    w.stop_global_watch(failed_root.clone(), message, cx);
                    false
                });
                if !go_on.unwrap_or(false) {
                    break;
                }
            }
        });
        self.global_watch = Some((watch, pump));
        // An edit made before the watch was placed has no event of its own.
        self.load_globals(ReloadCause::Watched, cx);
    }

    // Drops a global watch that failed after it started and says so. This runs inside the
    // watch's own pump, so the pump is let finish rather than dropped.
    fn stop_global_watch(&mut self, dir: PathBuf, message: String, cx: &mut Context<Self>) {
        if let Some((_watch, pump)) = self.global_watch.take() {
            pump.detach();
        }
        cx.emit(WorkspaceEvent::WatchFailed { root: dir, message });
        cx.notify();
    }

    /// Re-read the directory off the main thread and publish it; nothing without a directory.
    pub fn reload_globals(&mut self, cx: &mut Context<Self>) {
        self.load_globals(ReloadCause::Asked, cx);
    }

    /// The global environments directory, once the app names it.
    pub fn global_dir(&self) -> Option<&Path> {
        self.global_dir.as_deref()
    }

    /// Whether the latest published global snapshot came from the watcher noticing another
    /// program's change, rather than from an asked-for reload or an edit.
    pub fn globals_from_watch(&self) -> bool {
        self.globals_watched
    }

    // A reload asked for while edits drain waits for them; an asked-for one outranks a
    // waiting watched one, so the snapshot it publishes counts as asked for.
    fn load_globals(&mut self, cause: ReloadCause, cx: &mut Context<Self>) {
        let Some(dir) = self.global_dir.clone() else {
            return;
        };
        if self.global_draining {
            self.global_reload_waiting = Some(match self.global_reload_waiting {
                Some(ReloadCause::Asked) => ReloadCause::Asked,
                _ => cause,
            });
            return;
        }
        self.global_gen += 1;
        let generation = self.global_gen;
        let load = cx.background_spawn(async move { GlobalEnvironments::open(dir) });
        cx.spawn(async move |this, cx| {
            let loaded = load.await;
            this.update(cx, |w, cx| w.apply_globals(generation, cause, loaded, cx))
        })
        .detach();
    }

    /// The loaded global environment names, in the core's order.
    pub fn global_environments(&self) -> Vec<String> {
        self.globals.as_ref().map_or_else(Vec::new, |g| {
            g.environments()
                .iter()
                .map(|e| e.name().to_owned())
                .collect()
        })
    }

    /// The active global environment.
    pub fn selected_global_environment(&self) -> Option<String> {
        self.selected_global.clone()
    }

    /// Make `name` active (or none), record it in the session and send it to every open
    /// collection. A name not loaded is treated as none.
    pub fn select_global_environment(&mut self, name: Option<String>, cx: &mut Context<Self>) {
        self.selected_global = name.filter(|n| self.is_global(n));
        if let Some(r) = self.reference.as_mut() {
            r.active = None;
        }
        self.save_global(cx);
        self.broadcast_globals(cx);
        cx.notify();
    }

    /// Whether a global environments directory was just named and no load or edit of it has
    /// reported back yet.
    pub fn globals_loading(&self) -> bool {
        self.global_dir.is_some() && self.global_pending
    }

    /// The loaded snapshot, if any.
    pub fn globals(&self) -> Option<Arc<GlobalEnvironments>> {
        self.globals.clone()
    }

    /// Apply `op` off the main thread on a fresh open of the directory, publish the result,
    /// and carry the selection through a rename or a delete. Edits run one at a time in the
    /// order given; a failure keeps the previous snapshot and sets [`Self::global_error`].
    /// The returned receiver gets the edit's outcome once it is published.
    pub fn edit_globals(
        &mut self,
        op: GlobalOp,
        cx: &mut Context<Self>,
    ) -> async_channel::Receiver<Result<(), String>> {
        let (done, outcome) = async_channel::bounded(1);
        if self.global_dir.is_none() {
            let message = "Global environments are unavailable here.".to_owned();
            self.global_error = Some(message.clone());
            let _ = done.try_send(Err(message));
            cx.notify();
            return outcome;
        }
        self.global_gen += 1;
        self.global_queue.push_back((op, done));
        if !self.global_draining {
            self.drain_globals(cx);
        }
        outcome
    }

    /// Reads the stored value of `name`'s secret `variable` off the main thread; `None` when
    /// nothing is stored or nothing is loaded.
    pub fn reveal_global_secret(
        &self,
        name: &str,
        variable: &str,
        cx: &App,
    ) -> Task<Result<Option<String>, String>> {
        let Some(globals) = self.globals.clone() else {
            return Task::ready(Ok(None));
        };
        let (store, name, variable) = (
            Arc::clone(&self.store),
            name.to_owned(),
            variable.to_owned(),
        );
        cx.background_spawn(async move {
            let key = globals.secret_key(&name, &variable);
            store.get(&key).map_err(|e| e.to_string())
        })
    }

    /// The orphans of global `name`, off the main thread; an error when nothing is loaded,
    /// which says nothing about what is stored.
    pub fn orphaned_global_secrets(
        &self,
        name: &str,
        cx: &App,
    ) -> Task<Result<Vec<String>, String>> {
        let Some(globals) = self.globals.clone() else {
            return Task::ready(Err("Global environments are not loaded.".to_owned()));
        };
        let (store, name) = (Arc::clone(&self.store), name.to_owned());
        cx.background_spawn(async move {
            globals
                .orphaned_secrets(&name, &*store)
                .map_err(|e| e.to_string())
        })
    }

    /// The orphans of global `name`, when one is given, and the stored secrets of global
    /// environments with no file, off the main thread and from one look at the store.
    pub fn global_secrets_to_tidy(&self, name: Option<&str>, cx: &App) -> Task<GlobalTidy> {
        let Some(globals) = self.globals.clone() else {
            let unloaded = "Global environments are not loaded.";
            return Task::ready((
                name.map(|_| Err(unloaded.to_owned())),
                Err(unloaded.to_owned()),
            ));
        };
        let (store, name) = (Arc::clone(&self.store), name.map(str::to_owned));
        cx.background_spawn(async move {
            let once = crate::orphan_section::ListOnce::new(&*store);
            let orphans = name.map(|name| {
                globals
                    .orphaned_secrets(&name, &once)
                    .map_err(|e| e.to_string())
            });
            let fileless = globals
                .all_orphaned_secrets(&once)
                .map(|r| crate::orphan_section::fileless_groups(&r))
                .map_err(|e| e.to_string());
            (orphans, fileless)
        })
    }

    /// The collection folders that are gone but still hold stored secrets, with counts, off the
    /// main thread.
    pub fn gone_roots(
        &self,
        cx: &App,
    ) -> Task<Result<Vec<crate::orphan_section::GoneRoot>, String>> {
        let store = Arc::clone(&self.store);
        cx.background_spawn(async move { crate::orphan_section::list_gone_roots(&*store) })
    }

    /// Forgets every secret stored under the gone folder `root`, off the main thread.
    pub fn forget_gone_root(&self, root: PathBuf, cx: &App) -> Task<Result<(), String>> {
        let store = Arc::clone(&self.store);
        cx.background_spawn(async move { crate::orphan_section::forget_gone_root(&root, &*store) })
    }

    /// Whether an edit from [`Self::edit_globals`] is queued or running.
    pub fn global_edits_pending(&self) -> bool {
        self.global_draining
    }

    /// The last failed operation's message; cleared by the next success.
    pub fn global_error(&self) -> Option<&str> {
        self.global_error.as_deref()
    }

    /// Drops the last failed operation's message, once the dialog that showed it is gone.
    pub(crate) fn clear_global_error(&mut self, cx: &mut Context<Self>) {
        if self.global_error.take().is_some() {
            cx.notify();
        }
    }

    /// The collection the title bar and environment controls act on: the active tab's, so they
    /// never act on a collection out of sight; with no tab, the one last shown by hand, else
    /// the first open.
    pub fn current_root(&self) -> Option<PathBuf> {
        (self.tabs.active().map(|t| t.root.clone()))
            .or_else(|| {
                (self.tabs.chosen_root())
                    .filter(|root| self.entry(root).is_some())
                    .map(Path::to_path_buf)
            })
            .or_else(|| self.user_collections().first().map(|c| c.root.clone()))
    }

    /// Makes the open collection at `root` current through a tab: its last open tab comes
    /// forward, else its first request opens, else its settings tab. A collection with no tab
    /// target at all (the scratch) is only remembered, current while no tab is open.
    pub fn show_collection(&mut self, root: &Path, cx: &mut Context<Self>) {
        let root = absolute(root);
        if self.entry(&root).is_none() || self.tabs.active().is_some_and(|t| t.root == root) {
            return;
        }
        let open = (self.tabs.entries().iter().rev())
            .find(|t| t.root == root)
            .map(|t| t.id);
        if let Some(id) = open {
            self.update_tabs(cx, |t| t.activate(id));
            return;
        }
        let first = self.snapshot(&root, cx).and_then(|s| {
            (s.content.rows.iter())
                .find(|r| r.kind == RowKind::Request)
                .map(|r| r.path.clone())
        });
        if let Some(item) = first {
            self.open_item(&root, item, false, cx);
            return;
        }
        if self.open_settings(&root, TabKind::Collection, cx).is_some() {
            return;
        }
        self.tabs.choose_root(Some(root));
        cx.notify();
    }

    /// `current_root` unless it is the scratch, for actions that only make sense on a user's
    /// collection (close, export).
    pub fn current_user_root(&self) -> Option<PathBuf> {
        self.current_root().filter(|r| !self.is_scratch(r))
    }

    /// Where a new draft goes: the current collection or scratch tab's root, else the scratch,
    /// opened on demand; `None` when the scratch cannot be opened.
    pub fn draft_root(&mut self, cx: &mut Context<Self>) -> Option<PathBuf> {
        match self.current_root() {
            Some(root) => Some(root),
            None => self.open_scratch(cx),
        }
    }

    /// The unsaved work of every open collection, or only of the one at `only`, in open
    /// order: the unsaved targets of its latest snapshot and commands not yet applied. A draft
    /// kept whole for after restart is left out unless text is being typed in it, which its store
    /// does not have, and so is a collection with neither.
    pub fn unsaved(&self, only: Option<&Path>, cx: &App) -> Vec<Unsaved> {
        let only = only.map(absolute);
        self.collections
            .iter()
            .filter(|c| only.as_ref().is_none_or(|o| *o == c.root))
            .filter_map(|c| {
                let model = c.model.read(cx);
                let targets = model.snapshot().map_or_else(Vec::new, |s| {
                    let mut targets = s.unsaved_targets();
                    targets.retain(|t| s.typing.contains(t) || !self.kept_draft(&c.root, s, t, cx));
                    targets
                });
                let pending = model.pending();
                (!targets.is_empty() || pending > 0).then(|| Unsaved {
                    root: c.root.clone(),
                    targets,
                    pending,
                    gone: Vec::new(),
                })
            })
            .collect()
    }

    /// The targets with held edits whose file is gone or no longer loads, for every open
    /// collection that has any, or only for the one at `only`. [`Self::unsaved`] leaves them
    /// out, since nobody can apply or save them; only a close loses them.
    pub fn held_for_gone(&self, only: Option<&Path>, cx: &App) -> Vec<(PathBuf, Vec<Target>)> {
        let only = only.map(absolute);
        (self.collections.iter())
            .filter(|c| only.as_ref().is_none_or(|o| *o == c.root))
            .filter_map(|c| {
                let gone = c.model.read(cx).snapshot()?.held_for_gone();
                (!gone.is_empty()).then(|| (c.root.clone(), gone))
            })
            .collect()
    }

    /// What keeps the collection at `root` from being switched or pulled, with the item and its
    /// name. A changed document or a command not applied yet comes first and text still being
    /// typed last, but a draft with a held secret counts as `Secret`, and one its store keeps
    /// waits for its typed text alone. A command alone names the collection. A reload or a
    /// question not answered yet holds no work and keeps nothing waiting.
    pub fn waiting(&self, root: &Path, cx: &App) -> Option<(Waiting, Target, String)> {
        let unsaved = self.unsaved(Some(root), cx).pop()?;
        let pending = self.entry(root)?.model.read(cx).pending_work();
        if unsaved.targets.is_empty() && pending == 0 {
            return None;
        }
        let snapshot = self.snapshot(root, cx);
        // A draft always reads as changed, so what else it waits for has to be looked for first.
        let why = |target: &Target| {
            let s = snapshot.as_deref()?;
            let draft = matches!(target, Target::Request(item) if item.is_draft());
            if draft && s.holds_any_secret(target) {
                Some(Waiting::Secret)
            } else if self.kept_draft(&unsaved.root, s, target, cx) {
                // Only text typed in it brings a kept draft among the unsaved ones.
                Some(Waiting::Typing)
            } else {
                s.waiting(target)
            }
        };
        let (why, target) = (unsaved.targets.into_iter())
            .filter_map(|t| Some((why(&t)?, t)))
            .min_by_key(|(why, _)| (*why != Waiting::Edits, *why == Waiting::Typing))
            .filter(|(why, _)| *why == Waiting::Edits || pending == 0)
            .unwrap_or((Waiting::Edits, Target::Collection));
        let name = target_name(&unsaved.root, snapshot.as_deref(), &target);
        Some((why, target, name))
    }

    /// Whether a document of the collection at `root` has unsaved edits, kept drafts aside, or
    /// a command is not applied yet. Held edits, unstored secrets and text still typed in a box do
    /// not count, so only the update from a link may ask this instead of [`Self::unsaved`]: it
    /// keeps the first two, and typed text unless it changes that very field.
    pub fn has_unsaved_files(&self, root: &Path, cx: &App) -> bool {
        let Some(entry) = self.entry(root) else {
            return false;
        };
        let model = entry.model.read(cx);
        model.pending() > 0
            || model.snapshot().is_some_and(|s| {
                (dirty_targets(&s.content).iter())
                    .any(|t| !self.stored_draft(&entry.root, &s.content, t, cx))
            })
    }

    /// The names of the dirty drafts in every open collection, or only in `only`, that the
    /// draft store keeps, so a close leaves them out of its prompt; in `dirty_targets` order.
    pub fn kept_drafts(&self, only: Option<&Path>, cx: &App) -> Vec<String> {
        let only = only.map(absolute);
        (self.collections.iter())
            .filter(|c| only.as_ref().is_none_or(|o| *o == c.root))
            .filter_map(|c| Some((c, c.model.read(cx).snapshot()?)))
            .flat_map(|(c, s)| {
                (dirty_targets(&s.content).into_iter())
                    .filter(|t| self.kept_draft(&c.root, s, t, cx))
                    .filter_map(|t| match t {
                        Target::Request(item) => Some(s.content.requests.get(&item)?.name.clone()),
                        _ => None,
                    })
                    .collect::<Vec<_>>()
            })
            .collect()
    }

    /// Whether the draft `target` of the collection at `root` is unsaved and its store lacks part
    /// of it, text still typed in a box aside; false when no snapshot shows it.
    pub(crate) fn loses_draft(&self, root: &Path, target: &Target, cx: &App) -> bool {
        self.snapshot(root, cx).is_some_and(|s| {
            (s.waiting(target)).is_some_and(|why| why != Waiting::Typing)
                && !self.kept_draft(root, &s, target, cx)
        })
    }

    // Whether the draft store keeps all of the draft `target`. It never keeps a typed secret, not
    // even one that nothing refers to now, or edits held back; a close loses those.
    fn kept_draft(
        &self,
        root: &Path,
        snapshot: &CollectionSnapshot,
        target: &Target,
        cx: &App,
    ) -> bool {
        !snapshot.stale.contains_key(target)
            && !snapshot.holds_any_secret(target)
            && self.stored_draft(root, &snapshot.content, target, cx)
    }

    // Whether `target` is a draft of `root` whose current content the draft store keeps.
    fn stored_draft(&self, root: &Path, content: &Content, target: &Target, cx: &App) -> bool {
        let Target::Request(item) = target else {
            return false;
        };
        let view = content.requests.get(item);
        let current = view.and_then(|v| v.snapshot.as_ref());
        match (self.draft_key(root, item), current) {
            (Some(key), Some(current)) => {
                let blanks = view.is_some_and(|v| v.blanks_credentials);
                draft_store::is_kept(&key, current, blanks, cx)
            }
            _ => false,
        }
    }

    /// Whether a branch switch or pull holds the collection at `root` read-only.
    pub fn is_switching(&self, root: &Path) -> bool {
        self.switching.contains_key(&absolute(root))
    }

    fn held_by(&self, root: &Path, hold: Hold) -> bool {
        self.switching.get(&absolute(root)) == Some(&hold)
    }

    /// Holds the collection at `root` read-only: until `end_switch`, `send` refuses every
    /// command that edits or writes it, so nothing lands while a branch switch runs.
    pub fn begin_switch(&mut self, root: &Path, cx: &mut Context<Self>) {
        self.switching.insert(absolute(root), Hold::Switch);
        if let Some(entry) = self.entry_mut(root) {
            entry.switches += 1;
        }
        cx.notify();
    }

    /// Lifts the hold `begin_switch` put on the collection at `root`.
    /// The HEAD the switch landed on is taken as seen, never as a pull.
    pub fn end_switch(&mut self, root: &Path, cx: &mut Context<Self>) {
        if let Some(entry) = self.entry_mut(root) {
            entry.switches += 1;
            entry.adopt_head = true;
        }
        self.check_head(root, cx);
        if self.switching.remove(&absolute(root)).is_some() {
            cx.notify();
        }
    }

    /// Holds the collection at `root` read-only for a pull, as `begin_switch` does, and keeps
    /// watcher reloads back until `end_pull`, so a half-moved tree never reaches the snapshot.
    pub fn begin_pull(&mut self, root: &Path, cx: &mut Context<Self>) {
        self.switching.insert(absolute(root), Hold::Pull);
        cx.notify();
    }

    /// Lifts the hold `begin_pull` put on the collection at `root`. With `replay` the watcher
    /// reloads held meanwhile run now; without it the caller has reloaded everything already.
    /// The new HEAD is read as a pull, so the renamed-secrets check runs on it.
    pub fn end_pull(&mut self, root: &Path, replay: bool, cx: &mut Context<Self>) {
        if !self.held_by(root, Hold::Pull) {
            return;
        }
        self.switching.remove(&absolute(root));
        let held = self.entry_mut(root).and_then(|e| e.held.take());
        match held {
            Some(held) if replay => self.release(root, held, cx),
            _ => self.refresh_git(root, cx),
        }
        self.check_head(root, cx);
        cx.notify();
    }

    /// Whether the collection at `root` is open and its actor has stalled.
    pub fn is_busy(&self, root: &Path) -> bool {
        self.entry(root).is_some_and(CollectionEntry::busy)
    }

    /// The newest snapshot of the collection at `root`, or `None` when it is not open or
    /// has not loaded yet.
    pub fn snapshot(&self, root: &Path, cx: &App) -> Option<Arc<CollectionSnapshot>> {
        self.entry(root)?.model.read(cx).snapshot().cloned()
    }

    /// The runtime variables of the collection at `root`, or `None` when it is not open.
    pub fn runtime_vars(&self, root: &Path, cx: &App) -> Option<RuntimeVars> {
        Some(self.entry(root)?.model.read(cx).runtime_vars())
    }

    /// The prompt answers of the collection at `root`, or `None` when it is not open.
    pub fn prompt_memory(&self, root: &Path, cx: &App) -> Option<PromptMemory> {
        Some(self.entry(root)?.model.read(cx).prompt_memory())
    }

    /// The script-set variables of the open collection at `root`, or `None` when it is not open.
    pub fn env_overlay(&self, root: &Path, cx: &App) -> Option<EnvOverlay> {
        Some(self.entry(root)?.model.read(cx).env_overlay())
    }

    /// What stands for each open collection in an item's hint: its name, or the part of its
    /// folder path that differs when another open collection shows the same name.
    pub fn collection_tags(&self, cx: &App) -> HashMap<PathBuf, String> {
        let names = self.shown_names(cx);
        crate::name_hints::collection_tags(&as_shown(&names))
    }

    /// The hint of each open collection whose name another open collection shares, by root.
    pub fn collection_hints(&self, cx: &App) -> HashMap<PathBuf, String> {
        let names = self.shown_names(cx);
        let hints = crate::name_hints::collection_hints(&as_shown(&names));
        (names.into_iter().zip(hints))
            .filter_map(|((root, _), hint)| Some((root, hint?)))
            .collect()
    }

    // Each open collection's root and shown name, in open order.
    fn shown_names(&self, cx: &App) -> Vec<(PathBuf, SharedString)> {
        (self.collections.iter())
            .map(|c| (c.root.clone(), self.collection_name(&c.root, cx)))
            .collect()
    }

    /// The name to show for the collection at `root`: the open collection's `info.name`,
    /// found by path or by canonical path, else the directory name.
    pub fn collection_name(&self, root: &Path, cx: &App) -> SharedString {
        // Agent prompts carry canonical paths, so a miss by path retries canonically.
        let entry = self.entry(root).or_else(|| {
            let wanted = std::fs::canonicalize(root).ok()?;
            (self.collections.iter())
                .find(|c| std::fs::canonicalize(&c.root).is_ok_and(|p| p == wanted))
        });
        let name = entry.and_then(|c| c.model.read(cx).snapshot()?.content.collection.name.clone());
        label_or_dir(name.as_deref(), root)
    }

    /// The open tabs of every collection.
    pub fn tabs(&self) -> &Tabs {
        &self.tabs
    }

    /// Opens a tab on the request `item` of the collection at `root` and returns it, or
    /// `None` with nothing changed when the root is not open or `item` is not a request.
    pub fn open_item(
        &mut self,
        root: &Path,
        item: ItemPath,
        preview: bool,
        cx: &mut Context<Self>,
    ) -> Option<TabId> {
        let root = absolute(root);
        self.request(&root, &item, cx)?;
        // With preview tabs turned off in Preferences, every open keeps its tab.
        let preview = preview && crate::settings::preview_tabs(cx);
        Some(self.update_tabs(cx, |t| t.open(&root, TabKind::Request(item), preview)))
    }

    /// Opens a read-only tab on the file `item` of the collection at `root`, which failed to
    /// load, and returns it. A file that loads by now opens as its request instead; `None`
    /// with nothing changed when the root is not open or the file is neither.
    pub fn open_broken(
        &mut self,
        root: &Path,
        item: ItemPath,
        preview: bool,
        cx: &mut Context<Self>,
    ) -> Option<TabId> {
        let root = absolute(root);
        if self.request(&root, &item, cx).is_some() {
            return self.open_item(&root, item, preview, cx);
        }
        let kind = TabKind::Broken(item);
        if !self.has_tab_target(&root, &kind, cx) {
            return None;
        }
        let preview = preview && crate::settings::preview_tabs(cx);
        Some(self.update_tabs(cx, |t| t.open(&root, kind, preview)))
    }

    /// Opens (preview) or activates example `index` of the request `item`; `None` with nothing
    /// changed when the root is not open or there is no such example.
    pub fn open_example(
        &mut self,
        root: &Path,
        item: ItemPath,
        index: usize,
        preview: bool,
        cx: &mut Context<Self>,
    ) -> Option<TabId> {
        let root = absolute(root);
        let preview = preview && crate::settings::preview_tabs(cx);
        let kind = TabKind::Example { item, index };
        if !self.has_tab_target(&root, &kind, cx) {
            return None;
        }
        // Only a newly created tab is placed, so re-activating an open example keeps a drag.
        let existed = self
            .tabs
            .entries()
            .iter()
            .any(|e| e.root == root && e.kind == kind);
        Some(self.update_tabs(cx, |t| {
            let id = t.open(&root, kind, preview);
            if !existed {
                place_example(t, &root, id);
            }
            id
        }))
    }

    /// Sends `TreeOp::DeleteExample`; `None` when the root is not open. Tabs change only when the
    /// actor confirms with `NoticeKind::ExampleDeleted`, which `prune_tabs` turns into
    /// `Tabs::forget_example`; a failed delete leaves every tab alone.
    pub fn delete_example(
        &mut self,
        root: &Path,
        item: ItemPath,
        index: usize,
        cx: &mut Context<Self>,
    ) -> Option<u64> {
        let op = TreeOp::DeleteExample { item, index };
        self.send(&absolute(root), Command::Tree(op), cx)
    }

    /// Asks the collection at `root` for a new draft request under the folder `parent`, of the
    /// kind its presets name and with their URL; see `new_draft_of_kind`.
    pub fn new_draft(
        &mut self,
        root: &Path,
        parent: ItemPath,
        cx: &mut Context<Self>,
    ) -> Option<u64> {
        let root = absolute(root);
        let op = TreeOp::CreateDraftFromPresets { parent };
        let id = self.send(&root, Command::Tree(op), cx)?;
        self.drafts.insert((root, id));
        Some(id)
    }

    /// Asks the collection at `root` for a new draft request of `kind` under the folder
    /// `parent` and returns the command id; once created, the draft opens as a permanent active
    /// tab whose editor takes focus. `None` with nothing sent when the root is not open.
    pub fn new_draft_of_kind(
        &mut self,
        root: &Path,
        parent: ItemPath,
        kind: RequestKind,
        cx: &mut Context<Self>,
    ) -> Option<u64> {
        let root = absolute(root);
        let op = TreeOp::CreateDraft { parent, kind };
        let id = self.send(&root, Command::Tree(op), cx)?;
        self.drafts.insert((root, id));
        Some(id)
    }

    /// Asks the collection at `root` for an unsaved copy of the request `item` in its folder;
    /// once created, the copy opens as a draft tab like `new_draft_of_kind`'s. `None` with
    /// nothing sent when the root is not open.
    pub fn new_draft_copy(
        &mut self,
        root: &Path,
        item: ItemPath,
        cx: &mut Context<Self>,
    ) -> Option<u64> {
        let root = absolute(root);
        let id = self.send(&root, Command::Tree(TreeOp::CreateDraftCopy { item }), cx)?;
        self.drafts.insert((root, id));
        Some(id)
    }

    /// Asks for an unsent GET draft of `url` in the folder of the request `source`, opening as
    /// `new_draft_of_kind`'s does. It carries `source`'s headers and auth as written only when
    /// `url` has the origin of `sent_to`, the URL `source` was sent to; otherwise it has no
    /// headers of its own and no auth, so no folder or collection auth reaches another host.
    /// `None` with nothing sent when the root is not open.
    pub fn new_draft_from_url(
        &mut self,
        root: &Path,
        source: &ItemPath,
        url: &str,
        sent_to: &str,
        cx: &mut Context<Self>,
    ) -> Option<u64> {
        let root = absolute(root);
        let snap = self.snapshot(&root, cx)?;
        let mut parent = source.parent().unwrap_or_else(ItemPath::root);
        if parent != ItemPath::root() && !snap.content.folders.contains_key(&parent) {
            parent = ItemPath::root();
        }
        let view = (snap.content.requests.get(source))
            .filter(|_| crate::follow_url::same_origin(url, sent_to));
        let (headers, auth) = match view {
            Some(view) => (view.headers.clone(), view.auth.clone()),
            None => (Vec::new(), apinata_core::AuthSpec::None),
        };
        let snapshot = DraftSnapshot::http_get(url, headers, auth).ok()?;
        let op = TreeOp::CreateDraftFrom {
            parent,
            snapshot,
            unsaved: false,
        };
        let id = self.send(&root, Command::Tree(op), cx)?;
        self.drafts.insert((root, id));
        Some(id)
    }

    /// Asks for a draft at the collection root from `snapshot`; once it opens, its tab holds
    /// `key` and `take_kept_view` yields `seq`. None when the root is not open.
    pub fn reopen_draft(
        &mut self,
        root: &Path,
        key: ItemPath,
        seq: u64,
        snapshot: DraftSnapshot,
        cx: &mut Context<Self>,
    ) -> Option<u64> {
        let root = absolute(root);
        let op = TreeOp::CreateDraftFrom {
            parent: ItemPath::root(),
            snapshot,
            unsaved: false,
        };
        let id = self.send(&root, Command::Tree(op), cx)?;
        self.drafts.insert((root.clone(), id));
        self.draft_keys.insert((root, id), (key, Some(seq)));
        Some(id)
    }

    /// Asks for a draft of `request`'s kind at the collection root that, once it opens as a
    /// tab, takes `request` as a paste would; the command id, or `None` when the root is not open.
    pub fn new_draft_from_import(
        &mut self,
        root: &Path,
        request: ImportedRequest,
        cx: &mut Context<Self>,
    ) -> Option<u64> {
        let root = absolute(root);
        let id = self.new_draft_of_kind(&root, ItemPath::root(), request.kind, cx)?;
        self.draft_imports.insert((root, id), request);
        Some(id)
    }

    /// The history key of the open tab showing draft `item` of `root`; `None` when no such
    /// tab is open or `item` is not a draft.
    pub fn draft_key(&self, root: &Path, item: &ItemPath) -> Option<ItemPath> {
        if !item.is_draft() {
            return None;
        }
        let root = absolute(root);
        let tab = self
            .tabs
            .entries()
            .iter()
            .find(|e| e.root == root && e.item() == Some(item))?;
        self.tabs.history_key(tab.id).cloned()
    }

    /// The file a draft kept under history `key` was saved as, if it has been saved.
    pub fn saved_as(&self, root: &Path, key: &ItemPath) -> Option<ItemPath> {
        self.saved_drafts
            .get(&(root.to_path_buf(), key.clone()))
            .cloned()
    }

    /// Whether an open, dirty draft tab holds history `key`. A reopened history entry shares
    /// its draft's key, so the key's kept file is discarded only when this is false.
    pub fn draft_key_held_dirty(&self, key: &ItemPath, cx: &App) -> bool {
        (self.tabs.entries().iter())
            .filter(|e| self.tabs.history_key(e.id) == Some(key))
            .any(|e| {
                let view = e.item().and_then(|item| {
                    let snap = self.snapshot(&e.root, cx)?;
                    snap.content.requests.get(item).cloned()
                });
                view.is_some_and(|v| v.dirty)
            })
    }

    /// The kept send a reopened draft's tab should show, handed out once.
    pub fn take_kept_view(&mut self, tab: TabId) -> Option<u64> {
        self.kept_views.remove(&tab)
    }

    /// Opens a permanent settings tab of `kind` on the collection at `root`, or activates the
    /// one already open. `None` with nothing changed for a request kind, a folder the
    /// collection does not have, or a root that is not open.
    pub fn open_settings(
        &mut self,
        root: &Path,
        kind: TabKind,
        cx: &mut Context<Self>,
    ) -> Option<TabId> {
        let root = absolute(root);
        if matches!(kind, TabKind::Request(_)) || !self.has_tab_target(&root, &kind, cx) {
            return None;
        }
        Some(self.update_tabs(cx, |t| t.open(&root, kind, false)))
    }

    /// Opens the Capture tab of the collection at `root`, or activates it; `None` for a root that
    /// is not open.
    pub fn open_capture(&mut self, root: &Path, cx: &mut Context<Self>) -> Option<TabId> {
        self.open_settings(root, TabKind::Capture, cx)
    }

    /// Targets the selected collection environment, else the first, which becomes selected so
    /// the next send uses it, else a new one; stores the intent for `root` and opens its
    /// Environments tab. Never a global environment.
    pub fn add_variable_to_environment(
        &mut self,
        root: &Path,
        name: &str,
        cx: &mut Context<Self>,
    ) -> Option<TabId> {
        let root = absolute(root);
        let selected = self.selected_environment(&root, cx);
        let select = selected
            .clone()
            .or_else(|| self.environments(&root, cx).into_iter().next());
        let intent = EnvIntent {
            create: select.is_none(),
            select: select.clone(),
            add_var: name.to_string(),
        };
        // Stored before the tab opens, so an open editor's observer sees it on the notify;
        // dropped again when no tab opens, so a later reopen cannot apply it.
        self.env_intents.insert(root.clone(), intent);
        let tab = self.open_settings(&root, TabKind::Environments, cx);
        if tab.is_none() {
            self.env_intents.remove(&root);
        } else if selected.is_none() && select.is_some() {
            self.select_environment(&root, select, cx);
        }
        tab
    }

    /// The intent waiting for `root`'s environment editor.
    pub fn env_intent(&self, root: &Path) -> Option<&EnvIntent> {
        self.env_intents.get(&absolute(root))
    }

    /// Removes and returns that intent.
    pub fn take_env_intent(&mut self, root: &Path) -> Option<EnvIntent> {
        self.env_intents.remove(&absolute(root))
    }

    /// Opens the permanent runner tab of `target`, a folder or `ItemPath::root()` for the
    /// whole collection at `root`, or activates the one already open. `None` with nothing
    /// changed for a target that is neither, or a root that is not open.
    pub fn open_runner(
        &mut self,
        root: &Path,
        target: ItemPath,
        cx: &mut Context<Self>,
    ) -> Option<TabId> {
        let root = absolute(root);
        let kind = TabKind::Runner(target);
        if !self.has_tab_target(&root, &kind, cx) {
            return None;
        }
        Some(self.open_runner_tab(&root, kind, cx))
    }

    /// Opens the permanent run-selection tab of `items` (sorted, deduplicated), or activates
    /// the one already open. `None` for an empty list, an unopened root or no item that exists.
    pub fn open_runner_items(
        &mut self,
        root: &Path,
        mut items: Vec<ItemPath>,
        cx: &mut Context<Self>,
    ) -> Option<TabId> {
        items.sort();
        items.dedup();
        let root = absolute(root);
        let kind = TabKind::RunSelection(items);
        if !self.has_tab_target(&root, &kind, cx) {
            return None;
        }
        Some(self.open_runner_tab(&root, kind, cx))
    }

    // Records what a new runner tab will plan, so the next prune re-plans it only on a change.
    fn open_runner_tab(&mut self, root: &Path, kind: TabKind, cx: &mut Context<Self>) -> TabId {
        let snapshot = self.snapshot(root, cx);
        let record = snapshot.and_then(|s| runner_record(&s.content, &kind, None));
        let id = self.update_tabs(cx, |t| t.open(root, kind, false));
        if let Some(record) = record {
            self.runner_members.entry(id).or_insert(record);
        }
        id
    }

    /// Changes the tab list with `f`, then saves it in the session and redraws.
    pub fn update_tabs<R>(&mut self, cx: &mut Context<Self>, f: impl FnOnce(&mut Tabs) -> R) -> R {
        let result = f(&mut self.tabs);
        self.persist_tabs(cx);
        self.check_closed_reentries(cx);
        cx.notify();
        result
    }

    // Once a collection's Environments tab is gone, each value typed again there is checked
    // once: saved under its new name, its row finishes; otherwise the row opens again.
    fn check_closed_reentries(&mut self, cx: &mut Context<Self>) {
        let tabs = &self.tabs;
        let closed: Vec<(PathBuf, Vec<(SecretName, SecretName)>)> = (self.collections.iter_mut())
            .filter(|c| {
                !(tabs.entries().iter())
                    .any(|e| e.root == c.root && e.kind == TabKind::Environments)
            })
            .filter_map(|c| {
                let rows = c.renames.as_mut()?;
                Some((c.root.clone(), rows.editor_closed()))
            })
            .filter(|(_, checks)| !checks.is_empty())
            .collect();
        for (root, checks) in closed {
            for (from, to) in checks {
                self.finish_reentered(&root, from, to, true, cx);
            }
        }
    }

    // Asks the actor to drop the old key of `from` once a value is stored under `to`. A value
    // found finishes the row; with none, `closed` opens the row again, as its editor is gone.
    fn finish_reentered(
        &mut self,
        root: &Path,
        from: SecretName,
        to: SecretName,
        closed: bool,
        cx: &mut Context<Self>,
    ) {
        let (reply, done) = async_channel::bounded(1);
        let command = Command::FinishReentered {
            from: from.clone(),
            to,
            reply,
        };
        self.send(root, command, cx);
        let key = absolute(root);
        cx.spawn(async move |this, cx| {
            let finished = matches!(done.recv().await, Ok(Ok(true)));
            if finished || closed {
                this.update(cx, |w, cx| {
                    w.update_renames(&key, cx, |rows| match finished {
                        true => rows.finished(&from),
                        false => rows.returned(&from),
                    })
                })
                .ok();
            }
        })
        .detach();
    }

    /// Reopens the most recently closed tab whose target still exists, as a permanent tab;
    /// closed tabs whose target is gone are dropped on the way. `None` when none is left.
    pub fn reopen_tab(&mut self, cx: &mut Context<Self>) -> Option<TabId> {
        while let Some((root, kind)) = self.tabs.pop_closed() {
            if self.has_tab_target(&root, &kind, cx) {
                return Some(self.update_tabs(cx, |t| t.open(&root, kind, false)));
            }
        }
        None
    }

    /// The closed tabs a switcher offers, newest first: each target once, and only while it
    /// still exists and has no open tab.
    pub fn closed_tabs(&self, cx: &App) -> Vec<(PathBuf, TabKind)> {
        let mut shown: Vec<(PathBuf, TabKind)> = Vec::new();
        for (root, kind) in self.tabs.closed().iter().rev() {
            let open = (self.tabs.entries().iter()).any(|e| e.root == *root && e.kind == *kind);
            let seen = (shown.iter()).any(|(r, k)| r == root && k == kind);
            if !open && !seen && self.has_tab_target(root, kind, cx) {
                shown.push((root.clone(), kind.clone()));
            }
        }
        shown
    }

    /// Reopens the closed tab for `kind` of `root` as a permanent tab and drops it from the
    /// closed stack; `None`, after dropping it, when its target is gone.
    pub fn reopen_closed(
        &mut self,
        root: &Path,
        kind: TabKind,
        cx: &mut Context<Self>,
    ) -> Option<TabId> {
        let exists = self.has_tab_target(root, &kind, cx);
        self.update_tabs(cx, |t| {
            t.take_closed(root, &kind);
            exists.then(|| t.open(root, kind, false))
        })
    }

    /// Steps back, or with `forward` forward, through the visited tabs; a closed target
    /// reopens while it still exists. `None` when there is nowhere to go.
    pub fn step_visits(&mut self, forward: bool, cx: &mut Context<Self>) -> Option<TabId> {
        let reachable: Vec<(PathBuf, TabKind)> = (self.tabs.visits().iter())
            .filter(|(root, kind)| self.has_tab_target(root, kind, cx))
            .cloned()
            .collect();
        let exists =
            |root: &Path, kind: &TabKind| (reachable.iter()).any(|(r, k)| r == root && k == kind);
        self.update_tabs(cx, |t| match forward {
            true => t.go_forward(exists),
            false => t.go_back(exists),
        })
    }

    /// Whether [`Workspace::step_visits`] would go anywhere.
    pub fn can_step_visits(&self, forward: bool, cx: &App) -> bool {
        let reachable = |root: &Path, kind: &TabKind| self.has_tab_target(root, kind, cx);
        match forward {
            true => self.tabs.can_go_forward(reachable),
            false => self.tabs.can_go_back(reachable),
        }
    }

    /// Asks the shell to rename `item` of the collection at `root` to `name`.
    pub fn rename_item(
        &mut self,
        root: &Path,
        item: ItemPath,
        name: String,
        cx: &mut Context<Self>,
    ) {
        let root = root.to_path_buf();
        cx.emit(WorkspaceEvent::RenameItem { root, item, name });
    }

    /// Asks the shell to delete `item` of the collection at `root` as the sidebar does.
    pub fn delete_item(&mut self, root: &Path, item: ItemPath, cx: &mut Context<Self>) {
        let root = root.to_path_buf();
        cx.emit(WorkspaceEvent::DeleteItem { root, item });
    }

    /// Asks the shell to reveal `folder` of the collection at `root` in the sidebar.
    pub fn reveal_folder(&mut self, root: &Path, folder: ItemPath, cx: &mut Context<Self>) {
        let root = root.to_path_buf();
        cx.emit(WorkspaceEvent::RevealFolder { root, folder });
    }

    /// The newest view of the request `item` in the collection at `root`.
    pub fn request(&self, root: &Path, item: &ItemPath, cx: &App) -> Option<Arc<RequestView>> {
        self.snapshot(root, cx)?.content.requests.get(item).cloned()
    }

    /// Whether `field` of `target` in the collection at `root` has an edit the actor has
    /// not acknowledged yet.
    pub fn in_flight(&self, root: &Path, target: &Target, field: Field, cx: &App) -> bool {
        self.entry(root)
            .is_some_and(|c| c.model.read(cx).in_flight(target, field))
    }

    /// The targets in the collection at `root` with an edit the actor has not acknowledged yet,
    /// once for each such field; empty when it is not open.
    pub fn targets_in_flight(&self, root: &Path, cx: &App) -> Vec<Target> {
        self.entry(root).map_or_else(Vec::new, |c| {
            c.model.read(cx).targets_in_flight().cloned().collect()
        })
    }

    /// Takes every target whose boxes hold text now, over all open collections, in place of the
    /// ones before. Readers are told only of a collection whose snapshot changed with it.
    pub fn set_typing(&mut self, typing: Vec<(PathBuf, Target)>, cx: &mut Context<Self>) {
        let mut by_root: HashMap<PathBuf, HashSet<Target>> = HashMap::new();
        for (root, target) in typing {
            by_root.entry(absolute(&root)).or_default().insert(target);
        }
        for entry in &self.collections {
            let typing = by_root.remove(&entry.root).unwrap_or_default();
            entry.model.update(cx, |m, cx| {
                if m.set_typing(typing) {
                    cx.notify();
                }
            });
        }
    }

    /// Sets how collections are watched and restarts every watcher with it; `None` stops
    /// watching. A collection whose watching failed stays stopped.
    pub fn set_watch_factory(&mut self, factory: Option<WatchFactory>, cx: &mut Context<Self>) {
        self.factory = factory;
        let roots: Vec<PathBuf> = self.collections.iter().map(|c| c.root.clone()).collect();
        for entry in &mut self.collections {
            entry.watcher = None;
            entry.pump = None;
        }
        for root in roots {
            self.sync_watch(&root, cx);
        }
        self.sync_global_watch(cx);
    }

    /// Turns git status on with `options` and refreshes every open collection, or off with
    /// `None`, which clears every collection's state.
    pub fn set_git(&mut self, options: Option<GitOptions>, cx: &mut Context<Self>) {
        let on = options.is_some();
        self.git_options = options;
        if on {
            self.refresh_all_git(cx);
            self.resume_teams(cx);
        } else {
            for entry in &mut self.collections {
                entry.git = None;
                entry.init_offered = false;
            }
            cx.notify();
        }
    }

    /// How git runs for status, or `None` while git is off.
    pub fn git_options(&self) -> Option<&GitOptions> {
        self.git_options.as_ref()
    }

    /// The latest git changes of the collection at `root`; `None` while git is off, before the
    /// first run, without git or a repository, or when `root` is not open.
    pub fn git_changes(&self, root: &Path) -> Option<Arc<GitChanges>> {
        self.entry(root)?.git.clone()
    }

    /// Whether the open collection at `root` may become a new git repository: the last status
    /// found git, no repository and no `.git` there, and it is no team collection, whose
    /// repository the team sync owns. False while git is off.
    pub fn git_init_offered(&self, root: &Path) -> bool {
        self.entry(root)
            .is_some_and(|e| e.init_offered && e.team.is_none())
    }

    /// Re-reads the git status of the collection at `root` off the UI thread; nothing while
    /// git is off or `root` is not open. A request during a run becomes one more run.
    pub fn refresh_git(&mut self, root: &Path, cx: &mut Context<Self>) {
        if self.git_options.is_none() {
            return;
        }
        let Some(entry) = self.entry_mut(root) else {
            return;
        };
        if entry.git_gate.request() {
            let (root, epoch) = (entry.root.clone(), entry.generation);
            self.run_git(root, epoch, cx);
        }
    }

    /// Runs `op` for the collection at `root` off the UI thread, then refreshes its git state.
    /// `None` while git is off. A core error becomes `Failed(text)`: `commit_failure_text` for a
    /// `CommitError`, `to_string()` for a `GitError`.
    pub fn run_git_write(
        &mut self,
        root: &Path,
        op: GitWrite,
        cx: &mut Context<Self>,
    ) -> Option<Task<GitWriteDone>> {
        let options = self.git_options.clone()?;
        let root = absolute(root);
        let dir = root.clone();
        let trash = Arc::clone(&self.trash);
        let work = cx.background_spawn(async move {
            match op {
                GitWrite::Discard(path) => discard(&dir, &[path], trash.as_ref(), &options)
                    .map(GitWriteDone::Discarded)
                    .unwrap_or_else(|e| {
                        let text = e.to_string();
                        GitWriteDone::Failed(match e {
                            // It starts with a file's name, which keeps its case.
                            DiscardError::Git(GitError::NotRemoved { .. }) => text,
                            _ => crate::sentence_case::sentence_case(&text),
                        })
                    }),
                GitWrite::UndoDiscard(done) => undo_discard(&dir, &done, trash.as_ref(), &options)
                    .map(|()| GitWriteDone::Done)
                    .unwrap_or_else(|e| {
                        GitWriteDone::Failed(crate::sentence_case::sentence_case(&e.to_string()))
                    }),
                GitWrite::Stage(paths) => staged_done(stage(&dir, &paths, &options)),
                GitWrite::Unstage(paths) => unstage(&dir, &paths, &options)
                    .map(|()| GitWriteDone::Done)
                    .unwrap_or_else(|e| GitWriteDone::Failed(e.to_string())),
                GitWrite::StageAllBut(kept) => {
                    let staged = stage(&dir, &[Path::new(".")], &options);
                    // Also after a failed stage, which may have taken some of `kept` in by then.
                    let freed = unstage(&dir, &kept, &options);
                    staged_done(staged.and_then(|done| freed.map(|()| done)))
                }
                GitWrite::Commit(message) => commit_done(&dir, &message, &options),
                GitWrite::Init => init_repo(&dir, &options)
                    .map(|_| GitWriteDone::Done)
                    .unwrap_or_else(|e| {
                        GitWriteDone::Failed(crate::sentence_case::sentence_case(&e.to_string()))
                    }),
                GitWrite::CommitAs {
                    name,
                    email,
                    scope,
                    message,
                } => match set_identity(&dir, &name, &email, scope, &options) {
                    Ok(()) => commit_done(&dir, &message, &options),
                    Err(GitError::Malformed(why)) => GitWriteDone::IdentityRefused(why),
                    Err(_) => GitWriteDone::IdentityRefused(IDENTITY_NOT_SAVED.to_owned()),
                },
            }
        });
        // The refresh is requested before the result is handed back, so a view following the
        // workspace sees the new state; a collection closed meanwhile is simply skipped.
        Some(cx.spawn(async move |this, cx| {
            let done = work.await;
            this.update(cx, |w, cx| w.refresh_git(&root, cx)).ok();
            done
        }))
    }

    /// Re-reads the git status of every open collection.
    pub fn refresh_all_git(&mut self, cx: &mut Context<Self>) {
        let roots: Vec<PathBuf> = self.collections.iter().map(|c| c.root.clone()).collect();
        for root in roots {
            self.refresh_git(&root, cx);
        }
    }

    /// How many status runs of the open collection at `root` have finished; a view reloads
    /// what it read from disk when this advances.
    pub fn git_runs(&self, root: &Path) -> u64 {
        self.entry(root).map_or(0, |e| e.git_runs)
    }

    /// Why watching the collection at `root` stopped, or `None` while it is watched or not open.
    pub fn watch_failed(&self, root: &Path) -> Option<&str> {
        self.entry(root)?.watch_failed.as_deref()
    }

    /// Test seam: sets why watching `root` stopped without notifying, so a test can move this
    /// one input of a cached view.
    #[doc(hidden)]
    pub fn set_watch_failed_silently(&mut self, root: &Path, why: Option<String>) {
        if let Some(entry) = self.entry_mut(root) {
            entry.watch_failed = why;
        }
    }

    // The tab a saved panel restores as, while its target still exists; a selection keeps
    // only the members still on disk.
    fn restorable(&self, root: &Path, saved: &SavedPanelKind, cx: &App) -> Option<TabKind> {
        let mut kind = saved.to_tab_kind()?;
        if let (TabKind::RunSelection(items), Some(s)) = (&mut kind, self.snapshot(root, cx)) {
            items.retain(|i| shows_member(&s.content, i));
        }
        self.has_tab_target(root, &kind, cx).then_some(kind)
    }

    // Whether the latest snapshot of `root` still has what a tab of `kind` shows.
    fn has_tab_target(&self, root: &Path, kind: &TabKind, cx: &App) -> bool {
        self.snapshot(root, cx)
            .is_some_and(|s| shows(&s.content, kind))
    }

    // A load result from before the latest load or edit started is stale and dropped; a
    // failed load keeps the previous snapshot.
    fn apply_globals(
        &mut self,
        generation: u64,
        cause: ReloadCause,
        loaded: Result<GlobalEnvironments, OpenError>,
        cx: &mut Context<Self>,
    ) {
        if generation < self.global_gen {
            return;
        }
        self.global_pending = false;
        if let Ok(globals) = loaded {
            self.publish_globals(globals, cause == ReloadCause::Watched, cx);
        }
    }

    // Runs the next queued edit in the background, publishes or reports it, then takes the
    // next, so each op reopens the directory after the previous one's write.
    fn drain_globals(&mut self, cx: &mut Context<Self>) {
        let (Some(dir), Some((op, done))) =
            (self.global_dir.clone(), self.global_queue.pop_front())
        else {
            self.global_draining = false;
            if let Some(cause) = self.global_reload_waiting.take() {
                self.load_globals(cause, cx);
            }
            return;
        };
        self.global_draining = true;
        let store = Arc::clone(&self.store);
        let task = cx.background_spawn(async move {
            let applied = op.apply(dir, &*store);
            (op, applied)
        });
        cx.spawn(async move |this, cx| {
            let (op, applied) = task.await;
            this.update(cx, |w, cx| {
                let outcome = applied.as_ref().map(drop).map_err(String::clone);
                w.finish_edit(&op, applied, cx);
                let _ = done.try_send(outcome);
                w.drain_globals(cx);
            })
        })
        .detach();
    }

    // An edit is never dropped as stale. Before any load succeeded the carry applies to the
    // session's saved name, which `publish_globals` then restores.
    fn finish_edit(
        &mut self,
        op: &GlobalOp,
        applied: Result<GlobalEnvironments, String>,
        cx: &mut Context<Self>,
    ) {
        let globals = match applied {
            Ok(globals) => globals,
            Err(message) => {
                self.global_error = Some(message);
                // This edit may have outrun a new directory's first load, so load it again
                // rather than leave writes waiting on a result that was dropped as stale.
                if self.global_pending {
                    self.load_globals(ReloadCause::Asked, cx);
                }
                cx.notify();
                return;
            }
        };
        self.global_error = None;
        if self.global_loaded {
            self.selected_global = op.carry(self.selected_global.take());
        } else {
            let saved = self.session.read(cx).get().global_environment.clone();
            let moved = op.carry(saved.clone());
            if moved != saved {
                self.session
                    .update(cx, |p, cx| p.update(cx, |s| s.global_environment = moved));
            }
        }
        self.publish_globals(globals, false, cx);
    }

    // Every successful load or edit lands here. The first one applies the session's saved
    // name, so an edit that outran a dropped first load still restores it; later ones keep
    // the current selection while it is listed, else select none.
    fn publish_globals(
        &mut self,
        globals: GlobalEnvironments,
        watched: bool,
        cx: &mut Context<Self>,
    ) {
        let wanted = if self.global_loaded {
            self.selected_global.take()
        } else {
            self.global_loaded = true;
            self.session.read(cx).get().global_environment.clone()
        };
        self.globals = Some(Arc::new(globals));
        self.global_pending = false;
        self.globals_watched = watched;
        self.selected_global = wanted.filter(|n| self.is_global(n));
        self.save_global(cx);
        self.broadcast_globals(cx);
        cx.notify();
    }

    fn is_global(&self, name: &str) -> bool {
        (self.globals.as_ref()).is_some_and(|g| g.environment(name).is_some())
    }

    /// The active global with its snapshot, whether profile or workspace: what actors receive.
    pub fn effective_global(&self) -> Option<(Arc<GlobalEnvironments>, String)> {
        self.global_selection()
    }

    fn global_selection(&self) -> Option<(Arc<GlobalEnvironments>, String)> {
        if let Some(r) = &self.reference
            && let (Some(envs), Some(name)) = (&r.envs, &r.active)
        {
            return Some((Arc::clone(envs), name.clone()));
        }
        Some((self.globals.clone()?, self.selected_global.clone()?))
    }

    // Every actor gets the selection, even an unchanged one, so a fresh snapshot rebuilds
    // their contexts.
    fn broadcast_globals(&mut self, cx: &mut Context<Self>) {
        let roots: Vec<PathBuf> = self.collections.iter().map(|c| c.root.clone()).collect();
        for root in roots {
            let globals = self.global_selection();
            self.send(&root, Command::SetGlobalEnvironment(globals), cx);
        }
    }

    // Writes the active global as the session's when it differs; before any load succeeded
    // the session's entry is kept, so a transient failure never erases it.
    fn save_global(&mut self, cx: &mut Context<Self>) {
        let name = self.selected_global.clone();
        if !self.global_loaded || self.session.read(cx).get().global_environment == name {
            return;
        }
        self.session
            .update(cx, |p, cx| p.update(cx, |s| s.global_environment = name));
    }

    // Runs one status call in the background for the entry of `root` created at `epoch`. Its
    // result lands only on that same entry: closed or reopened since, it is dropped untouched.
    fn run_git(&mut self, root: PathBuf, epoch: u64, cx: &mut Context<Self>) {
        let Some(options) = self.git_options.clone() else {
            return;
        };
        let dir = root.clone();
        // The first run of an open keeps a `.env` there out of git, before the status lists it.
        let guard = (self.entry_mut(&root))
            .is_some_and(|e| !std::mem::replace(&mut e.dotenv_checked, true));
        // The Changes dialog names where a gone row's copy went, which only this call supplies.
        let options = options.check_kept(true);
        let status = cx.background_spawn(async move {
            let dotenv = (guard && dir.join(".env").is_file())
                .then(|| ignore_dotenv(&dir, &options).ok())
                .flatten();
            let result = collection_status_with(&dir, &options);
            // Even a broken `.git` file reads as no repository; init refuses it, so it is not
            // offered.
            let fresh = matches!(result, Ok(GitState::NotARepo))
                && std::fs::symlink_metadata(dir.join(".git")).is_err();
            (dotenv, result, fresh)
        });
        cx.spawn(async move |this, cx| {
            let (dotenv, result, fresh) = status.await;
            this.update(cx, |w, cx| {
                if let Some(message) = dotenv.and_then(dotenv_notice) {
                    cx.emit(WorkspaceEvent::DotenvNotice {
                        root: root.clone(),
                        message,
                    });
                }
                w.finish_git(root, epoch, result, fresh, cx)
            })
        })
        .detach();
    }

    fn finish_git(
        &mut self,
        root: PathBuf,
        epoch: u64,
        result: Result<GitState, GitError>,
        fresh: bool,
        cx: &mut Context<Self>,
    ) {
        let on = self.git_options.is_some();
        let Some(entry) = self.entry_mut(&root).filter(|e| e.generation == epoch) else {
            return;
        };
        entry.git_runs += 1;
        // Git was turned off during the run: its result is stale and nothing is remembered.
        if !on {
            entry.git_gate = RefreshGate::default();
            return;
        }
        // A timeout keeps the last answer, as it keeps the last changes.
        if !matches!(result, Err(GitError::Timeout)) {
            entry.init_offered = fresh;
        }
        let short = match &result {
            Ok(GitState::Repo(repo)) => repo.head.clone(),
            _ => None,
        };
        // An equal state keeps its Arc, so views key a list rebuild on pointer identity; every
        // finished run still notifies, as file contents may change under an unchanged status.
        let next = after_refresh(entry.git.clone(), result);
        if next != entry.git {
            entry.git = next;
        }
        let again = entry.git_gate.finish();
        // A HEAD other than the one last seen may be a pull; the check reads the full ids.
        let moved = short.is_some_and(|short| {
            !(entry.seen_head.as_ref()).is_some_and(|seen| seen.starts_with(short.as_str()))
        });
        cx.notify();
        if moved {
            self.check_head(&root, cx);
        }
        if again {
            self.run_git(root, epoch, cx);
        }
    }

    /// Keeps the open collection at `root` in sync with its team server through `config`,
    /// following `events` for remote changes when given, and opens the conflict copies an
    /// earlier run left. Replaces a loop already running there; nothing when `root` is not open.
    pub fn start_team(
        &mut self,
        root: &Path,
        config: TeamConfig,
        events: Option<EventsConfig>,
        cx: &mut Context<Self>,
    ) {
        let Some(entry) = self.entry_mut(root) else {
            return;
        };
        entry.team = None;
        // Rows of an earlier pull answer no range the loop keeps; its own ask brings them back.
        entry.renames = None;
        let key = entry.root.clone();
        let copies = ConflictCopies::new(config.copies().to_path_buf());
        let role = config.role();
        // Room for one signal: connects nobody has read yet coalesce instead of queueing.
        let (connected, connects) = async_channel::bounded(1);
        // The driver reports from its own thread and may outlive this entry by one status,
        // so a closed channel is ignored there.
        let (out, statuses) = async_channel::unbounded();
        let on_status = Box::new(move |status: &TeamStatus| drop(out.try_send(status.clone())));
        let sync = Arc::new(TeamSync::start(config, on_status));
        let pump_key = key.clone();
        let pump = cx.spawn(async move |this, cx| {
            while let Ok(status) = statuses.recv().await {
                if this
                    .update(cx, |w, cx| w.on_team_status(&pump_key, status, cx))
                    .is_err()
                {
                    break;
                }
            }
            // Only a driver that died mid-pull closes this channel while its entry still holds
            // it (a replaced or closed loop drops this task first), so nothing may stay held.
            let _ = this.update(cx, |w, cx| w.team_loop_ended(&pump_key, cx));
        });
        let events = events.map(|config| follow_team(&sync, &connected, config, cx));
        entry.team = Some(Team {
            status: sync.status(),
            sync,
            copies,
            role,
            connects,
            connected,
            watch: None,
            unplaced: BTreeSet::new(),
            deleted: BTreeSet::new(),
            clashes: Vec::new(),
            told_read_only: false,
            told: None,
            closing: false,
            problem: None,
            ask_renames: false,
            _pump: pump,
            _events: events,
        });
        self.adopt_copies(&key, cx);
        cx.notify();
    }

    /// The latest status of the team sync loop of the collection at `root`; `None` when it has
    /// none or is not open.
    pub fn team_status(&self, root: &Path) -> Option<TeamStatus> {
        Some(self.entry(root)?.team.as_ref()?.status.clone())
    }

    /// The person has seen that the team of the collection at `root` `replaced` its history, so the
    /// next start doesn't tell it again.
    pub fn team_replaced_told(&self, root: &Path, replaced: &Replaced) {
        if let Some(team) = self.entry(root).and_then(|e| e.team.as_ref()) {
            team.sync.replaced_told(replaced);
        }
    }

    /// The folder the team sync loop of the collection at `root` keeps its conflict copies in;
    /// `None` when it has no loop or is not open.
    pub fn team_copies(&self, root: &Path) -> Option<&Path> {
        Some(self.entry(root)?.team.as_ref()?.copies.dir())
    }

    /// The role the team sync loop of the collection at `root` runs with; `None` when it has
    /// no loop or is not open.
    pub fn team_role(&self, root: &Path) -> Option<Role> {
        Some(self.entry(root)?.team.as_ref()?.role)
    }

    /// Gives the team sync loop of the collection at `root` a new role and announces the
    /// change as a team status; nothing when it has no loop.
    pub fn set_team_role(&mut self, root: &Path, role: Role, cx: &mut Context<Self>) {
        let Some(team) = self.entry_mut(root).and_then(|e| e.team.as_mut()) else {
            return;
        };
        team.role = role;
        team.told_read_only &= role == Role::Read;
        team.sync.set_role(role);
        cx.emit(WorkspaceEvent::TeamStatus {
            root: root.to_path_buf(),
        });
        cx.notify();
    }

    /// Hands the running team sync loop at `root` a fresh sign-in: later git calls carry `auth`,
    /// later commits `identity`, and the events stream restarts on `events` (or stops when
    /// `None`). The loop keeps its state; nothing when it has no loop.
    pub fn renew_team(
        &mut self,
        root: &Path,
        auth: TeamAuth,
        identity: Identity,
        events: Option<EventsConfig>,
        cx: &mut Context<Self>,
    ) {
        let Some(team) = self.entry_mut(root).and_then(|e| e.team.as_mut()) else {
            return;
        };
        team.sync.signed_in(auth, identity);
        // Dropping the old stream aborts it before it can report its revoked token.
        team._events = events.map(|config| follow_team(&team.sync, &team.connected, config, cx));
    }

    /// The running team sync loop of the collection at `root`; `None` when it has none.
    pub fn team_sync(&self, root: &Path) -> Option<Arc<TeamSync>> {
        Some(Arc::clone(&self.entry(root)?.team.as_ref()?.sync))
    }

    /// A receiver of a `()` after events connects of the team sync loop at `root`; connects
    /// nobody has read yet coalesce into one. It has one consumer, since a clone splits the
    /// signals. `None` when it has no loop.
    pub fn team_connects(&self, root: &Path) -> Option<async_channel::Receiver<()>> {
        Some(self.entry(root)?.team.as_ref()?.connects.clone())
    }

    /// Keeps `task` alive until the team sync loop at `root` stops or is replaced; dropped at
    /// once when it has no loop.
    pub fn keep_team_watch(&mut self, root: &Path, task: Task<()>) {
        if let Some(team) = self.entry_mut(root).and_then(|e| e.team.as_mut()) {
            team.watch = Some(task);
        }
    }

    /// The bound folders whose team resume is in flight.
    pub(crate) fn team_resumes(&mut self) -> &mut HashSet<PathBuf> {
        &mut self.team_resumes
    }

    /// The in-flight resumes to run again once they land.
    pub(crate) fn team_reruns(&mut self) -> &mut HashSet<PathBuf> {
        &mut self.team_reruns
    }

    // Git just came on: every open collection without a loop resumes, if bound.
    fn resume_teams(&mut self, cx: &mut Context<Self>) {
        let idle: Vec<PathBuf> = (self.collections.iter())
            .filter(|c| c.opened && c.team.is_none())
            .map(|c| c.root.clone())
            .collect();
        for root in idle {
            crate::team_mode::resume(self, &root, cx);
        }
    }

    /// Whether any open collection runs a team sync loop, or a closed one is still pushing.
    pub fn has_teams(&self) -> bool {
        !self.team_closing.is_empty() || self.collections.iter().any(|c| c.team.is_some())
    }

    /// Every team collection's `TeamSync::flush(GIT_TIMEOUT)`, off the main thread. Only for a window
    /// that closes: no team tells of a replaced history or a left-out repository from here on.
    pub fn flush_teams(&mut self, cx: &mut Context<Self>) -> Task<()> {
        for team in self.collections.iter_mut().filter_map(|c| c.team.as_mut()) {
            team.closing = true;
        }
        let open = (self.collections.iter()).filter_map(|c| Some(&c.team.as_ref()?.sync));
        let syncs: Vec<Arc<TeamSync>> = (open.chain(self.team_closing.values()))
            .map(Arc::clone)
            .collect();
        cx.background_spawn(async move {
            for sync in syncs {
                sync.flush(GIT_TIMEOUT);
            }
        })
    }

    // A watched change starts the team loop's debounce toward a commit, and re-checks the
    // clashes, since a local delete's file may have come or gone. `paths` is `None` when events
    // were lost.
    fn team_changed(&mut self, root: &Path, paths: Option<Vec<PathBuf>>, cx: &mut Context<Self>) {
        if let Some(team) = self.entry(root).and_then(|e| e.team.as_ref()) {
            match paths {
                Some(paths) => team.sync.changed_at(paths),
                None => team.sync.changed(),
            }
        }
        if self.refresh_clashes(root) {
            cx.emit(WorkspaceEvent::TeamStatus {
                root: root.to_path_buf(),
            });
            cx.notify();
        }
    }

    // Replays the watcher requests held during a pull against the tree it left.
    fn release(&mut self, root: &Path, held: HeldReload, cx: &mut Context<Self>) {
        let changed = held.all || !held.paths.is_empty();
        let paths: Vec<PathBuf> = held.paths.into_iter().collect();
        if held.all {
            self.send(root, Command::ReloadAll, cx);
        } else if changed {
            self.send(root, Command::Reload(paths.clone()), cx);
        }
        self.refresh_git(root, cx);
        if changed {
            self.team_changed(root, (!held.all).then_some(paths), cx);
        }
    }

    // Releases what a loop that stopped reporting was holding; its stored status stays as is.
    fn team_loop_ended(&mut self, root: &Path, cx: &mut Context<Self>) {
        if let Some(held) = self.entry_mut(root).and_then(|e| e.held.take()) {
            self.release(root, held, cx);
        }
    }

    /// Whether watcher reloads of the collection at `root` are being held until its team sync
    /// loop finishes rewriting the tree.
    pub fn reloads_held(&self, root: &Path) -> bool {
        self.entry(root).is_some_and(|e| e.held.is_some())
    }

    // Stores a driver status; a pull that just left new conflicts opens their copies.
    fn on_team_status(&mut self, root: &Path, status: TeamStatus, cx: &mut Context<Self>) {
        let Some(team) = self.entry_mut(root).and_then(|e| e.team.as_mut()) else {
            return;
        };
        let pulled = matches!(team.status.state, TeamState::Pulling | TeamState::Squashing)
            || team.status.conflicts != status.conflicts;
        let adopt = pulled && !status.conflicts.is_empty();
        // A hook block passes through Committing on every retry, so the last block announced is
        // remembered until the loop settles rather than compared with the previous state.
        let problem = match &status.state {
            TeamState::Blocked(block)
                if !team
                    .problem
                    .as_ref()
                    .is_some_and(|p| same_problem(p, block)) =>
            {
                team.problem = Some(block.clone());
                true
            }
            TeamState::Idle | TeamState::ReadOnly { .. } | TeamState::Offline => {
                team.problem = None;
                false
            }
            _ => false,
        };
        team.ask_renames |= pulled;
        let replaced = !team.closing && status.replaced.is_some() && status.replaced != team.told;
        if replaced {
            team.told.clone_from(&status.replaced);
        }
        let (mut folders, mut notes) = match team.closing {
            true => Default::default(),
            false => (status.left_out.clone(), status.submodules.clone()),
        };
        // Each time a submodule is set back is news of its own, so once its name is gone from the
        // status it is told again.
        let behind = status.submodules.behind.clone();
        team.status = status;
        let settled = !rewriting(&team.status.state);
        let ask = settled && std::mem::take(&mut team.ask_renames);
        if settled && let Some(held) = self.entry_mut(root).and_then(|e| e.held.take()) {
            self.release(root, held, cx);
        }
        if adopt {
            self.adopt_copies(root, cx);
        }
        if ask {
            self.ask_secret_renames(root, cx);
        }
        self.refresh_clashes(root);
        cx.emit(WorkspaceEvent::TeamStatus {
            root: root.to_path_buf(),
        });
        if problem {
            cx.emit(WorkspaceEvent::TeamProblem {
                root: root.to_path_buf(),
            });
        }
        if replaced {
            cx.emit(WorkspaceEvent::TeamReplaced {
                root: root.to_path_buf(),
            });
        }
        (self.told_left_out).retain(|(of, name, told)| {
            *told != Told::Behind || of != root || behind.contains(name)
        });
        let mut keep_new = |names: &mut Vec<String>, told| {
            names.retain(|n| (self.told_left_out).insert((root.to_path_buf(), n.clone(), told)));
        };
        keep_new(&mut folders, Told::Repository);
        keep_new(&mut notes.left_out, Told::LeftOut);
        keep_new(&mut notes.behind, Told::Behind);
        if !folders.is_empty() {
            cx.emit(WorkspaceEvent::TeamLeftOut {
                root: root.to_path_buf(),
                folders,
            });
        }
        if !notes.left_out.is_empty() || !notes.behind.is_empty() {
            cx.emit(WorkspaceEvent::TeamSubmodules {
                root: root.to_path_buf(),
                notes,
            });
        }
        cx.notify();
    }

    /// Whether the team collection at `root` refuses edits and writes: its role is Read or its
    /// loop is read-only.
    pub fn is_team_read_only(&self, root: &Path) -> bool {
        self.entry(root)
            .and_then(|e| e.team.as_ref())
            .is_some_and(|t| {
                t.role == Role::Read || matches!(t.status.state, TeamState::ReadOnly { .. })
            })
    }

    /// The clashes of the team collection at `root` the editor cannot open: unplaced conflict
    /// copies, sorted, then the unsettled conflicted local deletes whose file is still there.
    /// Read from memory: the list is re-checked on disk only when the loop reports, the
    /// watcher reloads, or a clash is settled, moved or placed.
    pub fn team_clashes(&self, root: &Path) -> Vec<Clash> {
        (self.entry(root).and_then(|e| e.team.as_ref()))
            .map_or_else(Vec::new, |t| t.clashes.clone())
    }

    // Re-checks the clash list of `root`'s team against the disk; whether it changed.
    fn refresh_clashes(&mut self, root: &Path) -> bool {
        let Some(entry) = self.entry_mut(root) else {
            return false;
        };
        let Some(team) = entry.team.as_mut() else {
            return false;
        };
        let fresh = clashes_on_disk(&entry.root, team);
        let changed = fresh != team.clashes;
        team.clashes = fresh;
        changed
    }

    /// The secret rename rows the last ask found for the team collection at `root`; `None`
    /// with no team loop, no pending pull range or no answer yet.
    pub fn team_renames(&self, root: &Path) -> Option<RenameRows> {
        let entry = self.entry(root)?;
        entry.team.as_ref()?;
        entry.renames.clone()
    }

    /// The secret rename rows of the collection at `root`, team-bound or not; `None` with no
    /// pull or check waiting for an answer.
    pub fn secret_renames(&self, root: &Path) -> Option<RenameRows> {
        self.entry(root)?.renames.clone()
    }

    /// The full id of the last HEAD the app saw for the collection at `root`.
    pub fn seen_head(&self, root: &Path) -> Option<String> {
        self.entry(root)?.seen_head.clone()
    }

    /// How many HEAD checks of the collection at `root` have finished, with any rename ask
    /// they made; a test seam to wait on.
    #[doc(hidden)]
    pub fn pull_checks(&self, root: &Path) -> u64 {
        self.entry(root).map_or(0, |e| e.pull_checks)
    }

    /// Test seam: sets the rename rows of `root`'s team without asking or settling, so a test
    /// can reach states an ask cannot.
    #[doc(hidden)]
    pub fn set_team_renames(&mut self, root: &Path, rows: RenameRows) {
        if let Some(entry) = self.entry_mut(root).filter(|e| e.team.is_some()) {
            entry.renames = Some(rows);
        }
    }

    /// Asks the actor which stored secrets the pending pull range of `root`'s team left under
    /// an old name; with no pending range the rows go. Outside team mode the open rows' range is
    /// asked again. Without git nothing is asked.
    pub fn ask_secret_renames(&mut self, root: &Path, cx: &mut Context<Self>) {
        let Some(entry) = self.entry_mut(root) else {
            return;
        };
        let (range, copies) = match entry.team.as_ref() {
            Some(team) => match team.sync.pending_renames() {
                Some(range) => (range, Some(team.copies.clone())),
                None => {
                    if entry.renames.take().is_some() {
                        self.renames_changed(root, cx);
                    }
                    return;
                }
            },
            None => match entry.renames.as_ref() {
                Some(rows) => (rows.range().clone(), None),
                None => return,
            },
        };
        if let Some(ask) = self.find_secret_renames(root, range, copies, Ask::Refresh, cx) {
            ask.detach();
        }
    }

    // Sends the actor a rename scan of `range` and hands its answer to `found_secret_renames`;
    // the task ends once the rows are updated, and says whether any are left to show.
    fn find_secret_renames(
        &mut self,
        root: &Path,
        range: PullRange,
        copies: Option<ConflictCopies>,
        ask: Ask,
        cx: &mut Context<Self>,
    ) -> Option<Task<bool>> {
        let git = self.git_options.clone()?;
        let (reply, found) = async_channel::bounded(1);
        let command = Command::FindSecretRenames {
            range: range.clone(),
            copies,
            git,
            reply,
        };
        self.send(root, command, cx)?;
        let key = absolute(root);
        Some(cx.spawn(async move |this, cx| {
            let Ok(found) = found.recv().await else {
                return false;
            };
            this.update(cx, |w, cx| {
                w.found_secret_renames(&key, range, found, ask, cx)
            })
            .unwrap_or(false)
        }))
    }

    // Takes an ask's answer: a good one refreshes the rows and finishes the values typed again,
    // a failed one marks the rows so the range stays. A pull's answer widens rows still open
    // from an earlier one and is announced; whether anything is left to show.
    fn found_secret_renames(
        &mut self,
        root: &Path,
        mut range: PullRange,
        found: Result<SecretRenames, String>,
        ask: Ask,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(entry) = self.entry_mut(root) else {
            return false;
        };
        if ask == Ask::Pull {
            entry.pull_checks += 1;
            if let Some(rows) = entry.renames.as_ref() {
                range = PullRange::new(rows.range().from.clone(), range.to);
            }
        }
        let reentering = match found {
            Ok(found) => match entry.renames.as_mut() {
                Some(rows) => {
                    rows.refresh(range, found);
                    rows.reentering()
                }
                None => entry
                    .renames
                    .insert(RenameRows::new(range, found))
                    .reentering(),
            },
            Err(message) => {
                let empty = || RenameRows::new(range, SecretRenames::new(Vec::new(), 0));
                entry.renames.get_or_insert_with(empty).fail(message);
                Vec::new()
            }
        };
        for (from, to) in reentering {
            self.finish_reentered(root, from, to, false, cx);
        }
        self.settle_renames(root, cx);
        let rows = self.entry(root).and_then(|e| e.renames.as_ref());
        let show = rows.is_some_and(|r| !r.open_rows().is_empty() || r.failed().is_some());
        if show && ask == Ask::Pull {
            cx.emit(WorkspaceEvent::SecretRenames {
                root: absolute(root),
            });
        }
        show
    }

    /// Looks for stored secrets the commits from `ORIG_HEAD` to `HEAD` of the collection at
    /// `root` left under an old name, as after a pull, and replaces its rows with what it
    /// finds. Resolves to whether there are rows or a failure to show; a team collection keeps
    /// the rows of its own pending range.
    pub fn check_secret_renames(&mut self, root: &Path, cx: &mut Context<Self>) -> Task<bool> {
        let (Some(git), Some(entry)) = (self.git_options.clone(), self.entry(root)) else {
            return Task::ready(false);
        };
        if entry.team.is_some() {
            let rows = entry.renames.as_ref();
            return Task::ready(rows.is_some_and(|r| !r.open_rows().is_empty()));
        }
        let dir = entry.root.clone();
        let range = cx.background_spawn(async move {
            PullRange::to_head(&dir, "ORIG_HEAD", &git).ok().flatten()
        });
        let key = absolute(root);
        cx.spawn(async move |this, cx| {
            let Some(range) = range.await else {
                return false;
            };
            let ask = this.update(cx, |w, cx| {
                if let Some(entry) = w.entry_mut(&key) {
                    entry.renames = None;
                }
                w.find_secret_renames(&key, range, None, Ask::Refresh, cx)
            });
            match ask.ok().flatten() {
                Some(task) => task.await,
                None => false,
            }
        })
    }

    // Reads the full id of HEAD for the collection at `root` and, outside team mode, offers the
    // renames of a move forward from the HEAD last seen. One check runs at a time; a request
    // meanwhile runs once more after it.
    fn check_head(&mut self, root: &Path, cx: &mut Context<Self>) {
        // A pull reads HEAD once it ends; a check mid-pull would take its HEAD as already seen.
        if self.held_by(root, Hold::Pull) {
            return;
        }
        let Some(entry) = self.entry_mut(root) else {
            return;
        };
        if entry.head_gate.request() {
            self.run_head_check(root, cx);
        }
    }

    fn run_head_check(&mut self, root: &Path, cx: &mut Context<Self>) {
        let switching = self.held_by(root, Hold::Switch);
        let remembered = self.remembered_head(root, cx);
        let Some(git) = self.git_options.clone() else {
            if let Some(entry) = self.entry_mut(root) {
                entry.head_gate = RefreshGate::default();
            }
            return;
        };
        let Some(entry) = self.entry_mut(root) else {
            return;
        };
        // A check that starts or ends inside the app's own switch only records where it landed.
        let offer = !std::mem::take(&mut entry.adopt_head) && !switching;
        let (switches, epoch) = (entry.switches, entry.generation);
        let seen = entry.seen_head.clone().or(remembered);
        let dir = entry.root.clone();
        let work = cx.background_spawn(async move {
            let head = PullRange::to_head(&dir, "HEAD", &git).ok().flatten();
            let range = match (&seen, &head) {
                (Some(seen), Some(_)) if offer => {
                    PullRange::forward(&dir, seen, &git).ok().flatten()
                }
                _ => None,
            };
            (head.map(|h| h.to), range)
        });
        let key = absolute(root);
        cx.spawn(async move |this, cx| {
            let (head, range) = work.await;
            this.update(cx, |w, cx| {
                w.head_checked(&key, epoch, switches, head, range, cx)
            })
            .ok();
        })
        .detach();
    }

    fn head_checked(
        &mut self,
        root: &Path,
        epoch: u64,
        switches: u64,
        head: Option<String>,
        range: Option<PullRange>,
        cx: &mut Context<Self>,
    ) {
        let Some(entry) = self.entry_mut(root).filter(|e| e.generation == epoch) else {
            return;
        };
        let range = range.filter(|_| entry.switches == switches && entry.team.is_none());
        if head.is_some() {
            entry.seen_head = head.clone();
        }
        let again = entry.head_gate.finish();
        let asked =
            range.and_then(|range| self.find_secret_renames(root, range, None, Ask::Pull, cx));
        match asked {
            Some(task) => task.detach(),
            None => {
                if let Some(entry) = self.entry_mut(root) {
                    entry.pull_checks += 1;
                }
            }
        }
        if let Some(head) = head {
            self.remember_head(root, head, cx);
        }
        if again {
            self.run_head_check(root, cx);
        }
        cx.notify();
    }

    /// Moves each stored secret of `moves` from its old name to its new one; a move that works
    /// answers its row, one that fails shows its error there.
    pub fn move_secret_renames(
        &mut self,
        root: &Path,
        moves: Vec<(SecretName, SecretName)>,
        cx: &mut Context<Self>,
    ) {
        let froms: Vec<SecretName> = moves.iter().map(|(from, _)| from.clone()).collect();
        let (reply, moved) = async_channel::bounded(1);
        let command = Command::MoveSecretRenames { moves, reply };
        if self.send(root, command, cx).is_none() {
            return;
        }
        let key = absolute(root);
        cx.spawn(async move |this, cx| {
            let Ok(results) = moved.recv().await else {
                return;
            };
            this.update(cx, |w, cx| {
                w.update_renames(&key, cx, |rows| {
                    for (from, result) in froms.iter().zip(results) {
                        match result {
                            Ok(()) => rows.answer(from),
                            Err(message) => rows.set_error(from, message),
                        }
                    }
                })
            })
            .ok();
        })
        .detach();
    }

    /// Opens `root`'s environments with a new `to` row, as adding a variable does, and then
    /// marks the row of `from` as typed again under `to`; with no tab opened the row stays open.
    /// The old key goes once that value is saved.
    pub fn reenter_secret(
        &mut self,
        root: &Path,
        from: SecretName,
        to: SecretName,
        cx: &mut Context<Self>,
    ) {
        let root = absolute(root);
        let intent = EnvIntent {
            select: Some(to.environment.clone()),
            add_var: to.variable.clone(),
            create: false,
        };
        // Stored before the tab opens, so an open editor's observer sees it on the notify;
        // dropped again when no tab opens, so a later reopen cannot apply it. The row is marked
        // only once the tab is open, or it would hide with nowhere to type the value.
        self.env_intents.insert(root.clone(), intent);
        if self
            .open_settings(&root, TabKind::Environments, cx)
            .is_none()
        {
            self.env_intents.remove(&root);
            return;
        }
        self.update_renames(&root, cx, |rows| rows.reenter(from, to));
    }

    /// Leaves the stored secret of `from` where it is and closes its row.
    pub fn dismiss_secret_rename(
        &mut self,
        root: &Path,
        from: &SecretName,
        cx: &mut Context<Self>,
    ) {
        self.update_renames(root, cx, |rows| rows.answer(from));
    }

    // Changes `root`'s rows, if it has any, then clears the range when nothing is left.
    fn update_renames(
        &mut self,
        root: &Path,
        cx: &mut Context<Self>,
        change: impl FnOnce(&mut RenameRows),
    ) {
        let Some(rows) = self.entry_mut(root).and_then(|e| e.renames.as_mut()) else {
            return;
        };
        change(rows);
        self.settle_renames(root, cx);
    }

    // Clears the pending range once the rows allow it. A range a newer pull widened stays,
    // with its rows, for the ask that pull brings.
    // Outside team mode there is no stored range, so settled rows simply go.
    fn settle_renames(&mut self, root: &Path, cx: &mut Context<Self>) {
        if let Some(entry) = self.entry_mut(root)
            && let Some(rows) = entry.renames.as_ref()
            && rows.settle_now()
            && (entry.team.as_ref()).is_none_or(|t| t.sync.renames_settled(rows.range()))
        {
            entry.renames = None;
        }
        self.renames_changed(root, cx);
    }

    fn renames_changed(&mut self, root: &Path, cx: &mut Context<Self>) {
        cx.emit(WorkspaceEvent::TeamStatus {
            root: root.to_path_buf(),
        });
        cx.notify();
    }

    /// Settles the clash at `rel` of the team collection at `root` off the UI thread; the loop
    /// then commits the change. UseMine puts a copy's bytes in place; KeepTheirs drops the copy or
    /// keeps their file; DeleteAgain (and UseMine of a local delete) moves the file to the trash,
    /// and only DeleteWithoutTrash deletes it without one. The error says why the clash stays open.
    /// An answer to a clash that is being settled does nothing.
    pub fn settle_clash(
        &mut self,
        root: &Path,
        rel: &str,
        answer: ClashAnswer,
        cx: &mut Context<Self>,
    ) -> Task<Result<(), String>> {
        // Asked before the list is read again, where the clash may be gone already.
        if (self.entry(root)).is_some_and(|e| e.settling.contains_key(rel)) {
            return Task::ready(Ok(()));
        }
        // Only paths the loop itself listed are touched, so `rel` never leaves the root.
        self.refresh_clashes(root);
        let Some(clash) = (self.team_clashes(root).into_iter()).find(|c| c.rel == rel) else {
            return Task::ready(Err("it is not a clash any more".into()));
        };
        if answer != ClashAnswer::KeepTheirs && self.is_team_read_only(root) {
            return Task::ready(Err("you can only read this collection".into()));
        }
        let trash = Arc::clone(&self.trash);
        let Some((entry, copies)) = self.entry_mut(root).and_then(|e| {
            let copies = e.team.as_ref()?.copies.clone();
            Some((e, copies))
        }) else {
            return Task::ready(Err("it is not a clash any more".into()));
        };
        let (key, epoch) = (entry.root.clone(), entry.generation);
        let (working, worked) = async_channel::bounded(1);
        entry.settling.insert(rel.to_owned(), worked);
        let (dir, on_disk) = (key.clone(), clash.clone());
        let work = cx.background_spawn(async move {
            let done = settle_on_disk(&copies, &dir, &on_disk, answer, trash.as_ref());
            drop(working);
            done
        });
        // The caller may drop its task, so the outcome is recorded by one of its own.
        let (tx, rx) = async_channel::bounded(1);
        cx.spawn(async move |this, cx| {
            let done = work.await;
            let ok = done.is_ok();
            this.update(cx, |w, cx| w.clash_settled(&key, epoch, &clash, ok, cx))
                .ok();
            tx.try_send(done).ok();
        })
        .detach();
        cx.background_spawn(async move { rx.recv().await.unwrap_or(Ok(())) })
    }

    // Takes the end of an answer to `clash` in the open generation `epoch`: it can be answered
    // again, and a settled one leaves the list and starts the loop toward a commit.
    fn clash_settled(
        &mut self,
        root: &Path,
        epoch: u64,
        clash: &Clash,
        ok: bool,
        cx: &mut Context<Self>,
    ) {
        let Some(entry) = self.entry_mut(root).filter(|e| e.generation == epoch) else {
            return;
        };
        entry.settling.remove(&clash.rel);
        if ok && let Some(team) = entry.team.as_mut() {
            let (listed, kept) = match clash.kind {
                ClashKind::Copy => (&mut team.unplaced, team.copies.dir().to_path_buf()),
                ClashKind::DeletedLocally => (&mut team.deleted, team.copies.marks_dir()),
            };
            // A pull may have kept a new one meanwhile, which is a clash of its own.
            let gone = std::fs::symlink_metadata(kept.join(&clash.rel))
                .is_err_and(|e| e.kind() == std::io::ErrorKind::NotFound);
            if gone {
                listed.remove(&clash.rel);
            }
            team.sync.changed();
        }
        self.refresh_clashes(root);
        if ok {
            // A settled clash may release renames it held back.
            self.ask_secret_renames(root, cx);
        }
        cx.emit(WorkspaceEvent::TeamStatus {
            root: root.to_path_buf(),
        });
        cx.notify();
    }

    // Reads the conflicted local deletes kept on disk, then sends every conflict copy of `root`'s
    // team to its request; a copy with no request path, or one the actor answers it could not
    // open, is listed as a clash instead.
    fn adopt_copies(&mut self, root: &Path, cx: &mut Context<Self>) {
        let Some(team) = self.entry_mut(root).and_then(|e| e.team.as_mut()) else {
            return;
        };
        let copies = team.copies.clone();
        team.deleted = copies.deleted().unwrap_or_default().into_iter().collect();
        let mut sends = Vec::new();
        for rel in copies.list().unwrap_or_default() {
            match ItemPath::new(&rel) {
                Some(item) => sends.push((item, rel)),
                None => drop(team.unplaced.insert(rel)),
            }
        }
        self.refresh_clashes(root);
        let key = absolute(root);
        for (item, rel) in sends {
            let (reply, adopted) = async_channel::bounded(1);
            let copies = copies.clone();
            let command = Command::AdoptCopy {
                item,
                copies,
                rel: rel.clone(),
                reply,
            };
            self.send(root, command, cx);
            let key = key.clone();
            // A dropped sender means the actor is gone, so the list stays as it was.
            cx.spawn(async move |this, cx| {
                let Ok(adopted) = adopted.recv().await else {
                    return;
                };
                this.update(cx, |w, cx| w.placed(&key, rel, adopted, cx))
                    .ok();
            })
            .detach();
        }
    }

    // Moves the unopened copies and local-delete marks under `from` to `to` with their files,
    // so their clashes stay offered at the new path; the actor moves the copies it opened.
    fn follow_team_move(
        &mut self,
        root: &Path,
        from: &ItemPath,
        to: &ItemPath,
        cx: &mut Context<Self>,
    ) {
        let Some(team) = self.entry_mut(root).and_then(|e| e.team.as_mut()) else {
            return;
        };
        let copies = team.copies.clone();
        let moved = carry_clashes(&mut team.unplaced, from, to, |a, b| copies.rename(a, b))
            | carry_clashes(&mut team.deleted, from, to, |a, b| {
                copies.rename_deleted(a, b)
            });
        if self.refresh_clashes(root) || moved {
            cx.emit(WorkspaceEvent::TeamStatus {
                root: root.to_path_buf(),
            });
        }
    }

    // Records the actor's answer for the copy at `rel`; a change of the clash list is a status.
    fn placed(&mut self, root: &Path, rel: String, adopted: bool, cx: &mut Context<Self>) {
        let Some(team) = self.entry_mut(root).and_then(|e| e.team.as_mut()) else {
            return;
        };
        if adopted {
            team.unplaced.remove(&rel);
        } else {
            team.unplaced.insert(rel);
        }
        if self.refresh_clashes(root) {
            cx.emit(WorkspaceEvent::TeamStatus {
                root: root.to_path_buf(),
            });
            cx.notify();
        }
    }

    /// The open generation of the collection at `root`, if it is open; see
    /// [`CollectionEntry::generation`].
    pub fn generation(&self, root: &Path) -> Option<u64> {
        self.entry(root).map(CollectionEntry::generation)
    }

    fn entry(&self, root: &Path) -> Option<&CollectionEntry> {
        let root = absolute(root);
        self.collections.iter().find(|c| c.root == root)
    }

    fn entry_mut(&mut self, root: &Path) -> Option<&mut CollectionEntry> {
        let root = absolute(root);
        self.collections.iter_mut().find(|c| c.root == root)
    }

    // Each model update is either its open failing (legacy or not), which drops the entry, or
    // snapshots: the first one records the root, and every one hands over its notices exactly once.
    // Views redraw from the model on every update, so each one notifies.
    fn changed(
        &mut self,
        root: &Path,
        generation: u64,
        model: Entity<CollectionModel>,
        cx: &mut Context<Self>,
    ) {
        // Notify before emitting notices: the sidebar's example-delete handling relies on it.
        cx.notify();
        if let Some(error) = model.read(cx).open_error().map(str::to_owned) {
            self.collections.retain(|c| c.root != root);
            crate::notice_log::collection_closed(root, generation, cx);
            self.reveal_pending.take_if(|r| r.as_path() == root);
            self.awaiting.retain(|a| a.root != root);
            self.drafts.retain(|(r, _)| r != root);
            self.draft_keys.retain(|(r, _), _| r != root);
            self.saved_drafts.retain(|(r, _), _| r != root);
            self.draft_imports.retain(|(r, _), _| r != root);
            self.restoring.remove(root);
            self.restore_ids.retain(|(r, _), _| r != root);
            self.trashed_tabs.retain(|(r, _), _| r != root);
            self.restores.retain(|(r, _), _| r != root);
            let tabs = &self.tabs;
            self.kept_views.retain(|t, _| tabs.get(*t).is_some());
            // What only waits for its file is still the person's open collection.
            if !model.read(cx).is_unwritten() {
                self.forget_open(root, cx);
            }
            let root = root.to_path_buf();
            let model = model.read(cx);
            let event = if model.is_legacy() {
                WorkspaceEvent::LegacyFormat { root }
            } else if model.is_empty_folder() {
                WorkspaceEvent::EmptyFolder { root }
            } else {
                WorkspaceEvent::OpenFailed {
                    root,
                    message: error,
                }
            };
            cx.emit(event);
            return;
        }
        let first = model.read(cx).snapshot().is_some()
            && self
                .collections
                .iter_mut()
                .find(|c| c.root == root)
                .is_some_and(|c| !std::mem::replace(&mut c.opened, true));
        if first {
            if !self.is_scratch(root) {
                self.remember(root, cx);
            }
            cx.emit(WorkspaceEvent::Opened(root.to_path_buf()));
            self.restore_tabs(root, cx);
            if !self.restore_environment(root, cx) && !self.chose_no_environment(root, cx) {
                // With no saved choice, take the collection's preset default, which an import
                // records, then its only environment; each only while that environment exists.
                let names = self.environments(root, cx);
                let preset = self.snapshot(root, cx).and_then(|s| {
                    let presets = s.content.collection.presets.as_ref()?;
                    Some(presets.default_environment().to_owned())
                });
                let only = match names.as_slice() {
                    [only] => Some(only.clone()),
                    _ => None,
                };
                let pick = preset.filter(|n| names.contains(n));
                if let Some(name) = pick.or(only) {
                    self.send(root, Command::SelectEnvironment(Some(name)), cx);
                }
            }
            // After the environment, so the actor builds the routes in the restored one.
            if self.remembered_mock(root, cx) {
                self.set_mock(root, true, cx);
            }
            if self.entry(root).is_some_and(|e| e.team.is_none()) {
                crate::team_mode::resume(self, root, cx);
            }
        }
        // Refresh git on the first snapshot and once the reply covering our own write lands.
        let acked = model.read(cx).snapshot().map_or(0, |s| s.acked);
        let mut wrote = false;
        if let Some(entry) = self.collections.iter_mut().find(|c| c.root == root)
            && entry.git_write.is_some_and(|id| acked >= id)
        {
            entry.git_write = None;
            wrote = true;
        }
        if first || wrote {
            self.refresh_git(root, cx);
        }
        self.mirror_environment(root, cx);
        self.check_busy(root, cx);
        let notices = model.update(cx, |m, _| m.take_notices());
        self.settle_approvals(root, &notices, cx);
        self.remember_saved_links(root, &notices, cx);
        self.prune_tabs(root, &notices, cx);
        self.finish_cross_saves(cx);
        if !notices.is_empty() {
            cx.emit(WorkspaceEvent::Notices {
                root: root.to_path_buf(),
                notices,
                generation,
            });
        }
        if model.read(cx).snapshot().is_some() {
            cx.emit(WorkspaceEvent::Delivered {
                root: root.to_path_buf(),
                acked,
                generation,
            });
        }
        self.sync_watch(root, cx);
        self.refresh_mock(root, cx);
        self.persist_tabs(cx);
    }

    // Starts the watcher of a loaded collection when a factory is set and it has neither a
    // watcher nor a failure, then hands it the snapshot's directories whenever they changed.
    fn sync_watch(&mut self, root: &Path, cx: &mut Context<Self>) {
        let Some(snapshot) = self.snapshot(root, cx) else {
            return;
        };
        let factory = self.factory.clone();
        let Some(entry) = self.collections.iter_mut().find(|c| c.root == root) else {
            return;
        };
        if let Some(factory) = factory
            && entry.watcher.is_none()
            && entry.watch_failed.is_none()
        {
            let (out, messages) = async_channel::unbounded();
            entry.watcher = Some(CollectionWatcher::start(
                root.to_path_buf(),
                factory,
                out,
                cx,
            ));
            entry.dirs.clear();
            let key = root.to_path_buf();
            entry.pump = Some(cx.spawn(async move |this, cx| {
                while let Ok(msg) = messages.recv().await {
                    if this.update(cx, |w, cx| w.on_watch(&key, msg, cx)).is_err() {
                        break;
                    }
                }
            }));
        }
        let Some(watcher) = &entry.watcher else {
            return;
        };
        let dirs: BTreeSet<PathBuf> = snapshot.content.dirs.iter().cloned().collect();
        if dirs != entry.dirs {
            watcher.set_dirs(dirs.clone());
            entry.dirs = dirs;
        }
    }

    // Turns a watcher message into a reload through `send`. A failure drops only the watcher:
    // this runs inside the pump, which ends by itself once the finished loop closes its channel.
    fn on_watch(&mut self, root: &Path, msg: WatchMsg, cx: &mut Context<Self>) {
        // A pull, a team pull and a team squash leave a half-moved tree while git writes files,
        // which a reload would show as vanished requests; it is read once it is done.
        let pulling = self.held_by(root, Hold::Pull);
        if !matches!(msg, WatchMsg::Failed(_))
            && let Some(entry) = self.entry_mut(root)
            && (pulling
                || entry
                    .team
                    .as_ref()
                    .is_some_and(|t| rewriting(&t.status.state)))
        {
            let held = entry.held.get_or_insert_with(HeldReload::default);
            match msg {
                WatchMsg::Paths(paths) => held.paths.extend(paths),
                WatchMsg::Rescan => held.all = true,
                _ => {}
            }
            return;
        }
        match msg {
            WatchMsg::Paths(paths) => {
                self.send(root, Command::Reload(paths.clone()), cx);
                self.refresh_git(root, cx);
                self.team_changed(root, Some(paths), cx);
            }
            WatchMsg::Git => {
                self.refresh_git(root, cx);
                // Resolving a conflict may change only git's own files. A held commit writes
                // nothing, so it can't wake itself; a refused one stages files and would loop.
                if let Some(team) = self.entry(root).and_then(|e| e.team.as_ref())
                    && matches!(team.status.state, TeamState::Blocked(Block::Held { .. }))
                {
                    team.sync.changed();
                }
            }
            WatchMsg::Rescan => {
                self.send(root, Command::ReloadAll, cx);
                self.refresh_git(root, cx);
                self.team_changed(root, None, cx);
            }
            WatchMsg::Failed(message) => {
                let Some(entry) = self.collections.iter_mut().find(|c| c.root == root) else {
                    return;
                };
                entry.watcher = None;
                entry.watch_failed = Some(message.clone());
                cx.emit(WorkspaceEvent::WatchFailed {
                    root: root.to_path_buf(),
                    message,
                });
                cx.notify();
            }
        }
    }

    // Reopens the tabs the session saved for `root`, skipping items that are no longer
    // requests. The saved preview comes back as a preview only while no other root's preview
    // is open, since opening a preview replaces the one there is.
    fn restore_tabs(&mut self, root: &Path, cx: &mut Context<Self>) {
        let before = self.tabs.active().map(|e| e.id);
        let (order, preview, saved_active, active_draft, pinned) = self
            .session
            .read(cx)
            .get()
            .collections
            .get(root)
            .map(|c| {
                (
                    c.saved_order(),
                    c.preview.clone(),
                    c.active.clone(),
                    c.active_draft.clone(),
                    c.pinned.clone(),
                )
            })
            .unwrap_or_default();
        // Every tab comes back in one pass in saved order, each only while its target still
        // exists, so a dropped tab shifts nothing. Examples and panels come back permanent.
        // The last restored request is the active tab when no saved one applies.
        let mut active = before;
        let mut pinned_panels = Vec::new();
        for saved in order {
            match saved {
                SavedTab::Request(name) => {
                    let Some(item) = ItemPath::new(&name) else {
                        continue;
                    };
                    if self.request(root, &item, cx).is_some() {
                        let as_preview = preview.as_ref() == Some(&name)
                            && !self.tabs.entries().iter().any(|e| e.preview);
                        active = Some(self.tabs.open(root, TabKind::Request(item), as_preview));
                    }
                }
                SavedTab::Example(saved) => {
                    let Some(item) = ItemPath::new(&saved.item) else {
                        continue;
                    };
                    let kind = TabKind::Example {
                        item,
                        index: saved.index,
                    };
                    if self.has_tab_target(root, &kind, cx) {
                        self.tabs.open(root, kind, false);
                    }
                }
                SavedTab::Panel(saved) => {
                    let Some(kind) = self.restorable(root, &saved, cx) else {
                        continue;
                    };
                    // A runner plans when its view opens, so this delivery's prune must not
                    // re-plan it.
                    let snapshot = self.snapshot(root, cx);
                    let record = snapshot.and_then(|s| runner_record(&s.content, &kind, None));
                    let id = self.tabs.open(root, kind, false);
                    if let Some(record) = record {
                        self.runner_members.insert(id, record);
                    }
                    // A selection may lose members, so its pin is matched by what was saved.
                    if pinned.contains(&SavedTab::Panel(saved)) {
                        pinned_panels.push(id);
                    }
                }
            }
        }
        // Pinned tabs are pinned last, in their current order, so they end up first and
        // keep their relative order.
        let again: Vec<TabId> = self
            .tabs
            .entries()
            .iter()
            .filter(|e| e.root == root)
            .filter(|e| {
                pinned_panels.contains(&e.id)
                    || saved_tab_of(&e.kind).is_some_and(|t| pinned.contains(&t))
            })
            .map(|e| e.id)
            .collect();
        for id in again {
            self.tabs.set_pinned(id, true);
        }
        // The saved active tab wins; failing that, an active tab another root's restore
        // brought back stays active, else the last restored request does.
        let wanted = saved_active.and_then(|t| match t {
            SavedTab::Request(name) => ItemPath::new(&name).map(TabKind::Request),
            SavedTab::Example(e) => ItemPath::new(&e.item).map(|item| TabKind::Example {
                item,
                index: e.index,
            }),
            SavedTab::Panel(kind) => self.restorable(root, &kind, cx),
        });
        let found = wanted.and_then(|kind| {
            self.tabs
                .entries()
                .iter()
                .find(|e| e.root == root && e.kind == kind)
                .map(|e| e.id)
        });
        if let Some(id) = found {
            self.tabs.activate(id);
            self.restored_active = Some(id);
        } else if let Some(id) = before.filter(|id| Some(*id) == self.restored_active) {
            self.tabs.activate(id);
        } else if let Some(id) = active {
            self.tabs.activate(id);
        }
        self.restore_drafts(root, active_draft, found, cx);
    }

    // Reopens the store's kept drafts of `root` unsaved, with their history keys, in their saved
    // folder or the root when it is gone; the last answer picks the active tab.
    fn restore_drafts(
        &mut self,
        root: &Path,
        active_draft: Option<String>,
        saved_active: Option<TabId>,
        cx: &mut Context<Self>,
    ) {
        let Some(store) = cx.try_global::<draft_store::Drafts>().map(|d| d.0.clone()) else {
            return;
        };
        let Some(content) = self.snapshot(root, cx).map(|s| s.content.clone()) else {
            return;
        };
        let files = store.update(cx, |s, cx| s.take_root(root, cx));
        let mut sent = 0;
        for file in files {
            let (Some(key), Some(snapshot)) = (file.item_key(), file.snapshot()) else {
                continue;
            };
            let mut parent = file.parent_path();
            if parent != ItemPath::root() && !content.folders.contains_key(&parent) {
                parent = ItemPath::root();
            }
            let op = TreeOp::CreateDraftFrom {
                parent,
                snapshot,
                unsaved: true,
            };
            let Some(id) = self.send(root, Command::Tree(op), cx) else {
                continue;
            };
            let at = (root.to_path_buf(), id);
            self.drafts.insert(at.clone());
            self.draft_keys.insert(at.clone(), (key, None));
            self.restore_ids.insert(at, file.slot);
            sent += 1;
        }
        if sent > 0 {
            let wanted = Restoring {
                pending: sent,
                active_draft,
                saved_active,
                at_send: self.tabs.active().map(|e| e.id),
            };
            self.restoring.insert(root.to_path_buf(), wanted);
        }
    }

    // Counts one restored draft of `root` answered; after the last, activates and focuses the
    // draft that was active, failing that the saved active tab, else another root's restored one
    // while it is still the tab that was active at send.
    fn restore_answered(&mut self, root: &Path, cx: &mut Context<Self>) {
        let Some(state) = self.restoring.get_mut(root) else {
            return;
        };
        state.pending = state.pending.saturating_sub(1);
        if state.pending > 0 {
            return;
        }
        let Some(Restoring {
            active_draft: wanted,
            saved_active,
            at_send,
            ..
        }) = self.restoring.remove(root)
        else {
            return;
        };
        let draft = wanted.and_then(|key| {
            (self.tabs.entries().iter())
                .find(|e| {
                    e.root == root
                        && self.tabs.history_key(e.id).map(ItemPath::as_str) == Some(key.as_str())
                })
                .map(|e| e.id)
        });
        let open = |id: &TabId| self.tabs.get(*id).is_some();
        let still_active = |id: &TabId| at_send == Some(*id) && open(id);
        let id = draft
            .or(saved_active.filter(open))
            .or(self.restored_active.filter(still_active));
        if let Some(id) = id {
            self.tabs.activate(id);
            self.restored_active = Some(id);
            cx.emit(WorkspaceEvent::DraftOpened(id));
        }
    }

    // Reselects the environment the session saved for `root` when the collection still has
    // it, through `send` so the mirror waits for it; a vanished one is dropped from the session.
    // Answers whether it selected one.
    fn restore_environment(&mut self, root: &Path, cx: &mut Context<Self>) -> bool {
        let session = self.session.read(cx).get();
        let Some(name) = session
            .collections
            .get(root)
            .and_then(|c| c.environment.clone())
        else {
            return false;
        };
        if self.environments(root, cx).contains(&name) {
            self.send(root, Command::SelectEnvironment(Some(name)), cx);
            true
        } else {
            self.save_environment(root, None, false, cx);
            false
        }
    }

    // Once the actor has acknowledged every environment command sent for `root`, its
    // selection is the user's choice, renames and deletes included, so the session copies it.
    fn mirror_environment(&mut self, root: &Path, cx: &mut Context<Self>) {
        let Some(entry) = self.entry(root).filter(|c| c.opened) else {
            return;
        };
        let Some(snapshot) = entry.model.read(cx).snapshot() else {
            return;
        };
        if snapshot.acked < entry.env_sent {
            return;
        }
        let selected = snapshot.selected_environment.clone();
        // Clearing is the user picking No environment only while the cleared one still exists;
        // a deleted environment was not a choice.
        let stored =
            (self.session.read(cx).get().collections.get(root)).and_then(|c| c.environment.clone());
        let chosen = stored.is_some_and(|name| self.environments(root, cx).contains(&name));
        self.save_environment(root, selected, chosen, cx);
    }

    /// Whether the session records the user picking No environment for `root`.
    pub fn chose_no_environment(&self, root: &Path, cx: &App) -> bool {
        let session = self.session.read(cx).get();
        session
            .collections
            .get(root)
            .is_some_and(|c| c.no_environment)
    }

    // Writes `name` as the session's environment of `root` when it differs; a root without a
    // UTF-8 path is not stored, as `Session::remember` does. `chosen` marks a change the user
    // made, so clearing it records No environment as their pick.
    fn save_environment(
        &mut self,
        root: &Path,
        name: Option<String>,
        chosen: bool,
        cx: &mut Context<Self>,
    ) {
        let session = self.session.read(cx).get();
        let stored = session
            .collections
            .get(root)
            .and_then(|c| c.environment.as_ref());
        if root.to_str().is_none() || stored == name.as_ref() {
            return;
        }
        self.session.update(cx, |p, cx| {
            p.update(cx, |s| {
                let entry = s.collections.entry(root.to_path_buf()).or_default();
                entry.no_environment = chosen && name.is_none();
                entry.environment = name;
            })
        });
    }

    // A draft saved to a file moves its kept sends from the draft's history key to the
    // file, so History lists them under the saved request; the tab drops the draft key,
    // which is returned.
    fn rekey_draft(
        &mut self,
        root: &Path,
        from: &ItemPath,
        to: &ItemPath,
        cx: &App,
    ) -> Option<ItemPath> {
        let kind = TabKind::Request(from.clone());
        let tab = self
            .tabs
            .entries()
            .iter()
            .find(|e| e.root == root && e.kind == kind);
        let id = tab.map(|e| e.id)?;
        let key = self.tabs.take_history_key(id)?;
        let (root, to) = (root.to_path_buf(), to.clone());
        self.saved_drafts
            .insert((root.clone(), key.clone()), to.clone());
        enqueue(
            StoreOp::Rename {
                root,
                from: key.clone(),
                to,
            },
            cx,
        );
        Some(key)
    }

    // Moves and example deletes are applied before the prune so a renamed item's tab follows
    // it and later examples keep their tabs, and a draft `new_draft` asked for opens; then
    // tabs whose target left the snapshot close, and all but example tabs are reported.
    // Collection and environments tabs live as long as their collection.
    fn prune_tabs(&mut self, root: &Path, notices: &[Notice], cx: &mut Context<Self>) {
        forward_to_store(root, notices, cx);
        let Some(snapshot) = self.snapshot(root, cx) else {
            return;
        };
        // `send` borrows `self`, so imports for drafts created here go out after the loop.
        let mut imports = Vec::new();
        for notice in notices {
            let key = (root.to_path_buf(), notice.command);
            match &notice.kind {
                NoticeKind::Moved { from, to } => {
                    // A saved draft's sends move from its history key to the new file.
                    // Its kept file is dropped too, unless a dirty tab still holds its key.
                    if from.is_draft()
                        && let Some(key) = self.rekey_draft(root, from, to, cx)
                        && !self.draft_key_held_dirty(&key, cx)
                    {
                        draft_store::discard(&key, cx);
                    }
                    self.follow_run_move(root, from, to);
                    self.follow_team_move(root, from, to, cx);
                    self.tabs.follow_move(root, from, to)
                }
                NoticeKind::ExampleDeleted { item, index } => {
                    self.tabs.forget_example(root, item, *index)
                }
                NoticeKind::Created(saved) if self.cross_saves.contains_key(&key) => {
                    if let Some((from, draft, tab)) = self.cross_saves.remove(&key) {
                        let written = CrossWritten {
                            from,
                            draft,
                            tab,
                            target: root.to_path_buf(),
                            saved: saved.clone(),
                        };
                        // A secret still in its box becomes an edit first, ahead of the discard.
                        // The box reads the workspace, so this waits for the update to end.
                        let this = cx.entity();
                        cx.defer(move |cx| {
                            crate::closing::commit_typing(tab, cx);
                            this.update(cx, |w, cx| {
                                w.cross_written.push(written);
                                w.finish_cross_saves(cx);
                            });
                        });
                    }
                }
                NoticeKind::Created(item) if item.is_draft() && self.drafts.remove(&key) => {
                    let restored = self.restore_ids.remove(&key);
                    let tab = self.tabs.open(root, TabKind::Request(item.clone()), false);
                    // Every draft is keyed at creation; a reopen keeps its given key and view.
                    let (history, seq) = self
                        .draft_keys
                        .remove(&key)
                        .unwrap_or_else(|| (new_history_key(SystemTime::now()), None));
                    self.tabs.set_history_key(tab, history.clone());
                    // A restored tab owns the file it came from, not whichever slot is free.
                    if let Some(slot) = restored {
                        draft_store::bind_restored(root, item, &history, slot, cx);
                    }
                    if let Some(seq) = seq {
                        self.kept_views.insert(tab, seq);
                    }
                    if let Some(request) = self.draft_imports.remove(&key) {
                        imports.push((item.clone(), request));
                    }
                    // A restore focuses one tab once all its drafts have answered.
                    if restored.is_some() {
                        self.restore_answered(root, cx);
                    } else {
                        cx.emit(WorkspaceEvent::DraftOpened(tab));
                    }
                }
                NoticeKind::Failed { .. } => {
                    self.cross_saves.remove(&key);
                    self.drafts.remove(&key);
                    let history = self.draft_keys.remove(&key);
                    self.draft_imports.remove(&key);
                    if let Some(slot) = self.restore_ids.remove(&key) {
                        // No tab shows this file, so the store must not hand its slot out.
                        if let Some((history, _)) = history {
                            draft_store::reserve_failed(&history, slot, cx);
                        }
                        self.restore_answered(root, cx);
                    }
                }
                _ => {}
            }
        }
        for (item, request) in imports {
            // No banner shows for a draft from the dialog or a drop, so the reply is dropped.
            // The secrets are held only for an import that was sent.
            let has_secrets = !request.secrets.is_empty();
            let sent = self.send(
                root,
                Command::ApplyImport {
                    item: item.clone(),
                    request,
                },
                cx,
            );
            if sent.is_some() && has_secrets {
                let (reply, _) = async_channel::bounded(1);
                let command = Command::HoldImportSecrets { item, reply };
                self.send(root, command, cx);
            }
        }
        let content = &snapshot.content;
        // A request that left is forgotten, so one made again at its path starts checked.
        if let Some(set) = self.run_unchecked.get_mut(root) {
            set.retain(|item| content.requests.contains_key(item));
        }
        // A clean request whose file broke on disk keeps its tab as a broken-file tab, and one
        // that loads again turns back; an edited request stays, with its banner.
        self.tabs.morph_broken(
            root,
            |p| content.requests.contains_key(p),
            |p| !content.requests.contains_key(p) && broken_request(content, p),
        );
        let before: Vec<TabId> = self.tabs.entries().iter().map(|e| e.id).collect();
        let active = self.tabs.active().map(|e| e.id);
        let gone = self
            .tabs
            .retain(|e| e.root != root || shows(content, &e.kind));
        self.remember_trashed(root, notices, &gone, &before, active);
        self.reopen_restored(root, notices, content);
        // The app's own delete already says what went, so the tabs it covers close silently.
        let removed: Vec<&ItemPath> = (notices.iter())
            .filter_map(|n| match &n.kind {
                NoticeKind::Deleted(item) | NoticeKind::Trashed { item, .. } => Some(item),
                _ => None,
            })
            .collect();
        let covered = |p: &ItemPath| removed.iter().any(|d| crate::stale::is_within(p, d));
        let gone: Vec<_> = (gone.into_iter())
            .filter(|e| match &e.kind {
                TabKind::Request(p)
                | TabKind::Broken(p)
                | TabKind::Folder(p)
                | TabKind::Runner(p)
                | TabKind::Example { item: p, .. } => !covered(p),
                // Quiet when this delivery covers what left now and the rest left earlier.
                TabKind::RunSelection(items) => {
                    let before = self.selection_gone.get(&e.id);
                    let earlier = |i: &ItemPath| before.is_some_and(|b| b.contains(i));
                    !items.iter().any(covered) || !items.iter().all(|i| earlier(i) || covered(i))
                }
                TabKind::Collection | TabKind::Environments | TabKind::Capture => true,
            })
            .collect();
        // Recomputed from the new content, so a member restored by undo counts as present.
        let mut missing = HashMap::new();
        for e in self.tabs.entries() {
            if let TabKind::RunSelection(items) = &e.kind {
                let set: HashSet<ItemPath> = if e.root == root {
                    (items.iter())
                        .filter(|i| !shows_member(content, i))
                        .cloned()
                        .collect()
                } else {
                    self.selection_gone.get(&e.id).cloned().unwrap_or_default()
                };
                missing.insert(e.id, set);
            }
        }
        // A tab first seen here starts from an empty set, so only a real change is reported.
        let mut changed: Vec<TabId> = (missing.iter())
            .filter(|(id, set)| {
                self.selection_gone
                    .get(*id)
                    .map_or(!set.is_empty(), |b| b != *set)
            })
            .map(|(id, _)| *id)
            .collect();
        self.selection_gone = missing;
        // A tab with no record yet re-plans too: it may have planned before this delivery.
        // Another root's tabs keep their records, so its next delivery compares against them.
        let mut members = HashMap::new();
        for e in self.tabs.entries() {
            let before = self.runner_members.remove(&e.id);
            let record = (e.root == root)
                .then(|| runner_record(content, &e.kind, before.as_ref()))
                .flatten();
            let Some(record) = record else {
                if let Some(before) = before {
                    members.insert(e.id, before);
                }
                continue;
            };
            if before.as_ref() != Some(&record) && !changed.contains(&e.id) {
                changed.push(e.id);
            }
            members.insert(e.id, record);
        }
        self.runner_members = members;
        for id in changed {
            cx.emit(WorkspaceEvent::SelectionChanged(id));
        }
        if !gone.is_empty() {
            let tabs = gone.len();
            let items = gone.into_iter().filter_map(|e| match e.kind {
                TabKind::Request(path) | TabKind::Folder(path) | TabKind::Runner(path) => {
                    Some(vec![path])
                }
                TabKind::RunSelection(items) => Some(items),
                _ => None,
            });
            cx.emit(WorkspaceEvent::TabsClosed {
                root: root.to_path_buf(),
                items: items.flatten().collect(),
                tabs,
            });
        }
    }

    // Files the tabs each Trashed notice closed under its ticket, with their old positions.
    // Positions count against the strip as each delete in turn left it, so restores sent
    // newest first rebuild the strip exactly. A run tab goes with the last delete it covers.
    fn remember_trashed(
        &mut self,
        root: &Path,
        notices: &[Notice],
        gone: &[TabEntry],
        before: &[TabId],
        active: Option<TabId>,
    ) {
        let trashed: Vec<(&ItemPath, u64)> = (notices.iter())
            .filter_map(|n| match &n.kind {
                NoticeKind::Trashed { item, ticket } => Some((item, *ticket)),
                _ => None,
            })
            .collect();
        let owner = |e: &TabEntry| -> Option<usize> {
            let covers = |p: &ItemPath| {
                trashed
                    .iter()
                    .position(|(t, _)| crate::stale::is_within(p, t))
            };
            match &e.kind {
                TabKind::RunSelection(items) => items.iter().filter_map(covers).max(),
                kind => trashed_path(kind).and_then(covers),
            }
        };
        let owners: Vec<(&TabEntry, usize)> = (gone.iter())
            .filter_map(|e| owner(e).map(|o| (e, o)))
            .collect();
        // Tabs closed for no delete here never come back, so they hold no place.
        let mut strip: Vec<TabId> = (before.iter())
            .filter(|id| {
                owners.iter().any(|(e, _)| e.id == **id) || !gone.iter().any(|e| e.id == **id)
            })
            .copied()
            .collect();
        for (n, (_, ticket)) in trashed.iter().enumerate() {
            let mine: Vec<&TabEntry> = (owners.iter())
                .filter(|(_, o)| *o == n)
                .map(|(e, _)| *e)
                .collect();
            let tabs = (mine.iter())
                .map(|e| TrashedTab {
                    index: strip
                        .iter()
                        .position(|id| *id == e.id)
                        .unwrap_or(usize::MAX),
                    kind: e.kind.clone(),
                    preview: e.preview,
                    pinned: e.pinned,
                    active: Some(e.id) == active,
                })
                .collect();
            strip.retain(|id| !mine.iter().any(|e| e.id == *id));
            self.trashed_tabs.insert((absolute(root), *ticket), tabs);
        }
    }

    // Puts back, in their old order, the tabs of each ticket a Restored notice answers, and
    // activates the one that was active when the delete closed it. A refused restore keeps them
    // for the next try.
    fn reopen_restored(&mut self, root: &Path, notices: &[Notice], content: &Content) {
        let root = absolute(root);
        // A warning comes before the answer to its command, and is none.
        let answers = |n: &&Notice| !matches!(n.kind, NoticeKind::Warnings(_));
        for notice in notices.iter().filter(answers) {
            let Some(ticket) = self.restores.remove(&(root.clone(), notice.command)) else {
                continue;
            };
            if matches!(notice.kind, NoticeKind::NotRestored { .. }) {
                continue;
            }
            let tabs = self.trashed_tabs.remove(&(root.clone(), ticket));
            if !matches!(notice.kind, NoticeKind::Restored(_)) {
                continue;
            }
            let mut tabs = tabs.unwrap_or_default();
            tabs.sort_by_key(|t| t.index);
            for t in tabs.into_iter().filter(|t| shows(content, &t.kind)) {
                let id = (self.tabs).reopen_at(&root, t.kind, t.index, t.preview, t.pinned);
                if t.active {
                    self.tabs.activate(id);
                }
            }
        }
    }

    // Writes each loaded root's tab list, preview tab, example tabs, active tab and active
    // draft's key to the session when any differs from the stored one; a root still opening
    // or restoring drafts is skipped so its saved tabs survive until restored.
    fn persist_tabs(&mut self, cx: &mut Context<Self>) {
        let active_id = self.tabs.active().map(|e| e.id);
        let lists: Vec<_> = self
            .collections
            .iter()
            .filter(|c| c.opened && !self.restoring.contains_key(&c.root))
            .map(|c| {
                let (mut names, mut preview, mut examples) = (Vec::new(), None, Vec::new());
                let (mut active, mut active_draft, mut panels) = (None, None, Vec::new());
                let mut pinned = Vec::new();
                // Counts the tabs that are saved, so a panel's position matches the list
                // restore rebuilds.
                let mut saved_count = 0;
                for e in self.tabs.entries().iter().filter(|e| e.root == c.root) {
                    let is_active = Some(e.id) == active_id;
                    if let Some(kind) = SavedPanelKind::from_tab_kind(&e.kind) {
                        if e.pinned {
                            pinned.push(SavedTab::Panel(kind.clone()));
                        }
                        if is_active {
                            active = Some(SavedTab::Panel(kind.clone()));
                        }
                        panels.push(SavedPanel {
                            kind,
                            position: saved_count,
                        });
                        saved_count += 1;
                        continue;
                    }
                    match &e.kind {
                        TabKind::Request(p) if p.is_draft() && is_active => {
                            active_draft =
                                self.tabs.history_key(e.id).map(|k| k.as_str().to_owned());
                        }
                        TabKind::Request(p) if !p.is_draft() => {
                            if e.preview {
                                preview = Some(p.as_str().to_owned());
                            }
                            if e.pinned {
                                pinned.push(SavedTab::Request(p.as_str().to_owned()));
                            }
                            if is_active {
                                active = Some(SavedTab::Request(p.as_str().to_owned()));
                            }
                            names.push(p.as_str().to_owned());
                            saved_count += 1;
                        }
                        TabKind::Example { item, index } if !item.is_draft() => {
                            let saved = SavedExample {
                                item: item.as_str().to_owned(),
                                index: *index,
                            };
                            if e.pinned {
                                pinned.push(SavedTab::Example(saved.clone()));
                            }
                            if is_active {
                                active = Some(SavedTab::Example(saved.clone()));
                            }
                            examples.push(SavedExampleTab {
                                example: saved,
                                position: Some(saved_count),
                            });
                            saved_count += 1;
                        }
                        _ => {}
                    }
                }
                let active = (active, active_draft);
                (
                    c.root.clone(),
                    names,
                    preview,
                    examples,
                    (panels, pinned),
                    active,
                )
            })
            .collect();
        let session = self.session.read(cx).get();
        let changed: Vec<_> = lists
            .into_iter()
            .filter(
                |(root, tabs, preview, examples, (panels, pinned), (active, draft))| {
                    session.collections.get(root).map_or(
                        (&[][..], None, &[][..], (&[][..], &[][..]), None, None),
                        |c| {
                            (
                                &c.tabs[..],
                                c.preview.as_ref(),
                                &c.examples[..],
                                (&c.panels[..], &c.pinned[..]),
                                c.active.as_ref(),
                                c.active_draft.as_ref(),
                            )
                        },
                    ) != (
                        &tabs[..],
                        preview.as_ref(),
                        &examples[..],
                        (&panels[..], &pinned[..]),
                        active.as_ref(),
                        draft.as_ref(),
                    )
                },
            )
            .collect();
        if changed.is_empty() {
            return;
        }
        self.session.update(cx, |p, cx| {
            p.update(cx, |s| {
                for (root, tabs, preview, examples, (panels, pinned), (active, draft)) in changed {
                    let saved = s.collections.entry(root).or_default();
                    saved.tabs = tabs;
                    saved.preview = preview;
                    saved.examples = examples;
                    saved.panels = panels;
                    saved.pinned = pinned;
                    saved.active = active;
                    saved.active_draft = draft;
                }
            })
        });
    }

    // Feeds the tracker the model's progress, records the verdict, and while commands are
    // pending without progress schedules a look again at the moment they would turn busy.
    fn check_busy(&mut self, root: &Path, cx: &mut Context<Self>) {
        let now = cx.background_executor().now();
        let Some(entry) = self.collections.iter_mut().find(|c| c.root == root) else {
            return;
        };
        let model = entry.model.read(cx);
        let acked = model.snapshot().map_or(0, |s| s.acked);
        let state = entry.tracker.observe(model.pending(), acked, now);
        let busy = state == BusyState::Busy;
        entry.recheck = match state {
            BusyState::Waiting { until } => {
                let timer = cx.background_executor().timer(until - now);
                let key = root.to_path_buf();
                Some(cx.spawn(async move |this, cx| {
                    timer.await;
                    this.update(cx, |w, cx| w.check_busy(&key, cx)).ok();
                }))
            }
            _ => None,
        };
        if std::mem::replace(&mut entry.busy, busy) != busy {
            cx.notify();
        }
    }

    fn remember(&mut self, root: &Path, cx: &mut Context<Self>) {
        let stored = self.session.update(cx, |p, cx| {
            let mut stored = false;
            p.update(cx, |s| {
                stored = s.remember(root);
                if stored && !s.open.iter().any(|o| o == root) {
                    s.open.push(root.to_path_buf());
                }
            });
            stored
        });
        if !stored {
            applog::report(
                log::Level::Warn,
                Area::Session,
                &format!(
                    "{} is not UTF-8, so it is not saved in the session",
                    root.display()
                ),
            );
        }
    }

    /// Where the mock server of the collection at `root` stands.
    pub fn mock_state(&self, root: &Path) -> MockState {
        self.mocks.state(&absolute(root))
    }

    /// How many saved examples the running mock server of `root` answers from.
    pub fn mock_examples(&self, root: &Path) -> Option<usize> {
        self.mocks.examples(&absolute(root))
    }

    /// The routes the running mock server of `root` answers, with their example names.
    pub fn mock_served(&self, root: &Path) -> Option<Vec<mock_server::ServedRoute>> {
        self.mocks.served(&absolute(root))
    }

    /// The calls the running mock server of `root` has answered, oldest first, from core.
    pub fn mock_hits(&self, root: &Path) -> Option<Vec<apinata_core::mock::MockHit>> {
        self.mocks.hits(&absolute(root))
    }

    /// How many connections the running mock server of `root` refused at its limit.
    pub fn mock_refused(&self, root: &Path) -> Option<mock_server::Refused> {
        self.mocks.refused(&absolute(root))
    }

    /// Empties the record of calls in core, so every reader of it sees the list cleared.
    pub fn clear_mock_hits(&mut self, root: &Path, cx: &mut Context<Self>) {
        self.mocks.clear_hits(&absolute(root));
        cx.notify();
    }

    /// Opens the example named `example` of the request at item path `request`, as a mock
    /// hit names them; `None` when that request or example is no longer there.
    pub fn open_mock_hit(
        &mut self,
        root: &Path,
        request: &str,
        example: &str,
        cx: &mut Context<Self>,
    ) -> Option<TabId> {
        let item = ItemPath::new(request)?;
        let snapshot = self.snapshot(&absolute(root), cx)?;
        let view = snapshot.content.requests.get(&item)?;
        let index = view.examples.iter().position(|e| e.name == example)?;
        self.open_example(root, item, index, true, cx)
    }

    /// The fault scenario chosen for the mock server of `root`, or `None`.
    pub fn mock_scenario(&self, root: &Path) -> Option<String> {
        self.mocks.scenario(&absolute(root))
    }

    /// The fault scenarios the running mock server of `root` offers.
    pub fn mock_scenarios(&self, root: &Path) -> Option<mock_server::Scenarios> {
        self.mocks.scenarios(&absolute(root))
    }

    /// Chooses the fault scenario `name`, or none, for the mock server of `root`: a running
    /// server switches at once and a later start uses it. Fails with core's reason.
    pub fn set_mock_scenario(
        &mut self,
        root: &Path,
        name: Option<&str>,
        cx: &mut Context<Self>,
    ) -> Result<(), String> {
        let chosen = self.mocks.choose_scenario(&absolute(root), name);
        cx.notify();
        chosen
    }

    /// Test-only: how many mock rebuilds have started.
    #[doc(hidden)]
    pub fn mock_rebuilds(&self) -> u64 {
        self.mocks.rebuilds()
    }

    /// Test-only: later mock starts keep at most `n` connections open.
    #[doc(hidden)]
    pub fn set_mock_max_connections(&mut self, n: usize) {
        self.mocks.set_max_connections(n);
    }

    /// Test-only: later mock starts bind `port` instead of the remembered one.
    #[doc(hidden)]
    pub fn set_mock_port(&mut self, port: u16) {
        self.mocks.set_port(port);
    }

    /// Turns the mock server of the collection at `root` off when it runs or is starting,
    /// else on.
    pub fn toggle_mock(&mut self, root: &Path, cx: &mut Context<Self>) {
        let on = self.mock_state(root) == MockState::Off;
        self.set_mock(root, on, cx);
    }

    /// Starts or stops the mock server of the open collection at `root` and remembers the
    /// choice. A start runs in the background; one that fails emits
    /// [`WorkspaceEvent::MockFailed`] and leaves the server off, and one that found its
    /// remembered port in use emits [`WorkspaceEvent::MockMoved`].
    pub fn set_mock(&mut self, root: &Path, on: bool, cx: &mut Context<Self>) {
        let root = absolute(root);
        if !on {
            self.mocks.stop(&root, cx);
            self.save_mock(&root, None, cx);
            cx.notify();
            return;
        }
        if self.mocks.state(&root) != MockState::Off {
            return;
        }
        // The actor reopens the saved files, so the server never serves unsaved drafts.
        let (reply, source) = async_channel::bounded(1);
        if self
            .send(&root, Command::MockSource { reply }, cx)
            .is_none()
        {
            return;
        }
        // The collection's port is kept so clients still reach a restarted server; a port
        // someone else took gives way to a free one, with a notice, rather than failing.
        let (port, fallback) = match self.mocks.port() {
            Some(port) => (port, false),
            None => (self.remembered_port(&root, cx).unwrap_or(0), true),
        };
        let stopped = self.mocks.stopped(&root);
        let scenario = self.mocks.scenario(&root);
        let max_connections = self.mocks.max_connections();
        let seen = self.snapshot(&root, cx);
        let key = root.clone();
        // Each answered call redraws whoever shows the hits; the channel closes, ending the
        // watch, once the server's handle and its hook are gone.
        let (hit, hits) = async_channel::bounded(1);
        cx.spawn(async move |this, cx| {
            while hits.recv().await.is_ok() {
                if this.update(cx, |_, cx| cx.notify()).is_err() {
                    break;
                }
            }
        })
        .detach();
        self.mocks.begin(root, seen, |id| {
            cx.spawn(async move |this, cx| {
                let source = (source.recv().await)
                    .unwrap_or_else(|_| Err("the collection closed".to_owned()));
                if let Some(stopped) = stopped {
                    let _ = stopped.recv().await;
                }
                let started = match source {
                    Ok(source) => {
                        let refused = mock_server::refused_scenarios(&source.collection);
                        cx.update(|cx| {
                            mock_server::start(
                                source,
                                port,
                                fallback,
                                scenario,
                                max_connections,
                                hit,
                                cx,
                            )
                        })
                        .await
                        .map(|handle| (handle, refused))
                    }
                    Err(e) => Err(e),
                };
                let wanted = (fallback && port != 0).then_some(port);
                this.update(cx, |w, cx| w.mock_started(&key, id, wanted, started, cx))
                    .ok();
            })
        });
        cx.notify();
    }

    // Keeps a server whose start is still wanted, and reports a failed one or one that had to
    // leave the `wanted` port for a free one; a start a later toggle or close replaced is
    // dropped, which stops its server.
    fn mock_started(
        &mut self,
        root: &Path,
        id: u64,
        wanted: Option<u16>,
        started: Result<(apinata_core::mock::MockHandle, Vec<(String, String)>), String>,
        cx: &mut Context<Self>,
    ) {
        match started {
            Ok((handle, refused)) => {
                let port = handle.addr().port();
                if self.mocks.finish(root, id, handle) {
                    self.mocks.set_refused(root, refused);
                    // The choice as it stands now, which may have changed while it started; one
                    // core refuses leaves the server without a scenario.
                    if let Some(message) = self.mocks.apply_chosen(root) {
                        let _ = self.mocks.choose_scenario(root, None);
                        let root = root.to_path_buf();
                        cx.emit(WorkspaceEvent::MockScenarioCleared { root, message });
                    }
                    self.save_mock(root, Some(port), cx);
                    if let Some(from) = wanted.filter(|&from| from != port) {
                        let root = root.to_path_buf();
                        cx.emit(WorkspaceEvent::MockMoved {
                            root,
                            from,
                            to: port,
                        });
                    }
                    // Files saved while it was starting are served too.
                    self.refresh_mock(root, cx);
                }
            }
            Err(message) => {
                if self.mocks.fail(root, id) {
                    self.save_mock(root, None, cx);
                    let root = root.to_path_buf();
                    cx.emit(WorkspaceEvent::MockFailed { root, message });
                }
            }
        }
        cx.notify();
    }

    // Rebuilds the routes of `root`'s running mock server from the saved files when the
    // latest snapshot shows they changed; bursts of changes share one rebuild at a time.
    fn refresh_mock(&mut self, root: &Path, cx: &mut Context<Self>) {
        let Some(snapshot) = self.snapshot(root, cx) else {
            return;
        };
        if self.mocks.observe(root, snapshot) {
            self.reload_mock(root, cx);
        }
    }

    fn reload_mock(&mut self, root: &Path, cx: &mut Context<Self>) {
        let (reply, source) = async_channel::bounded(1);
        if self.send(root, Command::MockSource { reply }, cx).is_none() {
            return;
        }
        let key = root.to_path_buf();
        let task = cx.spawn(async move |this, cx| {
            // A source that fails to build keeps the routes the server already has.
            let source = source.recv().await.ok().and_then(Result::ok);
            this.update(cx, |w, cx| {
                let again = w.mocks.reloaded(&key, source.as_ref());
                if let Some(message) = w.mocks.drop_lost_scenario(&key) {
                    let root = key.clone();
                    cx.emit(WorkspaceEvent::MockScenarioCleared { root, message });
                }
                if again {
                    w.reload_mock(&key, cx);
                }
                cx.notify();
            })
            .ok();
        });
        self.mocks.reloading(root, task);
    }

    fn remembered_mock(&self, root: &Path, cx: &App) -> bool {
        let session = self.session.read(cx).get();
        session.collections.get(root).is_some_and(|c| c.mock)
    }

    fn remembered_head(&self, root: &Path, cx: &App) -> Option<String> {
        let session = self.session.read(cx).get();
        session
            .collections
            .get(root)
            .and_then(|c| c.seen_head.clone())
    }

    // Keeps the HEAD last seen across restarts, so a pull made while the app was closed is
    // offered at the next open; a root without a UTF-8 path is not stored.
    fn remember_head(&mut self, root: &Path, head: String, cx: &mut Context<Self>) {
        if root.to_str().is_none() || self.remembered_head(root, cx).as_ref() == Some(&head) {
            return;
        }
        self.session.update(cx, |p, cx| {
            p.update(cx, |s| {
                s.collections
                    .entry(root.to_path_buf())
                    .or_default()
                    .seen_head = Some(head);
            })
        });
    }

    fn remembered_port(&self, root: &Path, cx: &App) -> Option<u16> {
        let session = self.session.read(cx).get();
        session.collections.get(root).and_then(|c| c.mock_port)
    }

    // Writes whether `root`'s mock runs, and the port it bound, when either differs; the port
    // outlives turning it off. A root without a UTF-8 path is not stored, as
    // `Session::remember` does.
    fn save_mock(&mut self, root: &Path, bound: Option<u16>, cx: &mut Context<Self>) {
        let on = bound.is_some();
        let port = bound.or(self.remembered_port(root, cx));
        if root.to_str().is_none()
            || (self.remembered_mock(root, cx) == on && self.remembered_port(root, cx) == port)
        {
            return;
        }
        self.session.update(cx, |p, cx| {
            p.update(cx, |s| {
                let entry = s.collections.entry(root.to_path_buf()).or_default();
                entry.mock = on;
                entry.mock_port = port;
            })
        });
    }

    fn forget_open(&mut self, root: &Path, cx: &mut Context<Self>) {
        if !self.session.read(cx).get().open.iter().any(|o| o == root) {
            return;
        }
        self.session
            .update(cx, |p, cx| p.update(cx, |s| s.open.retain(|o| o != root)));
    }
}

// Follows a team's events stream on the tokio runtime and passes what it hears to `sync`.
fn follow_team(
    sync: &Arc<TeamSync>,
    connected: &async_channel::Sender<()>,
    config: EventsConfig,
    cx: &App,
) -> Task<Result<(), crate::tokio_bridge::JoinError>> {
    let (notices, connected) = (Arc::clone(sync), connected.clone());
    crate::tokio_bridge::spawn(cx, async move {
        let end = follow_events(config, |notice| match notice {
            TeamNotice::Connected => {
                notices.reachable();
                connected.try_send(()).ok();
            }
            TeamNotice::Ref { sha } => notices.remote_moved(Some(sha)),
            TeamNotice::Poll => notices.poll(),
            _ => {}
        })
        .await;
        match end {
            EventsEnd::SignedOut => notices.signed_out(),
            EventsEnd::Gone => notices.gone(),
            _ => {}
        }
    })
}

/// Whether `content` has what a tab of `kind` shows; collection-wide kinds always have it.
fn shows(content: &Content, kind: &TabKind) -> bool {
    match kind {
        TabKind::Request(item) => content.requests.contains_key(item),
        TabKind::Broken(item) => broken_file(content, item),
        TabKind::Folder(path) => content.folders.contains_key(path),
        TabKind::Runner(path) => path.is_root() || content.folders.contains_key(path),
        TabKind::RunSelection(items) => items.iter().any(|i| shows_member(content, i)),
        TabKind::Example { item, index } => content
            .requests
            .get(item)
            .is_some_and(|r| *index < r.examples.len()),
        TabKind::Collection | TabKind::Environments | TabKind::Capture => true,
    }
}

/// Whether `item` names a request file that failed to load.
fn broken_request(content: &Content, item: &ItemPath) -> bool {
    (content.load_errors.iter())
        .any(|e| e.kind == LoadErrorKind::Item && e.path.as_path() == Path::new(item.as_str()))
}

/// Whether `item` names a file that failed to load, other than a directory.
fn broken_file(content: &Content, item: &ItemPath) -> bool {
    (content.load_errors.iter())
        .any(|e| e.kind != LoadErrorKind::Directory && e.path.as_path() == Path::new(item.as_str()))
}

/// What a runner tab's plan depends on: per planned request the name and method its body
/// shows and the seq and tags it orders and filters by, and per folder holding one of them
/// the saved tags its requests inherit, since core filters on effective tags.
#[derive(Debug, PartialEq)]
struct RunnerRecord {
    requests: HashMap<ItemPath, PlanEntry>,
    folders: HashMap<ItemPath, Option<Vec<String>>>,
}

/// One planned request's seq, which no editor edit holds back, and its saved name, method
/// and tags (`None` when those saved values are unknown), and the stamp of the outside
/// change that last made them unknown, 0 otherwise.
type PlanEntry = (Option<u64>, Option<(String, String, Vec<String>)>, u64);

/// What a folder runner or run-selection tab plans from `content`; `None` for other tabs.
/// The plan is read from disk, so an unsaved request or folder whose file is still as loaded
/// keeps its saved values from `before`, and drafts, which no saved plan lists, are left out.
fn runner_record(
    content: &Content,
    kind: &TabKind,
    before: Option<&RunnerRecord>,
) -> Option<RunnerRecord> {
    let under = |p: &ItemPath, dir: &ItemPath| dir.is_root() || crate::stale::is_within(p, dir);
    let planned: Box<dyn Fn(&ItemPath) -> bool> = match kind {
        TabKind::Runner(dir) => Box::new(move |p| under(p, dir)),
        TabKind::RunSelection(items) => Box::new(move |p| items.iter().any(|i| under(p, i))),
        _ => return None,
    };
    let shown = |(p, v): (&ItemPath, &Arc<RequestView>)| {
        let (saved, stamp) = match (v.dirty, v.disk) {
            (false, _) => (Some((v.name.clone(), v.method.clone(), v.tags.clone())), 0),
            (true, DiskState::Present) => match before.and_then(|b| b.requests.get(p)) {
                Some((_, saved, stamp)) => (saved.clone(), *stamp),
                None => (None, 0),
            },
            (true, _) => (None, v.reloaded),
        };
        (planned(p) && !v.draft).then(|| (p.clone(), (v.seq, saved, stamp)))
    };
    let requests: HashMap<_, _> = content.requests.iter().filter_map(shown).collect();
    // Only the folders a planned request sits in pass tags on to the plan.
    let holds = |dir: &ItemPath| requests.keys().any(|p| crate::stale::is_within(p, dir));
    let folder = |(p, f): (&ItemPath, &Arc<ConfigView>)| {
        let saved = match (f.dirty, f.disk) {
            (false, _) => Some(f.tags.clone()),
            (true, DiskState::Present) => before.and_then(|b| b.folders.get(p)?.clone()),
            (true, _) => None,
        };
        holds(p).then(|| (p.clone(), saved))
    };
    let folders = content.folders.iter().filter_map(folder).collect();
    Some(RunnerRecord { requests, folders })
}

fn shows_member(content: &Content, item: &ItemPath) -> bool {
    item.is_root() || content.requests.contains_key(item) || content.folders.contains_key(item)
}

/// The directory name of `root`, or the whole path when it has none.
pub(crate) fn display_name(root: &Path) -> SharedString {
    root.file_name()
        .unwrap_or(root.as_os_str())
        .to_string_lossy()
        .into_owned()
        .into()
}

/// The one label rule for a collection: its `info.name`, a blank name counting as missing,
/// else the directory name of `root`. Pure, so render paths can call it without reading disk.
pub(crate) fn label_or_dir(name: Option<&str>, root: &Path) -> SharedString {
    match name.filter(|n| !n.trim().is_empty()) {
        Some(n) => n.to_owned().into(),
        None => display_name(root),
    }
}

/// What a collection at `root` is called in the recents, read off the disk. An unreadable
/// file is no error here, only the fallback.
pub(crate) fn collection_label(root: &Path) -> SharedString {
    label_or_dir(apinata_core::collection_name(root).as_deref(), root)
}

// The one item a tab shows, which a delete of it or a folder above takes with it.
fn trashed_path(kind: &TabKind) -> Option<&ItemPath> {
    match kind {
        TabKind::Request(p)
        | TabKind::Broken(p)
        | TabKind::Folder(p)
        | TabKind::Runner(p)
        | TabKind::Example { item: p, .. } => Some(p),
        _ => None,
    }
}

// Does what `answer` says to the file and to the kept side or mark of `clash`; the error says why
// nothing was settled. Only `DeleteWithoutTrash` ever deletes without `trash`.
fn settle_on_disk(
    copies: &ConflictCopies,
    root: &Path,
    clash: &Clash,
    answer: ClashAnswer,
    trash: &dyn apinata_core::Trash,
) -> Result<(), String> {
    use ClashAnswer::{DeleteAgain, DeleteWithoutTrash, KeepTheirs, UseMine};
    let rel = clash.rel.as_str();
    let delete = |bin| {
        (copies.delete_again(root, rel, bin)).map_err(|e| clash_text(ClashAnswer::DeleteAgain, &e))
    };
    match (clash.kind, answer) {
        (ClashKind::Copy, KeepTheirs) => copies.remove(rel).map_err(|e| e.to_string()),
        (ClashKind::Copy, UseMine) => {
            (copies.use_mine(root, rel)).map_err(|e| clash_text(answer, &e))
        }
        (ClashKind::Copy, DeleteAgain | DeleteWithoutTrash) => {
            Err("a saved side can't be deleted again, only used or dropped".into())
        }
        (ClashKind::DeletedLocally, KeepTheirs) => {
            copies.forget_deleted(rel).map_err(|e| e.to_string())
        }
        (ClashKind::DeletedLocally, DeleteAgain | UseMine) => delete(Some(trash)),
        (ClashKind::DeletedLocally, DeleteWithoutTrash) => delete(None),
    }
}

// Refuses when `rel` or a folder on the way to it under `root` is a symlink, so Compare never
// reads a file outside the collection.
pub(crate) fn refuse_symlinks(root: &Path, rel: &str) -> std::io::Result<()> {
    let mut path = root.to_path_buf();
    for part in rel.split('/') {
        path.push(part);
        match std::fs::symlink_metadata(&path) {
            Ok(meta) if meta.file_type().is_symlink() => {
                return Err(std::io::Error::new(
                    std::io::ErrorKind::InvalidInput,
                    format!("{} is a symbolic link", path.display()),
                ));
            }
            Ok(_) => {}
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(()),
            Err(e) => return Err(e),
        }
    }
    Ok(())
}

// Unplaced conflict copies, sorted, then the unsettled conflicted local deletes whose file is
// still there; each one checked on disk.
fn clashes_on_disk(root: &Path, team: &Team) -> Vec<Clash> {
    let copies = (team.unplaced.iter())
        .filter(|rel| team.copies.dir().join(rel).exists())
        .map(|rel| Clash {
            rel: rel.clone(),
            kind: ClashKind::Copy,
        });
    let deleted = (team.deleted.iter())
        .filter(|rel| root.join(rel).exists())
        .map(|rel| Clash {
            rel: rel.clone(),
            kind: ClashKind::DeletedLocally,
        });
    copies.chain(deleted).collect()
}

/// `root` made absolute, so roots given relative match the absolute ones `open` stores.
pub(crate) fn absolute(root: &Path) -> PathBuf {
    std::path::absolute(root).unwrap_or_else(|_| root.to_path_buf())
}

// Kept responses follow in-app renames and moves and go with deletes, whatever the remember
// setting, since stale entries would otherwise resurface under a reused path.
fn forward_to_store(root: &Path, notices: &[Notice], cx: &App) {
    for notice in notices {
        let op = match &notice.kind {
            NoticeKind::Moved { from, to } => StoreOp::Rename {
                root: root.to_path_buf(),
                from: from.clone(),
                to: to.clone(),
            },
            NoticeKind::Deleted(item) | NoticeKind::Trashed { item, .. } => StoreOp::Remove {
                root: root.to_path_buf(),
                item: item.clone(),
            },
            _ => continue,
        };
        enqueue(op, cx);
    }
}

/// Moves the example tab `id` after the last other tab of `root` showing the same request or
/// one of its examples; nothing moves when `id` is not an example or has no such tab.
fn place_example(tabs: &mut Tabs, root: &Path, id: TabId) {
    let Some(TabKind::Example { item, .. }) = tabs.get(id).map(|e| e.kind.clone()) else {
        return;
    };
    let anchor = tabs.entries().iter().rev().find(|e| {
        e.id != id
            && e.root == root
            && match &e.kind {
                TabKind::Request(p) | TabKind::Example { item: p, .. } => *p == item,
                _ => false,
            }
    });
    if let Some(anchor) = anchor.map(|e| e.id) {
        tabs.move_after(id, anchor);
    }
}

/// The toast text for tabs closed by a reload, or `None` when nothing closed. One tab holding
/// one item names it; otherwise a single summary counts tabs, not items.
pub fn tabs_closed_message(items: &[ItemPath], tabs: usize) -> Option<String> {
    match (tabs, items) {
        (0, _) => None,
        (1, [item]) => {
            let name = item.file_name();
            let name = name.strip_suffix(".yml").unwrap_or(name);
            Some(format!("{name} is gone, so its tab closed"))
        }
        (1, _) => Some("1 tab closed because its requests are gone".to_string()),
        (n, _) => Some(format!("{n} tabs closed because their requests are gone")),
    }
}

// The session's name for a tab's target, `None` for a tab the session does not keep.
fn saved_tab_of(kind: &TabKind) -> Option<SavedTab> {
    match kind {
        TabKind::Request(p) if !p.is_draft() => Some(SavedTab::Request(p.as_str().to_owned())),
        TabKind::Example { item, index } if !item.is_draft() => {
            Some(SavedTab::Example(SavedExample {
                item: item.as_str().to_owned(),
                index: *index,
            }))
        }
        other => SavedPanelKind::from_tab_kind(other).map(SavedTab::Panel),
    }
}

// Why the identity form's Save did not go through when git could not write its config.
const IDENTITY_NOT_SAVED: &str = "git could not save your name and email. Check that its config file can be written, then try again.";

// Commits what is staged in `dir`; a refusal becomes its dialog text, with a note first when a
// hook that ran rewrote the index, and a missing identity asks for one instead.
fn commit_done(dir: &Path, message: &str, options: &GitOptions) -> GitWriteDone {
    let before = staged_paths(dir, options);
    match commit(dir, message, options) {
        Ok(o) => GitWriteDone::Committed {
            short_id: o.short_id,
            subject: o.subject,
        },
        Err(CommitError::NoIdentity) => GitWriteDone::NeedsIdentity,
        Err(e) => {
            let text = commit_failure_text(&e);
            let note = matches!(e, CommitError::Failed { .. })
                .then(|| staged_change_note(&before?, &staged_paths(dir, options)?))
                .flatten();
            GitWriteDone::Failed(match note {
                Some(note) => format!("{note}\n{text}"),
                None => text,
            })
        }
    }
}

// The collection-relative paths with something in the index, or `None` when git cannot say.
fn staged_paths(dir: &Path, options: &GitOptions) -> Option<std::collections::BTreeSet<PathBuf>> {
    match collection_status_with(dir, options).ok()? {
        // A cut listing keeps a path-order window that a hook can shift, so it cannot be compared.
        GitState::Repo(r) if !r.truncated => Some(
            r.stage
                .into_iter()
                .filter(|(_, s)| *s != StageState::Unstaged)
                .map(|(p, _)| p)
                .collect(),
        ),
        _ => None,
    }
}

// The (root, name) pairs the hint rule reads.
fn as_shown(names: &[(PathBuf, SharedString)]) -> Vec<(&Path, &str)> {
    (names.iter())
        .map(|(root, name)| (root.as_path(), name.as_ref()))
        .collect()
}

/// Rewrite each clash path at or under `from` to sit under `to`, once `rename` moved its file;
/// whether any moved. One that cannot be moved keeps its old path.
fn carry_clashes(
    set: &mut BTreeSet<String>,
    from: &ItemPath,
    to: &ItemPath,
    rename: impl Fn(&str, &str) -> std::io::Result<()>,
) -> bool {
    let mut moved = false;
    *set = std::mem::take(set)
        .into_iter()
        .map(|rel| {
            let new = (rel.strip_prefix(from.as_str()))
                .filter(|rest| rest.is_empty() || rest.starts_with('/'))
                .map(|rest| format!("{}{rest}", to.as_str()));
            match new {
                Some(new) if rename(&rel, &new).is_ok() => {
                    moved = true;
                    new
                }
                _ => rel,
            }
        })
        .collect();
    moved
}

// Whether `next` is the block `last` already announced. A commit hook's output may change on
// every retry (a timestamp, a counter), so any two hook refusals are one problem, and so are two
// holds, two files in the way, two that could not be removed or two switches that wait, since
// files are resolved one by one; the other blocks compare whole, since a secret refusal's findings
// are parsed fields, not raw output.
fn same_problem(last: &Block, next: &Block) -> bool {
    match (last, next) {
        (Block::Hook { .. }, Block::Hook { .. })
        | (Block::Held { .. }, Block::Held { .. })
        | (Block::InTheWay { .. }, Block::InTheWay { .. })
        | (Block::NotRemoved { .. }, Block::NotRemoved { .. })
        | (Block::NotWritten { .. }, Block::NotWritten { .. }) => true,
        _ => last == next,
    }
}

// The team states in which git rewrites the working tree and may leave it half merged.
fn rewriting(state: &TeamState) -> bool {
    matches!(state, TeamState::Pulling | TeamState::Squashing)
}

/// The one-line notice for what keeping `.env` out of git found at open; `None` when there is
/// nothing to say.
pub fn dotenv_notice(found: DotenvGit) -> Option<String> {
    match found {
        DotenvGit::Added => Some(crate::network_secrets::IGNORED_OPEN.to_owned()),
        DotenvGit::Tracked => Some(crate::network_secrets::TRACKED_OPEN.to_owned()),
        _ => None,
    }
}
