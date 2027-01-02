//! Structural checks on the GitHub workflows: what actionlint cannot know about this project.

use std::path::PathBuf;

use yaml_serde::Value;

fn workflow_path(name: &str) -> PathBuf {
    xtask::workspace_root().join(".github/workflows").join(name)
}

fn load(name: &str) -> Value {
    let text = std::fs::read_to_string(workflow_path(name)).unwrap();
    yaml_serde::from_str(&text).unwrap()
}

fn steps(workflow: &Value, job: &str) -> Vec<Value> {
    workflow["jobs"][job]["steps"]
        .as_sequence()
        .unwrap()
        .clone()
}

fn str_of(v: &Value) -> &str {
    v.as_str().unwrap_or("")
}

fn strs(v: &Value) -> Vec<&str> {
    v.as_sequence().unwrap().iter().map(str_of).collect()
}

/// The `(if, run)` pairs of a job's steps that call make, in order.
fn make_steps(workflow: &Value, job: &str) -> Vec<(String, String)> {
    steps(workflow, job)
        .iter()
        .filter(|s| str_of(&s["run"]).trim_start().starts_with("make"))
        .map(|s| {
            (
                str_of(&s["if"]).to_owned(),
                str_of(&s["run"]).trim().to_owned(),
            )
        })
        .collect()
}

fn pairs(expected: &[(&str, &str)]) -> Vec<(String, String)> {
    expected
        .iter()
        .map(|(a, b)| ((*a).to_owned(), (*b).to_owned()))
        .collect()
}

fn workflow_files() -> Vec<String> {
    let mut names: Vec<String> = std::fs::read_dir(workflow_path(""))
        .unwrap()
        .map(|e| e.unwrap().file_name().into_string().unwrap())
        .filter(|n| n.ends_with(".yml"))
        .collect();
    names.sort();
    names
}

#[test]
fn every_action_is_pinned_to_a_commit_with_its_version_noted() {
    for name in workflow_files() {
        let text = std::fs::read_to_string(workflow_path(&name)).unwrap();
        for line in text
            .lines()
            .filter(|l| l.trim_start().trim_start_matches("- ").starts_with("uses:"))
        {
            let spec = line.split("uses:").nth(1).unwrap().trim();
            let (action, rest) = spec
                .split_once('@')
                .unwrap_or_else(|| panic!("{name}: unpinned {spec}"));
            let sha: String = rest.chars().take_while(|c| !c.is_whitespace()).collect();
            assert!(
                sha.len() == 40
                    && sha
                        .chars()
                        .all(|c| c.is_ascii_digit() || ('a'..='f').contains(&c)),
                "{name}: {action} is pinned to '{sha}', not a commit SHA"
            );
            assert!(
                rest.contains(" # "),
                "{name}: {action} lacks a '# version' comment"
            );
        }
    }
}

#[test]
fn every_workflow_reads_only_by_default_and_never_keeps_checkout_credentials() {
    for name in workflow_files() {
        let wf = load(&name);
        assert_eq!(
            str_of(&wf["permissions"]["contents"]),
            "read",
            "{name}: top-level permissions"
        );
        for (job, body) in wf["jobs"].as_mapping().unwrap() {
            for step in body["steps"].as_sequence().unwrap() {
                if str_of(&step["uses"]).starts_with("actions/checkout@") {
                    assert_eq!(
                        step["with"]["persist-credentials"],
                        Value::Bool(false),
                        "{name}: {job:?} keeps checkout credentials"
                    );
                }
            }
        }
    }
}

#[test]
fn every_job_has_a_timeout() {
    for name in workflow_files() {
        let wf = load(&name);
        for (job, body) in wf["jobs"].as_mapping().unwrap() {
            let minutes = body["timeout-minutes"].as_u64();
            assert!(
                matches!(minutes, Some(1..=110)),
                "{name}: {job:?} has timeout-minutes {:?}, want 1 to 110",
                body["timeout-minutes"]
            );
        }
    }
}

/// Whether a step's script runs a system package manager, which waits on an outside mirror.
fn installs_system_packages(step: &Value) -> bool {
    const MANAGERS: [&str; 7] = ["apt-get", "apt", "brew", "choco", "winget", "dnf", "yum"];
    str_of(&step["run"]).lines().any(|line| {
        let words: Vec<&str> = line.split_whitespace().collect();
        words.iter().enumerate().any(|(i, w)| {
            MANAGERS.contains(w)
                && words[i + 1..]
                    .iter()
                    .any(|a| ["install", "update", "upgrade"].contains(a))
        })
    })
}

#[test]
fn every_package_install_step_has_its_own_timeout_inside_the_jobs() {
    // A stuck mirror must fail its own step by name, not eat the budget of the steps after it.
    let mut found = 0;
    for name in workflow_files() {
        let wf = load(&name);
        for (job, body) in wf["jobs"].as_mapping().unwrap() {
            let job_limit = body["timeout-minutes"].as_u64().unwrap_or(0);
            for step in body["steps"].as_sequence().unwrap() {
                if !installs_system_packages(step) {
                    continue;
                }
                found += 1;
                let minutes = step["timeout-minutes"].as_u64();
                assert!(
                    matches!(minutes, Some(m) if m >= 1 && m < job_limit),
                    "{name}: {job:?} step {:?} has timeout-minutes {:?}, want 1 to below the job's {job_limit}",
                    step["name"],
                    step["timeout-minutes"]
                );
            }
        }
    }
    assert!(found > 0, "no package install step was recognised");
}

#[test]
fn the_ci_gate_job_outlasts_its_install_and_gate_steps_together() {
    // The gate keeps its whole budget however long the apt steps take, even on a cold cache.
    let ci = load("ci.yml");
    let limit = |s: &Value| {
        s["timeout-minutes"]
            .as_u64()
            .unwrap_or_else(|| panic!("step {:?} needs timeout-minutes", s["name"]))
    };
    let all = steps(&ci, "gate");
    let install: u64 = all
        .iter()
        .filter(|s| installs_system_packages(s))
        .map(limit)
        .sum();
    let gate = limit(
        all.iter()
            .find(|s| str_of(&s["run"]).trim_start().starts_with("make"))
            .unwrap(),
    );
    let job = ci["jobs"]["gate"]["timeout-minutes"].as_u64().unwrap();
    assert!(
        install + gate < job,
        "gate job {job} min must exceed install {install} + gate {gate}"
    );
}

#[test]
fn the_ci_gate_step_fits_a_cold_build_cache() {
    // A changed lockfile or a new Rust release misses the cache and rebuilds everything, which
    // overran 50 minutes with the last checks still to come.
    let ci = load("ci.yml");
    let gate = steps(&ci, "gate")
        .into_iter()
        .find(|s| str_of(&s["run"]).trim_start().starts_with("make"))
        .unwrap();
    let minutes = gate["timeout-minutes"].as_u64().unwrap_or(0);
    assert!(
        minutes >= 70,
        "the gate step allows {minutes} min, want at least 70"
    );
}

