//! Snapshots of gRPC, MCP, Socket.IO and WebSocket requests read back from JSON whole, start a
//! draft holding every field, and are scrubbed in every string a user can type.

use crate::tree_support;

use apinata_core::{Collection, DraftSnapshot, ItemPath, RequestKind};
use tree_support::{ROOT, ip, open};

const GRPC: &str = "info:\n  name: Greeter\n  type: grpc\n  seq: 1\n\ngrpc:\n  url: grpc://localhost:50051\n  method: /pkg.Svc/Call\n  methodType: client-streaming\n  protoFilePath: protos/svc.proto\n  metadata:\n    - name: x-trace\n      value: abc\n    - name: x-off\n      value: \"1\"\n      disabled: true\n  message:\n    - title: first\n      message: '{\"name\": \"Ada\"}'\n    - title: second\n      message: \"{}\"\n  auth:\n    type: bearer\n    token: \"{{token}}\"\n\nruntime:\n  scripts:\n    - type: before-request\n      code: console.log(1)\n\nsettings:\n  timeout: 10000\ndocs: Greets.\n";
const MCP_STDIO: &str = "info:\n  name: Tools\n  type: mcp\n  seq: 1\n\nmcp:\n  transport: stdio\n  command: node\n  args:\n    - server.js\n    - --port\n    - 8080\n  cwd: tools\n  env:\n    - name: NODE_ENV\n      value: development\n    - name: DEBUG\n      value: \"1\"\n      disabled: true\n  calls:\n    - title: add\n      selected: true\n      tool: add\n      arguments: '{\"a\": 1}'\n\nruntime:\n  scripts:\n    - type: after-response\n      code: console.log(2)\n\nsettings:\n  timeout: 10000\n  callTimeout: 30000\n";
const MCP_HTTP: &str = "info:\n  name: Remote\n  type: mcp\n  seq: 1\n\nmcp:\n  transport: http\n  url: http://localhost:3000/mcp\n  headers:\n    - name: x-client\n      value: apinata\n  auth:\n    type: bearer\n    token: \"{{token}}\"\n  calls:\n    - title: list\n      selected: false\n      tool: list\n      arguments: \"{}\"\n";
const SIO: &str = "info:\n  name: Chat\n  type: socketio\n  seq: 1\n\nsocketio:\n  url: http://localhost:3000\n  path: /socket.io/\n  namespace: /chat\n  headers:\n    - name: x-client\n      value: apinata\n  auth: inherit\n  connectAuth: '{\"room\": \"{{room}}\"}'\n  message:\n    - title: hello\n      selected: true\n      event: chat message\n      args: '[\"hi\", {\"room\": 1}]'\n      ack: true\n\nsettings:\n  timeout: 10000\n  ackTimeout: 5000\n";
const WS: &str = "info:\n  name: Feed\n  type: websocket\n  seq: 1\n\nwebsocket:\n  url: ws://localhost:3000/ws\n  headers:\n    - name: x-client\n      value: apinata\n  message:\n    - title: ping\n      selected: true\n      message:\n        type: json\n        data: '{\"op\": \"ping\"}'\n  auth: inherit\n";

const KINDS: &[(&str, RequestKind, &str)] = &[
    ("grpc", RequestKind::Grpc, GRPC),
    ("mcp", RequestKind::Mcp, MCP_STDIO),
    ("mcp", RequestKind::Mcp, MCP_HTTP),
    ("socketio", RequestKind::SocketIo, SIO),
    ("websocket", RequestKind::Websocket, WS),
];

// The snapshot read back from its own JSON, after checking nothing was lost on the way.
fn read_back(snap: &DraftSnapshot, what: &str) -> DraftSnapshot {
    let back = DraftSnapshot::from_json(&snap.to_json())
        .unwrap_or_else(|e| panic!("{what}: {e}: {}", snap.to_json()));
    assert!(back == *snap, "{what} changed: {}", snap.to_json());
    back
}

fn json(snap: &DraftSnapshot) -> serde_json::Value {
    serde_json::from_str(&snap.to_json()).expect("json")
}

fn one(yaml: &str) -> (tempfile::TempDir, Collection) {
    open(&[("opencollection.yml", ROOT), ("r.yml", yaml)])
}

#[test]
fn a_filled_request_of_each_kind_reads_back_and_starts_a_draft_holding_every_field() {
    for (key, kind, yaml) in KINDS {
        let (_dir, mut c) = one(yaml);
        let snap = c.request_snapshot(&ip("r.yml")).expect("a request");
        let back = read_back(&snap, key);
        let draft = c
            .create_draft_from(&ItemPath::root(), &back)
            .expect("a draft");
        let held = c.request(&draft).expect("the draft");
        assert_eq!(held.kind(), *kind, "{key}");
        assert!(
            c.request_snapshot(&draft).expect("a request") == snap,
            "{key}: the draft holds {}",
            c.request_snapshot(&draft).unwrap().to_json()
        );
    }
}

