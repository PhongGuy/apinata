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

/// `x` redacted by name. Bodies must already be decoded. A JSON, form or JSON-lines body that
/// does not parse, and any multipart body, becomes size only.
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
    redact_url_pairs(&crate::redact_url_userinfo(url))
}

// The fragment gets the query's pass too, since an implicit-flow redirect carries its
// tokens there (`#access_token=...`), and a hash route (`#/callback?token=...`) carries a
// query of its own after its path; a plain anchor has no pairs and is kept.
fn redact_url_pairs(url: &str) -> String {
    let (rest, fragment) = match url.split_once('#') {
        Some((rest, fragment)) => (rest, Some(fragment)),
        None => (url, None),
    };
    let mut out = match rest.split_once('?') {
        Some((base, query)) => format!("{base}?{}", redact_pairs(query, is_query)),
        None => rest.to_owned(),
    };
    if let Some(fragment) = fragment {
        out.push('#');
        match fragment.split_once('?') {
            Some((route, query)) => {
                out.push_str(route);
                out.push('?');
                out.push_str(&redact_pairs(query, is_query));
            }
            None => out.push_str(&redact_pairs(fragment, is_query)),
        }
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
        redact_url_pairs(&crate::mask_response_header(name, value))
    } else if is_header(name) || crate::is_credential_header(name) || is("sec-websocket-protocol") {
        // Some APIs pass a bearer token as a WebSocket subprotocol.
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
    // Fail closed: a content type that is sent but cannot be read may still name JSON or a
    // form, so the body is not kept. With none at all, a body that parses as JSON is treated
    // as JSON.
    let content_type = headers
        .iter()
        .find(|(n, _)| n.eq_ignore_ascii_case("content-type"));
    let mime = match content_type.map(|(_, v)| v.parse::<Mime>()) {
        Some(Ok(mime)) => Some(mime),
        Some(Err(_)) => return size_only(x, side, "its content type could not be read"),
        None if serde_json::from_slice::<Value>(body).is_ok() => None,
        None => return,
    };
    let (is_json, is_form, is_multipart, is_ndjson, is_event_stream) = match &mime {
        Some(mime) => (
            mime.subtype() == mime::JSON || mime.suffix() == Some(mime::JSON),
            mime.type_() == mime::APPLICATION && mime.subtype() == mime::WWW_FORM_URLENCODED,
            mime.type_() == mime::MULTIPART,
            is_ndjson(mime),
            is_event_stream(mime),
        ),
        None => (true, false, false, false, false),
    };
    let redacted = if is_multipart {
        return size_only(x, side, "it is a multipart body");
    } else if is_ndjson {
        redact_lines(body, redact_ndjson_line)
    } else if is_event_stream {
        redact_lines(body, redact_event_line)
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

/// Whether `headers` name a content type that is redacted line by line (JSON lines or an
/// event stream), so a cut body can be kept up to its last complete line.
pub(crate) fn is_line_stream(headers: &[(String, String)]) -> bool {
    headers
        .iter()
        .find(|(n, _)| n.eq_ignore_ascii_case("content-type"))
        .and_then(|(_, v)| v.parse::<Mime>().ok())
        .is_some_and(|mime| is_ndjson(&mime) || is_event_stream(&mime))
}

fn is_ndjson(mime: &Mime) -> bool {
    mime.type_() == mime::APPLICATION && NDJSON_SUBTYPES.contains(&mime.subtype().as_str())
}

fn is_event_stream(mime: &Mime) -> bool {
    mime.type_() == mime::TEXT && mime.subtype() == mime::EVENT_STREAM
}

/// Subtypes of `application/` that carry one JSON value per line.
const NDJSON_SUBTYPES: [&str; 6] = [
    "x-ndjson",
    "ndjson",
    "jsonl",
    "x-jsonl",
    "jsonlines",
    "x-jsonlines",
];

// A streamed body is redacted line by line, so its framing survives; one line that cannot
// be redacted makes the whole body size only.
fn redact_lines(body: &[u8], line: fn(&str) -> Option<String>) -> Option<Vec<u8>> {
    let text = std::str::from_utf8(body).ok()?;
    let lines = text.split('\n').map(line).collect::<Option<Vec<_>>>()?;
    Some(lines.join("\n").into_bytes())
}

fn redact_ndjson_line(line: &str) -> Option<String> {
    if line.trim().is_empty() {
        return Some(line.to_owned());
    }
    redact_json_text(line)
}

// Only `data:` lines carry a payload; one that looks like JSON must parse to be kept, while
// plain text is kept as other text bodies are.
fn redact_event_line(line: &str) -> Option<String> {
    let Some(payload) = line.strip_prefix("data:") else {
        return Some(line.to_owned());
    };
    let (space, payload) = match payload.strip_prefix(' ') {
        Some(rest) => (" ", rest),
        None => ("", payload),
    };
    if !payload.trim_start().starts_with(['{', '[']) {
        return Some(line.to_owned());
    }
    redact_json_text(payload).map(|json| format!("data:{space}{json}"))
}

// One JSON text redacted and written back compact, keeping a trailing CR of a CRLF line.
fn redact_json_text(text: &str) -> Option<String> {
    let mut value = serde_json::from_str::<Value>(text).ok()?;
    redact_json(&mut value);
    let mut out = serde_json::to_string(&value).ok()?;
    if text.ends_with('\r') {
        out.push('\r');
    }
    Some(out)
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
    fn redirect_and_referer_urls_lose_credential_query_and_fragment_values() {
        let mut x = HarExchange::new("GET", "http://api.test/");
        x.request_headers = vec![(
            "Referer".into(),
            format!("https://app.test/cb#id_token={T}&state=s"),
        )];
        x.response_headers = vec![
            (
                "Location".into(),
                format!("https://app.test/cb?access_token={T}&state=s"),
            ),
            (
                "Content-Location".into(),
                format!("https://app.test/cb#access_token={T}&token_type=bearer"),
            ),
            (
                "Refresh".into(),
                format!("0; url=https://app.test/?token={T}"),
            ),
        ];
        let x = redact(x);
        let res = |n: &str| header(&x.response_headers, n);
        assert_eq!(
            header(&x.request_headers, "Referer"),
            "https://app.test/cb#id_token=[redacted]&state=s",
            "referer fragment"
        );
        assert_eq!(
            res("Location"),
            "https://app.test/cb?access_token=[redacted]&state=s",
            "location query"
        );
        assert_eq!(
            res("Content-Location"),
            "https://app.test/cb#access_token=[redacted]&token_type=bearer",
            "content-location fragment"
        );
        assert!(!res("Refresh").contains(T), "refresh: {}", res("Refresh"));

        let mut implicit = HarExchange::new("GET", "http://api.test/");
        implicit.status = 302;
        implicit.response_headers = vec![(
            "Location".into(),
            format!("https://app.test/cb#access_token={T}"),
        )];
        let text = har_log(&[redact(implicit)]);
        assert!(!text.contains(T), "redirectURL: {text}");
    }

    #[test]
    fn a_hash_route_loses_its_credential_query_values() {
        let mut x = HarExchange::new(
            "GET",
            format!("https://app.test/#/callback?access_token={T}&state=s"),
        );
        x.response_headers = vec![(
            "Location".into(),
            format!("https://app.test/#!/cb?id_token={T}&tab=2"),
        )];
        let x = redact(x);
        assert_eq!(
            x.url, "https://app.test/#/callback?access_token=[redacted]&state=s",
            "hash route"
        );
        assert_eq!(
            header(&x.response_headers, "Location"),
            "https://app.test/#!/cb?id_token=[redacted]&tab=2",
            "location hash route"
        );
    }

    #[test]
    fn a_hash_route_without_credentials_is_kept() {
        for url in [
            "https://app.test/#/users?page=2&sort=name",
            "https://app.test/#/docs/token-guide",
            "https://app.test/#section-2",
        ] {
            assert_eq!(redact(HarExchange::new("GET", url)).url, url, "{url}");
        }
    }

    #[test]
    fn ndjson_lines_lose_their_credential_fields() {
        for kind in ["application/x-ndjson", "application/jsonl; charset=utf-8"] {
            let body = format!("{{\"id\":1,\"token\":\"{T}\"}}\n\n{{\"id\":2,\"name\":\"ann\"}}\n");
            let x = redact(with_body(kind, &body));
            assert_eq!(
                String::from_utf8(x.request_body).unwrap(),
                "{\"id\":1,\"token\":\"[redacted]\"}\n\n{\"id\":2,\"name\":\"ann\"}\n",
                "{kind}"
            );
        }
    }

    #[test]
    fn an_ndjson_line_that_does_not_parse_records_the_body_as_its_size() {
        let body = format!("{{\"id\":1}}\n{{\"password\":\"{T}\"");
        let x = redact(with_body("application/x-ndjson", &body));
        assert!(x.request_body.is_empty(), "size only");
        assert_eq!(x.request_size, Some(body.len() as u64), "full length");
    }

    #[test]
    fn event_stream_data_lines_lose_their_credential_fields() {
        let body = format!(
            "event: login\ndata: {{\"access_token\":\"{T}\",\"id\":7}}\n\ndata:{{\"api_key\":\"{T}\"}}\nid: 3\ndata: plain text stays\n\n"
        );
        let x = redact(with_body("text/event-stream", &body));
        assert_eq!(
            String::from_utf8(x.request_body).unwrap(),
            "event: login\ndata: {\"access_token\":\"[redacted]\",\"id\":7}\n\ndata:{\"api_key\":\"[redacted]\"}\nid: 3\ndata: plain text stays\n\n",
            "event stream"
        );
    }

    #[test]
    fn an_event_stream_json_line_that_does_not_parse_records_the_body_as_its_size() {
        let body = format!("data: {{\"ok\":true}}\n\ndata: {{\"token\":\"{T}\"");
        let x = redact(with_body("text/event-stream", &body));
        assert!(x.request_body.is_empty(), "size only");
    }

    #[test]
    fn a_content_type_that_does_not_parse_records_the_body_as_its_size() {
        let body = format!(r#"{{"password":"{T}"}}"#);
        for kind in [
            "application/json ; charset=UTF-8",
            "application/json; charset",
            "",
        ] {
            let x = redact(with_body(kind, &body));
            assert!(x.request_body.is_empty(), "{kind:?}");
            assert_eq!(x.request_size, Some(body.len() as u64), "{kind:?}");
            assert!(
                x.notes.iter().any(|n| n.contains("not recorded")),
                "{kind:?}: {:?}",
                x.notes
            );
        }
    }

    #[test]
    fn a_body_without_a_content_type_is_redacted_as_json_when_it_parses() {
        let mut x = HarExchange::new("POST", "http://api.test/");
        x.request_body = format!(r#"{{"password":"{T}","id":7}}"#).into_bytes();
        x.response_body = b"password=hunter2".to_vec();
        let x = redact(x);
        let body: Value = serde_json::from_slice(&x.request_body).unwrap();
        assert_eq!(body, json!({"password":"[redacted]","id":7}), "json");
        assert_eq!(x.response_body, b"password=hunter2", "other text kept");
    }

    #[test]
    fn every_repeated_credential_header_is_redacted() {
        let mut x = HarExchange::new("GET", "http://api.test/");
        x.request_headers = vec![
            ("Authorization".into(), format!("Bearer {T}")),
            ("authorization".into(), format!("Basic {T}")),
            ("X-Api-Key".into(), T.into()),
            ("x-api-key".into(), T.into()),
        ];
        x.response_headers = vec![
            ("Set-Cookie".into(), format!("a={T}; Path=/")),
            ("set-cookie".into(), format!("b={T}")),
        ];
        let text = har_log(&[redact(x)]);
        assert!(!text.contains(T), "{text}");
    }

    #[test]
    fn a_nameless_set_cookie_is_hidden_whole() {
        for value in [format!("{T}; Path=/"), format!("={T}; HttpOnly")] {
            let mut x = HarExchange::new("GET", "http://api.test/");
            x.response_headers = vec![("Set-Cookie".into(), value.clone())];
            let x = redact(x);
            assert_eq!(
                header(&x.response_headers, "Set-Cookie"),
                REDACTED,
                "{value}"
            );
        }
    }

    #[test]
    fn a_websocket_subprotocol_is_redacted_on_both_sides() {
        let mut x = HarExchange::new("GET", "http://api.test/");
        x.request_headers = vec![("Sec-WebSocket-Protocol".into(), format!("bearer.{T}"))];
        x.response_headers = vec![("sec-websocket-protocol".into(), format!("bearer.{T}"))];
        let x = redact(x);
        assert_eq!(
            header(&x.request_headers, "sec-websocket-protocol"),
            REDACTED,
            "request"
        );
        assert_eq!(
            header(&x.response_headers, "sec-websocket-protocol"),
            REDACTED,
            "response"
        );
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
