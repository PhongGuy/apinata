//! The mock servers the status bar toggles: core's mock, one per collection, bound to
//! 127.0.0.1 on the collection's remembered port and started on the app's tokio runtime so
//! the UI never waits. A running server reloads its routes when the saved files change.

use std::collections::HashMap;
use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use apinata_core::mock::{self, MockHandle, MockOptions};
use gpui_kit::{App, AppContext as _, Task};

use crate::command::MockSource;
use crate::snapshot::{CollectionSnapshot, RequestView};
use crate::tokio_bridge;

/// The toggle's tooltip while the server is off.
pub const MOCK_TIP: &str = "Answer calls on 127.0.0.1 with this collection's saved examples";

/// The toggle's tooltip while the server answers for the collection `name` on `port`: which
/// collection, how to add examples and how to stop it.
pub fn running_tip(name: &str, port: u16) -> String {
    format!(
        "Mocking {name} on port {port} with saved examples. Save a response as an example to \
         add one. Click to stop the mock server."
    )
}

/// The status bar's short line beside the address: how many examples the server answers from.
pub fn status(examples: usize) -> String {
    match examples {
        0 => "No examples yet".to_owned(),
        1 => "1 example".to_owned(),
        n => format!("{n} examples"),
    }
}

/// One route a running mock answers, with the names of the examples behind it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ServedRoute {
    /// The upper-case method.
    pub method: String,
    /// The path template, such as `/users/:id`.
    pub path: String,
    /// The example names, in the order the server tries them.
    pub names: Vec<String>,
}

/// The served list's line while nothing is saved: where an example comes from.
pub const EMPTY_HOW_TO: &str = "Send a request, then use Save example in the response pane.";

/// The served list's note on what counts and what a miss gets.
pub const SERVED_NOTE: &str = "Only saved examples are served. Other calls get 404.";

/// The served list's note on which of several examples answers, as core's pick decides it.
pub const WINNER_NOTE: &str = "When a request has several examples, a call gets the one with \
                               the most saved query parameters, all of which must match. \
                               Otherwise it gets the first.";

// The served list stays short enough to read at a glance; the rest is only counted.
const SERVED_CAP: usize = 8;

/// One line per route as it is drawn, "METHOD path · names" with hidden characters marked,
/// capped at eight with an "and N more" line.
pub fn served_lines(routes: &[ServedRoute]) -> Vec<String> {
    let mut lines: Vec<String> = (routes.iter().take(SERVED_CAP))
        .map(|r| format!("{} {} · {}", r.method, r.path, r.names.join(", ")))
        .map(crate::ui::display_safe)
        .collect();
    if routes.len() > SERVED_CAP {
        lines.push(format!("and {} more", routes.len() - SERVED_CAP));
    }
    lines
}

/// How many received calls the list shows, newest first.
pub const RECEIVED_CAP: usize = 20;

/// The line under a received list of `total` calls that counts the ones not shown.
pub fn received_more(total: usize) -> Option<String> {
    (total > RECEIVED_CAP).then(|| format!("and {} older", total - RECEIVED_CAP))
}

/// Core's RFC 3339 stamp as local "HH:MM:SS", or the stamp itself when it does not parse.
pub fn hit_time(at: &str) -> String {
    at.parse::<jiff::Timestamp>().map_or_else(
        |_| at.to_owned(),
        |at| {
            at.to_zoned_datetime(jiff::tz::TimeZone::system())
                .strftime("%H:%M:%S")
                .to_string()
        },
    )
}

/// One received call as "time METHOD path · example", the example being "no match" for a miss
/// and the status for an injected fault, then the fault scenario's part as core's log line
/// writes it, such as `[flaky: 503 injected, +420ms]`. The time is core's UTC stamp shown in
/// local time. The line is as drawn: a path is the caller's and a name the file's, so hidden
/// characters are marked.
pub fn received_line(hit: &mock::MockHit) -> String {
    let time = hit_time(&hit.at);
    let answer = match (&hit.example, &hit.scenario) {
        (Some(example), _) => example.clone(),
        (None, _) if hit.fault.is_some() => hit.status.to_string(),
        // Core refuses a call naming a scenario it cannot run with 400 and no example.
        (None, Some(name)) if hit.status == 400 => format!("unknown scenario `{name}`"),
        (None, _) => "no match".to_owned(),
    };
    let part = scenario_part(hit);
    crate::ui::display_safe(format!(
        "{time} {} {} · {answer}{part}",
        hit.method, hit.path
    ))
}

