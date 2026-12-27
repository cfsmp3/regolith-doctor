use std::collections::{BTreeMap, HashSet};

use doctor_core::installed::PackageSystem;
use doctor_core::session::desktop::KeyFile;
use doctor_core::session::mimeapps::{self, Candidate, Handler, Lookup};
use doctor_core::session::{Inputs, SessionModel, join};
use doctor_core::{CheckError, Evidence, Finding, FsError, Session, Severity};

use super::{BOTH, Facts, Key, Preferences, finding, is_true, note, values};

const FOLDER: &str = "inode/directory";
const PROMPTER: &str = "org.gnome.keyring.SystemPrompter";

fn judged(preferences: &Preferences) -> Vec<&str> {
    let mut types = vec![FOLDER];
    if is_true(preferences.never.as_ref()) {
        return types;
    }
    if let Some(start) = &preferences.start {
        let excluded: HashSet<_> = Key::strings(&start.default)
            .chain(values(preferences.ignore.as_ref()))
            .chain(values(preferences.folder.as_ref()))
            .collect();
        let mut seen = HashSet::new();
        types.extend(values(Some(start)).filter(|kind| {
            kind.starts_with("x-content/") && !excluded.contains(kind) && seen.insert(*kind)
        }));
    }
    types
}

fn association(candidate: &Candidate, detail: impl Into<String>) -> Evidence {
    Evidence::file(&candidate.path)
        .at_line(candidate.line)
        .with_note(detail)
}

fn working_handler(session: Session, handler: &Handler) -> Evidence {
    Evidence::file(&handler.desktop_file)
        .with_note(format!("{session} resolves to {}", handler.candidate.id))
}

fn has_prompter(inputs: &Inputs, directories: &[String]) -> Result<bool, FsError> {
    for directory in directories {
        for name in inputs.fs.read_dir(directory)? {
            if !name.ends_with(".service") {
                continue;
            }
            if inputs
                .fs
                .read(join(directory, &name))?
                .is_some_and(|bytes| declares_prompter(&bytes))
            {
                return Ok(true);
            }
        }
    }
    Ok(false)
}

fn declares_prompter(bytes: &[u8]) -> bool {
    let service = KeyFile::parse_group(bytes, "D-BUS Service");
    service.valid
        && service
            .string("Name")
            .is_some_and(|name| name.trim_end() == PROMPTER)
}

fn prompter(inputs: &Inputs, model: &SessionModel) -> Result<Option<Finding>, FsError> {
    let directories: Vec<_> = mimeapps::data_dirs(inputs, model)
        .iter()
        .map(|directory| join(directory, "dbus-1/services"))
        .collect();
    if has_prompter(inputs, &directories)? {
        return Ok(None);
    }
    let package = match inputs.system {
        PackageSystem::Dpkg => "gcr",
        PackageSystem::Rpm => "gcr3",
    };
    Ok(Some(finding(
        4,
        "no-prompter",
        Severity::Warning,
        &[Session::Sway],
        format!("Encrypted media stay locked without the system prompter. Check {package}."),
        [note(format!(
            "No service declares {PROMPTER} in {}. Install or repair {package}.",
            directories.join(", ")
        ))],
    )))
}

pub(super) fn check(facts: &Facts, selected: Option<Session>) -> Result<Vec<Finding>, CheckError> {
    let mut by_type: BTreeMap<&str, Vec<(Session, Handler)>> = BTreeMap::new();
    let mut findings = Vec::new();
    let compare = selected.is_none() && facts.sessions.len() == BOTH.len();
    for session in facts.selected(selected) {
        let tag = session.model.spec.session;
        let mut lookup = Lookup::read(&facts.inputs, &session.model)?;
        for mime in judged(&session.preferences) {
            let result = lookup.resolve(mime)?;
            if let Some(handler) = result.handler {
                if let Some(first) = result
                    .first_default
                    .filter(|first| first.id != handler.candidate.id)
                {
                    findings.push(finding(
                        4,
                        "bad-handler",
                        Severity::Warning,
                        &[tag],
                        format!(
                            "{} cannot open {mime}. The session falls back to {}.",
                            first.id, handler.candidate.id
                        ),
                        [
                            association(&first, format!("{mime}: {} does not load", first.id)),
                            working_handler(tag, &handler),
                        ],
                    ));
                }
                if compare {
                    by_type.entry(mime).or_default().push((tag, handler));
                }
            } else {
                let evidence = result.first_default.map_or_else(
                    || note(format!("No desktop entry resolves {mime}")),
                    |first| {
                        association(
                            &first,
                            format!("{mime}: {} and all fallbacks failed to load", first.id),
                        )
                    },
                );
                findings.push(finding(
                    4,
                    "no-handler",
                    Severity::Warning,
                    &[tag],
                    format!("There is no default application for {mime}"),
                    [evidence],
                ));
            }
        }
        if tag == Session::Sway && facts.powerd_installed {
            findings.extend(prompter(&facts.inputs, &session.model)?);
        }
    }
    for (mime, handlers) in by_type {
        let [(left_tag, left), (right_tag, right)] = handlers.as_slice() else {
            continue;
        };
        if left.candidate.id != right.candidate.id {
            findings.push(finding(
                4,
                "differs",
                Severity::Info,
                BOTH,
                format!(
                    "{left_tag} opens {mime} with {}, while {right_tag} uses {}",
                    left.candidate.id, right.candidate.id
                ),
                [
                    association(
                        &left.candidate,
                        format!("{mime}: {left_tag} selects {}", left.candidate.id),
                    ),
                    association(
                        &right.candidate,
                        format!("{mime}: {right_tag} selects {}", right.candidate.id),
                    ),
                ],
            ));
        }
    }
    Ok(findings)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_service_declares_the_exact_prompter_name() {
        assert!(declares_prompter(
            b"[D-BUS Service]\nName=org.gnome.keyring.SystemPrompter\nExec=/usr/bin/gcr\n"
        ));
        for bytes in [
            &b"[D-BUS Service]\nName=org.gnome.keyring.SystemPrompterDemo\n"[..],
            &b"[Wrong Group]\nName=org.gnome.keyring.SystemPrompter\n"[..],
            &b"[D-BUS Service]\n#Name=org.gnome.keyring.SystemPrompter\n"[..],
        ] {
            assert!(!declares_prompter(bytes));
        }
    }
}
