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
