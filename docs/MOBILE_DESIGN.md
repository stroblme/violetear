# colibri on Android, design rules

The [desktop principles](DESIGN.md) apply on the phone too, and this document covers what differs there.
It follows the design of [accent](https://github.com/stroblme/accent)'s phone app, a flat layout with a typographic hierarchy wherever Material 3 would differ.

## What the app is for

The phone gets photos from a Sony Alpha, edits them lightly and shares them (user decision 2026-12-23).
Around that sit a gallery over a library folder, a remote control for the camera and the phone's position in every photo.

## Principles, restated for a phone

1. **One thing at a time.** A screen shows one photo or one list, and there are no tabs, since photos are stepped through and not kept open (user decision 2026-12-23).
2. **Flat pages.** Rows go without cards, elevation or tonal containers, and `ui/Theme.kt` maps Material's containers to the page.
3. **Typographic hierarchy.** Size and weight give emphasis, and the system accent marks what can be tapped.
4. **Near the thumb.** Controls sit at the foot of the screen where they can, and whatever a phone does not need stays on the desktop.
5. **The same files.** A library is a folder, ratings, flags and labels go into the desktop's XMP sidecars and edits stay in memory until they are saved, so nothing writes into a photo for metadata, all as on the desktop.

## Screens

### Libraries

- A centred column holds the name, one line saying what to choose, the permission while it is missing, one button and the libraries used before as plain rows.
  Each row has a folder before the library's name and its path below it, last used first and ten at most, as the desktop keeps its recent list.
- Choose folder opens the system's folder picker, and the library opens by the real path the picked folder's document id spells out, on shared storage or a removable volume.
  A folder of Downloads opens by the path its `raw:` id spells out, and one whose provider names no path is refused with a line asking for it from this phone's own storage.
  The button stays disabled while access to all files is missing, since nothing could be read without it.
- A library used before is refused with its reason in the `Snackbar` while access is missing, since a walk without it would find the folder empty.
- A library whose folder is gone shows dimmed with a Remove button until it is removed, as on the desktop, looked for again on each return to the app, and a tap on it says why it does not open.
- A start from the launcher skips this screen for the library opened last, unless access is missing, and one whose folder is gone comes back here with the reason.
- A pick leaves the screen at once for the library's own, which reads "Opening library…" over the bar while the index opens, and a folder that cannot be opened comes back here and says why in the `Snackbar`.

### Library

- For now it is a plain list of the library's photos under their capture days, newest first, each row its file name over its folder, or the library's name for a photo at its root.
  Photos without a capture time come last under "No capture date".
- While a walk runs, the first or a rescan's, an indeterminate bar runs under the title without words, and its room stays when it goes, so the list never moves.
- The photos the worker read before it ended are listed, and where nothing is listed, because the worker ended or the listing failed, the reason stands in place of the rows, while with photos listed the worker's end is said in the `Snackbar`.
- Back closes the library for the Libraries screen, and Back there leaves the app.
- There are no thumbnails yet, as the next phase measures whether the core or Android's own decoder makes them.

### Planned

- **Grid** shows the library's photos by capture day with a pill at the foot for Browse and Camera, and a long press selects photos to share, rate or delete.
- **Browse** is a panel from the foot of the screen with Folders, Tags, Command and the search field in the desktop's query language.
- **Photo** shows one photo, swiped sideways and pinched to zoom, with Share, Edit, the stars, the flags and Details.
- **Edit** puts the photo above one tool at a time, Auto, Looks, Crop and Straighten first (user decision 2026-12-23), and saves a copy or over the original.
- **Camera** shows live view, the shutter and the settings beside the photos on the card, reached through the phone's own hotspot and JPEG only for now (user decision 2026-12-23).
- The phone sends its position to the camera while the two are linked, and the link starts by itself as the camera turns on (user decision 2026-12-23).

## Messages

- A `Snackbar` says what could not be done and why, never an empty answer in its place.
- A rescan nobody asked for, as the one on each return to the app, keeps what was listed where it fails, and the core's reason goes to logcat under the tag `colibri`.
- A panic in the core is said as any failure is, with its message, so none ends the app unseen.

## Spacing and type

- The side gutter is 16 dp on every screen, and the scale is 4, 8, 16, 24 and 32 dp and nothing between.
- Body text is the size the reader chose, a screen's title is `headlineSmall`, and a caption over a list is `labelMedium` in the muted colour.
- The theme holds one radius scale of 8, 12, 16, 20 and 28 dp, the last making a pill.

## Colour

- Material You's `primary` marks interaction on the desktop's page and ink, `#333338` on `#ffffff` in light and `#ebebeb` on `#1d1d20` in dark.
- Secondary text and borders come from that ink, and the page carries no tint of the wallpaper.

## The launcher icon

- The desktop logo (`data/icons/logo.svg`) is an adaptive icon, its white tile the background layer, its frame drawn in strokes and its hummingbird filled, scaled by half so a mask's circle cuts none of it.
- The themed icon keeps the frame's outline and the bird without their colours or the eye.

## Architecture

- **Kotlin and Compose** sit over the shared Rust core through UniFFI, set up as accent's `android/` is, from Android 12 (API 31), where Material You reads the system's colours.
- **Storage** is all-files access (`MANAGE_EXTERNAL_STORAGE`) and real paths, since the Storage Access Framework is 25 to 50 times slower and cannot see a folder that exists already.
  The Libraries screen asks for it with its reason and reads it again as the app returns from Settings.
  The app has no network permission yet and leaves itself out of backups and of the transfer to a new phone (`android:allowBackup` and the data extraction rules), so nothing leaves the phone.
- **The FFI** is one crate, `android/ffi`, a `cdylib` alone, since adding `rlib` makes cargo skip LTO without a word, and it wraps the core directly, as only Android needs it.
  Its records hold what a screen shows and no more, so a photo crosses as its path and its capture day.
- **Errors** cross as `ColibriException.Failed` with the core's sentence, which reads as the end of "Cannot <what>: <why>".
  UniFFI catches a panic in a call, which Kotlin throws as an `InternalException` with the panic's message, while a panic on the library's worker ends it with `Event.WorkerGone` and its reason.
- **No watcher** runs, and no analysis pass, since inotify loses events on shared storage and the pass decodes four whole photos at once (`Library::open_unwatched_at`).
  The phone walks the library again whenever the app comes back to the front, and once more after a walk running then, since a walk lists its folders before it reads them and a photo landing meanwhile could be missed.
  Several returns during one walk ask for one more walk, and a library whose worker ended is opened again instead.
- **Events** are drained by a blocking `next_events` on `Dispatchers.IO`, half a second at a time, and narrowed to a walk's end, a change and the worker's end, and a batch with a walk's end or a change lists the photos again.
- **The index** lies in `noBackupFilesDir`, which Android neither empties under pressure nor backs up, and the recent libraries lie in the app's preferences, apart from the desktop's.
- **Every core call blocks**, so each runs on `Dispatchers.IO`, and a closed library is let go on a thread of its own.
- **The release build is minified** by R8, and `app/proguard-rules.pro` keeps what JNA reaches by name.
- **The library** is linked for 16 KB pages and stored uncompressed and page-aligned, in one APK for each ABI, arm64-v8a for phones and x86_64 for the emulator.

## Building

- `make apk` builds the debug APKs and `make apk-release` the unsigned release ones, while Gradle runs the cross build (`make android`) and the bindings (`make bindings`) itself.
- `make android-check` is the gate, with formatting, clippy and the FFI crate's tests on the host, clippy of the camera and FFI crates for Android, the cross build and the 16 KB check, which fails for an ABI without its library, and `make android-test` runs the app's unit tests.
- A machine building the app needs the Android SDK and NDK, a JDK 21 and cargo-ndk, and `make android-tools` adds cargo-ndk and the Rust targets.

## What is not here yet

- Thumbnails, the grid, sharing, editing, the camera and the position come in later phases, and the app asks for none of their permissions until then.
