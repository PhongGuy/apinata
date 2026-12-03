//! The raw WebSocket upgrade: the hop loop hands an accepted handshake's IO back through a slot.

use std::sync::{Arc, Mutex, PoisonError};

use crate::cancel::CancelHandle;
use crate::execute::{ExecError, Executor, SendTag};
use crate::resolve::{ResolvedRequest, redact_url};
use crate::response::Response;
use crate::stream::StreamEnd;

/// An accepted handshake: the upgraded connection and the subprotocol the server chose.
pub(crate) struct Opened {
    pub(crate) io: reqwest::Upgraded,
    pub(crate) protocol: Option<String>,
}

/// Where the hop loop leaves the opened connection for the caller that asked for the upgrade.
#[derive(Default)]
pub(crate) struct RawUpgrade(Mutex<Option<Opened>>);

impl RawUpgrade {
    /// Stores `opened`, replacing whatever the slot held.
    pub(crate) fn put(&self, opened: Opened) {
        *self.0.lock().unwrap_or_else(PoisonError::into_inner) = Some(opened);
    }

    /// Empties the slot, returning what it held.
    pub(crate) fn take(&self) -> Option<Opened> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner).take()
    }
}

impl Executor {
    /// Sends `req` as a WebSocket handshake through `send_as` (redirects followed) and hands back
    /// the final 101 response and its socket; any other end is `ExecError::Handshake`.
    pub(crate) async fn upgrade_ws(
        &self,
        req: &ResolvedRequest,
    ) -> Result<(Response, Opened), ExecError> {
        let raw = Arc::new(RawUpgrade::default());
        let tag = SendTag {
            upgrade: Some(Arc::clone(&raw)),
            ..SendTag::default()
        };
        let response = self
            .send_as(req, &CancelHandle::new(), &tag)
            .await
            .map_err(ws_named)?;
        // The hop loop fills the slot only on an accepted 101; any other end names its refusal.
        match raw.take() {
            Some(opened) => Ok((response, opened)),
            None => {
                let message = match response.stream_end() {
                    Some(StreamEnd::Error(why)) => why.clone(),
                    _ => format!(
                        "WebSocket handshake to {} failed: status {}",
                        redact_url(req.url()),
                        response.status()
                    ),
                };
                Err(ExecError::handshake(
                    redact_url(req.url()),
                    response.status(),
                    message,
                ))
            }
        }
    }
}

