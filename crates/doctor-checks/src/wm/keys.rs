//! CFG-001, CFG-012, CFG-019 and KBD-004: bindings and the resources they
//! read.
//!
//! - CFG-001: a user binding on a key a loaded shipped partial binds, by
//!   the session's rule (`same_as` in `config`).
//!   Also two shipped bindings the user's resources put on one key.
//! - CFG-012: a change that reaches one session only: a resource default
//!   that disagrees with the shipped one (unless CFG-017 reports the line:
//!   the resources override it in both sessions), a key bound in one
//!   session's folder only, and `common-wm` lines i3 misreads. A program
//!   default the system lacks is never proposed as an Xresources line.
//! - CFG-019: two of the user's bindings the user's resources put on one
//!   key.
//! - KBD-004: user bindings that spell `Mod1` or `Mod4` out while the
//!   modifier resources are swapped, when neither `$mod` nor `$alt`
//!   stands for that modifier.

use std::collections::HashSet;

use doctor_core::fix::{Edit, FileEdit, Proposal};
use doctor_core::program::{self, Program};
use doctor_core::wm::bind::{BindKind, Identity, sway_only};
use doctor_core::wm::lines::split_args;
use doctor_core::wm::partials::Folder;
use doctor_core::wm::{Binding, Config, Model, Origin, Role, VarKind, Wm};
use doctor_core::xkb::keysym;
use doctor_core::xres::session::resolve;
use doctor_core::{Context, Evidence, Finding, FixClass, Session, Severity};

use super::{
    DuplicateBinding, Facts, LiteralModifiers, OneSession, UserPairs, combo, debian, is_home,
    line_evidence, proposal, session_name, shipped_line,
};

/// The binding of a loaded shipped file that `binding` (at `at`) hits:
/// for i3 the first, which keeps the key; for sway the latest before it,
/// which it overwrites, or else the first after it.
fn shipped_twin(config: &Config, at: usize, wm: Wm) -> Option<usize> {
    let binding = &config.bindings[at];
    let twin = |index: &usize| {
        let a = &config.bindings[*index];
        config.files[a.file].kind == Role::Shipped && a.same_key(binding, wm)
    };
    match wm {
        Wm::I3 => (0..config.bindings.len()).find(twin),
        Wm::Sway => (0..at)
            .rev()
            .find(twin)
            .or_else(|| (at + 1..config.bindings.len()).find(twin)),
    }
}

/// The edit that inserts ` --no-warn` right after the `bindsym` or
/// `bindcode` keyword of a binding's line.
pub(super) fn no_warn(config: &Config, binding: &Binding) -> Option<FileEdit> {
    let file = &config.files[binding.file];
    let line = &file.lines[binding.line];
    let bytes = &file.bytes[line.range.clone()];
    let start = bytes.iter().position(|&b| b != b' ' && b != b'\t')?;
    let length = bytes[start..]
        .iter()
        .position(|&b| b == b' ' || b == b'\t' || b == b'\n')
        .unwrap_or(bytes.len() - start);
    let keyword = std::str::from_utf8(&bytes[start..start + length]).ok()?;
    if !keyword.eq_ignore_ascii_case("bindsym") && !keyword.eq_ignore_ascii_case("bindcode") {
        return None;
    }
    let at = line.range.start + start + length;
    Some(FileEdit {
        path: file.path.clone(),
        edit: Edit::Splice {
            range: at..at,
            expect: Vec::new(),
            with: b" --no-warn".to_vec(),
        },
    })
}

/// Whether a binding repeats another: the same binding once variables are
/// expanded (kind, flags, modifiers, key and command), however each line
/// spells it (a Regolith 2 variable name, the modifier written out).
fn repeats(binding: &Binding, other: &Binding) -> bool {
    binding.kind == other.kind
        && binding.flags == other.flags
        && binding.modifiers == other.modifiers
        && binding.key == other.key
        && binding.command == other.command
}

/// Whether the judged configuration of `session` reads the line of
/// `binding` too, and there the line repeats the shipped binding it hits.
fn repeats_there(facts: &Facts, session: Session, binding: &Binding) -> bool {
    let repeat = |config: &Config| {
        let at = config
            .bindings
            .iter()
            .position(|b| b.origin == binding.origin)?;
        let twin = shipped_twin(config, at, Wm::of(session))?;
        Some(repeats(&config.bindings[at], &config.bindings[twin]))
    };
    facts.config(session).and_then(repeat).unwrap_or(false)
}

/// The edit that removes a binding's line, with its newline (the newline
/// before it for a last line without one).
fn remove_line(config: &Config, binding: &Binding) -> FileEdit {
    let file = &config.files[binding.file];
    let line = &file.lines[binding.line].range;
    let range = if file.bytes.get(line.end) == Some(&b'\n') {
        line.start..line.end + 1
    } else if line.start > 0 {
        line.start - 1..line.end
    } else {
        line.clone()
    };
    FileEdit {
        path: file.path.clone(),
        edit: Edit::Splice {
            expect: file.bytes[range.clone()].to_vec(),
            range,
            with: Vec::new(),
        },
    }
}

/// The resource whose value is the key of a shipped binding: the last
/// part of the line's key combination is a variable that the line in force
/// sets with `set_from_resource`, and the user's resources leave it at its
/// default (a key the user chose stays), or with `set`, set it. Returns
/// the resource key.
fn key_resource(config: &Config, binding: &Binding, set: bool) -> Option<String> {
    let args = split_args(config.raw(binding.file, binding.line));
    let written = args.iter().skip(1).find(|a| !a.starts_with("--"))?;
    let name = written.rsplit('+').next()?.strip_prefix('$')?;
    let same = |a: &str| match Wm::of(config.session) {
        Wm::I3 => a.eq_ignore_ascii_case(name),
        Wm::Sway => a == name,
    };
    let var = config.variables.iter().rev().find(|v| same(&v.name))?;
    let resource = var.resource.as_ref()?;
    (var.kind == VarKind::SetFromResource && resource.uses_default != set)
        .then(|| resource.key.clone())
}

/// Whether a `bindsym` binding's key names no key the window manager
/// knows (i3 matches the name exactly, sway in any case), such as `none`,
/// which users write to switch a binding off. i3 leaves such a binding
/// unbound but still counts two of them as one key (Duplicate keybinding);
/// sway rejects the line (`Unknown key or button`).
fn names_no_key(binding: &Binding, wm: Wm) -> bool {
    let key = binding.key.to_ascii_lowercase();
    let button = key
        .strip_prefix("button")
        .is_some_and(|n| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()));
    let sym = match wm {
        Wm::I3 => keysym::from_name(&binding.key),
        Wm::Sway => keysym::from_name_case_insensitive(&binding.key),
    };
    binding.kind == BindKind::Bindsym && !button && sym.unwrap_or(0) == 0
}

/// The keys the fix may move a shipped binding to: function keys, which
/// every layout types, alone and with Shift, Control or both.
fn free_key_candidates() -> impl Iterator<Item = String> {
    ["", "Shift+", "Control+", "Control+Shift+"]
        .into_iter()
        .flat_map(|mods| (1..=12).map(move |n| format!("{mods}F{n}")))
}

/// The user files whose bindings go with the copy CFG-002 moves aside, as
/// indices into the files of `config`; a user file of its own stays, and
/// so do its duplicates.
fn covered(config: &Config) -> Vec<usize> {
    super::files::same_name_files(config)
        .into_iter()
        .filter(|&index| {
            config.model == Some(Model::Replacement)
                || super::files::is_copy(config, &config.files[index])
        })
        .collect()
}

