//! NVIDIA findings for the installed Regolith sessions.

use doctor_core::registry::CheckRun;
use doctor_core::session::join;
use doctor_core::wm::xwayland::Mode;
use doctor_core::{
    Area, Check, CheckError, CheckId, CheckInfo, Context, Evidence, FileKind, Finding, FixClass,
    FsError, Judged, Severity,
};

use crate::power::units::links_to_null;

use super::input_methods::sway_resources;
use super::nvidia::{self, Distro, Nvidia, Rule, SWAY_BIN, SwayBinary, XWAYLAND_BIN};
use super::services::units::{SYSTEM_DIR, system_dependencies};
use super::{BOTH, SWAY, World, at, finding, ses, xwayland};

macro_rules! checks {
    ($($name:ident = $area:ident $number:literal, $sessions:ident, $class:ident, $title:literal, $judge:ident;)*) => {
        $(
            pub(super) struct $name;

            impl Check for $name {
                fn info(&self) -> CheckInfo {
                    CheckInfo {
                        id: CheckId::new(Area::$area, $number),
                        title: $title,
                        sessions: $sessions,
                        fix_class: FixClass::$class,
                    }
                }

                fn run(&self, cx: &Context) -> Result<Vec<Finding>, CheckError> {
                    Ok(self.judge_in(cx, &mut CheckRun::default())?.findings)
                }

                fn judge_in(&self, cx: &Context, run: &mut CheckRun) -> Result<Judged, CheckError> {
                    let model = run.model(|| Ok(Graphics::new(World::read(cx)?)))?;
                    let info = self.info();
                    let findings = if model.world.models.iter().any(|m| info.sessions.contains(&m.spec.session)) {
                        $judge(info.id, model)?.into_iter().collect()
                    } else {
                        Vec::new()
                    };
                    Ok(Judged { findings, unjudged: Vec::new() })
                }
            }
        )*

    };
}

pub(super) fn checks() -> Vec<Box<dyn Check>> {
    vec![
        Box::new(NvidiaModeset),
        Box::new(NvidiaBuffers),
        Box::new(NvidiaSuspend),
        Box::new(NvidiaExplicitSync),
    ]
}

checks! {
    NvidiaSway = Ses 3, SWAY, Guided, "Proprietary NVIDIA driver with the sway session", refusal;
    NvidiaModeset = Gpu 1, SWAY, ReportOnly, "NVIDIA modesetting is switched off", modeset;
    NvidiaBuffers = Gpu 2, SWAY, ReportOnly, "NVIDIA buffer support is missing", buffers;
    NvidiaSuspend = Gpu 3, BOTH, ReportOnly, "NVIDIA video memory preservation needs suspend services", suspend;
    NvidiaExplicitSync = Gpu 4, SWAY, ReportOnly, "X11 programs in sway lack explicit synchronisation", explicit_sync;
}

struct Graphics {
    world: World,
    driver: Option<Nvidia>,
    modules: Option<Option<String>>,
    loaded: Option<Option<Evidence>>,
    sway: Option<SwayBinary>,
}

impl Graphics {
    fn new(world: World) -> Self {
        Self {
            world,
            driver: None,
            modules: None,
            loaded: None,
            sway: None,
        }
    }

    fn driver(&mut self) -> Result<&Nvidia, CheckError> {
        if self.driver.is_none() {
            let live = self.world.inputs.fs.exists(nvidia::MODULES)?;
            let loaded = live && self.loaded()?.is_some();
            self.driver = Some(Nvidia::read(&self.world.inputs, live, loaded)?);
        }
        Ok(self.driver.as_ref().expect("NVIDIA model was loaded"))
    }

    fn modules(&mut self) -> Result<Option<&str>, FsError> {
        if self.modules.is_none() {
            self.modules = Some(self.world.inputs.fs.read_to_string(nvidia::MODULES)?);
        }
        Ok(self.modules.as_ref().and_then(|modules| modules.as_deref()))
    }

    fn loaded(&mut self) -> Result<Option<&Evidence>, CheckError> {
        if self.loaded.is_none() {
            let fs = self.world.inputs.fs.clone();
            self.loaded = Some(ses::nvidia_loaded_from(&fs, || self.modules())?);
        }
        Ok(self.loaded.as_ref().and_then(|loaded| loaded.as_ref()))
    }

    fn sway(&mut self) -> Result<&SwayBinary, CheckError> {
        if self.sway.is_none() {
            self.sway = Some(SwayBinary::read(&self.world.inputs.fs)?);
        }
        Ok(self.sway.as_ref().expect("sway binary was read"))
    }
}

