//! Build-dependent behavior of the directives in the user's sway configuration.

use std::collections::{HashMap, HashSet};

use doctor_core::fix::Proposal;
use doctor_core::wm::bind::{BindKind, is_numbered_button};
use doctor_core::wm::commands::sway::clicked_window_command;
use doctor_core::wm::lines::{first_word, split_arg_ranges, strip_quotes};
use doctor_core::wm::{Binding, Config, Statement};
use doctor_core::{CheckId, Context, Evidence, Finding, FixClass, Session, Severity};

use super::SwayCapability::{
    ClickedWindow as Clicked, DragStyles, Mirror, NumLock, Primary, Split,
};
use super::commands::evidence;
use super::{
    ClickedWindow, DragOff, Facts, NeedsSwayPatch, NumLockBindings, SWAY, SwayBuild,
    SwayCapability, is_home,
};

/// A judged home line, with the actual variable uses from the configuration.
fn binding_lines(config: &Config) -> impl Iterator<Item = (&Binding, &Statement)> {
    let statements: HashMap<_, _> = config
        .statements
        .iter()
        .map(|s| ((s.file, s.line), s))
        .collect();
    config.bindings.iter().filter_map(move |binding| {
        is_home(config, &config.files[binding.file])
            .then(|| statements.get(&(binding.file, binding.line)))
            .flatten()
            .map(|&statement| (binding, statement))
    })
}

fn directives(config: &Config) -> impl Iterator<Item = &Statement> {
    config
        .statements
        .iter()
        .filter(|s| !s.in_block && !s.opens && is_home(config, &config.files[s.file]))
}

fn report(
    id: CheckId,
    kind: &str,
    message: impl Into<String>,
    config: &Config,
    statement: &Statement,
    marker: Evidence,
    refusal: Option<&str>,
) -> Finding {
    let severity = if refusal.is_some() {
        Severity::Error
    } else {
        Severity::Warning
    };
    let mut finding = Finding::new(id, severity, message)
        .with_sessions(SWAY)
        .with_evidence(Evidence::default().with_note(kind));
    finding.evidence.extend(evidence(
        config,
        statement.file,
        statement.line,
        &statement.uses,
        true,
    ));
    finding.evidence.push(marker);
    if let Some(refusal) = refusal {
        finding
            .evidence
            .push(Evidence::default().with_note(refusal));
    }
    finding
}

pub(super) fn clicked_window(cx: &Context, facts: &Facts) -> Vec<Proposal> {
    let Some(config) = facts.config(Session::Sway) else {
        return Vec::new();
    };
    let Some(marker) = SwayBuild::read(&cx.fs).marker(Clicked).absence() else {
        return Vec::new();
    };
    let mut seen = HashSet::new();
    binding_lines(config)
        .filter(|(b, _)| b.kind == BindKind::Bindsym && is_numbered_button(&b.key))
        .filter_map(|(b, s)| Some((b, s, clicked_window_command(&b.command)?)))
        .filter(|(b, _, _)| seen.insert(&b.origin))
        .map(|(_, statement, name)| Proposal::manual(report(
            ClickedWindow::ID,
            "clicked-window",
            format!("This sway build runs `{name}` on the clicked window in a later command list; i3 uses the focused window there"),
            config,
            statement,
            marker.clone(),
            None,
        )))
        .collect()
}

#[derive(Debug, PartialEq, Eq)]
enum NumLockKind {
    NeverFires,
    BothStates,
}

fn num_lock_kind(binding: &Binding) -> Option<NumLockKind> {
    if !binding.identity.is_sway_keyboard() {
        return None;
    }
    if binding.modifiers.iter().any(|modifier| modifier == "Mod2") {
        return Some(NumLockKind::NeverFires);
    }
    let keypad = match binding.kind {
        BindKind::Bindsym => matches!(
            binding.key.as_str(),
            "KP_Home"
                | "KP_Up"
                | "KP_Prior"
                | "KP_Page_Up"
                | "KP_Left"
                | "KP_Begin"
                | "KP_Right"
                | "KP_End"
                | "KP_Down"
                | "KP_Next"
                | "KP_Page_Down"
                | "KP_Insert"
                | "KP_Delete"
        ),
        BindKind::Bindcode => matches!(binding.key.parse::<u32>(), Ok(79..=81 | 83..=85 | 87..=91)),
        BindKind::Bindswitch => false,
    };
    keypad.then_some(NumLockKind::BothStates)
}

