#!/usr/bin/env bash
# Builds violetear's .deb or .rpm in a container of the distribution it is for, so the package names
# each library it needs as that distribution does. Then it installs the package in a fresh
# container of the same image, over an older version of itself, starts both binaries, which fails
# on any library or symbol the package does not pull in (Rust links with -z now), looks at the
# app on a generated library and takes the package away again.
#
# The app draws on an Xvfb of this machine and is driven and photographed from here, so the fresh
# container holds nothing the package did not bring. What the check reads is what any user's run
# leaves: the photos' and the video's thumbnails in the cache, and the map in a picture.
#
# Run it from the repository root after `make server`, with docker, Xvfb, python3, ImageMagick and
# GStreamer's tools with x264enc here. It packs what is committed. The package's extension picks
# the format, and its symbols go beside it as the distribution names such a package, here
# violetear-fedora-44-x86_64-debuginfo.rpm, with a picture of the grid and one of the map:
#     build-aux/native-package.sh fedora:44 violetear-fedora-44-x86_64.rpm
set -euo pipefail
image=$1 package=$2
format=${package##*.} base=${package%.*}

# Just enough for `make install-requirements` and the packaging tool; that target brings the rest.
case $image in
ubuntu:* | debian:*)
    debug=dbgsym
    setup="apt-get update && apt-get install -y make curl"
    install="apt-get update && apt-get install -y"
    remove="apt-get purge -y" list="dpkg -L" owner="dpkg -S" ;;
fedora:*)
    debug=debuginfo
    setup="dnf install -y make rpm-build"
    install="dnf install -y"
    remove="dnf remove -y" list="rpm -ql" owner="rpm -qf" ;;
opensuse/*)
    debug=debuginfo
    # The image can be a snapshot ahead of the repository, whose -devel packages then ask for older
    # libraries than it holds; `dup` takes it to the repository's. Its zypper leaves out what a
    # package recommends, which an installed openSUSE brings.
    setup="zypper --non-interactive dup && zypper --non-interactive install make tar gzip rpm-build"
    install="zypper --non-interactive dup && zypper --non-interactive --no-gpg-checks install --recommends --allow-unsigned-rpm"
    remove="zypper --non-interactive remove" list="rpm -ql" owner="rpm -qf" ;;
*)
    echo "No package manager known for $image"
    exit 1 ;;
esac

stage=$(mktemp -d /tmp/violetear-package-XXXXXX)
name=violetear-pkg-$$
trap 'docker rm -f "$name" >/dev/null 2>&1 || :; rm -rf "$stage"' EXIT
mkdir "$stage/src" "$stage/out"
git archive HEAD | tar -x -C "$stage/src"
for arch in x86_64 aarch64; do
    server=${CARGO_TARGET_DIR:-target}/$arch-unknown-linux-musl/server/violetear-cli
    install -Dt "$stage/src/target/$arch-unknown-linux-musl/server" "$server.xz" "$server.xz.sha256"
done

# Root builds in the container's own copy and hands over only the packages, as files of whoever
# runs this. The older version is the same build under another number.
docker run --rm --name "$name" -v "$stage/src:/src:ro" -v "$stage/out:/out" "$image" bash -euc "
    cp -r /src /build && cd /build
    $setup
    make install-requirements
    curl --proto '=https' --tlsv1.2 -sSf https://sh.rustup.rs | sh -s -- -y --quiet --profile minimal
    . \$HOME/.cargo/env
    for version in 0.0.1 ''; do
        make $format \${version:+VERSION=\$version}
        find target/dist -maxdepth 4 -name 'violetear-${debug}[-_]*.$format' -exec mv {} \"debug\$version.$format\" ';'
        find target/dist -maxdepth 4 -name 'violetear[-_][0-9]*.$format' -exec mv {} \"violetear\$version.$format\" ';'
    done
    install -m644 -o $(id -u) -g $(id -g) *.$format /out/"

export DISPLAY_NUM=${DISPLAY_NUM:-99}
make --no-print-directory xvfb library LIBRARY="$stage/library"
# In place of an empty placeholder, a second of what a phone records, H.264 in MP4.
clip="2026/2026-01 Family/PXL_20260101_150300000.mp4"
gst-launch-1.0 -q videotestsrc num-buffers=30 ! video/x-raw,format=I420,width=640,height=360 ! x264enc ! \
    mp4mux ! filesink location="$stage/library/$clip"

docker run -d --rm --name "$name" -v "$stage/out:/out:ro" -v "$stage/library:/library:ro" \
    -v "/tmp/.X11-unix/X$DISPLAY_NUM:/tmp/.X11-unix/X$DISPLAY_NUM" "$image" sleep infinity >/dev/null
fresh() { docker exec "$name" bash -euc "$1"; }
fresh "$install /out/violetear0.0.1.$format /out/debug0.0.1.$format"
fresh "$install /out/violetear.$format /out/debug.$format"
fresh "violetear-cli --help >/dev/null"

docker exec "$name" env DISPLAY=":$DISPLAY_NUM" GDK_BACKEND=x11 GSK_RENDERER=cairo \
    violetear /library >"$stage/log" 2>&1 &
# eventually <what> <command…>: waits a minute for the command to succeed.
eventually() {
    local what=$1 end=$((SECONDS + 60))
    shift
    until "$@"; do
        ((SECONDS < end)) || { cat "$stage/log"; echo "$image: no $what"; exit 1; }
        sleep 1
    done
}
# A thumbnail is named by the MD5 of its file's address.
frame=$(printf 'file:///library/%s' "${clip// /%20}" | md5sum | cut -d' ' -f1)
eventually "photos' thumbnails" fresh "test \$(ls ~/.cache/thumbnails/*/*.png 2>/dev/null | wc -l) -gt 10"
eventually "video's first frame" fresh "ls ~/.cache/thumbnails/*/$frame.png >/dev/null 2>&1"
# The clip is the newest, so the grid's end shows it, and the pointer brings back the header and the
# sidebar, which fade while the keyboard walks the grid.
python3 build-aux/xtest.py ":$DISPLAY_NUM" "move 700 450; focus; key End; sleep 1; move 700 500; sleep 1"
import -display ":$DISPLAY_NUM" -window root "$base-grid.png"
python3 build-aux/xtest.py ":$DISPLAY_NUM" "key m"
# The bundled world's sea, a flat grey on the light theme, over a tenth of the screen.
world() {
    import -display ":$DISPLAY_NUM" -window root "$base-map.png"
    convert "$base-map.png" -fuzz 1% -fill black +opaque '#e7e7e7' -fill white -opaque '#e7e7e7' \
        -format '%[fx:mean>0.1?1:0]' info: | grep -qx 1
}
eventually "map" world

# Whatever the package listed is gone, unless another package has it too, and nothing else names it
# but rpm's database under sysimage, whose freed pages keep the text of a removed package.
fresh "
    $list violetear violetear-$debug | grep -vx /. >/tmp/files
    $remove violetear violetear-$debug
    while read -r file; do
        [ ! -e \"\$file\" ] || $owner \"\$file\" >/dev/null || { echo \"left behind: \$file\"; exit 1; }
    done </tmp/files
    ! grep -rl --exclude-dir=sysimage io.github.stroblme.Violetear /usr /etc"

mv "$stage/out/violetear.$format" "$package"
mv "$stage/out/debug.$format" "$base-$debug.$format"
echo "$image: $package installs over an older version, starts, draws a library and leaves nothing behind"
