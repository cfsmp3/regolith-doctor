//! Plans: what the fixes of one run change, file by file.

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use super::stores::Stores;
use super::{Command, Edit, FixError, PLAN_SCHEMA_VERSION, Proposal, Reason, Repair};
use crate::edit::{
    self, EditError, apt_conf as conf_edit, extended_states, sources as source_edit,
};
use crate::finding::Session;
use crate::finding::{Finding, FixClass};
use crate::id::CheckId;
use crate::probe::action::{Kind, SessionAction};
use crate::registry::{Context, Registry};
use crate::session::settings::Layers;
use crate::sources::{self, Format, is_false, is_true};
use crate::{apt_conf, diff, report, sha256};

/// What a change does to its file.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Action {
    /// The file gets new bytes.
    Edit,
    /// The file is removed.
    Remove,
    /// The file is created: nothing may sit at its path, every existing
    /// directory above it must be a directory and no component of its path
    /// a link. It gets mode [`CREATED_MODE`]; the directories missing above
    /// it are made with mode [`CREATED_DIR_MODE`].
    Create,
    /// The file is renamed, unchanged: nothing may sit at its destination
    /// and no component of either path may be a link. The directories
    /// missing above the destination are made with mode
    /// [`CREATED_DIR_MODE`].
    Move,
}

/// The word a plan document gives a change besides its action: `kind`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum ChangeKind {
    /// The file is moved (the action again).
    Move,
    /// The archive keyring's bytes are replaced by the keyring the doctor
    /// carries ([`Edit::Replace`]).
    KeyringReplaced,
    /// The invalid entries of a saved notification queue are dropped.
    NotificationQueueReplaced,
}

impl ChangeKind {
    /// The kind's word.
    pub fn as_str(self) -> &'static str {
        match self {
            ChangeKind::Move => "move",
            ChangeKind::KeyringReplaced => "keyring-replaced",
            ChangeKind::NotificationQueueReplaced => "notification-queue-replaced",
        }
    }
}

impl std::fmt::Display for ChangeKind {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.as_str())
    }
}

/// The mode of a file a fix creates.
pub const CREATED_MODE: u32 = 0o644;

/// The mode of a directory a fix creates.
pub const CREATED_DIR_MODE: u32 = 0o755;

/// Owner, group and permission bits of a file.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Owner {
    pub mode: u32,
    pub uid: u32,
    pub gid: u32,
}

/// A file as the plan read it.
#[derive(Debug, Clone)]
struct Original {
    link: bool,
    bytes: Vec<u8>,
    owner: Owner,
    hardlinked: bool,
    /// The file does not exist; a change creates it.
    absent: bool,
    /// For an absent file, the directories missing above it.
    dirs: Vec<String>,
}

/// One finding of a plan and what fixing it takes.
#[derive(Debug, Clone)]
pub struct Item {
    /// The finding.
    pub finding: Finding,
    /// Its edits, or why it has none.
    pub outcome: Outcome,
    /// The command that fixes it, for a finding fixed by a command.
    pub command: Option<Command>,
    /// The resource lines that fix it, for a finding fixed by adding
    /// resources.
    pub resources: Option<Vec<String>>,
}

/// What fixing a finding takes.
#[derive(Debug, Clone)]
pub enum Outcome {
    /// Edits of files, each named by its path inside the root with every
    /// link resolved.
    Edits(Vec<(String, Edit)>),
    /// No edit is made, for this reason.
    Manual(Reason),
    /// The doctor performs this action in the running session.
    Action(SessionAction),
}

impl Item {
    /// Whether the finding's fix is guided, so it needs confirmation.
    pub fn is_guided(&self) -> bool {
        self.finding
            .fixes
            .first()
            .is_some_and(|f| f.class == FixClass::Guided)
    }

    /// Whether the fix edits a file.
    pub fn has_edits(&self) -> bool {
        matches!(self.outcome, Outcome::Edits(_))
    }

    /// The files the fix edits.
    pub fn paths(&self) -> Vec<&str> {
        let mut paths: Vec<&str> = match &self.outcome {
            Outcome::Edits(edits) => edits.iter().map(|(p, _)| p.as_str()).collect(),
            Outcome::Manual(_) | Outcome::Action(_) => Vec::new(),
        };
        paths.sort_unstable();
        paths.dedup();
        paths
    }

    fn touches(&self, path: &str) -> bool {
        matches!(&self.outcome, Outcome::Edits(edits) if edits.iter().any(|(p, _)| p == path))
    }

    /// The first evidence path and line of the finding.
    pub fn location(&self) -> (Option<&str>, Option<u32>) {
        self.finding
            .evidence
            .first()
            .map_or((None, None), |e| (e.path.as_deref(), e.line))
    }
}

/// The change of one file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Change {
    pub(crate) link: bool,
    /// The file, as a path inside the root with every link resolved.
    pub path: String,
    /// What happens to it.
    pub action: Action,
    /// The checks whose fixes the change carries, sorted.
    pub ids: Vec<CheckId>,
    /// Its bytes now.
    pub before: Vec<u8>,
    /// Its new bytes; `None` when it is removed.
    pub after: Option<Vec<u8>>,
    /// For a created file, the directories missing above it; for a moved
    /// one, those missing above its destination; outermost first, when the
    /// plan was made.
    pub dirs: Vec<String>,
    /// For a moved file, where it goes, as a path inside the root with
    /// every link resolved.
    pub destination: Option<String>,
    /// For a file replaced whole, the word of its replacement.
    pub kind: Option<ChangeKind>,
    pub(crate) owner: Owner,
}

impl Change {
    /// SHA-256 of the current bytes; `None` for a file that is created.
    pub fn before_sha256(&self) -> Option<String> {
        (self.action != Action::Create).then(|| sha256::hex(&self.before))
    }

    /// SHA-256 of the new bytes; `None` when the file is removed.
    pub fn after_sha256(&self) -> Option<String> {
        self.after.as_deref().map(sha256::hex)
    }

    /// The diff of the change, relative to the root: a unified diff, or a
    /// git rename for a move.
    pub fn diff(&self) -> Vec<u8> {
        let relative = self.path.trim_start_matches('/');
        match (self.action, &self.after, &self.destination) {
            (Action::Move, _, Some(to)) => {
                diff::renamed(relative.as_bytes(), to.trim_start_matches('/').as_bytes())
            }
            (Action::Create, Some(after), _) if self.link => {
                let mut patch = diff::git_header(relative.as_bytes());
                patch.extend(b"new file mode 120000\n");
                patch.extend(diff::created(relative.as_bytes(), after));
                patch
            }
            (Action::Create, Some(after), _) if after.is_empty() => {
                let mut patch = diff::git_header(relative.as_bytes());
                patch.extend(b"new file mode 100644\n");
                patch
            }
            (Action::Create, Some(after), _) => diff::created(relative.as_bytes(), after),
            (Action::Remove, None, _) if self.link => {
                let mut patch = diff::git_header(relative.as_bytes());
                patch.extend(b"deleted file mode 120000\n");
                patch.extend(diff::unified(relative.as_bytes(), &self.before, None));
                patch
            }
            _ => diff::unified(relative.as_bytes(), &self.before, self.after.as_deref()),
        }
    }

    /// The change as it appears in a plan document.
    pub fn doc(&self) -> ChangeDoc {
        let moved = self.action == Action::Move;
        ChangeDoc {
            path: self.path.clone(),
            action: self.action,
            ids: self.ids.clone(),
            before_sha256: self.before_sha256(),
            after_sha256: self.after_sha256(),
            dirs: if moved { Vec::new() } else { self.dirs.clone() },
            kind: if moved {
                Some(ChangeKind::Move)
            } else {
                self.kind
            },
            source: moved.then(|| self.path.clone()),
            destination: self.destination.clone().filter(|_| moved),
            directories: moved.then(|| self.dirs.clone()),
            mode: moved.then(|| format!("{:04o}", self.owner.mode)),
        }
    }
}

/// The JSON form of a plan, as `fix --dry-run --json` prints it and
/// `fix --plan` reads it back.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PlanDoc {
    /// [`PLAN_SCHEMA_VERSION`].
    pub schema_version: u32,
    /// The root the plan was made for, as an absolute host path.
    pub root: String,
    /// The checks the plan was made from.
    #[serde(default)]
    pub ids: Vec<CheckId>,
    /// One change per file, by the byte order of the paths.
    pub changes: Vec<ChangeDoc>,
    /// The findings fixed by hand.
    pub manual: Vec<ManualDoc>,
    /// The actions the doctor performs in the running session.
    #[serde(default)]
    pub actions: Vec<ActionDoc>,
}

/// An action of a [`PlanDoc`]: one per check, kind and target.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ActionDoc {
    /// The check whose findings it fixes.
    pub id: CheckId,
    /// The window manager session it acts on.
    pub session: Session,
    /// `reload` or `restart-unit`.
    pub kind: Kind,
    /// The IPC socket path for a reload, the unit for a restart.
    pub target: String,
    /// What the action does.
    pub message: String,
    /// The IPC socket path of the session it was planned in; the action
    /// is performed only while that session still answers there.
    pub socket: String,
}

impl ActionDoc {
    /// The action it describes.
    pub fn action(&self) -> SessionAction {
        SessionAction {
            kind: self.kind,
            session: self.session,
            target: self.target.clone(),
            socket: self.socket.clone(),
        }
    }
}

/// One change of a [`PlanDoc`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ChangeDoc {
    /// The file, as a path inside the root.
    pub path: String,
    /// `edit`, `remove` or `create`.
    pub action: Action,
    /// The checks whose fixes it carries.
    pub ids: Vec<CheckId>,
    /// SHA-256 of the file's current bytes; `null` when it is created.
    pub before_sha256: Option<String>,
    /// SHA-256 of its new bytes; `null` when it is removed.
    pub after_sha256: Option<String>,
    /// For `create`: the directories it makes, outermost first.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub dirs: Vec<String>,
    /// For `move`: the action again; for a keyring replaced whole,
    /// `keyring-replaced`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub kind: Option<ChangeKind>,
    /// For `move`: the file moved, as `path`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source: Option<String>,
    /// For `move`: where it goes, links resolved.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub destination: Option<String>,
    /// For `move`: the directories it makes, outermost first.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub directories: Option<Vec<String>>,
    /// For `move`: the file's permission bits, in octal.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mode: Option<String>,
}

/// A finding a plan leaves to the user.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ManualDoc {
    /// The check.
    pub id: CheckId,
    /// The finding's file, as a path inside the root.
    pub path: Option<String>,
    /// Its line.
    pub line: Option<u32>,
    /// Why no edit is made.
    pub reason: Reason,
    /// The finding's message.
    #[serde(default)]
    pub message: String,
    /// The command that fixes the finding, when it is fixed by running one.
    #[serde(default)]
    pub command: Option<String>,
    /// The command that undoes `command`.
    #[serde(default)]
    pub undo_command: Option<String>,
    /// The resource lines (`name: value`) that fix the finding, when it is
    /// fixed by adding resources.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub resources: Option<Vec<String>>,
}

/// A fix that was not applied.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Skip {
    /// The plan item.
    pub item: usize,
    /// The file it could not change.
    pub path: String,
    /// Why.
    pub reason: Reason,
    /// For a file that could not be created, what is in the way, as a
    /// sentence ("/home/user/.config/regolith3 is a symbolic link to …").
    pub detail: Option<String>,
}

/// What [`Plan::apply`] did.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Applied {
    /// The (first) transaction, when anything was written.
    pub transaction: Option<String>,
    /// Every transaction written, in order: the system's, then the home's.
    pub transactions: Vec<String>,
    /// The changes written, in the order they were made.
    pub changes: Vec<Change>,
    /// The accepted fixes that were not applied: the doctor's rights did
    /// not allow them, or a file they create could not be made.
    pub skipped: Vec<Skip>,
}

/// The fixes of one run of the checks that have them, against one root.
#[derive(Debug)]
pub struct Plan {
    root: String,
    ids: Vec<CheckId>,
    items: Vec<Item>,
    files: BTreeMap<String, Original>,
    /// The destination of each file a fix moves, with the directories
    /// missing above it.
    moves: BTreeMap<String, (String, Vec<String>)>,
    warnings: Vec<String>,
    /// Actions of a stored plan that this plan does not have.
    stale_actions: Vec<ActionDoc>,
    /// Actions of a stored plan left to the user.
    manual_actions: Vec<ManualDoc>,
}

impl Plan {
    /// Runs the checks `ids` (every check with file fixes when empty) and
    /// gathers their proposals. Unknown ids are skipped; callers check them.
    pub fn build(cx: &Context, registry: &Registry, ids: &[CheckId]) -> Result<Plan, FixError> {
        let mut selected = Vec::new();
        let mut proposals: Vec<Proposal> = Vec::new();
        let mut run = crate::registry::CheckRun::default();
        for check in registry.iter() {
            let id = check.info().id;
            let wanted = if ids.is_empty() {
                check.has_file_fixes() || check.has_commands() || check.has_actions()
            } else {
                ids.contains(&id)
            };
            if !wanted {
                continue;
            }
            selected.push(id);
            let found = check
                .fixes_in(cx, &mut run)
                .map_err(|e| FixError::Plan(format!("{id} failed to run: {e}")))?;
            proposals.extend(found);
        }
        // On Fedora Atomic, dnf commands and advice become rpm-ostree's,
        // as in a report (see [`atomic`](crate::atomic)).
        if crate::atomic::is_atomic(&cx.fs).unwrap_or(false) {
            proposals = proposals.into_iter().map(crate::atomic::proposal).collect();
        }
        proposals.sort_by(|a, b| {
            report::order_keeping(&a.finding, &b.finding, |id| registry.keeps_order(id))
        });
        let root = fs::canonicalize(cx.fs.root())
            .unwrap_or_else(|_| cx.fs.root().to_owned())
            .to_string_lossy()
            .into_owned();
        let mut plan = Plan {
            root,
            ids: selected,
            items: Vec::new(),
            files: BTreeMap::new(),
            moves: BTreeMap::new(),
            warnings: Vec::new(),
            stale_actions: Vec::new(),
            manual_actions: Vec::new(),
        };
        let mut protected = None;
        for proposal in proposals {
            let mut command = None;
            let mut resources = None;
            let outcome = match proposal.repair {
                Repair::None => Outcome::Manual(Reason::Manual),
                Repair::Refused(reason) => Outcome::Manual(reason),
                Repair::Command(c) => {
                    command = Some(c);
                    Outcome::Manual(Reason::Manual)
                }
                // An action needs the session it was found in, answering
                // now; a replayed session cannot be acted on.
                Repair::Action(action) if cx.probes.is_live() => Outcome::Action(action),
                Repair::Action(_) => Outcome::Manual(Reason::NeedsSession),
                Repair::Resources(lines) => {
                    resources = Some(lines);
                    Outcome::Manual(Reason::Manual)
                }
                Repair::Edits(edits) => {
                    let protected = protected.get_or_insert_with(|| administrator_dirs(cx));
                    plan.resolve(cx, &proposal.finding, edits, protected)?
                }
            };
            plan.items.push(Item {
                finding: proposal.finding,
                outcome,
                command,
                resources,
            });
        }
        plan.settle_moves();
        plan.drop_failing_edits();
        plan.check_sources(cx)?;
        Ok(plan)
    }

