//! What the enabled Regolith repositories of an rpm system offer, from
//! dnf's metadata cache, so that advice names only packages that exist.
//!
//! dnf5 keeps each repository's metadata in `/var/cache/libdnf5/<id>-<hash>`
//! (the hash follows the repository's addresses): `repodata/repomd.xml`
//! names the primary list, which COPR serves gzip-compressed. Nothing is
//! downloaded and no program runs. The answer is complete only when every
//! enabled Regolith repository (see the DNF checks) has a primary list the
//! doctor can read; otherwise a name found is offered and any other name
//! is unknown. On a dpkg system, or when dnf's configuration cannot be
//! read, nothing is known.

use std::collections::BTreeSet;

use doctor_core::installed::PackageSystem;
use doctor_core::{Context, RootFs, inflate};

use crate::data;
use crate::dnf::model::{Model, Need};

/// dnf5's system cache directory.
const CACHE: &str = "/var/cache/libdnf5";

/// The most an uncompressed primary list may hold. COPR's for Regolith is
/// about 2 MiB; Fedora's own lists are larger but are not read.
const LIMIT: usize = 256 << 20;

/// Whether the repositories offer a package.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Offered {
    /// A repository lists it.
    Yes,
    /// Every repository's list was read and none has it.
    No,
    /// The lists could not all be read.
    Unknown,
}

/// The binary packages the enabled Regolith repositories offer.
#[derive(Debug, Clone, Default)]
pub(crate) struct Offer {
    names: BTreeSet<String>,
    complete: bool,
}

impl Offer {
    /// What the root's dnf cache tells; nothing on a dpkg system.
    pub(crate) fn read(cx: &Context) -> Offer {
        if !matches!(PackageSystem::of(&cx.fs), Ok(PackageSystem::Rpm)) {
            return Offer::default();
        }
        let Ok(Some(model)) = Model::load(cx, Need::Expanded) else {
            return Offer::default();
        };
        if !model.parse_errors.is_empty() {
            return Offer::default();
        }
        let copr = data::copr();
        let ids: Vec<&str> = model
            .repos
            .iter()
            .filter(|r| r.enabled.value && !r.regolith_items(&model.vars, copr).is_empty())
            .map(|r| r.id.as_str())
            .collect();
        let entries = cx.fs.read_dir(CACHE).unwrap_or_default();
        let mut offer = Offer {
            names: BTreeSet::new(),
            complete: true,
        };
        for id in ids {
            match repo_names(&cx.fs, &entries, id) {
                Some(names) => offer.names.extend(names),
                None => offer.complete = false,
            }
        }
        offer
    }

    /// Whether `name` is offered.
    pub(crate) fn offers(&self, name: &str) -> Offered {
        if self.names.contains(name) {
            Offered::Yes
        } else if self.complete {
            Offered::No
        } else {
            Offered::Unknown
        }
    }
}

/// The package names of one repository's cached primary list: the newest
/// of its cache directories that has one. `None` when none can be read.
fn repo_names(fs: &RootFs, entries: &[String], id: &str) -> Option<BTreeSet<String>> {
    let mut candidates: Vec<(std::time::SystemTime, String)> = entries
        .iter()
        .filter(|name| is_cache_dir(name, id))
        .filter_map(|name| {
            let repomd = format!("{CACHE}/{name}/repodata/repomd.xml");
            let modified = fs.stat(&repomd).ok()??.modified?;
            Some((modified, format!("{CACHE}/{name}")))
        })
        .collect();
    candidates.sort();
    candidates
        .iter()
        .rev()
        .find_map(|(_, dir)| primary_names(fs, dir))
}

/// Whether a cache entry belongs to repository `id`: `<id>-` and sixteen
/// lower-case hexadecimal digits.
fn is_cache_dir(name: &str, id: &str) -> bool {
    name.strip_prefix(id)
        .and_then(|rest| rest.strip_prefix('-'))
        .is_some_and(|hash| {
            hash.len() == 16
                && hash
                    .bytes()
                    .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
        })
}

/// The names in the primary list `dir/repodata/repomd.xml` names, when it
/// is plain or gzip-compressed XML.
fn primary_names(fs: &RootFs, dir: &str) -> Option<BTreeSet<String>> {
    primary_list(fs, dir).map(|(_, names)| names)
}

