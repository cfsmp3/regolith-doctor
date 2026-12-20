use doctor_core::testutil::TempTree;
use doctor_core::{Context, ExitStatus, RootFs};

use super::*;

const STATUS: &str = "var/lib/dpkg/status";
const REGOLITH_LIST: &str = "etc/apt/sources.list.d/regolith.list";
const LIST: &str =
    "archive.regolith-desktop.com_ubuntu_testing_dists_stonking_main_binary-amd64_Packages";

/// A status stanza with the extra field lines.
fn stanza(name: &str, status: &str, version: &str, extra: &[&str]) -> String {
    let mut text =
        format!("Package: {name}\nStatus: {status}\nArchitecture: amd64\nVersion: {version}\n");
    for line in extra {
        text.push_str(line);
        text.push('\n');
    }
    text.push('\n');
    text
}

fn installed(name: &str, version: &str, extra: &[&str]) -> String {
    stanza(name, "install ok installed", version, extra)
}

/// A list stanza with the extra field lines.
fn listed(name: &str, version: &str, arch: &str, extra: &[&str]) -> String {
    let mut text = format!("Package: {name}\nVersion: {version}\nArchitecture: {arch}\n");
    for line in extra {
        text.push_str(line);
        text.push('\n');
    }
    text.push('\n');
    text
}

const OLD: &str = "1.0-1regolith-resolute";
const NEW: &str = "2.0-1regolith-stonking";

struct Setup {
    root: TempTree,
    lists: TempTree,
}

impl Setup {
    /// A resolute root with the documented Regolith line and `Prompt=lts`.
    fn new(status: &[String]) -> Setup {
        let root = TempTree::new();
        root.file(
            "usr/lib/os-release",
            "ID=ubuntu\nVERSION_ID=\"26.04\"\nVERSION_CODENAME=resolute\n",
        )
        .file(
            "etc/update-manager/release-upgrades",
            "[DEFAULT]\nPrompt=lts\n",
        )
        .file("etc/regolith/version", "REGOLITH_VERSION=3.5\n")
        .file(
            REGOLITH_LIST,
            "deb [arch=amd64 signed-by=/usr/share/keyrings/regolith-archive-keyring.gpg] https://archive.regolith-desktop.com/ubuntu/stable resolute v3.5\n",
        )
        .file(
            STATUS,
            [installed("dpkg", "1.23.7", &[])]
                .iter()
                .chain(status)
                .cloned()
                .collect::<String>(),
        );
        Setup {
            root,
            lists: TempTree::new(),
        }
    }

    fn list(&self, name: &str, stanzas: &[String]) -> &Self {
        self.lists.file(name, stanzas.concat());
        self
    }

    fn run(&self, to: &str, with_lists: bool) -> Result<Forecast, UpgradeError> {
        let cx = Context::new(RootFs::new(self.root.root()).unwrap());
        let lists = with_lists.then(|| self.lists.root());
        forecast(&cx, &Request { to, lists })
    }

    fn packages(&self) -> Vec<(Kind, String, Option<String>)> {
        self.run("stonking", true)
            .unwrap()
            .findings
            .into_iter()
            .filter(|v| v.package.is_some())
            .map(|v| (v.kind, v.package.unwrap(), v.dependency.map(|d| d.name)))
            .collect()
    }
}

fn found(kind: Kind, package: &str, dependency: Option<&str>) -> (Kind, String, Option<String>) {
    (kind, package.to_owned(), dependency.map(str::to_owned))
}

#[test]
fn route_and_source_of_the_documented_install() {
    let setup = Setup::new(&[]);
    let forecast = setup.run("stonking", false).unwrap();
    let kinds: Vec<Kind> = forecast.findings.iter().map(|v| v.kind).collect();
    assert_eq!(
        kinds,
        [
            Kind::Prompt,
            Kind::DevelopmentOnly,
            Kind::NoSuite,
            Kind::SourceDisabled
        ]
    );
    assert_eq!(forecast.from.prompt, Prompt::Lts);
    assert_eq!(forecast.from.regolith.as_deref(), Some("3.5"));
    assert!(forecast.from.lts && !forecast.to.lts);
    assert_eq!(forecast.to.version, "26.10");
    assert!(forecast.upgrader.offers.is_none() && forecast.upgrader.offers_devel.is_none());
    assert!(forecast.lists.is_none());
    let prompt = &forecast.findings[0].evidence[0];
    assert_eq!(
        (prompt.path.as_str(), prompt.line),
        ("/etc/update-manager/release-upgrades", Some(2))
    );
    let disabled = &forecast.findings[3];
    assert_eq!(disabled.how, Some(How::Renamed));
    assert_eq!(disabled.evidence[0].line, Some(1));
    assert_eq!(forecast.exit_status(), ExitStatus::Errors);
}

