# Colibri

Photo management and editing software.
This app is intended to be similar to
- Digikam
- Lightroom / Lightcraft

The main features (to be extended) should cover
- photo management and sorting
  - direct comparison between photos
  - rating for photos to filter out shareable candidates
  - album sorting
  - batch renaming
  - (AI based tagging, search and person detection)
- light editing
  - color, hue, contrast, brightness etc.
  - batch editing
  - histogram curve editing
  - (filters and automatic fixes)
- extras
  - a terminal beside the photos whose shells outlive the window, for scripts and agents using `colibri-cli`
  - (Worldmap for geolocations)
  - (remote integration: Nextcloud, sshfs)

It follows the same design philosophy as the "Accent" editor. 

## Build

`make` builds the core, the desktop app and `colibri-cli`, and the app needs the GTK 4.18, libadwaita 1.8 and VTE 0.76 (`vte-2.91-gtk4`) development packages.
`make run` starts the app, and `make library` writes a generated photo library to try it on.
`make cli` builds `colibri-cli` alone, which searches, culls and edits a library without the window, and `colibri-cli --help` lists its commands.
`make check` is the gate (formatting, clippy, tests and the headless drills), and `make help` lists every target.
`make install` builds the app and `colibri-cli` with full LTO and installs them with their launcher and icons into `~/.local`, which needs no sudo.
`PREFIX=/usr/local` installs them for every user instead and `DESTDIR` stages them for a package, and `make uninstall` given the same values removes them again.
