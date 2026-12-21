//! The tab's bounded copy of a session's events and how each event reads as a row.

use apinata_app::log_feed::clock_label;
use apinata_app::ws_log::{WsLog, expanded, ws_row};
use apinata_core::{ClosedBy, WsBatch, WsDirection, WsEvent, WsEventKind};
use std::time::{Duration, SystemTime};

fn at() -> SystemTime {
    SystemTime::UNIX_EPOCH + Duration::from_secs(1_700_000_000)
}

fn ev(seq: u64, direction: WsDirection, kind: WsEventKind, data: &str) -> WsEvent {
    WsEvent::new(
        seq,
        at(),
        direction,
        kind,
        data.to_owned(),
        data.len() as u64,
        false,
    )
}

fn got(seq: u64, data: &str) -> WsEvent {
    ev(
        seq,
        WsDirection::Incoming,
        WsEventKind::Received { binary: false },
        data,
    )
}

#[test]
fn absorb_advances_the_cursor_and_generations_keep_rows_apart() {
    let mut log = WsLog::new();
    log.absorb(&WsBatch::new(vec![got(3, "a"), got(4, "b")], 3));
    assert_eq!((log.next_seq(), log.dropped(), log.generation()), (5, 3, 0));
    log.absorb(&WsBatch::new(Vec::new(), 0));
    assert_eq!(log.next_seq(), 5, "an empty batch keeps the cursor");
    log.restart();
    assert_eq!(
        (log.next_seq(), log.generation(), log.events().len()),
        (0, 1, 2)
    );
    log.absorb(&WsBatch::new(vec![got(3, "c")], 0));
    let keys: Vec<_> = log.entries().map(|(g, e)| (g, e.seq)).collect();
    assert_eq!(
        keys,
        [(0, 3), (0, 4), (1, 3)],
        "the same seq in two sessions stays two rows"
    );
    log.clear();
    assert_eq!(
        (log.events().len(), log.dropped(), log.generation()),
        (0, 0, 1)
    );
}

#[test]
fn caps_drop_the_oldest_and_count_them() {
    let mut log = WsLog::with_caps(3, 1 << 20);
    let batch: Vec<_> = (0..5).map(|i| got(i, &format!("m{i}"))).collect();
    log.absorb(&WsBatch::new(batch, 0));
    assert_eq!(
        log.events().map(|e| e.data.as_str()).collect::<Vec<_>>(),
        ["m2", "m3", "m4"]
    );
    assert_eq!(log.dropped(), 2);
    let mut by_bytes = WsLog::with_caps(100, 10);
    by_bytes.absorb(&WsBatch::new(vec![got(0, "123456"), got(1, "abcdef")], 0));
    assert_eq!(
        by_bytes
            .events()
            .map(|e| e.data.as_str())
            .collect::<Vec<_>>(),
        ["abcdef"]
    );
    assert_eq!(by_bytes.dropped(), 1);
}

#[test]
fn rows_show_direction_time_size_and_kind() {
    let mut sent = ev(
        0,
        WsDirection::Outgoing,
        WsEventKind::Sent {
            title: Some("hello".into()),
            message_type: "text".into(),
            warnings: Vec::new(),
        },
        "hi",
    );
    let row = ws_row(&sent);
    assert_eq!(
        (
            row.marker,
            row.label.as_str(),
            row.preview.as_str(),
            row.size.as_str()
        ),
        ("↑", "hello", "hi", "2 B")
    );
    assert_eq!(row.time, clock_label(at()));
    sent.kind = WsEventKind::Sent {
        title: None,
        message_type: "text".into(),
        warnings: Vec::new(),
    };
    assert_eq!(ws_row(&sent).label, "text");
    let bin = ev(
        1,
        WsDirection::Incoming,
        WsEventKind::Received { binary: true },
        "00 01 ff",
    );
    let row = ws_row(&bin);
    assert_eq!(
        (row.marker, row.label.as_str(), row.preview.as_str()),
        ("↓", "binary", "00 01 ff")
    );
    let closed = |code, reason: &str, by| {
        ev(
            2,
            WsDirection::Info,
            WsEventKind::Closed {
                code,
                reason: reason.into(),
                by,
            },
            reason,
        )
    };
    // Core stores the close reason as the event's data too; the label already shows it,
    // so the row's preview stays empty rather than repeating it.
    let row = ws_row(&closed(Some(4001), "bye", ClosedBy::Server));
    assert_eq!(
        (row.label.as_str(), row.preview.as_str()),
        ("Closed 4001 bye, by the server", "")
    );
    assert_eq!(
        ws_row(&closed(Some(1000), "", ClosedBy::Client)).label,
        "Closed 1000, by you"
    );
    assert_eq!(
        ws_row(&closed(None, "", ClosedBy::Dropped)).label,
        "Connection dropped"
    );
    let open = ev(
        3,
        WsDirection::Info,
        WsEventKind::Opened {
            status: 101,
            headers: Vec::new(),
            protocol: Some("chat".into()),
        },
        "101 Switching Protocols",
    );
    let row = ws_row(&open);
    assert_eq!(
        (row.marker, row.label.as_str(), row.size.as_str()),
        ("·", "Connected (chat)", "")
    );
}

