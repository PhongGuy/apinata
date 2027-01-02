//! Tree operations: create, clone, rename, delete and move for requests and folders, written
//! to disk at once with Bruno's file names, layout and `seq` values.

use super::paste::{Body, Content, Copied, create_synced};
use super::{
    Collection, ENVIRONMENTS_DIR, FOLDER_FILE, Folder, Sibling, WORKSPACE_FILE, by_seq_then_file,
    is_item_file, sort_lists, sort_load_errors, walk,
};
use crate::config_file::FolderFile;
use crate::document::{DiskState, Document, set_value};
use crate::error::{DiskAction, KeptName, TreeError};
use crate::in_place::{
    BlockedBy, Kind, Refusal, Spot, check_folders, check_target, is_free, is_listed,
    restore_blocker,
};
use crate::item_path::ItemPath;
use crate::js::js_trim;
use crate::move_order::{Listed, Numbers, Slot, close_up, neighbour, place, place_past};
use crate::naming::{
    Destination, NewPlace, create_unique, create_unique_numbered, next_unique, sanitize_name,
    suffixed, unique_rename_target, validate_name,
};
use crate::opaque::OpaqueItem;
use crate::order;
use crate::request::{RequestFile, RequestKind};
use crate::sequence::{
    SeqItem, place_restored, reorder_source, reset_order, return_ranked, sort_by_name_then_seq,
    sort_names,
};
use crate::trash::{Trash, TrashError, TrashHandle};
use std::collections::{BTreeSet, HashMap};
use std::fs;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};
use yaml_serde::{Mapping, Value};

mod place;
pub use place::SeqRecord;

/// Where a dragged item is dropped: into a folder, above or below a sibling, or at the end of a
/// folder. The sibling is one the folder shows there, whatever seqs the files hold. Folders are
/// shown first, so a folder beside a request goes last of the folders, and a request beside a
/// folder goes first of the requests.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum DropTarget {
    /// Into this folder; a numbered item from another folder takes the next seq there.
    Inside(ItemPath),
    /// Above this sibling.
    Before(ItemPath),
    /// Below this sibling.
    After(ItemPath),
    /// Last of its kind in this folder, which may be the one it is in.
    End(ItemPath),
}

/// Where a move beside a sibling draws its line among all the rows of the folder.
struct Line {
    /// The sibling the item goes next to.
    target: ItemPath,
    /// The rows without an order, of the item's kind, that the line parts from the target. None
    /// of them may end up between the item and the target.
    far: Vec<ItemPath>,
    /// The number that takes the item past the rows without an order above the line.
    least: u64,
}

impl Line {
    /// The row of `far` that stands between `item` and the target in `rows`, the nearest to the
    /// item.
    fn in_the_way(&self, rows: &[(ItemPath, Listed)], item: &ItemPath) -> Option<ItemPath> {
        let at = |wanted: &ItemPath| rows.iter().position(|(path, _)| path == wanted);
        let (item, target) = (at(item)?, at(&self.target)?);
        let mut between = rows[item.min(target)..item.max(target)]
            .iter()
            .map(|(p, _)| p);
        let far = |path: &&ItemPath| self.far.contains(path);
        let found = if item < target {
            between.find(far)
        } else {
            between.rfind(far)
        };
        found.cloned()
    }
}

/// How Bruno's numbering classes a sibling.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Class {
    Folder,
    Request,
    App,
}

/// One sibling Bruno numbers: where it is, its class and the name and seq it sorts by.
#[derive(Debug)]
pub(super) struct Numbered {
    pub(super) path: ItemPath,
    pub(super) class: Class,
    /// The folder's `folder.yml` failed to load, so it is counted but never renumbered.
    pub(super) file_broken: bool,
    pub(super) item: SeqItem,
    /// The seq on disk; `item.seq` reads a request or app item without one as 1.
    pub(super) stored: Option<u64>,
}

/// What [`Collection::remove_with`] did: the remover's value, the item's tail (the siblings
/// after it, as (path, old seq, new seq)), the other siblings it changed and whether the
/// renumbering itself succeeded.
pub(super) struct Removal<T> {
    value: T,
    renumbered: Vec<(ItemPath, u64, u64)>,
    ahead: Vec<(ItemPath, u64, u64)>,
    pub(super) renumber: Result<(), TreeError>,
}

/// An item [`Collection::trash`] moved to a bin, with what undoing it needs.
#[derive(Debug, Clone)]
#[non_exhaustive]
pub struct Trashed {
    item: ItemPath,
    handle: TrashHandle,
    /// The tail: the numbered siblings after the item at delete time, changed or not.
    renumbered: Vec<(ItemPath, u64, u64)>,
    /// The changed siblings the tail cannot vouch for, as (path, old seq, new seq): those outside
    /// it, and those it only ranks. They never place the item; an old seq of 0 means none stored.
    ahead: Vec<(ItemPath, u64, u64)>,
    renumber_failure: Option<String>,
}

impl Trashed {
    /// Where the item was in the collection.
    pub fn item(&self) -> &ItemPath {
        &self.item
    }

    /// Why a sibling could not be renumbered after the item was trashed, if one could not.
    pub fn renumber_failure(&self) -> Option<&str> {
        self.renumber_failure.as_deref()
    }
    /// The bin's handle and the tail, the siblings after the item at delete time as (path, old
    /// seq, new seq), for the log.
    pub(crate) fn parts(&self) -> (&TrashHandle, &[(ItemPath, u64, u64)]) {
        (&self.handle, &self.renumbered)
    }

    /// The changed siblings the tail cannot vouch for, for the log.
    pub(crate) fn ahead(&self) -> &[(ItemPath, u64, u64)] {
        &self.ahead
    }

    /// A trashed item read back from the log; it carries no renumber failure.
    pub(crate) fn from_parts(
        item: ItemPath,
        handle: TrashHandle,
        renumbered: Vec<(ItemPath, u64, u64)>,
        ahead: Vec<(ItemPath, u64, u64)>,
    ) -> Trashed {
        Trashed {
            item,
            handle,
            renumbered,
            ahead,
            renumber_failure: None,
        }
    }
}

/// What [`Collection::restore_trashed`] did besides putting the item back.
#[derive(Debug, Clone)]
#[must_use = "a sibling may have kept its number"]
#[non_exhaustive]
pub struct RestoredItem {
    renumber_failure: Option<String>,
}

impl RestoredItem {
    /// Why a sibling could not be renumbered once the item was back, if one could not.
    pub fn renumber_failure(&self) -> Option<&str> {
        self.renumber_failure.as_deref()
    }
}

/// A tree node taken out of its folder, to be re-attached after a rename on disk.
enum Node {
    Folder(Folder),
    Request(RequestFile),
    Opaque(OpaqueItem),
}

pub(super) const INFO_ORDER: &[&[&str]] = &[order::TOP, order::INFO];

/// The siblings after `item` in `list`, in order, as (path, old seq, new seq), with `changes`
/// giving the new seqs that differ. A sibling without a seq, or with a seq of 0, which sorts the
/// same, stands at its rank; an item not in `list` has no tail.
fn tail_of(
    list: &[Numbered],
    item: &ItemPath,
    changes: &[(ItemPath, u64)],
) -> Vec<(ItemPath, u64, u64)> {
    let items: Vec<SeqItem> = list.iter().map(|n| n.item.clone()).collect();
    let order = reset_order(&items);
    let at = order.iter().position(|&i| list[i].path == *item);
    // A restore drops tail members numbered below the item, so a rank never falls under what
    // precedes it.
    let mut floor = at.and_then(|at| list[order[at]].item.seq).unwrap_or(0);
    (order.iter().zip(1u64..))
        .skip(at.map_or(order.len(), |at| at + 1))
        .map(|(&i, rank)| {
            let path = &list[i].path;
            let old = list[i].item.seq.filter(|&s| s > 0);
            let old = old.unwrap_or(rank.max(floor));
            floor = floor.max(old);
            let new = changes.iter().find(|(p, _)| p == path);
            (path.clone(), old, new.map_or(old, |(_, seq)| *seq))
        })
        .collect()
}

/// The siblings in `changes` that `tail` cannot vouch for, as (path, old seq, new seq): those
/// outside it, and those it gave a rank for want of a stored seq. An old seq of 0 stands for none
/// stored, so it never reads as a number the sibling held.
fn ahead_of(
    list: &[Numbered],
    tail: &[(ItemPath, u64, u64)],
    changes: &[(ItemPath, u64)],
) -> Vec<(ItemPath, u64, u64)> {
    changes
        .iter()
        .filter_map(|(path, new)| {
            let stored = list.iter().find(|n| n.path == *path)?.stored;
            let stored = stored.filter(|&s| s > 0);
            let vouched = stored.is_some() && tail.iter().any(|(p, ..)| p == path);
            (!vouched).then(|| (path.clone(), stored.unwrap_or(0), *new))
        })
        .collect()
}

/// How an opaque item of the type `kind` is numbered; `None` for a type that takes no number.
pub(super) fn opaque_class(kind: &str) -> Option<Class> {
    match kind {
        "graphql" | "grpc" | "websocket" => Some(Class::Request),
        "app" => Some(Class::App),
        _ => None,
    }
}

/// The siblings in `dir` that Bruno numbers: folders, `http` requests, and opaque items of a
/// request type or `app`. An opaque item of any other kind is not a Bruno item and is skipped,
/// as is a draft kept after its file or directory was removed: it is not on disk to count.
pub(super) fn numbered(dir_path: &ItemPath, dir: &Folder) -> Vec<Numbered> {
    let mut out = Vec::new();
    let mut push = |name: &str, class, file_broken, display: &str, seq, stored| {
        if let Some(path) = dir_path.join(name) {
            out.push(Numbered {
                path,
                class,
                file_broken,
                item: SeqItem {
                    name: display.to_owned(),
                    seq,
                },
                stored,
            });
        }
    };
    for f in dir.folders.iter().filter(|f| !f.removed) {
        let seq = f.seq();
        push(
            &f.dir_name,
            Class::Folder,
            f.file_broken,
            f.name(),
            seq,
            seq,
        );
    }
    let requests = dir.requests.iter();
    for r in requests.filter(|r| r.disk_state() != DiskState::Removed) {
        let seq = Some(r.seq().filter(|&s| s > 0).unwrap_or(1));
        push(r.file_name(), Class::Request, false, r.name(), seq, r.seq());
    }
    for o in &dir.opaque {
        let Some(class) = opaque_class(o.kind()) else {
            continue;
        };
        let seq = match class {
            Class::App => o.seq().unwrap_or(1),
            _ => o.seq().filter(|&s| s > 0).unwrap_or(1),
        };
        push(o.file_name(), class, false, o.name(), Some(seq), o.seq());
    }
    out
}

