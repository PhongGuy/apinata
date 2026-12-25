//! Host normalisation, loopback detection and the per-user trust file that records which
//! hosts each collection may send to without approval, and which ones the user refused.

use crate::folder_key::{FolderKey, Pairs, Rules, grouped};
use crate::git::repo_lock::{FileLock, Polled, poll_lock};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::fs::{self, File};
use std::io::Write as _;
use std::net::{IpAddr, Ipv4Addr};
use std::path::{Path, PathBuf};
use std::sync::Once;
use std::time::Duration;
use url::{Host, Url};

/// How long a write waits for another program to finish with the same file.
const LOCK_WAIT: Duration = Duration::from_secs(2);

/// Why the trust file could not be read or written, or a host could not be recorded.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum TrustError {
    /// The platform has no configuration directory to hold the trust file.
    #[error("no configuration directory for the trusted-hosts file")]
    NoDirectory,
    /// The trust file exists but is not a version 1 trusted-hosts or script-trust document.
    #[error("{}: {message}", path.display())]
    Malformed {
        /// The trust file.
        path: PathBuf,
        /// Why it was rejected.
        message: String,
    },
    /// The trust file could not be read or written.
    #[error("{}: {message}", path.display())]
    Io {
        /// The path that failed.
        path: PathBuf,
        /// The underlying error, as text.
        message: String,
    },
    /// Another writer kept the file's lock for the whole wait, so nothing was written.
    #[error("{}: another program is changing this file; try again", path.display())]
    Busy {
        /// The file being changed, not its lock file.
        path: PathBuf,
    },
    /// The text names no host.
    #[error("not a host: {host}")]
    InvalidHost {
        /// The text as given.
        host: String,
    },
    /// A capture request names no host, too many, a bad time limit or an upstream outside
    /// its hosts.
    #[error("invalid capture request: {reason}")]
    InvalidCapture {
        /// Why it was refused.
        reason: String,
    },
}

/// Whether `ip` is a loopback address: `127.0.0.0/8`, `::1`, or an IPv4-mapped `127.0.0.0/8`.
pub fn is_loopback(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(v4) => v4.is_loopback(),
        IpAddr::V6(v6) => {
            v6.is_loopback() || v6.to_ipv4_mapped().is_some_and(|v4| v4.is_loopback())
        }
    }
}

/// The host in `input` as the URL parser reads it: lowercase, IDNA-encoded, percent-decoded,
/// IPv4 number forms expanded, IPv6 bracketed, without a trailing dot. `input` may be a bare
/// host, an authority or a whole URL. A Unix socket key, `unix:/path`, is kept as given.
/// `None` when it names no host.
pub fn normalize_host(input: &str) -> Option<String> {
    let input = input.trim();
    // A Unix socket is trusted by its path, `unix:/path`, which no URL host can spell.
    if input.starts_with("unix:/") {
        return Some(input.to_owned());
    }
    let parsed = if input.contains("://") {
        Url::parse(input).ok()
    } else {
        Url::parse(&format!("http://{input}")).ok()
    };
    let host = match parsed.as_ref().and_then(Url::host) {
        Some(host) => host.to_owned(),
        // A bare IPv6 address has colons a URL authority cannot hold unbracketed.
        None => Host::Ipv6(input.parse().ok()?),
    };
    match host {
        Host::Domain(name) => {
            let name = name.strip_suffix('.').unwrap_or(&name);
            (!name.is_empty()).then(|| name.to_owned())
        }
        // url's Display, not Rust's, so an IPv4-mapped address reads as the hop host does.
        ip => Some(ip.to_string()),
    }
}

