//! Fedora Atomic: Silverblue, Kinoite, Sway Atomic and the other
//! image-based variants, where rpm-ostree, not dnf, changes the packages.
//!
//! On such a system the packages come from an OSTree image, and `/usr` is
//! read-only. rpm-ostree layers packages on top of the image or takes
//! packages of the image out, and the change takes effect at the next
//! boot. dnf5 refuses a transaction there: it offers only `--transient`,
//! a change that is gone after a reboot. dnf commands that only change
//! configuration under `/etc` (`dnf copr`, `dnf config-manager`) or only
//! read (`dnf list`, `dnf repoquery`) still work, because rpm-ostree reads
//! the same repository files, override files included.
//!
//! The checks write their advice for dnf. On an Atomic root,
//! [`Registry::run`](crate::Registry::run) and the fix plan pass every
//! finding and proposal through [`finding`] and [`proposal`], so that
//! every piece of advice that names a dnf command for packages is
//! rewritten in one place: the rpm-ostree command where there is one,
//! otherwise a plain statement that the step works differently there.
//! Every other root keeps its advice unchanged.

use crate::finding::Finding;
use crate::fix::{Command, Proposal, Repair};
use crate::installed::PackageSystem;
use crate::os_release;
use crate::rootfs::{FsError, RootFs};

/// The file rpm-ostree's boot leaves on a booted OSTree system.
pub const OSTREE_BOOTED: &str = "/run/ostree-booted";

/// The os-release `VARIANT_ID`s of Fedora's image-based variants, as
/// fedora-release 44 writes them, and the names Sway Atomic and Budgie
/// Atomic had before Fedora 41 (`sericea`, `onyx`). A copy of such a root
/// has no `/run/ostree-booted`, so the variant tells it.
pub const ATOMIC_VARIANTS: &[&str] = &[
    "silverblue",
    "kinoite",
    "kinoite-mobile",
    "sway-atomic",
    "budgie-atomic",
    "cosmic-atomic",
    "miraclewm-atomic",
    "coreos",
    "iot",
    "sericea",
    "onyx",
];

/// Whether the root is a Fedora Atomic system: an rpm system (see
/// [`PackageSystem::of`]) that was booted from an OSTree image
/// ([`OSTREE_BOOTED`]), or whose os-release `VARIANT_ID` is one of
/// [`ATOMIC_VARIANTS`].
pub fn is_atomic(fs: &RootFs) -> Result<bool, FsError> {
    if PackageSystem::of(fs)? != PackageSystem::Rpm {
        return Ok(false);
    }
    if fs.exists(OSTREE_BOOTED)? {
        return Ok(true);
    }
    Ok(os_release::read(fs)?.is_some_and(|osr| {
        osr.get("VARIANT_ID")
            .is_some_and(|variant| ATOMIC_VARIANTS.contains(&variant))
    }))
}

/// What a dnf command becomes on Fedora Atomic.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Atomic {
    /// This one rpm-ostree command does the same.
    Command(String),
    /// This text, with its own command spans, takes the command's place:
    /// rpm-ostree does the same with one of several commands.
    Text(String),
    /// Nothing does the same; the reason, and what to do instead.
    Instead(String),
}

/// The words of a dnf command that changes packages, after `sudo`, `dnf`
/// (or `dnf5`) and any options before the subcommand: the subcommand and
/// its arguments. `None` for anything else.
fn dnf_words(command: &str) -> Option<(&str, Vec<&str>)> {
    let mut words = command.split_whitespace().peekable();
    if words.peek() == Some(&"sudo") {
        words.next();
    }
    if !matches!(words.next(), Some("dnf" | "dnf5")) {
        return None;
    }
    let sub = words.find(|w| !w.starts_with('-'))?;
    Some((sub, words.collect()))
}

/// The package arguments of a dnf command: its words that are not
/// options.
fn packages(args: &[&str]) -> String {
    args.iter()
        .filter(|a| !a.starts_with('-'))
        .copied()
        .collect::<Vec<_>>()
        .join(" ")
}

