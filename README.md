# Violetear

<p align="center">
  <img src="https://raw.githubusercontent.com/stroblme/violetear/refs/heads/main/data/icons/logo.svg" width="160" alt="Violetear logo">
</p>

<p align="center">
  <a href="https://github.com/stroblme/violetear/actions/workflows/tests.yml?query=branch%3Amain"><img src="https://github.com/stroblme/violetear/actions/workflows/tests.yml/badge.svg?branch=main" alt="Tests Status"></a>
  <a href="LICENSE"><img src="https://img.shields.io/badge/license-GPL--3.0--or--later-blue" alt="License: GPL-3.0-or-later"></a>
  <a href="https://github.com/stroblme/violetear/releases/latest"><img src="https://img.shields.io/github/v/release/stroblme/violetear" alt="Latest Release"></a>
</p>

Violetear is a photo manager and light editor for GNOME, in the spirit of digiKam and Lightroom.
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
- `violetear-cli` searches, rates, tags and edits a library without the window, so an agent can work on your photos too.
- A command palette, split panes and Undo for every rating, flag, label, tag and rename.
- Automatic light and dark theme with a Solarized option for both.
- A slideshow, printing and video playback.

Person detection will follow later.
Violetear is young and growing fast, so keep a backup of your photos and let me know if you find a bug or have a new idea.

