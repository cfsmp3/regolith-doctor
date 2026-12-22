//! `report`: the support report. Every section regolith-diagnostic prints,
//! built from the doctor's models, then the findings; private data is
//! replaced unless `--no-redact` is given, and `-o FILE` writes the text,
//! the JSON form and a snapshot as one deterministic `.tar.gz` bundle.

mod sections;
mod text;

use std::fs;
use std::io::{self, Write as _};
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::SystemTime;

use doctor_core::dpkg::Package;
use doctor_core::installed::{self, PackageSystem};
use doctor_core::probe::{JOURNAL, Probes, Recording, SESSION_ENVIRONMENT, SYSTEM_UNAME, snapshot};
use doctor_core::redact::{self, Counts, Redactor, Subjects, User};
use doctor_core::utc::Utc;
use doctor_core::{Context, ExitStatus, Report, RootFs, Selection, Session, archive, sha256};
use serde::Serialize;
use serde_json::Value;

use crate::Failure;
use crate::cli::{Global, SessionArg};
use sections::{Inputs, Sections};

/// The version of the JSON report and of the `-o` summary line.
const SCHEMA_VERSION: u32 = 1;

/// The directory the bundle's members are in.
const BUNDLE_DIR: &str = "regolith-report";

/// The journal fields a report's snapshot keeps.
const JOURNAL_FIELDS: [&str; 5] = [
    "_SYSTEMD_USER_UNIT",
    "UNIT",
    "PRIORITY",
    "MESSAGE",
    "__REALTIME_TIMESTAMP",
];

/// The uids of ordinary accounts.
const ACCOUNT_UIDS: std::ops::RangeInclusive<u32> = 1000..=59999;

/// Login names shorter than this are never replaced.
const MIN_NAME: usize = 3;

/// `report`'s own options.
pub struct ReportArgs<'a> {
    /// `--session`.
    pub session: Option<SessionArg>,
    /// Whether private data is replaced.
    pub redact: bool,
    /// `-o FILE`.
    pub output: Option<&'a Path>,
}

/// Where the session answers come from.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
enum Source {
    Live,
    Snapshot,
}

/// The JSON report.
#[derive(Serialize)]
struct Document<'a> {
    schema_version: u32,
    generated_at: Option<&'a str>,
    source: Option<Source>,
    redacted: bool,
    redactions: Counts,
    sessions: &'a [Session],
    sections: &'a Sections,
    findings: &'a Report,
}

