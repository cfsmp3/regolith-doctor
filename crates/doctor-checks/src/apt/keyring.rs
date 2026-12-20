//! The archive keyring the key repairs of APT-002, APT-003 and APT-009
//! install, and the `Signed-By` they point entries at.
//!
//! The keyring is [`KEYRING`], holding the bytes the doctor carries
//! ([`data::ARCHIVE_KEYRING`]); nothing is downloaded. Each repair treats
//! the file by one rule ([`keyring`]): the bundled bytes already there are
//! left alone; a missing file is created; a file with other bytes is
//! replaced (`keyring-replaced`), unless the installed
//! `regolith-archive-keyring` package records another checksum for it
//! than the bundled bytes, or none, when the repair is refused
//! (`package-keyring-differs`). The trust locations `trusted.gpg.d` and
//! `trusted.gpg` are never touched.
//!
//! Every repair of one run that needs the keyring carries the same edit,
//! so the plan writes the file once.
//!
//! apt refuses every source when two entries configure one source (the
//! URI up to one trailing slash, and the suite) with different `Signed-By`
//! values, so a repair points every such entry at the keyring together
//! ([`aligned`]). An entry without `Signed-By` that shares a source with
//! a signed entry is merged with it by apt and stays as it is.

use doctor_core::dpkg;
use doctor_core::edit::sources::SourceOp;
use doctor_core::fix::{ChangeKind, Edit, FileEdit, Reason, Repair};
use doctor_core::md5::Md5;
use doctor_core::sources::{Entry, Format};
use doctor_core::{CheckError, Context};

use super::{Target, classify, signed_by};
use crate::data;

/// Where the archive keyring belongs, as Regolith's install instructions
/// and the `regolith-archive-keyring` package put it.
pub(super) const KEYRING: &str = "/usr/share/keyrings/regolith-archive-keyring.gpg";

/// The package that ships [`KEYRING`].
const PACKAGE: &str = "regolith-archive-keyring";

/// What a repair does to the keyring file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum Keyring {
    /// It already holds the bundled bytes: no write.
    Ready,
    /// It is created, or replaced, with the bundled bytes.
    Write(FileEdit),
    /// It may not be written, for this reason.
    Refused(Reason),
}

/// How the keyring file is to be treated now.
pub(super) fn keyring(cx: &Context) -> Result<Keyring, CheckError> {
    let bundled = data::ARCHIVE_KEYRING;
    let current = cx.fs.read(KEYRING)?;
    if current.as_deref() == Some(bundled) {
        return Ok(Keyring::Ready);
    }
    if package_differs(cx)? {
        return Ok(Keyring::Refused(Reason::PackageKeyringDiffers));
    }
    let edit = match current {
        None => Edit::Create {
            bytes: bundled.to_vec(),
        },
        Some(_) => Edit::Replace {
            bytes: bundled.to_vec(),
            kind: ChangeKind::KeyringReplaced,
        },
    };
    Ok(Keyring::Write(FileEdit {
        path: KEYRING.to_owned(),
        edit,
    }))
}

/// Whether the installed `regolith-archive-keyring` package would flag
/// the bundled bytes at [`KEYRING`]: its md5sums record another checksum
/// for the file, or none at all. When it records the bundled bytes'
/// checksum, writing them gives the file back the bytes the package
/// manager expects.
fn package_differs(cx: &Context) -> Result<bool, CheckError> {
    let packages = dpkg::read_status(&cx.fs)?.unwrap_or_default();
    let Some(package) = packages
        .iter()
        .find(|p| p.name == PACKAGE && p.is_installed())
    else {
        return Ok(false);
    };
    let recorded = dpkg::read_md5sums(&cx.fs, package)?
        .unwrap_or_default()
        .into_iter()
        .find(|sum| sum.path == KEYRING)
        .map(|sum| sum.hash);
    let mut md5 = Md5::new();
    md5.update(data::ARCHIVE_KEYRING);
    Ok(recorded.as_deref() != Some(md5.finish_hex().as_str()))
}

/// A source as apt groups entries: the URI up to one trailing slash, and
/// the suite.
pub(super) type Source = (String, String);

/// `uri` and `suite` as a [`Source`].
pub(super) fn source(uri: &str, suite: &str) -> Source {
    (
        uri.strip_suffix('/').unwrap_or(uri).to_owned(),
        suite.to_owned(),
    )
}

/// The sources an entry configures.
pub(super) fn sources_of(entry: &Entry) -> Vec<Source> {
    entry
        .deb_combinations()
        .map(|c| source(c.uri, c.suite))
        .collect()
}

/// Whether an entry's `Signed-By` is the keyring path alone.
fn names_keyring(entry: &Entry) -> bool {
    signed_by(entry).is_some_and(|s| s.value.written == KEYRING)
}

