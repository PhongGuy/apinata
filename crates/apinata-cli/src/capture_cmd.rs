//! `apinata capture`: run the capture proxy until Ctrl+C, then save the HAR file and say how to
//! import it. Setup errors exit 3 before anything is captured.

use std::io::Write;
use std::net::{IpAddr, SocketAddr};
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use apinata_core::capture::{
    self, CaptureError, CaptureEvent, CaptureLimit, CaptureOptions, parse_size,
};

use crate::{EXIT_USAGE, plural};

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
    /// Decrypt and record HTTPS to these hosts (comma-separated, repeatable) with a CA made
    /// for this capture; other HTTPS passes through as a tunnel. Forward mode only.
    #[arg(long, value_name = "HOST,...", value_delimiter = ',')]
    pub intercept: Vec<String>,
    /// Accept any TLS certificate from the --upstream server or an intercepted host.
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

/// Capture until Ctrl+C (or SIGTERM or SIGHUP): 0 once the HAR file is written, 3 on a usage or
/// setup error.
pub fn run(args: &CaptureArgs) -> ExitCode {
    // Both checks precede binding, so a refusal neither opens a port nor touches the file.
    if !args.allow_non_loopback && !args.bind.is_loopback() {
        eprintln!(
            "error: {} is not a loopback address; pass --allow-non-loopback to accept clients from the local network",
            args.bind
        );
        return ExitCode::from(EXIT_USAGE);
    }
    if !args.bind.is_loopback() {
        eprintln!(
            "warning: listening on {}; only clients on local network addresses are served",
            args.bind
        );
    }
    // A dangling symlink counts as existing, so it is never followed to an unexpected target.
    if !args.force && std::fs::symlink_metadata(&args.out).is_ok() {
        eprintln!(
            "error: {} already exists; pass --force to replace it",
            args.out.display()
        );
        return ExitCode::from(EXIT_USAGE);
    }
    // The CA file is checked like --out, so a refusal never replaces a file the user keeps.
    if !args.intercept.is_empty()
        && !args.force
        && std::fs::symlink_metadata(ca_path(&args.out)).is_ok()
    {
        eprintln!(
            "error: {} already exists; pass --force to replace it",
            ca_path(&args.out).display()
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
    if !args.intercept.is_empty() {
        options = options.intercept(args.intercept.clone());
    }
    let exchanges = Arc::new(AtomicUsize::new(0));
    let handle = match capture::start(options, event_printer(args, &exchanges)).await {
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
    // Registered before the CA file exists, so no stop signal can end the run while it is on
    // disk without the removal below.
    let mut stop = StopSignal::new();
    // The CA file comes after the empty HAR and before the first line, so a failed HAR write
    // leaves no CA behind and nothing after this point can fail before a stop signal.
    let ca_file = ca_path(&args.out);
    let mut ca_guard = None;
    if let Some(pem) = handle.ca_pem() {
        if let Err(e) = write_ca(&ca_file, &pem) {
            eprintln!("error: cannot write {}: {e}", ca_file.display());
            handle.stop().await;
            return ExitCode::from(EXIT_USAGE);
        }
        ca_guard = Some(CaFile(ca_file.clone()));
    }
    // Recipes name the absolute path so they work from any directory.
    let trust = handle.ca_pem().zip(handle.spki_pin()).map(|(_, pin)| {
        (
            std::path::absolute(&ca_file).unwrap_or_else(|_| ca_file.clone()),
            pin,
        )
    });
    announce(
        args,
        handle.addr(),
        trust.as_ref().map(|(p, pin)| (p.as_path(), pin.as_str())),
    );
    stop.recv().await;
    // The handle is consumed by stop, so the final write comes first; the count is read before
    // it so the end line never claims an exchange that the file does not hold. The CA goes last,
    // once nothing can be decrypted with it any more.
    let count = exchanges.load(Ordering::Relaxed);
    let saved = handle.write_har(&args.out);
    handle.stop().await;
    drop(ca_guard);
    match saved {
        Ok(()) => {
            conclude(args, count);
            ExitCode::SUCCESS
        }
        Err(e) => {
            eprintln!("error: {e}");
            ExitCode::from(EXIT_USAGE)
        }
    }
}

/// The CA file for `out`: `<out stem>.ca.pem` in the same directory.
pub(crate) fn ca_path(out: &Path) -> PathBuf {
    let stem = out.file_stem().map_or_else(
        || "capture".to_owned(),
        |stem| stem.to_string_lossy().into_owned(),
    );
    out.with_file_name(format!("{stem}.ca.pem"))
}

/// SIGINT, SIGTERM and SIGHUP on unix (Ctrl+C elsewhere): each one ends a capture the same
/// way, so a `kill` or a closed terminal still saves the HAR and removes the CA file.
struct StopSignal {
    #[cfg(unix)]
    signals: [Option<tokio::signal::unix::Signal>; 3],
}

impl StopSignal {
    fn new() -> StopSignal {
        #[cfg(unix)]
        use tokio::signal::unix::{SignalKind, signal};
        StopSignal {
            #[cfg(unix)]
            signals: [
                SignalKind::interrupt(),
                SignalKind::terminate(),
                SignalKind::hangup(),
            ]
            .map(|kind| signal(kind).ok()),
        }
    }

    /// Waits for the first stop signal; one that could not be registered never fires.
    async fn recv(&mut self) {
        #[cfg(unix)]
        {
            async fn next(signal: &mut Option<tokio::signal::unix::Signal>) {
                match signal {
                    Some(signal) => {
                        signal.recv().await;
                    }
                    None => std::future::pending().await,
                }
            }
            if self.signals.iter().any(Option::is_some) {
                let [int, term, hup] = &mut self.signals;
                tokio::select! {
                    () = next(int) => {}
                    () = next(term) => {}
                    () = next(hup) => {}
                }
                return;
            }
        }
        let _ = tokio::signal::ctrl_c().await;
    }
}

/// The CA file while the capture runs: dropping it removes the file, so an early return or a
/// panic unwinding through the run cleans up as well as a normal stop.
struct CaFile(PathBuf);

impl Drop for CaFile {
    fn drop(&mut self) {
        // One already gone is fine.
        let _ = std::fs::remove_file(&self.0);
    }
}

/// Writes the public CA world-readable so any client user can trust it. An existing file is
/// removed first, so `--force` never writes through a symlink; a directory fails the removal.
fn write_ca(path: &Path, pem: &str) -> std::io::Result<()> {
    match std::fs::remove_file(path) {
        Err(e) if e.kind() != std::io::ErrorKind::NotFound => return Err(e),
        _ => {}
    }
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o644);
    // A failed open returns before the cleanup below, so a file someone else created in the
    // meantime is never removed; only one this call created is.
    let mut file = options.open(path)?;
    let written = file.write_all(pem.as_bytes());
    // The creation mode is masked by the umask, so 0644 is set again explicitly.
    #[cfg(unix)]
    let written = written.and_then(|()| {
        std::fs::set_permissions(path, std::os::unix::fs::PermissionsExt::from_mode(0o644))
    });
    if written.is_err() {
        let _ = std::fs::remove_file(path);
    }
    written
}

/// A line on stdout; a closed stdout must not stop a capture, so write errors are ignored.
fn say(line: &str) {
    let mut stdout = std::io::stdout().lock();
    let _ = writeln!(stdout, "{line}").and_then(|()| stdout.flush());
}

/// A line on stderr; as with stdout, a closed stderr is ignored rather than a panic.
fn warn(line: &str) {
    let _ = writeln!(std::io::stderr().lock(), "{line}");
}

const REDACTION: &str =
    "Credentials are redacted by name only (headers, query, form and JSON fields); review";

/// The start lines. The address line comes first so a caller can read the picked port from it.
fn announce(args: &CaptureArgs, addr: SocketAddr, trust: Option<(&Path, &str)>) {
    say(&format!("Capturing on http://{addr}"));
    match (&args.upstream, trust) {
        (None, Some((pem, pin))) => {
            say(&format!(
                "Set http://{addr} as the client's HTTP proxy. HTTPS to {} is decrypted and recorded; other HTTPS passes through as a tunnel and is not recorded.",
                args.intercept.join(", ")
            ));
            say(&format!(
                "Trust this capture's CA (it expires within a day and is deleted on stop): {}",
                pem.display()
            ));
            for recipe in capture::trust_recipes(pem, pin, addr) {
                say(&format!("  {}", recipe_line(&recipe)));
            }
        }
        (None, None) => say(&format!(
            "Set http://{addr} as the client's HTTP proxy. HTTPS passes through as a tunnel and is not recorded; to record an HTTPS API, run with --upstream https://<host> and point the client at this address."
        )),
        (Some(up), _) => say(&format!(
            "Point the client's base URL at http://{addr}; requests go to {up}."
        )),
    }
    say(&format!(
        "{REDACTION} {} before sharing it.",
        args.out.display()
    ));
    say("Press Ctrl+C to stop and save.");
}

/// `{client}: {setting} ({note})`, where the setting is `name=value` for an env var or a flag
/// and `name value` for an import, the value quoted with `shell_word`.
fn recipe_line(r: &capture::TrustRecipe) -> String {
    let sep = if r.kind == capture::RecipeKind::Import {
        ' '
    } else {
        '='
    };
    format!(
        "{}: {}{sep}{} ({})",
        r.client,
        r.name,
        shell_word(&r.value),
        r.note
    )
}

/// The end lines, printed only once the file is saved.
fn conclude(args: &CaptureArgs, saved: usize) {
    let out = args.out.display();
    say(&format!("Saved {} to {out}", plural(saved, "exchange")));
    say(&format!("{REDACTION} {out} before sharing it."));
    say(&format!(
        "Next: apinata import collection {}",
        shell_word(&args.out.to_string_lossy())
    ));
}

/// The event callback: one stdout line per exchange, tunnel or refusal, one stderr warning per
/// cap or failing save. It runs on proxy threads, so each line is written under the stdout lock.
fn event_printer(
    args: &CaptureArgs,
    exchanges: &Arc<AtomicUsize>,
) -> impl Fn(CaptureEvent) + Send + Sync + 'static {
    let exchanges = Arc::clone(exchanges);
    let max_entries = args.max_entries;
    let max_bytes = size_text(args.max_bytes);
    let ca_file = {
        let p = ca_path(&args.out);
        std::path::absolute(&p).unwrap_or(p)
    };
    move |event| match event {
        CaptureEvent::Exchange(captured) => {
            exchanges.fetch_add(1, Ordering::Relaxed);
            let e = &captured.exchange;
            let mut line = format!(
                "{} {} -> {} ({} ms)",
                e.method,
                e.url,
                e.status,
                e.time.as_millis()
            );
            if let Some(error) = &captured.error {
                line.push_str(&format!(": {error}"));
            }
            say(&line);
        }
        CaptureEvent::Tunnel {
            authority,
            sent,
            received,
            duration,
        } => say(&format!(
            "CONNECT {authority} tunnel closed: {sent} bytes sent, {received} received, {} ms (not recorded)",
            duration.as_millis()
        )),
        CaptureEvent::Refused { peer, reason } => say(&format!("refused {peer}: {reason}")),
        CaptureEvent::Intercepted { authority } => {
            say(&format!(
                "CONNECT {authority} decrypted with the capture CA"
            ));
        }
        CaptureEvent::ClientRejectedCert { authority } => say(&format!(
            "CONNECT {authority}: the client refused the capture CA; trust {} in that client",
            ca_file.display()
        )),
        CaptureEvent::Limit(CaptureLimit::Entries) => warn(&format!(
            "warning: reached --max-entries ({max_entries}); later exchanges are forwarded but not recorded"
        )),
        CaptureEvent::Limit(CaptureLimit::Bytes) => warn(&format!(
            "warning: reached --max-bytes ({max_bytes}); later bodies are recorded as their size only, and exchanges that no longer fit are not recorded"
        )),
        CaptureEvent::SaveFailed { reason } => {
            warn(&format!(
                "warning: {reason}; the save is retried every 5 seconds"
            ));
        }
        _ => {}
    }
}

/// A size as `N MiB` when it is a whole number of MiB, else `N bytes`.
fn size_text(n: usize) -> String {
    if n != 0 && n.is_multiple_of(1 << 20) {
        format!("{} MiB", n >> 20)
    } else {
        format!("{n} bytes")
    }
}

/// `s` as one POSIX shell word: unchanged when no shell would split or expand it (a leading `-`
/// gains `./`), otherwise single-quoted with each `'` written as `'\''`.
pub(crate) fn shell_word(s: &str) -> String {
    // A leading dash would read as a flag, so such a (relative) path gets a `./` first.
    if s.starts_with('-') {
        return shell_word(&format!("./{s}"));
    }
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

    #[test]
    fn a_leading_dash_is_never_read_as_a_flag() {
        assert_eq!(shell_word("-x.har"), "./-x.har");
        assert_eq!(shell_word("-my capture.har"), "'./-my capture.har'");
        assert_eq!(shell_word("a-b.har"), "a-b.har");
    }

    #[test]
    fn intercept_takes_commas_and_repeats() {
        use clap::Parser as _;
        let argv = [
            "apinata",
            "capture",
            "--intercept",
            "a.test,b.test",
            "--intercept",
            "c.test",
        ];
        match crate::Cli::try_parse_from(argv).expect("parses").command {
            crate::Command::Capture(args) => {
                assert_eq!(args.intercept, ["a.test", "b.test", "c.test"]);
            }
            _ => unreachable!("a capture command"),
        }
    }

    #[test]
    fn every_recipe_renders_with_its_value_quoted() {
        let addr: SocketAddr = "127.0.0.1:8888".parse().unwrap();
        let pem = Path::new("/tmp/my dir/c.ca.pem");
        let recipes = capture::trust_recipes(pem, "ab+/c=", addr);
        assert!(!recipes.is_empty(), "core lists recipes");
        for r in &recipes {
            let line = recipe_line(r);
            assert!(line.starts_with(&format!("{}: ", r.client)), "{line}");
            assert!(line.contains(&r.name), "{line}");
            assert!(
                line.contains(&shell_word(&r.value)),
                "the value, quoted: {line}"
            );
            assert!(line.ends_with(&format!("({})", r.note)), "{line}");
        }
    }

    #[test]
    fn the_ca_file_sits_next_to_out() {
        use std::path::Path;
        assert_eq!(
            ca_path(Path::new("capture.har")),
            PathBuf::from("capture.ca.pem")
        );
        assert_eq!(
            ca_path(Path::new("/tmp/x/my.run.har")),
            PathBuf::from("/tmp/x/my.run.ca.pem")
        );
        assert_eq!(ca_path(Path::new("out")), PathBuf::from("out.ca.pem"));
    }
}
