//! End-to-end tests of the advice on Fedora Atomic: the same Fedora tree,
//! with a DNF, a PKG and a BAR finding for each kind of dnf command, read
//! as Fedora Workstation, as a booted Atomic system (`/run/ostree-booted`)
//! and as a copy of a Silverblue image (os-release `VARIANT_ID`).

use std::path::PathBuf;
use std::process::Command;

use doctor_core::archive::gzip;
use doctor_core::testutil::{Rpm, RpmFile, rpm_database};

const COPR_ID: &str = "copr:copr.fedorainfracloud.org:group_regolith:regolith-unstable";
const SESSION: &str = "regolith-desktop-session";

/// The os-release file of the `quay.io/fedora/fedora-silverblue:44` image.
const SILVERBLUE: &str = "NAME=\"Fedora Linux\"\nVERSION=\"44 (Silverblue)\"\nID=fedora\nVERSION_ID=44\nVARIANT=\"Silverblue\"\nVARIANT_ID=silverblue\n";

/// A Fedora 44 system tree, removed on drop.
struct Tree(PathBuf);

impl Tree {
    fn new(name: &str) -> Self {
        let dir = PathBuf::from(env!("CARGO_TARGET_TMPDIR"))
            .join(format!("atomic-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let tree = Tree(dir);
        let mut desktop = Rpm::regolith("regolith-desktop");
        desktop.requires = vec![SESSION.into()];
        let mut sway = Rpm::regolith("regolith-session-sway");
        sway.provides = vec![SESSION.into()];
        let mut inputd = Rpm::regolith("regolith-inputd");
        inputd.version = "0.6.0".into();
        let mut config = Rpm::regolith("regolith-wm-config").with_files(vec![RpmFile::regular(
            "/usr/share/regolith/common/config.d/40_workspace-config",
            "packaged\n",
        )]);
        config.version = "4.13.1".into();
        // The Regolith COPR's metadata as dnf5 caches it, offering the
        // bluetooth block.
        let primary = "<metadata>\n<package type=\"rpm\"><name>i3xrocks-bluetooth</name><arch>noarch</arch></package>\n</metadata>\n";
        let cache = format!("/var/cache/libdnf5/{COPR_ID}-b2655adbcb051bbf/repodata");
        tree.file("/etc/os-release", "ID=fedora\nVERSION_ID=44\n")
            .file("/proc/sys/kernel/arch", "x86_64\n")
            .file(
                "/usr/lib/sysimage/rpm/rpmdb.sqlite",
                rpm_database(&[desktop, sway, inputd, config]),
            )
            // PKG-002: dnf5 records the desktop as a dependency.
            .file(
                "/usr/lib/sysimage/libdnf5/packages.toml",
                "version = \"1.0\"\n\n[packages]\n\"regolith-desktop.x86_64\" = {reason = \"Dependency\"}\n\"regolith-session-sway.x86_64\" = {reason = \"User\"}\n",
            )
            // PKG-007: a packaged file changed.
            .file(
                "/usr/share/regolith/common/config.d/40_workspace-config",
                "edited\n",
            )
            // PKG-003: the configuration is locked.
            .file(
                "/etc/dnf/versionlock.toml",
                "version = \"1.0\"\n\n[[packages]]\nname = \"regolith-wm-config\"\n[[packages.conditions]]\nkey = \"evr\"\ncomparator = \"=\"\nvalue = \"4.13.1-1.fc44\"\n",
            )
            // DNF-003: signature checking switched off.
            .file(
                &format!("/etc/yum.repos.d/_{COPR_ID}.repo"),
                format!(
                    "[{COPR_ID}]\nbaseurl=https://download.copr.fedorainfracloud.org/results/@regolith/regolith-unstable/fedora-$releasever-$basearch/\nenabled=1\ngpgcheck=0\n"
                ),
            )
            // BAR-002: a block whose script is missing.
            .file(
                "/usr/share/i3xrocks/conf.d/01_setup",
                "command=/usr/share/i3xrocks/scripts/$BLOCK_NAME\n",
            )
            .file(
                "/home/user/.config/regolith3/i3xrocks/conf.d/30_bluetooth",
                "[bluetooth]\ncommand=/usr/share/i3xrocks/scripts/bluetooth\ninterval=10\n",
            )
            .file(
                &format!("{cache}/repomd.xml"),
                "<repomd><data type=\"primary\"><location href=\"repodata/1-primary.xml.gz\"/></data></repomd>\n",
            )
            .file(&format!("{cache}/1-primary.xml.gz"), gzip(primary.as_bytes()))
            .file(
                "/usr/share/xsessions/regolith-x11.desktop",
                "[Desktop Entry]\nName=Regolith on X11\n",
            );
        tree
    }

    fn file(&self, path: &str, text: impl AsRef<[u8]>) -> &Self {
        let host = self.0.join(path.trim_start_matches('/'));
        std::fs::create_dir_all(host.parent().unwrap()).unwrap();
        std::fs::write(host, text).unwrap();
        self
    }

    /// The fix summary of each finding, by check id.
    fn advice(&self) -> Vec<(String, String)> {
        let out = Command::new(env!("CARGO_BIN_EXE_regolith-doctor"))
            .arg("--root")
            .arg(&self.0)
            .args(["--home", "/home/user", "--json", "check"])
            .args(
                [
                    "DNF-003", "PKG-002", "PKG-003", "PKG-007", "PKG-008", "BAR-002",
                ]
                .iter()
                .flat_map(|id| ["--id", id]),
            )
            .env_clear()
            .envs(std::env::var_os("LLVM_PROFILE_FILE").map(|v| ("LLVM_PROFILE_FILE", v)))
            .output()
            .unwrap();
        let doc: serde_json::Value = serde_json::from_slice(&out.stdout).expect("valid JSON");
        doc["findings"]
            .as_array()
            .unwrap()
            .iter()
            .map(|f| {
                (
                    f["id"].as_str().unwrap().to_owned(),
                    f["fixes"][0]["summary"].as_str().unwrap().to_owned(),
                )
            })
            .collect()
    }
}

impl Drop for Tree {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn of<'a>(advice: &'a [(String, String)], id: &str) -> Vec<&'a str> {
    advice
        .iter()
        .filter(|(i, _)| i == id)
        .map(|(_, a)| a.as_str())
        .collect()
}

#[test]
fn fedora_workstation_keeps_the_dnf_advice() {
    let tree = Tree::new("workstation");
    let advice = tree.advice();
    let ids: Vec<&str> = advice.iter().map(|(i, _)| i.as_str()).collect();
    assert_eq!(
        ids,
        [
            "BAR-002", "DNF-003", "PKG-002", "PKG-003", "PKG-007", "PKG-008"
        ],
        "{advice:?}"
    );
    assert!(of(&advice, "PKG-002")[0].contains("`sudo dnf mark user regolith-desktop`"));
    assert!(of(&advice, "PKG-003")[0].contains("`sudo dnf versionlock delete regolith-wm-config`"));
    assert!(of(&advice, "PKG-007")[0].contains("`sudo dnf reinstall regolith-wm-config`"));
    assert!(of(&advice, "PKG-008")[0].contains("`sudo dnf upgrade regolith-inputd`"));
    assert!(of(&advice, "BAR-002")[0].contains("`sudo dnf install i3xrocks-bluetooth`"));
    assert!(advice.iter().all(|(_, a)| !a.contains("rpm-ostree")));
}

#[test]
fn fedora_atomic_gets_rpm_ostree_advice_booted_or_as_an_image() {
    let workstation = Tree::new("plain").advice();
    let booted = Tree::new("booted");
    booted.file("/run/ostree-booted", "");
    let image = Tree::new("image");
    image.file("/etc/os-release", SILVERBLUE);
    for advice in [booted.advice(), image.advice()] {
        // The same findings, other advice.
        let ids: Vec<&String> = advice.iter().map(|(i, _)| i).collect();
        let before: Vec<&String> = workstation.iter().map(|(i, _)| i).collect();
        assert_eq!(ids, before);
        // dnf's configuration commands work on Atomic too: unchanged.
        assert_eq!(of(&advice, "DNF-003"), of(&workstation, "DNF-003"));
        assert!(of(&advice, "DNF-003")[0].contains("`sudo dnf config-manager setopt "));
        assert_eq!(
            of(&advice, "BAR-002"),
            [
                "Install it with `sudo rpm-ostree install i3xrocks-bluetooth`, or change the block's command. rpm-ostree applies the change at the next boot."
            ]
        );
        assert!(
            of(&advice, "PKG-008")[0].contains("(`sudo rpm-ostree upgrade`)"),
            "{advice:?}"
        );
        assert!(
            of(&advice, "PKG-008")[0].ends_with("rpm-ostree applies the change at the next boot.")
        );
        assert_eq!(
            of(&advice, "PKG-002"),
            [
                "On Fedora Atomic, dnf cannot change the image's packages: `sudo dnf mark user regolith-desktop` and `sudo dnf mark dependency regolith-desktop` do not work there, and rpm-ostree keeps no install reasons and has no autoremove: a package you layered stays until you uninstall it, so nothing needs marking."
            ]
        );
        assert!(of(&advice, "PKG-003")[0].starts_with(
            "On Fedora Atomic, dnf cannot change the image's packages: `sudo dnf versionlock delete regolith-wm-config` and `sudo dnf versionlock add regolith-wm-config` do not work there, and dnf's versionlock does not hold rpm-ostree back"
        ));
        assert!(of(&advice, "PKG-007")[0].starts_with(
            "On Fedora Atomic, dnf cannot change the image's packages: `sudo dnf reinstall regolith-wm-config` does not work there, and rpm-ostree cannot reinstall a package"
        ));
        // No advice is left that runs a dnf package command.
        for (id, text) in &advice {
            if !text.starts_with("On Fedora Atomic") {
                for command in ["dnf install", "dnf remove", "dnf reinstall", "dnf upgrade"] {
                    assert!(!text.contains(command), "{id}: {text}");
                }
            }
        }
    }
}
