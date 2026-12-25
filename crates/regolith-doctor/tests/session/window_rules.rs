use super::{HOME, Tree};
use serde_json::{Value, json};

const ID: &str = "CFG-020";
const SWAY: &str = "/home/user/.config/regolith3/sway/config.d/73_paperwork";
const I3: &str = "/home/user/.config/regolith3/i3/config.d/73_paperwork";
const COMMON: &str = "/home/user/.config/regolith3/common-wm/config.d/71_filing";
const APP: &str = "/usr/share/applications/net.example.Paperwork.desktop";
const RESOURCES: &str = "/home/user/.config/regolith3/Xresources";
const ORIGINAL: &str = r#"for_window [class="PaperworkX"] floating enable"#;
const NATIVE: &str = r#"for_window [app_id="net.example.Paperwork"] floating enable"#;

fn rules_tree(name: &str) -> Tree {
    let tree = Tree::new(name);
    for session in ["i3", "sway"] {
        let dollar = char::from(36);
        tree.file(
            &format!("/etc/regolith/{session}/config"),
            &format!("include {dollar}(/usr/bin/regolith-wm-partials {session})\n"),
        );
    }
    tree
}

fn install_entry(tree: &Tree, path: &str, class: &str, extra: &str) {
    tree.file(
        path,
        &format!(
            "[Desktop Entry]\nType=Application\nName=Paperwork\nExec=/usr/bin/paperwork\nStartupWMClass={class}\n{extra}"
        ),
    );
}

fn rule_findings(tree: &Tree, session: &str) -> Vec<Value> {
    let (_, report) = tree.json(&["check", "--id", ID, "--session", session]);
    assert_eq!(report["checks"], json!([ID]));
    let mut findings = report["findings"].as_array().unwrap().clone();
    for finding in &findings {
        assert_eq!(finding["id"], ID);
        assert_eq!(finding["sessions"], json!([session]));
    }
    findings.sort_by_key(|finding| finding["evidence"][1]["line"].as_u64().unwrap());
    findings
}

fn kinds(findings: &[Value]) -> Vec<(u64, &str)> {
    findings
        .iter()
        .map(|finding| {
            let evidence = &finding["evidence"];
            (
                evidence[1]["line"].as_u64().unwrap(),
                evidence[0]["note"].as_str().unwrap(),
            )
        })
        .collect()
}

fn message(finding: &Value) -> &str {
    finding["message"].as_str().unwrap()
}

#[test]
fn window_rule_help_and_stock_trees() {
    let tree = rules_tree("rule-help");
    let explain = tree.doctor(&["explain", ID]);
    assert!(explain.status.success());
    assert_eq!(
        String::from_utf8(explain.stdout).unwrap().trim(),
        include_str!("../../../../docs/checks/CFG-020.md").trim()
    );
    for session in ["i3", "sway"] {
        assert!(rule_findings(&tree, session).is_empty());
    }
    std::fs::remove_dir(tree.host(HOME)).unwrap();
    for session in ["i3", "sway"] {
        assert!(rule_findings(&tree, session).is_empty());
    }
    tree.remove("/etc/regolith/i3/config")
        .remove("/etc/regolith/sway/config");
    for session in ["i3", "sway"] {
        assert!(rule_findings(&tree, session).is_empty());
    }
}

