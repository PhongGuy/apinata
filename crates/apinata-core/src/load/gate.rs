//! The host snapshot a load run's users are judged by, fixed when the run starts.

use std::collections::HashSet;
use std::sync::Arc;

use crate::host_guard::HostPolicy;
use crate::trust::normalize_host;
use crate::{ExecError, OAuth2Error, RequestResult, RunError};

/// The confirmed hosts a load user may reach, normalised once; loopback and local names pass
/// without it, as under any host policy.
#[derive(Clone)]
pub(crate) struct LoadGate(Arc<HashSet<String>>);

impl LoadGate {
    /// Each confirmed host normalised (socket keys kept verbatim), kept only when `shell` is
    /// absent or trusts it now, so a later change of the shell's mind cannot reach the users.
    pub(crate) fn new(confirmed: &[String], shell: Option<&HostPolicy>) -> LoadGate {
        let hosts = confirmed
            .iter()
            .filter_map(|h| normalize_host(h))
            .filter(|h| shell.is_none_or(|policy| policy(h)))
            .collect();
        LoadGate(Arc::new(hosts))
    }

    /// Whether the normalised `host` is in the snapshot.
    pub(crate) fn allows(&self, host: &str) -> bool {
        self.0.contains(host)
    }

    /// The snapshot as a host policy for the executor's judges.
    pub(crate) fn as_policy(&self) -> HostPolicy {
        let gate = self.clone();
        Arc::new(move |host: &str| gate.allows(host))
    }
}

/// What a gate or policy refused, which the engine stops the run on.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum GateRefusal {
    /// A host not confirmed for the run, unredacted.
    Host(String),
    /// The port of a capture listener running in this process.
    Listener(u16),
}

