//! The background actor that owns one collection: it applies commands in send order and
//! publishes one snapshot per batch of queued commands.

use std::collections::{BTreeSet, HashMap, HashSet};
use std::mem;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use apinata_core::contract::Contract;
use apinata_core::import::SpecLocation;
use apinata_core::import::{
    CollectionFormat, CollectionOptions, ImportBundle, ImportReport, ImportedEnvironment,
    ImportedRequest, ImportedSecret, Placed, PrunedRequest, TakeSpec, UpdateOptions, UpdateSummary,
    add_environment, apply_update, auth_secret_fields, can_update, claim_secret_names_besides,
    parse_collections, place_bundles, plan_update, recorded_spec, replace_auth_secret,
    secret_environment, secret_name_base, store_request_secrets,
};
use apinata_core::team::ConflictCopies;
use apinata_core::{
    AuthSpec, Change, ChangeKind, Collection, CopyReceipt, DiskState, DropTarget, EnvError,
    EnvOverlay, FileAccess, GitError, GitOptions, IgnorePolicy, ItemKind, ItemPath, OpenError,
    OpenOptions, PlanOptions, RuntimeVars, SaveError, SecretError, SecretKey, SecretName,
    SecretStore, TokenCache, Trash, Trashed, TreeError, VarContext, VariableSet, restore_blocker,
};
use async_channel::{Receiver, Sender};

use crate::auth_secrets;
use crate::blocking::off_thread;
use crate::command::{
    Command, Edit, EnvOp, Envelope, Field, GrpcPrepared, HeldSecret, MOVE_SLOT, McpPrepared,
    NetworkOp, Notice, NoticeKind, PlanError, Planned, SecretRef, Target, TreeOp, WsPrepared,
    not_restored_why,
};
use crate::context_cache::ContextCache;
use crate::contract_cache::ContractCache;
use crate::env_table;
use crate::model::OPEN_PANIC_MESSAGE;
use crate::network_secrets;
use crate::orphan_section::{FilelessGroup, ListOnce, fileless_groups};
use crate::snapshot::{CollectionSnapshot, SnapshotCache, unopenable};
use crate::stale::{Reloaded, StaleLedger, is_within, moved};

/// The notice for an import sent before a reload of its request.
const RELOADED_MESSAGE: &str = "the request was reloaded from disk; import it again";

/// The warning after a paste that took comments into another collection.
const COMMENTS_COPIED: &str =
    "Comments in the files were copied too. The app doesn't show them, so check them for secrets.";

/// What the actor tells its model.
pub enum Update {
    /// A new published state.
    Snapshot(Arc<CollectionSnapshot>),
    /// The collection could not be opened; the actor has stopped.
    OpenFailed(String),
    /// The collection is in the legacy .bru format; the actor has stopped.
    LegacyFormat(String),
    /// The root is an empty folder, one a new collection could fill; the actor has stopped.
    EmptyFolder(String),
    /// A finished branch switch still has to write the collection's file; the actor has stopped.
    Unwritten(String),
    /// A panic stopped the actor; it applies nothing more.
    Stopped,
}

/// Test-only fault injection: each hook runs just before its real step, on the actor.
#[doc(hidden)]
#[derive(Debug, Default, Clone)]
pub struct Faults {
    /// Runs before the collection opens.
    pub open: Option<fn()>,
    /// Runs before each publish, given the new snapshot's sequence.
    pub publish: Option<fn(u64)>,
    /// Read after each command arrives; while it is set the actor applies nothing. Each test
    /// owns its flag, so parallel tests never share stall state.
    pub stall: Option<std::sync::Arc<std::sync::atomic::AtomicBool>>,
    /// While set, creating a draft from a snapshot fails, as when its folder vanished between
    /// the restore's snapshot and the command.
    pub refuse_draft_from: Option<std::sync::Arc<std::sync::atomic::AtomicBool>>,
    /// The trash the actor deletes into; without one, a `Trash` command fails.
    pub trash: Option<Arc<dyn Trash>>,
}

/// Open the collection at `root`, publish it, then apply `commands` until the channel closes
/// or nobody listens on `updates`. A panic ends the actor with `OpenFailed` while opening and
/// `Stopped` afterwards. Where the collection's file is missing, a branch switch that could not
/// write it is finished first, with `git`.
#[expect(
    clippy::too_many_arguments,
    reason = "each is a distinct shared handle or channel"
)]
pub async fn run_actor(
    root: PathBuf,
    store: Arc<dyn SecretStore>,
    commands: Receiver<Envelope>,
    updates: Sender<Update>,
    faults: Faults,
    runtime: RuntimeVars,
    overlay: EnvOverlay,
    tokens: TokenCache,
    network_ack: Option<PathBuf>,
    git: Option<GitOptions>,
) {
    // gpui's pool threads run tasks with no unwind guard, so every synchronous step is caught
    // here. The payload is never reported: it may quote file content.
    let options = OpenOptions::new().ignore(IgnorePolicy::BrunoApp);
    let open = || {
        catch_unwind(AssertUnwindSafe(|| {
            if let Some(hook) = faults.open {
                hook();
            }
            Collection::open_with(&root, &options)
        }))
    };
    let mut opened = open();
    if lacks_file(&opened)
        && let Some(git) = git
    {
        let at = root.clone();
        let settled = off_thread(move || {
            let settled = apinata_core::settle_move(&at, &git);
            (settled, apinata_core::switch_files(&at, &git))
        });
        let settled = settled.recv().await;
        opened = open();
        // The folder is no other kind of folder while its own file still waits to be written.
        if lacks_file(&opened)
            && let Ok((Err(GitError::Unfinished(why)), files)) = settled
            && files.is_some_and(|files| files.contains(&root.join("opencollection.yml")))
        {
            let _ = updates.send(Update::Unwritten(why)).await;
            return;
        }
    }
    let made = opened.and_then(|opened| {
        catch_unwind(AssertUnwindSafe(|| {
            opened.map(|c| Actor::new(c, store, runtime, overlay, tokens))
        }))
    });
    let mut actor = match made {
        Ok(Ok(mut actor)) => {
            actor.refuse_draft_from = faults.refuse_draft_from.clone();
            actor.network_ack = network_ack;
            if let Some(trash) = &faults.trash {
                actor.trash = Arc::clone(trash);
            }
            actor
        }
        Ok(Err(e @ OpenError::LegacyFormat { .. })) => {
            let _ = updates.send(Update::LegacyFormat(e.to_string())).await;
            return;
        }
        Ok(Err(e @ OpenError::NotACollection { .. })) if Collection::is_empty_dir(&root) => {
            let _ = updates.send(Update::EmptyFolder(e.to_string())).await;
            return;
        }
        Ok(Err(e)) => {
            let _ = updates.send(Update::OpenFailed(e.to_string())).await;
            return;
        }
        Err(_) => {
            let message = OPEN_PANIC_MESSAGE.to_owned();
            let _ = updates.send(Update::OpenFailed(message)).await;
            return;
        }
    };
    let Some(opening) = guarded_publish(&mut actor, &faults) else {
        let _ = updates.send(Update::Stopped).await;
        return;
    };
    if updates.send(Update::Snapshot(opening)).await.is_err() {
        return;
    }
    while let Ok(first) = commands.recv().await {
        if faults
            .stall
            .as_ref()
            .is_some_and(|flag| flag.load(std::sync::atomic::Ordering::SeqCst))
        {
            std::future::pending::<()>().await;
        }
        // Drain what queued meanwhile, so a burst of keystrokes costs one snapshot.
        let applied = catch_unwind(AssertUnwindSafe(|| {
            actor.apply(first);
            while let Ok(next) = commands.try_recv() {
                actor.apply(next);
            }
        }));
        let published = applied
            .ok()
            .and_then(|()| guarded_publish(&mut actor, &faults));
        let Some(snapshot) = published else {
            let _ = updates.send(Update::Stopped).await;
            return;
        };
        if updates.send(Update::Snapshot(snapshot)).await.is_err() {
            break;
        }
    }
}

/// Whether the open failed because the folder has no `opencollection.yml`.
fn lacks_file(opened: &std::thread::Result<Result<Collection, OpenError>>) -> bool {
    matches!(
        opened,
        Ok(Err(
            OpenError::NotACollection { .. } | OpenError::LegacyFormat { .. }
        ))
    )
}

/// Publish under an unwind guard; `None` means the publish panicked.
fn guarded_publish(actor: &mut Actor, faults: &Faults) -> Option<Arc<CollectionSnapshot>> {
    catch_unwind(AssertUnwindSafe(|| {
        if let Some(hook) = faults.publish {
            hook(actor.seq + 1);
        }
        actor.publish()
    }))
    .ok()
}

/// The collection and the bookkeeping between two snapshots.
struct Actor {
    collection: Collection,
    store: Arc<dyn SecretStore>,
    /// The active environment's name, if any.
    selected: Option<String>,
    // The item the last `ApplyImport` landed on, for the `StoreImportSecrets` that follows it.
    applied_import: Option<(ItemPath, Vec<ImportedSecret>)>,
    cache: SnapshotCache,
    context: ContextCache,
    seq: u64,
    acked: u64,
    notices: Vec<Notice>,
    ledger: StaleLedger,
    /// Edits held back per target until the user resends or discards them.
    stale: Arc<HashMap<Target, Vec<Edit>>>,
    /// Drafts whose file changed underneath them and still loads.
    changed: HashSet<Target>,
    /// Per environment name, the snapshot seq of the last reload that replaced its file's
    /// content from outside. Kept past removal, so a recreated namesake stamps higher.
    env_reloads: HashMap<String, u64>,
    /// Per request, folder and the collection, the snapshot seq of the last outside change
    /// to its file, so an unsaved document tells each change apart.
    reloads: HashMap<Target, u64>,
    /// How many times `.env` changed on disk, published for views that depend on its values.
    dotenv_seq: u64,
    /// How many saves have written a draft to its file, published for the mock server.
    save_seq: u64,
    /// Secrets moved out of unsaved drafts, by the target whose draft holds the reference and
    /// the `.env` name. Written to `.env` when that target is saved, dropped when discarded.
    held_dotenv: HashMap<(Target, String), String>,
    /// The held `.env` secrets a save has already said it left out, so each is told once.
    left_out: HashSet<(Target, String)>,
    /// Secrets kept out of unsaved drafts for an environment, by the target whose draft refers
    /// to them and the variable name. A save of that target stores those its file refers to; the
    /// others, and one the store refused, stay for a later save. Dropped when discarded.
    held_env: HashMap<(Target, String), HeldEnv>,
    /// Environments whose name changed on disk under a typed secret: what the user is told, and
    /// the first snapshot that tells it. What was sent before that did not know.
    unstored: HashMap<String, (String, u64)>,
    /// The keys `.env` defines, read again after `.env` changes.
    dotenv_stored: Arc<BTreeSet<String>>,
    dotenv_stored_stale: bool,
    /// Test-only: see `Faults::refuse_draft_from`.
    refuse_draft_from: Option<Arc<std::sync::atomic::AtomicBool>>,
    /// Where `Trash` commands send items.
    trash: Arc<dyn Trash>,
    /// Items trashed and not yet forgotten, by the id of the command that trashed them.
    trashed: HashMap<u64, Trashed>,
    /// What each move, rename or put-back changed, by its command id, until forgotten.
    seq_records: HashMap<u64, apinata_core::SeqRecord>,
    /// Requests a spec update removed and not yet forgotten, by a ticket from `prune_ticket`.
    pruned: HashMap<u64, PrunedRequest>,
    /// The next ticket for an item a spec update removed. They count down from the top, so they
    /// never meet the command ids a delete's tickets are, which count up from 1.
    prune_ticket: u64,
    /// The record of acknowledged network settings, when the app keeps one.
    network_ack: Option<PathBuf>,
    /// What the last Network notice showed, recorded as is by Acknowledge.
    network_shown: Option<apinata_core::ShownNetwork>,
    /// The settings in memory when they differ from what was seen only by the person's own
    /// unsaved edits; a send that uses exactly these is not asked about.
    network_own: Option<apinata_core::ShownNetwork>,
    /// Team conflict copies opened as edits, by their request, until that request settles.
    copies: HashMap<Target, (ConflictCopies, String)>,
    /// The contract to check responses against, its failure, or the load under way.
    contracts: ContractCache,
}

/// Apply a configuration edit to a `FolderFile` or `CollectionFile`, which share their
/// setters by macro rather than by trait.
macro_rules! config_edit {
    ($file:expr, $edit:expr, $unsupported:expr, $failed:expr) => {
        match $edit {
            Edit::Name(v) => $file.set_name(v),
            Edit::Headers(v) => $file.set_headers(v).map_err($failed)?,
            Edit::Auth(v) => $file.set_auth(v),
            Edit::Vars(v) => $file.set_vars(v),
            Edit::PostResponseVars(v) => $file.set_post_response_vars(v),
            Edit::Docs(v) => $file.set_docs(v),
            Edit::Script(phase, v) => $file.set_script(phase, v),
            _ => return Err($unsupported),
        }
    };
}

impl Actor {
    fn new(
        collection: Collection,
        store: Arc<dyn SecretStore>,
        runtime: RuntimeVars,
        overlay: EnvOverlay,
        tokens: TokenCache,
    ) -> Self {
        let mut contracts = ContractCache::default();
        contracts.arrived(collection.file().contract().source);
        Actor {
            collection,
            store,
            selected: None,
            applied_import: None,
            cache: SnapshotCache::new(),
            context: ContextCache::new(runtime, overlay, tokens),
            seq: 0,
            acked: 0,
            notices: Vec::new(),
            ledger: StaleLedger::new(),
            stale: Arc::default(),
            changed: HashSet::new(),
            env_reloads: HashMap::new(),
            reloads: HashMap::new(),
            dotenv_seq: 0,
            save_seq: 0,
            held_dotenv: HashMap::new(),
            left_out: HashSet::new(),
            held_env: HashMap::new(),
            unstored: HashMap::new(),
            dotenv_stored: Arc::default(),
            dotenv_stored_stale: true,
            refuse_draft_from: None,
            trash: Arc::new(crate::workspace::NoTrash),
            trashed: HashMap::new(),
            seq_records: HashMap::new(),
            pruned: HashMap::new(),
            prune_ticket: u64::MAX,
            network_ack: None,
            network_shown: None,
            network_own: None,
            copies: HashMap::new(),
            contracts,
        }
    }

