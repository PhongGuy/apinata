//! The load runtime: separate from the app's two-worker runtime, sized to the machine, and
//! aborting its task when the GPUI task is dropped.

use crate::support;

use gpui_kit::TestAppContext;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;
use support::*;

#[gpui_kit::test]
fn load_work_runs_on_its_own_runtime_sized_to_the_machine(cx: &mut TestAppContext) {
    http_ready(cx);
    let task = cx.update(|cx| {
        apinata_app::tokio_bridge::spawn_load(cx, async {
            let handle = tokio::runtime::Handle::current();
            (
                handle.metrics().num_workers(),
                std::thread::current().name().map(str::to_owned),
            )
        })
    });
    let (workers, name) = cx.foreground_executor().block_test(task).expect("joined");
    let cores = std::thread::available_parallelism().map_or(1, |n| n.get());
    assert_eq!(workers, cores);
    assert_eq!(name.as_deref(), Some("apinata-load"));
}

#[gpui_kit::test]
fn dropping_the_task_aborts_the_load_future(cx: &mut TestAppContext) {
    http_ready(cx);
    let reached = Arc::new(AtomicBool::new(false));
    let flag = Arc::clone(&reached);
    let task = cx.update(|cx| {
        apinata_app::tokio_bridge::spawn_load(cx, async move {
            tokio::time::sleep(Duration::from_millis(300)).await;
            flag.store(true, Ordering::SeqCst);
        })
    });
    drop(task);
    // A cancelled GPUI task drops its future, and with it the abort guard, only when the
    // scheduler next reaches it.
    cx.run_until_parked();
    std::thread::sleep(Duration::from_millis(700));
    assert!(!reached.load(Ordering::SeqCst));
}
