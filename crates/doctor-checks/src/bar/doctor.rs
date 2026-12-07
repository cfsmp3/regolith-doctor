//! BAR-006: what the sway bar's own i3status-rs reports about the
//! configuration it is started with.
//!
//! For each sway bar that starts i3status-rs 0.40.0 or newer (see
//! [`super::program`]), once per binary and font, the program is run as
//! `--doctor --doctor-skip-live --noicons --font=<font> <configuration>`
//! on the configuration `bar` shows for sway, and each problem of its
//! report becomes a finding with the diagnosis's first line as message
//! ([`problem_finding`]). A bar whose command reads fragment directories
//! is not run (`--doctor` refuses them), and neither is one whose
//! configuration is missing (BAR-005 says so). A run whose report cannot
//! be read gives nothing.
//!
//! Once the program has checked the configuration, BAR-005's static
//! refusal of it is withdrawn ([`Check::reconcile`]): the program follows
//! the build's compile-time features and accepted keys, which a static
//! reading cannot.

use std::collections::BTreeSet;

use doctor_core::i3status_rs::Outcome;
use doctor_core::i3status_rs::doctor::{self, Diagnosis, Problem};
use doctor_core::spawn::{self, RunError};
use doctor_core::{
    Area, Check, CheckError, CheckId, CheckInfo, Context, Finding, FixClass, Session, Severity,
};

use super::program::{StatusProgram, status_programs};
use super::{BarConfig, launch_evidence};
use crate::desktop::{Desktop, at};

const SWAY: &[Session] = &[Session::Sway];

/// BAR-006: what the sway bar's own status program reports. See
/// `docs/checks/BAR-006.md`.
#[derive(Debug, Clone, Copy, Default)]
pub struct BarDoctor;

impl BarDoctor {
    /// The check's id.
    pub const ID: CheckId = CheckId::new(Area::Bar, 6);
}

impl Check for BarDoctor {
    fn info(&self) -> CheckInfo {
        CheckInfo {
            id: Self::ID,
            title: "The sway bar's own i3status-rs reports problems with its configuration",
            sessions: SWAY,
            fix_class: FixClass::Guided,
        }
    }

    fn needs_programs(&self) -> bool {
        true
    }

    fn run(&self, cx: &Context) -> Result<Vec<Finding>, CheckError> {
        findings(cx, cx.programs_allowed())
    }

    fn reconcile(&self, cx: &Context, findings: &mut Vec<Finding>) {
        let Ok(desktop) = Desktop::load(cx) else {
            return;
        };
        let Some(config) = desktop.sway_bar().ok().and_then(|c| c.path) else {
            return;
        };
        let reports: Vec<Vec<Problem>> = cx
            .runs
            .outputs()
            .iter()
            .filter(|(key, _)| {
                key.get(1).is_some_and(|arg| arg == "--doctor") && key.last() == Some(&config)
            })
            .filter_map(|(_, output)| doctor::read_report(&output.stdout, output.status))
            .collect();
        // The file-level problems (not TOML, unreadable) stay BAR-005's to
        // report.
        let file_problem = reports
            .iter()
            .flatten()
            .any(|p| p.kind() == Diagnosis::File);
        if !reports.is_empty() && !file_problem {
            // BAR-005's errors are its refusal and its missing file; a
            // checked configuration exists.
            findings.retain(|f| !(f.id == BarConfig::ID && f.severity == Severity::Error));
        }
    }
}

/// The findings, when programs may run (`allowed`).
pub(super) fn findings(cx: &Context, allowed: bool) -> Result<Vec<Finding>, CheckError> {
    if !allowed {
        return Ok(Vec::new());
    }
    let desktop = &mut Desktop::load(cx)?;
    if !desktop.installed(Session::Sway) {
        return Ok(Vec::new());
    }
    let programs = status_programs(desktop, true)?;
    if programs.is_empty() {
        return Ok(Vec::new());
    }
    let config = desktop.sway_bar()?;
    let (Outcome::Loaded | Outcome::Refused, Some(config)) = (config.outcome, config.path) else {
        return Ok(Vec::new());
    };
    let cx = desktop.cx;
    let home = desktop.home().map(str::to_owned);
    let mut seen = BTreeSet::new();
    let mut out = Vec::new();
    for program in &programs {
        let Some(path) = &program.path else {
            continue;
        };
        if program.fragments || program.has_doctor() != Some(true) {
            continue;
        }
        if !seen.insert((path.clone(), program.font.clone())) {
            continue;
        }
        let args = doctor::doctor_args(&program.font, &config);
        let mut key = vec![path.clone()];
        key.extend(args.iter().cloned());
        let output = match cx
            .runs
            .once(key, || spawn::i3status_rs(path, &args, home.as_deref()))
        {
            Ok(output) => output,
            Err(RunError::Spawn { .. }) => continue,
            Err(e) => return Err(CheckError::Other(e.to_string())),
        };
        let Some(problems) = doctor::read_report(&output.stdout, output.status) else {
            continue;
        };
        out.extend(
            problems
                .iter()
                .filter_map(|problem| problem_finding(problem, program, &config)),
        );
    }
    Ok(out)
}

