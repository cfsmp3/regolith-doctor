//! Plans: what the fixes of one run change, file by file.

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::os::unix::fs::MetadataExt;
use std::path::Path;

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
            (Action::Create, Some(after), _) => diff::created(relative.as_bytes(), after),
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
            kind: moved.then_some(Action::Move),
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
    /// For `move`: the action again.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub kind: Option<Action>,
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
                .fixes(cx)
                .map_err(|e| FixError::Plan(format!("{id} failed to run: {e}")))?;
            proposals.extend(found);
        }
        proposals.sort_by(|a, b| report::order(&a.finding, &b.finding));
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
                Repair::Edits(edits) => plan.resolve(cx, &proposal.finding, edits)?,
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
                    if let Edit::Move { to } = edit {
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
            let conflict = list
                .iter()
                .any(|(path, edit)| match (moved.get(path), edit) {
                    (Some(to), Edit::Move { to: mine }) => to != mine,
                    (Some(_), _) => true,
                    (None, _) => false,
                });
            if conflict {
                item.outcome = Outcome::Manual(Reason::FileMoved);
            } else {
                for (path, edit) in list {
                    if matches!(edit, Edit::Move { .. }) {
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
    ) -> Result<Outcome, FixError> {
        let mut resolved = Vec::new();
        for mut edit in edits {
            let error = |e: &dyn std::fmt::Display| FixError::Plan(e.to_string());
            if let Edit::Move { to } = &edit.edit {
                // A move renames the file itself: no link on its path.
                let path = lexical(&edit.path);
                let canonical = cx.fs.canonical(&path).map_err(|e| error(&e))?;
                if canonical.as_deref() != Some(Path::new(&path)) {
                    return Ok(Outcome::Manual(if canonical.is_some() {
                        Reason::ThroughLink
                    } else {
                        Reason::Manual
                    }));
                }
                match Plan::destination(cx, to)? {
                    Ok((destination, dirs)) => {
                        self.moves.insert(path, (destination.clone(), dirs));
                        edit.edit = Edit::Move { to: destination };
                    }
                    Err(reason) => return Ok(Outcome::Manual(reason)),
                }
            }
            // A file to create is named by its path as given: what sits
            // there, if anything, is looked at when the plan is applied.
            let canonical = match edit.edit {
                Edit::Create { .. } => None,
                _ => cx.fs.canonical(&edit.path).map_err(|e| error(&e))?,
            };
            let creates = matches!(edit.edit, Edit::Create { .. } | Edit::Append { .. });
            let Some(path) = canonical.and_then(|p| p.to_str().map(str::to_owned)) else {
                if creates {
                    let path = lexical(&edit.path);
                    if !self.files.contains_key(&path) {
                        let dirs = missing_dirs(cx, &path).map_err(|e| error(&e))?;
                        self.files.insert(
                            path.clone(),
                            Original {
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
            if !self.files.contains_key(&path) {
                let host = cx.fs.host_path(&path).map_err(|e| error(&e))?;
                let meta = fs::symlink_metadata(&host).map_err(|e| error(&e))?;
                if !meta.is_file() {
                    return Ok(Outcome::Manual(Reason::Manual));
                }
                let bytes = fs::read(&host)
                    .map_err(|e| FixError::Plan(format!("cannot read {path}: {e}")))?;
                self.files.insert(
                    path.clone(),
                    Original {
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
                    path: path.clone(),
                    action: Action::Move,
                    ids,
                    before: original.bytes.clone(),
                    after,
                    dirs,
                    destination: Some(destination),
                    owner: original.owner,
                });
                continue;
            }
            if after.as_deref() == Some(original.bytes.as_slice()) {
                continue;
            }
            changes.push(Change {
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
        let moves: Vec<&String> = edits
            .iter()
            .filter_map(|edit| match edit {
                Edit::Move { to } => Some(to),
                _ => None,
            })
            .collect();
        if let Some(first) = moves.first() {
            if moves.len() != edits.len() || moves.iter().any(|to| to != first) {
                return Err(EditError::MovedAndEdited);
            }
            return Ok(Some(Rendered {
                after: Some(original.bytes.clone()),
                ids,
                destination: Some((*first).clone()),
            }));
        }
        let after = render(&original.bytes, original.absent, &edits)?;
        Ok(Some(Rendered {
            after,
            ids,
            destination: None,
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
        let git = changes.iter().any(|c| c.action == Action::Move);
        changes
            .iter()
            .map(|change| {
                let mut out = Vec::new();
                if git && change.action != Action::Move {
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
                            .check_move(&change.path, to)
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
                state.read(&c.path).ok().flatten().as_deref() != Some(c.before.as_slice())
                    || state.owner(&c.path).ok().flatten() != Some(c.owner)
                    || c.destination
                        .as_deref()
                        .is_some_and(|to| state.check_move(&c.path, to).is_err())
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
            Edit::Append { line } => {
                if !appended.contains(&line.as_slice()) {
                    appended.push(line);
                }
            }
            Edit::EndWithNewline => {}
            Edit::Move { .. } => return Err(EditError::MovedAndEdited),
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
}
