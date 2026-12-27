use super::*;
use crate::testutil::TempTree;

const CONFIG: &str = "/home/u/.config/regolith3/kanshi/config";

fn judge(tree: &TempTree, text: &[u8]) -> Kanshi {
    tree.file(CONFIG, text);
    let fs = RootFs::new(tree.root()).unwrap();
    Kanshi::load(&fs, CONFIG, Some("/home/u")).unwrap().unwrap()
}

fn refusal_line(tree: &TempTree, text: &str) -> Option<Option<u32>> {
    judge(tree, text.as_bytes())
        .refusals
        .first()
        .map(|r| r.line)
}

#[test]
fn both_grammars_keep_each_profiles_output_scales_in_order() {
    let tree = TempTree::new();
    tree.file(
        CONFIG,
        "profile docked {\n output DP-1 scale 1.25\n output DP-2 scale 2\n}\n\
         profile mobile {\n output eDP-1 enable\n}\n",
    );
    let fs = RootFs::new(tree.root()).unwrap();
    for version in [KanshiVersion::V1_2, KanshiVersion::V1_9] {
        let config = Kanshi::load_as(&fs, CONFIG, Some("/home/u"), version)
            .unwrap()
            .unwrap();
        assert!(
            config.refusals.is_empty(),
            "{version:?}: {:?}",
            config.refusals
        );
        let [docked, mobile] = config.profiles.as_slice() else {
            panic!("expected two profiles for {version:?}");
        };
        assert_eq!(docked.scales, ["1.25", "2"], "{version:?}");
        assert!(mobile.scales.is_empty(), "{version:?}");
    }
}

#[test]
fn legacy_an_unterminated_profile_name_is_refused() {
    let tree = TempTree::new();
    tree.file(CONFIG, "profile \"docked\n");
    let fs = RootFs::new(tree.root()).unwrap();
    let config = Kanshi::load_as(&fs, CONFIG, Some("/home/u"), KanshiVersion::V1_2)
        .unwrap()
        .unwrap();
    assert!(config.profiles.is_empty());
    assert_eq!(config.refusals.len(), 1);
    assert_eq!(config.refusals[0].line, Some(2));
    assert_eq!(config.refusals[0].message, "unterminated quoted string");
}

#[test]
fn accepted_configurations() {
    let tree = TempTree::new();
    tree.file(
        "/home/u/.config/regolith3/kanshi/profiles/a",
        "profile a {\n output A enable\n}\n",
    );
    for text in [
        "",
        "profile {}\nprofile name {}\nprofile name {}\n",
        "profile {\n output eDP-1 mode 1920x1080 position 0,0 scale 1.5 transform flipped-90 adaptive_sync on\n}\n",
        "profile {\n output a mode 1920x1080@60Hz\n output b mode --custom 1280x720@59.94\n output c mode 800x600\n output d mode preferred\n}\n",
        "profile {\n output a scale 0 position -1920,-10\n}\n",
        "profile {\n output \"<Unknown> <Unknown> \" enable\n output * disable\n output \"Dell*\" enable\n}\n",
        "profile {\n output \"a \\\"b\\\"\" enable\n output 'c d' enable\n output \"é\" enable\n output x\\\0y enable\n}\n",
        "output \"Dell U2720Q 1\" alias $dell\nprofile {\n output $dell enable\n}\n",
        "include ~/.config/regolith3/kanshi/profiles/*\ninclude $HOME/.config/regolith3/kanshi/profiles/a\n",
        "include \"${HOME}/.config/regolith3/kanshi/profiles/a\"",
        "profile {\n exec notify-send docked\n ...output * disable\n}\n",
        "profile {\n output a {\n  mode 1920x1080\n  scale 2\n }\n}\n",
        "profile {\n output a unknown enable\n}\n",
        "profile {\n output a mode 1920x1080@\n output b mode 1920x1080@Hz\n}\n",
        "profile {output a\n}\n",
    ] {
        let kanshi = judge(&tree, text.as_bytes());
        assert_eq!(kanshi.refusals, [], "{text}");
    }
}

