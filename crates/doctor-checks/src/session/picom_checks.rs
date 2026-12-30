use std::collections::{BTreeMap, BTreeSet};

use doctor_core::picom::{self, Config, ReadError, Setting, Value};
use doctor_core::registry::CheckRun;
use doctor_core::version::Version;
use doctor_core::{CheckError, Evidence, Finding, FixClass, Session, Severity};

use super::picom_start::{
    BACKEND_REQUIRED, DEPRECATION, Kind, LIBCONFIG_15, Model, Profile, RULES_FATAL, SHADER_REMOVED,
    SW_OPTI, SWAP_REMOVED, Start, TYPE_REQUIRED, USER_CONFIG, WARNING_BOX, upstream_version,
};
use super::{PicomLock, PicomOptions, PicomPortability, PicomStart, World, at, finding};

const BACKEND_REQUIRED_ABSENT: &str = "absence of Backend not specified";
const RULES_FATAL_ABSENT: &str = "absence of Couldn't parse window rules";
const SW_OPTI_ABSENT: &str = "absence of The sw-opti";

const OLD_LISTS: [&str; 12] = [
    "shadow-exclude",
    "clip-shadow-above",
    "fade-exclude",
    "focus-exclude",
    "invert-color-include",
    "blur-background-exclude",
    "unredir-if-possible-exclude",
    "rounded-corners-exclude",
    "transparent-clipping-exclude",
    "opacity-rule",
    "corner-radius-rules",
    "window-shader-fg-rule",
];

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
enum Reason {
    Unreadable,
    NoBackend,
    BadBackend,
    FatalOption,
    BadCondition,
    IgnoredRules,
}

impl Reason {
    fn name(self) -> &'static str {
        match self {
            Self::Unreadable => "unreadable",
            Self::NoBackend => "no-backend",
            Self::BadBackend => "bad-backend",
            Self::FatalOption => "fatal-option",
            Self::BadCondition => "bad-condition",
            Self::IgnoredRules => "ignored-rules",
        }
    }

    fn message(self) -> &'static str {
        match self {
            Self::Unreadable => "picom cannot read the configuration for this start",
            Self::NoBackend => {
                "picom requires a backend for this start. The init's diagnostics probe fails without one, so its software fallback cannot supply it"
            }
            Self::BadBackend => "picom refuses the backend for this start",
            Self::FatalOption => "picom refuses options in the configuration for this start",
            Self::BadCondition => "picom refuses conditions in the configuration for this start",
            Self::IgnoredRules => "picom ignores the rules setting",
        }
    }
}

struct Decision {
    evidence: Evidence,
    markers: Vec<&'static str>,
    order: Option<usize>,
}

impl Decision {
    fn new(evidence: Evidence, markers: Vec<&'static str>) -> Self {
        Self {
            evidence,
            markers,
            order: None,
        }
    }

    fn setting(setting: &Setting, note: impl Into<String>, markers: Vec<&'static str>) -> Self {
        Self {
            evidence: located(setting, note),
            markers,
            order: Some(setting.order),
        }
    }
}

type Reasons = BTreeMap<Reason, Vec<Decision>>;

pub(super) fn startup(world: &World, run: &mut CheckRun) -> Result<Vec<Finding>, CheckError> {
    let Some(model) = run.model(|| Model::read(world))?.as_ref() else {
        return Ok(Vec::new());
    };
    let Some(profile) = model.profile else {
        return Ok(Vec::new());
    };
    let mut out = Vec::new();
    for start in &model.starts {
        for (reason, decisions) in installed(start, model, profile) {
            let markers = deciding_markers(&decisions);
            let closing = if markers.is_empty() {
                "every picom refuses this configuration".to_owned()
            } else {
                markers
            };
            let mut evidence = vec![kind(reason.name()), start.origin()];
            evidence.extend(decisions.into_iter().map(|d| d.evidence));
            evidence.push(model.packages.picom_evidence(&closing));
            out.push(finding(
                PicomStart::ID,
                Severity::Error,
                &[Session::I3],
                reason.message().to_owned(),
                evidence,
                FixClass::ReportOnly,
                "Correct the configuration or the i3 command that selects it.",
            ));
        }
    }
    Ok(out)
}

fn installed(start: &Start, model: &Model, profile: Profile) -> Reasons {
    if start.other_home {
        return Reasons::new();
    }
    refusal(model.config(start), start, start.path.as_deref(), profile)
}