/// The file a new request named `name` of `kind` starts as: an empty URL, inherited auth and
/// Bruno's default settings, with GET for HTTP and POST for GraphQL; a WebSocket request instead
/// holds one empty message and no settings, a gRPC request one `{}` message and no method, and
/// an MCP request a stdio transport with an empty command. The timeout is `inherit` rather than
/// Bruno's `0`, so the default timeout applies to it, as in `RequestSettings::for_new_file`.
pub(crate) fn new_request_root(name: &str, seq: u64, kind: RequestKind) -> Mapping {
    let info = |key: &str| {
        (
            "info",
            Value::Mapping(mapping(vec![
                ("name", name.into()),
                ("type", key.into()),
                ("seq", Value::Number(seq.into())),
            ])),
        )
    };
    let (key, method) = match kind {
        RequestKind::Graphql => ("graphql", "POST"),
        RequestKind::Http => ("http", "GET"),
        // A new MCP request starts as a stdio server with an empty command.
        RequestKind::Mcp => {
            return mapping(vec![
                info("mcp"),
                (
                    "mcp",
                    Value::Mapping(mapping(vec![
                        ("transport", "stdio".into()),
                        ("command", "".into()),
                    ])),
                ),
            ]);
        }
        // A new Socket.IO request holds a URL and inherited auth, no message and no settings.
        RequestKind::SocketIo => {
            return mapping(vec![
                info("socketio"),
                (
                    "socketio",
                    Value::Mapping(mapping(vec![
                        ("url", "".into()),
                        ("auth", "inherit".into()),
                    ])),
                ),
            ]);
        }
        // A new gRPC request holds an empty URL and method and one empty-object message.
        RequestKind::Grpc => {
            let message = mapping(vec![
                ("title", "message 1".into()),
                ("message", "{}".into()),
            ]);
            return mapping(vec![
                info("grpc"),
                (
                    "grpc",
                    Value::Mapping(mapping(vec![
                        ("url", "".into()),
                        ("method", "".into()),
                        ("message", Value::Sequence(vec![Value::Mapping(message)])),
                        ("auth", "inherit".into()),
                    ])),
                ),
            ]);
        }
        // A new WebSocket request holds one empty JSON message and no settings.
        RequestKind::Websocket => {
            let message = mapping(vec![
                ("title", "message 1".into()),
                ("selected", false.into()),
                (
                    "message",
                    Value::Mapping(mapping(vec![("type", "json".into()), ("data", "".into())])),
                ),
            ]);
            return mapping(vec![
                info("websocket"),
                (
                    "websocket",
                    Value::Mapping(mapping(vec![
                        ("url", "".into()),
                        ("message", Value::Sequence(vec![Value::Mapping(message)])),
                        ("auth", "inherit".into()),
                    ])),
                ),
            ]);
        }
    };
    mapping(vec![
        info(key),
        (
            key,
            Value::Mapping(mapping(vec![
                ("method", method.into()),
                ("url", "".into()),
                ("auth", "inherit".into()),
            ])),
        ),
        (
            "settings",
            Value::Mapping(mapping(vec![
                ("encodeUrl", true.into()),
                ("timeout", "inherit".into()),
                ("followRedirects", true.into()),
                ("maxRedirects", Value::Number(5.into())),
                ("forwardAuthorizationHeader", false.into()),
            ])),
        ),
    ])
}

pub(super) fn mapping(entries: Vec<(&str, Value)>) -> Mapping {
    entries
        .into_iter()
        .map(|(k, v)| (Value::from(k), v))
        .collect()
}

pub(super) fn io_error(path: &Path, source: std::io::Error) -> TreeError {
    TreeError::Io {
        path: path.to_path_buf(),
        source,
    }
}

/// Adds the path of every entry that can be seen under `dir` to `found`, never looking through
/// a link.
fn list_under(dir: &Path, found: &mut Vec<PathBuf>) {
    for entry in fs::read_dir(dir).into_iter().flatten().flatten() {
        found.push(entry.path());
        if entry.file_type().is_ok_and(|t| t.is_dir()) {
            list_under(&entry.path(), found);
        }
    }
}

/// Words a failed delete of the folder `full`, which held `before`: `PartlyDeleted` when an
/// entry is known to be gone from a folder still there, else `Io`.
fn stopped_delete(full: &Path, before: &[PathBuf], source: std::io::Error) -> TreeError {
    // Only "not found" proves a loss, and only inside a folder that can still be seen: on Windows
    // everything on a lost share or drive reads as "not found" too.
    let gone =
        |p: &PathBuf| fs::symlink_metadata(p).is_err_and(|e| e.kind() == ErrorKind::NotFound);
    if before.iter().any(gone) && fs::symlink_metadata(full).is_ok() {
        TreeError::PartlyDeleted {
            path: full.to_path_buf(),
            source,
        }
    } else {
        io_error(full, source)
    }
}

/// `InvalidName` for a name the file system refuses as too long, else `Io`.
pub(super) fn create_error(name: &str, path: &Path, source: std::io::Error) -> TreeError {
    if source.kind() == ErrorKind::InvalidFilename {
        TreeError::InvalidName {
            name: name.to_owned(),
            kept: None,
        }
    } else {
        io_error(path, source)
    }
}

/// The checks Bruno's dialogs make, before any I/O: a non-blank name whose sanitised stem is a
/// valid file name. Returns the stem.
fn checked_stem(name: &str) -> Result<String, TreeError> {
    let invalid = || TreeError::InvalidName {
        name: name.to_owned(),
        kept: None,
    };
    if js_trim(name).is_empty() {
        return Err(invalid());
    }
    let stem = sanitize_name(name);
    if validate_name(&stem) {
        Ok(stem)
    } else {
        Err(invalid())
    }
}

/// A request's file stem: [`checked_stem`], minus the stems Bruno's dialog reserves.
fn request_stem(name: &str) -> Result<String, TreeError> {
    let stem = checked_stem(name)?;
    if stem == "collection" || stem == "folder" {
        return Err(TreeError::InvalidName {
            name: name.to_owned(),
            kept: Some(KeptName::Settings),
        });
    }
    Ok(stem)
}

/// Whether a request can be called `name`, as creating, renaming or saving one would decide it.
/// Nothing on the disk is looked at.
///
/// # Errors
///
/// [`TreeError::InvalidName`] when it cannot be a file name or is kept for settings.
pub fn check_request_name(name: &str) -> Result<(), TreeError> {
    request_stem(name).map(|_| ())
}

/// A folder's directory name: [`checked_stem`], minus `environments` in the root.
pub(super) fn folder_stem(parent: &ItemPath, name: &str) -> Result<String, TreeError> {
    let stem = checked_stem(name)?;
    if parent.is_root() && stem.to_lowercase().contains(ENVIRONMENTS_DIR) {
        return Err(TreeError::InvalidName {
            name: name.to_owned(),
            kept: Some(KeptName::Environments),
        });
    }
    Ok(stem)
}

impl Collection {
    /// The item path creating a request (or with `folder`, a folder) named `name` in `parent`
    /// would take, as [`Collection::create_request`] and [`Collection::create_folder`] pick it,
    /// failing as they would for the name; `parent` may be a folder still to be created. Paths
    /// `claimed` accepts count as taken.
    pub(crate) fn next_item_path(
        &self,
        parent: &ItemPath,
        name: &str,
        folder: bool,
        claimed: &dyn Fn(&Path) -> bool,
    ) -> Result<ItemPath, TreeError> {
        let dir = self.root.join(parent.as_str());
        let (stem, ext) = if folder {
            (folder_stem(parent, name)?, None)
        } else {
            (request_stem(name)?, Some("yml"))
        };
        let first = ext.map_or_else(|| stem.clone(), |e| format!("{stem}.{e}"));
        self.refuse_hidden(&dir.join(first), name)?;
        let invalid = || TreeError::InvalidName {
            name: name.to_owned(),
            kept: None,
        };
        let found = next_unique(NewPlace::new(&dir, parent), &stem, ext, claimed)
            .ok_or_else(|| create_error(name, &dir, ErrorKind::AlreadyExists.into()))?;
        let file = found.file_name().ok_or_else(invalid)?;
        parent.join(&file.to_string_lossy()).ok_or_else(invalid)
    }

    /// Create a request named `name` in the folder `parent`, as a GET with an empty URL and the
    /// next `seq` among its siblings. The file is `<sanitised name>.yml`, with Bruno's numeric
    /// suffix when that is taken or is read as settings there, such as `Folder.yml`. Returns the
    /// new item's path.
    ///
    /// Fails with `NotFound` for an unknown folder, `InvalidName` for a name that cannot be a
    /// file name (or is `collection` or `folder`, or names a path the ignore rule hides), and
    /// `Io` when the write fails.
    pub fn create_request(&mut self, parent: &ItemPath, name: &str) -> Result<ItemPath, TreeError> {
        self.create_request_of_kind(parent, name, RequestKind::Http)
    }

    /// Create a request of `kind` like [`Collection::create_request`]; a GraphQL request starts
    /// as a POST under the `graphql` key. Fails like [`Collection::create_request`].
    pub fn create_request_of_kind(
        &mut self,
        parent: &ItemPath,
        name: &str,
        kind: RequestKind,
    ) -> Result<ItemPath, TreeError> {
        let (stem, seq) = self.new_request_slot(parent, name)?;
        self.write_new_request(parent, &stem, name, new_request_root(name, seq, kind))
    }

