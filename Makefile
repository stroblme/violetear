# violetear: convenience wrapper around cargo, the install and the headless checks.
#
# Cargo is the build system; this file exists for what cargo does not do, mostly installing the
# data files and driving the headless checks. `make help` lists everything.
#
# The GTK app is not in the workspace's default-members (it needs gtk4/libadwaita dev headers),
# so every target that touches it names `-p violetear` explicitly, and so does `cli` for
# violetear-cli. `test` and `clippy` take the whole workspace, so `check` covers both.

APP_ID    := io.github.stroblme.Violetear
VERSION   := $(shell sed -n 's/^version = "\(.*\)"/\1/p' Cargo.toml)
CARGO     ?= cargo
PROFILE   ?= release
# Installs into the user's home by default, so `make install` never needs sudo and the app still
# shows up in the GNOME app grid. Override PREFIX=/usr/local (with sudo) or DESTDIR for packaging.
DESTDIR   ?=
PREFIX    ?= $(HOME)/.local
BINDIR    ?= $(PREFIX)/bin
LIBDIR    ?= $(PREFIX)/lib
DATADIR   ?= $(PREFIX)/share
# Honours CARGO_TARGET_DIR, which parallel worktrees must each set to a directory of their own:
# without this the drills look for a binary cargo never wrote there.
TARGET_ROOT := $(or $(CARGO_TARGET_DIR),target)
# `cargo build` puts a release build under target/release and a dev build under target/debug.
CARGO_PROFILE_FLAG := $(if $(filter release,$(PROFILE)),--release,)
TARGET_DIR := $(TARGET_ROOT)/$(PROFILE)
# What `install` ships is built with Cargo.toml's dist profile, full LTO, under target/dist, while
# everything else here builds with PROFILE.
DIST_DIR := $(TARGET_ROOT)/dist

# The library every test and drill uses. Never point it at real photos.
LIBRARY   ?= testlibrary
# What `make smoke` and `make shot` open: LIBRARY when it is given on the command line or in the
# environment, and nothing for the default, which only `make library` writes.
OPEN := $(if $(filter file,$(origin LIBRARY)),,$(abspath $(LIBRARY)))
# Where `make shot` writes the window's picture.
SHOT      ?= /tmp/violetear-shot.png

# Headless runs need an X server; :99 is what CI uses. build-aux/headless.sh launches on it.
export DISPLAY_NUM ?= 99

# The server a remote library uploads is violetear-cli built static, once per machine `uname -m`
# names, under Cargo.toml's server profile. A connection finds it here from a development build
# and in lib/violetear/violetear-cli-<arch> beside an installed one (`ssh::server_places`).
SERVER_ARCHES := x86_64 aarch64
SERVER_BIN     = $(TARGET_ROOT)/$(1)-unknown-linux-musl/server/violetear-cli

# What is shipped, the servers, the packages and the release APKs, names no path of the machine
# that built it in its panics, while a developer's own build does. The toolchain's own sources go by
# the name the standard library is built under. cargo's trim-paths would do this were it stable.
REMAP = --remap-path-prefix=$(or $(CARGO_HOME),$(HOME)/.cargo)=/cargo \
	--remap-path-prefix=$(realpath $(shell rustc --print sysroot))/lib/rustlib/src/rust=/rustc/$(shell rustc -vV | sed -n 's/^commit-hash: //p')
server pkgroot: export RUSTFLAGS += $(REMAP)
# grep for what would still name one, in the files or folders after it.
NAMES_A_PATH = grep -rlaF -e /.cargo/ -e /.rustup/ -e $(abspath $(TARGET_ROOT))/

# Android, as accent builds it. The two ABIs the APK ships are the phone's and the emulator's, and
# `jniLibs/<abi>` is where Gradle packs a bare `.so` and Android's linker finds it by name.
ANDROID_ABIS    := arm64-v8a x86_64
ANDROID_TARGETS := aarch64-linux-android x86_64-linux-android
JNI_LIBS        := android/app/src/main/jniLibs
# A release cross build takes Cargo.toml's `android` profile, release with its symbols stripped,
# and the release APKs `android-dist`, which `apk-release` hands the cross build Gradle runs.
ANDROID_PROFILE ?= android
ANDROID_PROFILE_FLAG := $(if $(filter release,$(PROFILE)),--profile $(ANDROID_PROFILE),)
# Gradle, told the workspace's version. Android installs an update only over a lower versionCode.
# ponytail: two digits each for minor and patch, to be widened once either passes 99.
GRADLEW = cd android && ./gradlew -PversionName=$(VERSION) \
	-PversionCode=$(shell echo $(VERSION) | awk -F. '{ print $$1 * 10000 + $$2 * 100 + $$3 }')
