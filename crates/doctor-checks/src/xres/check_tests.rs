//! The XRES checks on small trees: each finding whole, and the cases where
//! a check stays silent.

use doctor_core::testutil::TempTree;
use doctor_core::{Check, Context, RootFs};

use super::*;

const HOME: &str = "/home/user";
const USER: &str = "/home/user/.config/regolith3/Xresources";
const XRESOURCES: &str = "/home/user/.Xresources";

/// Both sessions installed, with root configurations that read a few
/// keys, and the home.
fn tree() -> TempTree {
    let t = TempTree::new();
    let readers = "set_from_resource $mod wm.mod Mod4\nset_from_resource $alt wm.alt Mod1\nset_from_resource $gaps wm.gaps 8\nset_from_resource $lock_i3 wm.program.lock_i3 i3lock\nset_from_resource $lock_sway wm.program.lock_sway swaylock\nset_from_resource $display wm.clamshell.display eDP-1\nset_from_resource $battery wm.lidclose.action.battery suspend\nset_from_resource $power wm.lidclose.action.power suspend\n";
    t.file(
        "/var/lib/dpkg/status",
        "Package: regolith-session-common\nStatus: install ok installed\nArchitecture: all\nVersion: 1\n\n",
    )
    .file("/usr/share/xsessions/regolith-x11.desktop", "[Desktop Entry]\nName=Regolith\n")
    .file("/usr/share/wayland-sessions/regolith-wayland.desktop", "[Desktop Entry]\nName=Regolith on Wayland\n")
    .file("/usr/share/gnome-session/sessions/regolith-x11.session", "[GNOME Session]\nName=Regolith\n")
    .file("/usr/share/gnome-session/sessions/regolith-wayland.session", "[GNOME Session]\nName=Regolith on Wayland\n")
    .file("/etc/regolith/i3/config", readers)
    .file("/etc/regolith/sway/config", readers)
    .dir(HOME);
    t
}

fn context(t: &TempTree) -> Context {
    let mut cx = Context::new(RootFs::new(t.root()).unwrap());
    cx.home = Some(HOME.into());
    cx
}

#[test]
fn wrong_administrator_values_append_user_overrides() {
    let t = tree();
    let path = "/etc/xdg/regolith3/Xresources";
    t.file(path, "wm.palette: tomato\nwm.count:\n");
    t.file(
        "/etc/regolith/i3/config",
        "set_from_resource $palette wm.palette #ff0000\nset_from_resource $count wm.count 3\n",
    );
    let proposals = WrongType.fixes(&context(&t)).unwrap();
    assert_eq!(proposals.len(), 2);
    for (proposal, line) in proposals
        .iter()
        .zip(["wm.count: 3\n", "wm.palette: #ff0000\n"])
    {
        assert_eq!(proposal.finding.evidence[0].path.as_deref(), Some(path));
        assert_eq!(
            proposal.repair,
            Repair::Edits(vec![FileEdit {
                path: USER.to_owned(),
                edit: Edit::Append {
                    line: line.as_bytes().to_vec()
                },
            }])
        );
    }
}

/// The findings of a check, each as text.
fn found(check: &dyn Check, t: &TempTree) -> Vec<String> {
    check
        .fixes(&context(t))
        .unwrap()
        .iter()
        .map(|p| crate::shown::finding(&p.finding))
        .collect()
}

/// One splice: the file, the range, the bytes expected there and the
/// bytes put in their place.
type Splice<'a> = (&'a str, std::ops::Range<usize>, &'a [u8], &'a [u8]);

