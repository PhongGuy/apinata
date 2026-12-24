//! The per-user script trust file: whether each collection may run scripts, the exact script
//! texts the user approved for agent-driven sends, whether its requests may read files outside
//! it, whether its scripts may load packages and reach its files, which scripts a person
//! reviewed for that, and what those scripts loaded, keyed by canonical collection root.

use crate::description_origin::DescriptionOrigin;
use crate::file_access::FileAccess;
use crate::mcp::launch::{LaunchConsent, key_path, read_key, read_or_make_key, revoke_consents};
use crate::mcp::target::McpTarget;
use crate::script::{ScriptFs, WriteFolderError};
use crate::trust::{TrustError, display_host, key, refused_host, symlink_target, write_atomic};
use serde::de::{MapAccess, Visitor};
use serde::{Deserialize, Deserializer, Serialize, Serializer};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::fs;
use std::path::{Component, Path, PathBuf};

/// Lowercase hex SHA-256 of the text's UTF-8 bytes.
pub fn script_hash(text: &str) -> String {
    digest(text.as_bytes())
}

/// Lowercase hex SHA-256 of `bytes`.
pub(crate) fn digest(bytes: &[u8]) -> String {
    Sha256::digest(bytes)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

/// Whether `hash` has the shape [`script_hash`] produces: 64 lowercase hex digits.
pub(crate) fn is_script_hash(hash: &str) -> bool {
    hash.len() == 64 && hash.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

/// What a collection's granted scripts last resolved and loaded: each `(from, specifier)` pair's
/// resolved path (`None` when nothing was found) and each loaded file's digest (`None` when it
/// was absent). Paths are `/`-separated and relative to the collection root.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
#[non_exhaustive]
pub struct ModuleRecord {
    resolutions: BTreeMap<(String, String), Option<String>>,
    files: BTreeMap<String, Option<String>>,
}

impl ModuleRecord {
    /// An empty record.
    pub fn new() -> ModuleRecord {
        ModuleRecord::default()
    }

    /// What `specifier` resolved to from the folder `from`: `None` when unrecorded,
    /// `Some(None)` when it was recorded as not found.
    pub fn resolution(&self, from: &str, specifier: &str) -> Option<Option<&str>> {
        self.resolutions
            .get(&(from.to_owned(), specifier.to_owned()))
            .map(Option::as_deref)
    }

    /// The recorded digest of `path`: `None` when unrecorded, `Some(None)` when it was absent.
    pub fn file(&self, path: &str) -> Option<Option<&str>> {
        self.files.get(path).map(Option::as_deref)
    }

    /// Record what `specifier` resolved to from `from`, replacing any earlier value.
    pub fn set_resolution(&mut self, from: String, specifier: String, path: Option<String>) {
        self.resolutions.insert((from, specifier), path);
    }

    /// Record `path`'s digest, or `None` for an absent file, replacing any earlier value.
    pub fn set_file(&mut self, path: String, digest: Option<String>) {
        self.files.insert(path, digest);
    }

    /// Whether nothing is recorded.
    pub fn is_empty(&self) -> bool {
        self.resolutions.is_empty() && self.files.is_empty()
    }

    pub(crate) fn resolutions(&self) -> impl Iterator<Item = (&str, &str, Option<&str>)> {
        self.resolutions
            .iter()
            .map(|((from, spec), path)| (from.as_str(), spec.as_str(), path.as_deref()))
    }

    pub(crate) fn files(&self) -> impl Iterator<Item = (&str, Option<&str>)> {
        self.files
            .iter()
            .map(|(path, digest)| (path.as_str(), digest.as_deref()))
    }

    /// Copies in the entries the trust file can hold, so memory and disk always agree;
    /// `replace` lets a given value win over a recorded one, otherwise the recorded one stays.
    fn merge_storable(&mut self, other: &ModuleRecord, replace: bool) {
        for (from, spec, path) in other.resolutions() {
            let pair = (from.to_owned(), spec.to_owned());
            if storable_resolution(from, spec, path)
                && (replace || !self.resolutions.contains_key(&pair))
            {
                self.resolutions.insert(pair, path.map(str::to_owned));
            }
        }
        for (path, digest) in other.files() {
            if storable_file(path, digest) && (replace || !self.files.contains_key(path)) {
                self.set_file(path.to_owned(), digest.map(str::to_owned));
            }
        }
    }
}

/// Whether a recorded path is a plain collection-relative `/` path: non-empty, no root,
/// backslash, empty, `.` or `..` segment, and no drive in its first segment.
fn record_path(p: &str) -> bool {
    !p.is_empty()
        && !p.starts_with('/')
        && !p.contains('\\')
        && p.split('/')
            .all(|seg| !seg.is_empty() && seg != "." && seg != "..")
        && !p.split('/').next().is_some_and(|first| first.contains(':'))
}

fn storable_resolution(from: &str, specifier: &str, path: Option<&str>) -> bool {
    (from.is_empty() || record_path(from)) && !specifier.is_empty() && path.is_none_or(record_path)
}

fn storable_file(path: &str, digest: Option<&str>) -> bool {
    record_path(path) && digest.is_none_or(is_script_hash)
}

/// Reads the on-disk `resolutions` and `modules` maps loosely: a value of the wrong type or
/// shape drops that entry, never the file.
fn read_record(
    resolutions: Option<&serde_json::Value>,
    modules: Option<&serde_json::Value>,
) -> ModuleRecord {
    let optional_str = |v: &serde_json::Value| match v {
        serde_json::Value::Null => Some(None),
        serde_json::Value::String(s) => Some(Some(s.clone())),
        _ => None,
    };
    let mut loose = ModuleRecord::new();
    for (from, specs) in resolutions
        .and_then(|v| v.as_object())
        .into_iter()
        .flatten()
    {
        for (spec, path) in specs.as_object().into_iter().flatten() {
            if let Some(path) = optional_str(path) {
                loose.set_resolution(from.clone(), spec.clone(), path);
            }
        }
    }
    for (path, digest) in modules.and_then(|v| v.as_object()).into_iter().flatten() {
        if let Some(digest) = optional_str(digest) {
            loose.set_file(path.clone(), digest);
        }
    }
    let mut record = ModuleRecord::new();
    record.merge_storable(&loose, true);
    record
}

/// The on-disk `resolutions` and `modules` maps, each `None` when empty.
fn record_values(record: &ModuleRecord) -> (Option<serde_json::Value>, Option<serde_json::Value>) {
    let mut resolutions = serde_json::Map::new();
    for (from, spec, path) in record.resolutions() {
        let specs = resolutions
            .entry(from.to_owned())
            .or_insert_with(|| serde_json::Value::Object(serde_json::Map::new()));
        if let serde_json::Value::Object(specs) = specs {
            specs.insert(spec.to_owned(), path.into());
        }
    }
    let modules: serde_json::Map<_, _> = record
        .files()
        .map(|(path, digest)| (path.to_owned(), digest.into()))
        .collect();
    let object = |map: serde_json::Map<String, serde_json::Value>| {
        (!map.is_empty()).then_some(serde_json::Value::Object(map))
    };
    (object(resolutions), object(modules))
}

/// Whether a collection's scripts may run.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum ScriptDecision {
    /// Scripts run.
    Allowed,
    /// Scripts never run.
    Blocked,
}

impl ScriptDecision {
    fn name(self) -> &'static str {
        match self {
            ScriptDecision::Allowed => "allowed",
            ScriptDecision::Blocked => "blocked",
        }
    }
}

