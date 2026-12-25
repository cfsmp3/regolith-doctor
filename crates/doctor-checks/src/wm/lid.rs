//! PWR-001: the lid switch, under sway.
//!
//! Two cases: a user binding of the lid switch that overwrites one of the
//! clamshell partial's, and, with regolith-powerd holding logind's lid
//! inhibitor, a lid-close binding in force that does not suspend (or none
//! at all).

use doctor_core::fix::Proposal;
use doctor_core::wm::bind::BindKind;
use doctor_core::wm::{Binding, Config, Role, Wm};
use doctor_core::{Context, Evidence, Finding, FixClass, Session, Severity};

use super::{Facts, LidSwitch, comment_out, is_home, line_evidence, proposal};

/// The package shipping the clamshell partial.
const CLAMSHELL_PACKAGE: &str = "regolith-sway-clamshell";

/// The clamshell partial's name.
const CLAMSHELL_PARTIAL: &str = "96_clamshell";

/// The power daemon holding logind's lid inhibitor.
const POWERD: &str = "regolith-powerd";

/// Words of a command that suspends.
const SUSPEND_WORDS: [&str; 4] = [
    "suspend",
    "hibernate",
    "hybrid-sleep",
    "suspend-then-hibernate",
];

/// Built-in panel names that differ between machines.
const PANEL_PREFIXES: [&str; 3] = ["eDP-", "LVDS-", "DSI-"];

/// Whether a connector name has a built-in panel prefix.
pub(crate) fn built_in_panel(name: &str) -> bool {
    PANEL_PREFIXES.iter().any(|prefix| name.starts_with(prefix))
}

/// Whether a lid-close command suspends or hands the lid to the
/// clamshell script.
fn suspends(command: &str) -> bool {
    command.contains(CLAMSHELL_PACKAGE)
        || command
            .split(|c: char| !(c.is_ascii_alphanumeric() || c == '-'))
            .any(|word| SUSPEND_WORDS.contains(&word))
}

/// The hard-coded panel outputs a command names, such as `eDP-1`.
fn panels(command: &str) -> Vec<&str> {
    let mut found: Vec<&str> = Vec::new();
    for word in command.split(|c: char| c.is_whitespace() || matches!(c, '"' | '\'' | ';' | ',')) {
        let panel = PANEL_PREFIXES.iter().any(|prefix| {
            word.strip_prefix(prefix)
                .is_some_and(|n| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()))
        });
        if panel && !found.contains(&word) {
            found.push(word);
        }
    }
    found
}

/// The message's note about hard-coded panels.
fn panel_note(command: &str) -> String {
    let found = panels(command);
    if found.is_empty() {
        return String::new();
    }
    format!(
        "; the command names the output {} by hand, a name that differs between machines",
        found.join(", ")
    )
}

/// Whether a binding is one of the lid switch.
fn is_lid(binding: &Binding) -> bool {
    binding.kind == BindKind::Bindswitch && binding.key.starts_with("lid:")
}

/// The bindings of the loaded clamshell partial of an installed
/// regolith-sway-clamshell, as indices.
fn clamshell(config: &Config) -> Vec<usize> {
    (0..config.bindings.len())
        .filter(|&at| {
            let binding = &config.bindings[at];
            let file = &config.files[binding.file];
            binding.kind == BindKind::Bindswitch
                && file.kind == Role::Shipped
                && file.name() == CLAMSHELL_PARTIAL
                && file.package.as_deref() == Some(CLAMSHELL_PACKAGE)
        })
        .collect()
}

pub(super) fn lid_switch(_cx: &Context, facts: &Facts) -> Vec<Proposal> {
    let Some(config) = facts.config(Session::Sway) else {
        return Vec::new();
    };
    let wm = Wm::Sway;
    let mut proposals = Vec::new();
    let shipped = clamshell(config);
    for binding in &config.bindings {
        let file = &config.files[binding.file];
        if !is_lid(binding) || !is_home(config, file) {
            continue;
        }
        let Some(&twin) = shipped
            .iter()
            .find(|&&at| config.bindings[at].same_key(binding, wm))
        else {
            continue;
        };
        let twin = &config.bindings[twin];
        let finding = Finding::new(
            LidSwitch::ID,
            Severity::Warning,
            format!(
                "bindswitch {} at {}:{} replaces the clamshell partial's binding at {}:{}: sway warns about it, and Regolith's clamshell handling of the lid stops{}",
                binding.key,
                binding.origin.path,
                binding.origin.line,
                twin.origin.path,
                twin.origin.line,
                panel_note(&binding.command)
            ),
        )
        .with_sessions(&[Session::Sway])
        .with_evidence(line_evidence(config, binding.file, binding.line))
        .with_evidence(line_evidence(config, twin.file, twin.line))
        .with_fix(
            FixClass::Guided,
            "Comment out the user's bindswitch lid: line and let the clamshell partial handle the lid; tune it with the wm.clamshell.* resources.",
        );
        let edits = facts
            .world
            .in_home(&file.path)
            .then(|| vec![comment_out(file, &file.lines[binding.line])]);
        proposals.push(proposal(finding, edits));
    }
    if facts.world.has_package(POWERD) {
        // The lid-close binding in force: the last default-mode one. A
        // `--locked` binding and a plain one are separate keys, so neither
        // overwrites the other, and the last of either kind is in force.
        let standing = config.bindings.iter().rposition(|binding| {
            binding.key == "lid:on"
                && binding.kind == BindKind::Bindswitch
                && binding.mode == "default"
        });
        let inhibitor = "regolith-powerd holds logind's lid inhibitor, so logind does not suspend either, and the laptop stays awake with the lid closed";
        let finding = match standing.map(|at| &config.bindings[at]) {
            Some(binding) if suspends(&binding.command) => None,
            Some(binding) => Some(
                Finding::new(
                    LidSwitch::ID,
                    Severity::Warning,
                    format!(
                        "the lid-close binding in force, {}:{}, runs `{}`, which neither hands the lid to regolith-sway-clamshell nor suspends; {inhibitor}{}",
                        binding.origin.path,
                        binding.origin.line,
                        binding.command,
                        panel_note(&binding.command)
                    ),
                )
                .with_evidence(line_evidence(config, binding.file, binding.line)),
            ),
            None => Some(
                Finding::new(
                    LidSwitch::ID,
                    Severity::Warning,
                    format!("no binding handles closing the lid; {inhibitor}"),
                )
                .with_evidence(Evidence {
                    note: Some(format!(
                        "the {CLAMSHELL_PARTIAL} partial of {CLAMSHELL_PACKAGE} is not loaded"
                    )),
                    ..Evidence::default()
                }),
            ),
        };
        if let Some(finding) = finding {
            let finding = finding.with_sessions(&[Session::Sway]).with_fix(
                FixClass::ReportOnly,
                "Install regolith-sway-clamshell and set the wm.clamshell.* and wm.lidclose.action.* resources, or bind lid:on to a command that suspends.",
            );
            proposals.push(Proposal::manual(finding));
        }
    }
    proposals
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn suspending_commands_and_panels() {
        assert!(suspends("exec regolith-sway-clamshell LID_CLOSE"));
        assert!(suspends("exec systemctl suspend-then-hibernate"));
        assert!(!suspends("output eDP-1 disable"));
        assert!(!suspends("exec /usr/bin/suspender"));
        assert_eq!(
            panels("output eDP-1 disable; output 'LVDS-2' off"),
            ["eDP-1", "LVDS-2"]
        );
        assert!(panels("output HDMI-A-1 disable").is_empty());
    }
}
