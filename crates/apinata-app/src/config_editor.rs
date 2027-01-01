//! The settings editor of a folder or the collection: the collection's overview, headers, auth,
//! vars, script, tests and docs, plus the collection's AI access hosts, network settings and
//! script trust.

use crate::ui::PushToast as _;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use apinata_core::{AuthSpec, ItemPath, KeyValue, PostResponseVar, ScriptPhase, Variable};
use gpui_kit::component::button::Button;
use gpui_kit::component::menu::DropdownMenu as _;
use gpui_kit::component::text::TextView;
use gpui_kit::component::{ActiveTheme as _, h_flex, v_flex};
use gpui_kit::prelude::*;
use gpui_kit::{
    AnyElement, AnyView, App, Entity, EntityId, FocusHandle, Focusable, Role, ScrollHandle,
    SharedString, Subscription, TestSupportExt, Window, actions, div,
};

use crate::app::AppState;
use crate::auth_section::{AuthMode, AuthScope, AuthSection};
use crate::banner::{self, Banner, Choice};
use crate::command::{Command, Edit, Field, Notice, NoticeKind, Target};
use crate::contract_answers::{AnswerRemoved, ContractAnswersView};
use crate::contract_load;
use crate::contract_section::{ContractRefetch, ContractSection};
use crate::edit_history::EditHistory;
use crate::edit_track::{self, LoadStamps, same_value};
use crate::export::ExportFormat;
use crate::kv_table::{
    self, KvColumns, KvEvent, KvRow, KvTable, header_rows, headers_from, post_response_block,
    post_response_rows, post_response_vars_from, var_rows, vars_from, vars_heading,
};
use crate::mock_server::MockState;
use crate::network_section::NetworkSection;
use crate::presets_section::PresetsSection;
use crate::protobuf_section::ProtobufSection;
use crate::request_editor::{AUTH_TYPING, RedoEdit, UndoEdit, load_auth, refresh_token_panel};
use crate::script_section::{ScriptSection, SnippetChosen};
use crate::script_settings::ScriptSettingsView;
use crate::scroll_follow::FocusFollow;
use crate::section::SectionEdit;
use crate::settings_section::DocsSection;
use crate::snapshot::{ConfigView, Content};
use crate::style;
use crate::tag_input::{TagField, TagsChanged};
use crate::token_panel::{Locate, TokenPanel};
use crate::trusted_hosts::TrustedHostsView;
use crate::ui;
use crate::ui::SolidRing as _;
use crate::workspace::{Workspace, WorkspaceEvent};

actions!(
    apinata,
    [
        /// Saves the folder's or collection's settings to its file.
        SaveConfig
    ]
);

/// Whose settings an editor shows.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
#[allow(missing_docs)]
pub enum ConfigTarget {
    Folder(ItemPath),
    Collection,
}

impl ConfigTarget {
    /// The command target of the settings file.
    pub fn target(&self) -> Target {
        match self {
            ConfigTarget::Folder(path) => Target::Folder(path.clone()),
            ConfigTarget::Collection => Target::Collection,
        }
    }
}

/// A part of the settings the editor shows, in Bruno's order.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[allow(missing_docs)]
pub enum ConfigSection {
    Overview,
    Headers,
    Auth,
    Vars,
    Script,
    Tests,
    Docs,
    Tags,
    Hosts,
    Network,
    Presets,
    Protobuf,
    Contract,
    Scripts,
}

impl ConfigSection {
    // The sections every folder and collection has; `Hosts`, `Network` and `Scripts` follow
    // for the collection.
    const ALL: [ConfigSection; 6] = [
        ConfigSection::Headers,
        ConfigSection::Auth,
        ConfigSection::Vars,
        ConfigSection::Script,
        ConfigSection::Tests,
        ConfigSection::Docs,
    ];

    /// The section's tab label.
    pub fn label(self) -> &'static str {
        match self {
            ConfigSection::Overview => "Overview",
            ConfigSection::Headers => "Headers",
            ConfigSection::Auth => "Auth",
            ConfigSection::Vars => "Vars",
            ConfigSection::Script => "Script",
            ConfigSection::Tests => "Tests",
            ConfigSection::Docs => "Docs",
            ConfigSection::Tags => "Tags",
            ConfigSection::Hosts => "AI access",
            ConfigSection::Network => "Network",
            ConfigSection::Presets => "Presets",
            ConfigSection::Protobuf => "Protobuf",
            ConfigSection::Contract => "Contract",
            ConfigSection::Scripts => "Script trust",
        }
    }
}

/// Edits the settings of a folder or the collection through the workspace; each section
/// follows the snapshots only while it has no edit in flight, as the request editor does.
pub struct ConfigEditor {
    workspace: Entity<Workspace>,
    compare: Option<Entity<crate::compare_dialog::CompareDialog>>,
    root: PathBuf,
    target: ConfigTarget,
    headers: Entity<KvTable>,
    vars: Entity<KvTable>,
    post_response: Entity<KvTable>,
    auth: Entity<AuthSection>,
    docs: Entity<DocsSection>,
    tags: Option<Entity<TagField>>,
    script: Entity<ScriptSection>,
    tests_script: Entity<ScriptSection>,
    hosts: Option<Entity<TrustedHostsView>>,
    network: Option<Entity<NetworkSection>>,
    presets: Option<Entity<PresetsSection>>,
    protobuf: Option<Entity<ProtobufSection>>,
    contract: Option<Entity<ContractSection>>,
    scripts: Option<Entity<ScriptSettingsView>>,
    header_base: Vec<KeyValue>,
    var_base: Vec<Variable>,
    post_response_base: Vec<PostResponseVar>,
    section: ConfigSection,
    sent: HashMap<u64, ConfigSection>,
    // The snapshots each field's controls loaded; its edits are built from that content.
    loaded: LoadStamps<Field>,
    // Set while a table change is sent whose rows the table no longer shows.
    lagging: bool,
    history: EditHistory,
    // The dirty flag and reload stamp the last refresh saw; a save or a reload ends typing runs.
    checkpoint: Option<(bool, u64)>,
    focus: FocusHandle,
    // The section strip's scroll, reveal and fades: a narrow tab scrolls the strip and lists
    // every section in a menu, as the request editor's strip does.
    section_scroll: ScrollHandle,
    // The section body's scroll, which brings a focused followed control into view.
    body_scroll: ScrollHandle,
    follow: FocusFollow,
    section_reveal: ui::Reveal,
    section_fades: ui::StripFades,
    _subs: Vec<Subscription>,
}

/// The name a settings page and its tab give `target`: the folder's or collection's name,
/// else its directory's.
pub(crate) fn target_name(content: Option<&Content>, root: &Path, target: &ConfigTarget) -> String {
    match target {
        ConfigTarget::Folder(path) => (content.and_then(|c| c.folders.get(path)))
            .and_then(|v| v.name.clone())
            .unwrap_or_else(|| path.file_name().to_owned()),
        ConfigTarget::Collection => {
            let name = content.and_then(|c| c.collection.name.as_deref());
            crate::workspace::label_or_dir(name, root).to_string()
        }
    }
}

