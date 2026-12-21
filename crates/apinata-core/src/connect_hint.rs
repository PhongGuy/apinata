//! The words for a failed connection, shared by the app, the CLI report and the MCP server.

use crate::execute::{ConnectCause, ExecError};
use crate::runner::RunError;
use crate::session_log::REDACTED;

/// A connect failure in plain words: a short title and one sentence naming the host and, where
/// the cause is known, the likely fix. Built from the failed URL and the [`ConnectCause`].
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct ConnectHint {
    title: &'static str,
    sentence: String,
}

impl ConnectHint {
    /// The hint for a failure to reach `url` for `cause`.
    pub fn new(url: &str, cause: ConnectCause) -> ConnectHint {
        let host = host(url);
        let (title, sentence) = match cause {
            ConnectCause::Refused => (
                "Connection refused",
                format!(
                    "Nothing is listening at {}. Is the server running?",
                    host_port(url)
                ),
            ),
            ConnectCause::Dns => (
                "DNS lookup failed",
                format!("The host {host} could not be found. Check the URL for typos."),
            ),
            ConnectCause::TlsUnknownIssuer => (
                "TLS error",
                format!(
                    "The certificate of {host} is not trusted (unknown issuer or self-signed). \
                     Trust its CA or turn certificate verification off."
                ),
            ),
            // The plain scheme to suggest is the secure one's own: ws for wss, http otherwise.
            ConnectCause::TlsWrongProtocol => {
                let (plain, secure) = match url.split_once("://") {
                    Some(("wss", _)) => ("ws", "wss"),
                    _ => ("http", "https"),
                };
                (
                    "TLS error",
                    format!(
                        "{host} did not answer TLS. The URL may need {plain}:// instead of \
                         {secure}://."
                    ),
                )
            }
            ConnectCause::TlsExpired => (
                "TLS error",
                format!("The certificate of {host} has expired."),
            ),
            ConnectCause::Tls => (
                "TLS error",
                format!("The secure connection to {host} failed."),
            ),
            _ => (
                "Could not connect",
                format!("The connection to {host} failed."),
            ),
        };
        ConnectHint { title, sentence }
    }

    /// The short heading, such as `Connection refused`.
    pub fn title(&self) -> &'static str {
        self.title
    }

    /// The explanation, a full sentence.
    pub fn sentence(&self) -> &str {
        &self.sentence
    }

    /// `title: sentence` on one line.
    pub fn text(&self) -> String {
        format!("{}: {}", self.title, self.sentence)
    }

    /// `url: title: sentence (detail)` on one line, `detail` being the transport error.
    pub fn line(&self, url: &str, detail: &str) -> String {
        format!("{url}: {} ({detail})", self.text())
    }
}

/// A server that could not be reached, as one short sentence-case line such as
/// `Couldn't reach 127.0.0.1:1: connection refused`. It names only the host and port, so no
/// credential, path or query of the URL reaches it.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct ReachFailure {
    server: String,
    reason: &'static str,
}

impl ReachFailure {
    /// The failure to reach `url`'s server for `cause`.
    pub fn new(url: &str, cause: ConnectCause) -> ReachFailure {
        let reason = match cause {
            ConnectCause::Refused => "connection refused",
            ConnectCause::Dns => "host not found",
            ConnectCause::Tls => "TLS handshake failed",
            ConnectCause::TlsUnknownIssuer => "certificate not trusted",
            ConnectCause::TlsWrongProtocol => "server didn't answer TLS",
            ConnectCause::TlsExpired => "certificate expired",
            _ => "connection failed",
        };
        ReachFailure {
            server: host_port(url),
            reason,
        }
    }

    /// `url`'s server did not answer in time.
    pub fn timed_out(url: &str) -> ReachFailure {
        ReachFailure {
            server: host_port(url),
            reason: "timed out",
        }
    }

    /// The server as `host:port`.
    pub fn server(&self) -> &str {
        &self.server
    }

    /// The cause in a few lowercase words, such as `connection refused`.
    pub fn reason(&self) -> &'static str {
        self.reason
    }

    /// The same failure with its server text passed through `redact`.
    pub(crate) fn masked(self, redact: impl Fn(&str) -> String) -> ReachFailure {
        ReachFailure {
            server: redact(&self.server),
            ..self
        }
    }
}

impl std::fmt::Display for ReachFailure {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "Couldn't reach {}: {}", self.server, self.reason)
    }
}

impl ExecError {
    /// The short line for a connect failure or a timeout; `None` for every other error.
    pub fn reach_failure(&self) -> Option<ReachFailure> {
        match self {
            ExecError::Connect { url, cause, .. } => Some(ReachFailure::new(url, *cause)),
            ExecError::Timeout { url, .. } => Some(ReachFailure::timed_out(url)),
            _ => None,
        }
    }

