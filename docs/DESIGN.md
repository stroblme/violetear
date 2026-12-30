# violetear design guidelines

These rules cover violetear, a GNOME photo manager and light editor in GTK4 + libadwaita.
It follows the [GNOME Human Interface Guidelines](https://developer.gnome.org/hig/) where this document is silent, and the UI/UX of its sister project [accent](https://github.com/stroblme/accent) wherever a photo app has the same need.

## Principles

1. Keep the photos central and show supporting chrome only when it is useful.
2. Use the system accent and no second brand colour.
3. Every action is reachable from the keyboard.
4. Keep the layout and behaviour consistent across light, dark and system accents.
5. Let the system control fonts, colours, animation and scaling.
6. The user's files and sidecars are the truth, and violetear never writes over what it has not read.
7. A text stays only where the screen does not say it already, in one short sentence (user decision 2026-12-25).

## Architecture

- The **stack** is GTK4 + libadwaita in Rust on Linux, with one core crate under the app and the command line.
  Code comes over from accent by copying and adapting it, and no crate is shared between the two.
- The **crates** are `crates/core` (`violetear-core`), which holds no UI types, `crates/api` (`violetear-api`), a library on a host over ssh, `crates/dav` (`violetear-dav`), a library on Nextcloud or another WebDAV server, `crates/camera` (`violetear-camera`), a Sony camera tethered over USB or Wi-Fi and its shots taken over FTP, `crates/tether` (`violetear-tether`), the loop of a tethered session and the landing of its shots, `apps/gtk` (`violetear`), the desktop app, `apps/cli` (`violetear-cli`), the command line, and `android/ffi` (`violetear-android`), the core and the camera's session behind UniFFI for the Android app, whose design [MOBILE_DESIGN.md](MOBILE_DESIGN.md) records and which `make apk` builds.
  The core's modules are the library and its worker (`library`), the photo types (`photo`), sidecars (`sidecar`), embedded EXIF (`exif`), when and where a video was filmed (`video`), a RAW's development, its embedded preview and the EXIF of one `exif` cannot read (`raw`), pixels (`decode`), colour conversion (`color`), the editing engine (`develop`), saves of an edit and export presets (`export`), a JPEG's copy without its place (`share`), geotagging from a GPX track (`geotag`), a photo rendered for a printed page (`print`), imports (`import`), batch renames and their name templates (`rename`), thumbnails (`thumb`), searches (`query`), the palette's fuzzy matching (`fuzzy`), stacks (`stack`), the clip in a motion photo (`motion`), what deleting photos takes and a delete for good on a host (`trash`), duplicates and similar photos (`similar`), the quality scan (`quality`), safe saves (`fs`), violetear's own directories (`paths`) and the config (`config`).
- **Errors** are one enum in the core whose messages read as the end of "Cannot <what>: <why>", their context formatted where they are made.
  Callers match on the kind and never on a message.
- **Plain files and sidecars are the truth.**
  The SQLite index is a disposable cache of what the files and sidecars say, kept in `~/.cache/violetear/` and rebuilt whenever it is lost or its schema changes.
  The config lives in `~/.config/violetear/config.toml` and the sessions in `~/.local/state/violetear/`, so nothing but the user's photos and their sidecars is ever written into a library.
- **Never block the UI** on the disk.
  `Library::open` starts one worker thread that walks and watches the library and writes the index, and it reports through `Event`s on a channel the window reads.
  Dropping the library stops its worker at the next file of a walk or the next batch it takes up and waits for none of it, while a library opened again on the same index waits for the worker before it, so two never write one index.
  The window stops the library it lets go of as the next one opens, since a long query such as the duplicates scan may hold it a while.
  A worker that panics or fails says why on its way out (`Event::WorkerGone`), since nothing indexes or watches the library after it.
  The phone opens a library with neither the watcher nor the analysis pass (`Library::open_unwatched_at`) and walks it again on each return to the app (`Library::rescan`), which ends in `Event::Walked` even where the walk fails.
- **The index** (`index`) is SQLite with WAL, one file a library in `~/.cache/violetear/index/`, named by a hash of the library's canonical root.
  It holds `folders`, `photos` (each file's stat, its EXIF, its sidecar's fields, when it counts as taken, what the analysis pass measured and the blake3 hash a duplicates find read) and `tags`, indexed on a folder's order (capture time, then name), on the library's and on rating.
  Photos alike in capture time and name come by their folder, so two in different folders keep one order.
  An index of another schema version, or one SQLite cannot read, is deleted and built anew, which costs the same however large it is.
  The new one takes over the blake3 hash of each file whose path, size and mtime are still the same, so a search by content finds its photos as soon as they are walked, on the phone too.
  Every write is `BEGIN IMMEDIATE`, so a second writer waits under the busy timeout and never fails at once with "database is locked".
- **A walk reads on a pool and writes on one thread** (`walk`).
  It skips hidden entries, lists only what `Kind::of` names and puts a stamp of each photo's sidecars on its row, so a photo whose size, mtime and stamp match its row costs a stat and nothing more.
  The stamp is the mtime of `<name>.<ext>.xmp`, plus that of a RAW's `<stem>.xmp` by its name alone, whichever RAW it belongs to, so the listing reads no file.
  That sum moves when either file changes or goes, while the newer of the two would miss the older one deleted or synced in with its old mtime.
  The others are read on a thread per core and written by the worker in transactions of 256 photos in walk order.
  Each stat is taken before its file is read, so a file changed meanwhile keeps a stale stat and is read again on the watcher's news of it.
  Another walk of the library may write rows after the listing, as the phone's job does beside the app, so the disk is asked once more about each row the listing lacks, and of folders that went only about the topmost.
  A row stays only where its folder holds just that name, since the phone's storage finds a file by its name in another case too and one renamed in case alone would never go.
  A link is followed as accent follows one, never into the library, a folder above the link, a kernel tree or a FUSE mount, and only once to each target.
  A photo shows once whatever file links to it lie in the library (user decision 2026-12-26), so a file link is left out where the walk lists its file itself or another link to that file comes first by its path, told by the file's device and inode, while a hard link stays a photo of its own.
  That takes the whole library to tell, so a walk of a folder that holds a link and the watcher's news of one walk all of it, which a library without links never does.
  A photo whose name, or that of a folder it lies in, is no UTF-8 gets no row, since the index and a host's link hold names in UTF-8, so the walk of an open counts such photos and says so once (`Event::Unnamed`).
  The first walk of a plain WebDAV server counts them the same way, while Nextcloud takes no such name in.
- **A walk reports what it wrote**, every row it wrote or deleted reaching the window as `Event::Changed` or `Event::Removed` before `Event::Walked`, since the watcher's news of the same change then finds the row up to date.
  Another process on the same index, as `violetear-cli meta set`, brings the row up to date itself before the watcher's news of its write arrives.
  The worker therefore keeps the stat it last knew of each photo and says `Event::Changed` of one whose row has moved on without it, while a write of the window's own (`set_meta`, `edit_meta`) tells the worker of its stat and comes back as no news.
  A folder the watcher sees made or removed comes as `Event::Folders`, since an empty one has no photo to tell of it.
  A library opened for a window elsewhere (`Library::open_served_at`) also says which photos a walk has listed and has yet to read (`Event::Coming`), reads them oldest first by their mtime and says each one's `Event::Changed` once its row is in.
  A walk of a library here says none of that, since it lands too soon to be waited for.
  A walk the watcher's news asks for, of a folder moved in or of the whole library after the kernel dropped news, says that it starts and ends with `Event::Walking`, which the first walk does not, as the window knows of that one already.
- **The watch set** (`watch`) is one non-recursive inotify watch per folder the walk kept, added before the folder is listed and debounced for 300 ms.
  Its news is only which paths changed, and the worker looks at the disk for what each one now is.
  Creates and the targets of renames reach the debouncer as writes, after accent's, since it drops a remove after a create as a file that never was, and a photo saved over by a rename and deleted at once would keep its row.
  A path that is or was a folder is walked, a photo or a sidecar has its photo's row brought up to date, and the opens a walk's own reads cause are no news.
  A photo gone without a row, as one that went before it was listed or a link left out, is told of as removed too, since a loupe may show it still.
  A watch inotify refuses because `fs.inotify.max_user_watches` is spent is said once in a toast, and its folder is heard of only at the next walk, with no fallback to accent's polling, which would stat every photo every two seconds.
  Lightroom's `<stem>.xmp` brings up to date each RAW of its stem that a listing of its folder finds.
- **The analysis pass** measures each rendered photo once the walk is done, a batch of 16 at a time whenever the watcher has no news, so a stop or a change waits for a few decodes at most.
  With content search on it makes the photos' vectors too and decodes a photo once for all it lacks.
  It lists the photos that lack something once for each burst of news, as with content search on that looks every photo up.
  It decodes the photo shrunk to 512 px, the thumbnail spec's x-large, in its own colours as a thumbnail is made, and never reads a cached thumbnail, since another app's would score differently.
  Four threads of its own share the work, each holding one whole decoded photo, so its memory stays bounded and the window keeps the other cores and the global rayon pool.
  The row keeps the photo's pHash, its sharpness, its share of clipped highlights and of crushed shadows and its mean luma, beside the mtime of the file they were measured from.
  A photo whose mtime has moved on is measured again and its old measures are not read meanwhile, while a sidecar's change keeps them, and a file that does not decode, or whose decoder panics, is measured once and left empty.
  Each batch reaches the window as `Event::Analysed` with its count and the photos left after it, and a video waits until it has a decoder, while a RAW is never measured, so a RAW+JPEG pair is measured through its JPEG (user decision 2026-12-19).
  The batch that leaves none marks the pass's end, a batch of none where the photos it said were left went or a batch failed, and `Library::unanalysed` counts the photos it has yet to measure after each burst of batches, for the similar photos and quality views, which wait for no vector.
- **Reads run on the caller's thread** through the library's own connection, and so do `set_meta` and `edit_meta`, which writes what an edit changed alone.
  Each writes the sidecars and then the row with their new stamp, so the watcher's news of that write finds nothing to read.
  The connection is let go while the sidecars are written, so a read never waits for their fsync, and a lock of their own keeps two writes of one photo from crossing.
  Where Lightroom's sidecar fails after a RAW's own landed, the row waits for that news instead.
- **Library and culling come first.**
  Editing works on rendered formats (JPEG, PNG, TIFF, WebP, GIF, HEIF, AVIF and JPEG XL), and a RAW is developed by a decode stage in front of the same pipeline, so it is edited, saved and exported like any photo (user decision 2026-12-17).
  A file's kind is told by its extension, any case, and a `.xmp` is never a photo.
- **Metadata lives in XMP sidecars.**
  Ratings, flags, colour labels, tags, captions, copyrights and places go into `<name>.<ext>.xmp` beside each file, RAW and video included, which digiKam and darktable read under the same name.
  A RAW also gets Lightroom's `<stem>.xmp`, kept in step with its own and read where that is missing.
  A sidecar keeps whatever another tool wrote into it, so violetear rewrites only its own fields, in the forms digiKam, darktable and Lightroom write.
  The photo itself is never written for metadata until the app is stable.
- **Sidecars** are read by a small XMP module of violetear's own over `roxmltree`, which finds each property by its namespace URI, whatever its prefix, its form or the `rdf:Description` it sits in.
  Each field reads from the first property that holds it, since digiKam and darktable both read the first alias they find.
  The flag comes from `xmp:Rating="-1"`, `xmpDM:pick`, `digiKam:PickLabel` and `xmpDM:good` in that order, the stars from `xmp:Rating`, and the colour label from `xmp:Label`, `digiKam:ColorLabel` and `darktable:colorlabels`.
  A label violetear has no name for, as digiKam's orange, gray, black and white or a name in Lightroom's own language, reads as none and never as one another field still holds from before it, and it stays in the sidecar until the user sets a label.
  Tags come from `lr:hierarchicalSubject`, else `digiKam:TagsList`, else `dc:subject`, each without darktable's own `darktable|…` entries, which digiKam takes for the user's and spreads as `darktable/…`, and the title, caption and copyright are the `x-default` items of `dc:title`, `dc:description` and `dc:rights`.
  The copyright is read from `tiff:Copyright` where a sidecar holds no `dc:rights`, as digiKam reads the two, while darktable and Lightroom write `dc:rights` alone.
  A write changes only the fields that differ from what the file reads as, in `xmp:Rating`, `xmpDM:pick`, `xmp:Label`, `lr:hierarchicalSubject`, `dc:subject`, `dc:title`, `dc:description` and `dc:rights`.
  It also updates or removes each alias of a changed field that the file already holds, such as `digiKam:ColorLabel`, because digiKam would read the stale one first.
  digiKam writes its label's number into `photoshop:Urgency` too, which violetear takes along only where it says the same as `digiKam:ColorLabel`, since Photo Mechanic can keep its colour class there and a newsroom a story's urgency.
  A tag change therefore also reaches ACDSee's `acdsee:categories` where a sidecar holds them, in the nested form digiKam writes, and a category there that is no tag of violetear's stays.
  A reject is `xmp:Rating="-1"` as darktable writes it, so a rejected photo's sidecar keeps no stars.
  Each edit is spliced into the original text and read back before the safe save, so every other byte stays as another tool wrote it.
  An edit's write (`sidecar::change`) carries only the fields the edit changed and sets them over what the sidecar reads as under the same etag gate, so another tool's change to any other field stays, while one to the same field gives way to the later write, the stars and a reject together since `xmp:Rating` holds both.
  A packet whose `rdf:RDF` holds no `rdf:Description` gets an empty one to take the write.
  A sidecar that already says what violetear would write is left alone, and a changed one gets a new mtime, which darktable compares to notice it.
- **Lightroom's sidecar** of a RAW, DNG included, is `<stem>.xmp`, as `IMG_1.CR3` has `IMG_1.xmp`, and it is read as `.XMP` too.
  It belongs to the RAW whose extension its `photoshop:SidecarForExtension` names in any case, or to the only RAW of its stem in the folder where it names none, for which a walk lists the folder once for all its RAWs.
  A `<stem>.xmp` that names no extension beside a CR3 and a DNG of one stem is therefore read and written for neither, and where none is there yet the first of them written makes one naming its own.
  A JPEG partner never reads or writes it, since Lightroom keeps a JPEG's metadata embedded, so a RAW+JPEG pair keeps a sidecar each and Lightroom's beside the RAW.
  A RAW whose stem names a photo, as `a.jpg.CR3`, has none, because `a.jpg.xmp` is the JPEG's own.
  A write goes into the RAW's `<name>.<ext>.xmp` and then into `<stem>.xmp` through the same splice, so each file keeps what other tools wrote into it.
  A RAW's first sidecar of its own starts as a copy of Lightroom's, so darktable and digiKam see everything Lightroom wrote, and a new `<stem>.xmp` names the RAW's extension in upper case, as Lightroom 6 wrote `CR2`.
  Once a RAW has a sidecar of its own, violetear always reads that one, so a later change made in Lightroom is not seen and violetear's next write puts its own values over it in `<stem>.xmp` (user decision 2026-12-14).
  Both edits are made before either file is written, and Lightroom's failing after the first landed keeps that one and names the file that failed.
  A `<stem>.xmp` that does not read as XMP is no photo's, so it is neither read nor written over.
- **A photo's place** in its sidecar is `exif:GPSLatitude` and `exif:GPSLongitude`, read in XMP's `DDD,MM.mmk` and `DDD,MM,SSk` forms or in decimal degrees as darktable also reads them, with `exif:GPSAltitude` and its `exif:GPSAltitudeRef`.
  violetear writes them as darktable does, the minutes to a millionth and the altitude in tenths of a metre beside its reference, because digiKam reads no decimal degrees and darktable no altitude without its reference.
  It adds `exif:GPSVersionID="2.2.0.0"` where the file holds none, and removing a place removes those five properties as darktable does.
  A new place writes `exif:GPSMapDatum="WGS-84"`, the datum of a GPX track and of the map, as digiKam does, and a removed place takes it off with the rest (user decision 2026-12-17).
  A new place or its removal also takes off what the old fix said of itself, its hemispheres written apart, its time and date, satellites, status, measure mode, precision, method, area name, differential correction, speed and track (`sidecar::GPS_FIX`), which an Undo of the place does not bring back.
  The direction the camera pointed and its subject's place, `exif:GPSImgDirection` and `exif:GPSDest…`, stay, since no place of the camera implies them, where digiKam takes those off too once a place moves more than 100 m.
  A place compares to a ten-millionth of a degree, about a centimetre, so one written reads back the same.
  The index keeps the sidecar's place apart from the EXIF's and hands out the sidecar's first, so a rating change neither drops the one nor copies the other into the sidecar.
- **Saves** write a temp file in the same folder, fsync it, give it the mode and owner of the file it replaces and rename it over that file.
  Each is gated on an etag `(mtime_ns, size, ino)` taken when the file was read, so a sidecar another tool or Syncthing changed meanwhile is never written over.
  A file made where none was read, a new sidecar or a new export, is renamed in with `renameat2`'s `RENAME_NOREPLACE` instead, so one another tool made meanwhile is never written over either.
  A walk removes the temp file a crash or a kill left behind, `.violetear-` and six random letters and digits, once its ctime is a day old, so a save still running in another window or in `violetear-cli` keeps its own (user decision 2026-12-15).
  A batch rename's `.violetear-rename-…` holds a photo or its journal, so the walk leaves it.
- **Albums are folders**, as in digiKam, and tags, smart albums and stacks are views.
  A smart album is a saved query kept in the config, and a stack groups RAW+JPEG pairs and bursts by name and capture time.
- **Smart albums** are `[[smart_album]]` tables in `config.toml`, each a `name` and a `query` run over the whole library.
  The config writes them as a whole, so a comment inside one of them is lost once an album changes, while the rest of the file stays as the user wrote it.
- **Export presets** are `[[export_preset]]` tables in `config.toml`, each a name, a format, a size, a name template, a watermark and what metadata goes along, written as a whole as smart albums are.
  A watermark's colour is its sRGB red, green and blue, as `color = [255, 255, 255]`, white where a preset names none.
  Their format and size are flat keys, as `format = "jpeg"` beside `quality = 85` and `size = "long_edge"` beside `pixels = 2048`, and a preset without a size keeps what its crop leaves.
  A size misspelt or left without its pixels makes the file one that does not parse, as a misspelt format does, so it never quietly means the full size.
  Restore Defaults keeps them, since they are the user's and no setting with a default.
- **Hidden folders** are kept per library in `[libraries."<path or address>"]` tables of `config.toml`, after accent's per-vault ones, each folder under `hidden` as the library names it (user decision 2026-12-16).
  A listing of a folder leaves out each hidden folder below it by adding a `-folder:` of it to its query (`Query::hiding`), which matches by case where a typed one folds it, so the grid, the timeline, the map and the quality scan leave them out in the core's own queries and similar photos before any pair links a group.
  Duplicates and Go to Photo take the photos listed for the whole library, which leave them out too.
  `Source` adds them for every listing but the Folders pane's own, from a copy of the config's tables the process keeps for the workers that list, and a hidden folder or one inside it lists its own photos.
  Restore Defaults keeps them.
- **Stacks** (`stack`) are worked out from the photos a query returns each time it runs, so nothing about them is stored and a stack holds only what the query matched.
  Partners stack first under their rendered file, the JPEG of a RAW+JPEG pair, and sit where it does, so a RAW without a capture time of its own sits beside its JPEG, and the phone's grid stops there.
  A burst then chains the stacks of one folder and one camera whose tops were taken at most `burst_gap_s` apart, a second by default, its first shot on top, and a video joins none.
  A search by content stacks its photos the same way and then puts each stack where its closest photo stands, with that photo or the rendered file beside it on top (`stack::closest`), and the phone's grid does so with its pairs alone.
  The phone lists a pair whole where a query matches only one of its files, which the index reads by itself and with no more of each file than a tile shows (`Index::pairs`).
- **A video's capture time** (`video`) comes from the boxes of an MP4, MOV, M4V or 3GP, the `DateUTC` of an MKV or a WebM and the `IDIT` of an AVI, by a small reader of violetear's own that seeks from one to the next and never reads the media.
  A local time stated with its zone goes first and its wall clock stands as it is, an iPhone's `com.apple.quicktime.creationdate` or the `CreationDate` in the XML a Sony camera adds.
  Else the movie box's creation time counts, which is in UTC and is put on this machine's clock as it stood at that date, or on the host's in a library over ssh.
  A `DateUTC` is in UTC and handled as a movie box's, while an `IDIT` is the camera's own clock, which names no zone, in one of the spellings ExifTool converts.
  A time of 0, before 1990 or after tomorrow is none, since such a clock was never set.
  A camera that writes its own local time there leaves its videos off by the zone, since nothing in the file says so.
  The upright size, the camera and the place come from the same boxes, while an MKV, a WebM and an AVI give their time alone.
- **The timeline** counts the photos a query matches on each day of their capture time, the undated apart, and sums the days into months and years.
  A file with no capture time of its own, as a RAW of a camera rawler does not know reads none, takes its partner's, the earliest of the files of its folder that share its stem.
  Every listing sorts by that time and `taken:` searches by it, so a span lists what it counts, while the file's own time stays unsaid in all that violetear writes.
  The index keeps that time in the photo's row and sets it anew with every write or removal of a partner, so a listing costs the same with half of the photos undated as with none.
  A walk dates the partners of a whole batch at once, since a lookup for each file made the first walk of 50,000 photos a quarter slower.
  While the grid shows stacks the window counts the stacks of the whole library instead, each once on the day of its first photo with a capture time (user decision 2026-12-16) and one burst of news at a time.
  The index works them out itself, over ssh on the host, and reads only the path, the kind, the time and the camera of each photo for it, about 70 ms for 50,000 photos against 9 ms for its count of every file (AMCOMP at a load of 6 to 7, 2026-12-26).
- **Duplicates** (`similar`) are files whose blake3 hashes match, and only files that share their size with another are read, an empty placeholder never.
  The index keeps each hash in the file's row until a walk writes the row again for another size or mtime, so a find reads only the files new or changed since the last, 6 ms for 2,000 files of 1 MiB found again where reading them took 190 ms.
  **Similar photos** are those whose pHashes lie at most `similar_distance` bits apart, 10 by default, a group being every photo linked to another of it by such a pair.
  A pHash is the 8 × 8 lowest frequencies of the luma's DCT at 32 × 32, each bit telling whether one lies above their median, as Python's ImageHash computes it, since a dHash compares neighbours along rows only and reads a gradient down as all but the same as one across.
  The generated library's unrelated photos lie 16 bits apart or more.
  Every pair is compared on rayon, 1.7 s for 100,000 photos on eight cores, a block of 256 rows at a time that leaves out the pairs already joined, so a timelapse of 20,000 alike frames holds about 80 MB of pairs and not 3 GB, and both lists come newest first from calls a window makes off its main thread.
- **The quality scan** (`quality`) suggests rejecting a photo that is blurred, overexposed or underexposed, and writes nothing until the user rejects it through `edit_meta`.
  Sharpness is the energy of the luma's Laplacian over the energy of its gradient at 512 px, about 2 for a step across one pixel and 2/w for one spread over w pixels.
  Contrast and how many edges a photo holds therefore cancel out, which the plain variance of the Laplacian does not do.
  Blurred by a Gaussian whose σ is one or two pixels, 59 of the generated library's 64 photos fall under the default, and 56 at three pixels, while the misses are its flattest photos, judged by their 8-bit steps and noise, or lie just over the default.
  Exposure is the share of pixels within 2 % of white or of black in the luma histogram and the mean luma.
  The `[quality]` table's defaults call a photo blurred under 1.0, overexposed with a quarter of it clipped or a mean over 0.85, and underexposed with a quarter crushed or a mean under 0.15, about 3 EV under an average scene.
  They are judged at read time (`Library::quality_suspects`), so a changed threshold needs no new pass, and each suspect brings the partners a cull of it reaches.
- **A search is one text with qualifiers**, as `rating:>=4 tag:beach taken:2026 -flag:reject`.
  The qualifiers are `rating:`, `flag:`, `label:`, `tag:` (the tag or one nested under it), `taken:` (a year, a month, a day, a span `a..b`, the last days, weeks, months or years up to today as `last-30-days`, or `none` for a photo with no capture time), `camera:`, `path:` (a piece of the path), `folder:` (the folder or one below it, named from the root), `kind:` and, once content search is on, `shows:` (words for what the photo shows), and a `-` before one leaves out what it names.
  A qualifier with nothing after its colon yet is left out of the search, and so is a `shows:` with only blanks between its quotes, as words still to be typed search for nothing.
  Each word that is no qualifier has to be in a photo's name, title, caption, tags or camera, a quoted text is matched whole, and case never matters.
- **Content search** finds photos by what they show, as `shows:"dog on a beach"`, on the desktop for the libraries on this machine and in the phone's app (user decisions 2026-12-24), while the libraries elsewhere are still to come.
  An image model turns each photo into a vector once and a text model turns the words searched for into another, so the photos whose vectors lie closest to the words' come first, and the other qualifiers narrow them as in any search.
  It stays off until the user switches it on, which downloads the model of about 380 MB once and checks its hash, and from then on nothing about it leaves the machine.
- **Its model** is SigLIP 2 B/32 (Apache-2.0) with its whole vocabulary, so a search may be typed in many languages.
  violetear converts the model itself and hosts the files with its releases, since the int8 files offered ready-made lose 26 points of recall in English and 36 in German where violetear's lose about one.
  On 900 captioned photos of Crossmodal-3600 its recall, the mean of that at 1, 5 and 10, is 85 % in English and 91 % in German, and the larger B/16 gains two points for about three times the work a photo.
  The words are lowercased first, as German captions with their capitals found their photos far less often in the trial.
  Otherwise they go in as they are typed, since a sentence around them, as “a photo of a dog”, brought no more right photos among the first ten in either language, and one in the other language cost a lone word up to a third of them (2026-12-25).
  The About dialog credits it as a changed copy, with RTen and the tokenizers library beside it.
- **It runs on the CPU through RTen**, a runtime in pure Rust, which covers the desktop, the static server and Android alike.
  ONNX Runtime through `ort` takes about 70 % of the time a photo, but it has no library for the static server and did not link for Android as it comes.
  A photo takes about 36 ms over four threads of an i7-1260P, each thread on a photo of its own and all to share one loaded model, and a search 50 to 90 ms once the text part is loaded, which takes a second and about 400 MB, so it loads with the first search and goes again after a while.
  The static server is built without the model, which added 4.1 MB to it.
- **The vectors are a cache of violetear's own**, so neither a sidecar nor the library holds anything of them, and a tag is only ever suggested from them.
  They lie under each file's blake3 hash in one store for all libraries, `~/.cache/violetear/content/<the model's id>.db`, so they outlive an index rebuilt for a new schema, and a photo renamed or moved finds its own again once its file is hashed.
  Each index attaches the store to its connection (`index::vectors`), which removes the stores of other models.
  It is read through a memory map, since a search reads the vector of every photo.
  A RAW beside its rendered file has no vector and is found by that file's, so a pair is found whole and an edit of it reaches both.
  A vector is 768 bytes, which costs no recall against full precision, and a search compares all of them, since 50,000 took about a quarter of a second in a trial outside the app and need no vector database.
- **The analysis pass makes them** from the 512 px picture it decodes anyway, a RAW+JPEG pair through its JPEG and a lone RAW through its embedded picture or its development, while a video has none.
  It hashes a file before it decodes it, so a photo that was renamed or lies in another library too costs a read alone.
  A file that does not decode gets an empty vector and is not tried again, while one that cannot be read, or that changes meanwhile, waits for the next news.
  A model that fails ends the vectors with a warning in the log, while the measures go on.
  All libraries share one loaded image part, which goes as the last of their passes ends.
  Over its four threads a photo takes 60 to 70 ms on AMCOMP in place of 2 ms, and a process without a window peaks at about 240 MB in place of 100 MB and hands about half of it back afterwards (at a load of 5 to 7, 2026-12-25).
  A listing takes as long as before meanwhile, and on eight cores a move of the noise reduction's slider shows after 78 ms in place of 62 ms.
- **`Library::set_content` switches it on and off** in an open library at any time, for the caller's connection and the worker's alike, and the pass then starts, or ends after the batch under way.
  A library without a pass answers from the vectors the others made, while a loose folder keeps content search off.
  The window opens one model off its main loop and gives it to the local libraries of every window, and takes it back as the switch goes off (`content.rs`).
  Each window then asks its search by content again, as it does after each burst of the pass's batches, which say whether they made vectors alone, so the similar photos and quality views only look again for new measures.
- **A search nearly always finds something**, as "x-ray of a hand" scores as high among photos without one as a true match does, so the results are called the closest matches and never the photos that show it.
  A cutoff at a cosine of 0.05 only takes off the tail and lists about 8 % of a library, the best first, though in a small library it can leave a search empty.
  It was chosen on 900 photos of Crossmodal-3600 and confirmed on 900 others, with 40 common things in English and German, each as a word, with its article and in a short phrase (2026-12-25).
  None of these searches ended empty, and among 100 photos 1 % of those for something they show did, where 0.07 left 6 % empty in English and 9 % in German.
  It keeps 86 % of the photos whose captions name the thing in English and 80 % in German, where 0.07 kept 69 % and 62 %.
  Fewer than one in five of all it lists are right by their captions, so the map, where nothing puts the best first, shows the tail among them.
  A `-shows:` goes by the same cutoff and leaves out about 7 % of the photos that do not show the thing.
  A German word that is an English one too can be read as that, as a lone “Boot” finds shoes first where “ein Boot” finds the boats.
- **A search learns from the user's tags** (user decision 2026-12-25), so where its words are one of them or the last part of one, whatever the case, the photos tagged so come first, and among them a video or a photo that has no vector.
  The other photos follow by the words' vector moved towards what sets the tagged photos apart from the usual photo, by a sixth of the way for each of them and by half of it at most (`vectors::shifted`).
  They are listed over the words' cutoff and, from two tagged photos on, over 0.6 of the closeness that another photo of the tag can be expected to have, going by how alike the tagged ones are.
  The list thus neither ends after the tagged photos nor runs through the library, though a single one makes it a little longer than the words alone.
  After three tagged birds 8.2 of the next ten were right by their German names, where the words alone found 3.7, and 9.4 by their English ones (79 species of CUB-200 among 1,800 web photos, none of which the rule was chosen on, 2026-12-25).
  Where the photos of a common tag are near copies of each other, as those of one burst are, the ones after them are worse than by the words alone.
  A `-shows:` leaves the tagged photos out as well and goes by the words alone for the rest, and a tag with more words around it is no tag.
- **Tags are suggested from the same vectors**, at most five a photo and none where nothing is sure, and asking for them writes nothing (`Library::suggested_tags`, user decisions 2026-12-25).
  The user's own tags come before words of a list, each with the surest first, and what the photo has already, whatever the case and as any part of a nested tag, is left out.
- **One of the user's own tags is suggested** where the photo's vector lies over a cosine of 0.90 from the mean of the tag's photos, which takes at least three beside the photo itself, and a nested tag counts for itself.
  In a mixed library at most one untagged photo in twenty is offered a wrong one, but where many lookalike species are tagged it is far more often.
- **The words are a list of violetear's own** (`index/words.tsv`), some 800 common things and species with their names in English and German, and a language it lacks gets the English ones.
  The bare English word makes the vector and is suggested over a cosine of 0.10, where three in four were right on 60 photos looked at, while the language only picks the name.
  A species is named only where it leads every other one by 0.02, since lookalikes lie close together, and so 2 % of the photos of listed species got a wrong name.
  Where a word ends one of the user's tags in either language, as "dog" does "Tiere/Hund", that tag takes its place.
  Gorilla and monkey are left out for good, since image models are known to put them on people.
- **The analysis pass makes the words' vectors once a model**, a few between its batches of photos, and keeps them in a table beside the photos'.
  A library with no photo left gets them too, the photos said to be left do not count them, and once all are there no pass loads the text part for them again.
  The first time after content search goes on that neither a photo nor a word is left, the pass says so (`Event::AllVectors`).
  The sums of the tags' photos are kept between calls until anything is written to the index or the store, as reading them for 300 tags on 10,000 of 50,000 photos takes about 170 ms (at a load of 25, 2026-12-25).
- **The phone makes its own vectors** while it charges, since nothing carries the desktop's over and the photos taken from the camera may never reach the desktop.
  Android keeps such work on the four small cores, where a Pixel 8 takes about 220 ms a photo beside decoding it, and the first search there takes about two seconds.
  The model's download is the one connection the phone opens beside those to the camera.
- **The phone's job runs a pass of its own** (`library::VectorPass`), which walks the library itself and needs none that is open, while one open beside it finds each new vector at its next search.
  Android's decoder makes the pixels, as it is faster than the core's and takes a tenth of the memory, so the core says which photo is owed a vector, the app lends its pixels, and the core makes the vector and keeps it.
  The core decodes a lone RAW and a TIFF itself, since Android may read neither and a photo it refuses is not tried again.
  The newest photos come first, as those are searched for soonest, and each vector is written at once, since Android may end the job at any moment.
  Its stop is heard at the next file of the walk and the next MiB of a file it hashes.
- **Libraries on a host or on Nextcloud** come after both, and their 256 px thumbnails would do for it, as they cost about a point of recall at most.
- **Import** (`import`) copies from a camera or a card into the library, planned first so the window can preview it and run it after.
  On a card the source is the mount's `DCIM`, and a camera is the folder gvfs mounts it at through gphoto2.
  A name template files each photo, and partners, the files of one folder that share a stem, get one name and one suffix while sidecars travel with their photo.
  Lightroom's goes along under the RAW's new stem, its `SidecarForExtension` left as it is.
  The source is scanned once, its EXIF read on a thread per core and its sidecars found, and each template is planned from that scan, which keeps every hash a plan takes beside the file's etag, so trying templates walks a camera only once and reads a file again only once it changed.
  A photo whose size and blake3 hash match a file in its destination folder, hidden ones left out, is skipped as a duplicate, and a destination another file holds, by its name or its sidecars', a RAW's `<stem>.xmp` among them, takes the first `-1`, `-2` … that frees every partner's.
  So does one whose stem another photo of the folder holds or the plan gives another copy, since the two would stack as partners.
  A photo the source holds twice, of one size, capture time and hash whatever its names, is copied once.
  A duplicate is skipped only along with every partner and where they lie together already, so a pair stays together, and one the library holds under another name is otherwise copied beside its partner.
  Only photos of one size and capture time are compared, their first 64 KiB before the whole, so the shots of a burst of uncompressed RAWs, alike in size and second, are told apart without reading them whole.
  Each copy is a temp file in the destination folder, synced with the source's mtime and renamed in with `renameat2`'s `RENAME_NOREPLACE`, so nothing is ever written over.
  It goes a mebibyte at a time, each a `copy_file_range` that btrfs and XFS answer with a reflink, so a cancel stops a large copy at the next and takes its temp file away.
  A run copies four photos at once, since cameras and cards are bound by their I/O, and a move deletes a source only once it and its sidecars are copied.
  A move within one filesystem renames the photo and its sidecars instead, and puts back what moved if a sidecar cannot follow.
  A library whose root is gone, as on a drive since unplugged, is refused before anything is copied, since the copies would make its folders afresh under the mount point.
- **An import into a library elsewhere** goes by the same scan, template and names, planned from what the folders it files into hold there (`Scan::plan_elsewhere`), and its four photos at once are sent where they are copied here (`import::run_by`).
  No photo there is read whole, so one is a duplicate only where the file under its own name has its size and either its capture time and camera or its mtime to the second, which an import keeps.
  The index there tells the capture time, and the EXIF of a photo the walk has not read yet is read for the plan, over WebDAV only where a photo of the source has its size.
  Any other is copied, even one the library holds under another name, since a double is better than a lost photo.
  A file there stands for one photo of the source and its twins, so of two shots of one second and size under a template without `{name}` the one that never arrived is still sent.
  The fraction of its second also tells a shot from another of its burst that arrived and has left the card since, while two shots of a camera that writes none stay alike.
  Nothing is ever moved off the source, so a link can cost a card nothing.
  Two hundred photos of 24 MB took 31 and 33 s to `violetear-cli serve` on a pipe and 36 and 16 s to the WebDAV test server, where `cp` took 25 and 19 s, and this side of it held 24 MB of memory at most (AMCOMP at a load of 20 to 46, 2026-12-27).
  The host's server took up to 490 MB beside it for the thumbnails and the analysis of the 24 MP photos, as it does where `cp` puts them there.
- **Name templates** are text with tokens in braces, `{name}`, `{ext}`, `{year}`, `{month}`, `{day}`, `{hour}`, `{minute}`, `{second}`, `{camera}` and `{seq}` or `{seq:N}`, as in `{year}/{year}-{month}-{day}/{camera}_{seq:4}`.
  A template names a file up to its extension, which every file keeps, so a RAW+JPEG pair stays a pair and its sidecars keep finding it.
  The capture time comes from EXIF or a video's boxes, or else the mtime, read once for a group, its rendered file's first, so a RAW takes its JPEG's, and `{seq}` counts the batch in capture order, or a tethered session's shots from the first free number.
  An unknown token is refused, and so is a name with an empty part or one starting with a dot, which covers an empty, absolute or `..` path.
- **Batch rename** (`rename`) names the selected photos in their folders by a template without `/`, each with its partners and every sidecar, Lightroom's under the RAW's new stem.
  Its plan lists each conflict before anything moves, a stem photos of two stems would share or a name held by a file that stays, its sidecars' names included, a stem a photo that stays holds, which would stack the two, and a `<stem>.xmp` two RAWs would share.
  A run parks a file under a hidden temp name only where it moves onto a name a moving file leaves, and moves the rest straight to their new names, so a swap or a cycle lands, while a failure on the way puts everything back.
  Case is ignored in that test, since FAT and exFAT take a name in another case for the same file.
  Its journal, `.violetear-rename-<pid>-<n>.journal` in the library's root or in the folder of a window with no library, lists each move with its file's etag and lies there from before the first move until the last has landed or been put back (user decision 2026-12-15).
  The next open plays back a journal whose process has gone, told by its pid and that process's start, and puts every file back where it was before the run, sidecars included, a parked one known by its name and one under its new name by its etag, before the walk lists them.
  A window with no library plays back the one in its folder in the same way, and a library also plays back those its first walk comes across in the folders below its root, each of which it then walks again.
  The journal names the machine, its boot and the pid namespace the run had, since only there does `/proc` know its pid (user decision 2026-12-17).
  The ids of the machine and of its boot stand there as blake3 hashes keyed for violetear, since a journal may lie on a server and machine-id(5) has the machine's id kept from any network, so a journal with an older violetear's plain ids counts as another machine's.
  A journal of an earlier boot of this machine is played back at once, while one this `/proc` cannot see, another machine's or one from beside a Flatpak's sandbox, waits until its ctime is a day old, as a walk's leftover temp file does, and a journal from before the machine was kept counts as this machine's.
  A photo whose old name, or that of one of its sidecars, was taken since waits under its new one with its partners, those the run had yet to move too, and all their sidecars, one a rating made meanwhile included, and the photo of that name under its own new one in turn, until a later open finds the old names free, and the log says which file waits for which name.
  In a swap or a cycle a taken name leaves one name less than there are files, so one of those parked stays hidden until then.
  A photo of which one file does not move, as one a server holds locked, stays where that file is with its partners, and the others are planned around them.
  A journal that leads out of the library is never played.
  A journal whose every file lies under its new name belongs to a run that has finished, so it goes and nothing moves.
  A journal that a run of a process still going left behind, since a file could not go back or its link broke off, is played back at the next open in that process too.
  It returns the reverse plan, so an Undo is one more run.
  The plan, the run and the journal reach the files through `rename::Files`, which the disk and a WebDAV server each answer, so both go by the same rules (Nextcloud).
  Neither an import nor a rename tells the index, since the watcher sees their files land.
  A sidecar write (`set_meta`, `edit_meta`) therefore looks for its photo on the disk, so a culling key just after a rename lands before the watcher's news, and a photo gone from the disk never gets a sidecar.
- **Edits are held in memory** with undo until they are saved to a new folder or written over the original on request.
  No slider values are recorded anywhere, so a saved photo does not reopen with its sliders, and overwriting a lossy format re-encodes it.
  A saved edit carries the original's EXIF, its colour profile and its sidecar along, so ratings and tags survive a Save As or an overwrite.
  A preset is a saved set of adjustments in the config, and batch editing applies one to a selection and writes the results to a folder.
- **The engine** (`develop`) is violetear's own CPU pipeline in the core, linear Rec.2020 in f32, in a fixed order of stages with one display transform at the end, as darktable's scene-referred model has it.
  The colour stages work pixel by pixel in bands on rayon, the detail stages filter whole planes, and the result reaches GTK as a `GdkMemoryTexture`.
  A GPU path waits until the CPU one is measured too slow, and the CPU path then stays as its reference.
- **The stages** run as lens, retouch, denoise, scene, tone, color, curve, sharpen, display and geometry.
  Scene is white balance and exposure in one matrix, a von Kries adaptation in Bradford's cone space times 2^EV.
  Tone is one gain on luminance, darktable's tone equalizer in four bands for blacks, shadows, highlights and whites followed by a sine S-curve on CIE L* for contrast.
  Color takes vibrance, saturation and the eight bands of the HSL mixer in one round trip through OkLCh.
  Curve holds the master curve and the red, green and blue ones, monotone cubic splines on the sRGB-encoded axis the histogram shows.
  Display rolls the highlights off with a shoulder on the largest channel, which keeps their hue.
  Color's cube roots and hue come from fast approximations, fdlibm's guess refined by Halley's method and Hastings' arctangent, and the mixer is blended once into a table of half-degree hue steps.
  Its matrices are scaled so that Rec.2020's white has no colour at all in Oklab, and a pixel whose channels end within a rounding of each other is written as one value, so a photo without colour comes out with red, green and blue equal in every pixel.
  Each band of a pixel stage works with its own copy of the stage's closure, since with a shared one the compiler reads its tables again after every pixel's write, which made the colour stage three times as slow.
- **Lens correction** comes first and looks the photo's profile up in LensFun's database by the camera and lens its EXIF names, through the `lensfun` crate, a pure-Rust port (LGPL-3.0) that bundles the database (CC-BY-SA 3.0) into the binary.
  A compact or a phone that names no lens, or one LensFun does not know, gets the one LensFun holds on the mount of its body alone, which darktable does too, while a phone's other cameras, which share its name, get none, as their focal length differs.
  Where that mount holds a converter, a macro distance or another profile of the lens beside it, as for 75 cameras, it is the one LensFun labels as the fixed lens, the camera's own by itself, where darktable takes the shortest name.
  The Sony F707, F717, S75 and S85 get none, as all four call themselves Cybershot and lie on two mounts (2026-12-26).
  A profile whose name says it was measured on CHDK's DNGs corrects a RAW alone, which 17 cameras have, and the 11 of them that have no other get none for a JPEG.
  The only lens LensFun holds for the Galaxy S7 edge and the Note 8 is one to clip on, which its name alone tells, as photos through it have the phone's own focal length, so they get none.
  LensFun refuses a lens calibrated on a sensor more than 4 % smaller than the camera's, which leaves the IXUS 95 IS, the CX7525 and the D-Lux 3 without theirs, as in darktable.
  A focal length beyond the profile's calibrated ones takes the nearest of them.
  Each output pixel finds its source through the distortion model for green and the TCA model from there for red and blue, takes the vignetting gain of that point and is sampled with Catmull-Rom bicubic interpolation.
  A photo without any colour is left out of the TCA correction, as darktable leaves a monochrome one, since moving its red and blue would only make fringes, and a part of a photo goes by the whole photo there.
  The vignetting is corrected for the distance to the subject that the EXIF states, held to the ones the lens was calibrated at, and for 1000 m where it states none or LensFun finds no calibration near it.
  That distance comes with the photo's decode, from the EXIF it holds already, so the index holds none and a library elsewhere is not asked for the file again.
  A photo with transparency has its colours weighted by their alpha there, the premultiplied alpha of Porter and Duff, so what a pixel that shows nothing holds never fringes its neighbours, and an opaque photo is spared it.
  The source points are worked out on a grid of 8 pixels and interpolated in between, and the photo is scaled about its centre until its border lands inside the source, the best fit darktable's auto scale finds.
  No lens of the database states a centre or a rotation of its own, so the photo's centre stands for the lens's, and a test fails once one states a centre.
  Without a profile, or without a focal length for a zoom, the stage does nothing, while a manual vignetting amount in EV at the corners needs no profile.
  The database loads on the first lookup in about 40 ms, which a save causes only with lens correction on.
  The window reads it on a thread of its own once a library is open, so the editor's first render, which looks the profile up to say whether the photo has one, no longer waits the 120 ms it took on AMCOMP under load (2026-12-17).
- **Retouch** works right after lens correction and before any colour, so its spots stay on the content whatever the geometry does.
  They lie on the photo as it was shot, and the engine and the loupe's discs take each to where lens correction puts its content (`lens::placed`), so turning the correction or one of its switches on or off leaves every spot on what it was placed on.
  Retouching before lens correction would need no such step, but every move of a spot would then run the lens stage again.
  A clone copies its source disc, and a heal is the Poisson blending of Pérez, Gangnet and Blake that darktable and GIMP heal with, the source plus the smoothest light that takes it to the photo all around the disc's rim, so it meets a gradient or a horizon without a seam.
  darktable solves for that light step by step, while on a disc Poisson's integral gives it at once, so a heal is a weighted mean over 128 arcs of the rim and needs no solver.
  The largest spot the loupe draws, a quarter of the short edge, takes 21 ms on a 2048 px preview and 175 ms on 24 MP on AMCOMP at a load of 20 (2026-12-27).
  A source whose light changes in another way, such as one from another height of a sunset, still leaves a soft tint, as with any Poisson blending.
  Red-eye pulls the red of a pixel towards the mean of its green and blue where red dominates, after GEGL's red-eye removal, and every disc fades out over one feather.
- **Noise reduction** follows retouching in the scene's light and works in Oklab, whose lightness spaces the tones evenly enough for one noise level to fit shadows and highlights alike.
  Luminance noise is smoothed by the guided filter of He, Sun and Tang on lightness by itself, the simplest edge-preserving filter whose cost does not grow with its radius.
  Colour noise is smoothed on a and b by the edge-avoiding à trous wavelet that darktable's denoise (profiled) runs too, over scales twice as far apart each, where a neighbour counts the less the further its colour or its lightness lies from the pixel's.
  The difference that still counts shrinks from scale to scale as the noise does, so two tones of skin 0.06 apart in a keep their edge under noise that spreads each pixel by 0.04.
  What a coarse scale takes away beyond the noise it can hold comes back, since the blur alone draws a soft fade out into flat steps.
  At the radii of a 24 MP photo that step still has over 90 % of its height four pixels from the edge, where the guided filter before it kept a quarter of it under half that noise.
  Flat patches of two photos at ISO 6400 keep 5 to 7 % of their colour noise, where they kept 15 to 43 % before.
  A dark patch of a third, from a one-inch sensor, keeps 14 to 35 % with its own colours among them, where it kept 46 to 56 %, and a few coloured specks stay there.
  It takes as long as that filter did, both kinds of noise together 92 ms on a 2048 px preview on AMCOMP at a load of 20 (2026-12-27).
  The thresholds are fixed and never measured on the photo, as darktable and RawTherapee measure theirs, since a part at 100 % would then come out unlike the whole photo.
- **Sharpening** comes after the curves and before the display transform, darktable's unsharp mask on lightness with a threshold, and clarity adds or takes away the detail a guided filter leaves over a large box, which keeps it free of halos.
  Both reach a pixel as a gain on R, G and B, which keeps its hue and saturation.
- **Geometry** comes last, because every stage before it is pointwise or reads only pixels close by, so moving the crop or the straighten re-runs it alone.
  Quarter turns, flips and crops copy whole pixels, while straighten and perspective are one homography about the centre, a rotation followed by a keystone, sampled with Catmull-Rom bicubic interpolation in linear light, weighted by alpha as the lens correction is.
  A straightened photo is cut to the largest rectangle about its centre, and a keystone keeps that rectangle's aspect, the photo's own where nothing is straightened, and moves it to where it fits largest inside the warped photo, as darktable's rotate and perspective module searches it.
  Each step away from the centre costs a little of the size, which gives up 3 % of the area at most up to 15° of straightening, so the crop moves steadily with a slider and never jumps from one side of the photo to the other.
  An explicit crop is cut at the frame's edges and shrinks about its centre until it fits inside the warped photo.
- **Every stage is the identity at its defaults** and is skipped there, so a photo looks exactly as it did the moment the editor opens.
  The roll-off's knee therefore sits at white by default, since a rendered photo already fits the display, and lens correction starts off.
- **A RAW starts at a baseline of its own** instead, since its development is scene-referred and its highlights pass white (user decision 2026-12-19).
  Its adjustments start at contrast 0.25 (`Params::baseline`), its development lies one EV over the sensor's scale and its display stage rolls its highlights off a full depth down, half under white, with the Roll-Off slider deepening the knee from there towards black.
  The EV and the roll-off lie outside the adjustments, so a RAW's baseline differs from a JPEG's identity in its contrast alone, and that baseline is no edit.
  `Params::rebased` carries an edit from one baseline to the other, the contrast moving by their difference.
- **Each stage's output is cached** by `Pipeline`, so a change re-runs only the stages from the first one whose adjustments changed.
  Where the spots alone changed, as one is dragged, the colour stages take only the rows that the retouching changed, up to the first stage that reads a pixel's neighbours.
  A small spot's move shows after 76 ms in place of 102 ms that way on a straightened 2048 px preview on AMCOMP at a load of 28 (2026-12-27).
  A save keeps no stage's output and runs the stages in place on the whole photo.
- **A part of the photo** renders through the same stages, as darktable's full-resolution preview does (`Pipeline::part`), each stage told where its pixels lie in the whole photo, so the lens's centre, the spots and the detail stages' radii are the whole photo's.
  It takes the lens profile that the preview's pipeline found, so lens correction turned on while zoomed corrects the part too.
  Whether the photo has no colour is found once, as it is decoded whole, since that reads every pixel of a grey one, which each new part of 24 MP spent about 13 ms on before.
  Its input is the part of the whole decode that the stages read, widened from the output's part back through the geometry, sharpening, noise reduction, the spots under it with their sources and the lens's distortion, and the part renders as the whole photo would, cut to it, which a test pins down.
  On a synthetic 24 MP photo a 1400 × 900 part at 100 % took 100 ms to cut and first render with the colour stages and 360 ms with lens correction and every detail stage on, and an exposure move 33 ms and 76 ms after, on AMCOMP at a load of 5 (2026-12-18).
- **Adjustments** (`Params`) are plain data with serde, each slider from −1 to 1 and exposure in EV, so a preset is their TOML, an older preset reads with defaults for what it lacks and a newer one's unknown key is passed over, since a config that did not parse would be moved aside whole.
  Every point in them is normalised, centres to the photo's width and height and radii to its short edge, so an edit made on the preview applies to the whole photo unchanged.
  The detail stages' radii are normalised too, so a preview resembles the export shrunk to its size.
  A preview cannot show detail at the scale of the whole photo's pixels, though, since shrinking has averaged most of their noise away and a radius under a preview pixel still blurs one, so it overstates noise reduction and understates sharpening, which a zoom to 100 % shows as the export has it.
  `geometry::to_source` and `geometry::from_source` carry a point between the output and the source, for the crop overlay and the spots, and `Geometry::turned` and `Geometry::mirrored` turn or mirror what the screen shows with the crop and keystone carried along.
  What a press takes of the crop and how a drag moves it lie in `develop::crop`, and a photo's edits with their undo in `develop::history`, since the loupe and the phone's editor share both.
  A preset in `config.toml` holds only what differs from the defaults, each value written as the f32 it is, so it reads as what it changes and a preset of the defaults is an empty table.
  The automatic fixes are pure functions of the pipeline's input, auto white balance turning the average colour grey.
  Auto exposure brightens half the way in EV from the median luminance to middle grey, by 1.5 EV at most and no further than takes the largest channel's 97th percentile to white, so a night stays dark and a backlit photo keeps its sky (user decision 2026-12-25).
  It darkens a quarter of the way and by 0.5 EV at most, so snow stays light (user decision 2026-12-25).
  White is where a rendered photo clips, and the 3 % left above it let a dim room with a few lamps still be brightened, where 1 % held it back and 5 % bleached a lit wall at night.
  Over 40 public photos of different light it moves between −0.45 and +1.50 EV, where the whole way went from −1.81 to +4.00.
  Over 45 public RAWs of twelve makers it moves between −0.29 and +1.45 EV, and it brightens none with more than 3 % of its pixels past white (2026-12-26).
- **Looks** are six built-in presets, Black & White, Warm, Cool, Vivid, Matte and Vintage, each a function that sets only its own colour and tone fields.
  Applying one therefore keeps the photo's lens correction, retouching, detail and geometry, and a second look sets its fields over the first's.
- **A save** (`export`) decodes the whole photo again, or develops a RAW whole, reads its lens from the EXIF when lens correction is on, renders it at the size its crop leaves and writes it through the safe save as an 8-bit 4:2:0 JPEG, a 16-bit PNG or a 16-bit TIFF.
  A TIFF is compressed by Deflate after a horizontal predictor, Photoshop's ZIP with prediction, which loses nothing and which every TIFF reader decodes.
  Its image directory lies before its strips, where the `tiff` crate writes it after them, so a library over WebDAV, which reads 1 MiB of a file, finds the EXIF of a TIFF larger than that.
  On the timing test's synthetic 24 MP photo Deflate's fastest level added about 0.2 s to a save for a tenth of the size, while its default added 1.7 s for another fifth off.
  A JPEG holds no alpha, so a transparent source lies over white in it, as on a page, blended in linear light.
  A size then shrinks it in linear light to a long edge, a short edge or a box, never enlarging it, with Lanczos3, the sharpest of the usual windowed sincs and darktable's default for an export, whose faint ring beside a hard edge is the price.
  A watermark is one line of text in a corner, its height and margin a share of the short edge, set in the bundled DejaVu Sans Bold through `ab_glyph` and blended in linear light, which adds 0.85 MB to a release binary, 0.71 MB of it the font.
  It takes the colour its preset names over a soft shadow, black under a light colour and white under a dark one, so it reads on light and dark photos alike.
  A character DejaVu Sans has no glyph for, as a CJK one or an emoji, is left out where it would show as a box.
  Its pixels are in the space of the original's profile and tagged with that profile as the original holds it, where it is one made to see photos in (`color::Space`), as Display P3, Adobe RGB, Rec.2020 and ProPhoto are, a display's of a matrix and one curve for all three channels.
  They are sRGB where the original names no space, is grey, CMYK or a RAW, or is in a linear or an HDR one, and in every save through an export preset.
  Either way they are converted exactly through moxcms, while a wide space's curve is applied once its colours are clipped, since moxcms's gamma makes a bright value of the negative one a colour outside the space has.
  An edited photo in a wide space shows on an sRGB screen as its edit did, at most 0.7 Delta E 2000 apart at the 99th percentile on real photos, and nothing is dithered, as one 8-bit step of a grey is under 0.5 in all of these spaces, ProPhoto among them (2026-12-26).
  The sRGB profile is moxcms's as libpng accepts it, its PCS illuminant exactly D50 and each tag on a multiple of four bytes, and dated 2026-12-19 where moxcms stamps the time of the save, so two saves of one edit are equal byte for byte.
  The original's EXIF and XMP go along, and a JPEG's or a TIFF's IPTC, wherever the format has a place for them, which a PNG has for no IPTC.
  The EXIF says what the file holds, its `ImageWidth`, `ImageLength`, `PixelXDimension`, `PixelYDimension` and `ColorSpace` set where it has them, the last to uncalibrated in any space but sRGB.
  Its IFD1 thumbnail goes, its bytes zeroed, since it shows the photo before its edits, crop and watermark.
  A JPEG or a PNG takes that EXIF changed in place, so a maker note keeps the offsets it holds.
  A TIFF takes its fields into directories of its own, its image's only those that describe the photo, as its camera, time and copyright, and leaves the maker note behind, whose offsets would find nothing there.
  The XMP goes along as the sidecar's copy does, and both leave behind what describes the photo as it was, its `tiff:Orientation`, size, colour space, profile name, thumbnail and pointer to the rest of a JPEG's packet.
  What promises the clip of a motion photo stays behind as well, on an overwrite too, since a save holds the still alone.
  Of a JPEG's Photoshop resources only the IPTC goes along, since another of them may hold a thumbnail.
  The source's sidecar is copied beside a new file and stays where it is on an overwrite, which takes its `tiff:Orientation` out whatever metadata goes along, since the pixels are upright now (user decision 2026-12-16).
  The copy leaves darktable's edit history behind, its `darktable:history…`, `mask…` and `iop_order…` properties and the `blendop…` and `multi_…` arrays of its first sidecars, since darktable would apply it again to the photo already rendered (user decision 2026-12-15).
  It keeps `darktable:auto_presets_applied`, because darktable reads a sidecar with its `xmp_version` but without that flag as a legacy edit, while one with the flag but no history gets darktable's defaults as a new photo does.
  Camera Raw's settings stay behind too, every `crs:` property Lightroom and Photoshop write, since Lightroom would apply them again as well (user decision 2026-12-16).
  An overwrite takes darktable's history and Camera Raw's settings out of the source's own sidecar too, since darktable or Lightroom would apply them again to the photo that now holds the edit, and keeps every other field there (user decision 2026-12-17).
  What goes along is all the metadata, all but the place, or the copyright alone.
  Leaving the place out takes the GPS directory out of the EXIF, its bytes zeroed so no reader finds them, and every `exif:GPS…` property out of the sidecar's copy, or out of the source's own sidecar when the photo is written over (user decision 2026-12-15).
  The place's names go with it, `photoshop:City`, `State` and `Country`, `Iptc4xmpCore:Location` and `CountryCode` and the IPTC Extension's `LocationCreated` and `LocationShown`, and so do the IPTC's content location, city, sublocation, state and country, while a tag or a caption naming a place stays.
  A JPEG's or a PNG's maker note goes too, its bytes zeroed, since some Panasonic cameras keep their city and landmark in it and violetear cannot take them out alone (user decision 2026-12-16).
  The copyright alone keeps the EXIF's `Copyright`, XMP holding only `dc:rights` and the IPTC's copyright notice.
  EXIF or IPTC that does not read is left out whole, and so is the photo's own XMP wherever the place or all but the copyright has to come out of it.
  Writing over the source with the copyright alone strips its own sidecar as leaving the place out does, so its ratings and tags stay (user decision 2026-12-15).
  A file that exists, or whose sidecar does, is written over only on request, each gated on the etag taken before the source was read.
  An overwrite that carries no sidecar takes away the one there, since it described the file replaced (user decision 2026-12-15).
  A new file or sidecar never lands on one made during the render either.
  The photo and its sidecar are both written and synced, and the sidecar checked, before the photo lands (`fs::Staged`), so a sidecar another tool changed during the render, or one a full disk refuses, stops the save with both files as they were.
  Only a change between the two renames is left, and a new photo whose sidecar cannot follow then is taken away again.
  A batch starts each file once the memory left holds its peak, 37 bytes a pixel, of a RAW its photosites, since its development holds the border its size leaves out and its save peaked at 32 bytes a pixel of them, the most a 24 MP save took as measured, one with transparency, every detail stage and a straighten, and one per core at most.
  That memory is the lower of what the host has available and what the limit of a cgroup around violetear leaves, a systemd scope's or a sandbox's, read as the batch starts (`export::available_memory`).
  Files start in their order, so a large photo waits its turn and those after it wait for it, and one larger than all there is runs alone.
  Eight photos of 1.6 MP and then four of 60 MP under a limit of 3 GB were all saved with a peak of 1.2 GB, where a cap by the first photo's size had the batch killed after the eight (2026-12-26).
  A photo of a library elsewhere is fetched into the cache only as its turn comes, one at a time (`export::export_each`), so no more of them are on their way than are being saved and the next.
  One that cannot be fetched fails alone, while a lost link or a refused login fails the rest at once with what it said.
  Twelve photos of 24 MP saved that way under a limit of 4 GB peaked at 1.9 GB over a pipe and at 2.0 GB over WebDAV (2026-12-27).
  Stopping it lets the files in flight finish, and the ones it never started say so.
  The phone asks `export::fits_memory` before each save, which refuses a photo by the same peak, since Android ends an app that takes more memory than there is.
  Each is named by a name template with the format's extension, `{name}` by default, and a name two sources share goes to the first.
  The template's tokens are import's, so `{seq}` counts the batch in capture order and its `/` makes folders under the destination.
  JPEGs are written by jpeg-encoder, which is based in part on the work of the Independent JPEG Group.
- **Geotagging** (`geotag`) places photos by the `trkpt`s of a GPX 1.0 or 1.1 track, read by their local name with their `time` and `ele`.
  A capture time names no zone, so it is read in the zone its `OffsetTimeOriginal` or a video names, else at the offset a zone the user gives had at that time, less how far the camera's clock ran ahead.
  Between two points at most the largest gap apart the place is interpolated linearly, as darktable does, and across the antimeridian where that way is the shorter, while across a longer gap, where the logger paused or lost its signal, the nearest point stands if it lies within the largest gap.
  The largest gap is twice the track's usual spacing, the lower median of the spacings of its points, and never under five minutes (`geotag::gap`), so a logger sampling every ten minutes still places the photos between its points while a pause of more than one missed point leaves them.
  A plan comes first and writes nothing, and `Library::geotag` then writes each place through `edit_meta`, leaving a photo that has a place already unless asked, and goes on past a photo it cannot write, answering what it wrote and what failed.
  `Library::located` lists the photos with a place for a map, the sidecar's place before the EXIF's.
- **A print** (`print`) decodes the whole photo again, edits it as a save does and shrinks it in linear light to fit the page's printable area at the printer's resolution, or to cover it for a page it fills, never growing it, before it is converted exactly to 8-bit sRGB.
- **The map's world** is Natural Earth's land, water, country borders, urban areas, rivers and names of countries and cities, bundled as vector tiles in the core's `world.tiles` and drawn by libshumate's vector renderer in a style violetear writes for the theme in force, so a map never reaches the network (user decision 2026-12-15).
  The core holds them (`world`) for the phone's map too, which draws them itself, and the linker leaves them out of `violetear-cli` and the server, which show no map.
  OpenFreeMap's online vector tiles would have drawn coasts, lakes and towns down to the streets, at the cost of the network, a tile cache and OpenStreetMap's attribution.
  `make world` cuts the tiles for zoom 0 to 6 from Natural Earth's 50m and 10m data with `build-aux/world-tiles.py`, about 9 MB in the binary, and a closer zoom draws the zoom-6 tiles larger, so past a city's scale the map shows little but its markers and the towns' outlines.
  The urban areas and rivers come from the 10m data from zoom 4 (user decision 2026-12-17), about 4 of the 9 MB, while its roads and railroads would add 11 MB more and a deeper zoom only the same lines quantised finer, at about one and a half times the size for zoom 7 and two and a half for zoom 8.
  A city's name shows from the zoom Natural Earth gives it and so does a country's, except that a country smaller than 2,000 km² waits until zoom 7 (user decision 2026-12-15).
  In a light theme the land takes the view's colour and the water a shade darker, while a dark theme gives the view's colour to the water, and the borders and names take the theme's text colour, all drawn again as the theme or the system's light or dark changes.
  The towns are a quiet fill a little further from the water's colour than the land, under the water, the borders and the names, and the rivers are thin lines of the water's colour.
  The renderer is told its tiles are 256 pixels, a raster tile's size the clusters and zoom levels are reckoned in, where its own is 512.
  As it reads the style it makes `~/.cache/shumate` with an empty tile database for the downloader it builds from the style's address, which violetear's data source then replaces, and libshumate offers no way around that.
  It draws on threads of its own that nothing waits for as the app quits, and one that still draws while the process cleans up crashes it, so violetear ends its process at once after the app has shut down.
  libshumate 1.6 can leave the tiles of a jump unasked until the view moves again (fixed in 1.7.1), so a fit or Show on Map tells the view it changed once more a quarter of a second later.
  Natural Earth is in the public domain and asks for no credit, and the map's corner and the About dialog say "Made with Natural Earth" all the same.
  The drills draw the same world, and the map drill fails unless the fitted view's tiles are asked of the bundled source, which answers at once, so libshumate 1.7's `map-loaded` may come before the drill could hear it.
- **Decoding** reads JPEG, PNG, TIFF, WebP and the first frame of a GIF through `image` in the core and HEIF, AVIF and JPEG XL through decoders of their own (below), with no system C library, so the remote `violetear-cli` decodes the same way.
  Each photo is turned upright by its EXIF orientation and converted by `moxcms` from its embedded ICC profile, or from sRGB without one, into linear Rec.2020 f32 that keeps values outside 0–1.
  A JPEG without a profile whose EXIF names Adobe RGB, by the `R03` of DCF's option files in its InteroperabilityIndex, is read in that space and saved with its profile, while an uncalibrated ColorSpace without an index names none and stays sRGB, as in darktable.
  A save of it in sRGB names sRGB's index `R98` beside the ColorSpace it sets to sRGB.
  The colour of a matrix profile is the sum of what its three channels add, so an 8-bit photo converts through a table of what each level adds, in about 6 ns a pixel where moxcms's exact way takes 58 to 92 on AMCOMP at a load of 32 (2026-12-27), and one whose profile holds a table of colours goes that way still.
  A PNG's colour space comes from its cICP, iCCP, sRGB or gAMA with cHRM, in the order the PNG specification ranks them.
  A grey photo converts through its grey profile, and a CMYK JPEG or TIFF through its CMYK profile into 16-bit Rec.2020, its ink read past `image`, which turns CMYK into RGB by a formula of its own.
  An sRGB profile whose curve is stored as samples, as older embedded ones are, converts as moxcms's parametric sRGB, since moxcms would take samples through tables over 1 % off in the shadows.
  A curve that is one gamma alone converts as a formula, since moxcms's power for it takes 0 to −1.7e8 under ProPhoto's 1.8.
  A decoder may allocate up to 4 GiB, a 16-bit RGBA photo of 536 MP, where `image`'s default 512 MiB refused a 16-bit RGB TIFF from 90 MP up.
  The profile, the EXIF and the IPTC come back beside the pixels, the EXIF's orientation reset to upright, so a save can carry them along, and a TIFF's EXIF and IPTC are read from its own directories, as `image` hands out neither.
  A screen preview is shrunk in the file's own colours before the conversion, as a thumbnail is, so a 24 MP JPEG's preview at 2048 px took 0.6 s and 113 MB at its peak where shrinking after the conversion took 1.2 s and 560 MB, on AMCOMP at a load of 11 (2026-12-19).
  The JPEG decoder took 0.54 s of it, and zune-jpeg offers no decode scaled in the DCT.
  A video is refused, while a RAW is developed.
- **HEIF, AVIF and JPEG XL** are read and not written (user decision 2026-12-27), the first two by `heifer` (`heif`) and the third by the libjxl project's own `jxl` (`jxl`), both in Rust.
  These decoders are young and a photo may come from anywhere, so each is pinned to one version, holds the numbers a file claims against the 4 GiB before it allocates, and ends a damaged file as an unreadable photo even where it panics.
  HEVC, which a HEIF is mostly coded in, sits behind the cargo feature `hevc`, on by default and in every package made here, so a distribution that keeps HEVC out builds without it, and a HEIC then shows no picture but a thumbnail GNOME made while an AVIF is still read.
  The file turns its picture itself, by the `irot` and `imir` of a HEIF or an AVIF and by a field of the JPEG XL, so the Orientation in its EXIF counts for nothing, as the formats ask of a reader.
  The size of a HEIF or an AVIF is the `ispe` of its primary picture cropped by its `clap` and turned by its `irot` in the order it names them.
  Its colours are those of its ICC profile, else of its code points (`nclx`), else of the first tile of a grid that names none itself, and else sRGB, and more than 8 bits a sample reach the pipeline in 16.
  A Sony's HEIF calls its samples limited in range in its container and full in its HEVC, and they are full, as the JPEG preview beside them shows, where the container's word stretches the contrast by a sixth.
  A file is therefore read as full in range where its EXIF names Sony and every HEVC stream in it says full, and any other file as its container says.
  A JPEG XL comes in the whole numbers it was made of, and as floats where it is stored in the format's own colours beside a profile the decoder cannot convert into, since whole numbers would cut those colours off at sRGB.
  On eight cores of AMCOMP at a load of 28 to 38 (2026-12-27) a 33 MP HEIC, AVIF or JPEG XL was ready for the loupe at 2560 pixels in 0.6 to 1.1 s and one of 10 bits in 1.4 to 1.8 s, where the JPEG took 0.5 s.
  The decoders add 7 MB to the app and to `violetear-cli`, 2 MB to the packed server and 4 MB to the phone's app for arm64 (2026-12-27).
- **HDR**, as PQ or HLG named by code points, goes through curves of violetear's own (`color::Hdr`) that put diffuse white, 203 cd/m² by ITU-R BT.2408, at one and what is brighter above it, as a RAW's highlights lie, a PNG's cICP too.
  HLG goes through the gamma of the 1000 cd/m² display it is graded on, on the luminance, which keeps its hues.
  What lies above white clips on the screen as in any photo until Roll-Off brings it back, and a save is in sRGB, since 8 bits hold no space like it.
- **A RAW's embedded picture** (`raw`) is its thumbnail and stands in for its development in the loupe, the full-size one where it holds one, else its preview, else its thumbnail, turned by the RAW's own orientation and read through `rawler` (pure Rust, LGPL-2.1, user decision 2026-12-17), which develops it too.
  rawler reads the previews of ARW, SR2, CR2, CR3, DNG, NEF, NRW, PEF, RAF, RW2 and Hasselblad's 3FR and of no other format yet.
  rawler hands out neither the profile nor the EXIF of that picture, so violetear reads it as Adobe RGB where the RAW says its camera was set to that, by the ColorSpace of an ARW, CR2, CR3 or RAF, the maker note of a NEF, NRW or PEF, the PreviewColorSpace of a DNG or the EXIF of an RW2's own JPEG, and as sRGB elsewhere.
  An uncalibrated ColorSpace counts there, unlike in a JPEG, since of these cameras only a Canon has a third space, HDR PQ, whose picture rawler does not read, and a CR2 names sRGB's index beside it.
  A RAW that holds none it reads, as an ORF, or one too small for the size asked for (Thumbnails) is developed in its picture's place (`thumb::pixels`), at half its size for its thumbnail, the loupe, compare, survey and the analysis pass, and whole for a zoom in compare.
  A RAW whose camera rawler does not know, a Sigma X3F and the SRF of a Sony F828 neither hold a picture it reads nor develop, so they keep the broken-image sign.
  Such a thumbnail took 0.6 s and up to 270 MB for an ORF of up to 20 MP, and 2.7 s and up to 1 GB for a high-resolution shot of 50 to 80 MP, measured over 86 samples from raw.pixls.us on AMCOMP at a load of 17 (2026-12-26), while a RAW that holds a picture costs what it did.
  The developments that run at once take a quarter of the available memory at most, each counted at 18 bytes for every byte of its RAW, the most measured of any but the smallest, so in a grid of them the others wait their turn (`thumb::in_turn`).
  The `.desktop` file names a RAW format only where every sample of it shows, so it names DCR, KDC and ORF, but not CRW, MRW, SRF, X3F or the `.raw` of several makers.
  Its capture time, camera, lens, exposure, place and orientation come through rawler too where `kamadak-exif` reads none, as of a CR3, RAF, ORF or RW2, while the camera goes by the name the file itself holds, `Canon EOS R6` where rawler cleans it to `EOS R6`, so a RAW alone goes with the bursts, the stacks and the `{camera}` of its JPEG.
  rawler reads nothing but the camera of a CRW, so its capture time, orientation, exposure and focal length come from the records of its CIFF heap (`raw::ciff`), which ends in its directory, so a CRW is read whole at once.
  Its size is the one it develops into, which a DNG's header, a CR2's EXIF and a CR3's own box state, and square pixels are what it counts where the photosites are not square.
  For the others rawler works it out without a photosite read, from the bytes it reads the EXIF from where those suffice, else from the file's first and last half megabyte with zeros between them, or from its first 8 MiB and its last megabyte.
  A camera rawler does not know leaves the size its header gives the sensor, and one that gives none leaves no size.
  The EXIF of a TIFF and of a RAW built like one is read from its directories wherever they lie, about a quarter of a megabyte of a CR2 or a DNG, where it took the first megabyte or the whole file before.
  rawler maps a file with `MAP_POPULATE`, which reads all of it, so violetear hands it the file's first 8 MiB and the whole file only where those fail, while a head padded with zeros would decode a preview cut short as if it were whole.
  Part of a CR3's metadata lies at its end, where rawler finds the focal length and aperture that tell lenses of one number apart, so its EXIF comes from its first 64 KiB where those name one lens that both fit, and from the whole file elsewhere.
  Of 29 samples from raw.pixls.us 23 read from the head, in under 3 ms in place of 7 to 28, and all 29 read as the whole file does.
- **A RAW is developed** (`raw::develop`) through rawler into linear Rec.2020, at half its size for a screen's preview and whole for a part at 100 %, a save, an export and a print.
  Its photosites are scaled from the black to the white level and multiplied by the camera's white balance as shot, the gains divided by the least so the sensor's white stays at one.
  The photosites of a Nikon D1X are twice as tall as wide and those of a Kodak DC120 half again as wide as tall, so their development is resized to the size rawler gives their camera's pictures, 3009 × 1962 for the 4012 × 1308 of a D1X.
  A DNG from before version 1.1 stores 16 bits behind a difference of 16 in its lossless JPEG, which the JPEG standard leaves out and rawler misreads, so violetear reads such tiles itself (`raw::tiles`), as a YI 4K and a YIAC 3 write them.
  A blown photosite is then rebuilt from the other colours about it and the tint of what lies around the blown spot (`raw::highlights`), darktable's inpaint opposed (GPL-3.0-or-later) ported with its copyright lines, so a cloud shows its structure again and a lamp keeps its colour.
  Where all three colours near the sensor's white violetear takes them to one white, since its roll-off keeps a hue that darktable's tone mapping bleaches.
  Blown starts at 98.7 % of white as in darktable, so a sensor that saturates a little below the level its file names is caught too, and a photo with nothing blown passes the step unchanged.
  Where all three colours of a mosaic stop at one value further down, from three quarters of that level on and each with more than 100 photosites on it, violetear takes that value for white, as a Huawei P10's DNG stops at 959 of 1023 and a YIAC 3's at 95 % of its level, which left their blown skies pink.
  The step took 0.1 s more of a 24 MP ARW with 1 % of it blown at half size and nothing measurable of a 33 MP one with nothing blown, on AMCOMP at a load of 26 to 33 (2026-12-26).
  rawler reads the white balance of a Kodak DCR only where Kodak's software wrote one and a KDC's from a place not every camera keeps it in, so there violetear takes the levels the camera notes for the preset it was set to, as dcraw does.
  The mosaic of a KDC or an ORF is the one its EXIF names, since rawler has that of a Z981, an E-10 and Olympus's high-resolution shots wrong.
  The black level of an ORF of fewer than 12 bits is the one its maker note states, since rawler has too low a one for an E-10, which came out hazy, and for an E-20.
  A RAW that names no white balance at all, as a CHDK dump of a PowerShot's sensor, is balanced for daylight by the camera's colour matrix, which dcraw does too, since without any it came out green.
  A demosaic then fills in the colours each photosite lacks, RCD ported from darktable whole, where rawler's PPG left false colour along fine branches, and the mean of each colour of a 2 × 2 block at half size.
  An X-Trans sensor takes rawler's Markesteijn whole and the mean of a 3 × 3 block at a third, which took a 40 MP preview from 6.8 s to 1.4 s.
  The camera's D65 colour matrix, or another illuminant's adapted to D65 by Bradford, takes the colours through XYZ into Rec.2020 as dcraw builds it, so white stays white, and the development lies one EV up (user decision 2026-12-19) with nothing clipped or toned.
  The white balance sliders therefore start at the camera's, and a save carries the RAW's EXIF, written anew by rawler with the photo upright, and its sidecar, Lightroom's where it has none of its own.
  A linear DNG, as a phone's ProRAW or Lightroom's denoised one, and the small RAWs of Nikon and Sony hold all three colours of a pixel and need no demosaic, a lossy DNG's curve is undone first, and a monochrome sensor develops into greys.
  A 4-colour sensor, Fuji's 45° SuperCCD, Canon's sRAW, a Sigma's linear DNG and one whose lossless JPEG restarts, as a Galaxy S22 Ultra's, are not developed and keep their embedded picture.
  On AMCOMP at a load of 35 (2026-12-19) the first edit preview of a 24 MP ARW took 0.6 s and of a 33 MP a7C II's 0.7 s, a part at 100 % 1.1 and 1.3 s and a JPEG save 2.1 and 2.6 s, where the embedded picture had shown in 0.2 s at 1616 pixels and nothing sharper.
- **Display output** goes back from linear Rec.2020 to sRGB, in 8 bits through moxcms's fast tables for the screen and exactly in 8 or 16 bits for a save, which may keep a wider space.
  A colour outside the space is first mixed with grey until its least channel reaches 0 (`color::into_gamut`), so it keeps the hue of its chromaticity, and its luminance rises half as far as white light filling that channel would raise it, as in darktable's filmic.
  A channel up to a thousandth of the largest under 0 counts as inside, since other makers' sRGB profiles put its pure colours up to 0.0004 out, and a photo in one that nobody edited keeps its values.
  A clip turned a saturated orange to red, and on 16 CC0 RAWs, as developed and at +50 Saturation, the mix lay nearer the colour by the median Delta E 2000 in 25 of the 26 renders with colours outside sRGB and turned their hue less in all, while hardly changing a photo nobody edited (2026-12-26).
  OkLCh's chroma reduction speckled deep blues and costs several times as much, and a mix that kept the luminance turned them black.
  On a 2048 px preview it takes 13 to 26 ms of processor time over all threads, and 50 where half the colours lie outside, which the conversion's rounding, a library call before, gave back, so the conversion took 12 to 15 ms where it had taken 14 to 15, on AMCOMP at a load of 11 (2026-12-26).
- **Thumbnails** live in the freedesktop thumbnail cache (`~/.cache/thumbnails`) that GNOME Files and Loupe share, named by the MD5 of the photo's URI escaped as GLib escapes it.
  A thumbnail is valid while its `Thumb::URI` and `Thumb::MTime` match the photo, and its `Thumb::Size` too where it has one, so one another app made is used as it is.
  A new one is written to a temp file renamed into place, at the spec's smallest size that holds the requested edge, in sRGB.
  A photo in sRGB and a grey one go there through moxcms's fast 8-bit path, and a colour photo in any other space through linear light, so that its thumbnail shows what the loupe does where that path would clip a colour outside sRGB.
  A 24 MP JPEG in Display P3 or Adobe RGB takes 6 % longer for it at 1024 px, 0.47 s in place of 0.44 on one thread, and 1 % at 256 px, on AMCOMP at a load of 32 to 39 (2026-12-27).
  A batch makes one file per core on threads of its own, apart from the global pool the engine renders on, so a slider's render never waits behind a batch.
  Where a quarter of the available memory holds fewer whole photos of 100 MB than there are cores, it makes only that many at once, which a phone needs and a desktop rarely meets.
  A HEIF's or an AVIF's is made from the largest preview filed in it where that fills the size, which took 0.16 s for a 26 MP Sony's, while the whole photo takes 2 to 4 s on the one thread a thumbnail has, where a 33 MP JPEG takes 0.5 s (AMCOMP, load 28, 2026-12-27).
  A JPEG's is made from the preview its camera filed after it (MPF) where that is of the photo's shape and no smaller than the size, resized to the very width and height the photo itself would have, which took 0.03 to 0.11 s for a 33 MP one in place of 0.76 to 1.24 s (AMCOMP, load 38, 2026-12-30).
  The analysis pass measures the photo itself all the same, as how sharp that is goes by its own pixels.
  Made of the whole photo it takes up to 13 bytes a pixel, a JPEG XL the most, so like the RAWs' developments those wait their turn (`thumb::in_turn`).
  A RAW's is made from its embedded picture, or from its development where it holds none or one that only fills a smaller of the spec's sizes, as the 128 × 96 one of a CHDK dump does, unless the development fails or comes out smaller still.
  Of 186 CC0 RAWs that develops 13 for the size of 256 px, 25 for 512 and 30 for 1024, in 6 to 740 ms each, and none whose picture is 640 px or longer (2026-12-26).
  For a RAW or a video a larger one the cache holds stands in, the nearest first, while a smaller one stands in for a video alone, in the grid until one is made at the size its cells ask for.
  A RAW the cache holds a smaller one of gets its own at the size asked for, with the smaller one told first so a cell shows it meanwhile, and keeps the smaller one where the RAW holds no larger picture and does not develop.
  One that holds no picture is therefore developed again as a zoom of the grid reaches the next size.
  A video's is its first frame, or the one a third in where the first is plain, as of a clip that fades in, and plain is a frame whose colours each vary no more than GNOME's video thumbnailer calls boring (`thumb::plain`).
  The app draws it from a muted `GtkMediaFile` that is never shown, through GTK's own GStreamer, and hands it to the core to write (`thumb::store`), since the core links no GStreamer and the system's thumbnailers would need bubblewrap.
  Every view that shows a video's thumbnail has it made by that one path (`grid/frames.rs`), one video at a time whichever view or window asks, so the duplicates, the quality view, compare, survey, the map and the camera's shots show one the grid never made.
  A photo or video no thumbnail could be made of is noted in the cache's `fail/violetear-<version>/` as the spec has it, an empty PNG with its URI and mtime, so it is not tried again until it changes, while one whose file did not open is tried again.
  The name ends in a count that goes up with a decoder that reads more files, so those noted before are tried once more (`thumb::FAILED`).
- **Terminal shells are held** by `violetear-cli hold`, accent's holder, one process a user and machine that owns each shell's pty and a `vt100` model of its screen, and a tab reaches its shell through `violetear-cli attach <id>` in its own pty, as dtach does.
  The holder starts on demand, leaves after its last shell, and keeps its socket and lock in `/tmp/violetear-<uid>/` whatever `TMPDIR` says, so every app of the user reaches the same shells.
  `VIOLETEAR_HOLD_DIR` names another folder, which `headless.sh` sets, so a headless run never reaches the user's shells.
  An attach sends the shell's id, folder, owner and environment, and the holder starts the shell where it holds none of that id and otherwise replays its history, screen, title, the folder it last reported (OSC 7) and reporting modes, handing the shell to the newest terminal.
  A library's shells name its root as their owner, which `violetear-cli held` lists, and the window writes each down in `terminals/<id>` under the state directory with the folder it last reported, so a shell the holder lost starts again there.
  The window keeps that file locked while it lists the shell, so a second violetear process leaves the shell to it, and the kernel lets go of the lock with a process that died.
  The holder tells an attach each folder the shell reports, so where it dies under a tab the attach starts another, with a fresh shell in the last of them.
  At startup the shells written down for a library no longer among the recent ones are ended where no terminal shows them and forgotten, while a shell this state directory did not write down is left alone, and so is every shell while the config does not parse or lists no recent library.
- **Drills** are `VIOLETEAR_BENCH_*` environment variables in a build with the gtk crate's `bench` feature, which a shipped build leaves out.
  They run headless under Xvfb on a private session bus with scratch XDG directories (`build-aux/headless.sh`), on a generated library only (`make library`).
  Those directories go once the last process of the launch has ended, or after ten seconds, since a server still at work would make them anew.
  A drill sends its keys and clicks through the X server once the app has drawn what came before, and goes on once the window has handled them and drawn what they changed, so that a busy host slows it and does not fail it.
  A key held down leaves that wait no turn on a busy host, so it ends after five seconds at the latest.
  A wait of a drill's own is for the state it needs, and for a time only where the time is what it measures.
  What the app shows only for a moment is heard by its signal, as the wait after an input may outlast it.
  A drill that fails says why on a line of its own and what held each window's keyboard, and one that waits too long names the line of its source where it last began to wait.
  A web address the app opens there, as a Nextcloud sign-in does, is only noted in `$HEADLESS_DIR/opened`, since with no portal GIO would start the user's own browser on their profile.
  A drill that opens a terminal ends its holder with `fuser -k` on the holder's lock in `$VIOLETEAR_HOLD_DIR`.
- **Tethering** (`crates/camera`) talks to a Sony Alpha through violetear's own PTP in Rust over `nusb`, with libgphoto2's Sony code as the reference, ported with its copyright lines (user decisions 2026-12-17).
  A camera plugged in is heard of through nusb's hotplug watch, which waits for what udev announces, so the bus is never polled for one.
  A session claims the camera's still-image interface and takes it over as Sony's remote, through the connect phases with the extended device info at protocol 3.00 between them, or 2 where the camera speaks no newer one, and puts the computer's settings before the camera's dials.
  A shot is a half and a full press of the shutter, held until the camera's focus indication says it found focus or none, or for three seconds at most where libgphoto2 holds it for one, since in a dark room the a7C II found focus later than that.
  The indication reads 2 or 6 for focus and 3 for none, as Alpha-Fairy found it, a file the camera holds already counts as focus, and without focus the tab says so at once, since a camera that puts focus first fires nothing then.
  A press that fails halfway lets go of the shutter before it says why, as the camera would hold it pressed otherwise.
  A point of the live view goes to the camera as a touch, control `0xd2e4` with the point on a grid of 640 by 480 over the whole image, followed by a half press.
  On the a7C II (firmware 2.00, over Wi-Fi, 2026-12-23) the camera's AF frame stood at the point within 126 ms of the touch and the half press focused there in about 0.65 s, while its focus area stayed at Center, so the half press comes 150 ms after the touch.
  The point held past the focus there until control `0xd2e5`, pressed and let go, cancelled it.
  Property `0xd284` read 1 while the a7C II took a touch and `0xd285` while it had one to cancel, though the first read 0 for a moment after connecting and both did around a half press, so each is given a second and a point counts as held for a second after the camera last said so.
  The camera counts the files it holds in `ObjectInMemory`, and each is read from one handle in turn once the count says so, since libgphoto2 found a file read earlier crashes the firmware, while an event only wakes the poll.
  A shot fired on the camera's own shutter therefore comes the same way, and a file waits a second for a partner of its stem, so a RAW+JPEG pair lands as one shot, or lands alone as the session ends, since the camera let go of it as it was read.
  The live view is a JPEG the camera keeps at object `0xffffc002` behind a header whose first two numbers give its offset and length, read with its info first as libgphoto2 reads it.
  The next two numbers place the frame's metadata, whose second block of frames are the AF frames, each a centre and a size in the units the block names, as alpha2go reads them, and metadata that does not read only leaves them out.
  The a7C II gave its AF frame the same state before and after it focused there, so whether it has focus comes from the focus indication alone.
  A frame the camera has not ready yet is asked for again on the session's next turn, where libgphoto2 tries 50 times in a row, so Shoot never waits behind it, and no frame is asked for once a read of the settings said a file waits in the camera's memory.
  A frame the camera fails otherwise is asked for again a second later with a single toast, since libgphoto2 fails only that one call, and the stage drops the frame it showed meanwhile.
  Every poll reads all the camera's settings in one blob, which is how the strip learns of a dial turned on the camera or of choices another lens or mode brings.
  A setting goes to the camera in its own type through `SDIO_SetExtDevicePropValue`, the aperture in 32 bits as libgphoto2 sends it, which a body of protocol 3 takes as it is, while the stepping a body of protocol 2 needs is left out until violetear meets one.
  The crate stays out of `violetear-cli` and its musl server, as `crates/dav` does, and its tests and the drill drive a fake camera that replays the a7C II's recorded answers with a made-up serial.
  Its live view is a generated landscape behind the a7C II's recorded header and AF frames, refused when asked for sooner than 33 ms after the last frame, and a setting written shows only three reads of the settings later.
  Over Wi-Fi the FTP receiver and PTP/IP control are built side by side (user decision 2026-12-17), and the Android app shares the Rust core after accent's model (MOBILE_DESIGN.md).
- **The session's loop** (`crates/tether`) holds the camera on a thread the app gives it, takes its commands through a channel and tells its news through a callback, and it knows no widget, so the phone's app can run the same code.
  A live-view frame leaves it as the camera's JPEG with its AF frames, in a slot that holds one, and the desktop decodes it on the session's thread.
  It reads the camera's card beside all else, a step between two polls and only in a turn in which nothing was asked of it, so Shoot, a setting, a shot fired on the camera and the end of the session wait for one step at most.
  Nothing is asked of the card before the app asks for it, and each further page of the listing waits for the app too, unless an earlier session left a part of a fetch.
  A step is a page of the listing, a preview or 256 KiB of a file, which take 0.37 s at the 0.7 MB/s measured on the a7C II over Wi-Fi, and only a large preview takes longer.
  A preview is asked of a shot's RAW where it has one, which the camera answers in less than half the time a JPEG takes.
  Opening the card is a step of a few requests, and the two seconds a card has to become readable pass between the polls.
  The card and the live view take turns, and so do the previews and the file under way once nothing is left to list.
  No step is taken while the camera holds a shot in its memory, as no live-view frame is asked for then.
  The previews wanted are one list the app replaces, as a live-view frame replaces the last, so what is out of sight by then is never asked for.
  The large preview of the one photo opened is made before them and replaced by the next one opened, and since the a7C II took up to 8 s for one, all else waits that long behind it at most.
  A file is fetched into memory and lands as a tethered shot does, so one that cannot land waits, and a full memory holds back the next one.
  The landing alone decides which files of a shot are fetched, so the phone's never fetches the RAW of a pair and refuses a shot that is a RAW alone in words.
  A file that fails is given up with a note and the next one follows.
  A card that cannot be read for the moment, as during FTP Transfer, fails the listing with its reason, while the previews and the files stay wanted and are tried again every second.
  A fetch that is stopped drops the file under way, of which the library never saw anything.
  What is left of a fetch as a session ends stays with the landing, and the next session opens the card by itself and lists it until each shot is found by its name, size and time, since the camera's numbers hold for one session alone.
  The shots found are fetched before the listing goes on, and how many the card no longer has is told at its end.
  The loop that lands what the FTP receiver hears lies in the crate too, which stays out of `violetear-cli` and its musl server as `crates/camera` does.
- **The FTP receiver** (`camera::ftp`) is a plain FTP server on threads of `std::net`, which the camera's Auto FTP Transfer logs in to as `violetear` with a password of six lower-case letters (user decision 2026-12-24), in passive mode on port 2121 and the eight ports after it.
  Six letters are enough, as each wrong password waits a second over eight connections at most and only while the switch is on, so trying half of all takes seven months.
  Its folders exist for the camera alone, a path that leaves the root or a file that is no photo is refused before its data comes, and nothing is listed, so the camera never finds a name taken.
  A data connection is taken only from the camera's own address.
  A file waits a second for its partner as a USB shot's does, and for as long as a file of its stem is still on its way, since a RAW over Wi-Fi takes seconds.
  An upload is written to a hidden temp file in the landing folder as it comes, so a large RAW never fills the memory, and the answer `226` goes out only once the file is synced and renamed to `.violetear-ftp-<time>-<name>`.
  A file received that has not landed when the app ends, however it ends, lands the next time a library with its folder opens or a receiver starts for that folder.
  The answer cannot wait for the landing itself, since the camera sends a pair's RAW only after its JPEG was answered.
  Where the file cannot be written the camera gets `452` before the transfer or `451` after it, and `426` where the link broke off, so it counts the file as not sent, and a toast names a file that could not be written.
  An upload that breaks off takes its temp file with it, one a crash left goes with the walk's day-old temp files, and the walk and the watcher pass over both as over any hidden file.
  A data connection the camera closes in order half way reads as a whole file, since FTP's stream mode marks the end of a file in no other way.
  It tells where a transfer stands twice a second at most, the files on their way with the bytes written of each, the rate over the last five seconds and how many shots came.
  The a7C II sends two files at once over two connections, a photo of 23 MB in about 33 s, and never says how large a file is or how many follow, so no percentage is known (2026-12-24).
  It leaves its connections open after its last file, so a transfer is over once nothing was on its way for three seconds, or at once where the last connection closes.
  FTPES waits for a certificate the camera trusts.
- **PTP/IP** (`camera::ptpip`) carries the session USB carries, its transport framing each operation as PTP/IP packets and each answer back as a USB container, so the session never knows which link it runs on.
  With Access Authen. on the camera runs an SSH server that takes the user and password it shows by keyboard-interactive login, and the system `ssh` forwards a local port to the camera's PTP/IP as a master in the background (`camera::ssh`), which the link holds, so the forward ends with the session.
  Should violetear be killed, the master ends by itself once nothing went through it for half a minute (`ControlPersist`), while PTP/IP's two connections keep it up for as long as a session stands.
  The forward's folder it leaves in the temp dir goes as the user's next camera connects over Wi-Fi, since the kernel lets go of the lock held in it with the process that died.
  The camera crate's `wifi` example said go on the a7C II on 2026-12-19, with OpenSSH 7.9, an ECDSA key, keyboard-interactive login and aes128-ctr, the forward up in 1.3 s, PTP/IP in 121 ms, its 391 settings read in 30 ms and a live-view frame in 117 ms.
  The camera's key is read first through `ssh-keyscan`, so its fingerprint can be compared before anything is sent, and ssh then trusts that key alone from a known_hosts file of the forward's own with `StrictHostKeyChecking=yes`, so a key that changed after the scan still stops the login (user decision 2026-12-19).
  The password reaches violetear's askpass through a unix socket in a folder of the forward's that only the user may enter, so it never stands in a file or an environment variable, and a wrong one is not tried again (`NumberOfPasswordPrompts=1`).
  Against a stand-in SSH server with the system ssh 10.2, a wrong password was refused after its one prompt, a key that changed stopped ssh before it asked, and a login took 0.1 s (2026-12-19).
  Its tests drive it through a responder on localhost in front of the fake camera, behind a forward that stands in for ssh's.
- **The login without an `ssh` program** (`camera::login`), which Android lacks, goes through the russh crate behind the crate's feature `login`.
  The Android app and the crate's own tests and examples switch that on, while the desktop keeps to the system `ssh` and ships without russh.
  It reads the camera's key, trusts that one alone and logs in as `camera::ssh` has `ssh` do, so the same functions compare, keep and forget the key.
  A key that differs ends the attempt before the user is named, and the password goes out once, by keyboard-interactive login or as a plain password where the camera takes only that.
  No port listens, since every app on a phone can reach one on 127.0.0.1, so each of PTP/IP's two connections is a socket pair whose other end is carried over a channel of the SSH session.
  russh is async, so a runtime of one thread runs the session within that module and ends with the link.
  A camera that falls silent is noticed as on the desktop, after 20 s while PTP/IP waits for an answer and after 40 s otherwise.
  An RSA key is not taken, since russh needs a crate of its own for it and the a7C II's key is ECDSA.
  The a7C II (firmware 2.00, measured 2026-12-24) offers one algorithm of each kind, `ecdh-sha2-nistp256` for the key exchange with the marker `kex-strict-s-v00@openssh.com`, `ecdsa-sha2-nistp256` for its key, `aes128-ctr` and `hmac-sha2-256`, and takes keyboard-interactive login alone.
  The login therefore offers `ecdh-sha2-nistp256` after russh's own curve25519, since russh leaves it out unless asked, and where a camera shares none of a kind the error names both lists.
  Its tests log in to a stand-in camera (`camera::stand_in`), an SSH server of russh's in front of the fake camera, which the crate's `stand-in` example runs beside an app.
  The stand-in offers the a7C II's algorithms and no others, so a login that cannot reach that camera fails the tests, while it names the password method beside to show that a refused password is not sent again that way.
  The a7C II took this login in 0.4 s with PTP/IP up, its settings and a live-view frame after it (2026-12-24), which the `wifi` example shows with `--russh`.
- **The card** (`camera::card`) is listed, previewed and fetched over the session that shoots, with no mode of its own, since such a mode locks the camera's buttons.
  How the camera does it is known from public projects, alpha2go and RawLab above all, of which only the facts were taken and no code.
  On an a7C II (firmware 2.00) all of it worked over Wi-Fi on 2026-12-24.
  It listed 4008 shots of 106 days in 11 s with the newest day there after 0.3 s, and a shot kept its number over a new connection.
  A small preview is 160 by 120 pixels and took 0.2 s of a RAW and half a second of a JPEG, a large one is 1616 by 1080 and took between 0.6 and 8 s.
  A file comes at 0.7 MB/s, in pieces of 256 KiB as fast as in pieces of 4 MiB.
  The crate's `card` example is a trial of it over Wi-Fi in which each step says what it asks and why that is safe, and the first one refused or unanswered ends it.
  Operation `0x923b` names the days a slot holds shots of, `0x923c` lists up to 100 shots from a start time on, `0x923d` reads a piece of a file and `0x923e` makes a small or a large preview, a JPEG or a HEIF.
  The list is the one request that can hurt, since an empty card never answers it, which costs the session, and a shape of it nobody published crashed an a6700.
  It is therefore put together in one function, in the only shape the a7C II was seen to take, for a slot whose days this session read.
  A caller names its start by a day or a shot that session read and never by a time, so at least one shot is sure to follow, and nothing is sent otherwise.
  The a7C II adds its own time zone to a start and answers the shots whose time by its own clock is at or after that, to the millisecond (measured 2026-12-24 with 174 requests).
  A page therefore starts at the last shot of the page before by the camera's clock, less the zone that operation `0x9248` reads as the card is opened, and that shot comes again and is dropped, so a burst of one time across two pages comes whole.
  The other time a shot carries is in UTC on new shots and by the camera's clock on old ones, so nothing in the listing goes by it.
  How a start behaves in summer time is not known, so its hour is added to the zone, since a zone too large only repeats shots while one too small leaves some out.
  A page without the last shot of the page before shows a wrong zone and ends the listing with an error that says to list the card anew, and a full page that would not move the start on ends it too.
  Should the camera leave the hour of summer time out, a hundred shots within an hour would end the listing that way too, which is to be measured in summer.
  The gallery wants the newest day first while the camera lists the oldest shot first, so the listing walks back in windows of days, a page a call, and holds the shots of older days until their turn.
  A window starts 24 hours before its oldest day, more than any zone adds, so it is whole even where the zone was read wrong, and the last one starts at the card's oldest shot, so a shot of a day the camera did not name comes too.
  It ends with the card's last page or at a shot the window before listed.
  After a window that a single page filled the next covers twice as many days, eight at most, so 90 days of three shots each take 14 requests in place of 90.
  A shot's number may change with the session, so a shot kept longer is found again by its file's name and its time by the camera's clock.
  The answers `0x2005` and `0x2019` mean not now, as while somebody uses the camera's menu, so a request is tried three more times within 0.7 s and then fails with the session up, while an answer that never comes ends the session as a broken link does.
  While FTP Transfer is on, the camera lets nobody read its card and says so in property `0xd1d4` for as long as one waits (measured 2026-12-24).
  Opening the card gives that property two seconds and then fails with an error that names FTP Transfer, with the session up and nothing asked of the card.
  What the camera sends is not trusted, so each answer has a limit, which PTP/IP applies before it gathers one, a page has to read up to its last byte, and a file keeps only the last part of its path as its name, refused where that would leave a folder.
  A page also holds an ID of the card and one of each file with the camera's MAC address in it, which are skipped and never logged.
  A file comes in pieces, each a transaction the rest of the session waits for, 4 MiB at most as the trial reads them and far less in a session.
  A shot counts as in the library where the index has a photo of its file's size taken in the same second or the one beside it, whatever its name.
  Two shots of a burst whose files are of one size pass for each other, and a photo edited since or landed after the last walk is not found, so the mark only informs and never keeps a shot from being fetched.
  The a7C II gives a shot on its card the time its EXIF names, cut to hundredths of a second, as one JPEG showed (2026-12-24).
  The fake camera holds a card as well, stays silent where a real one was seen to hang and fails the test on any other shape of the list.
- **A tethered shot lands** (`import::land_shot`) in a folder of a library here, named by the import's template under it as an import names photos under the library, so the default template files it into a dated folder below.
  `{seq}` counts the session's shots from the first number that frees every file's name, its sidecars' and its stem, and a RAW+JPEG pair keeps one name (user decision 2026-12-17).
  A RAW or a JPEG that comes alone after its partner landed, as over a slow network or after a restart, takes the partner's name beside it (`import::shot::partner`).
  The partner is the photo of the other kind that the same camera took in the same second and the same fraction of it, with no file of the newcomer's kind beside it yet.
  Where one of the two tells no fraction, the camera's own name for the shot has to stand in the partner's name instead, so a RAW never joins another shot of a burst.
  Each file lands as an import's copy does, a synced temp file renamed in that never replaces, or an upload renamed into its place, and the watcher brings it into the grid as any new photo.
  A template that does not read lands the shot under the camera's own name with a toast.
  A shot that cannot land, as on a full disk or in a folder that is gone, which is not made afresh, takes back what it wrote and waits, since the camera holds it no more once it was read.
  The shots that wait keep their files in memory, an upload's on disk, and outlive the session.
  They are tried again before the next shot lands, when the folder changes and when the user asks, the oldest first until one fails, so their order and `{seq}` hold.
  They may hold 1 GiB of memory, a dozen RAW+JPEG pairs or more, and the few files the last read brought, and from then on the session reads no further shot and refuses Shoot, so the camera keeps what it shoots in its own memory.
  An upload whose content its folder holds already, told as an import tells a duplicate, is let go of, since the camera sends a file again where its link dropped before the answer, and a RAW that comes with such a JPEG lands beside the one found.
  In a folder of 5,000 photos that took about 10 ms a shot, and about 35 ms where all have one size, as uncompressed RAWs do, whose first 64 KiB each are read once, which took 4.5 s from a busy SSD (2026-12-24).
  A shot read over USB or PTP/IP is not compared, as the camera hands each over once, while a file fetched from its card is compared as an upload is.
- **An original takes its small copy's place** (`import::shot::other_size`), as an a7C II with its Remote Shoot Setting at 2M sends a JPEG of 1616 by 1080 at once and FTP Transfer the original later (user decision 2026-12-26).
  It keeps the small copy's name and sidecar, so its rating, flag, label, tags, caption and place stay, and a RAW that comes with it lands beside it under the same name.
  The two are of one shot as partners are, both JPEGs of one shape but for the camera's rounding to blocks of 16 pixels, and the small copy holds the EXIF thumbnail and the colour profile the original holds, which a save of violetear's drops and adds, so one edited and saved over stays and the original lands beside it.
  The small copy goes to the Trash through GIO as a deleted photo does, and where the Trash refuses it, as GIO does on a `/tmp` of tmpfs, or on the phone, whose core has none, both stay as before.
  A copy of it lies beside its name as `.violetear-small-<name>` until the original landed, so a landing that fails puts it back, one a crash cut short is finished by the shot's next landing, and a walk removes such a copy once it is a day old.
  A small copy that comes after its original is let go of, and its partner lands beside the original.
  Under a template without `{name}` any photo of the folder may be the partner or the small copy, so a session's first shot reads the EXIF of each, and a later one reads only what changed since (`import::Seen`).
  In a folder of 5,000 JPEGs the first shot took about 0.4 s and each later one 55 to 105 ms, where every shot had taken 260 to 400 ms (AMCOMP at a load of 80, 2026-12-30).
- **Packages** are a `.deb` and an `.rpm` (user decision 2026-12-26), which `make deb` and `make rpm` pack from what `make install` puts under `/usr`, with both servers required and the symbols in a package of their own.
  The distribution's own tools name the libraries the binaries link, so a package is built on the distribution it is for, which `build-aux/native-package.sh` does in a container.
  The script then installs it in a fresh container over an older version of itself, opens a generated library and takes the package away again, which has to leave no file behind.
  Neither the app, a server nor a release APK names a path of the machine that built it, as their builds give cargo's folder and the toolchain's sources names of their own (`--remap-path-prefix`) and a package or an APK that still holds one is refused, while a developer's own build keeps the paths in its panics.
  The app draws on an Xvfb outside that container, so the photos, the map and a video's first frame come from what the package brought and from nothing a test tool added.
  What the binaries need without linking it was found by leaving it out.
  GStreamer ends the app at its first video without `playbin3`, and GTK's GL ends it at its start without `libGLESv2`, which Fedora's GTK does not name, so both are required.
  Each recommended package serves one feature, the GStreamer plug-ins a phone's or a camera's videos, `ssh` a library on a host and a camera over Wi-Fi, the CA certificates Nextcloud and the content search's model, the time zones Geotag, and gvfs a camera to import from.
  Debian and Ubuntu decode HEVC through FFmpeg, while Fedora and openSUSE ship no decoder for it, so its videos show no frame there.
  libsoup comes in through libshumate and is asked for nothing, as the map is bundled, so no package names `glib-networking` as accent's do.
  A Secret Service is not named either, as every desktop brings its own.
  The `dist` profile builds no crate for size, as the tenth that would save slowed the Edit pane's renders, which its comment in `Cargo.toml` puts in numbers (2026-12-26).
- **A release** is a tag `vX.Y.Z`, which `make release TAG=vX.Y.Z` makes on a commit that sets the version in `Cargo.toml` and lists it in the metainfo, and which starts `.github/workflows/release.yml` as it is pushed.
  The workflow refuses a tag that is not the version, runs the tests, builds the servers once and then a package for Ubuntu 26.04, Debian testing, Fedora 44 and openSUSE Tumbleweed on x86_64 and aarch64 each, and publishes them beside the signed APKs once all of them passed.
  Every aarch64 package is built on a runner of its own, as QEMU would take hours.
  Started by hand it does all of that and publishes nothing, and without the signing key its APKs stay unsigned, while a tag without the key is refused at once.
  The workflows call the Makefile's targets and hold no recipe of their own, so what they do can be tried in a container.
- **The tests on GitHub** (`.github/workflows/tests.yml`) are `make check` in two halves and the Android app beside them, as three jobs.
  The app's own half and its drills run in a Fedora container, since Fedora packages the whole of a current GNOME.
  A runner has 14 GB of free disk, which the Android job filled up with debug info, so no job builds any and that job cross-builds in debug, while the release workflow builds what ships.
  The drills' build leaves link-time optimisation out there, which took a sixth of its time.
- **`install.sh`** builds the newest release from source into `~/.local`, for a system no package is made for, with a Rust toolchain of its own where the system's is too old, and takes it away again.
- **The screenshots** of the README and the metainfo are made by `make screenshots`, on photos in the public domain that `docs/screenshots.md` credits.
- Local masks and a GNOME Shell search provider are not planned.

## Command line

- `violetear-cli` (`apps/cli`) searches, culls and edits a library without the window, so scripts and agents in a terminal can work on it, and it links no GTK.
- Each command prints a table, or one JSON object a line with `--json`.
  A table leaves out the columns no row fills, and on a terminal it cuts each line at the edge as `ps` does, so that nothing wraps and only a pipe or `--json` gets every field whole.
  It exits with 0, with 1 after an error it explains in one line on stderr (`violetear-cli: cannot …`), and with 2 on a usage error, as clap does.
- `query` and `meta` take the library first, which may be left out where `$VIOLETEAR_LIBRARY` names one, as in a violetear terminal.
  The first argument then names the library only where it is that library or a folder outside it, so neither a search word nor a folder of the library, as `2025/2025-08 Alps`, reads as one.
- `query` and `meta` walk the library once on their own thread (`Library::open_once`), so they read an index brought up to date, at a stat a photo where it was current already.
  No worker watches the library or runs the analysis pass meanwhile, so a command quits once it has answered and leaves the measuring to the app and to `serve`.
- `query` answers a `shows:` from the vectors the app has made, the closest first, while `content_search` is on in the config and the model's files are there, and says where to switch it on otherwise.
- `meta set` writes through `Library::edit_meta`, so a sidecar takes exactly what the app writes, and stars lift a reject while a reject takes the stars, as the culling keys have it.
- `edit` renders photos and saves them through `export` with their EXIF and sidecars, into `--out`, each named after its source, or over the originals with `--overwrite --yes`.
  A RAW's adjustments start at its baseline, as in the Edit pane.
  A file already in `--out` is written over only with `--replace`, and two photos saved under one name, or a photo saved over itself, are refused before anything is saved, where the app's batch gives the name to the first.
  The app keeps its edits in memory, so this is how an agent edits a photo.
- Its adjustments are a preset from the config, then a TOML file of `Params` laid over it key by key, then a built-in look, then each `--set` by a dotted path such as `color.mixer.0.hue=0.1`, in that order, and `params` prints every key there is.
  A preset is laid onto the defaults as the Edit pane lays one onto a photo, so its spots and geometry stay out, and `presets` lists the config's.
  `--set` refuses a misspelt key and a number outside its slider's range, sets an unset crop whole and unsets it with `geometry.crop=none`.
  The ranges are one table in the core (`develop::range`), which the Edit pane's sliders read as well.
  A file's misspelt key is refused as well, while a preset's unknown key is passed over with a warning, as the app passes it over, since a newer violetear may have written it.
- `mcp` serves a library to an AI agent as tools over the Model Context Protocol, on stdin and stdout with its log on stderr, through `rmcp` as accent's server does.
  The tools are `library_overview`, `search_photos`, `read_metadata`, `view_photo`, `list_adjustments`, `change_metadata` and `edit_photos`, each calling what the command of its kind calls, and `--read-only` leaves out the last two.
  Each call opens the library as a command does, beside an open window or with none, and one tool works at a time, since a render takes every core.
  No tool deletes, renames or writes over a photo, and an edit's copies go into a folder that may lie anywhere but holds no file of their names yet.
  No tool hands out or changes anything else outside the library, so a path with `..`, a hidden name, or a photo or sidecar behind a link that leads out is refused.
  The walk still indexes what such a link leads to, as it does for the app, and a search leaves those photos out and says how many.
  With `--read-only` too the walk brings the index up to date and removes a crashed save's old temp file, as it does before any command.
  A photo's coordinates are named only by `read_metadata` with `full`, and the JPEG of `view_photo` holds nothing but the picture, 1024 px on its longest side by default and 2048 px at most.
  That is the picture the loupe shows, or with adjustments the whole photo rendered as `edit` saves it and then shrunk, so an agent judges an edit before it saves one.
  An error is the tool's answer in one line that says what to do.
  The feature `mcp` holds all of it and adds 2 MB to the packaged binary's 27 MB (2026-12-27), while `make server` builds without it, so the server a connection uploads carries none.
- `serve` is the server a remote library uploads to its host (Remote libraries).
- `hold`, `attach`, `kill` and `held` are the holder of the app's shells (Terminal), and `attach` exits with the shell's status, with 0 when its terminal closes, with 253 when another terminal takes the shell over and with 254 when it fails on its own account.
  With `--unshown`, as a tab runs it, it leaves a shell that a terminal shows there and exits with 253 too.
- Its tests run the binary on a copy of the drills' generated library in a temp dir, with the XDG folders inside it, and so do those of the remote and WebDAV crates.
  Only `make test` names that library, so a plain `cargo test` skips them and says so, where running the generator from the tests took 43.5 s for violetear-cli's after a core change.

## Remote libraries

- A library on a host over ssh follows accent's remote vaults (`crates/api`).
  The system `ssh` holds one ControlMaster per host (`ControlMaster=auto`, `ControlPersist=60`), so `~/.ssh/config`, ProxyJump and the agent stay ssh's job and two libraries on one host share one login.
  A library on an sshfs mount needs none of this, since it is read as a local one.
- The host runs `violetear-cli serve <library>`, which opens the library as the app does but with `Library::open_served_at`, so its index lives in the host's `~/.cache/violetear/` and its thumbnails in the host's `~/.cache/thumbnails`.
  The host's files and sidecars stay the truth, and the server writes nothing into the library but the sidecars `set_meta` and `edit_meta` ask for, the names a batch rename gives, the deletes Delete asks for and the photos an import sends.
- **The server is uploaded** by a connection, the static musl `violetear-cli` built for the machine `uname -sm` names, to `~/.cache/violetear/server/violetear-cli-<hash>` on the host.
  The hash is the blake3 of every build's SHA-256, so the host's copy is named before the host says what it runs, a rebuild is uploaded once, and an upload removes the older builds no process runs.
  It lands in a temp file of its own that is renamed into place only once its length checks out, so a cut upload never runs, and a host other than Linux on x86_64 or aarch64 is refused with what it runs.
  Two windows opening one host take turns at making it ready, through a lock on a file beside the master's socket, so the second adopts the first's master and finds its upload, where both would otherwise dial and upload at once.
  A host with `xz` is sent the XZ archive `make server` packs beside the binary and unpacks it into that temp file, while a host without it gets the binary itself, as accent sends its servers.
  An installed violetear holds the archive alone and unpacks it for such a host (`xz4rust`), which takes 47 MB off what a package installs.
  The archive goes out only where the sums beside it name both it and the binary by their SHA-256 and the binary's length, since a rebuild can leave an older archive behind that would otherwise go out under the new hash.
  Piped through a link slowed to 0.7 MB/s, about what a VPN gave, into the host's `xz -dc`, the x86_64 server took 6.3 s as its 4.2 MB archive where its 14.0 MB took 20.3 s (2026-12-17).
- **`make server`** builds both servers with `cargo zigbuild` into `target/<arch>-unknown-linux-musl/server/violetear-cli`, since the bundled SQLite needs a musl C compiler, which zig brings without root.
  Cargo's `server` profile builds them with full LTO and the thin crates at "s", 13.6 MB for x86_64 and 10.4 MB for aarch64 (2026-12-14).
  Each is packed beside itself as `violetear-cli.xz` with its sums in `violetear-cli.xz.sha256`, written last, so a cut run leaves no sums that name the new archive.
  The app finds them as accent does, nothing embedded in it, looking up to four folders above its binary in `lib/violetear/violetear-cli-<arch>`, where an install puts their archives and sums, and in a development build's target folder (`ssh::server_places`).
- **Prompts** go to the program `ssh::set_askpass` names, which ssh runs with `VIOLETEAR_ASKPASS` set for a passphrase or an unknown host key, as accent's window answers them in a dialog.
  Without one the master dials in BatchMode, so a test or a command line fails at a prompt and never waits on one nobody sees.
  `RemoteLibrary::connect_quietly` dials in BatchMode whatever is set, so a reconnect nobody asked for never puts up a passphrase dialog.
  Every one-shot command runs in BatchMode over the master, and an address whose host or login begins with a dash is refused, since ssh would read it as an option.
- **The protocol** is JSON-RPC 2.0 over the session's stdio, one object a line, and a failure carries the error itself as `data`, so its kind survives the wire.
  A list longer than 256 items comes in parts, each a line of its own, the parts but the last as `part` notifications carrying the request's id and the last as the answer, which the client puts back together.
  The host's writer queues one line at most, so an answer that comes meanwhile takes its turn among the parts, where `photos_under("")` of 50,000 photos would otherwise hold every other line up behind its 25 MB.
  A call sent during the listing of 10,000 photos over a pipe slowed to 0.7 MB/s waited 0.8 s for its answer where it waited 5.3 s behind one line, while the listing itself took its 7.2 s either way and the window still gets it whole (2026-12-17).
  Over ssh the channel's window and the network's buffers lie after the host's writer, so there an answer can still wait behind what they hold.
  The library's events come as `event` notifications, the photos its walk has yet to read among them in parts of 256, from which `RemoteLibrary::coming` answers without a call.
  While those land, the window asks for the grid's photos again only once the last answer is in, since each crosses the link whole.
  The host's walk of 50,000 photos took 9.0 s over a pipe where it took 10.0 s before it told them, with 1.2 MB for what is coming and 4.0 MB for what landed (AMCOMP at a load of about 48, 2026-12-27).
  A link lost unasked reaches the window as `Event::WorkerGone`, whose Reopen connects again.
  The window pings every 10 s, and a host that has been pinged ends after 90 s without a line, so a link that died without closing leaves no server behind.
  A call waits 30 s from the last byte either side read, so a long answer crossing a slow link is a busy link and not a lost one, and four threads answer on the host, so a thumbnail being made never holds up a query.
- **The methods** are `hello`, `folders`, `tags`, `photos`, `photos_under`, `photos_at`, `rels`, `timeline`, `located`, `quality_suspects`, `unanalysed`, `similar`, `duplicates`, `set_meta`, `edit_meta`, `geotag`, `rename_plan`, `rename_run`, `import_list`, `import_open`, `import_land`, `delete`, `thumbnail`, `thumbnails` and `read`, each answered by the `Library` method or the core function of its name, `rename::plan`, `rename::run` and `trash::delete` among them.
  A method that may work longer than a call's deadline, as a first find of duplicates reading every file that shares its size, sends an empty part every 10 s meanwhile, so the window takes the link for a busy one.
  `RemoteLibrary` offers them as `Library` does, so the window can hold either behind one type, which works out the stacks from the answer of `photos_under` alike for both.
  Its `thumbnail` and `read` answer the path of a local copy, as `thumb::thumbnail` does, since the core decodes from a path.
- **An import** asks the host once for what the folders it files into hold (`import_list`) and then sends each photo by two calls and one `cat` over the master.
  `import_open` makes a hidden temp file in the photo's folder, the `cat` fills it with the photo and then its sidecars, and `import_land` lands them once every byte is there, synced and each renamed in without replacing, the photo last.
  A photo cut short, stopped or finding a name taken leaves nothing there, and a session that ends takes its temp files along, while those of a killed server go as any day-old leftover of a save does.
- **Overwrite Original stays on a library here**, since the render would have to go back over the etag of the file it replaces, and its sidecar with it.
- **A batch rename** is planned and run on the host through `rename_plan` and `rename_run`, which send the moves alone and run them under the host's root, so its journal lies in the library's root there.
  A run a lost link or a kill stopped on its way is put back as the host's server next opens the library, by the rule of the host's machine, boot and pid namespace, and the window hears it as `Event::PutBack`.
- **Delete** deletes for good through `delete`, since the host's server has no trash, each photo with the files `trash::files` names, a photo that stays keeping its sidecars, and the host's watcher then tells the window they are gone.
- **Duplicates** are read and hashed on the host through `duplicates`, whose index keeps each hash for the next find, and geotagging reads the GPX track here and sends the places of a run in one call, `geotag`, whose answer names each photo it could not write.
  The quality scan and similar photos are reads of the host's index, so they work as on a local library.
- **The drills** open a library through `RemoteLibrary::on_pipe` (the `test-server` feature), the `violetear-cli serve` beside the app on a local pipe with a local `sh` fetching the bytes, since neither development machine logs into itself over ssh without a prompt.
  Only ssh itself is left out of what they run.
- **Bytes never travel in the protocol**, as in accent, since base64 through a JSON parser is neither fast nor debuggable.
  `thumbnail` and `read` answer where the bytes are on the host and their etag, and a `cat` over the master fetches them into `~/.cache/violetear/remote/<host>/` unless a copy at that etag is there.
  Each copy is named by a hash of its host path and its etag, so a hit costs one round trip, a changed file gets a new name, and nothing from the wire picks where a copy is written.
  A copy lands in a temp file renamed into place once its length matches the etag, and four `cat`s run at once, well under the ten sessions sshd gives a connection.
  The grid asks `thumbnails` for a batch of photos in one call, whose answer names each thumbnail in a part of its own as the host has it ready, and the copies the cache lacks come in waves over the master.
  A RAW the host holds a smaller thumbnail of is named twice, the smaller one first, and a wave that would hold both copies the later one alone.
  Each wave is one `tar` of what was named since the last began, which frames each file with its name and size, so a file that changed since its etag or went fails alone.
  A host whose thumbnails are made names them all at once, so a batch then costs one call and one session, while one that has to make them shows the first as soon as it is made and keeps the call from its deadline.
  A batch takes up to 64 photos, as many as a view holds, and a wave takes one of the four sessions.
  Over a pipe slowed to 200 ms a round trip, with each session costing two, the drills' grid of 62 thumbnails took 1.5 s where a call and a `cat` each took 10.7 s (2026-12-17).
  A host on four cores making 64 thumbnails of 24 MP photos had the first here after 0.85 s and all after 12.2 s, against 11.8 s for the first when the batch was answered whole (2026-12-17).
  The cache holds `remote_cache_gib` GiB at most, 2 by default and 1 at least, as the config said when the library opened, and past that it removes the copies used least recently, by an mtime each hit sets to now, until three quarters are left.
  A library over WebDAV holds its copies to the same limit.

## Nextcloud

- A library on Nextcloud, or on any WebDAV server, opens through a client of violetear's own (`crates/dav`), so neither gvfs nor GNOME Online Accounts mounts it (user decision 2026-12-14).
  It is a crate of its own, since `violetear-cli` links `violetear-api` and the static server uploaded to each host would otherwise carry an HTTP and TLS stack it never uses.
- `DavLibrary` opens with the address of the library's root, as `https://cloud.example/remote.php/dav/files/me/Photos`, a login and an app password, which the window keeps in the keyring.
  A login the server refuses with a 401 fails as `Error::Login`, a kind of its own, so the window asks to sign in again and never mistakes it for an address that is no WebDAV folder.
- **Signing in** follows Nextcloud's Login Flow v2 (`login`), where the server answers a page to sign in at in the browser and an address to poll, and the poll answers the server, the login name and an app password named after violetear.
  Both addresses have to be on the server typed, so a server cannot send the password elsewhere.
  A login name may be an email address while the files lie under the user's id, so the id comes from the OCS API with the new password before the library's address is made.
- **`list_folders`** lists the folders directly in a folder, one level a request, as the window's folder chooser walks an account a level at a time.
  It offers the reads and writes of `Library` and `RemoteLibrary` with violetear-api's errors, so a window holds any of the three behind one type.
  The server's files and sidecars stay the truth, and nothing but the sidecars `set_meta` and `edit_meta` write, a batch rename's journal and the photos an import sends is ever written there, while Delete deletes photos with their sidecars and a batch rename gives both new names.
- **HTTP** is ureq 3, blocking and with no async runtime, over rustls with aws-lc-rs, the provider rustls maintains since it deprecated ring's for lacking post-quantum key exchange.
  TLS trusts the system's root certificates through `rustls-native-certs`, as GNOME's own apps do, so a server signed by the user's own CA works once the system trusts it.
  The stack adds 18 crates and about 4.1 MB to a stripped binary, where ring would have added 2.0 MB (2026-12-14).
  The login goes as HTTP Basic authentication with every request, so an `http://` address is refused unless it names this machine.
  A request waits 10 s for its connection and 30 s for each next byte either way, as the ssh remote's calls wait from the last byte read.
- **The index** is the core's own SQLite file in `~/.cache/violetear/index/`, named by a hash of the address and written through the core's `index::put` as a local walk writes it.
  The walk keeps the etag of each folder it listed and of each photo it read in two tables of its own in that file, written in the same transactions as the rows, so an index the core rebuilds loses both at once.
- **The walk** lists each folder with `PROPFIND` at `Depth: 1`, since Nextcloud refuses `infinity`, and asks for the etag, the mtime, the size, the kind and Nextcloud's `oc:fileid`.
  Nextcloud's folder etags move whenever anything below them does, so a folder whose etag has not moved is skipped whole, and a walk of an unchanged library costs one request.
  A folder's etag goes in only once the rows below it are in, so a walk cut short lists the folder again and never skips it.
  A server that answers no `oc:fileid` has every folder listed at each walk, since a plain server's folder etag, as Apache's, may move with the folder's own entries alone.
  A photo is read again where its etag or the stamp of its sidecars has moved, the stamp being a hash of their etags, because `getlastmodified` counts whole seconds.
  A photo the server refuses to send is left out, and its folder and those above it keep their old etags, so the next walk lists them again and reads it then, while a link that breaks off ends the walk.
  Four requests run at once, as the ssh remote's transfers do.
- **What is coming** is known once the folders are listed and before a photo is read, since each listing names its files, so the walk keeps the photos it is about to read where the window asks for them (`DavLibrary::coming`) and says `Event::Folders`, and the window holds their places until each lands (user decision 2026-12-17).
  It writes the photos 16 to a transaction and says each one's `Event::Changed` once it is in, so a first walk lands its photos every second or two where a read takes about 0.13 s, at the cost of each batch waiting for its slowest read.
  It reads them oldest first by their mtime, as the grid sorts by capture time, which most photos' mtimes follow, so photos landing mostly append to the grid instead of shifting among each other (user decision 2026-12-17).
  A photo leaves what is coming only after its row is committed, so the window, which asks what is coming before it asks the index, finds each photo in the one or the other.
- **The test server** (`test_server`) serves a folder as Nextcloud does, its previews and its login flow included, or as a plain WebDAV server, and the `test-server` feature lends it to the window's drills, so no test reaches the network.
  It can hold each answer back, as a distant server's comes late, which the loading drill does to see the window while the photos are on their way.
  It can also break the link off at any write, before it is carried out or with its answer lost, and the tests of an import do both at every write there is.
- **Against a real server** the ignored test `crates/dav/tests/nextcloud.rs` times a generated library, run by hand.
  On Nextcloud 35 in Docker on SQLite with an app password, its 68 photos took 9 s to walk first, at 80 requests, and a reopen 0.18 s, while a preview took 0.09 s and a rating 0.7 s (2026-12-14).
  A request alone took about as long as one of four at once did, so that server gained little from the four, and a first walk there costs about 0.13 s a photo.
  A login password in place of the app password made each request several times slower, the first walk taking 15 s, a reopen 1.2 s and a preview 0.6 s.
- **A photo's EXIF** comes from a ranged `GET` of its first 64 KiB, a JPEG's largest APP1 segment, grown once to 1 MiB where the head ended inside its metadata (`exif::read_head`).
  A TIFF's directories may lie anywhere in it, so they are read where its header and they point (`exif::read_tiff`), in parts of 64 KiB and 32 at most, and one they do not reach falls back to that 1 MiB.
  A JPEG, PNG or WebP whose head shows that it has no EXIF costs no second read, as a JPEG's scan and a PNG's image data come after it and a WebP's header says whether there is any, and neither does a format that neither the EXIF crate nor rawler parses.
  A CR3's, a RAF's, an ORF's and an RW2's come through rawler from the same 64 KiB, as Canon's box of it ended within the first 41 KB in 45 samples of 26 cameras, and 32 KiB held it in 67 samples of the other three.
  An ORF's maker note also holds a preview of up to 2 MiB, so zeros stand for what follows its head.
  A CR3's lens may then read as the camera named it or not at all where only the file's end tells it apart, as in two of 29 samples.
  A RAW's size is known there too where its header or that head gives it, though a NEF's or a PEF's counts the few pixels of the sensor's border, the DSC-R1's SR2 states its preview's, and a RAF gives none.
  A video is read in parts of 64 KiB where its boxes lie, 32 at most until its movie box is reached and 256 from there on, so a time stated behind the tables of many long tracks counts as it does on the disk, and the first fragment of a fragmented movie ends the read.
  Sidecars are fetched whole, and an empty placeholder is not read.
- **Watching** has no inotify to go by, so the worker walks again every 30 s (`POLL`), as often as the Nextcloud desktop client asks, and at once after a delete, a rename or an import, and finds the root's etag unmoved at the cost of one request.
  A walk that listed anything reports each row it wrote as `Event::Changed` or `Event::Removed` as it writes it, and then `Event::Walked`, while one that found the root's etag unmoved says nothing.
  Dropping the library ends a walk with the requests it has in flight, and the next one goes on from what it wrote.
  A walk whose link broke off is tried again at the next poll, since a link that drops for a while comes back, while a login the server refuses ends the worker with `Event::WorkerGone`.
- **Sidecars** are read and written by the core's own code through a store of the server's (`sidecar::Store`), so a RAW's `<stem>.xmp` is kept in step exactly as on disk.
  A sidecar is written with `If-Match` on the etag it was read at, or with `If-None-Match: *` where none was there, so one changed on the server meanwhile is refused with a 412, which surfaces as `ChangedOnDisk` as a local save's refusal does.
  Only a strong etag has to match there (RFC 9110), so where the server sends none, or a weak one that `If-Match` never matches, a sidecar is not written over and the refusal says why, while a photo's first sidecar still lands.
  The etags the `PUT`s answer go into the row with the new metadata, so the walk that lists the folder for that write finds the photo up to date.
- **Thumbnails** are Nextcloud's previews (`/index.php/core/preview?fileId=…&x=…&y=…&a=1`), asked for by the file's id from the walk.
  Where the server makes none, as a plain WebDAV server or Nextcloud without a provider for the format, the photo is fetched and its thumbnail made here (`thumb::png`), never into the shared `~/.cache/thumbnails`, whose keys name local files.
  Nextcloud's 404 is kept as an empty copy in the cache under the preview's name, so a photo it makes no preview of is not asked for again at that etag, and so is a preview of a kind the core does not decode, while an answer that is no image, as a proxy's login page, is not kept.
- **Bytes** go into violetear-api's etag cache in `~/.cache/violetear/dav/<hash of the address>/`, so the loupe and the editor decode a local copy.
  A copy is named by a hash of its path and of the etag the last walk read, a preview by the size asked for too, so a hit costs no request.
  A preview's copy takes the extension of the kind of image the server sent, JPEG, PNG, WebP or GIF, since the core's decoder goes by it, and is found again under each.
  A copy is fetched with `If-Match`, so its bytes are those its etag names, and a file changed on the server since the last walk is refused until the next poll has seen it.
  Under a weak etag or none the answer's own etag, else its `Last-Modified`, and its length are held against the listing, so only a file changed under the same weak etag, or within the same second at the same length, passes for the one listed.
- **Deleting** sends a `DELETE` for each photo, its own sidecar and a RAW's Lightroom sidecar where it names the RAW.
  Nextcloud moves what is deleted under the user's files into their trash bin while its files_trashbin app is on, as that app wraps every delete of the files' storage, so there the question offers to move the photos to Nextcloud's trash and the toast says they went there.
  The library reads `files.undelete` from the server's capabilities (`/ocs/v2.php/cloud/capabilities`) as it opens, and a plain WebDAV server, or one whose answer does not say so, deletes for good after a "Delete Permanently?" question.
- **A batch rename** (`moves`) sends a `MOVE` for each file with `Overwrite: F`, so the server refuses a name that something holds.
  Its journal lies in the library's root on the server as `.violetear-rename-<pid>-<n>.dav-journal`, so whichever machine walks the library next finds it, and the other ending keeps a folder a sync client holds of the library from playing it back.
  A file is told by its `oc:fileid`, which Nextcloud keeps through a rename, and on a server without one by its size and mtime.
  A `MOVE` whose answer got lost may still reach the server, so each carries an `If` that names the journal at the etag its run wrote it at, and whoever plays the journal back first writes it anew under `If-Match`, after which the server refuses what is left of the run.
  Each writing of a journal holds a number of its own, so its etag moves on a server too whose etags are hashes of the content.
  sabre/dav, which Nextcloud builds on, goes by that header for every method, and a server that does not is told by one write that has to be refused, before anything moves, and gets no rename.
  Once an answer is missing nothing more is asked, since what the server did is unknown, and the next walk puts every file back or finds the run finished, and says so as `Event::PutBack`.
  A `MOVE` the server refuses with a 4xx, as Nextcloud's 423 does for a locked file, surely left its file where it was, so a run then puts the others back at once and a journal played back goes on with them.
  A journal that a refusal or a broken link kept from its end is tried again after one more walk, then after three, seven and so on, since a file may stay locked for long and each try writes the journal anew.
  A journal that waits for a taken name is played back once and then lies there until violetear starts next, or for a day where another machine finds it, so the walks in between move nothing on the server.
  Each walk looks for a journal as it lists the root, waits for a rename of this window and lets go of a listing one crossed.
  The index takes the new names with the etags the photos had, which Nextcloud keeps, so no photo is read again.
  A journal is removed past Nextcloud's trash bin (`X-NC-Skip-Trashbin`), which would keep one of each rename otherwise.
- **An import** (`upload`) sends each photo by a `PUT` under a hidden name in its folder, `.violetear-import-<second>-<random>` with the photo's extension, then its sidecars, and at last gives it its own name by a `MOVE` with `Overwrite: F`, so nobody sees half a photo and nothing there is replaced.
  A missing folder is made by a `MKCOL` once for the whole import.
  The mtime goes along as `X-OC-Mtime`, which Nextcloud keeps in whole seconds, while a plain server may drop it, and a photo without a capture time in its metadata, as a screenshot, is then sent again by a second import.
  An upload that fails is taken back at once, and one whose link broke off as the next walk or the next plan finds the server again.
  The hidden file goes first, and its sidecars only where it was still there and they read as they were sent, since a `MOVE` whose answer got lost may have landed the photo, which a second import then skips.
  A hidden file left by a window that was killed goes as a walk lists its folder more than a day after its upload began, both past the trash bin.
- **The analysis pass** does not run, since it would download every photo whole, so `unanalysed` answers 0 and the quality scan and similar photos find nothing.
  Running it from the previews is left for later, as their resampling and compression would move the sharpness measure by an amount not measured yet.
- **Not offered yet** are Overwrite Original and any save into the library, as for the ssh remote, and duplicates, whose blake3 hashes need whole files.

## Layout map

### Window shell

- `AdwApplicationWindow` > `GtkPaned`, with one `AdwToolbarView` per side, each with its own `AdwHeaderBar`.
- Each window is a `Window` holding its panes, its tabs, its toasts and the library it is open on, or a photo's folder in a window with no library (Opening a single file), while the process's one `Shell` holds the config every window applies.
- The library is a `Source` (`source.rs`), a folder here, a library on a host over ssh or one over WebDAV, an enum and not a trait, since the three are fixed, their roots are of different types, and what only a folder here offers is reached through `Source::local`.
  Every view asks the window for it at each read, so a reconnect puts a new link in place under the views as they stand.
  `Source::file` and `Source::thumbnail` answer a local path, the file itself here and a copy in the cache for a library elsewhere, so the core decodes either alike, and only a worker calls them, as they wait on the network.
  A library elsewhere drops on a thread of its own wherever its last handle goes, since reaping ssh takes up to a second and a WebDAV walk runs to its end.
  A sidebar pane is a page of `Window::panes` and a photo view a tab of one of the main column's split panes (Tabs), and both hear of the library's changes in `Window::on_event`.
- The views share each photo as one `Item`, a GObject in the grid's `gio::ListStore`, so a change made through one view shows in every other at once (`item.rs`, `views.rs`).
  The loupe steps through that store, and `Window::current` names the photos the Info pane shows and the culling keys act on, the photo of the loupe or of the active side of compare or survey while that view is in front of the pane in front, the active photo of the duplicates or the selected suspects of the quality view while that tab is, and the grid's selection otherwise.
  The duplicate and quality views take the grid's item of each photo it holds and make one for the rest, which the grid takes in turn as it lists the photo, so a window holds one item a photo and a cull in a tab never writes what an edit in the grid has replaced.
  The photos of the loupes, compare and survey keep their items in the same way while the grid lists another folder, so a rename reaches them there.
- A burst of the library's news is gathered for 200 ms, and the grid, the folders, the timeline and the duplicates or quality tab in front are then asked again on a worker, so a walk's thousands of changes cost a query every so often and never one each.

### Header bars

- There are two, so the sidebar reaches the top of the window and the tab bar spans only the main column.
- The sidebar header holds the start window controls and the pane switcher.
- The main header holds the sidebar toggle, an `AdwWindowTitle`, Before and After while a photo is edited, Undo and Redo, the Stacks toggle while the grid is in front, as accent's Drawing toggle shows while a PDF is, the primary menu and the end window controls.
  The toggle is always visible, so a hidden sidebar comes back without the keyboard, and the main header takes the start window controls while the sidebar is hidden.
- Undo and Redo sit left of the Stacks toggle, or of the primary menu while it is hidden, as a pair of buttons while the view in front has a history, the empty one greyed so neither moves under the pointer, as accent's do.
  In the loupe they walk the photo's edits (Undo and saving), and in every other view the window's history of culling and metadata writes (Culling), while a terminal in front has none.
  With a photo in the loupe that can be edited they stand there from the start, both greyed until its first edit, so Before and After never moves under a slider's drag.
  A click leaves the keyboard on the photos, where `Ctrl+Z` and `Ctrl+Shift+Z` do the same.
- Before and After sits left of Undo and Redo as an icon toggle while the Edit pane edits the photo in front, and shows and turns the split view of that loupe on and off as `Y` does, its tooltip naming it and its key (user decision 2026-12-19).
  It shows only while the photo differs from its baseline, or while the split view is on so it can be turned off, and `Y` with nothing to compare does nothing (user decision 2026-12-22).
- Both headers share one height, whatever the text size makes of the title.

### Sidebar

- An `AdwInlineViewSwitcher` in icon mode sits over an `AdwViewStack` of the panes, Folders, Library, Info and Edit.
  Each toggle has its pane's title as its tooltip, so the icons stay discoverable.
- Its width is dragged on the `GtkPaned` handle, from 280 px by default down to 200 px.
  A double-click on the handle puts it back at 280 px, and that is the width kept (`paned.rs`, after accent's).
  Every pane fits 200 px, as a row of buttons wraps onto another line and a toggle's padding narrows where the sidebar is too narrow for them, and nothing is cut at 280 px.
  At 200 px only the looks' names and the mixer's Saturation and Luminance are shortened, each with its name as a tooltip, while Auto Exposure and Auto White Balance read Auto Exp. and Auto WB at every width (Edit).
- A scroll over a slider in a pane scrolls the pane and never moves the slider, with a wheel and a touchpad alike, since one that passes under the pointer would change a photo unasked (user decision 2026-12-22).
  GTK offers no switch for it, so each slider has its own scroll controller taken off, as the geotag dialog's spin buttons have, while an `AdwSpinRow` turns its own off, a drop-down takes no scroll in GTK 4 and the status bar's thumbnail slider, in no scroller, still steps the size by the wheel.
- Below 760 sp an `AdwBreakpoint` hides the sidebar, which is the default sidebar beside a 480 px column.
  Above it the sidebar comes back as it was, at its dragged width, and `F9` still shows it in a narrow window.

### Folders

- The library's folders as a `GtkListView` over a `GtkTreeListModel` under one root row named after the library, after accent's Files tree, the root open and picked as a library opens.
- Each folder lists its photos after its folders, sorted by name as its folders are, each a row with its file name and an icon by its kind, and a RAW or a video carries the grid's badge.
  Names sort as GNOME Files sorts them, digits by their value and letters whatever their case, so `IMG_2.JPG` comes before `img_10.jpg` (`order::natural`).
  The rows come from the index, so a sidecar never shows, and the partners of a stack are rows of their own.
- A click picks its row on its release, as accent's tree acts, even the row picked already, and the arrow keys pick the row they move to.
- Picking a folder shows its photos and those of every folder below it but a hidden one in the grid, brought to the front, and Enter hands the keyboard to them.
  A click opens or closes the folder too, as in accent's tree, and a double click leaves it as its first click did.
  The root row never closes, so it shows no arrow, a click on it only shows the whole library and a key that closes a folder leaves it open (user decision 2026-12-16).
- Picking a photo, by a click or the arrows, shows it in the loupe while the loupe is in front and selects it in the grid otherwise, as a click in accent's tree opens a preview, and Enter or a double-click opens it in the loupe, as a double-click keeps accent's preview.
  A closed stack that hides the photo opens, and closes again as the next photo picked in the tree lies outside it, and a photo the grid does not list, of another folder or left out by the search, has its folder shown with the search emptied first.
- The selection follows the loupe's photo and the grid's folder while either is in front, as accent's follows the tab in front, so the row clicked keeps it until the tab in front changes or the loupe steps.
  Following opens no folder, so a photo whose folder is closed leaves no row selected.
- Each folder's rows are a store of their own, its folders spliced as the folders change and its photos as each listing of them lands, so a row that stays keeps its expansion and its selection.
  A rename reaches the rows at once, as it reaches the grid, since the index has the new names only after the watcher's news.
  A listing answered before that news holds the old names, so each gets its new one until the news has named the old one.
- A folder's photos are listed off the index on a worker each time it is opened, and again after each burst of the library's news while it is open, so only the open folders cost a query.
  A listing that only adds rows lands 25 of them a turn of the main loop, the first at once and the rest at idle priority, since GTK makes the widgets of the 200 rows around the view as they come, which held the main loop for 15 to 25 ms in one splice of 3000, while one that removes rows lands whole, so no row that stays leaves for a while.
  Its rows change only where the two listings differ, so a photo renamed to the far end of its folder leaves those between its two places alone.
  On a busy development server the tree drill opens a folder of 3000 photos in about 370 ms, most of it the query on a worker, and the chunks cut the longest the main loop is held meanwhile from about 65 ms to about 20 ms, where a splice of 25 rows takes 3 to 7 ms and the longest turns hold no splice.
  A row makes its menu only as it opens, since a popover made with each row held the main loop for 40 to 80 ms as GTK made the 200 rows around the view.
- A folder's arrow shows while it holds folders or photos, and until its photos are first listed.
- A photo the walk of a library elsewhere has listed and not yet read has its row already, by its name among the others and dimmed until its photo lands, so a folder's rows keep their places as the walk goes on (user decision 2026-12-17).
  Such a row picks nothing and opens no menu, as the index does not hold its photo yet.
- The folders are read again with the grid, after a burst of the library's news.
- A row's menu, by a right click, the Menu key or Shift+F10, holds Open in Terminal on a folder, which opens a shell in it, Open in Files in a library here, which asks the file manager on the session bus to show the folder (`org.freedesktop.FileManager1`) and opens it with the default app for a folder only where nothing answers there, since that default may be violetear (user decision 2026-12-22), and Hide from Grid, or Show in Grid on a hidden one, on every folder but the root, and is the photo menu on a photo, which it picks first, as the photo menu acts on the photos in front.
  The photo menu's Show in Files shows a photo selected in its folder, which is another act, so a folder's says Open.
- A folder hidden from the grid stays in the tree with its row dimmed, and picking it or a folder inside it shows its photos as any folder's (user decision 2026-12-16).
  Every listing of a folder above it leaves its photos out, the grid of a parent and of the whole library, the timeline, the map, the duplicates, the similar photos, the quality scan and Go to Photo.

### Library pane

- The smart albums sit over the timeline in a pane of their own and not under the folder tree, since a tree that grows with the library would push them out of sight, and both search the whole library where a folder picks a place.
- Picking an album or a span of the timeline picks the tree's root row and puts its search in the grid's search bar, shown for it, so the grid, the tree and the bar agree, and Enter hands the keyboard to the photos.
  A search typed since, or an album picked, takes the pick off the row it no longer matches.
  A folder picked while an album or a span is still picked empties their search and hides the bar, since they search the whole library where the folder picks a place, while a search typed stays with the folders picked after it.
- Smart Albums lists the config's albums in its order, each with a menu to rename or delete it, which Delete and a right click reach too.
  Save Search as Smart Album… (`win.save-search`, its `+` button and the palette) asks for a name for the grid's search, says Overwrite over a name an album holds as a preset's does (Edit), and a rename refuses a name another album holds.
  A deleted album comes back from the toast's Undo, and every change goes through the shell into `config.toml`, so a hand edit of the file shows in the list too.
- Timeline is a `GtkListView` over a `GtkTreeListModel` of years, their months and their days with each one's count, the undated last under No Date, which searches `taken:none`.
  It counts the photos as the grid shows them, a stack once while stacks show and every file on its own while they do not, a RAW without a capture time of its own on its JPEG's day, and counts again as the Stacks toggle moves (user decision 2026-12-16) or the burst gap changes.
  Each row's key is its span as `taken:` reads it, and each span's children are a store of their own, spliced as the counts change, so a row that stays keeps its expansion and only its count moves.
  The months and days are named in the user's language as GLib's `g_date_time_format` names them, a month in the form it takes alone (`%OB`).
  A click picks its row on its release and opens or closes a year or a month, as a folder's row in the Folders pane, and a double click leaves it as its first click did.

### Tabs

- The main column splits into panes as accent's does (`panes.rs`), each an `AdwTabView` + `AdwTabBar` nesting in `GtkPaned`s, the bar styled `.inline` and hidden only while the window has one pane holding a single tab.
  A double-click on the divider between two panes gives each of them half.
- The pane in front is the one the keyboard was last in, by a click into it, a press on its bar or a tab moved there, and its tab in front is what `Window::current`, the Info pane, the culling keys, the photo menu and the commands follow, while every other pane's tab in front is drawn as an outline, as accent's.
- The grid's tab is pinned, an icon at the start of the bar with no close button, since a library always has its grid, and a window keeps one, as accent's model holds one view of a vault's files.
- The loupe, Compare, Survey, the map, the duplicates or similar photos, the quality suspects and the camera are one tab each, opened in the pane in front, right after the grid's where that pane holds it, and reused by every photo opened or search run, as accent reuses its preview tab, and closing one lets go of what it decoded or listed.
- The loupe alone may be open once in each pane, as accent's preview tab is, so two loupes show two photos side by side.
  Split Right or its siblings on a loupe opens its photo in a second loupe in the new pane, where the arrows step on from it, and a photo opened from the grid shows in the loupe of the pane in front, else in the loupe last in front.
  Every other view stays one tab of the window, so the map stands beside the grid by moving its tab.
- Split Right (`Ctrl+\`), Split Left, Split Up and Split Down move the tab in front, or the one whose menu is open, into a new pane on that side, refused for a pane's only tab, and Move Tab Left and Right (`Shift+Alt+Left`, `Shift+Alt+Right`), Up and Down move it into the pane that way, splitting one off where there is none, the keyboard going along, after accent's keys.
  `F6` and `Shift+F6` give the next or previous pane the keyboard, as `GtkPaned` has them, and Close Tabs in Pane closes every tab of the pane in front but the grid's.
  A tab's menu holds Split and Move Tab, each to four sides, and Move to New Window.
- A tab dragged onto another pane's bar moves there, one let go on a pane's middle moves to the end of its bar and one let go on an edge splits the pane there, after accent's drop zones, and a pane whose last tab closes or leaves closes with it, the window keeping one.
- A loupe's tab let go outside every window, or Move to New Window on it, opens its photo in a window with no library (Opening a single file) and closes, as accent moves a tab into a window with no vault.
  Any other tab, a loupe of a library elsewhere or one whose photo has edits not saved stays where it is with a toast.
- A loupe's tab dropped into another window opens its photo there and closes in its own, on a bar, a pane's middle or an edge, which splits the pane, where that window's library or folder holds the photo or the window has no library (`Window::take_in`).
  A window with no library shows a photo of another folder with that folder in place of its own, as long as every edit made there is saved, and the start screen takes a tab anywhere on it.
  Every other tab dropped into another window goes back to its own with a toast, since a view reads its own window's library and one library never has two windows, and so does a photo with edits not saved or one the library there does not hold.
- A tab alone in its pane is not dragged, as `AdwTabBar` drags none that is.
  Each bar forgets the press a drag began with once the drag ends, since libadwaita's would take the next press for the same one and drag nothing.
- Terminals are tabs of their own, as many as are opened, at the end of the pane in front.
- Close Tab (`Ctrl+W`, `win.close-tab`) closes the tab in front of the pane in front, any but the grid's.

### Status bar

- A row under the main column, the main column's `AdwToolbarView` bottom bar as accent's, its text `.caption` and `.dimmed` with 6 px of padding.
- At its end it holds the zoom of the view in front, the loupe's or compare's active side's as "Fit" or "120 %" in tabular digits, so it never jitters, and the map's zoom level, while the grid shows a small slider of its cells' size in its place (Grid) and every other view shows nothing.
- The readout is the control that fits, so a click is Zoom to Fit, `Ctrl+0`'s, and a right click opens Zoom to Fit and Zoom to 100 % upward over a photo, the press taken whatever the view so it never reaches the window under the bar.
  On the map a click fits every place into view.
- A readout with nothing to say keeps its room, so the bar is one height in every view and the photo above it never moves as a video or the grid comes to the front.
- At its start a small line says how far the analysis pass has got, "Indexing… 1200/42700", the photos measured since it started of those it had to, as accent's says it of its files (user decision 2026-12-25).
  It comes up 160 ms after the pass's first batch, so a pass of one batch never shows it, and goes as the pass ends or its library closes.
  It has no Stop of its own, as nothing pauses the pass yet, and a narrow window cuts it at its end before it takes room from the slider or the zoom.
- In the line's place stands accent's Stop while a work that can be stopped holds the operation bar, so far a batch save, which keeps the photos already saved, and the download of content search's model, which keeps the files already whole.
  Beside the line it would read as stopping the pass, so the line gives way and comes back after it, and the bar is one height with either or neither.
  A batch stopped by it or by its dialog's Cancel takes it away at once, while the photos in flight are still being saved, and the palette offers Stop (`win.stop`) as long as the bar does.
- It fades with the rest of the chrome in focus mode.
- A scroller of the main column draws no line where it meets the bar, which Adwaita's undershoot draws while there is more below.

### Grid

- A `GtkGridView` of the folder's photos in capture order, under a `GtkSearchBar` that stays hidden until Find (`Ctrl+F`) shows it over the grid or Search Photos (`Ctrl+Shift+F`) brings the grid to the front with it from any tab, as accent's find bar and Search pane come up.
  Its text is a search (`Query::parse`) over the folder, asked again as it is typed, and a key pressed as the bar slides in reaches it, a BackSpace or an arrow too.
  While content search is on, a flat button under the entry offers the plain words typed as a search by content, as Photos That Show “dog on a beach”, and pressing it turns them into a `shows:` after the qualifiers, which stay as they are (`grid/offer.rs`).
  Down or Tab reaches the button from the entry, it takes no room while there are no plain words, and its press hands the keyboard to the photos as Enter does, or back to the entry where nothing is found.
  Enter keeps the search and hands the keyboard to the photos, and Escape there or in the bar, or its close button, hides the bar and shows the whole folder again, the query kept for when it shows again, as accent's find bar keeps its own.
- A query runs on a worker, and its answer is merged into the store by path, keeping each photo that stays as the same item, so a change, a removal or a walk's end changes only the rows it touches and never moves the scroll, the selection or the thumbnails.
- A search by content lists the closest match first, which it selects and scrolls to.
  Every view that steps through the grid follows that order, and leaving the search scrolls to the photo still selected.
  While the first search loads the text part the photos before stay shown under the operation bar, or a blank page in place of an empty one.
  Only one such search runs at a time, so of the words typed meanwhile the last are answered and no others.
  Photos the analysis pass gets to later take their places among the results, and neither the selection nor the photos on screen move for them.
  Over 50,000 photos the results showed about 0.9 s after the last key, the entry's own delay of 150 ms included, where the index alone took 0.16 s and a search by name shows after about 0.6 s (on AMCOMP at a load of 5 to 6 and under the cutoff of 0.07 that 0.05 has replaced, 2026-12-25).
- A cell is the thumbnail in a square, 168 px by default, over a strip with the stars, the colour label's dot in GNOME's palette and a pick's check or a reject's cross, and a rejected photo is dimmed.
  The strip sits under the photo, so it reads in the theme's own colours over any photo, and only a RAW or Video badge and an edited photo's pencil lie over it, on Adwaita's `.osd` pill.
  The badges and a stack's count sit on the corners of the photo as it is fitted into the square, so a landscape or a portrait carries them on itself and not on the empty band beside it.
  The photo itself takes the corner radius of the card it sits on, the 9 px libadwaita gives a grid's cell, here as in the duplicates and the quality view (user decision 2026-12-25).
  It is a `GtkPicture` whose margins leave it the shape the photo has in the square, so GTK clips it as it draws and no texture is made for it.
  Each cell's card, which the hover, a selection and the keyboard's outline are drawn on, hugs the thumbnail in the middle of its cell, since `GtkGridView` spreads its columns over the width and Adwaita would draw them on the whole cell.
  A click, the rubber band, the keyboard and a drop take the whole cell all the same, and cells keep 3 px between them, as GNOME's file chooser does, so selected neighbours stand apart.
- Thumbnails come from the shared cache for the cells GTK keeps, about thirty rows around the view with the columns held to what fits the width, asked for in batches of a thread per core, or of 64 from a host over ssh, on a worker that makes their textures too, one batch at a time, so a fast scroll leaves what it passed behind.
  Each batch takes the cells nearest the middle of the view once GTK has laid them out, so a jump fills the view before the rows around it.
  A photo of the batch on its way whose cell lets it go is dropped as its turn comes, before it is made, fetched over WebDAV or copied in a host's wave, unless a cell shows it again by then, and is asked for again once one does.
  A cell is tinted until its thumbnail lands, and a photo without one (a RAW that neither holds a picture rawler reads nor develops, a video GTK's media shows no frame of, or a damaged file) shows the broken-image sign, a video's only until its frame lands.
- While the walk of a library elsewhere reads the photos it has listed, a tinted cell after the photos holds the place of each one the folder will show, while nothing is searched, so the grid keeps its length as each lands and its last held place goes (user decision 2026-12-17).
  The places are a store of their own after the grid's under one selection, so no view steps onto one and a click neither selects nor opens it.
  A photo lands where its capture time puts it, unknown before its EXIF is read, and one that joins a stack takes no cell of its own, so only the cells already landed may move.
  GTK keeps the cell at the top of the view in place as cells land above it, so a grid scrolled to its top stays there while places are held, where it would otherwise follow a held place down.
  The last 256 photos scrolled away keep theirs, a quarter as many at the x-large size, so scrolling back is instant while the memory stays bounded.
- Ctrl+scroll, a pinch, `Ctrl+plus` and `Ctrl+minus` over the grid and the status bar's slider step the square through 96, 128, 168, 224, 296 and 384 px, a choice the config keeps as `grid_size`, so every window follows it (user decision 2026-12-19).
  A step scales the thumbnails the cells hold in its first frame, and where a cell outgrows the cache's size it holds, normal 128, large 256 or x-large 512 px at the display's scale, it asks for the next one, which for a video is made of its frame with the smaller one there until it lands (Architecture).
  On AMCOMP at a load of 7 to 9 (2026-12-19) a step drew its first frame in 10 to 30 ms on the generated library, and the step to 296 px, the first past the large size, showed its sharp thumbnails 165 to 246 ms after the step, each made anew in a cold cache.
- The column limit follows the width from an idle, as GTK drops a relayout asked for while it lays the grid out, which left a widened grid on its old columns until a photo was selected.
- Selection is multiple, with rubber-band, Shift and Ctrl, and the first photo is selected whenever an answer leaves none selected, so the culling keys always have one, while a selection `Ctrl+Shift+A` emptied stays empty as long as the grid shows any of the same photos.
  Enter or a double-click opens the loupe.
- A right click anywhere on a cell, beside its card too, or the Menu key or Shift+F10, opens the photo's menu (Photo menu).
- Stacks show as one cell each by default, the stack's top with its count on an `.osd` pill over the thumbnail's corner, and the header's Stacks toggle or `S` shows every photo on its own instead, a choice the config keeps as `stacks`, so every window follows it and the next start opens with it.
  A click on the count or Shift+S on the selection opens a stack in place, its photos after its top and every cell of it tinted, and closes it again.
  An opened stack stays open where another of its photos comes to its top, as one that lands closer to a search by content does.
  The grid keeps the stacks of its last answer, so opening or closing one lays the store out again without asking the library, and the loupe, compare and survey step through the store, which shows a closed stack's top alone.
- A config's `burst_gap_s` that is negative or NaN joins no burst and one too large for a `Duration` joins every shot of a camera in a folder.
- A folder without photos and a search without matches each say so in an `AdwStatusPage`, but while a library elsewhere is opening, whose photos are still on their way (Loading).
  A search by content that finds nothing says how many photos are not indexed yet, that the model is still downloading or that the library cannot be searched so, with the reason where the store of its vectors did not attach, and while the search is off the page has a button to Preferences in place of a toast at each key.
  The photos not indexed yet are counted with the answer itself, so the page never says that nothing matches while the pass has yet to tell of its first batch.

### Loupe

- One photo fitted to the tab until zoomed, decoded on a worker at the monitor's size (`decode::decode_scaled`), converted for the screen (`color::to_srgb8`) and shown as a `GdkMemoryTexture` in a `GtkPicture`.
  The two photos after it in the direction of the last step and the one behind it are decoded ahead, so a step lands at once, while a turn back lets go of what lay the other way (user decision 2026-12-19).
  The loupe holds those four previews at most, each about 87 MB at 2560 pixels with the linear copy the editor renders from beside its texture.
- A photo still decoding shows a stand-in where the photo will be drawn, to the pixel, at the zoom a step kept or fitted to the view, and as the view is resized too, so the loupe never sits blank on a large photo (`standin.rs`, user decision 2026-12-19).
  A camera's JPEG shows the preview filed behind it (MPF, CIPA DC-007, 1616 × 1080 from an a7C II) as sharp as that is, turned upright and in its own colour profile or else the photo's, which a worker reads beside the decode (`decode::preview`) and which takes the place of a blurred thumbnail at once.
  A HEIF's or an AVIF's is the largest thumbnail filed in it from 512 pixels on, 1616 × 1080 in a Sony's.
  Until that is read, and for a photo without one, the thumbnail the grid holds stands in, or else the one in the cache, which the same worker reads and never makes, drawn with a blur that fades away as the photo lands.
  A preview whose shape differs from the photo's by more than a hundredth is passed over, and so is a panorama's shot, a depth map or a gain map, which the file's index names as such.
  On eight cores of AMCOMP at a load of 13 to 31 (2026-12-26) a 24 or 33 MP JPEG opened with such a preview is clear after 0.05 to 0.2 s and one without shows its thumbnail from the cache after 0.1 s, where the view was blurred or blank for 0.7 to 1.5 s.
  The decode lands as soon as without a stand-in, after 0.93 s at the median of 64 openings each, though cairo, which the drills draw with, takes 79 ms in place of 13 ms to paint the first frame of a photo that fades out of a blur.
  In a library elsewhere only what this machine holds already stands in and nothing is fetched for it, which over ssh is the grid's thumbnail alone, since the cache names its copies there by what only the host knows of a file.
  A photo with none of them, and an edited one, which never shows as it was, wait blank and then with the spinner.
- A RAW shows its development as the engine renders it, since even an untouched RAW is rendered from its baseline, and its embedded picture stands in sharp after the thumbnail's blur until the development lands (user decision 2026-12-19).
  The loupe's store develops each RAW once its embedded picture has landed, a decode queued as any other, so the RAWs decoded ahead are developed too.
  One that holds no picture lands developed, so it is developed once, and the thumbnail's blur stands in for it until then.
  Stepping through 33 MP a7C II ARWs every 400 ms showed each development 93 to 242 ms after its step, keeping about three cores busy, on AMCOMP at a load of 22 (2026-12-19).
  A zoom counts the RAW's own pixels, and compare and survey show its embedded picture, or its development where it holds none or too small a one.
- Another file the core cannot decode shows as GDK reads it, else as its thumbnail, else as an `AdwStatusPage` saying why it cannot be shown yet, while GDK never reads a RAW or a video, which it would read whole.
- Zoom and pan follow accent's image tab, so `+` and `-` step a tenth, `Ctrl+0` fits and `Ctrl+1` is 100 %, Ctrl+scroll keeps what is under the pointer there, a pinch zooms between the fingers, and a drag moves a zoomed photo.
  A zoom counts the file's own pixels, 100 % being one of them to one of the display's, so a zoom past what the preview holds decodes the photo whole and swaps it in.
  It goes down to a tenth, or to the fit of a photo that fits only further out, where a zoom at or below that fit fits it, so zooming out always reaches the whole photo.
  A photo zoomed smaller than its view is drawn at the zoom's size in the middle of it, as an empty overlay as large as the zoom sizes it, since a picture alone would take the view's whole width or height whatever the zoom.
  The wheel is heard on its way down to the photo's scroller, since the scroller hears it first on its way back up and would scroll the photo by it wherever the photo fills the view.
  A side of the photo shorter than the view is centred in it, so its point stays put only once the photo fills that side, and a zoom keeps the point from where the centring had put it.
- Left and Right step through the grid's photos in its order, and Escape goes back to the grid with the photo selected there.
  A step keeps the zoom and the place, as Lightroom does, so the next photo shows the same point at the same zoom, counted in fractions of each photo's width and height as compare's linked zoom counts it, and a photo at fit stays at fit (user decision 2026-12-17).
  A step across a video keeps the zoom for the photo after it, and `Ctrl+0` or `Ctrl+1` pressed while the photo stepped to still decodes is the zoom it lands at.
  A photo opened from the grid or elsewhere starts fitted.
- A right click on the photo, or the Menu key or Shift+F10, opens its menu (Photo menu), while the primary button stays the pan's and the tools'.
- An edited photo shows in the loupe's photo view in place of its decode, as the engine renders the preview the loupe's store keeps in linear light, on one thread holding one `Pipeline`, so each stage's output is kept from one render to the next.
  The loupe puts its newest adjustments in a slot that holds one, which the thread takes whenever it is free, so a drag that outruns the renders skips to its latest values and never queues stale ones.
  Each render comes back as a `GdkMemoryTexture` with the histogram of its bytes, and an edited photo waits for its first render as a slow photo waits for its decode (Loading), so it never flashes as it was.
- `\` shows the original in place of the edit, a tap until it is tapped again, as in Lightroom, and a long press only while it is held, past GTK's long-press time (`gtk-long-press-time`, 500 ms by default) as a long-press gesture waits (user decision 2026-12-17).
  The original shows whole over the split view too, and a step to another photo shows that photo's edit.
- `Y`, or Before and After in the header, shows the original left of a vertical divider and the edit right of it in one photo, sharing the zoom and the pan, as Lightroom's split view does, with Before and After in the bottom corners (`split.rs`, user decision 2026-12-17).
  The render thread lays the two together in each render, the original through the edit's geometry and its correction of the lens's distortion alone, so both halves meet at the divider everywhere while the original keeps its own colours and light, and a drag near the divider moves it, where it stays while the split view is on.
- A zoom past the preview's pixels renders the part of an edited photo in view at full resolution through the same pipeline (Architecture), at the zoom's scale and never past one of the photo's pixels to one of the screen's, from the photo decoded whole on a worker.
  The render thread holds one pipeline for that part, which a slider's move keeps and a pan or a zoom makes anew, and the preview shows enlarged under the last part rendered meanwhile, and a zoom back to the preview lets go of the part and the whole decode, so their memory is held only while they are in view.
  The thread takes the preview's render and the part's by turns, and each part newer than the one shown lands at its own place, so a drag at 100 % shows the parts as they come with the histogram following.
  A part of a photo just cropped or turned waits for the preview's render, as the view is laid out for the photo before until that lands.
- A file another tool changed while the loupe holds its decode reloads at the zoom it has, and while its photo holds edits not saved a banner over the loupe asks first (`disk.rs`, user decision 2026-12-17).
  Reload decodes the new file and renders the same adjustments over it, and Keep Editing goes on with the old preview until the edit is saved or dropped, when the photo reloads, while a save meanwhile renders the file as it is on disk now with the edit, which the banner says.
  A photo's decode is stamped with its file's size and mtime, read as it is decoded, so the index's news of a change tells it apart from a rating, and an overwrite of ours is no news to ask about.
- Every loupe of the window hears of its own photo, in front or not, so one in another pane or behind another tab reloads, takes a new name and steps on as the one in front does.
  Compare and survey hear of a rename, a Move to Trash and a removal in the same way (`Window::step_on`).
  A photo of theirs that another tool saved over is decoded again at once, in compare at the zoom it has, with nothing asked first, as neither shows an edit.
  What each of the three holds is told from the file on disk by the store it decodes with (`Decodes::on_changed`).
  A photo they show that the grid does not list is asked for again with the library's news, and in compare as it is stepped to, so it takes a changed rating too.
  A photo another tool removes has each view that shows it step on as Move to Trash does (Deleting), in a window with no library too.
  A tool that saves by a rename over the file never leaves it missing by the time the library looks, and for one that takes the file away first the window waits a second and looks for the file again before its views step on.
  Where a rename of ours is asked for during that look, as an Undo that puts the file back, it looks once more.
  A photo with edits not saved stays until they are saved or dropped, so a file that goes never takes them along.
  Compare and survey keep such a photo meanwhile although the grid lists it no more, and compare keeps the one beside it too.
- The tools draw over the photo in the engine's own normalised points, so nothing is kept in screen pixels once a drag ends.
  The crop tool (`R`) shows the photo uncropped under its rectangle, thirds and handles, held to an aspect when one is picked, and a line drawn with the straighten tool, or with Ctrl in the crop tool, is made level or upright.
  A picked aspect is fitted inside the photo as that tool shows it, so under a keystone or a straighten it can come out a little smaller than the warped photo would allow, which stays so because the view would otherwise have to grow past the photo (user decision 2026-12-26).
  Heal (`Q`), clone and red-eye place a disc by click, a spot's source beside it, a drag moves the disc or its source, `[` and `]` size it and Delete removes the one picked.
- The loupe and each side of compare are one photo view (`viewer.rs`), and the loupe, compare and survey each decode through a store of their own (`decodes.rs`), told of each decode as it lands.
  A store lets go of the decodes of the photos its view has left, so one that has not started never starts and one running is dropped as it lands, and stepping fast never waits behind photos stepped past.
  It runs three decodes at once and queues the rest in the order asked, as each holds its photo's whole pixels while it reads them, about 100 MB for a 33 MP JPEG.
  Leaving the cores to the photo in front until it is sharp was measured and not taken, since on eight cores of AMCOMP at a load of 29 to 34 (2026-12-26) a 24 MP JPEG opened turned sharp in 0.9 to 1 s in place of 1 to 1.1 s, while of the steps at 400 ms one in ten was sharp before the next in place of nine in ten.
- A video plays in place of the photo view in a `GtkVideo` with its controls, through GTK's own GStreamer backend, and starts muted as it is shown, whether a step, a cull with Auto Advance or the grid brought it there (user decision 2026-12-17).
  Unmuting one, by its volume button or `V`, holds for the rest of the session with the volume it was left at, and Play Videos Automatically (Preferences, `autoplay_videos` in the config, on by default) turned off leaves each video paused on its first frame for Space.
  The video never takes the keyboard, so the arrows still step and the culling keys and the Info pane work on it as on a photo, while the loupe hands it the keys of its own, Space playing and pausing it, `,` and `.` seeking five seconds back and forward, Up and Down turning its volume a tenth and `V` muting and unmuting it.
  GTK's controls set a stream's volume to none as they show it muted, so a mute keeps the volume it had and an unmute at none comes back at full volume.
  A video seen before in the session goes on from where it was left, which is held in memory alone, and one that ended starts over.
  Its file is open only while it is on screen, opened as the video is mapped and let go as it is unmapped, so a step, the grid brought to the front and the tab closed all stop it.
  A video is never decoded, and a stream that fails says why in a status page in its place.

### Compare

- `C` in the grid or the loupe shows two photos side by side, as Lightroom's Compare view does, the select on the left and the candidate on the right, each over its name, stars, label and flag.
  With two or more photos selected the candidate steps through the rest of the selection, and with one it steps through the folder from the photo after it.
  Each side shows a stand-in until its photo lands, as the loupe does (Loupe), an edited photo's too, since compare shows each photo as its file is, but no video's, which lands as a small frame of it.
  A RAW's embedded picture, or its development at half its size, is laid out at the photo's size where the view has room for more than it holds, so it lands where its stand-in was, softer than the photo is.
- `C` in the duplicates or similar photos tab compares in place, the active photo with the rest of its group, and in the quality tab the selected suspects, or the one selected with the rest of the suspects as the grid takes its folder (user decision 2026-12-16).
  Compare then steps through a list of its own, which follows the tab as it lists its photos again, taking in the group's new photos or dropping those the tab no longer lists.
  Opened from the grid or the loupe it follows the grid's photos as it lists them again, or the selection's photos it still lists where it opened on a selection, and stays as it is where they hold neither side, as after a side's Open showed another folder.
  Compare in the menus and the palette is offered by the photos compare would step through, the active photo's group in the duplicates and the suspects in the quality tab.
- Zoom and pan are linked between the sides, so `+`, `-`, `Ctrl+0`, `Ctrl+1`, Ctrl+scroll, a pinch or a drag on one side brings the other to the same zoom and the same point, counted in fractions of each photo's width and height.
  Along an axis where one side's photo fits, the other's stays where it was, so a portrait beside a landscape keeps each panned along its own.
  Each side holds the zoom asked for to its own floor, so zooming out fits a large photo beside one held at a tenth.
  The Link Zoom toggle under the photos or `L` unlinks them, and linking again brings the other side to the active one.
  A zoom counts file pixels and decodes a photo whole past its preview, as the loupe's does.
- Left and Right step the candidate, Up makes it the select and the next photo the candidate, and Down swaps the two, as Lightroom's arrows do, and the Make Select and Swap buttons do the same.
- The culling keys act on the active side, outlined in the accent colour, which a click picks, or Shift+Left and Shift+Right for the left and the right side, and the Info pane shows its photo.
  Tab moves the keyboard on through the sides and compare's buttons and out of it, as everywhere (user decision 2026-12-15).
- A right click on a side makes it the active one and opens its photo's menu (Photo menu), whose Open shows the photo in the loupe's tab and leaves Compare open in its own.
- Escape goes back to the grid with the select selected alone, or to the tab compare was opened from with the select its active photo in the duplicates.

### Survey

- `N` with two or more photos selected lays them out to fill the tab, as Lightroom's Survey view does, in the rows and columns that show them largest for their average shape, with the last row centred (`survey::layout`).
  Each photo sits over its name and badges, decoded at the size its tile draws it, in whole steps of 256 pixels, and again as its tile grows past a step, and a reject is dimmed.
  A RAW's embedded picture smaller than its tile is laid out at the photo's size, as in compare (`decodes::laid`).
- The arrows and a click move the active photo, which the culling keys act on and the Info pane shows, its photo outlined in the accent colour as it is drawn, or where it will be drawn while it is on its way.
- `/` or the close button in each photo's corner drops it from the survey and from the grid's selection, and dropping the last one closes the tab.
- Survey follows the grid's selection as it changes, while survey is in front or as it comes to the front again in whichever pane it stands, keeping the active photo where it is still selected, so a survey of compare's photos stays until the selection changes, while an empty selection leaves it as it is.
  It holds and decodes only the photos it shows, so a photo dropped lets go of its decode.
- A right click on a photo makes it the active one and opens its menu (Photo menu).
- Enter or a double-click opens the active photo in the loupe, and Escape goes back to the grid with the selection as it is.

### Map

- Map (`Ctrl+Shift+M`, or `M` in the grid or the loupe) shows the located photos of the grid's folder and search (`Library::located`) on the bundled world map in a tab of its own, which follows the folder and the search as they change.
  The chord is accent's for its graph, and libadwaita's for its adaptive preview, a debugging tool that a window therefore keeps from opening where it offers no map (user decision 2026-12-28).
- Photos close together gather into one cluster by the 64-pixel squares of a grid laid on the world at each whole zoom level, so panning never moves a photo from one cluster to another (the core's `cluster`, which the phone's map shares).
  The grid sits a third of a square in from the world's corner and wraps around it, as the antimeridian, the prime meridian and the equator would otherwise part the photos on either side at every zoom.
  Each cluster is a marker with its best-rated photo's thumbnail, the first in capture order among equals, and a count of its photos on a dark pill.
- A marker steps off the cities' names its zoom shows by the least move that clears them all, so it covers none, going up before down where two moves are as short (user decision 2026-12-16).
  It steps off the markers placed before it too, taken in the order of their grid squares, so a marker that steps off a name stays off its neighbours and that order alone settles who steps aside (user decision 2026-12-17).
  It moves a marker's edge with its frame at most, and where no such move clears the names and the markers both it clears the markers alone, as a marker over another hides its photos where one over a name hides a word, then the names alone, and where nothing clears it stays on its place.
  The names are read with libshumate's `VectorReader` from the bundled tiles around the marker, so the map knows their points and the zoom each shows from, and each is the box libshumate keeps clear around it, its ink as wide and its text size as high with two pixels about it.
  libshumate does not say which names its own collisions hide, so a marker steps off those too, and a pan never moves it.
- Only the clusters on screen or within half a screen of it get a marker, and a marker whose photos did not change is kept, so a large library costs a few dozen widgets and a pan adds only the markers it brings in.
- A marker stands on the copy of the world nearest the view, so a cluster across the antimeridian shows on whichever side of it the view is, and the test for being on screen reckons the short way round.
  libshumate clamps a marker's longitude to ±180 and places it by that alone, so a marker past the antimeridian stands on it while its own layout draws its frame the rest of the way at the view's zoom (`map/pin.rs`), as the Geotag preview's dots do too.
  The menu the keyboard opens points at the frame, while GTK keeps a tooltip by the pointer anyway.
- A click on a photo's own marker, or Space on the one with the keyboard, selects it in the grid, where the Info pane and the culling keys act on it, and a double-click or Enter opens the loupe on it, or on the first photo the grid shows where a closed stack hides it.
- A click on a cluster of several photos, or Space or Enter on it, selects them and fans them out on the map, each a marker of its own in a small grid centred on the cluster's point, which reads as a contact sheet and stays compact where rings would grow wide (user decision 2026-12-19).
  A fan shows 16 markers at most, the last a "+N" one where the cluster holds more, which selects the photos the fan leaves out.
  The cluster's marker hides under its fan, which folds back as the map moves or zooms, as Escape is pressed or as another cluster fans out, and stays up while a cull or the library's news lays the markers out again.
  Space or Enter gives the fan's first marker the keyboard, and the arrows walk its markers row by row.
  A right click selects them and opens their menu (Photo menu).
  A marker whose photos are all selected is outlined in the accent colour.
- The map fits every place into view whenever the folder or the search changes, or places come where there were none, and then the arrows pan, `+` and `-` zoom, Tab reaches the markers and Escape folds a fan or goes back to the grid.
  A fit leaves out the widest gap between the places round the world, so places either side of the antimeridian are framed the short way across it.
  It has no zoom buttons, and `+` and `-` step to the next whole level, as a fit and the clusters reckon in whole levels where libshumate's own step is a fifth of one.
  A press while a step's animation runs goes on from the level it is headed to, the step taken as running for as long as its animation takes, since libshumate declares `animation-completed` with a marshaller for an argument it never passes.
  A fit and Show on Map go no closer than zoom 12, where the world still draws a coast or a name, while the map zooms on to 18 so photos close together still part (user decision 2026-12-15).
  It never zooms out past where the world fills the view's height, by keys, the wheel, a pinch or a fit, and a taller window zooms it in to there, so the world never shows smaller than the view.
- A folder without places says so in an `AdwStatusPage` that offers Geotag from GPX….

### Duplicates and similar photos

- Find Duplicates… and Find Similar Photos… in the primary menu look through the whole library on a worker and list the groups in one tab, newest first, each a row of its photos with their names, their folders on a line of their own and their sizes, and for similar ones how many bits each lies from the group's first.
  A `GtkListView` holds the groups, so only the rows on screen hold tiles, and a row shows its first 24 photos over a Show 24 More button, which shows the next 24 of the group, so a timelapse of thousands of alike frames stays one row (user decision 2026-12-16).
  A group keeps the photos Show More brought in while a find lists any of them again.
  In a library over ssh the host reads and hashes the duplicates, while over WebDAV Find Duplicates… is not offered, as it would download every photo.
- The arrows, Home and End move the active photo, outlined in the accent colour, over every photo a row shows, Left and Right through a group and on into the next, Up and Down to the group before or after, and the culling keys act on it.
  Enter or a double-click opens the active photo itself in the loupe, as the Folders pane opens a photo, its folder shown in the grid where the grid does not list it.
  A right click on a photo makes it the active one and opens its menu (Photo menu).
- Reject All but the Best, the button over each group or `B` for the active photo's, keeps the group's highest rated photo, of those rated alike the largest file and of those alike in size the oldest, and rejects the rest through the culling's writes, with Undo in the toast (user decision 2026-12-15).
- The groups are looked for again after each burst of the library's news while the tab or compare opened from it is in front, and otherwise as it comes to the front, since each find lists the whole library.
  One find runs at a time, so news during a find asks once more as it lands, and only the rows from the first group that changed on are laid out again, the active photo kept where it is still listed.
  A first find shows a spinner's page, and one over groups shown leaves them there and holds the operation bar once it has photos to read.
  A find whose photos keep their paths, sizes and mtimes, as after a cull, which writes only sidecars, takes the last find's groups again without hashing or comparing anything, unless a similar find's distance changed or the analysis pass measured a batch since.
- While the analysis pass still measures photos a banner counts them, and the similar photos are looked for again once it is done with a batch the last find did not see, since only a measured photo has a pHash, while duplicates need no pass.
- A library without groups says so in an `AdwStatusPage`, and Escape goes back to the grid.

### Quality

- Find Blurred or Badly Exposed… lists the quality scan's suspects of the grid's folder or of the whole library, picked in a toggle group, as tiles in a `GtkGridView` with each reason as a chip in the warning colour, and the thresholds stay in the config's `[quality]` table.
  Each tile keeps 3 px from its neighbours, as a grid cell does, so selected neighbours stand apart.
- The scan rejects nothing itself, so a suspect is only ever rejected by the user's own key or button.
  The suspects are selected as the grid's photos are, with the pointer, Shift, Ctrl, `Ctrl+A` or Select All, and Reject Selected or `X` rejects them through the culling's writes, with Undo in the toast.
  The first suspect is selected as a scan leaves none selected, so the Menu key and the culling keys have one, while a selection `Ctrl+Shift+A` emptied stays empty as long as the tab shows any of the same suspects, as in the grid.
- A right click on a suspect opens the menu of the selection where it is part of it, else of the suspect alone, selected as a click would (Photo menu).
- The culling keys act on the selection, the Info pane shows it, `C` compares the selected suspects (Compare), and Enter or a double-click opens a suspect itself in the loupe, as in the duplicates.
- The scan runs again after each burst of the library's news while the tab or compare opened from it is in front, and otherwise as it comes to the front, as the duplicates are looked for again.
  Its answer is merged into the list by path as the grid's answers are, so the selection stays, and a banner counts the photos the analysis pass has yet to measure until it is done, when the scan runs again if a batch landed since it last ran.

### Culling

- Lightroom's keys cull the grid's selection and the photo of the loupe or of compare's or survey's active side, where `0`–`5` set the stars, `P` picks, `X` rejects and `U` lifts either, and `6`, `7`, `8` and `9` give the red, yellow, green and blue labels.
  Purple and no label come from the Info pane.
- A closed stack's top stands for its partners, so a culling key or an Info edit of it reaches the RAW beside its JPEG too and both sidecars say the same, as darktable and Lightroom each read their own.
  The other shots of a burst are left as they were, as in Lightroom, where a key on a closed stack acts on its top alone, since each shot is a photo of its own.
- A culling key or an Info edit in the duplicates or quality tab, or in compare opened from one, reaches each RAW+JPEG partner of the photos it acts on, the files of their folder that share their stem, whatever the grid shows (user decision 2026-12-16).
  A partner the tab lists itself is culled only on its own, so the best a group keeps stays as it was.
  Edit RAW+JPEG Partners Together (Preferences, `cull_partners` in the config, on by default) turns that off, so such an edit acts on its photos alone.
  An Info entry written as the pane moves on goes by the tab it was typed in, whichever is in front by then.
- Stars given to a rejected photo lift the reject and a reject takes the stars, since a sidecar keeps both in `xmp:Rating` as darktable writes it.
  A reject lifted with `U` therefore leaves the photo unrated, as in darktable, and the window's Undo is the way back to the stars it had (user decision 2026-12-15).
- An edit shows on the photo at once and is written through `Library::edit_meta` on the window's one writer thread, in order, so a slow disk never holds up typing and two quick edits of one photo land as they were made.
  The write carries the fields the edit changed alone, so another tool's change to the photo's other fields stays and shows on it once the write lands.
  A write asked for while a rename or its Undo is on its way finds the photo under the name the rename leaves it, since the writer makes the rename first.
  A write that fails puts the photo back and says why in a toast, and the window waits for the writes on their way as it closes, opens another library or quits, and stays responsive meanwhile (`Window::once_written`).
- An edit of several photos says what it did in a toast with Undo ("Rated 12 photos 3 stars"), which writes back what each held before.
- Every culling and metadata write is a step of the window's history (`history.rs`), a rating or a flag, a label, an Info pane edit, a place cleared, a geotag and a batch rename, which Undo and Redo walk wherever the loupe is not in front.
  A window with no library has no grid to walk them in, so its loupe walks them too, once its photo has no edit left to undo or to redo.
  A step is the pair of writes that put the fields it changed back and forth over what the photos hold by then, so a change another tool made since to any other field stays, the same writes a toast's Undo makes, so a toast's Undo is the history's Undo of its step, and one made before others is undone with no redo, as the steps after it start from what it left.
  The history keeps a hundred steps, a new step drops those undone before it, and every step goes with the library it was made in.
- Auto Advance (Preferences, `auto_advance` in the config, off by default) shows the next photo after a culling key in the loupe, steps compare's candidate on after one on the candidate, and moves survey's active photo on to the next (user decision 2026-12-17).

### Deleting

- Delete, or Move to Trash… in a photo's menu and the palette (`win.trash`), asks "Move 3 Photos to the Trash?" in an `AdwAlertDialog` and then moves the current photos to the Trash through GIO, each with its sidecar and a RAW with Lightroom's `<stem>.xmp` where it is the RAW's (`trash.rs`, user decisions 2026-12-16).
  One toast says how many went and a file that fails says why in a toast of its own, and there is no Undo, as the Trash is the way back.
- The question says how many of the photos have edits not saved, which go with them, since an edit is written nowhere until it is saved, so the user can cancel and save first.
- A closed stack's cell takes every photo of its stack while Delete Whole Stacks is on (Preferences, `trash_stacks` in the config, on by default) and only its top while it is off, and with every photo shown on its own Delete takes the selected photos alone.
  The duplicates and quality views show photos and not cells, so there a photo goes alone.
- A file GIO cannot trash, as one on a system mount such as `/tmp` or in a sandbox without a trash portal, comes up in one "Delete Permanently?" question that says it cannot be undone, as accent's Delete does (user decision 2026-12-16), so such a photo is asked about twice.
- The main column hears Delete once the view in front has let it by, in the grid, the loupe, compare, survey and the duplicates and quality views, so a text being typed into, a loupe tool and the Edit pane keep it for their own, removing a disc or a curve point and resetting a slider.
- Every loupe that shows a photo gone then shows the next one, or the one before it at the end, and the grid selects the photo after the last one gone, as the watcher's news removes their rows.
  With no photo left the loupe in front gives way to the grid, while one behind it and one in a window with no library, which has no grid, keep the photo they decoded.
  Compare steps its candidate on, or makes the candidate the select where the select went, and survey drops their tiles, both in front or not.
  Compare's tab closes once no second photo is left and survey's once none is, and the view it gives way to comes to the front only where the tab was in front itself.
- A library elsewhere has no Trash of the desktop's, so there Delete asks one question, as accent's remote vault does.
  On a host or a plain WebDAV server, which keep no trash, it is "Delete Permanently?", while on a Nextcloud that keeps one it is "Move 3 Photos to Nextcloud's Trash?" (Nextcloud).
  It names the photos, with Delete Whole Stacks on the other photos of their stacks, and says that the place has no trash or that Nextcloud's Deleted files gives them back, and its toast says "Deleted 3 photos" or "Moved 3 photos to Nextcloud's trash".

### Info

- The current photo's metadata to edit over its details to read, its name heading the pane over its folder.
- Stars, colour label and flag are flat `AdwToggleGroup`s in that order, and the title, caption, tags and copyright are `AdwEntryRow`s, saved on Enter or as the keyboard leaves them, the tags written comma-separated as `a/b` paths.
- Copyright stands below the tags suggested and shows the photo's own EXIF's where its sidecar holds none, so emptying the entry takes the sidecar's away and the EXIF's shows again.
- While a tag is typed, the library's tags with a word that begins with what stands after the last comma show in a list under the entry, the one on most photos first and at most eight of them (`complete.rs`).
  A part of a nested tag counts as a word too, so `be` finds `places/beach`, and a tag the entry holds already is left out.
  Down and Up pick one and Enter or a click takes it and goes on after a comma, while Enter with none picked saves what is typed and Escape closes the list and keeps it.
  The keyboard never leaves the entry, and the tags are read once as it comes there, so no keystroke waits for the library.
- The details are a grid of names and selectable values under Photo (taken, size, file size), Camera (camera, lens, focal length, aperture, shutter, ISO) and Location (coordinates and altitude), each only where the file or the sidecar says it.
  Tab passes the values and the photo's name, where GTK would select their text, while a click still gives one the keyboard for `Ctrl+C`.
- Show on Map brings up the map close on the photo's place, and Clear Place takes the sidecar's place off, with Undo in the toast (`place.rs`).
  A place in the photo's own EXIF cannot be cleared, since violetear never writes into a photo, so the button says why it is off where only the EXIF holds one, and the EXIF's place shows again once the sidecar's is gone.
- Under the Tags entry stand the tags suggested for the photo by what it shows, each a flat button with a plus that adds it, and nothing is written before one is pressed (`suggest.rs`, user decision 2026-12-25).
  The tag lands as the pane's other edits do, also on the partners of a closed stack and as one step of the history, after what is typed in the entry and not saved yet.
  A click leaves the keyboard where it was, while Enter or Space hands it on to the next suggestion and from the last one back to the entry.
- They are there for one photo alone and while its library has content search on, and without any they take no room.
  The words among them come in the first of the desktop's languages, and in English where it names none.
- A photo's suggestions go at once as another one is shown, while the room they took stays until the new ones are known.
  The details under them therefore stand still while the photos are stepped through and move once at most after the last step.
- They are asked for on a worker once a photo has been shown for 150 ms, and again as its tags change, as vectors land while it has none, once the pass has made them all or as content search goes on or off, but only with the pane in front, since the index may be held for 170 ms.
  Each question waits for the sidecar writes before it, as the index has the photo's new tags only then.
  In a library of 50,000 photos they show about 160 ms after a step and 310 ms after the first one behind a write (AMCOMP at a load of 7, 2026-12-25).
- With several photos current it shows what they share, says Mixed where a text differs and writes an edit to all of them, a tag added or removed going onto or off each, so the tags they do not share stay.
- An edit still in an entry is written to the photos it was made for before the pane moves on to others or the window closes.

### Edit

- The Edit pane edits the loupe's photo while the loupe is in front with its preview decoded, and says so in a compact status page otherwise, while a RAW's says it is being developed and a video's that videos are never edited.
  For a RAW it says in Overwrite's place that a RAW is never overwritten.
  `D` in the loupe brings it to the front with the keyboard on its first control, and Escape there hands the keyboard back to the photo.
- The histogram of the latest render heads it over Auto Exposure and Auto White Balance and a strip of the built-in looks, while Before and After, which turns the loupe's split view on and off, sits in the header (Header bars).
  Auto Exposure and Auto White Balance sit side by side at one width as Auto Exp. and Auto WB, one line tall as the looks' toggles, their full names their tooltips and what a screen reader says (user decision 2026-12-22).
  What red, green and blue all reach is drawn in the text colour and each channel's rise above it added over the others, so a grey photo's histogram reads grey as Lightroom's and darktable's do.
  With two loupes open it is that of the loupe whose photo the pane edits, as the lens found is, while an edit shows in every loupe on its photo.
  Collapsible groups after Lightroom's Develop panel follow, White Balance, Light with clarity, Color with the HSL mixer, Curve, Detail, Lens Correction, Geometry and Retouch, and the presets, Save As…, Reset All and Overwrite… end the pane.
- Each group starts shut, and its header holds a Revert that shows only while the group differs from the photo's baseline, as Reset All shows only while anything does.
  The Revert fades in where its room is kept, so a slider's first drag never moves the slider under the pointer.
  A shut group still counts towards the pane's width, so opening one never widens the sidebar.
- The looks are toggles, each on while the photo holds every value it sets, so several can show at once, and core's `develop::looks` both lays a look and tells whether a photo holds it.
  A look is laid on as one step in place of the looks on, so looks tried in turn never pile up.
  A second click takes it off again as a step of its own, putting back only its values as they were before it was laid, or the photo's baseline where it came on by hand, and keeping every edit made since.
- A slider shows its value beside its name and resets to the photo's baseline on a double-click of either, or on Backspace or Delete while it has the keyboard.
  One table holds every slider's step, name, range, unit and the adjustment it reads and writes, so a new adjustment is one entry.
- The curve editor draws the engine's own spline over its channel's histogram.
  A press on a point drags it and a press elsewhere adds one, while a double-click or a drag off the editor removes one, and Page Up, Page Down, the arrows and Delete do the same from the keyboard.
- Lens Correction names the photo's LensFun profile, which its switches need, or says there is none for the lens, while its vignetting amount works on any photo.
  The render thread makes each photo's pipeline with the lens and the distance its EXIF names and looks the profile up then.
- Geometry holds the quarter turns and mirrors, the crop's aspect and the crop and straighten tools, and Retouch the heal, clone and red-eye tools with a new disc's size and every disc's feather.
  A held aspect follows the crop the way round a turn or its undo leaves it, and a disc is drawn at the photo's scale where it lies, which a keystone changes away from the centre.

### Undo and saving

- Each photo's edits live in memory with undo and redo, which `Ctrl+Z`, `Ctrl+Shift+Z` and the header's pair walk while the loupe is in front, and survive a step to another photo and back, while a photo with edits not saved shows a pencil over its grid cell.
  A RAW's baseline is no edit, so an untouched RAW shows no pencil and holds nothing unsaved, and Reset All puts a photo back to its baseline (user decision 2026-12-19).
- A slider's drag is one step, as the pane holds the step open while a press is down and ends it a double-click's time after, so a reset by double-click joins the press before it.
  A step that ends where it began is none, as a slider, the crop or a disc dragged away and back, and what was undone before it can still be redone.
  A drag on the loupe's tools is one step too, a disc placed by a press included with the drag of its source that follows.
  A text being typed into keeps `Ctrl+Z` for its own typing, while an entry of the Info pane with none to undo hands the chord on to the window's history, as a click may have written what it says, and `Ctrl+Shift+Z` goes the same way.
- Closing the window, quitting and opening another library ask first in an `AdwAlertDialog` while edits are not saved.
- Save As… (`Ctrl+Shift+S`) saves the loupe's photo, or the one photo in front with its edits where the loupe is not, asking for a name, a folder and how to save, and saves on a worker, and the photo then holds nothing unsaved until it changes again.
  It offers the photo's own name in a folder `edited` beside it, made by the first save, and a folder picked is offered from then on in its place.
  A photo inside an `edited` folder is offered that folder itself, as on the phone, and in a photo's own folder its name comes with the first free `-1`, `-2` and so on, which a batch's template takes over from its first photo.
- Where a file a save would write is there, or its sidecar, the dialog's button reads Overwrite and the save writes over both without asking.
  The save is planned on a worker for the folder, the name and the format the rows say, and only that plan lets it write over a file, so a click before the plan lands writes over nothing.
  Save As refuses a name and a folder that are the photo itself and says that Overwrite Original saves over it, while a batch plan names such a photo in the error colour and never writes it.
- A save that makes its folder inside the library hides it from the grid as it starts, so the default `edited` never doubles the grid, and its toast says so (user decision 2026-12-16).
  One into a folder that is there already leaves it as it is.
- Overwrite Original… asks first and drops the photo's edits once the file holds them, and it is offered only for the formats violetear writes, so never for a RAW.
- Copy Edits and Paste Edits (`Ctrl+Shift+C`, `Ctrl+Shift+V`) carry the adjustments from one photo onto the loupe's photo or the grid's selection, leaving out the spots and the geometry, which belong to the photo they were placed on.
  What lands is what differs from the baseline of the photo they were copied from, laid over each photo's own, so an untouched RAW's contrast neither reaches a JPEG nor leaves a RAW (user decision 2026-12-19).
- A preset holds the same, saved by name from the Edit pane into the config's `presets`, and Apply a Preset to the Selection… lays one, or none, onto the grid's selection and saves the photos into a folder, a bar below the dialog's page counting them, in sight however short the window is, and a toast saying how it went.
  Where a preset is saved, an edit preset from the Edit pane or an export preset from a save's dialog, or a search as a smart album, the button reads Overwrite while the name typed is taken, as Save As's does, and up to five names taken that hold what is typed are offered under it, to pick by Down and Enter or by a click (user decision 2026-12-22).
  A preset applies as on any photo, its values as they stand, while none saves each photo at its baseline.
  Its Cancel stays as the batch starts and stops the batch once the photos in flight are saved, while Escape closes the dialog and leaves the batch saving with the window's operation bar counting the photos, whose Stop stops it the same way.
  The toast then says how many photos were saved before it stopped.
- Save As and the batch dialog share their rows (`edit/export.rs`), an export preset to start from, the format and a JPEG's quality, the size, what metadata goes along and a watermark's text, corner, opacity and colour.
  The size is the original's, a long or a short edge in pixels or a box to fit inside.
  A save with a preset picked is in sRGB, and one with None keeps the original's colour space.
  Save As says so under the preset while one is picked for a photo in a space of its own (user decision 2026-12-26), as `export::own_space` reads it on a worker the way a save does, while the batch dialog says nothing, since the index holds no photo's space.
- Picking an export preset fills the rows, which stay editable, and None puts back what a save does without one.
  Each dialog starts at the export preset the library's last save picked, kept for that library in the state directory beside its recent photos and not in the config, or at None where that preset has been deleted since (user decision 2026-12-22).
  Save as Preset… keeps the rows in the config's `export_preset` tables in place of one of the same name, and Delete asks first, since a toast's Undo would lie out of reach behind the dialog.
- The batch dialog adds the preset's name template, `{name}` without one, and under it the name the template gives the first photo, planned on a worker as it is typed, or in the error colour why it gives none.
  What the names are made from is read out of the photos once while the dialog is open (`export::NameFields`), and each plan looks only for the files that are there.

### Import

- An `AdwDialog` (`Ctrl+Shift+I`, `win.import`) lists the cards and cameras mounted in an `AdwComboRow`, a card being a mount with a `DCIM` folder and a camera one that gvfs mounts through gphoto2, read through its FUSE path.
  The row's folder button adds any folder, its `DCIM` taken where it is a card's root.
- A card or a camera mounted while a library is open is offered in a toast with Import…, or listed in the dialog where it is open.
  A Sony camera in PC Remote mode holds nothing to import, told by its USB product id among those libgphoto2 lists for that mode, so its toast offers Open Camera in place of Import….
  That toast comes as udev tells of the camera or as gvfs mounts it, whichever is first and once each time it is plugged in, and udev's word waits up to three seconds for gvfs's mount, which Open Camera lets go of.
- The source is scanned on a worker, and the template entry, the config's `import_template`, is planned from that scan once typing pauses for 300 ms.
  One plan runs at a time, since a plan hashes every photo the library may hold already, and the scan keeps those hashes for the next.
- Where the template names no file, why shows under the entry in the error colour.
- The plan lists every photo with where it goes in a `GtkListView`, a duplicate dimmed beside the file the library holds or the copy the plan makes of its twin, and a suffixed name marked Renamed, and a line under it gives the size of the copies and counts those renamed and the duplicates, as the button counts the copies.
- Move Photos (`import_move`) deletes each source once it is copied, so its first press asks again in the dialog itself, the button turning destructive and a warning taking the place of the counts under the list, and any change takes the question back.
  Into a library elsewhere it is not offered, so an import over a link deletes nothing, while the rest of the dialog is as here.
- The header bar holds Cancel at its start and Import at its end, as Rename's does, in place of a close button and a button under the list (user decision 2026-12-17).
- Import keeps the template and the mode in the config and runs on a worker under a progress bar of the bytes copied, the dialog staying up until it is done.
- Escape, Cancel, closing the window and quitting during a run all ask first in an `AdwAlertDialog`, Stop the Import?, whose default and close response is Keep Importing (user decisions 2026-12-15).
  From the dialog its Stop Import stops the copies on their way and closes the dialog once they have stopped and taken their temp files away, even where copies failed, and from the window its Stop and Close closes the window after the dialog.
  A window never closes under a dialog, since libadwaita turns its close into a close attempt of the dialog in front from within the window's `close-request`, so the dialog tells the two apart by whether that emission is running (`g_signal_get_invocation_hint`).
  What the closing window asks about (Terminal) is asked after Stop and Close and before the run stops, so a Cancel there leaves the import running and the window open.
- A toast says what was copied, skipped and failed, and the dialog closes, or stays with each failed photo listed with why in the plan's order and Close in place of Import.
  A link that breaks off ends the run the same way, the photos that arrived counted and the others listed, and a second import skips the ones there.
- The library's watcher sees the copies land, so the index is never told.

### Camera

- The Camera tab (`camera/`) tethers a Sony Alpha in PC Remote mode (user decisions 2026-12-17), opened by Camera in the primary menu (user decision 2026-12-25) and the palette and from the toast a camera raises as it connects, for a library here alone, since its shots land in a folder of it.
- It looks for the camera on USB, lets go of the mount GNOME's gvfs made of it, which would hold its interface, and starts a session on a thread of its own.
  Meanwhile its stage says it looks and connects beside a spinner, and where it finds no camera or loses one it says why with Try Again.
- The stage fills the tab and names the camera until its live view comes, above a strip of its settings (user decision 2026-12-17).
  The session's thread fetches and decodes the frames while the tab is in front and leaves only the newest for the main loop to show, so a busy window skips frames and never queues them.
  The live view pauses while the tab is behind another, a shot is fetched or FTP Transfer is on, and a connected camera that gives none shows each shot on the stage as it lands.
- The strip offers ISO, shutter speed, aperture, exposure compensation and focus mode, each a dropdown of the choices the camera lists, which it follows as they change with the lens and the mode, and a setting the camera alone may change is greyed out.
  In a window too narrow for it the strip scrolls sideways, as a second line would take its height from the live view.
  A value picked shows beside a spinner until the camera reports it, since a setting can take seconds, and after five seconds the strip goes back to what the camera says with a toast.
  Only a setting's newest pick waits those five seconds, so a later pick or the camera taking the value ends an earlier one's wait, and the toast names both values, as "The camera kept Aperture at f/5.6 instead of f/5".
  A dropdown pops its list up with the choice selected in its middle, as near as the list's ends allow, and the keyboard on it (user decision 2026-12-23), where GTK would leave the list at its top, so the strip scrolls the popup's own list there before its first frame is painted.
- Under it the session's shots stand in a row as they land, the newest last and scrolled into view, and a click opens one in the loupe, while a new session starts a row of its own.
  An original that took its small copy's place shows in that one's tile.
- A bar at the bottom names the camera connected and says whether over Wi-Fi, shows the folder shots land in, the grid's when the tab first opens or another of the library chosen through its button, and holds Shoot (`F12`, Lightroom's key for it), which works while the camera is connected.
  It neither counts the shots nor names the last one's path (user decision 2026-12-23), since each tile of the row gives its path as a tooltip.
  Where its texts would be cut to a letter or two, as in a narrow window, it takes a second line for Shoot, and since the length of a text decides nothing there, the live view keeps its height as the texts change.
  Focus (`Shift+F12`) presses the shutter halfway and holds it as Shoot does, and both say No focus in a toast at once where the camera found none.
- A click on the live view focuses at that point (user decision 2026-12-23), as Focus does otherwise, while a click on the bars beside the image does nothing.
  The camera's AF frames stand over the live view as thin rectangles that follow each frame, white at first and green once a press of the shutter, here or on the camera, found focus, until one finds none or the point is cancelled.
  The camera holds the point, so Shoot and Focus work there too, and meanwhile a round button with a cross in the live view's corner, Let the Camera Choose the Focus, hands the choice back to the camera's own focus area.
  Of the clicks made while the camera still focuses only the newest counts, and a toast says where the camera is set to manual focus or takes no focus point right now.
- FTP Transfer in the bar turns the FTP receiver on (user decision 2026-12-17), so the camera's Auto FTP Transfer sends each shot over the network with or without a camera on USB.
  While it is on the stage shows a page of its own in place of the live view, whose strip goes too (user decision 2026-12-24), since the camera does only one of the two at a time.
  The page gives what the camera's Server Setting asks for, this computer's address, the port, the user, the password, Secure Protocol off and Passive Mode on.
  The address is that of the network this computer is on over Ethernet or Wi-Fi, also while a VPN holds the default route, and on several such networks each address stands there, the default route's first.
  It also says that a firewall has to let the ports in, which kept a first transfer from working, and that plain FTP sends the password and the photos unencrypted.
  As the camera sends, the page turns to the files on their way with how much of each came, the rate of all and how many photos came so far, a RAW+JPEG pair being one, under a bar that only moves as the bytes do and shows no percentage.
  A file that came stands until another takes its place, so nothing flickers between two, and at the end the page says how many photos came and shows the details again.
  Try Again, Reconnect and Connect over Wi-Fi… are not on it, as the camera answers none of them meanwhile, and the session stays up behind it.
  Turning the switch off brings back what the stage would show otherwise, the live view or why no camera is connected.
  Camera and Connect over Wi-Fi… turn it off as well, but not while a file is coming in, which a toast says.
  The password is made once and kept in the keyring for the whole app (user decision 2026-12-24), so it is typed on the camera a single time.
  A keyring that is missing, refuses or stays locked says so once, and the password then lasts until violetear quits, while a failed lookup never writes over one the keyring may still hold.
  Its shots land in the folder and by the template a USB session's do, `{seq}` counting from the first free number since the switch went on.
  A port another program holds turns the switch back off with a toast.
- Connect over Wi-Fi…, in the palette and beside Try Again, opens a dialog for a camera on the network (user decisions 2026-12-19), which says to turn PC Remote on with Access Authen. on and to take the USB cable out, as the camera answers over Wi-Fi only then.
  It asks for the camera's IP or MAC Address and the User and Password its Access Authen. Info shows, the password in a row that masks it, with Remember on by default, and never reads them from a file or the environment.
  The address is typed or picked among the cameras logged in to before, which logs in with the password the keyring keeps or asks for it where it keeps none.
  The trash button on such a camera's row forgets it at once with its key and its password (user decision 2026-12-23), as the one in Preferences does.
  What the dialog says, as Logging in… or why a login failed, stays in view below the rows however many cameras are listed.
- A MAC address, which Access Authen. Info shows, reads with colons or dashes in either case and names the camera in one form, lower case with colons (user decision 2026-12-23), so that the config, violetear's known_hosts and the keyring find it again.
  It is found at an IP address anew each time the key is read or ssh logs in (`violetear_camera::mac`), so Reconnect finds a camera that came back at another address.
  The kernel's neighbour table (`/proc/net/arp`) names the address of a device this machine talked to lately, and where it names none that answers, one empty UDP datagram to each address of the networks this machine is on over Ethernet or Wi-Fi, a /24 around its own address at most, has the kernel ask each by ARP while the table is read again for two seconds.
  A network whose address a bridge holds is among them where a port of the bridge is such an Ethernet, while a VPN and the bridge of containers or virtual machines alone are not.
  The table keeps an address for a while after its device left, so an address is taken only once the camera's SSH port answers or refuses there within a second, which only the camera holding that address now does, as a connection to an address the table names goes to the MAC it names.
  An address that missed that second is tried once more before the search gives up, as a camera on a busy network can answer late.
  Where none is found the dialog says that the camera may be asleep or on another network, and the key is checked as for any address, since a MAC proves nothing about who answers.
- Connect reads the camera's key, and on a first connection shows its SHA256 fingerprint on a page of its own to compare with the one under Access Authen. Info, going on only once Trust and Connect confirms it.
  A key other than the one trusted for that address stops there with a warning that names the fingerprint trusted before, and since a camera that was reset shows a new key, removing it in the dialog or in Preferences has the next Connect show the new fingerprint to compare.
  The dialog stays until ssh has logged in or says why it has not, as a wrong password, and then hands the forward to the tab, which runs the session over PTP/IP as over USB and says in its bar that the camera is connected over Wi-Fi.
  A link that drops ends the session with what dropped and Reconnect, which logs in again with what the dialog was given, while Camera looks on USB again.
  Where the camera then offers another key, Reconnect opens the dialog at the page of that key, which stops or asks as it does for Connect.
- A camera logged in to is kept app-wide, so every window and library sees it.
  Its address, user and fingerprint go into the config's `[[camera]]` tables and its key into a known_hosts file of violetear's own in the state directory, never `~/.ssh/known_hosts`, and Remember keeps its password in the keyring as Nextcloud's app passwords are kept, filed under violetear's id, its address and its user.
  A keyring that refuses the password says so once and the session goes on, and with Remember off the keyring is not asked.
  A key is one camera's whatever address names it, so a camera remembered by its IP address and connected by its MAC address later is kept under the newer one alone, in the config, in known_hosts and in the keyring.
  An open dialog lists the cameras as the config changes, so one remembered or forgotten in another window comes and goes there too.
  A camera whose key cannot be taken out of known_hosts stays listed with a toast that says why, so that it can be forgotten again.
  A key whose table was removed by hand goes the next time a camera is remembered or forgotten.
- A banner over the stage says how many shots wait to land and why, with Try Again, and that the camera keeps further shots once they fill their memory.
  While Try Again tries, for 0.8 s at least, it says that the shots are being saved and has no button, so a try that fails for the same reason is still seen to have been one.
  While the tab is behind another a toast says why as the first comes to wait and as a try fails again, and it goes once the tab comes to the front.
  Uploads that could not land count among them while FTP Transfer is on, and they lie in the folder, so turning it off loses none, and a toast says that such a one lands once it is on again.
  Those left in a folder of the library land as the library opens too, by the same code and with the same toast for one that still cannot (`camera/ftp.rs`).
  So do those left on a drive that was unplugged, as it is mounted again while FTP Transfer is on.
- Closing the tab, or opening another library, ends the session, its forward over Wi-Fi and the FTP receiver on their threads, which land what the camera handed over and close the session on the camera, and a window that closes, or a library about to open, waits up to five seconds for that.
  With shots waiting in memory each first asks in an `AdwAlertDialog`, Discard Unsaved Shots?, whose default and close response is Cancel beside a destructive Discard, and Cancel keeps the tab with its shots.
  A shot that fails only as the session of a closed tab ends brings the tab back with it.

### Batch rename

- `F2` (`win.rename`) opens an `AdwDialog` on the current photos with a template entry, `{name}` by default, and the tokens as buttons that type themselves at the cursor without taking the keyboard.
- Each pause in typing plans the template on a worker after 200 ms, and the preview lists each photo with its new name, then the partners that go along, each conflict in the error colour under its photo.
- Rename waits while a conflict is listed, while no name changes and while the plan is on its way, and Enter in the entry presses it.
- The renames run on the window's writer after the sidecar writes asked for before them, and a toast says "Renamed 3 photos" with Undo, which runs the plan back.
  In a library over ssh the plan and the renames run on the host (Remote libraries), and over WebDAV against the server's listing (Nextcloud).
- The window's Undo or Redo of a rename that fails puts its step back where it was, and so does a toast's Undo of an earlier one, so the next one tries it again.
- An open that put back a rename stopped on its way says so in a toast, "Undid a stopped rename of 3 photos".
- An open whose walk left photos out for their names says how many in a toast, "Left out 3 photos without a UTF-8 name", and the log names them.
- The grid's items take their new names the moment the renames land, the partners its closed stacks hide and the photos the other views show included, so the selection, the loupe, the tabs and the Info pane follow at once, and the loupe keeps what it decoded.
  A closed stack keeps its partners by its top's item, so a culling key on a renamed pair still reaches its RAW.
  A thumbnail or a decode still on its way reads the file under its old name, so it is asked for again under the new one as it lands.
  An edited photo's render on its way is dropped as it lands for the same reason, so the loupe asks for it again under the new name, which its edits follow.
- From the moment a rename is asked for until the watcher's news of it, an answer from the index may hold the old names, the new ones or, while it reads the files again, neither.
  Each name is taken as its renamed item's while the file there is still that item's by size and mtime, which tells a swap's answers before and after the news apart.
  A photo missing from such an answer keeps its item, its selection and its place until the index has it under its new name or its file is gone, but for one of another folder or search, whose item the grid lets go of.
  One removed before that news is told of under its old name alone, so the views take it as the renamed one's too.
  A scan of the duplicates or quality tab takes an old name as its renamed item's in the same way.

### Geotag from GPX

- Geotag from GPX…, in a photo's menu, the palette and the map's empty state, opens an `AdwDialog` on the grid's selection with each RAW's partner, or on every photo of the grid's folder and search while one or none is selected, those closed stacks hide among them.
- The track chosen in `GtkFileDialog` is read on a worker, and its row then gives the track's span and how many points it holds.
- The camera clock's lead in hours, minutes and seconds, negative where it ran behind, the time zone for photos whose EXIF names none, the largest gap and Replace Existing Places plan again on a worker once changes pause for 200 ms.
  The time zone is a named zone of the system's tzdata, those its `zone.tab` lists by country and UTC, searched as it is typed with the system's own first, and each photo is read at the offset its zone had on its own date, so daylight saving time holds for every photo (user decision 2026-12-17).
  GLib's `TimeZone` reads the zones from the tzdata, which the GNOME runtime ships too.
  The largest gap starts at the track's own as a track is read (Architecture).
  A scroll over the dialog's spin buttons scrolls the dialog and leaves their values as they are (user decision 2026-12-17).
- The preview draws the track on a small map with the photos it places as dots, its line drawn by violetear as libshumate's ends at the antimeridian, counts the photos placed and lists each photo left with why, whether it has a place already, was taken outside the track or in a gap of it, or has no capture time.
- In a dialog narrower than 544 px, as in a window of 360 px, the small map gives way down to 300 px with the track fitted to that, and the clock's spin buttons stand upright side by side, as GNOME Clocks has them.
- Apply writes the places on the window's writer through `Library::geotag`, on the host for a library over ssh, or over WebDAV through `edit_meta` photo by photo, and gives the grid's items their places at once, as Undo writes what changed from what an item holds.
  A toast says how many photos it placed, and how many could not be with why the first could not, and its Undo writes back the place each photo written held before.

### Slideshow

- `F5` (`win.slideshow`) shows the grid's selection, or compare's two photos while compare is in front, or the grid's photos from the current one where the grid selects one photo or none or the loupe is in front, in a window of its own, fullscreen on black, so ending it leaves the main window as it was.
- Each photo is fitted to the screen and crossfades into the next after the interval Preferences sets, 4 s by default, the fade lasting 600 ms or half a shorter interval.
- Space pauses and says so, Left and Right step and wrap around, and Escape or the close button ends it.
  The pointer and the close button show while the pointer moves and hide once it has been still for 2 s.
- Each photo is decoded at the monitor's size on a worker with its edits rendered through the engine, so an edited photo shows as the loupe shows it, and the photos either side of the one shown are decoded while it shows.
  A RAW shows its development and never its embedded picture first, which would change its colours in the middle of a slide.
  The slowest of ten slides took 2.0 s to land on eight cores of AMCOMP at a load of 57 (2026-12-26), so at the default interval each is ready by its turn.
  A turn whose photo is not decoded yet waits for it, which the slideshow drill counts.
- Videos are left out, which the first photo says, and a photo that cannot be shown takes its turn on black with the reason.

### Printing

- Print… (`win.print`, a photo's menu and the palette) prints the current photos through `GtkPrintOperation`, one photo a page, and leaves out videos, while a RAW prints from its development.
- Each page is turned to its photo's shape as its edits leave it, and the photo is fitted to the printable area and centred in it, or fills it and loses its edges with Fill the Page in the dialog's Layout tab.
- A page is drawn once the dialog has named the printer and the paper, as `draw-page` defers its drawing while the core renders the photo whole with its unsaved edits on a worker.
  The render is shrunk to the printable area at the printer's resolution but never under 300 dpi, since an export to a PDF reports its 72 points to the inch, and it is drawn with cairo as it lands.
- The next print starts from the printer, settings and layout of the last one, while violetear runs.
- Under Xvfb the dialog takes no input, so the print drill exports the same pages to a PDF through the operation's `export-filename`.

### Terminal

- A `vte4::Terminal` in a tab, after accent's, so a user or an agent can work on the library's files beside the photos.
  New Terminal (`Ctrl+J`, `win.terminal`, the primary menu) opens one in front at the library root, or at home without a library, and Open in Terminal on a folder's row opens one in that folder, the keyboard on it either way.
- Every shell is held by `violetear-cli hold` (Architecture) and reached through `violetear-cli attach` in the tab's pty, so Close Tab or the tab's × ends the shell, while closing the window or opening another library only lets go of it.
  Where a program runs in the shell, Close Tab first asks in an `AdwAlertDialog`, Close Terminal?, whose default and close response is Cancel beside a destructive Close, as accent asks before it ends a terminal editor.
  The window closing asks the same as Close Window?, and a library opening in it as Close Terminal? or Close Terminals?, where they would end a shell with a program running, one of no library or one that no holder holds, and the question names the program or counts the terminals.
  It comes first, then the one about edits not saved and last the one about shots of the camera that cannot be saved, and nothing is given up before the last of them is answered, so a Cancel at any keeps the programs, the edits and the shots alike (`Window::give_up`).
  A library elsewhere asks all of this only as it lands, since a program, an edit or a shot may come while it connects, and a Cancel then lets the connection go.
  One that lands while the window asks something already is let go with a toast.
  Opening the library again puts each of its held shells back in a tab behind the one in front, oldest first and titled with the title it last set, then each shell the holder lost, as to a reboot, started again in the folder it last reported, and attaches it once it is first shown, so its screen is replayed at the size it keeps.
  A shell that the window of another violetear process shows, or lists in a tab not shown yet, stays there, and the tab of one that another terminal takes over closes with a toast.
  A shell of no library ends with its window or as a library opens, since nothing would attach it again.
- The shell gets `VIOLETEAR_LIBRARY`, the library's root, and the app's own folder first on its `PATH`, so it runs the `violetear-cli` beside the app, an installation's or a build's in `target/`, and `violetear-cli query 'rating:>=4'` searches the library it was opened on.
  `VIOLETEAR_CLI` names that `violetear-cli` as well, for a script in a shell whose rc file builds `PATH` anew.
  Without `violetear-cli` there the tab runs `$SHELL` unheld and says so once a window.
- A focused shell keeps the keyboard, so the application's chords are taken away as it gets the keyboard, all but New Terminal, Close Tab and those with Control and Shift, and Ctrl+Z, Ctrl+P, F2 or the primary menu's F10, which mc binds, reach the shell.
  `Ctrl+Shift+C` and `Ctrl+Shift+V`, which copy and paste edits elsewhere, copy and paste its text, and `Ctrl+Page Up` and `Ctrl+Page Down` step through the tabs.
- Its text, background and sixteen colours come from the theme (`theme::terminal_colors`), Ayu's for Light and Dark and Solarized's own for Solarized, since VTE's palette is arithmetic and its blue stands at 1.41:1 on the dark background.
  They follow a theme picked and the system turning dark, and the font is the system's monospace one, which `Ctrl+plus`, `Ctrl+minus`, `Ctrl+0` and Ctrl+scroll zoom.
  The cursor is an underline, so the character under it stays readable, and the view is inset 12 px either side, as a terminal is a grid and not prose.
- `http`, `https` and `mailto` URLs, OSC 8 links among them, are links that Ctrl+click opens, while no other scheme is ever launched, as a shell's output is untrusted.
- A path to a folder or a photo of the library is a link too, absolute, from home, from the shell's folder or from the library root, as `violetear-cli` prints its paths.
  A cell of a table, a run of text between two blanks, is tried whole first, so a path with spaces in it is found, and a path without spaces after it.
  It lights up only once it is found, since VTE lights every match of a pattern it holds, and Ctrl+click shows the folder in the grid or opens the photo in the loupe.
  A photo the index has yet to list, as one the shell has just written, opens once the grid lists it, within 5 s.
  It is looked up off the main loop, so a slow disk such as sshfs never holds the window up, and lights from the next motion after the answer.
- A secondary click offers Copy and Paste, New Terminal and Close Tab, and over a link Open Link, Show Folder or Open Photo with Copy Link Address.
- The title the shell sets names its tab.
- Shells run on this machine, so for a library elsewhere New Terminal opens one in the home folder and says why in a toast.
- A program's OSC 52 copy, the user's own commands, a sandbox for an agent's shell and shells on a remote library's host are not there yet.

### Palette

- One `AdwDialog` with a `GtkSearchEntry` over a `GtkListView`, after accent's, matching what is typed fuzzily with accent's matcher (`fuzzy`), and a leading `>` switches to the commands.
- Run a Command (`Ctrl+P`, `Ctrl+Shift+P`) lists the action table's commands that apply to the window as it stands, each with its label and its chord or culling key, the ones picked in it lately first.
  A command that would do nothing is disabled (`Window::sync_front`), so the palette leaves it out, a photo's menu hides it and its chord goes on to the widget with the keyboard, as accent's `sync_applicable` does.
- Search by Content (`win.search-content`) brings the grid's search bar up with `shows:""` and the caret between the quotes, or Preferences while content search is off, and has no chord.
- Go to Photo (`Ctrl+E`) lists the library's photos by name over their folders, the ones opened lately in the loupe or compare first while nothing is typed, and the rest in the library's order once a worker has listed them.
  The list is kept until news that may change the photos' names, a photo removed or one it does not hold, or until the hidden folders change, so a write to a photo's sidecar keeps it and a second opening is instant, and the photos opened lately are kept for each library in the state directory, a photo gone from the library leaving them and a renamed one staying under its new name.
  Picking one opens it in the loupe, showing its folder in the grid first where the grid does not list it.
- Open Recent (`Ctrl+R`) lists the recent libraries but the one open, here or elsewhere, ending with Open Folder…, Open Remote Library… and Add Nextcloud Account…, one of which leads where the query names it.
  A library picked there opens in a window of its own (Opening a library), and each has a cross that forgets it, as Delete does on the row highlighted while the entry has nothing after its caret to delete, after accent's, the highlight staying where it was.
- Enter or a click picks the highlighted row, which runs once the dialog has closed and given the keyboard back, the arrows and a page move the highlight, Home and End too while the entry is empty, and Escape or a click outside closes it.
- The list is handed a screenful of rows as it opens and the rest a screenful a frame once it has opened, and each query draws the rows listed again in place, as accent found a list view's widgets cost about 0.7 ms each.

### Primary menu

- It holds what the window does whichever photo is in front, after accent's `primary_actions`.
  Its sections hold Open Folder…, Open File…, Open Remote Library…, Add Nextcloud Account… and Open Recent…, then Import… and Camera, then Map, Find Duplicates…, Find Similar Photos… and Find Blurred or Badly Exposed…, then New Terminal, then Preferences, Keyboard Shortcuts, About Violetear and Quit, and `F10` opens it.
- A photo's commands are its menu's and the palette's, and Save Search as Smart Album… is its `+` button's beside Smart Albums and the palette's.
- Labels come from the action table, so the menus, the palette and Keyboard Shortcuts cannot disagree.
- Keyboard Shortcuts lists the action table's chords and the keys the views handle themselves in the groups of the keyboard table below, and a test keeps every chord of the table in it.
  A key pressed alone is never an application accelerator, which would take it from a text being typed into, so each view handles its own, and the photo menu and the palette only show the culling keys beside their commands.

### Photo menu

- A `GtkPopoverMenu` of the action table's commands on the current photos, after accent's file menus, opened by a right click on a grid cell, the loupe's photo, a side of compare, a survey, duplicate or quality tile or a map marker.
  The Menu key or Shift+F10 opens it on the photo with the keyboard in the grid and the quality view, on the loupe's photo, on the active photo of compare, survey and the duplicates, and on the marker with the keyboard.
  The main column hears them once the view in front has let them by, so one handler serves every view, while a marker hears them itself, as it selects its photos first.
- A right click on a photo of the selection opens the menu of the whole selection, and one on another photo selects it alone first, as a click would, so every command acts on what the menu was opened for through `Window::current`.
  In compare, survey and the duplicates it makes the photo the active one, and on the map it selects the marker's photos.
- Its sections hold Open, Compare, Survey, Edit and Slideshow, then Rating, Flag and Label as submenus of the culling keys' choices, then Rename… and Geotag from GPX…, then Show on Map, Show in Files, which shows the photo selected in the file manager through `GtkFileLauncher`, Copy Path and Open in Terminal, which opens a shell in the photo's folder, then Save As…, Apply a Preset to the Selection… and Print…, then Move to Trash… (Deleting).
- A command that does not apply to the photos is hidden, as Edit for a video or several photos, Survey for one photo, Show on Map for a photo with no place, Show in Files, Copy Path and Open in Terminal in a library elsewhere, and Open in the loupe, Compare in compare and Survey in survey, which would only start them over.
  The duplicates and quality views hide the commands on the grid's selection, which they do not show, Survey, Slideshow, Geotag from GPX… and Apply a Preset to the Selection….
  Compare (user decision 2026-12-15) and the loupe hide the last two, since their menu is about the one photo shown.
  Their Survey and Slideshow take the photos the view shows and not the grid's selection, so the loupe's menu hides Survey and starts the slideshow from its photo, while compare's surveys and shows its two photos, and `N` still surveys the grid's selection.
- The popover hangs off a plain box, as GTK lays a popover out again only as its parent is allocated, gives the keyboard back as it closes and is let go of from an idle, since `closed` comes inside the item's own click.

### Empty states

- An `AdwStatusPage` says in its title that nothing is there yet, in the main column while no tab is open and in each sidebar pane until it has content.
- It is `.compact` in the sidebar, where the full size dwarfs a 200–420 px column.

### Opening a library

- A window is open on one library at a time, and opening another drops the one before it along with its worker.
- A library opened from a window that has another, picked in Open Recent or the empty state's list, by Open Folder…, Open Remote Library… or Add Nextcloud Account…, or named by a second launch, opens in a window of its own, the start screen's where one is up, as accent's opening does, so the window it was asked from keeps its library and its edits not saved (user decision 2026-12-17).
  A library open in a window already raises that window instead, whichever way it is opened, after accent's "one vault never has two windows", and a window with no library open takes the library itself, as accent's start screen gives way to the vault's window.
  Where another window has it open, that window comes up and the empty one goes, unless it holds a tab such as a terminal's.
  A folder found gone is said in the window it was picked in.
  A library elsewhere connects from the window it was asked from and gets its window once it has opened, so a connection that fails or is cancelled leaves none, and one that lands after another window has opened the library is let go and that window raised.
  A library that is connecting already is never connected to twice, so a second pick of it raises the window that waits for it.
- Shift+Return or a click with Shift held in Open Recent opens the library picked in place of the window's own, once edits not saved there are given up, as accent's does.
- New Window (`app.new-window`) opens the start screen, as accent's does, from the palette, from the launcher's menu through the desktop file's `new-window` action and from `violetear --new-window`, and a second New Window presents the one start screen there is.
- Open Folder… (`Ctrl+O`, `win.open-folder`) asks for a folder in `GtkFileDialog`, and the main column's empty state offers it as a pill button beside Open File…, over Open Remote Library… and Add Nextcloud Account… and the recent libraries, each pair one over the other where a window is too narrow for it.
- Opening titles the window with the library's name over where it is, a folder from home, `host:/path` over ssh or a Nextcloud folder on its server, and makes it the newest recent library and the one reopened at startup.
- The recent list keeps ten libraries, newest first, each removable, a folder by its path beside a folder's icon and a library elsewhere by its address, `ssh://host/path` or a Nextcloud folder's WebDAV address, beside a server's.
  A folder found gone shows dimmed until it is removed, while a library elsewhere is never looked for, since drawing the list would then reach the network.
- `violetear <folder>` opens that folder, or `violetear ssh://host/path` that library, and since violetear is a single-instance GApplication a second launch hands it to the running instance, which opens it as above.
  While the window asks what it may give up (Terminal), a local folder handed to it opens in a window of its own, so the question stands as it was.
  `violetear <photo>…` opens the photos with no library (Opening a single file).
  Launched without one, violetear reopens the last library if it is still there, or connects to it again where it is elsewhere.
- The library's events reach the main loop through a channel it awaits, never a polling timer, and those of a dropped library still on their way never reach the next one.

### Opening a library elsewhere

- Open Remote Library… (`Ctrl+Shift+O`, `win.open-remote`) asks for an `ssh://[user@]host[:port]/path` address in a dialog that offers Connect only once the address reads, and says under it what is wrong otherwise.
  Connect shows each step under the address, the master dialled, the server checked or uploaded with how much of it went, and the library opened, while `RemoteLibrary::connect` works on a worker, and the dialog stays until the library is open or says why it is not.
  A recent library over ssh opens the same dialog and connects at once.
- A passphrase or an unknown host key comes up in a dialog of its own (`askpass.rs`), the app run again by ssh with `VIOLETEAR_ASKPASS` set, which answers on stdout before anything else runs.
  A camera's login over Wi-Fi is answered there with no window, from the socket its forward names (Camera).
- A link lost unasked shows a banner over the photos that counts down to the next attempt, after 1, 2, 4, 8 and 16 seconds and then every 30 seconds for ten minutes, with Reconnect Now, after accent's `reconnect.rs`.
  Those attempts ask nothing, so a passphrase the master needs again waits for Reconnect Now, a host that refuses the library stops them, and the views stay as they are across a reconnect.
- Add Nextcloud Account… (`win.nextcloud`) opens an `AdwNavigationView`, whose first page lists the accounts signed in, each opening its folders and removable, over a server address to sign in at.
  Sign In opens the server's sign-in page in the browser through `GtkUriLauncher` and shows its address to open by hand, as where no portal answers, and polls every two seconds on a worker until the user has granted access, a page left behind stopping it.
  The folder chooser then lists the account's folders a level at a time, each level a page of its own that Escape and the back button leave, and Open opens the level shown as the library.
  A recent Nextcloud folder opens with the password the keyring keeps, and a server that refuses it, or a keyring that keeps none, has the account signed in again before the folder opens.
- **The keyring** keeps each app password through oo7, a Secret Service client in pure Rust that goes through the secret portal inside a Flatpak, as libsecret's headers are installed on neither development machine.
  Each item is filed under violetear's id, the server and the login, so removing an account removes its own password, its config table and its folders from the recent libraries.
  The config's `[[nextcloud]]` tables keep the server, the login, the user's id and the folders opened, and never a password, and a keyring that does not take the password says so once the folder opens, so the next opening signs in again.
  The keyring is asked only as a Nextcloud folder opens or an account signs in, the last library reopened at startup among them, and the drills pass their test password in directly, as no Secret Service answers on their private bus.
  The keyring's own test and the drill that signs in again start a `gnome-keyring-daemon` on such a bus with a keyring in a scratch folder (`keyring::scratch`), which checks that nobody else answers there before anything is kept, and both are skipped where the daemon is not installed.
  A camera logged in to over Wi-Fi with Remember on keeps its password the same way, its address in place of the server and its user in place of the login, asked as it is picked in Connect over Wi-Fi… or logged in to (Camera).
  The one password a camera logs in to FTP Transfer with is kept the same way, `FTP Transfer` in place of the server, which no address can be, and asked as that first goes on after a start (user decision 2026-12-24).
  A locked keyring is unlocked in the desktop's own prompt, which comes only as FTP Transfer is turned on or a remembered camera is picked, and a prompt dismissed counts as a keyring that refuses.
- **What a library elsewhere does not offer** is turned off as it opens, so nothing fails late, and each item of the primary menu says why in its tooltip, set on the menu's own button for the item as a `GMenu` item holds none.
  A photo's menu hides it and the palette leaves it out, as any command that does not apply (Palette).
  Those are Camera and Overwrite Original, which work on this machine, and over WebDAV Find Duplicates, which would download every photo, and Find Similar Photos and Find Blurred or Badly Exposed, whose analysis pass does not run there.
- Save As saves a photo elsewhere from the copy the editor decoded into a folder here, the Pictures folder until another is picked, and writes the metadata the window holds, or its copyright alone, into a sidecar of its own beside the file, since the copy has none beside it.
  That sidecar holds violetear's own fields alone, so what another tool wrote into the original stays behind.
  Apply a Preset to the Selection saves photos elsewhere into the same folder with the same metadata, each named from its row in the index as its file is not here yet.
- A video elsewhere shows as its thumbnail in the loupe, since playing it would fetch it whole into the cache.
- The window's sidecar writes are awaited before it lets go of a library for another, so a write crossing a slow link is never cut off and the main loop never waits on it.
- Over a link of 340 ms round trip, a first connection to a host took 72 s to its grid's 62 thumbnails, 30 s of it the server's upload, and a later one 34 s, most of it the thumbnails fetched four at a time at about a second each, while a rating was in the host's sidecar about 0.2 s after its key by the two machines' clocks (2026-12-14).
  The generated library on Nextcloud 35 in a local container, beside the sample photos a new account gets, took 14 s from Open to its grid's 70 thumbnails, the first walk included.

### Opening a single file

- `violetear photo.jpg`, a second launch's photo and Open File… (`win.open-file`), in the primary menu and on the start screen, open a photo in a window with no library, after accent's window without a vault, which shows it in the loupe while the arrows step through the other photos of its folder (user decision 2026-12-19).
- Every photo named on the command line opens, as GNOME Files hands over the photos picked at once, those of one folder in one window on the first of them and those of each other folder in a window of their own, and the desktop file lists the image, RAW and video types violetear opens, so Files offers it for a photo (user decision 2026-12-19).
- The folder's own photos, and none of its subfolders', are read from the folder into an index held in memory (`Library::loose`), so nothing but their sidecars and a rename's journal while it runs is written to disk and the folder never becomes a library, a recent one or the one reopened at startup.
  A photo shows once there beside the file links to it, and a toast counts the photos left out for their names, as in a library.
  A watch of the folder alone, as the library's watcher watches each folder, brings in the photos another tool adds, removes or changes there as they land, and the photo in front reloads as it changes (user decision 2026-12-19).
- The culling keys write sidecars as anywhere, and Edit, Save As, Rename and Move to Trash work, a rename with an Undo in its toast and in the loupe and a photo moved to the Trash with the step to the next one, while the views over a whole library are not offered, the grid with its search, the Folders and Library panes with the timeline, the map, Go to Photo, the duplicates and the quality scan, and neither are Import, Geotag and the slideshow, which are offered in a library alone.
  A photo that a stopped rename had renamed opens under the name the opening put back.
  Escape in the loupe has no grid to go back to, closing its last tab closes the window, and the window is titled after the photo shown over its folder.
- A photo of a library a window has open opens in that window's loupe instead, and one of the folder a window with no library shows opens there, while a photo of another folder gets a window of its own, the start screen's where one is up.

### Preferences

- An `AdwPreferencesDialog` holds an Appearance group, with Theme as an `AdwComboRow` (System, Light, Dark, Solarized) and Focus Mode as an `AdwSwitchRow`, on by default and subtitled with what it fades, a Culling group with Auto Advance, off by default, Delete Whole Stacks, on by default, Edit RAW+JPEG Partners Together, on by default (user decision 2026-12-16), and Play Videos Automatically, on by default (user decision 2026-12-17), a Slideshow group with the Interval in seconds, 4 by default, the library's Hidden Folders, each with a button that shows it in the grid again, after accent's agent folders, and the Remembered Cameras logged in to over Wi-Fi, each with a button that removes it with its key and its password in the keyring, as removing a Nextcloud account does (user decision 2026-12-19).
  Add Folders… ends Hidden Folders for a library here, the folder chooser opened at the library root with several folders picked at once, and hides them as a folder's menu in the Folders pane does, while a pick outside the library is refused in a toast, as accent's Preferences adds an agent's folders (user decision 2026-12-19).
- A Search group after Culling holds one switch, Search by Content, off by default, which downloads the model into `~/.cache/violetear/content/model/` with the operation bar and its Stop, and `content_search` in the config turns true only once every file is there and its hash fits (`content.rs`).
  The switch shows on in every window while the one download runs and goes back to off as it is stopped or fails, while switching it off keeps the files and a cache cleared since counts as off, so nothing is ever downloaded unasked.
- A destructive Restore Defaults `AdwButtonRow` ends it and keeps the recent libraries, the one reopened at startup, the smart albums, the presets, the export presets, the last import's template and mode, the Nextcloud accounts, the cameras logged in to over Wi-Fi and each library's hidden folders, since they are the user's and not settings with a default.
  It asks nothing first, as what it resets is two picks away from coming back.
- A click outside it closes it.
- Each window builds its dialog once, on idle after it opens, and presents that one again, since accent found that building it on the first opening held the main thread before its animation could run.
  Its rows follow the config (`settings::Rows`), so a value moved while it was shut shows as it now is.
- There is one config per process, so a change made anywhere takes effect in every window at once, and it is written a second after the last change, so a run of picks is one write.
- `config.toml` is watched, so a hand edit is taken in as it lands and never written over, violetear's own changes not yet written staying on top key by key.
  violetear's own write changes only the keys it changed, through `toml_edit`, so the file's comments, order and formatting stay as the user wrote them.
- A key violetear does not keep, as a newer build writes, goes with its next write, so a toast names it once, as the file is read at startup or a hand edit is taken in, after accent's warning.
  Those keys are the file's that the config read and written back lacks, each preset written back whole, so a preset's unknown key is named too.
- A file that does not parse is neither taken in nor written over, a toast says so once, and what changed meanwhile is written once the file parses again.
  Only a file that fails to parse at startup is moved aside to `config.toml.broken`, which a toast says too.

### Feedback

- Toasts stand in a pile of our own at the bottom centre of the window (`toasts.rs`, accent's), the newest on top and three at most, since `AdwToastOverlay` shows one and queues the rest behind it.
  A toast too long for the window takes a second line before it is cut.
  In a window so narrow that they would cover Shoot, they stand above the Camera tab's bar.
- Each goes on its own timeout, held while the pointer is over it or it has the keyboard, and Escape takes the newest away.
- A library whose worker has gone says so in a toast with Reopen, which opens it again with a new worker, while a host's lost link has the reconnect banner instead.

### Loading

- A photo's view is up at once and blank, and once its decode has taken 160 ms it shows a centred 32 px `AdwSpinner` and nothing else until the photo lands or says why it cannot be shown, as accent's Loading has it (`loading.rs`).
  The loupe and compare show a stand-in in the photo's place instead where there is one, with no spinner, as it is already the photo, only softer (Loupe).
  It crossfades from the spinner to the photo, so a photo decoded ahead, or within 160 ms, never shows one.
- The loupe, each side of compare and each tile of survey wait so, each photo with a wait of its own, which a step to another photo ends.
- A zoom past the preview keeps the preview up while the photo is decoded whole, with no spinner over it, since a centred one would hide the very part being zoomed into, while the preview enlarged is already the photo, only softer, and the small one the top right corner had drew the eye to no purpose (user decision 2026-12-22).
  An edited photo's part in view waits so while it renders at full resolution, after each pan and zoom too.
- An edited photo waits for its first render the same way, blank and then a centred spinner once it has taken 160 ms, crossfading to the render, so it never shows as it was (user decision 2026-12-17).
- The window has one operation bar for all other work the user started, the opening of a library included, as in accent, a `GtkProgressBar` right above the status bar (`statusbar::Progress`).
  It lies over the bottom of the main column so it reserves no height, inset as the status bar's text is and lifted 4 px off it.
  It fades in once the work has taken 160 ms, fills where the work counts and pulses otherwise, and goes at once before the work's toast, each work holding it through an `Operation` that it drops as it ends.
  Save As and Overwrite Original pulse it, and a batch fills it by photos once its dialog is closed while it runs.
  The writes of a cull, an Info edit or a geotag pulse it too, as a delete does, and Move to Trash fills it by files.
  The plan of a batch rename, its run, its undo and redo and a find that reads photos over groups shown pulse it, printing fills it by pages, and the walk of a folder moved in or of the whole library again pulses it from its start to its end.
  A work that starts while the bar is up for another comes up at once, so a work that takes over from another never has it go out between them.
  The analysis pass never touches it, as the status bar says how far that has got (Status bar).
- A library holds the bar until its first walk has landed or its worker has gone, a Nextcloud folder from its connection, a library over ssh from once its dialog has connected it and a folder here from its opening, and meanwhile neither the grid nor the Folders pane says it is empty (user decisions 2026-12-17 and 2026-12-22).
  The bar pulses until the walk of a library elsewhere has listed what it reads, and then fills by the photos read, while a library here, whose walk says nothing before its end, pulses throughout.
  A first walk whose link broke off leaves the bar up until the next poll's walk lands.

## Colour

- One flat background, the view's, runs across the sidebar, the chrome and the photos, so the columns never band against each other.
  Only a video and the slideshow sit on black, as a player letterboxes its frames.
- The sidebar's panes set their controls straight on that background with nothing grey behind them, so a toggle group is `.flat`, a section is a plain list under a `GtkExpander` header as accent's sections are, the Info pane's title, caption, tags and copyright sit in plain lists too, and the histogram and the curve draw on the pane itself.
  Only buttons, text fields and a toggle that is on keep a fill of their own.
- The theme is System, Light, Dark or Solarized.
  libadwaita supplies the first three, and Solarized overrides only its background and foreground variables, so GNOME still supplies the accent, shades and borders.
- A divider under the pointer takes the accent colour without changing size, so it says it can be dragged before it is.
  It is 3 px wide while it is dragged, as accent's, so it shows that it is held.

## Focus mode

- While Focus Mode is on, the header bars, the tab bar, the sidebar's panes and the status bar fade away as photos are stepped through from the keyboard, and come back the moment attention leaves them, as at accent's Medium level.
- A navigation key heard at the window while the keyboard is on the photos, and not in a text such as the grid's search or a terminal, hides them.
  Those are the arrows, Page Up and Down, Home, End and Space, alone or with Shift or Ctrl, and the culling keys alone, `0`–`9`, `P`, `X` and `U`, and a view that steps through photos calls `fade::hide` itself too.
- Pointer motion anywhere, a wheel or touchpad scroll, Escape, the keyboard leaving the photos and an open dialog, popover or menu bring them back, so hover is never the only way back.
  The keyboard moving from one photo to the next stays on the photos, so it is a step and not a change of focus.
- Toasts, banners and dialogs never fade, and nothing fades while a dialog is up or a popover holds the keyboard.
- The chrome fades by a CSS opacity transition on `.chrome-hidden` over 250 ms, opacity only, so nothing moves, and with `gtk-enable-animations` off the class toggles with no transition.
- Accent's High level, with its receding panes and text fading away from the caret, is about text and stays out.

## Keyboard

### Library

| Action | Keys |
| --- | --- |
| Open Folder | `Ctrl+O` |
| Open Remote Library | `Ctrl+Shift+O` |
| Open Recent | `Ctrl+R` |
| Import | `Ctrl+Shift+I` |
| Rename the Current Photos | `F2` |
| Move to Trash | `Delete` |
| Photo Menu | `Menu`, `Shift+F10` |
| Undo, Redo | `Ctrl+Z`, `Ctrl+Shift+Z` |

### Palette and search

| Action | Keys |
| --- | --- |
| Run a Command | `Ctrl+P`, `Ctrl+Shift+P` |
| Go to Photo | `Ctrl+E` |
| Find | `Ctrl+F` |
| Search Photos | `Ctrl+Shift+F` |

### Grid and loupe

| Action | Keys |
| --- | --- |
| Open Photo in the Loupe | `Enter` |
| Next or Previous Photo in the Loupe | `Right`, `Left` |
| Back to the Grid | `Escape` |
| Play or Pause a Video | `Space` |
| Seek a Video 5 Seconds Back or Forward | `,`, `.` |
| Turn a Video's Volume Up or Down | `Up`, `Down` |
| Mute or Unmute a Video | `V` |
| Show Stacks or Every Photo | `S` |
| Open or Close the Selected Stacks | `Shift+S` |
| Zoom In, Zoom Out | `+`, `-`, Ctrl+scroll |
| Fit, 100 % | `Ctrl+0`, `Ctrl+1` |
| Larger or Smaller Thumbnails in the Grid | `Ctrl+plus`, `Ctrl+minus`, Ctrl+scroll |

### Map

| Action | Keys |
| --- | --- |
| Map | `Ctrl+Shift+M`, or `M` in the grid or the loupe |
| Select a Photo or Fan a Cluster Out | `Space`, click |
| Open a Photo in the Loupe | `Enter`, double-click |
| Pan the Map, Walk a Fan's Markers | arrows |
| Zoom In or Out a Level | `+`, `-` |
| Fold a Fan, Back to the Grid | `Escape` |

### Compare and survey

| Action | Keys |
| --- | --- |
| Compare, Survey | `C`, `N` |
| Next or Previous Candidate in Compare | `Right`, `Left` |
| Make Select, Swap | `Up`, `Down` |
| Left or Right Side in Compare | `Shift+Left`, `Shift+Right` |
| Link Zoom in Compare | `L` |
| Move in Survey | arrows |
| Drop From Survey | `/` |

### Tabs and panes

| Action | Keys |
| --- | --- |
| Split Right | `Ctrl+\` |
| Move Tab Left, Right | `Shift+Alt+Left`, `Shift+Alt+Right` |
| Next or Previous Pane | `F6`, `Shift+F6` |

Split Left, Up and Down, Move Tab Up and Down, Move to New Window, Close Tabs in Pane and New Window have no chord, and run from a tab's menu or the palette, as accent's do.

### Culling

| Action | Keys |
| --- | --- |
| Stars | `0`–`5` |
| Pick, Reject, Unflag | `P`, `X`, `U` |
| Red, Yellow, Green, Blue Label | `6`, `7`, `8`, `9` |
| Reject All but the Best | `B` |

### Editing

| Action | Keys |
| --- | --- |
| Show the Original, While Held | `\`, held |
| Before and After Side by Side | `Y` |
| Edit Pane | `D` |
| Crop, Heal | `R`, `Q` |
| Put the Tool Down | `Escape`, `Enter` |
| Size the Disc, Remove It | `[`, `]`, `Delete` |
| Reset a Slider | `Delete`, double-click |
| Pick a Curve Point | `Page Up`, `Page Down` |
| Move the Curve Point, Remove It | arrows, `Delete` |
| Copy Edits, Paste Edits | `Ctrl+Shift+C`, `Ctrl+Shift+V` |
| Save As | `Ctrl+Shift+S` |

### Slideshow

| Action | Keys |
| --- | --- |
| Slideshow | `F5` |
| Pause | `Space` |
| Next or Previous Photo | `Right`, `Left` |
| End | `Escape` |

### Camera

| Action | Keys |
| --- | --- |
| Shoot | `F12` |
| Focus | `Shift+F12` |
| Focus at a Point | Click on the live view |

### Terminal

| Action | Keys |
| --- | --- |
| New Terminal | `Ctrl+J` |
| Close Tab | `Ctrl+W` |
| Copy, Paste | `Ctrl+Shift+C`, `Ctrl+Shift+V` |
| Zoom In, Out, Back | `Ctrl+plus`, `Ctrl+minus`, `Ctrl+0`, Ctrl+scroll |
| Previous or Next Tab | `Ctrl+Page Up`, `Ctrl+Page Down` |
| Open a Link | Ctrl+click |
| Open in Terminal on a Folder's Row | `Menu`, `Shift+F10` |

### Application

| Action | Keys |
| --- | --- |
| Toggle Sidebar | `F9` |
| Primary Menu | `F10` |
| Preferences | `Ctrl+,` |
| Keyboard Shortcuts | `Ctrl+?` |
| Quit | `Ctrl+Q` |