    /// Apply one command; whatever goes wrong becomes a notice in the next snapshot.
    fn apply(&mut self, envelope: Envelope) {
        let (id, seen, basis) = (envelope.id, envelope.seen, envelope.basis);
        self.acked = id;
        let command = self.remap(envelope.command, seen);
        if shapes_context(&command) {
            self.context.invalidate();
        }
        // Only an edit of the Contract setting is the person typing a description source.
        let typing = matches!(
            &command,
            Command::Edit {
                target: Target::Collection,
                edit: Edit::Contract(_),
            }
        );
        let source = self.collection.file().contract().source;
        let unstored = self.unstored_before(&command, seen);
        // Core can find a file gone while it carries the command out.
        let waiting = match finds_nothing(&command) {
            true => Vec::new(),
            false => self.waiting_named(),
        };
        let outcome = match command {
            // Either would take the typed text out of its field, which holds the only copy.
            Command::Save(target) | Command::Overwrite(target) if unstored.is_some() => {
                Err(failed(&target, unstored.unwrap_or_default()))
            }
            Command::RevealSecret { reply, .. } if unstored.is_some() => {
                let _ = reply.try_send(Err(unstored.unwrap_or_default()));
                Ok(())
            }
            // Checked before the lookup, so an edit to an item a reload removed is held too.
            Command::Edit { target, edit } if self.ledger.is_stale(&target, basis) => {
                Arc::make_mut(&mut self.stale)
                    .entry(target.clone())
                    .or_default()
                    .push(edit);
                Err(NoticeKind::Stale(target))
            }
            // Network edits may write `.env`, so they bypass the generic setters.
            Command::Edit {
                target: Target::Collection,
                edit,
            } if edit.field() == Field::Network => self.network_edit(edit),
            // So may an OAuth 2.0 auth edit, for its client secret and password.
            Command::Edit {
                target,
                edit: edit @ (Edit::Auth(AuthSpec::OAuth2(_)) | Edit::MoveAuthSecrets),
            } if !matches!(target, Target::Environment(_)) => self.auth_edit(&target, edit),
            Command::Edit {
                target,
                edit: Edit::MoveToSecret { slotted, pinned },
            } if !matches!(target, Target::Environment(_)) => {
                let unpinned = pinned.is_none();
                // The editor records the move as a step once it knows the name taken.
                self.move_to_secret(&target, *slotted, pinned).map(|moved| {
                    if let (true, Some(reference)) = (unpinned, moved) {
                        let kind = NoticeKind::MovedToSecret(reference);
                        self.notices.push(Notice { command: id, kind });
                    }
                })
            }
            Command::Edit {
                target,
                edit: Edit::ReturnFromSecret { auth, reference },
            } if !matches!(target, Target::Environment(_)) => {
                self.return_from_secret(&target, *auth, &reference)
            }
            Command::Edit { target, edit } => self.edit(&target, edit),
            // An import is never held: the user re-imports against what the reload loaded.
            Command::ApplyImport { item, .. }
                if self.ledger.is_stale(&Target::Request(item.clone()), seen) =>
            {
                self.applied_import = None;
                Err(NoticeKind::Failed {
                    target: Some(Target::Request(item)),
                    message: RELOADED_MESSAGE.to_owned(),
                    row: None,
                })
            }
            Command::ApplyImport { item, mut request } => {
                // Names are settled before the request lands, so no earlier secret is taken
                // over; the secrets that follow are stored under the names settled here.
                claim_secret_names_besides(
                    &self.collection,
                    &mut request,
                    self.selected.as_deref(),
                    &*self.store,
                    &self.held_env_names(),
                );
                let applied = self.apply_import(&item, &request);
                self.applied_import = applied.is_ok().then(|| (item, request.secrets.clone()));
                applied
            }
            Command::HoldImportSecrets { item, reply } => {
                // Only the import that just applied to this item may hold its secrets, under the
                // names it settled.
                let secrets = match self.applied_import.take() {
                    Some((at, secrets)) if at == item => secrets,
                    _ => Vec::new(),
                };
                let _ = reply.try_send(self.hold_import(&Target::Request(item), secrets));
                Ok(())
            }
            Command::ImportEnvironment { env, reply } => match self.import_environment(&env) {
                Ok((name, report)) => {
                    let _ = reply.try_send(Ok(report));
                    let kind = NoticeKind::EnvironmentCreated(name);
                    self.notices.push(Notice { command: id, kind });
                    Ok(())
                }
                Err(message) => {
                    let _ = reply.try_send(Err(message.clone()));
                    Err(NoticeKind::Failed {
                        target: None,
                        message,
                        row: None,
                    })
                }
            },
            Command::FileTexts { target, reply } => {
                let texts = self
                    .file_path(&target)
                    .ok()
                    .and_then(|path| self.collection.file_texts(&path));
                let _ = reply.try_send(texts);
                Ok(())
            }
            Command::UpdateInfo { reply } => {
                let _ = reply.try_send(can_update(&self.collection, &ItemPath::root()));
                Ok(())
            }
            Command::RecordedSpec { reply } => {
                let _ = reply.try_send(recorded_spec(&self.collection));
                Ok(())
            }
            Command::Contract { reply } => {
                self.contracts.plan(&self.collection, reply);
                Ok(())
            }
            Command::ContractLoaded { ticket, outcome } => {
                self.contracts.loaded(&self.collection, ticket, outcome);
                Ok(())
            }
            Command::ContractRetry => {
                self.contracts.forget();
                Ok(())
            }
            Command::ContractAnswerRemoved(answer) => {
                self.contracts.answer_removed(&answer);
                Ok(())
            }
            Command::UpdateFolders { reply } => {
                let _ = reply.try_send(self.collection.baseline_folders());
                Ok(())
            }
            Command::PlanUpdate {
                bundle,
                prune,
                folder,
                reply,
            } => {
                let _ = reply.try_send(self.plan_spec_update(&bundle, prune, folder));
                Ok(())
            }
            Command::ApplyUpdate {
                bundle,
                prune,
                folder,
                take,
                reply,
            } => {
                let done = self.apply_spec_update(id, &bundle, prune, folder, take);
                let _ = reply.try_send(done);
                Ok(())
            }
            Command::ImportCapture { har, into, reply } => {
                let _ = reply.try_send(self.import_capture(&har, &into));
                Ok(())
            }
            Command::Save(target) => self.save(id, &target),
            Command::Revert(target) => self.revert(&target),
            Command::Overwrite(target) => self.overwrite(id, &target),
            Command::DiscardStale(target) => {
                self.discard_stale(&target);
                Ok(())
            }
            Command::AdoptCopy {
                item,
                copies,
                rel,
                reply,
            } => {
                let adopted = self.adopt_copy(item, copies, rel);
                reply.try_send(adopted).ok();
                Ok(())
            }
            Command::Network(op) => {
                self.network_op(op);
                Ok(())
            }
            Command::Reload(paths) => {
                for path in &paths {
                    self.contracts.touched(path);
                }
                // One pass, since opening a collection reports every entry it holds at once.
                self.reload(id, |c| c.reload_paths(&paths));
                Ok(())
            }
            Command::ReloadAll => {
                self.contracts.forget();
                self.reload(id, Collection::reload);
                Ok(())
            }
            Command::Tree(op) => self.tree(id, op).map(|done| {
                let done = done.map(|kind| Notice { command: id, kind });
                self.notices.extend(done);
            }),
            Command::Env(EnvOp::SetSecretValue { env, var, value }) => {
                self.set_secret_value(&env, &var, &value)
            }
            Command::Env(op) => self.env(op).map(|done| {
                let done = done.into_iter().map(|kind| Notice { command: id, kind });
                self.notices.extend(done);
            }),
            Command::SelectEnvironment(name) => {
                // Script-set environment values stay with the environment they were set under.
                if self.selected != name {
                    self.context.select_environment(name.as_deref());
                }
                self.selected = name;
                self.cache.touch_all();
                Ok(())
            }
            Command::SetGlobalEnvironment(globals) => {
                self.context.set_globals(globals);
                self.cache.touch_all();
                Ok(())
            }
            Command::Plan { item, reply } => {
                // The sender may have stopped waiting; a reply nobody reads is dropped.
                let _ = reply.try_send(self.plan(&item));
                Ok(())
            }
            Command::SioPrepare { item, reply } => {
                let _ = reply.try_send(self.sio_prepare(&item));
                Ok(())
            }
            Command::WsPrepare { item, reply } => {
                let _ = reply.try_send(self.ws_prepare(&item));
                Ok(())
            }
            Command::McpPrepare { item, reply } => {
                let _ = reply.try_send(self.mcp_prepare(&item));
                Ok(())
            }
            Command::GrpcPrepare { item, reply } => {
                let _ = reply.try_send(self.grpc_prepare(&item));
                Ok(())
            }
            Command::PlanSaved {
                item,
                options,
                reply,
            } => {
                let _ = reply.try_send(self.plan_saved(&item, &options));
                Ok(())
            }
            Command::PlanSavedItems {
                items,
                options,
                reply,
            } => {
                let _ = reply.try_send(self.plan_saved_items(&items, &options));
                Ok(())
            }
            Command::Variables { item, reply } => {
                let _ = reply.try_send(self.variables(&item));
                Ok(())
            }
            Command::UndefinedVariables { item, reply } => {
                let _ = reply.try_send(self.undefined_variables(&item));
                Ok(())
            }
            Command::MockSource { reply } => {
                let source = self.open_saved().and_then(|collection| {
                    let context = self.saved_context(&collection)?;
                    Ok(crate::command::MockSource {
                        collection,
                        context,
                    })
                });
                let _ = reply.try_send(source.map_err(|e| match e {
                    PlanError::Select(m) | PlanError::Context(m) => m,
                    PlanError::NotFound(item) => format!("{} not found", item.as_str()),
                }));
                Ok(())
            }
            Command::SecretValues { reply } => {
                let _ = reply.try_send(self.secret_values());
                Ok(())
            }
            Command::ReadRaw { item, reply } => {
                let file = item.to_path(self.collection.root());
                let read = self.collection.read_file(&file, FileAccess::Collection);
                let _ = reply.try_send(read.map_err(|e| e.to_string()));
                Ok(())
            }
            Command::ConvertPreview { item, kind, reply } => {
                let preview = self.collection.conversion_preview(&item, kind);
                let _ = reply.try_send(preview.map_err(|e| e.to_string()));
                Ok(())
            }
            Command::ConvertKind {
                item,
                kind,
                expected,
                reply,
            } => {
                self.cache.touch_all();
                let done = self.collection.convert_request(&item, kind, &expected);
                let _ = reply.try_send(done.map_err(|e| e.to_string()));
                Ok(())
            }
            Command::UndoConvert {
                item,
                conversion,
                reply,
            } => {
                self.cache.touch_all();
                let done = self.collection.undo_conversion(&item, &conversion);
                let _ = reply.try_send(done.map_err(|e| e.to_string()));
                Ok(())
            }
            Command::CopyOut { items, reply } => {
                let copies = items
                    .into_iter()
                    .map(|i| {
                        let copy = self.collection.paste_source(&i).map_err(|e| e.to_string());
                        (i, copy)
                    })
                    .collect();
                let _ = reply.try_send(copies);
                Ok(())
            }
            Command::Search {
                query,
                options,
                reply,
            } => {
                let found = self
                    .collection
                    .search_with(&query, &options)
                    .map_err(|e| e.to_string());
                let _ = reply.try_send(found);
                Ok(())
            }
            Command::Replace {
                query,
                replacement,
                options,
                scope,
                reply,
            } => {
                let done = self
                    .collection
                    .replace(&query, &replacement, &options, scope)
                    .map_err(|e| e.to_string());
                // Files were rewritten in memory and on disk, so every view is rebuilt for
                // the next snapshot; open tabs read their request from it.
                self.cache.touch_all();
                let _ = reply.try_send(done);
                Ok(())
            }
            Command::RevealSecret { env, var, reply } => {
                let value = self
                    .secret_key(&env, &var)
                    .and_then(|key| self.store.get(&key).map_err(|e| e.to_string()));
                let _ = reply.try_send(value);
                Ok(())
            }
            Command::StoredSecret { env, var, reply } => {
                let value = match self.collection.environment(&env) {
                    Some(_) => {
                        let key = self.collection.secret_key(&env, &var);
                        self.store.get(&key).map_err(|e| e.to_string())
                    }
                    None => Err(self.collection.environment_not_found(&env).to_string()),
                };
                let _ = reply.try_send(value);
                Ok(())
            }
            Command::OrphanedSecrets {
                env,
                reply,
                fileless,
            } => {
                let once = ListOnce::new(&*self.store);
                let names = self
                    .collection
                    .orphaned_secrets(&env, &once)
                    .map_err(|e| e.to_string());
                let _ = reply.try_send(names);
                if let Some(fileless) = fileless {
                    let _ = fileless.try_send(self.fileless_groups(&once));
                }
                Ok(())
            }
            Command::FilelessSecrets { reply } => {
                let _ = reply.try_send(self.fileless_groups(&*self.store));
                Ok(())
            }
            Command::RemoveFilelessSecrets { env, names, reply } => {
                let warnings = self
                    .collection
                    .remove_fileless_secrets(&env, &names, &*self.store)
                    .map(|warnings| warnings.iter().map(ToString::to_string).collect())
                    .map_err(|e| e.to_string());
                let _ = reply.try_send(warnings);
                Ok(())
            }
            Command::FindSecretRenames {
                range,
                copies,
                git,
                reply,
            } => {
                let found = self
                    .collection
                    .secret_renames(&range, copies.as_ref(), &*self.store, &git)
                    .map_err(|e| e.to_string());
                let _ = reply.try_send(found);
                Ok(())
            }
            Command::MoveSecretRenames { moves, reply } => {
                let _ = reply.try_send(self.move_secret_renames(&moves));
                Ok(())
            }
            Command::FinishReentered { from, to, reply } => {
                let done = self
                    .collection
                    .finish_reentered(&from, &to, &*self.store)
                    .map_err(|e| e.to_string());
                let _ = reply.try_send(done);
                Ok(())
            }
            Command::RemoveOrphanedSecrets { env, names, reply } => {
                let warnings = self
                    .collection
                    .remove_orphaned_secrets(&env, &names, &*self.store)
                    .map(|warnings| warnings.iter().map(ToString::to_string).collect())
                    .map_err(|e| e.to_string());
                let _ = reply.try_send(warnings);
                Ok(())
            }
        };
        if let Err(kind) = outcome {
            self.notices.push(Notice { command: id, kind });
        }
        // What core found while it carried the command out. Taken last, when moves and deletes
        // have settled the paths, so it holds the edits queued behind this command.
        let found = self.collection.take_changes();
        if !found.is_empty() {
            self.take_in(id, &found, waiting);
        }
        // A source any other command left in the setting (a reload, a discarded edit) came
        // from a file, whoever wrote it.
        if !typing {
            let now = self.collection.file().contract().source;
            if now != source {
                self.contracts.arrived(now);
            }
        }
        self.settle_copies();
        // Commands arrive with non-decreasing `seen`, so no later one can need older moves.
        self.ledger.prune(seen);
        self.unstored.retain(|_, (_, at)| *at > seen);
    }

    /// Open a team conflict copy as its request's edits, under the banner a changed or removed
    /// file gets, and whether it did. A copy that cannot be read or adopted stays where it
    /// is, unopened.
    fn adopt_copy(&mut self, item: ItemPath, copies: ConflictCopies, rel: String) -> bool {
        let Ok(bytes) = copies.read(&rel) else {
            return false;
        };
        let Ok(change) = self.collection.adopt_conflict_copy(&item, &bytes) else {
            return false;
        };
        self.absorb(&[change]);
        self.copies.insert(Target::Request(item), (copies, rel));
        true
    }

    /// Delete each adopted copy whose request is saved, reverted or gone and no longer marked
    /// changed on disk: the user has settled the conflict.
    fn settle_copies(&mut self) {
        let (collection, changed) = (&self.collection, &self.changed);
        self.copies.retain(|target, (copies, rel)| {
            let Target::Request(item) = target else {
                return true;
            };
            let dirty = collection.request(item).is_some_and(|r| r.is_dirty());
            if dirty || changed.contains(target) {
                return true;
            }
            // The store also drops the folders the copy leaves empty; a copy that cannot be
            // deleted opens again when team mode next starts.
            let _ = copies.remove(rel);
            false
        });
    }

    /// A run plan for `item` from the current drafts, with the cached variable context.
    fn plan(&mut self, item: &ItemPath) -> Result<Planned, PlanError> {
        let c = &self.collection;
        if c.folder(item).is_none() && c.request(item).is_none() {
            return Err(PlanError::NotFound(item.clone()));
        }
        let plan = c
            .plan(&item.to_path(c.root()))
            .map_err(|e| PlanError::Select(e.to_string()))?;
        let context = self
            .draft_context(Some(item))
            .map_err(|e| PlanError::Context(e.to_string()))?;
        Ok(Planned { plan, context })
    }

    /// The draft of the WebSocket request at `item` with its context. A run skips WebSocket
    /// items, so this reads the draft directly rather than through a plan.
    fn ws_prepare(&mut self, item: &ItemPath) -> Result<WsPrepared, String> {
        let file = (self.collection.request(item).cloned())
            .ok_or_else(|| format!("no request at {item}"))?;
        if file.kind() != apinata_core::RequestKind::Websocket {
            return Err(format!("{item} is not a WebSocket request"));
        }
        let context = self.draft_context(Some(item)).map_err(|e| e.to_string())?;
        Ok(WsPrepared { file, context })
    }

    /// The draft of the Socket.IO request at `item` with its context, read directly as for
    /// WebSocket; the kind check is exact so no other kind reaches a Socket.IO session.
    fn sio_prepare(&mut self, item: &ItemPath) -> Result<WsPrepared, String> {
        let file = (self.collection.request(item).cloned())
            .ok_or_else(|| format!("no request at {item}"))?;
        if file.kind() != apinata_core::RequestKind::SocketIo {
            return Err(format!("{item} is not a Socket.IO request"));
        }
        let context = self.draft_context(Some(item)).map_err(|e| e.to_string())?;
        Ok(WsPrepared { file, context })
    }

    /// The draft of the MCP request at `item` with its context, read directly as for WebSocket.
    fn mcp_prepare(&mut self, item: &ItemPath) -> Result<McpPrepared, String> {
        let file = (self.collection.request(item).cloned())
            .ok_or_else(|| format!("no request at {item}"))?;
        if file.kind() != apinata_core::RequestKind::Mcp {
            return Err(format!("{item} is not an MCP request"));
        }
        let context = self.draft_context(Some(item)).map_err(|e| e.to_string())?;
        Ok(McpPrepared { file, context })
    }

    /// The draft of the gRPC request at `item` with its context and the collection's protobuf
    /// settings, read directly as for MCP.
    fn grpc_prepare(&mut self, item: &ItemPath) -> Result<GrpcPrepared, String> {
        let file = (self.collection.request(item).cloned())
            .ok_or_else(|| format!("no request at {item}"))?;
        if file.kind() != apinata_core::RequestKind::Grpc {
            return Err(format!("{item} is not a gRPC request"));
        }
        let context = self.draft_context(Some(item)).map_err(|e| e.to_string())?;
        let protobuf = self.collection.file().protobuf();
        Ok(GrpcPrepared {
            file,
            context,
            protobuf,
        })
    }

    /// A run plan for `item` from the files on disk, with a context built for this plan
    /// alone: the actor's drafts and cached context stay as they are, planned under `options`.
    fn plan_saved(&mut self, item: &ItemPath, options: &PlanOptions) -> Result<Planned, PlanError> {
        let c = self.open_saved()?;
        if c.folder(item).is_none() && c.request(item).is_none() {
            return Err(PlanError::NotFound(item.clone()));
        }
        let plan = c
            .plan_with(&item.to_path(c.root()), options)
            .map_err(|e| PlanError::Select(e.to_string()))?;
        let context = self.saved_context(&c)?;
        Ok(Planned { plan, context })
    }

