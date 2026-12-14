#!/bin/sh
# Runs a command the way the headless checks launch colibri, on the Xvfb `make xvfb` starts.
#
# A private session bus per run: colibri is a single-instance GApplication, so without one a second
# invocation forwards its arguments to whatever instance is already up and exits 0, which makes a
# check pass while proving nothing. It starts no services, for the reasons headless-bus.conf gives.
# The XDG dirs point at a scratch directory, so a check neither reads the user's config nor writes
# a session, an index or thumbnails. TMPDIR too, where a unix socket's path has to stay short.
#
# Usage: build-aux/headless.sh [VAR=value…] <command> [args…]
# The command finds the scratch directory, which holds an empty library, in $HEADLESS_DIR.
set -eu
repo=$(cd "$(dirname "$0")/.." && pwd)
# Under /tmp whatever the caller's TMPDIR is, because a unix socket path is at most 108 bytes.
dir=$(mktemp -d /tmp/colibri-headless-XXXXXX)
trap 'rm -rf "$dir"' EXIT
mkdir -p "$dir/tmp" "$dir/library" "$dir/config/glib-2.0/settings"
# The accent colour, which a distribution may change (Ubuntu: orange), so a screenshot looks the
# same everywhere. libadwaita reads it from GSettings only with ADW_DISABLE_PORTAL. gvfs's volume
# monitors stay out, as they would ask the private bus for services it never starts and say so on
# stderr.
printf "[org/gnome/desktop/interface]\naccent-color='blue'\n" \
	>"$dir/config/glib-2.0/settings/keyfile"
export HEADLESS_DIR="$dir" XDG_CONFIG_HOME="$dir/config" XDG_CACHE_HOME="$dir/cache" \
	XDG_STATE_HOME="$dir/state" XDG_DATA_HOME="$dir/data" TMPDIR="$dir/tmp" \
	GSETTINGS_BACKEND=keyfile ADW_DISABLE_PORTAL=1 GVFS_REMOTE_VOLUME_MONITOR_IGNORE=1
# GDK_BACKEND=x11 because DISPLAY alone leaves GTK on a Wayland session; cairo because llvmpipe,
# Xvfb's GL, costs more CPU and memory; no a11y because the private bus has no registry;
# fatal-criticals so a GTK critical fails the check.
dbus-run-session --config-file="$repo/build-aux/headless-bus.conf" -- \
	env DISPLAY=":${DISPLAY_NUM:-99}" GDK_BACKEND=x11 GSK_RENDERER=cairo GTK_A11Y=none \
	G_DEBUG=fatal-criticals "$@"