// The bracket core's line ends with when a scenario applied, so both logs read the same.
fn scenario_part(hit: &mock::MockHit) -> String {
    let Some(name) = &hit.scenario else {
        return String::new();
    };
    let line = hit.line();
    (line.rfind(&format!(" [{name}")))
        .filter(|_| line.ends_with(']'))
        .map_or_else(String::new, |at| line[at..].to_owned())
}

/// How often the open received list rereads the refused and unread counts, which change
/// without a hit.
pub const REFUSED_TICK: std::time::Duration = std::time::Duration::from_millis(500);

/// How many connections a running server refused, the limit it refused them at, and how many
/// answers it dropped unread.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Refused {
    /// Connections closed unanswered so far.
    pub count: u64,
    /// How many connections the server keeps open at once.
    pub limit: usize,
    /// Answers dropped because the client stopped reading them.
    pub unread: u64,
}

/// The received list's warning once a server refused connections, worded as the command
/// line's stop line; `None` while nothing was refused.
pub fn refused_line(refused: Refused) -> Option<String> {
    let Refused { count, limit, .. } = refused;
    let noun = if count == 1 {
        "connection"
    } else {
        "connections"
    };
    (count > 0).then(|| format!("{count} {noun} refused at the limit of {limit}"))
}

/// The received list's warning once a server dropped answers its clients stopped reading,
/// worded as the command line's stop line; `None` while none was.
pub fn unread_line(refused: Refused) -> Option<String> {
    let count = refused.unread;
    let noun = if count == 1 { "answer" } else { "answers" };
    (count > 0).then(|| format!("{count} {noun} dropped because the client stopped reading"))
}

/// The fault scenarios a running mock offers: the usable ones in file order, and the declared
/// ones it refused, each with why.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Scenarios {
    /// The names that can be selected.
    pub usable: Vec<String>,
    /// `(name, reason)` for each declared scenario that breaks a rule.
    pub invalid: Vec<(String, String)>,
}

/// `(name, reason)` for each fault scenario `collection` declares that breaks a rule.
pub fn refused_scenarios(collection: &apinata_core::Collection) -> Vec<(String, String)> {
    (mock::invalid_scenarios(collection).iter())
        .map(|s| (s.name().to_owned(), s.reason().to_owned()))
        .collect()
}

// The tail core adds to a warning when a reload clears the selected scenario.
const CLEARED_TAIL: &str = ", so no mock scenario is selected now";

/// The mock command's label in the palette and the collection menu: what choosing it does.
pub fn command_label(on: bool) -> &'static str {
    if on {
        "Stop mock server"
    } else {
        "Start mock server"
    }
}

/// Where one collection's mock server stands.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MockState {
    /// Not running.
    Off,
    /// Turned on and still binding.
    Starting,
    /// Answering on this address.
    On(SocketAddr),
}

enum Slot {
    // The id tells a finished start apart from one a later toggle replaced.
    Starting {
        id: u64,
        _task: Task<()>,
    },
    // `reload` is the rebuild in flight; `again` asks for one more once it lands.
    On {
        handle: MockHandle,
        reload: Option<Task<()>>,
        again: bool,
    },
}

/// Every collection's server, by absolute root. Dropping a server's handle stops it, so a
/// closed collection or a quitting app takes its servers with it.
#[derive(Default)]
pub struct MockServers {
    slots: HashMap<PathBuf, Slot>,
    // The snapshot each server's routes were last asked for, to tell when the files moved on.
    seen: HashMap<PathBuf, Arc<CollectionSnapshot>>,
    // A stop still closing its listener, kept here so an abandoned start cannot cancel it; the
    // receiver closes when it is done, and every later start waits for that to reuse the port.
    stopping: HashMap<PathBuf, (Task<()>, async_channel::Receiver<()>)>,
    next: u64,
    port: Option<u16>,
    max_connections: Option<usize>,
    rebuilds: u64,
    // The fault scenario chosen per collection; it outlives a stop so the next start uses it.
    chosen: HashMap<PathBuf, String>,
    // The declared scenarios each running server refused, read from the files it serves.
    invalid: HashMap<PathBuf, Vec<(String, String)>>,
}

