//! The start paths considered by one invocation of the doctor.

use std::collections::BTreeMap;
use std::path::Path;

use doctor_core::dpkg;
use doctor_core::session::{Inputs, X11Startup, desktop, join, shell};
use doctor_core::{Context, Evidence, FileKind, FsError, Session, Stat};

use super::console::{Console, xinit_package};
use super::shell::{DEBIAN_XSESSION, FEDORA_XSESSION, Kind, Start, scan_start};

const OPTIONS: &str = "/etc/X11/Xsession.options";
const FEDORA_XRDP_SCRIPT: &str = "/usr/libexec/xrdp/startwm.sh";
const XS_SESSIONS: &str = "/usr/share/xsessions";
pub(super) const XCLIENTS: &str = "/etc/X11/xinit/Xclients";
const DESKTOP: &str = "/etc/sysconfig/desktop";
const BUILTIN: &[u8] = b"Use builtin session management (rather than the systemd based one)";

#[derive(Debug, Clone, Default)]
pub(super) struct Route {
    pub start: Option<Start>,
    pub trace: Vec<Evidence>,
    pub incoming: Option<Evidence>,
    pub user: bool,
    pub user_xsession_disabled: bool,
    pub label: Option<String>,
}

impl Route {
    fn from_shell(start: Option<Start>, user: bool) -> Self {
        Self {
            start,
            user,
            ..Self::default()
        }
    }

    pub(super) fn evidence(&self) -> Vec<Evidence> {
        self.start
            .as_ref()
            .and_then(|start| start.source.as_ref())
            .or(self.incoming.as_ref())
            .into_iter()
            .chain(&self.trace)
            .cloned()
            .collect()
    }

    pub(super) fn outcome(&self) -> Option<&str> {
        self.label
            .as_deref()
            .or_else(|| self.start.as_ref().map(|start| start.program.as_str()))
    }
}

pub(super) struct ConfiguredSession {
    pub name: String,
    pub source: Evidence,
    pub target: Route,
}

pub(super) struct GnomeSession {
    pub path: &'static str,
    pub builtin: bool,
}

#[derive(Default)]
pub(super) struct Markers {
    pub gnome: Option<GnomeSession>,
}

impl Markers {
    fn read(inputs: &Inputs, routes: &[&Route]) -> Result<Self, FsError> {
        let builtin = routes
            .iter()
            .filter_map(|route| route.start.as_ref())
            .any(|start| matches!(start.kind, Kind::Direct { builtin: true, .. }));
        let gnome = if builtin {
            gnome_session(inputs)?
        } else {
            None
        };
        Ok(Self { gnome })
    }
}

fn gnome_session(inputs: &Inputs) -> Result<Option<GnomeSession>, FsError> {
    for path in [
        "/usr/libexec/gnome-session-binary",
        "/usr/bin/gnome-session",
    ] {
        if let Some(bytes) = inputs.fs.read(path)? {
            return Ok(Some(GnomeSession {
                path,
                builtin: bytes.windows(BUILTIN.len()).any(|w| w == BUILTIN),
            }));
        }
    }
    Ok(None)
}

pub(super) struct Model {
    pub inputs: Inputs,
    pub xrdp: Route,
    pub stock_xrdp: Option<Evidence>,
    pub vnc: Route,
    pub configured_vnc: Option<ConfiguredSession>,
    pub startx: Route,
    pub markers: Markers,
    pub console: Console,
}

impl Model {
    pub(super) fn read(cx: &Context) -> Result<Self, FsError> {
        let inputs = Inputs::read(cx)?;
        let console = Console::read(&inputs)?;
        let mut router = Router {
            inputs: &inputs,
            starts: BTreeMap::new(),
            xsession: None,
        };
        let (xrdp, stock_xrdp) = router.xrdp()?;
        let (vnc, configured_vnc) = router.tigervnc()?;
        let startx = router.startx()?;
        let mut routes = vec![&xrdp, &vnc, &startx];
        if let Some(config) = &configured_vnc {
            routes.push(&config.target);
        }
        let markers = Markers::read(&inputs, &routes)?;
        Ok(Self {
            inputs,
            xrdp,
            stock_xrdp,
            vnc,
            configured_vnc,
            startx,
            markers,
            console,
        })
    }

    pub(super) fn starts(&self) -> impl Iterator<Item = &Route> {
        [&self.xrdp, &self.vnc, &self.startx]
            .into_iter()
            .chain(self.configured_vnc.iter().map(|config| &config.target))
    }

