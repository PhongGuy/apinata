//! [`KeychainStore`]: secrets in the platform keychain through `keyring-core`, one entry per
//! variable under service `apinata`, the account being [`SecretKey`]'s three parts.

use crate::secrets::{SecretError, SecretKey, SecretStore};
use keyring_core::{CredentialStore, Entry, Error};
use std::collections::{HashMap, HashSet};
use std::fmt;
use std::path::{Path, PathBuf};
use std::sync::Arc;

const SERVICE: &str = "apinata";

/// How many times one delete asks for a name before it gives up.
const DELETE_LIMIT: usize = 100;

/// The platform keychain: Secret Service on Linux, the login keychain on macOS and the
/// Credential Manager on Windows.
#[non_exhaustive]
pub struct KeychainStore {
    store: Arc<CredentialStore>,
    /// The service every entry is kept under: `SERVICE` outside tests.
    service: &'static str,
    /// Whether names that differ only in case reach one entry, as in the Credential Manager. A
    /// write under a second spelling hides the first entry instead of replacing it; one under a
    /// third is reported as done and is not seen.
    ignores_case: bool,
}

impl KeychainStore {
    /// Open the platform keychain. Fails with [`SecretError::Unavailable`] on a platform without
    /// one or when it cannot be reached.
    pub fn new() -> Result<KeychainStore, SecretError> {
        let store = platform_store().map_err(map_error)?;
        Ok(KeychainStore {
            store,
            service: SERVICE,
            ignores_case: cfg!(windows),
        })
    }

    /// A store over an injected credential store, so tests need no real keyring.
    #[cfg(test)]
    fn with_store(store: Arc<CredentialStore>) -> KeychainStore {
        KeychainStore {
            store,
            service: SERVICE,
            ignores_case: false,
        }
    }

    /// As `with_store`, over a store that ignores case in names.
    #[cfg(test)]
    pub(crate) fn ignoring_case(store: Arc<CredentialStore>) -> KeychainStore {
        KeychainStore {
            ignores_case: true,
            ..KeychainStore::with_store(store)
        }
    }

    fn entry(&self, key: &SecretKey) -> Result<Entry, SecretError> {
        self.entry_named(&account(key))
    }

    fn entry_named(&self, account: &str) -> Result<Entry, SecretError> {
        self.store
            .build(self.service, account, None)
            .map_err(map_error)
    }

    /// The full name of the visible entry that `account` reaches, or `None` when it reaches none.
    fn stored_name(&self, account: &str) -> Result<Option<StoredName>, SecretError> {
        let attributes = match self.entry_named(account)?.get_attributes() {
            Ok(attributes) => attributes,
            Err(Error::NoEntry) => return Ok(None),
            Err(e) => return Err(map_error(e)),
        };
        // Only the target name follows the visible entry; the user name keeps its first spelling.
        let name = attributes
            .get("target_name")
            .and_then(|target| target.strip_suffix(self.service)?.strip_suffix('.'))
            .and_then(StoredName::parse);
        match name {
            Some(name) => Ok(Some(name)),
            None => Err(SecretError::Failed {
                message: "the stored entry has no readable name".to_owned(),
            }),
        }
    }

    /// Remove every entry that `account` reaches. Where case is ignored each delete can uncover an
    /// older entry, so it is repeated until nothing is found.
    fn delete_all(&self, account: &str) -> Result<(), SecretError> {
        let entry = self.entry_named(account)?;
        for _ in 0..DELETE_LIMIT {
            match entry.delete_credential() {
                Ok(()) if self.ignores_case => {}
                Ok(()) | Err(Error::NoEntry) => return Ok(()),
                Err(e) => return Err(map_error(e)),
            }
        }
        Err(SecretError::Failed {
            message: format!("the value is still stored after {DELETE_LIMIT} tries to remove it"),
        })
    }

    /// Move a secret found under the legacy account to the current one, in the spelling it has. The
    /// new entry is written before the old one goes, so a failure never loses the secret; both
    /// steps are best-effort.
    fn migrate(&self, key: &SecretKey, legacy: &str, value: &str) {
        let written = self
            .entry_of(key)
            .and_then(|key| self.entry(&key)?.set_password(value).map_err(map_error));
        if written.is_ok() {
            let _ = self.delete_all(legacy);
        }
    }
}

/// The name an entry is stored under, as the store spells it.
struct StoredName {
    account: String,
    environment: String,
    variable: String,
}

impl StoredName {
    /// `None` when `account` is not one this app writes.
    fn parse(account: &str) -> Option<StoredName> {
        let [_, environment, variable] = serde_json::from_str::<[String; 3]>(account).ok()?;
        Some(StoredName {
            account: account.to_owned(),
            environment,
            variable,
        })
    }
}

#[cfg(target_os = "linux")]
fn platform_store() -> keyring_core::Result<Arc<CredentialStore>> {
    Ok(zbus_secret_service_keyring_store::Store::new()?)
}

#[cfg(target_os = "macos")]
fn platform_store() -> keyring_core::Result<Arc<CredentialStore>> {
    Ok(apple_native_keyring_store::keychain::Store::new()?)
}

#[cfg(windows)]
fn platform_store() -> keyring_core::Result<Arc<CredentialStore>> {
    Ok(windows_native_keyring_store::Store::new()?)
}

#[cfg(not(any(target_os = "linux", target_os = "macos", windows)))]
fn platform_store() -> keyring_core::Result<Arc<CredentialStore>> {
    Err(Error::NoDefaultStore)
}

impl SecretStore for KeychainStore {
    fn get(&self, key: &SecretKey) -> Result<Option<String>, SecretError> {
        match self.entry(key)?.get_password() {
            Ok(value) => return Ok(Some(value)),
            Err(Error::NoEntry) => {}
            Err(e) => return Err(map_error(e)),
        }
        // Secrets saved before the verbatim prefix was dropped sit under the old account name.
        let Some(legacy) = legacy_account(key) else {
            return Ok(None);
        };
        match self.entry_named(&legacy)?.get_password() {
            Ok(value) => {
                self.migrate(key, &legacy, &value);
                Ok(Some(value))
            }
            Err(Error::NoEntry) => Ok(None),
            Err(e) => Err(map_error(e)),
        }
    }

