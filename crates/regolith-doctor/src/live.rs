//! The `live` command: what the probes found, in one shape for both
//! window managers.

use doctor_core::probe::view::{self, Bar, Database, Entry, LoadedConfig, Output, Workspace};
use doctor_core::probe::{
    BUS_NOTIFICATIONS, BUS_PORTAL, Probes, SYSTEMD_ENVIRONMENT, SYSTEMD_UNITS, Source, X11_SCREEN,
};
use doctor_core::{ExitStatus, FileKind, RootFs, Session};
use serde::Serialize;
use serde_json::Value;

use crate::Failure;
use crate::cli::{Global, SessionArg};

/// Version of the `live --json` document.
const SCHEMA_VERSION: u32 = 1;

#[derive(Debug, Serialize)]
struct LiveDoc {
    schema_version: u32,
    session: Option<Session>,
    source: Option<Source>,
    wm: Option<WmDoc>,
    /// The `x11.screen` data.
    screen: Option<Value>,
    bus: Option<BusDoc>,
    systemd: Option<SystemdDoc>,
    journal: Option<Vec<Entry>>,
}

#[derive(Debug, Serialize)]
struct WmDoc {
    version: VersionDoc,
    socket: Option<String>,
    config: ConfigDoc,
    outputs: Option<Vec<Output>>,
    workspaces: Option<Vec<Workspace>>,
    bars: Option<Vec<Bar>>,
    resources: Option<Database>,
}

#[derive(Debug, Default, Serialize)]
struct VersionDoc {
    major: Option<i64>,
    minor: Option<i64>,
    patch: Option<i64>,
    human_readable: Option<String>,
}

#[derive(Debug, Serialize)]
struct ConfigDoc {
    root: RootDoc,
    files: Option<Vec<FileDoc>>,
}

#[derive(Debug, Serialize)]
struct RootDoc {
    path: Option<String>,
    matches_disk: Option<bool>,
}

#[derive(Debug, Serialize)]
struct FileDoc {
    path: String,
    matches_disk: Option<bool>,
    exists: Option<bool>,
}

#[derive(Debug, Serialize)]
struct BusDoc {
    notifications: Option<Value>,
    portal: Option<Value>,
}

#[derive(Debug, Serialize)]
struct SystemdDoc {
    units: Option<Value>,
    environment: Option<Value>,
}

/// Whether loaded contents equal the file's bytes under the root:
/// `false` when the file is gone, `None` when it cannot be read.
fn matches_disk(fs: &RootFs, path: &str, loaded: &str) -> Option<bool> {
    match fs.read(path) {
        Ok(Some(bytes)) => Some(bytes == loaded.as_bytes()),
        Ok(None) => match fs.kind(path) {
            Ok(FileKind::Missing) => Some(false),
            _ => None,
        },
        Err(_) => None,
    }
}

fn wm(fs: &RootFs, probes: &Probes, session: Session) -> WmDoc {
    let version = view::version(probes);
    let root_path = version
        .as_ref()
        .and_then(|v| v.loaded_config_file_name.clone());
    let config = match view::config(probes, session) {
        Some(LoadedConfig::Root(text)) => ConfigDoc {
            root: RootDoc {
                matches_disk: root_path
                    .as_deref()
                    .and_then(|path| matches_disk(fs, path, &text)),
                path: root_path,
            },
            files: None,
        },
        Some(LoadedConfig::Files(files)) => {
            let root = files.first();
            let path = root_path.or_else(|| root.map(|f| f.path.clone()));
            ConfigDoc {
                root: RootDoc {
                    matches_disk: match (&path, root) {
                        (Some(path), Some(root)) => matches_disk(fs, path, &root.raw),
                        _ => None,
                    },
                    path,
                },
                files: Some(
                    files
                        .iter()
                        .map(|f| FileDoc {
                            path: f.path.clone(),
                            matches_disk: matches_disk(fs, &f.path, &f.raw),
                            exists: fs.exists(&f.path).ok(),
                        })
                        .collect(),
                ),
            }
        }
        None => ConfigDoc {
            root: RootDoc {
                path: root_path,
                matches_disk: None,
            },
            files: None,
        },
    };
    WmDoc {
        version: version
            .map(|v| VersionDoc {
                major: v.major,
                minor: v.minor,
                patch: v.patch,
                human_readable: v.human_readable,
            })
            .unwrap_or_default(),
        socket: probes.socket().map(str::to_owned),
        config,
        outputs: view::outputs(probes, session),
        workspaces: view::workspaces(probes),
        bars: view::bars(probes, session),
        resources: view::resources(probes, session),
    }
}