/// The bindings of `config` that stay once the copies CFG-002 moves aside
/// are gone, each with the earlier binding on its key among them.
fn staying(config: &Config) -> Vec<(&Binding, Option<Origin>)> {
    let gone = covered(config);
    let kept = |o: &Origin| {
        config
            .bindings
            .iter()
            .find(|a| a.origin == *o)
            .is_none_or(|a| !gone.contains(&a.file))
    };
    config
        .bindings
        .iter()
        .filter(|b| !gone.contains(&b.file))
        .map(|b| (b, b.same_as.clone().filter(|o| kept(o))))
        .collect()
}

/// Where a shipped binding moves to free the key of a user binding.
struct Remap {
    /// The resource key.
    key: String,
    /// Its new value.
    value: String,
    /// The shipped binding's key combination afterwards.
    moved: String,
}

/// The resource value that moves the shipped binding `twin` off the key
/// of the user binding `user`: the first candidate with which, in every
/// judged session, no two bindings share a key that did not share one
/// before (counting the resources already chosen in `chosen`), the user
/// binding shares its key with no binding, and no user binding changes.
/// The bindings of the copies CFG-002 moves aside in the same run do not
/// count ([`covered`]): `fix` applies both. `accept` judges the rebuilt
/// configuration of the user binding's session too. `None` when the
/// shipped key is not a resource of its own, or no candidate works.
fn remap(
    cx: &Context,
    facts: &Facts,
    config: &Config,
    [user, twin]: [&Binding; 2],
    chosen: &mut Vec<(String, String)>,
    accept: &dyn Fn(&Config) -> bool,
) -> Option<Remap> {
    facts.world.home()?;
    let key = key_resource(config, twin, false)?;
    // The user binding alone on its key, and where the shipped one went.
    let outcome = |rebuilt: &Config| -> Option<String> {
        let kept = staying(rebuilt);
        let alone = kept.iter().all(|(_, e)| e.as_ref() != Some(&user.origin))
            && kept
                .iter()
                .find(|(b, _)| b.origin == user.origin)
                .is_some_and(|(_, e)| e.is_none());
        let moved = rebuilt.bindings.iter().find(|b| b.origin == twin.origin);
        moved.filter(|_| alone && accept(rebuilt)).map(combo)
    };
    if let Some((_, value)) = chosen.iter().find(|(k, _)| *k == key) {
        let rebuilt = facts
            .world
            .config_with_resources(&cx.fs, config.session, chosen);
        return Some(Remap {
            key,
            value: value.clone(),
            moved: outcome(&rebuilt)?,
        });
    }
    type Links = HashSet<(Origin, Origin)>;
    let links = |c: &Config| -> Links {
        staying(c)
            .into_iter()
            .filter_map(|(b, e)| Some((b.origin.clone(), e?)))
            .collect()
    };
    let user_bindings = |c: &Config| -> Vec<(Origin, Identity)> {
        staying(c)
            .into_iter()
            .map(|(b, _)| b)
            .filter(|b| is_home(c, &c.files[b.file]))
            .map(|b| (b.origin.clone(), b.identity.clone()))
            .collect()
    };
    let before: Vec<(Links, Vec<(Origin, Identity)>)> = facts
        .configs
        .iter()
        .map(|c| {
            let base = facts.world.config_with_resources(&cx.fs, c.session, chosen);
            (links(&base), user_bindings(&base))
        })
        .collect();
    for value in free_key_candidates() {
        let mut overrides = chosen.clone();
        overrides.push((key.clone(), value.clone()));
        let mut moved = None;
        let mut fits = true;
        for (c, (was, users)) in facts.configs.iter().zip(&before) {
            let rebuilt = facts
                .world
                .config_with_resources(&cx.fs, c.session, &overrides);
            // The resource moves a user binding too: so would every value.
            if user_bindings(&rebuilt) != *users {
                return None;
            }
            if c.session == config.session {
                moved = outcome(&rebuilt);
            }
            fits &= links(&rebuilt).is_subset(was);
        }
        if let (true, Some(moved)) = (fits, moved) {
            chosen.push((key.clone(), value.clone()));
            return Some(Remap { key, value, moved });
        }
    }
    None
}

/// A move of a shipped binding off the key of a user binding that another
/// check offers: the resource line appended, and the shipped binding's key
/// combination afterwards.
pub(crate) struct ShippedMove {
    /// The resource key.
    pub key: String,
    /// Its new value.
    pub value: String,
    /// The shipped binding's key combination afterwards.
    pub moved: String,
    /// The edit that appends the resource line.
    pub edit: FileEdit,
}

/// The moves of shipped bindings that other checks offer (KBD-002's
/// `bindcode` clashes), chosen after CFG-001's own and after each other,
/// so that the fixes of one run never share a key.
pub(crate) struct ShippedMoves {
    facts: Facts,
    chosen: Vec<(String, String)>,
}

impl ShippedMoves {
    pub(crate) fn new(cx: &Context) -> ShippedMoves {
        let facts = Facts::gather(cx);
        let mut chosen = Vec::new();
        duplicates_choosing(cx, &facts, &mut chosen);
        ShippedMoves { facts, chosen }
    }

    /// The move, as CFG-001 moves a shipped binding ([`remap`]), of the
    /// shipped binding at `shipped` (path and line) off the key of the
    /// user binding at `user` in the judged configuration of `session`;
    /// `accept` judges the session's configuration rebuilt with the new
    /// value too.
    pub(crate) fn off(
        &mut self,
        cx: &Context,
        session: Session,
        [user, shipped]: [(&str, u32); 2],
        accept: &dyn Fn(&Config) -> bool,
    ) -> Option<ShippedMove> {
        let config = self.facts.config(session)?;
        let at = |(path, line): (&str, u32)| {
            config
                .bindings
                .iter()
                .find(|b| b.origin.path == path && b.origin.line == line)
        };
        let user = at(user).filter(|b| is_home(config, &config.files[b.file]))?;
        let twin = at(shipped).filter(|b| config.files[b.file].kind == Role::Shipped)?;
        let remap = remap(
            cx,
            &self.facts,
            config,
            [user, twin],
            &mut self.chosen,
            accept,
        )?;
        let path = doctor_core::session::settings::Layers::for_context(cx, session)
            .user_path("Xresources")?;
        let edit = FileEdit {
            path,
            edit: Edit::Append {
                line: format!("{}: {}\n", remap.key, remap.value).into_bytes(),
            },
        };
        Some(ShippedMove {
            key: remap.key,
            value: remap.value,
            moved: remap.moved,
            edit,
        })
    }
}

/// How a fix frees the key two shipped bindings share.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Freeing {
    /// The binding whose key the user did not set moves through its own
    /// key resource, appended to the user's resources.
    Move,
    /// The other binding's key is not a resource of its own: the user's
    /// resource takes the new key.
    NoResource,
    /// No free key works for the other binding: the user's resource takes
    /// the new key.
    NoFreeKey,
}

/// The fix for two shipped bindings the user's resources put on one key:
/// how, the resource written and its new value, the value it had (for a
/// user's resource), the edit, the binding that moves with its key
/// combination before and after.
struct Rekey {
    how: Freeing,
    key: String,
    value: String,
    old: String,
    edit: FileEdit,
    from: String,
    moved: String,
}

