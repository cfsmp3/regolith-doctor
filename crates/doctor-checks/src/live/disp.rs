//! DISP-003 (workspace rules name outputs that do not exist) and DISP-004
//! (phantom outputs).

use doctor_core::fix::Proposal;
use doctor_core::probe::view::{self, Database, LoadedConfig, LoadedFile, Output};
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
        self.store(name, &value);
        true
    }

    /// Reads an assignment as i3 does; whether the line was one. The value
    /// is the rest of the line as written, quotes included
    /// (`set $ws "1: www"`), and a `set_from_resource` name takes the
    /// loaded resource's value when there is one, else its default.
    fn assign_i3(&mut self, line: &str, resources: Option<&Database>) -> bool {
        let (keyword, rest) = split_word(line);
        let (name, rest) = split_word(rest);
        let value = match keyword {
            "set" => rest,
            "set_from_resource" => {
                let (resource, default) = split_word(rest);
                resources.and_then(|r| r.get(resource)).unwrap_or(default)
            }
            _ => return false,
        };
        self.store(name, value);
        true
    }

    /// Keeps a variable's value, its own variables replaced; a name that
    /// does not start with `$` is no variable.
    fn store(&mut self, name: &str, value: &str) {
        if !name.starts_with('$') {
            return;
        }
        let value = self.replace(value);
        self.known.retain(|(n, _)| n != name);
        self.known.push((name.to_owned(), value));
        self.known
            .sort_by(|a, b| b.0.len().cmp(&a.0.len()).then(a.0.cmp(&b.0)));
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
/// variable-replaced contents, and from the included files i3 read but
/// does not list ([`Unlisted`]); on sway from the root configuration and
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
            if let Some(root) = files.first() {
                let mut unlisted = Unlisted {
                    live,
                    listed: &files,
                    resources: view::resources(live.probes, live.session),
                    home: live.home(),
                    variables: Variables::default(),
                    seen: vec![root.path.clone()],
                    found: Vec::new(),
                };
                unlisted.walk(&root.path, &root.raw, true)?;
                found.extend(unlisted.found);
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

/// The first blank-separated word of a line and the rest after its blanks.
fn split_word(line: &str) -> (&str, &str) {
    let line = line.trim_start();
    let end = line.find(char::is_whitespace).unwrap_or(line.len());
    (&line[..end], line[end..].trim_start())
}

/// i3 leaves out of its list of loaded files every included file whose
/// parse reported an error (a duplicate binding counts as one), although
/// what the file sets is in effect. This walks the `include` lines from
/// the root as i3 reads them, the listed files with their loaded text,
/// and takes the rules of the files they name that i3 does not list, read
/// from disk as they are now. Variables are replaced as far as the walk
/// knows them, as i3 reads them ([`Variables::assign_i3`]); a rule with a
/// word still holding `$` is left out.
struct Unlisted<'a, 'l> {
    live: &'a Live<'l>,
    listed: &'a [LoadedFile],
    resources: Option<Database>,
    home: Option<String>,
    variables: Variables,
    /// The files walked, as i3 names them (links followed).
    seen: Vec<String>,
    found: Vec<Rule>,
}

impl Unlisted<'_, '_> {
    fn walk(&mut self, path: &str, text: &str, listed: bool) -> Result<(), CheckError> {
        for (line, raw) in config_lines(text) {
            if self.variables.assign_i3(&raw, self.resources.as_ref()) {
                continue;
            }
            let replaced = words(&self.variables.replace(&raw));
            if replaced.first().map(String::as_str) != Some("include") {
                if !listed && !replaced.iter().any(|w| w.contains('$')) {
                    self.found.extend(rule(path, line, &replaced));
                }
                continue;
            }
            for word in &replaced[1..] {
                let home = self.home.clone();
                for included in expand_include(self.live.cx, word, parent(path), home.as_deref())? {
                    let real = match self.live.cx.fs.canonical(&included)? {
                        Some(real) => real.to_string_lossy().into_owned(),
                        None => included,
                    };
                    if self.seen.contains(&real) {
                        continue;
                    }
                    self.seen.push(real.clone());
                    match self.listed.iter().find(|f| f.path == real) {
                        Some(file) => self.walk(&real, &file.raw, true)?,
                        None => {
                            let text = self.live.cx.fs.read_to_string(&real)?.unwrap_or_default();
                            self.walk(&real, &text, false)?;
                        }
                    }
                }
            }
        }
        Ok(())
    }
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
