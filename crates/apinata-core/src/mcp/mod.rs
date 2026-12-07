//! MCP items: the connect target, the session's public types and its masked event log.

// The session that reads these lands next; until then only the tests use the crate-private parts.
#[allow(dead_code)]
pub(crate) mod event;
pub(crate) mod target;
#[allow(dead_code)]
pub(crate) mod types;