/// The entries a repair points at the keyring: `seeds`, and every entry
/// that configures a source one of them comes to configure (`start`, and
/// the sources of each entry added) with a `Signed-By` other than the
/// keyring path, so that apt never reads a source with two values. An
/// entry without `Signed-By` already shares its source with the others
/// and is merged with them by apt, so it stays, except in `joined`, a
/// source the repair makes an entry join, where it would then differ.
pub(super) fn aligned<'a>(
    targets: &[Target<'a>],
    seeds: &[&'a Entry],
    start: Vec<Source>,
    joined: Option<&Source>,
) -> Vec<&'a Entry> {
    let mut set: Vec<&'a Entry> = seeds.to_vec();
    let mut queue = start;
    let mut seen: Vec<Source> = Vec::new();
    while let Some(next) = queue.pop() {
        if seen.contains(&next) {
            continue;
        }
        for target in targets {
            let entry = target.entry();
            if source(target.combo.uri, target.combo.suite) != next
                || set.iter().any(|e| std::ptr::eq(*e, entry))
                || names_keyring(entry)
                || (signed_by(entry).is_none() && joined != Some(&next))
            {
                continue;
            }
            set.push(entry);
            queue.extend(sources_of(entry));
        }
        seen.push(next);
    }
    set
}

/// The repair that points `entries` at the keyring, with the keyring step
/// `keyring`; `moved` adds the ops of a move to one of them. A deb822
/// stanza that also names another archive's URI is left alone
/// (`shared-stanza`), as the other source repairs do.
pub(super) fn repair(
    entries: &[&Entry],
    moved: Option<(&Entry, Vec<SourceOp>)>,
    keyring: Keyring,
) -> Repair {
    let mut edits = Vec::new();
    for entry in entries {
        let mut ops = match &moved {
            Some((target, ops)) if std::ptr::eq(*target, *entry) => ops.clone(),
            _ => Vec::new(),
        };
        if !names_keyring(entry) {
            ops.push(SourceOp::SetSignedBy(KEYRING.to_owned()));
        }
        if ops.is_empty() {
            continue;
        }
        let shared = entry.format == Format::Deb822
            && entry.uris.value.iter().any(|uri| classify(uri).is_none());
        if shared {
            return Repair::Refused(Reason::SharedStanza);
        }
        edits.push(FileEdit {
            path: entry.path.clone(),
            edit: Edit::Source {
                format: entry.format,
                line: entry.line,
                ops,
            },
        });
    }
    match keyring {
        Keyring::Refused(reason) => return Repair::Refused(reason),
        Keyring::Write(edit) => edits.push(edit),
        Keyring::Ready => {}
    }
    if edits.is_empty() {
        Repair::None
    } else {
        Repair::Edits(edits)
    }
}

#[cfg(test)]
mod tests {
    use super::super::targets;
    use super::super::testing::{ARCHIVE, Tree};
    use super::*;

    const LIST: &str = "/etc/apt/sources.list.d/regolith.list";
    const STATUS: &str = "/var/lib/dpkg/status";
    const SUMS: &str = "/var/lib/dpkg/info/regolith-archive-keyring.md5sums";
    const OURS: &str = "a62d48633f6bd0df63df703819ae18e2";

    fn packaged(tree: &Tree, md5: Option<&str>) {
        tree.file(
            STATUS,
            "Package: regolith-archive-keyring\nStatus: install ok installed\nArchitecture: all\nVersion: 0.1.0\n\n",
        );
        if let Some(md5) = md5 {
            tree.file(
                SUMS,
                format!("{md5}  usr/share/keyrings/regolith-archive-keyring.gpg\n"),
            );
        }
    }

    fn write(edit: Edit) -> Keyring {
        Keyring::Write(FileEdit {
            path: KEYRING.to_owned(),
            edit,
        })
    }

