//! XKB data available only outside the system tree, and per-device maps.

use std::collections::BTreeSet;
use std::path::{Component, Path};

use doctor_core::fix::Proposal;
use doctor_core::xkb::{self, XKB_DIR, registry::Registry};
use doctor_core::{CheckError, Context, FileKind, RootFs, Session, Severity};

use super::{I3, Model, OPTIONS, RemapCheck, SWAY, checked, gnome_evidence, input_evidence};
use crate::desktop::at;

const INPUTD: &str = "/usr/bin/regolith-inputd";
const VALIDATION_MARKER: &[u8] = b"unknown layout or variant, skipping";

fn trees(home: Option<&str>) -> Vec<String> {
    let mut trees = Vec::new();
    if let Some(home) = home {
        trees.extend([format!("{home}/.config/xkb"), format!("{home}/.xkb")]);
    }
    trees.push("/etc/xkb".to_owned());
    trees
}

fn has_symbols(fs: &RootFs, path: &str, variant: Option<&str>) -> Result<bool, CheckError> {
    match variant {
        Some(variant) => Ok(xkb::symbols_sections(fs, path)?
            .is_some_and(|names| names.iter().any(|name| name == variant))),
        None => Ok(fs.kind(path)? == FileKind::File),
    }
}

fn user_symbols(
    fs: &RootFs,
    trees: &[String],
    layout: &str,
    variant: Option<&str>,
) -> Result<Option<String>, CheckError> {
    if layout.is_empty()
        || Path::new(layout)
            .components()
            .any(|component| !matches!(component, Component::Normal(_)))
    {
        return Ok(None);
    }
    if has_symbols(fs, &format!("{XKB_DIR}/symbols/{layout}"), variant)? {
        return Ok(None);
    }
    for tree in trees {
        let path = format!("{tree}/symbols/{layout}");
        if has_symbols(fs, &path, variant)? {
            return Ok(Some(path));
        }
    }
    Ok(None)
}

fn registries(fs: &RootFs, trees: &[String]) -> Result<Vec<Registry>, CheckError> {
    let mut registries = Vec::new();
    for tree in trees {
        for name in ["evdev.xml", "evdev.extras.xml"] {
            let path = format!("{tree}/rules/{name}");
            if fs.kind(&path)? != FileKind::File {
                continue;
            }
            let Some(data) = fs.read(&path)? else {
                continue;
            };
            if let Ok(registry) = Registry::parse(&String::from_utf8_lossy(&data)) {
                registries.push(registry);
            }
        }
    }
    Ok(registries)
}

fn file_settings(model: &Model) -> Vec<&crate::wm_view::InputSetting> {
    let mut cleared = BTreeSet::new();
    let mut active = Vec::new();
    let user: BTreeSet<_> = model
        .keyboard_lines("xkb_file")
        .map(|input| (&input.place.path, input.place.line))
        .collect();
    for input in model
        .sway
        .inputs
        .iter()
        .rev()
        .filter(|input| input.key == "xkb_file")
    {
        if input.value == "-" {
            cleared.insert(&input.identifier);
        } else if !cleared.contains(&input.identifier)
            && user.contains(&(&input.place.path, input.place.line))
        {
            active.push(input);
        }
    }
    active.reverse();
    active
}