    pub(super) fn tags(&self, kind: Kind) -> Vec<Session> {
        kind.session().map_or_else(
            || {
                self.inputs
                    .sessions()
                    .into_iter()
                    .map(|spec| spec.session)
                    .collect()
            },
            |session| vec![session],
        )
    }
}

struct Router<'a> {
    inputs: &'a Inputs,
    starts: BTreeMap<String, Option<Start>>,
    xsession: Option<Route>,
}

impl Router<'_> {
    fn file(&self, path: &str) -> Result<bool, FsError> {
        Ok(self.inputs.fs.kind(path)? == FileKind::File)
    }

    fn executable(&self, path: &str) -> Result<bool, FsError> {
        Ok(self
            .inputs
            .fs
            .stat(path)?
            .as_ref()
            .is_some_and(Stat::is_executable_file))
    }

    fn start(&mut self, path: &str) -> Result<Option<Start>, FsError> {
        if let Some(start) = self.starts.get(path) {
            return Ok(start.clone());
        }
        let start = self
            .inputs
            .fs
            .read_to_string(path)?
            .map(|text| scan_start(self.inputs, path, &text))
            .transpose()?
            .flatten();
        self.starts.insert(path.to_owned(), start.clone());
        Ok(start)
    }

    fn follow(
        &mut self,
        start: Option<Start>,
        family: X11Startup,
        user: bool,
    ) -> Result<Route, FsError> {
        if let Some(start) = &start {
            if start.kind == Kind::Xsession(family) {
                let mut route = self.xsession(family)?;
                route.incoming = start.source.clone();
                route.user |= user;
                return Ok(route);
            }
        }
        Ok(Route::from_shell(start, user))
    }

    fn xrdp(&mut self) -> Result<(Route, Option<Evidence>), FsError> {
        let Some(family) = self
            .inputs
            .x11_family
            .filter(|_| self.inputs.is_installed("xrdp"))
        else {
            return Ok((Route::default(), None));
        };
        if let Some(user) = self.inputs.in_home("startwm.sh") {
            if self.inputs.fs.entry_exists(&user)? {
                let start = if self.executable(&user)? {
                    self.start(&user)?
                } else {
                    None
                };
                return Ok((self.follow(start, family, true)?, None));
            }
        }
        if family == X11Startup::Xinit {
            return self.fedora_xrdp();
        }
        let chosen = self.start("/etc/xrdp/startwm.sh")?;
        let stock = chosen
            .as_ref()
            .filter(|start| start.kind == Kind::Xsession(family))
            .and_then(|start| start.source.clone());
        Ok((self.follow(chosen, family, false)?, stock))
    }

    fn fedora_xrdp(&mut self) -> Result<(Route, Option<Evidence>), FsError> {
        // The packaged script selects its branch at run time. The bare
        // delegation line identifies the stock Xsession route.
        let source = format!(". {FEDORA_XSESSION}");
        let line = self
            .inputs
            .fs
            .read_to_string(FEDORA_XRDP_SCRIPT)?
            .and_then(|text| text.lines().position(|line| line.trim() == source));
        let Some(line) = line else {
            return Ok((Route::default(), None));
        };
        let stock = Evidence::file(FEDORA_XRDP_SCRIPT).at_line(line as u32 + 1);
        let mut route = self.xsession(X11Startup::Xinit)?;
        route.incoming = Some(stock.clone());
        Ok((route, Some(stock)))
    }

    fn xsession(&mut self, family: X11Startup) -> Result<Route, FsError> {
        if let Some(route) = &self.xsession {
            return Ok(route.clone());
        }
        let route = match family {
            X11Startup::Xsession => self.debian_xsession()?,
            X11Startup::Xinit => self.fedora_xsession()?,
        };
        self.xsession = Some(route.clone());
        Ok(route)
    }

    fn debian_xsession(&mut self) -> Result<Route, FsError> {
        let options = self.debian_options()?;
        let enabled = options.as_ref().is_none_or(|(enabled, _)| *enabled);
        let option = options.map(|(_, evidence)| evidence);
        let mut route = Route {
            user_xsession_disabled: !enabled,
            trace: option.into_iter().collect(),
            ..Route::default()
        };
        if enabled {
            for name in [".xsession", ".Xsession"] {
                if let Some(path) = self.inputs.in_home(name) {
                    if self.file(&path)? {
                        route.start = self.start(&path)?;
                        route.label = Some(path);
                        route.user = true;
                        return Ok(route);
                    }
                }
            }
        }
        for name in [
            "x-session-manager",
            "x-window-manager",
            "x-terminal-emulator",
        ] {
            let link = format!("/etc/alternatives/{name}");
            let target = if let Some(path) = dpkg::alternative_target(&self.inputs.fs, name)? {
                let path = path.to_string_lossy().into_owned();
                route.trace.push(Evidence::file(link).with_note(&path));
                path
            } else {
                let path = join("/usr/bin", name);
                if !self.executable(&path)? {
                    continue;
                }
                path
            };
            route.start = Some(Start::program(self.inputs, target, &[])?);
            break;
        }
        Ok(route)
    }

    fn debian_options(&self) -> Result<Option<(bool, Evidence)>, FsError> {
        let folder = format!("{OPTIONS}.d");
        let mut paths = vec![OPTIONS.to_owned()];
        paths.extend(
            self.inputs
                .fs
                .read_dir(&folder)?
                .iter()
                .filter(|name| name.ends_with(".conf"))
                .map(|name| join(&folder, name)),
        );
        let mut setting = None;
        for path in paths {
            if let Some(text) = self.inputs.fs.read_to_string(&path)? {
                for (index, line) in text.lines().enumerate() {
                    let enabled = match line.trim() {
                        "allow-user-xsession" => true,
                        "no-allow-user-xsession" => false,
                        _ => continue,
                    };
                    setting = Some((enabled, Evidence::file(&path).at_line(index as u32 + 1)));
                }
            }
        }
        Ok(setting)
    }

    fn fedora_xsession(&mut self) -> Result<Route, FsError> {
        for name in [".xsession", ".Xclients"] {
            if let Some(path) = self.inputs.in_home(name) {
                if self.executable(&path)? {
                    return Ok(Route {
                        label: Some(path.clone()),
                        ..Route::from_shell(self.start(&path)?, true)
                    });
                }
            }
        }
        self.xclients()
    }

    fn xclients(&self) -> Result<Route, FsError> {
        if !self.file(XCLIENTS)? {
            return Ok(Route::default());
        }
        let preference = self.inputs.fs.read_to_string(DESKTOP)?.and_then(|text| {
            shell::parse(&text)
                .into_iter()
                .rev()
                .find_map(|assignment| match assignment {
                    shell::Line::Assign { name, value, line } if name == "DESKTOP" => {
                        Some((shell::evaluate(&value, &|_| Some(None)), line))
                    }
                    _ => None,
                })
        });
        const DESKTOPS: [(&str, &str); 4] = [
            ("GNOME", "gnome-session"),
            ("MATE", "mate-session"),
            ("KDE", "startplasma-x11"),
            ("LXDE", "startlxde"),
        ];
        if let Some((Some(preference), line)) = preference {
            if let Some((_, program)) = DESKTOPS.iter().find(|(desktop, _)| *desktop == preference)
            {
                if self.executable(&join("/usr/bin", program))? {
                    return Ok(Route {
                        start: Some(Start::program(self.inputs, (*program).to_owned(), &[])?),
                        trace: vec![Evidence::file(DESKTOP).at_line(line)],
                        ..Route::default()
                    });
                }
            }
        }
        for program in DESKTOPS
            .into_iter()
            .map(|(_, program)| program)
            .chain(["twm", "xterm"])
        {
            if self.executable(&join("/usr/bin", program))? {
                return Ok(Route::from_shell(
                    Some(Start::program(self.inputs, program.to_owned(), &[])?),
                    false,
                ));
            }
        }
        Ok(Route {
            label: Some(format!("{XCLIENTS} failsafe")),
            ..Route::default()
        })
    }

    fn startx(&mut self) -> Result<Route, FsError> {
        let Some(family) = self.inputs.x11_family else {
            return Ok(Route::default());
        };
        let files: &[_] = match family {
            X11Startup::Xsession => &[".xinitrc"],
            X11Startup::Xinit => &[".xinitrc", ".Xclients"],
        };
        if !self.inputs.is_installed(xinit_package(family)) {
            return Ok(Route::default());
        }
        for name in files {
            if let Some(path) = self.inputs.in_home(name) {
                if self.file(&path)? {
                    let start = self.start(&path)?;
                    return self.follow(start, family, true);
                }
            }
        }
        match family {
            X11Startup::Xsession => {
                let start = self.start("/etc/X11/xinit/xinitrc")?;
                self.follow(start, family, false)
            }
            X11Startup::Xinit => self.xclients(),
        }
    }

    fn tigervnc(&mut self) -> Result<(Route, Option<ConfiguredSession>), FsError> {
        let Some(family) = self.inputs.x11_family else {
            return Ok((Route::default(), None));
        };
        let packages: &[_] = match family {
            X11Startup::Xsession => &["tigervnc-standalone-server"],
            X11Startup::Xinit => &["tigervnc-x11-server", "tigervnc-server"],
        };
        if !packages
            .iter()
            .any(|package| self.inputs.is_installed(package))
        {
            return Ok((Route::default(), None));
        }
        let directory = self.vnc_directory()?;
        let xstartup = directory
            .as_ref()
            .filter(|_| family == X11Startup::Xsession)
            .map(|dir| join(dir, "xstartup"));
        if let Some(path) = xstartup {
            if self.file(&path)? {
                let start = self.start(&path)?;
                return Ok((self.follow(start, family, true)?, None));
            }
        }
        if let Some((name, source)) = self.vnc_setting(family, directory.as_deref())? {
            if name_component(&name) && self.file(&join(XS_SESSIONS, &format!("{name}.desktop")))? {
                return Ok((Route::default(), None));
            }
            let Some(mut target) = self.unknown_vnc(family, &name)? else {
                return Ok((Route::default(), None));
            };
            target.incoming = Some(source.clone());
            return Ok((
                Route::default(),
                Some(ConfiguredSession {
                    name,
                    source,
                    target,
                }),
            ));
        }
        if family == X11Startup::Xsession && self.file("/etc/X11/Xtigervnc-session")? {
            return Ok((self.xsession(family)?, None));
        }
        Ok((Route::default(), None))
    }

    fn unknown_vnc(&mut self, family: X11Startup, name: &str) -> Result<Option<Route>, FsError> {
        if family == X11Startup::Xsession {
            if name_component(name) {
                let path = join("/usr/bin", name);
                if self.file(&path)? {
                    return Ok(Some(Route::from_shell(
                        Some(Start::program(self.inputs, path, &[])?),
                        false,
                    )));
                }
                // Xsession finds no program for a single word and falls
                // back to its default target. A value of more words is not
                // judged.
                if !name.contains(char::is_whitespace) {
                    let mut target = self.xsession(family)?;
                    if target.outcome().is_none() {
                        target.label = Some(DEBIAN_XSESSION.to_owned());
                        target.trace.push(Evidence::file(DEBIAN_XSESSION));
                    }
                    return Ok(Some(target));
                }
            }
            return Ok(None);
        }
        for file in self
            .inputs
            .fs
            .read_dir(XS_SESSIONS)?
            .iter()
            .filter(|file| file.ends_with(".desktop"))
        {
            let path = join(XS_SESSIONS, file);
            if let Some(bytes) = self.inputs.fs.read(&path)? {
                let entry = desktop::DesktopEntry::new(&path, &bytes);
                let start = entry
                    .program()
                    .map(|program| Start::program(self.inputs, program, &[]))
                    .transpose()?;
                return Ok(Some(Route {
                    start,
                    label: Some(path),
                    ..Route::default()
                }));
            }
        }
        Ok(Some(Route {
            label: Some(XS_SESSIONS.to_owned()),
            ..Route::default()
        }))
    }

    fn vnc_directory(&self) -> Result<Option<String>, FsError> {
        let configured = (self.inputs.fs.root() == Path::new("/"))
            .then(|| std::env::var("XDG_CONFIG_HOME").ok())
            .flatten()
            .filter(|dir| Path::new(dir).is_absolute());
        let directory = configured
            .map(|dir| join(&dir, "tigervnc"))
            .or_else(|| self.inputs.in_home(".config/tigervnc"));
        if let Some(directory) = &directory {
            if !self.inputs.fs.exists(directory)? {
                if let Some(legacy) = self.inputs.in_home(".vnc") {
                    if self.inputs.fs.kind(&legacy)? == FileKind::Dir {
                        return Ok(Some(legacy));
                    }
                }
            }
        }
        Ok(directory)
    }

    fn vnc_setting(
        &self,
        family: X11Startup,
        directory: Option<&str>,
    ) -> Result<Option<(String, Evidence)>, FsError> {
        let debian = family == X11Startup::Xsession;
        let mut files = vec![("/etc/tigervnc/vncserver-config-defaults".to_owned(), debian)];
        if let Some(dir) = directory {
            let perl = join(dir, "config.pl");
            if debian && self.file(&perl)? {
                files.push((perl, true));
            } else {
                files.push((join(dir, "config"), false));
            }
        }
        files.push((
            "/etc/tigervnc/vncserver-config-mandatory".to_owned(),
            debian,
        ));
        let mut result = None;
        for (path, perl) in files {
            if let Some(text) = self.inputs.fs.read_to_string(&path)? {
                if let Some((line, value)) = text
                    .lines()
                    .enumerate()
                    .filter_map(|(line, raw)| setting(raw, perl).map(|value| (line, value)))
                    .last()
                {
                    result = Some((
                        value.to_owned(),
                        Evidence::file(path).at_line(line as u32 + 1),
                    ));
                }
            }
        }
        Ok(result)
    }
}

