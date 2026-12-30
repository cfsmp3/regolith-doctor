//! Core types shared by every part of regolith-doctor.
//!
//! The pieces are deliberately small:
//!
//! - [`id`]: stable check identifiers such as `ENV-001`.
//! - [`finding`]: severities, sessions, findings and fix proposals.
//! - [`report`]: the result of one run, its JSON form and its exit code.
//! - [`registry`]: the [`Check`](registry::Check) trait and the registry that runs checks.
//! - [`rootfs`]: all file access, relative to the `--root` directory, with
//!   symbolic links resolved as inside a chroot.
//! - [`os_release`]: a reader for `os-release` files and files in the same
//!   syntax.
//! - [`sources`]: apt source entries, one-line and deb822.
//! - [`apt_conf`]: apt configuration assignments.
//! - [`apt_state`]: apt's automatically-installed marks and the names of
//!   its package lists.
//! - [`dpkg`]: dpkg's database: the status file, file lists, md5sums,
//!   diversions and alternatives.
//! - [`sqlite`]: a read-only reader of SQLite database files.
//! - [`rpmdb`]: rpm's database of installed packages, read with [`sqlite`].
//! - [`rpmdep`]: rpm dependencies (versioned, rich and file ones) judged
//!   against the installed packages, as dnf judges them.
//! - [`inflate`]: a gzip reader, for the repository metadata in dnf's
//!   cache.
//! - [`journal`]: entries of systemd's journal files, read without journalctl.
//! - [`version`]: Debian version numbers and their ordering.
//! - [`relation`]: dependency expressions such as `Depends`.
//! - [`installed`]: the installed set: installed packages, what satisfies a
//!   dependency, and the files each package owns on disk.
//! - [`atomic`]: Fedora Atomic systems, and the rewriting of dnf advice
//!   into rpm-ostree's there.
//! - [`md5`]: the digest dpkg records for package files.
//! - [`openpgp`]: public keys, fingerprints and expiry from apt keyrings.
//! - [`gvariant`]: GVariant types and values, their text format and their
//!   serialised form; [`gvdb`]: the file format of dconf databases;
//!   [`markup`]: the XML of schema files.
//! - [`gsettings`]: GSettings read from files: schemas, override files,
//!   the dconf profile and its databases, and the effective value of a
//!   key in each session with its origin.
//! - [`accel`]: GTK keyboard accelerators.
//! - [`resources`]: resource values and XKB environment variables, read
//!   literally from the user's files.
//! - [`xkb`]: keyboard layouts from the XKB data: rules, keycodes, symbols
//!   and keysyms, down to what every key types.
//! - [`i3xrocks`]: the blocks of the X11 bar from its configuration
//!   folders, read the way i3xrocks reads them; [`i3status_rs`]: the
//!   configuration of the Wayland bar, located and judged the way
//!   i3status-rs does, and the program's version and the report of its
//!   own `--doctor`.
//! - [`blocklet`]: what the bar's blocklet scripts read and run, found
//!   without running them: their resource calls and the programs a shell
//!   script runs unguarded.
//! - [`kanshi`]: monitor profiles, judged the way kanshi reads them.
//! - [`picom`]: picom's configuration file, found and read the way picom
//!   reads it (libconfig's grammar, overrides and includes).
//! - [`program`]: the program a command line starts, found inside the root.
//! - [`invocation`]: what the doctor's programs share about their options:
//!   the home a run inspects and the commands they print.
//! - [`fix`]: the fix engine: plans, transactions, undo and history.
//! - [`edit`]: byte-preserving edits of apt sources, apt configuration and
//!   `extended_states`; [`diff`]: unified diffs of the changes;
//!   [`sha256`]: the digest plans and transactions record.
//! - [`session`]: how each Regolith session is assembled: its layered
//!   environment, autostart entries, application list, portal backends,
//!   notification owners and crash reports.
//! - [`flatpak`]: Flatpak installations read as files: deployments, how a
//!   `flatpak run` command resolves, and an application's layered
//!   permissions.
//! - [`snap`]: strictly confined snaps read as files: which ones have a
//!   desktop export and a current revision, and what their mount profile
//!   binds into them.
//! - [`probe`]: what the running session answers (window manager IPC,
//!   the session bus, the X11 resource database, the journal), live or
//!   replayed from a snapshot, and the actions the doctor performs in it.
//! - [`xres`]: X resources as each Regolith session builds them: the
//!   preprocessor, the line grammars, the load order and look selection,
//!   and the key catalogue.
//! - [`look`]: what each session's look loader would write into GNOME's
//!   settings, predicted from its resources and the schemas.
//! - [`wm`]: the window manager configuration of each session: the files
//!   i3 and sway read, their variables, bindings, bars and execs, and what
//!   the window managers' own checkers say about it.
//! - [`redact`]: the replacement of private data in the support report;
//!   [`archive`]: its bundle, a ustar archive in a gzip member, compressed
//!   by [`deflate`]; [`utc`]: calendar times.
//! - [`spawn`]: the programs the doctor may start besides the journal
//!   reader (the two configuration checkers, the two shells in parse-only
//!   mode, `fc-match` and the sway bar's i3status-rs), each in a private
//!   directory under a timeout;
//!   [`fonts`]: Pango font descriptions and fontconfig family names.
//!
//! Checks never read the system's files directly; they go through
//! [`rootfs::RootFs`] so that the same code runs against `/` and against a
//! fixture tree. What only a running session knows they read through the
//! probes of the [`Context`], which answer live only for the root `/`.
//! Only the fix engine writes files, and only inside the root.

pub mod accel;
pub mod apt_candidate;
pub mod apt_conf;
pub mod apt_pin;
pub mod apt_preferences;
mod apt_regex;
pub mod apt_release;
pub mod apt_state;
pub mod archive;
pub mod atomic;
pub mod blocklet;
pub mod deflate;
pub mod diff;
pub mod dpkg;
pub mod edit;
pub mod external_bar;
pub mod finding;
pub mod fix;
pub mod flatpak;
pub mod fonts;
pub mod gsettings;
pub mod gvariant;
pub mod gvdb;
pub mod i3status_rs;
pub mod i3xrocks;
pub mod id;
pub mod inflate;
pub mod installed;
pub mod invocation;
pub mod journal;
pub mod kanshi;
pub mod look;
pub mod markup;
pub mod md5;
pub mod openpgp;
pub mod os_release;
pub mod picom;
pub mod probe;
pub mod program;
pub mod redact;
pub mod registry;
pub mod relation;
pub mod report;
pub mod resources;
pub mod rootfs;
pub mod rpmdb;
pub mod rpmdep;
pub mod session;
pub mod sha256;
pub mod snap;
pub mod sources;
pub mod spawn;
pub mod sqlite;
pub mod utc;
pub mod version;
pub mod wm;
pub mod xkb;
pub mod xres;

#[cfg(any(test, feature = "testing"))]
pub mod testutil;

pub use finding::{Evidence, Finding, FixClass, FixProposal, Session, Severity};
pub use id::{Area, CheckId, ParseIdError};
pub use registry::{Check, CheckError, CheckInfo, Context, Judged, Registry, Selection};
pub use report::{ExitStatus, Report};
pub use rootfs::{Entry, FileKind, FsError, RootFs, Stat};