#[test]
fn ci_installs_build_dependencies_from_cached_debs_saved_only_by_master() {
    // A slow mirror costs minutes per run, so the gate reuses the downloaded debs. Pull
    // requests only restore, so nothing a branch downloads reaches master's cache.
    let ci = load("ci.yml");
    let all = steps(&ci, "gate");
    let position = |prefix: &str| {
        all.iter()
            .position(|s| str_of(&s["uses"]).starts_with(prefix))
            .unwrap_or_else(|| panic!("the gate has no {prefix} step"))
    };
    let (restore, save) = (
        position("actions/cache/restore@"),
        position("actions/cache/save@"),
    );
    let download = step_running(&all, "--download-only");
    let install = step_running(&all, "apt-get install -y --no-install-recommends -o");
    let prepare = step_running(&all, "chown");
    assert!(
        restore < download && download < install && install < prepare && prepare < save,
        "restore, download, install, prepare, save"
    );
    assert!(
        !all.iter()
            .any(|s| str_of(&s["uses"]).starts_with("actions/cache@")),
        "the combined cache action would save from pull requests too"
    );
    let (r, s) = (&all[restore]["with"], &all[save]["with"]);
    assert_eq!(r["path"], s["path"], "restore and save one directory");
    let key = str_of(&r["key"]);
    assert!(
        key.contains("steps."),
        "the key follows the resolved packages: {key}"
    );

    // Every deb apt finishes lands straight in the cached directory, so a timed out download
    // still keeps its progress; the install then reads the same directory without the mirror.
    let cached = "-o Dir::Cache::Archives=\"$DEBS\"";
    for step in [download, install] {
        assert!(
            str_of(&all[step]["run"]).contains(cached),
            "step {:?} must use {cached}",
            all[step]["name"]
        );
        assert_eq!(
            all[step]["env"]["DEBS"], r["path"],
            "{:?}",
            all[step]["name"]
        );
        assert!(
            all[step]["if"].is_null(),
            "{:?} runs only after success",
            all[step]["name"]
        );
    }
    assert!(
        !str_of(&all[install]["run"]).contains("--download-only"),
        "the install is its own step"
    );
    let download_id = str_of(&all[download]["id"]);
    assert!(!download_id.is_empty(), "the download step needs an id");

    // Prepare and save run even after a failed or timed out download, but only on pushes,
    // and never over an exact hit. Pushes run only on master, which confines the save there.
    let restore_id = str_of(&all[restore]["id"]);
    let guard = format!(
        "always() && github.event_name == 'push' && steps.{restore_id}.outputs.cache-hit != 'true'"
    );
    for step in [prepare, save] {
        assert!(
            str_of(&all[step]["if"]).starts_with(&guard),
            "{:?} if {:?}, want it to start with {guard}",
            all[step]["name"],
            all[step]["if"]
        );
    }
    let prepare_run = str_of(&all[prepare]["run"]);
    for piece in ["\"$DEBS/partial\"", "\"$DEBS/lock\""] {
        assert!(prepare_run.contains(piece), "prepare must remove {piece}");
    }
    assert_eq!(all[prepare]["env"]["DEBS"], r["path"]);
    assert!(all[prepare]["timeout-minutes"].as_u64().is_some());
    assert_eq!(strs(&ci["on"]["push"]["branches"]), ["master"]);

    // A complete download saves under the full key, so an exact hit always means complete;
    // anything less saves under a per-run partial key that the restore prefix still matches.
    fn inner(e: &str) -> &str {
        e.trim_start_matches("${{ ").trim_end_matches(" }}")
    }
    let save_key = str_of(&s["key"]);
    let prefix = str_of(&r["restore-keys"]);
    for piece in [
        format!(
            "steps.{download_id}.outcome == 'success' && {} || ",
            inner(key)
        ),
        "format('{0}partial-".to_string(),
        inner(prefix).to_string(),
        "github.run_id".to_string(),
    ] {
        assert!(save_key.contains(&piece), "missing {piece:?} in {save_key}");
    }

    // The key hashes apt's install plan, so a new package or version misses the cache.
    let plan = str_of(&all[step_running(&all, "apt-get install -s")]["run"]);
    for piece in [
        "$LINUX_BUILD_DEPS gcc-mingw-w64-x86-64",
        "sha256sum",
        "$GITHUB_OUTPUT",
    ] {
        assert!(plan.contains(piece), "missing {piece:?} in {plan}");
    }
}

#[test]
fn only_master_saves_the_rust_caches() {
    // No other pull request can read what one saves, yet it counts towards the space of the
    // repository and pushes master's caches out.
    let ci = load("ci.yml");
    let mut jobs = Vec::new();
    for (job, _) in ci["jobs"].as_mapping().unwrap() {
        let job = str_of(job);
        for step in steps(&ci, job) {
            if str_of(&step["uses"]).starts_with("Swatinem/rust-cache@") {
                assert_eq!(
                    str_of(&step["with"]["save-if"]),
                    "${{ github.ref == 'refs/heads/master' }}",
                    "{job}"
                );
                jobs.push(job.to_owned());
            }
        }
    }
    assert_eq!(
        jobs,
        [
            "gate",
            "oldest-rust",
            "container",
            "macos-clippy",
            "windows"
        ]
    );
}

#[test]
fn linux_builds_free_runner_disk_and_skip_debug_info() {
    // A GPUI debug build overflows the hosted runner's free disk, so Linux jobs that build
    // clear preinstalled toolchains first and CI compiles without debug info.
    let ci = load("ci.yml");
    assert_eq!(str_of(&ci["env"]["CARGO_PROFILE_DEV_DEBUG"]), "0");
    assert_eq!(str_of(&ci["env"]["CARGO_INCREMENTAL"]), "0");
    for name in workflow_files() {
        let wf = load(&name);
        for (job, body) in wf["jobs"].as_mapping().unwrap() {
            let job = str_of(job);
            if !str_of(&body["runs-on"]).starts_with("ubuntu") || make_steps(&wf, job).is_empty() {
                continue;
            }
            let names: Vec<String> = steps(&wf, job)
                .iter()
                .map(|s| str_of(&s["name"]).to_owned())
                .collect();
            let free = names.iter().position(|n| n == "Free disk space");
            let first_make = steps(&wf, job)
                .iter()
                .position(|s| str_of(&s["run"]).trim_start().starts_with("make"));
            assert!(
                matches!((free, first_make), (Some(f), Some(m)) if f < m),
                "{name}: {job} must free disk space before building"
            );
        }
    }
}

#[test]
fn ci_runs_the_make_gate_on_linux_for_master_and_pull_requests() {
    let ci = load("ci.yml");
    let on = &ci["on"];
    // Every change to master and every pull request runs the gate; dispatch reruns it by hand.
    assert_eq!(
        on["push"]["branches"],
        Value::Sequence(vec![Value::String("master".into())]),
        "pushes to master run the gate"
    );
    assert!(
        on.get("pull_request").is_some(),
        "pull requests run the gate"
    );
    assert!(on.get("workflow_dispatch").is_some());
    assert_eq!(ci["concurrency"]["cancel-in-progress"], Value::Bool(true));
    for (job, body) in ci["jobs"].as_mapping().unwrap() {
        if ["macos-clippy", "windows"].contains(&str_of(job)) {
            continue;
        }
        assert_eq!(
            str_of(&body["runs-on"]),
            "ubuntu-26.04",
            "{job:?} runs off Linux"
        );
    }
    assert_eq!(
        make_steps(&ci, "gate"),
        pairs(&[("", "make check icons-check windows-check workflows-lint")])
    );
}

