//! A gRPC tab's schema: compiled from the collection's proto files, or reflected from the server
//! on request, on the app's tokio runtime; cached in memory and stamped with the inputs it was
//! loaded from, so an edit marks it stale.

use std::path::Path;

use apinata_core::{
    CancelHandle, GrpcMethodType, GrpcSchema, GrpcSchemaError, GrpcService, ItemPath, SchemaSource,
    SecretMask, Warning, prepare_grpc_connection, unsent_hidden_warnings,
};
use gpui_kit::{AsyncApp, Context, Entity, Task, WeakEntity};

use crate::command::{Command, GrpcPrepared};
use crate::executor;
use crate::oauth2_signin;
use crate::settings;
use crate::snapshot::CollectionSnapshot;
use crate::tokio_bridge;
use crate::workspace::Workspace;

/// Why a reflection in flight was dropped.
pub const URL_CHANGED: &str = "The URL or environment changed while reflecting; reflect again.";

/// What a schema is loaded from, compared against a loaded schema's stamp.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SchemaInputs {
    /// The item's raw URL.
    pub url: String,
    /// The selected environment.
    pub environment: Option<String>,
    /// The item's proto file; None for reflection.
    pub proto_path: Option<String>,
    /// Enabled, non-blank import paths in file order.
    pub import_paths: Vec<String>,
}

impl SchemaInputs {
    /// The inputs of the gRPC item at `item`; None when it is absent or not gRPC.
    pub fn of(snapshot: &CollectionSnapshot, item: &ItemPath) -> Option<SchemaInputs> {
        let request = snapshot.content.requests.get(item)?;
        let grpc = request.grpc.as_ref()?;
        let import_paths = snapshot
            .content
            .collection
            .protobuf
            .iter()
            .flat_map(|p| &p.import_paths)
            .filter(|i| i.enabled && !i.path.trim().is_empty())
            .map(|i| i.path.clone())
            .collect();
        Some(SchemaInputs {
            url: request.url.clone(),
            environment: snapshot.selected_environment.clone(),
            proto_path: grpc.proto_path.clone(),
            import_paths,
        })
    }
}

/// Where a loaded schema came from.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SchemaOrigin {
    /// Server reflection at this URL.
    Reflection {
        /// The URL reflected.
        url: String,
    },
    /// The collection's proto files, entered at this file.
    Protos {
        /// The item's proto file, relative to the collection root.
        file: String,
    },
}

/// The schema a tab holds.
#[derive(Clone)]
pub enum SchemaState {
    /// Nothing loaded.
    None,
    /// A load is running.
    Loading,
    /// A schema, and whether the item's inputs moved since it loaded.
    Loaded {
        /// The services and messages.
        schema: GrpcSchema,
        /// Where it came from.
        origin: SchemaOrigin,
        /// Whether the inputs differ from the ones it was loaded from.
        stale: bool,
    },
    /// The load failed with this message.
    Failed {
        /// What went wrong, for display.
        message: String,
    },
}

// The schema has no Debug of its own, so a loaded state shows its service names.
impl std::fmt::Debug for SchemaState {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            SchemaState::None => f.write_str("None"),
            SchemaState::Loading => f.write_str("Loading"),
            SchemaState::Loaded {
                schema,
                origin,
                stale,
            } => {
                let services: Vec<String> = schema.services().into_iter().map(|s| s.name).collect();
                f.debug_struct("Loaded")
                    .field("services", &services)
                    .field("origin", origin)
                    .field("stale", stale)
                    .finish()
            }
            SchemaState::Failed { message } => {
                f.debug_struct("Failed").field("message", message).finish()
            }
        }
    }
}

