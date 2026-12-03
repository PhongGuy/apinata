//! Peak memory of one session under a flood, measured by hand for the ring's bounds. Run each
//! test alone so VmHWM is its own:
//! `--test integration websocket_flood::NAME -- --ignored --exact --nocapture`.
#![cfg(target_os = "linux")]

use crate::common::ROOT;
use crate::common::ws_peer::{Frame, Script, Then, peer};
use crate::websocket_session::{connect, item_with};
use apinata_core::{ContextOptions, WsOptions};
use std::time::{Duration, Instant};

const SECRET: &str = "s3cr3t-t0ken-value";

/// A `/proc/self/status` field such as `VmHWM:`, in KiB.
fn status_kib(field: &str) -> u64 {
    let status = std::fs::read_to_string("/proc/self/status").expect("status");
    status
        .lines()
        .find_map(|l| l.strip_prefix(field))
        .and_then(|v| v.trim().trim_end_matches("kB").trim().parse().ok())
        .expect("field")
}

/// Floods one session with `count` text frames of `size` bytes and prints what it cost; the
/// peak growth in KiB. With `secret`, a hidden header value makes every frame pay for masking.
async fn flood(count: usize, size: usize, secret: bool) -> u64 {
    let base = status_kib("VmRSS:");
    let p = peer(Script::open(Then::Say(vec![Frame::Flood { count, size }]))).await;
    let (under, options) = if secret {
        let under = "  headers:\n    - name: X-Key\n      value: \"{{token}}\"\n";
        (
            under,
            ContextOptions::new().sensitive_env_var("token", SECRET),
        )
    } else {
        ("", ContextOptions::new())
    };
    let it = item_with(ROOT, &p.ws("/ws"), under, "", options);
    let s = match connect(&it, WsOptions::new()).await {
        Ok(s) => s,
        Err(e) => panic!("connect failed: {e}"),
    };
    let started = Instant::now();
    // Connecting is seq 0 and Opened seq 1, so the last of `count` frames is seq count + 1.
    let last = count as u64 + 1;
    let drained = async {
        loop {
            if s.events_since(0)
                .events
                .last()
                .is_some_and(|e| e.seq >= last)
            {
                break;
            }
            s.changed().await;
        }
    };
    tokio::time::timeout(Duration::from_secs(300), drained)
        .await
        .expect("flood drained");
    let elapsed = started.elapsed();
    let batch = s.events_since(0);
    let kept: usize = batch.events.iter().map(|e| e.data.len()).sum();
    let peak = status_kib("VmHWM:").saturating_sub(base);
    println!(
        "flood {count} x {size} B (secret: {secret}): peak growth {peak} KiB, kept {} events / {kept} B, dropped {}, {elapsed:?}",
        batch.events.len(),
        batch.dropped
    );
    assert!(kept <= 32 << 20, "kept {kept} B");
    peak
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "measurement; run by hand"]
async fn flood_of_small_messages() {
    let peak = flood(200_000, 1024, false).await;
    assert!(peak < 192 * 1024, "peak growth {peak} KiB");
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "measurement; run by hand"]
async fn flood_of_one_mib_messages() {
    let peak = flood(200, 1 << 20, false).await;
    assert!(peak < 192 * 1024, "peak growth {peak} KiB");
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "measurement; run by hand"]
async fn flood_of_large_messages() {
    let peak = flood(20, 15 << 20, false).await;
    // The peak is bimodal (about 166 or 195 MiB): the peer and the session may hold a frame at once.
    assert!(peak < 256 * 1024, "peak growth {peak} KiB");
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "measurement; run by hand"]
async fn flood_of_large_messages_with_a_secret() {
    let peak = flood(20, 15 << 20, true).await;
    // Masking holds the incoming, owned and masked copies at once; measured peaks were 332 to 362 MiB.
    assert!(peak < 448 * 1024, "peak growth {peak} KiB");
}