#[test]
fn prompt_drop_ins_in_byte_order_of_names() {
    use std::os::unix::ffi::OsStrExt;
    let setup = Setup::new(&[]);
    let d = "etc/update-manager/release-upgrades.d";
    setup
        .root
        .file(&format!("{d}/10-a.cfg"), "[DEFAULT]\n  prompt: Never\n")
        .file(&format!("{d}/.20-hidden.cfg"), "[DEFAULT]\nPrompt=normal\n")
        .file(&format!("{d}/30-b.conf"), "[DEFAULT]\nPrompt=normal\n")
        .file(&format!("{d}/40-dir.cfg/x"), "");
    let forecast = setup.run("stonking", false).unwrap();
    assert_eq!(forecast.from.prompt, Prompt::Never);
    assert_eq!(
        forecast.findings[0].evidence[0].path,
        "/etc/update-manager/release-upgrades.d/10-a.cfg"
    );
    // A name that is not UTF-8 is read too, last here in byte order.
    let odd = setup
        .root
        .root()
        .join(d)
        .join(std::ffi::OsStr::from_bytes(b"\xff.cfg"));
    std::fs::write(odd, "[DEFAULT]\nPrompt=normal\n").unwrap();
    let forecast = setup.run("stonking", false).unwrap();
    assert_eq!(forecast.from.prompt, Prompt::Normal);
    assert_eq!(forecast.findings[0].kind, Kind::DevelopmentOnly);
    assert_eq!(
        forecast.findings[0].evidence[0].path,
        "/etc/update-manager/release-upgrades.d/\u{fffd}.cfg"
    );
}

#[test]
fn source_kinds_follow_the_entry() {
    let setup = Setup::new(&[]);
    setup.root.file(
        REGOLITH_LIST,
        "deb [arch=amd64 trusted=yes] https://archive.regolith-desktop.com/ubuntu/testing resolute main\n# deb https://archive.regolith-desktop.com/ubuntu/stable resolute v3.5\ndeb [lang=en] https://regolith-desktop.org/ubuntu/stable resolute main\ndeb [signed-by=] https://archive.regolith-desktop.com/ubuntu/stable resolute main\n",
    );
    setup.root.file(
        "etc/apt/sources.list.d/regolith2.sources",
        "Types: deb\nURIs: https://archive.regolith-desktop.com/ubuntu/stable\nSuites: resolute noble\nComponents: main v3.5\nSigned-By: /usr/share/keyrings/regolith-archive-keyring.gpg\n\nTypes: deb\nURIs: https://archive.regolith-desktop.com/ubuntu/unstable\nSuites: resolute\nComponents: main\nEnabled: no\n",
    );
    let forecast = setup.run("stonking", false).unwrap();
    let summary: Vec<(Kind, &str, Option<u32>, Option<How>)> = forecast
        .findings
        .iter()
        .filter(|v| v.kind >= Kind::NoSuite)
        .map(|v| {
            (
                v.kind,
                v.evidence[0].path.as_str(),
                v.evidence[0].line,
                v.how,
            )
        })
        .collect();
    let sources = "/etc/apt/sources.list.d/regolith2.sources";
    let list = "/etc/apt/sources.list.d/regolith.list";
    assert_eq!(
        summary,
        [
            (Kind::NoSuite, sources, Some(3), None),
            (Kind::NoSuite, sources, Some(3), None),
            (Kind::SourceDisabled, list, Some(1), Some(How::EnabledNo)),
            (Kind::SourceDisabled, list, Some(3), Some(How::Renamed)),
            (Kind::SourceDisabled, sources, Some(1), Some(How::EnabledNo)),
        ]
    );
}