fn refusal(
    config: Result<&Config, &ReadError>,
    start: &Start,
    path: Option<&str>,
    profile: Profile,
) -> Reasons {
    let mut reasons = Reasons::new();
    let config = match config {
        Ok(config) => config,
        Err(error) => {
            reasons.insert(Reason::Unreadable, vec![unreadable(error, profile)]);
            return reasons;
        }
    };
    let mut report = |reason, decision| reasons.entry(reason).or_default().push(decision);
    let cli_backend = start.cli.backend.as_deref();
    if let Some(name) = cli_backend.or_else(|| config.string("backend")) {
        if !["xrender", "glx", "egl", "dummy"]
            .iter()
            .any(|v| v.eq_ignore_ascii_case(name))
        {
            let decision = if cli_backend.is_some() {
                Decision::new(
                    start
                        .origin()
                        .with_note(format!("backend from the command line: {name}")),
                    Vec::new(),
                )
            } else {
                Decision::setting(
                    config.setting("backend").unwrap(),
                    format!("backend {name}"),
                    Vec::new(),
                )
            };
            report(Reason::BadBackend, decision);
        }
    } else if profile.requires_backend {
        let evidence = path.map_or_else(
            || Evidence::default().with_note("picom found no configuration in its default search"),
            Evidence::file,
        );
        report(
            Reason::NoBackend,
            Decision::new(evidence, vec![BACKEND_REQUIRED]),
        );
    }

    for (name, setting) in config.ordered() {
        if let Some(markers) = fatal_option(profile, name, &setting.value) {
            report(
                Reason::FatalOption,
                Decision::setting(setting, name, markers),
            );
        }
        if profile.requires_type && OLD_LISTS.contains(&name) {
            for entry in sequence(&setting.value) {
                if let Value::String(condition) = &entry.value {
                    if typeless_property(condition) {
                        report(
                            Reason::BadCondition,
                            Decision::setting(
                                entry,
                                format!("{name}: {condition}"),
                                vec![TYPE_REQUIRED],
                            ),
                        );
                    }
                }
            }
        }
        if profile.rules_fatal && name == "rules" {
            for matched in invalid_matches(setting) {
                report(
                    Reason::BadCondition,
                    Decision::setting(matched, "rules match", vec![RULES_FATAL]),
                );
            }
        }
    }
    for decisions in reasons.values_mut() {
        decisions.sort_by_key(|d| d.order);
    }
    reasons
}

fn deciding_markers(decisions: &[Decision]) -> String {
    let mut markers = Vec::new();
    for marker in decisions.iter().flat_map(|d| &d.markers) {
        if !markers.contains(marker) {
            markers.push(*marker);
        }
    }
    markers.join("; ")
}

fn unreadable(error: &ReadError, profile: Profile) -> Decision {
    let (path, line, marker) = match error {
        ReadError::Open(path) => (path, None, None),
        ReadError::Syntax { path, line, .. } => (path, Some(*line), None),
        ReadError::Libconfig15 { path, line, .. } => (path, Some(*line), Some(LIBCONFIG_15)),
        ReadError::Include { path, line, .. } => (
            path,
            Some(*line),
            (!profile.requires_backend).then_some(
                "this picom has no Backend not specified marker and does not search XDG includes",
            ),
        ),
    };
    Decision::new(
        at(path, line).with_note(error.to_string()),
        marker.into_iter().collect(),
    )
}

fn fatal_option(profile: Profile, name: &str, value: &Value) -> Option<Vec<&'static str>> {
    match (name, value) {
        ("vsync", Value::String(_)) => Some(vec![]),
        ("blur-method", Value::String(method)) if !valid_blur(method) => Some(vec![]),
        ("sw-opti", _) if profile.requires_backend && profile.sw_opti => {
            Some(vec![BACKEND_REQUIRED, SW_OPTI])
        }
        ("shadow-exclude-reg", _) if profile.requires_backend => Some(vec![BACKEND_REQUIRED]),
        ("glx-swap-method", Value::String(_)) if profile.swap_removed => Some(vec![SWAP_REMOVED]),
        ("glx-use-gpushader4", _) if profile.shader_removed => Some(vec![SHADER_REMOVED]),
        _ => None,
    }
}

fn valid_blur(method: &str) -> bool {
    ["box", "dual_kawase", "gaussian", "kernel", "none"].contains(&method)
}

fn kind(note: &str) -> Evidence {
    Evidence::default().with_note(note)
}