impl ConfigEditor {
    /// An editor for the settings of `target` in the collection at `root`.
    pub fn new(
        workspace: Entity<Workspace>,
        root: PathBuf,
        target: ConfigTarget,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let root = std::path::absolute(&root).unwrap_or(root);
        let headers = cx.new(|cx| {
            let mut t = KvTable::new(window, cx);
            t.set_columns(KvColumns::DESCRIBED, cx);
            t.set_header_hints(true);
            t
        });
        let vars = cx.new(|cx| {
            let mut t = KvTable::new(window, cx);
            kv_table::name_vars(&mut t, window, cx);
            t
        });
        let post_response = cx.new(|cx| {
            let mut t = KvTable::new(window, cx);
            t.set_placeholders("Name", kv_table::POST_RESPONSE_PLACEHOLDER, window, cx);
            t.set_headings(kv_table::VAR_HEADINGS.0, kv_table::VAR_HEADINGS.1, cx);
            t
        });
        let scope = match target {
            ConfigTarget::Collection => AuthScope::Collection,
            ConfigTarget::Folder(_) => AuthScope::Folder,
        };
        let auth = cx.new(|cx| {
            let mut a = AuthSection::new(window, cx);
            a.set_scope(scope, cx);
            a
        });
        let docs = cx.new(|cx| DocsSection::new(window, cx));
        // The collection file carries no tags: only a folder's `info.tags` filter a run.
        let tags = matches!(target, ConfigTarget::Folder(_))
            .then(|| cx.new(|cx| TagField::new(window, cx)));
        let script = cx.new(|cx| {
            ScriptSection::new(
                &[ScriptPhase::PreRequest, ScriptPhase::PostResponse],
                window,
                cx,
            )
        });
        let tests_script = cx.new(|cx| ScriptSection::new(&[ScriptPhase::Tests], window, cx));
        // Only an OAuth 2.0 auth has a token to read; the weak handle avoids a cycle.
        let locate: Locate = {
            let (root, target, auth) = (root.clone(), target.target(), auth.downgrade());
            Box::new(move |cx| {
                let shown = auth.upgrade()?.read(cx).mode();
                (shown == Some(AuthMode::OAuth2)).then(|| (root.clone(), target.clone()))
            })
        };
        let panel = cx.new(|cx| TokenPanel::new(workspace.clone(), locate, cx));
        let me = cx.weak_entity();
        panel.update(cx, |p, _| {
            p.set_commit(std::rc::Rc::new(move |cx| {
                let _ = me.update(cx, |e, cx| e.commit_pending_secret(cx));
            }))
        });
        let oauth2 = auth.read(cx).oauth2().clone();
        let follow = FocusFollow::default();
        oauth2.update(cx, |o, cx| {
            o.set_token_panel(Some(panel), cx);
            o.set_follow(follow.clone());
        });
        // Bruno's collection auth has nothing to inherit from, so it is not offered there.
        if target == ConfigTarget::Collection {
            let modes: Vec<AuthMode> = AuthMode::ALL
                .into_iter()
                .filter(|m| *m != AuthMode::Inherit)
                .collect();
            auth.update(cx, |a, cx| a.set_modes(&modes, window, cx));
        }
        // The trust file is per user and keyed by collection, so only the collection's
        // settings show it, and only once the app has its approvals.
        let trust_file = cx
            .try_global::<AppState>()
            .map(|s| s.approvals.read(cx).trust_file().to_path_buf());
        let hosts = trust_file
            .filter(|_| target == ConfigTarget::Collection)
            .map(|file| {
                let root = root.clone();
                cx.new(|cx| TrustedHostsView::new(file, root, window, cx))
            });
        let script_trust = cx
            .try_global::<AppState>()
            .and_then(|s| s.approvals.read(cx).script_trust().map(Path::to_path_buf));
        let scripts = script_trust
            .clone()
            .filter(|_| target == ConfigTarget::Collection)
            .map(|file| {
                let root = root.clone();
                cx.new(|cx| ScriptSettingsView::new(file, root, cx))
            });
        let network = (target == ConfigTarget::Collection).then(|| {
            let root = root.clone();
            cx.new(|cx| NetworkSection::new(root, window, cx))
        });
        let presets = (target == ConfigTarget::Collection)
            .then(|| cx.new(|cx| PresetsSection::new(window, cx)));
        let protobuf = (target == ConfigTarget::Collection).then(|| {
            let root = root.clone();
            cx.new(|cx| ProtobufSection::new(root, window, cx))
        });
        let contract = (target == ConfigTarget::Collection)
            .then(|| cx.new(|cx| ContractSection::new(window, cx)));
        let answers = contract.as_ref().zip(script_trust).map(|(section, file)| {
            let root = root.clone();
            let answers = cx.new(|cx| ContractAnswersView::new(file, root, cx));
            section.update(cx, |s, cx| s.set_answers(answers.clone(), cx));
            answers
        });
        let mut subs = vec![
            cx.observe_in(&workspace, window, |this, _, window, cx| {
                this.refresh(window, cx)
            }),
            cx.subscribe_in(
                &workspace,
                window,
                |this, _, event, window, cx| match event {
                    WorkspaceEvent::Notices { root, notices, .. } => {
                        this.mark_refused(root, notices, cx)
                    }
                    WorkspaceEvent::Delivered { root, acked, .. } => this.delivered(root, *acked),
                    WorkspaceEvent::Reverted { root, target } => {
                        this.reverted(root, target, window, cx)
                    }
                    _ => {}
                },
            ),
        ];
        for (table, section) in [
            (&headers, ConfigSection::Headers),
            (&vars, ConfigSection::Vars),
        ] {
            subs.push(cx.subscribe_in(
                table,
                window,
                move |this, table, event: &KvEvent, window, cx| {
                    let KvEvent::Changed(rows) = event;
                    this.lagging = kv_table::lags(table, rows, cx);
                    this.edit_rows(section, rows.clone(), window, cx);
                    this.lagging = false;
                },
            ));
        }
        subs.push(cx.subscribe_in(
            &post_response,
            window,
            |this, table, event: &KvEvent, _, cx| {
                let KvEvent::Changed(rows) = event;
                this.lagging = kv_table::lags(table, rows, cx);
                this.send_post_response(rows, cx);
                this.lagging = false;
            },
        ));
        subs.extend(ui::on_density(cx, |e, _| e.follow.reveal()));
        // The text sections read their editor when its change arrives, after any refresh,
        // so their edits never lag.
        let on_edit = |this: &mut Self, edit: &SectionEdit, cx: &mut Context<Self>| {
            this.send(edit.edit.clone(), None, cx)
        };
        // A section edit is delivered after any refresh queued ahead of it, so it lags when
        // the section, reloaded since, would now send something else.
        subs.extend([
            cx.subscribe_in(&auth, window, |this, section, e: &SectionEdit, _, cx| {
                this.lagging = section.read(cx).lags(e);
                // Keystrokes in the auth fields share one typing key, so a run is one step.
                this.send_typed(
                    e.edit.clone(),
                    Some(ConfigSection::Auth),
                    Some(AUTH_TYPING),
                    cx,
                );
                this.lagging = false;
            }),
            cx.subscribe_in(&docs, window, move |this, _, e, _, cx| on_edit(this, e, cx)),
            cx.subscribe_in(&script, window, move |this, _, e, _, cx| {
                on_edit(this, e, cx)
            }),
            cx.subscribe_in(&tests_script, window, move |this, _, e, _, cx| {
                on_edit(this, e, cx)
            }),
        ]);
        // A snippet button only names its snippet; the section it sits in inserts it, and the
        // insert's change event sends the edit like typing would.
        for section in [&script, &tests_script] {
            subs.push(cx.subscribe_in(
                section,
                window,
                |_, section, e: &SnippetChosen, window, cx| {
                    section.update(cx, |s, cx| s.insert_snippet(e.0, e.1, window, cx));
                },
            ));
        }
        if let Some(tags) = &tags {
            subs.push(cx.subscribe(tags, |this, field, e: &TagsChanged, cx| {
                this.lagging = field.read(cx).lags(&e.0);
                this.send(Edit::Tags(e.0.clone()), None, cx);
                this.lagging = false;
            }));
        }
        if let Some(network) = &network {
            subs.push(cx.subscribe(
                network,
                |this, _, action: &crate::network_section::NetworkAction, cx| {
                    let root = this.root.clone();
                    this.workspace
                        .update(cx, |w, cx| w.send(&root, Command::Network(action.0), cx));
                },
            ));
            subs.push(
                cx.subscribe_in(network, window, |this, section, e: &SectionEdit, _, cx| {
                    this.lagging = section.read(cx).lags(e, cx);
                    this.send(e.edit.clone(), Some(ConfigSection::Network), cx);
                    this.lagging = false;
                }),
            );
        }
        if let Some(presets) = &presets {
            subs.push(
                cx.subscribe_in(presets, window, |this, section, e: &SectionEdit, _, cx| {
                    this.lagging = section.read(cx).lags(&e.edit, cx);
                    this.send(e.edit.clone(), Some(ConfigSection::Presets), cx);
                    this.lagging = false;
                }),
            );
        }
        if let Some(protobuf) = &protobuf {
            subs.push(cx.subscribe_in(
                protobuf,
                window,
                |this, section, e: &SectionEdit, _, cx| {
                    this.lagging = section.read(cx).lags(&e.edit);
                    this.send(e.edit.clone(), Some(ConfigSection::Protobuf), cx);
                    this.lagging = false;
                },
            ));
        }
        if let Some(contract) = &contract {
            // Its box's text decides whether Save shows, before any edit is sent.
            subs.push(cx.observe(contract, |_, _, cx| cx.notify()));
            subs.push(cx.subscribe_in(
                contract,
                window,
                |this, section, e: &SectionEdit, _, cx| {
                    this.lagging = section.read(cx).lags(&e.edit);
                    this.send(e.edit.clone(), Some(ConfigSection::Contract), cx);
                    this.lagging = false;
                },
            ));
            subs.push(
                cx.subscribe(contract, |this, section, _: &ContractRefetch, cx| {
                    this.refetch_contract(section, cx);
                }),
            );
        }
        if let Some(answers) = &answers {
            // The session may still hold the refusal the removed answer caused, so it is told
            // to look again.
            subs.push(cx.subscribe(answers, |this, _, e: &AnswerRemoved, cx| {
                let command = Command::ContractAnswerRemoved(e.0.clone());
                let root = this.root.clone();
                this.workspace
                    .update(cx, |w, cx| w.send(&root, command, cx));
            }));
        }
        let mut editor = ConfigEditor {
            workspace,
            compare: None,
            root,
            target: target.clone(),
            headers,
            vars,
            post_response,
            auth,
            docs,
            tags,
            script,
            tests_script,
            hosts,
            network,
            presets,
            protobuf,
            contract,
            scripts,
            header_base: Vec::new(),
            var_base: Vec::new(),
            post_response_base: Vec::new(),
            section: match target {
                ConfigTarget::Collection => ConfigSection::Overview,
                ConfigTarget::Folder(_) => ConfigSection::Headers,
            },
            sent: HashMap::new(),
            loaded: LoadStamps::default(),
            lagging: false,
            history: EditHistory::default(),
            checkpoint: None,
            focus: cx.focus_handle(),
            section_scroll: ScrollHandle::new(),
            body_scroll: ScrollHandle::new(),
            follow,
            section_reveal: ui::Reveal::default(),
            section_fades: ui::StripFades::default(),
            _subs: subs,
        };
        editor.refresh(window, cx);
        editor
    }

