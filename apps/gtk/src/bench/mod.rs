//! Headless `VIOLETEAR_BENCH_*` drills under Xvfb, each printing `bench <name> …` lines and
//! quitting.
//!
//! A drill launched with a folder on the command line waits for that library's walk to reach the
//! window, which proves its events come through to the main loop.
//!
//! - `VIOLETEAR_BENCH_SMOKE=1`: `bench smoke first-frame <ms>`, the time from `main` to the first
//!   frame painted, and with a folder `bench smoke walked <ms>` once its walk has landed.
//! - `VIOLETEAR_BENCH_SHOT=<file.png>`: the window as painted once it is laid out, written to
//!   `<file.png>`, then `bench shot <file.png>`. A picture that cannot be written exits 1.
//! - `VIOLETEAR_BENCH_PREFS=1`: `bench prefs open <ms>`, from asking for Preferences to the first
//!   frame that shows it, asked once the window has built the dialog on idle.
//! - `VIOLETEAR_BENCH_HIDDEN=1` (or `<file.png>` for a picture of the dialog) with a folder inside
//!   `/tmp`: opens Preferences, finds Add Folders… under Hidden Folders, hides `2025/2025-08 Alps`
//!   as picking it there does with a folder outside the library beside it, and prints `bench
//!   hidden add=true hid=<rels> outside=refused rows=<n>`, exiting 1 unless only the library's
//!   folder was hidden.
//! - `VIOLETEAR_BENCH_CONTENT=1` (or a folder for pictures of the group off, downloading, failed
//!   and on and of the operation bar, light and dark) with a folder: opens a second window and Preferences in the first, and works
//!   Search by Content's switch through `build-aux/xtest.py` while three small files stand in for
//!   its model on violetear-dav's test server. It prints `bench content <leg> bar=<shown>
//!   rows=<first window's>,<second's> key=<content_search>` once each leg shows what it has to,
//!   for `off`, `downloading` with a quarter of the bytes done, `stopped` by the bar's Stop,
//!   `failed` with a toast at a file that is not the one expected, `on`, `switched off`, `on
//!   again` with nothing fetched, `cleared` as a file has gone from the cache, `downloading` and
//!   `restored` by Restore Defaults, and `quitting` during a last download. It exits 1 where a leg
//!   shows anything else, or the files there or the requests made are not those it leaves
//!   (`content.rs`).
//! - `VIOLETEAR_BENCH_SHOWS=1` (or a folder for pictures of each step in every theme) with a folder
//!   inside `/tmp`: writes photos of plain colours and a burst of RAWs into the folder and searches
//!   it by content through `build-aux/xtest.py`, on the stand-in for the model. It prints `bench
//!   shows <leg> …` for `off`, `downloading` and `stopped` with what the empty page says, `came`
//!   with the order of the photos as the pass makes their vectors, `offer` once the search bar's
//!   offer was reached by Down, Up and Tab and pressed, `landed` with a photo that came since,
//!   `album` as a smart album, `timeline` after a span of it was picked, `map` with the places of
//!   what it finds, of none while it is off and again, `waiting` and `nothing` with the empty page
//!   while the pass has photos left and none, `blank` for a `shows:` without words yet, `command`
//!   by the palette's command, `opened` and `closer` with a stack opened that a closer shot of it
//!   then heads, `elsewhere` for a library over WebDAV, `looked` with how many photos were left as
//!   the page first said that none match, after some landed while it was off, `unattached` for a
//!   store in whose place a folder lies, `off again` and `preferences`. It exits 1 where the stack
//!   among the results is out of place or shows another shot than its closest, or the keyboard, the
//!   selection, the loupe's steps or the toasts are not as each leg leaves them.
//!   With a number of photos and no folder it makes a library of as many with a random vector each
//!   and prints `bench shows <first|next|again|name> photos=<n> found=<k> last-key=<ms> load=<load>`,
//!   from the last key of a search by content to its photos painted, and of one by name beside it
//!   (`shows.rs`).
//! - `VIOLETEAR_BENCH_TAGS=1` (or a folder for pictures in every theme) with an empty folder inside
//!   `/tmp`: writes photos of plain colours into it, three of them tagged, and prints `bench tags
//!   <leg> suggested=<tags> entry=<Tags> saved=<the sidecar's> index=<the index's>` once the Info
//!   pane shows what it has to, for `off`, `came` as the pass makes the vectors, `clicked` and
//!   `undone` through `build-aux/xtest.py`, `typed` with a tag not saved yet and one clicked,
//!   `undone` and `redone` by the chords in the Tags entry, `listed` with tags typed over the list
//!   of the library's that match, each step of which prints `bench tags listed=<tags>
//!   entry=<Tags>`, `keys` with one added by Tab and Enter and `added` with all, then `bench tags
//!   stepped still=true` for the details under them, `none`, `several` and `switched off`. A slow
//!   write shows in the operation bar and, last, holds the window closing over it and a title still
//!   in its entry until both landed, `bench tags closed rating=3 title=typed`. It exits 1 where a
//!   leg shows or writes anything else, or the keyboard is lost on the way. With a number of photos
//!   and no folder it makes a library of as many, a fifth of them tagged, and prints `bench tags
//!   step photos=<n> after=<write|step> shown=<ms> load=<load>`, from a step in the grid to the
//!   tags on their buttons (`tags.rs`).
//! - `VIOLETEAR_BENCH_GRID=1` with a folder: `bench grid painted <ms> <n>`, from `main` to the
//!   first frame with a thumbnail, or the broken-image sign, in every cell on screen, `n` of them
//!   thumbnails. With the 3000 more photos `make drills` links into the folder it shows every
//!   photo on its own, jumps to the middle one and prints `bench grid jumped on-screen=<n>
//!   late=<k>` once the cells on screen are painted, exiting 1 where a batch of thumbnails went
//!   with a cell off screen while one on screen waited. Then it unselects every photo by
//!   `Ctrl+Shift+A` and prints `bench grid unselected kept=true` once the next answer has landed
//!   with none selected. Last, with each thumbnail held back 400 ms, it jumps to the last photo
//!   and away again while that batch waits, and prints `bench grid dropped=<n> back=painted` once
//!   the batch dropped the photos whose cells let them go and jumping back painted them, and
//!   scrolls away and back within the 1.5 s a batch is held, `bench grid taken-back dropped=0`
//!   (`grid.rs`).
//! - `VIOLETEAR_BENCH_RESIZE=1` (or `<file.png>` for a picture after it) with a folder: once the
//!   grid is painted, narrows the window to 1000 px and widens it to 1400 px through
//!   `build-aux/xtest.py`, and prints `bench resize width=<w>-><w'> columns before=<n> after=<m>
//!   fits=<k>`. It exits 1 unless the grid lays out the columns that fit the wider window by
//!   itself. Then it zooms the grid by `Ctrl+plus` and `Ctrl+minus`, `bench resize zoom
//!   keys=168->224->168`, steps it up from its smallest size to its largest, printing `bench
//!   resize zoom step=<from>-><to> cell=<px> columns=<n> frame=<ms> sharp=<ms> images=<n>` for
//!   each, from the step to its first frame and to the frame with every image's thumbnail sharp,
//!   with pictures of the smallest and the largest size at `<file>.smallest.png` and
//!   `<file>.largest.png`, and clicks the status bar's slider at its ends, `bench resize zoom
//!   slider=96,384`. It exits 1 where a key or the slider does not step the cells, a cell is drawn
//!   at another size or a thumbnail stays soft (`grid.rs`).
//! - `VIOLETEAR_BENCH_SEARCH=1` (or `<file.png>` for pictures of the search bar shown and hidden)
//!   with a folder: shows the grid's search bar by `Ctrl+F`, types a query, keeps it with Enter
//!   and hides it with Escape through `build-aux/xtest.py`, and from the loupe brings it back
//!   with `Ctrl+Shift+F`, then runs a smart album and a span of the timeline, picking a folder
//!   after each, printing `bench search shown`, `hidden`, `from-loupe`, `album … folder=` and
//!   `span … folder=` lines, clicks a year of the timeline open and shut, `bench search timeline
//!   clicks`, reads the timeline's counts with stacks and with every photo on its own, `bench
//!   search timeline stacked … flat …` (pictures of each), and prints `bench search backspace`
//!   once a BackSpace pressed with the `Ctrl+F` that slides the bar in has emptied its query. It
//!   exits 1 where the grid, the bar or the Stacks toggle do not follow, the span loses its
//!   search, a folder keeps the album's or the span's, or the timeline counts a stack more than
//!   once (`grid.rs`).
//! - `VIOLETEAR_BENCH_CULL=1` with a folder inside `/tmp`: opens the loupe on the first photo,
//!   presses `3` and `P` there, waits for the sidecar writes and prints
//!   `bench cull <rel> rating=<n> flag=<f>` as the sidecar file reads back. It writes, so it
//!   refuses a library outside `/tmp`.
//! - `VIOLETEAR_BENCH_IMPORT=<source>` with a folder inside `/tmp`: imports the photos under
//!   `<source>` into it through the Import dialog and prints
//!   `bench import copied=<n> duplicates=<m> ms=<t>`, from opening the dialog to the run's end. A
//!   source whose photos the library holds already copies nothing, so it prints `copied=0` from the
//!   plan. It writes, so it refuses a library outside `/tmp`.
//! - `VIOLETEAR_BENCH_IMPORT_CLOSE=<source>` with a folder inside `/tmp`: starts importing the
//!   photos under `<source>` and closes the window at once, prints
//!   `bench import-close asked=<label> open=<bool>` and exits 1 unless Stop the Import? came up
//!   with Stop and Close and the window stayed. Then it emits that response, since an
//!   `AdwAlertDialog` takes no click under Xvfb, and prints `bench import-close closed temp=<n>`
//!   as the window closes once the run has stopped, `n` counting the temp files left in the
//!   library. It writes, so it refuses a library outside `/tmp`.
//! - `VIOLETEAR_BENCH_IMPORT_STOP=<source>`: the same with the dialog's Cancel in place of the
//!   window's close button, so the question offers Stop Import, and it prints
//!   `bench import-stop closed open=<bool> temp=<n>` once the dialog has closed, exiting 1 unless
//!   the window stayed.
//! - `VIOLETEAR_BENCH_OPEN_IMPORT=<source>` with a folder: opens the Import dialog on `<source>`
//!   once the walk has landed and leaves it to the pointer, for a screenshot, since a
//!   `GtkFileDialog` does nothing under Xvfb. It prints nothing and does not quit.
//! - `VIOLETEAR_BENCH_RENAME=1` with a folder inside `/tmp`: opens the folders of the grid's first
//!   three photos in the Folders pane, renames the photos by `trip-{seq:2}` through the Rename
//!   dialog and, once the watcher has brought their new names into the grid, prints the
//!   selection's names as `bench rename renamed <names> tree=<bool>`, where `tree` says whether
//!   the Folders pane had the new names as the rename landed. Then it runs the toast's Undo with
//!   the writer held and prints `bench rename waiting bar=pulse` once the operation bar shows it,
//!   exiting 1 where it does not. While it is held the drill moves the files itself, first to
//!   hidden names and then to those of the undo, and prints `bench rename halfway <names>
//!   kept=true` and `bench rename early <names> kept=true` once the grid has each answer, exiting
//!   1 where a photo or the selection went, or halfway a photo's place. It prints `bench rename
//!   undone <names>` once the undo has landed the same way, and exits 1 unless the selection
//!   followed both and the Folders pane the rename. Then it renames the loupe's photo by `{name}-x` while
//!   its decode is on its way and prints `bench rename decoded <name>` once the loupe shows it
//!   under its new name. Its undo, refused by a file at the old name, prints `bench rename
//!   refused-undo kept=true` once the step is back to be undone, and with that file gone it prints
//!   `bench rename undone-again <name>`. Then it renames compare's active photo and survey's the
//!   same way, of images other than that one, and prints `bench rename compare decoded <name>` and
//!   `bench rename survey decoded <name>` once each view shows its photo under the new name,
//!   exiting 1 where one did not follow. Last it parks that photo as a rename killed on its way
//!   leaves it, with a journal naming no live process, opens the library again and prints
//!   `bench rename put-back photos=<n> home=<bool> freed=<bool>` once the open has put it back,
//!   `freed` saying whether the grid before the open was let go. It writes, so it refuses a
//!   library outside `/tmp`.
//! - `VIOLETEAR_BENCH_COMPARE=1` (or `<file.png>` for a picture after its pans) with a folder
//!   inside `/tmp`: compares the grid's first two images, zooms the select to 100 % and pans it,
//!   and prints each side's zoom and centre as `bench compare select scale=<z> centre=<x>,<y>
//!   candidate …`, exiting 1 unless the candidate followed. Then it compares the photo turned upright with a
//!   landscape one at a zoom where the portrait overflows its view upright and the landscape fits
//!   it, pans the portrait down and the landscape across, and prints `bench compare portrait kept
//!   y=<y> of <down>`, exiting 1 where the landscape's pan put the portrait back in the middle. Last it rates
//!   the candidate and prints `bench compare rated <rel> rating=<n>` as the sidecar reads back,
//!   then compares one photo of the grid, removes another photo it steps through and prints
//!   `bench compare followed pool=<n>-><m>` once compare no longer steps through it, exiting 1
//!   where it still does. Then it writes a flat photo of 400 by 12000 pixels, which fits only below
//!   a tenth, and zooms it out beside a small one, printing `bench compare zoomed-out tall=<w>x<h>
//!   small=60x40` once the one is fitted and the other at a tenth in the middle, and to a tenth and
//!   back in the loupe as `bench compare zoomed-out loupe=40x1200 back=<w>x<h>`. It writes, so it
//!   refuses a library outside `/tmp`.
//! - `VIOLETEAR_BENCH_SURVEY=1` with a folder inside `/tmp`: surveys the grid's first six images
//!   and prints `bench survey layout <rows>x<columns> tile=<w>x<h> painted <ms>`, from asking for
//!   the survey to the first frame with every photo painted. Then it drops the active photo and
//!   prints `bench survey dropped count=<n> selected=<m>`, exiting 1 unless both are five. Last it
//!   drops three more and prints `bench survey sized first=<px> grown=<px>`, the longest side of
//!   the photos decoded before and once the two tiles left have grown. It refuses a library outside
//!   `/tmp`, as the compare drill does.
//! - `VIOLETEAR_BENCH_SURVEY_FOLLOW=1` (or `<file.png>` for pictures of two surveys) with a folder
//!   inside `/tmp`: surveys the grid's first six images, drops one and changes the grid's
//!   selection with survey in front and behind, printing `bench survey-follow <opened|dropped|
//!   followed|came-back> tiles=<n> … held=<n>`, rates the first and the last tile with Auto
//!   Advance on, printing `bench survey-follow advanced to=1 rated=3 last=<n>`, compares three
//!   photos, rates the candidate with Auto Advance on and runs Survey there, printing `bench
//!   survey-follow from-compare advanced=true tiles=2 selected=3 held=2`, prints `bench
//!   survey-follow pair hugged=2` for a portrait beside a landscape, and last `bench survey-follow
//!   apart tiles=3 held=3` once survey, moved into a pane of its own, followed the selection as it
//!   came back to the front. It exits 1 where survey holds
//!   a photo it does not show, misses a change of the selection, draws a photo's outline around
//!   more than the photo, or where compare's candidate or Survey does not follow (`survey.rs`).
//! - `VIOLETEAR_BENCH_MENU=1` with a folder inside `/tmp`: opens the photo menu by real input
//!   through `build-aux/xtest.py`, by Menu in the grid and a right click on its card's padding
//!   (`bench menu grid-card`), a right click on compare's select once
//!   Shift+Left and Shift+Right have made each side active and Tab has taken the keyboard out of
//!   compare (`bench menu compare-keys left=true right=true tabs-out=<n> kept=true`), a right
//!   click on the loupe's zoomed photo and Menu there, Shift+F10 in survey, Menu in the duplicates
//!   of a copy it makes of `IMG_0105.JPG`, Menu in the quality view on a blurred copy of it and
//!   Menu on a map marker, each pressed twice. It prints `bench menu <view> menus=<n>
//!   current=<rel>` for each, the map's with the count of the marker's photos, and exits 1 unless
//!   one menu is open on the photos it was asked for, without the commands the view hides, Survey
//!   among them in the loupe whatever the grid selects, where compare's offers Survey, or where the
//!   right click moved the loupe's photo. In compare it picks Open and prints `bench menu opened
//!   <rel> compare-kept=true` once the loupe shows the select with compare still open, and it ends
//!   with `bench menu done`. It writes, so it refuses a library outside `/tmp`.
//! - `VIOLETEAR_BENCH_EDIT=1` (or `<file.png>` for a picture of the turned crop) with a folder
//!   inside `/tmp`: opens its `DSCF0401.JPG`, the generated photo at a camera's size, in the loupe
//!   with the Edit pane in front, and prints `bench edit preview <w>x<h> first-render <ms>
//!   first-wall <ms>`, the engine's time and the time from the pane taking the photo, then for
//!   exposure and noise reduction moved through their sliders and for the curve's middle point
//!   `bench edit <slider> median <ms> worst <ms> render median <ms> worst <ms> n=<moves>`, each
//!   move timed from the change to the frame that shows it before the next is made, and `bench
//!   edit burst <moves> moves <n> renders last-frame <ms>` for moves made all at once. Then it
//!   drags the loupe's tools and prints `bench edit spot steps=1` once a spot placed and its
//!   source dragged go in one undo, `bench edit back steps=0` where a disc, the crop and a slider
//!   dragged away and back leave no step, and `bench edit crop turned=<aspect> back=<aspect>` once
//!   a crop held to 3:2 keeps 2:3 after a quarter turn and 3:2 after its undo, and exits 1
//!   otherwise. Then it renames the photo while a render of it is on its way and prints `bench
//!   edit renamed rendered=<n>` once that render shows under the new name, and last it zooms to
//!   100 % and prints `bench edit part <w>x<h> view <w>x<h> render <ms> wall <ms>` once the part
//!   in view has rendered at full resolution, the view's size, and `bench edit part-drag moves=<m>
//!   parts=<n>` once exposure moved on each of `m` frames, 30 at least, and the last part landed,
//!   with parts shown meanwhile, and fails otherwise.
//! - `VIOLETEAR_BENCH_EXPORT=1` with a folder inside `/tmp`: edits that photo with an exposure and
//!   a crop, saves it as a JPEG into `export/` beside the library through Save As's own save,
//!   then over the original through Overwrite's, and prints `bench export <file> <w>x<h> <ms>
//!   overwrite <ms> reloads=0 ok` once both read back at the crop's size, the photo no longer
//!   reads as unsaved, the overwrite dropped its edits and the index's news of it reloaded nothing.
//!   It writes, so it refuses a library outside `/tmp`.
//! - `VIOLETEAR_BENCH_STACKS=1` with a folder inside `/tmp`: prints the grid's cells as
//!   `bench stacks stacked=<n> opened=<m> flat=<k> saved=<bool>`, with stacks, with the first
//!   stack opened and with every photo on its own, and whether the config took the last, and
//!   exits 1 unless each holds more than the one before, the config took it and, opened and
//!   closed again first, a RAW+JPEG pair's stack kept its partner's item.
//! - `VIOLETEAR_BENCH_ANALYSIS=1` (or `<file.png>` for a picture of the window) with a library of a
//!   few thousand photos to measure: waits for the status bar to count the photos the analysis
//!   pass has measured, then to count more, and prints `bench analysis indexing <a>-><b> bar=off`,
//!   exiting 1 unless it did within 30 s each with the operation bar off.
//! - `VIOLETEAR_BENCH_SIMILAR=1` (or `<file.png>` for pictures of the similar photos and the
//!   duplicates) with a folder inside `/tmp`: adds an exact and a smaller copy of
//!   one photo, waits for the analysis pass to measure them, lists the similar photos while the
//!   grid shows another folder and prints `bench similar groups=<n>` and each group's paths. It
//!   then shows their folder and prints `bench similar shared=<bool>`, whether the grid took the
//!   tab's item, rates the group's last photo 3 from the tab, adds a second exact copy and prints
//!   `bench similar followed groups=<n> active=<rel> rating=<n>` once the tab lists it unasked,
//!   presses Enter there and prints `bench similar opened <rel>` once the loupe shows that photo,
//!   and lists the duplicates the same way as `bench similar duplicates=<n>`. It presses `C` there
//!   and prints `bench similar compare pool=<n> select=<rel>` once compare shows the active photo
//!   with the rest of its group (a picture at `<file>.compare.png`), then links 30 more copies and
//!   prints `bench similar compare followed pool=<n> back=<view>` once compare steps through them
//!   too and Escape has gone back. Last it presses the group's Show 24 More (a picture at
//!   `<file>.more.png` before it), steps Right from the last photo the row showed at first and
//!   presses End, and prints `bench similar more shown=<n>-><m> of=<k> right=<rel> end=<rel>`.
//!   Then it copies `IMG_0102.JPG`, whose CR3 lies beside it, with the grid in front, prints
//!   `bench similar behind looks=<n>`, how often the tab looked again meanwhile, brings it to the
//!   front, rates the photo 2 there, turns Edit RAW+JPEG Partners Together off and rates it 3, and
//!   prints `bench similar partners jpeg=<n> raw=<n>` as the two sidecars read back and `bench
//!   similar culled bars=<n>`, how often the operation bar came up for the looks after. Once both
//!   are renamed it types a title there, brings the grid to the front and prints `bench similar
//!   typed jpeg=<title> raw=<title>`. It exits 1 unless the copies are grouped with their photo,
//!   the grid shares the tab's items, the tab follows the added copy keeping its active photo and
//!   rating, Enter opens that photo, the exact copies are the one duplicate, compare takes the
//!   group, follows it and goes back to the tab, Show 24 More shows the rest of the group, which
//!   the arrows reach, and the first rating reached the CR3 and the second did not, the title
//!   reached it, and the tab neither looked behind the grid nor held the bar.
//! - `VIOLETEAR_BENCH_QUALITY=1` (or `<file.png>` for a picture of the suspects) with a folder
//!   inside `/tmp`: adds two copies of one photo blurred
//!   by a Gaussian of σ 3 and of σ 5, waits for the analysis pass, lists the quality suspects of
//!   the whole library as `bench quality suspects=<n> <rel>:<reasons> …`, selects them all,
//!   presses `C` and prints `bench quality compare pool=<n> of=<m> back=<view>` once compare
//!   steps through them (a picture at `<file>.compare.png`) and Escape has gone back. Then it
//!   rejects them all and prints `bench quality rejected <rel> flag=<f>` as the first copy's
//!   sidecar reads back, `bench quality kept selected=<n> of=<m>` once the write's news has the
//!   tab scan again, `bench quality unselected kept=true` once a scan left them unselected, and
//!   `bench quality opened <rel>` once activating that copy, as Enter does, shows it in the loupe.
//!   It exits 1 unless the copy is a suspect, compare takes the selected suspects and goes back to
//!   the tab, the copy's sidecar holds the reject, the scans after it keep every suspect selected
//!   and then none and the loupe opens on it. Renamed there, the copy's news must not have the tab
//!   scan behind the loupe, `bench quality behind scans=0`, and once in front it lists the copy
//!   under its new name, `bench quality renamed reasons=true`. Last, with the grid searched down to
//!   one photo and the tab in front, it prints `bench quality offered compare=true grid=1`, exiting
//!   1 where Compare went by the grid's photos instead of the tab's.
//! - `VIOLETEAR_BENCH_VIDEO=1` with a folder inside `/tmp` whose first video `make drills` made a
//!   real clip of: opens it in the loupe with Play Videos Automatically off and prints `bench
//!   video still playing=false frame=640 at=0.0 s muted=true` as it waits muted on its first
//!   frame. Opened again it plays, and the drill prints `bench video keys seek=+5,-5,+5 s
//!   button=true volume=0.90 muted=true unmuted=true` once it has played a fifth of a second
//!   muted, `.`, `,` and `.` landed five seconds on, back and on, its volume button unmuted it and
//!   Down and `V` twice turned it down, muted and unmuted it. Once Space paused it and the grid
//!   brought to the front let its file go it turns Play Videos Automatically off, brings the
//!   loupe's tab back and prints `bench video resumed on=true left=<s> s playing=false
//!   muted=false volume=0.90` as it waits where it was left with the sound it was left with, then `bench video <name> prepared <ms> duration <s>
//!   playing=true paused=true released=true placeholder-error="<why>"` once the empty
//!   placeholder said why it cannot play. `hold` opens the clip to play and stays, for a picture.
//! - `VIOLETEAR_BENCH_SLIDESHOW=1` with a folder inside `/tmp`: runs the slideshow over the grid's
//!   first five images every half a second and prints `bench slideshow transition <n> <ms>
//!   ready=<bool>` for each, the time since the one before and whether its decode was ready by
//!   its turn, then `bench slideshow done photos=5 transitions=5 waited=<n>`. `hold` shows them
//!   every six seconds with a slow crossfade and stays.
//! - `VIOLETEAR_BENCH_PRINT=<file.pdf>` (or `1` for `print.pdf` beside the library) with a folder
//!   inside `/tmp`: prints three images, one with an exposure and a crop made in memory, one
//!   turned upright by its EXIF and `DSCF0401.JPG`, to the PDF through the print operation and
//!   prints `bench print pages=3 turns=portrait,portrait,landscape bytes=<n> ms=<t>` as poppler's
//!   `pdfinfo` reads the file, or `bench print skipped` without `pdfinfo`. `dialog` opens the
//!   print dialog on them and stays.
//! - `VIOLETEAR_BENCH_SHELL=open`, `=back` then `=lost`, three launches with a folder inside `/tmp`
//!   on one scratch state from `build-aux/headless.sh`: `open` runs `violetear-cli query
//!   'rating:>=4'` in a new terminal and prints `bench shell open <ms> prompt <ms> query <ms>
//!   lit=<bool> f10=<shell|menu|nowhere>`, from asking for the terminal to its attach running and
//!   to its first prompt, and from typing the query to its answer, whether the answer's photo lit
//!   under the pointer and where F10 went with `cat -v` running, prints `bench shell linked
//!   opened=true` once a link to a photo copied in the moment before, which the index has yet to
//!   list, opened it in the loupe, then moves the shell into `2025` and closes the window. `back`
//!   prints `bench shell back listed <ms> attached=false replayed
//!   <ms> folder=<bool>` once the shell is attached again with its screen and folder replayed, and
//!   closes the window. With the holder ended before it, `lost` prints `bench shell lost
//!   folder=<bool>` once the shell has started again in `2025` and `bench shell fresh
//!   folder=<bool>` once one has started in `2026`, where it was as its holder ended under its tab,
//!   then `bench shell asked=<label>
//!   kept=<n>` once Close Tab has asked before ending its `sleep`, answers Close and prints
//!   `bench shell ended held=<n> recorded=<n> tabs=<n>` as the holder and the state directory list
//!   what is left, ending the holder with `fuser -k` on its lock. `hold` runs the query and stays, for a picture.
//!   `leave`, `quit` and `idle` start without a library on a copy named `copy` in the scratch
//!   directory and print `bench shell launched beside=<bool> stands=<bool> kept=<n>` as a second
//!   launch names a folder while the closing window asks, `bench shell landing=<question> kept=<n> library=<bool>` as a library
//!   elsewhere lands over their shells, `bench shell leave closing=<question> opening=<question>
//!   kept=<n> library=<bool> opened=<bool> tabs=<n>` and `bench shell closing <question>` as the window
//!   closes and a library opens over their shells, and without `violetear-cli` `bench shell
//!   cancelled closing=<question> edits=1` as a Cancel keeps an edit not saved and `bench shell
//!   given-up cancelled=1,2,3 kept=true` as a Cancel at any of the closing window's questions keeps
//!   the program, the edit and a shot that cannot be saved. `shows` and `beside` are two
//!   launches at once on one library and print `bench shell beside listed=<n> attached=<n>` and
//!   `bench shell shows kept=<bool> gone=<bool> recorded=<bool>`, the first window's shell kept
//!   beside the second, then gone to a terminal that takes it over and still written down. It
//!   refuses a `VIOLETEAR_HOLD_DIR` outside the scratch directory, so it never reaches the user's
//!   holder.

