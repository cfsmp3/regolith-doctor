use super::Tree;
use doctor_core::testutil::{Rpm, rpm_database};
use serde_json::{Value, json};

const SWAY: &str = "/usr/bin/sway";
const XWAYLAND: &str = "/usr/bin/Xwayland";
const MODULES: &str = "/proc/modules";
const VERSION: &str = "/sys/module/nvidia/version";
const MODESET: &str = "/sys/module/nvidia_drm/parameters/modeset";
const PARAMS: &str = "/proc/driver/nvidia/params";
const OLD_SWAY: &[u8] = b"\0Proprietary Nvidia drivers are NOT supported\0";
const DRM_SWAY: &[u8] =
    b"\0Proprietary drivers are NOT supported\0Proprietary DisplayLink drivers are in use\0";
const SYNC_SWAY: &[u8] = b"\0wlr_linux_drm_syncobj_manager_v1_create\0";
const SYNC_XWAYLAND: &[u8] = b"\0wp_linux_drm_syncobj_manager_v1\0";
const USER: &str = "/home/user/.config/regolith3/Xresources";
const ADMIN: &str = "/etc/xdg/xdg-regolith-wayland/regolith3/Xresources";
const ACCEPT: &str = "regolith.sway.unsupported_gpu: true\n";
const NVIDIA: &str = "nvidia 777 1 - Live\n";

fn findings(tree: &Tree, id: &str) -> Vec<Value> {
    let (_, report) = tree.json(&["check", "--id", id]);
    assert!(report.get("failures").is_none(), "{report}");
    report["findings"].as_array().unwrap().clone()
}

fn finding(tree: &Tree, id: &str, severity: &str) -> Value {
    let mut all = findings(tree, id);
    assert_eq!(all.len(), 1, "{id}: {all:?}");
    let item = all.remove(0);
    assert_eq!(item["id"], id);
    assert_eq!(item["severity"], severity, "{item}");
    item
}

fn paths(item: &Value) -> Vec<&str> {
    item["evidence"]
        .as_array()
        .unwrap()
        .iter()
        .map(|entry| entry["path"].as_str().unwrap())
        .collect()
}

#[test]
fn sway_reports_the_driver_its_installed_binary_refuses() {
    let tree = Tree::new("sway-refused-graphics");
    tree.bytes(SWAY, OLD_SWAY)
        .file(MODULES, "fglrx 2301 2 - Live\n");
    let old = finding(&tree, "SES-003", "warning");
    assert!(
        old["message"]
            .as_str()
            .unwrap()
            .contains("legacy AMD fglrx")
    );
    assert_eq!(paths(&old), [MODULES, SWAY]);
    assert!(!tree.exists(USER));
    assert!(tree.homeless("SES-003").is_empty());
    tree.file(MODULES, NVIDIA);
    assert_eq!(
        paths(&finding(&tree, "SES-003", "warning")),
        [MODULES, SWAY]
    );

    tree.bytes(SWAY, DRM_SWAY)
        .file(MODULES, "evdi 216 0 - Live\n");
    let displaylink = finding(&tree, "SES-003", "warning");
    assert!(
        displaylink["message"]
            .as_str()
            .unwrap()
            .contains("DisplayLink evdi")
    );
    assert_eq!(paths(&displaylink), [MODULES, SWAY]);
    tree.file(MODULES, "").dir("/sys/module/evdi");
    assert_eq!(
        paths(&finding(&tree, "SES-003", "warning")),
        ["/sys/module/evdi", SWAY]
    );

    tree.file(MODULES, &format!("{NVIDIA}evdi 216 0 - Live\n"))
        .file(MODESET, "Y\n");
    let both = finding(&tree, "SES-003", "warning");
    assert!(
        both["message"]
            .as_str()
            .unwrap()
            .contains("NVIDIA nvidia-drm and DisplayLink evdi")
    );
    assert_eq!(paths(&both), [MODESET, MODULES, SWAY]);
}

