//! The team sync loop's driver: one thread owns the machine, reads inputs in order and runs each
//! action's git calls to completion before reading the next, so git never runs twice at once.

use std::cell::RefCell;
use std::collections::{HashMap, VecDeque};
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
use std::sync::{Arc, Condvar, Mutex, MutexGuard};
use std::time::{Duration, Instant, SystemTime};

use crate::git::{
    LeftOut, PullStop, Untold, commit_all_naming, is_locked_out, keep_unsent, left_text,
    not_removed_text, pre_sync_tip, pull_or_stop, switch_waits,
};
use crate::{
    CancelFlag, CommitError, ConflictPath, GitError, GitOptions, PullRange, RebasePulled,
    SubmoduleNotes, SyncError, discard_changes, exclude_dotenv, is_dirty, push, redact_url,
    remote_tip, settle_move, squash_unpushed, switch_files, tracking_tip, unpushed,
};

use super::{
    Block, Identity, Role, SyncFailure, TeamAction, TeamAuth, TeamEvent, TeamMachine, TeamState,
    classify, redact_token, team_options,
};

const COMMIT_MESSAGE: &str = "Save changes";
const DEBOUNCE_MIN: Duration = Duration::from_secs(3);
const DEBOUNCE_MAX: Duration = Duration::from_secs(5);
const DEBOUNCE_DEFAULT: Duration = Duration::from_secs(4);
/// How often a pull commits a save that raced it and tries again.
const DIRTY_RETRIES: u32 = 3;
/// How often a reader's check waits for git before a pull names what is in the way.
const CHECK_RETRIES: u32 = 3;
/// For how many debounces sync waits for a pull or a switch elsewhere before it names it: about two
/// minutes or more. A switch or pull itself has no time limit, so a slower hook still gets named.
const LOCKED_DEBOUNCES: u32 = 40;

/// Where a team collection lives, who syncs it, and how long a change settles before it commits.
#[derive(Debug, Clone)]
#[non_exhaustive]
pub struct TeamConfig {
    root: PathBuf,
    copies: PathBuf,
    auth: TeamAuth,
    identity: Identity,
    role: Role,
    base: GitOptions,
    debounce: Duration,
}

impl TeamConfig {
    /// The collection at `root` (the repository's top), conflict copies under `copies`, and a
    /// 4 s debounce.
    pub fn new(
        root: PathBuf,
        copies: PathBuf,
        auth: TeamAuth,
        identity: Identity,
        role: Role,
    ) -> TeamConfig {
        TeamConfig {
            root,
            copies,
            auth,
            identity,
            role,
            base: GitOptions::new(),
            debounce: DEBOUNCE_DEFAULT,
        }
    }

    /// The options the team env is laid over.
    pub fn base_options(mut self, base: GitOptions) -> TeamConfig {
        self.base = base;
        self
    }

    /// The quiet period after a change, clamped to 3 to 5 seconds.
    pub fn debounce(mut self, wait: Duration) -> TeamConfig {
        self.debounce = wait.clamp(DEBOUNCE_MIN, DEBOUNCE_MAX);
        self
    }

    /// For tests only: the quiet period without the clamp.
    #[doc(hidden)]
    pub fn debounce_unclamped(mut self, wait: Duration) -> TeamConfig {
        self.debounce = wait;
        self
    }

    /// The quiet period after a change.
    pub fn debounce_time(&self) -> Duration {
        self.debounce
    }

    /// The collection root.
    pub fn root(&self) -> &Path {
        &self.root
    }

    /// The folder conflict copies are written under.
    pub fn copies(&self) -> &Path {
        &self.copies
    }

    /// The user's role on the workspace.
    pub fn role(&self) -> Role {
        self.role
    }
}

/// The latest time the team replaced its history, as told to the person.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct Replaced {
    /// How many files changed or went away here.
    pub files: usize,
    /// The tip that pull ended on, which tells one time from the next.
    pub to: String,
}

impl Replaced {
    /// A pull that ended on `to` and changed or removed `files` files.
    pub fn new(files: usize, to: String) -> Replaced {
        Replaced { files, to }
    }
}

/// What the app shows of the sync loop.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct TeamStatus {
    /// Where the loop stands.
    pub state: TeamState,
    /// Local commits the remote does not have.
    pub unpushed: usize,
    /// The paths the latest pull conflicted on.
    pub conflicts: Vec<ConflictPath>,
    /// The latest time a pull changed or removed files because the team replaced its history; kept
    /// through later pulls.
    pub replaced: Option<Replaced>,
    /// Folders the latest commit left out because they are repositories of their own, relative to
    /// the repository's top folder, without a `/` at the end. Empty for a reader, who sends nothing.
    pub left_out: Vec<String>,
    /// Submodules that the latest commit left out or may have set back. Empty for a reader.
    pub submodules: SubmoduleNotes,
}

