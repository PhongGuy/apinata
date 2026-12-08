//! Reading the selected resource and getting the selected prompt on an open tab: blocks,
//! argument drafts, required and undefined arguments, and the one in-flight slot.

use crate::mcp_connect::{Live, connect, live, phase, wait_open};
use crate::support::*;

use apinata_app::mcp_model::{McpCallOutcome, McpListing, McpPhase, McpSubject};
use apinata_app::mcp_result::{ResultBlock, prompt_blocks};
use apinata_core::{
    McpContent, McpEventKind, McpPromptMessage, McpPromptResult, McpRole, derived_secrets,
};
use gpui_kit::TestAppContext;

fn opened(cx: &mut TestAppContext) -> Live {
    let l = live(cx);
    connect(cx, &l);
    wait_open(cx, &l);
    wait_real(cx, |cx| {
        l.model.read_with(cx, |m, _| {
            matches!(m.resources(), McpListing::Listed(_))
                && matches!(m.prompts(), McpListing::Listed(_))
        })
    });
    l
}

fn outcome(cx: &mut TestAppContext, l: &Live) -> McpCallOutcome {
    wait_real(cx, |cx| {
        l.model
            .read_with(cx, |m, _| m.last_call().is_some() && !m.is_calling())
    });
    l.model
        .read_with(cx, |m, _| m.last_call().cloned())
        .expect("an outcome")
}

fn get(cx: &mut TestAppContext, l: &Live) -> bool {
    let root = l.root.clone();
    l.model
        .update(cx, |m, cx| m.get_prompt(&root, ip("tools.yml"), cx))
}

fn sent(cx: &mut TestAppContext, l: &Live, method: &str) -> usize {
    let kind = McpEventKind::Sent {
        method: Some(method.into()),
    };
    l.model.read_with(cx, |m, _| {
        m.log().events().filter(|e| e.kind == kind).count()
    })
}

#[gpui_kit::test]
fn read_shows_the_selected_resource_as_blocks(cx: &mut TestAppContext) {
    let l = opened(cx);
    assert!(l.model.update(cx, |m, cx| m.read_resource(cx)));
    assert_eq!(
        outcome(cx, &l),
        McpCallOutcome::Done {
            subject: McpSubject::Resource("file:///readme.md".into()),
            is_error: false,
            blocks: vec![ResultBlock {
                label: "Resource file:///readme.md".into(),
                body: "# Readme".into()
            }],
        }
    );
}

#[gpui_kit::test]
fn get_sends_the_drafts_and_shows_the_description_and_messages(cx: &mut TestAppContext) {
    let l = opened(cx);
    l.model.update(cx, |m, cx| {
        m.set_prompt_arg("summarise", "topic", "rust".into(), cx)
    });
    assert_eq!(
        l.model
            .read_with(cx, |m, _| m.prompt_arg("summarise", "topic")),
        "rust"
    );
    assert!(get(cx, &l));
    let McpCallOutcome::Done {
        subject, blocks, ..
    } = outcome(cx, &l)
    else {
        panic!("a prompt result");
    };
    assert_eq!(subject, McpSubject::Prompt("summarise".into()));
    let labels: Vec<_> = blocks.iter().map(|b| b.label.as_str()).collect();
    // A blank optional `style` is left out, so the fixture adds no Assistant message.
    assert_eq!(labels, ["Description", "User · Text"]);
    assert_eq!(blocks[1].body, "Summarise rust");
}

#[gpui_kit::test]
fn a_blank_required_argument_sends_nothing(cx: &mut TestAppContext) {
    let l = opened(cx);
    l.model.update(cx, |m, cx| {
        m.set_prompt_arg("summarise", "topic", "  ".into(), cx)
    });
    assert!(get(cx, &l));
    let McpCallOutcome::Failed { subject, message } = outcome(cx, &l) else {
        panic!("refused");
    };
    assert_eq!(subject, McpSubject::Prompt("summarise".into()));
    assert_eq!(message, "topic is required");
    assert_eq!(sent(cx, &l, "prompts/get"), 0);
    assert_eq!(phase(cx, &l.model), McpPhase::Open);
}

#[gpui_kit::test]
fn an_undefined_variable_in_an_argument_sends_nothing(cx: &mut TestAppContext) {
    let l = opened(cx);
    l.model.update(cx, |m, cx| {
        m.set_prompt_arg("summarise", "topic", "{{nope}}".into(), cx)
    });
    assert!(get(cx, &l));
    let McpCallOutcome::Failed { message, .. } = outcome(cx, &l) else {
        panic!("refused");
    };
    assert!(message.contains("nope"), "{message}");
    assert_eq!(sent(cx, &l, "prompts/get"), 0);
}

#[gpui_kit::test]
fn call_read_and_get_share_one_slot(cx: &mut TestAppContext) {
    let l = opened(cx);
    let root = l.root.clone();
    l.model.update(cx, |m, cx| m.select_tool("slow", cx));
    assert!(
        l.model
            .update(cx, |m, cx| m.call(&root, ip("tools.yml"), cx))
    );
    assert!(!l.model.update(cx, |m, cx| m.read_resource(cx)));
    l.model.update(cx, |m, cx| {
        m.set_prompt_arg("summarise", "topic", "x".into(), cx)
    });
    assert!(!get(cx, &l));
    outcome(cx, &l);
    assert!(l.model.update(cx, |m, cx| m.read_resource(cx)));
}

#[gpui_kit::test]
fn nothing_runs_without_an_open_session(cx: &mut TestAppContext) {
    let l = live(cx);
    assert!(!l.model.update(cx, |m, cx| m.read_resource(cx)));
    assert!(!get(cx, &l));
}

#[test]
fn prompt_blocks_label_each_message_by_role_and_mask_secrets() {
    let result = McpPromptResult::new(
        Some("About s3cret".into()),
        vec![
            McpPromptMessage::new(
                McpRole::User,
                McpContent::Text {
                    text: "hi s3cret".into(),
                },
            ),
            McpPromptMessage::new(
                McpRole::Assistant,
                McpContent::Text {
                    text: "{\"a\": 1}".into(),
                },
            ),
        ],
    );
    let blocks = prompt_blocks(&result, &derived_secrets(&["s3cret".to_owned()]));
    let labels: Vec<_> = blocks.iter().map(|b| b.label.as_str()).collect();
    assert_eq!(labels, ["Description", "User · Text", "Assistant · JSON"]);
    assert!(
        blocks.iter().all(|b| !b.body.contains("s3cret")),
        "{blocks:?}"
    );
}