fn located(setting: &Setting, note: impl Into<String>) -> Evidence {
    at(&setting.path, Some(setting.line)).with_note(note)
}

fn sequence(value: &Value) -> &[Setting] {
    match value {
        Value::Array(entries) | Value::List(entries) => entries,
        _ => &[],
    }
}

fn invalid_matches(setting: &Setting) -> impl Iterator<Item = &Setting> {
    sequence(&setting.value).iter().filter_map(|entry| {
        let Value::Group(group) = &entry.value else {
            return None;
        };
        let matched = group.setting("match")?;
        match &matched.value {
            Value::String(value) if !valid_match(value) => Some(matched),
            _ => None,
        }
    })
}

/// Finds an untyped property token outside quoted literals.
fn typeless_property(condition: &str) -> bool {
    let mut quote = Quoted::default();
    let mut word = false;
    for (index, ch) in condition.bytes().enumerate() {
        if quote.consume(ch) {
            word = false;
            continue;
        }
        if ch == b'@' && word {
            let tail = &condition.as_bytes()[index + 1..];
            let typed = tail.strip_prefix(b":").is_some_and(|tail| {
                tail.iter()
                    .copied()
                    .find(|ch| !ch.is_ascii_digit())
                    .is_some_and(|ch| ch.is_ascii_alphabetic())
            });
            if !typed {
                return true;
            }
        }
        word = ch.is_ascii_alphanumeric() || matches!(ch, b'_' | b'-');
    }
    false
}

fn valid_match(condition: &str) -> bool {
    if condition.trim().is_empty() {
        return false;
    }
    let mut quote = Quoted::default();
    let mut depth = 0;
    for ch in condition.bytes() {
        if quote.consume(ch) {
            continue;
        }
        match ch {
            b'(' => depth += 1,
            b')' if depth == 0 => return false,
            b')' => depth -= 1,
            _ => {}
        }
    }
    depth == 0 && quote.end.is_none()
}

#[derive(Default)]
struct Quoted {
    end: Option<u8>,
    escaped: bool,
}

impl Quoted {
    fn consume(&mut self, ch: u8) -> bool {
        if let Some(end) = self.end {
            if self.escaped {
                self.escaped = false;
            } else if ch == b'\\' {
                self.escaped = true;
            } else if ch == end {
                self.end = None;
            }
            return true;
        }
        if matches!(ch, b'\'' | b'"') {
            self.end = Some(ch);
            return true;
        }
        false
    }
}

pub(super) fn lock(world: &World, run: &mut CheckRun) -> Result<Vec<Finding>, CheckError> {
    let Some(model) = run.model(|| Model::read(world))?.as_ref() else {
        return Ok(Vec::new());
    };
    let Some(profile) = model.profile else {
        return Ok(Vec::new());
    };
    let Some(version) = model
        .packages
        .picom
        .as_ref()
        .and_then(|p| p.recorded_version())
    else {
        return Ok(Vec::new());
    };
    let threshold = Version::parse("12.5").expect("constant version");
    if !Version::parse(&format!("{}-0", upstream_version(version))).is_ok_and(|v| v >= threshold) {
        return Ok(Vec::new());
    }
    let mut out = Vec::new();
    for start in &model.starts {
        let Ok(config) = model.config(start) else {
            continue;
        };
        let Some(unredir) = config.setting("unredir-if-possible") else {
            continue;
        };
        let Some(vsync) = config.setting("vsync") else {
            continue;
        };
        if unredir.value != Value::Bool(true)
            || vsync.value != Value::Bool(true)
            || !installed(start, model, profile).is_empty()
        {
            continue;
        }
        let (kind_word, advice) = if model.in_home(&unredir.path) {
            (
                "user",
                format!("Set unredir-if-possible to false in {}.", unredir.path),
            )
        } else if model.look_config.as_deref() == Some(&unredir.path) {
            ("look", "Override the look's configuration with a home file that sets unredir-if-possible to false.".to_owned())
        } else if start.kind == Kind::Init {
            let home = world
                .inputs
                .in_home(USER_CONFIG)
                .unwrap_or_else(|| format!("~/{USER_CONFIG}"));
            (
                "packaged",
                format!(
                    "Use {home} to set unredir-if-possible to false. The init prefers that file to the packaged configuration."
                ),
            )
        } else {
            ("packaged", "Point the i3 start's --config at a file in the home that sets unredir-if-possible to false.".to_owned())
        };
        out.push(finding(
            PicomLock::ID, Severity::Warning, &[Session::I3],
            "Picom aborts on screen lock when unredir-if-possible and vsync are both enabled; restarting the compositor causes flicker.".to_owned(),
            vec![
                kind(kind_word), start.origin(), located(unredir, "unredir-if-possible = true"),
                located(vsync, "vsync = true"),
                model.packages.picom_evidence("the upstream version decides this check because no binary marker distinguishes the lock abort"),
            ],
            FixClass::ReportOnly, advice,
        ));
    }
    Ok(out)
}

