//! The app's log file: warnings and errors as sanitized, size-capped lines with one rotated
//! sibling, so a bug report can carry what went wrong without any secret or credential.

use std::backtrace::Backtrace;
use std::fs::{self, File, OpenOptions};
use std::io::{self, Write as _};
use std::path::{Path, PathBuf};
use std::sync::{Mutex, MutexGuard, PoisonError, TryLockError};

use apinata_core::SecretMask;

/// The size past which the log rotates to its one older sibling.
pub const LOG_CAP: u64 = 1024 * 1024;

/// The longest message a line keeps; the rest is cut so one record cannot fill the file.
pub const MAX_MESSAGE: usize = 8 * 1024;

/// An append-only log file that rotates to `rotated_path` once it would pass its cap.
#[derive(Debug)]
pub struct LogFile {
    path: PathBuf,
    cap: u64,
    file: Option<File>,
}

impl LogFile {
    /// Creates the parent directory (0700 on Unix) and opens `path` to append (0600 on Unix),
    /// rotating first when the file already holds `cap` bytes or more.
    pub fn open(path: &Path, cap: u64) -> io::Result<LogFile> {
        if let Some(dir) = path.parent() {
            create_private_dir(dir)?;
        }
        let mut log = LogFile {
            path: path.to_path_buf(),
            cap,
            file: Some(open_append(path)?),
        };
        if log.len()? >= cap {
            log.rotate()?;
        }
        Ok(log)
    }

    /// Writes `line` with one `write_all`, rotating first when the file's current on-disk
    /// length plus `line.len()` would pass `cap` and the file is not empty. A failed rename or
    /// write is returned as `Err`; the sink then disables the file for the session.
    pub fn append(&mut self, line: &str) -> io::Result<()> {
        let len = self.len()?;
        if len > 0 && len.saturating_add(line.len() as u64) > self.cap {
            self.rotate()?;
        }
        self.handle()?.write_all(line.as_bytes())
    }

    /// The file this log writes to.
    pub fn path(&self) -> &Path {
        &self.path
    }

    // The length on disk, not a running count, so another instance's writes count too.
    fn len(&mut self) -> io::Result<u64> {
        Ok(self.handle()?.metadata()?.len())
    }

    fn handle(&mut self) -> io::Result<&mut File> {
        match self.file {
            Some(ref mut file) => Ok(file),
            None => Ok(self.file.insert(open_append(&self.path)?)),
        }
    }

    // The handle is closed before the rename so Windows can move the file; `rename`
    // replaces an older rotated file.
    fn rotate(&mut self) -> io::Result<()> {
        drop(self.file.take());
        fs::rename(&self.path, rotated_path(&self.path))?;
        self.file = Some(open_append(&self.path)?);
        Ok(())
    }
}

/// Creates `dir` and its parents, private to the user (0700) on Unix.
#[cfg(unix)]
pub fn create_private_dir(dir: &Path) -> io::Result<()> {
    use std::os::unix::fs::DirBuilderExt as _;
    fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(dir)
}

/// Creates `dir` and its parents, private to the user (0700) on Unix.
#[cfg(not(unix))]
pub fn create_private_dir(dir: &Path) -> io::Result<()> {
    fs::create_dir_all(dir)
}

fn open_append(path: &Path) -> io::Result<File> {
    let mut options = OpenOptions::new();
    options.create(true).append(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt as _;
        options.mode(0o600);
    }
    options.open(path)
}

/// `<dir>/<stem>.1.<ext>` beside `path`: `apinata.log` -> `apinata.1.log`.
pub fn rotated_path(path: &Path) -> PathBuf {
    let stem = path.file_stem().unwrap_or_default().to_string_lossy();
    let name = match path.extension() {
        Some(ext) => format!("{stem}.1.{}", ext.to_string_lossy()),
        None => format!("{stem}.1"),
    };
    path.with_file_name(name)
}