#[test]
fn refused_configurations() {
    let tree = TempTree::new();
    tree.dir("/home/u/dir/sub");
    for (text, line) in [
        ("profile {\n output a enable\n output a disable\n}\n", 3),
        ("profile {\n output a\n ...output a\n}\n", 3),
        ("bogus\n", 1),
        ("profile {\n bogus x\n}\n", 2),
        ("profile {\n output a size 1\n}\n", 2),
        ("profile {\n output a enable unknown\n}\n", 2),
        ("profile {\n output a {\n  unknown 1\n }\n}\n", 3),
        ("profile {\n output a mode 1920\n}\n", 2),
        ("profile {\n output a mode 1920x1080@60fps\n}\n", 2),
        ("profile {\n output a mode --custom\n}\n", 2),
        ("profile {\n output a scale x\n}\n", 2),
        ("profile {\n output a position 1\n}\n", 2),
        ("profile {\n output a transform 45\n}\n", 2),
        ("profile {\n output a adaptive_sync yes\n}\n", 2),
        ("profile {\n output a enable\n", 1),
        ("}\n", 1),
        ("profile {\n profile {\n }\n}\n", 2),
        ("profile {\n output\n}\n", 2),
        ("profile a # docked\n", 1),
        ("profile {\n output $missing enable\n}\n", 2),
        ("profile { output eDP-1 }\n", 1),
        ("profile {\r\n output a\r\n}\r\n", 1),
        ("include /home/u/none\n", 1),
        ("include /home/u/none/*\n", 1),
        ("include relative\n", 1),
        ("include /home/u/dir\n", 1),
        ("include /home/u/dir/*\n", 1),
        ("profile {\n include /home/u/x\n}\n", 2),
        ("\ninclude a b\n", 2),
        ("include ${HOME}/x\n", 1),
        // kanshi's scfg refuses a backslash before the newline, on line 2.
        ("include /home/u/x\\\n", 2),
        ("output a alias dell\n", 1),
        ("output * enable\n", 1),
        ("output a\noutput a\n", 2),
        ("profile {\n output a alias $x\n}\n", 2),
    ] {
        assert_eq!(refusal_line(&tree, text), Some(Some(line)), "{text}");
    }
    let fs = RootFs::new(tree.root()).unwrap();
    let kanshi = Kanshi::load(&fs, "/home/u/dir", Some("/home/u"))
        .unwrap()
        .unwrap();
    assert_eq!(kanshi.refusals[0].line, None);
    assert_eq!(
        Kanshi::load(&fs, "/home/u/nothing", Some("/home/u")).unwrap(),
        None
    );
}

#[test]
fn an_include_path_ending_in_a_backslash_is_refused() {
    // kanshi hands the path to wordexp(3), which fails on a backslash with
    // nothing after it, even when a file of that name exists.
    let tree = TempTree::new();
    tree.file("/home/u/inc\\", "profile a {\n output A enable\n}\n");
    for text in ["include \"/home/u/inc\\\\\"\n", "include '/home/u/inc\\'\n"] {
        let refusals = judge(&tree, text.as_bytes()).refusals;
        assert_eq!(refusals.len(), 1, "{text}");
        assert_eq!(refusals[0].line, Some(1), "{text}");
        assert_eq!(
            refusals[0].message, "cannot expand '/home/u/inc\\': a backslash ends the path",
            "{text}"
        );
    }
}

#[test]
fn every_refused_file_is_named() {
    let tree = TempTree::new();
    let dir = "/home/u/.config/regolith3/kanshi/profiles";
    tree.file(
        &format!("{dir}/a"),
        "profile a {\n output A enable\n output A enable\n}\n",
    )
    .file(
        &format!("{dir}/b"),
        "profile b {\n output \"<Unknown> x\" enable\n}\n",
    )
    .file(&format!("{dir}/c"), "profile c { output C }\n")
    .file("/home/other/p", "profile {\n output $other\n}\n");
    let kanshi = judge(
        &tree,
        b"output X alias $x\ninclude ~/.config/regolith3/kanshi/profiles/*\ninclude /home/other/p\n",
    );
    let refused: Vec<(&str, Option<u32>)> = kanshi
        .refusals
        .iter()
        .map(|r| (r.path.as_str(), r.line))
        .collect();
    assert_eq!(
        refused,
        [
            ("/home/u/.config/regolith3/kanshi/profiles/a", Some(3)),
            ("/home/u/.config/regolith3/kanshi/profiles/c", Some(1)),
            ("/home/other/p", Some(2)),
        ]
    );
    assert!(kanshi.criteria.iter().any(|c| c.name == "<Unknown> x"));
    assert_eq!(kanshi.includes.len(), 2);
    assert_eq!(kanshi.includes[0].targets.len(), 3);
    assert_eq!(kanshi.files.len(), 5);
}

#[test]
fn more_refusals_kanshi_makes() {
    // The real kanshi refuses each of these at the same line.
    let tree = TempTree::new();
    let refusal = |text: &str| {
        let kanshi = judge(&tree, text.as_bytes());
        assert!(kanshi.refused(), "{text}");
        let first = &kanshi.refusals[0];
        (first.line, first.message.clone())
    };
    assert_eq!(
        refusal("profile {\n exec\n}\n"),
        (Some(2), "exec needs a command".to_owned())
    );
    assert_eq!(
        refusal("output $x enable\n"),
        (Some(1), "aliases can only be used in a profile".to_owned())
    );
    assert_eq!(
        refusal("include $XDG/x\n"),
        (
            Some(1),
            "cannot expand '$XDG/x': the variable `XDG` is not modelled".to_owned()
        )
    );
    assert_eq!(
        refusal("profile {\n output a {\n  mode x\n }\n}\n"),
        (Some(3), "invalid mode 'x'".to_owned())
    );
    assert_eq!(
        refusal("profile {\n output a mode --custom 1920\n}\n"),
        (Some(2), "invalid mode '1920'".to_owned())
    );
    assert_eq!(
        refusal("profile {\n output a mode axb\n}\n"),
        (Some(2), "invalid mode 'axb'".to_owned())
    );
    assert!(!judge(&tree, b"profile {\n output a mode 1920x1080\n}\n").refused());
}

