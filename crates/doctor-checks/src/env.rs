//! ENV: the platform Regolith runs on.

use doctor_core::os_release;
use doctor_core::{
    Area, Check, CheckError, CheckId, CheckInfo, Context, Evidence, Finding, FixClass, Session,
    Severity,
};

use crate::data;
use crate::dnf::{self, model::Platform};

/// ENV-001: platform Regolith does not support.
///
/// Reports a distribution that is not Ubuntu, Debian or Fedora based,
/// Windows Subsystem for Linux, a Fedora release Regolith does not build
/// for, and a CPU architecture the archive does not build. See
/// `docs/checks/ENV-001.md`.
#[derive(Debug, Clone, Copy, Default)]
pub struct UnsupportedPlatform;

impl UnsupportedPlatform {
    /// The check's id.
    pub const ID: CheckId = CheckId::new(Area::Env, 1);
    const SESSIONS: &'static [Session] = &[Session::I3, Session::Sway];
}

/// Files that carry the kernel version string, in the order they are read.
const KERNEL_VERSION_FILES: [&str; 2] = ["/proc/version", "/proc/sys/kernel/osrelease"];
/// File with the kernel's machine name.
const KERNEL_ARCH_FILE: &str = "/proc/sys/kernel/arch";

impl Check for UnsupportedPlatform {
    fn info(&self) -> CheckInfo {
        CheckInfo {
            id: Self::ID,
            title: "Platform Regolith does not support",
            sessions: Self::SESSIONS,
            fix_class: FixClass::ReportOnly,
        }
    }

    fn run(&self, cx: &Context) -> Result<Vec<Finding>, CheckError> {
        let table = data::platforms();
        let mut findings = Vec::new();
        let finding = |severity, message: String, evidence: Evidence, fix: String| {
            Finding::new(Self::ID, severity, message)
                .with_sessions(Self::SESSIONS)
                .with_evidence(evidence)
                .with_fix(FixClass::ReportOnly, fix)
        };

        match os_release::read(&cx.fs)? {
            None => findings.push(finding(
                Severity::Info,
                "no os-release file; cannot tell which distribution this is".to_owned(),
                Evidence::file(os_release::PATHS[0]),
                "Check that the system is Ubuntu, Debian or Fedora; Regolith publishes packages only for those."
                    .to_owned(),
            )),
            Some(osr) => {
                let id = osr.id();
                let supported = std::iter::once(&id)
                    .chain(osr.id_like().iter())
                    .any(|d| table.distributions.contains(d));
                let platform = dnf::model::platform(&osr);
                let rhel = std::iter::once(&id)
                    .chain(osr.id_like().iter())
                    .any(|d| table.rhel_family.contains(d));
                if platform == Platform::Fedora {
                    // Fedora itself takes the release rules, whatever
                    // ID_LIKE says.
                    let (release, _vars_file) = dnf::model::release(&cx.fs, &osr)?;
                    let release = release.unwrap_or_default();
                    if table.fedora_releases.contains(&release) {
                        // A Fedora release Regolith supports: clean.
                    } else if table.fedora_development.contains(&release) {
                        findings.push(finding(
                            Severity::Info,
                            format!(
                                "{} is a development release of Fedora",
                                osr.display_name()
                            ),
                            Evidence::file(osr.path).with_note(format!("release={release}")),
                            "Regolith builds COPR packages for rawhide as a canary; expect breakage."
                                .to_owned(),
                        ));
                    } else {
                        findings.push(finding(
                            Severity::Error,
                            format!("Regolith does not support Fedora release {release}"),
                            Evidence::file(osr.path).with_note(format!("release={release}")),
                            format!(
                                "Regolith supports Fedora {}; upgrade to one of those releases.",
                                table.fedora_releases.join(" and ")
                            ),
                        ));
                    }
                } else if supported {
                    // Ubuntu, Debian and their derivatives: clean.
                } else if platform == Platform::Derivative {
                    findings.push(finding(
                        Severity::Warning,
                        format!(
                            "{} is derived from Fedora, which Regolith supports only as Fedora itself",
                            osr.display_name()
                        ),
                        Evidence::file(osr.path).with_note(format!("ID={id}")),
                        "Regolith's COPR packages are built for Fedora releases; a derivative may differ in ways the packages do not expect."
                            .to_owned(),
                    ));
                } else if rhel {
                    findings.push(finding(
                        Severity::Error,
                        format!(
                            "{} is in the RHEL family, which Regolith does not support",
                            osr.display_name()
                        ),
                        Evidence::file(osr.path).with_note(format!("ID={id}")),
                        "Regolith publishes packages for Ubuntu, Debian and Fedora; use one of those or a derivative of them."
                            .to_owned(),
                    ));
                } else {
                    findings.push(finding(
                        Severity::Error,
                        format!(
                            "{} is not Ubuntu, Debian or Fedora and not derived from them",
                            osr.display_name()
                        ),
                        Evidence::file(osr.path).with_note(format!("ID={id}")),
                        "Regolith publishes packages for Ubuntu, Debian and Fedora; use one of those or a derivative of them."
                            .to_owned(),
                    ));
                }
            }
        }

        for path in KERNEL_VERSION_FILES {
            let Some(text) = cx.fs.read_to_string(path)? else {
                continue;
            };
            if text.to_ascii_lowercase().contains("microsoft") {
                findings.push(finding(
                    Severity::Warning,
                    "running under Windows Subsystem for Linux, which Regolith does not support"
                        .to_owned(),
                    Evidence::file(path).with_note(text.trim().to_owned()),
                    "Install Regolith on a real or virtual machine; under WSL the session, display server and input stack differ from what Regolith expects."
                        .to_owned(),
                ));
            }
            // The first file that exists is enough.
            break;
        }

        if let Some(text) = cx.fs.read_to_string(KERNEL_ARCH_FILE)? {
            let machine = text.trim();
            if !machine.is_empty() && !table.architectures.iter().any(|a| a.kernel == machine) {
                let names: Vec<&str> = table
                    .architectures
                    .iter()
                    .map(|a| a.debian.as_str())
                    .collect();
                findings.push(finding(
                    Severity::Error,
                    format!("Regolith has no packages for the {machine} architecture"),
                    Evidence::file(KERNEL_ARCH_FILE).with_note(machine.to_owned()),
                    format!(
                        "Regolith publishes packages only for {}.",
                        names.join(" and ")
                    ),
                ));
            }
        }

        Ok(findings)
    }
}

