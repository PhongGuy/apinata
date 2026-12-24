//! A stdio MCP server's child process: its environment, the spawn into its own process group,
//! the guard that kills that group and bounds its teardown, the transport that reads its
//! stdout line by line, and the pump that turns its stderr into capped log rows.

use std::collections::VecDeque;
use std::ffi::OsString;
use std::process::{ExitStatus, Stdio};
use std::sync::{Arc, PoisonError};
use std::time::Duration;

use process_wrap::tokio::{ChildWrapper, CommandWrap, KillOnDrop};
use rmcp::RoleClient;
use rmcp::service::{RxJsonRpcMessage, TxJsonRpcMessage};
use tokio::io::{AsyncBufReadExt as _, AsyncRead, AsyncWrite, BufReader};
use tokio::process::{ChildStdin, ChildStdout};
use tokio::sync::Mutex;
use tokio::task::JoinHandle;
use tokio::time::Instant;

use crate::mcp::event::{McpDirection, McpEventKind, McpLog};
use crate::mcp::launch::McpLaunch;
use crate::mcp::types::McpError;
use crate::session_log::cap_bytes_of;

/// The longest stdout line kept; a longer one is dropped with a log row.
pub(crate) const MAX_LINE: usize = 16 << 20;

/// The longest stderr line kept as a row; the rest of a longer line is cut.
pub(crate) const STDERR_LINE: usize = 4 << 10;
/// How many stderr lines one session records before it only drains the pipe.
pub(crate) const STDERR_LINES: usize = 1000;
/// How many stderr bytes one session records before it only drains the pipe.
pub(crate) const STDERR_BYTES: usize = 256 << 10;
/// How many of the last stderr lines an early-exit error quotes.
pub(crate) const STDERR_TAIL: usize = 20;
/// How long a child gets to exit on its own, and then to die after the kill.
pub(crate) const GRACE: Duration = Duration::from_secs(2);
/// What to do when `npx` cannot be found on Windows, where it is a `.cmd` script.
pub(crate) const NPX_HINT: &str =
    "on Windows, set the command to `cmd` and put `/c` and `npx` first in the args";

/// The hint for a failed spawn: `NPX_HINT` when `windows`, the error is NotFound and the
/// program's file name (split on `/` and `\`) is `npx` in any case.
pub(crate) fn spawn_hint(
    program: &str,
    kind: std::io::ErrorKind,
    windows: bool,
) -> Option<&'static str> {
    let name = program.rsplit(['/', '\\']).next().unwrap_or(program);
    (windows && kind == std::io::ErrorKind::NotFound && name.eq_ignore_ascii_case("npx"))
        .then_some(NPX_HINT)
}

/// Parent variables a child inherits everywhere: enough to find programs and a home.
pub(crate) const BASE_ENV: [&str; 10] = [
    "HOME", "PATH", "USER", "LOGNAME", "SHELL", "TERM", "LANG", "TMPDIR", "TMP", "TEMP",
];

/// Parent variables a Windows child also inherits, without which many programs cannot start.
pub(crate) const WINDOWS_ENV: [&str; 7] = [
    "SystemRoot",
    "windir",
    "ComSpec",
    "USERPROFILE",
    "APPDATA",
    "LOCALAPPDATA",
    "PATHEXT",
];

/// The allowlisted names in list order with the parent's values (Windows names only when
/// `windows`), an item row of the same name replacing that value in place, then the other
/// item rows in order.
pub(crate) fn child_env(
    launch: &McpLaunch,
    windows: bool,
    parent: impl Fn(&str) -> Option<OsString>,
) -> Vec<(OsString, OsString)> {
    let extra: &[&str] = if windows { &WINDOWS_ENV } else { &[] };
    let mut env: Vec<(OsString, OsString)> = BASE_ENV
        .iter()
        .chain(extra)
        .filter_map(|name| parent(name).map(|value| (OsString::from(name), value)))
        .collect();
    for row in launch.env() {
        let value = OsString::from(&row.value);
        // Windows env names ignore case, so a row spelled `Path` replaces the parent's `PATH`.
        let same = |name: &OsString| match windows {
            true => name.to_string_lossy().eq_ignore_ascii_case(&row.name),
            false => *name == *row.name,
        };
        match env.iter_mut().find(|(name, _)| same(name)) {
            Some(seen) => seen.1 = value,
            None => env.push((OsString::from(&row.name), value)),
        }
    }
    env
}