//! - `VIOLETEAR_BENCH_PRESET_EXPORT=1` with a folder inside `/tmp`: gives `DSCF0401.JPG` and
//!   `DSCF0402.JPG` a place in their sidecars, keeps an export preset of a JPEG at a long edge of
//!   800 with a watermark and no place, saves the two with it through the batch dialog into
//!   `preset-export/` beside the library, and prints `bench preset-export <file> <w>x<h>
//!   gps=<stripped|kept>` for each, then `bench preset-export ok`. It exits 1 unless both lost
//!   their place and the large photo came out at 800. With `again` (or `<file.png>` for a picture
//!   of a preset's name being typed), in a second launch on the same library, it opens Save as
//!   Preset… over the batch dialog and prints `bench preset-export named=<label> typed=<label>
//!   offered=<names>`, its button with the preset picked as the name and with `We` typed, and the
//!   names offered for that, then `bench preset-export remembered=<name> deleted=<name>`, the
//!   preset the batch dialog starts at and the one it starts at once that preset is deleted,
//!   exiting 1 unless they are `_Overwrite`, `_Save`, `Web 800`, `Web 800` and `None`.
//! - `VIOLETEAR_BENCH_BUSY=1`: holds the window's operation bar as a work does and prints `bench
//!   busy quick=<s> before=<s> pulsing=<s> filled=<s> after=<s>`, what it shows for a work ended
//!   within 160 ms, then for a longer one before 160 ms, after it, filled halfway and once ended,
//!   each `off`, `pulse` or the fraction. It exits 1 unless they are `off`, `off`, `pulse`, `0.50`
//!   and `off`. A value that is no `1` names a picture of the window while the bar pulses.
//! - `VIOLETEAR_BENCH_STOP=1`: has the analysis pass say it has photos left, holds the window's
//!   operation bar with a work that can be stopped and prints `bench stop quick=<s> pass=<s>
//!   before=<s> offered=<s> stopped=<b> after=<s> ended=<s>`, what the status bar shows at its
//!   start before the pass has run for 160 ms and after it, before the work has and after it,
//!   whether pressing Stop stopped the work, and what shows once it is pressed and once the pass
//!   has ended. It exits 1 unless they are `empty`, `line`, `line`, `stop`, `true`, `line` and
//!   `empty` and the bar kept its height. A value that is no `1` names a picture of the window
//!   while Stop shows.
//! - `VIOLETEAR_BENCH_BATCH_STOP=1` with a folder inside `/tmp` of a thousand photos or more: saves
//!   them all through the batch dialog twice, once stopped by its Cancel and once by the palette's
//!   Stop with the dialog left by Escape after an Enter that does nothing, and prints `bench
//!   batch-stop <cancel|palette> offered=<bool> listed=<bool> stopped=<bool>`, whether the
//!   operation bar and the palette go on offering Stop once it was asked for and whether photos
//!   were left unsaved. It exits 1 unless they are `false`, `false` and `true`.
//! - `VIOLETEAR_BENCH_MAP=1` with a folder inside `/tmp`: places four photos of the Family folder
//!   in Zürich through the core, opens the map on the whole library by Ctrl+Shift+M, and prints
//!   `bench map fitted zoom=<z> markers=<n> clusters=<m> photos=<p> located=<l> tiles=drawn` once
//!   it has fitted every place and drawn that view's tiles, then `bench map zoom=13 markers=<n>
//!   clusters=<m> photos=<p>` zoomed into the Alps and `bench map apart zoom=13 overlaps=<o>`, then
//!   `bench map zurich markers=<n> nudged=<k>` at Show on Map's zoom over Zürich. Then it moves
//!   those four photos across the antimeridian, two of them a stone's throw apart on it, and shows
//!   the Family folder, printing `bench map seam fitted zoom=<z> markers=<n> photos=4 shown=<s>`
//!   once the fit has drawn its markers and `bench map seam joined west=<w> east=<e>`, the photos
//!   the cluster on the antimeridian shows at zoom 10 from either side of it. It exits 1 unless the
//!   fit shows every located photo, its tiles are drawn within five seconds, the Alps part into
//!   markers none of which overlap, a marker over Zürich steps off the city's name, the fit across
//!   the antimeridian goes past zoom 5 with every photo drawn and the cluster on it shows both its
//!   photos from either side. Then it shows the whole library at zoom 0, presses `-` twice and
//!   scrolls the wheel out over the map, printing `bench map floor zoom=<z> floor=<f>
//!   centre=0.0,0.0`, clicks the largest cluster, printing `bench map fan clicked markers=<n>
//!   photos=<p>`, presses Escape,
//!   Space on the cluster and Right, printing `bench map fan keys first=0 right=1`, and `+`,
//!   printing `bench map fan zoomed folded=true`. It exits 1 unless the zoom stays at the world's
//!   height and the map where it was, the fan shows each photo up to 16 markers, the last a "+N"
//!   one, Escape and the zoom
//!   fold it and Space and the arrows give its markers the keyboard.
//! - `VIOLETEAR_BENCH_GEOTAG=1` with a folder inside `/tmp`: writes a GPX beside it that covers the
//!   first half of the Family folder's photos, opens the Geotag dialog on that folder with it, and
//!   prints `bench geotag matched=<n> unmatched=<m>` from its plan. It scrolls a wheel's notch
//!   over the clock's hours and the largest gap through `build-aux/xtest.py` and prints `bench
//!   geotag scroll over=true value=<v>-><v> page=<p>-><q> …` for each, exiting 1 unless their
//!   values stayed and the dialog scrolled, and `bench geotag narrow needs=<px> has=<px>` in a
//!   window of 360 px, exiting 1 where its page needs more than it has. Then it deletes the last
//!   photo the plan places, applies the plan, prints `bench geotag <rel> lat=<..> lon=<..>
//!   written=<n> failed=1 undo=<n>` as the first photo's sidecar reads back, and runs the toast's
//!   Undo until `bench geotag undone <rel> place=none`. It exits 1 unless the deleted photo alone
//!   failed and Undo covers exactly the photos written.
//! - `VIOLETEAR_BENCH_REMOTE=<library>` with a library inside `/tmp`: opens it as a library on a
//!   host through the `violetear-cli serve` beside the app on a local pipe, as no machine logs into
//!   itself over ssh without a prompt, and prints `bench remote opened <ms>`, `bench remote grid
//!   <ms> painted=<n>` once the grid's thumbnails came through the server, `bench remote offered
//!   import=true`, `bench remote loupe <ms>` once the loupe decoded the fetched copy, and `bench
//!   remote rated <rel> rating=3 <ms>` once `3` there reached the sidecar the server wrote. It
//!   then saves the photo brightened beside the copy as Save As does and prints `bench remote
//!   saved <path> rating=3 <ms>` once the rating is in the sidecar beside it.
//! - `VIOLETEAR_BENCH_DAV=<library>` with a library inside `/tmp`: the same through violetear-dav's
//!   test server on a local port, with the password passed in directly, as `bench dav …` lines.
//!   `VIOLETEAR_BENCH_HOLD=1` stops either at the grid and stays, for a picture.
//! - `VIOLETEAR_BENCH_DAV_AGAIN=<library>` with a library inside `/tmp`: picks it among the recent
//!   ones as a Nextcloud's whose app password has been revoked and prints `bench dav-again signed in
//!   refused=1 sign-ins=1 kept=Ok(Some("secret"))` once it is signed in again and open, then `bench
//!   dav-again reopened sign-ins=1` once the password kept opened it after another library, or
//!   `bench dav-again skipped` without `gnome-keyring-daemon` (`remote.rs`).
//! - `VIOLETEAR_BENCH_REMOTE_DELETE=<library>` and `VIOLETEAR_BENCH_DAV_DELETE=<library>` with a
//!   library inside `/tmp`: open it as `VIOLETEAR_BENCH_REMOTE` and `VIOLETEAR_BENCH_DAV` do and
//!   delete the closed stack of `IMG_0102.JPG` by Move to Trash…, answering its one question,
//!   printed as `bench <drill> asked "<heading>" "<body>"` and pictured into
//!   `VIOLETEAR_BENCH_ELSEWHERE_SHOT` where it names a file, then print `bench <drill> deleted
//!   photos=2 files=<m> next=<rel>` once the stack's photos and sidecars are gone and the grid
//!   selects the photo after it, and on a host `bench remote-delete removed loupe=<rel>` once the
//!   loupe stepped on from a photo another tool removed there.
//! - `VIOLETEAR_BENCH_REMOTE_RENAME=<library>` and `VIOLETEAR_BENCH_DAV_RENAME=<library>` with a
//!   library inside `/tmp`: open it as `VIOLETEAR_BENCH_REMOTE` and `VIOLETEAR_BENCH_DAV` do,
//!   rename `DSCF0004.JPG` by `{name}-r` through the Rename dialog, planned and run on the host or
//!   the server and pictured into `VIOLETEAR_BENCH_ELSEWHERE_SHOT` where it names a file, and print
//!   `bench <drill> renamed <rel>` once the library there holds it under the new name and the
//!   grid's item took it, then walk the window's history back and print `bench <drill> undone
//!   <rel>` once it holds it under its name again.
//! - `VIOLETEAR_BENCH_REMOTE_GEOTAG=<library>` and `VIOLETEAR_BENCH_DAV_GEOTAG=<library>` with a
//!   library inside `/tmp`: open it as `VIOLETEAR_BENCH_REMOTE` and `VIOLETEAR_BENCH_DAV` do,
//!   geotag the Family folder from a GPX beside it through the Geotag dialog and print `bench
//!   <drill> placed=<n> <rel> lat=<..> lon=<..>` once the first photo's sidecar holds its place,
//!   then run the toast's Undo and print `bench <drill> undone <rel> place=none` once it is gone
//!   again.
//! - `VIOLETEAR_BENCH_REMOTE_DUPLICATES=<library>` with a library inside `/tmp`: opens it as
//!   `VIOLETEAR_BENCH_REMOTE` does, copies `IMG_0105.JPG` on the host, opens Find Duplicates…, read
//!   on the host, and prints `bench remote-duplicates groups=<n> <paths>` once a group holds both.
//! - `VIOLETEAR_BENCH_REMOTE_BATCH=<library>` and `VIOLETEAR_BENCH_DAV_BATCH=<library>` with a
//!   library inside `/tmp`: open it as `VIOLETEAR_BENCH_REMOTE` and `VIOLETEAR_BENCH_DAV` do, save
//!   two rated photos and one removed on the host meanwhile into a folder here through Apply a
//!   Preset to the Selection…, pictured into `VIOLETEAR_BENCH_ELSEWHERE_SHOT` and once it is done
//!   into `VIOLETEAR_BENCH_ELSEWHERE_AFTER` where they name files, and print `bench <drill> saved=2
//!   failed=1 ratings=<r>,<r>` once the two lie there with their ratings and the third alone failed.
//! - `VIOLETEAR_BENCH_REMOTE_IMPORT=<library>` and `VIOLETEAR_BENCH_DAV_IMPORT=<library>` with a
//!   library inside `/tmp`: open it as `VIOLETEAR_BENCH_REMOTE` and `VIOLETEAR_BENCH_DAV` do,
//!   import a card beside it through the Import dialog twice, its plan pictured into
//!   `VIOLETEAR_BENCH_ELSEWHERE_SHOT` where it names a file, and print `bench <drill> copied=<n>
//!   again=0 skipped=<n>` once each file lies there whole and the grid lists the photos. Over WebDAV
//!   it then breaks the link off on the way of another import, pictured into
//!   `VIOLETEAR_BENCH_ELSEWHERE_AFTER`, and prints `bench dav-import cut arrived=<n> then=<m>` once
//!   an import with the link back brought the rest.
//! - `VIOLETEAR_BENCH_PALETTE=1` with a folder inside `/tmp`: prints the library's photo count,
//!   opens the palette on the commands and prints `bench palette commands first-rows <ms>
//!   rows=<n>`, from asking for it to the first frame with rows, types `3 st` and prints the first
//!   rows, and picks 3 Stars, printing `bench palette ran "3 Stars" <rel> rating=3` as the grid's
//!   photo's sidecar reads back. Then it opens Go to Photo and prints `bench palette photos listed
//!   <ms> rows=<n>`, to the first frame with the library's photos listed, types `dscf0401` and
//!   prints the first rows, and picks the first, printing `bench palette opened <rel>` once the
//!   loupe shows it. Last it rates that photo 2 in the loupe and prints `bench palette rated
//!   kept=true` once the index has the rating, then copies the photo and prints `bench palette
//!   added dropped=true` once the copy's news drops the list, exiting 1 where the rating's news
//!   dropped it. It writes, so it refuses a library outside `/tmp`.
//! - `VIOLETEAR_BENCH_UNDO=1` with a folder inside `/tmp`: rates the grid's photo through its
//!   culling key, then undoes and redoes it through the window's history, printing `bench undo
//!   <rated|undone|redone> <rel> rating=<n> undo=<on|greyed|hidden> redo=…` as the sidecar reads
//!   back each time, and exits 1 unless the stars and the header's Undo and Redo follow. Then
//!   with the Info pane in front on two photos it presses `5`, printing `bench undo info
//!   stars=5` once the pane shows it, writes the second one's sidecar beside violetear, printing
//!   `bench undo info mixed=true` once the pane follows the index's news, types a Title, a
//!   Caption and a Copyright on the first photo and selects the second, printing `bench undo info
//!   typed=true` where each keeps its own, empties a Copyright given to a photo with one in its
//!   EXIF and undoes both, printing `bench undo info copyright=<text>` where the photo's own shows
//!   again, and presses Tab in the Tags entry, printing `bench undo tab
//!   focus=<widget>`, and exits 1 where Tab stopped on a details value. It writes, so it refuses a
//!   library outside `/tmp`.
//! - `VIOLETEAR_BENCH_OPEN=<map|seam|info|geotag|geotag-seam|export|nextcloud>` with a folder
//!   inside `/tmp`: opens the Map tab, the Map tab on the Family folder with four of its photos
//!   placed across the antimeridian, the Info pane on a photo placed in Zürich, the Geotag dialog
//!   with the geotag drill's track or one across the antimeridian a point every ten minutes, the
//!   batch dialog with the preset export drill's preset, or Add Nextcloud Account… signing in
//!   through the test server over the folder, and leaves it to the pointer for a screenshot. It
//!   prints nothing and does not quit.
//! - `VIOLETEAR_BENCH_ZOOM=1` (or `<file.png>` for a picture after the steps) with a folder: opens
//!   `DSCF0401.JPG` in the loupe and zooms it five wheel notches in and five out with Ctrl held,
//!   through `build-aux/xtest.py`, at 100 % in the middle of the view and near its corner and
//!   fitted off its middle, then through a pinch's zooms. After each step it prints `bench zoom
//!   <leg> zoom=<z> drift=<dx>,<dy>`, how far in pixels the point under the pointer before it
//!   moved, a side the photo does not fill being `centred`, and then `bench zoom <leg>
//!   worst=<px>`, exiting 1 where that passes two pixels. Then it zooms a photo of the generated
//!   size to 300 % off its middle, steps three photos on at once with each decode held back and
//!   prints `bench zoom step zoom=<z> centre=<x>,<y> of <x>,<y>`, and steps once more fitted,
//!   printing `bench zoom step fitted=true`, exiting 1 where a step lost the zoom or the centre or
//!   zoomed a photo stepped to from a fitted one. Then it steps three on from 300 % again and fits
//!   the photo while it decodes, printing `bench zoom step ctrl0 fitted=true`, and steps from a
//!   photo at 200 % across a video, printing `bench zoom step video kept=true`, exiting 1 where
//!   the kept zoom overrode the fit or the video lost it.
//! - `VIOLETEAR_BENCH_LOADING=1` (or `<file.png>` for pictures of the loupe's spinners) with a
//!   folder: opens a small photo in the loupe and prints `bench loading quick landed=<ms>
//!   spinner=false`, then with every decode held back 400 ms another photo as `bench loading slow
//!   spinner-at=<ms> landed=<ms>` without its thumbnail, a photo with its thumbnail as `bench
//!   loading stand-in shown=<ms> landed=<ms> spinner=false blurred=false`, its thumbnail blurred
//!   in its place from the first frame and no spinner, the large photo zoomed to 100 % as `bench
//!   loading sharper landed=<ms> spinner=false` once it is decoded whole, its preview up with no
//!   spinner meanwhile, a run of up to 30 photos stepped
//!   through at once as `bench loading stepped photos=<n> landed=<ms> dropped=<k>`, `k` counting
//!   the decodes of photos stepped past let go of before they started, what the loupe holds after
//!   a step on and one back as `bench loading ahead on=-1,0,1,2 back=-2,-1,0,1`, by place from the
//!   photo shown, an edited photo with its
//!   render held back too as `bench loading edited spinner-at=<ms> landed=<ms>`, the large photo
//!   with the window made smaller during its decode as `bench loading resized photo=<w>x<h>`, two
//!   photos compared and the candidate stepped on at 200 % as `bench loading compared
//!   photo=<w>x<h> zoomed=<w>x<h>`, one stepped to at 400 % as the window is made smaller as `bench
//!   loading resized-zoomed photo=<w>x<h>`, each landed where its stand-in was, a RAW whose picture
//!   is smaller than its view beside the photo it was made from as `bench loading small-raw
//!   compared=<w>x<h> surveyed=<w>x<h>,<w>x<h>`, landed where its stand-in was in compare and drawn
//!   as large as that photo in survey, a photo whose
//!   thumbnail only the cache holds and one with a camera's preview in it as `bench loading
//!   cached|preview shown=<ms> landed=<ms>`, and three photos
//!   in survey as `bench loading survey spinner-at=<ms> painted=<ms>`. It exits 1 where the quick
//!   photo showed a spinner or a slow one showed none, or showed it before 160 ms, where the
//!   stand-in or the zoom past the preview showed one, where no decode of a photo stepped past was
//!   let go, or where the edited photo went blank before its render landed.
//! - `VIOLETEAR_BENCH_RAW_STEP=<RAW>` with a folder inside `/tmp`: copies the RAW into `Raws/` six
//!   times, opens the first in the loupe once each has its thumbnail and steps on every 400 ms,
//!   printing from each ask the first frame showing the RAW and the first showing its development
//!   as `bench raw-step step <n> shown=<ms> developed=<ms>` and `bench raw-step run
//!   developed=<k>/<m> cpu=<s> wall=<s>` (`rawstep.rs`), which `make drills` leaves out, as no RAW
//!   of a camera's size is committed.
//! - `VIOLETEAR_BENCH_SPEED=1` with a folder inside `/tmp`: writes a 33 MP JPEG and its hard links
//!   into `Big/`, opens the first in the loupe once each has its thumbnail and the analysis pass
//!   has measured it, and steps on every 400 ms, printing from each key the first frame showing its
//!   photo, the first showing it without a blur and the first showing it sharp as `bench speed
//!   open|step <n> first=<ms> clear=<ms> sharp=<ms>` and `bench speed run shown=<n>/<m>
//!   sharp=<k>/<m> blank=<ms>`. `24`, `33`, `24p` and `33p` name the photo's megapixels and
//!   whether it embeds a preview, and time more ways to step (`speed.rs`).
//! - `VIOLETEAR_BENCH_TREE=1` (or `<file.png>` for pictures of the tree) with a folder inside
//!   `/tmp`: adds `Burst/` with 3000 photos, links to one, and once the watcher has brought them
//!   in opens it in the Folders pane and prints `bench tree expanded rows=<n> photos=<m> <ms>
//!   longest-stall <ms>`, from opening it to the first frame with its rows and the longest the
//!   main loop went without a turn meanwhile, exiting 1 unless its rows are in their natural
//!   order. Then it opens one of them in the loupe through the tree, steps on and prints `bench
//!   tree followed <rel>` once the tree's selection has followed, and with the grid in front picks
//!   a photo of another folder and prints `bench tree picked <rel> folder=<folder>` once the grid
//!   has it selected, and `bench tree menu sections=<n>` once the Menu key has opened the photo
//!   menu on its row, then `bench tree folder menu folder=<labels> root=<labels>` for the menus
//!   of the Alps folder and the root, exiting 1 unless both offer Open in Files. It prints `bench
//!   tree stack closed <rel>` once the next photo picked outside the stack a pick opened has
//!   closed it, then clicks the rows by XTEST and prints
//!   `bench tree clicked again <rel>` once a click on the photo's row picked already has picked
//!   it again, `bench tree clicked folder=<rel>` once a click has opened a folder, one on its
//!   arrow closed it and a double click opened it alone, and `bench tree clicked root open=true`
//!   once a click on the root row has shown the whole library and neither it nor `-`, `/` or
//!   Shift+Left has closed the root. It writes, so it refuses a library outside `/tmp`.
//! - `VIOLETEAR_BENCH_SIDEBAR=1` (or a folder for pictures of the Info and Edit panes, light and
//!   dark, as the sidebar opens and dragged to its narrowest) with a folder: opens `DSCF0401.JPG`
//!   in the loupe with the Edit pane in front and every section open, lays Black & White by its
//!   toggle and Warm's values through their sliders, and prints `bench sidebar looks on=<names>`,
//!   then the sidebar's and each pane's minimum width as `bench sidebar min=<w> <pane>=<w> …`, the
//!   Auto buttons' sizes at the narrowest beside a look's height as `bench sidebar
//!   autos=<w>x<h>,<w>x<h> look-height=<h>`, the labels the narrowest sidebar cuts as `bench
//!   sidebar narrowest cut=<labels>`, and last `bench sidebar width=<w> narrowest=<n>
//!   cut=<labels>`, those cut at 280 px. It exits 1 unless both looks show as on, the Auto buttons
//!   are of one size and a look's height, the sidebar opens at 280 px and drags down to 200 px,
//!   and neither pane cuts a label at 280 px.
//! - `VIOLETEAR_BENCH_DELETE=1` (or `<file.png>` for pictures of its two questions) with a folder
//!   inside `/tmp`: deletes the closed stack of `IMG_0102.JPG` in the grid and then `DSCF0405.JPG`
//!   in the loupe by Delete, answering Move to Trash and the Delete Permanently that follows where
//!   GIO refuses the scratch directory's trash, and prints `bench delete stack photos=<n>
//!   files=<m> next=<rel> via=<trash|delete>` once the stack's photos and sidecars are gone and
//!   the grid selects the photo after it, `bench delete loupe shown=<rel> unsaved=0` once the
//!   loupe shows the photo after its own, edited first, whose question names the edits not saved,
//!   which go with it, `bench delete split left=<rel> right=<rel>` once two loupes on one photo
//!   have both stepped on from it, `bench delete compare candidate=<rel>` once compare's
//!   candidate has stepped on, and `bench delete behind candidate=<rel> survey=3` once compare and
//!   survey behind a loupe let go of its photo, which the grid does not list, the loupe having had
//!   the keyboard again as its tab came back while the grid turned to another folder (`trash.rs`).
//! - `VIOLETEAR_BENCH_SPLIT=1` (or `<file.png>` for a picture of the split view) with a folder:
//!   opens `DSCF0401.JPG` in the loupe with the Edit pane in front, turns the wheel over a slider
//!   and over the crop's aspect with every section open and prints `bench sidebar scroll
//!   slider=kept pane=moved aspect=kept controllers=0` once the pane alone scrolled, presses `Y`
//!   through `build-aux/xtest.py`, and prints `bench split pair greyed=true` where Undo and Redo
//!   stood greyed in the header before the first edit, and `bench split unedited toggle=hidden
//!   y=off edited=true` once raising its exposure a stop has shown the header's Before and After,
//!   while `Y` before it turned nothing on. Then it presses `Y` again and prints `bench split on
//!   left=<a>-><b> right=<a>-><b> header=true` once the left of the divider shows the original
//!   and the right the edit, `bench split dragged at=0.75` once a drag moved the divider a quarter
//!   of the photo, `bench split held frames=<n>`, the frames drawn in a second of holding `\`, 5
//!   at most, `bench split backslash tap=on,off hold=on,off` once two taps of `\` turned the
//!   original on and off and a hold showed it only while held, `bench split header clicks=off,on
//!   grid=hidden` once two clicks on the header's Before and After turned the split view off and
//!   on and the grid in front hid it, and `bench split slow pair=shown` where Undo and Redo stayed
//!   in the header while the next photo was decoded (`split.rs`).
//! - `VIOLETEAR_BENCH_RELOAD=1` (or `<file.png>` for a picture of the banner) with a folder inside
//!   `/tmp`: opens `DSCF0401.JPG` in the loupe, raises its exposure a stop and writes another
//!   photo over its file, and prints `bench reload asked` once the banner asks, `bench reload kept
//!   same=true part=false` once Keep Editing kept the old preview with no part of the new file at
//!   100 %, `bench reload dropped reloaded=true` once undoing the edit reloaded it, `bench reload
//!   reloaded exposure=1.0` once Reload decoded a second write with a new edit over it, and
//!   `bench reload unedited reloaded=true banner=false` once a write over it unedited reloaded it
//!   without asking (`reload.rs`).
//! - `VIOLETEAR_BENCH_LOUPES=1` with a folder inside `/tmp`: opens a loupe behind the grid's tab
//!   and one in a pane beside it, and prints `bench loupes edited both=true histogram-kept=true`
//!   once an edit reached both on one photo and the Edit pane kept its histogram as the one behind
//!   rendered another, `bench loupes renamed behind=<name>` once the one behind
//!   follows a rename, `bench loupes saved kept=true` where it stays on a photo another tool saved
//!   by a rename over it and on one gone for a moment, `bench loupes removed behind=<name>
//!   beside=<name>` once both step on past three photos removed at once, and `bench loupes end
//!   beside=<name>` once one steps back from the last photo, on which it stayed as it became a link
//!   the library hides, until that link went. A photo removed with edits not saved
//!   prints `bench loupes unsaved kept=true then=<name>` once both stayed until its edits were
//!   undone, one saved over and renamed while the grid lists another folder `bench loupes unlisted
//!   reloads=2 renamed=<name> one-item=true`, `bench loupes elsewhere behind=<name>
//!   beside=<name>` once both stepped to the one photo of the folder the grid lists, one by an
//!   arrow and one as its photo was removed, `bench loupes lone front=grid` once that one is
//!   removed too, and `bench loupes reopened followers=4` once the library, opened again, let its
//!   first loupes go (`loupes.rs`).
//! - `VIOLETEAR_BENCH_GONE=1` with a folder inside `/tmp`: opens compare and survey behind the
//!   grid's tab, prints `bench gone changed compare=4 survey=4` once both reloaded a photo saved
//!   over and show the stars it got while the grid lists another folder, `bench gone stepped
//!   was=<stars> compare=5` once compare stepped to a photo rated meanwhile, and then `bench gone
//!   <leg> compare=<select>,<candidate> survey=<names>` for `renamed`, once both follow renames
//!   while the grid lists another folder, `removed` once another tool removed photos there, `saved`
//!   for a photo that was gone for a moment and `unsaved` for one with edits not saved, which both
//!   keep, and `settled` once those edits went, then `bench gone closed front=Loupe` once the tabs
//!   of both closed behind the loupe with no photo left (`gone.rs`).
//! - `VIOLETEAR_BENCH_DAV_LOADING=<library>` with a library inside `/tmp`: opens it through
//!   violetear-dav's test server with each answer held back 100 ms, and prints `bench dav-loading
//!   held places=<n> photos=<m> rows=<k>` once the grid holds places for the photos still coming,
//!   `bench dav-loading landing photos=<m> places=<n> rows=<k> bar=<shown>` once some have landed
//!   with the operation bar up, and `bench dav-loading landed photos=<m> rows=0 bar=off
//!   said-empty=<bool>` once the walk has landed, whether the grid said it was empty meanwhile.
//!   `VIOLETEAR_BENCH_LOADING_SHOTS=<folder>` takes a picture at the last two.
//! - `VIOLETEAR_BENCH_REMOTE_LOADING=<library>` with a library inside `/tmp`: the same of a library
//!   served by `violetear-cli serve` on a pipe, with a thousand photos more made in it and its walk
//!   held at the last one until `landing` is out, each line starting `bench remote-loading`.
//! - `VIOLETEAR_BENCH_WINDOWS=1` with a folder inside `/tmp`: runs New Window twice and prints
//!   `bench windows new windows=2 start=true`, opens the launch's empty library from the first
//!   window as Open Folder… does and prints `bench windows folder windows=2 here=<name>
//!   there=<name>` once the start screen took it, opens it again and prints `bench windows raised
//!   windows=2`, then picks a third library in Open Recent with Shift+Return through
//!   `build-aux/xtest.py` and prints `bench windows here windows=2 here=third` once it took the
//!   first window's place. Then it launches violetear again on the library the second window has
//!   open and on the first one, printing `bench windows launched raised=2 new=3` once that opened
//!   in a window of its own. It exits 1 where a window too many opens, the first loses its library
//!   before Shift+Return, or a library opens before a slow write has landed or holds the main loop
//!   over it.
//! - `VIOLETEAR_BENCH_SINGLE=1` with a photo inside `/tmp`: prints `bench single opened=<rel>
//!   grid=false map=false duplicates=false search=false rate=true` once the window with no library
//!   shows it in the loupe, presses Right, `3` and Escape there and prints `bench single
//!   stepped=<rel> rated=3 title=<rel>` once the next photo's sidecar holds the rating, raises its
//!   exposure in the Edit pane and saves it as Save As does, printing `bench single saved=<name>`
//!   once it is in `edited` beside it, and over the photo itself, printing `bench single
//!   overwrote=<rel> offered=true written=true unsaved=0 reloads=0 rated=3`, launches violetear
//!   again on a photo of the Family folder and prints `bench single handed windows=2 opened=<rel>`
//!   once a window of its own shows it, then again on the first photo and prints `bench single
//!   same-folder windows=2 shown=<rel>` once the first window shows it. Launched on two photos of
//!   the Lisbon folder and one of the Coast folder, it prints `bench single several windows=4
//!   opened=<rel>,<rel>` once a window of each shows its first photo. Last it copies a photo into
//!   the first window's folder as `IMG_0199.JPG` and over the photo shown there, and prints `bench
//!   single landed=IMG_0199.JPG reloaded=true` once the window lists the new photo and the loupe
//!   has reloaded the one written over, then splits the photo shown into a second loupe and removes
//!   it, and prints `bench single removed=<rel> shown=<rel>,<rel> title=<rel>` once both have
//!   stepped on. With the other windows closed it renames that photo by F2 and the toast's Undo
//!   names it back, printing `bench single renamed=<name> undone=<name>`, Redo and Undo in the
//!   loupe do both again, printing `bench single redone=<name> undone=<name>`, and Delete moves it
//!   to the Trash, printing `bench single trashed=<name> next=<name> via=<trash|delete>` once the
//!   next photo shows, each with nothing of violetear's own left in the folder. It exits 1 where
//!   the window offers a view of a whole library, a photo of its folder opens elsewhere or Map's
//!   chord, which has no map to show there, brings up libadwaita's adaptive preview.
//! - `VIOLETEAR_BENCH_START=1` (or `<file.png>` for a picture of each width, as
//!   `<file>.<width>.png`): shows the start page with two recent libraries in a window of 360 px,
//!   at Large Text too (`<file>.360-large.png`), and of 1100 px and prints `bench start width=<px>
//!   needs=<px> elsewhere=<beside|wrapped>`, the least the page needs and how the buttons of a
//!   library elsewhere stand, exiting 1 where it needs more than the window has or a wide one wraps
//!   (`windows.rs`).
//! - `VIOLETEAR_BENCH_CONNECTING=1` with a folder and an `ssh` in `PATH` that never answers: prints
//!   `bench connecting typed` once an address in Open Remote Library connected by Return and Escape
//!   closed it. It picks a library on a host in Open Recent, again from a second window and again
//!   in the first, and prints `bench connecting windows=1 dialogs=1` where one connection alone is on its way, then
//!   `bench connecting again=1` once the library is asked for again after a Cancel (`remote.rs`).
//! - `VIOLETEAR_BENCH_ACROSS=1` with a folder inside `/tmp`: places the start screen beside the
//!   library's window, drags tabs between the two through `build-aux/xtest.py` and prints `bench
//!   across <leg> here=<file> there=<files> panes=<n> loose=<bool>` for each, the photos of the
//!   loupes the library's window and the other show, the other's panes and whether it still has no
//!   library: `start`, `edge`, `edited`, `folder`, `compare`, `back` and `library` (`windows.rs`).
//!   It exits 1 where a photo never opened, or a tab stayed or went that should not have.
//! - `VIOLETEAR_BENCH_SHOTS=<dir>` beside `VIOLETEAR_BENCH_WINDOWS`, `_PANES`, `_SINGLE` or `_MAP`
//!   writes into `<dir>` a picture of each window once a folder opened in the second, of the two
//!   loupes side by side, of the window with no library once it stepped and once it shows the
//!   photo that landed, and of a fanned cluster.
//! - `VIOLETEAR_BENCH_CHROME=1` with a folder inside `/tmp`: drags the sidebar's divider and prints
//!   `bench chrome dragged width=<px> dragging=<bool>`, whether the divider showed that it was held,
//!   takes the window to 759 and 761 px and back and prints `bench chrome collapse 759=hidden
//!   761=shown width=<px>` with the sidebar's width after it, double-clicks the divider and prints
//!   `bench chrome reset width=<px> kept=<px>`, its width then and after the same way, and splits
//!   the main column and prints `bench chrome divider=<beside|stacked> dragged=<px>
//!   dragging=<bool> reset=<px>`, how far from the middle a drag and a double-click leave the
//!   divider between two panes, and with each layout `bench chrome level layout=<l> tabs=[<y>]
//!   row=<y>`, where the tabs at the top and the sidebar's first row start. It exits 1 where any
//!   of them is off. A value that is no `1` names a folder for pictures of the divider held and of
//!   each layout, light and dark (`chrome.rs`).
//! - `VIOLETEAR_BENCH_PANES=1` with a folder inside `/tmp`: opens the loupe, presses `Ctrl+\`,
//!   Right and `4` through `build-aux/xtest.py` and prints `bench panes split panes=2 loupes=2
//!   left=<rel> right=<rel> current=<rel>` once the second loupe shows the next photo, then clicks
//!   into the first pane and prints `bench panes front=first current=<rel>`, presses `F6` and
//!   prints `bench panes f6 current=<rel>` once the second is in front, presses `Shift+Alt+Right`
//!   on the grid and prints `bench panes moved grid=true panes=2`, closes the first pane's tabs and
//!   prints `bench panes closed panes=1 loupes=1`, moves the map into a pane below, drags the
//!   loupe's tab onto its middle, printing `bench panes dragged into=middle panes=2 second=2`, and
//!   back onto the end of the first pane's bar, printing `bench panes dragged into=bar panes=2
//!   second=1`, then moves it to a new window, printing `bench panes apart windows=2 loose=true`.
//!   It exits 1 where a split, a move, a close or a drag leaves the panes otherwise, the culling
//!   keys miss the photo of the pane in front or the loupe moved to a new window opens no window of
//!   its own. A tab let go outside every window is not dragged, as Xvfb's bare root window never
//!   ends such a drag.
//! - `VIOLETEAR_BENCH_RECENT=1` (or `<file.png>` for a picture of Open Recent) with a folder inside
//!   `/tmp`: adds the launch's empty library and a missing folder to the recent libraries, opens
//!   Open Recent and presses Down and Delete through `build-aux/xtest.py`, printing `bench recent
//!   forgot=true rows=<rows>` once the missing folder is forgotten, then types `lib`, Home and
//!   Delete, printing `bench recent kept=true text=ib` as the text took the key. It picks the
//!   empty library and prints `bench recent opened windows=2 here=<name> new=<name>` once it is
//!   open in a second window while the first keeps its own, then picks it there again and prints
//!   `bench recent raised windows=2` once its window was raised and no third one opened. A click on
//!   a third library with Shift held then prints `bench recent clicked windows=2 here=third` once
//!   it stands in the first window. It exits 1 where Delete forgot the wrong library or none, or
//!   the first window lost its library before that click.
//! - `VIOLETEAR_BENCH_CAMERA=1` (or `<file.png>` for a picture of the Camera tab after its FTP
//!   upload, `<file>.idle.png` and `<file>.focused.png` of its live view before and after a click
//!   focused, `<file>.dropdown.png` of the shutter speed's list popped up, and
//!   `<file>.{ftp-waiting,ftp-sending,ftp-over}.png` of FTP Transfer's page) with a folder inside
//!   `/tmp`: connects the camera crate's fake camera in the Camera tab, which reaches the app only
//!   through `camera::open_with`, printing `bench camera connected <ms>`, and shoots once under the
//!   import's default template, printing `bench camera dated <rel>`, then closes the tab. Then it
//!   puts `tether_001.JPG` in the root, names shots by `tether_{seq:3}` and connects again. It
//!   counts the live view's frames for two seconds, printing `bench camera live fps=<shown>
//!   camera-fps=<handed over> longest-stall <ms>`, brings the grid to the front and the Camera tab
//!   back, printing `bench camera paused fetched=0 resumed=true`. A real click on the live view
//!   prints `bench camera point at=160,144 focused <ms>` once the camera's AF frame stands there in
//!   green with the button that cancels it, three more `bench camera point newest=480,120
//!   touches=3` once the last focused, and the button `bench camera point cancelled` once the
//!   camera's own AF frame is back. A click while the camera focuses by hand and one while it takes
//!   no point each print `bench camera point said "<toast>"`. Then it picks ISO 400 in the strip,
//!   printing `bench camera set ISO=400 pending=true applied <ms>` once the fake camera reports it, then ISO 800 and ISO 400
//!   again while the camera holds it, printing `bench camera repicked ISO=400 held=true kept=800`
//!   once that pick's own timer gave up on it, then ISO 800 taken back for ISO 400 before the camera
//!   reports it, printing `bench camera taken-back Some(("400", false))` twenty live-view frames
//!   later, and turns the camera's shutter dial and gives it a
//!   lens of other apertures, then opens the shutter speed's dropdown, printing `bench camera
//!   opened shutter row=<selected> rows=<listed> in-view=true` once its list, longer than it shows,
//!   shows the speed selected, and `bench camera followed shutter=1/250 aperture=<label>
//!   apertures=5 exposure-shown-only=true` once the strip follows. Then the fake camera finds no
//!   focus, and Shoot prints `bench camera no-focus said <ms>` once the tab said so. Then it shoots
//!   from the tab, fires the camera's own shutter and shoots a RAW+JPEG pair, printing `bench
//!   camera shot|fired|pair <names>` as each lands, and turns the FTP receiver on at any free port,
//!   off again by asking for Camera and on again. A RAW+JPEG pair uploaded to it slowly over two
//!   connections, as an a7C II does, prints `bench camera ftp page sending=4.0 MB,8.0 MB over=1
//!   frames=<n>` once the page told of both files as they came and of the camera's settings after
//!   them, with the live view's frames shown meanwhile, and `bench camera ftp <names>
//!   replies=226,226 landed <ms>`, then `bench camera listed files=7` once the grid lists
//!   them, each on its own, `bench camera toasts=3 shoot-free=true` with three long toasts in a
//!   window of 360 px (`<file>.toasts.png`), and `bench camera closed session=closed ftp=closed`
//!   once closing the tab closed the session and freed the receiver's port. It exits 1 unless
//!   three toasts leave Shoot free, the first takes
//!   `2025/2025-08-03/DSC00001.JPG` and the rest `tether_002.JPG`, `tether_003.JPG`,
//!   `tether_004.JPG` with `tether_004.ARW` and over FTP `tether_005.JPG` with `tether_005.ARW`,
//!   the shot without focus took no name, they hold what the camera sent, none was read before the
//!   camera counted it, no frame was fetched behind the grid or after the camera said a shot waits
//!   in it, a click beside the live view's image or one the camera had no time for reached no
//!   camera, ISO 400 showed as asked until the camera took it, ISO 400 picked again stayed asked
//!   past the first pick's timer, the shutter speed's list showed the speed selected, FTP
//!   Transfer's page took the live view's place with no button to connect and gave it back, Camera
//!   left it alone while a file came in, and each tab's close closed its session.
//! - `VIOLETEAR_BENCH_CAMERA_WIFI=1` (or `<file.png>` for a picture of the Camera tab connected
//!   over Wi-Fi, and `<file>.{empty,changed,mac,fingerprint,forget,said,reconnect,stays}.png` of
//!   the dialog) with a folder inside `/tmp`: has the camera crate's fake PTP/IP responder stand in
//!   for every camera's SSH forward, with a made-up key, and writes another key for
//!   `changed.invalid` into violetear's known_hosts. The camera remembered by an IP address while
//!   Connect over Wi-Fi… is open prints `bench camera-wifi followed listed=true` once the dialog
//!   lists it. Connect over Wi-Fi… to `changed.invalid` prints `bench camera-wifi changed
//!   fingerprint=<fingerprint>` once the dialog stopped at the changed key, and to
//!   `AC-89-95-12-34-56` with Remember off `bench camera-wifi compare fingerprint=<fingerprint>`
//!   once it shows the key's fingerprint to compare. Trust and Connect prints `bench camera-wifi
//!   connected <ms>` once the Camera tab's session is up over PTP/IP, and Shoot `bench camera-wifi
//!   shot <rel>`, then `bench camera-wifi kept cameras=ac:89:95:12:34:56 key=true` and `bench
//!   camera-wifi once keys=1`, the IP address and `changed.invalid`, which has no table, gone, and
//!   `bench camera-wifi closed session=closed` once closing the tab closed the session. The dialog
//!   opened again stops at another key kept for that camera and prints `bench camera-wifi said
//!   "<why>" in-view=true` with the camera listed, and a click on the trash button of its row
//!   prints `bench camera-wifi forgot cameras=0 key=false listed=false`, after which Connect shows
//!   the fingerprint to compare again. Connected once more, the camera drops and offers another
//!   key, and Reconnect prints `bench camera-wifi reconnect changed fingerprint=<fingerprint>
//!   trusts=false` once it stopped at that key's page. A click on the trash button prints `bench
//!   camera-wifi stays cameras=1 said="<why>"` while the key cannot be taken out and `bench
//!   camera-wifi forgotten cameras=0` once it can. It exits 1 where Connect was offered at the
//!   changed key, the fingerprint is not the made-up key's, the shot did not take
//!   `2025/2025-08-03/DSC00001.JPG`, the config or known_hosts did not keep the camera or kept it
//!   once forgotten, what the dialog says was out of view, or it did not say that the password
//!   stays in the keyring, which the private bus lacks.
//! - `VIOLETEAR_BENCH_CAMERA_WAITING=1` (or `<file.png>` for
//!   `<file>.{waiting,again,cancel-tab,gone,cancel-window,cancel-library,landed,discard}.png`) with
//!   a folder inside `/tmp`: puts a plain file where the import template's folder would be made,
//!   fires the fake camera's shutter behind the grid, which a toast says, and prints `bench
//!   camera-waiting toast went <ms>` once the tab came to the front, whose banner says it. A
//!   RAW+JPEG pair after it prints `bench camera-waiting said "<banner>"` once the banner says that
//!   both wait and why. A real click on its Try Again keeps them and brings no toast, a real Ctrl+W
//!   prints `bench camera-waiting tab
//!   asked "<heading>" "<body>"`, and with the camera gone a real click on the window's close
//!   button prints `bench camera-waiting window asked …` and opening the library again `bench
//!   camera-waiting library asked …`, each answered with Cancel. With that file gone a click on Try
//!   Again prints `bench camera-waiting landed
//!   waited/tether_001.JPG,waited/tether_002.JPG,waited/tether_002.ARW`, and one more shot that
//!   waits prints `bench camera-waiting discarded "<heading>" "<body>" landed=2 closed=true` once
//!   Discard closed the tab. With a RAW+JPEG pair an FTP receiver left hidden in the library,
//!   opening that again prints `bench camera-waiting left said "<toast>"` while its folder cannot
//!   be made and `bench camera-waiting left landed` once it can. It exits 1 where a shot was lost,
//!   landed out of order or changed, a toast stood over the tab or nothing asked (`camera.rs`).
//! - `VIOLETEAR_BENCH_RAW=1` (or a folder for pictures of the grid and the loupe) with a folder
//!   inside `/tmp`: writes a DNG of `IMG_0106.JPG` beside it, shows the Alps folder with every
//!   photo on its own and prints `bench raw cell thumbnail=<w>x<h> placeholder=missing` once the
//!   DNG's cell shows its preview and the zero-byte `IMG_0102.CR3` the broken-image sign, `bench
//!   raw zoomed thumbnail=512x341` once a zoom of the grid has grown the DNG's thumbnail, then
//!   `bench raw loupe shown=600x400 full=600x400 editable=false` once the loupe shows the DNG's
//!   preview, exiting 1 where it shows another size or offers the RAW to the editor, and last
//!   `bench raw bare cell=true developed=300x200 full=600x400` for a DNG that holds no preview
//!   (`previews.rs`).
//! - `VIOLETEAR_BENCH_FRAME=1` (or a folder for a picture of the grid) with a folder inside `/tmp`
//!   whose first video `make drills` made a real clip of: shows the Family folder and prints
//!   `bench frame clip=<w>x<h> bars=true placeholder=missing cached=true` once the clip's cell
//!   shows a frame of its colour bars, which the shared cache holds as its thumbnail, past the
//!   black it starts with, while the empty placeholder keeps the broken-image sign and is noted in
//!   the cache's `fail/`, and `bench frame survey painted=2` once survey, with the thumbnail gone
//!   from the cache, has had one made too (`previews.rs`).