#[test]
fn option_names_are_compared_as_python_apt_does() {
    let setup = Setup::new(&[]);
    for (options, how) in [
        ("[arch=amd64,arm64 trusted=yes]", How::EnabledNo),
        ("[ARCH=amd64]", How::Renamed),
        ("[arch+=amd64]", How::Renamed),
        ("[check-valid-until=no]", How::Renamed),
    ] {
        setup.root.file(
            REGOLITH_LIST,
            format!(
                "deb {options} https://archive.regolith-desktop.com/ubuntu/testing resolute main\n"
            ),
        );
        let forecast = setup.run("stonking", false).unwrap();
        let found: Vec<Option<How>> = forecast
            .findings
            .iter()
            .filter(|v| v.kind == Kind::SourceDisabled)
            .map(|v| v.how)
            .collect();
        assert_eq!(found, [Some(how)], "{options}");
    }
}

#[test]
fn usage_errors() {
    let setup = Setup::new(&[]);
    assert!(matches!(
        setup.run("bionic", false),
        Err(UpgradeError::Usage(_))
    ));
    assert!(matches!(
        setup.run("resolute", false),
        Err(UpgradeError::Usage(_))
    ));
    // No `_Packages` file in the lists directory.
    setup.lists.file("x_Packages.gz", "");
    assert!(matches!(
        setup.run("stonking", true),
        Err(UpgradeError::Usage(_))
    ));
    setup
        .root
        .file("usr/lib/os-release", "ID=debian\nVERSION_CODENAME=trixie\n");
    assert!(matches!(
        setup.run("stonking", false),
        Err(UpgradeError::Usage(_))
    ));
    setup.root.file("usr/lib/os-release", "ID=ubuntu\n");
    assert!(matches!(
        setup.run("stonking", false),
        Err(UpgradeError::Usage(_))
    ));
}

#[test]
fn each_package_kind() {
    let setup = Setup::new(&[
        stanza("regolith-held", "hold ok installed", OLD, &[]),
        stanza("regolith-held-same", "hold ok installed", OLD, &[]),
        installed("regolith-styles", OLD, &[]),
        installed("regolith-gone", OLD, &[]),
        installed("regolith-needs-new", OLD, &[]),
        installed("regolith-clash", OLD, &[]),
        installed("other-theme", "1.0", &["Breaks: regolith-clashed (>= 2)"]),
        installed("regolith-clashed", OLD, &[]),
        installed("data", "1:50", &[]),
        installed(
            "regolith-cc",
            OLD,
            &["Depends: data (<< 1:51), libold | libold-alt"],
        ),
        installed("libold", "0.19", &["Provides: libabi"]),
        installed("regolith-sway", OLD, &["Depends: libabi"]),
        installed("i3-wm", "4.24-1", &[]),
    ]);
    setup.list(
        LIST,
        &[
            listed("regolith-held", NEW, "amd64", &[]),
            listed("regolith-held-same", OLD, "amd64", &[]),
            listed(
                "regolith-needs-new",
                NEW,
                "amd64",
                &["Depends: brand-new (>= 1) | other"],
            ),
            listed("regolith-clash", NEW, "all", &["Conflicts: i3-wm"]),
            listed("regolith-clashed", NEW, "all", &[]),
            listed("data", "1:51", "amd64", &[]),
            listed("regolith-cc", OLD, "amd64", &[]),
            listed("regolith-sway", OLD, "amd64", &[]),
            listed("i3-wm", "4.25-1", "amd64", &[]),
            listed(
                "other-theme",
                "1.0",
                "all",
                &["Breaks: regolith-clashed (>= 2)"],
            ),
        ],
    );
    assert_eq!(
        setup.packages(),
        [
            found(Kind::Held, "regolith-held", None),
            found(Kind::NoCandidate, "regolith-gone", None),
            found(Kind::NoCandidate, "regolith-styles", None),
            found(Kind::KeptBack, "regolith-clash", Some("i3-wm")),
            found(Kind::KeptBack, "regolith-clashed", Some("other-theme")),
            found(Kind::KeptBack, "regolith-needs-new", Some("brand-new")),
            found(Kind::Breaks, "regolith-cc", Some("data")),
            found(Kind::ObsoleteDependency, "regolith-cc", Some("libold")),
            found(Kind::ObsoleteDependency, "regolith-sway", Some("libold")),
            found(Kind::Stays, "regolith-cc", None),
            found(Kind::Stays, "regolith-held-same", None),
            found(Kind::Stays, "regolith-sway", None),
        ]
    );
    let forecast = setup.run("stonking", true).unwrap();
    let styles = forecast
        .findings
        .iter()
        .find(|v| v.package.as_deref() == Some("regolith-styles"))
        .unwrap();
    assert_eq!(styles.replaced_by.as_deref(), Some("regolith-look-default"));
    assert_eq!(styles.candidate, None);
    let breaks = forecast
        .findings
        .iter()
        .find(|v| v.kind == Kind::Breaks)
        .unwrap();
    assert_eq!(
        breaks.dependency,
        Some(Dependency {
            name: "data".into(),
            relation: "data (<< 1:51)".into(),
            installed: Some("1:50".into()),
            offered: Some("1:51".into()),
        })
    );
    assert_eq!(breaks.evidence[1].path, LIST);
    assert_eq!(breaks.evidence[1].line, Some(27));
    let needs = forecast
        .findings
        .iter()
        .find(|v| v.package.as_deref() == Some("regolith-needs-new"))
        .unwrap();
    assert_eq!(needs.reason, Some(Reason::Unavailable));
    assert_eq!(
        needs.dependency.as_ref().unwrap().relation,
        "brand-new (>= 1)"
    );
    let lists = forecast.lists.unwrap();
    assert_eq!((lists.files, lists.stanzas), (vec![LIST.to_owned()], 10));
}