    /// Plan a set of items from a fresh open of the saved files; stale items plan to nothing.
    fn plan_saved_items(
        &mut self,
        items: &[ItemPath],
        options: &PlanOptions,
    ) -> Result<Planned, PlanError> {
        let c = self.open_saved()?;
        let plan = c.plan_selected_with(items, options);
        let context = self.saved_context(&c)?;
        Ok(Planned { plan, context })
    }

    /// Reopen the collection from disk so open drafts never reach a saved plan.
    fn open_saved(&self) -> Result<Collection, PlanError> {
        let options = OpenOptions::new().ignore(IgnorePolicy::BrunoApp);
        Collection::open_with(self.collection.root(), &options)
            .map_err(|e| PlanError::Select(e.to_string()))
    }

    /// The variable context for a freshly opened collection, from the actor's options.
    fn saved_context(&mut self, c: &Collection) -> Result<VarContext, PlanError> {
        let options = self.context.options(self.selected.as_deref(), &self.store);
        let context = VarContext::new(c, options).map_err(|e| PlanError::Context(e.to_string()))?;
        crate::applog::learn_secrets(&context.secret_values());
        Ok(context)
    }

    /// The variables request `item` sees, from its draft and the cached variable context.
    fn variables(&mut self, item: &ItemPath) -> Result<VariableSet, PlanError> {
        let c = &self.collection;
        if c.request(item).is_none() {
            return Err(PlanError::NotFound(item.clone()));
        }
        let context = self
            .draft_context(Some(item))
            .map_err(|e| PlanError::Context(e.to_string()))?;
        let req =
            (self.collection.request(item)).ok_or_else(|| PlanError::NotFound(item.clone()))?;
        Ok(context.variables(req))
    }

    /// The names request `item` would refuse as undefined, from its draft and the cached context.
    fn undefined_variables(&mut self, item: &ItemPath) -> Result<Vec<String>, PlanError> {
        if self.collection.request(item).is_none() {
            return Err(PlanError::NotFound(item.clone()));
        }
        let context = self
            .draft_context(Some(item))
            .map_err(|e| PlanError::Context(e.to_string()))?;
        let req =
            (self.collection.request(item)).ok_or_else(|| PlanError::NotFound(item.clone()))?;
        Ok(apinata_core::undefined_variables(
            &self.collection,
            req,
            &context,
        ))
    }

    /// Redirect every path in `command` past the moves its sender had not yet seen.
    fn remap(&self, command: Command, seen: u64) -> Command {
        let t = |target: Target| self.ledger.remap(&target, seen);
        let p = |path: ItemPath| self.remap_path(path, seen);
        let e = |name: String| match self.ledger.remap(&Target::Environment(name.clone()), seen) {
            Target::Environment(renamed) => renamed,
            _ => name,
        };
        match command {
            Command::Edit { target, edit } => Command::Edit {
                target: t(target),
                edit,
            },
            Command::Save(target) => Command::Save(t(target)),
            Command::Revert(target) => Command::Revert(t(target)),
            Command::Overwrite(target) => Command::Overwrite(t(target)),
            Command::DiscardStale(target) => Command::DiscardStale(t(target)),
            Command::Tree(op) => Command::Tree(match op {
                TreeOp::CreateRequest { parent, name } => TreeOp::CreateRequest {
                    parent: p(parent),
                    name,
                },
                TreeOp::CreateFolder { parent, name } => TreeOp::CreateFolder {
                    parent: p(parent),
                    name,
                },
                TreeOp::Clone { item, name } => TreeOp::Clone {
                    item: p(item),
                    name,
                },
                TreeOp::Rename {
                    item,
                    name,
                    rename_file,
                } => TreeOp::Rename {
                    item: p(item),
                    name,
                    rename_file,
                },
                TreeOp::RenameCollection { name } => TreeOp::RenameCollection { name },
                TreeOp::Delete { item } => TreeOp::Delete { item: p(item) },
                TreeOp::DeleteEmptyFolder { item } => TreeOp::DeleteEmptyFolder { item: p(item) },
                TreeOp::DeleteForGood { item, folder } => TreeOp::DeleteForGood {
                    item: p(item),
                    folder,
                },
                TreeOp::RemoveCopied { item, receipt } => TreeOp::RemoveCopied {
                    item: p(item),
                    receipt,
                },
                TreeOp::Trash { item } => TreeOp::Trash { item: p(item) },
                other @ (TreeOp::Restore { .. }
                | TreeOp::ForgetTrash { .. }
                | TreeOp::ForgetRecords { .. }) => other,
                TreeOp::Paste { target, source } => TreeOp::Paste {
                    target: p(target),
                    source,
                },
                TreeOp::Move { item, to } => TreeOp::Move {
                    item: p(item),
                    to: match to {
                        DropTarget::Inside(x) => DropTarget::Inside(p(x)),
                        DropTarget::End(x) => DropTarget::End(p(x)),
                        DropTarget::Before(x) => DropTarget::Before(p(x)),
                        DropTarget::After(x) => DropTarget::After(p(x)),
                        other => other,
                    },
                },
                TreeOp::Place { item, to, before } => TreeOp::Place {
                    item: p(item),
                    to: p(to),
                    before,
                },
                TreeOp::SortByName { folder } => TreeOp::SortByName { folder: p(folder) },
                TreeOp::CreateDraft { parent, kind } => TreeOp::CreateDraft {
                    parent: p(parent),
                    kind,
                },
                TreeOp::CreateDraftFromPresets { parent } => {
                    TreeOp::CreateDraftFromPresets { parent: p(parent) }
                }
                TreeOp::CreateDraftCopy { item } => TreeOp::CreateDraftCopy { item: p(item) },
                TreeOp::CreateDraftFrom {
                    parent,
                    snapshot,
                    unsaved,
                } => TreeOp::CreateDraftFrom {
                    parent: p(parent),
                    snapshot,
                    unsaved,
                },
                TreeOp::SaveDraft {
                    draft,
                    parent,
                    name,
                } => TreeOp::SaveDraft {
                    draft: p(draft),
                    parent: p(parent),
                    name,
                },
                TreeOp::SaveSnapshot {
                    parent,
                    name,
                    snapshot,
                } => TreeOp::SaveSnapshot {
                    parent: p(parent),
                    name,
                    snapshot,
                },
                TreeOp::DiscardDraft { draft } => TreeOp::DiscardDraft { draft: p(draft) },
                TreeOp::AddExample {
                    item,
                    name,
                    description,
                    response,
                } => TreeOp::AddExample {
                    item: p(item),
                    name,
                    description,
                    response,
                },
                TreeOp::RenameExample { item, index, name } => TreeOp::RenameExample {
                    item: p(item),
                    index,
                    name,
                },
                TreeOp::DeleteExample { item, index } => TreeOp::DeleteExample {
                    item: p(item),
                    index,
                },
            }),
            Command::FileTexts { target, reply } => Command::FileTexts {
                target: t(target),
                reply,
            },
            Command::Plan { item, reply } => Command::Plan {
                item: p(item),
                reply,
            },
            Command::WsPrepare { item, reply } => Command::WsPrepare {
                item: p(item),
                reply,
            },
            Command::SioPrepare { item, reply } => Command::SioPrepare {
                item: p(item),
                reply,
            },
            Command::McpPrepare { item, reply } => Command::McpPrepare {
                item: p(item),
                reply,
            },
            Command::GrpcPrepare { item, reply } => Command::GrpcPrepare {
                item: p(item),
                reply,
            },
            Command::ReadRaw { item, reply } => Command::ReadRaw {
                item: p(item),
                reply,
            },
            Command::ConvertPreview { item, kind, reply } => Command::ConvertPreview {
                item: p(item),
                kind,
                reply,
            },
            Command::ConvertKind {
                item,
                kind,
                expected,
                reply,
            } => Command::ConvertKind {
                item: p(item),
                kind,
                expected,
                reply,
            },
            Command::UndoConvert {
                item,
                conversion,
                reply,
            } => Command::UndoConvert {
                item: p(item),
                conversion,
                reply,
            },
            Command::PlanSaved {
                item,
                options,
                reply,
            } => Command::PlanSaved {
                item: p(item),
                options,
                reply,
            },
            Command::PlanSavedItems {
                items,
                options,
                reply,
            } => Command::PlanSavedItems {
                items: items.into_iter().map(p).collect(),
                options,
                reply,
            },
            Command::Variables { item, reply } => Command::Variables {
                item: p(item),
                reply,
            },
            Command::UndefinedVariables { item, reply } => Command::UndefinedVariables {
                item: p(item),
                reply,
            },
            Command::ApplyImport { item, request } => Command::ApplyImport {
                item: p(item),
                request,
            },
            Command::Env(op) => Command::Env(match op {
                EnvOp::Rename { from, to } => EnvOp::Rename { from: e(from), to },
                EnvOp::Duplicate { from } => EnvOp::Duplicate { from: e(from) },
                EnvOp::Delete { name } => EnvOp::Delete { name: e(name) },
                EnvOp::SetSecret { env, var, secret } => EnvOp::SetSecret {
                    env: e(env),
                    var,
                    secret,
                },
                EnvOp::SetSecretValue { env, var, value } => EnvOp::SetSecretValue {
                    env: e(env),
                    var,
                    value,
                },
                create @ EnvOp::Create { .. } => create,
            }),
            Command::RevealSecret { env, var, reply } => Command::RevealSecret {
                env: e(env),
                var,
                reply,
            },
            Command::StoredSecret { env, var, reply } => Command::StoredSecret {
                env: e(env),
                var,
                reply,
            },
            Command::OrphanedSecrets {
                env,
                reply,
                fileless,
            } => Command::OrphanedSecrets {
                env: e(env),
                reply,
                fileless,
            },
            Command::RemoveOrphanedSecrets { env, names, reply } => {
                Command::RemoveOrphanedSecrets {
                    env: e(env),
                    names,
                    reply,
                }
            }
            Command::SelectEnvironment(name) => Command::SelectEnvironment(name.map(e)),
            other => other,
        }
    }

    /// A bare path remapped as a request target, which both folder moves (by prefix) and
    /// request moves (exactly) rewrite, so it serves for folders too.
    fn remap_path(&self, path: ItemPath, seen: u64) -> ItemPath {
        match self.ledger.remap(&Target::Request(path.clone()), seen) {
            Target::Request(p) => p,
            _ => path,
        }
    }

    /// Apply a tree operation; the notice it reports on success, if any.
    fn tree(&mut self, id: u64, op: TreeOp) -> Result<Option<NoticeKind>, NoticeKind> {
        self.cache.touch_all();
        self.record_seqs(id, &op);
        let c = &mut self.collection;
        let created = |r: Result<ItemPath, TreeError>| match r {
            Ok(path) => Ok(Some(NoticeKind::Created(path))),
            Err(e) => Err(NoticeKind::Failed {
                target: None,
                message: e.to_string(),
                row: None,
            }),
        };
        match op {
            TreeOp::CreateRequest { parent, name } => created(c.create_request(&parent, &name)),
            TreeOp::CreateFolder { parent, name } => created(c.create_folder(&parent, &name)),
            TreeOp::Clone { item, name } if c.folder(&item).is_some() => {
                created(c.clone_folder(&item, &name))
            }
            TreeOp::Clone { item, name } if c.opaque_item(&item).is_some() => {
                created(c.clone_opaque(&item, &name))
            }
            TreeOp::Clone { item, name } => created(c.clone_request(&item, &name)),
            TreeOp::Rename {
                item,
                name,
                rename_file,
            } => {
                let from = self.item_target(&item);
                // A file that failed to load has no name inside it, so only the file moves.
                let to = if self.collection.is_broken_item(&item) {
                    self.collection.rename_broken_item(&item, &name)
                } else {
                    let to = self.collection.rename(&item, &name, rename_file);
                    // These four always come before the first write, an edited file (`Conflict`)
                    // among them. Any other may come after it, also `ChangedOnDisk`, which means
                    // the item was swapped or has its name in another case.
                    if !matches!(
                        to,
                        Ok(_)
                            | Err(TreeError::NotFound { .. }
                                | TreeError::InvalidName { .. }
                                | TreeError::InvalidMove { .. }
                                | TreeError::Conflict { .. })
                    ) {
                        self.halfway(id, &item);
                    }
                    to
                };
                self.moved_to(from, to)
            }
            TreeOp::RenameCollection { name } => c
                .rename_collection(&name)
                .map(|()| None)
                .map_err(|e| failed(&Target::Collection, e)),
            TreeOp::Paste { target, source } => {
                let pasted = created(c.paste(&target, &source))?;
                // The editors show no comments, so a secret in one would travel unseen.
                if source.carried_comments() {
                    self.notices.push(Notice {
                        command: id,
                        kind: NoticeKind::Warnings(vec![COMMENTS_COPIED.to_owned()]),
                    });
                }
                Ok(pasted)
            }
            TreeOp::Move { item, to } => {
                let from = self.item_target(&item);
                let to = self.collection.move_item(&item, to);
                if let Err(TreeError::OrderNotSaved { .. }) = &to {
                    self.halfway(id, &item);
                }
                let stayed = matches!(&to, Ok(path) if *path == item);
                let answer = self.moved_or_renumber_failed(id, from, to)?;
                // The record was read before the move, so an equal one means no number changed.
                let folder = item.parent().unwrap_or_else(ItemPath::root);
                if stayed
                    && self.seq_records.get(&id) == Some(&self.collection.seq_record(&[folder]))
                {
                    return Ok(Some(NoticeKind::Unmoved(item)));
                }
                Ok(answer)
            }
            TreeOp::Place { item, to, before } => {
                let from = self.item_target(&item);
                let Some(record) = self.seq_records.get(&before).cloned() else {
                    return Err(NoticeKind::Failed {
                        target: Some(from),
                        message: "it can no longer be put back".to_owned(),
                        row: None,
                    });
                };
                let to = self.collection.place(&item, &to, &record);
                self.moved_or_renumber_failed(id, from, to)
            }
            TreeOp::SortByName { folder } => match c.sort_by_name(&folder) {
                Ok(_) => Ok(None),
                Err(e) => Err(failed(&Target::Folder(folder), e)),
            },
            TreeOp::Delete { item } => {
                let target = self.item_target(&item);
                let result = self.delete(&item);
                self.deleted_or_renumber_failed(id, &target, result)?;
                self.forget(
                    |t| matches!(t, Target::Request(p) | Target::Folder(p) if is_within(p, &item)),
                );
                Ok(Some(NoticeKind::Deleted(item)))
            }
            TreeOp::DeleteEmptyFolder { item } => {
                let result = self.collection.delete_empty_folder(&item);
                self.finish_delete(id, Target::Folder(item.clone()), item, result)
            }
            TreeOp::DeleteForGood { item, folder } => {
                let target = self.item_target(&item);
                let result = self.collection.delete_for_good(&item, folder);
                self.finish_delete(id, target, item, result)
            }
            TreeOp::RemoveCopied { item, receipt } => self.remove_copied(id, item, &receipt),
            TreeOp::Trash { item } => self.trash_item(id, &item),
            TreeOp::Restore { ticket } => self.restore(id, ticket),
            TreeOp::ForgetTrash { ticket } => {
                self.trashed.remove(&ticket);
                self.pruned.remove(&ticket);
                Ok(None)
            }
            TreeOp::ForgetRecords { commands } => {
                for id in commands {
                    self.seq_records.remove(&id);
                }
                Ok(None)
            }
            TreeOp::CreateDraft { parent, kind } => created(c.create_draft_of_kind(&parent, kind)),
            TreeOp::CreateDraftFromPresets { parent } => {
                created(c.create_draft_from_presets(&parent))
            }
            TreeOp::CreateDraftCopy { item } => created(c.create_draft_copy(&item)),
            TreeOp::CreateDraftFrom {
                parent,
                snapshot,
                unsaved,
            } => {
                let refused = (self.refuse_draft_from.as_ref())
                    .is_some_and(|f| f.load(std::sync::atomic::Ordering::SeqCst));
                let made = if refused {
                    Err(TreeError::NotFound { item: parent })
                } else {
                    c.create_draft_from(&parent, &snapshot)
                };
                // A restored draft stays dirty until saved, so it is kept and prompted for.
                if unsaved && let Ok(draft) = &made {
                    c.mark_draft_unsaved(draft);
                }
                created(made)
            }
            TreeOp::SaveSnapshot {
                parent,
                name,
                snapshot,
            } => created(c.save_snapshot(&parent, &name, &snapshot)),
            TreeOp::SaveDraft {
                draft,
                parent,
                name,
            } => {
                let from = Target::Request(draft.clone());
                let written = self.write_held(&from)?;
                let to = self.collection.save_draft(&draft, &parent, &name);
                self.finish_held(id, &from, &name, written, to.is_ok());
                let saved = to.as_ref().ok().map(|path| Target::Request(path.clone()));
                let moved = self.moved_to(from, to);
                if let Some(saved) = saved {
                    self.keep_held_env(id, &saved, &name);
                }
                moved
            }
            TreeOp::DiscardDraft { draft } => {
                c.remove_draft(&draft);
                self.forget(|t| *t == Target::Request(draft.clone()));
                Ok(None)
            }
            TreeOp::AddExample {
                item,
                name,
                description,
                response,
            } => match c.add_example(&item, &name, &description, &response) {
                Ok(_) => Ok(Some(NoticeKind::ExampleAdded { item, name })),
                Err(e) => Err(failed(&Target::Request(item), e)),
            },
            TreeOp::RenameExample { item, index, name } => c
                .rename_example(&item, index, &name)
                .map(|()| None)
                .map_err(|e| failed(&Target::Request(item), e)),
            TreeOp::DeleteExample { item, index } => match c.delete_example(&item, index) {
                Ok(()) => Ok(Some(NoticeKind::ExampleDeleted { item, index })),
                Err(e) => Err(failed(&Target::Request(item), e)),
            },
        }
    }

