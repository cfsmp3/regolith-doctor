dnf5 configuration as the `fedora:44` and `fedora:45` container images
have it after a few dnf commands, for the tests of the DNF checks and of
dnf's versionlock and install reasons.

On both releases (dnf5 5.4.6):

    dnf install dnf5-plugins
    dnf copr enable @regolith/regolith-unstable
    dnf copr enable @regolith/regolith-testing
    dnf config-manager setopt \
        copr:copr.fedorainfracloud.org:group_regolith:regolith-unstable.gpgcheck=0

The files are copied unchanged: `etc/os-release`, `etc/dnf/dnf.conf`,
`usr/share/dnf5/libdnf.conf.d/20-fedora-defaults.conf`, the `.repo`
files, and on Fedora 44 the override file `config-manager` wrote
(`etc/dnf/repos.override.d/99-config_manager.repo`; the Fedora 45 copy
leaves it out). Fedora 45 keeps Fedora's own repository files in
`/usr/share/dnf5/repos.d`, Fedora 44 in `/etc/yum.repos.d`.
