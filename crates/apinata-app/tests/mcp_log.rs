//! The tab's copy of an MCP session's events, how each reads as a row, and results as blocks.

use apinata_app::log_feed::clock_label;
use apinata_app::mcp_log::{McpTabLog, mcp_row};
use apinata_app::mcp_result::result_blocks;
use apinata_core::{
    McpBatch, McpCallResult, McpContent, McpDirection, McpEvent, McpEventKind, derived_secrets,
};
use std::time::{Duration, SystemTime};

fn at() -> SystemTime {
    SystemTime::UNIX_EPOCH + Duration::from_secs(1_700_000_000)
}

fn ev(seq: u64, direction: McpDirection, kind: McpEventKind, data: &str) -> McpEvent {
    McpEvent::new(
        seq,
        at(),
        direction,
        kind,
        data.to_owned(),
        data.len() as u64,
        false,
    )
}

fn sent(seq: u64, method: &str) -> McpEvent {
    let kind = McpEventKind::Sent {
        method: Some(method.to_owned()),
    };
    ev(seq, McpDirection::Outgoing, kind, "{\"jsonrpc\":\"2.0\"}")
}

#[test]
fn absorb_appends_new_events_and_skips_ones_already_held() {
    let mut log = McpTabLog::new();
    log.absorb(&McpBatch::new(
        vec![sent(0, "initialize"), sent(1, "tools/list")],
        0,
    ));
    assert_eq!(log.next_seq(), 2);
    log.absorb(&McpBatch::new(
        vec![sent(1, "tools/list"), sent(2, "tools/call")],
        0,
    ));
    let seqs: Vec<u64> = log.events().map(|e| e.seq).collect();
    assert_eq!(seqs, [0, 1, 2]);
    assert_eq!(log.next_seq(), 3);
}

#[test]
fn the_tab_log_keeps_the_newest_within_its_caps_and_counts_the_rest() {
    let mut log = McpTabLog::with_caps(2, 1 << 20);
    log.absorb(&McpBatch::new((0..5).map(|i| sent(i, "ping")).collect(), 3));
    let seqs: Vec<u64> = log.events().map(|e| e.seq).collect();
    assert_eq!(seqs, [3, 4]);
    assert_eq!(
        log.dropped(),
        6,
        "3 the session evicted plus 3 the tab evicted"
    );
}

#[test]
fn restart_empties_the_log_for_a_new_session() {
    let mut log = McpTabLog::new();
    log.absorb(&McpBatch::new(vec![sent(0, "initialize")], 2));
    log.restart();
    assert_eq!(
        (log.events().len(), log.next_seq(), log.dropped()),
        (0, 0, 0)
    );
}

#[test]
fn rows_name_the_method_mark_the_direction_and_size_messages() {
    let row = mcp_row(&sent(0, "tools/call"));
    assert_eq!(
        (row.marker, row.label.as_str(), row.size.as_str()),
        ("↑", "tools/call", "17 B")
    );
    assert_eq!(row.time, clock_label(at()));
    let reply = ev(
        1,
        McpDirection::Incoming,
        McpEventKind::Received { method: None },
        "{\"result\":{}}\nsecond line",
    );
    let row = mcp_row(&reply);
    assert_eq!((row.marker, row.label.as_str()), ("↓", "response"));
    assert_eq!(row.preview, "{\"result\":{}}");
    let note = McpEventKind::Notification {
        method: "notifications/message".into(),
    };
    assert_eq!(
        mcp_row(&ev(2, McpDirection::Incoming, note, "{}")).label,
        "notifications/message"
    );
    let refused = McpEventKind::Refused {
        method: "sampling/createMessage".into(),
    };
    assert_eq!(
        mcp_row(&ev(3, McpDirection::Info, refused, "")).label,
        "Refused sampling/createMessage"
    );
    let row = mcp_row(&ev(
        4,
        McpDirection::Info,
        McpEventKind::Connected,
        "fixture 1.2.3",
    ));
    assert_eq!(
        (row.marker, row.label.as_str(), row.size.as_str()),
        ("·", "Connected", "")
    );
}

#[test]
fn result_blocks_name_each_kind_pretty_print_json_and_end_with_structured_content() {
    let result = McpCallResult::new(
        false,
        vec![
            McpContent::Text { text: "3".into() },
            McpContent::Text {
                text: "{\"a\":1}".into(),
            },
            McpContent::Image {
                mime_type: "image/png".into(),
                data: "AAAA".into(),
            },
            McpContent::Resource {
                uri: "file:///readme.md".into(),
                mime_type: Some("text/markdown".into()),
                text: Some("# Hi".into()),
            },
            McpContent::ResourceLink {
                uri: "file:///b".into(),
                name: "b".into(),
            },
            McpContent::Other {
                kind: "widget".into(),
                json: "{\"type\":\"widget\"}".into(),
            },
        ],
        Some("{\"sum\":3}".into()),
    );
    let blocks = result_blocks(&result, &[]);
    let labels: Vec<&str> = blocks.iter().map(|b| b.label.as_str()).collect();
    assert_eq!(
        labels,
        [
            "Text",
            "JSON",
            "Image (image/png)",
            "Resource file:///readme.md",
            "Resource link",
            "widget",
            "Structured content"
        ]
    );
    assert_eq!(blocks[0].body, "3", "a bare JSON scalar stays text");
    assert_eq!(blocks[1].body, "{\n  \"a\": 1\n}");
    assert_eq!(blocks[2].body, "4 B of base64 data");
    assert_eq!(blocks[3].body, "# Hi");
    assert_eq!(blocks[4].body, "b file:///b");
    assert_eq!(blocks[5].body, "{\"type\":\"widget\"}");
    assert_eq!(blocks[6].body, "{\n  \"sum\": 3\n}");
}

#[test]
fn result_blocks_mask_echoed_secrets() {
    let text = McpContent::Text {
        text: "token s3cret-value rejected".into(),
    };
    let result = McpCallResult::new(true, vec![text], None);
    let blocks = result_blocks(&result, &derived_secrets(&["s3cret-value".to_owned()]));
    assert_eq!(blocks[0].body, "token [redacted] rejected");
}

#[test]
fn a_row_marks_hidden_characters_in_its_label_and_preview() {
    let kind = McpEventKind::Notification {
        method: "no\u{202e}te".to_owned(),
    };
    let event = ev(0, McpDirection::Incoming, kind, "x\u{2066}y");
    let row = mcp_row(&event);
    assert_eq!(row.label, "no\u{fffd}te");
    assert_eq!(row.preview, "x\u{fffd}y");
    assert_eq!(event.data, "x\u{2066}y", "the stored event stays raw");
}
