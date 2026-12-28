#!/bin/sh
# Makes the desktop's pictures again, docs/screenshot-*.webp, on the photos docs/screenshots.md lists.
#
# Those are fetched from Wikimedia Commons once, into target/screenshots, and each gets the list's
# place in a sidecar. The app runs as the drills do (headless.sh) but at twice the size and under GL,
# once in the light theme and once in the dark, and xtest.py presses its keys. The two pictures of a
# scene are joined along the diagonal and get GNOME's round corners and shadow.
#
# Usage: build-aux/screenshots.sh <directory holding violetear and violetear-cli>
set -eu
bin=$(cd "$1" && pwd) theme=${2:-}
cd "$(dirname "$0")/.."
work=$PWD/target/screenshots
library=$work/Photos
export DISPLAY_NUM="${DISPLAY_NUM:-99}"

if [ "$theme" ]; then # within headless.sh
	export HOME="$work" # so that the window names the library ~/Photos
	keys() { python3 build-aux/xtest.py ":$DISPLAY_NUM" "$1"; }
	# The pointer then waits over the status bar, where it lights nothing up.
	click() { keys "move $1 $2; down; up; move 1300 1490; sleep 1"; }
	open() { keys "key ctrl+e; sleep 1; type $1; sleep 1; key Return; sleep 2"; }
	# The whole screen, which the window fills, once the last keys' work has ended. The outermost
	# pixels are the border GTK draws where nothing shades a window.
	shot() { keys "sleep 5" && magick import -display ":$DISPLAY_NUM" -window root -crop 2180x1500+10+10 +repage "$work/$1-$theme.png"; }
	meta() { photo=$1.jpg && shift && "$bin/violetear-cli" meta set "$library" "$photo" "$@" >/dev/null; }

	meta Venezuela/Hummingbird --rating 5 --flag pick --tag bird --tag wildlife --title "Buffy hummingbird"
	meta Venezuela/Butterfly --rating 4 --tag butterfly
	meta Greece/Erechtheum --rating 5 --label yellow --tag evening
	meta Budapest/"Chain Bridge" --rating 4 --label blue --tag night
	meta Alps/Chapel --rating 4 --flag pick --tag winter
	meta Alps/"Winter Path" --rating 3 --tag winter
	meta Andalusia/"Watch Tower" --rating 3 --label green
	mkdir -p "$XDG_CONFIG_HOME/violetear" "$XDG_CONFIG_HOME/gtk-4.0"
	printf 'theme = "%s"\nfocus_mode = false\ngrid_size = 144\n' "$theme" >"$XDG_CONFIG_HOME/violetear/config.toml"
	# GNOME's font and window buttons, which no settings daemon names under Xvfb.
	printf '[Settings]\n%s\n%s\n%s\n' gtk-font-name=Adwaita\ Sans\ 11 gtk-enable-animations=false \
		gtk-decoration-layout=:minimize,maximize,close >"$XDG_CONFIG_HOME/gtk-4.0/settings.ini"

	"$bin/violetear" "$library" &
	keys "sleep 15; move 1300 1490; focus"
	shot grid
	keys "key m"
	shot map
	keys "key ctrl+w; sleep 1"
	open humming
	click 328 56 # Info
	shot loupe
	keys "key ctrl+w; sleep 1"
	open erech
	keys "key d; sleep 8" # until the photo is ready for its sliders
	click 104 852 # Light
	click 156 364 # Auto Exp.
	shot edit
	keys "key ctrl+w; sleep 1"
	click 183 56 # Folders
	click 1052 586 # the photo of the winter path
	keys "keydown ctrl"
	click 1376 586 # and the chapel
	keys "keyup ctrl; key c"
	shot compare
	kill $!
	exit
fi

grep '^| [^|]*/' docs/screenshots.md | sed 's/^| \([^|]*\) | \[.*\](\([^ ]*\)) | .* | \(.*\), \(.*\) |$/\1|\2|\3|\4/' |
	while IFS='|' read -r photo page lat lon; do
		file=$library/$photo.jpg
		mkdir -p "$(dirname "$file")"
		test -s "$file" || curl -fsSL --retry 5 -o "$file" "$(echo "$page" | sed 's|/File:|/Special:FilePath/|')"
		test -e "$file.xmp" || awk -v lat="$lat" -v lon="$lon" 'function dm(v, plus, minus) {
			a = v < 0 ? -v : v; return sprintf("%d,%.4f%s", a, (a - int(a)) * 60, v < 0 ? minus : plus) }
			BEGIN { print "<x:xmpmeta xmlns:x=\"adobe:ns:meta/\"><rdf:RDF" \
				" xmlns:rdf=\"http://www.w3.org/1999/02/22-rdf-syntax-ns#\"><rdf:Description rdf:about=\"\"" \
				" xmlns:exif=\"http://ns.adobe.com/exif/1.0/\" exif:GPSLatitude=\"" dm(lat, "N", "S") \
				"\" exif:GPSLongitude=\"" dm(lon, "E", "W") "\"/></rdf:RDF></x:xmpmeta>" }' >"$file.xmp"
	done

test ! -e "/tmp/.X$DISPLAY_NUM-lock" || { echo "display :$DISPLAY_NUM is taken, so set DISPLAY_NUM to a free one"; exit 1; }
Xvfb ":$DISPLAY_NUM" -noreset -screen 0 2200x1520x24 >/dev/null 2>&1 &
trap 'kill $!' EXIT
sleep 2
for theme in light dark; do
	GDK_SCALE=2 build-aux/headless.sh GSK_RENDERER=gl build-aux/screenshots.sh "$bin" "$theme"
done

for light in "$work"/*-light.png; do
	scene=$(basename "$light" -light.png)
	size=$(magick identify -format '%wx%h' "$light")
	w=${size%x*} h=${size#*x}
	# The dark picture's upper right half over the light one, cut to the round corners of a window
	# and laid on its shadow.
	magick "$light" \
		\( "$work/$scene-dark.png" -alpha set \
			\( -size "$size" xc:none -fill white -draw "polygon 0,0 $w,0 $w,$h" \) -compose DstIn -composite \) \
		-compose Over -composite -alpha set \
		\( -size "$size" xc:none -fill white -draw "roundrectangle 0,0 $((w - 1)),$((h - 1)) 30,30" \) \
		-compose DstIn -composite -compose Over \
		\( +clone -background black -shadow 35x16+0+0 \) +swap -background none -layers merge +repage \
		-quality 85 -define webp:method=6 "docs/screenshot-$scene.webp"
done
