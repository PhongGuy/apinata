//! Resolving a Socket.IO item: the handshake URL, its settings, connect auth, and emits.

use crate::common::{ROOT, request, write_tree};
use apinata_core::{
    Collection, ContextOptions, EmitSource, RequestFile, RequestKind, ResolveError, VarContext,
    prepare_sio, sio_emit,
};
use std::time::Duration;
use tempfile::TempDir;

/// A Socket.IO item `s.yml` and its context, the collection directory kept alive.
pub struct SioItem {
    _dir: TempDir,
    pub file: RequestFile,
    pub ctx: VarContext,
}

/// The item with `url`, then `body` under `socketio:`, then the top-level `top`.
pub fn sio_item(url: &str, body: &str, top: &str, options: ContextOptions) -> SioItem {
    let text =
        format!("info:\n  name: s\n  type: socketio\nsocketio:\n  url: \"{url}\"\n{body}{top}");
    let dir = write_tree(&[("opencollection.yml", ROOT), ("s.yml", &text)]);
    let c = Collection::open(dir.path()).expect("opens");
    assert!(c.load_errors().is_empty(), "{:?}", c.load_errors());
    let ctx = VarContext::new(&c, options).expect("context");
    let file = request(&c, "s.yml").clone();
    SioItem {
        _dir: dir,
        file,
        ctx,
    }
}

const MESSAGES: &str = "  message:\n    - title: hello\n      selected: true\n      event: chat message\n      args: '[\"hi\", {\"room\": {{room}}}]'\n      ack: true\n    - title: plain\n      event: ping me\n";

fn ms(n: u64) -> Duration {
    Duration::from_millis(n)
}

#[test]
fn the_url_takes_the_path_and_the_engine_query() {
    let url = "http://127.0.0.1:3000/ignored?room=a&EIO=3&transport=polling";
    let it = sio_item(url, "", "", ContextOptions::new());
    let t = prepare_sio(&it.file, &it.ctx).expect("resolves");
    assert_eq!(
        t.request().url(),
        "http://127.0.0.1:3000/socket.io/?room=a&EIO=4&transport=websocket"
    );
    assert_eq!(
        t.url(),
        "ws://127.0.0.1:3000/socket.io/?room=a&EIO=4&transport=websocket"
    );
    assert_eq!(t.request().method(), "GET");
    assert_eq!(
        (t.namespace(), t.ack_timeout(), t.handshake_timeout()),
        ("/", Duration::from_secs(10), Duration::from_secs(30))
    );
}

#[test]
fn path_namespace_and_timeouts_come_from_the_item() {
    let body = "  path: /io/\n  namespace: /chat\n";
    let top = "settings:\n  timeout: 500\n  ackTimeout: 2500\n";
    let it = sio_item("wss://example.test/x", body, top, ContextOptions::new());
    let t = prepare_sio(&it.file, &it.ctx).expect("resolves");
    assert_eq!(
        t.request().url(),
        "https://example.test/io/?EIO=4&transport=websocket"
    );
    assert_eq!(t.url(), "wss://example.test/io/?EIO=4&transport=websocket");
    assert_eq!(
        (t.namespace(), t.ack_timeout(), t.handshake_timeout()),
        ("/chat", ms(2500), ms(500))
    );
}

#[test]
fn a_bad_path_or_namespace_is_refused_by_its_written_form() {
    let cases = [
        (
            "  path: socket.io\n",
            ResolveError::InvalidSioPath {
                path: "socket.io".to_owned(),
            },
        ),
        (
            "  namespace: chat\n",
            ResolveError::InvalidNamespace {
                namespace: "chat".to_owned(),
            },
        ),
        (
            "  namespace: \"/a,b\"\n",
            ResolveError::InvalidNamespace {
                namespace: "/a,b".to_owned(),
            },
        ),
    ];
    for (body, want) in cases {
        let it = sio_item("http://127.0.0.1:1", body, "", ContextOptions::new());
        assert_eq!(
            prepare_sio(&it.file, &it.ctx).expect_err("refused"),
            want,
            "{body}"
        );
    }
}

#[test]
fn connect_auth_must_be_an_object_and_its_strings_are_hidden() {
    let body = "  connectAuth: '{\"token\": \"{{tok}}\", \"room\": \"lobby-7\", \"n\": 1}'\n";
    let options = ContextOptions::new().env_var("tok", "plain-tok-9");
    let it = sio_item("http://127.0.0.1:1", body, "", options);
    let t = prepare_sio(&it.file, &it.ctx).expect("resolves");
    let hidden = t.hidden_values();
    assert!(hidden.contains(&"plain-tok-9".to_owned()), "{hidden:?}");
    assert!(hidden.contains(&"lobby-7".to_owned()), "{hidden:?}");
    assert!(!format!("{t:?}").contains("plain-tok-9"));
    for auth in ["'[1]'", "'{\"a\":'", "'\"text\"'"] {
        let body = format!("  connectAuth: {auth}\n");
        let it = sio_item("http://127.0.0.1:1", &body, "", ContextOptions::new());
        assert!(
            matches!(
                prepare_sio(&it.file, &it.ctx),
                Err(ResolveError::InvalidConnectAuth { .. })
            ),
            "{auth}"
        );
    }
}

