//! COMP-001: picom's GLX backend on a machine whose renderer cannot carry
//! it.
//!
//! - **Starts.** Every top-level `exec` and `exec_always` line of the i3
//!   session's configuration (variables replaced with the user's
//!   resources), without a leading `--no-startup-id`, is split into simple
//!   commands at `;`, `&&`, `||`, `|` and `&` outside quotes; leading
//!   `NAME=value` words are skipped and quotes and backslashes are removed
//!   as the shell removes them. A leading `env` and its assignments are
//!   skipped too. A command whose program is exactly
//!   `/usr/share/regolith-compositor/init`, when the script exists and
//!   `regolith-compositor-picom-glx` is on the system, is an init start; one
//!   whose program's base name is `picom` is a direct start.
//! - **Configuration.** An init start reads
//!   `~/.config/regolith3/picom/config` when it is a regular file, else the
//!   resource `regolith.compositor.picom.config` (default
//!   `/etc/regolith/picom/config`); a direct start reads its `--config`
//!   file or the one picom's own search finds, with the window manager's
//!   `XDG_CONFIG_HOME` and `XDG_CONFIG_DIRS` ([`picom`]). A file picom
//!   cannot read stops the start: nothing is judged.
//! - **Backend.** A direct `--backend` wins over the file, the file's
//!   `backend` over the default `xrender`; only a `glx` backend is judged.
//! - **Fallback.** An init start of `regolith-compositor-picom-glx` 1.4.1
//!   or later switches to xrender on a software renderer unless the
//!   resource `regolith.compositor.picom.software_fallback` is other than
//!   exactly `true`.
//! - **Renderer of screen 0.** The newest `Xorg.<N>.log` in
//!   `~/.local/share/xorg` or `/var/log`: an `NVIDIA(0):` line, else the
//!   DRISWRAST provider line, else the DRI2 one. Without an answer there,
//!   SES-003's driver rule, then `/sys/class/drm` (cards but no render
//!   node means software).
//! - **Virtual machine.** systemd's DMI vendor table over the files of
//!   `/sys/class/dmi/id`.

use std::cmp::Ordering;
use std::time::SystemTime;

use doctor_core::dpkg;
use doctor_core::fix::{Edit, FileEdit, Proposal, Repair};
use doctor_core::installed::PackageSystem;
use doctor_core::picom::{self, Dirs};
use doctor_core::session::env::Scope;
use doctor_core::version::Version;
use doctor_core::wm::{self, Exec};
use doctor_core::xres::session::{self as xsession, Resolved};
use doctor_core::{CheckError, Evidence, FileKind, Finding, FixClass, RootFs, Session, Severity};

use super::ses::nvidia_loaded;
use super::{GlxCompositor, World, at, finding};
use crate::compositor_exec::{INIT, exec_programs};
#[cfg(test)]
use crate::compositor_exec::{Word, simple_commands};

/// The compositor package whose init starts picom.
const PACKAGE: &str = "regolith-compositor-picom-glx";

/// The first version of [`PACKAGE`] with the software fallback.
const FALLBACK_SINCE: &str = "1.4.1";

/// The resource naming the configuration the init reads.
const CONFIG_KEY: &str = "regolith.compositor.picom.config";

/// The resource that keeps the software fallback on.
const FALLBACK_KEY: &str = "regolith.compositor.picom.software_fallback";

/// The configuration the init reads by default.
const SYSTEM_CONFIG: &str = "/etc/regolith/picom/config";

/// The user's own configuration, relative to the home.
const USER_CONFIG: &str = ".config/regolith3/picom/config";

/// Where a rootless X server keeps its log, relative to the home.
const HOME_LOGS: &str = ".local/share/xorg";

/// Where a root X server keeps its log.
const SYSTEM_LOGS: &str = "/var/log";

/// The NVIDIA driver's lines for protocol screen 0.
const NVIDIA_SCREEN: &str = "NVIDIA(0):";

/// The X server's line for a software GL provider on screen 0.
const SOFTWARE_GLX: &str = "GLX: Initialized DRISWRAST GL provider for screen 0";

/// The X server's line for a hardware GL provider on screen 0.
const HARDWARE_GLX: &str = "GLX: Initialized DRI2 GL provider for screen 0";

/// The kernel's DRM devices.
pub(super) const DRM: &str = "/sys/class/drm";

pub(super) fn numbered_drm_entry(name: &str, prefix: &str) -> bool {
    name.strip_prefix(prefix)
        .is_some_and(|n| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()))
}

/// The DMI files systemd reads, in its order.
const DMI_FILES: [&str; 5] = [
    "/sys/class/dmi/id/product_name",
    "/sys/class/dmi/id/sys_vendor",
    "/sys/class/dmi/id/board_vendor",
    "/sys/class/dmi/id/bios_vendor",
    "/sys/class/dmi/id/product_version",
];

/// systemd's DMI vendor table (`detect_vm_dmi_vendor`): the prefix of a
/// file's first line, in table order, and the hypervisor it names.
const VM_VENDORS: [(&str, &str); 17] = [
    ("KVM", "KVM"),
    ("OpenStack", "OpenStack (KVM)"),
    ("KubeVirt", "KubeVirt"),
    ("Amazon EC2", "Amazon EC2"),
    ("QEMU", "QEMU"),
    ("VMware", "VMware"),
    ("VMW", "VMware"),
    ("innotek GmbH", "VirtualBox (innotek GmbH)"),
    ("VirtualBox", "VirtualBox"),
    ("Oracle Corporation", "VirtualBox (Oracle Corporation)"),
    ("Xen", "Xen"),
    ("Bochs", "Bochs"),
    ("Parallels", "Parallels"),
    ("BHYVE", "bhyve (BHYVE)"),
    ("Hyper-V", "Microsoft Hyper-V"),
    ("Apple Virtualization", "Apple Virtualization"),
    ("Google Compute Engine", "Google Compute Engine"),
];

