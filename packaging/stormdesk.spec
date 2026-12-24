# Made by packaging/build-rpm.sh, which gives VERSION, RELEASE, COMMIT and STAGE.
%global debug_package %{nil}
%global __os_install_post %{nil}
Name: stormdesk
Version: %{VERSION}
Release: %{RELEASE}
Summary: The stormdesk desktop: compositor, panel, settings and session
License: MIT
URL: https://github.com/glennswest/stormdesk
VCS: git:https://github.com/glennswest/stormdesk#%{COMMIT}
Requires: filesystem
# Keymaps and fonts are data files that the programs read.
Requires: xkeyboard-config
Requires: default-fonts-core-sans
# The compositor loads these while it runs, so rpmbuild does not see them. The other C libraries
# it finds itself. All of them go with #83.
Requires: libEGL.so.1()(64bit)
Requires: libGLESv2.so.2()(64bit)
Recommends: stormdesk-terminal

%description
A desktop for Wayland: windows with a panel, a settings app and a session.
Built from commit %{COMMIT}.

%package greeter
Summary: Login to the stormdesk desktop
Requires: stormdesk = %{version}-%{release}

%description greeter
stormdesk-login, which init starts, and the greeter it shows.
Built from commit %{COMMIT}.

%package terminal
Summary: stormdesk's terminal
Requires: default-fonts-core-sans
Requires: default-fonts-core-mono

%description terminal
A terminal for Wayland desktops.
Built from commit %{COMMIT}.

%install
cp -a %{STAGE}/. %{buildroot}/

%files
%attr(0755,root,root) /usr/bin/stormdesk-compositor
%attr(0755,root,root) /usr/bin/stormdesk-shell
%attr(0755,root,root) /usr/bin/stormdesk-settings
%attr(0755,root,root) /usr/bin/stormdesk-settingsd
%attr(0755,root,root) /usr/bin/stormdesk-notifyd
%attr(0755,root,root) /usr/bin/stormdesk-session
/usr/share/wayland-sessions/stormdesk.desktop
/usr/lib/systemd/user/stormdesk-*
/usr/share/applications/stormdesk-settings.desktop
/usr/share/xdg-desktop-portal/portals/stormdesk.portal
/usr/share/xdg-desktop-portal/stormdesk-portals.conf
/usr/share/icons/stormdesk
/usr/share/doc/stormdesk

%files greeter
%attr(0755,root,root) /usr/bin/stormdesk-login
%attr(0755,root,root) /usr/bin/stormdesk-greeter

%files terminal
%attr(0755,root,root) /usr/bin/stormdesk-terminal
/usr/share/applications/stormdesk-terminal.desktop
