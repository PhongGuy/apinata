//! A gRPC schema: the services and messages a call is checked and encoded against.

use std::fmt;

use prost_reflect::{DescriptorPool, MethodDescriptor};

use crate::grpc_edit::GrpcMethodType;

/// The services and message types of one or more `.proto` files, as a descriptor pool.
#[derive(Clone)]
#[non_exhaustive]
pub struct GrpcSchema {
    pool: DescriptorPool,
}

/// Why a schema could not be built.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum GrpcSchemaError {
    /// The bytes were not a valid encoded `FileDescriptorSet`.
    #[error("the descriptor set could not be read: {message}")]
    Descriptor {
        /// The decoder's reason.
        message: String,
    },
}

impl GrpcSchema {
    /// Reads an encoded `FileDescriptorSet` (as `protoc --descriptor_set_out` writes).
    ///
    /// # Errors
    /// [`GrpcSchemaError::Descriptor`] when the bytes do not decode or the files do not link.
    pub fn from_descriptor_set(bytes: &[u8]) -> Result<GrpcSchema, GrpcSchemaError> {
        DescriptorPool::decode(bytes)
            .map(|pool| GrpcSchema { pool })
            .map_err(|e| GrpcSchemaError::Descriptor {
                message: e.to_string(),
            })
    }

    /// The shape of `rpc` (`/package.Service/Method`, leading `/` optional); None when absent.
    pub fn method_type(&self, rpc: &str) -> Option<GrpcMethodType> {
        let method = self.method(rpc)?;
        Some(
            match (method.is_client_streaming(), method.is_server_streaming()) {
                (false, false) => GrpcMethodType::Unary,
                (false, true) => GrpcMethodType::ServerStreaming,
                (true, false) => GrpcMethodType::ClientStreaming,
                (true, true) => GrpcMethodType::BidiStreaming,
            },
        )
    }

    /// The descriptor of `rpc`: the service's full name, a `/`, then the method's name.
    pub(crate) fn method(&self, rpc: &str) -> Option<MethodDescriptor> {
        let path = rpc.strip_prefix('/').unwrap_or(rpc);
        let (service, method) = path.split_once('/')?;
        self.pool
            .get_service_by_name(service)?
            .methods()
            .find(|m| m.name() == method)
    }
}

impl fmt::Debug for GrpcSchema {
    // The file names identify a schema; its full descriptors would flood any log.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let files: Vec<String> = self
            .pool
            .files()
            .map(|file| file.name().to_owned())
            .collect();
        f.debug_struct("GrpcSchema").field("files", &files).finish()
    }
}
