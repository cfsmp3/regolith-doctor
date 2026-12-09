//! Which apt entries are Regolith entries, and which of them use the
//! current archive's layout.

use crate::data::{self, Archive};

/// Where a Regolith entry points.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Origin {
    /// The current archive host.
    Current(Layout),
    /// A retired endpoint.
    Retired,
}

/// The path of a current-archive entry.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Layout {
    /// `/<family>/<channel>`, with at most one trailing slash.
    Valid {
        /// `ubuntu` or `debian`.
        family: String,
        /// `stable`, `testing` or `unstable`.
        channel: String,
    },
    /// Any other path.
    Invalid,
}

/// The parts of an http or https URI the checks look at.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HttpUri {
    /// Host, lower-cased, without user information, port or trailing dot.
    pub host: String,
    /// Path, starting with `/` (empty when the URI has none).
    pub path: String,
}

/// Splits an `http://` or `https://` URI (scheme without regard to case).
/// `None` for any other scheme.
pub fn parse_http(uri: &str) -> Option<HttpUri> {
    let (scheme, rest) = uri.split_once("://")?;
    if !scheme.eq_ignore_ascii_case("http") && !scheme.eq_ignore_ascii_case("https") {
        return None;
    }
    let (authority, path) = match rest.find(['/', '?', '#']) {
        Some(i) => (&rest[..i], &rest[i..]),
        None => (rest, ""),
    };
    let path = path.split(['?', '#']).next().unwrap_or_default();
    let host_port = authority.rsplit_once('@').map_or(authority, |(_, h)| h);
    let host = match host_port.rsplit_once(':') {
        Some((host, port)) if port.bytes().all(|b| b.is_ascii_digit()) => host,
        _ => host_port,
    };
    let host = host.trim_end_matches('.').to_ascii_lowercase();
    if host.is_empty() {
        return None;
    }
    Some(HttpUri {
        host,
        path: path.to_owned(),
    })
}

/// Whether `host` is `domain` or one of its subdomains.
fn is_under(host: &str, domain: &str) -> bool {
    host == domain || host.strip_suffix(domain).is_some_and(|p| p.ends_with('.'))
}

/// Whether `host` is a Regolith S3 bucket host:
/// `regolith-<name>.s3.amazonaws.com` or
/// `regolith-<name>.s3.<region>.amazonaws.com`.
fn is_s3_bucket_host(archive: &Archive, host: &str) -> bool {
    let Some(rest) = host
        .strip_prefix(archive.s3_prefix.as_str())
        .and_then(|rest| rest.strip_suffix(archive.s3_domain.as_str()))
        .and_then(|rest| rest.strip_suffix('.'))
    else {
        return false;
    };
    // `rest` is `<name>.s3` or `<name>.s3.<region>`.
    let name = rest.strip_suffix(".s3").or_else(|| {
        let (before, region) = rest.rsplit_once('.')?;
        (!region.is_empty()).then_some(before)?.strip_suffix(".s3")
    });
    name.is_some_and(|name| !name.is_empty())
}

fn is_retired_host(archive: &Archive, host: &str) -> bool {
    archive.retired_domains.iter().any(|d| is_under(host, d)) || is_s3_bucket_host(archive, host)
}

/// Whether a host name belongs to Regolith by itself: the current archive
/// host or a retired Regolith host. Launchpad hosts are shared with other
/// projects and are not included.
pub fn is_regolith_host(host: &str) -> bool {
    let archive = data::archive();
    let host = host.trim_end_matches('.').to_ascii_lowercase();
    host == archive.current_host || is_retired_host(archive, &host)
}

/// Classifies a source URI; `None` when it is not a Regolith entry.
pub fn classify(uri: &str) -> Option<Origin> {
    let archive = data::archive();
    let parsed = parse_http(uri)?;
    if parsed.host == archive.current_host {
        return Some(Origin::Current(layout(archive, &parsed.path)));
    }
    let launchpad = archive.launchpad_hosts.contains(&parsed.host)
        && archive
            .launchpad_paths
            .iter()
            .any(|p| parsed.path.starts_with(p.as_str()));
    (launchpad || is_retired_host(archive, &parsed.host)).then_some(Origin::Retired)
}

