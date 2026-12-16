# colibri: convenience wrapper around cargo, the install and the headless checks.
#
# Cargo is the build system; this file exists for what cargo does not do, mostly installing the
# data files and driving the headless checks. `make help` lists everything.
#
# The GTK app is not in the workspace's default-members (it needs gtk4/libadwaita dev headers),
# so every target that touches it names `-p colibri` explicitly, and so does `cli` for
# colibri-cli. `test` and `clippy` take the whole workspace, so `check` covers both.

APP_ID    := io.github.stroblme.Colibri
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
SHOT      ?= /tmp/colibri-shot.png

# Headless runs need an X server; :99 is what CI uses. build-aux/headless.sh launches on it.
export DISPLAY_NUM ?= 99

# The server a remote library uploads is colibri-cli built static, once per machine `uname -m`
# names, under Cargo.toml's server profile. A connection finds it here from a development build
# and in lib/colibri/colibri-cli-<arch> beside an installed one (`ssh::server_places`).
SERVER_ARCHES := x86_64 aarch64
SERVER_BIN     = $(TARGET_ROOT)/$(1)-unknown-linux-musl/server/colibri-cli

.DEFAULT_GOAL := all
.PHONY: all core gtk gtk-bench cli dist server install uninstall icons world run test fmt fmt-check clippy check xvfb \
        smoke drills shot library help

## all: build everything, core plus the desktop app and colibri-cli
all: core gtk cli

## core: build colibri-core
core:
	$(CARGO) build $(CARGO_PROFILE_FLAG)

## gtk: build the desktop app (needs the gtk4 and libadwaita dev packages)
gtk:
	$(CARGO) build $(CARGO_PROFILE_FLAG) -p colibri

## gtk-bench: build the desktop app with the COLIBRI_BENCH_* drills in, which a shipped build leaves out
#
# Same path as `gtk`'s binary: cargo keeps both builds and puts back whichever was asked for last.
gtk-bench:
	$(CARGO) build $(CARGO_PROFILE_FLAG) -p colibri --features bench

## cli: build colibri-cli, the command line for scripts and agents
cli:
	$(CARGO) build $(CARGO_PROFILE_FLAG) -p colibri-cli

## dist: build what ships, the desktop app and colibri-cli, with the dist profile
dist:
	$(CARGO) build --profile dist -p colibri -p colibri-cli

