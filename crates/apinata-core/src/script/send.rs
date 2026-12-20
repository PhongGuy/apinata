//! `bru.sendRequest`, `axios` and `node-fetch`: an async host function that sends a script's
//! request through the run's executor and guard, wrapped by `send.js`.

use std::sync::{Arc, PoisonError};

use rquickjs::Function;
use rquickjs::prelude::Async;
use serde::Deserialize;
use serde_json::{Value, json};

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;

use super::bru::note_read;
use super::engine::Installer;
use super::fs_scope::MAX_FS_BYTES;
use super::host::HostState;
use crate::execute::{ExecError, SendTag};
use crate::hidden_place::{LabelMask, SentHit, SentPart};
use crate::resolve::{ScriptBody, ScriptSend, script_request};
use crate::response::Response;
use crate::secret_names::log_values;
use crate::session_log::SendSource;

const SEND_JS: &str = include_str!("send.js");

/// The config `send.js` normalised from axios's or fetch's: headers in order, `timeout` in
/// milliseconds, `raw` asking for the body text in place of axios's parsed `data`, `bin` asking
/// for the bytes beside that text, `bytes` asking for the body's bytes alone, and a binary body as
/// `body_b64` in place of `body`.
#[derive(Deserialize)]
struct Config {
    method: String,
    url: String,
    headers: Vec<(String, String)>,
    body: Option<String>,
    body_b64: Option<String>,
    timeout: Option<f64>,
    #[serde(default)]
    raw: bool,
    #[serde(default)]
    bytes: bool,
    #[serde(default)]
    bin: bool,
}

/// Installs `__send` and `send.js`, which builds `bru.sendRequest` over it.
pub(crate) fn installer(state: Arc<HostState>) -> Installer {
    Box::new(move |ctx| {
        let host = move |config: String| {
            let state = Arc::clone(&state);
            async move { Ok::<_, rquickjs::Error>(answer(&state, &config).await) }
        };
        ctx.globals()
            .set("__send", Function::new(ctx.clone(), Async(host))?)?;
        ctx.eval::<(), _>(SEND_JS)
    })
}

/// `{"v": {status, statusText, headers, data}}` for any response, or `{"e": message}`. A `raw`
/// config gets `text` for `data`, plus `bin` when it sets `bin` and the text does not rebuild the
/// bytes; a `bytes` one gets only `bin` (see [`response_bytes`]).
async fn answer(state: &HostState, config: &str) -> String {
    match send(state, config).await {
        Ok(response) => json!({ "v": response }),
        Err(message) => json!({ "e": message }),
    }
    .to_string()
}

async fn send(state: &HostState, config: &str) -> Result<Value, String> {
    let config: Config =
        serde_json::from_str(config).map_err(|e| format!("invalid request config: {e}"))?;
    // Values the script read so far are judged against the host, as an interpolated one would be.
    let sensitive = state
        .sensitive
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .clone();
    note_hidden(state, &config, &sensitive);
    // A zero or unusable timeout means none, as in axios; a huge one is capped as timers are.
    let timeout = config
        .timeout
        .filter(|ms| ms.is_finite() && *ms > 0.0)
        .map(super::timers::wait);
    let (raw, bytes, bin) = (config.raw, config.bytes, config.bin);
    let body = match (config.body, config.body_b64) {
        (Some(_), Some(_)) => {
            return Err("invalid request config: both a text and a binary body".to_owned());
        }
        (Some(text), None) => Some(ScriptBody::Text(text)),
        (None, Some(encoded)) => Some(ScriptBody::Bytes(binary_body(&encoded)?)),
        (None, None) => None,
    };
    let request = ScriptSend {
        method: config.method,
        url: config.url,
        headers: config.headers,
        body,
        timeout,
    };
    let resolved = script_request(request, &state.request, &state.ctx, &sensitive)
        .map_err(|e| e.to_string())?;
    if let Some(message) = state.guard.as_ref().and_then(|guard| guard(&resolved)) {
        return Err(message);
    }
    // The entry hides the calling request's secret candidates and what the script read so far.
    let mut extra = Vec::new();
    if state.exec.session_log().is_some() {
        extra = log_values(&state.request, &state.ctx);
        extra.extend(sensitive.iter().cloned());
    }
    let tag = SendTag {
        source: SendSource::Script,
        extra,
        hold: state.nesting.hold().cloned(),
        ..SendTag::default()
    };
    let response = state
        .exec
        .send_as(&resolved, &state.cancel, &tag)
        .await
        .map_err(|e| {
            record_refusal(state, &e);
            // The text names the parsed URL, so what parsing left of a secret is now read too.
            note_read(state, resolved.url_secrets().left.iter().cloned());
            e.script_text(&resolved)
        })?;
    Ok(response_value(&response, raw, bytes, bin))
}

