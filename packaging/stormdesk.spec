# Made by packaging/build-rpm.sh, which gives VERSION, RELEASE, COMMIT and STAGE.
%global debug_package %{nil}
%global __os_install_post %{nil}
# rpmbuild takes a table that static programs have, too, for the wish for a loader that reads it, and only
# glibc provides that (ADR-0016).
%global __requires_exclude ^rtld\\(GNU_HASH\\)$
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
Recommends: stormdesk-terminal
# No message bus is asked for: a session that is given none starts stormdesk-bus (ADR-0018).

%description
A desktop for Wayland: windows with a panel, a settings app and a session.
Built from commit %{COMMIT}.

%package greeter
Summary: Login to the stormdesk desktop
Requires: stormdesk = %{version}-%{release}
# The logins, with a password (ADR-0020) and automatic (ADR-0019), and that this login has the latter.
Requires: pam-session
# Older ones do not know --check, and would refuse every password (#146).
Conflicts: lite-pam-session < 0.1.0-20261230085634
Recommends: sudo
Provides: stormdesk-login(automatic)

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
%attr(0755,root,root) /usr/bin/stormdesk-open
%attr(0755,root,root) /usr/bin/stormdesk-bus
%attr(0755,root,root) /usr/bin/stormdesk-session
/usr/share/wayland-sessions/stormdesk.desktop
/usr/lib/systemd/user/stormdesk-*
/usr/share/applications/stormdesk-settings.desktop
/usr/share/xdg-desktop-portal/portals/stormdesk.portal
/usr/share/xdg-desktop-portal/stormdesk-portals.conf
/usr/share/icons/stormdesk
%dir /usr/share/stormsettings
%dir /usr/share/stormsettings/pages
/usr/share/stormsettings/pages/date-time
/usr/share/doc/stormdesk

%files greeter
%attr(0755,root,root) /usr/bin/stormdesk-login
%attr(0755,root,root) /usr/bin/stormdesk-greeter
%attr(0755,root,root) /usr/bin/stormdesk-early
%config(noreplace) %attr(0644,root,root) /etc/pam.d/stormdesk
%config(noreplace) %attr(0644,root,root) /etc/pam.d/stormdesk-autologin
%dir /etc/stormdesk
%dir /usr/libexec/stormdesk
%attr(0755,root,root) /usr/libexec/stormdesk/early-files
/usr/lib/systemd/system/stormdesk-login.service
/usr/lib/systemd/system/display-manager.service
/usr/lib/systemd/system/graphical.target.wants/stormdesk-login.service

%files terminal
%attr(0755,root,root) /usr/bin/stormdesk-terminal
/usr/share/applications/stormdesk-terminal.desktop
