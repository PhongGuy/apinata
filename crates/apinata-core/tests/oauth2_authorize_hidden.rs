//! A browser sign-in reports the hidden characters of its authorize URL, callback URL, state
//! and authorization-request parameters before the browser opens, and never names a secret.

use crate::common::bounded;
use crate::oauth2_support::{
    FakeBrowser, Fixture, Play, ROOT, authorization_code, client_credentials, executor, request,
};

use apinata_core::{
    AuthorizeOptions, CancelHandle, ContextOptions, OAuth2Error, OAuth2Target, TokenCache, Warning,
    oauth2_authorize_warnings, oauth2_token_warnings, unsent_hidden_warnings,
};

const PIN: &str = "PIN-77c2-SECRET";
const PROVIDER: &str = "http://127.0.0.1:9";

const IN_AUTHORIZE_URL: &str =
    "hidden character U+200B in the authorize URL of OAuth 2, from variable \"auth\"";

/// One request `a.yml` whose auth is `auth`, under `options`.
fn fixture(auth: &str, options: ContextOptions) -> Fixture {
    let text = request("a", 1, &format!("{PROVIDER}/r"), auth);
    Fixture::with(
        &[("opencollection.yml", ROOT), ("a.yml", &text)],
        options,
        TokenCache::in_memory(),
    )
}

/// An authorization-code auth whose authorize URL is `{{auth}}`.
fn from_variable() -> String {
    authorization_code(PROVIDER, "").replace(&format!("{PROVIDER}/authorize"), "{{auth}}")
}

fn look_alike() -> ContextOptions {
    ContextOptions::new().env_var("auth", format!("{PROVIDER}/authorize\u{200b}"))
}

fn shown(warnings: &[Warning]) -> Vec<String> {
    warnings.iter().map(Warning::to_string).collect()
}

/// What a sign-in of `a.yml` would warn of before the browser opens.
fn before_sign_in(fx: &Fixture) -> Vec<String> {
    let target = OAuth2Target::Request(fx.request("a.yml"));
    shown(&oauth2_authorize_warnings(target, &fx.ctx))
}

/// Authorization-request parameters, each (name, value) as written.
fn params(rows: &[(&str, &str)]) -> String {
    let mut text = String::from("    additionalParameters:\n      authorizationRequest:\n");
    for (name, value) in rows {
        text.push_str(&format!(
            "        - name: \"{name}\"\n          placement: query\n          value: \"{value}\"\n"
        ));
    }
    text
}

#[test]
fn an_authorize_url_lists_its_hidden_character_and_variable() {
    let fx = fixture(&from_variable(), look_alike());
    assert_eq!(before_sign_in(&fx), [IN_AUTHORIZE_URL]);
}

#[test]
fn a_callback_url_lists_its_hidden_character_and_variable() {
    let auth = authorization_code(PROVIDER, "    callbackUrl: \"{{cb}}\"\n");
    let options = ContextOptions::new().env_var("cb", "http://127.0.0.1:9001/cb\u{200b}");
    let fx = fixture(&auth, options);
    assert_eq!(
        before_sign_in(&fx),
        ["hidden character U+200B in the callback URL of OAuth 2, from variable \"cb\""]
    );
}

#[test]
fn an_authorization_parameter_value_lists_its_hidden_character() {
    let auth = authorization_code(PROVIDER, &params(&[("audience", "{{aud}}")]));
    let fx = fixture(&auth, ContextOptions::new().env_var("aud", "api\u{200b}"));
    assert_eq!(
        before_sign_in(&fx),
        [
            "hidden character U+200B in the value of OAuth 2 authorization parameter \"audience\", from variable \"aud\""
        ]
    );
}

#[test]
fn an_authorization_parameter_whose_name_holds_a_secret_is_not_named() {
    let auth = authorization_code(PROVIDER, &params(&[("{{pin}}", "x")]));
    let options = ContextOptions::new().sensitive_env_var("pin", format!("{PIN}\u{200b}"));
    let fx = fixture(&auth, options);
    let warnings = before_sign_in(&fx);
    assert_eq!(
        warnings,
        [
            "hidden character U+200B in the name of an OAuth 2 authorization parameter whose name holds a secret, from variable \"pin\""
        ]
    );
    assert!(warnings.iter().all(|w| !w.contains(PIN)));
}

#[test]
fn a_clean_sign_in_lists_nothing() {
    let auth = authorization_code(PROVIDER, &params(&[("audience", "api")]));
    let fx = fixture(&auth, ContextOptions::new());
    assert!(before_sign_in(&fx).is_empty());
    let target = OAuth2Target::Request(fx.request("a.yml"));
    assert!(oauth2_token_warnings(target, &fx.ctx).is_empty());
}

