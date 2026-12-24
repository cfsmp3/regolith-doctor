//! The desktop entries selected by an explicit dex autostart command.

use std::collections::BTreeSet;

use super::autostart::{desktop_files, load_types};
use super::desktop::DesktopEntry;
use super::{DEFAULT_CONFIG_DIRS, Inputs, SessionModel, join};
use crate::rootfs::FsError;
use crate::wm;

/// The environment used by a dex autostart invocation.
pub struct Invocation<'a> {
    environment: Option<&'a str>,
}

impl<'a> Invocation<'a> {
    /// Interprets the normalized words of a window-manager command.
    pub fn from_words(words: &'a [String]) -> Option<Self> {
        let (program, args) = words.split_first()?;
        let program = wm::base_name(program);
        if !matches!(program, "dex" | "dex-autostart") {
            return None;
        }
        let mut autostart = false;
        let mut environment = None;
        let mut args = args.iter().map(String::as_str);
        while let Some(arg) = args.next() {
            match arg {
                "--" => break,
                "-a" => autostart = true,
                "--autostart" if program == "dex" => autostart = true,
                "-e" | "--environment" => environment = Some(args.next()?),
                arg => {
                    if let Some(value) = arg
                        .strip_prefix("--environment=")
                        .or_else(|| arg.strip_prefix("-e").filter(|value| !value.is_empty()))
                    {
                        environment = Some(value);
                    }
                }
            }
        }
        autostart.then_some(Self { environment })
    }

    /// Selects files by basename before examining their type, visibility,
    /// masks and TryExec. The combined desktop string is a single name.
    pub fn select(
        &self,
        inputs: &Inputs,
        model: &SessionModel,
    ) -> Result<Vec<DesktopEntry>, FsError> {
        let config_home = inputs.home.as_ref().and_then(|_| model.config_home(inputs));
        let dirs = config_home
            .into_iter()
            .chain(model.session_dirs("XDG_CONFIG_DIRS", DEFAULT_CONFIG_DIRS));
        let environment = [self
            .environment
            .map_or_else(|| model.desktops.join(":"), str::to_owned)];
        let path = model.session_path();
        let mut seen = BTreeSet::new();
        let mut selected = Vec::new();
        for dir in dirs {
            for (id, file) in desktop_files(&inputs.fs, &join(&dir, "autostart"))? {
                if !seen.insert(id) {
                    continue;
                }
                let entry = DesktopEntry::new(&file, &inputs.fs.read(&file)?.unwrap_or_default());
                if !entry.flag("Hidden")
                    && entry.shows_in(&environment)
                    && load_types(inputs, &entry, path.as_deref(), &["Application", "Service"])?
                        .is_ok()
                {
                    selected.push(entry);
                }
            }
        }
        Ok(selected)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::session::{
        SPECS,
        autostart::tests::{HOME, autostart_tree},
        tests::read_inputs,
    };

    #[test]
    fn dex_uses_one_desktop_name_and_selects_before_filtering() {
        let tree = autostart_tree();
        let service = "[Desktop Entry]\n\
                       Type=Service\n\
                       Exec=help-desk\n\
                       NotShowIn=GNOME;\n\
                       X-GNOME-Autostart-enabled=false\n\
                       X-GNOME-Autostart-Phase=Initialization\n\
                       X-systemd-skip=true\n\
                       AutostartCondition=unhandled\n";
        tree.file(
            &format!("{HOME}/.config/autostart/dormant.desktop"),
            "[Desktop Entry]\nHidden=true\n",
        )
        .file(
            "/etc/xdg/autostart/dormant.desktop",
            "[Desktop Entry]\nType=Application\nExec=dormant\n",
        )
        .file(
            &format!("{HOME}/.config/autostart/link-note.desktop"),
            "[Desktop Entry]\nType=Link\nExec=link-note\n",
        )
        .file(
            "/etc/xdg/autostart/link-note.desktop",
            "[Desktop Entry]\nType=Application\nExec=link-note\n",
        )
        .file(
            "/etc/xdg/autostart/menu.desktop",
            "[Desktop Entry]\nType=Application\nExec=menu\nOnlyShowIn=GNOME;\n",
        )
        .file(
            &format!("{HOME}/.config/autostart/map-tool.desktop"),
            "[Desktop Entry]\nType=Application\nExec=map-tool\nTryExec=/lost-map\n",
        )
        .file("/etc/xdg/autostart/help-desk.desktop", service);
        let inputs = read_inputs(&tree, Some(HOME), None);
        let model = SessionModel::build(&inputs, &SPECS[1]).unwrap();
        let selected = |cmd| {
            let words = wm::program_words(cmd);
            Invocation::from_words(&words)
                .unwrap()
                .select(&inputs, &model)
                .unwrap()
                .iter()
                .filter_map(DesktopEntry::program)
                .collect::<Vec<_>>()
        };
        assert_eq!(selected("dex -a"), ["help-desk"]);
        assert_eq!(selected("dex-autostart --environment GNOME -a"), ["menu"]);
        assert_eq!(selected("dex --autostart --environment=GNOME"), ["menu"]);
        assert_eq!(selected("dex -a -eGNOME"), ["menu"]);
        assert!(Invocation::from_words(&wm::program_words("dex -e -a")).is_none());
        assert!(Invocation::from_words(&wm::program_words("dex -- -a")).is_none());
    }
}