mod camera;
mod chrome;
mod commands;
mod content;
mod dialogs;
mod edit;
mod gone;
mod grid;
mod library;
mod loupe;
mod loupes;
mod output;
mod places;
mod previews;
mod rawstep;
mod reload;
mod remote;
mod shell;
mod shows;
mod sidebar;
mod speed;
mod split;
mod survey;
mod tags;
mod trash;
mod tree;
mod views;
mod windows;

pub use dialogs::{imported, renamed};
pub use edit::exported;
pub use places::geotagged;

use crate::window::Window;
use adw::prelude::*;
use gtk::{gdk, glib};
use std::cell::Cell;
use std::panic::Location;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::time::{Duration, Instant};
use violetear_core::Event;

thread_local! {
    /// Whether the library's walk has reached the window.
    static WALKED: Cell<bool> = const { Cell::new(false) };
    /// Where the drill last began to wait.
    static WAITS: Cell<Option<&'static Location<'static>>> = const { Cell::new(None) };
}

pub fn install_bench_hooks(window: &Rc<Window>) {
    // A drill its launch's time limit ends has said where it waited by then.
    let mut before = None;
    glib::timeout_add_seconds_local(10, move || {
        let at = WAITS.get();
        if let Some(at) = at.filter(|_| at == before) {
            eprintln!("bench: still waiting at {at}");
        }
        before = at;
        glib::ControlFlow::Continue
    });
    if std::env::var_os("VIOLETEAR_BENCH_SMOKE").is_some() {
        let first = Cell::new(true);
        return after_paint(window, move |window| {
            if first.replace(false) {
                println!("bench smoke first-frame {}", crate::ms());
            }
            settled(window)
        });
    }
    if let Some(path) = std::env::var_os("VIOLETEAR_BENCH_SHOT") {
        let path = PathBuf::from(path);
        return after_paint(window, move |window| {
            settled(window) && shot(&window.window, &path)
        });
    }
    if std::env::var_os("VIOLETEAR_BENCH_PREFS").is_some() {
        prefs(window);
    }
    if let Some(shot) = std::env::var_os("VIOLETEAR_BENCH_HIDDEN") {
        hidden(window, PathBuf::from(shot));
    }
    if std::env::var_os("VIOLETEAR_BENCH_GRID").is_some() {
        grid::grid(window);
    }
    if let Some(shot) = std::env::var_os("VIOLETEAR_BENCH_RESIZE") {
        grid::resize(window, PathBuf::from(shot));
    }
    if let Some(shot) = std::env::var_os("VIOLETEAR_BENCH_SEARCH") {
        grid::search(window, PathBuf::from(shot));
    }
    if std::env::var_os("VIOLETEAR_BENCH_CULL").is_some() {
        cull(window);
    }
    if let Some(source) = std::env::var_os("VIOLETEAR_BENCH_IMPORT") {
        dialogs::import(window, PathBuf::from(source));
    }
    if let Some(source) = std::env::var_os("VIOLETEAR_BENCH_IMPORT_CLOSE") {
        dialogs::import_close(window, PathBuf::from(source), true);
    }
    if let Some(source) = std::env::var_os("VIOLETEAR_BENCH_IMPORT_STOP") {
        dialogs::import_close(window, PathBuf::from(source), false);
    }
    if let Some(source) = std::env::var_os("VIOLETEAR_BENCH_OPEN_IMPORT") {
        dialogs::open_import(window, PathBuf::from(source));
    }
    if std::env::var_os("VIOLETEAR_BENCH_RENAME").is_some() {
        dialogs::rename(window);
    }
    if let Some(shot) = std::env::var_os("VIOLETEAR_BENCH_COMPARE") {
        views::compare(window, PathBuf::from(shot));
    }
    if std::env::var_os("VIOLETEAR_BENCH_SURVEY").is_some() {
        views::survey(window);
    }
    if let Some(shot) = std::env::var_os("VIOLETEAR_BENCH_SURVEY_FOLLOW") {
        survey::follow(window, PathBuf::from(shot));
    }
    if std::env::var_os("VIOLETEAR_BENCH_MENU").is_some() {
        views::menu(window);
    }
    if let Some(shot) = std::env::var_os("VIOLETEAR_BENCH_EDIT") {
        edit::latency(window, PathBuf::from(shot));
    }
    if std::env::var_os("VIOLETEAR_BENCH_EXPORT").is_some() {
        edit::export(window);
    }
    if std::env::var_os("VIOLETEAR_BENCH_STACKS").is_some() {
        library::stacks(window);
    }
    // A value that is no `1` names a picture of the tab as it first lists.
    let shot = |name: &str| std::env::var_os(name).map(|v| (v != "1").then(|| PathBuf::from(v)));
    if let Some(shot) = shot("VIOLETEAR_BENCH_SIMILAR") {
        library::similar(window, shot);
    }
    if let Some(shot) = shot("VIOLETEAR_BENCH_QUALITY") {
        library::quality(window, shot);
    }
    if let Some(shot) = shot("VIOLETEAR_BENCH_ANALYSIS") {
        library::analysis(window, shot);
    }
    if let Some(shot) = shot("VIOLETEAR_BENCH_DELETE") {
        trash::delete(window, shot);
    }
    if let Some(shot) = shot("VIOLETEAR_BENCH_SPLIT") {
        split::split(window, shot);
    }
    if let Some(shot) = shot("VIOLETEAR_BENCH_RELOAD") {
        reload::reload(window, shot);
    }
    if std::env::var_os("VIOLETEAR_BENCH_LOUPES").is_some() {
        loupes::loupes(window);
    }
    if std::env::var_os("VIOLETEAR_BENCH_GONE").is_some() {
        gone::gone(window);
    }
    if let Some(shot) = shot("VIOLETEAR_BENCH_START") {
        windows::start(window, shot);
    }
    if std::env::var_os("VIOLETEAR_BENCH_CONNECTING").is_some() {
        remote::connecting(window);
    }
    let hold = |name: &str| std::env::var(name).ok().map(|v| v == "hold");
    if let Some(hold) = hold("VIOLETEAR_BENCH_VIDEO") {
        output::video(window, hold);
    }
    if let Some(hold) = hold("VIOLETEAR_BENCH_SLIDESHOW") {
        output::slideshow(window, hold);
    }
    if let Ok(to) = std::env::var("VIOLETEAR_BENCH_PRINT") {
        output::print(window, to);
    }
    if std::env::var_os("VIOLETEAR_BENCH_PRESET_EXPORT").is_some() {
        edit::preset_export(window);
    }
    if let Some(shot) = shot("VIOLETEAR_BENCH_BUSY") {
        edit::busy(window, shot);
    }
    if let Some(shot) = shot("VIOLETEAR_BENCH_STOP") {
        edit::stop(window, shot);
    }
    if std::env::var_os("VIOLETEAR_BENCH_BATCH_STOP").is_some() {
        edit::batch_stop(window);
    }
    if let Some(shots) = shot("VIOLETEAR_BENCH_CONTENT") {
        content::content(window, shots);
    }
    if let Some(what) = std::env::var_os("VIOLETEAR_BENCH_SHOWS") {
        shows::shows(window, PathBuf::from(what));
    }
    if let Some(what) = std::env::var_os("VIOLETEAR_BENCH_TAGS") {
        tags::tags(window, PathBuf::from(what));
    }
    if let Some(what) = std::env::var_os("VIOLETEAR_BENCH_OPEN") {
        match what.to_str() {
            Some("nextcloud") => remote::nextcloud(window),
            _ => places::open(window, what.to_string_lossy().into_owned()),
        }
    }
    if std::env::var_os("VIOLETEAR_BENCH_MAP").is_some() {
        places::map(window);
    }
    if std::env::var_os("VIOLETEAR_BENCH_GEOTAG").is_some() {
        places::geotag(window);
    }
    if let Ok(step) = std::env::var("VIOLETEAR_BENCH_SHELL") {
        shell::drill(window, step);
    }
    if let Some(root) = std::env::var_os("VIOLETEAR_BENCH_REMOTE") {
        remote::ssh(window, PathBuf::from(root));
    }
    if let Some(root) = std::env::var_os("VIOLETEAR_BENCH_DAV") {
        remote::dav(window, PathBuf::from(root));
    }
    if let Some(root) = std::env::var_os("VIOLETEAR_BENCH_DAV_AGAIN") {
        remote::again(window, PathBuf::from(root));
    }
    remote::legs(window);
    if std::env::var_os("VIOLETEAR_BENCH_PALETTE").is_some() {
        commands::palette(window);
    }
    if std::env::var_os("VIOLETEAR_BENCH_UNDO").is_some() {
        commands::undo(window);
    }
    if let Some(shot) = std::env::var_os("VIOLETEAR_BENCH_ZOOM") {
        loupe::zoom(window, PathBuf::from(shot));
    }
    if let Some(shot) = std::env::var_os("VIOLETEAR_BENCH_LOADING") {
        loupe::loading(window, PathBuf::from(shot));
    }
    if let Some(raw) = std::env::var_os("VIOLETEAR_BENCH_RAW_STEP") {
        rawstep::raw_step(window, raw.into());
    }
    if let Ok(what) = std::env::var("VIOLETEAR_BENCH_SPEED") {
        speed::speed(window, what);
    }
    if let Some(shot) = std::env::var_os("VIOLETEAR_BENCH_TREE") {
        tree::tree(window, PathBuf::from(shot));
    }
    if let Some(shots) = std::env::var_os("VIOLETEAR_BENCH_SIDEBAR") {
        sidebar::sidebar(window, PathBuf::from(shots));
    }
    if let Some(root) = std::env::var_os("VIOLETEAR_BENCH_DAV_LOADING") {
        remote::loading(window, PathBuf::from(root), true);
    }
    if let Some(root) = std::env::var_os("VIOLETEAR_BENCH_REMOTE_LOADING") {
        remote::loading(window, PathBuf::from(root), false);
    }
    if std::env::var_os("VIOLETEAR_BENCH_WINDOWS").is_some() {
        windows::windows(window);
    }
    if std::env::var_os("VIOLETEAR_BENCH_ACROSS").is_some() {
        windows::across(window);
    }
    if std::env::var_os("VIOLETEAR_BENCH_SINGLE").is_some() {
        windows::single(window);
    }
    if std::env::var_os("VIOLETEAR_BENCH_PANES").is_some() {
        windows::panes(window);
    }
    if let Some(shots) = shot("VIOLETEAR_BENCH_CHROME") {
        chrome::chrome(window, shots);
    }
    if std::env::var_os("VIOLETEAR_BENCH_RECENT").is_some() {
        commands::recent(window);
    }
    if let Some(shot) = shot("VIOLETEAR_BENCH_CAMERA") {
        camera::camera(window, shot);
    }
    if let Some(shot) = shot("VIOLETEAR_BENCH_CAMERA_WIFI") {
        camera::wifi(window, shot);
    }
    if let Some(shot) = shot("VIOLETEAR_BENCH_CAMERA_WAITING") {
        camera::waiting(window, shot);
    }
    if let Some(shots) = std::env::var_os("VIOLETEAR_BENCH_RAW") {
        previews::raw(window, PathBuf::from(shots));
    }
    if let Some(shots) = std::env::var_os("VIOLETEAR_BENCH_FRAME") {
        previews::frame(window, PathBuf::from(shots));
    }
}

