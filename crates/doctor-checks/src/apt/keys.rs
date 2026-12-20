//! APT-003: can the current-archive entries be verified with a Regolith
//! key?
//!
//! Each enabled `deb` combination on the current archive host is judged
//! from its `Signed-By` value (keyring paths, fingerprints or an inline
//! key) or, without one, from the keys in `/etc/apt/trusted.gpg.d` and,
//! where the installed apt still reads it, `/etc/apt/trusted.gpg`. A
//! combination without `Signed-By` whose source another entry names with
//! one is judged by that entry's keys, as apt merges the two (unless apt
//! refuses the pair, which APT-004 reports). Entries marked `trusted=yes`
//! are left to APT-010, and one-line entries apt rejects as malformed to
//! APT-004. The first evidence note is the reason word.
//!
//! What apt can use depends on the apt version installed in the tree (the
//! `Version:` of the installed `apt` package in the dpkg status); see
//! [`AptKeyrings::for_version`].
//!
//! Every finding has the same guided repair, whatever its reason: the
//! archive keyring the doctor carries goes to its place, and the entry apt
//! judges (the signed entry a merged one is judged by) gets it as its whole
//! `Signed-By`, together with every other signed entry of its sources (see
//! [`keyring`](super::keyring)).

use std::time::{SystemTime, UNIX_EPOCH};

use doctor_core::fix::{Proposal, Repair};
use doctor_core::openpgp::{self, Encoding, PublicKey};
use doctor_core::sources::{Entry, SignedBy, is_true, is_valid_file_name};
use doctor_core::{CheckError, Context, Evidence, Finding, Severity, dpkg};

use super::keyring::{self, Keyring};
use super::{
    Origin, SigningKey, apt_version, finding, findings, live_sources, merged_signer, signed_by,
    targets,
};
use crate::data;

/// The legacy keyring and keyring directory apt trusts for every source.
const TRUSTED_GPG: &str = "/etc/apt/trusted.gpg";
const TRUSTED_GPG_D: &str = "/etc/apt/trusted.gpg.d";

/// How the installed apt reads keyrings.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct AptKeyrings {
    /// How the encoding of a file named by `Signed-By` is told.
    signed_by: Encoding,
    /// How the encoding of `/etc/apt/trusted.gpg` and of the files in
    /// `/etc/apt/trusted.gpg.d` is told.
    trusted: Encoding,
    /// Whether `/etc/apt/trusted.gpg` is still read.
    reads_trusted_gpg: bool,
    /// Whether a file in `/etc/apt/trusted.gpg.d` counts only when its name
    /// uses letters, digits, `_`, `-` and `.` (otherwise any `*.gpg` or
    /// `*.asc` name counts).
    trusted_names_checked: bool,
    /// Whether a missing file among those `Signed-By` names fails the entry
    /// even when another named file holds the key.
    missing_file_fails: bool,
    /// Whether a named file holding no key apt can use does the same.
    keyless_file_fails: bool,
}

impl AptKeyrings {
    /// From the installed apt's `(major, minor)` version, as measured on
    /// apt 2.6, 2.8, 3.0, 3.1, 3.2 and 3.3:
    ///
    /// | apt | `Signed-By` file | trusted keyrings | `trusted.gpg` |
    /// |---|---|---|---|
    /// | before 3.0 | `.asc`/`.gpg` by name, others by contents | by name | read |
    /// | 3.0.x, 3.3.x | by contents | by name | not read |
    /// | 3.1.x, 3.2.x | by name | by name | not read |
    /// | unknown | by contents | by contents | read |
    /// | after 3.3 | by contents | by contents | not read |
    ///
    /// With several files in one `Signed-By`, apt 3.1.x and 3.2.x ignore a
    /// named file that is missing or holds no usable key. Every other
    /// version fails the entry on a missing file, and before 3.0 also on a
    /// file holding no usable key, even when another named file holds the
    /// Regolith key.
    ///
    /// apt 3.0 and later read only `trusted.gpg.d` files whose names use
    /// letters, digits, `_`, `-` and `.`; apt 2.x (through `apt-key`) reads
    /// any `*.gpg` or `*.asc` file there. An unknown version gets the
    /// lenient reading.
    fn for_version(version: Option<(u32, u32)>) -> Self {
        let (signed_by, trusted) = match version {
            Some(v) if v < (3, 0) => (Encoding::ByKnownExtension, Encoding::ByName),
            Some((3, 0) | (3, 3)) => (Encoding::ByContents, Encoding::ByName),
            Some((3, 1) | (3, 2)) => (Encoding::ByName, Encoding::ByName),
            None | Some(_) => (Encoding::ByContents, Encoding::ByContents),
        };
        AptKeyrings {
            signed_by,
            trusted,
            reads_trusted_gpg: version.is_none_or(|v| v < (3, 0)),
            trusted_names_checked: version.is_some_and(|v| v >= (3, 0)),
            missing_file_fails: !matches!(version, Some((3, 1) | (3, 2))),
            keyless_file_fails: version.is_some_and(|v| v < (3, 0)),
        }
    }
}

/// Why an entry cannot be verified; its text is the first evidence note.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Reason {
    /// No `Signed-By`; a usable Regolith key is only in the trusted keyrings.
    DeprecatedTrust,
    /// No `Signed-By`, and no Regolith key in the trusted keyrings.
    NoSignedByKey,
    /// A `Signed-By` file does not exist.
    MissingKeyring,
    /// A `Signed-By` file or inline block holds no key apt can use.
    NoKey,
    /// The only Regolith keys found have expired.
    Expired,
    /// None of the keys named is a Regolith key.
    WrongKey,
}

