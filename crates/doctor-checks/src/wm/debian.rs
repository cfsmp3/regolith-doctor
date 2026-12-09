//! CFG-016: Debian-only commands in the user's configuration on an rpm
//! system.
//!
//! The words come from two places: every line of the user's files the
//! window manager loads (a `set_from_resource` line only while its default
//! is in use), and the effective value of every `wm.program.*` resource a
//! loaded `set_from_resource` line reads, when a file no package ships
//! sets it. A word counts when it is one of `data/fedora.toml`'s Debian
//! commands, a path under `/usr/lib/<multiarch>/` or
//! `/usr/lib/policykit-1-gnome/`, or a `/snap/bin` application, and does
//! not resolve on the system (someone may have installed a stand-in).
//! The check is silent on dpkg systems.

use std::collections::BTreeSet;
use std::path::Path;

use doctor_core::fix::Proposal;
use doctor_core::installed::{self, PackageSystem};
use doctor_core::program::{self, Program};
use doctor_core::wm::{Config, Role, VarKind, Variable};
use doctor_core::xres::session::resolve;
use doctor_core::{Context, Evidence, Finding, FixClass, RootFs, Session, Severity};

use super::{DebianCommands, Facts, is_home, line_evidence};
use crate::data::{self, DebianCommand, Position};

/// Words after which a command starts.
const INTRODUCERS: &[&str] = &[
    "exec",
    "exec_always",
    "--no-startup-id",
    "sudo",
    "pkexec",
    "doas",
    "nohup",
    "env",
    "-e",
    "-x",
    "--",
    "-c",
    "--command",
    "--scope",
];

/// One word of a line, and whether a command may start at it.
#[derive(Debug, PartialEq, Eq)]
struct Word<'a> {
    text: &'a str,
    command: bool,
}

/// The words of a line: split at blanks and `=`, and at shell operators
/// and quotes, after which a command may start.
fn words(line: &str) -> Vec<Word<'_>> {
    // (start, end, whether an operator came right before) of each word.
    let mut spans: Vec<(usize, usize, bool)> = Vec::new();
    let mut after_operator = true;
    let mut start: Option<usize> = None;
    for (at, c) in line.char_indices() {
        let operator = matches!(c, ';' | '&' | '|' | '(' | ')' | '`' | '\'' | '"');
        if c.is_whitespace() || c == '=' || operator {
            if let Some(from) = start.take() {
                spans.push((from, at, after_operator));
                after_operator = false;
            }
            after_operator |= operator;
        } else if start.is_none() {
            start = Some(at);
        }
    }
    if let Some(from) = start {
        spans.push((from, line.len(), after_operator));
    }
    let mut out: Vec<Word<'_>> = Vec::with_capacity(spans.len());
    for (from, to, after) in spans {
        let command = after || out.last().is_some_and(|w| INTRODUCERS.contains(&w.text));
        out.push(Word {
            text: &line[from..to],
            command,
        });
    }
    out
}

/// What a Debian-only word is.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum Debian {
    /// A command of the table.
    Command(&'static DebianCommand),
    /// A helper under `/usr/lib/<multiarch>/` or a Debian package folder of
    /// `/usr/lib`, with its file name.
    Helper(String),
    /// A `/snap/bin` application, with its name.
    Snap(String),
}

/// Whether a `/usr/lib` folder is a Debian multiarch triplet such as
/// `x86_64-linux-gnu` or `arm-linux-gnueabihf`.
fn is_multiarch(folder: &str) -> bool {
    folder.split_once("-linux-gnu").is_some_and(|(cpu, abi)| {
        !cpu.is_empty()
            && cpu
                .bytes()
                .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_')
            && abi.bytes().all(|b| b.is_ascii_lowercase())
    })
}