/// Open the loupe on the first photo once the walk has landed, press `3` and `P` through its key
/// handling, and print what the sidecar holds once the writer is done.
fn cull(window: &Rc<Window>) {
    let pressed = Cell::new(false);
    after_paint(window, move |window| {
        let Some(root) = ready(window, 1, "cull") else {
            return false;
        };
        if pressed.replace(true) {
            return false;
        }
        window.open_loupe(0);
        let Some(loupe) = window.loupe.borrow().clone() else {
            return false;
        };
        let rel = loupe.item().map(|item| item.rel()).unwrap_or_default();
        for key in [gdk::Key::_3, gdk::Key::p] {
            loupe.press(key);
        }
        let (writes, win) = (window.writes.clone(), window.window.downgrade());
        glib::spawn_future_local(async move {
            writes.run(|| ()).await;
            let meta = violetear_core::sidecar::read(&root.join(&rel)).unwrap_or_default();
            println!(
                "bench cull {rel} rating={} flag={}",
                meta.rating.unwrap_or(0),
                meta.flag.name()
            );
            quit(&win);
        });
        false
    });
}

/// The root of the folder the window is open on, which the drills read and write beside it.
fn root_of(window: &Window) -> Option<PathBuf> {
    Some(window.library()?.local()?.root().to_path_buf())
}

