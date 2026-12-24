//! What starts with each session: the autostart checks AUTO-001 to
//! AUTO-003. This module holds the conditions and entries that the session
//! leaves off; `duplicate_autostart` holds AUTO-002.

use doctor_core::fix::Proposal;
use doctor_core::gsettings::Origin;
use doctor_core::registry::CheckRun;
use doctor_core::session::autostart::{self, ConditionSource, Generation, Reason};
use doctor_core::session::desktop::{DesktopEntry, Refusal};
use doctor_core::session::{Inputs, SessionModel};
use doctor_core::{
    Area, Check, CheckError, CheckId, CheckInfo, Context, Finding, FixClass, Judged, Session,
    Severity,
};

use super::{BOTH, Grouped, World, at, duplicate_autostart};
use crate::settings::origin_evidence;

const CONDITION: &str = "AutostartCondition";

/// The three autostart checks. They share one session [`World`] per report
/// or fix plan through the run's [`CheckRun`], so the installed
/// gnome-session's generation and the GSettings model that conditions read
/// are loaded once for all three.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum AutostartCheck {
    /// AUTO-001: a user's autostart entry has an unmet condition.
    Condition = 1,
    /// AUTO-002: two start mechanisms launch one program.
    Duplicate,
    /// AUTO-003: a user's autostart entry does not start.
    Unstarted,
}

/// Every autostart check, in id order.
pub(super) fn checks() -> Vec<Box<dyn Check>> {
    use AutostartCheck::*;
    [Condition, Duplicate, Unstarted]
        .into_iter()
        .map(|check| Box::new(check) as Box<dyn Check>)
        .collect()
}

