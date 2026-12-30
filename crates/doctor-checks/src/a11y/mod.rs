//! Accessibility settings and the installed programs that act on them.

mod orca;
mod sway;
mod typing;

use std::cell::OnceCell;

use doctor_core::fix::Proposal;
use doctor_core::gsettings::{Resolved, SessionInfo, Settings, sessions};
use doctor_core::gvariant::Value;
use doctor_core::registry::CheckRun;
use doctor_core::{
    Area, Check, CheckError, CheckId, CheckInfo, Context, Evidence, Finding, FixClass, Judged,
    Session, Severity,
};

use crate::settings::{FLASHBACK, INTERFACE, merge, note, origin_evidence};

const BOTH: &[Session] = &[Session::I3, Session::Sway];
const SWAY_ONLY: &[Session] = &[Session::Sway];
const KEYBOARD: &str = "org.gnome.desktop.a11y.keyboard";
const MOUSE: &str = "org.gnome.desktop.a11y.mouse";
const APPLICATIONS: &str = "org.gnome.desktop.a11y.applications";
const MIRROR: &str = KEYBOARD;
const TEXT_MARKER: &str = "regolith-inputd/text-scaling.json";
const MOUSE_MARKER: &str = "org.gnome.Flashback.MouseA11y";
const TEXT_PARTIAL: &str = "/usr/share/regolith/sway/config.d/41_text_scale";

#[derive(Clone, Copy, PartialEq, Eq)]
enum Accessibility {
    Typing,
    Overrides,
    Pointing,
    LargeText,
    Programs,
}

impl Accessibility {
    fn evaluate(self, cx: &Context, facts: &Facts) -> Result<Outcome, CheckError> {
        let proposals = match self {
            Self::Typing => typing::ineffective(cx, facts)?,
            Self::Overrides => typing::overridden(cx, facts)?,
            Self::Pointing => pointing(cx, facts)?,
            Self::LargeText => large_text(cx, facts)?,
            Self::Programs => return orca::evaluate(cx, facts),
        };
        Ok(Outcome {
            proposals: merge(proposals),
            unjudged: Vec::new(),
        })
    }

    fn evaluate_in(self, cx: &Context, run: &mut CheckRun) -> Result<Outcome, CheckError> {
        match run.model(|| Facts::load(cx))? {
            Some(facts) => self.evaluate(cx, facts),
            None => Ok(Outcome::default()),
        }
    }

    fn id(self) -> CheckId {
        CheckId::new(
            Area::A11y,
            match self {
                Self::Typing => 1,
                Self::Overrides => 2,
                Self::Pointing => 3,
                Self::LargeText => 4,
                Self::Programs => 5,
            },
        )
    }
}

impl Check for Accessibility {
    fn info(&self) -> CheckInfo {
        let (title, sessions, fix_class) = match self {
            Self::Typing => ("Typing aids without an effect", BOTH, FixClass::Auto),
            Self::Overrides => (
                "Typing-aid lines replaced by regolith-inputd",
                SWAY_ONLY,
                FixClass::ReportOnly,
            ),
            Self::Pointing => (
                "Pointing aids without an effect",
                BOTH,
                FixClass::ReportOnly,
            ),
            Self::LargeText => (
                "Large Text ignored by sway's titles and bar",
                SWAY_ONLY,
                FixClass::ReportOnly,
            ),
            Self::Programs => (
                "Assistive programs unavailable or blocked",
                BOTH,
                FixClass::ReportOnly,
            ),
        };
        CheckInfo {
            id: self.id(),
            title,
            sessions,
            fix_class,
        }
    }

    fn run(&self, cx: &Context) -> Result<Vec<Finding>, CheckError> {
        Ok(self.judge(cx)?.findings)
    }

    fn has_file_fixes(&self) -> bool {
        *self == Self::Typing
    }

    fn has_commands(&self) -> bool {
        *self == Self::Typing
    }

    fn fixes(&self, cx: &Context) -> Result<Vec<Proposal>, CheckError> {
        self.fixes_in(cx, &mut CheckRun::default())
    }

