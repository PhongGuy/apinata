//! `apinata capture`: run the capture proxy until Ctrl+C, then save the HAR file and say how to
//! import it. Setup errors exit 3 before anything is captured.

use std::io::Write;
use std::net::{IpAddr, SocketAddr};
use std::path::PathBuf;
use std::process::ExitCode;

use apinata_core::capture::{self, CaptureError, CaptureOptions};

use crate::EXIT_USAGE;
use crate::watch::Interrupt;

#[derive(clap::Args)]
pub struct CaptureArgs {
    /// The address to listen on.
    #[arg(long, default_value = "127.0.0.1", value_parser = clap::value_parser!(IpAddr))]
    pub bind: IpAddr,
    /// The port to listen on; 0 picks a free one and prints it.
    #[arg(long, default_value_t = 8888)]
    pub port: u16,
    /// Allow --bind to name an address that is not loopback; only clients on local network
    /// addresses are served even then.
    #[arg(long)]
    pub allow_non_loopback: bool,
    /// Run as a reverse proxy in front of this http or https URL instead of a forward proxy.
    #[arg(long, value_name = "URL")]
    pub upstream: Option<String>,
    /// The HAR file to write.
    #[arg(long, value_name = "FILE", default_value = "capture.har")]
    pub out: PathBuf,
    /// Replace --out when it already exists.
    #[arg(long)]
    pub force: bool,
    /// Accept any TLS certificate from the --upstream server.
    #[arg(long)]
    pub insecure: bool,
    /// The most bytes of each body kept in the file: bytes, or a number with KiB, MiB or GiB.
    #[arg(long, value_name = "SIZE", default_value = "1MiB", value_parser = parse_size)]
    pub body_bytes: usize,
    /// The most exchanges kept; later ones are still forwarded.
    #[arg(long, value_name = "N", default_value_t = 5000)]
    pub max_entries: usize,
    /// The most bytes kept in all; later bodies are kept as their size only.
    #[arg(long, value_name = "SIZE", default_value = "64MiB", value_parser = parse_size)]
    pub max_bytes: usize,
}

/// Capture until Ctrl+C: 0 once the HAR file is written, 3 on a usage or setup error.
pub fn run(args: &CaptureArgs) -> ExitCode {
    // Both checks precede binding, so a refusal neither opens a port nor touches the file.
    if !args.allow_non_loopback && !args.bind.is_loopback() {
        eprintln!(
            "error: {} is not a loopback address; pass --allow-non-loopback to accept clients from the local network",
            args.bind
        );
        return ExitCode::from(EXIT_USAGE);
    }
    // A dangling symlink counts as existing, so it is never followed to an unexpected target.
    if !args.force && std::fs::symlink_metadata(&args.out).is_ok() {
        eprintln!(
            "error: {} already exists; pass --force to replace it",
            args.out.display()
        );
        return ExitCode::from(EXIT_USAGE);
    }
    let runtime = match tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
    {
        Ok(runtime) => runtime,
        Err(e) => {
            eprintln!("error: {e}");
            return ExitCode::from(EXIT_USAGE);
        }
    };
    runtime.block_on(capture_until_interrupted(args))
}

