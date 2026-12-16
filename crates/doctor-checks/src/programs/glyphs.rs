//! LOOK-007: characters the configuration prints that no installed font
//! has.
//!
//! - **Characters.** Every code point from U+00A1 up, except the line and
//!   space separators, the zero-width and invisible format characters and
//!   the variation selectors ([`is_judged`]); bytes that are not UTF-8 are
//!   left out.
//! - **i3**, when the X11 bar is in effect (see the bar checks): each
//!   block of the i3xrocks bar, in bar order, gives its property values
//!   (an `xresource:` value is the session's value of the resource, else
//!   the text after its first space) and its program file, read as text:
//!   each resource call prints the session's value of its key, else its
//!   default, and the other characters of the file's lines that are not
//!   comment lines print as written.
//! - **Both sessions:** the lines of the window manager's files that start
//!   with `##` after blanks, which the keybinding viewer lists.
//! - **Coverage.** `fc-match -f <format> :charset=<hex>` answers once per
//!   code point and command; the code point is provided when the font it
//!   answers has it in its charset. A run that fails answers nothing.
//!
//! One warning per session and code point no font provides.

use std::collections::{BTreeMap, BTreeSet};
use std::ops::Range;
use std::path::Path;

use doctor_core::blocklet;
use doctor_core::fix::Proposal;
use doctor_core::spawn::{self, RunError};
use doctor_core::wm::World;
use doctor_core::xres::session::{self, HomeFiles, Resolved};
use doctor_core::xres::xrm;
use doctor_core::{
    Area, Check, CheckError, CheckId, CheckInfo, Context, Evidence, Finding, FixClass, Session,
    Severity,
};

use super::{BOTH, findings, run_error};
use crate::bar::scripts::{XRESOURCE, program_file};
use crate::desktop::Desktop;

/// What `fc-match` prints for a code point: the family it answers on the
/// first line, that font's charset on the second.
pub const FORMAT: &str = "%{family[0]}\n%{charset}\n";

/// LOOK-007: characters no installed font has. See
/// `docs/checks/LOOK-007.md`.
#[derive(Debug, Clone, Copy, Default)]
pub struct MissingGlyph;

impl MissingGlyph {
    /// The check's id.
    pub const ID: CheckId = CheckId::new(Area::Look, 7);
    /// The fix class of the check.
    pub const FIX_CLASS: FixClass = FixClass::ReportOnly;
}

impl Check for MissingGlyph {
    fn info(&self) -> CheckInfo {
        CheckInfo {
            id: Self::ID,
            title: "An icon character no installed font can draw",
            sessions: BOTH,
            fix_class: Self::FIX_CLASS,
        }
    }

    fn needs_programs(&self) -> bool {
        true
    }

    fn run(&self, cx: &Context) -> Result<Vec<Finding>, CheckError> {
        self.fixes(cx).map(findings)
    }

    fn fixes(&self, cx: &Context) -> Result<Vec<Proposal>, CheckError> {
        if !cx.programs_allowed() {
            return Ok(Vec::new());
        }
        let home = cx.home.as_deref().and_then(Path::to_str);
        missing(cx, |code| ask(cx, code, home).map_err(run_error))
    }
}

/// What fontconfig answers for a code point: the family it falls back to
/// and whether that font has the code point.
type Answer = Option<(String, bool)>;

/// Whether a character is judged.
pub fn is_judged(c: char) -> bool {
    let u = u32::from(c);
    u >= 0xA1
        && !matches!(
            u,
            0x2028
                | 0x2029
                | 0x3000
                | 0x205F
                | 0x202F
                | 0x2000..=0x200A
                | 0x1680
                | 0xFEFF
                | 0x2060..=0x2064
                | 0x200B..=0x200F
                | 0xE0100..=0xE01EF
                | 0xFE00..=0xFE0F
        )
}

