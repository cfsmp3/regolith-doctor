//! Tests of the dnf model and the DNF checks.

use doctor_core::testutil::TempTree;
use doctor_core::{Context, RootFs};

use super::model::*;
use super::*;

fn fedora_tree() -> TempTree {
    let tree = TempTree::new();
    tree.file(
        "root/etc/os-release",
        "NAME=\"Fedora Linux\"\nID=fedora\nVERSION_ID=44\n",
    );
    tree.file("root/proc/sys/kernel/arch", "x86_64\n");
    tree
}

fn copr_repo(tree: &TempTree, baseurl: &str) {
    tree.file(
        "root/etc/yum.repos.d/_copr.repo",
        format!(
            "[copr:copr.fedorainfracloud.org:group_regolith:regolith-unstable]\nname=Regolith\nbaseurl={baseurl}\nenabled=1\ngpgcheck=1\ngpgkey=https://download.copr.fedorainfracloud.org/results/@regolith/regolith-unstable/pubkey.gpg\n"
        ),
    );
}

fn run<C: Check>(tree: &TempTree, check: C) -> Vec<Finding> {
    let cx = Context::new(RootFs::new(tree.path("root")).unwrap());
    check.run(&cx).unwrap()
}

#[test]
fn ini_rules() {
    let ini = parse_ini(
        "# comment\n; another\n  # indented comment\n[a]\nk = v \r\nk2: bad\n[b]\nx=1\nx=2\n[a]\nk=w\n",
    );
    assert_eq!(ini.error, Some((6, "no-equals")));
    let a: Vec<&IniSection> = ini.sections.iter().filter(|s| s.name == "a").collect();
    assert_eq!(a.len(), 2);
    let merged = merged_entries(ini.sections.iter());
    assert!(merged.contains(&("k".to_owned(), "w".to_owned(), 11)));
    assert!(merged.contains(&("x".to_owned(), "2".to_owned(), 9)));
}

#[test]
fn ini_no_section_error() {
    let ini = parse_ini("stray line\n[a]\nx=1\n");
    assert_eq!(ini.error, Some((1, "no-section")));
}

#[test]
fn booleans_and_invalid_values() {
    for (text, want) in [
        ("1", Some(true)),
        ("On", Some(true)),
        ("TRUE", Some(true)),
        ("0", Some(false)),
        ("No", Some(false)),
        ("maybe", None),
        ("2", None),
        ("", None),
    ] {
        assert_eq!(parse_bool(text), want, "{text}");
    }
}

#[test]
fn variable_expansion() {
    let vars: std::collections::BTreeMap<String, String> = [
        ("releasever".to_owned(), "44".to_owned()),
        ("basearch".to_owned(), "x86_64".to_owned()),
    ]
    .into_iter()
    .collect();
    assert_eq!(
        expand("fedora-$releasever-$basearch/", &vars),
        "fedora-44-x86_64/"
    );
    assert_eq!(expand("${releasever}-$unknown", &vars), "44-$unknown");
    assert_eq!(expand("\\$releasever", &vars), "$releasever");
    assert_eq!(expand("${missing:-x}", &vars), "${missing:-x}");
}

#[test]
fn glob_matching() {
    assert!(glob_match("*", "anything"));
    assert!(glob_match("copr:*regolith*", "copr:x:group_regolith:y"));
    assert!(glob_match("a?c", "abc"));
    assert!(!glob_match("a?c", "ac"));
    assert!(!glob_match(" id ", "id"));
}

#[test]
fn clean_copr_repo_reports_nothing() {
    let tree = fedora_tree();
    copr_repo(
        &tree,
        "https://download.copr.fedorainfracloud.org/results/@regolith/regolith-unstable/fedora-$releasever-$basearch/",
    );
    assert!(run(&tree, NoPackages).is_empty());
    assert!(run(&tree, SwitchedOff).is_empty());
    assert!(run(&tree, Signatures).is_empty());
    assert!(run(&tree, Competing).is_empty());
    assert!(run(&tree, Unreadable).is_empty());
}

#[test]
fn pinned_release_is_other_release_with_a_command_fix() {
    let tree = fedora_tree();
    copr_repo(
        &tree,
        "https://download.copr.fedorainfracloud.org/results/@regolith/regolith-unstable/fedora-43-$basearch/",
    );
    let cx = Context::new(RootFs::new(tree.path("root")).unwrap());
    let proposals = NoPackages.fixes(&cx).unwrap();
    assert_eq!(proposals.len(), 1);
    let finding = &proposals[0].finding;
    assert_eq!(finding.severity, Severity::Error);
    assert_eq!(finding.evidence[0].note.as_deref(), Some("other-release"));
    let Repair::Command(command) = &proposals[0].repair else {
        panic!("expected a command repair: {:?}", proposals[0].repair);
    };
    assert!(command.command.contains(".baseurl="), "{}", command.command);
    assert!(command.command.contains("fedora-$releasever-$basearch"));
    assert!(command.undo.as_deref().unwrap().contains("unsetopt"));
}

