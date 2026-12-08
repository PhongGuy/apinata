//! A gRPC tab's schema: compiled from the collection's proto files on the app's tokio runtime,
//! cached in memory and stamped with the inputs it was loaded from, so an edit marks it stale.

use std::path::Path;

use apinata_core::{
    GrpcMethodType, GrpcSchema, GrpcService, ItemPath, RequestFile, SchemaSource, VarContext,
};
use gpui_kit::{AsyncApp, Context, Entity, Task, WeakEntity};

use crate::command::{Command, GrpcPrepared};
use crate::settings;
use crate::snapshot::CollectionSnapshot;
use crate::tokio_bridge;
use crate::workspace::Workspace;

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
    /// The inputs the Loaded schema came from.
    stamp: Option<SchemaInputs>,
    attempt: u64,
    loading: Option<Task<()>>,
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
        }
    }

    /// Loads from the source the item names, stamping the result with `inputs`, which also
    /// become the model's current inputs. False, doing nothing, while Loading or for a
    /// reflection item.
    pub fn load(
        &mut self,
        root: &Path,
        item: ItemPath,
        inputs: SchemaInputs,
        cx: &mut Context<Self>,
    ) -> bool {
        if self.is_loading() || inputs.proto_path.is_none() {
            return false;
        }
        self.attempt += 1;
        let attempt = self.attempt;
        self.inputs = Some(inputs.clone());
        self.state = SchemaState::Loading;
        cx.notify();
        if !tokio_bridge::is_running(cx) {
            let failure = Err("the HTTP client is not ready".to_owned());
            self.finish_load(attempt, failure, cx);
            return true;
        }
        let root = root.to_path_buf();
        self.loading = Some(cx.spawn(async move |this, cx| {
            let Some(result) = compile(&this, &root, item, cx).await else {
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
    /// of proto path or import paths. Never reflects.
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
                self.drop_load();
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
        if let SchemaState::Loaded { stale, .. } = &mut self.state {
            let now = self.stamp.as_ref().is_none_or(|s| {
                s.proto_path != inputs.proto_path || s.import_paths != inputs.import_paths
            });
            if *stale != now {
                *stale = now;
                cx.notify();
            }
        }
    }

    /// The schema as it stands.
    pub fn state(&self) -> &SchemaState {
        &self.state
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
        self.attempt += 1;
        if self.is_loading() {
            self.state = SchemaState::None;
        }
    }

    /// Applies attempt `attempt`'s result, unless a later attempt or a drop replaced it.
    fn finish_load(
        &mut self,
        attempt: u64,
        result: Result<Option<(GrpcSchema, SchemaOrigin, SchemaInputs)>, String>,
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
                let stale = self.inputs.as_ref().is_some_and(|now| {
                    now.proto_path != stamp.proto_path || now.import_paths != stamp.import_paths
                });
                self.stamp = Some(stamp);
                SchemaState::Loaded {
                    schema,
                    origin,
                    stale,
                }
            }
            // The draft turned to reflection before the compile began.
            Ok(None) => SchemaState::None,
            Err(message) => SchemaState::Failed { message },
        };
        cx.notify();
    }
}

/// Compiles `item`'s proto schema from its current draft; `Ok(None)` when the draft names no
/// proto file. The outer `None` means the model went away.
async fn compile(
    this: &WeakEntity<GrpcModel>,
    root: &Path,
    item: ItemPath,
    cx: &mut AsyncApp,
) -> Option<Result<Option<(GrpcSchema, SchemaOrigin)>, String>> {
    let prepared = match prepare(this, root, item, cx).await? {
        Ok(prepared) => prepared,
        Err(message) => return Some(Err(message)),
    };
    // File access comes from the app's settings, so the source is built here, not in the actor.
    let (file, source) = match this
        .update(cx, |_, cx| {
            source_of(
                &prepared,
                &settings::with_send_settings(&prepared.context, cx),
            )
        })
        .ok()?
    {
        Ok(built) => built,
        Err(message) => return Some(Err(message)),
    };
    let origin = SchemaOrigin::Protos {
        file: file.grpc_proto_path().unwrap_or_default(),
    };
    let work = cx.update(|cx| {
        tokio_bridge::spawn(cx, async move { GrpcSchema::from_protos(&source).await })
    });
    Some(match work.await {
        Ok(Some(Ok(schema))) => Ok(Some((schema, origin))),
        Ok(Some(Err(e))) => Err(e.to_string()),
        Ok(None) => Ok(None),
        Err(e) => Err(e.to_string()),
    })
}

/// The draft and the schema source it names under `context`.
fn source_of(
    prepared: &GrpcPrepared,
    context: &VarContext,
) -> Result<(RequestFile, SchemaSource), String> {
    let source = SchemaSource::for_item_with(&prepared.file, &prepared.protobuf, context)
        .map_err(|e| e.to_string())?;
    Ok((prepared.file.clone(), source))
}

/// Asks the collection's actor for `item`'s current draft, variables and proto settings. The
/// outer `None` means the model went away.
async fn prepare(
    this: &WeakEntity<GrpcModel>,
    root: &Path,
    item: ItemPath,
    cx: &mut AsyncApp,
) -> Option<Result<GrpcPrepared, String>> {
    let (reply, answer) = async_channel::bounded(1);
    let sent = this
        .update(cx, |m, cx| {
            m.workspace.update(cx, |w, cx| {
                w.send(root, Command::GrpcPrepare { item, reply }, cx)
            })
        })
        .ok()?;
    if sent.is_none() {
        return Some(Err("the collection is not open".into()));
    }
    Some(match answer.recv().await {
        Ok(result) => result,
        Err(_) => Err("the collection was closed".into()),
    })
}