    /// One change per file: a file that a fix moves takes no other edit,
    /// and no other move. The first move of a file, in the order of the
    /// report, wins; every other fix that touches the file is left to the
    /// user (`file-moved`).
    fn settle_moves(&mut self) {
        let mut moved: BTreeMap<String, String> = BTreeMap::new();
        for item in &self.items {
            if let Outcome::Edits(list) = &item.outcome {
                for (path, edit) in list {
                    if let Some(to) = edit.move_destination() {
                        moved.entry(path.clone()).or_insert_with(|| to.clone());
                    }
                }
            }
        }
        let mut first: BTreeSet<String> = BTreeSet::new();
        for item in &mut self.items {
            let Outcome::Edits(list) = &item.outcome else {
                continue;
            };
            let conflict = list.iter().any(|(path, edit)| {
                moved
                    .get(path)
                    .is_some_and(|to| edit.move_destination() != Some(to))
            });
            if conflict {
                item.outcome = Outcome::Manual(Reason::FileMoved);
            } else {
                for (path, edit) in list {
                    if edit.move_destination().is_some() {
                        first.insert(path.clone());
                    }
                }
            }
        }
        self.moves.retain(|path, _| first.contains(path));
    }

    /// Where a move to `to` lands: the path with the links of its existing
    /// directories resolved, and the directories missing above it,
    /// outermost first. `destination-exists` when anything sits there (a
    /// link that leads nowhere included), `occupied` when something other
    /// than a directory is in the way of the directories.
    fn destination(
        cx: &Context,
        to: &str,
    ) -> Result<Result<(String, Vec<String>), Reason>, FixError> {
        let error = |e: crate::FsError| FixError::Plan(e.to_string());
        let to = lexical(to);
        if cx.fs.entry_exists(&to).map_err(error)? {
            return Ok(Err(Reason::DestinationExists));
        }
        let parts: Vec<&str> = to.split('/').filter(|p| !p.is_empty()).collect();
        let Some((name, dirs)) = parts.split_last() else {
            return Ok(Err(Reason::DestinationExists));
        };
        let join = |parts: &[&str]| format!("/{}", parts.join("/"));
        let mut existing = dirs.len();
        while existing > 0 && !cx.fs.entry_exists(join(&dirs[..existing])).map_err(error)? {
            existing -= 1;
        }
        let base = join(&dirs[..existing]);
        let resolved = match cx.fs.canonical(&base).map_err(error)? {
            Some(resolved) if cx.fs.kind(&resolved).map_err(error)? == crate::FileKind::Dir => {
                resolved
            }
            _ => return Ok(Err(Reason::Occupied)),
        };
        let mut at = resolved;
        let mut missing = Vec::new();
        for part in &dirs[existing..] {
            at.push(part);
            missing.push(at.to_string_lossy().into_owned());
        }
        at.push(name);
        let destination = at.to_string_lossy().into_owned();
        if destination != to && cx.fs.entry_exists(&destination).map_err(error)? {
            return Ok(Err(Reason::DestinationExists));
        }
        Ok(Ok((destination, missing)))
    }

    /// Resolves the files of a fix and reads each one once.
    fn resolve(
        &mut self,
        cx: &Context,
        finding: &Finding,
        edits: Vec<super::FileEdit>,
        protected: &BTreeSet<String>,
    ) -> Result<Outcome, FixError> {
        let mut resolved = Vec::new();
        for mut edit in edits {
            let error = |e: &dyn std::fmt::Display| FixError::Plan(e.to_string());
            let protected_path = |path: &str| {
                let path = Path::new(path);
                protected.iter().any(|dir| path.starts_with(dir))
            };
            if protected_path(&lexical(&edit.path)) {
                return Ok(Outcome::Manual(Reason::Manual));
            }
            let link = matches!(edit.edit, Edit::MoveLink { .. } | Edit::RemoveLink { .. });
            if matches!(edit.edit, Edit::CreateLink { .. }) {
                let path = lexical(&edit.path);
                let parent = Path::new(&path).parent().unwrap_or(Path::new("/"));
                let resolved = cx.fs.canonical(parent).map_err(|e| error(&e))?;
                if resolved.is_some() && resolved.as_deref() != Some(parent) {
                    return Ok(Outcome::Manual(Reason::ThroughLink));
                }
            }
            if link {
                let path = lexical(&edit.path);
                let parent = Path::new(&path).parent();
                if cx
                    .fs
                    .canonical(parent.unwrap_or(Path::new("/")))
                    .map_err(|e| error(&e))?
                    .as_deref()
                    != parent
                    || !cx.fs.is_link(&path).map_err(|e| error(&e))?
                {
                    return Ok(Outcome::Manual(Reason::ThroughLink));
                }
            }
            if let Some(to) = edit.edit.move_destination() {
                if protected_path(&lexical(to)) {
                    return Ok(Outcome::Manual(Reason::Manual));
                }
                let path = lexical(&edit.path);
                if link {
                    let parent = Path::new(&path).parent();
                    if parent != Path::new(to).parent() {
                        return Ok(Outcome::Manual(Reason::ThroughLink));
                    }
                } else {
                    let canonical = cx.fs.canonical(&path).map_err(|e| error(&e))?;
                    if canonical.as_deref() != Some(Path::new(&path)) {
                        return Ok(Outcome::Manual(if canonical.is_some() {
                            Reason::ThroughLink
                        } else {
                            Reason::Manual
                        }));
                    }
                }
                match Plan::destination(cx, to)? {
                    Ok((destination, dirs)) => {
                        self.moves.insert(path, (destination.clone(), dirs));
                        edit.edit = if link {
                            Edit::MoveLink { to: destination }
                        } else {
                            Edit::Move { to: destination }
                        };
                    }
                    Err(reason) => return Ok(Outcome::Manual(reason)),
                }
            }
            // A file to create is named by its path as given: what sits
            // there, if anything, is looked at when the plan is applied.
            let canonical = match edit.edit {
                Edit::Create { .. } | Edit::CreateLink { .. } => None,
                Edit::MoveLink { .. } | Edit::RemoveLink { .. } => {
                    Some(PathBuf::from(lexical(&edit.path)))
                }
                _ => cx.fs.canonical(&edit.path).map_err(|e| error(&e))?,
            };
            let creates = matches!(
                edit.edit,
                Edit::Create { .. } | Edit::Append { .. } | Edit::CreateLink { .. }
            );
            let Some(path) = canonical.and_then(|p| p.to_str().map(str::to_owned)) else {
                if creates {
                    let path = lexical(&edit.path);
                    if !self.files.contains_key(&path) {
                        let dirs = missing_dirs(cx, &path).map_err(|e| error(&e))?;
                        self.files.insert(
                            path.clone(),
                            Original {
                                link: matches!(edit.edit, Edit::CreateLink { .. }),
                                bytes: Vec::new(),
                                owner: Owner {
                                    mode: CREATED_MODE,
                                    uid: 0,
                                    gid: 0,
                                },
                                hardlinked: false,
                                absent: true,
                                dirs,
                            },
                        );
                    }
                    resolved.push((path, edit.edit));
                    continue;
                }
                self.warnings.push(format!(
                    "{}: {} cannot be edited: it does not lead to a file",
                    finding.id, edit.path
                ));
                return Ok(Outcome::Manual(Reason::Manual));
            };
            if protected_path(&path) {
                return Ok(Outcome::Manual(Reason::Manual));
            }
            if !self.files.contains_key(&path) {
                let host = cx.fs.host_path(&path).map_err(|e| error(&e))?;
                let meta = fs::symlink_metadata(&host).map_err(|e| error(&e))?;
                if if link {
                    !meta.is_symlink()
                } else {
                    !meta.is_file()
                } {
                    return Ok(Outcome::Manual(Reason::Manual));
                }
                let bytes = super::state::read_entry(&host, link)
                    .map_err(|e| FixError::Plan(format!("cannot read {path}: {e}")))?;
                self.files.insert(
                    path.clone(),
                    Original {
                        link,
                        bytes,
                        owner: Owner {
                            mode: meta.mode() & 0o7777,
                            uid: meta.uid(),
                            gid: meta.gid(),
                        },
                        hardlinked: meta.nlink() > 1,
                        absent: false,
                        dirs: Vec::new(),
                    },
                );
            }
            resolved.push((path, edit.edit));
        }
        if resolved.iter().any(|(p, _)| self.files[p].hardlinked) {
            return Ok(Outcome::Manual(Reason::Hardlinked));
        }
        Ok(Outcome::Edits(resolved))
    }

    /// Turns a fix whose edit cannot be made into a manual item, with a
    /// warning, so that one odd file does not stop the others.
    fn drop_failing_edits(&mut self) {
        loop {
            let all = self.all();
            let failing = self.files.iter().find_map(|(path, _)| {
                self.render_file(path, &all)
                    .err()
                    .map(|e| (path.clone(), e))
            });
            let Some((path, error)) = failing else {
                return;
            };
            for item in &mut self.items {
                if item.touches(&path) {
                    self.warnings
                        .push(format!("{}: cannot edit {path}: {error}", item.finding.id));
                    item.outcome = Outcome::Manual(Reason::Manual);
                }
            }
        }
    }

    /// Checks what the source fixes do to the sources apt reads as a
    /// whole. Two enabled entries that come to configure one source (URI
    /// up to one trailing slash, and suite) without doing so before:
    ///
    /// - with different `Signed-By` values (a missing one counting as a
    ///   value), apt would refuse to read any source, so the later fix, in
    ///   the order of the report, is left to the user
    ///   (`conflicting-signed-by`);
    /// - otherwise apt reads the source twice and warns about it, which
    ///   is better than the broken entry the fix repairs; the plan says
    ///   which entries to merge.
    fn check_sources(&mut self, cx: &Context) -> Result<(), FixError> {
        let error = |e: &dyn std::fmt::Display| FixError::Plan(e.to_string());
        let mut files = Vec::new();
        for (path, format) in sources::live_files(&cx.fs).map_err(|e| error(&e))? {
            let Some(text) = cx.fs.read_to_string(&path).map_err(|e| error(&e))? else {
                continue;
            };
            let canonical = cx
                .fs
                .canonical(&path)
                .map_err(|e| error(&e))?
                .and_then(|p| p.to_str().map(str::to_owned));
            files.push(LiveSource {
                path,
                format,
                canonical,
                text,
            });
        }
        let edits_sources = |item: &Item| {
            matches!(&item.outcome, Outcome::Edits(edits)
                if edits.iter().any(|(_, e)| matches!(e, Edit::Source { .. })))
        };
        let mut accepted: Vec<bool> = self
            .items
            .iter()
            .map(|item| item.has_edits() && !edits_sources(item))
            .collect();
        let before = self.source_readers(&files, &accepted);
        let shared_before = shared_pairs(&before);
        for index in 0..self.items.len() {
            if !edits_sources(&self.items[index]) {
                continue;
            }
            accepted[index] = true;
            let with = self.source_readers(&files, &accepted);
            let conflicts: Vec<String> = with
                .iter()
                .filter(|(_, readers)| {
                    pairs(readers).any(|(a, b)| {
                        a.signed_by != b.signed_by && !shared_before.contains(&(a.id, b.id))
                    })
                })
                .map(|(source, readers)| describe(source, readers))
                .collect();
            if conflicts.is_empty() {
                continue;
            }
            accepted[index] = false;
            let item = &mut self.items[index];
            self.warnings.push(format!(
                "{}: the fix{} is left to you: apt would then read {} with different Signed-By values, and refuse to read any source; keep one entry for it",
                item.finding.id,
                place(item),
                conflicts.join("; ")
            ));
            item.outcome = Outcome::Manual(Reason::ConflictingSignedBy);
        }
        let after = self.source_readers(&files, &accepted);
        for (source, readers) in &after {
            if pairs(readers).any(|(a, b)| !shared_before.contains(&(a.id, b.id))) {
                self.warnings.push(format!(
                    "after these fixes apt reads {} from more than one entry and warns about it; keep one of them",
                    describe(source, readers)
                ));
            }
        }
        Ok(())
    }

    /// Each `deb` source (URI up to one trailing slash, and suite) of the
    /// live source files under the accepted items, with the enabled
    /// entries that configure it.
    fn source_readers(&self, files: &[LiveSource], accepted: &[bool]) -> Readers {
        let mut readers = Readers::new();
        for (file_index, file) in files.iter().enumerate() {
            let rendered = file
                .canonical
                .as_deref()
                .filter(|c| self.files.contains_key(*c))
                .and_then(|c| self.render_file(c, accepted).ok().flatten());
            let text = match rendered {
                Some(Rendered { after: None, .. }) => continue,
                Some(Rendered {
                    after: Some(bytes), ..
                }) => String::from_utf8_lossy(&bytes).into_owned(),
                None => file.text.clone(),
            };
            // Edits change entries but never add or remove one, so an
            // entry is known by its file and its rank in it.
            for (rank, entry) in sources::parse(&file.path, file.format, &text)
                .iter()
                .enumerate()
            {
                if !entry.is_enabled() {
                    continue;
                }
                let reader = Reader {
                    id: (file_index, rank),
                    at: format!("{}:{}", entry.path, entry.line),
                    signed_by: entry
                        .options
                        .signed_by
                        .as_ref()
                        .map(|s| s.value.written.clone()),
                };
                for combination in entry.deb_combinations() {
                    let uri = combination.uri;
                    let uri = uri.strip_suffix('/').unwrap_or(uri);
                    let list = readers
                        .entry((uri.to_owned(), combination.suite.to_owned()))
                        .or_default();
                    if !list.iter().any(|r| r.id == reader.id) {
                        list.push(reader.clone());
                    }
                }
            }
        }
        readers
    }