#[test]
fn disabled_repo_is_switched_off() {
    let tree = fedora_tree();
    copr_repo(
        &tree,
        "https://download.copr.fedorainfracloud.org/results/@regolith/regolith-unstable/fedora-$releasever-$basearch/",
    );
    tree.file(
        "root/etc/dnf/repos.override.d/99-config_manager.repo",
        "[copr:copr.fedorainfracloud.org:group_regolith:regolith-unstable]\nenabled=0\n",
    );
    let findings = run(&tree, SwitchedOff);
    assert_eq!(findings.len(), 1);
    assert_eq!(findings[0].evidence[0].note.as_deref(), Some("override"));
    assert_eq!(
        findings[0].evidence[0].path.as_deref(),
        Some("/etc/dnf/repos.override.d/99-config_manager.repo")
    );
}

#[test]
fn parse_error_reports_only_dnf_005() {
    let tree = fedora_tree();
    copr_repo(
        &tree,
        "https://download.copr.fedorainfracloud.org/results/@regolith/regolith-unstable/fedora-43-x86_64/",
    );
    tree.file(
        "root/etc/yum.repos.d/broken.repo",
        "no header here\n[x]\ny=1\n",
    );
    let findings = run(&tree, Unreadable);
    assert_eq!(findings.len(), 1);
    assert_eq!(findings[0].severity, Severity::Error);
    assert_eq!(findings[0].evidence[0].note.as_deref(), Some("no-section"));
    assert_eq!(findings[0].evidence[0].line, Some(1));
    assert!(run(&tree, NoPackages).is_empty());
    assert!(run(&tree, Competing).is_empty());
}

#[test]
fn non_fedora_reports_nothing() {
    let tree = TempTree::new();
    tree.file("root/etc/os-release", "ID=ubuntu\nVERSION_CODENAME=noble\n");
    tree.file(
        "root/etc/yum.repos.d/broken.repo",
        "no header here\n[x]\ny=1\n",
    );
    assert!(run(&tree, Unreadable).is_empty());
}

#[test]
fn regolith_item_identification() {
    let copr = crate::data::copr();
    let item = regolith_item(
        "https://DOWNLOAD.copr.fedorainfracloud.org/results/@regolith/regolith-unstable/fedora-44-x86_64/",
        copr,
    )
    .unwrap();
    assert_eq!(item.project, "regolith-unstable");
    assert_eq!(item.chroot, "fedora-44-x86_64");
    let item = regolith_item(
        "https://packages.redhat.com/api/pulp-content/public-copr/@regolith/regolith/fedora-45-aarch64/",
        copr,
    )
    .unwrap();
    assert_eq!(item.project, "regolith");
    assert!(
        regolith_item(
            "https://download.copr.fedorainfracloud.org/results/@someoneelse/x/fedora-44-x86_64/",
            copr
        )
        .is_none()
    );
    assert!(
        regolith_item(
            "https://example.com/results/@regolith/regolith/fedora-44-x86_64/",
            copr
        )
        .is_none()
    );
}

#[test]
fn assignment_before_any_section_is_no_section() {
    let ini = parse_ini("# comment\n\nstray=1\n[x]\nbad\n");
    assert_eq!(ini.error, Some((3, "no-section")));
    assert_eq!(ini.sections.len(), 1);
    assert!(ini.sections[0].entries.is_empty());
}

#[test]
fn unexpanded_or_empty_variables_are_bad_path() {
    for segment in [
        "$missing",
        "${missing}",
        "$releasever_extra",
        "\\$releasever",
        "$releasever_major",
    ] {
        let tree = fedora_tree();
        copr_repo(
            &tree,
            &format!(
                "https://download.copr.fedorainfracloud.org/results/@regolith/regolith-unstable/fedora-{segment}-$basearch/"
            ),
        );
        let findings = run(&tree, NoPackages);
        assert_eq!(findings.len(), 1, "{segment}");
        assert_eq!(
            findings[0].evidence[0].note.as_deref(),
            Some("bad-path"),
            "{segment}"
        );
    }
}

#[test]
fn one_repository_spanning_channels_is_channels() {
    let tree = fedora_tree();
    copr_repo(
        &tree,
        "https://download.copr.fedorainfracloud.org/results/@regolith/regolith-unstable/fedora-$releasever-$basearch/, https://download.copr.fedorainfracloud.org/results/@regolith/regolith-testing/fedora-$releasever-$basearch/",
    );
    let findings = run(&tree, Competing);
    assert_eq!(findings.len(), 1);
    assert_eq!(findings[0].evidence[0].note.as_deref(), Some("channels"));
}

