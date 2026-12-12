//! Error classification and the capped tally a load run keeps of its errors.
use crate::{ExecError, ItemPath, OAuth2Error, ResolveError, RunError};

/// Why a request of a load run got no usable reply.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum LoadErrorKind {
    /// The request was sent or tried but the connection or response failed.
    Transport,
    /// A variable could not be resolved.
    Resolve,
    /// A pre-request script failed.
    Script,
    /// An authentication step failed.
    Auth,
    /// The run's guard refused to send the request.
    Refused,
}

impl LoadErrorKind {
    /// `transport`, `resolve`, `script`, `auth` or `refused`.
    pub fn as_str(self) -> &'static str {
        match self {
            LoadErrorKind::Transport => "transport",
            LoadErrorKind::Resolve => "resolve",
            LoadErrorKind::Script => "script",
            LoadErrorKind::Auth => "auth",
            LoadErrorKind::Refused => "refused",
        }
    }
}

/// One kind of error and how often it happened.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct ErrorTally {
    /// `None` for the entry that folds every error past the cap.
    pub kind: Option<LoadErrorKind>,
    /// The redacted message; `OTHER_ERRORS` for the folded entry.
    pub message: String,
    /// How many times it happened.
    pub count: u64,
    /// The request that first raised it.
    pub first_item: ItemPath,
}

/// Distinct errors kept before later ones fold into one entry.
pub(crate) const MAX_TALLIES: usize = 32;
/// The message of the folded entry.
pub(crate) const OTHER_ERRORS: &str = "other errors";

/// Whether an exec error is the guard refusing the send rather than a failed send.
fn is_refusal(error: &ExecError) -> bool {
    match error {
        ExecError::HostNotAllowed { .. }
        | ExecError::ProxyNotAllowed { .. }
        | ExecError::PacNotAllowed { .. }
        | ExecError::CaptureListener { .. }
        | ExecError::SecretInHost { .. }
        | ExecError::SecretInProxy
        | ExecError::InsecureNotAllowed { .. }
        | ExecError::HostOverrideViaProxy { .. }
        | ExecError::FileOutsideCollection { .. }
        | ExecError::NetworkDeclined => true,
        ExecError::Client { .. }
        | ExecError::Ntlm { .. }
        | ExecError::InvalidRequest { .. }
        | ExecError::Timeout { .. }
        | ExecError::Connect { .. }
        | ExecError::Proxy { .. }
        | ExecError::Transport { .. }
        | ExecError::Handshake { .. }
        | ExecError::BodyCut { .. }
        | ExecError::File { .. }
        | ExecError::Cancelled
        | ExecError::Certificate { .. } => false,
    }
}

/// Sorts a run error into the coarse kind a load report counts.
pub(crate) fn classify(error: &RunError) -> LoadErrorKind {
    match error {
        RunError::Resolve(_) => LoadErrorKind::Resolve,
        RunError::Script { .. } => LoadErrorKind::Script,
        RunError::Refused { .. } => LoadErrorKind::Refused,
        RunError::Subscription { .. } | RunError::Grpc { .. } | RunError::Mcp { .. } => {
            LoadErrorKind::Transport
        }
        RunError::Exec(e) if is_refusal(e) => LoadErrorKind::Refused,
        RunError::Exec(ExecError::Ntlm { .. }) => LoadErrorKind::Auth,
        RunError::Exec(_) => LoadErrorKind::Transport,
        RunError::OAuth2(OAuth2Error::Resolve(_)) => LoadErrorKind::Resolve,
        RunError::OAuth2(OAuth2Error::Exec(e)) if is_refusal(e) => LoadErrorKind::Refused,
        RunError::OAuth2(_) => LoadErrorKind::Auth,
    }
}

/// The text a tally keys on: the error's message without the request URL, so one failure on
/// many paths is one tally. Host refusals keep their host.
pub(crate) fn tally_text(error: &RunError) -> String {
    match error {
        RunError::Exec(e) | RunError::OAuth2(OAuth2Error::Exec(e)) => exec_text(e),
        RunError::Resolve(ResolveError::InvalidUrl { .. })
        | RunError::OAuth2(OAuth2Error::Resolve(ResolveError::InvalidUrl { .. })) => {
            "the URL is not valid".to_owned()
        }
        other => other.to_string(),
    }
}

