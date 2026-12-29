//! FLAT-003: the GTK, icon or cursor theme the session sets is one the
//! Flatpak sandbox cannot see.
//!
//! Inside the sandbox a GTK 3 theme is visible only when it is built into
//! GTK, bundled in the application's or its runtime's `files/share/themes`,
//! deployed as an extension of the runtime's `.Gtk3theme` point at one of
//! the point's versions (in any installation, or dropped into an
//! installation's `extension/` folder), or kept in `~/.themes` with a
//! filesystem permission that exposes it. Icon and cursor themes reach the
//! sandbox from `/usr/share/icons` and `~/.local/share/icons`, from the
//! application or runtime, from the `.Icontheme` extension point, or
//! through a home permission. A theme the host lacks is LOOK-001's.
//!
//! A strictly confined snap sees no host theme folder at all: only its own
//! `data-dir`, `share`, `usr/share` and `gnome-platform/usr/share` theme
//! and icon folders, with whatever its mount profile binds onto them.

use doctor_core::flatpak::{Deployment, Effective, Flatpak, Point, is_component};
use doctor_core::gsettings::SessionInfo;
use doctor_core::rootfs::{FileKind, RootFs};
use doctor_core::snap::{self, Snap};
use doctor_core::{CheckError, Evidence, Finding, Session, Severity};

use super::super::{FlatpakLook, Grouped, World, at, finding};
use super::{effective, kind, model, note};
use crate::settings::look::{BUILT_IN, Kind, Themes};
use crate::settings::{self, INTERFACE};

const GTK_POINT: &str = ".Gtk3theme";
const ICON_POINT: &str = ".Icontheme";

struct Detail {
    message: String,
    evidence: Vec<Evidence>,
    fix: String,
}

