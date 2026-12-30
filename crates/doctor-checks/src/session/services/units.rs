//! The target dependencies read by the session-service checks.

use std::collections::{BTreeMap, BTreeSet};

use doctor_core::session::{Spec, join};
use doctor_core::{Evidence, FileKind, FsError, RootFs};

use crate::power::units::{self, PACKAGE_DIR, Unit, Unusable};

pub(in crate::session) const SYSTEM_DIR: &str = "/etc/systemd/system";

pub(in crate::session) fn system_enablement(
    fs: &RootFs,
    unit: &str,
    alias: Option<&str>,
) -> Result<Option<String>, FsError> {
    system_dependencies(fs, unit, alias, &[".wants"])
}

pub(in crate::session) fn system_dependencies(
    fs: &RootFs,
    unit: &str,
    alias: Option<&str>,
    suffixes: &[&str],
) -> Result<Option<String>, FsError> {
    if let Some(alias) = alias {
        let path = join(SYSTEM_DIR, alias);
        if fs.is_link(&path)? {
            return Ok(Some(path));
        }
    }
    for name in fs.read_dir(SYSTEM_DIR)? {
        if suffixes.iter().any(|suffix| name.ends_with(suffix)) {
            let path = join(&join(SYSTEM_DIR, &name), unit);
            if fs.is_link(&path)? {
                return Ok(Some(path));
            }
        }
    }
    Ok(None)
}

pub(super) fn session_target(spec: &Spec) -> String {
    format!("gnome-session@{}.target", spec.name)
}

pub(crate) struct Resolver<'a> {
    fs: &'a RootFs,
    home: Option<&'a str>,
    dirs: Vec<String>,
}

impl<'a> Resolver<'a> {
    pub(crate) fn new(fs: &'a RootFs, home: Option<&'a str>) -> Self {
        Self {
            fs,
            home,
            dirs: units::dirs(home),
        }
    }

    pub(super) fn entry_present(&self, unit: &str) -> Result<bool, FsError> {
        for dir in &self.dirs {
            if self.fs.entry_exists(join(dir, unit))? {
                return Ok(true);
            }
        }
        Ok(false)
    }

    pub(super) fn has_session_target(&self, spec: &Spec) -> Result<bool, FsError> {
        let target = session_target(spec);
        if self.entry_present("gnome-session@.target")? || self.entry_present(&target)? {
            return Ok(true);
        }
        for dir in &self.dirs {
            let dropins = join(dir, &format!("{target}.d"));
            let wants = join(dir, &format!("{target}.wants"));
            if !self.fs.read_dir(dropins)?.is_empty() || !self.fs.read_dir(wants)?.is_empty() {
                return Ok(true);
            }
        }
        Ok(false)
    }

    pub(super) fn unusable(&self, unit: &str) -> Result<Option<Unusable>, FsError> {
        if unit.ends_with(".service") {
            return Ok(units::usable(self.fs, self.home, unit)?.err());
        }
        Ok(match self.find(unit)? {
            Unit::Absent => Some(Unusable::Absent(join(PACKAGE_DIR, unit))),
            Unit::Masked(path) => Some(Unusable::Masked(path)),
            Unit::Real { .. } => None,
        })
    }

    pub(super) fn enabled(&self, unit: &str) -> Result<bool, FsError> {
        let target = if unit.ends_with(".socket") {
            "sockets.target"
        } else {
            "default.target"
        };
        for dir in self
            .dirs
            .iter()
            .filter(|dir| dir.as_str() != "/usr/local/lib/systemd/user")
        {
            if self.wants_link(dir, target, unit)? {
                return Ok(true);
            }
        }
        Ok(false)
    }

    pub(in crate::session) fn starts(&self, spec: &Spec, unit: &str) -> Result<bool, FsError> {
        let target = session_target(spec);
        let mut wants = BTreeSet::new();
        self.unit_wants("gnome-session@.target", &mut wants)?;
        for path in self.dropins(&target)? {
            if let Some(bytes) = self.fs.read(&path)? {
                add_wants(&String::from_utf8_lossy(&bytes), &mut wants);
            }
        }
        self.reaches(&target, unit, wants, false)
    }

