//! A gRPC schema by server reflection: one bidi stream over the executor's send path, asking
//! `grpc.reflection.v1` first and `v1alpha` when the server does not offer v1.

use std::collections::{HashMap, HashSet};
use std::time::Duration;

use prost::Message as _;
use prost_reflect::prost_types::FileDescriptorProto;
use tokio::sync::mpsc;
use tonic::client::Grpc;
use tonic::codec::Streaming;
use tonic::{Code, Status};
use tonic_prost::ProstCodec;
use tonic_reflection::pb::v1::server_reflection_request::MessageRequest;
use tonic_reflection::pb::v1::server_reflection_response::MessageResponse;
use tonic_reflection::pb::v1::{ServerReflectionRequest, ServerReflectionResponse};

use crate::cancel::CancelHandle;
use crate::execute::{ExecError, Executor};
use crate::grpc::event::grpc_status_name;
use crate::grpc::protos;
use crate::grpc::schema::{GrpcSchema, GrpcSchemaError, MAX_FILES, cut, server_text};
use crate::grpc::session::{add_metadata, exec_error};
use crate::grpc::source::{Kind, SchemaSource};
use crate::grpc::target::GrpcTarget;
use crate::grpc::transport::ExecService;

const V1: &str = "/grpc.reflection.v1.ServerReflection/ServerReflectionInfo";
const V1ALPHA: &str = "/grpc.reflection.v1alpha.ServerReflection/ServerReflectionInfo";

/// The largest reflection answer accepted.
const MAX_REPLY: usize = 4 << 20;

/// The most descriptor bytes one walk takes in, resends included.
pub(crate) const MAX_BYTES: u64 = 16 << 20;

/// The most services a listing may name once reflection's own are left out.
pub(crate) const MAX_SERVICES: usize = 1000;

/// The most characters of a service's name kept in a failure, leaving room for the reason.
const MAX_SERVICE_NAME: usize = 100;

/// The gRPC code a reflection `ErrorResponse` uses for a method it does not offer.
const UNIMPLEMENTED: i32 = Code::Unimplemented as i32;

impl GrpcSchema {
    /// The schema a proto source compiles to; None for a reflection source. Needs a tokio
    /// runtime, since the compile runs on its blocking pool.
    ///
    /// # Errors
    /// The proto errors [`Executor::grpc_schema`] lists for a proto source, inside the `Some`.
    pub async fn from_protos(source: &SchemaSource) -> Option<Result<GrpcSchema, GrpcSchemaError>> {
        match source.kind() {
            Kind::Reflection => None,
            Kind::Protos {
                scope,
                file,
                import_paths,
            } => Some(protos::compile(scope.clone(), file.clone(), import_paths.clone()).await),
        }
    }
}

impl Executor {
    /// Builds the schema `source` names; reflection asks `target`'s server, sending the
    /// target's metadata and auth.
    ///
    /// # Errors
    /// [`GrpcSchemaError::NoReflection`] when the server offers neither reflection version,
    /// [`GrpcSchemaError::ReflectionTimeout`] when an answer or the whole walk takes too long,
    /// [`GrpcSchemaError::Reflection`] for any other failure of the exchange,
    /// [`GrpcSchemaError::TooManyServices`], [`GrpcSchemaError::TooLarge`] and
    /// [`GrpcSchemaError::TooManyFiles`] when the server sends more than the walk's caps, and the
    /// schema checks' own errors for the descriptors the server sent. A proto source fails with
    /// [`GrpcSchemaError::ProtoMissing`], [`GrpcSchemaError::ProtoFile`],
    /// [`GrpcSchemaError::FileTooLarge`], [`GrpcSchemaError::TooLarge`],
    /// [`GrpcSchemaError::Outside`] or [`GrpcSchemaError::Editions`].
    pub async fn grpc_schema(
        &self,
        target: &GrpcTarget,
        source: SchemaSource,
    ) -> Result<GrpcSchema, GrpcSchemaError> {
        if let Some(compiled) = GrpcSchema::from_protos(&source).await {
            return compiled;
        }
        // v1alpha is only a fallback for a server that refuses v1 outright; any other v1
        // failure is the answer.
        let both = async {
            match reflect(self, target, source.per_exchange(), V1).await {
                Err(Walk::NotOffered) => {}
                done => return done.map_err(Walk::into_error),
            }
            reflect(self, target, source.per_exchange(), V1ALPHA)
                .await
                .map_err(Walk::into_error)
        };
        tokio::time::timeout(source.whole_walk(), both)
            .await
            .unwrap_or(Err(GrpcSchemaError::ReflectionTimeout))
    }
}

