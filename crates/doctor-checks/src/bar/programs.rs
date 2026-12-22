//! BAR-002: programs the bar's blocks start.
//!
//! The commands are each i3xrocks block's `command`, each i3status-rs
//! `custom` block's `command` and `cycle`, and every i3status-rs block's
//! `if_command`, with `$BLOCK_NAME`, `${BLOCK_NAME}`, `$BLOCK_INSTANCE` and
//! `${BLOCK_INSTANCE}` replaced. A built-in i3status-rs block that only
//! works with a Regolith program running counts as running it when it has
//! no `if_command` (the `rofication` block needs `rofication-daemon`). A
//! program that cannot be found is an error; one found in an installed
//! package whose `Depends` are not all installed is a warning naming what
//! to install. On an rpm system the advice for a missing i3xrocks block
//! script names its package when the enabled Regolith repositories offer
//! it, and a bare package name such as `i3xrocks-time`, which is no
//! command, gets the path of the package's script.
//!
//! A command whose program is found and draws no finding of its own has
//! its file read when it is a shell script ([`super::scripts`]): each
//! program the script runs unguarded that cannot be found is a warning,
//! one per block and program.

use std::cell::OnceCell;

use doctor_core::fix::Proposal;
use doctor_core::i3status_rs::Outcome;
use doctor_core::installed::PackageSystem;
use doctor_core::program::{self, Program};
use doctor_core::{CheckError, Context, Evidence, FixClass, Session, Severity};
use toml::Value;

use super::BarPrograms;
use super::scripts::{Script, missing_in_scripts};
use crate::desktop::{Desktop, at, finding};
use crate::offer::{Offer, Offered};
use crate::packager::Packager;

/// Built-in i3status-rs blocks that read the socket of a Regolith program,
/// with that program and the package that ships it. Without the program the
/// block shows "Failed to connect to socket"; Regolith's own configuration
/// guards it with `if_command = "command -v <program>"`, which hides it.
const DAEMON_BLOCKS: [(&str, &str, &str); 1] =
    [("rofication", "rofication-daemon", "regolith-rofication")];

/// The `key` of a block's built-in need for a program.
const DAEMON: &str = "daemon";

/// One command a block runs.
struct Command {
    session: Session,
    /// The block's position in its bar.
    index: usize,
    block: String,
    key: &'static str,
    command: String,
    evidence: Evidence,
}

