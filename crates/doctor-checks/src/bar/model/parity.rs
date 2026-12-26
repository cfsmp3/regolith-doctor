use std::collections::BTreeMap;

use doctor_core::fix::Proposal;
use doctor_core::i3status_rs::fragments::{self, Fragment};
use doctor_core::i3xrocks::Outcome;
use doctor_core::{CheckError, Evidence, FixClass, RootFs, Session, Severity};

use crate::desktop::{Desktop, at, finding};
use crate::wm::configures;
use crate::wm_view::split_words;

use super::{BarParity, Mode, Model, SWAY_STOCK, Sway, X11, X11_STOCK};

#[derive(Default)]
enum State {
    #[default]
    Stock,
    Hidden(Evidence),
    Changed(Evidence),
}

pub(super) fn evaluate(
    desktop: &mut Desktop<'_>,
    model: &mut Model,
) -> Result<Vec<Proposal>, CheckError> {
    if ![Session::I3, Session::Sway]
        .into_iter()
        .all(|session| desktop.installed(session) && configures(&desktop.wm_config(session)))
    {
        return Ok(Vec::new());
    }
    model.i3(desktop)?;
    model.sway(desktop)?;
    let fs = &desktop.cx.fs;
    model.x11_catalogue(fs, X11_STOCK);
    let x11_stock = &model.x11_catalogues[X11_STOCK];
    let Some(x11) = model.i3.as_ref().and_then(Option::as_ref) else {
        return Ok(Vec::new());
    };
    let mut x11_by_name = BTreeMap::<_, Vec<_>>::new();
    for block in &x11_stock.blocks {
        if let Some(name) = block
            .path
            .strip_prefix("/usr/share/i3xrocks/conf.d/")
            .filter(|name| *name != "01_setup")
        {
            x11_by_name.entry(name).or_default().push(block);
        }
    }
    let mut out = Vec::new();
    for (filename, file) in fragments::files(fs, SWAY_STOCK) {
        let Some(name) = filename.strip_suffix(".toml") else {
            continue;
        };
        let Some(sections) = x11_by_name.get(name) else {
            continue;
        };
        let Ok(shipped) = model.fragments.read(fs, &file) else {
            continue;
        };
        if shipped.blocks.is_empty() {
            continue;
        }
        let x11_file = &sections[0].path;
        let x11_state = x11_state(fs, x11, name, x11_file, sections);
        for sway in model.sway.as_deref().unwrap_or_default() {
            let Some(sway_state) = sway_state(desktop, sway, name, shipped) else {
                continue;
            };
            let (kind, severity, session, cause, other) = match (&x11_state, sway_state) {
                (State::Hidden(cause), State::Stock | State::Changed(_)) => (
                    "hidden",
                    Severity::Warning,
                    Session::I3,
                    cause.clone(),
                    &file.path,
                ),
                (State::Stock | State::Changed(_), State::Hidden(cause)) => {
                    ("hidden", Severity::Warning, Session::Sway, cause, x11_file)
                }
                (State::Changed(cause), State::Stock) => (
                    "changed",
                    Severity::Info,
                    Session::I3,
                    cause.clone(),
                    &file.path,
                ),
                (State::Stock, State::Changed(cause)) => {
                    ("changed", Severity::Info, Session::Sway, cause, x11_file)
                }
                _ => continue,
            };
            let proposal = Proposal::manual(finding(
                BarParity::ID,
                severity,
                FixClass::ReportOnly,
                &[session],
                format!("The shared block {name} is {kind} in the {session} bar"),
                vec![
                    cause.with_note(kind),
                    at(other, None, "the other bar's shipped block"),
                ],
                "Check whether the customization should also apply to the other bar.",
            ));
            if !out
                .iter()
                .any(|prior: &Proposal| prior.finding == proposal.finding)
            {
                out.push(proposal);
            }
        }
    }
    Ok(out)
}

fn x11_state(
    fs: &RootFs,
    x11: &X11,
    name: &str,
    shipped: &str,
    sections: &[&doctor_core::i3xrocks::Block],
) -> State {
    let bar = &x11.bar;
    let entry = bar.files.iter().find(|file| file.user && file.name == name);
    if !x11.layered {
        if !bar.read.contains(&bar.user_dir)
            || bar
                .files
                .iter()
                .any(|file| file.user && matches!(file.outcome, Outcome::Failed(_)))
        {
            return State::Stock;
        }
        return match entry {
            None => State::Hidden(at(&bar.user_dir, None, "the user folder")),
            Some(file) if differs(fs, &file.path, shipped) => {
                State::Changed(at(&file.path, None, "the user file"))
            }
            _ => State::Stock,
        };
    }
    if let Some(file) = entry {
        if !bar.blocks.iter().any(|block| block.path == file.path) {
            return State::Hidden(at(&file.path, None, "the user entry"));
        }
        if differs(fs, &file.path, shipped) {
            return State::Changed(at(&file.path, None, "the user file"));
        }
    }
    for user in bar.blocks.iter().filter(|block| block.user) {
        if entry.is_some_and(|file| file.path == user.path) {
            continue;
        }
        if sections
            .iter()
            .any(|block| user.name == block.name && user.get("instance") == block.get("instance"))
        {
            return State::Changed(at(&user.path, Some(user.line), "the user section"));
        }
    }
    State::Stock
}