/// The judged code points of `bytes` outside `skip` (byte ranges), in
/// order; bytes that are not UTF-8 are left out.
fn code_points(bytes: &[u8], skip: &[Range<usize>]) -> Vec<u32> {
    let mut out = Vec::new();
    let mut base = 0;
    for chunk in bytes.utf8_chunks() {
        for (offset, c) in chunk.valid().char_indices() {
            let at = base + offset;
            if is_judged(c) && !skip.iter().any(|r| r.contains(&at)) {
                out.push(u32::from(c));
            }
        }
        base += chunk.valid().len() + chunk.invalid().len();
    }
    out
}

/// Asks fontconfig about `code`, once per command. A missing `fc-match`,
/// a timeout or a failing run answers nothing.
fn ask(cx: &Context, code: u32, home: Option<&str>) -> Result<Answer, RunError> {
    let pattern = format!(":charset={code:x}");
    let key = vec![
        spawn::Program::FcMatch.path().to_owned(),
        "-f".to_owned(),
        FORMAT.to_owned(),
        pattern.clone(),
    ];
    let output = match cx
        .runs
        .once(key, || spawn::fc_match(&pattern, Some(FORMAT), home))
    {
        Ok(output) => output,
        Err(RunError::Spawn { .. }) => return Ok(None),
        Err(e) => return Err(e),
    };
    if output.timed_out || output.status != Some(0) {
        return Ok(None);
    }
    Ok(Some(read_answer(
        &String::from_utf8_lossy(&output.stdout),
        code,
    )))
}

/// The family and whether its charset holds `code`, from what [`FORMAT`]
/// prints.
fn read_answer(text: &str, code: u32) -> (String, bool) {
    let (family, charset) = text.split_once('\n').unwrap_or((text, ""));
    (family.trim().to_owned(), charset_has(charset, code))
}

/// Whether a fontconfig charset (`20-7e a0 …`, hexadecimal) holds `code`.
fn charset_has(charset: &str, code: u32) -> bool {
    charset.split_whitespace().any(|range| {
        let (low, high) = range.split_once('-').unwrap_or((range, range));
        match (u32::from_str_radix(low, 16), u32::from_str_radix(high, 16)) {
            (Ok(low), Ok(high)) => (low..=high).contains(&code),
            _ => false,
        }
    })
}

/// One place that prints code points: its evidence, and where the value
/// came from when a resource gave it.
struct Printed {
    codes: Vec<u32>,
    place: Evidence,
    origin: Option<Evidence>,
}

/// The session's value of a resource as the bar reads it (as `xrescat`
/// prints it), with the place that sets it.
fn resource(resolved: &Resolved, name: &str) -> Option<(Vec<u8>, Evidence)> {
    let entry = resolved.lookup(name.as_bytes())?;
    let definition = &entry.definition;
    Some((
        xrm::xlib_value(&definition.value),
        Evidence::file(definition.path.clone())
            .at_line(definition.line)
            .with_note(format!("where {name} is set")),
    ))
}

/// What the X11 bar's blocks print, block by block.
fn i3_bar(
    desktop: &Desktop<'_>,
    bar: &crate::bar::I3Bar,
    resolved: &Resolved,
) -> Result<Vec<Printed>, CheckError> {
    let mut out = Vec::new();
    let rank = |path: &str| {
        bar.bar
            .files
            .iter()
            .position(|f| f.path == path)
            .unwrap_or(usize::MAX)
    };
    for block in &bar.bar.blocks {
        let mut properties: Vec<((usize, u32), Printed)> = Vec::new();
        for (key, value) in &block.properties {
            let (path, line) = block.origin(key).unwrap_or((&block.path, block.line));
            let (text, origin) = match value.strip_prefix(XRESOURCE) {
                Some(rest) => {
                    let (name, default) = rest.split_once(' ').unwrap_or((rest, ""));
                    match resource(resolved, name) {
                        Some((value, origin)) => (value, Some(origin)),
                        None => (default.as_bytes().to_vec(), None),
                    }
                }
                None => (value.as_bytes().to_vec(), None),
            };
            let codes = code_points(&text, &[]);
            if codes.is_empty() {
                continue;
            }
            let place = Evidence::file(path)
                .at_line(line)
                .with_note(format!("the {key} of the block [{}]", block.name));
            properties.push((
                (rank(path), line),
                Printed {
                    codes,
                    place,
                    origin,
                },
            ));
        }
        properties.sort_by_key(|(order, _)| *order);
        out.extend(properties.into_iter().map(|(_, printed)| printed));
        let Some(command) = block.get("command") else {
            continue;
        };
        let instance = block.get("instance").unwrap_or("");
        let command = crate::bar::substitute(command, &block.name, instance);
        if let Some((path, bytes)) = program_file(desktop, &command)? {
            out.extend(script(&path, &bytes, resolved, &block.name));
        }
    }
    Ok(out)
}

