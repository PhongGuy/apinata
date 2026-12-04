//! Thunder Client environment exports and git-sync environment files.

use apinata_core::import::{EnvironmentFormat, ImportedEnvironment, parse_environments};
use apinata_core::{EnvVariable, VarValue};
use serde_json::{Value, json};

fn one(input: Value) -> ImportedEnvironment {
    let bytes = serde_json::to_vec(&input).expect("serialise");
    let mut envs = parse_environments(None, &bytes).expect("parses");
    assert_eq!(envs.len(), 1);
    envs.remove(0)
}

fn plain(name: &str, value: &str) -> EnvVariable {
    EnvVariable::new(name, VarValue::Text(value.into()))
}

fn secret(name: &str, value: &str) -> EnvVariable {
    let mut v = plain(name, value);
    v.secret = true;
    v
}

fn notes(env: &ImportedEnvironment) -> Vec<String> {
    env.notes
        .iter()
        .map(|n| format!("{:?} {}: {}", n.kind, n.source, n.detail))
        .collect()
}

#[test]
fn an_export_brings_its_variables_and_secrets() {
    let env = one(json!({
        "clientName": "Thunder Client", "environmentId": "e", "environmentName": "Staging",
        "dateExported": "2025-03-02T10:20:00.000Z", "version": "1.2", "ref": "x",
        "variables": [
            {"name": "baseUrl", "value": "https://staging.test"},
            {"name": "apiKey", "value": "s3cr3t", "secret": true},
            {"name": "id", "value": "{{#guid}}"},
            {"name": "", "value": "lost"}
        ]
    }));
    assert_eq!(env.name, "Staging");
    assert_eq!(
        env.variables,
        [
            plain("baseUrl", "https://staging.test"),
            secret("apiKey", "s3cr3t"),
            plain("id", "{{$guid}}")
        ]
    );
    let n = notes(&env);
    assert!(
        n.iter().any(|n| n.starts_with("Dropped variables[3]")),
        "{n:#?}"
    );
}

#[test]
fn a_git_sync_file_reads_its_data_and_flags() {
    let env = one(json!({
        "_id": "7125", "name": "(Global Env)", "default": true, "global": true, "local": true,
        "sortNum": -2, "created": "2022-11-18T03:07:15.325Z", "modified": "2022-11-18T03:30:59.496Z",
        "data": [
            {"name": "color", "value": "F4cuC3C1bmjrhpbG0uDj8A", "secret": true, "encrypted": true},
            {"name": "host", "value": "http://h"}
        ],
        "envFile": "..\\server\\.env"
    }));
    assert_eq!(env.name, "(Global Env)");
    assert_eq!(
        env.variables,
        [secret("color", ""), plain("host", "http://h")]
    );
    let n = notes(&env);
    for (start, words) in [
        ("NeedsInput data[0]", "encrypted by Thunder Client"),
        ("Converted global", "import it as a global environment"),
        ("Dropped envFile", ".env"),
    ] {
        assert!(
            n.iter().any(|n| n.starts_with(start) && n.contains(words)),
            "{start}: {n:#?}"
        );
    }
    assert!(n.iter().all(|n| !n.contains("default")), "{n:#?}");
}

#[test]
fn a_malformed_environment_is_refused() {
    let input = br#"{"clientName":"Thunder Client","environmentName":"e","variables":{}}"#;
    let e = parse_environments(Some(EnvironmentFormat::Thunder), input).unwrap_err();
    assert!(e.to_string().starts_with("Thunder Client: "), "{e}");
}
