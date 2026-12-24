//! The indexer, client library and directory settings used by the Files page.

use std::collections::BTreeMap;
use std::path::{Component, Path, PathBuf};

use doctor_core::fix::{Edit, FileEdit, Proposal, Repair};
use doctor_core::gsettings::Settings;
use doctor_core::gvariant::Value;
use doctor_core::installed::PackageSystem;
use doctor_core::session::{Inputs, SessionModel, dbus, env::Scope, join};
use doctor_core::{
    CheckError, Evidence, FileKind, FixClass, FsError, RootFs, Severity, os_release,
};

use crate::power::units::{self, Unit, Unusable};
use crate::session::{at, finding};

use super::{FILES, Model, config_home, extend_evidence};

const INDEXER: &str = "org.freedesktop.Tracker3.Miner.Files";
const INDEX_KEYS: [&str; 2] = ["index-recursive-directories", "index-single-directories"];
const LIBRARIES: [&str; 2] = ["libtinysparql-3.0.so.0", "libtracker-sparql-3.0.so.0"];
const LIB_DIRS: [&str; 11] = [
    "/usr/lib/x86_64-linux-gnu",
    "/usr/lib/aarch64-linux-gnu",
    "/usr/lib64",
    "/usr/lib",
    "/lib/x86_64-linux-gnu",
    "/lib/aarch64-linux-gnu",
    "/lib64",
    "/lib",
    "/usr/local/lib",
    "/usr/local/lib/x86_64-linux-gnu",
    "/usr/local/lib/aarch64-linux-gnu",
];

const USER_DIRS: [(&str, &str); 8] = [
    ("&DESKTOP", "DESKTOP"),
    ("&DOCUMENTS", "DOCUMENTS"),
    ("&DOWNLOAD", "DOWNLOAD"),
    ("&MUSIC", "MUSIC"),
    ("&PICTURES", "PICTURES"),
    ("&PUBLIC_SHARE", "PUBLICSHARE"),
    ("&TEMPLATES", "TEMPLATES"),
    ("&VIDEOS", "VIDEOS"),
];

struct IndexerProblem {
    evidence: Vec<Evidence>,
    unmask: Option<(String, PathBuf, String)>,
}

fn indexer_problem(inputs: &Inputs) -> Result<Option<IndexerProblem>, FsError> {
    let fs = &inputs.fs;
    let Some(service) = dbus::services_in_priority_order(inputs)?
        .into_iter()
        .find(|service| service.name == INDEXER)
    else {
        return Ok(Some(IndexerProblem {
            evidence: vec![
                Evidence::file(format!("/usr/share/dbus-1/services/{INDEXER}.service"))
                    .with_note("No session service declares the indexer name"),
            ],
            unmask: None,
        }));
    };
    let mut evidence = vec![
        Evidence::file(&service.path)
            .at_line(service.line)
            .with_note(format!("Name={INDEXER}")),
    ];
    let mut unmask = None;
    if let Some((name, line)) = service.systemd_service {
        evidence.push(
            Evidence::file(&service.path)
                .at_line(line)
                .with_note(format!("SystemdService={name}")),
        );
        if name.is_empty() || name.contains('/') {
            evidence.push(
                Evidence::file(&service.path)
                    .at_line(line)
                    .with_note("Invalid user unit name"),
            );
        } else {
            let Err(problem) = units::usable(fs, inputs.home.as_deref(), &name)? else {
                return Ok(None);
            };
            evidence.push(problem.evidence(&name));
            if let Unusable::Masked(path) = problem {
                if inputs
                    .in_home(&format!(".config/systemd/user/{name}"))
                    .as_deref()
                    == Some(path.as_str())
                    && units::links_to_null(fs, &path)?
                    && matches!(units::find(fs, None, &name)?, Unit::Real { .. })
                {
                    unmask = fs.link_target(&path)?.map(|target| (path, target, name));
                }
            }
        }
    } else {
        if let Some(program) = &service.program {
            if dbus_program_exists(fs, program)? {
                return Ok(None);
            }
        }
        let note = service.program.map_or_else(
            || "No executable in Exec=".to_owned(),
            |program| format!("Exec= program {program} is absent"),
        );
        evidence.push(at(&service.path, service.exec_line).with_note(note));
    }
    Ok(Some(IndexerProblem { evidence, unmask }))
}

