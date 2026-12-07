//! DISP-001: kanshi's monitor profiles, judged by
//! [`doctor_core::kanshi`] (sway, when kanshi or regolith-displayd is
//! installed).
//!
//! - error: the configuration, or a file it includes, is refused; a
//!   profile file directly under the profile folder's `profiles/` moves to
//!   `invalid-profiles/` there, where regolith-displayd keeps the profiles
//!   kanshi refuses;
//! - warning: an output criterion holding `<Unknown>`;
//! - warning: an include reaching outside the home, or into another home
//!   below `/home`;
//! - warning: `kanshi.path` names another folder while the configuration
//!   includes nothing from it.
//!
//! A missing configuration is not reported: regolith-displayd writes it at
//! login.

use doctor_core::fix::{Edit, FileEdit, Proposal, Repair};
use doctor_core::kanshi::Kanshi;
use doctor_core::{CheckError, FileKind, FixClass, Session, Severity};

use crate::desktop::{Desktop, at, desktop_checks, finding};

/// The configuration the session's kanshi unit reads, inside the home.
pub const CONFIG: &str = ".config/regolith3/kanshi/config";

/// The default profile folder, inside the home.
const PROFILE_FOLDER: &str = ".config/regolith3/kanshi";

const SWAY: &[Session] = &[Session::Sway];

desktop_checks! {
    /// DISP-001: kanshi profiles kanshi refuses or cannot match. See
    /// `docs/checks/DISP-001.md`.
    KanshiProfiles = Disp 1, Guided, SWAY, files: true, commands: false, "Stale or broken kanshi profiles", evaluate;
}

/// A path with `.` and `..` components and repeated slashes removed.
fn normalize(path: &str) -> String {
    let mut parts: Vec<&str> = Vec::new();
    for part in path.split('/') {
        match part {
            "" | "." => {}
            ".." => {
                parts.pop();
            }
            part => parts.push(part),
        }
    }
    format!("/{}", parts.join("/"))
}

fn within(path: &str, folder: &str) -> bool {
    let folder = folder.trim_end_matches('/');
    path.strip_prefix(folder)
        .is_some_and(|rest| rest.starts_with('/'))
}