/// One kept answer about fetching a collection's OpenAPI description.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum ContractAnswer {
    /// Links on this address are fetched without asking.
    Allowed(DescriptionOrigin),
    /// Nothing is fetched from this host, whatever the scheme or port.
    Never(String),
}

impl ContractAnswer {
    /// The address or host as a person reads it.
    pub fn shown(&self) -> String {
        match self {
            ContractAnswer::Allowed(origin) => origin.shown(),
            ContractAnswer::Never(host) => display_host(host),
        }
    }

    /// Whether this answer decides about fetching `link`; never for a link with no origin.
    pub fn covers(&self, link: &str) -> bool {
        DescriptionOrigin::of(link).is_some_and(|of_link| match self {
            ContractAnswer::Allowed(origin) => *origin == of_link,
            ContractAnswer::Never(host) => host == of_link.host(),
        })
    }
}

/// The per-user script decisions and approved script hashes, keyed by canonical collection
/// root. Changes stay in memory until [`ScriptTrust::save`]; saving replaces the file.
#[derive(Debug, Clone, PartialEq)]
#[non_exhaustive]
pub struct ScriptTrust {
    path: PathBuf,
    collections: BTreeMap<String, Entry>,
}

#[derive(Debug, Clone, Default, PartialEq)]
struct Entry {
    decision: Option<ScriptDecision>,
    approved: BTreeSet<String>,
    granted: BTreeSet<String>,
    files: FileAccess,
    packages: bool,
    fs: ScriptFs,
    modules: ModuleRecord,
    launches: BTreeSet<String>,
    contract_never: BTreeSet<String>,
    contract_origins: BTreeSet<DescriptionOrigin>,
}