/// Keeps the hidden characters of the request `config` describes on the send's state, before
/// anything can refuse it, with any name that spells one of `read` left out. A body sent as
/// bytes is not looked at.
fn note_hidden(state: &HostState, config: &Config, read: &[String]) {
    let headers = config.headers.iter().flat_map(|(name, value)| {
        [
            (SentPart::HeaderName(name), name.as_str()),
            (SentPart::HeaderValue(name), value.as_str()),
        ]
    });
    let body = config.body.as_deref().map(|text| (SentPart::Body, text));
    let parts = std::iter::once((SentPart::Url, config.url.as_str()))
        .chain(body)
        .chain(headers);
    let mask = LabelMask::new(read);
    // A clean request, the usual one, takes no lock and builds nothing.
    let mut sink = None;
    for (part, text) in parts {
        let Some(hit) = SentHit::of(part, text) else {
            continue;
        };
        let sink =
            sink.get_or_insert_with(|| state.hidden.lock().unwrap_or_else(PoisonError::into_inner));
        sink.note_sent(hit, &mask);
    }
}

/// The response as the script sees it, its body shaped by the config's `raw`, `bytes` and `bin`.
fn response_value(response: &Response, raw: bool, bytes: bool, bin: bool) -> Value {
    let mut answer = json!({
        "status": response.status(),
        "statusText": response.status_text(),
        "headers": response.headers_value(),
    });
    let truncated = response.truncated();
    if bytes {
        answer["bin"] = response_bytes(response.body(), "", truncated, true).unwrap_or_default();
    } else if raw {
        answer["text"] = Value::String(response.text().to_owned());
        // The bytes are encoded only for a caller that may read them, as fetch's body methods do.
        if let Some(bin) = bin
            .then(|| response_bytes(response.body(), response.text(), truncated, false))
            .flatten()
        {
            answer["bin"] = bin;
        }
    } else {
        answer["data"] = response.body_value();
    }
    answer
}

/// The bytes of a binary body, decoded from `encoded`, within the cap file writes share. A body
/// whose encoding alone exceeds it is refused undecoded, so an oversized one never costs its
/// size twice; the decoded length is checked too, as padding lets a few bytes past it through.
fn binary_body(encoded: &str) -> Result<Vec<u8>, String> {
    let over = || {
        format!(
            "the request body is over the {} MiB limit",
            MAX_FS_BYTES / (1024 * 1024)
        )
    };
    if encoded.len() as u64 > MAX_FS_BYTES.div_ceil(3) * 4 {
        return Err(over());
    }
    let bytes = STANDARD
        .decode(encoded)
        .map_err(|_| "invalid request config: the binary body is not base64".to_owned())?;
    match bytes.len() as u64 > MAX_FS_BYTES {
        true => Err(over()),
        false => Ok(bytes),
    }
}

/// How a response body's bytes cross to the script: `None` when `text`, re-encoded as UTF-8, is
/// exactly `body` and `always` is off; else `{"b64": ...}`, or `{"e": message}` for a body cut off
/// by the executor's size limit or over the cap file reads share, which is checked before encoding.
fn response_bytes(body: &[u8], text: &str, truncated: bool, always: bool) -> Option<Value> {
    if truncated {
        let message = format!("the response body was cut off after {} bytes", body.len());
        return Some(json!({ "e": message }));
    }
    if body.len() as u64 > MAX_FS_BYTES {
        let message = format!(
            "the response body is over the {} MiB limit",
            MAX_FS_BYTES / (1024 * 1024)
        );
        return Some(json!({ "e": message }));
    }
    if !always && text.as_bytes() == body {
        return None;
    }
    Some(json!({ "b64": STANDARD.encode(body) }))
}

