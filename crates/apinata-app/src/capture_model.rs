//! A Capture tab's model: the recording proxy's settings as typed, the live rows it reports
//! (core-redacted and masked with the collection's secret values), and starting and stopping it
//! on the app's tokio runtime.

use std::net::{IpAddr, SocketAddr};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, SystemTime};

use apinata_core::capture::{self, CaptureEvent, CaptureLimit, CaptureOptions};
use gpui_kit::{App, AppContext as _, AsyncApp, Context, Entity, Global, Task, WeakEntity};

use crate::command::Command;
use crate::scrub;
use crate::tokio_bridge;
use crate::workspace::Workspace;

/// The newest rows the panel keeps.
pub const ROW_CAP: usize = 1000;

/// The panel's inputs as typed; `options` checks them as `apinata capture` does.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CaptureSettings {
    /// The address to listen on.
    pub bind: String,
    /// The port to listen on; 0 picks a free one.
    pub port: String,
    /// Whether an address that is not loopback may be bound.
    pub allow_non_loopback: bool,
    /// The reverse-proxy target; blank runs a forward proxy.
    pub upstream: String,
    /// Whether upstream certificates go unchecked.
    pub insecure: bool,
    /// The most of each body kept.
    pub body_bytes: String,
    /// The most exchanges recorded.
    pub max_entries: String,
    /// The most bytes recorded in all.
    pub max_bytes: String,
    /// Whether HTTPS to `intercept_hosts` is decrypted with a CA made for this run.
    pub intercept: bool,
    /// The hosts to decrypt, separated by commas or spaces; ignored while `intercept` is off.
    pub intercept_hosts: String,
}

impl Default for CaptureSettings {
    fn default() -> Self {
        CaptureSettings {
            bind: "127.0.0.1".into(),
            port: "8888".into(),
            allow_non_loopback: false,
            upstream: String::new(),
            insecure: false,
            body_bytes: "1MiB".into(),
            max_entries: "5000".into(),
            max_bytes: "64MiB".into(),
            intercept: false,
            intercept_hosts: String::new(),
        }
    }
}

/// Checked settings: the proxy's options and the two caps the warning rows name.
struct Checked {
    options: CaptureOptions,
    max_entries: usize,
    max_bytes: usize,
}

impl CaptureSettings {
    /// Each field checked; an error starts with the field's label: "Listen address: ",
    /// "Port: ", "Body limit: ", "Most exchanges: ", "Most bytes: " or "Intercept hosts: ". A
    /// non-loopback address without `allow_non_loopback` is refused here, before anything binds. A blank upstream is none.
    pub fn options(&self) -> Result<CaptureOptions, String> {
        self.check().map(|c| c.options)
    }

    fn check(&self) -> Result<Checked, String> {
        let bind = self.bind.trim();
        let ip: IpAddr = bind
            .parse()
            .map_err(|_| format!("Listen address: {bind} is not an IP address"))?;
        if !self.allow_non_loopback && !ip.is_loopback() {
            return Err(format!(
                "Listen address: {ip} is not a loopback address; turn on Allow non-loopback to accept clients from the local network"
            ));
        }
        let port = digits(&self.port)
            .and_then(|p| p.parse::<u16>().ok())
            .ok_or("Port: expected a whole number from 0 to 65535")?;
        let body_bytes =
            capture::parse_size(self.body_bytes.trim()).map_err(|e| format!("Body limit: {e}"))?;
        let max_entries = digits(&self.max_entries)
            .and_then(|n| n.parse::<usize>().ok())
            .ok_or("Most exchanges: expected a whole number")?;
        let max_bytes =
            capture::parse_size(self.max_bytes.trim()).map_err(|e| format!("Most bytes: {e}"))?;
        let mut options = CaptureOptions::new()
            .bind(ip)
            .port(port)
            .allow_non_loopback(self.allow_non_loopback)
            .insecure(self.insecure)
            .body_bytes(body_bytes)
            .max_entries(max_entries)
            .max_bytes(max_bytes);
        // Core validates the upstream URL when it starts and reports it as its own error.
        let upstream = self.upstream.trim();
        if !upstream.is_empty() {
            options = options.upstream(upstream);
        }
        // Decrypting needs the proxy to see CONNECT, so a reverse-proxy upstream rules it out.
        if self.intercept {
            let hosts: Vec<String> = self
                .intercept_hosts
                .split(|c: char| c == ',' || c.is_whitespace())
                .filter(|h| !h.is_empty())
                .map(str::to_owned)
                .collect();
            if hosts.is_empty() {
                return Err("Intercept hosts: list at least one host name to decrypt".into());
            }
            if !upstream.is_empty() {
                return Err(
                    "Intercept hosts: decrypting works only as a forward proxy; clear Upstream"
                        .into(),
                );
            }
            options = options.intercept(hosts);
        }
        Ok(Checked {
            options,
            max_entries,
            max_bytes,
        })
    }
}

