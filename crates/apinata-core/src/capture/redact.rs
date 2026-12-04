//! Name-based redaction of a captured exchange: credentials are removed by the names the HAR
//! importer already treats as secret, before anything is stored or written.

use crate::export::HarExchange;
use crate::import::har::secret_names::{is_field, is_header, is_query};
use mime::Mime;
use percent_encoding::percent_decode_str;
use serde_json::Value;

pub(crate) const REDACTED: &str = "[redacted]";

/// The side of an exchange a body belongs to.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Side {
    Request,
    Response,
}

/// `x` redacted by name. Bodies must already be decoded. A JSON or form body that does not
/// parse, and any multipart body, becomes size only.
pub(crate) fn redact(mut x: HarExchange) -> HarExchange {
    x.url = redact_url(&x.url);
    for list in [&mut x.request_headers, &mut x.response_headers] {
        for (name, value) in list.iter_mut() {
            *value = redact_header(name, value);
        }
    }
    for side in [Side::Request, Side::Response] {
        redact_body(&mut x, side);
    }
    x
}

/// Clears one side's body, keeps `*_size` when set (else the body length), and notes
/// "The request body (N bytes) is not recorded: <reason>." ("response" for that side).
pub(crate) fn size_only(x: &mut HarExchange, side: Side, reason: &str) {
    let (body, size, word) = match side {
        Side::Request => (&mut x.request_body, &mut x.request_size, "request"),
        Side::Response => (&mut x.response_body, &mut x.response_size, "response"),
    };
    let len = *size.get_or_insert(body.len() as u64);
    body.clear();
    x.notes.push(format!(
        "The {word} body ({len} bytes) is not recorded: {reason}."
    ));
}

fn redact_url(url: &str) -> String {
    let url = crate::redact_url_userinfo(url);
    let (rest, fragment) = match url.split_once('#') {
        Some((rest, fragment)) => (rest, Some(fragment)),
        None => (url.as_str(), None),
    };
    let mut out = match rest.split_once('?') {
        Some((base, query)) => format!("{base}?{}", redact_pairs(query, is_query)),
        None => rest.to_owned(),
    };
    if let Some(fragment) = fragment {
        out.push('#');
        out.push_str(fragment);
    }
    out
}

// Pairs are `&`-separated; the name is decoded (plus as space, then percent) only to be
// matched, so the raw spelling survives. Empty values and valueless pairs stay as they are.
fn redact_pairs(text: &str, is_credential: fn(&str) -> bool) -> String {
    text.split('&')
        .map(|pair| match pair.split_once('=') {
            Some((name, value)) if !value.is_empty() && is_credential(&decode_name(name)) => {
                format!("{name}={REDACTED}")
            }
            _ => pair.to_owned(),
        })
        .collect::<Vec<_>>()
        .join("&")
}

fn decode_name(name: &str) -> String {
    percent_decode_str(&name.replace('+', " "))
        .decode_utf8_lossy()
        .into_owned()
}

fn redact_header(name: &str, value: &str) -> String {
    let is = |n: &str| name.eq_ignore_ascii_case(n);
    if is("authorization") || is("proxy-authorization") {
        // Keep the scheme word so the capture still shows what kind of credential was sent.
        match value.trim().split_once(char::is_whitespace) {
            Some((scheme, _)) => format!("{scheme} {REDACTED}"),
            None => REDACTED.to_owned(),
        }
    } else if is("cookie") {
        value
            .split(';')
            .map(|pair| match pair.split_once('=') {
                Some((cookie, _)) => format!("{}={REDACTED}", cookie.trim()),
                None => REDACTED.to_owned(),
            })
            .collect::<Vec<_>>()
            .join("; ")
    } else if is("referer") {
        redact_url(value)
    } else if is("set-cookie") || is("location") || is("content-location") || is("refresh") {
        crate::mask_response_header(name, value)
    } else if is_header(name) || crate::is_credential_header(name) {
        REDACTED.to_owned()
    } else {
        value.to_owned()
    }
}

