//! The text report: the sections as regolith-diagnostic prints them, then
//! the findings as `check` prints them.

use std::fmt::Write as _;

use doctor_core::Session;

use super::sections::{DumpState, FileDump, I3XROCKS, Listing, Loaded, SchemaDump, Sections, Wm};

/// The text report. `time` is the header's time, `findings` the text
/// `check` prints.
pub fn render(time: Option<&str>, sections: &Sections, findings: &str) -> String {
    // Writing to a String cannot fail, so the results are ignored.
    let mut out = String::new();
    let _ = writeln!(
        out,
        "--- Regolith Diagnostic - {}",
        time.unwrap_or("unknown")
    );
    dump(&mut out, &sections.version);

    let session = &sections.session;
    let _ = writeln!(
        out,
        "XDG_SESSION_TYPE={}",
        session.xdg_session_type.as_deref().unwrap_or("")
    );
    let _ = writeln!(
        out,
        "DESKTOP_SESSION={}",
        session.desktop_session.as_deref().unwrap_or("")
    );
    if session.installed.is_empty() {
        out.push_str("Installed sessions: none\n");
    } else {
        let _ = writeln!(out, "Installed sessions: {}", session.installed.join(" "));
    }

    out.push_str("--- System Info\n");
    match &sections.system {
        Some(u) => {
            let _ = writeln!(
                out,
                "{} {} {} {} {}",
                u.sysname, u.nodename, u.release, u.version, u.machine
            );
        }
        None => {
            let _ = writeln!(out, "--- [kernel identity {}]", sections.system_status);
        }
    }

    dump(&mut out, &sections.lsb_release);

    let d = &sections.distribution;
    out.push_str("--- Distribution\n");
    let _ = writeln!(out, "Name: {}", d.name);
    let _ = writeln!(out, "Version: {}", d.version);
    let _ = writeln!(out, "Codename: {}", d.codename);
    let _ = writeln!(out, "ID: {}", d.id);
    let _ = writeln!(out, "ID-like: {}", d.id_like);
    if let Some(file) = &d.dump {
        dump(&mut out, file);
    }

    out.push_str("--- Regolith packages\n");
    let packages = &sections.packages;
    let system = packages.system.as_str();
    match packages.dpkg.as_ref().or(packages.rpm.as_ref()) {
        None => {
            let _ = writeln!(out, "[no {system} database]");
        }
        Some(lines) => {
            let _ = writeln!(out, "{system}:");
            if lines.is_empty() {
                out.push_str("[no Regolith packages installed]\n");
            }
            for p in lines {
                out.push_str(&p.name);
                if let Some(arch) = &p.arch {
                    let _ = write!(out, ":{arch}");
                }
                let _ = write!(out, " {}", p.version);
                if p.state != "installed" {
                    let _ = write!(out, " ({})", p.state);
                }
                out.push('\n');
            }
        }
    }

    out.push_str("--- Regolith package sources\n");
    if sections.sources.is_empty() {
        out.push_str("--- [no Regolith package sources found]\n");
    }
    for file in &sections.sources {
        let _ = writeln!(out, "--- {}:", file.path);
        for line in &file.lines {
            let _ = writeln!(out, "{line}");
        }
    }

    out.push_str("--- Xresources\n");
    if sections.xresources.files.is_empty() {
        out.push_str("--- [no home]\n");
    }
    let mut session = None;
    for file in &sections.xresources.files {
        if let Some(current) = file.session.filter(|&current| Some(current) != session) {
            let _ = writeln!(out, "[{current}]");
        }
        session = file.session;
        dump(&mut out, file);
    }
    for (_, loaded) in sections.xresources.loaded.iter() {
        loaded_resources(&mut out, loaded);
    }

    for (session, wm) in sections.wm.iter() {
        window_manager(&mut out, session, wm);
    }

    match &sections.i3xrocks {
        None => {
            let _ = writeln!(out, "--- [{I3XROCKS} does not exist]");
        }
        Some(paths) => {
            out.push_str("--- i3xrocks config\n");
            for path in paths {
                let _ = writeln!(out, "{path}");
            }
        }
    }

    out.push_str("--- dconf\n");
    for (session, schemas) in sections.dconf.iter() {
        let _ = writeln!(out, "[{session}]");
        for (schema, keys) in &schemas.0 {
            settings(&mut out, schema, keys);
        }
    }

    out.push_str("--- Findings\n");
    out.push_str(findings);
    out
}