/// One tab's schema and the load behind it. Dropping the model cancels a running load.
pub struct GrpcModel {
    workspace: Entity<Workspace>,
    state: SchemaState,
    /// The item's inputs as last noted or loaded.
    inputs: Option<SchemaInputs>,
    /// The inputs the Loaded schema, or the running load, came from.
    stamp: Option<SchemaInputs>,
    attempt: u64,
    loading: Option<Task<()>>,
    /// Sends waiting on the running load; dropping them tells each the load was cancelled.
    waiters: Vec<async_channel::Sender<Result<GrpcSchema, String>>>,
    /// The whole error behind a Failed state's short line, when the line is a summary.
    detail: Option<String>,
    /// The warnings of the request a Failed load was for, as displayed.
    warnings: Vec<String>,
}

/// A failed load: the line to show, when that line summarises it the whole masked error, and
/// what the request it was for warns of.
struct LoadFailure {
    message: String,
    detail: Option<String>,
    warnings: Vec<Warning>,
}

impl From<String> for LoadFailure {
    fn from(message: String) -> LoadFailure {
        LoadFailure {
            message,
            detail: None,
            warnings: Vec::new(),
        }
    }
}

impl LoadFailure {
    /// `e` masked: a server that could not be reached becomes its short line, the rest as is.
    fn of(e: &GrpcSchemaError, mask: &SecretMask) -> LoadFailure {
        let full = mask.redact(&e.to_string());
        match e.reach_failure() {
            Some(reach) => LoadFailure {
                message: mask.redact(&reach.to_string()),
                detail: Some(full),
                warnings: Vec::new(),
            },
            None => full.into(),
        }
    }

    /// The failure with `warnings` as those of the request the load was for.
    fn warned(mut self, warnings: Vec<Warning>) -> LoadFailure {
        self.warnings = warnings;
        self
    }
}

impl GrpcModel {
    /// An empty model for a tab in `workspace`.
    pub fn new(workspace: Entity<Workspace>) -> GrpcModel {
        GrpcModel {
            workspace,
            state: SchemaState::None,
            inputs: None,
            stamp: None,
            attempt: 0,
            loading: None,
            waiters: Vec::new(),
            detail: None,
            warnings: Vec::new(),
        }
    }

    /// The schema to call `item` with: at once when one is Loaded and not stale for `inputs`;
    /// otherwise it loads (reflecting when the item names no proto file) or joins the running
    /// load, and resolves when that load lands; a proto reload hands it the new load instead.
    /// Err carries the masked load failure, or "the schema load was cancelled" when the load is
    /// dropped.
    pub fn schema_for_send(
        &mut self,
        root: &Path,
        item: ItemPath,
        inputs: SchemaInputs,
        cx: &mut Context<Self>,
    ) -> Task<Result<GrpcSchema, String>> {
        if let (SchemaState::Loaded { schema, origin, .. }, Some(stamp)) =
            (&self.state, &self.stamp)
            && !is_stale(origin, stamp, &inputs)
        {
            return Task::ready(Ok(schema.clone()));
        }
        let (tx, rx) = async_channel::bounded(1);
        self.waiters.push(tx);
        if !self.is_loading() {
            self.load(root, item, inputs, cx);
        }
        cx.background_executor().spawn(async move {
            rx.recv()
                .await
                .unwrap_or_else(|_| Err("the schema load was cancelled".to_owned()))
        })
    }

    /// Loads from the source the item names, stamping the result with `inputs`, which also
    /// become the model's current inputs. An item with no proto path reflects, so only a
    /// request from the person calls this for one. False, doing nothing, while Loading.
    pub fn load(
        &mut self,
        root: &Path,
        item: ItemPath,
        inputs: SchemaInputs,
        cx: &mut Context<Self>,
    ) -> bool {
        if self.is_loading() {
            return false;
        }
        self.attempt += 1;
        let attempt = self.attempt;
        self.inputs = Some(inputs.clone());
        self.stamp = Some(inputs.clone());
        self.state = SchemaState::Loading;
        cx.notify();
        if !tokio_bridge::is_running(cx) {
            let failure = Err("the HTTP client is not ready".to_owned().into());
            self.finish_load(attempt, failure, cx);
            return true;
        }
        let root = root.to_path_buf();
        let workspace = self.workspace.downgrade();
        self.loading = Some(cx.spawn(async move |this, cx| {
            let reflect = inputs.proto_path.is_none();
            let Some(result) = fetch(&this, &workspace, &root, item, reflect, cx).await else {
                return;
            };
            let _ = this.update(cx, |m, cx| {
                let loaded =
                    result.map(|loaded| loaded.map(|(schema, origin)| (schema, origin, inputs)));
                m.finish_load(attempt, loaded, cx);
            });
        }));
        true
    }