/// The last stderr lines, already masked, kept for an early-exit error.
type StderrTail = Arc<std::sync::Mutex<VecDeque<String>>>;

/// Owns a running child; dropping it kills the child's whole process group (job object on
/// Windows) and stops the task pumping its stderr.
pub(crate) struct ChildGuard {
    child: Box<dyn ChildWrapper>,
    stderr: Option<JoinHandle<()>>,
    tail: StderrTail,
    /// The leader's status once reaped. Past that its process group id is free for reuse, so
    /// where the exit can be seen before the reap, nothing is signalled after it.
    reaped: Option<ExitStatus>,
    /// Every group signal and the reap, in order, so tests can see what followed the reap.
    #[cfg(test)]
    events: Arc<std::sync::Mutex<Vec<GuardEvent>>>,
}

/// What the guard did to its child, recorded only in tests.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum GuardEvent {
    Signal,
    Reap,
}

impl ChildGuard {
    /// The child's exit status if it has ended or ends within `within`, polled every 20 ms.
    pub(crate) async fn exit_status(&mut self, within: Duration) -> Option<ExitStatus> {
        let deadline = Instant::now() + within;
        loop {
            match self.poll_exit() {
                Ok(Some(status)) => return Some(status),
                Ok(None) if Instant::now() < deadline => {
                    tokio::time::sleep(Duration::from_millis(20)).await;
                }
                Ok(None) | Err(_) => return None,
            }
        }
    }

    /// The last stderr lines, after giving the pump up to 1 s to read to the pipe's end.
    pub(crate) async fn stderr_tail(&mut self) -> Vec<String> {
        if let Some(mut pump) = self.stderr.take()
            && tokio::time::timeout(Duration::from_secs(1), &mut pump)
                .await
                .is_err()
        {
            pump.abort();
        }
        let tail = self.tail.lock().unwrap_or_else(PoisonError::into_inner);
        tail.iter().cloned().collect()
    }

    /// Gives the child `GRACE` to exit on its own, then kills its group whatever happened, so
    /// helpers it left behind die too, and waits up to `GRACE` more for it to go.
    pub(crate) async fn shutdown(mut self) {
        let _ = self.exit_status(GRACE).await;
        self.kill_group();
        let _ = self.exit_status(GRACE).await;
    }

    /// The leader's exit status, reaping it if it has ended. On Linux the exit is seen first
    /// without a reap, so the group is killed while the zombie leader still pins its id; the
    /// reap goes through the inner child, so its kill-on-drop knows the child is gone. Windows
    /// asks the inner child too: the job itself reports an exit only once every helper is gone.
    fn poll_exit(&mut self) -> std::io::Result<Option<ExitStatus>> {
        if let Some(status) = self.reaped {
            return Ok(Some(status));
        }
        #[cfg(any(target_os = "linux", target_os = "android"))]
        let status = match self.child.id() {
            Some(pid) if !leader_exited(pid)? => return Ok(None),
            Some(_) => {
                self.kill_group();
                self.child.inner_mut().try_wait()?
            }
            None => self.child.try_wait()?,
        };
        #[cfg(windows)]
        let status = self.child.inner_mut().try_wait()?;
        #[cfg(not(any(target_os = "linux", target_os = "android", windows)))]
        let status = self.child.try_wait()?;
        if let Some(status) = status {
            self.reaped = Some(status);
            self.note(GuardEvent::Reap);
        }
        Ok(status)
    }

