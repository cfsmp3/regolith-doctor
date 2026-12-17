//! CFG-013: lines in the user's files that have no effect.
//!
//! A variable is used where the session's window manager replaces it, in
//! any line the session loads, shipped ones included: bindings, `exec`
//! lines, rules, include paths, bar and mode blocks, and the values of
//! other definitions ([`doctor_core::wm::Statement::uses`]). i3 replaces
//! each file with the definitions read up to it; sway replaces line by
//! line, and runs its top-level `exec` and `exec_always` lines only once
//! the whole configuration is read, with the variables' final values
//! ([`doctor_core::wm::Config::startup`]): a name in such a line is used
//! wherever it is defined.
//!
//! Only the user's files the session loads are judged ([`is_home`]), and
//! every finding is an info:
//!
//! 1. a partial whose statements all define variables, none of them used:
//!    one finding with every definition;
//! 2. an `exec` or `exec_always` line whose command, past its options and
//!    with the variables replaced, is `:` (a shipped `exec` that a user
//!    resource sets to `:` is Regolith's way to switch a program off, and
//!    is not a user line);
//! 3. a `set_from_resource` line whose variable nothing uses;
//! 4. a key the home's resource files set whose only readers are lines of
//!    rule 3 or `set_from_resource` lines of user files the session does
//!    not load; a reader in a shipped file, a key a Regolith program reads
//!    (the doctor's table of program keys, the bar's blocklets) or a key
//!    nothing reads at all (XRES-001's) leaves the key alone.
//!
//! The check only adds findings: what every other check reports stays as
//! it is, and a key XRES-001 reports is never reported here.

use std::collections::{BTreeMap, BTreeSet, HashSet};

use doctor_core::fix::Proposal;
use doctor_core::wm::lines::{split_args, strip_quotes};
use doctor_core::wm::{Config, Role, VarKind, Variable, Wm};
use doctor_core::xres::catalogue;
use doctor_core::{Context, Evidence, Finding, FixClass, Session, Severity};

use super::{DeadLines, Facts, is_home, session_name};
use crate::bar::scripts;
use crate::data;

/// Which variables of a configuration the session uses.
fn used(config: &Config) -> Vec<bool> {
    let mut used = vec![false; config.variables.len()];
    for statement in &config.statements {
        for &index in &statement.uses {
            used[index] = true;
        }
    }
    for startup in &config.startup {
        for (index, var) in config.variables.iter().enumerate() {
            if startup.names.contains(&var.name) {
                used[index] = true;
            }
        }
    }
    used
}

/// Whether an `exec` command runs `:` alone, once its options (such as
/// `--no-startup-id`) are dropped.
fn runs_colon(command: &str) -> bool {
    let words = split_args(command);
    let rest: Vec<&String> = words.iter().skip_while(|w| w.starts_with("--")).collect();
    rest.len() == 1 && strip_quotes(rest[0]) == ":"
}

/// The evidence of a variable's definition.
fn at(var: &Variable, note: String) -> Evidence {
    Evidence::file(var.origin.path.clone())
        .at_line(var.origin.line)
        .with_note(note)
}

/// What the rules of the resource side need, worked out once.
struct Resources {
    /// The home's resource facts, when the system has a Regolith session.
    xres: Option<crate::xres::Facts>,
    /// The resource lines XRES-001 reports (keys nothing reads), as
    /// (session, path, line).
    unread: HashSet<(Session, String, u32)>,
    /// The keys Regolith programs other than the window manager read.
    programs: BTreeSet<String>,
}

impl Resources {
    fn gather(cx: &Context) -> Resources {
        let xres = crate::xres::Facts::gather(cx).ok().flatten();
        let (unread, programs) = if xres.is_some() {
            let mut programs: BTreeSet<String> =
                data::xresources().program_keys.iter().cloned().collect();
            if let Ok(blocklets) = scripts::blocklet_keys(cx) {
                programs.extend(blocklets.keys);
            }
            (crate::xres::unread_key_lines(cx), programs)
        } else {
            (HashSet::new(), BTreeSet::new())
        };
        Resources {
            xres,
            unread,
            programs,
        }
    }
}

