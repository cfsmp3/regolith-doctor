//! CFG-002, CFG-004 and CFG-014: which files load, and which do not.
//!
//! - CFG-002: a user partial bearing a shipped partial's name. Under the
//!   additive model of Regolith 3.5 both load; under the replacement model
//!   the user file takes the shipped one's place, or switches it off.
//! - CFG-004: configuration in places nothing reads: the classic window
//!   manager files and their `config.d` folders, a user root configuration
//!   that leaves shipped partials out, partials of a session that is not
//!   installed, and directories in a `config.d` folder.
//! - CFG-014: leftovers of editors and package managers that the 3.5 glob
//!   loads like any partial.

use doctor_core::fix::Proposal;
use doctor_core::wm::lines::{first_word, logical};
use doctor_core::wm::partials::leftover_name;
use doctor_core::wm::{Config, File, Model, Role, SHIPPED_ROOT, SkipReason, Wm, World};
use doctor_core::{Context, Evidence, Finding, FixClass, Session, Severity};

use super::names::{NEW_PREFIX, OLD_PREFIX};
use super::{
    BOTH, Facts, Leftovers, NeverRead, SameName, file_evidence, is_home, is_user_partial, proposal,
    session_name,
};

/// The shipped partials omitted by the configuration in force.
pub(crate) fn dropped_partials(cx: &Context, world: &World, config: &Config) -> Vec<File> {
    let wm = Wm::of(config.session);
    world
        .config_from(&cx.fs, config.session, &packaged_root(wm))
        .files
        .into_iter()
        .filter(|file| {
            file.kind == Role::Shipped && !config.files.iter().any(|read| read.path == file.path)
        })
        .collect()
}

/// The names of the variables a file defines through `set` or
/// `set_from_resource`, in reading order, each once (case ignored for
/// i3, which ignores it).
pub(super) fn defined_names(bytes: &[u8], wm: Wm) -> Vec<String> {
    let mut names: Vec<String> = Vec::new();
    for line in logical(bytes, wm) {
        if line.comment {
            continue;
        }
        let (keyword, rest) = first_word(&line.text);
        if !keyword.eq_ignore_ascii_case("set")
            && !keyword.eq_ignore_ascii_case("set_from_resource")
        {
            continue;
        }
        let (name, _) = first_word(rest);
        let Some(name) = name.strip_prefix('$') else {
            continue;
        };
        let known = names.iter().any(|n| match wm {
            Wm::I3 => n.eq_ignore_ascii_case(name),
            Wm::Sway => n == name,
        });
        if !name.is_empty() && !known {
            names.push(name.to_owned());
        }
    }
    names
}

/// The variables the shipped files define that the user's bytes do not.
fn missing_variables(user: &[u8], shipped: &[Vec<u8>], wm: Wm) -> Vec<String> {
    let mine = defined_names(user, wm);
    let mut missing: Vec<String> = Vec::new();
    for bytes in shipped {
        for name in defined_names(bytes, wm) {
            let defined = |n: &String| match wm {
                Wm::I3 => n.eq_ignore_ascii_case(&name),
                Wm::Sway => *n == name,
            };
            if !mine.iter().any(defined) && !missing.iter().any(defined) {
                missing.push(name);
            }
        }
    }
    missing
}

/// The message's account of the shipped variables a user file leaves out.
fn variables_note(missing: &[String]) -> String {
    if missing.is_empty() {
        return String::new();
    }
    let names: Vec<String> = missing.iter().map(|n| format!("${n}")).collect();
    format!(
        "; the shipped partial defines {}, which the user file does not",
        names.join(", ")
    )
}

/// The loaded shipped files of `config` bearing `name`.
fn shipped_named<'a>(config: &'a Config, name: &str) -> Vec<&'a File> {
    config
        .files
        .iter()
        .filter(|f| f.kind == Role::Shipped && f.name() == name)
        .collect()
}

/// The lines a file gives its window manager, for comparing copies: no
/// comments or blank lines, blanks collapsed, and the Regolith 2 resource
/// names under their current ones.
fn read_lines(bytes: &[u8], wm: Wm) -> Vec<String> {
    logical(bytes, wm)
        .into_iter()
        .filter(|line| !line.comment && !line.is_blank())
        .map(|line| {
            line.text
                .split_ascii_whitespace()
                .collect::<Vec<_>>()
                .join(" ")
                .replace(OLD_PREFIX, NEW_PREFIX)
        })
        .collect()
}

