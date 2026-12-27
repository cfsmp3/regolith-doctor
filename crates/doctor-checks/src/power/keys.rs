//! File-based power, suspend and hibernate key checks.

use std::cell::OnceCell;
use std::collections::BTreeMap;

use doctor_core::fix::Proposal;
use doctor_core::gsettings::{IgnoreReason, Resolved, SessionInfo};
use doctor_core::gvariant::Value;
use doctor_core::os_release;
use doctor_core::wm::bind::{BindKind, Identity, keysym};
use doctor_core::wm::{Binding, Config, Wm, World};
use doctor_core::{CheckError, Evidence, FixClass, RootFs, Session, Severity};

use crate::wm::{comment_out, line_evidence, proposal};

use super::logind::{self, Assignment};
use super::{
    BlockedPowerAction, FLASHBACK, FLASHBACK_COMPONENT, Facts, LogindKeys, POWER, PowerBinding,
    VmShutdown, finding, setting_evidence,
};

const POWER_BUTTON: &str = "power-button-action";
const END_SESSION_DIALOG: &str = "end-session-dialog";
const MEDIA_KEYS: &str = "org.gnome.SettingsDaemon.MediaKeys";
pub(super) const POWERD_BINARY: &str = "/usr/bin/regolith-powerd";
const POWERD_MARKER: &str = "nop regolith-powerd power-key";
const MACHINE_INFO: &str = "/etc/machine-info";
const POWER_KEY: &str = "XF86PowerOff";

type Assignments = BTreeMap<&'static str, Assignment>;

pub(super) fn has_marker(bytes: &[u8], marker: &str) -> bool {
    let marker = marker.as_bytes();
    bytes.windows(marker.len()).any(|window| window == marker)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Build {
    Classic,
    Current,
}

impl Build {
    fn from_bytes(bytes: &[u8]) -> Self {
        if has_marker(bytes, POWERD_MARKER) {
            Self::Current
        } else {
            Self::Classic
        }
    }

    fn evidence(self) -> Evidence {
        let state = match self {
            Self::Classic => "absent (classic)",
            Self::Current => "present (current)",
        };
        Evidence::file(POWERD_BINARY).with_note(format!("Marker `{POWERD_MARKER}` {state}"))
    }
}

/// Inputs read on demand for the selected key checks in a single run.
#[derive(Default)]
pub(super) struct Inputs {
    binary: OnceCell<Result<Vec<u8>, String>>,
    powerd: OnceCell<Result<bool, String>>,
    chassis: OnceCell<Result<Option<u32>, String>>,
    sway: OnceCell<(World, Config)>,
}

impl Inputs {
    pub(super) fn binary(&self, fs: &RootFs) -> Result<&[u8], CheckError> {
        self.binary
            .get_or_init(|| {
                fs.read(POWERD_BINARY)
                    .map(Option::unwrap_or_default)
                    .map_err(|err| err.to_string())
            })
            .as_deref()
            .map_err(|err| CheckError::Other(err.clone()))
    }

    fn build(&self, fs: &RootFs) -> Result<Build, CheckError> {
        Ok(Build::from_bytes(self.binary(fs)?))
    }

    fn powerd(&self, facts: &Facts) -> Result<bool, CheckError> {
        if facts.session(Session::Sway).is_none() {
            return Ok(false);
        }
        self.powerd
            .get_or_init(|| {
                facts
                    .powerd_problem()
                    .map(|problem| problem.is_none())
                    .map_err(|err| err.to_string())
            })
            .as_ref()
            .copied()
            .map_err(|err| CheckError::Other(err.clone()))
    }

    fn vm_line(&self, fs: &RootFs) -> Result<Option<u32>, CheckError> {
        self.chassis
            .get_or_init(|| {
                fs.read_to_string(MACHINE_INFO)
                    .map(|text| vm_line(text.as_deref().unwrap_or_default()))
                    .map_err(|err| err.to_string())
            })
            .as_ref()
            .copied()
            .map_err(|err| CheckError::Other(err.clone()))
    }

    fn sway(&self, facts: &Facts) -> &(World, Config) {
        self.sway.get_or_init(|| {
            let world = World::read(&facts.fs, facts.home.as_deref());
            let config = world.config(&facts.fs, Session::Sway);
            (world, config)
        })
    }
}

fn vm_line(text: &str) -> Option<u32> {
    let (index, value) = text
        .lines()
        .enumerate()
        .filter_map(|(index, line)| {
            let (name, value) = os_release::parse_line(line)?;
            (name == "CHASSIS").then_some((index, value))
        })
        .last()?;
    (value == "vm").then_some(index as u32 + 1)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Action {
    Suspend,
    Hibernate,
    Interactive,
    Nothing,
}

impl Action {
    fn name(self) -> &'static str {
        match self {
            Self::Suspend => "suspend",
            Self::Hibernate => "hibernate",
            Self::Interactive => "interactive",
            Self::Nothing => "nothing",
        }
    }

    fn permission(self) -> Option<&'static str> {
        match self {
            Self::Suspend => Some("AllowSuspend"),
            Self::Hibernate => Some("AllowHibernation"),
            Self::Interactive | Self::Nothing => None,
        }
    }

    fn classic_effect(self) -> &'static str {
        match self {
            Self::Suspend => "runs systemctl suspend",
            Self::Hibernate => "runs systemctl hibernate",
            Self::Interactive => "opens the shutdown confirmation prompt",
            Self::Nothing => "has no effect",
        }
    }
}