impl TeamStatus {
    /// A status of `state` with `unpushed` local commits and the latest pull's `conflicts`.
    pub fn new(state: TeamState, unpushed: usize, conflicts: Vec<ConflictPath>) -> TeamStatus {
        TeamStatus {
            state,
            unpushed,
            conflicts,
            replaced: None,
            left_out: Vec::new(),
            submodules: SubmoduleNotes::default(),
        }
    }
}

enum Input {
    Event(TeamEvent),
    ChangedAt(Vec<PathBuf>),
    RemoteMoved(Option<String>),
    Poll,
    SignedIn(TeamAuth, Identity),
    Stop,
}

/// The status plus what `flush` waits on: inputs sent but not yet read, and one being handled.
struct Shared {
    status: TeamStatus,
    /// What the latest commit left out, for the next `publish`. Put into `status` right away it
    /// would look published already, and nobody would be told.
    left_out: LeftOut,
    /// Whether `publish` has shown `left_out`.
    told: bool,
    queued: usize,
    in_flight: bool,
}

impl Shared {
    /// Takes what a commit left out. A submodule that an earlier one set back is kept until it was
    /// shown, since a pull may commit more than once before that.
    fn leave_out(&mut self, latest: LeftOut) {
        let before = std::mem::replace(&mut self.left_out, latest).submodules;
        let told = std::mem::replace(&mut self.told, false);
        if told || before.behind.is_empty() {
            return;
        }
        let now = &mut self.left_out.submodules;
        now.top = before.top;
        for name in before.behind {
            if !now.behind.contains(&name) {
                now.behind.push(name);
            }
        }
    }
}

type SharedState = Arc<(Mutex<Shared>, Condvar)>;

fn lock(shared: &SharedState) -> MutexGuard<'_, Shared> {
    shared.0.lock().unwrap_or_else(|e| e.into_inner())
}

/// Two lines in a file beside the copies folder, so that they outlive a restart. One lock, shared by
/// the driver and the app side, covers every read-modify-write, so a pull landing during a clear is
/// never lost.
#[derive(Clone)]
struct PairFile {
    path: PathBuf,
    lock: Arc<Mutex<()>>,
}

type TwoLines = (String, String);

impl PairFile {
    /// The file `<copies><suffix>`.
    fn new(copies: &Path, suffix: &str) -> PairFile {
        let mut name = copies.as_os_str().to_owned();
        name.push(suffix);
        PairFile {
            path: PathBuf::from(name),
            lock: Arc::new(Mutex::new(())),
        }
    }

    fn hold(&self) -> MutexGuard<'_, ()> {
        self.lock.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// The stored lines; a missing or malformed file is none.
    fn read(&self) -> Option<TwoLines> {
        let text = fs::read_to_string(&self.path).ok()?;
        let mut lines = text.lines();
        let (first, second) = (lines.next()?.trim(), lines.next()?.trim());
        (!first.is_empty() && !second.is_empty() && lines.next().is_none())
            .then(|| (first.to_owned(), second.to_owned()))
    }

    /// Stores what `next` makes of the stored lines, unless that is nothing. A failed write is
    /// ignored: it only costs a reminder at the next start.
    fn update(&self, next: impl FnOnce(Option<TwoLines>) -> Option<TwoLines>) {
        let _held = self.hold();
        if let Some((first, second)) = next(self.read()) {
            let _ = self.write(&first, &second);
        }
    }

    /// Written to a temporary file and renamed into place, so a crash never leaves one line.
    fn write(&self, first: &str, second: &str) -> std::io::Result<()> {
        let dir = self
            .path
            .parent()
            .ok_or_else(|| std::io::Error::other("the file needs a parent folder"))?;
        fs::create_dir_all(dir)?;
        let mut tmp = tempfile::NamedTempFile::new_in(dir)?;
        write!(tmp, "{first}\n{second}\n")?;
        tmp.as_file().sync_all()?;
        crate::file_replace::persist_over(tmp, &self.path)
    }

    fn pending(&self) -> Option<TwoLines> {
        let _held = self.hold();
        self.read()
    }