impl Reason {
    fn as_str(self) -> &'static str {
        match self {
            Reason::DeprecatedTrust => "deprecated-trust",
            Reason::NoSignedByKey => "no-signed-by-key",
            Reason::MissingKeyring => "missing-keyring",
            Reason::NoKey => "no-key",
            Reason::Expired => "expired",
            Reason::WrongKey => "wrong-key",
        }
    }

    fn severity(self) -> Severity {
        match self {
            Reason::DeprecatedTrust => Severity::Warning,
            _ => Severity::Error,
        }
    }

    fn explanation(self) -> &'static str {
        match self {
            Reason::DeprecatedTrust => {
                "is verified only through the deprecated trusted.gpg keyrings"
            }
            Reason::NoSignedByKey => "has no Signed-By keyring and no Regolith key is trusted",
            Reason::MissingKeyring => "names a Signed-By keyring that does not exist",
            Reason::NoKey => {
                "names a keyring that holds no key apt can use (missing, unreadable, or armour and binary swapped for its file name)"
            }
            Reason::Expired => "can only be verified with an expired Regolith key",
            Reason::WrongKey => "names keys none of which is a Regolith archive key",
        }
    }
}

/// Why an entry cannot be verified, and the keyring file involved (as the
/// configuration names it), if any.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Problem {
    reason: Reason,
    keyring: Option<String>,
}

impl Problem {
    fn new(reason: Reason, keyring: Option<String>) -> Self {
        Problem { reason, keyring }
    }
}

/// A key and the keyring that holds it (`None` for an inline key).
type Held = (Option<String>, PublicKey);

/// The known Regolith fingerprints, the time keys are judged at and what
/// the installed apt reads.
#[derive(Debug, Clone, Copy)]
struct Rules<'a> {
    known: &'a [String],
    now: u64,
    apt: AptKeyrings,
}

impl Rules<'_> {
    fn is_regolith(self, key: &PublicKey) -> bool {
        self.known
            .iter()
            .any(|k| k.eq_ignore_ascii_case(&key.fingerprint))
    }

    /// Fine when a valid Regolith key is among `keys`; `expired` when only
    /// expired ones are; `wrong-key` otherwise.
    fn judge_keys(self, keys: &[Held], fallback_keyring: Option<String>) -> Option<Problem> {
        let mut expired: Option<&Held> = None;
        for held in keys.iter().filter(|(_, k)| self.is_regolith(k)) {
            if !held.1.is_expired(self.now) {
                return None;
            }
            expired.get_or_insert(held);
        }
        Some(match expired {
            Some((keyring, _)) => Problem::new(Reason::Expired, keyring.clone()),
            None => Problem::new(Reason::WrongKey, fallback_keyring),
        })
    }
}

/// Keys apt can use from `/etc/apt/trusted.gpg` (only where apt still reads
/// it) and from the `*.gpg` and `*.asc` files of `/etc/apt/trusted.gpg.d`,
/// in that order.
fn read_trusted(cx: &Context, apt: AptKeyrings) -> Result<Vec<Held>, CheckError> {
    let fs = &cx.fs;
    let mut paths = Vec::new();
    if apt.reads_trusted_gpg {
        paths.push(TRUSTED_GPG.to_owned());
    }
    paths.extend(
        fs.read_dir(TRUSTED_GPG_D)?
            .into_iter()
            .filter(|n| {
                (!apt.trusted_names_checked || is_valid_file_name(n))
                    && (n.ends_with(".gpg") || n.ends_with(".asc"))
            })
            .map(|n| format!("{TRUSTED_GPG_D}/{n}")),
    );
    let mut keys = Vec::new();
    for path in paths {
        if let Some(bytes) = fs.read(&path)? {
            keys.extend(
                openpgp::read_keyring_file(&path, &bytes, apt.trusted)
                    .into_iter()
                    .map(|k| (Some(path.clone()), k)),
            );
        }
    }
    Ok(keys)
}

/// Judges entries; the trusted keyrings are read once, on first use.
struct Judge<'a> {
    cx: &'a Context,
    rules: Rules<'a>,
    trusted: Option<Vec<Held>>,
}