/// For two shipped bindings the user's resources put on one key: first,
/// the binding of the two (`binding`, then `twin`) whose key is a resource
/// the user's resources leave at its default moves, through that resource
/// appended to `~/.config/regolith3/Xresources`, so the user's choice
/// stays. Failing that, the first of the two whose key is a resource the
/// user set in a home file takes the new key on that line, which must hold
/// the value as read (not continued). The key is the first candidate with
/// which, in every judged session, each binding that reads the resource is
/// alone on its new key and no user binding changes (counting the
/// resources already chosen in `chosen`; the bindings of the copies
/// CFG-002 moves aside in the same run do not count). `None` when neither
/// way works.
fn rekey(
    cx: &Context,
    facts: &Facts,
    config: &Config,
    resolved: &doctor_core::xres::session::Resolved,
    pair: [&Binding; 2],
    chosen: &mut Vec<(String, String)>,
) -> Option<Rekey> {
    let home = facts.world.home()?;
    let resource_file = resolved.layers.user_path("Xresources")?;
    // The bindings whose key combination differs, each alone on its key.
    let alone = |before: &Config, after: &Config| {
        let gone = covered(after);
        let stays = |o: &Origin| {
            after
                .bindings
                .iter()
                .find(|a| a.origin == *o)
                .is_some_and(|a| !gone.contains(&a.file))
        };
        after
            .bindings
            .iter()
            .filter(|b| !gone.contains(&b.file))
            .all(|b| {
                let was = before.bindings.iter().find(|a| a.origin == b.origin);
                was.is_none_or(|a| combo(a) == combo(b))
                    || (!b.same_as.as_ref().is_some_and(stays)
                        && after.bindings.iter().all(|o| {
                            o.same_as.as_ref() != Some(&b.origin) || gone.contains(&o.file)
                        }))
            })
    };
    let user_bindings = |c: &Config| -> Vec<(Origin, Identity)> {
        let gone = covered(c);
        c.bindings
            .iter()
            .filter(|b| is_home(c, &c.files[b.file]) && !gone.contains(&b.file))
            .map(|b| (b.origin.clone(), b.identity.clone()))
            .collect()
    };
    // The value of `key` that moves `binding` off the key, with its key
    // combination afterwards.
    let search = |binding: &Binding, key: &str, chosen: &[(String, String)]| {
        let moved_in = |rebuilt: &Config| {
            rebuilt
                .bindings
                .iter()
                .find(|b| b.origin == binding.origin)
                .map(combo)
                .filter(|m| *m != combo(binding))
        };
        if let Some((_, value)) = chosen.iter().find(|(k, _)| k == key) {
            let rebuilt = facts
                .world
                .config_with_resources(&cx.fs, config.session, chosen);
            return moved_in(&rebuilt).map(|m| (value.clone(), m));
        }
        let base: Vec<Config> = facts
            .configs
            .iter()
            .map(|c| facts.world.config_with_resources(&cx.fs, c.session, chosen))
            .collect();
        free_key_candidates().find_map(|value| {
            let mut overrides = chosen.to_vec();
            overrides.push((key.to_owned(), value.clone()));
            let mut moved = None;
            for (c, was) in facts.configs.iter().zip(&base) {
                let rebuilt = facts
                    .world
                    .config_with_resources(&cx.fs, c.session, &overrides);
                if user_bindings(&rebuilt) != user_bindings(was) || !alone(was, &rebuilt) {
                    return None;
                }
                if c.session == config.session {
                    moved = moved_in(&rebuilt);
                }
            }
            moved.map(|m| (value, m))
        })
    };
    let mut how = Freeing::NoResource;
    for binding in pair {
        let Some(key) = key_resource(config, binding, false) else {
            continue;
        };
        how = Freeing::NoFreeKey;
        let Some((value, moved)) = search(binding, &key, chosen) else {
            continue;
        };
        if !chosen.iter().any(|(k, _)| *k == key) {
            chosen.push((key.clone(), value.clone()));
        }
        let edit = FileEdit {
            path: resource_file.clone(),
            edit: Edit::Append {
                line: format!("{key}: {value}\n").into_bytes(),
            },
        };
        return Some(Rekey {
            how: Freeing::Move,
            key,
            value,
            old: String::new(),
            edit,
            from: combo(binding),
            moved,
        });
    }
    for binding in pair {
        let Some(key) = key_resource(config, binding, true) else {
            continue;
        };
        let Some(def) = resolved
            .lookup(key.as_bytes())
            .map(|e| &e.definition)
            .filter(|d| {
                d.name == key.as_bytes()
                    && match resolved.layers.layer_of(&d.path) {
                        Some(layer) => layer == doctor_core::session::settings::Layer::User,
                        None => home.contains(&d.path),
                    }
            })
        else {
            continue;
        };
        // The value as it stands on the line, not continued.
        let Some((source, range)) = cx.fs.read(&def.path).ok().flatten().and_then(|bytes| {
            let source = doctor_core::xres::lex::Source::new(bytes);
            let start = crate::xres::value_start(&source, def.line, &def.name)?;
            let range = start..start + def.value.len();
            (source.bytes.get(range.clone()) == Some(def.value.as_slice()))
                .then_some((source, range))
        }) else {
            continue;
        };
        let Some((value, moved)) = search(binding, &key, chosen) else {
            continue;
        };
        if !chosen.iter().any(|(k, _)| *k == key) {
            chosen.push((key.clone(), value.clone()));
        }
        let edit = crate::xres::splice(&def.path, &source, range, value.as_bytes().to_vec());
        return Some(Rekey {
            how,
            key,
            value,
            old: String::from_utf8_lossy(&def.value).into_owned(),
            edit,
            from: combo(binding),
            moved,
        });
    }
    None
}

pub(super) fn duplicates(cx: &Context, facts: &Facts) -> Vec<Proposal> {
    duplicates_choosing(cx, facts, &mut Vec::new())
}

