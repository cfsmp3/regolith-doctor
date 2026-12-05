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
    for file in &sections.xresources.files {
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
    let _ = match (file.state, &file.text) {
        (DumpState::Ok, Some(text)) => {
            let _ = writeln!(out, "--- {path}:");
            out.push_str(text);
            if !text.is_empty() && !text.ends_with('\n') {
                out.push('\n');
            }
            Ok(())
        }
        (DumpState::Ok, None) | (DumpState::Missing, _) => {
            writeln!(out, "--- [{path} does not exist]")
        }
        (DumpState::Unreadable, _) => writeln!(out, "--- [{path} cannot be read]"),
        (DumpState::TooLarge, _) => writeln!(out, "--- [{path} is larger than 1 MiB]"),
        (DumpState::NotText, _) => writeln!(out, "--- [{path} is not UTF-8 text]"),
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