/// `<RFC 3339 UTC, millis> pid=<pid> <LEVEL> <area>: <message>\n`; each further message line
/// is prefixed with four spaces; a message over MAX_MESSAGE bytes is cut at a char boundary
/// and ends in " [cut]".
pub fn format_line(
    at: jiff::Timestamp,
    pid: u32,
    level: log::Level,
    area: &str,
    message: &str,
) -> String {
    let cut = message.len() > MAX_MESSAGE;
    let kept = &message[..message.floor_char_boundary(MAX_MESSAGE)];
    let mut line = format!("{at:.3} pid={pid} {level} {area}: ");
    for (i, part) in kept.lines().enumerate() {
        if i > 0 {
            line.push_str("\n    ");
        }
        line.push_str(part);
    }
    if cut {
        line.push_str(" [cut]");
    }
    line.push('\n');
    line
}

/// Masks every value `mask` knows, then cuts userinfo, query and fragment from each
/// `scheme://` token.
pub fn sanitize(text: &str, mask: Option<&SecretMask>) -> String {
    match mask {
        Some(mask) => cut_urls(&mask.redact(text)),
        None => cut_urls(text),
    }
}

// Stands in for an address whose parts cannot be told apart safely.
const WITHHELD_ADDRESS: &str = "[address withheld]";

// Each `scheme://` token keeps scheme, host, port and path; userinfo, query and fragment go.
// A token ends at whitespace, a quote, `<`, `>`, a backtick or `)`.
fn cut_urls(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(at) = rest.find("://") {
        let head = &rest[..at];
        let start = head
            .char_indices()
            .rev()
            .take_while(|(_, c)| c.is_ascii_alphanumeric() || matches!(c, '+' | '-' | '.'))
            .last()
            .map_or(at, |(i, _)| i);
        let is_url = head[start..].starts_with(|c: char| c.is_ascii_alphabetic());
        let tail = &rest[at + 3..];
        let end = tail
            .find(|c: char| c.is_whitespace() || matches!(c, '"' | '\'' | '<' | '>' | '`' | ')'))
            .unwrap_or(tail.len());
        out.push_str(&rest[..at + 3]);
        let token = &tail[..end];
        if is_url {
            // The userinfo ends at the last `@`. An `@` after a `/`, `?` or `#` may instead sit in
            // a password, the path or the query, so the whole address is withheld.
            match token.rsplit_once('@') {
                Some((before, _)) if before.contains(['/', '?', '#']) => {
                    out.push_str(WITHHELD_ADDRESS);
                }
                other => {
                    let located = other.map_or(token, |(_, host)| host);
                    out.push_str(&located[..located.find(['?', '#']).unwrap_or(located.len())]);
                }
            }
        } else {
            out.push_str(token);
        }
        rest = &tail[end..];
    }
    out.push_str(rest);
    out
}

/// Whether the process log is writing, and where, or why not.
#[derive(Debug, Clone, PartialEq)]
pub enum LogStatus {
    /// `install` has not run in this process.
    NotStarted,
    /// Lines go to this file.
    Writing(PathBuf),
    /// The file could not be opened or written; the reason is shown.
    Unavailable(String),
}

// The one process-wide sink. Nothing in this module may call a `log` or `tracing` macro while
// it is held: the bridge would re-enter and deadlock on this mutex.
struct Sink {
    status: LogStatus,
    file: Option<LogFile>,
    learned: Vec<String>,
    mask: Option<SecretMask>,
}

static SINK: Mutex<Sink> = Mutex::new(Sink {
    status: LogStatus::NotStarted,
    file: None,
    learned: Vec::new(),
    mask: None,
});

fn sink() -> MutexGuard<'static, Sink> {
    SINK.lock().unwrap_or_else(PoisonError::into_inner)
}

// Written to the process's real stderr, which a test harness's capture of `eprintln!` misses.
fn unavailable_note(why: &io::Error) {
    let _ = writeln!(io::stderr(), "apinata: log file unavailable: {why}");
}

impl Sink {
    // Masks first so a multi-line secret is matched whole, then indents and cuts the result.
    fn write(&mut self, level: log::Level, area: &str, message: &str) {
        if self.file.is_some() {
            let clean = sanitize(message, self.mask.as_ref());
            self.write_clean(level, area, &clean);
        }
    }