/// The finding a problem maps to; `None` for the problems another check
/// reports: the configuration file's own (BAR-005) and a font that is not
/// installed (LOOK-004).
fn problem_finding(problem: &Problem, program: &StatusProgram, config: &str) -> Option<Finding> {
    let binary = program.path.as_deref().unwrap_or(&program.command);
    let (severity, effect) = match problem.kind() {
        Diagnosis::Refused {
            regolith_only: true,
            ..
        } => (
            Severity::Error,
            format!(
                "the configuration relies on regolith_look, a setting only Regolith's build of i3status-rs reads, and {binary}, {}, does not read it; the sway bar shows one error line",
                match &program.package {
                    Some(package) => format!("from the package {package}"),
                    None => "a build no installed package owns".to_owned(),
                }
            ),
        ),
        Diagnosis::Refused {
            feature: Some(feature),
            ..
        } => (
            Severity::Error,
            format!(
                "{binary} lacks the {feature} block, which was compiled out of this build; the sway bar shows one error line"
            ),
        ),
        Diagnosis::Refused { .. } => (
            Severity::Error,
            "i3status-rs turns the configuration down; the sway bar shows one error line and no blocks"
                .to_owned(),
        ),
        Diagnosis::IconSet => (
            Severity::Error,
            "the icon set keeps the bar from loading".to_owned(),
        ),
        Diagnosis::Block => (
            Severity::Warning,
            "the block shows an error in place of its reading".to_owned(),
        ),
        Diagnosis::UndefinedIcons => (
            Severity::Warning,
            "nothing provides these icon names".to_owned(),
        ),
        Diagnosis::NoProvider => (
            Severity::Warning,
            "the bar shows empty boxes where these icons belong".to_owned(),
        ),
        Diagnosis::Substitution => (
            Severity::Info,
            "these icons are drawn through fonts the bar's font list does not name".to_owned(),
        ),
        Diagnosis::File | Diagnosis::MissingFont => return None,
        Diagnosis::Other => (
            Severity::Warning,
            format!("reported by {binary} --doctor"),
        ),
    };
    let finding = Finding::new(BarDoctor::ID, severity, problem.summary())
        .with_evidence(at(config, problem.line(), effect))
        .with_evidence(launch_evidence(program))
        .with_sessions(SWAY);
    Some(match &problem.fix {
        Some(fix) => finding.with_fix(FixClass::Guided, fix.clone()),
        None => finding,
    })
}

#[cfg(test)]
mod tests {
    use doctor_core::RootFs;
    use doctor_core::spawn::Output;
    use doctor_core::testutil::TempTree;

    use super::*;
    use crate::bar::STATUS_CONFIG;
    use crate::bar::program::{DEFAULT_FONT, VersionSource};

    const BINARY: &str = "/usr/bin/i3status-rs";

    fn program(package: Option<&str>) -> StatusProgram {
        StatusProgram {
            bar_path: "/usr/share/regolith/sway/config.d/70_bar_i3status-rs".to_owned(),
            bar_line: 40,
            user: false,
            command: "i3status-rs".to_owned(),
            path: Some(BINARY.to_owned()),
            package: package.map(str::to_owned),
            version: None,
            source: Some(VersionSource::Package),
            fragments: false,
            font: DEFAULT_FONT.to_owned(),
        }
    }

    fn problem(diagnosis: &str, fix: Option<&str>) -> Problem {
        Problem {
            diagnosis: diagnosis.to_owned(),
            fix: fix.map(str::to_owned),
        }
    }