    /// Clears the file if it still holds these lines; whether it did.
    fn settle(&self, first: &str, second: &str) -> bool {
        let _held = self.hold();
        self.read().is_some_and(|(a, b)| a == first && b == second)
            && fs::remove_file(&self.path).is_ok()
    }
}

/// The pulls whose renamed secrets nobody has answered yet.
#[derive(Clone)]
struct RangeFile(PairFile);

impl RangeFile {
    fn new(copies: &Path) -> RangeFile {
        RangeFile(PairFile::new(copies, ".renames"))
    }

    /// Extends the range to `to`, keeping its start, or starts it at `pre` when there is none.
    fn record(&self, pre: Option<String>, to: &str) {
        self.0.update(|stored| {
            let from = stored.map(|(from, _)| from).or(pre)?;
            Some((from, to.to_owned()))
        });
    }

    fn pending(&self) -> Option<PullRange> {
        self.0.pending().map(|(from, to)| PullRange::new(from, to))
    }

    fn settle(&self, range: &PullRange) -> bool {
        self.0.settle(&range.from, &range.to)
    }
}

/// The replaced history that nobody has been told about yet.
#[derive(Clone)]
struct ReplacedFile(PairFile);

impl ReplacedFile {
    fn new(copies: &Path) -> ReplacedFile {
        ReplacedFile(PairFile::new(copies, ".replaced"))
    }

    /// A newer one takes the place of one that nobody has seen.
    fn record(&self, replaced: &Replaced) {
        self.0
            .update(|_| Some((replaced.files.to_string(), replaced.to.clone())));
    }

    fn pending(&self) -> Option<Replaced> {
        let (files, to) = self.0.pending()?;
        Some(Replaced::new(files.parse().ok()?, to))
    }

    fn settle(&self, replaced: &Replaced) -> bool {
        self.0.settle(&replaced.files.to_string(), &replaced.to)
    }
}

/// A running team sync loop. Dropping it stops the thread and cancels its git call in flight
/// without waiting for it.
#[non_exhaustive]
pub struct TeamSync {
    tx: Sender<Input>,
    shared: SharedState,
    cancel: CancelFlag,
    ranges: RangeFile,
    replaced: ReplacedFile,
}

impl TeamSync {
    /// Sets the status to Pulling (read roles too) and only then spawns the driver thread,
    /// whose first input is the start pull; `on_status` runs on the thread after each change.
    pub fn start(config: TeamConfig, on_status: Box<dyn Fn(&TeamStatus) + Send>) -> TeamSync {
        let replaced = ReplacedFile::new(&config.copies);
        let status = TeamStatus {
            state: TeamState::Pulling,
            unpushed: 0,
            conflicts: Vec::new(),
            replaced: replaced.pending(),
            left_out: Vec::new(),
            submodules: SubmoduleNotes::default(),
        };
        let shared: SharedState = Arc::new((
            Mutex::new(Shared {
                status,
                left_out: LeftOut::default(),
                told: true,
                queued: 0,
                in_flight: false,
            }),
            Condvar::new(),
        ));
        let (tx, rx) = mpsc::channel();
        let cancel = CancelFlag::new();
        let ranges = RangeFile::new(&config.copies);
        let sync = TeamSync {
            tx,
            shared: Arc::clone(&shared),
            cancel: cancel.clone(),
            ranges: ranges.clone(),
            replaced: replaced.clone(),
        };
        // A machine at rest pulls on a remote move, which is how the start pull begins.
        sync.send(Input::Event(TeamEvent::RemoteMoved));
        let opts = team_options(config.base.clone(), &config.auth, &config.identity);
        let driver = Driver {
            machine: TeamMachine::new(config.role),
            opts,
            config,
            shared,
            cancel,
            on_status,
            deadline: None,
            ranges,
            replaced,
            settled: false,
            unclear: 0,
            tried: HashMap::new(),
            locked_since: None,
            again: None,
            untold: RefCell::default(),
        };
        std::thread::spawn(move || driver.run(rx));
        sync
    }

    /// Files in the collection changed.
    pub fn changed(&self) {
        self.event(TeamEvent::Changed);
    }

    /// The files at `paths` below the collection root changed. While a branch switch waits for
    /// files, what the sync's own last try did to them is no change.
    pub fn changed_at(&self, paths: Vec<PathBuf>) {
        self.send(Input::ChangedAt(paths));
    }