async fn capture_until_interrupted(args: &CaptureArgs) -> ExitCode {
    let mut options = CaptureOptions::new()
        .bind(args.bind)
        .port(args.port)
        .allow_non_loopback(args.allow_non_loopback)
        .insecure(args.insecure)
        .body_bytes(args.body_bytes)
        .max_entries(args.max_entries)
        .max_bytes(args.max_bytes)
        .autosave(&args.out);
    if let Some(upstream) = &args.upstream {
        options = options.upstream(upstream.clone());
    }
    let handle = match capture::start(options, |_| {}).await {
        Ok(handle) => handle,
        Err(e @ CaptureError::NonLoopbackBind) => {
            eprintln!("error: {e}; pass --allow-non-loopback");
            return ExitCode::from(EXIT_USAGE);
        }
        Err(e) => {
            eprintln!("error: {e}");
            return ExitCode::from(EXIT_USAGE);
        }
    };
    // An empty file written now turns an unwritable --out into a setup error, before any
    // traffic is captured that could not be saved.
    if let Err(e) = handle.write_har(&args.out) {
        eprintln!("error: {e}");
        handle.stop().await;
        return ExitCode::from(EXIT_USAGE);
    }
    // Registered before the first line, so a signal sent right after it is not lost.
    let mut interrupt = Interrupt::new();
    announce(handle.addr());
    interrupt.recv().await;
    // The handle is consumed by stop, so the final write comes first.
    let saved = handle.write_har(&args.out);
    handle.stop().await;
    match saved {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("error: {e}");
            ExitCode::from(EXIT_USAGE)
        }
    }
}

/// Print the first line; write errors are ignored, as nobody reading stdout must not stop a capture.
fn announce(addr: SocketAddr) {
    let mut stdout = std::io::stdout().lock();
    let _ = writeln!(stdout, "Capturing on http://{addr}").and_then(|()| stdout.flush());
}

/// A size in whole bytes, or a whole number followed by `KiB`, `MiB` or `GiB`.
pub(crate) fn parse_size(s: &str) -> Result<usize, String> {
    let (digits, unit) = [("KiB", 1usize << 10), ("MiB", 1 << 20), ("GiB", 1 << 30)]
        .into_iter()
        .find_map(|(suffix, unit)| s.strip_suffix(suffix).map(|rest| (rest, unit)))
        .unwrap_or((s, 1));
    // Digits only, so a sign, a space or a fraction is refused rather than parsed.
    if digits.is_empty() || !digits.bytes().all(|b| b.is_ascii_digit()) {
        return Err("expected a whole number of bytes, or one followed by KiB, MiB or GiB".into());
    }
    digits
        .parse::<usize>()
        .ok()
        .and_then(|n| n.checked_mul(unit))
        .ok_or_else(|| "too large".into())
}

#[cfg_attr(
    not(test),
    expect(dead_code, reason = "the end lines quote --out with it")
)]
/// `s` as one POSIX shell word: unchanged when no shell would split or expand it, otherwise
/// single-quoted with each `'` written as `'\''`.
pub(crate) fn shell_word(s: &str) -> String {
    let plain = |c: char| c.is_ascii_alphanumeric() || "_./:@%+=,-".contains(c);
    if !s.is_empty() && s.chars().all(plain) {
        return s.to_owned();
    }
    format!("'{}'", s.replace('\'', "'\\''"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sizes_take_bytes_or_binary_units() {
        assert_eq!(parse_size("1000"), Ok(1000));
        assert_eq!(parse_size("0"), Ok(0));
        assert_eq!(parse_size("512KiB"), Ok(512 * 1024));
        assert_eq!(parse_size("1MiB"), Ok(1024 * 1024));
        assert_eq!(parse_size("64MiB"), Ok(64 * 1024 * 1024));
        assert_eq!(parse_size("1GiB"), Ok(1024 * 1024 * 1024));
        for bad in [
            "",
            "MiB",
            "+1",
            "-1",
            "1 MiB",
            "1mib",
            "1MB",
            "1.5MiB",
            "99999999999999999999",
            "99999999999999999GiB",
        ] {
            assert!(parse_size(bad).is_err(), "{bad:?}");
        }
    }

    #[test]
    fn a_path_is_quoted_only_when_a_shell_would_split_it() {
        assert_eq!(shell_word("capture.har"), "capture.har");
        assert_eq!(shell_word("/tmp/a-b_c/x.har"), "/tmp/a-b_c/x.har");
        assert_eq!(shell_word("my capture.har"), "'my capture.har'");
        assert_eq!(shell_word("it's.har"), "'it'\\''s.har'");
        assert_eq!(shell_word(""), "''");
    }
}