// A grant with no browser sign-in never uses the authorize URL its file may still hold.
#[test]
fn a_grant_without_a_sign_in_lists_nothing() {
    let auth = client_credentials(PROVIDER, "    authorizationUrl: \"{{auth}}\"\n");
    let fx = fixture(&auth, look_alike());
    assert!(before_sign_in(&fx).is_empty());
    let target = OAuth2Target::Request(fx.request("a.yml"));
    assert!(oauth2_token_warnings(target, &fx.ctx).is_empty());
}

#[test]
fn places_past_the_cap_are_counted_in_one_line() {
    let names: Vec<String> = (0..10).map(|n| format!("p{n}")).collect();
    let rows: Vec<(&str, &str)> = names.iter().map(|n| (n.as_str(), "v\u{200b}")).collect();
    let fx = fixture(
        &authorization_code(PROVIDER, &params(&rows)),
        ContextOptions::new(),
    );
    let warnings = before_sign_in(&fx);
    assert_eq!(warnings.len(), 9, "{warnings:?}");
    assert_eq!(
        warnings[8],
        "hidden characters in 2 more places are not listed"
    );
}

#[test]
fn a_fetched_token_lists_the_authorize_url_with_the_token_request() {
    let auth = from_variable().replace("clientId: app", "clientId: \"app\u{200b}\"");
    let fx = fixture(&auth, look_alike());
    let target = OAuth2Target::Request(fx.request("a.yml"));
    assert_eq!(
        shown(&oauth2_token_warnings(target, &fx.ctx)),
        [
            IN_AUTHORIZE_URL,
            "hidden character U+200B in the client id of OAuth 2"
        ]
    );
}

#[test]
fn a_send_that_never_went_out_lists_the_authorize_url() {
    let fx = fixture(&from_variable(), look_alike());
    let warnings = unsent_hidden_warnings(fx.request("a.yml"), &fx.ctx);
    assert_eq!(shown(&warnings), [IN_AUTHORIZE_URL]);
}

#[tokio::test]
async fn the_prompt_carries_the_warnings_to_the_authorizer() {
    let fx = fixture(&from_variable(), look_alike());
    let browser = FakeBrowser::new(Play::Cancel);
    let how = AuthorizeOptions::new().authorizer(browser.clone());
    let target = OAuth2Target::Request(fx.request("a.yml"));
    let fetched =
        bounded(executor().fetch_token(target, &fx.ctx, &how, &CancelHandle::new())).await;
    assert!(
        matches!(fetched, Err(OAuth2Error::Cancelled)),
        "{fetched:?}"
    );
    let prompts = browser.prompts();
    assert_eq!(prompts.len(), 1);
    assert_eq!(shown(&prompts[0].warnings), [IN_AUTHORIZE_URL]);
}

#[tokio::test]
async fn a_clean_prompt_carries_no_warnings() {
    let fx = fixture(&authorization_code(PROVIDER, ""), ContextOptions::new());
    let browser = FakeBrowser::new(Play::Cancel);
    let how = AuthorizeOptions::new().authorizer(browser.clone());
    let target = OAuth2Target::Request(fx.request("a.yml"));
    let _ = bounded(executor().fetch_token(target, &fx.ctx, &how, &CancelHandle::new())).await;
    assert!(browser.prompts()[0].warnings.is_empty());
}

#[test]
fn a_state_lists_its_hidden_character_and_variable() {
    let auth = authorization_code(PROVIDER, "    state: \"{{st}}\"\n");
    let fx = fixture(&auth, ContextOptions::new().env_var("st", "abc\u{200b}"));
    assert_eq!(
        before_sign_in(&fx),
        ["hidden character U+200B in the state of OAuth 2, from variable \"st\""]
    );
}

// An empty state is replaced by a random one, which holds no hidden character.
#[test]
fn an_empty_state_lists_nothing() {
    let auth = authorization_code(PROVIDER, "    state: \"\"\n");
    let fx = fixture(&auth, ContextOptions::new());
    assert!(before_sign_in(&fx).is_empty());
}

// The state is sent trimmed, so a line break around it never reaches the browser.
#[test]
fn a_state_is_checked_as_it_is_sent() {
    let auth = authorization_code(PROVIDER, "    state: \"{{st}}\"\n");
    let fx = fixture(&auth, ContextOptions::new().env_var("st", "abc\n"));
    assert!(before_sign_in(&fx).is_empty(), "{:?}", before_sign_in(&fx));
    let fx = fixture(&auth, ContextOptions::new().env_var("st", "\u{2028}"));
    assert!(before_sign_in(&fx).is_empty(), "{:?}", before_sign_in(&fx));
}