/// The refusal in `result`: its error first (also under OAuth2), then its script sends.
pub(crate) fn gate_refusal(result: &RequestResult) -> Option<GateRefusal> {
    let refused = |e: &ExecError| match e {
        ExecError::HostNotAllowed { host, .. }
        | ExecError::ProxyNotAllowed { host, .. }
        | ExecError::PacNotAllowed { host, .. } => Some(GateRefusal::Host(host.clone())),
        ExecError::CaptureListener { port, .. } => Some(GateRefusal::Listener(*port)),
        _ => None,
    };
    let in_error = match &result.error {
        Some(RunError::Exec(e) | RunError::OAuth2(OAuth2Error::Exec(e))) => refused(e),
        _ => None,
    };
    in_error.or_else(|| result.script_refusals().iter().find_map(refused))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ContextOptions;
    use crate::load::testkit::{
        ROOT, custom_proxy, forward, gate, jar, names, ok_server, recorded, resolved_in, root_with,
    };
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
    use wiremock::matchers::path;
    use wiremock::{Mock, MockServer, ResponseTemplate};

    #[test]
    fn hosts_are_normalised_and_socket_keys_kept_as_written() {
        let g = gate(&["API.Example.com.", "unix:/tmp/Api.sock"]);
        assert!(g.allows("api.example.com") && g.allows("unix:/tmp/Api.sock"));
        assert!(!g.allows("unix:/tmp/api.sock") && !g.allows("other.test"));
    }

    #[tokio::test]
    async fn the_gate_is_fixed_at_start_whatever_the_shell_policy_says_later() {
        let server = ok_server().await;
        let open = Arc::new(AtomicBool::new(true));
        let flag = Arc::clone(&open);
        let (parent, lookup) = recorded(Some(Arc::new(move |_: &str| flag.load(Ordering::SeqCst))));
        let snapshot = LoadGate::new(&["api.test".to_owned()], parent.host_policy());
        let user = parent.load_user(jar(), snapshot);
        open.store(false, Ordering::SeqCst);
        let url = format!("http://api.test:{}/ok", server.address().port());
        let (_dir, r) = resolved_in(ROOT, &url, ContextOptions::new());
        assert_eq!(user.send(&r).await.unwrap().status(), 200);
        let err = parent.send(&r).await.unwrap_err();
        assert!(
            matches!(err, ExecError::HostNotAllowed { hop: 0, .. }),
            "{err:?}"
        );
        assert_eq!(names(&lookup), ["api.test"]);
    }

    #[tokio::test]
    async fn a_host_the_shell_policy_rejects_at_start_never_enters_the_gate() {
        let (parent, lookup) = recorded(Some(Arc::new(|h: &str| h == "a.test")));
        let snapshot = LoadGate::new(&["A.test".into(), "b.test".into()], parent.host_policy());
        assert!(snapshot.allows("a.test") && !snapshot.allows("b.test"));
        let user = parent.load_user(jar(), snapshot);
        let (_dir, r) = resolved_in(ROOT, "http://b.test:9/ok", ContextOptions::new());
        let err = user.send(&r).await.unwrap_err();
        assert!(
            matches!(&err, ExecError::HostNotAllowed { hop: 0, host, .. } if host == "b.test"),
            "{err:?}"
        );
        assert!(names(&lookup).is_empty(), "{:?}", names(&lookup));
    }

    #[tokio::test]
    async fn a_redirect_to_an_unconfirmed_host_is_refused_before_any_lookup() {
        let server = MockServer::start().await;
        let port = server.address().port();
        Mock::given(path("/from"))
            .respond_with(
                ResponseTemplate::new(302)
                    .insert_header("location", format!("http://remote.test:{port}/ok")),
            )
            .mount(&server)
            .await;
        let (parent, lookup) = recorded(None);
        let user = parent.load_user(jar(), gate(&[]));
        let (_dir, r) = resolved_in(
            ROOT,
            &format!("{}/from", server.uri()),
            ContextOptions::new(),
        );
        let err = user.send(&r).await.unwrap_err();
        assert!(
            matches!(&err, ExecError::HostNotAllowed { hop: 1, host, .. } if host == "remote.test"),
            "{err:?}"
        );
        assert!(names(&lookup).is_empty(), "{:?}", names(&lookup));
    }

    #[tokio::test]
    async fn an_unconfirmed_proxy_is_refused_even_for_a_local_target() {
        let server = ok_server().await;
        let root = root_with(&custom_proxy("proxy.corp.example", "3128"));
        let (_dir, r) = resolved_in(
            &root,
            &format!("{}/ok", server.uri()),
            ContextOptions::new(),
        );
        let (parent, lookup) = recorded(None);
        let err = parent
            .load_user(jar(), gate(&[]))
            .send(&r)
            .await
            .unwrap_err();
        assert!(
            matches!(&err, ExecError::ProxyNotAllowed { host, .. } if host == "proxy.corp.example"),
            "{err:?}"
        );
        assert!(names(&lookup).is_empty(), "{:?}", names(&lookup));
        assert!(server.received_requests().await.unwrap().is_empty());
    }

    #[tokio::test]
    async fn a_confirmed_name_is_looked_up_and_reaches_the_server() {
        let server = ok_server().await;
        let url = format!("http://API.test:{}/ok", server.address().port());
        let (_dir, r) = resolved_in(ROOT, &url, ContextOptions::new());
        let (parent, lookup) = recorded(None);
        let res = parent
            .load_user(jar(), gate(&["api.test"]))
            .send(&r)
            .await
            .unwrap();
        assert_eq!(res.status(), 200);
        assert_eq!(names(&lookup), ["api.test"]);
    }

    #[tokio::test]
    async fn a_gated_user_keeps_one_connection_per_host() {
        let server = ok_server().await;
        let accepts = Arc::new(AtomicUsize::new(0));
        let a = forward(*server.address(), Arc::clone(&accepts)).await;
        let b = forward(*server.address(), Arc::clone(&accepts)).await;
        let (parent, _) = recorded(Some(Arc::new(|_: &str| true)));
        let user = parent.load_user(jar(), gate(&[]));
        let (_da, to_a) = resolved_in(
            ROOT,
            &format!("http://127.0.0.1:{a}/ok"),
            ContextOptions::new(),
        );
        let (_db, to_b) = resolved_in(
            ROOT,
            &format!("http://127.0.0.1:{b}/ok"),
            ContextOptions::new(),
        );
        // The pause lets each pooled connection be checked back in before the next send.
        for _ in 0..3 {
            assert_eq!(user.send(&to_a).await.unwrap().status(), 200);
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        }
        assert_eq!(accepts.load(Ordering::SeqCst), 1);
        for _ in 0..3 {
            assert_eq!(user.send(&to_b).await.unwrap().status(), 200);
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        }
        assert_eq!(accepts.load(Ordering::SeqCst), 2);
    }

    #[tokio::test]
    async fn a_parent_under_a_host_policy_connects_for_every_send() {
        let server = ok_server().await;
        let accepts = Arc::new(AtomicUsize::new(0));
        let a = forward(*server.address(), Arc::clone(&accepts)).await;
        let (parent, _) = recorded(Some(Arc::new(|_: &str| true)));
        let (_d, to_a) = resolved_in(
            ROOT,
            &format!("http://127.0.0.1:{a}/ok"),
            ContextOptions::new(),
        );
        for _ in 0..3 {
            assert_eq!(parent.send(&to_a).await.unwrap().status(), 200);
        }
        assert_eq!(accepts.load(Ordering::SeqCst), 3);
    }

    #[test]
    fn a_refusal_is_found_in_the_error_or_under_oauth2() {
        let refused = ExecError::HostNotAllowed {
            hop: 1,
            host: "auth.test".into(),
            mapped_from: None,
        };
        let blank = || {
            crate::RequestResult::from_parts(
                crate::ItemPath::new("a.yml").unwrap(),
                "a",
                crate::Outcome::Errored,
                None,
                Vec::new(),
            )
        };
        let mut nested = blank();
        nested.error = Some(crate::RunError::OAuth2(crate::OAuth2Error::Exec(refused)));
        assert_eq!(
            gate_refusal(&nested),
            Some(GateRefusal::Host("auth.test".into()))
        );
        let mut other = blank();
        other.error = Some(crate::RunError::Exec(ExecError::Transport {
            url: "http://127.0.0.1/".into(),
            message: "reset".into(),
        }));
        assert_eq!(gate_refusal(&other), None);
        assert_eq!(gate_refusal(&blank()), None);
    }

    #[test]
    fn a_capture_listener_refusal_stops_the_run() {
        let mut result = crate::RequestResult::from_parts(
            crate::ItemPath::new("a.yml").unwrap(),
            "a",
            crate::Outcome::Errored,
            None,
            Vec::new(),
        );
        result.error = Some(crate::RunError::Exec(ExecError::CaptureListener {
            hop: 0,
            port: 47_840,
        }));
        assert_eq!(gate_refusal(&result), Some(GateRefusal::Listener(47_840)));
    }

    #[tokio::test]
    async fn a_secret_host_is_refused_under_a_shell_policy_and_gate_before_any_lookup() {
        let (parent, lookup) = recorded(Some(Arc::new(|_: &str| true)));
        let user = parent.load_user(jar(), gate(&["api.test"]));
        let opts = ContextOptions::new().sensitive_env_var("h", "api.test");
        let (_d, r) = resolved_in(ROOT, "http://{{h}}:9/ok", opts);
        let err = user.send(&r).await.unwrap_err();
        assert!(
            matches!(&err, ExecError::SecretInHost { host } if !host.contains("api.test")),
            "{err:?}"
        );
        assert!(names(&lookup).is_empty(), "{:?}", names(&lookup));
    }

    #[tokio::test]
    async fn a_secret_proxy_is_refused_under_a_shell_policy_and_gate_before_any_lookup() {
        let server = ok_server().await;
        let root = root_with(&custom_proxy("{{process.env.H}}", "3128"));
        let opts = ContextOptions::new().process_env([("H", "proxy.test")]);
        let (_d, r) = resolved_in(&root, &format!("{}/ok", server.uri()), opts);
        let (parent, lookup) = recorded(Some(Arc::new(|_: &str| true)));
        let err = parent
            .load_user(jar(), gate(&["proxy.test"]))
            .send(&r)
            .await
            .unwrap_err();
        assert!(matches!(err, ExecError::SecretInProxy), "{err:?}");
        assert!(names(&lookup).is_empty(), "{:?}", names(&lookup));
    }
}