/// The lines that move picom to the xrender backend, as the init's own
/// fallback does.
const XRENDER_LINES: &str = "backend = \"xrender\";\nuse-damage = false;\n";

/// The line that turns the X Sync fence on.
const FENCE_LINES: &str = "xrender-sync-fence = true;\n";

/// How a start runs picom.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Kind {
    /// Through Regolith's init.
    Init,
    /// Directly, with these arguments.
    Direct(Vec<String>),
}

/// The compositor starts of an exec line's command.
fn starts(command: &str, picom_glx: bool) -> Vec<Kind> {
    exec_programs(command)
        .into_iter()
        .filter_map(|(program, args)| match program.as_str() {
            INIT if picom_glx => Some(Kind::Init),
            _ if wm::base_name(&program) == "picom" => Some(Kind::Direct(args)),
            _ => None,
        })
        .collect()
}

/// What a direct start's command line sets.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
struct Cli {
    config: Option<String>,
    backend: Option<String>,
    fence: bool,
}

impl Cli {
    /// Reads picom's options from its arguments; the last of a repeated
    /// option counts, and `--` ends the options.
    fn parse(args: &[String]) -> Cli {
        let mut cli = Cli::default();
        let mut args = args.iter();
        while let Some(arg) = args.next() {
            if arg == "--" {
                break;
            } else if arg == "--xrender-sync-fence" {
                cli.fence = true;
            } else if let Some(value) = arg.strip_prefix("--config=") {
                cli.config = Some(value.to_owned());
            } else if let Some(value) = arg.strip_prefix("--backend=") {
                cli.backend = Some(value.to_owned());
            } else if arg == "--config" {
                if let Some(value) = args.next() {
                    cli.config = Some(value.clone());
                }
            } else if arg == "--backend" {
                if let Some(value) = args.next() {
                    cli.backend = Some(value.clone());
                }
            }
        }
        cli
    }
}

/// The renderer of screen 0, with the evidence that decides it.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Renderer {
    Nvidia(Evidence),
    Software(Evidence),
    Hardware,
    Unknown,
}

/// A virtual machine by DMI: the file that matched, the prefix and the
/// hypervisor.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Vm {
    path: &'static str,
    prefix: &'static str,
    name: &'static str,
}

/// Why no software fallback is in effect: the evidence and a phrase.
struct NoFallback {
    evidence: Option<Evidence>,
    why: String,
}

/// Everything one check run reads once.
struct Machine<'a> {
    world: &'a World,
    wm: wm::World,
    resolved: Resolved,
    dirs: Dirs,
    /// The status stanza of [`PACKAGE`] when it is on the system.
    picom_glx: Option<&'a dpkg::Package>,
    renderer: Option<Renderer>,
    vm: Option<Option<Vm>>,
}

/// A judged start: the finding's cause.
enum Cause {
    Software(Evidence),
    Nvidia(Evidence),
    Vm(Vm),
}

/// COMP-001.
pub(super) fn run(world: &World) -> Result<Vec<Finding>, CheckError> {
    Ok(fixes(world)?.into_iter().map(|p| p.finding).collect())
}

/// COMP-001 with its fixes.
pub(super) fn fixes(world: &World) -> Result<Vec<Proposal>, CheckError> {
    if world.inputs.system != PackageSystem::Dpkg {
        return Ok(Vec::new());
    }
    let Some(model) = world.models.iter().find(|m| m.spec.session == Session::I3) else {
        return Ok(Vec::new());
    };
    let fs = &world.inputs.fs;
    let home = world.inputs.home.as_deref();
    let wm = wm::World::read(fs, home);
    let resolved = xsession::resolve(fs, wm.home(), Session::I3);
    let env = |name: &str| {
        model
            .env
            .scope(Scope::WindowManager)
            .get(name)
            .and_then(|v| v.value.text())
            .map(str::to_owned)
    };
    let dirs = Dirs::new(
        home,
        env("XDG_CONFIG_HOME").as_deref(),
        env("XDG_CONFIG_DIRS").as_deref(),
    );
    let picom_glx = world
        .inputs
        .packages
        .iter()
        .find(|p| p.name == PACKAGE && p.is_present());
    let config = wm.config(fs, Session::I3);
    let mut machine = Machine {
        world,
        wm,
        resolved,
        dirs,
        picom_glx,
        renderer: None,
        vm: None,
    };
    let mut out = Vec::new();
    for exec in &config.execs {
        for kind in starts(&exec.command, picom_glx.is_some()) {
            if kind == Kind::Init && fs.canonical(INIT)?.is_none() {
                continue;
            }
            if let Some(proposal) = machine.judge(exec, &kind)? {
                out.push(proposal);
            }
        }
    }
    Ok(out)
}

