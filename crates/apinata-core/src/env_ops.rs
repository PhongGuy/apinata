//! Environment create, rename, delete and the secret flag, as Bruno's Electron handlers do
//! them. File operations run first and a failed secret move or removal after them is an
//! [`EnvWarning`], never a rollback; only the secret flag touches the store first, where the
//! file change would otherwise leave the store holding the only copy of a value.

use crate::collection::{Collection, Environment, name_order, resolved_folder};
use crate::document::{DiskState, Document};
use crate::edit::VarValue;
use crate::env_file::EnvVariable;
use crate::env_file::TOP as ENV_TOP;
use crate::environment::{self, ChainEnd, Inheritance};
use crate::error::{DiskAction, EnvError, SaveError};
use crate::in_place::{Refusal, Spot, is_free};
use crate::js;
use crate::naming::{sanitize_name, validate_name};
use crate::secrets::{EnvWarning, SecretError, SecretKey, SecretStore};
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};
use yaml_serde::{Mapping, Value};

const ENVIRONMENTS_DIR: &str = "environments";

impl Collection {
    /// Create an empty environment. The name is sanitised and, if taken, suffixed as Bruno's
    /// `generateUniqueName` does (`dev copy`, `dev copy 2`, ...); returns the name used.
    /// No secret is written, so the warnings are empty today.
    pub fn create_environment(
        &mut self,
        name: &str,
        store: &dyn SecretStore,
    ) -> Result<(String, Vec<EnvWarning>), EnvError> {
        create_environment(self, name, store)
    }

    /// Copy environment `from` (variables, colour, `extends`) to a new file named as
    /// [`Collection::create_environment`] names one, and copy its stored secret values to the
    /// new keys. A failed secret copy is a warning; the copy stands.
    pub fn duplicate_environment(
        &mut self,
        from: &str,
        store: &dyn SecretStore,
    ) -> Result<(String, Vec<EnvWarning>), EnvError> {
        duplicate_environment(self, from, store)
    }

    /// The names marked secret in environment `env`'s file as it is on disk, ignoring any draft;
    /// empty for an unknown environment or a missing or unparseable file.
    pub fn saved_secret_names(&self, env: &str) -> Vec<String> {
        self.try_saved_secret_names(env).unwrap_or_default()
    }

    /// Like [`Collection::saved_secret_names`], but `None` for an unknown environment or a
    /// missing or unparseable file, so a failed read is not mistaken for "no secrets".
    pub fn try_saved_secret_names(&self, env: &str) -> Option<Vec<String>> {
        try_saved_secret_names(self, env)
    }

    /// The variables of environment `env`'s file as it is on disk, ignoring any draft; `None`
    /// for an unknown environment or a missing or unparseable file.
    pub fn try_saved_variables(&self, env: &str) -> Option<Vec<EnvVariable>> {
        let path = self.environment(env)?.path();
        let doc = Document::load(path).ok()?;
        Some(Environment::from_parts(env.to_owned(), doc).variables())
    }

    /// The orphans of `env`, sorted, from a fresh read of its file and the store: names with a
    /// stored value that the file does not mark `secret: true`. A name whose entry another
    /// spelling reaches is no orphan while a file declares that one, and
    /// [`EnvError::Unreadable`] when a file that may declare it gives no answer.
    pub fn orphaned_secrets(
        &self,
        env: &str,
        store: &dyn SecretStore,
    ) -> Result<Vec<String>, EnvError> {
        orphaned_secrets(self, env, store)
    }

    /// Delete the named orphans of `env`. Refused, deleting nothing, unless every name is an
    /// orphan at the time of the call and no unsaved secret has its value
    /// ([`EnvError::UsedByUnsaved`]). A failed delete is a warning and the rest still go.
    pub fn remove_orphaned_secrets(
        &self,
        env: &str,
        names: &[String],
        store: &dyn SecretStore,
    ) -> Result<Vec<EnvWarning>, EnvError> {
        remove_orphaned_secrets(self, env, names, store)
    }

    /// Every environment's orphans plus every secret with no file, from fresh reads of the
    /// directory, the store and the files. Never reads a value. A secret in use under another
    /// spelling of its name is left out.
    pub fn all_orphaned_secrets(&self, store: &dyn SecretStore) -> Result<OrphanReport, EnvError> {
        all_orphaned_secrets(self, store)
    }

    /// The variables stored under the raw name `env`, sorted. [`EnvError::HasFile`] when a file
    /// exists for it, loadable or not. The name is compared, never joined into a path. A secret
    /// in use under another spelling is left out, and [`EnvError::Unreadable`] names a file that
    /// may use one but gives no answer.
    pub fn fileless_secrets(
        &self,
        env: &str,
        store: &dyn SecretStore,
    ) -> Result<Vec<String>, EnvError> {
        fileless_secrets(self, env, store)
    }

    /// Delete the named secrets of the raw name `env`. Refused, deleting nothing, unless every
    /// name is stored now ([`EnvError::NotOrphaned`]), `env` has no file
    /// ([`EnvError::HasFile`]) and no unsaved secret has the value
    /// ([`EnvError::UsedByUnsaved`]). A failed delete is a warning and the rest still go.
    pub fn remove_fileless_secrets(
        &self,
        env: &str,
        names: &[String],
        store: &dyn SecretStore,
    ) -> Result<Vec<EnvWarning>, EnvError> {
        remove_fileless_secrets(self, env, names, store)
    }

    /// Delete the stored values of `vars`, which `env`'s file no longer marks secret. A value stays,
    /// without a warning, where one of `declared`, the names the file still marks, or a secret of
    /// another loaded environment, unsaved changes included, has the same entry in `store`. When
    /// the store does not say, nothing is deleted; that, like a failed delete, is a warning.
    pub fn delete_undeclared_secrets(
        &self,
        env: &str,
        vars: &[String],
        declared: &[String],
        store: &dyn SecretStore,
    ) -> Vec<EnvWarning> {
        delete_undeclared_secrets(self, (env, env), vars, declared, store)
    }

    /// Rename environment `from` to `to`: rename its file, save it there with the new `name`, move
    /// its secret values to the new keys, then point every environment that extends `from` at
    /// `to`. A failed save puts the file's name back and is the error, and unsaved edits stay
    /// unsaved; where the name can't go back the rename stands with
    /// [`EnvWarning::NameNotWritten`]. Failed secret moves and sibling saves are warnings. An old
    /// value that another loaded environment's secret shares is copied and stays. Refused with
    /// [`EnvError::ChangedOnDisk`] when the file or its folder is no longer what was loaded, or the
    /// file has its name in another case now; the collection is then read again.
    pub fn rename_environment(
        &mut self,
        from: &str,
        to: &str,
        store: &dyn SecretStore,
    ) -> Result<Vec<EnvWarning>, EnvError> {
        rename_environment(self, from, to, store)
    }

    /// Set or clear (`None`) which environment `name` extends, then save it. The parent is
    /// trimmed; one that is `name` itself, has no file, or leads back to `name` is refused
    /// before anything changes. Clearing is refused only as
    /// [`Collection::check_environment_in_place`] refuses.
    pub fn set_environment_extends(
        &mut self,
        name: &str,
        parent: Option<&str>,
    ) -> Result<(), EnvError> {
        set_environment_extends(self, name, parent)
    }

    /// The refusal [`Collection::set_environment_extends`] would give, without changing anything.
    pub fn check_environment_extends(
        &self,
        name: &str,
        parent: Option<&str>,
    ) -> Result<(), EnvError> {
        check_environment_extends(self, name, parent)
    }

    /// What environment `name` inherits through `extends`, marked against `own`, the rows to
    /// judge in place of its file's (an editor passes its unsaved rows). `None` for an unknown
    /// name. Secret values are never read.
    pub fn inherited_variables(&self, name: &str, own: &[EnvVariable]) -> Option<Inheritance> {
        environment::inherited(self.environments(), name, own)
    }

    /// The other environments whose `extends` names `name`, in name order; empty for an
    /// unknown name. An environment extending itself is not counted.
    pub fn extended_by(&self, name: &str) -> Vec<String> {
        extended_by(self, name)
    }

    /// Delete environment `name`'s file, then its secret values, except those that another loaded
    /// environment's secret shares. Refused with [`EnvError::ExtendedBy`] while another environment
    /// extends it, and with [`EnvError::ChangedOnDisk`] as a rename is.
    pub fn delete_environment(
        &mut self,
        name: &str,
        store: &dyn SecretStore,
    ) -> Result<Vec<EnvWarning>, EnvError> {
        delete_environment(self, name, store)
    }

