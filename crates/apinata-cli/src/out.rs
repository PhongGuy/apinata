//! The one way a command writes to stdout. A write that fails ends the process here: a closed
//! pipe (`| head`) is not an error and exits 0 quietly; anything else (a full disk, `/dev/full`)
//! prints one `error:` line and exits 3. Rust ignores SIGPIPE, so without this `println!` panics.

use std::fmt::Arguments;
use std::io::Write;

/// Exit code for an unwritable stdout; the usage and setup code of the exit-code table.
const EXIT_WRITE: u8 = 3;

/// Write formatted text and flush it, so a prompt shows and an error surfaces at this call.
pub fn write(args: Arguments<'_>) {
    let mut stdout = std::io::stdout().lock();
    if let Err(e) = stdout.write_fmt(args).and_then(|()| stdout.flush()) {
        give_up(&e);
    }
}

/// Write raw bytes and flush, with the same failure handling as [`write`].
pub fn write_bytes(bytes: &[u8]) {
    let mut stdout = std::io::stdout().lock();
    if let Err(e) = stdout.write_all(bytes).and_then(|()| stdout.flush()) {
        give_up(&e);
    }
}

/// [`write`] that hands the failure back, for a command that must clean up before it exits.
pub fn try_write(args: Arguments<'_>) -> std::io::Result<()> {
    let mut stdout = std::io::stdout().lock();
    stdout.write_fmt(args).and_then(|()| stdout.flush())
}

/// The exit code for a failed stdout write: 0 for a closed pipe, else 3.
pub fn exit_code_for(e: &std::io::Error) -> u8 {
    if e.kind() == std::io::ErrorKind::BrokenPipe {
        0
    } else {
        EXIT_WRITE
    }
}

fn give_up(e: &std::io::Error) -> ! {
    let code = exit_code_for(e);
    if code != 0 {
        eprintln!("error: cannot write output: {e}");
    }
    std::process::exit(i32::from(code));
}

/// `print!` for stdout that exits instead of panicking when the write fails.
macro_rules! out {
    ($($arg:tt)*) => { $crate::out::write(format_args!($($arg)*)) };
}

/// `println!` counterpart of [`out!`].
macro_rules! outln {
    () => { $crate::out::write(format_args!("\n")) };
    ($($arg:tt)*) => { $crate::out::write(format_args!("{}\n", format_args!($($arg)*))) };
}

/// Prints a session request's send-time warnings before it connects: one `! <warning>` line
/// each on stderr, or with `json` one `{"warnings":[...]}` line on stdout; nothing for none.
pub fn session_warnings(warnings: &[apinata_core::Warning], json: bool) -> std::io::Result<()> {
    if warnings.is_empty() {
        return Ok(());
    }
    let lines: Vec<String> = warnings.iter().map(ToString::to_string).collect();
    if json {
        return try_write(format_args!(
            "{}\n",
            serde_json::json!({ "warnings": lines })
        ));
    }
    for line in lines {
        eprintln!("! {line}");
    }
    Ok(())
}

/// Prints, as [`session_warnings`] does, the hidden characters of a session request that did
/// not resolve for want of an OAuth 2.0 token; nothing for any other error.
pub fn unsent_session_warnings(
    e: &apinata_core::ResolveError,
    file: &apinata_core::RequestFile,
    ctx: &apinata_core::VarContext,
    json: bool,
) -> std::io::Result<()> {
    match e {
        apinata_core::ResolveError::OAuth2NoToken { .. } => {
            session_warnings(&apinata_core::unsent_hidden_warnings(file, ctx), json)
        }
        _ => Ok(()),
    }
}

/// A resolve failure for stderr: the error, then on its own line why an undefined variable
/// has no value, as `mcp-call` prints it.
pub fn resolve_text(e: &apinata_core::ResolveError) -> String {
    match e.cli_hint() {
        Some(hint) => format!("{e}\nhint: {hint}"),
        None => e.to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::exit_code_for;
    use std::io;

    #[test]
    fn a_closed_pipe_exits_0_and_any_other_write_failure_exits_3() {
        assert_eq!(
            exit_code_for(&io::Error::from(io::ErrorKind::BrokenPipe)),
            0
        );
        assert_eq!(exit_code_for(&io::Error::other("disk full")), 3);
    }
}
