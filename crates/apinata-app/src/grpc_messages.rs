//! Pure operations on a gRPC request's message list. Each returns the whole new list, which
//! the editor sends as one `Edit::GrpcMessages` so undo restores the list as a unit. An index
//! past the end returns the list unchanged.

use apinata_core::{GrpcMessage, script_code};

/// Append `message N` holding `{}`, the body a new request starts with.
pub fn add(list: &[GrpcMessage]) -> Vec<GrpcMessage> {
    let mut next = list.to_vec();
    next.push(GrpcMessage::new(
        format!("message {}", list.len() + 1),
        "{}",
    ));
    next
}

/// Remove the message at `index`.
pub fn remove(list: &[GrpcMessage], index: usize) -> Vec<GrpcMessage> {
    changed(list, index, |next| {
        next.remove(index);
    })
}

/// Retitle the message at `index` as typed; a title blank after JavaScript trimming becomes
/// `message N`. Core writes titles untrimmed, so a trimmed copy would echo back changed.
pub fn rename(list: &[GrpcMessage], index: usize, title: &str) -> Vec<GrpcMessage> {
    let title = match script_code(title) {
        "" => format!("message {}", index + 1),
        _ => title.to_owned(),
    };
    changed(list, index, |next| next[index].title = title)
}

/// Set the body of the message at `index`.
pub fn set_text(list: &[GrpcMessage], index: usize, text: &str) -> Vec<GrpcMessage> {
    changed(list, index, |next| next[index].message = text.to_owned())
}

// A copy of `list` with `change` applied, or the list as is when `index` names no message.
fn changed(
    list: &[GrpcMessage],
    index: usize,
    change: impl FnOnce(&mut Vec<GrpcMessage>),
) -> Vec<GrpcMessage> {
    let mut next = list.to_vec();
    if index < next.len() {
        change(&mut next);
    }
    next
}