    /// Mark variable `var` of environment `env` secret or plain and save the file. Making it
    /// secret stores the value, unless it is empty and a value is already stored, then writes
    /// the entry without it. Making it plain reads the stored value (empty when there is none),
    /// writes it to the file, then removes it from the store. A failed store read or write
    /// before the file change is [`EnvError::SecretStore`] and changes nothing on disk; a failed
    /// removal after it is a warning. No change does nothing. Refused first as
    /// [`Collection::check_environment_in_place`] refuses.
    pub fn set_variable_secret(
        &mut self,
        env: &str,
        var: &str,
        secret: bool,
        store: &dyn SecretStore,
    ) -> Result<Vec<EnvWarning>, EnvError> {
        set_variable_secret(self, env, var, secret, store)
    }
}

impl Collection {
    /// Whether a value may be stored for environment `name` or its file written. Refused with
    /// [`EnvError::ChangedOnDisk`] as a rename is, since what is written under a name that the
    /// folder no longer lists is lost; the collection is then read again. A file that is gone is
    /// not refused. An unknown name is [`EnvError::NotFound`], and a folder that cannot be listed
    /// is [`EnvError::Save`], with nothing read again.
    pub fn check_environment_in_place(&mut self, name: &str) -> Result<(), EnvError> {
        check_in_place(self, name)
    }

    /// The [`EnvError::NotFound`] for `name`, listing the environments this collection has.
    pub fn environment_not_found(&self, name: &str) -> EnvError {
        not_found(self, name)
    }

    /// Set plain variable `var` of environment `env` to `value` and save, adding it when absent.
    /// A typed variable keeps its type. Returns whether anything changed; an unchanged value
    /// writes nothing. A secret variable is [`EnvError::SecretVariable`]. Refused first as
    /// [`Collection::check_environment_in_place`] refuses.
    pub fn set_variable_text(
        &mut self,
        env: &str,
        var: &str,
        value: &str,
    ) -> Result<bool, EnvError> {
        set_variable_text(self, env, var, value)
    }

    /// Remove variable `var` from environment `env` and save. A secret is refused with
    /// [`EnvError::SecretVariable`] unless `with_secret`, which also deletes its stored value;
    /// a failed deletion after the save is a warning. Refused first as
    /// [`Collection::check_environment_in_place`] refuses.
    pub fn remove_variable(
        &mut self,
        env: &str,
        var: &str,
        with_secret: bool,
        store: &dyn SecretStore,
    ) -> Result<Vec<EnvWarning>, EnvError> {
        remove_variable(self, env, var, with_secret, store)
    }

    /// Store `value` as the secret value of `var` in environment `env`, declaring the variable
    /// secret in the file (with no value) when it is plain or absent. The store is written
    /// first, so a refusal is [`EnvError::SecretStore`] and changes nothing on disk; a failed
    /// save puts the store back. Refused before that as
    /// [`Collection::check_environment_in_place`] refuses.
    pub fn set_secret_value(
        &mut self,
        env: &str,
        var: &str,
        value: &str,
        store: &dyn SecretStore,
    ) -> Result<(), EnvError> {
        set_secret_value(self, env, var, value, store)
    }
}

pub(crate) fn set_variable_text<H: EnvHost + ?Sized>(
    host: &mut H,
    env: &str,
    var: &str,
    value: &str,
) -> Result<bool, EnvError> {
    check_in_place(host, env)?;
    let Some(environment) = host.env_mut(env) else {
        return Err(not_found(host, env));
    };
    let vars = environment.variables();
    let Some(vars) = with_text(vars, var, value) else {
        return Err(EnvError::SecretVariable {
            environment: env.to_owned(),
            variable: var.to_owned(),
        });
    };
    let (vars, changed) = vars;
    if changed {
        let before = environment.variables();
        environment.set_variables(vars);
        if let Err(e) = environment.save() {
            environment.set_variables(before);
            return Err(e.into());
        }
    }
    Ok(changed)
}

pub(crate) fn remove_variable<H: EnvHost + ?Sized>(
    host: &mut H,
    env: &str,
    var: &str,
    with_secret: bool,
    store: &dyn SecretStore,
) -> Result<Vec<EnvWarning>, EnvError> {
    check_in_place(host, env)?;
    let Some(environment) = host.env_mut(env) else {
        return Err(not_found(host, env));
    };
    let before = environment.variables();
    let was_secret = before.iter().any(|v| v.name == var && v.secret);
    let vars = match without_variable(before.clone(), var, with_secret) {
        Ok(vars) => vars,
        Err(VariableRefusal::Missing) => {
            return Err(EnvError::VariableNotFound {
                environment: env.to_owned(),
                variable: var.to_owned(),
            });
        }
        Err(VariableRefusal::Secret) => {
            return Err(EnvError::SecretVariable {
                environment: env.to_owned(),
                variable: var.to_owned(),
            });
        }
    };
    environment.set_variables(vars);
    if let Err(e) = environment.save() {
        environment.set_variables(before);
        return Err(e.into());
    }
    if !was_secret {
        return Ok(Vec::new());
    }
    let declared = secret_names(environment);
    let vars = [var.to_owned()];
    Ok(delete_undeclared_secrets(
        host,
        (env, env),
        &vars,
        &declared,
        store,
    ))
}

/// The body of [`Collection::delete_undeclared_secrets`] for any [`EnvHost`]. `env` is the name the
/// values are stored under; `now`, which differs after a rename, is what the environment is called.
/// Neither counts as another environment, and warnings name `now`.
fn delete_undeclared_secrets<H: EnvHost + ?Sized>(
    host: &H,
    (env, now): (&str, &str),
    vars: &[String],
    declared: &[String],
    store: &dyn SecretStore,
) -> Vec<EnvWarning> {
    if vars.is_empty() {
        return Vec::new();
    }
    let root = host.env_secret_key(env, "").collection;
    let own = declared.iter().map(|name| (env, name.clone()));
    let others = (host.envs().iter())
        .filter(|e| ![env, now].contains(&e.name()))
        .flat_map(|e| secret_names(e).into_iter().map(|name| (e.name(), name)));
    // Asked once for all of `vars`; one name without an answer could share any of them.
    let in_use: Result<HashSet<SecretKey>, SecretError> = (own.chain(others))
        .map(|(environment, name)| entry_of(store, &root, environment, &name))
        .collect();
    let delete = |var: &str| {
        let in_use = in_use.as_ref().map_err(Clone::clone)?;
        if !in_use.is_empty() && in_use.contains(&entry_of(store, &root, env, var)?) {
            return Ok(());
        }
        store.delete(&SecretKey::new(&root, env, var))
    };
    let failed = vars.iter().filter_map(|var| {
        Some(EnvWarning::Secret {
            environment: now.to_owned(),
            variable: var.clone(),
            error: delete(var).err()?,
        })
    });
    failed.collect()
}

pub(crate) fn set_secret_value<H: EnvHost + ?Sized>(
    host: &mut H,
    env: &str,
    var: &str,
    value: &str,
    store: &dyn SecretStore,
) -> Result<(), EnvError> {
    check_in_place(host, env)?;
    let key = host.env_secret_key(env, var);
    let Some(environment) = host.env_mut(env) else {
        return Err(not_found(host, env));
    };
    let refused = |error| EnvError::SecretStore {
        environment: env.to_owned(),
        variable: var.to_owned(),
        error,
    };
    let before = environment.variables();
    let previous = store.get(&key).map_err(refused)?;
    store.set(&key, value).map_err(refused)?;
    let mut vars = before.clone();
    match vars.iter_mut().find(|v| v.name == var) {
        Some(v) if v.secret => {}
        Some(v) => {
            v.secret = true;
            v.value = VarValue::Text(String::new());
        }
        None => vars.push(EnvVariable::secret(var)),
    }
    if vars.iter().zip(&before).all(|(a, b)| a.secret == b.secret) && vars.len() == before.len() {
        return Ok(());
    }
    environment.set_variables(vars);
    if let Err(e) = environment.save() {
        environment.set_variables(before);
        // The save error is the one reported, so a failed restore is ignored.
        let _ = match previous {
            Some(old) => store.set(&key, &old),
            None => store.delete(&key),
        };
        return Err(e.into());
    }
    Ok(())
}

/// Why [`without_variable`] refused.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum VariableRefusal {
    /// No variable has this name.
    Missing,
    /// An entry of this name is secret.
    Secret,
}