    /// Records the item's current inputs; proto mode loads on the first ones and on a change
    /// of proto path or import paths. Never reflects; a URL or environment change drops a
    /// running reflection.
    pub fn note_inputs(
        &mut self,
        root: &Path,
        item: ItemPath,
        inputs: SchemaInputs,
        cx: &mut Context<Self>,
    ) {
        let previous = self.inputs.replace(inputs.clone());
        let sources_moved = previous.as_ref().is_none_or(|p| {
            p.proto_path != inputs.proto_path || p.import_paths != inputs.import_paths
        });
        if inputs.proto_path.is_some() {
            if sources_moved {
                // A send waiting on the old compile follows the person's new proto choice.
                let waiters = std::mem::take(&mut self.waiters);
                self.drop_load();
                self.waiters = waiters;
                self.load(root, item, inputs, cx);
                return;
            }
        } else if previous.is_some_and(|p| p.proto_path.is_some()) {
            // A proto schema, or one still compiling, must not stand in for reflection.
            self.drop_load();
            self.state = SchemaState::None;
            self.stamp = None;
            cx.notify();
            return;
        }
        let reflecting = self.stamp.as_ref().filter(|s| s.proto_path.is_none());
        if self.is_loading() && reflecting.is_some_and(|s| !same_target(s, &inputs)) {
            self.drop_load();
            self.state = SchemaState::Failed {
                message: URL_CHANGED.to_owned(),
            };
            self.detail = None;
            self.warnings.clear();
            cx.notify();
            return;
        }
        if let SchemaState::Loaded { origin, stale, .. } = &mut self.state {
            let now = self
                .stamp
                .as_ref()
                .is_none_or(|s| is_stale(origin, s, &inputs));
            if *stale != now {
                *stale = now;
                cx.notify();
            }
        }
    }

    /// Drops a load in flight; Loading becomes None.
    pub fn cancel_load(&mut self, cx: &mut Context<Self>) {
        self.drop_load();
        cx.notify();
    }

    /// The schema as it stands.
    pub fn state(&self) -> &SchemaState {
        &self.state
    }

    /// The whole masked error behind a Failed state whose message is a short summary.
    pub fn failure_detail(&self) -> Option<&str> {
        match self.state {
            SchemaState::Failed { .. } => self.detail.as_deref(),
            _ => None,
        }
    }

    /// The warnings of the request a Failed load was for, as displayed.
    pub fn warnings(&self) -> &[String] {
        match self.state {
            SchemaState::Failed { .. } => &self.warnings,
            _ => &[],
        }
    }

    /// Whether a load is running.
    pub fn is_loading(&self) -> bool {
        matches!(self.state, SchemaState::Loading)
    }

    /// The loaded schema's services; empty unless Loaded.
    pub fn services(&self) -> Vec<GrpcService> {
        self.schema().map(GrpcSchema::services).unwrap_or_default()
    }

    /// The kind of `rpc` (`/package.Service/Method`) in the loaded schema.
    pub fn method_kind(&self, rpc: &str) -> Option<GrpcMethodType> {
        self.schema()?.method_type(rpc)
    }

    /// An example JSON request message for `rpc` in the loaded schema.
    pub fn example_for(&self, rpc: &str) -> Option<String> {
        self.schema()?.example_json(rpc)
    }

