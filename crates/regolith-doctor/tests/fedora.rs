//! End-to-end tests of the Fedora-aware checks and advice: CFG-016 and
//! CFG-012's resource default advice, each on an rpm system and on a dpkg
//! system, on trees built at run time.

use std::os::unix::fs::PermissionsExt;
use std::path::PathBuf;
use std::process::Command;

use doctor_core::testutil::{Rpm, RpmFile, rpm_database};

const HOME: &str = "/home/user";
const UI: &str = "/home/user/.config/regolith3/i3/config.d";
const UC: &str = "/home/user/.config/regolith3/common-wm/config.d";
const LAUNCHERS: &str = "/usr/share/regolith/common/config.d/15_base_launchers";
const COPR_ID: &str = "copr:copr.fedorainfracloud.org:group_regolith:regolith-unstable";

/// The package system of a tree.
#[derive(Clone, Copy, PartialEq, Eq)]
enum System {
    Fedora,
    Ubuntu,
}

/// A system tree with both Regolith sessions, removed on drop.
struct Tree(PathBuf);

impl Tree {
    fn new(name: &str, system: System) -> Self {
        let dir = PathBuf::from(env!("CARGO_TARGET_TMPDIR"))
            .join(format!("fedora-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let tree = Tree(dir);
        let root = "set_from_resource $mod wm.mod Mod4\n\
                    include /usr/share/regolith/common/config.d/*\n\
                    include ~/.config/regolith3/common-wm/config.d/*\n\
                    include ~/.config/regolith3/WM/config.d/*\n";
        let terminal = match system {
            System::Fedora => "/usr/bin/xdg-terminal-exec",
            System::Ubuntu => "/usr/bin/x-terminal-emulator",
        };
        tree.file("/etc/regolith/i3/config", root.replace("WM", "i3"))
            .file("/etc/regolith/sway/config", root.replace("WM", "sway"))
            .file(
                LAUNCHERS,
                format!(
                    "set_from_resource $wm.program.terminal wm.program.terminal {terminal}\n\
                     bindsym $mod+Return exec $wm.program.terminal\n"
                ),
            )
            .file("/usr/share/regolith-look/default/root", "regolith.look: default\n")
            .file(
                "/usr/share/xsessions/regolith-x11.desktop",
                "[Desktop Entry]\nName=Regolith on X11\nDesktopNames=Regolith;GNOME-Flashback;GNOME\n",
            )
            .file(
                "/usr/share/i3xrocks/conf.d/01_setup",
                "command=/usr/share/i3xrocks/scripts/$BLOCK_NAME\n",
            )
            .program(terminal);
        std::fs::create_dir_all(tree.host(HOME)).unwrap();
        let packages = [
            "regolith-session-flashback",
            "regolith-session-sway",
            "regolith-session-common",
            "regolith-wm-config",
        ];
        match system {
            System::Fedora => {
                let rpms: Vec<Rpm> = packages
                    .iter()
                    .map(|name| {
                        let files = if *name == "regolith-wm-config" {
                            vec![RpmFile::regular(LAUNCHERS, "")]
                        } else {
                            Vec::new()
                        };
                        Rpm::regolith(name).with_files(files)
                    })
                    .collect();
                tree.file("/etc/os-release", "ID=fedora\nVERSION_ID=44\n")
                    .file("/proc/sys/kernel/arch", "x86_64\n")
                    .file("/usr/lib/sysimage/rpm/rpmdb.sqlite", rpm_database(&rpms))
                    .file(
                        &format!("/etc/yum.repos.d/_{COPR_ID}.repo"),
                        format!(
                            "[{COPR_ID}]\nname=Copr repo for regolith-unstable\nbaseurl=https://download.copr.fedorainfracloud.org/results/@regolith/regolith-unstable/fedora-$releasever-$basearch/\nenabled=1\n"
                        ),
                    );
            }
            System::Ubuntu => {
                let status: String = packages
                    .iter()
                    .map(|name| {
                        format!(
                            "Package: {name}\nStatus: install ok installed\nArchitecture: all\nVersion: 1\n\n"
                        )
                    })
                    .collect();
                tree.file("/etc/os-release", "ID=ubuntu\nVERSION_CODENAME=resolute\n")
                    .file("/var/lib/dpkg/status", status)
                    .file(
                        "/var/lib/dpkg/info/regolith-wm-config.list",
                        format!("{LAUNCHERS}\n"),
                    );
            }
        }
        tree
    }

    fn host(&self, path: &str) -> PathBuf {
        self.0.join(path.trim_start_matches('/'))
    }

    fn file(&self, path: &str, text: impl AsRef<[u8]>) -> &Self {
        let host = self.host(path);
        std::fs::create_dir_all(host.parent().unwrap()).unwrap();
        std::fs::write(host, text).unwrap();
        self
    }

    fn program(&self, path: &str) -> &Self {
        self.file(path, "#!/bin/sh\n");
        std::fs::set_permissions(self.host(path), std::fs::Permissions::from_mode(0o755)).unwrap();
        self
    }

    /// (path:line, note, fix) of each finding of `id`.
    fn findings(&self, id: &str) -> Vec<(String, String, String)> {
        let out = Command::new(env!("CARGO_BIN_EXE_regolith-doctor"))
            .arg("--root")
            .arg(&self.0)
            .args(["--home", HOME, "--json", "check", "--id", id])
            .env_clear()
            // Under a coverage run, the profile file of the instrumented binary.
            .envs(std::env::var_os("LLVM_PROFILE_FILE").map(|v| ("LLVM_PROFILE_FILE", v)))
            .output()
            .unwrap();
        let doc: serde_json::Value = serde_json::from_slice(&out.stdout).expect("valid JSON");
        doc["findings"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|f| f["id"] == id)
            .map(|f| {
                let evidence = &f["evidence"][0];
                (
                    format!(
                        "{}:{}",
                        evidence["path"].as_str().unwrap_or_default(),
                        evidence["line"]
                    ),
                    evidence["note"].as_str().unwrap_or_default().to_owned(),
                    f["fixes"][0]["summary"]
                        .as_str()
                        .unwrap_or_default()
                        .to_owned(),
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

/// A user partial copied from an Ubuntu system.
const COPIED: &str = "\
bindsym $mod+Shift+Return exec --no-startup-id x-terminal-emulator -e 'sudo apt-get upgrade'
exec --no-startup-id /usr/lib/x86_64-linux-gnu/polkit-mate/polkit-mate-authentication-agent-1
bindsym $mod+Shift+s exec /snap/bin/spotify
";

#[test]
fn debian_commands_are_reported_on_fedora_only() {
    let fedora = Tree::new("cfg016", System::Fedora);
    fedora.file(&format!("{UI}/60_copied"), COPIED);
    let found = fedora.findings("CFG-016");
    let at = |line: u32| format!("{UI}/60_copied:{line}");
    let mut places: Vec<(String, String)> = found
        .iter()
        .map(|(p, n, _)| (p.clone(), n.clone()))
        .collect();
    places.sort();
    assert_eq!(
        places,
        [
            (at(1), "apt-get".to_owned()),
            (at(1), "x-terminal-emulator".to_owned()),
            (
                at(2),
                "/usr/lib/x86_64-linux-gnu/polkit-mate/polkit-mate-authentication-agent-1"
                    .to_owned()
            ),
            (at(3), "/snap/bin/spotify".to_owned()),
        ]
    );
    let fix = |note: &str| {
        found
            .iter()
            .find(|(_, n, _)| n.ends_with(note))
            .map(|(_, _, fix)| fix.clone())
            .unwrap()
    };
    assert_eq!(
        fix("x-terminal-emulator"),
        "Use `xdg-terminal-exec` instead."
    );
    assert!(fix("apt-get").starts_with("Use `dnf` instead"));
    assert!(fix("polkit-mate-authentication-agent-1").contains("`sudo dnf install mate-polkit`"));
    assert!(fix("spotify").contains("com.spotify.Client"));

    let ubuntu = Tree::new("cfg016-ubuntu", System::Ubuntu);
    ubuntu.file(&format!("{UI}/60_copied"), COPIED);
    assert!(ubuntu.findings("CFG-016").is_empty());
}

#[test]
fn a_copied_debian_terminal_default_is_dropped_not_moved_on_fedora() {
    let line =
        "set_from_resource $wm.program.terminal wm.program.terminal /usr/bin/x-terminal-emulator\n";
    let fedora = Tree::new("cfg012", System::Fedora);
    fedora.file(&format!("{UC}/15_base_launchers"), line);
    let found = fedora.findings("CFG-012");
    // One per session that reads the common-wm partial.
    assert_eq!(found.len(), 2);
    for (place, _, fix) in &found {
        assert_eq!(place, &format!("{UC}/15_base_launchers:1"));
        assert_eq!(
            fix,
            "Remove the line, so that the shipped default `/usr/bin/xdg-terminal-exec` applies in both sessions."
        );
    }
    // CFG-016 reports the same line once per session.
    assert_eq!(fedora.findings("CFG-016").len(), 2);

    // Ubuntu: the user's terminal is installed, so the Xresources line is
    // the advice, as before.
    let ubuntu = Tree::new("cfg012-ubuntu", System::Ubuntu);
    ubuntu.program("/usr/bin/foot").file(
        &format!("{UC}/15_base_launchers"),
        "set_from_resource $wm.program.terminal wm.program.terminal /usr/bin/foot\n",
    );
    let found = ubuntu.findings("CFG-012");
    assert_eq!(found.len(), 2);
    assert_eq!(
        found[0].2,
        "Put `wm.program.terminal: /usr/bin/foot` into ~/.config/regolith3/Xresources instead."
    );
}