/// `vars` without every entry named `name`. Every entry is checked, since a removal drops them
/// all: a plain duplicate must not carry a secret of the same name out unless `with_secret`.
pub fn without_variable(
    mut vars: Vec<EnvVariable>,
    name: &str,
    with_secret: bool,
) -> Result<Vec<EnvVariable>, VariableRefusal> {
    if !vars.iter().any(|v| v.name == name) {
        return Err(VariableRefusal::Missing);
    }
    if !with_secret && vars.iter().any(|v| v.name == name && v.secret) {
        return Err(VariableRefusal::Secret);
    }
    vars.retain(|v| v.name != name);
    Ok(vars)
}

/// `vars` with plain variable `name` set to `value` (added when absent, type kept), and whether
/// that changed anything; `None` when an entry of the name is secret.
fn with_text(
    mut vars: Vec<EnvVariable>,
    name: &str,
    value: &str,
) -> Option<(Vec<EnvVariable>, bool)> {
    if vars.iter().any(|v| v.name == name && v.secret) {
        return None;
    }
    let Some(var) = vars.iter_mut().find(|v| v.name == name) else {
        vars.push(EnvVariable::new(name, VarValue::Text(value.to_owned())));
        return Some((vars, true));
    };
    let new = match &var.value {
        VarValue::Typed { kind, .. } => VarValue::Typed {
            kind: kind.clone(),
            data: value.to_owned(),
        },
        _ => VarValue::Text(value.to_owned()),
    };
    let changed = var.value != new;
    var.value = new;
    Some((vars, changed))
}

impl EnvHost for Collection {
    fn env_dir(&self) -> PathBuf {
        self.root().join(ENVIRONMENTS_DIR)
    }

    fn envs(&self) -> &[Environment] {
        self.environments()
    }

    fn envs_mut(&mut self) -> &mut Vec<Environment> {
        self.environments_mut()
    }

    fn env_secret_key(&self, env: &str, var: &str) -> SecretKey {
        self.secret_key(env, var)
    }

    fn env_file_label(&self, env: &str) -> String {
        format!("{ENVIRONMENTS_DIR}/{env}.yml")
    }

    fn changed_on_disk(&mut self) {
        self.catch_up();
    }
}

/// The owner of a directory of environment files: a collection's `environments/` or the
/// global environments. The operations below work on either through it.
pub(crate) trait EnvHost {
    /// The directory holding one `<name>.yml` per environment.
    fn env_dir(&self) -> PathBuf;
    /// The loaded environments, sorted by name.
    fn envs(&self) -> &[Environment];
    /// The loaded environments, for editing.
    fn envs_mut(&mut self) -> &mut Vec<Environment>;
    /// Where the secret value of `var` in environment `env` is stored.
    fn env_secret_key(&self, env: &str, var: &str) -> SecretKey;
    /// How an import note names environment `env`'s file.
    fn env_file_label(&self, env: &str) -> String;

    /// Whether this host holds the global environments rather than a collection's.
    fn is_global(&self) -> bool {
        false
    }

    /// Read the disk again after it turned out not to match. The global environments are opened
    /// anew by their caller.
    fn changed_on_disk(&mut self) {}

    /// The environment whose file stem is `name`.
    fn env(&self, name: &str) -> Option<&Environment> {
        self.envs().iter().find(|e| e.name() == name)
    }

    /// The environment whose file stem is `name`, for editing.
    fn env_mut(&mut self, name: &str) -> Option<&mut Environment> {
        self.envs_mut().iter_mut().find(|e| e.name() == name)
    }
}

/// The names marked secret in `env`'s file as it is on disk; `None` when it cannot be read.
pub(crate) fn try_saved_secret_names<H: EnvHost + ?Sized>(
    host: &H,
    env: &str,
) -> Option<Vec<String>> {
    // Re-read the file so a draft, reload or revert can never make the answer stale.
    let path = host.env(env)?.path();
    let doc = Document::load(path).ok()?;
    Some(secret_names(&Environment::from_parts(env.to_owned(), doc)))
}

/// The error for a `refusal` of `action` on environment `name`. Anything but a failed call means
/// the list no longer matches the disk, so it is read again first.
fn refused<H: EnvHost + ?Sized>(
    host: &mut H,
    refusal: Refusal,
    name: &str,
    action: DiskAction,
) -> EnvError {
    if let Refusal::Io { path, source } = refusal {
        return SaveError::Io { path, source }.into();
    }
    host.changed_on_disk();
    EnvError::ChangedOnDisk {
        name: name.to_owned(),
        action,
    }
}

/// The body of [`Collection::check_environment_in_place`] for any [`EnvHost`].
pub(crate) fn check_in_place<H: EnvHost + ?Sized>(
    host: &mut H,
    name: &str,
) -> Result<(), EnvError> {
    let env = host.env(name).ok_or_else(|| not_found(host, name))?;
    if let Err(refusal) = env.spot().check() {
        return Err(refused(host, refusal, name, DiskAction::Saved));
    }
    Ok(())
}

/// The unknown-name error, carrying the names `host` does have.
pub(crate) fn not_found<H: EnvHost + ?Sized>(host: &H, name: &str) -> EnvError {
    EnvError::NotFound {
        name: name.to_owned(),
        available: host.envs().iter().map(|e| e.name().to_owned()).collect(),
        global: host.is_global(),
    }
}

/// Checks `name` as [`Collection::create_environment`] does before it touches the disk:
/// `Ok` with the sanitised base name, which a taken name still suffixes, or
/// [`EnvError::InvalidName`] when no file could carry it.
pub fn check_environment_name(name: &str) -> Result<String, EnvError> {
    let base = sanitize_name(name);
    match validate_name(&base) {
        true => Ok(base),
        false => Err(EnvError::InvalidName {
            name: name.to_owned(),
        }),
    }
}

/// The folder a new environment file is written to.
struct EnvFolder {
    dir: PathBuf,
    /// Whether this call made it.
    made: bool,
    /// Where it leads, asked before the file is written.
    leads_to: Option<PathBuf>,
}

impl EnvFolder {
    /// Makes the folder `dir` when it is missing.
    fn make(dir: PathBuf) -> Result<EnvFolder, SaveError> {
        let made =
            fs::symlink_metadata(&dir).is_err_and(|e| e.kind() == std::io::ErrorKind::NotFound);
        fs::create_dir_all(&dir).map_err(|source| io(&dir, source))?;
        let leads_to = resolved_folder(&dir);
        Ok(EnvFolder {
            dir,
            made,
            leads_to,
        })
    }

    /// Takes a folder this call made away again after a failed write. Only an empty one goes, so a
    /// file someone put there meanwhile keeps it.
    fn discard(&self) {
        if self.made {
            let _ = fs::remove_dir(&self.dir);
        }
    }
}

/// The body of [`Collection::create_environment`] for any [`EnvHost`].
pub(crate) fn create_environment<H: EnvHost + ?Sized>(
    host: &mut H,
    name: &str,
    _store: &dyn SecretStore,
) -> Result<(String, Vec<EnvWarning>), EnvError> {
    Ok((create_filled(host, name, |_| {})?, Vec::new()))
}

/// Create an environment named as [`create_environment`] does and written once, after `fill` has
/// set what else it holds. A failure leaves no file and no entry, and takes the directory along
/// if this call made it. Returns the name used.
pub(crate) fn create_filled<H: EnvHost + ?Sized>(
    host: &mut H,
    name: &str,
    fill: impl FnOnce(&mut Environment),
) -> Result<String, EnvError> {
    let base = check_environment_name(name)?;
    let dir = host.env_dir();
    let taken = stems_on_disk(&dir)?;
    let unique = unique_name(&base, |n| taken.iter().any(|t| t == n));
    let folder = EnvFolder::make(dir.clone())?;
    let mut root = Mapping::new();
    root.insert(Value::from("name"), Value::from(unique.as_str()));
    let doc = Document::new(dir.join(format!("{unique}.yml")), root);
    let mut env = Environment::from_parts(unique.clone(), doc);
    fill(&mut env);
    if let Err(error) = env.save() {
        folder.discard();
        return Err(error.into());
    }
    env.remember_folder(folder.leads_to);
    let envs = host.envs_mut();
    envs.push(env);
    envs.sort_by(|a, b| name_order(a.name(), b.name()));
    Ok(unique)
}