    /// The root, as an absolute host path.
    pub fn root(&self) -> &str {
        &self.root
    }

    /// The items, one per finding, in the order of `check`'s report.
    pub fn items(&self) -> &[Item] {
        &self.items
    }

    /// Problems met while planning, for people.
    pub fn warnings(&self) -> &[String] {
        &self.warnings
    }

    /// Every item that has edits, accepted.
    pub fn all(&self) -> Vec<bool> {
        self.items.iter().map(Item::has_edits).collect()
    }

    /// The indices of the items with edits, in the order their fixes are
    /// confirmed: by the first file they change, then as the report orders
    /// findings.
    pub fn confirmation_order(&self) -> Vec<usize> {
        let mut order: Vec<usize> = (0..self.items.len())
            .filter(|&i| self.items[i].has_edits())
            .collect();
        order.sort_by_key(|&i| self.items[i].paths().first().map(|p| p.to_string()));
        order
    }

    /// The changes the accepted items make, one per file, by the byte
    /// order of the paths. `accepted` has one entry per item.
    pub fn changes(&self, accepted: &[bool]) -> Result<Vec<Change>, EditError> {
        let mut changes = Vec::new();
        for (path, original) in &self.files {
            let Some(Rendered {
                after,
                ids,
                destination,
                kind,
            }) = self.render_file(path, accepted)?
            else {
                continue;
            };
            if let Some(destination) = destination {
                let dirs = self
                    .moves
                    .get(path)
                    .map(|(_, dirs)| dirs.clone())
                    .unwrap_or_default();
                changes.push(Change {
                    link: original.link,
                    path: path.clone(),
                    action: Action::Move,
                    ids,
                    before: original.bytes.clone(),
                    after,
                    dirs,
                    destination: Some(destination),
                    kind: None,
                    owner: original.owner,
                });
                continue;
            }
            if !original.absent && after.as_deref() == Some(original.bytes.as_slice()) {
                continue;
            }
            changes.push(Change {
                link: original.link,
                path: path.clone(),
                action: match (&after, original.absent) {
                    (Some(_), true) => Action::Create,
                    (Some(_), false) => Action::Edit,
                    (None, _) => Action::Remove,
                },
                ids,
                before: original.bytes.clone(),
                after,
                dirs: original.dirs.clone(),
                destination: None,
                kind,
                owner: original.owner,
            });
        }
        Ok(changes)
    }

    /// The new contents of one file under the accepted items; `None` when
    /// no accepted item touches it.
    fn render_file(&self, path: &str, accepted: &[bool]) -> Result<Option<Rendered>, EditError> {
        let mut edits = Vec::new();
        let mut ids = Vec::new();
        for (item, _) in self.items.iter().zip(accepted).filter(|(_, a)| **a) {
            if let Outcome::Edits(list) = &item.outcome {
                for (p, edit) in list {
                    if p == path {
                        edits.push(edit);
                        ids.push(item.finding.id);
                    }
                }
            }
        }
        if edits.is_empty() {
            return Ok(None);
        }
        ids.sort_unstable();
        ids.dedup();
        let original = &self.files[path];
        if edits
            .iter()
            .any(|edit| matches!(edit, Edit::RemoveLink { .. }))
        {
            if !original.link
                || !edits.iter().all(|edit| {
                    matches!(edit, Edit::RemoveLink { target }
                if target.as_os_str().as_encoded_bytes() == original.bytes)
                })
            {
                return Err(EditError::MovedAndEdited);
            }
            return Ok(Some(Rendered {
                after: None,
                ids,
                destination: None,
                kind: None,
            }));
        }
        let moves: Vec<&String> = edits
            .iter()
            .filter_map(|edit| edit.move_destination())
            .collect();
        if let Some(first) = moves.first() {
            if moves.len() != edits.len() || moves.iter().any(|to| to != first) {
                return Err(EditError::MovedAndEdited);
            }
            return Ok(Some(Rendered {
                after: Some(original.bytes.clone()),
                ids,
                destination: Some((*first).clone()),
                kind: None,
            }));
        }
        if edits
            .iter()
            .any(|edit| matches!(edit, Edit::CreateLink { .. }))
        {
            let Edit::CreateLink { target } = edits[0] else {
                return Err(EditError::Overlap);
            };
            if !original.link || !original.absent || edits.iter().any(|edit| *edit != edits[0]) {
                return Err(EditError::Overlap);
            }
            return Ok(Some(Rendered {
                after: Some(target.as_bytes().to_vec()),
                ids,
                destination: None,
                kind: None,
            }));
        }
        let after = render(&original.bytes, original.absent, &edits)?;
        let kind = edits.iter().find_map(|edit| match edit {
            Edit::Replace { kind, .. } => Some(*kind),
            _ => None,
        });
        Ok(Some(Rendered {
            after,
            ids,
            destination: None,
            kind,
        }))
    }

    /// The patch of `changes`. Once a move is among them, every change
    /// opens with a `diff --git` line, so that `patch` does not read an
    /// edit after a rename as part of it.
    pub fn diff(changes: &[Change]) -> Vec<u8> {
        Self::file_diffs(changes).concat()
    }

    /// The patch of `changes` cut into each change's part, in order: what
    /// [`Plan::diff`] prints for that file, from its header lines to the
    /// next file's.
    pub fn file_diffs(changes: &[Change]) -> Vec<Vec<u8>> {
        let empty_create =
            |c: &Change| c.action == Action::Create && c.after.as_deref() == Some(b"");
        let git = changes
            .iter()
            .any(|c| c.action == Action::Move || c.link || empty_create(c));
        changes
            .iter()
            .map(|change| {
                let mut out = Vec::new();
                if git && change.action != Action::Move && !change.link && !empty_create(change) {
                    out.extend(diff::git_header(
                        change.path.trim_start_matches('/').as_bytes(),
                    ));
                }
                out.extend(change.diff());
                out
            })
            .collect()
    }

    /// The plan document for `changes`.
    pub fn doc(&self, changes: &[Change]) -> PlanDoc {
        PlanDoc {
            schema_version: PLAN_SCHEMA_VERSION,
            root: self.root.clone(),
            ids: self.ids.clone(),
            changes: changes.iter().map(Change::doc).collect(),
            manual: self.manual_docs(),
            actions: self.action_docs(),
        }
    }

    /// The actions of the plan, one per check, kind and target, in the
    /// order of the items.
    pub fn action_docs(&self) -> Vec<ActionDoc> {
        let mut docs: Vec<ActionDoc> = Vec::new();
        for item in &self.items {
            let Outcome::Action(action) = &item.outcome else {
                continue;
            };
            let id = item.finding.id;
            let known = docs
                .iter()
                .any(|d| d.id == id && d.kind == action.kind && d.target == action.target);
            if !known {
                docs.push(ActionDoc {
                    id,
                    session: action.session,
                    kind: action.kind,
                    target: action.target.clone(),
                    message: action.describe(),
                    socket: action.socket.clone(),
                });
            }
        }
        docs
    }

    /// Takes the actions out of the plan and leaves them to the user with
    /// the reason `needs-session`: the session to act on is not there.
    pub fn without_session(&mut self) {
        for item in &mut self.items {
            if matches!(item.outcome, Outcome::Action(_)) {
                item.outcome = Outcome::Manual(Reason::NeedsSession);
            }
        }
    }

    /// The items left to the user, as plan entries.
    pub fn manual_docs(&self) -> Vec<ManualDoc> {
        self.items
            .iter()
            .filter_map(|item| match item.outcome {
                Outcome::Manual(reason) => {
                    let (path, line) = item.location();
                    Some(ManualDoc {
                        id: item.finding.id,
                        path: path.map(str::to_owned),
                        line,
                        reason,
                        message: item.finding.message.clone(),
                        command: item.command.as_ref().map(|c| c.command.clone()),
                        undo_command: item.command.as_ref().and_then(|c| c.undo.clone()),
                        resources: item.resources.clone(),
                    })
                }
                Outcome::Edits(_) | Outcome::Action(_) => None,
            })
            .chain(self.manual_actions.iter().cloned())
            .collect()
    }

    /// The actions of the stored plan given to [`Plan::verify`] that this
    /// plan does not have: their session no longer answers where it did,
    /// or their findings are gone.
    pub fn stale_actions(&self) -> &[ActionDoc] {
        &self.stale_actions
    }

    /// Leaves an action of a stored plan to the user, with the reason
    /// `needs-session`.
    pub fn leave_to_user(&mut self, action: &ActionDoc) {
        self.manual_actions.push(ManualDoc {
            id: action.id,
            path: None,
            line: None,
            reason: Reason::NeedsSession,
            message: action.message.clone(),
            command: None,
            undo_command: None,
            resources: None,
        });
    }

    /// Narrows the plan to the files a stored plan lists and checks that it
    /// still holds: same root, every listed file still has the bytes the
    /// stored plan saw, and the fixes made from those bytes give the bytes
    /// it promised.
    pub fn verify(&mut self, stored: &PlanDoc) -> Result<(), FixError> {
        if stored.root != self.root {
            return Err(FixError::Changed {
                message: format!(
                    "the plan was made for the root {}, not {}",
                    stored.root, self.root
                ),
                paths: Vec::new(),
            });
        }
        let listed: Vec<&str> = stored.changes.iter().map(|c| c.path.as_str()).collect();
        self.items.retain(|item| match &item.outcome {
            Outcome::Edits(edits) => edits.iter().all(|(p, _)| listed.contains(&p.as_str())),
            Outcome::Manual(_) | Outcome::Action(_) => true,
        });
        // An action is performed only as planned: in the same session,
        // answering on the same socket.
        let planned = |id: CheckId, action: &SessionAction| {
            stored
                .actions
                .iter()
                .any(|doc| doc.id == id && doc.action() == *action)
        };
        for item in &mut self.items {
            if let Outcome::Action(action) = &item.outcome {
                if !planned(item.finding.id, action) {
                    item.outcome = Outcome::Manual(Reason::NeedsSession);
                }
            }
        }
        self.stale_actions = stored
            .actions
            .iter()
            .filter(|doc| {
                !self.items.iter().any(|item| {
                    matches!(&item.outcome, Outcome::Action(a)
                        if item.finding.id == doc.id && *a == doc.action())
                })
            })
            .cloned()
            .collect();
        let changes = self
            .changes(&self.all())
            .map_err(|e| FixError::Plan(e.to_string()))?;
        let paths: Vec<String> = stored
            .changes
            .iter()
            .filter(|want| !changes.iter().any(|have| have.doc() == **want))
            .map(|want| want.path.clone())
            .collect();
        if paths.is_empty() {
            Ok(())
        } else {
            Err(FixError::Changed {
                message: format!("{} changed since the plan was made", paths.join(", ")),
                paths,
            })
        }
    }

    /// Writes the accepted fixes as one transaction of the store they
    /// belong to: changes inside the home to the home's store, the others
    /// to the system's; with changes of both kinds, two transactions, the
    /// system's first.
    ///
    /// A file the doctor cannot replace while keeping its owner, group and
    /// mode is skipped, with every fix that touches it; the others still
    /// apply. So is a file to create whose path goes through a link or
    /// where something sits already: nothing is written through the link.
    /// Nothing is written when nothing is left, and no state directory is
    /// created then. A file whose bytes changed since the plan was made
    /// stops everything.
    pub fn apply(&self, stores: &Stores, accepted: &[bool]) -> Result<Applied, FixError> {
        let state = stores.system();
        let txid = stores.new_txid();
        let mut accepted = accepted.to_vec();
        let mut skipped = Vec::new();
        let mut verdicts: BTreeMap<String, Result<(), (Reason, Option<String>)>> = BTreeMap::new();
        let changes = loop {
            let changes = self
                .changes(&accepted)
                .map_err(|e| FixError::Plan(e.to_string()))?;
            let mut blocked = false;
            for change in &changes {
                let verdict = verdicts.entry(change.path.clone()).or_insert_with(|| {
                    if let (Action::Move, Some(to)) = (change.action, &change.destination) {
                        state
                            .check_planned_move(change, to)
                            .map_err(|(reason, detail)| (reason, Some(detail)))
                            .and_then(|()| {
                                state
                                    .probe_move(&change.path, to, &txid)
                                    .map_err(|reason| (reason, None))
                            })
                    } else if change.action == Action::Create {
                        state
                            .check_create(&change.path)
                            .map_err(|(reason, detail)| (reason, Some(detail)))
                            .and_then(|()| {
                                state
                                    .probe_create(&change.path, &txid)
                                    .map_err(|reason| (reason, None))
                            })
                    } else if change.link {
                        state
                            .probe_create(&change.path, &txid)
                            .map_err(|reason| (reason, None))
                    } else {
                        state
                            .probe(&change.path, change.owner, &txid)
                            .map_err(|reason| (reason, None))
                    }
                });
                let Err((reason, detail)) = verdict.clone() else {
                    continue;
                };
                for (index, item) in self.items.iter().enumerate() {
                    if accepted[index] && item.touches(&change.path) {
                        accepted[index] = false;
                        blocked = true;
                        skipped.push(Skip {
                            item: index,
                            path: change.path.clone(),
                            reason,
                            detail: detail.clone(),
                        });
                    }
                }
            }
            if !blocked {
                break changes;
            }
        };
        if changes.is_empty() {
            return Ok(Applied {
                transaction: None,
                transactions: Vec::new(),
                changes,
                skipped,
            });
        }
        // Answers can take a while: a file whose bytes, owner, group or mode
        // changed meanwhile is not replaced with what the plan saw.
        // A move also needs its destination free and no link on either
        // path.
        let moved: Vec<String> = changes
            .iter()
            .filter(|c| c.action != Action::Create)
            .filter(|c| {
                !state.matches_before(c)
                    || c.destination
                        .as_deref()
                        .is_some_and(|to| state.check_planned_move(c, to).is_err())
            })
            .map(|c| c.path.clone())
            .collect();
        if !moved.is_empty() {
            return Err(FixError::Changed {
                message: format!("{} changed while the fix was prepared", moved.join(", ")),
                paths: moved,
            });
        }
        let (home, system): (Vec<Change>, Vec<Change>) =
            changes.into_iter().partition(|c| stores.in_home(&c.path));
        let mut transactions = Vec::new();
        let mut written = Vec::new();
        let groups = [(Some(state), system), (stores.home(), home)];
        for (store, group) in groups {
            let Some(store) = store.filter(|_| !group.is_empty()) else {
                continue;
            };
            let id = if transactions.is_empty() {
                txid.clone()
            } else {
                stores.new_txid()
            };
            let mut ids: Vec<CheckId> = group.iter().flat_map(|c| c.ids.clone()).collect();
            ids.sort_unstable();
            ids.dedup();
            store.commit(&id, &ids, &group)?;
            transactions.push(id);
            written.extend(group);
        }
        Ok(Applied {
            transaction: transactions.first().cloned(),
            transactions,
            changes: written,
            skipped,
        })
    }
}

