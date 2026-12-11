//! The non-local hosts a load run would reach, which the caller must confirm first.

use std::collections::BTreeSet;
use std::sync::Arc;

use url::Url;

use crate::host_guard::{HostPolicy, judge};
use crate::oauth2::config::TokenConfig;
use crate::resolve::effective_oauth2;
use crate::{GlobalProxy, NetworkSettings, RequestProxy, RunPlan, VarContext, resolve};

/// The sorted, distinct non-local hosts `plan` reaches under `network`: each resolvable
/// request's URL and custom proxy, each OAuth2 token and refresh URL, and the PAC file's host
/// when a PAC file is in use. A Unix socket is listed as `unix:<path>`. Hosts are normalised
/// and never redacted; a request that cannot resolve yet lists only its token URLs.
pub fn load_hosts(plan: &RunPlan, ctx: &VarContext, network: &NetworkSettings) -> Vec<String> {
    // Judging against a policy that trusts nothing leaves exactly the non-local host as `Err`; a
    // capture listener's port is refused whatever the policy says, so it is no host to trust.
    let deny_all: HostPolicy = Arc::new(|_: &str| false);
    let mut hosts = BTreeSet::new();
    let mut note = |url: &Url| {
        if let Err(refusal) = judge(url, &deny_all)
            && !refusal.host.is_empty()
            && refusal.listener.is_none()
        {
            hosts.insert(refusal.host);
        }
    };
    // Every send may fetch the PAC file, so its host is listed whichever requests inherit it; a
    // file source has no host and is skipped.
    if let (false, GlobalProxy::Pac { source }) = (network.force_no_proxy, &network.proxy)
        && let Ok(url) = Url::parse(source.as_str())
        && url.scheme() != "file"
    {
        note(&url);
    }
    for request in plan.requests() {
        if let Ok(resolved) = resolve(request, ctx) {
            if let Ok(url) = Url::parse(resolved.url()) {
                note(&url);
            }
            if let RequestProxy::Custom { proxy, .. } = resolved.network().proxy() {
                note(&proxy.address());
            }
        }
        let config = effective_oauth2(request, ctx)
            .and_then(|spec| TokenConfig::new(&spec, request, ctx).ok());
        if let Some(config) = config {
            for url in [&config.token_url, &config.refresh_url] {
                if let Ok(url) = Url::parse(url) {
                    note(&url);
                }
            }
        }
    }
    hosts.into_iter().collect()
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
}