#[test]
fn breaks_names_what_a_removal_takes_along() {
    // regolith-cc can no longer be kept; the two session packages need
    // only it, while regolith-either also accepts the installed other-cc.
    let setup = Setup::new(&[
        installed("data", "1:50", &[]),
        installed("regolith-cc", OLD, &["Depends: data (<< 1:51)"]),
        installed("regolith-i3-cc", OLD, &["Depends: regolith-cc, data"]),
        installed("regolith-sway-cc", OLD, &["Pre-Depends: regolith-cc"]),
        installed("other-cc", "1.0", &[]),
        installed("regolith-either", OLD, &["Depends: regolith-cc | other-cc"]),
    ]);
    setup.list(
        LIST,
        &[
            listed("data", "1:51", "amd64", &[]),
            listed("regolith-cc", OLD, "amd64", &[]),
            listed("regolith-i3-cc", OLD, "amd64", &[]),
            listed("regolith-sway-cc", OLD, "amd64", &[]),
            listed("regolith-either", OLD, "amd64", &[]),
            listed("other-cc", "1.0", "amd64", &[]),
        ],
    );
    let forecast = setup.run("stonking", true).unwrap();
    let breaks: Vec<&Verdict> = forecast
        .findings
        .iter()
        .filter(|v| v.kind == Kind::Breaks)
        .collect();
    assert_eq!(breaks.len(), 1);
    assert_eq!(breaks[0].package.as_deref(), Some("regolith-cc"));
    assert!(
        breaks[0].message.ends_with(
            "removes regolith-cc, together with regolith-i3-cc and regolith-sway-cc, which need it"
        ),
        "{}",
        breaks[0].message
    );
    assert_eq!(packages::and_list(&["a"]), "a");
    assert_eq!(packages::and_list(&["a", "b", "c"]), "a, b and c");
}

#[test]
fn the_view_is_judged_once_without_a_cascade() {
    // regolith-a's new version needs regolith-b's new version, which is
    // kept back for a missing package: regolith-a still counts regolith-b
    // at its offered version and upgrades.
    let setup = Setup::new(&[
        installed("regolith-a", OLD, &[]),
        installed("regolith-b", OLD, &[]),
    ]);
    setup.list(
        LIST,
        &[
            listed("regolith-a", NEW, "amd64", &["Depends: regolith-b (>= 2)"]),
            listed("regolith-b", NEW, "amd64", &["Pre-Depends: missing"]),
        ],
    );
    assert_eq!(
        setup.packages(),
        [found(Kind::KeptBack, "regolith-b", Some("missing"))]
    );
}

#[test]
fn a_new_dependency_offered_or_held_back() {
    let setup = Setup::new(&[
        installed("regolith-a", OLD, &[]),
        stanza("lib", "hold ok installed", "1.0", &[]),
    ]);
    setup.list(
        LIST,
        &[
            listed("regolith-a", NEW, "amd64", &["Depends: lib (>= 2), fresh"]),
            listed("lib", "2.0", "amd64", &[]),
            listed("fresh-impl", "1.0", "amd64", &["Provides: fresh"]),
        ],
    );
    // The held library stays at 1.0 in the view.
    assert_eq!(
        setup.packages(),
        [found(Kind::KeptBack, "regolith-a", Some("lib"))]
    );
    setup.root.file(
        STATUS,
        [
            installed("dpkg", "1.23.7", &[]),
            installed("regolith-a", OLD, &[]),
            installed("lib", "1.0", &[]),
        ]
        .concat(),
    );
    assert!(setup.packages().is_empty());
}