/// `host` as a person should read it: a bracketed IPv4-mapped IPv6 address shows its IPv4
/// part dotted (`[::ffff:10.0.0.1]`, not `[::ffff:a00:1]`); anything else is unchanged. For
/// display only, never a trust key.
pub fn display_host(host: &str) -> String {
    host.strip_prefix('[')
        .and_then(|h| h.strip_suffix(']'))
        .and_then(|h| h.parse::<std::net::Ipv6Addr>().ok())
        .and_then(|ip| ip.to_ipv4_mapped())
        .map_or_else(|| host.to_owned(), |v4| format!("[::ffff:{v4}]"))
}

/// [`normalize_host`] of `input`, only when `input` is a bare host: the result must read the
/// same, ignoring case and one trailing dot, so a URL or authority never yields a host other
/// than the one a person read. Wildcards and empty labels are refused. `None` otherwise.
pub fn normalize_bare_host(input: &str) -> Option<String> {
    let input = input.trim();
    if label_fault(input).is_some() {
        return None;
    }
    let host = normalize_host(input)?;
    let bare = input.strip_suffix('.').unwrap_or(input);
    host.eq_ignore_ascii_case(bare).then_some(host)
}

/// The host to put on a trust list for what a person typed or pasted: a bare host, or the
/// host of an `http` or `https` URL without a user name. The lists hold hosts only, so a
/// port, path or query is dropped. `Err` holds why there is none, as a message.
pub fn typed_host(input: &str) -> Result<String, String> {
    if let Some(host) = normalize_bare_host(input) {
        return Ok(host);
    }
    // A user name could hide the real host behind a trusted-looking one, so it is refused.
    let url = Url::parse(input.trim()).ok().filter(|url| {
        matches!(url.scheme(), "http" | "https")
            && url.username().is_empty()
            && url.password().is_none()
    });
    url.as_ref()
        .and_then(Url::host_str)
        .and_then(normalize_host)
        .ok_or_else(|| bare_host_refusal(input))
}

/// The normalised host a hand-written refusal names, in any spelling [`normalize_host`] reads.
/// `None` when the text could have been meant for another host, so the caller must ask
/// rather than let an allowance stand.
pub(crate) fn refused_host(input: &str) -> Option<String> {
    let input = input.trim();
    if input.contains('@') {
        return None;
    }
    let host = normalize_host(input)?;
    // A list, a quoted name or a socket path parses as a host no request ever sends to.
    let plain = host.starts_with('[')
        || host
            .bytes()
            .all(|b| matches!(b, b'a'..=b'z' | b'0'..=b'9' | b'.' | b'_' | b'-'));
    if !plain || normalize_bare_host(&host).as_ref() != Some(&host) {
        return None;
    }
    // The text must be the host itself: a path or query after it may hold colons and slashes.
    let is_host = |text: &str| {
        !text.contains(['/', '\\', '?', '#', ':']) && normalize_host(text).as_ref() == Some(&host)
    };
    // The parser skips extra slashes before a host, so the checks below do too.
    let skip_slashes = |text| str::trim_start_matches(text, ['/', '\\']);
    let text = skip_slashes(input);
    // In `https:/evil.example` the parser takes the scheme for the host, and in
    // `http://unix:/run/a.sock` the socket's prefix, so the text after a scheme is read too.
    let after_scheme = text
        .split_once("://")
        .map_or(text, |(_, rest)| skip_slashes(rest));
    let scheme_as_host = [text, after_scheme]
        .into_iter()
        .filter_map(|text| text.split_once(':'))
        .any(|(before, after)| is_host(before) && !starts_with_port(after));
    // So it does in `https//evil.example`, where the colon is missing.
    let slashes_after_word = !host.contains('.')
        && text
            .split_once("//")
            .is_some_and(|(before, _)| is_host(before));
    // `10.0.0.0/8` means every address in the range, not the one the parser reads.
    let is_address = host.starts_with('[') || host.parse::<Ipv4Addr>().is_ok();
    let address_range = is_address
        && after_scheme.split_once('/').is_some_and(|(before, bits)| {
            let no_port = before.ends_with(']') || !before.contains(':');
            no_port && matches!(bits.len(), 1..=3) && bits.bytes().all(|b| b.is_ascii_digit())
        });
    (!scheme_as_host && !slashes_after_word && !address_range).then_some(host)
}