pub fn report(
    global: &Global,
    probes: Arc<Probes>,
    args: &ReportArgs<'_>,
) -> Result<ExitStatus, Failure> {
    if let Some(output) = args.output {
        check_output(output)?;
    }
    let fs = RootFs::new(&global.root).map_err(|e| Failure::Error(e.to_string()))?;
    let home = crate::home(global);
    let home_text = home.as_deref().map(|h| h.to_string_lossy().into_owned());
    let system = PackageSystem::of(&fs).map_err(|e| Failure::Error(e.to_string()))?;
    let packages = installed::read_database(&fs).map_err(|e| Failure::Error(e.to_string()))?;

    // Under --snapshot the document is read again for the bundle: the
    // replayed document is stored as it was written, keys it does not
    // need included.
    let replayed = match &global.snapshot {
        Some(dir) => Some(snapshot::load_document(dir).map_err(|e| Failure::Error(e.to_string()))?),
        None => None,
    };
    let (source, time) = match (&replayed, probes.is_live()) {
        (Some((_, recording)), _) => (Some(Source::Snapshot), recording.recorded_at.clone()),
        (None, true) => (
            Some(Source::Live),
            Some(Utc::from_system(SystemTime::now()).rfc3339()),
        ),
        (None, false) => (None, None),
    };

    let sessions = reported_sessions(&fs, &probes, args.session);
    let sections = sections::collect(&Inputs {
        fs: &fs,
        home: home_text.as_deref(),
        probes: &probes,
        sessions: &sessions,
        packages: packages.as_deref(),
        system,
    })
    .map_err(|e| Failure::Error(e.to_string()))?;

    let cx = Context {
        fs: fs.clone(),
        home: home.clone(),
        user: global.user.clone(),
        probes: Arc::clone(&probes),
        runs: Arc::default(),
    };
    let selection = Selection {
        session: match sessions.as_slice() {
            [only] => Some(*only),
            _ => None,
        },
        // The report starts no program but the journal reader.
        skip_programs: true,
        ..Selection::default()
    };
    let findings = doctor_checks::registry().run(&cx, &selection);

    let mut snapshot_doc = match replayed {
        Some((doc, _)) => doc,
        None if probes.is_live() => {
            let mut recording = probes.record();
            recording.recorded_at = time.clone();
            recording.to_json()
        }
        None => Recording {
            session: None,
            socket: None,
            recorded_at: None,
            probes: Default::default(),
        }
        .to_json(),
    };
    minimize_journal(&mut snapshot_doc);

    let mut document = Document {
        schema_version: SCHEMA_VERSION,
        generated_at: time.as_deref(),
        source,
        redacted: args.redact,
        redactions: Counts::default(),
        sessions: &sessions,
        sections: &sections,
        findings: &findings,
    };
    let text = text::render(
        time.as_deref(),
        &sections,
        &crate::findings_text(&findings, false),
    );
    let mut json = pretty(&document)?;
    let mut snapshot_json = pretty(&snapshot_doc)?;
    let text = if args.redact {
        let report_strings = redact::json_strings(&json);
        let snapshot_strings = redact::json_strings(&snapshot_json);
        let subjects = subjects(&fs, home_text.as_deref(), &probes, packages.as_deref());
        let texts = std::iter::once(text.as_str())
            .chain(report_strings.iter().map(String::as_str))
            .chain(snapshot_strings.iter().map(String::as_str));
        let redactor = Redactor::plan(&subjects, texts);
        // The counts are numbers, which redaction leaves alone.
        document.redactions = redactor.counts();
        json = redact::map_json_strings(&pretty(&document)?, |s| redactor.apply(s));
        snapshot_json = redact::map_json_strings(&snapshot_json, |s| redactor.apply(s));
        // The role is a fixed label even when the account is named "user".
        // Paths inside administrator labels remain subject to redaction.
        let user = redactor.apply("user");
        if user != "user" {
            let encoded = serde_json::Value::from(user.as_str());
            json = json.replace(&format!("\"layer\": {encoded}"), "\"layer\": \"user\"");
        }
        redactor
            .apply(&text)
            .replace(&format!(" (layer: {user})"), " (layer: user)")
    } else {
        text
    };

    match args.output {
        None => {
            let out = if global.json { json } else { text };
            write_stdout(out.as_bytes())?;
        }
        Some(output) => {
            let tar = archive::ustar(&[
                (&format!("{BUNDLE_DIR}/report.txt"), text.as_bytes()),
                (&format!("{BUNDLE_DIR}/report.json"), json.as_bytes()),
                (
                    &format!("{BUNDLE_DIR}/snapshot.json"),
                    snapshot_json.as_bytes(),
                ),
            ])
            .map_err(|e| Failure::Error(e.to_string()))?;
            let bundle = archive::gzip(&tar);
            write_bundle(output, &bundle)?;
            let given = output.to_string_lossy();
            let line = if global.json {
                #[derive(Serialize)]
                struct Written<'a> {
                    schema_version: u32,
                    bundle: &'a str,
                    size: usize,
                    sha256: String,
                }
                let written = Written {
                    schema_version: SCHEMA_VERSION,
                    bundle: &given,
                    size: bundle.len(),
                    sha256: sha256::hex(&bundle),
                };
                serde_json::to_string(&written)
                    .map_err(|e| Failure::Error(format!("cannot write JSON: {e}")))?
            } else {
                format!("wrote {given}")
            };
            write_stdout(format!("{line}\n").as_bytes())?;
        }
    }
    Ok(ExitStatus::Clean)
}