/// Why one version's walk ended without a schema.
enum Walk {
    /// The server does not offer this reflection version.
    NotOffered,
    Failed(GrpcSchemaError),
}

impl Walk {
    fn into_error(self) -> GrpcSchemaError {
        match self {
            Walk::NotOffered => GrpcSchemaError::NoReflection,
            Walk::Failed(e) => e,
        }
    }
}

impl From<GrpcSchemaError> for Walk {
    fn from(e: GrpcSchemaError) -> Walk {
        Walk::Failed(e)
    }
}

/// Walks one reflection version at `path`: list the services, ask for each one's file, then
/// fetch missing imports by name until none is missing.
async fn reflect(
    exec: &Executor,
    target: &GrpcTarget,
    timeout: Duration,
    path: &'static str,
) -> Result<GrpcSchema, Walk> {
    // The guard resets the request stream when the walk ends by any path.
    let (stop, _request_stream) = CancelHandle::new().child_until_dropped();
    let mut grpc =
        Grpc::new(ExecService::new(exec, target, stop)).max_decoding_message_size(MAX_REPLY);
    let (sender, queue) = mpsc::channel::<ServerReflectionRequest>(1);
    let requests = futures_util::stream::unfold(queue, |mut queue| async move {
        queue.recv().await.map(|message| (message, queue))
    });
    let mut request = tonic::Request::new(requests);
    add_metadata(request.metadata_mut(), target).map_err(|e| failed(e.to_string()))?;

    // The listing is queued before the stream opens, so opening and its answer are one
    // exchange under one timeout.
    let _ = sender
        .send(ask_for(MessageRequest::ListServices(String::new())))
        .await;
    let open = async {
        grpc.ready().await.map_err(Status::from_error)?;
        let path = http::uri::PathAndQuery::from_static(path);
        let mut replies = grpc
            .streaming(request, path, ProstCodec::default())
            .await?
            .into_inner();
        let first = replies.message().await?;
        Ok::<_, Status>((replies, first))
    };
    let (replies, first) = match tokio::time::timeout(timeout, open).await {
        Err(_) => return Err(GrpcSchemaError::ReflectionTimeout.into()),
        Ok(Err(status)) if status.code() == Code::Unimplemented => return Err(Walk::NotOffered),
        Ok(Err(status)) => return Err(from_status(&status).into()),
        Ok(Ok(opened)) => opened,
    };
    let services = match answer(first)? {
        MessageResponse::ListServicesResponse(list) => list.service,
        MessageResponse::ErrorResponse(e) if e.error_code == UNIMPLEMENTED => {
            return Err(Walk::NotOffered);
        }
        MessageResponse::ErrorResponse(e) => return Err(failed(e.error_message).into()),
        _ => return Err(unexpected().into()),
    };

    // Each kept service costs one request, so a long listing is refused before any is asked.
    let services: Vec<String> = services
        .into_iter()
        .map(|s| s.name)
        .filter(|name| !name.starts_with("grpc.reflection."))
        .collect();
    if services.len() > MAX_SERVICES {
        return Err(GrpcSchemaError::TooManyServices { max: MAX_SERVICES }.into());
    }

    let mut walk = Walker {
        sender,
        replies,
        timeout,
        received: 0,
        files: Vec::new(),
        held: HashMap::new(),
    };
    for service in services {
        match walk
            .ask(MessageRequest::FileContainingSymbol(service.clone()))
            .await?
        {
            MessageResponse::FileDescriptorResponse(r) => walk.take_all(r.file_descriptor_proto)?,
            MessageResponse::ErrorResponse(e) => {
                let message = format!(
                    "the server could not describe `{}`: {}",
                    cut(&service, MAX_SERVICE_NAME),
                    e.error_message
                );
                return Err(failed(message).into());
            }
            _ => return Err(unexpected().into()),
        }
    }
    loop {
        let missing = walk.missing_imports();
        if missing.is_empty() {
            break;
        }
        for name in missing {
            // An earlier answer in this round may have brought it already.
            if walk.held.contains_key(&name) {
                continue;
            }
            match walk
                .ask(MessageRequest::FileByFilename(name.clone()))
                .await?
            {
                MessageResponse::FileDescriptorResponse(r) => {
                    walk.take_all(r.file_descriptor_proto)?;
                }
                MessageResponse::ErrorResponse(_) => {
                    return Err(GrpcSchemaError::MissingFile {
                        file: server_text(&name),
                    }
                    .into());
                }
                _ => return Err(unexpected().into()),
            }
            if !walk.held.contains_key(&name) {
                return Err(GrpcSchemaError::MissingFile {
                    file: server_text(&name),
                }
                .into());
            }
        }
    }
    let Walker { sender, files, .. } = walk;
    // Dropping the sender half-closes the request stream.
    drop(sender);
    Ok(GrpcSchema::from_files(files)?)
}

