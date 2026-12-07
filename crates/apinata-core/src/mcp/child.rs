//! A stdio MCP server's child process: its environment, the spawn into its own process group,
//! the guard that kills that group, and the transport that reads its stdout line by line.

use std::ffi::OsString;
use std::process::Stdio;
use std::sync::Arc;

use process_wrap::tokio::{ChildWrapper, CommandWrap, KillOnDrop};
use rmcp::RoleClient;
use rmcp::service::{RxJsonRpcMessage, TxJsonRpcMessage};
use tokio::io::{AsyncBufReadExt as _, AsyncRead, AsyncWrite, BufReader};
use tokio::process::{ChildStdin, ChildStdout};
use tokio::sync::Mutex;
use tokio::task::JoinHandle;

use crate::mcp::event::{McpDirection, McpEventKind, McpLog};
use crate::mcp::launch::McpLaunch;
use crate::mcp::types::McpError;

/// The longest stdout line kept; a longer one is dropped with a log row.
pub(crate) const MAX_LINE: usize = 16 << 20;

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

/// Owns a running child; dropping it kills the child's whole process group (job object on
/// Windows) and stops the tasks pumping its output.
pub(crate) struct ChildGuard {
    child: Arc<std::sync::Mutex<Option<Box<dyn ChildWrapper>>>>,
    pumps: Vec<JoinHandle<()>>,
}

impl Drop for ChildGuard {
    fn drop(&mut self) {
        // A poisoned lock still holds the child, and the kill matters more than the panic.
        let mut child = self
            .child
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some(child) = child.as_mut() {
            let _ = child.start_kill();
        }
        for pump in &self.pumps {
            pump.abort();
        }
    }
}

/// Spawns `launch` with only the allowlisted env, in a process group of its own, and returns
/// the transport over its stdin and stdout with the guard that kills it.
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
            .stderr(Stdio::null());
    });
    #[cfg(unix)]
    command.wrap(process_wrap::tokio::ProcessGroup::leader());
    #[cfg(windows)]
    command.wrap(process_wrap::tokio::JobObject);
    command.wrap(KillOnDrop);
    let spawn_error = |message: String| McpError::Spawn {
        program: program.to_owned(),
        message,
        hint: None,
    };
    let mut child = command.spawn().map_err(|e| spawn_error(e.to_string()))?;
    // Both pipes were asked for, so they are there; the guard still kills the child if not.
    let (stdin, stdout) = (child.stdin().take(), child.stdout().take());
    let guard = ChildGuard {
        child: Arc::new(std::sync::Mutex::new(Some(child))),
        pumps: Vec::new(),
    };
    let (Some(stdin), Some(stdout)) = (stdin, stdout) else {
        return Err(spawn_error("its stdin or stdout was not piped".to_owned()));
    };
    let transport = ChildTransport::with_max_line(stdout, stdin, log, MAX_LINE);
    Ok((transport, guard))
}

const UTF8_BOM: &[u8] = b"\xEF\xBB\xBF";

/// An rmcp client transport over a child's stdin and stdout that, unlike rmcp's own, turns
/// every stdout line that is not a JSON-RPC message into a `Stdout` log row.
pub(crate) struct ChildTransport<R, W> {
    read: BufReader<R>,
    /// The partial line and the discard flag live here so a cancelled `receive` resumes it.
    line: Vec<u8>,
    discarding: bool,
    max_line: usize,
    write: Arc<Mutex<Option<W>>>,
    log: Arc<McpLog>,
}

/// What one bounded line read produced.
enum LineRead {
    Line,
    Oversized,
    Eof,
}

impl<R: AsyncRead + Unpin + Send, W: AsyncWrite + Unpin + Send + 'static> ChildTransport<R, W> {
    /// A transport reading `read` and writing `write`, keeping lines up to `max` bytes.
    pub(crate) fn with_max_line(read: R, write: W, log: Arc<McpLog>, max: usize) -> Self {
        ChildTransport {
            read: BufReader::new(read),
            line: Vec::new(),
            discarding: false,
            max_line: max,
            write: Arc::new(Mutex::new(Some(write))),
            log,
        }
    }

    /// Reads one newline-terminated line into `self.line` without letting it grow past the
    /// cap. Each copy and its `consume` happen with no await between, so cancelling is safe.
    async fn read_line(&mut self) -> std::io::Result<LineRead> {
        loop {
            let available = self.read.fill_buf().await?;
            if available.is_empty() {
                return Ok(LineRead::Eof);
            }
            let newline = available.iter().position(|b| *b == b'\n');
            let take = newline.map_or(available.len(), |at| at + 1);
            let outcome = if self.discarding {
                self.discarding = newline.is_none();
                None
            } else if self.line.len().saturating_add(take) > self.max_line {
                self.line.clear();
                self.discarding = newline.is_none();
                Some(LineRead::Oversized)
            } else {
                self.line.extend_from_slice(&available[..take]);
                newline.map(|_| LineRead::Line)
            };
            self.read.consume(take);
            if let Some(outcome) = outcome {
                return Ok(outcome);
            }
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
            match self.read_line().await {
                Ok(LineRead::Line) => {}
                Ok(LineRead::Oversized) => {
                    let note = format!("a stdout line over {} bytes was dropped", self.max_line);
                    self.log
                        .record(McpDirection::Incoming, McpEventKind::Stdout, note, 0);
                    continue;
                }
                // A final line with no newline is incomplete and dropped, as rmcp does.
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
            }
            // Parse, then clear the buffer keeping its capacity; what does not parse as a
            // message is server output worth showing, so it becomes a row.
            let size = self.line.len() as u64;
            let line = self.line.strip_suffix(b"\n").unwrap_or(&self.line);
            let line = line.strip_suffix(b"\r").unwrap_or(line);
            let line = line.strip_prefix(UTF8_BOM).unwrap_or(line);
            let parsed = if line.is_empty() {
                None
            } else {
                Some(
                    serde_json::from_slice::<RxJsonRpcMessage<RoleClient>>(line)
                        .map_err(|_| String::from_utf8_lossy(line).into_owned()),
                )
            };
            self.line.clear();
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