/// The sessions the report covers, sway first: `--session`, else the
/// session type, else the installed sessions, else i3.
fn reported_sessions(fs: &RootFs, probes: &Probes, arg: Option<SessionArg>) -> Vec<Session> {
    let chosen = match arg {
        Some(SessionArg::I3) => vec![Session::I3],
        Some(SessionArg::Sway) => vec![Session::Sway],
        Some(SessionArg::Both) => vec![Session::Sway, Session::I3],
        None => {
            let session_type = probes
                .data(SESSION_ENVIRONMENT)
                .and_then(|d| d.get("XDG_SESSION_TYPE"))
                .and_then(Value::as_str);
            match session_type {
                Some("wayland") => vec![Session::Sway],
                Some("x11") => vec![Session::I3],
                _ => {
                    let installed = sections::installed_sessions(fs);
                    if installed.is_empty() {
                        vec![Session::I3]
                    } else {
                        installed
                    }
                }
            }
        }
    };
    [Session::Sway, Session::I3]
        .into_iter()
        .filter(|s| chosen.contains(s))
        .collect()
}

/// Refuses an `-o` path that exists or whose parent is not a directory.
fn check_output(output: &Path) -> Result<(), Failure> {
    let refuse = |why: &str| Failure::Error(format!("cannot write {}: {why}", output.display()));
    if output.file_name().is_none() {
        return Err(refuse("not a file name"));
    }
    if fs::symlink_metadata(output).is_ok() {
        return Err(refuse("it already exists"));
    }
    if !parent(output).is_dir() {
        return Err(refuse("its parent is not an existing directory"));
    }
    Ok(())
}

/// The directory a path is in; `.` for a bare name.
fn parent(path: &Path) -> &Path {
    match path.parent() {
        Some(p) if !p.as_os_str().is_empty() => p,
        _ => Path::new("."),
    }
}

/// Writes the bundle to a mode-0600 sibling, then renames it into place;
/// nothing is left behind when that fails.
fn write_bundle(output: &Path, bundle: &[u8]) -> Result<(), Failure> {
    let name = output.file_name().unwrap_or_default().to_string_lossy();
    let temporary: PathBuf = parent(output).join(format!(".{name}.{}.tmp", std::process::id()));
    let written = fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(&temporary)
        .and_then(|mut file| {
            file.write_all(bundle)?;
            file.sync_all()
        });
    if let Err(e) = written {
        let _ = fs::remove_file(&temporary);
        return Err(Failure::Error(format!(
            "cannot write {}: {e}",
            output.display()
        )));
    }
    // Checked again: the file may have appeared while the report ran.
    let renamed = if fs::symlink_metadata(output).is_ok() {
        Err(io::Error::new(
            io::ErrorKind::AlreadyExists,
            "it already exists",
        ))
    } else {
        fs::rename(&temporary, output)
    };
    renamed.map_err(|e| {
        let _ = fs::remove_file(&temporary);
        Failure::Error(format!("cannot write {}: {e}", output.display()))
    })
}

fn write_stdout(bytes: &[u8]) -> Result<(), Failure> {
    let mut out = io::stdout().lock();
    out.write_all(bytes)
        .and_then(|()| out.flush())
        .map_err(|e| Failure::Error(format!("cannot write output: {e}")))
}

fn pretty<T: Serialize>(value: &T) -> Result<String, Failure> {
    serde_json::to_string_pretty(value)
        .map(|mut s| {
            s.push('\n');
            s
        })
        .map_err(|e| Failure::Error(format!("cannot write JSON: {e}")))
}

/// Keeps only [`JOURNAL_FIELDS`] in each journal entry of a snapshot
/// document.
fn minimize_journal(doc: &mut Value) {
    let entries = doc
        .get_mut("probes")
        .and_then(|p| p.get_mut(JOURNAL))
        .and_then(|j| j.get_mut("data"))
        .and_then(Value::as_array_mut);
    for entry in entries.into_iter().flatten() {
        if let Some(fields) = entry.as_object_mut() {
            fields.retain(|key, _| JOURNAL_FIELDS.contains(&key.as_str()));
        }
    }
}