fn action(facts: &Facts, info: &SessionInfo) -> Option<(Action, Resolved)> {
    let resolved = facts.setting(info, POWER, POWER_BUTTON)?;
    if resolved
        .ignored
        .iter()
        .any(|entry| matches!(entry.reason, IgnoreReason::Invalid(_)))
    {
        return None;
    }
    let Value::String(value) = &resolved.value else {
        return None;
    };
    let action = match value.as_str() {
        "suspend" => Action::Suspend,
        "hibernate" => Action::Hibernate,
        "interactive" => Action::Interactive,
        "nothing" => Action::Nothing,
        _ => return None,
    };
    Some((action, resolved))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Key {
    Power,
    Suspend,
    Hibernate,
}

struct KeySetting {
    name: &'static str,
    default: &'static str,
}

impl Key {
    const ALL: [Self; 3] = [Self::Power, Self::Suspend, Self::Hibernate];

    fn keysym(self) -> &'static str {
        match self {
            Self::Power => POWER_KEY,
            Self::Suspend => "XF86Sleep",
            Self::Hibernate => "XF86Suspend",
        }
    }

    fn for_binding(binding: &Binding) -> Option<Self> {
        let (_, value) = keysym(&binding.key)?;
        Self::ALL
            .into_iter()
            .find(|key| keysym(key.keysym()).is_some_and(|(_, candidate)| candidate == value))
    }

    fn short(self) -> KeySetting {
        match self {
            Self::Power => KeySetting {
                name: "HandlePowerKey",
                default: "poweroff",
            },
            Self::Suspend => KeySetting {
                name: "HandleSuspendKey",
                default: "suspend",
            },
            Self::Hibernate => KeySetting {
                name: "HandleHibernateKey",
                default: "hibernate",
            },
        }
    }

    fn long(self) -> KeySetting {
        match self {
            Self::Power => KeySetting {
                name: "HandlePowerKeyLongPress",
                default: "ignore",
            },
            Self::Suspend => KeySetting {
                name: "HandleSuspendKeyLongPress",
                default: "hibernate",
            },
            Self::Hibernate => KeySetting {
                name: "HandleHibernateKeyLongPress",
                default: "ignore",
            },
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Owner {
    Logind,
    MediaKeys,
    Powerd,
}

/// The active session's key inhibitor applies to presses of either length.
fn owner(session: Session, media_keys: bool, sway_powerd: bool, key: Key) -> Owner {
    match session {
        Session::I3 if media_keys => Owner::MediaKeys,
        Session::Sway if sway_powerd && key == Key::Power => Owner::Powerd,
        _ => Owner::Logind,
    }
}

fn standing_bindings(config: &Config) -> impl Iterator<Item = (&Binding, Key)> {
    config
        .bindings
        .iter()
        .enumerate()
        .filter_map(|(index, binding)| {
            if binding.kind != BindKind::Bindsym || binding.mode != "default" {
                return None;
            }
            let key = Key::for_binding(binding)?;
            let replaced = config.bindings[index + 1..]
                .iter()
                .any(|later| binding.same_key(later, Wm::Sway));
            (!replaced).then_some((binding, key))
        })
}

fn powerd_candidate(binding: &Binding, key: Key) -> bool {
    key == Key::Power
        && binding.modifiers.is_empty()
        && matches!(&binding.identity, Identity::Sway { input, .. } if input == "*")
        && ![
            "--release",
            "--inhibited",
            "--to-code",
            "--border",
            "--whole-window",
            "--exclude-titlebar",
        ]
        .iter()
        .any(|flag| binding.has_flag(flag))
}

pub(super) fn pwr007(facts: &Facts) -> Result<Vec<Proposal>, CheckError> {
    let Some(sway) = facts.session(Session::Sway) else {
        return Ok(Vec::new());
    };
    if !facts.keys.powerd(facts)? {
        return Ok(Vec::new());
    }
    let Some((action, resolved)) = action(facts, &sway.info) else {
        return Ok(Vec::new());
    };
    let (world, config) = facts.keys.sway(facts);
    let mut out = Vec::new();
    for (binding, _) in
        standing_bindings(config).filter(|(binding, key)| powerd_candidate(binding, *key))
    {
        let build = facts.keys.build(&facts.fs)?;
        let name = action.name();
        let (severity, kind, message) = match (build, binding.has_flag("--locked")) {
            (Build::Classic, true) => (
                Severity::Info,
                "power-key-locked-only",
                format!(
                    "{POWER_KEY} still runs this binding on the lock screen only. When unlocked, power-button-action={name} {}.",
                    action.classic_effect()
                ),
            ),
            (Build::Classic, false) => (
                Severity::Warning,
                "power-key-replaced",
                format!(
                    "Classic regolith-powerd removes this {POWER_KEY} binding on startup and reload. With power-button-action={name}, the key {}.",
                    action.classic_effect()
                ),
            ),
            (Build::Current, _) => (
                Severity::Warning,
                "power-key-replaced",
                format!(
                    "Current regolith-powerd removes this {POWER_KEY} binding on startup and reload. Its own locked binding handles power-button-action={name} at each press."
                ),
            ),
        };
        let file = &config.files[binding.file];
        let can_edit = severity == Severity::Warning && world.in_home(&file.path);
        let advice = if can_edit {
            "Comment out this binding, then add a modifier or move the command to a different key."
        } else {
            "Add a modifier or move the command to a different key to use it while unlocked."
        };
        let report = finding(
            PowerBinding::ID,
            severity,
            Session::Sway,
            kind,
            message,
            vec![
                line_evidence(config, binding.file, binding.line),
                setting_evidence(&resolved, POWER, POWER_BUTTON),
                build.evidence(),
            ],
            if can_edit {
                FixClass::Guided
            } else {
                FixClass::ReportOnly
            },
            advice,
        );
        let edits = can_edit.then(|| vec![comment_out(file, &file.lines[binding.line])]);
        out.push(proposal(report, edits));
    }
    Ok(out)
}

pub(super) fn sleep_boolean(value: &str) -> Option<bool> {
    match value {
        "yes" | "true" | "on" | "1" => Some(true),
        "no" | "false" | "off" | "0" => Some(false),
        _ => None,
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Handler {
    Classic,
    Current,
    X11,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Blocked {
    ClassicSleep,
    CurrentFallback,
    X11Fallback,
    X11Dialog,
}

fn blocked(
    handler: Handler,
    action: Action,
    vm: bool,
    sleep_off: bool,
    dialog_off: bool,
) -> Option<Blocked> {
    if vm && handler != Handler::Classic {
        return None;
    }
    match (handler, action) {
        (_, Action::Nothing) => None,
        (Handler::X11, Action::Interactive) => dialog_off.then_some(Blocked::X11Dialog),
        (_, Action::Interactive) => None,
        _ if !sleep_off => None,
        (Handler::Classic, _) => Some(Blocked::ClassicSleep),
        (Handler::Current, _) => Some(Blocked::CurrentFallback),
        (Handler::X11, _) if dialog_off => Some(Blocked::X11Dialog),
        (Handler::X11, _) => Some(Blocked::X11Fallback),
    }
}

pub(super) fn pwr008(facts: &Facts) -> Result<Vec<Proposal>, CheckError> {
    let mut out = Vec::new();
    let mut sleep: Option<Assignments> = None;
    for judged in &facts.judged {
        let info = &judged.info;
        let Some((action, resolved)) = action(facts, info) else {
            continue;
        };
        if action == Action::Nothing {
            continue;
        }
        let powerd = info.session == Session::Sway && facts.keys.powerd(facts)?;
        let (handler, build) =
            match owner(info.session, info.requires(MEDIA_KEYS), powerd, Key::Power) {
                Owner::Logind => continue,
                Owner::MediaKeys => (Handler::X11, None),
                Owner::Powerd => {
                    let build = facts.keys.build(&facts.fs)?;
                    let handler = match build {
                        Build::Classic => Handler::Classic,
                        Build::Current => Handler::Current,
                    };
                    (handler, Some(build))
                }
            };
        let vm = handler != Handler::Classic && facts.keys.vm_line(&facts.fs)?.is_some();
        if vm {
            continue;
        }
        let refusal = if let Some(permission) = action.permission() {
            if sleep.is_none() {
                sleep = Some(logind::assignments(
                    &facts.fs,
                    "sleep.conf",
                    "Sleep",
                    &["AllowSuspend", "AllowHibernation"],
                    |value| sleep_boolean(value).is_some(),
                )?);
            }
            sleep
                .as_ref()
                .and_then(|settings| settings.get(permission))
                .filter(|assignment| sleep_boolean(&assignment.value) == Some(false))
                .map(|assignment| (permission, assignment))
        } else {
            None
        };
        let dialog = (handler == Handler::X11 && info.requires(FLASHBACK_COMPONENT))
            .then(|| facts.setting(info, FLASHBACK, END_SESSION_DIALOG))
            .flatten()
            .filter(|setting| setting.value == Value::Bool(false));
        let Some(outcome) = blocked(handler, action, vm, refusal.is_some(), dialog.is_some())
        else {
            continue;
        };
        let (severity, kind, consequence) = match outcome {
            Blocked::ClassicSleep => (
                Severity::Error,
                "power-key-sleep-blocked",
                "The classic powerd command fails silently.",
            ),
            Blocked::CurrentFallback => (
                Severity::Info,
                "power-key-sleep-fallback",
                "Powerd opens the shutdown prompt instead.",
            ),
            Blocked::X11Fallback => (
                Severity::Info,
                "power-key-sleep-fallback",
                "Media-keys requests the end-session dialog instead.",
            ),
            Blocked::X11Dialog => (
                Severity::Error,
                "power-key-dialog-disabled",
                "The session requires gnome-flashback, but its end-session dialog is off, so the request aborts.",
            ),
        };
        let mut evidence = Vec::new();
        let mut message = format!("{POWER_BUTTON}={}. ", action.name());
        if let Some((permission, assignment)) = refusal {
            message.push_str(&format!(
                "{permission}={} disables this sleep action. ",
                assignment.value
            ));
            evidence.push(assignment.evidence());
        } else {
            evidence.push(Evidence::file(info.session_file));
        }
        message.push_str(consequence);
        evidence.push(setting_evidence(&resolved, POWER, POWER_BUTTON));
        if let Some(dialog) = dialog {
            evidence.push(setting_evidence(&dialog, FLASHBACK, END_SESSION_DIALOG));
        }
        if let Some(build) = build {
            evidence.push(build.evidence());
        }
        let advice = if refusal.is_some() {
            "Choose a different power-button-action or have the administrator enable this action in sleep.conf."
        } else {
            "Enable end-session-dialog in gnome-flashback or choose a different power-button-action."
        };
        out.push(Proposal::manual(finding(
            BlockedPowerAction::ID,
            severity,
            info.session,
            kind,
            message,
            evidence,
            FixClass::ReportOnly,
            advice,
        )));
    }
    Ok(out)
}

pub(super) fn pwr009(facts: &Facts) -> Result<Vec<Proposal>, CheckError> {
    if facts.judged.is_empty() {
        return Ok(Vec::new());
    }
    let names: Vec<_> = Key::ALL
        .into_iter()
        .flat_map(|key| [key.short().name, key.long().name])
        .collect();
    let settings = logind::assignments(&facts.fs, "logind.conf", "Login", &names, |value| {
        logind::ACTIONS.contains(&value)
    })?;
    let sway_powerd = facts.keys.powerd(facts)?;
    let mut out = Vec::new();
    for judged in &facts.judged {
        let info = &judged.info;
        let mut changed = Vec::new();
        let mut evidence = Vec::new();
        for key in Key::ALL {
            if owner(info.session, info.requires(MEDIA_KEYS), sway_powerd, key) == Owner::Logind {
                continue;
            }
            for setting in [key.short(), key.long()] {
                if let Some(assignment) = settings
                    .get(setting.name)
                    .filter(|a| a.value != setting.default)
                {
                    changed.push(format!("{}={}", setting.name, assignment.value));
                    evidence.push(assignment.evidence());
                }
            }
        }
        if !changed.is_empty() {
            out.push(Proposal::manual(finding(
                LogindKeys::ID,
                Severity::Info,
                info.session,
                "logind-key-settings-ignored",
                format!(
                    "The session handles these keys itself, so logind ignores {}",
                    changed.join(", ")
                ),
                evidence,
                FixClass::ReportOnly,
                "Configure the session's key handler to change what a press does.",
            )));
        }
    }
    if facts.session(Session::Sway).is_none() {
        return Ok(out);
    }
    let (_, config) = facts.keys.sway(facts);
    for (binding, key) in standing_bindings(config) {
        if owner(Session::Sway, false, sway_powerd, key) != Owner::Logind {
            continue;
        }
        let KeySetting { name, default } = key.short();
        let assignment = settings.get(name);
        let value = assignment.map_or(default, |a| a.value.as_str());
        if value == "ignore" {
            continue;
        }
        let mut evidence = vec![line_evidence(config, binding.file, binding.line)];
        evidence.extend(assignment.map(Assignment::evidence));
        out.push(Proposal::manual(finding(
            LogindKeys::ID,
            Severity::Warning,
            Session::Sway,
            "logind-key-handled-twice",
            format!(
                "{} runs this sway binding and also triggers logind's {name}={value}",
                key.keysym()
            ),
            evidence,
            FixClass::ReportOnly,
            format!(
                "Set {name}=ignore in logind.conf or bind the sway command to a different key."
            ),
        )));
    }
    Ok(out)
}

pub(super) fn pwr010(facts: &Facts) -> Result<Vec<Proposal>, CheckError> {
    let Some(sway) = facts.session(Session::Sway) else {
        return Ok(Vec::new());
    };
    let Some((action, resolved)) = action(facts, &sway.info) else {
        return Ok(Vec::new());
    };
    if action == Action::Nothing || !facts.keys.powerd(facts)? {
        return Ok(Vec::new());
    }
    let Some(line) = facts.keys.vm_line(&facts.fs)? else {
        return Ok(Vec::new());
    };
    let build = facts.keys.build(&facts.fs)?;
    if build != Build::Classic {
        return Ok(Vec::new());
    }
    Ok(vec![Proposal::manual(finding(
        VmShutdown::ID,
        Severity::Info,
        Session::Sway,
        "vm-shutdown-uses-power-key-action",
        format!(
            "On this VM, a hypervisor shutdown request arrives as {POWER_KEY}. With classic powerd and {POWER_BUTTON}={}, it {} instead of powering off.",
            action.name(),
            action.classic_effect(),
        ),
        vec![
            Evidence::file(MACHINE_INFO).at_line(line),
            setting_evidence(&resolved, POWER, POWER_BUTTON),
            build.evidence(),
        ],
        FixClass::ReportOnly,
        "Use the current regolith-powerd build if the hypervisor shutdown request should power off the guest.",
    ))])
}

#[cfg(test)]
mod tests {
    use doctor_core::testutil::TempTree;

    use super::*;

    #[test]
    fn powerd_marker_matches_exact_binary_bytes() {
        assert_eq!(
            Build::from_bytes(b"\xff\0nop regolith-powerd power-key\0"),
            Build::Current
        );
        assert_eq!(
            Build::from_bytes(b"nop regolith-powerd power-Key"),
            Build::Classic
        );
        assert_eq!(
            Build::from_bytes(b"nop regolith-powerd power-\0key"),
            Build::Classic
        );
        assert_eq!(Build::from_bytes(&[]), Build::Classic);
    }

    #[test]
    fn powerd_build_and_consumers_share_the_same_binary_read() {
        let tree = TempTree::new();
        let fs = RootFs::new(tree.root()).unwrap();
        let inputs = Inputs::default();
        let markers = format!("\0{POWERD_MARKER}\0Battery warnings unavailable");
        tree.file(POWERD_BINARY, &markers);
        assert_eq!(inputs.binary(&fs).unwrap(), markers.as_bytes());
        tree.file(POWERD_BINARY, "another build");
        assert_eq!(inputs.build(&fs).unwrap(), Build::Current);
        assert_eq!(Inputs::default().build(&fs).unwrap(), Build::Classic);
    }

    #[test]
    fn active_session_owns_keys_by_inhibitor() {
        for key in Key::ALL {
            assert_eq!(owner(Session::I3, true, false, key), Owner::MediaKeys);
            assert_eq!(owner(Session::I3, false, true, key), Owner::Logind);
            assert_eq!(owner(Session::Sway, false, false, key), Owner::Logind);
            let expected = if key == Key::Power {
                Owner::Powerd
            } else {
                Owner::Logind
            };
            assert_eq!(owner(Session::Sway, false, true, key), expected);
        }
    }

    #[test]
    fn long_press_follows_the_keys_inhibitor_and_keeps_its_own_default() {
        let tree = TempTree::new();
        tree.file(
            "/etc/systemd/logind.conf",
            "[Login]\nHandlePowerKeyLongPress=lock\nHandleSuspendKeyLongPress=hibernate\nHandleHibernateKeyLongPress=halt\n",
        );
        tree.file(
            "/usr/share/gnome-session/sessions/regolith-x11.session",
            "[GNOME Session]\nName=Regolith\nRequiredComponents=org.gnome.SettingsDaemon.MediaKeys;\n",
        );
        tree.file(
            "/usr/share/xsessions/regolith-x11.desktop",
            "[Desktop Entry]\nName=Regolith\nExec=regolith-session-x11-launch\n",
        );
        let cx = doctor_core::Context::new(RootFs::new(tree.root()).unwrap());
        let facts = Facts::gather(&cx).unwrap().unwrap();
        let findings = pwr009(&facts).unwrap();
        let [report] = findings.as_slice() else {
            panic!("expected one finding, got {}", findings.len());
        };
        assert!(
            report
                .finding
                .message
                .contains("HandlePowerKeyLongPress=lock")
        );
        assert!(
            report
                .finding
                .message
                .contains("HandleHibernateKeyLongPress=halt")
        );
        assert!(!report.finding.message.contains("HandleSuspendKeyLongPress"));
    }

    #[test]
    fn systemd_sleep_booleans_accept_only_the_supported_spellings() {
        for word in ["yes", "true", "on", "1"] {
            assert_eq!(sleep_boolean(word), Some(true));
        }
        for word in ["no", "false", "off", "0"] {
            assert_eq!(sleep_boolean(word), Some(false));
        }
        assert_eq!(sleep_boolean("disabled"), None);
        assert_eq!(sleep_boolean(""), None);
    }

    #[test]
    fn machine_chassis_uses_the_last_valid_assignment_and_its_line() {
        assert_eq!(vm_line("CHASSIS=vm\n#CHASSIS=desktop\n"), Some(1));
        assert_eq!(vm_line("CHASSIS=desktop\nCHASSIS='vm'\n"), Some(2));
        assert_eq!(vm_line("CHASSIS=\"vm\"\nCHASSIS=\"unterminated\n"), Some(1));
        assert_eq!(vm_line("CHASSIS=vm\nCHASSIS=server\n"), None);
        assert_eq!(vm_line("VIRTUALIZATION=vm\n"), None);
    }

    #[test]
    fn powerd_candidates_are_the_two_plain_power_key_identities_in_force() {
        let tree = TempTree::new();
        tree.file(
            "/etc/regolith/sway/config",
            concat!(
                "bindsym XF86PowerOff nop replaced\n",
                "bindsym --input-device=* xf86poweroff nop plain\n",
                "bindsym --locked --no-repeat XF86PowerOff nop locked\n",
                "bindsym Ctrl+XF86PowerOff nop modifier\n",
                "bindsym --input-device=kbd XF86PowerOff nop device\n",
                "bindsym --release XF86PowerOff nop release\n",
                "bindsym --inhibited XF86PowerOff nop inhibited\n",
                "bindsym --to-code XF86PowerOff nop code\n",
                "bindsym --whole-window XF86PowerOff nop mouse\n",
                "bindcode 124 nop keycode\n",
                "mode other {\n  bindsym XF86PowerOff nop mode\n}\n",
            ),
        );
        let fs = RootFs::new(tree.root()).unwrap();
        let config = World::read(&fs, None).config(&fs, Session::Sway);
        let candidates: Vec<_> = standing_bindings(&config)
            .filter(|(binding, key)| powerd_candidate(binding, *key))
            .map(|(binding, _)| binding.command.as_str())
            .collect();
        assert_eq!(candidates, ["nop plain", "nop locked"]);
    }

    #[test]
    fn sleep_rejection_and_interactive_dialog_follow_the_handler_table() {
        for action in [Action::Suspend, Action::Hibernate] {
            for (handler, expected) in [
                (Handler::Classic, Blocked::ClassicSleep),
                (Handler::Current, Blocked::CurrentFallback),
                (Handler::X11, Blocked::X11Fallback),
            ] {
                assert_eq!(blocked(handler, action, false, false, true), None);
                assert_eq!(blocked(handler, action, false, true, false), Some(expected));
                assert_eq!(
                    blocked(handler, action, true, true, true),
                    (handler == Handler::Classic).then_some(expected)
                );
            }
            assert_eq!(
                blocked(Handler::X11, action, false, true, true),
                Some(Blocked::X11Dialog)
            );
        }
        for handler in [Handler::Classic, Handler::Current, Handler::X11] {
            assert_eq!(
                blocked(handler, Action::Interactive, false, false, false),
                None
            );
            assert_eq!(
                blocked(handler, Action::Interactive, true, false, true),
                None
            );
            assert_eq!(
                blocked(handler, Action::Interactive, false, false, true),
                (handler == Handler::X11).then_some(Blocked::X11Dialog)
            );
            assert_eq!(blocked(handler, Action::Nothing, false, true, true), None);
        }
    }
}