impl Machine<'_> {
    fn fs(&self) -> &RootFs {
        &self.world.inputs.fs
    }

    fn home(&self) -> Option<&str> {
        self.world.inputs.home.as_deref()
    }

    /// A resource's resolved value and the line that sets it.
    fn resource(&self, key: &str) -> Option<(String, Evidence)> {
        let entry = self.resolved.lookup(key.as_bytes())?;
        let def = &entry.definition;
        Some((
            String::from_utf8_lossy(&def.value).trim().to_owned(),
            at(&def.path, Some(def.line)),
        ))
    }

    /// The configuration a start reads: `Some(None)` for picom's defaults,
    /// `None` when picom cannot read the file named.
    fn config_path(&self, kind: &Kind, cli: &Cli) -> Option<Option<String>> {
        let fs = self.fs();
        match kind {
            Kind::Init => {
                let own = self
                    .world
                    .inputs
                    .in_home(USER_CONFIG)
                    .filter(|p| fs.kind(p).ok() == Some(FileKind::File));
                Some(Some(own.unwrap_or_else(|| {
                    self.resource(CONFIG_KEY)
                        .map_or_else(|| SYSTEM_CONFIG.to_owned(), |(value, _)| value)
                })))
            }
            Kind::Direct(_) => match &cli.config {
                Some(path) => Some(Some(path.clone())),
                None => Some(picom::find(fs, self.home(), &self.dirs)),
            },
        }
    }

    /// Whether a path, links followed, lies in the home.
    fn real_in_home(&self, path: &str) -> Option<String> {
        let real = self.fs().canonical(path).ok().flatten()?;
        let real = real.to_string_lossy().into_owned();
        self.wm.in_home(&real).then_some(real)
    }

    fn renderer(&mut self) -> Result<Renderer, CheckError> {
        if let Some(renderer) = &self.renderer {
            return Ok(renderer.clone());
        }
        let renderer = self.find_renderer()?;
        self.renderer = Some(renderer.clone());
        Ok(renderer)
    }

    fn find_renderer(&self) -> Result<Renderer, CheckError> {
        let fs = self.fs();
        if let Some(log) = newest_log(fs, self.home()) {
            let text = fs.read(&log).ok().flatten().unwrap_or_default();
            let mut last = [None; 3];
            for (index, line) in text.split(|&b| b == b'\n').enumerate() {
                for (slot, needle) in [NVIDIA_SCREEN, SOFTWARE_GLX, HARDWARE_GLX]
                    .iter()
                    .enumerate()
                {
                    if contains(line, needle.as_bytes()) {
                        last[slot] = Some(u32::try_from(index + 1).unwrap_or(u32::MAX));
                    }
                }
            }
            match last {
                [Some(line), _, _] => return Ok(Renderer::Nvidia(at(&log, Some(line)))),
                [None, Some(line), _] => return Ok(Renderer::Software(at(&log, Some(line)))),
                [None, None, Some(_)] => return Ok(Renderer::Hardware),
                _ => {}
            }
        }
        if let Some(evidence) = nvidia_loaded(fs)? {
            return Ok(Renderer::Nvidia(evidence));
        }
        if let Some(entries) = fs.entries(DRM).ok().flatten() {
            let cards = entries.iter().any(|e| numbered_drm_entry(&e.name, "card"));
            let render = entries
                .iter()
                .any(|e| numbered_drm_entry(&e.name, "renderD"));
            if cards && !render {
                return Ok(Renderer::Software(Evidence::file(DRM)));
            }
        }
        Ok(Renderer::Unknown)
    }

    fn vm(&mut self) -> Option<Vm> {
        if let Some(vm) = &self.vm {
            return vm.clone();
        }
        let vm = find_vm(self.fs());
        self.vm = Some(vm.clone());
        vm
    }

    /// Why an init start has no software fallback, or `None` when it has
    /// one. A direct start never has one.
    fn no_fallback(&self, kind: &Kind) -> Option<NoFallback> {
        if !matches!(kind, Kind::Init) {
            return Some(NoFallback {
                evidence: None,
                why: "picom started directly gets no software fallback".to_owned(),
            });
        }
        // An init start counts only while the package is on the system.
        let package = self.picom_glx?;
        let version = package.recorded_version().unwrap_or_default();
        let new_enough = match (Version::parse(version), Version::parse(FALLBACK_SINCE)) {
            (Ok(v), Ok(since)) => v >= since,
            _ => false,
        };
        if !new_enough {
            let mut evidence = Evidence::file(dpkg::STATUS)
                .at_line(package.line)
                .with_note(version);
            evidence.package = Some(PACKAGE.to_owned());
            return Some(NoFallback {
                evidence: Some(evidence),
                why: format!(
                    "{PACKAGE} {version} has no software fallback (it came with {FALLBACK_SINCE})"
                ),
            });
        }
        match self.resource(FALLBACK_KEY) {
            Some((value, _)) if value == "true" => None,
            None => None,
            Some((value, evidence)) => Some(NoFallback {
                evidence: Some(evidence),
                why: format!("{FALLBACK_KEY} is `{value}`, so the software fallback is off"),
            }),
        }
    }

    /// The finding and fix for one start, if it is a GL start the
    /// renderer cannot carry.
    fn judge(&mut self, exec: &Exec, kind: &Kind) -> Result<Option<Proposal>, CheckError> {
        let cli = match kind {
            Kind::Direct(args) => Cli::parse(args),
            Kind::Init => Cli::default(),
        };
        let Some(path) = self.config_path(kind, &cli) else {
            return Ok(None);
        };
        let config = match &path {
            None => picom::Config::default(),
            Some(path) if !path.starts_with('/') => return Ok(None),
            Some(path) => match picom::read(self.fs(), path, &self.dirs) {
                Ok(config) => config,
                Err(_) => return Ok(None),
            },
        };
        let (backend, backend_setting) = match &cli.backend {
            Some(backend) => (backend.clone(), None),
            None => match config.string("backend") {
                Some(backend) => (backend.to_owned(), config.setting("backend")),
                None => ("xrender".to_owned(), None),
            },
        };
        if !backend.eq_ignore_ascii_case("glx") {
            return Ok(None);
        }
        let fence = cli.fence || config.boolean("xrender-sync-fence") == Some(true);
        let no_fallback = self.no_fallback(kind);
        let cause = match self.renderer()? {
            Renderer::Nvidia(proof) if !fence => Cause::Nvidia(proof),
            Renderer::Software(proof) if no_fallback.is_some() => Cause::Software(proof),
            Renderer::Unknown if no_fallback.is_some() => match self.vm() {
                Some(vm) => Cause::Vm(vm),
                None => return Ok(None),
            },
            _ => return Ok(None),
        };
        let start = at(&exec.origin.path, Some(exec.origin.line));
        let mut evidence = vec![start];
        if let Some(setting) = backend_setting {
            evidence.push(at(&setting.path, Some(setting.line)));
        }
        let (severity, mut message, lines) = match &cause {
            Cause::Software(proof) => {
                evidence.push(proof.clone());
                (
                    Severity::Warning,
                    format!(
                        "picom runs with the glx backend while screen 0 renders in software, and {}: windows stop repainting, so key presses seem lost",
                        no_fallback
                            .as_ref()
                            .map(|n| n.why.as_str())
                            .unwrap_or_default()
                    ),
                    XRENDER_LINES,
                )
            }
            Cause::Vm(vm) => {
                evidence.push(Evidence::file(vm.path));
                (
                    Severity::Info,
                    format!(
                        "picom runs with the glx backend in a {} virtual machine ({} starts with `{}`) whose renderer the files do not tell, and {}",
                        vm.name,
                        vm.path,
                        vm.prefix,
                        no_fallback
                            .as_ref()
                            .map(|n| n.why.as_str())
                            .unwrap_or_default()
                    ),
                    XRENDER_LINES,
                )
            }
            Cause::Nvidia(proof) => {
                evidence.push(proof.clone());
                (
                    Severity::Warning,
                    "picom runs with the glx backend on the proprietary NVIDIA driver without xrender-sync-fence: terminals and other windows may not repaint".to_owned(),
                    FENCE_LINES,
                )
            }
        };
        match &cause {
            Cause::Nvidia(_) => {
                if let Some(setting) = config.setting("xrender-sync-fence") {
                    evidence.push(at(&setting.path, Some(setting.line)));
                }
            }
            _ => evidence.extend(no_fallback.and_then(|n| n.evidence)),
        }
        let quoted = shown(lines);
        let (repair, instruction) = self.repair(
            exec,
            kind,
            &cli,
            path.as_deref(),
            backend_setting.is_some(),
            lines,
        );
        message.push_str(". ");
        message.push_str(&instruction);
        let summary = match &repair {
            Repair::Edits(edits) => match edits.first().map(|e| &e.edit) {
                Some(Edit::Create { .. }) => format!(
                    "Create {} with an @include of the configuration and {quoted}.",
                    edits[0].path
                ),
                _ => format!("Append {quoted} to {}.", edits[0].path),
            },
            _ => instruction.clone(),
        };
        let finding = finding(
            GlxCompositor::ID,
            severity,
            &[Session::I3],
            message,
            evidence,
            FixClass::Guided,
            summary,
        );
        Ok(Some(Proposal { finding, repair }))
    }

    /// The repair of a finding and the sentence that tells it.
    fn repair(
        &self,
        exec: &Exec,
        kind: &Kind,
        cli: &Cli,
        path: Option<&str>,
        from_file: bool,
        lines: &str,
    ) -> (Repair, String) {
        let quoted = shown(lines);
        if let (true, Some(path)) = (from_file, path) {
            if self.real_in_home(path).is_some()
                && self.fs().kind(path).ok() == Some(FileKind::File)
            {
                return (
                    Repair::Edits(vec![FileEdit {
                        path: path.to_owned(),
                        edit: Edit::Append {
                            line: lines.as_bytes().to_vec(),
                        },
                    }]),
                    format!("Add {quoted} at the end of {path}."),
                );
            }
            if *kind == Kind::Init {
                if let Some(own) = self.world.inputs.in_home(USER_CONFIG) {
                    let mut bytes = format!("@include \"{}\"\n", libconfig_escape(path));
                    bytes.push_str(lines);
                    return (
                        Repair::Edits(vec![FileEdit {
                            path: own.clone(),
                            edit: Edit::Create {
                                bytes: bytes.into_bytes(),
                            },
                        }]),
                        format!("Create {own} holding `@include \"{path}\"` followed by {quoted}."),
                    );
                }
            }
            return (
                Repair::None,
                format!("Add {quoted} at the end of {path}, the configuration this start reads."),
            );
        }
        let at_line = format!("{}:{}", exec.origin.path, exec.origin.line);
        let backend = cli.backend.as_deref().unwrap_or("glx");
        let target = path.map_or_else(
            || {
                format!(
                    "a configuration picom reads, such as {}/picom.conf",
                    self.dirs.config_home.as_deref().unwrap_or("~/.config")
                )
            },
            |p| p.to_owned(),
        );
        let advice = if lines == FENCE_LINES {
            format!(
                "The command at {at_line} passes `--backend {backend}`, which overrides any configuration file's backend: add `--xrender-sync-fence` to that invocation, or add {quoted} at the end of {target}."
            )
        } else {
            format!(
                "The command at {at_line} passes `--backend {backend}`, which overrides any configuration file: remove that option from the invocation and add {quoted} at the end of {target}."
            )
        };
        (Repair::None, advice)
    }
}