/// A theme key the session sets: its name, its kind, the theme it names
/// and where that value comes from.
type Name = (&'static str, Kind, String, Evidence);

/// FLAT-003: the Flatpak half where flatpak is installed, the snap half
/// where snapd is; snap findings follow the Flatpak ones, by snap name.
pub(crate) fn run(world: &World) -> Result<Vec<Finding>, CheckError> {
    let fs = &world.inputs.fs;
    let flatpak = model(world)?;
    let installed = match &flatpak {
        Some(flatpak) => flatpak.installed(fs)?,
        None => Vec::new(),
    };
    let snaps = if snap::installed(fs)? {
        snap::judged(fs)?
    } else {
        Vec::new()
    };
    if installed.is_empty() && snaps.is_empty() {
        return Ok(Vec::new());
    }
    let view = settings::World::load(&world.cx)?;
    let home = view.home.clone();
    let themes = Themes::new(fs, home.as_deref());
    let sessions: Vec<(Session, Vec<Name>)> = view
        .installed()
        .map(|session| (session.session, session_names(&view, session)))
        .collect();
    let mut grouped: Grouped<(String, &'static str), Detail> = Grouped::new();
    if let Some(flatpak) = &flatpak {
        let sandbox = Sandbox {
            fs,
            flatpak,
            themes: &themes,
            home: home.as_deref(),
        };
        for (session, names) in &sessions {
            flatpak_findings(world, &sandbox, &installed, *session, names, &mut grouped)?;
        }
    }
    let mut snap_grouped: Grouped<(String, u8), Detail> = Grouped::new();
    for (session, names) in &sessions {
        for snap in &snaps {
            for (order, (key_name, kind, name, source)) in names.iter().enumerate() {
                if let Some(detail) = snap_detail(fs, &themes, snap, *kind, key_name, name, source)?
                {
                    snap_grouped.add((snap.name.clone(), order as u8), *session, detail);
                }
            }
        }
    }
    let details = grouped
        .into_iter()
        .map(|(_, sessions, detail)| (sessions, detail))
        .chain(
            snap_grouped
                .into_iter()
                .map(|(_, sessions, detail)| (sessions, detail)),
        );
    Ok(details
        .map(|(sessions, detail)| {
            finding(
                FlatpakLook::ID,
                Severity::Warning,
                &sessions,
                detail.message,
                detail.evidence,
                FlatpakLook::FIX_CLASS,
                detail.fix,
            )
        })
        .collect())
}

/// The three theme keys as one session resolves them.
fn session_names(view: &settings::World<'_>, session: &SessionInfo) -> Vec<Name> {
    let mut names = Vec::new();
    for (key_name, kind) in [
        ("gtk-theme", Kind::Gtk),
        ("icon-theme", Kind::Icon),
        ("cursor-theme", Kind::Cursor),
    ] {
        let Some((schema, key)) = view.key(INTERFACE, key_name) else {
            continue;
        };
        let resolved = view.resolve(schema, key, session);
        let Some(name) = resolved.value.as_str() else {
            continue;
        };
        let source = settings::origin_evidence(
            &resolved.origin,
            settings::note(INTERFACE, key_name, &resolved.value),
        );
        names.push((key_name, kind, name.to_owned(), source));
    }
    names
}

/// The Flatpak findings of one session.
fn flatpak_findings(
    world: &World,
    sandbox: &Sandbox<'_>,
    installed: &[Deployment],
    session: Session,
    names: &[Name],
    grouped: &mut Grouped<(String, &'static str), Detail>,
) -> Result<(), CheckError> {
    for deployment in installed {
        let context = effective(world, sandbox.flatpak, deployment)?;
        let gtk_override = context
            .environment
            .get("GTK_THEME")
            .filter(|setting| !setting.value.trim().is_empty());
        if let Some(setting) = gtk_override {
            let name = setting.value.split(':').next().unwrap_or_default().trim();
            if !sandbox.gtk_available(deployment, &context, name)? {
                grouped.add(
                    (deployment.dir.clone(), "gtk-theme"),
                    session,
                    override_detail(deployment, name, setting),
                );
            }
        }
        for (key_name, kind, name, source) in names {
            if *kind == Kind::Gtk && gtk_override.is_some() {
                continue;
            }
            let detail = match kind {
                Kind::Gtk => sandbox.gtk(deployment, &context, name, source)?,
                Kind::Icon | Kind::Cursor => {
                    sandbox.icons(deployment, &context, *kind, key_name, name, source)?
                }
            };
            if let Some(detail) = detail {
                grouped.add((deployment.dir.clone(), *key_name), session, detail);
            }
        }
    }
    Ok(())
}

/// The folders beneath a snap's revision directory where its programs look
/// for GTK themes.
const SNAP_THEME_FOLDERS: [&str; 4] = [
    "data-dir/themes",
    "share/themes",
    "usr/share/themes",
    "gnome-platform/usr/share/themes",
];
/// The folders where they look for icon themes.
const SNAP_ICON_FOLDERS: [&str; 4] = [
    "data-dir/icons",
    "share/icons",
    "usr/share/icons",
    "gnome-platform/usr/share/icons",
];

/// Whether a snap can use a GTK theme: built in, or a `<name>/gtk-3.*`
/// directory in one of its theme folders once the mounts are applied.
fn snap_gtk_available(fs: &RootFs, snap: &Snap, name: &str) -> Result<bool, CheckError> {
    if BUILT_IN.contains(&name) {
        return Ok(true);
    }
    if !is_component(name) {
        return Ok(false);
    }
    for folder in SNAP_THEME_FOLDERS {
        let theme = format!("{}/{folder}/{name}", snap.dir);
        for entry in snap.entries(fs, &theme)? {
            if entry.starts_with("gtk-3.") && snap.is_dir(fs, &format!("{theme}/{entry}"))? {
                return Ok(true);
            }
        }
    }
    Ok(false)
}

/// Whether a snap can use an icon theme: a `<name>` directory in one of its
/// icon folders once the mounts are applied.
fn snap_icons_available(fs: &RootFs, snap: &Snap, name: &str) -> Result<bool, CheckError> {
    if !is_component(name) {
        return Ok(false);
    }
    for folder in SNAP_ICON_FOLDERS {
        if snap.is_dir(fs, &format!("{}/{folder}/{name}", snap.dir))? {
            return Ok(true);
        }
    }
    Ok(false)
}

/// A snap's finding for one theme key: `snap-theme-path` or
/// `snap-icons-path`, when the theme is on the host but out of the snap's
/// reach. The cursor theme is not judged for snaps.
fn snap_detail(
    fs: &RootFs,
    themes: &Themes<'_>,
    snap: &Snap,
    kind_of: Kind,
    key_name: &str,
    name: &str,
    source: &Evidence,
) -> Result<Option<Detail>, CheckError> {
    let (word, what) = match kind_of {
        Kind::Gtk => {
            if snap_gtk_available(fs, snap, name)? {
                return Ok(None);
            }
            ("snap-theme-path", "GTK theme")
        }
        Kind::Icon => {
            if name == "hicolor"
                || BUILT_IN.contains(&name)
                || snap_icons_available(fs, snap, name)?
            {
                return Ok(None);
            }
            ("snap-icons-path", "icon theme")
        }
        Kind::Cursor => return Ok(None),
    };
    if !themes.installed(kind_of, name)? {
        return Ok(None);
    }
    let snap_name = &snap.name;
    let host = themes.theme_dirs(kind_of, name)?;
    let mut evidence = vec![kind(word), source.clone()];
    match host.first() {
        Some(dir) => evidence.push(Evidence::file(dir).with_note(format!(
            "the {what} {name} is on the host here, outside what the {snap_name} snap sees"
        ))),
        None => evidence.push(note(format!("{key_name} {name} is installed on the host"))),
    }
    evidence.push(Evidence::file(&snap.dir).with_note(format!(
        "the {snap_name} snap's current revision {}",
        snap.revision
    )));
    evidence.push(match &snap.profile {
        Some(profile) => Evidence::file(profile).with_note(format!(
            "the {snap_name} snap's mount profile binds no folder holding {name}"
        )),
        None => note(format!(
            "snapd keeps no mount profile for the {snap_name} snap"
        )),
    });
    let fix = match kind_of {
        Kind::Gtk => format!(
            "Connect the {snap_name} snap to a theme snap that carries {name} (its gtk-3-themes plug), or choose a theme the snap ships."
        ),
        _ => format!(
            "Connect the {snap_name} snap to a theme snap that carries {name} (its icon-themes plug), or choose an icon theme the snap ships."
        ),
    };
    Ok(Some(Detail {
        message: format!(
            "the {what} {name} does not reach the {snap_name} snap: no folder the snap sees holds it"
        ),
        evidence,
        fix,
    }))
}

fn override_detail(
    deployment: &Deployment,
    name: &str,
    setting: &doctor_core::flatpak::Setting,
) -> Detail {
    let id = &deployment.id;
    Detail {
        message: format!(
            "{id} runs with GTK_THEME={}, but the GTK theme {name} is not visible inside its sandbox",
            setting.value
        ),
        evidence: vec![
            kind("gtk-theme-override"),
            at(&setting.path, Some(setting.line)).with_note(format!("GTK_THEME={}", setting.value)),
        ],
        fix: format!(
            "Remove GTK_THEME from {} (flatpak override --user --unset-env=GTK_THEME {id}), or make {name} available to {id}.",
            setting.path
        ),
    }
}

struct Sandbox<'a> {
    fs: &'a RootFs,
    flatpak: &'a Flatpak,
    themes: &'a Themes<'a>,
    home: Option<&'a str>,
}

/// Whether a filesystem permission among `names` is set.
fn granted(context: &Effective, names: &[&str]) -> bool {
    names.iter().any(|name| context.filesystem(name))
}

impl Sandbox<'_> {
    fn is_dir(&self, path: &str) -> Result<bool, CheckError> {
        Ok(self.fs.kind(path)? == FileKind::Dir)
    }

    /// The deployment directories whose `files/` the sandbox holds: the
    /// application's and its runtime's.
    fn payloads(deployment: &Deployment) -> Vec<String> {
        let mut dirs = vec![format!("{}/files", deployment.dir)];
        if let Some(runtime) = &deployment.runtime {
            dirs.push(format!("{}/files", runtime.dir));
        }
        dirs
    }

    /// The runtime's extension points with a suffix.
    fn points(deployment: &Deployment, suffix: &str) -> Vec<Point> {
        deployment
            .runtime
            .as_ref()
            .map_or_else(Vec::new, |runtime| {
                runtime.metadata.extension_points(suffix, &runtime.branch)
            })
    }

    /// Whether an extension of one of the points provides the theme.
    fn extended(
        &self,
        deployment: &Deployment,
        points: &[Point],
        name: &str,
    ) -> Result<bool, CheckError> {
        for point in points {
            let extension = format!("{}.{name}", point.name);
            if self
                .flatpak
                .extension(self.fs, &extension, &deployment.arch, &point.versions)?
                .is_some()
            {
                return Ok(true);
            }
        }
        Ok(false)
    }

    /// Whether a GTK 3 theme is visible inside the application's sandbox.
    fn gtk_available(
        &self,
        deployment: &Deployment,
        context: &Effective,
        name: &str,
    ) -> Result<bool, CheckError> {
        if BUILT_IN.contains(&name) {
            return Ok(true);
        }
        if !is_component(name) {
            return Ok(false);
        }
        for payload in Self::payloads(deployment) {
            let theme = format!("{payload}/share/themes/{name}");
            for entry in self.fs.read_dir(&theme)? {
                if entry.starts_with("gtk-3.") && self.is_dir(&format!("{theme}/{entry}"))? {
                    return Ok(true);
                }
            }
        }
        if self.extended(deployment, &Self::points(deployment, GTK_POINT), name)? {
            return Ok(true);
        }
        if let Some(home) = self.home {
            if self.is_dir(&format!("{home}/.themes/{name}"))?
                && granted(context, &["home", "host", "~/.themes"])
            {
                return Ok(true);
            }
        }
        Ok(false)
    }

    /// The session's GTK theme: `theme-extension` or `theme-path`.
    fn gtk(
        &self,
        deployment: &Deployment,
        context: &Effective,
        name: &str,
        source: &Evidence,
    ) -> Result<Option<Detail>, CheckError> {
        if self.gtk_available(deployment, context, name)?
            || !self.themes.installed(Kind::Gtk, name)?
        {
            return Ok(None);
        }
        let id = &deployment.id;
        let points = Self::points(deployment, GTK_POINT);
        if let (Some(point), Some(runtime)) = (points.first(), deployment.runtime.as_ref()) {
            let extension = format!("{}.{name}", point.name);
            let versions = point.versions.join(" or ");
            return Ok(Some(Detail {
                message: format!(
                    "the GTK theme {name} does not reach {id}: its runtime takes themes from the extension {extension}, which is not installed at version {versions}"
                ),
                evidence: vec![
                    kind("theme-extension"),
                    source.clone(),
                    at(&runtime.metadata.path, Some(point.line)).with_note(format!(
                        "[Extension {}]: {extension} at version {versions} would bring the theme in",
                        point.name
                    )),
                ],
                fix: format!(
                    "Install {extension} at version {versions} (flatpak install {extension}//{}).",
                    point.versions.last().map_or("", String::as_str)
                ),
            }));
        }
        let host = self.themes.theme_dirs(Kind::Gtk, name)?;
        let mut evidence = vec![kind("theme-path"), source.clone()];
        if let Some(dir) = host.first() {
            evidence.push(Evidence::file(dir).with_note(format!(
                "the theme {name} is on the host only here, where the sandbox does not look"
            )));
        }
        Ok(Some(Detail {
            message: format!(
                "the GTK theme {name} does not reach {id}: it is installed only where the sandbox does not look, and the runtime declares no theme extension point"
            ),
            evidence,
            fix: format!(
                "Copy {name} into ~/.themes and grant {id} --filesystem=~/.themes:ro, or choose a theme the runtime ships."
            ),
        }))
    }

    /// Whether an icon or cursor theme kept outside the shared icon folders
    /// still reaches the sandbox: shipped by the application or runtime,
    /// provided by an `.Icontheme` extension, or readable through a home
    /// permission.
    fn icons_available(
        &self,
        deployment: &Deployment,
        context: &Effective,
        name: &str,
    ) -> Result<bool, CheckError> {
        for payload in Self::payloads(deployment) {
            if self.is_dir(&format!("{payload}/share/icons/{name}"))? {
                return Ok(true);
            }
        }
        Ok(
            self.extended(deployment, &Self::points(deployment, ICON_POINT), name)?
                || granted(context, &["home", "host", "~/.icons"]),
        )
    }

    /// The session's icon or cursor theme: `icons-path`.
    fn icons(
        &self,
        deployment: &Deployment,
        context: &Effective,
        kind_of: Kind,
        key_name: &str,
        name: &str,
        source: &Evidence,
    ) -> Result<Option<Detail>, CheckError> {
        if name == "hicolor" || BUILT_IN.contains(&name) || !is_component(name) {
            return Ok(None);
        }
        if !self.themes.installed(kind_of, name)? {
            return Ok(None);
        }
        let mut bound = vec!["/usr/share/icons".to_owned()];
        if let Some(home) = self.home {
            bound.push(format!("{home}/.local/share/icons"));
        }
        let dirs = self.themes.theme_dirs(kind_of, name)?;
        let reachable = |dir: &String| {
            bound
                .iter()
                .any(|b| dir.strip_prefix(b.as_str()) == Some(&format!("/{name}")))
        };
        if dirs.iter().any(reachable) || self.icons_available(deployment, context, name)? {
            return Ok(None);
        }
        let id = &deployment.id;
        let what = if kind_of == Kind::Cursor {
            "cursor theme"
        } else {
            "icon theme"
        };
        let mut evidence = vec![kind("icons-path"), source.clone()];
        if let Some(dir) = dirs.first() {
            evidence.push(Evidence::file(dir).with_note(format!(
                "the {what} {name} is on the host only here, where the sandbox does not look"
            )));
        } else {
            evidence.push(note(format!(
                "{key_name} {name} is not under /usr/share/icons"
            )));
        }
        Ok(Some(Detail {
            message: format!(
                "the {what} {name} does not reach {id}: it is installed only where the sandbox does not look"
            ),
            evidence,
            fix: format!(
                "Install {name} under /usr/share/icons or ~/.local/share/icons, or grant {id} --filesystem=~/.icons:ro."
            ),
        }))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use doctor_core::flatpak::merge;
    use doctor_core::testutil::TempTree;

    const HOME: &str = "/home/user";
    const SYSTEM: &str = "/var/lib/flatpak";
    const USER: &str = "/home/user/.local/share/flatpak";
    const APP: &str = "org.example.Viewer";
    const PLATFORM: &str = "org.example.Platform";
    const GTK: &str = "org.gtk.Gtk3theme.Nordic";
    const ICONS: &str = "org.freedesktop.Platform.Icontheme.Papirus";

    fn runtime_metadata(point: &str) -> String {
        format!(
            "[Runtime]\nname={PLATFORM}\n\n[Extension {point}]\ndirectory=share/runtime/themes\nversion=3.22\n\n\
             [Extension org.freedesktop.Platform.Icontheme]\ndirectory=share/runtime/icons\nversions=1.0;1.1;\n"
        )
    }

    /// A deployment's commit directory.
    fn deploy(
        tree: &TempTree,
        inst: &str,
        kind: &str,
        id: &str,
        arch: &str,
        branch: &str,
        metadata: &str,
    ) -> String {
        let dir = format!("{inst}/{kind}/{id}/{arch}/{branch}");
        tree.file(&format!("{dir}/c1/metadata"), metadata)
            .link(&format!("{dir}/active"), "c1");
        format!("{dir}/c1")
    }

    /// One system application on a runtime declaring `point`, with extra
    /// `[Context]` lines; returns the tree and the application's and
    /// runtime's commit directories.
    fn setup(point: &str, context: &str) -> (TempTree, String, String) {
        let tree = TempTree::new();
        tree.file("/etc/os-release", "ID=debian\n")
            .file(
                "/var/lib/dpkg/status",
                "Package: dpkg\nStatus: install ok installed\nArchitecture: amd64\nVersion: 1.23-1\n\n\
                 Package: flatpak\nStatus: install ok installed\nArchitecture: amd64\nVersion: 1.16.6-1\n",
            )
            .dir(HOME);
        let runtime = deploy(
            &tree,
            SYSTEM,
            "runtime",
            PLATFORM,
            "x86_64",
            "48",
            &runtime_metadata(point),
        );
        let app = deploy(
            &tree,
            SYSTEM,
            "app",
            APP,
            "x86_64",
            "stable",
            &format!(
                "[Application]\nname={APP}\nruntime={PLATFORM}/x86_64/48\n\n[Context]\nsockets=wayland;\n{context}"
            ),
        );
        tree.link(&format!("{SYSTEM}/app/{APP}/current"), "x86_64/stable");
        (tree, app, runtime)
    }

    /// Whether `name` reaches the application as a GTK theme, and as an
    /// icon theme.
    fn available(tree: &TempTree, name: &str) -> (bool, bool) {
        let fs = RootFs::new(tree.root()).unwrap();
        let flatpak = Flatpak::read(&fs, Some(HOME)).unwrap().unwrap();
        let deployment = flatpak.installed(&fs).unwrap().remove(0);
        let layers = flatpak.layers(&fs, &deployment).unwrap();
        let context = merge(&layers.layers, flatpak.conditional_x11);
        let themes = Themes::new(&fs, Some(HOME));
        let sandbox = Sandbox {
            fs: &fs,
            flatpak: &flatpak,
            themes: &themes,
            home: Some(HOME),
        };
        (
            sandbox.gtk_available(&deployment, &context, name).unwrap(),
            sandbox
                .icons_available(&deployment, &context, name)
                .unwrap(),
        )
    }

    #[test]
    fn built_in_themes_always_reach_the_sandbox() {
        let (tree, _, _) = setup("org.gtk.Gtk3theme", "");
        assert!(available(&tree, "Adwaita").0);
        assert!(available(&tree, "HighContrastInverse").0);
        assert_eq!(available(&tree, "Nordic"), (false, false));
    }

    #[test]
    fn themes_bundled_by_the_app_or_runtime_reach_it() {
        let (tree, app, runtime) = setup("org.gtk.Gtk3theme", "");
        tree.file(
            &format!("{app}/files/share/themes/Nordic/gtk-4.0/gtk.css"),
            "",
        );
        assert!(!available(&tree, "Nordic").0);
        tree.file(
            &format!("{runtime}/files/share/themes/Nordic/gtk-3.24/gtk.css"),
            "",
        );
        assert!(available(&tree, "Nordic").0);
        tree.file(&format!("{app}/files/share/icons/Papirus/index.theme"), "");
        assert!(available(&tree, "Papirus").1);
        let (tree, _, runtime) = setup("org.gtk.Gtk3theme", "");
        tree.file(
            &format!("{runtime}/files/share/icons/Papirus/index.theme"),
            "",
        );
        assert!(available(&tree, "Papirus").1);
    }

    #[test]
    fn extensions_count_only_at_the_points_versions_and_the_apps_arch() {
        let (tree, _, _) = setup("org.gtk.Gtk3theme", "");
        deploy(&tree, USER, "runtime", GTK, "x86_64", "3.20", "[Runtime]\n");
        deploy(
            &tree,
            SYSTEM,
            "runtime",
            GTK,
            "aarch64",
            "3.22",
            "[Runtime]\n",
        );
        deploy(
            &tree,
            SYSTEM,
            "runtime",
            ICONS,
            "x86_64",
            "2.0",
            "[Runtime]\n",
        );
        assert_eq!(available(&tree, "Nordic"), (false, false));
        assert!(!available(&tree, "Papirus").1);
        deploy(&tree, USER, "runtime", GTK, "x86_64", "3.22", "[Runtime]\n");
        deploy(
            &tree,
            SYSTEM,
            "runtime",
            ICONS,
            "x86_64",
            "1.1",
            "[Runtime]\n",
        );
        assert!(available(&tree, "Nordic").0);
        assert!(available(&tree, "Papirus").1);

        let (tree, _, _) = setup("org.fedoraproject.Gtk3theme", "");
        tree.dir(&format!("{SYSTEM}/extension/{GTK}/x86_64/3.22"));
        assert!(!available(&tree, "Nordic").0);
        tree.dir(&format!(
            "{SYSTEM}/extension/org.fedoraproject.Gtk3theme.Nordic/x86_64/3.22"
        ));
        assert!(available(&tree, "Nordic").0);
    }

    #[test]
    fn home_themes_need_a_permission_that_exposes_them() {
        for (context, gtk, icons) in [
            ("", false, false),
            ("filesystems=xdg-data/themes;host-os;\n", false, false),
            ("filesystems=home;\n", true, true),
            ("filesystems=host;\n", true, true),
            ("filesystems=~/.themes:ro;\n", true, false),
            ("filesystems=~/.icons:ro;\n", false, true),
            ("filesystems=home;!home;\n", false, false),
        ] {
            let (tree, _, _) = setup("org.gtk.Gtk3theme", context);
            tree.file(&format!("{HOME}/.themes/Nordic/gtk-3.0/gtk.css"), "")
                .file(&format!("{HOME}/.icons/Nordic/index.theme"), "");
            assert_eq!(available(&tree, "Nordic"), (gtk, icons), "{context}");
        }
        let (tree, _, _) = setup("org.gtk.Gtk3theme", "filesystems=home;\n");
        tree.file("/usr/share/themes/Nordic/gtk-3.0/gtk.css", "");
        assert!(!available(&tree, "Nordic").0);
    }

    const FIREFOX: &str = "/snap/firefox/8107";
    const PROFILE: &str = "/var/lib/snapd/mount/snap.firefox.fstab";

    /// A strict snap with a desktop export, and the given mount profile.
    fn snap_root(profile: Option<&str>) -> TempTree {
        let tree = TempTree::new();
        tree.file("/etc/os-release", "ID=ubuntu\n")
            .file(
                "/var/lib/dpkg/status",
                "Package: snapd\nStatus: install ok installed\nArchitecture: amd64\nVersion: 2.70\n",
            )
            .file(
                "/var/lib/snapd/desktop/applications/firefox_firefox.desktop",
                "[Desktop Entry]\nName=Firefox\n",
            )
            .file(
                &format!("{FIREFOX}/meta/snap.yaml"),
                "name: firefox\nconfinement: strict\nplugs:\n  home: null\n",
            )
            .link("/snap/firefox/current", "8107")
            .dir(HOME);
        if let Some(profile) = profile {
            tree.file(PROFILE, profile);
        }
        tree
    }

    /// Whether the firefox snap can use `name` as a GTK theme and as an
    /// icon theme.
    fn snap_available(tree: &TempTree, name: &str) -> (bool, bool) {
        let fs = RootFs::new(tree.root()).unwrap();
        let snap = snap::read(&fs, "firefox").unwrap().unwrap();
        (
            snap_gtk_available(&fs, &snap, name).unwrap(),
            snap_icons_available(&fs, &snap, name).unwrap(),
        )
    }

    #[test]
    fn snaps_see_only_their_folders_and_what_is_bound_into_them() {
        let tree = snap_root(None);
        tree.file(&format!("{HOME}/.themes/Nordic/gtk-3.0/gtk.css"), "")
            .file(&format!("{HOME}/.icons/Nordic/index.theme"), "")
            .file("/usr/share/themes/Nordic/gtk-3.0/gtk.css", "")
            .file(
                "/snap/nordic-theme/5/share/themes/Nordic/gtk-3.0/gtk.css",
                "",
            );
        assert_eq!(snap_available(&tree, "Nordic"), (false, false));
        assert!(snap_available(&tree, "Adwaita").0);
        for folder in [
            "data-dir/themes",
            "share/themes",
            "usr/share/themes",
            "gnome-platform/usr/share/themes",
        ] {
            let tree = snap_root(None);
            tree.dir(&format!("{FIREFOX}/{folder}/Own/gtk-3.24"));
            assert!(snap_available(&tree, "Own").0, "{folder}");
            let tree = snap_root(None);
            tree.file(&format!("{FIREFOX}/{folder}/Own/gtk-2.0/gtkrc"), "");
            assert!(!snap_available(&tree, "Own").0, "{folder}");
        }
        for folder in [
            "data-dir/icons",
            "share/icons",
            "usr/share/icons",
            "gnome-platform/usr/share/icons",
        ] {
            let tree = snap_root(None);
            tree.dir(&format!("{FIREFOX}/{folder}/Papirus"));
            assert!(snap_available(&tree, "Papirus").1, "{folder}");
        }
    }

    #[test]
    fn bound_folders_count_from_the_current_revision_only() {
        let bind = "/snap/gtk-common-themes/1535/share/themes/Yaru /snap/firefox/8107/data-dir/themes/Yaru none bind,ro 0 0\n\
                    /snap/gtk-common-themes/1535/share/icons/Yaru /snap/firefox/8107/data-dir/icons/Yaru none bind,ro 0 0\n";
        let tree = snap_root(Some(bind));
        tree.dir("/snap/gtk-common-themes/1535/share/themes/Yaru/gtk-3.0")
            .dir("/snap/gtk-common-themes/1535/share/icons/Yaru");
        assert_eq!(snap_available(&tree, "Yaru"), (true, true));
        let other = "/snap/gtk-common-themes/1535/share/themes/Yaru /snap/firefox/8000/data-dir/themes/Yaru none bind,ro 0 0\n";
        let tree = snap_root(Some(other));
        tree.dir("/snap/gtk-common-themes/1535/share/themes/Yaru/gtk-3.0");
        assert!(!snap_available(&tree, "Yaru").0);
        let empty = "/snap/t/1/share/themes/Yaru /snap/firefox/8107/data-dir/themes/Yaru none bind,ro 0 0\n";
        let tree = snap_root(Some(empty));
        tree.file("/snap/t/1/share/themes/Yaru/index.theme", "");
        assert!(!snap_available(&tree, "Yaru").0);
    }

    #[test]
    fn a_platform_mount_yields_to_a_deeper_bind() {
        let platform =
            "/snap/gnome-46-2404/153 /snap/firefox/8107/gnome-platform none bind,ro 0 0\n";
        let tree = snap_root(Some(platform));
        tree.dir("/snap/gnome-46-2404/153/usr/share/themes/Nordic/gtk-3.0")
            .dir("/snap/gnome-46-2404/153/usr/share/icons/Nordic");
        assert_eq!(snap_available(&tree, "Nordic"), (true, true));
        let deeper = format!(
            "{platform}/srv/empty /snap/firefox/8107/gnome-platform/usr/share/themes/Nordic none bind,ro 0 0\n"
        );
        let tree = snap_root(Some(&deeper));
        tree.dir("/snap/gnome-46-2404/153/usr/share/themes/Nordic/gtk-3.0")
            .dir("/srv/empty");
        assert!(!snap_available(&tree, "Nordic").0);
    }
}