/// The key a denied entry is kept under: a Unix socket key, or its [`refused_host`].
fn denied_key(input: &str) -> Option<String> {
    if input.trim().starts_with("unix:/") {
        normalize_host(input)
    } else {
        refused_host(input)
    }
}

/// Whether `text`, what follows a host's colon, is a port and then nothing or a path, query
/// or fragment.
fn starts_with_port(text: &str) -> bool {
    let rest = text.trim_start_matches(|c: char| c.is_ascii_digit());
    rest.len() < text.len() && (rest.is_empty() || rest.starts_with(['/', '?', '#']))
}

/// Why `input` is not a bare host, as a message to show the person who typed it.
pub fn bare_host_refusal(input: &str) -> String {
    let input = input.trim();
    // The host after an `@` may be the one an attacker wants trusted; never suggest it.
    if input.contains('@') {
        return "Not a bare host: enter a bare host name, without a user name or @".to_owned();
    }
    if let Some(fault) = label_fault(input) {
        return format!("Not a bare host: {fault}");
    }
    match normalize_host(input) {
        Some(host) => format!("Not a bare host: give it as {host}"),
        None => format!("Not a host: {input}"),
    }
}

// The trust file matches hosts exactly, so a pattern or a malformed name could never match
// the host a request actually sends to.
fn label_fault(input: &str) -> Option<&'static str> {
    let name = input.strip_suffix('.').unwrap_or(input);
    if name.contains('*') {
        Some("wildcards are not supported; trust each host by name")
    } else if !name.is_empty() && !name.starts_with('[') && name.split('.').any(str::is_empty) {
        Some("a host name cannot have an empty label, such as a leading dot or two dots in a row")
    } else {
        None
    }
}

/// The per-user list of trusted and denied hosts, keyed by canonical collection root.
/// Entries whose keys spell the same folder are read as one.
/// Change the file with [`TrustStore::update`]. [`TrustStore::save`] alone replaces the whole
/// file, so it can erase a change another program saved after this store was loaded.
#[derive(Debug, Clone, PartialEq)]
#[non_exhaustive]
pub struct TrustStore {
    path: PathBuf,
    collections: BTreeMap<FolderKey, Lists>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
struct Lists {
    #[serde(default)]
    trusted: Vec<String>,
    #[serde(default)]
    denied: Vec<String>,
    /// Denied entries naming no host, as written. The file holds them in `denied`.
    #[serde(skip)]
    unreadable: Vec<String>,
}

#[derive(Serialize, Deserialize)]
struct TrustFile {
    version: u32,
    #[serde(default)]
    collections: Pairs<Lists>,
}

impl TrustStore {
    /// `<config dir>/apinata/trusted-hosts.json`, or `None` when the platform has no config dir.
    pub fn default_path() -> Option<PathBuf> {
        dirs::config_dir().map(|dir| dir.join("apinata").join("trusted-hosts.json"))
    }

    /// Load the store at [`TrustStore::default_path`].
    pub fn load_default() -> Result<TrustStore, TrustError> {
        Self::load(Self::default_path().ok_or(TrustError::NoDirectory)?)
    }

