//! A credential store that behaves as the Windows Credential Manager was measured to: a write
//! under another case puts a new entry on top of the old one, and each delete takes off the top.

use keyring_core::api::{CredentialApi, CredentialStoreApi};
use keyring_core::{Credential, CredentialStore, Entry, Error, Result};
use std::any::Any;
use std::collections::HashMap;
use std::sync::{Arc, Mutex};

/// One stored credential. The user name is the first spelling, whatever covers it later.
#[derive(Debug, Clone)]
struct Item {
    target: String,
    username: String,
    secret: Vec<u8>,
}

#[derive(Debug, Default)]
pub(crate) struct State {
    /// Oldest first, so of several items with one name the last is the one that is seen.
    items: Vec<Item>,
    /// A look-up of attributes fails.
    pub(crate) refuse_attributes: bool,
    /// Attributes come without the name.
    pub(crate) nameless: bool,
    /// How many more deletes succeed before they fail; `None` is no limit.
    pub(crate) deletes_left: Option<usize>,
    /// A delete reports success and removes nothing.
    pub(crate) never_empty: bool,
    /// How many entries fit; `None` is no limit.
    pub(crate) room: Option<usize>,
}

impl State {
    /// How many entries there are, the hidden ones included.
    pub(crate) fn len(&self) -> usize {
        self.items.len()
    }
}

#[derive(Debug, Clone)]
pub(crate) struct Stacked {
    pub(crate) state: Arc<Mutex<State>>,
    /// Whether names that differ only in case are one name.
    ignores_case: bool,
    /// Whether case counts in the first part of a name all the same.
    pub(crate) exact_folders: bool,
}

impl Stacked {
    pub(crate) fn new(ignores_case: bool) -> Stacked {
        Stacked {
            state: Arc::default(),
            ignores_case,
            exact_folders: false,
        }
    }

    pub(crate) fn store(&self) -> Arc<CredentialStore> {
        Arc::new(self.clone())
    }

    /// Case counts for nothing only where lower and upper case both agree: the Credential Manager
    /// keeps the two small sigmas apart, and `k` and the Kelvin sign.
    fn same(&self, a: &str, b: &str) -> bool {
        let folder = |name: &str| name.split("\",\"").next().map(str::to_owned);
        if self.exact_folders && folder(a) != folder(b) {
            return false;
        }
        let folds = a.to_lowercase() == b.to_lowercase() && a.to_uppercase() == b.to_uppercase();
        a == b || (self.ignores_case && folds)
    }

    /// The place of the item that `target` finds.
    fn seen(&self, items: &[Item], target: &str) -> Option<usize> {
        items.iter().rposition(|i| self.same(&i.target, target))
    }
}

impl CredentialStoreApi for Stacked {
    fn vendor(&self) -> String {
        "stacked".to_owned()
    }

    fn id(&self) -> String {
        "stacked".to_owned()
    }

    fn build(&self, service: &str, user: &str, _: Option<&HashMap<&str, &str>>) -> Result<Entry> {
        Ok(Entry::new_with_credential(Arc::new(Named {
            store: self.clone(),
            service: service.to_owned(),
            user: user.to_owned(),
        })))
    }

    fn search(&self, _: &HashMap<&str, &str>) -> Result<Vec<Entry>> {
        let state = self.state.lock().unwrap();
        let seen = (state.items.iter().enumerate())
            .filter(|(at, item)| self.seen(&state.items, &item.target) == Some(*at));
        seen.map(|(_, item)| {
            let (user, service) = item.target.rsplit_once('.').unwrap();
            self.build(service, user, None)
        })
        .collect()
    }

    fn as_any(&self) -> &dyn Any {
        self
    }
}

/// A name in the store, stored or not.
#[derive(Debug)]
struct Named {
    store: Stacked,
    service: String,
    user: String,
}

impl Named {
    fn target(&self) -> String {
        format!("{}.{}", self.user, self.service)
    }

    fn item(&self) -> Result<Item> {
        let state = self.store.state.lock().unwrap();
        let at = self.store.seen(&state.items, &self.target());
        at.map(|at| state.items[at].clone()).ok_or(Error::NoEntry)
    }
}

impl CredentialApi for Named {
    fn set_secret(&self, secret: &[u8]) -> Result<()> {
        let target = self.target();
        let username = self.item().map_or(self.user.clone(), |i| i.username);
        let state = &mut *self.store.state.lock().unwrap();
        let full = state.room.is_some_and(|room| state.items.len() >= room);
        let items = &mut state.items;
        // The same spelling is written where it lies, even under another one that hides it.
        match items.iter_mut().find(|i| i.target == target) {
            Some(item) => item.secret = secret.to_vec(),
            None if full => {
                return Err(Error::PlatformFailure("no room".into()));
            }
            None => items.push(Item {
                target,
                username,
                secret: secret.to_vec(),
            }),
        }
        Ok(())
    }

    fn get_secret(&self) -> Result<Vec<u8>> {
        self.item().map(|i| i.secret)
    }

    fn get_attributes(&self) -> Result<HashMap<String, String>> {
        if self.store.state.lock().unwrap().refuse_attributes {
            return Err(Error::PlatformFailure("no answer".into()));
        }
        let item = self.item()?;
        let mut attributes = HashMap::from([("username".to_owned(), item.username)]);
        if !self.store.state.lock().unwrap().nameless {
            attributes.insert("target_name".to_owned(), item.target);
        }
        Ok(attributes)
    }

    fn delete_credential(&self) -> Result<()> {
        let mut state = self.store.state.lock().unwrap();
        let at = self.store.seen(&state.items, &self.target());
        let at = at.ok_or(Error::NoEntry)?;
        match &mut state.deletes_left {
            Some(0) => return Err(Error::PlatformFailure("no answer".into())),
            Some(left) => *left -= 1,
            None => {}
        }
        if !state.never_empty {
            state.items.remove(at);
        }
        Ok(())
    }

    fn get_credential(&self) -> Result<Option<Arc<Credential>>> {
        self.item().map(|_| None)
    }

    fn get_specifiers(&self) -> Option<(String, String)> {
        Some((self.service.clone(), self.user.clone()))
    }

    fn as_any(&self) -> &dyn Any {
        self
    }
}