// Values are read loosely so a hand-edited entry degrades to "absent" rather than failing
// the whole file: an unknown decision or a malformed hash can only lose trust.
#[derive(Serialize, Deserialize)]
struct TrustFile {
    version: u32,
    #[serde(default)]
    collections: BTreeMap<String, EntryFile>,
}

#[derive(Serialize, Deserialize)]
struct EntryFile {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    scripts: Option<serde_json::Value>,
    #[serde(default)]
    approved: Vec<serde_json::Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    files: Option<serde_json::Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    packages: Option<serde_json::Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    fs: Option<serde_json::Value>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    granted: Vec<serde_json::Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    resolutions: Option<serde_json::Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    modules: Option<serde_json::Value>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    approved_launches: Vec<serde_json::Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    contract_hosts: Option<HostAnswers>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    contract_origins: Option<serde_json::Value>,
}

/// The on-disk `contract_hosts`: an object, or any other value a hand edit left there.
#[derive(Serialize, Deserialize)]
#[serde(untagged)]
enum HostAnswers {
    Object(AnswerPairs),
    Other(serde_json::Value),
}

/// An object's pairs in written order. A JSON map keeps only the last of two equal keys, which
/// would let a `true` hide the `false` before it.
struct AnswerPairs(Vec<(String, serde_json::Value)>);

impl Serialize for AnswerPairs {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.collect_map(self.0.iter().map(|(host, answer)| (host, answer)))
    }
}

impl<'de> Deserialize<'de> for AnswerPairs {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct Pairs;

        impl<'de> Visitor<'de> for Pairs {
            type Value = AnswerPairs;

            fn expecting(&self, f: &mut fmt::Formatter) -> fmt::Result {
                f.write_str("an object")
            }

            fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<AnswerPairs, A::Error> {
                let mut pairs = Vec::new();
                while let Some(pair) = map.next_entry()? {
                    pairs.push(pair);
                }
                Ok(AnswerPairs(pairs))
            }
        }

        deserializer.deserialize_map(Pairs)
    }
}

/// What a collection's `contract_hosts` refuses.
#[derive(Default)]
struct Refusals {
    never: BTreeSet<String>,
    /// Hosts whose answer is no boolean: asked about again.
    unclear: BTreeSet<String>,
    /// Some entry names no host we can read, so it may have been meant for any of them.
    unreadable: bool,
}

