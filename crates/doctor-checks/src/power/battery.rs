//! Battery policy and warning coverage shared by the two Regolith sessions.

mod policy;

use std::cell::OnceCell;
use std::collections::BTreeMap;

use doctor_core::fix::Proposal;
use doctor_core::session::join;
use doctor_core::session::notification_chain::Chain;
use doctor_core::wm::{self, base_name};
use doctor_core::{
    CheckError, CheckId, Evidence, FileKind, FixClass, FsError, RootFs, Session, Severity,
};

use crate::session::{duplicate_autostart as starts, notify};

use super::keys::{POWERD_BINARY, has_marker};
use super::{
    BatteryPolicy, BatteryWarningsMissing, BatteryWarningsTwice, Facts, GSD_POWER_UNIT, finding,
    units,
};

const UPOWERD: &str = "/usr/libexec/upowerd";
const GSD_TARGET: &str = "org.gnome.SettingsDaemon.Power.target";
const GSD_BINARY: &str = "/usr/libexec/gsd-power";
const POWERSUPPLY: &str = "/sys/class/power_supply";
const BATTERY_MARKER: &str = "Battery warnings unavailable";
const DEVICE_MARKER: &str = "Connected device battery is low";
const NOTIFIERS: &[&str] = &[
    "xfce4-power-manager",
    "mate-power-manager",
    "cbatticon",
    "batsignal",
    "poweralertd",
    "i3-battery-popup",
];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Group {
    G1,
    G2,
    G3,
    G4,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Build {
    group: Group,
    dropins: bool,
}

impl Build {
    fn from_bytes(bytes: &[u8]) -> Self {
        let group = if !has_marker(bytes, "AllowRiskyCriticalPowerAction") {
            Group::G1
        } else if has_marker(bytes, "is unavailable, falling back") {
            Group::G4
        } else if has_marker(bytes, "Sleep() is not available, using PowerOff instead") {
            Group::G3
        } else {
            Group::G2
        };
        Self {
            group,
            dropins: has_marker(bytes, "UPower.conf.d"),
        }
    }
}

type Read<T> = OnceCell<Result<T, String>>;

fn read_once<T, E: std::fmt::Display>(
    cache: &Read<T>,
    read: impl FnOnce() -> Result<T, E>,
) -> Result<&T, CheckError> {
    cache
        .get_or_init(|| read().map_err(|error| error.to_string()))
        .as_ref()
        .map_err(|error| CheckError::Other(error.clone()))
}

/// Each input is loaded on demand and shared across the battery checks.
#[derive(Default)]
pub(super) struct Cache {
    build: Read<Option<Build>>,
    policy: Read<Vec<Issue>>,
    warners: Read<Warners>,
    notification: Read<Notification>,
}

impl Cache {
    fn build(&self, facts: &Facts) -> Result<Option<Build>, CheckError> {
        if facts.judged.is_empty() {
            return Ok(None);
        }
        Ok(*read_once(&self.build, || {
            facts
                .fs
                .read(UPOWERD)
                .map(|bytes| bytes.map(|bytes| Build::from_bytes(&bytes)))
        })?)
    }

    fn warners(&self, facts: &Facts) -> Result<&Warners, CheckError> {
        read_once(&self.warners, || Warners::read(facts))
    }

    fn notification(&self, facts: &Facts) -> Result<&Notification, CheckError> {
        read_once(&self.notification, || {
            let models: Vec<_> = facts.judged.iter().map(|j| j.model.clone()).collect();
            let chain = Chain::read(&facts.inputs, &models)?;
            let deferred = notify::deferred(&facts.inputs, &chain)?;
            Ok::<_, CheckError>(Notification { chain, deferred })
        })
    }
}

struct Notification {
    chain: Chain,
    deferred: Vec<Session>,
}

fn x11_problem(fs: &RootFs, home: Option<&str>) -> Result<Option<Evidence>, FsError> {
    for name in [GSD_POWER_UNIT, GSD_TARGET] {
        if let Some(path) = units::mask(fs, home, name)? {
            return Ok(Some(
                Evidence::file(path).with_note(format!("{name} is masked")),
            ));
        }
    }
    Ok((fs.kind(GSD_BINARY)? != FileKind::File).then(|| {
        Evidence::file(GSD_BINARY).with_note("GNOME Settings Daemon's power plugin is missing")
    }))
}

#[derive(Default)]
struct Warners {
    x11: Option<Result<(), Evidence>>,
    sway: Option<Result<bool, Evidence>>,
}

impl Warners {
    fn read(facts: &Facts) -> Result<Self, CheckError> {
        let x11 = if facts.x11_requires_power {
            Some(x11_problem(&facts.fs, facts.home.as_deref())?.map_or(Ok(()), Err))
        } else {
            None
        };
        let sway = if facts.session(Session::Sway).is_some() {
            Some(if let Some(problem) = facts.powerd_problem()? {
                Err(problem)
            } else {
                let bytes = facts.keys.binary(&facts.fs)?;
                if has_marker(bytes, BATTERY_MARKER) {
                    Ok(has_marker(bytes, DEVICE_MARKER))
                } else {
                    Err(Evidence::file(POWERD_BINARY)
                        .with_note("This powerd build has no battery warning module"))
                }
            })
        } else {
            None
        };
        Ok(Self { x11, sway })
    }

    fn usable(&self, session: Session) -> bool {
        match session {
            Session::I3 => matches!(self.x11, Some(Ok(()))),
            Session::Sway => matches!(self.sway, Some(Ok(_))),
            _ => false,
        }
    }
}

struct Issue {
    kind: &'static str,
    severity: Severity,
    message: String,
    evidence: Vec<Evidence>,
}

impl Issue {
    fn report(&self, id: CheckId, session: Session, advice: &str) -> Proposal {
        Proposal::manual(finding(
            id,
            self.severity,
            session,
            self.kind,
            self.message.clone(),
            self.evidence.clone(),
            FixClass::ReportOnly,
            advice,
        ))
    }
}

pub(super) fn pwr011(facts: &Facts) -> Result<Vec<Proposal>, CheckError> {
    let Some(build) = facts.battery.build(facts)? else {
        return Ok(Vec::new());
    };
    let issues = read_once(&facts.battery.policy, || policy::read(&facts.fs, build))?;
    Ok(facts
        .judged
        .iter()
        .flat_map(|j| {
            issues.iter().map(|issue| {
                issue.report(
                    BatteryPolicy::ID,
                    j.info.session,
                    "Review the UPower and sleep settings identified in the evidence.",
                )
            })
        })
        .collect())
}

fn missing(session: Session, kind: &'static str, name: &str, evidence: &Evidence) -> Proposal {
    Issue {
        kind,
        severity: Severity::Warning,
        message: format!("{name} cannot provide battery warnings in {session}"),
        evidence: vec![evidence.clone(), evidence.clone()],
    }
    .report(
        BatteryWarningsMissing::ID,
        session,
        "Restore the session's battery warning component.",
    )
}

fn device_scope(fs: &RootFs) -> Result<Option<String>, FsError> {
    for entry in fs.read_dir(POWERSUPPLY)? {
        let path = join(&join(POWERSUPPLY, &entry), "scope");
        if fs
            .read_to_string(&path)?
            .is_some_and(|scope| scope.trim() == "Device")
        {
            return Ok(Some(path));
        }
    }
    Ok(None)
}

pub(super) fn pwr013(facts: &Facts) -> Result<Vec<Proposal>, CheckError> {
    if facts.battery.build(facts)?.is_none() {
        return Ok(Vec::new());
    }
    let warners = facts.battery.warners(facts)?;
    let deferred = &facts.battery.notification(facts)?.deferred;
    let mut out = Vec::new();
    if facts.session(Session::I3).is_some() && !deferred.contains(&Session::I3) {
        if let Some(Err(evidence)) = &warners.x11 {
            out.push(missing(
                Session::I3,
                "x11",
                "GNOME Settings Daemon's power plugin",
                evidence,
            ));
        }
    }
    if !deferred.contains(&Session::Sway) {
        match &warners.sway {
            Some(Err(evidence)) => {
                out.push(missing(Session::Sway, "sway", "regolith-powerd", evidence))
            }
            Some(Ok(false)) if warners.usable(Session::I3) => {
                if let Some(scope) = device_scope(&facts.fs)? {
                    out.push(Issue {
                        kind: "devices",
                        severity: Severity::Info,
                        message: "Only the i3 session's power component warns about connected devices".into(),
                        evidence: vec![Evidence::file(scope).with_note("Device"), Evidence::file(POWERD_BINARY)],
                    }.report(BatteryWarningsMissing::ID, Session::Sway, "Use a powerd build with device battery warnings for sway coverage."));
                }
            }
            _ => {}
        }
    }
    Ok(out)
}

fn notifier(words: &[String]) -> Option<&str> {
    let program = base_name(words.first()?);
    if NOTIFIERS.contains(&program) {
        return Some(program);
    }
    let notify = words
        .iter()
        .position(|word| base_name(word) == "notify-send")?;
    words
        .iter()
        .enumerate()
        .any(|(index, word)| index != notify && word.to_ascii_lowercase().contains("battery"))
        .then_some("notify-send")
}

pub(super) fn pwr012(facts: &Facts) -> Result<Vec<Proposal>, CheckError> {
    if facts.battery.build(facts)?.is_none() {
        return Ok(Vec::new());
    }
    let warners = facts.battery.warners(facts)?;
    let notification = facts.battery.notification(facts)?;
    let eligible: Vec<_> = notification
        .chain
        .sessions
        .iter()
        .filter(|s| warners.usable(s.session) && !notification.deferred.contains(&s.session))
        .collect();
    if eligible.is_empty() {
        return Ok(Vec::new());
    }
    let mut unit_starts = BTreeMap::new();
    starts::unit_starts(&facts.fs, facts.home.as_deref(), true, |words, at, _| {
        if let Some(name) = notifier(&words) {
            unit_starts.entry(name.to_owned()).or_insert(at);
        }
    })?;
    let wm = wm::World::read(&facts.fs, facts.home.as_deref());
    let mut out = Vec::new();
    for session in eligible {
        let mut programs = unit_starts.clone();
        let mut record = |words: Vec<String>, at: Evidence| {
            if let Some(name) = notifier(&words) {
                programs.entry(name.to_owned()).or_insert(at);
            }
        };
        starts::wm_starts(&wm.config(&facts.fs, session.session), &mut record);
        for item in session.autostart.iter().filter(|item| item.started()) {
            if let Some((words, at)) = item.winner.as_ref().and_then(starts::desktop_start) {
                record(words, at);
            }
        }
        for (name, at) in programs {
            let advice = if matches!(name.as_str(), "xfce4-power-manager" | "mate-power-manager") {
                "Disable the extra battery notifier if you want only Regolith's warning. See also PWR-001 and PWR-009."
            } else {
                "Disable the extra battery notifier if you want only Regolith's warning."
            };
            out.push(
                Issue {
                    kind: "notifier",
                    severity: Severity::Warning,
                    message: format!(
                        "{name} can repeat Regolith's battery warnings in {}",
                        session.session
                    ),
                    evidence: vec![at, Evidence::default().with_note(name)],
                }
                .report(BatteryWarningsTwice::ID, session.session, advice),
            );
        }
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use doctor_core::testutil::TempTree;

    #[test]
    fn upower_binary_distinguishes_policy_generation_and_overlay_support() {
        for (bytes, group, dropins) in [
            (b"\0metadata\xfe".as_slice(), Group::G1, false),
            (b"\0AllowRiskyCriticalPowerAction\xff", Group::G2, false),
            (b"UPower.conf.d\0AllowRiskyCriticalPowerAction", Group::G2, true),
            (b"AllowRiskyCriticalPowerAction\0Sleep() is not available, using PowerOff instead", Group::G3, false),
            (b"AllowRiskyCriticalPowerAction\0Sleep() is not available, using PowerOff instead\0is unavailable, falling back", Group::G4, false),
        ] {
            assert_eq!(Build::from_bytes(bytes), Build { group, dropins });
        }
    }

    #[test]
    fn battery_program_matching_uses_the_executable_and_notification_words() {
        fn recognize_notifier(words: &[&str]) -> Option<String> {
            notifier(
                &words
                    .iter()
                    .map(|word| (*word).to_owned())
                    .collect::<Vec<_>>(),
            )
            .map(str::to_owned)
        }
        for name in NOTIFIERS {
            assert_eq!(
                recognize_notifier(&[&format!("/usr/bin/{name}")]).as_deref(),
                Some(*name)
            );
        }
        assert_eq!(recognize_notifier(&["poweralertd-preview"]), None);
        assert_eq!(recognize_notifier(&["start-profile", "batsignal"]), None);
        assert_eq!(
            recognize_notifier(&["notify-send", "Refresh complete"]),
            None
        );
        assert_eq!(
            recognize_notifier(&["runner", "/usr/bin/notify-send", "Inspect bAtTeRy status"])
                .as_deref(),
            Some("notify-send")
        );
    }

    #[test]
    fn masking_the_power_target_leaves_the_service_lookup_unmasked() {
        let tree = TempTree::new();
        tree.file(GSD_BINARY, "example gsd-power executable");
        let fs = RootFs::new(tree.root()).unwrap();
        assert_eq!(x11_problem(&fs, None).unwrap(), None);
        let target = "/etc/systemd/user/org.gnome.SettingsDaemon.Power.target";
        tree.file(target, "");
        let evidence = x11_problem(&fs, None).unwrap().unwrap();
        assert_eq!(evidence.path.as_deref(), Some(target));
        assert!(units::mask(&fs, None, GSD_POWER_UNIT).unwrap().is_none());
    }

    #[test]
    fn warner_eligibility_is_specific_to_the_regolith_session() {
        let absent = Warners::default();
        assert!(!absent.usable(Session::I3));
        assert!(!absent.usable(Session::Sway));
        let active = Warners {
            x11: Some(Ok(())),
            sway: Some(Ok(false)),
        };
        assert!(active.usable(Session::I3));
        assert!(active.usable(Session::Sway));
        assert!(!active.usable(Session::Gnome));
    }
}