    /// The section shown.
    pub fn section(&self) -> ConfigSection {
        self.section
    }

    /// Shows `section`; one this editor does not offer is ignored.
    pub fn set_section(&mut self, section: ConfigSection, cx: &mut Context<Self>) {
        if self.sections().contains(&section) {
            self.section = section;
            cx.notify();
        }
    }

    /// Shows Tests for a tests hit and Script otherwise, then selects `range` in that phase's editor.
    pub fn show_script(
        &mut self,
        phase: ScriptPhase,
        range: std::ops::Range<usize>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let (section, script) = match phase {
            ScriptPhase::Tests => (ConfigSection::Tests, self.tests_script.clone()),
            _ => (ConfigSection::Script, self.script.clone()),
        };
        self.set_section(section, cx);
        script.update(cx, |s, cx| s.select(phase, range, window, cx));
    }

    /// The enabled rows this folder or collection owns in a counted section: Headers, and
    /// Vars with its post-response rows; `None` for the other sections or before a snapshot.
    pub fn section_count(&self, section: ConfigSection, cx: &App) -> Option<usize> {
        let view = self.view(cx)?;
        match section {
            ConfigSection::Headers => Some(view.headers.iter().filter(|h| h.enabled).count()),
            ConfigSection::Vars => {
                let vars = view.vars.iter().filter(|v| v.enabled).count();
                let post = view.post_response_vars.iter().filter(|v| v.enabled());
                Some(vars + post.count())
            }
            _ => None,
        }
    }

    /// What a marked section's dot says when hovered: Auth with a mode of its own other than
    /// No Auth, Script with a pre-request or post-response script, Tests with a tests script,
    /// Docs with docs; `None` when unmarked. Inherited values never mark a section.
    pub fn section_mark(&self, section: ConfigSection, cx: &App) -> Option<SharedString> {
        let view = self.view(cx)?;
        let scripts = &view.scripts;
        let (marked, words) = match section {
            ConfigSection::Auth => {
                return match &view.auth {
                    AuthSpec::None | AuthSpec::Inherit => None,
                    auth => Some(format!("Uses {}", crate::auth_section::auth_label(auth)).into()),
                };
            }
            ConfigSection::Script => (
                !scripts.pre_request.is_empty() || !scripts.post_response.is_empty(),
                "Has a script",
            ),
            ConfigSection::Tests => (!scripts.tests.is_empty(), "Has tests"),
            ConfigSection::Docs => (!view.docs.trim().is_empty(), "Has docs"),
            _ => (false, ""),
        };
        marked.then(|| words.into())
    }

    /// The folder's tag chip input; the collection has none.
    pub fn tags(&self) -> Option<&Entity<TagField>> {
        self.tags.as_ref()
    }

    /// The sections offered, in tab order; the collection leads with `Overview`, `Tags` follows for a folder, and `Hosts`, `Network` and `Scripts` follow, collection only.
    pub fn sections(&self) -> Vec<ConfigSection> {
        let mut sections = Vec::new();
        if self.target == ConfigTarget::Collection {
            sections.push(ConfigSection::Overview);
        }
        sections.extend(ConfigSection::ALL);
        if self.tags.is_some() {
            sections.push(ConfigSection::Tags);
        }
        if self.hosts.is_some() {
            sections.push(ConfigSection::Hosts);
        }
        if self.network.is_some() {
            sections.push(ConfigSection::Network);
        }
        if self.presets.is_some() {
            sections.push(ConfigSection::Presets);
        }
        if self.protobuf.is_some() {
            sections.push(ConfigSection::Protobuf);
        }
        if self.contract.is_some() {
            sections.push(ConfigSection::Contract);
        }
        if self.scripts.is_some() {
            sections.push(ConfigSection::Scripts);
        }
        sections
    }

    /// The network section, present only in the collection's settings.
    pub fn network(&self) -> Option<&Entity<NetworkSection>> {
        self.network.as_ref()
    }

    /// The presets section, present only in the collection's settings.
    pub fn presets(&self) -> Option<&Entity<PresetsSection>> {
        self.presets.as_ref()
    }

    /// The protobuf section, present only in the collection's settings.
    pub fn protobuf(&self) -> Option<&Entity<ProtobufSection>> {
        self.protobuf.as_ref()
    }

    /// The contract section, present only in the collection's settings.
    pub fn contract(&self) -> Option<&Entity<ContractSection>> {
        self.contract.as_ref()
    }

    /// Gives up a description source typed but not committed, as this editor's tab closes.
    pub fn abandon_contract_typing(&self, cx: &mut Context<Self>) {
        if let Some(contract) = &self.contract {
            contract.update(cx, |c, cx| c.abandon(cx));
        }
    }

