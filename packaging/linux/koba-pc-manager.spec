Name:           koba-pc-manager
Version:        %{koba_version}
Release:        %{koba_release}
Summary:        Koba PC Manager
License:        MIT
URL:            https://github.com/KobaProduction/koba-pc-manager
Requires:       systemd, xdg-utils, libX11, libxkbcommon, libwayland-client, libglvnd-glx, libglvnd-egl
Requires:       libXcursor, libXi, libXrandr, libXinerama, libXScrnSaver, libxkbcommon-x11
Recommends:     polkit
Obsoletes:      redmibookmanager <= %{version}
Provides:       redmibookmanager
%global debug_package %{nil}

%description
Native desktop manager with a user session, tray and system diagnostics.

%install
mkdir -p %{buildroot}
cp -a "%{koba_payload}"/. %{buildroot}/

%post
/usr/lib/koba-pc-manager/package-lifecycle configure

%preun
if [ "$1" -eq 0 ]; then
    /usr/lib/koba-pc-manager/package-lifecycle remove
fi

%postun
if [ -d /run/systemd/system ]; then
    systemctl daemon-reload
fi

%files
%{_bindir}/koba-pc-manager
%{_bindir}/redmibook-manager
%dir /usr/lib/koba-pc-manager
/usr/lib/koba-pc-manager/*
/usr/lib/systemd/system/koba-pc-manager-core.service
/usr/lib/systemd/user/koba-pc-manager-session.service
/etc/xdg/autostart/koba-pc-manager.desktop
%{_datadir}/applications/production.koba.PCManager.desktop
%{_datadir}/icons/hicolor/scalable/apps/production.koba.PCManager.svg
%license %{_datadir}/doc/koba-pc-manager/copyright
%license %{_datadir}/doc/koba-pc-manager/third-party-notices.txt
