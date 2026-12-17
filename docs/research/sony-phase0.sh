#!/bin/bash
# Phase 0 of sony-tethering.md: record how a Sony Alpha in PC Remote mode answers libgphoto2 over
# USB, so colibri's fake camera can replay it.
#
# On the camera: Setup > USB > USB Connection Mode > PC Remote, and Network > Remote Shoot Setting >
# Still Img. Save Dest. > Dest.+Camera, so a shot reaches the computer. Point it at something plain,
# since the shot and the live-view frame land in the output folder with the logs.
# On the laptop: the gphoto2 CLI (openSUSE: sudo zypper install gphoto2), and for the USB capture
# Wireshark's dumpcap (sudo zypper install wireshark) with sudo for usbmon.
#
# Usage: sony-phase0.sh [output folder], by default ~/sony-phase0-<date>.
set -eu

out=${1:-$HOME/sony-phase0-$(date +%Y%m%d-%H%M%S)}
command -v gphoto2 >/dev/null || { echo "gphoto2 is missing: sudo zypper install gphoto2"; exit 1; }
line=$(lsusb -d 054c: | head -1)
[ -n "$line" ] || { echo "No Sony device on USB: is the camera on and in PC Remote mode?"; exit 1; }
mkdir -p "$out"
cd "$out"
bus=$((10#$(awk '{print $2}' <<<"$line")))
lsusb -v -d "$(awk '{print $6}' <<<"$line")" >lsusb.txt 2>&1 || true
gphoto2 --version >version.txt

# GNOME's gvfs claims the camera as it is plugged in, and libgphoto2 cannot open it meanwhile.
gio mount -l | grep -o 'gphoto2://[^ ]*' | sort -u | while read -r mount; do
	gio mount -u "$mount" || true
done

cap=
if command -v dumpcap >/dev/null; then
	sudo -v
	sudo modprobe usbmon
	sudo dumpcap -q -i "usbmon$bus" -w "$out/usb.pcapng" &
	cap=$!
	sleep 2
else
	echo "dumpcap is missing, so there is no USB capture (sudo zypper install wireshark); the logs still help."
fi

run() {
	local name=$1
	shift
	echo "== gphoto2 $*"
	gphoto2 --debug --debug-logfile="$name.log" "$@" >"$name.txt" 2>&1 || echo "   failed, see $name.log"
}
run detect --auto-detect
run summary --summary
run config --list-all-config
run capture --capture-image-and-download --filename "shot-%n.%C"
run preview --capture-preview --filename preview.jpg

if [ -n "$cap" ]; then
	sudo kill -INT "$cap" 2>/dev/null || true
	wait "$cap" 2>/dev/null || true
	sudo chown "$(id -u):$(id -g)" usb.pcapng 2>/dev/null || true
fi
grep -h -i "camera version\|protocol" ./*.log | sort -u | head -20 >protocol.txt || true
echo "Done, everything is in $out"
ls -l