# uniffi keeps its metadata in the symbols that profile strips, so the bindings are read out of a
# host build of the same crate, in the dev profile the generator itself is built with.
HOST_FFI_LIB := $(TARGET_ROOT)/debug/libvioletear_android.so
# The NDK's own readelf for the 16 KB check, which a machine building for Android always has.
ANDROID_NDK_HOME ?= $(firstword $(wildcard $(HOME)/Android/Sdk/ndk/*))
READELF ?= $(ANDROID_NDK_HOME)/toolchains/llvm/prebuilt/linux-x86_64/bin/llvm-readelf

.DEFAULT_GOAL := all
.PHONY: all core gtk gtk-bench cli dist server requirements install-requirements install uninstall pkgroot deb rpm icons world \
        run test fmt fmt-check clippy check check-core check-gtk install-check-requirements doc clean distclean \
        validate xvfb smoke drills shot screenshots library release help server-tools \
        android-tools android bindings apk apk-release android-test android-cross android-check

## all: build everything, core plus the desktop app and violetear-cli
all: core gtk cli

## core: build violetear-core
core:
	$(CARGO) build $(CARGO_PROFILE_FLAG)

## gtk: build the desktop app (needs the gtk4 and libadwaita dev packages)
gtk:
	$(CARGO) build $(CARGO_PROFILE_FLAG) -p violetear

## gtk-bench: build the desktop app with the VIOLETEAR_BENCH_* drills in, which a shipped build leaves out
#
# Same path as `gtk`'s binary: cargo keeps both builds and puts back whichever was asked for last.
gtk-bench:
	$(CARGO) build $(CARGO_PROFILE_FLAG) -p violetear --features bench

## cli: build violetear-cli, the command line for scripts and agents
cli:
	$(CARGO) build $(CARGO_PROFILE_FLAG) -p violetear-cli

## dist: build what ships, the desktop app and violetear-cli, with the dist profile
dist:
	$(CARGO) build --profile dist -p violetear -p violetear-cli

## server-tools: install what make server needs, cargo-zigbuild and zig (needs uv, no root)
server-tools:
	uv tool install cargo-zigbuild
	ln -sf "$$(uv tool dir)/cargo-zigbuild/bin/python-zig" "$$(uv tool dir --bin)/zig"

## server: build the static violetear-cli a remote library uploads to its host, for x86_64 and aarch64
#
# Static, since the host may run an older distribution than this machine, whose glibc a binary
# linked here would need. The bundled SQLite is C, so each musl target needs a C compiler too,
# which `cargo zigbuild` brings for both without root.
server:
	@command -v cargo-zigbuild >/dev/null && command -v zig >/dev/null || \
		{ echo "make server needs cargo-zigbuild and zig: run make server-tools first"; exit 1; }
	rustup target add $(SERVER_ARCHES:%=%-unknown-linux-musl)
	@# Each build is packed beside itself as the XZ archive an upload sends, with the SHA-256 of the
	@# binary, that of the archive and the binary's length in sums the app checks before it sends
	@# the archive, as accent packs its servers. The sums go last, so a cut run leaves none that
	@# name the new archive.
	@for arch in $(SERVER_ARCHES); do \
		bin=$(call SERVER_BIN,$$arch); \
		$(CARGO) zigbuild -p violetear-cli --no-default-features --features hevc --profile server \
			--target "$$arch-unknown-linux-musl" && \
		xz -6 -c "$$bin" > "$$bin.xz.part" && mv -f "$$bin.xz.part" "$$bin.xz" && \
		{ sha256sum < "$$bin"; sha256sum < "$$bin.xz"; wc -c < "$$bin"; } | sed 's/ .*//' \
			> "$$bin.xz.sha256" || exit 1; \
		echo "Server binary: $$bin, $$(wc -c < "$$bin.xz") bytes packed"; \
	done

## requirements: check what building and running the desktop app needs (installs nothing)
#
# One line per missing item; `install-requirements` installs them per distro. The library floors
# are what the binding features in apps/gtk/Cargo.toml ask pkg-config for (`v4_18` is
# gtk4 >= 4.18). An optional item only warns, since everything but what it names works without it.
RUST_MIN := $(shell sed -n 's/^rust-version = "\(.*\)"/\1/p' Cargo.toml)
GTK_LIBS := gtk4:4.18 libadwaita-1:1.8 shumate-1.0:1.5 libsoup-3.0:3.0 vte-2.91-gtk4:0.76
requirements:
	@missing=0; \
	for tool in cargo cc pkg-config; do \
		command -v $$tool >/dev/null || { echo "missing: $$tool"; missing=1; }; \
	done; \
	rust=$$(rustc --version 2>/dev/null | cut -d' ' -f2); \
	printf '%s\n' $(RUST_MIN) "$$rust" | sort -VC || \
		{ echo "missing: Rust >= $(RUST_MIN), found $${rust:-none}"; missing=1; }; \
	for lib in $(GTK_LIBS); do \
		name=$${lib%:*} min=$${lib#*:}; \
		pkg-config --atleast-version=$$min $$name 2>/dev/null || { missing=1; \
			echo "missing: $$name >= $$min, found $$(pkg-config --modversion $$name 2>/dev/null || echo none)"; }; \
	done; \
	command -v ssh >/dev/null || echo "optional: ssh, for a library on a host and a camera over Wi-Fi"; \
	{ command -v cargo-zigbuild && command -v zig; } >/dev/null || \
		echo "optional: cargo-zigbuild and zig, for make server, which a library on a host needs"; \
	if test $$missing = 0; then echo "All requirements met."; \
	else echo "make install-requirements installs all but Rust on openSUSE, Fedora, Debian, Ubuntu and Arch."; exit 1; fi

# What `requirements` checks for, as each distribution packages it, plus git and curl. The one list
# README.md, install.sh and CI rely on. Rust comes from rustup, as a distribution's may be older
# than RUST_MIN.
PKGS_suse   := gcc make pkgconf-pkg-config gtk4-devel libadwaita-devel libshumate-devel libsoup-devel \
               vte-devel git-core openssh-clients curl
PKGS_fedora := gcc make pkgconf-pkg-config gtk4-devel libadwaita-devel libshumate-devel libsoup3-devel \
               vte291-gtk4-devel git openssh-clients curl
PKGS_debian := build-essential pkgconf libgtk-4-dev libadwaita-1-dev libshumate-dev libsoup-3.0-dev \
               libvte-2.91-gtk4-dev git openssh-client curl
PKGS_arch   := base-devel gtk4 libadwaita libshumate libsoup3 vte4 git openssh curl
# What the headless checks run beside the app: Xvfb and the private bus, libXtst for xtest.py's keys
# and pointer, psmisc for the fuser that ends a held shell and poppler for the pages a print wrote.
# Debian's list also has what native-package.sh takes its pictures and makes its clip with. The
# video drill skips itself on Fedora, which has no H.264 encoder.
CHECKS_fedora := python3 xorg-x11-server-Xvfb dbus-daemon libXtst psmisc poppler-utils dejavu-sans-fonts
CHECKS_debian := python3 xvfb dbus libxtst6 psmisc poppler-utils fonts-dejavu-core imagemagick \
                 gstreamer1.0-tools gstreamer1.0-plugins-good gstreamer1.0-plugins-ugly
# Root (a CI container) installs directly; anyone else through sudo.
SUDO := $(if $(filter 0,$(shell id -u)),,sudo)

## install-requirements: install the desktop requirements but Rust with the distribution's package manager
#
# Without asking, as install.sh runs this with no terminal on stdin.
install-requirements:
	@. /etc/os-release; case " $$ID $$ID_LIKE " in \
	*suse*) $(SUDO) zypper --non-interactive install $(PKGS_suse) ;; \
	*" fedora "*) $(SUDO) dnf install -y $(PKGS_fedora) ;; \
	*" debian "* | *" ubuntu "*) $(SUDO) apt-get update && $(SUDO) apt-get install -y $(PKGS_debian) ;; \
	*" arch "*) $(SUDO) pacman -S --needed --noconfirm $(PKGS_arch) ;; \
	*) echo "No package list for $$ID: make requirements names what is missing."; exit 1 ;; \
	esac

