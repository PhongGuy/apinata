//! Auth objects to `AuthSpec`. Thunder Client keeps each kind's members under a key named
//! after the kind, except the bearer token, which sits on the auth itself.

use super::model::is_empty;
use super::tree::Scope;
use crate::edit::{
    ApiKeyPlacement, AuthSpec, ClientAuth, KeyValue, OAuth2Flow, OAuth2Spec, TokenPlacement,
};
use crate::import::{DocumentError, NoteKind};
use crate::js;
use serde_json::{Map, Value};

/// `auth` as Apinata models it, with an `Authorization` header when a bearer token has a
/// custom prefix. Missing auth inherits, which the caller adjusts for the collection root.
pub(super) fn auth(
    member: Option<Value>,
    at: &str,
    scope: &mut Scope,
) -> Result<(AuthSpec, Option<KeyValue>), DocumentError> {
    let Some(value) = member else {
        return Ok((AuthSpec::Inherit, None));
    };
    let Value::Object(mut auth) = value else {
        let detail = "not an auth object; the auth is inherited";
        scope.note(at, NoteKind::Converted, detail)?;
        return Ok((AuthSpec::Inherit, None));
    };
    let kind = auth
        .remove("type")
        .map(|t| js::to_text(&t))
        .unwrap_or_default();
    // The bearer token is the kind's member itself; every other kind keeps an object there.
    let (members, token) = match auth.remove(&kind) {
        Some(Value::Object(m)) => (m, None),
        other => (Map::new(), other),
    };
    let mut fields = Fields {
        members,
        at: format!("{at}.{kind}"),
    };
    let mut header = None;
    let spec = match kind.as_str() {
        "none" => AuthSpec::None,
        "inherit" => AuthSpec::Inherit,
        "basic" => AuthSpec::Basic {
            username: fields.take("username", scope)?,
            password: fields.take("password", scope)?,
        },
        "digest" => AuthSpec::Digest {
            username: fields.take("username", scope)?,
            password: fields.take("password", scope)?,
        },
        "bearer" => {
            let token = match token {
                Some(t @ (Value::String(_) | Value::Number(_))) => js::to_text(&t),
                _ => String::new(),
            };
            let token = scope.value(token, || format!("{at}.bearer"))?;
            let prefix = auth
                .remove("bearerPrefix")
                .map(|p| js::to_text(&p))
                .unwrap_or_default();
            if prefix.trim().is_empty() || prefix.trim().eq_ignore_ascii_case("bearer") {
                AuthSpec::Bearer { token }
            } else {
                let detail = format!(
                    "the token prefix `{}` is sent as an Authorization header instead",
                    prefix.trim()
                );
                scope.note(&format!("{at}.bearerPrefix"), NoteKind::Converted, detail)?;
                let value = format!("{} {token}", prefix.trim());
                header = Some(KeyValue::new("Authorization", value));
                AuthSpec::None
            }
        }
        "ntlm" => {
            let spec = AuthSpec::Ntlm {
                username: fields.take("username", scope)?,
                password: fields.take("password", scope)?,
                domain: fields.take("domain", scope)?,
            };
            fields.drop("workstation", "NTLM here sends no workstation name", scope)?;
            spec
        }
        "aws" => AuthSpec::AwsV4 {
            access_key_id: fields.take("accessKeyId", scope)?,
            secret_access_key: fields.take("secretKey", scope)?,
            session_token: fields.take("sessionToken", scope)?,
            service: fields.take("service", scope)?,
            region: fields.take("region", scope)?,
            profile_name: String::new(),
        },
        "apikey" => {
            let placement = match fields.take("addTo", scope)?.as_str() {
                "query" | "queryParams" => ApiKeyPlacement::Query,
                _ => ApiKeyPlacement::Header,
            };
            AuthSpec::ApiKey {
                key: fields.take("key", scope)?,
                value: fields.take("value", scope)?,
                placement,
            }
        }
        "oauth2" => AuthSpec::OAuth2(oauth2(&mut fields, scope)?),
        other => {
            let detail = format!("`{other}` auth is not supported; imported as no auth");
            scope.note(at, NoteKind::Converted, detail)?;
            return Ok((AuthSpec::None, None));
        }
    };
    for (key, value) in fields.members {
        if !is_empty(&value) {
            let path = format!("{}.{key}", fields.at);
            scope.note(&path, NoteKind::Dropped, "not imported")?;
        }
    }
    // Other kinds' members linger after a switch in the editor; only those holding a value
    // are worth a note.
    for (key, value) in auth {
        if !is_empty(&value) {
            scope.note(&format!("{at}.{key}"), NoteKind::Dropped, "not imported")?;
        }
    }
    Ok((spec, header))
}