#[test]
fn previews_are_one_cut_line_and_truncation_is_marked() {
    let long = format!("{}\nsecond", "x".repeat(300));
    assert_eq!(
        ws_row(&got(0, &long)).preview,
        format!("{}…", "x".repeat(200))
    );
    let cut = WsEvent::new(
        1,
        at(),
        WsDirection::Incoming,
        WsEventKind::Received { binary: false },
        "abc".into(),
        5_000_000,
        true,
    );
    let row = ws_row(&cut);
    assert!(row.truncated);
    assert_eq!(
        row.size, "4.8 MB",
        "the size is the wire size, not the shown text"
    );
}

#[test]
fn expanded_bodies_pretty_print_json_and_search_finds_rows() {
    assert_eq!(
        expanded(&got(0, "{\"a\":1}")),
        apinata_app::body_text::beautify_json("{\"a\":1}").unwrap()
    );
    assert_eq!(expanded(&got(0, "plain {")), "plain {");
    let mut log = WsLog::new();
    log.absorb(&WsBatch::new(
        vec![got(0, "Alpha"), got(1, "beta"), got(2, "ALPHABET")],
        0,
    ));
    assert_eq!(log.find("alpha"), [0, 2]);
    assert_eq!(log.find(""), [0, 1, 2]);
    assert!(log.find("zeta").is_empty());
}

#[test]
fn counters_track_rows_appended_and_evicted_and_rows_index_directly() {
    let mut log = WsLog::with_caps(3, 1 << 20);
    log.absorb(&WsBatch::new(
        (0..5).map(|n| got(n, &format!("m{n}"))).collect(),
        0,
    ));
    assert_eq!((log.appended(), log.evicted()), (5, 2));
    assert_eq!(log.entry(0).map(|(_, e)| e.seq), Some(2));
    assert_eq!(log.entry(2).map(|(_, e)| e.data.as_str()), Some("m4"));
    assert!(log.entry(3).is_none());
    assert!(log.matches(2, "m4") && !log.matches(1, "m4"));
    log.clear();
    assert_eq!(
        (log.appended(), log.evicted()),
        (5, 5),
        "Clear counts its rows as evicted"
    );
}

#[test]
fn a_row_marks_hidden_characters_in_its_label_and_preview() {
    let sent = ev(
        0,
        WsDirection::Outgoing,
        WsEventKind::Sent {
            title: Some("pi\u{202e}ng".to_owned()),
            message_type: "text".to_owned(),
            warnings: Vec::new(),
        },
        "a\u{202e}b\u{200b}c",
    );
    let row = ws_row(&sent);
    assert_eq!(row.label, "pi\u{fffd}ng");
    assert_eq!(row.preview, "a\u{fffd}b\u{fffd}c");
    assert_eq!(
        sent.data, "a\u{202e}b\u{200b}c",
        "the stored event stays raw"
    );
    let mut log = WsLog::new();
    log.absorb(&WsBatch::new(vec![sent], 0));
    assert_eq!(log.row(0).map(|r| r.label).as_deref(), Some("pi\u{fffd}ng"));
    assert_eq!(
        log.find("a\u{202e}b"),
        [0],
        "search still reads the raw data"
    );
}

#[test]
fn a_sent_or_emitted_row_carries_its_warnings_and_a_clean_one_none() {
    let warned = vec![apinata_core::Warning::HiddenCharactersOmitted(2)];
    let line = "Hidden characters in 2 more places are not listed";
    let sent = ev(
        0,
        WsDirection::Outgoing,
        WsEventKind::Sent {
            title: None,
            message_type: "text".to_owned(),
            warnings: warned.clone(),
        },
        "hi",
    );
    assert_eq!(ws_row(&sent).warnings, [line]);
    let emitted = ev(
        1,
        WsDirection::Outgoing,
        WsEventKind::Emitted {
            title: None,
            event: "e".to_owned(),
            ack_id: None,
            warnings: warned,
        },
        "[1]",
    );
    assert_eq!(ws_row(&emitted).warnings, [line]);
    let clean = ev(
        2,
        WsDirection::Outgoing,
        WsEventKind::Sent {
            title: None,
            message_type: "text".to_owned(),
            warnings: Vec::new(),
        },
        "hi",
    );
    assert!(ws_row(&clean).warnings.is_empty());
    assert!(ws_row(&got(3, "x")).warnings.is_empty());
}