/// `s` trimmed when it is ASCII digits only, so signs, spaces and fractions are refused.
fn digits(s: &str) -> Option<&str> {
    let s = s.trim();
    (!s.is_empty() && s.bytes().all(|b| b.is_ascii_digit())).then_some(s)
}

/// What a row reports.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RowKind {
    /// A recorded exchange.
    Exchange,
    /// A recorded exchange that did not complete.
    Failed,
    /// A closed CONNECT tunnel.
    Tunnel,
    /// A refused connection or request.
    Refused,
    /// A CONNECT decrypted with the capture's CA.
    Intercepted,
    /// A recording cap was reached.
    Warning,
}

/// One line of the live list.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CaptureRow {
    /// What the row reports.
    pub kind: RowKind,
    /// The masked line shown.
    pub text: String,
}

/// One event as a row, worded as the CLI prints it, with every value in `secrets` masked;
/// `None` for events the panel does not list (`SaveFailed`, unknown ones).
pub fn event_row(
    event: &CaptureEvent,
    max_entries: usize,
    max_bytes: usize,
    secrets: &[String],
) -> Option<CaptureRow> {
    let (kind, text) = match event {
        CaptureEvent::Exchange(captured) => {
            let e = &captured.exchange;
            let mut text = format!(
                "{} {} -> {} ({} ms)",
                e.method,
                e.url,
                e.status,
                e.time.as_millis()
            );
            match &captured.error {
                Some(error) => {
                    text.push_str(&format!(": {error}"));
                    (RowKind::Failed, text)
                }
                None => (RowKind::Exchange, text),
            }
        }
        CaptureEvent::Tunnel {
            authority,
            sent,
            received,
            duration,
        } => (
            RowKind::Tunnel,
            format!(
                "CONNECT {authority} tunnel closed: {sent} bytes sent, {received} received, {} ms (not recorded)",
                duration.as_millis()
            ),
        ),
        CaptureEvent::Refused { peer, reason } => {
            (RowKind::Refused, format!("refused {peer}: {reason}"))
        }
        CaptureEvent::Intercepted { authority } => (
            RowKind::Intercepted,
            format!("CONNECT {authority} decrypted with the capture CA"),
        ),
        CaptureEvent::ClientRejectedCert { authority } => (
            RowKind::Refused,
            format!(
                "CONNECT {authority}: the client refused the capture CA; trust the CA file above in that client"
            ),
        ),
        CaptureEvent::Limit(CaptureLimit::Entries) => (
            RowKind::Warning,
            format!(
                "Reached the most exchanges ({max_entries}); later exchanges are forwarded but not recorded"
            ),
        ),
        CaptureEvent::Limit(CaptureLimit::Bytes) => (
            RowKind::Warning,
            format!(
                "Reached the most bytes ({}); later bodies are recorded as their size only, and exchanges that no longer fit are not recorded",
                size_text(max_bytes)
            ),
        ),
        _ => return None,
    };
    Some(CaptureRow {
        kind,
        text: scrub::scrub_text(&text, secrets),
    })
}

/// A size as `N MiB` when it is a whole number of MiB, else `N bytes`.
fn size_text(n: usize) -> String {
    if n != 0 && n.is_multiple_of(1 << 20) {
        format!("{} MiB", n >> 20)
    } else {
        format!("{n} bytes")
    }
}

/// The directory per-run CA files are written in.
struct CaDir(PathBuf);

impl Global for CaDir {}

/// `{client}: {setting} ({note})`, formatted as the CLI does: the setting is `name=value` for
/// an env var or a flag and `name value` for an import, the value quoted with `shell_word`.
pub fn recipe_line(r: &capture::TrustRecipe) -> String {
    let sep = if r.kind == capture::RecipeKind::Import {
        ' '
    } else {
        '='
    };
    let value = apinata_core::shell_word(&r.value);
    format!("{}: {}{sep}{value} ({})", r.client, r.name, r.note)
}

/// How old a CA file must be before the startup sweep removes it; a live run's file is younger.
const CA_FILE_MAX_AGE: Duration = Duration::from_secs(24 * 3600);

/// Sets the directory for per-run CA files and sweeps it in the background.
pub fn install_ca_dir(dir: PathBuf, cx: &mut App) {
    cx.set_global(CaDir(dir.clone()));
    cx.background_spawn(async move { sweep_ca_dir(&dir, SystemTime::now()) })
        .detach();
}

