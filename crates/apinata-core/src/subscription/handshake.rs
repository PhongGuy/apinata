//! The client side of the WebSocket opening handshake (RFC 6455 section 4.1).

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use reqwest::header::HeaderMap;
use sha1::Digest as _;
use url::Url;

use crate::resolve::redact_url;

/// The subprotocols offered, preferred first.
pub(crate) const OFFER: &str = "graphql-transport-ws, graphql-ws";

/// 16 OS-random bytes, base64 (24 characters); None when the OS generator fails.
pub(crate) fn new_key() -> Option<String> {
    use rand::{TryRngCore, rngs::OsRng};
    let mut bytes = [0u8; 16];
    OsRng.try_fill_bytes(&mut bytes).ok()?;
    Some(STANDARD.encode(bytes))
}

/// Upgrade: websocket, Connection: Upgrade, Sec-WebSocket-Key, Sec-WebSocket-Version: 13.
/// The subprotocol offer is not among them, since a user-set one replaces it.
pub(crate) fn upgrade_headers(key: &str) -> Vec<(String, String)> {
    [
        ("Upgrade", "websocket"),
        ("Connection", "Upgrade"),
        ("Sec-WebSocket-Key", key),
        ("Sec-WebSocket-Version", "13"),
    ]
    .into_iter()
    .map(|(n, v)| (n.to_owned(), v.to_owned()))
    .collect()
}

/// The handshake URL as messages name it: `ws` for `http`, `wss` for `https`, redacted.
pub(crate) fn ws_url(url: &Url) -> String {
    let text = url.as_str();
    let ws = match url.scheme() {
        "http" => format!("ws{}", &text[4..]),
        "https" => format!("wss{}", &text[5..]),
        _ => text.to_owned(),
    };
    redact_url(&ws)
}

/// RFC 6455's Sec-WebSocket-Accept for `key`: base64(SHA-1(key + 258EAFA5-E914-47DA-95CA-C5AB0DC85B11)).
pub(crate) fn accept_for(key: &str) -> String {
    const GUID: &str = "258EAFA5-E914-47DA-95CA-C5AB0DC85B11";
    STANDARD.encode(sha1::Sha1::digest(format!("{key}{GUID}").as_bytes()))
}

/// Every `Sec-WebSocket-Protocol` value in `headers`, split on commas, trimmed, empties dropped.
#[cfg_attr(not(test), expect(dead_code, reason = "the raw upgrade calls it"))]
pub(crate) fn offered(headers: &[(String, String)]) -> Vec<String> {
    headers
        .iter()
        .filter(|(name, _)| name.eq_ignore_ascii_case("sec-websocket-protocol"))
        .flat_map(|(_, value)| value.split(','))
        .map(str::trim)
        .filter(|name| !name.is_empty())
        .map(str::to_owned)
        .collect()
}

/// Neither handshake offers an extension, so any the server names is a refusal.
fn check_extensions(headers: &HeaderMap) -> Result<(), String> {
    match headers.get("sec-websocket-extensions") {
        Some(value) => Err(format!(
            "the server chose extension {:?}, which was not offered",
            String::from_utf8_lossy(value.as_bytes()).trim()
        )),
        None => Ok(()),
    }
}

/// Judges a raw upgrade's 101: the accept must match, no extension may be named, and the
/// chosen subprotocol must be one offered (none only when none was offered). Ok holds it.
#[cfg_attr(not(test), expect(dead_code, reason = "the raw upgrade calls it"))]
pub(crate) fn check_raw_reply(
    key: &str,
    offered: &[String],
    headers: &HeaderMap,
) -> Result<Option<String>, String> {
    let accept = headers
        .get("sec-websocket-accept")
        .and_then(|v| v.to_str().ok());
    if accept != Some(accept_for(key).as_str()) {
        return Err("Sec-WebSocket-Accept does not match".to_owned());
    }
    check_extensions(headers)?;
    let chosen = headers
        .get("sec-websocket-protocol")
        .map(|v| String::from_utf8_lossy(v.as_bytes()).trim().to_owned())
        .filter(|name| !name.is_empty());
    match chosen {
        Some(name) if offered.contains(&name) => Ok(Some(name)),
        Some(name) => Err(format!(
            "the server chose subprotocol {name:?}, which was not offered"
        )),
        None if offered.is_empty() => Ok(None),
        None => Err("the server chose no subprotocol".to_owned()),
    }
}

/// The GraphQL-over-WebSocket protocol a socket speaks, as the server's reply chose it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Codec {
    /// graphql-transport-ws (graphql-ws the library).
    TransportWs,
    /// Legacy graphql-ws (subscriptions-transport-ws).
    Legacy,
}