impl Judge<'_> {
    fn trusted(&mut self) -> Result<&[Held], CheckError> {
        if self.trusted.is_none() {
            self.trusted = Some(read_trusted(self.cx, self.rules.apt)?);
        }
        Ok(self.trusted.as_deref().unwrap_or_default())
    }

    /// Without `Signed-By`, apt uses the trusted keyrings.
    fn judge_unsigned(&mut self) -> Result<Problem, CheckError> {
        let rules = self.rules;
        let keys = self.trusted()?;
        let find = |expired: bool| {
            keys.iter()
                .find(|(_, k)| rules.is_regolith(k) && k.is_expired(rules.now) == expired)
                .map(|(keyring, _)| keyring.clone())
        };
        Ok(if let Some(keyring) = find(false) {
            Problem::new(Reason::DeprecatedTrust, keyring)
        } else if let Some(keyring) = find(true) {
            Problem::new(Reason::Expired, keyring)
        } else {
            Problem::new(Reason::NoSignedByKey, None)
        })
    }

    fn judge(&mut self, entry: &Entry) -> Result<Option<Problem>, CheckError> {
        let values = match signed_by(entry).map(|s| &s.value.keys) {
            None => return self.judge_unsigned().map(Some),
            Some(SignedBy::Inline(text)) => {
                let keys: Vec<Held> = openpgp::read_armored(text)
                    .into_iter()
                    .map(|k| (None, k))
                    .collect();
                if keys.is_empty() {
                    return Ok(Some(Problem::new(Reason::NoKey, None)));
                }
                return Ok(self.rules.judge_keys(&keys, None));
            }
            Some(SignedBy::List(values)) => values,
        };
        let mut from_files: Vec<Held> = Vec::new();
        let mut fingerprints = Vec::new();
        let mut missing = None;
        let mut keyless = None;
        let mut first_with_keys = None;
        for value in values {
            if let Some(fpr) = fingerprint(value) {
                fingerprints.push(fpr);
                continue;
            }
            match self.cx.fs.read_configured(value)? {
                None => {
                    missing.get_or_insert_with(|| value.clone());
                }
                Some(bytes) => {
                    let keys = openpgp::read_keyring_file(value, &bytes, self.rules.apt.signed_by);
                    if keys.is_empty() {
                        keyless.get_or_insert_with(|| value.clone());
                    } else {
                        first_with_keys.get_or_insert_with(|| value.clone());
                        from_files.extend(keys.into_iter().map(|k| (Some(value.clone()), k)));
                    }
                }
            }
        }
        let candidates: Vec<Held> = if fingerprints.is_empty() {
            from_files
        } else {
            // Fingerprints select keys from the listed files and the trusted
            // keyrings.
            let selected = |(_, k): &Held| fingerprints.contains(&k.fingerprint);
            let mut pool: Vec<Held> = from_files.into_iter().filter(selected).collect();
            pool.extend(self.trusted()?.iter().filter(|h| selected(h)).cloned());
            pool
        };
        let problem = self.rules.judge_keys(&candidates, first_with_keys);
        let apt = self.rules.apt;
        let file_fails = (apt.missing_file_fails && missing.is_some())
            || (apt.keyless_file_fails && keyless.is_some());
        if problem.is_none() && !file_fails {
            return Ok(None);
        }
        Ok(match (missing, keyless) {
            (Some(path), _) => Some(Problem::new(Reason::MissingKeyring, Some(path))),
            (None, Some(path)) => Some(Problem::new(Reason::NoKey, Some(path))),
            (None, None) => problem,
        })
    }
}

/// 40 hexadecimal digits with an optional trailing `!`, upper-cased.
fn fingerprint(value: &str) -> Option<String> {
    let hex = value.strip_suffix('!').unwrap_or(value);
    (hex.len() == 40 && hex.bytes().all(|b| b.is_ascii_hexdigit()))
        .then(|| hex.to_ascii_uppercase())
}

/// The Regolith fingerprints and the time now.
fn known_and_now() -> (Vec<String>, u64) {
    let known: Vec<String> = data::keys()
        .keys
        .iter()
        .map(|k| k.fingerprint.clone())
        .collect();
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs());
    (known, now)
}

pub(super) fn run(cx: &Context) -> Result<Vec<Finding>, CheckError> {
    let (known, now) = known_and_now();
    run_with(cx, &known, now)
}

/// APT-003's repairs: the findings of `check`, each with the keyring and
/// `Signed-By` repair.
pub(super) fn fixes(cx: &Context) -> Result<Vec<Proposal>, CheckError> {
    let (known, now) = known_and_now();
    proposals(cx, &known, now, true)
}

/// Whether an entry carries `trusted=yes` (deb822 `Trusted: yes`).
fn is_trusted(entry: &Entry) -> bool {
    entry
        .options
        .trusted
        .as_ref()
        .is_some_and(|t| is_true(&t.value))
}

fn run_with(cx: &Context, known: &[String], now: u64) -> Result<Vec<Finding>, CheckError> {
    proposals(cx, known, now, false).map(findings)
}

