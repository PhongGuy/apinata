//! The `fs` module for scripts, answering only as far as the collection's grant reaches.

use std::sync::Arc;

use rquickjs::Function;

use super::engine::Installer;
use super::host::HostState;
use super::{CapabilityRefusal, RefusalReason, ScriptCapability, ScriptFs, ScriptPhase};

const FS_JS: &str = include_str!("fs.js");

/// Installs the `fs` layer of `require` for one phase under the grant `fs`. With no grant,
/// every `fs` name records a refusal and throws; other names pass to the earlier layers.
pub(crate) fn installer(state: Arc<HostState>, phase: ScriptPhase, fs: ScriptFs) -> Installer {
    Box::new(move |ctx| {
        let off = fs == ScriptFs::Off;
        let state = Arc::clone(&state);
        // Records the refusal before handing back the message, so a script that catches the
        // error cannot hide it from the result.
        let refuse = move || {
            state.refuse_capability(CapabilityRefusal::new(
                ScriptCapability::Files,
                phase,
                RefusalReason::NotGranted,
            ));
            "fs is not enabled for this collection".to_owned()
        };
        let globals = ctx.globals();
        globals.set("__fsOff", off)?;
        globals.set("__fsRefuse", Function::new(ctx.clone(), refuse)?)?;
        ctx.eval::<(), _>(FS_JS)
    })
}