    // Appends text that is already sanitized; a failed write turns the file off for the session.
    fn write_clean(&mut self, level: log::Level, area: &str, clean: &str) {
        let Some(file) = self.file.as_mut() else {
            return;
        };
        let line = format_line(
            jiff::Timestamp::now(),
            std::process::id(),
            level,
            area,
            clean,
        );
        if let Err(e) = file.append(&line) {
            unavailable_note(&e);
            self.file = None;
            self.status = LogStatus::Unavailable(e.to_string());
        }
    }
}

/// Opens the log at `path`, sets the process logger at Warn and above, and chains a panic
/// hook in front of the current one. A later call changes nothing and returns `status()`.
/// A failure to open prints one `apinata: log file unavailable: <reason>` line to stderr.
pub fn install(path: &Path) -> LogStatus {
    let status = {
        let mut sink = sink();
        if sink.status != LogStatus::NotStarted {
            return sink.status.clone();
        }
        sink.status = match LogFile::open(path, LOG_CAP) {
            Ok(file) => {
                sink.file = Some(file);
                LogStatus::Writing(path.to_path_buf())
            }
            Err(e) => {
                unavailable_note(&e);
                LogStatus::Unavailable(e.to_string())
            }
        };
        sink.status.clone()
    };
    // Another logger set first keeps its place; ours then sees nothing.
    if log::set_logger(&BRIDGE).is_ok() {
        log::set_max_level(log::LevelFilter::Warn);
    }
    let previous = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        let thread = std::thread::current();
        let location = info.location().map(ToString::to_string);
        let backtrace = Backtrace::force_capture().to_string();
        let note = crash_text(
            thread.name().unwrap_or("unnamed"),
            location.as_deref(),
            info.payload(),
            &backtrace,
        );
        // A panic while the sink is held skips its note rather than deadlock.
        let held = match SINK.try_lock() {
            Ok(sink) => Some(sink),
            Err(TryLockError::Poisoned(poisoned)) => Some(poisoned.into_inner()),
            Err(TryLockError::WouldBlock) => None,
        };
        if let Some(mut sink) = held {
            sink.write(log::Level::Error, "panic", &note);
        }
        previous(info)
    }));
    status
}

/// Whether the process log is writing, and where, or why not.
pub fn status() -> LogStatus {
    sink().status.clone()
}

/// Adds `values` (empty ones skipped) to the secrets every later line is masked against.
pub fn learn_secrets(values: &[String]) {
    let mut sink = sink();
    let before = sink.learned.len();
    for value in values {
        if !value.is_empty() && !sink.learned.contains(value) {
            sink.learned.push(value.clone());
        }
    }
    if sink.learned.len() != before {
        sink.mask = Some(SecretMask::new(&sink.learned));
    }
}

/// `text` through `sanitize` with every learned secret.
pub fn redact_known(text: &str) -> String {
    sanitize(text, sink().mask.as_ref())
}

/// Runs `sanitize(message, learned mask)` first, then `format_line` on the result, then appends;
/// a no-op before install or once the file failed. A failed rename or write disables the file
/// for the session with one stderr line.
pub fn record(level: log::Level, area: &str, message: &str) {
    sink().write(level, area, message);
}

/// The part of the app a reported message comes from; it names the line in the log.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum Area {
    /// Unsaved drafts kept across runs.
    Drafts,
    /// The cookie jar file.
    Cookies,
    /// Checking for and installing an update.
    Update,
    /// Bundled fonts and themes.
    Theme,
    /// The saved session.
    Session,
    /// Starting the app and opening its window.
    Startup,
    /// The platform keychain.
    Keychain,
    /// The app's other files on disk.
    Files,
}

impl Area {
    /// The lowercase name shown in the log line and the stderr echo.
    pub fn as_str(self) -> &'static str {
        match self {
            Area::Drafts => "drafts",
            Area::Cookies => "cookies",
            Area::Update => "update",
            Area::Theme => "theme",
            Area::Session => "session",
            Area::Startup => "startup",
            Area::Keychain => "keychain",
            Area::Files => "files",
        }
    }
}

