//! The route: whether the release upgrader would offer the target.
//!
//! The Prompt setting is read as the upgrader reads it: from
//! `/etc/update-manager/release-upgrades`, then from every
//! `release-upgrades.d/*.cfg` in byte order of names, a `Prompt` key of
//! the `[DEFAULT]` section (key without regard to case) assigning it, the
//! last assignment winning. `never` and `no` mean never, `lts` means lts,
//! anything else normal (values without regard to case); unset is normal.
//!
//! The Prompt picks an index of `data/releases.toml`: `lts` on an LTS
//! release, `normal` otherwise; development mode uses the `-development`
//! variant of the same index. The offer is the first row after the running
//! codename whose supported flag is set (in development mode, the first
//! row after it); nothing when the running codename is not in the index or
//! the Prompt is never.

use std::os::unix::ffi::OsStrExt;
use std::path::{Path, PathBuf};

use doctor_core::{FileKind, FsError, RootFs};
use serde::Serialize;

use super::{Evidence, Kind, Offered, Verdict};
use crate::data::{ReleaseRow, Releases};

/// The upgrader's main configuration file.
const CONFIG: &str = "/etc/update-manager/release-upgrades";
/// Its drop-in directory; only `*.cfg` files are read.
const DROP_INS: &str = "/etc/update-manager/release-upgrades.d";

/// The resolved Prompt setting.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Prompt {
    /// Offer the next supported release.
    Normal,
    /// Offer the next LTS release, on an LTS release.
    Lts,
    /// Offer nothing.
    Never,
}

impl Prompt {
    /// The value a `Prompt` assignment resolves to.
    fn resolve(value: &str) -> Prompt {
        match value.to_ascii_lowercase().as_str() {
            "never" | "no" => Prompt::Never,
            "lts" => Prompt::Lts,
            _ => Prompt::Normal,
        }
    }
}

/// The Prompt and the assignment that set it.
#[derive(Debug, Clone)]
pub(super) struct Setting {
    /// The resolved value.
    pub prompt: Prompt,
    /// The file (inside the root), line and value of the assignment that
    /// prevailed; `None` when nothing set it.
    pub origin: Option<(String, u32, String)>,
}

/// Reads the Prompt setting under the root.
pub(super) fn read_prompt(fs: &RootFs) -> Result<Setting, FsError> {
    let mut files = vec![PathBuf::from(CONFIG)];
    files.extend(drop_ins(fs)?);
    let mut origin = None;
    for path in files {
        let Some(text) = fs.read_to_string(&path)? else {
            continue;
        };
        if let Some((line, value)) = prompt_assignment(&text) {
            origin = Some((path.to_string_lossy().into_owned(), line, value));
        }
    }
    Ok(Setting {
        prompt: origin
            .as_ref()
            .map_or(Prompt::Normal, |(_, _, value)| Prompt::resolve(value)),
        origin,
    })
}

/// The drop-in files, as paths inside the root: every entry of the
/// drop-in directory whose name ends in `.cfg` and does not begin with a
/// dot, in byte order of names. Names are taken as bytes, so a name that
/// is not UTF-8 counts too; entries that are not regular files are
/// skipped when read.
fn drop_ins(fs: &RootFs) -> Result<Vec<PathBuf>, FsError> {
    let Some(dir) = fs.canonical(DROP_INS)? else {
        return Ok(Vec::new());
    };
    if fs.kind(&dir)? != FileKind::Dir {
        return Ok(Vec::new());
    }
    let io_error = |source| FsError::Io {
        path: PathBuf::from(DROP_INS),
        source,
    };
    // `canonical` has followed every link, so the lexical host path of the
    // directory it names stays inside the root.
    let mut names = Vec::new();
    for entry in std::fs::read_dir(fs.host_path(&dir)?).map_err(io_error)? {
        let name = entry.map_err(io_error)?.file_name();
        let bytes = name.as_bytes();
        if bytes.ends_with(b".cfg") && !bytes.starts_with(b".") {
            names.push(name);
        }
    }
    names.sort_by(|a, b| a.as_bytes().cmp(b.as_bytes()));
    Ok(names
        .into_iter()
        .map(|name| Path::new(DROP_INS).join(name))
        .collect())
}

