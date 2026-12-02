//! The transaction stores a run uses: the system's, at [`STATE_DIR`], and
//! the home directory's, at `<home>/`[`HOME_STATE_DIR`], when there is a
//! home. A change belongs to the home's store when the file it changes
//! (every link resolved) lies inside the home.

use super::state::{State, Transaction, next_txid};
use super::{FixError, HOME_STATE_DIR};
use crate::rootfs::RootFs;

/// The system store and, with a home, the home's.
#[derive(Debug, Clone)]
pub struct Stores {
    system: State,
    /// The home (links resolved) and its store.
    home: Option<(String, State)>,
}

impl Stores {
    /// The stores of the tree `fs` reads; `home` is a path inside it.
    pub fn new(fs: RootFs, home: Option<&str>) -> Self {
        let home = home.map(|home| {
            let lexical = home.trim_end_matches('/').to_owned();
            let resolved = fs
                .canonical(&lexical)
                .ok()
                .flatten()
                .and_then(|p| p.to_str().map(str::to_owned))
                .unwrap_or_else(|| lexical.clone());
            let dir = format!("{}/{HOME_STATE_DIR}", lexical.trim_end_matches('/'));
            (resolved, State::at(fs.clone(), dir))
        });
        Stores {
            system: State::new(fs),
            home,
        }
    }

    /// The system store.
    pub fn system(&self) -> &State {
        &self.system
    }

    /// The home's store, when there is a home.
    pub fn home(&self) -> Option<&State> {
        self.home.as_ref().map(|(_, state)| state)
    }

    /// Whether a path inside the root (links resolved) lies in the home.
    pub fn in_home(&self, path: &str) -> bool {
        self.home.as_ref().is_some_and(|(home, _)| {
            home == "/" || path.starts_with(&format!("{}/", home.trim_end_matches('/')))
        })
    }

    fn all(&self) -> impl Iterator<Item = &State> {
        std::iter::once(&self.system).chain(self.home())
    }

    /// A transaction id later than every transaction of both stores.
    pub(crate) fn new_txid(&self) -> String {
        next_txid(self.all().filter_map(State::newest_txid).max())
    }

    /// Completes interrupted transactions in both stores.
    pub fn recover(&self) -> Result<Vec<String>, FixError> {
        let mut recovered = Vec::new();
        for state in self.all() {
            recovered.extend(state.recover()?);
        }
        recovered.sort();
        Ok(recovered)
    }

    /// The transactions of both stores in id order, and the transaction
    /// directories whose journal does not verify.
    pub fn history(&self) -> Result<(Vec<Transaction>, Vec<String>), FixError> {
        let mut transactions = Vec::new();
        let mut damaged = Vec::new();
        for state in self.all() {
            let (found, bad) = state.history()?;
            transactions.extend(found);
            damaged.extend(bad);
        }
        transactions.sort_by(|a, b| a.txid.cmp(&b.txid));
        damaged.sort();
        Ok((transactions, damaged))
    }

    /// Undoes transaction `txid` from whichever store holds it, or the
    /// newest `applied` transaction of either store.
    pub fn undo(&self, txid: Option<&str>) -> Result<Transaction, FixError> {
        let chosen = match txid {
            Some(txid) => self
                .all()
                .find(|state| state.has_transaction(txid))
                .map(|state| (state, txid.to_owned())),
            None => self
                .all()
                .filter_map(|state| state.newest_applied().map(|id| (state, id)))
                .max_by(|a, b| a.1.cmp(&b.1)),
        };
        match chosen {
            Some((state, txid)) => state.undo(Some(&txid)),
            // Let the system store say why there is nothing to undo.
            None => self.system.undo(txid),
        }
    }
}
