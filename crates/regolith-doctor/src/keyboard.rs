//! The `keyboard` command: the layouts each session settles on, or an
//! explicit request, and what every key types. It reads files only and
//! writes nothing.

use std::collections::BTreeMap;

use doctor_checks::keyboard::{Origin, session_layouts};
use doctor_core::xkb::{self, Keymap, Rmlvo, XkbError, keysym};
use doctor_core::{Context, ExitStatus, RootFs, Session};
use serde::Serialize;

use crate::Failure;
use crate::cli::{Global, SessionArg};

/// Version of the `keyboard --json` document.
const SCHEMA_VERSION: u32 = 1;

/// An explicit request from the command line.
pub struct Explicit<'a> {
    pub layout: &'a str,
    pub variant: Option<&'a str>,
    pub options: Option<&'a str>,
    pub model: Option<&'a str>,
}

#[derive(Serialize)]
struct OriginDoc<'a> {
    kind: &'static str,
    path: Option<&'a str>,
    line: Option<u32>,
}

#[derive(Serialize)]
struct RmlvoDoc<'a> {
    rules: &'a str,
    model: &'a str,
    layout: &'a str,
    variant: &'a str,
    options: &'a str,
}

#[derive(Serialize)]
struct KccgstDoc<'a> {
    keycodes: &'a str,
    types: &'a str,
    compat: &'a str,
    symbols: &'a str,
    geometry: &'a str,
}

#[derive(Serialize)]
struct LayoutDoc<'a> {
    layout: &'a str,
    variant: &'a str,
    /// Keycode to the keysyms of levels 1 and 2; `null` with an error.
    keys: Option<&'a BTreeMap<u32, Vec<u32>>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    error: Option<&'a str>,
}

#[derive(Serialize)]
struct EntryDoc<'a> {
    /// Where the layouts come from; `null` for an explicit request.
    origin: Option<OriginDoc<'a>>,
    rmlvo: RmlvoDoc<'a>,
    kccgst: KccgstDoc<'a>,
    layouts: Vec<LayoutDoc<'a>>,
}

impl<'a> EntryDoc<'a> {
    fn new(origin: Option<&'a Origin>, keymap: &'a Keymap) -> Self {
        let (rmlvo, kccgst) = (&keymap.rmlvo, &keymap.kccgst);
        EntryDoc {
            origin: origin.map(|o| OriginDoc {
                kind: o.kind.as_str(),
                path: o.path.as_deref(),
                line: o.line,
            }),
            rmlvo: RmlvoDoc {
                rules: &rmlvo.rules,
                model: &rmlvo.model,
                layout: &rmlvo.layout,
                variant: &rmlvo.variant,
                options: &rmlvo.options,
            },
            kccgst: KccgstDoc {
                keycodes: &kccgst.keycodes,
                types: &kccgst.types,
                compat: &kccgst.compat,
                symbols: &kccgst.symbols,
                geometry: &kccgst.geometry,
            },
            layouts: keymap
                .layouts
                .iter()
                .map(|l| LayoutDoc {
                    layout: &l.layout,
                    variant: &l.variant,
                    keys: l.keys.as_ref().ok(),
                    error: l.keys.as_ref().err().map(String::as_str),
                })
                .collect(),
        }
    }
}

#[derive(Serialize)]
struct Document<'a> {
    schema_version: u32,
    sessions: BTreeMap<&'static str, EntryDoc<'a>>,
}

fn compile(fs: &RootFs, rmlvo: &Rmlvo) -> Result<Keymap, Failure> {
    xkb::compile(fs, rmlvo).map_err(|e| match e {
        XkbError::Fs(e) => Failure::Error(e.to_string()),
        other => Failure::Error(format!("cannot compile the keymap: {other}")),
    })
}

pub fn keyboard(
    global: &Global,
    session: SessionArg,
    explicit: Option<Explicit<'_>>,
) -> Result<ExitStatus, Failure> {
    let fs = RootFs::new(&global.root).map_err(|e| Failure::Error(e.to_string()))?;
    let mut entries: Vec<(&'static str, Option<Origin>, Keymap)> = Vec::new();
    match explicit {
        Some(request) => {
            let rmlvo = Rmlvo {
                layout: request.layout.to_owned(),
                variant: request.variant.unwrap_or_default().to_owned(),
                options: request.options.unwrap_or_default().to_owned(),
                model: request.model.unwrap_or_default().to_owned(),
                ..Rmlvo::default()
            };
            entries.push(("explicit", None, compile(&fs, &rmlvo)?));
        }
        None => {
            let sessions: Vec<Session> = [Session::I3, Session::Sway]
                .into_iter()
                .filter(|s| session.session().is_none_or(|only| only == *s))
                .collect();
            let mut cx = Context::new(fs);
            cx.home = crate::home(global);
            cx.user = global.user.clone();
            let layouts =
                session_layouts(&cx, &sessions).map_err(|e| Failure::Error(e.to_string()))?;
            for layout in layouts {
                let keymap = compile(&cx.fs, &layout.rmlvo)?;
                let name = match layout.session {
                    Session::Sway => "sway",
                    _ => "i3",
                };
                entries.push((name, Some(layout.origin), keymap));
            }
        }
    }
    if global.json {
        let doc = Document {
            schema_version: SCHEMA_VERSION,
            sessions: entries
                .iter()
                .map(|(name, origin, keymap)| (*name, EntryDoc::new(origin.as_ref(), keymap)))
                .collect(),
        };
        crate::print_json(&doc)?;
    } else {
        for (name, origin, keymap) in &entries {
            print_text(name, origin.as_ref(), keymap);
        }
    }
    Ok(ExitStatus::Clean)
}

fn print_text(name: &str, origin: Option<&Origin>, keymap: &Keymap) {
    let (r, k) = (&keymap.rmlvo, &keymap.kccgst);
    match origin {
        Some(origin) => println!("{name}: from {}", origin.describe()),
        None => println!("{name}:"),
    }
    println!(
        "  rules {}, model {}, layout {}, variant {}, options {}",
        r.rules, r.model, r.layout, r.variant, r.options
    );
    println!(
        "  keycodes {}, types {}, compat {}, symbols {}",
        k.keycodes, k.types, k.compat, k.symbols
    );
    for layout in &keymap.layouts {
        let title = if layout.variant.is_empty() {
            layout.layout.clone()
        } else {
            format!("{}({})", layout.layout, layout.variant)
        };
        match &layout.keys {
            Err(why) => println!("  {title}: error: {why}"),
            Ok(keys) => {
                println!("  {title}:");
                for (code, syms) in keys {
                    let names: Vec<String> = syms.iter().map(|&s| keysym::name(s)).collect();
                    println!("    {code}: {}", names.join(" "));
                }
            }
        }
    }
}
