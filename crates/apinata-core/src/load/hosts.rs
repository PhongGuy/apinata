//! The non-local hosts a load run would reach, which the caller must confirm first.

use std::collections::BTreeSet;
use std::sync::Arc;

use url::Url;

use crate::host_guard::{HostPolicy, judge};
use crate::oauth2::config::TokenConfig;
use crate::resolve::effective_oauth2;
use crate::{
    GlobalProxy, NetworkSettings, RequestFile, RequestProxy, RunPlan, VarContext, resolve,
};

/// The non-local host every send may reach under `network`: the PAC file's, when one is in use.
pub fn network_hosts(network: &NetworkSettings) -> BTreeSet<String> {
    // A file source has no host and is skipped.
    if let (false, GlobalProxy::Pac { source }) = (network.force_no_proxy, &network.proxy)
        && let Ok(url) = Url::parse(source.as_str())
        && url.scheme() != "file"
    {
        return non_local_host(&url).into_iter().collect();
    }
    BTreeSet::new()
}

/// The non-local hosts one request reaches: its URL and custom proxy when it resolves, and its
/// OAuth2 token and refresh URLs. A Unix socket is listed as `unix:<path>`. Hosts are normalised
/// and never redacted.
pub fn request_hosts(request: &RequestFile, ctx: &VarContext) -> BTreeSet<String> {
    let mut hosts = BTreeSet::new();
    if let Ok(resolved) = resolve(request, ctx) {
        if let Ok(url) = Url::parse(resolved.url()) {
            hosts.extend(non_local_host(&url));
        }
        if let RequestProxy::Custom { proxy, .. } = resolved.network().proxy() {
            hosts.extend(non_local_host(&proxy.address()));
        }
    }
    let config =
        effective_oauth2(request, ctx).and_then(|spec| TokenConfig::new(&spec, request, ctx).ok());
    if let Some(config) = config {
        for url in [&config.token_url, &config.refresh_url] {
            if let Ok(url) = Url::parse(url) {
                hosts.extend(non_local_host(&url));
            }
        }
    }
    hosts
}

/// The sorted, distinct non-local hosts `plan` reaches under `network`: the union of
/// [`network_hosts`] and every request's [`request_hosts`].
pub fn load_hosts(plan: &RunPlan, ctx: &VarContext, network: &NetworkSettings) -> Vec<String> {
    let mut hosts = network_hosts(network);
    for request in plan.requests() {
        hosts.extend(request_hosts(request, ctx));
    }
    hosts.into_iter().collect()
}

