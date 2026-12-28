//! The text of a copied file, kept so that a paste can write it with its comments and layout.

use crate::collection::tree::INFO_ORDER;
use crate::document::{Document, OldAuth, hash_bytes, read_regular};
use crate::info_text::with_info;
use crate::yaml::emit::to_bruno_yaml;
use apinata_format::{read_mapping, same_content};
use yaml_serde::Value;

/// A file's own text, byte for byte, and whether it has comments.
#[derive(Clone)]
pub(in crate::collection) struct Kept {
    text: String,
    comments: bool,
}

/// Prints nothing of the text, which can hold a token.
impl std::fmt::Debug for Kept {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Kept").finish_non_exhaustive()
    }
}

impl Kept {
    /// The text of `doc`'s file, for a caller that copies its saved content. `None` when loading
    /// dropped an old auth block, whose token must not reach a copy, and when the file is gone,
    /// is not as it was loaded, or is not UTF-8.
    pub(in crate::collection) fn read(doc: &Document) -> Option<Kept> {
        if doc.old_auth() != OldAuth::None {
            return None;
        }
        let loaded = doc.loaded_hash()?;
        let bytes = read_regular(doc.path()).ok()?;
        if hash_bytes(&bytes) != loaded {
            return None;
        }
        String::from_utf8(bytes).ok().map(Kept::new)
    }

    fn new(text: String) -> Kept {
        let comments = has_comments(&text);
        Kept { text, comments }
    }

    pub(in crate::collection) fn text(&self) -> &str {
        &self.text
    }

    pub(in crate::collection) fn has_comments(&self) -> bool {
        self.comments
    }

    /// This text with `name` and `seq` in its `info` and all else as it is, or `None` when they
    /// can't be put in that way.
    pub(in crate::collection) fn with_info(&self, name: &str, seq: u64) -> Option<Kept> {
        let changes = [
            ("name", Some(Value::from(name))),
            ("seq", Some(Value::from(seq))),
        ];
        let text = with_info(&self.text, &changes, INFO_ORDER)?;
        let comments = self.comments;
        Some(Kept { text, comments })
    }
}

/// Whether `text` has comments the writer would lose, told by its `#` signs outnumbering those
/// the writer makes of its content. When in doubt the answer is yes, so no comment is lost
/// unnoticed.
pub(in crate::collection) fn has_comments(text: &str) -> bool {
    // Most files have none, and this spares them the parsing.
    if !text.contains('#') {
        return false;
    }
    let Ok(root) = read_mapping(text.as_bytes()) else {
        return true;
    };
    let written = to_bruno_yaml(&root);
    if !same_content(text, &written) {
        return true;
    }
    // An escaped sign is written as a plain one, which would otherwise stand in for a comment's.
    let signs: usize = ["#", "\\x23", "\\u0023", "\\U00000023"]
        .iter()
        .map(|sign| text.matches(sign).count())
        .sum();
    signs > written.matches('#').count()
}

#[cfg(test)]
mod tests;