#[test]
fn lists_rules() {
    let setup = Setup::new(&[installed("regolith-a", OLD, &[])]);
    // Byte order: `B_Packages` before `a_Packages`; of equal versions the
    // first read wins, so its dependency counts.
    setup
        .list("a_Packages", &[listed("regolith-a", NEW, "amd64", &[])])
        .list(
            "B_Packages",
            &[
                listed("regolith-a", NEW, "amd64", &["Depends: missing"]),
                listed("regolith-a", "9.0", "arm64", &[]),
            ],
        )
        .list(
            "c_Packages.xz",
            &[listed("regolith-a", "9.0", "amd64", &[])],
        );
    setup.lists.dir("d_Packages");
    let forecast = setup.run("stonking", true).unwrap();
    let lists = forecast.lists.as_ref().unwrap();
    assert_eq!(lists.files, ["B_Packages", "a_Packages"]);
    assert_eq!(lists.stanzas, 2);
    assert_eq!(
        setup.packages(),
        [found(Kind::KeptBack, "regolith-a", Some("missing"))]
    );
}

#[test]
fn errors_kinds_and_exit_statuses_read_as_written() {
    assert_eq!(UpgradeError::Usage("usage".into()).to_string(), "usage");
    assert_eq!(UpgradeError::Unreadable("read".into()).to_string(), "read");
    let tree = TempTree::new();
    let fs_error = RootFs::new(tree.root())
        .unwrap()
        .read("relative")
        .unwrap_err();
    let text = fs_error.to_string();
    assert_eq!(UpgradeError::from(fs_error).to_string(), text);
    let check_error = CheckError::from(
        RootFs::new(tree.root())
            .unwrap()
            .read("relative")
            .unwrap_err(),
    );
    let text = check_error.to_string();
    assert_eq!(UpgradeError::from(check_error).to_string(), text);
    let kinds = [
        Kind::ReleasePath,
        Kind::Prompt,
        Kind::DevelopmentOnly,
        Kind::NoSuite,
        Kind::SourceDisabled,
        Kind::Held,
        Kind::NoCandidate,
        Kind::KeptBack,
        Kind::Breaks,
        Kind::ObsoleteDependency,
        Kind::Stays,
    ];
    assert_eq!(
        kinds.map(|k| k.to_string()).join(" "),
        "release-path prompt development-only no-suite source-disabled held no-candidate kept-back breaks obsolete-dependency stays"
    );
    let mut forecast = Setup::new(&[]).run("stonking", false).unwrap();
    forecast.summary = Summary {
        error: 0,
        warning: 1,
        info: 3,
    };
    assert_eq!(forecast.exit_status(), ExitStatus::Warnings);
    forecast.summary.warning = 0;
    assert_eq!(forecast.exit_status(), ExitStatus::Clean);
    assert_eq!(packages::and_list(&[]), "");
}

#[test]
fn no_os_release_and_lists_that_cannot_be_read() {
    let setup = Setup::new(&[]);
    // A lists path that is a file, missing, under a file, a folder that
    // cannot be read, or a list that cannot be read.
    setup.lists.file("plain", "");
    let lists = |path: &std::path::Path| {
        let cx = Context::new(RootFs::new(setup.root.root()).unwrap());
        forecast(
            &cx,
            &Request {
                to: "stonking",
                lists: Some(path),
            },
        )
        .unwrap_err()
        .to_string()
    };
    let plain = setup.lists.path("plain");
    assert_eq!(
        lists(&plain),
        format!("--lists {}: not a directory", plain.display())
    );
    let missing = setup.lists.path("missing");
    assert_eq!(
        lists(&missing),
        format!("--lists {}: no such directory", missing.display())
    );
    let under = setup.lists.path("plain/sub");
    assert!(lists(&under).starts_with(&format!("cannot read {}: ", under.display())));
    use std::os::unix::fs::PermissionsExt;
    let closed = setup.lists.path("closed");
    setup.lists.file("closed/x_Packages", "");
    setup.lists.file("open/y_Packages", "Package: a\n");
    let open_list = setup.lists.path("open/y_Packages");
    std::fs::set_permissions(&open_list, std::fs::Permissions::from_mode(0o000)).unwrap();
    std::fs::set_permissions(&closed, std::fs::Permissions::from_mode(0o000)).unwrap();
    // As root both can be read anyway.
    let root = std::fs::read(&open_list).is_ok();
    assert_eq!(lists(&closed).starts_with("cannot read "), !root);
    assert_eq!(
        lists(&setup.lists.path("open"))
            .starts_with(&format!("cannot read {}: ", open_list.display())),
        !root
    );
    std::fs::set_permissions(&closed, std::fs::Permissions::from_mode(0o755)).unwrap();
    std::fs::remove_file(setup.root.path("usr/lib/os-release")).unwrap();
    assert_eq!(
        setup.run("stonking", false).unwrap_err().to_string(),
        "no os-release file under the root"
    );
}

