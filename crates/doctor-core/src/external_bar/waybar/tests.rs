use super::*;
use crate::testutil::TempTree;

#[test]
fn arguments_resolve_short_long_inline_and_separate_values() {
    for words in [
        &["-c", "/panel", "-s", "/style", "-b", "main", "-l", "info"][..],
        &[
            "--config=/panel",
            "--style=/style",
            "--bar=main",
            "--log-level=info",
        ],
        &["-c=/panel", "-s=/style", "-b=main", "-l=info"],
        &[
            "--config",
            "/panel",
            "--style",
            "/style",
            "--bar",
            "main",
            "--log-level",
            "info",
        ],
    ] {
        let words = words.iter().map(|word| (*word).into()).collect::<Vec<_>>();
        assert_eq!(
            arguments(&words),
            Arguments {
                config: Some("/panel".into()),
                style: Some("/style".into()),
                bar: Some("main".into())
            }
        );
    }
    assert_eq!(
        arguments(&["--unknown=foo", "ignored=word", "-c"].map(String::from)),
        Arguments::default()
    );
}

#[test]
fn search_directories_prefer_the_config_home_and_use_default_once() {
    let dirs = [
        "/custom/waybar",
        "/home/user/.config/waybar",
        "/home/user/waybar",
        "/etc/xdg/waybar",
    ];
    assert_eq!(search_dirs(Some("/custom/"), Some("/home/user/")), dirs);
    assert_eq!(
        search_dirs(Some("/home/user/.config"), Some("/home/user")),
        dirs[1..]
    );
    assert_eq!(search_dirs(None, Some("/home/user")), dirs[1..]);
    assert_eq!(search_dirs(None, None), dirs[3..]);
}

#[test]
fn explicit_config_and_style_paths_distinguish_relative_missing_and_found() {
    let tree = TempTree::new();
    tree.file("/home/user/panel", "{}")
        .file("/home/user/style", "");
    let fs = RootFs::new(tree.root()).unwrap();
    for (path, config, style) in [
        ("relative", Located::Unknown, Located::Unknown),
        (
            "/absent",
            Located::Missing("/absent".into()),
            Located::Missing("/absent".into()),
        ),
        (
            "~/panel",
            Located::Found("/home/user/panel".into()),
            Located::Found("/home/user/style".into()),
        ),
    ] {
        let args = Arguments {
            config: Some(path.into()),
            style: Some(if path == "~/panel" { "~/style" } else { path }.into()),
            ..Arguments::default()
        };
        assert_eq!(
            locate_config(&fs, &args, None, Some("/home/user")).unwrap(),
            config
        );
        assert_eq!(
            locate_style(&fs, &args, None, Some("/home/user")).unwrap(),
            style
        );
    }
}

#[test]
fn config_search_checks_both_names_in_each_directory_before_moving_on() {
    let locations = [
        "/custom/waybar/config",
        "/custom/waybar/config.jsonc",
        "/home/user/.config/waybar/config",
        "/home/user/.config/waybar/config.jsonc",
        "/home/user/waybar/config",
        "/home/user/waybar/config.jsonc",
        "/etc/xdg/waybar/config",
        "/etc/xdg/waybar/config.jsonc",
    ];
    let tree = TempTree::new();
    let fs = RootFs::new(tree.root()).unwrap();
    let args = Arguments::default();
    assert_eq!(
        locate_config(&fs, &args, Some("/custom"), Some("/home/user")).unwrap(),
        Located::NotFound(locations.map(String::from).to_vec())
    );
    for path in locations.into_iter().rev() {
        tree.file(path, "{}");
        assert_eq!(
            locate_config(&fs, &args, Some("/custom"), Some("/home/user")).unwrap(),
            Located::Found(path.into())
        );
    }
}