    /// Load the store at `path`; a missing file is an empty store. Hand-written entries are
    /// normalised, entries whose keys spell the same folder are read as one, and a host on both
    /// lists is denied only. A trusted entry naming no host is dropped; a denied one is kept as
    /// written and pauses its collection's trusted hosts. Fails on unreadable or bad JSON.
    pub fn load(path: impl Into<PathBuf>) -> Result<TrustStore, TrustError> {
        let path = path.into();
        let text = match fs::read_to_string(&path) {
            Ok(text) => text,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Self::empty(path)),
            Err(e) => {
                return Err(TrustError::Io {
                    path,
                    message: e.to_string(),
                });
            }
        };
        let malformed = |message: String| TrustError::Malformed {
            path: path.clone(),
            message,
        };
        let file: TrustFile = serde_json::from_str(&text).map_err(|e| malformed(e.to_string()))?;
        if file.version != 1 {
            return Err(malformed(format!("unsupported version {}", file.version)));
        }
        let collections = grouped(file.collections, Rules::HERE)
            .into_iter()
            .map(|(root, entries)| {
                let mut written = Lists::default();
                for entry in entries {
                    written.trusted.extend(entry.trusted);
                    written.denied.extend(entry.denied);
                }
                let mut lists = Lists::default();
                for entry in written.denied {
                    match denied_key(&entry) {
                        Some(host) => push_new(&mut lists.denied, host),
                        None => lists.unreadable.push(entry),
                    }
                }
                for host in written.trusted.iter().filter_map(|h| normalize_host(h)) {
                    if !lists.denied.contains(&host) {
                        push_new(&mut lists.trusted, host);
                    }
                }
                (root, lists)
            })
            .collect();
        Ok(TrustStore { path, collections })
    }

    /// Change the file at `path` under its lock, so no other program's change is lost: load it,
    /// run `change`, and save if the store now differs. Writes nothing when the lock, the load
    /// or `change` fails; [`TrustError::Busy`] when another writer keeps the lock for two
    /// seconds. `change` must not update the same file.
    pub fn update<R>(
        path: impl Into<PathBuf>,
        change: impl FnOnce(&mut TrustStore) -> Result<R, TrustError>,
    ) -> Result<R, TrustError> {
        let path = path.into();
        with_lock(&path, || {
            let loaded = Self::load(&path)?;
            let mut store = loaded.clone();
            let out = change(&mut store)?;
            if store != loaded {
                store.save()?;
            }
            Ok(out)
        })
    }

    /// An empty store that [`TrustStore::save`] writes to `path`.
    pub fn empty(path: impl Into<PathBuf>) -> TrustStore {
        TrustStore {
            path: path.into(),
            collections: BTreeMap::new(),
        }
    }

    /// The file this store loads from and saves to.
    pub fn path(&self) -> &Path {
        &self.path
    }

    /// The key `collection`'s entry has in the file, as spelled there; the one the next save gives
    /// it when several entries were merged, or when it has no entry yet.
    pub fn stored_key(&self, collection: &Path) -> String {
        let key = folder_key(collection);
        let stored = self.collections.get_key_value(&key);
        stored.map_or(&key, |(found, _)| found).as_str().to_owned()
    }

    /// Whether `host` is on `collection`'s trusted list. Exact match, no wildcards. Always
    /// `false` while the collection has an unreadable denied entry
    /// ([`TrustStore::unreadable_denied`]).
    pub fn is_trusted(&self, collection: &Path, host: &str) -> bool {
        // The unreadable entry may have been meant for this very host.
        self.lists(collection)
            .is_some_and(|l| l.unreadable.is_empty())
            && self.contains(collection, host, |l| &l.trusted)
    }

    /// Whether `host` is on `collection`'s denied list.
    pub fn is_denied(&self, collection: &Path, host: &str) -> bool {
        self.contains(collection, host, |l| &l.denied)
    }

    /// `collection`'s trusted hosts, normalised, in the order they were added. They are listed
    /// even while an unreadable denied entry pauses them.
    pub fn trusted(&self, collection: &Path) -> Vec<String> {
        self.lists(collection)
            .map(|l| l.trusted.clone())
            .unwrap_or_default()
    }

    /// `collection`'s denied hosts, normalised, in the order they were added. Entries naming no
    /// host are in [`TrustStore::unreadable_denied`] instead.
    pub fn denied(&self, collection: &Path) -> Vec<String> {
        self.lists(collection)
            .map(|l| l.denied.clone())
            .unwrap_or_default()
    }

