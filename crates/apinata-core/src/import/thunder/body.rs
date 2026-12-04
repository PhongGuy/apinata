//! Request bodies, chosen by the body's `type`.

use super::model::{Body, lines, text};
use super::tree::{Scope, pairs};
use crate::edit::{BodySpec, FileEntry, MultipartField};
use crate::import::{DocumentError, NoteKind};

/// Checked paths come from the exporting machine and may not exist here.
const FILE_PATH: &str = "a file path from the exporting machine; check that it exists here";

/// The body of a request; a missing body or type `none` is no body.
pub(super) fn body(member: Option<Body>, scope: &mut Scope) -> Result<BodySpec, DocumentError> {
    let Some(b) = member else {
        return Ok(BodySpec::None);
    };
    scope.rest(b.rest, || "body.".to_owned())?;
    let kind = text(b.kind);
    let raw = |scope: &mut Scope, raw| scope.value(lines(raw), || "body.raw".to_owned());
    Ok(match kind.as_str() {
        "" | "none" => {
            if !lines(b.raw).is_empty() {
                let detail = "the body has no type and is not sent; not imported";
                scope.note("body.raw", NoteKind::Dropped, detail)?;
            }
            BodySpec::None
        }
        "json" => BodySpec::Json(raw(scope, b.raw)?),
        "xml" => BodySpec::Xml(raw(scope, b.raw)?),
        "text" => BodySpec::Text(raw(scope, b.raw)?),
        "formencoded" => BodySpec::FormUrlEncoded(pairs(b.form, "body.form", scope)?),
        "formdata" => {
            let mut fields: Vec<MultipartField> = pairs(b.form, "body.form", scope)?
                .into_iter()
                .map(|kv| {
                    let mut field = MultipartField::text(kv.name, kv.value);
                    field.enabled = kv.enabled;
                    field
                })
                .collect();
            for (i, kv) in pairs(b.files, "body.files", scope)?.into_iter().enumerate() {
                scope.note(&format!("body.files[{i}]"), NoteKind::NeedsInput, FILE_PATH)?;
                let mut field = MultipartField::files(kv.name, vec![kv.value]);
                field.enabled = kv.enabled;
                fields.push(field);
            }
            BodySpec::Multipart(fields)
        }
        "graphql" => {
            let (query, variables) = match b.graphql {
                Some(g) => {
                    scope.rest(g.rest, || "body.graphql.".to_owned())?;
                    (
                        scope.value(lines(g.query), || "body.graphql.query".to_owned())?,
                        scope.value(lines(g.variables), || "body.graphql.variables".to_owned())?,
                    )
                }
                None => (String::new(), String::new()),
            };
            BodySpec::Graphql { query, variables }
        }
        "binary" => {
            let path = scope.value(text(b.binary), || "body.binary".to_owned())?;
            scope.note("body.binary", NoteKind::NeedsInput, FILE_PATH)?;
            let mut file = FileEntry::new(path);
            file.selected = true;
            BodySpec::File(vec![file])
        }
        other => {
            let detail = format!("unknown body type `{other}`; imported as text");
            scope.note("body.type", NoteKind::Converted, detail)?;
            BodySpec::Text(raw(scope, b.raw)?)
        }
    })
}