#[test]
fn same_project_finding_goes_on_the_later_id_in_byte_order() {
    let tree = fedora_tree();
    let url = "https://download.copr.fedorainfracloud.org/results/@regolith/regolith-unstable";
    tree.file(
        "root/etc/yum.repos.d/a.repo",
        format!("[z]\nbaseurl={url}/fedora-$releasever-$basearch/\npkg_gpgcheck=1\ngpgkey={url}/pubkey.gpg\n"),
    );
    tree.file(
        "root/etc/yum.repos.d/z.repo",
        format!("[A]\nbaseurl={url}/fedora-$releasever-$basearch/\npkg_gpgcheck=1\ngpgkey={url}/pubkey.gpg\n"),
    );
    let findings = run(&tree, Competing);
    assert_eq!(findings.len(), 1);
    assert_eq!(
        findings[0].evidence[0].note.as_deref(),
        Some("same-project")
    );
    assert_eq!(
        findings[0].evidence[0].path.as_deref(),
        Some("/etc/yum.repos.d/a.repo")
    );
}

fn disabled_repo_fix(tree: &TempTree) -> Repair {
    tree.file(
        "root/etc/yum.repos.d/_copr.repo",
        "[copr:regolith]\nbaseurl=https://download.copr.fedorainfracloud.org/results/@regolith/regolith-unstable/fedora-$releasever-$basearch/\nenabled=0\n",
    );
    let cx = Context::new(RootFs::new(tree.path("root")).unwrap());
    let proposals = SwitchedOff.fixes(&cx).unwrap();
    assert_eq!(proposals.len(), 1);
    proposals.into_iter().next().unwrap().repair
}

#[test]
fn later_override_blocks_only_with_a_counted_value() {
    let tree = fedora_tree();
    tree.file(
        "root/etc/dnf/repos.override.d/zz.repo",
        "[copr:*]\nenabled=maybe\n",
    );
    assert!(matches!(disabled_repo_fix(&tree), Repair::Command(_)));
    let tree = fedora_tree();
    tree.file(
        "root/etc/dnf/repos.override.d/zz.repo",
        "[copr:*]\nenabled=0\n",
    );
    assert!(matches!(disabled_repo_fix(&tree), Repair::None));
}

#[test]
fn undo_restores_an_empty_manager_value() {
    let tree = fedora_tree();
    tree.file(
        "root/etc/yum.repos.d/_copr.repo",
        "[check]\nbaseurl=https://download.copr.fedorainfracloud.org/results/@regolith/regolith-unstable/fedora-$releasever-$basearch/\npkg_gpgcheck=1\n",
    );
    tree.file(
        "root/etc/dnf/repos.override.d/99-config_manager.repo",
        "[*]\ngpgkey=\n",
    );
    let cx = Context::new(RootFs::new(tree.path("root")).unwrap());
    let proposals = Signatures.fixes(&cx).unwrap();
    assert_eq!(proposals.len(), 1);
    let Repair::Command(command) = &proposals[0].repair else {
        panic!("expected a command repair: {:?}", proposals[0].repair);
    };
    assert_eq!(
        command.undo.as_deref(),
        Some("sudo dnf config-manager setopt check.gpgkey=")
    );
}

const UNSTABLE: &str =
    "https://download.copr.fedorainfracloud.org/results/@regolith/regolith-unstable";

fn check_repo(tree: &TempTree, extra: &str) {
    tree.file(
        "root/etc/yum.repos.d/check.repo",
        format!("[check]\nbaseurl={UNSTABLE}/fedora-$releasever-$basearch/\ngpgkey={UNSTABLE}/pubkey.gpg\n{extra}"),
    );
}

#[test]
fn header_with_trailing_blanks_is_a_section() {
    let ini = parse_ini("[check] \t\nx=1\n[ spaced ]\n");
    assert_eq!(ini.error, None);
    assert_eq!(ini.sections[0].name, "check");
    assert_eq!(ini.sections[1].name, " spaced ");
}

#[test]
fn override_sections_merge_at_the_first_of_a_name() {
    let tree = fedora_tree();
    check_repo(&tree, "pkg_gpgcheck=1\n");
    tree.file(
        "root/etc/dnf/repos.override.d/20.repo",
        "[*]\nenabled=0\n[check]\nenabled=1\n[*]\nenabled=0\n",
    );
    assert!(run(&tree, SwitchedOff).is_empty());
    assert!(run(&tree, NoPackages).is_empty());
}

#[test]
fn invalid_repository_gpgcheck_inherits_main() {
    for (main, want) in [(None, Some(1)), (Some("pkg_gpgcheck=True"), None)] {
        let tree = fedora_tree();
        check_repo(&tree, "pkg_gpgcheck=1\npkg_gpgcheck=maybe\n");
        if let Some(main) = main {
            tree.file(
                "root/usr/share/dnf5/libdnf.conf.d/20-fedora-defaults.conf",
                format!("[main]\n{main}\n"),
            );
        }
        let findings = run(&tree, Signatures);
        assert_eq!(
            findings.first().and_then(|f| f.evidence[0].line),
            want,
            "{main:?}"
        );
    }
}