    /// Kills the child's whole process group (its job object on Windows), except on Linux once
    /// the leader is reaped, when the group id may already name someone else's group.
    fn kill_group(&mut self) {
        #[cfg(any(target_os = "linux", target_os = "android"))]
        if self.reaped.is_some() {
            return;
        }
        self.note(GuardEvent::Signal);
        let _ = self.child.start_kill();
    }

    #[cfg(test)]
    fn note(&self, event: GuardEvent) {
        let mut events = self.events.lock().unwrap_or_else(PoisonError::into_inner);
        events.push(event);
    }

    #[cfg(not(test))]
    fn note(&self, _event: GuardEvent) {}
}

impl Drop for ChildGuard {
    fn drop(&mut self) {
        self.kill_group();
        if let Some(pump) = &self.stderr {
            pump.abort();
        }
    }
}

/// Whether the child `pid` has exited, looked at without reaping it.
#[cfg(any(target_os = "linux", target_os = "android"))]
fn leader_exited(pid: u32) -> std::io::Result<bool> {
    use nix::sys::wait::{Id, WaitPidFlag, WaitStatus, waitid};
    let pid = nix::unistd::Pid::from_raw(i32::try_from(pid).map_err(std::io::Error::other)?);
    let flags = WaitPidFlag::WEXITED | WaitPidFlag::WNOHANG | WaitPidFlag::WNOWAIT;
    match waitid(Id::Pid(pid), flags) {
        Ok(WaitStatus::StillAlive) => Ok(false),
        Ok(_) => Ok(true),
        Err(errno) => Err(errno.into()),
    }
}

/// Spawns `launch` with only the allowlisted env, in a process group of its own, and returns
/// the transport over its stdin and stdout with the guard that kills it. Its stderr is pumped
/// into capped `Stderr` rows.
pub(crate) fn spawn(
    launch: &McpLaunch,
    log: Arc<McpLog>,
) -> Result<(ChildTransport<ChildStdout, ChildStdin>, ChildGuard), McpError> {
    let program = launch.program();
    let mut command = CommandWrap::with_new(program, |c| {
        c.args(launch.args())
            .current_dir(launch.cwd())
            .env_clear()
            .envs(child_env(launch, cfg!(windows), |n| std::env::var_os(n)))
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
    });
    #[cfg(unix)]
    command.wrap(process_wrap::tokio::ProcessGroup::leader());
    #[cfg(windows)]
    command.wrap(process_wrap::tokio::JobObject);
    command.wrap(KillOnDrop);
    let mut child = command.spawn().map_err(|e| McpError::Spawn {
        program: program.to_owned(),
        message: e.to_string(),
        hint: spawn_hint(program, e.kind(), cfg!(windows)).map(str::to_owned),
    })?;
    let (stdin, stdout, stderr) = (
        child.stdin().take(),
        child.stdout().take(),
        child.stderr().take(),
    );
    let tail = StderrTail::default();
    let pump = stderr.map(|e| tokio::spawn(pump_stderr(e, Arc::clone(&log), Arc::clone(&tail))));
    let guard = ChildGuard {
        child,
        stderr: pump,
        tail,
        reaped: None,
        #[cfg(test)]
        events: Arc::default(),
    };
    // All three pipes were asked for, so they are there; the guard still kills the child if not.
    let (Some(stdin), Some(stdout)) = (stdin, stdout) else {
        return Err(McpError::Spawn {
            program: program.to_owned(),
            message: "its stdin or stdout was not piped".to_owned(),
            hint: None,
        });
    };
    let transport = ChildTransport::with_max_line(stdout, stdin, log, MAX_LINE);
    Ok((transport, guard))
}