## server: build the static colibri-cli a remote library uploads to its host, for x86_64 and aarch64
#
# Static, since the host may run an older distribution than this machine, whose glibc a binary
# linked here would need. The bundled SQLite is C, so each musl target needs a C compiler too,
# which `cargo zigbuild` brings for both without root.
server:
	@command -v cargo-zigbuild >/dev/null && command -v zig >/dev/null || { \
		echo "make server needs cargo-zigbuild and zig (no root needed):"; \
		echo "    uv tool install cargo-zigbuild && ln -s \$$HOME/.local/share/uv/tools/cargo-zigbuild/bin/python-zig \$$HOME/.local/bin/zig"; \
		exit 1; }
	rustup target add $(SERVER_ARCHES:%=%-unknown-linux-musl)
	@for arch in $(SERVER_ARCHES); do \
		$(CARGO) zigbuild -p colibri-cli --profile server --target "$$arch-unknown-linux-musl" \
			|| exit 1; \
		echo "Server binary: $(call SERVER_BIN,$$arch)"; \
	done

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
	$(call INSTALL_STRIPPED,$(DIST_DIR)/colibri,$(DESTDIR)$(BINDIR)/colibri)
	$(call INSTALL_STRIPPED,$(DIST_DIR)/colibri-cli,$(DESTDIR)$(BINDIR)/colibri-cli)
	install -Dm644 data/$(APP_ID).desktop $(DESTDIR)$(DATADIR)/applications/$(APP_ID).desktop
	install -Dm644 data/$(APP_ID).metainfo.xml $(DESTDIR)$(DATADIR)/metainfo/$(APP_ID).metainfo.xml
	install -Dm644 data/icons/hicolor/scalable/apps/$(APP_ID).svg \
		$(DESTDIR)$(DATADIR)/icons/hicolor/scalable/apps/$(APP_ID).svg
	install -Dm644 data/icons/hicolor/symbolic/apps/$(APP_ID)-symbolic.svg \
		$(DESTDIR)$(DATADIR)/icons/hicolor/symbolic/apps/$(APP_ID)-symbolic.svg
	@# Best effort: `make server` needs a musl toolchain, and everything but a library on another
	@# machine works without it. $(LIBDIR)/colibri is `../lib/colibri` seen from the binary in
	@# $(BINDIR), one of the places `ssh::server_places` looks.
	-@for arch in $(SERVER_ARCHES); do \
		test ! -f $(call SERVER_BIN,$$arch) || \
			install -Dm644 $(call SERVER_BIN,$$arch) $(DESTDIR)$(LIBDIR)/colibri/colibri-cli-$$arch; \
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
	-@for f in $(DESTDIR)$(BINDIR)/colibri $(DESTDIR)$(BINDIR)/colibri-cli; do \
		test ! -f $$f || rm -f $(call DEBUG_FILE,$$f); \
	done; rmdir $(DESTDIR)$(LIBDIR)/debug/.build-id/* $(DESTDIR)$(LIBDIR)/debug/.build-id \
		$(DESTDIR)$(LIBDIR)/debug 2>/dev/null; true
	rm -f $(DESTDIR)$(BINDIR)/colibri $(DESTDIR)$(BINDIR)/colibri-cli \
		$(DESTDIR)$(DATADIR)/applications/$(APP_ID).desktop \
		$(DESTDIR)$(DATADIR)/metainfo/$(APP_ID).metainfo.xml \
		$(DESTDIR)$(DATADIR)/icons/hicolor/scalable/apps/$(APP_ID).svg \
		$(DESTDIR)$(DATADIR)/icons/hicolor/symbolic/apps/$(APP_ID)-symbolic.svg \
		$(DESTDIR)$(LIBDIR)/colibri/colibri-cli-*
	@rmdir $(DESTDIR)$(LIBDIR)/colibri 2>/dev/null || true
	@# Only where install refreshed it, never a DESTDIR's.
ifndef DESTDIR
	-@update-desktop-database $(DATADIR)/applications 2>/dev/null
endif
	@echo "Uninstalled from $(DESTDIR)$(PREFIX)"

## icons: regenerate the installed icons from data/icons/logo.svg (needs inkscape)
icons:
	python3 build-aux/derive-icons.py

## world: make the map's bundled world again from Natural Earth's latest data (needs uv and the network)
# The versions the committed tiles were made with, so a run changes them only where the data did.
world:
	uv run --no-project --with shapely==2.2.0 --with pyshp==3.2.0 --with mapbox-vector-tile==2.3.0 \
		python3 -I build-aux/world-tiles.py apps/gtk/src/map/world.tiles

## run: build and run the desktop app
run: gtk
	$(TARGET_DIR)/colibri

## test: run the whole workspace test suite, desktop app and colibri-cli included
#
# The tests on a generated library copy the drills' one, which spares each a run of the generator
# in a debug build, and the first of them a build of it for colibri-core alone, with features of
# its own. A plain `cargo test` has them run the generator.
test: $(LIBRARY)/.gen-library
	COLIBRI_TEST_LIBRARY=$(abspath $(LIBRARY)) $(CARGO) test --workspace --locked

## fmt: format the whole workspace
fmt:
	$(CARGO) fmt --all

## fmt-check: fail if anything is unformatted
fmt-check:
	$(CARGO) fmt --all --check

## clippy: lint everything, warnings are errors
#
# The desktop app twice: without its drills, as it ships, and with them.
clippy:
	$(CARGO) clippy --workspace --all-targets --locked -- -D warnings
	$(CARGO) clippy -p colibri --all-targets --locked --features bench -- -D warnings

## check: the pre-flight gate
check: fmt-check clippy test drills

## library: generate the test library (LIBRARY=/tmp/<name> for a scratch copy a drill may write into)
library:
	$(CARGO) run $(CARGO_PROFILE_FLAG) -p colibri-core --example gen-library -- $(LIBRARY)

## xvfb: start the X server the headless checks draw on, unless it is already up
xvfb:
	@command -v Xvfb >/dev/null || { echo "Xvfb is not installed"; exit 1; }
	@# The pid in the display's lock file, not its socket, which a server that died uncleanly
	@# leaves behind, nor `pgrep -f "Xvfb :N"`, which matches the shell running it.
	@kill -0 $$(cat /tmp/.X$(DISPLAY_NUM)-lock 2>/dev/null) 2>/dev/null || \
		{ (Xvfb :$(DISPLAY_NUM) -screen 0 1400x900x24 >/dev/null 2>&1 &); sleep 2; }

## smoke: headless start-up check, fails on any GTK critical (LIBRARY=<folder> opens one)
smoke: gtk-bench xvfb
	build-aux/headless.sh COLIBRI_BENCH_SMOKE=1 timeout 60 $(TARGET_DIR)/colibri $(OPEN)

# Run `build-aux/headless.sh $(1)` and fail, saying $(3), unless it printed a line starting $(2).
# The output is kept first, since a pipe into grep would hide the launch's own exit status.
drill = out=$$(build-aux/headless.sh $(1)) || { echo "$$out"; echo "drills: $(3)"; exit 1; }; \
	echo "$$out"; \
	echo "$$out" | grep -q '^$(2)' || { echo "drills: $(3)"; exit 1; }

# A launch on a scratch copy of the generated library, made in the launch's own scratch directory
# under /tmp, which only its shell can name.
on_copy = sh -c 'cp -r "$$0" "$$HEADLESS_DIR/copy" && exec timeout 60 "$$1" "$$HEADLESS_DIR/copy"' \
	$(abspath $(LIBRARY)) $(TARGET_DIR)/colibri

# A launch on a scratch copy holding 3000 more photos, hard links of one JPEG in a folder of their
# own, which the grid drill jumps into the middle of and the palette drill finds a photo among.
on_bulk = sh -c 'cp -r "$$0" "$$HEADLESS_DIR/copy" && mkdir "$$HEADLESS_DIR/copy/Bulk" && \
	for i in $$(seq 1000 3999); do ln "$$HEADLESS_DIR/copy/2025/2025-08 Alps/IMG_0105.JPG" "$$HEADLESS_DIR/copy/Bulk/IMG_$$i.JPG"; done && \
	exec timeout 60 "$$1" "$$HEADLESS_DIR/copy"' $(abspath $(LIBRARY)) $(TARGET_DIR)/colibri

# A card in the launch's scratch directory, the generated library's Alps JPEGs under
# DCIM/100CANON as a camera files them, imported twice into the scratch directory's empty library,
# so the second import finds every photo there already.
import_twice = sh -c 'mkdir -p "$$HEADLESS_DIR/card/DCIM/100CANON" && \
	cp "$$0/2025/2025-08 Alps/"*.JPG "$$HEADLESS_DIR/card/DCIM/100CANON/" && \
	for run in 1 2; do COLIBRI_BENCH_IMPORT="$$HEADLESS_DIR/card" timeout 60 "$$1" "$$HEADLESS_DIR/library" || exit 1; done' \
	$(abspath $(LIBRARY)) $(TARGET_DIR)/colibri

# The same card imported into the scratch directory's empty library by the drill $(1), which closes
# the window or the dialog during the run and answers its question with Stop.
import_close = sh -c 'mkdir -p "$$HEADLESS_DIR/card/DCIM/100CANON" && \
	cp "$$0/2025/2025-08 Alps/"*.JPG "$$HEADLESS_DIR/card/DCIM/100CANON/" && \
	$(1)="$$HEADLESS_DIR/card" exec timeout 60 "$$1" "$$HEADLESS_DIR/library"' \
	$(abspath $(LIBRARY)) $(TARGET_DIR)/colibri

# A launch on a scratch copy whose first video is a real clip of two seconds, H.264 in MP4 as a
# phone writes it, or a line saying the video drill is skipped where GStreamer cannot encode one.
on_clip = sh -c 'cp -r "$$0" "$$HEADLESS_DIR/copy" && \
	{ gst-launch-1.0 -q videotestsrc num-buffers=60 ! video/x-raw,format=I420,width=640,height=360 ! \
		x264enc ! mp4mux ! filesink location="$$HEADLESS_DIR/copy/2026/2026-01 Family/PXL_20260101_150300000.mp4" \
		>/dev/null 2>&1 || { echo "bench video skipped: gst-launch-1.0 cannot encode H.264 into MP4 here"; exit 0; }; } && \
	exec timeout 60 "$$1" "$$HEADLESS_DIR/copy"' $(abspath $(LIBRARY)) $(TARGET_DIR)/colibri

# Three launches on one scratch copy and state, a held shell's run, its reattach and its start
# again after the holder ended before the third as a reboot ends it, with bash on a scratch HOME,
# so the shell reads no rc file of the user's and writes no history of theirs. The trap ends the
# holder by its lock in the scratch TMPDIR, whatever the drill did.
on_shell = sh -c 'cp -r "$$0" "$$HEADLESS_DIR/copy" && mkdir -p "$$HEADLESS_DIR/home" && \
	trap "fuser -k \"$$TMPDIR\"/colibri-*/hold-1.lock >/dev/null 2>&1" EXIT && \
	for step in open back lost; do \
		[ $$step != lost ] || fuser -k "$$TMPDIR"/colibri-*/hold-1.lock >/dev/null 2>&1; \
		COLIBRI_BENCH_SHELL=$$step SHELL=/bin/bash HOME="$$HEADLESS_DIR/home" timeout 60 "$$1" "$$HEADLESS_DIR/copy" || exit 1; \
	done' $(abspath $(LIBRARY)) $(TARGET_DIR)/colibri

