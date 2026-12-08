//! A tokio runtime owned by the GPUI app, so tokio-dependent futures (reqwest, timers)
//! can run from GPUI code and be awaited as GPUI tasks.
//!
//! Adapted and modified from Zed's gpui_tokio (crates/gpui_tokio/src/gpui_tokio.rs),
//! Apache-2.0, Copyright Zed Industries.

use std::future::Future;
use std::sync::OnceLock;

use gpui_kit::{App, AppContext, Global, Task};
use tokio::runtime::{Handle, Runtime};
use tokio::task::AbortHandle;

pub use tokio::task::JoinError;

/// Starts a two-worker tokio runtime and stores it as an app global.
// The app cannot run without its runtime, so failing to start one ends it at launch.
#[allow(clippy::expect_used)]
pub fn init(cx: &mut App) {
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()
        .expect("failed to start the tokio runtime");
    let handle = runtime.handle().clone();
    cx.set_global(GlobalTokio {
        runtime: Some(runtime),
        handle,
        load: OnceLock::new(),
    });
}

/// Runs `future` on the tokio runtime and returns a GPUI task resolving to its output.
/// Dropping the returned task aborts the tokio task. Panics if [`init`] was not called.
pub fn spawn<C, F, R>(cx: &C, future: F) -> Task<Result<R, JoinError>>
where
    C: AppContext,
    F: Future<Output = R> + Send + 'static,
    R: Send + 'static,
{
    cx.read_global(|tokio: &GlobalTokio, cx| spawn_on(&tokio.handle, cx, future))
}

/// Runs `future` on the load runtime, building it on first use, and returns a GPUI task
/// resolving to its output. Dropping the task aborts the tokio task. Panics if [`init`] was not called.
pub fn spawn_load<C, F, R>(cx: &C, future: F) -> Task<Result<R, JoinError>>
where
    C: AppContext,
    F: Future<Output = R> + Send + 'static,
    R: Send + 'static,
{
    cx.read_global(|tokio: &GlobalTokio, cx| spawn_on(tokio.load_runtime().handle(), cx, future))
}

fn spawn_on<F, R>(handle: &Handle, cx: &App, future: F) -> Task<Result<R, JoinError>>
where
    F: Future<Output = R> + Send + 'static,
    R: Send + 'static,
{
    let join = handle.spawn(future);
    let guard = AbortOnDrop(join.abort_handle());
    // The guard lives inside the GPUI future, so cancelling that task aborts the
    // tokio one; after a normal join, aborting a finished task is a no-op.
    cx.background_spawn(async move {
        let result = join.await;
        drop(guard);
        result
    })
}

/// Whether [`init`] ran, so [`spawn`] can be called.
pub fn is_running(cx: &App) -> bool {
    cx.has_global::<GlobalTokio>()
}

/// Stops the runtime and forgets it, as app teardown does; [`is_running`] is false after.
pub fn shutdown(cx: &mut App) {
    if cx.has_global::<GlobalTokio>() {
        cx.remove_global::<GlobalTokio>();
    }
}

/// A handle to the app's tokio runtime. Panics if [`init`] was not called.
pub fn handle(cx: &App) -> Handle {
    cx.global::<GlobalTokio>().handle.clone()
}

struct GlobalTokio {
    runtime: Option<Runtime>,
    handle: Handle,
    // Load runs get every core so they never starve the app's own sends; built on first use
    // to keep app start unchanged.
    load: OnceLock<Runtime>,
}

impl GlobalTokio {
    // A load run cannot start without its runtime, as the app cannot without its own.
    #[allow(clippy::expect_used)]
    fn load_runtime(&self) -> &Runtime {
        self.load.get_or_init(|| {
            tokio::runtime::Builder::new_multi_thread()
                .enable_all()
                .thread_name("apinata-load")
                .build()
                .expect("failed to start the load runtime")
        })
    }
}

impl Global for GlobalTokio {}

impl Drop for GlobalTokio {
    // Dropping a runtime blocks on its tasks; at app teardown, abandon them instead.
    fn drop(&mut self) {
        if let Some(runtime) = self.runtime.take() {
            runtime.shutdown_background();
        }
        if let Some(load) = self.load.take() {
            load.shutdown_background();
        }
    }
}

struct AbortOnDrop(AbortHandle);

impl Drop for AbortOnDrop {
    fn drop(&mut self) {
        self.0.abort();
    }
}