#[test]
fn backslashes_before_a_newline_are_refused() {
    let tree = TempTree::new();
    let refusal = |text: &str| judge(&tree, text.as_bytes()).refusals[0].clone();
    let bare = refusal("profile {\n output a\\\n enable\n}\n");
    assert_eq!(bare.message, "a bare word cannot escape a newline");
    let quoted = refusal("profile {\n output \"a\\\nb\" enable\n}\n");
    assert_eq!(quoted.message, "a quoted word cannot escape a newline");
    assert_eq!((bare.line, quoted.line), (Some(3), Some(3)));
}

#[test]
fn includes_that_loop_and_files_that_cannot_be_read() {
    let tree = TempTree::new();
    // The real kanshi recurses until it crashes; the doctor stops.
    let kanshi = judge(&tree, format!("include {CONFIG}\n").as_bytes());
    assert_eq!(kanshi.refusals[0].message, "includes nest too deep");
    assert_eq!(kanshi.files.len(), 17);
    // A configuration that is a socket, or that the user may not read.
    tree.socket("/home/u/socket");
    let fs = RootFs::new(tree.root()).unwrap();
    let socket = Kanshi::load(&fs, "/home/u/socket", None).unwrap().unwrap();
    assert_eq!(socket.refusals[0].message, "the path is not a regular file");
    tree.file("/home/u/locked", "");
    std::fs::set_permissions(
        tree.path("/home/u/locked"),
        std::os::unix::fs::PermissionsExt::from_mode(0o000),
    )
    .unwrap();
    let locked = Kanshi::load(&fs, "/home/u/locked", None).unwrap().unwrap();
    assert_eq!(
        locked.refusals[0].message,
        "the file cannot be read: Permission denied (os error 13)"
    );
    // A file too large to read is an error of the reader.
    let big = std::fs::File::create(tree.path("/home/u/big")).unwrap();
    big.set_len(crate::rootfs::MAX_FILE_SIZE + 1).unwrap();
    assert!(matches!(
        Kanshi::load(&fs, "/home/u/big", None),
        Err(FsError::TooLarge(_))
    ));
}

use KanshiVersion::{V1_2, V1_3, V1_4, V1_5, V1_6, V1_7, V1_8, V1_9};

/// The configuration `text` read as kanshi `version`, named `1.x.y`.
fn judge_as(tree: &TempTree, text: &[u8], version: KanshiVersion) -> Kanshi {
    tree.file(CONFIG, text);
    let fs = RootFs::new(tree.root()).unwrap();
    let reading = Reading {
        version,
        shown: format!("{}.y", version.name()),
        generated: None,
    };
    Kanshi::read(&fs, CONFIG, Some("/srv/u"), &reading)
        .unwrap()
        .unwrap()
}

/// The first refusal's line and message, or `None`.
fn first(tree: &TempTree, text: &str, version: KanshiVersion) -> Option<(Option<u32>, String)> {
    judge_as(tree, text.as_bytes(), version)
        .refusals
        .first()
        .map(|r| (r.line, r.message.clone()))
}

#[test]
fn versions_name_their_lines_and_read_package_versions() {
    assert_eq!(KanshiVersion::ALL.len(), 8);
    let names: Vec<&str> = KanshiVersion::ALL.iter().map(|v| v.name()).collect();
    assert_eq!(
        names,
        ["1.2", "1.3", "1.4", "1.5", "1.6", "1.7", "1.8", "1.9"]
    );
    assert_eq!(V1_4.first(), "1.4.0");
    assert_eq!(Reading::new(V1_6).shown, "1.6");
    for (recorded, upstream) in [
        ("1.5.1-2+b1", "1.5.1"),
        ("1:1.5.1-1", "1.5.1"),
        ("1.9.0-1.fc44", "1.9.0"),
        ("0:1.9.0-1.fc44", "1.9.0"),
        ("1.9.0", "1.9.0"),
        ("1.9.0~rc1-1", "1.9.0~rc1"),
        ("1:2-3-4", "2-3"),
    ] {
        assert_eq!(KanshiVersion::upstream(recorded), upstream, "{recorded}");
    }
    for (recorded, level) in [
        ("1.2.0-1", Some(V1_2)),
        ("1.3.1-1", Some(V1_3)),
        ("1.4.0-1", Some(V1_4)),
        ("1:1.5.1-1", Some(V1_5)),
        ("1.5.1-2+b1", Some(V1_5)),
        ("1.6.0-1", Some(V1_6)),
        ("1.7.0", Some(V1_7)),
        ("1.9.0~rc1-1", Some(V1_8)),
        ("1:1.8.1-2+b1", Some(V1_8)),
        ("1.9.0-1", Some(V1_9)),
        ("1.10.0-1", Some(V1_9)),
        ("2.0-1", Some(V1_9)),
        ("1.1.0-1", None),
        ("1", None),
        ("1.2.0~rc1-1", None),
        ("abc", None),
        ("", None),
        ("1.9.0-", None),
    ] {
        assert_eq!(KanshiVersion::from_debian(recorded), level, "{recorded}");
    }
    for (recorded, level) in [
        ("1.9.0-1.fc44", Some(V1_9)),
        ("1.9.0~rc1-1.fc44", Some(V1_8)),
        ("0:1.5.1-1.fc40", Some(V1_5)),
        ("1.0-1.fc44", None),
        ("-1.fc44", None),
    ] {
        assert_eq!(KanshiVersion::from_rpm(recorded), level, "{recorded}");
    }
}

