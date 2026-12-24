//! The checks that refuse a load run before any user sends.

use crate::resolve::resolve;
use crate::script::segments::{phases, segments};
use crate::session_log::Redactor;
use crate::subscription::is_subscription;
use crate::{NetworkSettings, RunOptions, RunPlan, TagFilter, VarContext};

use super::gate::LoadGate;
use super::{LoadError, LoadOptions, load_hosts};

/// Refuses a load run that cannot run safely, before anything is sent: bad options, run
/// options the user loop owns, an empty plan, a credential reset in a script that will run,
/// then the checks [`resolved_checks`] repeats once tokens are fetched against `gate`.
pub(crate) fn precheck(
    plan: &RunPlan,
    ctx: &VarContext,
    network: &NetworkSettings,
    run: &RunOptions,
    load: &LoadOptions,
    gate: &LoadGate,
) -> Result<(), LoadError> {
    load.validate()?;
    let conflict = run
        .load_conflict()
        .or((plan.parallelism() > 1).then_some("parallel"));
    if let Some(option) = conflict {
        return Err(LoadError::Conflict { option });
    }
    // Users loop over the walk, so a plan with nothing in it must never start them.
    if plan.requests().next().is_none() {
        // With load errors present, a selection that also skipped files did not all fail to load.
        let message = plan
            .empty_message(&TagFilter::default())
            .unwrap_or_else(|| {
                if plan.skipped_files().is_empty() {
                    return "nothing to run: every selected file failed to load".to_owned();
                }
                let head = "nothing to run: the selection holds no runnable request".to_owned();
                std::iter::once(head)
                    .chain(plan.skip_lines())
                    .collect::<Vec<_>>()
                    .join("\n")
            });
        return Err(LoadError::Empty { message });
    }
    if run.scripts_on() {
        reset_blocker(plan, ctx)?;
    }
    resolved_checks(plan, ctx, network, gate)
}

/// Refuses a subscription, which has no latency to measure, then any host `network` routes
/// through or the plan reaches that is neither local nor in `gate`, so a confirmed host the shell refuses is caught here too; the refused hosts are
/// redacted, since a secret may spell one.
pub(crate) fn resolved_checks(
    plan: &RunPlan,
    ctx: &VarContext,
    network: &NetworkSettings,
    gate: &LoadGate,
) -> Result<(), LoadError> {
    for (path, request) in plan.items().zip(plan.requests()) {
        if resolve(request, ctx).is_ok_and(|r| is_subscription(&r)) {
            return Err(LoadError::Unsupported {
                request: path.clone(),
                reason: "a subscription has no latency".to_owned(),
            });
        }
    }
    let redactor = Redactor::new(&ctx.secret_values());
    let mut hosts: Vec<String> = load_hosts(plan, ctx, network)
        .into_iter()
        .filter(|h| !gate.allows(h))
        .map(|h| redactor.redact(&h))
        .collect();
    // Two secret hosts redact to the same placeholder, which is shown once.
    hosts.sort();
    hosts.dedup();
    if hosts.is_empty() {
        Ok(())
    } else {
        Err(LoadError::UnconfirmedHosts { hosts })
    }
}