#[test]
fn main_dropins_order_by_name_across_directories() {
    let tree = fedora_tree();
    check_repo(&tree, "");
    tree.file(
        "root/etc/dnf/libdnf5.conf.d/10-etc.conf",
        "[main]\ngpgcheck=1\n",
    );
    tree.file(
        "root/usr/share/dnf5/libdnf.conf.d/90-usr.conf",
        "[main]\npkg_gpgcheck=0\n",
    );
    let findings = run(&tree, Signatures);
    assert_eq!(findings.len(), 1);
    assert_eq!(
        findings[0].evidence[0].path.as_deref(),
        Some("/usr/share/dnf5/libdnf.conf.d/90-usr.conf")
    );
    // A same-named /etc file hides the /usr/share one entirely.
    tree.file("root/etc/dnf/libdnf5.conf.d/90-usr.conf", "");
    let findings = run(&tree, Signatures);
    assert!(findings.is_empty(), "{findings:?}");
}

#[test]
fn main_parse_error_is_dnf_005() {
    let tree = fedora_tree();
    copr_repo(&tree, &format!("{UNSTABLE}/fedora-43-x86_64/"));
    tree.file("root/etc/dnf/dnf.conf", "# comment\n[main]\nbroken\n");
    let findings = run(&tree, Unreadable);
    assert_eq!(findings.len(), 1);
    assert_eq!(
        findings[0].evidence[0].path.as_deref(),
        Some("/etc/dnf/dnf.conf")
    );
    assert_eq!(findings[0].evidence[0].line, Some(3));
    assert!(run(&tree, NoPackages).is_empty());
}

#[test]
fn missing_release_is_empty_and_pinned_repo_is_reported() {
    let tree = TempTree::new();
    tree.file("root/etc/os-release", "ID=fedora\n");
    tree.file("root/proc/sys/kernel/arch", "x86_64\n");
    copr_repo(&tree, &format!("{UNSTABLE}/fedora-43-x86_64/"));
    let findings = run(&tree, NoPackages);
    assert_eq!(findings.len(), 1);
    assert_eq!(
        findings[0].evidence[0].note.as_deref(),
        Some("other-release")
    );
}

#[test]
fn key_url_compares_only_the_host_without_case() {
    for (key, reported) in [
        (
            format!(
                "{}/pubkey.gpg",
                UNSTABLE.replace("download.copr", "DOWNLOAD.COPR")
            ),
            false,
        ),
        (format!("{}/PUBKEY.GPG", UNSTABLE), true),
        (
            format!("{}/pubkey.gpg", UNSTABLE.replace("/results/", "/RESULTS/")),
            true,
        ),
    ] {
        let tree = fedora_tree();
        tree.file(
            "root/etc/yum.repos.d/check.repo",
            format!("[check]\nbaseurl={UNSTABLE}/fedora-$releasever-$basearch/\npkg_gpgcheck=1\ngpgkey={key}\n"),
        );
        assert_eq!(!run(&tree, Signatures).is_empty(), reported, "{key}");
    }
}

#[test]
fn repeated_reposdir_does_not_shadow_itself() {
    let tree = fedora_tree();
    check_repo(&tree, "pkg_gpgcheck=1\n");
    tree.file(
        "root/etc/dnf/dnf.conf",
        "[main]\nreposdir=/etc/yum.repos.d,/etc/yum.repos.d\n",
    );
    assert!(run(&tree, Competing).is_empty());
}

#[test]
fn reposdir_spellings_name_one_directory() {
    for spelling in [
        "/etc/yum.repos.d/",
        "/etc/yum.repos.d/.",
        "/etc//yum.repos.d",
        "/etc/yum.repos.d/../yum.repos.d",
        "/../etc/yum.repos.d",
    ] {
        let tree = fedora_tree();
        tree.file(
            "root/etc/yum.repos.d/check.repo",
            format!("[check]\nbaseurl={UNSTABLE}/fedora-43-x86_64/\npkg_gpgcheck=1\ngpgkey={UNSTABLE}/pubkey.gpg\n"),
        );
        tree.file(
            "root/etc/dnf/dnf.conf",
            format!("[main]\nreposdir={spelling},/etc/yum.repos.d\n"),
        );
        assert!(run(&tree, Competing).is_empty(), "{spelling}");
        let findings = run(&tree, NoPackages);
        assert_eq!(findings.len(), 1, "{spelling}");
        assert_eq!(
            findings[0].evidence[0].path.as_deref(),
            Some("/etc/yum.repos.d/check.repo"),
            "{spelling}"
        );
    }
    let tree = fedora_tree();
    let fs = RootFs::new(tree.path("root")).unwrap();
    assert_eq!(normal_directory(&fs, "/").unwrap().as_deref(), Some("/"));
    assert_eq!(in_directory("/", "x.repo"), "/x.repo");
    assert_eq!(
        normal_directory(&fs, "relative/./dir//")
            .unwrap()
            .as_deref(),
        Some("/relative/dir")
    );
}

