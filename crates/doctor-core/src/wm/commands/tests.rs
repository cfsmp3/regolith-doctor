use super::*;

fn refused(wm: Wm, text: &str) -> bool {
    matches!(judge(wm, text, &[]), Verdict::Refused(_))
}

fn refusal(wm: Wm, text: &str) -> Refusal {
    match judge(wm, text, &[]) {
        Verdict::Refused(r) => r,
        Verdict::Accepted(_) => panic!("{text:?} accepted"),
    }
}

fn codes(wm: Wm, text: &str) -> Vec<String> {
    match judge(wm, text, &[]) {
        Verdict::Accepted(codes) => codes.into_iter().map(|c| c.code).collect(),
        Verdict::Refused(r) => panic!("{text:?} refused: {r:?}"),
    }
}

#[test]
fn every_measured_text_is_judged_as_the_window_managers_judged_it() {
    for &(text, i3, sway) in MEASURED {
        assert_eq!(refused(Wm::I3, text), i3, "i3: {text:?}");
        assert_eq!(refused(Wm::Sway, text), sway, "sway: {text:?}");
    }
}

#[test]
fn i3_names_where_it_stops_or_what_is_unfinished() {
    let r = refusal(Wm::I3, "focus leftt");
    assert_eq!((r.cause, r.at), (Cause::StopsAt("t".to_owned()), 10));
    let r = refusal(Wm::I3, "focus leftt; restart");
    assert_eq!(r.cause, Cause::StopsAt("t".to_owned()));
    assert_eq!(
        refusal(Wm::I3, "nop; split").cause,
        Cause::Unfinished("split".to_owned())
    );
    assert_eq!(
        refusal(Wm::I3, "Mode, nop").cause,
        Cause::Unfinished("Mode".to_owned())
    );
    let r = refusal(Wm::I3, "exec foo, %U");
    assert_eq!((r.cause, r.piece), (Cause::StopsAt("%U".to_owned()), 1));
    assert!(r.codes.is_empty());
}