fn refusal(id: CheckId, model: &mut Graphics) -> Result<Option<Finding>, CheckError> {
    const UNSUPPORTED_GPU: &str = "regolith.sway.unsupported_gpu";
    let Some(xresources) = model.world.inputs.in_home(".config/regolith3/Xresources") else {
        return Ok(None);
    };
    let rule = model.sway()?.rule;
    let fs = model.world.inputs.fs.clone();
    let (message, mut evidence) = match rule {
        Rule::Old => {
            let found = if fs.exists(nvidia::MODULES)? {
                model.modules()?.and_then(nvidia::old_refusal)
            } else {
                model
                    .driver()?
                    .selected
                    .clone()
                    .map(|source| ("the proprietary NVIDIA driver", source))
            };
            let Some((name, source)) = found else {
                return Ok(None);
            };
            (
                format!(
                    "The installed sway refuses to start with {name} without --unsupported-gpu."
                ),
                vec![
                    source,
                    Evidence::file(SWAY_BIN)
                        .with_note("The installed sway checks the procfs module list"),
                ],
            )
        }
        Rule::Drm => {
            let mut sources = Vec::new();
            let modeset = model
                .driver()?
                .modeset
                .as_ref()
                .filter(|value| value.number == 1);
            let kms = modeset.is_some();
            sources.extend(modeset.map(|value| value.evidence.clone()));
            let evdi = nvidia::evdi(model.modules()?, &fs)?;
            let name = match (kms, evdi.is_some()) {
                (true, true) => "the NVIDIA nvidia-drm and DisplayLink evdi drivers",
                (true, false) => "the NVIDIA nvidia-drm driver",
                (false, true) => "the DisplayLink evdi driver",
                (false, false) => return Ok(None),
            };
            sources.extend(evdi);
            sources.push(
                Evidence::file(SWAY_BIN)
                    .with_note("The installed sway checks the DRM drivers of modesetting devices"),
            );
            (
                format!(
                    "The installed sway refuses to start with {name} without --unsupported-gpu."
                ),
                sources,
            )
        }
        Rule::Fallback => {
            let Some(source) = model.loaded()?.cloned() else {
                return Ok(None);
            };
            (
                "The proprietary NVIDIA driver is loaded, and sway refuses to start on it without --unsupported-gpu".to_owned(),
                vec![source],
            )
        }
    };
    let resources = sway_resources(&model.world);
    if let Some(entry) = resources.lookup(UNSUPPORTED_GPU.as_bytes()) {
        let def = &entry.definition;
        if def.value.trim_ascii().eq_ignore_ascii_case(b"true") {
            return Ok(None);
        }
        let value = String::from_utf8_lossy(&def.value);
        evidence.push(
            at(&def.path, Some(def.line))
                .with_note(format!("{UNSUPPORTED_GPU} resolves to {value:?}")),
        );
    }
    Ok(Some(finding(
        id,
        Severity::Warning,
        SWAY,
        message,
        evidence,
        FixClass::Guided,
        format!("Add the line `{UNSUPPORTED_GPU}: true` to {xresources}."),
    )))
}

fn modeset(id: CheckId, model: &mut Graphics) -> Result<Option<Finding>, CheckError> {
    let Some(value) = model
        .driver()?
        .modeset
        .as_ref()
        .filter(|value| value.number == 0)
    else {
        return Ok(None);
    };
    let evidence = vec![value.evidence.clone()];
    let drivers = nvidia::card_drivers(&model.world.inputs.fs)?;
    let (severity, situation) = if drivers.iter().flatten().any(|name| name != "nvidia") {
        (
            Severity::Info,
            "sway starts on the other GPU alone and the NVIDIA card does no work in the session.",
        )
    } else if !drivers.is_empty() && drivers.iter().all(Option::is_some) {
        (
            Severity::Error,
            "sway finds no modesetting device and exits during startup.",
        )
    } else {
        (
            Severity::Warning,
            "the available files do not tell which GPU sway can use.",
        )
    };
    Ok(Some(finding(
        id,
        severity,
        SWAY,
        format!(
            "NVIDIA modesetting is switched off, so {situation} The X11 session is unaffected."
        ),
        evidence,
        FixClass::ReportOnly,
        "Ask the administrator to review the nvidia-drm modeset option.",
    )))
}

const GBM: &[&str] = &[
    "/usr/lib/x86_64-linux-gnu/gbm/nvidia-drm_gbm.so",
    "/usr/lib/aarch64-linux-gnu/gbm/nvidia-drm_gbm.so",
    "/usr/lib64/gbm/nvidia-drm_gbm.so",
];
const WAYLAND_EGL: &[&str] = &[
    "/usr/share/egl/egl_external_platform.d/10_nvidia_wayland.json",
    "/usr/share/egl/egl_external_platform.d/09_nvidia_wayland2.json",
];

