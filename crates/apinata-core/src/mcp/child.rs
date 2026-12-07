//! A stdio MCP server's child process: the transport that reads its stdout line by line.

use std::sync::Arc;

use rmcp::RoleClient;
use rmcp::service::{RxJsonRpcMessage, TxJsonRpcMessage};
use tokio::io::{AsyncBufReadExt as _, AsyncRead, AsyncWrite, BufReader};
use tokio::sync::Mutex;

use crate::mcp::event::{McpDirection, McpEventKind, McpLog};

/// The longest stdout line kept; a longer one is dropped with a log row.
#[allow(dead_code)]
pub(crate) const MAX_LINE: usize = 16 << 20;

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

#[cfg_attr(not(test), allow(dead_code))]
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