    #[test]
    fn problems_map_to_findings_by_how_they_start() {
        for (diagnosis, severity) in [
            (
                "Configuration does not validate: Failed to deserialize TOML file /c.toml at line 101: unknown block 'cpu_temperature_x'",
                Some(Severity::Error),
            ),
            (
                "Icon set \"awesome9\" not found. Searched:\n   /usr/share/i3status-rust/icons/awesome9.toml",
                Some(Severity::Error),
            ),
            (
                "Block `cpu` cannot be prepared from its configuration: unknown field `intervall`",
                Some(Severity::Warning),
            ),
            (
                "Icon(s) declared by a block but not defined in your icon set or overrides: no_such_icon (load).",
                Some(Severity::Warning),
            ),
            (
                "21 icon glyph(s) have no provider at all († rows above).",
                Some(Severity::Warning),
            ),
            (
                "2 icon glyph(s) will be drawn by fonts outside the bar's font list (red rows above).",
                Some(Severity::Info),
            ),
            ("Something new in a later release", Some(Severity::Warning)),
            ("Configuration is not valid TOML:\nTOML parse error", None),
            ("Cannot read /c.toml: permission denied", None),
            (
                "Font \"FontAwesome\" is in the bar's font list but not installed (fontconfig silently uses \"DejaVu Sans\" in its place).",
                None,
            ),
        ] {
            let found = problem_finding(&problem(diagnosis, None), &program(None), STATUS_CONFIG);
            assert_eq!(found.as_ref().map(|f| f.severity), severity, "{diagnosis}");
            let Some(found) = found else { continue };
            assert_eq!(found.message, diagnosis.lines().next().unwrap());
            assert_eq!(found.evidence[0].path.as_deref(), Some(STATUS_CONFIG));
            assert_eq!(
                found.evidence[1].path.as_deref(),
                Some("/usr/share/regolith/sway/config.d/70_bar_i3status-rs")
            );
            assert!(found.fixes.is_empty());
        }
        // The line the diagnosis names, and the program's own fix advice.
        let found = problem_finding(
            &problem(
                "Configuration does not validate: Failed to deserialize TOML file /c.toml at line 7: unknown field `regolith_look`, expected `theme` or `overrides`",
                Some("Remove the setting.\n   [theme]\n   theme = \"plain\""),
            ),
            &program(Some("i3status-rs")),
            STATUS_CONFIG,
        )
        .unwrap();
        assert_eq!(found.evidence[0].line, Some(7));
        let note = found.evidence[0].note.as_deref().unwrap();
        assert!(
            note.contains("regolith_look")
                && note.contains(BINARY)
                && note.contains("the package i3status-rs"),
            "{note}"
        );
        assert_eq!(found.fixes[0].class, FixClass::Guided);
        assert_eq!(
            found.fixes[0].summary,
            "Remove the setting.\n   [theme]\n   theme = \"plain\""
        );
    }

    fn checked(cx: &Context, report: &str, status: i32) {
        let mut key = vec![BINARY.to_owned()];
        key.extend(doctor::doctor_args(DEFAULT_FONT, STATUS_CONFIG));
        cx.runs
            .once(key, || {
                Ok(Output {
                    status: Some(status),
                    timed_out: false,
                    stdout: report.as_bytes().to_vec(),
                    stderr: Vec::new(),
                    private: std::path::PathBuf::new(),
                })
            })
            .unwrap();
    }

    fn after_reconcile(cx: &Context) -> Vec<(CheckId, Severity)> {
        let mut findings = vec![
            Finding::new(BarConfig::ID, Severity::Error, "refused"),
            Finding::new(BarConfig::ID, Severity::Warning, "two bars"),
            Finding::new(BarDoctor::ID, Severity::Info, "substitution"),
        ];
        BarDoctor.reconcile(cx, &mut findings);
        findings.iter().map(|f| (f.id, f.severity)).collect()
    }

    #[test]
    fn a_checked_configuration_withdraws_the_static_refusal() {
        let tree = TempTree::new();
        tree.file(STATUS_CONFIG, "[[block]]\nblock = \"time\"\n");
        let all = vec![
            (BarConfig::ID, Severity::Error),
            (BarConfig::ID, Severity::Warning),
            (BarDoctor::ID, Severity::Info),
        ];
        let context = || Context::new(RootFs::new(tree.root()).unwrap());
        // No run, or a run whose report does not read: the refusal stays.
        let cx = context();
        assert_eq!(after_reconcile(&cx), all);
        checked(&cx, "Problems (1)\n", 1);
        assert_eq!(after_reconcile(&cx), all);
        // The program checked the file: its verdict stands.
        let cx = context();
        checked(
            &cx,
            "Config: x\nProblems: none statically provable (no live test)\n",
            0,
        );
        assert_eq!(after_reconcile(&cx), all[1..]);
        // The program could not read the file itself: the refusal stays.
        let cx = context();
        checked(
            &cx,
            "Problems (1)\n1. Configuration is not valid TOML:\nTOML parse error at line 1\n   (no fix suggestion)\n",
            1,
        );
        assert_eq!(after_reconcile(&cx), all);
    }
}