## install-check-requirements: install what make check and native-package.sh run beside the app (Fedora, Debian, Ubuntu)
install-check-requirements:
	@. /etc/os-release; case " $$ID $$ID_LIKE " in \
	*" fedora "*) $(SUDO) dnf install -y $(CHECKS_fedora) ;; \
	*" debian "* | *" ubuntu "*) $(SUDO) apt-get update && $(SUDO) apt-get install -y $(CHECKS_debian) ;; \
	*) echo "No package list for $$ID, but Fedora's is $(CHECKS_fedora)"; exit 1 ;; \
	esac

# An installed binary's symbols, in a file named by its build id under $(LIBDIR)/debug, where gdb
# and coredumpctl look for them under /usr and what a debuginfo package ships.
DEBUG_FILE = $(DESTDIR)$(LIBDIR)/debug/.build-id/$$(readelf -n $(1) | sed -n 's|.*Build ID: \(..\)|\1/|p').debug
# Installs the build $(1) as $(2) stripped, its symbols kept in its DEBUG_FILE, while target/ keeps
# the build whole. The copy it replaces takes its symbols along, so a reinstall leaves none behind.
INSTALL_STRIPPED = { test ! -f $(2) || rm -f $(call DEBUG_FILE,$(2)); } && install -Dm755 $(1) $(2) && \
	debug=$(call DEBUG_FILE,$(2)) && mkdir -p $$(dirname $$debug) && \
	objcopy --only-keep-debug $(2) $$debug && chmod 644 $$debug && strip --strip-unneeded $(2)