impl Refusals {
    fn read(hosts: Option<&HostAnswers>) -> Refusals {
        let mut refusals = Refusals::default();
        let pairs = match hosts {
            None => return refusals,
            Some(HostAnswers::Object(AnswerPairs(pairs))) => pairs,
            Some(HostAnswers::Other(_)) => {
                refusals.unreadable = true;
                return refusals;
            }
        };
        for (host, answer) in pairs {
            // A `true` allows nothing, since an allowance covers one address and never a host.
            if answer.as_bool() == Some(true) {
                continue;
            }
            match refused_host(host) {
                None => refusals.unreadable = true,
                Some(host) if answer.is_boolean() => {
                    refusals.never.insert(host);
                }
                Some(host) => {
                    refusals.unclear.insert(host);
                }
            }
        }
        refusals
    }

    /// Whether an address allowed on `host` still stands beside these refusals.
    fn spare(&self, host: &str) -> bool {
        !self.unreadable && !self.never.contains(host) && !self.unclear.contains(host)
    }
}

impl ScriptTrust {
    /// `<config dir>/apinata/script-trust.json`, or `None` when the platform has no config dir.
    pub fn default_path() -> Option<PathBuf> {
        dirs::config_dir().map(|dir| dir.join("apinata").join("script-trust.json"))
    }

    /// Load the trust file at [`ScriptTrust::default_path`].
    pub fn load_default() -> Result<ScriptTrust, TrustError> {
        Self::load(Self::default_path().ok_or(TrustError::NoDirectory)?)
    }

    /// Load the trust file at `path`; a missing file is empty. Unknown decisions read as
    /// undecided and malformed hashes are dropped. A refused host is read in any spelling that
    /// names one host; a refusal that can't be read drops its collection's allowed addresses,
    /// so the person is asked again. Fails on unreadable, non-JSON or non-version-1 files.
    pub fn load(path: impl Into<PathBuf>) -> Result<ScriptTrust, TrustError> {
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
        let collections = file
            .collections
            .into_iter()
            .map(|(root, entry)| {
                let decision = match entry.scripts.as_ref().and_then(|v| v.as_str()) {
                    Some("allowed") => Some(ScriptDecision::Allowed),
                    Some("blocked") => Some(ScriptDecision::Blocked),
                    _ => None,
                };
                let hashes = |values: &[serde_json::Value]| {
                    values
                        .iter()
                        .filter_map(|v| v.as_str())
                        .filter(|h| is_script_hash(h))
                        .map(str::to_owned)
                        .collect()
                };
                let approved = hashes(&entry.approved);
                let granted = hashes(&entry.granted);
                let launches = hashes(&entry.approved_launches);
                let modules = read_record(entry.resolutions.as_ref(), entry.modules.as_ref());
                // Only the exact word lifts the default; anything else keeps files inside.
                let files = match entry.files.as_ref().and_then(|v| v.as_str()) {
                    Some("anywhere") => FileAccess::Anywhere,
                    _ => FileAccess::Collection,
                };
                let packages = entry.packages.as_ref().and_then(|v| v.as_str()) == Some("allowed");
                let fs = entry.fs.as_ref().map_or(ScriptFs::Off, fs_grant);
                // A `false` is a Never however its host is spelled. A refusal that cannot be
                // read clears the allowances it may have been meant for, so the person is asked.
                let refusals = Refusals::read(entry.contract_hosts.as_ref());
                // Only an address in its own written form is kept; a path, query, user name or
                // other scheme reads as unanswered. An address a refusal touches is dropped
                // too, so lifting the Never never revives an answer nobody gave.
                let contract_origins = entry
                    .contract_origins
                    .as_ref()
                    .and_then(|v| v.as_array())
                    .into_iter()
                    .flatten()
                    .filter_map(|v| v.as_str())
                    .filter_map(|text| {
                        DescriptionOrigin::of(text).filter(|o| o.to_string() == text)
                    })
                    .filter(|o| refusals.spare(o.host()))
                    .collect();
                (
                    root,
                    Entry {
                        decision,
                        approved,
                        granted,
                        files,
                        packages,
                        fs,
                        modules,
                        launches,
                        contract_never: refusals.never,
                        contract_origins,
                    },
                )
            })
            .collect();
        Ok(ScriptTrust { path, collections })
    }