/// CFG-001's proposals. `chosen` gathers the resources the fixes move
/// shipped bindings with, so that two moves never pick the same key, and
/// both sessions the same one.
fn duplicates_choosing(
    cx: &Context,
    facts: &Facts,
    chosen: &mut Vec<(String, String)>,
) -> Vec<Proposal> {
    let mut proposals = Vec::new();
    for config in &facts.configs {
        proposals.extend(resource_duplicates(cx, facts, config, chosen));
        let wm = Wm::of(config.session);
        let covered = covered(config);
        let none_off = wm == Wm::Sway && super::sway_switches_none_off(&cx.fs);
        for (at, binding) in config.bindings.iter().enumerate() {
            let file = &config.files[binding.file];
            // A sway user binding carrying `--no-warn` is a deliberate
            // override and draws no finding.
            if !is_home(config, file)
                || covered.contains(&binding.file)
                || binding.kind == BindKind::Bindswitch
                || (wm == Wm::I3 && binding.mode != "default")
                || (wm == Wm::Sway && binding.has_flag("--no-warn"))
                || (none_off && super::is_none_key(&binding.key))
            {
                continue;
            }
            let Some(twin_at) = shipped_twin(config, at, wm) else {
                continue;
            };
            let twin = &config.bindings[twin_at];
            let keys = combo(binding);
            let here = format!("{}:{}", binding.origin.path, binding.origin.line);
            let there = format!("{}:{}", twin.origin.path, twin.origin.line);
            let (severity, message) = match wm {
                Wm::I3 => {
                    let first = if twin_at < at { &there } else { &here };
                    (
                        Severity::Error,
                        format!(
                            "{keys} at {here} is bound again by the shipped {there}: i3 reports a configuration error (Duplicate keybinding) and shows its nagbar at every login, and the binding read first ({first}) keeps the key"
                        ),
                    )
                }
                Wm::Sway => (
                    Severity::Warning,
                    format!(
                        "{keys} at {here} overwrites the shipped binding at {there}, and sway shows a swaynag warning about it at every login"
                    ),
                ),
            };
            let finding = Finding::new(DuplicateBinding::ID, severity, message)
                .with_sessions(&[config.session])
                .with_evidence(line_evidence(config, binding.file, binding.line))
                .with_evidence(shipped_line(config, twin.file, twin.line));
            // `--no-warn` only goes where i3 never reads it: i3 would take
            // the flag for the keysym.
            let sway_only_file = match file.folder {
                Some(Folder::UserSession) => true,
                Some(Folder::UserCommon) => !facts.world.is_installed(Session::I3),
                _ => false,
            };
            // A user line that gives the shipped binding again once
            // variables are expanded only doubles it in i3: removing it
            // changes nothing, and the error goes. Only from a file sway
            // does not read.
            let i3_only_file = match file.folder {
                Some(Folder::UserSession) => true,
                Some(Folder::UserCommon) => !facts.world.is_installed(Session::Sway),
                _ => file.kind == Role::Root,
            };
            // A `common-wm` line both installed sessions read goes too when
            // it gives the shipped binding again in each of them: neither
            // window manager binds anything else without it.
            let other = match wm {
                Wm::I3 => Session::Sway,
                Wm::Sway => Session::I3,
            };
            let both_repeat = file.folder == Some(Folder::UserCommon)
                && facts.world.is_installed(other)
                && repeats_there(facts, other, binding);
            let edit = match wm {
                Wm::Sway if sway_only_file => no_warn(config, binding),
                Wm::I3 if i3_only_file && repeats(binding, twin) => {
                    Some(remove_line(config, binding))
                }
                _ if both_repeat && repeats(binding, twin) => Some(remove_line(config, binding)),
                _ => None,
            };
            // Otherwise the shipped binding can move off the key through
            // the resource its key comes from: the user binding keeps the
            // key in both window managers, and neither reports the clash.
            let moved = edit
                .is_none()
                .then(|| remap(cx, facts, config, [binding, twin], chosen, &|_| true))
                .flatten();
            let resource_path =
                doctor_core::session::settings::Layers::for_context(cx, config.session)
                    .user_path("Xresources");
            if let (Some(remap), Some(path)) = (&moved, resource_path) {
                let finding = finding.with_fix(
                    FixClass::Guided,
                    format!(
                        "Move the shipped binding off the key through its resource: add `{}: {}` to ~/.config/regolith3/Xresources, so that the user binding keeps {keys} and the shipped one moves to {} (in every session that reads the resource); put another free key there if you prefer.",
                        remap.key, remap.value, remap.moved
                    ),
                );
                let edit = FileEdit {
                    path,
                    edit: Edit::Append {
                        line: format!("{}: {}\n", remap.key, remap.value).into_bytes(),
                    },
                };
                proposals.push(proposal(finding, Some(vec![edit])));
                continue;
            }
            // Nor does i3 read the user's own sway configuration.
            let i3_reads = !sway_only_file && file.kind != Role::Root;
            let finding = match (&edit, wm) {
                (Some(_), _) if both_repeat => finding.with_fix(
                    FixClass::Guided,
                    "Remove the user binding: once variables are expanded it is the shipped binding again in both i3 and sway, which read this file, so each keeps the same binding, i3 stops reporting the duplicate and sway stops warning.",
                ),
                (Some(_), Wm::I3) => finding.with_fix(
                    FixClass::Guided,
                    "Remove the user binding: once variables are expanded it is the shipped binding again, so i3 keeps the same binding and stops reporting the duplicate.",
                ),
                (Some(_), _) => finding.with_fix(
                    FixClass::Guided,
                    "Add --no-warn to the user binding: it wins under sway anyway, and the flag silences the swaynag warning.",
                ),
                (None, Wm::I3) => finding.with_fix(
                    FixClass::ReportOnly,
                    "In i3 the earlier binding keeps the key: remove the user binding or bind it to another key.",
                ),
                (None, _) if i3_reads => finding.with_fix(
                    FixClass::ReportOnly,
                    "In i3, which reads this file too, the earlier binding keeps the key: remove the user binding or bind it to another key.",
                ),
                (None, _) => finding.with_fix(
                    FixClass::ReportOnly,
                    "Under sway the user binding wins anyway: to end the swaynag warning, remove it, bind it to another key, or add --no-warn to it.",
                ),
            };
            proposals.push(proposal(finding, edit.map(|e| vec![e])));
        }
    }
    proposals
}

/// The resource keys a line reads through variables whose value for the
/// session differs from their default, each once, in the line's order.
/// At each `$` the longest variable name wins, as the window managers
/// replace.
fn changed_resources(config: &Config, file: usize, line: usize) -> Vec<String> {
    let wm = Wm::of(config.session);
    let same = |a: &str, b: &str| match wm {
        Wm::I3 => a.eq_ignore_ascii_case(b),
        Wm::Sway => a == b,
    };
    let text = config.raw(file, line);
    let mut keys = Vec::new();
    for (at, _) in text.match_indices('$') {
        let after = &text[at + 1..];
        let named = config
            .variables
            .iter()
            .filter(|v| after.get(..v.name.len()).is_some_and(|h| same(h, &v.name)))
            .max_by_key(|v| v.name.len());
        let Some(name) = named.map(|v| v.name.as_str()) else {
            continue;
        };
        // The last definition of the name is the one in force.
        let var = config.variables.iter().rev().find(|v| same(&v.name, name));
        let Some((var, resource)) = var.and_then(|v| v.resource.as_ref().map(|r| (v, r))) else {
            continue;
        };
        let changed = var.kind == VarKind::SetFromResource
            && !resource.uses_default
            && var.default.as_deref() != Some(var.value.as_str());
        if changed && !keys.contains(&resource.key) {
            keys.push(resource.key.clone());
        }
    }
    keys
}