const REMOVED_13: [&str; 8] = [
    "sw-opti",
    "glx-swap-method",
    "glx-use-gpushader4",
    "menu-opacity",
    "clear-shadow",
    "respect-prop-shadow",
    "vsync-aggressive",
    "glx-fshader-win",
];
const DEPRECATED_13: [&str; 3] = ["glx-no-stencil", "glx-no-rebind-pixmap", "resize-damage"];

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
enum OptionKind {
    Removed,
    Deprecated,
    Ignored,
}

impl OptionKind {
    fn name(self) -> &'static str {
        match self {
            Self::Removed => "removed",
            Self::Deprecated => "deprecated",
            Self::Ignored => "ignored",
        }
    }

    fn severity(self, profile: Profile, disruptive: bool) -> Severity {
        if disruptive || self == Self::Ignored || (self == Self::Deprecated && profile.is_13()) {
            Severity::Warning
        } else {
            Severity::Info
        }
    }
}

#[derive(Default)]
struct OptionGroup {
    decisions: Vec<Decision>,
    disruptive: bool,
}

pub(super) fn options(world: &World, run: &mut CheckRun) -> Result<Vec<Finding>, CheckError> {
    let Some(model) = run.model(|| Model::read(world))?.as_ref() else {
        return Ok(Vec::new());
    };
    let Some(profile) = model.profile else {
        return Ok(Vec::new());
    };
    let mut groups: BTreeMap<(String, OptionKind), OptionGroup> = BTreeMap::new();
    for read in model.configs.values() {
        let Ok(config) = read else { continue };
        let rules = config
            .setting("rules")
            .filter(|s| !sequence(&s.value).is_empty());
        let mut report = |category, at: &Setting, note, markers, disruptive| {
            let group = groups.entry((at.path.clone(), category)).or_default();
            let decision = Decision::setting(at, note, markers);
            if !group
                .decisions
                .iter()
                .any(|d| d.evidence == decision.evidence)
            {
                group.decisions.push(decision);
            }
            group.disruptive |= disruptive;
        };
        for (name, setting) in config.ordered() {
            if fatal_option(profile, name, &setting.value).is_some() {
                continue;
            }
            let integer_swap = name == "glx-swap-method" && setting.value == Value::Integer;
            if profile.is_13() && REMOVED_13.contains(&name) {
                let markers = if integer_swap {
                    vec![]
                } else {
                    vec![BACKEND_REQUIRED, SW_OPTI_ABSENT]
                };
                report(
                    OptionKind::Removed,
                    setting,
                    name,
                    markers,
                    name == "menu-opacity",
                );
            } else if integer_swap {
                report(OptionKind::Removed, setting, name, vec![], false);
            }
            let blur_method = match &setting.value {
                Value::Group(group) if name == "blur" => group.setting("method"),
                _ => None,
            };
            if let Some(method) = blur_method {
                if matches!(&method.value, Value::String(value) if !valid_blur(value)) {
                    report(OptionKind::Removed, method, "blur.method", vec![], true);
                }
            }
            let deprecated = match name {
                "sw-opti" if profile.requires_type => Some(vec![TYPE_REQUIRED]),
                "menu-opacity" | "clear-shadow" if profile.sw_opti => Some(vec![SW_OPTI]),
                "xinerama-shadow-crop" => Some(vec![]),
                name if profile.deprecation && DEPRECATED_13.contains(&name) => {
                    Some(vec![DEPRECATION])
                }
                _ => None,
            };
            if let Some(markers) = deprecated {
                report(OptionKind::Deprecated, setting, name, markers, false);
            }
            if rules.is_none() {
                continue;
            }
            if profile.requires_backend {
                if name == "wintypes" || OLD_LISTS.contains(&name) {
                    report(
                        OptionKind::Ignored,
                        setting,
                        name,
                        vec![BACKEND_REQUIRED],
                        false,
                    );
                }
                if name == "rules" && !profile.rules_fatal {
                    for matched in invalid_matches(setting) {
                        report(
                            OptionKind::Ignored,
                            matched,
                            "rules match",
                            vec![BACKEND_REQUIRED, RULES_FATAL_ABSENT],
                            false,
                        );
                    }
                }
            } else if name == "rules" {
                report(
                    OptionKind::Ignored,
                    setting,
                    name,
                    vec![BACKEND_REQUIRED_ABSENT],
                    false,
                );
            }
        }
    }
    let mut out = Vec::new();
    for ((path, category), mut group) in groups {
        group.decisions.sort_by_key(|d| d.evidence.line);
        let markers = deciding_markers(&group.decisions);
        let closing = if markers.is_empty() {
            "each picom build handles these options this way".to_owned()
        } else {
            markers
        };
        let mut evidence = vec![kind(category.name()), Evidence::file(&path)];
        evidence.extend(group.decisions.into_iter().map(|d| d.evidence));
        evidence.push(model.packages.picom_evidence(&closing));
        let message = match category {
            OptionKind::Removed => "Picom drops options or keeps its previous blur method",
            OptionKind::Deprecated => "Picom warns about deprecated options at startup",
            OptionKind::Ignored => "Picom ignores rules or settings overridden by rules",
        };
        let mut message = format!("{message} in {path}.");
        if profile.warning_box && matches!(category, OptionKind::Deprecated | OptionKind::Ignored) {
            message.push_str(&format!(" The {WARNING_BOX} window can block an immediate restart for about fifteen seconds."));
        }
        out.push(finding(
            PicomOptions::ID,
            category.severity(profile, group.disruptive),
            &[Session::I3],
            message,
            evidence,
            FixClass::ReportOnly,
            "Review the listed options for the installed picom.",
        ));
    }
    Ok(out)
}