/// The open stream and the files received on it so far, each kept with its bytes.
struct Walker {
    sender: mpsc::Sender<ServerReflectionRequest>,
    replies: Streaming<ServerReflectionResponse>,
    timeout: Duration,
    /// Descriptor bytes taken in so far, identical resends included.
    received: u64,
    files: Vec<FileDescriptorProto>,
    held: HashMap<String, Vec<u8>>,
}

impl Walker {
    /// Sends `request` and waits for its one answer; requests and answers pair in order.
    async fn ask(&mut self, request: MessageRequest) -> Result<MessageResponse, GrpcSchemaError> {
        if self.sender.send(ask_for(request)).await.is_err() {
            return Err(failed("the server closed the stream".to_owned()));
        }
        match tokio::time::timeout(self.timeout, self.replies.message()).await {
            Err(_) => Err(GrpcSchemaError::ReflectionTimeout),
            Ok(Err(status)) => Err(from_status(&status)),
            Ok(Ok(reply)) => answer(reply),
        }
    }

    fn take_all(&mut self, files: Vec<Vec<u8>>) -> Result<(), GrpcSchemaError> {
        files.into_iter().try_for_each(|bytes| self.take(bytes))
    }

    /// Holds one encoded file; an identical resend is dropped, other bytes under a held name
    /// are a duplicate. Every byte counts toward the walk's cap, so resends cannot loop free.
    fn take(&mut self, bytes: Vec<u8>) -> Result<(), GrpcSchemaError> {
        self.received = self.received.saturating_add(bytes.len() as u64);
        if self.received > MAX_BYTES {
            return Err(GrpcSchemaError::TooLarge { max: MAX_BYTES });
        }
        let file = FileDescriptorProto::decode(bytes.as_slice()).map_err(|e| {
            GrpcSchemaError::Descriptor {
                message: e.to_string(),
            }
        })?;
        match self.held.get(file.name()) {
            Some(seen) if *seen == bytes => Ok(()),
            Some(_) => Err(GrpcSchemaError::Duplicate {
                file: server_text(file.name()),
            }),
            None if self.held.len() >= MAX_FILES => {
                Err(GrpcSchemaError::TooManyFiles { max: MAX_FILES })
            }
            None => {
                self.held.insert(file.name().to_owned(), bytes);
                self.files.push(file);
                Ok(())
            }
        }
    }

    /// Imports of held files that are not held yet, in first-seen order.
    fn missing_imports(&self) -> Vec<String> {
        let mut seen = HashSet::new();
        self.files
            .iter()
            .flat_map(|f| &f.dependency)
            .filter(|d| !self.held.contains_key(*d) && seen.insert(d.as_str()))
            .cloned()
            .collect()
    }
}

fn ask_for(request: MessageRequest) -> ServerReflectionRequest {
    ServerReflectionRequest {
        host: String::new(),
        message_request: Some(request),
    }
}

/// The answer a reply carries; a stream that ends or a reply without one fails the walk.
fn answer(reply: Option<ServerReflectionResponse>) -> Result<MessageResponse, GrpcSchemaError> {
    reply
        .and_then(|r| r.message_response)
        .ok_or_else(|| failed("the server ended reflection without an answer".to_owned()))
}

/// A reflection failure carrying `message`, which may hold a server's own text, bounded.
fn failed(message: String) -> GrpcSchemaError {
    GrpcSchemaError::Reflection {
        message: server_text(&message),
        reach: None,
    }
}

fn unexpected() -> GrpcSchemaError {
    failed("the server sent an answer of the wrong kind".to_owned())
}

/// A status as a reflection failure: an executor refusal kept typed, else its message, else
/// its source's text, else its code's name.
fn from_status(status: &Status) -> GrpcSchemaError {
    let exec = exec_error(status);
    if let Some(e) = exec.filter(|e| e.is_refusal()) {
        return GrpcSchemaError::Refused(e.clone());
    }
    let message = if status.message().is_empty() {
        std::error::Error::source(status).map_or_else(
            || grpc_status_name(status.code() as i32).to_owned(),
            ToString::to_string,
        )
    } else {
        status.message().to_owned()
    };
    match failed(message) {
        GrpcSchemaError::Reflection { message, .. } => GrpcSchemaError::Reflection {
            message,
            reach: exec.and_then(ExecError::reach_failure),
        },
        other => other,
    }
}