    /// Create a request like [`Collection::create_request_of_kind`], from the collection's
    /// presets: it takes `kind` when given, else the preset kind, and starts with the preset
    /// URL. Fails like [`Collection::create_request`].
    pub fn create_request_from_presets(
        &mut self,
        parent: &ItemPath,
        name: &str,
        kind: Option<RequestKind>,
    ) -> Result<ItemPath, TreeError> {
        let kind = kind.unwrap_or_else(|| self.file.presets().kind());
        let (stem, seq) = self.new_request_slot(parent, name)?;
        let root = self.preset_request_root(name, seq, kind);
        self.write_new_request(parent, &stem, name, root)
    }

    /// The template of [`new_request_root`], with the collection's preset URL when it has one.
    pub(super) fn preset_request_root(&self, name: &str, seq: u64, kind: RequestKind) -> Mapping {
        let mut root = new_request_root(name, seq, kind);
        let url = self.file.presets().request_url;
        if !url.is_empty() {
            let key = match kind {
                RequestKind::Graphql => "graphql",
                RequestKind::Http => "http",
                RequestKind::Websocket => "websocket",
                RequestKind::SocketIo => "socketio",
                RequestKind::Grpc => "grpc",
                // A stdio template has no URL to preset.
                RequestKind::Mcp => return root,
            };
            set_value(&mut root, &[key, "url"], Value::String(url), &[]);
        }
        root
    }

    /// Check a new request named `name` may go in the folder `parent`, before any write, and
    /// return its file stem and the `seq` it gets. Fails like [`Collection::create_request`].
    pub(super) fn new_request_slot(
        &self,
        parent: &ItemPath,
        name: &str,
    ) -> Result<(String, u64), TreeError> {
        let stem = request_stem(name)?;
        let dir = self.folder(parent).ok_or_else(|| TreeError::NotFound {
            item: parent.clone(),
        })?;
        self.refuse_hidden(&dir.path.join(format!("{stem}.yml")), name)?;
        Ok((stem, new_seq(parent, dir)))
    }

    /// Write `root` as `<stem>.yml` in the folder `parent`, with Bruno's numeric suffix when
    /// that is taken, and load it into the tree. `name` is reported in an `InvalidName`.
    pub(super) fn write_new_request(
        &mut self,
        parent: &ItemPath,
        stem: &str,
        name: &str,
        root: Mapping,
    ) -> Result<ItemPath, TreeError> {
        let dir_path = self
            .folder(parent)
            .ok_or_else(|| TreeError::NotFound {
                item: parent.clone(),
            })?
            .path
            .clone();
        let place = NewPlace::new(&dir_path, parent);
        let (path, _) = create_unique(place, stem, Some("yml"), |p| {
            Document::create(p, root.clone())
        })
        .map_err(|e| create_error(name, &dir_path, e))?;
        self.insert_request(parent, &path)
    }

    /// Create a folder named `name` in the folder `parent`, with Bruno's `folder.yml` and the
    /// next `seq` among its siblings. The directory is the sanitised name, with Bruno's numeric
    /// suffix when that is taken. Returns the new folder's path.
    ///
    /// Fails like [`Collection::create_request`]; in the root the name may not contain
    /// `environments`, which Bruno reserves.
    // `parent` is looked up first and nothing removes it, and a directory name is a single path segment.
    #[allow(clippy::expect_used)]
    pub fn create_folder(&mut self, parent: &ItemPath, name: &str) -> Result<ItemPath, TreeError> {
        let stem = folder_stem(parent, name)?;
        let dir = self.folder(parent).ok_or_else(|| TreeError::NotFound {
            item: parent.clone(),
        })?;
        let seq = new_seq(parent, dir);
        let dir_path = dir.path.clone();
        self.refuse_hidden(&dir_path.join(&stem), name)?;
        let root = mapping(vec![
            (
                "info",
                Value::Mapping(mapping(vec![
                    ("name", name.into()),
                    ("type", "folder".into()),
                    ("seq", Value::Number(seq.into())),
                ])),
            ),
            (
                "request",
                Value::Mapping(mapping(vec![("auth", "inherit".into())])),
            ),
        ]);
        let place = NewPlace::new(&dir_path, parent);
        let (path, ()) = create_unique(place, &stem, None, |p| fs::create_dir(p))
            .map_err(|e| create_error(name, &dir_path, e))?;
        let folder_file = path.join(FOLDER_FILE);
        if let Err(e) = Document::create(&folder_file, root) {
            if let Ok(item) = child(parent, &path) {
                let _ = self.spot(&item, Kind::Folder).remove_dir();
            }
            return Err(io_error(&folder_file, e));
        }
        let mut errors = Vec::new();
        let folder = walk(&path, &self.ignore, &mut errors)
            .map_err(|e| io_error(&path, std::io::Error::other(e.to_string())))?;
        let dir_name = folder.dir_name.clone();
        self.add_load_errors(errors);
        let parent_folder = self
            .folder_mut(parent)
            .expect("the parent folder was found before the write");
        parent_folder.folders.push(folder);
        sort_lists(parent_folder);
        Ok(parent
            .join(&dir_name)
            .expect("a directory name is a valid segment"))
    }
}

impl Collection {
    /// Copy the request at `item`, unsaved edits included, beside it as `name` (trimmed), with
    /// the next `seq` among its siblings. When the file name is taken, the file and the display
    /// name get the same numeric suffix. Without unsaved edits the copy keeps the file's own text,
    /// comments and layout included, as [`Collection::paste`] does. The source is left as it was.
    /// Returns the copy's path.
    ///
    /// Fails with `NotFound` unless `item` is an `http` request, and otherwise like
    /// [`Collection::create_request`].
    pub fn clone_request(&mut self, item: &ItemPath, name: &str) -> Result<ItemPath, TreeError> {
        let not_found = || TreeError::NotFound { item: item.clone() };
        if self.is_draft(item) {
            return Err(not_found());
        }
        let source = self.request(item).ok_or_else(not_found)?;
        let copied = Content::Current.of(source.document());
        self.clone_file(item, &copied, name)
    }

    /// Copy the opaque item at `item` beside it as `name` (trimmed), with the next `seq` among
    /// its siblings and all else as [`Collection::clone_request`] copies it. Its file is named the
    /// same way too. Returns the copy's path.
    ///
    /// Fails with `NotFound` unless `item` is an opaque item, and otherwise like
    /// [`Collection::clone_request`].
    pub fn clone_opaque(&mut self, item: &ItemPath, name: &str) -> Result<ItemPath, TreeError> {
        let not_found = || TreeError::NotFound { item: item.clone() };
        let source = self.opaque_item(item).ok_or_else(not_found)?;
        let copied = Content::Current.of(source.document());
        self.clone_file(item, &copied, name)
    }

    /// Write `copied`, renamed to `name` and given the next `seq`, as a new file beside `item`.
    fn clone_file(
        &mut self,
        item: &ItemPath,
        copied: &Copied,
        name: &str,
    ) -> Result<ItemPath, TreeError> {
        let not_found = || TreeError::NotFound { item: item.clone() };
        let parent = item.parent().ok_or_else(not_found)?;
        let name = js_trim(name);
        let stem = request_stem(name)?;
        let dir = self.folder(&parent).ok_or_else(not_found)?;
        let seq = new_seq(&parent, dir);
        let dir_path = dir.path.clone();
        self.refuse_hidden(&dir_path.join(format!("{stem}.yml")), name)?;
        let mut root = copied.content.clone();
        set_value(
            &mut root,
            &["info", "seq"],
            Value::Number(seq.into()),
            INFO_ORDER,
        );
        // A taken file name gets a numeric suffix, and the display name the same one, so two
        // copies under one name stay apart in the tree.
        let place = NewPlace::new(&dir_path, &parent);
        let (path, _) = create_unique_numbered(place, &stem, Some("yml"), |p, n| {
            let mut root = root.clone();
            let shown = suffixed(name, None, n);
            let kept = copied.kept.as_ref().and_then(|k| k.with_info(&shown, seq));
            set_value(&mut root, &["info", "name"], Value::from(shown), INFO_ORDER);
            let body = Body {
                root: &root,
                kept: kept.as_ref(),
            };
            create_synced(p, body, None)
        })
        .map_err(|e| create_error(name, &dir_path, e))?;
        self.insert_file(&parent, &path)
    }

    /// Set the collection's display name, `info.name` in `opencollection.yml`, to `name`
    /// trimmed, writing it at once; unsaved edits stay unsaved and the directory keeps its name.
    ///
    /// Fails with `InvalidName` for a blank name, and `Conflict` or `Io` when the write fails.
    pub fn rename_collection(&mut self, name: &str) -> Result<(), TreeError> {
        let trimmed = js_trim(name);
        if trimmed.is_empty() {
            return Err(TreeError::InvalidName {
                name: name.to_owned(),
                kept: None,
            });
        }
        Ok(self.file.write_name(trimmed)?)
    }