#[test]
fn dotdot_after_a_link_leaves_the_link_target() {
    let tree = fedora_tree();
    tree.dir("root/srv/inside/sub");
    tree.link("root/alias", "/srv/inside");
    tree.link("root/srv/inside/rel", "sub");
    tree.file("root/plain", "x\n");
    let fs = RootFs::new(tree.path("root")).unwrap();
    let normal = |path: &str| normal_directory(&fs, path).unwrap();
    assert_eq!(normal("/alias/../repos").as_deref(), Some("/srv/repos"));
    assert_eq!(normal("/alias/rel/../x").as_deref(), Some("/srv/inside/x"));
    assert_eq!(normal("/alias/rel/..").as_deref(), Some("/srv/inside"));
    // Without a `..` behind it, a link name stays as written.
    assert_eq!(normal("/alias/repos").as_deref(), Some("/alias/repos"));
    // The path before a `..` must be a directory that exists.
    assert_eq!(normal("/missing/../etc"), None);
    assert_eq!(normal("/plain/../etc"), None);
    tree.link("root/loop", "/loop");
    assert!(normal_directory(&fs, "/loop/../etc").is_err());
}

#[test]
fn reposdir_and_varsdir_follow_a_link_before_dotdot() {
    let tree = fedora_tree();
    tree.dir("root/srv/inside");
    tree.link("root/alias", "/srv/inside");
    tree.file(
        "root/etc/dnf/dnf.conf",
        "[main]\nreposdir=/alias/../repos\n",
    );
    tree.file(
        "root/srv/repos/check.repo",
        format!("[check]\nbaseurl={UNSTABLE}/fedora-43-x86_64/\ngpgkey={UNSTABLE}/pubkey.gpg\npkg_gpgcheck=1\n"),
    );
    tree.file("root/repos/check.repo", "[check]\nbroken\n");
    assert!(run(&tree, Unreadable).is_empty());
    let findings = run(&tree, NoPackages);
    assert_eq!(findings.len(), 1);
    assert_eq!(
        findings[0].evidence[0].path.as_deref(),
        Some("/srv/repos/check.repo")
    );

    let tree = fedora_tree();
    tree.dir("root/srv/inside");
    tree.link("root/alias", "/srv/inside");
    tree.file("root/etc/dnf/dnf.conf", "[main]\nvarsdir=/alias/../vars\n");
    tree.file("root/srv/vars/releasever", "43\n");
    tree.file("root/vars/releasever", "44\n");
    tree.file(
        "root/etc/yum.repos.d/check.repo",
        format!("[check]\nbaseurl={UNSTABLE}/fedora-44-x86_64/\ngpgkey={UNSTABLE}/pubkey.gpg\npkg_gpgcheck=1\n"),
    );
    let findings = run(&tree, NoPackages);
    assert_eq!(findings.len(), 1);
    assert_eq!(
        findings[0].evidence[1].path.as_deref(),
        Some("/srv/vars/releasever")
    );
}

#[test]
fn varsdir_link_loop_fails_only_checks_that_read_variables() {
    let tree = fedora_tree();
    tree.link("root/loop", "/loop");
    tree.file("root/etc/dnf/dnf.conf", "[main]\nvarsdir=/loop/../vars\n");
    check_repo(&tree, "pkg_gpgcheck=1\n");
    let cx = Context::new(RootFs::new(tree.path("root")).unwrap());
    assert!(Unreadable.run(&cx).unwrap().is_empty());
    assert!(NoPackages.run(&cx).is_err());
    assert!(crate::env::UnsupportedPlatform.run(&cx).is_err());
}

#[test]
fn repeated_key_keeps_its_first_position() {
    for (extra, off) in [
        ("pkg_gpgcheck=1\ngpgcheck=0\npkg_gpgcheck=1\n", true),
        ("gpgcheck=1\npkg_gpgcheck=0\ngpgcheck=1\n", true),
        ("gpgcheck=0\npkg_gpgcheck=1\ngpgcheck=0\n", false),
    ] {
        let tree = fedora_tree();
        check_repo(&tree, extra);
        let findings = run(&tree, Signatures);
        assert_eq!(findings.len(), usize::from(off), "{extra}");
        if off {
            assert_eq!(findings[0].evidence[0].line, Some(5), "{extra}");
        }
        let tree = fedora_tree();
        check_repo(&tree, "pkg_gpgcheck=1\n");
        tree.file(
            "root/etc/dnf/repos.override.d/20-check.repo",
            format!("[check]\n{extra}"),
        );
        let findings = run(&tree, Signatures);
        assert_eq!(findings.len(), usize::from(off), "override {extra}");
        if off {
            assert_eq!(findings[0].evidence[0].line, Some(3), "override {extra}");
        }
    }
}