/// An exec error's Display text; the variants that lead with their URL drop it.
fn exec_text(error: &ExecError) -> String {
    let text = error.to_string();
    // Exhaustive on purpose: a new variant must decide whether it carries a URL.
    let url = match error {
        ExecError::Ntlm { url, .. }
        | ExecError::Timeout { url, .. }
        | ExecError::Connect { url, .. }
        | ExecError::Proxy { url, .. }
        | ExecError::Transport { url, .. }
        | ExecError::Handshake { url, .. }
        | ExecError::BodyCut { url, .. } => url,
        ExecError::HostNotAllowed { .. }
        | ExecError::ProxyNotAllowed { .. }
        | ExecError::PacNotAllowed { .. }
        | ExecError::CaptureListener { .. }
        | ExecError::SecretInHost { .. }
        | ExecError::SecretInProxy
        | ExecError::InsecureNotAllowed { .. }
        | ExecError::HostOverrideViaProxy { .. }
        | ExecError::FileOutsideCollection { .. }
        | ExecError::NetworkDeclined
        | ExecError::Client { .. }
        | ExecError::InvalidRequest { .. }
        | ExecError::File { .. }
        | ExecError::Cancelled
        | ExecError::Certificate { .. } => return text,
    };
    match text.strip_prefix(&format!("{url}: ")) {
        Some(rest) => rest.to_owned(),
        None => text,
    }
}

/// Errors counted by (kind, message), at most `MAX_TALLIES` distinct, the rest folded.
#[derive(Default)]
pub(crate) struct Tallies {
    entries: Vec<ErrorTally>,
    other: Option<ErrorTally>,
}

impl Tallies {
    /// Counts one error; a new key past the cap joins the folded entry.
    pub(crate) fn add(&mut self, kind: LoadErrorKind, message: &str, item: &ItemPath) {
        if let Some(entry) = self
            .entries
            .iter_mut()
            .find(|e| e.kind == Some(kind) && e.message == message)
        {
            entry.count += 1;
        } else if self.entries.len() < MAX_TALLIES {
            self.entries.push(ErrorTally {
                kind: Some(kind),
                message: message.to_owned(),
                count: 1,
                first_item: item.clone(),
            });
        } else {
            self.other
                .get_or_insert_with(|| ErrorTally {
                    kind: None,
                    message: OTHER_ERRORS.to_owned(),
                    count: 0,
                    first_item: item.clone(),
                })
                .count += 1;
        }
    }