#[test]
fn only_socketio_items_prepare_and_undefined_variables_fail() {
    let text = "info:\n  name: w\n  type: websocket\nwebsocket:\n  url: ws://127.0.0.1:1/\n";
    let dir = write_tree(&[("opencollection.yml", ROOT), ("w.yml", text)]);
    let c = Collection::open(dir.path()).expect("opens");
    let ctx = VarContext::new(&c, ContextOptions::new()).expect("context");
    let ws = request(&c, "w.yml");
    assert_eq!(
        prepare_sio(ws, &ctx).expect_err("refused"),
        ResolveError::NotSocketIo {
            kind: RequestKind::Websocket
        }
    );
    let source = EmitSource::AdHoc {
        event: "e".to_owned(),
        args: String::new(),
        ack: false,
    };
    assert_eq!(
        sio_emit(ws, &ctx, &source).expect_err("refused"),
        ResolveError::NotSocketIo {
            kind: RequestKind::Websocket
        }
    );
    let it = sio_item(
        "http://127.0.0.1:1",
        "  namespace: \"/{{nope}}\"\n",
        "",
        ContextOptions::new(),
    );
    assert!(matches!(
        prepare_sio(&it.file, &it.ctx),
        Err(ResolveError::UndefinedVariable { ref name, .. }) if name == "nope"
    ));
}

#[test]
fn a_sensitive_value_in_the_path_or_query_is_redacted_in_the_shown_url() {
    let options = || ContextOptions::new().sensitive_env_var("key", "pk-77Hq");
    let cases = [
        ("http://127.0.0.1:3000/", "  path: /io/{{key}}/\n"),
        ("http://127.0.0.1:3000/?room={{key}}", ""),
    ];
    for (url, body) in cases {
        let it = sio_item(url, body, "", options());
        let t = prepare_sio(&it.file, &it.ctx).expect("resolves");
        assert!(t.request().url().contains("pk-77Hq"), "sent in full");
        assert!(!t.url().contains("pk-77Hq"), "{}", t.url());
        assert!(t.url().starts_with("ws://127.0.0.1:3000/"), "{}", t.url());
    }
}

#[test]
fn a_saved_message_resolves_to_an_event_and_compact_args() {
    let it = sio_item(
        "http://127.0.0.1:1",
        MESSAGES,
        "",
        ContextOptions::new().env_var("room", "1"),
    );
    let m = sio_emit(&it.file, &it.ctx, &EmitSource::Saved(0)).expect("resolves");
    assert_eq!(
        (m.title(), m.event(), m.args(), m.ack()),
        (Some("hello"), "chat message", r#"["hi",{"room":1}]"#, true)
    );
    let plain = sio_emit(&it.file, &it.ctx, &EmitSource::Saved(1)).expect("resolves");
    assert_eq!(
        (plain.title(), plain.event(), plain.args(), plain.ack()),
        (Some("plain"), "ping me", "[]", false)
    );
    assert_eq!(
        sio_emit(&it.file, &it.ctx, &EmitSource::Saved(2)).expect_err("none"),
        ResolveError::NoMessage { index: 2 }
    );
}

#[test]
fn a_single_event_written_as_a_mapping_is_emitted() {
    let single = "  message:\n    title: hello\n    event: chat message\n    args: '[1]'\n";
    let it = sio_item("http://127.0.0.1:1", single, "", ContextOptions::new());
    let m = sio_emit(&it.file, &it.ctx, &EmitSource::Saved(0)).expect("resolves");
    assert_eq!(
        (m.title(), m.event(), m.args()),
        (Some("hello"), "chat message", "[1]")
    );
}

#[test]
fn an_ad_hoc_emit_has_no_title() {
    let it = sio_item("http://127.0.0.1:1", "", "", ContextOptions::new());
    let source = EmitSource::AdHoc {
        event: "e".to_owned(),
        args: " [1] ".to_owned(),
        ack: false,
    };
    let m = sio_emit(&it.file, &it.ctx, &source).expect("resolves");
    assert_eq!(
        (m.title(), m.event(), m.args(), m.ack()),
        (None, "e", "[1]", false)
    );
}

#[test]
fn reserved_names_bad_args_and_empty_events_are_refused() {
    let it = sio_item("http://127.0.0.1:1", "", "", ContextOptions::new());
    let emit = |event: &str, args: &str| {
        let source = EmitSource::AdHoc {
            event: event.to_owned(),
            args: args.to_owned(),
            ack: false,
        };
        sio_emit(&it.file, &it.ctx, &source)
    };
    for event in [
        "connect",
        "connect_error",
        "disconnect",
        "disconnecting",
        "newListener",
        "removeListener",
        "",
    ] {
        assert!(
            matches!(emit(event, "[]"), Err(ResolveError::InvalidEmit { .. })),
            "{event:?}"
        );
    }
    for args in ["{\"a\":1}", "[1", "\"x\""] {
        assert!(
            matches!(emit("e", args), Err(ResolveError::InvalidEmit { .. })),
            "{args}"
        );
    }
    assert!(matches!(
        emit("e", "[\"{{nope}}\"]"),
        Err(ResolveError::UndefinedVariable { ref name, .. }) if name == "nope"
    ));
}