    /// Commit now and push; true once the machine settled within `wait`.
    pub fn flush(&self, wait: Duration) -> bool {
        self.event(TeamEvent::Flush);
        let until = Instant::now() + wait;
        let mut guard = lock(&self.shared);
        loop {
            if guard.queued == 0 && !guard.in_flight && !busy(&guard.status.state) {
                return true;
            }
            let left = until.saturating_duration_since(Instant::now());
            if left.is_zero() {
                return false;
            }
            guard = match self.shared.1.wait_timeout(guard, left) {
                Ok((g, _)) => g,
                Err(e) => e.into_inner().0,
            };
        }
    }

    /// A notice's sha (`None`: unknown); equal to the tracking tip, it changes nothing.
    pub fn remote_moved(&self, sha: Option<String>) {
        self.send(Input::RemoteMoved(sha));
    }

    /// `remote_tip`: a new tip is `RemoteMoved`; success while Offline is `Reachable`.
    pub fn poll(&self) {
        self.send(Input::Poll);
    }

    /// The server can be reached again.
    pub fn reachable(&self) {
        self.event(TeamEvent::Reachable);
    }

    /// The user asked to try again.
    pub fn retry(&self) {
        self.event(TeamEvent::Retry);
    }

    /// The user discarded the outside edits.
    pub fn discard(&self) {
        self.event(TeamEvent::Discard);
    }

    /// The user signed in again: later git calls carry `auth`, and later commits `identity`.
    pub fn signed_in(&self, auth: TeamAuth, identity: Identity) {
        self.send(Input::SignedIn(auth, identity));
    }

    /// The user signed out.
    pub fn signed_out(&self) {
        self.event(TeamEvent::SignedOut);
    }

    /// The server said the repository is gone.
    pub fn gone(&self) {
        self.event(TeamEvent::Gone);
    }

    /// The user's role on the team changed.
    pub fn set_role(&self, role: Role) {
        self.event(TeamEvent::RoleChanged(role));
    }

    /// The loop's current status.
    pub fn status(&self) -> TeamStatus {
        lock(&self.shared).status.clone()
    }

    /// The range of pulls not yet answered: `<copies>.renames`, two lines `from`, `to`.
    pub fn pending_renames(&self) -> Option<PullRange> {
        self.ranges.pending()
    }

    /// Clears the pending range if it still equals `range`; whether it did.
    pub fn renames_settled(&self, range: &PullRange) -> bool {
        self.ranges.settle(range)
    }

    /// The person has seen `replaced`, so the next start doesn't tell it again; whether it was stored.
    pub fn replaced_told(&self, replaced: &Replaced) -> bool {
        self.replaced.settle(replaced)
    }

    fn event(&self, event: TeamEvent) {
        self.send(Input::Event(event));
    }

    /// Counts the input before sending it, so `flush` never sees an empty queue too early.
    fn send(&self, input: Input) {
        let mut guard = lock(&self.shared);
        guard.queued += 1;
        if self.tx.send(input).is_err() {
            guard.queued -= 1;
        }
    }
}

impl Drop for TeamSync {
    fn drop(&mut self) {
        self.cancel.cancel();
        let _ = self.tx.send(Input::Stop);
    }
}

fn busy(state: &TeamState) -> bool {
    matches!(
        state,
        TeamState::Committing | TeamState::Pushing | TeamState::Pulling | TeamState::Squashing
    )
}

struct Driver {
    machine: TeamMachine,
    config: TeamConfig,
    opts: GitOptions,
    shared: SharedState,
    cancel: CancelFlag,
    on_status: Box<dyn Fn(&TeamStatus) + Send>,
    deadline: Option<Instant>,
    ranges: RangeFile,
    replaced: ReplacedFile,
    /// Whether a push or a pull worked since the start and since the last refusal for a replaced
    /// history. Until then the person may still run a command that Apinata named.
    settled: bool,
    /// A reader's checks in a row that could not tell a file a pull left from an outside edit.
    unclear: u32,
    /// The files that a branch switch waits for, as the last try to write them left them.
    /// The folders above them are here too.
    tried: HashMap<PathBuf, Option<Stamp>>,
    /// Since when a pull or a switch elsewhere has held up every try.
    locked_since: Option<Instant>,
    /// What to run again after the debounce, and the state of the machine that waits for it.
    again: Option<(TeamAction, TeamState)>,
    /// What failed commits staged, for the one that works to tell about.
    untold: RefCell<Untold>,
}

/// What a commit or a pull came to.
struct Outcome {
    event: TeamEvent,
    /// Another window or command is moving files here, and `event` says so.
    locked: bool,
}

