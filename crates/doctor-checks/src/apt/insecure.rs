//! APT-010: options and apt settings that turn verification off for
//! Regolith sources.

use doctor_core::edit::sources::{Override, SourceOp};
use doctor_core::fix::{Edit, FileEdit, Proposal, Repair};
use doctor_core::sources::{Located, is_false, is_true};
use doctor_core::{CheckError, Context, Evidence, Finding, Severity, apt_conf};

use super::{InsecureOverride, finding, findings, is_regolith_host, live_sources, repair, targets};

const FIX: &str =
    "Remove this override; the Regolith archive is served over verified HTTPS and signed.";

pub(super) fn run(cx: &Context) -> Result<Vec<Finding>, CheckError> {
    fixes(cx).map(findings)
}

/// APT-010's fixes: the source option or field goes; for a configuration
/// setting, every assignment that gives it the insecure value goes, in
/// every file, not only the effective one, so that no earlier one takes
/// over. A configuration file left with nothing but whitespace is removed.
pub(super) fn fixes(cx: &Context) -> Result<Vec<Proposal>, CheckError> {
    let entries = live_sources(cx)?;
    let config = apt_conf::read(&cx.fs)?;
    let mut proposals = Vec::new();
    for target in targets(&entries) {
        let options = &target.entry().options;
        let named: [(Override, &Option<Located<String>>); 3] = [
            (Override::Trusted, &options.trusted),
            (Override::AllowInsecure, &options.allow_insecure),
            (Override::AllowWeak, &options.allow_weak),
        ];
        for (option_name, option) in named {
            let Some(option) = option.as_ref().filter(|o| is_true(&o.value)) else {
                continue;
            };
            let name = option_name.name();
            proposals.push(Proposal {
                finding: finding(
                    InsecureOverride::ID,
                    InsecureOverride::FIX_CLASS,
                    Severity::Warning,
                    format!(
                        "Regolith source {} sets {name}={}, so apt accepts it without verifying it",
                        target.describe(),
                        option.value
                    ),
                    target
                        .at(option.line)
                        .with_note(format!("{name}={}", option.value)),
                    FIX,
                ),
                repair: repair::entry_repair(
                    target.entry(),
                    vec![SourceOp::DropOverride(option_name)],
                ),
            });
        }
    }
    for (normalized, assignment) in config.effective() {
        let key: Vec<String> = assignment
            .key
            .iter()
            .map(|p| p.to_ascii_lowercase())
            .collect();
        let key: Vec<&str> = key.iter().map(String::as_str).collect();
        // What the setting does, and whether its insecure values are the
        // true ones or the false ones.
        let (what, insecure) = match key.as_slice() {
            ["acquire", "https", check @ ("verify-peer" | "verify-host")]
                if is_false(&assignment.value) =>
            {
                (
                    format!(
                        "apt does not verify the HTTPS {} of any host",
                        check_name(check)
                    ),
                    false,
                )
            }
            [
                "acquire",
                "https",
                host,
                check @ ("verify-peer" | "verify-host"),
            ] if is_regolith_host(host) && is_false(&assignment.value) => (
                format!(
                    "apt does not verify the HTTPS {} of the Regolith host {host}",
                    check_name(check)
                ),
                false,
            ),
            ["acquire", "allowinsecurerepositories"] if is_true(&assignment.value) => (
                "apt accepts repositories that are not signed".to_owned(),
                true,
            ),
            _ => continue,
        };
        // Every file that gives the setting an insecure value, in reading
        // order.
        let mut paths: Vec<&str> = Vec::new();
        for other in &config.assignments {
            let matches = other.normalized_key() == normalized
                && if insecure {
                    is_true(&other.value)
                } else {
                    is_false(&other.value)
                };
            if matches && !paths.contains(&other.path.as_str()) {
                paths.push(&other.path);
            }
        }
        let edits = paths
            .into_iter()
            .map(|path| FileEdit {
                path: path.to_owned(),
                edit: Edit::RemoveAptSetting {
                    key: normalized.clone(),
                    value: insecure,
                },
            })
            .collect();
        proposals.push(Proposal {
            finding: finding(
                InsecureOverride::ID,
                InsecureOverride::FIX_CLASS,
                Severity::Warning,
                format!(
                    "{what} ({} \"{}\")",
                    assignment.key.join("::"),
                    assignment.value
                ),
                Evidence::file(&assignment.path)
                    .at_line(assignment.line)
                    .with_note(format!(
                        "{} \"{}\"",
                        assignment.key.join("::"),
                        assignment.value
                    )),
                FIX,
            ),
            repair: Repair::Edits(edits),
        });
    }
    Ok(proposals)
}