const TARGETS: [(Profile, &str); 3] = [
    (
        Profile::PICOM_11,
        "picom 11.2.4 (libconfig 1.5; Ubuntu 24.04, Ubuntu 22.04, Debian 12)",
    ),
    (
        Profile::PICOM_12,
        "picom 12.5 (Debian 13, Ubuntu 25.10, Ubuntu 26.04)",
    ),
    (Profile::PICOM_13, "picom 13 (Fedora 44, Fedora 45)"),
];

fn portability_reasons(
    config: Result<&Config, &ReadError>,
    start: &Start,
    path: &str,
    target: Profile,
) -> Reasons {
    let mut reasons = refusal(config, start, Some(path), target);
    reasons.remove(&Reason::BadBackend);
    let rules = match config {
        Ok(config) if !target.requires_backend => config.setting("rules"),
        _ => None,
    };
    if let Some(rules) = rules.filter(|rules| !sequence(&rules.value).is_empty()) {
        reasons.insert(
            Reason::IgnoredRules,
            vec![Decision::setting(rules, "rules", vec![])],
        );
    }
    reasons
}

pub(super) fn portability(world: &World, run: &mut CheckRun) -> Result<Vec<Finding>, CheckError> {
    let Some(model) = run.model(|| Model::read(world))?.as_ref() else {
        return Ok(Vec::new());
    };
    let Some(profile) = model.profile else {
        return Ok(Vec::new());
    };
    let fs = &world.inputs.fs;
    let installed_group = if profile.is_13() {
        Some(Profile::PICOM_13)
    } else if profile.requires_backend {
        Some(Profile::PICOM_12)
    } else if profile.libconfig_15 {
        Some(Profile::PICOM_11)
    } else {
        None
    };
    let mut reads = BTreeMap::new();
    let mut files = BTreeMap::<String, BTreeMap<usize, BTreeMap<Reason, Vec<Evidence>>>>::new();
    for start in &model.starts {
        let Ok(config) = model.config(start) else {
            continue;
        };
        if !installed(start, model, profile).is_empty() {
            continue;
        }
        let mut seen = BTreeSet::new();
        for path in config.files() {
            let Some(real) = model.real_in_home(fs, path) else {
                continue;
            };
            if !seen.insert(real.clone()) {
                continue;
            }
            for (i, (target, _)) in TARGETS.iter().copied().enumerate() {
                if installed_group == Some(target) {
                    continue;
                }
                let read = reads.entry((path, i)).or_insert_with(|| {
                    picom::read_with_profile(fs, path, &model.dirs, target.reads_as())
                });
                let reasons = portability_reasons(read.as_ref(), start, path, target);
                if reasons.is_empty() {
                    continue;
                }
                let targets = files.entry(real.clone()).or_default().entry(i).or_default();
                for (reason, decisions) in reasons {
                    let places = targets.entry(reason).or_default();
                    for decision in decisions {
                        if !places.contains(&decision.evidence) {
                            places.push(decision.evidence);
                        }
                    }
                }
            }
        }
    }
    let mut out = Vec::new();
    for (path, targets) in files {
        let mut evidence = vec![kind("other-targets"), Evidence::file(&path)];
        for (i, reasons) in targets {
            let mut note = TARGETS[i].1.to_owned();
            for (reason, places) in reasons {
                let places: Vec<_> = places
                    .iter()
                    .filter_map(|place| {
                        let path = place.path.as_deref()?;
                        Some(
                            place
                                .line
                                .map_or_else(|| path.to_owned(), |line| format!("{path}:{line}")),
                        )
                    })
                    .collect();
                note.push_str(&format!("; {} {}", reason.name(), places.join(", ")));
            }
            evidence.push(kind(&note));
        }
        out.push(finding(
            PicomPortability::ID,
            Severity::Info,
            &[Session::I3],
            format!("Other Regolith targets refuse or read {path} differently."),
            evidence,
            FixClass::ReportOnly,
            "Review the listed differences before copying this file to another target.",
        ));
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn severity_follows_behavior_and_build() {
        for profile in [Profile::PICOM_11, Profile::PICOM_12, Profile::PICOM_13] {
            assert_eq!(
                OptionKind::Ignored.severity(profile, false),
                Severity::Warning
            );
            assert_eq!(OptionKind::Removed.severity(profile, false), Severity::Info);
            assert_eq!(
                OptionKind::Removed.severity(profile, true),
                Severity::Warning
            );
        }
        assert_eq!(
            OptionKind::Deprecated.severity(Profile::PICOM_12, false),
            Severity::Info
        );
        assert_eq!(
            OptionKind::Deprecated.severity(Profile::PICOM_13, false),
            Severity::Warning
        );
    }

    #[test]
    fn portability_reasons_preserve_the_report_order() {
        let reasons = [
            Reason::IgnoredRules,
            Reason::BadCondition,
            Reason::FatalOption,
            Reason::NoBackend,
            Reason::Unreadable,
        ];
        let ordered: BTreeMap<_, _> = reasons.into_iter().map(|reason| (reason, ())).collect();
        assert_eq!(
            ordered
                .keys()
                .map(|reason| reason.name())
                .collect::<Vec<_>>(),
            [
                "unreadable",
                "no-backend",
                "fatal-option",
                "bad-condition",
                "ignored-rules"
            ]
        );
    }

    #[test]
    fn conditions_only_judge_the_documented_forms() {
        for condition in ["_TEST@", "75:MY-PROP@ *?= 'text'"] {
            assert!(typeless_property(condition), "{condition}");
        }
        for condition in ["_TEST@:c", "_TEST@:32a", "name = '_TEST@'", "#@", "focused"] {
            assert!(!typeless_property(condition), "{condition}");
        }
        for condition in ["", "(", ")(x", "name = 'open"] {
            assert!(!valid_match(condition), "{condition}");
        }
        for condition in [
            "(focused || name = ')')",
            "otherwise unclassified",
            r#"name = "a\"b""#,
        ] {
            assert!(valid_match(condition), "{condition}");
        }
    }

    #[test]
    fn rule_match_evidence_points_at_the_invalid_condition() {
        use doctor_core::RootFs;
        use doctor_core::testutil::TempTree;

        let tree = TempTree::new();
        tree.file(
            "/picom.conf",
            "rules = (\n  1,\n  { shadow = false; },\n  { match = 1; },\n  { match = \"focused\"; },\n  { match = \"(\"; }\n);\n",
        );
        let fs = RootFs::new(tree.root()).unwrap();
        let dirs = picom::Dirs::new(None, None, None);
        let config = picom::read(&fs, "/picom.conf", &dirs).unwrap();
        let rules = config.setting("rules").unwrap();
        let matches: Vec<_> = invalid_matches(rules)
            .map(|setting| (setting.path.as_str(), setting.line))
            .collect();
        assert_eq!(matches, [("/picom.conf", 6)]);
        assert!(sequence(&Value::Integer).is_empty());
    }
}