#[test]
fn gated_directives_are_refused_with_the_first_accepting_release() {
    let tree = TempTree::new();
    let needs = |kind: &str, name: &str, first: &str, version: KanshiVersion| {
        format!(
            "the {kind} '{name}' needs kanshi {first} or newer; the installed kanshi is {}.y",
            version.name()
        )
    };
    for (text, line, kind, name, gate) in [
        ("output a scale 2\n", 1, "directive", "output", V1_7),
        (
            "profile {\n output a\n ...output * disable\n}\n",
            3,
            "directive",
            "...output",
            V1_9,
        ),
        (
            "profile {\n output a mode preferred\n}\n",
            2,
            "output parameter",
            "mode preferred",
            V1_9,
        ),
        (
            "profile {\n output a alias $x\n}\n",
            2,
            "output parameter",
            "alias",
            V1_7,
        ),
        (
            "profile {\n output a adaptive_sync on\n}\n",
            2,
            "output parameter",
            "adaptive_sync",
            V1_4,
        ),
        (
            "profile {\n output a mode --custom 800x600\n}\n",
            2,
            "output parameter",
            "mode --custom",
            V1_5,
        ),
    ] {
        for version in KanshiVersion::ALL {
            let got = first(&tree, text, version);
            if version < gate {
                let expected = needs(kind, name, gate.first(), version);
                assert_eq!(got, Some((Some(line), expected)), "{text} {version:?}");
            } else if name != "alias" && name != "output" {
                assert_eq!(got, None, "{text} {version:?}");
            }
        }
    }
    // An alias needs no value to be refused before 1.7, and inside an
    // output block too.
    assert_eq!(
        first(&tree, "profile {\n output a {\n  alias\n }\n}\n", V1_6),
        Some((Some(3), needs("output parameter", "alias", "1.7.0", V1_6)))
    );
    assert_eq!(
        first(&tree, "profile {\n output a enable alias\n}\n", V1_2),
        Some((Some(2), needs("output parameter", "alias", "1.7.0", V1_2)))
    );
    // The global wildcard and aliases are judged from 1.7 on.
    for version in [V1_7, V1_8, V1_9] {
        assert_eq!(
            first(&tree, "output * enable\n", version).map(|r| r.1),
            Some("the wildcard output can only be used in a profile".to_owned())
        );
        assert!(
            first(
                &tree,
                "output a alias $x\nprofile {\n output $x\n}\n",
                version
            )
            .is_none()
        );
    }
}

#[test]
fn duplicate_outputs_and_aliases_belong_to_17() {
    let tree = TempTree::new();
    let duplicate = "profile p {\n output a enable\n output a disable\n}\n";
    let undefined = "profile p {\n output $nobody enable\n}\n";
    for version in KanshiVersion::ALL {
        let accepted = version < V1_7;
        assert_eq!(
            first(&tree, duplicate, version).is_none(),
            accepted,
            "{version:?}"
        );
        assert_eq!(
            first(&tree, undefined, version).is_none(),
            accepted,
            "{version:?}"
        );
    }
    let kanshi = judge_as(&tree, undefined.as_bytes(), V1_5);
    assert_eq!(kanshi.criteria[0].name, "$nobody");
}

#[test]
fn the_legacy_grammar_accepts_what_scfg_refuses() {
    let tree = TempTree::new();
    tree.file("/srv/u/screens", "profile {}\n");
    for text in [
        "profile p {\r\n output eDP-1 enable\r\n}\r\n",
        "profile p {\n output eDP-1 enable # docked\n}\n",
        "{\n output eDP-1 enable\n}\n",
        "profile p {\n output eDP-1 scale\n}\n",
        "profile p {\n output \"a\nb\" enable\n}\n",
        "profile p {\n output a enable\n exec notify-send 'dock \"ed\"\n}\n",
        "profile p{\n\t\x0b\x0c output a mode 1920x1080 position 0,0 scale 2 transform 90\n}",
        "\"profile\" p {\n\n output a disable\n}\n",
        "profile p {\n output \"ab\"enable\n output A#B enable\n output A\"b'C\\D enable\n}\n",
        "\n\t# comment\nprofile {}\n#\n",
        "profile {}\n\0unsupported\n",
        "profile {}\n# a comment that ends the file",
        "include \"\"\n",
        "profile p {\n output a mode 800x600 mode --custom 800x600@60Hz\n}\n",
    ] {
        assert_eq!(first(&tree, text, V1_5), None, "{text:?}");
    }
    let kanshi = judge_as(&tree, b"{}\nprofile {\n output \"a\nb\" enable\n}\n", V1_2);
    assert_eq!(kanshi.criteria[0].name, "a\nb");
    assert_eq!(
        kanshi.criteria[0].profile.as_deref(),
        Some("<anonymous profile 2>")
    );
}

