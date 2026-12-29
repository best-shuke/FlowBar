FlowBar starts rill as a separate process. Its native UI uses AppKit and ServiceManagement
on macOS, Win32 on Windows, and GTK 4 with a StatusNotifierItem on Linux.

rill: https://github.com/best-shuke/rill (MIT, see LICENSE-RILL and NOTICE-RILL).
Release builds enable XPro and include CORE-REVISION.txt and LICENSE-RILL-THIRD-PARTY.txt.
The Windows release also includes LICENSE-WINTUN.txt for the embedded Wintun driver.
Run rill --version to check the bundled core (Contents/Resources/rill on macOS,
next to FlowBar elsewhere). The file named mihomo (mihomo.exe on Windows) is a text
marker for older updaters and uninstallers.

meta-rules-dat: https://github.com/MetaCubeX/meta-rules-dat (GPL-3.0, whose license text is
LICENSE-GPL-3.0). Release builds bundle its geoip.metadb and geosite.dat (as GeoSite.dat),
unmodified, from the release published on the day of the build. The IP data in geoip.metadb
comes from https://github.com/Loyalsoldier/geoip under CC BY-SA 4.0
(https://creativecommons.org/licenses/by-sa/4.0/) and includes GeoLite2 data created by
MaxMind, available from https://www.maxmind.com. Databases FlowBar downloads later come from
the same project or from the profile's geox-url.

On Linux, FlowBar uses the system's GTK 4 libraries (LGPL-2.1-or-later) through dynamic
linking; they are not included in the package.

Rust dependency notices and complete available license files are bundled in
LICENSE-RUST-DEPENDENCIES.txt, generated from the locked Cargo dependency graph.