/// Rule 4 for one session: the keys the home sets that only idle lines
/// read.
fn dead_keys(
    cx: &Context,
    facts: &Facts,
    config: &Config,
    used: &[bool],
    resources: &Resources,
) -> Vec<Finding> {
    let Some(xres) = &resources.xres else {
        return Vec::new();
    };
    let session = config.session;
    let canonical = |path: &str| {
        cx.fs
            .canonical(path)
            .ok()
            .flatten()
            .map_or_else(|| path.to_owned(), |p| p.to_string_lossy().into_owned())
    };
    let loaded: HashSet<String> = config
        .files
        .iter()
        .flat_map(|f| [canonical(&f.path), canonical(&f.entry)])
        .collect();
    // The home's definition of each key the session reads: the one in
    // force, else the last one.
    let resolved = xres.session(session);
    let mut defs: BTreeMap<String, (String, u32)> = BTreeMap::new();
    for def in xres.home_definitions(session) {
        let Ok(key) = std::str::from_utf8(&def.name) else {
            continue;
        };
        let plain = !key.is_empty()
            && !key.contains(['*', '?'])
            && key
                .split('.')
                .all(|c| !c.is_empty() && !c.contains(char::is_whitespace));
        if plain {
            defs.insert(key.to_owned(), (def.path.clone(), def.line));
        }
    }
    let catalogue = catalogue::readers(&cx.fs, facts.world.home(), session);
    let mut findings = Vec::new();
    for (key, (mut path, mut line)) in defs {
        if let Some(entry) = resolved.lookup(key.as_bytes()) {
            if xres.in_home(&entry.definition.path) {
                path = entry.definition.path.clone();
                line = entry.definition.line;
            }
        }
        if resources.programs.contains(&key)
            || resources.unread.contains(&(session, path.clone(), line))
        {
            continue;
        }
        let mut alive = false;
        let mut idle: Vec<String> = Vec::new();
        for (index, var) in config.variables.iter().enumerate() {
            if var.resource.as_ref().is_none_or(|r| r.key != key) {
                continue;
            }
            if used[index] || !is_home(config, &config.files[var.file]) {
                alive = true;
            } else {
                idle.push(format!(
                    "{}:{} (`${}` is never used)",
                    var.origin.path, var.origin.line, var.name
                ));
            }
        }
        for reader in catalogue.iter().filter(|r| r.key == key) {
            if loaded.contains(&canonical(&reader.path)) {
                continue;
            }
            if facts.world.in_home(&reader.path) {
                idle.push(format!(
                    "{}:{} (the {} session does not load it)",
                    reader.path,
                    reader.line,
                    session_name(session)
                ));
            } else {
                alive = true;
            }
        }
        if alive || idle.is_empty() {
            continue;
        }
        findings.push(
            Finding::new(
                DeadLines::ID,
                Severity::Info,
                format!(
                    "{path}:{line} sets `{key}`, but in the {} session only unused lines read it, so the setting is dead",
                    session_name(session)
                ),
            )
            .with_sessions(&[session])
            .with_evidence(
                Evidence::file(path.clone())
                    .at_line(line)
                    .with_note(format!("`{key}` is read only by {}", idle.join(", "))),
            )
            .with_fix(
                FixClass::ReportOnly,
                format!(
                    "Remove the `{key}` line, or use the variable that reads it; the doctor changes nothing."
                ),
            ),
        );
    }
    findings
}