    /// `collection`'s denied entries that name no host, as written, in file order. While there
    /// are any, no host is trusted for the collection.
    pub fn unreadable_denied(&self, collection: &Path) -> Vec<String> {
        self.lists(collection)
            .map(|l| l.unreadable.clone())
            .unwrap_or_default()
    }

    /// Trust `host` for `collection`, taking it off the denied list. Fails without a
    /// change when `host` names no host, or while an unreadable denied entry pauses the list.
    pub fn trust(&mut self, collection: &Path, host: &str) -> Result<(), TrustError> {
        let host = normalize_host(host).ok_or_else(|| invalid_host(host))?;
        if let Some(raw) = self.lists(collection).and_then(|l| l.unreadable.first()) {
            return Err(TrustError::Malformed {
                path: self.path.clone(),
                message: format!(
                    "remove the denied entry \"{raw}\" first: it names no host, so trusted \
                     hosts are paused"
                ),
            });
        }
        let lists = self.collections.entry(folder_key(collection)).or_default();
        lists.denied.retain(|h| *h != host);
        push_new(&mut lists.trusted, host);
        Ok(())
    }

    /// Deny `host` for `collection`, taking it off the trusted list. Fails without a
    /// change when `host` could not be read back as one host.
    pub fn deny(&mut self, collection: &Path, host: &str) -> Result<(), TrustError> {
        let host = denied_key(host).ok_or_else(|| invalid_host(host))?;
        let lists = self.collections.entry(folder_key(collection)).or_default();
        lists.trusted.retain(|h| *h != host);
        push_new(&mut lists.denied, host);
        Ok(())
    }

    /// Take `host`, exactly as [`TrustStore::trusted`] lists it, off `collection`'s trusted list
    /// alone; `true` when it was there. No denied entry changes, not even an unreadable one of
    /// the same text, so this never lifts a refusal.
    pub fn untrust(&mut self, collection: &Path, host: &str) -> bool {
        let Some(lists) = self.collections.get_mut(&folder_key(collection)) else {
            return false;
        };
        let before = lists.trusted.len();
        lists.trusted.retain(|h| h != host);
        before != lists.trusted.len()
    }

    /// Take `host` off both of `collection`'s lists; `true` when it was on either.
    /// Text equal to an unreadable denied entry removes that entry, and never the denied host
    /// it might also parse to.
    pub fn remove(&mut self, collection: &Path, host: &str) -> bool {
        let Some(lists) = self.collections.get_mut(&folder_key(collection)) else {
            return false;
        };
        if lists.unreadable.iter().any(|raw| raw == host) {
            lists.unreadable.retain(|raw| raw != host);
            lists.trusted.retain(|h| h != host);
            return true;
        }
        let Some(host) = normalize_host(host) else {
            return false;
        };
        let before = lists.trusted.len() + lists.denied.len();
        lists.trusted.retain(|h| *h != host);
        lists.denied.retain(|h| *h != host);
        before != lists.trusted.len() + lists.denied.len()
    }

    /// Write the store to its path atomically as pretty JSON, creating the directory and
    /// dropping collections with no entries. Unreadable denied entries are written as they
    /// were, after the denied hosts.
    pub fn save(&self) -> Result<(), TrustError> {
        // Sorted by the keys the file shows, not by the text they are compared by.
        let collections: BTreeMap<String, Lists> = self
            .collections
            .iter()
            .map(|(root, l)| {
                let mut lists = l.clone();
                lists.denied.append(&mut lists.unreadable);
                (root.as_str().to_owned(), lists)
            })
            .filter(|(_, l)| !l.trusted.is_empty() || !l.denied.is_empty())
            .collect();
        let file = TrustFile {
            version: 1,
            collections: Pairs(collections.into_iter().collect()),
        };
        let mut bytes = serde_json::to_vec_pretty(&file).map_err(|e| TrustError::Io {
            path: self.path.clone(),
            message: e.to_string(),
        })?;
        bytes.push(b'\n');
        write_atomic(&self.path, &bytes)
    }