#[test]
fn release_runs_on_version_tags_and_on_demand_as_a_dry_run() {
    let rel = load("release.yml");
    assert_eq!(strs(&rel["on"]["push"]["tags"]), ["v*"]);
    let inputs = &rel["on"]["workflow_dispatch"]["inputs"];
    assert_eq!(str_of(&inputs["dry_run"]["type"]), "boolean");
    assert_eq!(inputs["dry_run"]["default"], Value::Bool(true));
    assert_eq!(
        str_of(&inputs["platforms"]["default"]),
        "linux,windows,macos"
    );
    let guard: String = steps(&rel, "guard")
        .iter()
        .map(|s| str_of(&s["run"]).to_owned())
        .collect();
    assert!(
        guard.contains(r#"scripts/release.sh guard "$GITHUB_REF_TYPE" "$GITHUB_REF_NAME" "$DRY_RUN" "$PLATFORMS""#),
        "{guard}"
    );
}

#[test]
fn release_builds_the_guard_matrix_with_make() {
    let rel = load("release.yml");
    let build = &rel["jobs"]["build"];
    assert_eq!(str_of(&build["needs"]), "guard");
    assert_eq!(
        str_of(&build["strategy"]["matrix"]),
        "${{ fromJSON(needs.guard.outputs.matrix) }}"
    );
    assert_eq!(
        str_of(&rel["jobs"]["guard"]["outputs"]["matrix"]),
        "${{ steps.guard.outputs.matrix }}"
    );
    assert_eq!(
        make_steps(&rel, "build"),
        pairs(&[
            ("runner.os == 'Linux'", "make package"),
            ("runner.os != 'Linux'", "make package-release")
        ])
    );
}

// Both macOS rows share one runner image, so each builds for its matrix target, and the
// Windows package step keeps building for its host.
#[test]
fn release_macos_builds_target_their_matrix_row() {
    let rel = load("release.yml");
    let all = steps(&rel, "build");
    let toolchain = all
        .iter()
        .find(|s| str_of(&s["uses"]).starts_with("dtolnay/rust-toolchain@"))
        .expect("a toolchain step");
    assert_eq!(
        str_of(&toolchain["with"]["targets"]),
        "${{ matrix.target }}"
    );
    for step in &all {
        let want = if str_of(&step["run"]) == "make package-release" {
            "${{ runner.os == 'macOS' && matrix.target || '' }}"
        } else {
            ""
        };
        assert_eq!(
            str_of(&step["env"]["RELEASE_TARGET"]),
            want,
            "{:?}",
            step["name"]
        );
    }
}

/// The gate on the jobs that publish: tag runs that are not dry runs.
const PUBLISH_GATE: &str = "github.ref_type == 'tag' && !inputs.dry_run";

#[test]
fn only_the_draft_and_changes_jobs_can_write_and_the_draft_skips_dry_runs() {
    let rel = load("release.yml");
    for (job, body) in rel["jobs"].as_mapping().unwrap() {
        let write = str_of(&body["permissions"]["contents"]) == "write";
        let writer = ["draft", "changes"].contains(&str_of(job));
        assert_eq!(write, writer, "{job:?} contents permission");
    }
    // generate-notes needs contents write; the issue lists need the two reads. No other job
    // reads issues or pull requests.
    for (job, body) in rel["jobs"].as_mapping().unwrap() {
        let mut perms: Vec<(&str, &str)> = (body["permissions"].as_mapping().into_iter())
            .flatten()
            .map(|(k, v)| (str_of(k), str_of(v)))
            .collect();
        perms.sort();
        match str_of(job) {
            "changes" => assert_eq!(
                perms,
                [
                    ("contents", "write"),
                    ("issues", "read"),
                    ("pull-requests", "read")
                ]
            ),
            "draft" => assert_eq!(perms, [("contents", "write")]),
            other => assert!(
                !(perms.iter()).any(|(k, _)| ["issues", "pull-requests"].contains(k)),
                "{other}: {perms:?}"
            ),
        }
    }
    let changes = &rel["jobs"]["changes"];
    let text = yaml_serde::to_string(changes).unwrap();
    assert!(!text.contains("secrets."), "changes holds no secrets");
    let draft = &rel["jobs"]["draft"];
    assert_eq!(str_of(&draft["if"]), PUBLISH_GATE);
    let create: Vec<Value> = steps(&rel, "draft")
        .into_iter()
        .filter(|s| str_of(&s["run"]).contains("gh release create"))
        .collect();
    assert_eq!(create.len(), 1);
    assert!(str_of(&create[0]["run"]).contains("--draft"));
}

/// The name of a job's deployment environment, written either as a string or a mapping.
fn environment(job: &Value) -> &str {
    let env = &job["environment"];
    env.as_str().unwrap_or_else(|| str_of(&env["name"]))
}

/// The jobs that hold release credentials: the update signer and the image publisher.
const RELEASE_ENV_JOBS: [&str; 2] = ["sign", "image-publish"];

#[test]
fn only_the_signing_and_image_publish_jobs_bind_the_release_environment() {
    let rel = load("release.yml");
    for (job, body) in rel["jobs"].as_mapping().unwrap() {
        let release = environment(body) == "release";
        assert_eq!(
            release,
            RELEASE_ENV_JOBS.contains(&str_of(job)),
            "{job:?} environment"
        );
    }
    // The environment admits only version tags, so a dry run never asks for it.
    for job in RELEASE_ENV_JOBS {
        assert_eq!(str_of(&rel["jobs"][job]["if"]), PUBLISH_GATE, "{job}");
    }
}

#[test]
fn no_job_but_signing_references_the_signing_key() {
    let rel = load("release.yml");
    for (job, body) in rel["jobs"].as_mapping().unwrap() {
        let text = yaml_serde::to_string(body).unwrap();
        let reads = text.contains("CARGO_PACKAGER_SIGN_PRIVATE_KEY");
        assert_eq!(reads, str_of(job) == "sign", "{job:?} signing key");
    }
}

#[test]
fn the_signing_job_only_downloads_signs_and_uploads() {
    // Nothing from the repository and nothing compiled runs beside the key: the signer is
    // the distro minisign at a pinned version, installed in a step that sees no secrets.
    let rel = load("release.yml");
    let sign = &rel["jobs"]["sign"];
    assert_eq!(
        strs(&sign["needs"]),
        ["guard", "assemble"],
        "sign takes the assembled files"
    );
    let mut runs = Vec::new();
    for step in steps(&rel, "sign") {
        let uses = str_of(&step["uses"]);
        let allowed = [
            "actions/download-artifact@",
            "actions/upload-artifact@",
            "actions/attest@",
        ];
        assert!(
            uses.is_empty() || allowed.iter().any(|a| uses.starts_with(a)),
            "sign uses {uses}"
        );
        if !str_of(&step["run"]).is_empty() {
            runs.push(str_of(&step["run"]).trim().to_owned());
        }
    }
    assert_eq!(runs.len(), 3, "check, install and sign: {runs:?}");
    assert!(runs[0].contains("notes_asset"), "{}", runs[0]);
    assert_eq!(runs[1], MINISIGN_INSTALL);
    assert!(runs[2].contains("minisign -S"), "{}", runs[2]);
    let install = steps(&rel, "sign")
        .into_iter()
        .find(|s| str_of(&s["run"]).trim() == MINISIGN_INSTALL)
        .unwrap();
    assert!(install["env"].is_null(), "the install step sees no secrets");
}

/// Noble's minisign, pinned to the package version the fixture signature was made with.
const MINISIGN_INSTALL: &str = "sudo apt-get update -qq\n\
    sudo apt-get install -y -qq --no-install-recommends minisign=0.11-1";

#[test]
fn the_signing_key_is_piped_never_written_or_passed_as_an_argument() {
    // The password goes in on stdin and the key through a pipe, both from shell builtins,
    // so neither lands on disk or in a process's arguments.
    let rel = load("release.yml");
    let all = steps(&rel, "sign");
    let step = &all[step_running(&all, "minisign -S")];
    assert_eq!(str_of(&step["shell"]), "bash", "pipefail on");
    let run = str_of(&step["run"]);
    for piece in [
        r#"printf '%s\n' "$CARGO_PACKAGER_SIGN_PRIVATE_KEY_PASSWORD" |"#,
        r#"-s <(printf '%s' "$CARGO_PACKAGER_SIGN_PRIVATE_KEY" | base64 -d)"#,
        "-m update/latest.json -x update/latest.json.minisig",
        "base64 -w0 update/latest.json.minisig > update/latest.json.sig",
        "rm update/latest.json.minisig",
    ] {
        assert!(run.contains(piece), "missing {piece:?} in {run}");
    }
}

#[test]
fn no_job_builds_or_ships_a_signer_binary() {
    let text = std::fs::read_to_string(workflow_path("release.yml")).unwrap();
    assert!(!text.contains("--root signer"), "assemble builds no signer");
    assert!(!text.contains("name: signer"));
}

#[test]
fn secrets_reach_only_the_signing_step_env_and_are_documented() {
    let text = std::fs::read_to_string(workflow_path("release.yml")).unwrap();
    let docs = std::fs::read_to_string(xtask::workspace_root().join("RELEASING.md")).unwrap();
    let mut names = Vec::new();
    for part in text.split("secrets.").skip(1) {
        let name: String = part
            .chars()
            .take_while(|c| c.is_ascii_alphanumeric() || *c == '_')
            .collect();
        assert!(
            docs.contains(&name),
            "secret {name} is not documented in RELEASING.md"
        );
        names.push(name);
    }
    assert_eq!(
        names,
        [
            "CARGO_PACKAGER_SIGN_PRIVATE_KEY",
            "CARGO_PACKAGER_SIGN_PRIVATE_KEY_PASSWORD"
        ]
    );
    let rel = load("release.yml");
    for (job, body) in rel["jobs"].as_mapping().unwrap() {
        for step in body["steps"].as_sequence().unwrap() {
            assert!(
                !str_of(&step["run"]).contains("secrets."),
                "{job:?} puts a secret in a run script"
            );
            let env = yaml_serde::to_string(&step["env"]).unwrap();
            if env.contains("secrets.") {
                let run = str_of(&step["run"]);
                assert!(
                    run.contains("minisign -S"),
                    "{job:?} passes secrets to another step"
                );
            }
        }
    }
}

#[test]
fn release_builds_see_the_update_urls_only_while_packaging() {
    let rel = load("release.yml");
    for step in steps(&rel, "build") {
        let packaging = str_of(&step["run"]).starts_with("make package");
        for var in ["APINATA_UPDATE_MANIFEST_URL", "APINATA_DOWNLOAD_PAGE_URL"] {
            let want = format!("${{{{ vars.{var} }}}}");
            let got = str_of(&step["env"][var]);
            assert_eq!(got == want, packaging, "{var} on {:?}", step["name"]);
        }
    }
    let ci = std::fs::read_to_string(workflow_path("ci.yml")).unwrap();
    assert!(
        !ci.contains("APINATA_UPDATE_MANIFEST_URL"),
        "CI builds stay unconfigured"
    );
}

/// The index of the first step in `all` whose script contains `needle`.
fn step_running(all: &[Value], needle: &str) -> usize {
    all.iter()
        .position(|s| str_of(&s["run"]).contains(needle))
        .unwrap_or_else(|| panic!("no step runs {needle}"))
}

#[test]
fn the_manifest_is_written_before_signing_and_uploaded_last() {
    let rel = load("release.yml");
    let assemble = steps(&rel, "assemble");
    let (sums, manifest) = (
        step_running(&assemble, "release.sh sums"),
        step_running(&assemble, "release.sh manifest"),
    );
    assert!(sums < manifest);
    // Only configured tag runs build a manifest; the toolchain serves only that and
    // shares the gate.
    let gate = "github.ref_type == 'tag' && vars.APINATA_UPDATE_BASE_URL != ''";
    let toolchain = assemble
        .iter()
        .position(|s| str_of(&s["uses"]).starts_with("dtolnay/rust-toolchain@"))
        .expect("a toolchain step");
    for i in [toolchain, manifest] {
        assert_eq!(str_of(&assemble[i]["if"]), gate, "assemble step {i}");
    }
    assert_eq!(
        strs(&rel["jobs"]["draft"]["needs"]),
        ["guard", "changes", "sign"]
    );
    let draft = steps(&rel, "draft");
    let run = str_of(&draft[step_running(&draft, "gh release create")]["run"]);
    let create = run.find("gh release create").unwrap();
    let json = run
        .find("update/latest.json\n")
        .expect("uploads latest.json");
    let sig = run
        .rfind("update/latest.json.sig")
        .expect("uploads the signature");
    assert!(
        create < json && json < sig,
        "artifacts, then latest.json, then its signature"
    );
}

/// The gate on the updater's notes and manifest: configured tag runs.
const UPDATE_GATE: &str = "github.ref_type == 'tag' && vars.APINATA_UPDATE_BASE_URL != ''";

#[test]
fn the_changes_job_fetches_the_notes_inputs_from_full_history() {
    let rel = load("release.yml");
    assert_eq!(str_of(&rel["jobs"]["changes"]["needs"]), "guard");
    let all = steps(&rel, "changes");
    for step in &all {
        // Dry runs too: they prove the job's permissions before a tag, which cannot be moved.
        assert!(step["if"].is_null(), "{:?}", step["name"]);
    }
    let checkout = &all[0];
    assert!(str_of(&checkout["uses"]).starts_with("actions/checkout@"));
    assert_eq!(checkout["with"]["fetch-depth"], Value::Number(0.into()));
    let fetch = step_running(&all, "release.sh notes-inputs");
    // The guard holds a tag to v<version>, so this names the pushed tag or the next one.
    assert_eq!(
        str_of(&all[fetch]["run"]).trim(),
        r#"scripts/release.sh notes-inputs "v$VERSION" "$GITHUB_REPOSITORY" notes-inputs "$GITHUB_SHA""#
    );
    assert_eq!(
        str_of(&all[fetch]["env"]["VERSION"]),
        "${{ needs.guard.outputs.version }}"
    );
    assert_eq!(
        str_of(&all[fetch]["env"]["GH_TOKEN"]),
        "${{ github.token }}"
    );
    let upload = all.last().unwrap();
    assert!(str_of(&upload["uses"]).starts_with("actions/upload-artifact@"));
    assert_eq!(
        str_of(&upload["with"]["name"]),
        "notes-inputs-${{ needs.guard.outputs.version }}"
    );
}

#[test]
fn artifacts_read_after_an_approval_outlive_the_wait() {
    // An approval may wait 30 days and image-publish waits for a second one after sign, but
    // no run lives longer than 35 days. No value means the repository default, 90 days.
    let rel = load("release.yml");
    let mut kept: Vec<(String, Option<u64>)> = Vec::new();
    for (job, _) in rel["jobs"].as_mapping().unwrap() {
        for step in steps(&rel, str_of(job)) {
            if str_of(&step["uses"]).starts_with("actions/upload-artifact@") {
                let name = str_of(&step["with"]["name"]).split("${{").next().unwrap();
                kept.push((name.to_owned(), step["with"]["retention-days"].as_u64()));
            }
        }
    }
    kept.sort();
    let want = [
        ("cli-static-", Some(1)),
        ("dist-", None),
        ("image-context", Some(35)),
        ("notes-inputs-", Some(35)),
        ("release-", None),
        ("signed-", None),
    ];
    let want: Vec<(String, Option<u64>)> =
        want.iter().map(|(n, d)| ((*n).to_owned(), *d)).collect();
    assert_eq!(kept, want);
}

#[test]
fn the_notes_are_built_from_the_fetched_inputs_before_the_sums_and_manifest() {
    let rel = load("release.yml");
    assert_eq!(
        strs(&rel["jobs"]["assemble"]["needs"]),
        ["guard", "build", "changes"]
    );
    let all = steps(&rel, "assemble");
    let download = all
        .iter()
        .position(|s| str_of(&s["with"]["name"]).starts_with("notes-inputs-"))
        .expect("downloads the notes inputs");
    let toolchain = all
        .iter()
        .position(|s| str_of(&s["uses"]).starts_with("dtolnay/rust-toolchain@"))
        .unwrap();
    let notes = step_running(&all, "release.sh notes-json");
    let (sums, manifest) = (
        step_running(&all, "release.sh sums"),
        step_running(&all, "release.sh manifest"),
    );
    assert!(
        download < notes && toolchain < notes,
        "inputs and toolchain first"
    );
    assert!(notes < sums && sums < manifest);
    // The annotation travels in the inputs, so this read-only job fetches nothing itself.
    assert!(!all.iter().any(|s| str_of(&s["run"]).contains("git fetch")));
    for i in [download, notes] {
        assert_eq!(str_of(&all[i]["if"]), UPDATE_GATE, "assemble step {i}");
    }
    assert_eq!(
        str_of(&all[notes]["run"]).trim(),
        r#"scripts/release.sh notes-json dist "$VERSION" notes-inputs"#,
        "into dist, which the sums, attestation and draft cover"
    );
}

#[test]
fn the_signing_job_checks_the_notes_against_the_manifest_before_signing() {
    let rel = load("release.yml");
    let all = steps(&rel, "sign");
    let check = step_running(&all, "notes_asset");
    assert!(check < step_running(&all, "minisign -S"));
    let step = &all[check];
    assert!(step["env"].is_null(), "the check sees no secrets");
    assert_eq!(str_of(&step["if"]), "vars.APINATA_UPDATE_BASE_URL != ''");
    let run = str_of(&step["run"]);
    for piece in [
        "size=$(jq -er '.notes_asset.size' update/latest.json)",
        "sha=$(jq -er '.notes_asset.sha256' update/latest.json)",
        r#"test "$(stat -c %s dist/notes.json)" = "$size""#,
        // The generator's 48 KiB cap, held again where nothing compiled can loosen it.
        r#"test "$size" -le 49152"#,
        "sha256sum -c --strict -",
        r#"grep -qxF "$sha  notes.json" dist/SHA256SUMS"#,
    ] {
        assert!(run.contains(piece), "missing {piece:?} in {run}");
    }
}

#[test]
fn each_build_uploads_its_platform_directory_flat() {
    // A wildcard directory in the upload path roots the artifact above the platform
    // directory, so the merged download nests files where the sums, the manifest and
    // the draft upload, which all read dist flat, never see them.
    let rel = load("release.yml");
    let uploads: Vec<Value> = steps(&rel, "build")
        .into_iter()
        .filter(|s| str_of(&s["uses"]).starts_with("actions/upload-artifact@"))
        .collect();
    assert_eq!(uploads.len(), 1);
    assert_eq!(
        str_of(&uploads[0]["with"]["path"]),
        "target/dist/${{ runner.os == 'Linux' && 'linux' || runner.os == 'macOS' && 'macos' || 'windows' }}/"
    );
}

#[test]
fn the_draft_uses_generated_notes_from_full_history() {
    // The notes count commits since the previous tag, so the checkout needs every
    // commit and tag, and the draft takes the generated file instead of GitHub's.
    let rel = load("release.yml");
    let all = steps(&rel, "draft");
    let checkout = all
        .iter()
        .find(|s| str_of(&s["uses"]).starts_with("actions/checkout@"))
        .expect("a checkout");
    assert_eq!(checkout["with"]["fetch-depth"], Value::Number(0.into()));
    let draft = all
        .iter()
        .map(|s| str_of(&s["run"]))
        .find(|r| r.contains("gh release create"))
        .unwrap();
    let notes = draft
        .find(
            r#"scripts/release.sh notes "$GITHUB_REF_NAME" "$GITHUB_REPOSITORY" release-notes.md"#,
        )
        .expect("drafts the notes");
    let create = draft.find("gh release create").unwrap();
    assert!(notes < create, "{draft}");
    assert!(draft.contains("--notes-file release-notes.md"), "{draft}");
    assert!(!draft.contains("--generate-notes"), "{draft}");
}

#[test]
fn release_jobs_restore_no_cache() {
    // A cache written by another run could poison a release file before it is signed.
    let rel = load("release.yml");
    for (job, _) in rel["jobs"].as_mapping().unwrap() {
        for step in steps(&rel, str_of(job)) {
            let uses = str_of(&step["uses"]);
            assert!(
                !uses.starts_with("Swatinem/rust-cache@") && !uses.starts_with("actions/cache"),
                "{job:?} uses {uses}"
            );
            assert!(step["with"].get("cache").is_none(), "{job:?} {uses} caches");
        }
    }
}

#[test]
fn the_signing_job_ends_by_attesting_every_release_file() {
    let rel = load("release.yml");
    let all = steps(&rel, "sign");
    let last = all.last().unwrap();
    assert_eq!(
        str_of(&last["uses"]),
        "actions/attest@1e69f48acb82d1966a394da916b4c1698aa569d6"
    );
    let subjects: Vec<&str> = str_of(&last["with"]["subject-path"]).lines().collect();
    assert_eq!(subjects, ["dist/*", "update/*"]);
    // Attesting needs an OIDC token and write access to attestations; only the two
    // release-environment jobs have it.
    for (job, body) in rel["jobs"].as_mapping().unwrap() {
        let perms = &body["permissions"];
        let attests = ["id-token", "attestations", "artifact-metadata"]
            .iter()
            .any(|p| perms.get(p).is_some());
        assert_eq!(
            attests,
            RELEASE_ENV_JOBS.contains(&str_of(job)),
            "{job:?} permissions"
        );
    }
    let perms = &rel["jobs"]["sign"]["permissions"];
    let mut got: Vec<(&str, &str)> = perms
        .as_mapping()
        .unwrap()
        .iter()
        .map(|(k, v)| (str_of(k), str_of(v)))
        .collect();
    got.sort();
    assert_eq!(
        got,
        [
            ("artifact-metadata", "write"),
            ("attestations", "write"),
            ("id-token", "write")
        ]
    );
}

#[test]
fn windows_builds_are_never_code_signed() {
    let text = std::fs::read_to_string(workflow_path("release.yml")).unwrap();
    assert!(!text.contains("WINDOWS_CERTIFICATE"), "release.yml");
}

#[test]
fn the_draft_is_written_from_the_text_the_signed_notes_were_built_from() {
    let rel = load("release.yml");
    let all = steps(&rel, "draft");
    let inputs = all
        .iter()
        .find(|s| str_of(&s["with"]["name"]).starts_with("notes-inputs-"))
        .expect("downloads the notes inputs");
    assert_eq!(
        str_of(&inputs["with"]["name"]),
        "notes-inputs-${{ needs.guard.outputs.version }}"
    );
    assert_eq!(str_of(&inputs["with"]["path"]), "notes-inputs");
    assert!(inputs["if"].is_null(), "every draft needs them");
    let run = str_of(&all[step_running(&all, "gh release create")]["run"]);
    assert!(
        run.contains(
            r#"scripts/release.sh notes "$GITHUB_REF_NAME" "$GITHUB_REPOSITORY" release-notes.md notes-inputs"#
        ),
        "{run}"
    );
}

#[test]
fn ci_audits_the_workflows_with_a_pinned_zizmor() {
    let ci = load("ci.yml");
    let audit = steps(&ci, "zizmor")
        .into_iter()
        .find(|s| str_of(&s["uses"]).starts_with("zizmorcore/zizmor-action@"))
        .expect("a zizmor step");
    let with = &audit["with"];
    let version = str_of(&with["version"]);
    assert!(
        semver::Version::parse(version).is_ok(),
        "zizmor version {version:?} is not exact"
    );
    assert_eq!(str_of(&with["inputs"]), ".github/workflows");
    // Findings fail the job in the log; uploading SARIF would need security-events: write.
    assert_eq!(with["advanced-security"], Value::Bool(false));
}

#[test]
fn the_toolchain_action_is_pinned_to_a_master_commit_named_by_its_tag() {
    // The stable branch is rewritten and orphans old pins; master only gains commits. The
    // comment names the v1 tag on that master commit, since zizmor wants a ref that still points at it.
    for name in workflow_files() {
        let text = std::fs::read_to_string(workflow_path(&name)).unwrap();
        for line in text
            .lines()
            .filter(|l| l.contains("dtolnay/rust-toolchain@"))
        {
            assert!(
                line.trim_end().ends_with(
                    "dtolnay/rust-toolchain@d915a31d3cb64096b97269d1c7dd6373c82e7d31 # v1"
                ),
                "{name}: {line}"
            );
        }
        let wf = load(&name);
        for (job, body) in wf["jobs"].as_mapping().unwrap() {
            for step in body["steps"].as_sequence().unwrap() {
                if str_of(&step["uses"]).starts_with("dtolnay/rust-toolchain@") {
                    let want = if (name.as_str(), str_of(job)) == ("ci.yml", OLDEST_RUST) {
                        OLDEST_RUST_VERSION
                    } else {
                        "stable"
                    };
                    assert_eq!(str_of(&step["with"]["toolchain"]), want, "{name}: {job:?}");
                }
            }
        }
    }
}

#[test]
fn a_release_run_is_never_cancelled_halfway() {
    let rel = load("release.yml");
    assert!(!str_of(&rel["concurrency"]["group"]).is_empty());
    assert_eq!(rel["concurrency"]["cancel-in-progress"], Value::Bool(false));
}

/// The recipe lines of a Makefile target, with the leading tab removed.
fn make_recipe(target: &str) -> Vec<String> {
    let text = std::fs::read_to_string(xtask::workspace_root().join("Makefile")).unwrap();
    text.lines()
        .skip_while(|l| !l.starts_with(&format!("{target}:")))
        .skip(1)
        .take_while(|l| l.starts_with('\t'))
        .map(|l| l.trim_start_matches('\t').to_owned())
        .collect()
}

#[test]
fn the_gate_holds_the_lock_and_builds_core_without_its_default_features() {
    // A manifest edit without a lock commit must fail rather than resolve silently.
    for target in ["lint", "test"] {
        let recipe = make_recipe(target);
        assert!(
            recipe.iter().any(|l| l.contains("--locked")),
            "make {target} is not --locked: {recipe:?}"
        );
    }
    let check = std::fs::read_to_string(xtask::workspace_root().join("Makefile")).unwrap();
    let prereqs = check
        .lines()
        .find_map(|l| l.strip_prefix("check:"))
        .expect("a check target");
    for part in ["core-check", "vendor-check"] {
        assert!(
            prereqs.split_whitespace().any(|t| t == part),
            "make check skips {part}: {prereqs}"
        );
    }
    assert_eq!(
        make_recipe("core-check"),
        [
            "$(CARGO) check -p apinata-core --no-default-features --locked",
            "RUSTDOCFLAGS=-Dwarnings $(CARGO) doc --no-deps -p apinata-core --features update --locked",
        ]
    );
    // Nothing else runs the vendored engine's tests: it is a workspace of its own.
    assert_eq!(
        make_recipe("vendor-check"),
        ["$(CARGO) test --locked --manifest-path vendor/regress/Cargo.toml --features utf16"]
    );
}

#[test]
fn dependabot_bumps_the_pinned_actions_monthly_in_one_pull_request() {
    let text =
        std::fs::read_to_string(xtask::workspace_root().join(".github/dependabot.yml")).unwrap();
    let config: Value = yaml_serde::from_str(&text).unwrap();
    let actions = config["updates"]
        .as_sequence()
        .unwrap()
        .iter()
        .find(|u| str_of(&u["package-ecosystem"]) == "github-actions")
        .expect("a github-actions entry");
    assert_eq!(str_of(&actions["directory"]), "/");
    assert_eq!(str_of(&actions["schedule"]["interval"]), "monthly");
    assert_eq!(
        strs(&actions["groups"]["actions"]["patterns"]),
        ["*"],
        "all action bumps arrive as one grouped pull request"
    );
}

#[test]
fn macos_clippy_runs_on_every_push_and_pull_request() {
    // A required check must report on every pull request, so the job carries no condition.
    let ci = load("ci.yml");
    assert!(ci["on"]["workflow_dispatch"].get("inputs").is_none());
    let job = &ci["jobs"]["macos-clippy"];
    assert_eq!(str_of(&job["runs-on"]), "macos-latest");
    assert!(job.get("if").is_none(), "macos-clippy runs unconditionally");
    let runs: Vec<String> = steps(&ci, "macos-clippy")
        .iter()
        .map(|s| str_of(&s["run"]).trim().to_owned())
        .filter(|r| !r.is_empty())
        .collect();
    assert_eq!(
        runs,
        ["cargo clippy --workspace --all-targets --locked -- -Dwarnings"]
    );
}

#[test]
fn windows_runs_on_every_push_and_pull_request() {
    // The git stop, script file access, file locks, replacing open files, MCP child processes, the
    // Recycle Bin, the end of a cut, moving and undoing the files of a team pull, following a
    // replaced history and switching branch past a stuck file rest on Windows path, handle, lock,
    // process and shell rules, so a real Windows machine proves them on every change, as a
    // required check.
    let ci = load("ci.yml");
    let job = &ci["jobs"]["windows"];
    assert_eq!(str_of(&job["runs-on"]), "windows-latest");
    assert!(job.get("if").is_none(), "windows runs unconditionally");
    let runs: Vec<String> = steps(&ci, "windows")
        .iter()
        .map(|s| str_of(&s["run"]).trim().to_owned())
        .filter(|r| !r.is_empty())
        .collect();
    assert_eq!(
        runs,
        [
            "cargo test -p apinata-core --locked --lib git::run::",
            "cargo test -p apinata-core --locked --test integration git_commit::windows_stop::",
            "cargo test -p apinata-core --locked --lib script::fs_scope::",
            "cargo test -p apinata-core --locked --lib script::engine::tests::a_thread_too_small_for_the_engine_gets_a_segment",
            "cargo test -p apinata-core --locked --test integration script_fs::",
            "cargo test -p apinata-core --locked --test integration script_fs_rules::",
            "cargo test -p apinata-core --locked --test integration script_trust::",
            "cargo test -p apinata-core --locked --test integration trust_lock::",
            "cargo test -p apinata-core --locked --lib file_replace::",
            "cargo test -p apinata-core --locked --lib execute::tests::a_saved_body_waits_for_a_brief_holder",
            "cargo test -p apinata-core --locked --lib execute::tests::a_cancelled_save_",
            "cargo test -p apinata-core --locked --test integration file_replace::",
            "cargo test -p apinata-core --locked --lib folder_key::",
            "cargo test -p apinata-core --locked --test integration trust_keys::",
            "cargo test -p apinata-core --locked --lib mcp::",
            "cargo test -p apinata-core --locked --test integration mcp_consent::",
            "cargo test -p apinata-core --locked --test integration mcp_stdio::",
            "cargo test -p apinata-core --locked --test integration mcp_child::",
            "cargo test -p apinata-core --locked --lib system_trash::",
            "cargo test -p apinata-core --locked --test integration system_trash_windows::",
            "cargo test -p apinata-core --locked --test integration delete_link_check::",
            "cargo test -p apinata-core --locked --test integration delete_for_good::",
            "cargo test -p apinata-core --locked --lib collection::copied::",
            "cargo test -p apinata-core --locked --lib collection::paste::",
            "cargo test -p apinata-core --locked --test integration remove_copied::",
            "cargo test -p apinata-core --locked --lib info_text::",
            "cargo test -p apinata-core --locked --lib document::write_info_tests::",
            "cargo test -p apinata-core --locked --test integration edit_info::",
            "cargo test -p apinata-core --locked --test integration cut_siblings::",
            "cargo test -p apinata-core --locked --test integration import_place::",
            "cargo test -p apinata-core --locked --lib in_place::",
            "cargo test -p apinata-core --locked --lib collection::settings_name::",
            "cargo test -p apinata-core --locked --test integration in_place_names::",
            "cargo test -p apinata-core --locked --test integration in_place_tree::",
            "cargo test -p apinata-core --locked --test integration in_place_env::",
            "cargo test -p apinata-core --locked --test integration team_clash::",
            "cargo test -p apinata-core --locked --test integration team_rebase::",
            "cargo test -p apinata-core --locked --test integration rewritten_history::",
            "cargo test -p apinata-core --locked --test integration git_switch_stuck::",
            "cargo test -p apinata-core --locked --lib git::dotenv::",
            "cargo test -p apinata-core --locked --lib git::rebase::",
            "cargo test -p apinata-core --locked --lib git::settle::",
            "cargo test -p apinata-core --locked --lib git::twins::",
            "cargo test -p apinata-core --locked --lib git::team_tips::",
            "cargo test -p apinata-core --locked --lib env_ops::",
            "cargo test -p apinata-core --locked --lib keychain::tests::a_case_only_rename_keeps_the_secret_in_the_credential_manager -- --ignored"
        ]
    );
}

#[test]
fn the_credential_manager_step_names_a_test_that_exists() {
    // A filter that matches nothing passes, and `--ignored` skips a test without the attribute,
    // so a rename or a lost `#[ignore]` would quietly stop it from running.
    let ci = load("ci.yml");
    let named: Vec<String> = steps(&ci, "windows")
        .iter()
        .filter_map(|s| {
            let run = str_of(&s["run"]).trim().strip_suffix(" -- --ignored")?;
            Some(run.rsplit_once("keychain::tests::")?.1.to_owned())
        })
        .collect();
    assert_eq!(named.len(), 1, "{named:?}");
    let source = xtask::workspace_root().join("crates/apinata-core/src/keychain.rs");
    let source = std::fs::read_to_string(source).unwrap();
    let lines: Vec<&str> = source.lines().map(str::trim).collect();
    let header = format!("fn {}() {{", named[0]);
    let at = lines.iter().position(|line| *line == header);
    let at = at.expect("the test the step names is in keychain.rs");
    assert!(
        lines[at - 1].starts_with("#[ignore = \""),
        "{}",
        lines[at - 1]
    );
}

#[test]
fn advisories_run_on_dependency_changes_daily_and_on_demand() {
    // Not a required check: its path filter skips most pull requests.
    let wf = load("advisories.yml");
    let on = &wf["on"];
    let paths = [
        "**/Cargo.toml",
        "**/Cargo.lock",
        "deny.toml",
        "vendor/regress/UPSTREAM.toml",
        "vendor/gpui_platform_linux/UPSTREAM.toml",
        ".github/workflows/advisories.yml",
    ];
    assert_eq!(strs(&on["push"]["paths"]), paths);
    assert_eq!(strs(&on["pull_request"]["paths"]), paths);
    assert!(on["schedule"].as_sequence().is_some_and(|s| !s.is_empty()));
    assert!(on.get("workflow_dispatch").is_some());
    let deny = steps(&wf, "advisories")
        .into_iter()
        .find(|s| str_of(&s["uses"]).starts_with("EmbarkStudios/cargo-deny-action@"))
        .expect("a cargo-deny step");
    assert_eq!(str_of(&deny["with"]["command"]), "check advisories bans");
    assert_eq!(str_of(&deny["with"]["arguments"]), "--locked");

    // A failed cargo-deny must not hide what OSV says.
    let all = steps(&wf, "advisories");
    let osv = &all[step_running(&all, "api.osv.dev")];
    assert_eq!(str_of(&osv["if"]), "always()");
}

/// The crates the step asks OSV about.
#[cfg(unix)]
const VENDORED: [&str; 2] = ["regress", "gpui_platform_linux"];

/// Runs the step that asks OSV as a runner does, with a stand-in `curl` that prints `reply` and
/// exits with `code`. Returns whether it passed, what it printed and all it asked.
#[cfg(unix)]
fn ask_osv(reply: &str, code: i32) -> (bool, String, String) {
    let (passed, printed, sent) = ask_osv_from(&xtask::workspace_root(), "", reply, code);
    (passed, printed, sent.expect("the step never ran curl"))
}

/// `ask_osv` with `root` as the checkout, where a question without `about` gets "no advisories".
/// What it asked is `None` when it never ran `curl`.
#[cfg(unix)]
fn ask_osv_from(
    root: &std::path::Path,
    about: &str,
    reply: &str,
    code: i32,
) -> (bool, String, Option<String>) {
    use std::os::unix::fs::PermissionsExt;
    let all = steps(&load("advisories.yml"), "advisories");
    let step = &all[step_running(&all, "api.osv.dev")];
    let dir = tempfile::tempdir().unwrap();
    let (curl, script) = (dir.path().join("curl"), dir.path().join("step.sh"));
    let stand_in = r#"#!/bin/sh
printf '%s\n' "$@" >> "$SENT"
case "$*" in
  *"$ABOUT"*) printf '%s' "$REPLY"; exit "$CODE" ;;
esac
printf '{}'
"#;
    std::fs::write(&curl, stand_in).unwrap();
    std::fs::set_permissions(&curl, std::fs::Permissions::from_mode(0o755)).unwrap();
    std::fs::write(&script, str_of(&step["run"])).unwrap();
    let path = std::env::var("PATH").unwrap();
    let out = std::process::Command::new("bash")
        .arg("-e")
        .arg(&script)
        .env("PATH", format!("{}:{path}", dir.path().display()))
        .env("SENT", dir.path().join("sent"))
        .env("ABOUT", about)
        .env("REPLY", reply)
        .env("CODE", code.to_string())
        .current_dir(root)
        .output()
        .unwrap();
    let sent = std::fs::read_to_string(dir.path().join("sent")).ok();
    let printed = String::from_utf8(out.stdout).unwrap();
    (out.status.success(), printed, sent)
}

