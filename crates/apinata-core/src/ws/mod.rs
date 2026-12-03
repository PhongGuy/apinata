//! WebSocket items: resolving an item to a handshake, the raw upgrade, and the session.

#[cfg(test)]
#[path = "../../tests/common/ws_peer.rs"]
pub(crate) mod test_peer;

pub(crate) mod collect;
pub(crate) mod connect;
pub(crate) mod event;
pub(crate) mod session;
pub(crate) mod target;
pub(crate) mod upgrade;