    fn fixes_in(&self, cx: &Context, run: &mut CheckRun) -> Result<Vec<Proposal>, CheckError> {
        Ok(self.evaluate_in(cx, run)?.proposals)
    }

    fn judge(&self, cx: &Context) -> Result<Judged, CheckError> {
        self.judge_in(cx, &mut CheckRun::default())
    }

    fn judge_in(&self, cx: &Context, run: &mut CheckRun) -> Result<Judged, CheckError> {
        let outcome = self.evaluate_in(cx, run)?;
        Ok(Judged {
            findings: outcome
                .proposals
                .into_iter()
                .map(|proposal| proposal.finding)
                .collect(),
            unjudged: outcome.unjudged,
        })
    }
}

pub(super) fn checks() -> Vec<Box<dyn Check>> {
    use Accessibility::*;
    [Typing, Overrides, Pointing, LargeText, Programs]
        .into_iter()
        .map(|check| Box::new(check) as Box<dyn Check>)
        .collect()
}

#[derive(Default)]
struct Outcome {
    proposals: Vec<Proposal>,
    unjudged: Vec<(Session, &'static str)>,
}

#[derive(Clone, Copy)]
enum Binary {
    Sway,
    Inputd,
    Flashback,
}

impl Binary {
    fn path(self) -> &'static str {
        match self {
            Self::Sway => "/usr/bin/sway",
            Self::Inputd => "/usr/bin/regolith-inputd",
            Self::Flashback => "/usr/bin/gnome-flashback",
        }
    }

    fn evidence(self, marker: &str, present: bool) -> Evidence {
        let state = if present { "present" } else { "absent" };
        Evidence::file(self.path()).with_note(format!("{marker} {state}"))
    }
}

fn has_marker(bytes: &[u8], marker: &str) -> bool {
    bytes
        .windows(marker.len())
        .any(|window| window == marker.as_bytes())
}

type BinaryRead = OnceCell<Result<Option<Vec<u8>>, String>>;

#[derive(Default)]
struct Binaries {
    sway: BinaryRead,
    inputd: BinaryRead,
    flashback: BinaryRead,
}

impl Binaries {
    fn carries(&self, cx: &Context, binary: Binary, marker: &str) -> Result<bool, CheckError> {
        let cell = match binary {
            Binary::Sway => &self.sway,
            Binary::Inputd => &self.inputd,
            Binary::Flashback => &self.flashback,
        };
        match cell.get_or_init(|| cx.fs.read(binary.path()).map_err(|error| error.to_string())) {
            Ok(bytes) => Ok(bytes
                .as_deref()
                .is_some_and(|bytes| has_marker(bytes, marker))),
            Err(error) => Err(CheckError::Other(error.clone())),
        }
    }
}

struct Facts {
    sessions: Vec<SessionInfo>,
    settings: Settings,
    home: Option<String>,
    binaries: Binaries,
    sway: OnceCell<sway::Options>,
}

impl Facts {
    fn load(cx: &Context) -> Result<Option<Self>, CheckError> {
        let sessions: Vec<_> = sessions(&cx.fs)?
            .into_iter()
            .filter(|info| info.installed)
            .collect();
        if sessions.is_empty() {
            return Ok(None);
        }
        let home = cx
            .home
            .as_ref()
            .map(|path| path.to_string_lossy().into_owned());
        Ok(Some(Self {
            sessions,
            settings: Settings::load(&cx.fs, home.as_deref())?,
            home,
            binaries: Binaries::default(),
            sway: OnceCell::new(),
        }))
    }

    fn session(&self, session: Session) -> Option<&SessionInfo> {
        self.sessions.iter().find(|info| info.session == session)
    }

    fn resolve(&self, info: &SessionInfo, schema: &str, name: &str) -> Option<Resolved> {
        let (schema, key) = self.settings.key(schema, name)?;
        Some(
            self.settings
                .resolve(schema, schema.path.as_deref()?, key, &info.desktops),
        )
    }