impl MockServers {
    /// The state of `root`'s server.
    pub fn state(&self, root: &Path) -> MockState {
        match self.slots.get(root) {
            None => MockState::Off,
            Some(Slot::Starting { .. }) => MockState::Starting,
            Some(Slot::On { handle, .. }) => MockState::On(handle.addr()),
        }
    }

    /// How many saved examples `root`'s running server answers from.
    pub fn examples(&self, root: &Path) -> Option<usize> {
        match self.slots.get(root) {
            Some(Slot::On { handle, .. }) => Some(handle.routes().iter().map(|r| r.examples).sum()),
            _ => None,
        }
    }

    /// The routes `root`'s running server answers, with their example names.
    pub fn served(&self, root: &Path) -> Option<Vec<ServedRoute>> {
        match self.slots.get(root) {
            Some(Slot::On { handle, .. }) => Some(
                (handle.routes().iter())
                    .map(|r| ServedRoute {
                        method: r.method.clone(),
                        path: r.path.clone(),
                        names: r.names.clone(),
                    })
                    .collect(),
            ),
            _ => None,
        }
    }

    /// The calls `root`'s running server has answered, oldest first.
    pub fn hits(&self, root: &Path) -> Option<Vec<mock::MockHit>> {
        match self.slots.get(root) {
            Some(Slot::On { handle, .. }) => Some(handle.hits()),
            _ => None,
        }
    }

    /// How many connections `root`'s running server refused at its limit.
    pub fn refused(&self, root: &Path) -> Option<Refused> {
        match self.slots.get(root) {
            Some(Slot::On { handle, .. }) => Some(Refused {
                count: handle.refused_connections(),
                limit: handle.max_connections(),
                unread: handle.unread_answers(),
            }),
            _ => None,
        }
    }

    /// The fault scenarios `root`'s running server offers.
    pub fn scenarios(&self, root: &Path) -> Option<Scenarios> {
        match self.slots.get(root) {
            Some(Slot::On { handle, .. }) => Some(Scenarios {
                usable: handle.scenarios(),
                invalid: self.invalid.get(root).cloned().unwrap_or_default(),
            }),
            _ => None,
        }
    }

    /// Records the declared scenarios `root`'s server refused, as read from the files it
    /// started from.
    pub fn set_refused(&mut self, root: &Path, refused: Vec<(String, String)>) {
        self.invalid.insert(root.to_path_buf(), refused);
    }

    /// The fault scenario chosen for `root`, used by its running server and its next start.
    pub fn scenario(&self, root: &Path) -> Option<String> {
        self.chosen.get(root).cloned()
    }

    /// Chooses `name` for `root`, or no scenario. A running server switches at once and keeps
    /// its current choice when it refuses `name`, giving core's reason.
    pub fn choose_scenario(&mut self, root: &Path, name: Option<&str>) -> Result<(), String> {
        if let Some(Slot::On { handle, .. }) = self.slots.get(root) {
            handle.set_scenario(name).map_err(|e| e.to_string())?;
        }
        match name {
            Some(name) => self.chosen.insert(root.to_path_buf(), name.to_owned()),
            None => self.chosen.remove(root),
        };
        Ok(())
    }

    /// Selects `root`'s chosen scenario, or none, on its newly running server, which started
    /// under the choice of that moment. Returns core's refusal, with the note that the server
    /// runs without one, when the choice cannot be used.
    pub fn apply_chosen(&mut self, root: &Path) -> Option<String> {
        let Some(Slot::On { handle, .. }) = self.slots.get(root) else {
            return None;
        };
        let name = self.chosen.get(root);
        let refused = handle.set_scenario(name.map(String::as_str)).err()?;
        let _ = handle.set_scenario(None);
        Some(format!("{refused}{CLEARED_TAIL}"))
    }

    /// Forgets `root`'s chosen scenario once its running server no longer offers it, as after
    /// a reload that removed it, and returns core's warning saying so.
    pub fn drop_lost_scenario(&mut self, root: &Path) -> Option<String> {
        let Some(Slot::On { handle, .. }) = self.slots.get(root) else {
            return None;
        };
        let name = self.chosen.get(root)?;
        if handle.scenarios().contains(name) {
            return None;
        }
        let warning = (handle.warnings().iter())
            .find(|w| w.ends_with(CLEARED_TAIL) && w.contains(&format!("`{name}`")))
            .cloned()
            .unwrap_or_else(|| format!("the mock scenario `{name}` is gone{CLEARED_TAIL}"));
        self.chosen.remove(root);
        Some(warning)
    }

