//! The inputs shared by the checks for ilia's bound and listed pages.

mod files;
mod pages;
pub(super) use units::PACKAGED_SYSTEM_DIRS;
mod units;

use std::cell::{OnceCell, RefCell};
use std::collections::BTreeMap;

use doctor_core::fix::Proposal;
use doctor_core::registry::CheckRun;
use doctor_core::report::Skipped;
use doctor_core::session::{SessionModel, apps, env, join};
use doctor_core::wm;
use doctor_core::{
    Area, Check, CheckError, CheckId, CheckInfo, Context, Evidence, FileKind, Finding, FixClass,
    FsError, Judged, RootFs, Session, Severity,
};

use crate::pkg::features::bound_ilia_pages;

use super::{BOTH, World, at, glx};

const ILIA: &str = "/usr/bin/ilia";
const MODULES: [&str; 3] = [
    "/usr/lib/x86_64-linux-gnu/ilia/ilia-ui.so",
    "/usr/lib/aarch64-linux-gnu/ilia/ilia-ui.so",
    "/usr/lib64/ilia/ilia-ui.so",
];

#[derive(Clone, Copy)]
enum Marker {
    Gpu,
    Pages,
    Panels,
}

impl Marker {
    const ALL: [(Self, &'static [u8]); 3] = [
        (Self::Gpu, b"net.hadess.SwitcherooControl"),
        (Self::Pages, b"Ilia Page"),
        (Self::Panels, b"org.freedesktop.UPower.PowerProfiles"),
    ];
}

struct Markers([Option<&'static str>; 3]);

impl Markers {
    fn read(fs: &RootFs) -> Result<Self, FsError> {
        let mut markers = Self([None; 3]);
        markers.scan(fs, ILIA)?;
        for module in MODULES {
            if fs.kind(module)? == FileKind::File {
                markers.scan(fs, module)?;
                break;
            }
        }
        Ok(markers)
    }

    fn scan(&mut self, fs: &RootFs, path: &'static str) -> Result<(), FsError> {
        if let Some(bytes) = fs.read(path)? {
            for (marker, needle) in Marker::ALL {
                let found = &mut self.0[marker as usize];
                if found.is_none() && bytes.windows(needle.len()).any(|window| window == needle) {
                    *found = Some(path);
                }
            }
        }
        Ok(())
    }

    fn path(&self, marker: Marker) -> Option<&'static str> {
        self.0[marker as usize]
    }
}

type BoundPages = BTreeMap<String, Vec<Evidence>>;

struct Model {
    world: World,
    markers: OnceCell<Result<Markers, FsError>>,
    bindings: OnceCell<BTreeMap<Session, BoundPages>>,
    units: RefCell<BTreeMap<&'static str, units::SystemUnit>>,
}

impl Model {
    fn read(cx: &Context) -> Result<Option<Self>, CheckError> {
        if cx.fs.kind(ILIA)? != FileKind::File {
            return Ok(None);
        }
        let mut cx = cx.clone();
        if let Some(home) = &cx.home {
            if cx.fs.kind(home)? != FileKind::Dir {
                cx.home = None;
            }
        }
        Ok(Some(Self {
            world: World::read(&cx)?,
            markers: OnceCell::new(),
            bindings: OnceCell::new(),
            units: RefCell::new(BTreeMap::new()),
        }))
    }

    fn fs(&self) -> &RootFs {
        &self.world.inputs.fs
    }

    fn sessions(&self) -> impl Iterator<Item = &SessionModel> {
        self.world
            .models
            .iter()
            .filter(|model| model.builtin.is_none())
    }

    fn markers(&self) -> Result<&Markers, CheckError> {
        self.markers
            .get_or_init(|| Markers::read(self.fs()))
            .as_ref()
            .map_err(|error| CheckError::Other(error.to_string()))
    }

    fn bound(&self, session: Session) -> &BoundPages {
        &self.bindings.get_or_init(|| {
            let inputs = &self.world.inputs;
            let wm = wm::World::from_packages(&inputs.fs, inputs.home.as_deref(), &inputs.packages);
            self.sessions()
                .map(|model| {
                    let session = model.spec.session;
                    let config = wm.config(&inputs.fs, session);
                    let mut bindings = BoundPages::new();
                    for (page, evidence) in bound_ilia_pages(&config) {
                        extend_evidence(bindings.entry(page).or_default(), evidence);
                    }
                    (session, bindings)
                })
                .collect()
        })[&session]
    }

    fn system_unit(
        &self,
        name: &'static str,
        alias: Option<&str>,
    ) -> Result<units::SystemUnit, FsError> {
        if let Some(unit) = self.units.borrow().get(name) {
            return Ok(unit.clone());
        }
        let unit = units::SystemUnit::read(self.fs(), name, alias)?;
        self.units.borrow_mut().insert(name, unit.clone());
        Ok(unit)
    }

    fn cards(&self) -> Result<Vec<String>, FsError> {
        Ok(self
            .fs()
            .read_dir(glx::DRM)?
            .into_iter()
            .filter(|name| glx::numbered_drm_entry(name, "card"))
            .map(|name| format!("{}/{name}", glx::DRM))
            .collect())
    }
}

fn extend_evidence(target: &mut Vec<Evidence>, entries: impl IntoIterator<Item = Evidence>) {
    for entry in entries {
        if !target.contains(&entry) {
            target.push(entry);
        }
    }
}

fn config_home(home: Option<&str>, session: &SessionModel, scope: env::Scope) -> Option<String> {
    let home = home?;
    match session
        .env
        .scope(scope)
        .get("XDG_CONFIG_HOME")
        .map(|var| &var.value)
    {
        Some(env::Value::Unknown) => None,
        Some(env::Value::Set(path)) if path.starts_with('/') => Some(path.clone()),
        _ => Some(join(home, ".config")),
    }
}

const FILES: CheckId = CheckId::new(Area::Lnch, 6);
const PANELS: CheckId = CheckId::new(Area::Lnch, 7);
const PAGES: CheckId = CheckId::new(Area::Lnch, 8);
const GPU: CheckId = CheckId::new(Area::Lnch, 9);

/// Returns the Bluetooth unit problem unless LNCH-007 owns it for a bound panel.
pub(super) fn bluetooth_service_problem(world: &World) -> Result<Option<Evidence>, CheckError> {
    let name = units::BLUETOOTH;
    let alias = Some(units::BLUEZ_ALIAS);
    let Some(model) = Model::read(&world.cx)? else {
        return Ok(units::SystemUnit::read(&world.inputs.fs, name, alias)?.problem());
    };
    let problem = model.system_unit(name, alias)?.problem();
    if problem.is_some()
        && model.markers()?.path(Marker::Panels).is_some()
        && model
            .sessions()
            .any(|session| model.bound(session.spec.session).contains_key("bluetooth"))
    {
        return Ok(None);
    }
    Ok(problem)
}

struct LauncherCheck(CheckInfo);

impl Check for LauncherCheck {
    fn info(&self) -> CheckInfo {
        self.0
    }

    fn run(&self, cx: &Context) -> Result<Vec<Finding>, CheckError> {
        Ok(self.judge(cx)?.findings)
    }

    fn judge(&self, cx: &Context) -> Result<Judged, CheckError> {
        self.judge_in(cx, &mut CheckRun::default())
    }

    fn judge_in(&self, cx: &Context, run: &mut CheckRun) -> Result<Judged, CheckError> {
        let Some(model) = run.model(|| Model::read(cx))?.as_ref() else {
            return Ok(Judged::default());
        };
        let unjudged = model
            .world
            .models
            .iter()
            .filter(|session| session.builtin.is_some())
            .map(|session| (session.spec.session, Skipped::NEEDS_32_SESSION))
            .collect();
        let findings = if model.sessions().next().is_none() {
            Vec::new()
        } else {
            match self.0.id {
                FILES => files::proposals(model)?
                    .into_iter()
                    .map(|p| p.finding)
                    .collect(),
                PANELS => units::panels(model)?,
                PAGES => pages::findings(model)?,
                GPU => discrete_gpu(model)?,
                _ => unreachable!("launcher check"),
            }
        };
        Ok(Judged { findings, unjudged })
    }

    fn has_file_fixes(&self) -> bool {
        self.0.id == FILES
    }

    fn fixes(&self, cx: &Context) -> Result<Vec<Proposal>, CheckError> {
        if self.0.id == FILES {
            return match Model::read(cx)? {
                Some(model) => files::proposals(&model),
                None => Ok(Vec::new()),
            };
        }
        Ok(self.run(cx)?.into_iter().map(Proposal::manual).collect())
    }
}

pub(super) fn checks() -> impl Iterator<Item = Box<dyn Check>> {
    [
        (
            FILES,
            "The bound ilia Files page has nothing to search",
            FixClass::Guided,
        ),
        (
            PANELS,
            "A bound ilia quick panel cannot show anything",
            FixClass::ReportOnly,
        ),
        (
            PAGES,
            "ilia skips or hides a user-defined page",
            FixClass::ReportOnly,
        ),
        (
            GPU,
            "GPU-preferring launcher entries cannot request a discrete GPU",
            FixClass::ReportOnly,
        ),
    ]
    .into_iter()
    .map(|(id, title, fix_class)| {
        Box::new(LauncherCheck(CheckInfo {
            id,
            title,
            sessions: BOTH,
            fix_class,
        })) as Box<dyn Check>
    })
}

fn discrete_gpu(model: &Model) -> Result<Vec<Finding>, CheckError> {
    let Some(marker) = model.markers()?.path(Marker::Gpu) else {
        return Ok(Vec::new());
    };
    let cards = model.cards()?;
    if cards.len() < 2 {
        return Ok(Vec::new());
    }
    let mut findings = Vec::new();
    for session in model.sessions() {
        let mut evidence = Vec::new();
        let mut affected = Vec::new();
        for app in apps::evaluate(&model.world.inputs, session)? {
            if app.verdict != apps::Verdict::Listed {
                continue;
            }
            let mut entries = ["PrefersNonDefaultGPU", "X-KDE-RunOnDiscreteGpu"]
                .into_iter()
                .filter(|key| app.entry.flag(key))
                .map(|key| {
                    at(
                        &app.entry.path,
                        app.entry.keys.get(key).map(|entry| entry.line),
                    )
                    .with_note(format!("{key} is true"))
                })
                .peekable();
            if entries.peek().is_some() {
                affected.push(app.id);
                evidence.extend(entries);
            }
        }
        if affected.is_empty() {
            continue;
        }
        let unit = model.system_unit("switcheroo-control.service", None)?;
        if let Some(problem) = unit.problem() {
            evidence.push(problem);
            evidence.push(Evidence::file(marker).with_note("ilia supports discrete GPU launch"));
            evidence.extend(cards.iter().map(Evidence::file));
            findings.push(super::finding(
                GPU,
                Severity::Info,
                &[session.spec.session],
                format!(
                    "switcheroo-control.service is unavailable for {}",
                    affected.join(", ")
                ),
                evidence,
                FixClass::ReportOnly,
                "Install and enable switcheroo-control.service.",
            ));
        }
    }
    Ok(findings)
}

#[cfg(test)]
mod tests {
    use super::super::fixture::{self, regolith};
    use super::*;
    use doctor_core::gvariant::{Type, Value};
    use doctor_core::testutil::{Rpm, TempTree, gvdb, rpm_database, variant};

    const HOME: &str = "/home/user";
    const I3_USER: &str = "/home/user/.config/regolith3/i3/config";
    const SWAY_USER: &str = "/home/user/.config/regolith3/sway/config";
    const INDEXER: &str = "org.freedesktop.Tracker3.Miner.Files";
    const INDEXER_SERVICE: &str =
        "/usr/share/dbus-1/services/org.freedesktop.Tracker3.Miner.Files.service";
    const SCHEMAS: &str = "/usr/share/glib-2.0/schemas";
    const USER_DB: &str = "/home/user/.config/dconf/user";
    const RECURSIVE: &str = "/org/freedesktop/Tracker3/Miner/Files/index-recursive-directories";
    const SINGLE: &str = "/org/freedesktop/Tracker3/Miner/Files/index-single-directories";

    const INDEXER_SCHEMAS: &str = r#"<schemalist>
  <schema id="org.freedesktop.Tracker3.Miner.Files" path="/org/freedesktop/Tracker3/Miner/Files/">
    <key name="index-recursive-directories" type="as"><default>[]</default></key>
    <key name="index-single-directories" type="as"><default>[]</default></key>
  </schema>
</schemalist>
"#;

    /// ilia with no page markers, both sessions, and an empty home.
    fn fresh() -> TempTree {
        let tree = regolith("");
        tree.file(ILIA, "ilia\n");
        tree
    }

    fn bind(tree: &TempTree, i3: &str, sway: &str) {
        tree.file(I3_USER, i3).file(SWAY_USER, sway);
    }

    fn check(id: CheckId) -> Box<dyn Check> {
        checks().find(|c| c.info().id == id).unwrap()
    }

    fn run(tree: &TempTree, id: CheckId) -> Vec<Finding> {
        fixture::run(&*check(id), tree)
    }

    fn judged(tree: &TempTree, id: CheckId) -> Judged {
        check(id).judge(&fixture::context(tree)).unwrap()
    }

    fn strings(entries: &[&str]) -> Value {
        Value::Array(
            Type::parse("as").unwrap(),
            entries.iter().map(|e| Value::String((*e).into())).collect(),
        )
    }

    /// The indexer schema with user values for its two directory keys.
    fn index_values(tree: &TempTree, recursive: &[&str], single: &[&str]) {
        tree.file(&format!("{SCHEMAS}/gschemas.compiled"), "")
            .file(&format!("{SCHEMAS}/indexer.gschema.xml"), INDEXER_SCHEMAS);
        let values = [
            (RECURSIVE, variant(&strings(recursive))),
            (SINGLE, variant(&strings(single))),
        ];
        tree.file(USER_DB, gvdb(&values, &[]));
    }

    fn tracker_service(tree: &TempTree, body: &str) {
        tree.file(
            INDEXER_SERVICE,
            format!("[D-BUS Service]\nName={INDEXER}\n{body}"),
        );
    }

    fn unit(tree: &TempTree, name: &str, exec: &str) {
        tree.file(
            &format!("/usr/lib/systemd/user/{name}"),
            format!("[Unit]\nDescription={name}\n\n[Service]\nExecStart={exec}\n"),
        );
    }

    fn program(tree: &TempTree, path: &str) {
        use std::os::unix::fs::PermissionsExt;
        tree.file(path, "#!/bin/sh\nexit 0\n");
        std::fs::set_permissions(tree.path(path), std::fs::Permissions::from_mode(0o755)).unwrap();
    }

    #[test]
    fn checks_stay_silent_without_ilia() {
        let tree = regolith("");
        bind(
            &tree,
            "bindsym Mod4+d exec ilia -p tracker\n",
            "bindsym Mod4+d exec ilia -p tracker\n",
        );
        for id in [FILES, PANELS, PAGES, GPU] {
            let judged = judged(&tree, id);
            assert!(judged.findings.is_empty());
            assert!(judged.unjudged.is_empty());
            assert!(fixture::fixes(&*check(id), &tree).is_empty());
        }
    }

    #[test]
    fn builtin_sessions_are_skipped_when_ilia_is_present() {
        use super::super::fixture::builtin;

        let tree = builtin("0.9.6-1regolith-jammy");
        tree.file(ILIA, "ilia\n");
        let expected = [
            (Session::I3, Skipped::NEEDS_32_SESSION),
            (Session::Sway, Skipped::NEEDS_32_SESSION),
        ];
        for id in [FILES, PANELS, PAGES, GPU] {
            let judged = judged(&tree, id);
            assert_eq!(judged.unjudged, expected);
            assert!(judged.findings.is_empty());
            assert!(fixture::fixes(&*check(id), &tree).is_empty());
        }
    }

    #[test]
    fn a_home_that_is_not_a_directory_is_dropped() {
        let tree = fresh();
        tree.file(
            "/etc/regolith/i3/config",
            "bindsym Mod4+d exec ilia -p tracker\n",
        );
        std::fs::remove_dir(tree.path(HOME)).unwrap();
        tree.file(HOME, "not a directory\n");
        tracker_service(&tree, "Exec=/usr/libexec/indexer\n");
        let model = Model::read(&fixture::context(&tree)).unwrap().unwrap();
        assert!(model.world.inputs.home.is_none());
        let findings = run(&tree, FILES);
        assert_eq!(findings.len(), 2, "{findings:#?}");
    }

    #[test]
    fn markers_use_the_binary_and_the_first_module() {
        let tree = TempTree::new();
        tree.file(ILIA, "Ilia Page")
            .file(MODULES[1], "net.hadess.SwitcherooControl")
            .file(MODULES[2], "org.freedesktop.UPower.PowerProfiles");
        let fs = RootFs::new(tree.root()).unwrap();
        let markers = Markers::read(&fs).unwrap();
        assert_eq!(markers.path(Marker::Pages), Some(ILIA));
        assert_eq!(markers.path(Marker::Gpu), Some(MODULES[1]));
        assert_eq!(markers.path(Marker::Panels), None);
    }

    #[test]
    fn gpu_names_exclude_connector_and_unnumbered_entries() {
        assert!(glx::numbered_drm_entry("card12", "card"));
        for name in ["card0-HDMI-A-1", "card", "card-1", "renderD0"] {
            assert!(!glx::numbered_drm_entry(name, "card"));
        }
    }

    #[test]
    fn bound_pages_follow_replacement_and_option_forms() {
        let tree = fresh();
        bind(
            &tree,
            "bindsym Mod4+d exec ilia -p apps\nbindsym Mod4+d exec ilia -p tracker\nbindsym Mod4+t exec ilia --page=tracker\nbindsym Mod4+y exec ilia -p tracker; exec ilia -p tracker\n",
            "set_from_resource $launcher cmd.launcher ilia\nbindsym Mod4+d exec $launcher --page TRACKER\nbindsym Mod4+t exec ilia -a\nbindsym Mod4+g exec ilia -p\n",
        );
        let model = Model::read(&fixture::context(&tree)).unwrap().unwrap();
        // i3 keeps the first binding of a key: apps from line 1, and
        // tracker from the other keys; the chained binding counts once.
        let i3 = model.bound(Session::I3);
        assert_eq!(i3.len(), 2);
        assert_eq!(i3["apps"][0].line, Some(1));
        let tracker = &i3["tracker"];
        assert_eq!(tracker.len(), 2);
        assert_eq!(tracker[0].line, Some(3));
        assert_eq!(tracker[1].line, Some(4));
        // The resource-provided launcher names the tracker page in lower
        // case; `-a` and an empty `-p` name nothing.
        let sway = model.bound(Session::Sway);
        assert_eq!(sway.len(), 1);
        let tracker = &sway["tracker"];
        assert_eq!(tracker.len(), 2);
        assert_eq!(tracker[0].line, Some(2));
        assert_eq!(tracker[1].line, Some(1));
        assert_eq!(
            tracker[1].note.as_deref(),
            Some("Effective cmd.launcher resource")
        );
    }

    #[test]
    fn bound_pages_keep_variables_without_resources() {
        let tree = fresh();
        bind(
            &tree,
            "",
            "set $page tracker\nbindsym Mod4+p exec ilia -p $page\n",
        );
        let model = Model::read(&fixture::context(&tree)).unwrap().unwrap();
        let sway = model.bound(Session::Sway);
        assert_eq!(sway.len(), 1);
        assert_eq!(sway["tracker"].len(), 1);
        assert_eq!(sway["tracker"][0].line, Some(2));
    }

    #[test]
    fn files_page_needs_a_bound_tracker_binding() {
        let tree = fresh();
        bind(&tree, "bindsym Mod4+d exec ilia -p apps\n", "");
        assert!(run(&tree, FILES).is_empty());
    }

    #[test]
    fn files_page_reports_a_missing_indexer_and_library() {
        let tree = fresh();
        bind(
            &tree,
            "bindsym Mod4+d exec ilia -p tracker\n",
            "bindsym Mod4+d exec ilia -p tracker\n",
        );
        let findings = run(&tree, FILES);
        assert_eq!(findings.len(), 4, "{findings:#?}");
        for session in [Session::I3, Session::Sway] {
            let pair: Vec<_> = findings
                .iter()
                .filter(|f| f.sessions == [session])
                .collect();
            assert_eq!(pair.len(), 2);
            let indexer = pair
                .iter()
                .find(|f| f.message.contains("no usable indexer"))
                .unwrap();
            assert_eq!(indexer.severity, Severity::Warning);
            assert!(
                indexer.message.contains("localsearch"),
                "{}",
                indexer.message
            );
            assert_eq!(
                indexer.evidence[1].note.as_deref(),
                Some("No session service declares the indexer name")
            );
            assert_eq!(indexer.fixes[0].class, FixClass::ReportOnly);
            let library = pair
                .iter()
                .find(|f| f.message.contains("cannot load"))
                .unwrap();
            assert_eq!(library.severity, Severity::Warning);
            assert_eq!(library.evidence.len(), 12);
            assert_eq!(
                library.evidence[1].note.as_deref(),
                Some("No supported SPARQL library found in this directory")
            );
        }
    }

    /// Tracker bound in i3, the indexer service `body`, and a client
    /// library, so only the indexer is judged.
    fn serviced(body: &str) -> TempTree {
        let tree = fresh();
        bind(&tree, "bindsym Mod4+d exec ilia -p tracker\n", "");
        tracker_service(&tree, body);
        tree.file("/usr/lib/x86_64-linux-gnu/libtracker-sparql-3.0.so.0", "");
        tree
    }

    const NAME_NOTE: &str = "Name=org.freedesktop.Tracker3.Miner.Files";

    fn indexer_notes(findings: &[Finding]) -> Vec<String> {
        findings
            .iter()
            .filter(|f| f.message.contains("no usable indexer"))
            .flat_map(|f| f.evidence.iter().skip(1).map(|e| e.note.clone().unwrap()))
            .collect()
    }

    #[test]
    fn indexer_systemd_units() {
        let tree = serviced("SystemdService=localsearch.service\n");
        unit(&tree, "localsearch.service", "/usr/libexec/localsearch");
        program(&tree, "/usr/libexec/localsearch");
        assert!(run(&tree, FILES).is_empty());
        // A unit whose program is missing.
        std::fs::remove_file(tree.path("/usr/libexec/localsearch")).unwrap();
        assert_eq!(
            indexer_notes(&run(&tree, FILES)),
            [
                NAME_NOTE,
                "SystemdService=localsearch.service",
                "/usr/libexec/localsearch, the program localsearch.service runs, is missing",
            ]
        );
        // A unit with no command.
        tree.file(
            "/usr/lib/systemd/user/localsearch.service",
            "[Unit]\nDescription=localsearch\n",
        );
        assert_eq!(
            indexer_notes(&run(&tree, FILES)),
            [
                NAME_NOTE,
                "SystemdService=localsearch.service",
                "localsearch.service has no ExecStart= command",
            ]
        );
        // A unit that is not installed.
        std::fs::remove_file(tree.path("/usr/lib/systemd/user/localsearch.service")).unwrap();
        assert_eq!(
            indexer_notes(&run(&tree, FILES)),
            [
                NAME_NOTE,
                "SystemdService=localsearch.service",
                "localsearch.service is not installed",
            ]
        );
        // Invalid unit names.
        for body in ["SystemdService=\n", "SystemdService=foo/bar.service\n"] {
            tracker_service(&tree, body);
            assert_eq!(
                indexer_notes(&run(&tree, FILES)),
                [
                    NAME_NOTE.to_owned(),
                    format!(
                        "SystemdService={}",
                        body.trim_start_matches("SystemdService=").trim()
                    ),
                    "Invalid user unit name".to_owned(),
                ]
            );
        }
    }

    #[test]
    fn indexer_masks() {
        let mask = "/home/user/.config/systemd/user/localsearch.service";
        // A user mask of an installed unit is a guided unmask.
        let tree = serviced("SystemdService=localsearch.service\n");
        unit(&tree, "localsearch.service", "/usr/libexec/localsearch");
        program(&tree, "/usr/libexec/localsearch");
        tree.link(mask, "/dev/null");
        let findings = run(&tree, FILES);
        assert_eq!(findings.len(), 1, "{findings:#?}");
        assert_eq!(findings[0].fixes[0].class, FixClass::Guided);
        let proposals = fixture::fixes(&*check(FILES), &tree);
        assert_eq!(proposals.len(), 1);
        assert!(matches!(
            &proposals[0].repair,
            doctor_core::fix::Repair::Edits(edits)
                if edits.len() == 1
                    && edits[0].path == mask
                    && matches!(&edits[0].edit, doctor_core::fix::Edit::RemoveLink { target } if target.as_os_str() == "/dev/null")
        ));
        // A user mask with no installed unit is manual.
        std::fs::remove_file(tree.path("/usr/lib/systemd/user/localsearch.service")).unwrap();
        let findings = run(&tree, FILES);
        assert_eq!(findings.len(), 1);
        assert_eq!(findings[0].fixes[0].class, FixClass::ReportOnly);
        // So is a mask by the administrator.
        let tree = serviced("SystemdService=localsearch.service\n");
        unit(&tree, "localsearch.service", "/usr/libexec/localsearch");
        program(&tree, "/usr/libexec/localsearch");
        tree.link("/etc/systemd/user/localsearch.service", "/dev/null");
        let findings = run(&tree, FILES);
        assert_eq!(findings.len(), 1);
        assert_eq!(findings[0].fixes[0].class, FixClass::ReportOnly);
        assert_eq!(
            findings[0].evidence[3].note.as_deref(),
            Some("localsearch.service is masked")
        );
        // And an empty unit file, which masks without a link.
        let tree = serviced("SystemdService=localsearch.service\n");
        unit(&tree, "localsearch.service", "/usr/libexec/localsearch");
        program(&tree, "/usr/libexec/localsearch");
        tree.file(mask, "");
        let findings = run(&tree, FILES);
        assert_eq!(findings.len(), 1);
        assert_eq!(findings[0].fixes[0].class, FixClass::ReportOnly);
    }

    #[test]
    fn indexer_direct_programs() {
        // A directly activated program that exists.
        let tree = serviced("Exec=/usr/libexec/indexer --foreground\n");
        tree.file("/usr/libexec/indexer", "");
        assert!(run(&tree, FILES).is_empty());
        // A directly activated program that is absent.
        std::fs::remove_file(tree.path("/usr/libexec/indexer")).unwrap();
        assert_eq!(
            indexer_notes(&run(&tree, FILES)),
            [NAME_NOTE, "Exec= program /usr/libexec/indexer is absent"]
        );
        // No executable at all.
        let tree = serviced("");
        assert_eq!(
            indexer_notes(&run(&tree, FILES)),
            [NAME_NOTE, "No executable in Exec="]
        );
        // A bare program name in systemd's search path.
        let tree = serviced("Exec=indexer\n");
        program(&tree, "/usr/bin/indexer");
        assert!(run(&tree, FILES).is_empty());
        std::fs::remove_file(tree.path("/usr/bin/indexer")).unwrap();
        assert_eq!(
            indexer_notes(&run(&tree, FILES)),
            [NAME_NOTE, "Exec= program indexer is absent"]
        );
        // The home's service file wins over the system's.
        let tree = serviced("Exec=/usr/libexec/indexer\n");
        tree.file("/usr/libexec/indexer", "").file(
            "/home/user/.local/share/dbus-1/services/org.freedesktop.Tracker3.Miner.Files.service",
            "[D-BUS Service]\nName=org.freedesktop.Tracker3.Miner.Files\n",
        );
        assert_eq!(
            indexer_notes(&run(&tree, FILES)),
            [NAME_NOTE, "No executable in Exec="]
        );
    }

    #[test]
    fn files_page_library_forms() {
        // A soname link counts, in any of the eleven directories.
        for (dir, name) in [
            ("/usr/lib/x86_64-linux-gnu", "libtinysparql-3.0.so.0"),
            (
                "/usr/local/lib/aarch64-linux-gnu",
                "libtracker-sparql-3.0.so.0",
            ),
        ] {
            let tree = fresh();
            bind(&tree, "bindsym Mod4+d exec ilia -p tracker\n", "");
            tree.file("/usr/lib/real.so", "")
                .link(&format!("{dir}/{name}"), "/usr/lib/real.so");
            let findings = run(&tree, FILES);
            assert_eq!(findings.len(), 1, "{findings:#?}");
            assert!(findings[0].message.contains("no usable indexer"));
        }
    }

    #[test]
    fn indexer_package_follows_the_release() {
        let advised = |release: Option<&str>| {
            let tree = fresh();
            bind(&tree, "bindsym Mod4+d exec ilia -p tracker\n", "");
            match release {
                Some(text) => {
                    tree.file("/etc/os-release", text);
                }
                None => {
                    std::fs::remove_file(tree.path("/etc/os-release")).unwrap();
                }
            }
            let findings = run(&tree, FILES);
            let indexer = findings
                .iter()
                .find(|f| f.message.contains("no usable indexer"))
                .unwrap();
            assert_eq!(indexer.fixes[0].class, FixClass::ReportOnly);
            indexer.message.clone()
        };
        for (release, package) in [
            (None, "localsearch"),
            (Some("ID=ubuntu\nVERSION_ID=24.04\n"), "tracker-miner-fs"),
            (Some("ID=ubuntu\nVERSION_ID=24.10\n"), "localsearch"),
            (
                Some("ID=ubuntu\nVERSION_CODENAME=noble\n"),
                "tracker-miner-fs",
            ),
            (Some("ID=debian\nVERSION_ID=12\n"), "tracker-miner-fs"),
            (Some("ID=debian\nVERSION_ID=13\n"), "localsearch"),
            (
                Some("ID=debian\nVERSION_CODENAME=bookworm\n"),
                "tracker-miner-fs",
            ),
            (Some("ID=arch\n"), "localsearch"),
            (Some("ID=ubuntu\nVERSION_ID=abc\n"), "localsearch"),
        ] {
            let message = advised(release);
            assert!(message.contains(package), "{release:?}: {message}");
        }
        // An rpm system advises localsearch whatever the release says.
        let tree = regolith("");
        let rpm = |name: &str| Rpm {
            version: "1.3.1".into(),
            release: "1.fc44".into(),
            ..Rpm::new(name)
        };
        tree.file("/etc/os-release", "ID=fedora\nVERSION_ID=44\n")
            .file(
                doctor_core::rpmdb::PATHS[0],
                rpm_database(&[
                    rpm("regolith-session-flashback"),
                    rpm("regolith-session-sway"),
                ]),
            )
            .file(ILIA, "ilia\n");
        bind(&tree, "bindsym Mod4+d exec ilia -p tracker\n", "");
        let findings = run(&tree, FILES);
        let indexer = findings
            .iter()
            .find(|f| f.message.contains("no usable indexer"))
            .unwrap();
        assert!(
            indexer.message.contains("localsearch"),
            "{}",
            indexer.message
        );
    }

    /// Tracker bound, a usable indexer and a library, so only the index
    /// directories are judged.
    fn indexed() -> TempTree {
        let tree = serviced("SystemdService=localsearch.service\n");
        unit(&tree, "localsearch.service", "/usr/libexec/localsearch");
        program(&tree, "/usr/libexec/localsearch");
        tree
    }

    fn index_messages(findings: &[Finding]) -> Vec<String> {
        findings
            .iter()
            .filter(|f| f.message.contains("no directories to index"))
            .map(|f| f.message.clone())
            .collect()
    }

    #[test]
    fn index_directories_without_settings_or_folders() {
        // No schema: nothing to judge.
        let tree = indexed();
        assert!(run(&tree, FILES).is_empty());
        // A schema without a path, a missing key, and a key whose value
        // is not an array leave the folders unjudged too.
        for schemas in [
            INDEXER_SCHEMAS.replace(r#" path="/org/freedesktop/Tracker3/Miner/Files/""#, ""),
            INDEXER_SCHEMAS.replace(
                r#"    <key name="index-single-directories" type="as"><default>[]</default></key>"#,
                "",
            ),
            INDEXER_SCHEMAS.replace(
                r#"<key name="index-recursive-directories" type="as"><default>[]</default></key>"#,
                r#"<key name="index-recursive-directories" type="s"><default>'x'</default></key>"#,
            ),
        ] {
            let tree = indexed();
            tree.file(&format!("{SCHEMAS}/gschemas.compiled"), "")
                .file(&format!("{SCHEMAS}/indexer.gschema.xml"), &schemas);
            assert!(run(&tree, FILES).is_empty(), "{schemas}");
        }
        // Empty settings index nothing.
        let tree = indexed();
        index_values(&tree, &[], &[]);
        assert_eq!(index_messages(&run(&tree, FILES)).len(), 1);
    }

    #[test]
    fn index_directories_from_user_directories() {
        // A user directory that exists is indexed. Bare lines, a
        // non-XDG name and an unknown directory are all skipped.
        let tree = indexed();
        tree.dir("/home/user/docs").file(
            "/home/user/.config/user-dirs.dirs",
            "# ilia reads this\n\nXDG_DOCUMENTS_DIR=\"$HOME/docs\"\nNOT_A_DIR=x\nXDG_FOO_DIR=/x\n",
        );
        index_values(&tree, &["&DOCUMENTS"], &[]);
        assert!(run(&tree, FILES).is_empty());
        // A user directory that is missing is reported with its line.
        std::fs::remove_dir(tree.path("/home/user/docs")).unwrap();
        let findings = run(&tree, FILES);
        assert_eq!(index_messages(&findings).len(), 1);
        let notes: Vec<_> = findings[0]
            .evidence
            .iter()
            .filter_map(|e| e.note.clone())
            .collect();
        assert!(notes.iter().any(|n| n.contains("resolves to")), "{notes:?}");
        // A directory equal to the home is dropped.
        let tree = indexed();
        tree.file(
            "/home/user/.config/user-dirs.dirs",
            "XDG_DOCUMENTS_DIR=\"$HOME\"\n",
        );
        index_values(&tree, &["&DOCUMENTS"], &[]);
        assert_eq!(index_messages(&run(&tree, FILES)).len(), 1);
        // An unknown directory is skipped, except Desktop.
        let tree = indexed();
        index_values(&tree, &["&MUSIC"], &[]);
        assert_eq!(index_messages(&run(&tree, FILES)).len(), 1);
        let tree = indexed();
        tree.dir("/home/user/Desktop");
        index_values(&tree, &["&DESKTOP"], &[]);
        assert!(run(&tree, FILES).is_empty());
        std::fs::remove_dir(tree.path("/home/user/Desktop")).unwrap();
        assert_eq!(index_messages(&run(&tree, FILES)).len(), 1);
        // Without a known config home, even listed directories resolve
        // to nothing.
        let tree = indexed();
        tree.file(
            "/home/user/.profile",
            "export XDG_CONFIG_HOME=$(hostname)/config\n",
        )
        .file(
            "/home/user/.config/user-dirs.dirs",
            "XDG_DOCUMENTS_DIR=\"$HOME/docs\"\n",
        );
        index_values(&tree, &["&DOCUMENTS"], &[]);
        assert_eq!(index_messages(&run(&tree, FILES)).len(), 1);
        // A second token reuses the loaded directories.
        let tree = indexed();
        tree.file(
            "/home/user/.config/user-dirs.dirs",
            "XDG_DOCUMENTS_DIR=\"$HOME/docs\"\nXDG_MUSIC_DIR=\"$HOME/music\"\n",
        );
        index_values(&tree, &["&DOCUMENTS", "&MUSIC"], &[]);
        let findings = run(&tree, FILES);
        assert_eq!(index_messages(&findings).len(), 1);
        let resolves = findings[0]
            .evidence
            .iter()
            .filter(|e| e.note.as_deref().is_some_and(|n| n.contains("resolves to")))
            .count();
        assert_eq!(resolves, 2);
    }

    #[test]
    fn index_directories_from_expanded_entries() {
        // A session variable expands, and an existing folder counts.
        let tree = indexed();
        tree.file("/etc/environment", "MEDIA=/media\n")
            .dir("/media/music");
        index_values(&tree, &["$MEDIA/music"], &[]);
        assert!(run(&tree, FILES).is_empty());
        // An unset variable drops the entry.
        let tree = indexed();
        index_values(&tree, &["$UNSET/music"], &[]);
        assert_eq!(index_messages(&run(&tree, FILES)).len(), 1);
        // `~` expands to the home.
        let tree = indexed();
        tree.dir("/home/user/Music");
        index_values(&tree, &["~/Music"], &[]);
        assert!(run(&tree, FILES).is_empty());
        // A relative entry with a slash cannot be judged offline.
        let tree = indexed();
        index_values(&tree, &["rel/dir"], &[]);
        assert!(run(&tree, FILES).is_empty());
        // A missing folder is reported.
        let tree = indexed();
        index_values(&tree, &["/data/music"], &[]);
        assert_eq!(index_messages(&run(&tree, FILES)).len(), 1);
        // An entry that is not a string is skipped.
        let tree = indexed();
        tree.file(&format!("{SCHEMAS}/gschemas.compiled"), "").file(
            &format!("{SCHEMAS}/indexer.gschema.xml"),
            INDEXER_SCHEMAS.replace(
                r#"<key name="index-recursive-directories" type="as"><default>[]</default></key>"#,
                r#"<key name="index-recursive-directories" type="av"><default>[]</default></key>"#,
            ),
        );
        let values = [
            (
                RECURSIVE,
                variant(&Value::Array(
                    Type::parse("av").unwrap(),
                    vec![Value::Bool(true)],
                )),
            ),
            (SINGLE, variant(&strings(&[]))),
        ];
        tree.file(USER_DB, gvdb(&values, &[]));
        assert_eq!(index_messages(&run(&tree, FILES)).len(), 1);
    }

    /// ilia with quick panels, wifi, bluetooth and power bound in i3.
    fn panelled() -> TempTree {
        let tree = fresh();
        tree.file(ILIA, "ilia org.freedesktop.UPower.PowerProfiles\n");
        bind(
            &tree,
            "bindsym Mod4+w exec ilia -p wifi\nbindsym Mod4+b exec ilia -p bluetooth\nbindsym Mod4+e exec ilia -p power\n",
            "",
        );
        tree
    }

    fn system_unit(tree: &TempTree, name: &str) {
        tree.file(
            &format!("/usr/lib/systemd/system/{name}"),
            format!("[Unit]\nDescription={name}\n"),
        );
    }

    fn enable(tree: &TempTree, name: &str) {
        tree.link(
            &format!("/etc/systemd/system/multi-user.target.wants/{name}"),
            format!("/usr/lib/systemd/system/{name}"),
        );
    }

    fn panel_messages(findings: &[Finding]) -> Vec<String> {
        let mut messages: Vec<_> = findings.iter().map(|f| f.message.clone()).collect();
        messages.sort_unstable();
        messages
    }

    /// ilia with page files, `page` bound in i3.
    fn paged(page: &str) -> TempTree {
        let tree = fresh();
        tree.file(ILIA, "ilia Ilia Page\n");
        bind(&tree, &format!("bindsym Mod4+p exec ilia -p {page}\n"), "");
        tree
    }

    const TOOLS: &str = "[Ilia Page]\nName=Tools\nItems=one\n";
    const USER_PAGES: &str = "/home/user/.config/ilia/pages";
    const SYSTEM_PAGES: &str = "/etc/xdg/ilia/pages";

    #[test]
    fn panels_need_the_marker_and_a_binding() {
        // Bound panels without the marker are not judged.
        let tree = fresh();
        bind(
            &tree,
            "bindsym Mod4+w exec ilia -p wifi\nbindsym Mod4+b exec ilia -p bluetooth\nbindsym Mod4+e exec ilia -p power\n",
            "",
        );
        assert!(run(&tree, PANELS).is_empty());
        // Only bound panels are judged.
        let tree = panelled();
        tree.file(I3_USER, "bindsym Mod4+w exec ilia -p wifi\n");
        let findings = run(&tree, PANELS);
        assert_eq!(findings.len(), 1, "{findings:#?}");
        assert!(findings[0].message.contains("wifi"), "{findings:#?}");
    }

    #[test]
    fn wifi_and_bluetooth_panels_follow_unit_state() {
        let tree = panelled();
        // Neither service is installed.
        let findings = run(&tree, PANELS);
        assert_eq!(
            panel_messages(&findings),
            [
                "The bound ilia bluetooth panel has no working service",
                "The bound ilia power panel has no working service",
                "The bound ilia wifi panel has no working service",
            ]
        );
        for finding in &findings {
            assert_eq!(finding.severity, Severity::Warning);
            assert_eq!(finding.fixes[0].class, FixClass::ReportOnly);
        }
        assert_eq!(
            findings[0].evidence[2].note.as_deref(),
            Some("NetworkManager.service is not installed")
        );
        assert_eq!(
            findings[0].evidence[2].path.as_deref(),
            Some("/usr/lib/systemd/system/NetworkManager.service")
        );
        // Installed and wanted units serve their panels.
        system_unit(&tree, "NetworkManager.service");
        enable(&tree, "NetworkManager.service");
        system_unit(&tree, "bluetooth.service");
        enable(&tree, "bluetooth.service");
        let findings = run(&tree, PANELS);
        assert_eq!(
            panel_messages(&findings),
            ["The bound ilia power panel has no working service"]
        );
        // An enabled alias serves bluetooth too.
        std::fs::remove_file(
            tree.path("/etc/systemd/system/multi-user.target.wants/bluetooth.service"),
        )
        .unwrap();
        tree.link(
            "/etc/systemd/system/dbus-org.bluez.service",
            "/usr/lib/systemd/system/bluetooth.service",
        );
        let findings = run(&tree, PANELS);
        assert_eq!(
            panel_messages(&findings),
            ["The bound ilia power panel has no working service"]
        );
        // A masked unit does not, even when enabled.
        tree.link("/etc/systemd/system/bluetooth.service", "/dev/null");
        let findings = run(&tree, PANELS);
        assert_eq!(
            panel_messages(&findings),
            [
                "The bound ilia bluetooth panel has no working service",
                "The bound ilia power panel has no working service",
            ]
        );
        // An installed unit that is not enabled does not either.
        std::fs::remove_file(tree.path("/etc/systemd/system/bluetooth.service")).unwrap();
        std::fs::remove_file(tree.path("/etc/systemd/system/dbus-org.bluez.service")).unwrap();
        let findings = run(&tree, PANELS);
        assert_eq!(
            panel_messages(&findings),
            [
                "The bound ilia bluetooth panel has no working service",
                "The bound ilia power panel has no working service",
            ]
        );
        assert_eq!(
            findings[0].evidence[2].note.as_deref(),
            Some("bluetooth.service is not enabled")
        );
    }

    #[test]
    fn power_panel_providers_and_conflicts() {
        // Neither provider is installed.
        let tree = panelled();
        let findings = run(&tree, PANELS);
        let power = findings
            .iter()
            .find(|f| f.message.contains("power panel"))
            .unwrap();
        assert_eq!(power.evidence.len(), 4);
        // power-profiles-daemon alone serves the panel.
        system_unit(&tree, "power-profiles-daemon.service");
        enable(&tree, "power-profiles-daemon.service");
        assert!(
            run(&tree, PANELS)
                .iter()
                .all(|f| !f.message.contains("power panel"))
        );
        // tuned-ppd needs tuned too.
        std::fs::remove_file(tree.path("/usr/lib/systemd/system/power-profiles-daemon.service"))
            .unwrap();
        std::fs::remove_file(
            tree.path("/etc/systemd/system/multi-user.target.wants/power-profiles-daemon.service"),
        )
        .unwrap();
        system_unit(&tree, "tuned-ppd.service");
        enable(&tree, "tuned-ppd.service");
        let findings = run(&tree, PANELS);
        assert!(
            findings.iter().any(|f| f.message.contains("power panel")),
            "{findings:#?}"
        );
        system_unit(&tree, "tuned.service");
        enable(&tree, "tuned.service");
        assert!(
            run(&tree, PANELS)
                .iter()
                .all(|f| !f.message.contains("power panel"))
        );
        // A conflicting unit next to every provider is reported once.
        for conflict in ["tlp.service", "auto-cpufreq.service"] {
            system_unit(&tree, conflict);
            enable(&tree, conflict);
        }
        system_unit(&tree, "power-profiles-daemon.service");
        enable(&tree, "power-profiles-daemon.service");
        let findings = run(&tree, PANELS);
        let power = findings
            .iter()
            .find(|f| f.message.contains("power panel"))
            .unwrap();
        let conflicts: Vec<_> = power
            .evidence
            .iter()
            .filter_map(|e| e.note.clone())
            .filter(|n| n.contains("conflicts with"))
            .collect();
        assert_eq!(conflicts.len(), 2, "{conflicts:?}");
        // A clean second provider wins over a conflicting first.
        for conflict in ["tlp.service", "auto-cpufreq.service"] {
            std::fs::remove_file(tree.path(&format!(
                "/etc/systemd/system/multi-user.target.wants/{conflict}"
            )))
            .unwrap();
        }
        system_unit(&tree, "system76-power.service");
        enable(&tree, "system76-power.service");
        assert!(
            run(&tree, PANELS)
                .iter()
                .all(|f| !f.message.contains("power panel")),
            "tuned-ppd serves the panel while system76-power blocks power-profiles-daemon"
        );
        // cpupower blocks tuned-ppd instead.
        system_unit(&tree, "cpupower.service");
        enable(&tree, "cpupower.service");
        let findings = run(&tree, PANELS);
        let power = findings
            .iter()
            .find(|f| f.message.contains("power panel"))
            .unwrap();
        let conflicts: Vec<_> = power
            .evidence
            .iter()
            .filter_map(|e| e.note.clone())
            .filter(|n| n.contains("conflicts with"))
            .collect();
        assert_eq!(conflicts.len(), 2, "{conflicts:?}");
    }

    #[test]
    fn pages_need_the_marker() {
        let tree = paged("tools");
        tree.file(&format!("{USER_PAGES}/sp ace.page"), "invalid");
        std::fs::remove_file(tree.path(ILIA)).unwrap();
        tree.file(ILIA, "ilia\n");
        assert!(run(&tree, PAGES).is_empty());
    }

    #[test]
    fn page_files_are_validated_and_ordered() {
        let tree = paged("apps");
        tree.file("/etc/environment", "XDG_CONFIG_DIRS=/etc/xdg:/etc/site\n")
            .file(&format!("{USER_PAGES}/sp ace.page"), "invalid")
            .file(&format!("{USER_PAGES}/tracker.page"), "invalid")
            .file(&format!("{USER_PAGES}/Tools.page"), TOOLS)
            .file(&format!("{USER_PAGES}/tools.page"), "invalid")
            .file(&format!("{USER_PAGES}/broken.page"), "[Other]\nName=x\n")
            .file(&format!("{SYSTEM_PAGES}/BROKEN.page"), TOOLS)
            .file(&format!("{USER_PAGES}/bad.page"), "invalid")
            .file(&format!("{SYSTEM_PAGES}/BAD.page"), "invalid")
            .file(&format!("{USER_PAGES}/my.page"), TOOLS)
            .file(&format!("{SYSTEM_PAGES}/MY.page"), TOOLS)
            .file(&format!("{SYSTEM_PAGES}/sys.page"), TOOLS)
            .file("/etc/site/ilia/pages/SYS.page", TOOLS)
            .file(
                &format!("{USER_PAGES}/nogroup.page"),
                "[Other]\nName=x\nItems=x\n",
            )
            .file(
                &format!("{USER_PAGES}/noname.page"),
                "[Ilia Page]\nItems=x\n",
            )
            .file(
                &format!("{USER_PAGES}/blank.page"),
                "[Ilia Page]\nName=  \nItems=x\n",
            )
            .file(
                &format!("{USER_PAGES}/two.page"),
                "[Ilia Page]\nName=x\nItems=x\nApps=y\n",
            )
            .file(&format!("{USER_PAGES}/utf.page"), [0xff, 0xfe])
            .file(&format!("{USER_PAGES}/note.txt"), "not a page")
            .dir(&format!("{USER_PAGES}/sub"))
            .dir(&format!("{USER_PAGES}/dir.page"));
        use std::os::unix::ffi::OsStrExt;
        std::fs::write(
            tree.path(USER_PAGES)
                .join(std::ffi::OsStr::from_bytes(b"bad\xff.page")),
            b"[Ilia Page]\nName=x\nItems=x\n",
        )
        .unwrap();
        let findings = run(&tree, PAGES);
        assert_eq!(findings.len(), 26, "{findings:#?}");
        for session in [Session::I3, Session::Sway] {
            let mut messages: Vec<_> = findings
                .iter()
                .filter(|f| f.sessions == [session])
                .map(|f| f.message.clone())
                .collect();
            messages.sort_unstable();
            assert_eq!(
                messages,
                [
                    "Duplicate page id tools in the same directory",
                    "Invalid page name: /home/user/.config/ilia/pages/bad�.page",
                    "Invalid page name: /home/user/.config/ilia/pages/sp ace.page",
                    "The unusable winning page broken hides a usable page",
                    "The user page my shadows a usable page farther down the search path",
                    "ilia skips bad: Invalid key file",
                    "ilia skips blank: Blank Name",
                    "ilia skips broken: Missing [Ilia Page] group",
                    "ilia skips nogroup: Missing [Ilia Page] group",
                    "ilia skips noname: Missing Name",
                    "ilia skips two: Expected exactly one of Apps, Items and ItemsCommand",
                    "ilia skips utf: Invalid key file",
                    "tracker is a built-in page name",
                ]
            );
            // A system file shadowing silently, and the shadow as info.
            assert!(messages.iter().all(|m| !m.contains("sys ")));
            let shadow = findings
                .iter()
                .find(|f| f.sessions == [session] && f.message.contains("shadows"))
                .unwrap();
            assert_eq!(shadow.severity, Severity::Info);
            assert_eq!(
                shadow.evidence.last().unwrap().note.as_deref(),
                Some("ilia supports page files")
            );
        }
    }

    #[test]
    fn panels_marker_makes_panel_names_reserved() {
        // Without the panels marker, wifi is an ordinary page id.
        let tree = paged("apps");
        tree.file(&format!("{USER_PAGES}/wifi.page"), TOOLS);
        assert!(run(&tree, PAGES).is_empty());
        // With it, wifi is reserved.
        let tree = paged("apps");
        tree.file(
            ILIA,
            "ilia Ilia Page org.freedesktop.UPower.PowerProfiles\n",
        )
        .file(&format!("{USER_PAGES}/wifi.page"), TOOLS);
        let findings = run(&tree, PAGES);
        assert_eq!(findings.len(), 2, "{findings:#?}");
        for finding in &findings {
            assert_eq!(finding.message, "wifi is a built-in page name");
        }
    }

    #[test]
    fn bound_pages_need_a_visible_file() {
        // A bound page hidden in one session is reported there.
        let tree = paged("tools");
        tree.file(SWAY_USER, "bindsym Mod4+p exec ilia -p tools\n")
            .file(
                &format!("{USER_PAGES}/tools.page"),
                "[Ilia Page]\nName=Tools\nItems=one\nOnlyShowIn=sway;\n",
            );
        let findings = run(&tree, PAGES);
        assert_eq!(findings.len(), 1, "{findings:#?}");
        assert_eq!(findings[0].sessions, [Session::I3]);
        assert!(findings[0].message.contains("hidden under i3"));
        // A bound page whose winner is unusable names the reason.
        let tree = paged("tools");
        tree.file(&format!("{USER_PAGES}/tools.page"), "invalid");
        let findings = run(&tree, PAGES);
        assert_eq!(findings.len(), 3, "{findings:#?}");
        let winner = findings
            .iter()
            .find(|f| f.message.contains("has no usable winning file"))
            .unwrap();
        assert_eq!(winner.sessions, [Session::I3]);
        // A bound page with no file is reported when the search is known.
        let tree = paged("tools");
        let findings = run(&tree, PAGES);
        assert_eq!(findings.len(), 1, "{findings:#?}");
        assert!(findings[0].message.contains("has no page file"));
        // ...but not when the search path is unknown.
        let tree = paged("tools");
        tree.file(
            "/home/user/.profile",
            "export XDG_CONFIG_HOME=$(hostname)/config\n",
        );
        let findings = run(&tree, PAGES);
        assert!(findings.is_empty(), "{findings:#?}");
        // Built-in pages are not judged.
        let tree = paged("tracker");
        assert!(run(&tree, PAGES).is_empty());
        // Without a home, only the system directories are searched.
        let tree = fresh();
        tree.file(ILIA, "ilia Ilia Page\n").file(
            "/etc/regolith/i3/config",
            "bindsym Mod4+p exec ilia -p tools\n",
        );
        std::fs::remove_dir(tree.path(HOME)).unwrap();
        tree.file(HOME, "not a directory\n");
        let findings = run(&tree, PAGES);
        assert_eq!(findings.len(), 1, "{findings:#?}");
        assert!(findings[0].message.contains("has no page file"));
    }

    #[test]
    fn page_search_follows_the_config_environment() {
        // An absolute XDG_CONFIG_HOME moves the user directory.
        let tree = paged("tools");
        tree.file("/etc/environment", "XDG_CONFIG_HOME=/tmp/xdg\n")
            .file("/tmp/xdg/ilia/pages/tools.page", TOOLS);
        assert!(run(&tree, PAGES).is_empty(), "moved user directory");
        // A relative XDG_CONFIG_HOME falls back to the default.
        let tree = paged("tools");
        tree.file("/etc/environment", "XDG_CONFIG_HOME=relative/path\n")
            .file(&format!("{USER_PAGES}/tools.page"), TOOLS);
        assert!(run(&tree, PAGES).is_empty(), "relative home");
        // An empty XDG_CONFIG_DIRS falls back to the default.
        let tree = fresh();
        tree.file(ILIA, "ilia Ilia Page\n");
        bind(&tree, "", "bindsym Mod4+p exec ilia -p tools\n");
        tree.file("/etc/environment", "XDG_CONFIG_DIRS=\n")
            .file(&format!("{SYSTEM_PAGES}/tools.page"), TOOLS);
        assert!(run(&tree, PAGES).is_empty(), "empty dirs");
    }

    #[test]
    fn a_module_link_loop_breaks_the_markers() {
        let tree = fresh();
        tree.link(MODULES[0], MODULES[0]);
        bind(
            &tree,
            "bindsym Mod4+w exec ilia -p wifi\n",
            "bindsym Mod4+w exec ilia -p wifi\n",
        );
        let error = check(PANELS).run(&fixture::context(&tree)).unwrap_err();
        assert!(matches!(error, CheckError::Other(_)), "{error:?}");
    }

    #[test]
    fn markers_come_from_the_first_module_file() {
        let tree = TempTree::new();
        tree.file(MODULES[0], "org.freedesktop.UPower.PowerProfiles")
            .file(MODULES[1], "net.hadess.SwitcherooControl");
        let fs = RootFs::new(tree.root()).unwrap();
        let markers = Markers::read(&fs).unwrap();
        assert_eq!(markers.path(Marker::Panels), Some(MODULES[0]));
        assert_eq!(markers.path(Marker::Gpu), None);
        // A directory is not a module; the next file wins.
        let tree = TempTree::new();
        tree.dir(MODULES[0]).file(MODULES[2], "Ilia Page");
        let fs = RootFs::new(tree.root()).unwrap();
        let markers = Markers::read(&fs).unwrap();
        assert_eq!(markers.path(Marker::Pages), Some(MODULES[2]));
    }

    /// ilia with discrete GPU support and two DRM cards.
    fn gpud() -> TempTree {
        let tree = fresh();
        tree.file(ILIA, "ilia net.hadess.SwitcherooControl\n")
            .dir("/sys/class/drm/card0")
            .dir("/sys/class/drm/card1");
        tree
    }

    fn gpu_app(tree: &TempTree, name: &str, extra: &str) {
        tree.file(
            &format!("/usr/share/applications/{name}.desktop"),
            format!("[Desktop Entry]\nType=Application\nName={name}\nExec={name}\n{extra}"),
        );
    }

    #[test]
    fn gpu_needs_the_marker_and_two_cards() {
        // No marker: two cards and GPU entries stay silent.
        let tree = fresh();
        tree.dir("/sys/class/drm/card0").dir("/sys/class/drm/card1");
        gpu_app(&tree, "game", "PrefersNonDefaultGPU=true\n");
        assert!(run(&tree, GPU).is_empty());
        // One card, however named the rest, is not enough.
        let tree = gpud();
        std::fs::remove_dir(tree.path("/sys/class/drm/card1")).unwrap();
        tree.dir("/sys/class/drm/card0-HDMI-A-1")
            .dir("/sys/class/drm/renderD128");
        gpu_app(&tree, "game", "PrefersNonDefaultGPU=true\n");
        assert!(run(&tree, GPU).is_empty());
    }

    #[test]
    fn gpu_entries_need_switcheroo() {
        // No GPU entries: nothing to launch elsewhere.
        let tree = gpud();
        gpu_app(&tree, "plain", "");
        assert!(run(&tree, GPU).is_empty());
        // A GPU entry without switcheroo-control is reported in each
        // session.
        let tree = gpud();
        gpu_app(&tree, "game", "PrefersNonDefaultGPU=true\n");
        gpu_app(&tree, "tool", "X-KDE-RunOnDiscreteGpu=true\n");
        gpu_app(&tree, "hidden", "PrefersNonDefaultGPU=true\nHidden=true\n");
        let findings = run(&tree, GPU);
        assert_eq!(findings.len(), 2, "{findings:#?}");
        for finding in &findings {
            assert_eq!(finding.severity, Severity::Info);
            assert_eq!(finding.fixes[0].class, FixClass::ReportOnly);
            assert!(
                finding.message.contains("game.desktop, tool.desktop"),
                "{}",
                finding.message
            );
            assert!(
                finding
                    .evidence
                    .iter()
                    .any(|e| e.note.as_deref() == Some("ilia supports discrete GPU launch")),
                "{findings:#?}"
            );
        }
        // An installed and enabled switcheroo-control serves them.
        system_unit(&tree, "switcheroo-control.service");
        enable(&tree, "switcheroo-control.service");
        assert!(run(&tree, GPU).is_empty());
        // A masked one does not.
        tree.link(
            "/etc/systemd/system/switcheroo-control.service",
            "/dev/null",
        );
        let findings = run(&tree, GPU);
        assert_eq!(findings.len(), 2, "{findings:#?}");
        // An entry shown in one session is reported there.
        let tree = gpud();
        gpu_app(
            &tree,
            "game",
            "PrefersNonDefaultGPU=true\nOnlyShowIn=sway;\n",
        );
        let findings = run(&tree, GPU);
        assert_eq!(findings.len(), 1, "{findings:#?}");
        assert_eq!(findings[0].sessions, [Session::Sway]);
    }

    #[test]
    fn fixes_report_manual_for_report_only_checks() {
        let tree = panelled();
        let findings = run(&tree, PANELS);
        let proposals = fixture::fixes(&*check(PANELS), &tree);
        assert_eq!(proposals.len(), findings.len());
        assert!(
            proposals
                .iter()
                .all(|p| p.repair == doctor_core::fix::Repair::None)
        );
        assert!(check(FILES).has_file_fixes());
        for id in [PANELS, PAGES, GPU] {
            assert!(!check(id).has_file_fixes());
        }
    }

    #[test]
    #[should_panic(expected = "launcher check")]
    fn a_fifth_launcher_check_is_impossible() {
        let tree = fresh();
        let cx = fixture::context(&tree);
        let fifth = LauncherCheck(CheckInfo {
            id: CheckId::new(Area::Lnch, 10),
            title: "tenth",
            sessions: BOTH,
            fix_class: FixClass::ReportOnly,
        });
        let _ = fifth.judge_in(&cx, &mut CheckRun::default());
    }

    #[test]
    fn one_run_shares_the_model_between_checks() {
        let tree = fresh();
        tree.file(
            ILIA,
            "ilia Ilia Page net.hadess.SwitcherooControl org.freedesktop.UPower.PowerProfiles\n",
        );
        bind(
            &tree,
            "bindsym Mod4+d exec ilia -p tracker\nbindsym Mod4+w exec ilia -p wifi\nbindsym Mod4+p exec ilia -p tools\n",
            "",
        );
        tree.file(&format!("{USER_PAGES}/tools.page"), "invalid");
        let cx = fixture::context(&tree);
        let mut shared = CheckRun::default();
        for id in [FILES, PANELS, PAGES, GPU] {
            let run = check(id).judge_in(&cx, &mut shared).unwrap();
            let single = judged(&tree, id);
            assert_eq!(run.findings.len(), single.findings.len());
            assert_eq!(run.unjudged, single.unjudged);
            assert!(!run.findings.is_empty() || id == GPU);
        }
    }
}