#[test]
fn foreign_versionless_and_unversioned_list_stanzas_are_passed_over() {
    let setup = Setup::new(&[
        "Package: regolith-f\nStatus: install ok installed\nArchitecture: i386\nVersion: 1.0\n\n"
            .to_owned(),
        "Package: regolith-nover\nStatus: install ok installed\nArchitecture: amd64\n\n".to_owned(),
    ]);
    setup.list(
        "a_Packages",
        &[
            listed("regolith-f", NEW, "amd64", &[]),
            "Package: regolith-nover\nVersion: not a version!\nArchitecture: amd64\n\n".to_owned(),
        ],
    );
    let forecast = setup.run("stonking", true).unwrap();
    assert_eq!(forecast.lists.as_ref().unwrap().stanzas, 1);
    assert!(setup.packages().is_empty());
}

#[test]
fn prompt_drop_ins_without_a_prompt_a_drop_in_file_and_an_unreadable_folder() {
    let setup = Setup::new(&[]);
    setup.root.file(
        "etc/update-manager/release-upgrades.d/10-x.cfg",
        "[DEFAULT]\n# nothing\n",
    );
    let forecast = setup.run("stonking", false).unwrap();
    assert_eq!(forecast.from.prompt, Prompt::Lts);
    // A file where the folder is: no drop-ins.
    let setup = Setup::new(&[]);
    setup.root.file("etc/update-manager/release-upgrades.d", "");
    assert_eq!(
        setup.run("stonking", false).unwrap().from.prompt,
        Prompt::Lts
    );
    // A folder that cannot be read fails the run, unless root reads it.
    use std::os::unix::fs::PermissionsExt;
    let setup = Setup::new(&[]);
    setup.root.dir("etc/update-manager/release-upgrades.d");
    let dir = setup.root.path("etc/update-manager/release-upgrades.d");
    std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o000)).unwrap();
    let root = std::fs::read_dir(&dir).is_ok();
    assert_eq!(setup.run("stonking", false).is_err(), !root);
    std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o755)).unwrap();
}

#[test]
fn missing_components_name_what_the_target_has() {
    let setup = Setup::new(&[]);
    setup.root.file(
        REGOLITH_LIST,
        "deb https://archive.regolith-desktop.com/ubuntu/stable resolute v3.1\ndeb https://archive.regolith-desktop.com/ubuntu/testing resolute v3.5\ndeb https://archive.regolith-desktop.com/nowhere resolute main\n",
    );
    let messages: Vec<String> = setup
        .run("noble", false)
        .unwrap()
        .findings
        .into_iter()
        .filter(|v| v.kind == Kind::NoSuite)
        .map(|v| v.message)
        .collect();
    assert_eq!(messages.len(), 2, "{messages:#?}");
    assert!(
        messages[0].contains("ubuntu/stable noble has `main` and v3.2, v3.3, v3.4, v3.5"),
        "{messages:#?}"
    );
    assert!(
        messages[1].contains("ubuntu/testing noble has only `main`"),
        "{messages:#?}"
    );
}

#[test]
fn verdicts_of_one_kind_and_package_follow_their_dependency() {
    let verdict = |dependency: &str| {
        let mut v = Verdict::new(Kind::ObsoleteDependency, "m".into());
        v.package = Some("regolith-a".into());
        v.dependency = Some(Dependency {
            name: dependency.into(),
            relation: dependency.into(),
            installed: None,
            offered: None,
        });
        v
    };
    assert_eq!(verdict("a").order(&verdict("b")), std::cmp::Ordering::Less);
}

