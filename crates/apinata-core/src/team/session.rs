//! Signing in to a team server, reading the current session and signing out. The token goes to
//! the keychain and the account to the team file; no flow holds the file across an `.await`.

use std::path::Path;

use super::{Account, Me, ServerUrl, SignIn, TeamApi, TeamError, TeamStore, TeamToken, token_key};
use crate::{CancelFlag, SecretError, SecretKey, SecretStore};

pub(super) fn secrets_error(e: SecretError) -> TeamError {
    TeamError::Secrets(e.to_string())
}

/// The token kept for `username` on `server`. A value that is not a token reads as none; a
/// keychain failure is `Secrets`.
pub fn kept_token(
    server: &ServerUrl,
    secrets: &dyn SecretStore,
    username: &str,
) -> Result<Option<TeamToken>, TeamError> {
    let text = secrets
        .get(&token_key(server, username))
        .map_err(secrets_error)?;
    Ok(text.and_then(|t| TeamToken::parse(&t).ok()))
}

/// The token kept for `account` on the server `api` talks to.
pub(super) fn account_token(
    api: &dyn TeamApi,
    secrets: &dyn SecretStore,
    account: &Account,
) -> Result<Option<TeamToken>, TeamError> {
    kept_token(api.server(), secrets, &account.username)
}

/// Signs `username` in with a password and keeps the session through `keep_session`. A `cancel` set before the session is
/// kept ends it with `Cancelled`, revoking a token the server already issued; once kept, the
/// sign-in completes.
pub async fn sign_in(
    api: &dyn TeamApi,
    secrets: &dyn SecretStore,
    team_file: &Path,
    username: &str,
    password: &str,
    cancel: &CancelFlag,
) -> Result<Account, TeamError> {
    if !api.server_info().await?.password_sign_in {
        return Err(TeamError::PasswordSignInOff);
    }
    if cancel.is_cancelled() {
        return Err(TeamError::Cancelled);
    }
    let signed = api.sign_in(username, password).await?;
    // Nothing is kept yet, so a cancel during the answer only has to give the new token back.
    if cancel.is_cancelled() {
        let _ = api.revoke(&signed.token, &signed.token_id).await;
        return Err(TeamError::Cancelled);
    }
    keep_session(api, secrets, team_file, signed).await
}

/// Keeps a fresh session: the token in the keychain under `token_key`, the account in the team
/// file, replacing any earlier account on this server. The earlier token is revoked only once
/// the new one is kept, so a failure at any step leaves the working session as it was and gives
/// the new token back. The keychain may take the old and the new username for one entry; when it
/// does not say, neither key is deleted.
pub(super) async fn keep_session(
    api: &dyn TeamApi,
    secrets: &dyn SecretStore,
    team_file: &Path,
    signed: SignIn,
) -> Result<Account, TeamError> {
    let server = api.server();
    let previous = TeamStore::load(team_file)?.account(server).cloned();
    // A keychain error here only means the old token cannot be revoked; sign-in goes on.
    let previous_token = previous
        .as_ref()
        .and_then(|a| account_token(api, secrets, a).ok().flatten());

    let mut account = Account::new(
        server,
        &signed.user.username,
        &signed.user.display_name,
        &signed.token_id,
        signed.user.server_admin,
    );
    account.expires_at = signed.expires_at.clone();
    let key = token_key(server, &account.username);
    if let Err(e) = secrets.set(&key, signed.token.expose()) {
        let _ = api.revoke(&signed.token, &signed.token_id).await;
        return Err(secrets_error(e));
    }
    // Asked only now: before the write a lost old token would make one entry look like two.
    let old_key = (previous.as_ref()).map(|a| token_key(server, &a.username));
    let one_entry = match &old_key {
        Some(old) => is_one_entry(secrets, old, &key),
        None => Ok(false),
    };
    if let Err(e) = TeamStore::update(team_file, |t| t.put_account(account.clone())) {
        // The file still names the old session, so its key must read its token again. The token
        // about to be revoked goes, unless that could take the old one with it.
        let old = old_key.as_ref().zip(previous_token.as_ref());
        let _ = match (one_entry, old) {
            (Ok(true) | Err(_), Some((old_key, token))) => secrets.set(old_key, token.expose()),
            (Err(_), None) => Ok(()),
            (Ok(_), _) => secrets.delete(&key),
        };
        let _ = api.revoke(&signed.token, &signed.token_id).await;
        return Err(e);
    }

    // The new session is kept; retire the old one as far as the server and keychain allow.
    // The same user revokes with the new token, which works even when the old one was refused
    // or lost from the keychain; another user's token can only revoke itself.
    if let Some(old) = previous {
        if old.username == account.username {
            let _ = api.revoke(&signed.token, &old.token_id).await;
        } else if let Some(token) = previous_token {
            let _ = api.revoke(&token, &old.token_id).await;
        }
    }
    if let (Some(old_key), Ok(false)) = (old_key, one_entry) {
        let _ = secrets.delete(&old_key);
    }
    Ok(account)
}