#[test]
fn second_evidence_is_the_file_of_the_part_that_differs() {
    for (pinned, second) in [
        ("fedora-44-x86_64", "/etc/dnf/vars/basearch"),
        ("fedora-43-aarch64", "/etc/dnf/vars/releasever"),
        ("fedora-43-x86_64", "/etc/dnf/vars/releasever"),
    ] {
        let tree = fedora_tree();
        tree.file("root/etc/dnf/vars/releasever", "44\n");
        tree.file("root/etc/dnf/vars/basearch", "aarch64\n");
        tree.file(
            "root/etc/yum.repos.d/check.repo",
            format!("[check]\nbaseurl={UNSTABLE}/{pinned}/\ngpgkey={UNSTABLE}/pubkey.gpg\npkg_gpgcheck=1\n"),
        );
        let findings = run(&tree, NoPackages);
        assert_eq!(findings.len(), 1, "{pinned}");
        assert_eq!(
            findings[0].evidence[1].path.as_deref(),
            Some(second),
            "{pinned}"
        );
    }
}

#[test]
fn header_tail_comment_and_errors() {
    for header in [
        "[check] # c",
        "[check] ; c",
        "[check]#c",
        "  [check]\t; c",
        "[check] # x ] y",
    ] {
        let ini = parse_ini(&format!("{header}\nenabled=0\n"));
        assert_eq!(ini.error, None, "{header}");
        assert_eq!(ini.sections[0].name, "check", "{header}");
    }
    // The first `]` closes the header; text behind it is an error.
    for header in ["[check]junk", "[check", "[a=b", "[ch]eck]", "[check]]"] {
        assert_eq!(
            parse_ini(&format!("{header}\nx=1\n")).error,
            Some((1, "no-section")),
            "{header}"
        );
        assert_eq!(
            parse_ini(&format!("[ok]\n{header}\nx=1\n")).error,
            Some((2, "no-equals")),
            "{header}"
        );
    }
}

#[test]
fn empty_key_query_or_fragment_is_absent() {
    for suffix in ["?", "#", "?#"] {
        let tree = fedora_tree();
        tree.file(
            "root/etc/yum.repos.d/check.repo",
            format!("[check]\nbaseurl={UNSTABLE}/fedora-$releasever-$basearch/\npkg_gpgcheck=1\ngpgkey={UNSTABLE}/pubkey.gpg{suffix}\n"),
        );
        assert!(run(&tree, Signatures).is_empty(), "{suffix}");
    }
    let url = Url::parse("https://h/p?#").unwrap();
    assert_eq!((url.query, url.fragment), (None, None));
}

#[test]
fn indented_header_is_a_section() {
    let ini = parse_ini("  [check]\nbaseurl=a\n\t[other]\nx=1\n  [ spaced ]\n");
    assert_eq!(ini.error, None);
    let names: Vec<&str> = ini.sections.iter().map(|s| s.name.as_str()).collect();
    assert_eq!(names, ["check", "other", " spaced "]);
    assert_eq!(ini.sections[0].entries[0].1, "a");
    // Other indented lines still carry the previous value on, and one with
    // no key before it in its section is an error.
    let ini = parse_ini("[a]\nbaseurl=x\n  enabled=0\n");
    assert_eq!(ini.sections[0].entries[0].1, "x\nenabled=0");
    assert_eq!(parse_ini("[a]\n  k=v\n").error, Some((2, "no-equals")));
}

#[test]
fn unrelated_variable_does_not_fail_env_001_or_dnf_005() {
    let tree = fedora_tree();
    tree.link("root/etc/dnf/vars/unrelated", "/etc/dnf/vars/unrelated");
    let cx = Context::new(RootFs::new(tree.path("root")).unwrap());
    assert!(crate::env::UnsupportedPlatform.run(&cx).unwrap().is_empty());
    tree.file("root/etc/yum.repos.d/check.repo", "[check]\nbroken\n");
    let findings = run(&tree, Unreadable);
    assert_eq!(findings.len(), 1);
    assert_eq!(findings[0].evidence[0].line, Some(2));
    // DNF-001 reads nothing more while dnf would load no repository.
    assert!(run(&tree, NoPackages).is_empty());
    // Without the parse error DNF-001 expands repositories, so it does read
    // every variables file.
    check_repo(&tree, "pkg_gpgcheck=1\n");
    assert!(NoPackages.run(&cx).is_err());
}

#[test]
fn needed_release_variable_fails_env_001_only_where_needed() {
    let tree = fedora_tree();
    tree.link("root/etc/dnf/vars/releasever", "/etc/dnf/vars/releasever");
    tree.file("root/etc/yum.repos.d/check.repo", "[check]\nbroken\n");
    let cx = Context::new(RootFs::new(tree.path("root")).unwrap());
    assert!(crate::env::UnsupportedPlatform.run(&cx).is_err());
    assert_eq!(run(&tree, Unreadable).len(), 1);
}

