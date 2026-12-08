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
use crate::data::{self, FedoraFont, Renaming};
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
    missing_with(cx, |family| ask(family, home))
}

/// [`missing`], with `ask` answering for fontconfig.
fn missing_with(
    cx: &Context,
    mut ask: impl FnMut(&str) -> Result<Answer, RunError>,
) -> Result<Vec<Proposal>, RunError> {
    let home = cx.home.as_deref().and_then(Path::to_str);
    let world = World::read(&cx.fs, home);
    let home_files = home.map(HomeFiles::new);
    let packager = Packager::of(&cx.fs);
    let installed = |package: &str| world.has_package(package);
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
                    let answer = ask(&named.family)?;
                    answers.insert(key, answer.clone());
                    answer
                }
            };
            if let Some(fallback) = answer {
                proposals.push(proposal(session, named, &fallback, packager, &installed));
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

/// The finding for a family fontconfig lacks, with its fix. On an rpm
/// system the fix names Fedora's or Regolith's package, leaves out the
/// packages `installed` says are installed, and when nothing is left to
/// install says only which family to name.
fn proposal(
    session: Session,
    named: Named,
    fallback: &str,
    packager: Packager,
    installed: &dyn Fn(&str) -> bool,
) -> Proposal {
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
    let has = installed;
    let report = |finding: Finding, advice: String| {
        Proposal::manual(finding.with_fix(FixClass::ReportOnly, advice))
    };
    let package = match packager.0 {
        PackageSystem::Dpkg => fonts.package_for(&named.family),
        PackageSystem::Rpm => {
            let name = data::pattern_family(&named.family);
            match fonts.on_fedora(&named.family) {
                Some(FedoraFont::Install(package)) if has(package) => {
                    return report(
                        finding,
                        format!("{package} is installed and has {name}; no package is missing."),
                    );
                }
                Some(FedoraFont::Install(package)) => Some(package),
                Some(FedoraFont::Renamed {
                    by,
                    family,
                    package,
                }) => {
                    let (was, repository) = match by {
                        Renaming::NerdFonts2 => (
                            format!("the name Nerd Fonts 2 gave {family}"),
                            "Regolith's repository has",
                        ),
                        Renaming::Upstream => {
                            (format!("the old name of {family}"), "Fedora packages")
                        }
                    };
                    let advice = if has(package) {
                        format!("{name} is {was}, which is installed: write {family} in its place.")
                    } else {
                        let command = packager.install(&[package]);
                        format!(
                            "{name} is {was}, which {repository}: run `{command}` and name {family} instead."
                        )
                    };
                    return report(finding, advice);
                }
                Some(FedoraFont::Nearest {
                    origin,
                    family,
                    packages,
                }) => {
                    let missing: Vec<&str> = packages.into_iter().filter(|p| !has(p)).collect();
                    let advice = if missing.is_empty() {
                        format!(
                            "{name} is {origin}; the nearest font is {family}, which is installed: name {family} instead."
                        )
                    } else {
                        let command = packager.install(&missing);
                        format!(
                            "{name} is {origin}; the nearest font is {family}: run `{command}` and name {family} instead."
                        )
                    };
                    return report(finding, advice);
                }
                None => None,
            }
        }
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
            let found = proposal(Session::I3, named, "DejaVu Sans", Packager(system), &|_| {
                false
            });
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
            match proposal(Session::Sway, named, "Hack", Packager(system), &|_| false).repair {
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

    /// (guided command, advice) for `family` on Fedora with `installed`.
    fn fedora_fix(family: &str, installed: &[&str]) -> (Option<String>, String) {
        let named = Named {
            family: family.to_owned(),
            places: vec![],
        };
        let found = proposal(
            Session::I3,
            named,
            "DejaVu Sans",
            Packager(PackageSystem::Rpm),
            &|p| installed.contains(&p),
        );
        let command = match found.repair {
            Repair::Command(command) => Some(command.command),
            _ => None,
        };
        (command, found.finding.fixes[0].summary.clone())
    }

    #[test]
    fn an_installed_package_is_not_proposed_again() {
        let copr = "fonts-nerd-font-bitstreamverasansmono";
        let family = "BitstreamVeraSansMono Nerd Font";
        assert_eq!(
            fedora_fix(family, &[]),
            (
                None,
                "BitstreamVeraSansMono Nerd Font is the name Nerd Fonts 2 gave BitstromWera Nerd Font, which Regolith's repository has: run `sudo dnf install fonts-nerd-font-bitstreamverasansmono` and name BitstromWera Nerd Font instead.".to_owned()
            )
        );
        assert_eq!(
            fedora_fix(family, &[copr]),
            (
                None,
                "BitstreamVeraSansMono Nerd Font is the name Nerd Fonts 2 gave BitstromWera Nerd Font, which is installed: write BitstromWera Nerd Font in its place.".to_owned()
            )
        );
        // The nearest font with the icons: only what is missing.
        let (_, text) = fedora_fix("FiraCode Nerd Font", &["fira-code-fonts"]);
        assert_eq!(
            text,
            "FiraCode Nerd Font is a Nerd Font, which neither Fedora's nor Regolith's repositories have; the nearest font is Fira Code: run `sudo dnf install fonts-nerd-font-symbols` and name Fira Code instead."
        );
        let (_, text) = fedora_fix(
            "FiraCode Nerd Font",
            &["fira-code-fonts", "fonts-nerd-font-symbols"],
        );
        assert_eq!(
            text,
            "FiraCode Nerd Font is a Nerd Font, which neither Fedora's nor Regolith's repositories have; the nearest font is Fira Code, which is installed: name Fira Code instead."
        );
        // A package that has the family is installed: nothing to install.
        assert_eq!(
            fedora_fix(
                "Fira Code:pixelsize=17:antialias=true",
                &["fira-code-fonts"]
            ),
            (
                None,
                "fira-code-fonts is installed and has Fira Code; no package is missing.".to_owned()
            )
        );
        // Another package being installed changes nothing.
        let (command, _) = fedora_fix("Hack", &[copr]);
        assert_eq!(
            command.as_deref(),
            Some("sudo dnf install source-foundry-hack-fonts")
        );
    }

    #[test]
    fn fedora_names_its_packages_of_source_and_fira_fonts() {
        let (command, text) = fedora_fix("Source Code Pro", &[]);
        assert_eq!(
            command.as_deref(),
            Some("sudo dnf install adobe-source-code-pro-fonts")
        );
        assert_eq!(
            text,
            "Run `sudo dnf install adobe-source-code-pro-fonts` to install the family."
        );
        let (command, _) = fedora_fix("Fira Code", &[]);
        assert_eq!(command.as_deref(), Some("sudo dnf install fira-code-fonts"));
        assert_eq!(
            fedora_fix("Source Sans Pro", &[]),
            (
                None,
                "Source Sans Pro is the old name of Source Sans 3, which Fedora packages: run `sudo dnf install adobe-source-sans-pro-fonts` and name Source Sans 3 instead.".to_owned()
            )
        );
        assert_eq!(
            fedora_fix("Source Sans Pro", &["adobe-source-sans-pro-fonts"]).1,
            "Source Sans Pro is the old name of Source Sans 3, which is installed: write Source Sans 3 in its place."
        );
        // Written as Xft patterns: the family's package, named by its family.
        let (command, _) = fedora_fix("Source Code Pro:pixelsize=16:antialias=true", &[]);
        assert_eq!(
            command.as_deref(),
            Some("sudo dnf install adobe-source-code-pro-fonts")
        );
        let (command, _) = fedora_fix("xft:FiraCode:pixelsize=13:antialias=true", &[]);
        assert_eq!(command.as_deref(), Some("sudo dnf install fira-code-fonts"));
    }

    #[test]
    fn a_nerd_font_written_as_an_xft_pattern_is_found() {
        let (command, text) = fedora_fix(
            "xft:BitstreamVeraSansMono Nerd Font:size=12",
            &["fonts-nerd-font-bitstreamverasansmono"],
        );
        assert_eq!(command, None);
        assert_eq!(
            text,
            "BitstreamVeraSansMono Nerd Font is the name Nerd Fonts 2 gave BitstromWera Nerd Font, which is installed: write BitstromWera Nerd Font in its place."
        );
        let (command, _) = fedora_fix("xft:MesloLGS Nerd Font Mono:size=11", &[]);
        assert_eq!(
            command.as_deref(),
            Some("sudo dnf install fonts-nerd-font-meslo")
        );
    }

    #[test]
    fn dpkg_advice_ignores_the_installed_packages_and_xft_patterns() {
        let fix = |family: &str| {
            let named = Named {
                family: family.to_owned(),
                places: vec![],
            };
            let found = proposal(
                Session::I3,
                named,
                "DejaVu Sans",
                Packager(PackageSystem::Dpkg),
                &|_| true,
            );
            let command = match found.repair {
                Repair::Command(command) => Some(command.command),
                _ => None,
            };
            (command, found.finding.fixes[0].summary.clone())
        };
        let generic =
            "Install a package that provides the family, or name a font that is installed.";
        for family in [
            "BitstreamVeraSansMono Nerd Font",
            "xft:BitstreamVeraSansMono Nerd Font:size=12",
            "Source Sans Pro",
            "Source Code Pro:pixelsize=16",
            "xft:Hack:size=10",
        ] {
            assert_eq!(fix(family), (None, generic.to_owned()), "{family}");
        }
        assert_eq!(
            fix("BitstromWera Nerd Font").0.as_deref(),
            Some("sudo apt install fonts-nerd-font-bitstreamverasansmono")
        );
    }

    mod trees {
        use doctor_core::RootFs;
        use doctor_core::testutil::{Rpm, TempTree, rpm_database};

        use super::super::*;

        const HOME: &str = "/home/user";
        const XRES: &str = "/home/user/.config/regolith3/Xresources";
        const LINES: &str = "\
gnome.terminal.font: BitstreamVeraSansMono Nerd Font 12
URxvt.font: xft:BitstreamVeraSansMono Nerd Font:size=12
wm.bar.font: pango:Source Sans Pro 11
st.font: Source Code Pro:pixelsize=16:antialias=true
xterm.font: xft:FiraCode:pixelsize=13
rofi.font: FiraCode Nerd Font 10
";

        /// The i3 session on Fedora or Ubuntu with `installed` and the
        /// user's resources.
        fn tree(fedora: bool, installed: &[&str]) -> TempTree {
            let t = TempTree::new();
            t.file(
                "/etc/regolith/i3/config",
                "include ~/.config/regolith3/i3/config.d/*\n",
            )
            .file(XRES, LINES)
            .dir(HOME);
            let mut names = vec!["regolith-session-flashback"];
            names.extend(installed);
            if fedora {
                let rpms: Vec<Rpm> = names.iter().map(|n| Rpm::new(n)).collect();
                t.file("/etc/os-release", "ID=fedora\nVERSION_ID=44\n")
                    .file("/usr/lib/sysimage/rpm/rpmdb.sqlite", rpm_database(&rpms));
            } else {
                let status: String = names
                    .iter()
                    .map(|n| {
                        format!(
                            "Package: {n}\nStatus: install ok installed\nArchitecture: all\nVersion: 1\n\n"
                        )
                    })
                    .collect();
                t.file("/etc/os-release", "ID=ubuntu\n")
                    .file("/var/lib/dpkg/status", status);
            }
            t
        }

        /// (line, advice) of each finding, with every family but the
        /// Bitstream Vera ones missing from fontconfig.
        fn advice(t: &TempTree) -> Vec<(u32, String)> {
            let mut cx = Context::new(RootFs::new(t.root()).unwrap());
            cx.home = Some(HOME.into());
            let found = missing_with(&cx, |family| {
                Ok((!family.starts_with("Bitstream Vera")).then(|| "Bitstream Vera Sans".into()))
            })
            .unwrap();
            let mut found: Vec<(u32, String)> = found
                .into_iter()
                .map(|p| {
                    let place = &p.finding.evidence[0];
                    assert_eq!(place.path.as_deref(), Some(XRES));
                    (place.line.unwrap(), p.finding.fixes[0].summary.clone())
                })
                .collect();
            found.sort();
            found
        }

        #[test]
        fn fedora_advice_from_the_installed_set() {
            let t = tree(
                true,
                &["fonts-nerd-font-bitstreamverasansmono", "fira-code-fonts"],
            );
            let renamed = "BitstreamVeraSansMono Nerd Font is the name Nerd Fonts 2 gave BitstromWera Nerd Font, which is installed: write BitstromWera Nerd Font in its place.";
            assert_eq!(
                advice(&t),
                [
                    (1, renamed.to_owned()),
                    (2, renamed.to_owned()),
                    (3, "Source Sans Pro is the old name of Source Sans 3, which Fedora packages: run `sudo dnf install adobe-source-sans-pro-fonts` and name Source Sans 3 instead.".to_owned()),
                    (4, "Run `sudo dnf install adobe-source-code-pro-fonts` to install the family.".to_owned()),
                    (5, "fira-code-fonts is installed and has FiraCode; no package is missing.".to_owned()),
                    (6, "FiraCode Nerd Font is a Nerd Font, which neither Fedora's nor Regolith's repositories have; the nearest font is Fira Code: run `sudo dnf install fonts-nerd-font-symbols` and name Fira Code instead.".to_owned()),
                ]
            );
            // Without the COPR's font, it is proposed.
            let t = tree(true, &[]);
            let found = advice(&t);
            assert!(
                found[0].1.ends_with(
                    "which Regolith's repository has: run `sudo dnf install fonts-nerd-font-bitstreamverasansmono` and name BitstromWera Nerd Font instead."
                ),
                "{found:?}"
            );
            assert_eq!(found[0].1, found[1].1);
        }

        #[test]
        fn ubuntu_advice_is_unchanged() {
            let t = tree(false, &["fonts-nerd-font-bitstreamverasansmono"]);
            let generic =
                "Install a package that provides the family, or name a font that is installed.";
            let found = advice(&t);
            assert_eq!(found.len(), 6);
            assert!(found.iter().all(|(_, a)| a == generic), "{found:?}");
        }
    }
}
