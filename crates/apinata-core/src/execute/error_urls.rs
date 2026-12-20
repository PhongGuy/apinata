//! The URLs a send's errors name, with the request's secrets masked.

use std::sync::OnceLock;

use crate::resolve::{ResolvedRequest, redact_url};
use crate::session_log::Redactor;

/// Writes a send's URLs into its errors: the request's secrets masked in the whole URL, and
/// its userinfo and query values hidden.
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

    /// `url` with every secret masked and its userinfo and query values hidden.
    pub(crate) fn show(&self, url: &str) -> String {
        if self.values.is_empty() {
            return redact_url(url);
        }
        // Built on the first error only, as most sends never name a URL in one.
        (self.mask.get_or_init(|| Redactor::new(&self.values))).cut_url(url)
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
    fn a_form_encoded_query_name_is_masked() {
        let shown = urls(&["a b&c"]).show("http://h.test/x?a+b%26c=v");
        assert_eq!(shown, "http://h.test/x?[redacted]=<redacted>");
    }

    #[test]
    fn a_path_segment_is_masked_and_plain_text_is_kept() {
        let shown = urls(&["s3 cr/et"]).show("http://h.test/api/s3%20cr/et/items?page=2");
        assert_eq!(shown, "http://h.test/api/[redacted]/items?page=<redacted>");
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

    // The mask here is the session log's: a value under four characters is matched as written
    // and in its common encodings only, wherever it stands, and nothing more is taken.
    #[test]
    fn a_short_or_ordinary_secret_takes_no_more_than_the_value_mask() {
        let url = "http://api.test:8080/api/items/42?page=2&error=none#top";
        for secret in [
            "4", "ap", "api", "error", "api.test", "items", "http", "8080",
        ] {
            let values = [secret];
            let masked = Redactor::new(&values).redact(url);
            let shown = urls(&values).show(url);
            // Outside the query values, which the cut hides whole, the two texts agree.
            let cut = |text: &str| text.split(['?', '#']).next().map(str::to_owned);
            assert_eq!(cut(&shown), cut(&masked), "{secret}");
            assert_eq!(
                shown.matches("[redacted]").count(),
                masked.matches("[redacted]").count(),
                "{secret}: {shown} against {masked}"
            );
            assert!(shown.ends_with("#top"), "{secret}: {shown}");
        }
    }

    #[test]
    fn a_short_secret_blanks_only_its_own_occurrences() {
        let url = "http://api.test:8080/api/items/42?page=2";
        assert_eq!(
            urls(&["api"]).show(url),
            "http://[redacted].test:8080/[redacted]/items/42?page=<redacted>"
        );
        assert_eq!(
            urls(&["items"]).show(url),
            "http://api.test:8080/api/[redacted]/42?page=<redacted>"
        );
        assert_eq!(
            urls(&["api.test"]).show(url),
            "http://[redacted]:8080/api/items/42?page=<redacted>"
        );
        assert_eq!(
            urls(&["zz"]).show(url),
            "http://api.test:8080/api/items/42?page=<redacted>"
        );
    }
}