/// Records each stderr line, masked and then cut to `STDERR_LINE`, as a `Stderr` row and
/// keeps the last `STDERR_TAIL`. Past `STDERR_LINES` or `STDERR_BYTES` it records one `Error`
/// row and then only drains the pipe, so the child never blocks on a full one.
async fn pump_stderr<R: AsyncRead + Unpin + Send>(read: R, log: Arc<McpLog>, tail: StderrTail) {
    // Read enough past the cut for a secret that starts before it to be masked whole; a
    // longer one is still trimmed by the cut, which masks before it cuts.
    let mask = log.mask();
    let reach = mask.longest_form().max(mask.longest_listing());
    let mut reader = LineReader::new(read, STDERR_LINE + reach.saturating_mul(4) + 4);
    let (mut lines, mut bytes, mut full) = (0usize, 0usize, false);
    loop {
        let total = match reader.read_line().await {
            Ok(LineRead::Eof) | Err(_) => return,
            Ok(LineRead::Line | LineRead::Tail) => None,
            Ok(LineRead::Oversized { total }) => Some(total),
        };
        let line = trim_line(&reader.line);
        let total = total.unwrap_or(line.len());
        let (text, _) = cap_bytes_of(&log.mask(), line, STDERR_LINE, total as u64);
        reader.line.clear();
        if text.is_empty() {
            continue;
        }
        {
            let mut tail = tail.lock().unwrap_or_else(PoisonError::into_inner);
            if tail.len() == STDERR_TAIL {
                tail.pop_front();
            }
            tail.push_back(text.clone());
        }
        if full {
            continue;
        }
        lines += 1;
        bytes += text.len();
        if lines > STDERR_LINES || bytes > STDERR_BYTES {
            full = true;
            let note = format!(
                "stderr passed {STDERR_LINES} lines or {} KiB; later lines are dropped",
                STDERR_BYTES >> 10
            );
            log.record(McpDirection::Info, McpEventKind::Error, note, 0);
            continue;
        }
        log.record(
            McpDirection::Incoming,
            McpEventKind::Stderr,
            text,
            total as u64,
        );
    }
}

const UTF8_BOM: &[u8] = b"\xEF\xBB\xBF";

/// `line` without its line ending and a leading byte order mark.
fn trim_line(line: &[u8]) -> &[u8] {
    let line = line.strip_suffix(b"\n").unwrap_or(line);
    let line = line.strip_suffix(b"\r").unwrap_or(line);
    line.strip_prefix(UTF8_BOM).unwrap_or(line)
}

/// A newline-delimited reader whose line never grows past a cap. The partial line and the
/// length of one being skipped live here so a cancelled read resumes; the caller clears
/// `line` after each outcome.
struct LineReader<R> {
    read: BufReader<R>,
    line: Vec<u8>,
    /// The full length so far of a line past the cap, whose rest is being skipped.
    over: Option<usize>,
    max: usize,
}

/// What one bounded line read produced.
enum LineRead {
    /// `line` holds a whole line with its newline.
    Line,
    /// The line passed the cap: `line` holds its first `max` bytes, the rest was skipped, and
    /// `total` is its length without the newline.
    Oversized {
        total: usize,
    },
    /// The stream ended after a last line with no newline, which `line` holds.
    Tail,
    Eof,
}

impl<R: AsyncRead + Unpin> LineReader<R> {
    fn new(read: R, max: usize) -> Self {
        LineReader {
            read: BufReader::new(read),
            line: Vec::new(),
            over: None,
            max,
        }
    }

    /// Reads one line into `self.line`. Each copy and its `consume` happen with no await
    /// between, so cancelling is safe.
    async fn read_line(&mut self) -> std::io::Result<LineRead> {
        loop {
            let available = self.read.fill_buf().await?;
            if available.is_empty() {
                return Ok(match self.over.take() {
                    Some(total) => LineRead::Oversized { total },
                    None if self.line.is_empty() => LineRead::Eof,
                    None => LineRead::Tail,
                });
            }
            let newline = available.iter().position(|b| *b == b'\n');
            let content = newline.unwrap_or(available.len());
            let take = newline.map_or(available.len(), |at| at + 1);
            if let Some(total) = self.over.as_mut() {
                *total += content;
            } else if self.line.len().saturating_add(take) > self.max {
                let before = self.line.len();
                let room = self.max.saturating_sub(before);
                self.line.extend_from_slice(&available[..room]);
                self.over = Some(before + content);
            } else {
                self.line.extend_from_slice(&available[..take]);
            }
            self.read.consume(take);
            if newline.is_some() {
                return Ok(match self.over.take() {
                    Some(total) => LineRead::Oversized { total },
                    None => LineRead::Line,
                });
            }
        }
    }
}