/// A checkout that holds only records, each of `names` with its text.
#[cfg(unix)]
fn records(names: &[(&str, &str)]) -> tempfile::TempDir {
    let root = tempfile::tempdir().unwrap();
    for (name, text) in names {
        let dir = root.path().join("vendor").join(name);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("UPSTREAM.toml"), text).unwrap();
    }
    root
}

#[cfg(unix)]
#[test]
fn the_vendored_crates_pass_only_when_osv_knows_no_advisory() {
    let (passed, printed, sent) = ask_osv("{}", 0);
    assert!(passed, "{printed}");
    assert_eq!(sent.lines().filter(|arg| *arg == "--fail").count(), 2);
    let versions = VENDORED.map(|name| {
        let record = xtask::workspace_root().join(format!("vendor/{name}/UPSTREAM.toml"));
        let text = std::fs::read_to_string(record).unwrap();
        let record: toml::Value = toml::from_str(&text).unwrap();
        record["version"].as_str().unwrap().to_owned()
    });
    for (name, version) in VENDORED.iter().zip(&versions) {
        let query = format!(
            r#"{{"version":"{version}","package":{{"name":"{name}","ecosystem":"crates.io"}}}}"#
        );
        assert!(sent.lines().any(|arg| arg == query), "{query}: {sent}");
    }

    let listed = r#"{"vulns":[{"id":"RUSTSEC-2099-0001"}]}"#;
    let more = r#"{"next_page_token":"x"}"#;
    // 22 is curl's exit code for an HTTP error, 6 for a host it cannot find.
    for (reply, code) in [
        (listed, 0),
        (more, 0),
        ("", 0),
        ("<html>", 0),
        ("{}", 22),
        ("", 6),
    ] {
        let (passed, printed, _) = ask_osv(reply, code);
        assert!(!passed, "passed on {reply:?} with exit code {code}");
        // One crate's trouble never hides the other's.
        for (name, version) in VENDORED.iter().zip(&versions) {
            let line = printed
                .lines()
                .find(|l| l.contains(&format!("{name} {version}")))
                .unwrap_or_else(|| panic!("{reply:?}, {name}: {printed}"));
            for part in ["::error::", "https://osv.dev/"] {
                assert!(line.contains(part), "{reply:?}: {line}");
            }
        }
    }
    assert!(ask_osv(listed, 0).1.contains("RUSTSEC-2099-0001"));
}