## install: install into ~/.local (no sudo), PREFIX=/usr/local for all users, DESTDIR for a package
install: dist
	$(call INSTALL_STRIPPED,$(DIST_DIR)/violetear,$(DESTDIR)$(BINDIR)/violetear)
	$(call INSTALL_STRIPPED,$(DIST_DIR)/violetear-cli,$(DESTDIR)$(BINDIR)/violetear-cli)
	install -Dm644 data/$(APP_ID).desktop $(DESTDIR)$(DATADIR)/applications/$(APP_ID).desktop
	install -Dm644 data/$(APP_ID).metainfo.xml $(DESTDIR)$(DATADIR)/metainfo/$(APP_ID).metainfo.xml
	install -Dm644 data/icons/hicolor/scalable/apps/$(APP_ID).svg \
		$(DESTDIR)$(DATADIR)/icons/hicolor/scalable/apps/$(APP_ID).svg
	install -Dm644 data/icons/hicolor/symbolic/apps/$(APP_ID)-symbolic.svg \
		$(DESTDIR)$(DATADIR)/icons/hicolor/symbolic/apps/$(APP_ID)-symbolic.svg
	@# violetear's licence, and that of the font its binaries carry, whose notice goes with every copy.
	install -Dm644 LICENSE $(DESTDIR)$(DATADIR)/licenses/violetear/LICENSE
	install -Dm644 crates/core/fonts/LICENSE $(DESTDIR)$(DATADIR)/licenses/violetear/LICENSE.DejaVu
	@# Best effort: `make server` needs a musl toolchain, and everything but a library on another
	@# machine works without it. $(LIBDIR)/violetear is `../lib/violetear` seen from the binary in
	@# $(BINDIR), one of the places `ssh::server_places` looks. Each server goes in as its archive
	@# alone, which the app unpacks for a host without xz. A binary an older install left beside it
	@# would name the build instead, so it goes.
	-@for arch in $(SERVER_ARCHES); do \
		test -f $(call SERVER_BIN,$$arch).xz.sha256 || continue; \
		rm -f $(DESTDIR)$(LIBDIR)/violetear/violetear-cli-$$arch; \
		for suffix in .xz .xz.sha256; do install -Dm644 \
			$(call SERVER_BIN,$$arch)$$suffix $(DESTDIR)$(LIBDIR)/violetear/violetear-cli-$$arch$$suffix; \
		done; \
	done; true
	@# Best effort: without these the launcher and icon can take a re-login to appear. Never into
	@# a DESTDIR, whose caches would end up in a package and clash with the system's own.
ifndef DESTDIR
	-@update-desktop-database $(DATADIR)/applications 2>/dev/null
	-@gtk-update-icon-cache -qtf $(DATADIR)/icons/hicolor 2>/dev/null
endif
	@echo "Installed to $(DESTDIR)$(PREFIX)"
	@case ":$$PATH:" in *":$(BINDIR):"*) ;; \
		*) echo "Note: $(BINDIR) is not in your PATH." ;; esac

