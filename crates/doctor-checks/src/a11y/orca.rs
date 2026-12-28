//! Assistive programs and the file-based startup paths for Orca.

use doctor_core::fix::Proposal;
use doctor_core::gsettings::{SessionInfo, keyfile};
use doctor_core::report::Skipped;
use doctor_core::session::autostart::{self, Item, Reason};
use doctor_core::session::env::Vars;
use doctor_core::session::{Inputs, SessionModel, Spec};
use doctor_core::{CheckError, Context, Evidence, RootFs, Severity};

use crate::packager::Packager;
use crate::power::units::{self, Unit};
use crate::settings::merge;

use super::{APPLICATIONS, Accessibility, Facts, Outcome, finding};

const ORCA: &str = "/usr/bin/orca";
const AUTOSTART_ID: &str = "orca-autostart.desktop";
const SYSTEM_ENTRY: &str = "/etc/xdg/autostart/orca-autostart.desktop";
const UNIT_NAME: &str = "orca.service";
const COMPONENT: &str = "org.gnome.SettingsDaemon.A11ySettings";
const SKIP_KEY: &str = "X-systemd-skip";
const BLOCKERS: [(&str, &str); 2] = [("NO_AT_BRIDGE", "1"), ("GTK_A11Y", "none")];

struct Cause {
    message: String,
    evidence: Vec<Evidence>,
}

pub(super) fn evaluate(cx: &Context, facts: &Facts) -> Result<Outcome, CheckError> {
    let inputs = Inputs::read(cx)?;
    let mut outcome = Outcome::default();
    for info in &facts.sessions {
        let Some(spec) = Spec::of(info.session) else {
            continue;
        };
        let model = SessionModel::build(&inputs, spec)?;
        if model.builtin.is_some() {
            outcome
                .unjudged
                .push((info.session, Skipped::NEEDS_32_SESSION));
            continue;
        }
        outcome.proposals.extend(shell_programs(info, facts));
        outcome
            .proposals
            .extend(screen_reader(info, facts, &inputs, &model)?);
    }
    outcome.proposals = merge(outcome.proposals);
    Ok(outcome)
}

fn shell_programs(info: &SessionInfo, facts: &Facts) -> Option<Proposal> {
    let mut evidence = Vec::new();
    let mut programs = Vec::new();
    for (key, name) in [
        ("screen-magnifier-enabled", "magnifier"),
        ("screen-keyboard-enabled", "on-screen keyboard"),
    ] {
        let setting = facts.switch(info, APPLICATIONS, key);
        if setting.on() {
            programs.push(name);
            evidence.extend(setting.evidence());
        }
    }
    if programs.is_empty() {
        return None;
    }
    Some(Proposal::manual(finding(
        Accessibility::Programs,
        Severity::Info,
        info.session,
        format!(
            "Enabled in Settings: {}. These programs are part of GNOME Shell, which this session does not run.",
            programs.join(", ")
        ),
        evidence,
    )))
}

fn screen_reader(
    info: &SessionInfo,
    facts: &Facts,
    inputs: &Inputs,
    model: &SessionModel,
) -> Result<Option<Proposal>, CheckError> {
    let enabled = facts.switch(info, APPLICATIONS, "screen-reader-enabled");
    if !enabled.on() {
        return Ok(None);
    }
    let mut causes = Vec::new();
    if !inputs.fs.exists(ORCA)? {
        let install = Packager(inputs.system).install(&["orca"]);
        causes.push(Cause {
            message: format!("{ORCA} is missing. Install the package with `{install}`"),
            evidence: vec![Evidence::file(ORCA).with_note("Orca binary is missing")],
        });
    }
    let entries = autostart::evaluate(inputs, model)?;
    let entry = entries.iter().find(|entry| entry.id == AUTOSTART_ID);
    causes.extend(startup_causes(inputs, info, entry)?);
    causes.extend(environment_causes(&model.env.session));
    if causes.is_empty() {
        return Ok(None);
    }
    let mut evidence: Vec<_> = enabled.evidence().into_iter().collect();
    let messages: Vec<_> = causes
        .into_iter()
        .map(|cause| {
            evidence.extend(cause.evidence);
            cause.message
        })
        .collect();
    Ok(Some(Proposal::manual(finding(
        Accessibility::Programs,
        Severity::Warning,
        info.session,
        format!(
            "Orca screen reader cannot start or see applications: {}.",
            messages.join("; ")
        ),
        evidence,
    ))))
}

