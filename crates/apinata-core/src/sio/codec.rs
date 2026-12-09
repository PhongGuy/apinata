//! Engine.IO v4 and Socket.IO v5 text packet codec. Binary attachments are
//! never decoded here: callers only learn how many follow and how big they are.

use std::time::Duration;

use serde_json::Value;

/// Most binary attachments one packet may announce.
pub(crate) const MAX_ATTACHMENTS: usize = 64;
/// Largest single binary attachment the session accepts.
pub(crate) const MAX_ATTACHMENT_BYTES: usize = 16 << 20;

const MIN_PING: Duration = Duration::from_secs(1);
const MAX_PING: Duration = Duration::from_secs(5 * 60);

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct OpenInfo {
    pub(crate) sid: String,
    /// Clamped to [1 s, 5 min].
    pub(crate) ping_interval: Duration,
    /// Clamped to [1 s, 5 min].
    pub(crate) ping_timeout: Duration,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Eio<'a> {
    Open(OpenInfo),
    Close,
    Ping,
    Pong,
    Message(&'a str),
    Upgrade,
    Noop,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum CodecError {
    /// An unknown packet type; carries the type character.
    Unknown(String),
    /// Anything else that does not decode; says what.
    Malformed(String),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Kind {
    Connect,
    Disconnect,
    Event,
    Ack,
    ConnectError,
    BinaryEvent,
    BinaryAck,
}

#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Packet {
    pub(crate) kind: Kind,
    pub(crate) namespace: String,
    pub(crate) attachments: usize,
    pub(crate) id: Option<u64>,
    pub(crate) data: Option<Value>,
}

fn malformed(what: &str) -> CodecError {
    CodecError::Malformed(what.to_owned())
}

/// Reads one Engine.IO packet: a type digit then its payload.
pub(crate) fn decode_eio(text: &str) -> Result<Eio<'_>, CodecError> {
    let Some(first) = text.chars().next() else {
        return Err(malformed("empty engine packet"));
    };
    let rest = &text[first.len_utf8()..];
    match first {
        '0' => decode_open(rest),
        '1' => Ok(Eio::Close),
        '2' => Ok(Eio::Ping),
        '3' => Ok(Eio::Pong),
        '4' => Ok(Eio::Message(rest)),
        '5' => Ok(Eio::Upgrade),
        '6' => Ok(Eio::Noop),
        other => Err(CodecError::Unknown(other.to_string())),
    }
}

fn decode_open(json: &str) -> Result<Eio<'static>, CodecError> {
    let v: Value = serde_json::from_str(json)
        .map_err(|e| CodecError::Malformed(format!("open packet is not JSON: {e}")))?;
    let sid = v
        .get("sid")
        .and_then(Value::as_str)
        .ok_or_else(|| malformed("open packet has no sid"))?;
    // Timings are untrusted: clamp so a hostile server cannot spin or stall the watchdog.
    let timing = |key: &str| {
        v.get(key)
            .and_then(Value::as_u64)
            .map(|ms| Duration::from_millis(ms).clamp(MIN_PING, MAX_PING))
            .ok_or_else(|| CodecError::Malformed(format!("open packet has no valid {key}")))
    };
    Ok(Eio::Open(OpenInfo {
        sid: sid.to_owned(),
        ping_interval: timing("pingInterval")?,
        ping_timeout: timing("pingTimeout")?,
    }))
}

/// Splits a leading run of ASCII digits off `s`.
fn digits(s: &str) -> (&str, &str) {
    let end = s.bytes().take_while(u8::is_ascii_digit).count();
    s.split_at(end)
}