/// What a dnf command becomes on Fedora Atomic; `None` when it stays as it
/// is (not dnf, or a dnf command that only reads or edits configuration).
fn translate(command: &str) -> Option<Atomic> {
    let (sub, args) = dnf_words(command)?;
    let names = packages(&args);
    let one = args.iter().filter(|a| !a.starts_with('-')).count() == 1;
    let it = if one { "it" } else { "them" };
    Some(match sub {
        "install" => Atomic::Command(format!("sudo rpm-ostree install {names}")),
        "remove" | "erase" => Atomic::Text(format!(
            "`sudo rpm-ostree uninstall {names}` (or `sudo rpm-ostree override remove {names}` when the image itself has {it})"
        )),
        "upgrade" | "update" => Atomic::Command("sudo rpm-ostree upgrade".to_owned()),
        "reinstall" => Atomic::Instead(
            "rpm-ostree cannot reinstall a package: the image's files under /usr are read-only and come back unchanged with every deployment, and the image keeps its copy of each file under /etc in /usr/etc, to copy back from there"
                .to_owned(),
        ),
        "distro-sync" | "downgrade" | "swap" => Atomic::Instead(format!(
            "rpm-ostree takes a layered package from the repositories that are enabled each time it builds a deployment: switch off the repositories whose build of {it} you do not want, then run `sudo rpm-ostree upgrade`"
        )),
        "mark" => Atomic::Instead(
            "rpm-ostree keeps no install reasons and has no autoremove: a package you layered stays until you uninstall it, so nothing needs marking"
                .to_owned(),
        ),
        "versionlock" => Atomic::Instead(
            "dnf's versionlock does not hold rpm-ostree back, which upgrades the image as a whole; to stay on the deployment you have, pin it with `sudo ostree admin pin 0`"
                .to_owned(),
        ),
        "autoremove" => Atomic::Instead(
            "rpm-ostree has no autoremove: it removes only the packages you uninstall".to_owned(),
        ),
        _ => return None,
    })
}

/// A piece of advice as it reads on Fedora Atomic. Every command span
/// (text between backquotes) that is a dnf command for packages is
/// rewritten: replaced by its rpm-ostree command, followed once by a note
/// that the change takes effect at the next boot; or, when one has no
/// counterpart, the whole advice becomes a statement of why and of what to
/// do instead. Other text is left as it is.
pub fn advice(text: &str) -> String {
    let parts: Vec<&str> = text.split('`').collect();
    let mut out = String::new();
    // Each reason once, with the spans it is the reason for.
    let mut instead: Vec<(Vec<String>, String)> = Vec::new();
    let mut deployment = false;
    for (i, part) in parts.iter().enumerate() {
        // A span is an odd part that a closing backquote ends.
        let span = i % 2 == 1 && i + 1 < parts.len();
        if !span {
            if i % 2 == 1 {
                out.push('`');
            }
            out.push_str(part);
            continue;
        }
        match translate(part) {
            Some(Atomic::Command(command)) => {
                out.push('`');
                out.push_str(&command);
                out.push('`');
                deployment = true;
            }
            Some(Atomic::Text(text)) => {
                out.push_str(&text);
                deployment = true;
            }
            Some(Atomic::Instead(reason)) => {
                match instead.iter_mut().find(|(_, r)| *r == reason) {
                    Some((spans, _)) => spans.push(format!("`{part}`")),
                    None => instead.push((vec![format!("`{part}`")], reason)),
                }
                out.push('`');
                out.push_str(part);
                out.push('`');
            }
            None => {
                out.push('`');
                out.push_str(part);
                out.push('`');
            }
        }
    }
    if !instead.is_empty() {
        let sentences: Vec<String> = instead
            .iter()
            .map(|(spans, reason)| {
                let verb = if spans.len() == 1 { "does" } else { "do" };
                format!(
                    "{} {verb} not work there, and {reason}",
                    spans.join(" and ")
                )
            })
            .collect();
        return format!(
            "On Fedora Atomic, dnf cannot change the image's packages: {}.",
            sentences.join("; ")
        );
    }
    if deployment {
        let out = out.trim_end();
        let stop = if out.ends_with(['.', '!', '?']) {
            ""
        } else {
            "."
        };
        return format!("{out}{stop} rpm-ostree applies the change at the next boot.");
    }
    out
}

/// A command repair as it is on Fedora Atomic: the rpm-ostree command
/// (its undo too, when that is a single command), unchanged when it is not
/// a dnf command for packages, or `None` when no single command does the
/// same.
fn command(command: Command) -> Option<Command> {
    match translate(&command.command) {
        None => Some(command),
        Some(Atomic::Command(atomic)) => Some(Command {
            command: atomic,
            undo: command.undo.and_then(|undo| match translate(&undo) {
                None => Some(undo),
                Some(Atomic::Command(atomic)) => Some(atomic),
                Some(_) => None,
            }),
        }),
        Some(_) => None,
    }
}