#[test]
fn sway_checks_driver_selection_in_an_offline_install() {
    let tree = Tree::new("sway-offline-graphics");
    let status = "/var/lib/dpkg/status";
    let installed = tree.read(status).unwrap();
    let modprobe = "/etc/modprobe.d/station-graphics.conf";
    tree.file(status, &format!("{installed}Package: nvidia-driver-584\nStatus: install ok installed\nArchitecture: amd64\nVersion: 3:584.11-7\n\n"))
        .file(modprobe, "blacklist nouveau\noptions nvidia-drm modeset=1\n");
    assert!(findings(&tree, "SES-003").is_empty());
    tree.bytes(SWAY, OLD_SWAY);
    assert_eq!(paths(&finding(&tree, "SES-003", "warning")), [status, SWAY]);
    tree.bytes(SWAY, DRM_SWAY);
    let drm = finding(&tree, "SES-003", "warning");
    assert_eq!(paths(&drm), [modprobe, SWAY]);
    assert_eq!(drm["evidence"][0]["line"], 2);
}

#[test]
fn sway_does_not_refuse_a_driver_it_will_not_use() {
    let tree = Tree::new("sway-unused-graphics");
    tree.bytes(SWAY, DRM_SWAY)
        .file(MODULES, NVIDIA)
        .file(VERSION, "584.11\n")
        .file(MODESET, "N\n");
    assert!(findings(&tree, "SES-003").is_empty());
    tree.remove(MODESET);
    assert!(findings(&tree, "SES-003").is_empty());
    tree.bytes(SWAY, OLD_SWAY).file(MODULES, "");
    assert!(findings(&tree, "SES-003").is_empty());
}

#[test]
fn sway_uses_the_resolved_unsupported_gpu_resource() {
    let tree = Tree::new("sway-graphics-resource");
    let included = "/home/user/.config/regolith3/Xresources.d/graphics";
    let look = "/usr/share/regolith-look/default/root";
    tree.bytes(SWAY, DRM_SWAY)
        .file(MODULES, NVIDIA)
        .file(MODESET, "Y\n")
        .file(USER, "#include \"graphics\"\n")
        .file(included, ACCEPT);
    assert!(findings(&tree, "SES-003").is_empty());
    tree.file(
        USER,
        "#define ALLOW_ADAPTER True\nregolith.sway.unsupported_gpu: ALLOW_ADAPTER\n",
    );
    assert!(findings(&tree, "SES-003").is_empty());
    tree.remove(USER).file(look, ACCEPT);
    assert!(findings(&tree, "SES-003").is_empty());
    tree.remove(look).file(ADMIN, ACCEPT);
    assert!(findings(&tree, "SES-003").is_empty());

    tree.file(
        USER,
        "! Local preference\nregolith.sway.unsupported_gpu: false\n",
    );
    let local = finding(&tree, "SES-003", "warning");
    assert_eq!(paths(&local), [MODESET, SWAY, USER]);
    assert_eq!(local["evidence"][2]["line"], 2);
    assert_eq!(
        local["evidence"][2]["note"],
        "regolith.sway.unsupported_gpu resolves to \"false\""
    );

    tree.file("/etc/regolith/i3/config", "exec picom --backend glx\n");
    let comp = finding(&tree, "COMP-001", "warning");
    tree.program(SWAY);
    let fallback = finding(&tree, "SES-003", "warning");
    assert_eq!(paths(&fallback), [MODULES, USER]);
    assert_eq!(fallback["evidence"][1], local["evidence"][2]);
    assert_eq!(finding(&tree, "COMP-001", "warning"), comp);
}