## uninstall: remove what install put in place, given the same PREFIX and DESTDIR
uninstall:
	@# The symbols first, found by the build ids of the binaries still in place.
	-@for f in $(DESTDIR)$(BINDIR)/violetear $(DESTDIR)$(BINDIR)/violetear-cli; do \
		test ! -f $$f || rm -f $(call DEBUG_FILE,$$f); \
	done; rmdir $(DESTDIR)$(LIBDIR)/debug/.build-id/* $(DESTDIR)$(LIBDIR)/debug/.build-id \
		$(DESTDIR)$(LIBDIR)/debug 2>/dev/null; true
	rm -f $(DESTDIR)$(BINDIR)/violetear $(DESTDIR)$(BINDIR)/violetear-cli \
		$(DESTDIR)$(DATADIR)/applications/$(APP_ID).desktop \
		$(DESTDIR)$(DATADIR)/metainfo/$(APP_ID).metainfo.xml \
		$(DESTDIR)$(DATADIR)/icons/hicolor/scalable/apps/$(APP_ID).svg \
		$(DESTDIR)$(DATADIR)/icons/hicolor/symbolic/apps/$(APP_ID)-symbolic.svg \
		$(DESTDIR)$(DATADIR)/licenses/violetear/LICENSE \
		$(DESTDIR)$(DATADIR)/licenses/violetear/LICENSE.DejaVu \
		$(DESTDIR)$(LIBDIR)/violetear/violetear-cli-*
	@rmdir $(DESTDIR)$(LIBDIR)/violetear $(DESTDIR)$(DATADIR)/licenses/violetear 2>/dev/null || true
	@# Only where install refreshed it, never a DESTDIR's.
ifndef DESTDIR
	-@update-desktop-database $(DATADIR)/applications 2>/dev/null
endif
	@echo "Uninstalled from $(DESTDIR)$(PREFIX)"

PKGROOT = $(abspath $(DIST_DIR))/pkgroot
## pkgroot: stage what a .deb or .rpm packs in target/dist, for deb and rpm (needs make server first)
#
# The files `install` puts under /usr, with both servers required, the sums of each being the last
# file `make server` writes. `build-aux/native-package.sh` builds either package in a container of
# the distribution it is for.
pkgroot: dist
	@for arch in $(SERVER_ARCHES); do test -f $(call SERVER_BIN,$$arch).xz.sha256 || \
		{ echo "missing $(call SERVER_BIN,$$arch).xz.sha256: run make server first"; exit 1; }; done
	rm -rf $(PKGROOT) $(PKGROOT)-debug
	@# The umask a package's folders have, whatever the caller's. The symbols `install` split off go
	@# into a package of their own.
	umask 022 && $(MAKE) --no-print-directory install DESTDIR=$(PKGROOT) PREFIX=/usr && \
		mkdir -p $(PKGROOT)-debug/usr/lib && mv $(PKGROOT)/usr/lib/debug $(PKGROOT)-debug/usr/lib/
	@if $(NAMES_A_PATH) $(PKGROOT) $(PKGROOT)-debug; then echo "these name paths of this machine"; exit 1; fi

DEB_ARCH    = $(shell dpkg --print-architecture)
MAINTAINER := Melvin Strobl <stroblme@users.noreply.github.com>
## deb: package the app and its symbols as two .debs in target/dist, for the Debian or Ubuntu it is built on
#
# dpkg-shlibdeps names the package behind each library the binaries link, reading the version
# floors from this system's symbol files. It wants a source tree's debian/control, so it gets an
# empty one of its own. The servers are static and need nothing.
deb: pkgroot
	install -Dm644 LICENSE $(PKGROOT)/usr/share/doc/violetear/copyright
	rm -rf $(DIST_DIR)/deb && mkdir -p $(DIST_DIR)/deb/debian $(PKGROOT)/DEBIAN
	touch $(DIST_DIR)/deb/debian/control
	cd $(DIST_DIR)/deb && dpkg-shlibdeps -O $(PKGROOT)/usr/bin/violetear $(PKGROOT)/usr/bin/violetear-cli \
		| sed 's/^shlibs:Depends=//' > depends
	@# What no linked library names. GStreamer ends the app at its first video without playbin3, from
	@# plugins-base, and each of the rest serves one feature: plugins-good and libav read a camera's
	@# videos, ssh reaches a library on a host and a camera over Wi-Fi, ca-certificates Nextcloud
	@# and the content search's model, tzdata names Geotag's time zones, and gvfs mounts a camera
	@# to import from. dpkg-deb leaves Installed-Size to the control file, so it is the tree's
	@# size on disk in KiB, DEBIAN left out.
	printf '%s\n' "Package: violetear" "Version: $(VERSION)" "Architecture: $(DEB_ARCH)" \
		"Installed-Size: $$(du -sk --exclude=DEBIAN $(PKGROOT) | cut -f1)" \
		"Maintainer: $(MAINTAINER)" \
		"Depends: $$(cat $(DIST_DIR)/deb/depends), gstreamer1.0-plugins-base" \
		"Recommends: gstreamer1.0-plugins-good, gstreamer1.0-libav, openssh-client, ca-certificates, tzdata, gvfs-backends, gvfs-fuse" \
		"Section: graphics" "Priority: optional" \
		"Homepage: https://github.com/stroblme/violetear" "Description: Photo manager and light editor" \
		> $(PKGROOT)/DEBIAN/control
	dpkg-deb --root-owner-group --build $(PKGROOT) $(DIST_DIR)/violetear_$(VERSION)_$(DEB_ARCH).deb
	@# The symbols as debhelper makes a -dbgsym package: by build id, for this exact build, with
	@# the main package's doc folder as its own.
	umask 022 && mkdir -p $(PKGROOT)-debug/DEBIAN $(PKGROOT)-debug/usr/share/doc
	ln -sfn violetear $(PKGROOT)-debug/usr/share/doc/violetear-dbgsym
	printf '%s\n' "Package: violetear-dbgsym" "Source: violetear" "Version: $(VERSION)" \
		"Architecture: $(DEB_ARCH)" \
		"Installed-Size: $$(du -sk --exclude=DEBIAN $(PKGROOT)-debug | cut -f1)" \
		"Maintainer: $(MAINTAINER)" "Depends: violetear (= $(VERSION))" \
		"Section: debug" "Priority: optional" "Auto-Built-Package: debug-symbols" \
		"Build-Ids: $$(cd $(PKGROOT)-debug/usr/lib/debug/.build-id && echo */*.debug | sed 's|/||g; s|\.debug||g')" \
		"Description: debug symbols for violetear" > $(PKGROOT)-debug/DEBIAN/control
	dpkg-deb --root-owner-group --build $(PKGROOT)-debug \
		$(DIST_DIR)/violetear-dbgsym_$(VERSION)_$(DEB_ARCH).deb

