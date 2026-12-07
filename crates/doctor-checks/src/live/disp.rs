//! DISP-003 (workspace rules name outputs that do not exist) and DISP-004
//! (phantom outputs).

use doctor_core::fix::Proposal;
use doctor_core::probe::view::{self, LoadedConfig, Output};
use doctor_core::probe::{WM_OUTPUTS, WM_WORKSPACES};
use doctor_core::{CheckError, Session, Severity};

use super::{
    Live, PhantomOutputs, WorkspaceOutputs, at, config_lines, expand_include, list, parent, probe,
    words,
};

/// A `workspace <name> output <out>…` rule.
struct Rule {
    path: String,
    line: u32,
    workspace: String,
    outputs: Vec<String>,
}

/// The rule a line holds, if any.
fn rule(path: &str, line: u32, words: &[String]) -> Option<Rule> {
    if words.len() < 4 || words[0] != "workspace" || words[2] != "output" {
        return None;
    }
    Some(Rule {
        path: path.to_owned(),
        line,
        workspace: words[1].clone(),
        outputs: words[3..].to_vec(),
    })
}

/// Whether an output word names an output the window manager uses.
fn resolves(session: Session, word: &str, outputs: &[Output]) -> bool {
    let active = || outputs.iter().filter(|o| o.active && !o.is_xroot());
    match session {
        Session::Sway => {
            word == "*"
                || active().any(|o| {
                    o.name.eq_ignore_ascii_case(word)
                        || o.identifier()
                            .is_some_and(|id| id.eq_ignore_ascii_case(word))
                })
        }
        _ => {
            if word.eq_ignore_ascii_case("primary") {
                active().any(|o| o.primary)
            } else if word.eq_ignore_ascii_case("nonprimary") {
                active().any(|o| !o.primary)
            } else {
                active().any(|o| o.name.eq_ignore_ascii_case(word))
            }
        }
    }
}

/// sway's variables as its parser reads them: `set` assignments in
/// reading order, and a `set_from_resource` name taking its stated
/// default.
#[derive(Default)]
struct Variables {
    /// Name (with its `$`) and value, the longest names first, as sway
    /// replaces them.
    known: Vec<(String, String)>,
}

impl Variables {
    /// Reads an assignment; whether the line was one.
    fn assign(&mut self, words: &[String]) -> bool {
        let (name, value) = match words.first().map(String::as_str) {
            Some("set") if words.len() >= 2 => (&words[1], words[2..].join(" ")),
            Some("set_from_resource") if words.len() >= 3 => (&words[1], words[3..].join(" ")),
            _ => return false,
        };
        if !name.starts_with('$') {
            return true;
        }
        let value = self.replace(&value);
        self.known.retain(|(n, _)| n != name);
        self.known.push((name.clone(), value));
        self.known
            .sort_by(|a, b| b.0.len().cmp(&a.0.len()).then(a.0.cmp(&b.0)));
        true
    }

    /// A line with every known variable replaced.
    fn replace(&self, line: &str) -> String {
        let mut out = line.to_owned();
        for (name, value) in &self.known {
            out = out.replace(name.as_str(), value);
        }
        out
    }
}

/// The rules of the running configuration: on i3 from the loaded files'
/// variable-replaced contents; on sway from the root configuration and
/// the files its `include` lines name, as they are on disk now.
fn loaded_rules(live: &Live<'_>) -> Result<Option<Vec<Rule>>, CheckError> {
    let Some(config) = view::config(live.probes, live.session) else {
        return Ok(None);
    };
    let mut found = Vec::new();
    match config {
        LoadedConfig::Files(files) => {
            for file in &files {
                for (line, text) in config_lines(&file.replaced) {
                    found.extend(rule(&file.path, line, &words(&text)));
                }
            }
        }
        LoadedConfig::Root(text) => {
            let Some(root) = view::version(live.probes).and_then(|v| v.loaded_config_file_name)
            else {
                return Ok(None);
            };
            let home = live.home();
            let mut variables = Variables::default();
            for (line, raw) in config_lines(&text) {
                let first = words(&raw);
                if variables.assign(&first) {
                    continue;
                }
                let replaced = words(&variables.replace(&raw));
                if replaced.first().map(String::as_str) == Some("include") {
                    for word in &replaced[1..] {
                        for path in expand_include(live.cx, word, parent(&root), home.as_deref())? {
                            // The file was just found; it reads as empty if it
                            // went away since.
                            let included = live.cx.fs.read_to_string(&path)?.unwrap_or_default();
                            for (line, raw) in config_lines(&included) {
                                if variables.assign(&words(&raw)) {
                                    continue;
                                }
                                let replaced = words(&variables.replace(&raw));
                                found.extend(rule(&path, line, &replaced));
                            }
                        }
                    }
                    continue;
                }
                found.extend(rule(&root, line, &replaced));
            }
        }
    }
    Ok(Some(found))
}