#[cfg(unix)]
#[test]
fn an_advisory_for_one_vendored_crate_fails_the_step() {
    let listed = r#"{"vulns":[{"id":"RUSTSEC-2099-0001"}]}"#;
    for name in VENDORED {
        let root = xtask::workspace_root();
        let (passed, printed, _) = ask_osv_from(&root, name, listed, 0);
        assert!(!passed, "{name}: {printed}");
        assert_eq!(printed.lines().count(), 1, "{name}: {printed}");
        assert!(printed.contains(&format!("crates.io {name} ")), "{printed}");
    }
}

#[cfg(unix)]
#[test]
fn a_record_without_a_version_fails_before_osv_is_asked() {
    // The stand-in would answer "no advisories", so only the version check can fail the step.
    for record in [
        None,
        Some(""),
        Some("version = \"\"\n"),
        Some("crate = \"regress\"\n"),
    ] {
        for missing in VENDORED {
            let others = VENDORED.iter().filter(|n| **n != missing);
            let mut names: Vec<_> = others.map(|n| (*n, "version = \"1\"\n")).collect();
            names.extend(record.map(|text| (missing, text)));
            let root = records(&names);
            let (passed, printed, sent) = ask_osv_from(root.path(), "", "{}", 0);
            assert!(!passed, "passed on the record {record:?} of {missing}");
            let asked = sent.unwrap_or_default();
            assert!(!asked.contains(missing), "asked OSV: {asked}");
            for part in ["::error::No version", missing, "https://osv.dev/"] {
                assert!(printed.contains(part), "{record:?}: {printed}");
            }
        }
    }
}