    /// Set the display name of the request or folder at `item`, writing it at once; unsaved
    /// edits stay unsaved. With `rename_file` the file or directory is first renamed to the
    /// sanitised name, with Bruno's numeric suffix when that is taken. Returns the item's path.
    ///
    /// Fails with `InvalidMove` for the root, `NotFound` for an unknown or opaque item,
    /// `InvalidName` for a blank or unusable name (one the ignore rule hides included), and
    /// `Conflict`, `Io` or `Refused` when the rename or the write fails. Also fails before any
    /// write with `ChangedOnDisk` or `UnsafeName` as [`Collection::delete`] does, whether or not
    /// the file name is to change. A failed rename changes nothing, except with `NameNotWritten`:
    /// the item has its new path then, but still the old name inside, as the file name could not
    /// be put back.
    pub fn rename(
        &mut self,
        item: &ItemPath,
        name: &str,
        rename_file: bool,
    ) -> Result<ItemPath, TreeError> {
        let parent = item
            .parent()
            .ok_or_else(|| TreeError::InvalidMove { item: item.clone() })?;
        let not_found = || TreeError::NotFound { item: item.clone() };
        if self.is_draft(item) {
            return Err(not_found());
        }
        let is_request = self.request(item).is_some();
        if !is_request && self.folder(item).is_none() {
            return Err(not_found());
        }
        if js_trim(name).is_empty() {
            return Err(TreeError::InvalidName {
                name: name.to_owned(),
                kept: None,
            });
        }
        // Every name check runs before the disk changes.
        let target_name = match (rename_file, is_request) {
            (false, _) => None,
            (true, true) => Some(format!("{}.yml", request_stem(name)?)),
            (true, false) => Some(folder_stem(&parent, name)?),
        };
        let old = item.to_path(&self.root);
        if let Some(target_name) = &target_name {
            self.refuse_hidden(&old.with_file_name(target_name), name)?;
        }
        // Writing the name would go through a swapped folder or an old spelling too, so this is
        // also asked when the file keeps its name.
        let kind = Kind::of(!is_request);
        let checked = self.spot(item, kind).check();
        checked.map_err(|refusal| self.refused(refusal, item, DiskAction::Renamed))?;
        let Some(target_name) = target_name else {
            self.write_name(item, name)?;
            return Ok(item.clone());
        };
        // Everything that can be asked is asked before the disk changes.
        self.check_name_writable(item)?;
        let target = self.free_target(item, &parent, &target_name)?;
        if target.path() == item {
            self.write_name(item, name)?;
            return Ok(item.clone());
        }
        self.rename_on_disk(item, &target, kind, DiskAction::Renamed)?;
        let renamed = target.path().clone();
        let Err(source) = self.write_name(&renamed, name) else {
            return Ok(renamed);
        };
        // The name was not written, so the file name goes back too, if nothing took it.
        let new = renamed.to_path(&self.root);
        let back = is_free(&new, &old).unwrap_or(false)
            && self
                .rename_on_disk(
                    &renamed,
                    &Destination::put_back(item),
                    kind,
                    DiskAction::Renamed,
                )
                .is_ok();
        Err(if back {
            source.rebased(&new, &old)
        } else {
            TreeError::NameNotWritten {
                moved: renamed,
                folder: !is_request,
                source: Box::new(source),
            }
        })
    }

    /// The refusals that writing a name into the file of `item` would give, as far as they can be
    /// told without writing. A folder without a `folder.yml` passes while none has appeared.
    fn check_name_writable(&self, item: &ItemPath) -> Result<(), TreeError> {
        if let Some(folder) = self.folder(item) {
            check_folder_loaded(folder)?;
        }
        self.check_folder_files(&[(item.clone(), 0)])?;
        if let Some(doc) = self.seq_file(item) {
            doc.check_writable()?;
        }
        Ok(())
    }

    /// Whether `item` is a request file in a known folder that failed to load: a load error
    /// at that path, and neither a request, an opaque item nor a draft. A folder that has such
    /// a name and can't be read counts too.
    pub fn is_broken_item(&self, item: &ItemPath) -> bool {
        let Some(parent) = item.parent() else {
            return false;
        };
        let name = item.file_name();
        if item.is_draft()
            || !is_item_file(name)
            || (parent.is_root() && name == WORKSPACE_FILE)
            || self.folder(&parent).is_none()
            || self.request(item).is_some()
            || self.opaque_item(item).is_some()
        {
            return false;
        }
        let full = item.to_path(&self.root);
        self.load_errors.iter().any(|e| e.path() == full)
    }

    /// Rename the file of the broken item at `item` (see [`Collection::is_broken_item`]) to the
    /// sanitised `name`, with Bruno's numeric suffix when that is taken. Its bytes stay as they
    /// are, since a file that does not parse has no name inside it to rewrite. Returns the new
    /// path.
    ///
    /// Fails with `NotFound` when `item` is not a broken item, `InvalidName` as
    /// [`Collection::rename`] does, `ChangedOnDisk` or `UnsafeName` as [`Collection::delete`]
    /// does, and `Io` when the rename fails.
    pub fn rename_broken_item(
        &mut self,
        item: &ItemPath,
        name: &str,
    ) -> Result<ItemPath, TreeError> {
        if !self.is_broken_item(item) {
            return Err(TreeError::NotFound { item: item.clone() });
        }
        let parent = item
            .parent()
            .ok_or_else(|| TreeError::InvalidMove { item: item.clone() })?;
        let target_name = format!("{}.yml", request_stem(js_trim(name))?);
        let old = item.to_path(&self.root);
        self.refuse_hidden(&old.with_file_name(&target_name), name)?;
        // A folder that can't be read, named as a request file is, counts as broken too.
        let kind = Kind::of(self.folder(item).is_some());
        if target_name != item.file_name() {
            let checked = self.spot(item, kind).check();
            checked.map_err(|refusal| self.refused(refusal, item, DiskAction::Renamed))?;
        }
        let target = self.free_target(item, &parent, &target_name)?;
        if target.path() != item {
            self.rename_on_disk(item, &target, kind, DiskAction::Renamed)?;
        }
        Ok(target.path().clone())
    }

    /// Delete the request, opaque item or folder (with everything in it) at `item`, then
    /// renumber the remaining folders and request-type siblings as Bruno does.
    ///
    /// Fails with `InvalidMove` for the root, `NotFound` for an unknown item, `Conflict` when a
    /// sibling to renumber changed on disk (before anything is deleted), `ChangedOnDisk` when the
    /// item or a folder above it is no longer of the kind that was loaded, such as a folder
    /// swapped for a link, or has its name in another case now (nothing is deleted), `UnsafeName`
    /// when Windows reads the path as another one (nothing is deleted), and `Io` when a file
    /// system call fails before anything is deleted. Once the item is gone, a sibling that cannot
    /// be renumbered fails with `DeletedRenumber` (the delete stands), and the collection is
    /// reloaded so memory matches the disk.
    pub fn delete(&mut self, item: &ItemPath) -> Result<(), TreeError> {
        let removal = self.remove_with(item, |spot, _, is_folder| {
            let removed = if is_folder {
                spot.remove_dir_all()
            } else {
                spot.remove_file()
            };
            removed.map_err(|refusal| refusal.for_item(item, DiskAction::Deleted))
        })?;
        removal.renumber
    }

    /// Delete the item at `item` without a trash, once the user said yes to it. `folder` is the
    /// kind they were shown; another kind, or a link, fails with `ChangedOnDisk`.
    ///
    /// Fails with `PartlyDeleted` when a folder stops after some of its contents are gone, and
    /// otherwise as [`Collection::delete`] does.
    pub fn delete_for_good(&mut self, item: &ItemPath, folder: bool) -> Result<(), TreeError> {
        let removal = self.remove_with(item, |spot, full, is_folder| {
            // The shared check lets a linked file go; the user was shown a file, not a link.
            let linked = fs::symlink_metadata(full).is_ok_and(|m| m.is_symlink());
            if is_folder != folder || linked {
                return Err(Refusal::Changed.for_item(item, DiskAction::Deleted));
            }
            if !folder {
                let removed = spot.remove_file();
                return removed.map_err(|refusal| refusal.for_item(item, DiskAction::Deleted));
            }
            let mut before = Vec::new();
            list_under(full, &mut before);
            spot.remove_dir_all().map_err(|refusal| match refusal {
                Refusal::Io { source, .. } => stopped_delete(full, &before, source),
                refusal => refusal.for_item(item, DiskAction::Deleted),
            })
        })?;
        removal.renumber
    }

    /// Delete the folder at `item` only while it holds nothing but its `folder.yml`, then
    /// renumber its siblings as [`Collection::delete`] does. A folder already gone from disk
    /// counts as deleted.
    ///
    /// Fails with `InvalidMove` for the root, `NotFound` when `item` is not a folder, and `Io`
    /// (kind `DirectoryNotEmpty`) when the folder holds a draft or any file but its
    /// `folder.yml`, in which case nothing is deleted. Otherwise fails as `delete` does, with
    /// `ChangedOnDisk` for a folder swapped for a link, or whose `folder.yml` is now a folder or a
    /// link to one.
    pub fn delete_empty_folder(&mut self, item: &ItemPath) -> Result<(), TreeError> {
        if item.parent().is_none() {
            return Err(TreeError::InvalidMove { item: item.clone() });
        }
        let full = item.to_path(&self.root);
        if self.folder(item).is_none() {
            if full.exists() {
                return Err(TreeError::NotFound { item: item.clone() });
            }
            return Ok(());
        }
        let not_empty = |path: &Path| {
            let source = std::io::Error::new(
                ErrorKind::DirectoryNotEmpty,
                "the folder is not empty, so it was kept",
            );
            io_error(path, source)
        };
        // Drafts live only in memory; everything else shows on disk. `remove_dir` keeps
        // anything that lands in the folder after the scan.
        if self.drafts.iter().any(|d| d.path().starts_with(&full)) {
            return Err(not_empty(&full));
        }
        let gone = |e: &std::io::Error| e.kind() == ErrorKind::NotFound;
        let removed = |result: Result<(), Refusal>| match result {
            Err(Refusal::Io { source, .. }) if gone(&source) => Ok(()),
            result => result.map_err(|refusal| refusal.for_item(item, DiskAction::Deleted)),
        };
        let root = self.root.clone();
        let folder_file = item.join(FOLDER_FILE);
        let removal = self.remove_with(item, |spot, full, _| {
            let entries = match fs::read_dir(full) {
                Err(e) if gone(&e) => return Ok(()),
                entries => entries.map_err(|e| io_error(full, e))?,
            };
            for entry in entries {
                let entry = entry.map_err(|e| io_error(full, e))?;
                if entry.file_name() != FOLDER_FILE {
                    return Err(not_empty(full));
                }
            }
            if let Some(file) = &folder_file {
                let file = Spot::Item {
                    root: &root,
                    item: file,
                    kind: Kind::File,
                    ignore: None,
                };
                removed(file.remove_file())?;
            }
            removed(spot.remove_dir())
        })?;
        removal.renumber
    }