    /// Loads the trust file at `path`, applies `change`, and saves it, all while holding an
    /// exclusive lock on a sidecar lock file, so concurrent writers in any process never lose
    /// one another's changes. A file that fails to load is neither changed nor written. The
    /// lock is not reentrant: `change` must not call `update` on the same file, or it deadlocks.
    pub fn update<R>(
        path: impl Into<PathBuf>,
        change: impl FnOnce(&mut ScriptTrust) -> R,
    ) -> Result<R, TrustError> {
        let path = path.into();
        // Lock beside the file `save` actually replaces, so a symlinked trust file shares
        // one lock with writers that name its target directly.
        let target = symlink_target(&path);
        let mut lock_name = target.file_name().unwrap_or_default().to_os_string();
        lock_name.push(".lock");
        let lock = target.with_file_name(lock_name);
        let io = |at: &Path, e: std::io::Error| TrustError::Io {
            path: at.to_path_buf(),
            message: e.to_string(),
        };
        if let Some(dir) = lock.parent().filter(|p| !p.as_os_str().is_empty()) {
            fs::create_dir_all(dir).map_err(|e| io(&lock, e))?;
        }
        let guard = fs::OpenOptions::new()
            .create(true)
            .truncate(false)
            .write(true)
            .open(&lock)
            .map_err(|e| io(&lock, e))?;
        guard.lock().map_err(|e| io(&lock, e))?;
        let mut trust = Self::load(path)?;
        let out = change(&mut trust);
        trust.save()?;
        drop(guard);
        Ok(out)
    }

    /// An empty trust file that [`ScriptTrust::save`] writes to `path`.
    pub fn empty(path: impl Into<PathBuf>) -> ScriptTrust {
        ScriptTrust {
            path: path.into(),
            collections: BTreeMap::new(),
        }
    }

    /// The file this loads from and saves to.
    pub fn path(&self) -> &Path {
        &self.path
    }

    /// `collection`'s decision, or `None` when the user has not decided.
    pub fn decision(&self, collection: &Path) -> Option<ScriptDecision> {
        self.collections
            .get(&key(collection))
            .and_then(|e| e.decision)
    }

    /// Where `collection`'s requests may read the files they name; inside it until set.
    pub fn file_access(&self, collection: &Path) -> FileAccess {
        self.collections
            .get(&key(collection))
            .map_or(FileAccess::Collection, |e| e.files)
    }

    /// Record where `collection`'s requests may read the files they name.
    pub fn set_file_access(&mut self, collection: &Path, access: FileAccess) {
        self.collections.entry(key(collection)).or_default().files = access;
    }

    /// Whether `collection`'s scripts may load packages; not until set.
    pub fn packages(&self, collection: &Path) -> bool {
        self.collections
            .get(&key(collection))
            .is_some_and(|e| e.packages)
    }

    /// Record whether `collection`'s scripts may load packages.
    pub fn set_packages(&mut self, collection: &Path, allowed: bool) {
        self.collections
            .entry(key(collection))
            .or_default()
            .packages = allowed;
    }

    /// What `collection`'s scripts may do with its files; nothing until set.
    pub fn script_fs(&self, collection: &Path) -> ScriptFs {
        self.collections
            .get(&key(collection))
            .map_or(ScriptFs::Off, |e| e.fs.clone())
    }

    /// Record what `collection`'s scripts may do with its files. A write folder is stored only
    /// as a relative, UTF-8 path of plain names, so the file reads the same on every platform;
    /// an absolute folder inside the collection is stored relative to it, and any other folder
    /// errors and leaves the stored grant as it was.
    pub fn set_script_fs(
        &mut self,
        collection: &Path,
        mut fs: ScriptFs,
    ) -> Result<(), WriteFolderError> {
        if let ScriptFs::ReadWrite(folder) = &mut fs {
            if folder.is_absolute() {
                *folder = inside_collection(collection, folder)?;
            }
            storable_folder(folder)?;
        }
        self.collections.entry(key(collection)).or_default().fs = fs;
        Ok(())
    }