impl From<TeamEvent> for Outcome {
    fn from(event: TeamEvent) -> Self {
        let locked = false;
        Self { event, locked }
    }
}

/// What tells one state of a file on disk from the next.
#[derive(PartialEq, Eq)]
struct Stamp {
    size: u64,
    modified: Option<SystemTime>,
    /// Unix only: the inode, and the time of its last change of any kind.
    node: (u64, i64, i64),
}

/// The state of the file at `path`; `None` when there is none.
fn stamp(path: &Path) -> Option<Stamp> {
    let meta = path.symlink_metadata().ok()?;
    #[cfg(unix)]
    let node = {
        use std::os::unix::fs::MetadataExt as _;
        (meta.ino(), meta.ctime(), meta.ctime_nsec())
    };
    #[cfg(not(unix))]
    let node = (0, 0, 0);
    Some(Stamp {
        size: meta.len(),
        modified: meta.modified().ok(),
        node,
    })
}

impl Driver {
    /// Reads inputs until stopped; a quiet period that reaches the debounce deadline becomes
    /// `DebounceElapsed`.
    fn run(mut self, rx: Receiver<Input>) {
        // With the rule in the clone itself, a `.env` needs no line in the team's `.gitignore`,
        // which would pause a reader.
        if let Err(e) = exclude_dotenv(&self.config.root, &self.opts) {
            tracing::warn!("could not make git ignore .env: {e}");
        }
        loop {
            if self.cancel.is_cancelled() {
                return;
            }
            let input = match self.deadline {
                Some(at) => match rx.recv_timeout(at.saturating_duration_since(Instant::now())) {
                    Ok(input) => Some(input),
                    Err(RecvTimeoutError::Timeout) => None,
                    Err(RecvTimeoutError::Disconnected) => return,
                },
                None => match rx.recv() {
                    Ok(input) => Some(input),
                    Err(_) => return,
                },
            };
            {
                let mut guard = lock(&self.shared);
                if input.is_some() {
                    guard.queued = guard.queued.saturating_sub(1);
                }
                guard.in_flight = true;
            }
            let event = match input {
                Some(Input::Stop) => return,
                Some(input) => self.input(input),
                None => {
                    self.deadline = None;
                    self.elapsed()
                }
            };
            if let Some(event) = event {
                self.handle(event);
            }
            lock(&self.shared).in_flight = false;
            self.shared.1.notify_all();
        }
    }

    /// The end of the debounce: runs what a pull or a switch elsewhere held up, unless the machine
    /// went on without it.
    fn elapsed(&mut self) -> Option<TeamEvent> {
        if let Some((action, state)) = self.again.take() {
            if *self.machine.state() == state {
                self.run_all([action].into());
                return None;
            }
            self.locked_since = None;
        }
        Some(TeamEvent::DebounceElapsed)
    }

    /// Turns an input into the machine event it stands for, if any.
    fn input(&mut self, input: Input) -> Option<TeamEvent> {
        match input {
            Input::Event(event) => Some(event),
            Input::ChangedAt(paths) => (!self.wrote(&paths)).then_some(TeamEvent::Changed),
            Input::RemoteMoved(Some(sha)) => {
                let known = tracking_tip(&self.config.root, &self.opts).ok().flatten();
                (known.as_deref() != Some(sha.as_str())).then_some(TeamEvent::RemoteMoved)
            }
            Input::RemoteMoved(None) => Some(TeamEvent::RemoteMoved),
            Input::Poll => {
                let tip = remote_tip(&self.config.root, &self.cancel, &self.opts).ok()?;
                if *self.machine.state() == TeamState::Offline {
                    return Some(TeamEvent::Reachable);
                }
                let known = tracking_tip(&self.config.root, &self.opts).ok().flatten();
                (tip != known).then_some(TeamEvent::RemoteMoved)
            }
            Input::SignedIn(auth, identity) => {
                self.opts = team_options(self.config.base.clone(), &auth, &identity);
                self.config.auth = auth;
                self.config.identity = identity;
                Some(TeamEvent::SignedIn)
            }
            Input::Stop => None,
        }
    }

    /// Whether the last try for a waiting branch switch is all that happened at `paths`. On a full
    /// disk each try replaces such a file, and that must not start the next one.
    fn wrote(&self, paths: &[PathBuf]) -> bool {
        let waits = matches!(
            self.machine.state(),
            TeamState::Blocked(Block::NotWritten { .. })
        );
        let as_left = |path: &PathBuf| {
            self.tried
                .get(path)
                .is_some_and(|left| *left == stamp(path))
        };
        waits && !paths.is_empty() && paths.iter().all(as_left)
    }