/// CFG-001 for two shipped bindings that hit the same key only because of
/// the user's resources: with every resource at its default they do not
/// (the pair is not linked in the model the window manager's own checker
/// sees), and one of the two reads a resource the user changed. i3
/// reports the duplicate and shows its nagbar; sway warns about the
/// overwrite unless the later binding carries `--no-warn`. One finding
/// per later binding. The fix gives the resource the user set a free key
/// ([`rekey`]). When the shared key names no key (`none`, which switches a
/// binding off), i3's duplicate is real and the fix text says how to keep
/// the binding off; sway rejects each line instead of overwriting, so its
/// finding says so and is left to the user.
fn resource_duplicates(
    cx: &Context,
    facts: &Facts,
    config: &Config,
    chosen: &mut Vec<(String, String)>,
) -> Vec<Proposal> {
    let wm = Wm::of(config.session);
    let shipped = |b: &Binding| config.files[b.file].kind == Role::Shipped;
    let place = |o: &doctor_core::wm::Origin| (o.path.clone(), o.line);
    let candidates: Vec<(usize, usize)> = config
        .bindings
        .iter()
        .enumerate()
        .filter(|(_, b)| shipped(b) && b.kind != BindKind::Bindswitch)
        .filter_map(|(at, b)| {
            let earlier = b.same_as.as_ref()?;
            let twin = config.bindings[..at]
                .iter()
                .rposition(|a| a.origin == *earlier)?;
            shipped(&config.bindings[twin]).then_some((at, twin))
        })
        .collect();
    if candidates.is_empty() {
        return Vec::new();
    }
    // sway-regolith binds nothing on the key `none`: no pair to report.
    let none_off = wm == Wm::Sway && super::sway_switches_none_off(&cx.fs);
    let defaults = facts.world.config_at_defaults(&cx.fs, config.session);
    let linked: std::collections::HashSet<_> = defaults
        .bindings
        .iter()
        .filter_map(|b| Some((place(&b.origin), place(b.same_as.as_ref()?))))
        .collect();
    let resolved = resolve(&cx.fs, facts.world.home(), config.session);
    let mut proposals = Vec::new();
    for (at, twin_at) in candidates {
        let binding = &config.bindings[at];
        let twin = &config.bindings[twin_at];
        // sway warns only when the later binding lacks `--no-warn`.
        if linked.contains(&(place(&binding.origin), place(&twin.origin)))
            || (wm == Wm::Sway && binding.has_flag("--no-warn"))
            || (none_off && super::is_none_key(&binding.key))
        {
            continue;
        }
        let mut keys = changed_resources(config, binding.file, binding.line);
        for key in changed_resources(config, twin.file, twin.line) {
            if !keys.contains(&key) {
                keys.push(key);
            }
        }
        if keys.is_empty() {
            continue;
        }
        let combo = combo(binding);
        let here = format!("{}:{}", binding.origin.path, binding.origin.line);
        let there = format!("{}:{}", twin.origin.path, twin.origin.line);
        let named = keys.join(" and ");
        // The resources give both bindings a key that names no key, such as
        // `none`, which switches a binding off in i3. sway rejects each line
        // and overwrites nothing, so no key the fix gives one resource ends
        // its swaynag: the finding says so and is left to the user.
        let off = names_no_key(binding, wm);
        let (severity, message) = match wm {
            Wm::Sway if off => (
                Severity::Error,
                format!(
                    "{combo} at the shipped {here} and the shipped {there} get the key {} from the user's resources ({named}), a key sway does not know: sway rejects both lines (Unknown key or button) and shows its swaynag at every login",
                    binding.key
                ),
            ),
            Wm::I3 => (
                Severity::Error,
                format!(
                    "{combo} at the shipped {here} is bound again by the shipped {there} because the user's resources ({named}) put both bindings on the same key: i3 reports a configuration error (Duplicate keybinding) and shows its nagbar at every login, and the binding read first ({there}) keeps the key"
                ),
            ),
            Wm::Sway => (
                Severity::Warning,
                format!(
                    "{combo} at the shipped {here} overwrites the shipped binding at {there} because the user's resources ({named}) put both bindings on the same key, and sway shows a swaynag warning about it at every login"
                ),
            ),
        };
        let mut finding = Finding::new(DuplicateBinding::ID, severity, message)
            .with_sessions(&[config.session])
            .with_evidence(shipped_line(config, binding.file, binding.line))
            .with_evidence(shipped_line(config, twin.file, twin.line));
        for key in &keys {
            if let Some(entry) = resolved.lookup(key.as_bytes()) {
                finding = finding.with_evidence(
                    Evidence::file(entry.definition.path.clone())
                        .at_line(entry.definition.line)
                        .with_note(format!(
                            "{key}: {}",
                            String::from_utf8_lossy(&entry.definition.value)
                        )),
                );
            }
        }
        if wm == Wm::Sway && off {
            let finding = finding.with_fix(
                FixClass::ReportOnly,
                format!(
                    "`{}` names no key, which switches a binding off in i3 while no other binding has it, but sway rejects the line: to switch these bindings off in both sessions, give each of these resources a key name that no key of your keyboard types and no other binding uses, a different one for each, such as F35 and F34 (i3 and sway accept such a name, and no key press runs it); or remove a resource's line to bring its binding back.",
                    binding.key
                ),
            );
            proposals.push(proposal(finding, None));
            continue;
        }
        let fix = rekey(cx, facts, config, &resolved, [binding, twin], chosen);
        if let (Some(rekey), Some(home)) = (fix, facts.world.home()) {
            let Rekey {
                how,
                key,
                value,
                old,
                edit,
                from,
                moved,
            } = rekey;
            // A resource the user left empty, which unbinds nothing.
            let empty = resolved.lookup(key.as_bytes()).is_some_and(|e| {
                let def = &e.definition;
                def.name == key.as_bytes()
                    && home.contains(&def.path)
                    && def.value.trim_ascii().is_empty()
            });
            const UNBINDS_NOTHING: &str = "an empty value unbinds nothing (i3 takes the next word of each line that reads it for the key, sway uses the default key)";
            let summary = match how {
                Freeing::Move => {
                    // The user's resource that stays.
                    let yours = keys
                        .iter()
                        .filter(|k| **k != key)
                        .find_map(|k| {
                            let def = &resolved.lookup(k.as_bytes())?.definition;
                            Some(format!("{k}: {}", String::from_utf8_lossy(&def.value)))
                        })
                        .unwrap_or_else(|| named.clone());
                    let left = if empty {
                        format!("you left {key} empty, but {UNBINDS_NOTHING}, so ")
                    } else {
                        String::new()
                    };
                    format!(
                        "Move the shipped {from} to {moved} through its resource: {left}add `{key}: {value}` to ~/.config/regolith3/Xresources, so that your {yours} keeps its key; put another free key there if you prefer."
                    )
                }
                _ => {
                    let other = if how == Freeing::NoResource {
                        "the other binding's key is not a resource left at its default"
                    } else {
                        "no free key works for the other binding"
                    };
                    // A value that names no key switches the binding off;
                    // i3 still counts both bindings on it as one key.
                    let (why, was, keep_off) = if empty {
                        (
                            format!("You left {key} empty, but {UNBINDS_NOTHING}, and {other}"),
                            format!("{key}:"),
                            "",
                        )
                    } else if off {
                        (
                            format!(
                                "`{key}: {old}` names no key, which switches the binding off, but i3 counts the two bindings on `{old}` as one key, and {other}"
                            ),
                            format!("{key}: {old}"),
                            ", or, to keep the binding off, a key name that no key of your keyboard types and no other binding uses, such as F35 (i3 and sway accept such a name, and no key press runs it)",
                        )
                    } else {
                        let mut why = other.to_owned();
                        why[..1].make_ascii_uppercase();
                        (why, format!("{key}: {old}"), "")
                    };
                    format!(
                        "{why}, so give your {key} the key {value}: change `{was}` to `{key}: {value}` in {}, so that the shipped {from} moves to {moved}; put another free key there if you prefer{keep_off}.",
                        home.tilde(&edit.path)
                    )
                }
            };
            let finding = finding.with_fix(FixClass::Guided, summary);
            proposals.push(proposal(finding, Some(vec![edit])));
            continue;
        }
        let finding = finding.with_fix(
            FixClass::ReportOnly,
            "Give each of these resources a key of its own in the resource file, or remove its line so that the shipped default applies.",
        );
        proposals.push(proposal(finding, None));
    }
    proposals
}