/// The lines of a fix as a message shows them.
fn shown(lines: &str) -> String {
    let parts: Vec<String> = lines.lines().map(|l| format!("`{l}`")).collect();
    parts.join(" and ")
}

/// A path written inside a libconfig string.
fn libconfig_escape(path: &str) -> String {
    path.replace('\\', "\\\\").replace('"', "\\\"")
}

/// Whether `needle` occurs in `haystack`.
fn contains(haystack: &[u8], needle: &[u8]) -> bool {
    haystack.windows(needle.len()).any(|w| w == needle)
}

/// The X server log to read: the newest regular file named `Xorg.<N>.log`
/// (`N` digits only) in the home's log folder or in `/var/log`; on equal
/// times the home's, then the smaller `N`.
pub(crate) fn newest_log(fs: &RootFs, home: Option<&str>) -> Option<String> {
    let mut dirs = Vec::new();
    if let Some(home) = home {
        dirs.push(doctor_core::session::join(home, HOME_LOGS));
    }
    dirs.push(SYSTEM_LOGS.to_owned());
    let mut best: Option<(SystemTime, usize, String, String)> = None;
    for (place, dir) in dirs.iter().enumerate() {
        for name in fs.read_dir(dir).unwrap_or_default() {
            let Some(n) = name
                .strip_prefix("Xorg.")
                .and_then(|r| r.strip_suffix(".log"))
                .filter(|n| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()))
            else {
                continue;
            };
            let path = doctor_core::session::join(dir, &name);
            let Some(stat) = fs.stat(&path).ok().flatten() else {
                continue;
            };
            if stat.kind != FileKind::File {
                continue;
            }
            let Some(time) = stat.modified else {
                continue;
            };
            let number = n.trim_start_matches('0').to_owned();
            let candidate = (time, place, number, path);
            let better = match &best {
                None => true,
                Some(current) => order(&candidate, current) == Ordering::Less,
            };
            if better {
                best = Some(candidate);
            }
        }
    }
    best.map(|(_, _, _, path)| path)
}

