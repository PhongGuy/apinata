//! Descriptor builders for the schema tests: a bare file with imports, and the echo file with
//! imports of its own.
#![allow(dead_code)]

use crate::common::grpc_server::echo_descriptor_set;
use prost::Message as _;
use prost_reflect::prost_types::{FileDescriptorProto, FileDescriptorSet};

/// A proto3 file `name` importing `deps`, with nothing in it.
pub fn file(name: &str, deps: &[&str]) -> FileDescriptorProto {
    FileDescriptorProto {
        name: Some(name.to_owned()),
        syntax: Some("proto3".to_owned()),
        dependency: deps.iter().map(|d| (*d).to_owned()).collect(),
        ..Default::default()
    }
}

/// `echo.proto` (service `echo.Echo`) importing `deps`.
pub fn echo_file(deps: &[&str]) -> FileDescriptorProto {
    let mut set = FileDescriptorSet::decode(echo_descriptor_set().as_slice()).expect("echo");
    let mut echo = set.file.remove(0);
    echo.dependency = deps.iter().map(|d| (*d).to_owned()).collect();
    echo
}

/// `echo.proto` importing `d1.proto`, each `d<i>` importing `d<i+1>`: `n` files in all.
pub fn chain(n: usize) -> Vec<FileDescriptorProto> {
    let name = |i: usize| format!("d{i}.proto");
    let mut files = vec![echo_file(&[&name(1)])];
    for i in 1..n {
        let next = name(i + 1);
        let deps: Vec<&str> = if i + 1 < n { vec![&next] } else { vec![] };
        files.push(file(&name(i), &deps));
    }
    files
}

pub fn encode(files: Vec<FileDescriptorProto>) -> Vec<u8> {
    FileDescriptorSet { file: files }.encode_to_vec()
}