fn startup_causes(
    inputs: &Inputs,
    info: &SessionInfo,
    item: Option<&Item>,
) -> Result<Vec<Cause>, CheckError> {
    let skipping = item
        .and_then(|item| item.winner.as_ref())
        .filter(|entry| entry.flag(SKIP_KEY));
    if let Some(entry) = skipping {
        let skip = entry
            .keys
            .get(SKIP_KEY)
            .expect("the entry has the true skip flag");
        let via_unit = Evidence::file(&entry.path)
            .at_line(skip.line)
            .with_note(format!("{SKIP_KEY}=true"));
        let mut causes = Vec::new();
        match units::find(&inputs.fs, inputs.home.as_deref(), UNIT_NAME)? {
            Unit::Absent => causes.push(Cause {
                message: format!("{UNIT_NAME} is missing. Restore the Orca user unit"),
                evidence: vec![via_unit.clone().with_note(format!(
                    "{SKIP_KEY}=true requires {UNIT_NAME}, which is missing"
                ))],
            }),
            Unit::Masked(path) => causes.push(Cause {
                message: format!("{UNIT_NAME} is masked. Remove the mask at {path}"),
                evidence: vec![Evidence::file(path).with_note(format!("{UNIT_NAME} is masked"))],
            }),
            Unit::Real { .. } => {}
        }
        if !info.requires(COMPONENT) {
            causes.push(Cause {
                message: format!(
                    "RequiredComponents omits {COMPONENT}. Restore the required session component"
                ),
                evidence: vec![component_evidence(&inputs.fs, info)?],
            });
        }
        return Ok(causes);
    }
    if item.is_some_and(Item::started) {
        return Ok(Vec::new());
    }
    Ok(vec![autostart_cause(item)])
}

fn component_evidence(fs: &RootFs, info: &SessionInfo) -> Result<Evidence, CheckError> {
    let mut origin = Evidence::file(info.session_file)
        .with_note(format!("RequiredComponents is missing {COMPONENT}"));
    let groups = fs
        .read_to_string(info.session_file)?
        .and_then(|text| keyfile::parse(&text));
    if let Some(entry) = groups
        .as_ref()
        .and_then(|groups| groups.get("GNOME Session"))
        .and_then(|group| group.get("RequiredComponents"))
    {
        origin = origin.at_line(entry.line);
    }
    Ok(origin)
}

fn autostart_cause(item: Option<&Item>) -> Cause {
    if let Some(entry) = item.and_then(|item| item.winner.as_ref()) {
        let keys: &[&str] = match item.and_then(|item| item.reason) {
            Some(Reason::Disabled) => &["X-GNOME-Autostart-enabled"],
            Some(Reason::Hidden) => &["Hidden"],
            Some(Reason::NotShown) => &["OnlyShowIn", "NotShowIn"],
            Some(Reason::HiddenUnderSystemd) => &["X-GNOME-HiddenUnderSystemd"],
            _ => &[],
        };
        let mut evidence = Vec::new();
        let mut lines = Vec::new();
        for &key in keys {
            if let Some(field) = entry.keys.get(key) {
                let assignment = format!("{key}={}", field.value);
                lines.push(assignment.clone());
                evidence.push(
                    Evidence::file(&entry.path)
                        .at_line(field.line)
                        .with_note(assignment),
                );
            }
        }
        if !evidence.is_empty() {
            return Cause {
                message: format!(
                    "Orca autostart is disabled by {} in {}. Remove the exclusion",
                    lines.join(" or "),
                    entry.path
                ),
                evidence,
            };
        }
    }
    let path = item
        .and_then(|item| item.shadowed.first())
        .map_or(SYSTEM_ENTRY, String::as_str);
    Cause {
        message:
            "No eligible Orca autostart entry starts the screen reader. Restore the autostart entry"
                .into(),
        evidence: vec![Evidence::file(path).with_note("No eligible Orca autostart entry")],
    }
}

fn environment_causes(vars: &Vars) -> impl Iterator<Item = Cause> + '_ {
    BLOCKERS.into_iter().filter_map(|(key, value)| {
        let assigned = vars.get(key)?;
        if assigned.value.text() != Some(value) {
            return None;
        }
        let assignment = format!("{key}={value}");
        let evidence = assigned.last().and_then(|origin| {
            origin.path.as_ref().map(|path| {
                let found = Evidence::file(path).with_note(&assignment);
                match origin.line {
                    Some(line) => found.at_line(line),
                    None => found,
                }
            })
        });
        let source = match assigned.last().and_then(|origin| origin.at()) {
            Some((path, line)) => format!(" at {path}:{line}"),
            None => String::new(),
        };
        Some(Cause {
            message: format!("{assignment} hides applications. Remove the assignment{source}"),
            evidence: evidence.into_iter().collect(),
        })
    })
}