/// Whether a user partial is a copy of the shipped partials of its name:
/// at least a quarter of the lines it gives the window manager are theirs
/// (blanks aside, Regolith 2 resource names read as the current ones),
/// which covers a copy taken from an older release, where the shipped
/// partial has changed many lines since. A file of comments only gives
/// nothing, so moving it loses nothing. Any other file holds the user's
/// own lines, which a move would stop loading.
pub(super) fn is_copy(config: &Config, file: &File) -> bool {
    let wm = Wm::of(config.session);
    let mine = read_lines(&file.bytes, wm);
    let shipped: Vec<String> = shipped_named(config, file.name())
        .iter()
        .flat_map(|f| read_lines(&f.bytes, wm))
        .collect();
    let theirs = mine.iter().filter(|line| shipped.contains(line)).count();
    4 * theirs >= mine.len()
}

/// The user partials of `config` that CFG-002 reports, as indices into its
/// files.
pub(crate) fn same_name_files(config: &Config) -> Vec<usize> {
    config
        .files
        .iter()
        .enumerate()
        .filter(|(_, f)| is_user_partial(f) && is_home(config, f))
        .filter(|(_, f)| match config.model {
            Some(Model::Replacement) => !f.replaces.is_empty(),
            _ => !shipped_named(config, f.name()).is_empty(),
        })
        .map(|(index, _)| index)
        .collect()
}

pub(super) fn same_name(cx: &Context, facts: &Facts) -> Vec<Proposal> {
    let mut proposals = Vec::new();
    for config in &facts.configs {
        let wm = Wm::of(config.session);
        let session = config.session;
        let replacement = config.model == Some(Model::Replacement);
        for index in same_name_files(config) {
            let file = &config.files[index];
            if replacement {
                let shipped: Vec<Vec<u8>> = file
                    .replaces
                    .iter()
                    .map(|p| cx.fs.read(p).ok().flatten().unwrap_or_default())
                    .collect();
                let missing = missing_variables(&file.bytes, &shipped, wm);
                let mut finding = Finding::new(
                    SameName::ID,
                    Severity::Info,
                    format!(
                        "{} takes the place of the shipped partial {} in the {} session{}",
                        file.path,
                        file.replaces.join(" and "),
                        session_name(session),
                        variables_note(&missing)
                    ),
                )
                .with_sessions(&[session])
                .with_evidence(Evidence::file(file.path.clone()));
                for path in &file.replaces {
                    finding = finding.with_evidence(owned_file(facts, path));
                }
                let finding = finding.with_fix(
                    FixClass::ReportOnly,
                    "Nothing to do: with the partial helper a user partial replaces the shipped one of its name.",
                );
                proposals.push(proposal(finding, None));
                continue;
            }
            let shipped = shipped_named(config, file.name());
            let bytes: Vec<Vec<u8>> = shipped.iter().map(|f| f.bytes.clone()).collect();
            let missing = missing_variables(&file.bytes, &bytes, wm);
            let paths: Vec<&str> = shipped.iter().map(|f| f.path.as_str()).collect();
            let mut finding = Finding::new(
                SameName::ID,
                Severity::Warning,
                format!(
                    "{} bears the name of the shipped partial {}, but without the partial helper both are read: the user file is loaded on top of the shipped one instead of replacing it{}",
                    file.path,
                    paths.join(" and "),
                    variables_note(&missing)
                ),
            )
            .with_sessions(&[session])
            .with_evidence(Evidence::file(file.path.clone()));
            for shipped in &shipped {
                finding = finding.with_evidence(file_evidence(shipped));
            }
            // Only a copy goes aside: the user's own lines would stop
            // loading.
            let copy = is_copy(config, file);
            let edit = copy.then(|| facts.move_aside(file, wm)).flatten();
            let finding = match (&edit, facts.disabled(file, wm)) {
                (Some(_), Some(to)) => finding.with_fix(
                    FixClass::Guided,
                    format!(
                        "Move {} to {to}, which nothing loads, and keep only the lines that differ from the shipped partial under another name.",
                        file.entry
                    ),
                ),
                _ if !copy => finding.with_fix(
                    FixClass::ReportOnly,
                    "Rename the user file: its lines are its own, not a copy of the shipped partial, and Regolith 3.5 loads it on top of the shipped one either way.",
                ),
                _ => finding.with_fix(
                    FixClass::ReportOnly,
                    "Rename the user file, keeping only the lines that differ from the shipped partial.",
                ),
            };
            proposals.push(proposal(finding, edit.map(|e| vec![e])));
        }
        for switch_off in &config.switch_offs {
            let shipped: Vec<Vec<u8>> = switch_off
                .replaces
                .iter()
                .map(|p| cx.fs.read(p).ok().flatten().unwrap_or_default())
                .collect();
            let missing = missing_variables(&[], &shipped, wm);
            let mut finding = Finding::new(
                SameName::ID,
                Severity::Info,
                format!(
                    "{} switches the shipped partial {} off in the {} session{}",
                    switch_off.path,
                    switch_off.replaces.join(" and "),
                    session_name(session),
                    variables_note(&missing)
                ),
            )
            .with_sessions(&[session])
            .with_evidence(Evidence::file(switch_off.path.clone()));
            for path in &switch_off.replaces {
                finding = finding.with_evidence(owned_file(facts, path));
            }
            let finding = finding.with_fix(
                FixClass::ReportOnly,
                "Nothing to do: an empty user file or a link to /dev/null turns the shipped partial of its name off.",
            );
            proposals.push(proposal(finding, None));
        }
    }
    proposals
}