/// Exit 1 unless `root` is inside `/tmp`, as a drill that writes into its library does.
fn only_in_tmp(drill: &str, root: &Path) {
    if !root.starts_with("/tmp") {
        eprintln!(
            "bench {drill} writes, so it refuses {}: only a library inside /tmp",
            root.display()
        );
        std::process::exit(1);
    }
}

/// Wait until `ready` answers, looking every 20 ms.
#[track_caller]
fn until<T>(
    window: &glib::WeakRef<adw::ApplicationWindow>,
    ready: impl Fn() -> Option<T>,
) -> impl Future<Output = T> {
    let at = Location::caller();
    async move {
        WAITS.set(Some(at));
        loop {
            if window.upgrade().is_none() {
                eprintln!("bench failed: the window went as the drill waited at {at}");
                std::process::exit(1);
            }
            if let Some(found) = ready() {
                return found;
            }
            glib::timeout_future(Duration::from_millis(20)).await;
        }
    }
}

/// What a wait for nothing in particular says when it gives up.
const NEVER: &str = "what it waited for never came";

/// Wait at most `secs` seconds for `ready`, then fail `drill` saying `why` and where it waited.
#[track_caller]
fn soon<T>(
    window: &glib::WeakRef<adw::ApplicationWindow>,
    secs: u64,
    drill: &str,
    why: &str,
    ready: impl Fn() -> Option<T>,
) -> impl Future<Output = T> {
    let (start, at) = (Instant::now(), Location::caller());
    until(window, move || {
        ready().or_else(|| {
            if start.elapsed() > Duration::from_secs(secs) {
                fail(drill, &format!("{why} ({at})"));
            }
            None
        })
    })
}