#[cfg(test)]
mod tests {
    use std::path::{Path, PathBuf};

    use doctor_core::RootFs;

    use super::*;

    fn fixture(name: &str) -> PathBuf {
        Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../tests/fixtures/env-001")
            .join(name)
    }

    fn run(name: &str) -> Vec<Finding> {
        let cx = Context::new(RootFs::new(fixture(name)).unwrap());
        UnsupportedPlatform.run(&cx).unwrap()
    }

    fn summary(findings: &[Finding]) -> Vec<(Severity, Option<&str>)> {
        findings
            .iter()
            .map(|f| (f.severity, f.evidence[0].path.as_deref()))
            .collect()
    }

    #[test]
    fn supported_ubuntu_is_clean() {
        assert!(run("ubuntu-noble").is_empty());
    }

    #[test]
    fn debian_from_usr_lib_os_release_on_arm64_is_clean() {
        assert!(run("debian-trixie-arm64").is_empty());
    }

    #[test]
    fn derivative_is_left_to_apt_007() {
        assert!(run("linuxmint").is_empty());
    }

    #[test]
    fn non_debian_distribution_is_an_error() {
        let findings = run("arch");
        assert_eq!(
            summary(&findings),
            [(Severity::Error, Some("/etc/os-release"))]
        );
        assert!(findings[0].message.contains("Arch Linux"));
        assert_eq!(findings[0].evidence[0].note.as_deref(), Some("ID=arch"));
        assert_eq!(findings[0].sessions, [Session::I3, Session::Sway]);
        assert_eq!(findings[0].fixes[0].class, FixClass::ReportOnly);
    }

    #[test]
    fn wsl_kernel_is_a_warning() {
        assert_eq!(
            summary(&run("wsl")),
            [(Severity::Warning, Some("/proc/version"))]
        );
    }

    #[test]
    fn unsupported_architecture_is_an_error() {
        let findings = run("riscv64");
        assert_eq!(
            summary(&findings),
            [(Severity::Error, Some("/proc/sys/kernel/arch"))]
        );
        assert!(findings[0].message.contains("riscv64"));
    }

