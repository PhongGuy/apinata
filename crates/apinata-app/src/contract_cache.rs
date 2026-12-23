//! The collection actor's contract cache: a state machine that keeps one parsed OpenAPI
//! description or the reason it could not be loaded, hands out the one load to run, and
//! queues sends behind it. It never reads or parses a description itself.

use std::collections::HashSet;
use std::path::Path;
use std::time::SystemTime;

use apinata_core::contract::{Contract, ContractContext, ContractError, ContractSetting};
use apinata_core::import::SpecLocation;
use apinata_core::{Collection, ContractAnswer};
use async_channel::Sender;

/// What a send is told about contract checks.
#[derive(Debug, Clone)]
pub enum ContractPlan {
    /// The collection's switch is off.
    Off,
    /// Check against this.
    Ready(Contract),
    /// The description could not be loaded: why. Kept until the source changes or a retry.
    Failed(String),
    /// Nothing is kept for the source as it stands: load it and report with the ticket.
    Load(ContractLoad),
}

/// One load to carry out off the actor.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ContractLoad {
    /// The file or link.
    pub location: SpecLocation,
    /// What parsing needs from the collection.
    pub context: ContractContext,
    /// Whether the person typed this source into the settings in this session.
    pub typed: bool,
    /// Names this load when its result is reported.
    pub ticket: u64,
}

/// What a kept result answers for: the source, what parsing took from the collection, and
/// for a file its length and modified time (`None` when it cannot be read).
#[derive(Clone, PartialEq, Eq)]
struct Key {
    location: SpecLocation,
    context: ContractContext,
    stamp: Option<(u64, Option<SystemTime>)>,
}

impl Key {
    fn of(c: &Collection, location: SpecLocation) -> Key {
        let stamp = match &location {
            SpecLocation::File(path) => std::fs::metadata(path)
                .ok()
                .map(|m| (m.len(), m.modified().ok())),
            _ => None,
        };
        Key {
            location,
            context: ContractContext::of(c),
            stamp,
        }
    }

    /// Whether the source is the file `path` or a file under the folder `path`.
    fn is_under(&self, path: &Path) -> bool {
        matches!(&self.location, SpecLocation::File(file) if file.starts_with(path))
    }
}

#[derive(Default)]
enum State {
    #[default]
    Empty,
    Kept {
        key: Key,
        outcome: Result<Contract, String>,
    },
    Loading {
        key: Key,
        ticket: u64,
        // Set when the result will no longer answer for the source as it stands.
        stale: bool,
        waiting: Vec<Sender<ContractPlan>>,
    },
}

/// One collection's contract, its failure, or the load under way for it.
#[derive(Default)]
pub struct ContractCache {
    state: State,
    /// The last source the person typed into the settings in this session.
    typed: Option<String>,
    /// Whether `typed` still waits for the first write of the collection file that holds it.
    typed_unwritten: bool,
    /// Every source a file brought into the setting in this session, each as `bare` gives
    /// it; none is ever `typed`.
    arrived: HashSet<String>,
    last_ticket: u64,
}

impl ContractCache {
    /// Answers `reply` now, or once the load in progress reports.
    pub fn plan(&mut self, c: &Collection, reply: Sender<ContractPlan>) {
        let setting = c.file().contract();
        if !setting.enabled {
            let _ = reply.try_send(ContractPlan::Off);
            return;
        }
        let Some(location) = Contract::source(c) else {
            let _ = reply.try_send(ContractPlan::Failed(ContractError::NoSource.to_string()));
            return;
        };
        let key = Key::of(c, location);
        match &mut self.state {
            State::Kept { key: kept, outcome } if *kept == key => {
                let _ = reply.try_send(match outcome {
                    Ok(contract) => ContractPlan::Ready(contract.clone()),
                    Err(reason) => ContractPlan::Failed(reason.clone()),
                });
                return;
            }
            // Only one load runs at a time, so a send wanting another source waits for
            // this one to end and is planned again then.
            State::Loading {
                key: loading,
                stale,
                waiting,
                ..
            } => {
                *stale |= *loading != key;
                waiting.push(reply);
                return;
            }
            State::Kept { .. } | State::Empty => {}
        }
        // The load goes to this send only if it still listens; otherwise nothing would
        // ever report and every later send would wait for ever.
        self.state = State::Empty;
        let ticket = self.last_ticket + 1;
        let load = ContractLoad {
            location: key.location.clone(),
            context: key.context.clone(),
            typed: setting.source.is_some() && setting.source == self.typed,
            ticket,
        };
        if reply.try_send(ContractPlan::Load(load)).is_ok() {
            self.last_ticket = ticket;
            self.state = State::Loading {
                key,
                ticket,
                stale: false,
                waiting: Vec::new(),
            };
        }
    }