fn document(fs: &RootFs, probes: &Probes, wanted: SessionArg) -> LiveDoc {
    let session = probes.session();
    let shown = session.filter(|s| wanted.session().is_none_or(|w| w == *s));
    let data = |name: &str| probes.data(name).cloned();
    let (notifications, portal) = (data(BUS_NOTIFICATIONS), data(BUS_PORTAL));
    let bus = (notifications.is_some() || portal.is_some()).then_some(BusDoc {
        notifications,
        portal,
    });
    let (units, environment) = (data(SYSTEMD_UNITS), data(SYSTEMD_ENVIRONMENT));
    let systemd =
        (units.is_some() || environment.is_some()).then_some(SystemdDoc { units, environment });
    LiveDoc {
        schema_version: SCHEMA_VERSION,
        session,
        source: probes.source(),
        wm: shown.map(|s| wm(fs, probes, s)),
        screen: data(X11_SCREEN),
        bus,
        systemd,
        journal: view::journal(probes),
    }
}

pub fn live(global: &Global, probes: &Probes, wanted: SessionArg) -> Result<ExitStatus, Failure> {
    let fs = RootFs::new(&global.root).map_err(|e| Failure::Error(e.to_string()))?;
    let doc = document(&fs, probes, wanted);
    if global.json {
        crate::print_json(&doc)?;
    } else {
        print_text(&doc);
    }
    Ok(ExitStatus::Clean)
}

fn text(value: &Option<String>) -> &str {
    value.as_deref().unwrap_or("-")
}

fn flag(value: Option<bool>) -> &'static str {
    match value {
        Some(true) => "yes",
        Some(false) => "no",
        None => "unknown",
    }
}

/// Where the session data came from, as the text says it.
fn source_text(source: Option<Source>) -> &'static str {
    match source {
        Some(Source::Live) => "the running session",
        Some(Source::Snapshot) => "a snapshot",
        None => "nothing",
    }
}

fn print_text(doc: &LiveDoc) {
    let source = source_text(doc.source);
    match doc.session {
        Some(session) => println!("session: {session} (from {source})"),
        None => println!("session: none found"),
    }
    if let Some(wm) = &doc.wm {
        println!(
            "version: {}",
            wm.version.human_readable.as_deref().unwrap_or("unknown")
        );
        println!("socket: {}", text(&wm.socket));
        println!(
            "configuration: {} (matches the file: {})",
            text(&wm.config.root.path),
            flag(wm.config.root.matches_disk)
        );
        for file in wm.config.files.iter().flatten().skip(1) {
            println!(
                "  loaded {} (matches the file: {}, exists: {})",
                file.path,
                flag(file.matches_disk),
                flag(file.exists)
            );
        }
        for output in wm.outputs.iter().flatten() {
            let r = output.rect;
            println!(
                "output {}: {}{} {}x{}+{}+{}, workspace {}",
                output.name,
                if output.active { "active" } else { "inactive" },
                if output.primary { ", primary" } else { "" },
                r.width,
                r.height,
                r.x,
                r.y,
                text(&output.current_workspace)
            );
        }
        for workspace in wm.workspaces.iter().flatten() {
            println!(
                "workspace {} on {}{}{}",
                workspace.name,
                text(&workspace.output),
                if workspace.visible { ", visible" } else { "" },
                if workspace.focused { ", focused" } else { "" }
            );
        }
        for bar in wm.bars.iter().flatten() {
            println!(
                "bar {}: tray on [{}], status command {}",
                bar.id,
                bar.tray_outputs.join(", "),
                text(&bar.status_command)
            );
        }
        match &wm.resources {
            Some(db) => println!("resources: {} loaded", db.0.len()),
            None => println!("resources: unknown"),
        }
    }
    let screen = doc
        .screen
        .clone()
        .and_then(|v| serde_json::from_value::<view::Screen>(v).ok());
    for monitor in screen.iter().flat_map(|s| s.monitors.iter().flatten()) {
        println!(
            "monitor {}: {}x{}{:+}{:+}, {}x{} mm{}{}",
            monitor.name,
            monitor.width,
            monitor.height,
            monitor.x,
            monitor.y,
            monitor.width_mm,
            monitor.height_mm,
            if monitor.primary { ", primary" } else { "" },
            if monitor.automatic { ", automatic" } else { "" }
        );
    }
    match &doc.bus {
        Some(bus) => {
            let owner = |v: &Option<Value>| {
                v.as_ref()
                    .and_then(|v| v.get("owner"))
                    .and_then(Value::as_str)
                    .unwrap_or("none")
                    .to_owned()
            };
            println!("notifications: owned by {}", owner(&bus.notifications));
            println!("portal: owned by {}", owner(&bus.portal));
        }
        None => println!("bus: not reachable"),
    }
    match doc.systemd.as_ref().and_then(|s| s.units.as_ref()) {
        Some(Value::Array(units)) => {
            for unit in units {
                let field = |k: &str| unit.get(k).and_then(Value::as_str).unwrap_or("-");
                println!(
                    "unit {}: {} ({})",
                    field("unit"),
                    field("active_state"),
                    field("sub_state")
                );
            }
        }
        _ => println!("units: unknown"),
    }
    match &doc.journal {
        Some(entries) => println!("journal: {} entries", entries.len()),
        None => println!("journal: unknown"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_source_is_named_in_words() {
        assert_eq!(source_text(Some(Source::Live)), "the running session");
        assert_eq!(source_text(Some(Source::Snapshot)), "a snapshot");
        assert_eq!(source_text(None), "nothing");
    }
}