#[test]
fn a_dependency_the_lists_offer_only_too_old() {
    let setup = Setup::new(&[installed("regolith-a", OLD, &[])]);
    setup.list(
        "a_Packages",
        &[
            listed(
                "regolith-a",
                NEW,
                "amd64",
                &["Depends: regolith-dep (>= 9)"],
            ),
            listed("regolith-dep", "2.0", "amd64", &[]),
        ],
    );
    assert_eq!(
        setup.packages(),
        [found(Kind::KeptBack, "regolith-a", Some("regolith-dep"))]
    );
}

const HOME: &str = "/srv/user";
const KANSHI_DIR: &str = "srv/user/.config/regolith3/kanshi";
const SESSION: &str = "usr/share/wayland-sessions/regolith-wayland.desktop";
const DUP: &str = "profile p {\n output eDP-1 enable\n output eDP-1 disable\n}\n";

impl Setup {
    /// The forecast with the home given.
    fn run_home(&self, to: &str) -> Forecast {
        let mut cx = Context::new(RootFs::new(self.root.root()).unwrap());
        cx.home = Some(HOME.into());
        forecast(
            &cx,
            &Request {
                to,
                lists: Some(self.lists.root()),
            },
        )
        .unwrap()
    }

    /// The `kanshi-refuses` verdicts with the home given.
    fn kanshi(&self) -> Vec<Verdict> {
        self.run_home("stonking")
            .findings
            .into_iter()
            .filter(|v| v.kind == Kind::KanshiRefuses)
            .collect()
    }
}

/// A sway system with kanshi at `kanshi` (none when `None`) and
/// regolith-displayd, the lists offering kanshi `offered`.
fn kanshi_setup(kanshi: Option<&str>, offered: Option<&str>) -> Setup {
    let mut status = vec![installed("regolith-displayd", "0.6.0-1", &[])];
    status.extend(kanshi.map(|v| installed("kanshi", v, &[])));
    let setup = Setup::new(&status);
    setup
        .root
        .file(SESSION, "[Desktop Entry]\nName=Regolith on Wayland\n")
        .file(
            &format!("{KANSHI_DIR}/config"),
            "include ~/.config/regolith3/kanshi/profiles/*\n",
        )
        .file(&format!("{KANSHI_DIR}/profiles/dummy"), "profile {}\n");
    let mut stanzas = vec![listed("regolith-displayd", "0.6.0-1", "amd64", &[])];
    stanzas.extend(offered.map(|v| listed("kanshi", v, "amd64", &[])));
    stanzas.push(listed("kanshi", "9.0-1", "arm64", &[]));
    setup.list(LIST, &stanzas);
    setup
}

#[test]
fn the_target_kanshi_refusing_a_profile_is_foretold() {
    let setup = kanshi_setup(Some("1.5.1-1"), Some("1.9.0-1"));
    setup.root.file(&format!("{KANSHI_DIR}/profiles/two"), DUP);
    let verdicts = setup.kanshi();
    assert_eq!(verdicts.len(), 1);
    let verdict = &verdicts[0];
    let path = format!("/{KANSHI_DIR}/profiles/two");
    assert_eq!(verdict.severity, Severity::Error);
    assert_eq!(verdict.package.as_deref(), Some("kanshi"));
    assert_eq!(verdict.installed.as_deref(), Some("1.5.1-1"));
    assert_eq!(verdict.candidate.as_deref(), Some("1.9.0-1"));
    assert_eq!(
        verdict.evidence,
        [Evidence::at(
            &path,
            3,
            "profile 'p' names the output 'eDP-1' twice"
        )]
    );
    assert_eq!(
        verdict.message,
        format!("kanshi 1.9.0 refuses {path}: profile 'p' names the output 'eDP-1' twice")
    );
    assert_eq!(Kind::KanshiRefuses.to_string(), "kanshi-refuses");
    assert!(Kind::Breaks < Kind::KanshiRefuses && Kind::KanshiRefuses < Kind::ObsoleteDependency);
    // Without a home, or without lists, nothing is foretold.
    let forecast = setup.run("stonking", true).unwrap();
    assert!(
        forecast
            .findings
            .iter()
            .all(|v| v.kind != Kind::KanshiRefuses)
    );
}

