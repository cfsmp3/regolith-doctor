//! PKG-009: packages from outside Regolith known to break it, from the
//! list in `data/packages.toml`. Runs only when a Regolith package is
//! installed; report-only.
//!
//! - **Mesa split across versions** (error). The Mesa packages are the
//!   installed packages built from the source `mesa`: the first word of
//!   `Source:`, or the package's own name without that field. Packages of
//!   `Architecture: all` count with the native architecture's, every other
//!   architecture on its own; more than one version (as Debian versions
//!   compare) within one architecture is one finding.
//! - **Traditional netcat under the X11 bar's notification block**
//!   (warning, i3). While i3xrocks-rofication and the i3 session are
//!   installed, `/usr/bin/nc` must not lead, links followed inside the root,
//!   to a file that netcat-traditional's file list names: the block runs
//!   `nc -U`, and traditional netcat has no `-U`.
//!
//! On an rpm system (Fedora) the check reads rpm's database and runs while
//! a package of the Regolith COPR is installed:
//!
//! - **Mesa** is every installed package built from the source rpm `mesa`
//!   (its `SourceRPM` without the version and release; its own name when
//!   the header has none), so `mesa-compat`, `mesa-demos` and RPM Fusion's
//!   `mesa-freeworld` builds stay out. `noarch` packages count with the
//!   architecture of the installed `rpm` package; versions compare as rpm
//!   compares `[epoch:]version-release`. Two copies of one name and
//!   architecture at different versions are a split too (PKG-013 reports
//!   the copies themselves). The evidence is rpm's database file.
//! - **Netcat** is not judged: every `nc` Fedora ships (nmap-ncat's and
//!   OpenBSD netcat's) speaks UNIX sockets.
//!
//! Another notification daemon is NOTIF-001's, the synaptics driver
//! INPUT-001's, and two packages owning one file PKG-005's.

use std::cmp::Ordering;
use std::collections::BTreeMap;

use doctor_core::installed::{self, Installed, InstalledSet};
use doctor_core::rpmdb::{self, RpmPackage};
use doctor_core::wm::{I3_SESSION_PACKAGE, SWAY_SESSION_PACKAGE};
use doctor_core::{CheckError, Context, Evidence, Finding, Session, Severity, dpkg};

use super::{ThirdParty, at_stanza, is_regolith, is_regolith_rpm, is_rpm, of_package, read_status};
use crate::data;

/// What the finding advises on a dpkg system.
const DPKG_ADVICE: &str = "Bring every Mesa package to one version: install the missing ones from the same source as the others (a PPA's Mesa needs all of its packages), or go back to the distribution's Mesa for all of them (`apt policy libgl1-mesa-dri` shows where each version comes from).";

/// What the finding advises on an rpm system.
const RPM_ADVICE: &str = "Bring every Mesa package to one version: update or reinstall the ones that lag behind from the repository the others come from, or go back to Fedora's Mesa for all of them (`sudo dnf distro-sync 'mesa*'`; `dnf list --installed 'mesa*'` shows each version and its repository).";

/// The name rpm's database gives the package system's own package, whose
/// architecture `noarch` packages count with.
const RPM_PACKAGE: &str = "rpm";

/// The architecture rpm writes for packages that suit every machine.
const NOARCH: &str = "noarch";

pub(super) fn run(cx: &Context) -> Result<Vec<Finding>, CheckError> {
    if is_rpm(cx)? {
        return run_rpm(cx);
    }
    let packages = read_status(cx)?;
    if !packages.iter().any(|p| p.is_present() && is_regolith(p)) {
        return Ok(Vec::new());
    }
    let set = InstalledSet::new(&packages);
    let session_installed =
        |name: &str| packages.iter().any(|p| p.name == name && p.is_installed());
    let mut sessions = Vec::new();
    if session_installed(I3_SESSION_PACKAGE) {
        sessions.push(Session::I3);
    }
    if session_installed(SWAY_SESSION_PACKAGE) {
        sessions.push(Session::Sway);
    }
    let mut findings = mesa_split(&packages, &set, &sessions);
    if sessions.contains(&Session::I3) {
        findings.extend(netcat(cx, &set)?);
    }
    Ok(findings)
}

