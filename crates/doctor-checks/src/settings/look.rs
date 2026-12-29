//! LOOK-001 (theme names that are not installed) and LOOK-003 (a dark
//! theme without `prefer-dark`).

use std::collections::BTreeSet;

use doctor_core::fix::{Proposal, Reason, Repair};
use doctor_core::gsettings::Layers;
use doctor_core::gvariant::Value;
use doctor_core::rootfs::{FileKind, RootFs};
use doctor_core::{CheckError, Evidence, FixClass, Severity};

use super::{
    DarkMode, INTERFACE, MissingTheme, World, command_repair, finding, fix_summary, is_locked,
    merge, note, origin_evidence, reset_command, set_command, undo_command,
};

/// GTK themes built into GTK 3.
pub(crate) const BUILT_IN: &[&str] = &["Adwaita", "HighContrast", "HighContrastInverse"];

/// The kinds of theme a key names.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Kind {
    Gtk,
    Icon,
    Cursor,
}

impl Kind {
    fn noun(self) -> &'static str {
        match self {
            Kind::Gtk => "GTK theme",
            Kind::Icon => "icon theme",
            Kind::Cursor => "cursor theme",
        }
    }
}

/// Where themes are looked for.
pub(crate) struct Themes<'a> {
    fs: &'a RootFs,
    gtk_dirs: Vec<String>,
    icon_dirs: Vec<String>,
}

impl<'a> Themes<'a> {
    pub(crate) fn new(fs: &'a RootFs, home: Option<&str>) -> Self {
        let mut gtk_dirs = Vec::new();
        let mut icon_dirs = Vec::new();
        if let Some(home) = home {
            gtk_dirs.push(format!("{home}/.local/share/themes"));
            gtk_dirs.push(format!("{home}/.themes"));
            icon_dirs.push(format!("{home}/.local/share/icons"));
            icon_dirs.push(format!("{home}/.icons"));
        }
        gtk_dirs.extend(["/usr/local/share/themes".into(), "/usr/share/themes".into()]);
        icon_dirs.extend([
            "/usr/local/share/icons".into(),
            "/usr/share/icons".into(),
            "/usr/share/pixmaps".into(),
        ]);
        Themes {
            fs,
            gtk_dirs,
            icon_dirs,
        }
    }

    pub(crate) fn installed(&self, kind: Kind, name: &str) -> Result<bool, CheckError> {
        if kind == Kind::Gtk && BUILT_IN.contains(&name) {
            return Ok(true);
        }
        // A name that is no single path component names no directory.
        if name.is_empty()
            || name == "."
            || name == ".."
            || name.contains('/')
            || name.contains('\0')
        {
            return Ok(false);
        }
        match kind {
            Kind::Gtk => self.any_file(&self.gtk_dirs, &format!("{name}/gtk-3.0/gtk.css")),
            Kind::Icon => self.any_file(&self.icon_dirs, &format!("{name}/index.theme")),
            Kind::Cursor => self.cursor(name, &mut BTreeSet::new()),
        }
    }

    /// The theme's directory in each search directory of its kind that
    /// has one, in search order.
    pub(crate) fn theme_dirs(&self, kind: Kind, name: &str) -> Result<Vec<String>, CheckError> {
        if name.is_empty() || name == "." || name == ".." || name.contains(['/', '\0']) {
            return Ok(Vec::new());
        }
        let dirs = match kind {
            Kind::Gtk => &self.gtk_dirs,
            Kind::Icon | Kind::Cursor => &self.icon_dirs,
        };
        let mut out = Vec::new();
        for dir in dirs {
            let path = format!("{dir}/{name}");
            if self.fs.kind(&path)? == FileKind::Dir {
                out.push(path);
            }
        }
        Ok(out)
    }

    fn any_file(&self, dirs: &[String], rel: &str) -> Result<bool, CheckError> {
        for dir in dirs {
            if self.fs.kind(format!("{dir}/{rel}"))? == FileKind::File {
                return Ok(true);
            }
        }
        Ok(false)
    }

    /// A cursor theme: a directory with `cursors`, or one whose
    /// `index.theme` inherits (depth first, each theme once) from one.
    fn cursor(&self, name: &str, seen: &mut BTreeSet<String>) -> Result<bool, CheckError> {
        if !seen.insert(name.to_owned()) {
            return Ok(false);
        }
        for dir in &self.icon_dirs {
            if self.fs.kind(format!("{dir}/{name}/cursors"))? == FileKind::Dir {
                return Ok(true);
            }
        }
        let mut inherits = None;
        for dir in &self.icon_dirs {
            if let Some(text) = self
                .fs
                .read_to_string(format!("{dir}/{name}/index.theme"))?
            {
                if let Some(list) = inherits_of(&text) {
                    inherits = Some(list);
                    break;
                }
            }
        }
        for parent in inherits.unwrap_or_default() {
            let valid =
                !parent.is_empty() && parent != "." && parent != ".." && !parent.contains('/');
            if valid && self.cursor(&parent, seen)? {
                return Ok(true);
            }
        }
        Ok(false)
    }
}

/// The `Inherits` list of an `index.theme`, comma-separated, each name
/// trimmed.
fn inherits_of(text: &str) -> Option<Vec<String>> {
    text.lines().find_map(|line| {
        let rest = line.trim_start().strip_prefix("Inherits")?;
        let value = rest.trim_start().strip_prefix('=')?;
        Some(
            value
                .split(',')
                .map(|s| s.trim().to_owned())
                .filter(|s| !s.is_empty())
                .collect(),
        )
    })
}