#[test]
fn disabled_modesetting_uses_the_drm_card_drivers_and_session() {
    let tree = Tree::new("nvidia-drm-cards");
    let card = "/sys/class/drm/card3/device/driver";
    tree.file(MODULES, NVIDIA)
        .file(MODESET, "N\n")
        .dir("/sys/class/drm/card3/device");
    assert_eq!(paths(&finding(&tree, "GPU-001", "warning")), [MODESET]);
    tree.dir("/sys/bus/pci/drivers/nvidia")
        .link(card, "/sys/bus/pci/drivers/nvidia");
    assert_eq!(
        finding(&tree, "GPU-001", "error")["sessions"],
        json!(["sway"])
    );
    tree.dir("/sys/bus/pci/drivers/amdgpu").link(
        "/sys/class/drm/card6/device/driver",
        "/sys/bus/pci/drivers/amdgpu",
    );
    finding(&tree, "GPU-001", "info");
    let (code, i3) = tree.json(&["check", "--session", "i3", "--area", "gpu"]);
    assert_eq!(code, 0);
    assert_eq!(i3["findings"], json!([]));
    tree.file(MODESET, "Y\n");
    assert!(findings(&tree, "GPU-001").is_empty());
}

#[test]
fn sway_buffer_support_uses_distribution_packages_and_library_paths() {
    const GBM: [&str; 3] = [
        "/usr/lib/x86_64-linux-gnu/gbm/nvidia-drm_gbm.so",
        "/usr/lib/aarch64-linux-gnu/gbm/nvidia-drm_gbm.so",
        "/usr/lib64/gbm/nvidia-drm_gbm.so",
    ];
    const EGL: [&str; 2] = [
        "/usr/share/egl/egl_external_platform.d/10_nvidia_wayland.json",
        "/usr/share/egl/egl_external_platform.d/09_nvidia_wayland2.json",
    ];
    let tree = Tree::new("nvidia-sway-buffers");
    tree.file(MODULES, NVIDIA).file(VERSION, "478.44\n").bytes(
        "/usr/lib/sysimage/rpm/rpmdb.sqlite",
        &rpm_database(&[Rpm::regolith("regolith-session-sway")]),
    );
    let old = finding(&tree, "GPU-002", "error");
    assert!(
        old["message"]
            .as_str()
            .unwrap()
            .contains("series 478 has no GBM")
    );
    assert_eq!(paths(&old), [VERSION]);
    tree.file(VERSION, "584.11\n");
    for (release, backend, egl) in [
        (
            "ID=studio\nID_LIKE=\"ubuntu debian\"\n",
            "libnvidia-extra-584",
            "libnvidia-egl-wayland1",
        ),
        (
            "ID=debian\n",
            "libnvidia-allocator1",
            "libnvidia-egl-wayland1",
        ),
        (
            "ID=workstation\nID_LIKE=fedora\n",
            "xorg-x11-drv-nvidia-libs",
            "egl-wayland",
        ),
        (
            "ID=independent\n",
            "libnvidia-extra-584, libnvidia-allocator1 or xorg-x11-drv-nvidia-libs",
            "libnvidia-egl-wayland1 or egl-wayland",
        ),
    ] {
        tree.file("/etc/os-release", release);
        let missing = finding(&tree, "GPU-002", "error");
        assert!(missing["message"].as_str().unwrap().contains(backend));
        assert_eq!(paths(&missing), [VERSION, GBM[0], GBM[1], GBM[2]]);
        for path in GBM {
            tree.file(path, "");
            let platform = finding(&tree, "GPU-002", "warning");
            assert!(platform["message"].as_str().unwrap().contains(egl));
            assert_eq!(paths(&platform), [VERSION, EGL[0], EGL[1]]);
            for platform in EGL {
                tree.file(platform, "{}");
                assert!(findings(&tree, "GPU-002").is_empty());
                tree.remove(platform);
            }
            tree.remove(path);
        }
    }
}

