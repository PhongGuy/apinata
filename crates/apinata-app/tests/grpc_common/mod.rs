//! Core's gRPC test servers, mounted as `crate::common` because the reflection server
//! imports its sibling by that path.
#[path = "../../../apinata-core/tests/common/grpc_server.rs"]
pub mod grpc_server;
#[path = "../../../apinata-core/tests/common/reflection_server.rs"]
pub mod reflection_server;
