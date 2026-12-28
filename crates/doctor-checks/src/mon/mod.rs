//! Monitor colour profiles, calibration, automatic rotation and X primary.

mod launches;
mod outputs;

pub(crate) use outputs::sensor_available;

use std::cell::OnceCell;
use std::collections::BTreeMap;

use doctor_core::fix::Proposal;
use doctor_core::gsettings::{self, SessionInfo, Settings};
use doctor_core::gvariant::Value;
use doctor_core::registry::{CheckRun, Judged};
use doctor_core::session::{Inputs, SessionModel, Spec};
use doctor_core::sqlite::{Database, Row};
use doctor_core::wm::{Config, World};
use doctor_core::{
    Area, Check, CheckError, CheckId, CheckInfo, Context, Evidence, Finding, FixClass, Session,
    Severity, dpkg, rpmdb,
};

use crate::desktop::at;
use crate::power::units;
use crate::session::input_methods::markers;

const BOTH: &[Session] = &[Session::I3, Session::Sway];
const SWAY: &[Session] = &[Session::Sway];
const DISPLAYD: &str = "/usr/bin/regolith-displayd";
const DISPLAYD_UNIT: &str = "regolith-init-displayd.service";
const FLASHBACK: &str = "/usr/bin/gnome-flashback";
const SWAY_BIN: &str = "/usr/bin/sway";
const MAPPING: &str = "/var/lib/colord/mapping.db";

type Read<T> = OnceCell<Result<T, CheckError>>;
type Defaults = BTreeMap<String, (i64, String)>;
type Evaluate = fn(&Context, &Monitor) -> Result<Vec<Finding>, CheckError>;

fn cached<T>(
    input: &Read<T>,
    read: impl FnOnce() -> Result<T, CheckError>,
) -> Result<&T, CheckError> {
    input
        .get_or_init(read)
        .as_ref()
        .map_err(|e| CheckError::Other(e.to_string()))
}

/// Shared inputs. A check that can already decide doesn't read the rest.
#[derive(Default)]
struct Monitor {
    home: Option<String>,
    sessions: Vec<SessionInfo>,
    world: OnceCell<World>,
    i3: OnceCell<Config>,
    sway: OnceCell<Config>,
    inputs: Read<Inputs>,
    i3_model: Read<SessionModel>,
    sway_model: Read<SessionModel>,
    settings: Read<Settings>,
    displayd: Read<[bool; 3]>,
    displayd_blocker: Read<Option<Evidence>>,
    sway_color: Read<bool>,
    flashback_color: Read<bool>,
    defaults: Read<Defaults>,
    i3_loaders: Read<Vec<launches::Loader>>,
    sway_loaders: Read<Vec<launches::Loader>>,
    sway_outputs: OnceCell<Vec<outputs::SwayOutput>>,
    kanshi: Read<Option<doctor_core::kanshi::Kanshi>>,
    monitors: Read<crate::display::monitors::UserMonitors>,
}

impl Monitor {
    fn load(cx: &Context) -> Result<Self, CheckError> {
        Ok(Self {
            home: cx.home.as_ref().map(|p| p.to_string_lossy().into_owned()),
            sessions: gsettings::sessions(&cx.fs)?,
            ..Self::default()
        })
    }

    fn session(&self, session: Session) -> Option<&SessionInfo> {
        self.sessions
            .iter()
            .find(|info| info.session == session && info.installed)
    }

    fn inputs(&self, cx: &Context) -> Result<&Inputs, CheckError> {
        cached(&self.inputs, || Ok(Inputs::read(cx)?))
    }

    fn session_model(&self, cx: &Context, session: Session) -> Result<&SessionModel, CheckError> {
        let input = if session == Session::Sway {
            &self.sway_model
        } else {
            &self.i3_model
        };
        cached(input, || {
            let spec = Spec::of(session).expect("Regolith session");
            Ok(SessionModel::build(self.inputs(cx)?, spec)?)
        })
    }

    fn config(&self, cx: &Context, session: Session) -> &Config {
        let config = if session == Session::Sway {
            &self.sway
        } else {
            &self.i3
        };
        config.get_or_init(|| {
            self.world
                .get_or_init(|| World::read(&cx.fs, self.home.as_deref()))
                .config(&cx.fs, session)
        })
    }

