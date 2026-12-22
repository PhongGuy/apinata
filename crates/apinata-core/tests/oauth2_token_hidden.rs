//! A token fetched on its own reports the hidden characters of its token request as a send
//! does, whether or not the provider answered with a token, and never names a secret.

use crate::common::{ROOT, bounded};
use crate::oauth2_support::{CLIENT_SECRET, Fixture, executor, token_response};

use apinata_core::{
    AuthorizeOptions, CancelHandle, ContextOptions, OAuth2Error, OAuth2Target, TokenCache,
    TokenStatus, Warning, oauth2_token_warnings,
};
use wiremock::matchers::{method, path};
use wiremock::{Mock, MockServer, ResponseTemplate};

const PIN: &str = "PIN-77c2-SECRET";

const IN_CLIENT_ID: &str =
    "hidden character U+200B in the client id of OAuth 2, from variable \"cid\"";

/// A provider whose token endpoint answers 200 with a token, or 401.
async fn provider(ok: bool) -> MockServer {
    let s = MockServer::start().await;
    let answer = match ok {
        true => token_response(serde_json::json!({})),
        false => ResponseTemplate::new(401).set_body_string("{\"error\":\"invalid_client\"}"),
    };
    Mock::given(method("POST"))
        .and(path("/token"))
        .respond_with(answer)
        .mount(&s)
        .await;
    s
}

/// A request with client-credentials auth whose client id and secret are as given.
fn request(server: &str, client_id: &str, secret: &str) -> String {
    format!(
        "info:\n  name: r\n  type: http\n  seq: 1\nhttp:\n  method: GET\n  url: \"{server}/r\"\n  auth:\n    type: oauth2\n    flow: client_credentials\n    accessTokenUrl: \"{server}/token\"\n    credentials:\n      clientId: \"{client_id}\"\n      clientSecret: \"{secret}\"\n      placement: body\n    tokenConfig:\n      id: main\n"
    )
}

fn fixture(request: &str, options: ContextOptions) -> Fixture {
    Fixture::with(
        &[("opencollection.yml", ROOT), ("r.yml", request)],
        options,
        TokenCache::in_memory(),
    )
}

/// Get token for the request's auth, then the warnings of its token request.
async fn get(fx: &Fixture) -> (Result<TokenStatus, OAuth2Error>, Vec<String>) {
    let target = OAuth2Target::Request(fx.request("r.yml"));
    let how = AuthorizeOptions::new();
    let fetched =
        bounded(executor().fetch_token(target, &fx.ctx, &how, &CancelHandle::new())).await;
    let warnings = oauth2_token_warnings(target, &fx.ctx);
    (fetched, warnings.iter().map(Warning::to_string).collect())
}

#[tokio::test]
async fn a_fetched_token_lists_a_hidden_character_in_the_client_id() {
    let s = provider(true).await;
    let options = ContextOptions::new().env_var("cid", "app\u{200b}");
    let fx = fixture(&request(&s.uri(), "{{cid}}", CLIENT_SECRET), options);
    let (fetched, warnings) = get(&fx).await;
    assert!(fetched.is_ok(), "{fetched:?}");
    assert_eq!(warnings, [IN_CLIENT_ID]);
}

#[tokio::test]
async fn a_refused_fetch_still_lists_the_hidden_character() {
    let s = provider(false).await;
    let options = ContextOptions::new().env_var("cid", "app\u{200b}");
    let fx = fixture(&request(&s.uri(), "{{cid}}", CLIENT_SECRET), options);
    let (fetched, warnings) = get(&fx).await;
    assert!(fetched.is_err());
    assert_eq!(warnings, [IN_CLIENT_ID]);
}

#[tokio::test]
async fn a_client_secret_is_named_by_its_field_only() {
    let s = provider(false).await;
    let options = ContextOptions::new().sensitive_env_var("cs", format!("{PIN}\u{200b}"));
    let fx = fixture(&request(&s.uri(), "app", "{{cs}}"), options);
    let (_, warnings) = get(&fx).await;
    assert_eq!(
        warnings,
        ["hidden character U+200B in the client secret of OAuth 2, from variable \"cs\""]
    );
    assert!(warnings.iter().all(|w| !w.contains(PIN)));
}

#[tokio::test]
async fn a_clean_token_request_lists_nothing() {
    let s = provider(true).await;
    let fx = fixture(
        &request(&s.uri(), "app", CLIENT_SECRET),
        ContextOptions::new(),
    );
    let (fetched, warnings) = get(&fx).await;
    assert!(fetched.is_ok(), "{fetched:?}");
    assert!(warnings.is_empty(), "{warnings:?}");
}

#[tokio::test]
async fn places_past_the_cap_are_counted_in_one_line() {
    let s = provider(false).await;
    let names: Vec<String> = (0..10).map(|n| format!("p{n}")).collect();
    let rows: Vec<(&str, &str)> = names.iter().map(|n| (n.as_str(), "v\u{200b}")).collect();
    let text = request(&s.uri(), "app", CLIENT_SECRET) + &params(&rows);
    let fx = fixture(&text, ContextOptions::new());
    let (_, warnings) = get(&fx).await;
    assert_eq!(warnings.len(), 9, "{warnings:?}");
    assert_eq!(
        warnings[8],
        "hidden characters in 2 more places are not listed"
    );
}

/// Additional token-request parameters, each (name, value) as written.
fn params(rows: &[(&str, &str)]) -> String {
    let mut text = String::from("    additionalParameters:\n      accessTokenRequest:\n");
    for (name, value) in rows {
        text.push_str(&format!(
            "        - name: \"{name}\"\n          placement: body\n          value: \"{value}\"\n"
        ));
    }
    text
}

#[tokio::test]
async fn a_parameter_whose_name_holds_a_secret_is_not_named() {
    let s = provider(false).await;
    let options = ContextOptions::new().sensitive_env_var("pin", format!("{PIN}\u{200b}"));
    let text = request(&s.uri(), "app", CLIENT_SECRET) + &params(&[("{{pin}}", "x")]);
    let fx = fixture(&text, options);
    let (_, warnings) = get(&fx).await;
    assert_eq!(
        warnings,
        [
            "hidden character U+200B in the name of an OAuth 2 parameter whose name holds a secret, from variable \"pin\""
        ]
    );
    assert!(warnings.iter().all(|w| !w.contains(PIN)));
}
