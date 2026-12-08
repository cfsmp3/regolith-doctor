//! DNF: Regolith COPR repositories on Fedora.
//!
//! The checks read dnf's effective repository configuration through the
//! files-only [`model`] and judge the Regolith COPR repositories of
//! `data/copr.toml`: no packages for this release (DNF-001), updates
//! switched off (DNF-002), package signature and server certificate
//! checking (DNF-003), competing definitions (DNF-004), files dnf
//! refuses to read (DNF-005) and a project whose metadata in dnf's cache
//! lists no package (DNF-006). On a system that is not Fedora or a
//! non-RHEL Fedora derivative they report nothing.

pub(crate) mod model;

use doctor_core::fix::{Command, Proposal, Repair};
use doctor_core::installed::PackageSystem;
use doctor_core::{
    Area, Check, CheckError, CheckId, CheckInfo, Context, Evidence, Finding, FixClass, Session,
    Severity,
};

use crate::data::{self, CoprProject};
use crate::settings::shell_word;

use model::{Line, Model, Need, Repo};

/// Sessions every check of this module concerns.
const SESSIONS: &[Session] = &[Session::I3, Session::Sway];

/// The checks of the DNF area.
pub fn checks() -> Vec<Box<dyn Check>> {
    vec![
        Box::new(NoPackages),
        Box::new(SwitchedOff),
        Box::new(Signatures),
        Box::new(Competing),
        Box::new(Unreadable),
        Box::new(Empty),
    ]
}

/// Whether a path is in one of the two override directories.
fn in_override_dir(path: &str) -> bool {
    path.starts_with("/usr/share/dnf5/repos.override.d/")
        || path.starts_with("/etc/dnf/repos.override.d/")
}

/// A `setopt`/`unsetopt` command pair for a repository key, prefixed with
/// `sudo`. The undo restores the previous value when
/// `99-config_manager.repo` already sets the key for the repository.
fn command_fix(model: &Model, id: &str, key: &str, value: &str) -> Command {
    let setopt = |value: &str| {
        format!(
            "sudo dnf config-manager setopt {}",
            shell_word(&format!("{id}.{key}={value}"))
        )
    };
    let command = setopt(value);
    let undo = match previous_value(model, id, key) {
        Some(previous) => setopt(&previous),
        None => format!(
            "sudo dnf config-manager unsetopt {}",
            shell_word(&format!("{id}.{key}"))
        ),
    };
    Command {
        command,
        undo: Some(undo),
    }
}

/// The names a repository key is set under: `pkg_gpgcheck` also answers to
/// its alias `gpgcheck`.
fn key_names(key: &str) -> Vec<&str> {
    match key {
        "pkg_gpgcheck" | "gpgcheck" => vec!["pkg_gpgcheck", "gpgcheck"],
        _ => vec![key],
    }
}

/// The value an override file sets for `id.<name>`, under exactly that key
/// name, when it sets one that counts: sections matching the id apply in
/// file order (same-named sections merged at the first), a key repeated
/// under one section name keeps its last raw value, an invalid or empty
/// boolean is skipped, and a string value always counts, an empty one
/// included.
fn override_value(file: &model::OverrideFile, id: &str, name: &str) -> Option<String> {
    let boolean = matches!(name, "enabled" | "pkg_gpgcheck" | "gpgcheck" | "sslverify");
    let mut value = None;
    for section in &file.sections {
        if !model::glob_match(&section.name, id) {
            continue;
        }
        let Some((_, raw, _)) = section.entries.iter().rev().find(|(k, _, _)| k == name) else {
            continue;
        };
        if boolean && model::parse_bool(raw).is_none() {
            continue;
        }
        value = Some(raw.clone());
    }
    value
}

/// The value `/etc/dnf/repos.override.d/99-config_manager.repo` already
/// holds for `id.key`, when it holds one; an empty string value counts.
fn previous_value(model: &Model, id: &str, key: &str) -> Option<String> {
    let file = model
        .override_files
        .iter()
        .find(|f| f.path == model::CONFIG_MANAGER_FILE)?;
    override_value(file, id, key)
}