fn redact_body(x: &mut HarExchange, side: Side) {
    let (headers, body) = match side {
        Side::Request => (&x.request_headers, &x.request_body),
        Side::Response => (&x.response_headers, &x.response_body),
    };
    if body.is_empty() {
        return;
    }
    let mime = headers
        .iter()
        .find(|(n, _)| n.eq_ignore_ascii_case("content-type"))
        .and_then(|(_, v)| v.parse::<Mime>().ok());
    let Some(mime) = mime else { return };
    let is_json = mime.subtype() == mime::JSON || mime.suffix() == Some(mime::JSON);
    let is_form = mime.type_() == mime::APPLICATION && mime.subtype() == mime::WWW_FORM_URLENCODED;
    let redacted = if mime.type_() == mime::MULTIPART {
        return size_only(x, side, "it is a multipart body");
    } else if is_json {
        serde_json::from_slice::<Value>(body).ok().map(|mut v| {
            redact_json(&mut v);
            serde_json::to_vec(&v).unwrap_or_default()
        })
    } else if is_form {
        std::str::from_utf8(body)
            .ok()
            .map(|t| redact_pairs(t, is_field).into_bytes())
    } else {
        return;
    };
    match (redacted, side) {
        (Some(bytes), Side::Request) => x.request_body = bytes,
        (Some(bytes), Side::Response) => x.response_body = bytes,
        (None, _) => size_only(x, side, "it could not be parsed to redact its credentials"),
    }
}