/// The repair that splices `with` over `expect` at `range` of each file.
fn splices(edits: &[Splice<'_>]) -> doctor_core::fix::Repair {
    doctor_core::fix::Repair::Edits(
        edits
            .iter()
            .map(|(path, range, expect, with)| doctor_core::fix::FileEdit {
                path: (*path).to_owned(),
                edit: doctor_core::fix::Edit::Splice {
                    range: range.clone(),
                    expect: expect.to_vec(),
                    with: with.to_vec(),
                },
            })
            .collect(),
    )
}

const MESSY: &str = "#not a directive\nwm.gaps: 8 // comment\nwm.alt: Mod1 /* spans\nlines */ x\n#define FOO bar\nwm.FOO: 1\nnocolonline\nwm*gaps: 3\nregolith.clamshell.action: suspend\nwm.program.lock: xlock\ni3-wm.mod: Mod4\nwm.gaps: wide\nwm.gpas: 8\nwm.mod: Mod4 \\\n  x\n#include \"missing-file\"\nafter: 1\n";

fn messy() -> TempTree {
    let t = tree();
    t.file(USER, MESSY).file(XRESOURCES, "wm.gaps: 9\n");
    t
}

#[test]
fn a_renamed_administrator_key_appends_both_names_to_each_user_layer() {
    let t = tree();
    let path = "/etc/xdg/regolith3/Xresources";
    let i3 = "/home/user/.config-i3/regolith3/Xresources";
    let sway = "/home/user/.config-sway/regolith3/Xresources";
    t.file(path, "regolith.clamshell.action: suspend\n")
        .file(
            "/home/user/.xsessionrc",
            "export XDG_CONFIG_HOME=/home/user/.config-i3\n",
        )
        .file(
            "/home/user/.profile",
            "export XDG_CONFIG_HOME=/home/user/.config-sway\n",
        )
        .dir("/etc/X11/Xsession.d");
    let fixes = RenamedKey.fixes(&context(&t)).unwrap();
    assert_eq!(fixes.len(), 1, "{fixes:#?}");
    assert_eq!(fixes[0].finding.evidence[0].path.as_deref(), Some(path));
    assert_eq!(fixes[0].finding.fixes[0].class, FixClass::Guided);
    let edits = [i3, sway]
        .into_iter()
        .flat_map(|path| {
            [
                "wm.lidclose.action.battery: suspend\n",
                "wm.lidclose.action.power: suspend\n",
            ]
            .map(|line| FileEdit {
                path: path.into(),
                edit: Edit::Append {
                    line: line.as_bytes().to_vec(),
                },
            })
        })
        .collect();
    assert_eq!(fixes[0].repair, Repair::Edits(edits));
}

#[test]
fn invalid_administrator_values_without_defaults_are_report_only() {
    let t = tree();
    let path = "/etc/xdg/regolith3/Xresources";
    t.file(
        path,
        "gnome.terminal.background-transparency-percent: wide\n",
    );
    let fixes = WrongType.fixes(&context(&t)).unwrap();
    assert_eq!(fixes.len(), 1, "{fixes:#?}");
    let finding = &fixes[0].finding;
    assert_eq!(finding.sessions, [Session::I3, Session::Sway]);
    assert_eq!(finding.evidence[0].path.as_deref(), Some(path));
    assert_eq!(finding.fixes[0].class, FixClass::ReportOnly);
    assert!(finding.fixes[0].summary.contains("user layer's Xresources"));
    assert_eq!(fixes[0].repair, Repair::None);
}

#[test]
fn administrator_resource_repairs_append_corrected_values_to_the_user_file() {
    let t = tree();
    let path = "/etc/xdg/regolith3/Xresources";
    t.file(
        path,
        "wm.gpas: 8\nwm.workspace.01.key: \"F13\"\nwm.workspace.01.name: web\nregolith.wallpaper.file: $HOME/pictures/lake.jpg\n",
    )
    .file("/home/user/pictures/lake.jpg", "")
    .file("/usr/share/regolith-look/default/root", "regolith.look: default\n");
    for wm in ["i3", "sway"] {
        t.file(
            &format!("/etc/regolith/{wm}/config"),
            "set_from_resource $gaps wm.gaps 8\n\
             set_from_resource $ws1 wm.workspace.01.name 1: main\n\
             set_from_resource $key1 wm.workspace.01.key 1\n\
             bindsym Mod4+$key1 workspace $ws1\n",
        );
    }
    let cx = context(&t);
    assert_eq!(
        unread_key_lines(&cx),
        [
            (Session::I3, path.to_owned(), 1),
            (Session::Sway, path.to_owned(), 1)
        ]
        .into(),
    );
    for (check, line) in [
        (&UnknownKey as &dyn Check, "wm.gaps: 8\n"),
        (&WrongType, "wm.workspace.01.key: F13\n"),
        (&WorkspaceName, "wm.workspace.01.name: 1:web\n"),
        (
            &LookProblem,
            "regolith.wallpaper.file: ~/pictures/lake.jpg\n",
        ),
    ] {
        let fixes = check.fixes(&cx).unwrap();
        assert_eq!(fixes.len(), 1, "{fixes:#?}");
        let fix = &fixes[0];
        assert_eq!(fix.finding.sessions, [Session::I3, Session::Sway]);
        assert_eq!(fix.finding.evidence[0].path.as_deref(), Some(path));
        assert_eq!(fix.finding.fixes[0].class, FixClass::Guided);
        assert_eq!(
            fix.repair,
            Repair::Edits(vec![FileEdit {
                path: USER.into(),
                edit: Edit::Append {
                    line: line.as_bytes().to_vec(),
                },
            }])
        );
    }
}

#[test]
fn mangled_administrator_lines_are_report_only() {
    let t = tree();
    let path = "/etc/xdg/regolith3/Xresources";
    t.file(path, "## site settings\n");
    let fixes = Mangled.fixes(&context(&t)).unwrap();
    assert_eq!(fixes.len(), 1, "{fixes:#?}");
    let finding = &fixes[0].finding;
    assert_eq!(finding.evidence[0].path.as_deref(), Some(path));
    assert_eq!(finding.evidence[0].line, Some(1));
    assert_eq!(finding.fixes[0].class, FixClass::ReportOnly);
    assert!(finding.fixes[0].summary.contains("Ask the administrator"));
    assert_eq!(fixes[0].repair, Repair::None);
}

#[test]
fn invalid_utf8_in_administrator_resources_is_reported_for_sway() {
    let t = tree();
    let path = "/etc/xdg/regolith3/Xresources";
    t.file(path, b"wm.gaps: 8\nwm.bar.font: Sans\xff\n");
    let fixes = Mangled.fixes(&context(&t)).unwrap();
    assert_eq!(fixes.len(), 1, "{fixes:#?}");
    let finding = &fixes[0].finding;
    assert_eq!(finding.sessions, [Session::Sway]);
    assert_eq!(finding.evidence[0].path.as_deref(), Some(path));
    assert_eq!(finding.evidence[0].line, Some(2));
    assert!(finding.message.contains("sway drops every setting"));
    assert_eq!(finding.fixes[0].class, FixClass::ReportOnly);
    assert_eq!(fixes[0].repair, Repair::None);
}

#[test]
fn lines_the_preprocessor_and_the_parsers_read_differently() {
    let t = messy();
    let fixes = Mangled.fixes(&context(&t)).unwrap();
    let report = "fix ReportOnly: Remove the comment from the value; put comments on lines of their own, starting with `!`.";
    assert_eq!(
        fixes
            .iter()
            .map(|p| crate::shown::finding(&p.finding))
            .collect::<Vec<_>>(),
        [
            format!(
                "Info this `#` line is not a preprocessor directive, so the line is dropped; comments in resource files start with `!`\n  at {USER}:1 #not a directive\n  fix Auto: Start the comment with `!` instead of `#`."
            ),
            format!(
                "Warning `#include` names `missing-file`, which does not exist; the preprocessor stops there and nothing after this line loads\n  at {USER}:16 missing-file\n  fix ReportOnly: Create the file, correct its name, or remove the line."
            ),
            format!(
                "Warning `//` inside the value starts a comment, so the value is cut there\n  at {USER}:2 wm.gaps: 8 // comment\n  {report}"
            ),
            format!(
                "Warning a `/*` comment inside the value spans lines 3 to 4; the preprocessor removes it with everything it covers\n  at {USER}:3 wm.alt: Mod1 /* spans\n  {report}"
            ),
            format!(
                "Warning the preprocessor turns this line into `wm.bar: 1` (macro `FOO`)\n  at {USER}:6 wm.bar: 1\n  fix ReportOnly: Rename the macro or the word it replaces, or `#undef` it before the line."
            ),
            format!(
                "Warning `nocolonline` has no `:`, so it sets nothing\n  at {USER}:7 nocolonline\n  fix ReportOnly: Write the line as `key: value`, or make it a comment starting with `!`."
            ),
            // `wm*gaps` never takes effect: the file sets `wm.gaps` itself,
            // which i3 prefers, so sway ignoring the pattern changes
            // nothing.
            format!(
                "Warning the text after this comment spanning lines is a line of its own for sway, while i3 keeps it in the value\n  at {USER}:3 wm.alt: Mod1 /* spans\n  fix ReportOnly: Remove the comment from the value."
            ),
            format!(
                "Warning the line is continued with `\\`; sway reads the continued text as a line of its own, while i3 joins it\n  at {USER}:14 wm.mod: Mod4 \\\n  fix Auto: Join the lines: remove the backslash and the line break."
            ),
        ]
    );
    // The automatic repairs: `#` to `!`, and the continuation joined.
    assert_eq!(fixes[0].repair, splices(&[(USER, 0..1, b"#", b"!")]));
    assert_eq!(
        fixes[7].repair,
        splices(&[(USER, 233..234, b"\\", b""), (USER, 234..235, b"\n", b"")])
    );
}

#[test]
fn lines_of_keys_regolith_never_reads_draw_no_mangling_warning() {
    // Seen in real configurations: a terminal colour scheme of macros and
    // app-wide `*.foo` keys, and an XTerm line continued with `\`, drew a
    // warning per line although Regolith reads none of those keys. Only
    // lines Regolith reads are judged: a key of a Regolith namespace or one
    // something installed reads, and a pattern that is the entry in effect
    // for such a key.
    let t = tree();
    t.file(
        USER,
        "#define nord4 #D8DEE9\n\
         *.foreground: nord4\n\
         *.color0: nord4\n\
         *.gaps: nord4\n\
         wm.gaps: 8\n\
         URxvt.foreground: nord4\n\
         wm.alt: nord4\n\
         XTerm.vt100.translations: a \\\n  b\n\
         wm.mod: Mod4 \\\n  x\n",
    );
    assert_eq!(
        found(&Mangled, &t),
        [
            // GNOME Terminal's profile script reads `gnome.terminal.color0`,
            // which nothing sets more closely than `*.color0`.
            format!(
                "Warning the preprocessor turns this line into `*.color0: #D8DEE9` (macro `nord4`)\n  at {USER}:3 *.color0: #D8DEE9\n  fix ReportOnly: Rename the macro or the word it replaces, or `#undef` it before the line."
            ),
            format!(
                "Warning the preprocessor turns this line into `wm.alt: #D8DEE9` (macro `nord4`)\n  at {USER}:7 wm.alt: #D8DEE9\n  fix ReportOnly: Rename the macro or the word it replaces, or `#undef` it before the line."
            ),
            format!(
                "Warning sway ignores `*.color0`: its keys hold only letters, digits, `.`, `_` and `-`, so only i3 reads this line\n  at {USER}:3 *.color0\n  fix ReportOnly: Write the key out in full as a plain dotted name."
            ),
            format!(
                "Warning the line is continued with `\\`; sway reads the continued text as a line of its own, while i3 joins it\n  at {USER}:10 wm.mod: Mod4 \\\n  fix Auto: Join the lines: remove the backslash and the line break."
            ),
        ]
    );
}

#[test]
fn renamed_unknown_and_mistyped_keys() {
    let t = messy();
    // The preprocessing error is exercised by the mangling check. The
    // other checks require the file's definitions to reach the session.
    t.file("/home/user/.config/regolith3/missing-file", "");
    let renamed = RenamedKey.fixes(&context(&t)).unwrap();
    assert_eq!(
        renamed
            .iter()
            .map(|p| crate::shown::finding(&p.finding))
            .collect::<Vec<_>>(),
        [
            format!(
                "Warning `regolith.clamshell.action` was renamed to `wm.lidclose.action.battery` and `wm.lidclose.action.power` in 2024-06; the old name is ignored\n  at {USER}:9 regolith.clamshell.action\n  fix Guided: Replace the line with one line for each of `wm.lidclose.action.battery` and `wm.lidclose.action.power`, with the same value."
            ),
            format!(
                "Warning `wm.program.lock` was renamed to `wm.program.lock_i3` and `wm.program.lock_sway` in 2025-08; the old name is ignored\n  at {USER}:10 wm.program.lock\n  fix Guided: Replace the line with one line for each of `wm.program.lock_i3` and `wm.program.lock_sway`, with the same value."
            ),
            // The file sets wm.mod already: moved by hand.
            format!(
                "Warning `i3-wm.mod` was renamed to `wm.mod` in Regolith 3.0; the old name is ignored\n  at {USER}:11 i3-wm.mod\n  fix ReportOnly: Move the value to `wm.mod` by hand: the file sets the new name already, or the line cannot be edited safely."
            ),
        ]
    );
    assert_eq!(
        renamed[0].repair,
        splices(&[(
            USER,
            121..155,
            b"regolith.clamshell.action: suspend",
            b"wm.lidclose.action.battery: suspend\nwm.lidclose.action.power: suspend"
        )])
    );
    assert_eq!(
        renamed[1].repair,
        splices(&[(
            USER,
            156..178,
            b"wm.program.lock: xlock",
            b"wm.program.lock_i3: xlock\nwm.program.lock_sway: xlock"
        )])
    );
    assert_eq!(renamed[2].repair, doctor_core::fix::Repair::None);
    assert_eq!(
        found(&UnknownKey, &t),
        [
            format!(
                "Warning nothing installed reads `wm.bar`, so the setting is ignored\n  at {USER}:6 wm.bar\n  fix ReportOnly: Remove the line, or use a key the installed configuration reads (`regolith-doctor keys` lists them)."
            ),
            format!(
                "Warning nothing installed reads `wm.gpas`, so the setting is ignored; `wm.gaps` is the closest key something reads\n  at {USER}:13 wm.gpas\n  fix ReportOnly: Rename the key to `wm.gaps` by hand, or remove the line; the file sets `wm.gaps` already or the line cannot be edited safely."
            ),
        ]
    );
    assert_eq!(
        found(&WrongType, &t),
        [format!(
            "Warning `wm.gaps` expects a whole number, not `wide`\n  at {USER}:12 wm.gaps: wide\n  fix ReportOnly: Set `wm.gaps` to a whole number."
        )]
    );
    assert_eq!(
        found(&XresourcesKeys, &t),
        [format!(
            "Warning `wm.gaps` in ~/.Xresources does nothing: {USER}:12 loads later and sets it again\n  at {XRESOURCES}:1 wm.gaps\n  fix ReportOnly: Move the line to ~/.config/regolith3/Xresources, which is where Regolith settings belong."
        )]
    );
}

#[test]
fn includes_home_paths_bytes_sway_drops_and_lines_outside_the_home() {
    let t = tree();
    t.file(
        USER,
        "#include \"/etc/xres-extra\"\n#include \"/home/user/.config/regolith3/ok\"\nwm.x: a /* c */ b\nxterm*background: black\nwm.a/b: 1\nwm.mod: a \\\n b \\\n c\n#include \"$HOME/.config/regolith3/later\"\nafter: 1\n",
    )
    // Lines of files outside the home are not the user's to correct.
    .file("/etc/xres-extra", "#bad\nwm.gaps: 1\n")
    .file("/home/user/.config/regolith3/ok", "wm.alt: Mod1\n")
    .file(XRESOURCES, b"wm.gaps: \xff\n");
    let fixes = Mangled.fixes(&context(&t)).unwrap();
    assert_eq!(
        fixes
            .iter()
            .map(|p| crate::shown::finding(&p.finding))
            .collect::<Vec<_>>(),
        [
            format!(
                "Warning the preprocessor does not expand `$HOME` in `#include`, so it looks for a file named `$HOME/.config/regolith3/later`; a missing include target stops it, and nothing after this line loads\n  at {USER}:9 $HOME/.config/regolith3/later\n  fix Auto: Write the home directory instead: `/home/user/.config/regolith3/later`."
            ),
            format!(
                "Warning sway ignores `wm.a/b`: its keys hold only letters, digits, `.`, `_` and `-`, so only i3 reads this line\n  at {USER}:5 wm.a/b\n  fix ReportOnly: Write the key out in full as a plain dotted name."
            ),
            format!(
                "Warning this line is not valid UTF-8, so sway drops every setting of ~/.Xresources\n  at {XRESOURCES}:1 wm.gaps: \u{fffd}\n  fix ReportOnly: Save the file as UTF-8."
            ),
            format!(
                "Warning the line is continued with `\\`; sway reads the continued text as a line of its own, while i3 joins it\n  at {USER}:6 wm.mod: a \\\n  fix Auto: Join the lines: remove the backslash and the line break."
            ),
        ]
    );
    assert_eq!(
        fixes[0].repair,
        splices(&[(USER, 152..157, b"$HOME", b"/home/user")])
    );
    // Sway drops the invalid UTF-8 home file. For i3 it stays in effect
    // because the user layer's failed include discards that entire layer file.
    assert_eq!(
        found(&XresourcesKeys, &t),
        [format!(
            "Info `wm.gaps` is set in ~/.Xresources, which loads first and is easy to forget\n  at {XRESOURCES}:1 wm.gaps\n  fix ReportOnly: Move the line to ~/.config/regolith3/Xresources, which is where Regolith settings belong."
        )]
    );
    // One fix joins all three lines.
    assert_eq!(
        fixes[3].repair,
        splices(&[
            (USER, 132..133, b"\\", b""),
            (USER, 133..134, b"\n", b""),
            (USER, 137..138, b"\\", b""),
            (USER, 138..139, b"\n", b""),
        ])
    );
    let t = tree();
    t.file(USER, "#include \"~/x\"\n");
    assert_eq!(
        crate::shown::proposals(&Mangled.fixes(&context(&t)).unwrap()),
        [format!(
            "Warning the preprocessor does not expand `~` in `#include`, so it looks for a file named `~/x`; a missing include target stops it, and nothing after this line loads\n  at {USER}:1 ~/x\n  fix Auto: Write the home directory instead: `/home/user/x`.\n  repair {:?}",
            splices(&[(USER, 10..11, b"~", b"/home/user")])
        )]
    );
    // Without a home, or without a Regolith session, nothing is judged.
    let cx = Context::new(RootFs::new(t.root()).unwrap());
    assert!(Mangled.fixes(&cx).unwrap().is_empty());
    std::fs::write(t.path("/var/lib/dpkg/status"), "").unwrap();
    assert!(Mangled.fixes(&context(&t)).unwrap().is_empty());
}

/// Root configurations that also read a few keys close to each other, a
/// boolean and a key read with two types.
fn with_readers(t: &TempTree) {
    let extra = "set_from_resource $z wm.gapz 1\nset_from_resource $zz wm.gapsx 1\nset_from_resource $b wm.bool.thing true\nset_from_resource $m1 wm.mixed 8\nset_from_resource $m2 wm.mixed yes\n";
    for root in ["/etc/regolith/i3/config", "/etc/regolith/sway/config"] {
        let old = std::fs::read_to_string(t.path(root)).unwrap();
        t.file(root, format!("{old}{extra}"));
    }
}

#[test]
fn values_that_break_their_lines_are_reset_to_the_default() {
    let t = tree();
    for root in ["/etc/regolith/i3/config", "/etc/regolith/sway/config"] {
        let old = std::fs::read_to_string(t.path(root)).unwrap();
        t.file(
            root,
            format!(
                "{old}set_from_resource $border wm.client.focused.color.border #002b36\nclient.focused $border $border\n"
            ),
        );
    }
    let text = "wm.alt:\nwm.gaps: wide\nwm.client.focused.color.border: orange_color";
    t.file(USER, text);
    let proposals = WrongType.fixes(&context(&t)).unwrap();
    let shown: Vec<String> = proposals
        .iter()
        .map(|p| crate::shown::finding(&p.finding))
        .collect();
    assert_eq!(
        shown,
        [
            format!(
                "Warning `wm.alt` is set to an empty value: i3 uses it empty, so each line that reads it gets no value there (a directive left without its argument is a configuration error that brings up i3's error bar), while sway falls back to the default `Mod1`\n  at {USER}:1 wm.alt\n  fix Guided: Remove the line, so that i3 uses the default `Mod1` as sway does; or give the key a value."
            ),
            format!(
                "Warning `wm.gaps` expects a whole number, not `wide`\n  at {USER}:2 wm.gaps: wide\n  fix ReportOnly: Set `wm.gaps` to a whole number."
            ),
            format!(
                "Warning `wm.client.focused.color.border` expects a colour (`#` and 6 or 8 hexadecimal digits), not `orange_color`: the window manager rejects the colour in the line that reads it\n  at {USER}:3 wm.client.focused.color.border: orange_color\n  fix Guided: Remove the line, so that the default colour applies; or set `wm.client.focused.color.border` to a colour (`#` and 6 or 8 hexadecimal digits)."
            ),
        ]
    );
    assert_eq!(proposals[0].finding.sessions, [Session::I3]);
    assert_eq!(proposals[2].finding.sessions, [Session::I3, Session::Sway]);
    assert_eq!(
        proposals[0].repair,
        splices(&[(USER, 0..8, b"wm.alt:\n", b"")])
    );
    assert_eq!(proposals[1].repair, doctor_core::fix::Repair::None);
    // The last line has no newline: the one before it goes with it.
    let last = text.find("\nwm.client").unwrap();
    assert_eq!(
        proposals[2].repair,
        splices(&[(USER, last..text.len(), &text.as_bytes()[last..], b"")])
    );

    // Another line of the home sets the key too: removing this one would
    // let that one apply, not the default. A line continued with a
    // backslash is not removed either.
    t.file(XRESOURCES, "wm.alt: Mod4\n").file(
        USER,
        "wm.alt:\nwm.client.focused.color.border: orange\\\n_color\n",
    );
    let proposals = WrongType.fixes(&context(&t)).unwrap();
    assert_eq!(proposals.len(), 2, "{proposals:#?}");
    for proposal in &proposals {
        assert_eq!(proposal.repair, doctor_core::fix::Repair::None);
        assert_eq!(proposal.finding.fixes[0].class, FixClass::ReportOnly);
    }
    assert_eq!(
        proposals[0].finding.fixes[0].summary,
        "Give the key a value, or remove the line to use the default."
    );
}

#[test]
fn a_key_name_written_in_quotes_loses_its_quotes() {
    // Seen live: `wm.binding.ws_next: "x"` keeps its quotes in the value,
    // sway refuses the shipped binding line (`Unknown key or button
    // '"x"'`) and shows its swaynag at every login, and i3 cannot press
    // the key; the doctor only said that the key cannot be pressed.
    let t = tree();
    for root in ["/etc/regolith/i3/config", "/etc/regolith/sway/config"] {
        let old = std::fs::read_to_string(t.path(root)).unwrap();
        t.file(
            root,
            format!(
                "{old}set_from_resource $ws_next wm.binding.ws_next n\nbindsym $mod+$ws_next workspace next\n"
            ),
        );
    }
    let text = "wm.binding.ws_next: \"x\"\n";
    t.file(USER, text);
    let proposals = WrongType.fixes(&context(&t)).unwrap();
    let shown: Vec<String> = proposals
        .iter()
        .map(|p| crate::shown::finding(&p.finding))
        .collect();
    assert_eq!(
        shown,
        [format!(
            "Warning `wm.binding.ws_next` names a key, but its value `\"x\"` keeps the quotes: the window manager takes `\"x\"` for the name of the key, which names no key, so sway rejects the line that binds it and i3 cannot press the key\n  at {USER}:1 wm.binding.ws_next: \"x\"\n  fix Guided: Remove the quotes, so that the key is `x`."
        )]
    );
    assert_eq!(proposals[0].finding.sessions, [Session::I3, Session::Sway]);
    assert_eq!(
        proposals[0].repair,
        splices(&[(USER, 20..23, b"\"x\"", b"x")])
    );

    // A value continued with a backslash is left to the user, and a key
    // name without quotes, or a quoted value of a key no binding presses,
    // is no key name in quotes.
    t.file(USER, "wm.binding.ws_next: \"\\\nx\"\n");
    let proposals = WrongType.fixes(&context(&t)).unwrap();
    assert_eq!(proposals.len(), 1, "{proposals:#?}");
    assert_eq!(proposals[0].repair, doctor_core::fix::Repair::None);
    assert_eq!(
        proposals[0].finding.fixes[0].summary,
        "Write the value without quotes: `wm.binding.ws_next: x`."
    );
    t.file(
        USER,
        "wm.binding.ws_next: x\nwm.program.lock_i3: \"i3lock\"\n",
    );
    assert!(WrongType.fixes(&context(&t)).unwrap().is_empty());
}

#[test]
fn suggestions_renames_types_workspaces_and_the_look() {
    let t = tree();
    with_readers(&t);
    t.file(
        USER,
        "wm.gap: 1\ngnome.wallpaper: x\nregolith.clamshell.display: eDP-1\nwm.bool.thing: maybe\nwm.mixed: anything\nwm.alt:\nwm.workspace.01.name: web\nwm.workspace.02.name: 2: a;b\nregolith.look.path: \"/usr/share/regolith-look/default\"\n",
    )
    .file(XRESOURCES, "wm*gaps: 1\nwm.gaps: 1\nwm.gaps: 2\n")
    // A look's root defines keys, a name that is no UTF-8 among them.
    .file(
        "/usr/share/regolith-look/default/root",
        b"\xff.key: 1\nwm.look.thing: x\n",
    );
    // Two keys one edit away from `wm.gap`: no single suggestion. (No
    // root configuration here reads the workspace names.)
    let unread = |line: u32, key: &str| {
        format!(
            "Warning nothing installed reads `{key}`, so the setting is ignored\n  at {USER}:{line} {key}\n  fix ReportOnly: Remove the line, or use a key the installed configuration reads (`regolith-doctor keys` lists them)."
        )
    };
    assert_eq!(
        found(&UnknownKey, &t),
        [
            unread(1, "wm.gap"),
            unread(7, "wm.workspace.01.name"),
            unread(8, "wm.workspace.02.name"),
        ]
    );
    let renamed = RenamedKey.fixes(&context(&t)).unwrap();
    assert_eq!(
        renamed
            .iter()
            .map(|p| crate::shown::finding(&p.finding))
            .collect::<Vec<_>>(),
        [
            format!(
                "Warning `gnome.wallpaper` was renamed to `regolith.wallpaper.file` in Regolith 2.0; the old name is ignored\n  at {USER}:2 gnome.wallpaper\n  fix Auto: Rename the key to `regolith.wallpaper.file`."
            ),
            format!(
                "Warning `regolith.clamshell.display` was renamed to `wm.clamshell.display` in 2023-11; the old name is ignored\n  at {USER}:3 regolith.clamshell.display\n  fix Auto: Rename the key to `wm.clamshell.display`."
            ),
        ]
    );
    assert_eq!(
        renamed[1].repair,
        splices(&[(
            USER,
            29..55,
            b"regolith.clamshell.display",
            b"wm.clamshell.display"
        )])
    );
    // A key read with two types gets no type.
    assert_eq!(
        found(&WrongType, &t),
        [
            format!(
                "Warning `wm.alt` is set to an empty value: i3 uses it empty, so each line that reads it gets no value there (a directive left without its argument is a configuration error that brings up i3's error bar), while sway falls back to the default `Mod1`\n  at {USER}:6 wm.alt\n  fix Guided: Remove the line, so that i3 uses the default `Mod1` as sway does; or give the key a value."
            ),
            format!(
                "Warning `wm.bool.thing` expects one of yes, no, true, false, on, off, not `maybe`\n  at {USER}:4 wm.bool.thing: maybe\n  fix ReportOnly: Set `wm.bool.thing` to one of yes, no, true, false, on, off."
            ),
        ]
    );
    // Seen live (elyoni): XRES-001 says nothing reads the two names, so
    // they name no workspace, and XRES-007 has nothing to say about them.
    assert!(found(&WorkspaceName, &t).is_empty());
    // Once the configuration reads them, they are workspace names to judge,
    // and no longer unread.
    for root in ["/etc/regolith/i3/config", "/etc/regolith/sway/config"] {
        let old = std::fs::read_to_string(t.path(root)).unwrap();
        t.file(
            root,
            format!(
                "{old}set_from_resource $ws1 wm.workspace.01.name 1\nset_from_resource $ws2 wm.workspace.02.name 2\n"
            ),
        );
    }
    assert_eq!(found(&UnknownKey, &t), [unread(1, "wm.gap")]);
    let workspaces = WorkspaceName.fixes(&context(&t)).unwrap();
    assert_eq!(
        workspaces
            .iter()
            .map(|p| crate::shown::finding(&p.finding))
            .collect::<Vec<_>>(),
        [
            format!(
                "Warning workspace 1's name `web` does not start with its number 1, so the keys that switch to workspace 1 miss it\n  at {USER}:7 wm.workspace.01.name: web\n  fix Guided: Start the name with `1:`."
            ),
            format!(
                "Warning workspace 2's name `2: a;b` contains `;` or `,`, which end the window manager commands the name is used in\n  at {USER}:8 wm.workspace.02.name: 2: a;b\n  fix ReportOnly: Remove the `;` and `,` from the name."
            ),
        ]
    );
    assert_eq!(
        workspaces[0].repair,
        splices(&[(USER, 133..133, b"", b"1:")])
    );
    assert_eq!(
        found(&LookProblem, &t),
        [format!(
            "Warning only i3 can read `regolith.look.path` (a quoted value or a pattern), so sway loads the default look instead\n  at {USER}:9 regolith.look.path: \"/usr/share/regolith-look/default\"\n  fix ReportOnly: Write the setting as `regolith.look.path: /usr/share/regolith-look/default` without quotes, or use `regolith-look set <name>`."
        )]
    );
    // In ~/.Xresources: a pattern is no Regolith key, and a key set again
    // on a later line of the same file is reported once, at that line.
    assert_eq!(
        found(&XresourcesKeys, &t),
        [format!(
            "Info `wm.gaps` is set in ~/.Xresources, which loads first and is easy to forget\n  at {XRESOURCES}:3 wm.gaps\n  fix ReportOnly: Move the line to ~/.config/regolith3/Xresources, which is where Regolith settings belong."
        )]
    );
}

#[test]
fn a_rename_into_two_keys_keeps_crlf_and_an_empty_look_folder() {
    let t = tree();
    t.file(USER, "wm.program.lock: x\r\n")
        .dir("/usr/share/regolith-look");
    let renamed = RenamedKey.fixes(&context(&t)).unwrap();
    assert_eq!(
        renamed[0].repair,
        splices(&[(
            USER,
            0..18,
            b"wm.program.lock: x",
            b"wm.program.lock_i3: x\r\nwm.program.lock_sway: x"
        )])
    );
    assert_eq!(
        found(&LookProblem, &t),
        [
            "Error no look is installed: /usr/share/regolith-look holds no look folder\n  at /usr/share/regolith-look\n  fix ReportOnly: Install a look, for example `sudo apt install regolith-look-default`, then run `regolith-look set default`."
        ]
    );
}

#[test]
fn look_settings_that_load_another_look_or_none() {
    let cases = [
        (
            "relative/look",
            "Warning `regolith.look.path` is `relative/look`, which is not an absolute path to a folder, so the default look loads instead",
            "Choose an installed look with `regolith-look set <name>`.",
        ),
        (
            "/usr/share/regolith-look/missing",
            "Warning `regolith.look.path` names /usr/share/regolith-look/missing, which is not an existing folder, so the default look loads instead",
            "Install the look with `sudo apt install regolith-look-missing`, or choose an installed one with `regolith-look set <name>`.",
        ),
        (
            "/usr/share/regolith-look/empty",
            "Warning `regolith.look.path` names /usr/share/regolith-look/empty, a folder without a readable `root` file, so the default look loads instead",
            "Install the look with `sudo apt install regolith-look-empty`, or choose an installed one with `regolith-look set <name>`.",
        ),
    ];
    for (path, message, fix) in cases {
        let t = tree();
        t.dir("/usr/share/regolith-look/empty")
            .file(
                "/usr/share/regolith-look/default/root",
                "wm.workspace.03.name: three\n",
            )
            .file(USER, format!("regolith.look.path: {path}\n"));
        // One finding for both sessions.
        assert_eq!(
            found(&LookProblem, &t),
            [format!(
                "{message}\n  at {USER}:1 regolith.look.path: {path}\n  fix ReportOnly: {fix}"
            )],
            "{path}"
        );
    }
    // A workspace name a look sets is corrected in the user's file.
    let t = tree();
    t.file(
        "/usr/share/regolith-look/default/root",
        "wm.workspace.03.name: three\n",
    );
    assert_eq!(
        crate::shown::proposals(&WorkspaceName.fixes(&context(&t)).unwrap()),
        [
            "Warning workspace 3's name `three` does not start with its number 3, so the keys that switch to workspace 3 miss it\n  at /usr/share/regolith-look/default/root:1 wm.workspace.03.name: three\n  fix ReportOnly: Set `wm.workspace.03.name` in ~/.config/regolith3/Xresources to a name that starts with `3:`.\n  repair None"
        ]
    );
}

#[test]
fn renames_into_unread_keys_empty_values_and_other_keys() {
    let t = tree();
    with_readers(&t);
    let old = std::fs::read_to_string(t.path("/etc/regolith/i3/config")).unwrap();
    t.file(
        "/etc/regolith/i3/config",
        format!("{old}set_from_resource $z2 wm.gapz 2\nset_from_resource $ws4 wm.workspace.04.name 4\n"),
    )
    .file(
        USER,
        "i3-wm.nonexistent: 1\nwm.nodefault:\nwm.workspace.04.name:\n#define F \"~/x\"\n#include F\n",
    )
    .file(XRESOURCES, "xterm.background: black\n");
    // `wm.nonexistent` is read by nothing: no rename to report. The empty
    // workspace name, which i3 reads, is XRES-005's too.
    assert!(found(&RenamedKey, &t).is_empty());
    let wrong = found(&WrongType, &t);
    assert!(
        wrong.len() == 1 && wrong[0].contains("`wm.workspace.04.name` is set to an empty value"),
        "{wrong:#?}"
    );
    assert!(found(&XresourcesKeys, &t).is_empty());
    assert!(found(&Mangled, &t).is_empty());
    assert_eq!(
        crate::shown::proposals(&WorkspaceName.fixes(&context(&t)).unwrap()),
        [format!(
            "Warning workspace 4's name `` does not start with its number 4, so the keys that switch to workspace 4 miss it\n  at {USER}:3 wm.workspace.04.name: \n  fix Guided: Start the name with `4:`.\n  repair {:?}",
            splices(&[(USER, 56..56, b"", b"4:")])
        )]
    );
    // An include line whose first quote is not the target's: reported,
    // but not edited.
    let t = tree();
    t.file(USER, "#include /*\"*/ \"~/x\"\n");
    assert_eq!(
        crate::shown::proposals(&Mangled.fixes(&context(&t)).unwrap()),
        [format!(
            "Warning the preprocessor does not expand `~` in `#include`, so it looks for a file named `~/x`; a missing include target stops it, and nothing after this line loads\n  at {USER}:1 ~/x\n  fix ReportOnly: Write the home directory instead: `/home/user/x`.\n  repair None"
        )]
    );
    // Without a home, ~/.Xresources is nobody's.
    let cx = Context::new(RootFs::new(t.root()).unwrap());
    assert!(XresourcesKeys.run(&cx).unwrap().is_empty());
}

#[test]
fn without_a_home_only_the_systems_look_is_judged() {
    let t = tree();
    t.file("/usr/share/regolith-look/default/root", "wm.gaps: 4\n");
    let cx = Context::new(RootFs::new(t.root()).unwrap());
    for check in checks() {
        assert!(check.run(&cx).unwrap().is_empty(), "{}", check.info().id);
    }
}

#[test]
fn wallpaper_files_that_do_not_exist() {
    const PICTURE: &str =
        "/usr/share/backgrounds/codioful-formerly-gradienta-G084bO4wGDA-unsplash.jpg";
    let t = tree();
    t.file(
        "/usr/share/regolith-look/default/root",
        "regolith.wallpaper.file: /usr/share/backgrounds/regolith-default.png\n",
    )
    .file(
        USER,
        format!(
            "regolith.wallpaper.file: {PICTURE}\n\
             regolith.lockscreen.wallpaper.file: {PICTURE}\n\
             !regolith.wallpaper.file: /usr/share/desktop-base/futureprototype-theme/wallpaper/gnome-background.xml\n"
        ),
    );
    // Seen live: both sessions log that the path is invalid. The look's
    // own wallpaper, outside the home, is not the user's to fix.
    let fix = "fix ReportOnly: Correct the path in ~/.config/regolith3/Xresources to a picture that exists, or remove the line.";
    assert_eq!(
        found(&LookProblem, &t),
        [
            format!(
                "Warning `regolith.wallpaper.file` names {PICTURE}, where nothing exists, so the session cannot show the wallpaper: it logs that the path is invalid\n  at {USER}:1 regolith.wallpaper.file: {PICTURE}\n  {fix}"
            ),
            format!(
                "Warning `regolith.lockscreen.wallpaper.file` names {PICTURE}, where nothing exists, so the session cannot show the lock screen picture: it logs that the path is invalid\n  at {USER}:2 regolith.lockscreen.wallpaper.file: {PICTURE}\n  {fix}"
            ),
        ]
    );
    let sessions: Vec<Vec<Session>> = LookProblem
        .run(&context(&t))
        .unwrap()
        .into_iter()
        .map(|f| f.sessions)
        .collect();
    assert_eq!(sessions, [SESSIONS, SESSIONS]);

    // The picture exists: nothing to say.
    t.file(PICTURE, "jpeg");
    assert!(found(&LookProblem, &t).is_empty());

    // `~` stands for the home, as the session's loader expands it.
    t.file(USER, "regolith.wallpaper.file: ~/Pictures/wall.png\n");
    assert_eq!(
        found(&LookProblem, &t),
        [format!(
            "Warning `regolith.wallpaper.file` names ~/Pictures/wall.png (/home/user/Pictures/wall.png), where nothing exists, so the session cannot show the wallpaper: it logs that the path is invalid\n  at {USER}:1 regolith.wallpaper.file: ~/Pictures/wall.png\n  {fix}"
        )]
    );
    t.file("/home/user/Pictures/wall.png", "png");
    assert!(found(&LookProblem, &t).is_empty());

    // A folder of pictures, a relative path (it depends on where the
    // session starts) and an empty value are not judged.
    for value in ["~/Pictures", "Pictures/missing.png", ""] {
        t.file(USER, format!("regolith.wallpaper.file: {value}\n"));
        assert!(found(&LookProblem, &t).is_empty(), "{value}");
    }
}

#[test]
fn a_wallpaper_path_that_starts_with_a_variable() {
    // Seen live in sway: `regolith.wallpaper.file: $HOME/...` and
    // "regolith-set-swaybg: regolith.wallpaper.file: no such file:
    // '$HOME/...'". The loaders expand only a leading `~`, so the value is
    // a path relative to the home, where the session starts, and `$HOME`
    // is a folder of that name there.
    let t = tree();
    t.file("/usr/share/regolith-look/default/root", "")
        .file(USER, "regolith.wallpaper.file: $HOME/Pictures/wall.png\n");
    // Nothing at ~/Pictures/wall.png either: the advice only.
    let report = format!(
        "Warning `regolith.wallpaper.file` names $HOME/Pictures/wall.png, but the session expands no variable there (only a leading `~`), so it looks for /home/user/$HOME/Pictures/wall.png, where nothing exists, and cannot show the wallpaper: it logs that the path is invalid\n  at {USER}:1 regolith.wallpaper.file: $HOME/Pictures/wall.png\n  fix ReportOnly: Write the path as `~/Pictures/wall.png` in ~/.config/regolith3/Xresources, which the session expands, or remove the line."
    );
    assert_eq!(found(&LookProblem, &t), [report]);
    let fixes = LookProblem.fixes(&context(&t)).unwrap();
    assert_eq!(fixes[0].repair, doctor_core::fix::Repair::None);
    // With the picture at ~/Pictures/wall.png, `~` for the variable.
    t.file("/home/user/Pictures/wall.png", "png");
    assert_eq!(
        found(&LookProblem, &t),
        [format!(
            "Warning `regolith.wallpaper.file` names $HOME/Pictures/wall.png, but the session expands no variable there (only a leading `~`), so it looks for /home/user/$HOME/Pictures/wall.png, where nothing exists, and cannot show the wallpaper: it logs that the path is invalid\n  at {USER}:1 regolith.wallpaper.file: $HOME/Pictures/wall.png\n  fix Guided: Write the path as `~/Pictures/wall.png`, which the session expands to /home/user/Pictures/wall.png, where the picture is."
        )]
    );
    let fixes = LookProblem.fixes(&context(&t)).unwrap();
    assert_eq!(fixes[0].finding.sessions, SESSIONS);
    assert_eq!(fixes[0].repair, splices(&[(USER, 25..30, b"$HOME", b"~")]));
    // `${HOME}` the same way, after other lines.
    t.file(
        USER,
        "! pictures\nregolith.lockscreen.wallpaper.file:  ${HOME}/Pictures/wall.png\n",
    );
    assert_eq!(
        found(&LookProblem, &t),
        [format!(
            "Warning `regolith.lockscreen.wallpaper.file` names ${{HOME}}/Pictures/wall.png, but the session expands no variable there (only a leading `~`), so it looks for /home/user/${{HOME}}/Pictures/wall.png, where nothing exists, and cannot show the lock screen picture: it logs that the path is invalid\n  at {USER}:2 regolith.lockscreen.wallpaper.file: ${{HOME}}/Pictures/wall.png\n  fix Guided: Write the path as `~/Pictures/wall.png`, which the session expands to /home/user/Pictures/wall.png, where the picture is."
        )]
    );
    let fixes = LookProblem.fixes(&context(&t)).unwrap();
    assert_eq!(
        fixes[0].repair,
        splices(&[(USER, 48..55, b"${HOME}", b"~")])
    );
    // A value that is the home alone names no picture: the advice only.
    t.file(USER, "regolith.wallpaper.file: $HOME/\n");
    let fixes = LookProblem.fixes(&context(&t)).unwrap();
    assert_eq!(fixes.len(), 1);
    assert_eq!(fixes[0].finding.fixes[0].class, FixClass::ReportOnly);
    assert_eq!(fixes[0].repair, doctor_core::fix::Repair::None);
    // Another variable gets no `~` advice and no repair, even when the
    // picture is in the home.
    t.file(USER, "regolith.wallpaper.file: $PICTURES/wall.png\n")
        .file("/home/user/wall.png", "png");
    assert_eq!(
        found(&LookProblem, &t),
        [format!(
            "Warning `regolith.wallpaper.file` names $PICTURES/wall.png, but the session expands no variable there (only a leading `~`), so it looks for /home/user/$PICTURES/wall.png, where nothing exists, and cannot show the wallpaper: it logs that the path is invalid\n  at {USER}:1 regolith.wallpaper.file: $PICTURES/wall.png\n  fix ReportOnly: Write the full path in ~/.config/regolith3/Xresources instead of the variable, or remove the line."
        )]
    );
    // A folder of that name in the home is what the session reads.
    t.file("/home/user/$PICTURES/wall.png", "png");
    assert!(found(&LookProblem, &t).is_empty());
}

#[test]
fn a_home_variable_only_one_session_reads_gets_no_repair() {
    // i3 reads the value as `xrescat` prints it, without the quotes, and
    // sway exactly as stored: the quoted value starts with `"` for sway,
    // which it does not judge, and the line does not start with `$HOME`.
    let t = tree();
    t.file("/usr/share/regolith-look/default/root", "")
        .file(
            USER,
            "regolith.wallpaper.file: \"$HOME/Pictures/wall.png\"\n",
        )
        .file("/home/user/Pictures/wall.png", "png");
    let fixes = LookProblem.fixes(&context(&t)).unwrap();
    assert_eq!(fixes.len(), 1, "{:?}", found(&LookProblem, &t));
    assert_eq!(fixes[0].finding.sessions, [Session::I3]);
    assert_eq!(fixes[0].finding.fixes[0].class, FixClass::ReportOnly);
    assert_eq!(fixes[0].repair, doctor_core::fix::Repair::None);
}

#[test]
fn file_settings_that_point_into_another_home() {
    const OTHER: &str = "/home/someone";
    let t = tree();
    t.file(
        "/usr/share/regolith-look/default/root",
        "ilia.stylesheet: /usr/share/regolith-look/default/ilia.css\n",
    )
    .file(
        USER,
        format!(
            "ilia.stylesheet: {OTHER}/.config/regolith3/ilia.css\n\
             regolith.look.loader: {OTHER}/.config/regolith3/loader.sh\n\
             regolith.compositor.picom.config: {OTHER}/.config/picom/config\n\
             regolith.compositor.compton.config: {OTHER}/.config/compton/config\n\
             rofi.theme: {OTHER}/.config/rofi/theme.rasi\n"
        ),
    );
    // Seen live with copied dotfiles: the stylesheet sits in the home of
    // the user the files came from. Each key counts for the sessions that
    // read it; rofi.theme for none, as no configuration reads it.
    let fix = "fix ReportOnly: Replace the path in ~/.config/regolith3/Xresources with one in your home, or remove the line.";
    let warning = |key: &str, path: &str, line: u32, effect: &str| {
        format!(
            "Warning `{key}` names {OTHER}/{path}, inside another user's home ({OTHER}), where nothing exists for this user, so {effect}\n  at {USER}:{line} {key}: {OTHER}/{path}\n  {fix}"
        )
    };
    let stylesheet = warning(
        "ilia.stylesheet",
        ".config/regolith3/ilia.css",
        1,
        "ilia, the launcher, cannot load that stylesheet",
    );
    let picom = warning(
        "regolith.compositor.picom.config",
        ".config/picom/config",
        3,
        "picom cannot read that configuration",
    );
    let compton = warning(
        "regolith.compositor.compton.config",
        ".config/compton/config",
        4,
        "compton cannot read that configuration",
    );
    let loader = warning(
        "regolith.look.loader",
        ".config/regolith3/loader.sh",
        2,
        "the session and `regolith-look` cannot run that look loader",
    );
    assert_eq!(
        found(&LookProblem, &t),
        [stylesheet.clone(), picom, compton, loader.clone()]
    );
    let sessions = |t: &TempTree| -> Vec<Vec<Session>> {
        LookProblem
            .run(&context(t))
            .unwrap()
            .into_iter()
            .map(|f| f.sessions)
            .collect()
    };
    assert_eq!(
        sessions(&t),
        [
            SESSIONS.to_vec(),
            vec![Session::I3],
            vec![Session::I3],
            SESSIONS.to_vec()
        ]
    );

    // Without a home there is no other home either.
    let mut homeless = context(&t);
    homeless.home = None;
    assert!(LookProblem.run(&homeless).unwrap().is_empty());

    // An i3 configuration that reads rofi.theme: i3 only. The compositors
    // read their own file in the home first, when it exists.
    t.file(
        "/etc/regolith/i3/config",
        "set_from_resource $rofiTheme rofi.theme /usr/share/regolith-look/minimal/rofi.rasi\n",
    )
    .file("/home/user/.config/regolith3/picom/config", "")
    .file("/home/user/.config/regolith3/compton/config", "");
    let rofi = warning(
        "rofi.theme",
        ".config/rofi/theme.rasi",
        5,
        "rofi cannot load that theme",
    );
    assert_eq!(found(&LookProblem, &t), [stylesheet, rofi, loader]);
    assert_eq!(
        sessions(&t),
        [SESSIONS.to_vec(), vec![Session::I3], SESSIONS.to_vec()]
    );

    // Something exists at the path: it resolves.
    t.file(&format!("{OTHER}/.config/rofi/theme.rasi"), "");
    assert_eq!(found(&LookProblem, &t).len(), 2);

    // Paths in this home, `~` paths, relative paths, missing system paths,
    // and a bare home folder are not this case.
    for value in [
        "/home/user/missing.css",
        "~/missing.css",
        "missing.css",
        "/usr/share/missing.css",
        OTHER,
        "",
    ] {
        t.file(USER, format!("ilia.stylesheet: {value}\n"));
        assert!(found(&LookProblem, &t).is_empty(), "{value}");
    }

    // A value a look sets outside the home is not the user's to fix.
    t.file(USER, "").file(
        "/usr/share/regolith-look/default/root",
        format!("ilia.stylesheet: {OTHER}/ilia.css\n"),
    );
    assert!(found(&LookProblem, &t).is_empty());
}