/// The file-dump rule.
fn dump(out: &mut String, file: &FileDump) {
    let path = &file.path;
    let layer = file
        .layer
        .as_ref()
        .map_or_else(String::new, |layer| format!(" (layer: {layer})"));
    let _ = match (file.state, &file.text) {
        (DumpState::Ok, Some(text)) => {
            let _ = writeln!(out, "--- {path}:{layer}");
            out.push_str(text);
            if !text.is_empty() && !text.ends_with('\n') {
                out.push('\n');
            }
            Ok(())
        }
        (DumpState::Ok, None) | (DumpState::Missing, _) => {
            writeln!(out, "--- [{path} does not exist]")
        }
        (DumpState::Unreadable, _) => writeln!(out, "--- [{path} cannot be read]{layer}"),
        (DumpState::TooLarge, _) => writeln!(out, "--- [{path} is larger than 1 MiB]{layer}"),
        (DumpState::NotText, _) => writeln!(out, "--- [{path} is not UTF-8 text]{layer}"),
    };
}

fn loaded_resources(out: &mut String, loaded: &Loaded) {
    match (&loaded.text, loaded.status) {
        (Some(text), _) => {
            out.push_str(text);
            if !text.is_empty() && !text.ends_with('\n') {
                out.push('\n');
            }
        }
        (None, "ok") => out.push_str("--- [no loaded resources]\n"),
        (None, status) => {
            let _ = writeln!(out, "--- [loaded resources {status}]");
        }
    }
}

fn window_manager(out: &mut String, session: Session, wm: &Wm) {
    let name = match session {
        Session::Sway => "sway",
        _ => "i3",
    };
    let _ = writeln!(out, "--- {name}");
    match &wm.installed {
        Some(installed) => {
            let _ = writeln!(
                out,
                "installed: {} {}",
                installed.package, installed.version
            );
        }
        None => out.push_str("installed: not installed\n"),
    }
    let _ = writeln!(
        out,
        "running: {}",
        wm.running.as_deref().unwrap_or("not running")
    );
    dump(out, &wm.config);
    for file in &wm.administrator_configs {
        dump(out, file);
    }
    match &wm.user_config {
        Some(file) => dump(out, file),
        None => out.push_str("--- [no home]\n"),
    }
    let path = format!("/usr/share/regolith/{name}/config.d");
    match &wm.partials {
        Listing::Missing => {
            let _ = writeln!(out, "--- [{path} does not exist]");
        }
        Listing::Unreadable => {
            let _ = writeln!(out, "--- [{path} cannot be read]");
        }
        Listing::Entries(entries) => {
            for e in entries {
                let _ = write!(
                    out,
                    "{} {} {} {} {} {}",
                    e.mode, e.owner, e.group, e.size, e.mtime, e.name
                );
                if let Some(target) = &e.target {
                    let _ = write!(out, " -> {target}");
                }
                out.push('\n');
            }
        }
    }
}