fn name_component(name: &str) -> bool {
    !name.is_empty() && name != "." && name != ".." && !name.contains('/') && !name.contains('\0')
}

fn setting(line: &str, perl: bool) -> Option<&str> {
    let (key, value) = line.trim().split_once('=')?;
    let value = value.trim();
    if !perl {
        return (key.trim() == "session").then_some(value);
    }
    if key.trim() != "$session" {
        return None;
    }
    let literal = value.strip_suffix(';')?.trim_end();
    let quote = literal.chars().next()?;
    let inner = literal.strip_prefix(quote)?.strip_suffix(quote)?;
    (matches!(quote, '\'' | '"')
        && !inner.contains(quote)
        && !inner.contains('\\')
        && (quote == '\'' || !inner.contains(['$', '@'])))
    .then_some(inner)
}

#[cfg(test)]
mod tests {
    use super::*;
    use doctor_core::RootFs;
    use doctor_core::testutil::TempTree;

    #[test]
    fn vnc_config_home_from_the_environment_only_applies_on_the_live_root() {
        const CASE: &str = "start::model::tests::vnc_config_home_from_the_environment_only_applies_on_the_live_root";
        const CHILD: &str = "REGOLITH_TEST_VNC_CONFIG_HOME";
        if let Some(config) = std::env::var_os(CHILD) {
            let tree = TempTree::new();
            let mut cx = Context::new(RootFs::new(tree.root()).unwrap());
            cx.home = Some("/home/user/".into());
            let mut inputs = Inputs::read(&cx).unwrap();
            let directory = |inputs: &Inputs| {
                Router {
                    inputs,
                    starts: BTreeMap::new(),
                    xsession: None,
                }
                .vnc_directory()
                .unwrap()
                .unwrap()
            };
            assert_eq!(directory(&inputs), "/home/user/.config/tigervnc");
            inputs.fs = RootFs::new("/").unwrap();
            let home = std::env::var("HOME").unwrap();
            inputs.home = doctor_core::invocation::home(None, true)
                .map(|path| path.to_string_lossy().into_owned());
            assert_eq!(inputs.home.as_deref(), Some(home.as_str()));
            assert_eq!(
                directory(&inputs),
                join(config.to_str().unwrap(), "tigervnc")
            );
            return;
        }

        let tree = TempTree::new();
        let home = tree.path("/home/user");
        let config = tree.path("/etc/preferences");
        tree.dir("/home/user/.config/tigervnc")
            .dir("/etc/preferences/tigervnc");
        let out = std::process::Command::new(std::env::current_exe().unwrap())
            .args(["--exact", CASE])
            .env("HOME", &home)
            .env("XDG_CONFIG_HOME", &config)
            .env(CHILD, config)
            .output()
            .unwrap();
        let stdout = String::from_utf8_lossy(&out.stdout);
        assert!(out.status.success(), "{stdout}");
        assert!(stdout.contains("1 passed"), "{stdout}");
    }

    #[test]
    fn reads_only_perl_literal_assignments() {
        for literal in ["$session = 'gnome';", "  $session= \"gnome\" ; "] {
            assert_eq!(setting(literal, true), Some("gnome"));
        }
        for expression in [
            "# $session = 'gnome';",
            "$session = 'gnome'",
            "$session = 'gnome' . 'x11';",
            "$session = \"$value\";",
            "$session = choose_session();",
        ] {
            assert_eq!(setting(expression, true), None, "{expression}");
        }
    }
}
