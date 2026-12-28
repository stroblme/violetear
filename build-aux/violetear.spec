# `make rpm` packs the tree `make install` staged, so nothing here builds. rpm names the library
# behind each soname the binaries link by itself.
Name:           violetear
Version:        %{ver}
Release:        1%{?dist}
Summary:        Photo manager and light editor
License:        GPL-3.0-or-later
URL:            https://github.com/stroblme/violetear
# What no linked library names, by capability where Fedora and openSUSE name the packages apart.
# GTK's GL ends the app at its start without libGLESv2, and GStreamer at its first video without
# playbin3.
Requires:       libGLESv2.so.2()(64bit)
Requires:       gstreamer1(element-playbin3)()(64bit)
# Each of these serves one feature. The first three read a phone's or a camera's H.264 videos and
# their sound.
Recommends:     gstreamer1(element-qtdemux)()(64bit)
Recommends:     gstreamer1(element-h264parse)()(64bit)
Recommends:     gstreamer1(element-openh264dec)()(64bit)
# A library on a host, and a camera over Wi-Fi.
Recommends:     openssh-clients
# The names of Geotag's time zones.
Recommends:     (tzdata or timezone)
# A camera mounted as a folder to import from.
Recommends:     (gvfs-gphoto2 or gvfs-backend-gphoto)
Recommends:     gvfs-fuse

# No stripping and no debuginfo split of rpm's own: `make install` has stripped the app's binaries,
# their symbols kept beside the tree (`make pkgroot`) for the debuginfo package below, and each
# server's archive and sums are bound to the server's exact bytes.
%global debug_package %{nil}
%global __os_install_post %{nil}

%description
Violetear keeps a photo library in plain folders, where you rate, flag, label and tag photos and
edit them lightly. Ratings, tags and captions go into XMP sidecars beside each photo.

# What rpm's own debuginfo template makes: named for this exact build, requiring nothing, and
# providing `debuginfo(build-id)` for each file under .build-id. Those are the symbol files
# themselves, as Debian has them, since rpmbuild links them there only beside a split of its own.
%package debuginfo
Summary:        Debug information for package %{name}
AutoReq:        0

%description debuginfo
This package provides debug information for package %{name}.
Debug information is useful when developing applications that use this
package or when debugging this package.

%install
cp -a %{pkgroot}/. %{pkgroot}-debug/. %{buildroot}

%files
%license /usr/share/licenses/violetear/
/usr/bin/violetear
/usr/bin/violetear-cli
/usr/lib/violetear/
/usr/share/applications/io.github.stroblme.Violetear.desktop
/usr/share/metainfo/io.github.stroblme.Violetear.metainfo.xml
/usr/share/icons/hicolor/*/apps/io.github.stroblme.Violetear*.svg

%files debuginfo
/usr/lib/debug/.build-id/