/// What `word` is, if it is Debian-only; `command` tells whether a command
/// may start at it.
pub(super) fn classify(word: &str, command: bool) -> Option<Debian> {
    if let Some(name) = word.strip_prefix("/snap/bin/") {
        return (!name.is_empty() && !name.contains('/')).then(|| Debian::Snap(name.to_owned()));
    }
    if let Some(rest) = word.strip_prefix("/usr/lib/") {
        let (folder, below) = rest.split_once('/')?;
        if is_multiarch(folder) || folder == "policykit-1-gnome" {
            let name = below.rsplit('/').next().unwrap_or_default();
            return (!name.is_empty()).then(|| Debian::Helper(name.to_owned()));
        }
        return None;
    }
    let name = match word.rsplit_once('/') {
        Some(("/usr/bin" | "/bin" | "/usr/sbin" | "/sbin", name)) => name,
        Some(_) => return None,
        None => word,
    };
    let found = data::fedora().command(name)?;
    (found.position == Position::Any || command).then_some(Debian::Command(found))
}

/// The Debian-only words of a text that do not resolve on the system, in
/// order, each once.
pub(super) fn missing_words(fs: &RootFs, home: Option<&str>, text: &str) -> Vec<(String, Debian)> {
    let mut found: Vec<(String, Debian)> = Vec::new();
    for word in words(text) {
        let Some(kind) = classify(word.text, word.command) else {
            continue;
        };
        if found.iter().any(|(w, _)| w == word.text) {
            continue;
        }
        if matches!(
            program::resolve(fs, word.text, home),
            Ok(Program::Missing(_))
        ) {
            found.push((word.text.to_owned(), kind));
        }
    }
    found
}

/// The shipped declaration's default of a resource key, from either
/// session's configuration.
pub(super) fn shipped_default<'a>(configs: &'a [Config], key: &str) -> Option<&'a str> {
    configs.iter().find_map(|c| {
        c.variables.iter().find_map(|v| {
            let shipped = c.files[v.file].kind == Role::Shipped
                && v.resource.as_ref().is_some_and(|r| r.key == key);
            shipped.then_some(v.default.as_deref()).flatten()
        })
    })
}

/// Whether the first word of a command resolves, or cannot be judged.
pub(super) fn resolves(fs: &RootFs, home: Option<&str>, command: &str) -> bool {
    !matches!(program::resolve(fs, command, home), Ok(Program::Missing(_)))
}

/// Where an installed package has a helper: a file of that name under
/// `/usr/libexec` (first) or a `bin` folder, with its package.
fn installed_helper(fs: &RootFs, name: &str) -> Option<(String, String)> {
    let packages = installed::rpm_packages(fs).ok()??;
    let suffix = format!("/{name}");
    let mut best: Option<(u8, String, String)> = None;
    for package in packages.iter() {
        for file in &package.files {
            if !file.ends_with(&suffix) {
                continue;
            }
            let rank = if file.starts_with("/usr/libexec/") {
                0
            } else if file.starts_with("/usr/bin/") || file.starts_with("/usr/sbin/") {
                1
            } else {
                continue;
            };
            if best.as_ref().is_none_or(|(r, _, _)| rank < *r)
                && program::is_executable(fs, file).unwrap_or(false)
            {
                best = Some((rank, file.clone(), package.name.clone()));
            }
        }
    }
    best.map(|(_, file, package)| (file, package))
}

/// Whether an installed Flatpak, system-wide or the user's, exports the
/// command of application `id`.
fn flatpak_exported(fs: &RootFs, home: Option<&str>, id: &str) -> bool {
    let mut dirs = vec!["/var/lib/flatpak/exports/bin".to_owned()];
    if let Some(home) = home {
        dirs.push(format!(
            "{}/.local/share/flatpak/exports/bin",
            home.trim_end_matches('/')
        ));
    }
    dirs.iter()
        .any(|d| program::is_executable(fs, &format!("{d}/{id}")).unwrap_or(false))
}

/// `sudo dnf install <package>`.
fn install(package: &str) -> String {
    format!("sudo dnf install {package}")
}

