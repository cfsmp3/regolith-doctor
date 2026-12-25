//! End-session diagnostics based on the session's effective on-disk inputs.

mod command;
mod model;

use doctor_core::fix::Proposal;
use doctor_core::registry::CheckRun;
use doctor_core::{
    Area, Check, CheckError, CheckId, CheckInfo, Context, Evidence, Finding, FixClass, Judged,
    Session, Severity,
};

use crate::desktop::finding;

use command::{Action, Program};
use model::{DIALOG_KEY, Dialog, EndSession, POST, Script, SourceKind};

const BOTH: &[Session] = &[Session::I3, Session::Sway];
const SWAY: &[Session] = &[Session::Sway];

struct ExitCheck {
    number: u16,
    title: &'static str,
    sessions: &'static [Session],
    evaluate: fn(&EndSession) -> Vec<Finding>,
}

impl Check for ExitCheck {
    fn info(&self) -> CheckInfo {
        CheckInfo {
            id: CheckId::new(Area::Exit, self.number),
            title: self.title,
            sessions: self.sessions,
            fix_class: FixClass::ReportOnly,
        }
    }

    fn run(&self, cx: &Context) -> Result<Vec<Finding>, CheckError> {
        Ok((self.evaluate)(&EndSession::load(cx)?))
    }

    fn judge_in(&self, cx: &Context, run: &mut CheckRun) -> Result<Judged, CheckError> {
        Ok(Judged {
            findings: (self.evaluate)(run.model(|| EndSession::load(cx))?),
            unjudged: Vec::new(),
        })
    }

    fn fixes_in(&self, cx: &Context, run: &mut CheckRun) -> Result<Vec<Proposal>, CheckError> {
        Ok((self.evaluate)(run.model(|| EndSession::load(cx))?)
            .into_iter()
            .map(Proposal::manual)
            .collect())
    }

    fn keeps_order(&self) -> bool {
        self.number == 1
    }
}

pub(crate) fn checks() -> Vec<Box<dyn Check>> {
    [
        ExitCheck {
            number: 1,
            title: "An end-session request has no dialog to confirm it",
            sessions: BOTH,
            evaluate: missing_dialog,
        },
        ExitCheck {
            number: 2,
            title: "A sway session action uses an undefined prompt",
            sessions: SWAY,
            evaluate: undefined_prompt,
        },
        ExitCheck {
            number: 3,
            title: "The window manager's exit restarts or ends the session",
            sessions: BOTH,
            evaluate: exits_wm,
        },
        ExitCheck {
            number: 4,
            title: "Session actions bypass the session or confirm twice",
            sessions: BOTH,
            evaluate: bypass,
        },
        ExitCheck {
            number: 5,
            title: "A post-logout script may not work",
            sessions: BOTH,
            evaluate: post_logout,
        },
    ]
    .into_iter()
    .map(|check| Box::new(check) as Box<dyn Check>)
    .collect()
}

fn report(
    number: u16,
    severity: Severity,
    session: Session,
    message: String,
    evidence: Vec<Evidence>,
    advice: &str,
) -> Finding {
    finding(
        CheckId::new(Area::Exit, number),
        severity,
        FixClass::ReportOnly,
        &[session],
        message,
        evidence,
        advice,
    )
}

fn missing_dialog(model: &EndSession) -> Vec<Finding> {
    let mut findings = Vec::new();
    for facts in &model.sessions {
        let Dialog::Missing(dialog) = &facts.dialog else {
            continue;
        };
        let session = facts.session;
        let ipc = facts
            .ipc_entries
            .iter()
            .chain(&facts.accelerators)
            .filter(|prompt| prompt.defined)
            .map(|prompt| &prompt.source);
        for source in facts
            .bindings
            .iter()
            .chain(&facts.desktop_requests)
            .chain(ipc)
        {
            if let Some(request) = source.command.requests().find(|request| request.prompts()) {
                findings.push(dialog_finding(
                    session,
                    &source.label,
                    request.action,
                    source.evidence.clone(),
                    dialog,
                ));
            }
        }
        for (name, evidence) in &model.requesters {
            findings.push(dialog_finding(
                session,
                name,
                Action::Reboot,
                vec![evidence.clone()],
                dialog,
            ));
        }
    }
    findings
}

fn dialog_finding(
    session: Session,
    source: &str,
    action: Action,
    mut evidence: Vec<Evidence>,
    dialog: &Evidence,
) -> Finding {
    evidence.push(dialog.clone());
    let (reason, remedy) = if session == Session::I3 {
        (
            format!("requests are refused immediately when {DIALOG_KEY} is off"),
            "Set org.gnome.gnome-flashback end-session-dialog to true in the user's dconf store.",
        )
    } else {
        let effect = if action == Action::Logout {
            "Logout appears to do nothing"
        } else {
            "The request blocks"
        };
        (
            format!(
                "{effect}. The session refuses registrations for new programs. A later reboot, power-off or nonprompting logout performs the pending action without asking"
            ),
            "Restore the regolith-powerd unit or update to a build that serves the end-session dialog.",
        )
    };
    report(
        1,
        Severity::Error,
        session,
        format!(
            "In {session}, {source} requests {} without an answering end-session dialog. {reason}.",
            action.name()
        ),
        evidence,
        remedy,
    )
}