fn settings(out: &mut String, schema: &str, keys: &SchemaDump) {
    match keys {
        None => {
            let _ = writeln!(out, "--- [schema {schema} is not installed]");
        }
        Some(keys) => {
            for (key, value) in &keys.0 {
                let _ = writeln!(out, "{schema} {key} {value}");
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use doctor_core::installed::PackageSystem;

    use super::super::sections::{
        Distribution, InstalledWm, ListEntry, Ordered, PackageLine, Packages, PerSession,
        SessionLines, SourceFile, Uname, Xresources,
    };
    use super::*;

    fn file(path: &str, state: DumpState, text: Option<&str>) -> FileDump {
        FileDump {
            path: path.to_owned(),
            state,
            text: text.map(str::to_owned),
            layer: None,
            session: None,
        }
    }

    fn line(name: &str, arch: Option<&str>, state: &str) -> PackageLine {
        PackageLine {
            name: name.to_owned(),
            arch: arch.map(str::to_owned),
            version: "1.0".to_owned(),
            state: state.to_owned(),
        }
    }

    fn entry(name: &str, target: Option<&str>) -> ListEntry {
        ListEntry {
            name: name.to_owned(),
            mode: "-rw-r--r--".to_owned(),
            owner: "root".to_owned(),
            group: "root".to_owned(),
            size: 9,
            mtime: "2023-11-14 22:13".to_owned(),
            target: target.map(str::to_owned),
        }
    }

    fn wm(installed: bool, running: Option<&str>, user: Option<FileDump>, partials: Listing) -> Wm {
        Wm {
            installed: installed.then(|| InstalledWm {
                package: "sway-regolith".to_owned(),
                version: "1.11".to_owned(),
            }),
            running: running.map(str::to_owned),
            config: file("/etc/regolith/sway/config", DumpState::Ok, Some("")),
            user_config: user,
            administrator_configs: Vec::new(),
            partials,
        }
    }

    /// Sections with one of every case the text report prints.
    fn sections() -> Sections {
        Sections {
            version: file("/etc/regolith/version", DumpState::Ok, Some("3.5")),
            session: SessionLines {
                xdg_session_type: Some("wayland".to_owned()),
                desktop_session: None,
                installed: Vec::new(),
            },
            system: Some(Uname {
                sysname: "Linux".to_owned(),
                nodename: "box".to_owned(),
                release: "6.17.0".to_owned(),
                version: "#1 SMP".to_owned(),
                machine: "x86_64".to_owned(),
            }),
            system_status: "ok",
            lsb_release: file("/etc/lsb-release", DumpState::Unreadable, None),
            distribution: Distribution {
                name: "Ubuntu 26.04".to_owned(),
                version: "26.04".to_owned(),
                codename: "resolute".to_owned(),
                id: "ubuntu".to_owned(),
                id_like: "debian".to_owned(),
                file: Some("/etc/os-release".to_owned()),
                dump: Some(file("/etc/os-release", DumpState::TooLarge, None)),
            },
            packages: Packages {
                dpkg: None,
                rpm: Some(vec![
                    line("regolith-desktop", Some("x86_64"), "installed"),
                    line("trawld", None, "half-configured"),
                ]),
                system: PackageSystem::Rpm,
            },
            sources: vec![SourceFile {
                path: "/etc/yum.repos.d/regolith.repo".to_owned(),
                lines: vec!["[regolith]".to_owned(), "baseurl=https://x".to_owned()],
            }],
            xresources: Xresources {
                files: Vec::new(),
                loaded: PerSession {
                    sway: Some(Loaded {
                        probe: "trawl.resources",
                        status: "ok",
                        text: Some("*.a: 1".to_owned()),
                    }),
                    i3: Some(Loaded {
                        probe: "x11.resources",
                        status: "ok",
                        text: None,
                    }),
                },
            },
            wm: PerSession {
                sway: Some(wm(
                    true,
                    Some("1.11"),
                    None,
                    Listing::Entries(vec![
                        entry("10_base", None),
                        entry("20_link", Some("10_base")),
                    ]),
                )),
                i3: Some(wm(
                    false,
                    None,
                    Some(file(
                        "/home/u/.config/regolith3/i3/config",
                        DumpState::NotText,
                        None,
                    )),
                    Listing::Unreadable,
                )),
            },
            i3xrocks: None,
            dconf: PerSession {
                sway: Some(Ordered(vec![(
                    "org.gnome.desktop.interface".to_owned(),
                    Some(Ordered(vec![(
                        "gtk-theme".to_owned(),
                        "'Adwaita'".to_owned(),
                    )])),
                )])),
                i3: Some(Ordered(vec![("org.regolith-linux.ilia".to_owned(), None)])),
            },
        }
    }

    #[test]
    fn every_case_prints_as_regolith_diagnostic_does() {
        let text = render(Some("2026-12-07T10:00:00Z"), &sections(), "1 check run\n");
        assert_eq!(
            text,
            "--- Regolith Diagnostic - 2026-12-07T10:00:00Z\n\
             --- /etc/regolith/version:\n\
             3.5\n\
             XDG_SESSION_TYPE=wayland\n\
             DESKTOP_SESSION=\n\
             Installed sessions: none\n\
             --- System Info\n\
             Linux box 6.17.0 #1 SMP x86_64\n\
             --- [/etc/lsb-release cannot be read]\n\
             --- Distribution\n\
             Name: Ubuntu 26.04\n\
             Version: 26.04\n\
             Codename: resolute\n\
             ID: ubuntu\n\
             ID-like: debian\n\
             --- [/etc/os-release is larger than 1 MiB]\n\
             --- Regolith packages\n\
             rpm:\n\
             regolith-desktop:x86_64 1.0\n\
             trawld 1.0 (half-configured)\n\
             --- Regolith package sources\n\
             --- /etc/yum.repos.d/regolith.repo:\n\
             [regolith]\n\
             baseurl=https://x\n\
             --- Xresources\n\
             --- [no home]\n\
             *.a: 1\n\
             --- [no loaded resources]\n\
             --- sway\n\
             installed: sway-regolith 1.11\n\
             running: 1.11\n\
             --- /etc/regolith/sway/config:\n\
             --- [no home]\n\
             -rw-r--r-- root root 9 2023-11-14 22:13 10_base\n\
             -rw-r--r-- root root 9 2023-11-14 22:13 20_link -> 10_base\n\
             --- i3\n\
             installed: not installed\n\
             running: not running\n\
             --- /etc/regolith/sway/config:\n\
             --- [/home/u/.config/regolith3/i3/config is not UTF-8 text]\n\
             --- [/usr/share/regolith/i3/config.d cannot be read]\n\
             --- [/usr/share/i3xrocks does not exist]\n\
             --- dconf\n\
             [sway]\n\
             org.gnome.desktop.interface gtk-theme 'Adwaita'\n\
             [i3]\n\
             --- [schema org.regolith-linux.ilia is not installed]\n\
             --- Findings\n\
             1 check run\n"
        );
    }

    #[test]
    fn the_other_cases() {
        let mut s = sections();
        s.version = file("/etc/regolith/version", DumpState::Missing, None);
        s.session.installed = vec!["regolith-x11", "regolith-wayland"];
        s.system = None;
        s.system_status = "timeout";
        s.distribution.dump = None;
        s.packages = Packages {
            dpkg: Some(Vec::new()),
            rpm: None,
            system: PackageSystem::Dpkg,
        };
        s.sources = Vec::new();
        s.xresources.files = vec![file("/home/u/.Xresources", DumpState::Ok, Some(""))];
        s.xresources.loaded = PerSession {
            sway: Some(Loaded {
                probe: "trawl.resources",
                status: "timeout",
                text: None,
            }),
            i3: Some(Loaded {
                probe: "x11.resources",
                status: "ok",
                text: Some(String::new()),
            }),
        };
        s.wm = PerSession {
            sway: Some(wm(false, None, None, Listing::Missing)),
            i3: None,
        };
        s.i3xrocks = Some(vec![I3XROCKS.to_owned(), format!("{I3XROCKS}/time")]);
        s.dconf = PerSession {
            sway: None,
            i3: None,
        };
        let text = render(None, &s, "");
        assert!(
            text.starts_with(
                "--- Regolith Diagnostic - unknown\n\
             --- [/etc/regolith/version does not exist]\n\
             XDG_SESSION_TYPE=wayland\n\
             DESKTOP_SESSION=\n\
             Installed sessions: regolith-x11 regolith-wayland\n\
             --- System Info\n\
             --- [kernel identity timeout]\n"
            ),
            "{text}"
        );
        assert!(
            text.contains(
                "ID-like: debian\n\
             --- Regolith packages\n\
             dpkg:\n\
             [no Regolith packages installed]\n\
             --- Regolith package sources\n\
             --- [no Regolith package sources found]\n\
             --- Xresources\n\
             --- /home/u/.Xresources:\n\
             --- [loaded resources timeout]\n\
             --- sway\n\
             installed: not installed\n"
            ),
            "{text}"
        );
        assert!(
            text.ends_with(
                "--- [/usr/share/regolith/sway/config.d does not exist]\n\
             --- i3xrocks config\n\
             /usr/share/i3xrocks\n\
             /usr/share/i3xrocks/time\n\
             --- dconf\n\
             --- Findings\n"
            ),
            "{text}"
        );
        s.packages.dpkg = None;
        assert!(render(None, &s, "").contains("--- Regolith packages\n[no dpkg database]\n"));
        // A dump said to be fine but without text reads as missing.
        let mut out = String::new();
        dump(&mut out, &file("/x", DumpState::Ok, None));
        assert_eq!(out, "--- [/x does not exist]\n");
    }
}