#[cfg(test)]
mod tests {
    use doctor_core::Session;
    use doctor_core::gsettings::sessions;
    use doctor_core::testutil::TempTree;

    use super::*;

    fn testing_inputs(tree: &TempTree) -> Inputs {
        let cx = Context::new(RootFs::new(tree.root()).unwrap());
        Inputs::read(&cx).unwrap()
    }

    #[test]
    fn startup_uses_the_effective_autostart_entry_or_the_user_unit() {
        let tree = TempTree::new();
        let spec = Spec::of(Session::Sway).unwrap();
        tree.file(spec.session_file, "[Desktop Entry]\nDesktopNames=GNOME;\n")
            .file(
                spec.gnome_session_file,
                format!("[GNOME Session]\nRequiredComponents={COMPONENT};\n"),
            );
        let inputs = testing_inputs(&tree);
        let model = SessionModel::build(&inputs, spec).unwrap();
        let info = sessions(&inputs.fs).unwrap().pop().unwrap();
        let entry = |suffix| format!("[Desktop Entry]\nType=Application\nExec=orca\n{suffix}");
        tree.file(SYSTEM_ENTRY, entry("Hidden=true\n"));
        let causes = || {
            let items = autostart::evaluate(&inputs, &model).unwrap();
            startup_causes(
                &inputs,
                &info,
                items.iter().find(|item| item.id == AUTOSTART_ID),
            )
            .unwrap()
        };
        assert!(causes()[0].message.contains("Hidden=true"));
        tree.file(SYSTEM_ENTRY, entry(""));
        assert!(causes().is_empty());
        tree.file(SYSTEM_ENTRY, entry("X-systemd-skip=true\n"));
        assert!(causes()[0].message.contains("orca.service is missing"));
        tree.file(
            "/usr/lib/systemd/user/orca.service",
            "[Service]\nExecStart=/usr/bin/orca\n",
        );
        assert!(causes().is_empty());
    }

    #[test]
    fn only_the_two_session_assignments_hide_applications() {
        let tree = TempTree::new();
        tree.file(
            "/etc/environment.d/91-test.conf",
            "NO_AT_BRIDGE=1\nGTK_A11Y=enabled\nQT_ACCESSIBILITY=0\n",
        );
        let inputs = testing_inputs(&tree);
        let spec = Spec::of(Session::Sway).unwrap();
        let model = SessionModel::build(&inputs, spec).unwrap();
        let causes: Vec<_> = environment_causes(&model.env.session).collect();
        assert_eq!(causes.len(), 1);
        assert_eq!(causes[0].evidence[0].line, Some(1));
        assert!(causes[0].message.contains("NO_AT_BRIDGE=1"));
        tree.file(
            "/etc/environment.d/91-test.conf",
            "NO_AT_BRIDGE=0\nGTK_A11Y=none\n",
        );
        let model = SessionModel::build(&inputs, spec).unwrap();
        let causes: Vec<_> = environment_causes(&model.env.session).collect();
        assert_eq!(causes.len(), 1);
        assert_eq!(causes[0].evidence[0].line, Some(2));
        assert!(causes[0].message.contains("GTK_A11Y=none"));
    }

    #[test]
    fn a_blocker_with_file_only_provenance_keeps_its_evidence() {
        use doctor_core::session::env::{Layer, Origin, Value, Var};

        let path = "/etc/environment.d/90-orca.conf";
        let vars = Vars::from([(
            "NO_AT_BRIDGE".into(),
            Var {
                value: Value::Set("1".into()),
                origin: vec![Origin {
                    layer: Layer::EnvironmentD,
                    path: Some(path.into()),
                    line: None,
                }],
            },
        )]);
        let causes: Vec<_> = environment_causes(&vars).collect();
        assert_eq!(causes.len(), 1);
        assert_eq!(
            causes[0].message,
            "NO_AT_BRIDGE=1 hides applications. Remove the assignment"
        );
        assert_eq!(
            causes[0].evidence,
            [Evidence::file(path).with_note("NO_AT_BRIDGE=1")]
        );
    }
}
