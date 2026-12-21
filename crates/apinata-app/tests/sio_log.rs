//! How each Socket.IO event reads as a log row, and how an ack names its emit.

use apinata_app::ws_log::{WsLog, ws_row};
use apinata_core::{ClosedBy, SioDisconnect, WsBatch, WsDirection, WsEvent, WsEventKind};
use std::time::{Duration, SystemTime};

fn ev(seq: u64, direction: WsDirection, kind: WsEventKind, data: &str) -> WsEvent {
    let at = SystemTime::UNIX_EPOCH + Duration::from_secs(1_700_000_000);
    WsEvent::new(
        seq,
        at,
        direction,
        kind,
        data.to_owned(),
        data.len() as u64,
        false,
    )
}

fn info(seq: u64, kind: WsEventKind, data: &str) -> WsEvent {
    ev(seq, WsDirection::Info, kind, data)
}

fn emitted(seq: u64, title: Option<&str>, event: &str, ack_id: Option<u64>) -> WsEvent {
    let kind = WsEventKind::Emitted {
        title: title.map(str::to_owned),
        event: event.to_owned(),
        ack_id,
        warnings: Vec::new(),
    };
    ev(seq, WsDirection::Outgoing, kind, "[1]")
}

fn shown(e: &WsEvent) -> (String, String, bool) {
    let row = ws_row(e);
    (row.label, row.preview, row.error)
}

#[test]
fn each_socketio_kind_has_its_label() {
    let connected = info(0, WsEventKind::Connected { sid: "x".into() }, "/chat");
    assert_eq!(
        shown(&connected),
        ("Connected /chat".into(), String::new(), false)
    );
    let refused = info(
        0,
        WsEventKind::ConnectError {
            message: "bad token".into(),
        },
        "",
    );
    assert_eq!(
        shown(&refused),
        ("Connect error".into(), "bad token".into(), true)
    );
    assert_eq!(
        shown(&emitted(1, Some("hello"), "echo", None)),
        ("[hello] \"echo\"".into(), "[1]".into(), false)
    );
    assert_eq!(
        shown(&emitted(1, None, "ack me", Some(2))).0,
        "\"ack me\" (ack 2)"
    );
    let event = |ack_requested| WsEventKind::Event {
        event: "question".into(),
        args_preview: "[\"?\"]".into(),
        ack_requested,
        attachments: 0,
    };
    let got = ev(2, WsDirection::Incoming, event(false), "[\"?\"]");
    assert_eq!(
        shown(&got),
        ("\"question\"".into(), "[\"?\"]".into(), false)
    );
    let asked = ev(2, WsDirection::Incoming, event(true), "[\"?\"]");
    assert_eq!(shown(&asked).0, "\"question\" (ack requested)");
    assert!(!ws_row(&asked).size.is_empty(), "an event shows its size");
    let late = info(
        3,
        WsEventKind::AckTimedOut { id: 2, of_seq: 1 },
        "no ack for echo within 10 ms",
    );
    assert_eq!(
        shown(&late),
        (
            "ack 2 timed out".into(),
            "no ack for echo within 10 ms".into(),
            true
        )
    );
    let unanswered = info(3, WsEventKind::AckUnanswered { id: 2, of_seq: 1 }, "x");
    assert_eq!(
        shown(&unanswered),
        ("ack 2 unanswered".into(), "x".into(), true)
    );
    let bye = WsEventKind::Disconnected {
        reason: SioDisconnect::ServerDisconnect,
    };
    assert_eq!(
        shown(&info(4, bye, "")),
        (
            "Disconnected: io server disconnect".into(),
            String::new(),
            false
        )
    );
    let lost = WsEventKind::Disconnected {
        reason: SioDisconnect::PingTimeout,
    };
    assert!(ws_row(&info(4, lost, "")).error);
}

#[test]
fn a_disconnect_shows_its_detail() {
    let lost = WsEventKind::Disconnected {
        reason: SioDisconnect::PingTimeout,
    };
    let detail = "no ping from the server within 25000 ms";
    assert_eq!(
        shown(&info(4, lost, detail)),
        ("Disconnected: ping timeout".into(), detail.into(), true)
    );
}

