//! The tab's copy of a gRPC call's events and how each reads as a row.

use apinata_app::grpc_log::{GrpcTabLog, grpc_expanded, grpc_row};
use apinata_core::{GrpcBatch, GrpcEvent, GrpcEventKind};
use std::time::{Duration, SystemTime};

fn at() -> SystemTime {
    SystemTime::UNIX_EPOCH + Duration::from_secs(1_700_000_000)
}

fn ev(seq: u64, kind: GrpcEventKind, data: &str) -> GrpcEvent {
    GrpcEvent::new(seq, at(), kind, data.to_owned(), data.len() as u64, false)
}

fn md(pairs: &[(&str, &str)]) -> Vec<(String, String)> {
    pairs
        .iter()
        .map(|(n, v)| ((*n).to_owned(), (*v).to_owned()))
        .collect()
}

#[test]
fn absorb_skips_seen_events_and_counts_drops() {
    let mut log = GrpcTabLog::new();
    let first = vec![ev(0, GrpcEventKind::Connecting, "grpc://h /a.B/C")];
    log.absorb(&GrpcBatch::new(first.clone(), 0));
    let again = vec![first[0].clone(), ev(1, GrpcEventKind::Received, "{}")];
    log.absorb(&GrpcBatch::new(again, 3));
    assert_eq!(log.events().len(), 2);
    assert_eq!(log.next_seq(), 2);
    assert_eq!(log.dropped(), 3);
}

#[test]
fn caps_evict_the_oldest_but_keep_the_newest() {
    let mut log = GrpcTabLog::with_caps(2, 1 << 20);
    let events = (0..3)
        .map(|i| ev(i, GrpcEventKind::Received, "{}"))
        .collect();
    log.absorb(&GrpcBatch::new(events, 0));
    let seqs: Vec<u64> = log.events().map(|e| e.seq).collect();
    assert_eq!(seqs, [1, 2]);
    assert_eq!(log.dropped(), 1);
    let mut tiny = GrpcTabLog::with_caps(10, 4);
    tiny.absorb(&GrpcBatch::new(
        vec![ev(0, GrpcEventKind::Received, "0123456789")],
        0,
    ));
    assert_eq!(
        tiny.events().len(),
        1,
        "the newest stays even over the byte cap"
    );
}

#[test]
fn get_reads_a_kept_event_by_its_row() {
    let mut log = GrpcTabLog::with_caps(2, 1 << 20);
    let events = (0..3)
        .map(|i| ev(i, GrpcEventKind::Received, "{}"))
        .collect();
    log.absorb(&GrpcBatch::new(events, 0));
    let seqs = [log.get(0), log.get(1), log.get(2)].map(|e| e.map(|e| e.seq));
    assert_eq!(seqs, [Some(1), Some(2), None]);
}

#[test]
fn restart_reads_from_zero_and_clear_keeps_the_cursor() {
    let mut log = GrpcTabLog::new();
    log.absorb(&GrpcBatch::new(
        vec![ev(0, GrpcEventKind::Received, "{}")],
        1,
    ));
    log.clear();
    assert_eq!((log.events().len(), log.next_seq()), (0, 1));
    log.restart();
    assert_eq!(
        (log.events().len(), log.next_seq(), log.dropped()),
        (0, 0, 0)
    );
}

#[test]
fn rows_mark_direction_and_name_the_status() {
    let sent = grpc_row(&ev(
        1,
        GrpcEventKind::Sent {
            index: 0,
            warnings: Vec::new(),
        },
        "{\"text\":\"hi\"}",
    ));
    assert_eq!((sent.marker, sent.label.as_str()), ("↑", ""));
    assert_eq!(sent.preview, "{\"text\":\"hi\"}");
    assert!(!sent.size.is_empty());
    let got = grpc_row(&ev(2, GrpcEventKind::Received, "{}"));
    assert_eq!(got.marker, "↓");
    let headers = GrpcEventKind::Headers {
        metadata: md(&[("x-head", "h"), ("a", "b")]),
    };
    let row = grpc_row(&ev(3, headers, ""));
    assert_eq!((row.marker, row.label.as_str()), ("·", "Headers"));
    assert_eq!(row.preview, "x-head: h, a: b");
    assert!(row.size.is_empty());
    let trailers = GrpcEventKind::Trailers {
        status: 5,
        message: "no such thing".into(),
        metadata: md(&[("x-why", "gone")]),
    };
    let row = grpc_row(&ev(4, trailers, "NOT_FOUND: no such thing"));
    assert_eq!(row.label, "NOT_FOUND: no such thing");
    assert_eq!(row.preview, "x-why: gone");
    assert_eq!(
        grpc_row(&ev(5, GrpcEventKind::Error, "boom")).label,
        "Error"
    );
    assert_eq!(
        grpc_row(&ev(0, GrpcEventKind::Connecting, "u")).label,
        "Connecting"
    );
}

#[test]
fn expanded_pretty_prints_messages_and_lists_metadata() {
    let sent = ev(
        1,
        GrpcEventKind::Sent {
            index: 0,
            warnings: Vec::new(),
        },
        "{\"a\":1}",
    );
    assert_eq!(grpc_expanded(&sent), "{\n  \"a\": 1\n}");
    let trailers = GrpcEventKind::Trailers {
        status: 0,
        message: String::new(),
        metadata: md(&[("x-a", "1"), ("x-b", "2")]),
    };
    assert_eq!(grpc_expanded(&ev(2, trailers, "OK")), "x-a: 1\nx-b: 2");
    let bare = GrpcEventKind::Trailers {
        status: 0,
        message: String::new(),
        metadata: Vec::new(),
    };
    assert_eq!(grpc_expanded(&ev(3, bare, "OK")), "OK");
    assert_eq!(
        grpc_expanded(&ev(4, GrpcEventKind::Received, "not json")),
        "not json"
    );
}

#[test]
fn a_multi_line_preview_is_marked_as_cut() {
    let row = grpc_row(&ev(1, GrpcEventKind::Error, "first line\nsecond line"));
    assert_eq!(row.preview, "first line\u{2026}");
    let row = grpc_row(&ev(2, GrpcEventKind::Received, "{\n  \"a\": 1\n}"));
    assert_eq!(row.preview, "{\u{2026}");
}

#[test]
fn a_row_marks_hidden_characters_in_its_preview() {
    let event = ev(0, GrpcEventKind::Error, "a\u{202e}b");
    assert_eq!(grpc_row(&event).preview, "a\u{fffd}b");
    assert_eq!(event.data, "a\u{202e}b", "the stored event stays raw");
}

#[test]
fn a_sent_row_carries_its_warnings_and_a_clean_one_none() {
    let sent = ev(
        1,
        GrpcEventKind::Sent {
            index: 0,
            warnings: vec![apinata_core::Warning::HiddenCharactersOmitted(1)],
        },
        "{}",
    );
    assert_eq!(
        grpc_row(&sent).warnings,
        ["Hidden characters in 1 more place are not listed"]
    );
    let clean = ev(
        2,
        GrpcEventKind::Sent {
            index: 1,
            warnings: Vec::new(),
        },
        "{}",
    );
    assert!(grpc_row(&clean).warnings.is_empty());
    assert!(
        grpc_row(&ev(3, GrpcEventKind::Received, "{}"))
            .warnings
            .is_empty()
    );
}