    fn setting(
        &self,
        cx: &Context,
        session: Session,
        schema: &str,
        key: &str,
    ) -> Result<Option<bool>, CheckError> {
        let settings = cached(&self.settings, || {
            Ok(Settings::load(&cx.fs, self.home.as_deref())?)
        })?;
        let Some((schema, key)) = settings.key(schema, key) else {
            return Ok(None);
        };
        let Some(path) = &schema.path else {
            return Ok(None);
        };
        let desktops = &self.session_model(cx, session)?.desktops;
        Ok(match settings.resolve(schema, path, key, desktops).value {
            Value::Bool(value) => Some(value),
            _ => None,
        })
    }

    fn displayd(&self, cx: &Context) -> Result<[bool; 3], CheckError> {
        Ok(*cached(&self.displayd, || displayd_markers(cx))?)
    }

    fn displayd_blocker(&self, cx: &Context) -> Result<Option<Evidence>, CheckError> {
        Ok(cached(&self.displayd_blocker, || {
            let home = self.home.as_deref();
            if let Err(reason) = units::usable(&cx.fs, home, DISPLAYD_UNIT)? {
                return Ok(Some(reason.evidence(DISPLAYD_UNIT)));
            }
            Ok(units::wanted(&cx.fs, home, target(Session::Sway), DISPLAYD_UNIT)?.err())
        })?
        .clone())
    }

    fn sway_color(&self, cx: &Context) -> Result<bool, CheckError> {
        Ok(*cached(&self.sway_color, || {
            Ok(
                markers(&cx.fs, SWAY_BIN, [b"Missing color_profile first argument."])?
                    == Some([true]),
            )
        })?)
    }

    fn loaders(&self, cx: &Context, session: Session) -> Result<&[launches::Loader], CheckError> {
        let input = if session == Session::Sway {
            &self.sway_loaders
        } else {
            &self.i3_loaders
        };
        Ok(cached(input, || launches::read(cx, self, session))?)
    }
}

fn displayd_markers(cx: &Context) -> Result<[bool; 3], CheckError> {
    Ok(markers(
        &cx.fs,
        DISPLAYD,
        [
            b"org.freedesktop.ColorManager",
            b"net.hadess.SensorProxy",
            b"X primary output",
        ],
    )?
    .unwrap_or_default())
}

fn target(session: Session) -> &'static str {
    Spec::of(session)
        .and_then(|spec| spec.user_units)
        .expect("Regolith session target")
        .target
}

fn mapping_defaults(rows: Vec<Row>) -> Defaults {
    let mut defaults = Defaults::new();
    for row in rows {
        let [timestamp, device, profile] = row.values.as_slice() else {
            continue;
        };
        let (Some(timestamp), Some(device), Some(profile)) =
            (timestamp.as_integer(), device.as_text(), profile.as_text())
        else {
            continue;
        };
        if timestamp != 0 && device.starts_with("xrandr-") {
            let current = defaults
                .entry(device.to_owned())
                .or_insert_with(|| (timestamp, profile.to_owned()));
            if timestamp > current.0 {
                *current = (timestamp, profile.to_owned());
            }
        }
    }
    defaults
}

fn read_mapping(cx: &Context) -> Result<Defaults, CheckError> {
    let Some(bytes) = cx.fs.read(MAPPING)? else {
        return Ok(Defaults::new());
    };
    let table = Database::open(bytes, None).and_then(|db| db.table("mappings_v2"));
    match table {
        Ok(rows) => Ok(mapping_defaults(rows)),
        Err(doctor_core::sqlite::Error::NoTable(_)) => Ok(Defaults::new()),
        Err(error) => Err(CheckError::Other(format!("{MAPPING}: {error}"))),
    }
}

fn colord_blocker(cx: &Context, inputs: &Inputs) -> Result<Option<Evidence>, CheckError> {
    let mask = "/etc/systemd/system/colord.service";
    if units::links_to_null(&cx.fs, mask)? {
        return Ok(Some(
            Evidence::file(mask).with_note("colord.service is masked"),
        ));
    }
    if inputs.is_installed("colord") {
        return Ok(None);
    }
    let path = match inputs.system {
        doctor_core::installed::PackageSystem::Dpkg => dpkg::STATUS,
        doctor_core::installed::PackageSystem::Rpm => {
            rpmdb::locate(&cx.fs)?.unwrap_or("/usr/lib/sysimage/rpm/rpmdb.sqlite")
        }
    };
    let line = inputs
        .packages
        .iter()
        .rfind(|p| p.name == "colord")
        .map(|p| p.line)
        .filter(|&line| line != 0);
    Ok(Some(at(path, line, "the colord package is not installed")))
}

