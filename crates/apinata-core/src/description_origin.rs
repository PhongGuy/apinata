//! The address a description fetch answer covers: scheme, host and port of an http(s) link.

use std::fmt;

use url::Url;

use crate::trust::{display_host, normalize_host};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
enum Scheme {
    Http,
    Https,
}

impl Scheme {
    fn as_str(self) -> &'static str {
        match self {
            Scheme::Http => "http",
            Scheme::Https => "https",
        }
    }
}

/// The address a description fetch answer covers: an http(s) link's scheme, host and port.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord)]
#[non_exhaustive]
pub struct DescriptionOrigin {
    scheme: Scheme,
    host: String,
    port: Option<u16>,
}

impl DescriptionOrigin {
    /// The origin of `link`, or `None` unless it is an http or https link with a host and
    /// no user name or password.
    pub fn of(link: &str) -> Option<DescriptionOrigin> {
        let url = Url::parse(link).ok()?;
        let scheme = match url.scheme() {
            "http" => Scheme::Http,
            "https" => Scheme::Https,
            _ => return None,
        };
        if !url.username().is_empty() || url.password().is_some() {
            return None;
        }
        let host = normalize_host(url.host_str()?)?;
        Some(DescriptionOrigin {
            scheme,
            host,
            // url reports no port for the scheme's default, so 443 on http is kept.
            port: url.port(),
        })
    }

    /// The scheme, `"http"` or `"https"`.
    pub fn scheme(&self) -> &str {
        self.scheme.as_str()
    }

    /// The host in its normalized form: lower case, punycode, IPv6 in brackets.
    pub fn host(&self) -> &str {
        &self.host
    }

    /// The port, `None` when it is the scheme's default.
    pub fn port(&self) -> Option<u16> {
        self.port
    }

    /// The origin as a person reads it: like the stored key, but an IPv4-mapped IPv6 host
    /// shows its IPv4 part dotted.
    pub fn shown(&self) -> String {
        self.written(&display_host(&self.host))
    }

    fn written(&self, host: &str) -> String {
        let scheme = self.scheme.as_str();
        match self.port {
            Some(port) => format!("{scheme}://{host}:{port}"),
            None => format!("{scheme}://{host}"),
        }
    }
}

impl fmt::Display for DescriptionOrigin {
    /// The stored key, `scheme://host[:port]`.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.written(&self.host))
    }
}