/// The override file that sorts after `99-config_manager.repo` and sets
/// `id.key` (under either name of an aliased key), making a `setopt`
/// command lose. Its path is named in the manual item because the command
/// could not win.
fn blocking_override(model: &Model, id: &str, key: &str) -> Option<String> {
    model
        .override_files
        .iter()
        .filter(|file| file.name.as_bytes() > b"99-config_manager.repo".as_slice())
        .find(|file| {
            key_names(key)
                .iter()
                .any(|name| override_value(file, id, name).is_some())
        })
        .map(|file| file.path.clone())
}

/// The repair for a fixable finding and its fix summary: the command, or a
/// manual item naming the override file when one the command cannot beat
/// sets the same key.
fn repair_or_blocked(model: &Model, id: &str, key: &str, value: &str) -> (Repair, String) {
    match blocking_override(model, id, key) {
        Some(path) => (
            Repair::None,
            format!(
                "{path} sorts after 99-config_manager.repo and sets {key} for {id}, so a config-manager command would not win; edit it there."
            ),
        ),
        None => {
            let command = command_fix(model, id, key, value);
            let summary = format!(
                "Run `{}`; `{}` undoes it.",
                command.command,
                command.undo.as_deref().unwrap_or_default()
            );
            (Repair::Command(command), summary)
        }
    }
}

/// The line that decided a repository key, or the repository's section
/// line when its built-in default did. The keys the checks name a line for
/// are always set somewhere when they get that far; the section line keeps
/// the evidence pointing at the repository all the same.
fn decided_at(line: &Option<Line>, repo: &Repo) -> Line {
    line.clone().unwrap_or_else(|| repo.header.clone())
}

/// Builds a finding with one fix proposal.
fn finding(
    id: CheckId,
    severity: Severity,
    class: FixClass,
    message: String,
    evidence: Vec<Evidence>,
    fix: String,
) -> Finding {
    evidence
        .into_iter()
        .fold(Finding::new(id, severity, message), Finding::with_evidence)
        .with_sessions(SESSIONS)
        .with_fix(class, fix)
}

/// Evidence for a deciding line with the reason word as its note.
fn line_evidence(line: &Line, reason: &str) -> Evidence {
    Evidence::file(line.path.clone())
        .at_line(line.line)
        .with_note(reason)
}

/// Loads the model with expanded repositories for DNF-001 to DNF-004;
/// `Ok(None)` off the Fedora family. Those checks yield nothing when a file
/// dnf refuses to read exists, and the variables are then not read.
fn load(cx: &Context) -> Result<Option<Model>, CheckError> {
    Ok(Model::load(cx, Need::Expanded)?)
}

/// One repository as dnf5 reads it: its effective values once the
/// override files apply. `baseurl` and `gpgkey` are as written, variables
/// not expanded: the architecture comes from `/proc`, which a copy of a
/// root does not have.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Repository {
    /// The repository id.
    pub id: String,
    /// Whether dnf uses it.
    pub enabled: bool,
    /// The `baseurl` items, as written.
    pub baseurl: Vec<String>,
    /// Whether dnf checks package signatures: `pkg_gpgcheck` (or
    /// `gpgcheck`), the main value when the repository sets none.
    pub gpgcheck: bool,
    /// The `gpgkey` items, as written.
    pub gpgkey: Vec<String>,
    /// Whether dnf checks the server's certificate: `sslverify`, the main
    /// value when the repository sets none.
    pub sslverify: bool,
    /// Whether a `baseurl` item is a Regolith COPR repository's, by the
    /// rule of DNF-001 to DNF-004.
    pub regolith: bool,
}

/// Whether the root is a system whose dnf configuration the DNF checks
/// read: Fedora, or a Fedora derivative outside the RHEL family.
pub fn reads_repositories(fs: &doctor_core::RootFs) -> Result<bool, doctor_core::FsError> {
    Ok(doctor_core::os_release::read(fs)?
        .is_some_and(|osr| model::platform(&osr) != model::Platform::Other))
}