/// CFG-019: two of the user's own bindings that the session's resources
/// put on one key. The later binding is linked to the earlier one in the
/// session's model (`same_as`), both come from the user's files, and with
/// every resource at its default (the configuration the window manager's
/// own checker sees) they are different keys. A pair with a shipped
/// binding is CFG-001's, a pair that is one key at the defaults too is
/// CFG-011's (`i3 -C` and `sway -C` report it), and sway does not warn
/// about a later binding carrying `--no-warn`. One finding per pair and
/// session: an error for i3, which reports the duplicate, a warning for
/// sway, which replaces the earlier binding and warns.
pub(super) fn user_pairs(cx: &Context, facts: &Facts) -> Vec<Proposal> {
    let mut findings = Vec::new();
    for config in &facts.configs {
        let wm = Wm::of(config.session);
        let user = |b: &Binding| is_home(config, &config.files[b.file]);
        let pairs: Vec<(usize, usize)> = config
            .bindings
            .iter()
            .enumerate()
            .filter(|(_, b)| user(b) && b.kind != BindKind::Bindswitch)
            .filter_map(|(at, b)| {
                let earlier = b.same_as.as_ref()?;
                let twin = config.bindings[..at]
                    .iter()
                    .rposition(|a| a.origin == *earlier)?;
                user(&config.bindings[twin]).then_some((at, twin))
            })
            .collect();
        if pairs.is_empty() {
            continue;
        }
        // sway-regolith binds nothing on the key `none`.
        let none_off = wm == Wm::Sway && super::sway_switches_none_off(&cx.fs);
        let defaults = facts.world.config_at_defaults(&cx.fs, config.session);
        let at_defaults = |origin: &Origin| defaults.bindings.iter().find(|d| d.origin == *origin);
        let resolved = resolve(&cx.fs, facts.world.home(), config.session);
        for (at, twin_at) in pairs {
            let binding = &config.bindings[at];
            let twin = &config.bindings[twin_at];
            if (wm == Wm::Sway && binding.has_flag("--no-warn"))
                || (none_off && super::is_none_key(&binding.key))
            {
                continue;
            }
            let apart = match (at_defaults(&binding.origin), at_defaults(&twin.origin)) {
                (Some(a), Some(b)) => !a.same_key(b, wm),
                _ => true,
            };
            if !apart {
                continue;
            }
            let mut keys = changed_resources(config, binding.file, binding.line);
            for key in changed_resources(config, twin.file, twin.line) {
                if !keys.contains(&key) {
                    keys.push(key);
                }
            }
            let combo = combo(binding);
            let here = format!("{}:{}", binding.origin.path, binding.origin.line);
            let there = format!("{}:{}", twin.origin.path, twin.origin.line);
            let named = if keys.is_empty() {
                "the session's resource values".to_owned()
            } else {
                keys.join(" and ")
            };
            let (severity, effect) = match wm {
                Wm::I3 => (
                    Severity::Error,
                    format!(
                        "i3 reports a configuration error (Duplicate keybinding) and shows its nagbar at every login, and the binding read first ({there}) keeps the key"
                    ),
                ),
                _ => (
                    Severity::Warning,
                    "sway replaces the earlier binding with the later one and shows a swaynag warning about it at every login".to_owned(),
                ),
            };
            let mut finding = Finding::new(
                UserPairs::ID,
                severity,
                format!(
                    "{combo} at {here} and your binding at {there} are one key only because of {named}: with every resource at its default they are different keys, so the window manager's own check sees nothing, yet {effect}"
                ),
            )
            .with_sessions(&[config.session])
            .with_evidence(line_evidence(config, binding.file, binding.line))
            .with_evidence(line_evidence(config, twin.file, twin.line));
            for key in &keys {
                if let Some(entry) = resolved.lookup(key.as_bytes()) {
                    finding = finding.with_evidence(
                        Evidence::file(entry.definition.path.clone())
                            .at_line(entry.definition.line)
                            .with_note(format!(
                                "{key}: {}",
                                String::from_utf8_lossy(&entry.definition.value)
                            )),
                    );
                }
            }
            findings.push(finding.with_fix(
                FixClass::ReportOnly,
                "Give the two bindings different keys: change one of the resource values, or bind one of them to another key.",
            ));
        }
    }
    findings.into_iter().map(Proposal::manual).collect()
}

/// Whether two bindings of different window managers bind the same key:
/// same mode and type, the same canonical modifiers, keys equal ignoring
/// case.
fn binds_same(a: &Binding, b: &Binding) -> bool {
    a.mode == b.mode
        && a.kind == b.kind
        && a.modifiers == b.modifiers
        && a.key.eq_ignore_ascii_case(&b.key)
}

/// The end of CFG-012's message for a user default that differs from the
/// shipped one, and the advice. The Xresources line is proposed only for a
/// value that is not a program, or whose program resolves: for a
/// `wm.program.*` default naming a program the system lacks (typically a
/// Debian-only default copied from another system), the advice is to drop
/// the line so the shipped default applies.
fn parity_advice(cx: &Context, key: &str, default: &str, theirs: &str) -> (String, String) {
    let serve = (
        format!("whereas the Xresources line `{key}: {default}` would serve both sessions"),
        format!("Put `{key}: {default}` into ~/.config/regolith3/Xresources instead."),
    );
    if !key.starts_with("wm.program.") {
        return serve;
    }
    let home = cx.home.as_deref().and_then(std::path::Path::to_str);
    let Ok(Program::Missing(program)) = program::resolve(&cx.fs, default, home) else {
        return serve;
    };
    let debian = debian::classify(&program, true).is_some();
    let ours = if debian {
        format!("and {program} is Debian-only and does not exist on this system")
    } else {
        format!("and {program} is not installed")
    };
    let fix = if debian::resolves(&cx.fs, home, theirs) {
        let keep = if debian {
            String::new()
        } else {
            format!("; to keep {program}, install it first")
        };
        format!(
            "Remove the line, so that the shipped default `{theirs}` applies in both sessions{keep}."
        )
    } else if debian {
        format!(
            "Remove the line, and install a program for `{key}`: neither {program} nor the shipped default `{theirs}` is installed."
        )
    } else {
        format!(
            "Install {program}, or remove the line; the shipped default `{theirs}` is not installed either."
        )
    };
    (ours, fix)
}

/// Whether the home configures the session on its own: a file of the
/// session's user folder (`~/.config/regolith3/<wm>/config.d`) or a user
/// root configuration that the session loads. `common-wm` says nothing
/// about which sessions the user runs.
pub(crate) fn configures(config: &Config) -> bool {
    config.files.iter().any(|f| {
        is_home(config, f) && (f.folder == Some(Folder::UserSession) || f.kind == Role::Root)
    })
}