/// The source package a stanza is built from.
fn source(stanza: &dpkg::Package) -> &str {
    stanza
        .field("Source")
        .and_then(|s| s.split_whitespace().next())
        .unwrap_or(&stanza.name)
}

/// The version as written, empty when there is none.
fn written<'a>(package: &Installed<'a>) -> &'a str {
    package.stanza.version.as_deref().unwrap_or_default()
}

/// Newest version first; a version Debian's syntax refuses sorts after the
/// valid ones, by its bytes.
fn newest_first(a: &Installed<'_>, b: &Installed<'_>) -> Ordering {
    match (&a.version, &b.version) {
        (Some(x), Some(y)) => y.cmp(x),
        (Some(_), None) => Ordering::Less,
        (None, Some(_)) => Ordering::Greater,
        (None, None) => written(a).cmp(written(b)),
    }
}

/// Whether two packages are at the same version: equal as Debian versions,
/// or written alike when either is not one.
fn same_version(a: &Installed<'_>, b: &Installed<'_>) -> bool {
    match (&a.version, &b.version) {
        (Some(x), Some(y)) => x == y,
        _ => written(a) == written(b),
    }
}

/// One finding per architecture whose Mesa packages are at more than one
/// version.
fn mesa_split(
    packages: &[dpkg::Package],
    set: &InstalledSet<'_>,
    sessions: &[Session],
) -> Vec<Finding> {
    let wanted = &data::packages().third_party.mesa.source;
    let native = dpkg::native_architecture(packages);
    let mut by_arch: BTreeMap<String, Vec<&Installed<'_>>> = BTreeMap::new();
    for package in set.packages() {
        if source(package.stanza) != wanted.as_str() {
            continue;
        }
        let arch = match package
            .stanza
            .architecture
            .as_deref()
            .filter(|a| !a.is_empty())
        {
            None | Some("all") => native.unwrap_or("all"),
            Some(arch) => arch,
        };
        by_arch.entry(arch.to_owned()).or_default().push(package);
    }
    let mut findings = Vec::new();
    for (arch, mut members) in by_arch {
        members.sort_by(|a, b| newest_first(a, b).then_with(|| a.name().cmp(b.name())));
        let mut versions: Vec<&Installed<'_>> = Vec::new();
        for member in &members {
            if !versions.iter().any(|v| same_version(v, member)) {
                versions.push(member);
            }
        }
        if versions.len() < 2 {
            continue;
        }
        let listed: Vec<&str> = versions.iter().map(|v| written(v)).collect();
        let message = mesa_message(&arch, &listed);
        let finding = members
            .iter()
            .map(|m| of_package(at_stanza(m.stanza), m.name()).with_note(written(m)))
            .fold(
                Finding::new(ThirdParty::ID, Severity::Error, message),
                Finding::with_evidence,
            )
            .with_sessions(sessions)
            .with_fix(ThirdParty::FIX_CLASS, DPKG_ADVICE);
        findings.push(finding);
    }
    findings
}

/// The message of a Mesa split: the architecture and every version.
fn mesa_message(arch: &str, versions: &[&str]) -> String {
    format!(
        "Mesa ({arch}) is installed at {} versions, {}: its loader refuses a driver from another build (\"DRI driver not from this Mesa build\"), so the Wayland session may not start and OpenGL programs fail",
        versions.len(),
        versions.join(", ")
    )
}

/// PKG-009 on an rpm system: the Mesa split, from rpm's database, while a
/// package of the Regolith COPR is installed. Without the database there
/// is nothing to report.
fn run_rpm(cx: &Context) -> Result<Vec<Finding>, CheckError> {
    let Some(database) = rpmdb::locate(&cx.fs)? else {
        return Ok(Vec::new());
    };
    let Some(packages) = installed::rpm_packages(&cx.fs)? else {
        return Ok(Vec::new());
    };
    if !packages.iter().any(is_regolith_rpm) {
        return Ok(Vec::new());
    }
    let installed = |name: &str| packages.iter().any(|p| p.name == name);
    let mut sessions = Vec::new();
    if installed(I3_SESSION_PACKAGE) {
        sessions.push(Session::I3);
    }
    if installed(SWAY_SESSION_PACKAGE) {
        sessions.push(Session::Sway);
    }
    Ok(rpm_mesa_split(database, &packages, &sessions))
}