pub(super) fn dead_lines(cx: &Context, facts: &Facts) -> Vec<Proposal> {
    let resources = Resources::gather(cx);
    let mut findings = Vec::new();
    for config in &facts.configs {
        let session = config.session;
        let name = session_name(session);
        let used = used(config);
        // Rule 1: partials that only define unused variables.
        let mut covered: HashSet<usize> = HashSet::new();
        for (file_index, file) in config.files.iter().enumerate() {
            if !is_home(config, file) || file.kind == Role::Root {
                continue;
            }
            let defined: Vec<usize> = (0..config.variables.len())
                .filter(|&v| config.variables[v].file == file_index)
                .collect();
            let lines: HashSet<u32> = defined
                .iter()
                .map(|&v| config.variables[v].origin.line)
                .collect();
            let only_definitions = config
                .statements
                .iter()
                .filter(|s| s.file == file_index)
                .all(|s| lines.contains(&file.lines[s.line].first));
            if defined.is_empty() || !only_definitions || defined.iter().any(|&v| used[v]) {
                continue;
            }
            covered.extend(defined.iter().copied());
            let mut finding = Finding::new(
                DeadLines::ID,
                Severity::Info,
                format!(
                    "{} only sets variables, and nothing in the {name} session uses them, so the whole partial is dead",
                    file.path
                ),
            )
            .with_sessions(&[session]);
            for &v in &defined {
                let var = &config.variables[v];
                finding = finding.with_evidence(at(var, format!("`${}` is never used", var.name)));
            }
            findings.push(finding.with_fix(
                FixClass::ReportOnly,
                "Remove the partial, or use its variables; the doctor changes nothing.",
            ));
        }
        // Rule 2: `exec :`.
        let execs: Vec<(usize, usize, &str)> = match Wm::of(session) {
            Wm::I3 => config
                .execs
                .iter()
                .map(|e| (e.file, e.line, e.command.as_str()))
                .collect(),
            Wm::Sway => config
                .startup
                .iter()
                .map(|s| (s.file, s.line, s.command.as_str()))
                .collect(),
        };
        for (file, line, command) in execs {
            if !is_home(config, &config.files[file]) || !runs_colon(command) {
                continue;
            }
            let origin = config.origin(file, line);
            findings.push(
                Finding::new(
                    DeadLines::ID,
                    Severity::Info,
                    format!(
                        "{}:{}: in the {name} session this exec line runs `:`, a no-op that starts a shell which does nothing",
                        origin.path, origin.line
                    ),
                )
                .with_sessions(&[session])
                .with_evidence(
                    Evidence::file(origin.path.clone())
                        .at_line(origin.line)
                        .with_note(format!("the command is `{command}` once its variables are replaced")),
                )
                .with_fix(
                    FixClass::ReportOnly,
                    "Remove the line; the doctor changes nothing.",
                ),
            );
        }
        // Rule 3: unused `set_from_resource` variables.
        for (index, var) in config.variables.iter().enumerate() {
            if var.kind != VarKind::SetFromResource
                || used[index]
                || covered.contains(&index)
                || !is_home(config, &config.files[var.file])
            {
                continue;
            }
            let key = var.resource.as_ref().map_or("", |r| r.key.as_str());
            findings.push(
                Finding::new(
                    DeadLines::ID,
                    Severity::Info,
                    format!(
                        "{}:{}: `${}` reads `{key}`, but nothing in the {name} session uses `${}`",
                        var.origin.path, var.origin.line, var.name, var.name
                    ),
                )
                .with_sessions(&[session])
                .with_evidence(at(var, format!("`${}` is never used", var.name)))
                .with_fix(
                    FixClass::ReportOnly,
                    format!(
                        "Remove the line, or use `${}`; the doctor changes nothing.",
                        var.name
                    ),
                ),
            );
        }
        // Rule 4: keys only unused lines read.
        findings.extend(dead_keys(cx, facts, config, &used, &resources));
    }
    findings.into_iter().map(Proposal::manual).collect()
}

#[cfg(test)]
mod tests {
    use doctor_core::testutil::TempTree;
    use doctor_core::{Check, RootFs};

    use super::*;

    const HOME: &str = "/home/user";
    const UC: &str = "/home/user/.config/regolith3/common-wm/config.d";
    const XR: &str = "/home/user/.config/regolith3/Xresources";

    /// Both sessions and the session common package; each root reads a
    /// shipped partial, then the user's common and session partials.
    fn tree() -> TempTree {
        let t = TempTree::new();
        let status: String = [
            "regolith-session-flashback",
            "regolith-session-sway",
            "regolith-session-common",
        ]
        .iter()
        .map(|p| {
            format!("Package: {p}\nStatus: install ok installed\nArchitecture: all\nVersion: 1\n\n")
        })
        .collect();
        t.file("/var/lib/dpkg/status", status);
        for wm in ["i3", "sway"] {
            t.file(
                &format!("/etc/regolith/{wm}/config"),
                format!(
                    "include /usr/share/regolith/common/config.d/*\ninclude ~/.config/regolith3/common-wm/config.d/*\ninclude ~/.config/regolith3/{wm}/config.d/*\n"
                ),
            );
        }
        t.file(
            "/usr/share/regolith/common/config.d/15_terminal",
            "set_from_resource $term wm.program.terminal foot\nset_from_resource $applet wm.program.applet /usr/bin/applet\nexec $applet\nbindsym Mod4+Return exec $term\n",
        );
        t
    }

    fn found(t: &TempTree) -> Vec<Finding> {
        let mut cx = Context::new(RootFs::new(t.root()).unwrap());
        cx.home = Some(HOME.into());
        DeadLines.run(&cx).unwrap()
    }

    /// Each finding as (session, [(path, line)]), sorted.
    fn places(found: &[Finding]) -> Vec<(Session, Vec<(String, u32)>)> {
        let mut out: Vec<_> = found
            .iter()
            .map(|f| {
                assert_eq!(f.severity, Severity::Info);
                assert_eq!(f.sessions.len(), 1);
                (
                    f.sessions[0],
                    f.evidence
                        .iter()
                        .map(|e| (e.path.clone().unwrap_or_default(), e.line.unwrap_or(0)))
                        .collect(),
                )
            })
            .collect();
        out.sort();
        out
    }

    fn at(path: &str, lines: &[u32]) -> Vec<(String, u32)> {
        lines.iter().map(|l| (path.to_owned(), *l)).collect()
    }

