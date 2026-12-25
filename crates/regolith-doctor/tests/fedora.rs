//! End-to-end tests of the Fedora-aware checks and advice: CFG-016,
//! CFG-012's resource default advice, and the package names BAR-002,
//! XRES-001 and XRES-006 give, each on an rpm system and on a dpkg system,
//! on trees built at run time.

use std::os::unix::fs::PermissionsExt;
use std::path::PathBuf;
use std::process::Command;

use doctor_core::archive::gzip;
use doctor_core::testutil::{Rpm, RpmFile, rpm_database};

const HOME: &str = "/home/user";
const UI: &str = "/home/user/.config/regolith3/i3/config.d";
const UC: &str = "/home/user/.config/regolith3/common-wm/config.d";
const XRES: &str = "/home/user/.config/regolith3/Xresources";
const LAUNCHERS: &str = "/usr/share/regolith/common/config.d/15_base_launchers";
const COPR_ID: &str = "copr:copr.fedorainfracloud.org:group_regolith:regolith-unstable";

/// The packages every tree has installed.
const SESSION_PACKAGES: [&str; 4] = [
    "regolith-session-flashback",
    "regolith-session-sway",
    "regolith-session-common",
    "regolith-wm-config",
];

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
                    include /usr/share/regolith/WM/config.d/*\n\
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
        match system {
            System::Fedora => {
                tree.file("/etc/os-release", "ID=fedora\nVERSION_ID=44\n")
                    .file("/proc/sys/kernel/arch", "x86_64\n")
                    .rpms(Vec::new())
                    .file(
                        &format!("/etc/yum.repos.d/_{COPR_ID}.repo"),
                        format!(
                            "[{COPR_ID}]\nname=Copr repo for regolith-unstable\nbaseurl=https://download.copr.fedorainfracloud.org/results/@regolith/regolith-unstable/fedora-$releasever-$basearch/\nenabled=1\n"
                        ),
                    );
            }
            System::Ubuntu => {
                let status: String = SESSION_PACKAGES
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

    /// Caches the Regolith COPR's metadata as dnf5 does, offering `names`.
    fn cache(&self, names: &[&str]) -> &Self {
        let mut xml = String::from("<metadata>\n");
        for name in names {
            xml.push_str(&format!(
                "<package type=\"rpm\"><name>{name}</name><arch>noarch</arch></package>\n"
            ));
        }
        xml.push_str("</metadata>\n");
        let dir = format!("/var/cache/libdnf5/{COPR_ID}-b2655adbcb051bbf/repodata");
        self.file(
            &format!("{dir}/repomd.xml"),
            "<repomd><data type=\"primary\"><location href=\"repodata/1-primary.xml.gz\"/></data></repomd>\n",
        )
        .file(&format!("{dir}/1-primary.xml.gz"), gzip(xml.as_bytes()))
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

    /// The shipped i3 bar partial, whose bar runs the shipped i3xrocks
    /// command.
    fn i3_bar(&self) -> &Self {
        self.file(
            "/usr/share/regolith/i3/config.d/70_bar",
            "set_from_resource $wm.bar.status_command wm.bar.status_command i3xrocks -u ~/.config/regolith3/i3xrocks/conf.d -d /usr/share/i3xrocks/conf.d\n\
             bar {\n  status_command $wm.bar.status_command\n}\n",
        )
    }

    fn program(&self, path: &str) -> &Self {
        self.file(path, "#!/bin/sh\n");
        std::fs::set_permissions(self.host(path), std::fs::Permissions::from_mode(0o755)).unwrap();
        self
    }

    /// Writes rpm's database: the tree's own packages, then `extra`.
    fn rpms(&self, extra: Vec<Rpm>) -> &Self {
        let mut rpms: Vec<Rpm> = SESSION_PACKAGES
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
        rpms.extend(extra);
        self.file("/usr/lib/sysimage/rpm/rpmdb.sqlite", rpm_database(&rpms))
    }

    /// (path:line, note, fix) of each finding of `id`.
    fn findings(&self, id: &str) -> Vec<(String, String, String)> {
        self.report(id)
            .iter()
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

    /// The message of each finding of `id`.
    fn messages(&self, id: &str) -> Vec<String> {
        self.report(id)
            .iter()
            .map(|f| f["message"].as_str().unwrap_or_default().to_owned())
            .collect()
    }

    /// The findings of `id`, as `check --json` prints them.
    fn report(&self, id: &str) -> Vec<serde_json::Value> {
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
            .cloned()
            .collect()
    }
}

impl Drop for Tree {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

#[test]
fn workspace_memory_install_advice_uses_the_package_database() {
    let ubuntu = Tree::new("workspace-memory-deb", System::Ubuntu);
    let fedora = Tree::new("workspace-memory-rpm", System::Fedora);
    for tree in [&ubuntu, &fedora] {
        tree.file(
            "/usr/share/wayland-sessions/regolith-wayland.desktop",
            "[Desktop Entry]\nName=Regolith on Wayland\n",
        );
    }

    ubuntu.file(
        "/var/lib/dpkg/status",
        "Package: regolith-i3-root-config\nStatus: install ok installed\nVersion: 1\nRecommends: workspace-restorer | regolith-i3-workspace-memory\n",
    );
    let deb = ubuntu.report("DISP-015");
    assert_eq!(deb.len(), 1);
    assert_eq!(deb[0]["evidence"][0]["path"], "/var/lib/dpkg/status");
    assert_eq!(deb[0]["evidence"][0]["line"], 4);
    assert_eq!(deb[0]["evidence"][0]["note"], "not-installed");
    assert!(
        deb[0]["fixes"][0]["summary"]
            .as_str()
            .unwrap()
            .contains("apt install regolith-i3-workspace-memory")
    );

    let mut config = Rpm::regolith("regolith-i3-root-config");
    config.recommends =
        vec!["(regolith-i3-workspace-memory-tools or workspace-restorer)".to_owned()];
    fedora.rpms(vec![config.clone()]);
    assert!(fedora.report("DISP-015").is_empty());
    config.recommends = vec!["(workspace-restorer or regolith-i3-workspace-memory)".to_owned()];
    fedora.rpms(vec![config]);

    let dropin = "/etc/dnf/libdnf5.conf.d/71-local-policy.conf";
    let main = "/etc/dnf/dnf.conf";
    fedora.file(dropin, "[main]\ninstall_weak_deps=no\n");
    for (config, weak_deps_source) in [
        ("[main]\n# Inherit local policy\n", Some(dropin)),
        ("[main]\ninstall_weak_deps = True\n", None),
        ("[main]\ninstall_weak_deps = invalid\n", Some(dropin)),
        ("[main]\ninstall_weak_deps = False\n", Some(main)),
    ] {
        fedora.file(main, config);
        let rpm = fedora.report("DISP-015");
        assert_eq!(rpm.len(), 1);
        let evidence = rpm[0]["evidence"].as_array().unwrap();
        assert_eq!(evidence[0]["path"], "/usr/lib/sysimage/rpm/rpmdb.sqlite");
        assert_eq!(evidence[0]["note"], "not-installed");
        assert_eq!(evidence.len(), 1 + usize::from(weak_deps_source.is_some()));
        if let Some(source) = weak_deps_source {
            assert_eq!(evidence[1]["path"], source);
            assert_eq!(evidence[1]["line"], 2);
        }
        assert!(
            rpm[0]["fixes"][0]["summary"]
                .as_str()
                .unwrap()
                .contains("dnf install regolith-i3-workspace-memory")
        );
    }

    std::fs::remove_file(ubuntu.host("/usr/share/xsessions/regolith-x11.desktop")).unwrap();
    assert!(ubuntu.report("DISP-015").is_empty());
}

#[test]
fn shipped_sway_directives_stay_quiet_on_debian_and_fedora() {
    let fedora = Tree::new("shipped-sway-fc", System::Fedora);
    let ubuntu = Tree::new("shipped-sway-ubuntu", System::Ubuntu);
    let debian = Tree::new("shipped-sway-debian", System::Ubuntu);
    debian.file("/etc/os-release", "ID=debian\nVERSION_CODENAME=trixie\n");
    for tree in [fedora, ubuntu, debian] {
        tree.file(
            "/usr/share/regolith/sway/config.d/63_window_defaults",
            "bindsym button3 focus parent; sticky toggle\n\
             bindsym KP_Begin nop\n\
             tiling_drag modifier\n\
             output DP-6 mirror off\n",
        )
        .program("/usr/bin/sway")
        .file(
            "/usr/share/man/man5/sway.5.gz",
            gzip(b"Mouse bindings are supported."),
        );
        for id in ["CFG-021", "CFG-022", "CFG-023", "CFG-024"] {
            assert!(tree.report(id).is_empty(), "{id}");
        }
    }
}

/// A user partial copied from an Ubuntu system.
const COPIED: &str = "\
bindsym $mod+Shift+Return exec --no-startup-id x-terminal-emulator -e 'sudo apt-get upgrade'
exec --no-startup-id /usr/lib/x86_64-linux-gnu/polkit-mate/polkit-mate-authentication-agent-1
bindsym $mod+Shift+s exec /snap/bin/spotify
exec --no-startup-id sh -c 'if dpkg-query -W redshift; then redshift; fi'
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
            (at(4), "dpkg-query".to_owned()),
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
    assert_eq!(
        fix("dpkg-query"),
        "Use `rpm` instead: Fedora installs packages with dnf and queries them with rpm."
    );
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

#[test]
fn looks_are_offered_only_when_the_repositories_have_them() {
    let look = |name: &str| format!("regolith.look.path: /usr/share/regolith-look/{name}\n");
    let fedora = Tree::new("xres006", System::Fedora);
    fedora.cache(&["regolith-look-default", "regolith-look-nord"]);
    fedora.file(XRES, look("nord"));
    let found = fedora.findings("XRES-006");
    assert_eq!(found.len(), 1);
    assert_eq!(
        found[0].2,
        "Install the look with `sudo dnf install regolith-look-nord`, or choose an installed one with `regolith-look set <name>`."
    );
    fedora.file(XRES, look("catppuccin"));
    let found = fedora.findings("XRES-006");
    assert!(
        found[0]
            .2
            .starts_with("The enabled Regolith repositories have no regolith-look-catppuccin"),
        "{}",
        found[0].2
    );
    // Without dnf's cache the doctor cannot know.
    std::fs::remove_dir_all(fedora.host("/var/cache/libdnf5")).unwrap();
    let found = fedora.findings("XRES-006");
    assert!(
        found[0].2.starts_with("`dnf list 'regolith-look-*'`"),
        "{}",
        found[0].2
    );

    let ubuntu = Tree::new("xres006-ubuntu", System::Ubuntu);
    ubuntu.file(XRES, look("catppuccin"));
    let found = ubuntu.findings("XRES-006");
    assert_eq!(
        found[0].2,
        "Install the look with `sudo apt install regolith-look-catppuccin`, or choose an installed one with `regolith-look set <name>`."
    );
}

#[test]
fn user_program_keys_suggest_their_package_on_fedora() {
    let lines = "wm.program.1: /usr/bin/nm-applet\n";
    let fedora = Tree::new("xres001", System::Fedora);
    fedora.file(XRES, lines);
    let found = fedora.findings("XRES-001");
    assert_eq!(found.len(), 1);
    assert_eq!(found[0].0, format!("{XRES}:1"));
    assert!(
        found[0].2.starts_with(
            "Install regolith-wm-user-programs with `sudo dnf install regolith-wm-user-programs`"
        ),
        "{}",
        found[0].2
    );
    // Known not to be offered: the advice as before.
    fedora.cache(&["regolith-look-default"]);
    assert!(
        fedora.findings("XRES-001")[0]
            .2
            .starts_with("Remove the line")
    );

    let ubuntu = Tree::new("xres001-ubuntu", System::Ubuntu);
    ubuntu.file(XRES, lines);
    assert!(
        ubuntu.findings("XRES-001")[0]
            .2
            .starts_with("Remove the line")
    );
}

#[test]
fn missing_bar_scripts_name_their_package_on_fedora() {
    // A user conf.d folder hides the shipped one, so the block names its
    // command.
    let block = "[bluetooth]\ncommand=/usr/share/i3xrocks/scripts/bluetooth\ninterval=10\n";
    let conf = "/home/user/.config/regolith3/i3xrocks/conf.d/30_bluetooth";
    let fedora = Tree::new("bar002", System::Fedora);
    fedora
        .cache(&["i3xrocks-bluetooth"])
        .file(conf, block)
        .i3_bar();
    let found = fedora.findings("BAR-002");
    assert_eq!(found.len(), 1);
    assert_eq!(
        found[0].2,
        "Install it with `sudo dnf install i3xrocks-bluetooth`, or change the block's command."
    );

    let ubuntu = Tree::new("bar002-ubuntu", System::Ubuntu);
    ubuntu.file(conf, block).i3_bar();
    let found = ubuntu.findings("BAR-002");
    assert_eq!(
        found[0].2,
        "Install the package that provides /usr/share/i3xrocks/scripts/bluetooth, or change the block's command."
    );
}

#[test]
fn program_resources_are_reported_in_one_sentence() {
    let fedora = Tree::new("cfg016-xres", System::Fedora);
    fedora.file(
        XRES,
        "wm.program.terminal: /snap/bin/ghostty\nwm.program.files: /usr/bin/x-terminal-emulator -e ranger\n",
    );
    let mut messages = fedora.messages("CFG-016");
    messages.sort();
    messages.dedup();
    assert_eq!(
        messages,
        [format!(
            "`wm.program.terminal` at {XRES}:1 runs `/snap/bin/ghostty`, a Snap application that is not installed, so the command fails"
        ),]
    );
    // A key a loaded line reads: `wm.program.files` has none in this tree.
    fedora.file(
        &format!("{UC}/20_files"),
        "set_from_resource $files wm.program.files nautilus\nbindsym $mod+e exec $files\n",
    );
    let mut messages = fedora.messages("CFG-016");
    messages.sort();
    messages.dedup();
    assert_eq!(
        messages,
        [
            format!(
                "`wm.program.files` at {XRES}:2 runs `/usr/bin/x-terminal-emulator`, Debian's alternative for the default terminal, which Fedora does not have, so the command fails"
            ),
            format!(
                "`wm.program.terminal` at {XRES}:1 runs `/snap/bin/ghostty`, a Snap application that is not installed, so the command fails"
            ),
        ]
    );

    let ubuntu = Tree::new("cfg016-xres-ubuntu", System::Ubuntu);
    ubuntu.file(XRES, "wm.program.terminal: /snap/bin/ghostty\n");
    assert!(ubuntu.messages("CFG-016").is_empty());
}

#[test]
fn bare_i3xrocks_package_names_point_to_the_installed_script() {
    // Blocks that name the packages as commands, as old configurations do.
    let blocks =
        "[DATE]\ncommand=i3xrocks-date\ninterval=1\n\n[TIME]\ncommand=i3xrocks-time\ninterval=1\n";
    let conf = "/home/user/.config/regolith3/i3xrocks/conf.d/config";
    let script = "/usr/share/i3xrocks/scripts/time";
    let fedora = Tree::new("bar002-bare", System::Fedora);
    fedora
        .rpms(vec![
            Rpm::regolith("i3xrocks-time")
                .with_files(vec![RpmFile::regular(script, "#!/bin/sh\n")]),
        ])
        .program(script)
        .cache(&["i3xrocks-time"])
        .file(conf, blocks)
        .i3_bar();
    let mut found = fedora.findings("BAR-002");
    found.sort();
    assert_eq!(
        found,
        [
            (
                format!("{conf}:2"),
                "the command of the block [DATE]".to_owned(),
                "The enabled Regolith repositories have no i3xrocks-date: change the block's command."
                    .to_owned()
            ),
            (
                format!("{conf}:6"),
                "the command of the block [TIME]".to_owned(),
                "i3xrocks-time is no command: i3xrocks-time, which is installed, has the block's script at /usr/share/i3xrocks/scripts/time; make that the block's command."
                    .to_owned()
            ),
        ]
    );
    // Not installed but offered: install it, then name the script.
    fedora.rpms(Vec::new());
    std::fs::remove_file(fedora.host(script)).unwrap();
    let found = fedora.findings("BAR-002");
    assert_eq!(
        found[1].2,
        "i3xrocks-time is no command: install the package with `sudo dnf install i3xrocks-time` and make /usr/share/i3xrocks/scripts/time the block's command."
    );
    // Without dnf's cache the doctor cannot know.
    std::fs::remove_dir_all(fedora.host("/var/cache/libdnf5")).unwrap();
    let found = fedora.findings("BAR-002");
    assert_eq!(
        found[1].2,
        "If `dnf list i3xrocks-time` finds the package, install it with `sudo dnf install i3xrocks-time` and make /usr/share/i3xrocks/scripts/time the block's command; otherwise change the block's command."
    );

    // Ubuntu: the advice as before, even with the script installed.
    let ubuntu = Tree::new("bar002-bare-ubuntu", System::Ubuntu);
    ubuntu.program(script).file(conf, blocks).i3_bar();
    let mut found = ubuntu.findings("BAR-002");
    found.sort();
    let fixes: Vec<&str> = found.iter().map(|(_, _, fix)| fix.as_str()).collect();
    assert_eq!(
        fixes,
        [
            "Install the package that provides i3xrocks-date, or change the block's command.",
            "Install the package that provides i3xrocks-time, or change the block's command.",
        ]
    );
}