/// A path, no line, with the package that owns it.
fn owned_file(facts: &Facts, path: &str) -> Evidence {
    let mut evidence = Evidence::file(path);
    evidence.package = facts.world.owner(path).map(str::to_owned);
    evidence
}

/// The classic window manager files and the session each belongs to.
const CLASSIC: [(&str, Session); 3] = [
    (".config/i3/config", Session::I3),
    (".i3/config", Session::I3),
    (".config/sway/config", Session::Sway),
];

/// The partial folders next to the classic files: only a classic root
/// configuration includes them, so the sessions never read them unless a
/// Regolith configuration does.
const CLASSIC_FOLDERS: [(&str, Session); 2] = [
    (".config/i3/config.d", Session::I3),
    (".config/sway/config.d", Session::Sway),
];

/// The packaged root configuration of a session.
fn packaged_root(wm: Wm) -> String {
    format!("/etc/regolith/{}/config", wm.name())
}

pub(super) fn never_read(cx: &Context, facts: &Facts) -> Vec<Proposal> {
    let mut findings = Vec::new();
    let world = &facts.world;
    if let Some(home) = world.home() {
        let base = home.home.trim_end_matches('/');
        for (rel, session) in CLASSIC {
            let path = format!("{base}/{rel}");
            if world.is_installed(session) && cx.fs.entry_exists(&path).unwrap_or(false) {
                findings.push(
                    Finding::new(
                        NeverRead::ID,
                        Severity::Warning,
                        format!(
                            "{path} never takes effect: the {} session starts its window manager with Regolith's own configuration",
                            session_name(session)
                        ),
                    )
                    .with_sessions(&[session])
                    .with_evidence(Evidence::file(path))
                    .with_fix(
                        FixClass::ReportOnly,
                        "Move what you still need into a partial under ~/.config/regolith3, then remove the file.",
                    ),
                );
            }
        }
        for (rel, session) in CLASSIC_FOLDERS {
            let folder = format!("{base}/{rel}");
            if !world.is_installed(session) {
                continue;
            }
            let partials = cx
                .fs
                .read_dir(&folder)
                .unwrap_or_default()
                .into_iter()
                .filter(|name| !name.starts_with('.'))
                .count();
            let inside = format!("{folder}/");
            let read = facts
                .configs
                .iter()
                .filter(|c| c.session == session)
                .any(|c| c.files.iter().any(|f| f.path.starts_with(&inside)));
            if partials == 0 || read {
                continue;
            }
            let wm = Wm::of(session).name();
            findings.push(
                Finding::new(
                    NeverRead::ID,
                    Severity::Warning,
                    format!(
                        "the {partials} file(s) in {folder} never take effect: the {} session starts its window manager with Regolith's own configuration, which does not include this folder",
                        session_name(session)
                    ),
                )
                .with_sessions(&[session])
                .with_evidence(Evidence::file(folder))
                .with_fix(
                    FixClass::ReportOnly,
                    format!(
                        "Move the partials you still need to ~/.config/regolith3/{wm}/config.d (or common-wm/config.d for both sessions), then remove the folder."
                    ),
                ),
            );
        }
    }
    for config in &facts.configs {
        let wm = Wm::of(config.session);
        let Some(root) = config.root.as_ref().filter(|r| r.path != packaged_root(wm)) else {
            continue;
        };
        let dropped = dropped_partials(cx, world, config);
        if dropped.is_empty() {
            continue;
        }
        let mut finding = Finding::new(
            NeverRead::ID,
            Severity::Warning,
            format!(
                "the {} session reads the {} root configuration {}, which leaves out {} shipped partial(s) that {} would load",
                session_name(config.session),
                if root.user { "user" } else { "administrator" },
                root.path,
                dropped.len(),
                packaged_root(wm)
            ),
        )
        .with_sessions(&[config.session])
        .with_evidence(Evidence::file(root.path.clone()));
        for file in dropped {
            finding = finding.with_evidence(Evidence::file(file.path));
        }
        findings.push(finding.with_fix(
            FixClass::ReportOnly,
            if root.user {
                "Remove the user root configuration and put your changes into partials under ~/.config/regolith3, or include the shipped folders from it."
            } else {
                "Ask the administrator to include the shipped folders, or select a configuration from your user layer that includes them."
            },
        ));
    }
    if !world.installed.is_empty() {
        for session in BOTH {
            if world.is_installed(*session) {
                continue;
            }
            let Some(folder) = world.user_path(&format!("{}/config.d", Wm::of(*session).name()))
            else {
                continue;
            };
            let partials = cx
                .fs
                .read_dir(&folder)
                .unwrap_or_default()
                .into_iter()
                .any(|name| !name.starts_with('.'));
            if partials {
                findings.push(
                    Finding::new(
                        NeverRead::ID,
                        Severity::Info,
                        format!(
                            "{folder} holds partials, but the {} session is not installed, so nothing reads them",
                            session_name(*session)
                        ),
                    )
                    .with_sessions(&[*session])
                    .with_evidence(Evidence::file(folder))
                    .with_fix(
                        FixClass::ReportOnly,
                        "Move partials meant for both sessions to ~/.config/regolith3/common-wm/config.d.",
                    ),
                );
            }
        }
    }
    // One finding per directory and session.
    let mut directories: Vec<(String, Session)> = Vec::new();
    for config in &facts.configs {
        if config.model != Some(Model::Additive) {
            continue;
        }
        for skip in &config.skipped {
            let parent = skip
                .path
                .rsplit_once('/')
                .map(|(p, _)| p)
                .unwrap_or_default();
            let at = (skip.path.clone(), config.session);
            if skip.reason != SkipReason::Directory
                || !parent.ends_with("/config.d")
                || directories.contains(&at)
            {
                continue;
            }
            directories.push(at);
        }
    }
    for (path, session) in directories {
        // Each finding is one session's: a directory in sway/config.d never
        // reaches i3.
        let effect = match session {
            Session::Sway => "sway logs an error for it",
            _ => "i3 logs an error for it and shows its error bar at login",
        };
        findings.push(
            Finding::new(
                NeverRead::ID,
                Severity::Warning,
                format!(
                    "{path} is a directory in a partial folder: the include reaches it, {effect}, and nothing in it loads"
                ),
            )
            .with_sessions(&[session])
            .with_evidence(Evidence::file(path))
            .with_fix(
                FixClass::ReportOnly,
                "Move the directory out of config.d, and the partials in it into config.d itself.",
            ),
        );
    }
    findings.into_iter().map(Proposal::manual).collect()
}

