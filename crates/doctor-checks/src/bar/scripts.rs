//! What the bar's block scripts read and run, for XRES-001, BAR-002 and
//! LOOK-007.
//!
//! - **Readers.** Every regular file under `/usr/share/i3xrocks/scripts/`,
//!   and for each bar in effect ([`BarModels`]) the regular file each
//!   block's command resolves to (i3xrocks blocks and i3status-rs `custom`
//!   blocks), as BAR-002 resolves it. Their resource calls
//!   ([`doctor_core::blocklet::calls`]) and the `xresource:` values of the
//!   i3xrocks folders name the `i3xrocks` keys something reads.
//! - **Programs.** A block script that is a shell script is read with
//!   [`doctor_core::blocklet::shell`]; each program it runs unguarded that
//!   cannot be found is a BAR-002 warning for the block.

use std::collections::BTreeSet;

use doctor_core::blocklet::{self, shell};
use doctor_core::fix::Proposal;
use doctor_core::program::{self, Program};
use doctor_core::{CheckError, Context, Evidence, FileKind, FixClass, RootFs, Session, Severity};

use super::programs::substitute;
use super::{BarModels, BarPrograms, i3_bar};
use crate::desktop::{Desktop, finding};

/// Where Regolith's i3xrocks packages install their block scripts.
pub(crate) const SCRIPTS: &str = "/usr/share/i3xrocks/scripts";

/// The prefix of an i3xrocks property taken from a resource.
pub(crate) const XRESOURCE: &str = "xresource:";

/// A regular file, read whole; `None` for anything else or a file that
/// cannot be read.
pub(crate) fn read_regular(fs: &RootFs, path: &str) -> Option<Vec<u8>> {
    fs.read(path).ok().flatten()
}

/// The file a block's command runs: its path as BAR-002 finds it and its
/// bytes, when it is a regular file.
pub(crate) fn program_file(
    desktop: &Desktop<'_>,
    command: &str,
) -> Result<Option<(String, Vec<u8>)>, CheckError> {
    match program::resolve(&desktop.cx.fs, command, desktop.home())? {
        Program::Found(path) => Ok(read_regular(&desktop.cx.fs, &path).map(|bytes| (path, bytes))),
        _ => Ok(None),
    }
}

/// The resource named by an i3xrocks `xresource:` value: the text after
/// the prefix up to the first space.
pub(crate) fn xresource_name(value: &str) -> Option<&str> {
    let name = value.strip_prefix(XRESOURCE)?.split(' ').next()?;
    (!name.is_empty()).then_some(name)
}

/// The commands of the blocks of the bars in effect whose files are
/// readers: each i3xrocks block's `command` and each i3status-rs `custom`
/// block's `command`, block variables replaced.
fn reader_commands(models: &BarModels) -> Vec<String> {
    let mut commands = Vec::new();
    if let Some(i3) = &models.i3 {
        for block in &i3.bar.blocks {
            if let Some(command) = block.get("command") {
                let instance = block.get("instance").unwrap_or("");
                commands.push(substitute(command, &block.name, instance));
            }
        }
    }
    if let Some(sway) = &models.sway {
        for block in sway.blocks.iter().filter(|b| b.block == "custom") {
            if let Some(command) = block.string("command") {
                let instance = block.string("instance").unwrap_or("");
                commands.push(substitute(command, &block.block, instance));
            }
        }
    }
    commands
}

/// Every regular file under the shipped scripts folder, links followed,
/// in name order.
fn shipped_scripts(fs: &RootFs) -> Vec<Vec<u8>> {
    let mut out = Vec::new();
    let mut seen = BTreeSet::new();
    walk(fs, SCRIPTS, &mut seen, &mut out);
    out
}

fn walk(fs: &RootFs, dir: &str, seen: &mut BTreeSet<std::path::PathBuf>, out: &mut Vec<Vec<u8>>) {
    let Ok(Some(real)) = fs.canonical(dir) else {
        return;
    };
    if !seen.insert(real) {
        return;
    }
    for name in fs.read_dir(dir).unwrap_or_default() {
        let path = format!("{dir}/{name}");
        match fs.kind(&path) {
            Ok(FileKind::File) => out.extend(read_regular(fs, &path)),
            Ok(FileKind::Dir) => walk(fs, &path, seen, out),
            _ => {}
        }
    }
}

/// The `i3xrocks` keys the bars' blocklets read, and the sessions whose
/// bar is in effect.
pub(crate) struct BlockletKeys {
    /// The sessions whose bar is in effect, i3 first; none means the
    /// `i3xrocks` keys are not judged.
    pub sessions: Vec<Session>,
    /// The keys the readers' resource calls and the `xresource:` values
    /// name.
    pub keys: BTreeSet<String>,
}