/// Reads one Socket.IO packet; `text` is a `Message` payload without the Engine.IO `4`.
pub(crate) fn decode_sio(text: &str) -> Result<Packet, CodecError> {
    let Some(first) = text.chars().next() else {
        return Err(malformed("empty packet"));
    };
    let kind = match first {
        '0' => Kind::Connect,
        '1' => Kind::Disconnect,
        '2' => Kind::Event,
        '3' => Kind::Ack,
        '4' => Kind::ConnectError,
        '5' => Kind::BinaryEvent,
        '6' => Kind::BinaryAck,
        other => return Err(CodecError::Unknown(other.to_string())),
    };
    let mut rest = &text[1..];

    let mut attachments = 0;
    if matches!(kind, Kind::BinaryEvent | Kind::BinaryAck) {
        // The count runs up to the first '-'; data or a namespace before it means none was given.
        let Some((count, after)) = rest
            .split_once('-')
            .filter(|(count, _)| !count.contains(['[', '{', '/', '"']))
        else {
            return Err(malformed("binary packet has no attachment count"));
        };
        if count.is_empty() || !count.bytes().all(|b| b.is_ascii_digit()) {
            return Err(malformed("binary packet has a bad attachment count"));
        }
        attachments = count
            .parse::<usize>()
            .ok()
            .filter(|n| *n <= MAX_ATTACHMENTS)
            .ok_or_else(|| malformed("too many binary attachments"))?;
        rest = after;
    }

    let mut namespace = "/".to_owned();
    if rest.starts_with('/') {
        let (ns, after) = rest.split_once(',').unwrap_or((rest, ""));
        namespace = ns.to_owned();
        rest = after;
    }

    let (id_text, rest) = digits(rest);
    let id = if id_text.is_empty() {
        None
    } else {
        Some(
            id_text
                .parse::<u64>()
                .map_err(|_| malformed("ack id out of range"))?,
        )
    };

    let data = if rest.is_empty() {
        None
    } else {
        Some(
            serde_json::from_str::<Value>(rest)
                .map_err(|e| CodecError::Malformed(format!("packet data is not JSON: {e}")))?,
        )
    };

    match kind {
        Kind::Event | Kind::BinaryEvent => match &data {
            Some(Value::Array(a)) if a.first().is_some_and(Value::is_string) => {}
            _ => {
                return Err(malformed(
                    "event data must be an array starting with a name",
                ));
            }
        },
        Kind::Ack | Kind::BinaryAck => {
            if id.is_none() || !matches!(data, Some(Value::Array(_))) {
                return Err(malformed("ack needs an id and an array"));
            }
        }
        Kind::Connect => {
            if !matches!(data, None | Some(Value::Object(_))) {
                return Err(malformed("connect data must be an object"));
            }
        }
        Kind::Disconnect | Kind::ConnectError => {}
    }
    Ok(Packet {
        kind,
        namespace,
        attachments,
        id,
        data,
    })
}

/// The namespace as it appears on the wire: nothing for the root, else `/ns,`.
fn ns_prefix(namespace: &str) -> String {
    if namespace == "/" {
        String::new()
    } else {
        format!("{namespace},")
    }
}

pub(crate) fn encode_connect(namespace: &str, auth: Option<&Value>) -> String {
    let data = auth.map(Value::to_string).unwrap_or_default();
    format!("40{}{data}", ns_prefix(namespace))
}

pub(crate) fn encode_disconnect(namespace: &str) -> String {
    format!("41{}", ns_prefix(namespace))
}

pub(crate) fn encode_event(
    namespace: &str,
    id: Option<u64>,
    event: &str,
    args: &[Value],
) -> String {
    let mut items = Vec::with_capacity(args.len() + 1);
    items.push(Value::String(event.to_owned()));
    items.extend_from_slice(args);
    let id = id.map(|i| i.to_string()).unwrap_or_default();
    format!("42{}{id}{}", ns_prefix(namespace), Value::Array(items))
}