    /// The tallies in first-seen order, the folded entry last.
    pub(crate) fn to_vec(&self) -> Vec<ErrorTally> {
        self.entries.iter().chain(&self.other).cloned().collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{ExecError, OAuth2Error, ResolveError, ScriptPhase};

    fn path(rel: &str) -> ItemPath {
        ItemPath::new(rel).unwrap()
    }

    fn transport() -> ExecError {
        ExecError::Transport {
            url: "http://127.0.0.1/".into(),
            message: "reset".into(),
        }
    }

    #[test]
    fn each_run_error_maps_to_its_kind() {
        let cyclic = || ResolveError::CyclicVariable { name: "a".into() };
        let cases = [
            (RunError::Exec(transport()), LoadErrorKind::Transport),
            (RunError::Resolve(cyclic()), LoadErrorKind::Resolve),
            (
                RunError::Script {
                    phase: ScriptPhase::PreRequest,
                    message: "boom".into(),
                },
                LoadErrorKind::Script,
            ),
            (
                RunError::Refused {
                    message: "no".into(),
                },
                LoadErrorKind::Refused,
            ),
            (
                RunError::Subscription {
                    message: "closed".into(),
                },
                LoadErrorKind::Transport,
            ),
            (
                RunError::OAuth2(OAuth2Error::InteractionRequired {
                    credentials_id: "c".into(),
                }),
                LoadErrorKind::Auth,
            ),
            (
                RunError::OAuth2(OAuth2Error::Resolve(cyclic())),
                LoadErrorKind::Resolve,
            ),
            (
                RunError::OAuth2(OAuth2Error::Exec(transport())),
                LoadErrorKind::Auth,
            ),
            (
                RunError::OAuth2(OAuth2Error::Exec(ExecError::HostNotAllowed {
                    hop: 0,
                    host: "remote.test".into(),
                    mapped_from: None,
                })),
                LoadErrorKind::Refused,
            ),
        ];
        for (error, kind) in cases {
            assert_eq!(classify(&error), kind, "{error:?}");
        }
    }

    #[test]
    fn every_guard_refusal_of_a_send_is_refused() {
        let refusals = [
            ExecError::HostNotAllowed {
                hop: 1,
                host: "remote.test".into(),
                mapped_from: None,
            },
            ExecError::ProxyNotAllowed {
                hop: 0,
                host: "a.test".into(),
                proxy: "p.test".into(),
            },
            ExecError::SecretInHost {
                host: "[redacted]".into(),
            },
            ExecError::SecretInProxy,
            ExecError::InsecureNotAllowed {
                hop: 0,
                host: "a.test".into(),
            },
            ExecError::HostOverrideViaProxy {
                hop: 0,
                host: "a.test".into(),
            },
            ExecError::FileOutsideCollection {
                path: "/etc/passwd".into(),
            },
            ExecError::NetworkDeclined,
        ];
        for refusal in refusals {
            assert_eq!(
                classify(&RunError::Exec(refusal.clone())),
                LoadErrorKind::Refused,
                "{refusal:?}"
            );
        }
        assert_eq!(
            classify(&RunError::Exec(ExecError::Cancelled)),
            LoadErrorKind::Transport
        );
    }

    #[test]
    fn kinds_have_stable_names() {
        let names = [
            LoadErrorKind::Transport,
            LoadErrorKind::Resolve,
            LoadErrorKind::Script,
            LoadErrorKind::Auth,
            LoadErrorKind::Refused,
        ]
        .map(LoadErrorKind::as_str);
        assert_eq!(names, ["transport", "resolve", "script", "auth", "refused"]);
    }

    #[test]
    fn equal_errors_share_one_tally_with_the_first_item() {
        let mut tallies = Tallies::default();
        tallies.add(LoadErrorKind::Transport, "reset", &path("a.yml"));
        tallies.add(LoadErrorKind::Transport, "reset", &path("b.yml"));
        tallies.add(LoadErrorKind::Script, "reset", &path("b.yml"));
        let list = tallies.to_vec();
        assert_eq!(list.len(), 2);
        assert_eq!(list[0].kind, Some(LoadErrorKind::Transport));
        assert_eq!((list[0].message.as_str(), list[0].count), ("reset", 2));
        assert_eq!(list[0].first_item, path("a.yml"));
        assert_eq!(
            (list[1].kind, list[1].count),
            (Some(LoadErrorKind::Script), 1)
        );
        assert_eq!(list[1].first_item, path("b.yml"));
    }

    #[test]
    fn errors_past_the_cap_fold_into_other_while_known_ones_keep_counting() {
        let mut tallies = Tallies::default();
        for i in 0..40 {
            let item = if i < MAX_TALLIES {
                path("a.yml")
            } else {
                path("b.yml")
            };
            tallies.add(LoadErrorKind::Transport, &format!("error {i}"), &item);
        }
        tallies.add(LoadErrorKind::Transport, "error 3", &path("c.yml"));
        tallies.add(LoadErrorKind::Transport, "error 39", &path("c.yml"));
        let list = tallies.to_vec();
        assert_eq!(list.len(), MAX_TALLIES + 1);
        assert_eq!(list[3].count, 2);
        let other = list.last().unwrap();
        assert_eq!(other.kind, None);
        assert_eq!(other.message, OTHER_ERRORS);
        assert_eq!(other.count, 9);
        assert_eq!(other.first_item, path("b.yml"));
    }

    fn url_bearing(url: &str) -> Vec<ExecError> {
        vec![
            ExecError::Ntlm {
                url: url.into(),
                cause: crate::NtlmCause::ChallengeUnusable,
                message: "bad challenge".into(),
            },
            ExecError::Timeout {
                url: url.into(),
                run_wide: None,
                limit: None,
            },
            ExecError::Connect {
                url: url.into(),
                message: "refused".into(),
                cause: crate::ConnectCause::Refused,
            },
            ExecError::Proxy {
                url: url.into(),
                proxy: "http://p.test:3128".into(),
                message: "407".into(),
            },
            ExecError::Transport {
                url: url.into(),
                message: "reset".into(),
            },
            ExecError::BodyCut {
                url: url.into(),
                cut: Box::new(crate::CutBody {
                    status: 200,
                    headers: Vec::new(),
                    received: 10,
                    expected: Some(100),
                }),
                message: "eof".into(),
            },
        ]
    }

    #[test]
    fn the_tally_text_is_the_display_text_minus_the_leading_url() {
        let url = "http://127.0.0.1:9/users/7?q=1";
        for e in url_bearing(url) {
            let text = tally_text(&RunError::Exec(e.clone()));
            assert_eq!(e.to_string(), format!("{url}: {text}"), "{e:?}");
            let nested = tally_text(&RunError::OAuth2(OAuth2Error::Exec(e.clone())));
            assert_eq!(nested, text, "{e:?}");
        }
    }

    #[test]
    fn a_timeout_is_just_timed_out() {
        let e = ExecError::Timeout {
            url: "http://h.test/x".into(),
            run_wide: None,
            limit: None,
        };
        assert_eq!(tally_text(&RunError::Exec(e)), "timed out");
    }

    #[test]
    fn an_invalid_url_names_no_url() {
        let bad = || ResolveError::InvalidUrl {
            url: "http://[bad/users/7".into(),
        };
        for e in [
            RunError::Resolve(bad()),
            RunError::OAuth2(OAuth2Error::Resolve(bad())),
        ] {
            assert_eq!(tally_text(&e), "the URL is not valid");
        }
    }

    #[test]
    fn other_errors_keep_their_display_text() {
        let script = RunError::Script {
            phase: ScriptPhase::PreRequest,
            message: "boom".into(),
        };
        assert_eq!(tally_text(&script), script.to_string());
        let refused = RunError::Exec(ExecError::HostNotAllowed {
            hop: 0,
            host: "remote.test".into(),
            mapped_from: None,
        });
        assert_eq!(
            tally_text(&refused),
            "host `remote.test` is not allowed (hop 0)"
        );
    }
}