#[test]
fn only_an_error_reads_as_error() {
    let kinds = [
        WsEventKind::Connecting,
        WsEventKind::Opened {
            status: 101,
            headers: Vec::new(),
            protocol: None,
        },
        WsEventKind::Sent {
            title: None,
            message_type: "text".into(),
            warnings: Vec::new(),
        },
        WsEventKind::Received { binary: false },
        WsEventKind::Closed {
            code: Some(1000),
            reason: String::new(),
            by: ClosedBy::Server,
        },
        WsEventKind::Connected { sid: "x".into() },
        WsEventKind::ConnectError {
            message: "m".into(),
        },
        WsEventKind::Emitted {
            title: None,
            event: "e".into(),
            ack_id: None,
            warnings: Vec::new(),
        },
        WsEventKind::Event {
            event: "e".into(),
            args_preview: String::new(),
            ack_requested: false,
            attachments: 0,
        },
        WsEventKind::Ack { id: 0, of_seq: 0 },
        WsEventKind::AckTimedOut { id: 0, of_seq: 0 },
        WsEventKind::AckUnanswered { id: 0, of_seq: 0 },
        WsEventKind::Disconnected {
            reason: SioDisconnect::TransportClose,
        },
    ];
    for kind in kinds {
        let row = ws_row(&info(0, kind.clone(), "d"));
        assert_ne!(row.label, "Error", "{kind:?}");
    }
    let error = ws_row(&info(0, WsEventKind::Error, "boom"));
    assert_eq!((error.label.as_str(), error.error), ("Error", true));
}

#[test]
fn an_ack_names_its_emit_or_its_seq() {
    let mut log = WsLog::with_caps(3, 1 << 20);
    let ack = |seq, of_seq| {
        ev(
            seq,
            WsDirection::Incoming,
            WsEventKind::Ack { id: 0, of_seq },
            "[]",
        )
    };
    log.absorb(&WsBatch::new(
        vec![emitted(5, Some("acked"), "ack me", Some(0)), ack(6, 5)],
        0,
    ));
    assert_eq!(log.row(1).unwrap().label, "ack 0 for [acked] \"ack me\"");
    assert_eq!(log.emit_of(0, 5).map(|e| e.seq), Some(5));
    // The same seq in a later generation is another session's, while the first emit is kept.
    log.restart();
    log.absorb(&WsBatch::new(vec![ack(0, 5)], 0));
    assert_eq!(
        log.emit_of(0, 5).map(|e| e.seq),
        Some(5),
        "generation 0 keeps its emit"
    );
    assert_eq!(log.emit_of(1, 5).map(|e| e.seq), None);
    assert_eq!(log.row(2).unwrap().label, "ack 0 for #5");
    // A fourth row evicts the emit; its ack falls back to the seq.
    log.absorb(&WsBatch::new(vec![ack(1, 9)], 0));
    assert_eq!(log.emit_of(0, 5).map(|e| e.seq), None);
    assert_eq!(log.row(0).unwrap().label, "ack 0 for #5");
}

#[test]
fn search_finds_an_ack_by_its_emits_title() {
    let mut log = WsLog::new();
    let ack = ev(
        6,
        WsDirection::Incoming,
        WsEventKind::Ack { id: 0, of_seq: 5 },
        "[]",
    );
    log.absorb(&WsBatch::new(
        vec![emitted(5, Some("greeting"), "hello", Some(0)), ack],
        0,
    ));
    assert_eq!(log.find("greeting"), [0, 1], "the emit and its ack");
    assert!(log.matches(1, "for [greeting]"));
}

#[test]
fn search_finds_a_refused_connect_by_its_shown_message() {
    let mut log = WsLog::new();
    let refused = info(
        0,
        WsEventKind::ConnectError {
            message: "bad token".into(),
        },
        "{\"code\":4}",
    );
    log.absorb(&WsBatch::new(vec![refused], 0));
    assert_eq!(log.find("bad token"), [0]);
}