/// The cache directory dnf5 keeps the metadata of the repository `id` in,
/// when `first_url` is the first item of its expanded `baseurl`: `<id>-`
/// and the first sixteen hexadecimal digits of that item's SHA-256, as
/// libdnf5 names it (a metalink or a mirror list would be hashed in its
/// place; COPR's repository files set neither). The directory follows the
/// release, so the cache of the release before an upgrade is another one.
pub(crate) fn cache_dir(id: &str, first_url: &str) -> String {
    let hash = doctor_core::sha256::hex(first_url.as_bytes());
    format!("{CACHE}/{id}-{}", &hash[..16])
}

/// The path of the primary list `dir/repodata/repomd.xml` names and the
/// binary packages it lists, when it is plain or gzip-compressed XML;
/// `None` when either file is missing or cannot be read.
pub(crate) fn primary_list(fs: &RootFs, dir: &str) -> Option<(String, BTreeSet<String>)> {
    let repomd = fs
        .read_to_string(format!("{dir}/repodata/repomd.xml"))
        .ok()??;
    let href = primary_href(&repomd)?;
    if href.contains("..") || href.starts_with('/') {
        return None;
    }
    let path = format!("{dir}/{href}");
    let bytes = fs.read(&path).ok()??;
    let xml = if href.ends_with(".gz") {
        inflate::gunzip(&bytes, LIMIT).ok()?
    } else if href.ends_with(".xml") {
        bytes
    } else {
        return None;
    };
    Some((path, package_names(&String::from_utf8_lossy(&xml))))
}

/// The `href` of the primary list's location in `repomd.xml`.
fn primary_href(repomd: &str) -> Option<&str> {
    let data = repomd.split("<data ").find(|d| {
        d.split('>')
            .next()
            .is_some_and(|attrs| attrs.contains("type=\"primary\""))
    })?;
    let after = data.split_once("<location")?.1;
    let href = after.split_once("href=\"")?.1;
    href.split_once('"').map(|(h, _)| h)
}

/// The names of the binary packages of a primary list (source packages
/// left out).
fn package_names(xml: &str) -> BTreeSet<String> {
    let mut names = BTreeSet::new();
    for package in xml.split("<package type=\"rpm\">").skip(1) {
        let package = package.split("</package>").next().unwrap_or_default();
        let element = |tag: &str| {
            let open = format!("<{tag}>");
            let rest = package.split_once(open.as_str())?.1;
            rest.split_once("</").map(|(value, _)| value.trim())
        };
        let (Some(name), Some(arch)) = (element("name"), element("arch")) else {
            continue;
        };
        if arch != "src" && !name.is_empty() {
            names.insert(name.to_owned());
        }
    }
    names
}

#[cfg(test)]
pub(crate) mod tests {
    use doctor_core::archive::gzip;
    use doctor_core::testutil::TempTree;

    use super::*;

    /// The repository file `dnf copr enable @regolith/regolith-unstable`
    /// writes, trimmed to what matters.
    pub(crate) const COPR_REPO: &str = "[copr:copr.fedorainfracloud.org:group_regolith:regolith-unstable]\nname=Copr repo for regolith-unstable\nbaseurl=https://download.copr.fedorainfracloud.org/results/@regolith/regolith-unstable/fedora-$releasever-$basearch/\nenabled=1\n";

    /// The repository id of [`COPR_REPO`].
    pub(crate) const COPR_ID: &str =
        "copr:copr.fedorainfracloud.org:group_regolith:regolith-unstable";

    /// A primary list offering `names` as noarch packages, and each one's
    /// source package.
    pub(crate) fn primary(names: &[&str]) -> String {
        let mut xml = String::from("<?xml version=\"1.0\"?>\n<metadata packages=\"0\">\n");
        for name in names {
            for arch in ["noarch", "src"] {
                xml.push_str(&format!(
                    "<package type=\"rpm\">\n  <name>{name}</name>\n  <arch>{arch}</arch>\n  <version epoch=\"0\" ver=\"1\" rel=\"1\"/>\n</package>\n"
                ));
            }
        }
        xml.push_str("</metadata>\n");
        xml
    }