/// The findings, each with its repair when `repairs` is set (the keyring
/// is then looked at once, for the first finding), else left to the user.
fn proposals(
    cx: &Context,
    known: &[String],
    now: u64,
    repairs: bool,
) -> Result<Vec<Proposal>, CheckError> {
    // The dpkg status is needed whatever the sources say.
    let packages = dpkg::read_status(&cx.fs)?.unwrap_or_default();
    let version = apt_version(&packages);
    let entries = live_sources(cx)?;
    let targets = targets(&entries);
    let mut judge = Judge {
        cx,
        rules: Rules {
            known,
            now,
            apt: AptKeyrings::for_version(version),
        },
        trusted: None,
    };
    // Each entry is judged once: (entry, verdict).
    let mut verdicts: Vec<(&Entry, Option<Problem>)> = Vec::new();
    let mut proposals = Vec::new();
    let mut step: Option<Keyring> = None;
    for (index, target) in targets.iter().enumerate() {
        let entry = target.entry();
        if !matches!(target.origin, Origin::Current(_)) || is_trusted(entry) {
            continue;
        }
        let signer = merged_signer(&targets, index, version);
        let judged = signer.unwrap_or(entry);
        let problem = match verdicts.iter().find(|(e, _)| std::ptr::eq(*e, judged)) {
            Some((_, verdict)) => verdict.clone(),
            None => {
                let verdict = judge.judge(judged)?;
                verdicts.push((judged, verdict.clone()));
                verdict
            }
        };
        let Some(problem) = problem else {
            continue;
        };
        let line = target.signed_by().map_or(entry.line, |s| s.line);
        let through = signer.map_or_else(String::new, |s| {
            format!(
                " (apt merges it with {}:{}, whose Signed-By applies)",
                s.path,
                signed_by(s).map_or(s.line, |f| f.line)
            )
        });
        let mut f = finding(
            SigningKey::ID,
            SigningKey::FIX_CLASS,
            problem.reason.severity(),
            format!(
                "Regolith source {}{through} {}",
                target.describe(),
                problem.reason.explanation()
            ),
            target.at(line).with_note(problem.reason.as_str()),
            "Install the Regolith archive key as /usr/share/keyrings/regolith-archive-keyring.gpg and name it in this entry's Signed-By.",
        );
        if let Some(keyring) = &problem.keyring {
            f = f.with_evidence(Evidence::file(keyring.clone()));
        }
        let repair = if repairs {
            // The entry apt verifies the source with, and every other
            // signed entry of its sources, so that the source keeps one
            // Signed-By value.
            let entries = keyring::aligned(&targets, &[judged], keyring::sources_of(judged), None);
            let keyring_step = match step.clone() {
                Some(known) => known,
                None => {
                    let found = keyring::keyring(cx)?;
                    step = Some(found.clone());
                    found
                }
            };
            keyring::repair(&entries, None, keyring_step)
        } else {
            Repair::None
        };
        proposals.push(Proposal { finding: f, repair });
    }
    Ok(proposals)
}

#[cfg(test)]
mod tests {
    use doctor_core::openpgp::testing::KeySpec;

    use super::super::testing::{ARCHIVE, Tree};
    use super::*;

    const LIST: &str = "/etc/apt/sources.list.d/regolith.list";
    const NOW: u64 = 2_000_000_000;
    const STATUS: &str = "/var/lib/dpkg/status";

    fn apt_version(tree: &Tree, version: &str) {
        tree.file(
            STATUS,
            format!("Package: apt\nStatus: install ok installed\nVersion: {version}\n"),
        );
    }

    fn spec(seed: u8, expiry: Option<u32>) -> KeySpec {
        KeySpec {
            seed,
            created: 1_000_000_000,
            self_sigs: vec![(1_000_000_000, expiry)],
        }
    }

    /// Synthetic stand-ins: seed 1 is a valid Regolith key, seed 2 an
    /// expired one (both listed as known), seed 3 an unrelated key.
    fn valid() -> KeySpec {
        spec(1, None)
    }
    fn expired() -> KeySpec {
        spec(2, Some(1_000))
    }
    fn other() -> KeySpec {
        spec(3, None)
    }

    fn fpr(spec: &KeySpec) -> String {
        openpgp::read_keyring(&spec.packets())[0]
            .fingerprint
            .clone()
    }

    fn reasons(tree: &Tree) -> Vec<(String, Severity, Option<String>, u32)> {
        let known = [fpr(&valid()), fpr(&expired())];
        run_with(&tree.context(), &known, NOW)
            .unwrap()
            .iter()
            .map(|f| {
                assert_eq!(f.fixes[0].class, doctor_core::FixClass::Guided);
                (
                    f.evidence[0].note.clone().unwrap(),
                    f.severity,
                    f.evidence.get(1).and_then(|e| e.path.clone()),
                    f.evidence[0].line.unwrap(),
                )
            })
            .collect()
    }

    fn entry(options: &str) -> String {
        entry_in("noble", options)
    }

    /// An entry for another source than [`entry`]'s, so that an entry
    /// without `Signed-By` is judged on its own.
    fn entry_in(suite: &str, options: &str) -> String {
        format!("deb {options} {ARCHIVE}/ubuntu/stable {suite} v3.5\n")
    }

    #[test]
    fn the_repair_keys_the_entry_apt_judges_and_every_signed_entry_of_its_source() {
        use doctor_core::edit::sources::SourceOp;
        use doctor_core::fix::{Edit, FileEdit};
        use doctor_core::sources::Format;

        let tree = Tree::new();
        apt_version(&tree, "3.2.2");
        let unsigned = "/etc/apt/sources.list.d/00-unsigned.list";
        tree.file("/k/x.gpg", valid().packets())
            .file(
                LIST,
                format!(
                    "{}{}",
                    entry("[signed-by=/old.gpg]"),
                    entry("[signed-by=/k/x.gpg]")
                ),
            )
            .file(unsigned, entry("[arch=amd64]"));
        let known = [fpr(&valid()), fpr(&expired())];
        let found = proposals(&tree.context(), &known, NOW, true).unwrap();
        // The unsigned entry, merged with the first signed one, and that
        // one: both missing-keyring, both fixed on the signed entries.
        let notes: Vec<_> = found
            .iter()
            .map(|p| {
                (
                    p.finding.evidence[0].path.clone().unwrap(),
                    p.finding.evidence[0].note.clone(),
                )
            })
            .collect();
        assert_eq!(
            notes,
            [
                (unsigned.to_owned(), Some("missing-keyring".to_owned())),
                (LIST.to_owned(), Some("missing-keyring".to_owned())),
            ]
        );
        let keyed = |line: u32| FileEdit {
            path: LIST.to_owned(),
            edit: Edit::Source {
                format: Format::OneLine,
                line,
                ops: vec![SourceOp::SetSignedBy(keyring::KEYRING.to_owned())],
            },
        };
        let expected = Repair::Edits(vec![
            keyed(1),
            keyed(2),
            FileEdit {
                path: keyring::KEYRING.to_owned(),
                edit: Edit::Create {
                    bytes: data::ARCHIVE_KEYRING.to_vec(),
                },
            },
        ]);
        assert!(found.iter().all(|p| p.repair == expected), "{found:#?}");
        // `check` leaves every finding as it is.
        assert!(
            proposals(&tree.context(), &known, NOW, false)
                .unwrap()
                .iter()
                .all(|p| p.repair == Repair::None)
        );
    }

