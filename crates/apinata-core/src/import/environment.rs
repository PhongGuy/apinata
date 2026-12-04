//! Writing an imported environment: the file first, then its secret values into the store, so
//! the staged collection writer can run the two halves on either side of its rename.

use super::write::placed;
use super::{ImportError, ImportNote, ImportReport, ImportedEnvironment, NoteKind};
use crate::collection::Collection;
use crate::edit::VarValue;
use crate::env_file::EnvVariable;
use crate::env_ops::{self, EnvHost};
use crate::global_env::GlobalEnvironments;
use crate::secrets::{MemoryStore, SecretStore};

/// What the file half wrote and what the secret half still has to store.
pub(crate) struct WrittenEnvironment {
    /// The name `create_environment` chose.
    pub(crate) name: String,
    /// `environments/<name>.yml` in a collection, the full path for a global environment.
    pub(crate) file: String,
    /// The environment's notes, each tied to `file`.
    pub(crate) notes: Vec<ImportNote>,
    /// `(source, variable name, value)` per secret, in order.
    pub(crate) secrets: Vec<(String, String, String)>,
}

/// Write `env` as a new environment of `collection`, named as `create_environment` does, and
/// store its secret values in `secrets`. Returns the name used and a report; a secret without a
/// value, or one the store refuses, is listed in `secrets_to_enter` and the file is kept.
/// Fails when the environment file cannot be created or saved.
pub fn add_environment(
    collection: &mut Collection,
    env: &ImportedEnvironment,
    secrets: &dyn SecretStore,
) -> Result<(String, ImportReport), ImportError> {
    add_to(collection, env, secrets)
}

/// As [`add_environment`], but as a new global environment, its secrets stored under
/// [`GlobalEnvironments::secret_key`]. Nothing is merged into an existing one.
pub fn add_global_environment(
    globals: &mut GlobalEnvironments,
    env: &ImportedEnvironment,
    secrets: &dyn SecretStore,
) -> Result<(String, ImportReport), ImportError> {
    add_to(globals, env, secrets)
}

fn add_to<H: EnvHost>(
    host: &mut H,
    env: &ImportedEnvironment,
    secrets: &dyn SecretStore,
) -> Result<(String, ImportReport), ImportError> {
    let written = write_environment_file(host, env)?;
    let mut report = ImportReport {
        notes: written.notes.clone(),
        environments: vec![written.name.clone()],
        ..ImportReport::default()
    };
    store_secrets(host, &written, secrets, &mut report);
    super::unstored::fold(&mut report.notes);
    Ok((written.name, report))
}

/// Create the environment, set its variables (secret values never written) and save. Touches no
/// store.
pub(crate) fn write_environment_file<H: EnvHost>(
    host: &mut H,
    env: &ImportedEnvironment,
) -> Result<WrittenEnvironment, ImportError> {
    // Creating an environment writes no secret, so a throwaway store keeps the real one untouched.
    let (name, _) = env_ops::create_environment(host, &env.name, &MemoryStore::new())?;
    let file = host.env_file_label(&name);
    let mut secrets = Vec::new();
    let mut variables = Vec::with_capacity(env.variables.len());
    for (j, variable) in env.variables.iter().enumerate() {
        if !variable.secret {
            variables.push(variable.clone());
            continue;
        }
        let source = env
            .sources
            .get(j)
            .cloned()
            .unwrap_or_else(|| format!("variables[{j}]"));
        let value = match &variable.value {
            VarValue::Text(text) => text.clone(),
            VarValue::Typed { data, .. } => data.clone(),
        };
        secrets.push((source, variable.name.clone(), value));
        let mut secret = EnvVariable::secret(variable.name.clone());
        secret.enabled = variable.enabled;
        variables.push(secret);
    }
    let Some(environment) = host.env_mut(&name) else {
        return Err(env_ops::not_found(host, &name).into());
    };
    environment.set_variables(variables);
    environment.save()?;
    let mut notes: Vec<ImportNote> = placed(&env.notes, file.clone()).collect();
    // A name already taken gets a suffix, which the user would otherwise not see.
    if let Ok(base) = env_ops::check_environment_name(&env.name)
        && base != name
    {
        let detail =
            format!("an environment named `{base}` already exists, so this one is `{name}`");
        let mut note = ImportNote::new("name", NoteKind::Renamed, detail);
        note.file = Some(file.clone());
        notes.insert(0, note);
    }
    Ok(WrittenEnvironment {
        name,
        file,
        notes,
        secrets,
    })
}

/// Store each secret with a non-empty value under the host's key for `(written.name, var)`.
/// An empty value or a failed `set` adds a `NeedsInput` note and a `secrets_to_enter` entry.
pub(crate) fn store_secrets<H: EnvHost>(
    host: &H,
    written: &WrittenEnvironment,
    secrets: &dyn SecretStore,
    report: &mut ImportReport,
) {
    for (source, variable, value) in &written.secrets {
        let mut note = if value.is_empty() {
            let detail = format!("the secret `{variable}` has no value; enter it before sending");
            ImportNote::new(source.clone(), NoteKind::NeedsInput, detail)
        } else {
            match secrets.set(&host.env_secret_key(&written.name, variable), value) {
                Ok(()) => continue,
                Err(error) => super::unstored::note(source.clone(), variable, &error),
            }
        };
        note.file = Some(written.file.clone());
        report.notes.push(note);
        report
            .secrets_to_enter
            .push((written.name.clone(), variable.clone()));
    }
}