    /// For a send that went out but got no whole response (refused, DNS, TLS, other connect
    /// failures, a timeout, or a connection dropped before or during the body), the hop's URL
    /// and a short reason.
    pub fn send_failure(&self) -> Option<(&str, &'static str)> {
        match self {
            // The title is the cause's fixed name, so it never carries a value from the request.
            ExecError::Connect { url, cause, .. } => {
                Some((url, ConnectHint::new(url, *cause).title))
            }
            ExecError::Timeout { url, .. } => Some((url, "Timed out")),
            ExecError::Transport { url, .. } | ExecError::BodyCut { url, .. } => {
                Some((url, "Connection dropped"))
            }
            _ => None,
        }
    }

    /// The hint for a connect failure; `None` for every other error.
    pub fn connect_hint(&self) -> Option<ConnectHint> {
        match self {
            ExecError::Connect { url, cause, .. } => Some(ConnectHint::new(url, *cause)),
            _ => None,
        }
    }

    /// The cause of a connect failure; `None` for every other error.
    pub fn connect_cause(&self) -> Option<ConnectCause> {
        match self {
            ExecError::Connect { cause, .. } => Some(*cause),
            _ => None,
        }
    }

    /// The start of [`ExecError::hinted_line`] up to the end of the sentence, where a front end
    /// may add advice of its own before the transport detail; `None` unless a connect failure.
    pub fn hinted_prefix(&self) -> Option<String> {
        match self {
            ExecError::Connect { url, cause, .. } => {
                Some(format!("{url}: {}", ConnectHint::new(url, *cause).text()))
            }
            _ => None,
        }
    }

    /// A connect failure as one line with its hint and transport detail; `None` otherwise.
    pub fn hinted_line(&self) -> Option<String> {
        match self {
            ExecError::Connect {
                url,
                message,
                cause,
                ..
            } => Some(ConnectHint::new(url, *cause).line(url, message)),
            _ => None,
        }
    }
}

impl RunError {
    /// [`ExecError::send_failure`] of the request's own send; `None` for any other error.
    pub fn send_failure(&self) -> Option<(&str, &'static str)> {
        match self {
            RunError::Exec(e) => e.send_failure(),
            _ => None,
        }
    }

    /// The hint for a failed request whose cause was a connect failure, also inside an OAuth2
    /// token fetch; `None` otherwise.
    pub fn connect_hint(&self) -> Option<ConnectHint> {
        self.exec_error().and_then(ExecError::connect_hint)
    }

    /// The error as one line: the hinted line for a connect failure, else its `Display` text.
    pub fn hinted_line(&self) -> String {
        self.exec_error()
            .and_then(ExecError::hinted_line)
            .unwrap_or_else(|| self.to_string())
    }

    /// [`ExecError::connect_cause`] of the underlying error.
    pub fn connect_cause(&self) -> Option<ConnectCause> {
        self.exec_error().and_then(ExecError::connect_cause)
    }

    /// [`ExecError::hinted_prefix`] of the underlying error.
    pub fn hinted_prefix(&self) -> Option<String> {
        self.exec_error().and_then(ExecError::hinted_prefix)
    }

    fn exec_error(&self) -> Option<&ExecError> {
        match self {
            RunError::Exec(e) | RunError::OAuth2(crate::OAuth2Error::Exec(e)) => Some(e),
            _ => None,
        }
    }
}

// The URL's host, or the URL text when it has none.
fn host(url: &str) -> String {
    url::Url::parse(url)
        .ok()
        .and_then(|u| u.host_str().map(str::to_owned))
        .or_else(|| masked_server(url).map(|(host, _)| host.to_owned()))
        .unwrap_or_else(|| url.to_owned())
}

// "host:port" with the scheme's default port filled in, or the URL text.
fn host_port(url: &str) -> String {
    url::Url::parse(url)
        .ok()
        .and_then(|u| Some(format!("{}:{}", u.host_str()?, u.port_or_known_default()?)))
        .or_else(|| {
            let (host, port) = masked_server(url)?;
            let scheme = url.split_once(':')?.0;
            let port = port.map(str::to_owned).or_else(|| {
                let plain = url::Url::parse(&format!("{scheme}://h")).ok()?;
                plain.port_or_known_default().map(|p| p.to_string())
            });
            Some(port.map_or_else(|| host.to_owned(), |port| format!("{host}:{port}")))
        })
        .unwrap_or_else(|| url.to_owned())
}

// The host and port of a URL whose server holds a mask, which no URL parser reads.
fn masked_server(url: &str) -> Option<(&str, Option<&str>)> {
    let authority = &url[crate::encode_url::authority_span(url)?];
    let server = authority.rsplit_once('@').map_or(authority, |(_, s)| s);
    if !server.contains(REDACTED) {
        return None;
    }
    Some(match server.rsplit_once(':') {
        Some((host, port)) if port.ends_with(REDACTED) || port.parse::<u16>().is_ok() => {
            (host, Some(port))
        }
        _ => (server, None),
    })
}
