//! Descriptor builders for the schema tests: a bare file with imports, and the echo file with
//! imports of its own.
#![allow(dead_code)]

use crate::common::grpc_server::echo_descriptor_set;
use prost::Message as _;
use prost_reflect::prost_types::field_descriptor_proto::{Label, Type};
use prost_reflect::prost_types::{
    DescriptorProto, FieldDescriptorProto, FileDescriptorProto, FileDescriptorSet, MessageOptions,
};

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

/// One field of a map entry message, for the map entry tests.
pub fn entry_field(name: &str, number: i32, label: Label, ty: Type) -> FieldDescriptorProto {
    FieldDescriptorProto {
        name: Some(name.to_owned()),
        number: Some(number),
        label: Some(label as i32),
        r#type: Some(ty as i32),
        json_name: Some(name.to_owned()),
        ..Default::default()
    }
}

/// `echo.proto` whose `EchoRequest` gains `map_field = 3`, a map over a nested entry message
/// holding `entry` as its fields.
pub fn echo_with_map(entry: Vec<FieldDescriptorProto>) -> FileDescriptorProto {
    let mut echo = echo_file(&[]);
    let request = &mut echo.message_type[0];
    request.nested_type.push(DescriptorProto {
        name: Some("MapFieldEntry".to_owned()),
        field: entry,
        options: Some(MessageOptions {
            map_entry: Some(true),
            ..Default::default()
        }),
        ..Default::default()
    });
    request.field.push(FieldDescriptorProto {
        type_name: Some(".echo.EchoRequest.MapFieldEntry".to_owned()),
        ..entry_field("map_field", 3, Label::Repeated, Type::Message)
    });
    echo
}
