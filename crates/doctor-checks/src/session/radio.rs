//! Radio hardware and configured radio control, read without contacting a service.

pub(super) mod bluetooth;
pub(super) mod keys;
pub(super) mod managers;
pub(super) mod rfkill;

use std::cmp::Ordering;

use doctor_core::installed::PackageSystem;
use doctor_core::session::{Inputs, SessionModel, autostart, join};
use doctor_core::version::Version;
use doctor_core::wm::{self, Config};
use doctor_core::{
    CheckError, CheckId, Evidence, FileKind, Finding, FsError, RootFs, Session, Severity,
};

use super::{World, at};

const SWITCH_DIR: &str = "/sys/class/rfkill";
const KEYS: [&str; 4] = ["XF86WLAN", "XF86UWB", "XF86RFKill", "XF86Bluetooth"];
const BLUETOOTH_KEY: &str = KEYS[3];

struct Switch {
    path: String,
    name: Option<String>,
    kind: Option<String>,
    soft: Option<String>,
    hard: Option<String>,
}

impl Switch {
    fn bluetooth(&self) -> bool {
        self.kind.as_deref() == Some("bluetooth")
    }
}

fn entries(fs: &RootFs, folder: &str, prefix: &str) -> Result<Vec<String>, FsError> {
    let mut names = Vec::new();
    for name in fs.read_dir(folder)? {
        if name.starts_with(prefix) && fs.kind(join(folder, &name))? == FileKind::Dir {
            names.push(name);
        }
    }
    Ok(names)
}

fn switches(fs: &RootFs) -> Result<Vec<Switch>, FsError> {
    entries(fs, SWITCH_DIR, "rfkill")?
        .into_iter()
        .map(|entry| {
            let path = join(SWITCH_DIR, &entry);
            let read = |name| {
                fs.read_to_string(join(&path, name))
                    .map(|text| text.map(|text| text.trim().to_owned()))
            };
            Ok(Switch {
                name: read("name")?,
                kind: read("type")?,
                soft: read("soft")?,
                hard: read("hard")?,
                path,
            })
        })
        .collect()
}

fn version_order(inputs: &Inputs, package: &str, boundary: &str) -> Option<Ordering> {
    let version = inputs.installed.get(package)?;
    match inputs.system {
        PackageSystem::Dpkg => Some(
            Version::parse(version)
                .ok()?
                .cmp(&Version::parse(boundary).ok()?),
        ),
        PackageSystem::Rpm => {
            (!version.is_empty()).then(|| doctor_core::rpmdb::evrcmp(version, boundary))
        }
    }
}

fn wm(world: &World) -> wm::World {
    let inputs = &world.inputs;
    wm::World::from_packages(&inputs.fs, inputs.home.as_deref(), &inputs.packages)
}

fn launch_sources(
    inputs: &Inputs,
    model: &SessionModel,
    config: &Config,
    program: &str,
    excluded_path: Option<&str>,
) -> Result<Vec<Evidence>, CheckError> {
    let mut sources = Vec::new();
    for item in autostart::evaluate(inputs, model)? {
        if !item.started() {
            continue;
        }
        if let Some(entry) = item.winner {
            if excluded_path != Some(entry.path.as_str())
                && entry
                    .program()
                    .is_some_and(|word| wm::base_name(&word) == program)
            {
                sources.push(at(
                    &entry.path,
                    entry.keys.get("Exec").map(|exec| exec.line),
                ));
            }
        }
    }
    if model.spec.session == Session::Sway {
        for exec in &config.startup {
            if starts_program(&exec.command, program) {
                let origin = config.origin(exec.file, exec.line);
                sources.push(at(&origin.path, Some(origin.line)));
            }
        }
    } else {
        for exec in config
            .execs
            .iter()
            .filter(|exec| starts_program(&exec.command, program))
        {
            sources.push(at(&exec.origin.path, Some(exec.origin.line)));
        }
    }
    Ok(sources)
}

fn starts_program(command: &str, program: &str) -> bool {
    if wm::program(command) == program {
        return true;
    }
    wm::xwayland::simple_commands(command).iter().any(|words| {
        words
            .first()
            .is_some_and(|word| wm::base_name(wm::lines::strip_quotes(word)) == program)
    })
}

fn finding(
    id: CheckId,
    severity: Severity,
    session: Option<Session>,
    kind: &str,
    message: String,
    evidence: impl IntoIterator<Item = Evidence>,
) -> Finding {
    let finding = Finding::new(id, severity, message)
        .with_sessions(session.as_slice())
        .with_evidence(Evidence::default().with_note(kind));
    evidence.into_iter().fold(finding, Finding::with_evidence)
}

#[cfg(test)]
mod tests {
    use doctor_core::testutil::TempTree;

    use super::*;
    use crate::session::fixture::{context, regolith};

    #[test]
    fn switches_read_only_matching_directories_and_trim_properties() {
        let tree = TempTree::new();
        tree.file("/sys/class/rfkill/rfkill9", "not a switch")
            .dir("/sys/class/rfkill/unrelated")
            .file("/sys/class/rfkill/rfkill0/type", "bluetooth\n")
            .file("/sys/class/rfkill/rfkill0/name", " hci0 \n")
            .file("/sys/class/rfkill/rfkill0/soft", " 0\n")
            .file("/sys/class/rfkill/rfkill0/hard", "1\n")
            .dir("/sys/class/rfkill/rfkill1");
        let fs = RootFs::new(tree.root()).unwrap();
        let switches = switches(&fs).unwrap();
        let [adapter, unreadable] = switches.as_slice() else {
            panic!("expected two switches, got {}", switches.len());
        };
        assert!(adapter.bluetooth());
        assert_eq!(adapter.name.as_deref(), Some("hci0"));
        assert_eq!(adapter.soft.as_deref(), Some("0"));
        assert_eq!(adapter.hard.as_deref(), Some("1"));
        assert!(!unreadable.bluetooth());
        assert_eq!(unreadable.kind, None);
    }

    #[test]
    fn launch_commands_match_the_program_name() {
        assert!(starts_program("/usr/libexec/gsd-rfkill", "gsd-rfkill"));
        assert!(!starts_program("echo gsd-rfkill", "gsd-rfkill"));
        for separator in [";", "&&", "||", "|", "&"] {
            assert!(starts_program(
                &format!("true {separator} \"/usr/libexec/gsd-rfkill\""),
                "gsd-rfkill"
            ));
        }
    }

    #[test]
    fn package_versions_use_the_installed_package_system() {
        let tree = regolith("");
        let mut inputs = Inputs::read(&context(&tree)).unwrap();
        assert_eq!(version_order(&inputs, "bluez", "5.77"), None);
        inputs.installed.insert("bluez".into(), "5.77-1".into());
        assert_eq!(
            version_order(&inputs, "bluez", "5.77"),
            Some(Ordering::Greater)
        );
        assert_eq!(version_order(&inputs, "bluez", "invalid"), None);
        inputs
            .installed
            .insert("bluez".into(), "bad version".into());
        assert_eq!(version_order(&inputs, "bluez", "5.77"), None);

        inputs.system = PackageSystem::Rpm;
        inputs
            .installed
            .insert("bluez".into(), "5.77~rc1-2.fc45".into());
        assert_eq!(
            version_order(&inputs, "bluez", "5.77"),
            Some(Ordering::Less)
        );
        inputs.installed.insert("bluez".into(), String::new());
        assert_eq!(version_order(&inputs, "bluez", "5.77"), None);
    }
}