pub(super) fn one_session(cx: &Context, facts: &Facts) -> Vec<Proposal> {
    let mut findings = Vec::new();
    let pair = (facts.config(Session::I3), facts.config(Session::Sway));
    if let (Some(i3), Some(sway)) = pair {
        // A home that configures only i3 (or only sway) runs that session:
        // its session folder's changes are not "for one session only".
        // A `common-wm` line reaches both sessions and is judged anyway.
        let both = configures(i3) && configures(sway);
        // A user default the session's resources override anyway is
        // CFG-017's: that default never applies in either session.
        let overridden = super::defaults::overridden_lines(cx, facts);
        // A user default that disagrees with the shipped one, once per line
        // and session.
        for (config, other) in [(i3, sway), (sway, i3)] {
            for var in &config.variables {
                let (Some(resource), Some(default)) = (&var.resource, &var.default) else {
                    continue;
                };
                let file = &config.files[var.file];
                if var.kind != VarKind::SetFromResource
                    || !is_home(config, file)
                    || (!both && file.folder != Some(Folder::UserCommon))
                    || overridden.contains(&(
                        config.session,
                        var.origin.path.clone(),
                        var.origin.line,
                    ))
                {
                    continue;
                }
                // The shipped declaration of the key: the session's own,
                // else the other session's.
                let shipped = [config, other].into_iter().find_map(|c| {
                    c.variables.iter().find(|v| {
                        c.files[v.file].kind == Role::Shipped
                            && v.resource.as_ref().is_some_and(|r| r.key == resource.key)
                    })
                });
                let Some(twin) = shipped.filter(|t| t.default.as_ref() != Some(default)) else {
                    continue;
                };
                let key = &resource.key;
                let theirs = twin.default.as_deref().unwrap_or_default();
                let (tail, fix) = parity_advice(cx, key, default, theirs);
                findings.push(
                    Finding::new(
                        OneSession::ID,
                        Severity::Warning,
                        format!(
                            "{}:{} gives {key} the default `{default}` while the shipped {}:{} declares `{theirs}`; a set_from_resource default reaches only the configuration holding the line, {tail}",
                            var.origin.path, var.origin.line, twin.origin.path, twin.origin.line
                        ),
                    )
                    .with_sessions(&[config.session])
                    .with_evidence(Evidence::file(var.origin.path.clone()).at_line(var.origin.line))
                    .with_evidence(Evidence::file(twin.origin.path.clone()).at_line(twin.origin.line))
                    .with_fix(FixClass::ReportOnly, fix),
                );
            }
        }
        // A key bound in one session's folder only.
        for (config, other) in [(i3, sway), (sway, i3)] {
            for binding in &config.bindings {
                let file = &config.files[binding.file];
                if !both
                    || file.folder != Some(Folder::UserSession)
                    || !is_home(config, file)
                    || binding.kind == BindKind::Bindswitch
                {
                    continue;
                }
                // An i3 line with words only sway understands has its own
                // finding below: its key is not what sway would bind.
                if config.session == Session::I3
                    && !sway_only(config.raw(binding.file, binding.line)).is_empty()
                {
                    continue;
                }
                if other.bindings.iter().any(|b| binds_same(b, binding)) {
                    continue;
                }
                findings.push(
                    Finding::new(
                        OneSession::ID,
                        Severity::Warning,
                        format!(
                            "{} at {}:{} sits in the {} folder, and nothing binds that key in the {} session",
                            combo(binding),
                            binding.origin.path,
                            binding.origin.line,
                            session_name(config.session),
                            session_name(other.session)
                        ),
                    )
                    .with_sessions(&[config.session])
                    .with_evidence(line_evidence(config, binding.file, binding.line))
                    .with_fix(
                        FixClass::ReportOnly,
                        "Move the binding to ~/.config/regolith3/common-wm/config.d if it is meant for both sessions.",
                    ),
                );
            }
        }
    }
    // `common-wm` lines that i3 misreads.
    if let Some(i3) = facts.config(Session::I3) {
        findings.extend(sway_words_for_i3(i3));
        for statement in &i3.statements {
            let file = &i3.files[statement.file];
            if file.folder != Some(Folder::UserCommon) || !is_home(i3, file) {
                continue;
            }
            let why = match statement.keyword.as_str() {
                "input" | "output" if !statement.in_block => Some(format!(
                    "`{}` is a sway directive, and i3 reports a configuration error for it",
                    statement.keyword
                )),
                "bindswitch" => Some(
                    "i3 reads `bindswitch` as a `bind` line whose key it cannot parse, so the binding never takes effect"
                        .to_owned(),
                ),
                "bindsym" | "bindcode" => {
                    let only = sway_only(&statement.text);
                    (!only.is_empty()).then(|| {
                        format!(
                            "{} only sway understands; i3 merges unknown words into the keysym, so the binding never fires there",
                            only.join(", ")
                        )
                    })
                }
                _ => None,
            };
            let Some(why) = why else {
                continue;
            };
            let origin = i3.origin(statement.file, statement.line);
            // One finding per session that reads the file: i3, and sway
            // when it is judged and loads the same file.
            let mut sessions = vec![Session::I3];
            if facts
                .config(Session::Sway)
                .is_some_and(|sway| sway.files.iter().any(|f| f.path == file.path))
            {
                sessions.push(Session::Sway);
            }
            for session in sessions {
                findings.push(
                    Finding::new(
                        OneSession::ID,
                        Severity::Warning,
                        format!(
                            "{}:{} is read by both sessions, but {why}",
                            origin.path, origin.line
                        ),
                    )
                    .with_sessions(&[session])
                    .with_evidence(line_evidence(i3, statement.file, statement.line))
                    .with_fix(
                        FixClass::ReportOnly,
                        "Move the line to ~/.config/regolith3/sway/config.d.",
                    ),
                );
            }
        }
    }
    findings.into_iter().map(Proposal::manual).collect()
}

/// CFG-012 for binding lines of the user's i3 folder or own i3 root
/// configuration that hold flags or modifier names only sway understands
/// (`bindsym --no-warn ...`, copied from a sway configuration): i3 takes
/// the unknown word for part of the key, reports that it cannot translate
/// it, and the binding never fires.
fn sway_words_for_i3(i3: &Config) -> Vec<Finding> {
    let mut findings = Vec::new();
    for statement in &i3.statements {
        let file = &i3.files[statement.file];
        let mine = file.folder == Some(Folder::UserSession) || file.kind == Role::Root;
        let binds = matches!(statement.keyword.as_str(), "bindsym" | "bindcode");
        if !mine || !binds || !is_home(i3, file) {
            continue;
        }
        let only = sway_only(i3.raw(statement.file, statement.line));
        if only.is_empty() {
            continue;
        }
        let words = only.join(", ");
        let (flags, modifiers): (Vec<&String>, Vec<&String>) =
            only.iter().partition(|w| w.starts_with("--"));
        let join = |list: &[&String]| {
            list.iter()
                .map(|w| w.as_str())
                .collect::<Vec<_>>()
                .join(", ")
        };
        let mut steps = Vec::new();
        if !flags.is_empty() {
            steps.push(format!(
                "take {} out of the line (i3 has no such flag)",
                join(&flags)
            ));
        }
        if !modifiers.is_empty() {
            steps.push(format!(
                "write {} as i3 names the modifiers (Mod4 for Super, Mod1 for Alt)",
                join(&modifiers)
            ));
        }
        let steps = steps.join(" and ");
        let fix = format!(
            "{}{}; if the binding is meant for sway, move it to ~/.config/regolith3/sway/config.d.",
            steps[..1].to_uppercase(),
            &steps[1..]
        );
        let it = if only.len() == 1 { "it" } else { "them" };
        let origin = i3.origin(statement.file, statement.line);
        findings.push(
            Finding::new(
                OneSession::ID,
                Severity::Warning,
                format!(
                    "{}:{} is an i3 binding with {words}, which only sway understands: i3 takes {it} for part of the key, reports that it cannot translate the key, and the binding never fires",
                    origin.path, origin.line
                ),
            )
            .with_sessions(&[Session::I3])
            .with_evidence(line_evidence(i3, statement.file, statement.line))
            .with_fix(FixClass::ReportOnly, fix),
        );
    }
    findings
}

/// The modifiers a binding line spells out, before variables are
/// replaced, among `Mod1` and `Mod4`.
fn spelled_modifiers(raw: &str) -> Vec<String> {
    let args = split_args(raw);
    let combo = args
        .iter()
        .skip(1)
        .find(|a| !a.starts_with("--"))
        .map(String::as_str)
        .unwrap_or_default();
    let mut found: Vec<String> = Vec::new();
    for part in combo.split('+') {
        for name in ["Mod1", "Mod4"] {
            if part.eq_ignore_ascii_case(name) && !found.iter().any(|f| f == name) {
                found.push(name.to_owned());
            }
        }
    }
    found
}

