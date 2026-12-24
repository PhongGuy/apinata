//! A server transport that reads `"arguments": null` in a tool call as no arguments. rmcp refuses
//! such a call before any handler sees it, yet some clients send it for a tool without arguments.

use rmcp::RoleServer;
use rmcp::model::{ClientRequest, JsonRpcMessage};
use rmcp::service::{RxJsonRpcMessage, TxJsonRpcMessage};
use rmcp::transport::Transport;
use rmcp::transport::async_rw::AsyncRwTransport;
use serde_json::Value;
use tokio::io::{AsyncRead, AsyncWrite};

/// Line-delimited JSON-RPC over a reader and a writer, with null tool arguments dropped.
pub(crate) struct NullArguments<R: AsyncRead, W: AsyncWrite> {
    inner: AsyncRwTransport<RoleServer, R, W>,
}

impl<R, W> NullArguments<R, W>
where
    R: AsyncRead + Send + Unpin + 'static,
    W: AsyncWrite + Send + Unpin + 'static,
{
    pub(crate) fn new(read: R, write: W) -> Self {
        let inner = AsyncRwTransport::new(read, write);
        NullArguments { inner }
    }
}

impl<R, W> Transport<RoleServer> for NullArguments<R, W>
where
    R: AsyncRead + Send + Unpin + 'static,
    W: AsyncWrite + Send + Unpin + 'static,
{
    type Error = std::io::Error;

    fn send(
        &mut self,
        item: TxJsonRpcMessage<RoleServer>,
    ) -> impl Future<Output = Result<(), Self::Error>> + Send + 'static {
        self.inner.send(item)
    }

    async fn receive(&mut self) -> Option<RxJsonRpcMessage<RoleServer>> {
        self.inner.receive().await.map(without_null_arguments)
    }

    async fn close(&mut self) -> Result<(), Self::Error> {
        self.inner.close().await
    }
}

/// `message` with a tool call's null arguments removed; every other message as it came.
fn without_null_arguments(message: RxJsonRpcMessage<RoleServer>) -> RxJsonRpcMessage<RoleServer> {
    // A call rmcp could not read as one arrives as a custom request, so only those are looked at.
    let JsonRpcMessage::Request(request) = &message else {
        return message;
    };
    let ClientRequest::CustomRequest(custom) = &request.request else {
        return message;
    };
    let null = |params: &Value| params.get("arguments").is_some_and(Value::is_null);
    if custom.method != "tools/call" || !custom.params.as_ref().is_some_and(null) {
        return message;
    }
    let reread = serde_json::to_value(&message).ok().and_then(|mut value| {
        value
            .get_mut("params")?
            .as_object_mut()?
            .remove("arguments");
        serde_json::from_value(value).ok()
    });
    reread.unwrap_or(message)
}