    #[test]
    fn fingerprint_values_are_recognised() {
        assert_eq!(
            fingerprint("c91ecab862037f9474087dbc7107ded133505b88!").as_deref(),
            Some("C91ECAB862037F9474087DBC7107DED133505B88")
        );
        assert!(fingerprint("/usr/share/keyrings/x.gpg").is_none());
        assert!(fingerprint("C91ECAB862037F9474087DBC7107DED133505B8").is_none());
    }

    #[test]
    fn signed_by_files() {
        let tree = Tree::new();
        let both = [expired().packets(), valid().packets()].concat();
        tree.file("/usr/share/keyrings/valid.gpg", valid().armored())
            .file("/usr/share/keyrings/both.gpg", both)
            .file("/usr/share/keyrings/expired.gpg", expired().packets())
            .file("/usr/share/keyrings/other.gpg", other().packets())
            .file("/usr/share/keyrings/empty.gpg", "nothing here\n")
            .link("/usr/share/keyrings/link.gpg", "../../../usr/share/keyrings/valid.gpg")
            .file(
                LIST,
                [
                    entry("[signed-by=/usr/share/keyrings/valid.gpg]"),
                    entry("[signed-by=/usr/share/keyrings/both.gpg]"),
                    entry("[signed-by=/usr/share/keyrings/link.gpg]"),
                    entry("[signed-by=/usr/share/keyrings/missing.gpg]"),
                    entry("[signed-by=/usr/share/keyrings/empty.gpg]"),
                    entry("[signed-by=/usr/share/keyrings/expired.gpg]"),
                    entry("[signed-by=/usr/share/keyrings/other.gpg]"),
                    entry("[signed-by=/usr/share/keyrings/missing.gpg,/usr/share/keyrings/valid.gpg]"),
                    "deb [signed-by=/usr/share/keyrings/other.gpg] https://example.org/ubuntu noble main\n".to_owned(),
                    "deb https://regolith-desktop.org/x noble main\n".to_owned(),
                ]
                .concat(),
            );
        let keyring = |name: &str| Some(format!("/usr/share/keyrings/{name}"));
        assert_eq!(
            reasons(&tree),
            [
                (
                    "missing-keyring".into(),
                    Severity::Error,
                    keyring("missing.gpg"),
                    4
                ),
                ("no-key".into(), Severity::Error, keyring("empty.gpg"), 5),
                ("expired".into(), Severity::Error, keyring("expired.gpg"), 6),
                ("wrong-key".into(), Severity::Error, keyring("other.gpg"), 7),
                // Unknown apt: a missing named file fails the entry anyway.
                (
                    "missing-keyring".into(),
                    Severity::Error,
                    keyring("missing.gpg"),
                    8
                ),
            ]
        );
    }

    #[test]
    fn an_entry_apt_rejects_is_left_to_apt004() {
        let tree = Tree::new();
        tree.file("/usr/share/keyrings/valid.gpg", valid().packets())
            .file(
                LIST,
                [
                    entry("[signed-by=/usr/share/keyrings/valid.gpg]"),
                    entry("[signed-by=]"),
                    entry_in("jammy", "[signed-by=]"),
                ]
                .concat(),
            );
        for version in ["2.8.4", "3.2.1"] {
            apt_version(&tree, version);
            assert!(reasons(&tree).is_empty(), "apt {version}");
        }
    }

    #[test]
    fn several_signed_by_files_by_apt_version() {
        let tree = Tree::new();
        tree.file("/usr/share/keyrings/valid.gpg", valid().packets())
            .file("/usr/share/keyrings/armoured.gpg", valid().armored())
            .file("/usr/share/keyrings/other.gpg", other().packets())
            .file(
                LIST,
                [
                    entry_in("noble", "[signed-by=/usr/share/keyrings/missing.gpg,/usr/share/keyrings/valid.gpg]"),
                    entry_in("jammy", "[signed-by=/usr/share/keyrings/valid.gpg,/usr/share/keyrings/armoured.gpg]"),
                    entry_in("focal", "[signed-by=/usr/share/keyrings/other.gpg,/usr/share/keyrings/valid.gpg]"),
                ]
                .concat(),
            );
        let keyring = |name: &str| Some(format!("/usr/share/keyrings/{name}"));
        let missing = (
            "missing-keyring".to_owned(),
            Severity::Error,
            keyring("missing.gpg"),
            1,
        );
        let keyless = (
            "no-key".to_owned(),
            Severity::Error,
            keyring("armoured.gpg"),
            2,
        );
        // 3.1/3.2 ignore both bad files; before 3.0 both fail the entry;
        // elsewhere only the missing one does. A file holding an unrelated
        // key is usable everywhere.
        for (version, expected) in [
            ("3.1.6", vec![]),
            ("3.2.1", vec![]),
            ("2.6.2", vec![missing.clone(), keyless.clone()]),
            ("2.8.4", vec![missing.clone(), keyless.clone()]),
            ("3.0.4", vec![missing.clone()]),
            ("3.3.7", vec![missing.clone()]),
            ("3.4.0", vec![missing.clone()]),
            ("unknown", vec![missing.clone()]),
        ] {
            apt_version(&tree, version);
            assert_eq!(reasons(&tree), expected, "apt {version}");
        }
    }

