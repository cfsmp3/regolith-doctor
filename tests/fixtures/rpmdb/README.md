rpm databases written by rpm itself, for the tests of the SQLite and rpm
header readers.

`regolith-fixture.spec` builds three noarch packages:

- `regolith-fixture` 1.2-3, vendor `Fedora Copr - group @regolith` (the
  vendor COPR writes for the `@regolith` group): a `%config(noreplace)`
  file, an executable, a symbolic link, a `%doc` file and a `%ghost` file;
  it requires `fixture-base`, recommends `fixture-weak` and provides
  `regolith-desktop-session`;
- `fixture-base` 2:1.2-3, vendor `Fedora Project`, with an epoch;
- `fixture-weak` 1.2-3, vendor `Fedora Project`, which supplements
  `(regolith-fixture and fixture-base)`.

Each `fedora-<release>/rpmdb.sqlite` is what the `fedora:<release>`
container image's rpm (6.0.2 on Fedora 44, 6.1.0 on Fedora 45) wrote:

    rpmbuild -bb regolith-fixture.spec
    rpm --root /fxroot --initdb
    rpm --root /fxroot -i --nodeps --nosignature --excludedocs \
        fixture-base-*.rpm regolith-fixture-*.rpm fixture-weak-*.rpm
    sqlite3 /fxroot/usr/lib/sysimage/rpm/rpmdb.sqlite \
        'PRAGMA wal_checkpoint(TRUNCATE); VACUUM;'

`--excludedocs` leaves the `%doc` file not installed (file state 2). The
last step folds rpm's write-ahead log into the file, so each database is
one file; the index tables rpm keeps beside `Packages` are all there.

`fedora-44-vendors/rpmdb.sqlite` holds real packages of five sources, for
the tests of PKG-012, as the `fedora:44` image's rpm (6.0.2) recorded them
on 2026-12-07:

- `regolith-look-nord` and `regolith-look-default`, downloaded from
  `@regolith/regolith-unstable` (vendor `Fedora Copr - group @regolith`);
- `remontoire` 1.4.4-1.fc44, downloaded from the `x3mboy/remontoire` COPR
  (vendor `Fedora Copr - user x3mboy`);
- `gnome-flashback` 3.58.0-2.fc44, downloaded from Fedora's `updates`
  (vendor `Fedora Project`);
- `regolith-look-ayu`, rebuilt from the `regolith-look-extra` source
  package of `@regolith/regolith-unstable` with
  `rpmbuild --rebuild --define 'vendor Fedora Copr - user borispf' --define 'dist .fc44.9'`,
  standing in for a build of the old `borispf/regolith` COPR, which no
  longer has a Fedora 44 repository;
- `regolith-look-dracula`, rebuilt the same way with
  `--define 'dist .fc44.local'` and no vendor, as a build by hand has.

They were recorded without their files:

    rpm --root /fxroot --initdb
    rpm --root /fxroot -i --justdb --nodeps --nosignature *.rpm
    sqlite3 /fxroot/usr/lib/sysimage/rpm/rpmdb.sqlite \
        'PRAGMA wal_checkpoint(TRUNCATE); VACUUM;'
