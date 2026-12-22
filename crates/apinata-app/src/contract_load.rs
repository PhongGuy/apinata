//! The gate in front of a description link: whether it may be fetched without asking, the
//! question asked otherwise, and how the link is shown. Nothing here touches the network.

use std::net::{Ipv4Addr, Ipv6Addr};
use std::time::Duration;

use url::Url;

use crate::confirm::{Ask, Choice};

/// The description fetch gives up after this long, redirects included.
pub const FETCH_TIMEOUT: Duration = Duration::from_secs(10);

/// What to do with a description link before fetching it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LinkGate {
    /// Fetch without asking.
    Fetch,
    /// Ask the person first.
    Ask,
    /// The person said never for this host.
    Refused,
}

/// Loopback or `typed`: Fetch. Allowed before: Fetch. Refused before: Refused, unless the
/// person asked for this load (`by_person`), then Ask. Never answered: Ask.
pub fn link_gate(host: &str, answer: Option<bool>, typed: bool, by_person: bool) -> LinkGate {
    if typed || is_loopback_host(host) {
        return LinkGate::Fetch;
    }
    match answer {
        Some(true) => LinkGate::Fetch,
        Some(false) if !by_person => LinkGate::Refused,
        Some(false) | None => LinkGate::Ask,
    }
}

/// Whether `host`, as the URL parser writes it, is `localhost` or a loopback address. The
/// address is parsed, never matched by prefix, so a name such as `127.0.0.1.example.com` and
/// anything that does not parse count as another host.
fn is_loopback_host(host: &str) -> bool {
    if host == "localhost" {
        return true;
    }
    let bracketed = host.strip_prefix('[').and_then(|h| h.strip_suffix(']'));
    match bracketed {
        Some(v6) => v6
            .parse::<Ipv6Addr>()
            .is_ok_and(|ip| apinata_core::is_loopback(ip.into())),
        None => host
            .parse::<Ipv4Addr>()
            .is_ok_and(|ip| apinata_core::is_loopback(ip.into())),
    }
}

/// The link's host in lower case; `None` when the link has none.
pub fn link_host(link: &str) -> Option<String> {
    let url = Url::parse(link).ok()?;
    url.host_str().map(str::to_ascii_lowercase)
}

/// The link as shown and logged: scheme, host, port and path, without user info, query or
/// fragment. A link that does not parse is shown as `the link`.
pub fn shown_link(link: &str) -> String {
    let Ok(url) = Url::parse(link) else {
        return "the link".to_owned();
    };
    let Some(host) = url.host_str() else {
        return "the link".to_owned();
    };
    let port = url.port().map(|p| format!(":{p}")).unwrap_or_default();
    format!("{}://{host}{port}{}", url.scheme(), url.path())
}

/// The question asked before the first fetch from a host.
pub fn fetch_question(link: &str) -> Ask {
    let detail = format!(
        "This collection checks responses against {}. Fetch it only if you trust where this \
         collection came from.",
        shown_link(link)
    );
    Ask {
        title: "Fetch this collection's OpenAPI description?".into(),
        detail: Some(detail.into()),
        // The safe default is the primary, so it sits last, at the footer's right edge.
        choices: vec![
            Choice {
                id: "contract-fetch-allow",
                label: "Fetch".into(),
                danger: false,
            },
            Choice {
                id: "contract-fetch-never",
                label: "Never from this host".into(),
                danger: false,
            },
            Choice {
                id: "contract-fetch-skip",
                label: "Not now".into(),
                danger: false,
            },
        ],
        default: 2,
        cancel: 2,
    }
}

/// Why a link the person did not allow was not fetched.
pub fn refusal(host: &str) -> String {
    format!("fetching the OpenAPI description from {host} is not allowed")
}
