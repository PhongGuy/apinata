//! A secret expanded into a URL never shows in the URL a session displays, in any part, however
//! the URL builder splits or encodes it.

use crate::common::mcp::mcp_item;
use crate::common::{ROOT, request, write_tree};
use apinata_core::{Collection, ContextOptions, VarContext, prepare_mcp, prepare_ws};

// Each secret holds characters a URL builder splits on or encodes, around distinct markers.
const SECRETS: [&str; 6] = [
    "Zq9k&Wx7=Mv3",
    "Pp5+Rr8 Tt2&Gg4",
    "Uu4%Yy6#Ss1",
    "Ee7\u{e9}&Hh2=Ll9\u{fc}",
    "Nn5%41Bb3&Cc8",
    "Jj6 Kk2#Qq7&Dd5=Ff3",
];

const URLS: [&str; 4] = [
    "http://127.0.0.1:9/mcp?key={{token}}",
    "http://127.0.0.1:9/mcp?key={{token}}&n=1",
    "http://127.0.0.1:9/{{token}}/mcp",
    "http://u:{{token}}@127.0.0.1:9/mcp",
];

const ENCODINGS: [&str; 2] = ["", "settings:\n  encodeUrl: true\n"];

// The alphanumeric runs of a secret, the pieces that must never show.
fn markers(secret: &str) -> Vec<String> {
    (secret.split(|c: char| !c.is_ascii_alphanumeric()))
        .filter(|m| m.len() >= 3)
        .map(str::to_ascii_lowercase)
        .collect()
}

// Fails naming the marker when any piece of `secret` shows in `shown` or its percent-decoded copy.
fn assert_hidden(secret: &str, shown: &str, case: &str) {
    let decoded = percent_encoding::percent_decode_str(shown)
        .decode_utf8_lossy()
        .to_ascii_lowercase();
    let plain = shown.to_ascii_lowercase();
    for marker in markers(secret) {
        assert!(
            !plain.contains(&marker) && !decoded.contains(&marker),
            "{case}: {marker:?} of {secret:?} shows in {shown:?}"
        );
    }
}

#[test]
fn no_piece_of_a_secret_shows_in_an_mcp_url() {
    for encoding in ENCODINGS {
        for secret in SECRETS {
            for url in URLS {
                let options = ContextOptions::new().sensitive_env_var("token", secret);
                let under = format!("  url: \"{url}\"\n");
                let it = mcp_item(ROOT, "http", &under, encoding, options);
                let case = format!("{url} {encoding:?}");
                match prepare_mcp(&it.file, &it.ctx, it.dir.path()) {
                    Ok(t) => assert_hidden(secret, t.url().expect("http"), &case),
                    Err(e) => assert_hidden(secret, &format!("{e} {e:?}"), &case),
                }
            }
        }
    }
}

#[test]
fn no_piece_of_a_secret_shows_in_a_websocket_url() {
    for encoding in ENCODINGS {
        for secret in SECRETS {
            for url in URLS {
                let url = url.replace("http://", "ws://");
                let item = format!(
                    "info:\n  name: w\n  type: websocket\nwebsocket:\n  url: \"{url}\"\n{encoding}"
                );
                let dir = write_tree(&[("opencollection.yml", ROOT), ("w.yml", &item)]);
                let c = Collection::open(dir.path()).expect("opens");
                let options = ContextOptions::new().sensitive_env_var("token", secret);
                let ctx = VarContext::new(&c, options).expect("context");
                let case = format!("{url} {encoding:?}");
                match prepare_ws(request(&c, "w.yml"), &ctx) {
                    Ok(t) => assert_hidden(secret, t.url(), &case),
                    Err(e) => assert_hidden(secret, &format!("{e} {e:?}"), &case),
                }
            }
        }
    }
}