/// Judges a 101 reply's headers and names the codec it chose; Err holds the reason that
/// follows "failed: ".
pub(crate) fn check_reply(key: &str, headers: &HeaderMap) -> Result<Codec, String> {
    let accept = headers
        .get("sec-websocket-accept")
        .and_then(|v| v.to_str().ok());
    if accept != Some(accept_for(key).as_str()) {
        return Err("Sec-WebSocket-Accept does not match".to_owned());
    }
    check_extensions(headers)?;
    match headers
        .get("sec-websocket-protocol")
        .map(|v| String::from_utf8_lossy(v.as_bytes()).trim().to_owned())
        .as_deref()
    {
        Some("graphql-transport-ws") => Ok(Codec::TransportWs),
        Some("graphql-ws") => Ok(Codec::Legacy),
        None | Some("") => Err("the server chose no subprotocol".to_owned()),
        Some(other) => Err(format!("the server chose subprotocol {other:?}")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_key_is_24_base64_characters_and_fresh_each_time() {
        let (a, b) = (new_key().expect("key"), new_key().expect("key"));
        assert_eq!(
            (a.len(), STANDARD.decode(&a).expect("base64").len()),
            (24, 16)
        );
        assert_ne!(a, b);
    }

    #[test]
    fn the_accept_matches_rfc_6455s_example() {
        assert_eq!(
            super::accept_for("dGhlIHNhbXBsZSBub25jZQ=="),
            "s3pPLMBiTxaQ9kYGzzhZRbK+xOo="
        );
    }

    #[test]
    fn the_chosen_subprotocol_selects_the_codec() {
        let key = "dGhlIHNhbXBsZSBub25jZQ==";
        let reply = |protocol: Option<&str>| {
            let mut h = HeaderMap::new();
            h.insert(
                "sec-websocket-accept",
                accept_for(key).parse().expect("value"),
            );
            if let Some(p) = protocol {
                h.insert("sec-websocket-protocol", p.parse().expect("value"));
            }
            check_reply(key, &h)
        };
        assert_eq!(reply(Some("graphql-transport-ws")), Ok(Codec::TransportWs));
        assert_eq!(reply(Some("graphql-ws")), Ok(Codec::Legacy));
        assert_eq!(reply(Some(" graphql-ws ")), Ok(Codec::Legacy));
        assert_eq!(
            reply(Some("weird")),
            Err("the server chose subprotocol \"weird\"".to_owned())
        );
        assert_eq!(
            reply(None),
            Err("the server chose no subprotocol".to_owned())
        );
    }

    /// A 101's headers carrying the right accept for `key`, plus `rows`.
    fn reply_with(key: &str, rows: &[(&str, &str)]) -> HeaderMap {
        let mut h = HeaderMap::new();
        h.insert(
            "sec-websocket-accept",
            accept_for(key).parse().expect("value"),
        );
        for (name, value) in rows {
            h.append(
                reqwest::header::HeaderName::from_bytes(name.as_bytes()).expect("name"),
                value.parse().expect("value"),
            );
        }
        h
    }

    #[test]
    fn a_raw_reply_names_an_offered_subprotocol_or_none() {
        let key = "dGhlIHNhbXBsZSBub25jZQ==";
        let offered = vec!["chat".to_owned(), "superchat".to_owned()];
        let chose = |p: &str| reply_with(key, &[("sec-websocket-protocol", p)]);
        assert_eq!(
            check_raw_reply(key, &offered, &chose("superchat")),
            Ok(Some("superchat".to_owned()))
        );
        assert_eq!(check_raw_reply(key, &[], &reply_with(key, &[])), Ok(None));
        let unoffered = |p: &str| {
            Err(format!(
                "the server chose subprotocol \"{p}\", which was not offered"
            ))
        };
        assert_eq!(
            check_raw_reply(key, &offered, &chose("other")),
            unoffered("other")
        );
        assert_eq!(check_raw_reply(key, &[], &chose("chat")), unoffered("chat"));
        assert_eq!(
            check_raw_reply(key, &offered, &reply_with(key, &[])),
            Err("the server chose no subprotocol".to_owned())
        );
    }

    #[test]
    fn a_forged_accept_or_any_extension_is_refused() {
        let key = "dGhlIHNhbXBsZSBub25jZQ==";
        let mut forged = reply_with(key, &[]);
        forged.insert("sec-websocket-accept", "Zm9yZ2Vk".parse().expect("value"));
        assert_eq!(
            check_raw_reply(key, &[], &forged),
            Err("Sec-WebSocket-Accept does not match".to_owned())
        );
        let refusal = "the server chose extension \"permessage-deflate\", which was not offered";
        let deflate = reply_with(key, &[("sec-websocket-extensions", "permessage-deflate")]);
        assert_eq!(check_raw_reply(key, &[], &deflate), Err(refusal.to_owned()));
        let subscription = reply_with(
            key,
            &[
                ("sec-websocket-protocol", "graphql-ws"),
                ("sec-websocket-extensions", "permessage-deflate"),
            ],
        );
        assert_eq!(
            check_reply(key, &subscription).map(|_| ()),
            Err(refusal.to_owned())
        );
    }

    #[test]
    fn the_offer_is_every_protocol_header_split_on_commas() {
        let headers = vec![
            (
                "Sec-WebSocket-Protocol".to_owned(),
                "chat, superchat ,".to_owned(),
            ),
            ("x-other".to_owned(), "a, b".to_owned()),
            ("sec-websocket-protocol".to_owned(), "v2".to_owned()),
        ];
        assert_eq!(offered(&headers), vec!["chat", "superchat", "v2"]);
    }
}