/// A finding as it reads on Fedora Atomic: its fix summaries rewritten
/// (see [`advice`]).
pub fn finding(mut finding: Finding) -> Finding {
    for fix in &mut finding.fixes {
        fix.summary = advice(&fix.summary);
    }
    finding
}

/// A proposal as it is on Fedora Atomic: its finding rewritten (see
/// [`finding`]) and a dnf command repair replaced by the rpm-ostree one,
/// or left to the user when no single command does the same.
pub fn proposal(proposal: Proposal) -> Proposal {
    let repair = match proposal.repair {
        Repair::Command(c) => command(c).map_or(Repair::None, Repair::Command),
        other => other,
    };
    Proposal {
        finding: finding(proposal.finding),
        repair,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::finding::{FixClass, Severity};
    use crate::id::{Area, CheckId};
    use crate::testutil::TempTree;

    fn atomic(files: &[(&str, &str)]) -> bool {
        let tree = TempTree::new();
        for (path, text) in files {
            tree.file(path, text);
        }
        is_atomic(&RootFs::new(tree.root()).unwrap()).unwrap()
    }

    #[test]
    fn atomic_systems_are_told_by_the_boot_file_or_the_variant() {
        let fedora = ("/etc/os-release", "ID=fedora\nVERSION_ID=44\n");
        let booted = (OSTREE_BOOTED, "");
        assert!(atomic(&[fedora, booted]));
        assert!(atomic(&[(
            "/etc/os-release",
            "ID=fedora\nVERSION_ID=44\nVARIANT=\"Silverblue\"\nVARIANT_ID=silverblue\n"
        )]));
        assert!(atomic(&[(
            "/usr/lib/os-release",
            "ID=fedora\nVARIANT_ID=sway-atomic\n"
        )]));
        assert!(atomic(&[
            ("/etc/os-release", "ID=bazzite\nID_LIKE=\"fedora\"\n"),
            booted
        ]));
        // Fedora Workstation, a toolbox, a container image: dnf works.
        assert!(!atomic(&[fedora]));
        for variant in ["workstation", "toolbx", "container", "sway", "i3"] {
            let text = format!("ID=fedora\nVARIANT_ID={variant}\n");
            assert!(!atomic(&[("/etc/os-release", &text)]), "{variant}");
        }
        // Not an rpm system, whatever marks it.
        assert!(!atomic(&[("/etc/os-release", "ID=ubuntu\n"), booted]));
        assert!(!atomic(&[(
            "/etc/os-release",
            "ID=debian\nVARIANT_ID=silverblue\n"
        )]));
        assert!(!atomic(&[]));
    }

    #[test]
    fn package_commands_are_translated_and_the_others_kept() {
        let command = |c: &str| translate(c);
        assert_eq!(
            command("sudo dnf install regolith-look-nord mate-polkit"),
            Some(Atomic::Command(
                "sudo rpm-ostree install regolith-look-nord mate-polkit".into()
            ))
        );
        assert_eq!(
            command("dnf5 -y install x"),
            Some(Atomic::Command("sudo rpm-ostree install x".into()))
        );
        assert_eq!(
            command("sudo dnf upgrade regolith-inputd"),
            Some(Atomic::Command("sudo rpm-ostree upgrade".into()))
        );
        assert_eq!(
            command("sudo dnf remove dunst"),
            Some(Atomic::Text(
                "`sudo rpm-ostree uninstall dunst` (or `sudo rpm-ostree override remove dunst` when the image itself has it)".into()
            ))
        );
        for instead in [
            "sudo dnf reinstall regolith-wm-config",
            "sudo dnf mark user regolith-desktop",
            "sudo dnf versionlock delete regolith-wm-config",
            "sudo dnf distro-sync --from-repo=x a b",
            "sudo dnf autoremove",
        ] {
            assert!(
                matches!(command(instead), Some(Atomic::Instead(_))),
                "{instead}"
            );
        }
        for kept in [
            "sudo dnf copr enable @regolith/regolith-unstable",
            "sudo dnf config-manager setopt 'id.enabled=1'",
            "dnf list i3xrocks-time",
            "sudo apt install x",
            "regolith-look set nord",
            "dnf",
            "sudo",
            "",
        ] {
            assert_eq!(command(kept), None, "{kept}");
        }
    }

    #[test]
    fn advice_is_rewritten_span_by_span() {
        assert_eq!(
            advice(
                "Install it with `sudo dnf install i3xrocks-bluetooth`, or change the block's command."
            ),
            "Install it with `sudo rpm-ostree install i3xrocks-bluetooth`, or change the block's command. rpm-ostree applies the change at the next boot."
        );
        assert_eq!(
            advice(
                "If `dnf list x` finds the package, install it with `sudo dnf install x`; otherwise change the block's command."
            ),
            "If `dnf list x` finds the package, install it with `sudo rpm-ostree install x`; otherwise change the block's command. rpm-ostree applies the change at the next boot."
        );
        assert_eq!(
            advice(
                "Upgrade regolith-inputd to 0.6.1 or later (`sudo dnf upgrade regolith-inputd`); see https://x"
            ),
            "Upgrade regolith-inputd to 0.6.1 or later (`sudo rpm-ostree upgrade`); see https://x. rpm-ostree applies the change at the next boot."
        );
        assert_eq!(
            advice(
                "Mark regolith-desktop as installed by you: run `sudo dnf mark user regolith-desktop`; `sudo dnf mark dependency regolith-desktop` undoes it."
            ),
            "On Fedora Atomic, dnf cannot change the image's packages: `sudo dnf mark user regolith-desktop` and `sudo dnf mark dependency regolith-desktop` do not work there, and rpm-ostree keeps no install reasons and has no autoremove: a package you layered stays until you uninstall it, so nothing needs marking."
        );
        assert!(
            advice("Restore it with `sudo dnf reinstall regolith-wm-config`.")
                .starts_with("On Fedora Atomic, dnf cannot change the image's packages: `sudo dnf reinstall regolith-wm-config` does not work there, and rpm-ostree cannot reinstall a package:")
        );
        // Configuration commands, queries and plain text stay.
        for kept in [
            "Run `sudo dnf config-manager setopt 'x.enabled=1'`; `sudo dnf config-manager unsetopt x.enabled` undoes it.",
            "Enable the Regolith COPR repository, for example `sudo dnf copr enable @regolith/regolith-unstable`.",
            "Point gpgkey at https://example/pubkey.gpg.",
            "An unclosed `sudo dnf install x",
            "",
        ] {
            assert_eq!(advice(kept), kept);
        }
    }

    #[test]
    fn proposals_get_the_rpm_ostree_command_or_none() {
        let finding = |fix: &str| {
            Finding::new(CheckId::new(Area::Pkg, 2), Severity::Error, "m")
                .with_fix(FixClass::Guided, fix)
        };
        let with = |c: &str, undo: Option<&str>| Proposal {
            finding: finding(&format!("Run `{c}`.")),
            repair: Repair::Command(Command {
                command: c.to_owned(),
                undo: undo.map(str::to_owned),
            }),
        };
        let install = proposal(with(
            "sudo dnf install jetbrains-mono-fonts",
            Some("sudo dnf remove jetbrains-mono-fonts"),
        ));
        assert_eq!(
            install.repair,
            Repair::Command(Command {
                command: "sudo rpm-ostree install jetbrains-mono-fonts".into(),
                undo: None,
            })
        );
        assert_eq!(
            install.finding.fixes[0].summary,
            "Run `sudo rpm-ostree install jetbrains-mono-fonts`. rpm-ostree applies the change at the next boot."
        );
        let mark = proposal(with(
            "sudo dnf mark user regolith-desktop",
            Some("sudo dnf mark dependency regolith-desktop"),
        ));
        assert_eq!(mark.repair, Repair::None);
        let config = with(
            "sudo dnf config-manager setopt x.enabled=1",
            Some("sudo dnf config-manager unsetopt x.enabled"),
        );
        assert_eq!(proposal(config.clone()), config);
        let upgrade = proposal(with(
            "sudo dnf upgrade x",
            Some("sudo dnf versionlock add x"),
        ));
        assert_eq!(
            upgrade.repair,
            Repair::Command(Command {
                command: "sudo rpm-ostree upgrade".into(),
                undo: None,
            })
        );
        let kept = proposal(with("regolith-look refresh", Some("x")));
        assert!(
            matches!(kept.repair, Repair::Command(Command { ref command, .. }) if command == "regolith-look refresh")
        );
        let manual = Proposal::manual(finding("Nothing to run."));
        assert_eq!(proposal(manual.clone()), manual);
    }
}