## rpm: package the app and its symbols as two .rpms in target/dist/rpm, for the Fedora or openSUSE it is built on
rpm: pkgroot
	rpmbuild -bb --define "_topdir $(abspath $(DIST_DIR))/rpm" --define "ver $(VERSION)" \
		--define "pkgroot $(PKGROOT)" build-aux/violetear.spec

## icons: regenerate the installed icons from data/icons/logo.svg (needs inkscape)
icons:
	python3 build-aux/derive-icons.py

## world: make the map's bundled world again from Natural Earth's latest data (needs uv and the network)
# The versions the committed tiles were made with, so a run changes them only where the data did.
world:
	uv run --no-project --with shapely==2.2.0 --with pyshp==3.2.0 --with mapbox-vector-tile==2.3.0 \
		python3 -I build-aux/world-tiles.py crates/core/src/world.tiles

## run: build and run the desktop app
run: gtk
	$(TARGET_DIR)/violetear

## test: run the whole workspace test suite, desktop app and violetear-cli included
#
# The tests on a generated library copy the drills' one, which a plain `cargo test` lacks, so
# there they skip and say so, sparing it a build of the generator for violetear-core alone, with
# features of its own, and a run of it in a debug build for each.
test: $(LIBRARY)/.gen-library
	VIOLETEAR_TEST_LIBRARY=$(abspath $(LIBRARY)) $(CARGO) test --workspace --locked

## fmt: format the whole workspace
fmt:
	$(CARGO) fmt --all

## fmt-check: fail if anything is unformatted
fmt-check:
	$(CARGO) fmt --all --check

## clippy: lint everything, warnings are errors
#
# The desktop app twice: without its drills, as it ships, and with them. The core once more as a
# package without HEVC has it.
clippy:
	$(CARGO) clippy --workspace --all-targets --locked -- -D warnings
	$(CARGO) clippy -p violetear --all-targets --locked --features bench -- -D warnings
	$(CARGO) clippy -p violetear-core --all-targets --locked --no-default-features -- -D warnings

## check: the pre-flight gate
check: fmt-check clippy test drills

# The same gate in the two halves CI runs side by side. Without --no-fail-fast the first failing
# test binary would hide every one after it.
## check-core: the gate without the desktop app, which needs no GTK
check-core: fmt-check $(LIBRARY)/.gen-library
	$(CARGO) clippy --workspace --exclude violetear --all-targets --locked -- -D warnings
	$(CARGO) clippy -p violetear-core --all-targets --locked --no-default-features -- -D warnings
	VIOLETEAR_TEST_LIBRARY=$(abspath $(LIBRARY)) $(CARGO) test --workspace --exclude violetear --locked --no-fail-fast

