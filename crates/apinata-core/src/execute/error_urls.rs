//! The URLs a send's errors name, with the request's secrets masked.

use std::sync::OnceLock;

use url::Url;

use super::ExecError;
use crate::network::ResolvedProxy;
use crate::resolve::{ResolvedRequest, redact_url};
use crate::secret_names::MIN_CHARS;
use crate::session_log::{REDACTED, Redactor};
use crate::url_mask::UrlMask;

/// Writes a send's URLs into its errors: every secret of the request masked, and the userinfo
/// and query values hidden. The server is kept unless a secret supplied it.
#[derive(Default)]
pub(crate) struct ErrorUrls {
    values: Hidden,
    mask: OnceLock<Redactor>,
}

/// What a send's error URLs hide: values wherever they stand, the parts `urls` finds a secret
/// in, and the custom proxy when a secret names it.
#[derive(Default)]
struct Hidden {
    texts: Vec<String>,
    urls: UrlMask,
    proxy: bool,
}

impl FromIterator<String> for Hidden {
    fn from_iter<I: IntoIterator<Item = String>>(texts: I) -> Hidden {
        Hidden {
            texts: texts.into_iter().collect(),
            ..Hidden::default()
        }
    }
}

impl ErrorUrls {
    /// The mask of what `req` substituted, its auth's credentials and what was derived from
    /// them, which a redirect may echo in its `Location`.
    pub(crate) fn of(req: &ResolvedRequest) -> ErrorUrls {
        let texts = (req.sensitive_values().iter())
            .chain(req.auth_secrets())
            .chain(req.derived());
        ErrorUrls {
            values: Hidden {
                texts: texts.cloned().collect(),
                urls: req.url_mask().clone(),
                proxy: req.network().hides_proxy(),
            },
            mask: OnceLock::new(),
        }
    }

    /// `url` as an error names it. The host and port stay as written unless a secret supplied
    /// them, since readers of the error name the server from its URL.
    pub(crate) fn show(&self, url: &str) -> String {
        if self.values.texts.is_empty() {
            return redact_url(url);
        }
        // Built on the first error only, as most sends never name a URL in one.
        let mask = self.mask.get_or_init(|| Redactor::new(&self.values.texts));
        let urls = &self.values.urls;
        mask.cut_url_hiding(url, urls.parts(url, true), &urls.host_pieces(url))
    }

    /// `message`, the cause of a failure at `url`, without a host that a secret supplied.
    pub(crate) fn without_server(&self, url: &Url, message: String) -> String {
        let (urls, text) = (&self.values.urls, url.as_str());
        let Some(host) = url.host_str() else {
            return message;
        };
        if urls.parts(text, true).host {
            return without(&message, host);
        }
        (urls.host_pieces(text).into_iter())
            .filter_map(|piece| host.get(piece))
            .fold(message, |message, piece| without(&message, piece))
    }

    /// `proxy` as an error names it.
    pub(crate) fn proxy(&self, proxy: &ResolvedProxy) -> String {
        match self.values.proxy {
            true => REDACTED.to_owned(),
            false => proxy.to_string(),
        }
    }

    /// `message`, the cause of a failure at `proxy`, without the host of one a secret names.
    pub(crate) fn without_proxy(&self, proxy: &ResolvedProxy, message: String) -> String {
        match self.values.proxy {
            true => without(&message, proxy.host()),
            false => message,
        }
    }
}

// A host too short to be told from other text is left, as every mask leaves one.
fn without(message: &str, host: &str) -> String {
    let host = host.trim_matches(['[', ']']);
    match host.chars().count() >= MIN_CHARS {
        true => message.replace(host, REDACTED),
        false => message.to_owned(),
    }
}

impl ExecError {
    /// The error's text for a script that sent or ran `req`. A script is trusted with the
    /// values of its request, so the request's own URL is named with only its userinfo and
    /// query values hidden; every other reader gets the masked `Display` text.
    pub(crate) fn script_text(&self, req: &ResolvedRequest) -> String {
        let text = self.to_string();
        let (ExecError::Ntlm { url, .. }
        | ExecError::Timeout { url, .. }
        | ExecError::Connect { url, .. }
        | ExecError::Proxy { url, .. }
        | ExecError::Transport { url, .. }
        | ExecError::BodyCut { url, .. }) = self
        else {
            return text;
        };
        // A later hop's URL is not the script's own, so it stays masked.
        match text.strip_prefix(url.as_str()) {
            Some(rest) if ErrorUrls::of(req).show(req.url()) == *url => {
                format!("{}{rest}", redact_url(req.url()))
            }
            _ => text,
        }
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

    // A cut part reads the same whether or not a secret stands in it, so the mark does not
    // tell which query value or userinfo holds one.
    #[test]
    fn a_secret_inside_a_cut_part_keeps_the_cut_mark() {
        let url = "http://u2:p2@h.test/a?page=2&q=v2x&k";
        let want = "http://<redacted>@h.test/a?page=<redacted>&q=<redacted>&<redacted>";
        for secret in ["2", "v2x", "p2", "u2:p2", "k"] {
            assert_eq!(urls(&[secret]).show(url), want, "{secret}");
        }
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

    // A value under four characters is matched as written and in its common encodings only,
    // so a short or ordinary secret takes what the value mask takes and nothing more.
    #[test]
    fn a_short_or_ordinary_secret_takes_no_more_than_the_value_mask() {
        let (server, rest) = ("://api.test:8080", "/api/items/42");
        for secret in [
            "4", "ap", "api", "api.test", "items", "8080", "error", "http", "top", "zz",
        ] {
            let values = [secret];
            let shown = urls(&values).show(&format!("http{server}{rest}?page=2&error=none#top"));
            let part = |text: &str| Redactor::new(&values).redact(text);
            let (scheme, path, name, end) = (part("http"), part(rest), part("error"), part("top"));
            let want = format!("{scheme}{server}{path}?page=<redacted>&{name}=<redacted>#{end}");
            assert_eq!(shown, want, "{secret}");
        }
        assert_eq!(
            urls(&["top"]).show("http://h.test/a#top"),
            "http://h.test/a#[redacted]"
        );
    }

    // A reader takes the server's name from the URL, so a secret host is left for it to mask.
    #[test]
    fn the_host_and_port_stay_as_written() {
        let shown = urls(&["api.test", "8080"]).show("http://api.test:8080/api.test/8080?k=v");
        assert_eq!(
            shown,
            "http://api.test:8080/[redacted]/[redacted]?k=<redacted>"
        );
    }
}