/// The `i3xrocks` keys something reads (see the module documentation).
pub(crate) fn blocklet_keys(cx: &Context) -> Result<BlockletKeys, CheckError> {
    let mut desktop = Desktop::load(cx)?;
    let models = desktop.bar_models()?;
    let sessions = models.sessions();
    let mut keys = BTreeSet::new();
    if sessions.is_empty() {
        return Ok(BlockletKeys { sessions, keys });
    }
    let mut files = shipped_scripts(&cx.fs);
    for command in reader_commands(&models) {
        if let Some((_, bytes)) = program_file(&desktop, &command)? {
            files.push(bytes);
        }
    }
    for bytes in &files {
        keys.extend(blocklet::calls(bytes).into_iter().map(|c| c.key));
    }
    if let Some(i3) = i3_bar(&cx.fs, desktop.resources(Session::I3), desktop.home())? {
        let values = i3
            .bar
            .blocks
            .iter()
            .flat_map(|b| b.properties.values())
            .chain(i3.bar.globals.iter().map(|g| &g.value));
        keys.extend(values.filter_map(|v| xresource_name(v)).map(str::to_owned));
    }
    Ok(BlockletKeys { sessions, keys })
}

/// A block command whose program was found and draws no BAR-002 finding
/// of its own: its script is read.
pub(super) struct Script {
    pub session: Session,
    /// The block's position in its bar, which tells blocks apart.
    pub index: usize,
    pub block: String,
    /// BAR-002's evidence for the command.
    pub evidence: Evidence,
    /// The program the command runs, as found.
    pub path: String,
}

/// One block's missing programs.
struct Missing {
    session: Session,
    index: usize,
    block: String,
    commands: Vec<Evidence>,
    /// Each program with its script and the lines running it.
    programs: Vec<(String, String, Vec<u32>)>,
}

