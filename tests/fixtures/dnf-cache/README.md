dnf5's metadata cache with both the empty `@regolith/regolith` project and
`@regolith/regolith-unstable` enabled, for the tests of DNF-006.

On the `fedora:44` and `fedora:45` container images (dnf5 5.4.6.0), on
2026-12-07:

    dnf install dnf5-plugins
    dnf copr enable @regolith/regolith
    dnf copr enable @regolith/regolith-unstable
    dnf makecache

Copied: `etc/os-release`, the two `.repo` files `dnf copr enable` wrote,
and `repodata/repomd.xml` and the primary list from each
`/var/cache/libdnf5/<id>-<hash>` directory of the two projects. The
directory names are the ones dnf gave. The `@regolith/regolith` lists are
unchanged (`packages="0"`, nothing listed, the same file on both
releases). The `@regolith/regolith-unstable` lists are trimmed to the
entries of `regolith-desktop` and `regolith-look-nord`, binary and
source, each entry kept as it was, the `packages` count set to what is
left and the file compressed with gzip again. The checksums and sizes in
their `repomd.xml` are still those of the full lists as COPR served them.
