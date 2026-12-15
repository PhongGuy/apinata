//! Ctrl+C (and on demand SIGTERM) watched on a thread of its own, so a busy script holding the
//! run's only thread cannot starve the handler. The first signal cancels the run; the second
//! exits 130 at once.

use anyhow::anyhow;
use apinata_core::CancelHandle;

#[cfg(unix)]
type Int = tokio::signal::unix::Signal;
#[cfg(windows)]
type Int = tokio::signal::windows::CtrlC;
#[cfg(unix)]
type Term = tokio::signal::unix::Signal;
/// Windows has no SIGTERM; this stand-in has no values, so it is never registered.
#[cfg(windows)]
enum Term {}
#[cfg(windows)]
impl Term {
    async fn recv(&mut self) -> Option<()> {
        match *self {}
    }
}

#[cfg(unix)]
fn register_int() -> std::io::Result<Int> {
    tokio::signal::unix::signal(tokio::signal::unix::SignalKind::interrupt())
}

#[cfg(windows)]
fn register_int() -> std::io::Result<Int> {
    tokio::signal::windows::ctrl_c()
}

#[cfg(unix)]
fn register_term() -> Option<Term> {
    tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate()).ok()
}

#[cfg(windows)]
fn register_term() -> Option<Term> {
    None
}

async fn recv_term(term: &mut Option<Term>) -> Option<()> {
    match term {
        Some(term) => term.recv().await,
        None => std::future::pending().await,
    }
}

/// The process's one signal watcher: the cancel handle the first signal fires, a latched
/// "heard" flag, and a channel asking the watcher thread to catch SIGTERM too.
pub(crate) struct Interrupt {
    cancel: CancelHandle,
    heard: tokio::sync::watch::Receiver<bool>,
    #[expect(dead_code, reason = "run and watch adopt it next")]
    asks: tokio::sync::mpsc::UnboundedSender<std::sync::mpsc::Sender<()>>,
}

impl Interrupt {
    /// Starts the watcher thread on SIGINT (Ctrl+C on Windows); returns once it is registered.
    pub(crate) fn install() -> anyhow::Result<Interrupt> {
        let cancel = CancelHandle::new();
        let (fire, heard) = tokio::sync::watch::channel(false);
        let (asks, mut term_asks) =
            tokio::sync::mpsc::unbounded_channel::<std::sync::mpsc::Sender<()>>();
        let (ready, installed) = std::sync::mpsc::channel();
        let on_signal = cancel.clone();
        std::thread::Builder::new()
            .name("interrupt".to_owned())
            .spawn(move || {
                let Ok(runtime) = tokio::runtime::Builder::new_current_thread()
                    .enable_all()
                    .build()
                else {
                    return;
                };
                runtime.block_on(async move {
                    let Ok(mut int) = register_int() else {
                        return;
                    };
                    let _ = ready.send(());
                    let mut term: Option<Term> = None;
                    let mut heard_once = false;
                    // SIGINT and SIGTERM share one count; a SIGTERM request is answered in
                    // between signals and does not count as one.
                    loop {
                        tokio::select! {
                            _ = int.recv() => {}
                            Some(()) = recv_term(&mut term) => {}
                            Some(ack) = term_asks.recv() => {
                                if term.is_none() {
                                    term = register_term();
                                }
                                let _ = ack.send(());
                                continue;
                            }
                        }
                        if heard_once {
                            std::process::exit(i32::from(crate::EXIT_INTERRUPTED));
                        }
                        heard_once = true;
                        // Heard before cancelled, so a select on `wait` wins over the run ending.
                        fire.send_replace(true);
                        on_signal.cancel();
                    }
                });
            })?;
        installed
            .recv()
            .map_err(|_| anyhow!("cannot watch for Ctrl+C"))?;
        Ok(Interrupt {
            cancel,
            heard,
            asks,
        })
    }

    /// Also stop on SIGTERM from now on; idempotent, returns once registered. A no-op on Windows.
    #[expect(dead_code, reason = "run and watch adopt it next")]
    pub(crate) fn terminate_too(&self) -> anyhow::Result<()> {
        // The watcher thread answers at once, so the brief block on this thread is harmless.
        let (ack, done) = std::sync::mpsc::channel();
        self.asks
            .send(ack)
            .map_err(|_| anyhow!("cannot watch for SIGTERM"))?;
        done.recv().map_err(|_| anyhow!("cannot watch for SIGTERM"))
    }

    /// A clone of the handle the first signal cancels.
    pub(crate) fn cancel_handle(&self) -> CancelHandle {
        self.cancel.clone()
    }

    /// Whether the first signal has arrived.
    #[expect(dead_code, reason = "run and watch adopt it next")]
    pub(crate) fn heard(&self) -> bool {
        *self.heard.borrow()
    }

    /// Resolves once the first signal has arrived, at once if it already has; never otherwise.
    pub(crate) async fn wait(&self) {
        let mut heard = self.heard.clone();
        if heard.wait_for(|h| *h).await.is_err() {
            std::future::pending::<()>().await;
        }
    }
}