## check-gtk: the gate of the desktop app alone, with its drills
check-gtk:
	$(CARGO) clippy -p violetear --all-targets --locked -- -D warnings
	$(CARGO) clippy -p violetear --all-targets --locked --features bench -- -D warnings
	$(CARGO) test -p violetear --locked --no-fail-fast
	$(MAKE) drills

## doc: build and open the API documentation
doc:
	$(CARGO) doc --workspace --no-deps --open

## validate: check the desktop file and the AppStream metainfo
validate:
	desktop-file-validate data/$(APP_ID).desktop
	appstreamcli validate --no-net data/$(APP_ID).metainfo.xml

## library: generate the test library (LIBRARY=/tmp/<name> for a scratch copy a drill may write into)
library:
	$(CARGO) run $(CARGO_PROFILE_FLAG) -p violetear-core --example gen-library -- $(LIBRARY)

## xvfb: start the X server the headless checks draw on, unless it is already up
xvfb:
	@command -v Xvfb >/dev/null || { echo "Xvfb is not installed"; exit 1; }
	@# The pid in the display's lock file, not its socket, which a server that died uncleanly
	@# leaves behind, nor `pgrep -f "Xvfb :N"`, which matches the shell running it.
	@# It never resets, which it does by default as its last client leaves, turning away an app that
	@# starts just then.
	@kill -0 $$(cat /tmp/.X$(DISPLAY_NUM)-lock 2>/dev/null) 2>/dev/null || \
		{ (Xvfb :$(DISPLAY_NUM) -noreset -screen 0 1400x900x24 >/dev/null 2>&1 &); sleep 2; }

## smoke: headless start-up check, fails on any GTK critical (LIBRARY=<folder> opens one)
smoke: gtk-bench xvfb
	build-aux/headless.sh VIOLETEAR_BENCH_SMOKE=1 timeout 60 $(TARGET_DIR)/violetear $(OPEN)

## drills: run the drills that assert under Xvfb, each against the line it has to print (build-aux/drills.sh)
#
# The shell and remote drills run the violetear-cli beside the app.
drills: gtk-bench cli xvfb $(LIBRARY)/.gen-library
	build-aux/drills.sh $(TARGET_DIR)/violetear $(abspath $(LIBRARY))

# The generated library the tests and drills copy, made again when its generator changes.
$(LIBRARY)/.gen-library: crates/core/examples/gen-library/main.rs crates/core/examples/gen-library/sidecar.rs
	$(CARGO) run $(CARGO_PROFILE_FLAG) -p violetear-core --example gen-library -- $(LIBRARY)

## shot: render the window to SHOT=<file.png> under Xvfb (LIBRARY=<folder> opens one)
shot: gtk-bench xvfb
	build-aux/headless.sh VIOLETEAR_BENCH_SHOT=$(abspath $(SHOT)) timeout 60 $(TARGET_DIR)/violetear $(OPEN)
	@test -s $(SHOT) || { echo "shot: no picture at $(SHOT)"; exit 1; }

## screenshots: make docs/screenshot-*.webp again but the phone's (needs ImageMagick, and the network once)
screenshots: gtk cli
	build-aux/screenshots.sh $(TARGET_DIR)

## android-tools: install what a cross build needs (rust targets, cargo-ndk)
android-tools:
	rustup target add $(ANDROID_TARGETS)
	@command -v cargo-ndk >/dev/null || $(CARGO) install cargo-ndk --locked

