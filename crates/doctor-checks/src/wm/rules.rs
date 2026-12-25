//! CFG-020: the user's window rules, read in each session that loads them.

use std::cell::OnceCell;
use std::collections::{BTreeMap, HashSet};

use doctor_core::fix::{Edit, FileEdit, Proposal};
use doctor_core::session::{Inputs, SessionModel, apps, desktop::DesktopEntry};
use doctor_core::wm::commands::{
    self, Cause, Criterion, URGENCY_WORDS, Verdict, i3, invalid_criterion_pattern, is_window_type,
    sway,
};
use doctor_core::wm::lines::first_word;
use doctor_core::wm::partials::Folder;
use doctor_core::wm::{Config, Role, Statement, Wm};
use doctor_core::{Context, Evidence, Finding, FixClass, Session, Severity};

use super::commands::{evidence, modes, shown_codes};
use super::workspaces::{for_window_commands, is_workspace_command};
use super::{Facts, WindowRules, is_home, is_user_partial, names, proposal};
use crate::text::levenshtein;

const X11_KEYS: [&str; 5] = ["class", "instance", "window_role", "window_type", "id"];
const NATIVE_KEYS: [&str; 3] = ["app_id", "shell", "con_id"];
const I3_PATTERNS: [&str; 7] = [
    "class",
    "instance",
    "window_role",
    "con_mark",
    "title",
    "workspace",
    "machine",
];

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
enum Kind {
    XwaylandOnly,
    Refused,
    FieldCode,
    NeverApplies,
    IgnoredCriterion,
}

impl Kind {
    fn name(self) -> &'static str {
        match self {
            Self::XwaylandOnly => "xwayland-only",
            Self::Refused => "refused",
            Self::FieldCode => "field-code",
            Self::NeverApplies => "never-applies",
            Self::IgnoredCriterion => "ignored-criterion",
        }
    }
}

fn findings(config: &Config, statement: &Statement, kind: Kind, detail: &str) -> Finding {
    let origin = config.origin(statement.file, statement.line);
    let severity = if kind == Kind::Refused {
        Severity::Error
    } else {
        Severity::Warning
    };
    let mut finding = Finding::new(
        WindowRules::ID,
        severity,
        format!("{}:{}: {detail}", origin.path, origin.line),
    )
    .with_sessions(&[config.session])
    .with_evidence(Evidence::default().with_note(kind.name()));
    for item in evidence(
        config,
        statement.file,
        statement.line,
        &statement.uses,
        false,
    ) {
        finding = finding.with_evidence(item);
    }
    finding
}

fn manual(finding: Finding, advice: &str) -> Proposal {
    proposal(finding.with_fix(FixClass::ReportOnly, advice), None)
}

fn is_i3_number(value: &str) -> bool {
    let value = value.trim_start_matches(|ch: char| ch.is_ascii_whitespace());
    let digits = value.strip_prefix(['+', '-']).unwrap_or(value);
    let (radix, digits) = if let Some(hex) = digits
        .strip_prefix("0x")
        .or_else(|| digits.strip_prefix("0X"))
    {
        (16, hex)
    } else if digits.starts_with('0') {
        (8, digits)
    } else {
        (10, digits)
    };
    u64::from_str_radix(digits, radix)
        .is_ok_and(|number| number <= i64::MAX as u64 + u64::from(value.starts_with('-')))
        && !digits.starts_with('+')
}