pub(crate) fn rules(live: &Live<'_>) -> Result<Vec<Proposal>, CheckError> {
    let Some(outputs) = view::outputs(live.probes, live.session) else {
        return Ok(Vec::new());
    };
    let Some(rules) = loaded_rules(live)? else {
        return Ok(Vec::new());
    };
    let known: Vec<String> = outputs
        .iter()
        .filter(|o| o.active && !o.is_xroot())
        .map(|o| o.name.clone())
        .collect();
    Ok(rules
        .into_iter()
        .filter(|r| !r.outputs.iter().any(|w| resolves(live.session, w, &outputs)))
        .map(|r| {
            let message = format!(
                "workspace {} is assigned to {}, which {} does not have (active outputs: {})",
                r.workspace,
                r.outputs.join(" "),
                live.session,
                list(&known)
            );
            Proposal::manual(
                live.finding(WorkspaceOutputs::ID, Severity::Warning, message)
                    .with_evidence(at(&r.path, Some(r.line)))
                    .with_fix(
                        WorkspaceOutputs::FIX_CLASS,
                        format!(
                            "Point the rule at an output that exists ({}), or remove it. Report-only: nothing is changed.",
                            list(&known)
                        ),
                    ),
            )
        })
        .collect())
}

/// An output as the evidence shows it.
fn describe(output: &Output) -> String {
    let r = output.rect;
    format!(
        "{}: {}, {}x{} at {},{}",
        output.name,
        if output.active { "active" } else { "inactive" },
        r.width,
        r.height,
        r.x,
        r.y
    )
}

pub(crate) fn phantoms(live: &Live<'_>) -> Result<Vec<Proposal>, CheckError> {
    let Some(outputs) = view::outputs(live.probes, live.session) else {
        return Ok(Vec::new());
    };
    let Some(workspaces) = view::workspaces(live.probes) else {
        return Ok(Vec::new());
    };
    let on = |name: &str| -> Vec<String> {
        workspaces
            .iter()
            .filter(|w| w.output.as_deref() == Some(name))
            .map(|w| w.name.clone())
            .collect()
    };
    let mut proposals = Vec::new();
    let mut add = |name: &str, message: String, outputs_note: String, held: &[String]| {
        let mut finding = live
            .finding(PhantomOutputs::ID, Severity::Warning, message)
            .with_evidence(probe(WM_OUTPUTS, outputs_note));
        if !held.is_empty() {
            finding = finding.with_evidence(probe(
                WM_WORKSPACES,
                format!("workspaces on {name}: {}", held.join(", ")),
            ));
        }
        proposals.push(Proposal::manual(finding.with_fix(
            PhantomOutputs::FIX_CLASS,
            "Check the cabling and the display configuration; move the workspaces to an output that exists. Report-only: nothing is changed.",
        )));
    };
    for output in outputs.iter().filter(|o| !o.is_xroot()) {
        let held = on(&output.name);
        let zero = output.active && (output.rect.width == 0 || output.rect.height == 0);
        let inactive_holding = !output.active && !held.is_empty();
        let message = if zero {
            format!("output {} is active but has no size", output.name)
        } else if inactive_holding {
            format!(
                "output {} is inactive but holds workspace {}, which cannot be reached",
                output.name,
                held.join(", ")
            )
        } else {
            continue;
        };
        // Workspaces are part of the evidence only when they make the
        // finding.
        let held = if inactive_holding { held } else { Vec::new() };
        add(&output.name, message, describe(output), &held);
    }
    let mut missing: Vec<String> = Vec::new();
    for workspace in &workspaces {
        let Some(name) = workspace.output.as_deref() else {
            continue;
        };
        if name.starts_with("xroot-")
            || outputs.iter().any(|o| o.name == name)
            || missing.iter().any(|m| m == name)
        {
            continue;
        }
        missing.push(name.to_owned());
        let held = on(name);
        let names: Vec<String> = outputs
            .iter()
            .filter(|o| !o.is_xroot())
            .map(|o| o.name.clone())
            .collect();
        add(
            name,
            format!(
                "workspace {} is on output {name}, which {} does not list",
                held.join(", "),
                live.session
            ),
            format!("outputs: {}", list(&names)),
            &held,
        );
    }
    Ok(proposals)
}