/// The body of [`Collection::duplicate_environment`] for any [`EnvHost`].
pub(crate) fn duplicate_environment<H: EnvHost + ?Sized>(
    host: &mut H,
    from: &str,
    store: &dyn SecretStore,
) -> Result<(String, Vec<EnvWarning>), EnvError> {
    let source = host.env(from).ok_or_else(|| not_found(host, from))?;
    let variables = source.variables();
    let (color, extends) = (source.color(), source.extends());
    let unique = create_filled(host, from, |env| {
        env.set_variables(variables.clone());
        env.set_color(color);
        env.set_extends(extends);
    })?;
    let mut warnings = Vec::new();
    // A secret with no stored value stays unset in the copy.
    for variable in variables.into_iter().filter(|v| v.secret) {
        let copied = store
            .get(&host.env_secret_key(from, &variable.name))
            .and_then(|value| match value {
                Some(value) => store.set(&host.env_secret_key(&unique, &variable.name), &value),
                None => Ok(()),
            });
        if let Err(error) = copied {
            warnings.push(EnvWarning::Secret {
                environment: unique.clone(),
                variable: variable.name,
                error,
            });
        }
    }
    Ok((unique, warnings))
}

/// The body of [`Collection::rename_environment`] for any [`EnvHost`].
pub(crate) fn rename_environment<H: EnvHost + ?Sized>(
    host: &mut H,
    from: &str,
    to: &str,
    store: &dyn SecretStore,
) -> Result<Vec<EnvWarning>, EnvError> {
    let env = host.env(from).ok_or_else(|| not_found(host, from))?;
    if !validate_name(to) {
        return Err(EnvError::InvalidName {
            name: to.to_owned(),
        });
    }
    if from == to {
        return Ok(Vec::new());
    }
    let removed = env.document().disk_state() == DiskState::Removed;
    let new_path = host.env_dir().join(format!("{to}.yml"));
    // No secret moves before the file has its place, so a failure up to here loses none.
    let (secrets, mut warnings) = match removed {
        true => (save_at_new_path(host, from, to, new_path)?, Vec::new()),
        false => rename_file(host, from, to, new_path)?,
    };
    host.envs_mut()
        .sort_by(|a, b| name_order(a.name(), b.name()));

    warnings.extend(move_secrets(host, from, to, secrets, store));
    let extends_from = |e: &Environment| e.extends().as_deref() == Some(from);
    // A child whose name changed its case is read again, to be written under the name it has.
    if (host.envs().iter()).any(|e| extends_from(e) && e.spot().check().is_err()) {
        host.changed_on_disk();
    }
    // Bruno also rewrites each such file's `name` to its file stem.
    for env in host.envs_mut().iter_mut().filter(|e| extends_from(e)) {
        let stem = env.name().to_owned();
        if env.spot().check().is_err() {
            warnings.push(EnvWarning::Extends {
                environment: stem,
                message: "it changed on disk".to_owned(),
            });
            continue;
        }
        env.set_extends(Some(to.to_owned()));
        env.document_mut()
            .set(&["name"], Value::from(stem.as_str()), &[ENV_TOP]);
        if let Err(e) = env.save() {
            warnings.push(EnvWarning::Extends {
                environment: stem,
                message: e.to_string(),
            });
        }
    }
    Ok(warnings)
}

/// Rename the file of `from` to `new_path`, then save the draft there under the name `to`. When
/// that fails the file goes back, or stays with its old content and a warning if it can't. Returns
/// the names marked secret, whose values may move now that the file has its place.
fn rename_file<H: EnvHost + ?Sized>(
    host: &mut H,
    from: &str,
    to: &str,
    new_path: PathBuf,
) -> Result<(Vec<String>, Vec<EnvWarning>), EnvError> {
    let renamed = DiskAction::Renamed;
    let env = host.env(from).ok_or_else(|| not_found(host, from))?;
    let old_path = env.path().to_path_buf();
    // Asked before anything else reads the disk, or a swapped folder answers as a conflict.
    if let Err(refusal) = env.spot().check() {
        return Err(refused(host, refusal, from, renamed));
    }
    check_name_is_free(host, to, &old_path, &new_path)?;
    let env = host.env(from).ok_or_else(|| not_found(host, from))?;
    env.document().check_writable()?;
    let target = Spot::Environment {
        path: &new_path,
        parent: None,
    };
    if let Err(refusal) = env.spot().rename(&target) {
        return Err(refused(host, refusal, from, renamed));
    }
    let Some(env) = host.env_mut(from) else {
        return Err(not_found(host, from));
    };
    let before = env.document().clone();
    env.renamed(to.to_owned(), new_path.clone());
    env.document_mut()
        .set(&["name"], Value::from(to), &[ENV_TOP]);
    let mut secrets = secret_names(env);
    let Err(error) = env.save() else {
        return Ok((secrets, Vec::new()));
    };
    let old = Spot::Environment {
        path: &old_path,
        parent: None,
    };
    if is_free(&new_path, &old_path).unwrap_or(false) && env.spot().rename(&old).is_ok() {
        env.renamed(from.to_owned(), old_path.clone());
        *env.document_mut() = before;
        return Err(error.at(old_path).into());
    }
    // The file still holds the old content, which may mark other names secret than the draft.
    for name in try_saved_secret_names(host, to).unwrap_or_default() {
        if !secrets.contains(&name) {
            secrets.push(name);
        }
    }
    let warning = EnvWarning::NameNotWritten {
        environment: to.to_owned(),
        message: error.to_string(),
    };
    Ok((secrets, vec![warning]))
}

/// Save the draft of `from`, whose file is gone, at `new_path` under the name `to`. A file that
/// came back at the old path is a conflict. A failure leaves the draft as it was. Returns the
/// names marked secret.
fn save_at_new_path<H: EnvHost + ?Sized>(
    host: &mut H,
    from: &str,
    to: &str,
    new_path: PathBuf,
) -> Result<Vec<String>, EnvError> {
    let env = host.env(from).ok_or_else(|| not_found(host, from))?;
    let old_path = env.path().to_path_buf();
    check_name_is_free(host, to, &old_path, &new_path)?;
    if fs::symlink_metadata(&old_path).is_ok() {
        return Err(SaveError::Conflict { path: old_path }.into());
    }
    let folder = EnvFolder::make(host.env_dir())?;
    let Some(env) = host.env_mut(from) else {
        return Err(not_found(host, from));
    };
    let before = env.document().clone();
    env.renamed(to.to_owned(), new_path);
    let doc = env.document_mut();
    doc.set(&["name"], Value::from(to), &[ENV_TOP]);
    // The draft may hold just what the lost file did, and it has to be written all the same.
    doc.mark_unsaved();
    if let Err(error) = env.save() {
        env.renamed(from.to_owned(), old_path);
        *env.document_mut() = before;
        folder.discard();
        return Err(error.into());
    }
    env.remember_folder(folder.leads_to);
    Ok(secret_names(env))
}

/// [`EnvError::Exists`] unless the environment at `old_path` may be called `to`. A file of that
/// name counts even when it did not load; the same file under another case of its name does not,
/// where a rename can change that case.
fn check_name_is_free<H: EnvHost + ?Sized>(
    host: &H,
    to: &str,
    old_path: &Path,
    new_path: &Path,
) -> Result<(), EnvError> {
    if host.env(to).is_some() || !is_free(old_path, new_path).map_err(|e| io(new_path, e))? {
        return Err(EnvError::Exists {
            name: to.to_owned(),
        });
    }
    Ok(())
}

/// Move the stored value of each of `variables` from environment `from` to `to`, unless both names
/// are one entry. A failed move is a warning. The old entries go only once the new ones are written,
/// and not where another environment uses them.
fn move_secrets<H: EnvHost + ?Sized>(
    host: &H,
    from: &str,
    to: &str,
    variables: Vec<String>,
    store: &dyn SecretStore,
) -> Vec<EnvWarning> {
    let mut warnings = Vec::new();
    let mut left = Vec::new();
    for variable in variables {
        let old = host.env_secret_key(from, &variable);
        let new = host.env_secret_key(to, &variable);
        let moved = store.get(&old).and_then(|value| {
            let Some(value) = value else {
                return Ok(false);
            };
            // Where both names are one entry the value is in place already, and deleting the old
            // name would remove it.
            if store.entry_of(&old)? == store.entry_of(&new)? {
                return Ok(false);
            }
            store.set(&new, &value).map(|()| true)
        });
        match moved {
            Ok(true) => left.push(variable),
            Ok(false) => {}
            Err(error) => warnings.push(EnvWarning::Secret {
                environment: to.to_owned(),
                variable,
                error,
            }),
        }
    }
    warnings.extend(delete_undeclared_secrets(
        host,
        (from, to),
        &left,
        &[],
        store,
    ));
    warnings
}