/// The repositories dnf5 reads, in the order of their winning
/// definitions; `None` where [`reads_repositories`] says no. When a file
/// dnf refuses to read exists (DNF-005), dnf loads no repository at all,
/// and there are none.
pub fn repositories(cx: &Context) -> Result<Option<Vec<Repository>>, doctor_core::FsError> {
    let Some(model) = Model::load(cx, Need::Expanded)? else {
        return Ok(None);
    };
    if !model.parse_errors.is_empty() {
        return Ok(Some(Vec::new()));
    }
    let main_gpgcheck = model.main.pkg_gpgcheck.as_ref().map(|(v, _)| *v);
    let main_sslverify = model.main.sslverify.as_ref().map(|(v, _)| *v);
    let repositories = model
        .repos
        .iter()
        .map(|repo| Repository {
            id: repo.id.clone(),
            enabled: repo.enabled.value,
            baseurl: model::split_list(&repo.baseurl.value),
            gpgcheck: repo
                .gpgcheck
                .as_ref()
                .map(|e| e.value)
                .or(main_gpgcheck)
                .unwrap_or(false),
            gpgkey: model::split_list(&repo.gpgkey.value),
            sslverify: repo
                .sslverify
                .as_ref()
                .map(|e| e.value)
                .or(main_sslverify)
                .unwrap_or(true),
            regolith: !repo.regolith_items(&model.vars, data::copr()).is_empty(),
        })
        .collect();
    Ok(Some(repositories))
}

/// The project table entry of a Regolith item.
fn project<'a>(name: &str) -> &'a CoprProject {
    data::copr()
        .project(name)
        .expect("regolith_item only returns table projects")
}

/// The canonical baseurl prefix for fixes.
const COPR_PREFIX: &str = "https://download.copr.fedorainfracloud.org/results/@regolith/";

/// DNF-001: no Regolith packages for this release.
#[derive(Debug, Clone, Copy, Default)]
pub struct NoPackages;

impl NoPackages {
    /// The check's id.
    pub const ID: CheckId = CheckId::new(Area::Dnf, 1);
}

impl Check for NoPackages {
    fn info(&self) -> CheckInfo {
        CheckInfo {
            id: Self::ID,
            title: "Regolith COPR repository has no packages for this Fedora release",
            sessions: SESSIONS,
            fix_class: FixClass::Guided,
        }
    }

    fn package_system(&self) -> Option<PackageSystem> {
        Some(PackageSystem::Rpm)
    }

    fn run(&self, cx: &Context) -> Result<Vec<Finding>, CheckError> {
        Ok(self.fixes(cx)?.into_iter().map(|p| p.finding).collect())
    }

    fn has_commands(&self) -> bool {
        true
    }

    fn fixes(&self, cx: &Context) -> Result<Vec<Proposal>, CheckError> {
        let Some(model) = load(cx)? else {
            return Ok(Vec::new());
        };
        if !model.parse_errors.is_empty() {
            return Ok(Vec::new());
        }
        let Some(expected) = model.expected_chroot() else {
            return Ok(Vec::new());
        };
        let mut out = Vec::new();
        for repo in &model.repos {
            if !repo.enabled.value {
                continue;
            }
            let items = repo.regolith_items(&model.vars, data::copr());
            if items.is_empty() {
                continue;
            }
            let built = |item: &model::RegolithItem| {
                item.chroot == expected
                    && project(&item.project)
                        .chroots
                        .iter()
                        .any(|c| c == &expected)
            };
            if items.iter().any(built) {
                continue;
            }
            let first = &items[0];
            let proj = project(&first.project);
            // A segment that is not a well-formed chroot is `bad-path` even
            // when it equals the expected chroot, which happens when the
            // release itself is not a well-formed word (an empty release,
            // or one that kept a carriage return).
            let reason = if !is_chroot(&first.chroot) {
                "bad-path"
            } else if first.chroot == expected {
                "not-built"
            } else {
                "other-release"
            };
            let line = decided_at(&repo.baseurl.line, repo);
            let mut evidence = vec![line_evidence(&line, reason)];
            let mut vars_made_difference = false;
            if reason == "other-release" {
                // With one variables file, that file made the difference;
                // with both, the one whose part the item does not match
                // (the release when both differ).
                let release_differs = chroot_release(&first.chroot) != Some(model.release.as_str());
                let file = match (&model.release_vars_file, &model.basearch_vars_file) {
                    (Some(release), Some(arch)) => {
                        Some(if release_differs { release } else { arch })
                    }
                    (release, arch) => release.as_ref().or(arch.as_ref()),
                };
                if let Some(path) = file {
                    vars_made_difference = true;
                    evidence.push(Evidence::file(path.clone()));
                }
            }
            let message = format!(
                "the {} COPR repository `{}` ({}) has no packages for {expected}",
                proj.channel, repo.id, proj.name
            );
            // A command fix exists for `other-release` when the deciding
            // baseurl holds the release literally: it is rewritten to the
            // rolling $releasever-$basearch form.
            let literal = reason == "other-release"
                && !vars_made_difference
                && chroot_release(&first.chroot).is_some_and(|release| {
                    model::split_list(&repo.baseurl.value)
                        .iter()
                        .any(|item| item.contains(&format!("fedora-{release}-")))
                });
            let (repair, summary) = if literal {
                repair_or_blocked(
                    &model,
                    &repo.id,
                    "baseurl",
                    &format!("{COPR_PREFIX}{}/fedora-$releasever-$basearch/", proj.name),
                )
            } else {
                let manual = match reason {
                    "not-built" => format!(
                        "Regolith does not build {expected} for {}; ask the project to add the chroot, or disable the repository.",
                        proj.name
                    ),
                    "bad-path" => format!(
                        "Point the baseurl of `{}` at a fedora-<release>-<arch> chroot of {}.",
                        repo.id, proj.name
                    ),
                    _ => format!(
                        "The release comes from a variables file; point the baseurl of `{}` at {expected} there or in the repository file.",
                        repo.id
                    ),
                };
                (Repair::None, manual)
            };
            out.push(Proposal {
                finding: finding(
                    Self::ID,
                    Severity::Error,
                    FixClass::Guided,
                    message,
                    evidence,
                    summary,
                ),
                repair,
            });
        }
        Ok(out)
    }
}