/// Keeps a host policy refusal of `error` on the send's state, once per host and proxy.
pub(super) fn record_refusal(state: &HostState, error: &ExecError) {
    let mut refused = state.refused.lock().unwrap_or_else(PoisonError::into_inner);
    remember_refusal(&mut refused, error);
}

/// Adds `error` to `refused` when it is a refusal whose host and proxy are not there yet.
pub(super) fn remember_refusal(refused: &mut Vec<ExecError>, error: &ExecError) {
    let key = |e: &ExecError| match e {
        ExecError::HostNotAllowed { host, .. } | ExecError::PacNotAllowed { host, .. } => {
            Some((host.clone(), None))
        }
        ExecError::ProxyNotAllowed { host, proxy, .. } => Some((host.clone(), Some(proxy.clone()))),
        ExecError::CaptureListener { port, .. } => {
            Some((format!("capture listener port {port}"), None))
        }
        _ => None,
    };
    let Some(wanted) = key(error) else { return };
    if !refused.iter().any(|e| key(e).as_ref() == Some(&wanted)) {
        refused.push(error.clone());
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_capture_listener_refusal_is_kept_once_per_port() {
        let listener = |port| ExecError::CaptureListener { hop: 0, port };
        let mut refused = Vec::new();
        for error in [listener(47_842), listener(47_842), listener(47_843)] {
            remember_refusal(&mut refused, &error);
        }
        assert_eq!(refused, vec![listener(47_842), listener(47_843)]);
    }

    #[test]
    fn an_over_cap_body_is_refused_before_it_is_decoded() {
        // Not base64 at all, so only a check made before decoding names the cap.
        let encoded = "!".repeat((MAX_FS_BYTES.div_ceil(3) * 4 + 4) as usize);
        assert_eq!(
            binary_body(&encoded).unwrap_err(),
            "the request body is over the 10 MiB limit"
        );
    }

    #[test]
    fn a_body_at_the_cap_decodes_and_one_byte_more_is_refused() {
        let mut bytes = vec![7u8; MAX_FS_BYTES as usize];
        assert_eq!(binary_body(&STANDARD.encode(&bytes)).unwrap(), bytes);
        bytes.push(7);
        assert_eq!(
            binary_body(&STANDARD.encode(&bytes)).unwrap_err(),
            "the request body is over the 10 MiB limit"
        );
    }

    #[test]
    fn a_response_at_the_cap_crosses_and_one_byte_more_is_refused() {
        let mut bytes = vec![7u8; MAX_FS_BYTES as usize];
        assert_eq!(
            response_bytes(&bytes, "", false, true),
            Some(json!({ "b64": STANDARD.encode(&bytes) }))
        );
        bytes.push(7);
        assert_eq!(
            response_bytes(&bytes, "", false, true),
            Some(json!({ "e": "the response body is over the 10 MiB limit" }))
        );
    }

    #[test]
    fn text_that_rebuilds_the_bytes_crosses_alone() {
        assert_eq!(response_bytes(b"hi", "hi", false, false), None);
        assert_eq!(
            response_bytes(b"\xe9", "\u{e9}", false, false),
            Some(json!({ "b64": "6Q==" }))
        );
        assert_eq!(
            response_bytes(b"hi", "hi", false, true),
            Some(json!({ "b64": "aGk=" }))
        );
    }

    #[test]
    fn raw_text_carries_no_byte_copy_unless_bin_asks() {
        let response = Response::new(200).with_body(b"\xe9".to_vec(), "\u{e9}");
        let text_only = response_value(&response, true, false, false);
        assert_eq!(text_only["text"], "\u{e9}");
        assert_eq!(text_only.get("bin"), None);
        let with_bytes = response_value(&response, true, false, true);
        assert_eq!(with_bytes["bin"], json!({ "b64": "6Q==" }));
    }

    #[test]
    fn a_cut_off_response_refuses_its_bytes() {
        assert_eq!(
            response_bytes(b"hi", "hi", true, false),
            Some(json!({ "e": "the response body was cut off after 2 bytes" }))
        );
    }
}
