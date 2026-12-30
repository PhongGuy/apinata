//! Naming and recognising the collection's network secrets, which live in `.env` and are
//! referenced from the collection file as `{{process.env.NAME}}`.

use crate::command::{Edit, NetworkSlot};
use apinata_core::{
    Collection, CollectionNetwork, CollectionProxy, DotenvBackup, DotenvMoves as Moves,
    dotenv_quotable, dotenv_references,
};
use std::collections::BTreeSet;

// The naming rule lives in core, so the CLI names a moved secret exactly as the app does.
pub use apinata_core::{
    PROXY_PASSWORD_DOTENV as PROXY_PASSWORD, dotenv_reference_name as env_name,
    dotenv_tracked_by_git as git_tracks_dotenv, free_dotenv_name as dotenv_name, is_template,
    passphrase_dotenv_base as passphrase_base,
};
/// The refusal when git tracks `.env`.
pub const TRACKED: &str =
    ".env is tracked by git, so nothing was saved; untrack it with git rm --cached .env first";
/// The warning when `.env` was added to `.gitignore`.
pub const IGNORED: &str = "Added .env to .gitignore";

/// The notice when a collection opens with a `.env` no git rule ignored.
pub const IGNORED_OPEN: &str = "Added .env to .gitignore, since it holds secret values";

/// The notice when a collection opens with a `.env` git tracks.
pub const TRACKED_OPEN: &str = ".env is tracked by git, so its secret values are committed; \
     untrack it with git rm --cached .env and commit";

/// The refusal when a secret cannot be quoted for `.env`; it names no value.
pub const UNQUOTABLE: &str =
    "the secret cannot be stored in .env: it has a line break or all three quote kinds";

/// Applies a network edit to the collection draft; Ok holds the moved secrets as (name,
/// value) for `.env`, which the caller writes when the collection is saved. `held` names are
/// already promised to other unsaved secrets. On Err the draft is unchanged and nothing is
/// written. Other edits are a bug here.
pub fn apply(
    c: &mut Collection,
    edit: Edit,
    held: &BTreeSet<String>,
) -> Result<Vec<(String, String)>, String> {
    if let Edit::HostOverrides(rows) = &edit {
        c.file_mut().set_host_overrides(rows);
        // A bad row is shown on the row itself, so the edit carries no warning.
        return Ok(Vec::new());
    }
    let current = c.file().network();
    let mut taken = c
        .dotenv_keys()
        .map_err(|e| format!("Could not read .env: {e}"))?;
    taken.extend(held.iter().cloned());
    // A move plans only its own field, and moves it even though the file already holds it.
    let only = match &edit {
        Edit::MoveNetworkSecret(slot) => Some(*slot),
        _ => None,
    };
    let all = only.is_some();
    let planned = |slot: NetworkSlot| only.is_none_or(|only| only == slot);

    // Plan every move against the edited values first, so a refusal writes nothing.
    let (mut proxy, mut certificates) = match edit {
        Edit::Proxy(proxy) => (Some(proxy), None),
        Edit::ClientCertificates(certificates) => (None, Some(certificates)),
        Edit::MoveNetworkSecret(_) => (
            Some(current.proxy.clone()),
            Some(current.certificates.clone()),
        ),
        _ => unreachable!("only network edits reach network_secrets::apply"),
    };
    // The values the file will hold after the edit: the edited part, the rest unchanged.
    let kept_proxy = proxy.as_ref().unwrap_or(&current.proxy);
    let kept_certs = certificates.as_deref().unwrap_or(&current.certificates);
    let referenced: BTreeSet<String> = std::iter::once(proxy_password(kept_proxy))
        .chain(kept_certs.iter().map(|c| c.passphrase.as_str()))
        .flat_map(dotenv_references)
        .map(str::to_owned)
        .collect();
    taken.extend(referenced.iter().cloned());
    let mut moves = Moves::new(literals(&current), all, taken, referenced);
    if planned(NetworkSlot::ProxyPassword)
        && let Some(CollectionProxy::Custom(p)) = &mut proxy
        && let Some(auth) = &mut p.auth
    {
        moves.plan(
            &mut auth.password,
            proxy_password(&current.proxy),
            PROXY_PASSWORD,
        );
    }
    for (row, cert) in certificates.iter_mut().flatten().enumerate() {
        if !planned(NetworkSlot::Passphrase(row)) {
            continue;
        }
        let previous = current
            .certificates
            .get(row)
            .map_or("", |c| c.passphrase.as_str());
        moves.plan(&mut cert.passphrase, previous, &passphrase_base(row));
    }

    // Only a move touches `.env`; a move with nothing to move leaves the draft alone.
    if moves.planned().is_empty() && all {
        return Ok(Vec::new());
    }
    check(c, moves.planned())?;
    if let Some(proxy) = &proxy {
        c.file_mut().set_proxy(proxy);
    }
    if let Some(certificates) = &certificates {
        c.file_mut().set_client_certificates(certificates);
    }
    Ok(moves.into_planned())
}

/// Refuses `planned` moves that `.env` could not take: a value that cannot be quoted, or a
/// `.env` that git tracks. Nothing planned passes.
pub(crate) fn check(c: &Collection, planned: &[(String, String)]) -> Result<(), String> {
    if planned.is_empty() {
        return Ok(());
    }
    if !planned.iter().all(|(_, v)| dotenv_quotable(v)) {
        return Err(UNQUOTABLE.to_owned());
    }
    if git_tracks_dotenv(c.root()) {
        return Err(TRACKED.to_owned());
    }
    Ok(())
}