#[test]
fn the_fields_of_each_kind_are_in_the_json_as_written() {
    let field = |yaml: &str, pointer: &str| {
        let (_dir, c) = one(yaml);
        let snap = c.request_snapshot(&ip("r.yml")).expect("a request");
        json(&read_back(&snap, pointer))
            .pointer(pointer)
            .unwrap_or_else(|| panic!("{pointer} missing"))
            .clone()
    };
    for (yaml, pointer, want) in [
        (GRPC, "/grpc/url", "grpc://localhost:50051"),
        (GRPC, "/grpc/method", "/pkg.Svc/Call"),
        (GRPC, "/grpc/methodType", "client-streaming"),
        (GRPC, "/grpc/protoFilePath", "protos/svc.proto"),
        (GRPC, "/grpc/metadata/0/value", "abc"),
        (GRPC, "/grpc/message/1/title", "second"),
        (GRPC, "/grpc/message/0/message", r#"{"name": "Ada"}"#),
        (GRPC, "/grpc/auth/token", "{{token}}"),
        (GRPC, "/runtime/scripts/0/code", "console.log(1)"),
        (GRPC, "/docs", "Greets."),
        (MCP_STDIO, "/mcp/command", "node"),
        (MCP_STDIO, "/mcp/args/1", "--port"),
        (MCP_STDIO, "/mcp/cwd", "tools"),
        (MCP_STDIO, "/mcp/env/0/value", "development"),
        (MCP_STDIO, "/mcp/calls/0/arguments", r#"{"a": 1}"#),
        (MCP_STDIO, "/runtime/scripts/0/code", "console.log(2)"),
        (MCP_HTTP, "/mcp/url", "http://localhost:3000/mcp"),
        (MCP_HTTP, "/mcp/headers/0/value", "apinata"),
        (MCP_HTTP, "/mcp/calls/0/tool", "list"),
        (SIO, "/socketio/namespace", "/chat"),
        (SIO, "/socketio/connectAuth", r#"{"room": "{{room}}"}"#),
        (SIO, "/socketio/message/0/event", "chat message"),
        (SIO, "/socketio/message/0/args", r#"["hi", {"room": 1}]"#),
        (WS, "/websocket/message/0/message/data", r#"{"op": "ping"}"#),
    ] {
        assert_eq!(field(yaml, pointer), want, "{pointer}");
    }
    assert_eq!(field(MCP_STDIO, "/mcp/args/2"), 8080);
    assert_eq!(field(MCP_STDIO, "/settings/callTimeout"), 30000);
    assert_eq!(field(SIO, "/socketio/message/0/ack"), true);
    assert_eq!(field(SIO, "/settings/ackTimeout"), 5000);
}

#[test]
fn a_new_draft_of_each_kind_reads_back() {
    for kind in [
        RequestKind::Http,
        RequestKind::Graphql,
        RequestKind::Websocket,
        RequestKind::SocketIo,
        RequestKind::Mcp,
        RequestKind::Grpc,
    ] {
        let (_dir, mut c) = open(&[("opencollection.yml", ROOT)]);
        let draft = c
            .create_draft_of_kind(&ItemPath::root(), kind)
            .expect("a draft");
        let snap = c.request_snapshot(&draft).expect("a request");
        let back = read_back(&snap, kind.label());
        let again = c
            .create_draft_from(&ItemPath::root(), &back)
            .expect("a draft");
        assert_eq!(c.request(&again).expect("the draft").kind(), kind);
    }
}

// A request mapping must be the one `info.type` names, whatever the kind.
#[test]
fn from_json_refuses_a_type_without_its_mapping_and_an_unknown_type() {
    for bad in [
        r#"{"info":{"type":"grpc"},"http":{}}"#,
        r#"{"info":{"type":"mcp"}}"#,
        r#"{"info":{"type":"socketio"},"socketio":"x"}"#,
        r#"{"info":{"type":"folder"},"folder":{}}"#,
        r#"{"info":{"type":3},"http":{}}"#,
    ] {
        assert!(DraftSnapshot::from_json(bad).is_err(), "{bad}");
    }
}

// The scrub reaches every string a user types in these kinds; only the format tokens stay.
#[test]
fn map_strings_reaches_every_typed_string_of_each_kind() {
    let lit = "sekrit-value-1";
    let cases: &[(&str, &[&str])] = &[
        (
            r#"{"info":{"name":"S","type":"grpc"},"grpc":{"url":"grpc://S","method":"/S/Call","methodType":"unary","protoFilePath":"S.proto","metadata":[{"name":"k","value":"S"}],"message":[{"title":"S","message":"{\"a\":\"S\"}"}],"auth":{"type":"bearer","token":"S"}},"runtime":{"scripts":[{"type":"before-request","code":"S"}]},"docs":"S"}"#,
            &[
                r#""type":"grpc""#,
                r#""type":"bearer""#,
                r#""type":"before-request""#,
            ],
        ),
        (
            r#"{"info":{"name":"S","type":"mcp"},"mcp":{"transport":"stdio","command":"S","args":["S","--x=S"],"cwd":"S","env":[{"name":"K","value":"S"}],"url":"http://S","headers":[{"name":"k","value":"S"}],"auth":{"type":"bearer","token":"S"},"calls":[{"title":"S","selected":true,"tool":"S","arguments":"{\"a\":\"S\"}"}]}}"#,
            &[r#""type":"mcp""#, r#""type":"bearer""#],
        ),
        (
            r#"{"info":{"name":"S","type":"socketio"},"socketio":{"url":"http://S","path":"/S","namespace":"/S","headers":[{"name":"k","value":"S"}],"auth":{"type":"basic","username":"S","password":"S"},"connectAuth":"{\"token\":\"S\"}","message":[{"title":"S","selected":true,"event":"S","args":"[\"S\"]","ack":true}]}}"#,
            &[r#""type":"socketio""#, r#""type":"basic""#],
        ),
    ];
    for (template, tokens) in cases {
        let mut snap =
            DraftSnapshot::from_json(&template.replace('S', lit)).unwrap_or_else(|e| panic!("{e}"));
        snap.map_strings(|s| s.replace(lit, "[redacted]"));
        let out = snap.to_json();
        assert!(!out.contains(lit), "{out}");
        for token in *tokens {
            assert!(out.contains(token), "{token} missing from {out}");
        }
        assert!(DraftSnapshot::from_json(&out).is_ok(), "{out}");
    }
}
