//! CFG-005 and CFG-006: what a session starts twice.
//!
//! - CFG-005: more than one `bar {}` block, each of which draws a bar.
//! - CFG-006: a user `exec` or `exec_always` line starting the program a
//!   shipped one starts; for a generic launcher such as `systemctl` the
//!   rest of the command must match as well.

use doctor_core::fix::Proposal;
use doctor_core::wm::{Role, Wm};
use doctor_core::{Context, Evidence, Finding, FixClass, Severity};

use super::{
    DoubleExec, Facts, SecondBar, comment_out, is_home, line_evidence, proposal, session_name,
    shipped_line,
};

pub(super) fn second_bar(_cx: &Context, facts: &Facts) -> Vec<Proposal> {
    let mut proposals = Vec::new();
    for config in &facts.configs {
        if config.bars.len() < 2 {
            continue;
        }
        let wm = Wm::of(config.session);
        let describe = |shipped: bool| -> Vec<String> {
            config
                .bars
                .iter()
                .filter(|bar| (config.files[bar.file].kind == Role::Shipped) == shipped)
                .map(|bar| format!("{} ({}:{})", bar.id, bar.origin.path, bar.origin.line))
                .collect()
        };
        let (shipped, others) = (describe(true), describe(false));
        let mut parts = Vec::new();
        if !shipped.is_empty() {
            parts.push(format!("the shipped {}", shipped.join(", ")));
        }
        let user = config
            .bars
            .iter()
            .any(|bar| is_home(config, &config.files[bar.file]));
        if !others.is_empty() {
            let whose = if user { "the user's" } else { "the other" };
            parts.push(format!("{whose} {}", others.join(", ")));
        }
        let mut finding = Finding::new(
            SecondBar::ID,
            Severity::Warning,
            format!(
                "the {} session draws {} bars: {}",
                session_name(config.session),
                config.bars.len(),
                parts.join(" and ")
            ),
        )
        .with_sessions(&[config.session]);
        for bar in &config.bars {
            finding = finding
                .with_evidence(Evidence::file(bar.origin.path.clone()).at_line(bar.origin.line));
        }
        // With a shipped bar in place, every other bar's file is moved
        // aside, when each one can be.
        let mut files: Vec<usize> = config
            .bars
            .iter()
            .filter(|bar| config.files[bar.file].kind != Role::Shipped)
            .map(|bar| bar.file)
            .collect();
        files.dedup();
        let edits: Option<Vec<_>> = if shipped.is_empty() || files.is_empty() {
            None
        } else {
            files
                .iter()
                .map(|&file| {
                    let file = &config.files[file];
                    super::is_user_partial(file)
                        .then(|| facts.move_aside(file, wm))
                        .flatten()
                })
                .collect()
        };
        let finding = if edits.is_some() {
            finding.with_fix(
                FixClass::Guided,
                "Move the user partials holding a bar into their disabled/ folder, keeping the shipped bar.",
            )
        } else {
            finding.with_fix(
                FixClass::ReportOnly,
                "Keep one bar block: remove or turn off the partials holding the others.",
            )
        };
        proposals.push(proposal(finding, edits));
    }
    proposals
}

pub(super) fn double_exec(_cx: &Context, facts: &Facts) -> Vec<Proposal> {
    let mut proposals = Vec::new();
    for config in &facts.configs {
        for exec in &config.execs {
            let file = &config.files[exec.file];
            if exec.program.is_empty() || !is_home(config, file) {
                continue;
            }
            let Some(twin) = config
                .execs
                .iter()
                .find(|e| config.files[e.file].kind == Role::Shipped && e.same_program(exec))
            else {
                continue;
            };
            let finding = Finding::new(
                DoubleExec::ID,
                Severity::Warning,
                format!(
                    "{}:{} starts {} in the {} session, which the shipped {}:{} starts already, so it runs twice",
                    exec.origin.path,
                    exec.origin.line,
                    exec.program,
                    session_name(config.session),
                    twin.origin.path,
                    twin.origin.line
                ),
            )
            .with_sessions(&[config.session])
            .with_evidence(line_evidence(config, exec.file, exec.line))
            .with_evidence(shipped_line(config, twin.file, twin.line))
            .with_fix(FixClass::Guided, "Comment out the user's line.");
            let edit = comment_out(file, &file.lines[exec.line]);
            let edits = facts.world.in_home(&file.path).then(|| vec![edit]);
            proposals.push(proposal(finding, edits));
        }
    }
    proposals
}