    #[test]
    fn the_keyring_is_reused_created_replaced_or_refused() {
        let tree = Tree::new();
        let created = write(Edit::Create {
            bytes: data::ARCHIVE_KEYRING.to_vec(),
        });
        let replaced = write(Edit::Replace {
            bytes: data::ARCHIVE_KEYRING.to_vec(),
            kind: ChangeKind::KeyringReplaced,
        });
        assert_eq!(keyring(&tree.context()).unwrap(), created);
        tree.file(KEYRING, b"other");
        assert_eq!(keyring(&tree.context()).unwrap(), replaced);
        tree.file(KEYRING, data::ARCHIVE_KEYRING);
        assert_eq!(keyring(&tree.context()).unwrap(), Keyring::Ready);
        // The package records the bundled bytes: a damaged file gets them
        // back; the same bytes stay.
        packaged(&tree, Some(OURS));
        assert_eq!(keyring(&tree.context()).unwrap(), Keyring::Ready);
        tree.file(KEYRING, b"damaged");
        assert_eq!(keyring(&tree.context()).unwrap(), replaced);
        // Another checksum, or none: the package's file is not written.
        let refused = Keyring::Refused(Reason::PackageKeyringDiffers);
        packaged(&tree, Some("0123456789abcdef0123456789abcdef"));
        assert_eq!(keyring(&tree.context()).unwrap(), refused);
        std::fs::remove_file(tree.host(KEYRING)).unwrap();
        assert_eq!(keyring(&tree.context()).unwrap(), refused);
        std::fs::remove_file(tree.host(SUMS)).unwrap();
        assert_eq!(keyring(&tree.context()).unwrap(), refused);
        // Bundled bytes already there are never refused.
        tree.file(KEYRING, data::ARCHIVE_KEYRING);
        assert_eq!(keyring(&tree.context()).unwrap(), Keyring::Ready);
        // A package that is not installed owns nothing.
        tree.file(
            STATUS,
            "Package: regolith-archive-keyring\nStatus: deinstall ok config-files\n\n",
        );
        tree.file(KEYRING, b"other");
        assert_eq!(keyring(&tree.context()).unwrap(), replaced);
    }

    #[test]
    fn every_signed_entry_of_a_source_is_aligned_and_unsigned_ones_stay() {
        let tree = Tree::new();
        tree.file(
            LIST,
            format!(
                "deb [signed-by=/old.gpg] {ARCHIVE}/ubuntu/stable resolute v3.5\n\
                 deb {ARCHIVE}/ubuntu/stable/ resolute main\n\
                 deb [signed-by=/other.gpg] {ARCHIVE}/ubuntu/stable/ resolute main\n\
                 deb [signed-by={KEYRING}] {ARCHIVE}/ubuntu/stable resolute main\n\
                 deb [signed-by=/third.gpg] {ARCHIVE}/ubuntu/stable noble v3.5\n"
            ),
        );
        let entries = doctor_core::sources::read_live(&tree.context().fs).unwrap();
        let all = targets(&entries);
        let lines = |set: Vec<&Entry>| set.iter().map(|e| e.line).collect::<Vec<_>>();
        let first = &entries[0];
        assert_eq!(
            lines(aligned(&all, &[first], sources_of(first), None)),
            [1, 3]
        );
        // A source an entry joins: the unsigned entry is pointed too.
        let joined = source(&format!("{ARCHIVE}/ubuntu/stable"), "resolute");
        let moved = &entries[4];
        assert_eq!(
            lines(aligned(&all, &[moved], vec![joined.clone()], Some(&joined))),
            [5, 1, 2, 3]
        );
    }

    #[test]
    fn a_repair_sets_signed_by_where_needed_and_refuses_shared_stanzas() {
        let entries = doctor_core::sources::parse(
            "/etc/apt/sources.list.d/r.sources",
            Format::Deb822,
            &format!(
                "Types: deb\nURIs: {ARCHIVE}/ubuntu/stable\nSuites: resolute\nSigned-By: {KEYRING}\n\n\
                 Types: deb\nURIs: {ARCHIVE}/ubuntu/stable\nSuites: noble\n\n\
                 Types: deb\nURIs: {ARCHIVE}/ubuntu/stable https://example.org/ubuntu\nSuites: noble\n"
            ),
        );
        let set = |i: &[usize]| i.iter().map(|&i| &entries[i]).collect::<Vec<_>>();
        // Already pointed, with the keyring there: nothing to do.
        assert_eq!(repair(&set(&[0]), None, Keyring::Ready), Repair::None);
        let created = write(Edit::Create { bytes: vec![1] });
        assert_eq!(
            repair(&set(&[0, 1]), None, created.clone()),
            Repair::Edits(vec![
                FileEdit {
                    path: entries[1].path.clone(),
                    edit: Edit::Source {
                        format: Format::Deb822,
                        line: 6,
                        ops: vec![SourceOp::SetSignedBy(KEYRING.to_owned())],
                    },
                },
                FileEdit {
                    path: KEYRING.to_owned(),
                    edit: Edit::Create { bytes: vec![1] },
                },
            ])
        );
        assert_eq!(
            repair(&set(&[1, 2]), None, created),
            Repair::Refused(Reason::SharedStanza)
        );
        assert_eq!(
            repair(
                &set(&[1]),
                None,
                Keyring::Refused(Reason::PackageKeyringDiffers)
            ),
            Repair::Refused(Reason::PackageKeyringDiffers)
        );
    }
}
