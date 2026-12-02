//! The `fs` module for scripts, answering only as far as the collection's grant reaches.

use std::path::Path;
use std::sync::Arc;

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use rquickjs::Function;
use rquickjs::prelude::Async;
use serde_json::{Value, json};

use super::engine::Installer;
use super::fs_rules::{check_write_folder, relative_path};
use super::fs_scope::{Access, FsError, FsScope, MAX_FS_BYTES, Refused};
use super::host::{HostState, PhaseLive};
use super::{CapabilityRefusal, RefusalReason, ScriptCapability, ScriptFs, ScriptPhase};
use crate::secret_names::{NamedSecret, bytes_hold_secret, derived_secrets, known_secrets};

const FS_JS: &str = include_str!("fs.js");

/// What one phase's `fs` calls reach: the scope, `None` when the root failed to open, so
/// every name is missing.
pub(crate) struct Grant {
    scope: Option<FsScope>,
    live: PhaseLive,
}

/// Installs the `fs` layer of `require` for one phase under the grant `fs`. With no grant,
/// every `fs` name records a refusal and throws, naming the missing review when `unreviewed`;
/// other names pass to the earlier layers.
pub(crate) fn installer(
    state: Arc<HostState>,
    phase: ScriptPhase,
    fs: ScriptFs,
    unreviewed: bool,
    live: PhaseLive,
) -> Installer {
    Box::new(move |ctx| {
        let off = fs == ScriptFs::Off;
        let (reason, message) = if unreviewed {
            (
                RefusalReason::Unreviewed,
                "fs is off until this script is reviewed for packages and files",
            )
        } else {
            (
                RefusalReason::NotGranted,
                "fs is not enabled for this collection",
            )
        };
        let refusing = Arc::clone(&state);
        // Records the refusal before handing back the message, so a script that catches the
        // error cannot hide it from the result.
        let refuse = move || {
            refusing.refuse_capability(CapabilityRefusal::new(
                ScriptCapability::Files,
                phase,
                reason,
            ));
            message.to_owned()
        };
        let scope = if off {
            None
        } else {
            open_scope(state.ctx.root(), &fs)
        };
        let grant = Arc::new(Grant { scope, live });
        let (sync_state, sync_grant) = (Arc::clone(&state), Arc::clone(&grant));
        let host = move |op: String, args: String| {
            dispatch(&sync_state, &sync_grant, phase, &op, &args, false)
        };
        // The promise twins run the same dispatch off the script's thread.
        let state = Arc::clone(&state);
        let host_async = move |op: String, args: String| {
            let (state, grant) = (Arc::clone(&state), Arc::clone(&grant));
            async move {
                let answer = tokio::task::spawn_blocking(move || {
                    dispatch(&state, &grant, phase, &op, &args, true)
                })
                .await
                .unwrap_or_else(|e| json!({ "e": format!("fs: {e}") }).to_string());
                Ok::<_, rquickjs::Error>(answer)
            }
        };
        let globals = ctx.globals();
        globals.set("__fsOff", off)?;
        globals.set("__fsRefuse", Function::new(ctx.clone(), refuse)?)?;
        globals.set("__fs", Function::new(ctx.clone(), host)?)?;
        globals.set("__fsAsync", Function::new(ctx.clone(), Async(host_async))?)?;
        ctx.eval::<(), _>(FS_JS)
    })
}

/// Opens the scope `fs` grants on `root`, `None` when the root fails to open. The write
/// folder is checked again here, since the trust file it came from may have been edited by
/// hand; one that fails leaves reads only, so its first write is refused as read-only.
fn open_scope(root: &Path, fs: &ScriptFs) -> Option<FsScope> {
    let access = match fs {
        ScriptFs::ReadWrite(folder) => check_write_folder(root, folder)
            .ok()
            .and_then(|()| relative_path(root, &folder.to_string_lossy()).ok())
            .map_or(Access::Read, Access::Write),
        _ => Access::Read,
    };
    FsScope::open(root, access).ok()
}

fn phase_ended() -> FsError {
    FsError {
        code: "ECANCELED",
        message: "ECANCELED: the script phase has ended".to_owned(),
        refused: None,
    }
}

/// The member name a write `op` is called by, or `None` for a read.
fn write_member(op: &str) -> Option<&'static str> {
    Some(match op {
        "write" => "writeFile",
        "append" => "appendFile",
        "mkdir" => "mkdir",
        "unlink" => "unlink",
        "rename" => "rename",
        _ => return None,
    })
}

/// Argument `i` as the script passed it: `None` when it was left out or `undefined`, which
/// `fs.js` sends as the `UNDEFINED` marker since JSON has no `undefined`.
fn arg(args: &[Value], i: usize) -> Option<&Value> {
    args.get(i)
        .filter(|v| v.as_object().is_none_or(|o| !o.contains_key(UNDEFINED)))
}