#[test]
fn url_parts() {
    // Userinfo and port never become part of the host.
    let url = Url::parse("https://user:pw@Host.Example:443/a/b?q=1#f").unwrap();
    assert_eq!(url.host, "Host.Example");
    assert_eq!(url.path, "/a/b");
    assert_eq!(url.query, Some("q=1"));
    assert_eq!(url.fragment, Some("f"));
    let url = Url::parse("http://a@b@[::1]:80/x").unwrap();
    assert_eq!((url.host, url.path), ("[::1]", "/x"));
    assert!(Url::parse("http://[::1]x/x").is_none());
    assert!(Url::parse("download.copr.fedorainfracloud.org/results/").is_none());
    assert!(Url::parse("1http://h/x").is_none());
    assert!(Url::parse("https:///results/").is_none());
    assert!(Url::parse("https://user@/results/").is_none());
    assert!(Url::parse("https://:443/results/").is_none());
}

#[test]
fn regolith_item_ignores_port_and_userinfo() {
    let copr = crate::data::copr();
    // Userinfo without a password, a mixed-case host and the default port.
    let user_host_port = format!("{}@{}:443", "reader", "DOWNLOAD.copr.fedorainfracloud.org");
    for authority in [
        "download.copr.fedorainfracloud.org:443",
        "reader:secret@download.copr.fedorainfracloud.org",
        user_host_port.as_str(),
    ] {
        let item = regolith_item(
            &format!("https://{authority}/results/@regolith/regolith-unstable/fedora-43-x86_64/"),
            copr,
        )
        .unwrap();
        assert_eq!(item.project, "regolith-unstable");
        assert_eq!(item.chroot, "fedora-43-x86_64");
    }
    // The query is not part of the path.
    let item = regolith_item(
        "https://download.copr.fedorainfracloud.org/results/@regolith/regolith/fedora-44-x86_64?x=1",
        copr,
    )
    .unwrap();
    assert_eq!(item.chroot, "fedora-44-x86_64");
    // A host that only starts with the COPR host is another host.
    assert!(regolith_item(
        "https://download.copr.fedorainfracloud.org.example/results/@regolith/regolith/fedora-44-x86_64/",
        copr
    )
    .is_none());
}

#[test]
fn key_url_ignores_port_and_userinfo() {
    for authority in [
        "download.copr.fedorainfracloud.org:443",
        "reader:secret@download.copr.fedorainfracloud.org",
    ] {
        let tree = fedora_tree();
        let base = UNSTABLE.replace("download.copr.fedorainfracloud.org", authority);
        tree.file(
            "root/etc/yum.repos.d/check.repo",
            format!("[check]\nbaseurl={base}/fedora-$releasever-$basearch/\npkg_gpgcheck=1\ngpgkey={base}/pubkey.gpg\n"),
        );
        assert!(run(&tree, Signatures).is_empty(), "{authority}");
        assert!(run(&tree, NoPackages).is_empty(), "{authority}");
    }
}

#[test]
fn form_feed_is_not_a_list_separator() {
    assert_eq!(
        split_list("/one\u{c}/two,/three /four\t/five\n/six"),
        ["/one\u{c}/two", "/three", "/four", "/five", "/six"]
    );
}

/// `(severity, note, path, line)` of each DNF-003 finding.
fn signature_findings(tree: &TempTree) -> Vec<(Severity, String, String, Option<u32>)> {
    run(tree, Signatures)
        .iter()
        .map(|f| {
            let e = &f.evidence[0];
            (
                f.severity,
                e.note.clone().unwrap_or_default(),
                e.path.clone().unwrap_or_default(),
                e.line,
            )
        })
        .collect()
}

#[test]
fn sslverify_off_on_a_regolith_repository_is_a_warning_with_a_command() {
    let tree = fedora_tree();
    check_repo(&tree, "pkg_gpgcheck=1\nsslverify=0\n");
    assert_eq!(
        signature_findings(&tree),
        [(
            Severity::Warning,
            "sslverify-off".to_owned(),
            "/etc/yum.repos.d/check.repo".to_owned(),
            Some(5)
        )]
    );
    let cx = Context::new(RootFs::new(tree.path("root")).unwrap());
    let proposals = Signatures.fixes(&cx).unwrap();
    let Repair::Command(command) = &proposals[0].repair else {
        panic!("expected a command repair: {:?}", proposals[0].repair);
    };
    assert_eq!(
        command.command,
        "sudo dnf config-manager setopt check.sslverify=1"
    );
    assert_eq!(
        command.undo.as_deref(),
        Some("sudo dnf config-manager unsetopt check.sslverify")
    );
    // Signature checking off as well: both findings.
    check_repo(&tree, "pkg_gpgcheck=0\nsslverify=false\n");
    let notes: Vec<String> = signature_findings(&tree)
        .into_iter()
        .map(|(_, note, _, _)| note)
        .collect();
    assert_eq!(notes, ["sslverify-off", "off"]);
    // A disabled repository is not judged.
    check_repo(&tree, "pkg_gpgcheck=1\nsslverify=0\nenabled=0\n");
    assert!(run(&tree, Signatures).is_empty());
}