/// What a block's program file prints: each resource call's value or
/// default, and the other characters of its lines that are not comment
/// lines.
fn script(path: &str, bytes: &[u8], resolved: &Resolved, block: &str) -> Vec<Printed> {
    let mut out = Vec::new();
    for (index, line) in bytes.split(|&b| b == b'\n').enumerate() {
        let number = index as u32 + 1;
        if blocklet::is_comment_line(number, line) {
            continue;
        }
        let place = Evidence::file(path)
            .at_line(number)
            .with_note(format!("printed by the script of the block [{block}]"));
        let calls = blocklet::line_calls(number, line);
        let mut skip = Vec::new();
        for call in &calls {
            skip.push(call.key_range.clone());
            skip.extend(call.default_range.clone());
            let (codes, origin) = match resource(resolved, &call.key) {
                Some((value, origin)) => (code_points(&value, &[]), Some(origin)),
                None => (
                    code_points(call.default.as_deref().unwrap_or("").as_bytes(), &[]),
                    None,
                ),
            };
            if !codes.is_empty() {
                out.push(Printed {
                    codes,
                    place: place.clone(),
                    origin,
                });
            }
        }
        let codes = code_points(line, &skip);
        if !codes.is_empty() {
            out.push(Printed {
                codes,
                place,
                origin: None,
            });
        }
    }
    out
}

/// The `##` lines of a session's window manager files, in reading order.
fn remarks(cx: &Context, world: &World, session: Session) -> Vec<Printed> {
    let config = world.config(&cx.fs, session);
    if !config.installed {
        return Vec::new();
    }
    let mut out = Vec::new();
    for file in &config.files {
        for (index, line) in file.bytes.split(|&b| b == b'\n').enumerate() {
            let start = line
                .iter()
                .position(|&b| b != b' ' && b != b'\t')
                .unwrap_or(line.len());
            if !line[start..].starts_with(b"##") {
                continue;
            }
            let codes = code_points(line, &[]);
            if codes.is_empty() {
                continue;
            }
            out.push(Printed {
                codes,
                place: Evidence::file(file.path.clone())
                    .at_line(index as u32 + 1)
                    .with_note("a remark line the keybinding viewer shows"),
                origin: None,
            });
        }
    }
    out
}