fn undefined_prompt(model: &EndSession) -> Vec<Finding> {
    let mut findings = Vec::new();
    for session in &model.sessions {
        for prompt in session
            .ipc_entries
            .iter()
            .chain(&session.accelerators)
            .filter(|prompt| prompt.reports_undefined && !prompt.defined)
        {
            let mut evidence = prompt.source.evidence.clone();
            let cause = match &session.prompt_cause {
                Some((cause, origin)) => {
                    evidence.push(origin.clone());
                    cause
                }
                None => "no definition is in force",
            };
            findings.push(report(2, Severity::Error, session.session,
                format!("In sway, {} does nothing because {} is undefined ({cause}). Sway passes it to the shell unchanged.",
                    prompt.source.label, prompt.action.variable()),
                evidence,
                "Restore the session keybindings partial or define the prompt variable in the active sway configuration."));
        }
    }
    findings
}

fn exits_wm(model: &EndSession) -> Vec<Finding> {
    let mut findings = Vec::new();
    for facts in &model.sessions {
        let session = facts.session;
        if session == Session::Sway && (model.builtin || facts.exit_marker.is_none()) {
            continue;
        }
        let (outcome, remedy) = if facts.exit_marker.is_some() {
            (
                "ends the session immediately without asking applications to save their work",
                "Use Regolith's logout key and the wm.program.logout resource for a logout that asks for confirmation.",
            )
        } else {
            (
                "restarts i3 in place. Programs i3 started directly are stopped; programs in their own systemd-run --user --scope survive",
                "Use Regolith's logout key to end the session.",
            )
        };
        for source in facts
            .user_sources()
            .filter(|source| source.command.exits_wm())
        {
            let mut evidence = source.evidence.clone();
            evidence.push(
                facts
                    .exit_marker
                    .clone()
                    .unwrap_or_else(|| Evidence::file(&facts.main_unit)),
            );
            findings.push(report(
                3,
                Severity::Warning,
                session,
                format!(
                    "In {session}, the window manager exit in {} {outcome}.",
                    source.label
                ),
                evidence,
                remedy,
            ));
        }
    }
    findings
}

fn bypass(model: &EndSession) -> Vec<Finding> {
    let mut findings = Vec::new();
    for facts in &model.sessions {
        let session = facts.session;
        for source in facts.user_sources() {
            if let Some(program) = source.command.bypass() {
                findings.push(report(4, Severity::Info, session,
                    format!("In {session}, {} runs {} directly. It asks for no confirmation and gives applications no chance to save work. Recent logind versions can reject it when an application holds a logout inhibitor.",
                        source.label, program.name),
                    source.evidence.clone(), "Use Regolith's session-action shortcuts to ask first."));
            }
            if session == Session::I3
                && matches!(&source.kind, SourceKind::Resource(name) if name == "wm.program.logout")
                && source.command.old_sway_logout()
            {
                findings.push(report(4, Severity::Warning, session,
                    "In i3, the old sway wm.program.logout value logs out without asking. The following swaymsg exit fails in X11.".to_owned(),
                    source.evidence.clone(), "Restore the prompting X11 logout value in wm.program.logout."));
            }
            let nagged = if matches!(facts.dialog, Dialog::Answers)
                && matches!(&source.kind, SourceKind::Binding | SourceKind::Resource(_))
            {
                source.command.button_requests().find(|request| {
                    if session == Session::Sway {
                        !request.exempt
                    } else {
                        request.prompts()
                    }
                })
            } else {
                None
            };
            if let Some(request) = nagged {
                let countdown = if session == Session::I3 {
                    " The Flashback dialog acts after a 60-second countdown."
                } else {
                    ""
                };
                findings.push(report(4, Severity::Info, session,
                    format!("In {session}, the nag bar in {} and the {} dialog both ask for confirmation.{countdown}", source.label, request.action.name()),
                    source.evidence.clone(), "Let the session dialog ask once by removing the nag bar."));
            }
        }
    }
    findings
}