pub(super) fn num_lock_bindings(cx: &Context, facts: &Facts) -> Vec<Proposal> {
    let Some(config) = facts.config(Session::Sway) else {
        return Vec::new();
    };
    let Some(marker) = SwayBuild::read(&cx.fs).marker(NumLock).absence() else {
        return Vec::new();
    };
    let candidates: Vec<_> = binding_lines(config)
        .filter_map(|(b, s)| Some((b, s, num_lock_kind(b)?)))
        .collect();
    if candidates.is_empty() {
        return Vec::new();
    }
    let mut seen = crate::keyboard::reported_bindings(cx, Session::Sway).unwrap_or_default();
    candidates.into_iter()
        .filter(|(b, _, _)| seen.insert(b.origin.clone()))
        .map(|(binding, statement, kind)| {
            let (kind, reason) = match kind {
                NumLockKind::NeverFires => (
                    "never-fires",
                    "does not fire because this sway build does not read locked Num Lock as Mod2",
                ),
                NumLockKind::BothStates => (
                    "both-states",
                    "fires with Num Lock on or off on this sway build; i3 fires it only with Num Lock off",
                ),
            };
            Proposal::manual(report(
                NumLockBindings::ID,
                kind,
                format!("`{}` {reason}", super::combo(binding)),
                config,
                statement,
                marker.clone(),
                None,
            ))
        })
        .collect()
}

fn drag_off_style(arguments: &[&str]) -> Option<String> {
    let [style] = arguments else {
        return None;
    };
    let style = style.to_ascii_lowercase();
    matches!(style.as_str(), "modifier" | "titlebar" | "swap_modifier").then_some(style)
}

pub(super) fn drag_off(cx: &Context, facts: &Facts) -> Vec<Proposal> {
    let Some(config) = facts.config(Session::Sway) else {
        return Vec::new();
    };
    let Some(marker) = SwayBuild::read(&cx.fs).marker(DragStyles).absence() else {
        return Vec::new();
    };
    let mut seen = HashSet::new();
    directives(config)
        .filter(|s| s.keyword == "tiling_drag")
        .filter_map(|s| Some((s, drag_off_style(&arguments(s))?)))
        .filter(|(s, _)| seen.insert(config.origin(s.file, s.line)))
        .map(|(s, style)| {
            Proposal::manual(report(
                DragOff::ID,
                "off",
                format!("This sway build reads `tiling_drag {style}` as off"),
                config,
                s,
                marker.clone(),
                None,
            ).with_fix(
                FixClass::ReportOnly,
                "Write `tiling_drag enable` in a sway-only partial and keep the i3 drag style in an i3-only partial.",
            ))
        })
        .collect()
}

/// The words of a statement after its keyword, as sway splits them, quotes
/// undone.
pub(crate) fn arguments(statement: &Statement) -> Vec<&str> {
    let text = first_word(&statement.text).1;
    split_arg_ranges(text)
        .into_iter()
        .map(|arg| strip_quotes(&text[arg]))
        .collect()
}

fn refusal(keyword: &str, arguments: &[&str]) -> Option<(SwayCapability, &'static str)> {
    match (keyword, arguments) {
        // Any output, `*` included, and `split off` too: a build without
        // the subcommand rejects the word itself.
        ("output", [_, rest @ ..]) if crate::display::layouts::split_index(rest).is_some() => {
            Some((Split, "Invalid output subcommand: split."))
        }
        ("tiling_drag", [first, second])
            if (first.eq_ignore_ascii_case("modifier")
                && second.eq_ignore_ascii_case("titlebar"))
                || (first.eq_ignore_ascii_case("titlebar")
                    && second.eq_ignore_ascii_case("modifier"))
                || (first.eq_ignore_ascii_case("swap_modifier") && !second.is_empty()) =>
        {
            Some((
                DragStyles,
                "Invalid tiling_drag command (expected 1 argument, got 2)",
            ))
        }
        ("output", [name, _, _])
            if name.is_empty()
                || name.eq_ignore_ascii_case("primary")
                || name.eq_ignore_ascii_case("nonprimary") =>
        {
            None
        }
        ("output", [name, action, value])
            if action.eq_ignore_ascii_case("primary")
                && (value.eq_ignore_ascii_case("off")
                    || (*name != "*" && value.eq_ignore_ascii_case("on"))) =>
        {
            Some((Primary, "Invalid output subcommand: primary."))
        }
        ("output", [name, action, value])
            if *name != "*"
                && action.eq_ignore_ascii_case("mirror")
                && (value.eq_ignore_ascii_case("off")
                    || (!value.is_empty() && *value != "*" && value != name)) =>
        {
            Some((Mirror, "Invalid output subcommand: mirror."))
        }
        _ => None,
    }
}