/// The line and value of the last `Prompt` assignment of the `[DEFAULT]`
/// section of an INI file. Lines are taken trimmed: blank lines and lines
/// starting with `#` or `;` are comments; `[...]` is a section header,
/// and only exactly `[DEFAULT]` opens the default section; any other line
/// with an `=` or `:` is a key line, indented or not, its key (compared
/// without regard to case) and value (trimmed, an inline `#` kept) parted
/// at the first of them. Other lines assign nothing.
fn prompt_assignment(text: &str) -> Option<(u32, String)> {
    let mut in_default = false;
    let mut found: Option<(u32, String)> = None;
    for (index, raw) in text.lines().enumerate() {
        let line = u32::try_from(index + 1).unwrap_or(u32::MAX);
        let trimmed = raw.trim();
        if trimmed.is_empty() || trimmed.starts_with(['#', ';']) {
            continue;
        }
        if let Some(header) = trimmed.strip_prefix('[').and_then(|h| h.strip_suffix(']')) {
            in_default = header == "DEFAULT";
            continue;
        }
        let Some(split) = trimmed.find(['=', ':']) else {
            continue;
        };
        let (key, value) = (trimmed[..split].trim(), trimmed[split + 1..].trim());
        if in_default && key.eq_ignore_ascii_case("prompt") {
            found = Some((line, value.to_owned()));
        }
    }
    found
}

/// The index the upgrader consults for this Prompt, running codename and
/// mode; `None` for Prompt never.
fn index<'r>(
    releases: &'r Releases,
    running: &str,
    prompt: Prompt,
    devel: bool,
) -> Option<&'r [ReleaseRow]> {
    let lists = &releases.lists;
    let lts = match prompt {
        Prompt::Never => return None,
        Prompt::Lts => releases.is_lts(running),
        Prompt::Normal => false,
    };
    Some(match (lts, devel) {
        (false, false) => &lists.normal,
        (true, false) => &lists.lts,
        (false, true) => &lists.development,
        (true, true) => &lists.lts_development,
    })
}

/// The codename the upgrader offers to a system running `running`.
pub(super) fn offer<'r>(
    releases: &'r Releases,
    running: &str,
    prompt: Prompt,
    devel: bool,
) -> Option<&'r str> {
    let rows = index(releases, running, prompt, devel)?;
    let at = rows.iter().position(|row| row.codename == running)?;
    rows[at + 1..]
        .iter()
        .find(|row| devel || row.supported)
        .map(|row| row.codename.as_str())
}