    #[test]
    fn missing_os_release_is_info() {
        assert_eq!(
            summary(&run("empty")),
            [(Severity::Info, Some("/etc/os-release"))]
        );
    }

    fn run_tree(tree: &doctor_core::testutil::TempTree) -> Vec<Finding> {
        let cx = Context::new(RootFs::new(tree.path("root")).unwrap());
        UnsupportedPlatform.run(&cx).unwrap()
    }

    fn fedora_tree(tree: &doctor_core::testutil::TempTree, os_release: &str) {
        tree.file("root/etc/os-release", os_release);
        tree.file("root/proc/sys/kernel/arch", "x86_64\n");
    }

    #[test]
    fn fedora_supported_release_is_clean() {
        let tree = doctor_core::testutil::TempTree::new();
        fedora_tree(&tree, "ID=fedora\nVERSION_ID=45\n");
        assert!(run_tree(&tree).is_empty());
    }

    #[test]
    fn fedora_rawhide_is_info() {
        let tree = doctor_core::testutil::TempTree::new();
        fedora_tree(
            &tree,
            "ID=fedora\nVERSION_ID=46\nREDHAT_SUPPORT_PRODUCT_VERSION=rawhide\n",
        );
        let findings = run_tree(&tree);
        assert_eq!(
            summary(&findings),
            [(Severity::Info, Some("/etc/os-release"))]
        );
        assert_eq!(
            findings[0].evidence[0].note.as_deref(),
            Some("release=rawhide")
        );
    }

    #[test]
    fn fedora_unbuilt_release_is_an_error() {
        let tree = doctor_core::testutil::TempTree::new();
        fedora_tree(&tree, "ID=fedora\nVERSION_ID=43\n");
        let findings = run_tree(&tree);
        assert_eq!(
            summary(&findings),
            [(Severity::Error, Some("/etc/os-release"))]
        );
        assert_eq!(findings[0].evidence[0].note.as_deref(), Some("release=43"));
        assert_eq!(
            findings[0].message,
            "Regolith does not support Fedora release 43"
        );
    }

    #[test]
    fn fedora_release_comes_from_a_variables_file_first() {
        let tree = doctor_core::testutil::TempTree::new();
        fedora_tree(&tree, "ID=fedora\nVERSION_ID=43\n");
        tree.file("root/etc/dnf/vars/releasever", "45\n");
        assert!(run_tree(&tree).is_empty());
    }

    #[test]
    fn fedora_id_takes_the_release_rules_before_id_like() {
        let tree = doctor_core::testutil::TempTree::new();
        fedora_tree(&tree, "ID=fedora\nID_LIKE=debian\nVERSION_ID=43\n");
        let findings = run_tree(&tree);
        assert_eq!(
            summary(&findings),
            [(Severity::Error, Some("/etc/os-release"))]
        );
        assert_eq!(findings[0].evidence[0].note.as_deref(), Some("release=43"));
        let tree = doctor_core::testutil::TempTree::new();
        fedora_tree(&tree, "ID=fedora\nID_LIKE=\"debian\"\nVERSION_ID=45\n");
        assert!(run_tree(&tree).is_empty());
    }

    #[test]
    fn fedora_derivative_is_a_warning_and_rhel_an_error() {
        let tree = doctor_core::testutil::TempTree::new();
        fedora_tree(&tree, "ID=nobara\nID_LIKE=fedora\nVERSION_ID=40\n");
        let findings = run_tree(&tree);
        assert_eq!(
            summary(&findings),
            [(Severity::Warning, Some("/etc/os-release"))]
        );
        let tree = doctor_core::testutil::TempTree::new();
        fedora_tree(
            &tree,
            "ID=almalinux\nID_LIKE=\"rhel centos fedora\"\nVERSION_ID=9\n",
        );
        let findings = run_tree(&tree);
        assert_eq!(
            summary(&findings),
            [(Severity::Error, Some("/etc/os-release"))]
        );
        assert_eq!(
            findings[0].evidence[0].note.as_deref(),
            Some("ID=almalinux")
        );
        assert!(
            findings[0].message.contains("RHEL family"),
            "{}",
            findings[0].message
        );
    }

    #[test]
    fn info_matches_the_docs() {
        let info = UnsupportedPlatform.info();
        let doc = crate::docs::doc(info.id).unwrap();
        assert!(doc.starts_with(&format!("# {}: {}\n", info.id, info.title)));
    }
}