/// The sessions a check ran for but could not judge, with the reason.
type Unjudged = Vec<(Session, &'static str)>;

/// What the three checks read: the sessions they can judge (installed, on
/// the 3.2-or-newer startup layout) and the builtin sessions they skip.
struct Shared {
    world: World,
    unjudged: Unjudged,
}

impl Shared {
    fn read(cx: &Context) -> Result<Shared, CheckError> {
        let mut world = World::read(cx)?;
        let unjudged = world.require_modern(true, BOTH);
        Ok(Shared { world, unjudged })
    }
}

impl AutostartCheck {
    /// The check's id.
    pub(super) fn id(self) -> CheckId {
        CheckId::new(Area::Auto, self as u16)
    }

    fn evaluate(
        self,
        cx: &Context,
        run: &mut CheckRun,
    ) -> Result<(Vec<Proposal>, Unjudged), CheckError> {
        let shared = run.model(|| Shared::read(cx))?;
        if shared.world.models.is_empty() {
            return Ok((Vec::new(), shared.unjudged.clone()));
        }
        let manual = |findings: Vec<Finding>| findings.into_iter().map(Proposal::manual).collect();
        let proposals = match self {
            Self::Condition => manual(conditions(&shared.world)?),
            Self::Duplicate => duplicate_autostart::fixes(&shared.world)?,
            Self::Unstarted => manual(unstarted(&shared.world)?),
        };
        Ok((proposals, shared.unjudged.clone()))
    }
}

impl Check for AutostartCheck {
    fn info(&self) -> CheckInfo {
        let (title, fix_class) = match self {
            Self::Condition => (
                "A user autostart entry has a false condition",
                FixClass::ReportOnly,
            ),
            Self::Duplicate => (
                "A program starts through multiple mechanisms",
                FixClass::Guided,
            ),
            Self::Unstarted => ("A user autostart entry is left off", FixClass::ReportOnly),
        };
        CheckInfo {
            id: self.id(),
            title,
            sessions: BOTH,
            fix_class,
        }
    }

    fn run(&self, cx: &Context) -> Result<Vec<Finding>, CheckError> {
        Ok(self.judge(cx)?.findings)
    }

    fn judge(&self, cx: &Context) -> Result<Judged, CheckError> {
        self.judge_in(cx, &mut CheckRun::default())
    }

    fn judge_in(&self, cx: &Context, run: &mut CheckRun) -> Result<Judged, CheckError> {
        let (proposals, unjudged) = self.evaluate(cx, run)?;
        Ok(Judged {
            findings: proposals.into_iter().map(|p| p.finding).collect(),
            unjudged,
        })
    }

    fn fixes(&self, cx: &Context) -> Result<Vec<Proposal>, CheckError> {
        self.fixes_in(cx, &mut CheckRun::default())
    }

    fn fixes_in(&self, cx: &Context, run: &mut CheckRun) -> Result<Vec<Proposal>, CheckError> {
        Ok(self.evaluate(cx, run)?.0)
    }

    fn has_file_fixes(&self) -> bool {
        *self == Self::Duplicate
    }
}

/// AUTO-001: a user entry whose `AutostartCondition` is false in a session.
fn conditions(world: &World) -> Result<Vec<Finding>, CheckError> {
    let inputs = &world.inputs;
    let Some(dir) = inputs.in_home(".config/autostart") else {
        return Ok(Vec::new());
    };
    let generation = Generation::of(inputs);
    let expected = match generation {
        Generation::Classic => Some(Reason::Condition),
        Generation::Current => None,
    };
    let mut findings = Vec::new();
    for model in &world.models {
        for item in autostart::evaluate(inputs, model)? {
            let Some(entry) = item.winner.filter(|entry| {
                item.reason == expected
                    && entry
                        .path
                        .rsplit_once('/')
                        .is_some_and(|(parent, _)| parent == dir)
            }) else {
                continue;
            };
            let Some(key) = entry.keys.get(CONDITION) else {
                continue;
            };
            let condition = autostart::condition(
                inputs,
                model,
                &entry.keys.string(CONDITION).unwrap_or_default(),
            )?;
            if condition.satisfied {
                continue;
            }
            let result = match generation {
                Generation::Classic => "the classic gnome-session leaves it off",
                Generation::Current => {
                    "the current gnome-session ignores the condition and starts it"
                }
            };
            let evidence = at(&entry.path, Some(key.line));
            let mut finding = Finding::new(
                AutostartCheck::Condition.id(),
                Severity::Info,
                format!(
                    "{} has an unmet {CONDITION} ({}) and {result}",
                    item.id, key.value
                ),
            )
            .with_sessions(&[model.spec.session]);
            match condition.source {
                ConditionSource::Path(path) => {
                    finding = finding
                        .with_evidence(evidence.with_note(format!("Condition path: {path}")));
                }
                ConditionSource::Settings(origin) => {
                    let mut evidence = evidence;
                    evidence.layer = Some(
                        match &origin {
                            Some(Origin::User { .. }) => "user dconf",
                            Some(Origin::Database { .. }) => "system dconf",
                            Some(Origin::Override { .. }) => "vendor override",
                            Some(Origin::Default { .. }) => "schema default",
                            None => "unresolved",
                        }
                        .to_owned(),
                    );
                    finding = finding.with_evidence(evidence);
                    if let Some(origin) = origin {
                        finding = finding
                            .with_evidence(origin_evidence(&origin, "Effective GSettings value"));
                    }
                }
                ConditionSource::Other => finding = finding.with_evidence(evidence),
            }
            findings.push(finding);
        }
    }
    Ok(findings)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Problem {
    Type,
    TryExec,
    Phase,
    HiddenUnderSystemd,
    Skip,
    Visibility,
}

impl Problem {
    fn key(self) -> &'static str {
        match self {
            Self::Type => "Type",
            Self::TryExec => "TryExec",
            Self::Phase => "X-GNOME-Autostart-Phase",
            Self::HiddenUnderSystemd => "X-GNOME-HiddenUnderSystemd",
            Self::Skip => "X-systemd-skip",
            Self::Visibility => "OnlyShowIn",
        }
    }
}

#[derive(Debug, PartialEq, Eq)]
enum Outcome {
    Starts,
    Blocked(Problem, &'static str, u32),
    Other,
}

fn visibility_key(entry: &DesktopEntry, model: &SessionModel) -> &'static str {
    let only = entry.keys.list("OnlyShowIn");
    let not = entry.keys.list("NotShowIn");
    for desktop in &model.desktops {
        if only.as_ref().is_some_and(|names| names.contains(desktop)) {
            break;
        }
        if not.as_ref().is_some_and(|names| names.contains(desktop)) {
            return "NotShowIn";
        }
    }
    "OnlyShowIn"
}

fn outcome(
    inputs: &Inputs,
    model: &SessionModel,
    generation: Generation,
    entry: &DesktopEntry,
    path: Option<&[String]>,
) -> Result<Outcome, CheckError> {
    let problem = match autostart::load_status(inputs, entry, path)? {
        Err(Refusal::NoGroup) => return Ok(Outcome::Other),
        Err(Refusal::NotApplication) => Problem::Type,
        Err(Refusal::TryExec) => Problem::TryExec,
        Ok(()) if !generation.accepts_phase(entry) => Problem::Phase,
        Ok(()) => match autostart::disabled(inputs, model, entry, generation, true)? {
            None => return Ok(Outcome::Starts),
            Some(Reason::NotShown) => Problem::Visibility,
            Some(Reason::HiddenUnderSystemd) => Problem::HiddenUnderSystemd,
            Some(Reason::SystemdSkip) => Problem::Skip,
            Some(_) => return Ok(Outcome::Other),
        },
    };
    let key = if problem == Problem::Visibility {
        visibility_key(entry, model)
    } else {
        problem.key()
    };
    let line = entry.keys.get(key).map(|key| key.line).or_else(|| {
        if problem == Problem::Type {
            entry.keys.group_line
        } else {
            None
        }
    });
    Ok(line.map_or(Outcome::Other, |line| Outcome::Blocked(problem, key, line)))
}

/// AUTO-003: a user entry that starts in no session, or in only one.
fn unstarted(world: &World) -> Result<Vec<Finding>, CheckError> {
    let inputs = &world.inputs;
    let Some(dir) = inputs.in_home(".config/autostart") else {
        return Ok(Vec::new());
    };
    let generation = Generation::of(inputs);
    let sessions: Vec<_> = world
        .models
        .iter()
        .map(|model| (model, model.session_path()))
        .collect();
    let mut findings = Vec::new();
    for (id, path) in autostart::desktop_files(&inputs.fs, &dir)? {
        let entry = DesktopEntry::new(&path, &inputs.fs.read(&path)?.unwrap_or_default());
        if entry.flag("Hidden") || entry.keys.boolean("X-GNOME-Autostart-enabled") == Some(false) {
            continue;
        }
        let outcomes: Vec<_> = sessions
            .iter()
            .map(|(model, session_path)| {
                outcome(inputs, model, generation, &entry, session_path.as_deref())
                    .map(|outcome| (*model, outcome))
            })
            .collect::<Result<_, _>>()?;
        let starts = outcomes.iter().any(|(_, state)| *state == Outcome::Starts);
        if starts {
            if outcomes.len() == 2 {
                for (model, state) in outcomes {
                    if let Outcome::Blocked(Problem::Visibility, key, line) = state {
                        if autostart::disabled(inputs, model, &entry, generation, false)?.is_none()
                        {
                            findings.push(
                                Finding::new(
                                    AutostartCheck::Unstarted.id(),
                                    Severity::Info,
                                    format!("{id} starts in only one session because of {key}"),
                                )
                                .with_sessions(&[model.spec.session])
                                .with_evidence(at(&entry.path, Some(line))),
                            );
                        }
                    }
                }
            }
            continue;
        }
        let shown_somewhere = world
            .models
            .iter()
            .any(|model| entry.shows_in(&model.desktops));
        let mut groups = Grouped::new();
        for (model, state) in outcomes {
            if let Outcome::Blocked(problem, key, line) = state {
                if !(problem == Problem::Visibility && shown_somewhere) {
                    groups.add(problem, model.spec.session, (key, line));
                }
            }
        }
        for (problem, sessions, (key, line)) in groups.into_iter() {
            let message = warning(&id, problem, key, &sessions);
            let mut finding =
                Finding::new(AutostartCheck::Unstarted.id(), Severity::Warning, message)
                    .with_sessions(&sessions)
                    .with_evidence(at(&entry.path, Some(line)));
            // Different desktop names can trigger different visibility keys.
            if problem == Problem::Visibility {
                for model in world
                    .models
                    .iter()
                    .filter(|model| sessions.contains(&model.spec.session))
                {
                    let alternate = visibility_key(&entry, model);
                    if alternate != key {
                        if let Some(location) = entry.keys.get(alternate) {
                            finding = finding.with_evidence(at(&entry.path, Some(location.line)));
                            break;
                        }
                    }
                }
            }
            findings.push(finding);
        }
    }
    Ok(findings)
}

fn warning(id: &str, problem: Problem, key: &str, sessions: &[Session]) -> String {
    let cause = match problem {
        Problem::Type => "Type is missing or is not Application",
        Problem::TryExec => "TryExec cannot be resolved on the session PATH",
        Problem::Phase => "the phase is not Application",
        Problem::HiddenUnderSystemd => "X-GNOME-HiddenUnderSystemd is enabled",
        Problem::Skip => "X-systemd-skip is enabled",
        Problem::Visibility => "the desktop selection leaves it off",
    };
    format!(
        "{id} does not start in {}: {cause} ({key})",
        super::names(sessions)
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::session::fixture::{HOME, app, context, regolith, run};
    use doctor_core::gvariant::Value;
    use doctor_core::testutil::{gvdb, variant};

    #[test]
    fn all_three_checks_use_the_generation_cached_in_one_run() {
        let tree = regolith("");
        let binary = "/usr/libexec/gnome-session-binary";
        tree.file(binary, CONDITION)
            .file("/etc/regolith/sway/config", "exec app\n")
            .file(
                &format!("{HOME}/.config/autostart/indicator.desktop"),
                app("AutostartCondition=if-exists /lost-icon\n"),
            )
            .file(
                &format!("{HOME}/.config/autostart/early.desktop"),
                app("X-GNOME-Autostart-Phase=Initialization\n").replace("Exec=app", "Exec=early"),
            );
        let cx = context(&tree);
        let mut check_run = CheckRun::default();
        let findings = AutostartCheck::Condition
            .judge_in(&cx, &mut check_run)
            .unwrap()
            .findings;
        assert_eq!(findings.len(), 2, "{findings:?}");
        assert!(findings.iter().all(|f| f.message.contains("leaves it off")));
        tree.file(binary, "current launcher");
        assert!(
            AutostartCheck::Duplicate
                .fixes_in(&cx, &mut check_run)
                .unwrap()
                .is_empty()
        );
        assert!(
            AutostartCheck::Unstarted
                .judge_in(&cx, &mut check_run)
                .unwrap()
                .findings
                .is_empty()
        );
        assert_eq!(AutostartCheck::Duplicate.run(&cx).unwrap().len(), 1);
        assert_eq!(AutostartCheck::Unstarted.run(&cx).unwrap().len(), 1);
    }

    #[test]
    fn false_settings_and_unknown_conditions_report_their_sources() {
        let tree = regolith("");
        let schema = "/usr/share/glib-2.0/schemas";
        let vendor = format!("{schema}/80-indicator.gschema.override");
        tree.file("/usr/libexec/gnome-session-binary", CONDITION)
            .file(&format!("{schema}/gschemas.compiled"), "")
            .file(
                &format!("{schema}/org.example.Badge.gschema.xml"),
                r#"<schemalist><schema id="org.example.Badge" path="/org/example/Badge/">
<key name="visible" type="b"><default>true</default></key>
</schema></schemalist>"#,
            )
            .file(&vendor, "[org.example.Badge:sway]\nvisible=false\n");
        for (name, condition) in [
            ("settings", "GSettings org.example.Badge visible"),
            ("unresolved", "GSettings org.example.Badge missing"),
            ("unknown", "GNOME3 unexpected regolith-wayland"),
        ] {
            tree.file(
                &format!("{HOME}/.config/autostart/{name}.desktop"),
                app(&format!("AutostartCondition={condition}\n")),
            );
        }
        let findings = run(&AutostartCheck::Condition, &tree);
        assert_eq!(findings.len(), 5, "{findings:?}");
        for (name, sessions, layer, count) in [
            ("settings", &[Session::Sway][..], Some("vendor override"), 2),
            ("unresolved", BOTH, Some("unresolved"), 1),
            ("unknown", BOTH, None, 1),
        ] {
            let path = format!("{HOME}/.config/autostart/{name}.desktop");
            let rows: Vec<_> = findings
                .iter()
                .filter(|f| f.evidence[0].path.as_deref() == Some(path.as_str()))
                .collect();
            assert_eq!(rows.len(), sessions.len(), "{path}");
            for (row, session) in rows.into_iter().zip(sessions) {
                assert_eq!(row.sessions, [*session]);
                assert_eq!(row.evidence.len(), count);
                assert_eq!(row.evidence[0].line, Some(5));
                assert_eq!(row.evidence[0].layer.as_deref(), layer);
                if name == "settings" {
                    assert_eq!(row.evidence[1].path.as_deref(), Some(vendor.as_str()));
                    assert_eq!(row.evidence[1].line, Some(2));
                }
            }
        }
    }

    #[test]
    fn settings_evidence_follows_dconf_precedence_then_the_schema_default() {
        let tree = regolith("");
        let schema = "/usr/share/glib-2.0/schemas/tray.gschema.xml";
        let system = "/etc/dconf/db/site";
        let user = format!("{HOME}/.config/dconf/user");
        tree.file(
            &format!("{HOME}/.config/autostart/indicator.desktop"),
            app("AutostartCondition=GSettings org.example.Badge visible\n"),
        )
        .file("/usr/share/glib-2.0/schemas/gschemas.compiled", "")
        .file(
            schema,
            r#"<schemalist><schema id="org.example.Badge" path="/org/example/Badge/">
<key name="visible" type="b"><default>false</default></key>
</schema></schemalist>"#,
        )
        .file("/etc/dconf/profile/user", "user-db:user\nsystem-db:site\n");
        for (path, layer) in [
            (schema, "schema default"),
            (system, "system dconf"),
            (user.as_str(), "user dconf"),
        ] {
            if path != schema {
                tree.file(
                    path,
                    gvdb(
                        &[("/org/example/Badge/visible", variant(&Value::Bool(false)))],
                        &[],
                    ),
                );
            }
            let findings = run(&AutostartCheck::Condition, &tree);
            assert_eq!(findings.len(), 2, "{findings:?}");
            for finding in findings {
                assert_eq!(finding.evidence[0].layer.as_deref(), Some(layer));
                assert_eq!(finding.evidence[1].path.as_deref(), Some(path));
            }
        }
        tree.file(
            &user,
            gvdb(
                &[("/org/example/Badge/visible", variant(&Value::Bool(true)))],
                &[],
            ),
        );
        assert!(run(&AutostartCheck::Condition, &tree).is_empty());
    }

    #[test]
    fn visibility_does_not_add_a_warning_when_a_condition_blocks_the_other_session() {
        let tree = regolith("");
        tree.file("/usr/libexec/gnome-session-binary", CONDITION)
            .file(
                &format!("{HOME}/.config/autostart/indicator.desktop"),
                app("OnlyShowIn=GNOME-Flashback;\nAutostartCondition=GNOME3 if-session regolith-wayland\n"),
            )
            .file(
                &format!("{HOME}/.config/autostart/no-group.desktop"),
                "[Other Group]\nType=Application\nExec=app\n",
            );
        assert!(run(&AutostartCheck::Unstarted, &tree).is_empty());
        let findings = run(&AutostartCheck::Condition, &tree);
        assert_eq!(findings.len(), 1, "{findings:?}");
        assert_eq!(findings[0].sessions, [Session::I3]);
        assert_eq!(findings[0].evidence[0].line, Some(6));
    }

    #[test]
    fn user_warnings_group_by_reason_and_show_in_info_tags_the_stopped_session() {
        let tree = regolith("");
        for (name, extra) in [
            ("try", "TryExec=/lost-icon\n"),
            ("phase", "X-GNOME-Autostart-Phase=Initialization\n"),
            ("systemd", "X-GNOME-HiddenUnderSystemd=true\n"),
            ("skip", "X-systemd-skip=true\n"),
            ("outside-polar", "OnlyShowIn=Polar;\n"),
            ("two-keys", "OnlyShowIn=Polar;\nNotShowIn=sway;\n"),
            ("parity", "NotShowIn=sway;\n"),
            ("sway-muted", "NotShowIn=sway;\n"),
            ("retired", "Hidden=true\n"),
            ("disabled", "X-GNOME-Autostart-enabled=false\n"),
        ] {
            tree.file(
                &format!("{HOME}/.config/autostart/{name}.desktop"),
                app(extra),
            );
        }
        tree.file("/etc/xdg/autostart/retired.desktop", app(""))
            .file(
                &format!("{HOME}/.config/autostart/wrong-kind.desktop"),
                "# local launcher\n[Desktop Entry]\nType=Service\nExec=example\n",
            )
            .file(
                &format!("{HOME}/.config/autostart/no-kind.desktop"),
                "# local launcher\n[Desktop Entry]\nExec=example\n",
            )
            .file(
                &format!("{HOME}/.config/autostart/sway-muted.desktop"),
                app("NotShowIn=sway;\nAutostartCondition=GNOME3 if-session regolith-x11\n"),
            );
        let inspect = |name: &str, findings: &[Finding]| {
            let path = format!("{HOME}/.config/autostart/{name}.desktop");
            let result: Vec<_> = findings
                .iter()
                .filter(|finding| finding.evidence[0].path.as_ref() == Some(&path))
                .collect();
            result
                .into_iter()
                .map(|finding| {
                    (
                        finding.severity,
                        finding.sessions.clone(),
                        finding.evidence[0].line.unwrap(),
                    )
                })
                .collect::<Vec<_>>()
        };
        let findings = run(&AutostartCheck::Unstarted, &tree);
        let both = vec![Session::I3, Session::Sway];
        assert_eq!(
            inspect("wrong-kind", &findings),
            [(Severity::Warning, both.clone(), 3)]
        );
        assert_eq!(
            inspect("no-kind", &findings),
            [(Severity::Warning, both.clone(), 2)]
        );
        for name in ["try", "phase", "systemd", "skip", "outside-polar"] {
            let rows = inspect(name, &findings);
            assert_eq!(rows.len(), 1, "{name}");
            assert_eq!((&rows[0].0, &rows[0].1), (&Severity::Warning, &both));
        }
        let parity = inspect("parity", &findings);
        assert_eq!(parity.len(), 1);
        assert_eq!(
            (parity[0].0, parity[0].1.as_slice()),
            (Severity::Info, [Session::Sway].as_slice())
        );
        assert!(inspect("retired", &findings).is_empty());
        assert!(inspect("disabled", &findings).is_empty());
        let both_keys = findings
            .iter()
            .find(|f| f.message.starts_with("two-keys.desktop"))
            .unwrap();
        assert_eq!(both_keys.sessions, both);
        let lines: Vec<_> = both_keys.evidence.iter().map(|item| item.line).collect();
        assert_eq!(lines, [Some(5), Some(6)]);

        tree.file("/usr/libexec/gnome-session-binary", CONDITION);
        let findings = run(&AutostartCheck::Unstarted, &tree);
        for name in ["phase", "skip", "sway-muted"] {
            assert!(inspect(name, &findings).is_empty(), "{name}");
        }
        let conditions = run(&AutostartCheck::Condition, &tree);
        assert!(conditions.is_empty());
    }

    #[test]
    fn conditional_winners_report_the_deciding_line_and_only_with_a_home() {
        let tree = regolith("");
        let source = format!("{HOME}/.config/autostart/indicator.desktop");
        tree.file(&source, app("AutostartCondition=if-exists /lost-icon\n"))
            .file(
                "/etc/xdg/autostart/vendor-icon.desktop",
                app("AutostartCondition=if-exists /lost-icon\n"),
            )
            .file(
                &format!("{HOME}/.config/autostart/hidden-icon.desktop"),
                app("Hidden=true\nAutostartCondition=if-exists /lost-icon\n"),
            );
        let findings = run(&AutostartCheck::Condition, &tree);
        assert_eq!(findings.len(), 2);
        for finding in findings {
            assert_eq!(finding.severity, Severity::Info);
            assert_eq!(finding.evidence[0].path.as_deref(), Some(source.as_str()));
            assert!(
                finding.evidence[0]
                    .note
                    .as_deref()
                    .unwrap()
                    .ends_with("/lost-icon")
            );
        }
        let mut cx = context(&tree);
        cx.home = None;
        assert!(AutostartCheck::Condition.run(&cx).unwrap().is_empty());
        assert!(AutostartCheck::Unstarted.run(&cx).unwrap().is_empty());
    }
}
