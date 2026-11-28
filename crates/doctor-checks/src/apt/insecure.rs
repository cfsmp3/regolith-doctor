//! APT-010: options and apt settings that turn verification off for
//! Regolith sources.

use doctor_core::sources::{Located, is_false, is_true};
use doctor_core::{CheckError, Context, Evidence, Finding, Severity, apt_conf};

use super::{InsecureOverride, finding, is_regolith_host, live_sources, targets};

const FIX: &str =
    "Remove this override; the Regolith archive is served over verified HTTPS and signed.";

pub(super) fn run(cx: &Context) -> Result<Vec<Finding>, CheckError> {
    let entries = live_sources(cx)?;
    let config = apt_conf::read(&cx.fs)?;
    let mut findings = Vec::new();
    for target in targets(&entries) {
        let options = &target.entry().options;
        let named: [(&str, &Option<Located<String>>); 3] = [
            ("trusted", &options.trusted),
            ("allow-insecure", &options.allow_insecure),
            ("allow-weak", &options.allow_weak),
        ];
        for (name, option) in named {
            let Some(option) = option.as_ref().filter(|o| is_true(&o.value)) else {
                continue;
            };
            findings.push(finding(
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
            ));
        }
    }
    for (_, assignment) in config.effective() {
        let key: Vec<String> = assignment
            .key
            .iter()
            .map(|p| p.to_ascii_lowercase())
            .collect();
        let key: Vec<&str> = key.iter().map(String::as_str).collect();
        let what = match key.as_slice() {
            ["acquire", "https", check @ ("verify-peer" | "verify-host")]
                if is_false(&assignment.value) =>
            {
                format!(
                    "apt does not verify the HTTPS {} of any host",
                    check_name(check)
                )
            }
            [
                "acquire",
                "https",
                host,
                check @ ("verify-peer" | "verify-host"),
            ] if is_regolith_host(host) && is_false(&assignment.value) => {
                format!(
                    "apt does not verify the HTTPS {} of the Regolith host {host}",
                    check_name(check)
                )
            }
            ["acquire", "allowinsecurerepositories"] if is_true(&assignment.value) => {
                "apt accepts repositories that are not signed".to_owned()
            }
            _ => continue,
        };
        findings.push(finding(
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
        ));
    }
    Ok(findings)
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
}