fn check_name(key: &str) -> &'static str {
    if key == "verify-peer" {
        "certificate"
    } else {
        "host name"
    }
}

#[cfg(test)]
mod tests {
    use doctor_core::Severity::Warning;

    use super::super::testing::{ARCHIVE, Tree, summary};
    use super::super::*;

    #[test]
    fn source_options_in_both_formats() {
        let tree = Tree::new();
        tree.file(
            "/etc/apt/sources.list",
            format!(
                "deb [trusted=yes allow-weak=no] {ARCHIVE}/ubuntu/stable noble v3.5\ndeb [Allow-Insecure=YES] https://regolith-desktop.io/x noble main\ndeb [trusted=yes] https://example.org/x noble main\ndeb-src [trusted=yes] {ARCHIVE}/ubuntu/stable noble v3.5\n"
            ),
        )
        .file(
            "/etc/apt/sources.list.d/r.sources",
            format!("Types: deb\nURIs: {ARCHIVE}/ubuntu/stable\nSuites: noble\nComponents: v3.5\nTrusted: yes\nAllow-Weak: true\n"),
        );
        assert_eq!(
            summary(&tree.run(InsecureOverride)),
            [
                (Warning, "/etc/apt/sources.list".to_owned(), Some(1)),
                (Warning, "/etc/apt/sources.list".to_owned(), Some(2)),
                (
                    Warning,
                    "/etc/apt/sources.list.d/r.sources".to_owned(),
                    Some(5)
                ),
                (
                    Warning,
                    "/etc/apt/sources.list.d/r.sources".to_owned(),
                    Some(6)
                ),
            ]
        );
    }

    #[test]
    fn effective_configuration_values() {
        let tree = Tree::new();
        tree.file(
            "/etc/apt/apt.conf",
            "Acquire::https::Verify-Peer \"false\";\nAcquire::AllowInsecureRepositories \"1\";\n",
        )
        .file(
            "/etc/apt/apt.conf.d/50regolith",
            "Acquire { https { \"archive.regolith-desktop.com\" {\n  Verify-Host \"Off\";\n}; \"archive.ubuntu.com\" { Verify-Peer \"false\"; }; }; };\n",
        )
        .file(
            "/etc/apt/apt.conf.d/99fix.conf",
            "// restore\nacquire::HTTPS::verify-peer \"true\";\n",
        )
        .file(
            "/etc/apt/apt.conf.d/99zz.bak",
            "Acquire::https::Verify-Host \"false\";\n",
        );
        assert_eq!(
            summary(&tree.run(InsecureOverride)),
            [
                (Warning, "/etc/apt/apt.conf".to_owned(), Some(2)),
                (
                    Warning,
                    "/etc/apt/apt.conf.d/50regolith".to_owned(),
                    Some(2)
                ),
            ]
        );
    }

    #[test]
    fn apt_that_verifies_no_certificate_at_all() {
        let tree = Tree::new();
        tree.file(
            "/etc/apt/apt.conf.d/10insecure",
            "Acquire::https::Verify-Peer \"false\";\nAcquire::https::Verify-Host \"true\";\n",
        );
        let findings = tree.run(InsecureOverride);
        assert_eq!(
            findings
                .iter()
                .map(|f| f.message.as_str())
                .collect::<Vec<_>>(),
            [
                "apt does not verify the HTTPS certificate of any host (Acquire::https::Verify-Peer \"false\")"
            ]
        );
    }
}