# A launch that names no library on its command line, with the variable $(1) naming a scratch copy
# of the generated library, which the drill opens itself as a library elsewhere.
elsewhere = sh -c 'cp -r "$$0" "$$HEADLESS_DIR/copy" && exec env "$$1=$$HEADLESS_DIR/copy" timeout 60 "$$2"' \
	$(abspath $(LIBRARY)) $(1) $(TARGET_DIR)/colibri

## drills: run the drills that assert under Xvfb
#
# The second launch opens the scratch directory's empty library, which only the launch's own
# shell can name, and the resize, search, culling, rename, compare, survey, menu, zoom, loading,
# tree, edit, stacks, similar, quality, output, preset export, map, geotag, shell, remote, WebDAV,
# palette, undo and sidebar drills a copy of the generated library, and the grid's a copy with
# 3000 more photos, as the palette's does a second time.
# The shell and remote drills run the colibri-cli beside the app.
drills: gtk-bench cli xvfb $(LIBRARY)/.gen-library
	@$(call drill,COLIBRI_BENCH_SMOKE=1 timeout 60 $(TARGET_DIR)/colibri,bench smoke first-frame [0-9],no first frame from the smoke drill)
	@$(call drill,COLIBRI_BENCH_SMOKE=1 sh -c 'exec timeout 60 "$$0" "$$HEADLESS_DIR/library"' $(TARGET_DIR)/colibri,bench smoke walked [0-9],the walk of the library named on the command line never landed)
	@$(call drill,COLIBRI_BENCH_PREFS=1 timeout 60 $(TARGET_DIR)/colibri,bench prefs open [0-9],Preferences never opened)
	@$(call drill,COLIBRI_BENCH_GRID=1 $(on_bulk),bench grid unselected kept=true,the grid never painted its thumbnails or let the cells on screen wait after a jump or selected a photo again after Ctrl+Shift+A)
	@$(call drill,COLIBRI_BENCH_RESIZE=1 $(on_copy),bench resize width=,the grid never took the columns that fit as the window grew)
	@$(call drill,COLIBRI_BENCH_SEARCH=1 $(on_copy),bench search backspace,the grid's search bar never showed or hid or filtered as its keys and a smart album and a span of the timeline asked or a folder picked after them kept their search or a BackSpace as it slid in was lost)
	@$(call drill,COLIBRI_BENCH_CULL=1 $(on_copy),bench cull .* rating=3 flag=pick,the loupe's culling keys never reached the sidecar)
	@$(call drill,$(import_twice),bench import copied=0 duplicates=[1-9],a second import of the same card copied something)
	@$(call drill,$(call import_close,COLIBRI_BENCH_IMPORT_STOP),bench import-stop closed open=true temp=0,closing the Import dialog during an import never asked Stop Import or never closed the dialog alone or left a temp file)
	@$(call drill,$(call import_close,COLIBRI_BENCH_IMPORT_CLOSE),bench import-close closed temp=0,closing the window during an import never asked Stop and Close or never closed once the import stopped or left a temp file)
	@$(call drill,COLIBRI_BENCH_RENAME=1 $(on_copy),bench rename put-back photos=1 home=true freed=true,the renamed photos never came back or the loupe never showed its renamed photo or a refused undo lost its step or a stopped rename was never put back or the Folders pane waited for the watcher's news of them or the library opened again kept its earlier grid)
	@$(call drill,COLIBRI_BENCH_COMPARE=1 $(on_copy),bench compare rated .* rating=[1-5],compare's sides never followed each other or a landscape's pan put the portrait beside it back in the middle or its rating never reached the sidecar)
	@$(call drill,COLIBRI_BENCH_SURVEY=1 $(on_copy),bench survey dropped count=5,survey never painted its photos or never dropped one)
	@$(call drill,COLIBRI_BENCH_MENU=1 $(on_copy),bench menu done,the photo menu never opened by the keys in the grid or the loupe or survey or the duplicates or the quality view or on the map or by a right click in compare or the loupe or offered what the view hides or its Open never reached the loupe or Shift+Left, Shift+Right or Tab failed in compare)
	@$(call drill,COLIBRI_BENCH_ZOOM=1 $(on_copy),bench zoom pinch worst=,Ctrl+scroll or a pinch moved the point under the pointer)
	@$(call drill,COLIBRI_BENCH_LOADING=1 $(on_copy),bench loading survey spinner-at=,a slow decode showed no spinner or a quick one showed it)
	@$(call drill,COLIBRI_BENCH_TREE=1 $(on_copy),bench tree clicked root open=true,the Folders pane never listed an empty folder or a folder's photos in their natural order, followed the loupe, opened a photo's menu, closed a stack a pick opened or picked and opened its rows by clicks or kept its root row open)
	@$(call drill,COLIBRI_BENCH_EDIT=1 $(on_copy),bench edit crop turned=0.667 back=1.500,the edit pane's slider moves never reached the loupe or a spot's placing and drag took two undos or a held crop aspect did not turn with the crop)
	@$(call drill,COLIBRI_BENCH_EXPORT=1 $(on_copy),bench export .* ok,the edited photo was never saved at its crop's size)
	@$(call drill,COLIBRI_BENCH_STACKS=1 $(on_copy),bench stacks stacked=[0-9]* opened=.* saved=true,the grid's stacks never opened or folded their photos or the config never kept every photo on its own)
	@$(call drill,COLIBRI_BENCH_SIMILAR=1 $(on_copy),bench similar duplicates=1,the copies of a photo were never grouped with it or the grid made items of its own for the tab's photos or the tab never listed a copy added later or lost its active photo looking again or Enter never opened it in the loupe)
	@$(call drill,COLIBRI_BENCH_QUALITY=1 $(on_copy),bench quality opened,the blurred photo was never a suspect or never rejected or the scan after the rejection lost the selection or Enter never opened it in the loupe)
	@$(call drill,COLIBRI_BENCH_VIDEO=1 $(on_clip),bench video .* released=true\|bench video skipped,the clip never played in the loupe or its file was never let go)
	@$(call drill,COLIBRI_BENCH_SLIDESHOW=1 $(on_copy),bench slideshow done,the slideshow never showed its five photos)
	@$(call drill,COLIBRI_BENCH_PRINT=1 $(on_copy),bench print pages=3\|bench print skipped,the print operation never wrote three pages turned to their photos)
	@$(call drill,COLIBRI_BENCH_PRESET_EXPORT=1 $(on_copy),bench preset-export ok,the batch never saved its files at the export preset's size without their place)
	@$(call drill,COLIBRI_BENCH_MAP=1 $(on_copy),bench map zoom=13 markers=,the map never clustered the located photos)
	@$(call drill,COLIBRI_BENCH_GEOTAG=1 $(on_copy),bench geotag undone .* place=none,the GPX's places never reached the sidecars or their undo never took them back)
	@$(call drill,$(on_shell),bench shell ended held=0 recorded=0 tabs=0,the held shell never came back with its screen and folder or after its holder ended or never ended)
	@$(call drill,$(call elsewhere,COLIBRI_BENCH_REMOTE),bench remote rated .* rating=3,the library served over a pipe never showed its photos or its rating never reached the sidecar)
	@$(call drill,$(call elsewhere,COLIBRI_BENCH_DAV),bench dav rated .* rating=3,the library over WebDAV never showed its photos or its rating never reached the sidecar)
	@$(call drill,COLIBRI_BENCH_PALETTE=1 $(on_copy),bench palette opened .*DSCF0401,the palette never ran its command or never opened the photo it found)
	@$(call drill,COLIBRI_BENCH_PALETTE=1 $(on_bulk),bench palette opened .*DSCF0401,the palette never found its photo among a few thousand)
	@$(call drill,COLIBRI_BENCH_UNDO=1 $(on_copy),bench undo tab focus=,the window's history never undid or redid a rating or the Info pane never followed a culling key or the index's news or Tab from its Tags stopped on a details value)
	@$(call drill,COLIBRI_BENCH_SIDEBAR=1 $(on_copy),bench sidebar width=280 narrowest=200 cut=none,the sidebar never opened at 280 px or dragged down to 200 px or cut a label at 280 px)

# The generated library the tests and drills copy, made again when its generator changes.
$(LIBRARY)/.gen-library: crates/core/examples/gen-library/main.rs crates/core/examples/gen-library/sidecar.rs
	$(CARGO) run $(CARGO_PROFILE_FLAG) -p colibri-core --example gen-library -- $(LIBRARY)

## shot: render the window to SHOT=<file.png> under Xvfb (LIBRARY=<folder> opens one)
shot: gtk-bench xvfb
	build-aux/headless.sh COLIBRI_BENCH_SHOT=$(abspath $(SHOT)) timeout 60 $(TARGET_DIR)/colibri $(OPEN)
	@test -s $(SHOT) || { echo "shot: no picture at $(SHOT)"; exit 1; }

## help: list the targets
help:
	@echo "colibri targets (override PREFIX, DESTDIR, PROFILE, LIBRARY, SHOT, DISPLAY_NUM as needed):"
	@sed -n 's/^## //p' $(MAKEFILE_LIST) | awk -F': ' '{printf "  \033[1m%-14s\033[0m %s\n", $$1, $$2}'