fn assignments(cx: &Context, model: &Monitor) -> Result<Vec<Finding>, CheckError> {
    let sessions: Vec<_> = BOTH
        .iter()
        .copied()
        .filter(|&s| model.session(s).is_some())
        .collect();
    if sessions.is_empty() {
        return Ok(Vec::new());
    }
    let defaults = cached(&model.defaults, || read_mapping(cx))?;
    if defaults.is_empty() {
        return Ok(Vec::new());
    }
    let profiles = defaults
        .iter()
        .map(|(device, (_, profile))| format!("{device} -> {profile}"))
        .collect::<Vec<_>>()
        .join(", ");
    let finding = |session: &[Session], kind, message| {
        Finding::new(CheckId::new(Area::Mon, 1), Severity::Warning, message)
            .with_sessions(session)
            .with_evidence(Evidence::file(MAPPING).with_note(format!("{kind}: {profiles}")))
    };
    if let Some(reason) = colord_blocker(cx, model.inputs(cx)?)? {
        return Ok(vec![finding(&sessions, "no-colord",
            "The display profiles assigned in Settings cannot be read because colord is missing or masked.")
            .with_evidence(reason)]);
    }
    let mut findings = Vec::new();
    if sessions.contains(&Session::I3) && model.loaders(cx, Session::I3)?.is_empty() {
        findings.push(finding(&[Session::I3], "x11-unapplied",
            "Nothing applies the assigned display profiles in X11. Stock GNOME Flashback has no colour manager, Regolith's Flashback handles Night Light only, and gnome-settings-daemon dropped ICC profile application in GNOME 43."));
    }
    if sessions.contains(&Session::Sway) {
        let [color, ..] = model.displayd(cx)?;
        let issue = if !color {
            Some((
                "no-displayd-support",
                "This regolith-displayd build cannot apply the assigned display profiles in sway.",
                Evidence::file(DISPLAYD).with_note("the colour marker is missing"),
            ))
        } else if let Some(reason) = model.displayd_blocker(cx)? {
            Some((
                "displayd-off",
                "The sway session cannot start regolith-displayd to apply the assigned display profiles.",
                reason,
            ))
        } else if !model.sway_color(cx)? {
            Some((
                "sway-too-old",
                "This sway build does not support the color_profile output command regolith-displayd needs.",
                Evidence::file(SWAY_BIN).with_note("the color_profile marker is missing"),
            ))
        } else {
            None
        };
        if let Some((kind, message, evidence)) = issue {
            findings.push(finding(SWAY, kind, message).with_evidence(evidence));
        }
    }
    Ok(findings)
}

struct MonitorCheck {
    info: CheckInfo,
    evaluate: Evaluate,
}

impl Check for MonitorCheck {
    fn info(&self) -> CheckInfo {
        self.info
    }

    fn run(&self, cx: &Context) -> Result<Vec<Finding>, CheckError> {
        (self.evaluate)(cx, &Monitor::load(cx)?)
    }

    fn judge_in(&self, cx: &Context, run: &mut CheckRun) -> Result<Judged, CheckError> {
        Ok(Judged {
            findings: (self.evaluate)(cx, run.model(|| Monitor::load(cx))?)?,
            ..Judged::default()
        })
    }

    fn fixes_in(&self, cx: &Context, run: &mut CheckRun) -> Result<Vec<Proposal>, CheckError> {
        Ok(self
            .judge_in(cx, run)?
            .findings
            .into_iter()
            .map(Proposal::manual)
            .collect())
    }
}