/// An enabled source entry that configures a source.
#[derive(Debug, Clone)]
struct Reader {
    /// The entry's file (its index among the live source files) and rank.
    id: (usize, usize),
    /// `path:line`, for people.
    at: String,
    /// Its `Signed-By` value as written.
    signed_by: Option<String>,
}

/// Sources and the entries that configure them.
type Readers = BTreeMap<(String, String), Vec<Reader>>;

/// Every pair of entries of one source, in reading order.
fn pairs(readers: &[Reader]) -> impl Iterator<Item = (&Reader, &Reader)> {
    readers
        .iter()
        .enumerate()
        .flat_map(move |(i, a)| readers[i + 1..].iter().map(move |b| (a, b)))
}

/// The pairs of entries that configure a common source.
fn shared_pairs(readers: &Readers) -> BTreeSet<((usize, usize), (usize, usize))> {
    readers
        .values()
        .flat_map(|list| pairs(list).map(|(a, b)| (a.id, b.id)))
        .collect()
}

fn describe((uri, suite): &(String, String), readers: &[Reader]) -> String {
    let at: Vec<&str> = readers.iter().map(|r| r.at.as_str()).collect();
    format!("{uri} {suite} ({})", at.join(", "))
}

/// ` for <path>:<line>` of an item's finding.
fn place(item: &Item) -> String {
    match item.location() {
        (Some(path), Some(line)) => format!(" for {path}:{line}"),
        (Some(path), None) => format!(" for {path}"),
        _ => String::new(),
    }
}

/// A live source file as the plan read it.
struct LiveSource {
    /// The path apt reads.
    path: String,
    format: Format,
    /// Where it leads, the path the plan's changes use.
    canonical: Option<String>,
    text: String,
}

/// One file under some of the plan's fixes.
struct Rendered {
    /// Its new bytes; `None` when it is to be removed.
    after: Option<Vec<u8>>,
    /// The checks whose fixes touch it, sorted.
    ids: Vec<CheckId>,
    /// Where it is moved, when it is.
    destination: Option<String>,
    /// The word of its replacement, when it is replaced whole.
    kind: Option<ChangeKind>,
}

/// Administrator settings paths a fix must leave alone.
fn administrator_dirs(cx: &Context) -> BTreeSet<String> {
    let mut protected = BTreeSet::new();
    for session in [Session::I3, Session::Sway] {
        let layers = Layers::for_context(cx, session);
        let paths = |dir: &str| {
            let path = lexical(dir);
            let canonical = cx.fs.canonical(&path).ok().flatten();
            [
                Some(path),
                canonical.and_then(|path| path.into_os_string().into_string().ok()),
            ]
            .into_iter()
            .flatten()
        };
        let user: BTreeSet<_> = layers.user.iter().flat_map(|dir| paths(dir)).collect();
        protected.extend(
            layers
                .administrators
                .iter()
                .flat_map(|dir| paths(dir))
                .filter(|dir| !user.contains(dir)),
        );
    }
    protected
}

/// A path given by a check, with repeated and trailing `/` removed.
fn lexical(path: &str) -> String {
    let mut out = String::new();
    for part in path.split('/').filter(|p| !p.is_empty() && *p != ".") {
        out.push('/');
        out.push_str(part);
    }
    if out.is_empty() {
        out.push('/');
    }
    out
}

/// The directories above `path` that do not exist, outermost first.
fn missing_dirs(cx: &Context, path: &str) -> Result<Vec<String>, crate::FsError> {
    let mut dirs = Vec::new();
    let mut prefix = String::new();
    let parts: Vec<&str> = path.split('/').filter(|p| !p.is_empty()).collect();
    for part in parts.iter().take(parts.len().saturating_sub(1)) {
        prefix.push('/');
        prefix.push_str(part);
        if !dirs.is_empty() || !cx.fs.entry_exists(&prefix)? {
            dirs.push(prefix.clone());
        }
    }
    Ok(dirs)
}