/// Writes `planned` to `.env` after `check`, all or none, keeping `.env` out of git; Ok holds
/// warnings. Nothing planned writes nothing. `backup` and `written` start as the files before
/// the write and, on Ok and on Err, end as what `undo_dotenv` needs to undo just this write.
pub(crate) fn write(
    c: &mut Collection,
    planned: &[(String, String)],
    backup: &mut DotenvBackup,
    written: &mut DotenvBackup,
) -> Result<Vec<String>, String> {
    let mut warnings = Vec::new();
    if planned.is_empty() {
        return Ok(warnings);
    }
    check(c, planned)?;
    let ignored = c
        .ensure_dotenv_ignored()
        .map_err(|e| format!("Could not update .gitignore: {e}"))?;
    if ignored {
        warnings.push(IGNORED.to_owned());
        *written = c
            .backup_dotenv()
            .map_err(|e| format!("Could not read .env: {e}"))?;
    }
    c.set_dotenv_all(planned, backup, written).map_err(|e| {
        let names: Vec<&str> = planned.iter().map(|(name, _)| name.as_str()).collect();
        format!("Could not write {} to .env: {e}", names.join(", "))
    })?;
    Ok(warnings)
}

/// The literal passwords and passphrases in `network`.
fn literals(network: &CollectionNetwork) -> BTreeSet<String> {
    let proxy = std::iter::once(proxy_password(&network.proxy));
    let passphrases = network.certificates.iter().map(|c| c.passphrase.as_str());
    proxy
        .chain(passphrases)
        .filter(|s| !s.is_empty() && !is_template(s))
        .map(str::to_owned)
        .collect()
}

/// The proxy password, empty when there is none.
fn proxy_password(proxy: &CollectionProxy) -> &str {
    match proxy {
        CollectionProxy::Custom(p) => p.auth.as_ref().map_or("", |a| a.password.as_str()),
        _ => "",
    }
}

/// The `.env` names `target`'s draft refers to, anywhere in the text a save would write. A
/// target with no file of its own answers from its secret fields alone.
pub(crate) fn referenced_names(
    c: &Collection,
    target: &crate::command::Target,
) -> BTreeSet<String> {
    if let Some(texts) = draft_path(c, target).and_then(|path| c.file_texts(&path)) {
        // Line by line, so a stray `{{` in one value cannot hide the references in the next.
        return names_in(texts.draft.lines());
    }
    let mut values = Vec::new();
    if let Some(auth) = crate::auth_secrets::current(c, target) {
        let fields = apinata_core::import::auth_secret_fields(&auth);
        values.extend(fields.into_iter().map(|(_, text)| text));
    }
    if matches!(target, crate::command::Target::Collection) {
        let network = c.file().network();
        values.push(proxy_password(&network.proxy).to_owned());
        values.extend(network.certificates.into_iter().map(|c| c.passphrase));
    }
    names_in(values.iter().map(String::as_str))
}

fn names_in<'a>(texts: impl Iterator<Item = &'a str>) -> BTreeSet<String> {
    texts
        .flat_map(dotenv_references)
        .map(str::to_owned)
        .collect()
}

// The file a save of `target` writes; none for environments, which hold no `.env` secrets.
fn draft_path(c: &Collection, target: &crate::command::Target) -> Option<std::path::PathBuf> {
    use crate::command::Target;
    match target {
        Target::Request(path) => c.request(path).map(|r| r.path().to_path_buf()),
        Target::Folder(path) => c.folder(path).map(|f| f.path().join("folder.yml")),
        Target::Collection => Some(c.file().path().to_path_buf()),
        Target::Environment(_) => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    // The edit lands between the backup and a write that fails, which the undo must not lose.
    #[test]
    fn undoing_a_failed_write_keeps_an_outside_edit() {
        let dir = tempfile::tempdir().unwrap();
        let root = "opencollection: \"1.0.0\"\ninfo:\n  name: t\n";
        fs::write(dir.path().join("opencollection.yml"), root).unwrap();
        let env = dir.path().join(".env");
        fs::write(&env, "A=1\n").unwrap();
        // A folder at the temporary file's name makes every write of `.env` fail.
        fs::create_dir(dir.path().join("..env.apinata-tmp")).unwrap();
        let mut c = Collection::open(dir.path()).unwrap();
        let mut backup = c.backup_dotenv().unwrap();
        let mut written = backup.clone();
        fs::write(&env, "A=1\nB=elsewhere\n").unwrap();

        let planned = [
            ("K".to_owned(), "v".to_owned()),
            ("L".to_owned(), "w".to_owned()),
        ];
        let error = write(&mut c, &planned, &mut backup, &mut written).unwrap_err();
        assert!(
            error.starts_with("Could not write K, L to .env: "),
            "{error}"
        );
        assert!(dir.path().join(".gitignore").exists());
        assert!(c.undo_dotenv(&backup, &written).unwrap());
        assert_eq!(fs::read_to_string(&env).unwrap(), "A=1\nB=elsewhere\n");
        assert!(!dir.path().join(".gitignore").exists());
    }
}