pub(super) fn evaluate(model: &Model, cx: &Context) -> Result<Vec<Proposal>, CheckError> {
    let mut out = Vec::new();
    let fs = &cx.fs;
    let trees = trees(model.home.as_deref());
    for (session, scope) in [(Session::I3, I3), (Session::Sway, SWAY)] {
        if !model.installed.contains(&session) {
            continue;
        }
        let keys = model.gnome(session)?;
        let (x11, sway) = if session == Session::I3 {
            (keys.sources.is_some() && *checked(&model.flashback)?, false)
        } else {
            let input = keys.sources.is_some() || !keys.option_set().is_empty();
            (false, input && *checked(&model.mirrors)?)
        };
        if sway {
            for input in file_settings(model) {
                let mut evidence = vec![input_evidence(input)];
                if let Some((sources, _)) = &keys.sources {
                    evidence.push(gnome_evidence("sources", sources));
                }
                if !keys.option_set().is_empty() {
                    if let Some(options) = &keys.options {
                        evidence.push(gnome_evidence(OPTIONS, options));
                    }
                }
                out.push(RemapCheck::UserXkb.report(
                    Severity::Warning,
                    SWAY,
                    format!(
                        "The xkb_file for {} takes precedence over GNOME's keyboard settings",
                        input.identifier
                    ),
                    evidence,
                    "Remove the explicit keymap if this keyboard should use the GNOME settings.",
                ));
            }
        }
        let Some((value, sources)) = &keys.sources else {
            continue;
        };
        if !x11 && !sway {
            continue;
        }
        let mut registry = None;
        for (_, id) in sources.iter().filter(|(kind, _)| kind == "xkb") {
            let (layout, variant) = id
                .split_once('+')
                .map_or((id.as_str(), None), |(layout, variant)| {
                    (layout, Some(variant))
                });
            let Some(path) = user_symbols(fs, &trees, layout, variant)? else {
                continue;
            };
            let mut evidence = vec![
                at(&path, None, "User XKB symbols file"),
                gnome_evidence("sources", value),
            ];
            if sway {
                if registry.is_none() {
                    let validates = fs.kind(INPUTD)? == FileKind::File
                        && fs.read(INPUTD)?.is_some_and(|bytes| {
                            bytes
                                .windows(VALIDATION_MARKER.len())
                                .any(|window| window == VALIDATION_MARKER)
                        });
                    if !validates {
                        break;
                    }
                    registry = Some(registries(fs, &trees)?);
                }
                if registry
                    .as_ref()
                    .expect("registry read")
                    .iter()
                    .any(|file| file.contains(layout, variant))
                {
                    continue;
                }
                evidence.push(at(
                    INPUTD,
                    None,
                    "This inputd build validates layout and variant names",
                ));
            }
            let (severity, message, fix) = if x11 {
                (
                    Severity::Error,
                    format!("The X server cannot load the user XKB source {id}"),
                    "Choose a source present in the system XKB tree for X11.",
                )
            } else {
                (
                    Severity::Warning,
                    format!("inputd skips the unregistered user XKB source {id}"),
                    "Register the layout and variant in the user rules XML to make them available to inputd.",
                )
            };
            out.push(RemapCheck::UserXkb.report(severity, scope, message, evidence, fix));
        }
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use doctor_core::testutil::TempTree;

    #[test]
    fn absolute_and_relative_xkb_links_find_the_installed_symbols() {
        for target in ["../xkb-data", "/usr/share/xkb-data"] {
            let tree = TempTree::new();
            tree.link(XKB_DIR, target)
                .file(
                    "/usr/share/xkb-data/symbols/gb",
                    r#"xkb_symbols "extended" {};"#,
                )
                .file(
                    "/home/user/.xkb/symbols/gb",
                    "xkb_symbols \"extended\" {};\nxkb_symbols \"workbench\" {};",
                );
            let fs = RootFs::new(tree.root()).unwrap();
            let trees = trees(Some("/home/user"));
            assert!(
                user_symbols(&fs, &trees, "gb", Some("extended"))
                    .unwrap()
                    .is_none()
            );
            assert_eq!(
                user_symbols(&fs, &trees, "gb", Some("workbench"))
                    .unwrap()
                    .as_deref(),
                Some("/home/user/.xkb/symbols/gb")
            );
        }
    }

    #[test]
    fn only_uncommented_symbol_sections_are_named_in_a_user_file() {
        let tree = TempTree::new();
        let path = "/home/user/.config/xkb/symbols/estuary";
        tree.file(
            path,
            r#"// xkb_symbols "ebb" {};
default xkb_symbols "inlet" {};
xkb_symbols "flood" {};"#,
        );
        let fs = RootFs::new(tree.root()).unwrap();
        assert_eq!(
            xkb::symbols_sections(&fs, path).unwrap().unwrap(),
            ["inlet", "flood"]
        );
        let trees = trees(Some("/home/user"));
        for layout in ["", "../symbols/estuary"] {
            assert!(user_symbols(&fs, &trees, layout, None).unwrap().is_none());
        }
    }
}