/// The `run` scripts of a job's steps, trimmed, in order.
fn runs(workflow: &Value, job: &str) -> Vec<String> {
    steps(workflow, job)
        .iter()
        .map(|s| str_of(&s["run"]).trim().to_owned())
        .filter(|r| !r.is_empty())
        .collect()
}

/// The `uses` of a job's steps without the pinned commit, in order.
fn actions(workflow: &Value, job: &str) -> Vec<String> {
    steps(workflow, job)
        .iter()
        .filter_map(|s| s["uses"].as_str())
        .map(|u| u.split('@').next().unwrap().to_owned())
        .collect()
}

#[test]
fn release_builds_a_static_cli_per_linux_arch_without_caches_or_secrets() {
    let rel = load("release.yml");
    let job = &rel["jobs"]["cli-static"];
    assert_eq!(str_of(&job["needs"]), "guard");
    assert!(job.get("if").is_none(), "dry runs build it too");
    let include = job["strategy"]["matrix"]["include"].as_sequence().unwrap();
    let legs: Vec<(&str, &str)> = include
        .iter()
        .map(|l| (str_of(&l["arch"]), str_of(&l["os"])))
        .collect();
    assert_eq!(
        legs,
        [("x86_64", "ubuntu-24.04"), ("aarch64", "ubuntu-24.04-arm")]
    );
    assert_eq!(str_of(&job["runs-on"]), "${{ matrix.os }}");
    assert!(job.get("permissions").is_none(), "reads only");
    assert!(job.get("environment").is_none());
    let all = runs(&rel, "cli-static").join("\n");
    assert!(all.contains("musl-tools"), "{all}");
    // musl-tools ships only `musl-gcc`; cc-rs would look for `<arch>-linux-musl-gcc`.
    let build = steps(&rel, "cli-static")
        .into_iter()
        .find(|s| str_of(&s["run"]).contains("cargo build"))
        .expect("a build step");
    for arch in ["x86_64", "aarch64"] {
        assert_eq!(
            str_of(&build["env"][format!("CC_{arch}_unknown_linux_musl").as_str()]),
            "musl-gcc",
            "{arch}"
        );
    }
    assert!(
        all.contains(
            "cargo build --release --locked -p apinata-cli --target \"$ARCH-unknown-linux-musl\""
        ),
        "{all}"
    );
    let text = yaml_serde::to_string(job).unwrap();
    assert!(!text.contains("secrets."), "cli-static holds no secrets");
    let upload = steps(&rel, "cli-static")
        .into_iter()
        .find(|s| str_of(&s["uses"]).starts_with("actions/upload-artifact@"))
        .expect("an upload");
    assert_eq!(
        str_of(&upload["with"]["name"]),
        "cli-static-${{ matrix.arch }}"
    );
    // The static CLI ships only inside the image, never as a release download.
    for (job, _) in rel["jobs"].as_mapping().unwrap() {
        if ["assemble", "sign", "draft"].contains(&str_of(job)) {
            let text = yaml_serde::to_string(&rel["jobs"][str_of(job)]).unwrap();
            assert!(!text.contains("cli-static"), "{job:?} ships the static CLI");
        }
    }
}