/// An rmcp client transport over a child's stdin and stdout that, unlike rmcp's own, turns
/// every stdout line that is not a JSON-RPC message into a `Stdout` log row.
pub(crate) struct ChildTransport<R, W> {
    read: LineReader<R>,
    write: Arc<Mutex<Option<W>>>,
    log: Arc<McpLog>,
}

impl<R: AsyncRead + Unpin + Send, W: AsyncWrite + Unpin + Send + 'static> ChildTransport<R, W> {
    /// A transport reading `read` and writing `write`, keeping lines up to `max` bytes.
    pub(crate) fn with_max_line(read: R, write: W, log: Arc<McpLog>, max: usize) -> Self {
        ChildTransport {
            read: LineReader::new(read, max),
            write: Arc::new(Mutex::new(Some(write))),
            log,
        }
    }
}

impl<R, W> rmcp::transport::Transport<RoleClient> for ChildTransport<R, W>
where
    R: AsyncRead + Unpin + Send + 'static,
    W: AsyncWrite + Unpin + Send + 'static,
{
    type Error = std::io::Error;

    fn send(
        &mut self,
        item: TxJsonRpcMessage<RoleClient>,
    ) -> impl Future<Output = Result<(), Self::Error>> + Send + 'static {
        let write = Arc::clone(&self.write);
        async move {
            let mut bytes = serde_json::to_vec(&item)?;
            bytes.push(b'\n');
            let mut write = write.lock().await;
            let Some(write) = write.as_mut() else {
                return Err(std::io::Error::new(
                    std::io::ErrorKind::NotConnected,
                    "the transport is closed",
                ));
            };
            tokio::io::AsyncWriteExt::write_all(write, &bytes).await?;
            tokio::io::AsyncWriteExt::flush(write).await
        }
    }

    async fn receive(&mut self) -> Option<RxJsonRpcMessage<RoleClient>> {
        loop {
            let tail = match self.read.read_line().await {
                Ok(LineRead::Line) => false,
                Ok(LineRead::Tail) => true,
                Ok(LineRead::Oversized { .. }) => {
                    self.read.line.clear();
                    let note = format!("a stdout line over {} bytes was dropped", self.read.max);
                    self.log
                        .record(McpDirection::Incoming, McpEventKind::Stdout, note, 0);
                    continue;
                }
                Ok(LineRead::Eof) => return None,
                Err(e) => {
                    self.log.record(
                        McpDirection::Info,
                        McpEventKind::Error,
                        format!("reading the server's stdout failed: {e}"),
                        0,
                    );
                    return None;
                }
            };
            // Parse, then clear the buffer keeping its capacity; what does not parse as a
            // message is server output worth showing, so it becomes a row. A last line with
            // no newline is incomplete, so it is only shown.
            let size = self.read.line.len() as u64;
            let line = trim_line(&self.read.line);
            let parsed = match (line.is_empty(), tail) {
                (true, _) => None,
                (false, true) => Some(Err(String::from_utf8_lossy(line).into_owned())),
                (false, false) => Some(
                    serde_json::from_slice::<RxJsonRpcMessage<RoleClient>>(line)
                        .map_err(|_| String::from_utf8_lossy(line).into_owned()),
                ),
            };
            self.read.line.clear();
            match parsed {
                None => {}
                Some(Ok(message)) => return Some(message),
                Some(Err(text)) => {
                    self.log
                        .record(McpDirection::Incoming, McpEventKind::Stdout, text, size);
                }
            }
        }
    }

    async fn close(&mut self) -> Result<(), Self::Error> {
        // Dropping the writer closes the child's stdin, which tells it to exit.
        drop(self.write.lock().await.take());
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::mcp::event::{McpEventKind, McpLog};
    use rmcp::transport::Transport as _;
    use std::sync::Arc;
    use tokio::io::AsyncWriteExt as _;

    #[tokio::test]
    async fn an_over_long_stdout_line_is_dropped_with_a_row_and_reading_goes_on() {
        let log = Arc::new(McpLog::new(100, 1 << 20));
        let (mut server_end, client_out) = tokio::io::duplex(1 << 16);
        let (client_in, _sink) = tokio::io::duplex(1 << 16);
        let mut transport =
            ChildTransport::with_max_line(client_out, client_in, Arc::clone(&log), 64);
        let line = format!(
            "{}\n{}\n",
            "x".repeat(200),
            r#"{"jsonrpc":"2.0","id":1,"result":{}}"#
        );
        server_end.write_all(line.as_bytes()).await.unwrap();
        drop(server_end);
        assert!(
            transport.receive().await.is_some(),
            "the JSON line after the long one arrives"
        );
        assert!(transport.receive().await.is_none());
        let rows = log.since(0).events;
        assert!(
            rows.iter()
                .any(|e| e.kind == McpEventKind::Stdout && e.data.contains("64")),
            "{rows:?}"
        );
    }

    #[tokio::test]
    async fn a_line_longer_than_the_read_buffer_is_dropped_once_across_chunks() {
        let log = Arc::new(McpLog::new(100, 1 << 20));
        let (mut server_end, client_out) = tokio::io::duplex(1 << 16);
        let (client_in, _sink) = tokio::io::duplex(1 << 16);
        let mut transport =
            ChildTransport::with_max_line(client_out, client_in, Arc::clone(&log), 100);
        let text = format!(
            "{}\nafter the long line\n{}\n",
            "y".repeat(20_000),
            r#"{"jsonrpc":"2.0","id":1,"result":{}}"#
        );
        server_end.write_all(text.as_bytes()).await.unwrap();
        drop(server_end);
        assert!(transport.receive().await.is_some());
        assert!(transport.receive().await.is_none());
        let rows: Vec<String> = log
            .since(0)
            .events
            .into_iter()
            .filter(|e| e.kind == McpEventKind::Stdout)
            .map(|e| e.data)
            .collect();
        assert_eq!(
            rows,
            [
                "a stdout line over 100 bytes was dropped",
                "after the long line"
            ]
        );
    }

    #[tokio::test]
    async fn a_final_line_without_a_newline_becomes_a_stdout_row() {
        let log = Arc::new(McpLog::new(100, 1 << 20));
        let (mut server_end, client_out) = tokio::io::duplex(1 << 16);
        let (client_in, _sink) = tokio::io::duplex(1 << 16);
        let mut transport =
            ChildTransport::with_max_line(client_out, client_in, Arc::clone(&log), 64);
        server_end
            .write_all(b"first\nlast words, no newline")
            .await
            .unwrap();
        drop(server_end);
        assert!(transport.receive().await.is_none());
        let rows: Vec<String> = log
            .since(0)
            .events
            .into_iter()
            .filter(|e| e.kind == McpEventKind::Stdout)
            .map(|e| e.data)
            .collect();
        assert_eq!(rows, ["first", "last words, no newline"]);
    }

    #[tokio::test]
    async fn a_secret_on_the_stderr_cut_is_masked_before_the_line_is_cut() {
        let log = Arc::new(McpLog::new(100, 1 << 20));
        let secret = "s3cr3t-on-the-cut-value";
        log.learn(&[secret.to_owned()]);
        let tail = StderrTail::default();
        let line = format!("{}{secret} and more\n", "a".repeat(STDERR_LINE - 6));
        pump_stderr(line.as_bytes(), Arc::clone(&log), Arc::clone(&tail)).await;
        let rows: Vec<String> = log
            .since(0)
            .events
            .into_iter()
            .filter(|e| e.kind == McpEventKind::Stderr)
            .map(|e| e.data)
            .collect();
        assert_eq!(rows.len(), 1, "{rows:?}");
        let kept: Vec<String> = tail.lock().unwrap().iter().cloned().collect();
        assert_eq!(kept.len(), 1);
        for text in rows.iter().chain(&kept) {
            assert!(!text.contains("s3cr3t"), "{}", &text[text.len() - 80..]);
        }
    }

    #[test]
    fn only_a_missing_npx_on_windows_gets_the_cmd_hint() {
        use std::io::ErrorKind::{NotFound, PermissionDenied};
        assert_eq!(spawn_hint("npx", NotFound, true), Some(NPX_HINT));
        assert_eq!(spawn_hint("C:\\tools\\NPX", NotFound, true), Some(NPX_HINT));
        assert_eq!(spawn_hint("npx", NotFound, false), None);
        assert_eq!(spawn_hint("npx", PermissionDenied, true), None);
        assert_eq!(spawn_hint("node", NotFound, true), None);
    }

    #[tokio::test]
    async fn lines_that_are_not_json_rpc_become_stdout_rows_and_sends_are_lines() {
        let log = Arc::new(McpLog::new(100, 1 << 20));
        let (mut server_end, client_out) = tokio::io::duplex(1 << 16);
        let (client_in, mut server_in) = tokio::io::duplex(1 << 16);
        let mut transport =
            ChildTransport::with_max_line(client_out, client_in, Arc::clone(&log), 1 << 20);
        let text = "hello, not json\r\n\n[1, 2]\n{\"jsonrpc\":\"2.0\",\"id\":7,\"result\":{}}\n";
        server_end.write_all(text.as_bytes()).await.unwrap();
        drop(server_end);
        assert!(transport.receive().await.is_some());
        assert!(transport.receive().await.is_none());
        let rows: Vec<String> = log
            .since(0)
            .events
            .into_iter()
            .filter(|e| e.kind == McpEventKind::Stdout)
            .map(|e| e.data)
            .collect();
        assert_eq!(rows, ["hello, not json", "[1, 2]"]);

        let ping: rmcp::service::TxJsonRpcMessage<rmcp::RoleClient> = serde_json::from_value(
            serde_json::json!({"jsonrpc": "2.0", "id": 1, "method": "ping"}),
        )
        .unwrap();
        transport.send(ping).await.unwrap();
        transport.close().await.unwrap();
        let mut wrote = String::new();
        tokio::io::AsyncReadExt::read_to_string(&mut server_in, &mut wrote)
            .await
            .unwrap();
        assert!(
            wrote.ends_with('\n') && wrote.lines().count() == 1,
            "{wrote:?}"
        );
        assert!(wrote.contains("\"ping\""), "{wrote:?}");
    }
}