#[test]
fn style_search_uses_style_css_in_directory_order() {
    let locations = [
        "/custom/waybar/style.css",
        "/home/user/.config/waybar/style.css",
        "/home/user/waybar/style.css",
        "/etc/xdg/waybar/style.css",
    ];
    let tree = TempTree::new();
    let fs = RootFs::new(tree.root()).unwrap();
    let args = Arguments::default();
    assert_eq!(
        locate_style(&fs, &args, Some("/custom"), Some("/home/user")).unwrap(),
        Located::NotFound(locations.map(String::from).to_vec())
    );
    for path in locations.into_iter().rev() {
        tree.file(path, "");
        assert_eq!(
            locate_style(&fs, &args, Some("/custom"), Some("/home/user")).unwrap(),
            Located::Found(path.into())
        );
    }
}

#[test]
fn jsonc_comments_and_trailing_commas_preserve_module_lines() {
    let value = parse(
        "/* first\n * second */\n{\n\"modules-left\": [\"clock\", 0,], // local\n\
         \"modules-center\": [\n\"sway/workspaces\"],\n\"modules-right\": [\"tray\"],\n} trailing",
    )
    .unwrap();
    assert_eq!(value.bars(), [&value]);
    assert_eq!(
        value.modules(),
        [
            ("clock".into(), 4),
            ("sway/workspaces".into(), 6),
            ("tray".into(), 7)
        ]
    );
}

#[test]
fn only_objects_in_root_array_are_bars_and_later_keys_win() {
    let value = parse(r#"[null, {"id":"old","id":"new"}, [], {"id":"aux"},]"#).unwrap();
    let bars = value.bars();
    assert_eq!(bars.len(), 2);
    assert_eq!(bars[0].get("id"), Some(&Value::String("new".into(), 1)));
    assert_eq!(bars[1].get("id"), Some(&Value::String("aux".into(), 1)));
    assert_eq!(value.get("id"), None);
    assert!(Value::Scalar.bars().is_empty());
    let empty_lists = parse(r#"{"modules-left": "clock", "modules-right": [null]}"#).unwrap();
    assert!(empty_lists.modules().is_empty());
}

#[test]
fn strings_decode_json_escapes_and_unicode() {
    assert_eq!(
        parse(r#""\"\\\/\b\f\n\r\t\u263a""#),
        Some(Value::String("\"\\/\u{8}\u{c}\n\r\t☺".into(), 1))
    );
}

#[test]
fn json_scalars_accept_literals_integers_fractions_and_exponents() {
    for scalar in [
        "true", "false", "null", "0", "-1", "1.5", "1e5", "1E+5", "1E-5",
    ] {
        assert_eq!(parse(scalar), Some(Value::Scalar), "{scalar}");
    }
}

#[test]
fn malformed_jsonc_is_rejected() {
    for text in [
        "",
        "# comment\n{}",
        "'",
        "/* open",
        "/",
        "[1 2]",
        r#"{"a":1 "b":2}"#,
        r#"{"a" 1}"#,
        "{1:2}",
        "\"open",
        r#""\u00xx""#,
        r#""\q""#,
        "\"\\",
        "-",
        "1.",
        "1e",
        "tru",
    ] {
        assert_eq!(parse(text), None, "{text:?}");
    }
}

#[test]
fn json_container_depth_is_bounded() {
    assert!(parse(&format!("{}0{}", "[".repeat(255), "]".repeat(255))).is_some());
    assert_eq!(
        parse(&format!("{}0{}", "[".repeat(256), "]".repeat(256))),
        None
    );
}

#[test]
fn only_known_compositor_families_match() {
    for module in [
        "hyprland/workspaces#extra",
        "river/tags",
        "niri/window",
        "dwl/tags",
        "wayfire/window",
    ] {
        assert!(other_compositor(module), "{module}");
    }
    for module in [
        "clock",
        "hyprland",
        "ext/workspaces",
        "wlr/taskbar",
        "sway/workspaces",
    ] {
        assert!(!other_compositor(module), "{module}");
    }
}