    /// Like [`Collection::delete`], but the item goes into `bin` and the returned [`Trashed`]
    /// brings it back through [`Collection::restore_trashed`].
    ///
    /// Fails with `TrashCannotHold` when the bin can never hold the item and with `Trash` when it
    /// refuses for another reason; the item stays where it was. Otherwise fails as `delete` does,
    /// `ChangedOnDisk` included. A sibling that could not be renumbered is
    /// reported by [`Trashed::renumber_failure`]: the item is in the bin all the same.
    pub fn trash(&mut self, item: &ItemPath, bin: &dyn Trash) -> Result<Trashed, TreeError> {
        let removal = self.remove_with(item, |_, full, _| {
            bin.trash(full).map_err(|e| match e {
                TrashError::CannotHold(why) => TreeError::TrashCannotHold { why },
                TrashError::Refused(why) => TreeError::Trash {
                    message: format!(
                        "{why}, so nothing was deleted; to delete it for good, use your file \
                         manager"
                    ),
                },
                e => TreeError::Trash {
                    message: e.to_string(),
                },
            })
        })?;
        Ok(Trashed {
            item: item.clone(),
            handle: removal.value,
            renumbered: removal.renumbered,
            ahead: removal.ahead,
            renumber_failure: removal.renumber.err().map(|e| e.to_string()),
        })
    }

    /// Put an item back where [`Collection::trash`] took it from. The seqs of its folder end up
    /// 1..n, with the item placed by its tail. A sibling that could not be renumbered is reported
    /// by [`RestoredItem::renumber_failure`]: the item is back all the same.
    ///
    /// Fails with `RestoreClash` when something is at the original path now, leaving the item
    /// in the bin: a restore never overwrites. Fails with `ChangedOnDisk`, which leaves it there
    /// too, when a folder above that path is missing, no longer a real one or can't be looked
    /// into. Fails with `Trash` when the bin cannot restore.
    pub fn restore_trashed(
        &mut self,
        trashed: &Trashed,
        bin: &dyn Trash,
    ) -> Result<RestoredItem, TreeError> {
        self.restore_file(trashed, bin)?;
        let renumber = self.number_restored(trashed);
        Ok(RestoredItem {
            renumber_failure: renumber.err().map(|e| e.to_string()),
        })
    }

    /// The renumbering half of [`Collection::restore_trashed`], for an item that is back on disk
    /// and loaded. Fails as [`Collection::renumber_restored`] does.
    pub(crate) fn number_restored(&mut self, trashed: &Trashed) -> Result<(), TreeError> {
        // A file that still fails to load takes no number, so its siblings keep theirs.
        if self.is_broken_item(&trashed.item) {
            return Ok(());
        }
        match trashed.item.parent() {
            Some(parent) => self.renumber_restored(&parent, &[trashed]),
            None => Ok(()),
        }
    }

    /// Take the item back from `bin` and load it, leaving every sibling's number alone. Fails
    /// as [`Collection::restore_trashed`] does.
    pub(crate) fn restore_file(
        &mut self,
        trashed: &Trashed,
        bin: &dyn Trash,
    ) -> Result<(), TreeError> {
        let item = &trashed.item;
        // Asked first, as it tells an unsafe name, which no change on disk helps, from the rest.
        check_folders(&self.root, &item.parent().unwrap_or_else(ItemPath::root)).map_err(
            |refusal| match refusal {
                // A folder that can't be looked into is in the way like any other, and can't be
                // read again either.
                Refusal::Io { .. } => Refusal::Changed.for_item(item, DiskAction::Restored),
                refusal => self.refused(refusal, item, DiskAction::Restored),
            },
        )?;
        // A missing folder is refused too: some bins would make it again, without its settings.
        match restore_blocker(&self.root, item) {
            None => {}
            Some(blocker) => {
                return Err(match blocker.why {
                    BlockedBy::Taken => TreeError::RestoreClash {
                        path: item.to_path(&self.root),
                    },
                    // Nothing can be read again there, so the tree stays as it is.
                    BlockedBy::Unreadable => Refusal::Changed.for_item(item, DiskAction::Restored),
                    BlockedBy::NotAFolder => {
                        self.refused(Refusal::Changed, item, DiskAction::Restored)
                    }
                });
            }
        }
        let restored = bin.restore(&trashed.handle);
        // Also after a failure, which may come once the item is back.
        self.catch_up_restored(item);
        restored.map_err(|e| match e {
            TrashError::Missing => TreeError::NotInTrash,
            TrashError::RestoreUnsupported => TreeError::RestoreUnsupported,
            e => TreeError::Trash {
                message: e.to_string(),
            },
        })
    }

    /// Number `folder` 1..n with `items`, which are back on disk, in the places their tails
    /// give; see [`crate::sequence::place_restored`]. Numbers stored by siblings that are never
    /// renumbered, such as app items, are skipped, except by a sibling that held one before the
    /// oldest of these deletes, which keeps its tie. `items` run newest delete first. Fails with
    /// `Conflict` before any write when a file to rewrite is not as loaded.
    pub(crate) fn renumber_restored(
        &mut self,
        folder: &ItemPath,
        items: &[&Trashed],
    ) -> Result<(), TreeError> {
        let Some(dir) = self.folder(folder) else {
            return Ok(());
        };
        let (list, held): (Vec<Numbered>, Vec<Numbered>) = numbered(folder, dir)
            .into_iter()
            .partition(|n| n.class != Class::App && !n.file_broken);
        let held: BTreeSet<u64> = held.iter().filter_map(|n| n.stored).collect();
        let restored = |path: &ItemPath| items.iter().any(|t| t.item == *path);
        let rest: Vec<&Numbered> = list.iter().filter(|n| !restored(&n.path)).collect();
        let rest_items: Vec<SeqItem> = rest.iter().map(|n| n.item.clone()).collect();
        let order = reset_order(&rest_items)
            .into_iter()
            .map(|i| rest[i].path.clone())
            .collect();
        // An item that failed to load is not a sibling, so it takes no number.
        let placed: Vec<(ItemPath, Vec<ItemPath>)> = items
            .iter()
            .filter_map(|t| {
                let own = list.iter().find(|n| n.path == t.item)?.item.seq;
                // Records from before the first release follow load order and also name siblings
                // ahead of the item.
                let after = |old: &u64| own.is_none_or(|own| *old >= own);
                let tail = t.renumbered.iter().filter(|(_, old, _)| after(old));
                let tail = tail.map(|(p, ..)| p.clone());
                Some((t.item.clone(), tail.collect()))
            })
            .collect();
        // Later records hold numbers the deletes themselves produced, so only a sibling's oldest
        // record, or its file when none names it, says what it held.
        let tied = |path: &ItemPath, seq: u64| {
            let oldest_first = items.iter().rev();
            let mut records = oldest_first.flat_map(|t| t.ahead.iter().chain(&t.renumbered));
            let first = records.find(|(p, ..)| p == path).map(|(_, old, _)| *old);
            first.or_else(|| list.iter().find(|n| n.path == *path)?.stored) == Some(seq)
        };
        // A sibling at another number than these deletes left it was moved on purpose, so it
        // neither moves back nor counts as one to move behind.
        let settled = |path: &ItemPath| {
            let mut records = items
                .iter()
                .flat_map(|t| t.ahead.iter().chain(&t.renumbered));
            let last = records.find(|(p, ..)| p == path).map(|(.., new)| *new);
            let now = list
                .iter()
                .find(|n| n.path == *path)
                .and_then(|n| n.item.seq);
            last.is_some() && last == now
        };
        let mut placed = place_restored(order, &placed);
        for t in items {
            let tail = t.renumbered.iter().map(|(p, ..)| p).filter(|p| settled(p));
            let tail: Vec<&ItemPath> = tail.collect();
            let ranked = |p: &ItemPath| t.ahead.iter().any(|(q, old, _)| q == p && *old == 0);
            return_ranked(&mut placed, &tail, ranked);
        }
        let mut next = 1u64;
        let changes: Vec<(ItemPath, u64)> = placed
            .into_iter()
            .map(|path| {
                while held.contains(&next) && !tied(&path, next) {
                    next += 1;
                }
                next += 1;
                (path, next - 1)
            })
            .filter(|(path, seq)| {
                !list
                    .iter()
                    .any(|n| n.path == *path && n.item.seq == Some(*seq))
            })
            .collect();
        self.check_targets(&changes)?;
        self.write_seqs(changes)
    }

    /// Read `item` again, or the outermost folder above it that the tree dropped or keeps as
    /// removed. What else changed on disk is left for the next reload to report, and so is
    /// `item` when that folder has its name in another case now. Only entries beside what is read
    /// that have such a new name are read as well.
    fn catch_up_restored(&mut self, item: &ItemPath) {
        let mut top = item.clone();
        while let Some(up) = top
            .parent()
            .filter(|up| self.folder(up).is_none_or(|f| f.removed))
        {
            top = up;
        }
        let full = top.to_path(&self.root);
        // Where names ignore case, a folder renamed from `f` to `F` is still found as `f`. Read
        // under that name, even for the item alone, it would be in the tree twice.
        if top == *item || is_listed(&full) {
            self.catch_up_path(&full);
        }
    }

    /// Where `item` was loaded from, as a `kind`.
    pub(crate) fn spot<'a>(&'a self, item: &'a ItemPath, kind: Kind) -> Spot<'a> {
        Spot::Item {
            root: &self.root,
            item,
            kind,
            ignore: Some(&self.ignore),
        }
    }

    /// The error for a `refusal` of `action` on `item`. Anything but a failed call means the tree
    /// no longer matches the disk, so it is read again first.
    fn refused(&mut self, refusal: Refusal, item: &ItemPath, action: DiskAction) -> TreeError {
        if !matches!(refusal, Refusal::Io { .. }) {
            self.catch_up();
        }
        refusal.for_item(item, action)
    }

    /// The path `item` gets in the folder `dir` under the file name `desired`, numbered when that
    /// is taken. An item that is off the disk but kept for its unsaved edits keeps its path too,
    /// since two items under one path could not be told apart.
    fn free_target(
        &self,
        item: &ItemPath,
        dir: &ItemPath,
        desired: &str,
    ) -> Result<Destination, TreeError> {
        let (old, at) = (item.to_path(&self.root), dir.to_path(&self.root));
        let held = |path: &ItemPath| self.exists(path);
        unique_rename_target(&old, NewPlace::new(&at, dir), desired, &held)
            .map_err(|e| io_error(&old, e))
    }