    // Loads the description again as the person asked, then says under the button what that
    // found. The send that follows is checked, or noted, by the same result.
    fn refetch_contract(&mut self, section: Entity<ContractSection>, cx: &mut Context<Self>) {
        let (workspace, root) = (self.workspace.clone(), self.root.clone());
        section.update(cx, |s, cx| s.set_status(None, cx));
        let asked = section.read(cx).setting(cx).source;
        let section = section.downgrade();
        cx.spawn(async move |_, cx| {
            let note = contract_load::refetch(&workspace, &root, cx).await;
            let _ = section.update(cx, |s, cx| {
                // A source changed while fetching makes this answer about another one.
                if s.setting(cx).source != asked {
                    return;
                }
                let found = note.unwrap_or_else(|| match s.setting(cx).enabled {
                    true => "Description loaded".to_owned(),
                    false => "Contract checks are off".to_owned(),
                });
                s.set_status(Some(found), cx);
            });
        })
        .detach();
    }

    /// The trusted-hosts section, present only in the collection's settings.
    pub fn hosts(&self) -> Option<&Entity<TrustedHostsView>> {
        self.hosts.as_ref()
    }

    /// The table of a table section: headers or vars.
    pub fn table(&self, section: ConfigSection) -> Option<&Entity<KvTable>> {
        match section {
            ConfigSection::Headers => Some(&self.headers),
            ConfigSection::Vars => Some(&self.vars),
            _ => None,
        }
    }

    /// The Post-response table under the Vars table.
    pub fn post_response_table(&self) -> &Entity<KvTable> {
        &self.post_response
    }

    /// The skip hints of the enabled rows with an expression, in row order.
    pub fn post_response_hints(&self, cx: &App) -> Vec<String> {
        let rows = self.post_response.read(cx).rows(cx);
        kv_table::post_response_hints(&self.post_response_base, &rows)
    }

    /// Sends `rows` as the new post-response variables.
    pub fn edit_post_response_rows(
        &mut self,
        rows: Vec<KvRow>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // Leave the table as typing would have, so the hints follow the rows at once.
        self.post_response
            .update(cx, |t, cx| t.load(rows.clone(), window, cx));
        self.send_post_response(&rows, cx);
    }

    fn send_post_response(&mut self, rows: &[KvRow], cx: &mut Context<Self>) {
        let vars = post_response_vars_from(&self.post_response_base, rows);
        let typed = self.post_response.read(cx).last_typed();
        self.send_typed(Edit::PostResponseVars(vars), None, typed, cx);
    }

    /// The auth section.
    pub fn auth(&self) -> &Entity<AuthSection> {
        &self.auth
    }

    /// The docs section.
    pub fn docs(&self) -> &Entity<DocsSection> {
        &self.docs
    }

    /// The Script section: the pre-request and post-response editors.
    pub fn script(&self) -> &Entity<ScriptSection> {
        &self.script
    }

    /// The Tests section: the tests editor.
    pub fn tests_script(&self) -> &Entity<ScriptSection> {
        &self.tests_script
    }

    /// Sends `rows` as the new contents of a table section and clears its refusal message.
    pub fn edit_rows(
        &mut self,
        section: ConfigSection,
        rows: Vec<KvRow>,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let edit = match section {
            ConfigSection::Headers => Edit::Headers(headers_from(&self.header_base, &rows)),
            ConfigSection::Vars => Edit::Vars(vars_from(&self.var_base, &rows)),
            _ => return,
        };
        if let Some(table) = self.table(section).cloned() {
            table.update(cx, |t, cx| t.set_error(None, None, cx));
        }
        let typed = self.table(section).and_then(|t| t.read(cx).last_typed());
        self.send_typed(edit, Some(section), typed, cx);
    }

    /// Takes back the last structured edit (headers, vars, post-response vars, tags or auth)
    /// by sending its earlier value. Does nothing when there is none or when the field was
    /// changed from outside, which forgets that field's steps.
    pub fn undo_edit(&mut self, _window: &mut Window, cx: &mut Context<Self>) {
        self.step_history(true, cx);
    }

    /// Redoes the edit [`Self::undo_edit`] took back, under the same conditions.
    pub fn redo_edit(&mut self, _window: &mut Window, cx: &mut Context<Self>) {
        self.step_history(false, cx);
    }

    // Applies the history's next value as an ordinary, unrecorded edit; the tables follow
    // the echo. An edit in flight on the field makes the history trust its own last value.
    fn step_history(&mut self, undo: bool, cx: &mut Context<Self>) {
        let Some(field) = self.history.next_field(undo) else {
            return;
        };
        let Some(view) = self.view(cx) else {
            return;
        };
        let busy = self.busy(field, cx);
        let holds = |edit: &Edit| view_edit(&view, edit).is_some_and(|h| same_value(&h, edit));
        let Some(edit) = edit_track::step(&mut self.history, undo, busy, &holds) else {
            return;
        };
        let section = match field {
            Field::Headers => Some(ConfigSection::Headers),
            Field::Vars => Some(ConfigSection::Vars),
            _ => None,
        };
        if let Some(table) = section.and_then(|s| self.table(s).cloned()) {
            table.update(cx, |t, cx| t.set_error(None, None, cx));
        }
        self.dispatch(edit, section, cx);
    }

    /// Whether an OAuth secret, proxy password or certificate passphrase is typed here but
    /// not yet sent.
    pub fn holds_secret_typing(&self, cx: &App) -> bool {
        self.auth.read(cx).holds_pending(cx)
            || (self.network.as_ref()).is_some_and(|n| n.read(cx).holds_pending(cx))
    }

    /// Sends the edits an OAuth secret, proxy password or certificate passphrase still focused
    /// owes, as its blur would; true when one went out. Where the folder takes no edits they stay
    /// in their boxes.
    pub fn commit_pending_secret(&mut self, cx: &mut Context<Self>) -> bool {
        if self.keeps_typing(cx) {
            return false;
        }
        let mut sent = false;
        if let Some(edit) = self.auth.update(cx, |a, cx| a.take_pending(cx)) {
            self.send(edit, Some(ConfigSection::Auth), cx);
            sent = true;
        }
        if let Some(network) = self.network.clone() {
            for edit in network.update(cx, |n, cx| n.take_pending(cx)) {
                self.send(edit, Some(ConfigSection::Network), cx);
                sent = true;
            }
        }
        sent
    }

    /// Whether a box here holds text it has not sent: a secret, a tag, or the Contract source.
    pub fn holds_unsent(&self, cx: &App) -> bool {
        self.holds_secret_typing(cx)
            || self.holds_tag(cx)
            || (self.contract.as_ref()).is_some_and(|c| c.read(cx).owed(cx).is_some())
    }

    /// Sends what [`Self::holds_unsent`] tells of, as Enter in each box would, for a save to
    /// follow; true when an edit went out. Where the folder takes no edits every box keeps its
    /// text and nothing goes out.
    pub fn commit_unsent(&mut self, cx: &mut Context<Self>) -> bool {
        if self.keeps_typing(cx) {
            return false;
        }
        let mut sent = self.commit_pending_secret(cx);
        let contract = self.contract.clone();
        if let Some(edit) = contract.and_then(|c| c.update(cx, |c, cx| c.take_pending(cx))) {
            self.send(edit, Some(ConfigSection::Contract), cx);
            sent = true;
        }
        let tags = self.tags.clone();
        if let Some(tags) = tags.and_then(|t| t.update(cx, |t, cx| t.take_tag(cx))) {
            self.send(Edit::Tags(tags), None, cx);
            sent = true;
        }
        cx.defer(crate::held_text::publish);
        sent
    }

    // Whether the boxes hold text that has to stay in them, since the folder takes no edits now.
    fn keeps_typing(&self, cx: &mut Context<Self>) -> bool {
        self.holds_unsent(cx)
            && (self.workspace).update(cx, |w, cx| w.refuses_edits(&self.root, cx))
    }

    /// Whether `view` is a part of this editor with a box that holds its text back.
    pub(crate) fn has(&self, view: EntityId, cx: &App) -> bool {
        self.auth.read(cx).oauth2().entity_id() == view
            || (self.tags.as_ref()).is_some_and(|t| t.entity_id() == view)
            || (self.network.as_ref()).is_some_and(|n| n.entity_id() == view)
            || (self.contract.as_ref()).is_some_and(|c| c.entity_id() == view)
    }

