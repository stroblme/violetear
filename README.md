# Colibri

<p align="center">
  <img src="https://raw.githubusercontent.com/stroblme/colibri/refs/heads/main/data/icons/logo.svg" width="160" alt="Colibri logo">
</p>

<p align="center">
  <a href="LICENSE"><img src="https://img.shields.io/badge/license-GPL--3.0--or--later-blue" alt="License: GPL-3.0-or-later"></a>
</p>

Colibri is a photo manager and light editor for GNOME, in the spirit of digiKam and Lightroom.
It is the little sister of my editor [Accent](https://github.com/stroblme/accent) and follows the same design philosophy.
I wanted one fast, native app to sort, cull and edit my photos, on plain folders that any other tool can still read.
Enjoy...

- culling from the keyboard in the grid or a loupe, with stars, pick and reject flags and colour labels.
- comparing two photos with linked zoom and pan, or surveying several at once, just like in Lightroom.
- editing white balance, light, HSL, curves, detail and lens correction, cropping, straightening and fixing perspective, and healing, cloning and removing red-eye.
- importing from a card or a camera with a rename template, skipping duplicates, and renaming photos in batches along with their RAW partners.
- organising your folders as albums, with tags, smart albums, a timeline by capture date and stacks of RAW+JPEG pairs and bursts.
- finding duplicates, similar photos and blurred or badly exposed shots, and rejecting them in one go.
- seeing your photos on a map and geotagging them from a GPX track.

Some other cool features include
- Ratings, tags and captions live in XMP sidecars beside each photo that digiKam and darktable read too, a RAW's kept in step with Lightroom's, and the photos themselves are never written for metadata.
- Edits stay in memory with undo until you save them as a new file or over the original, and presets or Copy and Paste carry them over to other photos.
- A command palette and Go to Photo as in Accent, a menu on every photo, and Undo and Redo for every rating, flag, label, tag and rename.
- Built-in looks and Auto Exposure and Auto White Balance for a quick start.
- Export presets with format, size, metadata, a watermark and a name template, for one photo or a whole batch.
- Videos are listed and played beside the photos, though never edited.
- A slideshow and printing.
- Automatic light and dark theme with a Solarized option for both.
- A terminal beside the photos whose shells outlive the window, a la `tmux`, for your scripts and agents.
- `colibri-cli` searches, rates, tags and edits a library without the window, so an agent can work on your photos too.
- Libraries elsewhere open beside your folders, one on a host over ssh and one on Nextcloud, whose sign-in leaves only an app password in your keyring.

RAW development, AI tagging and person detection are on the way.
Colibri is young and growing fast, so let me know if you find a bug or have a new idea.

Colibri is open source under GPL-3.0-or-later.

## Get started

Curious?
Just try it out!
There is no release yet, so for now you build Colibri from source.
It needs Rust 1.95 or newer and the development packages of GTK 4.18, libadwaita 1.8, libshumate 1.5, libsoup 3 and VTE 0.76 (`vte-2.91-gtk4`).

```sh
make all        # build the app and colibri-cli
make library    # optional, a generated photo library to try it on
make run        # start the app
make install    # install the app and colibri-cli into ~/.local
make uninstall  # remove them again
```

`make install` builds with full LTO and needs no sudo, `PREFIX=/usr/local` installs for every user and `DESTDIR` stages the files for a package, and `make uninstall` given the same values removes them again.
`make server` builds the static `colibri-cli` that a remote library uploads to its host, and `make install` puts it beside the app once it is built.
`make check` is the gate (formatting, clippy, tests and the headless drills), and `make help` lists every target.

`colibri <folder>` opens a library, and launched without one Colibri reopens the last.
`colibri-cli --help` lists the commands for scripts and agents.

An Android app is on its way, and for now it opens a library folder on the phone and lists its photos.
`make apk` builds its APKs, one for phones and one for the emulator, with the Android SDK and NDK, a JDK 21 and cargo-ndk, and `make android-tools` adds cargo-ndk and the Rust targets.
[docs/MOBILE_DESIGN.md](docs/MOBILE_DESIGN.md) describes its design.

## Credits

Colibri is inspired by [digiKam](https://www.digikam.org/), Lightroom and LightCraft, and its engine follows [darktable](https://www.darktable.org/)'s scene-referred model and several of its modules.
Lens profiles come from [LensFun](https://lensfun.github.io/), and the map is made with [Natural Earth](https://www.naturalearthdata.com/), whose data is in the public domain.