    fn lists(&self, collection: &Path) -> Option<&Lists> {
        self.collections.get(&folder_key(collection))
    }

    fn contains(&self, collection: &Path, host: &str, list: fn(&Lists) -> &Vec<String>) -> bool {
        match (normalize_host(host), self.lists(collection)) {
            (Some(host), Some(lists)) => list(lists).contains(&host),
            _ => false,
        }
    }
}

/// The canonical collection root as text, falling back to the path as given, as
/// `Collection::secret_key` does.
pub(crate) fn key(collection: &Path) -> String {
    let root = fs::canonicalize(collection).unwrap_or_else(|_| collection.to_path_buf());
    root.to_string_lossy().into_owned()
}

/// The [`key`] of `collection`, equal to every other spelling of it that text alone can show.
pub(crate) fn folder_key(collection: &Path) -> FolderKey {
    FolderKey::new(&key(collection), Rules::HERE)
}

fn invalid_host(host: &str) -> TrustError {
    TrustError::InvalidHost {
        host: host.to_owned(),
    }
}

fn push_new(hosts: &mut Vec<String>, host: String) {
    if !hosts.contains(&host) {
        hosts.push(host);
    }
}

/// Runs `body` while holding an exclusive lock on a sidecar lock file beside `path`'s target,
/// so writers in any process take turns. Fails with [`TrustError::Busy`], without running
/// `body`, when another holder keeps the lock for two seconds. Not reentrant: a `body` that
/// locks the same file gets `Busy` too.
pub(crate) fn with_lock<R>(
    path: &Path,
    body: impl FnOnce() -> Result<R, TrustError>,
) -> Result<R, TrustError> {
    let lock = |file: &File| poll_lock(file, LOCK_WAIT, Duration::from_millis(20));
    with_lock_by(path, lock, body)
}

/// [`with_lock`], with `lock` making the attempt on the opened lock file. Where the filesystem
/// has no locks, `body` runs unlocked and that is reported once per process.
fn with_lock_by<R>(
    path: &Path,
    lock: impl FnOnce(&File) -> Polled,
    body: impl FnOnce() -> Result<R, TrustError>,
) -> Result<R, TrustError> {
    // Lock beside the file `write_atomic` actually replaces, so a symlinked file shares one
    // lock with writers that name its target directly.
    let target = symlink_target(path);
    let mut lock_name = target.file_name().unwrap_or_default().to_os_string();
    lock_name.push(".lock");
    let lock_path = target.with_file_name(lock_name);
    let io = |e: std::io::Error| TrustError::Io {
        path: lock_path.clone(),
        message: e.to_string(),
    };
    if let Some(dir) = lock_path.parent().filter(|p| !p.as_os_str().is_empty()) {
        fs::create_dir_all(dir).map_err(io)?;
    }
    let file = File::options()
        .create(true)
        .truncate(false)
        .write(true)
        .open(&lock_path)
        .map_err(io)?;
    let _held = match lock(&file) {
        Polled::Held => Some(FileLock(file)),
        Polled::Busy => {
            return Err(TrustError::Busy {
                path: path.to_path_buf(),
            });
        }
        Polled::Unsupported(e) => {
            static UNSUPPORTED: Once = Once::new();
            UNSUPPORTED.call_once(|| {
                eprintln!(
                    "apinata: {} cannot be locked ({e}); going on unlocked",
                    path.display()
                );
            });
            None
        }
    };
    body()
}