/// LOOK-007's proposals, with `ask` answering for fontconfig.
fn missing(
    cx: &Context,
    mut ask: impl FnMut(u32) -> Result<Answer, CheckError>,
) -> Result<Vec<Proposal>, CheckError> {
    let mut desktop = Desktop::load(cx)?;
    let models = desktop.bar_models()?;
    let home = desktop.home().map(HomeFiles::new);
    let world = World::read(&cx.fs, desktop.home());
    let mut sessions: Vec<(Session, Vec<Printed>)> = Vec::new();
    for session in [Session::I3, Session::Sway] {
        let mut printed = Vec::new();
        if let (Session::I3, Some(bar)) = (session, &models.i3) {
            let resolved = session::resolve(&cx.fs, home.as_ref(), Session::I3);
            printed.extend(i3_bar(&desktop, bar, &resolved)?);
        }
        printed.extend(remarks(cx, &world, session));
        sessions.push((session, printed));
    }
    let codes: BTreeSet<u32> = sessions
        .iter()
        .flat_map(|(_, printed)| printed.iter().flat_map(|p| p.codes.iter().copied()))
        .collect();
    let mut answers: BTreeMap<u32, Answer> = BTreeMap::new();
    for code in codes {
        answers.insert(code, ask(code)?);
    }
    let mut out = Vec::new();
    for (session, printed) in sessions {
        let mut places: BTreeMap<u32, Vec<Evidence>> = BTreeMap::new();
        for p in &printed {
            for code in &p.codes {
                let list = places.entry(*code).or_default();
                for evidence in std::iter::once(&p.place).chain(p.origin.as_ref()) {
                    if !list
                        .iter()
                        .any(|e| e.path == evidence.path && e.line == evidence.line)
                    {
                        list.push(evidence.clone());
                    }
                }
            }
        }
        for (code, evidence) in places {
            let Some(Some((family, false))) = answers.get(&code) else {
                continue;
            };
            out.push(proposal(session, code, family, evidence));
        }
    }
    Ok(out)
}

/// The finding for a code point no font provides in `session`.
fn proposal(session: Session, code: u32, family: &str, evidence: Vec<Evidence>) -> Proposal {
    let message = if family.is_empty() {
        format!("U+{code:04X} is in no installed font, so it shows as an empty box")
    } else {
        format!(
            "U+{code:04X} is in no installed font: fontconfig falls back to {family}, which shows it as an empty box"
        )
    };
    let finding = evidence
        .into_iter()
        .fold(
            Finding::new(MissingGlyph::ID, Severity::Warning, message),
            Finding::with_evidence,
        )
        .with_sessions(&[session])
        .with_fix(
            FixClass::ReportOnly,
            format!("Install a font that has U+{code:04X}, or change the setting that prints it."),
        );
    Proposal::manual(finding)
}

#[cfg(test)]
mod tests {
    use std::os::unix::fs::PermissionsExt;

    use doctor_core::RootFs;
    use doctor_core::testutil::TempTree;

    use super::*;