/// Whether `a` and `b` are one entry in the keychain, once a value is stored under either. Equal
/// keys always are, without asking.
fn is_one_entry(
    secrets: &dyn SecretStore,
    a: &SecretKey,
    b: &SecretKey,
) -> Result<bool, SecretError> {
    Ok(a == b || secrets.entry_of(a)? == secrets.entry_of(b)?)
}

/// Revokes this server's token and forgets it and the account; bindings are kept. A revoke
/// the server already did (`Unauthenticated`, `NotFound`) still cleans up; any other failure
/// changes nothing, so sign-out can be retried.
pub async fn sign_out(
    api: &dyn TeamApi,
    secrets: &dyn SecretStore,
    team_file: &Path,
) -> Result<(), TeamError> {
    let Some(account) = TeamStore::load(team_file)?.account(api.server()).cloned() else {
        return Ok(());
    };
    if let Some(token) = account_token(api, secrets, &account)? {
        match api.revoke(&token, &account.token_id).await {
            Ok(()) | Err(TeamError::Unauthenticated | TeamError::NotFound(_)) => {}
            Err(e) => return Err(e),
        }
    }
    secrets
        .delete(&token_key(api.server(), &account.username))
        .map_err(secrets_error)?;
    TeamStore::update(team_file, |t| t.remove_account(api.server()))
}

/// The user `token` belongs to on the server `api` talks to, with no keychain or team file;
/// a refused token is `Unauthenticated`.
pub async fn whoami(api: &dyn TeamApi, token: &TeamToken) -> Result<Me, TeamError> {
    api.me(token).await
}

/// The signed-in user on this server, refreshing the account's name, admin flag and identity.
/// Without an account or token it is `Unauthenticated` with no request; a refused token is
/// deleted while the account stays, so the list can show the server as signed out.
pub async fn current(
    api: &dyn TeamApi,
    secrets: &dyn SecretStore,
    team_file: &Path,
) -> Result<Me, TeamError> {
    let Some(account) = TeamStore::load(team_file)?.account(api.server()).cloned() else {
        return Err(TeamError::Unauthenticated);
    };
    let Some(token) = account_token(api, secrets, &account)? else {
        return Err(TeamError::Unauthenticated);
    };
    let me = match api.me(&token).await {
        Err(TeamError::Unauthenticated) => {
            // A sign-in meanwhile kept a new session under the same key; only the refused one goes.
            let same_session = (TeamStore::load(team_file).ok())
                .and_then(|t| t.account(api.server()).cloned())
                .is_some_and(|a| a.username == account.username && a.token_id == account.token_id);
            let same_token = (account_token(api, secrets, &account).ok().flatten())
                .is_some_and(|kept| kept.expose() == token.expose());
            if same_session && same_token {
                let _ = secrets.delete(&token_key(api.server(), &account.username));
            }
            return Err(TeamError::Unauthenticated);
        }
        other => other?,
    };
    TeamStore::update(team_file, |t| {
        // Only the account this call read; a sign-in meanwhile may have replaced it.
        if let Some(found) = t
            .account(api.server())
            .filter(|a| a.username == account.username)
            .cloned()
        {
            t.put_account(Account {
                display_name: me.user.display_name.clone(),
                server_admin: me.user.server_admin,
                identity: Some(me.identity.clone()),
                ..found
            });
        }
    })?;
    Ok(me)
}
