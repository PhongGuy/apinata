//! The app's log file: warnings and errors as sanitized, size-capped lines with one rotated
//! sibling, so a bug report can carry what went wrong without any secret or credential.

use std::fs::{self, File, OpenOptions};
use std::io::{self, Write as _};
use std::path::{Path, PathBuf};

use apinata_core::SecretMask;

/// The size past which the log rotates to its one older sibling.
pub const LOG_CAP: u64 = 1024 * 1024;

/// The longest message a line keeps; the rest is cut so one record cannot fill the file.
pub const MAX_MESSAGE: usize = 8 * 1024;

/// An append-only log file that rotates to `rotated_path` once it would pass its cap.
#[derive(Debug)]
pub struct LogFile {
    path: PathBuf,
    cap: u64,
    file: Option<File>,
}

impl LogFile {
    /// Creates the parent directory (0700 on Unix) and opens `path` to append (0600 on Unix),
    /// rotating first when the file already holds `cap` bytes or more.
    pub fn open(path: &Path, cap: u64) -> io::Result<LogFile> {
        if let Some(dir) = path.parent() {
            create_private_dir(dir)?;
        }
        let mut log = LogFile {
            path: path.to_path_buf(),
            cap,
            file: Some(open_append(path)?),
        };
        if log.len()? >= cap {
            log.rotate()?;
        }
        Ok(log)
    }

    /// Writes `line` with one `write_all`, rotating first when the file's current on-disk
    /// length plus `line.len()` would pass `cap` and the file is not empty. A failed rename or
    /// write is returned as `Err`; the sink then disables the file for the session.
    pub fn append(&mut self, line: &str) -> io::Result<()> {
        let len = self.len()?;
        if len > 0 && len.saturating_add(line.len() as u64) > self.cap {
            self.rotate()?;
        }
        self.handle()?.write_all(line.as_bytes())
    }

    /// The file this log writes to.
    pub fn path(&self) -> &Path {
        &self.path
    }

    // The length on disk, not a running count, so another instance's writes count too.
    fn len(&mut self) -> io::Result<u64> {
        Ok(self.handle()?.metadata()?.len())
    }

    fn handle(&mut self) -> io::Result<&mut File> {
        match self.file {
            Some(ref mut file) => Ok(file),
            None => Ok(self.file.insert(open_append(&self.path)?)),
        }
    }

    // The handle is closed before the rename so Windows can move the file; `rename`
    // replaces an older rotated file.
    fn rotate(&mut self) -> io::Result<()> {
        drop(self.file.take());
        fs::rename(&self.path, rotated_path(&self.path))?;
        self.file = Some(open_append(&self.path)?);
        Ok(())
    }
}

#[cfg(unix)]
fn create_private_dir(dir: &Path) -> io::Result<()> {
    use std::os::unix::fs::DirBuilderExt as _;
    fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(dir)
}

#[cfg(not(unix))]
fn create_private_dir(dir: &Path) -> io::Result<()> {
    fs::create_dir_all(dir)
}

fn open_append(path: &Path) -> io::Result<File> {
    let mut options = OpenOptions::new();
    options.create(true).append(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt as _;
        options.mode(0o600);
    }
    options.open(path)
}

/// `<dir>/<stem>.1.<ext>` beside `path`: `apinata.log` -> `apinata.1.log`.
pub fn rotated_path(path: &Path) -> PathBuf {
    let stem = path.file_stem().unwrap_or_default().to_string_lossy();
    let name = match path.extension() {
        Some(ext) => format!("{stem}.1.{}", ext.to_string_lossy()),
        None => format!("{stem}.1"),
    };
    path.with_file_name(name)
}

/// `<RFC 3339 UTC, millis> pid=<pid> <LEVEL> <area>: <message>\n`; each further message line
/// is prefixed with four spaces; a message over MAX_MESSAGE bytes is cut at a char boundary
/// and ends in " [cut]".
pub fn format_line(
    at: jiff::Timestamp,
    pid: u32,
    level: log::Level,
    area: &str,
    message: &str,
) -> String {
    let cut = message.len() > MAX_MESSAGE;
    let kept = &message[..message.floor_char_boundary(MAX_MESSAGE)];
    let mut line = format!("{at:.3} pid={pid} {level} {area}: ");
    for (i, part) in kept.lines().enumerate() {
        if i > 0 {
            line.push_str("\n    ");
        }
        line.push_str(part);
    }
    if cut {
        line.push_str(" [cut]");
    }
    line.push('\n');
    line
}

/// Masks every value `mask` knows, then cuts userinfo, query and fragment from each
/// `scheme://` token.
pub fn sanitize(text: &str, mask: Option<&SecretMask>) -> String {
    match mask {
        Some(mask) => cut_urls(&mask.redact(text)),
        None => cut_urls(text),
    }
}

// Each `scheme://` token keeps scheme, host, port and path; userinfo, query and fragment go.
// A token ends at whitespace, a quote, `<`, `>`, a backtick or `)`.
fn cut_urls(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(at) = rest.find("://") {
        let head = &rest[..at];
        let start = head
            .char_indices()
            .rev()
            .take_while(|(_, c)| c.is_ascii_alphanumeric() || matches!(c, '+' | '-' | '.'))
            .last()
            .map_or(at, |(i, _)| i);
        let is_url = head[start..].starts_with(|c: char| c.is_ascii_alphabetic());
        let tail = &rest[at + 3..];
        let end = tail
            .find(|c: char| c.is_whitespace() || matches!(c, '"' | '\'' | '<' | '>' | '`' | ')'))
            .unwrap_or(tail.len());
        out.push_str(&rest[..at + 3]);
        let token = &tail[..end];
        if is_url {
            let kept = &token[..token.find(['?', '#']).unwrap_or(token.len())];
            let (authority, path) = kept.split_at(kept.find('/').unwrap_or(kept.len()));
            out.push_str(
                authority
                    .rsplit_once('@')
                    .map_or(authority, |(_, host)| host),
            );
            out.push_str(path);
        } else {
            out.push_str(token);
        }
        rest = &tail[end..];
    }
    out.push_str(rest);
    out
}