/// Removes `capture-*.pem` files in `dir` last modified over 24 hours before `now`; other
/// files and errors are left alone.
pub fn sweep_ca_dir(dir: &Path, now: SystemTime) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let name = entry.file_name();
        let ours = name
            .to_str()
            .is_some_and(|n| n.starts_with("capture-") && n.ends_with(".pem"));
        let expired = entry
            .metadata()
            .and_then(|m| m.modified())
            .ok()
            .and_then(|modified| now.duration_since(modified).ok())
            .is_some_and(|age| age > CA_FILE_MAX_AGE);
        if ours && expired {
            let _ = std::fs::remove_file(entry.path());
        }
    }
}

/// Writes `pem` to a new world-readable `capture-<random>.pem` in `dir`, so any client the user
/// points at it can read it; a failure leaves no file behind and says why.
fn write_ca_file(dir: Option<&Path>, pem: &str) -> Result<PathBuf, String> {
    use std::io::Write as _;
    let dir = dir.ok_or("Intercept hosts: no directory for the CA certificate")?;
    let why = |e: std::io::Error| {
        format!(
            "Could not write the CA certificate in {}: {e}",
            dir.display()
        )
    };
    std::fs::create_dir_all(dir).map_err(why)?;
    let mut file = tempfile::Builder::new()
        .prefix("capture-")
        .suffix(".pem")
        .tempfile_in(dir)
        .map_err(why)?;
    file.write_all(pem.as_bytes()).map_err(why)?;
    let (_, path) = file.keep().map_err(|e| why(e.error))?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        let public = std::fs::Permissions::from_mode(0o644);
        if let Err(e) = std::fs::set_permissions(&path, public) {
            let _ = std::fs::remove_file(&path);
            return Err(why(e));
        }
    }
    Ok(path)
}

/// Where the proxy stands.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum CaptureState {
    /// Never started.
    Idle,
    /// Reading the secrets and binding.
    Starting,
    /// Listening on the address.
    Running(SocketAddr),
    /// Closing the listener.
    Stopping,
    /// Stopped; the recording is kept.
    Stopped,
    /// The start failed, for the reason given.
    Failed(String),
}

/// Where importing the stopped capture stands.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ImportState {
    /// Not asked since the last start.
    Idle,
    /// Waiting for the collection to place it.
    Importing,
    /// Placed as these folders, holding `requests` requests in all.
    Done {
        /// Each new folder's path in the collection.
        folders: Vec<String>,
        /// The requests placed.
        requests: usize,
    },
    /// Nothing was placed, for the reason given.
    Failed(String),
}

/// The proxy of one Capture tab. Dropping the model drops its handle, which stops the proxy,
/// and removes its CA file.
pub struct CaptureModel {
    workspace: Entity<Workspace>,
    root: PathBuf,
    settings: CaptureSettings,
    state: CaptureState,
    rows: Vec<CaptureRow>,
    exchanges: usize,
    secrets: Vec<String>,
    caps: (usize, usize),
    handle: Option<capture::CaptureHandle>,
    ca_file: Option<PathBuf>,
    spki_pin: Option<String>,
    har: Option<Arc<str>>,
    task: Option<Task<()>>,
    stop_task: Option<Task<()>>,
    import: ImportState,
    import_task: Option<Task<()>>,
}

impl CaptureModel {
    /// An idle model for the collection at `root`, with the default settings.
    pub fn new(workspace: Entity<Workspace>, root: PathBuf) -> Self {
        CaptureModel {
            workspace,
            root,
            settings: CaptureSettings::default(),
            state: CaptureState::Idle,
            rows: Vec::new(),
            exchanges: 0,
            secrets: Vec::new(),
            caps: (0, 0),
            handle: None,
            ca_file: None,
            spki_pin: None,
            har: None,
            task: None,
            stop_task: None,
            import: ImportState::Idle,
            import_task: None,
        }
    }

    /// The collection's root.
    pub fn root(&self) -> &Path {
        &self.root
    }

    /// The settings as typed.
    pub fn settings(&self) -> &CaptureSettings {
        &self.settings
    }

    /// Replaces the settings; a running proxy keeps the ones it started with.
    pub fn set_settings(&mut self, settings: CaptureSettings, cx: &mut Context<Self>) {
        self.settings = settings;
        cx.notify();
    }

    /// Where the proxy stands.
    pub fn state(&self) -> &CaptureState {
        &self.state
    }

    /// The newest rows, oldest first.
    pub fn rows(&self) -> &[CaptureRow] {
        &self.rows
    }