    fn schema(&self) -> Option<&GrpcSchema> {
        match &self.state {
            SchemaState::Loaded { schema, .. } => Some(schema),
            _ => None,
        }
    }

    /// Cancels a running load, so its result never lands; the state leaves Loading for None.
    fn drop_load(&mut self) {
        self.loading = None;
        self.waiters.clear();
        self.attempt += 1;
        if self.is_loading() {
            self.state = SchemaState::None;
        }
    }

    /// Applies attempt `attempt`'s result, unless a later attempt or a drop replaced it.
    fn finish_load(
        &mut self,
        attempt: u64,
        result: Result<Option<(GrpcSchema, SchemaOrigin, SchemaInputs)>, LoadFailure>,
        cx: &mut Context<Self>,
    ) {
        if attempt != self.attempt {
            return;
        }
        // This runs inside the load task itself, so it is let finish rather than cancelled.
        if let Some(task) = self.loading.take() {
            task.detach();
        }
        self.state = match result {
            Ok(Some((schema, origin, stamp))) => {
                let stale = self
                    .inputs
                    .as_ref()
                    .is_some_and(|now| is_stale(&origin, &stamp, now));
                self.stamp = Some(stamp);
                SchemaState::Loaded {
                    schema,
                    origin,
                    stale,
                }
            }
            // A proto load whose draft turned to reflection before the compile began.
            Ok(None) => SchemaState::None,
            Err(failure) => {
                self.detail = failure.detail;
                self.warnings = crate::response_pane::warning_texts(&failure.warnings);
                SchemaState::Failed {
                    message: failure.message,
                }
            }
        };
        let outcome = match &self.state {
            SchemaState::Loaded { schema, .. } => Ok(schema.clone()),
            SchemaState::Failed { message } => Err(message.clone()),
            _ => Err("no schema was loaded".to_owned()),
        };
        for waiter in self.waiters.drain(..) {
            let _ = waiter.try_send(outcome.clone());
        }
        cx.notify();
    }
}

/// Whether `now` aims a reflection at a different server than `stamp`.
fn same_target(stamp: &SchemaInputs, now: &SchemaInputs) -> bool {
    stamp.url == now.url && stamp.environment == now.environment
}

/// Whether a schema from `origin`, loaded with `stamp`, no longer matches the item's `now`: a
/// proto schema follows its files, a reflected one its server and the absence of a proto path.
fn is_stale(origin: &SchemaOrigin, stamp: &SchemaInputs, now: &SchemaInputs) -> bool {
    match origin {
        SchemaOrigin::Protos { .. } => {
            stamp.proto_path != now.proto_path || stamp.import_paths != now.import_paths
        }
        SchemaOrigin::Reflection { .. } => {
            !same_target(stamp, now) || stamp.proto_path.is_some() != now.proto_path.is_some()
        }
    }
}