    /// Feeds `event` to the machine and runs the actions it returns, and those their results
    /// return, in order and one at a time.
    fn handle(&mut self, event: TeamEvent) {
        let actions = self.machine.handle(event).into();
        self.publish(false);
        self.run_all(actions);
    }

    fn run_all(&mut self, mut actions: VecDeque<TeamAction>) {
        while let Some(action) = actions.pop_front() {
            if self.cancel.is_cancelled() {
                return;
            }
            if let Some(back) = self.act(action) {
                if matches!(back, TeamEvent::NotWritten { .. }) {
                    let root = &self.config.root;
                    let files = switch_files(root, &self.opts).unwrap_or_default();
                    // Some systems also name the folder of a file that changed.
                    let paths = files
                        .iter()
                        .flat_map(|file| file.ancestors().take_while(|at| at.starts_with(root)));
                    self.tried = paths.map(|at| (at.to_path_buf(), stamp(at))).collect();
                }
                actions.extend(self.machine.handle(back));
            }
            self.publish(true);
        }
    }

    fn act(&mut self, action: TeamAction) -> Option<TeamEvent> {
        let root = self.config.root.clone();
        match action {
            TeamAction::StartDebounce => {
                self.deadline = Some(Instant::now() + self.config.debounce);
                None
            }
            TeamAction::CancelDebounce => {
                self.deadline = None;
                None
            }
            // A commit that found nothing, with nothing unpushed either, has nothing to push.
            TeamAction::Commit => {
                let done = match self.commit() {
                    Err(refused) => refused,
                    Ok(false) if unpushed(&root, &self.opts).is_ok_and(|n| n == 0) => {
                        TeamEvent::NothingCommitted.into()
                    }
                    Ok(_) => TeamEvent::Committed.into(),
                };
                self.unless_locked(action, done)
            }
            TeamAction::Push => {
                let sent = push(&root, None, &self.cancel, &self.opts);
                self.note(&sent);
                Some(match sent {
                    Ok(_) => TeamEvent::PushAccepted,
                    Err(e) => TeamEvent::PushFailed(classify(&e)),
                })
            }
            TeamAction::Pull | TeamAction::Squash => {
                let done = self.pull(action == TeamAction::Pull);
                self.unless_locked(action, done)
            }
            TeamAction::CheckDirty => self.check(),
            TeamAction::DiscardChanges => discard_changes(&root, &self.opts).err().map(|e| {
                TeamEvent::PullFailed(SyncFailure::Other {
                    message: redact_token(&redact_url(&e.to_string())),
                })
            }),
        }
    }

    /// The event of `done`; none while a pull or a switch elsewhere holds `action` up, which runs
    /// again after the debounce. When that takes too long, the event says what is in the way.
    fn unless_locked(&mut self, action: TeamAction, done: Outcome) -> Option<TeamEvent> {
        self.again = None;
        if !done.locked {
            self.locked_since = None;
            return Some(done.event);
        }
        let since = *self.locked_since.get_or_insert_with(Instant::now);
        if since.elapsed() >= self.config.debounce * LOCKED_DEBOUNCES {
            self.locked_since = None;
            return Some(done.event);
        }
        // A machine at rest or blocked commits or pulls by itself when the debounce ends.
        let state = self.machine.state();
        if busy(state) {
            self.again = Some((action, state.clone()));
        }
        self.deadline = Some(Instant::now() + self.config.debounce);
        None
    }

    /// Whether a reader has outside edits. A file that a pull left here is none, so that is settled
    /// first; when git cannot do it now the check runs again after the quiet period, and after a few
    /// tries a pull meets the same error and reports it.
    fn check(&mut self) -> Option<TeamEvent> {
        let root = &self.config.root;
        let settled = settle_move(root, &self.opts);
        if let Err(e) = &settled
            && !matches!(e, GitError::NotRemoved { .. })
        {
            self.unclear += 1;
            if self.unclear < CHECK_RETRIES {
                self.deadline = Some(Instant::now() + self.config.debounce);
                return None;
            }
            self.unclear = 0;
            return Some(TeamEvent::RemoteMoved);
        }
        self.unclear = 0;
        Some(match settled {
            Err(e) => TeamEvent::NotRemoved {
                message: e.to_string(),
            },
            Ok(()) => TeamEvent::Dirty(is_dirty(root, &self.opts).unwrap_or(false)),
        })
    }