const UNDEFINED: &str = "$undefined";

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
/// refused call is recorded on `state` before it answers. Written bytes arrive as base64, and
/// `promise` names the caller's member as `fs.promises` does in a parallel or load run refusal.
pub(crate) fn dispatch(
    state: &HostState,
    grant: &Grant,
    phase: ScriptPhase,
    op: &str,
    args: &str,
    promise: bool,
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
    // A write in a parallel or load run is refused before anything else, so it never reaches disk.
    if let Some(member) = write_member(op)
        && (state.parallel() || state.load())
    {
        let name = if promise {
            format!("fs.promises.{member}")
        } else {
            format!("fs.{member}Sync")
        };
        let run = if state.load() { "load" } else { "parallel" };
        return json!({ "e": state.refuse_in(&name, run) }).to_string();
    }
    let Some(path) = arg(&args, 0).and_then(Value::as_str) else {
        if op == "exists" {
            return json!({ "v": false }).to_string();
        }
        return bad_arg(first, arg(&args, 0));
    };
    let to = arg(&args, 1).and_then(Value::as_str);
    if op == "rename" && to.is_none() {
        return bad_arg(second, arg(&args, 1));
    }
    let encoded = args.get(1).and_then(Value::as_str).unwrap_or_default();
    let done = |()| json!({ "v": null });
    let answer = |syscall: &str, call: &dyn Fn(&FsScope) -> Result<Value, FsError>| {
        // A promise call still queued when its phase ended gives up without touching disk.
        if !grant.live.is_live() {
            return Err(phase_ended());
        }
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
                    Refused::Secret => RefusalReason::Secret,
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
        "write" => answer("open", &|s| {
            let data = written(s, path, encoded)?;
            refuse_secrets(state, &s.check_write(path)?, &data)?;
            s.write(path, &data).map(done)
        }),
        "append" => answer("open", &|s| {
            let data = written(s, path, encoded)?;
            refuse_secrets(state, &s.check_write(path)?, &data)?;
            s.append(path, &data).map(done)
        }),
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

/// The bytes a write at `path` carries, decoded from `encoded`. Data whose encoding alone
/// exceeds the cap is refused undecoded, so an oversized write never costs its size in memory.
fn written(scope: &FsScope, path: &str, encoded: &str) -> Result<Vec<u8>, FsError> {
    if encoded.len() as u64 > MAX_FS_BYTES.div_ceil(3) * 4 {
        return Err(scope.refuse_oversize(path));
    }
    STANDARD.decode(encoded).map_err(|_| FsError {
        code: "ERR_INVALID_ARG_VALUE",
        message: "fs: written data is not base64".to_owned(),
        refused: None,
    })
}

/// Refuses data bound for `rel` that holds any secret the send knows of: the request's own,
/// its context's, and the sensitive values the scripts read. The set is built per call, since
/// scripts change the context; when it cannot be built the write is refused unchecked.
fn refuse_secrets(state: &HostState, rel: &str, data: &[u8]) -> Result<(), FsError> {
    let mut secrets = known_secrets(&state.request, &state.ctx).map_err(|e| {
        let reason = format!("cannot check the write for secret values: {e}");
        FsError::secret_refusal(rel, &reason)
    })?;
    let sensitive = (state.sensitive.lock())
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .clone();
    secrets.extend(derived_secrets(&sensitive));
    match secret_reason(data, &secrets) {
        Some(reason) => Err(FsError::secret_refusal(rel, &reason)),
        None => Ok(()),
    }
}

/// Why `data` may not be written, naming the first secret it holds when that secret is a
/// variable; `None` when it holds none. Never quotes the value or where it sits.
fn secret_reason(data: &[u8], secrets: &[NamedSecret]) -> Option<String> {
    if !bytes_hold_secret(data, secrets) {
        return None;
    }
    // The whole set matched; one secret at a time finds which to name.
    let hit = secrets
        .iter()
        .find(|s| bytes_hold_secret(data, std::slice::from_ref(s)));
    Some(match hit {
        Some(s) if s.named() => format!("it holds the value of secret variable {}", s.label()),
        _ => "it holds a secret value".to_owned(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;
    use tempfile::TempDir;

    // Longer than any encoding of the cap and not base64, so only a check made before
    // decoding can answer with the cap.
    fn oversized() -> String {
        "!".repeat((MAX_FS_BYTES.div_ceil(3) * 4 + 4) as usize)
    }

    fn scope(access: Access) -> (TempDir, FsScope) {
        let d = TempDir::new().unwrap();
        std::fs::create_dir_all(d.path().join("out")).unwrap();
        let s = FsScope::open(d.path(), access).unwrap();
        (d, s)
    }

    #[test]
    fn oversized_data_is_refused_before_it_is_decoded() {
        let (_d, s) = scope(Access::Write(PathBuf::from("out")));
        let e = written(&s, "out/a.txt", &oversized()).unwrap_err();
        assert_eq!((e.code, e.refused), ("EFBIG", Some(Refused::Limit)));
    }

    #[test]
    fn oversized_data_meets_the_path_and_read_only_refusals_first() {
        let (_d, s) = scope(Access::Write(PathBuf::from("out")));
        let e = written(&s, "../a.txt", &oversized()).unwrap_err();
        assert_eq!(e.refused, Some(Refused::Path), "{}", e.message);
        let (_d, s) = scope(Access::Read);
        let e = written(&s, "out/a.txt", &oversized()).unwrap_err();
        assert_eq!(e.refused, Some(Refused::ReadOnly), "{}", e.message);
    }

    #[test]
    fn a_derived_secret_is_named_only_as_a_secret_value() {
        let secrets = derived_secrets(&["S3cret-derived-9".to_owned()]);
        assert_eq!(
            secret_reason(b"x S3cret-derived-9 y", &secrets).as_deref(),
            Some("it holds a secret value")
        );
        assert_eq!(secret_reason(b"nothing here", &secrets), None);
    }
}