fn layout(archive: &Archive, path: &str) -> Layout {
    let trimmed = path.strip_prefix('/').unwrap_or("");
    let trimmed = trimmed.strip_suffix('/').unwrap_or(trimmed);
    match trimmed.split('/').collect::<Vec<_>>().as_slice() {
        [family, channel]
            if archive.families.iter().any(|f| f == family)
                && archive.channels.iter().any(|c| c == channel) =>
        {
            Layout::Valid {
                family: (*family).to_owned(),
                channel: (*channel).to_owned(),
            }
        }
        _ => Layout::Invalid,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn valid(family: &str, channel: &str) -> Option<Origin> {
        Some(Origin::Current(Layout::Valid {
            family: family.into(),
            channel: channel.into(),
        }))
    }

    #[test]
    fn current_archive_layouts() {
        assert_eq!(
            classify("https://archive.regolith-desktop.com/ubuntu/stable"),
            valid("ubuntu", "stable")
        );
        assert_eq!(
            classify("HTTP://Archive.Regolith-Desktop.COM:80/debian/testing/"),
            valid("debian", "testing")
        );
        for bad in [
            "https://archive.regolith-desktop.com/ubuntu/stable//",
            "https://archive.regolith-desktop.com/ubuntu",
            "https://archive.regolith-desktop.com/",
            "https://archive.regolith-desktop.com",
            "https://archive.regolith-desktop.com/fedora/stable",
            "https://archive.regolith-desktop.com/ubuntu/Stable",
            "https://archive.regolith-desktop.com/ubuntu/stable/extra",
            "https://archive.regolith-desktop.com//ubuntu/stable",
        ] {
            assert_eq!(
                classify(bad),
                Some(Origin::Current(Layout::Invalid)),
                "{bad}"
            );
        }
    }

    #[test]
    fn retired_endpoints() {
        for uri in [
            "https://regolith-desktop.org/release-3_1-ubuntu-jammy-amd64",
            "http://user@deb.Regolith-Desktop.IO/x",
            "https://regolith-release-ubuntu-jammy-amd64.s3.amazonaws.com",
            "https://regolith-unstable-ubuntu-focal-amd64.s3.us-east-2.amazonaws.com/",
            "http://ppa.launchpad.net/regolith-linux/release/ubuntu",
            "https://ppa.launchpadcontent.net/regolith-linux/stable/ubuntu",
            "https://ppa.launchpadcontent.net/regolith-desktop/jammy-unstable/ubuntu",
            "http://ppa.launchpad.net/kgilmer/regolith-stable/ubuntu",
            "http://ppa.launchpad.net/kgilmer/regolith-unstable/ubuntu",
            "https://ppa.launchpadcontent.net/kgilmer/speed-ricer/ubuntu",
            "https://archive.regolith-desktop.org/ubuntu/stable",
        ] {
            assert_eq!(classify(uri), Some(Origin::Retired), "{uri}");
        }
    }

    #[test]
    fn other_hosts_and_schemes_are_not_regolith() {
        for uri in [
            "https://archive.ubuntu.com/ubuntu",
            "http://ppa.launchpad.net/other/ppa/ubuntu",
            "http://ppa.launchpad.net/Regolith-Linux/x",
            "https://notregolith-desktop.org/x",
            "https://regolith-.s3.amazonaws.com/x",
            "https://regolith-x.s3..amazonaws.com/x",
            "https://regolith-x.amazonaws.com/x",
            "https://bucket.s3.amazonaws.com/regolith",
            "https://regolith-desktop.com/",
            "https://www.regolith-desktop.com/ubuntu/stable",
            "http://ppa.launchpad.net/kgilmer/other/ubuntu",
            "http://ppa.launchpad.net/KGilmer/regolith-stable/ubuntu",
            "file:///srv/regolith",
            "mirror+http://archive.regolith-desktop.com/ubuntu/stable",
            "tor+https://archive.regolith-desktop.com/ubuntu/stable",
            "ftp://archive.regolith-desktop.com/ubuntu/stable",
        ] {
            assert_eq!(classify(uri), None, "{uri}");
        }
    }

    #[test]
    fn regolith_hosts_for_configuration_scopes() {
        assert!(is_regolith_host("archive.regolith-desktop.com"));
        assert!(is_regolith_host("Deb.Regolith-Desktop.org"));
        assert!(is_regolith_host("regolith-x.s3.amazonaws.com"));
        assert!(is_regolith_host("regolith-x.s3.us-east-2.amazonaws.com"));
        assert!(!is_regolith_host("ppa.launchpad.net"));
        assert!(!is_regolith_host("ppa.launchpadcontent.net"));
        assert!(!is_regolith_host("regolith-desktop.com"));
        assert!(!is_regolith_host("archive.ubuntu.com"));
    }

    #[test]
    fn a_uri_without_a_host_is_no_http_uri() {
        assert_eq!(parse_http("https:///ubuntu/stable"), None);
        assert_eq!(parse_http("http://user@:80/x"), None);
    }
}
