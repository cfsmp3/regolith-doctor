//! APT-011: Ubuntu's `universe` component is not enabled, while Regolith
//! needs packages from it (i3-wm comes from universe).

use doctor_core::{CheckError, Context, Evidence, Finding, Severity, dpkg};

use super::{Universe, finding, is_regolith_uri, live_sources, system::System};

pub(super) fn run(cx: &Context) -> Result<Vec<Finding>, CheckError> {
    let Some(system) = System::read(cx)? else {
        return Ok(Vec::new());
    };
    let Some(codename) = system
        .expected
        .as_deref()
        .filter(|_| system.family == "ubuntu")
    else {
        return Ok(Vec::new());
    };
    let entries = live_sources(cx)?;
    let enabled: Vec<_> = entries
        .iter()
        .filter(|e| e.is_enabled())
        .flat_map(|e| e.deb_combinations())
        .collect();
    let regolith_source = enabled.iter().any(|c| is_regolith_uri(c.uri));
    let regolith_package = dpkg::read_status(&cx.fs)?
        .unwrap_or_default()
        .iter()
        .any(|p| p.name.starts_with("regolith-") && p.is_installed());
    if !regolith_source && !regolith_package {
        return Ok(Vec::new());
    }
    // The distribution's own entries for the release pocket: every other
    // URI whose suite is the codename (the Ubuntu archive or a mirror).
    let archive: Vec<_> = enabled
        .iter()
        .filter(|c| c.suite == codename && !is_regolith_uri(c.uri))
        .collect();
    let Some(first) = archive.first() else {
        return Ok(Vec::new());
    };
    if archive
        .iter()
        .any(|c| c.entry.components.value.iter().any(|x| x == "universe"))
    {
        return Ok(Vec::new());
    }
    Ok(vec![finding(
        Universe::ID,
        Universe::FIX_CLASS,
        Severity::Warning,
        format!(
            "No enabled apt source provides Ubuntu's universe component for {codename}, but packages Regolith depends on, such as i3-wm, come from it: installing or upgrading Regolith stops with \"not installable\""
        ),
        Evidence::file(&first.entry.path)
            .at_line(first.entry.components.line)
            .with_note(first.entry.components.value.join(" ")),
        "Enable universe with `sudo add-apt-repository universe` (or add it to the Components of the Ubuntu entry), then run `sudo apt update`.",
    )])
}

#[cfg(test)]
mod tests {
    use doctor_core::Severity::Warning;

    use super::super::testing::{ARCHIVE, Tree, summary};
    use super::super::*;

    const UBUNTU: &str = "/etc/apt/sources.list.d/ubuntu.sources";
    const REGOLITH: &str = "/etc/apt/sources.list.d/regolith.list";

    fn tree(components: &str) -> Tree {
        let tree = Tree::new();
        tree.ubuntu("noble")
            .file(
                UBUNTU,
                format!("Types: deb\nURIs: http://archive.ubuntu.com/ubuntu/\nSuites: noble noble-updates\nComponents: {components}\nSigned-By: /usr/share/keyrings/ubuntu-archive-keyring.gpg\n"),
            )
            .file(REGOLITH, format!("deb [signed-by=/usr/share/keyrings/regolith-archive-keyring.gpg] {ARCHIVE}/ubuntu/stable noble v3.4\n"));
        tree
    }

    #[test]
    fn a_regolith_system_without_universe() {
        let tree = tree("main restricted");
        assert_eq!(
            summary(&tree.run(Universe)),
            [(Warning, UBUNTU.to_owned(), Some(4))]
        );
        assert!(summary(&tree.run(Universe)).len() == 1);
        let tree = self::tree("main restricted universe multiverse");
        assert!(tree.run(Universe).is_empty());
    }

    #[test]
    fn universe_in_another_line_of_a_mirror_counts() {
        let tree = Tree::new();
        tree.ubuntu("noble")
            .file(
                "/etc/apt/sources.list",
                "deb http://mirror.example.org/ubuntu noble main restricted\ndeb http://mirror.example.org/ubuntu noble universe\n",
            )
            .file(REGOLITH, format!("deb {ARCHIVE}/ubuntu/stable noble v3.4\n"));
        assert!(tree.run(Universe).is_empty());
        // universe only in the updates pocket does not provide the
        // release's packages.
        tree.file(
            "/etc/apt/sources.list",
            "deb http://mirror.example.org/ubuntu noble main restricted\ndeb http://mirror.example.org/ubuntu noble-updates universe\n",
        );
        assert_eq!(
            summary(&tree.run(Universe)),
            [(Warning, "/etc/apt/sources.list".to_owned(), Some(1))]
        );
    }

    #[test]
    fn nothing_to_judge() {
        // No Ubuntu entry at all: what the system uses cannot be told.
        let tree = Tree::new();
        tree.ubuntu("noble").file(
            REGOLITH,
            format!("deb {ARCHIVE}/ubuntu/stable noble v3.4\n"),
        );
        assert!(tree.run(Universe).is_empty());
        // Neither a Regolith source nor a Regolith package.
        let tree = self::tree("main restricted");
        tree.file(REGOLITH, "");
        assert!(tree.run(Universe).is_empty());
        // Debian has no universe.
        let tree = Tree::new();
        tree.file(
            "/etc/os-release",
            "ID=debian\nVERSION_ID=\"13\"\nVERSION_CODENAME=trixie\n",
        )
        .file(
            "/etc/apt/sources.list",
            "deb http://deb.debian.org/debian trixie main\n",
        )
        .file(
            REGOLITH,
            format!("deb {ARCHIVE}/debian/stable trixie v3.5\n"),
        );
        assert!(tree.run(Universe).is_empty());
    }
}
