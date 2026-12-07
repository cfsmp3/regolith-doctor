//! LOOK-004: font families the configuration names that fontconfig does
//! not have.
//!
//! Per session, the families come from the resources whose key ends in a
//! `font` component or in `font_name`, with the session's resolved values,
//! and from the `font` directives of the session's configuration. Each
//! value is read as a Pango font description (see [`doctor_core::fonts`]);
//! `fc-match` then answers each family once.

use std::collections::BTreeMap;
use std::path::Path;

use doctor_core::fix::{Command, Proposal, Repair};
use doctor_core::fonts;
use doctor_core::installed::PackageSystem;
use doctor_core::spawn::{self, RunError};
use doctor_core::wm::World;
use doctor_core::xres::session::{self, HomeFiles};
use doctor_core::{Context, Evidence, Finding, FixClass, Session, Severity};

use super::MissingFont;
use crate::data::{self, FedoraFont};
use crate::packager::Packager;

/// A family a session names and every place naming it.
struct Named {
    family: String,
    places: Vec<Evidence>,
}

/// What fontconfig answers for a family: `None` when the family is
/// installed or when `fc-match` gave no usable answer, else the family it
/// fell back to (empty when it named none).
type Answer = Option<String>;

pub(super) fn missing(cx: &Context) -> Result<Vec<Proposal>, RunError> {
    let home = cx.home.as_deref().and_then(Path::to_str);
    let world = World::read(&cx.fs, home);
    let home_files = home.map(HomeFiles::new);
    let packager = Packager::of(&cx.fs);
    let mut answers: BTreeMap<String, Answer> = BTreeMap::new();
    let mut proposals = Vec::new();
    for session in [Session::I3, Session::Sway] {
        if !world.is_installed(session) {
            continue;
        }
        for named in names(cx, &world, home_files.as_ref(), session) {
            let key = fonts::fold_family(&named.family);
            let answer = match answers.get(&key) {
                Some(answer) => answer.clone(),
                None => {
                    let answer = ask(&named.family, home)?;
                    answers.insert(key, answer.clone());
                    answer
                }
            };
            if let Some(fallback) = answer {
                proposals.push(proposal(session, named, &fallback, packager));
            }
        }
    }
    Ok(proposals)
}

/// The families a session names, in reading order: the resources first,
/// by key, then the configuration's `font` lines. Generic families are
/// left out; names that differ only in case and blanks are one family.
fn names(cx: &Context, world: &World, home: Option<&HomeFiles>, session: Session) -> Vec<Named> {
    let mut places: Vec<(String, Evidence)> = Vec::new();
    let resolved = session::resolve(&cx.fs, home, session);
    for entry in resolved.db.entries() {
        let definition = &entry.definition;
        let (Ok(name), Ok(value)) = (
            std::str::from_utf8(&definition.name),
            std::str::from_utf8(&definition.value),
        ) else {
            continue;
        };
        if !is_font_key(name) || value.trim().is_empty() {
            continue;
        }
        let evidence = Evidence::file(definition.path.clone()).at_line(definition.line);
        places.extend(
            families_of(value)
                .into_iter()
                .map(|f| (f, evidence.clone())),
        );
    }
    let config = world.config(&cx.fs, session);
    for statement in config.statements.iter().filter(|s| s.keyword == "font") {
        let value = statement
            .text
            .trim_start()
            .split_once(char::is_whitespace)
            .map_or("", |(_, rest)| rest);
        let origin = config.origin(statement.file, statement.line);
        let evidence = Evidence::file(origin.path).at_line(origin.line);
        places.extend(
            families_of(value)
                .into_iter()
                .map(|f| (f, evidence.clone())),
        );
    }

    let mut named: Vec<Named> = Vec::new();
    for (family, evidence) in places {
        let key = fonts::fold_family(&family);
        match named
            .iter_mut()
            .find(|n| fonts::fold_family(&n.family) == key)
        {
            Some(n) => {
                if !n.places.contains(&evidence) {
                    n.places.push(evidence);
                }
            }
            None => named.push(Named {
                family,
                places: vec![evidence],
            }),
        }
    }
    named
}

/// Whether a resource key names a font: its last component is `font` or
/// ends in `font_name`.
fn is_font_key(key: &str) -> bool {
    let last = key.rsplit(['.', '*']).next().unwrap_or(key);
    last == "font" || last.ends_with("font_name")
}

/// The non-generic families of a font value.
fn families_of(value: &str) -> Vec<String> {
    fonts::description(value)
        .map(fonts::families)
        .unwrap_or_default()
        .into_iter()
        .filter(|f| !fonts::is_generic(f))
        .collect()
}

/// Asks fontconfig for a family. A missing `fc-match`, a timeout or a
/// failing run gives no answer, and so no finding.
fn ask(family: &str, home: Option<&str>) -> Result<Answer, RunError> {
    let output = match spawn::fc_match(&fonts::pattern(family), Some(fonts::FAMILY_FORMAT), home) {
        Ok(output) => output,
        Err(RunError::Spawn { .. }) => return Ok(None),
        Err(e) => return Err(e),
    };
    if output.timed_out || output.status != Some(0) {
        return Ok(None);
    }
    let answer = fonts::answer_families(&String::from_utf8_lossy(&output.stdout));
    if fonts::answered(family, &answer) {
        return Ok(None);
    }
    Ok(Some(answer.into_iter().next().unwrap_or_default()))
}