    /// Another failure, such as an unreachable server, says nothing about the history.
    fn note<T>(&mut self, done: &Result<T, SyncError>) {
        match done {
            Ok(_) => self.settled = true,
            Err(SyncError::Rewritten { .. }) => self.settled = false,
            Err(_) => {}
        }
    }

    /// Commits the whole tree: whether a commit was made, `CommitRefused` when git refused,
    /// `CommitFailed` when a cut-off pull or a new `.env` is in the way or HEAD holds two names
    /// that are one file here, `NotRemoved` while a file the team removed is stuck here,
    /// `NotWritten` while a branch switch waits for files, or `CommitHeld` while git waits for the
    /// person.
    fn commit(&self) -> Result<bool, Outcome> {
        let untold = &mut self.untold.borrow_mut();
        let done = commit_all_naming(&self.config.root, COMMIT_MESSAGE, untold, &self.opts);
        let event = match done {
            Ok((made, left_out)) => {
                lock(&self.shared).leave_out(left_out);
                // The named command would take this commit out with nothing pointing at it.
                if made.is_some()
                    && !self.settled
                    && let Err(e) = keep_unsent(&self.config.root, &self.opts)
                {
                    tracing::warn!("could not keep what was saved while sync waits: {e}");
                }
                return Ok(made.is_some());
            }
            Err(CommitError::Failed { output }) => TeamEvent::CommitRefused { output },
            // No hook refused: a cut-off pull could not be undone, or a new `.env` could not be
            // kept out, and the text says why.
            Err(CommitError::Git(GitError::Unfinished(message))) => {
                let locked = is_locked_out(&message);
                let event = match switch_waits(&self.config.root, &self.opts) {
                    true => TeamEvent::NotWritten { message },
                    false => TeamEvent::CommitFailed { message },
                };
                return Err(Outcome { event, locked });
            }
            Err(CommitError::Git(e @ GitError::NotRemoved { .. })) => TeamEvent::NotRemoved {
                message: e.to_string(),
            },
            Err(e @ CommitError::Twins { .. }) => TeamEvent::CommitFailed {
                message: e.to_string(),
            },
            Err(CommitError::Held(message)) => TeamEvent::CommitHeld { message },
            Err(e) => TeamEvent::CommitRefused {
                output: e.to_string(),
            },
        };
        Err(event.into())
    }

    /// A pull (`rebase`) or a squash. A write role flushes first, so a pull never meets edits
    /// still in their debounce; a save landing between that commit and the pull's clean-tree
    /// check is committed and the pull tried again, a few times before it counts as a failure.
    fn pull(&mut self, rebase: bool) -> Outcome {
        let writes = self.machine.role() != Role::Read;
        let (root, copies) = (&self.config.root, &self.config.copies);
        let mut tries = 0;
        loop {
            if writes && let Err(refused) = self.commit() {
                return refused;
            }
            let result = if rebase {
                pull_or_stop(root, copies, &self.cancel, &self.opts)
            } else {
                squash_unpushed(root, COMMIT_MESSAGE, copies, &self.cancel, &self.opts)
                    .map_err(PullStop::from)
            };
            let (result, fetch) = match result {
                Ok(done) => (Ok(done), false),
                Err(stop) => (Err(*stop.error), stop.fetch),
            };
            match result {
                Err(SyncError::Dirty) if writes && tries < DIRTY_RETRIES => tries += 1,
                Err(SyncError::Dirty) if writes => {
                    return TeamEvent::PullFailed(SyncFailure::Other {
                        message: "Files kept changing during the sync.".into(),
                    })
                    .into();
                }
                result => {
                    let locked = matches!(&result, Err(SyncError::Failed { stderr })
                        if is_locked_out(stderr));
                    let event = self.pulled(result, fetch);
                    return Outcome { event, locked };
                }
            }
        }
    }