    /// Empties `root`'s running server's record of the calls it answered.
    pub fn clear_hits(&self, root: &Path) {
        if let Some(Slot::On { handle, .. }) = self.slots.get(root) {
            handle.clear_hits();
        }
    }

    // Test-only, through `Workspace::set_mock_port`: the port later starts bind.
    pub(crate) fn set_port(&mut self, port: u16) {
        self.port = Some(port);
    }

    // Test-only, through `Workspace::set_mock_max_connections`: the limit later starts use.
    pub(crate) fn set_max_connections(&mut self, n: usize) {
        self.max_connections = Some(n);
    }

    /// The connection limit a test set for every start, else core's default.
    pub fn max_connections(&self) -> usize {
        self.max_connections
            .unwrap_or(mock::DEFAULT_MAX_CONNECTIONS)
    }

    /// Records `snapshot` as what `root`'s routes are built from. Returns whether `root`'s
    /// running server should rebuild them: the saved state differs from the last one seen and
    /// no rebuild is in flight, else one in flight is asked to run again once it lands.
    /// A server still starting keeps the snapshot its start saw, so nothing saved meanwhile
    /// is missed once it runs.
    pub fn observe(&mut self, root: &Path, snapshot: Arc<CollectionSnapshot>) -> bool {
        let Some(Slot::On { reload, again, .. }) = self.slots.get_mut(root) else {
            return false;
        };
        let moved = (self.seen.get(root)).is_none_or(|old| routes_differ(old, &snapshot));
        self.seen.insert(root.to_path_buf(), snapshot);
        if moved && reload.is_some() {
            *again = true;
        }
        moved && reload.is_none()
    }

    /// How many rebuilds have started, across every collection.
    pub fn rebuilds(&self) -> u64 {
        self.rebuilds
    }

    /// Keeps `task` as `root`'s rebuild in flight.
    pub fn reloading(&mut self, root: &Path, task: Task<()>) {
        if let Some(Slot::On { reload, again, .. }) = self.slots.get_mut(root) {
            self.rebuilds += 1;
            *reload = Some(task);
            *again = false;
        }
    }

    /// Swaps in the routes of `source` when it arrived, and ends the rebuild. Returns whether
    /// a newer change asked for another one meanwhile.
    pub fn reloaded(&mut self, root: &Path, source: Option<&MockSource>) -> bool {
        let Some(Slot::On {
            handle,
            reload,
            again,
        }) = self.slots.get_mut(root)
        else {
            return false;
        };
        match source {
            Some(source) => {
                handle.reload(&source.collection, &source.context);
                let refused = refused_scenarios(&source.collection);
                self.invalid.insert(root.to_path_buf(), refused);
            }
            // The routes are still the old ones, so the next snapshot must rebuild them.
            None => {
                self.seen.remove(root);
            }
        }
        *reload = None;
        std::mem::take(again)
    }

    /// Closes once `root`'s last stopped server has released its listener.
    pub fn stopped(&self, root: &Path) -> Option<async_channel::Receiver<()>> {
        self.stopping.get(root).map(|(_, done)| done.clone())
    }

    /// Records a start for `root` running as `task` and returns its id.
    pub fn begin(
        &mut self,
        root: PathBuf,
        seen: Option<Arc<CollectionSnapshot>>,
        task: impl FnOnce(u64) -> Task<()>,
    ) -> u64 {
        match seen {
            Some(seen) => self.seen.insert(root.clone(), seen),
            None => self.seen.remove(&root),
        };
        self.next += 1;
        let id = self.next;
        self.slots.insert(
            root,
            Slot::Starting {
                id,
                _task: task(id),
            },
        );
        id
    }

    /// Keeps `handle` as `root`'s server when start `id` is still the one waited for; a
    /// replaced start's server is stopped. Returns whether it was kept.
    pub fn finish(&mut self, root: &Path, id: u64, handle: MockHandle) -> bool {
        match self.slots.get(root) {
            Some(Slot::Starting { id: current, .. }) if *current == id => {
                let on = Slot::On {
                    handle,
                    reload: None,
                    again: false,
                };
                self.slots.insert(root.to_path_buf(), on);
                true
            }
            _ => false,
        }
    }

