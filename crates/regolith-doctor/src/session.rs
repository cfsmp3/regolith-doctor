//! The `session` command: how each Regolith session is put together, read
//! from files under the root. It writes nothing.

use std::collections::BTreeMap;

use doctor_core::session::env::{Origin, Scope, Value, Var};
use doctor_core::session::envfile::is_valid_name;
use doctor_core::session::{Inputs, SessionModel, autostart, notify, portal};
use doctor_core::{Context, ExitStatus, RootFs};
use serde::Serialize;

use crate::Failure;
use crate::cli::{Global, SessionArg};

/// Version of the `session --json` document.
const SCHEMA_VERSION: u32 = 1;

#[derive(Serialize)]
struct Doc {
    schema_version: u32,
    sessions: BTreeMap<String, SessionDoc>,
}

#[derive(Serialize)]
struct SessionDoc {
    #[serde(skip_serializing_if = "Option::is_none")]
    layout: Option<&'static str>,
    desktops: Vec<String>,
    desktops_from: DesktopsFrom,
    environment: BTreeMap<String, VarDoc>,
    autostart: Vec<AutostartDoc>,
    portals: PortalsDoc,
    notifications: Vec<NotificationDoc>,
}

#[derive(Serialize)]
#[serde(untagged)]
enum DesktopsFrom {
    File { path: String, line: u32 },
    Default(&'static str),
}

#[derive(Serialize)]
struct VarDoc {
    session: ScopeDoc,
    window_manager: ScopeDoc,
}

#[derive(Serialize)]
struct ScopeDoc {
    value: Option<String>,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    unknown: bool,
    origin: Vec<OriginDoc>,
}

#[derive(Serialize)]
struct OriginDoc {
    layer: &'static str,
    path: Option<String>,
    line: Option<u32>,
}

#[derive(Serialize)]
struct AutostartDoc {
    id: String,
    path: Option<String>,
    started: bool,
    reason: Option<&'static str>,
    shadowed: Vec<String>,
}

#[derive(Serialize)]
struct PortalsDoc {
    config: Option<String>,
    fallback: bool,
    interfaces: BTreeMap<&'static str, Option<String>>,
    /// Every backend serving `Settings`, in order.
    settings: Vec<String>,
    /// Every configuration file consulted, in order.
    configs: Vec<String>,
    /// The portal frontend.
    frontend: FrontendDoc,
    /// The configuration files an xdg-desktop-portal older than 1.17
    /// ignores, in the order 1.17 would read them; empty otherwise.
    ignored: Vec<String>,
}

#[derive(Serialize)]
struct FrontendDoc {
    version: Option<String>,
    reads_configuration: bool,
}

#[derive(Serialize)]
struct NotificationDoc {
    source: &'static str,
    path: String,
    name: String,
}

fn origin_doc(origin: &Origin) -> OriginDoc {
    let builtin = origin.layer.is_builtin();
    OriginDoc {
        layer: origin.layer.as_str(),
        path: if builtin { None } else { origin.path.clone() },
        line: if builtin { None } else { origin.line },
    }
}

fn scope_doc(var: Option<&Var>) -> ScopeDoc {
    match var {
        None => ScopeDoc {
            value: None,
            unknown: false,
            origin: Vec::new(),
        },
        Some(var) => ScopeDoc {
            value: var.value.text().map(str::to_owned),
            unknown: var.value == Value::Unknown,
            origin: var.origin.iter().map(origin_doc).collect(),
        },
    }
}

fn session_doc(
    inputs: &Inputs,
    model: &SessionModel,
    vars: &[String],
) -> Result<SessionDoc, Failure> {
    let error = |e: doctor_core::FsError| Failure::Error(e.to_string());
    let env = &model.env;
    let names: Vec<String> = if vars.is_empty() {
        env.session
            .keys()
            .chain(env.window_manager.keys())
            .cloned()
            .collect()
    } else {
        vars.to_vec()
    };
    let environment = names
        .into_iter()
        .map(|name| {
            let doc = VarDoc {
                session: scope_doc(env.scope(Scope::Session).get(&name)),
                window_manager: scope_doc(env.scope(Scope::WindowManager).get(&name)),
            };
            (name, doc)
        })
        .collect();
    let items = autostart::evaluate(inputs, model).map_err(error)?;
    let autostart = items
        .iter()
        .map(|item| AutostartDoc {
            id: item.id.clone(),
            path: item.winner.as_ref().map(|e| e.path.clone()),
            started: item.started(),
            reason: item.reason.map(autostart::Reason::as_str),
            shadowed: item.shadowed.clone(),
        })
        .collect();
    let portals = portal::evaluate(inputs, model).map_err(error)?;
    let interfaces = portals
        .choices
        .iter()
        .map(|(iface, choice)| (*iface, choice.backend().map(str::to_owned)))
        .collect();
    let notifications = notify::candidates(inputs, model.spec.session, &items)
        .map_err(error)?
        .into_iter()
        .map(|c| NotificationDoc {
            source: c.source.as_str(),
            path: c.path,
            name: c.name,
        })
        .collect();
    Ok(SessionDoc {
        layout: model.builtin.map(|release| release.as_str()),
        desktops: model.desktops.clone(),
        desktops_from: match &model.desktops_from {
            Some((path, line)) => DesktopsFrom::File {
                path: path.clone(),
                line: *line,
            },
            None => DesktopsFrom::Default("default"),
        },
        environment,
        autostart,
        portals: PortalsDoc {
            config: portals.config().map(str::to_owned),
            fallback: portals.fallback(),
            interfaces,
            settings: portals.choices["Settings"].backends.clone(),
            configs: portals.configs.iter().map(|c| c.path.clone()).collect(),
            frontend: FrontendDoc {
                version: portals.frontend.version.clone(),
                reads_configuration: portals.frontend.reads_configuration,
            },
            ignored: portals.ignored.clone(),
        },
        notifications,
    })
}

pub fn session(global: &Global, which: SessionArg, vars: &[String]) -> Result<ExitStatus, Failure> {
    if let Some(bad) = vars.iter().find(|v| !is_valid_name(v.as_bytes())) {
        return Err(Failure::Error(format!("`{bad}` is not a variable name")));
    }
    let fs = RootFs::new(&global.root).map_err(|e| Failure::Error(e.to_string()))?;
    let mut cx = Context::new(fs);
    cx.home = crate::home(global);
    cx.user = global.user.clone();
    let error = |e: doctor_core::FsError| Failure::Error(e.to_string());
    let inputs = Inputs::read(&cx).map_err(error)?;
    let mut sessions = BTreeMap::new();
    for spec in inputs.sessions() {
        if which.session().is_some_and(|s| s != spec.session) {
            continue;
        }
        let model = SessionModel::build(&inputs, spec).map_err(error)?;
        sessions.insert(
            spec.session.to_string(),
            session_doc(&inputs, &model, vars)?,
        );
    }
    let doc = Doc {
        schema_version: SCHEMA_VERSION,
        sessions,
    };
    if global.json {
        crate::print_json(&doc)?;
    } else {
        print_text(&doc);
    }
    Ok(ExitStatus::Clean)
}

fn origins(origin: &[OriginDoc]) -> String {
    let parts: Vec<String> = origin
        .iter()
        .map(|o| match (&o.path, o.line) {
            (Some(path), Some(line)) => format!("{} {path}:{line}", o.layer),
            (Some(path), None) => format!("{} {path}", o.layer),
            _ => o.layer.to_owned(),
        })
        .collect();
    parts.join(", then ")
}

fn scope_text(scope: &ScopeDoc) -> String {
    match (&scope.value, scope.unknown) {
        (_, true) => format!("(unknown) from {}", origins(&scope.origin)),
        (Some(value), _) => format!("{value:?} from {}", origins(&scope.origin)),
        (None, _) => "unset".to_owned(),
    }
}

fn print_text(doc: &Doc) {
    if doc.sessions.is_empty() {
        println!("No Regolith session is installed.");
        return;
    }
    for (name, s) in &doc.sessions {
        println!("{name}");
        if let Some(layout) = s.layout {
            println!("  layout: {layout}");
        }
        let from = match &s.desktops_from {
            DesktopsFrom::File { path, line } => format!("{path}:{line}"),
            DesktopsFrom::Default(_) => "the launcher's default".to_owned(),
        };
        println!("  desktops: {} (from {from})", s.desktops.join(":"));
        println!("  environment:");
        for (var, v) in &s.environment {
            println!("    {var}");
            println!("      session: {}", scope_text(&v.session));
            println!("      window manager: {}", scope_text(&v.window_manager));
        }
        println!("  autostart:");
        for a in &s.autostart {
            let state = match a.reason {
                None => "started".to_owned(),
                Some(reason) => format!("not started ({reason})"),
            };
            let path = a.path.as_deref().unwrap_or("no file counts");
            println!("    {}: {state}, {path}", a.id);
            for shadowed in &a.shadowed {
                println!("      shadows {shadowed}");
            }
        }
        let frontend = &s.portals.frontend;
        match (&s.portals.config, frontend.reads_configuration) {
            (_, false) => {
                println!(
                    "  portals: xdg-desktop-portal {} reads no configuration file; backends chosen by UseIn",
                    frontend.version.as_deref().unwrap_or("unknown")
                );
                for path in &s.portals.ignored {
                    println!("    ignored: {path}");
                }
            }
            (Some(config), true) => println!("  portals: configuration {config}"),
            (None, true) => println!("  portals: no configuration file, UseIn fallback"),
        }
        for (iface, backend) in &s.portals.interfaces {
            println!("    {iface}: {}", backend.as_deref().unwrap_or("none"));
        }
        println!("  notifications:");
        for n in &s.notifications {
            println!("    {} {} ({})", n.source, n.name, n.path);
        }
    }
}