fn evaluate(desktop: &mut Desktop<'_>) -> Result<Vec<Proposal>, CheckError> {
    let Some(home) = desktop.home().map(str::to_owned) else {
        return Ok(Vec::new());
    };
    if !desktop.installed(Session::Sway)
        || !(desktop.has_package("kanshi")? || desktop.has_package("regolith-displayd")?)
    {
        return Ok(Vec::new());
    }
    let config = format!("{home}/{CONFIG}");
    let fs = &desktop.cx.fs;
    let Some(kanshi) = Kanshi::load(fs, &config, Some(&home))? else {
        return Ok(Vec::new());
    };
    let default_folder = format!("{home}/{PROFILE_FOLDER}");
    let folder =
        normalize(&desktop.expand_home(desktop.resources.value_or("kanshi.path", &default_folder)));
    let profiles = format!("{folder}/profiles");
    let mut out = Vec::new();

    for refusal in &kanshi.refusals {
        let name = refusal
            .path
            .strip_prefix(&format!("{profiles}/"))
            .filter(|name| !name.contains('/'));
        let movable = name.is_some()
            && fs.kind(&refusal.path)? == FileKind::File
            && desktop.in_home(&refusal.path)
            && desktop.in_home(&folder);
        let (repair, fix) = match name.filter(|_| movable) {
            Some(name) => {
                let to = format!("{folder}/invalid-profiles/{name}");
                (
                    Repair::Edits(vec![FileEdit {
                        path: refusal.path.clone(),
                        edit: Edit::Move { to: to.clone() },
                    }]),
                    format!(
                        "Move the profile to {to}, where regolith-displayd keeps refused profiles, and correct it there."
                    ),
                )
            }
            None => (
                Repair::None,
                "Correct the line; kanshi reads nothing until every file is accepted.".to_owned(),
            ),
        };
        let mut evidence = vec![at(&refusal.path, refusal.line, refusal.message.clone())];
        if refusal.path != kanshi.config {
            evidence.push(at(&kanshi.config, None, "the configuration kanshi reads"));
        }
        out.push(Proposal {
            finding: finding(
                KanshiProfiles::ID,
                Severity::Error,
                FixClass::Guided,
                SWAY,
                format!(
                    "kanshi refuses {}: {}; no monitor is arranged until it is corrected",
                    refusal.path, refusal.message
                ),
                evidence,
                fix,
            ),
            repair,
        });
    }

    for criterion in kanshi
        .criteria
        .iter()
        .filter(|c| c.name.contains("<Unknown>"))
    {
        let scope = match &criterion.profile {
            Some(profile) => format!("profile {profile}"),
            None => "a global output".to_owned(),
        };
        out.push(Proposal::manual(finding(
            KanshiProfiles::ID,
            Severity::Warning,
            FixClass::Guided,
            SWAY,
            format!(
                "The output \"{}\" of {scope} names an unidentified monitor, which never matches a connected screen",
                criterion.name
            ),
            vec![at(&criterion.path, Some(criterion.line), format!("output \"{}\"", criterion.name))],
            "Use the connector name (such as eDP-1) or the make, model and serial the compositor reports.",
        )));
    }

    for include in &kanshi.includes {
        let outside: Vec<&String> = include
            .targets
            .iter()
            .filter(|t| t.starts_with('/') && !within(&normalize(t), &home))
            .collect();
        if outside.is_empty() {
            continue;
        }
        let other_home = outside.iter().any(|t| within(&normalize(t), "/home"));
        let what = if other_home {
            "into another user's home"
        } else {
            "outside the home"
        };
        let mut evidence = vec![at(
            &include.path,
            Some(include.line),
            format!("include {}", include.written),
        )];
        evidence.extend(outside.iter().map(|t| at(t, None, "included")));
        out.push(Proposal::manual(finding(
            KanshiProfiles::ID,
            Severity::Warning,
            FixClass::Guided,
            SWAY,
            format!("The kanshi include {} reaches {what}", include.written),
            evidence,
            "Keep the profiles you use in your own kanshi folder and include them from there.",
        )));
    }

    if normalize(&folder) != normalize(&default_folder)
        && !kanshi.files.iter().any(|f| within(&normalize(f), &folder))
    {
        // The folder differs from the default only when kanshi.path is set.
        let mut evidence: Vec<_> = desktop
            .resources
            .get("kanshi.path")
            .map(|assignment| {
                at(
                    &assignment.path,
                    Some(assignment.line),
                    format!("kanshi.path: {}", assignment.value),
                )
            })
            .into_iter()
            .collect();
        evidence.push(at(&kanshi.config, None, "the configuration kanshi reads"));
        out.push(Proposal::manual(finding(
            KanshiProfiles::ID,
            Severity::Warning,
            FixClass::Guided,
            SWAY,
            format!(
                "kanshi.path points at {folder}, where regolith-displayd saves profiles, but {} includes nothing from there",
                kanshi.config
            ),
            evidence,
            format!("Add `include {folder}/profiles/*` to {}.", kanshi.config),
        )));
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    use doctor_core::testutil::TempTree;
    use doctor_core::{Check, Context, RootFs};

    const HOME: &str = "/home/user";
    const KANSHI: &str = "/home/user/.config/regolith3/kanshi";

    /// A sway system with `packages` installed and the user's home.
    fn tree(packages: &[&str]) -> TempTree {
        let t = TempTree::new();
        let status: String = packages
            .iter()
            .map(|p| {
                format!(
                    "Package: {p}\nStatus: install ok installed\nArchitecture: all\nVersion: 1\n\n"
                )
            })
            .collect();
        t.file("/var/lib/dpkg/status", status)
            .file(
                "/usr/share/wayland-sessions/regolith-wayland.desktop",
                "[Desktop Entry]\nName=Regolith on Wayland\n",
            )
            .dir(HOME);
        t
    }

    fn proposals(t: &TempTree) -> Vec<Proposal> {
        let mut cx = Context::new(RootFs::new(t.root()).unwrap());
        cx.home = Some(HOME.into());
        KanshiProfiles.fixes(&cx).unwrap()
    }

    fn shown(t: &TempTree) -> Vec<String> {
        crate::shown::proposals(&proposals(t))
    }

    const FIX_LINE: &str = "Correct the line; kanshi reads nothing until every file is accepted.";

    #[test]
    fn a_refused_profile_moves_to_invalid_profiles_and_a_refused_configuration_is_corrected() {
        let t = tree(&["kanshi"]);
        t.file(
            &format!("{KANSHI}/config"),
            "include ~/.config/regolith3/kanshi/profiles/*\n",
        )
        .file(
            &format!("{KANSHI}/profiles/good"),
            "profile g {\n  output eDP-1 enable\n}\n",
        )
        .file(
            &format!("{KANSHI}/profiles/bad"),
            "profile q {\n  frobnicate\n}\n",
        );
        assert_eq!(
            shown(&t),
            [format!(
                "Error kanshi refuses {KANSHI}/profiles/bad: unknown directive 'frobnicate' in profile 'q'; no monitor is arranged until it is corrected\n  at {KANSHI}/profiles/bad:2 unknown directive 'frobnicate' in profile 'q'\n  at {KANSHI}/config the configuration kanshi reads\n  fix Guided: Move the profile to {KANSHI}/invalid-profiles/bad, where regolith-displayd keeps refused profiles, and correct it there.\n  repair Edits([FileEdit {{ path: \"{KANSHI}/profiles/bad\", edit: Move {{ to: \"{KANSHI}/invalid-profiles/bad\" }} }}])"
            )]
        );
        // The configuration itself: corrected where it is, no second place.
        let t = tree(&["kanshi"]);
        t.file(&format!("{KANSHI}/config"), "output eDP-1 scale\n");
        assert_eq!(
            shown(&t),
            [format!(
                "Error kanshi refuses {KANSHI}/config: the output parameter 'scale' needs a value; no monitor is arranged until it is corrected\n  at {KANSHI}/config:1 the output parameter 'scale' needs a value\n  fix Guided: {FIX_LINE}\n  repair None"
            )]
        );
    }

    #[test]
    fn unknown_monitors_includes_out_of_the_home_and_an_unused_profile_folder() {
        let t = tree(&["regolith-displayd"]);
        t.file(
            &format!("{KANSHI}/config"),
            "include ~/.config/regolith3/kanshi/profiles/*\ninclude /etc/kanshi/shared\ninclude /home/other/kanshi\noutput '<Unknown> X 1' enable\nprofile p {\n  output '<Unknown> Y 2' enable\n}\n",
        )
        .file(&format!("{KANSHI}/profiles/bad"), "profile q {\n  frobnicate\n}\n")
        .file("/etc/kanshi/shared", "profile s {\n output eDP-1 enable\n}\n")
        .file("/home/other/kanshi", "profile o {\n output eDP-1 enable\n}\n")
        .file("/home/user/.config/regolith3/Xresources", "kanshi.path: ~/screens\n");
        let keep = "fix Guided: Keep the profiles you use in your own kanshi folder and include them from there.\n  repair None";
        let unknown = "fix Guided: Use the connector name (such as eDP-1) or the make, model and serial the compositor reports.\n  repair None";
        // The refused profile is not in kanshi.path's folder, so it is not
        // moved.
        assert_eq!(
            shown(&t),
            [
                format!(
                    "Error kanshi refuses {KANSHI}/profiles/bad: unknown directive 'frobnicate' in profile 'q'; no monitor is arranged until it is corrected\n  at {KANSHI}/profiles/bad:2 unknown directive 'frobnicate' in profile 'q'\n  at {KANSHI}/config the configuration kanshi reads\n  fix Guided: {FIX_LINE}\n  repair None"
                ),
                format!(
                    "Warning The output \"<Unknown> X 1\" of a global output names an unidentified monitor, which never matches a connected screen\n  at {KANSHI}/config:4 output \"<Unknown> X 1\"\n  {unknown}"
                ),
                format!(
                    "Warning The output \"<Unknown> Y 2\" of profile p names an unidentified monitor, which never matches a connected screen\n  at {KANSHI}/config:6 output \"<Unknown> Y 2\"\n  {unknown}"
                ),
                format!(
                    "Warning The kanshi include /etc/kanshi/shared reaches outside the home\n  at {KANSHI}/config:2 include /etc/kanshi/shared\n  at /etc/kanshi/shared included\n  {keep}"
                ),
                format!(
                    "Warning The kanshi include /home/other/kanshi reaches into another user's home\n  at {KANSHI}/config:3 include /home/other/kanshi\n  at /home/other/kanshi included\n  {keep}"
                ),
                format!(
                    "Warning kanshi.path points at /home/user/screens, where regolith-displayd saves profiles, but {KANSHI}/config includes nothing from there\n  at /home/user/.config/regolith3/Xresources:1 kanshi.path: ~/screens\n  at {KANSHI}/config the configuration kanshi reads\n  fix Guided: Add `include /home/user/screens/profiles/*` to {KANSHI}/config.\n  repair None"
                ),
            ]
        );
        // A kanshi.path folder the configuration includes from is fine.
        t.file(
            &format!("{KANSHI}/config"),
            "include ~/screens/profiles/*\n",
        )
        .file(
            "/home/user/screens/profiles/a",
            "profile a {\n output eDP-1 enable\n}\n",
        );
        assert!(proposals(&t).is_empty());
    }

    #[test]
    fn nothing_is_judged_without_sway_kanshi_a_configuration_or_a_home() {
        let broken = "output eDP-1 scale\n";
        // Healthy, and with the configuration missing.
        let t = tree(&["kanshi"]);
        assert!(proposals(&t).is_empty());
        t.file(
            &format!("{KANSHI}/config"),
            "profile a {\n  output eDP-1 enable\n}\n",
        );
        assert!(proposals(&t).is_empty());
        // Neither kanshi nor regolith-displayd installed.
        let t = tree(&["sway"]);
        t.file(&format!("{KANSHI}/config"), broken);
        assert!(proposals(&t).is_empty());
        // No sway session.
        let t = tree(&["kanshi"]);
        t.file(&format!("{KANSHI}/config"), broken);
        std::fs::remove_file(t.path("/usr/share/wayland-sessions/regolith-wayland.desktop"))
            .unwrap();
        assert!(proposals(&t).is_empty());
        // No home.
        let t = tree(&["kanshi"]);
        t.file(&format!("{KANSHI}/config"), broken);
        let cx = Context::new(RootFs::new(t.root()).unwrap());
        assert!(KanshiProfiles.fixes(&cx).unwrap().is_empty());
    }

    #[test]
    fn paths_normalize() {
        assert_eq!(normalize("/home/u/./a//b/../c"), "/home/u/a/c");
        assert!(within("/home/u/a", "/home/u"));
        assert!(!within("/home/user2/a", "/home/u"));
    }
}