fn proposal(session: Session, named: Named, fallback: &str, packager: Packager) -> Proposal {
    let instead = if fallback.is_empty() {
        "fontconfig names no font in its place".to_owned()
    } else {
        format!("fontconfig falls back to {fallback}")
    };
    let mut finding = Finding::new(
        MissingFont::ID,
        Severity::Warning,
        format!(
            "The font family {} is not installed; {instead}",
            named.family
        ),
    )
    .with_sessions(&[session]);
    for place in named.places {
        finding = finding.with_evidence(place);
    }
    let fonts = data::fonts();
    let package = match packager.0 {
        PackageSystem::Dpkg => fonts.package_for(&named.family),
        PackageSystem::Rpm => match fonts.on_fedora(&named.family) {
            Some(FedoraFont::Install(package)) => Some(package),
            Some(FedoraFont::Renamed { family, package }) => {
                let command = packager.install(&[package]);
                return Proposal::manual(finding.with_fix(
                    FixClass::ReportOnly,
                    format!(
                        "{} is the name Nerd Fonts 2 gave {family}, which Regolith's repository has: run `{command}` and name {family} instead.",
                        named.family
                    ),
                ));
            }
            Some(FedoraFont::Nearest {
                origin,
                family,
                packages,
            }) => {
                let command = packager.install(&packages);
                return Proposal::manual(finding.with_fix(
                    FixClass::ReportOnly,
                    format!(
                        "{} is {origin}; the nearest font is {family}: run `{command}` and name {family} instead.",
                        named.family
                    ),
                ));
            }
            None => None,
        },
    };
    match package {
        Some(package) => {
            let command = packager.install(&[package]);
            Proposal {
                finding: finding.with_fix(
                    MissingFont::FIX_CLASS,
                    format!("Run `{command}` to install the family."),
                ),
                repair: Repair::Command(Command {
                    command,
                    undo: None,
                }),
            }
        }
        None => Proposal::manual(finding.with_fix(
            FixClass::ReportOnly,
            "Install a package that provides the family, or name a font that is installed.",
        )),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn font_keys() {
        for key in [
            "wm.bar.font",
            "gtk.font_name",
            "gtk.monospace_font_name",
            "gtk.document_font_name",
            "gnome.terminal.font",
            "i3xrocks.*.font",
            "i3xrocks*font",
        ] {
            assert!(is_font_key(key), "{key}");
        }
        for key in [
            "wm.bar.fontsize",
            "font.size",
            "gtk.font_name_x",
            "wm.font.color",
        ] {
            assert!(!is_font_key(key), "{key}");
        }
    }

    #[test]
    fn values_give_their_non_generic_families() {
        assert_eq!(
            families_of("pango:Source Code Pro Medium 13"),
            ["Source Code Pro"]
        );
        assert_eq!(families_of("Monospace 10"), Vec::<String>::new());
        assert_eq!(families_of("Hack, monospace 10"), ["Hack"]);
        assert_eq!(
            families_of("-misc-fixed-medium-r-normal--13-*"),
            Vec::<String>::new()
        );
    }

    #[test]
    fn fedora_gets_fedora_packages_and_the_nearest_font() {
        use doctor_core::installed::PackageSystem;
        let fix = |system, family: &str| {
            let named = Named {
                family: family.to_owned(),
                places: vec![],
            };
            let found = proposal(Session::I3, named, "DejaVu Sans", Packager(system));
            let command = match found.repair {
                Repair::Command(command) => Some(command.command),
                _ => None,
            };
            (command, found.finding.fixes[0].summary.clone())
        };
        let (command, _) = fix(PackageSystem::Rpm, "JetBrains Mono");
        assert_eq!(
            command.as_deref(),
            Some("sudo dnf install jetbrains-mono-fonts")
        );
        let (command, _) = fix(PackageSystem::Rpm, "Hack");
        assert_eq!(
            command.as_deref(),
            Some("sudo dnf install source-foundry-hack-fonts")
        );
        let (command, text) = fix(PackageSystem::Rpm, "Ubuntu Mono");
        assert_eq!(command, None);
        assert_eq!(
            text,
            "Ubuntu Mono is Ubuntu's own font, which no Fedora repository has; the nearest font is Noto Sans Mono: run `sudo dnf install google-noto-sans-mono-fonts` and name Noto Sans Mono instead."
        );
        let (command, text) = fix(PackageSystem::Rpm, "FiraCode Nerd Font");
        assert_eq!(command, None);
        assert!(
            text.contains("a Nerd Font")
                && text.contains("`sudo dnf install fira-code-fonts fonts-nerd-font-symbols`"),
            "{text}"
        );
        // dpkg: as before.
        let (command, text) = fix(PackageSystem::Dpkg, "Ubuntu Mono");
        assert_eq!(command, None);
        assert_eq!(
            text,
            "Install a package that provides the family, or name a font that is installed."
        );
        let (command, _) = fix(PackageSystem::Dpkg, "Hack");
        assert_eq!(command.as_deref(), Some("sudo apt install fonts-hack"));
    }

    #[test]
    fn the_fix_names_the_package_manager_of_the_system() {
        use doctor_core::installed::PackageSystem;
        let command = |system| {
            let named = Named {
                family: "MesloLGS Nerd Font".to_owned(),
                places: vec![],
            };
            match proposal(Session::Sway, named, "Hack", Packager(system)).repair {
                Repair::Command(command) => command.command,
                other => panic!("{other:?}"),
            }
        };
        assert_eq!(
            command(PackageSystem::Dpkg),
            "sudo apt install fonts-nerd-font-meslo"
        );
        assert_eq!(
            command(PackageSystem::Rpm),
            "sudo dnf install fonts-nerd-font-meslo"
        );
    }
}