/// Reports one of the app's own problems: `message` is sanitized as `record` does, appended to
/// the log when it is writing, and echoed to stderr as `apinata: <area>: <message>` either way.
/// Pass only paths, counts, keys and error text; never a body, a header or a variable's value.
pub fn report(level: log::Level, area: Area, message: &str) {
    let clean = {
        let mut sink = sink();
        let clean = sanitize(message, sink.mask.as_ref());
        sink.write_clean(level, area.as_str(), &clean);
        clean
    };
    // Echoed once the sink is free, so a slow or closed stderr never holds up the log.
    eprintln!("apinata: {}: {clean}", area.as_str());
}

// The first `::` segment of a kept target: GPUI, its kit, renderer and event-loop crates.
// Network, portal and D-Bus crates may carry request data and are left out.
const ALLOWED: &[&str] = &[
    "gpui",
    "gpui_base",
    "gpui_component",
    "gpui_kit",
    "gpui_kit_assets",
    "gpui_util",
    "sum_tree",
    "gpui_platform_linux",
    "gpui_platform_macos",
    "gpui_platform_apple",
    "gpui_platform_ios",
    "gpui_platform_windows",
    "gpui_platform_web",
    "gpui_renderer_d3d11",
    "gpui_renderer_wgpu",
    "wgpu_core",
    "wgpu_hal",
    "naga",
    "calloop",
    "x11rb",
];

// Modules inside allowed crates whose messages quote painted text, parsed response content
// or, for a failed image load, its address and the reply's body.
const DENIED: &[&str] = &[
    "gpui::asset_cache",
    "gpui::fast::text",
    "gpui_base::text::format",
    "gpui_base::text::node",
];

/// Whether a record with `target` may reach the file: it is not a denied module or inside one,
/// and its first `::` segment starts with `apinata` or is on the allow-list.
pub fn target_allowed(target: &str) -> bool {
    let denied = DENIED.iter().any(|prefix| {
        target
            .strip_prefix(prefix)
            .is_some_and(|rest| rest.is_empty() || rest.starts_with("::"))
    });
    let head = target.split("::").next().unwrap_or_default();
    !denied && (head.starts_with("apinata") || ALLOWED.contains(&head))
}

/// Whether a record is the text system failing on a family that cannot exist. The kit and the
/// font preference ask for one on purpose to learn what a missing font resolves to.
pub fn startup_probe(target: &str, message: &str) -> bool {
    target == "gpui::text_system" && message.contains("-font-that-is-not-installed")
}

/// The crash note: `panic in thread '<thread>' at <location or "unknown location">: <payload>`,
/// then `\nbacktrace:\n<backtrace>` when `backtrace` is not empty. The payload is shown only
/// when it is a `&'static str`; anything else reads `[message withheld]`.
pub fn crash_text(
    thread: &str,
    location: Option<&str>,
    payload: &(dyn std::any::Any + Send),
    backtrace: &str,
) -> String {
    // A formatted message may hold a value; only a literal is known to be safe.
    let message = payload
        .downcast_ref::<&'static str>()
        .copied()
        .unwrap_or("[message withheld]");
    let location = location.unwrap_or("unknown location");
    let mut note = format!("panic in thread '{thread}' at {location}: {message}");
    if !backtrace.is_empty() {
        note.push_str("\nbacktrace:\n");
        note.push_str(backtrace);
    }
    note
}

// Feeds `log` records, and tracing events bridged into them, to the sink.
struct Bridge;

static BRIDGE: Bridge = Bridge;

impl log::Log for Bridge {
    fn enabled(&self, metadata: &log::Metadata<'_>) -> bool {
        metadata.level() <= log::Level::Warn && target_allowed(metadata.target())
    }

    fn log(&self, record: &log::Record<'_>) {
        if self.enabled(record.metadata()) {
            let message = record.args().to_string();
            if !startup_probe(record.target(), &message) {
                self::record(record.level(), record.target(), &message);
            }
        }
    }

    // Each line is one unbuffered write, so there is nothing to flush.
    fn flush(&self) {}
}