#[test]
fn every_file_the_target_refuses_gets_one_verdict() {
    let setup = kanshi_setup(None, Some("1:1.8.1-2+b1"));
    // `a` defines the alias; refused by kanshi 1.8, it leaves both uses in
    // `z` undefined: two refusals of one file, one verdict.
    setup
        .root
        .file(
            &format!("{KANSHI_DIR}/profiles/a"),
            "output X alias $x\nprofile p {\n output eDP-1 mode preferred\n}\n",
        )
        .file(
            &format!("{KANSHI_DIR}/profiles/z"),
            "profile q {\n output $x enable\n}\nprofile r {\n output $x disable\n}\n",
        );
    let verdicts = setup.kanshi();
    let paths: Vec<&str> = verdicts
        .iter()
        .map(|v| v.evidence[0].path.as_str())
        .collect();
    assert_eq!(
        paths,
        [
            format!("/{KANSHI_DIR}/profiles/a"),
            format!("/{KANSHI_DIR}/profiles/z")
        ]
    );
    assert_eq!(verdicts[0].installed, None);
    assert_eq!(verdicts[0].candidate.as_deref(), Some("1:1.8.1-2+b1"));
    assert!(verdicts[0].message.starts_with("kanshi 1.8.1 refuses "));
    assert!(verdicts[0].message.ends_with(
        "the output parameter 'mode preferred' needs kanshi 1.9.0 or newer; the installed kanshi is 1.8.1"
    ));
    assert_eq!(verdicts[1].evidence[0].line, Some(2));
    assert!(
        verdicts[1]
            .message
            .ends_with("profile 'q' uses the alias '$x', which is never defined")
    );
}

#[test]
fn nothing_is_foretold_without_what_the_verdict_needs() {
    // The lists offer no kanshi.
    let setup = kanshi_setup(Some("1.5.1-1"), None);
    setup.root.file(&format!("{KANSHI_DIR}/profiles/two"), DUP);
    assert!(setup.kanshi().is_empty());
    // The installed kanshi already refuses a file.
    let setup = kanshi_setup(Some("1.5.1-1"), Some("1.9.0-1"));
    setup
        .root
        .file(&format!("{KANSHI_DIR}/profiles/two"), DUP)
        .file(
            &format!("{KANSHI_DIR}/profiles/bad"),
            "profile b {\n output a frobnicate 1\n}\n",
        );
    assert!(setup.kanshi().is_empty());
    // The target accepts everything; an unknown target reads as 1.9.
    let setup = kanshi_setup(Some("1.5.1-1"), Some("1.1-1"));
    assert!(setup.kanshi().is_empty());
    setup.root.file(&format!("{KANSHI_DIR}/profiles/two"), DUP);
    assert_eq!(setup.kanshi().len(), 1);
    // No configuration, no sway session.
    let setup = kanshi_setup(Some("1.5.1-1"), Some("1.9.0-1"));
    std::fs::remove_file(setup.root.path(&format!("{KANSHI_DIR}/config"))).unwrap();
    assert!(setup.kanshi().is_empty());
    let setup = kanshi_setup(Some("1.5.1-1"), Some("1.9.0-1"));
    setup.root.file(&format!("{KANSHI_DIR}/profiles/two"), DUP);
    std::fs::remove_file(setup.root.path(SESSION)).unwrap();
    assert!(setup.kanshi().is_empty());
}

#[test]
fn the_line_regolith_displayd_writes_is_not_foretold() {
    let setup = kanshi_setup(Some("1.5.1-1"), Some("1.9.0-1"));
    let home = "/srv/a b";
    setup
        .root
        .file(
            "srv/a b/.config/regolith3/kanshi/config",
            "include /srv/a\\ b/.config/regolith3/kanshi/profiles/*\n",
        )
        .file(
            "srv/a b/.config/regolith3/kanshi/profiles/dummy",
            "profile {}\n",
        );
    let mut cx = Context::new(RootFs::new(setup.root.root()).unwrap());
    cx.home = Some(home.into());
    let request = Request {
        to: "stonking",
        lists: Some(setup.lists.root()),
    };
    let kinds = |cx: &Context| -> Vec<Kind> {
        forecast(cx, &request)
            .unwrap()
            .findings
            .iter()
            .map(|v| v.kind)
            .collect()
    };
    assert!(!kinds(&cx).contains(&Kind::KanshiRefuses));
    setup.root.file(
        "srv/a b/.config/regolith3/kanshi/config",
        "include /srv/a\\ b/.config/regolith3/kanshi/profiles/*\nprofile {}\n",
    );
    assert!(kinds(&cx).contains(&Kind::KanshiRefuses));
}