#[test]
fn the_image_job_builds_and_smokes_both_arches_on_every_run_without_pushing() {
    let rel = load("release.yml");
    let job = &rel["jobs"]["image"];
    assert_eq!(strs(&job["needs"]), ["guard", "cli-static"]);
    assert!(job.get("if").is_none(), "dry runs build the image too");
    assert_eq!(str_of(&job["runs-on"]), "ubuntu-24.04");
    assert!(job.get("permissions").is_none(), "reads only");
    assert!(job.get("environment").is_none());
    let text = yaml_serde::to_string(job).unwrap();
    assert!(!text.contains("secrets."), "image holds no secrets");
    let all = runs(&rel, "image");
    let at = |needle: &str| {
        all.iter()
            .position(|r| r.contains(needle))
            .unwrap_or_else(|| panic!("no step runs {needle:?}: {all:?}"))
    };
    let context = at("scripts/container.sh context");
    let build = at("scripts/container.sh build");
    let smoke = at("scripts/container.sh smoke");
    assert!(context < build && build < smoke, "{all:?}");
    assert!(all[context].contains("x86_64=") && all[context].contains("aarch64="));
    assert!(
        !all.iter().any(|r| r.contains("container.sh publish")),
        "{all:?}"
    );
    let upload = steps(&rel, "image")
        .into_iter()
        .find(|s| str_of(&s["uses"]).starts_with("actions/upload-artifact@"))
        .expect("the build context is handed to the publisher");
    assert_eq!(str_of(&upload["with"]["name"]), "image-context");
}

#[test]
fn the_image_is_published_only_on_tag_releases_and_attested_in_the_registry() {
    let rel = load("release.yml");
    let job = &rel["jobs"]["image-publish"];
    assert_eq!(str_of(&job["if"]), PUBLISH_GATE);
    assert_eq!(strs(&job["needs"]), ["guard", "sign", "image"]);
    let mut perms: Vec<(&str, &str)> = job["permissions"]
        .as_mapping()
        .unwrap()
        .iter()
        .map(|(k, v)| (str_of(k), str_of(v)))
        .collect();
    perms.sort();
    assert_eq!(
        perms,
        [
            ("attestations", "write"),
            ("contents", "read"),
            ("id-token", "write"),
            ("packages", "write")
        ]
    );
    // It rebuilds from the smoked context, so nothing is compiled beside the token.
    assert!(
        !actions(&rel, "image-publish").contains(&"dtolnay/rust-toolchain".to_owned()),
        "image-publish installs a toolchain"
    );
    let all = runs(&rel, "image-publish");
    assert!(
        all.iter().all(|r| !r.contains("cargo ")),
        "image-publish runs cargo: {all:?}"
    );
    let publish = steps(&rel, "image-publish")
        .into_iter()
        .find(|s| str_of(&s["run"]).contains("scripts/container.sh publish"))
        .expect("a publish step");
    assert_eq!(str_of(&publish["id"]), "publish");
    assert_eq!(
        str_of(&publish["env"]["REGISTRY_PASSWORD"]),
        "${{ github.token }}"
    );
    assert!(str_of(&publish["run"]).contains(">>\"$GITHUB_OUTPUT\""));
    let all = steps(&rel, "image-publish");
    let at = all
        .iter()
        .position(|s| str_of(&s["uses"]).starts_with("actions/attest@"))
        .expect("an attest step");
    let last = &all[at];
    assert_eq!(
        str_of(&last["uses"]),
        "actions/attest@1e69f48acb82d1966a394da916b4c1698aa569d6"
    );
    // The attest action reads only Docker's credential file, which the push's own login
    // does not write: a docker login just before it, token on stdin, and a logout after.
    let login = &all[at - 1];
    assert_eq!(
        str_of(&login["run"]).trim(),
        r#"printf '%s' "$REGISTRY_PASSWORD" | docker login ghcr.io --username "$REGISTRY_USER" --password-stdin"#
    );
    assert_eq!(
        str_of(&login["env"]["REGISTRY_PASSWORD"]),
        "${{ github.token }}"
    );
    assert_eq!(
        str_of(&login["env"]["REGISTRY_USER"]),
        "${{ github.actor }}"
    );
    assert_eq!(all.len(), at + 2, "only the logout follows the attestation");
    let logout = &all[at + 1];
    assert_eq!(str_of(&logout["if"]), "always()");
    assert_eq!(str_of(&logout["run"]).trim(), "docker logout ghcr.io");
    assert_eq!(
        str_of(&last["with"]["subject-name"]),
        "ghcr.io/phongguy/apinata"
    );
    assert_eq!(
        str_of(&last["with"]["subject-digest"]),
        "${{ steps.publish.outputs.digest }}"
    );
    assert_eq!(last["with"]["push-to-registry"], Value::Bool(true));
    // Storage records exist only for organization-owned repositories.
    assert_eq!(last["with"]["create-storage-record"], Value::Bool(false));
}

