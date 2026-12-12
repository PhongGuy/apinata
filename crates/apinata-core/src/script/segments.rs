//! Reading a request's script segments for one phase from the collection, folder and request files.

use super::ScriptPhase;
use super::engine::Segment;
use crate::context::VarContext;
use crate::request::{RequestFile, RequestKind};

/// The phases `req`'s kind runs, in run order: gRPC's two call hooks and tests, MCP's
/// after-response and tests, or every other kind's pre-request, post-response and tests.
pub(crate) fn phases(req: &RequestFile) -> &'static [ScriptPhase] {
    match req.kind() {
        RequestKind::Grpc => &[
            ScriptPhase::BeforeCallStart,
            ScriptPhase::AfterCallEnd,
            ScriptPhase::Tests,
        ],
        RequestKind::Mcp => &[ScriptPhase::PostResponse, ScriptPhase::Tests],
        _ => &[
            ScriptPhase::PreRequest,
            ScriptPhase::PostResponse,
            ScriptPhase::Tests,
        ],
    }
}

/// The non-empty scripts of `phase` above and in `req`, in the order the phase runs them.
///
/// The pre-request phase always runs outermost first; the later two run innermost first unless
/// the collection's flow is `sequential`. A gRPC or MCP item reads only its own entries. A phase
/// outside [`phases`] of `req`, unknown script types and blank code are ignored.
pub(crate) fn segments(req: &RequestFile, ctx: &VarContext, phase: ScriptPhase) -> Vec<Segment> {
    if !phases(req).contains(&phase) {
        return Vec::new();
    }
    let kind = phase.script_type();
    let mut blocks = ctx.script_blocks(req);
    // A gRPC or MCP item inherits no scripts: keep only the request's own block, which comes
    // last.
    if matches!(req.kind(), RequestKind::Grpc | RequestKind::Mcp) {
        blocks = blocks.split_off(blocks.len().saturating_sub(1));
    }
    // Reverse whole levels, so two scripts of one level keep their written order.
    if phase != ScriptPhase::PreRequest && !ctx.sequential_flow() {
        blocks.reverse();
    }
    let mut out = Vec::new();
    for (level, block) in blocks {
        let Some(yaml_serde::Value::Sequence(items)) = block.and_then(|b| b.get("scripts")) else {
            continue;
        };
        for item in items {
            let is_kind = item.get("type").and_then(yaml_serde::Value::as_str) == Some(kind);
            let code = item.get("code").and_then(yaml_serde::Value::as_str);
            if let Some(code) = code.filter(|c| is_kind && !c.trim().is_empty()) {
                out.push(Segment {
                    level: level.clone(),
                    phase,
                    code: code.to_owned(),
                });
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Collection, ContextOptions};

    const ROOT: &str = "opencollection: \"1.0.0\"\ninfo:\n  name: t\nrequest:\n  scripts:\n    - type: tests\n      code: \"test('c', () => {})\"\n    - type: grpc:after-call-end\n      code: \"console.log('c')\"\n";
    const FOLDER: &str = "info:\n  name: f\n  type: folder\nrequest:\n  scripts:\n    - type: before-request\n      code: \"console.log('f')\"\n";
    const GRPC: &str = "info:\n  name: g\n  type: grpc\n  seq: 1\ngrpc:\n  url: \"grpc://127.0.0.1:1\"\n  method: /echo.Echo/Unary\nruntime:\n  scripts:\n    - type: grpc:before-call-start\n      code: \"console.log('start')\"\n    - type: grpc:after-call-end\n      code: \"console.log('end')\"\n    - type: tests\n      code: \"test('g', () => {})\"\n    - type: before-request\n      code: \"console.log('pre')\"\n    - type: grpc:before-message-send\n      code: \"console.log('msg')\"\n";
    const HTTP: &str = "info:\n  name: h\n  type: http\n  seq: 2\nhttp:\n  method: GET\n  url: \"http://127.0.0.1:1/\"\nruntime:\n  scripts:\n    - type: grpc:before-call-start\n      code: \"console.log('h')\"\n";

    fn open() -> (tempfile::TempDir, VarContext, RequestFile, RequestFile) {
        let dir = tempfile::TempDir::new().expect("tempdir");
        let files = [
            ("opencollection.yml", ROOT),
            ("f/folder.yml", FOLDER),
            ("f/g.yml", GRPC),
            ("f/h.yml", HTTP),
        ];
        for (rel, text) in files {
            let path = dir.path().join(rel);
            std::fs::create_dir_all(path.parent().expect("parent")).expect("mkdir");
            std::fs::write(path, text).expect("write");
        }
        let c = Collection::open(dir.path()).expect("opens");
        let ctx = VarContext::new(&c, ContextOptions::new()).expect("context");
        let g = RequestFile::load(dir.path().join("f/g.yml")).expect("g");
        let h = RequestFile::load(dir.path().join("f/h.yml")).expect("h");
        (dir, ctx, g, h)
    }

    fn found(req: &RequestFile, ctx: &VarContext, phase: ScriptPhase) -> Vec<(String, String)> {
        segments(req, ctx, phase)
            .into_iter()
            .map(|s| (s.level, s.code))
            .collect()
    }

    fn codes(req: &RequestFile, ctx: &VarContext, phase: ScriptPhase) -> Vec<String> {
        found(req, ctx, phase)
            .into_iter()
            .map(|(_, code)| code)
            .collect()
    }

    fn own(code: &str) -> Vec<(String, String)> {
        vec![("request".to_owned(), code.to_owned())]
    }

    #[test]
    fn a_grpc_item_runs_only_its_own_hook_and_tests_entries() {
        let (_dir, ctx, g, _) = open();
        assert_eq!(
            found(&g, &ctx, ScriptPhase::BeforeCallStart),
            own("console.log('start')")
        );
        assert_eq!(
            found(&g, &ctx, ScriptPhase::AfterCallEnd),
            own("console.log('end')")
        );
        assert_eq!(
            found(&g, &ctx, ScriptPhase::Tests),
            own("test('g', () => {})")
        );
        assert!(found(&g, &ctx, ScriptPhase::PreRequest).is_empty());
        assert!(found(&g, &ctx, ScriptPhase::PostResponse).is_empty());
    }

    #[test]
    fn an_http_item_keeps_its_inherited_scripts_and_never_runs_a_hook() {
        let (_dir, ctx, _, h) = open();
        assert!(found(&h, &ctx, ScriptPhase::BeforeCallStart).is_empty());
        assert!(found(&h, &ctx, ScriptPhase::AfterCallEnd).is_empty());
        assert_eq!(
            codes(&h, &ctx, ScriptPhase::PreRequest),
            ["console.log('f')"]
        );
        assert_eq!(codes(&h, &ctx, ScriptPhase::Tests), ["test('c', () => {})"]);
    }

    #[test]
    fn each_kind_lists_its_own_phases_in_run_order() {
        let (_dir, _ctx, g, h) = open();
        let grpc = [
            ScriptPhase::BeforeCallStart,
            ScriptPhase::AfterCallEnd,
            ScriptPhase::Tests,
        ];
        let http = [
            ScriptPhase::PreRequest,
            ScriptPhase::PostResponse,
            ScriptPhase::Tests,
        ];
        assert_eq!(phases(&g), grpc);
        assert_eq!(phases(&h), http);
    }

    #[test]
    fn an_mcp_item_runs_after_response_and_tests_and_reads_only_its_own() {
        let (dir, ctx, _, _) = open();
        let text = "info:\n  name: m\n  type: mcp\n  seq: 3\nmcp:\n  transport: http\n  url: \"http://127.0.0.1:1/mcp\"\nruntime:\n  scripts:\n    - type: before-request\n      code: \"console.log('pre')\"\n    - type: after-response\n      code: \"console.log('post')\"\n    - type: tests\n      code: \"test('m', () => {})\"\n";
        std::fs::write(dir.path().join("f/m.yml"), text).expect("write");
        let m = RequestFile::load(dir.path().join("f/m.yml")).expect("m");
        assert_eq!(phases(&m), [ScriptPhase::PostResponse, ScriptPhase::Tests]);
        assert_eq!(
            found(&m, &ctx, ScriptPhase::PostResponse),
            own("console.log('post')")
        );
        assert_eq!(
            found(&m, &ctx, ScriptPhase::Tests),
            own("test('m', () => {})")
        );
        assert!(found(&m, &ctx, ScriptPhase::PreRequest).is_empty());
    }
}