    /// Forgets start `id` of `root` that failed; returns whether it was still current.
    pub fn fail(&mut self, root: &Path, id: u64) -> bool {
        let current = matches!(
            self.slots.get(root),
            Some(Slot::Starting { id: current, .. }) if *current == id
        );
        if current {
            self.slots.remove(root);
        }
        current
    }

    /// Stops `root`'s server, or abandons its start. The listener closes in the background;
    /// the next start of `root` waits for that through [`MockServers::stopped`].
    pub fn stop(&mut self, root: &Path, cx: &App) {
        self.seen.remove(root);
        self.invalid.remove(root);
        match self.slots.remove(root) {
            Some(Slot::On { handle, .. }) if tokio_bridge::is_running(cx) => {
                let stop = tokio_bridge::spawn(cx, handle.stop());
                let (closed, done) = async_channel::bounded(1);
                let task = cx.background_spawn(async move {
                    let _ = stop.await;
                    drop(closed);
                });
                self.stopping.insert(root.to_path_buf(), (task, done));
            }
            _ => {}
        }
    }

    /// The port a test set for every start, if any.
    pub fn port(&self) -> Option<u16> {
        self.port
    }
}

/// Whether the saved state the routes are built from may differ between two snapshots. A
/// clean request's view is rebuilt only when its file or examples change; once it holds a
/// draft, only example edits and outside changes to the file count. Any save counts, since a
/// later keystroke in the same batch can leave a saved request looking untouched.
pub fn routes_differ(old: &CollectionSnapshot, new: &CollectionSnapshot) -> bool {
    if old.selected_environment != new.selected_environment
        || old.context_generation != new.context_generation
        || old.save_seq != new.save_seq
    {
        return true;
    }
    let (old, new) = (&old.content.requests, &new.content.requests);
    if Arc::ptr_eq(old, new) {
        return false;
    }
    let saved = |r: &&Arc<RequestView>| !r.draft;
    if old.values().filter(saved).count() != new.values().filter(saved).count() {
        return true;
    }
    new.iter()
        .filter(|(_, r)| !r.draft)
        .any(|(path, r)| match old.get(path) {
            Some(was) if Arc::ptr_eq(was, r) => false,
            Some(was) if r.dirty => saved_part(was) != saved_part(r),
            _ => true,
        })
}

// What of a drafted request's view comes from its file: the examples, written straight to
// disk, and the mark of the last outside change.
fn saved_part(r: &RequestView) -> (Vec<&str>, u64) {
    let names = r.examples.iter().map(|e| e.name.as_str()).collect();
    (names, r.reloaded)
}

/// Starts core's mock over `source` on 127.0.0.1:`port` under the fault `scenario`, keeping
/// at most `max_connections` open, on the tokio runtime. With `fallback`, a port that cannot
/// be bound gives way to a free one. A scenario the files no longer offer is left out rather
/// than failing the start;
/// [`MockServers::apply_chosen`] reports it. Every answered call signals `hits`; a full
/// channel already holds a signal, so a burst coalesces into one.
pub fn start(
    source: MockSource,
    port: u16,
    fallback: bool,
    scenario: Option<String>,
    max_connections: usize,
    hits: async_channel::Sender<()>,
    cx: &App,
) -> Task<Result<MockHandle, String>> {
    if !tokio_bridge::is_running(cx) {
        return Task::ready(Err("the background runtime is not running".into()));
    }
    let options = move |port, scenario: Option<String>| {
        let hits = hits.clone();
        MockOptions::new()
            .bind(IpAddr::V4(Ipv4Addr::LOCALHOST))
            .port(port)
            .scenario(scenario)
            .max_connections(max_connections)
            .on_hit(move |_| {
                let _ = hits.try_send(());
            })
    };
    let job = tokio_bridge::spawn(cx, async move {
        let (collection, context) = (&source.collection, &source.context);
        let mut scenario = scenario;
        let first = match mock::start(collection, context, options(port, scenario.clone())).await {
            Err(mock::MockError::UnknownScenario(_) | mock::MockError::InvalidScenario { .. }) => {
                scenario = None;
                mock::start(collection, context, options(port, None)).await
            }
            started => started,
        };
        match first {
            Err(mock::MockError::Bind(_)) if fallback && port != 0 => {
                mock::start(collection, context, options(0, scenario)).await
            }
            started => started,
        }
        .map_err(|e| e.to_string())
    });
    cx.background_spawn(async move { job.await.map_err(|e| e.to_string()).and_then(|r| r) })
}
