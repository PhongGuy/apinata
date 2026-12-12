//! gRPC items: resolving an item to its call target, its schema, its message codec and its
//! call log.

#[cfg(test)]
#[path = "../../tests/common/grpc_server.rs"]
pub(crate) mod test_server;

pub(crate) mod checks;
pub(crate) mod codec;
pub(crate) mod event;
pub(crate) mod protos;
pub(crate) mod reflect;
pub(crate) mod schema;
pub(crate) mod session;
pub(crate) mod source;
pub(crate) mod target;
pub(crate) mod transport;