/// Replaces every `{"_placeholder":true,"num":k}` with `{"_binary":true,"size":sizes[k]}`.
pub(crate) fn fill_placeholders(data: &mut Value, sizes: &[usize]) -> Result<(), CodecError> {
    match data {
        Value::Array(items) => items
            .iter_mut()
            .try_for_each(|v| fill_placeholders(v, sizes)),
        Value::Object(map) => {
            if map.get("_placeholder") == Some(&Value::Bool(true))
                && let Some(num) = map.get("num").and_then(Value::as_u64)
            {
                let size = usize::try_from(num)
                    .ok()
                    .and_then(|n| sizes.get(n))
                    .ok_or_else(|| malformed("placeholder points past the attachments"))?;
                *data = serde_json::json!({"_binary": true, "size": size});
                return Ok(());
            }
            map.values_mut()
                .try_for_each(|v| fill_placeholders(v, sizes))
        }
        _ => Ok(()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn engine_packets_decode_by_their_type_digit() {
        assert_eq!(decode_eio("1"), Ok(Eio::Close));
        assert_eq!(decode_eio("2"), Ok(Eio::Ping));
        assert_eq!(decode_eio("3"), Ok(Eio::Pong));
        assert_eq!(decode_eio("5"), Ok(Eio::Upgrade));
        assert_eq!(decode_eio("6"), Ok(Eio::Noop));
        assert_eq!(decode_eio("42[\"a\"]"), Ok(Eio::Message("2[\"a\"]")));
        assert_eq!(decode_eio("9"), Err(CodecError::Unknown("9".to_owned())));
        assert_eq!(decode_eio("x1"), Err(CodecError::Unknown("x".to_owned())));
        assert!(matches!(decode_eio(""), Err(CodecError::Malformed(_))));
    }

    #[test]
    fn the_open_packet_gives_the_sid_and_clamped_ping_timings() {
        let open = r#"0{"sid":"abc","upgrades":[],"pingInterval":25000,"pingTimeout":20000,"maxPayload":1000000}"#;
        let want = OpenInfo {
            sid: "abc".to_owned(),
            ping_interval: Duration::from_secs(25),
            ping_timeout: Duration::from_secs(20),
        };
        assert_eq!(decode_eio(open), Ok(Eio::Open(want)));
        let wild = r#"0{"sid":"abc","pingInterval":10,"pingTimeout":99999999}"#;
        let clamped = OpenInfo {
            sid: "abc".to_owned(),
            ping_interval: Duration::from_secs(1),
            ping_timeout: Duration::from_secs(300),
        };
        assert_eq!(decode_eio(wild), Ok(Eio::Open(clamped)));
        for bad in [
            r#"0{"pingInterval":1,"pingTimeout":1}"#,
            r#"0{"sid":"a","pingTimeout":1}"#,
            r#"0{"sid":"a","pingInterval":-1,"pingTimeout":1}"#,
            "0not json",
        ] {
            assert!(
                matches!(decode_eio(bad), Err(CodecError::Malformed(_))),
                "{bad}"
            );
        }
    }

    #[test]
    fn socketio_packets_split_into_namespace_id_and_data() {
        let p = decode_sio(r#"2/chat,12["msg",1]"#).expect("event");
        assert_eq!(
            (p.kind, p.namespace.as_str(), p.id, p.attachments),
            (Kind::Event, "/chat", Some(12), 0)
        );
        assert_eq!(p.data, Some(json!(["msg", 1])));
        let p = decode_sio(r#"2["msg"]"#).expect("root event");
        assert_eq!((p.namespace.as_str(), p.id), ("/", None));
        let p = decode_sio(r#"0{"sid":"x"}"#).expect("connect");
        assert_eq!((p.kind, p.data), (Kind::Connect, Some(json!({"sid": "x"}))));
        let p = decode_sio("0").expect("bare connect");
        assert_eq!(
            (p.kind, p.namespace.as_str(), p.data),
            (Kind::Connect, "/", None)
        );
        let p = decode_sio("1/chat,").expect("disconnect");
        assert_eq!((p.kind, p.namespace.as_str()), (Kind::Disconnect, "/chat"));
        assert_eq!(decode_sio("1/chat").expect("no comma").namespace, "/chat");
        let p = decode_sio("3/chat,7[1]").expect("ack");
        assert_eq!(
            (p.kind, p.id, p.data),
            (Kind::Ack, Some(7), Some(json!([1])))
        );
        let p = decode_sio(r#"4/chat,{"message":"no"}"#).expect("connect error");
        assert_eq!(p.kind, Kind::ConnectError);
        let two = r#"52-/chat,["b",{"_placeholder":true,"num":0},{"_placeholder":true,"num":1}]"#;
        let p = decode_sio(two).expect("binary event");
        assert_eq!((p.kind, p.attachments), (Kind::BinaryEvent, 2));
        let p = decode_sio(r#"61-/chat,3[{"_placeholder":true,"num":0}]"#).expect("binary ack");
        assert_eq!((p.kind, p.attachments, p.id), (Kind::BinaryAck, 1, Some(3)));
    }

    #[test]
    fn hostile_packets_are_malformed_and_unknown_types_are_named() {
        assert_eq!(
            decode_sio("7[]").map(|p| p.kind),
            Err(CodecError::Unknown("7".to_owned()))
        );
        for bad in [
            "",
            "2/chat,99999999999999999999[\"x\"]",
            "565-[\"x\"]",
            "599999999999999999999999-[\"x\"]",
            "5[\"x\"]",
            "2/chat,[1]",
            "2/chat,[]",
            "2/chat,{\"a\":1}",
            "2/chat,[\"x\"",
            "3/chat,[1]",
            "3/chat,1{}",
        ] {
            assert!(
                matches!(decode_sio(bad), Err(CodecError::Malformed(_))),
                "{bad:?}"
            );
        }
        assert!(
            decode_sio("564-[\"x\"]").is_ok(),
            "64 attachments is the limit, not over it"
        );
    }

    #[test]
    fn a_multibyte_first_character_is_an_unknown_packet() {
        for text in ["é", "é[]", "€1", "𝔸x"] {
            let first = text.chars().next().expect("a char").to_string();
            assert_eq!(decode_eio(text), Err(CodecError::Unknown(first.clone())));
            assert_eq!(
                decode_sio(text).map(|p| p.kind),
                Err(CodecError::Unknown(first))
            );
        }
    }

    #[test]
    fn attachment_counts_that_are_not_numbers_are_named_bad() {
        let reason = |text: &str| match decode_sio(text) {
            Err(CodecError::Malformed(m)) => m,
            other => panic!("{text:?}: {other:?}"),
        };
        for bad in [
            "5-[\"x\"]",
            "6-3[1]",
            "5a-[\"x\"]",
            "51a-[\"x\"]",
            "5 -[\"x\"]",
        ] {
            assert!(reason(bad).contains("bad attachment count"), "{bad:?}");
        }
        for over in ["565-[\"x\"]", "599999999999999999999999-[\"x\"]"] {
            assert!(reason(over).contains("too many"), "{over:?}");
        }
        assert!(reason("5[\"a-b\"]").contains("no attachment count"));
        // A zero count is a binary packet with no binary, as the reference parser allows.
        let p = decode_sio("50-[\"x\"]").expect("zero attachments");
        assert_eq!((p.kind, p.attachments), (Kind::BinaryEvent, 0));
    }

    #[test]
    fn packets_encode_with_the_engine_message_prefix() {
        assert_eq!(encode_connect("/", None), "40");
        assert_eq!(encode_connect("/chat", None), "40/chat,");
        let auth = json!({"token": "t"});
        assert_eq!(
            encode_connect("/chat", Some(&auth)),
            r#"40/chat,{"token":"t"}"#
        );
        assert_eq!(encode_connect("/", Some(&auth)), r#"40{"token":"t"}"#);
        assert_eq!(encode_disconnect("/"), "41");
        assert_eq!(encode_disconnect("/chat"), "41/chat,");
        let args = [json!("hi"), json!({"room": 1})];
        assert_eq!(
            encode_event("/chat", None, "chat message", &args),
            r#"42/chat,["chat message","hi",{"room":1}]"#
        );
        assert_eq!(encode_event("/", Some(4), "e", &[]), r#"424["e"]"#);
    }

    #[test]
    fn placeholders_become_binary_size_markers() {
        let mut data = json!([
            "b",
            {"_placeholder": true, "num": 1},
            [{"_placeholder": true, "num": 0}],
            {"keep": 1}
        ]);
        fill_placeholders(&mut data, &[3, 70000]).expect("filled");
        assert_eq!(
            data,
            json!([
                "b",
                {"_binary": true, "size": 70000},
                [{"_binary": true, "size": 3}],
                {"keep": 1}
            ])
        );
        let mut past = json!([{"_placeholder": true, "num": 2}]);
        assert!(matches!(
            fill_placeholders(&mut past, &[1]),
            Err(CodecError::Malformed(_))
        ));
    }
}
