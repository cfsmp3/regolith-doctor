//! End-to-end tests of DNF-006 on the metadata cache dnf wrote on Fedora 44
//! and 45 with the empty `@regolith/regolith` project enabled
//! (`tests/fixtures/dnf-cache`).

use std::path::{Path, PathBuf};
use std::process::Command;

const STABLE_ID: &str = "copr:copr.fedorainfracloud.org:group_regolith:regolith";
const UNSTABLE_ID: &str = "copr:copr.fedorainfracloud.org:group_regolith:regolith-unstable";

/// (severity, message, evidence as `path:line note`, fix) of a finding.
type Found = (String, String, Vec<String>, String);

/// A copy of a fixture tree, removed on drop.
struct Tree(PathBuf);

impl Tree {
    fn new(release: &str, name: &str) -> Self {
        fn copy(from: &Path, to: &Path) {
            std::fs::create_dir_all(to).unwrap();
            for entry in std::fs::read_dir(from).unwrap() {
                let entry = entry.unwrap();
                let target = to.join(entry.file_name());
                if entry.file_type().unwrap().is_dir() {
                    copy(&entry.path(), &target);
                } else {
                    std::fs::copy(entry.path(), target).unwrap();
                }
            }
        }
        let dir = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join(format!(
            "empty-copr-{name}-{release}-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        let fixture = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../tests/fixtures/dnf-cache")
            .join(format!("fedora-{release}"));
        copy(&fixture, &dir);
        let tree = Tree(dir);
        tree.file("/proc/sys/kernel/arch", "x86_64\n");
        tree
    }

    fn host(&self, path: &str) -> PathBuf {
        self.0.join(path.trim_start_matches('/'))
    }

    fn file(&self, path: &str, text: &str) {
        let host = self.host(path);
        std::fs::create_dir_all(host.parent().unwrap()).unwrap();
        std::fs::write(host, text).unwrap();
    }

    fn doctor(&self, args: &[&str]) -> (Option<i32>, String) {
        let out = Command::new(env!("CARGO_BIN_EXE_regolith-doctor"))
            .arg("--root")
            .arg(&self.0)
            .args(args)
            .env_clear()
            .envs(std::env::var_os("LLVM_PROFILE_FILE").map(|v| ("LLVM_PROFILE_FILE", v)))
            .output()
            .unwrap();
        (out.status.code(), String::from_utf8(out.stdout).unwrap())
    }

    /// (severity, message, evidence paths and notes, fix) of each DNF-006
    /// finding, and the exit code.
    fn findings(&self) -> (Option<i32>, Vec<Found>) {
        let (code, out) = self.doctor(&["--json", "check", "--id", "DNF-006"]);
        let doc: serde_json::Value = serde_json::from_str(&out).expect("valid JSON");
        let found = doc["findings"]
            .as_array()
            .unwrap()
            .iter()
            .map(|f| {
                let evidence = f["evidence"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .map(|e| {
                        format!(
                            "{}:{} {}",
                            e["path"].as_str().unwrap(),
                            e["line"],
                            e["note"].as_str().unwrap()
                        )
                    })
                    .collect();
                (
                    f["severity"].as_str().unwrap().to_owned(),
                    f["message"].as_str().unwrap().to_owned(),
                    evidence,
                    f["fixes"][0]["summary"].as_str().unwrap().to_owned(),
                )
            })
            .collect();
        (code, found)
    }
}

impl Drop for Tree {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

#[test]
fn the_empty_project_beside_unstable_is_a_warning() {
    for (release, hash) in [("44", "00b67bf2598eef62"), ("45", "1d6ad50610d25219")] {
        let tree = Tree::new(release, "both");
        let (code, found) = tree.findings();
        assert_eq!(code, Some(1), "{release}");
        assert_eq!(
            found,
            [(
                "warning".to_owned(),
                format!(
                    "the stable COPR repository `{STABLE_ID}` (regolith) has no packages for fedora-{release}-x86_64: the metadata dnf keeps for it lists none, so it adds nothing"
                ),
                vec![
                    format!("/etc/yum.repos.d/_{STABLE_ID}.repo:3 empty"),
                    format!(
                        "/var/cache/libdnf5/{STABLE_ID}-{hash}/repodata/1cb61ea996355add02b1426ed4c1780ea75ce0c04c5d1107c025c3fbd7d8bcae-primary.xml.gz:null no-packages"
                    ),
                ],
                format!(
                    "Run `sudo dnf config-manager setopt {STABLE_ID}.enabled=0`; `sudo dnf config-manager unsetopt {STABLE_ID}.enabled` undoes it."
                ),
            )]
        );
    }
}

#[test]
fn the_empty_project_alone_is_an_error_pointing_at_unstable() {
    for release in ["44", "45"] {
        let tree = Tree::new(release, "alone");
        std::fs::remove_file(tree.host(&format!("/etc/yum.repos.d/_{UNSTABLE_ID}.repo"))).unwrap();
        let (code, found) = tree.findings();
        assert_eq!(code, Some(2), "{release}");
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].0, "error");
        assert!(found[0].1.ends_with("so dnf finds no Regolith package"));
        assert_eq!(
            found[0].3,
            format!(
                "Enable the project Regolith publishes its packages in, `sudo dnf copr enable @regolith/regolith-unstable`, and switch this one off: `sudo dnf config-manager setopt {STABLE_ID}.enabled=0`."
            )
        );
    }
}

#[test]
fn switched_off_unstable_alone_or_another_release_is_quiet() {
    // Switched off the way the advice says: nothing is left to report.
    let tree = Tree::new("44", "off");
    tree.file(
        "/etc/dnf/repos.override.d/99-config_manager.repo",
        &format!("[{STABLE_ID}]\nenabled=0\n"),
    );
    assert_eq!(tree.findings(), (Some(0), Vec::new()));
    // Unstable alone has packages.
    let tree = Tree::new("45", "unstable");
    std::fs::remove_file(tree.host(&format!("/etc/yum.repos.d/_{STABLE_ID}.repo"))).unwrap();
    assert_eq!(tree.findings(), (Some(0), Vec::new()));
    // Fedora 44's cache read as Fedora 45: dnf has not fetched this
    // release's metadata yet, so nothing is known.
    let tree = Tree::new("44", "upgraded");
    tree.file(
        "/etc/os-release",
        "NAME=\"Fedora Linux\"\nID=fedora\nVERSION_ID=45\n",
    );
    assert_eq!(tree.findings(), (Some(0), Vec::new()));
}

#[test]
fn dnf_006_is_explained() {
    let tree = Tree::new("44", "explain");
    let (code, text) = tree.doctor(&["explain", "DNF-006"]);
    assert_eq!(code, Some(0));
    assert!(
        text.starts_with("# DNF-006: Regolith COPR repository is empty for this Fedora release\n")
    );
    assert!(text.contains("| Status | implemented |"));
}