#[test]
fn the_legacy_grammar_refuses_at_the_line_it_stops() {
    let tree = TempTree::new();
    tree.file("/srv/u/.config/regolith3/kanshi/config", "");
    let long = "x".repeat(1100);
    for (text, line, message) in [
        (
            "profile p {\n output a frobnicate 1\n}\n",
            2,
            "unknown directive 'frobnicate' in profile output 'a'",
        ),
        (
            "profile p {\n output a {\n  mode 800x600\n }\n}\n",
            2,
            "unexpected brace in profile output 'a'",
        ),
        (
            "profile p {\n output a enable }\n",
            2,
            "unexpected brace in profile output 'a'",
        ),
        ("profile p {\n output\n}\n", 2, "output needs a criterion"),
        (
            "profile p {\n output a",
            2,
            "the file ends in profile output 'a'",
        ),
        ("profile p {\n output \"a", 2, "unterminated quoted string"),
        (
            "profile p {\n output \"a\0\" b\n}\n",
            2,
            "unterminated quoted string",
        ),
        (
            "profile p\n{\n}\n",
            2,
            "a profile's '{' must follow its name on the same line",
        ),
        (
            "profile\n{\n}\n",
            2,
            "a profile needs '{' or a name on its line",
        ),
        (
            "profile p {\n profile q {\n }\n}\n",
            2,
            "unknown directive 'profile' in profile 'p'",
        ),
        (
            "profile p {\n {\n }\n}\n",
            2,
            "unexpected '{' in profile 'p'",
        ),
        (
            "profile p {\n include x\n}\n",
            2,
            "unknown directive 'include' in profile 'p'",
        ),
        (
            "profile p {\n output a enable\n",
            3,
            "profile 'p' is never closed with '}'",
        ),
        (
            "profile p {\n exec echo \\\n scale 2\n}\n",
            3,
            "unknown directive 'scale' in profile 'p'",
        ),
        ("profile p {\n exec\n}\n", 2, "exec needs a command"),
        ("profile p {\n exec \"\"\n}\n", 2, "exec needs a command"),
        (
            "profile p {\n exec \"a\n}\n",
            2,
            "unterminated quoted string",
        ),
        ("bogus\n", 1, "unknown directive 'bogus'"),
        ("}\n", 1, "unexpected '}'"),
        // The input ends past the line feed.
        ("\"open\n", 2, "unterminated quoted string"),
        // The rest of an include line is handed on as it is, `#` included.
        (
            "include /srv/u/.config/regolith3/kanshi/config # c\n",
            1,
            "'#' is a relative path",
        ),
        ("include\n", 1, "include needs a path"),
        ("include {\n", 1, "include needs a path"),
        ("include \"a\n", 1, "unterminated quoted string"),
        ("include /srv/u/none\n", 1, "'/srv/u/none' does not exist"),
        (
            "profile p {\n output a mode axb\n}\n",
            2,
            "invalid mode 'axb'",
        ),
        (
            "profile p {\n output a position 1\n}\n",
            2,
            "invalid position '1'",
        ),
        (
            "profile p {\n output a scale x\n}\n",
            2,
            "invalid scale 'x'",
        ),
        (
            "profile p {\n output a transform 45\n}\n",
            2,
            "invalid transform '45'",
        ),
        (
            "profile p {\n output a adaptive_sync yes\n}\n",
            2,
            "invalid adaptive_sync 'yes'",
        ),
    ] {
        assert_eq!(
            first(&tree, text, V1_5),
            Some((Some(line), message.to_owned())),
            "{text:?}"
        );
    }
    for text in [
        format!("profile p {{\n output {long} enable\n}}\n"),
        format!("profile p {{\n exec a{long}\n}}\n"),
        format!("include /{long}\n"),
        format!("include /a {long}\n"),
        format!("{long}\n"),
    ] {
        let refusal = first(&tree, &text, V1_2).unwrap();
        assert_eq!(refusal.1, "string too long", "{text}");
    }
    let limit = format!("profile p {{\n output {} enable\n}}\n", "a".repeat(1023));
    assert_eq!(first(&tree, &limit, V1_2), None);
}