    // Keeps the names and seqs a move, rename or put-back is about to change, so a later
    // `Place` can restore them exactly; each stays until `ForgetRecords` names it.
    fn record_seqs(&mut self, id: u64, op: &TreeOp) {
        let parent = |p: &ItemPath| p.parent().unwrap_or_else(ItemPath::root);
        let dirs = match op {
            TreeOp::Move { item, to } => {
                let target = match to {
                    DropTarget::Inside(t) | DropTarget::End(t) => t.clone(),
                    DropTarget::Before(t) | DropTarget::After(t) => parent(t),
                    _ => return,
                };
                vec![parent(item), target]
            }
            TreeOp::Rename { item, .. } => vec![parent(item)],
            TreeOp::Place { item, to, .. } => vec![parent(item), parent(to)],
            _ => return,
        };
        let record = self.collection.seq_record(&dirs);
        self.seq_records.insert(id, record);
    }

    /// Say, ahead of the failure itself, that command `id` may have written some files of `item`.
    fn halfway(&mut self, id: u64, item: &ItemPath) {
        self.notices.push(Notice {
            command: id,
            kind: NoticeKind::Halfway(item.clone()),
        });
    }

    /// The target kind of a tree item, decided before the operation changes it.
    fn item_target(&self, item: &ItemPath) -> Target {
        match self.collection.folder(item) {
            Some(_) => Target::Folder(item.clone()),
            None => Target::Request(item.clone()),
        }
    }

    /// Record a move whose result may say the item moved but a sibling could not be renumbered.
    /// The move still counts and its tabs follow; the renumber failure is one warning notice,
    /// queued before the move so a batch can fold it into its summary.
    fn moved_or_renumber_failed(
        &mut self,
        id: u64,
        from: Target,
        result: Result<ItemPath, TreeError>,
    ) -> Result<Option<NoticeKind>, NoticeKind> {
        let root = self.collection.root().to_path_buf();
        let relative = |e: &dyn std::fmt::Display| relative_to_root(&e.to_string(), &root);
        match result {
            Err(TreeError::Renumber { moved, source }) => {
                let warning = NoticeKind::Warnings(vec![format!(
                    "Moved, but could not renumber the siblings: {}",
                    relative(&source)
                )]);
                self.notices.push(Notice {
                    command: id,
                    kind: warning,
                });
                self.moved_to(from, Ok(moved))
            }
            Err(e) => Err(failed(&from, relative(&e))),
            ok => self.moved_to(from, ok),
        }
    }

    /// Settle a delete whose result may say the item is gone but a sibling could not be
    /// renumbered. The delete still counts; the renumber failure is one warning notice.
    fn deleted_or_renumber_failed(
        &mut self,
        id: u64,
        target: &Target,
        result: Result<(), DeleteFailure>,
    ) -> Result<(), NoticeKind> {
        match result {
            Ok(()) => Ok(()),
            Err(DeleteFailure::Tree(TreeError::DeletedRenumber { source })) => {
                let text = relative_to_root(&source.to_string(), self.collection.root());
                self.notices.push(Notice {
                    command: id,
                    kind: NoticeKind::Warnings(vec![format!(
                        "Deleted, but could not renumber the siblings: {text}"
                    )]),
                });
                Ok(())
            }
            Err(DeleteFailure::Tree(e)) => Err(failed(target, e)),
            Err(DeleteFailure::Text(e)) => Err(failed(target, e)),
        }
    }

    /// Answer a delete core carried out, dropping what the actor kept about the item. A renumber
    /// failure stays typed, since the item is gone then; other errors name paths in the collection.
    fn finish_delete(
        &mut self,
        id: u64,
        target: Target,
        item: ItemPath,
        result: Result<(), TreeError>,
    ) -> Result<Option<NoticeKind>, NoticeKind> {
        let root = self.collection.root().to_path_buf();
        let result = result.map_err(|e| match e {
            TreeError::DeletedRenumber { .. } => DeleteFailure::Tree(e),
            e => DeleteFailure::Text(relative_to_root(&e.to_string(), &root)),
        });
        self.deleted_or_renumber_failed(id, &target, result)?;
        self.forget(|t| matches!(t, Target::Request(p) | Target::Folder(p) if is_within(p, &item)));
        Ok(Some(NoticeKind::Deleted(item)))
    }

    /// Remove the original of a cut as far as `receipt` holds it. One that neither the collection
    /// nor the disk has any more counts as removed.
    fn remove_copied(
        &mut self,
        id: u64,
        item: ItemPath,
        receipt: &CopyReceipt,
    ) -> Result<Option<NoticeKind>, NoticeKind> {
        let target = self.item_target(&item);
        let root = self.collection.root().to_path_buf();
        let gone = || {
            std::fs::symlink_metadata(item.to_path(&root))
                .is_err_and(|e| e.kind() == std::io::ErrorKind::NotFound)
        };
        let result = match self.collection.remove_copied(&item, receipt) {
            Err(TreeError::PartlyDeleted { source, .. }) => {
                let why = relative_to_root(&source.to_string(), &root);
                return Err(NoticeKind::PartlyDeleted { item, why });
            }
            Err(TreeError::NotFound { .. }) if gone() => Ok(()),
            result => result,
        };
        self.finish_delete(id, target, item, result)
    }

    /// Record a rename or move, carrying the changed-on-disk flags and held edits of the item
    /// and everything under it to the new key.
    fn moved_to(
        &mut self,
        from: Target,
        result: Result<ItemPath, TreeError>,
    ) -> Result<Option<NoticeKind>, NoticeKind> {
        let path = result.map_err(|e| failed(&from, e))?;
        let to = match &from {
            Target::Folder(_) => Target::Folder(path),
            _ => Target::Request(path),
        };
        let (Target::Request(old) | Target::Folder(old)) = &from else {
            unreachable!("tree items are requests or folders")
        };
        let (Target::Request(new) | Target::Folder(new)) = &to else {
            unreachable!("tree items are requests or folders")
        };
        // A rename that kept the file name, or a drop where the item already was, moved nothing.
        if old == new {
            return Ok(None);
        }
        let notice = NoticeKind::Moved {
            from: old.clone(),
            to: new.clone(),
        };
        self.record_move(from, to);
        Ok(Some(notice))
    }

    /// Carry the changed-on-disk flags and held edits under `from` to `to`, and record the
    /// move for commands sent before the next snapshot shows it.
    fn record_move(&mut self, from: Target, to: Target) {
        let rekey = |t: Target| moved(&t, &from, &to).unwrap_or(t);
        self.rekey_held(rekey);
        self.changed = mem::take(&mut self.changed)
            .into_iter()
            .map(rekey)
            .collect();
        // An adopted copy moves with its request on disk too, so settling or a restart finds it
        // there; one that cannot move keeps its old path and is still deleted once settled.
        self.copies = mem::take(&mut self.copies)
            .into_iter()
            .map(|(target, (copies, rel))| {
                let target = rekey(target);
                let new = match &target {
                    Target::Request(p) if p.as_str() != rel => p.as_str().to_owned(),
                    _ => return (target, (copies, rel)),
                };
                let rel = match copies.rename(&rel, &new) {
                    Ok(()) => new,
                    Err(_) => rel,
                };
                (target, (copies, rel))
            })
            .collect();
        self.ledger.record_move(from, to, self.seq + 1);
    }

    // Moves the held secrets and the edits held back to the targets `rekey` names. Two rows can
    // become one: then its own secret wins a name both hold.
    fn rekey_held(&mut self, rekey: impl Fn(Target) -> Target) {
        let named = |(t, name): (Target, String)| (rekey(t), name);
        self.held_dotenv = own_last(mem::take(&mut self.held_dotenv), named).collect();
        self.left_out = mem::take(&mut self.left_out)
            .into_iter()
            .map(|(t, name)| (rekey(t), name))
            .collect();
        self.held_env = own_last(mem::take(&mut self.held_env), named).collect();
        if !self.stale.is_empty() {
            let stale = Arc::make_mut(&mut self.stale);
            // One row keeps the edits of both, and its own win a field that both changed.
            for (target, edits) in own_last(mem::take(stale), &rekey) {
                stale.entry(target).or_default().extend(edits);
            }
        }
    }

    /// Drop the changed-on-disk flags and held edits of deleted targets, so an item created
    /// later under the same key starts clean.
    fn forget(&mut self, gone: impl Fn(&Target) -> bool) {
        self.release(&gone);
        self.changed.retain(|t| !gone(t));
        if self.stale.keys().any(&gone) {
            Arc::make_mut(&mut self.stale).retain(|t, _| !gone(t));
        }
    }

    /// Apply an environment operation with the actor's store; the notices it reports on
    /// success. Store failures after the file change are one `Warnings` notice.
    fn env(&mut self, op: EnvOp) -> Result<Vec<NoticeKind>, NoticeKind> {
        self.cache.touch_all();
        let store = &*self.store;
        let c = &mut self.collection;
        let fail = |target: Option<Target>| {
            move |e: apinata_core::EnvError| NoticeKind::Failed {
                target,
                message: e.to_string(),
                row: None,
            }
        };
        let mut done = Vec::new();
        let warnings = match op {
            EnvOp::Create { name } => {
                let (used, warnings) = c.create_environment(&name, store).map_err(fail(None))?;
                done.push(NoticeKind::EnvironmentCreated(used));
                warnings
            }
            EnvOp::Duplicate { from } => {
                let target = Target::Environment(from.clone());
                let (used, warnings) = c
                    .duplicate_environment(&from, store)
                    .map_err(fail(Some(target)))?;
                done.push(NoticeKind::EnvironmentCreated(used));
                warnings
            }
            EnvOp::Rename { from, to } => {
                let target = Target::Environment(from.clone());
                let warnings = c
                    .rename_environment(&from, &to, store)
                    .map_err(fail(Some(target.clone())))?;
                self.context.rename_environment(&from, &to);
                if self.selected.as_deref() == Some(from.as_str()) {
                    self.selected = Some(to.clone());
                }
                for held in self.held_env.values_mut() {
                    if held.environment == from {
                        held.environment = to.clone();
                    }
                }
                self.record_move(target, Target::Environment(to));
                warnings
            }
            EnvOp::Delete { name } => {
                let target = Target::Environment(name.clone());
                let kept = (c.environment(&name))
                    .filter(|e| e.disk_state() == DiskState::Removed)
                    .map(|e| e.path().to_path_buf());
                let warnings = match kept {
                    // Only its edits are left. Core's delete would take the stored secrets too.
                    Some(path) => {
                        c.revert(&path).map_err(|e| failed(&target, e))?;
                        Vec::new()
                    }
                    None => c
                        .delete_environment(&name, store)
                        .map_err(fail(Some(target.clone())))?,
                };
                self.context.forget_environment(&name);
                if self.selected.as_deref() == Some(name.as_str()) {
                    self.context.select_environment(None);
                    self.selected = None;
                }
                self.forget(|t| t == &target);
                warnings
            }
            EnvOp::SetSecret { env, var, secret } => {
                let target = Target::Environment(env.clone());
                c.set_variable_secret(&env, &var, secret, store)
                    .map_err(fail(Some(target)))?
            }
            // `apply` stores values itself, since they change no file and so rebuild no view.
            EnvOp::SetSecretValue { .. } => unreachable!("applied without `env`"),
        };
        if !warnings.is_empty() {
            done.push(NoticeKind::Warnings(display(&warnings)));
        }
        Ok(done)
    }

    /// Store a secret variable's value. It changes no file, so no view is rebuilt and nothing
    /// turns dirty. Refused where the environment's name changed on disk, which the notice says.
    fn set_secret_value(&mut self, env: &str, var: &str, value: &str) -> Result<(), NoticeKind> {
        let target = Target::Environment(env.to_owned());
        if self.collection.environment(env).is_none() {
            return Err(NoticeKind::NotFound(target));
        }
        let key = self.secret_key(env, var).map_err(|e| failed(&target, e))?;
        (self.collection.check_environment_in_place(env)).map_err(|e| {
            let mut text = format!("The value of {var} was not stored: {e}");
            // Unsaved edits keep the old name listed, with the text still in its field.
            if matches!(e, EnvError::ChangedOnDisk { .. })
                && self.collection.environment(env).is_some()
            {
                text +=
                    ". Clear the field, or enter the value in the environment under its new name";
            }
            let told = (text.clone(), self.seq + 1);
            self.unstored.insert(env.to_owned(), told);
            failed(&target, text)
        })?;
        self.store.set(&key, value).map_err(|e| failed(&target, e))
    }

    /// Why a value typed for the environment of `command` was not stored, when that was refused
    /// after `command` was sent.
    fn unstored_before(&self, command: &Command, seen: u64) -> Option<String> {
        let (Command::Save(Target::Environment(env))
        | Command::Overwrite(Target::Environment(env))
        | Command::RevealSecret { env, .. }) = command
        else {
            return None;
        };
        let (text, at) = self.unstored.get(env)?;
        (seen < *at).then(|| text.clone())
    }

    /// The store key of a secret variable in the current drafts; a missing environment or
    /// variable, or a plain one, has none.
    fn secret_key(&self, env: &str, var: &str) -> Result<SecretKey, String> {
        let environment = self
            .collection
            .environment(env)
            .ok_or_else(|| self.collection.environment_not_found(env).to_string())?;
        match environment.variables().iter().find(|v| v.name == var) {
            Some(v) if v.secret => Ok(self.collection.secret_key(env, var)),
            Some(_) => Err(format!("{var} in {env} is not a secret")),
            None => Err(format!("no variable named {var} in {env}")),
        }
    }

    /// Delete an item; one whose file is already gone, kept only for its drafts, is dropped by
    /// reverting those drafts, since core cannot delete what the disk no longer holds.
    fn delete(&mut self, item: &ItemPath) -> Result<(), DeleteFailure> {
        let c = &self.collection;
        let kept: Vec<PathBuf> = match (c.request(item), c.folder(item)) {
            (Some(r), _) if r.disk_state() == DiskState::Removed => vec![r.path().to_path_buf()],
            (_, Some(f)) if f.disk_state() == DiskState::Removed => documents(f),
            _ => return self.collection.delete(item).map_err(DeleteFailure::Tree),
        };
        for path in kept {
            self.collection
                .revert(&path)
                .map_err(|e| DeleteFailure::Text(e.to_string()))?;
        }
        Ok(())
    }

    /// Delete an item into the trash and remember how to bring it back under command `id`. An
    /// item whose file is already gone has nothing to trash, so it is dropped as `delete` does.
    fn trash_item(&mut self, id: u64, item: &ItemPath) -> Result<Option<NoticeKind>, NoticeKind> {
        let target = self.item_target(item);
        let c = &self.collection;
        let gone = c
            .request(item)
            .is_some_and(|r| r.disk_state() == DiskState::Removed)
            || c.folder(item)
                .is_some_and(|f| f.disk_state() == DiskState::Removed);
        if gone {
            let result = self.delete(item);
            self.deleted_or_renumber_failed(id, &target, result)?;
            self.forget(
                |t| matches!(t, Target::Request(p) | Target::Folder(p) if is_within(p, item)),
            );
            return Ok(Some(NoticeKind::Deleted(item.clone())));
        }
        // Read before the trash is asked: a refusal reloads the collection.
        let folder = matches!(target, Target::Folder(_));
        let trashed = self
            .collection
            .trash(item, &*self.trash)
            .map_err(|e| match e {
                TreeError::TrashCannotHold { why } => NoticeKind::CannotTrash {
                    item: item.clone(),
                    folder,
                    why,
                },
                e => failed(&target, e),
            })?;
        if let Some(why) = trashed.renumber_failure() {
            let text = relative_to_root(why, self.collection.root());
            self.notices.push(Notice {
                command: id,
                kind: NoticeKind::Warnings(vec![format!(
                    "Deleted, but could not renumber the siblings: {text}"
                )]),
            });
        }
        self.forget(|t| matches!(t, Target::Request(p) | Target::Folder(p) if is_within(p, item)));
        self.trashed.insert(id, trashed);
        Ok(Some(NoticeKind::Trashed {
            item: item.clone(),
            ticket: id,
        }))
    }