/// Whether a segment is a well-formed `fedora-<release>-<arch>` chroot.
fn is_chroot(segment: &str) -> bool {
    chroot_release(segment).is_some()
}

/// The release part of a well-formed `fedora-<release>-<arch>` chroot.
/// Release and arch are non-empty words of `A-Za-z0-9._`; anything else,
/// such as a `$name` that stayed unexpanded, does not parse.
fn chroot_release(segment: &str) -> Option<&str> {
    let word = |part: &str| {
        !part.is_empty()
            && part
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || c == '.' || c == '_')
    };
    let rest = segment.strip_prefix("fedora-")?;
    match rest.split_once('-') {
        Some((release, arch)) if word(release) && word(arch) => Some(release),
        _ => None,
    }
}

/// DNF-002: Regolith updates switched off.
#[derive(Debug, Clone, Copy, Default)]
pub struct SwitchedOff;

impl SwitchedOff {
    /// The check's id.
    pub const ID: CheckId = CheckId::new(Area::Dnf, 2);
}

impl Check for SwitchedOff {
    fn info(&self) -> CheckInfo {
        CheckInfo {
            id: Self::ID,
            title: "Regolith COPR updates switched off",
            sessions: SESSIONS,
            fix_class: FixClass::Guided,
        }
    }

    fn package_system(&self) -> Option<PackageSystem> {
        Some(PackageSystem::Rpm)
    }

    fn run(&self, cx: &Context) -> Result<Vec<Finding>, CheckError> {
        Ok(self.fixes(cx)?.into_iter().map(|p| p.finding).collect())
    }

    fn has_commands(&self) -> bool {
        true
    }