    fn set(&self, key: &SecretKey, value: &str) -> Result<(), SecretError> {
        let mut account = account(key);
        // Under another spelling the write would hide the stored entry, or be hidden by it.
        if self.ignores_case
            && let Some(stored) = self.stored_name(&account)?
        {
            account = stored.account;
        }
        self.entry_named(&account)?
            .set_password(value)
            .map_err(map_error)
    }

    fn delete(&self, key: &SecretKey) -> Result<(), SecretError> {
        // The legacy entry goes too, or the fallback in `get` would bring the secret back. It goes
        // first, so that a failure in between leaves the current value in place.
        if let Some(legacy) = legacy_account(key) {
            self.delete_all(&legacy)?;
        }
        self.delete_all(&account(key))
    }

    fn entry_of(&self, key: &SecretKey) -> Result<SecretKey, SecretError> {
        if !self.ignores_case {
            return Ok(key.clone());
        }
        // The same order as in `get`, so the answer names the entry that is read.
        for account in [Some(account(key)), legacy_account(key)]
            .into_iter()
            .flatten()
        {
            if let Some(stored) = self.stored_name(&account)? {
                let collection = key.collection.clone();
                return Ok(SecretKey::new(
                    collection,
                    stored.environment,
                    stored.variable,
                ));
            }
        }
        Ok(key.clone())
    }

    fn list(&self, collection: &Path) -> Result<Vec<SecretKey>, SecretError> {
        let lossy = collection.to_string_lossy();
        let [current, given] = [account_path(&strip_verbatim(&lossy)), account_path(&lossy)];
        // Whether another folder path is this root in another case, asked once for each path.
        let mut same_root = HashMap::new();
        let spec = search_spec(self.service);
        let spec = spec.iter().map(|(k, v)| (*k, v.as_str())).collect();
        let mut seen = HashSet::new();
        let mut keys = Vec::new();
        for entry in self.store.search(&spec).map_err(map_error)? {
            // No specifiers is a foreign item, or a locked one the search failed to unlock; a
            // skip can hide an orphan but never offers a live secret.
            let Some((service, account)) = entry.get_specifiers() else {
                continue;
            };
            if service != self.service {
                continue;
            }
            let Ok([path, environment, variable]) = serde_json::from_str::<[String; 3]>(&account)
            else {
                continue;
            };
            let key = SecretKey::new(collection, environment, variable);
            let ours = if path == current || path == given {
                true
            } else if !self.ignores_case {
                false
            } else if let Some(&known) = same_root.get(&path) {
                known
            } else {
                // Only the form that has a prefix just as the path does can reach the entry.
                let prefixed = unprefixed(&path) != path;
                let form = if prefixed { &given } else { &current };
                let stored = self.stored_name(&account_for(form, &key))?;
                let same = stored.is_some_and(|stored| stored.account == account);
                same_root.insert(path, same);
                same
            };
            if ours && seen.insert((key.environment.clone(), key.variable.clone())) {
                keys.push(key);
            }
        }
        Ok(keys)
    }

    fn list_roots(&self) -> Result<Vec<PathBuf>, SecretError> {
        let spec = search_spec(self.service);
        let spec = spec.iter().map(|(k, v)| (*k, v.as_str())).collect();
        let mut roots = HashSet::new();
        for entry in self.store.search(&spec).map_err(map_error)? {
            // The same skips as `list`; an empty path is a per-install key, not a collection.
            let Some((service, account)) = entry.get_specifiers() else {
                continue;
            };
            if service != self.service {
                continue;
            }
            let Ok([path, _, _]) = serde_json::from_str::<[String; 3]>(&account) else {
                continue;
            };
            if !path.is_empty() {
                roots.insert(PathBuf::from(unprefixed(&path)));
            }
        }
        Ok(roots.into_iter().collect())
    }
}

/// An account's path without the verbatim prefix a legacy account kept, so both name one root.
fn unprefixed(path: &str) -> String {
    if let Some(rest) = path.strip_prefix("//?/UNC/") {
        return format!("//{rest}");
    }
    match path.strip_prefix("//?/") {
        Some(rest) if rest.as_bytes().get(1) == Some(&b':') => rest.to_owned(),
        _ => path.to_owned(),
    }
}

/// What the platform's `search` accepts: Windows takes only a regex on the target name.
fn search_spec(service: &str) -> HashMap<&'static str, String> {
    #[cfg(windows)]
    return HashMap::from([("pattern", format!(r"\.{service}$"))]);
    #[cfg(not(windows))]
    HashMap::from([("service", service.to_owned())])
}

/// The keychain account for `key`: a JSON array of its three parts, the path with forward
/// slashes as Bruno keys its secrets. A Windows verbatim prefix is dropped first, so a
/// canonical path and the same path as typed give one key.
fn account(key: &SecretKey) -> String {
    let lossy = key.collection.to_string_lossy();
    account_for(&strip_verbatim(&lossy), key)
}

/// The account name saved before the verbatim prefix was dropped, or `None` when the path has
/// no prefix and the two names are the same.
fn legacy_account(key: &SecretKey) -> Option<String> {
    let lossy = key.collection.to_string_lossy();
    if strip_verbatim(&lossy) == lossy {
        return None;
    }
    Some(account_for(&lossy, key))
}

fn account_for(path: &str, key: &SecretKey) -> String {
    serde_json::json!([account_path(path), key.environment, key.variable]).to_string()
}

fn account_path(path: &str) -> String {
    path.replace('\\', "/")
}

/// `path` without a leading `\\?\` (drive) or `\\?\UNC\` (share) prefix, which Windows adds to
/// canonical paths.
fn strip_verbatim(path: &str) -> std::borrow::Cow<'_, str> {
    if let Some(rest) = path.strip_prefix(r"\\?\UNC\") {
        return format!(r"\\{rest}").into();
    }
    match path.strip_prefix(r"\\?\") {
        Some(rest) if rest.as_bytes().get(1) == Some(&b':') => rest.into(),
        _ => path.into(),
    }
}

