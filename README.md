# Colibri

<p align="center">
  <img src="https://raw.githubusercontent.com/stroblme/colibri/refs/heads/main/data/icons/logo.svg" width="160" alt="Colibri logo">
</p>

<p align="center">
  <a href="https://github.com/stroblme/colibri/actions/workflows/tests.yml?query=branch%3Amain"><img src="https://github.com/stroblme/colibri/actions/workflows/tests.yml/badge.svg?branch=main" alt="Tests Status"></a>
  <a href="LICENSE"><img src="https://img.shields.io/badge/license-GPL--3.0--or--later-blue" alt="License: GPL-3.0-or-later"></a>
</p>

Colibri is a photo manager and light editor for GNOME, in the spirit of digiKam and Lightroom.
It is the little sister of my editor [Accent](https://github.com/stroblme/accent) and follows the same design philosophy.
I wanted one fast, native app to sort, cull and edit my photos, on plain folders that any other tool can still read.
Enjoy...

- culling from the keyboard in the grid or a loupe, with stars, pick and reject flags and colour labels.
- comparing two photos with linked zoom and pan, or surveying several at once, just like in Lightroom.
- developing RAWs and editing photos, from white balance, curves and HSL to cropping, lens correction, healing and red-eye.
- importing from a card or a camera and renaming photos in batches, while duplicates are skipped and RAW+JPEG pairs stay together.
- shooting tethered with a Sony Alpha over USB or Wi-Fi, with its live view and settings beside your photos.
- organising your folders as albums, with tags, smart albums, a timeline and stacks of RAW+JPEG pairs and bursts.
- finding duplicates, similar photos and blurred or badly exposed shots, and rejecting them in one go.
- finding photos by what they show, like a dog on a beach, and tags to add to them, with a model that runs on your own machine once you switch it on.
- seeing your photos on a map and geotagging them from a GPX track.

Some other cool features include
- Ratings, tags and captions live in XMP sidecars beside each photo, which digiKam and darktable read too, and a RAW's are kept in step with Lightroom's.
- Edits stay in memory with undo until you save them as a new file or over the original.
- Built-in looks, your own presets and Copy and Paste carry edits over to other photos, one at a time or as a whole batch.
- Export presets with format, size, metadata, a watermark and a name template.
- Libraries on a remote host over SSH or on Nextcloud open beside your local folders.
- Persistent terminal sessions a la `tmux` right beside your photos, for your scripts and agents.
- `colibri-cli` searches, rates, tags and edits a library without the window, so an agent can work on your photos too.
- A command palette, split panes and Undo for every rating, flag, label, tag and rename.
- Automatic light and dark theme with a Solarized option for both.
- A slideshow, printing and video playback.

Support for HEIF, AVIF and JPEG XL is on the way, and person detection will follow later.
Colibri is young and growing fast, so keep a backup of your photos and let me know if you find a bug or have a new idea.

Colibri is open source under GPL-3.0-or-later.
See the [format support](#format-support) for what it can open, edit and save.

## Get started

Curious?
Just try it out!
There is no release yet, so for now you build Colibri from source.

### Desktop

Colibri runs on Linux and needs the libraries of GNOME 49 or newer.
To build it, install [Rust](https://rustup.rs/) 1.95 or newer, and `make` fetches and checks the rest.

```sh
make install-requirements  # install the build requirements (openSUSE, Fedora, Debian, Ubuntu, Arch)
make requirements  # check that nothing is missing

make all        # build the app and colibri-cli
make run        # start the app
make install    # install the app and colibri-cli into ~/.local
make uninstall  # remove them again
```

`make install` needs no sudo, while `PREFIX=/usr/local` installs for every user and `DESTDIR` stages the files for a package.
If you want to open libraries on a remote host, run `make server` before `make install`, which builds the small server Colibri uploads there.

If you would rather have a package that your distribution keeps track of, build one for the system you are on, a `.deb` on Debian and Ubuntu or an `.rpm` on Fedora and openSUSE.
It lands in `target/dist` beside a second one with the debug symbols, which you only need to report a crash.
To build one for another distribution, `build-aux/native-package.sh` does it in a container and tries it out there.

```sh
make server deb  # Debian and Ubuntu
sudo apt install ./target/dist/colibri_*.deb
sudo apt remove colibri  # take it away again

make server rpm  # Fedora and openSUSE, needs rpm-build
sudo dnf install ./target/dist/rpm/RPMS/*/colibri-[0-9]*.rpm  # or zypper install --allow-unsigned-rpm
sudo dnf remove colibri  # or zypper remove
```

Your photos, their sidecars and your settings stay where they are when Colibri goes.
On Fedora and openSUSE, HEVC videos need the codecs of RPM Fusion or Packman, as the distributions leave them out.

`colibri <folder>` opens a library, and without a folder Colibri reopens the last one.
If you would like to look around before you open your own photos, `make library` generates a small one to try it on.

The command line works on the same library, for example to list your best shots of a year.

```sh
colibri-cli query ~/Pictures "rating:>=4 taken:2025"
```

`colibri-cli --help` shows the other commands, and `--json` makes their output easy to read for scripts and agents.

`colibri-cli mcp` hands a library to an AI agent over the [Model Context Protocol](https://modelcontextprotocol.io/), with tools to search it, look at photos, rate and tag them and save edited copies, while your originals stay as they are.
For Claude Code you add it like this, and `--read-only` leaves out everything that writes.

```sh
claude mcp add colibri -- colibri-cli mcp ~/Pictures
```

### Android

An Android app is on its way, and for now it is a gallery over a library folder on the phone, where you rate, search, share and delete your photos.
It edits a photo lightly too, with automatic fixes, six looks, a crop and a straighten, and saves a copy or over the original.
A shared photo can leave its place behind, and a deleted one goes to Android's own trash.
On Android 16 and newer it also sends the phone's place to a Sony camera over Bluetooth, which writes it into every photo you take.
To build it from source, install a JDK 21 and the Android SDK and NDK, then build a debug APK.

```sh
make android-tools
make apk
```

## Format support

| Format                                      | View and cull | Edit | Save |
| ------------------------------------------- | ------------- | ---- | ---- |
| JPEG, PNG, TIFF                             | Yes           | Yes  | Yes  |
| WebP, GIF                                   | Yes           | Yes  | No   |
| RAW (ARW, CR2, CR3, DNG, NEF, RAF, RW2, …)  | Yes           | Yes  | No   |
| HEIF, AVIF, JPEG XL                         | Listed only   | No   | No   |
| Video (MP4, MOV, MKV, WebM, …)              | Yes           | No   | No   |

An edited RAW, WebP or GIF is saved as a JPEG, PNG or TIFF.
Some RAWs are not fully supported yet, so a Sigma X3F and the RAWs of some older cameras, CRWs and MRWs among them, show no picture, while a linear DNG or a monochrome sensor's RAW shows only its embedded preview.
Tethering is tested with a Sony a7C II, and other Alphas with a PC Remote mode may work as well.

## Development

`make check` runs formatting, clippy, the tests and the headless UI checks, and `make help` lists every target.
The design rules and architecture decisions are written down in [docs/DESIGN.md](docs/DESIGN.md), and [docs/MOBILE_DESIGN.md](docs/MOBILE_DESIGN.md) covers what differs on the phone.

## Credits

Colibri is inspired by awesome software projects like [digiKam](https://www.digikam.org/), [darktable](https://www.darktable.org/), [LightCraft](https://github.com/storytold/lightcraft) and Lightroom.
Its engine follows darktable's scene-referred model, and the demosaicing of most RAWs is ported from darktable's version of [RCD](https://github.com/LuisSR/RCD-Demosaicing) by Luis Sanz Rodríguez.
RAWs are read with rawler from [dnglab](https://github.com/dnglab/dnglab) (LGPL-2.1).
Tethering is ported from [libgphoto2](https://github.com/gphoto/libgphoto2) (LGPL-2.1-or-later), and focusing at a point follows [alpha2go](https://github.com/Knallli/alpha2go) (Apache-2.0).
Lens profiles come from the [LensFun](https://lensfun.github.io/) database by its contributors ([CC BY-SA 3.0](https://creativecommons.org/licenses/by-sa/3.0/)).
The map is made with [Natural Earth](https://www.naturalearthdata.com/), whose data is in the public domain, and watermarks are set in [DejaVu Sans](https://dejavu-fonts.github.io/).
This software is based in part on the work of the [Independent JPEG Group](https://ijg.org/).