    fn holds_tag(&self, cx: &App) -> bool {
        (self.tags.as_ref()).is_some_and(|t| t.read(cx).holds_tag(cx))
    }

    /// Whether what is shown differs from the saved file, counting text a box still holds back,
    /// edits held back from a changed file, and a secret not stored yet.
    pub fn shows_changes(&self, cx: &App) -> bool {
        let Some(view) = self.view(cx) else {
            return false;
        };
        let target = self.target.target();
        let waits = (self.workspace.read(cx).snapshot(&self.root, cx))
            .is_some_and(|s| s.stale.contains_key(&target) || s.secrets_unsaved.contains(&target));
        if waits || self.holds_secret_typing(cx) || self.holds_tag(cx) {
            return true;
        }
        // A source on its way to the snapshot counts as shown too, so the mark never blinks.
        let shown = self.contract.as_ref().and_then(|c| {
            let c = c.read(cx);
            let sent = || (self.busy(Field::Contract, cx)).then(|| c.committed().clone());
            c.owed(cx).or_else(sent)
        });
        match shown {
            Some(setting) => view.clean_contract != Some(setting),
            None => view.dirty,
        }
    }

    /// The warnings a save gives for typed values it cannot take.
    pub fn unsaved(&self, cx: &App) -> Vec<String> {
        self.network()
            .map(|n| n.read(cx).unsaved(cx))
            .unwrap_or_default()
    }

    /// Names each typed value a save cannot take in a warning, since the save keeps the last
    /// valid one instead.
    pub fn warn_unsaved(&self, window: &mut Window, cx: &mut App) {
        for warning in self.unsaved(cx) {
            window.push_toast(crate::ui::warning_toast(warning), cx);
        }
    }

    /// Writes the settings to their file.
    pub fn save(&mut self, cx: &mut Context<Self>) {
        // What the boxes show is what is written.
        self.commit_unsent(cx);
        let target = self.target.target();
        let root = self.root.clone();
        // The typed scripts are approved only once the write is confirmed.
        let texts = self.typed_scripts(cx);
        self.workspace.update(cx, |w, cx| {
            let id = w.send(&root, Command::Save(target.clone()), cx);
            w.approve_when_saved(&root, id, Some(target), texts);
        });
    }

    /// The script and test texts the user typed here, never text loaded from the file:
    /// what a save of these settings vouches for.
    pub fn typed_scripts(&self, cx: &App) -> Vec<crate::script_approve::SavedScript> {
        let mut texts = self.script.read(cx).typed_texts(cx);
        texts.extend(self.tests_script.read(cx).typed_texts(cx));
        texts
    }

    // The folder's view, or the collection's; a folder without `folder.yml` has one too.
    fn view(&self, cx: &App) -> Option<Arc<ConfigView>> {
        let snapshot = self.workspace.read(cx).snapshot(&self.root, cx)?;
        match &self.target {
            ConfigTarget::Folder(path) => snapshot.content.folders.get(path).cloned(),
            ConfigTarget::Collection => Some(Arc::clone(&snapshot.content.collection)),
        }
    }

    fn busy(&self, field: Field, cx: &App) -> bool {
        self.workspace
            .read(cx)
            .in_flight(&self.root, &self.target.target(), field, cx)
    }

    // Each id stays mapped to the section that sent it until its notices are delivered.
    fn send(&mut self, edit: Edit, section: Option<ConfigSection>, cx: &mut Context<Self>) {
        self.send_typed(edit, section, None, cx);
    }

    // Headers, vars, post-response vars, tags and auth become undo steps; every other edit
    // is only noted, so a step of its field stops being valid. `typed` is the cell a
    // keystroke landed in, so a run of keystrokes there is one step.
    fn send_typed(
        &mut self,
        edit: Edit,
        section: Option<ConfigSection>,
        typed: Option<(usize, u8)>,
        cx: &mut Context<Self>,
    ) {
        match (edit.field(), &edit) {
            // The secret move rewrites values the history cannot restore.
            (
                _,
                Edit::MoveAuthSecrets | Edit::MoveToSecret { .. } | Edit::ReturnFromSecret { .. },
            ) => {}
            (
                Field::Headers | Field::Vars | Field::PostResponseVars | Field::Tags | Field::Auth,
                _,
            ) => match self.view(cx) {
                Some(view) => {
                    let busy = self.busy(edit.field(), cx);
                    let read = |e: &Edit| view_edit(&view, e);
                    edit_track::track(&mut self.history, &edit, typed, busy, &read)
                }
                None => {
                    self.history.note_sent(&edit);
                }
            },
            _ => {
                self.history.note_sent(&edit);
            }
        }
        self.dispatch(edit, section, cx);
    }

    fn dispatch(&mut self, edit: Edit, section: Option<ConfigSection>, cx: &mut Context<Self>) {
        if edit.field() == Field::Network
            && let Some(network) = self.network.clone()
        {
            network.update(cx, |n, cx| n.set_notice(None, cx));
        }
        let auth = edit.field() == Field::Auth;
        if auth {
            self.auth.update(cx, |a, cx| a.set_notice(None, cx));
        }
        let field = edit.field();
        let command = Command::Edit {
            target: self.target.target(),
            edit,
        };
        let root = self.root.clone();
        // An edit carries the snapshot its field last loaded, so the actor holds it back when
        // a reload replaced that content before the field could show it.
        let basis = self.loaded.basis(&field, self.lagging);
        let id = self
            .workspace
            .update(cx, |w, cx| w.send_from(&root, command, basis, cx));
        self.history.bind(id);
        // A refused edit changes no snapshot, and the control behind it may have dropped a box.
        cx.defer(crate::held_text::publish);
        if let (Some(id), Some(section)) = (id, section) {
            self.sent.insert(id, section);
        }
        // The panel's plan queues behind the edit, so it reads the edited auth.
        if auth {
            refresh_token_panel(&self.auth, cx);
        }
        cx.notify();
    }

    // Commands up to `acked` had their notices handed over already, so only newer ones stay
    // mapped; a send before that delivery must not drop an outcome still on its way.
    fn delivered(&mut self, root: &Path, acked: u64) {
        if root == self.root {
            self.sent.retain(|&id, _| id > acked);
            self.history.settle(acked);
        }
    }

    // A `Failed` notice for an edit this editor sent shows its message under that
    // section's table, as do a network edit's warnings; the next edit there clears it.
    fn mark_refused(&mut self, root: &Path, notices: &[Notice], cx: &mut Context<Self>) {
        if root != self.root {
            return;
        }
        for notice in notices {
            let Some(section) = self.sent.remove(&notice.command) else {
                continue;
            };
            edit_track::refused(&mut self.history, notice);
            let text = crate::section::notice_text(&notice.kind);
            if section == ConfigSection::Network
                && let Some(network) = self.network.clone()
            {
                if text.is_some() {
                    network.update(cx, |n, cx| n.set_notice(text, cx));
                }
                continue;
            }
            if section == ConfigSection::Auth {
                if text.is_some() {
                    self.auth.update(cx, |a, cx| a.set_notice(text, cx));
                }
                continue;
            }
            if let (NoticeKind::Failed { message, row, .. }, Some(table)) =
                (&notice.kind, self.table(section).cloned())
            {
                let row = row.filter(|_| section == ConfigSection::Headers);
                table.update(cx, |t, cx| t.set_error(Some(message.clone()), row, cx));
            }
        }
    }