    fn fixes(&self, cx: &Context) -> Result<Vec<Proposal>, CheckError> {
        let Some(model) = load(cx)? else {
            return Ok(Vec::new());
        };
        if !model.parse_errors.is_empty() {
            return Ok(Vec::new());
        }
        let regolith: Vec<&Repo> = model
            .repos
            .iter()
            .filter(|repo| !repo.regolith_items(&model.vars, data::copr()).is_empty())
            .collect();
        if regolith.iter().any(|repo| repo.enabled.value) {
            return Ok(Vec::new());
        }
        let mut out = Vec::new();
        for repo in regolith {
            let line = decided_at(&repo.enabled.line, repo);
            let reason = if in_override_dir(&line.path) {
                "override"
            } else {
                "definition"
            };
            let (repair, summary) = repair_or_blocked(&model, &repo.id, "enabled", "1");
            out.push(Proposal {
                finding: finding(
                    Self::ID,
                    Severity::Warning,
                    FixClass::Guided,
                    format!(
                        "the Regolith COPR repository `{}` is disabled; Regolith updates are switched off",
                        repo.id
                    ),
                    vec![line_evidence(&line, reason)],
                    summary,
                ),
                repair,
            });
        }
        if out.is_empty() {
            let session = cx.fs.exists("/usr/share/xsessions/regolith-x11.desktop")?
                || cx
                    .fs
                    .exists("/usr/share/wayland-sessions/regolith-wayland.desktop")?;
            if session {
                out.push(Proposal {
                    finding: finding(
                        Self::ID,
                        Severity::Warning,
                        FixClass::Guided,
                        "Regolith is installed for a session, but no Regolith COPR repository is configured".to_owned(),
                        vec![Evidence::file("/etc/yum.repos.d").with_note("none")],
                        "Enable the Regolith COPR repository, for example `sudo dnf copr enable @regolith/regolith-unstable`.".to_owned(),
                    ),
                    repair: Repair::None,
                });
            }
        }
        Ok(out)
    }
}

/// DNF-003: package signature checking on Regolith COPR repositories.
#[derive(Debug, Clone, Copy, Default)]
pub struct Signatures;

impl Signatures {
    /// The check's id.
    pub const ID: CheckId = CheckId::new(Area::Dnf, 3);
}

impl Check for Signatures {
    fn info(&self) -> CheckInfo {
        CheckInfo {
            id: Self::ID,
            title: "Signature checking on Regolith COPR repositories",
            sessions: SESSIONS,
            fix_class: FixClass::Guided,
        }
    }

    fn package_system(&self) -> Option<PackageSystem> {
        Some(PackageSystem::Rpm)
    }

    fn run(&self, cx: &Context) -> Result<Vec<Finding>, CheckError> {
        Ok(self.fixes(cx)?.into_iter().map(|p| p.finding).collect())
    }

    fn has_commands(&self) -> bool {
        true
    }

    fn fixes(&self, cx: &Context) -> Result<Vec<Proposal>, CheckError> {
        let Some(model) = load(cx)? else {
            return Ok(Vec::new());
        };
        if !model.parse_errors.is_empty() {
            return Ok(Vec::new());
        }
        let mut out = Vec::new();
        for repo in &model.repos {
            if !repo.enabled.value {
                continue;
            }
            let items = repo.regolith_items(&model.vars, data::copr());
            if items.is_empty() {
                continue;
            }
            let proj = project(&items[0].project);
            let (verify, line) = match &repo.sslverify {
                Some(effective) => (effective.value, effective.line.clone()),
                None => match &model.main.sslverify {
                    Some((value, line)) => (*value, Some(line.clone())),
                    None => (true, None),
                },
            };
            if !verify {
                let line = line.unwrap_or_else(|| repo.header.clone());
                let (repair, summary) = repair_or_blocked(&model, &repo.id, "sslverify", "1");
                out.push(Proposal {
                    finding: finding(
                        Self::ID,
                        Severity::Warning,
                        FixClass::Guided,
                        format!(
                            "the Regolith COPR repository `{}` sets sslverify off, so dnf accepts its metadata from a server whose certificate it does not check",
                            repo.id
                        ),
                        vec![line_evidence(&line, "sslverify-off")],
                        summary,
                    ),
                    repair,
                });
            }
            let (on, line) = match &repo.gpgcheck {
                Some(effective) => (effective.value, effective.line.clone()),
                None => match &model.main.pkg_gpgcheck {
                    Some((value, line)) => (*value, Some(line.clone())),
                    None => (false, None),
                },
            };
            if !on {
                let line = line.unwrap_or_else(|| repo.header.clone());
                let (repair, summary) = repair_or_blocked(&model, &repo.id, "pkg_gpgcheck", "1");
                out.push(Proposal {
                    finding: finding(
                        Self::ID,
                        Severity::Error,
                        FixClass::Guided,
                        format!(
                            "package signature checking is off for the Regolith COPR repository `{}`",
                            repo.id
                        ),
                        vec![line_evidence(&line, "off")],
                        summary,
                    ),
                    repair,
                });
                continue;
            }
            let keys = model::split_list(&model::expand(&repo.gpgkey.value, &model.vars));
            if keys.is_empty() {
                let (repair, summary) = repair_or_blocked(
                    &model,
                    &repo.id,
                    "gpgkey",
                    &format!("{COPR_PREFIX}{}/pubkey.gpg", proj.name),
                );
                out.push(Proposal {
                    finding: finding(
                        Self::ID,
                        Severity::Error,
                        FixClass::Guided,
                        format!(
                            "the Regolith COPR repository `{}` checks signatures but names no key",
                            repo.id
                        ),
                        vec![line_evidence(&repo.header, "no-key")],
                        summary,
                    ),
                    repair,
                });
                continue;
            }
            let expected: Vec<String> = data::copr()
                .hosts
                .iter()
                .map(|h| format!("https://{}{}{}/pubkey.gpg", h.host, h.prefix, proj.name))
                .collect();
            let has_key = keys
                .iter()
                .any(|key| expected.iter().any(|want| same_url(key, want)));
            if !has_key {
                let line = decided_at(&repo.gpgkey.line, repo);
                out.push(Proposal {
                    finding: finding(
                        Self::ID,
                        Severity::Warning,
                        FixClass::Guided,
                        format!(
                            "the Regolith COPR repository `{}` checks signatures against a key that is not the {} COPR key",
                            repo.id, proj.name
                        ),
                        vec![line_evidence(&line, "other-key")],
                        format!(
                            "Point gpgkey at {COPR_PREFIX}{}/pubkey.gpg.",
                            proj.name
                        ),
                    ),
                    repair: Repair::None,
                });
            }
        }
        Ok(out)
    }
}