fn dbus_program_exists(fs: &RootFs, program: &str) -> Result<bool, FsError> {
    if let Some(path) = absolute_path(program) {
        return Ok(fs.kind(path)? == FileKind::File);
    }
    units::program_present(fs, program)
}

fn indexer_package(inputs: &Inputs) -> Result<&'static str, FsError> {
    if inputs.system == PackageSystem::Rpm {
        return Ok("localsearch");
    }
    let Some(release) = os_release::read(&inputs.fs)? else {
        return Ok("localsearch");
    };
    let codename = release
        .get("UBUNTU_CODENAME")
        .or_else(|| release.get("VERSION_CODENAME"));
    let version = release.get("VERSION_ID").and_then(|version| {
        let mut parts = version.split('.');
        Some((
            parts.next()?.parse::<u32>().ok()?,
            parts.next().unwrap_or("0").parse::<u32>().ok()?,
        ))
    });
    let uses_tracker = match release.id().as_str() {
        "ubuntu" => version.is_some_and(|version| version < (24, 10)),
        "debian" => version.is_some_and(|version| version < (13, 0)),
        _ => false,
    } || matches!(
        codename,
        Some("noble" | "jammy" | "focal" | "bookworm" | "bullseye")
    );
    Ok(if uses_tracker {
        "tracker-miner-fs"
    } else {
        "localsearch"
    })
}

fn has_library(fs: &RootFs) -> Result<bool, FsError> {
    for dir in LIB_DIRS {
        for name in LIBRARIES {
            let path = join(dir, name);
            if fs.is_link(&path)? || fs.kind(&path)? == FileKind::File {
                return Ok(true);
            }
        }
    }
    Ok(false)
}

fn user_dir_assignments(text: &str, home: &str) -> BTreeMap<&'static str, (String, u32)> {
    let mut entries = BTreeMap::new();
    for (index, line) in text.lines().enumerate() {
        let Some((name, value)) = line.split_once('=') else {
            continue;
        };
        let Some(name) = name
            .trim_matches([' ', '\t'])
            .strip_prefix("XDG_")
            .and_then(|name| name.strip_suffix("_DIR"))
        else {
            continue;
        };
        let Some((_, known)) = USER_DIRS.iter().find(|(_, known)| name == *known) else {
            continue;
        };
        let Some((value, _)) = value
            .trim_start_matches([' ', '\t'])
            .strip_prefix('"')
            .and_then(|quoted| quoted.rsplit_once('"'))
        else {
            continue;
        };
        let path = match value.strip_prefix("$HOME") {
            Some(suffix) if suffix.is_empty() || suffix.starts_with('/') => {
                format!("{home}{suffix}")
            }
            _ if value.starts_with('/') => value.to_owned(),
            _ => continue,
        };
        entries.insert(*known, (path, index as u32 + 1));
    }
    entries
}

fn expand_path(
    entry: &str,
    home: Option<&str>,
    mut variable: impl FnMut(&str) -> Option<String>,
) -> Option<String> {
    let expanded = if let Some(suffix) = entry.strip_prefix('~') {
        join(home?, suffix)
    } else {
        entry
            .split('/')
            .map(|part| {
                let Some(name) = part.strip_prefix('$') else {
                    return Some(part.to_owned());
                };
                let name = name
                    .strip_prefix('{')
                    .and_then(|name| name.strip_suffix('}'))
                    .unwrap_or(name);
                variable(name)
            })
            .collect::<Option<Vec<_>>>()?
            .join("/")
    };
    expanded.contains('/').then_some(expanded)
}

fn absolute_path(path: &str) -> Option<PathBuf> {
    let path = Path::new(path);
    if !path.is_absolute() {
        return None;
    }
    let mut folder = PathBuf::from("/");
    for component in path.components() {
        match component {
            Component::Normal(name) => folder.push(name),
            Component::ParentDir => {
                folder.pop();
            }
            _ => (),
        }
    }
    Some(folder)
}