/// A failure to connect names the hop as the person wrote it, `ws` or `wss`, rather than the
/// `http` URL the handshake runs over. The hop URL is already redacted, so only the scheme moves.
fn ws_named(e: ExecError) -> ExecError {
    match e {
        ExecError::Connect {
            url,
            message,
            cause,
        } => {
            let url = match url.split_once(':') {
                Some(("http", rest)) => format!("ws:{rest}"),
                Some(("https", rest)) => format!("wss:{rest}"),
                _ => url,
            };
            ExecError::connect(url, message, cause)
        }
        other => other,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ws::test_peer::{Reply, Script, Then, peer};
    use crate::{
        Collection, ContextOptions, ExecOptions, GlobalProxy, NetworkSettings, RequestFile,
        VarContext,
    };
    use std::sync::Arc;

    const OFFER: &str =
        "  headers:\n    - name: Sec-WebSocket-Protocol\n      value: chat, superchat\n";

    /// An HTTP GET to `url` with `under_http` rows, resolved as Send would.
    fn get(url: &str, under_http: &str) -> ResolvedRequest {
        let dir = tempfile::TempDir::new().expect("tempdir");
        let root = "opencollection: \"1.0.0\"\ninfo:\n  name: t\n";
        std::fs::write(dir.path().join("opencollection.yml"), root).expect("root");
        let item = format!(
            "info:\n  name: r\n  type: http\nhttp:\n  method: GET\n  url: \"{url}\"\n{under_http}"
        );
        std::fs::write(dir.path().join("r.yml"), item).expect("item");
        let c = Collection::open(dir.path()).expect("opens");
        let ctx = VarContext::new(&c, ContextOptions::new()).expect("context");
        let file = RequestFile::load(dir.path().join("r.yml")).expect("loads");
        crate::resolve(&file, &ctx).expect("resolves")
    }

    fn exec() -> Executor {
        let network = NetworkSettings::new().proxy(GlobalProxy::Off);
        Executor::new(ExecOptions::new().network(network)).expect("executor")
    }

    async fn refusal(exec: &Executor, req: &ResolvedRequest) -> ExecError {
        match exec.upgrade_ws(req).await {
            Ok(_) => panic!("the handshake was accepted"),
            Err(e) => e,
        }
    }

    fn handshake(e: ExecError) -> (u16, String) {
        match e {
            ExecError::Handshake {
                status, message, ..
            } => (status, message),
            other => panic!("not a handshake refusal: {other}"),
        }
    }

    #[tokio::test]
    async fn the_upgrade_hands_back_the_socket_and_the_chosen_subprotocol() {
        let script = Script::open(Then::Echo).route("/chat", Reply::Accept(Some("chat")));
        let p = peer(script).await;
        let (response, opened) = exec()
            .upgrade_ws(&get(&p.http("/chat"), OFFER))
            .await
            .expect("opens");
        assert_eq!(response.status(), 101);
        assert_eq!(opened.protocol.as_deref(), Some("chat"));
        assert_eq!(
            p.seen.with_prefix("sec-websocket-protocol: "),
            vec!["chat, superchat"]
        );
        let (_, plain) = exec()
            .upgrade_ws(&get(&p.http("/ws"), ""))
            .await
            .expect("opens");
        assert_eq!(plain.protocol, None);
    }

    #[tokio::test]
    async fn a_refused_connection_names_the_ws_url_redacted() {
        let port = {
            let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("bind");
            listener.local_addr().expect("addr").port()
        };
        let url = format!("http://u:pw@127.0.0.1:{port}/path?key=s3cret");
        let err = refusal(&exec(), &get(&url, "")).await;
        assert!(matches!(err, ExecError::Connect { .. }), "{err:?}");
        let text = err.to_string();
        let (shown, _) = text
            .split_once(": could not connect")
            .expect("connect text");
        assert!(shown.starts_with("ws://"), "{text}");
        assert!(
            shown.contains(&format!("127.0.0.1:{port}/path?key=")),
            "{text}"
        );
        for leak in ["http://", "pw", "s3cret"] {
            assert!(!text.contains(leak), "{leak}: {text}");
        }
    }

    #[tokio::test]
    async fn redirects_are_followed_and_every_hop_sends_a_fresh_key() {
        let p = peer(Script::open(Then::Echo).route("/old", Reply::Redirect(302, "/ws"))).await;
        let (response, _opened) = exec()
            .upgrade_ws(&get(&p.http("/old"), ""))
            .await
            .expect("opens");
        assert_eq!((response.status(), response.timeline().len()), (101, 2));
        assert_eq!(p.seen.with_prefix("path: "), vec!["/old", "/ws"]);
        let keys = p.seen.with_prefix("sec-websocket-key: ");
        assert_eq!(keys.len(), 2);
        assert_ne!(keys[0], keys[1]);
    }

    #[tokio::test]
    async fn a_redirect_past_the_hop_limit_is_a_refusal() {
        let p = peer(Script::open(Then::Echo).route("/loop", Reply::Redirect(302, "/loop"))).await;
        let req = get(&p.http("/loop"), "");
        // The first hop plus every redirect the limit allows.
        let hops = req.max_redirects() as usize + 1;
        let (status, message) = handshake(refusal(&exec(), &req).await);
        assert_eq!(status, 302);
        assert!(message.contains("302 Found"), "{message}");
        assert_eq!(p.seen.with_prefix("path: ").len(), hops);
    }

    #[tokio::test]
    async fn forged_extended_unoffered_and_refused_replies_fail_the_handshake() {
        let script = Script::open(Then::Echo)
            .route("/forged", Reply::Forged)
            .route("/deflate", Reply::Extension)
            .route("/other", Reply::Accept(Some("other")))
            .route("/chat", Reply::Accept(Some("chat")))
            .route("/gone", Reply::Status(403));
        let p = peer(script).await;
        let cases = [
            ("/forged", "", 101, "Sec-WebSocket-Accept does not match"),
            ("/deflate", "", 101, "extension \"permessage-deflate\""),
            (
                "/other",
                OFFER,
                101,
                "subprotocol \"other\", which was not offered",
            ),
            (
                "/chat",
                "",
                101,
                "subprotocol \"chat\", which was not offered",
            ),
            ("/ws", OFFER, 101, "the server chose no subprotocol"),
            ("/gone", "", 403, "403 Forbidden"),
        ];
        for (path, headers, want_status, want) in cases {
            let (status, message) = handshake(refusal(&exec(), &get(&p.http(path), headers)).await);
            assert_eq!(status, want_status, "{path}");
            assert!(message.contains(want), "{path}: {message}");
            let head = format!(
                "WebSocket handshake to ws://127.0.0.1:{}{path} failed: ",
                p.port
            );
            assert!(message.starts_with(&head), "{message}");
        }
    }

    #[tokio::test]
    async fn every_hop_is_judged_by_the_host_policy() {
        let script = Script::open(Then::Echo).route(
            "/away",
            Reply::Redirect(302, "http://refused.example:{port}/ws"),
        );
        let p = peer(script).await;
        let network = NetworkSettings::new().proxy(GlobalProxy::Off);
        let options = ExecOptions::new()
            .network(network)
            .host_policy(Arc::new(|host: &str| host == "127.0.0.1"));
        let guarded = Executor::new(options).expect("executor");
        let err = refusal(&guarded, &get(&p.http("/away"), "")).await;
        assert!(
            matches!(&err, ExecError::HostNotAllowed { hop: 1, host, .. }
                if host == "refused.example"),
            "{err}"
        );
        assert_eq!(p.seen.with_prefix("path: "), vec!["/away"]);
    }

    #[tokio::test]
    async fn ntlm_is_refused_before_any_hop() {
        let p = peer(Script::open(Then::Echo)).await;
        let ntlm = "  auth:\n    type: ntlm\n    username: u\n    password: p\n    domain: D\n";
        let err = refusal(&exec(), &get(&p.http("/ws"), ntlm)).await;
        assert!(
            matches!(&err, ExecError::InvalidRequest { message, .. }
                if message == "NTLM is not supported for WebSocket connections"),
            "{err}"
        );
        assert!(p.seen.lines().is_empty());
    }
}