    /// Rename `from` to `to`, which the caller found free, and let the tree, the load errors and
    /// the drafts follow. A file that failed to load has no node, only its load error.
    fn rename_on_disk(
        &mut self,
        from: &ItemPath,
        to: &Destination,
        kind: Kind,
        action: DiskAction,
    ) -> Result<(), TreeError> {
        let to = to.path();
        let renamed = self.spot(from, kind).rename(&self.spot(to, kind));
        renamed.map_err(|refusal| self.refused(refusal, from, action))?;
        let (old, new) = (from.to_path(&self.root), to.to_path(&self.root));
        let node = self.detach(from);
        let dir = to.parent().unwrap_or_else(ItemPath::root);
        self.attach(&dir, node, &old, &new);
        Ok(())
    }

    /// Refuse a move of `item` into the folder `dir` when either is no longer in place. Asked
    /// before anything else reads the disk, or a swapped folder answers as a conflict.
    fn check_move(&mut self, item: &ItemPath, dir: &ItemPath, kind: Kind) -> Result<(), TreeError> {
        let source = self.spot(item, kind).check();
        let checked = source.and_then(|()| check_target(&self.root, dir));
        checked.map_err(|refusal| self.refused(refusal, item, DiskAction::Moved))
    }

    /// The shared body of `delete`, `delete_for_good`, `delete_empty_folder`, `trash` and
    /// `remove_copied`: check that the item is still in place and the renumbering, let `remove`
    /// take it off the disk (given its spot, its path and whether it is a folder), then renumber
    /// the siblings. `remove` runs after every check and before any write. The result's tail is
    /// every numbered sibling after the item, whether or not its number changed.
    pub(super) fn remove_with<T>(
        &mut self,
        item: &ItemPath,
        remove: impl FnOnce(&Spot<'_>, &Path, bool) -> Result<T, TreeError>,
    ) -> Result<Removal<T>, TreeError> {
        let parent = item
            .parent()
            .ok_or_else(|| TreeError::InvalidMove { item: item.clone() })?;
        let not_found = || TreeError::NotFound { item: item.clone() };
        if self.is_draft(item) {
            return Err(not_found());
        }
        let is_folder = self.folder(item).is_some();
        let broken = self.is_broken_item(item);
        if !is_folder && !broken && self.request(item).is_none() && self.opaque_item(item).is_none()
        {
            return Err(not_found());
        }
        // Asked before the siblings are, or a swapped folder answers as a conflict on one of them.
        let checked = self.spot(item, Kind::of(is_folder)).check();
        checked.map_err(|refusal| self.refused(refusal, item, DiskAction::Deleted))?;
        let dir = self.folder(&parent).ok_or_else(not_found)?;
        // Bruno renumbers folders and request types only; a broken folder.yml is left alone, and
        // a file that failed to load was never a sibling, so removing it renumbers nothing.
        let list: Vec<Numbered> = numbered(&parent, dir)
            .into_iter()
            .filter(|n| n.class != Class::App && !n.file_broken)
            .collect();
        let rest: Vec<&Numbered> = list.iter().filter(|n| n.path != *item).collect();
        let items: Vec<SeqItem> = rest.iter().map(|n| n.item.clone()).collect();
        let changes: Vec<(ItemPath, u64)> = if broken {
            Vec::new()
        } else {
            reorder_source(&items)
                .into_iter()
                .map(|(i, seq)| (rest[i].path.clone(), seq))
                .collect()
        };
        self.check_targets(&changes)?;
        let renumbered = tail_of(&list, item, &changes);
        let ahead = ahead_of(&list, &renumbered, &changes);
        let full = item.to_path(&self.root);
        // Asked again right before the removal, since the siblings were read in the meantime.
        let spot = self.spot(item, Kind::of(is_folder));
        let checked = (spot.check()).map_err(|r| r.for_item(item, DiskAction::Deleted));
        let value = match checked.and_then(|()| remove(&spot, &full, is_folder)) {
            Ok(value) => value,
            Err(error) => {
                // A removal that fails part-way has already deleted some files: reload to
                // match disk.
                self.catch_up();
                return Err(error);
            }
        };
        self.detach(item);
        self.load_errors.retain(|e| !e.path().starts_with(&full));
        self.drafts.retain(|d| !d.path().starts_with(&full));
        // The removal is done, so a renumber failure must not read as a failed delete.
        let renumber = self
            .write_seqs(changes)
            .map_err(|source| TreeError::DeletedRenumber {
                source: Box::new(source),
            });
        Ok(Removal {
            value,
            renumbered,
            ahead,
            renumber,
        })
    }

    /// Move the item at `item` to where `to` says, from the order its folder shows, and renumber
    /// what that takes in the folder it goes to and the one it leaves. A file name in the target
    /// that is taken, or read as settings there, gets a numeric suffix. Returns the item's new
    /// path. A drop that leaves the folder's order as it is, or one `Inside` the item's own parent,
    /// writes nothing.
    ///
    /// Fails with `NotFound` for an unknown item or target, `InvalidMove` for the root, a drop
    /// on the item or under it, `Inside` or at the `End` of a non-folder, beside the root, or into
    /// a path the ignore rule hides, and `Conflict`, `ChangedOnDisk`, `UnsafeName` or `Io` like
    /// [`Collection::delete`], also for a drop in the item's own folder. `TargetChangedOnDisk`
    /// means the folder it was to go to is no longer a real one. `Unorderable` means the item or
    /// the sibling takes no number, or names a row without one that would stand between the item
    /// and the sibling, though the place asked for is on this side of that row. An item without a
    /// number still moves `Inside` or to the `End` of another folder, as it is, and the `End` is
    /// below every row that has a seq. `Refused` means a file to number holds an edit its kind
    /// refuses. All of these come before the first write. `Renumber` means the item moved but a
    /// seq could not be written, and `OrderNotSaved` that a move within one folder stopped while
    /// writing.
    pub fn move_item(&mut self, item: &ItemPath, to: DropTarget) -> Result<ItemPath, TreeError> {
        let invalid = || TreeError::InvalidMove { item: item.clone() };
        let source_dir = item.parent().ok_or_else(invalid)?;
        let (target, into) = match &to {
            DropTarget::Inside(t) | DropTarget::End(t) => (t, true),
            DropTarget::Before(t) | DropTarget::After(t) => (t, false),
        };
        for path in [item, target] {
            if !self.exists(path) {
                return Err(TreeError::NotFound { item: path.clone() });
            }
        }
        let under_item = target.as_str().starts_with(&format!("{}/", item.as_str()));
        if target == item || under_item || (into && self.folder(target).is_none()) {
            return Err(invalid());
        }
        let dir = if into {
            target.clone()
        } else {
            target.parent().ok_or_else(invalid)?
        };
        let stays = dir == source_dir;
        if !stays && self.is_ignored(&dir.to_path(&self.root).join(item.file_name())) {
            return Err(invalid());
        }
        // Asked for a drop in the item's own folder too, which writes numbers through its path.
        let kind = Kind::of(self.folder(item).is_some());
        self.check_move(item, &dir, kind)?;

        // Take the item out of the order shown, then work out the numbers that put it back in.
        let mut left = self.orderable_rows(&source_dir);
        let from = left.iter().position(|(path, _)| path == item);
        let dragged = from.map(|at| left.remove(at).1);
        let (others, left) = if stays {
            (left, Vec::new())
        } else {
            (self.orderable_rows(&dir), left)
        };
        let rows: Vec<Listed> = others.iter().map(|(_, row)| *row).collect();
        let from = from.filter(|_| stays);
        let all = self.rows_where(&dir, |_| true);
        let unorderable = |path: &ItemPath| TreeError::Unorderable { item: path.clone() };
        let beside = |sibling: &ItemPath| {
            let at = others.iter().position(|(path, _)| path == sibling);
            at.ok_or_else(|| unorderable(sibling))
        };
        let mut line = None;
        let numbers = match (&to, dragged) {
            (DropTarget::Inside(_), _) if stays => return Ok(item.clone()),
            (DropTarget::Inside(_), Some(_)) => Numbers {
                item: Some(self.next_seq_without(&dir, item)),
                ..Numbers::default()
            },
            (DropTarget::Inside(_), None) => Numbers::default(),
            (DropTarget::End(_), None) if !stays => Numbers::default(),
            (_, None) => return Err(unorderable(item)),
            (DropTarget::Before(t) | DropTarget::After(t), Some(row)) => {
                let at = beside(t)?;
                let slot = match to {
                    DropTarget::Before(_) => Slot::Before(at),
                    _ => Slot::After(at),
                };
                // With none of its kind to go next to, the line is where the two kinds meet.
                let (at, below) = neighbour(&rows, row, slot).unwrap_or((at, !row.folder));
                let drawn = self.line(&dir, &others[at].0, below, row.folder);
                // A row in the way keeps the item out of its place, though no numbered row does.
                let from = from.filter(|_| drawn.in_the_way(&all, item).is_none());
                let numbers = place_past(&rows, row, from, slot, drawn.least);
                line = Some((drawn, row));
                numbers
            }
            (DropTarget::End(_), Some(row)) => {
                // Only rows without a seq may be below the last item.
                let mut below = all.iter().skip_while(|(path, _)| path != item).skip(1);
                let last = below.all(|(_, r)| r.seq.is_none() || r.folder != row.folder);
                let from = from.filter(|_| last);
                // Past the seqs of the rows that take no number, which stay as they are.
                let unnumbered = self.rows_where(&dir, |row| !row.is_orderable());
                let least = past(&unnumbered);
                let next = self.next_seq_without(&dir, item).max(least);
                let mut numbers = place(&rows, row, from, Slot::Last { next });
                // Numbering the others too counts only rows that take a number.
                if numbers != Numbers::default() && numbers.item.or(row.seq) < Some(least) {
                    numbers.item = Some(least);
                }
                numbers
            }
        };
        let named = |list: &[(ItemPath, Listed)], numbers: Vec<(usize, u64)>| {
            let paths = numbers
                .into_iter()
                .map(|(at, seq)| (list[at].0.clone(), seq));
            paths.collect::<Vec<_>>()
        };
        let gap: Vec<Listed> = left.iter().map(|(_, row)| *row).collect();
        let mut changes = named(&left, close_up(&gap));
        changes.extend(named(&others, numbers.others));

        let free_path = || self.free_target(item, &dir, item.file_name());
        // The numbers put the item in order with the rows that have one. Another row may still
        // part it from its target, and then the item would not be where it was put.
        if let Some((line, mut row)) = line {
            row.seq = numbers.item.or(row.seq);
            let path = if stays {
                item.clone()
            } else {
                free_path()?.path().clone()
            };
            let after = self.rows_after(&dir, item, (path.clone(), row), &changes);
            if let Some(between) = line.in_the_way(&after, &path) {
                return Err(unorderable(&between));
            }
        }

        // The item's own write is checked too, while it still sits at its old path.
        let own = |path: &ItemPath| numbers.item.map(|seq| (path.clone(), seq));
        let mut checked = changes.clone();
        checked.extend(own(item));
        self.check_folder_files(&checked)?;
        self.check_targets(&checked)?;
        // An edit its kind refuses would stop the writing halfway.
        for doc in checked.iter().filter_map(|(path, _)| self.seq_file(path)) {
            doc.check_allowed()?;
        }
        if stays {
            self.write_seqs(checked)
                .map_err(|source| TreeError::OrderNotSaved {
                    source: Box::new(source),
                })?;
            return Ok(item.clone());
        }
        // Asked again right before the rename, which would replace a file there.
        let target = free_path()?;
        self.rename_on_disk(item, &target, kind, DiskAction::Moved)?;
        let moved = target.path().clone();
        changes.extend(own(&moved));
        // The rename is done, so a renumber failure must still tell the caller where the item is.
        self.write_seqs(changes)
            .map_err(|source| TreeError::Renumber {
                moved: moved.clone(),
                source: Box::new(source),
            })?;
        Ok(moved)
    }

    /// The seq a new item in the folder `dir` would get if `item` were not in it.
    fn next_seq_without(&self, dir: &ItemPath, item: &ItemPath) -> u64 {
        let mut siblings = self.folder(dir).map_or_else(Vec::new, |f| numbered(dir, f));
        siblings.retain(|sibling| sibling.path != *item);
        next_seq(&siblings)
    }

    /// Renumber the items of the folder `dir` 1..n in case-insensitive natural name order, as
    /// one batch checked before any write. Folders and requests share one numbering, as in
    /// a drop. Returns the items whose seq changed; an already sorted folder writes nothing.
    ///
    /// Fails with `NotFound` for an unknown folder, and `Conflict` or `Io` like
    /// [`Collection::delete`].
    pub fn sort_by_name(&mut self, dir: &ItemPath) -> Result<Vec<ItemPath>, TreeError> {
        if self.is_draft(dir) || self.folder(dir).is_none() {
            return Err(TreeError::NotFound { item: dir.clone() });
        }
        let list = self.renumberable(dir);
        let changes = renumbered(&list, sort_names(&items_of(&list)));
        if changes.is_empty() {
            return Ok(Vec::new());
        }
        self.check_targets(&changes)?;
        let paths = changes.iter().map(|(p, _)| p.clone()).collect();
        self.write_seqs(changes)?;
        Ok(paths)
    }

    /// `InvalidName` before any write when the ignore rule hides `path`, which the next
    /// reload would drop again.
    pub(super) fn refuse_hidden(&self, path: &Path, name: &str) -> Result<(), TreeError> {
        if self.is_ignored(path) {
            return Err(TreeError::InvalidName {
                name: name.to_owned(),
                kept: None,
            });
        }
        Ok(())
    }

    /// Whether `path` is in the tree; a draft is not.
    fn exists(&self, path: &ItemPath) -> bool {
        !self.is_draft(path)
            && (self.folder(path).is_some()
                || self.request(path).is_some()
                || self.opaque_item(path).is_some())
    }

    /// The items of `dir` that take a place, in the order it shows them.
    fn orderable_rows(&self, dir: &ItemPath) -> Vec<(ItemPath, Listed)> {
        self.rows_where(dir, |row| row.is_orderable())
    }

    /// The items of `dir` that `keep` holds for, in the order it shows them.
    fn rows_where(
        &self,
        dir: &ItemPath,
        keep: impl Fn(&Sibling<'_>) -> bool,
    ) -> Vec<(ItemPath, Listed)> {
        let rows = self.folder(dir).map(Folder::siblings).unwrap_or_default();
        (rows.iter().filter(|row| keep(row)))
            .filter_map(|row| {
                let listed = Listed {
                    folder: matches!(row, Sibling::Folder(_)),
                    seq: row.seq(),
                };
                Some((self.item_path(row.path())?, listed))
            })
            .collect()
    }

    /// The line above `target` in the folder `dir`, or under it when `below`, for an item that is
    /// a `folder` or not.
    fn line(&self, dir: &ItemPath, target: &ItemPath, below: bool, folder: bool) -> Line {
        let unnumbered = self.rows_where(dir, |row| !row.is_orderable());
        let all = self.rows_where(dir, |_| true);
        let at = all.iter().position(|(path, _)| path == target);
        let at = at.unwrap_or(all.len());
        let of_kind = |rows: &[(ItemPath, Listed)]| -> Vec<(ItemPath, Listed)> {
            let mut rows = rows.to_vec();
            rows.retain(|row| row.1.folder == folder && unnumbered.contains(row));
            rows
        };
        let (above, under) = (of_kind(&all[..at]), of_kind(&all[at..]));
        let least = past(&above);
        let far = if below { under } else { above };
        Line {
            target: target.clone(),
            far: far.into_iter().map(|(path, _)| path).collect(),
            least,
        }
    }

    /// Every row the folder `dir` shows once `item`, not counted among them now, is there as
    /// `new` and the seqs in `changes` are written.
    fn rows_after(
        &self,
        dir: &ItemPath,
        item: &ItemPath,
        new: (ItemPath, Listed),
        changes: &[(ItemPath, u64)],
    ) -> Vec<(ItemPath, Listed)> {
        let mut rows = self.rows_where(dir, |_| true);
        rows.retain(|(path, _)| path != item);
        let written: HashMap<&ItemPath, u64> = changes.iter().map(|(p, seq)| (p, *seq)).collect();
        for (path, row) in &mut rows {
            row.seq = written.get(path).copied().or(row.seq);
        }
        rows.push(new);
        let (folders, mut rest): (Vec<_>, Vec<_>) =
            rows.into_iter().partition(|(_, row)| row.folder);
        rest.sort_by(|(a, x), (b, y)| by_seq_then_file(x.seq, a.file_name(), y.seq, b.file_name()));
        let mut rows = sort_by_name_then_seq(folders, |(p, _)| p.file_name(), |(_, r)| r.seq);
        rows.extend(rest);
        rows
    }

    /// The siblings in `dir` a sort renumbers: every numbered one but a broken folder.
    fn renumberable(&self, dir: &ItemPath) -> Vec<Numbered> {
        let Some(folder) = self.folder(dir) else {
            return Vec::new();
        };
        numbered(dir, folder)
            .into_iter()
            .filter(|n| !n.file_broken)
            .collect()
    }

    /// `Conflict` before any write when a file a renumber will rewrite is not as loaded. A
    /// folder without a `folder.yml` on disk is checked when its file is created.
    fn check_targets(&self, changes: &[(ItemPath, u64)]) -> Result<(), TreeError> {
        for doc in changes.iter().filter_map(|(path, _)| self.seq_file(path)) {
            doc.check_unchanged()?;
        }
        Ok(())
    }

    /// `Conflict` before any write when a folder to number is gone or no longer a real one, or
    /// has a `folder.yml` that was not there when it was loaded. Asked before its file is read,
    /// which could be one outside the collection by now.
    fn check_folder_files(&self, changes: &[(ItemPath, u64)]) -> Result<(), TreeError> {
        for (path, _) in changes.iter().filter(|(p, _)| self.folder(p).is_some()) {
            let dir = path.to_path(&self.root);
            check_folders(&self.root, path).map_err(|refusal| match refusal {
                Refusal::Changed => TreeError::Conflict { path: dir.clone() },
                refusal => refusal.for_item(path, DiskAction::Moved),
            })?;
            let there = |path: &Path| match fs::symlink_metadata(path) {
                Ok(_) => Ok(true),
                Err(e) if e.kind() == ErrorKind::NotFound => Ok(false),
                Err(e) => Err(io_error(path, e)),
            };
            if !there(&dir)? {
                return Err(TreeError::Conflict { path: dir });
            }
            let file = dir.join(FOLDER_FILE);
            if self.seq_file(path).is_none() && there(&file)? {
                return Err(TreeError::Conflict { path: file });
            }
        }
        Ok(())
    }

    /// The file on disk that holds the seq of the item at `path`; `None` for a folder without a
    /// `folder.yml` there.
    fn seq_file(&self, path: &ItemPath) -> Option<&Document> {
        if let Some(r) = self.request(path) {
            return Some(r.document());
        }
        if let Some(o) = self.opaque_item(path) {
            return Some(o.document());
        }
        let file = self.folder(path).and_then(|f| f.file.as_ref());
        (file.map(FolderFile::document)).filter(|d| d.loaded_hash().is_some())
    }

    /// Write each new seq through to disk, then re-sort the touched folders. On an error the
    /// files already written stay, and the collection is reloaded so memory matches the disk.
    fn write_seqs(&mut self, changes: Vec<(ItemPath, u64)>) -> Result<(), TreeError> {
        for (path, seq) in &changes {
            if let Err(error) = self.write_seq(path, *seq) {
                self.catch_up();
                return Err(error);
            }
        }
        for (path, _) in &changes {
            if let Some(folder) = path.parent().and_then(|p| self.folder_mut(&p)) {
                sort_lists(folder);
            }
        }
        Ok(())
    }

    fn write_seq(&mut self, path: &ItemPath, seq: u64) -> Result<(), TreeError> {
        let value = Some(Value::from(seq));
        if let Some(r) = self.request_mut(path) {
            return Ok(r.document_mut().write_info("seq", value, INFO_ORDER)?);
        }
        if let Some(o) = self.opaque_item_mut(path) {
            return Ok(o.document_mut().write_info("seq", value, INFO_ORDER)?);
        }
        match self.folder_mut(path) {
            Some(folder) => write_folder(folder, None, Some(seq)),
            None => Ok(()),
        }
    }

    /// Load the request just written at `path` into the folder `parent`.
    pub(super) fn insert_request(
        &mut self,
        parent: &ItemPath,
        path: &Path,
    ) -> Result<ItemPath, TreeError> {
        let request = RequestFile::load(path)
            .map_err(|e| io_error(path, std::io::Error::other(e.message().to_owned())))?;
        let folder = self.folder_mut(parent).ok_or_else(|| TreeError::NotFound {
            item: parent.clone(),
        })?;
        folder.requests.push(request);
        sort_lists(folder);
        child(parent, path)
    }

    /// Remove the request file at `item` from disk and memory without renumbering or checking
    /// its siblings, for undoing a request this process just created. `ChangedOnDisk` when it is no
    /// longer in place, and `Io` when removal fails.
    pub(crate) fn discard_request(&mut self, item: &ItemPath) -> Result<(), TreeError> {
        let removed = self.spot(item, Kind::File).remove_file();
        removed.map_err(|refusal| self.refused(refusal, item, DiskAction::Deleted))?;
        self.detach(item);
        Ok(())
    }

    /// Take the node at `item` out of its folder.
    fn detach(&mut self, item: &ItemPath) -> Option<Node> {
        let name = item.file_name().to_owned();
        let folder = self.folder_mut(&item.parent()?)?;
        if let Some(i) = folder.folders.iter().position(|f| f.dir_name == name) {
            return Some(Node::Folder(folder.folders.remove(i)));
        }
        if let Some(i) = folder.requests.iter().position(|r| r.file_name() == name) {
            return Some(Node::Request(folder.requests.remove(i)));
        }
        let i = folder.opaque.iter().position(|o| o.file_name() == name)?;
        Some(Node::Opaque(folder.opaque.remove(i)))
    }

    /// Put a node renamed on disk from `from` to `to` into the folder `dir`, carrying its paths
    /// and the load errors and drafts under it along. Without a node only those two follow.
    fn attach(&mut self, dir: &ItemPath, node: Option<Node>, from: &Path, to: &Path) {
        for error in &mut self.load_errors {
            error.relocate(from, to);
        }
        sort_load_errors(&mut self.load_errors);
        self.drafts.iter_mut().for_each(|d| d.relocate(from, to));
        let (Some(node), Some(folder)) = (node, self.folder_mut(dir)) else {
            return;
        };
        match node {
            Node::Folder(mut f) => {
                f.relocate(from, to);
                folder.folders.push(f);
            }
            Node::Request(mut r) => {
                r.relocate(from, to);
                folder.requests.push(r);
            }
            Node::Opaque(mut o) => {
                o.relocate(from, to);
                folder.opaque.push(o);
            }
        }
        sort_lists(folder);
    }
}

/// Refuses a folder whose `folder.yml` failed to load, since a write would replace it.
fn check_folder_loaded(folder: &Folder) -> Result<(), TreeError> {
    if !folder.file_broken {
        return Ok(());
    }
    let source = std::io::Error::new(ErrorKind::InvalidData, "folder.yml does not load");
    Err(io_error(&folder.path.join(FOLDER_FILE), source))
}

/// Write a folder's name or seq into its `folder.yml`. Without one on disk, Bruno's minimal
/// file is created (`info` plus an empty `request`); an unsaved draft keeps its edits on top.
/// A `folder.yml` that failed to load is never replaced (`Io`, `InvalidData`).
fn write_folder(
    folder: &mut Folder,
    name: Option<&str>,
    seq: Option<u64>,
) -> Result<(), TreeError> {
    check_folder_loaded(folder)?;
    let path = folder.path.join(FOLDER_FILE);
    if let Some(file) = folder
        .file
        .as_mut()
        .filter(|f| f.document().loaded_hash().is_some())
    {
        if let Some(name) = name {
            file.write_name(name)?;
        }
        if let Some(seq) = seq {
            file.write_seq(seq)?;
        }
        return Ok(());
    }
    let mut info = vec![
        ("name", Value::from(name.unwrap_or(&folder.dir_name))),
        ("type", Value::from("folder")),
    ];
    info.extend(seq.map(|s| ("seq", Value::Number(s.into()))));
    let root = mapping(vec![
        ("info", Value::Mapping(mapping(info))),
        ("request", Value::Mapping(Mapping::new())),
    ]);
    let created = Document::create(&path, root).map_err(|source| match source.kind() {
        ErrorKind::AlreadyExists => TreeError::Conflict { path: path.clone() },
        _ => io_error(&path, source),
    })?;
    match &mut folder.file {
        Some(draft) => {
            draft.document_mut().adopt_saved(created);
            if let Some(name) = name {
                draft.set_name(name);
            }
            if let Some(seq) = seq {
                draft.set_seq(seq);
            }
        }
        None => folder.file = Some(FolderFile::from_document(created)),
    }
    Ok(())
}

/// The item path of `path`, a file or directory just made in the folder `parent`.
pub(super) fn child(parent: &ItemPath, path: &Path) -> Result<ItemPath, TreeError> {
    path.file_name()
        .and_then(|n| n.to_str())
        .and_then(|n| parent.join(n))
        .ok_or_else(|| {
            io_error(
                path,
                std::io::Error::new(ErrorKind::InvalidData, "not a UTF-8 file name"),
            )
        })
}

/// The least number above every seq of `rows`.
fn past(rows: &[(ItemPath, Listed)]) -> u64 {
    let highest = rows.iter().filter_map(|(_, row)| row.seq).max();
    highest.map_or(1, |seq| seq.saturating_add(1))
}

fn items_of(list: &[Numbered]) -> Vec<SeqItem> {
    list.iter().map(|n| n.item.clone()).collect()
}

/// Map renumbering results, by index into `list`, to item paths.
fn renumbered(list: &[Numbered], changes: Vec<(usize, u64)>) -> Vec<(ItemPath, u64)> {
    changes
        .into_iter()
        .map(|(i, seq)| (list[i].path.clone(), seq))
        .collect()
}

/// The `seq` a new item in the folder `dir`, at `dir_path`, gets.
pub(super) fn new_seq(dir_path: &ItemPath, dir: &Folder) -> u64 {
    next_seq(&numbered(dir_path, dir))
}

/// The `seq` for a new item: Bruno's count of folders and request-type items plus one, raised
/// past the highest sibling `seq` (`app` items included) so a hand-set number never ties.
fn next_seq(siblings: &[Numbered]) -> u64 {
    let counted = siblings
        .iter()
        .filter(|s| matches!(s.class, Class::Folder | Class::Request))
        .count() as u64;
    let highest = siblings
        .iter()
        .filter_map(|s| s.item.seq)
        .max()
        .unwrap_or(0);
    (counted + 1).max(highest + 1)
}

#[cfg(test)]
mod failure_tests;

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    fn request(name: &str, seq: u64) -> String {
        format!(
            "info:\n  name: {name}\n  type: http\n  seq: {seq}\nhttp:\n  method: GET\n  url: http://localhost/\n"
        )
    }

    /// A collection with these files at its root.
    fn open(files: &[(&str, String)]) -> (tempfile::TempDir, Collection) {
        let dir = tempfile::TempDir::new().expect("tempdir");
        let root = "opencollection: \"1.0.0\"\ninfo:\n  name: t\n";
        fs::write(dir.path().join("opencollection.yml"), root).expect("writes");
        for (rel, text) in files {
            fs::write(dir.path().join(rel), text).expect("writes");
        }
        let c = Collection::open(dir.path()).expect("opens");
        (dir, c)
    }

    /// A trashed item read back from a record, with no bin behind it.
    fn trashed(item: &str, tail: &[(&str, u64, u64)]) -> Trashed {
        let path = |rel: &str| ItemPath::new(rel).expect("path");
        let tail = tail.iter().map(|&(p, old, new)| (path(p), old, new));
        let handle = TrashHandle::new(PathBuf::from(item), "id".into());
        Trashed::from_parts(path(item), handle, tail.collect(), Vec::new())
    }

    fn disk_seq(dir: &Path, rel: &str) -> Option<u64> {
        let text = fs::read_to_string(dir.join(rel)).expect("reads");
        let doc: Value = yaml_serde::from_str(&text).expect("yaml");
        doc["info"]["seq"].as_u64()
    }

    #[test]
    fn only_a_folder_still_there_counts_as_partly_deleted() {
        let dir = tempfile::TempDir::new().expect("tempdir");
        let full = dir.path().join("f");
        let before = [full.join("x.yml")];
        let stopped = || stopped_delete(&full, &before, ErrorKind::PermissionDenied.into());
        // A lost share makes the folder and its entries all read as "not found".
        let err = stopped();
        assert!(matches!(err, TreeError::Io { .. }), "{err:?}");
        fs::create_dir(&full).expect("mkdir");
        let err = stopped();
        assert!(matches!(err, TreeError::PartlyDeleted { .. }), "{err:?}");
        fs::write(&before[0], "").expect("write");
        let err = stopped();
        assert!(matches!(err, TreeError::Io { .. }), "{err:?}");
    }

    #[test]
    fn a_restored_item_is_numbered_into_place_with_its_siblings() {
        // [a, b, c] with b deleted: c closed the gap, and b came back still numbered 2.
        let (dir, mut c) = open(&[
            ("a.yml", request("a", 1)),
            ("b.yml", request("b", 2)),
            ("c.yml", request("c", 2)),
        ]);
        let b = trashed("b.yml", &[("c.yml", 3, 2)]);
        c.renumber_restored(&ItemPath::root(), &[&b])
            .expect("renumbers");
        let seqs = ["a.yml", "b.yml", "c.yml"].map(|f| disk_seq(dir.path(), f));
        assert_eq!(seqs, [1, 2, 3].map(Some));
    }

    #[test]
    fn an_item_that_did_not_load_takes_no_number() {
        let (dir, mut c) = open(&[
            ("a.yml", request("a", 1)),
            ("b.yml", "info: [\n".to_owned()),
            ("c.yml", request("c", 3)),
        ]);
        let b = trashed("b.yml", &[("c.yml", 3, 2)]);
        c.renumber_restored(&ItemPath::root(), &[&b])
            .expect("renumbers");
        assert_eq!(disk_seq(dir.path(), "a.yml"), Some(1));
        assert_eq!(disk_seq(dir.path(), "c.yml"), Some(2));
    }
}