    /// Exchange events seen since the last start, including rows dropped by [`ROW_CAP`].
    pub fn exchanges(&self) -> usize {
        self.exchanges
    }

    /// The last stopped capture's redacted HAR document, if one finished.
    pub fn har(&self) -> Option<&Arc<str>> {
        self.har.as_ref()
    }

    /// The running or stopping capture's CA file, while it exists.
    pub fn ca_file(&self) -> Option<&Path> {
        self.ca_file.as_deref()
    }

    /// The running capture's SPKI pin, while intercepting.
    pub fn spki_pin(&self) -> Option<&str> {
        self.spki_pin.as_deref()
    }

    /// Deletes the CA file, if one is held, and forgets the pin.
    fn remove_ca_file(&mut self) {
        self.spki_pin = None;
        if let Some(path) = self.ca_file.take() {
            let _ = std::fs::remove_file(path);
        }
    }

    fn set_state(&mut self, state: CaptureState, cx: &mut Context<Self>) {
        self.state = state;
        cx.notify();
    }

    /// Starts from Idle, Stopped or Failed. Bad settings fail at once with nothing bound; the
    /// collection's secret values are read before the bind, and a failure to read them fails
    /// the start, so no row is ever shown unmasked.
    pub fn start(&mut self, cx: &mut Context<Self>) {
        if !matches!(
            self.state,
            CaptureState::Idle | CaptureState::Stopped | CaptureState::Failed(_)
        ) {
            return;
        }
        let checked = match self.settings.check() {
            Ok(checked) => checked,
            Err(why) => return self.set_state(CaptureState::Failed(why), cx),
        };
        self.rows.clear();
        self.exchanges = 0;
        self.har = None;
        self.import = ImportState::Idle;
        self.import_task = None;
        if !tokio_bridge::is_running(cx) {
            let why = "the background runtime is not running".to_owned();
            return self.set_state(CaptureState::Failed(why), cx);
        }
        let (reply, answer) = async_channel::bounded(1);
        let root = self.root.clone();
        let asked = self.workspace.update(cx, |w, cx| {
            w.send(&root, Command::SecretValues { reply }, cx)
        });
        if asked.is_none() {
            return self.set_state(
                CaptureState::Failed(no_secrets("the collection is not open")),
                cx,
            );
        }
        self.set_state(CaptureState::Starting, cx);
        let ca_dir = cx.try_global::<CaDir>().map(|d| d.0.clone());
        let Checked {
            options,
            max_entries,
            max_bytes,
        } = checked;
        self.task = Some(cx.spawn(async move |this, cx| {
            let secrets = match answer.recv().await {
                Ok(Ok(values)) => values,
                Ok(Err(e)) => return fail(&this, no_secrets(&e), cx),
                Err(e) => return fail(&this, no_secrets(&e.to_string()), cx),
            };
            let (tx, events) = async_channel::unbounded::<CaptureEvent>();
            let on_event = move |event| {
                let _ = tx.try_send(event);
            };
            let bind = capture::start(options, on_event);
            let started = cx.update(|cx| tokio_bridge::spawn(cx, bind));
            let handle = match started.await {
                Ok(Ok(handle)) => handle,
                Ok(Err(e)) => return fail(&this, e.to_string(), cx),
                Err(e) => return fail(&this, e.to_string(), cx),
            };
            // An intercepting run's CA is on disk before it is announced, so a recipe never
            // names a missing file; when it cannot be written, returning drops the handle.
            let ca = match handle.ca_pem() {
                Some(pem) => match write_ca_file(ca_dir.as_deref(), &pem) {
                    Ok(path) => Some((path, handle.spki_pin())),
                    Err(why) => return fail(&this, why, cx),
                },
                None => None,
            };
            let ca_path = ca.as_ref().map(|(path, _)| path.clone());
            // The secrets land before the first event is applied, so every row is masked.
            let running = this.update(cx, |m, cx| {
                m.secrets = secrets;
                m.caps = (max_entries, max_bytes);
                (m.ca_file, m.spki_pin) = ca.map_or((None, None), |(path, pin)| (Some(path), pin));
                let addr = handle.addr();
                m.handle = Some(handle);
                m.set_state(CaptureState::Running(addr), cx);
            });
            if running.is_err() {
                if let Some(path) = ca_path {
                    let _ = std::fs::remove_file(path);
                }
                return;
            }
            // `finish` drops the handle and with it the sender, which ends this loop.
            while let Ok(event) = events.recv().await {
                if this.update(cx, |m, cx| m.apply(event, cx)).is_err() {
                    return;
                }
            }
        }));
    }