/// The route verdicts for an upgrade from `running` to `to`.
pub(super) fn verdicts(
    releases: &Releases,
    running: &str,
    to: &str,
    setting: &Setting,
) -> Vec<Verdict> {
    let reaches = |prompt, devel| offer(releases, running, prompt, devel) == Some(to);
    let own = setting.prompt;
    let (plain, devel) = (reaches(own, false), reaches(own, true));
    let (normal, normal_devel) = (
        reaches(Prompt::Normal, false),
        reaches(Prompt::Normal, true),
    );
    if plain {
        return Vec::new();
    }
    let evidence: Vec<Evidence> = setting
        .origin
        .iter()
        .map(|(path, line, value)| Evidence::at(path, *line, format!("Prompt={value}")))
        .collect();
    let prompt_name = match own {
        Prompt::Normal => "normal",
        Prompt::Lts => "lts",
        Prompt::Never => "never",
    };
    let mut out = Vec::new();
    if normal || devel || normal_devel {
        if !devel {
            let instead = if normal {
                "with Prompt=normal it would"
            } else {
                "with Prompt=normal its development mode would"
            };
            out.push(Verdict::new(
                Kind::Prompt,
                format!(
                    "the release upgrader does not offer {to} to this {running} system, in either mode, because Prompt is {prompt_name}; {instead}"
                ),
            ));
        }
        if !normal {
            out.push(Verdict::new(
                Kind::DevelopmentOnly,
                format!(
                    "{to} is offered to {running} only in the upgrader's development mode (`do-release-upgrade -d`)"
                ),
            ));
        }
    } else {
        let normal_offer = offer(releases, running, Prompt::Normal, false);
        let devel_offer = offer(releases, running, Prompt::Normal, true);
        let describe = |offered: Option<&str>| offered.unwrap_or("nothing").to_owned();
        let mut verdict = Verdict::new(
            Kind::ReleasePath,
            format!(
                "no upgrade route leads from {running} to {to}: with Prompt=normal the upgrader offers {}, and {} in development mode",
                describe(normal_offer),
                describe(devel_offer)
            ),
        );
        verdict.offered = Some(Offered {
            normal: normal_offer.map(str::to_owned),
            devel: devel_offer.map(str::to_owned),
        });
        out.push(verdict);
    }
    for verdict in &mut out {
        verdict.evidence = evidence.clone();
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::data;

    fn offers(running: &str, prompt: Prompt) -> (Option<&'static str>, Option<&'static str>) {
        let r = data::releases();
        (
            offer(r, running, prompt, false),
            offer(r, running, prompt, true),
        )
    }

    #[test]
    fn picks_match_the_upgrader() {
        use Prompt::{Lts, Never, Normal};
        assert_eq!(offers("resolute", Lts), (None, None));
        assert_eq!(offers("resolute", Normal), (None, Some("stonking")));
        assert_eq!(offers("resolute", Never), (None, None));
        assert_eq!(offers("noble", Normal), (Some("resolute"), None));
        assert_eq!(offers("noble", Lts), (Some("resolute"), Some("resolute")));
        assert_eq!(offers("questing", Normal), (Some("resolute"), None));
        assert_eq!(offers("questing", Lts), (Some("resolute"), None));
        assert_eq!(offers("plucky", Normal).0, Some("resolute"));
        assert_eq!(offers("oracular", Normal).0, Some("resolute"));
        assert_eq!(offers("jammy", Lts).0, Some("noble"));
        assert_eq!(offers("jammy", Normal).0, Some("noble"));
        assert_eq!(offers("stonking", Normal), (None, Some("tenacious")));
        assert_eq!(offers("bionic", Normal), (None, None));
    }

    #[test]
    fn prompt_files_are_read_like_the_upgrader() {
        assert_eq!(
            prompt_assignment("[DEFAULT]\n# c\nPrompt=lts\n"),
            Some((3, "lts".into()))
        );
        assert_eq!(
            prompt_assignment("[DEFAULT]\nprompt = Never\nPROMPT: normal\n"),
            Some((3, "normal".into()))
        );
        assert_eq!(prompt_assignment("[other]\nPrompt=lts\n"), None);
        assert_eq!(prompt_assignment("[default]\nPrompt=lts\n"), None);
        assert_eq!(prompt_assignment("Prompt=lts\n"), None);
        assert_eq!(
            prompt_assignment("[DEFAULT]\n  Prompt = never\n"),
            Some((2, "never".into()))
        );
        assert_eq!(
            prompt_assignment("[DEFAULT]\nOther=x\n  Prompt=never\n"),
            Some((3, "never".into()))
        );
        assert_eq!(
            prompt_assignment("[DEFAULT]\nPrompt=lts\n[x]\nPrompt=never\n"),
            Some((2, "lts".into()))
        );
        assert_eq!(
            prompt_assignment("[DEFAULT]\nPrompt=lts # keep\n"),
            Some((2, "lts # keep".into()))
        );
        assert_eq!(
            prompt_assignment("[DEFAULT]\nPrompt=\n  lts\n"),
            Some((2, String::new()))
        );
        assert_eq!(Prompt::resolve("NO"), Prompt::Never);
        assert_eq!(Prompt::resolve("LTS"), Prompt::Lts);
        assert_eq!(Prompt::resolve("weekly"), Prompt::Normal);
        assert_eq!(Prompt::resolve(""), Prompt::Normal);
    }

    fn kinds(running: &str, to: &str, prompt: Prompt) -> Vec<Kind> {
        let setting = Setting {
            prompt,
            origin: None,
        };
        verdicts(data::releases(), running, to, &setting)
            .iter()
            .map(|v| v.kind)
            .collect()
    }

    #[test]
    fn route_verdicts() {
        use Prompt::{Lts, Never, Normal};
        assert_eq!(
            kinds("resolute", "stonking", Lts),
            [Kind::Prompt, Kind::DevelopmentOnly]
        );
        assert_eq!(
            kinds("resolute", "stonking", Normal),
            [Kind::DevelopmentOnly]
        );
        assert_eq!(
            kinds("resolute", "stonking", Never),
            [Kind::Prompt, Kind::DevelopmentOnly]
        );
        assert!(kinds("noble", "resolute", Lts).is_empty());
        assert_eq!(kinds("noble", "resolute", Never), [Kind::Prompt]);
        assert_eq!(kinds("jammy", "resolute", Lts), [Kind::ReleasePath]);
        assert_eq!(kinds("resolute", "noble", Normal), [Kind::ReleasePath]);
        assert_eq!(kinds("resolute", "tenacious", Normal), [Kind::ReleasePath]);
        let setting = Setting {
            prompt: Lts,
            origin: Some((CONFIG.into(), 14, "lts".into())),
        };
        let found = verdicts(data::releases(), "jammy", "resolute", &setting);
        assert_eq!(
            found[0].offered,
            Some(Offered {
                normal: Some("noble".into()),
                devel: None
            })
        );
        assert_eq!(found[0].evidence[0].line, Some(14));
    }
}