/// Replace `path` with `bytes` through a uniquely named hidden sibling and a rename, so a
/// reader never sees a half-written file and concurrent writers never share a temporary.
/// A symlinked `path` is written through to its target, keeping the link. Creates the parent
/// directory; removes the temporary on failure.
pub(crate) fn write_atomic(path: &Path, bytes: &[u8]) -> Result<(), TrustError> {
    let io = |at: &Path, e: std::io::Error| TrustError::Io {
        path: at.to_path_buf(),
        message: e.to_string(),
    };
    let path = &symlink_target(path);
    let parent = path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    fs::create_dir_all(parent).map_err(|e| io(parent, e))?;
    let name = path
        .file_name()
        .map_or_else(String::new, |n| n.to_string_lossy().into_owned());
    // The NamedTempFile deletes itself if the write or the rename fails.
    let mut temp = tempfile::Builder::new()
        .prefix(&format!(".{name}."))
        .suffix(".apinata-tmp")
        .tempfile_in(parent)
        .map_err(|e| io(parent, e))?;
    temp.write_all(bytes).map_err(|e| io(path, e))?;
    // Synced before the rename, so a power cut never leaves the new name on an empty file.
    temp.as_file().sync_all().map_err(|e| io(path, e))?;
    crate::file_replace::persist_over(temp, path).map_err(|e| io(path, e))
}

/// The file a write to `path` should replace: `path` itself, or the end of its symlink
/// chain (which may not exist yet), so a link a user manages keeps pointing at the data.
pub(crate) fn symlink_target(path: &Path) -> PathBuf {
    let mut current = path.to_path_buf();
    // Bounded like the kernel's own limit, so a symlink loop ends instead of spinning.
    for _ in 0..40 {
        let Ok(next) = fs::read_link(&current) else {
            break;
        };
        current = match current.parent() {
            Some(dir) if next.is_relative() => dir.join(next),
            _ => next,
        };
    }
    current
}

#[cfg(test)]
mod tests {
    use super::{poll_lock, refused_host, with_lock_by};
    use crate::git::repo_lock::Polled;
    use std::fs::File;
    use std::path::PathBuf;
    use std::time::Duration;

    #[test]
    fn a_refused_host_is_read_however_it_is_written() {
        for (input, host) in [
            ("evil.example", "evil.example"),
            ("EVIL.Example", "evil.example"),
            ("evil.example.", "evil.example"),
            ("  evil.example ", "evil.example"),
            ("https://evil.example", "evil.example"),
            ("https://evil.example:8443/v1?x=1", "evil.example"),
            ("evil.example:8080", "evil.example"),
            ("evil.example:8080 ", "evil.example"),
            (" https://evil.example ", "evil.example"),
            ("evil.example/openapi.json", "evil.example"),
            ("my_host-1.example", "my_host-1.example"),
            ("bücher.example", "xn--bcher-kva.example"),
            ("xn--bcher-kva.example", "xn--bcher-kva.example"),
            ("0x7f.1", "127.0.0.1"),
            ("::1", "[::1]"),
            ("[::1]", "[::1]"),
            ("https://[::1]:8443/a", "[::1]"),
            ("http", "http"),
            ("https", "https"),
            ("api.example.com:8080/x", "api.example.com"),
            ("2001:db8::1", "[2001:db8::1]"),
            ("api.example.com//x", "api.example.com"),
            ("https://localhost//x", "localhost"),
            ("localhost/x", "localhost"),
            ("HTTPS.", "https"),
            ("Unix", "unix"),
            ("https://example.com:8443/x", "example.com"),
            ("http://[::1]:8080/x", "[::1]"),
            ("https://unix/x", "unix"),
            ("http://localhost:3000", "localhost"),
            ("https://example.com/items:batch", "example.com"),
            ("https://example.com/#a:b", "example.com"),
            ("https://example.com/?u=http://x", "example.com"),
            ("example.com/items:batch", "example.com"),
            ("localhost/a//b", "localhost"),
            ("localhost:3000//x", "localhost"),
            ("10.0.0.1/v1", "10.0.0.1"),
            ("10.0.0.1:8080/24", "10.0.0.1"),
            ("10.0.0.1/24/x", "10.0.0.1"),
            ("api.example.com/24", "api.example.com"),
        ] {
            assert_eq!(refused_host(input).as_deref(), Some(host), "{input:?}");
        }
    }

