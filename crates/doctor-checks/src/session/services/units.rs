//! The target dependencies read by the session-service checks. Wants
//! accumulate across the template and the selected drop-ins.

use std::collections::BTreeSet;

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

pub(in crate::session) struct Resolver<'a> {
    fs: &'a RootFs,
    home: Option<&'a str>,
    dirs: Vec<String>,
}

impl<'a> Resolver<'a> {
    pub(in crate::session) fn new(fs: &'a RootFs, home: Option<&'a str>) -> Self {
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
        let mut seen = BTreeSet::new();
        for dir in &self.dirs {
            let folder = join(dir, &format!("{target}.d"));
            for name in self.fs.read_dir(&folder)? {
                if !name.ends_with(".conf") || !seen.insert(name.clone()) {
                    continue;
                }
                let path = join(&folder, &name);
                if !units::links_to_null(self.fs, &path)? && self.fs.kind(&path)? == FileKind::File
                {
                    if let Some(bytes) = self.fs.read(&path)? {
                        add_wants(&String::from_utf8_lossy(&bytes), &mut wants);
                    }
                }
            }
        }
        if wants.contains(unit) {
            return Ok(true);
        }
        for dir in &self.dirs {
            if self.wants_link(dir, &target, unit)? {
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
            let mut direct = BTreeSet::new();
            self.unit_wants(parent, &mut direct)?;
            if direct.contains(unit) {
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

    pub(super) fn find(&self, unit: &str) -> Result<Unit, FsError> {
        units::find(self.fs, self.home, unit)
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
    }

    #[test]
    fn empty_wants_does_not_erase_accumulated_dependencies() {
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