    /// Undo a trash. An unknown ticket is a no-op, since the user can only have lost it by
    /// letting the toast go; a restore never overwrites, so a taken name fails with its reason.
    /// The ticket is kept only when that or a missing folder is why, as clearing it lets it work.
    fn restore(&mut self, id: u64, ticket: u64) -> Result<Option<NoticeKind>, NoticeKind> {
        if let Some(pruned) = self.pruned.remove(&ticket) {
            let result = self.restore_pruned(id, ticket, &pruned);
            if matches!(result, Err(NoticeKind::NotRestored { .. })) {
                self.pruned.insert(ticket, pruned);
            }
            return result;
        }
        let Some(trashed) = self.trashed.remove(&ticket) else {
            return Ok(None);
        };
        let item = trashed.item().clone();
        let target = self.item_target(&item);
        let e = match self.collection.restore_trashed(&trashed, &*self.trash) {
            Ok(restored) => {
                let warning = restored
                    .renumber_failure()
                    .map(|why| format!("Restored, but could not renumber the siblings: {why}"));
                self.warn(id, warning.into_iter().collect());
                return Ok(Some(NoticeKind::Restored(item)));
            }
            Err(e) => e,
        };
        let refusal = self.restore_failed(&target, &item, ticket, e);
        if matches!(refusal, NoticeKind::NotRestored { .. }) {
            self.trashed.insert(ticket, trashed);
        }
        Err(refusal)
    }

    // Pushes `warnings`, if any, for command `id`, ahead of its answer.
    fn warn(&mut self, id: u64, warnings: Vec<String>) {
        if warnings.is_empty() {
            return;
        }
        let root = self.collection.root();
        let warnings = warnings.iter().map(|w| relative_to_root(w, root));
        let kind = NoticeKind::Warnings(warnings.collect());
        self.notices.push(Notice { command: id, kind });
    }

    /// The notice for a failed restore: `NotRestored` when it can work once the way is clear.
    fn restore_failed(
        &self,
        target: &Target,
        item: &ItemPath,
        ticket: u64,
        error: TreeError,
    ) -> NoticeKind {
        if !matches!(
            error,
            TreeError::ChangedOnDisk { .. } | TreeError::RestoreClash { .. }
        ) {
            return failed(target, error);
        }
        let root = self.collection.root();
        // Nothing is found when the way was cleared a moment ago.
        let why = match restore_blocker(root, item) {
            Some(blocker) => not_restored_why(root, item, &blocker),
            None => error.to_string(),
        };
        NoticeKind::NotRestored {
            item: item.clone(),
            ticket,
            why,
        }
    }

    /// Undo a spec update's removal of one request, which also records it as generated again.
    fn restore_pruned(
        &mut self,
        id: u64,
        ticket: u64,
        pruned: &PrunedRequest,
    ) -> Result<Option<NoticeKind>, NoticeKind> {
        let item = pruned.item();
        let target = self.item_target(item);
        let warnings = pruned
            .restore(&mut self.collection, &*self.trash)
            .map_err(|e| self.restore_failed(&target, item, ticket, e))?;
        self.cache.touch(&Target::Collection);
        self.warn(id, warnings);
        Ok(Some(NoticeKind::Restored(pruned.item().clone())))
    }

    /// Apply an import to a clone of the request's draft, kept only when every field took, since
    /// `apply_to` has already written the method and URL when a header stops it.
    fn apply_import(
        &mut self,
        item: &ItemPath,
        request: &ImportedRequest,
    ) -> Result<(), NoticeKind> {
        let target = Target::Request(item.clone());
        let draft = self
            .collection
            .request_mut(item)
            .ok_or_else(|| NoticeKind::NotFound(target.clone()))?;
        let mut file = draft.clone();
        request
            .apply_to(&mut file)
            .map_err(|e| failed(&target, e))?;
        *draft = file;
        self.cache.touch(&target);
        Ok(())
    }

    /// Write an imported environment and store its secrets; the name used and the report, or
    /// the error's alert text, which names a failing path once as other import failures do.
    fn import_environment(
        &mut self,
        env: &ImportedEnvironment,
    ) -> Result<(String, ImportReport), String> {
        self.cache.touch_all();
        add_environment(&mut self.collection, env, &*self.store)
            .map_err(|e| crate::import_report::open_failure(self.collection.root(), &e.to_string()))
    }

    /// What a spec update would do; the error text when the collection cannot be updated.
    fn plan_spec_update(
        &self,
        bundle: &ImportBundle,
        prune: bool,
        folder: Option<ItemPath>,
    ) -> Result<UpdateSummary, String> {
        if !has_baseline(&self.collection, folder.as_ref()) {
            return Err(NO_BASELINE.to_owned());
        }
        let options = update_options(prune, folder, Vec::new(), &self.store);
        let summary = plan_update(&self.collection, bundle, &options).map_err(|e| e.to_string())?;
        self.need_trash(&summary)?;
        Ok(summary)
    }

    /// Removal goes to the trash; when it is unavailable the update is refused before any
    /// file is written, so nothing is half-removed.
    fn need_trash(&self, summary: &UpdateSummary) -> Result<(), String> {
        if summary.pruned.is_empty() || self.trash.available() {
            return Ok(());
        }
        Err(TRASH_UNAVAILABLE.to_owned())
    }

    // Whether edits held back from a changed file wait for a request or folder the app can still
    // show. Nobody could discard any other, so it would block updates for good.
    fn holds_shown_edits(&self) -> bool {
        let c = &self.collection;
        self.stale.keys().any(|target| match target {
            // An update leaves a never saved request alone, edits held for it included.
            Target::Request(path) if path.is_draft() => false,
            Target::Request(path) => c.request(path).is_some_and(|r| unopenable(r).is_none()),
            Target::Folder(path) => c.folder(path).is_some(),
            Target::Collection | Target::Environment(_) => false,
        })
    }

    /// Update from a spec. The actor holds the unsaved edits,
    /// so the refusal is decided here and no caller flag is needed; pruned files go to `trash`
    /// and each is answered as a `Trashed` notice for command `id`, which an undo restores.
    fn apply_spec_update(
        &mut self,
        id: u64,
        bundle: &ImportBundle,
        prune: bool,
        folder: Option<ItemPath>,
        take: Vec<ItemPath>,
    ) -> Result<UpdateSummary, String> {
        if !has_baseline(&self.collection, folder.as_ref()) {
            return Err(NO_BASELINE.to_owned());
        }
        if self.collection.file().is_dirty()
            || folder_unsaved(self.collection.tree())
            || self.holds_shown_edits()
        {
            return Err(UNSAVED_UPDATE.to_owned());
        }
        let options = update_options(prune, folder, take, &self.store);
        if prune {
            let planned =
                plan_update(&self.collection, bundle, &options).map_err(|e| e.to_string())?;
            self.need_trash(&planned)?;
            // An update never writes an auth secret, so only a removal loses a typed secret.
            let unsaved = self.secrets_unsaved();
            if (planned.pruned.iter()).any(|p| unsaved.contains(&Target::Request(p.clone()))) {
                return Err(UNSAVED_UPDATE.to_owned());
            }
        }
        let summary = apply_update(&mut self.collection, bundle, &options, Some(&*self.trash))
            .map_err(|e| e.to_string());
        // apply_update mutates the open collection itself; only the view cache needs a nudge.
        self.cache.touch_all();
        let mut summary = summary?;
        for trashed in mem::take(&mut summary.trashed) {
            let item = trashed.item().clone();
            self.forget(
                |t| matches!(t, Target::Request(p) | Target::Folder(p) if is_within(p, &item)),
            );
            let ticket = self.prune_ticket;
            self.prune_ticket -= 1;
            self.pruned.insert(ticket, trashed);
            let kind = NoticeKind::Trashed { item, ticket };
            self.notices.push(Notice { command: id, kind });
        }
        Ok(summary)
    }

    /// Every secret value the context knows, held edits included, or the context error's text.
    fn secret_values(&mut self) -> Result<Vec<String>, String> {
        let held: Vec<String> = (self.held_dotenv.values().cloned())
            .chain(self.held_env.values().map(|h| h.value.clone()))
            .collect();
        self.context
            .get(&self.collection, self.selected.as_deref(), &self.store)
            .map(|context| with_held_values(context.secret_values(), held))
            .map_err(|e| e.to_string())
    }

    /// A capture's HAR placed as a new `Capture` folder inside `into`. The secret values are
    /// masked before the text is parsed, and unsaved edits refuse it because placing reloads.
    fn import_capture(&mut self, har: &str, into: &[String]) -> Result<Vec<Placed>, String> {
        if self.collection.file().is_dirty() || folder_unsaved(self.collection.tree()) {
            return Err(UNSAVED_UPDATE.to_owned());
        }
        let text = apinata_core::scrub_secret_values(har, &self.secret_values()?);
        let mut options = CollectionOptions::default();
        options.name = Some("Capture".into());
        let bundles = parse_collections(Some(CollectionFormat::Har), text.as_bytes(), &options)
            .map_err(|e| e.to_string())?;
        let placed = place_bundles(&mut self.collection, into, &bundles, &*self.store)
            .map_err(|e| e.to_string());
        // place_bundles reloads the open collection itself; only the view cache needs a nudge.
        self.cache.touch_all();
        placed
    }

    // The keys `.env` defines, read again only after it changed.
    fn dotenv_stored(&mut self) -> Arc<BTreeSet<String>> {
        if mem::take(&mut self.dotenv_stored_stale) {
            self.dotenv_stored = Arc::new(self.collection.dotenv_keys().unwrap_or_default());
        }
        Arc::clone(&self.dotenv_stored)
    }

    // The held `.env` names per target.
    fn held_by_target(&self) -> HashMap<Target, BTreeSet<String>> {
        let mut by: HashMap<Target, BTreeSet<String>> = HashMap::new();
        for (target, name) in self.held_dotenv.keys() {
            by.entry(target.clone()).or_default().insert(name.clone());
        }
        by
    }

    // The targets whose next save would store a held secret.
    fn secrets_unsaved(&self) -> HashSet<Target> {
        self.waiting().into_iter().map(|(t, _)| t).collect()
    }

    // The held secrets the next save of their target would store. A `.env` one counts only while
    // the draft refers to it, as in `write_held`, and an environment one as in `keep_held_env`.
    // One whose file is gone waits for it without counting, as nobody could save or discard it.
    fn waiting(&self) -> Vec<(Target, SecretRef)> {
        let mut found = Vec::new();
        for (target, held) in self.held_by_target() {
            let used = network_secrets::referenced_names(&self.collection, &target);
            let names = held.intersection(&used).cloned().map(SecretRef::Dotenv);
            found.extend(names.map(|name| (target.clone(), name)));
        }
        for ((target, name), held) in &self.held_env {
            if !self.is_gone(target) && self.may_keep(target, name) {
                let (env, name) = (held.environment.clone(), name.clone());
                found.push((target.clone(), SecretRef::Environment { env, name }));
            }
        }
        found
    }

    // Whether the collection has no document for `target` any more that the app can show.
    fn is_gone(&self, target: &Target) -> bool {
        match target {
            Target::Request(path) => {
                (self.collection.request(path)).is_none_or(|r| unopenable(r).is_some())
            }
            Target::Folder(path) => {
                (self.collection.folder(path)).is_none_or(|f| f.file().is_none())
            }
            _ => self.file_path(target).is_err(),
        }
    }

    // Whether a save of `target` may keep its held environment secret `name`: the text it would
    // write refers to it. That is the draft and not the disk, which may hold a newer text that no
    // reload has read yet. A text that can't be read counts too.
    fn may_keep(&self, target: &Target, name: &str) -> bool {
        let draft = || {
            let text = self.collection.draft_text(&self.file_path(target).ok()?);
            text.or_else(|| self.saved_text(target))
        };
        draft().is_none_or(|text| refers_to(&text, name))
    }

    // Whether the draft of `target` differs from its file as last read or written.
    fn is_dirty(&self, target: &Target) -> bool {
        let c = &self.collection;
        match target {
            Target::Request(path) => c.request(path).is_some_and(|r| r.is_dirty()),
            Target::Folder(path) => {
                (c.folder(path).and_then(|f| f.file())).is_some_and(|f| f.is_dirty())
            }
            Target::Collection => c.file().is_dirty(),
            Target::Environment(name) => c.environment(name).is_some_and(|e| e.is_dirty()),
        }
    }

    fn saved_text(&self, target: &Target) -> Option<String> {
        std::fs::read_to_string(self.file_path(target).ok()?).ok()
    }

    /// The next snapshot, carrying every notice since the last one.
    fn publish(&mut self) -> Arc<CollectionSnapshot> {
        self.seq += 1;
        Arc::new(CollectionSnapshot {
            seq: self.seq,
            acked: self.acked,
            content: self.cache.build_with(
                &self.collection,
                &self.changed,
                &self.env_reloads,
                &self.reloads,
            ),
            selected_environment: self.selected.clone(),
            context_generation: self.context.generation(),
            dotenv_seq: self.dotenv_seq,
            save_seq: self.save_seq,
            dotenv_stored: self.dotenv_stored(),
            dotenv_held: Arc::new(self.held_by_target()),
            env_held: Arc::new(self.held_env.keys().map(|(t, _)| t.clone()).collect()),
            secrets_unsaved: Arc::new(self.secrets_unsaved()),
            typing: Default::default(),
            network_notice: self.network_notice(),
            network_own: self.network_own.clone(),
            stale: Arc::clone(&self.stale),
            notices: mem::take(&mut self.notices).into(),
        })
    }

    /// Apply a collection network edit, holding a typed secret for `.env` until the
    /// collection is saved.
    fn network_edit(&mut self, edit: Edit) -> Result<(), NoticeKind> {
        let held = self.held_names();
        let moved =
            network_secrets::apply(&mut self.collection, edit, &held).map_err(|message| {
                NoticeKind::Failed {
                    target: Some(Target::Collection),
                    message,
                    row: None,
                }
            })?;
        self.hold(&Target::Collection, moved);
        self.cache.touch(&Target::Collection);
        Ok(())
    }

    /// The `.env` names promised to secrets of unsaved drafts.
    fn held_names(&self) -> BTreeSet<String> {
        self.held_dotenv
            .keys()
            .map(|(_, name)| name.clone())
            .collect()
    }

    /// Hold `moved` secrets of `target` until it is saved; its sends see them at once.
    fn hold(&mut self, target: &Target, moved: Vec<(String, String)>) {
        if moved.is_empty() {
            return;
        }
        for (name, value) in moved {
            let key = (target.clone(), name);
            self.left_out.remove(&key);
            self.held_dotenv.insert(key, value);
        }
        self.context.invalidate();
    }

    /// Drop the held secrets of the targets `gone` matches.
    fn release(&mut self, gone: impl Fn(&Target) -> bool) {
        let before = self.held_dotenv.len() + self.held_env.len();
        self.held_dotenv.retain(|(t, _), _| !gone(t));
        self.left_out.retain(|(t, _)| !gone(t));
        self.held_env.retain(|(t, _), _| !gone(t));
        if self.held_dotenv.len() + self.held_env.len() != before {
            self.context.invalidate();
        }
    }

    /// The draft variable context for `item`, or for collection-wide settings with None:
    /// held secrets of the collection, of `item`'s folders and of `item` itself read as `.env`
    /// values, the nearest winning a shared name.
    fn draft_context(
        &mut self,
        item: Option<&ItemPath>,
    ) -> Result<VarContext, apinata_core::ContextError> {
        let mut base =
            (self.context).get(&self.collection, self.selected.as_deref(), &self.store)?;
        // Held environment secrets read as stored ones, for the environment they will go to.
        let held_env: Vec<(String, String)> = (self.held_env.iter())
            .filter(|((t, _), h)| {
                held_rank(t, item).is_some() && Some(&h.environment) == self.selected.as_ref()
            })
            .map(|((_, name), h)| (name.clone(), h.value.clone()))
            .collect();
        if !held_env.is_empty() {
            base = base.with_secret_overrides(held_env);
        }
        let mut values: Vec<(usize, &String, &String)> = (self.held_dotenv.iter())
            .filter_map(|((t, name), value)| Some((held_rank(t, item)?, name, value)))
            .collect();
        if values.is_empty() {
            return Ok(base);
        }
        values.sort_by_key(|(rank, ..)| *rank);
        Ok(base.with_dotenv_overrides(values.into_iter().map(|(_, n, v)| (n.clone(), v.clone()))))
    }

    /// Write the held secrets that `target`'s draft still refers to into `.env`, before the
    /// draft is written; a refusal stops the save. Some holds what `finish_held` needs to
    /// keep or undo the write.
    fn write_held(&mut self, target: &Target) -> Result<Option<HeldWrite>, NoticeKind> {
        let referenced = network_secrets::referenced_names(&self.collection, target);
        let mut planned: Vec<(String, String)> = (self.held_dotenv.iter())
            .filter(|((t, name), _)| t == target && referenced.contains(name))
            .map(|((_, name), value)| (name.clone(), value.clone()))
            .collect();
        // Sorted by name, so `.env` gains its new lines in the same order every time.
        planned.sort();
        if planned.is_empty() {
            return Ok(None);
        }
        let refused = |message: String| NoticeKind::Failed {
            target: Some(target.clone()),
            message,
            row: None,
        };
        let mut backup = (self.collection.backup_dotenv())
            .map_err(|e| refused(format!("Could not read .env: {e}")))?;
        // What the write left behind is kept too, so an undo can tell if anything changed since.
        let mut written = backup.clone();
        let c = &mut self.collection;
        match network_secrets::write(c, &planned, &mut backup, &mut written) {
            Ok(warnings) => Ok(Some(HeldWrite {
                names: planned.into_iter().map(|(name, _)| name).collect(),
                backup,
                written,
                warnings,
            })),
            Err(message) => {
                // Only what the failed write did itself is undone: an outside edit may be why
                // it failed, and stays.
                let _ = self.collection.undo_dotenv(&backup, &written);
                self.dotenv_stored_stale = true;
                Err(refused(message))
            }
        }
    }