    fn setting<'a>(
        &self,
        info: &SessionInfo,
        schema: &'a str,
        name: &'a str,
        default: Value,
    ) -> Effective<'a> {
        Effective {
            schema,
            name,
            default,
            resolved: self.resolve(info, schema, name),
        }
    }

    fn switch<'a>(&self, info: &SessionInfo, schema: &'a str, name: &'a str) -> Effective<'a> {
        self.setting(info, schema, name, Value::Bool(false))
    }

    fn carries(&self, cx: &Context, binary: Binary, marker: &str) -> Result<bool, CheckError> {
        self.binaries.carries(cx, binary, marker)
    }

    fn sway(&self, cx: &Context) -> &sway::Options {
        self.sway.get_or_init(|| {
            let wm = doctor_core::wm::World::read(&cx.fs, self.home.as_deref());
            sway::Options::from(&wm.config(&cx.fs, Session::Sway))
        })
    }
}

struct Effective<'a> {
    schema: &'a str,
    name: &'a str,
    resolved: Option<Resolved>,
    default: Value,
}

impl Effective<'_> {
    fn value(&self) -> &Value {
        self.resolved
            .as_ref()
            .map_or(&self.default, |setting| &setting.value)
    }

    fn on(&self) -> bool {
        *self.value() == Value::Bool(true)
    }

    fn evidence(&self) -> Option<Evidence> {
        self.resolved.as_ref().map(|setting| {
            origin_evidence(
                &setting.origin,
                note(self.schema, self.name, &setting.value),
            )
        })
    }
}

fn finding(
    check: Accessibility,
    severity: Severity,
    tag: Session,
    message: String,
    evidence: Vec<Evidence>,
) -> Finding {
    evidence.into_iter().fold(
        Finding::new(check.id(), severity, message).with_sessions(&[tag]),
        Finding::with_evidence,
    )
}

fn pointing(cx: &Context, facts: &Facts) -> Result<Vec<Proposal>, CheckError> {
    let aids = [
        (
            MOUSE,
            "secondary-click-enabled",
            "simulated secondary click",
            "secondary_click",
        ),
        (MOUSE, "dwell-click-enabled", "hover click", "hover_click"),
        (
            INTERFACE,
            "locate-pointer",
            "Locate Pointer",
            "locate_pointer",
        ),
    ];
    let mut proposals = Vec::new();
    for info in &facts.sessions {
        let mut evidence = Vec::new();
        let mut causes = Vec::new();
        for (schema, key, aid, word) in aids {
            let enabled = facts.switch(info, schema, key);
            if !enabled.on() {
                continue;
            }
            let (binary, marker) = match info.session {
                Session::I3 => (Binary::Flashback, MOUSE_MARKER),
                _ => (Binary::Sway, word),
            };
            let supported = facts.carries(cx, binary, marker)?;
            let mut detail = Vec::new();
            let cause = match info.session {
                Session::I3 if supported => {
                    let module = facts.setting(info, FLASHBACK, "a11y-mouse", Value::Bool(true));
                    if module.on() {
                        continue;
                    }
                    detail.extend(module.evidence());
                    format!("{aid}: gnome-flashback's a11y-mouse module is off")
                }
                Session::I3 => format!("{aid}: gnome-flashback lacks {marker}"),
                _ if supported => {
                    let mut seat_lines =
                        facts.sway(cx).seats.iter().filter(|line| line.key == word);
                    if seat_lines.clone().any(|line| line.value == "enabled") {
                        continue;
                    }
                    detail.extend(seat_lines.next().map(sway::Line::evidence));
                    format!("{aid}: add `seat * {word} enabled` to the sway configuration")
                }
                _ => format!("{aid}: this sway build lacks the {word} seat option"),
            };
            evidence.extend(enabled.evidence());
            evidence.push(binary.evidence(marker, supported));
            evidence.extend(detail);
            causes.push(cause);
        }
        if !causes.is_empty() {
            proposals.push(Proposal::manual(finding(
                Accessibility::Pointing,
                Severity::Info,
                info.session,
                format!("GNOME pointing aids have no effect: {}", causes.join(", ")),
                evidence,
            )));
        }
    }
    Ok(proposals)
}

