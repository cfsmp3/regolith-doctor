use doctor_core::installed::{PackageSystem, rpm_packages};
use doctor_core::{CheckError, Context, Evidence, Finding, Severity};

use super::{HELPER, Recording, finding, note};
use crate::dnf::model::{Effective, Model, Need};

const SONAME: &str = "libopenh264.so.8()(64bit)";
const CISCO: &str = "fedora-cisco-openh264";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Helper {
    Current,
    Branch,
    NoBranch,
}

impl Helper {
    pub(super) fn read(text: &str) -> Self {
        if text.contains("encodes libopenh264") {
            Self::Current
        } else if text.contains("-c:v libopenh264") {
            Self::Branch
        } else {
            Self::NoBranch
        }
    }

    fn markers(self) -> &'static str {
        match self {
            Self::Current => "current helper with the frame-encode probe",
            Self::Branch => "libopenh264 branch without the frame-encode probe",
            Self::NoBranch => "no libopenh264 branch or frame-encode probe",
        }
    }
}

fn libx264(system: PackageSystem, name: &str) -> bool {
    match system {
        PackageSystem::Dpkg => name
            .strip_prefix("libavcodec")
            .map(|tail| tail.strip_prefix("-extra").unwrap_or(tail))
            .is_some_and(|tail| !tail.is_empty() && tail.bytes().all(|b| b.is_ascii_digit())),
        PackageSystem::Rpm => matches!(name, "libavcodec-freeworld" | "ffmpeg-libs"),
    }
}

fn cisco(cx: &Context) -> Result<Option<Effective<bool>>, CheckError> {
    Ok(Model::load(cx, Need::Files)?.and_then(|model| {
        model
            .repos
            .into_iter()
            .find(|repo| repo.id == CISCO)
            .map(|repo| repo.enabled)
    }))
}

pub(super) fn run(recording: &Recording) -> Result<Vec<Finding>, CheckError> {
    let world = &recording.world;
    let input = &world.inputs;
    if input
        .installed
        .keys()
        .any(|name| libx264(input.system, name))
        || input.system != PackageSystem::Rpm
    {
        return Ok(Vec::new());
    }
    let Some(rpm) = rpm_packages(&input.fs)? else {
        return Ok(Vec::new());
    };
    let Some(provider) = ["openh264", "noopenh264"].into_iter().find_map(|name| {
        rpm.iter().find(|package| {
            package.name == name && package.provides.iter().any(|(name, _)| name == SONAME)
        })
    }) else {
        return Ok(Vec::new());
    };
    let stub = provider.name == "noopenh264";
    let (kind, severity, message) = match (recording.helper, stub) {
        (Helper::NoBranch, _) => (
            "stale-helper",
            Severity::Error,
            "Every recording fails with an unknown libx264 encoder because this helper always asks for libx264.",
        ),
        (Helper::Branch, true) => (
            "stale-helper",
            Severity::Error,
            "Every recording fails because ffmpeg lists libopenh264 but the installed stub cannot create an encoder.",
        ),
        (Helper::Current, true) => (
            "vp9",
            Severity::Info,
            "The installed libopenh264 stub fails the frame-encode probe, so recordings contain VP9 video in files named .mp4.",
        ),
        (_, false) => return Ok(Vec::new()),
    };
    let repo = cisco(&world.cx)?;
    let state = match &repo {
        None => "missing",
        Some(enabled) if enabled.value => "enabled",
        Some(_) => "disabled",
    };
    let mut facts = vec![
        note(format!("{} {}", provider.name, provider.evr())),
        Evidence::file(HELPER).with_note(recording.helper.markers()),
        note(format!("{CISCO} {state}")),
    ];
    if let Some(line) = repo
        .filter(|enabled| !enabled.value)
        .and_then(|enabled| enabled.line)
    {
        facts.push(Evidence::file(line.path).at_line(line.line));
    }
    let mut guidance = String::new();
    if stub {
        let action = match state {
            "missing" => "Restore the repository definition and install Cisco's openh264.",
            "disabled" => "Enable the repository and install Cisco's openh264.",
            _ => "Install Cisco's openh264 from the repository.",
        };
        guidance = format!(
            "{CISCO} is {state}. {action} Alternatively, use RPM Fusion's ffmpeg for working H.264."
        );
    }
    if recording.helper == Helper::NoBranch {
        if !guidance.is_empty() {
            guidance.push(' ');
        }
        guidance.push_str("This helper predates the libopenh264 branch. Refresh regolith-wm-screen-recording to a build with that branch.");
        if stub {
            guidance.push_str(" Refreshing the helper alone still leaves H.264 unavailable with the stub installed.");
        }
    }
    let sessions: Vec<_> = world
        .models
        .iter()
        .map(|model| model.spec.session)
        .collect();
    Ok(vec![finding(
        5,
        severity,
        &sessions,
        kind,
        message.into(),
        facts,
        guidance,
    )])
}

#[cfg(test)]
mod tests {
    use super::*;
    use doctor_core::{RootFs, testutil::TempTree};

    #[test]
    fn marker_states() {
        assert_eq!(Helper::read(""), Helper::NoBranch);
        assert_eq!(Helper::read("-c:v libopenh264"), Helper::Branch);
        assert_eq!(Helper::read("encodes libopenh264"), Helper::Current);
        assert_eq!(
            Helper::read("-c:v libopenh264; encodes libopenh264"),
            Helper::Current
        );
    }

    #[test]
    fn libx264_sources() {
        for name in ["libavcodec62", "libavcodec-extra62"] {
            assert!(libx264(PackageSystem::Dpkg, name));
            assert!(!libx264(PackageSystem::Rpm, name));
        }
        for name in ["libavcodec-freeworld", "ffmpeg-libs"] {
            assert!(libx264(PackageSystem::Rpm, name));
            assert!(!libx264(PackageSystem::Dpkg, name));
        }
        for name in ["libavcodec-extra", "libavcodec", "libavcodec62-extra"] {
            assert!(!libx264(PackageSystem::Dpkg, name));
        }
    }

    #[test]
    fn cisco_uses_effective_enabled_setting() {
        let tree = TempTree::new();
        let override_file = "/etc/dnf/repos.override.d/99-local.repo";
        tree.file("/etc/os-release", "ID=fedora\n")
            .file(
                "/usr/share/dnf5/repos.d/test.repo",
                "[fedora-cisco-openh264]\nenabled=1\n",
            )
            .file(override_file, "[fedora-cisco-openh264]\nenabled=0\n");
        let cx = Context::new(RootFs::new(tree.root()).unwrap());
        let enabled = cisco(&cx).unwrap().unwrap();
        assert!(!enabled.value);
        let source = enabled.line.unwrap();
        assert_eq!((source.path.as_str(), source.line), (override_file, 2));
    }
}