    /// After the save `write_held` went before. On success the secrets it wrote are done, and
    /// one notice for command `id` holds its warnings and the held secrets nothing in `target`,
    /// shown as `shown`, refers to. On failure `.env` and `.gitignore` go back as they were,
    /// unless something else changed them since the write: then they stay, with a warning.
    fn finish_held(
        &mut self,
        id: u64,
        target: &Target,
        shown: &str,
        written: Option<HeldWrite>,
        saved: bool,
    ) {
        let mut warnings = Vec::new();
        if let Some(written) = written {
            self.dotenv_stored_stale = true;
            self.context.invalidate();
            if saved {
                (self.held_dotenv).retain(|(t, n), _| t != target || !written.names.contains(n));
                (self.left_out).retain(|(t, n)| t != target || !written.names.contains(n));
                warnings = written.warnings;
            } else {
                match (self.collection).undo_dotenv(&written.backup, &written.written) {
                    Ok(true) => {}
                    Ok(false) => warnings.push(
                        ".env changed while saving, so it was kept as it is; check its values"
                            .into(),
                    ),
                    Err(e) => warnings.push(format!("Could not undo the .env change: {e}")),
                }
            }
        }
        if saved {
            warnings.extend(self.tell_left_out(target, shown));
        }
        if !warnings.is_empty() {
            let kind = NoticeKind::Warnings(warnings);
            self.notices.push(Notice { command: id, kind });
        }
    }

    // A save writes every held secret the draft refers to, so what is still held after it is
    // what nothing refers to. One text per name not told before, sorted, without the value.
    fn tell_left_out(&mut self, target: &Target, shown: &str) -> Vec<String> {
        let mut left: Vec<(Target, String)> = (self.held_dotenv.keys())
            .filter(|key| key.0 == *target && !self.left_out.contains(key))
            .cloned()
            .collect();
        left.sort_by(|a, b| a.1.cmp(&b.1));
        let texts = (left.iter())
            .map(|(_, name)| {
                format!(
                    "The secret for {name} was not stored, because nothing in \"{shown}\" refers \
                     to it. The app holds it until you refer to it as {{{{process.env.{name}}}}} \
                     and save. Discarding later changes there, or closing the collection, drops it."
                )
            })
            .collect();
        self.left_out.extend(left);
        texts
    }

    /// Apply an OAuth 2.0 auth edit, holding a typed secret for `.env` until the target is
    /// saved.
    fn auth_edit(&mut self, target: &Target, edit: Edit) -> Result<(), NoticeKind> {
        // "Move to .env" rewrites the auth the draft holds, moving every literal it has.
        let all = matches!(edit, Edit::MoveAuthSecrets);
        let mut auth = match edit {
            Edit::Auth(auth) => auth,
            Edit::MoveAuthSecrets => auth_secrets::current(&self.collection, target)
                .ok_or_else(|| NoticeKind::NotFound(target.clone()))?,
            other => return self.edit(target, other),
        };
        let before = all.then(|| auth.clone());
        // A target that is gone writes no `.env`; the edit reports it as usual.
        let exists = match target {
            Target::Request(path) => self.collection.request(path).is_some(),
            Target::Folder(path) => self.collection.folder_file_mut(path).is_some(),
            _ => true,
        };
        if !exists {
            return self.edit(target, Edit::Auth(auth));
        }
        let held = self.held_names();
        let moved = auth_secrets::apply(&self.collection, target, &mut auth, all, &held).map_err(
            |message| NoticeKind::Failed {
                target: Some(target.clone()),
                message,
                row: None,
            },
        )?;
        // A move with nothing to move leaves the draft clean.
        if before.as_ref() == Some(&auth) {
            return Ok(());
        }
        self.edit(target, Edit::Auth(auth))?;
        self.hold(target, moved);
        Ok(())
    }

    /// The environment variable names promised to secrets of unsaved drafts.
    fn held_env_names(&self) -> BTreeSet<String> {
        self.held_env.keys().map(|(_, name)| name.clone()).collect()
    }

    /// Hold an import's `secrets` for `target` until it is saved; where each one will go.
    fn hold_import(&mut self, target: &Target, secrets: Vec<ImportedSecret>) -> Vec<HeldSecret> {
        let environment = secret_environment(&self.collection, self.selected.as_deref());
        let mut replies = Vec::new();
        for secret in secrets {
            if let Ok(env) = &environment {
                let held = HeldEnv {
                    environment: env.clone(),
                    value: secret.value.clone(),
                    source: secret.source.clone(),
                    tried: false,
                    told: false,
                };
                self.held_env
                    .insert((target.clone(), secret.name.clone()), held);
            }
            replies.push(HeldSecret {
                source: secret.source,
                name: secret.name,
                environment: environment.clone(),
            });
        }
        self.context.invalidate();
        replies
    }

    /// After `target`, shown as `shown`, was saved, store its held environment secrets that the
    /// saved file refers to. The others, and any that could not be stored, stay held and become
    /// one warning for command `id`; one that nothing refers to is told once.
    fn keep_held_env(&mut self, id: u64, target: &Target, shown: &str) {
        let mine: Vec<(String, HeldEnv)> = (self.held_env.iter())
            .filter(|((t, _), _)| t == target)
            .map(|((_, name), held)| (name.clone(), held.clone()))
            .collect();
        if mine.is_empty() {
            return;
        }
        self.context.invalidate();
        let text = self.saved_text(target);
        let mut warnings = Vec::new();
        for (name, held) in mine {
            let key = (target.clone(), name.clone());
            // A file that can't be read may still refer to the secret, so it leaves nothing out.
            if (text.as_deref()).is_some_and(|text| !refers_to(text, &name)) {
                if !held.told {
                    let env = &held.environment;
                    warnings.push(format!(
                        "The secret {name} was not kept in the {env} environment, because nothing \
                         in \"{shown}\" refers to it. The app holds it until you refer to it as \
                         {{{{{name}}}}} and save. Discarding later changes there, or closing the \
                         collection, drops it."
                    ));
                }
                if let Some(kept) = self.held_env.get_mut(&key) {
                    kept.told = true;
                }
                continue;
            }
            let mut request = ImportedRequest::new("GET", "");
            request.secrets = vec![ImportedSecret::new(&name, held.value, &held.source)];
            let mut notes = Vec::new();
            store_request_secrets(
                &mut self.collection,
                &request,
                Some(&held.environment),
                &*self.store,
                &mut notes,
            );
            if notes.is_empty() {
                self.held_env.remove(&key);
                continue;
            }
            if let Some(kept) = self.held_env.get_mut(&key) {
                kept.tried = true;
                kept.told = false;
            }
            let env = &held.environment;
            warnings.push(if self.collection.environment(env).is_none() {
                format!(
                    "The secret {name} was not kept, because the environment {env} is gone. Add \
                     {env} again and save, or enter the value in another environment and discard \
                     the changes here."
                )
            } else {
                format!(
                    "The secret {name} was not kept in the {env} environment; save again to \
                     retry, or enter its value there and discard the changes here"
                )
            });
        }
        self.cache.touch_all();
        if !warnings.is_empty() {
            let kind = NoticeKind::Warnings(warnings);
            self.notices.push(Notice { command: id, kind });
        }
    }

    /// Move the credential `slotted` marks with `MOVE_SLOT` out of `target`'s draft: to a
    /// secret variable of the environment that keeps secrets, else to `.env`. The draft takes
    /// the reference at once; the value is written when `target` is saved. A `pinned` move (a
    /// redo) takes exactly that reference or is refused; the reference taken is returned.
    fn move_to_secret(
        &mut self,
        target: &Target,
        slotted: AuthSpec,
        pinned: Option<SecretRef>,
    ) -> Result<Option<SecretRef>, NoticeKind> {
        let refused = |message: String| NoticeKind::Failed {
            target: Some(target.clone()),
            message,
            row: None,
        };
        let not_redone =
            || refused("The secret could not be moved again; move it once more".into());
        let current = auth_secrets::current(&self.collection, target)
            .ok_or_else(|| NoticeKind::NotFound(target.clone()))?;
        // The draft must still hold this kind of auth with a literal in the marked field.
        let slots = auth_secret_fields(&slotted);
        let fields = auth_secret_fields(&current);
        let same_mode = mem::discriminant(&current) == mem::discriminant(&slotted);
        let found = slots
            .iter()
            .position(|(_, text)| text == MOVE_SLOT)
            .and_then(|at| {
                fields.get(at).filter(|(kind, value)| {
                    same_mode
                        && *kind == slots[at].0
                        && !value.is_empty()
                        && !network_secrets::is_template(value)
                })
            });
        let Some((kind, value)) = found else {
            return match pinned {
                Some(_) => Err(not_redone()),
                None => Ok(None),
            };
        };
        let (kind, value) = (*kind, value.clone());
        let base = secret_name_base(&self.target_name(target), kind);
        let mut auth = slotted;
        let reference = match secret_environment(&self.collection, self.selected.as_deref()) {
            Ok(env) => {
                // A redo goes back to the environment it was first held for, or nowhere.
                let base = match &pinned {
                    None => base,
                    Some(SecretRef::Environment { env: was, name }) if *was == env => name.clone(),
                    Some(_) => return Err(not_redone()),
                };
                let mut probe = ImportedRequest::new("GET", "");
                probe.secrets = vec![ImportedSecret::new(&base, value.clone(), "")];
                let held = self.held_env_names();
                claim_secret_names_besides(
                    &self.collection,
                    &mut probe,
                    Some(&env),
                    &*self.store,
                    &held,
                );
                let name = probe.secrets.remove(0).name;
                // A pinned name taken meanwhile is never swapped for a new one.
                if matches!(&pinned, Some(SecretRef::Environment { name: p, .. }) if *p != name) {
                    return Err(not_redone());
                }
                let reference = SecretRef::Environment {
                    env: env.clone(),
                    name: name.clone(),
                };
                replace_auth_secret(&mut auth, MOVE_SLOT, &reference.template());
                self.edit(target, Edit::Auth(auth))?;
                let held = HeldEnv {
                    environment: env,
                    value,
                    source: String::new(),
                    tried: false,
                    told: false,
                };
                self.held_env.insert((target.clone(), name), held);
                self.context.invalidate();
                reference
            }
            Err(_) => {
                let mut taken = (self.collection.dotenv_keys())
                    .map_err(|e| refused(format!("Could not read .env: {e}")))?;
                taken.extend(self.held_names());
                let name = match pinned {
                    None => {
                        let base = format!("APINATA_{}", base.to_ascii_uppercase());
                        network_secrets::dotenv_name(&base, &taken)
                    }
                    Some(SecretRef::Dotenv(name)) if !taken.contains(&name) => name,
                    Some(_) => return Err(not_redone()),
                };
                let planned = vec![(name.clone(), value)];
                network_secrets::check(&self.collection, &planned).map_err(refused)?;
                let reference = SecretRef::Dotenv(name);
                replace_auth_secret(&mut auth, MOVE_SLOT, &reference.template());
                self.edit(target, Edit::Auth(auth))?;
                self.hold(target, planned);
                reference
            }
        };
        Ok(Some(reference))
    }

    /// Undo a move to a secret: `target`'s auth goes back to `auth` and the value held for
    /// `reference` is dropped. Once a save tried to store the value it is refused, so the literal
    /// never returns to a draft whose file already holds the reference; the refusal calls the
    /// value saved only when it is stored.
    fn return_from_secret(
        &mut self,
        target: &Target,
        auth: AuthSpec,
        reference: &SecretRef,
    ) -> Result<(), NoticeKind> {
        let refused = |message: &str| NoticeKind::Failed {
            target: Some(target.clone()),
            message: message.into(),
            row: None,
        };
        let key = |name: &String| (target.clone(), name.clone());
        let stored = self.is_stored(target, reference);
        let not_held = || {
            refused(match stored {
                true => "The secret was saved already, so undo keeps it",
                false => "The app no longer holds the secret, so undo can't bring it back",
            })
        };
        let held = match reference {
            SecretRef::Environment { name, .. } => {
                let held = self.held_env.get(&key(name));
                if held.is_some_and(|held| held.tried) {
                    let item = match target {
                        Target::Request(_) => "request",
                        Target::Folder(_) => "folder",
                        Target::Collection => "collection",
                        Target::Environment(_) => "environment",
                    };
                    return Err(refused(&format!(
                        "The {item} was saved with the reference already, so undo keeps it"
                    )));
                }
                held.is_some()
            }
            SecretRef::Dotenv(name) => self.held_dotenv.contains_key(&key(name)),
        };
        if !held {
            return Err(not_held());
        }
        // Only the moved field may differ: the draft must be `auth` with that one literal
        // swapped for the reference, so no other literal comes back with it.
        let current = auth_secrets::current(&self.collection, target)
            .ok_or_else(|| NoticeKind::NotFound(target.clone()))?;
        let template = reference.template();
        let slot = (auth_secret_fields(&current).iter()).position(|(_, text)| *text == template);
        let literal = slot.and_then(|at| auth_secret_fields(&auth).get(at).map(|f| f.1.clone()));
        // The environment may have been renamed since the move, so the value tells whether what
        // is held came from it.
        if let (SecretRef::Environment { name, .. }, Some(literal)) = (reference, &literal)
            && (self.held_env.get(&key(name))).is_none_or(|held| held.value != *literal)
        {
            return Err(not_held());
        }
        let restored = literal.map(|literal| {
            let mut back = current.clone();
            replace_auth_secret(&mut back, &template, &literal);
            back
        });
        if restored.as_ref() != Some(&auth) {
            return Err(refused("The auth changed since the move, so undo keeps it"));
        }
        self.edit(target, Edit::Auth(auth))?;
        match reference {
            SecretRef::Environment { name, .. } => _ = self.held_env.remove(&key(name)),
            SecretRef::Dotenv(name) => {
                self.held_dotenv.remove(&key(name));
                self.left_out.remove(&key(name));
            }
        }
        self.context.invalidate();
        Ok(())
    }

    // Whether the store or `.env` has a value for `reference` that `target` does not still hold.
    fn is_stored(&mut self, target: &Target, reference: &SecretRef) -> bool {
        match reference {
            // The store is asked only once nothing is held, as it may prompt the person.
            SecretRef::Environment { env, name } => {
                !(self.held_env).contains_key(&(target.clone(), name.clone()))
                    && (self.store.get(&self.collection.secret_key(env, name)))
                        .is_ok_and(|value| value.is_some())
            }
            SecretRef::Dotenv(name) => self.dotenv_stored().contains(name),
        }
    }

    /// The name of `target`'s item, or of the collection, which a moved secret is named after.
    fn target_name(&self, target: &Target) -> String {
        let c = &self.collection;
        match target {
            Target::Request(path) => c.request(path).map(|r| r.name().to_owned()),
            Target::Folder(path) => c.folder(path).map(|f| f.name().to_owned()),
            _ => c.file().name().map(str::to_owned),
        }
        .unwrap_or_default()
    }

    /// The name a notice shows for `target`; a collection without one goes by its folder.
    fn shown_name(&self, target: &Target) -> String {
        match target {
            Target::Collection => self.collection.name().to_owned(),
            Target::Environment(name) => name.clone(),
            Target::Request(_) | Target::Folder(_) => self.target_name(target),
        }
    }