    // Each section follows the snapshot only while it has nothing in flight, so the
    // user's own echo is never written back.
    fn refresh(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(view) = self.view(cx) else {
            return;
        };
        self.note_loaded(cx);
        // A save or an outside reload is a point undo stops at, in the structured history and
        // each input's own undo.
        let ended =
            |&(dirty, reloaded): &(bool, u64)| (dirty && !view.dirty) || reloaded != view.reloaded;
        let checkpoint = self.checkpoint.replace((view.dirty, view.reloaded));
        if checkpoint.as_ref().is_some_and(ended) {
            self.history.end_typing();
            self.auth.update(cx, |a, cx| a.end_typing(window, cx));
            self.script.update(cx, |s, cx| s.end_typing(window, cx));
            (self.tests_script).update(cx, |s, cx| s.end_typing(window, cx));
        }
        if !self.busy(Field::Headers, cx) {
            self.header_base = view.headers.clone();
            let rows = header_rows(&self.header_base);
            self.headers.update(cx, |t, cx| t.load(rows, window, cx));
        }
        if !self.busy(Field::Vars, cx) {
            self.var_base = view.vars.clone();
            let rows = var_rows(&self.var_base);
            self.vars.update(cx, |t, cx| t.load(rows, window, cx));
        }
        if !self.busy(Field::PostResponseVars, cx) {
            self.post_response_base = view.post_response_vars.clone();
            let rows = post_response_rows(&self.post_response_base);
            self.post_response
                .update(cx, |t, cx| t.load(rows, window, cx));
        }
        if let Some(snap) = self.workspace.read(cx).snapshot(&self.root, cx) {
            let names = snap.dotenv_names(&self.target.target());
            self.auth
                .update(cx, |a, cx| a.set_dotenv(names.clone(), cx));
            if let Some(network) = self.network.clone() {
                network.update(cx, |n, cx| n.set_dotenv(names, cx));
            }
        }
        if !self.busy(Field::Auth, cx) {
            load_auth(&self.auth, &view.auth, window, cx);
        }
        // A folder's Inherit names the auth its requests end up with; the collection has none.
        if matches!(self.target, ConfigTarget::Folder(_)) {
            let inherited = Some(view.inherited_auth.clone().into());
            self.auth.update(cx, |a, cx| a.set_inherited(inherited, cx));
        }
        if !self.busy(Field::Docs, cx) {
            self.docs.update(cx, |s, cx| s.load(&view.docs, window, cx));
        }
        if let Some(tags) = self.tags.clone()
            && !self.busy(Field::Tags, cx)
        {
            tags.update(cx, |t, cx| t.load(&view.tags, cx));
        }
        // The Script section loads whole, so an edit in flight in either editor holds it back.
        if !self.busy(Field::ScriptPreRequest, cx) && !self.busy(Field::ScriptPostResponse, cx) {
            self.script
                .update(cx, |s, cx| s.load(&view.scripts, window, cx));
        }
        if !self.busy(Field::ScriptTests, cx) {
            self.tests_script
                .update(cx, |s, cx| s.load(&view.scripts, window, cx));
        }
        if let (Some(section), Some(presets)) = (self.presets.clone(), &view.presets)
            && !self.busy(Field::Presets, cx)
        {
            section.update(cx, |s, cx| s.load(presets, window, cx));
        }
        if let (Some(section), Some(protobuf)) = (self.protobuf.clone(), &view.protobuf)
            && !self.busy(Field::Protobuf, cx)
        {
            section.update(cx, |s, cx| s.load(protobuf, window, cx));
        }
        if let (Some(section), Some(contract)) = (self.contract.clone(), &view.contract)
            && !self.busy(Field::Contract, cx)
        {
            section.update(cx, |s, cx| s.load(contract, window, cx));
        }
        if let (Some(section), Some(network)) = (self.network.clone(), &view.network)
            && !self.busy(Field::Network, cx)
        {
            section.update(cx, |s, cx| s.load(network, window, cx));
        }
        self.refresh_network_notice(cx);
        cx.notify();
    }

    // Notes the snapshot behind the fields this refresh loads, which are the idle ones; the
    // Script section loads both of its phases or neither.
    fn note_loaded(&mut self, cx: &App) {
        let Some(seq) = self
            .workspace
            .read(cx)
            .snapshot(&self.root, cx)
            .map(|s| s.seq)
        else {
            return;
        };
        let script = [Field::ScriptPreRequest, Field::ScriptPostResponse];
        let idle_script = !script.iter().any(|&f| self.busy(f, cx));
        let fields = LOADED_ALONE.iter().filter(|&&f| !self.busy(f, cx)).copied();
        let loaded: Vec<Field> = fields
            .chain(script.into_iter().filter(|_| idle_script))
            .collect();
        for field in loaded {
            self.loaded.note(field, seq);
        }
    }

    // The Network section's outside-change notice, as the actor last judged it.
    fn refresh_network_notice(&mut self, cx: &mut Context<Self>) {
        if let Some(section) = self.network.clone() {
            let notice = self
                .workspace
                .read(cx)
                .snapshot(&self.root, cx)
                .and_then(|s| s.network_notice.clone());
            section.update(cx, |s, cx| s.set_change_notice(notice, cx));
        }
    }

    // The banners of the current snapshot, from the file's disk state and held edits.
    fn conflicts(&self, cx: &App) -> Option<(Target, Vec<Banner>, Vec<Edit>)> {
        let view = self.view(cx)?;
        let target = self.target.target();
        let held = self
            .workspace
            .read(cx)
            .snapshot(&self.root, cx)
            .and_then(|s| s.stale.get(&target).cloned())
            .unwrap_or_default();
        Some((target, banner::banners(view.disk, held.len()), held))
    }

    /// The open Compare dialog, if one was opened from the banner.
    pub fn compare(&self) -> Option<Entity<crate::compare_dialog::CompareDialog>> {
        self.compare.clone()
    }

    // Opens the read-only diff of disk against draft; the banner's own answer runs from it.
    fn open_compare(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some((target, shown, _)) = self.conflicts(cx) else {
            return;
        };
        if !shown.contains(&Banner::ChangedOnDisk) {
            return;
        }
        let this = cx.entity().downgrade();
        let answer: crate::compare_dialog::Answer = std::rc::Rc::new(move |choice, _, cx| {
            let _ = this.update(cx, |e, cx| e.answer(Banner::ChangedOnDisk, choice, cx));
        });
        let (workspace, root) = (self.workspace.clone(), self.root.clone());
        self.compare = Some(crate::compare_dialog::open(
            workspace, root, target, answer, window, cx,
        ));
    }

    /// Answers the shown `banner` with `choice`, reading the held edits afresh.
    pub fn answer(&mut self, banner: Banner, choice: Choice, cx: &mut Context<Self>) {
        let Some((target, shown, held)) = self.conflicts(cx) else {
            return;
        };
        // A click from a frame drawn before the banner went away answers nothing.
        let kind = std::mem::discriminant(&banner);
        if !shown.iter().any(|b| std::mem::discriminant(b) == kind) {
            return;
        }
        let root = self.root.clone();
        let commands = banner::commands(banner, choice, &target, &held);
        // Save and Overwrite write what these settings hold, so once the write is confirmed they
        // vouch for the typing as a save does; the text is captured now.
        let texts = self.typed_scripts(cx);
        self.workspace.update(cx, |w, cx| {
            for command in commands {
                let wrote = match &command {
                    Command::Save(t) | Command::Overwrite(t) => Some(t.clone()),
                    _ => None,
                };
                let id = w.send(&root, command, cx);
                if wrote.is_some() {
                    w.approve_when_saved(&root, id, wrote, texts.clone());
                }
            }
        });
    }

    /// The page heading, naming its target as the tab does: "Collection settings: <name>" or
    /// "Folder settings: <name>".
    pub fn title(&self, cx: &App) -> String {
        let snapshot = self.workspace.read(cx).snapshot(&self.root, cx);
        let name = target_name(
            snapshot.as_ref().map(|s| &s.content),
            &self.root,
            &self.target,
        );
        format!("{}: {name}", self.kind_label())
    }

