//! The first hop of an HTTP send, judged for an MCP target and turned into the client rmcp uses.

use reqwest::Client;
use url::Url;

use super::deadline::Deadline;
use super::error_urls::ErrorUrls;
use super::{ExecError, Executor, confine, sorted_overrides};
use crate::cancel::CancelHandle;
use crate::network::{ClientKey, PacSend, RequestProxy, load_identity, rule_for, uds};
use crate::resolve::ResolvedRequest;

impl Executor {
    /// Runs the first-hop checks of an HTTP send on `req` and builds the client routed by them.
    pub(crate) async fn mcp_client(&self, req: &ResolvedRequest) -> Result<Client, ExecError> {
        // The same gates as `exchange`'s first hop, in its order, so a target refused for an HTTP
        // send is refused here before rmcp opens anything. Upgrade-only rules do not apply.
        let preloaded = match &self.network_check {
            Some(check) => Some(check.run(req, &CancelHandle::new()).await?),
            None => None,
        };
        let guarded = self.guarded();
        if guarded && let Some(host) = req.secret_in_host() {
            return Err(ExecError::SecretInHost {
                host: host.to_owned(),
            });
        }
        if guarded
            && matches!(req.network().proxy(), RequestProxy::Custom { .. })
            && req.network().secret_in_proxy()
        {
            return Err(ExecError::SecretInProxy);
        }
        let invalid = |message: String| ExecError::InvalidRequest { message };
        if let Some(problem) = req.header_problem() {
            return Err(invalid(problem.to_owned()));
        }
        let urls = ErrorUrls::of(req);
        let url =
            Url::parse(req.url()).map_err(|e| invalid(format!("{}: {e}", urls.show(req.url()))))?;
        let socket = uds::split(&url).map_err(invalid)?;
        let rule = rule_for(req.network().proxy(), &self.network);
        let deadline = Deadline::after(self.effective_timeout(req));
        let overrides = sorted_overrides(req.network().host_overrides());
        self.check_insecure_hop(req, &url, 0, &overrides, false)?;
        // PAC warnings have no response to ride on here, so they are dropped.
        let (hop_rule, _) = self
            .hop_rule(
                &rule,
                &url,
                0,
                &mut PacSend::default(),
                &deadline,
                &overrides,
                &urls,
            )
            .await?;
        let proxy = self.check_route(&hop_rule, &url, 0, &overrides)?;
        self.check_insecure_hop(req, &url, 0, &overrides, proxy.is_some())?;
        confine(req)?;
        let identity = match req.network().certificate() {
            Some(cert) => Some(load_identity(cert, preloaded.as_ref()).await?),
            None => None,
        };
        let key = ClientKey {
            rule: hop_rule,
            identity,
            overrides,
            http1_only: false,
            insecure: self.skips_check(req),
            http_version: (self.force_http_version)
                .or(req.http_version())
                .unwrap_or(self.http_version),
            unix_socket: socket.as_ref().map(uds::SocketTarget::path),
            grpc: None,
        };
        // Built fresh rather than pooled: rmcp owns it for the session, and redirects stay off,
        // so every request goes to the URL judged above.
        self.build_client(&key)
    }
}

#[cfg(test)]
mod tests {
    use crate::{
        Collection, ContextOptions, ExecError, ExecOptions, Executor, GlobalProxy, NetworkSettings,
        RequestFile, VarContext, prepare_mcp,
    };
    use std::sync::{Arc, Mutex};
    use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
    use tokio::net::TcpListener;

    const ROOT: &str = "opencollection: \"1.0.0\"\ninfo:\n  name: t\n";

    /// Resolves an HTTP MCP item at `url` under a collection root with `config` lines.
    fn request(
        config: &str,
        url: &str,
        options: ContextOptions,
    ) -> (tempfile::TempDir, crate::McpTarget) {
        let dir = tempfile::TempDir::new().expect("tempdir");
        let root = if config.is_empty() {
            ROOT.to_owned()
        } else {
            format!("{ROOT}config:\n{config}")
        };
        std::fs::write(dir.path().join("opencollection.yml"), root).expect("root");
        let item =
            format!("info:\n  name: m\n  type: mcp\nmcp:\n  transport: http\n  url: \"{url}\"\n");
        std::fs::write(dir.path().join("m.yml"), item).expect("item");
        let c = Collection::open(dir.path()).expect("opens");
        let ctx = VarContext::new(&c, options).expect("context");
        let file = RequestFile::load(dir.path().join("m.yml")).expect("loads");
        let target = prepare_mcp(&file, &ctx, dir.path()).expect("resolves");
        (dir, target)
    }

    fn policy(trusted: bool) -> Executor {
        Executor::new(ExecOptions::new().host_policy(Arc::new(move |_: &str| trusted)))
            .expect("executor")
    }

    #[tokio::test]
    async fn a_refused_host_fails_before_any_client_exists() {
        let (_dir, t) = request("", "http://192.0.2.1/mcp", ContextOptions::new());
        let err = policy(false)
            .mcp_client(t.request().expect("http"))
            .await
            .expect_err("refused");
        assert!(
            matches!(&err, ExecError::HostNotAllowed { host, .. } if host == "192.0.2.1"),
            "{err:?}"
        );
    }

    #[tokio::test]
    async fn a_secret_in_the_host_is_refused_under_a_policy() {
        let options = ContextOptions::new().sensitive_env_var("host", "s3cr3t-h0st.test");
        let (_dir, t) = request("", "http://{{host}}/mcp", options);
        let err = policy(true)
            .mcp_client(t.request().expect("http"))
            .await
            .expect_err("refused");
        assert!(matches!(err, ExecError::SecretInHost { .. }), "{err:?}");
    }

    #[tokio::test]
    async fn the_client_goes_through_the_collections_proxy_without_accept_encoding() {
        let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
        let port = listener.local_addr().expect("addr").port();
        let seen = Arc::new(Mutex::new(String::new()));
        let log = Arc::clone(&seen);
        tokio::spawn(async move {
            if let Ok((mut stream, _)) = listener.accept().await {
                let mut head = Vec::new();
                let mut byte = [0u8; 1];
                while !head.ends_with(b"\r\n\r\n") && stream.read_exact(&mut byte).await.is_ok() {
                    head.push(byte[0]);
                }
                *log.lock().expect("lock") = String::from_utf8_lossy(&head).into_owned();
                let _ = stream
                    .write_all(b"HTTP/1.1 204 No Content\r\ncontent-length: 0\r\n\r\n")
                    .await;
            }
        });
        let proxy = format!(
            "  proxy:\n    inherit: false\n    config:\n      protocol: \"http\"\n      hostname: \"127.0.0.1\"\n      port: \"{port}\"\n      auth:\n        username: \"\"\n        password: \"\"\n      bypassProxy: \"\"\n"
        );
        let (_dir, t) = request(&proxy, "http://127.0.0.1:9/mcp", ContextOptions::new());
        let exec = Executor::new(
            ExecOptions::new().network(NetworkSettings::new().proxy(GlobalProxy::Off)),
        )
        .expect("executor");
        let client = exec
            .mcp_client(t.request().expect("http"))
            .await
            .expect("client");
        let reply = client
            .get(t.request().expect("http").url())
            .send()
            .await
            .expect("proxied");
        assert_eq!(reply.status().as_u16(), 204);
        let head = seen.lock().expect("lock").clone();
        assert!(
            head.starts_with("GET http://127.0.0.1:9/mcp HTTP/1.1\r\n"),
            "{head}"
        );
        assert!(
            !head.to_ascii_lowercase().contains("accept-encoding"),
            "{head}"
        );
    }
}
