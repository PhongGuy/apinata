//! gRPC items: resolving an item to its call target, its schema, its message codec and its
//! call log.

#[cfg(test)]
#[path = "../../tests/common/grpc_server.rs"]
pub(crate) mod test_server;

#[expect(dead_code, reason = "the gRPC call encodes and decodes through it")]
pub(crate) mod codec;
#[cfg_attr(
    not(test),
    expect(dead_code, reason = "the gRPC session logs through it")
)]
pub(crate) mod event;
pub(crate) mod schema;
pub(crate) mod target;
#[cfg_attr(
    not(test),
    expect(dead_code, reason = "the gRPC session calls through it")
)]
pub(crate) mod transport;
