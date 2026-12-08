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
