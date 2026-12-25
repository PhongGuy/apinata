//! A secret replaced in another tab while a send waits on its script question: the send's own
//! result never held the old value, yet no kept copy may show it.

use crate::support;

use std::sync::Arc;

use apinata_app::last_response::ResponseStore;
use apinata_app::send_model::SendModel;
use apinata_core::{OverlayLayer, RequestResult};
use gpui_kit::test::TestWindowExt as _;
use gpui_kit::{AppContext as _, Entity, TestAppContext};
use support::*;
use wiremock::ResponseTemplate;

const OLD: &str = "Old-vault-7";
const DEV: &str = "name: dev\nvariables:\n  - name: vault\n    secret: true\n";

/// Gives the secret `vault` another value, as a script run from another tab does.
fn set_vault(cx: &mut TestAppContext, s: &Started, value: &str) {
    let overlay = s.ws.read_with(cx, |w, cx| w.env_overlay(&s.root, cx));
    (overlay.unwrap()).set_text(OverlayLayer::Environment, "vault", value);
}

/// Sends a scripted GET of `url`, replaces `vault` while the script question is open, then
/// allows the scripts and returns how the send ended.
fn sent_over_a_new_vault(
    cx: &mut TestAppContext,
    url: &str,
) -> (Started, Entity<SendModel>, Arc<RequestResult>) {
    let script = "runtime:\n  scripts:\n    - type: before-request\n      code: \"1\"\n";
    let col = write_tree(&[
        ("opencollection.yml", ROOT),
        ("environments/dev.yml", DEV),
        ("a.yml", &format!("{}{script}", request("a", url))),
    ]);
    let s = started(cx, &col);
    s.ws.update(cx, |w, cx| {
        w.select_environment(&s.root, Some("dev".into()), cx)
    });
    cx.run_until_parked();
    set_vault(cx, &s, OLD);
    let model = sender(cx, &s.ws);
    assert!(model.update(cx, |m, cx| m.send(&s.root, ip("a.yml"), cx)));
    wait_real(cx, |cx| present(cx, s.win, "script-trust-run"));
    set_vault(cx, &s, "New-vault-7");
    cx.update_window(s.win, |_, w, cx| w.click("script-trust-run", cx))
        .unwrap();
    let result = finished(cx, &model);
    // Without this the result's own values could hide the old one.
    let own = [
        result.auth_values(),
        result.hidden_values(),
        result.script_sensitive_values(),
        result.derived_credentials(),
    ]
    .concat();
    assert!(own.iter().any(|v| v == "New-vault-7"), "{own:?}");
    assert!(!own.iter().any(|v| v == OLD), "{own:?}");
    (s, model, result)
}

#[gpui_kit::test]
fn an_echoed_old_value_is_hidden_from_history_and_the_comparison(cx: &mut TestAppContext) {
    http_ready(cx);
    let echo = ResponseTemplate::new(200).set_body_string(format!("was {OLD}"));
    let server = mock_server(cx, echo);
    let (s, model, _) = sent_over_a_new_vault(cx, &format!("{}/ok", server.uri()));
    let store = cx.update(|cx| cx.global::<ResponseStore>().clone());
    wait_real(cx, |_| store.load(&s.root, &ip("a.yml")).is_some());
    let kept = store.load(&s.root, &ip("a.yml")).unwrap();
    let text = kept.result.response.unwrap().text().to_owned();
    assert_eq!(text, "was [redacted]");
    let shown = model.read_with(cx, |m, _| m.shown_secrets().to_vec());
    assert!(shown.iter().any(|v| v == OLD), "{shown:?}");
}

#[gpui_kit::test]
fn an_old_value_in_a_refused_sends_url_is_hidden_from_the_failures(cx: &mut TestAppContext) {
    http_ready(cx);
    let url = format!("http://127.0.0.1:{}/ok/{OLD}", dead_port());
    let (s, _, result) = sent_over_a_new_vault(cx, &url);
    assert!(result.response.is_none());
    let store = cx.update(|cx| cx.global::<ResponseStore>().clone());
    let roots = [s.root.clone()];
    wait_real(cx, |_| !store.failures(&roots).is_empty());
    let kept = store.failures(&roots).remove(0).url;
    assert!(kept.contains("/ok/"), "{kept}");
    assert!(!kept.contains(OLD), "{kept}");
}