    fn each_session(evidence: Vec<(String, u32)>) -> Vec<(Session, Vec<(String, u32)>)> {
        vec![(Session::I3, evidence.clone()), (Session::Sway, evidence)]
    }

    #[test]
    fn a_partial_of_unused_definitions_is_one_finding_with_every_line() {
        let t = tree();
        let file = format!("{UC}/90_defs");
        t.file(&file, "# mine\nset $a 1\n\nset_from_resource $r my.r 2\n");
        let findings = found(&t);
        assert_eq!(places(&findings), each_session(at(&file, &[2, 4])));
        assert!(findings[0].message.contains("only sets variables"));
        // Once one is used, only the unused resource line is left.
        t.file(&format!("{UC}/91_use"), "exec echo $a\n");
        let findings = found(&t);
        assert_eq!(places(&findings), each_session(at(&file, &[4])));
        assert!(findings[0].message.contains("`$r`"));
    }

    #[test]
    fn exec_lines_that_run_a_colon_are_no_ops_and_empty_or_shipped_ones_are_not() {
        let t = tree();
        let file = format!("{UC}/90_exec");
        t.file(
            &file,
            "set_from_resource $cmd my.cmd :\nexec --no-startup-id $cmd\nexec_always :\nset_from_resource $none my.none\nexec $none\n",
        )
        .file(XR, "my.cmd: :\nmy.none:\nwm.program.applet: :\n");
        let findings = found(&t);
        let mut want = each_session(at(&file, &[2]));
        want.extend(each_session(at(&file, &[3])));
        want.sort();
        assert_eq!(places(&findings), want);
        assert!(findings.iter().all(|f| f.message.contains("no-op")));
    }

    #[test]
    fn a_key_only_unused_lines_read_is_dead_unless_shipped_lines_or_programs_read_it() {
        let t = tree();
        let file = format!("{UC}/90_keys");
        t.file(
            &file,
            "set_from_resource $mine my.key 1\nset_from_resource $t wm.program.terminal x\nset_from_resource $l regolith.look.path x\nexec true\n",
        )
        .file(
            XR,
            "my.key: 2\nwm.program.terminal: foot\nregolith.look.path: /nowhere\n",
        );
        let findings = found(&t);
        let mut want = Vec::new();
        for line in [1, 2, 3] {
            want.extend(each_session(at(&file, &[line])));
        }
        want.extend(each_session(at(XR, &[1])));
        want.sort();
        assert_eq!(places(&findings), want);
        assert!(findings.iter().any(|f| f.message.contains("`my.key`")));
    }

    #[test]
    fn a_key_read_only_by_a_partial_the_session_does_not_load_is_dead() {
        let t = tree();
        t.file(
            "/home/user/.config/regolith3/i3/config",
            "include /usr/share/regolith/common/config.d/*\n",
        )
        .file(
            "/home/user/.config/regolith3/i3/config.d/90_off",
            "set_from_resource $off my.off 1\n",
        )
        .file(XR, "my.off: 2\n");
        // i3: the partial is not loaded, so only the key is reported; sway
        // does not read the i3 folder, so nothing reads the key there.
        assert_eq!(places(&found(&t)), vec![(Session::I3, at(XR, &[1]))]);
    }

    #[test]
    fn sway_startup_lines_use_later_definitions_and_i3_lines_do_not() {
        let t = tree();
        let early = format!("{UC}/90_early");
        let late = format!("{UC}/91_late");
        t.file(&early, "exec echo $later\nexec $noop\n")
            .file(&late, "set $later x\nset $noop :\n");
        assert_eq!(
            places(&found(&t)),
            vec![
                (Session::I3, at(&late, &[1, 2])),
                (Session::Sway, at(&early, &[2])),
            ]
        );
    }

    #[test]
    fn include_paths_and_other_definitions_use_variables() {
        let t = tree();
        t.file(
            &format!("{UC}/80_dir"),
            "set $dir /home/user/.config/regolith3/extra\n",
        )
        .file(&format!("{UC}/85_include"), "include $dir/*\n")
        .file("/home/user/.config/regolith3/extra/note", "# nothing\n")
        .file(
            &format!("{UC}/90_chain"),
            "set_from_resource $a my.a 1\nset $b $a\nexec echo $b\n",
        )
        .file(XR, "my.a: 2\n");
        assert!(found(&t).is_empty());
    }

    #[test]
    fn only_a_lone_colon_is_a_no_op() {
        assert!(runs_colon(":"));
        assert!(runs_colon("--no-startup-id :"));
        assert!(runs_colon("  \":\"  "));
        assert!(!runs_colon(""));
        assert!(!runs_colon("--no-startup-id"));
        assert!(!runs_colon(": && foo"));
        assert!(!runs_colon("true"));
        assert!(!runs_colon("::"));
    }
}