fn i3_outcome(criteria: &[Criterion<'_>]) -> Option<Kind> {
    if criteria.is_empty()
        || criteria.iter().any(|item| {
            let value = item.value.as_deref().unwrap_or_default();
            match item.name {
                "window_type" => !is_window_type(value),
                "con_id" if value == "__focused__" => false,
                "con_id" | "id" => !is_i3_number(value),
                _ => false,
            }
        })
    {
        return Some(Kind::NeverApplies);
    }
    let dropped = criteria
        .iter()
        .filter(|item| {
            let Some(value) = item.value.as_deref() else {
                return false;
            };
            if item.name == "urgent" {
                !URGENCY_WORDS
                    .iter()
                    .any(|word| value.eq_ignore_ascii_case(word))
            } else {
                I3_PATTERNS.contains(&item.name) && invalid_criterion_pattern(value)
            }
        })
        .count();
    match dropped {
        0 => None,
        n if n == criteria.len() => Some(Kind::NeverApplies),
        _ => Some(Kind::IgnoredCriterion),
    }
}

fn sway_outcome(criteria: &[Criterion<'_>]) -> Option<Kind> {
    criteria
        .iter()
        .any(|item| {
            item.name == "window_type"
                && item
                    .value
                    .as_deref()
                    .is_some_and(|value| !is_window_type(value))
        })
        .then_some(Kind::IgnoredCriterion)
}

fn xwayland_only(criteria: &[Criterion<'_>]) -> bool {
    criteria.iter().any(|item| X11_KEYS.contains(&item.name))
        && !criteria.iter().any(|item| NATIVE_KEYS.contains(&item.name))
}

fn literal_class(value: &str) -> Option<&str> {
    let value = value
        .strip_prefix('^')
        .and_then(|v| v.strip_suffix('$'))
        .unwrap_or(value);
    (!value.contains([
        '\\', '.', '^', '$', '|', '?', '*', '+', '(', ')', '[', ']', '{', '}',
    ]))
    .then_some(value)
}

struct DesktopMatch {
    id: String,
    path: String,
}

fn desktop_classes(cx: &Context) -> Option<BTreeMap<String, Option<DesktopMatch>>> {
    let inputs = Inputs::read(cx).ok()?;
    let spec = inputs
        .sessions()
        .into_iter()
        .find(|spec| spec.session == Session::Sway)?;
    let model = SessionModel::build(&inputs, spec).ok()?;
    let mut classes = BTreeMap::new();
    for (id, paths) in apps::files(&inputs.fs, &apps::dirs(&inputs, &model)).ok()? {
        let path = &paths[0];
        let Some(bytes) = inputs.fs.read(path).ok().flatten() else {
            continue;
        };
        let entry = DesktopEntry::new(path, &bytes);
        if entry.load(&|_| true).is_err() || entry.flag("Hidden") {
            continue;
        }
        if let Some(class) = entry.keys.string("StartupWMClass") {
            let id = id.strip_suffix(".desktop").expect("desktop file ID");
            classes
                .entry(class)
                .and_modify(|winner| *winner = None)
                .or_insert_with(|| {
                    Some(DesktopMatch {
                        id: id.to_owned(),
                        path: entry.path,
                    })
                });
        }
    }
    Some(classes)
}

fn contains_variable(text: &str) -> bool {
    let mut chars = text.chars().peekable();
    while let Some(ch) = chars.next() {
        if ch == '\\' || (ch == '$' && chars.peek() == Some(&'$')) {
            chars.next();
        } else if ch == '$'
            && chars
                .peek()
                .is_some_and(|ch| ch.is_ascii_alphanumeric() || *ch == '_')
        {
            return true;
        }
    }
    false
}

fn twin_line(raw: &str, rest: &str, end: usize, criteria: &[Criterion<'_>], id: &str) -> String {
    let app_id = format!("app_id=\"{}\"", id.replace('"', "\\\"").replace('$', "$$"));
    let mut inserted = false;
    let parts: Vec<&str> = criteria
        .iter()
        .filter_map(|item| {
            if X11_KEYS.contains(&item.name) {
                (!std::mem::replace(&mut inserted, true)).then_some(app_id.as_str())
            } else {
                Some(&rest[item.span.clone()])
            }
        })
        .collect();
    let start = raw.len() - rest.len();
    format!(
        "{}{}{}",
        &raw[..start + 1],
        parts.join(" "),
        &rest[end - 1..]
    )
}

struct XwaylandRules<'a> {
    cx: &'a Context,
    facts: &'a Facts,
    desktop_classes: OnceCell<Option<BTreeMap<String, Option<DesktopMatch>>>>,
}

impl XwaylandRules<'_> {
    fn diagnose(
        &self,
        config: &Config,
        statement: &Statement,
        expanded_criteria_end: usize,
        companions: &mut HashSet<(usize, usize)>,
    ) -> Option<Proposal> {
        let file = &config.files[statement.file];
        let line = &file.lines[statement.line];
        let raw = &line.text;
        let rest = first_word(raw).1;
        let expanded_start = statement.text.len() - first_word(&statement.text).1.len();
        let expanded_end = expanded_start + expanded_criteria_end;
        let suggestion = sway::rule_criteria(rest).and_then(|(end, criteria)| {
            if contains_variable(&rest[..end])
                || statement
                    .substitutions
                    .iter()
                    .any(|sub| sub.span.start < expanded_end && expanded_start < sub.span.end)
            {
                return None;
            }
            let class = literal_class(
                criteria
                    .iter()
                    .rfind(|item| item.name == "class")?
                    .value
                    .as_deref()?,
            )?;
            let desktop = self
                .desktop_classes
                .get_or_init(|| desktop_classes(self.cx))
                .as_ref()?
                .get(class)?
                .as_ref()?;
            let twin = twin_line(raw, rest, end, &criteria, &desktop.id);
            Some((desktop, twin))
        });
        let Some((desktop, twin)) = suggestion else {
            let finding = findings(
                config,
                statement,
                Kind::XwaylandOnly,
                "These criteria only match XWayland windows under sway.",
            );
            return Some(manual(
                finding,
                "Use app_id to match the native Wayland window.",
            ));
        };
        let detail = format!(
            "These criteria only match XWayland windows under sway. Use app_id {} for the native window.",
            desktop.id
        );
        let finding = findings(config, statement, Kind::XwaylandOnly, &detail)
            .with_evidence(Evidence::file(&desktop.path));
        let advice = format!("Add this rule to the sway configuration: {}", twin.trim());
        let sway_file = matches!(file.folder, Some(Folder::UserSession)) || file.kind == Role::Root;
        let shared = self.facts.config(Session::I3).is_some_and(|i3| {
            i3.files
                .iter()
                .any(|other| other.path == file.path || other.entry == file.entry)
        });
        if !sway_file
            || shared
            || line.first != line.last
            || !self.facts.world.in_home(&file.path)
            || file.bytes.get(line.range.clone()) != Some(raw.as_bytes())
            || desktop.id.contains(['\r', '\n'])
        {
            return Some(manual(finding, &advice));
        }
        if file
            .lines
            .get(statement.line + 1)
            .is_some_and(|next| next.text == twin)
        {
            // Keep command diagnostics on the original rule when the adjacent
            // native rule has the exact action copied by this fix.
            companions.insert((statement.file, statement.line + 1));
            return None;
        }
        let end = line.range.end;
        let needs_newline = file.bytes.get(end) != Some(&b'\n');
        let (at, with) = if needs_newline {
            (end, format!("\n{twin}"))
        } else {
            (end + 1, format!("{twin}\n"))
        };
        let mut edits = vec![FileEdit {
            path: file.path.clone(),
            edit: Edit::Splice {
                range: at..at,
                expect: Vec::new(),
                with: with.into_bytes(),
            },
        }];
        if needs_newline {
            edits.push(FileEdit {
                path: file.path.clone(),
                edit: Edit::EndWithNewline,
            });
        }
        Some(proposal(
            finding.with_fix(FixClass::Guided, advice),
            Some(edits),
        ))
    }
}

fn likely_word(word: &str, wm: Wm) -> Option<&'static str> {
    let lower = word.to_lowercase();
    let words: Box<dyn Iterator<Item = &str>> = match wm {
        Wm::I3 => Box::new(i3::command_words()),
        Wm::Sway => Box::new(sway::RUNTIME_COMMANDS.into_iter()),
    };
    let mut match_at_one = None;
    for candidate in words {
        match levenshtein(&lower, candidate) {
            0 => return None,
            1 if match_at_one.is_some() => return None,
            1 => match_at_one = Some(candidate),
            _ => {}
        }
    }
    match_at_one
}

fn command_finding(
    config: &Config,
    statement: &Statement,
    rest: &str,
    wm: Wm,
    sway_modes: &[String],
) -> Option<Proposal> {
    if statement.keyword != "for_window" {
        return None;
    }
    let command = for_window_commands(rest, wm)?;
    let modes = if wm == Wm::Sway { sway_modes } else { &[] };
    match commands::judge(wm, &command, modes) {
        Verdict::Accepted(codes) if codes.is_empty() => None,
        Verdict::Accepted(codes) => {
            let message = format!(
                "The rule gives its program the literal desktop-entry field codes {}.",
                shown_codes(&codes)
            );
            Some(manual(
                findings(config, statement, Kind::FieldCode, &message),
                "Remove the field codes from the rule; they expand only in desktop entries.",
            ))
        }
        Verdict::Refused(refusal) => {
            let piece = command.get(refusal.command_at..)?;
            if is_workspace_command(piece, wm) {
                return None;
            }
            let refused = match refusal.cause {
                Cause::StopsAt(word) => format!("the parser stops at {word:?}"),
                Cause::Unfinished(word) => format!("the command {word:?} is unfinished"),
                Cause::Piece { text, reason } => format!("{text:?} is invalid ({reason})"),
            };
            let mut message = format!(
                "{} refuses this rule command: {refused}. That command and the ones after it never run.",
                wm.name()
            );
            let other = if wm == Wm::Sway { Wm::I3 } else { Wm::Sway };
            let other_modes = if other == Wm::Sway { sway_modes } else { &[] };
            if matches!(
                commands::judge(other, &command, other_modes),
                Verdict::Accepted(_)
            ) {
                message.push_str(&format!(" The command list works under {}.", other.name()));
            }
            let word = piece
                .split([' ', '\t', '\r', '\n', ',', ';'])
                .next()
                .unwrap_or_default();
            if let Some(likely) = likely_word(word, wm) {
                message.push_str(&format!(" Did you mean {likely}?"));
            }
            if !refusal.codes.is_empty() {
                message.push_str(&format!(" Field codes: {}.", shown_codes(&refusal.codes)));
            }
            Some(manual(
                findings(config, statement, Kind::Refused, &message),
                "Use a command this session accepts when the rule matches.",
            ))
        }
    }
}

pub(super) fn window_rules(cx: &Context, facts: &Facts) -> Vec<Proposal> {
    let mut proposals = Vec::new();
    let xwayland = XwaylandRules {
        cx,
        facts,
        desktop_classes: OnceCell::new(),
    };
    let sway_modes = facts.config(Session::Sway).map(modes).unwrap_or_default();
    for config in &facts.configs {
        let wm = Wm::of(config.session);
        let mut seen = HashSet::new();
        let mut companions = HashSet::new();
        for statement in &config.statements {
            let file = &config.files[statement.file];
            if statement.in_block
                || statement.opens
                || !matches!(
                    statement.keyword.as_str(),
                    "for_window" | "assign" | "no_focus"
                )
                || !is_home(config, file)
                || !(file.kind == Role::Root || is_user_partial(file))
                || names::reports(config, statement.file, statement.line)
                || !seen.insert((file.path.as_str(), file.lines[statement.line].first))
            {
                continue;
            }
            let rest = first_word(&statement.text).1;
            let outcome = match wm {
                Wm::I3 => {
                    let Some(criteria) = i3::rule_criteria(rest) else {
                        continue;
                    };
                    i3_outcome(&criteria)
                }
                Wm::Sway => {
                    let Some((end, criteria)) = sway::rule_criteria(rest) else {
                        continue;
                    };
                    if xwayland_only(&criteria) {
                        proposals.extend(xwayland.diagnose(
                            config,
                            statement,
                            end,
                            &mut companions,
                        ));
                    }
                    sway_outcome(&criteria)
                }
            };
            if let Some(kind) = outcome {
                let detail = match kind {
                    Kind::NeverApplies => "This window rule has no effect under i3.",
                    _ => "This window rule matches using only the criteria the session keeps.",
                };
                proposals.push(manual(
                    findings(config, statement, kind, detail),
                    "Review the criteria and replace the unsupported values.",
                ));
            }
            if !companions.contains(&(statement.file, statement.line)) {
                proposals.extend(command_finding(config, statement, rest, wm, &sway_modes));
            }
        }
    }
    proposals
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn suggestions_reject_ties_and_already_valid_commands() {
        for wm in [Wm::I3, Wm::Sway] {
            assert_eq!(likely_word("FLOTATING", wm), Some("floating"));
            assert_eq!(likely_word("stikky", wm), Some("sticky"));
            assert_eq!(likely_word("moze", wm), None);
            assert_eq!(likely_word("focus", wm), None);
        }
        assert_eq!(likely_word("sert", Wm::Sway), None);
    }

    #[test]
    fn class_lookup_accepts_a_literal_or_two_matching_anchors() {
        assert_eq!(literal_class("Folio"), Some("Folio"));
        let end = char::from(36);
        let anchored = format!("^Folio{end}");
        assert_eq!(literal_class(&anchored), Some("Folio"));
        for pattern in [
            format!("Folio{end}"),
            "^Folio".into(),
            r"Fo\.lio".into(),
            "(Folio)".into(),
            format!("^Fo.lio{end}"),
        ] {
            assert_eq!(literal_class(&pattern), None);
        }
    }

    #[test]
    fn native_copy_keeps_the_spacing_of_surviving_criteria_and_action() {
        let raw = r#"  for_window [title="Review queue"   class="Folio" instance=scan workspace = "north" id=73]   sticky enable  "#;
        let rest = first_word(raw).1;
        let (end, criteria) = sway::rule_criteria(rest).unwrap();
        assert_eq!(
            twin_line(raw, rest, end, &criteria, "net.example.Folio"),
            r#"  for_window [title="Review queue" app_id="net.example.Folio" workspace = "north"]   sticky enable  "#
        );
    }

    #[test]
    fn i3_hard_match_errors_override_dropped_criteria() {
        for (text, expected) in [
            ("[]", Some(Kind::NeverApplies)),
            (
                r#"[urgent="tomorrow" window_type="widget" title="Margin"]"#,
                Some(Kind::NeverApplies),
            ),
            (
                r#"[window_type="toolbar" class=")" instance="[r"]"#,
                Some(Kind::IgnoredCriterion),
            ),
            (r#"[class=")" instance="[r"]"#, Some(Kind::NeverApplies)),
            (
                r#"[window_type="TOOLBAR" urgent="FiRsT" floating_from="auto"]"#,
                None,
            ),
        ] {
            assert_eq!(i3_outcome(&i3::rule_criteria(text).unwrap()), expected);
        }
        assert!(i3::rule_criteria(r#"[title="Margin" tiling_from="keyboard"]"#).is_none());
    }

    #[test]
    fn i3_rule_numbers_follow_the_signed_base_zero_reader() {
        for value in ["12", "  +7", "021", "-0X7a", "-9223372036854775808"] {
            assert!(is_i3_number(value), "{value}");
        }
        for value in ["", "08", "0x", "0x+1", "7 ", "9223372036854775808"] {
            assert!(!is_i3_number(value), "{value}");
        }
    }

    #[test]
    fn escaped_currency_and_quotes_are_preserved_in_a_native_rule() {
        let dollar = char::from(36);
        assert!(contains_variable(&format!("{dollar}_window")));
        assert!(!contains_variable(&format!("{dollar}{dollar}_window")));
        assert!(!contains_variable(&format!("\\{dollar}name")));
        assert!(!contains_variable(&format!("{dollar}.")));

        let raw = "for_window [class=LegacyNotes] floating enable";
        let rest = first_word(raw).1;
        let (end, criteria) = sway::rule_criteria(rest).unwrap();
        let id = format!("Notes\"{dollar}Edition");
        assert_eq!(
            twin_line(raw, rest, end, &criteria, &id),
            format!("for_window [app_id=\"Notes\\\"{dollar}{dollar}Edition\"] floating enable")
        );
    }
}