fn index_problem(
    fs: &RootFs,
    home: Option<&str>,
    session: &SessionModel,
    settings: &Settings,
) -> Result<Option<Vec<Evidence>>, FsError> {
    let Some(schema) = settings.schema(INDEXER) else {
        return Ok(None);
    };
    let Some(schema_path) = schema.path.as_deref() else {
        return Ok(None);
    };
    let mut evidence = Vec::new();
    let mut entries = Vec::new();
    for name in INDEX_KEYS {
        let Some(key) = schema.keys.get(name) else {
            return Ok(None);
        };
        let resolved = settings.resolve(schema, schema_path, key, &session.desktops);
        evidence.push(
            at(resolved.origin.path(), resolved.origin.line())
                .with_note(format!("{name} = {}", resolved.value.print())),
        );
        if let Value::Array(_, values) = resolved.value {
            entries.extend(values);
        } else {
            return Ok(None);
        }
    }
    let user_dirs =
        config_home(home, session, Scope::Session).map(|dir| join(&dir, "user-dirs.dirs"));
    let mut assignments = None;
    for entry in &entries {
        let Value::String(entry) = entry else {
            continue;
        };
        let folder = if let Some((_, name)) = USER_DIRS.iter().find(|(token, _)| token == entry) {
            let Some(home) = home else { continue };
            if assignments.is_none() {
                let text = match &user_dirs {
                    Some(path) => fs.read_to_string(path)?.unwrap_or_default(),
                    None => String::new(),
                };
                assignments = Some(user_dir_assignments(&text, home));
            }
            let dirs = assignments.as_ref().expect("assignments loaded");
            if let Some((path, line)) = dirs.get(name) {
                if let Some(file) = &user_dirs {
                    extend_evidence(
                        &mut evidence,
                        [Evidence::file(file)
                            .at_line(*line)
                            .with_note(format!("{entry} resolves to {path}"))],
                    );
                }
                (absolute_path(path) != absolute_path(home)).then(|| path.clone())
            } else {
                (*name == "DESKTOP").then(|| join(home, "Desktop"))
            }
        } else {
            expand_path(entry, home, |name| {
                session.env.session_value(name).map(str::to_owned)
            })
        };
        if let Some(folder) = folder {
            let Some(path) = absolute_path(&folder) else {
                // An offline inspection has no runtime working directory.
                return Ok(None);
            };
            if fs.kind(path)? == FileKind::Dir {
                return Ok(None);
            }
        }
    }
    Ok(Some(evidence))
}