pub(crate) fn checks() -> Vec<Box<dyn Check>> {
    let checks: [(u16, &[Session], &str, Evaluate); 5] = [
        (
            1,
            BOTH,
            "Assigned display profiles do not take effect",
            assignments,
        ),
        (
            2,
            SWAY,
            "Displayd replaces a sway colour profile",
            outputs::manual_profiles,
        ),
        (
            3,
            BOTH,
            "Calibration loaders conflict or have limited effect",
            launches::check,
        ),
        (
            4,
            BOTH,
            "Automatic rotation is unavailable or replaces a transform",
            outputs::rotation,
        ),
        (
            5,
            BOTH,
            "Xwayland misses the saved primary display",
            outputs::primary,
        ),
    ];
    checks
        .into_iter()
        .map(|(number, sessions, title, evaluate)| {
            Box::new(MonitorCheck {
                info: CheckInfo {
                    id: CheckId::new(Area::Mon, number),
                    title,
                    sessions,
                    fix_class: FixClass::ReportOnly,
                },
                evaluate,
            }) as Box<dyn Check>
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use doctor_core::sqlite::Value::{Integer, Text};
    use doctor_core::testutil::{TempTree, sqlite_table};

    #[test]
    fn assignments_choose_the_newest_nonzero_timestamp_per_xrandr_device() {
        let row = |timestamp, device: &str, profile: &str| Row {
            rowid: 0,
            values: vec![
                Integer(timestamp),
                Text(device.into()),
                Text(profile.into()),
            ],
        };
        assert_eq!(
            mapping_defaults(vec![
                row(2, "xrandr-proof", "earlier"),
                row(7, "xrandr-proof", "current"),
                row(3, "xrandr-proof", "stale"),
                row(0, "xrandr-proof", "deleted"),
                row(20, "cups-proof", "paper"),
                row(40, "XRANDR-proof", "uppercase"),
                row(0, "xrandr-retired", "deleted"),
                row(-1, "xrandr-spare", "backup"),
                Row {
                    rowid: 0,
                    values: vec![Integer(10)],
                },
                Row {
                    rowid: 0,
                    values: vec![
                        Text("invalid".into()),
                        Text("xrandr-proof".into()),
                        Text("ignored".into()),
                    ],
                },
            ]),
            BTreeMap::from([
                ("xrandr-proof".into(), (7, "current".into())),
                ("xrandr-spare".into(), (-1, "backup".into())),
            ])
        );
    }

    #[test]
    fn displayd_capabilities_are_detectable_in_non_utf8_bytes() {
        let tree = TempTree::new();
        let cx = Context::new(doctor_core::RootFs::new(tree.root()).unwrap());
        assert_eq!(displayd_markers(&cx).unwrap(), [false; 3]);
        tree.file(
            DISPLAYD,
            b"\xffnet.hadess.SensorProxy\0X primary output\xfe",
        );
        assert_eq!(displayd_markers(&cx).unwrap(), [false, true, true]);
    }

    #[test]
    fn monitor_checks_share_session_state_and_return_manual_proposals() {
        let tree = TempTree::new();
        let desktop = "/usr/share/wayland-sessions/regolith-wayland.desktop";
        tree.file(desktop, "[Desktop Entry]\nName=Regolith on Wayland\n")
            .file(
                MAPPING,
                sqlite_table(
                    "mappings_v2",
                    vec![vec![
                        Integer(4),
                        Text("xrandr-studio".into()),
                        Text("studio-grade".into()),
                    ]],
                ),
            );
        let cx = Context::new(doctor_core::RootFs::new(tree.root()).unwrap());
        let mut shared = CheckRun::default();
        let checks = checks();
        let expected = checks[0].run(&cx).unwrap();
        assert_eq!(expected.len(), 1);
        assert_eq!(
            checks[0].judge_in(&cx, &mut shared).unwrap().findings,
            expected
        );
        assert_eq!(
            checks[0].fixes_in(&cx, &mut shared).unwrap(),
            [Proposal::manual(expected[0].clone())]
        );
        assert!(
            shared
                .model::<Monitor>(|| panic!("missing model"))
                .unwrap()
                .sway_outputs
                .get()
                .is_none()
        );

        std::fs::remove_file(tree.path(desktop)).unwrap();
        assert!(checks[0].run(&cx).unwrap().is_empty());
        assert_eq!(
            checks[0].judge_in(&cx, &mut shared).unwrap().findings,
            expected
        );
        assert!(
            checks[4]
                .judge_in(&cx, &mut shared)
                .unwrap()
                .findings
                .is_empty()
        );
        let model = shared.model::<Monitor>(|| panic!("missing model")).unwrap();
        assert!(model.sway.get().is_some());
        assert!(model.monitors.get().is_some());
    }
}