    /// Checks startup from the effective Wants list, keeping sources that
    /// explain a missing dependency. Existing SSH and settings checks keep
    /// the accumulating view used by `starts`.
    pub(in crate::session) fn effective_start(
        &self,
        spec: &Spec,
        unit: &str,
    ) -> Result<Result<(), Vec<Evidence>>, FsError> {
        let target = session_target(spec);
        let main = match self.find(&target)? {
            Unit::Absent => self.find("gnome-session@.target")?,
            found => found,
        };
        if let Unit::Masked(path) = main {
            return Ok(Err(vec![
                Evidence::file(path).with_note("The session target is masked"),
            ]));
        }
        let mut wants = BTreeMap::new();
        let mut sources = Vec::new();
        if let Unit::Real { path, text } = main {
            let reset = read_list(&path, &text, "Wants", &mut wants);
            sources.push(reset.unwrap_or_else(|| Evidence::file(path)));
        }
        for path in self.selected_dropins(&["gnome-session@.target", &target])? {
            if units::links_to_null(self.fs, &path)? {
                sources.push(Evidence::file(path).with_note("Disables the lower-priority drop-in"));
            } else if let Some(text) = self.fs.read_to_string(&path)? {
                let reset = read_list(&path, &text, "Wants", &mut wants);
                sources.push(reset.unwrap_or_else(|| Evidence::file(path)));
            }
        }
        if self.reaches(&target, unit, wants.into_keys().collect(), true)? {
            return Ok(Ok(()));
        }
        sources.push(self.missing_start(spec, unit));
        Ok(Err(sources))
    }

    fn reaches(
        &self,
        target: &str,
        unit: &str,
        mut wants: BTreeSet<String>,
        effective: bool,
    ) -> Result<bool, FsError> {
        if wants.contains(unit) {
            return Ok(true);
        }
        for dir in &self.dirs {
            if self.wants_link(dir, target, unit)? {
                return Ok(true);
            }
            let folder = join(dir, &format!("{target}.wants"));
            for name in self.fs.read_dir(&folder)? {
                if name.ends_with(".target") && self.fs.is_link(join(&folder, &name))? {
                    wants.insert(name);
                }
            }
        }
        for parent in wants.iter().filter(|name| name.ends_with(".target")) {
            let direct = if effective {
                if matches!(self.find(parent)?, Unit::Masked(_)) {
                    continue;
                }
                self.effective_list(parent, "Wants")?.1.contains_key(unit)
            } else {
                let mut direct = BTreeSet::new();
                self.unit_wants(parent, &mut direct)?;
                direct.contains(unit)
            };
            if direct {
                return Ok(true);
            }
            for dir in &self.dirs {
                if self.wants_link(dir, parent, unit)? {
                    return Ok(true);
                }
            }
        }
        Ok(false)
    }

    pub(super) fn missing_start(&self, spec: &Spec, unit: &str) -> Evidence {
        Evidence::file(join(PACKAGE_DIR, &format!("{}.d", session_target(spec))))
            .with_note(format!("The session target does not want {unit}"))
    }

    pub(super) fn system_enabled(&self, unit: &str, alias: &str) -> Result<bool, FsError> {
        Ok(system_enablement(self.fs, unit, Some(alias))?.is_some())
    }

    pub(crate) fn find(&self, unit: &str) -> Result<Unit, FsError> {
        units::find(self.fs, self.home, unit)
    }

    fn dropins(&self, unit: &str) -> Result<Vec<String>, FsError> {
        let mut paths = Vec::new();
        for path in self.selected_dropins(&[unit])? {
            if !units::links_to_null(self.fs, &path)? && self.fs.kind(&path)? == FileKind::File {
                paths.push(path);
            }
        }
        Ok(paths)
    }

    fn selected_dropins(&self, units: &[&str]) -> Result<Vec<String>, FsError> {
        let mut by_name = BTreeMap::new();
        for dir in &self.dirs {
            for unit in units.iter().rev() {
                let folder = join(dir, &format!("{unit}.d"));
                for name in self.fs.read_dir(&folder)? {
                    if name.ends_with(".conf") {
                        by_name
                            .entry(name.clone())
                            .or_insert_with(|| join(&folder, &name));
                    }
                }
            }
        }
        Ok(by_name.into_values().collect())
    }