    #[test]
    fn a_refusal_that_names_no_single_host_is_unreadable() {
        for input in [
            "",
            "   ",
            "*",
            "*.example.com",
            "https://*.example.com/",
            "a..b",
            "evil.example..",
            ".evil.example",
            "a.example,b.example",
            "a.example, b.example",
            "a.example;b.example",
            "\"evil.example\"",
            "'evil.example'",
            "exa mple",
            "user@evil.example",
            "good.example@evil.example",
            "https:/evil.example/openapi.json",
            "http:/evil.example",
            "https:evil.example",
            "https:\\\\evil.example",
            "https:/x",
            "https.:/x",
            "wss:/x",
            "grpcs:x",
            "grpcs:/x",
            "Unix:/x",
            "example.com:",
            "https//evil.example",
            "wss//evil.example",
            "localhost//x",
            "unix:/var/run/docker.sock",
            "Unix:/var/run/docker.sock",
            "[::1",
            "http://unix:/run/a.sock:/v1",
            "ht\ttp://unix:/run/a.sock:/v1",
            "https://https:/x",
            "https://example.com:/x",
            "///https//evil.example",
            "////https:/evil.example",
            "192.168.1.0/24",
            "10.0.0.0/8",
            " 10.0.0.0/8 ",
            "https://10.0.0.0/8",
            "2001:db8::/32",
            "[2001:db8::]/32",
        ] {
            assert_eq!(refused_host(input), None, "{input:?}");
        }
    }

    // The child half runs the two writes; the parent reads what they printed.
    #[test]
    fn a_filesystem_without_locks_is_written_unlocked_and_reported_once() {
        const CHILD: &str = "APINATA_TEST_UNLOCKED_DIR";
        if let Some(dir) = std::env::var_os(CHILD) {
            let path = PathBuf::from(dir).join("trusted-hosts.json");
            for n in 0..2 {
                let no_locks =
                    |_: &File| Polled::Unsupported(std::io::Error::other("no locks here"));
                assert_eq!(with_lock_by(&path, no_locks, || Ok(n)), Ok(n));
            }
            return;
        }
        let dir = tempfile::TempDir::new().unwrap();
        let out = std::process::Command::new(std::env::current_exe().unwrap())
            .args([
                "trust::tests::a_filesystem_without_locks_is_written_unlocked_and_reported_once",
                "--exact",
                "--nocapture",
            ])
            .env(CHILD, dir.path())
            .output()
            .unwrap();
        let err = String::from_utf8_lossy(&out.stderr);
        assert!(out.status.success(), "{err}");
        let line = format!(
            "apinata: {} cannot be locked (no locks here); going on unlocked",
            dir.path().join("trusted-hosts.json").display()
        );
        assert_eq!(err.matches(&line).count(), 1, "{err}");
    }

    // A child forked during the write shares the open lock file, as this copy does, so closing our
    // own handle would not end the lock.
    #[test]
    fn the_lock_ends_with_the_body_while_a_copy_of_its_file_is_open() {
        let dir = tempfile::TempDir::new().unwrap();
        let path = dir.path().join("t.json");
        let mut copy = None;
        let lock = |file: &File| {
            copy = Some(file.try_clone().unwrap());
            poll_lock(file, Duration::ZERO, Duration::from_millis(20))
        };
        with_lock_by(&path, lock, || Ok(())).unwrap();
        let next = File::options()
            .write(true)
            .open(dir.path().join("t.json.lock"))
            .unwrap();
        assert!(next.try_lock().is_ok(), "the lock outlived the write");
        drop(copy);
    }
}