/// The library's root once its walk has landed with at least `n` photos in the grid, which must
/// be inside `/tmp`, as `drill` writes.
fn ready(window: &Window, n: u32, drill: &str) -> Option<PathBuf> {
    let grid = window.grid()?;
    if !WALKED.get() || grid.store.n_items() < n {
        return None;
    }
    let root = root_of(window)?;
    only_in_tmp(drill, &root);
    Some(root)
}

/// Exit 1 saying why `drill` failed, and for each window whether it is the active one, what holds
/// its keyboard and whether a dialog is over it.
fn fail(drill: &str, why: &str) -> ! {
    eprintln!("bench {drill} failed: {why}");
    let windows = gtk::is_initialized_main_thread().then(gtk::Window::list_toplevels);
    for window in windows.into_iter().flatten() {
        if let Ok(window) = window.downcast::<adw::ApplicationWindow>() {
            let keyboard = GtkWindowExt::focus(&window)
                .map(|w| format!("{} {:?}", w.type_().name(), w.css_classes()));
            let (active, dialog) = (window.is_active(), window.visible_dialog().is_some());
            eprintln!("bench {drill} window active={active} keyboard={keyboard:?} dialog={dialog}");
        }
    }
    std::process::exit(1);
}

/// Milliseconds since `since`.
fn ms(since: Instant) -> f64 {
    since.elapsed().as_secs_f64() * 1000.0
}

