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

#[cfg(test)]
mod tests {
    use std::os::unix::fs::MetadataExt;

    use super::*;
    use crate::fix::plan::{Action, Change, Owner};
    use crate::testutil::TempTree;

    /// Writes `path` with `before` and commits its edit to `after` as
    /// transaction `txid` of `state`.
    fn commit(tree: &TempTree, state: &State, txid: &str, path: &str, before: &str, after: &str) {
        tree.file(path, before);
        let meta = std::fs::metadata(tree.path(path)).unwrap();
        let change = Change {
            link: false,
            path: path.to_owned(),
            action: Action::Edit,
            ids: Vec::new(),
            before: before.into(),
            after: Some(after.into()),
            dirs: Vec::new(),
            destination: None,
            kind: None,
            owner: Owner {
                mode: meta.mode() & 0o7777,
                uid: meta.uid(),
                gid: meta.gid(),
            },
        };
        state.commit(txid, &[], &[change]).unwrap();
    }

    fn fs(tree: &TempTree) -> RootFs {
        RootFs::new(tree.root()).unwrap()
    }

    #[test]
    fn without_a_home_there_is_only_the_system_store() {
        let tree = TempTree::new();
        let stores = Stores::new(fs(&tree), None);
        assert_eq!(stores.system().dir(), "/var/lib/regolith-doctor");
        assert!(stores.home().is_none());
        assert!(!stores.in_home("/home/user/.config/x"));
        assert_eq!(stores.history().unwrap(), (Vec::new(), Vec::new()));
        assert!(stores.recover().unwrap().is_empty());
        assert_eq!(
            stores.undo(None).unwrap_err().to_string(),
            "there is no applied transaction"
        );
        assert_eq!(
            stores.undo(Some("T9")).unwrap_err().to_string(),
            "there is no transaction T9"
        );
    }

    #[test]
    fn the_home_is_known_by_its_real_path() {
        let tree = TempTree::new();
        tree.dir("/data/user").link("/home/user", "/data/user");
        // A trailing slash does not count; the store stays under the home
        // as named.
        let stores = Stores::new(fs(&tree), Some("/home/user/"));
        assert_eq!(
            stores.home().unwrap().dir(),
            "/home/user/.local/state/regolith-doctor"
        );
        assert!(stores.in_home("/data/user/.config/i3/config"));
        assert!(!stores.in_home("/home/user/.config/i3/config"));
        assert!(!stores.in_home("/data/username/x"));
        // A home that does not exist is taken as written.
        let stores = Stores::new(fs(&tree), Some("/home/gone"));
        assert!(stores.in_home("/home/gone/x"));
        // The root as the home holds everything.
        let stores = Stores::new(fs(&tree), Some("/"));
        assert!(stores.in_home("/etc/apt/sources.list"));
    }

    #[test]
    fn both_stores_are_listed_recovered_and_undone_together() {
        let tree = TempTree::new();
        tree.dir("/home/user");
        let stores = Stores::new(fs(&tree), Some("/home/user"));
        let home = stores.home().unwrap();
        commit(&tree, stores.system(), "T1", "/etc/a", "a\n", "A\n");
        commit(&tree, home, "T2", "/home/user/b", "b\n", "B\n");
        commit(&tree, stores.system(), "T3", "/etc/c", "c\n", "C\n");
        // A new id sorts after every transaction of both stores.
        assert!(stores.new_txid().as_str() > "T3");
        let (history, damaged) = stores.history().unwrap();
        let ids: Vec<&str> = history.iter().map(|t| t.txid.as_str()).collect();
        assert_eq!(ids, ["T1", "T2", "T3"]);
        assert!(damaged.is_empty());
        assert!(stores.recover().unwrap().is_empty());
        // The newest applied transaction of either store, then a chosen one.
        assert_eq!(stores.undo(None).unwrap().txid, "T3");
        assert_eq!(stores.undo(Some("T2")).unwrap().txid, "T2");
        assert_eq!(std::fs::read(tree.path("/home/user/b")).unwrap(), b"b\n");
        assert_eq!(stores.undo(None).unwrap().txid, "T1");
        assert_eq!(
            stores.undo(None).unwrap_err().to_string(),
            "there is no applied transaction"
        );
    }

    #[test]
    fn a_store_that_cannot_be_read_stops_the_listing() {
        let tree = TempTree::new();
        tree.file("/var/lib/regolith-doctor", "");
        let stores = Stores::new(fs(&tree), None);
        assert!(stores.history().is_err());
    }
}