    /// Record `collection`'s decision; `None` makes it undecided. Approvals are kept.
    pub fn set_decision(&mut self, collection: &Path, decision: Option<ScriptDecision>) {
        self.collections
            .entry(key(collection))
            .or_default()
            .decision = decision;
    }

    /// Whether `hash` is approved for `collection`.
    pub fn is_approved(&self, collection: &Path, hash: &str) -> bool {
        self.collections
            .get(&key(collection))
            .is_some_and(|e| e.approved.contains(hash))
    }

    /// `collection`'s approved hashes.
    pub fn approved(&self, collection: &Path) -> BTreeSet<String> {
        self.collections
            .get(&key(collection))
            .map(|e| e.approved.clone())
            .unwrap_or_default()
    }

    /// Approve `hashes` for `collection`, ignoring any that are not [`script_hash`] values.
    pub fn approve<S: AsRef<str>>(
        &mut self,
        collection: &Path,
        hashes: impl IntoIterator<Item = S>,
    ) {
        let entry = self.collections.entry(key(collection)).or_default();
        entry.approved.extend(
            hashes
                .into_iter()
                .map(|h| h.as_ref().to_owned())
                .filter(|h| is_script_hash(h)),
        );
    }

    /// `collection`'s granted hashes: scripts a person reviewed for packages and files.
    pub fn granted(&self, collection: &Path) -> BTreeSet<String> {
        self.collections
            .get(&key(collection))
            .map(|e| e.granted.clone())
            .unwrap_or_default()
    }

    /// Grant `hashes` for `collection` and approve them too, ignoring any that are not
    /// [`script_hash`] values.
    pub fn grant<S: AsRef<str>>(&mut self, collection: &Path, hashes: impl IntoIterator<Item = S>) {
        let entry = self.collections.entry(key(collection)).or_default();
        for hash in hashes.into_iter().map(|h| h.as_ref().to_owned()) {
            if is_script_hash(&hash) {
                entry.approved.insert(hash.clone());
                entry.granted.insert(hash);
            }
        }
    }

    /// What `collection`'s granted scripts last resolved and loaded.
    pub fn module_record(&self, collection: &Path) -> ModuleRecord {
        self.collections
            .get(&key(collection))
            .map(|e| e.modules.clone())
            .unwrap_or_default()
    }

    /// Merge what a run saw first into `collection`'s record: each given pair and file is
    /// added only when unrecorded, so a value another run recorded or a person accepted
    /// meanwhile stays. Entries the trust file could not hold are dropped.
    pub fn record_modules(&mut self, collection: &Path, record: &ModuleRecord) {
        self.collections
            .entry(key(collection))
            .or_default()
            .modules
            .merge_storable(record, false);
    }

    /// Write the module changes a person accepted into `collection`'s record: each given
    /// pair and file replaces its recorded value, and entries the trust file could not hold
    /// are dropped.
    pub fn accept_modules(&mut self, collection: &Path, record: &ModuleRecord) {
        self.collections
            .entry(key(collection))
            .or_default()
            .modules
            .merge_storable(record, true);
    }

    /// Records `target`'s launch for `collection` under the install key, making the key when
    /// it is missing or invalid. Does nothing for an HTTP target. Saved by `save`.
    pub fn approve_launch(
        &mut self,
        collection: &Path,
        target: &McpTarget,
    ) -> Result<(), TrustError> {
        if target.launch().is_none() {
            return Ok(());
        }
        let install_key = read_or_make_key(&key_path(&self.path))?;
        if let Some(digest) = target.launch_digest(&install_key) {
            let entry = self.collections.entry(key(collection)).or_default();
            entry.launches.insert(digest);
        }
        Ok(())
    }

    /// A consent for `target` when its launch is recorded for `collection` under a readable key.
    pub fn launch_consent(&self, collection: &Path, target: &McpTarget) -> Option<LaunchConsent> {
        let launch = target.launch()?;
        let install_key = read_key(&key_path(&self.path))?;
        let digest = target.launch_digest(&install_key)?;
        self.collections
            .get(&key(collection))
            .is_some_and(|e| e.launches.contains(&digest))
            .then(|| LaunchConsent::approved(collection, launch))
            .flatten()
    }