fn differs(fs: &RootFs, left: &str, right: &str) -> bool {
    fs.read(left).ok().flatten() != fs.read(right).ok().flatten()
}

fn sway_state(desktop: &Desktop<'_>, sway: &Sway, name: &str, shipped: &Fragment) -> Option<State> {
    match &sway.mode {
        Mode::Unsupported | Mode::Conflict => None,
        Mode::Whole(config) => {
            let state = if let (Some(path), Some(kind)) = (&config.path, block_type(name)) {
                if desktop.in_home(path)
                    && config.outcome == doctor_core::i3status_rs::Outcome::Loaded
                    && !config.blocks.iter().any(|block| {
                        block.block == kind
                            || (kind == "time"
                                && block.block == "custom"
                                && helper_command(block.string("command")))
                    })
                {
                    State::Hidden(at(path, None, "the home configuration"))
                } else {
                    State::Stock
                }
            } else {
                State::Stock
            };
            Some(state)
        }
        Mode::Fragments(merged) => {
            let mut state = State::Stock;
            if !sway
                .user
                .as_deref()
                .is_some_and(|path| desktop.in_home(path))
            {
                return Some(state);
            }
            let ids = shipped
                .blocks
                .iter()
                .filter_map(|block| block.string("id"))
                .filter(|id| name != "90_time" || *id == "time")
                .collect::<Vec<_>>();
            for (fragment, user) in &merged.accepted {
                if !user {
                    continue;
                }
                if fragment.file.name == shipped.file.name {
                    let evidence = at(&fragment.file.path, None, "the user fragment");
                    if fragment.text.is_empty() {
                        state = State::Hidden(evidence);
                    } else if fragment.text != shipped.text {
                        state = State::Changed(evidence);
                    }
                }
                for block in &fragment.blocks {
                    if !block.string("id").is_some_and(|id| ids.contains(&id)) {
                        continue;
                    }
                    let evidence = at(
                        &block.source.path,
                        Some(block.source.line),
                        "the user block",
                    );
                    state = if block.table.contains_key("remove") {
                        State::Hidden(evidence)
                    } else if fragment.file.name == shipped.file.name
                        && fragment.text == shipped.text
                    {
                        state
                    } else {
                        State::Changed(evidence)
                    };
                }
            }
            Some(state)
        }
    }
}

pub(super) fn helper_command(command: Option<&str>) -> bool {
    command.is_some_and(|s| {
        split_words(s)
            .first()
            .is_some_and(|word| word.rsplit('/').next() == Some("regolith-bar-time"))
    })
}

fn block_type(name: &str) -> Option<&'static str> {
    Some(match name {
        "20_keyboard-layout" => "keyboard_layout",
        "30_net-traffic" => "net",
        "40_cpu-usage" => "cpu",
        "50_disk-capacity" => "disk_space",
        "50_memory" => "memory",
        "80_battery" => "battery",
        "80_brightness" => "backlight",
        "80_rofication" => "rofication",
        "80_volume" => "sound",
        "90_time" => "time",
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn package_filenames_map_to_sway_blocks_and_helper_paths_count() {
        for (shipped, block) in [
            ("20_keyboard-layout", "keyboard_layout"),
            ("30_net-traffic", "net"),
            ("40_cpu-usage", "cpu"),
            ("50_disk-capacity", "disk_space"),
            ("50_memory", "memory"),
            ("80_battery", "battery"),
            ("80_brightness", "backlight"),
            ("80_rofication", "rofication"),
            ("80_volume", "sound"),
            ("90_time", "time"),
        ] {
            assert_eq!(block_type(shipped), Some(block));
        }
        assert_eq!(block_type("01_setup"), None);
        assert_eq!(block_type("46_composer"), None);
        assert!(helper_command(Some(
            "/usr/libexec/i3status-rs/regolith-bar-time time"
        )));
        assert!(!helper_command(Some("printf regolith-bar-time")));
    }
}