/// Loads `item`'s schema from its current draft: its proto files, or by reflection when it
/// names none and `reflect` allows it, else `Ok(None)`. The outer `None` means the model went away.
async fn fetch(
    this: &WeakEntity<GrpcModel>,
    workspace: &WeakEntity<Workspace>,
    root: &Path,
    item: ItemPath,
    reflect: bool,
    cx: &mut AsyncApp,
) -> Option<Result<Option<(GrpcSchema, SchemaOrigin)>, LoadFailure>> {
    let prepared = match prepare_draft(workspace, root, item, cx).await? {
        Ok(prepared) => prepared,
        Err(message) => return Some(Err(message.into())),
    };
    // File access and sign-in come from the app, so the source is built here, not in the actor.
    let (context, how, exec) = this
        .update(cx, |_, cx| {
            let context = settings::with_send_settings(&prepared.context, cx);
            let exec = executor::shared(cx).filter(|_| tokio_bridge::is_running(cx));
            (context, oauth2_signin::authorize_options(cx), exec)
        })
        .ok()?;
    let source = match SchemaSource::for_item_with(&prepared.file, &prepared.protobuf, &context) {
        Ok(source) => source,
        Err(e) => {
            #[expect(clippy::disallowed_methods, reason = "on the UI thread until #1758")]
            let hidden = prepare_grpc_connection(&prepared.file, &context)
                .map(|t| t.hidden_values())
                .unwrap_or_default();
            return Some(Err(SecretMask::new(&hidden).redact(&e.to_string()).into()));
        }
    };
    let file = prepared.file;
    let work = cx.update(|cx| {
        tokio_bridge::spawn(cx, async move {
            if let Some(compiled) = GrpcSchema::from_protos(&source).await {
                let origin = SchemaOrigin::Protos {
                    file: file.grpc_proto_path().unwrap_or_default(),
                };
                return compiled
                    .map(|s| Some((s, origin)))
                    .map_err(|e| e.to_string().into());
            }
            if !reflect {
                return Ok(None);
            }
            let Some(exec) = exec else {
                return Err("the HTTP client is not ready".to_owned().into());
            };
            // Reflection carries the token, so it is made ready first; a proto compile never signs in.
            let cancel = CancelHandle::new();
            if let Err(e) = exec.prepare_auth(&file, &context, &how, &cancel).await {
                #[expect(clippy::disallowed_methods, reason = "runs on the tokio runtime")]
                let hidden = prepare_grpc_connection(&file, &context)
                    .map(|t| t.hidden_values())
                    .unwrap_or_default();
                let failure: LoadFailure = SecretMask::new(&hidden).redact(&e.to_string()).into();
                // Nothing was sent, so only the request's hidden characters are true of it.
                #[expect(clippy::disallowed_methods, reason = "runs on the tokio runtime")]
                let unsent = unsent_hidden_warnings(&file, &context);
                return Err(failure.warned(unsent));
            }
            #[expect(clippy::disallowed_methods, reason = "runs on the tokio runtime")]
            let target = prepare_grpc_connection(&file, &context)
                .map_err(|e| crate::response_pane::resolve_line(&e))?;
            let mask = SecretMask::new(&target.hidden_values());
            let url = target.url().to_owned();
            exec.grpc_schema(&target, source)
                .await
                .map(|s| Some((s, SchemaOrigin::Reflection { url })))
                .map_err(|e| LoadFailure::of(&e, &mask).warned(target.warnings()))
        })
    });
    Some(
        work.await
            .unwrap_or_else(|_| Err("the schema load stopped".to_owned().into())),
    )
}

/// Asks `workspace`'s actor for `item`'s current draft, variables and proto settings.
/// `None` when the app went away meanwhile.
pub(crate) async fn prepare_draft(
    workspace: &WeakEntity<Workspace>,
    root: &Path,
    item: ItemPath,
    cx: &mut AsyncApp,
) -> Option<Result<GrpcPrepared, String>> {
    let asked = workspace
        .update(cx, |w, cx| ask_draft(w, root, item, cx))
        .ok()?;
    Some(draft_answer(asked).await)
}

/// The reply to a draft request.
pub(crate) type DraftAnswer = Result<async_channel::Receiver<Result<GrpcPrepared, String>>, String>;

/// Queues the draft request at once, so the answer holds the draft as it stands now rather than
/// after later edits; [`draft_answer`] awaits it.
pub(crate) fn ask_draft(
    workspace: &mut Workspace,
    root: &Path,
    item: ItemPath,
    cx: &mut Context<Workspace>,
) -> DraftAnswer {
    let (reply, answer) = async_channel::bounded(1);
    match workspace.send(root, Command::GrpcPrepare { item, reply }, cx) {
        Some(_) => Ok(answer),
        None => Err("the collection is not open".into()),
    }
}

/// The draft a request from [`ask_draft`] was answered with.
pub(crate) async fn draft_answer(asked: DraftAnswer) -> Result<GrpcPrepared, String> {
    match asked?.recv().await {
        Ok(result) => result,
        Err(_) => Err("the collection was closed".into()),
    }
}