fn buffers(id: CheckId, model: &mut Graphics) -> Result<Option<Finding>, CheckError> {
    let driver = model.driver()?;
    let Some(series) = driver.series.clone() else {
        return Ok(None);
    };
    let distro = driver.distro;
    let fs = &model.world.inputs.fs;
    let mut evidence = vec![series.evidence];
    let has_file = |paths: &[&str]| -> Result<bool, CheckError> {
        for path in paths {
            if fs.kind(path)? == FileKind::File {
                return Ok(true);
            }
        }
        Ok(false)
    };
    let (severity, problem, fix) = if series.number < 495 {
        (
            Severity::Error,
            format!(
                "NVIDIA driver series {} has no GBM support, so sway cannot allocate buffers and cannot start.",
                series.number
            ),
            "Ask the administrator about a driver with NVIDIA GBM support.".to_owned(),
        )
    } else if !has_file(GBM)? {
        let ubuntu = format!("libnvidia-extra-{}", series.number);
        let packages = match distro {
            Distro::Ubuntu => ubuntu,
            Distro::Debian => "libnvidia-allocator1".into(),
            Distro::Fedora => "xorg-x11-drv-nvidia-libs".into(),
            Distro::Unknown => {
                format!("{ubuntu}, libnvidia-allocator1 or xorg-x11-drv-nvidia-libs")
            }
        };
        evidence.extend(
            GBM.iter()
                .map(|path| Evidence::file(*path).with_note("NVIDIA GBM backend is missing")),
        );
        (
            Severity::Error,
            format!(
                "The NVIDIA GBM backend nvidia-drm_gbm.so is missing ({packages}), so sway cannot allocate buffers and cannot start."
            ),
            format!("Ask the administrator to check {packages}."),
        )
    } else if !has_file(WAYLAND_EGL)? {
        let packages = match distro {
            Distro::Ubuntu | Distro::Debian => "libnvidia-egl-wayland1",
            Distro::Fedora => "egl-wayland",
            Distro::Unknown => "libnvidia-egl-wayland1 or egl-wayland",
        };
        evidence.extend(
            WAYLAND_EGL.iter().map(|path| {
                Evidence::file(*path).with_note("NVIDIA Wayland EGL platform is missing")
            }),
        );
        (
            Severity::Warning,
            format!(
                "The NVIDIA Wayland EGL platform is missing ({packages}), so Wayland-native EGL programs lose NVIDIA acceleration in sway."
            ),
            format!("Ask the administrator to check {packages}."),
        )
    } else {
        return Ok(None);
    };
    Ok(Some(finding(
        id,
        severity,
        SWAY,
        format!("{problem} The X11 session is unaffected."),
        evidence,
        FixClass::ReportOnly,
        fix,
    )))
}

fn suspend(id: CheckId, model: &mut Graphics) -> Result<Option<Finding>, CheckError> {
    let driver = model.driver()?;
    let Some(preserve) = driver.preserve.as_ref().filter(|value| value.number == 1) else {
        return Ok(None);
    };
    if !driver
        .notifiers
        .as_ref()
        .is_some_and(|value| value.number == 0)
    {
        return Ok(None);
    }
    let mut evidence = vec![preserve.evidence.clone()];
    let mut unavailable = Vec::new();
    let fs = &model.world.inputs.fs;
    for unit in [
        "nvidia-suspend.service",
        "nvidia-resume.service",
        "nvidia-hibernate.service",
    ] {
        let path = join(SYSTEM_DIR, unit);
        if links_to_null(fs, &path)? {
            evidence.push(Evidence::file(path).with_note("Service is masked"));
            unavailable.push(format!("{unit} (masked)"));
        } else if system_dependencies(fs, unit, None, &[".wants", ".requires"])?.is_none() {
            evidence.push(Evidence::file(path).with_note("No enablement link for this service"));
            unavailable.push(format!("{unit} (not enabled)"));
        }
    }
    if unavailable.is_empty() {
        return Ok(None);
    }
    let sessions: Vec<_> = model.world.models.iter().map(|m| m.spec.session).collect();
    Ok(Some(finding(
        id,
        Severity::Warning,
        &sessions,
        format!(
            "NVIDIA is configured to preserve video memory, but its power-management services are unavailable: {}.",
            unavailable.join(", ")
        ),
        evidence,
        FixClass::ReportOnly,
        "Ask the administrator to review the listed services and the NVIDIA suspend options.",
    )))
}

fn explicit_sync(id: CheckId, model: &mut Graphics) -> Result<Option<Finding>, CheckError> {
    if !model
        .driver()?
        .series
        .as_ref()
        .is_some_and(|series| series.number >= 555)
    {
        return Ok(None);
    }
    let Some(x_sync) = nvidia::xwayland_sync(&model.world.inputs.fs)? else {
        return Ok(None);
    };
    if xwayland::effective(&model.world).mode == Mode::Disabled {
        return Ok(None);
    }
    let mut evidence = Vec::new();
    if !model.sway()?.sync {
        evidence
            .push(Evidence::file(SWAY_BIN).with_note("sway lacks the explicit-sync import marker"));
    }
    if !x_sync {
        evidence.push(
            Evidence::file(XWAYLAND_BIN)
                .with_note("Xwayland lacks the explicit-sync protocol marker"),
        );
    }
    if evidence.is_empty() {
        return Ok(None);
    }
    Ok(Some(finding(
        id,
        Severity::Info,
        SWAY,
        "X11 programs in sway can tear or flicker because explicit synchronisation is unavailable end to end. The X11 session is unaffected.".to_owned(),
        evidence,
        FixClass::ReportOnly,
        "Ask the administrator to review explicit-sync support in the installed sway and Xwayland builds.",
    )))
}