    fn edit(&mut self, target: &Target, edit: Edit) -> Result<(), NoticeKind> {
        let unsupported = NoticeKind::Unsupported {
            target: target.clone(),
            field: edit.field(),
        };
        let not_found = || NoticeKind::NotFound(target.clone());
        let failed = |e: apinata_core::EditError| edit_failed(target, e);
        match target {
            Target::Request(path) => {
                let r = self.collection.request_mut(path).ok_or_else(not_found)?;
                match edit {
                    Edit::Name(v) => r.set_name(v),
                    // No path may store a method that is not a token.
                    Edit::Method(v) => {
                        let m =
                            apinata_core::normalize_method(&v).map_err(|e| NoticeKind::Failed {
                                target: Some(target.clone()),
                                message: e.to_string(),
                                row: None,
                            })?;
                        r.set_method(m);
                    }
                    Edit::Url(v) => r.set_url(v),
                    Edit::Params(v) => r.set_params(v),
                    Edit::KeepUrlQuery => r.use_url_query(),
                    Edit::KeepParamsQuery => r.use_params_query(),
                    Edit::Headers(v) => r.set_headers(v).map_err(failed)?,
                    Edit::Body(v) => r.set_body(v),
                    Edit::Auth(v) => r.set_auth(v),
                    Edit::Vars(v) => r.set_vars(v),
                    Edit::PostResponseVars(v) => r.set_post_response_vars(v),
                    Edit::Assertions(v) => r.set_assertions(v),
                    Edit::Settings(v) => r.set_settings(v),
                    Edit::OmitHeaders(v) => r.set_omitted_headers(v),
                    Edit::Docs(v) => r.set_docs(v),
                    Edit::Script(phase, v) => r.set_script(phase, v),
                    Edit::Tags(v) => r.set_tags(v),
                    Edit::WsSettings(v) => r.set_ws_settings(v).map_err(failed)?,
                    Edit::WsMessages(v) => r.set_ws_messages(&v).map_err(failed)?,
                    Edit::SioNamespace(v) => r.set_sio_namespace(&v).map_err(failed)?,
                    Edit::SioPath(v) => r.set_sio_path(&v).map_err(failed)?,
                    Edit::SioConnectAuth(v) => {
                        r.set_sio_connect_auth(v.as_deref()).map_err(failed)?
                    }
                    Edit::SioSettings(v) => r.set_sio_settings(v).map_err(failed)?,
                    Edit::SioMessages(v) => r.set_sio_messages(&v).map_err(failed)?,
                    Edit::McpCommand(v) => r.set_mcp_command(&v).map_err(failed)?,
                    Edit::McpArgs(v) => r.set_mcp_args(&v).map_err(failed)?,
                    Edit::McpLaunchLine { command, args } => {
                        r.set_mcp_command(&command).map_err(failed)?;
                        r.set_mcp_args(&args).map_err(failed)?
                    }
                    Edit::McpCwd(v) => r.set_mcp_cwd(v.as_deref()).map_err(failed)?,
                    Edit::McpEnv(v) => r.set_mcp_env(v).map_err(failed)?,
                    Edit::GrpcMethod { path, kind } => {
                        r.set_grpc_method(&path).map_err(failed)?;
                        r.set_grpc_method_type(kind).map_err(failed)?
                    }
                    Edit::GrpcProtoPath(v) => {
                        r.set_grpc_proto_path(v.as_deref()).map_err(failed)?
                    }
                    Edit::GrpcMessages(v) => r.set_grpc_messages(&v).map_err(failed)?,
                    Edit::McpTransport(v) => r.set_mcp_transport(v).map_err(failed)?,
                    Edit::McpCalls(v) => r.set_mcp_calls(&v).map_err(failed)?,
                    Edit::Variables(_)
                    | Edit::Color(_)
                    | Edit::Extends(_)
                    | Edit::Presets(_)
                    | Edit::Protobuf(_)
                    | Edit::Contract(_)
                    | Edit::Proxy(_)
                    | Edit::ClientCertificates(_)
                    | Edit::HostOverrides(_)
                    | Edit::MoveNetworkSecret(_)
                    | Edit::MoveAuthSecrets
                    | Edit::MoveToSecret { .. }
                    | Edit::ReturnFromSecret { .. } => {
                        return Err(unsupported);
                    }
                }
            }
            Target::Folder(path) => {
                let f = self
                    .collection
                    .folder_file_mut(path)
                    .ok_or_else(not_found)?;
                match edit {
                    Edit::Tags(v) => f.set_tags(v),
                    edit => config_edit!(f, edit, unsupported, failed),
                }
            }
            Target::Collection => {
                // The cache sees the setting as it stood, to tell a link the person typed
                // from a switch ticked over a link that came with the file.
                if let Edit::Contract(v) = &edit {
                    self.contracts.edited(&self.collection, v);
                }
                let f = self.collection.file_mut();
                match edit {
                    Edit::Presets(v) => f.set_presets(&v),
                    Edit::Protobuf(v) => f.set_protobuf(&v),
                    Edit::Contract(v) => f.set_contract(&v),
                    edit => config_edit!(f, edit, unsupported, failed),
                }
            }
            Target::Environment(name) => {
                // A parent is refused as core's own setter refuses it, so no loop is drafted.
                if let Edit::Extends(parent) = &edit
                    && self.collection.environment(name).is_some()
                {
                    (self.collection)
                        .check_environment_extends(name, parent.as_deref())
                        .map_err(|e| self::failed(target, e))?;
                }
                let e = self
                    .collection
                    .environment_mut(name)
                    .ok_or_else(not_found)?;
                match edit {
                    Edit::Variables(v) => e.set_variables(v),
                    Edit::Color(v) => e.set_color(v),
                    Edit::Extends(v) => e.set_extends(v),
                    _ => return Err(unsupported),
                }
            }
        }
        self.cache.touch(target);
        Ok(())
    }

    fn save(&mut self, id: u64, target: &Target) -> Result<(), NoticeKind> {
        self.refuse_colliding_secrets(target)?;
        let not_found = || NoticeKind::NotFound(target.clone());
        let before = self.saved_secrets(target);
        let own_network = self.own_network_save(target);
        let kept = self.is_kept(target);
        let c = &mut self.collection;
        // A draft has no file yet: only the Save dialog's `SaveDraft` can name one.
        if let Target::Request(path) = target
            && c.is_draft(path)
        {
            return Err(failed(
                target,
                "Choose a name and folder to save this request",
            ));
        }
        // A file that already loops or names a missing parent is refused with core's message.
        if let Target::Environment(name) = target
            && let Some(env) = c.environment(name)
        {
            (c.check_environment_extends(name, env.extends().as_deref()))
                .map_err(|e| failed(target, e))?;
        }
        let name = self.shown_name(target);
        // A folder whose file is gone gets a new one.
        let anew = matches!(target, Target::Folder(_)) && self.is_gone(target);
        let dirty = self.is_dirty(target);
        let written = self.write_held(target)?;
        let wrote = anew || dirty || written.is_some();
        let c = &mut self.collection;
        let result = match target {
            Target::Request(path) => c.request_mut(path).ok_or_else(not_found)?.save(),
            Target::Folder(path) => c.folder_file_mut(path).ok_or_else(not_found)?.save(),
            Target::Collection => c.file_mut().save(),
            Target::Environment(name) => c.environment_mut(name).ok_or_else(not_found)?.save(),
        };
        // A file changed under the draft marks the target changed on disk, after the
        // settle step, so the editor offers its banner instead of a failure notice.
        self.settled(target, result.is_ok());
        self.finish_held(id, target, &name, written, result.is_ok());
        self.note_saved_link(id, target, result.is_ok());
        if result.is_ok() {
            self.drop_orphaned_secrets(id, target, &before);
            self.acknowledge_network_save(own_network);
            self.keep_held_env(id, target, &name);
            self.note_still_held(id, target, &name, wrote);
            self.settle_kept(id, kept);
        }
        match result {
            Err(SaveError::Conflict { .. }) => {
                self.changed.insert(target.clone());
                Ok(())
            }
            result => result.map_err(|e| self.save_failed(target, &e)),
        }
    }

    // A failed save, naming its files from the collection's folder on.
    fn save_failed(&self, target: &Target, error: &SaveError) -> NoticeKind {
        let text = relative_to_root(&error.to_string(), self.collection.root());
        failed(target, text)
    }

    // Whether a save of the collection file would only add the person's own edits to what
    // they last saw. Asked before the write, while the file still holds the old settings.
    fn own_network_save(&mut self, target: &Target) -> bool {
        matches!(target, Target::Collection) && self.disk_network_acknowledged()
    }

    // Whether the collection file on disk holds the settings last acknowledged, as the
    // selected environment resolves them.
    fn disk_network_acknowledged(&mut self) -> bool {
        let Some(file) = self.network_ack.clone() else {
            return false;
        };
        let root = self.collection.root().to_path_buf();
        let Some(network) = crate::network_gate::saved(&root) else {
            return false;
        };
        let ctx = self
            .context
            .get(&self.collection, self.selected.as_deref(), &self.store)
            .ok();
        let make = |salt: &str| network_snapshot(&network, ctx.as_ref(), salt);
        crate::network_gate::may_acknowledge_save(&file, &root, &make)
    }

    // Records the settings just written, from the model rather than the file, so an outside
    // write that lands right after the save cannot be acknowledged by mistake.
    fn acknowledge_network_save(&mut self, own: bool) {
        let (true, Some(file)) = (own, self.network_ack.clone()) else {
            return;
        };
        let root = self.collection.root().to_path_buf();
        let network = self.collection.file().network();
        let ctx = self
            .context
            .get(&self.collection, self.selected.as_deref(), &self.store)
            .ok();
        let make = |salt: &str| network_snapshot(&network, ctx.as_ref(), salt);
        crate::network_gate::acknowledge(&file, &root, &make);
    }

    // The Network section's notice, from the settings in memory (what a send uses) as the
    // selected environment resolves them. Read at every snapshot, so an outside edit shows as
    // soon as the watcher reloads it; what it shows is kept for Acknowledge. The person's own
    // unsaved edits are no outside change, so a dirty file over acknowledged disk shows none.
    fn network_notice(&mut self) -> Option<crate::network_gate::Notice> {
        let file = self.network_ack.clone()?;
        let root = self.collection.root().to_path_buf();
        let network = self.collection.file().network();
        let ctx = self.draft_context(None).ok();
        let make = |salt: &str| network_snapshot(&network, ctx.as_ref(), salt);
        let mut notice = crate::network_gate::notice_for(&file, &root, &make);
        self.network_own = None;
        // Disk is read only when memory differs and holds unsaved edits.
        if notice.is_some() && self.collection.file().is_dirty() && self.disk_network_acknowledged()
        {
            self.network_own = notice.take().and_then(|n| n.shown);
        }
        self.network_shown = notice.as_ref().and_then(|n| n.shown.clone());
        notice
    }

    fn network_op(&mut self, op: NetworkOp) {
        let Some(file) = self.network_ack.clone() else {
            return;
        };
        match op {
            // What the notice showed, never a fresh read that may hold a later edit.
            NetworkOp::Acknowledge => {
                let root = self.collection.root().to_path_buf();
                if let Some(shown) = &self.network_shown {
                    crate::network_gate::acknowledge_shown(&file, &root, shown);
                }
            }
            NetworkOp::Reset => crate::network_gate::reset(&file),
            NetworkOp::Recheck => {}
        }
    }

    fn revert(&mut self, target: &Target) -> Result<(), NoticeKind> {
        let path = self.file_path(target)?;
        let result = self.collection.revert(&path);
        self.settled(target, result.is_ok());
        // A discarded edit takes its unsaved secrets and held edits with it; a failed revert
        // keeps them all.
        if result.is_ok() {
            self.release(|t| t == target);
            self.discard_stale(target);
        }
        result.map_err(|e| failed(target, e))
    }

    fn overwrite(&mut self, id: u64, target: &Target) -> Result<(), NoticeKind> {
        self.refuse_colliding_secrets(target)?;
        let path = self.file_path(target)?;
        let before = self.saved_secrets(target);
        let kept = self.is_kept(target);
        let name = self.shown_name(target);
        let written = self.write_held(target)?;
        let result = self.collection.save_overwrite(&path);
        self.settled(target, result.is_ok());
        self.finish_held(id, target, &name, written, result.is_ok());
        self.note_saved_link(id, target, result.is_ok());
        if result.is_ok() {
            self.drop_orphaned_secrets(id, target, &before);
            self.keep_held_env(id, target, &name);
            self.note_still_held(id, target, &name, true);
            self.settle_kept(id, kept);
        }
        result.map_err(|e| self.save_failed(target, &e))
    }

    // After a save that worked: says that edits held back for `target` still need an answer.
    // It comes before `settle_kept`, which can move the edits to another row.
    fn note_still_held(&mut self, id: u64, target: &Target, name: &str, wrote: bool) {
        if !self.stale.contains_key(target) {
            return;
        }
        let text = if wrote {
            format!(
                "\"{name}\" was saved, but edits held back when its file changed on disk are \
                 still waiting. Choose Apply mine or Discard."
            )
        } else {
            format!(
                "Edits to \"{name}\" held back when its file changed on disk are still waiting. \
                 Choose Apply mine or Discard."
            )
        };
        let kind = NoticeKind::Warnings(vec![text]);
        self.notices.push(Notice { command: id, kind });
    }

    // Whether only the edits of `target` are left, as no file has its name any more.
    fn is_kept(&self, target: &Target) -> bool {
        self.disk_state(target) == Some(DiskState::Removed)
    }

    // Edits kept under an old name may now be in a file listed under another case, so a reload
    // drops the old row. It comes last, as held secrets are read back through that row.
    fn settle_kept(&mut self, id: u64, kept: bool) {
        if kept {
            // The reload can read a file that this command did not write.
            self.context.invalidate();
            self.reload(id, Collection::reload);
        }
    }

    // Reads the disk again with `read` for command `id`. What is held for a row that comes back
    // under another spelling goes to the new row; secrets whose file went are told once.
    fn reload(&mut self, id: u64, read: impl FnOnce(&mut Collection) -> Vec<Change>) {
        let waiting = self.waiting_named();
        let changes = read(&mut self.collection);
        self.take_in(id, &changes, waiting);
    }

    // Records what was read from the disk. `waiting` is `waiting_named` from before the read.
    fn take_in(&mut self, id: u64, changes: &[Change], waiting: Vec<(String, Target, SecretRef)>) {
        self.absorb(changes);
        self.follow_respelled();
        self.tell_lost(id, waiting);
    }

    // `waiting` with the shown name of each item, which goes with its row.
    fn waiting_named(&self) -> Vec<(String, Target, SecretRef)> {
        (self.waiting().into_iter())
            .map(|(target, secret)| (self.shown_name(&target), target, secret))
            .collect()
    }

    fn follow_respelled(&mut self) {
        let held: HashSet<&Target> = (self.held_env.keys().map(|(t, _)| t))
            .chain(self.held_dotenv.keys().map(|(t, _)| t))
            .chain(self.stale.keys())
            .collect();
        let moves: HashMap<Target, Target> = (held.into_iter())
            .filter_map(|old| Some((old.clone(), self.respelled(old)?)))
            .collect();
        if !moves.is_empty() {
            self.rekey_held(|t| moves.get(&t).cloned().unwrap_or(t));
            self.context.invalidate();
        }
    }

    // The row that has the file of `target`, which has no row itself, under another case. Only
    // where the old name still leads to that file: elsewhere it is another file.
    fn respelled(&self, target: &Target) -> Option<Target> {
        if !self.is_gone(target) {
            return None;
        }
        let root = self.collection.root();
        let old = self.place(target);
        let real = old.canonicalize().ok()?;
        let real = real.strip_prefix(root.canonicalize().ok()?).ok()?;
        let lower = |path: &Path| path.to_string_lossy().to_lowercase();
        if lower(real) != lower(old.strip_prefix(root).ok()?) {
            return None;
        }
        let item = self.collection.item_path(&root.join(real))?;
        let new = match target {
            Target::Request(_) => Target::Request(item),
            Target::Folder(_) => Target::Folder(item.parent()?),
            Target::Environment(_) => Target::Environment(file_stem(real)?),
            Target::Collection => return None,
        };
        (!self.is_gone(&new)).then_some(new)
    }

    // Where the file of `target` is by its name, whether or not the collection has it.
    fn place(&self, target: &Target) -> PathBuf {
        let root = self.collection.root();
        match target {
            Target::Request(path) => path.to_path(root),
            Target::Folder(path) => path.to_path(root).join("folder.yml"),
            Target::Collection => self.collection.file().path().to_path_buf(),
            Target::Environment(name) => root.join("environments").join(format!("{name}.yml")),
        }
    }

    // One warning for the secrets in `waiting`, each with the shown name of its item, that a
    // reload left without a file to save.
    fn tell_lost(&mut self, id: u64, waiting: Vec<(String, Target, SecretRef)>) {
        let mut texts = Vec::new();
        for (item, target, secret) in waiting {
            let held = match &secret {
                SecretRef::Environment { name, .. } => {
                    (self.held_env).contains_key(&(target.clone(), name.clone()))
                }
                SecretRef::Dotenv(name) => {
                    (self.held_dotenv).contains_key(&(target.clone(), name.clone()))
                }
            };
            if !held || !self.is_gone(&target) {
                continue;
            }
            // A request of a kind the app does not open still loads.
            let loads = matches!(target, Target::Request(_)) && self.file_path(&target).is_ok();
            let why = match self.place(&target).exists() {
                _ if loads => "is no longer a request the app can open",
                true => "no longer loads",
                false => "is gone",
            };
            texts.push(match secret {
                SecretRef::Environment { env, name } => {
                    let place = match self.collection.environment(&env) {
                        Some(_) => env.as_str(),
                        None => "another environment",
                    };
                    format!(
                        "The secret {name} was not kept in the {env} environment, and the file of \
                         \"{item}\" {why}. Enter the value in {place} to keep it."
                    )
                }
                SecretRef::Dotenv(name) => format!(
                    "The secret for {name} was not stored in .env, and the file of \"{item}\" \
                     {why}. Enter {name} in .env to keep it."
                ),
            });
        }
        if !texts.is_empty() {
            texts.sort();
            let kind = NoticeKind::Warnings(texts);
            self.notices.push(Notice { command: id, kind });
        }
    }

    // The first write of the collection file that holds the link the person typed is their say
    // for its address, which the workspace keeps for later sessions. Later writes say nothing,
    // so an answer removed or changed since stands. Loopback links need no say.
    fn note_saved_link(&mut self, id: u64, target: &Target, written: bool) {
        if !written || !matches!(target, Target::Collection) {
            return;
        }
        let source = self.collection.file().contract().source;
        if source.is_none() || source.as_deref() != self.contracts.typed() {
            return;
        }
        if !self.contracts.first_write() {
            return;
        }
        // The setting's source is classified as a load would, so a path never names a host.
        let Some(SpecLocation::Link(link)) = Contract::source(&self.collection) else {
            return;
        };
        let Some(origin) = apinata_core::DescriptionOrigin::of(&link)
            .filter(|o| !crate::contract_load::is_loopback_host(o.host()))
        else {
            return;
        };
        let kind = NoticeKind::ContractLinkSaved { origin };
        self.notices.push(Notice { command: id, kind });
    }