    /// The base unit and effective list with the origin of each member.
    /// An empty directive resets the list for callers which need that rule.
    pub(crate) fn effective_list(
        &self,
        unit: &str,
        key: &str,
    ) -> Result<(String, BTreeMap<String, Evidence>), FsError> {
        let mut values = BTreeMap::new();
        let (path, text) = match self.find(unit)? {
            Unit::Absent => (join(PACKAGE_DIR, unit), String::new()),
            Unit::Masked(path) => return Ok((path, values)),
            Unit::Real { path, text } => (path, text),
        };
        let _ = read_list(&path, &text, key, &mut values);
        for dropin in self.dropins(unit)? {
            if let Some(text) = self.fs.read_to_string(&dropin)? {
                let _ = read_list(&dropin, &text, key, &mut values);
            }
        }
        Ok((path, values))
    }

    pub(crate) fn wants_directly(&self, target: &str, unit: &str) -> Result<bool, FsError> {
        for dir in &self.dirs {
            if self.wants_link(dir, target, unit)? {
                return Ok(true);
            }
        }
        Ok(self.effective_list(target, "Wants")?.1.contains_key(unit))
    }

    fn unit_wants(&self, unit: &str, wants: &mut BTreeSet<String>) -> Result<(), FsError> {
        if let Unit::Real { text, .. } = self.find(unit)? {
            add_wants(&text, wants);
        }
        Ok(())
    }

    fn wants_link(&self, dir: &str, target: &str, unit: &str) -> Result<bool, FsError> {
        self.fs
            .is_link(join(dir, &format!("{target}.wants/{unit}")))
    }
}

fn read_list(
    path: &str,
    text: &str,
    key: &str,
    values: &mut BTreeMap<String, Evidence>,
) -> Option<Evidence> {
    let mut in_unit = false;
    let mut reset = None;
    let mut lines = text.lines().enumerate();
    while let Some((index, line)) = lines.next() {
        let line = line.trim();
        if line.starts_with('[') && line.ends_with(']') {
            in_unit = line == "[Unit]";
        }
        let Some((_, value)) = line
            .split_once('=')
            .filter(|(name, _)| in_unit && name.trim() == key)
        else {
            continue;
        };
        let mut value = value.trim().to_owned();
        while value.ends_with('\\') {
            value.pop();
            let Some((_, next)) =
                lines.find(|(_, line)| !line.trim_start().starts_with(['#', ';']))
            else {
                break;
            };
            value.push(' ');
            value.push_str(next.trim());
        }
        if value.trim().is_empty() {
            values.clear();
            reset = Some(
                Evidence::file(path)
                    .at_line(index as u32 + 1)
                    .with_note(format!("Empty {key}= clears earlier entries")),
            );
        } else {
            for word in units::command_words(&value) {
                values.insert(word, Evidence::file(path).at_line(index as u32 + 1));
            }
        }
    }
    reset
}