pub(super) fn evaluate_missing(world: &mut World<'_>) -> Result<Vec<Proposal>, CheckError> {
    let themes = Themes::new(&world.cx.fs, world.home.as_deref());
    let mut proposals = Vec::new();
    for session in world.installed() {
        for (key_name, kind) in [
            ("gtk-theme", Kind::Gtk),
            ("icon-theme", Kind::Icon),
            ("cursor-theme", Kind::Cursor),
        ] {
            let Some((schema, key)) = world.key(INTERFACE, key_name) else {
                continue;
            };
            let resolved = world.resolve(schema, key, session);
            let Some(name) = resolved.value.as_str() else {
                continue;
            };
            if themes.installed(kind, name)? {
                continue;
            }
            let path = schema.path.as_deref().unwrap_or("/");
            let without_user = world.settings.resolve_with(
                schema,
                path,
                key,
                &session.desktops,
                Layers {
                    user: false,
                    ..Layers::default()
                },
            );
            // A fallback that is no name is no installed theme.
            let fallback = without_user.value.as_str().unwrap_or_default();
            let fallback_ok = World::from_user(&resolved) && themes.installed(kind, fallback)?;
            let repair = if fallback_ok {
                command_repair(
                    &resolved,
                    world,
                    reset_command(schema, path, key_name),
                    undo_command(world, schema, path, key),
                )
            } else if is_locked(&resolved, world) {
                Repair::Refused(Reason::Locked)
            } else {
                Repair::None
            };
            let message = format!(
                "the {} {} ({INTERFACE} {key_name}) is not installed",
                kind.noun(),
                resolved.value.print()
            );
            let evidence = vec![origin_evidence(
                &resolved.origin,
                note(INTERFACE, key_name, &resolved.value),
            )];
            let fix = fix_summary(
                &repair,
                &format!(
                    "Install the {} or set {key_name} to one that is installed.",
                    kind.noun()
                ),
            );
            proposals.push(Proposal {
                finding: finding(
                    MissingTheme::ID,
                    Severity::Warning,
                    FixClass::Guided,
                    &[session.session],
                    message,
                    evidence,
                    fix,
                ),
                repair,
            });
        }
    }
    Ok(merge(proposals))
}

/// Whether a theme name is a dark variant: it ends in `-dark` or
/// `-darker`, in any letter case.
fn is_dark(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    lower.ends_with("-dark") || lower.ends_with("-darker")
}

pub(crate) fn evaluate_dark(world: &mut World<'_>) -> Result<Vec<Proposal>, CheckError> {
    let (Some((schema, theme_key)), Some((_, scheme_key))) = (
        world.key(INTERFACE, "gtk-theme"),
        world.key(INTERFACE, "color-scheme"),
    ) else {
        return Ok(Vec::new());
    };
    let mut proposals = Vec::new();
    for session in world.installed() {
        let theme = world.resolve(schema, theme_key, session);
        if !World::from_user(&theme) || !theme.value.as_str().is_some_and(is_dark) {
            continue;
        }
        let scheme = world.resolve(schema, scheme_key, session);
        if scheme.value.as_str() == Some("prefer-dark") {
            continue;
        }
        let path = schema.path.as_deref().unwrap_or("/");
        let dark = Value::String("prefer-dark".into());
        let repair = command_repair(
            &scheme,
            world,
            set_command(schema, path, "color-scheme", &dark),
            undo_command(world, schema, path, scheme_key),
        );
        let message = format!(
            "the GTK theme {} is dark but color-scheme is {}, so GTK4 and libadwaita apps stay light",
            theme.value.print(),
            scheme.value.print()
        );
        let evidence = vec![
            Evidence::file(theme.origin.path()).with_note(note(
                INTERFACE,
                "gtk-theme",
                &theme.value,
            )),
            origin_evidence(
                &scheme.origin,
                note(INTERFACE, "color-scheme", &scheme.value),
            ),
        ];
        let fix = fix_summary(&repair, "Set color-scheme to 'prefer-dark'.");
        proposals.push(Proposal {
            finding: finding(
                DarkMode::ID,
                Severity::Warning,
                FixClass::Guided,
                &[session.session],
                message,
                evidence,
                fix,
            ),
            repair,
        });
    }
    Ok(merge(proposals))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn theme_directories_follow_search_order_and_require_a_single_component() {
        let tree = doctor_core::testutil::TempTree::new();
        tree.dir("/home/user/.themes/Garden")
            .dir("/usr/share/themes/Garden")
            .dir("/home/user/.icons/Garden")
            .file("/usr/local/share/icons/Garden", "a file")
            .dir("/usr/share/icons/Garden");
        let fs = RootFs::new(tree.root()).unwrap();
        let themes = Themes::new(&fs, Some("/home/user"));
        for name in ["", ".", "..", "nested/Garden", "Garden\0"] {
            assert!(
                themes.theme_dirs(Kind::Gtk, name).unwrap().is_empty(),
                "{name:?}"
            );
        }
        assert_eq!(
            themes.theme_dirs(Kind::Gtk, "Garden").unwrap(),
            ["/home/user/.themes/Garden", "/usr/share/themes/Garden"]
        );
        for kind in [Kind::Icon, Kind::Cursor] {
            assert_eq!(
                themes.theme_dirs(kind, "Garden").unwrap(),
                ["/home/user/.icons/Garden", "/usr/share/icons/Garden"]
            );
        }
    }

    #[test]
    fn dark_names_and_inherits() {
        assert!(is_dark("Adwaita-dark"));
        assert!(is_dark("Foo-DARKER"));
        assert!(!is_dark("Darkness"));
        assert!(!is_dark("dark"));
        assert_eq!(
            inherits_of("[Icon Theme]\nName=x\nInherits = a, b ,c\n"),
            Some(vec!["a".into(), "b".into(), "c".into()])
        );
        assert_eq!(inherits_of("[Icon Theme]\n"), None);
    }
}