    /// Every write of an environment draft (Save, Overwrite, autosave, Save All) is refused
    /// when it would write two secrets of one name the file does not already hold as they are.
    fn refuse_colliding_secrets(&self, target: &Target) -> Result<(), NoticeKind> {
        let Target::Environment(name) = target else {
            return Ok(());
        };
        let Some(env) = self.collection.environment(name) else {
            return Ok(());
        };
        let draft = env_table::secret_records(&env.variables());
        let saved = (self.collection.try_saved_variables(name))
            .map(|vars| env_table::secret_records(&vars))
            .unwrap_or_default();
        if env_table::writes_colliding_secrets(&draft, &saved) {
            return Err(failed(target, env_table::DUPLICATE_SECRET_NAMES));
        }
        Ok(())
    }

    /// The secret names of an environment target's file on disk, read just before a save so
    /// no draft, reload or revert can make them stale; other targets have none.
    fn saved_secrets(&self, target: &Target) -> Vec<String> {
        match target {
            Target::Environment(name) => self.collection.saved_secret_names(name),
            _ => Vec::new(),
        }
    }

    /// Moves each renamed secret in order. A store that answers unavailable will refuse the
    /// rest too, so they come back untried instead of each prompting or timing out again.
    fn move_secret_renames(&self, moves: &[(SecretName, SecretName)]) -> Vec<Result<(), String>> {
        let mut stopped = false;
        moves
            .iter()
            .map(|(from, to)| {
                if stopped {
                    return Err(NOT_TRIED.to_owned());
                }
                let moved = self.collection.move_renamed_secret(from, to, &*self.store);
                if let Err(EnvError::RenameNotMoved { error, .. }) = &moved {
                    stopped = matches!(**error, SecretError::Unavailable { .. });
                }
                moved.map_err(|e| e.to_string())
            })
            .collect()
    }

    // The stored secrets of environments with no file, grouped by environment.
    fn fileless_groups(&self, store: &dyn SecretStore) -> Result<Vec<FilelessGroup>, String> {
        let report = self.collection.all_orphaned_secrets(store);
        report
            .map(|r| fileless_groups(&r))
            .map_err(|e| e.to_string())
    }

    /// After a successful save, delete the stored values of names that were secret on disk
    /// before it and are not after it; a value that a name still secret shares stays. A save that
    /// wrote nothing, or a file that cannot be read back, deletes nothing. Failed deletes are one
    /// `Warnings` notice; the save stands.
    fn drop_orphaned_secrets(&mut self, id: u64, target: &Target, before: &[String]) {
        let Target::Environment(env) = target else {
            return;
        };
        let Some(after) = self.collection.try_saved_secret_names(env) else {
            return;
        };
        let gone: Vec<String> = (before.iter().filter(|v| !after.contains(v)))
            .cloned()
            .collect();
        let warnings =
            (self.collection).delete_undeclared_secrets(env, &gone, &after, &*self.store);
        if !warnings.is_empty() {
            let kind = NoticeKind::Warnings(display(&warnings));
            self.notices.push(Notice { command: id, kind });
        }
    }

    /// After a save, revert or overwrite: the draft and the disk agree again on success.
    fn settled(&mut self, target: &Target, ok: bool) {
        // A revert writes nothing, but counting it costs at most one needless mock rebuild.
        if ok {
            self.save_seq += 1;
        }
        if ok {
            self.changed.remove(target);
        }
        self.cache.touch(target);
    }

    fn discard_stale(&mut self, target: &Target) {
        if self.stale.contains_key(target) {
            Arc::make_mut(&mut self.stale).remove(target);
        }
    }

    /// Record what a reload replaced, stamped with the first snapshot that will show it, and
    /// update the changed-on-disk marks.
    fn absorb(&mut self, changes: &[Change]) {
        let at = self.seq + 1;
        for change in changes {
            if change.item == ItemKind::DotEnv {
                self.dotenv_seq += 1;
                self.dotenv_stored_stale = true;
            }
            let Some(what) = self.reloaded(change) else {
                continue;
            };
            // Conflicts and restores are drafts under a banner, which owns their typing.
            if let Reloaded::Item(Target::Environment(name)) = &what
                && matches!(
                    change.kind,
                    ChangeKind::Modified | ChangeKind::Added | ChangeKind::Removed
                )
            {
                self.env_reloads.insert(name.clone(), at);
            }
            match &what {
                Reloaded::Item(target) => match change.kind {
                    ChangeKind::Conflict if self.disk_state(target) == Some(DiskState::Present) => {
                        self.changed.insert(target.clone());
                    }
                    ChangeKind::SeqOnly | ChangeKind::Added => {}
                    _ => {
                        self.changed.remove(target);
                    }
                },
                // A directory that went or came back reports its own state for what it holds.
                Reloaded::Subtree(dir) => self.changed.retain(|t| match t {
                    Target::Request(p) | Target::Folder(p) => !is_within(p, dir),
                    _ => true,
                }),
            }
            if matches!(
                change.kind,
                ChangeKind::Modified | ChangeKind::Conflict | ChangeKind::Removed
            ) {
                if let Reloaded::Item(target) = &what {
                    self.reloads.insert(target.clone(), at);
                }
                self.ledger.record(what, at);
            }
        }
        self.cache.touch_all();
    }

    /// The staleness key of a change; `None` for `.env` and paths outside the tree.
    fn reloaded(&self, change: &Change) -> Option<Reloaded> {
        let path = &change.path;
        let item = || self.collection.item_path(path);
        let what = match change.item {
            ItemKind::Request | ItemKind::Opaque => Reloaded::Item(Target::Request(item()?)),
            ItemKind::Folder if path.file_name().is_some_and(|n| n == "folder.yml") => {
                Reloaded::Item(Target::Folder(item()?.parent()?))
            }
            ItemKind::Folder => Reloaded::Subtree(item()?),
            ItemKind::Collection => Reloaded::Item(Target::Collection),
            ItemKind::Environment => Reloaded::Item(Target::Environment(file_stem(path)?)),
            _ => return None,
        };
        Some(what)
    }

    /// What the disk holds for `target`'s document; an opaque file is present while it exists.
    fn disk_state(&self, target: &Target) -> Option<DiskState> {
        let c = &self.collection;
        match target {
            Target::Request(p) => c.request(p).map(|r| r.disk_state()).or_else(|| {
                c.opaque_item(p).map(|o| match o.path().exists() {
                    true => DiskState::Present,
                    false => DiskState::Removed,
                })
            }),
            Target::Folder(p) => c.folder(p)?.file().map(|f| f.disk_state()),
            Target::Collection => Some(c.file().disk_state()),
            Target::Environment(name) => c.environment(name).map(|e| e.disk_state()),
        }
    }

    /// The file behind `target`, which core's conflict operations address by path.
    fn file_path(&self, target: &Target) -> Result<PathBuf, NoticeKind> {
        let c = &self.collection;
        let path = match target {
            Target::Request(path) => c
                .request(path)
                .map(|r| r.path().to_path_buf())
                .or_else(|| c.opaque_item(path).map(|o| o.path().to_path_buf())),
            Target::Folder(path) => c.folder(path).map(|f| f.path().join("folder.yml")),
            Target::Collection => Some(c.file().path().to_path_buf()),
            Target::Environment(name) => c.environment(name).map(|e| e.path().to_path_buf()),
        };
        path.ok_or_else(|| NoticeKind::NotFound(target.clone()))
    }
}

// The entries of `map` under the keys `rekey` gives, those that keep theirs last.
fn own_last<K: Clone + PartialEq, V>(
    map: HashMap<K, V>,
    rekey: impl Fn(K) -> K,
) -> impl Iterator<Item = (K, V)> {
    let mut entries: Vec<(bool, K, V)> = (map.into_iter())
        .map(|(old, value)| {
            let new = rekey(old.clone());
            (new == old, new, value)
        })
        .collect();
    entries.sort_by_key(|(own, ..)| *own);
    entries.into_iter().map(|(_, key, value)| (key, value))
}

// Whether `text` holds `{{name}}`.
fn refers_to(text: &str, name: &str) -> bool {
    text.contains(&format!("{{{{{name}}}}}"))
}

/// A secret held for an environment until its draft is saved.
#[derive(Clone)]
struct HeldEnv {
    environment: String,
    value: String,
    source: String,
    /// Whether a save already tried to store it, after which undo no longer returns it.
    tried: bool,
    /// Whether a save has already said that nothing refers to it.
    told: bool,
}

/// A `.env` write done ahead of a save: the names it wrote, the files before it, and its
/// warnings.
struct HeldWrite {
    names: BTreeSet<String>,
    backup: apinata_core::DotenvBackup,
    written: apinata_core::DotenvBackup,
    warnings: Vec<String>,
}

/// Where a secret held by `target` ranks in the draft context of `item` (None: collection-wide
/// settings), higher overriding lower; None when it does not apply there. Only `item` and
/// what it inherits from count, never what it contains, so planning a folder sends no
/// request's unsaved value.
fn held_rank(target: &Target, item: Option<&ItemPath>) -> Option<usize> {
    let depth = |p: &ItemPath| p.as_str().split('/').count();
    match (target, item) {
        (Target::Collection, _) => Some(0),
        (Target::Folder(p) | Target::Request(p), Some(item)) if is_within(item, p) => {
            Some(depth(p) * 2 + usize::from(matches!(target, Target::Request(_))))
        }
        _ => None,
    }
}

/// `values` with the held secret values added, longest first and without repeats, as
/// `VarContext::secret_values` orders its own.
fn with_held_values(mut values: Vec<String>, held: Vec<String>) -> Vec<String> {
    values.extend(held.into_iter().filter(|v| v.chars().count() >= 4));
    values.sort_by(|a, b| {
        b.chars()
            .count()
            .cmp(&a.chars().count())
            .then_with(|| a.cmp(b))
    });
    values.dedup();
    values
}

// The snapshot of `network` as `ctx` resolves it, or as written when no context can be built.
fn network_snapshot(
    network: &apinata_core::CollectionNetwork,
    ctx: Option<&apinata_core::VarContext>,
    salt: &str,
) -> apinata_core::NetworkSnapshot {
    match ctx {
        Some(ctx) => apinata_core::NetworkSnapshot::resolve(network, ctx, salt),
        None => apinata_core::NetworkSnapshot::from_network(network, salt),
    }
}

/// Whether `command` may change what the variable context holds: anything but a request's
/// own edits, imports and conflict actions, held-edit discards, plans, variable reads,
/// secret-value lists, mock sources, reveals and orphan lists and removals.
fn shapes_context(command: &Command) -> bool {
    match command {
        Command::Edit { target, .. }
        | Command::Save(target)
        | Command::Revert(target)
        | Command::Overwrite(target) => !matches!(target, Target::Request(_)),
        Command::DiscardStale(_)
        | Command::Plan { .. }
        | Command::WsPrepare { .. }
        | Command::SioPrepare { .. }
        | Command::McpPrepare { .. }
        | Command::GrpcPrepare { .. }
        | Command::PlanSaved { .. }
        | Command::PlanSavedItems { .. }
        | Command::FileTexts { .. }
        | Command::Variables { .. }
        | Command::UndefinedVariables { .. }
        | Command::SecretValues { .. }
        | Command::MockSource { .. }
        | Command::Search { .. }
        | Command::CopyOut { .. }
        | Command::ConvertPreview { .. }
        | Command::RevealSecret { .. }
        | Command::StoredSecret { .. }
        | Command::OrphanedSecrets { .. }
        | Command::RemoveOrphanedSecrets { .. }
        | Command::FilelessSecrets { .. }
        | Command::RemoveFilelessSecrets { .. }
        | Command::FindSecretRenames { .. }
        | Command::FinishReentered { .. }
        | Command::Contract { .. }
        | Command::ContractLoaded { .. }
        | Command::ContractRetry
        | Command::ContractAnswerRemoved(_)
        | Command::Network(_)
        | Command::ApplyImport { .. } => false,
        _ => true,
    }
}

/// Whether core reports no change of the files it holds after `command`: an edit, a plain
/// question, or a reload, which tells of the secrets it loses itself.
fn finds_nothing(command: &Command) -> bool {
    matches!(
        command,
        Command::Edit { .. }
            | Command::Reload(_)
            | Command::ReloadAll
            | Command::Plan { .. }
            | Command::WsPrepare { .. }
            | Command::SioPrepare { .. }
            | Command::McpPrepare { .. }
            | Command::GrpcPrepare { .. }
            | Command::PlanSaved { .. }
            | Command::PlanSavedItems { .. }
            | Command::Variables { .. }
            | Command::UndefinedVariables { .. }
            | Command::SecretValues { .. }
            | Command::MockSource { .. }
            | Command::FileTexts { .. }
            | Command::ReadRaw { .. }
            | Command::Search { .. }
            | Command::CopyOut { .. }
            | Command::ConvertPreview { .. }
            | Command::UpdateInfo { .. }
            | Command::RecordedSpec { .. }
            | Command::UpdateFolders { .. }
            | Command::Contract { .. }
            | Command::RevealSecret { .. }
            | Command::StoredSecret { .. }
            | Command::OrphanedSecrets { .. }
            | Command::FilelessSecrets { .. }
            | Command::FindSecretRenames { .. }
    )
}

const NOT_TRIED: &str = "not tried: the secret store is unavailable";
const NO_BASELINE: &str = "Not imported from a spec, so it cannot be updated";
const TRASH_UNAVAILABLE: &str = "The trash is not available, so nothing was removed. Turn off removing missing requests, or fix the system trash.";
const UNSAVED_UPDATE: &str = "Save or discard your unsaved edits in this collection first";

fn update_options(
    prune: bool,
    folder: Option<ItemPath>,
    take: Vec<ItemPath>,
    store: &Arc<dyn SecretStore>,
) -> UpdateOptions {
    let mut options = UpdateOptions::default();
    options.secrets = Some(Arc::clone(store));
    options.prune = prune;
    options.folder = folder;
    options.take_spec = take.into_iter().map(TakeSpec::request).collect();
    // The app undoes a removal in session, from the tickets its notices carry.
    options.undo_in_session = true;
    options
}

/// Whether the spec imported into `folder` (the root for `None`) can be updated.
fn has_baseline(c: &Collection, folder: Option<&ItemPath>) -> bool {
    can_update(c, folder.unwrap_or(&ItemPath::root()))
}

/// Whether any request or folder file under `folder` has edits not yet saved.
fn folder_unsaved(folder: &apinata_core::Folder) -> bool {
    folder.requests().iter().any(|r| r.is_dirty())
        || folder.file().is_some_and(|f| f.is_dirty())
        || folder.folders().iter().any(folder_unsaved)
}

/// Every document file under `folder`: its requests and folder files, depth first.
fn documents(folder: &apinata_core::Folder) -> Vec<PathBuf> {
    let requests = folder.requests().iter().map(|r| r.path().to_path_buf());
    let own = folder.file().map(|f| f.path().to_path_buf());
    let nested = folder.folders().iter().flat_map(documents);
    requests.chain(nested).chain(own).collect()
}

/// Each warning's message, for one `Warnings` notice.
fn display(warnings: &[impl std::fmt::Display]) -> Vec<String> {
    warnings.iter().map(ToString::to_string).collect()
}

/// The name of the environment in the file at `path`, as core makes it.
fn file_stem(path: &Path) -> Option<String> {
    Some(path.file_stem()?.to_string_lossy().into_owned())
}

/// Why a delete failed: a core tree error, kept typed so a renumber failure can be told apart,
/// or the text of a draft revert failure.
enum DeleteFailure {
    Tree(TreeError),
    Text(String),
}

fn failed(target: &Target, error: impl std::fmt::Display) -> NoticeKind {
    NoticeKind::Failed {
        target: Some(target.clone()),
        message: error.to_string(),
        row: None,
    }
}

/// `failed` for a refused edit, carrying the header row core named as typed data.
fn edit_failed(target: &Target, error: apinata_core::EditError) -> NoticeKind {
    let row = match &error {
        apinata_core::EditError::InvalidHeaderName { row } => Some(*row),
        _ => None,
    };
    NoticeKind::Failed {
        target: Some(target.clone()),
        message: error.to_string(),
        row,
    }
}

/// Strips the collection `root` and its separator from every path in `text`, so a toast names a
/// file relative to the collection. Matches the root as given and in its canonical form (a
/// symlinked root), with either `/` or `\` as the separator.
pub fn relative_to_root(text: &str, root: &Path) -> String {
    let mut roots = vec![root.display().to_string()];
    if let Ok(real) = root.canonicalize() {
        roots.push(real.display().to_string());
    }
    let mut out = text.to_owned();
    for root in roots {
        let root = root.trim_end_matches(['/', '\\']);
        if root.is_empty() {
            continue;
        }
        let spellings = [
            root.to_owned(),
            root.replace('/', "\\"),
            root.replace('\\', "/"),
        ];
        for spelling in spellings {
            for separator in ['/', '\\'] {
                out = out.replace(&format!("{spelling}{separator}"), "");
            }
        }
    }
    out
}