    #[test]
    fn missing_glyphs_report_each_session_with_ordered_source_evidence() {
        let tree = TempTree::new();
        let blocks = "/usr/share/i3xrocks/conf.d/01_clock";
        let script_path = "/opt/clock";
        let resources = "/home/user/.config/regolith3/Xresources";
        let i3 = "/etc/regolith/i3/config";
        let sway = "/etc/regolith/sway/config";
        tree.file("/etc/os-release", "ID=ubuntu\n")
        .file("/var/lib/dpkg/status", concat!(
            "Package: regolith-session-flashback\nStatus: install ok installed\nArchitecture: all\nVersion: 1\n\n",
            "Package: regolith-session-sway\nStatus: install ok installed\nArchitecture: all\nVersion: 1\n\n"
        ))
        .file(
            "/usr/share/xsessions/regolith-x11.desktop",
            "[Desktop Entry]\nName=Regolith on X11\n",
        )
        .file(
            "/usr/share/wayland-sessions/regolith-wayland.desktop",
            "[Desktop Entry]\nName=Regolith on Wayland\n",
        )
        .file(
            i3,
            format!(
                "bar {{\n  status_command {}\n}}\n  ## \u{e001}\n## no icon\n# \u{e00f}\n",
                crate::bar::I3_STATUS_COMMAND
            ),
        )
        .file(sway, "\t## \u{e001}\n## \u{e004}\n")
        .file(resources, "i3xrocks.clock: \u{e001}\n")
        .file(
            blocks,
            concat!(
                "[clock]\n",
                "label=xresource:i3xrocks.clock \u{e00f}\n",
                "format=xresource:i3xrocks.unset \u{e002}\n",
                "separator=xresource:i3xrocks.unset\n",
                "command=/opt/$BLOCK_NAME\n",
                "[another]\nlabel=\u{e005}\n",
                "[uninstalled]\ncommand=/opt/missing-script\n"
            ),
        )
        .file(
            script_path,
            concat!(
                "#!/bin/sh\n",
                "# \u{e00f}\n",
                "xrescat i3xrocks.clock '\u{e00f}'; echo \u{e001}\n",
                "trawlcat i3xrocks.unset '\u{e003}'\n",
                "xrescat i3xrocks.without_default\n"
            ),
        );
        std::fs::set_permissions(
            tree.path(script_path),
            std::fs::Permissions::from_mode(0o755),
        )
        .unwrap();
        let mut cx = Context::new(RootFs::new(tree.root()).unwrap());
        cx.home = Some("/home/user".into());
        assert!(MissingGlyph.run(&cx).unwrap().is_empty());

        let mut asked = Vec::new();
        let proposals = missing(&cx, |code| {
            asked.push(code);
            Ok(match code {
                0xe003 => Some(("Fixture Font".to_owned(), true)),
                0xe004 | 0xe005 => None,
                _ => Some(("Fixture Font".to_owned(), false)),
            })
        })
        .unwrap();
        assert_eq!(asked, [0xe001, 0xe002, 0xe003, 0xe004, 0xe005]);
        let findings = findings(proposals);
        assert_eq!(findings.len(), 3);
        assert_eq!(findings[0].id, MissingGlyph::ID);
        assert_eq!(findings[0].sessions, [Session::I3]);
        assert_eq!(
            findings[0].message,
            "U+E001 is in no installed font: fontconfig falls back to Fixture Font, which shows it as an empty box"
        );
        assert_eq!(
            findings[0].evidence,
            [
                Evidence::file(blocks)
                    .at_line(2)
                    .with_note("the label of the block [clock]"),
                Evidence::file(resources)
                    .at_line(1)
                    .with_note("where i3xrocks.clock is set"),
                Evidence::file(script_path)
                    .at_line(3)
                    .with_note("printed by the script of the block [clock]"),
                Evidence::file(i3)
                    .at_line(4)
                    .with_note("a remark line the keybinding viewer shows"),
            ]
        );
        assert_eq!(findings[1].sessions, [Session::I3]);
        assert!(findings[1].message.starts_with("U+E002 "));
        assert_eq!(
            findings[1].evidence,
            [Evidence::file(blocks)
                .at_line(3)
                .with_note("the format of the block [clock]"),]
        );
        assert_eq!(findings[2].sessions, [Session::Sway]);
        assert_eq!(findings[2].message, findings[0].message);
        assert_eq!(
            findings[2].evidence,
            [Evidence::file(sway)
                .at_line(1)
                .with_note("a remark line the keybinding viewer shows"),]
        );
    }

    #[test]
    fn fontconfig_answers_use_the_cached_exit_status_and_charset() {
        let tree = TempTree::new();
        let cx = Context::new(RootFs::new(tree.root()).unwrap());
        for (code, status, timed_out, expected) in [
            (
                0xe000,
                Some(0),
                false,
                Some(("Fixture Font".to_owned(), true)),
            ),
            (
                0xe001,
                Some(0),
                false,
                Some(("Fixture Font".to_owned(), false)),
            ),
            (0xe002, Some(1), false, None),
            (0xe003, None, true, None),
        ] {
            let key = [
                spawn::Program::FcMatch.path(),
                "-f",
                "%{family[0]}\n%{charset}\n",
                &format!(":charset={code:x}"),
            ]
            .map(str::to_owned)
            .to_vec();
            cx.runs
                .once(key, || {
                    Ok(spawn::Output {
                        status,
                        timed_out,
                        stdout: b"Fixture Font\ne000\n".to_vec(),
                        stderr: Vec::new(),
                        private: tree.root().to_owned(),
                    })
                })
                .unwrap();
            assert_eq!(ask(&cx, code, None).unwrap(), expected);
        }
        let key = [
            spawn::Program::FcMatch.path(),
            "-f",
            FORMAT,
            ":charset=e004",
        ]
        .map(str::to_owned)
        .to_vec();
        let answer = cx.runs.once(key, || {
            Err(RunError::Spawn {
                program: spawn::Program::FcMatch.path().into(),
                error: std::io::ErrorKind::NotFound.into(),
            })
        });
        assert!(matches!(answer, Err(RunError::Spawn { .. })));
        assert_eq!(ask(&cx, 0xe004, None).unwrap(), None);
    }