/// Some `keyring_core` errors carry the stored bytes, so those get a fixed message instead of
/// their own text.
fn map_error(error: Error) -> SecretError {
    let message = match &error {
        Error::BadEncoding(_) => "the stored value is not UTF-8".to_owned(),
        Error::BadDataFormat(..) => "the stored value is malformed".to_owned(),
        Error::Ambiguous(items) => format!("{} entries match", items.len()),
        other => other.to_string(),
    };
    match error {
        Error::NoStorageAccess(_) | Error::PlatformFailure(_) | Error::NoDefaultStore => {
            SecretError::Unavailable { message }
        }
        _ => SecretError::Failed { message },
    }
}

impl fmt::Debug for KeychainStore {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("KeychainStore { .. }")
    }
}

#[cfg(test)]
pub(crate) mod stacked;

#[cfg(test)]
mod tests {
    use super::stacked::{Stacked, Third};
    use super::*;

    #[test]
    fn the_account_is_a_json_array_with_forward_slashes() {
        let key = SecretKey::new(r"C:\work\api", "dev", "token");
        assert_eq!(account(&key), r#"["C:/work/api","dev","token"]"#);
        let key = SecretKey::new("/home/u/c", "a \"b\"", "t");
        assert_eq!(account(&key), r#"["/home/u/c","a \"b\"","t"]"#);
    }

    #[test]
    fn the_verbatim_prefix_does_not_change_the_account() {
        let plain = account(&SecretKey::new(r"C:\work\api", "dev", "t"));
        let verbatim = account(&SecretKey::new(r"\\?\C:\work\api", "dev", "t"));
        assert_eq!(plain, verbatim);
        let unc = account(&SecretKey::new(r"\\?\UNC\srv\share\c", "dev", "t"));
        assert_eq!(unc, account(&SecretKey::new(r"\\srv\share\c", "dev", "t")));
        // Only a leading prefix goes; a device path that is not a drive stays as given.
        let device = account(&SecretKey::new(r"\\?\Volume{1}\c", "dev", "t"));
        assert!(device.contains("//?/Volume{1}/c"), "{device}");
    }

    fn store() -> (KeychainStore, Arc<CredentialStore>) {
        let inner = keyring_core::mock::Store::new().unwrap();
        (
            KeychainStore::with_store(Arc::<keyring_core::mock::Store>::clone(&inner)),
            inner,
        )
    }

    fn put(store: &Arc<CredentialStore>, account: &str, value: &str) {
        let entry = store.build(SERVICE, account, None).unwrap();
        entry.set_password(value).unwrap();
    }

    fn read(store: &Arc<CredentialStore>, account: &str) -> Option<String> {
        store
            .build(SERVICE, account, None)
            .unwrap()
            .get_password()
            .ok()
    }

    fn verbatim_key() -> SecretKey {
        SecretKey::new(r"\\?\C:\work\api", "dev", "t")
    }

    #[test]
    fn the_legacy_account_keeps_the_prefix_and_only_exists_when_it_differs() {
        assert_eq!(
            legacy_account(&verbatim_key()).as_deref(),
            Some(r#"["//?/C:/work/api","dev","t"]"#)
        );
        assert_eq!(
            legacy_account(&SecretKey::new(r"C:\work\api", "dev", "t")),
            None
        );
        assert_eq!(
            legacy_account(&SecretKey::new("/home/u/c", "dev", "t")),
            None
        );
    }

    #[test]
    fn a_hit_on_the_legacy_account_migrates_to_the_new_one() {
        let (keychain, raw) = store();
        let key = verbatim_key();
        let old = legacy_account(&key).unwrap();
        put(&raw, &old, "s3cret");
        assert_eq!(keychain.get(&key).unwrap().as_deref(), Some("s3cret"));
        assert_eq!(read(&raw, &account(&key)).as_deref(), Some("s3cret"));
        assert_eq!(read(&raw, &old), None);
    }

    #[test]
    fn the_new_account_wins_over_the_legacy_one() {
        let (keychain, raw) = store();
        let key = verbatim_key();
        let old = legacy_account(&key).unwrap();
        put(&raw, &old, "old");
        put(&raw, &account(&key), "new");
        assert_eq!(keychain.get(&key).unwrap().as_deref(), Some("new"));
        assert_eq!(read(&raw, &old).as_deref(), Some("old"));
    }

    #[test]
    fn a_miss_on_both_accounts_is_none() {
        let (keychain, _raw) = store();
        assert_eq!(keychain.get(&verbatim_key()).unwrap(), None);
    }

    #[test]
    fn delete_clears_both_accounts() {
        let (keychain, raw) = store();
        let key = verbatim_key();
        let old = legacy_account(&key).unwrap();
        put(&raw, &old, "old");
        put(&raw, &account(&key), "new");
        keychain.delete(&key).unwrap();
        assert_eq!(read(&raw, &old), None);
        assert_eq!(keychain.get(&key).unwrap(), None);
    }

    fn listed(keychain: &KeychainStore, root: &str) -> Vec<(String, String)> {
        let mut got: Vec<_> = keychain
            .list(std::path::Path::new(root))
            .unwrap()
            .into_iter()
            .map(|k| {
                assert_eq!(k.collection, std::path::Path::new(root));
                (k.environment, k.variable)
            })
            .collect();
        got.sort();
        got
    }

    #[test]
    fn list_finds_the_collection_in_every_environment() {
        let (keychain, raw) = store();
        put(&raw, r#"["/home/u/c","dev","a"]"#, "1");
        put(&raw, r#"["/home/u/c","prod","b"]"#, "2");
        put(&raw, r#"["/home/u/other","dev","c"]"#, "3");
        let got = listed(&keychain, "/home/u/c");
        assert_eq!(
            got,
            [("dev".into(), "a".into()), ("prod".into(), "b".into())]
        );
    }

    #[test]
    fn list_skips_other_services_and_accounts_it_did_not_write() {
        let (keychain, raw) = store();
        // The mock's search matches service as a substring, so this one reaches the check.
        let foreign = raw
            .build("not-apinata", r#"["/home/u/c","dev","x"]"#, None)
            .unwrap();
        foreign.set_password("no").unwrap();
        put(&raw, "not json", "no");
        put(&raw, r#"["/home/u/c","dev"]"#, "no");
        put(&raw, r#"["/home/u/c","dev",3]"#, "no");
        assert!(listed(&keychain, "/home/u/c").is_empty());
    }

    #[test]
    fn list_never_lists_the_empty_path_keys() {
        let (keychain, raw) = store();
        put(&raw, r#"["","","oauth2-token-key"]"#, "k");
        put(&raw, r#"["","app","proxy-password"]"#, "k");
        assert!(listed(&keychain, "/home/u/c").is_empty());
    }

    #[test]
    fn list_reports_a_legacy_and_a_current_account_once() {
        let (keychain, raw) = store();
        let key = verbatim_key();
        put(&raw, &legacy_account(&key).unwrap(), "old");
        put(&raw, &account(&key), "new");
        assert_eq!(
            listed(&keychain, r"\\?\C:\work\api"),
            [("dev".to_owned(), "t".to_owned())]
        );
        let only_old = SecretKey::new(r"\\?\C:\work\api", "stage", "u");
        put(&raw, &legacy_account(&only_old).unwrap(), "old");
        assert_eq!(listed(&keychain, r"\\?\C:\work\api").len(), 2);
    }

    fn roots(keychain: &KeychainStore) -> Vec<std::path::PathBuf> {
        let mut got = keychain.list_roots().unwrap();
        got.sort();
        got
    }

    #[test]
    fn list_roots_names_each_root_once_without_foreign_or_per_install_entries() {
        let (keychain, raw) = store();
        put(&raw, r#"["/home/u/c","dev","a"]"#, "1");
        put(&raw, r#"["/home/u/c","prod","b"]"#, "2");
        put(&raw, r#"["/home/u/old","dev","c"]"#, "3");
        put(&raw, r#"["","","oauth2-token-key"]"#, "k");
        put(&raw, r#"["","app","proxy-password"]"#, "k");
        put(&raw, "not json", "no");
        put(&raw, r#"["/home/u/x","dev"]"#, "no");
        let foreign = raw
            .build("not-apinata", r#"["/home/u/y","dev","x"]"#, None)
            .unwrap();
        foreign.set_password("no").unwrap();
        assert_eq!(
            roots(&keychain),
            [
                std::path::PathBuf::from("/home/u/c"),
                std::path::PathBuf::from("/home/u/old")
            ]
        );
    }

    #[test]
    fn list_roots_folds_a_legacy_account_into_its_root() {
        let (keychain, raw) = store();
        let key = verbatim_key();
        put(&raw, &legacy_account(&key).unwrap(), "old");
        put(&raw, &account(&key), "new");
        assert_eq!(roots(&keychain), [std::path::PathBuf::from("C:/work/api")]);
    }

    #[test]
    fn list_roots_reads_no_value() {
        let (keychain, raw) = store();
        put(&raw, r#"["/home/u/c","dev","a"]"#, "1");
        let entry = raw
            .build(SERVICE, r#"["/home/u/c","dev","a"]"#, None)
            .unwrap();
        let cred = entry
            .as_any()
            .downcast_ref::<keyring_core::mock::Cred>()
            .unwrap();
        cred.set_error(Error::Invalid("armed".into(), "armed".into()));
        assert_eq!(roots(&keychain).len(), 1);
        assert!(entry.get_password().is_err());
    }

    #[test]
    fn list_reads_no_value() {
        let (keychain, raw) = store();
        put(&raw, r#"["/home/u/c","dev","a"]"#, "1");
        let entry = raw
            .build(SERVICE, r#"["/home/u/c","dev","a"]"#, None)
            .unwrap();
        // A mock error is spent by the first read, so one still armed proves list made none.
        let cred = entry
            .as_any()
            .downcast_ref::<keyring_core::mock::Cred>()
            .unwrap();
        cred.set_error(Error::Invalid("armed".into(), "armed".into()));
        assert_eq!(listed(&keychain, "/home/u/c").len(), 1);
        assert!(entry.get_password().is_err());
    }

    #[test]
    fn a_store_with_its_own_service_sees_no_entry_of_the_apps() {
        let (keychain, raw) = store();
        let own = KeychainStore {
            store: Arc::clone(&raw),
            service: "case-test",
            ignores_case: false,
        };
        let key = SecretKey::new("/home/u/c", "dev", "a");
        keychain.set(&key, "app").unwrap();
        // Listed first: the mock store keeps an empty entry for each name it is asked about.
        assert!(listed(&own, "/home/u/c").is_empty());
        own.set(&SecretKey::new("/home/u/own", "dev", "a"), "own")
            .unwrap();
        assert_eq!(own.list_roots().unwrap(), [PathBuf::from("/home/u/own")]);
        assert_eq!(own.get(&key).unwrap(), None);
        own.set(&key, "own").unwrap();
        own.delete(&key).unwrap();
        assert_eq!(keychain.get(&key).unwrap().as_deref(), Some("app"));
    }

    /// `dev` and `Dev` under one root, and a stacked store behind the keychain.
    fn two_cases() -> (Stacked, KeychainStore, SecretKey, SecretKey) {
        let raw = Stacked::new(true);
        let keychain = KeychainStore::ignoring_case(raw.store());
        let old = SecretKey::new("/home/u/c", "dev", "token");
        let new = SecretKey::new("/home/u/c", "Dev", "token");
        (raw, keychain, old, new)
    }

    /// Writes as every earlier version did: under the spelling asked for.
    fn put_as_before(keychain: &KeychainStore, key: &SecretKey, value: &str) {
        keychain.entry(key).unwrap().set_password(value).unwrap();
    }

    /// Writes as the versions did that kept the verbatim prefix in the account.
    fn put_with_prefix(keychain: &KeychainStore, key: &SecretKey, value: &str) {
        let legacy = legacy_account(key).unwrap();
        let entry = keychain.entry_named(&legacy).unwrap();
        entry.set_password(value).unwrap();
    }

    fn both(keychain: &KeychainStore, a: &SecretKey, b: &SecretKey) -> [Option<String>; 2] {
        [a, b].map(|key| keychain.get(key).unwrap())
    }

    fn twice(value: &str) -> [Option<String>; 2] {
        [Some(value.to_owned()), Some(value.to_owned())]
    }

    // What the Credential Manager was measured to do, on every system. Only the deletes after the
    // write under the hidden name were not measured by themselves: there, `KeychainStore` was seen
    // to clear everything.
    #[test]
    fn the_stacked_store_behaves_as_the_credential_manager() {
        for (old, new) in [("dev", "Dev"), ("caf\u{e9}", "CAF\u{c9}")] {
            let raw = Stacked::new(true).store();
            let entry = |name: &str| raw.build("s", name, None).unwrap();
            let set = |name: &str, value: &str| entry(name).set_password(value).unwrap();
            let delete = |name: &str| entry(name).delete_credential();
            let reads = || [old, new].map(|name| entry(name).get_password().ok());
            let names = || -> Vec<String> {
                let found = raw.search(&HashMap::new()).unwrap();
                (found.iter())
                    .map(|e| e.get_specifiers().unwrap().1)
                    .collect()
            };
            // Only the old one stored: both names read it, and a delete under the new takes it.
            set(old, "1");
            assert_eq!((names(), reads()), (vec![old.to_owned()], twice("1")));
            delete(new).unwrap();
            assert_eq!((names(), reads()), (vec![], [None, None]));
            // A write under the new name hides the old entry; a delete under either brings it back.
            for deleted in [new, old] {
                set(old, "1");
                set(new, "2");
                assert_eq!((names(), reads()), (vec![new.to_owned()], twice("2")));
                let said = entry(old).get_attributes().unwrap();
                assert_eq!(said["target_name"], format!("{new}.s"));
                assert_eq!(said["username"], old);
                delete(deleted).unwrap();
                assert_eq!((names(), reads()), (vec![old.to_owned()], twice("1")));
                delete(old).unwrap();
            }
            // Deleted before the write, there is one entry.
            set(old, "1");
            delete(old).unwrap();
            set(new, "2");
            delete(new).unwrap();
            assert_eq!(reads(), [None, None]);
            // A write under the hidden name reports success and is not seen.
            set(old, "1");
            set(new, "2");
            set(old, "3");
            assert_eq!((names(), reads()), (vec![new.to_owned()], twice("2")));
            delete(new).unwrap();
            assert_eq!(reads(), twice("3"));
            delete(new).unwrap();
            assert!(matches!(delete(new), Err(Error::NoEntry)));
        }
        // These pairs are two entries each.
        for (a, b) in [("\u{3bf}\u{3c2}", "\u{3bf}\u{3c3}"), ("k", "\u{212a}")] {
            let raw = Stacked::new(true).store();
            let entry = |name: &str| raw.build("s", name, None).unwrap();
            entry(a).set_password("1").unwrap();
            assert!(matches!(entry(b).get_password(), Err(Error::NoEntry)));
            entry(b).set_password("2").unwrap();
            assert_eq!(raw.search(&HashMap::new()).unwrap().len(), 2);
            entry(b).delete_credential().unwrap();
            assert_eq!(entry(a).get_password().unwrap(), "1");
        }
    }

    // That the write is not seen, as in the first of the two, was measured; where it is kept was not.
    // The other must differ, or running both shows nothing.
    #[test]
    fn a_third_spelling_goes_where_the_stacked_store_is_told() {
        for (third, seen) in [(Third::Below, "2"), (Third::OnTop, "3")] {
            let mut stacked = Stacked::new(true);
            stacked.third = third;
            let raw = stacked.store();
            let names = ["dev", "Dev", "DEV"];
            let entry = |name: &str| raw.build("s", name, None).unwrap();
            for (name, value) in names.into_iter().zip(["1", "2", "3"]) {
                entry(name).set_password(value).unwrap();
            }
            for name in names {
                assert_eq!(entry(name).get_password().unwrap(), seen, "{third:?}");
            }
            assert_eq!(stacked.state.lock().unwrap().len(), 3, "{third:?}");
        }
    }

    #[test]
    fn a_write_under_another_case_replaces_the_value() {
        let (raw, keychain, old, new) = two_cases();
        keychain.set(&old, "1").unwrap();
        keychain.set(&new, "2").unwrap();
        assert_eq!(both(&keychain, &old, &new), twice("2"));
        assert_eq!(
            keychain.list(&old.collection).unwrap(),
            std::slice::from_ref(&old)
        );
        // One delete of the raw entry leaves nothing, so no older value was hidden.
        let store = raw.store();
        let entry = store.build(SERVICE, &account(&new), None).unwrap();
        entry.delete_credential().unwrap();
        assert_eq!(both(&keychain, &old, &new), [None, None]);
    }

    #[test]
    fn a_write_reaches_the_entry_that_an_earlier_version_left_on_top() {
        let (_raw, keychain, old, new) = two_cases();
        put_as_before(&keychain, &old, "1");
        put_as_before(&keychain, &new, "2");
        keychain.set(&old, "3").unwrap();
        assert_eq!(both(&keychain, &old, &new), twice("3"));
        keychain.delete(&old).unwrap();
        assert_eq!(both(&keychain, &old, &new), [None, None]);
        assert!(keychain.list(&old.collection).unwrap().is_empty());
    }

    #[test]
    fn a_key_is_named_as_its_visible_entry_is_listed() {
        let (_raw, keychain, old, new) = two_cases();
        assert_eq!(keychain.entry_of(&new), Ok(new.clone()));
        keychain.set(&old, "1").unwrap();
        assert_eq!(keychain.entry_of(&new), Ok(old.clone()));
        put_as_before(&keychain, &new, "2");
        assert_eq!(keychain.entry_of(&old), Ok(new));
        // A final sigma is another name than a plain one.
        let (a, b) = ("\u{3bf}\u{3c2}", "\u{3bf}\u{3c3}");
        let [a, b] = [a, b].map(|env| SecretKey::new("/home/u/c", env, "token"));
        keychain.set(&a, "1").unwrap();
        keychain.set(&b, "2").unwrap();
        assert_eq!(keychain.entry_of(&b), Ok(b.clone()));
        assert_eq!(both(&keychain, &a, &b), ["1", "2"].map(|v| Some(v.into())));
    }

    #[test]
    fn a_folder_in_another_case_is_one_collection_under_the_callers_path() {
        let (raw, keychain, _, _) = two_cases();
        let upper = SecretKey::new("/home/u/Api", "dev", "token");
        let lower = SecretKey::new("/home/u/api", "dev", "token");
        keychain.set(&upper, "1").unwrap();
        // The folder is renamed to another case, a value is changed, and it is renamed back.
        keychain.set(&lower, "2").unwrap();
        keychain.set(&upper, "3").unwrap();
        assert_eq!(both(&keychain, &upper, &lower), twice("3"));
        for key in [&upper, &lower] {
            assert_eq!(keychain.entry_of(key).as_ref(), Ok(key));
            let listed = keychain.list(&key.collection).unwrap();
            assert_eq!(listed, std::slice::from_ref(key));
        }
        assert!(
            keychain
                .list(Path::new("/home/u/other"))
                .unwrap()
                .is_empty()
        );
        assert_eq!(raw.state.lock().unwrap().len(), 1);
        keychain.delete(&lower).unwrap();
        assert_eq!(both(&keychain, &upper, &lower), [None, None]);
    }

    #[test]
    fn a_folder_that_cannot_be_looked_up_fails_the_list() {
        let (raw, keychain, old, _) = two_cases();
        keychain.set(&old, "1").unwrap();
        raw.state.lock().unwrap().refuse_attributes = true;
        // The caller's own path needs no look-up.
        assert_eq!(keychain.list(&old.collection).unwrap().len(), 1);
        keychain.list(Path::new("/home/u/other")).unwrap_err();
    }

    #[test]
    fn a_read_that_drops_the_old_prefix_keeps_the_spelling() {
        let (_raw, keychain, _, _) = two_cases();
        let new = SecretKey::new(r"\\?\C:\work\api", "Dev", "t");
        put_with_prefix(&keychain, &verbatim_key(), "1");
        assert_eq!(keychain.entry_of(&new), Ok(verbatim_key()));
        assert_eq!(keychain.get(&new).unwrap().as_deref(), Some("1"));
        assert_eq!(keychain.entry_of(&new), Ok(verbatim_key()));
        let listed = keychain.list(&new.collection).unwrap();
        assert_eq!(listed, [verbatim_key()]);
        let legacy = keychain.entry_named(&legacy_account(&new).unwrap());
        assert!(legacy.unwrap().get_password().is_err());
    }

    #[test]
    fn a_delete_that_fails_behind_the_old_prefix_shows_no_older_value() {
        let (raw, keychain, _, _) = two_cases();
        let new = SecretKey::new(r"\\?\C:\work\api", "Dev", "t");
        put_with_prefix(&keychain, &verbatim_key(), "1");
        put_as_before(&keychain, &new, "2");
        raw.state.lock().unwrap().deletes_left = Some(1);
        keychain.delete(&new).unwrap_err();
        assert_eq!(both(&keychain, &verbatim_key(), &new), twice("2"));
    }

    #[test]
    fn an_entry_without_a_readable_name_is_an_error_and_is_not_written() {
        let (raw, keychain, old, new) = two_cases();
        keychain.set(&old, "1").unwrap();
        raw.state.lock().unwrap().nameless = true;
        let refused = keychain.set(&new, "2").unwrap_err();
        assert_eq!(
            refused.to_string(),
            "secret store error: the stored entry has no readable name"
        );
        assert_eq!(keychain.entry_of(&new), Err(refused));
        assert_eq!(both(&keychain, &old, &new), twice("1"));
        assert_eq!(raw.state.lock().unwrap().len(), 1);
    }

    #[test]
    fn two_listed_names_of_one_entry_give_one_answer() {
        let (raw, keychain, _, _) = two_cases();
        let new = SecretKey::new(r"\\?\C:\work\api", "Dev", "t");
        let legacy = legacy_account(&verbatim_key()).unwrap();
        let entry = raw.store().build(SERVICE, &legacy, None).unwrap();
        entry.set_password("1").unwrap();
        put_as_before(&keychain, &new, "2");
        // The legacy entry is listed beside the current one, though both names read the latter.
        assert_eq!(keychain.list(&new.collection).unwrap().len(), 2);
        assert_eq!(both(&keychain, &verbatim_key(), &new), twice("2"));
        assert_eq!(keychain.entry_of(&verbatim_key()), Ok(new.clone()));
        assert_eq!(keychain.entry_of(&new), Ok(new));
    }

    #[test]
    fn a_failed_look_up_writes_nothing() {
        let (raw, keychain, old, new) = two_cases();
        keychain.set(&old, "1").unwrap();
        raw.state.lock().unwrap().refuse_attributes = true;
        let refused = keychain.set(&new, "2").unwrap_err();
        assert!(
            matches!(refused, SecretError::Unavailable { .. }),
            "{refused}"
        );
        assert_eq!(keychain.entry_of(&new), Err(refused));
        assert_eq!(both(&keychain, &old, &new), twice("1"));
    }

    #[test]
    fn a_delete_that_stops_half_way_is_an_error() {
        let (raw, keychain, old, new) = two_cases();
        put_as_before(&keychain, &old, "1");
        put_as_before(&keychain, &new, "2");
        raw.state.lock().unwrap().deletes_left = Some(1);
        let error = keychain.delete(&new).unwrap_err();
        assert!(matches!(error, SecretError::Unavailable { .. }), "{error}");
        // What the error warns of: the older value is back until a later delete succeeds.
        assert_eq!(both(&keychain, &old, &new), twice("1"));
        raw.state.lock().unwrap().deletes_left = None;
        keychain.delete(&new).unwrap();
        assert_eq!(both(&keychain, &old, &new), [None, None]);
    }

    #[test]
    fn a_delete_that_never_ends_gives_up() {
        let (raw, keychain, old, _) = two_cases();
        keychain.set(&old, "1").unwrap();
        raw.state.lock().unwrap().never_empty = true;
        assert_eq!(
            keychain.delete(&old).unwrap_err().to_string(),
            "secret store error: the value is still stored after 100 tries to remove it"
        );
    }

    #[test]
    fn a_store_with_exact_names_is_not_asked_for_the_spelling() {
        let raw = Stacked::new(false);
        let keychain = KeychainStore::with_store(raw.store());
        let (_, _, old, new) = two_cases();
        raw.state.lock().unwrap().refuse_attributes = true;
        keychain.set(&old, "1").unwrap();
        keychain.set(&new, "2").unwrap();
        assert_eq!(keychain.entry_of(&new), Ok(new.clone()));
        keychain.delete(&new).unwrap();
        assert_eq!(both(&keychain, &old, &new), [Some("1".into()), None]);
    }

    /// A collection whose environment `dev` declares the secret `token`.
    fn collection(dir: &Path) -> crate::Collection {
        let file = |rel: &str, text: &str| std::fs::write(dir.join(rel), text).unwrap();
        std::fs::create_dir(dir.join("environments")).unwrap();
        file(
            "opencollection.yml",
            "opencollection: 1.0.0\ninfo:\n  name: c\n",
        );
        file(
            "environments/dev.yml",
            "name: dev\nvariables:\n  - name: token\n    secret: true\n",
        );
        crate::Collection::open(dir).unwrap()
    }

    /// The whole life of a secret whose environment changes only its case: renamed, changed, left
    /// out of every list and removed.
    fn a_secret_lives_through_a_case_only_rename(store: &KeychainStore, c: &mut crate::Collection) {
        let (old, new) = (c.secret_key("dev", "token"), c.secret_key("Dev", "token"));
        store.set(&old, "one").expect("the store takes a value");
        let warnings = c.rename_environment("dev", "Dev", store).unwrap();
        assert!(warnings.is_empty(), "{warnings:?}");
        assert_eq!(both(store, &old, &new), twice("one"));

        c.set_secret_value("Dev", "token", "two", store).unwrap();
        assert_eq!(both(store, &old, &new), twice("two"));
        assert_eq!(
            store.list(&old.collection).unwrap(),
            std::slice::from_ref(&old)
        );

        let report = c.all_orphaned_secrets(store).unwrap();
        assert_eq!(report, crate::OrphanReport::default());
        assert!(c.orphaned_secrets("Dev", store).unwrap().is_empty());
        assert!(c.fileless_secrets("dev", store).unwrap().is_empty());
        c.remove_fileless_secrets("dev", &["token".to_owned()], store)
            .expect_err("a secret in use is no leftover");
        assert_eq!(both(store, &old, &new), twice("two"));

        let warnings = c.remove_variable("Dev", "token", true, store).unwrap();
        assert!(warnings.is_empty(), "{warnings:?}");
        assert_eq!(both(store, &old, &new), [None, None]);
        assert!(store.list(&old.collection).unwrap().is_empty());
    }

    /// Some names of one entry, written as earlier versions can have left them. The label tells in
    /// the messages of its checks which scenario they belong to.
    struct Pile<'a> {
        store: &'a KeychainStore,
        label: &'a str,
        names: Vec<SecretKey>,
    }

    impl Pile<'_> {
        /// Checks what every name reads.
        fn read(&self, value: Option<&str>) {
            for key in &self.names {
                let got = self.store.get(key).unwrap();
                assert_eq!(got.as_deref(), value, "{}: {key:?}", self.label);
            }
        }

        /// Deletes under `key`, and checks that nothing is left under any name.
        fn cleared_by(&self, key: &SecretKey) {
            let label = self.label;
            self.store.delete(key).expect(label);
            self.read(None);
            assert_eq!(self.store.list(&key.collection), Ok(vec![]), "{label}");
        }
    }

    /// No such folder is needed.
    const PILE_ROOT: &str = r"\\?\C:\Case-Test\api";

    fn pile<'a, const N: usize>(
        store: &'a KeychainStore,
        label: &'a str,
        environments: [&str; N],
    ) -> (Pile<'a>, [SecretKey; N]) {
        let keys = environments.map(|env| SecretKey::new(PILE_ROOT, env, "t"));
        let names = keys.to_vec();
        (
            Pile {
                store,
                label,
                names,
            },
            keys,
        )
    }

    fn two_spellings(store: &KeychainStore, label: &str) {
        let (pile, [old, new]) = pile(store, label, ["dev", "Dev"]);
        put_as_before(store, &old, "1");
        put_as_before(store, &new, "2");
        // The write under the hidden spelling succeeds and is not seen.
        put_as_before(store, &old, "3");
        pile.read(Some("2"));
        store.set(&old, "4").unwrap();
        pile.read(Some("4"));
        pile.cleared_by(&old);
    }

    /// Which of the three is visible is up to the store; all that counts is that every name agrees.
    fn three_spellings(store: &KeychainStore, label: &str) {
        let (pile, keys) = pile(store, label, ["dev", "Dev", "DEV"]);
        let written = ["1", "2", "3"];
        for (key, value) in keys.iter().zip(written) {
            put_as_before(store, key, value);
        }
        let value = store.get(&keys[0]).unwrap().expect(label);
        assert!(written.contains(&value.as_str()), "{label}: {value}");
        pile.read(Some(&value));

        let visible = store.entry_of(&keys[0]).unwrap();
        assert!(keys.contains(&visible), "{label}: {visible:?}");
        for key in &keys {
            assert_eq!(store.entry_of(key).as_ref(), Ok(&visible), "{label}");
        }
        let listed = store.list(&visible.collection).unwrap();
        assert_eq!(listed, std::slice::from_ref(&visible), "{label}");

        // A write under either hidden name must reach the visible entry.
        let hidden: Vec<_> = keys.iter().filter(|key| **key != visible).collect();
        for (key, value) in hidden.iter().zip(["4", "5"]) {
            store.set(key, value).unwrap();
            pile.read(Some(value));
        }
        pile.cleared_by(hidden[0]);
    }

    /// One entry, named under the path that was asked with.
    fn a_folder_in_another_case(store: &KeychainStore, label: &str) {
        let (mut pile, [old]) = pile(store, label, ["dev"]);
        let moved = SecretKey::new(r"\\?\C:\case-test\API", "dev", "t");
        pile.names.push(moved.clone());
        store.set(&old, "1").unwrap();
        store.set(&moved, "2").unwrap();
        pile.read(Some("2"));
        assert_eq!(store.entry_of(&moved), Ok(moved.clone()), "{label}");
        let listed = store.list(&moved.collection).unwrap();
        assert_eq!(listed, std::slice::from_ref(&moved), "{label}");
        put_as_before(store, &moved, "3");
        store.set(&old, "4").unwrap();
        pile.read(Some("4"));
        pile.cleared_by(&moved);
    }

    /// Both entries are listed, and the newer is the one that both names read.
    fn an_old_prefix_beside_a_plain_name(store: &KeychainStore, label: &str) {
        let (pile, [old, new]) = pile(store, label, ["dev", "Dev"]);
        put_with_prefix(store, &old, "1");
        put_as_before(store, &new, "2");
        pile.read(Some("2"));
        assert_eq!(store.list(&old.collection).unwrap().len(), 2, "{label}");
        for key in [&old, &new] {
            assert_eq!(store.entry_of(key), Ok(new.clone()), "{label}");
        }
        store.set(&old, "3").unwrap();
        pile.read(Some("3"));
        pile.cleared_by(&new);
    }

    type Scenario = fn(&KeychainStore, &str);

    const SCENARIOS: [(&str, Scenario); 5] = [
        ("the whole life of a secret", |store, _| {
            let dir = tempfile::tempdir().unwrap();
            a_secret_lives_through_a_case_only_rename(store, &mut collection(dir.path()));
        }),
        ("two spellings", two_spellings),
        ("three spellings", three_spellings),
        ("a folder in another case", a_folder_in_another_case),
        (
            "an old prefix beside a plain name",
            an_old_prefix_beside_a_plain_name,
        ),
    ];

    /// Runs every scenario from an empty service, and fails once with all that went wrong: a run
    /// on Windows is slow to repeat.
    fn run_scenarios(store: &KeychainStore) {
        let mut failed = Vec::new();
        for (label, run) in SCENARIOS {
            if !clear(store) {
                failed.push(format!("{label}: not run, the store could not be emptied"));
                continue;
            }
            let run = std::panic::AssertUnwindSafe(|| run(store, label));
            if let Err(panic) = std::panic::catch_unwind(run) {
                let text = panic.downcast_ref::<String>().map(String::as_str);
                let text = text.or_else(|| panic.downcast_ref::<&str>().copied());
                failed.push(format!("{label}: {}", text.unwrap_or("no message")));
            }
        }
        let (n, all) = (failed.len(), SCENARIOS.len());
        assert!(
            n == 0,
            "{n} of {all} scenarios failed\n{}",
            failed.join("\n")
        );
    }

    /// Removes every entry of the store's service, and says whether that worked. Not through
    /// `delete`, which is under test. A hidden entry is found once the one above it is gone, so
    /// the search is repeated.
    fn clear(keychain: &KeychainStore) -> bool {
        let spec = search_spec(keychain.service);
        let spec = spec.iter().map(|(k, v)| (*k, v.as_str())).collect();
        for _ in 0..DELETE_LIMIT {
            let Ok(mut found) = keychain.store.search(&spec) else {
                return false;
            };
            found.retain(|e| {
                e.get_specifiers()
                    .is_some_and(|(s, _)| s == keychain.service)
            });
            if found.is_empty() {
                return true;
            }
            for entry in found {
                let _ = entry.delete_credential();
            }
        }
        false
    }

    #[test]
    fn a_case_only_rename_keeps_the_secret_in_a_store_that_ignores_case() {
        let (_raw, keychain, _, _) = two_cases();
        run_scenarios(&keychain);
    }

    #[test]
    fn a_case_only_rename_keeps_the_secret_wherever_a_third_spelling_lies() {
        let mut raw = Stacked::new(true);
        raw.third = Third::OnTop;
        run_scenarios(&KeychainStore::ignoring_case(raw.store()));
    }

    #[test]
    fn one_failure_names_every_scenario_that_broke() {
        let mut raw = Stacked::new(true);
        raw.exact_folders = true;
        raw.state.lock().unwrap().room = Some(2);
        let keychain = KeychainStore::ignoring_case(raw.store());
        let run = std::panic::AssertUnwindSafe(|| run_scenarios(&keychain));
        let panic = std::panic::catch_unwind(run).unwrap_err();
        let text = panic.downcast_ref::<String>().unwrap();
        assert!(text.starts_with("2 of 5 scenarios failed\n"), "{text}");
        for (label, _) in SCENARIOS {
            let broke = ["three spellings", "a folder in another case"].contains(&label);
            assert_eq!(text.contains(&format!("\n{label}: ")), broke, "{text}");
        }
        assert!(text.contains("no room"), "{text}");
        assert!(text.contains(r#"left: Some("1")"#), "{text}");
    }

    /// The keychain as the app opens it, under a service name of the test's own, which no entry of
    /// the app has. It is emptied when this is dropped, so a failed test leaves nothing behind.
    #[cfg(windows)]
    struct OwnService(KeychainStore);

    #[cfg(windows)]
    impl Drop for OwnService {
        fn drop(&mut self) {
            clear(&self.0);
        }
    }

    // Continuous integration names this test in a step of its own.
    #[cfg(windows)]
    #[test]
    #[ignore = "writes to this machine's Credential Manager"]
    fn a_case_only_rename_keeps_the_secret_in_the_credential_manager() {
        let own = OwnService(KeychainStore {
            service: "apinata-case-test",
            ..KeychainStore::new().expect("the Credential Manager opens")
        });
        run_scenarios(&own.0);
    }
}