/// One finding per architecture whose Mesa packages, by source rpm, are at
/// more than one `[epoch:]version-release`.
fn rpm_mesa_split(database: &str, packages: &[RpmPackage], sessions: &[Session]) -> Vec<Finding> {
    let wanted = data::packages().third_party.mesa.source.as_str();
    let native = packages
        .iter()
        .find(|p| p.name == RPM_PACKAGE)
        .and_then(|p| p.arch.as_deref());
    let mut by_arch: BTreeMap<&str, Vec<&RpmPackage>> = BTreeMap::new();
    for package in packages {
        if package.source_name().unwrap_or(&package.name) != wanted {
            continue;
        }
        let arch = match package.arch.as_deref().filter(|a| !a.is_empty()) {
            None | Some(NOARCH) => native.unwrap_or(NOARCH),
            Some(arch) => arch,
        };
        by_arch.entry(arch).or_default().push(package);
    }
    let mut findings = Vec::new();
    for (arch, mut members) in by_arch {
        members.sort_by(|a, b| {
            rpmdb::evrcmp(&b.evr(), &a.evr())
                .then_with(|| a.name.cmp(&b.name))
                .then_with(|| a.evr().cmp(&b.evr()))
        });
        let mut versions: Vec<String> = Vec::new();
        for member in &members {
            let evr = member.evr();
            if !versions
                .iter()
                .any(|v| rpmdb::evrcmp(v, &evr) == Ordering::Equal)
            {
                versions.push(evr);
            }
        }
        if versions.len() < 2 {
            continue;
        }
        let listed: Vec<&str> = versions.iter().map(String::as_str).collect();
        let finding = members
            .iter()
            .map(|m| of_package(Evidence::file(database), &m.name).with_note(m.evr()))
            .fold(
                Finding::new(ThirdParty::ID, Severity::Error, mesa_message(arch, &listed)),
                Finding::with_evidence,
            )
            .with_sessions(sessions)
            .with_fix(ThirdParty::FIX_CLASS, RPM_ADVICE);
        findings.push(finding);
    }
    findings
}

/// Traditional netcat behind `/usr/bin/nc` while the rofication block
/// needs `nc -U`.
fn netcat(cx: &Context, set: &InstalledSet<'_>) -> Result<Vec<Finding>, CheckError> {
    let row = &data::packages().third_party.netcat;
    let Some(user) = set.packages().iter().find(|p| p.name() == row.needed_by) else {
        return Ok(Vec::new());
    };
    let Some(target) = cx.fs.canonical(&row.path)? else {
        return Ok(Vec::new());
    };
    let files = set.files(&cx.fs, |p| p.name() == row.package)?;
    let mut owned = false;
    for (index, package) in set.packages().iter().enumerate() {
        if package.name() != row.package {
            continue;
        }
        for path in files.of(index) {
            let on_disk = files.locate(index, path)?;
            if cx.fs.canonical(&on_disk.path)?.as_deref() == Some(target.as_path()) {
                owned = true;
            }
        }
    }
    if !owned {
        return Ok(Vec::new());
    }
    let message = format!(
        "{} leads to traditional netcat ({}), but the X11 bar's notification block runs `nc -U` and needs a netcat that talks to UNIX sockets: the notification count in the bar never changes",
        row.path, row.package
    );
    let finding = Finding::new(ThirdParty::ID, Severity::Warning, message)
        .with_evidence(of_package(Evidence::file(&row.path), &row.package))
        .with_evidence(at_stanza(user.stanza))
        .with_sessions(&[Session::I3])
        .with_fix(
            ThirdParty::FIX_CLASS,
            "Point nc at OpenBSD netcat (`sudo update-alternatives --set nc /bin/nc.openbsd`, with netcat-openbsd installed), or remove netcat-traditional.",
        );
    Ok(vec![finding])
}

#[cfg(test)]
mod tests;
