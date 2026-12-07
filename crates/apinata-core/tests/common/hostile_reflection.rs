//! A v1 reflection server answering each request on its stream from a script, for the tests
//! of descriptors a server should never send.
#![allow(dead_code)]

use std::sync::Arc;
use std::time::Duration;

use futures_util::StreamExt as _;
use hyper::body::Incoming;
use prost::Message as _;
use prost_reflect::prost_types::FileDescriptorProto;
use tonic::{Request, Response, Status};
use tonic_reflection::pb::v1::server_reflection_request::MessageRequest;
use tonic_reflection::pb::v1::server_reflection_response::MessageResponse;
use tonic_reflection::pb::v1::{
    ErrorResponse, FileDescriptorResponse, ListServiceResponse, ServerReflectionRequest,
    ServerReflectionResponse, ServiceResponse,
};

use crate::common::reflection_server::{RefServer, V1, spawn};

/// What the server answers one request with.
pub enum Answer {
    Services(Vec<String>),
    Files(Vec<FileDescriptorProto>),
    Raw(Vec<Vec<u8>>),
    Error(String),
    /// An error answer with the given gRPC code.
    ErrorCode(i32, String),
    /// The inner answer, after a pause.
    Late(Duration, Box<Answer>),
    /// Never answers.
    Stall,
}

pub type Script = Arc<dyn Fn(&MessageRequest) -> Answer + Send + Sync>;

fn reply(answer: Answer) -> ServerReflectionResponse {
    let message = match answer {
        Answer::Services(names) => MessageResponse::ListServicesResponse(ListServiceResponse {
            service: names
                .into_iter()
                .map(|name| ServiceResponse { name })
                .collect(),
        }),
        Answer::Files(files) => MessageResponse::FileDescriptorResponse(FileDescriptorResponse {
            file_descriptor_proto: files.iter().map(|f| f.encode_to_vec()).collect(),
        }),
        Answer::Raw(raw) => MessageResponse::FileDescriptorResponse(FileDescriptorResponse {
            file_descriptor_proto: raw,
        }),
        Answer::Error(text) => MessageResponse::ErrorResponse(ErrorResponse {
            error_code: 5,
            error_message: text,
        }),
        Answer::ErrorCode(error_code, error_message) => {
            MessageResponse::ErrorResponse(ErrorResponse {
                error_code,
                error_message,
            })
        }
        // `settle` resolves these before a reply is built.
        Answer::Late(..) | Answer::Stall => MessageResponse::ErrorResponse(ErrorResponse {
            error_code: 13,
            error_message: String::new(),
        }),
    };
    ServerReflectionResponse {
        message_response: Some(message),
        ..Default::default()
    }
}

/// Waits out `Late` pauses (and a `Stall` for good), then gives the answer to send.
async fn settle(mut answer: Answer) -> Option<Answer> {
    loop {
        match answer {
            Answer::Late(pause, inner) => {
                tokio::time::sleep(pause).await;
                answer = *inner;
            }
            Answer::Stall => {
                tokio::time::sleep(Duration::from_secs(30)).await;
                return None;
            }
            other => return Some(other),
        }
    }
}

/// A v1-only reflection server answering from `script`; other paths are UNIMPLEMENTED.
pub async fn hostile_server(script: Script) -> RefServer {
    spawn(move |req: hyper::Request<Incoming>| {
        let script = Arc::clone(&script);
        async move {
            if req.uri().path() != V1 {
                return Ok(Status::unimplemented("no such method").into_http());
            }
            let codec = tonic_prost::ProstCodec::<ServerReflectionResponse, ServerReflectionRequest>::default();
            let mut grpc = tonic::server::Grpc::new(codec);
            let svc = tower::service_fn(move |r: Request<tonic::Streaming<ServerReflectionRequest>>| {
                let script = Arc::clone(&script);
                async move {
                    let replies = r
                        .into_inner()
                        .filter_map(move |m| {
                            let script = Arc::clone(&script);
                            async move {
                                let request = m.ok()?.message_request?;
                                let answer = settle(script(&request)).await?;
                                Some(Ok(reply(answer)))
                            }
                        })
                        .boxed();
                    Ok::<_, Status>(Response::new(replies))
                }
            });
            Ok(grpc.streaming(svc, req).await)
        }
    })
    .await
}

/// A script listing `echo.Echo`, answering its symbol with `first` and a file name with the
/// file of that name in `by_name`, or an error.
pub fn serving(first: Vec<FileDescriptorProto>, by_name: Vec<FileDescriptorProto>) -> Script {
    Arc::new(move |m: &MessageRequest| match m {
        MessageRequest::ListServices(_) => Answer::Services(vec!["echo.Echo".into()]),
        MessageRequest::FileContainingSymbol(s) if s == "echo.Echo" => Answer::Files(first.clone()),
        MessageRequest::FileByFilename(name) => match by_name.iter().find(|f| f.name() == name) {
            Some(f) => Answer::Files(vec![f.clone()]),
            None => Answer::Error("not found".into()),
        },
        _ => Answer::Error("not found".into()),
    })
}

/// A file whose package name is `len` bytes long, so its encoding is about that size.
pub fn padded(name: &str, len: usize) -> FileDescriptorProto {
    let mut f = crate::common::descriptors::file(name, &[]);
    f.package = Some("p".repeat(len));
    f
}