/// The body of [`Collection::check_environment_extends`] for any [`EnvHost`].
pub(crate) fn check_environment_extends<H: EnvHost + ?Sized>(
    host: &H,
    name: &str,
    parent: Option<&str>,
) -> Result<(), EnvError> {
    if host.env(name).is_none() {
        return Err(not_found(host, name));
    }
    let Some(parent) = parent.map(js::js_trim).filter(|p| !p.is_empty()) else {
        return Ok(());
    };
    if parent == name {
        return Err(EnvError::ExtendsItself {
            name: name.to_owned(),
        });
    }
    // The run's own walk, so a refusal reads like the warning a run would give. A break further
    // up that does not involve `name` was there before and stays a run-time warning.
    match environment::walk(host.envs(), name, Some(parent.to_owned())).1 {
        ChainEnd::Missing { child, parent } if child == name => Err(EnvError::ExtendsMissing {
            name: child,
            parent,
        }),
        ChainEnd::Cycle(path) if path.first().map(String::as_str) == Some(name) => {
            Err(EnvError::ExtendsCycle { path })
        }
        _ => Ok(()),
    }
}

/// The body of [`Collection::set_environment_extends`] for any [`EnvHost`].
pub(crate) fn set_environment_extends<H: EnvHost + ?Sized>(
    host: &mut H,
    name: &str,
    parent: Option<&str>,
) -> Result<(), EnvError> {
    check_environment_extends(host, name, parent)?;
    check_in_place(host, name)?;
    // Checked above, so the environment is loaded.
    #[allow(clippy::expect_used)]
    let env = host.env_mut(name).expect("the environment was found above");
    let before = env.extends();
    env.set_extends(parent.map(str::to_owned));
    // A failed save puts the old parent back, so no refused draft lingers.
    if let Err(e) = env.save() {
        env.set_extends(before);
        return Err(e.into());
    }
    Ok(())
}

/// The body of [`Collection::extended_by`] for any [`EnvHost`].
pub(crate) fn extended_by<H: EnvHost + ?Sized>(host: &H, name: &str) -> Vec<String> {
    host.envs()
        .iter()
        .filter(|e| e.name() != name && e.extends().as_deref() == Some(name))
        .map(|e| e.name().to_owned())
        .collect()
}

/// The body of [`Collection::delete_environment`] for any [`EnvHost`].
pub(crate) fn delete_environment<H: EnvHost + ?Sized>(
    host: &mut H,
    name: &str,
    store: &dyn SecretStore,
) -> Result<Vec<EnvWarning>, EnvError> {
    let env = host.env(name).ok_or_else(|| not_found(host, name))?;
    // A delete never leaves a child extending nothing; the user re-points it first.
    let by = extended_by(host, name);
    if !by.is_empty() {
        return Err(EnvError::ExtendedBy {
            name: name.to_owned(),
            by,
            global: host.is_global(),
        });
    }
    let secrets = secret_names(env);
    if let Err(refusal) = env.spot().remove_file() {
        return Err(refused(host, refusal, name, DiskAction::Deleted));
    }
    host.envs_mut().retain(|e| e.name() != name);
    Ok(delete_undeclared_secrets(
        host,
        (name, name),
        &secrets,
        &[],
        store,
    ))
}

/// The body of [`Collection::set_variable_secret`] for any [`EnvHost`].
pub(crate) fn set_variable_secret<H: EnvHost + ?Sized>(
    host: &mut H,
    env: &str,
    var: &str,
    secret: bool,
    store: &dyn SecretStore,
) -> Result<Vec<EnvWarning>, EnvError> {
    check_in_place(host, env)?;
    let key = host.env_secret_key(env, var);
    let Some(environment) = host.env_mut(env) else {
        return Err(not_found(host, env));
    };
    let mut vars = environment.variables();
    let before = vars.clone();
    let index =
        vars.iter()
            .position(|v| v.name == var)
            .ok_or_else(|| EnvError::VariableNotFound {
                environment: env.to_owned(),
                variable: var.to_owned(),
            })?;
    if vars[index].secret == secret {
        return Ok(Vec::new());
    }
    let refused = |error| EnvError::SecretStore {
        environment: env.to_owned(),
        variable: var.to_owned(),
        error,
    };
    let entry = &mut vars[index];
    if secret {
        // Store first: once the file drops the value, the store holds the only copy.
        let value = match &entry.value {
            VarValue::Text(text) | VarValue::Typed { data: text, .. } => text,
        };
        let previous = store.get(&key).map_err(refused)?;
        // An empty plain value says nothing about the secret, so a value already stored stays.
        if !value.is_empty() || previous.is_none() {
            store.set(&key, value).map_err(refused)?;
        }
        entry.secret = true;
        environment.set_variables(vars);
        // On a failed save the file still holds the value: the draft goes back and the store
        // returns to what it held before this call. A failed restore is ignored on purpose:
        // the save error is the one reported.
        if let Err(e) = environment.save() {
            environment.set_variables(before);
            let _ = match previous {
                Some(old) => store.set(&key, &old),
                None => store.delete(&key),
            };
            return Err(e.into());
        }
        return Ok(Vec::new());
    }

    let value = store.get(&key).map_err(refused)?.unwrap_or_default();
    entry.secret = false;
    entry.value = match &entry.value {
        VarValue::Typed { kind, .. } => VarValue::Typed {
            kind: kind.clone(),
            data: value,
        },
        VarValue::Text(_) => VarValue::Text(value),
    };
    environment.set_variables(vars);
    if let Err(e) = environment.save() {
        environment.set_variables(before);
        return Err(e.into());
    }
    let declared = secret_names(environment);
    let vars = [var.to_owned()];
    Ok(delete_undeclared_secrets(
        host,
        (env, env),
        &vars,
        &declared,
        store,
    ))
}

/// Port of `generateUniqueName` (bruno-electron `utils/filesystem.js`).
fn unique_name(base: &str, taken: impl Fn(&str) -> bool) -> String {
    if !taken(base) {
        return base.to_owned();
    }
    let mut candidate = format!("{base} copy");
    let mut counter = 1;
    while taken(&candidate) {
        counter += 1;
        candidate = format!("{base} copy {counter}");
    }
    candidate
}

/// The stems of every `.yml` file in `dir`, loadable or not, as Bruno lists them.
fn stems_on_disk(dir: &Path) -> Result<Vec<String>, EnvError> {
    Ok(stems_if_readable(dir)?.unwrap_or_default())
}

/// As [`stems_on_disk`], with `None` when `dir` reads as not found.
fn stems_if_readable(dir: &Path) -> Result<Option<Vec<String>>, EnvError> {
    let entries = match fs::read_dir(dir) {
        Ok(entries) => entries,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(source) => return Err(io(dir, source).into()),
    };
    stems_from(entries.map(|e| e.map(|e| e.file_name())), dir).map(Some)
}