    /// Running: stops the proxy, keeps its HAR and ends Stopped. Starting: abandons the start
    /// (dropping the task aborts a bind in flight and drops any handle it made), back to Idle.
    pub fn stop(&mut self, cx: &mut Context<Self>) {
        match self.state {
            CaptureState::Running(_) => {
                let Some(handle) = self.handle.take() else {
                    return;
                };
                self.set_state(CaptureState::Stopping, cx);
                let finish = tokio_bridge::spawn(cx, handle.finish());
                self.stop_task = Some(cx.spawn(async move |this, cx| {
                    let har = finish.await.ok().map(Arc::<str>::from);
                    let _ = this.update(cx, |m, cx| {
                        m.har = har;
                        m.remove_ca_file();
                        m.set_state(CaptureState::Stopped, cx);
                    });
                }));
            }
            CaptureState::Starting => {
                self.task = None;
                self.set_state(CaptureState::Idle, cx);
            }
            _ => {}
        }
    }

    /// Stopped, with a recording that holds at least one exchange, and no import in flight.
    pub fn can_import(&self) -> bool {
        self.state == CaptureState::Stopped
            && self.exchanges > 0
            && self.har.is_some()
            && self.import != ImportState::Importing
    }

    /// Where importing stands.
    pub fn import_state(&self) -> &ImportState {
        &self.import
    }

    /// Sends the kept HAR to the actor for `into`, a `/`-separated folder path (blank or `/`
    /// alone is the root; outer `/` and spaces trimmed). Without `can_import`: Failed "Stop the
    /// capture first" while one runs, else "Nothing was recorded to import". A new `start`
    /// resets it to Idle. A call while an import is in flight does nothing.
    pub fn import(&mut self, into: &str, cx: &mut Context<Self>) {
        if self.import == ImportState::Importing {
            return;
        }
        let har = match (&self.har, self.can_import()) {
            (Some(har), true) => Arc::clone(har),
            _ => {
                let why = match self.state {
                    CaptureState::Starting | CaptureState::Running(_) | CaptureState::Stopping => {
                        "Stop the capture first"
                    }
                    _ => "Nothing was recorded to import",
                };
                self.import = ImportState::Failed(why.to_owned());
                return cx.notify();
            }
        };
        let into = folder_path(into);
        let (reply, answer) = async_channel::bounded(1);
        let root = self.root.clone();
        let command = Command::ImportCapture { har, into, reply };
        let asked = self
            .workspace
            .update(cx, |w, cx| w.send(&root, command, cx));
        if asked.is_none() {
            self.import = ImportState::Failed("The collection is not open".to_owned());
            return cx.notify();
        }
        self.import = ImportState::Importing;
        cx.notify();
        self.import_task = Some(cx.spawn(async move |this, cx| {
            let done = match answer.recv().await {
                Ok(Ok(placed)) => ImportState::Done {
                    folders: placed
                        .iter()
                        .map(|p| p.folder.as_str().to_owned())
                        .collect(),
                    requests: placed.iter().map(|p| p.requests).sum(),
                },
                Ok(Err(why)) => ImportState::Failed(why),
                Err(e) => ImportState::Failed(e.to_string()),
            };
            let _ = this.update(cx, |m, cx| {
                m.import = done;
                cx.notify();
            });
        }));
    }

    fn apply(&mut self, event: CaptureEvent, cx: &mut Context<Self>) {
        if matches!(event, CaptureEvent::Exchange(_)) {
            self.exchanges += 1;
        }
        let (max_entries, max_bytes) = self.caps;
        if let Some(row) = event_row(&event, max_entries, max_bytes, &self.secrets) {
            self.rows.push(row);
            if self.rows.len() > ROW_CAP {
                let extra = self.rows.len() - ROW_CAP;
                self.rows.drain(..extra);
            }
        }
        cx.notify();
    }
}

impl Drop for CaptureModel {
    fn drop(&mut self) {
        self.remove_ca_file();
    }
}

/// A typed folder path as segments; core checks each segment when it creates the folder.
fn folder_path(into: &str) -> Vec<String> {
    let trimmed = into.trim().trim_matches('/').trim();
    if trimmed.is_empty() {
        return Vec::new();
    }
    trimmed.split('/').map(str::to_owned).collect()
}

fn no_secrets(e: &str) -> String {
    format!("Could not read the collection's secrets, so nothing was captured: {e}")
}

fn fail(this: &WeakEntity<CaptureModel>, why: String, cx: &mut AsyncApp) {
    let _ = this.update(cx, |m, cx| m.set_state(CaptureState::Failed(why), cx));
}