/// Whether a gpgkey item is the project's COPR key URL on either host.
fn same_url(item: &str, want: &str) -> bool {
    // Both are parsed as URLs. The host compares without regard to case;
    // the path, query and fragment compare as written (an empty query or
    // fragment is absent); the scheme, userinfo and port play no part.
    let (Some(item), Some(want)) = (model::Url::parse(item), model::Url::parse(want)) else {
        return false;
    };
    item.host.eq_ignore_ascii_case(want.host)
        && item.path == want.path
        && item.query == want.query
        && item.fragment == want.fragment
}

/// DNF-004: competing Regolith COPR definitions.
#[derive(Debug, Clone, Copy, Default)]
pub struct Competing;

impl Competing {
    /// The check's id.
    pub const ID: CheckId = CheckId::new(Area::Dnf, 4);
}

impl Check for Competing {
    fn info(&self) -> CheckInfo {
        CheckInfo {
            id: Self::ID,
            title: "Competing Regolith COPR repositories",
            sessions: SESSIONS,
            fix_class: FixClass::ReportOnly,
        }
    }

    fn package_system(&self) -> Option<PackageSystem> {
        Some(PackageSystem::Rpm)
    }

    fn run(&self, cx: &Context) -> Result<Vec<Finding>, CheckError> {
        let Some(model) = load(cx)? else {
            return Ok(Vec::new());
        };
        if !model.parse_errors.is_empty() {
            return Ok(Vec::new());
        }
        let mut out = Vec::new();
        // Each enabled Regolith repository with the projects of all its
        // Regolith items, in item order without repeats.
        let regolith: Vec<(&Repo, Vec<String>)> = model
            .repos
            .iter()
            .filter(|repo| repo.enabled.value)
            .filter_map(|repo| {
                let mut projects: Vec<String> = Vec::new();
                for item in repo.regolith_items(&model.vars, data::copr()) {
                    if !projects.contains(&item.project) {
                        projects.push(item.project);
                    }
                }
                (!projects.is_empty()).then_some((repo, projects))
            })
            .collect();
        let channels_of = |projects: &[String]| {
            let mut channels: Vec<&str> = projects
                .iter()
                .map(|name| project(name).channel.as_str())
                .collect();
            channels.sort_unstable();
            channels.dedup();
            channels
        };
        // Mixed channels, counting every channel a repository covers.
        let all: Vec<String> = regolith
            .iter()
            .flat_map(|(_, projects)| projects.iter().cloned())
            .collect();
        let channels = channels_of(&all);
        if channels.len() > 1 {
            let list = channels.join(" and ");
            for (repo, projects) in &regolith {
                let line = decided_at(&repo.baseurl.line, repo);
                out.push(finding(
                    Self::ID,
                    Severity::Warning,
                    FixClass::ReportOnly,
                    format!(
                        "Regolith COPR repositories of more than one channel are enabled ({list}); `{}` covers {}",
                        repo.id,
                        channels_of(projects).join(" and ")
                    ),
                    vec![line_evidence(&line, "channels")],
                    "Keep one Regolith channel: disable or remove the repositories of the others.".to_owned(),
                ));
            }
        }
        // Shadowed duplicates that would be Regolith repositories.
        for dropped in &model.dropped {
            let baseurl = dropped
                .entries
                .iter()
                .rev()
                .find(|(key, _, _)| key == "baseurl")
                .map(|(_, value, _)| value.clone())
                .unwrap_or_default();
            let is_regolith = model::split_list(&model::expand(&baseurl, &model.vars))
                .iter()
                .any(|item| model::regolith_item(item, data::copr()).is_some());
            if !is_regolith {
                continue;
            }
            out.push(
                finding(
                    Self::ID,
                    Severity::Warning,
                    FixClass::ReportOnly,
                    format!(
                        "a definition of `{}` in {} is shadowed by the one in {}; the shadowed one is a Regolith COPR repository",
                        dropped.id, dropped.header.path, dropped.winner.path
                    ),
                    vec![
                        line_evidence(&dropped.header, "shadowed"),
                        Evidence::file(dropped.winner.path.clone())
                            .at_line(dropped.winner.line),
                    ],
                    "Remove or rename one of the two definitions.".to_owned(),
                ),
            );
        }
        // Two enabled repositories at the same project.
        let mut by_project: std::collections::BTreeMap<&str, Vec<&Repo>> =
            std::collections::BTreeMap::new();
        for (repo, projects) in &regolith {
            for name in projects {
                by_project.entry(name.as_str()).or_default().push(repo);
            }
        }
        for (name, mut repos) in by_project {
            if repos.len() < 2 {
                continue;
            }
            // The finding goes on the id that comes later in byte order.
            repos.sort_by(|a, b| a.id.as_bytes().cmp(b.id.as_bytes()));
            let first = repos[0];
            for repo in &repos[1..] {
                let line = decided_at(&repo.baseurl.line, repo);
                out.push(finding(
                    Self::ID,
                    Severity::Warning,
                    FixClass::ReportOnly,
                    format!(
                        "`{}` and `{}` are both enabled and both point at the {name} COPR project",
                        first.id, repo.id
                    ),
                    vec![line_evidence(&line, "same-project")],
                    "Keep one of the two repositories.".to_owned(),
                ));
            }
        }
        Ok(out)
    }
}

