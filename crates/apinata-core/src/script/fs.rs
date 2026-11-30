//! The `fs` module for scripts, answering only as far as the collection's grant reaches.

use std::path::Path;
use std::sync::Arc;

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use rquickjs::Function;
use serde_json::{Value, json};

use super::engine::Installer;
use super::fs_rules::{check_write_folder, relative_path};
use super::fs_scope::{Access, FsError, FsScope, Refused};
use super::host::HostState;
use super::{CapabilityRefusal, RefusalReason, ScriptCapability, ScriptFs, ScriptPhase};

const FS_JS: &str = include_str!("fs.js");

/// What one phase's `fs` calls reach: the scope, `None` when the root failed to open, so
/// every name is missing.
pub(crate) struct Grant {
    scope: Option<FsScope>,
}

/// Installs the `fs` layer of `require` for one phase under the grant `fs`. With no grant,
/// every `fs` name records a refusal and throws; other names pass to the earlier layers.
pub(crate) fn installer(state: Arc<HostState>, phase: ScriptPhase, fs: ScriptFs) -> Installer {
    Box::new(move |ctx| {
        let off = fs == ScriptFs::Off;
        let refusing = Arc::clone(&state);
        // Records the refusal before handing back the message, so a script that catches the
        // error cannot hide it from the result.
        let refuse = move || {
            refusing.refuse_capability(CapabilityRefusal::new(
                ScriptCapability::Files,
                phase,
                RefusalReason::NotGranted,
            ));
            "fs is not enabled for this collection".to_owned()
        };
        let grant = Arc::new(if off {
            Grant { scope: None }
        } else {
            grant(state.ctx.root(), &fs)
        });
        let state = Arc::clone(&state);
        let host = move |op: String, args: String| dispatch(&state, &grant, phase, &op, &args);
        let globals = ctx.globals();
        globals.set("__fsOff", off)?;
        globals.set("__fsRefuse", Function::new(ctx.clone(), refuse)?)?;
        globals.set("__fs", Function::new(ctx.clone(), host)?)?;
        ctx.eval::<(), _>(FS_JS)
    })
}

/// Opens the scope `fs` grants on `root`. The write folder is checked again here, since the
/// trust file it came from may have been edited by hand; one that fails leaves reads only,
/// so its first write is refused as read-only.
fn grant(root: &Path, fs: &ScriptFs) -> Grant {
    let access = match fs {
        ScriptFs::ReadWrite(folder) => check_write_folder(root, folder)
            .ok()
            .and_then(|()| relative_path(root, &folder.to_string_lossy()).ok())
            .map_or(Access::Read, Access::Write),
        _ => Access::Read,
    };
    Grant {
        scope: FsScope::open(root, access).ok(),
    }
}

/// Node's answer to an argument that is not a path string, naming what was passed instead.
fn not_a_path(name: &str, given: Option<&Value>) -> String {
    let received = match given {
        None => "undefined".to_owned(),
        Some(Value::Null) => "null".to_owned(),
        Some(Value::Array(_)) => "an instance of Array".to_owned(),
        Some(Value::Object(_)) => "an instance of Object".to_owned(),
        Some(v @ Value::Number(_)) => format!("type number ({v})"),
        Some(v @ Value::Bool(_)) => format!("type boolean ({v})"),
        Some(v) => format!("type string ({v})"),
    };
    format!(
        "The \"{name}\" argument must be of type string or an instance of Buffer or URL. Received {received}"
    )
}

/// Answers one `fs` call: `op` names it and `args` is its JSON argument array. The answer is
/// `{"v": value}`, `{"b": base64}` for file bytes, or `{"e": message, "code": code}`; a
/// refused call is recorded on `state` before it answers. Written bytes arrive as base64.
pub(crate) fn dispatch(
    state: &HostState,
    grant: &Grant,
    phase: ScriptPhase,
    op: &str,
    args: &str,
) -> String {
    let refuse = |reason| {
        state.refuse_capability(CapabilityRefusal::new(
            ScriptCapability::Files,
            phase,
            reason,
        ))
    };
    let args: Vec<Value> = serde_json::from_str(args).unwrap_or_default();
    let bad_arg = |name: &str, given: Option<&Value>| {
        json!({ "e": not_a_path(name, given), "code": "ERR_INVALID_ARG_TYPE" }).to_string()
    };
    let (first, second) = if op == "rename" {
        ("oldPath", "newPath")
    } else {
        ("path", "")
    };
    let Some(path) = args.first().and_then(Value::as_str) else {
        if op == "exists" {
            return json!({ "v": false }).to_string();
        }
        return bad_arg(first, args.first());
    };
    let to = args.get(1).and_then(Value::as_str);
    if op == "rename" && to.is_none() {
        return bad_arg(second, args.get(1));
    }
    let data = match op {
        "write" | "append" => {
            let given = args.get(1).and_then(Value::as_str).unwrap_or_default();
            match STANDARD.decode(given) {
                Ok(bytes) => bytes,
                Err(_) => return json!({ "e": "fs: written data is not base64" }).to_string(),
            }
        }
        _ => Vec::new(),
    };
    let done = |()| json!({ "v": null });
    let answer = |syscall: &str, call: &dyn Fn(&FsScope) -> Result<Value, FsError>| {
        let result = match &grant.scope {
            Some(scope) => call(scope),
            None => Err(FsError::natural("ENOENT", syscall, path)),
        };
        result.inspect_err(|e| {
            if let Some(r) = e.refused {
                refuse(match r {
                    Refused::Path => RefusalReason::Path,
                    Refused::ReadOnly => RefusalReason::ReadOnly,
                    Refused::Limit => RefusalReason::Limit,
                });
            }
        })
    };
    let result = match op {
        "read" => answer("open", &|s| {
            s.read(path)
                .map(|bytes| json!({ "b": STANDARD.encode(bytes) }))
        }),
        // Node's `existsSync` never throws: any failure, refused or not, reads as absent.
        "exists" => {
            let found = answer("access", &|s| s.exists(path).map(Value::from));
            Ok(json!({ "v": found.unwrap_or(Value::Bool(false)) }))
        }
        "stat" => answer("stat", &|s| {
            s.stat(path).map(|st| {
                json!({ "v": {
                    "size": st.size,
                    "mtimeMs": st.mtime_ms,
                    "isFile": st.is_file,
                    "isDirectory": st.is_dir,
                } })
            })
        }),
        "readdir" => answer("scandir", &|s| {
            s.readdir(path).map(|names| json!({ "v": names }))
        }),
        "write" => answer("open", &|s| s.write(path, &data).map(done)),
        "append" => answer("open", &|s| s.append(path, &data).map(done)),
        "mkdir" => {
            let recursive = args
                .get(1)
                .and_then(|o| o.get("recursive"))
                .and_then(Value::as_bool)
                .unwrap_or(false);
            answer("mkdir", &|s| s.mkdir(path, recursive).map(done))
        }
        "unlink" => answer("unlink", &|s| s.unlink(path).map(done)),
        "rename" => answer("rename", &|s| {
            s.rename(path, to.unwrap_or_default()).map(done)
        }),
        _ => Ok(json!({ "e": format!("fs: unknown call {op}") })),
    };
    match result {
        Ok(value) => value,
        Err(e) => json!({ "e": e.message, "code": e.code }),
    }
    .to_string()
}