    #[test]
    fn without_signed_by_the_trusted_keyrings_count() {
        let tree = Tree::new();
        tree.file(LIST, entry(""));
        assert_eq!(
            reasons(&tree),
            [("no-signed-by-key".into(), Severity::Error, None, 1)]
        );
        tree.file("/etc/apt/trusted.gpg.d/old.asc", expired().armored());
        assert_eq!(
            reasons(&tree),
            [(
                "expired".into(),
                Severity::Error,
                Some("/etc/apt/trusted.gpg.d/old.asc".into()),
                1
            )]
        );
        tree.file("/etc/apt/trusted.gpg.d/regolith.gpg", valid().packets())
            .file("/etc/apt/trusted.gpg.d/ignored.key", other().packets());
        assert_eq!(
            reasons(&tree),
            [(
                "deprecated-trust".into(),
                Severity::Warning,
                Some("/etc/apt/trusted.gpg.d/regolith.gpg".into()),
                1
            )]
        );
    }

    #[test]
    fn trusted_gpg_d_name_rule_depends_on_the_apt_version() {
        let tree = Tree::new();
        tree.file(LIST, entry("")).file(
            "/etc/apt/trusted.gpg.d/regolith+archive.gpg",
            valid().packets(),
        );
        let deprecated = [(
            "deprecated-trust".into(),
            Severity::Warning,
            Some("/etc/apt/trusted.gpg.d/regolith+archive.gpg".into()),
            1,
        )];
        let missing = [("no-signed-by-key".into(), Severity::Error, None, 1)];
        // Measured with apt-get update: 2.8 reads any `*.gpg` name, 3.0 to
        // 3.3 only names made of letters, digits, `_`, `-` and `.`.
        for (version, expected) in [
            ("2.8.4ubuntu0.1", &deprecated),
            ("3.0.4", &missing),
            ("3.1.6ubuntu2", &missing),
            ("3.2.1ubuntu0.1", &missing),
            ("3.3.8", &missing),
        ] {
            apt_version(&tree, version);
            assert_eq!(&reasons(&tree), expected, "apt {version}");
        }
    }

    #[test]
    fn fingerprints_select_from_the_trusted_keyrings() {
        let tree = Tree::new();
        tree.file(
            "/etc/apt/trusted.gpg",
            [valid().packets(), other().packets()].concat(),
        )
        .file(
            LIST,
            [
                entry(&format!("[signed-by={}!]", fpr(&valid()).to_lowercase())),
                entry(&format!("[signed-by={}]", fpr(&other()))),
                entry(&format!("[signed-by={}]", fpr(&expired()))),
            ]
            .concat(),
        );
        assert_eq!(
            reasons(&tree),
            [
                ("wrong-key".into(), Severity::Error, None, 2),
                ("wrong-key".into(), Severity::Error, None, 3),
            ]
        );
    }

    #[test]
    fn inline_keys_and_deb822_lines() {
        let tree = Tree::new();
        let inline = |armored: String| -> String {
            armored
                .lines()
                .map(|l| {
                    if l.is_empty() {
                        " .\n".to_owned()
                    } else {
                        format!(" {l}\n")
                    }
                })
                .collect()
        };
        let stanza = |extra: &str| {
            format!(
                "Types: deb\nURIs: {ARCHIVE}/ubuntu/stable\nSuites: noble\nComponents: v3.5\n{extra}"
            )
        };
        let good = inline(valid().armored());
        let text = [
            stanza(&format!("Signed-By:\n{good}")),
            "\n".to_owned(),
            stanza(&format!("Signed-By:\n{}", inline(other().armored()))),
            "\n".to_owned(),
            stanza("Signed-By:\n -----BEGIN PGP PUBLIC KEY BLOCK-----\n .\n ****\n -----END PGP PUBLIC KEY BLOCK-----\n"),
            "\n# comment\n".to_owned(),
            stanza("").replace("noble", "jammy"),
        ]
        .concat();
        tree.file("/etc/apt/sources.list.d/r.sources", &text);
        let line_of = |needle: &str, nth: usize| -> u32 {
            text.lines()
                .enumerate()
                .filter(|(_, l)| l.starts_with(needle))
                .nth(nth)
                .map(|(i, _)| i as u32 + 1)
                .unwrap()
        };
        assert_eq!(
            reasons(&tree),
            [
                (
                    "wrong-key".into(),
                    Severity::Error,
                    None,
                    line_of("Signed-By:", 1)
                ),
                (
                    "no-key".into(),
                    Severity::Error,
                    None,
                    line_of("Signed-By:", 2)
                ),
                (
                    "no-signed-by-key".into(),
                    Severity::Error,
                    None,
                    line_of("Types:", 3)
                ),
            ]
        );
    }

    #[test]
    fn one_finding_per_combination() {
        let tree = Tree::new();
        tree.file(
            "/etc/apt/sources.list.d/r.sources",
            format!("Types: deb deb-src\nURIs: {ARCHIVE}/ubuntu/stable https://example.org/x\nSuites: noble jammy\nComponents: main\n"),
        );
        assert_eq!(reasons(&tree).len(), 2);
    }

