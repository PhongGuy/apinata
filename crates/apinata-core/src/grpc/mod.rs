//! gRPC items: resolving an item to its call target, its schema, and its message codec.

#[cfg(test)]
#[path = "../../tests/common/grpc_server.rs"]
pub(crate) mod test_server;

#[expect(dead_code, reason = "the gRPC call encodes and decodes through it")]
pub(crate) mod codec;
pub(crate) mod schema;
pub(crate) mod target;