/// DNF-005: a configuration file dnf refuses to read.
#[derive(Debug, Clone, Copy, Default)]
pub struct Unreadable;

impl Unreadable {
    /// The check's id.
    pub const ID: CheckId = CheckId::new(Area::Dnf, 5);
}

impl Check for Unreadable {
    fn info(&self) -> CheckInfo {
        CheckInfo {
            id: Self::ID,
            title: "A dnf configuration file dnf refuses to read",
            sessions: SESSIONS,
            fix_class: FixClass::ReportOnly,
        }
    }

    fn package_system(&self) -> Option<PackageSystem> {
        Some(PackageSystem::Rpm)
    }

    fn run(&self, cx: &Context) -> Result<Vec<Finding>, CheckError> {
        // Parse errors need no variables: an unreadable variables file
        // cannot stop this check.
        let Some(model) = Model::load(cx, Need::Files)? else {
            return Ok(Vec::new());
        };
        let mut out = Vec::new();
        for (path, line, kind) in &model.parse_errors {
            let what = match *kind {
                "no-section" => "a line before the first section header",
                _ => "a line without `=` in a section",
            };
            out.push(finding(
                Self::ID,
                Severity::Error,
                FixClass::ReportOnly,
                format!("dnf refuses to read {path}: {what} on line {line}, so it reads no repository at all"),
                vec![line_evidence(
                    &Line {
                        path: path.clone(),
                        line: *line,
                    },
                    kind,
                )],
                "Fix or remove the line; dnf reads no repository while any repository, override or main configuration file has a parse error.".to_owned(),
            ));
        }
        Ok(out)
    }
}