## android: cross-build the FFI crate for every Android ABI into the APK's jniLibs
android:
	@command -v cargo-ndk >/dev/null || { echo "cargo-ndk is missing: run 'make android-tools'"; exit 1; }
	$(CARGO) ndk $(foreach abi,$(ANDROID_ABIS),-t $(abi)) -o $(JNI_LIBS) \
		build $(ANDROID_PROFILE_FLAG) -p violetear-android
	@# RTen names itself a shared library too, so cargo-ndk copies one that nothing loads, its name
	@# with a hash or without, as cargo's version has it.
	rm -f $(JNI_LIBS)/*/librten*.so

## bindings: generate the Kotlin bindings from a host build of the FFI crate
bindings:
	$(CARGO) build -q -p violetear-android --features cli
	$(CARGO) run -q -p violetear-android --features cli --bin uniffi-bindgen -- \
		generate --library --metadata-no-deps $(HOST_FFI_LIB) \
		--language kotlin --out-dir android/app/build/generated/uniffi

## android-test: run the app's own unit tests (needs a JDK and the SDK)
android-test:
	$(GRADLEW) testDebugUnitTest

## apk: build the debug APKs, one per ABI (Gradle runs the cross build and the bindings itself)
apk:
	$(GRADLEW) assembleDebug

## apk-release: build the release APKs, one per ABI, unsigned
#
# Whoever publishes a build signs it with their own key, so `apksigner sign` is their last step.
# The remap goes in by target, as a plain RUSTFLAGS would replace the flags of .cargo/config.toml.
apk-release:
	export ANDROID_PROFILE=android-dist CARGO_TARGET_AARCH64_LINUX_ANDROID_RUSTFLAGS="$(REMAP)" \
		CARGO_TARGET_X86_64_LINUX_ANDROID_RUSTFLAGS="$(REMAP)" && $(GRADLEW) assembleRelease
	@if $(NAMES_A_PATH) $(JNI_LIBS); then echo "these name paths of this machine"; exit 1; fi

## android-check: the Android gate, the FFI crate linted and tested on the host, then android-cross
android-check: $(LIBRARY)/.gen-library fmt-check
	$(CARGO) clippy -p violetear-android --all-targets --locked -- -D warnings
	VIOLETEAR_TEST_LIBRARY=$(abspath $(LIBRARY)) $(CARGO) test -p violetear-android --locked
	$(MAKE) android-cross

## android-cross: lint and cross-build what Android loads, all of its gate that check-core leaves out
android-cross:
	@# The camera crate as Android builds it, its USB left out and its login in, the tethering crate
	@# on it, and the FFI crate's Android-only code.
	$(CARGO) ndk $(foreach abi,$(ANDROID_ABIS),-t $(abi)) clippy -p violetear-camera -p violetear-tether -p violetear-android --locked -- -D warnings
	$(MAKE) android
	@# Android 15 runs some devices with 16 KB pages, where a library laid out for 4 KB does not
	@# load at all, so every LOAD segment must be aligned to 0x4000. A library with no segment
	@# fails too, since sh has no pipefail and a missing readelf would pass every one.
	@for abi in $(ANDROID_ABIS); do \
		for so in $(JNI_LIBS)/$$abi/*.so; do \
			test -f "$$so" || { echo "$(JNI_LIBS)/$$abi holds no library"; exit 1; }; \
			$(READELF) -lW "$$so" | awk -v f="$$so" -v r="$(READELF)" '/LOAD/ { n++; if ($$NF != "0x4000") { print f " is not 16 KB aligned: " $$NF; bad=1 } } END { if (!n) print f ": no LOAD segment from " r; exit bad || !n }' \
				|| exit 1; \
			echo "$$so: 16 KB aligned"; \
		done; \
	done

## release: set the version to TAG=vX.Y.Z, commit it, tag it (NOTES="summary" optional) and push both, which starts the Release workflow
release: VER = $(TAG:v%=%)
release:
	@echo '$(TAG)' | grep -Eqx 'v[0-9]+\.[0-9]+\.[0-9]+' || { echo 'usage: make release TAG=vX.Y.Z'; exit 1; }
	sed -i 's/^version = ".*"/version = "$(VER)"/' Cargo.toml
	$(CARGO) update -w
	sed -i 's|^\( *\)<releases>$$|&\n\1  <release version="$(VER)" date="'$$(date +%F)'"/>|' data/$(APP_ID).metainfo.xml
	git commit -m "release: version $(VER)" Cargo.toml Cargo.lock data/$(APP_ID).metainfo.xml
	git tag -a $(TAG) -m "violetear $(VER)" $(if $(NOTES),-m "$(NOTES)")
	git push origin HEAD $(TAG)

## clean: remove what was built, for the desktop and for Android
clean:
	$(CARGO) clean
	rm -rf $(JNI_LIBS) android/app/build android/build android/.gradle android/.kotlin

## distclean: also remove the test library that make library generated in testlibrary/
#
# By its own name, whatever LIBRARY says, and only with the generator's mark in it, as LIBRARY can
# name anybody's photos.
distclean: clean
	test ! -f testlibrary/.gen-library || rm -rf testlibrary

## help: list the targets
help:
	@echo "violetear targets (override PREFIX, DESTDIR, PROFILE, LIBRARY, SHOT, DISPLAY_NUM as needed):"
	@sed -n 's/^## //p' $(MAKEFILE_LIST) | awk -F': ' '{printf "  \033[1m%-26s\033[0m %s\n", $$1, $$2}'
