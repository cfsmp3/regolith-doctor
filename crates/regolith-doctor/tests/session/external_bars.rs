use serde_json::{Value, json};

use super::Tree;

const I3: &str = "/etc/regolith/i3/config";
const SWAY: &str = "/etc/regolith/sway/config";
const I3_BAR: &str = "/usr/share/regolith/i3/config.d/70_bar";
const SWAY_BAR: &str = "/usr/share/regolith/sway/config.d/70_bar_i3status-rs";
const POLYBAR: &str = "/home/user/.config/polybar/config.ini";
const WAYBAR: &str = "/etc/xdg/waybar/config.jsonc";
const WAYBAR_UNIT: &str = "/usr/lib/systemd/user/waybar.service";
const WAYBAR_LINK: &str = "/etc/systemd/user/graphical-session.target.wants/waybar.service";

fn report(tree: &Tree, id: &str, session: &str) -> Vec<Value> {
    let (_, report) = tree.json(&["check", "--id", id, "--session", session]);
    assert_eq!(report["checks"], json!([id]), "{report}");
    assert!(report.get("failures").is_none(), "{report}");
    let findings = report["findings"].as_array().unwrap();
    for finding in findings {
        assert_eq!(finding["sessions"], json!([session]), "{finding}");
    }
    findings.clone()
}

#[test]
fn debian_waybar_unit_runs_beside_the_sway_bar_and_needs_wayland() {
    let tree = Tree::new("debian-waybar-unit");
    let config = tree.read(SWAY).unwrap();
    tree.program("/usr/bin/waybar")
        .file(
            WAYBAR_UNIT,
            "[Unit]\nDescription=Waybar\n[Service]\nExecStart=/usr/bin/waybar\n",
        )
        .link(WAYBAR_LINK, WAYBAR_UNIT)
        .file(WAYBAR, "{}")
        .file("/etc/xdg/waybar/style.css", "")
        .file(
            SWAY,
            &format!("{config}include /usr/share/regolith/sway/config.d/70_bar_i3status-rs\n"),
        )
        .file(SWAY_BAR, "bar {\n status_command i3status-rs\n}\n");
    let duplicates = report(&tree, "BAR-012", "sway");
    assert_eq!(duplicates.len(), 1, "{duplicates:?}");
    assert_eq!(duplicates[0]["evidence"][0]["note"], "beside-shipped");
    assert_eq!(duplicates[0]["evidence"][1]["path"], WAYBAR_LINK);
    assert_eq!(duplicates[0]["evidence"][2]["path"], WAYBAR_UNIT);
    assert_eq!(duplicates[0]["evidence"][2]["line"], 4);
    assert_eq!(duplicates[0]["evidence"][3]["path"], SWAY_BAR);
    assert!(report(&tree, "BAR-012", "i3").is_empty());

    let compatibility = report(&tree, "BAR-013", "i3");
    assert_eq!(compatibility.len(), 1, "{compatibility:?}");
    assert_eq!(compatibility[0]["evidence"][0]["note"], "wayland-only");
    assert_eq!(compatibility[0]["evidence"][1]["path"], WAYBAR_LINK);
    assert!(report(&tree, "BAR-013", "sway").is_empty());
}

#[test]
fn polybar_beside_the_shipped_bar_reports_the_correct_root_model_advice() {
    let tree = Tree::new("polybar-root-model");
    let user = "/home/user/.config/regolith3/i3/config.d/90_polybar";
    tree.program("/usr/bin/polybar")
        .file(user, "exec polybar main 2>&1\n")
        .file(POLYBAR, "[bar/main]\n")
        .file(I3_BAR, "bar {\n status_command i3xrocks\n}\n");
    for (root, advice) in [
        (
            "include /usr/share/regolith/i3/config.d/*\ninclude /home/user/.config/regolith3/i3/config.d/*\n",
            "Remove the shipped bar package",
        ),
        (
            "include $(/usr/bin/regolith-wm-partials i3)\n",
            "Replace the shipped bar partial",
        ),
    ] {
        tree.file(I3, root);
        let found = report(&tree, "BAR-012", "i3");
        assert_eq!(found.len(), 1, "{found:?}");
        assert_eq!(found[0]["evidence"][0]["note"], "beside-shipped");
        assert_eq!(found[0]["evidence"][1]["path"], user);
        assert_eq!(found[0]["evidence"][2]["path"], I3_BAR);
        assert!(
            found[0]["fixes"][0]["summary"]
                .as_str()
                .unwrap()
                .starts_with(advice),
            "{found:?}"
        );
    }
}

#[test]
fn polybar_rejects_the_space_form_of_the_long_config_option() {
    let tree = Tree::new("polybar-config-option");
    tree.program("/usr/bin/polybar")
        .file(I3, &format!("exec polybar --config {POLYBAR} main\n"))
        .file(POLYBAR, "[bar/main]\n");
    let found = report(&tree, "BAR-014", "i3");
    assert_eq!(found.len(), 1, "{found:?}");
    assert_eq!(found[0]["evidence"][0]["note"], "no-config");
    assert!(
        found[0]["message"]
            .as_str()
            .unwrap()
            .contains(&format!("--config={POLYBAR}"))
    );
    tree.file(I3, &format!("exec polybar --config={POLYBAR} main\n"));
    assert!(report(&tree, "BAR-014", "i3").is_empty());
}

#[test]
fn waybar_hash_comments_are_rejected_and_slash_comments_are_accepted() {
    let tree = Tree::new("waybar-comments");
    tree.program("/usr/bin/waybar")
        .file(SWAY, "exec waybar\n")
        .file(WAYBAR, "# comment\n{}\n")
        .file("/etc/xdg/waybar/style.css", "");
    let found = report(&tree, "BAR-014", "sway");
    assert_eq!(found.len(), 1, "{found:?}");
    assert_eq!(found[0]["evidence"][0]["note"], "invalid");
    assert_eq!(found[0]["evidence"][2]["path"], WAYBAR);
    tree.file(WAYBAR, "// comment\n{}\n");
    assert!(report(&tree, "BAR-014", "sway").is_empty());
}

#[test]
fn polybar_tray_is_free_when_the_shipped_i3_bar_releases_it() {
    let tree = Tree::new("polybar-tray");
    tree.program("/usr/bin/polybar")
        .file(
            I3,
            "include /usr/share/regolith/i3/config.d/*\nexec polybar main\n",
        )
        .file(I3_BAR, "bar {\n status_command i3xrocks\n}\n")
        .file(POLYBAR, "[bar/main]\ntray-position = right\n");
    let found = report(&tree, "BAR-015", "i3");
    assert_eq!(found.len(), 1, "{found:?}");
    assert_eq!(found[0]["evidence"][0]["note"], "tray-taken");
    assert_eq!(found[0]["evidence"][2]["path"], POLYBAR);
    assert_eq!(found[0]["evidence"][2]["line"], 2);
    tree.file(
        "/home/user/.config/regolith3/Xresources",
        "wm.bar.trayoutput: none\n",
    );
    assert!(report(&tree, "BAR-015", "i3").is_empty());
}