    /// Makes `tree` a Fedora 44 system with the Regolith COPR enabled and,
    /// when `names` is given, its metadata cached offering those packages.
    pub(crate) fn fedora_with_copr(tree: &TempTree, names: Option<&[&str]>) {
        tree.file("/etc/os-release", "ID=fedora\nVERSION_ID=44\n")
            .file("/proc/sys/kernel/arch", "x86_64\n")
            .file(
                "/etc/yum.repos.d/_copr:copr.fedorainfracloud.org:group_regolith:regolith-unstable.repo",
                COPR_REPO,
            );
        if let Some(names) = names {
            let dir = format!("{CACHE}/{COPR_ID}-b2655adbcb051bbf/repodata");
            tree.file(
                &format!("{dir}/repomd.xml"),
                "<repomd>\n  <data type=\"primary\">\n    <location href=\"repodata/abc-primary.xml.gz\"/>\n  </data>\n  <data type=\"filelists\">\n    <location href=\"repodata/def-filelists.xml.gz\"/>\n  </data>\n</repomd>\n",
            )
            .file(
                &format!("{dir}/abc-primary.xml.gz"),
                gzip(primary(names).as_bytes()),
            );
        }
    }

    fn offer(tree: &TempTree) -> Offer {
        Offer::read(&Context::new(RootFs::new(tree.root()).unwrap()))
    }

    #[test]
    fn a_cached_primary_list_tells_what_is_offered() {
        let tree = TempTree::new();
        fedora_with_copr(&tree, Some(&["regolith-look-nord", "i3xrocks-time"]));
        let offer = offer(&tree);
        assert_eq!(offer.offers("regolith-look-nord"), Offered::Yes);
        assert_eq!(offer.offers("i3xrocks-time"), Offered::Yes);
        assert_eq!(offer.offers("regolith-look-catppuccin"), Offered::No);
    }

    #[test]
    fn without_a_cache_nothing_is_known() {
        let tree = TempTree::new();
        fedora_with_copr(&tree, None);
        assert_eq!(offer(&tree).offers("regolith-look-nord"), Offered::Unknown);
    }

    #[test]
    fn a_disabled_repository_offers_nothing() {
        let tree = TempTree::new();
        fedora_with_copr(&tree, Some(&["regolith-look-nord"]));
        tree.file(
            "/etc/yum.repos.d/_copr:copr.fedorainfracloud.org:group_regolith:regolith-unstable.repo",
            COPR_REPO.replace("enabled=1", "enabled=0"),
        );
        assert_eq!(offer(&tree).offers("regolith-look-nord"), Offered::No);
    }

    #[test]
    fn a_dpkg_system_knows_nothing() {
        let tree = TempTree::new();
        fedora_with_copr(&tree, Some(&["regolith-look-nord"]));
        tree.file("/etc/os-release", "ID=ubuntu\nVERSION_CODENAME=noble\n");
        assert_eq!(offer(&tree).offers("regolith-look-nord"), Offered::Unknown);
    }

    #[test]
    fn a_compressed_list_the_doctor_cannot_read_is_unknown() {
        let tree = TempTree::new();
        fedora_with_copr(&tree, None);
        let dir = format!("{CACHE}/{COPR_ID}-b2655adbcb051bbf/repodata");
        tree.file(
            &format!("{dir}/repomd.xml"),
            "<repomd><data type=\"primary\"><location href=\"repodata/x-primary.xml.zst\"/></data></repomd>",
        )
        .file(&format!("{dir}/x-primary.xml.zst"), "zstd");
        assert_eq!(offer(&tree).offers("regolith-look-nord"), Offered::Unknown);
    }

    #[test]
    fn cache_directories_and_lists_parse() {
        assert!(is_cache_dir("repo-0123456789abcdef", "repo"));
        assert!(!is_cache_dir("repo-0123456789abcde", "repo"));
        assert!(!is_cache_dir("repo-x-0123456789abcdef", "repo"));
        assert!(!is_cache_dir("repo-0123456789ABCDEF", "repo"));
        assert_eq!(
            primary_href(
                "<data type=\"other\"><location href=\"o.gz\"/></data><data type=\"primary\">\n<location xml:base=\"x\" href=\"p.gz\"/></data>"
            ),
            Some("p.gz")
        );
        let names = package_names(&primary(&["a", "b"]));
        assert_eq!(names.into_iter().collect::<Vec<_>>(), ["a", "b"]);
    }
}