#[test]
fn ci_builds_and_smokes_the_container_image_on_every_change() {
    let ci = load("ci.yml");
    let job = &ci["jobs"]["container"];
    assert_eq!(str_of(&job["runs-on"]), "ubuntu-26.04");
    assert!(
        job.get("if").is_none(),
        "runs on every push and pull request"
    );
    assert!(job.get("permissions").is_none(), "reads only");
    let text = yaml_serde::to_string(job).unwrap();
    assert!(!text.contains("secrets."), "container holds no secrets");
    let all = runs(&ci, "container").join("\n");
    for piece in [
        "cargo build --release --locked -p apinata-cli --target x86_64-unknown-linux-musl",
        "scripts/container.sh context",
        "scripts/container.sh build",
        "scripts/container.sh smoke",
    ] {
        assert!(all.contains(piece), "missing {piece:?} in {all}");
    }
    assert!(!all.contains("container.sh publish"), "{all}");
    let build = steps(&ci, "container")
        .into_iter()
        .find(|s| str_of(&s["run"]).contains("cargo build"))
        .expect("a build step");
    assert_eq!(
        str_of(&build["env"]["CC_x86_64_unknown_linux_musl"]),
        "musl-gcc"
    );
}

#[test]
fn dependabot_bumps_the_containerfile_base_digest() {
    let text =
        std::fs::read_to_string(xtask::workspace_root().join(".github/dependabot.yml")).unwrap();
    let config: Value = yaml_serde::from_str(&text).unwrap();
    let docker = config["updates"]
        .as_sequence()
        .unwrap()
        .iter()
        .find(|u| str_of(&u["package-ecosystem"]) == "docker")
        .expect("a docker entry");
    assert_eq!(str_of(&docker["directory"]), "/");
    assert_eq!(str_of(&docker["schedule"]["interval"]), "monthly");
    let containerfile =
        std::fs::read_to_string(xtask::workspace_root().join("Containerfile")).unwrap();
    let base = containerfile
        .lines()
        .find(|l| l.starts_with("FROM ") && l.contains("distroless"))
        .expect("a distroless stage");
    assert!(
        base.contains("gcr.io/distroless/static-debian13:nonroot@sha256:"),
        "{base}"
    );
}

/// The CI job that builds with the oldest Rust the project promises.
const OLDEST_RUST: &str = "oldest-rust";

/// The version that job reads from the root manifest, as its later steps see it.
const OLDEST_RUST_VERSION: &str = "${{ steps.oldest.outputs.version }}";

/// The `rust-version` in the root manifest.
fn promised_rust() -> String {
    let text = std::fs::read_to_string(xtask::workspace_root().join("Cargo.toml")).unwrap();
    let manifest: toml::Value = toml::from_str(&text).unwrap();
    manifest["workspace"]["package"]["rust-version"]
        .as_str()
        .unwrap()
        .to_owned()
}

#[test]
fn ci_checks_the_workspace_with_the_oldest_rust_on_every_change() {
    let ci = load("ci.yml");
    let job = &ci["jobs"][OLDEST_RUST];
    assert!(job.is_mapping(), "ci.yml has no {OLDEST_RUST} job");
    // A check that may become required must report on every pull request.
    assert!(job.get("if").is_none(), "{OLDEST_RUST} runs always");
    assert!(job.get("continue-on-error").is_none());
    assert!(job.get("permissions").is_none(), "reads only");

    let all = steps(&ci, OLDEST_RUST);
    let read = all
        .iter()
        .position(|s| str_of(&s["id"]) == "oldest")
        .expect("a step that reads the version");
    let toolchain = all
        .iter()
        .position(|s| str_of(&s["uses"]).starts_with("dtolnay/rust-toolchain@"))
        .expect("a toolchain step");
    let check = step_running(&all, "cargo ");
    assert!(
        read < toolchain && toolchain < check,
        "read, install, check"
    );
    for step in &all {
        assert!(step.get("if").is_none(), "{:?} runs always", step["name"]);
        assert!(step.get("continue-on-error").is_none());
    }
    assert_eq!(
        str_of(&all[check]["run"]).trim(),
        "cargo check --workspace --all-targets --all-features --locked"
    );
    // The installed toolchain is named outright, so no default or override can stand in for it.
    assert_eq!(
        str_of(&all[check]["env"]["RUSTUP_TOOLCHAIN"]),
        OLDEST_RUST_VERSION
    );

    // A second copy of the version would keep checking the old one after the promise moves.
    let text = yaml_serde::to_string(job).unwrap();
    assert!(
        !text.contains(&promised_rust()),
        "{OLDEST_RUST} spells out the Rust version instead of reading Cargo.toml"
    );
}

/// Runs the step that reads the oldest Rust version in `root`, as a runner does. Returns whether
/// it passed and what it handed to later steps.
#[cfg(unix)]
fn read_oldest_rust(root: &std::path::Path) -> (bool, String) {
    let all = steps(&load("ci.yml"), OLDEST_RUST);
    let step = all
        .iter()
        .find(|s| str_of(&s["id"]) == "oldest")
        .expect("a step that reads the version");
    let dir = tempfile::tempdir().unwrap();
    let (script, output) = (dir.path().join("step.sh"), dir.path().join("output"));
    std::fs::write(&script, str_of(&step["run"])).unwrap();
    std::fs::write(&output, "").unwrap();
    let out = std::process::Command::new("bash")
        .arg("-e")
        .arg(&script)
        .env("GITHUB_OUTPUT", &output)
        .current_dir(root)
        .output()
        .unwrap();
    let handed_on = std::fs::read_to_string(&output).unwrap();
    (out.status.success(), handed_on)
}

#[cfg(unix)]
#[test]
fn the_oldest_rust_job_takes_its_version_from_the_root_manifest() {
    let (passed, handed_on) = read_oldest_rust(&xtask::workspace_root());
    assert!(passed);
    assert_eq!(handed_on, format!("version={}\n", promised_rust()));

    // Another manifest gives another version, and one without a usable version stops the job
    // rather than letting it install some default.
    let root = tempfile::tempdir().unwrap();
    for (line, want) in [
        ("rust-version = \"1.2.3\"", Some("version=1.2.3\n")),
        ("rust-version = \"stable\"", None),
        ("rust-version = \"\"", None),
        ("", None),
    ] {
        let manifest = format!("[workspace.package]\nedition = \"2024\"\n{line}\n");
        std::fs::write(root.path().join("Cargo.toml"), manifest).unwrap();
        let (passed, handed_on) = read_oldest_rust(root.path());
        assert_eq!(passed, want.is_some(), "{line:?}");
        assert_eq!(handed_on, want.unwrap_or(""), "{line:?}");
    }
}

#[test]
fn the_docs_name_the_oldest_rust_the_manifest_promises() {
    let promised = promised_rust();
    for name in ["README.md", "GUIDE.md", "CONTRIBUTING.md"] {
        let text = std::fs::read_to_string(xtask::workspace_root().join(name)).unwrap();
        let words: Vec<&str> = text.split_whitespace().collect();
        let named: Vec<&str> = words
            .windows(4)
            .filter(|w| w[0] == "Rust" && w[2] == "or" && w[3].starts_with("newer"))
            .map(|w| w[1])
            .collect();
        assert_eq!(
            named,
            [promised.as_str()],
            "{name}: Rust <version> or newer"
        );
    }
}