    /// The event a pull or squash result stands for; it also records the pull's conflicts and a
    /// replaced history, and widens the pending rename range when HEAD moved. A file that the pull
    /// had to leave here is `NotRemoved`, told only once all of that is recorded. `fetch` says that
    /// the error is the fetch's.
    fn pulled(&mut self, result: Result<RebasePulled, SyncError>, fetch: bool) -> TeamEvent {
        self.note(&result);
        let moved_to = match &result {
            Ok(
                RebasePulled::FastForwarded { to }
                | RebasePulled::Rebased { to, .. }
                | RebasePulled::Conflicted { to, .. }
                | RebasePulled::Rewritten { to, .. },
            ) => Some(to),
            _ => None,
        };
        let moved = moved_to.is_some();
        if let Some(to) = moved_to {
            // Git runs before the range lock is taken, never under it.
            let pre = pre_sync_tip(&self.config.root, &self.opts).ok().flatten();
            self.ranges.record(pre, to);
        }
        let replaced = match &result {
            Ok(RebasePulled::Rewritten { to, files, .. }) if *files > 0 => {
                Some(Replaced::new(*files, to.clone()))
            }
            _ => None,
        };
        if let Some(replaced) = &replaced {
            self.replaced.record(replaced);
        }
        let (paths, conflicted) = match result {
            Ok(RebasePulled::Conflicted { paths, .. }) => (paths, true),
            Ok(RebasePulled::Rewritten { conflicts, .. }) => {
                let conflicted = !conflicts.is_empty();
                (conflicts, conflicted)
            }
            Ok(_) => (Vec::new(), false),
            Err(SyncError::Dirty) => return TeamEvent::Dirty(true),
            // A reader never commits, so its pull is what meets a file that an earlier one left.
            Err(e @ SyncError::NotRemoved { .. }) => {
                return TeamEvent::NotRemoved {
                    message: e.to_string(),
                };
            }
            // The same for a switch, which a writer meets too when it came during the fetch. It is
            // settled before anything else can fail this way.
            Err(SyncError::Failed { stderr })
                if !fetch && switch_waits(&self.config.root, &self.opts) =>
            {
                return TeamEvent::NotWritten { message: stderr };
            }
            // A reader's own rename is never sent, so only a teammate can part the names.
            Err(SyncError::Twins { name, other, .. }) if self.machine.role() == Role::Read => {
                let here = false;
                let error = SyncError::Twins { name, other, here };
                return TeamEvent::PullFailed(classify(&error));
            }
            Err(SyncError::FileAgainstFolder { name, .. }) if self.machine.role() == Role::Read => {
                let here = false;
                let error = SyncError::FileAgainstFolder { name, here };
                return TeamEvent::PullFailed(classify(&error));
            }
            // A pull goes over to a new history by itself when it can, so what is left needs the person.
            Err(e @ SyncError::Rewritten { .. }) => {
                let message = redact_token(&redact_url(&e.to_string()));
                return TeamEvent::PullFailed(SyncFailure::Other { message });
            }
            Err(e) => return TeamEvent::PullFailed(classify(&e)),
        };
        {
            let mut guard = lock(&self.shared);
            guard.status.conflicts = paths;
            if replaced.is_some() {
                guard.status.replaced = replaced;
            }
        }
        let unsent = unpushed(&self.config.root, &self.opts);
        if moved {
            match settle_move(&self.config.root, &self.opts) {
                Err(GitError::NotRemoved { path, why }) => {
                    // With commits still to send, or an unknown number, not everything is up to date.
                    let message = match unsent {
                        Ok(0) => left_text(&path, &why),
                        _ => not_removed_text(&path, &why),
                    };
                    return TeamEvent::NotRemoved { message };
                }
                // A writer's next commit meets the error again; a reader has none, so it checks.
                Err(_) if self.machine.role() == Role::Read => {
                    self.deadline = Some(Instant::now() + self.config.debounce);
                }
                _ => {}
            }
        }
        TeamEvent::Pulled {
            unpushed: unsent.unwrap_or(0),
            conflicted,
        }
    }

    /// Refreshes the status from the machine, and after an action the unpushed count, and
    /// reports it when it changed. The count is read before locking, so `status` never waits.
    fn publish(&self, after_action: bool) {
        let count = after_action
            .then(|| unpushed(&self.config.root, &self.opts).ok())
            .flatten();
        let fresh = {
            let mut guard = lock(&self.shared);
            let before = guard.status.clone();
            guard.status.state = self.machine.state().clone();
            // Nothing of a reader's is sent, and a later commit names all of it anew. The role is the
            // machine's, since a refused push changes it too.
            if self.machine.role() == Role::Read {
                guard.left_out = LeftOut::default();
            }
            guard.status.left_out = guard.left_out.folders.clone();
            guard.status.submodules = guard.left_out.submodules.clone();
            guard.told = true;
            if let Some(count) = count {
                guard.status.unpushed = count;
            }
            (guard.status != before).then(|| guard.status.clone())
        };
        if let Some(status) = fresh {
            (self.on_status)(&status);
        }
        self.shared.1.notify_all();
    }
}