/// One line of the root's `passwd`.
struct Account {
    name: String,
    uid: u32,
    home: String,
}

fn accounts(fs: &RootFs) -> Vec<Account> {
    let text = fs
        .read_to_string("/etc/passwd")
        .ok()
        .flatten()
        .unwrap_or_default();
    text.lines()
        .filter_map(|line| {
            let fields: Vec<&str> = line.split(':').collect();
            let name = *fields.first()?;
            let uid = fields.get(2)?.parse().ok()?;
            let home = *fields.get(5)?;
            (!name.is_empty()).then(|| Account {
                name: name.to_owned(),
                uid,
                home: home.to_owned(),
            })
        })
        .collect()
}

/// A home path as compared and replaced: absolute, not `/`, without a
/// trailing slash.
fn home_path(path: &str) -> Option<String> {
    let trimmed = path.trim_end_matches('/');
    (path.starts_with('/') && !trimmed.is_empty()).then(|| trimmed.to_owned())
}

/// What redaction looks for on this system.
fn subjects(
    fs: &RootFs,
    home: Option<&str>,
    probes: &Probes,
    packages: Option<&[Package]>,
) -> Subjects {
    let home = home.and_then(home_path);
    // Words a login or host name is never replaced as: the distribution's
    // and the installed packages' names.
    let mut words: Vec<String> = Vec::new();
    if let Ok(Some(os)) = doctor_core::os_release::read(fs) {
        for key in ["ID", "ID_LIKE", "VERSION_CODENAME"] {
            words.extend(
                os.get(key)
                    .unwrap_or_default()
                    .split_whitespace()
                    .map(str::to_owned),
            );
        }
    }
    words.extend(
        packages
            .unwrap_or_default()
            .iter()
            .filter(|p| p.is_present())
            .map(|p| p.name.clone()),
    );
    let replaceable = |name: &str| {
        name.chars().count() >= MIN_NAME && !words.iter().any(|w| w.eq_ignore_ascii_case(name))
    };

    let accounts = accounts(fs);
    let mut chosen: Vec<&Account> = accounts
        .iter()
        .filter(|a| ACCOUNT_UIDS.contains(&a.uid) || (home.is_some() && home_path(&a.home) == home))
        .collect();
    chosen.sort_by_key(|a| a.uid);
    let mut users: Vec<User> = Vec::new();
    for account in chosen {
        if users.iter().all(|u| u.name != account.name) {
            users.push(User {
                number: users.len() + 1,
                name: account.name.clone(),
                replace_name: replaceable(&account.name),
                home: home_path(&account.home),
            });
        }
    }
    // A home no account has belongs to a directory-service login, named
    // after its last component.
    let unowned = home.as_ref().filter(|home| {
        !accounts
            .iter()
            .any(|a| home_path(&a.home).as_ref() == Some(*home))
    });
    if let Some((home, name)) = unowned
        .and_then(|home| home.rsplit_once('/').map(|(_, name)| (home, name)))
        .filter(|(_, name)| !name.is_empty())
    {
        users.push(User {
            number: users.len() + 1,
            name: name.to_owned(),
            replace_name: replaceable(name),
            home: Some(home.clone()),
        });
    }

    let mut hostnames = Vec::new();
    let hostname_file = fs.read_to_string("/etc/hostname").ok().flatten();
    if let Some(first) = hostname_file
        .as_deref()
        .and_then(|text| text.lines().next())
        .map(str::trim)
        .filter(|first| !first.is_empty())
    {
        hostnames.push(first.to_owned());
    }
    if let Some(node) = probes
        .data(SYSTEM_UNAME)
        .and_then(|d| d.get("nodename"))
        .and_then(Value::as_str)
        .filter(|n| !n.is_empty())
    {
        hostnames.push(node.to_owned());
    }
    let machine_id = fs
        .read_to_string("/etc/machine-id")
        .ok()
        .flatten()
        .and_then(|t| t.lines().next().map(|l| l.trim().to_owned()))
        .filter(|id| !id.is_empty());

    Subjects {
        users,
        hostnames,
        spared: words,
        machine_id,
    }
}