/// DNF-006: a Regolith COPR repository whose cached metadata lists no
/// package.
#[derive(Debug, Clone, Copy, Default)]
pub struct Empty;

impl Empty {
    /// The check's id.
    pub const ID: CheckId = CheckId::new(Area::Dnf, 6);
}

/// What dnf's cache tells of one enabled Regolith repository: the
/// repository, the project of its first Regolith item, the chroot that
/// item asks for, and the primary list's path and package names, when the
/// cache has a list the doctor can read.
type Cached<'a> = (
    &'a Repo,
    &'a CoprProject,
    String,
    Option<(String, std::collections::BTreeSet<String>)>,
);

impl Check for Empty {
    fn info(&self) -> CheckInfo {
        CheckInfo {
            id: Self::ID,
            title: "Regolith COPR repository is empty for this Fedora release",
            sessions: SESSIONS,
            fix_class: FixClass::Guided,
        }
    }

    fn package_system(&self) -> Option<PackageSystem> {
        Some(PackageSystem::Rpm)
    }

    fn run(&self, cx: &Context) -> Result<Vec<Finding>, CheckError> {
        Ok(self.fixes(cx)?.into_iter().map(|p| p.finding).collect())
    }

    fn has_commands(&self) -> bool {
        true
    }

    fn fixes(&self, cx: &Context) -> Result<Vec<Proposal>, CheckError> {
        let Some(model) = load(cx)? else {
            return Ok(Vec::new());
        };
        if !model.parse_errors.is_empty() {
            return Ok(Vec::new());
        }
        let cached: Vec<Cached> = model
            .repos
            .iter()
            .filter(|repo| repo.enabled.value)
            .filter_map(|repo| {
                let items = repo.regolith_items(&model.vars, data::copr());
                let first = items.first()?;
                let url = repo.baseurl_items(&model.vars).into_iter().next()?;
                let dir = crate::offer::cache_dir(&repo.id, &url);
                let list = crate::offer::primary_list(&cx.fs, &dir);
                Some((repo, project(&first.project), first.chroot.clone(), list))
            })
            .collect();
        let has_packages = |repo: &Repo| {
            cached.iter().any(|(other, _, _, list)| {
                other.id != repo.id && list.as_ref().is_some_and(|(_, names)| !names.is_empty())
            })
        };
        let unstable = data::copr()
            .projects
            .iter()
            .find(|p| p.channel == "unstable");
        let mut out = Vec::new();
        for (repo, proj, chroot, list) in &cached {
            let Some((path, names)) = list else {
                continue;
            };
            if !names.is_empty() {
                continue;
            }
            let others = has_packages(repo);
            let line = decided_at(&repo.baseurl.line, repo);
            let evidence = vec![
                line_evidence(&line, "empty"),
                Evidence::file(path.clone()).with_note("no-packages"),
            ];
            let message = format!(
                "the {} COPR repository `{}` ({}) has no packages for {chroot}: the metadata dnf keeps for it lists none{}",
                proj.channel,
                repo.id,
                proj.name,
                if others {
                    ", so it adds nothing"
                } else {
                    ", and no other enabled Regolith repository has any, so dnf finds no Regolith package"
                }
            );
            let (severity, repair, summary) = if others {
                let (repair, summary) = repair_or_blocked(&model, &repo.id, "enabled", "0");
                (Severity::Warning, repair, summary)
            } else {
                let summary = match unstable {
                    Some(unstable) if unstable.name != proj.name => format!(
                        "Enable the project Regolith publishes its packages in, `sudo dnf copr enable @regolith/{}`, and switch this one off: `sudo dnf config-manager setopt {}`.",
                        unstable.name,
                        shell_word(&format!("{}.enabled=0", repo.id))
                    ),
                    _ => format!(
                        "Regolith has published no packages for {chroot} yet; until it does, use a Fedora release it builds for."
                    ),
                };
                (Severity::Error, Repair::None, summary)
            };
            out.push(Proposal {
                finding: finding(
                    Self::ID,
                    severity,
                    FixClass::Guided,
                    message,
                    evidence,
                    summary,
                ),
                repair,
            });
        }
        Ok(out)
    }
}

#[cfg(test)]
mod tests;