// Judging against a policy that trusts nothing leaves exactly the non-local host as `Err`; a
// capture listener's port is refused whatever the policy says, so it is no host to trust.
fn non_local_host(url: &Url) -> Option<String> {
    let deny_all: HostPolicy = Arc::new(|_: &str| false);
    let refusal = judge(url, &deny_all).err()?;
    (!refusal.host.is_empty() && refusal.listener.is_none()).then_some(refusal.host)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ContextOptions;
    use crate::load::testkit::{ROOT, custom_proxy, open_plan, req, root_with, write_tree};

    const OAUTH: &str = "  auth:\n    type: oauth2\n    flow: client_credentials\n    accessTokenUrl: \"http://auth.test/token\"\n    refreshTokenUrl: \"http://refresh.test/r\"\n    credentials:\n      clientId: app\n      clientSecret: s\n";

    #[test]
    fn the_hosts_are_the_plans_non_local_names_sorted_once_each() {
        let dir = write_tree(&[
            ("opencollection.yml", ROOT),
            ("a.yml", &req("a", 1, "http://API.example.com:8080/x", "")),
            ("b.yml", &req("b", 2, "https://api.example.com/y", "")),
            ("c.yml", &req("c", 3, "http://127.0.0.1:9/z", "")),
            ("d.yml", &req("d", 4, "http://foo.localhost/z", "")),
            ("e.yml", &req("e", 5, "http://{{missing}}/z", "")),
            // No token yet, so only its token hosts can be listed.
            ("f.yml", &req("f", 6, "http://zeta.test/", OAUTH)),
        ]);
        let (plan, ctx) = open_plan(dir.path(), ContextOptions::new());
        assert_eq!(
            load_hosts(&plan, &ctx, &NetworkSettings::new()),
            ["api.example.com", "auth.test", "refresh.test"]
        );
    }

    #[test]
    fn a_custom_proxy_is_listed_by_its_own_host() {
        let root = root_with(&custom_proxy("Proxy.Corp.example", "3128"));
        let dir = write_tree(&[
            ("opencollection.yml", &root),
            ("a.yml", &req("a", 1, "http://127.0.0.1:9/", "")),
        ]);
        let (plan, ctx) = open_plan(dir.path(), ContextOptions::new());
        assert_eq!(
            load_hosts(&plan, &ctx, &NetworkSettings::new()),
            ["proxy.corp.example"]
        );
    }

    #[test]
    fn a_pac_file_is_listed_by_its_host_unless_local_or_on_disk() {
        let dir = write_tree(&[
            ("opencollection.yml", ROOT),
            ("a.yml", &req("a", 1, "http://127.0.0.1:9/", "")),
        ]);
        let (plan, ctx) = open_plan(dir.path(), ContextOptions::new());
        let pac = |text: &str| {
            let source = crate::PacSource::parse(text, None).unwrap();
            NetworkSettings::new().proxy(GlobalProxy::Pac { source })
        };
        let hosts = |network: &NetworkSettings| load_hosts(&plan, &ctx, network);
        assert_eq!(
            hosts(&pac("http://u:pw@PAC.example:8080/p.pac")),
            ["pac.example"]
        );
        assert!(hosts(&pac("http://127.0.0.1:8/p.pac")).is_empty());
        assert!(hosts(&pac("file:///etc/p.pac")).is_empty());
        let forced = pac("http://pac.example/p.pac").force_no_proxy(true);
        assert!(hosts(&forced).is_empty());
    }

    #[cfg(unix)]
    #[test]
    fn a_socket_is_listed_by_its_key() {
        let dir = write_tree(&[
            ("opencollection.yml", ROOT),
            ("a.yml", &req("a", 1, "http://unix:/tmp/Api.sock:/x", "")),
        ]);
        let (plan, ctx) = open_plan(dir.path(), ContextOptions::new());
        assert_eq!(
            load_hosts(&plan, &ctx, &NetworkSettings::new()),
            ["unix:/tmp/Api.sock"]
        );
    }

    #[test]
    fn a_request_to_a_capture_listener_is_not_a_host_to_trust() {
        let _held = crate::capture::register_listener(47_841);
        let dir = write_tree(&[
            ("opencollection.yml", ROOT),
            ("a.yml", &req("a", 1, "http://127.0.0.1:47841/x", "")),
        ]);
        let (plan, ctx) = open_plan(dir.path(), ContextOptions::new());
        assert!(load_hosts(&plan, &ctx, &NetworkSettings::new()).is_empty());
    }

    #[test]
    fn the_plans_hosts_are_the_networks_and_each_requests_own() {
        let root = root_with(&custom_proxy("Proxy.Corp.example", "3128"));
        let dir = write_tree(&[
            ("opencollection.yml", &root),
            ("a.yml", &req("a", 1, "http://API.example.com:8080/x", "")),
            ("b.yml", &req("b", 2, "http://{{missing}}/z", "")),
            ("c.yml", &req("c", 3, "http://zeta.test/", OAUTH)),
        ]);
        let (plan, ctx) = open_plan(dir.path(), ContextOptions::new());
        let source = crate::PacSource::parse("http://pac.example/p.pac", None).unwrap();
        let network = NetworkSettings::new().proxy(GlobalProxy::Pac { source });

        let own: Vec<Vec<String>> = (plan.requests())
            .map(|request| request_hosts(request, &ctx).into_iter().collect())
            .collect();
        assert_eq!(
            own,
            [
                vec!["api.example.com", "proxy.corp.example"],
                // It cannot resolve, so nothing it reaches is known.
                vec![],
                // No token yet, so only its token hosts are known.
                vec!["auth.test", "refresh.test"],
            ]
        );
        let shared: Vec<String> = network_hosts(&network).into_iter().collect();
        assert_eq!(shared, ["pac.example"]);

        let mut union: Vec<String> = own.into_iter().flatten().chain(shared).collect();
        union.sort();
        assert_eq!(load_hosts(&plan, &ctx, &network), union);
    }

    #[test]
    fn a_host_two_requests_share_is_listed_once() {
        let dir = write_tree(&[
            ("opencollection.yml", ROOT),
            ("a.yml", &req("a", 1, "http://api.example.com/x", "")),
            ("b.yml", &req("b", 2, "http://api.example.com/y", "")),
        ]);
        let (plan, ctx) = open_plan(dir.path(), ContextOptions::new());
        assert_eq!(
            load_hosts(&plan, &ctx, &NetworkSettings::new()),
            ["api.example.com"]
        );
    }
}