/// What a word is, as a noun phrase: it follows "is" in a line's message
/// and stands in apposition to the word in a resource's message.
fn describe(kind: &Debian) -> String {
    match kind {
        Debian::Command(c) => format!("{}, which Fedora does not have", c.what),
        Debian::Helper(_) => "a Debian path that Fedora does not have".to_owned(),
        Debian::Snap(_) => "a Snap application that is not installed".to_owned(),
    }
}

/// For another check that reports a resource whose value names programs:
/// on an rpm system, what CFG-016 would say about each Debian-only program
/// of `value` that does not resolve, as sentences that ask for the Fedora
/// equivalent; `None` on other systems or when there is none.
pub(crate) fn replacement_advice(fs: &RootFs, home: Option<&str>, value: &str) -> Option<String> {
    if !matches!(PackageSystem::of(fs), Ok(PackageSystem::Rpm)) {
        return None;
    }
    let sentences: Vec<String> = missing_words(fs, home, value)
        .into_iter()
        .map(|(word, kind)| {
            format!(
                "Then replace the program with its Fedora equivalent, since `{word}` is {}. {}",
                describe(&kind),
                advice(fs, home, &word, &kind)
            )
        })
        .collect();
    (!sentences.is_empty()).then(|| sentences.join(" "))
}

/// The Fedora advice for a word.
pub(super) fn advice(fs: &RootFs, home: Option<&str>, word: &str, kind: &Debian) -> String {
    match kind {
        Debian::Command(c) => {
            let have = resolves(fs, home, &c.fedora);
            let get = if have || c.package.is_empty() {
                String::new()
            } else {
                format!("install it with `{}` and ", install(&c.package))
            };
            match c.fedora.as_str() {
                "xdg-open" => format!(
                    "Fedora opens pages in the default browser with `xdg-open <URL>`: {get}use it instead of {word}."
                ),
                "dnf" | "rpm" => format!(
                    "Use `{}` instead: Fedora installs packages with dnf and queries them with rpm.",
                    c.fedora
                ),
                fedora => {
                    if get.is_empty() {
                        format!("Use `{fedora}` instead.")
                    } else {
                        format!("Fedora calls it `{fedora}`: {get}use it instead.")
                    }
                }
            }
        }
        Debian::Helper(name) => {
            if let Some((path, package)) = installed_helper(fs, name) {
                return format!("Use {path} instead; {package} has it on this system.");
            }
            match data::fedora().helper(name) {
                Some(helper) => {
                    let get = format!(
                        "install {} with `{}` and use {} instead",
                        helper.package,
                        install(&helper.package),
                        helper.path
                    );
                    match &helper.instead {
                        Some(why) => format!("{why}: {get}."),
                        None => format!("Fedora has the helper at {}: {get}.", helper.path),
                    }
                }
                None => format!(
                    "Fedora keeps such helpers under /usr/libexec: `dnf provides '*/{name}'` names the package that has {name} and where; use that path instead."
                ),
            }
        }
        Debian::Snap(name) => {
            let Some(snap) = data::fedora().snap(name) else {
                return format!(
                    "Install {name} from Fedora's repositories (`dnf search {name}`) or from Flathub (`flatpak search {name}`), and start it from where that puts it."
                );
            };
            if let Some(package) = &snap.package {
                let command = snap
                    .command
                    .clone()
                    .unwrap_or_else(|| format!("/usr/bin/{name}"));
                if resolves(fs, home, &command) {
                    format!("Use {command} instead; it is installed.")
                } else {
                    format!(
                        "Fedora packages it: install it with `{}` and use {command} instead.",
                        install(package)
                    )
                }
            } else if let Some(id) = &snap.flatpak {
                if flatpak_exported(fs, home, id) {
                    format!("Use `flatpak run {id}` instead; the Flatpak is installed.")
                } else {
                    format!(
                        "Fedora does not package it; install the Flatpak with `flatpak install flathub {id}` and use `flatpak run {id}` instead."
                    )
                }
            } else {
                String::new()
            }
        }
    }
}

