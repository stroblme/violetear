# colibri design guidelines

These rules cover colibri, a GNOME photo manager and light editor in GTK4 + libadwaita.
It follows the [GNOME Human Interface Guidelines](https://developer.gnome.org/hig/) where this document is silent, and the UI/UX of its sister project [accent](https://github.com/stroblme/accent) wherever a photo app has the same need.

## Principles

1. Keep the photos central and show supporting chrome only when it is useful.
2. Use the system accent and no second brand colour.
3. Every action is reachable from the keyboard.
4. Keep the layout and behaviour consistent across light, dark and system accents.
5. Let the system control fonts, colours, animation and scaling.
6. The user's files and sidecars are the truth, and colibri never writes over what it has not read.

## Architecture

- The **stack** is GTK4 + libadwaita in Rust on Linux, with one core crate under the app.
  Code comes over from accent by copying and adapting it, and no crate is shared between the two.
- The **crates** are `crates/core` (`colibri-core`), which holds no UI types, and `apps/gtk` (`colibri`), the desktop app.
  The core's modules are the library and its worker (`library`), the photo types (`photo`), sidecars (`sidecar`), embedded EXIF (`exif`), pixels (`decode`), thumbnails (`thumb`), searches (`query`), safe saves (`fs`), colibri's own directories (`paths`) and the config (`config`).
- **Errors** are one enum in the core whose messages read as the end of "Cannot <what>: <why>", their context formatted where they are made.
  Callers match on the kind and never on a message.
- **Plain files and sidecars are the truth.**
  The SQLite index is a disposable cache of what the files and sidecars say, kept in `~/.cache/colibri/` with the thumbnails and rebuilt whenever it is lost or its schema changes.
  The config lives in `~/.config/colibri/config.toml` and the sessions in `~/.local/state/colibri/`, so nothing but the user's photos and their sidecars is ever written into a library.
- **Never block the UI** on the disk.
  `Library::open` starts one worker thread that walks and watches the library and writes the index, and it reports through `Event`s on a channel the window reads.
  A worker that panics says why on its way out (`Event::WorkerGone`), since nothing indexes or watches the library after it.
- **Library and culling come first.**
  Editing works on rendered formats (JPEG, PNG, HEIF, AVIF, TIFF, JPEG XL, WebP), and RAW development comes later as a decode stage in front of the same pipeline.
  A file's kind is told by its extension, any case, and a `.xmp` is never a photo.
- **Metadata lives in XMP sidecars.**
  Ratings, flags, colour labels, tags and captions go into `<name>.<ext>.xmp` beside each file, RAW and video included, which digiKam and darktable read under the same name.
  A sidecar keeps whatever another tool wrote into it, so colibri rewrites only its own fields, in the forms digiKam, darktable and Lightroom write.
  The photo itself is never written for metadata until the app is stable.
- **Sidecars** are read by a small XMP module of colibri's own over `roxmltree`, which finds each property by its namespace URI, whatever its prefix, its form or the `rdf:Description` it sits in.
  colibri writes `<name>.<ext>.xmp` only and never Lightroom's `<name>.xmp`, so a RAW+JPEG pair keeps two sidecars.
  Each field reads from the first property that holds it, since digiKam and darktable both read the first alias they find.
  The flag comes from `xmp:Rating="-1"`, `xmpDM:pick`, `digiKam:PickLabel` and `xmpDM:good` in that order, the stars from `xmp:Rating`, and the colour label from `xmp:Label`, `digiKam:ColorLabel` and `darktable:colorlabels`.
  Tags come from `lr:hierarchicalSubject` without darktable's own `darktable|…` entries, else `digiKam:TagsList`, else `dc:subject`, and the title and caption are the `x-default` items of `dc:title` and `dc:description`.
  A write changes only the fields that differ from what the file reads as, in `xmp:Rating`, `xmpDM:pick`, `xmp:Label`, `lr:hierarchicalSubject`, `dc:subject`, `dc:title` and `dc:description`.
  It also updates or removes each alias of a changed field that the file already holds, such as `digiKam:ColorLabel`, because digiKam would read the stale one first.
  A reject is `xmp:Rating="-1"` as darktable writes it, so a rejected photo's sidecar keeps no stars, and a label name colibri does not know, such as digiKam's `Orange`, stays until the user sets another.
  Each edit is spliced into the original text and read back before the safe save, so every other byte stays as another tool wrote it.
  A sidecar that already says what colibri would write is left alone, and a changed one gets a new mtime, which darktable compares to notice it.
- **Saves** write a temp file in the same folder, fsync it, give it the mode and owner of the file it replaces and rename it over that file.
  Each is gated on an etag `(mtime_ns, size, ino)` taken when the file was read, so a sidecar another tool or Syncthing changed meanwhile is never written over.
- **Albums are folders**, as in digiKam, and tags, smart albums and stacks are views.
  A smart album is a saved query kept in the config, and a stack groups RAW+JPEG pairs and bursts by name and capture time.
- **A search is one text with qualifiers**, as `rating:>=4 tag:beach taken:2026 -flag:reject`.
  The qualifiers are `rating:`, `flag:`, `label:`, `tag:` (the tag or one nested under it), `taken:` (a month, a day or a span `a..b`), `camera:`, `path:` and `kind:`, and a `-` before one leaves out what it names.
- **Edits are held in memory** with undo until they are saved to a new folder or written over the original on request.
  No slider values are recorded anywhere, so a saved photo does not reopen with its sliders, and overwriting a lossy format re-encodes it.
  A saved edit carries the original's embedded metadata, its colour profile and its sidecar along, so ratings and tags survive a Save As or an overwrite.
  A preset is a saved set of adjustments in the config, and batch editing applies one to a selection and writes the results to a folder.
- **The engine** is colibri's own CPU pipeline in the core, linear Rec.2020 in f32, in a fixed module order with one display transform at the end, as darktable's scene-referred model has it.
  It works in tiles on rayon and caches each stage's output, so moving a slider re-runs only the stages after it, and the result reaches GTK as a `GdkMemoryTexture`.
  A GPU path waits until the CPU one is measured too slow, and the CPU path then stays as its reference.
- **Drills** are `COLIBRI_BENCH_*` environment variables in a build with the gtk crate's `bench` feature, which a shipped build leaves out.
  They run headless under Xvfb on a private session bus with scratch XDG directories (`build-aux/headless.sh`), on a generated library only (`make library`).
- Android, local masks and a GNOME Shell search provider are not planned.

## Layout map

### Window shell

- `AdwApplicationWindow` > `GtkPaned`, with one `AdwToolbarView` per side, each with its own `AdwHeaderBar`.

### Header bars

- There are two, so the sidebar reaches the top of the window and the tab bar spans only the main column.
- The sidebar header holds the start window controls and the pane switcher.
- The main header holds the sidebar toggle, an `AdwWindowTitle`, the primary menu and the end window controls.
  The toggle is always visible, so a hidden sidebar comes back without the keyboard, and the main header takes the start window controls while the sidebar is hidden.
- Both headers share one height, whatever the text size makes of the title.

### Sidebar

- An `AdwInlineViewSwitcher` in icon mode sits over an `AdwViewStack` of the panes, Folders and Info so far.
  Each toggle has its pane's title as its tooltip, so the icons stay discoverable.
- Its width is dragged on the `GtkPaned` handle, from 280 px by default down to 200 px.
- Below 760 sp an `AdwBreakpoint` hides the sidebar, which is the default sidebar beside a 480 px column.
  Above it the sidebar comes back as it was, at its dragged width, and `F9` still shows it in a narrow window.

### Tabs

- One `AdwTabView` + `AdwTabBar` fill the main column, the bar styled `.inline` and hidden while it holds a single tab.

### Primary menu

- It holds Preferences, Keyboard Shortcuts, About Colibri and Quit, and `F10` opens it.
- Labels come from the action table, so the menu and Keyboard Shortcuts cannot disagree.

### Empty states

- An `AdwStatusPage` says what belongs where nothing is yet, in the main column while no tab is open and in each sidebar pane until it has content.
- It is `.compact` in the sidebar, where the full size dwarfs a 200–420 px column.

## Colour

- One flat background, the view's, runs across the sidebar, the chrome and the photos, so the columns never band against each other.
- The theme is System, Light, Dark or Solarized.
  libadwaita supplies the first three, and Solarized overrides only its background and foreground variables, so GNOME still supplies the accent, shades and borders.
- A divider under the pointer takes the accent colour without changing size, so it says it can be dragged before it is.

## Keyboard

| Action | Keys |
| --- | --- |
| Toggle Sidebar | `F9` |
| Primary Menu | `F10` |
| Preferences | `Ctrl+,` |
| Keyboard Shortcuts | `Ctrl+?` |
| Quit | `Ctrl+Q` |