/// The BAR-002 warnings for programs the blocks' shell scripts run that
/// cannot be found: one per block and program.
pub(super) fn missing_in_scripts(
    desktop: &Desktop<'_>,
    scripts: Vec<Script>,
) -> Result<Vec<Proposal>, CheckError> {
    let fs = &desktop.cx.fs;
    let mut blocks: Vec<Missing> = Vec::new();
    for script in scripts {
        let Some(bytes) = read_regular(fs, &script.path) else {
            continue;
        };
        if !shell::is_shell_script(&bytes) {
            continue;
        }
        let text = String::from_utf8_lossy(&bytes);
        let mut found: Vec<(String, u32)> = Vec::new();
        for run in shell::unguarded_runs(&text) {
            if let Program::Missing(name) = program::resolve_word(fs, run.program, desktop.home())?
            {
                found.push((name, run.line));
            }
        }
        if found.is_empty() {
            continue;
        }
        let position = blocks
            .iter()
            .position(|b| b.session == script.session && b.index == script.index);
        let entry = match position {
            Some(p) => &mut blocks[p],
            None => {
                blocks.push(Missing {
                    session: script.session,
                    index: script.index,
                    block: script.block.clone(),
                    commands: Vec::new(),
                    programs: Vec::new(),
                });
                blocks.last_mut().expect("just pushed")
            }
        };
        if !entry.commands.contains(&script.evidence) {
            entry.commands.push(script.evidence.clone());
        }
        for (name, line) in found {
            match entry
                .programs
                .iter_mut()
                .find(|(n, path, _)| *n == name && *path == script.path)
            {
                Some((_, _, lines)) => lines.push(line),
                None => entry.programs.push((name, script.path.clone(), vec![line])),
            }
        }
    }
    let mut out = Vec::new();
    for block in blocks {
        let mut done: Vec<&str> = Vec::new();
        for (name, _, _) in &block.programs {
            if done.contains(&name.as_str()) {
                continue;
            }
            done.push(name);
            let mut evidence = block.commands.clone();
            let mut first_script = None;
            for (_, path, lines) in block.programs.iter().filter(|(n, _, _)| n == name) {
                first_script.get_or_insert(path.as_str());
                let mut lines = lines.clone();
                lines.sort_unstable();
                lines.dedup();
                evidence.extend(lines.into_iter().map(|line| {
                    Evidence::file(path)
                        .at_line(line)
                        .with_note(format!("runs {name}"))
                }));
            }
            let script = first_script.unwrap_or_default();
            out.push(Proposal::manual(finding(
                BarPrograms::ID,
                Severity::Warning,
                FixClass::ReportOnly,
                &[block.session],
                format!(
                    "The script {script} of the bar block {} runs {name}, which is not installed",
                    block.block
                ),
                evidence,
                format!(
                    "Install the package that provides {name}, or change the script so that it does not need it."
                ),
            )));
        }
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use std::os::unix::fs::PermissionsExt;

    use doctor_core::Check;
    use doctor_core::testutil::TempTree;

    use super::*;

    fn context(tree: &TempTree) -> Context {
        let mut cx = Context::new(RootFs::new(tree.root()).unwrap());
        cx.home = Some("/home/user".into());
        cx
    }

    #[test]
    fn shipped_readers_follow_directory_aliases_once() {
        let tree = TempTree::new();
        let cx = context(&tree);
        assert!(shipped_scripts(&cx.fs).is_empty());
        tree.file(
            "/usr/share/i3xrocks/scripts/nested/time",
            "xrescat i3xrocks.time.format",
        )
        .link("/usr/share/i3xrocks/scripts/alias", "nested")
        .link("/usr/share/i3xrocks/scripts/nested/back", "..")
        .link("/usr/share/i3xrocks/scripts/broken", "missing")
        .socket("/usr/share/i3xrocks/scripts/socket");
        assert_eq!(shipped_scripts(&cx.fs), [b"xrescat i3xrocks.time.format"]);
    }

    #[test]
    fn active_bars_add_shipped_and_configured_readers() {
        let tree = TempTree::new();
        let cx = context(&tree);
        tree.file(
            "/usr/share/i3xrocks/scripts/spare",
            "trawlcat i3xrocks.shipped",
        );
        let idle = blocklet_keys(&cx).unwrap();
        assert!(idle.sessions.is_empty());
        assert!(idle.keys.is_empty());

        tree.file("/usr/share/xsessions/regolith-x11.desktop", "[Desktop Entry]\n")
            .file("/usr/share/wayland-sessions/regolith-wayland.desktop", "[Desktop Entry]\n")
            .file("/usr/share/i3xrocks/conf.d/50_clock", concat!(
                "interval=xresource:i3xrocks.global 5\n",
                "[clock]\ninstance=local\ncommand=/opt/$BLOCK_NAME-${BLOCK_INSTANCE}\n",
                "label=xresource:i3xrocks.label fallback\n[empty]\n",
                "[absent]\ncommand=/opt/absent\n",
                "[plain]\ncommand=/opt/plain-$BLOCK_INSTANCE\n"
            ))
            .file("/etc/regolith/i3status-rust/config.toml", concat!(
                "[[block]]\nblock = 'custom'\ncommand = '/opt/$BLOCK_NAME-$BLOCK_INSTANCE'\ninstance = 'local'\n",
                "[[block]]\nblock = 'custom'\n",
                "[[block]]\nblock = 'sound'\ncommand = '/opt/not-a-custom-block'\n"
            ));
        for (path, key) in [
            ("/opt/clock-local", "i3xrocks.clock"),
            ("/opt/custom-local", "i3xrocks.custom"),
            ("/opt/plain-", "i3xrocks.plain"),
            ("/opt/not-a-custom-block", "i3xrocks.ignored"),
        ] {
            tree.file(path, format!("xrescat {key}"));
            std::fs::set_permissions(tree.path(path), std::fs::Permissions::from_mode(0o755))
                .unwrap();
        }
        let active = blocklet_keys(&cx).unwrap();
        assert_eq!(active.sessions, [Session::I3, Session::Sway]);
        assert_eq!(
            active.keys.iter().map(String::as_str).collect::<Vec<_>>(),
            [
                "i3xrocks.clock",
                "i3xrocks.custom",
                "i3xrocks.global",
                "i3xrocks.label",
                "i3xrocks.plain",
                "i3xrocks.shipped"
            ]
        );
    }

    #[test]
    fn sway_readers_work_with_a_replaced_x11_status_command() {
        let tree = TempTree::new();
        tree.file(
            "/usr/share/wayland-sessions/regolith-wayland.desktop",
            "[Desktop Entry]\nName=Regolith on Wayland\n",
        )
        .file(
            "/home/user/.config/regolith3/Xresources",
            "wm.bar.status_command: other-bar\n",
        )
        .file(
            "/etc/regolith/i3status-rust/config.toml",
            "[[block]]\nblock = 'custom'\ncommand = '/opt/$BLOCK_INSTANCE-reader'\n",
        )
        .file("/opt/-reader", "xrescat i3xrocks.wayland")
        .file(
            "/usr/share/i3xrocks/conf.d/10_x11",
            "[x11]\nlabel=xresource:i3xrocks.x11\n",
        );
        std::fs::set_permissions(
            tree.path("/opt/-reader"),
            std::fs::Permissions::from_mode(0o755),
        )
        .unwrap();

        let cx = context(&tree);
        let active = blocklet_keys(&cx).unwrap();
        assert_eq!(active.sessions, [Session::Sway]);
        assert_eq!(active.keys, BTreeSet::from(["i3xrocks.wayland".into()]));

        tree.file(
            "/etc/regolith/i3status-rust/config.toml",
            "[[block]]\nblock =",
        );
        let invalid = blocklet_keys(&cx).unwrap();
        assert!(invalid.sessions.is_empty());
        assert!(invalid.keys.is_empty());
    }

    #[test]
    fn script_warnings_merge_command_sites_and_deduplicate_lines() {
        let tree = TempTree::new();
        tree.file(
            "/opt/first",
            "#!/bin/sh\nbc; bc\nbc\ncommand -v absent && absent\n",
        )
        .file("/opt/second", "#!/bin/sh\nbc\n")
        .file("/opt/other-language", "#!/usr/bin/python3\nbc\n")
        .file("/opt/installed-only", "#!/bin/sh\ninstalled\n")
        .file("/usr/bin/installed", "");
        std::fs::set_permissions(
            tree.path("/usr/bin/installed"),
            std::fs::Permissions::from_mode(0o755),
        )
        .unwrap();
        let cx = context(&tree);
        let desktop = Desktop::load(&cx).unwrap();
        let primary = Evidence::file("/bar.toml").at_line(2);
        let fallback = Evidence::file("/bar.toml").at_line(3);
        let script = |index, path: &str, evidence: &Evidence| Script {
            session: Session::Sway,
            index,
            block: "custom".into(),
            evidence: evidence.clone(),
            path: path.into(),
        };
        let proposals = missing_in_scripts(
            &desktop,
            vec![
                script(0, "/opt/first", &primary),
                script(0, "/opt/first", &primary),
                script(0, "/opt/second", &fallback),
                script(1, "/opt/other-language", &primary),
                script(1, "/opt/absent", &primary),
                script(1, "/opt/installed-only", &primary),
                script(2, "/opt/second", &primary),
            ],
        )
        .unwrap();
        assert_eq!(proposals.len(), 2);
        let finding = &proposals[0].finding;
        assert_eq!(finding.id, BarPrograms::ID);
        assert_eq!(finding.sessions, [Session::Sway]);
        assert_eq!(finding.severity, Severity::Warning);
        assert_eq!(
            finding.message,
            "The script /opt/first of the bar block custom runs bc, which is not installed"
        );
        assert_eq!(
            finding.evidence,
            [
                primary.clone(),
                fallback,
                Evidence::file("/opt/first").at_line(2).with_note("runs bc"),
                Evidence::file("/opt/first").at_line(3).with_note("runs bc"),
                Evidence::file("/opt/second")
                    .at_line(2)
                    .with_note("runs bc"),
            ]
        );
        assert_eq!(
            proposals[1].finding.evidence,
            [
                primary,
                Evidence::file("/opt/second")
                    .at_line(2)
                    .with_note("runs bc"),
            ]
        );
    }

    #[test]
    fn bar_programs_reports_dependencies_of_the_resolved_block_command() {
        let tree = TempTree::new();
        tree.file(
            "/usr/share/xsessions/regolith-x11.desktop",
            "[Desktop Entry]\n",
        )
        .file(
            "/usr/share/i3xrocks/conf.d/50_clock",
            "[clock]\ncommand=/opt/clock\n",
        )
        .file("/opt/clock", "#!/bin/sh\nmissing-formatter\n");
        std::fs::set_permissions(
            tree.path("/opt/clock"),
            std::fs::Permissions::from_mode(0o755),
        )
        .unwrap();
        let findings = BarPrograms.run(&context(&tree)).unwrap();
        assert_eq!(findings.len(), 1);
        assert_eq!(findings[0].sessions, [Session::I3]);
        assert_eq!(
            findings[0].evidence,
            [
                Evidence::file("/usr/share/i3xrocks/conf.d/50_clock")
                    .at_line(2)
                    .with_note("the command of the block [clock]"),
                Evidence::file("/opt/clock")
                    .at_line(2)
                    .with_note("runs missing-formatter"),
            ]
        );
    }

    #[test]
    fn xresource_values_name_their_key() {
        assert_eq!(
            xresource_name("xresource:i3xrocks.time.interval 10"),
            Some("i3xrocks.time.interval")
        );
        assert_eq!(
            xresource_name("xresource:i3xrocks.label.help"),
            Some("i3xrocks.label.help")
        );
        assert_eq!(xresource_name("xresource: x"), None);
        assert_eq!(xresource_name("10"), None);
    }
}