pub(super) fn evaluate(desktop: &mut Desktop<'_>) -> Result<Vec<Proposal>, CheckError> {
    let mut commands = Vec::new();
    if desktop.installed(Session::I3) {
        if let Some(model) = desktop.i3_bar()? {
            for (index, block) in model.bar.blocks.iter().enumerate() {
                let Some(command) = block.get("command") else {
                    continue;
                };
                let instance = block.get("instance").unwrap_or("");
                let (path, line) = block.origin("command").unwrap_or((&block.path, block.line));
                commands.push(Command {
                    session: Session::I3,
                    index,
                    block: block.name.clone(),
                    key: "command",
                    command: substitute(command, &block.name, instance),
                    evidence: at(
                        path,
                        Some(line),
                        format!("the command of the block [{}]", block.name),
                    ),
                });
            }
        }
    }
    if desktop.installed(Session::Sway) {
        let runs = desktop.sway_bar_runs()?;
        let config = desktop.sway_bar()?;
        if let (true, Outcome::Loaded, Some(path)) = (runs, config.outcome, &config.path) {
            for block in &config.blocks {
                let mut found: Vec<(&'static str, String)> = Vec::new();
                if block.block == "custom" {
                    if let Some(command) = block.string("command") {
                        found.push(("command", command.to_owned()));
                    }
                    if let Some(Value::Array(cycle)) = block.settings.get("cycle") {
                        found.extend(
                            cycle
                                .iter()
                                .filter_map(Value::as_str)
                                .map(|c| ("cycle", c.to_owned())),
                        );
                    }
                }
                if let Some(command) = block.string("if_command") {
                    found.push(("if_command", command.to_owned()));
                } else if let Some((_, program, _)) = DAEMON_BLOCKS
                    .iter()
                    .find(|(name, _, _)| *name == block.block)
                {
                    found.push((DAEMON, (*program).to_owned()));
                }
                let instance = block.string("instance").unwrap_or("");
                for (key, command) in found {
                    commands.push(Command {
                        session: Session::Sway,
                        index: block.index,
                        block: block.block.clone(),
                        key,
                        command: substitute(&command, &block.block, instance),
                        evidence: at(
                            path,
                            Some(block.line),
                            if key == DAEMON {
                                format!("the block {} (number {})", block.block, block.index + 1)
                            } else {
                                format!(
                                    "the {key} of the block {} (number {})",
                                    block.block,
                                    block.index + 1
                                )
                            },
                        ),
                    });
                }
            }
        }
    }
    let offer: OnceCell<Offer> = OnceCell::new();
    let mut out = Vec::new();
    let mut scripts = Vec::new();
    for c in commands {
        match program::resolve(&desktop.cx.fs, &c.command, desktop.home())? {
            Program::Missing(name) if c.key == DAEMON => {
                let package = DAEMON_BLOCKS
                    .iter()
                    .find(|(_, program, _)| *program == name)
                    .map_or("", |(_, _, package)| *package);
                out.push(Proposal::manual(finding(
                    BarPrograms::ID,
                    Severity::Error,
                    FixClass::ReportOnly,
                    &[c.session],
                    format!(
                        "The bar block {} needs {name}, which is not installed: the bar shows \"Failed to connect to socket\" in its place",
                        c.block
                    ),
                    vec![c.evidence],
                    format!(
                        "Install {package}, remove the block, or give it `if_command = \"command -v {name}\"` as Regolith's own configuration does, which hides it while {name} is missing."
                    ),
                )))
            }
            Program::Missing(name) => {
                let script = installed_script(desktop, &name)?;
                out.push(Proposal::manual(finding(
                    BarPrograms::ID,
                    Severity::Error,
                    FixClass::ReportOnly,
                    &[c.session],
                    format!(
                        "The {} of the bar block {} runs {name}, which is not installed",
                        c.key, c.block
                    ),
                    vec![c.evidence],
                    missing_advice(desktop.cx, &name, c.key, &offer, script.as_ref()),
                )))
            }
            Program::Found(path) => {
                let missing = match desktop.owner(&path)? {
                    Some(package) => Some((desktop.unmet_depends(&package)?, package)),
                    None => None,
                };
                let Some((missing, package)) = missing.filter(|(m, _)| !m.is_empty()) else {
                    // A command with no finding of its own: what its script
                    // runs is judged.
                    if c.key != DAEMON {
                        scripts.push(Script {
                            session: c.session,
                            index: c.index,
                            block: c.block,
                            evidence: c.evidence,
                            path,
                        });
                    }
                    continue;
                };
                let list = missing.join(", ");
                out.push(Proposal::manual(finding(
                    BarPrograms::ID,
                    Severity::Warning,
                    FixClass::ReportOnly,
                    &[c.session],
                    format!(
                        "The bar block {} runs {path} from {package}, whose dependencies are not all installed: install {list}",
                        c.block
                    ),
                    vec![c.evidence, Evidence::file(&path).with_note(format!("shipped by {package}"))],
                    format!("Install {list}."),
                )));
            }
            Program::Builtin | Program::Unknown => {}
        }
    }
    out.extend(missing_in_scripts(desktop, scripts)?);
    Ok(out)
}

/// The package that ships an i3xrocks block script, by the script's path.
fn i3xrocks_package(path: &str) -> Option<String> {
    let script = path.strip_prefix("/usr/share/i3xrocks/scripts/")?;
    if script.is_empty() || script.contains('/') {
        return None;
    }
    let name = match script {
        "next-workspace-widget" => "next-workspace",
        other => other,
    };
    Some(format!("i3xrocks-{name}"))
}

/// The block script a bare `i3xrocks-<name>` stands for: Regolith's
/// i3xrocks packages are named so, but have no command of that name; their
/// script is `/usr/share/i3xrocks/scripts/<name>`.
fn i3xrocks_script(name: &str) -> Option<String> {
    let block = name.strip_prefix("i3xrocks-")?;
    if block.is_empty() || block.contains('/') {
        return None;
    }
    let script = match block {
        "next-workspace" => "next-workspace-widget",
        other => other,
    };
    Some(format!("/usr/share/i3xrocks/scripts/{script}"))
}

/// On an rpm system, for a bare `i3xrocks-<name>`: its block script and
/// the installed package that has it, when the script is there to run.
fn installed_script(
    desktop: &mut Desktop<'_>,
    name: &str,
) -> Result<Option<(String, String)>, CheckError> {
    if Packager::of(&desktop.cx.fs).0 != PackageSystem::Rpm {
        return Ok(None);
    }
    let Some(script) = i3xrocks_script(name) else {
        return Ok(None);
    };
    if !matches!(
        program::resolve(&desktop.cx.fs, &script, None)?,
        Program::Found(_)
    ) {
        return Ok(None);
    }
    Ok(desktop.owner(&script)?.map(|package| (script, package)))
}

/// The advice for a program that is not there. On an rpm system, a block
/// script of a Regolith i3xrocks package names the package when the
/// enabled Regolith repositories offer it, and says how to check when the
/// doctor cannot know. A bare `i3xrocks-<name>` is that package's name,
/// not a command: the advice points to the script, which `installed`
/// gives with its package when an installed package has it.
fn missing_advice(
    cx: &Context,
    name: &str,
    key: &str,
    offer: &OnceCell<Offer>,
    installed: Option<&(String, String)>,
) -> String {
    let generic = format!("Install the package that provides {name}, or change the block's {key}.");
    if Packager::of(&cx.fs).0 != PackageSystem::Rpm {
        return generic;
    }
    if let Some((script, package)) = installed {
        return format!(
            "{name} is no command: {package}, which is installed, has the block's script at {script}; make that the block's {key}."
        );
    }
    let (package, then) = match (i3xrocks_package(name), i3xrocks_script(name)) {
        (Some(package), _) => (package, String::new()),
        (None, Some(script)) => (
            name.to_owned(),
            format!(" and make {script} the block's {key}"),
        ),
        (None, None) => return generic,
    };
    match offer.get_or_init(|| Offer::read(cx)).offers(&package) {
        Offered::Yes if then.is_empty() => {
            format!("Install it with `sudo dnf install {package}`, or change the block's {key}.")
        }
        Offered::Yes => format!(
            "{name} is no command: install the package with `sudo dnf install {package}`{then}."
        ),
        Offered::No => format!(
            "The enabled Regolith repositories have no {package}: change the block's {key}."
        ),
        Offered::Unknown => format!(
            "If `dnf list {package}` finds the package, install it with `sudo dnf install {package}`{then}; otherwise change the block's {key}."
        ),
    }
}

/// Replaces the block variables i3xrocks and i3status-rs set.
pub(crate) fn substitute(command: &str, name: &str, instance: &str) -> String {
    command
        .replace("${BLOCK_NAME}", name)
        .replace("$BLOCK_NAME", name)
        .replace("${BLOCK_INSTANCE}", instance)
        .replace("$BLOCK_INSTANCE", instance)
}

/// Whether the bar can run a Rofication block's guard. Resolve the common
/// command lookup guard without executing the user's command.
pub(crate) fn guard_allows(
    fs: &doctor_core::RootFs,
    command: &str,
    instance: &str,
    path: Option<&[String]>,
    home: Option<&str>,
) -> Result<bool, CheckError> {
    let command = substitute(command, "rofication", instance);
    let words = program::split_words(&command);
    match words.as_slice() {
        [command, flag, name] if command == "command" && flag == "-v" => {
            use doctor_core::session::programs;
            Ok(program::is_builtin(name) || programs::resolve(fs, name, path)?.may_exist())
        }
        [name] if name == "false" || name == "/bin/false" || name == "/usr/bin/false" => Ok(false),
        _ => Ok(!matches!(
            program::resolve(fs, &command, home)?,
            Program::Missing(_)
        )),
    }
}

#[cfg(test)]
mod tests {
    use doctor_core::testutil::TempTree;
    use doctor_core::{Check, RootFs};

    use super::*;
    use crate::offer::tests::fedora_with_copr;

    #[test]
    fn sway_daemon_is_checked_for_presence_and_covered_by_its_guard() {
        use std::os::unix::fs::PermissionsExt;

        let tree = TempTree::new();
        let path = "/etc/regolith/i3status-rust/config.toml";
        let daemon = "/usr/bin/rofication-daemon";
        let unguarded = "[[block]]\nblock = 'rofication'\n";
        tree.file(
            "/usr/share/wayland-sessions/regolith-wayland.desktop",
            "[Desktop Entry]\nName=Regolith on Wayland\n",
        )
        .file(path, unguarded);
        let cx = Context::new(RootFs::new(tree.root()).unwrap());
        let findings = || BarPrograms.fixes(&cx).unwrap();

        let missing = findings();
        assert_eq!(missing.len(), 1);
        assert_eq!(missing[0].finding.id, BarPrograms::ID);
        assert_eq!(missing[0].finding.severity, Severity::Error);
        assert_eq!(missing[0].finding.sessions, [Session::Sway]);
        assert_eq!(
            missing[0].finding.evidence,
            [Evidence::file(path)
                .at_line(1)
                .with_note("the block rofication (number 1)")]
        );
        assert!(
            missing[0]
                .finding
                .message
                .contains("Failed to connect to socket")
        );

        tree.file(
            path,
            format!("{unguarded}if_command = 'command -v rofication-daemon'\n"),
        );
        assert!(findings().is_empty());

        tree.file(path, unguarded)
            .file(daemon, "#!/bin/sh\nmissing-helper\n");
        std::fs::set_permissions(tree.path(daemon), std::fs::Permissions::from_mode(0o755))
            .unwrap();
        assert!(findings().is_empty());
    }

    #[test]
    fn i3xrocks_scripts_name_their_package() {
        assert_eq!(
            i3xrocks_package("/usr/share/i3xrocks/scripts/bluetooth").as_deref(),
            Some("i3xrocks-bluetooth")
        );
        assert_eq!(
            i3xrocks_package("/usr/share/i3xrocks/scripts/next-workspace-widget").as_deref(),
            Some("i3xrocks-next-workspace")
        );
        assert_eq!(i3xrocks_package("i3xrocks-date"), None);
        assert_eq!(i3xrocks_package("/usr/share/i3xrocks/scripts/"), None);
        assert_eq!(i3xrocks_package("/home/u/bin/x"), None);
    }

    #[test]
    fn bare_package_names_stand_for_their_script() {
        assert_eq!(
            i3xrocks_script("i3xrocks-time").as_deref(),
            Some("/usr/share/i3xrocks/scripts/time")
        );
        assert_eq!(
            i3xrocks_script("i3xrocks-next-workspace").as_deref(),
            Some("/usr/share/i3xrocks/scripts/next-workspace-widget")
        );
        assert_eq!(i3xrocks_script("i3xrocks-"), None);
        assert_eq!(i3xrocks_script("i3xrocks-a/b"), None);
        assert_eq!(i3xrocks_script("i3xrocks"), None);
        assert_eq!(i3xrocks_script("/usr/share/i3xrocks/scripts/time"), None);
    }

    #[test]
    fn bare_package_names_get_the_script_on_rpm() {
        let advice = |tree: &TempTree, name: &str, installed: Option<(&str, &str)>| {
            let cx = Context::new(RootFs::new(tree.root()).unwrap());
            let installed = installed.map(|(s, p)| (s.to_owned(), p.to_owned()));
            missing_advice(&cx, name, "command", &OnceCell::new(), installed.as_ref())
        };
        let script = "/usr/share/i3xrocks/scripts/time";
        let offered = TempTree::new();
        fedora_with_copr(&offered, Some(&["i3xrocks-time"]));
        assert_eq!(
            advice(&offered, "i3xrocks-time", Some((script, "i3xrocks-time"))),
            "i3xrocks-time is no command: i3xrocks-time, which is installed, has the block's script at /usr/share/i3xrocks/scripts/time; make that the block's command."
        );
        assert_eq!(
            advice(&offered, "i3xrocks-time", None),
            "i3xrocks-time is no command: install the package with `sudo dnf install i3xrocks-time` and make /usr/share/i3xrocks/scripts/time the block's command."
        );
        assert_eq!(
            advice(&offered, "i3xrocks-date", None),
            "The enabled Regolith repositories have no i3xrocks-date: change the block's command."
        );
        // A script path keeps its advice.
        assert_eq!(
            advice(&offered, script, None),
            "Install it with `sudo dnf install i3xrocks-time`, or change the block's command."
        );
        // dpkg: as before, whatever is installed.
        let debian = TempTree::new();
        debian.file("/etc/os-release", "ID=ubuntu\n");
        assert_eq!(
            advice(&debian, "i3xrocks-time", Some((script, "i3xrocks-time"))),
            "Install the package that provides i3xrocks-time, or change the block's command."
        );
    }

    #[test]
    fn missing_scripts_get_package_aware_advice_on_rpm() {
        let advice = |tree: &TempTree, name: &str| {
            let cx = Context::new(RootFs::new(tree.root()).unwrap());
            missing_advice(&cx, name, "command", &OnceCell::new(), None)
        };
        let script = "/usr/share/i3xrocks/scripts/bluetooth";
        let offered = TempTree::new();
        fedora_with_copr(&offered, Some(&["i3xrocks-bluetooth"]));
        assert_eq!(
            advice(&offered, script),
            "Install it with `sudo dnf install i3xrocks-bluetooth`, or change the block's command."
        );
        assert_eq!(
            advice(&offered, "/usr/share/i3xrocks/scripts/date"),
            "The enabled Regolith repositories have no i3xrocks-date: change the block's command."
        );
        let uncached = TempTree::new();
        fedora_with_copr(&uncached, None);
        assert!(
            advice(&uncached, script)
                .starts_with("If `dnf list i3xrocks-bluetooth` finds the package")
        );
        // Not a block script, or a dpkg system: the advice as before.
        let generic = "Install the package that provides /home/u/x, or change the block's command.";
        assert_eq!(advice(&offered, "/home/u/x"), generic);
        let debian = TempTree::new();
        debian.file(
            "/etc/os-release",
            "ID=ubuntu
",
        );
        assert_eq!(
            advice(&debian, script),
            format!("Install the package that provides {script}, or change the block's command.")
        );
    }
}
