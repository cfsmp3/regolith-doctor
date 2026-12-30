use super::*;
use crate::testutil::TempTree;

#[test]
fn arguments_distinguish_config_spellings() {
    for (words, config, space_config) in [
        (&["--config=/a"][..], Some("/a"), None),
        (&["-c=/a"][..], Some("/a"), None),
        (&["-c", "/a"][..], Some("/a"), None),
        (&["--config", "/a"][..], None, Some("/a")),
        (&["-c"][..], None, None),
        (&["--config"][..], None, Some("")),
    ] {
        let args = arguments(&words.iter().map(|word| (*word).into()).collect::<Vec<_>>());
        assert_eq!(args.config.as_deref(), config, "{words:?}");
        assert_eq!(args.space_config.as_deref(), space_config, "{words:?}");
        assert_eq!(args.name, None);
    }
}

#[test]
fn arguments_skip_option_values_and_refuse_multiple_bar_names() {
    let mut words = [
        "-l", "info", "--log", "debug", "-d", "key", "--dump", "key", "-p", "a.png", "--png",
        "b.png", "-r", "main",
    ]
    .map(String::from)
    .to_vec();
    let args = arguments(&words);
    assert_eq!(args.name.as_deref(), Some("main"));
    assert!(!args.refused);
    words.push("second".into());
    assert!(arguments(&words).refused);
}

#[test]
fn config_path_expands_only_supported_home_components() {
    let home = Some("/home/user/");
    for path in ["~/config", "$HOME/config", "${HOME}/config"] {
        assert_eq!(expand(path, home).as_deref(), Some("/home/user/config"));
    }
    for path in [
        "~$suffix/config",
        "$XDG_CONFIG_HOME/config",
        "/a/conf$ig",
        "relative",
    ] {
        assert_eq!(expand(path, home), None, "{path}");
    }
    assert_eq!(expand("~/config", None), None);
    assert_eq!(expand("$HOME/config", None), None);
}

#[test]
fn explicit_configs_distinguish_refused_unknown_missing_and_found() {
    let tree = TempTree::new();
    tree.file("/home/user/panel.ini", "");
    let fs = RootFs::new(tree.root()).unwrap();
    for (words, result) in [
        (
            &["--config", "/absent"][..],
            Located::SpaceConfig("/absent".into()),
        ),
        (&["-c", "relative"][..], Located::Unknown),
        (&["-c", "/absent"][..], Located::Missing("/absent".into())),
        (
            &["-c", "~/panel.ini"][..],
            Located::Found("/home/user/panel.ini".into()),
        ),
    ] {
        let args = arguments(&words.iter().map(|word| (*word).into()).collect::<Vec<_>>());
        assert_eq!(
            locate(&fs, &args, None, Some("/home/user")).unwrap(),
            result
        );
    }
}

#[test]
fn search_stops_at_the_first_config_in_precedence_order() {
    let locations = [
        "/custom/polybar/config",
        "/custom/polybar/config.ini",
        "/home/user/.config/polybar/config",
        "/home/user/.config/polybar/config.ini",
        "/etc/xdg/polybar/config.ini",
        "/etc/polybar/config.ini",
    ];
    let tree = TempTree::new();
    let fs = RootFs::new(tree.root()).unwrap();
    let args = arguments(&[]);
    assert_eq!(
        locate(&fs, &args, Some("/custom/"), Some("/home/user/")).unwrap(),
        Located::NotFound(locations.map(String::from).to_vec())
    );
    for path in locations.into_iter().rev() {
        tree.file(path, "");
        assert_eq!(
            locate(&fs, &args, Some("/custom/"), Some("/home/user/")).unwrap(),
            Located::Found(path.into())
        );
    }
    assert_eq!(search_list(None, Some("/home/user")), locations[2..]);
    assert_eq!(
        search_list(Some("/home/user/.config"), Some("/home/user")),
        locations[2..]
    );
    assert_eq!(search_list(None, None), locations[4..]);
}

#[test]
fn ini_keeps_key_locations_and_inline_semicolons() {
    let ini = Ini::parse(
        "/panel.ini",
        "unused = yes\n; comment\n# comment\n\n[ bar/main ]\nnoise\nlabel = \"words; words\"\n",
    );
    assert_eq!(ini.section("bar/main").unwrap().line, 5);
    assert_eq!(
        ini.keys("bar/main"),
        [Key {
            name: "label".into(),
            value: "words; words".into(),
            line: 7
        }]
    );
    assert!(ini.keys("absent").is_empty());
}

#[test]
fn ini_inherits_direct_bases_with_own_and_earlier_keys_taking_precedence() {
    let ini = Ini::parse(
        "/panel.ini",
        "[bar/main]\ninherit = first second absent\ninherit-old = legacy\nown = local\nref = ${env:X}\n\
         [first]\ninherit = ancestor\nown = base\nshared = first\nignored = ${self.ref}\n\
         [second]\nshared = second\n[legacy]\nlegacy = yes\n[ancestor]\nrecursive = no\n",
    );
    assert!(ini.has_missing_base());
    let keys = ini.keys("bar/main");
    let pairs: Vec<_> = keys
        .iter()
        .map(|key| (key.name.as_str(), key.value.as_str()))
        .collect();
    assert_eq!(
        pairs,
        [("own", "local"), ("shared", "first"), ("legacy", "yes")]
    );
    assert_eq!(ini.key("bar/main", "shared").unwrap().line, 9);
    assert!(!Ini::parse("/panel.ini", "[bar/main]\ninherit = base\n[base]").has_missing_base());
}

#[test]
fn pick_requires_a_defined_name_or_one_available_bar() {
    let ini = Ini::parse("/panel.ini", "[bar/main]\n[other]\n[bar/aux]");
    assert_eq!(ini.bars(), ["main", "aux"]);
    assert_eq!(ini.pick(Some("aux")), Ok("aux".into()));
    assert_eq!(
        ini.pick(Some("absent")),
        Err(NoBar::Undefined("absent".into()))
    );
    assert_eq!(ini.pick(None), Err(NoBar::Several));
    assert_eq!(
        Ini::parse("/panel.ini", "[bar/main]").pick(None),
        Ok("main".into())
    );
    assert_eq!(
        Ini::parse("/panel.ini", "[settings]").pick(None),
        Err(NoBar::None)
    );
}

#[test]
fn modules_return_types_in_list_order_and_skip_undefined_types() {
    let ini = Ini::parse(
        "/panel.ini",
        "[bar/main]\nmodules-left = left missing\nmodules-center = center no-type\nmodules-right = right\n\
         [module/left]\ntype = internal/date\n[module/center]\ntype = internal/i3\n\
         [module/right]\ntype = internal/tray\n[module/no-type]\nlabel = text\n",
    );
    let types: Vec<_> = ini
        .modules("main")
        .into_iter()
        .map(|key| (key.value, key.line))
        .collect();
    assert_eq!(
        types,
        [
            ("internal/date".into(), 6),
            ("internal/i3".into(), 8),
            ("internal/tray".into(), 10)
        ]
    );
    assert!(ini.modules("absent").is_empty());
}

#[test]
fn polybar_booleans_accept_only_the_true_spellings() {
    for value in ["true", "YES", "On", "1"] {
        assert!(truthy(value), "{value}");
    }
    for value in ["false", "0", ""] {
        assert!(!truthy(value), "{value}");
    }
}