#[cfg(test)]
#[cfg(any(target_os = "linux", target_os = "android"))]
mod reap_tests {
    use super::*;
    use crate::mcp::event::McpLog;
    use std::path::Path;

    /// Runs `script` under sh in `cwd`; the transport keeps the child's stdin open.
    fn sh(script: &str, cwd: &Path) -> (ChildGuard, ChildTransport<ChildStdout, ChildStdin>) {
        let args = vec!["-c".to_owned(), script.to_owned()];
        let launch = McpLaunch::new("/bin/sh".to_owned(), args, cwd.to_path_buf(), Vec::new());
        let (transport, guard) = spawn(&launch, Arc::new(McpLog::new(10, 1 << 16))).unwrap();
        (guard, transport)
    }

    /// Whether `pid` still runs: present in /proc and not a zombie.
    fn running(pid: u32) -> bool {
        std::fs::read_to_string(format!("/proc/{pid}/stat"))
            .ok()
            .and_then(|stat| {
                stat.rsplit(')')
                    .next()
                    .map(|rest| !rest.trim_start().starts_with('Z'))
            })
            .unwrap_or(false)
    }

    #[tokio::test]
    async fn a_helper_left_behind_dies_when_the_leader_exits() {
        let dir = tempfile::TempDir::new().unwrap();
        let (mut guard, _stdin) = sh("sleep 30 & echo $! > helper.pid; exit 0", dir.path());
        assert!(
            guard.exit_status(Duration::from_secs(5)).await.is_some(),
            "the leader exited"
        );
        let pid: u32 = std::fs::read_to_string(dir.path().join("helper.pid"))
            .unwrap()
            .trim()
            .parse()
            .unwrap();
        let deadline = std::time::Instant::now() + Duration::from_secs(5);
        while running(pid) && std::time::Instant::now() < deadline {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        let survived = running(pid);
        if survived {
            // The helper is ours to clean up; it still runs, so its pid is still its own.
            let _ = std::process::Command::new("kill")
                .arg(pid.to_string())
                .status();
        }
        assert!(!survived, "the helper outlived its leader");
    }

    #[tokio::test]
    async fn nothing_is_signalled_after_the_leader_is_reaped() {
        let dir = tempfile::TempDir::new().unwrap();
        let (mut guard, _stdin) = sh("exit 0", dir.path());
        assert!(
            guard.exit_status(Duration::from_secs(5)).await.is_some(),
            "the leader exited"
        );
        let events = Arc::clone(&guard.events);
        drop(guard);
        let events = events.lock().unwrap().clone();
        let reap = events.iter().position(|e| *e == GuardEvent::Reap);
        let Some(reap) = reap else {
            panic!("the leader was never reaped: {events:?}");
        };
        assert!(
            !events[reap..].contains(&GuardEvent::Signal),
            "a group signal followed the reap: {events:?}"
        );
    }
}

#[cfg(all(test, windows))]
mod windows_exit_tests {
    use super::*;
    use crate::mcp::event::McpLog;

