//! Effective on-disk UPower settings and deviations from the requested policy.

use std::collections::BTreeMap;
use std::path::Path;

use doctor_core::gsettings::keyfile::{self, Entry};
use doctor_core::{Evidence, FileKind, FsError, RootFs, Severity};

use super::{Build, Group, Issue};
use crate::power::{keys::sleep_boolean, logind};

const MAIN: &str = "/etc/UPower/UPower.conf";
const DROPINS: &str = "/etc/UPower/UPower.conf.d";
const USE_PERCENTAGE: &str = "UsePercentageForPolicy";
const ALLOW_RISKY: &str = "AllowRiskyCriticalPowerAction";
const CRITICAL_ACTION: &str = "CriticalPowerAction";
const ALLOW_SUSPEND: &str = "AllowSuspend";
const ALLOW_HIBERNATION: &str = "AllowHibernation";
const ALLOW_HYBRID_SLEEP: &str = "AllowHybridSleep";

type Entries = Vec<(String, Entry)>;

struct Setting {
    entry: Entry,
    path: String,
}

impl Setting {
    fn evidence(&self, key: &str) -> Evidence {
        Evidence::file(&self.path)
            .at_line(self.entry.line)
            .with_note(format!("{key} = {}", self.entry.value))
    }
}

#[derive(Default)]
struct SleepPolicy(BTreeMap<&'static str, logind::Assignment>);

impl SleepPolicy {
    fn read(fs: &RootFs) -> Result<Self, FsError> {
        Ok(Self(logind::assignments(
            fs,
            "sleep.conf",
            "Sleep",
            &[ALLOW_SUSPEND, ALLOW_HIBERNATION, ALLOW_HYBRID_SLEEP],
            |value| sleep_boolean(value).is_some(),
        )?))
    }

    fn barred(&self, key: &str) -> Option<&logind::Assignment> {
        self.0
            .get(key)
            .filter(|a| sleep_boolean(&a.value) == Some(false))
    }

    fn veto(&self, action: Action) -> Option<&logind::Assignment> {
        match action {
            Action::Suspend => self.barred(ALLOW_SUSPEND),
            Action::Hibernate => self.barred(ALLOW_HIBERNATION),
            Action::HybridSleep if self.0.contains_key(ALLOW_HYBRID_SLEEP) => {
                self.barred(ALLOW_HYBRID_SLEEP)
            }
            Action::HybridSleep => self
                .barred(ALLOW_SUSPEND)
                .or_else(|| self.barred(ALLOW_HIBERNATION)),
            _ => None,
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Action {
    Suspend,
    HybridSleep,
    Hibernate,
    PowerOff,
    Sleep,
    Auto,
    Ignore,
}

impl Action {
    fn name(self) -> &'static str {
        match self {
            Self::Suspend => "Suspend",
            Self::HybridSleep => "HybridSleep",
            Self::Hibernate => "Hibernate",
            Self::PowerOff => "PowerOff",
            Self::Sleep => "Sleep",
            Self::Auto => "Auto",
            Self::Ignore => "Ignore",
        }
    }
}

impl Group {
    fn accept(self, name: &str, risky: bool) -> Option<Action> {
        use Action::*;
        match name {
            "HybridSleep" => Some(HybridSleep),
            "Hibernate" => Some(Hibernate),
            "PowerOff" => Some(PowerOff),
            "Suspend" if self != Self::G1 && risky => Some(Suspend),
            "Ignore" if self != Self::G1 && risky => Some(Ignore),
            "Sleep" | "Auto" if self == Self::G3 => Some(Sleep),
            "Auto" if self == Self::G4 => Some(Auto),
            _ => None,
        }
    }

    fn fallback(self, action: Action, sleep: &SleepPolicy) -> Action {
        use Action::*;
        let order: &[Action] = match self {
            Self::G1 => &[HybridSleep, Hibernate, PowerOff],
            Self::G2 => &[Suspend, HybridSleep, Hibernate, PowerOff],
            Self::G3 => &[Suspend, HybridSleep, Hibernate, PowerOff, Sleep, Ignore],
            Self::G4 if action == Suspend => &[Suspend, HybridSleep, Hibernate, PowerOff, Ignore],
            Self::G4 => &[HybridSleep, Hibernate, PowerOff, Suspend, Ignore],
        };
        order
            .iter()
            .copied()
            .skip_while(|candidate| *candidate != action)
            .find(|candidate| sleep.veto(*candidate).is_none())
            .unwrap_or(action)
    }
}

fn glib_bool(value: &str) -> bool {
    matches!(value, "true" | "1")
}

fn number(value: &str, fractional: bool) -> i64 {
    if fractional {
        if let Some((whole, _)) = value.split_once('.') {
            if value.parse::<f64>().is_ok() {
                return whole.parse().unwrap_or(0);
            }
        }
    }
    value.parse().unwrap_or(0)
}

fn valid_thresholds([low, critical, action]: [i64; 3], percentages: bool) -> bool {
    low > critical && critical > action && (!percentages || low < 100)
}

fn read_group(fs: &RootFs, path: &Path) -> Result<Option<Entries>, FsError> {
    Ok(fs
        .read(path)?
        .and_then(|bytes| String::from_utf8(bytes).ok())
        .and_then(|text| keyfile::parse_entries(&text)?.remove("UPower")))
}

fn valid_dropin(name: &[u8]) -> bool {
    let Some(stem) = name.strip_suffix(b".conf") else {
        return false;
    };
    matches!(stem, [first, second, b'-', rest @ ..]
        if first.is_ascii_digit() && second.is_ascii_digit()
            && rest.iter().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-')))
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Ignored {
    Unsupported,
    Name,
    NoMain,
    Unreadable,
    UnsetKey,
}

impl Ignored {
    fn note(self) -> &'static str {
        match self {
            Self::Unsupported => "unsupported",
            Self::Name => "name",
            Self::NoMain => "no-main-file",
            Self::Unreadable => "unreadable",
            Self::UnsetKey => "unset-key",
        }
    }
}

fn apply_dropin(
    build: Build,
    name: &[u8],
    settings: Option<&mut BTreeMap<String, Setting>>,
    path: &str,
    read: impl FnOnce() -> Result<Option<Entries>, FsError>,
) -> Result<(Option<Ignored>, Vec<Evidence>), FsError> {
    let mut unused = Vec::new();
    let reason = if !build.dropins {
        Some(Ignored::Unsupported)
    } else if !valid_dropin(name) {
        Some(Ignored::Name)
    } else if let Some(settings) = settings {
        if let Some(entries) = read()? {
            for (key, entry) in entries {
                if let Some(setting) = settings.get_mut(&key) {
                    *setting = Setting {
                        entry,
                        path: path.to_owned(),
                    };
                } else {
                    unused.push(Evidence::file(path).at_line(entry.line).with_note(key));
                }
            }
            (!unused.is_empty()).then_some(Ignored::UnsetKey)
        } else {
            Some(Ignored::Unreadable)
        }
    } else {
        Some(Ignored::NoMain)
    };
    Ok((reason, unused))
}

fn issues_for_settings(
    group: Group,
    settings: &BTreeMap<String, Setting>,
    fs: &RootFs,
    issues: &mut Vec<Issue>,
) -> Result<(), FsError> {
    let value = |key| settings.get(key).map_or("", |s| s.entry.value.as_str());
    let percentages_active = glib_bool(value(USE_PERCENTAGE));
    for (percentages, keys, default) in [
        (
            true,
            ["PercentageLow", "PercentageCritical", "PercentageAction"],
            "20/5/2",
        ),
        (
            false,
            ["TimeLow", "TimeCritical", "TimeAction"],
            "1200/300/120",
        ),
    ] {
        let fractional = percentages && group != Group::G1;
        if valid_thresholds(keys.map(|key| number(value(key), fractional)), percentages) {
            continue;
        }
        let state = if percentages == percentages_active {
            "active"
        } else {
            "inactive"
        };
        let units = if percentages {
            "percentage"
        } else {
            "remaining time"
        };
        let mut evidence = vec![Evidence::file(MAIN)];
        evidence.extend(
            keys.iter()
                .filter_map(|key| settings.get(*key).map(|s| s.evidence(key))),
        );
        issues.push(Issue {
            kind: "thresholds-reset",
            severity: Severity::Warning,
            message: format!("UPower resets the {units} thresholds to {default} ({state})"),
            evidence,
        });
    }
    let Some(action) = settings.get(CRITICAL_ACTION) else {
        return Ok(());
    };
    let configured = &action.entry.value;
    let effective = match group.accept(configured, glib_bool(value(ALLOW_RISKY))) {
        Some(action) => action,
        None => {
            issues.push(Issue {
                kind: "action-replaced",
                severity: Severity::Warning,
                message: format!("UPower replaces {configured} with HybridSleep"),
                evidence: vec![
                    action.evidence(CRITICAL_ACTION),
                    Evidence::default()
                        .with_note(format!("Configured {configured}, effective HybridSleep")),
                ],
            });
            Action::HybridSleep
        }
    };
    if matches!(
        effective,
        Action::Suspend | Action::Hibernate | Action::HybridSleep
    ) {
        let sleep = SleepPolicy::read(fs)?;
        if let Some(veto) = sleep.veto(effective) {
            let selected = group.fallback(effective, &sleep);
            issues.push(Issue {
                kind: "action-unavailable",
                severity: Severity::Warning,
                message: format!(
                    "Sleep policy forbids {}; UPower selects {}",
                    effective.name(),
                    selected.name()
                ),
                evidence: vec![action.evidence(CRITICAL_ACTION), veto.evidence()],
            });
        }
    }
    Ok(())
}

pub(super) fn read(fs: &RootFs, build: Build) -> Result<Vec<Issue>, FsError> {
    let mut settings = read_group(fs, Path::new(MAIN))?.map(|entries| {
        entries
            .into_iter()
            .map(|(key, entry)| {
                (
                    key,
                    Setting {
                        entry,
                        path: MAIN.to_owned(),
                    },
                )
            })
            .collect()
    });
    let mut issues = Vec::new();
    for name in fs.read_dir_names(DROPINS)? {
        if !name.as_encoded_bytes().ends_with(b".conf") {
            continue;
        }
        let path = Path::new(DROPINS).join(&name);
        if fs.kind(&path)? == FileKind::Dir {
            continue;
        }
        let (reason, unused) = apply_dropin(
            build,
            name.as_encoded_bytes(),
            settings.as_mut(),
            &path.to_string_lossy(),
            || read_group(fs, &path),
        )?;
        if let Some(reason) = reason {
            let path = path.to_string_lossy();
            let mut evidence = vec![
                Evidence::file(path.as_ref()),
                Evidence::file(path.as_ref()).with_note(reason.note()),
            ];
            evidence.extend(unused);
            issues.push(Issue {
                kind: "dropins-ignored",
                severity: Severity::Info,
                message: format!("UPower ignores configuration in {path}"),
                evidence,
            });
        }
    }
    if let Some(settings) = settings {
        issues_for_settings(build.group, &settings, fs, &mut issues)?;
    }
    Ok(issues)
}

#[cfg(test)]
mod tests {
    use super::*;
    use doctor_core::testutil::TempTree;

    #[test]
    fn upower_numbers_and_flags_follow_glib_conversions() {
        for value in ["true", "1"] {
            assert!(glib_bool(value));
        }
        for value in ["yes", "on", "True", "false", "0", ""] {
            assert!(!glib_bool(value));
        }
        assert_eq!(number("13.4", false), 0);
        assert_eq!(number("13.4", true), 13);
        assert_eq!(number("-13.4", true), -13);
        assert_eq!(number("13.percent", true), 0);
        assert_eq!(number("13", false), 13);
        assert!(valid_thresholds([32, 8, 0], true));
        assert!(!valid_thresholds([100, 8, 3], true));
        assert!(!valid_thresholds([32, 8, 8], false));
    }

    #[test]
    fn threshold_diagnostics_distinguish_selected_and_unused_sets() {
        let tree = TempTree::new();
        tree.file(MAIN, "[UPower]\nUsePercentageForPolicy=1\nPercentageLow=100\nTimeLow=85\nTimeCritical=91\nTimeAction=39\n");
        let fs = RootFs::new(tree.root()).unwrap();
        let issues = read(
            &fs,
            Build {
                group: Group::G2,
                dropins: true,
            },
        )
        .unwrap();
        let messages: Vec<_> = issues
            .iter()
            .map(|issue| (issue.kind, issue.message.as_str()))
            .collect();
        assert_eq!(
            messages,
            [
                (
                    "thresholds-reset",
                    "UPower resets the percentage thresholds to 20/5/2 (active)"
                ),
                (
                    "thresholds-reset",
                    "UPower resets the remaining time thresholds to 1200/300/120 (inactive)"
                ),
            ]
        );
    }

    #[test]
    fn build_generations_accept_different_critical_action_names() {
        use Action::*;
        for group in [Group::G1, Group::G2, Group::G3, Group::G4] {
            assert_eq!(group.accept("HybridSleep", false), Some(HybridSleep));
            assert_eq!(group.accept("Hibernate", false), Some(Hibernate));
            assert_eq!(group.accept("PowerOff", false), Some(PowerOff));
            for (name, action) in [("Suspend", Suspend), ("Ignore", Ignore)] {
                assert_eq!(
                    group.accept(name, true),
                    (group != Group::G1).then_some(action)
                );
                assert_eq!(group.accept(name, false), None);
            }
            assert_eq!(
                group.accept("Sleep", false),
                (group == Group::G3).then_some(Sleep)
            );
            assert_eq!(
                group.accept("Auto", false),
                match group {
                    Group::G3 => Some(Sleep),
                    Group::G4 => Some(Auto),
                    _ => None,
                }
            );
            assert_eq!(group.accept("HYBRIDsleep", true), None);
        }
        for (group, configured, canonical) in [
            (Group::G3, "Auto", "Sleep"),
            (Group::G4, "Auto", "Auto"),
            (Group::G2, "Ignore", "Ignore"),
        ] {
            assert_eq!(
                group.accept(configured, true).map(Action::name),
                Some(canonical)
            );
        }
    }

    #[test]
    fn hybrid_sleep_uses_explicit_permission_before_defaults() {
        use Action::*;
        let tree = TempTree::new();
        let fs = RootFs::new(tree.root()).unwrap();
        assert!(SleepPolicy::read(&fs).unwrap().veto(HybridSleep).is_none());
        tree.file("/etc/systemd/sleep.conf", "[Sleep]\nAllowSuspend=no\n");
        tree.file(
            "/etc/systemd/sleep.conf.d/26-suspend-override.conf",
            "[Sleep]\nAllowSuspend=maybe\n",
        );
        let sleep = SleepPolicy::read(&fs).unwrap();
        assert_eq!(sleep.veto(HybridSleep).unwrap().value, "no");
        for (group, start) in [
            (Group::G1, HybridSleep),
            (Group::G2, Suspend),
            (Group::G3, Suspend),
            (Group::G4, Suspend),
        ] {
            assert_eq!(group.fallback(start, &sleep), Hibernate);
        }
        tree.file(
            "/etc/systemd/sleep.conf.d/41-hybrid-mode.conf",
            "[Sleep]\nAllowHybridSleep=yes\nAllowHibernation=no\n",
        );
        let sleep = SleepPolicy::read(&fs).unwrap();
        assert_eq!(Group::G4.fallback(Suspend, &sleep), HybridSleep);
        assert_eq!(Group::G4.fallback(Hibernate, &sleep), PowerOff);
        assert!(sleep.veto(Sleep).is_none());
    }

    #[test]
    fn ignored_overlays_keep_line_numbers_and_classify_before_loading() {
        let supported = Build {
            group: Group::G2,
            dropins: true,
        };
        let unsupported = Build {
            dropins: false,
            ..supported
        };
        for (build, name, reason) in [
            (
                unsupported,
                b"overlay.conf".as_slice(),
                Ignored::Unsupported,
            ),
            (supported, b"6-policy.conf", Ignored::Name),
            (supported, b"24-policy.conf", Ignored::NoMain),
        ] {
            let (actual, _) = apply_dropin(build, name, None, "overlay path", || {
                panic!("rejected overlay must stay unread")
            })
            .unwrap();
            assert_eq!(actual, Some(reason));
        }
        assert!(valid_dropin(b"06-.conf"));
        assert!(valid_dropin(b"12-k_F-M8.conf"));
        assert!(!valid_dropin(b"12-extra+.conf"));
        assert!(!valid_dropin(b"12-extra.txt"));
        let mut settings = BTreeMap::new();
        let (reason, _) = apply_dropin(
            supported,
            b"24-policy.conf",
            Some(&mut settings),
            "overlay path",
            || Ok(None),
        )
        .unwrap();
        assert_eq!(reason, Some(Ignored::Unreadable));
        let entries = keyfile::parse_entries("[UPower]\nSpare=15\nSpare=24\n")
            .unwrap()
            .remove("UPower");
        let (reason, unused) = apply_dropin(
            supported,
            b"24-policy.conf",
            Some(&mut settings),
            "overlay path",
            || Ok(entries),
        )
        .unwrap();
        assert_eq!(reason, Some(Ignored::UnsetKey));
        assert_eq!(
            unused.iter().map(|item| item.line).collect::<Vec<_>>(),
            [Some(2), Some(3)]
        );
        assert!(settings.is_empty());
    }

    #[test]
    fn mixed_case_overlay_names_apply_later_assignments_last() {
        let tree = TempTree::new();
        tree.file(MAIN, "[UPower]\nPercentageLow=25\nPercentageCritical=7\nPercentageAction=3\nTimeLow=145\nTimeCritical=95\nTimeAction=25\n");
        tree.file(
            "/etc/UPower/UPower.conf.d/59-zeta.conf",
            "[UPower]\nReserve=2\nPercentageAction=9\n",
        );
        tree.file(
            "/etc/UPower/UPower.conf.d/59-Alpha.conf",
            "[UPower]\nPercentageAction=4\n",
        );
        let fs = RootFs::new(tree.root()).unwrap();
        let issues = read(
            &fs,
            Build {
                group: Group::G2,
                dropins: true,
            },
        )
        .unwrap();
        assert_eq!(
            issues.iter().map(|issue| issue.kind).collect::<Vec<_>>(),
            ["dropins-ignored", "thresholds-reset"]
        );
        assert_eq!(issues[0].evidence[1].note.as_deref(), Some("unset-key"));
        assert_eq!(issues[0].evidence[2].line, Some(2));
    }
}