/// Refuses the first request whose scripts, its own or inherited, reset an OAuth2 credential:
/// the token cache is shared by every user.
fn reset_blocker(plan: &RunPlan, ctx: &VarContext) -> Result<(), LoadError> {
    const RESET: &[&str] = &["resetOauth2Credential"];
    for (path, request) in plan.items().zip(plan.requests()) {
        let found = phases(request).iter().copied().find_map(|phase| {
            segments(request, ctx, phase)
                .iter()
                .find_map(|segment| crate::js_scan::first_name(&segment.code, RESET))
                .map(str::to_owned)
        });
        if let Some(call) = found {
            return Err(LoadError::Blocked {
                request: path.clone(),
                call,
            });
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::load::testkit::{ROOT, ok_server, open_plan, req, write_tree};
    use crate::{
        CancelHandle, ContextOptions, ExecOptions, Executor, ItemPath, Outcome, RunError, ScriptFs,
        ScriptOptions, send_one,
    };
    use std::sync::Arc;

    const RESET: &str = "runtime:\n  scripts:\n    - type: after-response\n      code: bru.resetOauth2Credential('main')\n";

    /// The precheck under a gate of `load`'s confirmed hosts and no shell policy.
    fn check(
        plan: &RunPlan,
        ctx: &VarContext,
        run: &RunOptions,
        load: &LoadOptions,
    ) -> Result<(), LoadError> {
        precheck(
            plan,
            ctx,
            &NetworkSettings::new(),
            run,
            load,
            &LoadGate::new(&load.confirmed, None),
        )
    }

    fn bounded() -> LoadOptions {
        LoadOptions::new(2).iterations(4)
    }

    fn one(url: &str, extra: &str) -> tempfile::TempDir {
        write_tree(&[
            ("opencollection.yml", ROOT),
            ("a.yml", &req("a", 1, url, extra)),
        ])
    }

    #[test]
    fn options_are_validated_before_anything_else() {
        let dir = one("http://api.example.com/", "");
        let (plan, ctx) = open_plan(dir.path(), ContextOptions::new());
        let run = RunOptions::new().bail(true);
        assert_eq!(
            check(&plan, &ctx, &run, &LoadOptions::new(0).iterations(1)),
            Err(LoadError::Users { n: 0 })
        );
    }

    #[test]
    fn run_options_a_load_run_refuses_are_named() {
        let dir = one("http://127.0.0.1:9/a", "");
        let (plan, ctx) = open_plan(dir.path(), ContextOptions::new());
        let cases = [
            (RunOptions::new().bail(true), "bail"),
            (RunOptions::new().retries(1), "retries"),
            (RunOptions::new().iteration_count(3), "iterations"),
        ];
        for (run, option) in cases {
            assert_eq!(
                check(&plan, &ctx, &run, &bounded()),
                Err(LoadError::Conflict { option })
            );
        }
        let parallel = plan.clone().parallel(2, &ctx, false).unwrap();
        assert_eq!(
            check(&parallel, &ctx, &RunOptions::new(), &bounded()),
            Err(LoadError::Conflict { option: "parallel" })
        );
        assert_eq!(check(&plan, &ctx, &RunOptions::new(), &bounded()), Ok(()));
    }

    #[test]
    fn an_empty_plan_is_refused_with_its_message() {
        let dir = write_tree(&[("opencollection.yml", ROOT)]);
        let (plan, ctx) = open_plan(dir.path(), ContextOptions::new());
        let message = "no requests to run in the selected path".to_owned();
        assert_eq!(
            check(&plan, &ctx, &RunOptions::new(), &bounded()),
            Err(LoadError::Empty { message })
        );
    }

    const WS: &str = "info:\n  name: Echo\n  type: websocket\n  seq: 2\n";
    const WS_LINE: &str = "ws.yml (skipped: WebSocket requests are not run; the runner skips them)";

    #[test]
    fn a_selection_of_skips_and_load_errors_holds_no_runnable_request() {
        let dir = write_tree(&[
            ("opencollection.yml", ROOT),
            ("a.yml", "info:\n  name: [\n"),
            ("ws.yml", WS),
        ]);
        let (plan, ctx) = open_plan(dir.path(), ContextOptions::new());
        let message = format!("nothing to run: the selection holds no runnable request\n{WS_LINE}");
        assert_eq!(
            check(&plan, &ctx, &RunOptions::new(), &bounded()),
            Err(LoadError::Empty { message })
        );
    }

    #[test]
    fn a_selection_of_skips_alone_lists_them_and_blames_no_load() {
        let dir = write_tree(&[("opencollection.yml", ROOT), ("ws.yml", WS)]);
        let (plan, ctx) = open_plan(dir.path(), ContextOptions::new());
        let Err(LoadError::Empty { message }) = check(&plan, &ctx, &RunOptions::new(), &bounded())
        else {
            panic!("an empty selection is refused");
        };
        assert!(!message.contains("failed to load"), "{message}");
        assert!(message.contains(WS_LINE), "{message}");
    }

    #[test]
    fn a_plan_with_only_load_errors_is_empty() {
        let dir = write_tree(&[
            ("opencollection.yml", ROOT),
            ("a.yml", "info:\n  name: [\n"),
        ]);
        let (plan, ctx) = open_plan(dir.path(), ContextOptions::new());
        assert!(!plan.load_errors().is_empty());
        let message = "nothing to run: every selected file failed to load".to_owned();
        assert_eq!(
            check(&plan, &ctx, &RunOptions::new(), &bounded()),
            Err(LoadError::Empty { message })
        );
    }

    #[test]
    fn a_reset_call_is_blocked_only_when_scripts_run() {
        let dir = write_tree(&[
            ("opencollection.yml", ROOT),
            ("users/folder.yml", "info:\n  name: users\n  type: folder\n"),
            (
                "users/create.yml",
                &req("create", 1, "http://127.0.0.1:9/u", RESET),
            ),
        ]);
        let (plan, ctx) = open_plan(dir.path(), ContextOptions::new());
        let on = RunOptions::new().scripts(ScriptOptions::new().enabled(true));
        let err = check(&plan, &ctx, &on, &bounded()).unwrap_err();
        let request = ItemPath::new("users/create.yml").unwrap();
        assert_eq!(
            err,
            LoadError::Blocked {
                request,
                call: "resetOauth2Credential".into()
            }
        );
        assert_eq!(check(&plan, &ctx, &RunOptions::new(), &bounded()), Ok(()));
    }

    #[test]
    fn a_subscription_is_unsupported() {
        let s = "info:\n  name: s\n  type: graphql\n  seq: 1\ngraphql:\n  method: POST\n  url: \"http://127.0.0.1:9/graphql\"\n  body:\n    query: \"subscription { tick }\"\n";
        let dir = write_tree(&[("opencollection.yml", ROOT), ("s.yml", s)]);
        let (plan, ctx) = open_plan(dir.path(), ContextOptions::new());
        let err = check(&plan, &ctx, &RunOptions::new(), &bounded()).unwrap_err();
        assert_eq!(
            err.to_string(),
            "s.yml cannot run under load: a subscription has no latency"
        );
    }

    #[test]
    fn unconfirmed_hosts_are_refused_and_confirmed_ones_pass() {
        let dir = one("http://API.example.com/x", "");
        let (plan, ctx) = open_plan(dir.path(), ContextOptions::new());
        let hosts = vec!["api.example.com".to_owned()];
        assert_eq!(
            check(&plan, &ctx, &RunOptions::new(), &bounded()),
            Err(LoadError::UnconfirmedHosts { hosts })
        );
        let confirmed = bounded().confirm_hosts(["API.Example.com.".to_owned()]);
        assert_eq!(check(&plan, &ctx, &RunOptions::new(), &confirmed), Ok(()));
    }

    #[test]
    fn an_unconfirmed_secret_host_is_redacted() {
        let dir = one("http://{{h}}/x", "");
        let (plan, ctx) = open_plan(
            dir.path(),
            ContextOptions::new().sensitive_env_var("h", "secret-host.test"),
        );
        let Err(LoadError::UnconfirmedHosts { hosts }) =
            check(&plan, &ctx, &RunOptions::new(), &bounded())
        else {
            panic!("not refused");
        };
        assert_eq!(hosts.len(), 1);
        assert!(!hosts[0].contains("secret-host"), "{hosts:?}");
    }

    #[test]
    fn two_secret_hosts_show_one_placeholder() {
        let dir = write_tree(&[
            ("opencollection.yml", ROOT),
            ("a.yml", &req("a", 1, "http://{{h}}/x", "")),
            ("b.yml", &req("b", 2, "http://{{g}}/x", "")),
        ]);
        let ctx = ContextOptions::new()
            .sensitive_env_var("h", "one-secret.test")
            .sensitive_env_var("g", "two-secret.test");
        let (plan, ctx) = open_plan(dir.path(), ctx);
        let Err(LoadError::UnconfirmedHosts { hosts }) =
            check(&plan, &ctx, &RunOptions::new(), &bounded())
        else {
            panic!("not refused");
        };
        assert_eq!(hosts.len(), 1, "{hosts:?}");
        assert!(!hosts[0].contains("secret"), "{hosts:?}");
    }

    #[tokio::test]
    async fn a_reset_at_run_time_errors_the_send_under_load() {
        let server = ok_server().await;
        let dir = one(&format!("{}/a", server.uri()), RESET);
        let (plan, ctx) = open_plan(dir.path(), ContextOptions::new());
        let opts = RunOptions::new()
            .scripts(ScriptOptions::new().enabled(true))
            .under_load();
        let exec = Arc::new(Executor::new(ExecOptions::new()).unwrap());
        let path = plan.items().next().unwrap().clone();
        let request = plan.requests().next().unwrap();
        let result = send_one(path, request, &ctx, &exec, &opts, &CancelHandle::new()).await;
        assert_eq!(result.outcome, Outcome::Errored, "{result:?}");
        assert!(
            matches!(&result.error, Some(RunError::Script { message, .. }) if message == "bru.resetOauth2Credential is not allowed in a load run"),
            "{:?}",
            result.error
        );
    }

    // Nothing keeps a load send's result, so its credentials are not worked out.
    #[tokio::test]
    async fn a_send_under_load_does_not_list_its_credentials() {
        let server = ok_server().await;
        let auth = "  auth:\n    type: bearer\n    token: literal-token\n";
        let dir = one(&format!("{}/a", server.uri()), auth);
        let (plan, ctx) = open_plan(dir.path(), ContextOptions::new());
        let exec = Arc::new(Executor::new(ExecOptions::new()).unwrap());
        for (opts, listed) in [(RunOptions::new(), 2), (RunOptions::new().under_load(), 0)] {
            let path = plan.items().next().unwrap().clone();
            let request = plan.requests().next().unwrap();
            let result = send_one(path, request, &ctx, &exec, &opts, &CancelHandle::new()).await;
            assert_eq!(result.outcome, Outcome::Passed);
            assert_eq!(result.auth_values().len(), listed);
        }
    }

    fn scripted(code: &str) -> String {
        format!(
            "runtime:\n  scripts:\n    - type: before-request\n      code: |-\n        {code}\n"
        )
    }

    #[tokio::test]
    async fn an_fs_write_under_load_errors_the_send_even_when_caught() {
        let server = ok_server().await;
        let cases = [
            (
                "try { require('fs').writeFileSync('out/a.txt', 'x') } catch (e) {}",
                "fs.writeFileSync",
            ),
            (
                "try { await require('fs').promises.writeFile('out/a.txt', 'x') } catch (e) {}",
                "fs.promises.writeFile",
            ),
        ];
        for (code, name) in cases {
            let dir = one(&format!("{}/a", server.uri()), &scripted(code));
            std::fs::create_dir(dir.path().join("out")).unwrap();
            let (plan, ctx) = open_plan(dir.path(), ContextOptions::new());
            let opts = RunOptions::new()
                .scripts(
                    ScriptOptions::new()
                        .enabled(true)
                        .files(ScriptFs::ReadWrite("out".into())),
                )
                .under_load();
            let exec = Arc::new(Executor::new(ExecOptions::new()).unwrap());
            let path = plan.items().next().unwrap().clone();
            let request = plan.requests().next().unwrap();
            let result = send_one(path, request, &ctx, &exec, &opts, &CancelHandle::new()).await;
            assert_eq!(result.outcome, Outcome::Errored, "{name}: {result:?}");
            assert!(
                matches!(&result.error, Some(RunError::Script { message, .. })
                    if message.contains(&format!("{name} is not allowed in a load run"))),
                "{name}: {:?}",
                result.error
            );
            assert!(!dir.path().join("out/a.txt").exists(), "{name}");
        }
    }

    #[tokio::test]
    async fn an_fs_read_under_load_still_works() {
        let server = ok_server().await;
        let code = "if (require('fs').readFileSync('data.txt', 'utf8') !== 'd') throw new Error('bad read')";
        let dir = one(&format!("{}/a", server.uri()), &scripted(code));
        std::fs::write(dir.path().join("data.txt"), "d").unwrap();
        let (plan, ctx) = open_plan(dir.path(), ContextOptions::new());
        let opts = RunOptions::new()
            .scripts(ScriptOptions::new().enabled(true).files(ScriptFs::Read))
            .under_load();
        let exec = Arc::new(Executor::new(ExecOptions::new()).unwrap());
        let path = plan.items().next().unwrap().clone();
        let request = plan.requests().next().unwrap();
        let result = send_one(path, request, &ctx, &exec, &opts, &CancelHandle::new()).await;
        assert_eq!(result.outcome, Outcome::Passed, "{result:?}");
    }
}