    #[tokio::test]
    async fn the_leaders_exit_is_seen_while_a_helper_still_runs() {
        let dir = tempfile::TempDir::new().unwrap();
        let script = "start /b ping -n 30 127.0.0.1 >nul & exit 3";
        let args = vec!["/c".to_owned(), script.to_owned()];
        let launch = McpLaunch::new("cmd".to_owned(), args, dir.path().to_path_buf(), Vec::new());
        let (_transport, mut guard) = spawn(&launch, Arc::new(McpLog::new(10, 1 << 16))).unwrap();
        let status = guard.exit_status(Duration::from_secs(5)).await;
        assert_eq!(status.and_then(|s| s.code()), Some(3));
        guard.shutdown().await;
    }
}

#[cfg(test)]
mod env_tests {
    use super::*;
    use crate::mcp::launch::{McpEnvVar, McpLaunch};
    use std::path::PathBuf;

    fn parent(name: &str) -> Option<OsString> {
        match name {
            "PATH" => Some("/bin".into()),
            "HOME" => Some("/home/a".into()),
            "SystemRoot" => Some("C:\\Windows".into()),
            "SECRET_PARENT" => Some("x".into()),
            _ => None,
        }
    }

    fn pairs(env: Vec<(OsString, OsString)>) -> Vec<(String, String)> {
        env.into_iter()
            .map(|(k, v)| {
                (
                    k.to_string_lossy().into_owned(),
                    v.to_string_lossy().into_owned(),
                )
            })
            .collect()
    }

    fn launch() -> McpLaunch {
        let env = vec![
            McpEnvVar::new("HOME", "/override"),
            McpEnvVar::new("EXTRA", "1"),
        ];
        McpLaunch::new("p".to_owned(), Vec::new(), PathBuf::from("/"), env)
    }

    #[test]
    fn the_child_env_is_the_allowlist_then_the_item_rows() {
        let want = |list: &[(&str, &str)]| -> Vec<(String, String)> {
            list.iter()
                .map(|(k, v)| ((*k).to_owned(), (*v).to_owned()))
                .collect()
        };
        assert_eq!(
            pairs(child_env(&launch(), false, parent)),
            want(&[("HOME", "/override"), ("PATH", "/bin"), ("EXTRA", "1")])
        );
        assert_eq!(
            pairs(child_env(&launch(), true, parent)),
            want(&[
                ("HOME", "/override"),
                ("PATH", "/bin"),
                ("SystemRoot", "C:\\Windows"),
                ("EXTRA", "1")
            ])
        );
    }
}