/// Log candidates in preference order: newer first, then the home's, then
/// the smaller number, then by path.
fn order(
    a: &(SystemTime, usize, String, String),
    b: &(SystemTime, usize, String, String),
) -> Ordering {
    b.0.cmp(&a.0)
        .then(a.1.cmp(&b.1))
        .then(a.2.len().cmp(&b.2.len()))
        .then(a.2.cmp(&b.2))
        .then(a.3.cmp(&b.3))
}

/// A virtual machine by systemd's DMI rule.
fn find_vm(fs: &RootFs) -> Option<Vm> {
    for path in DMI_FILES {
        let Some(bytes) = fs.read(path).ok().flatten() else {
            continue;
        };
        let first = bytes.split(|&b| b == b'\n').next().unwrap_or_default();
        for (prefix, name) in VM_VENDORS {
            if first.starts_with(prefix.as_bytes()) {
                return Some(Vm { path, prefix, name });
            }
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use std::time::{Duration, SystemTime};

    use doctor_core::testutil::TempTree;
    use doctor_core::{Check, Context, Registry};

    use super::*;

    const HOME: &str = "/home/user";
    const PARTIAL: &str = "/usr/share/regolith/i3/config.d/80_compositor";
    const XRESOURCES: &str = "/home/user/.config/regolith3/Xresources";
    const HOME_LOG: &str = "/home/user/.local/share/xorg/Xorg.0.log";
    const SOFTWARE_LOG: &str = "[    12.345] (II) Initializing extension GLX\n[    12.346] (II) AIGLX: Screen 0 is not DRI2 capable\n[    12.360] (II) IGLX: Loaded and initialized swrast\n[    12.360] (II) GLX: Initialized DRISWRAST GL provider for screen 0\n";
    const NVIDIA_LOG: &str = "[    10.100] (II) NVIDIA(0): NVIDIA GPU at PCI:1:0:0 (GPU-0)\n[    10.200] (II) GLX: Another vendor is already registered for screen 0\n[    10.300] (II) NVIDIA(0): Setting mode \"DFP-0:nvidia-auto-select\"\n";
    const PRIME_LOG: &str = "[     5.000] (II) modeset(0): glamor initialized\n[     5.100] (II) NVIDIA(G0): NVIDIA GPU at PCI:1:0:0 (GPU-0)\n[     5.200] (II) GLX: Initialized DRI2 GL provider for screen 0\n";

    fn status(picom_glx: Option<(&str, &str)>) -> String {
        let mut text = String::from(
            "Package: regolith-session-flashback\nStatus: install ok installed\nArchitecture: all\nVersion: 1.3.1-1-1regolith-resolute\n\n",
        );
        if let Some((state, version)) = picom_glx {
            text.push_str(&format!(
                "Package: {PACKAGE}\nStatus: {state}\nArchitecture: all\nVersion: {version}\n\n"
            ));
        }
        text
    }

    /// An Ubuntu root with the i3 session, Regolith's compositor partial
    /// and `regolith-compositor-picom-glx` at `version`.
    fn tree(version: &str) -> TempTree {
        let t = TempTree::new();
        t.file(
            "/etc/os-release",
            "ID=ubuntu\nVERSION_ID=\"26.04\"\nVERSION_CODENAME=resolute\n",
        )
        .file(
            "/var/lib/dpkg/status",
            status(Some(("install ok installed", version))),
        )
        .file(
            "/etc/regolith/i3/config",
            "include /usr/share/regolith/i3/config.d/*\n",
        )
        .file(
            PARTIAL,
            "set_from_resource $wm.program.compositor wm.program.compositor /usr/share/regolith-compositor/init\n\
             exec_always --no-startup-id regolith-compositor-stop-replaced; $wm.program.compositor\n",
        )
        .file(INIT, "#!/bin/bash\n")
        .file(SYSTEM_CONFIG, "backend = \"glx\";\nvsync = true;\n")
        .dir(HOME);
        t
    }

    fn log(t: &TempTree, path: &str, text: &str, secs: u64) {
        t.file(path, text);
        std::fs::File::options()
            .write(true)
            .open(t.path(path))
            .unwrap()
            .set_modified(SystemTime::UNIX_EPOCH + Duration::from_secs(secs))
            .unwrap();
    }

    fn context(t: &TempTree) -> Context {
        let mut cx = Context::new(RootFs::new(t.root()).unwrap());
        cx.home = Some(HOME.into());
        cx
    }

    fn proposals(t: &TempTree) -> Vec<Proposal> {
        GlxCompositor.fixes(&context(t)).unwrap()
    }

    /// Each finding's evidence as (path, line).
    fn places(p: &Proposal) -> Vec<(String, Option<u32>)> {
        p.finding
            .evidence
            .iter()
            .map(|e| (e.path.clone().unwrap_or_default(), e.line))
            .collect()
    }

    fn place(path: &str, line: Option<u32>) -> (String, Option<u32>) {
        (path.to_owned(), line)
    }

    /// The bytes `fix` would write, per file.
    fn planned(t: &TempTree) -> Vec<(String, Option<Vec<u8>>)> {
        let mut registry = Registry::new();
        registry.register(Box::new(GlxCompositor));
        let plan = doctor_core::fix::Plan::build(&context(t), &registry, &[]).unwrap();
        plan.changes(&plan.all())
            .unwrap()
            .into_iter()
            .map(|c| (c.path, c.after))
            .collect()
    }

    fn texts(commands: &[Vec<Word>]) -> Vec<Vec<&str>> {
        commands
            .iter()
            .map(|c| c.iter().map(|w| w.text.as_str()).collect())
            .collect()
    }

    #[test]
    fn commands_split_and_lose_their_quotes_as_sh_reads_them() {
        let commands = simple_commands(r#"a 'b;c' "d\"e\f" g\ h; i && j || k | l & m"#).unwrap();
        assert_eq!(
            texts(&commands),
            [
                vec!["a", "b;c", "d\"e\\f", "g h"],
                vec!["i"],
                vec!["j"],
                vec!["k"],
                vec!["l"],
                vec!["m"]
            ]
        );
        assert_eq!(
            texts(&simple_commands(r#"pi'c'"om" "x\$y" a\"b"#).unwrap()),
            [vec!["picom", "x$y", "a\"b"]]
        );
        assert_eq!(simple_commands("picom 'open"), None);
        assert_eq!(simple_commands("picom \"open"), None);
    }

    #[test]
    fn starts_are_init_with_the_glx_package_or_a_program_called_picom() {
        let line = "--no-startup-id regolith-compositor-stop-replaced; /usr/share/regolith-compositor/init";
        assert_eq!(starts(line, true), [Kind::Init]);
        assert_eq!(starts(line, false), []);
        assert_eq!(
            starts("A=1 _b=2 /opt/bin/pi\\com --backend glx & picom", true),
            [
                Kind::Direct(vec!["--backend".into(), "glx".into()]),
                Kind::Direct(vec![])
            ]
        );
        for line in [
            "echo picom",
            "\"/usr/bin/pi\\com\"",
            "picom-trans -o 50",
            "1A=b picom",
            "--no-startup-idpicom",
            "/usr/share/regolith-compositor/init/",
            "picom 'unclosed",
        ] {
            assert_eq!(starts(line, true), [], "{line}");
        }
        assert_eq!(
            starts("  --no-startup-id\tA='x y' \"picom\"", true),
            [Kind::Direct(vec![])]
        );
        assert_eq!(
            starts("env A='x y' /usr/bin/picom --backend glx", false),
            [Kind::Direct(vec!["--backend".into(), "glx".into()])]
        );
        assert!(starts("env A=1", false).is_empty());
    }

    #[test]
    fn command_line_options() {
        let args: Vec<String> = [
            "--config",
            "/a",
            "--backend=xrender",
            "--backend",
            "GLX",
            "--xrender-sync-fence",
            "--",
            "--config=/b",
        ]
        .map(str::to_owned)
        .to_vec();
        assert_eq!(
            Cli::parse(&args),
            Cli {
                config: Some("/a".into()),
                backend: Some("GLX".into()),
                fence: true
            }
        );
    }

    #[test]
    fn regolith_3_4_on_software_rendering_warns_and_creates_the_user_configuration() {
        let t = tree("1.4.0-1-1regolith-noble");
        log(&t, HOME_LOG, SOFTWARE_LOG, 1000);
        let found = proposals(&t);
        assert_eq!(found.len(), 1);
        let p = &found[0];
        assert_eq!(p.finding.id, GlxCompositor::ID);
        assert_eq!(p.finding.severity, Severity::Warning);
        assert_eq!(p.finding.sessions, [Session::I3]);
        assert_eq!(p.finding.fixes[0].class, FixClass::Guided);
        assert_eq!(
            places(p),
            [
                place(PARTIAL, Some(2)),
                place(SYSTEM_CONFIG, Some(1)),
                place(HOME_LOG, Some(4)),
                place("/var/lib/dpkg/status", Some(6)),
            ]
        );
        let package = &p.finding.evidence[3];
        assert_eq!(package.package.as_deref(), Some(PACKAGE));
        assert_eq!(package.note.as_deref(), Some("1.4.0-1-1regolith-noble"));
        assert_eq!(
            planned(&t),
            [(
                "/home/user/.config/regolith3/picom/config".to_owned(),
                Some(
                    b"@include \"/etc/regolith/picom/config\"\nbackend = \"xrender\";\nuse-damage = false;\n"
                        .to_vec()
                )
            )]
        );
        // The created file is what the init reads next: the start is fine.
        t.file(
            "/home/user/.config/regolith3/picom/config",
            "@include \"/etc/regolith/picom/config\"\nbackend = \"xrender\";\nuse-damage = false;\n",
        );
        assert!(proposals(&t).is_empty());
    }

    #[test]
    fn the_fallback_needs_1_4_1_and_exactly_true() {
        for version in [
            "1.4.1-1-1regolith-resolute",
            "1.4.1-1-1regolith+git20261209.032811.f31cc65-resolute",
        ] {
            let t = tree(version);
            log(&t, HOME_LOG, SOFTWARE_LOG, 1000);
            assert!(proposals(&t).is_empty(), "{version}");
            t.file(
                XRESOURCES,
                "regolith.compositor.picom.software_fallback: true\n",
            );
            assert!(proposals(&t).is_empty(), "{version}");
            for value in ["false", "True", "yes", "1"] {
                t.file(
                    XRESOURCES,
                    format!("! settings\nregolith.compositor.picom.software_fallback: {value}\n"),
                );
                let found = proposals(&t);
                assert_eq!(found.len(), 1, "{version} {value}");
                assert_eq!(found[0].finding.evidence[3], at(XRESOURCES, Some(2)));
            }
        }
        let t = tree("1.4.0-1-1regolith+git20261026.235533.a94bf2d-resolute");
        log(&t, HOME_LOG, SOFTWARE_LOG, 1000);
        assert_eq!(proposals(&t).len(), 1);
    }

    #[test]
    fn the_provider_must_be_on_the_system() {
        let t = tree("1.4.0-1-1regolith-noble");
        log(&t, HOME_LOG, SOFTWARE_LOG, 1000);
        t.file(
            "/var/lib/dpkg/status",
            status(Some(("install ok unpacked", "1.4.0-1-1regolith-noble"))),
        );
        assert_eq!(proposals(&t).len(), 1);
        for stanza in [
            status(Some((
                "deinstall ok config-files",
                "1.4.0-1-1regolith-noble",
            ))),
            status(None),
        ] {
            t.file("/var/lib/dpkg/status", stanza);
            assert!(proposals(&t).is_empty());
        }
    }

    #[test]
    fn nvidia_without_the_fence_appends_it_to_the_home_configuration() {
        let t = tree("1.4.1-1-1regolith-resolute");
        log(&t, HOME_LOG, NVIDIA_LOG, 1000);
        let own = "/home/user/.config/regolith3/picom/config";
        t.file(
            own,
            "backend = \"glx\";\nxrender-sync-fence = 1;\nvsync = true;",
        );
        let found = proposals(&t);
        assert_eq!(found.len(), 1);
        assert_eq!(
            places(&found[0]),
            [
                place(PARTIAL, Some(2)),
                place(own, Some(1)),
                place(HOME_LOG, Some(3)),
                place(own, Some(2)),
            ]
        );
        assert_eq!(
            planned(&t),
            [(
                own.to_owned(),
                Some(
                    b"backend = \"glx\";\nxrender-sync-fence = 1;\nvsync = true;\nxrender-sync-fence = true;\n"
                        .to_vec()
                )
            )]
        );
        t.file(own, "backend = \"glx\";\nxrender-sync-fence = TRUE;\n");
        assert!(proposals(&t).is_empty());
        // Inside a group the setting is another one.
        t.file(
            own,
            "backend = \"glx\";\nopts: { xrender-sync-fence = true; };\n",
        );
        assert_eq!(places(&proposals(&t)[0]).len(), 3);
    }

    #[test]
    fn the_newest_log_decides_without_looking_back() {
        let t = tree("1.4.0-1-1regolith-noble");
        log(&t, HOME_LOG, SOFTWARE_LOG, 1000);
        log(&t, "/var/log/Xorg.1.log", PRIME_LOG, 2000);
        log(&t, "/var/log/Xorg.0.log.old", SOFTWARE_LOG, 3000);
        log(&t, "/var/log/Xorg.x.log", SOFTWARE_LOG, 3000);
        assert!(proposals(&t).is_empty());
        // Equal times: the home's log wins.
        log(&t, HOME_LOG, SOFTWARE_LOG, 2000);
        assert_eq!(places(&proposals(&t)[0])[2], place(HOME_LOG, Some(4)));
        // A newest log that tells nothing leaves the decision to the
        // other rules, which find nothing here.
        log(
            &t,
            "/var/log/Xorg.2.log",
            "(II) Initializing extension GLX\n",
            5000,
        );
        assert!(proposals(&t).is_empty());
    }

    #[test]
    fn without_a_log_the_driver_rule_then_the_drm_devices() {
        let t = tree("1.4.0-1-1regolith-noble");
        t.file(
            "/proc/modules",
            "nvidia_drm 1 0 - Live\nnvidia 2 1 nvidia_drm, Live\n",
        );
        let found = proposals(&t);
        assert_eq!(places(&found[0])[2], place("/proc/modules", Some(2)));
        assert!(found[0].finding.message.contains("NVIDIA"));
        t.file("/proc/modules", "qxl 1 0 - Live\n")
            .dir("/sys/class/drm/card0")
            .dir("/sys/class/drm/card0-Virtual-1")
            .file("/sys/class/drm/version", "");
        let found = proposals(&t);
        assert_eq!(found[0].finding.severity, Severity::Warning);
        assert_eq!(places(&found[0])[2], place(DRM, None));
        t.link("/sys/class/drm/renderD128", "../../devices/x/renderD128");
        assert!(proposals(&t).is_empty());
        // An unknown renderer in a virtual machine is information.
        t.file("/sys/class/dmi/id/sys_vendor", "QEMU\n")
            .file("/sys/class/dmi/id/product_version", "Hyper-V UEFI\n");
        let found = proposals(&t);
        assert_eq!(found[0].finding.severity, Severity::Info);
        assert!(found[0].finding.message.contains("QEMU"));
        assert_eq!(
            places(&found[0])[2],
            place("/sys/class/dmi/id/sys_vendor", None)
        );
        assert_eq!(places(&found[0])[3].0, "/var/lib/dpkg/status");
        t.file("/sys/class/dmi/id/product_name", "VirtualBox\n");
        assert!(proposals(&t)[0].finding.message.contains("VirtualBox"));
    }

    #[test]
    fn a_direct_start_with_a_command_line_backend_is_left_to_the_user() {
        let t = tree("1.4.1-1-1regolith-resolute");
        log(&t, HOME_LOG, SOFTWARE_LOG, 1000);
        t.file(XRESOURCES, "wm.program.compositor: picom --backend glx\n");
        let found = proposals(&t);
        assert_eq!(found.len(), 1);
        assert_eq!(
            places(&found[0]),
            [place(PARTIAL, Some(2)), place(HOME_LOG, Some(4))]
        );
        assert_eq!(found[0].repair, Repair::None);
        let message = &found[0].finding.message;
        assert!(message.contains("--backend glx"), "{message}");
        assert!(message.contains("`backend = \"xrender\";` and `use-damage = false;`"));
        t.file(
            XRESOURCES,
            "wm.program.compositor: picom --backend=xrender\n",
        );
        assert!(proposals(&t).is_empty());
        // A --config file in the home is appended to.
        t.file(
            XRESOURCES,
            "wm.program.compositor: picom --config /home/user/p.conf\n",
        )
        .file("/home/user/p.conf", "backend = \"glx\";\n");
        let found = proposals(&t);
        assert_eq!(places(&found[0])[1], place("/home/user/p.conf", Some(1)));
        assert_eq!(places(&found[0]).len(), 3);
        assert!(matches!(found[0].repair, Repair::Edits(_)));
    }

    #[test]
    fn a_configuration_picom_cannot_read_stops_the_start() {
        let t = tree("1.4.0-1-1regolith-noble");
        log(&t, HOME_LOG, SOFTWARE_LOG, 1000);
        for text in [
            "backend = \"glx\";\nvsync = yes;\n",
            "backend = \"glx\";\n@include \"missing.conf\"\n",
            "backend = \"glx\"; }\n",
        ] {
            t.file(SYSTEM_CONFIG, text);
            assert!(proposals(&t).is_empty(), "{text}");
        }
        t.file(SYSTEM_CONFIG, "Backend = \"glx\";\n");
        assert!(proposals(&t).is_empty());
        t.file(SYSTEM_CONFIG, "backend = \"GL\" \"X\";\n");
        assert_eq!(proposals(&t).len(), 1);
    }

    #[test]
    fn rpm_systems_and_a_missing_i3_session_are_left_out() {
        let t = tree("1.4.0-1-1regolith-noble");
        log(&t, HOME_LOG, SOFTWARE_LOG, 1000);
        t.file("/etc/os-release", "ID=fedora\nVERSION_ID=44\n");
        assert!(proposals(&t).is_empty());
        let t = tree("1.4.0-1-1regolith-noble");
        log(&t, HOME_LOG, SOFTWARE_LOG, 1000);
        t.file(
            "/var/lib/dpkg/status",
            format!(
                "Package: {PACKAGE}\nStatus: install ok installed\nArchitecture: all\nVersion: 1.4.0-1-1regolith-noble\n"
            ),
        );
        assert!(proposals(&t).is_empty());
    }

    #[test]
    fn an_installed_provider_without_its_init_cannot_start_picom() {
        let t = tree("1.4.0-1-1regolith-noble");
        log(&t, HOME_LOG, SOFTWARE_LOG, 1000);
        assert_eq!(proposals(&t).len(), 1);
        std::fs::remove_file(t.path(INIT)).unwrap();
        assert!(proposals(&t).is_empty());
    }

    #[test]
    fn manual_repairs_name_the_direct_config_and_invocation() {
        let t = tree("1.4.0-1-1regolith-noble");
        t.file(SYSTEM_CONFIG, "backend = \"glx\";\n").file(
            PARTIAL,
            "exec picom --config=/etc/regolith/picom/config; \
                 picom --config=/etc/regolith/picom/config --backend glx\n",
        );
        log(&t, HOME_LOG, NVIDIA_LOG, 1000);
        let found = proposals(&t);
        assert_eq!(found.len(), 2);
        assert!(found.iter().all(|p| p.repair == Repair::None));
        assert!(found[0].finding.message.contains(SYSTEM_CONFIG));
        assert!(found[1].finding.message.contains("--xrender-sync-fence"));
        assert!(found[1].finding.message.contains(SYSTEM_CONFIG));
    }

    #[test]
    fn multiple_direct_starts_in_a_vm_reuse_the_renderer_and_dmi_result() {
        let t = tree("1.4.1");
        t.file("/sys/class/dmi/id/product_name", "QEMU\n")
            .file(PARTIAL, "exec picom --backend glx; picom --backend glx\n")
            .dir("/var/log/Xorg.1.log")
            .link("/var/log/Xorg.2.log", "missing");
        let cx = Context::new(RootFs::new(t.root()).unwrap());
        let found = GlxCompositor.fixes(&cx).unwrap();
        assert_eq!(found.len(), 2);
        for proposal in found {
            assert_eq!(proposal.finding.severity, Severity::Info);
            assert!(proposal.finding.message.contains("QEMU"));
            assert!(proposal.finding.message.contains("~/.config/picom.conf"));
        }
    }
}