fn redact_json(value: &mut Value) {
    match value {
        Value::Object(map) => {
            for (key, member) in map.iter_mut() {
                if is_field(key) {
                    *member = Value::String(REDACTED.to_owned());
                } else {
                    redact_json(member);
                }
            }
        }
        Value::Array(items) => items.iter_mut().for_each(redact_json),
        _ => {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::export::har_log;
    use serde_json::{Value, json};

    const T: &str = "S3cr3t-T0ken-value";

    fn header(list: &[(String, String)], name: &str) -> String {
        list.iter()
            .find(|(n, _)| n.eq_ignore_ascii_case(name))
            .map(|(_, v)| v.clone())
            .unwrap_or_default()
    }

    fn captured() -> HarExchange {
        let mut x = HarExchange::new(
            "POST",
            format!(
                "https://user:{T}@api.test/v1?access_token={T}&page=2&X-Amz-Signature={T}&key={T}"
            ),
        );
        x.request_headers = vec![
            ("Authorization".into(), format!("Bearer {T}")),
            ("Proxy-Authorization".into(), format!("Basic {T}")),
            ("Cookie".into(), format!("sid={T}; theme=dark")),
            ("X-Api-Key".into(), T.into()),
            (
                "Referer".into(),
                format!("https://app.test/cb?code=1&token={T}"),
            ),
            ("Content-Type".into(), "application/json".into()),
            ("Accept".into(), "application/json".into()),
        ];
        x.request_body = format!(
            r#"{{"user":"ann","password":"{T}","key":"kept","nested":{{"refresh_token":"{T}"}},"list":[{{"client_secret":"{T}"}}]}}"#
        )
        .into_bytes();
        x.status = 200;
        x.response_headers = vec![
            ("Set-Cookie".into(), format!("sid={T}; Path=/; HttpOnly")),
            (
                "Content-Type".into(),
                "application/vnd.api+json; charset=utf-8".into(),
            ),
            ("Location".into(), format!("https://u:{T}@api.test/next")),
        ];
        x.response_body = format!(r#"{{"access_token":"{T}","id":7}}"#).into_bytes();
        x
    }

    fn with_body(content_type: &str, body: &str) -> HarExchange {
        let mut x = HarExchange::new("POST", "http://api.test/");
        x.request_headers = vec![("Content-Type".into(), content_type.into())];
        x.request_body = body.as_bytes().to_vec();
        x
    }

    #[test]
    fn no_token_survives_anywhere_in_the_har() {
        let text = har_log(&[redact(captured())]);
        assert!(!text.contains(T), "{text}");
    }

    #[test]
    fn the_url_loses_userinfo_and_credential_query_values() {
        let x = redact(captured());
        assert_eq!(
            x.url,
            "https://api.test/v1?access_token=[redacted]&page=2&X-Amz-Signature=[redacted]&key=[redacted]",
            "url"
        );
    }

    #[test]
    fn credential_headers_keep_their_shape() {
        let x = redact(captured());
        let req = |n: &str| header(&x.request_headers, n);
        assert_eq!(req("Authorization"), "Bearer [redacted]", "scheme kept");
        assert_eq!(
            req("Proxy-Authorization"),
            "Basic [redacted]",
            "scheme kept"
        );
        assert_eq!(
            req("Cookie"),
            "sid=[redacted]; theme=[redacted]",
            "names kept"
        );
        assert_eq!(req("X-Api-Key"), "[redacted]", "vendor key");
        assert_eq!(
            req("Referer"),
            "https://app.test/cb?code=1&token=[redacted]",
            "referer query"
        );
        assert_eq!(req("Accept"), "application/json", "others untouched");
        assert_eq!(
            header(&x.response_headers, "Set-Cookie"),
            "sid=[redacted]",
            "cookie name only"
        );
        assert!(
            !header(&x.response_headers, "Location").contains(T),
            "location userinfo"
        );
        let mut bare = HarExchange::new("GET", "http://api.test/");
        bare.request_headers = vec![("Authorization".into(), T.into())];
        assert_eq!(
            header(&redact(bare).request_headers, "authorization"),
            "[redacted]",
            "no scheme"
        );
    }

    #[test]
    fn json_fields_are_redacted_at_any_depth_but_query_only_names_are_not() {
        let x = redact(captured());
        let body: Value = serde_json::from_slice(&x.request_body).unwrap();
        let want = json!({"user":"ann","password":"[redacted]","key":"kept",
            "nested":{"refresh_token":"[redacted]"},"list":[{"client_secret":"[redacted]"}]});
        assert_eq!(body, want, "request");
        let body: Value = serde_json::from_slice(&x.response_body).unwrap();
        assert_eq!(
            body,
            json!({"access_token":"[redacted]","id":7}),
            "+json response"
        );
    }

    #[test]
    fn form_fields_are_redacted_by_their_decoded_leaf_name() {
        let body = format!("user=ann&pass%77ord={T}&token%5B%5D={T}&key=kept");
        let x = redact(with_body(
            "application/x-www-form-urlencoded; charset=utf-8",
            &body,
        ));
        assert_eq!(
            String::from_utf8(x.request_body).unwrap(),
            "user=ann&pass%77ord=[redacted]&token%5B%5D=[redacted]&key=kept",
            "form"
        );
    }

    #[test]
    fn unparsable_json_and_multipart_bodies_are_recorded_as_their_size() {
        let json = format!("{{\"password\":\"{T}\"");
        let multipart = format!(
            "--b\r\nContent-Disposition: form-data; name=\"password\"\r\n\r\n{T}\r\n--b--\r\n"
        );
        for (kind, body) in [
            ("application/json", json),
            ("multipart/form-data; boundary=b", multipart),
        ] {
            let len = body.len() as u64;
            let x = redact(with_body(kind, &body));
            assert!(x.request_body.is_empty(), "{kind}");
            assert_eq!(x.request_size, Some(len), "{kind}");
            assert!(
                x.notes.iter().any(|n| n.contains("not recorded")),
                "{kind}: {:?}",
                x.notes
            );
        }
    }

    #[test]
    fn other_text_bodies_are_kept_as_they_are() {
        let x = redact(with_body("text/plain", "password=hunter2"));
        assert_eq!(x.request_body, b"password=hunter2", "text kept");
    }

    #[test]
    fn size_only_keeps_an_earlier_full_length() {
        let mut x = with_body("text/plain", "abc");
        x.request_size = Some(10);
        size_only(&mut x, Side::Request, "the capture reached its byte limit");
        assert!(x.request_body.is_empty(), "cleared");
        assert_eq!(x.request_size, Some(10), "full length kept");
        assert_eq!(
            x.notes,
            ["The request body (10 bytes) is not recorded: the capture reached its byte limit."],
            "note"
        );
    }
}