#[test]
fn i3_stops_at_a_field_code_after_a_quoted_exec_argument() {
    let r = refusal(Wm::I3, r#"exec --no-startup-id "/opt/x" %F %u"#);
    assert_eq!(r.cause, Cause::StopsAt("%F".to_owned()));
    let found: Vec<(&str, std::ops::Range<usize>)> = r
        .codes
        .iter()
        .map(|c| (c.code.as_str(), c.range.clone()))
        .collect();
    assert_eq!(found, [("%F", 30..32), ("%u", 33..35)]);
    // A code inside the quotes reaches the program.
    assert_eq!(codes(Wm::I3, r#"exec "/opt/x %u""#), ["%u"]);
    assert_eq!(codes(Wm::I3, "exec /opt/x %U"), ["%U"]);
    assert!(codes(Wm::I3, "exec 'single quoted' '%U'").is_empty());
    // After a separator the code is a command of its own.
    assert!(refusal(Wm::I3, r#"exec "/opt/x", %U"#).codes.is_empty());
}

#[test]
fn sway_hands_the_shell_its_exec_text() {
    assert_eq!(codes(Wm::Sway, r#"exec "/opt/x" %U"#), ["%U"]);
    assert_eq!(codes(Wm::Sway, r#"exec "/opt/x %u""#), ["%u"]);
    assert_eq!(codes(Wm::Sway, "exec --no-startup-id /opt/x %F"), ["%F"]);
    assert!(codes(Wm::Sway, r#"exec sh -c "x %U""#).is_empty());
    assert_eq!(codes(Wm::Sway, "nop; exec_always a %k"), ["%k"]);
    let found = match judge(Wm::Sway, r#"exec "/opt/x" %U"#, &[]) {
        Verdict::Accepted(c) => c,
        Verdict::Refused(_) => unreachable!(),
    };
    assert_eq!((found[0].range.clone(), found[0].piece), (14..16, 0));
}

#[test]
fn sway_shows_the_refused_piece_and_its_reason() {
    let r = refusal(Wm::Sway, "focus leftt; restart");
    assert_eq!(
        r.cause,
        Cause::Piece {
            text: "focus leftt".to_owned(),
            reason: "Expected 'focus <direction|next|prev|parent|child|mode_toggle|floating|tiling>' or 'focus output <direction|name>'".to_owned(),
        }
    );
    let r = refusal(Wm::Sway, r#"nop; focus left , [class="x"] focus"#);
    assert_eq!(r.piece, 2);
    assert!(matches!(&r.cause, Cause::Piece { text, reason }
        if text == r#"[class="x"] focus"# && reason.contains("Unknown/invalid command")));
    // Criteria open a piece after `;`.
    assert!(!refused(Wm::Sway, r#"focus left; [class="x"] focus"#));
    assert!(refused(Wm::Sway, "include /etc/foo"));
    assert!(!refused(Wm::Sway, "FOCUS LEFT"));
}

#[test]
fn sway_judges_handler_words_but_never_state() {
    for text in [
        "floating toggle",
        "floating maybe",
        "border pixel two",
        "kill extra",
        "scratchpad show",
        "resize grow width 10 px or 10 ppt",
        r#"[con_id="__focused__"] kill"#,
        r#"rename workspace to "x y""#,
        "layout default",
        "move left twenty px",
        "split sideways",
        "workspace number 3",
        "move container to mark m",
        "opacity set 0.5",
        "gaps outer all toggle 4px",
        "swap container with con_id 3",
        "mark --add --toggle x",
        "focus output HDMI-A-1",
        "resize set width 50 ppt height 40 ppt",
        "move absolute position center",
    ] {
        assert!(!refused(Wm::Sway, text), "{text}");
    }
    for text in [
        "reload now",
        "exec --no-startup-id",
        "floating",
        "fullscreen enable global extra",
        "workspace number three",
        "workspace output HDMI-A-1",
        "move --no-auto-back-and-forth scratchpad",
        "move container to workspace number x",
        "swap container to mark m",
        "resize set width ten",
        "gaps inner all set 10 pc",
        "layout toggle tabbed",
        "splitv extra",
        "border thick",
        "opacity half",
        "opacity times 0.5",
        "mark --push x",
        "mark --add",
        "rename workspace 1 to next",
        "rename workspace number x to y",
        "rename workspace 1 2",
        "scratchpad hide",
        "urgent",
        "title_format",
        "focus output",
        "focus sideways",
        "move position 10 ten",
        "move absolute position cursor",
        "[con_id=0] kill",
        "[urgent=soon] focus",
    ] {
        assert!(refused(Wm::Sway, text), "{text}");
    }
}

#[test]
fn a_sway_mode_must_exist() {
    let modes = ["Resize Mode".to_owned()];
    assert!(matches!(
        judge(Wm::Sway, r#"mode "Resize Mode""#, &modes),
        Verdict::Accepted(_)
    ));
    assert!(matches!(
        judge(Wm::Sway, "mode default", &modes),
        Verdict::Accepted(_)
    ));
    assert!(matches!(
        judge(Wm::Sway, "mode launch", &modes),
        Verdict::Refused(_)
    ));
    assert!(matches!(
        judge(Wm::Sway, "mode default extra", &modes),
        Verdict::Refused(_)
    ));
    assert!(matches!(
        judge(Wm::Sway, "mode --pango_markup", &modes),
        Verdict::Accepted(_)
    ));
}

/// Texts measured against i3 4.25.1 (on Xvfb) and sway 1.11 (headless),
/// with whether each refuses them: i3 by its parser, sway by the words.
const MEASURED: &[(&str, bool, bool)] = &[
    (r#"exec "/opt/x" %U"#, true, false),
    (r#"exec --no-startup-id "/opt/x" %F"#, true, false),
    (r#"exec "/opt/x A1""#, false, false),
    ("exec /opt/x %U", false, false),
    (r#"exec "/opt/x" mode default"#, false, false),
    (r#"exec "/opt/x", mode default"#, false, false),
    ("exec_always /opt/x EA", false, false),
    ("exec", true, true),
    ("exec --no-startup-id", true, true),
    ("exec 'single quoted' %U", false, false),
    (r#"exec "unterminated"#, false, false),
    ("nop anything at all; focus left", false, false),
    ("focus leftt", true, true),
    ("Focus Left", false, false),
    ("focus left right", true, false),
    ("focus", false, false),
    ("move container to workspace number 3", false, false),
    ("move to scratchpad", false, false),
    (
        "move container to workspace number 3; workspace number 3",
        false,
        false,
    ),
    ("move left 20 px", false, false),
    ("move left 20", false, false),
    ("move left twenty px", true, false),
    ("move workspace to output left", false, false),
    ("move window to output HDMI-1", false, false),
    ("move up 10 ppt", false, false),
    ("resize grow width 10 px or 10 ppt", false, false),
    ("resize grow width ten px", true, true),
    ("resize grow wide 10 px", true, true),
    ("resize set 640 480", false, false),
    ("resize set width 50 ppt height 50 ppt", false, false),
    ("gaps inner current plus 6", false, false),
    ("gaps inner plus 6", true, true),
    ("gaps inner all set 0", false, false),
    ("gaps inner current set 6 px", false, true),
    ("gaps outer current toggle 6", false, false),
    ("layout toggle tabbed stacking splith splitv", false, false),
    ("layout toggle split", false, false),
    ("layout splitt", true, true),
    ("layout tabbed", false, false),
    (r#"[class="Firefox"] focus"#, false, false),
    ("[class=Firefox] focus", false, false),
    (r#"[clas="x"] focus"#, true, true),
    (r#"[class="x" focus"#, true, true),
    (r#"[con_id="__focused__"] kill"#, false, false),
    (r#"[title="a b"] move to scratchpad"#, false, false),
    ("kill window", false, false),
    ("kill everything", true, false),
    ("split toggle", false, false),
    ("splitt", false, false),
    ("splitv", false, false),
    ("split", true, true),
    ("floating toggle", false, false),
    ("floating maybe", true, false),
    ("fullscreen toggle global", false, false),
    ("fullscreen enable", false, false),
    ("sticky toggle", false, false),
    ("sticky", true, true),
    ("border pixel 2", false, false),
    ("border pixel two", true, false),
    ("border none", false, false),
    ("border toggle", false, false),
    ("mark --add --toggle foo", false, false),
    ("mark", true, true),
    ("unmark", false, false),
    ("scratchpad show", false, false),
    (r#"title_format "%title""#, false, false),
    ("title_window_icon on", false, true),
    (r#"mode "Resize Mode""#, false, true),
    ("mode", true, true),
    ("bar mode toggle", false, false),
    ("bar mode toggle bar-0", false, false),
    ("bar hidden_state show", false, false),
    ("workspace back_and_forth", false, false),
    ("workspace number 1:<span> </span>1", false, false),
    ("workspace next_on_output", false, false),
    (r#"rename workspace to "x y""#, false, false),
    ("rename workspace 1 to 2", false, false),
    ("swap container with mark foo", false, false),
    ("input * xkb_switch_layout next", true, false),
    (
        "input type:touchpad events toggle enabled disabled",
        true,
        false,
    ),
    ("opacity 0.5", true, false),
    ("opacity plus 0.1", true, false),
    ("inhibit_idle fullscreen", true, false),
    ("max_render_time 5", true, false),
    ("allow_tearing yes", true, false),
    ("shortcuts_inhibitor disable", true, false),
    ("urgent enable", true, false),
    ("create_output", true, false),
    ("xkb-switch -n", true, true),
    ("include /etc/foo", true, true),
    ("set $x y", true, false),
    ("output * bg #000000 solid_color", true, false),
    ("seat * hide_cursor 1000", true, false),
    ("debuglog on", false, true),
    ("shmlog 1024", false, true),
    ("open", false, true),
    ("append_layout /tmp/x.json", false, true),
    ("focus mode_toggle", false, false),
    ("focus child", false, false),
    ("focus output left", false, false),
    ("focus tiling", false, false),
    ("nop", false, false),
    ("exec foo;", false, false),
    ("exec foo,", false, false),
    ("exec foo, %U", true, true),
    ("exec foo; ; nop", false, false),
    (",nop", false, false),
    (r#"exec "/opt/Simplenote/simplenote" %U"#, true, false),
    (r#"focus left, [class="x"] focus"#, false, true),
    (r#"focus left; [class="x"] focus"#, false, false),
    ("sticky maybe", true, false),
    ("floating toggle extra", true, true),
    ("floating enable", false, false),
    ("fullscreen", false, false),
    ("move container to workspace", true, true),
    ("workspace", true, true),
    ("nop; nop", false, false),
    ("focus left;; focus right", false, false),
    ("move position center", false, false),
    (r#"move to workspace "1: Term""#, false, false),
    ("resize grow width 10", false, false),
    ("resize shrink left 10 px", false, false),
    ("border normal 2", false, false),
    ("layout stacked", false, true),
    ("layout default", false, false),
    ("workspace 1 output HDMI-1", false, false),
    ("mode default extra", false, true),
    ("exec --no-startup-id foo; exec_always bar", false, false),
    (r#"exec "a" kill"#, false, false),
    (r#"nop "quoted"#, false, false),
    ("focus prev", false, false),
    ("focus next sibling", false, false),
    ("swap container with con_id 1", false, false),
    ("title_format", true, true),
    ("scratchpad", true, true),
    ("kill extra", true, false),
    ("unmark foo bar", false, false),
    ("splith extra", true, true),
    ("urgent maybe", true, false),
    ("bar mode dock", false, false),
    ("bar foo", true, false),
    ("resize set height 300 px", false, false),
    ("move workspace to output", false, true),
    ("focus floating", false, false),
];
#[test]
fn window_types_ignore_case_but_require_the_entire_name() {
    for kind in [
        "NORMAL",
        "Dialog",
        "utility",
        "toolbar",
        "splash",
        "menu",
        "DROPDOWN_MENU",
        "popup_menu",
        "tooltip",
        "notification",
    ] {
        assert!(is_window_type(kind), "{kind}");
    }
    for kind in ["", "dock", "menu ", "pop", "drop-down-menu"] {
        assert!(!is_window_type(kind), "{kind}");
    }
}
