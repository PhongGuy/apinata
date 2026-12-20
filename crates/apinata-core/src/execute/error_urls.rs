//! The URLs a send's errors name, with the request's secrets masked.

use std::sync::OnceLock;

use crate::resolve::{ResolvedRequest, redact_url};
use crate::session_log::Redactor;

/// Writes a send's URLs into its errors: the userinfo and query values hidden, and no secret
/// left in pieces by that cut.
#[derive(Default)]
pub(crate) struct ErrorUrls {
    values: Vec<String>,
    mask: OnceLock<Redactor>,
}

impl ErrorUrls {
    /// The mask of what `req` substituted, its auth's credentials and what was derived from
    /// them, which a redirect may echo in its `Location`.
    pub(crate) fn of(req: &ResolvedRequest) -> ErrorUrls {
        let mut values = req.sensitive_values().to_vec();
        values.extend_from_slice(req.auth_secrets());
        values.extend_from_slice(req.derived());
        ErrorUrls {
            values,
            mask: OnceLock::new(),
        }
    }

    /// `url` for an error that is masked again where it is shown, as a result row's is: a
    /// secret the cut would split is masked whole, and any other stays for that mask.
    pub(crate) fn show(&self, url: &str) -> String {
        match self.mask() {
            Some(mask) => mask.cut_url_unsplit(url),
            None => redact_url(url),
        }
    }

    /// `url` for an error handed to the caller as it is, as a session's is: every secret
    /// outside the host masked, since the caller names the server from the URL.
    pub(crate) fn show_masked(&self, url: &str) -> String {
        match self.mask() {
            Some(mask) => mask.cut_url_keeping_host(url),
            None => redact_url(url),
        }
    }

    // Built on the first error only, as most sends never name a URL in one.
    fn mask(&self) -> Option<&Redactor> {
        (!self.values.is_empty()).then(|| self.mask.get_or_init(|| Redactor::new(&self.values)))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn urls(values: &[&str]) -> ErrorUrls {
        ErrorUrls {
            values: values.iter().map(|v| (*v).to_owned()).collect(),
            mask: OnceLock::new(),
        }
    }

    #[test]
    fn a_secret_holding_query_delimiters_leaves_no_piece() {
        let shown = urls(&["aa&bb=cc"]).show("http://h.test/x?aa&bb=cc=aa&bb=cc");
        assert_eq!(shown, "http://h.test/x?[redacted]");
    }

    #[test]
    fn a_form_encoded_query_name_stays_whole_or_is_masked() {
        let url = "http://h.test/x?a+b%26c=v";
        assert_eq!(
            urls(&["a b&c"]).show(url),
            "http://h.test/x?a+b%26c=<redacted>"
        );
        let shown = urls(&["a b&c"]).show_masked(url);
        assert_eq!(shown, "http://h.test/x?[redacted]=<redacted>");
    }

    #[test]
    fn a_whole_secret_outside_the_cut_parts_is_left_for_the_later_mask() {
        let url = "http://h.test/api/s3%20cr/et/items?page=2";
        let shown = urls(&["s3 cr/et"]).show(url);
        assert_eq!(shown, "http://h.test/api/s3%20cr/et/items?page=<redacted>");
        let shown = urls(&["s3 cr/et"]).show_masked(url);
        assert_eq!(shown, "http://h.test/api/[redacted]/items?page=<redacted>");
    }

    #[test]
    fn a_secret_that_ends_the_path_or_the_query_is_masked_whole() {
        let masked = urls(&["p1#q2?r3=s4&t5"]);
        let shown = masked.show("http://h.test/p1#q2?r3=s4&t5");
        assert_eq!(shown, "http://h.test/[redacted]");
        let shown = masked.show("http://h.test/x?k=p1#q2?r3=s4&t5&n=1");
        assert!(!shown.contains("q2") && !shown.contains("t5"), "{shown}");
    }

    #[test]
    fn without_secrets_the_url_is_only_cut() {
        let shown = ErrorUrls::default().show("http://u:p@h.test/a?k=v");
        assert_eq!(shown, "http://<redacted>@h.test/a?k=<redacted>");
    }

    #[test]
    fn an_empty_query_value_is_cut_with_and_without_secrets() {
        let url = "http://h.test/a?k=&n=1";
        let want = "http://h.test/a?k=<redacted>&n=<redacted>";
        assert_eq!(ErrorUrls::default().show(url), want);
        assert_eq!(urls(&["zz-absent"]).show(url), want);
    }

    // A delimiter that is itself a secret is masked where it stands and still ends its part.
    #[test]
    fn a_secret_that_is_a_delimiter_keeps_the_cut() {
        for delimiter in ["?", "=", "&", "@", "#", ":", "/"] {
            let shown = urls(&[delimiter]).show("http://u:pw@h.test/a?key=v1&n=v2#frag");
            for hidden in ["pw", "v1", "v2"] {
                assert!(!shown.contains(hidden), "{delimiter}: {shown}");
            }
        }
    }

    // A value under four characters is matched as written and in its common encodings only.
    // Here neither it nor a common word or the host takes any text outside the cut parts.
    #[test]
    fn a_short_or_ordinary_secret_takes_nothing_outside_the_cut_parts() {
        let url = "http://api.test:8080/api/items/42?page=2&error=none#top";
        for secret in [
            "4", "ap", "api", "error", "api.test", "items", "http", "8080", "top",
        ] {
            let shown = urls(&[secret]).show(url);
            let Some(query) = shown.strip_prefix("http://api.test:8080/api/items/42?") else {
                panic!("{secret}: {shown}");
            };
            assert!(query.ends_with("#top"), "{secret}: {shown}");
            assert_eq!(shown.matches("<redacted>").count(), 2, "{secret}: {shown}");
        }
        assert_eq!(
            urls(&["error"]).show(url),
            "http://api.test:8080/api/items/42?page=<redacted>&error=<redacted>#top"
        );
        assert_eq!(
            urls(&["none"]).show(url),
            "http://api.test:8080/api/items/42?page=<redacted>&error=[redacted]#top"
        );
    }

    // A session's error takes what the value mask takes, and keeps the server for its reader.
    #[test]
    fn a_session_url_masks_what_the_value_mask_does_outside_the_host() {
        let (server, rest) = ("http://api.test:8080", "/api/items/42");
        for secret in ["4", "ap", "api", "api.test", "items", "8080", "zz"] {
            let values = [secret];
            let shown = urls(&values).show_masked(&format!("{server}{rest}?page=2"));
            let masked = Redactor::new(&values).redact(rest);
            assert_eq!(
                shown,
                format!("{server}{masked}?page=<redacted>"),
                "{secret}"
            );
        }
    }
}
