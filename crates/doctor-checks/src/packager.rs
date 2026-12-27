//! The package manager commands a finding's advice names: apt's on a dpkg
//! system, dnf's on an rpm system ([`PackageSystem`]), with the package
//! names of the system's distribution.

use doctor_core::RootFs;
use doctor_core::installed::PackageSystem;

/// Debian package names whose Fedora package has another name.
const FEDORA_NAMES: &[(&str, &str)] = &[
    ("dbus-bin", "dbus-tools"),
    ("i3-wm", "i3"),
    ("libglib2.0-bin", "glib2"),
    ("mate-polkit-bin", "mate-polkit"),
    ("xserver-xorg-input-evdev", "xorg-x11-drv-evdev"),
    (
        "xserver-xorg-input-synaptics",
        "xorg-x11-drv-synaptics-legacy",
    ),
];

/// Writes package manager commands for one system.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Packager(pub PackageSystem);

impl Packager {
    /// The packager of the root's package system; apt's when os-release
    /// cannot be read.
    pub(crate) fn of(fs: &RootFs) -> Packager {
        Packager(PackageSystem::of(fs).unwrap_or(PackageSystem::Dpkg))
    }

    /// The system's name for the package Debian calls `debian`.
    pub(crate) fn name(self, debian: &str) -> &str {
        match self.0 {
            PackageSystem::Dpkg => debian,
            PackageSystem::Rpm => FEDORA_NAMES
                .iter()
                .find(|(d, _)| *d == debian)
                .map_or(debian, |(_, f)| f),
        }
    }

    fn tool(self) -> &'static str {
        match self.0 {
            PackageSystem::Dpkg => "apt",
            PackageSystem::Rpm => "dnf",
        }
    }

    /// `sudo apt install a b` or `sudo dnf install a b`, names given as
    /// Debian's.
    pub(crate) fn install(self, packages: &[&str]) -> String {
        let names: Vec<&str> = packages.iter().map(|p| self.name(p)).collect();
        format!("sudo {} install {}", self.tool(), names.join(" "))
    }

    /// The command that installs an installed package's files again.
    pub(crate) fn reinstall(self, package: &str) -> String {
        match self.0 {
            PackageSystem::Dpkg => format!("sudo apt install --reinstall {package}"),
            PackageSystem::Rpm => format!("sudo dnf reinstall {package}"),
        }
    }

    /// `sudo apt remove p` or `sudo dnf remove p`.
    pub(crate) fn remove(self, package: &str) -> String {
        format!("sudo {} remove {}", self.tool(), self.name(package))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn commands_per_system() {
        let apt = Packager(PackageSystem::Dpkg);
        let dnf = Packager(PackageSystem::Rpm);
        assert_eq!(
            apt.install(&["regolith-sway-polkit", "mate-polkit-bin"]),
            "sudo apt install regolith-sway-polkit mate-polkit-bin"
        );
        assert_eq!(
            dnf.install(&["regolith-sway-polkit", "mate-polkit-bin"]),
            "sudo dnf install regolith-sway-polkit mate-polkit"
        );
        assert_eq!(apt.reinstall("x"), "sudo apt install --reinstall x");
        assert_eq!(dnf.reinstall("x"), "sudo dnf reinstall x");
        assert_eq!(
            dnf.remove("xserver-xorg-input-synaptics"),
            "sudo dnf remove xorg-x11-drv-synaptics-legacy"
        );
        assert_eq!(apt.remove("dunst"), "sudo apt remove dunst");
    }
}