#[test]
fn single_quotes_from_13() {
    let tree = TempTree::new();
    let text = "profile p {\n output 'a b' enable\n}\n";
    let refused = first(&tree, text, V1_2).unwrap();
    assert_eq!(refused.0, Some(2));
    assert!(
        refused
            .1
            .starts_with("unknown directive 'b'' in profile output ''a'"),
        "{}",
        refused.1
    );
    assert!(refused.1.ends_with(
        r#": the installed kanshi 1.2.y reads "output" "'a" "b'" "enable" here, kanshi 1.6 and later read "output" "a b" "enable""#
    ));
    for version in [V1_3, V1_4, V1_5] {
        let kanshi = judge_as(&tree, text.as_bytes(), version);
        assert_eq!(kanshi.refusals, []);
        assert_eq!(kanshi.criteria[0].name, "a b");
        assert_eq!(kanshi.differing, []);
    }
}

#[test]
fn readings_that_differ_are_kept_for_accepted_criteria() {
    let tree = TempTree::new();
    let kanshi = judge_as(
        &tree,
        b"profile p {\n output A\\*B enable\n output \"C\\D\" enable\n output plain enable\n}\n",
        V1_2,
    );
    assert_eq!(kanshi.refusals, []);
    assert_eq!(
        kanshi.differing,
        [
            Differing {
                path: CONFIG.to_owned(),
                line: 2,
                profile: "p".to_owned(),
                legacy: "A\\*B".to_owned(),
                scfg: "A*B".to_owned(),
            },
            Differing {
                path: CONFIG.to_owned(),
                line: 3,
                profile: "p".to_owned(),
                legacy: "C\\D".to_owned(),
                scfg: "CD".to_owned(),
            },
        ]
    );
    // A line scfg cannot read, a refused file and scfg itself keep none.
    for (text, version) in [
        ("profile p {\n output \"a\nb\" enable\n}\n", V1_2),
        ("profile p {\n output A\\*B enable\n bogus\n}\n", V1_2),
        ("profile p {\n output A\\*B enable\n}\n", V1_6),
    ] {
        assert_eq!(
            judge_as(&tree, text.as_bytes(), version).differing,
            [],
            "{text:?}"
        );
    }
}

#[test]
fn includes_read_the_rest_of_their_line_before_16() {
    let tree = TempTree::new();
    let dir = "/srv/a b/p";
    tree.file(
        &format!("{dir}/one"),
        "profile one {\n output A enable\n}\n",
    );
    let quoted = format!("include '\"{dir}\"/*'\n");
    let refusal = first(&tree, &quoted, V1_2).unwrap();
    assert_eq!(refusal.0, Some(1));
    assert_eq!(
        refusal.1,
        format!(
            "'\"{dir}\"/*' is a relative path: the installed kanshi 1.2.y reads \"'\\\"{dir}\\\"/*'\" here, kanshi 1.6 and later read \"\\\"{dir}\\\"/*\""
        )
    );
    for version in [V1_3, V1_5, V1_6, V1_9] {
        let kanshi = judge_as(&tree, quoted.as_bytes(), version);
        assert_eq!(kanshi.refusals, [], "{version:?}");
        assert_eq!(kanshi.criteria[0].name, "A");
    }
    let escaped = "include /srv/a\\ b/p/*\n";
    for version in [V1_2, V1_5] {
        assert_eq!(first(&tree, escaped, version), None, "{version:?}");
    }
    assert_eq!(
        first(&tree, escaped, V1_6),
        Some((Some(1), "'/srv/a' does not exist".to_owned()))
    );
    // The same reading, refused, keeps the plain message.
    assert_eq!(
        first(&tree, "include /srv/none\n", V1_2),
        Some((Some(1), "'/srv/none' does not exist".to_owned()))
    );
    let kanshi = judge_as(&tree, b"include \"/srv/a b/p/one\" \n", V1_2);
    assert_eq!(kanshi.includes[0].written, "/srv/a b/p/one ");
    assert_eq!(kanshi.includes[0].targets, ["/srv/a", "b/p/one"]);
}

