Name:           regolith-fixture
Version:        1.2
Release:        3%{?dist}
Summary:        Fixture package for regolith-doctor tests
License:        Apache-2.0
Vendor:         Fedora Copr - group @regolith
BuildArch:      noarch
Requires:       fixture-base
Recommends:     fixture-weak
Provides:       regolith-desktop-session

%description
Fixture.

%package -n fixture-base
Summary:        Base fixture
Vendor:         Fedora Project
Epoch:          2

%description -n fixture-base
Base.

%package -n fixture-weak
Summary:        Weak fixture
Vendor:         Fedora Project
Supplements:    (regolith-fixture and fixture-base)

%description -n fixture-weak
Weak.

%install
mkdir -p %{buildroot}/etc/regolith/fixture %{buildroot}/usr/bin %{buildroot}/usr/share/doc/regolith-fixture %{buildroot}/var/lib/fixture
printf 'x\n' > %{buildroot}/etc/regolith/fixture/config
printf '#!/bin/sh\n' > %{buildroot}/usr/bin/fixture-tool
chmod 755 %{buildroot}/usr/bin/fixture-tool
ln -s fixture-tool %{buildroot}/usr/bin/fixture-alias
printf 'doc\n' > %{buildroot}/usr/share/doc/regolith-fixture/README
printf 'base\n' > %{buildroot}/usr/bin/fixture-base
printf 'weak\n' > %{buildroot}/usr/bin/fixture-weak

%files
%dir /etc/regolith/fixture
%config(noreplace) /etc/regolith/fixture/config
/usr/bin/fixture-tool
/usr/bin/fixture-alias
%doc /usr/share/doc/regolith-fixture/README
%ghost /var/lib/fixture/state

%files -n fixture-base
/usr/bin/fixture-base

%files -n fixture-weak
/usr/bin/fixture-weak