    /// Forgets every approved launch of `collection` and revokes the consents already made
    /// for it in this process; other trust is kept.
    pub fn forget_launches(&mut self, collection: &Path) {
        revoke_consents(collection);
        if let Some(entry) = self.collections.get_mut(&key(collection)) {
            entry.launches.clear();
        }
    }

    /// Whether fetching the collection's OpenAPI description from `origin` was refused
    /// (`Some(false)`, a Never on its host) or allowed (`Some(true)`, that address only);
    /// `None` when never answered. A Never wins over any allowed address on the host.
    pub fn contract_fetch_origin(
        &self,
        collection: &Path,
        origin: &DescriptionOrigin,
    ) -> Option<bool> {
        let entry = self.collections.get(&key(collection))?;
        if entry.contract_never.contains(origin.host()) {
            return Some(false);
        }
        entry.contract_origins.contains(origin).then_some(true)
    }

    /// `Some(true)` allows `origin` and drops any answer kept for its host; `Some(false)`
    /// refuses its whole host and drops every address allowed on it; `None` forgets the
    /// address and its host's answer. Saved by `save`.
    pub fn set_contract_fetch_origin(
        &mut self,
        collection: &Path,
        origin: &DescriptionOrigin,
        answer: Option<bool>,
    ) {
        let host = origin.host();
        match answer {
            Some(true) => {
                let entry = self.collections.entry(key(collection)).or_default();
                entry.contract_never.remove(host);
                entry.contract_origins.insert(origin.clone());
            }
            Some(false) => {
                let entry = self.collections.entry(key(collection)).or_default();
                entry.contract_origins.retain(|kept| kept.host() != host);
                entry.contract_never.insert(host.to_owned());
            }
            None => {
                if let Some(entry) = self.collections.get_mut(&key(collection)) {
                    entry.contract_never.remove(host);
                    entry.contract_origins.remove(origin);
                }
            }
        }
    }

    /// `collection`'s kept description fetch answers: allowed addresses first, then refused
    /// hosts, each sorted by its stored text.
    pub fn contract_answers(&self, collection: &Path) -> Vec<ContractAnswer> {
        let Some(entry) = self.collections.get(&key(collection)) else {
            return Vec::new();
        };
        // The set orders a host before its port, which is not the order of the written text.
        let mut origins: Vec<_> = entry.contract_origins.iter().cloned().collect();
        origins.sort_by_cached_key(ToString::to_string);
        let never = entry.contract_never.iter().cloned();
        (origins.into_iter().map(ContractAnswer::Allowed))
            .chain(never.map(ContractAnswer::Never))
            .collect()
    }

    /// Removes exactly `answer` from `collection`'s answers, leaving any other answer on the
    /// same host; does nothing when it is gone. Saved by `save`.
    pub fn forget_contract_answer(&mut self, collection: &Path, answer: &ContractAnswer) {
        let Some(entry) = self.collections.get_mut(&key(collection)) else {
            return;
        };
        match answer {
            ContractAnswer::Allowed(origin) => entry.contract_origins.remove(origin),
            ContractAnswer::Never(host) => entry.contract_never.remove(host),
        };
    }