    // What the page edits, without its target's name.
    fn kind_label(&self) -> &'static str {
        match &self.target {
            ConfigTarget::Collection => "Collection settings",
            ConfigTarget::Folder(_) => "Folder settings",
        }
    }

    // Save shows only for edits autosave will not write.
    fn save_possible(&self, cx: &App) -> bool {
        !cx.try_global::<AppState>()
            .is_some_and(|s| s.settings.read(cx).get().autosave)
    }

    // Discard and Save appear while the settings hold unsaved changes, styled as the
    // environment editors' pair. A clean page keeps both in their slot, invisible and inert,
    // so the title row never changes size when they appear.
    fn save_button(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        if !self.save_possible(cx) {
            return None;
        }
        let dirty = self.shows_changes(cx);
        let slot = div().id("config-save").test_support().flex_none();
        if !dirty {
            let discard = crate::env_editor::discard_button("config-discard-slot", true, cx)
                .role(None::<Role>)
                .tab_stop(false);
            // Styled as the live pair, since the primary Save is narrower than a plain one.
            let save = crate::env_editor::save_button("config-save-slot", true, cx)
                .role(None::<Role>)
                .tab_stop(false);
            let hidden = h_flex().gap_2().child(discard).child(save);
            return Some(slot.invisible().child(hidden).into_any_element());
        }
        let discard = crate::env_editor::discard_button("config-discard-button", true, cx)
            .on_click(cx.listener(|this, _, window, cx| this.discard_asking(window, cx)));
        let button = crate::env_editor::save_button("config-save-button", true, cx)
            .tooltip_with_action(
                crate::commands::label("request.save"),
                &SaveConfig,
                Some("ConfigEditor"),
            )
            .on_click(cx.listener(|this, _, window, cx| {
                this.warn_unsaved(window, cx);
                this.save(cx)
            }));
        let buttons = h_flex().gap_2().child(discard).child(button);
        Some(slot.child(buttons).into_any_element())
    }

    // A Revert of these settings, sent from anywhere, drops what they show but never sent,
    // typed secrets and a tag included, before a blur or save could commit it.
    fn reverted(
        &mut self,
        root: &Path,
        target: &Target,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if *root != crate::workspace::absolute(&self.root) || *target != self.target.target() {
            return;
        }
        self.auth.update(cx, |a, cx| a.drop_pending(window, cx));
        if let Some(network) = self.network.clone() {
            network.update(cx, |n, cx| n.discard_unsent(window, cx));
        }
        if let Some(contract) = self.contract.clone() {
            contract.update(cx, |c, cx| c.discard_unsent(window, cx));
        }
        if let Some(tags) = self.tags.clone() {
            tags.update(cx, |t, cx| t.discard_tag(window, cx));
        }
    }

    /// Asks, then returns the settings to their saved file, as the environment editors'
    /// Discard changes does; a secret typed but not yet committed goes too.
    pub fn discard_asking(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let title = format!("Discard changes to {}?", self.kind_label().to_lowercase());
        crate::closing::hold(window, cx);
        let answer = crate::confirm::ask(crate::confirm::discard_ask(title), window, cx);
        let (workspace, root, target) = (
            self.workspace.clone(),
            self.root.clone(),
            self.target.target(),
        );
        cx.spawn_in(window, async move |_, cx| {
            if answer.recv().await == Ok(1) {
                workspace.update(cx, |w, cx| {
                    w.send(&root, Command::Revert(target), cx);
                });
            }
            cx.update(crate::closing::unhold).ok();
        })
        .detach();
    }

    fn section_bar(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let this = cx.entity();
        let sections = self.sections();
        let selected = sections
            .iter()
            .position(|s| *s == self.section)
            .unwrap_or(0);
        // Like the request editor's strip, a counted section shows its enabled rows and the
        // others a dot naming what they hold.
        let tabs = sections.iter().enumerate().map(|(ix, &s)| {
            ui::strip_tab(cx).child(ui::section_tab(
                &SECTION_TAB_IDS,
                ix,
                s.label(),
                self.section_count(s, cx),
                self.section_mark(s, cx),
                None,
            ))
        });
        // The menu shows only while last frame's layout overflowed; the watch redraws once
        // when this frame's layout disagrees.
        let overflows = ui::strip_overflows(&self.section_scroll);
        let pick = {
            let (this, sections) = (this.clone(), sections.clone());
            move |ix: usize, cx: &mut App| {
                if let Some(&section) = sections.get(ix) {
                    this.update(cx, |e, cx| e.set_section(section, cx))
                }
            }
        };
        let bar = ui::tab_strip("config-sections", cx)
            .track_scroll(&self.section_scroll)
            .selected_index(selected)
            .children(tabs)
            .when(overflows, |bar| {
                let labels = sections.iter().map(|s| s.label().into()).collect();
                let pick = pick.clone();
                bar.suffix(ui::strip_overflow(
                    "config-section-overflow",
                    labels,
                    selected,
                    move |ix, _, cx| pick(ix, cx),
                    cx,
                ))
            })
            .on_click(move |ix, _, cx| pick(*ix, cx));
        div()
            .id("config-section-strip")
            .test_support()
            .relative()
            .w_full()
            .on_scroll(ui::wheel_sideways(&self.section_scroll))
            .child(bar)
            .children(self.section_fades.render(
                "config-section-strip",
                &self.section_scroll,
                sections.len(),
                cx,
            ))
            .child(ui::overflow_watch(&self.section_scroll, overflows))
            .child(self.section_reveal.watch(&self.section_scroll, selected))
    }

    // What the collection is at a glance: its name, folder, request count and rendered docs,
    // with the runner, mock server and export one click away.
    fn overview(&self, cx: &App) -> AnyElement {
        let snapshot = self.workspace.read(cx).snapshot(&self.root, cx);
        let content = snapshot.as_ref().map(|s| &s.content);
        let name = target_name(content, &self.root, &self.target);
        let path = crate::workspace::absolute(&self.root);
        let requests = match content.map_or(0, |c| c.requests.len()) {
            1 => "1 request".to_owned(),
            n => format!("{n} requests"),
        };
        let docs = self.view(cx).map(|v| v.docs.clone()).unwrap_or_default();
        let value = |id: &'static str, text: String| {
            let label = SharedString::from(text);
            div()
                .id(id)
                .aria_label(label.clone())
                .test_support()
                .child(label)
        };
        let (workspace, root) = (self.workspace.clone(), path.clone());
        let run = Button::new("config-overview-run")
            .solid_ring(cx)
            .label(crate::commands::label("collection.run"))
            .on_click(move |_, window, cx| {
                if !crate::scratch::refuse(&workspace, &root, window, cx) {
                    workspace.update(cx, |w, cx| w.open_runner(&root, ItemPath::root(), cx));
                }
            });
        let (workspace, root) = (self.workspace.clone(), path.clone());
        let mock_label = match self.workspace.read(cx).mock_state(&root) {
            MockState::Off => "Start mock server",
            _ => "Stop mock server",
        };
        let mock = Button::new("config-overview-mock")
            .solid_ring(cx)
            .label(mock_label)
            .on_click(move |_, _, cx| workspace.update(cx, |w, cx| w.toggle_mock(&root, cx)));
        let (workspace, root) = (self.workspace.clone(), path.clone());
        let export = Button::new("config-overview-export")
            .solid_ring(cx)
            .label("Export")
            .dropdown_menu(move |mut menu, _, cx| {
                let formats = [
                    (
                        "Postman",
                        ExportFormat::Postman {
                            keep_scripts: false,
                        },
                    ),
                    (
                        "Postman, keeping scripts as written",
                        ExportFormat::Postman { keep_scripts: true },
                    ),
                    ("OpenAPI", ExportFormat::OpenApi),
                    ("HTML documentation", ExportFormat::Html),
                ];
                for (label, format) in formats {
                    let (workspace, root) = (workspace.clone(), root.clone());
                    menu = menu.item(ui::menu_item(label, false, cx).on_click(
                        move |_, window, cx| {
                            crate::export::export_collection(&workspace, &root, format, window, cx)
                        },
                    ));
                }
                menu
            });
        let preview = if docs.trim().is_empty() {
            div()
                .id("config-overview-docs-empty")
                .test_support()
                .text_color(cx.theme().muted_foreground)
                .child("No docs yet. Write some on the Docs tab.")
                .into_any_element()
        } else {
            TextView::markdown("config-overview-markdown", docs)
                .selectable(true)
                .w_full()
                .into_any_element()
        };
        v_flex()
            .id("config-overview")
            .test_support()
            .w_full()
            .gap(style::SPACE_2)
            .child(ui::form_row(
                "config-overview-row-name",
                "Name",
                value("config-overview-name", name),
            ))
            .child(ui::form_row(
                "config-overview-row-path",
                "Folder",
                value("config-overview-path", path.display().to_string()),
            ))
            .child(ui::form_row(
                "config-overview-row-requests",
                "Requests",
                value("config-overview-requests", requests),
            ))
            .child(h_flex().gap_2().child(run).child(mock).child(export))
            .child(
                v_flex()
                    .gap_1()
                    .w_full()
                    .child(vars_heading("config-overview-docs-heading", "Docs", cx))
                    .child(
                        div()
                            .id("config-overview-docs")
                            .test_support()
                            .w_full()
                            .child(preview),
                    ),
            )
            .into_any_element()
    }

    // Each section sits in a wrapper whose id scopes the ids of its controls; Vars heads its
    // table Pre-request and adds the Post-response block under it.
    fn section_body(&self, cx: &App) -> AnyElement {
        if self.section == ConfigSection::Overview {
            return self.overview(cx);
        }
        let (id, view): (&'static str, AnyView) = match self.section {
            // Drawn by `overview` above.
            ConfigSection::Overview => ("config-docs", self.docs.clone().into()),
            ConfigSection::Headers => ("config-headers", self.headers.clone().into()),
            ConfigSection::Auth => ("config-auth", self.auth.clone().into()),
            ConfigSection::Vars => ("config-vars", self.vars.clone().into()),
            ConfigSection::Script => ("config-script", self.script.clone().into()),
            ConfigSection::Tests => ("config-tests", self.tests_script.clone().into()),
            ConfigSection::Docs => ("config-docs", self.docs.clone().into()),
            ConfigSection::Tags => match &self.tags {
                Some(tags) => ("config-tags", tags.clone().into()),
                None => ("config-docs", self.docs.clone().into()),
            },
            ConfigSection::Hosts => match &self.hosts {
                Some(hosts) => ("config-hosts", hosts.clone().into()),
                None => ("config-docs", self.docs.clone().into()),
            },
            ConfigSection::Network => match &self.network {
                Some(network) => ("config-network", network.clone().into()),
                None => ("config-docs", self.docs.clone().into()),
            },
            ConfigSection::Presets => match &self.presets {
                Some(presets) => ("config-presets", presets.clone().into()),
                None => ("config-docs", self.docs.clone().into()),
            },
            ConfigSection::Protobuf => match &self.protobuf {
                Some(protobuf) => ("config-protobuf", protobuf.clone().into()),
                None => ("config-docs", self.docs.clone().into()),
            },
            ConfigSection::Contract => match &self.contract {
                Some(contract) => ("config-contract", contract.clone().into()),
                None => ("config-docs", self.docs.clone().into()),
            },
            ConfigSection::Scripts => match &self.scripts {
                Some(scripts) => ("config-scripts", scripts.clone().into()),
                None => ("config-docs", self.docs.clone().into()),
            },
        };
        // Code-editing sections grow into the pane so their editors can fill it.
        let fills = matches!(id, "config-script" | "config-tests" | "config-docs");
        let body = div()
            .id(id)
            .test_support()
            .w_full()
            .when(fills, |d| d.flex().flex_col().flex_1())
            .child(view);
        // Tags is a labelled row like the request's Settings tab, its note under the input.
        if self.section == ConfigSection::Tags
            && let Some(tags) = &self.tags
        {
            let row = ui::form_row("config-row-tags", "Tags", tags.clone()).hint(
                "config-tags-note",
                "A run can keep or skip requests by tag. A folder's tags apply to every request inside it.",
            );
            return div()
                .id("config-tags")
                .test_support()
                .w_full()
                .child(row)
                .into_any_element();
        }
        if self.section != ConfigSection::Vars {
            return body.into_any_element();
        }
        v_flex()
            .gap(style::SPACE_2)
            .w_full()
            .child(
                v_flex()
                    .gap_1()
                    .w_full()
                    .child(vars_heading(
                        "config-pre-request-heading",
                        "Pre-request",
                        cx,
                    ))
                    .child(body),
            )
            .child(post_response_block(
                &self.post_response,
                self.post_response_hints(cx),
                (
                    "config-post-response-heading",
                    "config-post-response-vars",
                    "config-post-response-hint",
                ),
                cx,
            ))
            .into_any_element()
    }
}