/// Check that a `dir` which reads as not found really means zero files. A dangling link may be
/// a drive that is not mounted, and a gone root says nothing about its files, so both are errors.
/// The caller says whether `dir` lives in a collection: a global directory has no root to check,
/// since one never created is the ordinary fresh install.
fn confirm_no_directory(dir: &Path, in_collection: bool) -> Result<(), EnvError> {
    let unknown = |path: &Path| EnvError::FilesUnknown {
        path: path.to_owned(),
    };
    match fs::symlink_metadata(dir) {
        Ok(_) => return Err(unknown(dir)),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
        Err(source) => return Err(io(dir, source).into()),
    }
    let Some(root) = dir.parent().filter(|_| in_collection) else {
        return Ok(());
    };
    match fs::metadata(root) {
        Ok(_) => Ok(()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Err(unknown(root)),
        Err(source) => Err(io(root, source).into()),
    }
}

/// The `.yml` stems among directory entry names; one unreadable entry fails the listing. A name
/// that is not text gives the lossy stem the loader names that environment by.
fn stems_from(
    names: impl Iterator<Item = std::io::Result<std::ffi::OsString>>,
    dir: &Path,
) -> Result<Vec<String>, EnvError> {
    let mut stems = Vec::new();
    for name in names {
        let name = name.map_err(|source| io(dir, source))?;
        if let Some(stem) = name.to_string_lossy().strip_suffix(".yml") {
            stems.push(stem.to_owned());
        }
    }
    Ok(stems)
}

/// The names `env`'s file marks secret, read fresh. A file that gives no reliable answer is
/// an error, because every stored value would otherwise look like an orphan.
fn declared_secrets<H: EnvHost + ?Sized>(host: &H, env: &str) -> Result<Vec<String>, EnvError> {
    let environment = host.env(env).ok_or_else(|| not_found(host, env))?;
    let unreadable = |message: String| EnvError::Unreadable {
        environment: env.to_owned(),
        message,
    };
    let doc = Document::load(environment.path()).map_err(|e| unreadable(e.to_string()))?;
    // `Environment::variables` reads a bad shape as empty, so the shape is checked here.
    let well_formed = match doc.get(&["variables"]) {
        None | Some(Value::Null) => true,
        Some(Value::Sequence(items)) => items.iter().all(Value::is_mapping),
        Some(_) => false,
    };
    if !well_formed {
        return Err(unreadable(
            "`variables` is not a list of mappings".to_owned(),
        ));
    }
    Ok(secret_names(&Environment::from_parts(env.to_owned(), doc)))
}

/// The body of [`Collection::orphaned_secrets`] for any [`EnvHost`].
pub(crate) fn orphaned_secrets<H: EnvHost + ?Sized>(
    host: &H,
    env: &str,
    store: &dyn SecretStore,
) -> Result<Vec<String>, EnvError> {
    let declared = declared_secrets(host, env)?;
    let root = host.env_secret_key(env, "").collection;
    let stored = store.list(&root).map_err(|error| EnvError::SecretList {
        environment: env.to_owned(),
        error,
    })?;
    let open: BTreeSet<StoredName> = stored
        .into_iter()
        .filter(|key| key.environment == env && !declared.contains(&key.variable))
        .map(|key| (key.environment, key.variable))
        .collect();
    if open.is_empty() {
        return Ok(Vec::new());
    }
    let files = host.file_stems()?;
    // The names just read are handed on: the file may have another name on disk by now.
    let answers = BTreeMap::from([(env.to_owned(), Ok(declared.into_iter().collect()))]);
    let ask = |environment: &str, variable: &str| {
        entry_of(store, &root, environment, variable).map_err(|error| EnvError::SecretList {
            environment: env.to_owned(),
            error,
        })
    };
    leftovers(host, &files, answers, open, ask)?.certain()
}

/// The body of [`Collection::remove_orphaned_secrets`] for any [`EnvHost`].
pub(crate) fn remove_orphaned_secrets<H: EnvHost + ?Sized>(
    host: &H,
    env: &str,
    names: &[String],
    store: &dyn SecretStore,
) -> Result<Vec<EnvWarning>, EnvError> {
    // Deriving the set here gives one rule for a name declared again, already gone or mistyped.
    let orphans = orphaned_secrets(host, env, store)?;
    delete_allowed(host, env, names, &orphans, store)
}

/// Delete `names` of `env` if `allowed` holds every one and no unsaved secret has the value of
/// any, else refuse and delete nothing.
fn delete_allowed<H: SecretHome + ?Sized>(
    home: &H,
    env: &str,
    names: &[String],
    allowed: &[String],
    store: &dyn SecretStore,
) -> Result<Vec<EnvWarning>, EnvError> {
    let refused: Vec<String> = names
        .iter()
        .filter(|name| !allowed.contains(name))
        .cloned()
        .collect();
    if !refused.is_empty() {
        return Err(EnvError::NotOrphaned {
            environment: env.to_owned(),
            variables: refused,
        });
    }
    refuse_used_by_unsaved(home, env, names, store)?;
    let failed = names.iter().filter_map(|name| {
        let error = store.delete(&home.key(env, name)).err()?;
        Some(EnvWarning::Secret {
            environment: env.to_owned(),
            variable: name.clone(),
            error,
        })
    });
    Ok(failed.collect())
}

/// Refuse with [`EnvError::UsedByUnsaved`] when a secret of a loaded environment with unsaved
/// changes has the entry of one of `names` of `env`. A store that does not say is
/// [`EnvError::SecretList`].
pub(crate) fn refuse_used_by_unsaved<H: SecretHome + ?Sized>(
    home: &H,
    env: &str,
    names: &[String],
    store: &dyn SecretStore,
) -> Result<(), EnvError> {
    let unsaved = home.unsaved();
    if unsaved.is_empty() {
        return Ok(());
    }
    let root = home.key(env, "").collection;
    let ask = |environment: &str, variable: &str| {
        entry_of(store, &root, environment, variable).map_err(|error| EnvError::SecretList {
            environment: env.to_owned(),
            error,
        })
    };
    let mut in_use = HashSet::new();
    for (environment, variable) in &unsaved {
        in_use.insert(ask(environment, variable)?);
    }
    let mut used = Vec::new();
    for name in names {
        if in_use.contains(&ask(env, name)?) {
            used.push(name.clone());
        }
    }
    if used.is_empty() {
        return Ok(());
    }
    Err(EnvError::UsedByUnsaved {
        environment: env.to_owned(),
        variables: used,
    })
}

/// A stored secret a person may want gone: an orphan, or one whose environment has no file.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct OrphanedSecret {
    /// The environment name as stored, which is untrusted text.
    pub environment: String,
    /// The variable name as stored, which is untrusted text.
    pub variable: String,
    /// Whether the environment has a file; false means the name lives only in the store.
    pub has_file: bool,
}

/// What a collection-wide look at the store found.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
#[non_exhaustive]
pub struct OrphanReport {
    /// Sorted by environment, then variable, each once.
    pub orphans: Vec<OrphanedSecret>,
    /// Sorted environments whose file gives no answer and may declare a stored key, so that key
    /// is not listed.
    pub unreadable: Vec<String>,
}

/// The secrets left under a root that no longer exists. No file can be read there, so every
/// key under it counts as having none.
#[derive(Debug, Clone)]
#[non_exhaustive]
pub struct MovedRoot {
    root: PathBuf,
}

impl MovedRoot {
    /// Name a gone root. The path is taken as text, not canonicalised, apart from collapsing
    /// `//` and dropping trailing slashes and `.`, which stored roots never have. Refused when
    /// relative ([`EnvError::OldRootRelative`]) or unless it is certainly absent
    /// ([`EnvError::OldRootExists`], [`EnvError::OldRootUnknown`]).
    pub fn new(root: impl Into<PathBuf>) -> Result<MovedRoot, EnvError> {
        let root = root.into().components().collect();
        let moved = MovedRoot { root };
        if !moved.root.is_absolute() {
            return Err(EnvError::OldRootRelative { path: moved.root });
        }
        moved.confirm_absent()?;
        Ok(moved)
    }

    /// The roots `store` holds secrets under that are certainly gone, sorted, each one a path
    /// [`MovedRoot::new`] takes. Never reads a value; fails when the store cannot list them all.
    pub fn gone_roots(store: &dyn SecretStore) -> Result<Vec<PathBuf>, SecretError> {
        let mut roots: Vec<PathBuf> = store
            .list_roots()?
            .into_iter()
            .filter(|root| MovedRoot::new(root.as_path()).is_ok())
            .collect();
        roots.sort();
        roots.dedup();
        Ok(roots)
    }

    /// Every key under the root, none with a file. Refused if the root has come back.
    pub fn all_orphaned_secrets(&self, store: &dyn SecretStore) -> Result<OrphanReport, EnvError> {
        all_orphaned_secrets(self, store)
    }

    /// The variables stored under `env`, sorted. Refused if the root has come back.
    pub fn fileless_secrets(
        &self,
        env: &str,
        store: &dyn SecretStore,
    ) -> Result<Vec<String>, EnvError> {
        fileless_secrets(self, env, store)
    }

    /// Delete the named secrets of `env`. Refused, deleting nothing, unless every name is stored
    /// now and the root is still absent. A failed delete is a warning and the rest still go.
    pub fn remove_fileless_secrets(
        &self,
        env: &str,
        names: &[String],
        store: &dyn SecretStore,
    ) -> Result<Vec<EnvWarning>, EnvError> {
        remove_fileless_secrets(self, env, names, store)
    }

    /// A link at the root counts as something there, so its target is not followed.
    fn confirm_absent(&self) -> Result<(), EnvError> {
        let path = || self.root.clone();
        match fs::symlink_metadata(&self.root) {
            Ok(_) => Err(EnvError::OldRootExists { path: path() }),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
            Err(e) => Err(EnvError::OldRootUnknown {
                path: path(),
                message: e.to_string(),
            }),
        }
    }
}

/// A place secrets are stored under, whether or not it still has files.
pub(crate) trait SecretHome {
    /// Where the secret value of `var` in environment `env` is stored.
    fn key(&self, env: &str, var: &str) -> SecretKey;
    /// Every environment with a file now, from a fresh read. An error means unknown, not none.
    fn file_stems(&self) -> Result<Vec<String>, EnvError>;
    /// The names `env`'s file marks secret, for a name in [`SecretHome::file_stems`].
    fn declared(&self, env: &str) -> Result<Vec<String>, EnvError>;
    /// The secrets, as (environment, variable), of loaded environments with unsaved changes.
    fn unsaved(&self) -> Vec<(String, String)>;
}