fn post_logout(model: &EndSession) -> Vec<Finding> {
    let mut findings = Vec::new();
    let Some(script) = &model.script else {
        return findings;
    };
    for facts in &model.sessions {
        let session = facts.session;
        let Script::Current {
            path,
            interpreter,
            lines,
        } = script
        else {
            let Script::Old(path) = script else {
                unreachable!()
            };
            findings.push(report(
                5,
                Severity::Info,
                session,
                format!("In {session}, Regolith never reads the old post-logout script at {path}."),
                vec![Evidence::file(path).at_line(1)],
                "Move the script to ~/.config/regolith3/logout.",
            ));
            continue;
        };
        if let Some((problem, evidence)) = &facts.post_problem {
            findings.push(report(
                5,
                Severity::Warning,
                session,
                format!("In {session}, {POST} is {problem}; nothing runs the script at logout."),
                vec![Evidence::file(path).at_line(1), evidence.clone()],
                "Restore and enable the post-logout service for this session.",
            ));
        }
        if let Some(program) = interpreter {
            findings.push(report(5, Severity::Warning, session,
                format!("In {session}, the post-logout runner always uses bash, so the interpreter line does not select {program}."),
                vec![Evidence::file(path).at_line(1)], "Write the post-logout script for bash."));
        }
        for (index, programs) in lines.iter().enumerate() {
            let evidence = || vec![Evidence::file(path).at_line(index as u32 + 1)];
            if let Some((program, reason)) = programs
                .iter()
                .find_map(|p| needs_session(p, session).map(|reason| (p, reason)))
            {
                findings.push(report(
                    5,
                    Severity::Warning,
                    session,
                    format!(
                        "In {session}, {} will fail at logout because {reason}.",
                        program.name
                    ),
                    evidence(),
                    "Run this command before ending the session.",
                ));
            }
            if let Some(program) = programs.iter().find(|program| slow(program)) {
                findings.push(report(5, Severity::Info, session,
                    format!("In {session}, {} may not finish before the post-logout runner stops the script after five seconds.", program.name),
                    evidence(), "Move work needing longer than five seconds out of this script."));
            }
        }
    }
    findings
}

fn needs_session(program: &Program, session: Session) -> Option<&'static str> {
    match program.name.as_str() {
        "i3-msg" | "swaymsg" => Some("the window manager has already stopped"),
        "xrdb" | "xset" | "xsetroot" | "xdotool" | "xclip" | "xsel" | "wl-copy" | "wl-paste"
        | "notify-send" | "zenity"
            if session == Session::Sway =>
        {
            Some("the session's display variables are gone")
        }
        _ => None,
    }
}

fn slow(program: &Program) -> bool {
    match program.name.as_str() {
        "sleep" => sleep_seconds(&program.args).is_some_and(|seconds| seconds >= 5.0),
        "rsync" | "rclone" | "scp" | "borg" | "restic" | "unison" => true,
        "git" => matches!(program.verb(), Some("push" | "pull" | "fetch")),
        _ => false,
    }
}

fn sleep_seconds(args: &[String]) -> Option<f64> {
    args.iter().try_fold(0.0, |total, arg| {
        let (number, multiplier) = match arg.as_bytes().last() {
            Some(b's') => (&arg[..arg.len() - 1], 1.0),
            Some(b'm') => (&arg[..arg.len() - 1], 60.0),
            Some(b'h') => (&arg[..arg.len() - 1], 3600.0),
            _ => (arg.as_str(), 1.0),
        };
        let digits =
            |text: &str| !text.is_empty() && text.bytes().all(|byte| byte.is_ascii_digit());
        let decimal = number.split_once('.').map_or_else(
            || digits(number),
            |(whole, fraction)| digits(whole) && digits(fraction),
        );
        if !decimal {
            return None;
        }
        Some(total + multiplier * number.parse::<f64>().ok()?)
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use doctor_core::RootFs;
    use doctor_core::testutil::TempTree;

    #[test]
    fn direct_check_reads_installed_session_and_reports_its_binding() {
        const CONFIG: &str = "/etc/regolith/sway/config";
        let tree = TempTree::new();
        let cx = Context::new(RootFs::new(tree.root()).unwrap());
        let checks = checks();
        let check = checks
            .iter()
            .find(|check| check.info().id == CheckId::new(Area::Exit, 1))
            .unwrap();
        tree.file(CONFIG, "bindsym Mod4+F3 exec gnome-session-quit --logout\n");
        assert!(check.run(&cx).unwrap().is_empty());

        tree.file(
            "/usr/share/wayland-sessions/regolith-wayland.desktop",
            "[Desktop Entry]\nExec=regolith-session-wayland-launch\n",
        );
        let found = check.run(&cx).unwrap();
        assert_eq!(found.len(), 1, "{found:?}");
        assert_eq!(found[0].sessions, [Session::Sway]);
        assert_eq!(found[0].evidence[0], Evidence::file(CONFIG).at_line(1));
    }

    #[test]
    fn sleep_operands_add_across_units() {
        let seconds = |text: &str| {
            sleep_seconds(
                &text
                    .split_whitespace()
                    .map(str::to_owned)
                    .collect::<Vec<_>>(),
            )
        };
        assert_eq!(seconds("1.75s 0.25 3"), Some(5.0));
        assert_eq!(seconds("0.5m 2h"), Some(7230.0));
        assert_eq!(seconds("4.25s"), Some(4.25));
        for text in ["1 $delay", "0.5d", "2e2", "-1", ".5", "2."] {
            assert_eq!(seconds(text), None, "{text}");
        }
    }
}