/// Quit the app, unless its window is gone already.
fn quit(window: &glib::WeakRef<adw::ApplicationWindow>) {
    if let Some(app) = window.upgrade().and_then(|w| w.application()) {
        app.quit();
    }
}

/// What the window hears of its library, as it hears it.
pub fn heard(window: &Window, event: &Event) {
    dialogs::heard(event);
    if *event == Event::Walked && !WALKED.replace(true) {
        if std::env::var_os("VIOLETEAR_BENCH_SMOKE").is_some() {
            println!("bench smoke walked {}", crate::ms());
        }
        // A drill waiting for the walk looks again after the next frame.
        window.window.queue_draw();
    }
}

/// Whether the window is as the drill wants it: with no library, or with its walk landed.
fn settled(window: &Window) -> bool {
    window.library.borrow().is_none() || WALKED.get()
}

/// Run `drill` after each painted frame until it says it is done, then quit.
#[track_caller]
fn after_paint(window: &Rc<Window>, drill: impl Fn(&Rc<Window>) -> bool + 'static) {
    let Some(clock) = window.window.frame_clock() else {
        eprintln!("bench: the window has no frame clock");
        std::process::exit(1);
    };
    WAITS.set(Some(Location::caller()));
    let (window, done) = (Rc::downgrade(window), Cell::new(false));
    clock.connect_after_paint(move |_| {
        let Some(window) = window.upgrade().filter(|_| !done.get()) else {
            return;
        };
        if drill(&window) {
            done.set(true);
            quit(&window.window.downgrade());
        }
    });
}