/// An OAuth 2.0 auth; a cached token is never copied, and an unknown grant reads as client
/// credentials.
fn oauth2(fields: &mut Fields, scope: &mut Scope) -> Result<OAuth2Spec, DocumentError> {
    let grant = fields.take("grantType", scope)?;
    let flow = match grant.as_str() {
        "authorization_code" => OAuth2Flow::AuthorizationCode,
        "password" => OAuth2Flow::Password,
        "implicit" => OAuth2Flow::Implicit,
        "client_credentials" | "" => OAuth2Flow::ClientCredentials,
        other => {
            let detail =
                format!("the grant type `{other}` is not supported; set to client_credentials");
            scope.note(
                &format!("{}.grantType", fields.at),
                NoteKind::Converted,
                detail,
            )?;
            OAuth2Flow::ClientCredentials
        }
    };
    let mut o = OAuth2Spec::new(flow);
    o.authorization_url = fields.take("authUrl", scope)?;
    o.access_token_url = fields.take("tokenUrl", scope)?;
    o.client_id = fields.take("clientId", scope)?;
    o.client_secret = fields.take("clientSecret", scope)?;
    o.client_auth = Some(match fields.take("clientAuth", scope)?.as_str() {
        "in-body" => ClientAuth::Body,
        _ => ClientAuth::BasicHeader,
    });
    o.scope = fields.take("scope", scope)?;
    o.state = fields.take("state", scope)?;
    o.username = fields.take("username", scope)?;
    o.password = fields.take("password", scope)?;
    o.callback_url = fields.take("callbackUrl", scope)?;
    let token_name = fields.take("tokenName", scope)?;
    if !token_name.trim().is_empty() {
        o.token_id = token_name;
    }
    let prefix = fields.take("tokenPrefix", scope)?;
    o.token_placement = TokenPlacement::Header {
        prefix: if prefix.trim().is_empty() {
            "Bearer".to_owned()
        } else {
            prefix
        },
    };
    for key in ["accessToken", "refreshToken"] {
        fields.drop(
            key,
            "a cached token is not imported; fetch a new one",
            scope,
        )?;
    }
    Ok(o)
}

/// The members of one auth kind, taken one by one so the rest can be reported.
struct Fields {
    members: Map<String, Value>,
    at: String,
}

impl Fields {
    /// The member's text with its templates rewritten; missing is empty.
    fn take(&mut self, key: &str, scope: &mut Scope) -> Result<String, DocumentError> {
        let text = match self.members.remove(key) {
            None | Some(Value::Null) => String::new(),
            Some(v @ (Value::Object(_) | Value::Array(_))) => {
                let path = format!("{}.{key}", self.at);
                scope.note(&path, NoteKind::Dropped, "not text; not imported")?;
                drop(v);
                String::new()
            }
            Some(v) => js::to_text(&v),
        };
        scope.value(text, || format!("{}.{key}", self.at))
    }

    /// Remove the member, noting it as dropped for `why` when it holds a value.
    fn drop(&mut self, key: &str, why: &str, scope: &mut Scope) -> Result<(), DocumentError> {
        if self.members.remove(key).is_some_and(|v| !is_empty(&v)) {
            scope.note(&format!("{}.{key}", self.at), NoteKind::Dropped, why)?;
        }
        Ok(())
    }
}
