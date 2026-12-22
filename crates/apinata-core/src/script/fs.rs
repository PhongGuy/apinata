//! The `fs` module for scripts, answering only as far as the collection's grant reaches.

use std::path::Path;
use std::sync::{Arc, PoisonError};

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
use crate::grpc::target::{prepare_grpc_connection, prepare_grpc_connection_edited};
use crate::resolve::resolve_prepared;
use crate::secret_names::{
    NamedSecret, bytes_hold_secret, context_secrets, derived_secrets, known_secrets,
    replace_secrets,
};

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
                "fs is off until this script is reviewed for files",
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
        // Each write-kind call checks its name, then its path, then its data, before disk, so no
        // path error can print a secret the name holds.
        "write" => answer("open", &|s| {
            let built = name_checked(state, s, path)?;
            let data = written(s, path, encoded)?;
            let rel = s.check_write(path)?;
            let secrets = unbuilt(built, &rel)?;
            if let Some(reason) = secret_reason(&data, &secrets, "it") {
                return Err(FsError::secret_refusal(&rel, &reason));
            }
            s.write(path, &data).map(done)
        }),
        "append" => answer("open", &|s| {
            let built = name_checked(state, s, path)?;
            let data = written(s, path, encoded)?;
            let rel = s.check_write(path)?;
            let secrets = unbuilt(built, &rel)?;
            let window = tail_window(&secrets);
            let check = |old: &[u8], data: &[u8]| {
                let tail = &old[old.len() - old.len().min(window)..];
                match append_reason(&secrets, tail, data) {
                    Some(reason) => Err(FsError::secret_refusal(&rel, &reason)),
                    None => Ok(()),
                }
            };
            s.append(path, &data, &check).map(done)
        }),
        "mkdir" => {
            let recursive = args
                .get(1)
                .and_then(|o| o.get("recursive"))
                .and_then(Value::as_bool)
                .unwrap_or(false);
            answer("mkdir", &|s| {
                let built = name_checked(state, s, path)?;
                let shown = s.check_mkdir(path, recursive)?;
                unbuilt(built, &shown)?;
                s.mkdir(path, recursive).map(done)
            })
        }
        "unlink" => answer("unlink", &|s| s.unlink(path).map(done)),
        "rename" => answer("rename", &|s| {
            let to = to.unwrap_or_default();
            let built = name_checked(state, s, to)?;
            let shown = s.check_rename(path, to)?;
            unbuilt(built, &shown)?;
            s.rename(path, to).map(done)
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

/// Every secret a script write must keep out of names and bytes, as the log redactor knows
/// them: the request's and its context's secrets, the values scripts read, what the request as
/// finally sent substituted and derived, the response's derived credentials, and the context's
/// cached OAuth 2.0 token fields. Built per call, since scripts change the context.
fn fs_secrets(state: &HostState) -> Result<Vec<NamedSecret>, String> {
    // A gRPC or MCP send is never prepared as HTTP, so its set is the context's secrets, the
    // values scripts read, the call target's hidden values and the context's secret values.
    let mut secrets = match state.http() {
        Some(_) => known_secrets(&state.request, &state.ctx).map_err(|e| e.script_text())?,
        None => context_secrets(&state.request, &state.ctx),
    };
    let mut values = (state.sensitive.lock())
        .unwrap_or_else(PoisonError::into_inner)
        .clone();
    if let Some(http) = state.http() {
        let prepared = (http.prepared.lock())
            .unwrap_or_else(PoisonError::into_inner)
            .clone();
        let sent = resolve_prepared(prepared, &state.ctx).map_err(|e| e.script_text())?;
        values.extend_from_slice(sent.sensitive_values());
        values.extend_from_slice(sent.auth_secrets());
        values.extend_from_slice(sent.derived());
        if let Some(response) = http.response.get() {
            values.extend_from_slice(response.derived_credentials());
        }
    }
    // A gRPC call also hides what its target carries as the hook left it, literal auth included.
    if let Some(call) = state.grpc() {
        let (file, ctx) = (&state.request, &state.ctx);
        let target = match call.edited() {
            Some(prepared) => prepare_grpc_connection_edited(file, ctx, prepared),
            None => prepare_grpc_connection(file, ctx),
        };
        values.extend(target.map_err(|e| e.script_text())?.hidden_values());
    }
    // An MCP call hides its target's and its own hidden values, as its row's log does.
    if let Some(call) = state.mcp() {
        values.extend_from_slice(call.hidden());
    }
    values.extend(state.ctx.secret_values());
    values.retain(|v| !secrets.iter().any(|s| s.value() == v));
    secrets.extend(derived_secrets(&values));
    Ok(secrets)
}

/// The secret set for a write-kind call at `given`, once a path whose names hold a secret
/// is refused. A set that cannot be built is handed on as its error, so the path rules
/// answer before the refusal [`unbuilt`] makes of it.
fn name_checked(
    state: &HostState,
    scope: &FsScope,
    given: &str,
) -> Result<Result<Vec<NamedSecret>, String>, FsError> {
    let built = fs_secrets(state);
    if let Ok(secrets) = &built {
        refuse_secret_name(secrets, &scope.shown(given))?;
    }
    Ok(built)
}

/// The secret set, or the refusal of the call at `shown` when it could not be built, since
/// an unchecked write could leak.
fn unbuilt(
    built: Result<Vec<NamedSecret>, String>,
    shown: &str,
) -> Result<Vec<NamedSecret>, FsError> {
    built.map_err(|e| {
        let reason = format!("cannot check the write for secret values: {e}");
        FsError::secret_refusal(shown, &reason)
    })
}

/// Refuses a path whose names hold a secret, printing the path with each secret replaced.
fn refuse_secret_name(secrets: &[NamedSecret], shown: &str) -> Result<(), FsError> {
    match secret_reason(shown.as_bytes(), secrets, "its path") {
        Some(reason) => Err(FsError::secret_refusal(
            &replace_secrets(shown, secrets),
            &reason,
        )),
        None => Ok(()),
    }
}

/// Why `bytes` may not be written, `subject` naming what holds them, and naming the first
/// secret they hold when that secret is a variable; `None` when they hold none. Never quotes
/// the value or where it sits.
fn secret_reason(bytes: &[u8], secrets: &[NamedSecret], subject: &str) -> Option<String> {
    if !bytes_hold_secret(bytes, secrets) {
        return None;
    }
    // The whole set matched; one secret at a time finds which to name.
    let hit = secrets
        .iter()
        .find(|s| bytes_hold_secret(bytes, std::slice::from_ref(s)));
    Some(reason_for(hit, subject))
}

/// The refusal reason for `hit`, named when it is a variable.
fn reason_for(hit: Option<&NamedSecret>, subject: &str) -> String {
    match hit {
        Some(s) if s.named() => {
            format!("{subject} holds the value of secret variable {}", s.label())
        }
        _ => format!("{subject} holds a secret value"),
    }
}

/// How many bytes of a file's end an append check reads: enough for every encoded form of the
/// longest secret, split anywhere.
fn tail_window(secrets: &[NamedSecret]) -> usize {
    // A twice-escaped reference such as `&amp;#x41;` spends ten bytes on one byte of the value,
    // the widest form the matcher decodes short of padded or long named references.
    let longest = secrets.iter().map(|s| s.value().len()).max().unwrap_or(0);
    10 * longest + 8
}

/// Why appending `data` after `tail` may not happen: `data` holds a secret, or the join
/// completes one the tail did not already hold. Each secret is judged on its own, so a tail
/// holding one secret never lets the append complete another. `None` when neither holds.
fn append_reason(secrets: &[NamedSecret], tail: &[u8], data: &[u8]) -> Option<String> {
    if let Some(reason) = secret_reason(data, secrets, "it") {
        return Some(reason);
    }
    let joined = [tail, data].concat();
    if !bytes_hold_secret(&joined, secrets) {
        return None;
    }
    let completed = secrets.iter().find(|s| {
        let one = std::slice::from_ref(*s);
        bytes_hold_secret(&joined, one) && !bytes_hold_secret(tail, one)
    })?;
    Some(reason_for(Some(completed), "it"))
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
            secret_reason(b"x S3cret-derived-9 y", &secrets, "it").as_deref(),
            Some("it holds a secret value")
        );
        assert_eq!(secret_reason(b"nothing here", &secrets, "it"), None);
    }

    #[test]
    fn tail_window_covers_every_form_at_every_split() {
        use crate::secret_names::{base64_fragment_forms, encoded_forms, exact_forms, utf16_bytes};
        for value in ["S3cret-tok-77", "p\u{e4}ssw\u{f6}rd-\u{fc}9-long-enough"] {
            let secrets = derived_secrets(&[value.to_owned()]);
            let window = tail_window(&secrets);
            let unicode: String = value
                .chars()
                .map(|c| format!("\\u{:04x}", c as u32))
                .collect();
            let once: String = value
                .chars()
                .map(|c| format!("&#x{:x};", c as u32))
                .collect();
            let twice = once.replace('&', "&amp;");
            let mut forms: Vec<Vec<u8>> = exact_forms(value)
                .into_iter()
                .chain(encoded_forms(value))
                .chain(base64_fragment_forms(value))
                .chain([unicode, once, twice])
                .map(String::into_bytes)
                .collect();
            forms.push(utf16_bytes(value, false));
            forms.push(utf16_bytes(value, true));
            // A filler longer than the window, of bytes no encoding uses, ahead of each form.
            let filler = vec![b'\n'; window * 2 + 64];
            let mut tested = 0;
            for form in &forms {
                let whole = [filler.as_slice(), form].concat();
                if !bytes_hold_secret(&whole, &secrets) {
                    continue;
                }
                tested += 1;
                for k in 1..form.len() {
                    // A head that already matches, as a base64 fragment can, was refused when
                    // it was written; only a head that passed on its own needs the tail check.
                    let file = [filler.as_slice(), &form[..k]].concat();
                    if bytes_hold_secret(&file, &secrets) {
                        continue;
                    }
                    let tail = &file[file.len().saturating_sub(window)..];
                    assert!(
                        append_reason(&secrets, tail, &form[k..]).is_some(),
                        "{value:?} form {:?} split at {k}",
                        String::from_utf8_lossy(form)
                    );
                }
            }
            assert!(
                tested >= 8,
                "{value:?}: only {tested} forms are matched whole"
            );
        }
    }
}