/// A file's new contents under `edits`; `None` when it is to be removed.
/// `absent`: the file does not exist yet.
fn render(bytes: &[u8], absent: bool, edits: &[&Edit]) -> Result<Option<Vec<u8>>, EditError> {
    let mut splices = Vec::new();
    let mut created: Option<&[u8]> = None;
    let mut replaced: Option<&[u8]> = None;
    let mut appended: Vec<&[u8]> = Vec::new();
    // The ops of every fix that touches one source entry, together.
    let mut entries: Vec<(Format, u32, Vec<source_edit::SourceOp>)> = Vec::new();
    let mut settings: Vec<(&str, bool)> = Vec::new();
    for edit in edits {
        match edit {
            Edit::Source { format, line, ops } => {
                match entries
                    .iter_mut()
                    .find(|(f, l, _)| f == format && l == line)
                {
                    Some((_, _, all)) => all.extend(ops.iter().cloned()),
                    None => entries.push((*format, *line, ops.clone())),
                }
            }
            Edit::RemoveAptSetting { key, value } => settings.push((key, *value)),
            Edit::MarkManual { package, native } => {
                splices.extend(extended_states::mark_manual(
                    bytes,
                    package,
                    native.as_deref(),
                ));
            }
            Edit::Splice {
                range,
                expect,
                with,
            } => {
                if bytes.get(range.clone()) != Some(expect.as_slice()) {
                    return Err(EditError::Moved);
                }
                splices.push(edit::Splice::replace(range.clone(), with.clone()));
            }
            Edit::Create { bytes: new } => {
                if !absent || created.is_some_and(|c| c != new.as_slice()) {
                    return Err(EditError::Overlap);
                }
                created = Some(new);
            }
            Edit::Replace { bytes: new, .. } => {
                if absent || replaced.is_some_and(|r| r != new.as_slice()) {
                    return Err(EditError::Overlap);
                }
                replaced = Some(new);
            }
            Edit::Append { line } => {
                if !appended.contains(&line.as_slice()) {
                    appended.push(line);
                }
            }
            Edit::EndWithNewline => {}
            Edit::Move { .. } | Edit::MoveLink { .. } | Edit::RemoveLink { .. } => {
                return Err(EditError::MovedAndEdited);
            }
            Edit::CreateLink { .. } => return Err(EditError::Overlap),
        }
    }
    for (format, line, ops) in &entries {
        splices.extend(source_edit::edit_entry(*format, bytes, *line, ops)?);
    }
    if !settings.is_empty() {
        let statements: Vec<_> = apt_conf::parse_bytes("", bytes)
            .into_iter()
            .filter(|a| {
                let key = a.normalized_key();
                settings.iter().any(|&(k, truth)| {
                    k == key
                        && if truth {
                            is_true(&a.value)
                        } else {
                            is_false(&a.value)
                        }
                })
            })
            .map(|a| a.span)
            .collect();
        splices.extend(conf_edit::delete_statements(bytes, &statements));
    }
    let mut after = edit::apply(bytes, splices)?;
    if !settings.is_empty() && edit::is_whitespace(&after) {
        return Ok(None);
    }
    // No edit adds a newline. A file that ends without one ends with one
    // after an edit only when its last lines were deleted together: each
    // deleted line took its own newline, and the line left last kept its
    // own. The file keeps ending without one.
    if !bytes.is_empty() && !bytes.ends_with(b"\n") && after.ends_with(b"\n") {
        after.pop();
    }
    if let Some(created) = created {
        if !after.is_empty() {
            return Err(EditError::Overlap);
        }
        after = created.to_vec();
    }
    // A file replaced whole takes no other edit.
    if let Some(replaced) = replaced {
        if edits.iter().any(|e| !matches!(e, Edit::Replace { .. })) {
            return Err(EditError::Overlap);
        }
        return Ok(Some(replaced.to_vec()));
    }
    for line in appended {
        if !after.is_empty() && !after.ends_with(b"\n") {
            after.push(b'\n');
        }
        after.extend_from_slice(line);
    }
    if edits.iter().any(|e| matches!(e, Edit::EndWithNewline))
        && !after.is_empty()
        && !after.ends_with(b"\n")
    {
        after.push(b'\n');
    }
    Ok(Some(after))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::edit::sources::{Field, Override, SourceOp};

    fn source(line: u32, ops: Vec<SourceOp>) -> Edit {
        Edit::Source {
            format: Format::Deb822,
            line,
            ops,
        }
    }

    #[test]
    fn a_missing_final_newline_stays_missing_when_the_last_lines_go() {
        let stanza = "Types: deb\nURIs: https://archive.regolith-desktop.com/ubuntu/stable\nSuites: resolute\nComponents: main\n";
        // Two fields, the last lines of the file, removed by two fixes.
        let text = format!("{stanza}Trusted: yes\nEnabled: no");
        let enable = source(1, vec![SourceOp::Enable]);
        let trusted = source(1, vec![SourceOp::DropOverride(Override::Trusted)]);
        let after = render(text.as_bytes(), false, &[&enable, &trusted]).unwrap();
        assert_eq!(after.as_deref(), Some(stanza.trim_end().as_bytes()));
        // A field and its folded line.
        let text = format!("{stanza}Architectures: riscv64\n s390x");
        let remove = source(
            1,
            vec![SourceOp::Remove {
                field: Field::Architectures,
                values: vec!["riscv64".into(), "s390x".into()],
            }],
        );
        let after = render(text.as_bytes(), false, &[&remove]).unwrap();
        assert_eq!(after.as_deref(), Some(stanza.trim_end().as_bytes()));
        // Two apt settings on the last lines.
        let text = "A \"1\";\nAcquire::https::Verify-Peer \"false\";\nAcquire::https::Verify-Host \"false\";";
        let peer = Edit::RemoveAptSetting {
            key: "acquire::https::verify-peer".into(),
            value: false,
        };
        let host = Edit::RemoveAptSetting {
            key: "acquire::https::verify-host".into(),
            value: false,
        };
        let after = render(text.as_bytes(), false, &[&peer, &host]).unwrap();
        assert_eq!(after.as_deref(), Some(&b"A \"1\";"[..]));
        // A file that ends with a newline keeps it.
        let text = format!("{stanza}Enabled: no\n");
        let after = render(text.as_bytes(), false, &[&enable]).unwrap();
        assert_eq!(after.as_deref(), Some(stanza.as_bytes()));
    }

    #[test]
    fn a_last_line_gets_its_newline_once() {
        let end = Edit::EndWithNewline;
        let after = render(b"[time]\ninterval=1", false, &[&end]).unwrap();
        assert_eq!(after.as_deref(), Some(&b"[time]\ninterval=1\n"[..]));
        let after = render(b"[time]\n", false, &[&end, &end]).unwrap();
        assert_eq!(after.as_deref(), Some(&b"[time]\n"[..]));
        let after = render(b"", false, &[&end]).unwrap();
        assert_eq!(after.as_deref(), Some(&b""[..]));
    }

    use std::os::unix::fs::PermissionsExt;
    use std::sync::Arc;

    use crate::finding::{Evidence, Severity};
    use crate::fix::{Command as Run, FileEdit, Proposal, Repair, Stores};
    use crate::id::Area;
    use crate::probe::{LiveEnv, Probes};
    use crate::registry::{Check, CheckError, CheckInfo};
    use crate::rootfs::RootFs;
    use crate::testutil::TempTree;

    /// A check whose fixes are the proposals it was given.
    struct Fixes {
        id: CheckId,
        proposals: Vec<Proposal>,
        file_fixes: bool,
        fail: bool,
    }

    impl Check for Fixes {
        fn info(&self) -> CheckInfo {
            CheckInfo {
                id: self.id,
                title: "fixes",
                sessions: &[Session::I3, Session::Sway],
                fix_class: FixClass::Auto,
            }
        }

        fn run(&self, cx: &Context) -> Result<Vec<Finding>, crate::registry::CheckError> {
            Ok(self.fixes(cx)?.into_iter().map(|p| p.finding).collect())
        }

        fn has_file_fixes(&self) -> bool {
            self.file_fixes
        }

        fn fixes(&self, _cx: &Context) -> Result<Vec<Proposal>, CheckError> {
            if self.fail {
                return Err(CheckError::Other("broken".into()));
            }
            Ok(self.proposals.clone())
        }
    }

    fn id(n: u16) -> CheckId {
        CheckId::new(Area::Cfg, n)
    }

    fn check(n: u16, proposals: Vec<Proposal>) -> Fixes {
        Fixes {
            id: id(n),
            proposals,
            file_fixes: true,
            fail: false,
        }
    }

    /// A finding of check `n` with message `message`, about `path` at line 1
    /// when given.
    fn found(n: u16, message: &str, path: Option<&str>) -> Finding {
        let finding = Finding::new(id(n), Severity::Warning, message);
        match path {
            Some(path) => finding.with_evidence(Evidence::file(path).at_line(1)),
            None => finding,
        }
    }

    fn proposal(finding: Finding, repair: Repair) -> Proposal {
        Proposal { finding, repair }
    }

    fn edit(path: &str, edit: Edit) -> FileEdit {
        FileEdit {
            path: path.to_owned(),
            edit,
        }
    }

    /// Edits of check `n` with message `message`.
    fn fix(n: u16, message: &str, edits: Vec<FileEdit>) -> Proposal {
        proposal(found(n, message, None), Repair::Edits(edits))
    }

    fn splice(range: std::ops::Range<usize>, expect: &str, with: &str) -> Edit {
        Edit::Splice {
            range,
            expect: expect.into(),
            with: with.into(),
        }
    }

    fn context(tree: &TempTree) -> Context {
        Context::new(RootFs::new(tree.root()).unwrap())
    }

    fn registry(checks: Vec<Fixes>) -> Registry {
        let mut registry = Registry::new();
        for check in checks {
            registry.register(Box::new(check));
        }
        registry
    }

    fn build(tree: &TempTree, checks: Vec<Fixes>) -> Result<Plan, FixError> {
        Plan::build(&context(tree), &registry(checks), &[])
    }

    fn reasons(plan: &Plan) -> Vec<Option<Reason>> {
        plan.items()
            .iter()
            .map(|item| match item.outcome {
                Outcome::Manual(reason) => Some(reason),
                Outcome::Edits(_) | Outcome::Action(_) => None,
            })
            .collect()
    }

    fn manual_reasons(plan: &Plan) -> Vec<Reason> {
        plan.manual_docs().iter().map(|m| m.reason).collect()
    }

    #[test]
    fn fixes_cannot_edit_administrator_settings_through_an_alias() {
        let tree = TempTree::new();
        let path = "/etc/xdg/regolith3/Xresources";
        tree.file(path, "wm.gaps: 10\n");
        tree.link("/alias", path);
        let move_to = Edit::Move {
            to: format!("{path}.old"),
        };
        tree.file("/ordinary", "ordinary\n");
        let proposals = vec![
            fix(
                1,
                "canonical alias",
                vec![edit("/alias", splice(9..11, "10", "20"))],
            ),
            fix(
                1,
                "direct source",
                vec![edit(path, splice(9..11, "10", "20"))],
            ),
            fix(1, "move destination", vec![edit("/ordinary", move_to)]),
        ];
        let plan = build(&tree, vec![check(1, proposals)]).unwrap();
        assert!(plan.changes(&[true; 3]).unwrap().is_empty());
        assert_eq!(manual_reasons(&plan), [Reason::Manual; 3]);
    }

    #[test]
    fn dnf_commands_become_rpm_ostree_commands_on_fedora_atomic() {
        let proposals = || {
            vec![
                proposal(
                    found(1, "install", None)
                        .with_fix(FixClass::Guided, "Run `sudo dnf install x`."),
                    Repair::Command(Run {
                        command: "sudo dnf install x".into(),
                        undo: Some("sudo dnf remove x".into()),
                    }),
                ),
                proposal(
                    found(2, "mark", None).with_fix(
                        FixClass::Guided,
                        "Run `sudo dnf mark user x`; `sudo dnf mark dependency x` undoes it.",
                    ),
                    Repair::Command(Run {
                        command: "sudo dnf mark user x".into(),
                        undo: Some("sudo dnf mark dependency x".into()),
                    }),
                ),
            ]
        };
        let commands = |tree: &TempTree| -> Vec<(Option<String>, String)> {
            build(tree, vec![check(1, proposals())])
                .unwrap()
                .items()
                .iter()
                .map(|item| {
                    (
                        item.command.as_ref().map(|c| c.command.clone()),
                        item.finding.fixes[0].summary.clone(),
                    )
                })
                .collect()
        };
        let tree = TempTree::new();
        tree.file("/etc/os-release", "ID=fedora\nVERSION_ID=44\n");
        assert_eq!(
            commands(&tree),
            [
                (
                    Some("sudo dnf install x".to_owned()),
                    "Run `sudo dnf install x`.".to_owned()
                ),
                (
                    Some("sudo dnf mark user x".to_owned()),
                    "Run `sudo dnf mark user x`; `sudo dnf mark dependency x` undoes it."
                        .to_owned()
                ),
            ]
        );
        tree.file(crate::atomic::OSTREE_BOOTED, "");
        let atomic = commands(&tree);
        assert_eq!(
            atomic[0],
            (
                Some("sudo rpm-ostree install x".to_owned()),
                "Run `sudo rpm-ostree install x`. rpm-ostree applies the change at the next boot."
                    .to_owned()
            )
        );
        assert_eq!(atomic[1].0, None);
        assert!(
            atomic[1]
                .1
                .starts_with("On Fedora Atomic, dnf cannot change the image's packages: "),
            "{}",
            atomic[1].1
        );
    }

    #[test]
    fn each_repair_becomes_an_item() {
        let tree = TempTree::new();
        tree.file("/etc/a", "a\n");
        let proposals = vec![
            proposal(found(1, "1 by hand", None), Repair::None),
            proposal(found(1, "2 locked", None), Repair::Refused(Reason::Locked)),
            proposal(
                found(1, "3 command", Some("/etc/a")).with_fix(FixClass::Guided, "run it"),
                Repair::Command(Run {
                    command: "gsettings set a b c".into(),
                    undo: Some("gsettings reset a b".into()),
                }),
            ),
            proposal(
                found(1, "4 action", None),
                Repair::Action(SessionAction::reload(Session::Sway, "/run/sway.sock")),
            ),
            proposal(
                found(1, "5 resources", None),
                Repair::Resources(vec!["Xft.dpi: 96".into()]),
            ),
            fix(1, "6 edit", vec![edit("/etc/a", splice(0..1, "a", "b"))]),
        ];
        let plan = build(&tree, vec![check(1, proposals)]).unwrap();
        // Findings without evidence come first, by message.
        assert_eq!(
            reasons(&plan),
            [
                Some(Reason::Manual),
                Some(Reason::Locked),
                // A snapshot or another root has no session to act on.
                Some(Reason::NeedsSession),
                Some(Reason::Manual),
                None,
                Some(Reason::Manual)
            ]
        );
        let manual = plan.manual_docs();
        assert_eq!(manual[3].resources, Some(vec!["Xft.dpi: 96".to_owned()]));
        assert_eq!(manual[4].command.as_deref(), Some("gsettings set a b c"));
        assert_eq!(
            manual[4].undo_command.as_deref(),
            Some("gsettings reset a b")
        );
        assert_eq!(
            (manual[4].path.as_deref(), manual[4].line),
            (Some("/etc/a"), Some(1))
        );
        let items = plan.items();
        assert!(items[5].is_guided() && !items[0].is_guided());
        assert!(items[0].paths().is_empty());
        assert_eq!(items[4].paths(), ["/etc/a"]);
        assert_eq!(items[0].location(), (None, None));
        assert_eq!(
            plan.root(),
            fs::canonicalize(tree.root()).unwrap().to_str().unwrap()
        );
        assert!(plan.warnings().is_empty());
        assert_eq!(plan.doc(&[]).ids, [id(1)]);
    }

    #[test]
    fn checks_are_chosen_by_id_or_by_having_fixes_and_a_failed_one_stops_the_plan() {
        let tree = TempTree::new();
        let without = Fixes {
            file_fixes: false,
            ..check(2, vec![proposal(found(2, "x", None), Repair::None)])
        };
        let cx = context(&tree);
        assert_eq!(without.run(&cx).unwrap().len(), 1);
        let registry = registry(vec![
            check(1, vec![proposal(found(1, "y", None), Repair::None)]),
            without,
        ]);
        let all = Plan::build(&cx, &registry, &[]).unwrap();
        assert_eq!(all.doc(&[]).ids, [id(1)]);
        let chosen = Plan::build(&cx, &registry, &[id(2)]).unwrap();
        assert_eq!(chosen.doc(&[]).ids, [id(2)]);
        assert_eq!(chosen.items().len(), 1);
        // A root that is gone by the time the plan is made is named as
        // given.
        let gone = TempTree::new();
        let cx = context(&gone);
        let root = gone.root().to_owned();
        drop(gone);
        let plan = Plan::build(&cx, &Registry::new(), &[]).unwrap();
        assert_eq!(plan.root(), root.to_str().unwrap());
        let broken = Fixes {
            fail: true,
            ..check(3, Vec::new())
        };
        assert_eq!(
            build(&tree, vec![broken]).unwrap_err().to_string(),
            format!("{} failed to run: broken", id(3))
        );
    }

    #[test]
    fn actions_in_a_live_session_are_planned_once_per_check_and_target() {
        let tree = TempTree::new();
        let mut cx = context(&tree);
        cx.probes = Arc::new(Probes::live(LiveEnv::default(), None, false));
        let reload = SessionAction::reload(Session::I3, "/run/i3.sock");
        let restart = SessionAction::restart_unit(Session::I3, "/run/i3.sock", "picom.service");
        let registry = registry(vec![check(
            1,
            vec![
                proposal(found(1, "a", None), Repair::Action(reload.clone())),
                proposal(found(1, "b", None), Repair::Action(reload.clone())),
                proposal(found(1, "c", None), Repair::Action(restart.clone())),
            ],
        )]);
        let mut plan = Plan::build(&cx, &registry, &[]).unwrap();
        let docs = plan.action_docs();
        assert_eq!(docs.len(), 2);
        assert_eq!(docs[0].action(), reload);
        assert_eq!(docs[1].action(), restart);
        assert_eq!(docs[0].message, reload.describe());
        assert_eq!(plan.doc(&[]).actions, docs);
        assert!(plan.manual_docs().is_empty());
        // The session went away: every action is left to the user, and so
        // is an action of a stored plan.
        plan.without_session();
        assert_eq!(manual_reasons(&plan), [Reason::NeedsSession; 3]);
        plan.leave_to_user(&docs[1]);
        let manual = plan.manual_docs();
        assert_eq!(manual.len(), 4);
        assert_eq!(manual[3].message, restart.describe());
        assert_eq!((manual[3].path.as_ref(), manual[3].line), (None, None));
        assert!(plan.action_docs().is_empty());
    }

    #[test]
    fn files_that_cannot_be_edited_are_left_to_the_user_or_stop_the_plan() {
        let tree = TempTree::new();
        tree.dir("/etc/d").file("/etc/a", "a\n");
        fs::hard_link(tree.path("/etc/a"), tree.path("/etc/hard")).unwrap();
        let plan = build(
            &tree,
            vec![check(
                1,
                vec![
                    fix(1, "1", vec![edit("/etc/missing", Edit::EndWithNewline)]),
                    fix(1, "2", vec![edit("/etc/d", Edit::EndWithNewline)]),
                    fix(1, "3", vec![edit("/etc/hard", Edit::EndWithNewline)]),
                ],
            )],
        )
        .unwrap();
        assert_eq!(
            reasons(&plan),
            [
                Some(Reason::Manual),
                Some(Reason::Manual),
                Some(Reason::Hardlinked)
            ]
        );
        assert_eq!(
            plan.warnings(),
            [format!(
                "{}: /etc/missing cannot be edited: it does not lead to a file",
                id(1)
            )]
        );
        tree.file("/etc/secret", "s\n").link("/loop", "/loop");
        fs::set_permissions(tree.path("/etc/secret"), fs::Permissions::from_mode(0o000)).unwrap();
        let error = |path: &str, what: Edit| {
            build(
                &tree,
                vec![check(1, vec![fix(1, "x", vec![edit(path, what)])])],
            )
            .unwrap_err()
            .to_string()
        };
        assert_eq!(
            error("/etc/secret", Edit::EndWithNewline),
            "cannot read /etc/secret: Permission denied (os error 13)"
        );
        assert!(error("/loop/a", Edit::EndWithNewline).contains("too many levels"));
        let create = Edit::Create {
            bytes: b"x".to_vec(),
        };
        assert!(error("/loop/a/b", create).contains("too many levels"));
        assert!(error("/loop/a", Edit::Move { to: "/b".into() }).contains("too many levels"));
        assert!(
            error(
                "/etc/a",
                Edit::Move {
                    to: "/loop/x/y".into()
                }
            )
            .contains("too many levels")
        );
    }

    #[test]
    fn moves_need_a_plain_path_and_a_free_destination() {
        let tree = TempTree::new();
        tree.file("/home/u/a", "a\n")
            .file("/home/u/taken", "")
            .file("/home/u/file", "")
            .dir("/data")
            .link("/home/u/link", "/data")
            .file("/data/b", "b\n");
        let move_to = |n: &str, path: &str, to: &str| {
            fix(1, n, vec![edit(path, Edit::Move { to: to.into() })])
        };
        let plan = build(
            &tree,
            vec![check(
                1,
                vec![
                    move_to("1", "/home/u/link/b", "/home/u/b"),
                    move_to("2", "/home/u/gone", "/home/u/b"),
                    move_to("3", "/home/u/a", "/home/u/taken"),
                    move_to("4", "/home/u/a", "/"),
                    move_to("5", "/home/u/a", "/home/u/file/x/y"),
                    move_to("6", "/home/u/a", "/home/u/link/new/a"),
                ],
            )],
        )
        .unwrap();
        assert_eq!(
            reasons(&plan),
            [
                Some(Reason::ThroughLink),
                Some(Reason::Manual),
                Some(Reason::DestinationExists),
                Some(Reason::DestinationExists),
                Some(Reason::Occupied),
                None
            ]
        );
        // The destination's links are resolved; the missing directory is
        // made.
        let changes = plan.changes(&plan.all()).unwrap();
        assert_eq!(changes.len(), 1);
        assert_eq!(changes[0].destination.as_deref(), Some("/data/new/a"));
        assert_eq!(changes[0].dirs, ["/data/new"]);
        let doc = changes[0].doc();
        assert_eq!(doc.kind, Some(ChangeKind::Move));
        assert_eq!(doc.source.as_deref(), Some("/home/u/a"));
        assert_eq!(doc.directories, Some(vec!["/data/new".to_owned()]));
        assert!(doc.dirs.is_empty());
        assert_eq!(doc.mode.as_deref().map(str::len), Some(4));
    }

    #[test]
    fn a_link_move_preserves_the_link_and_can_be_undone() {
        let tree = TempTree::new();
        let from = "/etc/unit";
        let to = "/etc/unit.disabled";
        tree.link(from, "/dev/null");
        let plan = build(
            &tree,
            vec![check(
                1,
                vec![fix(
                    1,
                    "unit",
                    vec![edit(from, Edit::MoveLink { to: to.into() })],
                )],
            )],
        )
        .unwrap();
        let stores = Stores::new(RootFs::new(tree.root()).unwrap(), None);
        let applied = plan.apply(&stores, &plan.all()).unwrap();
        assert_eq!(applied.changes[0].action, Action::Move);
        assert!(!tree.path(from).is_symlink());
        assert_eq!(tree.path(to).read_link().unwrap(), Path::new("/dev/null"));
        stores
            .system()
            .undo(applied.transaction.as_deref())
            .unwrap();
        assert!(!tree.path(to).is_symlink());
        assert_eq!(tree.path(from).read_link().unwrap(), Path::new("/dev/null"));
    }

    #[test]
    fn a_link_is_removed_and_made_and_both_are_undone() {
        let tree = TempTree::new();
        let mask = "/etc/user/agent.service";
        let wants = "/etc/user/session.target.wants/agent.service";
        let unit = "/usr/lib/user/agent.service";
        tree.file(unit, "[Service]\n").link(mask, "/dev/null");
        let plan = build(
            &tree,
            vec![check(
                1,
                vec![fix(
                    1,
                    "agent",
                    vec![
                        edit(
                            mask,
                            Edit::RemoveLink {
                                target: PathBuf::from("/dev/null"),
                            },
                        ),
                        edit(
                            wants,
                            Edit::CreateLink {
                                target: unit.into(),
                            },
                        ),
                    ],
                )],
            )],
        )
        .unwrap();
        let changes = plan.changes(&plan.all()).unwrap();
        let actions: Vec<Action> = changes.iter().map(|c| c.action).collect();
        assert_eq!(actions, [Action::Remove, Action::Create]);
        assert_eq!(changes[1].dirs, ["/etc/user/session.target.wants"]);
        let diff = String::from_utf8(Plan::diff(&changes)).unwrap();
        assert!(diff.contains("deleted file mode 120000\n"), "{diff}");
        assert!(diff.contains("new file mode 120000\n"), "{diff}");
        assert!(
            diff.contains("+/usr/lib/user/agent.service\n\\ No newline"),
            "{diff}"
        );
        let stores = Stores::new(RootFs::new(tree.root()).unwrap(), None);
        let applied = plan.apply(&stores, &plan.all()).unwrap();
        assert!(applied.skipped.is_empty());
        assert!(!tree.path(mask).exists() && !tree.path(mask).is_symlink());
        assert_eq!(tree.path(wants).read_link().unwrap(), Path::new(unit));
        assert_eq!(
            fs::read_to_string(tree.path(unit)).unwrap(),
            "[Service]\n",
            "the target is untouched"
        );
        stores
            .system()
            .undo(applied.transaction.as_deref())
            .unwrap();
        assert_eq!(tree.path(mask).read_link().unwrap(), Path::new("/dev/null"));
        assert!(!tree.path(wants).is_symlink());
        assert!(!tree.path("/etc/user/session.target.wants").exists());
    }

    #[test]
    fn a_link_creation_needs_a_plain_parent_and_a_free_path() {
        let tree = TempTree::new();
        tree.link("/etc/taken", "/dev/null")
            .link("/etc/alias", "/etc");
        let link = || Edit::CreateLink {
            target: "/x".into(),
        };
        let plan = build(
            &tree,
            vec![check(
                1,
                vec![
                    fix(1, "aliased", vec![edit("/etc/alias/new", link())]),
                    fix(1, "occupied", vec![edit("/etc/taken", link())]),
                ],
            )],
        )
        .unwrap();
        assert_eq!(reasons(&plan), [Some(Reason::ThroughLink), None]);
        let stores = Stores::new(RootFs::new(tree.root()).unwrap(), None);
        let applied = plan.apply(&stores, &plan.all()).unwrap();
        assert!(applied.changes.is_empty());
        assert_eq!(applied.skipped.len(), 1);
        assert_eq!(applied.skipped[0].reason, Reason::Occupied);
        assert!(!tree.path("/etc/new").exists());
        assert_eq!(
            tree.path("/etc/taken").read_link().unwrap(),
            Path::new("/dev/null")
        );
    }

    #[test]
    fn conflicting_link_creations_are_left_to_the_user() {
        let tree = TempTree::new();
        let path = "/etc/agent.service";
        let link = |target: &str| {
            vec![edit(
                path,
                Edit::CreateLink {
                    target: target.into(),
                },
            )]
        };
        let plan = build(
            &tree,
            vec![
                check(
                    1,
                    vec![fix(1, "first agent", link("/usr/lib/first.service"))],
                ),
                check(
                    2,
                    vec![fix(2, "second agent", link("/usr/lib/second.service"))],
                ),
            ],
        )
        .unwrap();
        assert_eq!(reasons(&plan), [Some(Reason::Manual), Some(Reason::Manual)]);
        assert!(plan.changes(&plan.all()).unwrap().is_empty());
        assert_eq!(plan.warnings().len(), 2);
        assert!(tree.path(path).symlink_metadata().is_err());
    }

    #[test]
    fn a_link_move_requires_a_plain_parent_and_a_sibling_destination() {
        let tree = TempTree::new();
        tree.link("/etc/unit", "/dev/null")
            .link("/etc/alias", "/etc")
            .file("/etc/ordinary-unit", "");
        let move_link =
            |from: &str, to: &str| fix(1, from, vec![edit(from, Edit::MoveLink { to: to.into() })]);
        let plan = build(
            &tree,
            vec![check(
                1,
                vec![
                    move_link("/etc/alias/unit", "/etc/alias/unit.disabled"),
                    move_link("/etc/unit", "/var/unit.disabled"),
                    move_link("/etc/ordinary-unit", "/etc/ordinary-unit.disabled"),
                ],
            )],
        )
        .unwrap();
        assert_eq!(reasons(&plan), [Some(Reason::ThroughLink); 3]);
        assert!(plan.changes(&plan.all()).unwrap().is_empty());
        assert_eq!(
            tree.path("/etc/unit").read_link().unwrap(),
            Path::new("/dev/null")
        );
    }

    #[test]
    fn a_link_move_reports_source_path_errors() {
        let tree = TempTree::new();
        tree.link("/home/user/loop", "/home/user/loop");
        let fs = RootFs::new(tree.root()).unwrap();
        let long_name = format!("/home/user/{}", "a".repeat(256));
        let cases = [
            (
                "/home/user/loop/unit",
                fs.canonical("/home/user/loop").unwrap_err(),
            ),
            (long_name.as_str(), fs.is_link(&long_name).unwrap_err()),
        ];
        for (from, error) in cases {
            let failure = build(
                &tree,
                vec![check(
                    1,
                    vec![fix(
                        1,
                        from,
                        vec![edit(
                            from,
                            Edit::MoveLink {
                                to: format!("{from}.disabled"),
                            },
                        )],
                    )],
                )],
            )
            .unwrap_err();
            assert!(matches!(failure, FixError::Plan(_)), "{failure:?}");
            assert_eq!(failure.to_string(), error.to_string());
        }
    }

    #[test]
    fn a_link_move_refuses_a_changed_target_after_planning() {
        let tree = TempTree::new();
        let from = "/etc/unit";
        let to = "/etc/unit.disabled";
        tree.link(from, "/dev/null");
        let plan = build(
            &tree,
            vec![check(
                1,
                vec![fix(
                    1,
                    from,
                    vec![edit(from, Edit::MoveLink { to: to.into() })],
                )],
            )],
        )
        .unwrap();
        fs::remove_file(tree.path(from)).unwrap();
        tree.link(from, "/other");
        let stores = Stores::new(RootFs::new(tree.root()).unwrap(), None);
        let error = plan.apply(&stores, &plan.all()).err().unwrap();
        assert!(matches!(error, FixError::Changed { .. }), "{error}");
        assert_eq!(tree.path(from).read_link().unwrap(), Path::new("/other"));
        assert!(tree.path(to).symlink_metadata().is_err());
    }

    #[test]
    fn a_link_removal_plans_a_git_link_deletion() {
        let tree = TempTree::new();
        let path = "/home/u/mask.service";
        tree.link(path, "/dev/null");
        let remove = || Edit::RemoveLink {
            target: PathBuf::from("/dev/null"),
        };
        let plan = build(
            &tree,
            vec![check(1, vec![fix(1, path, vec![edit(path, remove())])])],
        )
        .unwrap();
        assert_eq!(reasons(&plan), [None]);
        let changes = plan.changes(&plan.all()).unwrap();
        assert_eq!(changes.len(), 1);
        assert_eq!(changes[0].action, Action::Remove);
        assert!(changes[0].link);
        let mut expected = crate::diff::git_header(b"home/u/mask.service");
        expected.extend(b"deleted file mode 120000\n");
        expected.extend(crate::diff::unified(
            b"home/u/mask.service",
            b"/dev/null",
            None,
        ));
        assert_eq!(changes[0].diff(), expected);
    }

    #[test]
    fn a_link_removal_needs_a_plain_parent_and_a_link() {
        let tree = TempTree::new();
        tree.link("/etc/unit", "/dev/null")
            .link("/etc/alias", "/etc")
            .file("/etc/ordinary-unit", "");
        let remove = |path: &str| {
            fix(
                1,
                path,
                vec![edit(
                    path,
                    Edit::RemoveLink {
                        target: PathBuf::from("/dev/null"),
                    },
                )],
            )
        };
        let plan = build(
            &tree,
            vec![check(
                1,
                vec![
                    remove("/etc/alias/unit"),
                    remove("/etc/ordinary-unit"),
                    remove("/etc/gone"),
                ],
            )],
        )
        .unwrap();
        assert_eq!(reasons(&plan), [Some(Reason::ThroughLink); 3]);
        assert!(plan.changes(&plan.all()).unwrap().is_empty());
        assert_eq!(
            tree.path("/etc/unit").read_link().unwrap(),
            Path::new("/dev/null")
        );
    }

    #[test]
    fn a_removed_link_takes_no_other_edit() {
        let tree = TempTree::new();
        tree.link("/etc/unit", "/dev/null");
        // A removal mixed with another edit stays manual.
        let plan = build(
            &tree,
            vec![check(
                1,
                vec![fix(
                    1,
                    "mixed",
                    vec![
                        edit(
                            "/etc/unit",
                            Edit::RemoveLink {
                                target: PathBuf::from("/dev/null"),
                            },
                        ),
                        edit("/etc/unit", splice(0..0, "", "x")),
                    ],
                )],
            )],
        )
        .unwrap();
        assert_eq!(reasons(&plan), [Some(Reason::Manual)]);
        assert!(plan.changes(&plan.all()).unwrap().is_empty());
        // Two removals that disagree on the target stay manual too.
        let plan = build(
            &tree,
            vec![check(
                1,
                vec![
                    fix(
                        1,
                        "first",
                        vec![edit(
                            "/etc/unit",
                            Edit::RemoveLink {
                                target: PathBuf::from("/dev/null"),
                            },
                        )],
                    ),
                    fix(
                        1,
                        "second",
                        vec![edit(
                            "/etc/unit",
                            Edit::RemoveLink {
                                target: PathBuf::from("/other"),
                            },
                        )],
                    ),
                ],
            )],
        )
        .unwrap();
        assert_eq!(reasons(&plan), [Some(Reason::Manual); 2]);
        assert!(
            plan.warnings()
                .iter()
                .any(|w| w.contains("cannot also be edited")),
            "{:?}",
            plan.warnings()
        );
        assert!(plan.changes(&plan.all()).unwrap().is_empty());
        // The same removal asked for twice is planned once.
        let plan = build(
            &tree,
            vec![check(
                1,
                vec![
                    fix(
                        1,
                        "first",
                        vec![edit(
                            "/etc/unit",
                            Edit::RemoveLink {
                                target: PathBuf::from("/dev/null"),
                            },
                        )],
                    ),
                    fix(
                        1,
                        "second",
                        vec![edit(
                            "/etc/unit",
                            Edit::RemoveLink {
                                target: PathBuf::from("/dev/null"),
                            },
                        )],
                    ),
                ],
            )],
        )
        .unwrap();
        assert_eq!(reasons(&plan), [None, None]);
        assert_eq!(plan.changes(&plan.all()).unwrap().len(), 1);
        assert!(matches!(
            render(
                b"/dev/null",
                false,
                &[&Edit::RemoveLink {
                    target: PathBuf::from("/dev/null")
                }]
            ),
            Err(EditError::MovedAndEdited)
        ));
    }

    #[test]
    fn a_patch_with_a_link_removal_opens_every_file_with_a_git_header() {
        let tree = TempTree::new();
        tree.link("/home/u/mask.service", "/dev/null")
            .file("/home/u/b", "b\n");
        let plan = build(
            &tree,
            vec![check(
                1,
                vec![
                    fix(
                        1,
                        "1",
                        vec![edit(
                            "/home/u/mask.service",
                            Edit::RemoveLink {
                                target: PathBuf::from("/dev/null"),
                            },
                        )],
                    ),
                    fix(1, "2", vec![edit("/home/u/b", splice(0..1, "b", "B"))]),
                ],
            )],
        )
        .unwrap();
        let changes = plan.changes(&plan.all()).unwrap();
        assert_eq!(changes.len(), 2);
        let parts = Plan::file_diffs(&changes);
        assert_eq!(parts.len(), 2);
        let link = parts
            .iter()
            .find(|part| {
                part.windows(b"deleted file mode 120000".len())
                    .any(|w| w == b"deleted file mode 120000")
            })
            .unwrap();
        assert!(link.starts_with(&crate::diff::git_header(b"home/u/mask.service")));
        for part in &parts {
            assert!(part.starts_with(b"diff --git "));
        }
        assert_eq!(Plan::diff(&changes), parts.concat());
    }

    #[test]
    fn a_link_removal_applies_and_undoes() {
        let tree = TempTree::new();
        let path = "/etc/unit";
        tree.link(path, "/dev/null");
        let plan = build(
            &tree,
            vec![check(
                1,
                vec![fix(
                    1,
                    path,
                    vec![edit(
                        path,
                        Edit::RemoveLink {
                            target: PathBuf::from("/dev/null"),
                        },
                    )],
                )],
            )],
        )
        .unwrap();
        let stores = Stores::new(RootFs::new(tree.root()).unwrap(), None);
        let applied = plan.apply(&stores, &plan.all()).unwrap();
        assert_eq!(applied.changes[0].action, Action::Remove);
        assert!(!tree.path(path).symlink_metadata().is_ok());
        stores
            .system()
            .undo(applied.transaction.as_deref())
            .unwrap();
        assert_eq!(tree.path(path).read_link().unwrap(), Path::new("/dev/null"));
    }

    #[test]
    fn a_link_removal_in_a_read_only_directory_is_skipped() {
        let tree = TempTree::new();
        tree.link("/ro/unit", "/dev/null");
        let plan = build(
            &tree,
            vec![check(
                1,
                vec![fix(
                    1,
                    "unmask",
                    vec![edit(
                        "/ro/unit",
                        Edit::RemoveLink {
                            target: PathBuf::from("/dev/null"),
                        },
                    )],
                )],
            )],
        )
        .unwrap();
        fs::set_permissions(tree.path("/ro"), fs::Permissions::from_mode(0o555)).unwrap();
        let applied = plan.apply(&stores(&tree, None), &plan.all()).unwrap();
        fs::set_permissions(tree.path("/ro"), fs::Permissions::from_mode(0o755)).unwrap();
        assert_eq!(applied.skipped.len(), 1);
        assert_eq!(applied.skipped[0].reason, Reason::NotPermitted);
        assert_eq!(applied.changes.len(), 0);
        assert_eq!(
            tree.path("/ro/unit").read_link().unwrap(),
            Path::new("/dev/null")
        );
    }

    #[test]
    fn a_file_moved_by_one_fix_takes_no_other() {
        let tree = TempTree::new();
        tree.file("/home/u/a", "a\n").file("/home/u/b", "b\n");
        let moving =
            |n: &str, to: &str| fix(1, n, vec![edit("/home/u/a", Edit::Move { to: to.into() })]);
        let plan = build(
            &tree,
            vec![check(
                1,
                vec![
                    moving("1", "/home/u/x"),
                    moving("2", "/home/u/x"),
                    moving("3", "/home/u/y"),
                    fix(
                        1,
                        "4",
                        vec![
                            edit("/home/u/b", Edit::EndWithNewline),
                            edit("/home/u/a", Edit::EndWithNewline),
                        ],
                    ),
                ],
            )],
        )
        .unwrap();
        assert_eq!(
            reasons(&plan),
            [None, None, Some(Reason::FileMoved), Some(Reason::FileMoved)]
        );
        let changes = plan.changes(&plan.all()).unwrap();
        assert_eq!(changes.len(), 1);
        assert_eq!(changes[0].ids, [id(1)]);
    }

    #[test]
    fn an_edit_that_no_longer_fits_its_file_is_dropped_with_a_warning() {
        let tree = TempTree::new();
        tree.file("/etc/a", "a\n").file("/etc/b", "b\n");
        let plan = build(
            &tree,
            vec![check(
                1,
                vec![
                    fix(1, "1", vec![edit("/etc/a", splice(0..1, "z", "y"))]),
                    fix(
                        1,
                        "2",
                        vec![
                            edit("/etc/b", Edit::EndWithNewline),
                            edit("/etc/a", Edit::EndWithNewline),
                        ],
                    ),
                    fix(1, "3", vec![edit("/etc/b", splice(0..1, "b", "B"))]),
                ],
            )],
        )
        .unwrap();
        assert_eq!(
            reasons(&plan),
            [Some(Reason::Manual), Some(Reason::Manual), None]
        );
        let warning = format!(
            "{}: cannot edit /etc/a: the text the fix is about is no longer there",
            id(1)
        );
        assert_eq!(plan.warnings(), [warning.clone(), warning]);
        let changes = plan.changes(&plan.all()).unwrap();
        assert_eq!(changes.len(), 1);
        assert_eq!(changes[0].after.as_deref(), Some(&b"B\n"[..]));
    }

    const LIST: &str = "/etc/apt/sources.list.d";

    fn uri_fix(finding: Finding, path: &str, from: &str, to: &str) -> Proposal {
        proposal(
            finding,
            Repair::Edits(vec![edit(
                path,
                Edit::Source {
                    format: Format::OneLine,
                    line: 1,
                    ops: vec![source_edit::SourceOp::Replace {
                        field: source_edit::Field::Uris,
                        from: from.into(),
                        to: to.into(),
                    }],
                },
            )]),
        )
    }

    #[test]
    fn source_fixes_that_would_make_apt_refuse_its_sources_are_left_to_the_user() {
        let tree = TempTree::new();
        tree.file(
            &format!("{LIST}/a.list"),
            "deb [signed-by=/k1.gpg] http://x/ noble main\n",
        )
        .file(
            &format!("{LIST}/b.list"),
            "deb [signed-by=/k2.gpg] http://b/ noble main\n",
        )
        .file(
            &format!("{LIST}/c.list"),
            "deb [signed-by=/k3.gpg] http://c/ noble main\n",
        )
        .file(
            &format!("{LIST}/d.list"),
            "deb [signed-by=/k4.gpg] http://d/ noble main\n",
        )
        .file(
            &format!("{LIST}/e.list"),
            "deb [signed-by=/k1.gpg] http://e/ noble main\n",
        )
        // Read twice already: not this run's doing.
        .file(
            &format!("{LIST}/f.list"),
            "deb [signed-by=/k1.gpg] http://x/ noble main\n",
        )
        // One entry that names one source twice.
        .file(
            &format!("{LIST}/g.sources"),
            "Types: deb\nURIs: http://g/ http://g\nSuites: noble\nComponents: main\n",
        )
        // A sources file a fix removes whole.
        .file(
            &format!("{LIST}/h.list"),
            "APT::Get::Trivial-Only \"true\";\n",
        )
        // An entry that is off reads nothing.
        .file(
            &format!("{LIST}/i.list"),
            "# deb [signed-by=/k9.gpg] http://x/ noble main\n",
        );
        let b = format!("{LIST}/b.list");
        let c = format!("{LIST}/c.list");
        let d = format!("{LIST}/d.list");
        let e = format!("{LIST}/e.list");
        let h = format!("{LIST}/h.list");
        let proposals = vec![
            uri_fix(found(1, "b", Some(&b)), &b, "http://b/", "http://x/"),
            uri_fix(
                found(2, "c", None).with_evidence(Evidence::file(&c)),
                &c,
                "http://c/",
                "http://x",
            ),
            uri_fix(found(3, "d", None), &d, "http://d/", "http://x/"),
            uri_fix(found(4, "e", None), &e, "http://e/", "http://x/"),
            proposal(
                found(5, "h", None),
                Repair::Edits(vec![edit(
                    &h,
                    Edit::RemoveAptSetting {
                        key: "apt::get::trivial-only".into(),
                        value: true,
                    },
                )]),
            ),
        ];
        let checks = (1..=5)
            .zip(proposals)
            .map(|(n, p)| check(n, vec![p]))
            .collect();
        let plan = build(&tree, checks).unwrap();
        assert_eq!(
            reasons(&plan),
            [
                Some(Reason::ConflictingSignedBy),
                Some(Reason::ConflictingSignedBy),
                Some(Reason::ConflictingSignedBy),
                None,
                None
            ]
        );
        let warnings = plan.warnings();
        assert_eq!(warnings.len(), 4, "{warnings:?}");
        assert!(warnings[0].starts_with(&format!(
            "{}: the fix for {b}:1 is left to you: apt would then read http://x noble ({LIST}/a.list:1, {b}:1, {LIST}/f.list:1) with different Signed-By values",
            id(1)
        )), "{}", warnings[0]);
        assert!(warnings[1].starts_with(&format!("{}: the fix for {c} is left to you", id(2))));
        assert!(warnings[2].starts_with(&format!("{}: the fix is left to you", id(3))));
        assert_eq!(
            warnings[3],
            format!(
                "after these fixes apt reads http://x noble ({LIST}/a.list:1, {e}:1, {LIST}/f.list:1) from more than one entry and warns about it; keep one of them"
            )
        );
    }

    #[test]
    fn source_files_that_cannot_be_read_stop_the_plan() {
        let tree = TempTree::new();
        tree.link(&format!("{LIST}/loop.list"), "loop.list");
        assert!(
            build(&tree, Vec::new())
                .unwrap_err()
                .to_string()
                .contains("too many levels")
        );
        fs::remove_file(tree.path(&format!("{LIST}/loop.list"))).unwrap();
        fs::set_permissions(tree.path(LIST), fs::Permissions::from_mode(0o000)).unwrap();
        let error = build(&tree, Vec::new()).unwrap_err().to_string();
        fs::set_permissions(tree.path(LIST), fs::Permissions::from_mode(0o755)).unwrap();
        assert!(error.contains("Permission denied"), "{error}");
    }

    #[test]
    fn changes_are_one_per_file_and_skip_what_stays_the_same() {
        let tree = TempTree::new();
        tree.file("/etc/a", "a\n")
            .file("/etc/b", "b\n")
            .dir("/home/u");
        let plan = build(
            &tree,
            vec![check(
                1,
                vec![
                    fix(1, "1", vec![edit("/etc/a", Edit::EndWithNewline)]),
                    fix(
                        1,
                        "2",
                        vec![
                            edit("/etc/b", splice(0..1, "b", "B")),
                            edit(
                                "/home/u/new/c",
                                Edit::Create {
                                    bytes: b"c\n".to_vec(),
                                },
                            ),
                        ],
                    ),
                    fix(
                        1,
                        "3",
                        vec![edit(
                            "/home/u/log",
                            Edit::Append {
                                line: b"x\n".to_vec(),
                            },
                        )],
                    ),
                    fix(
                        1,
                        "4",
                        vec![edit(
                            "/home/u/log",
                            Edit::Append {
                                line: b"x\n".to_vec(),
                            },
                        )],
                    ),
                ],
            )],
        )
        .unwrap();
        let changes = plan.changes(&plan.all()).unwrap();
        let paths: Vec<&str> = changes.iter().map(|c| c.path.as_str()).collect();
        // /etc/a already ends with a newline.
        assert_eq!(paths, ["/etc/b", "/home/u/log", "/home/u/new/c"]);
        assert_eq!(changes[1].action, Action::Create);
        assert_eq!(changes[1].after.as_deref(), Some(&b"x\n"[..]));
        assert_eq!(changes[2].dirs, ["/home/u/new"]);
        assert_eq!(changes[2].before_sha256(), None);
        assert_eq!(
            changes[2].diff(),
            crate::diff::created(b"home/u/new/c", b"c\n")
        );
        assert_eq!(plan.confirmation_order(), [0, 1, 2, 3]);
        let mut accepted = plan.all();
        accepted[1] = false;
        assert_eq!(plan.changes(&accepted).unwrap().len(), 1);
    }

    #[test]
    fn an_empty_create_has_a_git_header_and_file_mode() {
        let tree = TempTree::new();
        tree.dir("/etc/doctor");
        let path = "/etc/doctor/blank-override";
        let plan = build(
            &tree,
            vec![check(
                1,
                vec![fix(
                    1,
                    "Create an empty override",
                    vec![edit(path, Edit::Create { bytes: Vec::new() })],
                )],
            )],
        )
        .unwrap();
        let changes = plan.changes(&plan.all()).unwrap();
        assert_eq!(changes.len(), 1);
        assert_eq!(changes[0].action, Action::Create);
        assert_eq!(changes[0].after.as_deref(), Some(&b""[..]));
        assert_eq!(
            Plan::diff(&changes),
            b"diff --git a/etc/doctor/blank-override b/etc/doctor/blank-override\nnew file mode 100644\n"
        );
    }

    #[test]
    fn a_patch_with_a_move_opens_every_file_with_a_git_header() {
        let tree = TempTree::new();
        tree.file("/home/u/a", "a\n").file("/home/u/b", "b\n");
        let plan = build(
            &tree,
            vec![check(
                1,
                vec![
                    fix(
                        1,
                        "1",
                        vec![edit(
                            "/home/u/a",
                            Edit::Move {
                                to: "/home/u/c".into(),
                            },
                        )],
                    ),
                    fix(1, "2", vec![edit("/home/u/b", splice(0..1, "b", "B"))]),
                ],
            )],
        )
        .unwrap();
        // Every item accepted, the hand-made one too: it changes nothing.
        let mut plan = plan;
        plan.items.push(Item {
            finding: found(1, "3", None),
            outcome: Outcome::Manual(Reason::Manual),
            command: None,
            resources: None,
        });
        plan.without_session();
        assert_eq!(manual_reasons(&plan), [Reason::Manual]);
        let changes = plan.changes(&[true, true, true]).unwrap();
        assert_eq!(changes, plan.changes(&plan.all()).unwrap());
        let parts = Plan::file_diffs(&changes);
        assert_eq!(parts[0], crate::diff::renamed(b"home/u/a", b"home/u/c"));
        assert!(parts[1].starts_with(&crate::diff::git_header(b"home/u/b")));
        assert_eq!(Plan::diff(&changes), parts.concat());
    }

    /// A plan of these items over files with these bytes, made by hand.
    fn handmade(files: &[(&str, &str)], items: Vec<Vec<(&str, Edit)>>) -> Plan {
        Plan {
            root: "/".into(),
            ids: Vec::new(),
            items: items
                .into_iter()
                .map(|edits| Item {
                    finding: found(1, "x", None),
                    outcome: Outcome::Edits(
                        edits.into_iter().map(|(p, e)| (p.to_owned(), e)).collect(),
                    ),
                    command: None,
                    resources: None,
                })
                .collect(),
            files: files
                .iter()
                .map(|(path, bytes)| {
                    (
                        (*path).to_owned(),
                        Original {
                            link: false,
                            bytes: bytes.as_bytes().to_vec(),
                            owner: Owner {
                                mode: 0o644,
                                uid: 0,
                                gid: 0,
                            },
                            hardlinked: false,
                            absent: false,
                            dirs: Vec::new(),
                        },
                    )
                })
                .collect(),
            moves: BTreeMap::new(),
            warnings: Vec::new(),
            stale_actions: Vec::new(),
            manual_actions: Vec::new(),
        }
    }

    #[test]
    fn a_moved_file_takes_no_edit_and_one_destination() {
        let to = |p: &str| Edit::Move { to: p.into() };
        let plan = handmade(
            &[("/a", "a\n")],
            vec![vec![("/a", to("/b")), ("/a", Edit::EndWithNewline)]],
        );
        assert!(matches!(
            plan.changes(&[true]),
            Err(EditError::MovedAndEdited)
        ));
        let plan = handmade(
            &[("/a", "a\n")],
            vec![vec![("/a", to("/b"))], vec![("/a", to("/c"))]],
        );
        assert!(matches!(
            plan.changes(&[true, true]),
            Err(EditError::MovedAndEdited)
        ));
        assert!(matches!(
            render(b"a\n", false, &[&to("/b")]),
            Err(EditError::MovedAndEdited)
        ));
    }

    #[test]
    fn rendering_combines_the_edits_of_one_file() {
        let status = "Package: grep\nArchitecture: amd64\nAuto-Installed: 1\n";
        let manual = Edit::MarkManual {
            package: "grep".into(),
            native: Some("amd64".into()),
        };
        assert_eq!(
            render(status.as_bytes(), false, &[&manual]).unwrap(),
            Some(Vec::new())
        );
        assert!(matches!(
            render(b"abc", false, &[&splice(0..1, "x", "y")]),
            Err(EditError::Moved)
        ));
        let create = |bytes: &str| Edit::Create {
            bytes: bytes.into(),
        };
        assert!(matches!(
            render(b"", false, &[&create("x")]),
            Err(EditError::Overlap)
        ));
        assert!(matches!(
            render(b"", true, &[&create("x"), &create("y")]),
            Err(EditError::Overlap)
        ));
        assert!(matches!(
            render(b"", true, &[&create("x"), &splice(0..0, "", "y")]),
            Err(EditError::Overlap)
        ));
        assert_eq!(
            render(b"", true, &[&create("x\n"), &create("x\n")]).unwrap(),
            Some(b"x\n".to_vec())
        );
        let line = Edit::Append {
            line: b"b\n".to_vec(),
        };
        assert_eq!(
            render(b"a", false, &[&line, &line]).unwrap(),
            Some(b"a\nb\n".to_vec())
        );
        // A true value, and a false one, of an apt setting.
        let on = Edit::RemoveAptSetting {
            key: "apt::x".into(),
            value: true,
        };
        let off = Edit::RemoveAptSetting {
            key: "apt::y".into(),
            value: false,
        };
        let text = b"APT::X \"true\";\nAPT::Y \"false\";\nAPT::Z \"1\";\n";
        assert_eq!(
            render(text, false, &[&on, &off]).unwrap(),
            Some(b"APT::Z \"1\";\n".to_vec())
        );
        assert_eq!(render(b"APT::X \"yes\";\n", false, &[&on]).unwrap(), None);
    }

    #[test]
    fn a_file_replaced_whole_is_one_change_with_its_kind() {
        let replace = |bytes: &str| Edit::Replace {
            bytes: bytes.into(),
            kind: ChangeKind::KeyringReplaced,
        };
        // The same replacement asked for by two fixes is made once.
        let plan = handmade(
            &[("/k", "old"), ("/s", "s\n")],
            vec![
                vec![("/k", replace("new")), ("/s", Edit::EndWithNewline)],
                vec![("/k", replace("new"))],
            ],
        );
        let changes = plan.changes(&plan.all()).unwrap();
        assert_eq!(changes.len(), 1, "{changes:?}");
        let doc = changes[0].doc();
        assert_eq!(
            (doc.action, doc.kind, changes[0].after.as_deref()),
            (
                Action::Edit,
                Some(ChangeKind::KeyringReplaced),
                Some(&b"new"[..])
            )
        );
        assert_eq!(
            serde_json::to_value(&doc).unwrap()["kind"],
            serde_json::json!("keyring-replaced")
        );
        assert_eq!(ChangeKind::Move.to_string(), "move");
        // A file replaced whole takes no other edit, nor another
        // replacement, and an absent file cannot be replaced.
        assert!(matches!(
            render(b"old", false, &[&replace("a"), &replace("b")]),
            Err(EditError::Overlap)
        ));
        assert!(matches!(
            render(b"old", false, &[&replace("a"), &splice(0..1, "o", "x")]),
            Err(EditError::Overlap)
        ));
        assert!(matches!(
            render(b"", true, &[&replace("a")]),
            Err(EditError::Overlap)
        ));
        assert_eq!(
            render(b"old", false, &[&replace("same")]).unwrap(),
            Some(b"same".to_vec())
        );
    }

    #[test]
    fn a_stored_plan_holds_only_while_its_root_and_files_do() {
        let tree = TempTree::new();
        tree.file("/etc/a", "a\n").file("/etc/b", "b\n");
        let proposals = || {
            vec![
                fix(1, "1", vec![edit("/etc/a", splice(0..1, "a", "A"))]),
                fix(1, "2", vec![edit("/etc/b", splice(0..1, "b", "B"))]),
            ]
        };
        let plan = build(&tree, vec![check(1, proposals())]).unwrap();
        let mut accepted = plan.all();
        accepted[1] = false;
        let mut stored = plan.doc(&plan.changes(&accepted).unwrap());
        // The plan of now keeps only the fixes of the files stored.
        let mut now = build(&tree, vec![check(1, proposals())]).unwrap();
        now.verify(&stored).unwrap();
        assert_eq!(now.items().len(), 1);
        tree.file("/etc/a", "z\n");
        let mut now = build(&tree, vec![check(1, proposals())]).unwrap();
        let error = now.verify(&stored).unwrap_err();
        assert_eq!(error.to_string(), "/etc/a changed since the plan was made");
        assert_eq!(error.paths(), ["/etc/a"]);
        stored.root = "/elsewhere".into();
        assert_eq!(
            now.verify(&stored).unwrap_err().to_string(),
            format!(
                "the plan was made for the root /elsewhere, not {}",
                now.root()
            )
        );
    }

    #[test]
    fn a_stored_plan_acts_only_as_planned() {
        let tree = TempTree::new();
        let mut cx = context(&tree);
        cx.probes = Arc::new(Probes::live(LiveEnv::default(), None, false));
        let reload = SessionAction::reload(Session::Sway, "/run/sway-1.sock");
        let planned = |action: &SessionAction| {
            registry(vec![check(
                1,
                vec![proposal(
                    found(1, "a", None),
                    Repair::Action(action.clone()),
                )],
            )])
        };
        let plan = Plan::build(&cx, &planned(&reload), &[]).unwrap();
        let stored = plan.doc(&[]);
        let mut same = Plan::build(&cx, &planned(&reload), &[]).unwrap();
        same.verify(&stored).unwrap();
        assert!(same.stale_actions().is_empty());
        assert_eq!(same.action_docs(), stored.actions);
        // The session now answers on another socket: the planned action is
        // stale and the new one is left to the user.
        let moved = SessionAction::reload(Session::Sway, "/run/sway-2.sock");
        let mut other = Plan::build(&cx, &planned(&moved), &[]).unwrap();
        other.verify(&stored).unwrap();
        assert_eq!(other.stale_actions(), stored.actions);
        assert_eq!(manual_reasons(&other), [Reason::NeedsSession]);
    }

    fn stores(tree: &TempTree, home: Option<&str>) -> Stores {
        Stores::new(RootFs::new(tree.root()).unwrap(), home)
    }

    #[test]
    fn applying_writes_the_accepted_changes_to_the_store_they_belong_to() {
        let tree = TempTree::new();
        tree.file("/etc/a", "a\n").file("/home/u/b", "b\n");
        let plan = build(
            &tree,
            vec![check(
                1,
                vec![
                    fix(1, "1", vec![edit("/etc/a", splice(0..1, "a", "A"))]),
                    fix(1, "2", vec![edit("/home/u/b", splice(0..1, "b", "B"))]),
                ],
            )],
        )
        .unwrap();
        let none = plan
            .apply(&stores(&tree, Some("/home/u")), &[false, false])
            .unwrap();
        assert_eq!(none.transaction, None);
        assert!(none.changes.is_empty() && none.skipped.is_empty());
        assert!(!tree.path("/var").exists());
        let applied = plan
            .apply(&stores(&tree, Some("/home/u")), &plan.all())
            .unwrap();
        assert_eq!(applied.transactions.len(), 2);
        assert_eq!(applied.transaction.as_ref(), applied.transactions.first());
        assert!(applied.transactions[0] < applied.transactions[1]);
        assert_eq!(fs::read(tree.path("/etc/a")).unwrap(), b"A\n");
        assert_eq!(fs::read(tree.path("/home/u/b")).unwrap(), b"B\n");
        assert!(tree.path("/home/u/.local/state/regolith-doctor").is_dir());
        // The files are not what the plan saw any more.
        let error = plan.apply(&stores(&tree, None), &plan.all()).unwrap_err();
        assert_eq!(
            error.to_string(),
            "/etc/a, /home/u/b changed while the fix was prepared"
        );
    }

    #[test]
    fn fixes_the_doctor_may_not_make_are_skipped_and_the_others_applied() {
        let tree = TempTree::new();
        tree.file("/etc/a", "a\n")
            .file("/ro/b", "b\n")
            .file("/ro/m", "m\n")
            .file("/home/u/m", "m\n")
            .dir("/data")
            .link("/home/u/link", "/data")
            .dir("/ro/dir");
        let plan = build(
            &tree,
            vec![check(
                1,
                vec![
                    fix(1, "1", vec![edit("/etc/a", splice(0..1, "a", "A"))]),
                    fix(1, "2", vec![edit("/ro/b", splice(0..1, "b", "B"))]),
                    fix(
                        1,
                        "3",
                        vec![edit(
                            "/home/u/link/c",
                            Edit::Create {
                                bytes: b"c".to_vec(),
                            },
                        )],
                    ),
                    fix(
                        1,
                        "4",
                        vec![edit(
                            "/ro/dir/c",
                            Edit::Create {
                                bytes: b"c".to_vec(),
                            },
                        )],
                    ),
                    fix(
                        1,
                        "5",
                        vec![edit(
                            "/ro/m",
                            Edit::Move {
                                to: "/home/u/moved".into(),
                            },
                        )],
                    ),
                    fix(
                        1,
                        "6",
                        vec![edit(
                            "/home/u/m",
                            Edit::Move {
                                to: "/home/u/there".into(),
                            },
                        )],
                    ),
                ],
            )],
        )
        .unwrap();
        // Something takes the move's destination after the plan.
        tree.file("/home/u/there", "");
        fs::set_permissions(tree.path("/ro"), fs::Permissions::from_mode(0o555)).unwrap();
        fs::set_permissions(tree.path("/ro/dir"), fs::Permissions::from_mode(0o555)).unwrap();
        let applied = plan.apply(&stores(&tree, None), &plan.all());
        fs::set_permissions(tree.path("/ro/dir"), fs::Permissions::from_mode(0o755)).unwrap();
        fs::set_permissions(tree.path("/ro"), fs::Permissions::from_mode(0o755)).unwrap();
        let applied = applied.unwrap();
        let skipped: Vec<(usize, &str, Reason, Option<&str>)> = applied
            .skipped
            .iter()
            .map(|s| (s.item, s.path.as_str(), s.reason, s.detail.as_deref()))
            .collect();
        assert_eq!(
            skipped,
            [
                (
                    2,
                    "/home/u/link/c",
                    Reason::ThroughLink,
                    Some("/home/u/link is a symbolic link to /data")
                ),
                (
                    5,
                    "/home/u/m",
                    Reason::DestinationExists,
                    Some("/home/u/there is already there")
                ),
                (1, "/ro/b", Reason::NotPermitted, None),
                (3, "/ro/dir/c", Reason::NotPermitted, None),
                (4, "/ro/m", Reason::NotPermitted, None),
            ]
        );
        assert_eq!(applied.changes.len(), 1);
        assert_eq!(fs::read(tree.path("/etc/a")).unwrap(), b"A\n");
        assert_eq!(fs::read(tree.path("/ro/b")).unwrap(), b"b\n");
    }

    #[test]
    fn a_move_and_a_removal_are_applied() {
        let tree = TempTree::new();
        tree.file("/home/u/a", "a\n")
            .file("/etc/apt/apt.conf.d/50x", "APT::X \"true\";\n");
        let plan = build(
            &tree,
            vec![check(
                1,
                vec![
                    fix(
                        1,
                        "1",
                        vec![edit(
                            "/home/u/a",
                            Edit::Move {
                                to: "/home/u/old/a".into(),
                            },
                        )],
                    ),
                    fix(
                        1,
                        "2",
                        vec![edit(
                            "/etc/apt/apt.conf.d/50x",
                            Edit::RemoveAptSetting {
                                key: "apt::x".into(),
                                value: true,
                            },
                        )],
                    ),
                ],
            )],
        )
        .unwrap();
        let changes = plan.changes(&plan.all()).unwrap();
        let actions: Vec<Action> = changes.iter().map(|c| c.action).collect();
        assert_eq!(actions, [Action::Remove, Action::Move]);
        let applied = plan
            .apply(&stores(&tree, Some("/home/u")), &plan.all())
            .unwrap();
        assert_eq!(applied.transactions.len(), 2);
        assert!(!tree.path("/etc/apt/apt.conf.d/50x").exists());
        assert_eq!(fs::read(tree.path("/home/u/old/a")).unwrap(), b"a\n");
    }
}