    #[test]
    fn apt_versions_decide_keyring_encoding() {
        let tree = Tree::new();
        tree.file("/usr/share/keyrings/armored.gpg", valid().armored())
            .file("/usr/share/keyrings/binary.asc", valid().packets())
            .file("/usr/share/keyrings/armored.key", valid().armored())
            .file("/usr/share/keyrings/binary.key", valid().packets())
            .file("/usr/share/keyrings/armored.asc", valid().armored())
            .file("/usr/share/keyrings/binary", valid().packets())
            .file(
                LIST,
                [
                    entry("[signed-by=/usr/share/keyrings/armored.gpg]"),
                    entry("[signed-by=/usr/share/keyrings/binary.asc]"),
                    entry("[signed-by=/usr/share/keyrings/armored.key]"),
                    entry("[signed-by=/usr/share/keyrings/binary.key]"),
                    entry("[signed-by=/usr/share/keyrings/armored.asc]"),
                    entry("[signed-by=/usr/share/keyrings/binary]"),
                    entry("[signed-by=/usr/share/keyrings/armored.gpg,/usr/share/keyrings/binary.key]"),
                ]
                .concat(),
            );
        // No dpkg status; apt 3.0.x, 3.3.x and anything after 3.3: contents
        // decide.
        assert!(reasons(&tree).is_empty());
        for version in ["3.0.3", "3.3.7", "3.4.0", "4.1"] {
            apt_version(&tree, version);
            assert!(reasons(&tree).is_empty(), "apt {version}");
        }
        let keyring = |name: &str| Some(format!("/usr/share/keyrings/{name}"));
        // apt 3.1.x and 3.2.x: `.asc` holds armour, any other name binary.
        for version in ["3.1.6ubuntu2", "3.2.1"] {
            apt_version(&tree, version);
            assert_eq!(
                reasons(&tree),
                [
                    ("no-key".into(), Severity::Error, keyring("armored.gpg"), 1),
                    ("no-key".into(), Severity::Error, keyring("binary.asc"), 2),
                    ("no-key".into(), Severity::Error, keyring("armored.key"), 3),
                ],
                "apt {version}"
            );
        }
        // Before 3.0: `.asc` armour, `.gpg` binary, any other name either;
        // the unusable `.gpg` fails line 7 although its `.key` is usable.
        for version in ["2.6.1", "2.8.4ubuntu0.1", "1:2.9~rc1"] {
            apt_version(&tree, version);
            assert_eq!(
                reasons(&tree),
                [
                    ("no-key".into(), Severity::Error, keyring("armored.gpg"), 1),
                    ("no-key".into(), Severity::Error, keyring("binary.asc"), 2),
                    ("no-key".into(), Severity::Error, keyring("armored.gpg"), 7),
                ],
                "apt {version}"
            );
        }
        // A version that cannot be told, or apt not installed: contents.
        apt_version(&tree, "unknown");
        assert!(reasons(&tree).is_empty());
        tree.file(
            STATUS,
            "Package: apt\nStatus: deinstall ok config-files\nVersion: 2.8.4\n",
        );
        assert!(reasons(&tree).is_empty());
    }

    #[test]
    fn trusted_gpg_d_files_must_match_their_name() {
        let tree = Tree::new();
        tree.file("/etc/apt/trusted.gpg.d/regolith.gpg", valid().armored())
            .file("/etc/apt/trusted.gpg.d/regolith.asc", valid().packets())
            .file(LIST, entry(""));
        // Every measured apt version goes by the name in trusted.gpg.d.
        for version in ["2.6.1", "2.8.4", "3.0.3", "3.1.6", "3.2.1", "3.3.7"] {
            apt_version(&tree, version);
            assert_eq!(
                reasons(&tree),
                [("no-signed-by-key".into(), Severity::Error, None, 1)],
                "apt {version}"
            );
        }
        // Unknown or later apt: contents decide.
        let deprecated = |file: &str| {
            [(
                "deprecated-trust".to_owned(),
                Severity::Warning,
                Some(format!("/etc/apt/trusted.gpg.d/{file}")),
                1,
            )]
        };
        apt_version(&tree, "3.4.1");
        assert_eq!(reasons(&tree), deprecated("regolith.asc"));
        std::fs::remove_file(tree.host(STATUS)).unwrap();
        assert_eq!(reasons(&tree), deprecated("regolith.asc"));
        // A matching name is fine everywhere.
        tree.file("/etc/apt/trusted.gpg.d/regolith.gpg", valid().packets());
        apt_version(&tree, "3.0.3");
        assert_eq!(reasons(&tree), deprecated("regolith.gpg"));
    }

    #[test]
    fn an_armoured_trusted_gpg_counts_only_by_contents() {
        let tree = Tree::new();
        tree.file("/etc/apt/trusted.gpg", valid().armored())
            .file(LIST, entry(""));
        apt_version(&tree, "2.8.4");
        assert_eq!(
            reasons(&tree),
            [("no-signed-by-key".into(), Severity::Error, None, 1)]
        );
        std::fs::remove_file(tree.host(STATUS)).unwrap();
        assert_eq!(reasons(&tree)[0].0, "deprecated-trust");
    }

