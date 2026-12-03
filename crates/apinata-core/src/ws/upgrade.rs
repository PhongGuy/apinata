//! The raw WebSocket upgrade: the hop loop hands an accepted handshake's IO back through a slot.

use std::sync::{Mutex, PoisonError};

/// An accepted handshake: the upgraded connection and the subprotocol the server chose.
// Unused until the raw upgrade arms of the hop loop fill and drain the slot.
#[allow(dead_code)]
pub(crate) struct Opened {
    pub(crate) io: reqwest::Upgraded,
    pub(crate) protocol: Option<String>,
}

/// Where the hop loop leaves the opened connection for the caller that asked for the upgrade.
#[derive(Default)]
pub(crate) struct RawUpgrade(Mutex<Option<Opened>>);

// Unused until the raw upgrade arms of the hop loop fill and drain the slot.
#[allow(dead_code)]
impl RawUpgrade {
    /// Stores `opened`, replacing whatever the slot held.
    pub(crate) fn put(&self, opened: Opened) {
        *self.0.lock().unwrap_or_else(PoisonError::into_inner) = Some(opened);
    }

    /// Empties the slot, returning what it held.
    pub(crate) fn take(&self) -> Option<Opened> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner).take()
    }
}
