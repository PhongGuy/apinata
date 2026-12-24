//! The secrets a request's settings give at one moment, for hiding them in a kept copy of a send.

use std::cell::RefCell;
use std::collections::BTreeSet;

use serde_json::Value as Json;
use url::Url;
use yaml_serde::Mapping;

use super::{
    Scope, apply_auth, effective_auth, effective_oauth2, per_hop_auth, place_asap_token,
    place_jwt_token, text,
};
use crate::context::VarContext;
use crate::interpolate::Vars;
use crate::network::CollectionProxy;
use crate::oauth2::config::TokenConfig;
use crate::request::RequestFile;
use crate::secret_names::{auth_secrets, lists_credentials, named_values};

/// The secrets `req` has under `ctx` now: each named one, its effective auth's credentials, and
/// the passwords of the collection's proxy and enabled client certificates.
///
/// It sends, fetches and reports nothing, and leaves out what does not expand. The auth is
/// worked out as a send does, so the key file or AWS profile it names is read, and a JWT or ASAP
/// token is signed.
pub(crate) fn secrets_now(req: &RequestFile, ctx: &VarContext) -> Vec<String> {
    let mut found = named_values(req, ctx);
    let (vars, sensitive) = ctx.lookup_for(req);
    found.extend(parts_read(req, ctx, &vars, &sensitive));
    let scope = Scope {
        vars,
        tracker: ctx.tracker(sensitive),
        generator: RefCell::new(ctx.generator()),
    };
    let defaults = ctx.defaults_for(req);
    let own = req.document().get(&[req.root_key(), "auth"]);
    if let Ok(Some(auth)) = effective_auth(own, &defaults) {
        add_credentials(&mut found, auth, ctx, &scope);
    }
    // A cached token may have been issued for a client secret that has changed since.
    let oauth2 = effective_oauth2(req, ctx).and_then(|spec| TokenConfig::new(&spec, req, ctx).ok());
    found.extend(oauth2.into_iter().flat_map(|cfg| cfg.secrets));
    let network = ctx.network();
    let proxy = match &network.proxy {
        CollectionProxy::Custom(config) => config.auth.as_ref(),
        _ => None,
    };
    let passphrases = network.certificates.iter().filter(|c| c.enabled);
    let written = (proxy.into_iter())
        .flat_map(|auth| [&auth.username, &auth.password])
        .chain(passphrases.map(|c| &c.passphrase));
    found.extend(written.filter_map(|text| scope.expand(text).ok()));
    found
}

/// Adds the credentials `auth` holds. They are placed on a scratch request, since the real one
/// may not resolve, and its made-up host only affects what a signature covers.
fn add_credentials(found: &mut Vec<String>, auth: &Mapping, ctx: &VarContext, scope: &Scope) {
    let mode = text(auth.get("type"));
    let (mut headers, mut warnings) = (Vec::new(), Vec::new());
    let Ok(mut url) = Url::parse("https://request.invalid/") else {
        return;
    };
    if lists_credentials(&mode) {
        let _ = apply_auth(auth, scope, &mut headers, &mut url, true);
        let placed = (headers.as_slice(), url.as_str(), None);
        found.extend(auth_secrets(Some(auth), placed, &scope.vars));
        // Each secret field again by itself, for when another field kept it from being placed.
        let fields: &[&str] = match mode.as_str() {
            "basic" => &["password"],
            "bearer" => &["token"],
            "apikey" => &["value"],
            _ => &["secretAccessKey", "sessionToken"],
        };
        let written = fields.iter().map(|key| text(auth.get(*key)));
        found.extend(written.filter_map(|text| scope.expand(&text).ok()));
    }
    let _ = per_hop_auth(auth, scope, &url, ctx, &mut warnings, found);
    let signed = match place_jwt_token(auth, scope, &ctx.file_scope(), &mut headers, &mut url) {
        Ok(None) => place_asap_token(auth, scope, &mut headers),
        signed => signed,
    };
    if let Ok(Some((secrets, _))) = signed {
        found.extend(secrets);
    }
}

/// The parts of secret objects and arrays that a `{{name.path}}` in the request, its defaults or
/// the network settings reads. The parts nothing reads may be as ordinary as `true`.
fn parts_read(
    req: &RequestFile,
    ctx: &VarContext,
    vars: &Vars,
    sensitive: &BTreeSet<String>,
) -> Vec<String> {
    let holds_parts = |name: &&String| {
        *name != "process" && matches!(vars.get(*name), Some(Json::Object(_) | Json::Array(_)))
    };
    let whole: BTreeSet<String> = sensitive.iter().filter(holds_parts).cloned().collect();
    if whole.is_empty() {
        return Vec::new();
    }
    let mut texts = ctx.request_texts(req);
    texts.extend(ctx.network_texts());
    texts.retain(|text| text.contains("{{"));
    ctx.substituted_sensitive(&texts, vars, &whole)
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;
    use crate::load::testkit::{ROOT, open_plan, req, write_tree};

    #[test]
    fn a_secret_object_gives_only_the_parts_the_request_reads() {
        let url = "http://127.0.0.1/{{sess.token}}?u={{sess.user}}";
        let dir = write_tree(&[
            ("opencollection.yml", ROOT),
            ("a.yml", &req("a", 1, url, "")),
        ]);
        let (plan, ctx) = open_plan(dir.path(), crate::ContextOptions::new());
        let sess = json!({"token": "part-token", "user": {"id": 2024}, "active": true});
        ctx.runtime_vars().set("sess".to_owned(), Some(sess));
        ctx.runtime_vars().mark_sensitive("sess");
        let found = secrets_now(plan.requests().next().unwrap(), &ctx);
        assert!(found.iter().any(|v| v == "part-token"), "{found:?}");
        assert!(found.iter().any(|v| v == r#"{"id":2024}"#), "{found:?}");
        assert!(
            !found.iter().any(|v| v == "true" || v == "2024"),
            "{found:?}"
        );
    }
}