    #[test]
    fn missing_glyphs_propagate_a_failed_font_query() {
        let tree = TempTree::new();
        tree.file(
            "/var/lib/dpkg/status",
            "Package: regolith-session-sway\nStatus: install ok installed\nArchitecture: all\nVersion: 1\n\n",
        )
        .file("/etc/regolith/sway/config", "## \u{e001}\n");
        let cx = Context::new(RootFs::new(tree.root()).unwrap());

        let result = missing(&cx, |code| {
            assert_eq!(code, 0xe001);
            Err(run_error(RunError::NoTmp(std::io::Error::other("no room"))))
        });
        assert!(matches!(
            result,
            Err(CheckError::Other(message)) if message.contains("no room")
        ));
    }

    #[test]
    fn judged_characters() {
        for c in [
            '\u{a1}',
            '\u{b0}',
            '\u{2026}',
            '\u{f17a}',
            '\u{f0001}',
            '\u{1f50b}',
        ] {
            assert!(is_judged(c), "{c:?}");
        }
        for c in [
            'a',
            '\u{a0}',
            '\u{2028}',
            '\u{2029}',
            '\u{3000}',
            '\u{205f}',
            '\u{202f}',
            '\u{2000}',
            '\u{200a}',
            '\u{1680}',
            '\u{feff}',
            '\u{2060}',
            '\u{2064}',
            '\u{200b}',
            '\u{200f}',
            '\u{e0100}',
            '\u{e01ef}',
            '\u{fe00}',
            '\u{fe0f}',
        ] {
            assert!(!is_judged(c), "{c:?}");
        }
    }

    #[test]
    fn code_points_skip_ranges_and_bad_bytes() {
        let line = "a\u{f017} \u{f133}\u{fe0f}".as_bytes();
        assert_eq!(code_points(line, &[]), [0xf017, 0xf133]);
        assert_eq!(code_points(line, &[1..4, 9..9]), [0xf133]);
        assert_eq!(code_points(b"\xff\xfe\xe2\x80\xa6", &[]), [0x2026]);
    }

    #[test]
    fn answers_read_the_family_and_the_charset() {
        let text = "DejaVu Sans\n20-7e a0-2e9 f017\n";
        assert_eq!(read_answer(text, 0xf017), ("DejaVu Sans".to_owned(), true));
        assert_eq!(read_answer(text, 0x41), ("DejaVu Sans".to_owned(), true));
        assert_eq!(read_answer(text, 0xf6f9), ("DejaVu Sans".to_owned(), false));
        assert_eq!(read_answer("", 0x41), (String::new(), false));
        assert!(!charset_has("zz 1-", 0x1));
    }

    #[test]
    fn findings_name_the_code_point_and_the_family() {
        let p = proposal(
            Session::Sway,
            0xf6f9,
            "DejaVu Sans",
            vec![Evidence::file("/a").at_line(2)],
        );
        assert_eq!(
            p.finding.message,
            "U+F6F9 is in no installed font: fontconfig falls back to DejaVu Sans, which shows it as an empty box"
        );
        assert_eq!(p.finding.sessions, [Session::Sway]);
        assert_eq!(p.finding.severity, Severity::Warning);
        assert!(
            proposal(Session::I3, 0xb0, "", Vec::new())
                .finding
                .message
                .starts_with("U+00B0 ")
        );
    }
}
