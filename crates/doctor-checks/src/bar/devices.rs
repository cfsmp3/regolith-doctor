//! BAR-003: battery and network devices the bar's blocks watch.
//!
//! - an i3xrocks `battery` block whose `instance`, or an i3status-rs
//!   `battery` block whose `device`, is neither empty nor `DisplayDevice`
//!   and names nothing under `/sys/class/power_supply/`;
//! - an i3xrocks `net-traffic` block whose `instance`, or an i3status-rs
//!   `net` block whose literal `device`, names nothing under
//!   `/sys/class/net/`.
//!
//! The candidates are the power supplies whose `type` is `Battery`, and
//! the interfaces but `lo`, in byte order. With exactly one candidate and
//! the setting in a home file, the fix puts it in place of the value.

use doctor_core::fix::{Edit, FileEdit, Proposal, Repair};
use doctor_core::i3status_rs::Outcome;
use doctor_core::{CheckError, FileKind, FixClass, RootFs, Session, Severity};

use super::BarDevices;
use crate::desktop::{Desktop, at, finding};

const POWER_SUPPLY: &str = "/sys/class/power_supply";
const NET: &str = "/sys/class/net";

/// What a device setting names.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Kind {
    Battery,
    Interface,
}

impl Kind {
    fn folder(self) -> &'static str {
        match self {
            Kind::Battery => POWER_SUPPLY,
            Kind::Interface => NET,
        }
    }

    fn what(self) -> &'static str {
        match self {
            Kind::Battery => "battery",
            Kind::Interface => "network interface",
        }
    }
}

/// How a replacement value is written in its file.
type Writer = fn(&str) -> String;

/// One device setting of a block.
struct Setting {
    session: Session,
    kind: Kind,
    block: String,
    key: &'static str,
    value: String,
    path: String,
    line: u32,
    /// The bytes of the value in the file, and how a replacement is
    /// written there.
    span: Option<(std::ops::Range<usize>, Writer)>,
}

pub(super) fn evaluate(desktop: &mut Desktop<'_>) -> Result<Vec<Proposal>, CheckError> {
    let mut settings = Vec::new();
    if desktop.installed(Session::I3) {
        if let Some(model) = desktop.i3_bar()? {
            for block in &model.bar.blocks {
                let kind = match block.name.as_str() {
                    "battery" => Kind::Battery,
                    "net-traffic" => Kind::Interface,
                    _ => continue,
                };
                let (Some(value), Some((path, line))) =
                    (block.get("instance"), block.origin("instance"))
                else {
                    continue;
                };
                let span = value_span(&desktop.cx.fs, path, line)?;
                settings.push(Setting {
                    session: Session::I3,
                    kind,
                    block: format!("[{}]", block.name),
                    key: "instance",
                    value: value.to_owned(),
                    path: path.to_owned(),
                    line,
                    span: span.map(|s| (s, plain as Writer)),
                });
            }
        }
    }
    if desktop.installed(Session::Sway) {
        let runs = desktop.sway_bar_runs()?;
        let config = desktop.sway_bar()?;
        if let (true, Outcome::Loaded, Some(path)) = (runs, config.outcome, &config.path) {
            for block in &config.blocks {
                let kind = match block.block.as_str() {
                    "battery" => Kind::Battery,
                    "net" => Kind::Interface,
                    _ => continue,
                };
                let Some(value) = block.string("device") else {
                    continue;
                };
                if kind == Kind::Interface
                    && value.contains([
                        '^', '$', '*', '+', '?', '(', ')', '[', ']', '{', '}', '|', '\\',
                    ])
                {
                    continue;
                }
                settings.push(Setting {
                    session: Session::Sway,
                    kind,
                    block: block.block.clone(),
                    key: "device",
                    value: value.to_owned(),
                    path: path.clone(),
                    line: block.line,
                    span: block
                        .spans
                        .get("device")
                        .map(|s| (s.clone(), quoted as Writer)),
                });
            }
        }
    }
    let mut out = Vec::new();
    for setting in settings {
        if setting.value.is_empty()
            || (setting.kind == Kind::Battery && setting.value == "DisplayDevice")
        {
            continue;
        }
        let fs = &desktop.cx.fs;
        let folder = setting.kind.folder();
        if !setting.value.contains('/') && fs.entry_exists(format!("{folder}/{}", setting.value))? {
            continue;
        }
        let candidates = candidates(fs, setting.kind)?;
        let what = setting.kind.what();
        let listed = if candidates.is_empty() {
            format!("there is no {what} under {folder}")
        } else {
            format!("the candidates are {}", candidates.join(", "))
        };
        let home_file = desktop.in_home(&setting.path);
        let repair = match (&candidates[..], &setting.span, home_file) {
            ([only], Some((range, write)), true) => Repair::Edits(vec![FileEdit {
                path: setting.path.clone(),
                edit: Edit::Splice {
                    range: range.clone(),
                    expect: current_bytes(fs, &setting.path, range)?,
                    with: write(only).into_bytes(),
                },
            }]),
            _ => Repair::None,
        };
        let fix = match &repair {
            Repair::Edits(_) => format!("Set {} to {}.", setting.key, candidates[0]),
            _ => format!("Set {} to the {what} to watch; {listed}.", setting.key),
        };
        out.push(Proposal {
            finding: finding(
                BarDevices::ID,
                Severity::Warning,
                FixClass::Guided,
                &[setting.session],
                format!(
                    "The bar block {} watches the {what} {}, which is not under {folder}; {listed}",
                    setting.block, setting.value
                ),
                vec![at(
                    &setting.path,
                    Some(setting.line),
                    format!("{} = {}", setting.key, setting.value),
                )],
                fix,
            ),
            repair,
        });
    }
    Ok(out)
}

/// The devices to suggest, in byte order.
fn candidates(fs: &RootFs, kind: Kind) -> Result<Vec<String>, CheckError> {
    let folder = kind.folder();
    if fs.kind(folder)? != FileKind::Dir {
        return Ok(Vec::new());
    }
    let mut out = Vec::new();
    for name in fs.read_dir(folder)? {
        let keep = match kind {
            Kind::Battery => fs
                .read_to_string(format!("{folder}/{name}/type"))?
                .is_some_and(|t| t.trim() == "Battery"),
            Kind::Interface => name != "lo",
        };
        if keep {
            out.push(name);
        }
    }
    Ok(out)
}

/// The bytes of an i3xrocks value: what follows the first `=` on its line,
/// up to the newline.
fn value_span(
    fs: &RootFs,
    path: &str,
    line: u32,
) -> Result<Option<std::ops::Range<usize>>, CheckError> {
    let bytes = fs.read(path)?.unwrap_or_default();
    Ok((line as usize).checked_sub(1).and_then(|index| {
        let lines = || bytes.split(|&b| b == b'\n');
        let start: usize = lines().take(index).map(|text| text.len() + 1).sum();
        let text = lines().nth(index)?;
        let eq = text.iter().position(|&b| b == b'=')?;
        Some(start + eq + 1..start + text.len())
    }))
}

fn current_bytes(
    fs: &RootFs,
    path: &str,
    range: &std::ops::Range<usize>,
) -> Result<Vec<u8>, CheckError> {
    Ok(fs
        .read(path)?
        .and_then(|bytes| bytes.get(range.clone()).map(<[u8]>::to_vec))
        .unwrap_or_default())
}

fn plain(name: &str) -> String {
    name.to_owned()
}

fn quoted(name: &str) -> String {
    format!("\"{name}\"")
}
