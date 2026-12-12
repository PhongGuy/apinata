//! The app's stdio fixture serves over its own stdin and stdout and reports its pid.

use crate::support::*;

use apinata_core::{
    Collection, ContextOptions, ExecOptions, Executor, LaunchConsent, McpContent, McpOptions,
    VarContext, prepare_mcp,
};

#[test]
fn the_fixture_serves_its_pid_over_stdio() {
    let spot = tempfile::tempdir().unwrap();
    let marker = spot.path().join("pid");
    let col = stdio_collection(&marker, &[]);
    let c = Collection::open(col.path()).expect("opens");
    let file = c
        .tree()
        .requests()
        .iter()
        .find(|r| r.path().ends_with("local.yml"))
        .expect("local.yml")
        .clone();
    let ctx = VarContext::new(&c, ContextOptions::new()).expect("context");
    let target = prepare_mcp(&file, &ctx, col.path()).expect("resolves");
    let consent = LaunchConsent::for_collection(col.path(), &target).expect("consent");
    let exec = Executor::new(ExecOptions::new()).expect("executor");
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
        .expect("runtime");
    let result = runtime.block_on(async {
        let session = exec
            .connect_mcp(&target, McpOptions::new().consent(consent))
            .await
            .expect("connects");
        let result = session.call_tool("pid", "").await.expect("called");
        session.close().await;
        result
    });
    let Some(McpContent::Text { text }) = result.content.first() else {
        panic!("not text: {:?}", result.content);
    };
    let pid = marker_pid(&marker).expect("the fixture wrote its pid");
    assert_eq!(text.parse::<u32>().ok(), Some(pid));
}

#[test]
fn the_fixture_adds_and_fails() {
    let spot = tempfile::tempdir().unwrap();
    let col = stdio_collection(&spot.path().join("pid"), &[]);
    let c = Collection::open(col.path()).expect("opens");
    let file = c
        .tree()
        .requests()
        .iter()
        .find(|r| r.path().ends_with("local.yml"))
        .unwrap()
        .clone();
    let ctx = VarContext::new(&c, ContextOptions::new()).expect("context");
    let target = prepare_mcp(&file, &ctx, col.path()).expect("resolves");
    let consent = LaunchConsent::for_collection(col.path(), &target).expect("consent");
    let exec = Executor::new(ExecOptions::new()).expect("executor");
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
        .unwrap();
    let (sum, fail) = runtime.block_on(async {
        let session = exec
            .connect_mcp(&target, McpOptions::new().consent(consent))
            .await
            .expect("connects");
        let sum = session
            .call_tool("add", r#"{"a": 1, "b": 2}"#)
            .await
            .expect("add");
        let fail = session.call_tool("fail", "").await.expect("fail");
        session.close().await;
        (sum, fail)
    });
    assert!(matches!(sum.content.first(), Some(McpContent::Text { text }) if text == "3"));
    assert!(fail.is_error);
}