/// Whether sway's titles and bar follow Large Text: the shipped partial is
/// present, or regolith-inputd carries the follower's marker. `carries`
/// reads a binary for a marker.
fn follower(
    cx: &Context,
    carries: impl Fn(Binary, &str) -> Result<bool, CheckError>,
) -> Result<bool, CheckError> {
    Ok(cx.fs.exists(TEXT_PARTIAL)? || carries(Binary::Inputd, TEXT_MARKER)?)
}

/// A11Y-004's Large Text follower test, for the checks that name what the
/// follower scales (DISP-021).
pub(crate) fn text_follower(cx: &Context) -> Result<bool, CheckError> {
    let binaries = Binaries::default();
    follower(cx, |binary, marker| binaries.carries(cx, binary, marker))
}

fn large_text(cx: &Context, facts: &Facts) -> Result<Vec<Proposal>, CheckError> {
    let Some(info) = facts.session(Session::Sway) else {
        return Ok(Vec::new());
    };
    let factor = facts.setting(info, INTERFACE, "text-scaling-factor", Value::Double(1.0));
    let Some(scale) = factor.value().as_f64().filter(|scale| *scale > 1.0) else {
        return Ok(Vec::new());
    };
    if follower(cx, |binary, marker| facts.carries(cx, binary, marker))? {
        return Ok(Vec::new());
    }
    let mut message = format!(
        "Large Text sets text-scaling-factor to {scale}, but sway draws its own titles and bar and has no follower for this setting."
    );
    if facts.session(Session::I3).is_some() {
        message.push_str(" The X11 session honours the factor through Xft.dpi.");
    }
    let mut evidence: Vec<_> = factor.evidence().into_iter().collect();
    evidence.push(Evidence::file(TEXT_PARTIAL).with_note("Large Text follower is absent"));
    evidence.push(Binary::Inputd.evidence(TEXT_MARKER, false));
    Ok(vec![Proposal::manual(finding(
        Accessibility::LargeText,
        Severity::Info,
        Session::Sway,
        message,
        evidence,
    ))])
}

#[cfg(test)]
mod tests {
    use doctor_core::RootFs;
    use doctor_core::testutil::TempTree;

    use super::*;

    #[test]
    fn direct_check_calls_see_the_current_installed_binary_and_settings() {
        let tree = TempTree::new();
        let spec = doctor_core::session::Spec::of(Session::Sway).unwrap();
        tree.file(spec.session_file, "[Desktop Entry]\n")
            .file("/usr/share/glib-2.0/schemas/gschemas.compiled", "")
            .file(
                "/usr/share/glib-2.0/schemas/a11y.gschema.xml",
                "<schemalist><schema id='org.gnome.desktop.a11y.keyboard' path='/org/gnome/desktop/a11y/keyboard/'>\
                 <key name='stickykeys-enable' type='b'><default>true</default></key>\
                 </schema></schemalist>",
            );
        let cx = Context::new(RootFs::new(tree.root()).unwrap());
        let check = Accessibility::Typing;
        assert!(check.has_file_fixes());
        assert!(check.has_commands());
        let found = check.run(&cx).unwrap();
        assert_eq!(found.len(), 1);
        let fixes = check.fixes(&cx).unwrap();
        assert_eq!(fixes.len(), 1);
        assert_eq!(fixes[0].finding, found[0]);
        tree.file(Binary::Sway.path(), "sticky_keys")
            .file(Binary::Inputd.path(), MIRROR);
        assert!(check.run(&cx).unwrap().is_empty());
        assert!(check.fixes(&cx).unwrap().is_empty());
        assert!(!Accessibility::LargeText.has_file_fixes());
        assert!(!Accessibility::LargeText.has_commands());
    }
}
