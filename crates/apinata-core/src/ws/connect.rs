//! Connecting a WebSocket item: the handshake, then a live session seeded with its opening.

use std::time::SystemTime;

use tokio_tungstenite::WebSocketStream;
use tokio_tungstenite::tungstenite::protocol::Role;

use crate::execute::{ExecError, Executor};
use crate::response::Response;
use crate::ws::event::{WsDirection, WsEventKind};
use crate::ws::session::{Shared, WsOptions, WsSession, spawn, ws_config};
use crate::ws::target::WsTarget;

impl Executor {
    /// Opens `target`: the handshake through `upgrade_ws`, then a session whose ring starts with
    /// `Connecting` (data: the shown URL, stamped before the handshake) and `Opened` (data:
    /// "{status} {status text}", the reply's headers, the chosen subprotocol), both masked.
    ///
    /// Fails with the handshake's [`ExecError`] when the connection could not be opened.
    pub async fn connect_ws(
        &self,
        target: &WsTarget,
        options: WsOptions,
    ) -> Result<WsSession, ExecError> {
        let at = SystemTime::now();
        let (response, opened) = self.upgrade_ws(target.request()).await?;
        let ws = WebSocketStream::from_raw_socket(opened.io, Role::Client, Some(ws_config())).await;

        // Every value the handshake hid is learned before the first event, so none is ever shown.
        let shared = Shared::new(&options);
        let mut hidden = target.hidden_values();
        hidden.extend_from_slice(response.derived_credentials());
        shared.learn(&hidden);

        record_opening(&shared, at, target.url(), &response, opened.protocol);
        Ok(spawn(
            ws,
            shared,
            target.file().clone(),
            target.keep_alive(),
            &options,
        ))
    }
}

/// Records a handshake's opening: `Connecting` (data: the shown `url`, stamped `at`, before the
/// handshake) and `Opened` (data: "{status} {status text}", the reply's headers, `protocol`).
pub(crate) fn record_opening(
    shared: &Shared,
    at: SystemTime,
    url: &str,
    response: &Response,
    protocol: Option<String>,
) {
    shared.record_at(
        at,
        WsDirection::Info,
        WsEventKind::Connecting,
        url.to_owned(),
        0,
    );
    let status = response.status();
    let data = match response.status_text() {
        "" => status.to_string(),
        text => format!("{status} {text}"),
    };
    let kind = WsEventKind::Opened {
        status,
        headers: response.headers().to_vec(),
        protocol,
    };
    shared.record(WsDirection::Info, kind, data, 0);
}