pub(super) fn proposals(model: &Model) -> Result<Vec<Proposal>, CheckError> {
    let sessions: Vec<_> = model
        .sessions()
        .filter_map(|session| Some((session, model.bound(session.spec.session).get("tracker")?)))
        .collect();
    if sessions.is_empty() {
        return Ok(Vec::new());
    }
    let inputs = &model.world.inputs;
    let mut proposals = Vec::new();
    let indexer = indexer_problem(inputs)?;
    let library_missing = !has_library(model.fs())?;
    let package = indexer
        .as_ref()
        .map(|_| indexer_package(inputs))
        .transpose()?;
    let settings = if indexer.is_none() && !library_missing {
        Some(Settings::load(model.fs(), inputs.home.as_deref())?)
    } else {
        None
    };
    for (session, binding) in sessions {
        let tags = &[session.spec.session];
        if let (Some(problem), Some(package)) = (&indexer, package) {
            let mut evidence = binding.clone();
            evidence.extend(problem.evidence.clone());
            let message = format!(
                "The bound ilia Files page has no usable indexer. Check the {package} package."
            );
            let proposal = if let Some((path, target, unit)) = &problem.unmask {
                Proposal {
                    finding: finding(
                        FILES,
                        Severity::Warning,
                        tags,
                        message,
                        evidence,
                        FixClass::Guided,
                        format!("Unmask {unit} as with `systemctl --user unmask {unit}`."),
                    ),
                    repair: Repair::Edits(vec![FileEdit {
                        path: path.clone(),
                        edit: Edit::RemoveLink {
                            target: target.clone(),
                        },
                    }]),
                }
            } else {
                Proposal::manual(finding(
                    FILES,
                    Severity::Warning,
                    tags,
                    message,
                    evidence,
                    FixClass::ReportOnly,
                    format!("Install or repair {package}."),
                ))
            };
            proposals.push(proposal);
        }
        if library_missing {
            let mut evidence = binding.clone();
            evidence.extend(LIB_DIRS.iter().map(|dir| {
                Evidence::file(*dir)
                    .with_note("No supported SPARQL library found in this directory")
            }));
            proposals.push(Proposal::manual(finding(
                FILES,
                Severity::Warning,
                tags,
                format!(
                    "The bound ilia Files page cannot load {} or {}",
                    LIBRARIES[0], LIBRARIES[1]
                ),
                evidence,
                FixClass::ReportOnly,
                "Install the SPARQL library for your indexer.",
            )));
        }
        if let Some(settings) = &settings {
            if let Some(index) =
                index_problem(model.fs(), inputs.home.as_deref(), session, settings)?
            {
                let mut evidence = binding.clone();
                evidence.extend(index);
                proposals.push(Proposal::manual(finding(
                    FILES,
                    Severity::Warning,
                    tags,
                    "The bound ilia Files page has no directories to index".into(),
                    evidence,
                    FixClass::ReportOnly,
                    "Choose an existing directory in the indexer's settings.",
                )));
            }
        }
    }
    Ok(proposals)
}

#[cfg(test)]
mod tests {
    use super::*;
    use doctor_core::testutil::TempTree;

    #[test]
    fn a_direct_dbus_program_is_judged_by_file_existence() {
        let tree = TempTree::new();
        tree.file("/usr/libexec/indexer", "");
        let fs = RootFs::new(tree.root()).unwrap();
        assert!(dbus_program_exists(&fs, "/usr/libexec/indexer").unwrap());
        assert!(!dbus_program_exists(&fs, "/usr/libexec/missing").unwrap());
        assert!(!dbus_program_exists(&fs, "/usr/libexec").unwrap());
    }

    #[test]
    fn user_dirs_keep_the_last_accepted_line_and_spaces_inside_quotes() {
        let text = "XDG_DOWNLOAD_DIR=/ignored\n  XDG_DOWNLOAD_DIR = \"$HOME/\" # comment\n\
                    XDG_DOCUMENTS_DIR=\"$HOMEish/invalid\"\nXDG_DOCUMENTS_DIR=\"/target \" trailing\n\
                    XDG_DOWNLOAD_DIR=\"$HOME/new\" text \"final\" trailing";
        let dirs = user_dir_assignments(text, "/test/u");
        assert_eq!(dirs["DOCUMENTS"], ("/target ".into(), 4));
        assert_eq!(dirs["DOWNLOAD"], ("/test/u/new\" text \"final".into(), 5));
        assert_eq!(
            user_dir_assignments("XDG_DOWNLOAD_DIR=\"$HOME/\"", "/test/u")["DOWNLOAD"].0,
            "/test/u/"
        );
    }

    #[test]
    fn expands_component_variables_and_drops_unset_or_nonpaths() {
        let expand = |entry| {
            expand_path(entry, Some("/test/u"), |name| {
                (name == "HOME").then(|| "/test/u".to_owned())
            })
        };
        assert_eq!(expand("~/Files").as_deref(), Some("/test/u/Files"));
        assert_eq!(expand("~Files").as_deref(), Some("/test/u/Files"));
        assert_eq!(expand("${HOME}/Files").as_deref(), Some("/test/u/Files"));
        assert_eq!(
            expand("/var/$HOME/Files").as_deref(),
            Some("/var//test/u/Files")
        );
        assert_eq!(expand("$HOME").as_deref(), Some("/test/u"));
        assert_eq!(expand("/var/$UNSET/Files"), None);
        assert_eq!(expand("Files"), None);
        assert_eq!(
            absolute_path("/test/u/data/..").unwrap(),
            Path::new("/test/u")
        );
    }
}