Violetear is open source under GPL-3.0-or-later.
See the [format support](#format-support) for what it can open, edit and save.

## Screenshots

![A grid of rated and labelled photos beside the folders of the library](docs/screenshot-grid.webp)

![A hummingbird in the loupe beside its rating, tags and camera data](docs/screenshot-loupe.webp)

![The Edit pane with its histogram, looks and light sliders beside a photo of the Erechtheum](docs/screenshot-edit.webp)

![Two winter photos compared with linked zoom](docs/screenshot-compare.webp)

![The map with a small picture wherever photos were taken](docs/screenshot-map.webp)

![The grid and the map of the Android app](docs/screenshot-phone.webp)

The photos are listed with their authors in [docs/screenshots.md](docs/screenshots.md).

## Get started

Curious?
Just try it out!

### Desktop

Violetear runs on Linux and needs the libraries of GNOME 49 or newer.
Each [release](https://github.com/stroblme/violetear/releases/latest) carries packages for Ubuntu 26.04 or newer, Debian testing, Fedora 44 or newer and openSUSE Tumbleweed, on `x86_64` and `aarch64`.
Download the one for your system and install it.

```sh
sudo apt install ./violetear-<version>-ubuntu-26.04-<arch>.deb
sudo apt install ./violetear-<version>-debian-testing-<arch>.deb
sudo dnf install ./violetear-<version>-fedora-44-<arch>.rpm
sudo zypper install --allow-unsigned-rpm ./violetear-<version>-opensuse-tumbleweed-<arch>.rpm
```

The debug symbols come in a second package ending in `-dbgsym.deb` or `-debuginfo.rpm`, which you only need to report a crash.
On Fedora and openSUSE, HEVC videos need the codecs of RPM Fusion or Packman, as the distributions leave them out.

If you would rather build Violetear yourself, this line builds the newest release and installs it into `~/.local`, on Arch too.

```sh
curl -fsSL https://raw.githubusercontent.com/stroblme/violetear/main/install.sh | bash
```

To remove Violetear again, run `sudo apt remove violetear`, `sudo dnf remove violetear` or `sudo zypper remove violetear`, or add `-s -- --uninstall` after the `bash` of that line.
Your photos, their sidecars and your settings stay where they are.

`violetear <folder>` opens a library, and without a folder Violetear reopens the last one.

The command line works on the same library, for example to list your best shots of a year.

```sh
violetear-cli query ~/Pictures "rating:>=4 taken:2025"
```

`violetear-cli --help` shows the other commands, and `--json` makes their output easy to read for scripts and agents.

`violetear-cli mcp` hands a library to an AI agent over the [Model Context Protocol](https://modelcontextprotocol.io/), with tools to search it, look at photos, rate and tag them and save edited copies, while your originals stay as they are.
For Claude Code you add it like this, and `--read-only` leaves out everything that writes.

```sh
claude mcp add violetear -- violetear-cli mcp ~/Pictures
```

### Android

The app for Android 12 or newer is a gallery over a library folder on your phone, where you rate, search, share and delete your photos and see them on a map.
It edits a photo lightly too, with automatic fixes, six looks, a crop and a straighten, and saves a copy or over the original.
Over Wi-Fi it is a remote control for a Sony camera, with its live view and settings, and fetches the JPEGs from its card.
On Android 16 and newer it also sends the phone's place to the camera over Bluetooth, which writes it into every photo you take.

To install it and keep it up to date, add `https://github.com/stroblme/violetear` to [Obtainium](https://obtainium.imranr.dev/) and pick the APK for `arm64-v8a`.
You can also download that APK from the [latest release](https://github.com/stroblme/violetear/releases/latest) and open it on your phone.

## Format support

| Format                                      | View and cull | Edit | Save |
| ------------------------------------------- | ------------- | ---- | ---- |
| JPEG, PNG, TIFF                             | Yes           | Yes  | Yes  |
| WebP, GIF, HEIF, AVIF, JPEG XL              | Yes           | Yes  | No   |
| RAW (ARW, CR2, CR3, DNG, NEF, RAF, RW2, …)  | Yes           | Yes  | No   |
| Video (MP4, MOV, MKV, WebM, …)              | Yes           | No   | No   |

An edited photo of a format without Save is saved as a JPEG, PNG or TIFF.
Some RAWs are not fully supported yet, so a Sigma X3F and the RAWs of some older cameras, CRWs and MRWs among them, show no picture, while a linear DNG or a monochrome sensor's RAW shows only its embedded preview.
Tethering is tested with a Sony a7C II, and other Alphas with a PC Remote mode may work as well.

## Development

To build Violetear from a clone, install [Rust](https://rustup.rs/) 1.95 or newer, and `make` fetches and checks the rest.

```sh
make install-requirements  # install the build requirements (openSUSE, Fedora, Debian, Ubuntu, Arch)
make requirements  # check that nothing is missing

make library    # generate a small library to try things on
make run        # start the app
make install    # install the app and violetear-cli into ~/.local
make uninstall  # remove them again
```

Libraries on a remote host need the small server Violetear uploads there, which `make server-tools server` builds with [uv](https://docs.astral.sh/uv/) before `make install`.
For the Android app, install a JDK 21 and the Android SDK and NDK, and run `make android-tools apk`.

`make check` runs formatting, clippy, the tests and the headless UI checks, and `make help` lists every target.
The design rules and architecture decisions are written down in [docs/DESIGN.md](docs/DESIGN.md), and [docs/MOBILE_DESIGN.md](docs/MOBILE_DESIGN.md) covers what differs on the phone.

Contributions are welcome, and for anything larger please open an [issue](https://github.com/stroblme/violetear/issues) first.
That is also the place for bugs, best with your version of Violetear, your distribution and the steps that lead there.
A photo that shows the bug helps a lot, but it is public once you attach it, along with the place in its metadata.

## Credits

Violetear is inspired by awesome software projects like [digiKam](https://www.digikam.org/), [darktable](https://www.darktable.org/), [LightCraft](https://github.com/storytold/lightcraft) and Lightroom.
Its engine follows darktable's scene-referred model, and the demosaicing of most RAWs is ported from darktable's version of [RCD](https://github.com/LuisSR/RCD-Demosaicing) by Luis Sanz Rodríguez.
RAWs are read with rawler from [dnglab](https://github.com/dnglab/dnglab) (LGPL-2.1).
Tethering is ported from [libgphoto2](https://github.com/gphoto/libgphoto2) (LGPL-2.1-or-later), and focusing at a point follows [alpha2go](https://github.com/Knallli/alpha2go) (Apache-2.0).
Lens profiles come from the [LensFun](https://lensfun.github.io/) database by its contributors ([CC BY-SA 3.0](https://creativecommons.org/licenses/by-sa/3.0/)).
The map is made with [Natural Earth](https://www.naturalearthdata.com/), whose data is in the public domain, and watermarks are set in [DejaVu Sans](https://dejavu-fonts.github.io/).
This software is based in part on the work of the [Independent JPEG Group](https://ijg.org/).