impl<H: EnvHost + ?Sized> SecretHome for H {
    fn key(&self, env: &str, var: &str) -> SecretKey {
        self.env_secret_key(env, var)
    }

    fn file_stems(&self) -> Result<Vec<String>, EnvError> {
        let dir = self.env_dir();
        match stems_if_readable(&dir)? {
            Some(stems) => Ok(stems),
            None => confirm_no_directory(&dir, !self.is_global()).map(|()| Vec::new()),
        }
    }

    fn declared(&self, env: &str) -> Result<Vec<String>, EnvError> {
        declared_secrets(self, env)
    }

    fn unsaved(&self) -> Vec<(String, String)> {
        let drafts = self.envs().iter().filter(|e| e.is_dirty());
        drafts
            .flat_map(|e| {
                let names = secret_names(e).into_iter();
                names.map(|name| (e.name().to_owned(), name))
            })
            .collect()
    }
}

impl SecretHome for MovedRoot {
    fn key(&self, env: &str, var: &str) -> SecretKey {
        SecretKey::new(&self.root, env, var)
    }

    // Every call passes through here, so a root that came back is refused at that call.
    fn file_stems(&self) -> Result<Vec<String>, EnvError> {
        self.confirm_absent()?;
        Ok(Vec::new())
    }

    fn declared(&self, env: &str) -> Result<Vec<String>, EnvError> {
        Err(EnvError::Unreadable {
            environment: env.to_owned(),
            message: "its collection is gone".to_owned(),
        })
    }

    fn unsaved(&self) -> Vec<(String, String)> {
        Vec::new()
    }
}

/// The body of `all_orphaned_secrets` for anything secrets are stored under.
pub(crate) fn all_orphaned_secrets<H: SecretHome + ?Sized>(
    home: &H,
    store: &dyn SecretStore,
) -> Result<OrphanReport, EnvError> {
    let files = home.file_stems()?;
    let root = home.key("", "").collection;
    let keys = store
        .list(&root)
        .map_err(|error| EnvError::SecretListRoot {
            root: root.clone(),
            error,
        })?;
    let stored = (keys.into_iter())
        .map(|key| (key.environment, key.variable))
        .collect();
    let ask = |environment: &str, variable: &str| {
        entry_of(store, &root, environment, variable).map_err(|error| EnvError::SecretListRoot {
            root: root.clone(),
            error,
        })
    };
    let found = leftovers(home, &files, BTreeMap::new(), stored, ask)?;
    let orphans = (found.unused.into_iter())
        .map(|(environment, variable)| OrphanedSecret {
            has_file: files.contains(&environment),
            environment,
            variable,
        })
        .collect();
    Ok(OrphanReport {
        orphans,
        unreadable: found.unanswered.into_keys().collect(),
    })
}

/// An environment and a variable, as stored.
type StoredName = (String, String);

/// For each environment file the names it marks secret, or why it gives no answer.
type Answers = BTreeMap<String, Result<BTreeSet<String>, String>>;

/// The stored keys that no file declares, under their own name or another spelling of it.
struct Leftovers {
    /// The keys that are certainly not in use.
    unused: BTreeSet<StoredName>,
    /// The files that may use one of the other keys but give no answer, and why.
    unanswered: BTreeMap<String, String>,
}

impl Leftovers {
    /// The variables of the unused keys, or an error when a file left one of them open.
    fn certain(self) -> Result<Vec<String>, EnvError> {
        if let Some((environment, message)) = self.unanswered.into_iter().next() {
            return Err(EnvError::Unreadable {
                environment,
                message,
            });
        }
        Ok(self.unused.into_iter().map(|(_, name)| name).collect())
    }
}

/// Which of `stored` nothing uses. `files` are the environments with a file, `answers` what is
/// already known of some, and `ask` gives the entry that a name reaches. Its error, or one that
/// leaves the files unknown, fails the whole call.
fn leftovers<H: SecretHome + ?Sized>(
    home: &H,
    files: &[String],
    mut answers: Answers,
    stored: BTreeSet<StoredName>,
    ask: impl Fn(&str, &str) -> Result<SecretKey, EnvError>,
) -> Result<Leftovers, EnvError> {
    // By exact name first: that reads only the files of stored keys and asks nothing.
    let mut open = BTreeSet::new();
    for (environment, variable) in stored {
        if files.contains(&environment) {
            read_answer(home, &environment, &mut answers)?;
        }
        let names = answers.get(&environment).and_then(|a| a.as_ref().ok());
        if !names.is_some_and(|names| names.contains(&variable)) {
            open.insert((environment, variable));
        }
    }
    let mut found = Leftovers {
        unused: BTreeSet::new(),
        unanswered: BTreeMap::new(),
    };
    if open.is_empty() || (files.is_empty() && answers.is_empty()) {
        found.unused = open;
        return Ok(found);
    }
    for file in files {
        read_answer(home, file, &mut answers)?;
    }

    // A declared secret settles its entry, whatever the unreadable files may hold.
    let mut in_use = HashSet::new();
    for (file, names) in &answers {
        for name in names.iter().flatten() {
            in_use.insert(ask(file, name)?);
        }
    }
    let mut undecided = Vec::new();
    for key in open {
        let entry = ask(&key.0, &key.1)?;
        if !in_use.contains(&entry) {
            undecided.push((key, entry));
        }
    }

    // A file without an answer may declare any variable, so each open one is tried under it.
    let variables: BTreeSet<&str> = undecided.iter().map(|((_, v), _)| v.as_str()).collect();
    let mut may_use: HashMap<SecretKey, Vec<(&String, &String)>> = HashMap::new();
    for (file, answer) in &answers {
        let Err(reason) = answer else { continue };
        for variable in &variables {
            let entry = ask(file, variable)?;
            may_use.entry(entry).or_default().push((file, reason));
        }
    }
    for (key, entry) in &undecided {
        match may_use.get(entry) {
            Some(files) => {
                let files = files.iter().map(|(f, r)| ((*f).clone(), (*r).clone()));
                found.unanswered.extend(files);
            }
            None => {
                found.unused.insert(key.clone());
            }
        }
    }
    Ok(found)
}

/// Read what `environment`'s file declares into `answers`, unless it is there already.
fn read_answer<H: SecretHome + ?Sized>(
    home: &H,
    environment: &str,
    answers: &mut Answers,
) -> Result<(), EnvError> {
    if answers.contains_key(environment) {
        return Ok(());
    }
    let answer = match home.declared(environment) {
        Ok(names) => Ok(names.into_iter().collect()),
        Err(EnvError::Unreadable { message, .. }) => Err(message),
        Err(EnvError::NotFound { .. }) => Err("the file is not loaded".to_owned()),
        Err(e) => return Err(e),
    };
    answers.insert(environment.to_owned(), answer);
    Ok(())
}

/// The entry that a name under the listed `root` reaches. The key is built from that root,
/// because a home resolves its own on disk at every call.
fn entry_of(
    store: &dyn SecretStore,
    root: &Path,
    environment: &str,
    variable: &str,
) -> Result<SecretKey, SecretError> {
    store.entry_of(&SecretKey::new(root, environment, variable))
}

/// The body of `fileless_secrets` for anything secrets are stored under.
pub(crate) fn fileless_secrets<H: SecretHome + ?Sized>(
    home: &H,
    env: &str,
    store: &dyn SecretStore,
) -> Result<Vec<String>, EnvError> {
    let files = home.file_stems()?;
    if files.iter().any(|stem| stem == env) {
        return Err(EnvError::HasFile {
            environment: env.to_owned(),
        });
    }
    let root = home.key(env, "").collection;
    let stored = store.list(&root).map_err(|error| EnvError::SecretList {
        environment: env.to_owned(),
        error,
    })?;
    let stored = (stored.into_iter())
        .filter(|key| key.environment == env)
        .map(|key| (key.environment, key.variable))
        .collect();
    let ask = |environment: &str, variable: &str| {
        entry_of(store, &root, environment, variable).map_err(|error| EnvError::SecretList {
            environment: env.to_owned(),
            error,
        })
    };
    leftovers(home, &files, BTreeMap::new(), stored, ask)?.certain()
}

