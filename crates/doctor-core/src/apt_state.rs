//! apt's own state under the root: which packages were installed
//! automatically (`/var/lib/apt/extended_states`) and the names of the
//! package lists `apt update` keeps under `/var/lib/apt/lists/`.

use std::collections::BTreeMap;

use crate::dpkg;
use crate::rootfs::{FsError, RootFs};

/// apt's record of automatically installed packages.
pub const EXTENDED_STATES: &str = "/var/lib/apt/extended_states";

/// The directory of downloaded package lists.
pub const LISTS_DIR: &str = "/var/lib/apt/lists";

/// The packages `extended_states` marks `Auto-Installed: 1`, with the line
/// of each one's `Package:` field. Stanzas for another architecture than
/// `native` (other than `all`) are left out; with no native architecture,
/// none are.
pub fn parse_extended_states(text: &str, native: Option<&str>) -> BTreeMap<String, u32> {
    let mut auto = BTreeMap::new();
    for stanza in dpkg::parse_status(text) {
        let ours = match (stanza.architecture.as_deref(), native) {
            (Some(arch), Some(native)) => arch == native || arch == "all",
            _ => true,
        };
        if ours && stanza.field("Auto-Installed").map(str::trim) == Some("1") {
            auto.entry(stanza.name).or_insert(stanza.line);
        }
    }
    auto
}

/// Reads `extended_states`; `None` when it is absent, in which case nothing
/// counts as automatically installed.
pub fn read_extended_states(
    fs: &RootFs,
    native: Option<&str>,
) -> Result<Option<BTreeMap<String, u32>>, FsError> {
    Ok(fs
        .read_to_string(EXTENDED_STATES)?
        .map(|text| parse_extended_states(&text, native)))
}

/// Path of the uncompressed `Packages` list apt keeps for one `deb` URI,
/// suite, component and architecture, as `apt-get indextargets` names it:
/// the index URI `<uri>/dists/<suite>/<component>/binary-<arch>/Packages`
/// without its scheme and user information, with characters apt escapes
/// written as `%xx` and every `/` turned into `_`.
pub fn list_path(uri: &str, suite: &str, component: &str, arch: &str) -> String {
    let base = uri.strip_suffix('/').unwrap_or(uri);
    let index = format!("{base}/dists/{suite}/{component}/binary-{arch}/Packages");
    format!("{LISTS_DIR}/{}", uri_to_file_name(&index))
}

/// Paths of the signed and unsigned release headers, in preference order.
pub fn release_paths(uri: &str, suite: &str) -> [String; 2] {
    let base = uri.strip_suffix('/').unwrap_or(uri);
    ["InRelease", "Release"].map(|name| {
        let index = format!("{base}/dists/{suite}/{name}");
        format!("{LISTS_DIR}/{}", uri_to_file_name(&index))
    })
}

/// apt's `URItoFileName`.
fn uri_to_file_name(uri: &str) -> String {
    let rest = uri.split_once("://").map_or(uri, |(_, rest)| rest);
    let (authority, path) = rest.find('/').map_or((rest, ""), |i| rest.split_at(i));
    let host = authority
        .rsplit_once('@')
        .map_or(authority, |(_, host)| host);
    let mut name = String::with_capacity(rest.len());
    for byte in host.bytes().chain(path.bytes()) {
        match byte {
            b'/' => name.push('_'),
            b'\\' | b'|' | b'{' | b'}' | b'[' | b']' | b'<' | b'>' | b'"' | b'^' | b'~' | b'_'
            | b'=' | b'!' | b'@' | b'#' | b'$' | b'%' | b'&' | b'*' => {
                name.push_str(&format!("%{byte:02x}"));
            }
            byte if byte <= 0x20 || byte >= 0x7f => name.push_str(&format!("%{byte:02x}")),
            byte => name.push(char::from(byte)),
        }
    }
    name
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn auto_installed_packages_of_the_native_architecture() {
        let text = "Package: core-dep\nArchitecture: amd64\nAuto-Installed: 1\n\nPackage: manual\nArchitecture: amd64\nAuto-Installed: 0\n\nPackage: foreign\nArchitecture: i386\nAuto-Installed: 1\n\nPackage: noarch\nAuto-Installed: 1\n";
        let auto = parse_extended_states(text, Some("amd64"));
        assert_eq!(
            auto.into_iter().collect::<Vec<_>>(),
            [("core-dep".to_owned(), 1), ("noarch".to_owned(), 13)]
        );
        assert_eq!(parse_extended_states(text, None).len(), 3);
    }

    #[test]
    fn list_names_follow_apt() {
        assert_eq!(
            list_path(
                "https://archive.regolith-desktop.com/ubuntu/stable",
                "resolute",
                "v3.5",
                "amd64"
            ),
            "/var/lib/apt/lists/archive.regolith-desktop.com_ubuntu_stable_dists_resolute_v3.5_binary-amd64_Packages"
        );
        assert_eq!(
            list_path(
                "http://user@archive.regolith-desktop.com:8080/debian/testing/",
                "testing",
                "main",
                "arm64"
            ),
            "/var/lib/apt/lists/archive.regolith-desktop.com:8080_debian_testing_dists_testing_main_binary-arm64_Packages"
        );
        assert_eq!(
            uri_to_file_name("http://h/a_b~c%d e"),
            "h_a%5fb%7ec%25d%20e"
        );
    }
}