// The fields `refresh` loads one by one, each while it has no edit in flight.
const LOADED_ALONE: [Field; 11] = [
    Field::Headers,
    Field::Vars,
    Field::PostResponseVars,
    Field::Auth,
    Field::Docs,
    Field::Tags,
    Field::ScriptTests,
    Field::Presets,
    Field::Network,
    Field::Protobuf,
    Field::Contract,
];

// The settings view's value of the field `edit` writes, as an edit; `None` for a kind that
// is not undoable.
fn view_edit(view: &ConfigView, edit: &Edit) -> Option<Edit> {
    Some(match edit {
        Edit::Headers(_) => Edit::Headers(view.headers.clone()),
        Edit::Vars(_) => Edit::Vars(view.vars.clone()),
        Edit::PostResponseVars(_) => Edit::PostResponseVars(view.post_response_vars.clone()),
        Edit::Tags(_) => Edit::Tags(view.tags.clone()),
        Edit::Auth(_) => Edit::Auth(view.auth.clone()),
        _ => return None,
    })
}

impl Focusable for ConfigEditor {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl Render for ConfigEditor {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let this = cx.entity();
        let banners = self.conflicts(cx).map_or_else(Vec::new, |(_, shown, _)| {
            shown
                .into_iter()
                .map(|b| {
                    let this = this.clone();
                    banner::banner_row(
                        b,
                        move |b, choice, window, cx| {
                            this.update(cx, |e, cx| match choice {
                                Choice::Tertiary => e.open_compare(window, cx),
                                _ => e.answer(b, choice, cx),
                            })
                        },
                        cx,
                    )
                })
                .collect()
        });
        v_flex()
            .id("config-editor")
            .test_support()
            .size_full()
            .p(style::PANE_INSET)
            .pl(style::tab_content_inset(window))
            .pt(style::tab_content_inset(window))
            .gap_2()
            .key_context("ConfigEditor")
            .track_focus(&self.focus)
            .on_action(cx.listener(|this, _: &UndoEdit, window, cx| this.undo_edit(window, cx)))
            .on_action(cx.listener(|this, _: &RedoEdit, window, cx| this.redo_edit(window, cx)))
            .on_action(cx.listener(|this, _: &SaveConfig, window, cx| {
                this.warn_unsaved(window, cx);
                this.save(cx)
            }))
            .child(
                h_flex()
                    .w_full()
                    .items_center()
                    .justify_between()
                    .gap_2()
                    .child(
                        div()
                            .id("config-title")
                            .test_support()
                            .child(self.title(cx)),
                    )
                    .children(self.save_button(cx)),
            )
            .children(banners)
            .child(self.section_bar(cx))
            // A tall section scrolls under the fixed title and section bar instead of running
            // past the tab's bottom edge, where the tab area clips it.
            .child(
                v_flex()
                    .id("config-body")
                    .test_support()
                    .flex_1()
                    .min_h_0()
                    .w_full()
                    .overflow_y_scroll()
                    .track_scroll(&self.body_scroll)
                    .child(self.section_body(cx))
                    .child(self.follow.watch(&self.body_scroll)),
            )
    }
}

const SECTION_TAB_IDS: ui::SectionTabIds = ui::SectionTabIds {
    tab: "config-section-tab",
    label: "config-section",
    count: "config-section-count",
    mark: "config-section-mode",
    tooltip: "config-section-mode-tooltip",
};