pub(super) fn leftovers(_cx: &Context, facts: &Facts) -> Vec<Proposal> {
    // One finding per file and session that loads it. A common-wm leftover
    // gets the same move from both, which the plan carries out once.
    let mut found: Vec<(&File, Wm, Session)> = Vec::new();
    for config in &facts.configs {
        if config.model != Some(Model::Additive) {
            continue;
        }
        for file in &config.files {
            if file.kind == Role::Root
                || !leftover_name(file.name())
                || found
                    .iter()
                    .any(|(f, _, s)| f.path == file.path && *s == config.session)
            {
                continue;
            }
            found.push((file, Wm::of(config.session), config.session));
        }
    }
    let mut proposals = Vec::new();
    for (file, wm, session) in found {
        let shipped = file.path.starts_with(&format!("{SHIPPED_ROOT}/"));
        let edit = if is_user_partial(file) {
            facts.move_aside(file, wm)
        } else {
            None
        };
        let message = format!(
            "{} is a leftover by its name, yet the include loads it like any other partial, doubling what it holds",
            file.path
        );
        let finding = Finding::new(Leftovers::ID, Severity::Warning, message)
            .with_sessions(&[session])
            .with_evidence(if shipped {
                file_evidence(file)
            } else {
                Evidence::file(file.path.clone())
            });
        let finding = match (&edit, facts.disabled(file, wm)) {
            (Some(_), Some(to)) => {
                finding.with_fix(FixClass::Auto, format!("Move {} to {to}.", file.entry))
            }
            _ => finding.with_fix(
                FixClass::ReportOnly,
                "Remove the leftover, or move it out of the partial folder.",
            ),
        };
        proposals.push(proposal(finding, edit.map(|e| vec![e])));
    }
    proposals
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn defined_names_follow_each_window_manager() {
        let bytes = b"set $a 1\n# set $c 3\nset_from_resource $B k d\nset $A 2\nset x y\n";
        assert_eq!(defined_names(bytes, Wm::I3), ["a", "B"]);
        assert_eq!(defined_names(bytes, Wm::Sway), ["a", "B", "A"]);
        assert_eq!(
            missing_variables(b"set $a 0\n", &[bytes.to_vec()], Wm::I3),
            ["B"]
        );
        assert_eq!(variables_note(&[]), "");
    }
}