pub(super) fn literal_modifiers(cx: &Context, facts: &Facts) -> Vec<Proposal> {
    let mut findings = Vec::new();
    for config in &facts.configs {
        let resolved = resolve(&cx.fs, facts.world.home(), config.session);
        // The resources that hold another value than the default layout's,
        // and the modifiers $mod and $alt stand for.
        let mut swapped = Vec::new();
        let mut taken: Vec<String> = Vec::new();
        for (key, expected) in [("wm.mod", "Mod4"), ("wm.alt", "Mod1")] {
            let Some(var) = config
                .variables
                .iter()
                .rev()
                .find(|v| v.resource.as_ref().is_some_and(|r| r.key == key))
            else {
                continue;
            };
            let value = var.value.trim();
            taken.push(value.to_owned());
            if value.eq_ignore_ascii_case(expected) {
                continue;
            }
            let uses_default = var.resource.as_ref().is_none_or(|r| r.uses_default);
            let evidence = match resolved.lookup(key.as_bytes()) {
                Some(entry) if !uses_default => Evidence::file(entry.definition.path.clone())
                    .at_line(entry.definition.line)
                    .with_note(format!("{key}: {value}")),
                _ => Evidence {
                    note: Some(format!(
                        "{key} is {value}, the default of {}:{}",
                        var.origin.path, var.origin.line
                    )),
                    ..Evidence::default()
                },
            };
            swapped.push((key, value.to_owned(), evidence));
        }
        if swapped.is_empty() {
            continue;
        }
        let values: Vec<String> = swapped
            .iter()
            .map(|(key, value, _)| format!("{key} is {value}"))
            .collect();
        for binding in &config.bindings {
            let file = &config.files[binding.file];
            if !is_home(config, file) || binding.kind == BindKind::Bindswitch {
                continue;
            }
            // A modifier $mod or $alt stands for lands on their key: Super+L
            // written out under `wm.alt: Mod4` is $alt+L, a choice.
            let mut spelled = spelled_modifiers(config.raw(binding.file, binding.line));
            spelled.retain(|m| !taken.iter().any(|t| t.eq_ignore_ascii_case(m)));
            if spelled.is_empty() {
                continue;
            }
            let mut finding = Finding::new(
                LiteralModifiers::ID,
                Severity::Warning,
                format!(
                    "{} at {}:{} spells out {} while {}, so it lands on another key than the bindings written with $mod and $alt",
                    combo(binding),
                    binding.origin.path,
                    binding.origin.line,
                    spelled.join(" and "),
                    values.join(" and ")
                ),
            )
            .with_sessions(&[config.session])
            .with_evidence(line_evidence(config, binding.file, binding.line));
            for (_, _, evidence) in &swapped {
                finding = finding.with_evidence(evidence.clone());
            }
            findings.push(finding.with_fix(
                FixClass::ReportOnly,
                "Write $mod or $alt instead of the literal modifier.",
            ));
        }
    }
    findings.into_iter().map(Proposal::manual).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    mod user_pairs {
        use doctor_core::testutil::TempTree;
        use doctor_core::{Check, RootFs};

        use super::super::super::{DuplicateBinding, UserPairs};
        use super::*;

        const HOME: &str = "/home/user";
        const UC: &str = "/home/user/.config/regolith3/common-wm/config.d";
        const XR: &str = "/home/user/.config/regolith3/Xresources";

        fn tree(sessions: &[&str]) -> TempTree {
            let t = TempTree::new();
            let status: String = sessions
                .iter()
                .map(|p| format!("Package: {p}\nStatus: install ok installed\nArchitecture: all\nVersion: 1\n\n"))
                .collect();
            t.file("/var/lib/dpkg/status", status);
            for wm in ["i3", "sway"] {
                t.file(
                    &format!("/etc/regolith/{wm}/config"),
                    format!(
                        "set_from_resource $mod wm.mod Mod4\nset_from_resource $alt wm.alt Mod1\ninclude ~/.config/regolith3/common-wm/config.d/*\ninclude ~/.config/regolith3/{wm}/config.d/*\n"
                    ),
                );
            }
            t.dir(HOME);
            t
        }

        const BOTH: &[&str] = &["regolith-session-flashback", "regolith-session-sway"];

        const PAIR: &str = "set_from_resource $foo wm.binding.foo F9\nset_from_resource $bar wm.binding.bar F10\nbindsym $mod+$foo exec a\nbindsym $mod+$bar exec b\n";

        fn found(check: &dyn Check, t: &TempTree) -> Vec<Finding> {
            let mut cx = Context::new(RootFs::new(t.root()).unwrap());
            cx.home = Some(HOME.into());
            check.run(&cx).unwrap()
        }

        fn evidence(f: &Finding) -> Vec<(String, Option<u32>)> {
            f.evidence
                .iter()
                .map(|e| (e.path.clone().unwrap_or_default(), e.line))
                .collect()
        }

        #[test]
        fn a_user_pair_the_resources_join_is_reported_per_session() {
            let t = tree(BOTH);
            t.file(&format!("{UC}/60_mine"), PAIR)
                .file(XR, "wm.binding.foo: F11\nwm.binding.bar: F11\n");
            let pairs = found(&UserPairs, &t);
            let want = vec![
                (format!("{UC}/60_mine"), Some(4)),
                (format!("{UC}/60_mine"), Some(3)),
                (XR.to_owned(), Some(2)),
                (XR.to_owned(), Some(1)),
            ];
            assert_eq!(pairs.len(), 2);
            assert_eq!(
                (pairs[0].severity, pairs[0].sessions.as_slice()),
                (Severity::Error, &[Session::I3][..])
            );
            assert_eq!(
                (pairs[1].severity, pairs[1].sessions.as_slice()),
                (Severity::Warning, &[Session::Sway][..])
            );
            assert_eq!(evidence(&pairs[0]), want);
            assert_eq!(evidence(&pairs[1]), want);
            assert!(pairs[0].message.contains("Mod4+F11"));
            assert!(
                pairs[0]
                    .message
                    .contains("wm.binding.bar and wm.binding.foo")
            );
            // Not CFG-001's: no shipped binding is involved.
            assert!(found(&DuplicateBinding, &t).is_empty());
        }

        #[test]
        fn modifiers_set_to_one_value_join_a_user_pair() {
            let t = tree(BOTH);
            t.file(
                &format!("{UC}/60_mine"),
                "bindsym $mod+F9 exec a\nbindsym $alt+F9 exec b\n",
            )
            .file(XR, "wm.mod: Mod4\nwm.alt: Mod4\n");
            let pairs = found(&UserPairs, &t);
            assert_eq!(pairs.len(), 2);
            assert_eq!(
                evidence(&pairs[0]),
                [
                    (format!("{UC}/60_mine"), Some(2)),
                    (format!("{UC}/60_mine"), Some(1)),
                    (XR.to_owned(), Some(2)),
                ]
            );
        }

        #[test]
        fn a_sway_binding_rekeyed_through_an_alias_still_reports_the_pair() {
            let t = tree(BOTH);
            let partial = format!("{UC}/60_mine");
            t.file(
                &partial,
                concat!(
                    "set_from_resource $foo wm.binding.foo F9\n",
                    "set $alias $foo\n",
                    "bindsym Mod4+F11 exec a\n",
                    "bindsym Mod4+$alias exec b\n",
                ),
            )
            .file(XR, "wm.binding.foo: F11\n");
            let pairs = found(&UserPairs, &t);
            assert_eq!(pairs.len(), 1);
            let pair = &pairs[0];
            assert_eq!(pair.sessions, [Session::Sway]);
            assert_eq!(
                evidence(pair),
                [(partial.clone(), Some(4)), (partial, Some(3))]
            );
            assert!(pair.message.contains("Mod4+F11"));
            assert!(
                pair.message
                    .contains("only because of the session's resource values")
            );
        }

        #[test]
        fn pairs_one_key_at_the_defaults_and_sway_no_warn_are_left_out() {
            // One key with every resource at its default: CFG-011's.
            let t = tree(BOTH);
            t.file(
                &format!("{UC}/60_mine"),
                "bindsym $mod+F9 exec a\nbindsym $mod+F9 exec b\n",
            );
            assert!(found(&UserPairs, &t).is_empty());
            // A later sway binding with --no-warn replaces without a warning.
            let t = tree(BOTH);
            t.file(
                "/home/user/.config/regolith3/sway/config.d/60_mine",
                PAIR.replace("bindsym $mod+$bar", "bindsym --no-warn $mod+$bar"),
            )
            .file(XR, "wm.binding.foo: F11\nwm.binding.bar: F11\n");
            assert!(found(&UserPairs, &t).is_empty());
            // Different values: no pair.
            let t = tree(&["regolith-session-flashback"]);
            t.file(&format!("{UC}/60_mine"), PAIR)
                .file(XR, "wm.binding.foo: F11\nwm.binding.bar: F12\n");
            assert!(found(&UserPairs, &t).is_empty());
        }
    }

    #[test]
    fn literal_modifiers_come_from_the_key_combination() {
        assert_eq!(
            spelled_modifiers("bindsym --release mod4+Shift+x exec Mod1"),
            ["Mod4"]
        );
        assert_eq!(spelled_modifiers("bindsym $mod+Mod1+x nop"), ["Mod1"]);
        assert!(spelled_modifiers("bindsym $mod+x exec Mod4").is_empty());
    }
}