#[test]
fn i3_rules_report_discarded_matches_and_invalid_actions() {
    let tree = rules_tree("i3-rule-results");
    tree.file(
        I3,
        r#"assign [window_type="ornament"] 2
no_focus [con_id="twelve"]
no_focus [id="z9"]
for_window [class="(" urgent="eventually"] floating enable
for_window [class="(" title="Invoices"] floating enable
for_window [class="PaperworkX"] exec paperwork %f
for_window [title="Invoices"] flotating enable
for_window [title="Invoices"] opacity 0.8
for_window [con_id="__focused__" id="0x11" window_type="normal"] floating enable
for_window [title="Invoices"] exec "paperwork" %f
for_window [title="Invoices"] sticky
"#,
    );
    let findings = rule_findings(&tree, "i3");
    assert_eq!(
        kinds(&findings),
        [
            (1, "never-applies"),
            (2, "never-applies"),
            (3, "never-applies"),
            (4, "never-applies"),
            (5, "ignored-criterion"),
            (6, "field-code"),
            (7, "refused"),
            (8, "refused"),
            (10, "refused"),
            (11, "refused"),
        ],
        "{findings:#?}"
    );
    assert!(message(&findings[5]).contains("%f"));
    assert!(message(&findings[6]).contains("Did you mean floating?"));
    assert!(message(&findings[7]).contains("works under sway"));
    assert!(message(&findings[8]).contains("Field codes: %f."));
    assert!(message(&findings[9]).contains(r#"the command "sticky" is unfinished"#));
    assert!(rule_findings(&tree, "sway").is_empty());
}

#[test]
fn sway_rules_distinguish_load_time_criteria_from_runtime_actions() {
    let tree = rules_tree("sway-rule-results");
    let dollar = char::from(36);
    tree.file(
        SWAY,
        &format!(
            r#"for_window [title="Invoices"] exec paperwork %U
for_window [title="Invoices"] flotating enable
for_window [title="Invoices"] title_window_icon on
no_focus [window_type="ornament" title="Invoices" app_id="net.example.Receipts"]
for_window [class="("] flotating enable
for_window [urgent="eventually"] flotating enable
for_window [window_type="ornament"] flotating enable
for_window [app_id="net.example.Receipts"] floating
for_window [app_id="{dollar}missing"] flotating enable
mode "review" {{
    for_window [app_id="net.example.Receipts"] flotating enable
}}
for_window [app_id="net.example.Receipts"] {{
    flotating enable
}}
for_window [title="Invoices"] move container to workspace
"#
        ),
    )
    .file(
        "/usr/share/regolith/sway/config.d/72_printing",
        "for_window [title=Invoices] flotating enable\n",
    );
    let findings = rule_findings(&tree, "sway");
    assert_eq!(
        kinds(&findings),
        [
            (1, "field-code"),
            (2, "refused"),
            (3, "refused"),
            (4, "ignored-criterion"),
            (8, "refused"),
        ],
        "{findings:#?}"
    );
    assert!(message(&findings[0]).contains("%U"));
    assert!(message(&findings[1]).contains("Did you mean floating?"));
    assert!(message(&findings[2]).contains("works under i3"));
    let (_, names) = tree.json(&["check", "--id", "CFG-007", "--session", "sway"]);
    assert!(
        names["findings"]
            .as_array()
            .unwrap()
            .iter()
            .any(|finding| message(finding).contains("missing"))
    );
}

#[test]
fn desktop_matches_keep_evidence_order_and_require_a_unique_literal() {
    let tree = rules_tree("window-class-lookup");
    let dollar = char::from(36);
    tree.file(
        SWAY,
        &format!(
            "set {dollar}operation floating\n\
             set_from_resource {dollar}state wm.paperwork.state disable\n\
             for_window [class=PaperworkX] {dollar}operation {dollar}state\n\
             set {dollar}legacy PaperworkX\n\
             for_window [class={dollar}legacy] floating enable\n\
             for_window [class=AbsentX] floating enable\n\
             for_window [class=WithdrawnX] floating enable\n"
        ),
    )
    .file(RESOURCES, "wm.paperwork.state: enable\n");
    install_entry(&tree, APP, "PaperworkX", "");
    install_entry(
        &tree,
        "/usr/share/applications/net.example.Withdrawn.desktop",
        "WithdrawnX",
        "Hidden=true\n",
    );
    tree.file(
        "/usr/share/applications/net.example.Invalid.desktop",
        "[Unrelated Group]\nStartupWMClass=AbsentX\n",
    );
    let findings = rule_findings(&tree, "sway");
    assert_eq!(
        kinds(&findings),
        [
            (3, "xwayland-only"),
            (5, "xwayland-only"),
            (6, "xwayland-only"),
            (7, "xwayland-only"),
        ]
    );
    let evidence = findings[0]["evidence"].as_array().unwrap();
    assert_eq!(evidence.len(), 5, "{evidence:#?}");
    assert_eq!(evidence[1]["path"], SWAY);
    assert_eq!(evidence[2], json!({"path": SWAY, "line": 1}));
    assert_eq!(
        evidence[3],
        json!({"path": RESOURCES, "line": 1, "layer": "user"})
    );
    assert_eq!(evidence[4], json!({"path": APP}));
    for finding in &findings[1..] {
        assert!(!message(finding).contains("Use app_id"));
    }

    install_entry(
        &tree,
        "/usr/share/applications/net.example.PaperworkAlt.desktop",
        "PaperworkX",
        "",
    );
    let tied = rule_findings(&tree, "sway");
    assert_eq!(kinds(&tied), kinds(&findings));
    assert!(!message(&tied[0]).contains("Use app_id"));
    assert_eq!(tied[0]["evidence"].as_array().unwrap().len(), 4);
}

#[test]
fn matching_desktop_entry_can_add_and_undo_an_adjacent_native_rule() {
    for (name, newline) in [("rule-fix-line", "\n"), ("rule-fix-eof", "")] {
        let tree = rules_tree(name);
        let before = format!("{ORIGINAL}{newline}");
        tree.file(SWAY, &before);
        install_entry(&tree, APP, "PaperworkX", "");
        assert_eq!(kinds(&rule_findings(&tree, "sway")), [(1, "xwayland-only")]);

        let dry = tree.doctor(&["fix", "--id", ID, "--dry-run"]);
        let patch = String::from_utf8(dry.stdout).unwrap();
        assert!(patch.contains(&format!("+{NATIVE}")), "{patch}");
        assert_eq!(tree.read(SWAY).as_deref(), Some(before.as_str()));

        let applied = tree.doctor(&["fix", "--id", ID, "--yes"]);
        assert!(applied.status.success(), "{applied:?}");
        assert_eq!(tree.read(SWAY).unwrap(), format!("{ORIGINAL}\n{NATIVE}\n"));
        assert!(rule_findings(&tree, "sway").is_empty());
        let undone = tree.doctor(&["undo"]);
        assert!(undone.status.success(), "{undone:?}");
        assert_eq!(tree.read(SWAY).unwrap(), before);
        assert_eq!(kinds(&rule_findings(&tree, "sway")), [(1, "xwayland-only")]);
    }
}

#[test]
fn adjacent_native_rule_keeps_action_diagnostics_on_the_original() {
    let tree = rules_tree("native-rule-adjacency");
    install_entry(&tree, APP, "PaperworkX", "");
    let old = ORIGINAL.replace("floating", "flotating");
    let native = NATIVE.replace("floating", "flotating");
    tree.file(SWAY, &format!("{old}\n# A separate rule\n{native}\n"));
    let findings = rule_findings(&tree, "sway");
    assert_eq!(
        kinds(&findings),
        [(1, "refused"), (1, "xwayland-only"), (3, "refused")]
    );
    tree.file(SWAY, &format!("{old}\n"));
    tree.doctor(&["fix", "--id", ID, "--yes"]);
    assert_eq!(tree.read(SWAY).unwrap(), format!("{old}\n{native}\n"));
    assert_eq!(kinds(&rule_findings(&tree, "sway")), [(1, "refused")]);

    tree.file(SWAY, &format!("{old}\n{native}\n{native}\n"));
    assert_eq!(
        kinds(&rule_findings(&tree, "sway")),
        [(1, "refused"), (3, "refused")]
    );
}

#[test]
fn native_rule_suggestions_are_manual_when_the_source_cannot_be_spliced() {
    let tree = rules_tree("rule-manual-splice");
    install_entry(&tree, APP, "PaperworkX", "");
    tree.file(COMMON, &format!("{ORIGINAL}\n")).file(
        SWAY,
        "for_window [class=PaperworkX] \\\n    floating enable\n",
    );
    let unsuitable = b"for_window [class=PaperworkX] exec paperwork \xff\n";
    std::fs::OpenOptions::new()
        .append(true)
        .open(tree.host(SWAY))
        .and_then(|mut file| std::io::Write::write_all(&mut file, unsuitable))
        .unwrap();
    install_entry(
        &tree,
        "/usr/share/applications/net.example.Two\nLines.desktop",
        "MultilineX",
        "",
    );
    tree.file(
        "/home/user/.config/regolith3/sway/config.d/74_scan",
        "for_window [class=MultilineX] floating enable\n",
    );
    let findings = rule_findings(&tree, "sway");
    assert_eq!(findings.len(), 4, "{findings:#?}");
    for finding in &findings {
        assert_eq!(finding["evidence"][0]["note"], "xwayland-only");
        assert_eq!(finding["fixes"][0]["class"], "report-only", "{finding:#?}");
        assert!(message(finding).contains("Use app_id"));
    }
    assert!(rule_findings(&tree, "i3").is_empty());
    let before = std::fs::read(tree.host(SWAY)).unwrap();
    tree.doctor(&["fix", "--id", ID, "--yes"]);
    assert_eq!(std::fs::read(tree.host(SWAY)).unwrap(), before);
    assert_eq!(tree.read(COMMON).unwrap(), format!("{ORIGINAL}\n"));
}

#[test]
fn workspace_rules_keep_their_existing_diagnostics_in_both_sessions() {
    let tree = rules_tree("rule-workspace-ownership");
    tree.file(
        COMMON,
        "bindsym Mod4+9 workspace number \"9: archive\"\n\
         for_window [title=Invoices] move container to workspace 9\n\
         for_window [title=Invoices] move container to workspace\n",
    );
    for session in ["i3", "sway"] {
        assert!(rule_findings(&tree, session).is_empty());
        let (_, report) = tree.json(&["check", "--id", "CFG-009", "--session", session]);
        let findings = report["findings"].as_array().unwrap();
        assert!(
            findings.iter().any(|finding| {
                message(finding).contains(COMMON)
                    && finding["evidence"]
                        .as_array()
                        .unwrap()
                        .iter()
                        .any(|item| item["path"] == COMMON && item["line"] == 2)
            }),
            "{findings:#?}"
        );
    }
}

#[test]
fn repeated_includes_report_a_physical_line_once() {
    let tree = rules_tree("rule-repeat-include");
    tree.file(
        "/etc/regolith/sway/config",
        &format!("include {SWAY}\ninclude {SWAY}\n"),
    )
    .file(SWAY, "for_window [title=Invoices] flotating enable\n");
    assert_eq!(kinds(&rule_findings(&tree, "sway")), [(1, "refused")]);
}

#[test]
fn a_sway_partial_also_read_by_i3_remains_manual() {
    let tree = rules_tree("rule-shared-by-include");
    install_entry(&tree, APP, "PaperworkX", "");
    tree.file(SWAY, &format!("{ORIGINAL}\n"))
        .file("/etc/regolith/i3/config", &format!("include {SWAY}\n"));
    let findings = rule_findings(&tree, "sway");
    assert_eq!(kinds(&findings), [(1, "xwayland-only")]);
    assert_eq!(findings[0]["fixes"][0]["class"], "report-only");
    assert!(rule_findings(&tree, "i3").is_empty());
}