#[test]
fn displayd_lines_follow_its_init_script() {
    let lines = |dir: &str| -> Vec<(Form, String)> {
        displayd_lines(dir.as_bytes())
            .into_iter()
            .map(|(form, line)| (form, String::from_utf8(line).unwrap()))
            .collect()
    };
    assert_eq!(
        lines("/srv/u/.config/regolith3/kanshi/profiles"),
        [(
            Form::Plain,
            "include /srv/u/.config/regolith3/kanshi/profiles/*".to_owned()
        )]
    );
    // The scfg lines regolith-displayd-init writes, byte for byte.
    for (dir, scfg) in [
        ("/srv/a b/p", r#"include '"/srv/a b/p"/*'"#),
        ("/srv/o'neil/p", r#"include "'/srv/o'\\''neil/p'/*""#),
        ("/srv/a\"b/p", r#"include '"/srv/a\"b/p"/*'"#),
        ("/srv/a\\b/p", r#"include '"/srv/a\\\\b/p"/*'"#),
        ("/srv/a$b/p", r#"include '"/srv/a\$b/p"/*'"#),
        ("/srv/a`b/p", r#"include '"/srv/a\`b/p"/*'"#),
        ("/srv/a*b/p", r#"include '"/srv/a\\*b/p"/*'"#),
        ("/srv/a[b/p", r#"include '"/srv/a\\[b/p"/*'"#),
        ("/srv/o'n'eil/p", r#"include "'/srv/o'\\''n'\\''eil/p'/*""#),
        ("/srv/a?b/p", r#"include '"/srv/a\\?b/p"/*'"#),
        ("/srv/o'n\"x/p", r#"include "'/srv/o'\\''n\"x/p'/*""#),
    ] {
        let found = lines(dir);
        assert_eq!(found[1], (Form::Scfg, scfg.to_owned()), "{dir}");
    }
    // The legacy lines.
    for (dir, legacy) in [
        ("/srv/a b/p", r"include /srv/a\ b/p/*"),
        ("/srv/a\"b/p", r#"include /srv/a\"b/p/*"#),
        ("/srv/a'b/p", r"include /srv/a\'b/p/*"),
        ("/srv/a\\b/p", r"include /srv/a\\\\b/p/*"),
        ("/srv/a*b/p", r"include /srv/a\\\*b/p/*"),
        ("/srv/a?b/p", r"include /srv/a\\\?b/p/*"),
        ("/srv/a[b/p", r"include /srv/a\\\[b/p/*"),
        ("/srv/a$b/p", r"include /srv/a\$b/p/*"),
    ] {
        assert_eq!(lines(dir)[0], (Form::Legacy, legacy.to_owned()), "{dir}");
    }
    assert_eq!(lines("/srv/a\nb"), []);
    let dir = b"/srv/a b/p";
    assert_eq!(
        displayd_form(b"include /srv/a\\ b/p/*\n", dir),
        Some(Form::Legacy)
    );
    assert_eq!(
        displayd_form(b"include '\"/srv/a b/p\"/*'", dir),
        Some(Form::Scfg)
    );
    assert_eq!(displayd_form(b"include /srv/a\\ b/p/*\n\n", dir), None);
    assert_eq!(displayd_form(b"include /x/*\n", b"/x"), Some(Form::Plain));
    assert_eq!(Form::Plain.grammar(), None);
    assert_eq!(Form::Legacy.grammar(), Some(Grammar::Legacy));
    assert_eq!(Form::Scfg.grammar(), Some(Grammar::Scfg));
}

#[test]
fn a_generated_configuration_is_read_as_written_and_never_reported() {
    let tree = TempTree::new();
    let dir = "/srv/a b/p";
    tree.file(
        &format!("{dir}/one"),
        "profile one {\n output A mode preferred\n}\n",
    );
    let fs = RootFs::new(tree.root()).unwrap();
    let read = |text: &str, version: KanshiVersion, generated: Option<Form>| {
        tree.file(CONFIG, text);
        let reading = Reading {
            version,
            shown: "v".to_owned(),
            generated,
        };
        Kanshi::read(&fs, CONFIG, Some("/srv/a b"), &reading)
            .unwrap()
            .unwrap()
    };
    // The legacy line on kanshi 1.9: read as legacy, so it reaches the
    // profile, which 1.9 accepts.
    let legacy = "include /srv/a\\ b/p/*\n";
    let kanshi = read(legacy, V1_9, Some(Form::Legacy));
    assert_eq!(kanshi.refusals, []);
    assert_eq!(kanshi.includes[0].targets, [format!("{dir}/one")]);
    // The scfg line on kanshi 1.2: read as scfg; the profile is still read
    // by 1.2.
    let scfg = format!("include '\"{dir}\"/*'\n");
    let kanshi = read(&scfg, V1_2, Some(Form::Scfg));
    assert_eq!(kanshi.refusals.len(), 1);
    assert_eq!(kanshi.refusals[0].path, format!("{dir}/one"));
    // Nothing is reported against the generated file itself, even when it
    // reaches nothing.
    let kanshi = read("include /srv/a\\ b/none/*\n", V1_5, Some(Form::Legacy));
    assert_eq!(kanshi.refusals, []);
    let kanshi = read("include /x/*\n", V1_5, Some(Form::Plain));
    assert_eq!(kanshi.refusals, []);
    let kanshi = read("include /x/*\n", V1_5, None);
    assert_eq!(kanshi.refusals[0].message, "nothing matches '/x/*'");
    // A generated configuration keeps no differing reading.
    let kanshi = read("profile p {\n output A\\*B\n}\n", V1_2, Some(Form::Plain));
    assert_eq!(kanshi.differing, []);
}

#[test]
fn load_as_reads_one_release_line() {
    let tree = TempTree::new();
    tree.file(CONFIG, "profile p {\n output a mode preferred\n}\n");
    let fs = RootFs::new(tree.root()).unwrap();
    let old = Kanshi::load_as(&fs, CONFIG, None, V1_5).unwrap().unwrap();
    assert_eq!(
        old.refusals[0].message,
        "the output parameter 'mode preferred' needs kanshi 1.9.0 or newer; the installed kanshi is 1.5"
    );
    assert_eq!(
        Kanshi::load_as(&fs, CONFIG, None, V1_9).unwrap(),
        Kanshi::load(&fs, CONFIG, None).unwrap()
    );
    assert!(!Kanshi::load(&fs, CONFIG, None).unwrap().unwrap().refused());
    assert_eq!(Kanshi::load_as(&fs, "/nothing", None, V1_2).unwrap(), None);
}

/// The configuration `/srv/k/config` holding `text`, read as `version`.
fn profiles_as(tree: &TempTree, text: &str, version: KanshiVersion) -> Kanshi {
    tree.file("/srv/k/config", text);
    let fs = RootFs::new(tree.root()).unwrap();
    Kanshi::load_as(&fs, "/srv/k/config", Some("/srv/u"), version)
        .unwrap()
        .unwrap()
}

type Shape = (String, u32, String, Vec<(u32, String, bool, Vec<Setting>)>);

fn shapes(kanshi: &Kanshi) -> Vec<Shape> {
    kanshi
        .profiles
        .iter()
        .map(|p| {
            let outputs = p
                .outputs
                .iter()
                .map(|o| {
                    assert_eq!(o.path, p.path);
                    (o.line, o.criterion.clone(), o.flexible, o.settings.clone())
                })
                .collect();
            (p.path.clone(), p.line, p.name.clone(), outputs)
        })
        .collect()
}

#[test]
fn profiles_and_global_outputs_are_kept_in_reading_order() {
    use Setting::*;
    let tree = TempTree::new();
    tree.file(
        "/srv/k/p/b",
        "profile b {\n output X {\n  scale 2\n  enable\n }\n}\noutput Y alias $y\n",
    );
    let kanshi = profiles_as(
        &tree,
        "output \"Dell 1\" alias $d\ninclude /srv/k/p/*\nprofile a {\n output eDP-1 enable mode 1920x1080 position 0,0 scale 2 transform 90 adaptive_sync on\n output $d disable\n ...output * mode preferred\n}\nprofile {\n output HDMI-A-1 mode --custom 800x600@60 enable\n}\noutput Z enable\n",
        V1_9,
    );
    assert_eq!(kanshi.refusals, []);
    let globals: Vec<(String, u32, String, Option<String>)> = kanshi
        .globals
        .iter()
        .map(|g| (g.path.clone(), g.line, g.name.clone(), g.alias.clone()))
        .collect();
    assert_eq!(
        globals,
        [
            (
                "/srv/k/config".into(),
                1,
                "Dell 1".into(),
                Some("$d".into())
            ),
            ("/srv/k/p/b".into(), 7, "Y".into(), Some("$y".into())),
            ("/srv/k/config".into(), 11, "Z".into(), None),
        ]
    );
    assert_eq!(
        shapes(&kanshi),
        [
            (
                "/srv/k/p/b".into(),
                1,
                "b".into(),
                vec![(2, "X".into(), false, vec![Scale, Enable])]
            ),
            (
                "/srv/k/config".into(),
                3,
                "a".into(),
                vec![
                    (
                        4,
                        "eDP-1".into(),
                        false,
                        vec![Enable, Mode, Position, Scale, Transform, AdaptiveSync]
                    ),
                    (5, "$d".into(), false, vec![Disable]),
                    (6, "*".into(), true, vec![Mode]),
                ]
            ),
            (
                "/srv/k/config".into(),
                8,
                "<anonymous profile 1>".into(),
                vec![(9, "HDMI-A-1".into(), false, vec![Mode, Enable])]
            ),
        ]
    );
}

#[test]
fn the_legacy_grammar_keeps_profiles_too() {
    use Setting::*;
    let tree = TempTree::new();
    let kanshi = profiles_as(
        &tree,
        "profile a {\n output eDP-1 enable mode 1920x1080 scale 2\n output * disable\n}\n{\n output DP-1 position 0,0 transform normal\n}\n",
        V1_5,
    );
    assert_eq!(kanshi.refusals, []);
    assert_eq!(kanshi.globals, []);
    assert_eq!(
        shapes(&kanshi),
        [
            (
                "/srv/k/config".into(),
                1,
                "a".into(),
                vec![
                    (2, "eDP-1".into(), false, vec![Enable, Mode, Scale]),
                    (3, "*".into(), false, vec![Disable]),
                ]
            ),
            (
                "/srv/k/config".into(),
                5,
                "<anonymous profile 1>".into(),
                vec![(6, "DP-1".into(), false, vec![Position, Transform])]
            ),
        ]
    );
    // A refused file contributes no profile.
    let kanshi = profiles_as(&tree, "profile a {\n output eDP-1 bogus\n}\n", V1_5);
    assert!(kanshi.refused());
    assert_eq!(kanshi.profiles, []);
}