#[test]
fn sslverify_inherits_main_and_overrides_win() {
    // Off in the main configuration and not set by the repository.
    let tree = fedora_tree();
    check_repo(&tree, "pkg_gpgcheck=1\n");
    tree.file("root/etc/dnf/dnf.conf", "[main]\nsslverify=no\n");
    assert_eq!(
        signature_findings(&tree),
        [(
            Severity::Warning,
            "sslverify-off".to_owned(),
            "/etc/dnf/dnf.conf".to_owned(),
            Some(2)
        )]
    );
    // The repository's own valid value wins over the main one; an invalid
    // one leaves the main value in force.
    check_repo(&tree, "pkg_gpgcheck=1\nsslverify=1\n");
    assert!(run(&tree, Signatures).is_empty());
    check_repo(&tree, "pkg_gpgcheck=1\nsslverify=maybe\n");
    assert_eq!(signature_findings(&tree).len(), 1);
    // An override turns it back on; the command's own override does too.
    check_repo(&tree, "pkg_gpgcheck=1\nsslverify=0\n");
    tree.file(
        "root/etc/dnf/repos.override.d/99-config_manager.repo",
        "[check]\nsslverify=1\n",
    );
    assert!(run(&tree, Signatures).is_empty());
    // An override that sorts later and turns it off blocks the command.
    tree.file(
        "root/etc/dnf/repos.override.d/zz.repo",
        "[check]\nsslverify=0\n",
    );
    let cx = Context::new(RootFs::new(tree.path("root")).unwrap());
    let proposals = Signatures.fixes(&cx).unwrap();
    assert_eq!(proposals.len(), 1);
    assert!(matches!(proposals[0].repair, Repair::None));
    assert_eq!(
        proposals[0].finding.evidence[0].path.as_deref(),
        Some("/etc/dnf/repos.override.d/zz.repo")
    );
    // The fix names the file instead.
    let fix = &proposals[0].finding.fixes[0].summary;
    assert!(fix.contains("zz.repo sorts after"), "{fix}");
}

#[test]
fn repositories_with_overrides_and_main_values_as_written() {
    let tree = fedora_tree();
    copr_repo(
        &tree,
        "https://download.copr.fedorainfracloud.org/results/@regolith/regolith-unstable/fedora-$releasever-$basearch/",
    );
    tree.file(
        "root/etc/yum.repos.d/fedora.repo",
        "[fedora]\nname=Fedora $releasever - $basearch\nmetalink=https://mirrors.fedoraproject.org/metalink?repo=fedora-$releasever&arch=$basearch\nenabled=1\ngpgcheck=1\ngpgkey=file:///etc/pki/rpm-gpg/RPM-GPG-KEY-fedora-$releasever-$basearch\n\n[fedora-debuginfo]\nenabled=0\n",
    )
    .file("root/etc/dnf/dnf.conf", "[main]\nsslverify=0\n")
    .file(
        "root/etc/dnf/repos.override.d/99-config_manager.repo",
        "[copr:copr.fedorainfracloud.org:group_regolith:regolith-unstable]\nenabled=0\n",
    );
    let cx = Context::new(RootFs::new(tree.path("root")).unwrap());
    assert!(reads_repositories(&cx.fs).unwrap());
    let repos = repositories(&cx).unwrap().unwrap();
    let copr = &repos[0];
    assert_eq!(
        copr,
        &Repository {
            id: "copr:copr.fedorainfracloud.org:group_regolith:regolith-unstable".into(),
            enabled: false,
            baseurl: vec![
                "https://download.copr.fedorainfracloud.org/results/@regolith/regolith-unstable/fedora-$releasever-$basearch/".into()
            ],
            gpgcheck: true,
            gpgkey: vec![
                "https://download.copr.fedorainfracloud.org/results/@regolith/regolith-unstable/pubkey.gpg".into()
            ],
            sslverify: false,
            regolith: true,
        }
    );
    assert_eq!(repos[1].id, "fedora");
    assert_eq!(
        repos[1].gpgkey,
        ["file:///etc/pki/rpm-gpg/RPM-GPG-KEY-fedora-$releasever-$basearch"]
    );
    assert!(repos[1].enabled && !repos[1].regolith);
    // No gpgcheck anywhere: the built-in default, off.
    assert!(!repos[2].enabled && !repos[2].gpgcheck);

    // A file dnf refuses to read: dnf loads no repository at all.
    tree.file("root/etc/yum.repos.d/broken.repo", "enabled=1\n");
    assert_eq!(repositories(&cx).unwrap(), Some(Vec::new()));

    // The RHEL family's dnf configuration is not read.
    tree.file(
        "root/etc/os-release",
        "ID=rocky\nID_LIKE=\"rhel centos fedora\"\nVERSION_ID=10\n",
    );
    assert!(!reads_repositories(&cx.fs).unwrap());
    assert_eq!(repositories(&cx).unwrap(), None);
}
