//! `apinata mcp-call` judging each call with the request's assertions and scripts, as `run`
//! judges its rows: the printed checks, the exit code, the script flags and masking.

use crate::common::apinata;
use crate::common::mcp_peer::{collection, http_block, http_peer, item, mcp_call};

const SUM: (&str, &str, &str) = ("sum", "add", r#"{"a": 1, "b": 2}"#);

#[test]
fn mcp_call_help_lists_the_script_flags() {
    let out = apinata()
        .args(["mcp-call", "--help"])
        .output()
        .expect("runs");
    let help = String::from_utf8_lossy(&out.stdout);
    for flag in [
        "--no-scripts",
        "--script-timeout",
        "--allow-packages",
        "--allow-fs ",
        "--allow-fs-write",
    ] {
        assert!(help.contains(flag), "mcp-call --help lacks {flag}: {help}");
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_absolute_write_folder_exits_3_before_connecting() {
    let url = http_peer().await;
    let dir = collection(&item(&http_block(&url), &[SUM], ""));
    let ran = mcp_call(
        dir.path(),
        &["peer.yml", "--call", "sum", "--allow-fs-write", "/tmp"],
        &[],
    )
    .await;
    assert_eq!(ran.code, Some(3), "{}", ran.stderr);
    assert!(
        ran.stderr
            .contains("--allow-fs-write /tmp: give the folder relative to the collection root"),
        "{}",
        ran.stderr
    );
    assert!(!ran.stderr.contains("connected:"), "{}", ran.stderr);
}