fn add_wants(text: &str, wants: &mut BTreeSet<String>) {
    let mut unit_section = false;
    for line in text.lines().map(str::trim) {
        if line.starts_with('[') && line.ends_with(']') {
            unit_section = line == "[Unit]";
        } else if unit_section {
            if let Some((_, value)) = line
                .split_once('=')
                .filter(|(key, _)| key.trim() == "Wants")
            {
                wants.extend(
                    units::command_words(value)
                        .into_iter()
                        .filter(|name| !name.contains('/')),
                );
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::session::fixture::HOME;
    use doctor_core::session::SPECS;
    use doctor_core::testutil::TempTree;

    const PROBE: &str = "probe.service";
    const TEMPLATE: &str = "/usr/lib/systemd/user/gnome-session@.target";

    #[test]
    fn effective_on_success_uses_the_last_unmasked_assignment_origin() {
        let tree = TempTree::new();
        let unit = "desktop.service";
        let vendor = "/usr/lib/systemd/user/desktop.service.d/55-actions.conf";
        let local = "/etc/systemd/user/desktop.service.d/55-actions.conf";
        tree.file(
            "/usr/lib/systemd/user/desktop.service",
            "[Unit]\nOnSuccess=retired.target\n",
        )
        .file(
            "/etc/systemd/user/desktop.service.d/20-clear.conf",
            "[Unit]\nOnSuccess = \n",
        )
        .file(
            vendor,
            "[Unit]\nOnSuccess=cleanup.target \\\n# keep both\n session-close.target\n[Service]\nOnSuccess=ignored.target\n",
        );
        let fs = RootFs::new(tree.root()).unwrap();
        let resolver = Resolver::new(&fs, None);
        let (_, values) = resolver.effective_list(unit, "OnSuccess").unwrap();
        assert_eq!(values.len(), 2);
        for target in ["cleanup.target", "session-close.target"] {
            assert_eq!(values[target], Evidence::file(vendor).at_line(2));
        }
        tree.file(
            "/etc/systemd/user/desktop.service.d/90-review.conf",
            "[Unit]\nOnSuccess=review.target \\\n# end of drop-in\n",
        );
        let (_, values) = resolver.effective_list(unit, "OnSuccess").unwrap();
        assert_eq!(values.len(), 3);
        assert!(values.contains_key("review.target"));

        tree.link(local, "/dev/null");
        let (_, values) = resolver.effective_list(unit, "OnSuccess").unwrap();
        assert_eq!(values.len(), 1);
        assert!(values.contains_key("review.target"));

        let mask = "/etc/systemd/user/desktop.service";
        tree.link(mask, "/dev/null");
        assert_eq!(
            resolver.effective_list(unit, "OnSuccess").unwrap(),
            (mask.to_owned(), BTreeMap::new())
        );
    }

    #[test]
    fn higher_priority_templates_and_dropins_shadow_by_name() {
        let tree = TempTree::new();
        tree.file(TEMPLATE, "[Unit]\nWants=vendor.service\n")
            .file("/etc/systemd/user/gnome-session@.target", "[Unit]\nWants=local.service\n")
            .file(
                "/usr/lib/systemd/user/gnome-session@regolith-wayland.target.d/start.conf",
                "[Unit]\nWants=vendor-dropin.service\n",
            )
            .file(
                "/home/user/.config/systemd/user/gnome-session@regolith-wayland.target.d/start.conf",
                "[Unit]\nWants=local-dropin.service\n",
            );
        let fs = RootFs::new(tree.root()).unwrap();
        let resolver = Resolver::new(&fs, Some(HOME));
        for name in ["local.service", "local-dropin.service"] {
            assert!(resolver.starts(&SPECS[1], name).unwrap(), "{name}");
            assert!(
                resolver.effective_start(&SPECS[1], name).unwrap().is_ok(),
                "{name}"
            );
        }
        for name in ["vendor.service", "vendor-dropin.service"] {
            assert!(!resolver.starts(&SPECS[1], name).unwrap(), "{name}");
        }
    }

    #[test]
    fn null_dropin_suppresses_only_the_matching_basename() {
        let tree = TempTree::new();
        tree.file(TEMPLATE, "[Unit]\nWants=template.service\n")
            .file(
                "/usr/lib/systemd/user/gnome-session@regolith-wayland.target.d/start.conf",
                "[Unit]\nWants=probe.service\n",
            )
            .link(
                "/etc/systemd/user/gnome-session@regolith-wayland.target.d/start.conf",
                "/dev/null",
            );
        let fs = RootFs::new(tree.root()).unwrap();
        let resolver = Resolver::new(&fs, None);
        assert!(!resolver.starts(&SPECS[1], PROBE).unwrap());
        assert!(resolver.starts(&SPECS[1], "template.service").unwrap());
        let sources = resolver
            .effective_start(&SPECS[1], PROBE)
            .unwrap()
            .unwrap_err();
        assert!(sources.iter().any(|source| source.path.as_deref()
            == Some("/etc/systemd/user/gnome-session@regolith-wayland.target.d/start.conf")));
    }

    #[test]
    fn effective_wants_resets_without_changing_the_legacy_view() {
        let tree = TempTree::new();
        tree.file(TEMPLATE, "[Unit]\nWants=before.service\n").file(
            "/etc/systemd/user/gnome-session@regolith-wayland.target.d/start.conf",
            "[Unit]\nWants=\nWants=after.service\n[Service]\nWants=ignored.service\n",
        );
        let fs = RootFs::new(tree.root()).unwrap();
        let resolver = Resolver::new(&fs, None);
        assert!(resolver.starts(&SPECS[1], "before.service").unwrap());
        assert!(resolver.starts(&SPECS[1], "after.service").unwrap());
        assert!(!resolver.starts(&SPECS[1], "ignored.service").unwrap());
        let before = resolver
            .effective_start(&SPECS[1], "before.service")
            .unwrap();
        assert!(
            before
                .unwrap_err()
                .iter()
                .any(|source| source.line == Some(2))
        );
        assert!(
            resolver
                .effective_start(&SPECS[1], "after.service")
                .unwrap()
                .is_ok()
        );
    }

    #[test]
    fn wants_links_in_each_directory_start_units() {
        for dir in units::dirs(Some(HOME)) {
            let tree = TempTree::new();
            let folder = format!("{dir}/gnome-session@regolith-wayland.target.wants");
            tree.file(&format!("{folder}/{PROBE}"), "[Service]\n");
            let fs = RootFs::new(tree.root()).unwrap();
            let resolver = Resolver::new(&fs, Some(HOME));
            assert!(!resolver.starts(&SPECS[1], PROBE).unwrap(), "{dir}");
            tree.link(&format!("{folder}/linked.socket"), "../linked.socket");
            assert!(
                resolver.starts(&SPECS[1], "linked.socket").unwrap(),
                "{dir}"
            );
            assert!(
                resolver
                    .effective_start(&SPECS[1], "linked.socket")
                    .unwrap()
                    .is_ok(),
                "{dir}"
            );
        }
    }

    #[test]
    fn follows_one_target_from_a_wants_line_or_link() {
        let tree = TempTree::new();
        tree.file(TEMPLATE, "[Unit]\nWants=bridge.target\n")
            .file(
                "/usr/lib/systemd/user/bridge.target",
                "[Unit]\nWants=probe.service deeper.target\n",
            )
            .file(
                "/usr/lib/systemd/user/deeper.target",
                "[Unit]\nWants=too-far.service\n",
            )
            .link(
                "/etc/systemd/user/bridge.target.wants/linked.service",
                "../linked.service",
            )
            .link(
                "/etc/systemd/user/gnome-session@regolith-x11.target.wants/other.target",
                "../other.target",
            )
            .file(
                "/etc/systemd/user/other.target",
                "[Unit]\nWants=other.service\n",
            );
        let fs = RootFs::new(tree.root()).unwrap();
        let resolver = Resolver::new(&fs, None);
        assert!(resolver.starts(&SPECS[1], PROBE).unwrap());
        assert!(resolver.starts(&SPECS[1], "linked.service").unwrap());
        assert!(!resolver.starts(&SPECS[1], "too-far.service").unwrap());
        assert!(resolver.starts(&SPECS[0], "other.service").unwrap());
        assert!(!resolver.starts(&SPECS[1], "other.service").unwrap());
        assert!(resolver.effective_start(&SPECS[1], PROBE).unwrap().is_ok());
        assert!(
            resolver
                .effective_start(&SPECS[1], "too-far.service")
                .unwrap()
                .is_err()
        );
    }

    #[test]
    fn effective_start_respects_session_and_dependency_target_masks() {
        let tree = TempTree::new();
        let target = "/etc/systemd/user/gnome-session@regolith-wayland.target";
        let bridge = "/etc/systemd/user/bridge.target";
        tree.file(TEMPLATE, "[Unit]\nWants=bridge.target\n")
            .file(bridge, "[Unit]\nWants=probe.service\n");
        let fs = RootFs::new(tree.root()).unwrap();
        let resolver = Resolver::new(&fs, None);
        assert!(resolver.effective_start(&SPECS[1], PROBE).unwrap().is_ok());

        tree.file(bridge, "");
        let sources = resolver
            .effective_start(&SPECS[1], PROBE)
            .unwrap()
            .unwrap_err();
        assert_eq!(sources[0].path.as_deref(), Some(TEMPLATE));
        tree.link(target, "/dev/null");
        assert_eq!(
            resolver.effective_start(&SPECS[1], PROBE).unwrap(),
            Err(vec![
                Evidence::file(target).with_note("The session target is masked")
            ])
        );
    }

    #[test]
    fn reports_masks_and_missing_exec_start_at_the_winning_file() {
        let tree = TempTree::new();
        let vendor = "/usr/lib/systemd/user/probe.service";
        let empty = "/etc/systemd/user/probe.service";
        let link = "/home/user/.config/systemd/user/probe.service";
        tree.file(vendor, "[Service]\nType=oneshot\n");
        let fs = RootFs::new(tree.root()).unwrap();
        let resolver = Resolver::new(&fs, Some(HOME));
        assert!(matches!(
            resolver.unusable(PROBE).unwrap(),
            Some(Unusable::NoCommand(path)) if path == vendor
        ));
        tree.file(empty, "");
        assert!(matches!(
            resolver.unusable(PROBE).unwrap(),
            Some(Unusable::Masked(path)) if path == empty
        ));
        tree.link(link, "/dev/null");
        assert!(matches!(
            resolver.unusable(PROBE).unwrap(),
            Some(Unusable::Masked(path)) if path == link
        ));
    }
}
