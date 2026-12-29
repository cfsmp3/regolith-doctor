//! The release metadata associated with a downloaded apt index.

use crate::apt_state::{LISTS_DIR, release_paths};
use crate::rootfs::{FsError, RootFs};

/// Fields used by apt's archive pin selectors and policy.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Release {
    /// Distribution or vendor that published the index.
    pub origin: Option<String>,
    /// Archive label.
    pub label: Option<String>,
    /// Suite from the header.
    pub suite: Option<String>,
    /// Codename from the header.
    pub codename: Option<String>,
    /// Release version, where declared.
    pub version: Option<String>,
    /// Whether apt should avoid automatically selecting this archive.
    pub not_automatic: bool,
    /// Whether packages already installed from this archive may upgrade.
    pub but_automatic_upgrades: bool,
}

/// Extracts the release stanza, skipping a clear-signature envelope when present.
fn parse(text: &str, signed: bool) -> Release {
    let mut lines = text.lines();
    if signed {
        for line in lines.by_ref() {
            if line.trim().is_empty() {
                break;
            }
        }
    }
    let mut release = Release::default();
    for line in lines {
        if line.trim().is_empty() || line.starts_with("-----BEGIN PGP SIGNATURE-----") {
            break;
        }
        let Some((name, value)) = line.split_once(':') else {
            continue;
        };
        let value = value.trim();
        match name.to_ascii_lowercase().as_str() {
            "origin" => release.origin = Some(value.to_owned()),
            "label" => release.label = Some(value.to_owned()),
            "suite" => release.suite = Some(value.to_owned()),
            "codename" => release.codename = Some(value.to_owned()),
            "version" => release.version = Some(value.to_owned()),
            "notautomatic" => release.not_automatic = value.eq_ignore_ascii_case("yes"),
            "butautomaticupgrades" => {
                release.but_automatic_upgrades = value.eq_ignore_ascii_case("yes");
            }
            _ => {}
        }
    }
    release
}

/// Replaces the standard lists directory with the effective apt directory.
pub(crate) fn index_path(dir: &str, path: &str) -> String {
    format!(
        "{}{}",
        dir.trim_end_matches('/'),
        path.strip_prefix(LISTS_DIR).unwrap_or(path)
    )
}

/// Reads the release header for an enabled pair.
pub fn read(fs: &RootFs, dir: &str, uri: &str, suite: &str) -> Result<Option<Release>, FsError> {
    for (index, path) in release_paths(uri, suite).into_iter().enumerate() {
        if let Some(text) = fs.read_to_string(index_path(dir, &path))? {
            return Ok(Some(parse(&text, index == 0)));
        }
    }
    Ok(None)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn signed_and_plain_headers() {
        let header = "Origin: Example\nSuite: primary\nVersion: 26.04\nNotAutomatic: yes\n";
        let signed = format!(
            "-----BEGIN PGP SIGNED MESSAGE-----\nHash: SHA256\n\n{header}-----BEGIN PGP SIGNATURE-----\nSuite: ignored\n"
        );
        assert_eq!(parse(header, false), parse(&signed, true));
        assert_eq!(parse(header, false).suite.as_deref(), Some("primary"));
        assert!(parse(header, false).not_automatic);
    }

    #[test]
    fn release_fields_are_case_insensitive_and_stop_at_the_next_stanza() {
        let release = parse(
            "Label: Archive\nSuite: stable-backports\nCodename: trixie-backports\nunknown line\nNotAutomatic: YES\nButAutomaticUpgrades: Yes\nDescription: ignored\n\nLabel: another stanza\n",
            false,
        );
        assert_eq!(
            release,
            Release {
                label: Some("Archive".into()),
                suite: Some("stable-backports".into()),
                codename: Some("trixie-backports".into()),
                not_automatic: true,
                but_automatic_upgrades: true,
                ..Release::default()
            }
        );
    }
}
