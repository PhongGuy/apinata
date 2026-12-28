//! Opening a conflict copy, the local side a team sync kept aside, as a request's unsaved
//! edits, so the existing conflict banners settle it.

use super::settings_name::settings_part;
use super::{
    Collection, ENVIRONMENTS_DIR, Folder, WORKSPACE_FILE, dir_name_of, is_item_file, sort_lists,
};
use crate::collection::{Change, ChangeKind, ItemKind};
use crate::document::Document;
use crate::in_place::Listings;
use crate::item_path::ItemPath;
use crate::request::RequestFile;
use std::fs;
use std::path::Path;

/// Why a conflict copy could not open as a request's edits.
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum AdoptError {
    /// The path names no request: a folder file, an environment, either of them spelled in
    /// another case where names ignore case, or another item type.
    #[error("only a request's copy opens as its edits")]
    NotARequest,
    /// The collection ignores the file, so it reads as gone and the copy has no place.
    #[error("the collection ignores this file")]
    Ignored,
    /// The copy does not parse as a request, or the disk can't say what its file is.
    #[error("the copy does not load: {message}")]
    Unreadable {
        /// What the parser or the disk reported.
        message: String,
    },
}

impl Collection {
    /// Take `bytes`, a conflict copy of the request at `item`, as that request's unsaved edits:
    /// re-read the file first, keep it dirty even when equal to the disk, and bring the
    /// request back as removed-on-disk when the file is gone. Returns the `Conflict` change.
    pub fn adopt_conflict_copy(
        &mut self,
        item: &ItemPath,
        bytes: &[u8],
    ) -> Result<Change, AdoptError> {
        let segments: Vec<&str> = item.segments().collect();
        let Some(parent) = item.parent() else {
            return Err(AdoptError::NotARequest);
        };
        if !is_item_file(item.file_name())
            || matches!(
                segments.as_slice(),
                [WORKSPACE_FILE] | [ENVIRONMENTS_DIR, _]
            )
            || self.opaque_item(item).is_some()
        {
            return Err(AdoptError::NotARequest);
        }
        // A disk that can't say whether the file is settings refuses the copy too.
        match settings_part(&self.ignore, item) {
            Ok(None) => {}
            Ok(Some(_)) => return Err(AdoptError::NotARequest),
            Err(e) => {
                let message = format!("{item}: {e}");
                return Err(AdoptError::Unreadable { message });
            }
        }
        // An ignored file reads as gone, so its copy would come back as a request it never was.
        let full = item.to_path(&self.root);
        if self.is_ignored(&full) {
            return Err(AdoptError::Ignored);
        }
        // Parse before touching the tree, so a copy that does not load changes nothing.
        let unreadable = |e: crate::error::FileError| AdoptError::Unreadable {
            message: e.message().to_owned(),
        };
        let doc = Document::parse(&full, bytes.to_vec()).map_err(unreadable)?;
        let typed = doc.get(&["info", "type"]).map(|t| t.as_str());
        if !matches!(
            typed,
            None | Some(Some(
                "http" | "graphql" | "websocket" | "socketio" | "mcp" | "grpc"
            ))
        ) {
            return Err(AdoptError::NotARequest);
        }
        let mut copy = RequestFile::checked(doc)
            .map_err(unreadable)?
            .into_document();

        // Read the disk first, so its bytes are the snapshot and a later watcher event is quiet.
        let found = self.fold_path(&full);
        if self.opaque_item(item).is_some() {
            self.keep_changes(found);
            return Err(AdoptError::NotARequest);
        }
        // The returned change stands for this file. What went with it, as a folder above it that
        // has its name in another case now, is told by itself.
        self.keep_changes(found.into_iter().filter(|change| change.path != full));
        match self.request_mut(item) {
            // A request still dirty after the reload holds edits newer than the copy, which was
            // its last save, so they stay and only the unsaved mark is added.
            Some(request) => {
                let doc = request.document_mut();
                if !doc.is_dirty() {
                    doc.set_mapping(copy.mapping().clone());
                }
                doc.mark_unsaved();
            }
            // The reload dropped a clean request whose file is gone or broken: bring it back
            // with no disk hash, so a plain save recreates a gone file but never replaces one.
            None => {
                // What the disk finds only under another spelling is gone under this one.
                let alias = Listings::default().alias(&self.root, item).ok().flatten();
                let alias = alias.map(|part| part.to_path(&self.root));
                let present = alias.is_none() && fs::symlink_metadata(&full).is_ok();
                copy.mark_removed();
                if present {
                    copy.mark_broken();
                }
                copy.mark_unsaved();
                let folder = self.restore_folders(&parent, alias.as_deref());
                folder.requests.push(RequestFile::from_document(copy));
                sort_lists(folder);
            }
        }
        Ok(Change {
            path: full,
            kind: ChangeKind::Conflict,
            item: ItemKind::Request,
            items: Vec::new(),
        })
    }

    /// The folder at `dir`, putting back each missing folder on the way as one kept for
    /// drafts, so a teammate's deleted folder returns with the copy inside it. The disk finds
    /// `alias` and what is below it only under another spelling.
    fn restore_folders(&mut self, dir: &ItemPath, alias: Option<&Path>) -> &mut Folder {
        let mut folder = &mut self.tree;
        for name in dir.segments() {
            if !folder.folders.iter().any(|f| f.dir_name == name) {
                let path = folder.path.join(name);
                folder.folders.push(Folder {
                    dir_name: dir_name_of(&path),
                    removed: !path.is_dir() || alias.is_some_and(|alias| path.starts_with(alias)),
                    path,
                    is_root: false,
                    file: None,
                    file_broken: false,
                    folders: Vec::new(),
                    requests: Vec::new(),
                    opaque: Vec::new(),
                });
                sort_lists(folder);
            }
            // Present or just pushed, so the walk always finds the next folder down.
            let parent = folder;
            match parent.folders.iter_mut().find(|f| f.dir_name == name) {
                Some(next) => folder = next,
                None => unreachable!("the folder `{name}` was just made sure of"),
            }
        }
        folder
    }
}