    /// The result of the one load in progress, named by `ticket` (any other ticket is ignored).
    /// A result still wanted is kept and answers every waiting send. A result made stale
    /// meanwhile is dropped and every waiting send is planned again against `c`, so the first
    /// that still listens gets a fresh load.
    pub fn loaded(&mut self, c: &Collection, ticket: u64, outcome: Result<Contract, String>) {
        if !matches!(&self.state, State::Loading { ticket: t, .. } if *t == ticket) {
            return;
        }
        let State::Loading {
            key,
            stale,
            waiting,
            ..
        } = std::mem::take(&mut self.state)
        else {
            return;
        };
        if stale {
            for reply in waiting {
                self.plan(c, reply);
            }
            return;
        }
        let plan = match &outcome {
            Ok(contract) => ContractPlan::Ready(contract.clone()),
            Err(reason) => ContractPlan::Failed(reason.clone()),
        };
        for reply in waiting {
            let _ = reply.try_send(plan.clone());
        }
        self.state = State::Kept { key, outcome };
    }

    /// Drops what is kept, so the next plan loads again; marks a load in progress stale.
    pub fn forget(&mut self) {
        match &mut self.state {
            State::Loading { stale, .. } => *stale = true,
            state => *state = State::Empty,
        }
    }

    /// Drops a kept failure for a link `answer` covered, so the next plan loads and asks
    /// again. A loaded description, a load in progress and any other source stay as they are.
    pub fn answer_removed(&mut self, answer: &ContractAnswer) {
        let refused = matches!(
            &self.state,
            State::Kept {
                key: Key { location: SpecLocation::Link(link), .. },
                outcome: Err(_),
            } if answer.covers(link)
        );
        if refused {
            self.state = State::Empty;
        }
    }

    /// `forget`, when `path` is the kept or loading file source or a folder holding it.
    pub fn touched(&mut self, path: &Path) {
        let hit = match &self.state {
            State::Kept { key, .. } | State::Loading { key, .. } => key.is_under(path),
            State::Empty => false,
        };
        if hit {
            self.forget();
        }
    }

    /// Remembers a link the person typed: called with the collection as it stands before the
    /// edit is applied. An edit that keeps the source (the switch ticked) changes nothing. One
    /// that changes it marks the new source as typed, and forgets the one typed before; a
    /// source a file once brought is never marked, so changing such a link and changing it
    /// back is not typing it.
    pub fn edited(&mut self, c: &Collection, setting: &ContractSetting) {
        if c.file().contract().source == setting.source {
            return;
        }
        self.typed = (setting.source.clone())
            .filter(|source| !source.is_empty() && !self.arrived.contains(&bare(source)));
        self.typed_unwritten = self.typed.is_some();
    }

    /// The source the person typed in this session and the setting still holds, if any.
    pub fn typed(&self) -> Option<&str> {
        self.typed.as_deref()
    }

    /// Whether the typed source, just written to the collection file, is written for the first
    /// time since it was typed: true once, so a later save never repeats what it allowed.
    pub fn first_write(&mut self) -> bool {
        std::mem::take(&mut self.typed_unwritten)
    }

    /// Notes the source the setting holds after something other than the person's edit of it
    /// changed it (the file as opened, a reload, a discarded edit). Whatever was typed before
    /// is forgotten, so a link is fetched unasked only while it stands as the person typed it.
    pub fn arrived(&mut self, source: Option<String>) {
        self.typed = None;
        self.typed_unwritten = false;
        self.arrived.extend(source.as_deref().map(bare));
    }
}

// A source as it is compared with those a file brought: without white space and control
// characters, which a text box drops or trims and the person did not type.
fn bare(source: &str) -> String {
    let typed = |c: &char| !c.is_whitespace() && !c.is_control();
    source.chars().filter(typed).collect()
}