/// Ask for Preferences after the first frame, behind the idle that builds the dialog, so the
/// opening timed is the one a user gets, and quit on the first frame that shows it.
fn prefs(window: &Rc<Window>) {
    let asked: Rc<Cell<Option<Instant>>> = Rc::default();
    let first = Cell::new(true);
    after_paint(window, move |window| {
        if first.replace(false) {
            let (asked, win) = (asked.clone(), window.window.downgrade());
            glib::idle_add_local_once(move || {
                if let Some(win) = win.upgrade() {
                    asked.set(Some(Instant::now()));
                    let _ = WidgetExt::activate_action(&win, "win.preferences", None);
                }
            });
            return false;
        }
        let Some(asked) = asked
            .get()
            .filter(|_| window.window.visible_dialog().is_some())
        else {
            return false;
        };
        println!("bench prefs open {:.1}", ms(asked));
        true
    });
}

/// `VIOLETEAR_BENCH_HIDDEN`: Preferences on the library, whose Hidden Folders ends in Add Folders…,
/// which hides `2025/2025-08 Alps` as its pick would and refuses a folder outside the library.
fn hidden(window: &Rc<Window>, picture: PathBuf) {
    let (weak, win) = (Rc::downgrade(window), window.window.downgrade());
    glib::spawn_future_local(async move {
        let root = until(&win, || ready(&*weak.upgrade()?, 1, "hidden")).await;
        let Some(window) = weak.upgrade() else {
            return;
        };
        let _ = WidgetExt::activate_action(&window.window, "win.preferences", None);
        let prefs = window.prefs();
        let rows = |title: &str| {
            let dialog = prefs.dialog().clone().upcast::<gtk::Widget>();
            let mut found = Vec::new();
            let mut stack = vec![dialog];
            while let Some(widget) = stack.pop() {
                let titled = widget.downcast_ref::<adw::PreferencesRow>();
                if titled.is_some_and(|r| r.title() == title && r.is_mapped()) {
                    found.push(widget.clone());
                }
                stack.extend(std::iter::successors(widget.first_child(), |c| {
                    c.next_sibling()
                }));
            }
            found
        };
        let add = soon(
            &win,
            10,
            "hidden",
            "Hidden Folders shows no Add Folders…",
            || rows("Add Folders…").into_iter().next(),
        )
        .await;
        let alps = "2025/2025-08 Alps";
        let outside = prefs.hide(&[root.join(alps), PathBuf::from("/tmp")]);
        let hid = window.hidden();
        let listed = soon(&win, 10, "hidden", "the hidden folder never listed", || {
            rows(alps).into_iter().next().map(|_| rows(alps).len())
        })
        .await;
        println!(
            "bench hidden add=true hid={} outside={} rows={listed}",
            hid.join(","),
            if outside.is_some() {
                "refused"
            } else {
                "taken"
            },
        );
        if hid != [alps] || outside.is_none() {
            fail(
                "hidden",
                "the pick was not hidden or a folder outside the library was",
            );
        }
        if picture != Path::new("1") {
            // Scrolled to the end, where Hidden Folders and its Add Folders… are, the row built
            // again as the hidden folder was listed.
            let add = rows("Add Folders…").into_iter().next().unwrap_or(add);
            let scroller = add.ancestor(gtk::ScrolledWindow::static_type());
            if let Some(scroller) = scroller.and_downcast::<gtk::ScrolledWindow>() {
                let a = scroller.vadjustment();
                a.set_value(a.upper() - a.page_size());
            }
            glib::timeout_future(Duration::from_millis(400)).await;
            // Again after a frame until there is a picture of the window.
            for _ in 0..40 {
                if shot(&window.window, &picture) {
                    break;
                }
                glib::timeout_future(Duration::from_millis(50)).await;
            }
        }
        quit(&win);
    });
}

/// Write the window as last painted to `path`, or ask for another frame while there is no
/// picture of it yet.
pub(super) fn shot(window: &(impl IsA<gtk::Widget> + IsA<gtk::Native>), path: &Path) -> bool {
    let paintable = gtk::WidgetPaintable::new(Some(window));
    let (w, h) = (paintable.intrinsic_width(), paintable.intrinsic_height());
    let snapshot = gtk::Snapshot::new();
    paintable.snapshot(&snapshot, f64::from(w), f64::from(h));
    let (Some(node), Some(renderer)) = (snapshot.to_node(), window.renderer()) else {
        window.queue_draw();
        return false;
    };
    if let Err(e) = renderer.render_texture(&node, None).save_to_png(path) {
        eprintln!("bench shot cannot write {}: {e}", path.display());
        std::process::exit(1);
    }
    println!("bench shot {}", path.display());
    true
}
