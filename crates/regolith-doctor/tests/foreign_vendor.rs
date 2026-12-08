//! End-to-end tests of PKG-012 on the rpm database rpm wrote on Fedora 44
//! with packages of five sources (`tests/fixtures/rpmdb/fedora-44-vendors`).

use std::path::{Path, PathBuf};
use std::process::Command;

const UNSTABLE_ID: &str = "copr:copr.fedorainfracloud.org:group_regolith:regolith-unstable";
const X3MBOY_ID: &str = "copr:copr.fedorainfracloud.org:x3mboy:remontoire";

/// A system tree, removed on drop.
struct Tree(PathBuf);

impl Tree {
    fn new(name: &str) -> Self {
        let dir = PathBuf::from(env!("CARGO_TARGET_TMPDIR"))
            .join(format!("foreign-vendor-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let tree = Tree(dir);
        let db = std::fs::read(
            Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("../../tests/fixtures/rpmdb/fedora-44-vendors/rpmdb.sqlite"),
        )
        .unwrap();
        tree.file("/etc/os-release", "ID=fedora\nVERSION_ID=44\n")
            .file("/proc/sys/kernel/arch", "x86_64\n")
            .file("/usr/lib/sysimage/rpm/rpmdb.sqlite", db);
        tree
    }

    fn repo(&self, id: &str, path: &str) -> &Self {
        self.file(
            &format!("/etc/yum.repos.d/_{id}.repo"),
            format!(
                "[{id}]\nbaseurl=https://download.copr.fedorainfracloud.org/results/{path}/fedora-$releasever-$basearch/\nenabled=1\n"
            ),
        )
    }

    fn file(&self, path: &str, text: impl AsRef<[u8]>) -> &Self {
        let host = self.0.join(path.trim_start_matches('/'));
        std::fs::create_dir_all(host.parent().unwrap()).unwrap();
        std::fs::write(host, text).unwrap();
        self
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

    /// (severity, first evidence's package and note, fix) of each PKG-012
    /// finding, and the exit code.
    fn findings(&self) -> (Option<i32>, Vec<[String; 3]>) {
        let (code, out) = self.doctor(&["--json", "check", "--id", "PKG-012"]);
        let doc: serde_json::Value = serde_json::from_str(&out).expect("valid JSON");
        let found = doc["findings"]
            .as_array()
            .unwrap()
            .iter()
            .map(|f| {
                let e = &f["evidence"][0];
                [
                    f["severity"].as_str().unwrap().to_owned(),
                    format!(
                        "{} {}: {}",
                        e["path"].as_str().unwrap(),
                        e["package"].as_str().unwrap(),
                        e["note"].as_str().unwrap()
                    ),
                    f["fixes"][0]["summary"].as_str().unwrap().to_owned(),
                ]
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

const DB: &str = "/usr/lib/sysimage/rpm/rpmdb.sqlite";

#[test]
fn builds_of_other_sources_are_named_with_the_way_back() {
    let tree = Tree::new("both");
    tree.repo(UNSTABLE_ID, "@regolith/regolith-unstable")
        .repo(X3MBOY_ID, "x3mboy/remontoire");
    let (code, found) = tree.findings();
    assert_eq!(code, Some(1));
    let sync = |name: &str| {
        format!(
            "Switch to Regolith's builds: run `sudo dnf distro-sync --from-repo={UNSTABLE_ID} {name}`, which replaces it with Regolith's build."
        )
    };
    assert_eq!(
        found,
        [
            [
                "warning".to_owned(),
                format!("{DB} regolith-look-ayu: Fedora Copr - user borispf"),
                sync("regolith-look-ayu"),
            ],
            [
                "warning".to_owned(),
                format!("{DB} regolith-look-dracula: no-vendor"),
                sync("regolith-look-dracula"),
            ],
            [
                "info".to_owned(),
                format!("{DB} remontoire: Fedora Copr - user x3mboy"),
                format!(
                    "Regolith has no build of it to switch to: keep it if you want it, or remove it with `sudo dnf remove remontoire`. To stop updates from there, switch the repository off: `sudo dnf config-manager setopt {X3MBOY_ID}.enabled=0`."
                ),
            ],
        ]
    );
}

#[test]
fn without_regolith_s_copr_the_advice_enables_it_first() {
    let tree = Tree::new("no-regolith");
    let (code, found) = tree.findings();
    assert_eq!(code, Some(1));
    assert_eq!(found.len(), 3);
    assert_eq!(
        found[0][2],
        format!(
            "Switch to Regolith's builds: enable Regolith's COPR with `sudo dnf copr enable @regolith/regolith-unstable`, then run `sudo dnf distro-sync --from-repo={UNSTABLE_ID} regolith-look-ayu`, which replaces it with Regolith's build."
        )
    );
}

#[test]
fn on_fedora_atomic_the_advice_is_rpm_ostree_s() {
    let tree = Tree::new("atomic");
    tree.repo(UNSTABLE_ID, "@regolith/regolith-unstable")
        .repo(X3MBOY_ID, "x3mboy/remontoire")
        .file("/run/ostree-booted", "");
    let (code, found) = tree.findings();
    assert_eq!(code, Some(1));
    let fixes: Vec<&str> = found.iter().map(|f| f[2].as_str()).collect();
    let upgrade = "Switch to Regolith's builds: run `sudo rpm-ostree upgrade`. rpm-ostree takes a layered package from the repositories that are enabled when it builds a deployment, so the one you boot next has Regolith's build.";
    assert_eq!(
        fixes,
        [
            upgrade.to_owned(),
            upgrade.to_owned(),
            // Written for dnf; the Atomic advice layer rewrites the removal.
            format!(
                "Regolith has no build of it to switch to: keep it if you want it, or remove it with `sudo rpm-ostree uninstall remontoire` (or `sudo rpm-ostree override remove remontoire` when the image itself has it). To stop updates from there, switch the repository off: `sudo dnf config-manager setopt {X3MBOY_ID}.enabled=0`. rpm-ostree applies the change at the next boot."
            ),
        ]
    );
}

#[test]
fn a_dpkg_system_reports_nothing_and_the_check_is_explained() {
    let tree = Tree::new("ubuntu");
    tree.file("/etc/os-release", "ID=ubuntu\nVERSION_CODENAME=noble\n");
    assert_eq!(tree.findings(), (Some(0), Vec::new()));
    let (code, text) = tree.doctor(&["explain", "PKG-012"]);
    assert_eq!(code, Some(0));
    assert!(
        text.starts_with("# PKG-012: Regolith packages installed from another COPR or source\n")
    );
}
