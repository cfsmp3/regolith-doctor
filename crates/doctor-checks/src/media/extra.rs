use std::collections::HashSet;

use doctor_core::{CheckError, Finding, Session, Severity};

use super::{Facts, finding};
use crate::session::duplicate_autostart::commands;

const DEVMON_ONESHOTS: &[&str] = &[
    "--no-mount",
    "--mount-all",
    "-a",
    "--mount",
    "--unmount",
    "--unmount-all",
    "--unmount-removable",
    "--unmount-recent",
    "--eject",
    "--help",
    "-h",
];

fn mounts(program: &str, arguments: &[String]) -> bool {
    let mut flags = arguments.iter().map(String::as_str);
    match program {
        "udiskie" => !matches!(
            flags.rfind(|word| matches!(*word, "-a" | "--automount" | "-A" | "--no-automount")),
            Some("-A" | "--no-automount"),
        ),
        "devmon" => !flags.any(|word| DEVMON_ONESHOTS.contains(&word)),
        "pcmanfm" => flags.any(|word| matches!(word, "-d" | "--daemon-mode" | "--desktop")),
        _ => false,
    }
}

pub(super) fn check(facts: &Facts, selected: Option<Session>) -> Result<Vec<Finding>, CheckError> {
    let inputs = &facts.inputs;
    let mut findings = Vec::new();
    for session in facts
        .selected(selected)
        .filter(|s| s.warning.is_none() && s.preferences.automount)
    {
        let mut reported = HashSet::new();
        commands(
            inputs,
            &session.model,
            &facts.configs,
            |program, args, evidence| {
                if mounts(program, args) && reported.insert(program.to_owned()) {
                    findings.push(finding(
                        3,
                        program,
                        Severity::Warning,
                        &[session.model.spec.session],
                        format!("{program} automounts alongside the session's own mounter"),
                        [evidence],
                    ));
                }
            },
        )?;
    }
    Ok(findings)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn args(words: &[&str]) -> Vec<String> {
        words.iter().map(|word| (*word).to_owned()).collect()
    }

    #[test]
    fn the_last_udiskie_switch_decides() {
        assert!(mounts("udiskie", &[]));
        assert!(mounts("udiskie", &args(&["--no-automount", "-a"])));
        assert!(mounts("udiskie", &args(&["-A", "--automount"])));
        assert!(!mounts("udiskie", &args(&["-a", "--no-automount"])));
        assert!(!mounts("udiskie", &args(&["--automount", "-A"])));
    }

    #[test]
    fn devmon_actions_and_pcmanfm_daemon_switches() {
        assert!(mounts("devmon", &[]));
        for flag in DEVMON_ONESHOTS {
            assert!(!mounts("devmon", &args(&[flag, "/media/drive"])), "{flag}");
        }
        assert!(!mounts("pcmanfm", &[]));
        for flag in ["-d", "--daemon-mode", "--desktop"] {
            assert!(mounts("pcmanfm", &args(&[flag])), "{flag}");
        }
        assert!(!mounts("nemo-desktop", &args(&["--desktop"])));
    }
}