#[test]
fn preserving_video_memory_reports_only_unavailable_suspend_services() {
    let tree = Tree::new("nvidia-system-sleep");
    let unit = "/etc/systemd/system/nvidia-suspend.service";
    let dependency = "/etc/systemd/system/systemd-suspend.service.requires";
    let preserve = "PreserveVideoMemoryAllocations: 1\nUseKernelSuspendNotifiers: 0\n";
    tree.file(MODULES, NVIDIA)
        .file(PARAMS, preserve)
        .link(unit, "/dev/null")
        .link(
            &format!("{dependency}/nvidia-hibernate.service"),
            "/usr/lib/systemd/system/nvidia-hibernate.service",
        );
    let finding = finding(&tree, "GPU-003", "warning");
    assert_eq!(finding["sessions"], json!(["i3", "sway"]));
    let message = finding["message"].as_str().unwrap();
    assert!(message.contains("nvidia-suspend.service (masked)"));
    assert!(message.contains("nvidia-resume.service (not enabled)"));
    assert!(!message.contains("nvidia-hibernate.service"));
    assert!(
        finding["fixes"][0]["summary"]
            .as_str()
            .unwrap()
            .contains("listed services")
    );

    tree.file(
        PARAMS,
        "PreserveVideoMemoryAllocations: 1\nUseKernelSuspendNotifiers: 1\n",
    );
    assert!(findings(&tree, "GPU-003").is_empty());
    tree.file(
        PARAMS,
        "PreserveVideoMemoryAllocations: 0\nUseKernelSuspendNotifiers: 0\n",
    );
    assert!(findings(&tree, "GPU-003").is_empty());
    tree.file(PARAMS, preserve).remove(unit);
    for action in ["suspend", "resume"] {
        let name = format!("nvidia-{action}.service");
        tree.link(
            &format!("{dependency}/{name}"),
            &format!("/usr/lib/systemd/system/{name}"),
        );
    }
    assert!(findings(&tree, "GPU-003").is_empty());
}

#[test]
fn explicit_sync_requires_both_binaries_and_an_enabled_xwayland() {
    let tree = Tree::new("nvidia-xwayland-sync");
    tree.file(MODULES, NVIDIA)
        .file(VERSION, "584.11\n")
        .program(XWAYLAND);
    assert_eq!(paths(&finding(&tree, "GPU-004", "info")), [SWAY, XWAYLAND]);
    tree.bytes(SWAY, SYNC_SWAY);
    assert_eq!(paths(&finding(&tree, "GPU-004", "info")), [XWAYLAND]);
    tree.bytes(XWAYLAND, SYNC_XWAYLAND);
    assert!(findings(&tree, "GPU-004").is_empty());
    tree.program(SWAY);
    assert_eq!(paths(&finding(&tree, "GPU-004", "info")), [SWAY]);
    tree.file(VERSION, "550.66\n");
    assert!(findings(&tree, "GPU-004").is_empty());
    tree.file(VERSION, "584.11\n")
        .file("/etc/regolith/sway/config", "xwayland disable\n");
    assert!(findings(&tree, "GPU-004").is_empty());
}

#[test]
fn the_gpu_area_selects_and_explains_each_gpu_check() {
    let tree = Tree::new("nvidia-check-selection");
    let (code, clean) = tree.json(&["check", "--area", "gpu"]);
    assert_eq!(code, 0);
    assert_eq!(clean["findings"], json!([]));
    tree.file(MODULES, NVIDIA).program(XWAYLAND);
    let (code, unknown) = tree.json(&["check", "--area", "gpu"]);
    assert_eq!(code, 0);
    assert_eq!(unknown["findings"], json!([]));
    tree.file(VERSION, "584.11\n")
        .file(PARAMS, "PreserveVideoMemoryAllocations: 1\n")
        .file(MODESET, "N\n");
    let (code, report) = tree.json(&["check", "--area", "gpu"]);
    assert_eq!(code, 2);
    let selected: Vec<_> = report["findings"]
        .as_array()
        .unwrap()
        .iter()
        .map(|item| item["id"].as_str().unwrap())
        .collect();
    assert_eq!(selected, ["GPU-001", "GPU-002", "GPU-003", "GPU-004"]);
    for id in selected {
        let out = tree.doctor(&["explain", id]);
        assert!(out.status.success());
        let text = String::from_utf8(out.stdout).unwrap();
        assert!(text.contains(id), "{text}");
        assert!(text.contains("NVIDIA"), "{text}");
    }
}