pub(super) fn needs_patch(cx: &Context, facts: &Facts) -> Vec<Proposal> {
    let Some(config) = facts.config(Session::Sway) else {
        return Vec::new();
    };
    let build = SwayBuild::read(&cx.fs);
    let drag = build.marker(DragStyles).absence();
    let primary = build.marker(Primary).absence();
    let mirror = build.marker(Mirror).absence();
    let split = build.marker(Split).absence();
    let mut seen = HashSet::new();
    directives(config)
        .filter(|s| matches!(s.keyword.as_str(), "tiling_drag" | "output"))
        .filter_map(|s| {
            let (capability, refusal) = refusal(&s.keyword, &arguments(s))?;
            let marker = match capability {
                DragStyles => &drag,
                Primary => &primary,
                Mirror => &mirror,
                Split => &split,
                _ => return None,
            };
            let why = match capability {
                Split => ": the `split` output subcommand comes only with sway-regolith's patch 50",
                _ => "",
            };
            Some((s, marker.clone()?, refusal, why))
        })
        .filter(|(s, _, _, _)| seen.insert(config.origin(s.file, s.line)))
        .map(|(s, marker, refusal, why)| {
            Proposal::manual(report(
                NeedsSwayPatch::ID,
                "needs-patch",
                format!(
                    "This sway build rejects `{}` while loading the configuration{why}",
                    s.text
                ),
                config,
                s,
                marker,
                Some(refusal),
            ))
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::wm::{Marker, SWAY_BINARY, SWAY_MANUAL, SWAY_MARKERS};
    use doctor_core::archive::crc32;
    use doctor_core::testutil::TempTree;
    use doctor_core::wm::bind;
    use doctor_core::{Check, RootFs};

    fn gzip(data: &[u8]) -> Vec<u8> {
        let length = u16::try_from(data.len()).unwrap();
        let mut bytes = vec![0x1f, 0x8b, 8, 0, 0, 0, 0, 0, 0, 255, 1];
        bytes.extend(length.to_le_bytes());
        bytes.extend((!length).to_le_bytes());
        bytes.extend(data);
        bytes.extend(crc32(data).to_le_bytes());
        bytes.extend(u32::from(length).to_le_bytes());
        bytes
    }

    #[test]
    fn markers_are_independent_and_the_manual_is_optional() {
        let marker_kinds = [
            SwayCapability::NoneOff,
            DragStyles,
            NumLock,
            Primary,
            Mirror,
            Clicked,
            Split,
        ];
        let tree = TempTree::new();
        let fs = RootFs::new(tree.root()).unwrap();
        for capability in marker_kinds {
            assert_eq!(SwayBuild::read(&fs).marker(capability), Marker::NoBinary);
        }
        tree.file(SWAY_BINARY, "plain");
        assert_eq!(SwayBuild::read(&fs).marker(Clicked), Marker::Unknown);
        tree.file(SWAY_MANUAL, "damaged manual");
        assert_eq!(SwayBuild::read(&fs).marker(Clicked), Marker::Unknown);
        for present in std::iter::once(None).chain(marker_kinds.map(Some)) {
            tree.file(SWAY_BINARY, "plain")
                .file(SWAY_MANUAL, gzip(b"plain"));
            if let Some(capability) = present {
                let (file, marker) = SWAY_MARKERS[capability as usize];
                if file == SWAY_BINARY {
                    tree.file(file, marker);
                } else {
                    tree.file(file, gzip(marker));
                }
            }
            let build = SwayBuild::read(&fs);
            for capability in marker_kinds {
                let (file, _) = SWAY_MARKERS[capability as usize];
                let expected = if present.is_some_and(|m| m as usize == capability as usize) {
                    Marker::Present
                } else {
                    Marker::Missing(file)
                };
                assert_eq!(build.marker(capability), expected);
            }
        }
        let all: Vec<u8> = SWAY_MARKERS
            .iter()
            .filter(|(file, _)| *file == SWAY_BINARY)
            .flat_map(|(_, marker)| *marker)
            .copied()
            .collect();
        tree.file(SWAY_BINARY, all)
            .file(SWAY_MANUAL, gzip(SWAY_MARKERS[5].1));
        let build = SwayBuild::read(&fs);
        for capability in marker_kinds {
            assert_eq!(build.marker(capability), Marker::Present);
        }
    }

    fn binding(line: &str) -> Binding {
        let parsed = bind::parse_sway(&doctor_core::wm::lines::split_args(line)).unwrap();
        Binding {
            mode: "default".into(),
            kind: parsed.kind,
            flags: parsed.flags,
            modifiers: parsed.modifiers,
            key: parsed.key,
            command: parsed.command,
            origin: doctor_core::wm::Origin {
                path: "/config".into(),
                line: 1,
            },
            same_as: None,
            file: 0,
            line: 0,
            identity: parsed.identity,
            uses: Vec::new(),
        }
    }

    #[test]
    fn num_lock_distinguishes_keyboard_binding_kinds() {
        use NumLockKind::{BothStates, NeverFires};
        for (line, expected) in [
            ("bindsym mod2+F1 nop", Some(NeverFires)),
            ("bindcode Mod2+87 nop", Some(NeverFires)),
            ("bindsym --to-code KP_Home nop", Some(BothStates)),
            ("bindcode 087 nop", Some(BothStates)),
            ("bindsym KP_Page_Down nop", Some(BothStates)),
            ("bindsym KP_1 nop", None),
            ("bindcode 86 nop", None),
            ("bindsym --release Mod2+button4 nop", None),
            ("bindsym Mod2+BTN_LEFT nop", None),
        ] {
            assert_eq!(num_lock_kind(&binding(line)), expected, "{line}");
        }
    }

    #[test]
    fn drag_style_counts_and_refusal_forms() {
        for style in ["Modifier", "titlebar", "Swap_Modifier"] {
            assert_eq!(drag_off_style(&[style]), Some(style.to_ascii_lowercase()));
        }
        for args in [&[][..], &["enable"], &["off"], &["modifier", "titlebar"]] {
            assert_eq!(drag_off_style(args), None);
        }
        for (keyword, args, expected) in [
            (
                "tiling_drag",
                &["modifier", "titlebar"][..],
                Some("Invalid tiling_drag command (expected 1 argument, got 2)"),
            ),
            (
                "tiling_drag",
                &["titlebar", "modifier"],
                Some("Invalid tiling_drag command (expected 1 argument, got 2)"),
            ),
            (
                "tiling_drag",
                &["swap_modifier", "Mod4+Shift"],
                Some("Invalid tiling_drag command (expected 1 argument, got 2)"),
            ),
            ("tiling_drag", &["swap_modifier"], None),
            (
                "output",
                &["eDP-1", "primary", "on"],
                Some("Invalid output subcommand: primary."),
            ),
            (
                "output",
                &["*", "primary", "off"],
                Some("Invalid output subcommand: primary."),
            ),
            ("output", &["*", "primary", "on"], None),
            (
                "output",
                &["HDMI-A-6", "mirror", "off"],
                Some("Invalid output subcommand: mirror."),
            ),
            (
                "output",
                &["HDMI-A-6", "mirror", "eDP-1"],
                Some("Invalid output subcommand: mirror."),
            ),
            ("output", &["*", "mirror", "off"], None),
            ("output", &["eDP-1", "mirror", "*"], None),
        ] {
            assert_eq!(
                refusal(keyword, args).map(|(_, text)| text),
                expected,
                "{args:?}"
            );
        }
    }

    #[test]
    fn reserved_output_names_and_self_mirroring() {
        for name in ["primary", "PRIMARY", "nonprimary", "NonPrimary"] {
            assert!(refusal("output", &[name, "primary", "off"]).is_none());
            assert!(refusal("output", &[name, "mirror", "eDP-1"]).is_none());
        }
        assert!(refusal("output", &["eDP-1", "mirror", "eDP-1"]).is_none());
        for args in [["eDP-1", "mirror", "EDP-1"], ["OFF", "mirror", "OFF"]] {
            assert_eq!(
                refusal("output", &args).map(|(_, text)| text),
                Some("Invalid output subcommand: mirror.")
            );
        }
    }

    const HOME: &str = "/home/user";
    const ROOT: &str = "/etc/regolith/sway/config";
    const PARTIAL: &str = "/home/user/.config/regolith3/common-wm/config.d/72_local";
    const RESOURCES: &str = "/home/user/.config/regolith3/Xresources";

    fn sway_tree(input: &str) -> TempTree {
        let tree = TempTree::new();
        tree.file(
            "/var/lib/dpkg/status",
            "Package: regolith-session-sway\nStatus: install ok installed\nArchitecture: all\nVersion: 1\n",
        )
        .file(ROOT, "include ~/.config/regolith3/common-wm/config.d/*\n")
        .file(PARTIAL, input);
        tree
    }

    fn context(tree: &TempTree) -> Context {
        let mut cx = Context::new(RootFs::new(tree.root()).unwrap());
        cx.home = Some(HOME.into());
        cx
    }

    fn lines(found: &[Finding]) -> Vec<u32> {
        found
            .iter()
            .map(|f| {
                assert_eq!(f.sessions, SWAY);
                assert_eq!(f.evidence[1].path.as_deref(), Some(PARTIAL));
                f.evidence[1].line.unwrap()
            })
            .collect()
    }

    #[test]
    fn later_mouse_lists_need_both_a_numbered_button_and_an_unscoped_command() {
        let tree = sway_tree(
            "bindsym --whole-window button8 focus parent; nop, fullscreen\n\
             bindsym button9 nop; [app_id=music] nop, fullscreen\n\
             bindsym button6 nop; [app_id=music] fullscreen;   floating toggle\n\
             bindsym BTN_EXTRA focus parent; fullscreen\n\
             bindsym button5 focus parent, fullscreen\n\
             bindsym button4 nop; focus output right, scratchpad move\n",
        );
        tree.file(SWAY_BINARY, b"sway")
            .file(SWAY_MANUAL, gzip(b"Window commands."));
        let findings = ClickedWindow.run(&context(&tree)).unwrap();
        assert_eq!(lines(&findings), [1, 3]);
        for (finding, command) in findings.iter().zip(["fullscreen", "floating"]) {
            assert_eq!(finding.severity, Severity::Warning);
            assert_eq!(finding.evidence[0].note.as_deref(), Some("clicked-window"));
            assert_eq!(finding.evidence[2].path.as_deref(), Some(SWAY_MANUAL));
            assert!(finding.message.contains(command), "{finding:?}");
        }
        tree.file(SWAY_MANUAL, gzip(SWAY_MARKERS[Clicked as usize].1));
        assert!(ClickedWindow.run(&context(&tree)).unwrap().is_empty());
        tree.file(SWAY_MANUAL, b"corrupt gzip");
        assert!(ClickedWindow.run(&context(&tree)).unwrap().is_empty());
        std::fs::remove_file(tree.path(SWAY_MANUAL)).unwrap();
        assert!(ClickedWindow.run(&context(&tree)).unwrap().is_empty());
        tree.link(SWAY_MANUAL, SWAY_MANUAL);
        assert!(ClickedWindow.run(&context(&tree)).unwrap().is_empty());
    }

    #[test]
    fn num_lock_findings_distinguish_never_fires_and_both_states() {
        let tree = sway_tree(
            "bindsym --to-code KP_Up nop\n\
             bindcode 91 nop\n\
             bindsym Mod2+F8 nop\n\
             bindcode Mod2+84 nop\n\
             bindsym KP_4 nop\n\
             bindsym Mod2+BTN_SIDE nop\n\
             bindswitch tablet:on nop\n",
        );
        tree.file(SWAY_BINARY, "sway");
        let findings = NumLockBindings.run(&context(&tree)).unwrap();
        assert_eq!(lines(&findings), [1, 2, 3, 4]);
        for (finding, kind) in
            findings
                .iter()
                .zip(["both-states", "both-states", "never-fires", "never-fires"])
        {
            assert_eq!(finding.severity, Severity::Warning);
            assert_eq!(finding.evidence[0].note.as_deref(), Some(kind));
            assert_eq!(finding.evidence[2].path.as_deref(), Some(SWAY_BINARY));
        }
        tree.file(SWAY_BINARY, SWAY_MARKERS[NumLock as usize].1);
        assert!(NumLockBindings.run(&context(&tree)).unwrap().is_empty());
    }

    #[test]
    fn unsupported_drag_styles_and_rejected_directives_use_independent_markers() {
        let tree = sway_tree(
            "tiling_drag MODIFIER\n\
             tiling_drag titlebar\n\
             tiling_drag swap_modifier\n\
             tiling_drag enable\n\
             tiling_drag disable\n\
             tiling_drag modifier titlebar\n\
             tiling_drag titlebar modifier\n\
             tiling_drag swap_modifier Control+Shift\n\
             output DP-3 primary on\n\
             output DP-4 primary off\n\
             output * primary off\n\
             output * primary on\n\
             output NONPRIMARY primary off\n\
             output 'HDMI-A-4' mirror DP-4\n\
             output HDMI-A-5 mirror off\n\
             output * mirror DP-3\n\
             output HDMI-A-4 mirror *\n\
             output HDMI-A-4 mirror HDMI-A-4\n\
             output HDMI-A-4 mirror hdmi-a-4\n\
             output Primary mirror DP-3\n",
        );
        tree.file(SWAY_BINARY, "sway");
        let drag = DragOff.run(&context(&tree)).unwrap();
        assert_eq!(lines(&drag), [1, 2, 3]);
        for finding in drag {
            assert_eq!(finding.severity, Severity::Warning);
            assert_eq!(finding.evidence[0].note.as_deref(), Some("off"));
            assert_eq!(finding.fixes[0].class, FixClass::ReportOnly);
        }
        let refused = NeedsSwayPatch.run(&context(&tree)).unwrap();
        assert_eq!(lines(&refused), [6, 7, 8, 9, 10, 11, 14, 15, 19]);
        for (finding, refusal) in refused.iter().zip(
            [
                "Invalid tiling_drag command (expected 1 argument, got 2)",
                "Invalid output subcommand: primary.",
                "Invalid output subcommand: mirror.",
            ]
            .into_iter()
            .flat_map(|text| [text; 3]),
        ) {
            assert_eq!(finding.severity, Severity::Error);
            assert_eq!(finding.evidence[0].note.as_deref(), Some("needs-patch"));
            assert_eq!(finding.evidence[3].note.as_deref(), Some(refusal));
        }
        for (capability, expected) in [
            (DragStyles, &[9, 10, 11, 14, 15, 19][..]),
            (Primary, &[6, 7, 8, 14, 15, 19]),
            (Mirror, &[6, 7, 8, 9, 10, 11]),
        ] {
            tree.file(SWAY_BINARY, SWAY_MARKERS[capability as usize].1);
            assert_eq!(
                lines(&NeedsSwayPatch.run(&context(&tree)).unwrap()),
                expected
            );
        }
        tree.file(SWAY_BINARY, SWAY_MARKERS[DragStyles as usize].1);
        assert!(DragOff.run(&context(&tree)).unwrap().is_empty());
    }

    #[test]
    fn absent_or_unreadable_binary_is_evidence_for_each_check() {
        let tree = sway_tree(
            "bindsym button7 focus parent; fullscreen\n\
             bindsym KP_End nop\n\
             tiling_drag titlebar\n\
             output DP-9 primary on\n",
        );
        let build_checks: [&dyn Check; 4] =
            [&ClickedWindow, &NumLockBindings, &DragOff, &NeedsSwayPatch];
        let assert_binary_evidence = || {
            for (check, line) in build_checks.into_iter().zip(1..=4) {
                let found = check.run(&context(&tree)).unwrap();
                assert_eq!(lines(&found), [line]);
                let entry = &found[0].evidence[2];
                assert_eq!(entry.path.as_deref(), Some(SWAY_BINARY));
                assert_eq!(
                    entry.note.as_deref(),
                    Some("/usr/bin/sway is absent or unreadable.")
                );
            }
        };
        assert_binary_evidence();
        tree.link(SWAY_BINARY, SWAY_BINARY);
        assert_binary_evidence();
        for check in build_checks {
            let no_home = Context::new(RootFs::new(tree.root()).unwrap());
            assert!(check.run(&no_home).unwrap().is_empty());
        }
        std::fs::remove_file(tree.path(PARTIAL)).unwrap();
        for check in build_checks {
            assert!(check.run(&context(&tree)).unwrap().is_empty());
        }
        std::fs::remove_file(tree.path(ROOT)).unwrap();
        for check in build_checks {
            assert!(check.run(&context(&tree)).unwrap().is_empty());
        }
    }

    #[test]
    fn drag_evidence_keeps_an_explicit_resource_even_at_its_default() {
        let tree = sway_tree(
            "set_from_resource $gesture wm.drag.gesture titlebar\n\
             set $drag modifier\n\
             tiling_drag $gesture\n\
             tiling_drag $drag\n",
        );
        tree.file(RESOURCES, "wm.drag.gesture: titlebar\n")
            .file(SWAY_BINARY, "sway");
        let cx = context(&tree);
        let found = DragOff.run(&cx).unwrap();
        assert_eq!(lines(&found), [3, 4]);
        let evidence_positions = |items: &[Evidence]| {
            items
                .iter()
                .map(|e| (e.path.clone(), e.line))
                .collect::<Vec<_>>()
        };
        assert_eq!(
            evidence_positions(&found[0].evidence[1..3]),
            [
                (Some(PARTIAL.into()), Some(3)),
                (Some(RESOURCES.into()), Some(1))
            ],
        );
        assert_eq!(
            evidence_positions(&found[1].evidence[1..3]),
            [
                (Some(PARTIAL.into()), Some(4)),
                (Some(PARTIAL.into()), Some(2))
            ],
        );
        let facts = Facts::gather(&cx);
        let config = facts.config(Session::Sway).unwrap();
        let line = directives(config)
            .find(|s| s.keyword == "tiling_drag")
            .unwrap();
        let changed_only = evidence(config, line.file, line.line, &line.uses, false);
        assert_eq!(
            evidence_positions(&changed_only),
            evidence_positions(&found[0].evidence[1..2])
        );
        tree.file(RESOURCES, "wm.drag.gesture: modifier\n");
        let facts = Facts::gather(&cx);
        let config = facts.config(Session::Sway).unwrap();
        let line = directives(config)
            .find(|s| s.keyword == "tiling_drag")
            .unwrap();
        let changed_only = evidence(config, line.file, line.line, &line.uses, false);
        assert_eq!(
            evidence_positions(&changed_only),
            evidence_positions(&found[0].evidence[1..3])
        );
    }

    #[test]
    fn split_lines_need_the_split_marker() {
        let tree = sway_tree(
            "output DP-3 split Tile 100x100+0+0\n\
             output * split\n\
             output DP-4 split off\n\
             output DP-5 mode 1920x1080 split Left 960x1080+0+0 Right 960x1080+960+0\n\
             output DP-6 mode 1920x1080\n\
             output DP-7 mirror DP-8\n",
        );
        let all: Vec<u8> = [Mirror, Split]
            .iter()
            .flat_map(|c| SWAY_MARKERS[*c as usize].1)
            .copied()
            .collect();
        tree.file(SWAY_BINARY, all);
        assert!(NeedsSwayPatch.run(&context(&tree)).unwrap().is_empty());
        tree.file(SWAY_BINARY, SWAY_MARKERS[Mirror as usize].1);
        let refused = NeedsSwayPatch.run(&context(&tree)).unwrap();
        assert_eq!(lines(&refused), [1, 2, 3, 4]);
        for finding in &refused {
            assert_eq!(finding.severity, Severity::Error);
            assert_eq!(finding.evidence[0].note.as_deref(), Some("needs-patch"));
            assert_eq!(
                finding.evidence[2].note.as_deref(),
                Some("The capability marker is missing from /usr/bin/sway.")
            );
            assert_eq!(
                finding.evidence[3].note.as_deref(),
                Some("Invalid output subcommand: split.")
            );
            assert!(finding.message.contains("patch 50"), "{}", finding.message);
        }
        std::fs::remove_file(tree.path(SWAY_BINARY)).unwrap();
        let refused = NeedsSwayPatch.run(&context(&tree)).unwrap();
        assert_eq!(lines(&refused), [1, 2, 3, 4, 6]);
        assert_eq!(
            refused[0].evidence[2].note.as_deref(),
            Some("/usr/bin/sway is absent or unreadable.")
        );
    }
}