/// The body of `remove_fileless_secrets` for anything secrets are stored under.
pub(crate) fn remove_fileless_secrets<H: SecretHome + ?Sized>(
    home: &H,
    env: &str,
    names: &[String],
    store: &dyn SecretStore,
) -> Result<Vec<EnvWarning>, EnvError> {
    // Re-deriving here answers for a file that came back as well as for a mistyped name.
    let stored = fileless_secrets(home, env, store)?;
    delete_allowed(home, env, names, &stored, store)
}

pub(crate) fn secret_names(env: &Environment) -> Vec<String> {
    env.variables()
        .into_iter()
        .filter(|v| v.secret)
        .map(|v| v.name)
        .collect()
}

fn io(path: &Path, source: std::io::Error) -> SaveError {
    SaveError::Io {
        path: PathBuf::from(path),
        source,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::global_env::GlobalEnvironments;
    use std::ffi::OsString;

    #[test]
    fn stems_keep_yml_names_only() {
        let names = ["a.yml", "notes.txt", "b.yaml"].map(|n| Ok(OsString::from(n)));
        let stems = stems_from(names.into_iter(), Path::new("d")).expect("ok");
        assert_eq!(stems, ["a"]);
    }

    #[test]
    fn one_unreadable_entry_fails_the_listing() {
        let names = vec![
            Ok(OsString::from("a.yml")),
            Err(std::io::Error::other("bad entry")),
            Ok(OsString::from("b.yml")),
        ];
        let error = stems_from(names.into_iter(), Path::new("d")).expect_err("fails");
        assert!(matches!(error, EnvError::Save(SaveError::Io { .. })));
    }

    #[test]
    fn a_folder_swapped_while_an_environment_is_made_is_not_taken_for_its_own() {
        let (dir, out) = (
            tempfile::tempdir().expect("dir"),
            tempfile::tempdir().expect("dir"),
        );
        let root = "opencollection: 1.0.0\ninfo:\n  name: C\n";
        fs::write(dir.path().join("opencollection.yml"), root).expect("write");
        let mut c = Collection::open(dir.path()).expect("opens");
        let environments = dir.path().join(ENVIRONMENTS_DIR);
        // `fill` runs once the folder is there and before the file is written.
        create_filled(&mut c, "dev", |_| {
            fs::remove_dir(&environments).expect("rm");
            crate::in_place::tests::link(out.path(), &environments);
        })
        .expect("creates");
        let err = c.delete_environment("dev", &crate::MemoryStore::new());
        assert!(
            matches!(err, Err(EnvError::ChangedOnDisk { .. })),
            "{err:?}"
        );
        assert!(out.path().join("dev.yml").exists());
    }

    /// `dev` with a stored secret, and `child` extending it.
    fn renamable() -> (tempfile::TempDir, Collection, crate::MemoryStore) {
        let dir = tempfile::tempdir().expect("dir");
        let root = "opencollection: 1.0.0\ninfo:\n  name: C\n";
        fs::write(dir.path().join("opencollection.yml"), root).expect("write");
        let environments = dir.path().join(ENVIRONMENTS_DIR);
        fs::create_dir(&environments).expect("mkdir");
        for (name, text) in [
            (
                "dev",
                "name: dev\nvariables:\n  - secret: true\n    name: token\n",
            ),
            ("child", "name: child\nextends: dev\n"),
        ] {
            fs::write(environments.join(format!("{name}.yml")), text).expect("write");
        }
        let c = Collection::open(dir.path()).expect("opens");
        let store = crate::MemoryStore::new();
        for name in ["token", "theirs"] {
            store.set(&c.secret_key("dev", name), name).expect("sets");
        }
        (dir, c, store)
    }

    /// What another program writes over the file between the check and the rename.
    const THEIRS: &str = "name: theirs\nvariables:\n  - secret: true\n    name: theirs\n";

    fn stored(c: &Collection, store: &crate::MemoryStore, env: &str) -> [bool; 2] {
        ["token", "theirs"].map(|name| {
            let value = store.get(&c.secret_key(env, name)).expect("gets");
            value.is_some()
        })
    }

    #[test]
    fn a_draft_that_cannot_be_saved_puts_the_file_name_back() {
        let (dir, mut c, store) = renamable();
        let env = c.environment_mut("dev").expect("loaded");
        env.set_color(Some("#ff0000".into()));
        let at = dir.path().join(ENVIRONMENTS_DIR).join("dev.yml");
        let (file, mut first) = (at.clone(), true);
        let _hook = crate::in_place::hook::set(move |_| {
            if std::mem::take(&mut first) {
                fs::write(&file, THEIRS)?;
            }
            Ok(())
        });
        let err = c.rename_environment("dev", "live", &store);
        let err = err.expect_err("a conflict");
        // The error names the file where it is, not where it was for a moment.
        assert!(
            matches!(&err, EnvError::Save(SaveError::Conflict { path }) if *path == at),
            "{err:?}"
        );
        assert_eq!(fs::read_to_string(&at).expect("read"), THEIRS);
        assert!(c.environment("live").is_none());
        let env = c.environment("dev").expect("listed");
        assert!(env.is_dirty(), "the edit is still unsaved");
        let name = env.document().get(&["name"]).and_then(Value::as_str);
        assert_eq!(name, Some("dev"));
        assert_eq!(stored(&c, &store, "dev"), [true, true]);
        let child = c.environment("child").expect("listed");
        assert_eq!(child.extends().as_deref(), Some("dev"));
    }

    #[test]
    fn a_file_name_that_cannot_go_back_keeps_the_rename_with_a_warning() {
        let (dir, mut c, store) = renamable();
        let environments = dir.path().join(ENVIRONMENTS_DIR);
        let (file, mut first) = (environments.join("dev.yml"), true);
        let _hook = crate::in_place::hook::set(move |_| {
            if std::mem::take(&mut first) {
                return fs::write(&file, THEIRS);
            }
            Err(std::io::Error::other("busy"))
        });
        let warnings = c.rename_environment("dev", "live", &store).expect("stands");
        let [EnvWarning::NameNotWritten { environment, .. }] = warnings.as_slice() else {
            panic!("{warnings:?}")
        };
        assert_eq!(environment, "live");
        let text = warnings[0].to_string();
        let start = "environment `live` still has its old name inside the file: ";
        assert!(text.starts_with(start), "{text}");
        let read = fs::read_to_string(environments.join("live.yml"));
        assert_eq!(read.expect("the file moved"), THEIRS);
        assert!(!environments.join("dev.yml").exists());
        // Secrets the draft marks move, and those the file marks now.
        assert_eq!(stored(&c, &store, "live"), [true, true]);
        assert_eq!(stored(&c, &store, "dev"), [false, false]);
        let child = c.environment("child").expect("listed");
        assert_eq!(child.extends().as_deref(), Some("live"));
    }

    /// Neither the copy of `from` nor a new environment with an unwritable name leaves a trace.
    fn leaves_nothing_when_it_fails<H: EnvHost>(host: &mut H, from: &str) {
        let store = crate::MemoryStore::new();
        let unreadable = crate::yaml::checked::UNREADABLE;
        let source = host.env_mut(from).expect("loaded");
        let value = VarValue::Text(unreadable.to_owned());
        source.set_variables(vec![EnvVariable::new("host", value)]);
        // Gone since it was loaded, so the copy has to make the directory again.
        let dir = host.env_dir();
        fs::remove_dir_all(&dir).expect("remove");
        for made in [
            duplicate_environment(host, from, &store),
            create_environment(host, unreadable, &store),
        ] {
            let error = made.expect_err("refused").to_string();
            assert!(error.contains("would not read back"), "{error}");
            assert!(!dir.exists(), "the directory goes again");
            assert_eq!(host.envs().len(), 1, "only the source is listed");
        }
        fs::create_dir(&dir).expect("mkdir");
        duplicate_environment(host, from, &store).expect_err("refused");
        assert_eq!(fs::read_dir(&dir).expect("still there").count(), 0);
    }

    #[test]
    fn a_failed_copy_or_creation_leaves_no_file_no_entry_and_no_new_directory() {
        let dir = tempfile::tempdir().expect("dir");
        let root = "opencollection: 1.0.0\ninfo:\n  name: C\n";
        fs::write(dir.path().join("opencollection.yml"), root).expect("write");
        let environments = dir.path().join(ENVIRONMENTS_DIR);
        fs::create_dir(&environments).expect("mkdir");
        fs::write(environments.join("dev.yml"), "name: dev\n").expect("write");
        let mut globals = GlobalEnvironments::open(&environments).expect("opens");
        let mut collection = Collection::open(dir.path()).expect("opens");
        leaves_nothing_when_it_fails(&mut collection, "dev");
        leaves_nothing_when_it_fails(&mut globals, "dev");
    }
}