    #[test]
    fn an_unsigned_duplicate_is_judged_by_the_signed_entry() {
        let tree = Tree::new();
        let sources = "/etc/apt/sources.list.d/regolith.sources";
        let signed = "[signed-by=/usr/share/keyrings/regolith.gpg]";
        tree.file("/usr/share/keyrings/regolith.gpg", valid().packets())
            .file(LIST, entry(signed))
            .file(
                sources,
                format!("Types: deb\nURIs: {ARCHIVE}/ubuntu/stable/\nSuites: noble jammy\nComponents: v3.5\n"),
            );
        // Merged by apt 3.x and when the version is unknown: only the
        // jammy combination, which no signed entry names, is reported.
        for version in [None, Some("3.0.4"), Some("3.2.1")] {
            if let Some(version) = version {
                apt_version(&tree, version);
            }
            assert_eq!(
                reasons(&tree),
                [("no-signed-by-key".into(), Severity::Error, None, 1)],
                "apt {version:?}"
            );
        }
        // apt before 3.0 refuses the pair (APT-004), so the noble
        // combination is judged on its own.
        apt_version(&tree, "2.8.4");
        assert_eq!(
            reasons(&tree),
            [
                ("no-signed-by-key".into(), Severity::Error, None, 1),
                ("no-signed-by-key".into(), Severity::Error, None, 1),
            ]
        );
        // Read first, it is merged on every version and takes the signed
        // entry's verdict, keyring evidence included.
        tree.file("/etc/apt/sources.list", entry(""))
            .file(LIST, entry("[signed-by=/usr/share/keyrings/missing.gpg]"))
            .file(sources, "");
        let missing = (
            "missing-keyring".to_owned(),
            Severity::Error,
            Some("/usr/share/keyrings/missing.gpg".to_owned()),
            1,
        );
        assert_eq!(reasons(&tree), [missing.clone(), missing]);
        let findings = run_with(&tree.context(), &[fpr(&valid())], NOW).unwrap();
        assert_eq!(
            findings[0].evidence[0].path.as_deref(),
            Some("/etc/apt/sources.list")
        );
        assert!(
            findings[0].message.contains(LIST),
            "{}",
            findings[0].message
        );
    }

    #[test]
    fn trusted_gpg_is_not_read_from_apt_3_on() {
        let tree = Tree::new();
        tree.file("/etc/apt/trusted.gpg", valid().packets()).file(
            LIST,
            [
                entry_in("jammy", ""),
                entry(&format!("[signed-by={}]", fpr(&valid()))),
            ]
            .concat(),
        );
        let deprecated = (
            "deprecated-trust".to_owned(),
            Severity::Warning,
            Some(TRUSTED_GPG.to_owned()),
            1,
        );
        assert_eq!(reasons(&tree), std::slice::from_ref(&deprecated));
        apt_version(&tree, "2.6.1");
        assert_eq!(reasons(&tree), [deprecated]);
        for version in ["3.0.3", "3.2.1"] {
            apt_version(&tree, version);
            assert_eq!(
                reasons(&tree),
                [
                    ("no-signed-by-key".into(), Severity::Error, None, 1),
                    ("wrong-key".into(), Severity::Error, None, 2),
                ],
                "apt {version}"
            );
        }
        // Not consulted, so an unreadable trusted.gpg does not matter.
        tree.link("/etc/apt/trusted.gpg.lnk", "trusted.gpg.lnk");
        std::fs::remove_file(tree.host("/etc/apt/trusted.gpg")).unwrap();
        tree.link("/etc/apt/trusted.gpg", "trusted.gpg.lnk");
        assert_eq!(reasons(&tree).len(), 2);
        apt_version(&tree, "2.8.4");
        let known = [fpr(&valid())];
        assert!(run_with(&tree.context(), &known, NOW).is_err());
    }

    #[test]
    fn trusted_entries_are_left_to_apt010() {
        let tree = Tree::new();
        tree.file(
            LIST,
            [
                entry("[trusted=yes]"),
                entry("[TRUSTED=Yes signed-by=/missing.gpg]"),
                entry_in("jammy", "[trusted=no]"),
            ]
            .concat(),
        )
        .file(
            "/etc/apt/sources.list.d/r.sources",
            format!(
                "Types: deb\nURIs: {ARCHIVE}/ubuntu/stable\nSuites: noble\nComponents: v3.5\nTrusted: true\n"
            ),
        );
        assert_eq!(
            reasons(&tree),
            [("no-signed-by-key".into(), Severity::Error, None, 3)]
        );
    }

    #[test]
    fn the_dpkg_status_is_always_needed() {
        let tree = Tree::new();
        tree.link(STATUS, "status").file(LIST, "");
        let known = [fpr(&valid())];
        assert!(run_with(&tree.context(), &known, NOW).is_err());
    }

    #[test]
    fn unreadable_trusted_keyrings_only_matter_when_consulted() {
        let tree = Tree::new();
        tree.link("/etc/apt/trusted.gpg.d", "loop")
            .link("/etc/apt/loop", "trusted.gpg.d")
            .file("/usr/share/keyrings/valid.gpg", valid().packets())
            .file(LIST, entry("[signed-by=/usr/share/keyrings/valid.gpg]"));
        assert!(reasons(&tree).is_empty());
        tree.file("/etc/apt/sources.list.d/b.list", entry_in("jammy", ""));
        let known = [fpr(&valid())];
        assert!(run_with(&tree.context(), &known, NOW).is_err());
    }
}