    /// Write the file atomically as pretty JSON, creating the directory and dropping
    /// collections with no decision, no approvals or grants, files kept inside, no capability
    /// grants, no module record, no approved launches and no description fetch answers.
    pub fn save(&self) -> Result<(), TrustError> {
        let collections = self
            .collections
            .iter()
            .filter(|(_, e)| {
                e.decision.is_some()
                    || !e.approved.is_empty()
                    || e.files != FileAccess::Collection
                    || e.packages
                    || e.fs != ScriptFs::Off
                    || !e.granted.is_empty()
                    || !e.modules.is_empty()
                    || !e.launches.is_empty()
                    || !e.contract_never.is_empty()
                    || !e.contract_origins.is_empty()
            })
            .map(|(root, e)| {
                let (resolutions, modules) = record_values(&e.modules);
                let entry = EntryFile {
                    scripts: e.decision.map(|d| d.name().into()),
                    approved: e.approved.iter().map(|h| h.as_str().into()).collect(),
                    files: (e.files == FileAccess::Anywhere).then(|| "anywhere".into()),
                    packages: e.packages.then(|| "allowed".into()),
                    fs: fs_value(&e.fs),
                    granted: e.granted.iter().map(|h| h.as_str().into()).collect(),
                    resolutions,
                    modules,
                    approved_launches: e.launches.iter().map(|h| h.as_str().into()).collect(),
                    contract_hosts: (!e.contract_never.is_empty()).then(|| {
                        let never = e.contract_never.iter();
                        HostAnswers::Object(AnswerPairs(
                            never.map(|h| (h.clone(), false.into())).collect(),
                        ))
                    }),
                    contract_origins: (!e.contract_origins.is_empty()).then(|| {
                        let keys: Vec<String> =
                            e.contract_origins.iter().map(ToString::to_string).collect();
                        serde_json::json!(keys)
                    }),
                };
                (root.clone(), entry)
            })
            .collect();
        let file = TrustFile {
            version: 1,
            collections,
        };
        let mut bytes = serde_json::to_vec_pretty(&file).map_err(|e| TrustError::Io {
            path: self.path.clone(),
            message: e.to_string(),
        })?;
        bytes.push(b'\n');
        write_atomic(&self.path, &bytes)
    }
}

/// Reads an `fs` grant; only `"read"` or an object holding exactly a string `write` folder lifts
/// the default.
fn fs_grant(value: &serde_json::Value) -> ScriptFs {
    match value {
        serde_json::Value::String(s) if s == "read" => ScriptFs::Read,
        serde_json::Value::Object(map) if map.len() == 1 => match map.get("write") {
            Some(serde_json::Value::String(folder)) => ScriptFs::ReadWrite(folder.into()),
            _ => ScriptFs::Off,
        },
        _ => ScriptFs::Off,
    }
}

/// `folder` relative to `collection`, as given or canonical, since the write check accepts an
/// absolute folder inside the root and a picker hands one back.
fn inside_collection(collection: &Path, folder: &Path) -> Result<PathBuf, WriteFolderError> {
    let canonical = fs::canonicalize(collection).ok();
    std::iter::once(collection)
        .chain(canonical.as_deref())
        .find_map(|root| folder.strip_prefix(root).ok())
        .map(Path::to_path_buf)
        .ok_or(WriteFolderError::Outside)
}

/// Whether `folder` survives the `/`-joined form unchanged: no root or drive, no `.` or `..`,
/// every name UTF-8, and no backslash a Windows reader would split on.
fn storable_folder(folder: &Path) -> Result<(), WriteFolderError> {
    for component in folder.components() {
        match component {
            // `components` keeps a `.` only at the front, where it would store no folder name.
            Component::Prefix(_)
            | Component::RootDir
            | Component::ParentDir
            | Component::CurDir => return Err(WriteFolderError::Outside),
            Component::Normal(_) => {}
        }
        let name = component
            .as_os_str()
            .to_str()
            .ok_or(WriteFolderError::NotUnicode)?;
        if name.contains('\\') {
            return Err(WriteFolderError::Alias);
        }
    }
    Ok(())
}

/// The on-disk `fs` grant, with the folder `/`-separated so the file reads the same on every
/// platform; `None` when off.
fn fs_value(fs: &ScriptFs) -> Option<serde_json::Value> {
    match fs {
        ScriptFs::Off => None,
        ScriptFs::Read => Some("read".into()),
        ScriptFs::ReadWrite(folder) => {
            let names: Vec<_> = folder
                .components()
                .map(|c| c.as_os_str().to_string_lossy())
                .collect();
            Some(serde_json::json!({ "write": names.join("/") }))
        }
    }
}
