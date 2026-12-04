//! Thunder Client environment exports and git-sync environment files.

use super::model::{Text, text};
use super::template::rewrite;
use crate::import::budget::Budget;
use crate::import::{DocumentError, ImportNote, ImportedEnvironment, NoteKind};
use crate::{EnvVariable, VarValue};
use serde::Deserialize;
use serde::de::IgnoredAny;
use serde_json::{Map, Value};

/// An export keeps its variables in `variables`, a git-sync file in `data`.
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Environment {
    environment_name: Option<Text>,
    name: Option<Text>,
    variables: Option<Vec<Value>>,
    data: Option<Vec<Value>>,
    global: Option<bool>,
    local: Option<bool>,
    env_file: Option<Text>,
    #[serde(rename = "clientName")]
    _client_name: Option<IgnoredAny>,
    #[serde(rename = "client")]
    _client: Option<IgnoredAny>,
    #[serde(rename = "environmentId")]
    _environment_id: Option<IgnoredAny>,
    #[serde(rename = "_id")]
    _id: Option<IgnoredAny>,
    #[serde(rename = "dateExported")]
    _date_exported: Option<IgnoredAny>,
    #[serde(rename = "version")]
    _version: Option<IgnoredAny>,
    #[serde(rename = "ref")]
    _ref: Option<IgnoredAny>,
    #[serde(rename = "default")]
    _default: Option<IgnoredAny>,
    #[serde(rename = "sortNum")]
    _sort_num: Option<IgnoredAny>,
    #[serde(rename = "created")]
    _created: Option<IgnoredAny>,
    #[serde(rename = "modified")]
    _modified: Option<IgnoredAny>,
    #[serde(flatten)]
    rest: Map<String, Value>,
}

#[derive(Deserialize)]
struct Entry {
    name: Option<Text>,
    value: Option<Text>,
    secret: Option<bool>,
    encrypted: Option<bool>,
    #[serde(flatten)]
    rest: Map<String, Value>,
}

/// The one environment of an export or git-sync file.
pub(super) fn environment(
    value: Value,
    budget: &mut Budget,
) -> Result<ImportedEnvironment, DocumentError> {
    let env = Environment::deserialize(value).map_err(|e| DocumentError::Invalid {
        message: format!("not a Thunder Client environment: {e}"),
    })?;
    budget.entry()?;
    let mut notes = Vec::new();
    for key in env.rest.keys() {
        push(
            &mut notes,
            budget,
            key.clone(),
            NoteKind::Dropped,
            "not imported",
        )?;
    }
    // A global or local environment applies to every collection there; here it would only
    // apply to the one it is added to.
    for (flag, set) in [("global", env.global), ("local", env.local)] {
        if set == Some(true) {
            let detail = "Thunder Client applies it to every collection; import it as a global \
                          environment to do the same";
            push(
                &mut notes,
                budget,
                flag.to_owned(),
                NoteKind::Converted,
                detail,
            )?;
            break;
        }
    }
    if !text(env.env_file).trim().is_empty() {
        let detail = "the linked .env file is not read; add its values yourself";
        push(
            &mut notes,
            budget,
            "envFile".to_owned(),
            NoteKind::Dropped,
            detail,
        )?;
    }

    let (member, list) = match (env.variables, env.data) {
        (Some(list), _) => ("variables", list),
        (None, Some(list)) => ("data", list),
        (None, None) => ("variables", Vec::new()),
    };
    let mut variables = Vec::new();
    let mut sources = Vec::new();
    for (j, raw) in list.into_iter().enumerate() {
        let source = format!("{member}[{j}]");
        let entry = match Entry::deserialize(raw) {
            Ok(entry) => entry,
            Err(e) => {
                push(
                    &mut notes,
                    budget,
                    source,
                    NoteKind::Dropped,
                    &e.to_string(),
                )?;
                continue;
            }
        };
        let name = text(entry.name);
        if name.is_empty() {
            push(
                &mut notes,
                budget,
                source,
                NoteKind::Dropped,
                "the variable has no name; not imported",
            )?;
            continue;
        }
        budget.entry()?;
        for key in entry.rest.keys() {
            push(
                &mut notes,
                budget,
                format!("{source}.{key}"),
                NoteKind::Dropped,
                "not imported",
            )?;
        }
        let value = if entry.encrypted == Some(true) {
            let detail = "the value is encrypted by Thunder Client; enter its value";
            push(
                &mut notes,
                budget,
                source.clone(),
                NoteKind::NeedsInput,
                detail,
            )?;
            String::new()
        } else {
            let (value, unmapped) = rewrite(&text(entry.value));
            if !unmapped.is_empty() {
                let detail = format!(
                    "uses {}, which have no counterpart; give each a value",
                    unmapped.join(", ")
                );
                push(
                    &mut notes,
                    budget,
                    source.clone(),
                    NoteKind::NeedsInput,
                    &detail,
                )?;
            }
            value
        };
        let mut variable = EnvVariable::new(name, VarValue::Text(value));
        variable.secret = entry.secret == Some(true) || entry.encrypted == Some(true);
        variables.push(variable);
        sources.push(source);
    }
    let name = [env.environment_name, env.name]
        .into_iter()
        .flatten()
        .map(|n| n.0)
        .find(|n| !n.is_empty())
        .unwrap_or_else(|| "Untitled".to_owned());
    Ok(ImportedEnvironment {
        name,
        variables,
        notes,
        sources,
    })
}

/// Push a note sourced `source`, charged against the budget.
fn push(
    notes: &mut Vec<ImportNote>,
    budget: &mut Budget,
    source: String,
    kind: NoteKind,
    detail: &str,
) -> Result<(), DocumentError> {
    notes.push(budget.note_from(&[&source], kind, detail)?);
    Ok(())
}