/// The variable a `set_from_resource` line of `config` defines.
fn resource_line(config: &Config, file: usize, line: usize) -> Option<&Variable> {
    let origin = config.origin(file, line);
    config.variables.iter().find(|v| {
        v.kind == VarKind::SetFromResource && v.file == file && v.origin.line == origin.line
    })
}

pub(super) fn debian_commands(cx: &Context, facts: &Facts) -> Vec<Proposal> {
    if !matches!(PackageSystem::of(&cx.fs), Ok(PackageSystem::Rpm)) {
        return Vec::new();
    }
    let home = cx.home.as_deref().and_then(Path::to_str);
    let mut seen: BTreeSet<(Session, String, u32, String)> = BTreeSet::new();
    let mut findings = Vec::new();
    let mut report = |session: Session,
                      evidence: Evidence,
                      message: &dyn Fn(&str, u32) -> String,
                      word: &str,
                      kind: &Debian,
                      key: Option<&str>| {
        let path = evidence.path.clone().unwrap_or_default();
        let line = evidence.line.unwrap_or_default();
        if !seen.insert((session, path.clone(), line, word.to_owned())) {
            return;
        }
        let mut fix = advice(&cx.fs, home, word, kind);
        if let Some(theirs) = key.and_then(|k| shipped_default(&facts.configs, k)) {
            if resolves(&cx.fs, home, theirs) {
                fix.push_str(&format!(
                    " Or remove the line, so that the shipped default `{theirs}` applies."
                ));
            }
        }
        findings.push(
            Finding::new(DebianCommands::ID, Severity::Warning, message(&path, line))
                .with_sessions(&[session])
                .with_evidence(evidence.with_note(word.to_owned()))
                .with_fix(FixClass::ReportOnly, fix),
        );
    };
    for config in &facts.configs {
        // The user's loaded lines.
        for statement in &config.statements {
            let file = &config.files[statement.file];
            if !is_home(config, file) {
                continue;
            }
            let resource = resource_line(config, statement.file, statement.line);
            let key = match resource.and_then(|v| v.resource.as_ref()) {
                Some(r) if !r.uses_default => continue,
                Some(r) => Some(r.key.as_str()),
                None => None,
            };
            let raw = config.raw(statement.file, statement.line);
            for (word, kind) in missing_words(&cx.fs, home, raw) {
                let what = describe(&kind);
                report(
                    config.session,
                    line_evidence(config, statement.file, statement.line),
                    &|path, line| {
                        format!("`{word}` at {path}:{line} is {what}, so the command fails")
                    },
                    &word,
                    &kind,
                    key,
                );
            }
        }
        // The effective `wm.program.*` values a user file sets.
        let resolved = resolve(&cx.fs, facts.world.home(), config.session);
        for var in &config.variables {
            let Some(resource) = &var.resource else {
                continue;
            };
            if resource.uses_default || !resource.key.starts_with("wm.program.") {
                continue;
            }
            let Some(entry) = resolved.lookup(resource.key.as_bytes()) else {
                continue;
            };
            let definition = &entry.definition;
            if facts.world.owner(&definition.path).is_some() {
                continue;
            }
            for (word, kind) in missing_words(&cx.fs, home, &var.value) {
                let evidence = Evidence::file(definition.path.clone()).at_line(definition.line);
                let what = describe(&kind);
                let key = &resource.key;
                report(
                    config.session,
                    evidence,
                    &|path, line| {
                        format!(
                            "`{key}` at {path}:{line} runs `{word}`, {what}, so the command fails"
                        )
                    },
                    &word,
                    &kind,
                    Some(&resource.key),
                );
            }
        }
    }
    findings.into_iter().map(Proposal::manual).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn kinds(line: &str) -> Vec<(&str, bool)> {
        words(line)
            .into_iter()
            .map(|w| (w.text, w.command))
            .collect()
    }

    #[test]
    fn words_know_where_a_command_starts() {
        assert_eq!(
            kinds("bindsym $mod+u exec x-terminal-emulator -e 'sudo apt update'"),
            [
                ("bindsym", true),
                ("$mod+u", false),
                ("exec", false),
                ("x-terminal-emulator", true),
                ("-e", false),
                ("sudo", true),
                ("apt", true),
                ("update", false),
            ]
        );
        assert_eq!(
            kinds("set $x a; dpkg -l|batcat"),
            [
                ("set", true),
                ("$x", false),
                ("a", false),
                ("dpkg", true),
                ("-l", false),
                ("batcat", true),
            ]
        );
        assert_eq!(
            kinds("TERMINAL=x-terminal-emulator"),
            [("TERMINAL", true), ("x-terminal-emulator", false)]
        );
    }

    #[test]
    fn debian_words_are_recognised() {
        let command = |w: &str, c: bool| match classify(w, c) {
            Some(Debian::Command(found)) => Some(found.fedora.as_str()),
            _ => None,
        };
        assert_eq!(
            command("x-terminal-emulator", false),
            Some("xdg-terminal-exec")
        );
        assert_eq!(
            command("/usr/bin/x-terminal-emulator", false),
            Some("xdg-terminal-exec")
        );
        assert_eq!(command("sensible-browser", false), Some("xdg-open"));
        assert_eq!(command("fdfind", false), Some("fd"));
        assert_eq!(command("apt", true), Some("dnf"));
        assert_eq!(command("apt", false), None);
        assert_eq!(command("dpkg", true), Some("rpm"));
        // dpkg-query is no ordinary word: it counts after `if` too.
        assert_eq!(command("dpkg-query", true), Some("rpm"));
        assert_eq!(command("dpkg-query", false), Some("rpm"));
        assert_eq!(command("/usr/bin/dpkg-query", false), Some("rpm"));
        let found: Vec<&str> = words("if dpkg-query -W regolith-desktop; then")
            .into_iter()
            .filter(|w| classify(w.text, w.command).is_some())
            .map(|w| w.text)
            .collect();
        assert_eq!(found, ["dpkg-query"]);
        assert_eq!(command("/opt/x/x-terminal-emulator", false), None);
        assert_eq!(command("gnome-terminal", true), None);
        assert_eq!(
            classify(
                "/usr/lib/x86_64-linux-gnu/polkit-mate/polkit-mate-authentication-agent-1",
                false
            ),
            Some(Debian::Helper("polkit-mate-authentication-agent-1".into()))
        );
        assert_eq!(
            classify(
                "/usr/lib/policykit-1-gnome/polkit-gnome-authentication-agent-1",
                false
            ),
            Some(Debian::Helper("polkit-gnome-authentication-agent-1".into()))
        );
        assert_eq!(
            classify("/usr/lib/arm-linux-gnueabihf/libexec/kdeconnectd", false),
            Some(Debian::Helper("kdeconnectd".into()))
        );
        assert_eq!(classify("/usr/lib/firefox/firefox", true), None);
        assert_eq!(classify("/usr/lib/x86_64-linux-gnu", true), None);
        assert_eq!(
            classify("/snap/bin/slack", false),
            Some(Debian::Snap("slack".into()))
        );
        assert_eq!(classify("/snap/bin/", false), None);
    }

    #[test]
    fn multiarch_folders() {
        for folder in [
            "x86_64-linux-gnu",
            "aarch64-linux-gnu",
            "arm-linux-gnueabihf",
            "i386-linux-gnu",
        ] {
            assert!(is_multiarch(folder), "{folder}");
        }
        for folder in [
            "-linux-gnu",
            "x86_64-linux-gnu.d",
            "systemd",
            "X86-linux-gnu",
        ] {
            assert!(!is_multiarch(folder), "{folder}");
        }
    }
}
