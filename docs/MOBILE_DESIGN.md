# violetear on Android, design rules

The [desktop principles](DESIGN.md) apply on the phone too, and this document covers what differs there.
It follows the design of [accent](https://github.com/stroblme/accent)'s phone app, a flat layout with a typographic hierarchy wherever Material 3 would differ.

## What the app is for

The phone gets photos from a Sony Alpha, edits them lightly and shares them (user decision 2026-12-23).
Around that sit a gallery over a library folder, a remote control for the camera and the phone's position in every photo.

## Principles, restated for a phone

1. **One thing at a time.** A screen shows one photo or one list, and there are no tabs, since photos are stepped through and not kept open (user decision 2026-12-23).
2. **Flat pages.** Rows go without cards, elevation or tonal containers, and `ui/Theme.kt` maps Material's containers to the page.
3. **Typographic hierarchy.** Size and weight give emphasis, and the system accent marks what can be tapped.
4. **Near the thumb.** Controls sit at the foot of the screen where they can, except Browse and Map, and whatever a phone does not need stays on the desktop.
5. **The same files.** A library is a folder, ratings, flags and labels go into the desktop's XMP sidecars and edits stay in memory until they are saved, so nothing writes into a photo for metadata, all as on the desktop.

## Screens

### Libraries

- A centred column holds the name, the permission while it is missing, one button and the libraries used before as plain rows.
  Each row has a folder before the library's name and its path below it, last used first and ten at most, as the desktop keeps its recent list.
- A swipe sideways takes a library off the list at once, as in accent, and the `Snackbar` offers Undo, which puts it back in its old place (user request 2026-12-28).
  Its photos and its sidecars stay as they are, and a start opens the one used before it.
  A screen reader has the same as an action of the row.
- Choose folder opens the system's folder picker, and the library opens by the real path the picked folder's document id spells out, on shared storage or a removable volume.
  A folder of Downloads opens by the path its `raw:` id spells out, and one whose provider names no path is refused with a line asking for it from this phone's own storage.
  The button stays disabled while access to all files is missing, since nothing could be read without it.
- A library used before is refused with its reason in the `Snackbar` while access is missing, since a walk without it would find the folder empty.
- A library whose folder is gone shows dimmed with a Remove button until it is removed, as on the desktop, looked for again on each return to the app, and a tap on it says why it does not open.
- A start from the launcher skips this screen for the library opened last, unless access is missing, and one whose folder is gone comes back here with the reason.
- A pick leaves the screen at once for the library's own, which reads "Looking for photos…" under the bar while the index opens, and a folder that cannot be opened comes back here and says why in the `Snackbar`.

### Library

- The photos show as square tiles cropped to fill, three in a row and 2 dp apart from each other and from the edges of the screen (user request 2026-12-28), under their capture days in the muted caption, newest first.
  Their corners are rounded by 8 dp, the smallest step of the theme's scale, in the card's grid too, and a selected one rounds both the accent and the photo on it (user decision 2026-12-25).
  The accent is 6 dp wide around the photo, in the card's grid too (user request 2026-12-27).
  Photos without a capture time come last under "No capture date".
- A pinch goes from two to five tiles in a row, and the choice is kept.
  The tiles grow and shrink with the fingers, a row takes one more or one fewer on the way, and what lies under the fingers stays there.
  Once they lift, the grid goes on to the number that is nearer.
- A RAW+JPEG pair is one tile, its JPEG, as the desktop's closed stack is, so its rating and its flag reach both sidecars, a share sends the JPEG and Delete takes both files.
  A search shows the whole pair as soon as one of its files matches, so all of this reaches there what it reaches without a search (user decision 2026-12-26).
  Where that is not the JPEG, the tile has the stars and the flag of the file found, as the desktop lists that file on its own.
  The shots of a burst stay apart, since the phone has nothing yet to open a burst with.
- Stars, a flag and a RAW or video mark show on a tile only where they are set, in white on a veil of black that reads over any photo, and a rejected photo is dimmed too.
- A thumb at the right edge shows while the grid scrolls and for a moment after, and a drag takes it through the whole library with the day it is at beside it (user request 2026-12-23).
  It is found on 48 dp, and the back gesture leaves that much of the edge to it while it shows and no other part.
  Its place comes from the height of every row, worked out from the list alone (`tops`), so a drag is even over long and short days.
- The first photo in view keeps its place while photos land around it, and a grid at its very top stays there, so what is newest shows as it lands.
- While a walk runs, the first or a rescan's, an indeterminate bar runs under the title without words, and its room stays when it goes, so the grid never moves.
- The photos the worker read before it ended are listed, and where nothing is listed, because the worker ended or the listing failed, the reason stands in place of the grid, while with photos listed the worker's end is said in the `Snackbar`.
- An open whose walk left photos out for their names says how many in the `Snackbar`, "Left out 3 photos without a UTF-8 name", as the desktop does in a toast.
- Back undoes what was done last, a selection and then what Browse narrowed, and with neither it closes the library for the Libraries screen, where Back leaves the app.
- An open photo, the map, an open panel and the grid's place come back after Android ended the app in the background, while a selection does not.

### Libraries and settings

- The library's name carries a small chevron and opens a panel from the foot of the screen, since nothing else on the grid said that there are other libraries or settings (user request 2026-12-23).
- The panel lists the libraries used before in the Libraries screen's own rows, the open one marked, over "Choose folder", Remote Control and Settings (user requests 2026-12-25 and 2026-12-28).
  While the camera is connected, the row of Remote Control says so, or which photo a fetch is at.
  A tap on another library switches to it at once, and one whose folder is gone can only be removed there, so the library open stays open.
- Settings is a plain page with the theme, which follows the system or is always light or dark, and at its foot the way to the licences with the app's version and its own licence.
  Android keeps the theme for the app (`UiModeManager.setApplicationNightMode`) and draws the start's splash in it, so nothing flashes, and the app's preferences keep it for the page to show.
- A setting comes with what it sets, so the camera adds its own later.
- "Search by Content" is one switch, with one line below it that says how it stands (user decisions 2026-12-25).
  Off, it names the size of the download, then how much of it came or that it waits for a Wi-Fi, and once the model is there how many photos of the open library are indexed.
  A download that fails turns the switch off again and leaves its reason in that line.
  Turning it off stops the download and the job and keeps the files that came.

### Licences

- The page lists all the APK carries, each with its licence, first violetear with the code and the data ported or taken into it, then the Android libraries and then the Rust crates.
  A tap opens the credit, the address of the source and the texts of the licence.
- The list is generated as the app is built (`build-aux/licences.py`), from `cargo tree`, the libraries Gradle resolves for the release and the credits of the desktop's About (`LEGAL` in `apps/gtk/src/actions.rs`), so the two apps share one list of those.
  Each text comes from the crate, the library or the Rust toolchain itself, and nothing is fetched for it.
- The build fails at anything without a licence the script knows, so nothing is left out unseen.
  A new crate needs nothing by hand, a new group of Android libraries a line in the script's `ANDROID`, and code ported into the core an entry in `LEGAL`.
  What a library carries inside its own binary, as JNA does libffi, is not seen by the script, so it gets a row there and its text in `android/licences`.

### The place in photos

- In Settings "Camera" holds one switch, "Add the place to photos", with one line below it that says how it stands, and the notification says the same line.
- Turning it on walks through what is missing, one page for each thing with at most one sentence why, and ends at the pairing with the names the camera's own menu uses.
  Creators' App comes first there, since a camera takes its place from one app only.
- Location all the time is asked for on a page of its own, because the camera is switched on while the phone is in a pocket and the app is closed.
- "Cnct. while Power OFF" is a hint that it can stay on and never a step, since turning it off takes from Creators' App the photos of a camera that is off.
- A tap on the line opens the last 500 lines of what happened, with a button that copies them.
  They lie in memory only and hold no position, no Bluetooth address, no serial number and no name, so they can be sent to anyone.
- Turning it off gives the camera's lock back, ends the watching and the association, and leaves the bond, which Creators' App shares.
- Android 12 to 15 show the switch greyed out with "Needs Android 16 or newer".

### Selection

- A long press selects a photo, further taps add or take away, and a selected tile lies inset on the accent.
  A finger that moves on from there without lifting selects every photo up to the one it is at and lets go of them again as it comes back, while what was selected before stays so.
  Near the top and the foot the grid scrolls on by itself, faster the nearer the finger is to the edge.
- The bar at the foot says how many are selected and offers Share, Rate and Delete, in the same row a photo full screen has (user request 2026-12-24).
  The grid has room for it below its last row while anything is selected and keeps its place as the bar comes and goes.
  Without a selection the last row ends above the navigation bar with the gap between two tiles, and the `Snackbar` sits there too.
- Rate is one star, filled and in the accent where the photo or every photo selected has a rating or a flag, and a tap opens the stars and the flags above the row, where the ones every photo has are lit.
  They stay open after a choice, so a wrong star is put right at once, and another tap on Rate closes them.
- While photos are selected, each day's header bears a check on 48 dp that selects all of its photos, or lets go of them where all are selected.
  The check sits on the day's line at the foot of these 48 dp, and what a touch lights is round about the check itself (user request 2026-12-27).

### Photo

- A tap opens a photo full screen on black in both themes, since a white page around a photo makes it look darker than it is.
- A swipe sideways steps through the list the grid showed, a pinch or a double tap zooms, one tap hides and shows the bars with the system's, and Back returns to the grid at that photo.
  A second tap that stays down and moves zooms about the place tapped, in as it goes down and out as it goes up, twice as much every 100 dp (user request 2026-12-25).
  Once the fingers rest, a zoomed photo shows the part on the screen from its own pixels, over the soft picture that shows until then, and a zoom reaches at least one pixel of the photo to one of the screen.
- Edit, Share, Rate, Delete and Details sit in one row at the foot, Edit for a photo alone and not a video, and a tap on the last star given or on the flag set takes it away.
- The stars and the flags are folded away as a photo opens and stay as they were left from photo to photo, and the line under the name ends with what is set, as the photo's tile shows it.
- The bars take the dark theme's accent in both themes, since the light one would hardly show on the black.
- Delete asks as the grid does and shows the next photo, the one before where it was the last, and the grid where none is left.
- Details lists the capture time, the camera and lens, the exposure, the size, the folder and the place, only what is known, and a tap on the place opens the map close on it.
- A video shows its first frame until Play starts it in its place, with its sound, and none plays by itself.
  A tap pauses it with the bars shown and the next goes on without them, while Play leaves them as they are.
  Headphones that are unplugged pause it with the bars shown too, so it never goes on out of the phone's speaker, and a muted one plays on.
  A bar over the action row seeks and shows the time gone and the whole time, and its mute button holds for the next videos too until Photo closes.
  A video ends on its first frame with the bars shown, and one that is swiped away, left with Back or covered by another app stops.
  It keeps its place for the next tap after another app and plays on through a turn of the phone, and the screen stays on only while it plays.
  A pinch and a double tap leave it alone, and one the phone cannot play goes to another app.
- A motion photo plays its clip, silent and over and over, while a finger rests on it, and shows its still again as the finger lifts (user decision 2026-12-25).
  The clip lies where the still lies, zoomed as it is and cut to it where their proportions differ, and an iPhone's MOV beside its photo counts as one.
  The line under the name ends with "Motion", and a screen reader has an action that plays the clip.

### Movement

- A photo grows out of its tile as it opens and shrinks into the tile of the photo shown by then on Back, which the grid scrolls into sight first (user request 2026-12-24).
  On the map it grows out of its marker and shrinks into the one that holds it then.
  The square tile opens up to the whole photo on the way, so its crop never jumps, and the sharper picture lands in the very place of the tile's.
  The back gesture moves the photo a part of the way, and it goes back up where the finger takes the gesture back.
  A photo without a tile in sight fades, as the newest one beside the shutter does.
- Whatever else a finger caused moves for 200 ms with Android's own easing.
  A bar slides in at the foot, the stars and a video's seek bar unfold, a new page and a tool of the editor fade in, a selected tile draws back on its accent and a double tap zooms all the way.
- What is picked in a panel is done at once, and the panel slides off it.
- What no finger caused does not move, as the bar of a walk, a camera found and photos that land.
  A grid that shows other photos does not either, once Browse narrowed it or some were deleted, since it keeps its place and its tiles are new ones.
- Android's "Remove animations" switches all of this off, and a pinch then steps from one number of tiles to the next.

### Edit

- Edit puts the photo on black above one tool at a time, Auto, Looks or Crop, over a row with Undo, Redo, the tools and Save (user decision 2026-12-23).
  There is no slider table, so curves, HSL, detail, lens correction, retouching and presets stay on the desktop.
- A bar runs over the action row while the photo is decoded for the editor, and a RAW is refused with its sentence.
- A finger resting on the photo shows the original until it lifts, under every tool.
- The photo zooms under Auto and Looks as it does in Photo (user request 2026-12-25), and a finger that moves then drags it.
  Under Crop two fingers zoom and move it, while one finger stays the crop's, whose handles and lines are as large on the screen as unzoomed.
  A pinch leaves the crop and the steps to undo as they were before its first finger landed, also where that one moved ahead of the second.
  A zoom stays through an adjustment, an undo of one and the dial, and the photo is fitted again as a crop or a turn frames it anew and as the crop tool opens and closes.
  It enlarges the preview alone, so it shows no more than the preview holds.
- Auto switches Auto Exposure and Auto White Balance on, and a second tap switches one off and puts back what it replaced.
- Looks shows the six built-in looks as small pictures of this very photo, one tap laying a look in place of the one before and the same tap taking it off.
- Crop shows the whole photo under a rectangle with thirds, whose handles are found on 48 dp, and a finger inside it moves the whole of it.
  Left as the whole photo it is no edit, so it lights neither Undo nor Save.
  The back gesture leaves the squares around the handles to the finger and no other part of the edge, since Android gives an app 200 dp of an edge at most.
  A held aspect is dragged by its corners alone, and the rectangle turns together with its photo and not before.
- The dial under the crop straightens from −45 to 45 degrees and holds on to zero for half a degree, a drag of it being one step to undo.
  The crop shrinks and moves only as far as it has to for staying inside the turned photo, and grows back as the dial returns before the finger lifts.
- Back asks before it discards edits that are not saved and otherwise returns to the photo.
  A question stands for as long as the edits do, so it outlives an activity that Android makes again.
  The edits live in memory alone, so where Android ends the app in the background the photo opens again unedited.
- Save a copy writes a JPEG under the photo's name into the folder `edited` beside it, as the desktop's Save As proposes, and never over a file that is there.
  A name that is taken gets `-1` or the next free number, since the phone offers no name to change, and a copy edited again is saved beside itself.
- Overwrite the original… is offered only for a format violetear writes, asks first and refuses a photo that changed on disk since the editor opened it.
  A save holds the still of a motion photo alone and says nothing of a clip, so the question for one ends with the loss of it.
- One save runs at a time under a bar, goes on where its screen closes or the app leaves the front, and keeps the edits and says why where it fails.
  The grid then lists the result, a new `edited` folder too where the desktop would hide it, and Photo shows it.

### Browse

- A magnifier at the top right of the grid opens Browse (user request 2026-12-28), and it leaves the bar while photos are selected.
- Browse is a panel from the foot of the screen with the folders, the tags and a search in the desktop's query language, no taller than its list so that a short one lies near the thumb.
- A choice narrows the grid from its top and stands in the bar in place of the library's name, and the ✕ beside it or Back undoes it in one step, back at the place the whole library was left.
- A folder shows the photos of the folders below it too, as the query does on the desktop.
- A tag counts a RAW+JPEG pair once, as the grid shows it.
- While the search field has the focus, searches to tap stand in place of the list, by rating, flag, kind and date and by the eight tags used most, as AvesLibre offers them (user request 2026-12-25).
  Each is one qualifier of the query language, which narrows the grid under the chip's own words.
  With words typed already it joins them, and the whole text is the title then, so it can be changed again.
  Back takes the keyboard away and brings the list back.
- While words are typed and Search by Content is on, "Photos That Show “…”" stands before those searches, and it lists the photos that look closest to the words.
  A `shows:` typed by hand does the same, and either stays there to be changed.
  Held sideways it stands beside the field, since the keyboard leaves no room above it.
- Such a search has its closest match first under the one heading "Closest matches", since days say nothing of its order, so the scroller names no day and the photo steps in the same order.
  Until its words are worked out, the bar of a walk runs and "Searching…" stands in place of the grid.
  Where it finds nothing it says how many photos are not indexed yet, and while the switch is off it offers Settings.

### Map

- A button beside Browse's opens the desktop's map on a screen of its own (user requests 2026-12-27 and 2026-12-28).
  It comes and goes with Browse's and is there only where a photo of the grid has a place.
- The map shows the photos of the grid that have a place, so a folder, a tag or a search narrows it too, and a RAW+JPEG pair stands where either of its files was taken.
- It is the world the desktop bundles, in the theme's colours, so it never reaches the network and asks for no permission, and it does not show where the phone is.
- Photos close together gather into one marker by the desktop's own grid, with the best-rated photo's picture and their number.
  A marker is 52 dp wide with its frame, which is white and never the accent, since nothing is selected there.
  It covers the names below it, where the desktop's steps off them.
- A tap on one photo's marker opens it full screen, and one on a marker of several opens a panel with their tiles, from which a photo opens and is swiped through the marker's others.
- One finger moves the map and flings it, two zoom about the point between them, and a double tap goes one level in.
  A second tap that stays down and moves zooms as in Photo, and the map is never turned.
- It opens on every place, no closer than zoom 12, and zooms on to 18.
  It never goes out past where the world fills the height of the screen, so where the places lie wider apart than an upright phone then shows, it opens on the marker with the most photos.
- The name of a country or a city shows from the zoom the tiles give it, and where two would overlap the one of the lower rank shows.
  Which ones show is settled for a whole zoom level at once, so no name comes or goes as the map is moved.
- Back returns to the grid as it was, and a photo opened from the map goes back to the map as it was.
  A map opened from Details goes back to its photo, while a photo opened on that map takes the place of the one before, so Back then goes to the map and after that to the grid.
- The view stays through a turn of the phone, and a screen reader hears how many photos each marker holds.

### Camera

- Camera in the panel behind the library's name opens the camera, first the way to connect it and then its live view.
- The way to a camera is one page for each thing, with what to set on the camera, the fingerprint to compare with the one under Access Authen. Info, and the user and the password shown there.
- While no camera is remembered the phone looks for one by itself, on the Wi-Fi it is in and on its own hotspot (user decision and request 2026-12-24), as the screen opens and on each return to it until a camera is found.
  A camera found is a row with its address, one tap away from its fingerprint.
  Where none was recognised, the other hosts that answer are listed under "Other devices", since another model may offer other algorithms.
- A field takes the IP address, which stands under Display Wi-Fi Info on the camera, or the MAC address from its Access Authen. Info, and stays usable while the phone looks.
  Android lets no app look up a MAC address, so typing one starts the search, which goes on to the fingerprint of the one camera it finds and otherwise lists several or asks for the IP address.
  No page says that the MAC address was compared, since only the fingerprint tells which camera it is.
- Where Android refuses Violetear the network, the screen says so with what to allow, and its button opens Violetear's page in the phone's settings.
  In no Wi-Fi and with the hotspot off it says what to turn on instead.
- A key that changed stops there before anything is sent, and says so with both fingerprints and a button that forgets the camera.
- One camera is remembered, with its password unless Remember is off, and is looked for as the screen opens and on each return until it is found, so one tap connects it wherever its address went.
  Its Forget lies in its row and not in Settings, which hold the place in photos alone.
- The live view lies on black in both themes over a strip of settings and one large shutter, which is there only while the camera is connected.
  Held sideways the shutter stands beside the picture, and the screen stays on while it is in front.
- A tap on the picture focuses there with the camera's AF frames drawn as on the desktop, and a cross in the picture's corner hands the point back to the camera.
- A setting opens a list that starts at its value and leaves the picture in sight.
  What is picked shows muted over a thin bar until the camera reports it, and goes back after five seconds with a word on it as on the desktop.
  The value it stood at is asked for as well where it is picked again before that, so the camera ends at the value picked last.
- The session's newest photo stands small beside the shutter and opens in Photo, from where Back returns to the camera.
  There is no counter and no line about the last shot (user decision 2026-12-23).
- Photos that could not be saved are told over the picture with their reason and Try again, and the `Snackbar` says everything else that could not be done.
- Back leaves the session up, so its photos show in the grid as they land, and Disconnect or the notification's button ends it.
  Disconnect, closing the library and opening another ask first where photos wait that would be lost.
- A camera that went away brings back the page it was connected from, with the reason and Reconnect.

### The camera's card

- A button level with the shutter, across from the newest photo, opens the photos on the camera's card, JPEG only for now (user decision 2026-12-23), and Back returns to the live view, which is not fetched meanwhile.
- They lie under their days as the library's do, with its thumb to scroll by and its checks on the days, newest first, five in a row of an upright phone, since a small preview has 160 pixels.
  A pinch takes them apart and together as in the library (user request 2026-12-24), the number is kept apart from the library's, and the phone held sideways shows them about as large.
  A day shows once all of it is listed, so whatever comes later lands below what is in view, and the listing goes on two screens ahead of it.
- A tile holds its room until its picture comes, cut to the photo where the camera filled it up with black.
- A check marks a photo the library has, and a RAW alone is dimmed under its RAW mark and cannot be picked, with the reason in the `Snackbar`.
- An empty card is said in place of the grid, and a card that cannot be read in the session's words with Try again, which stand under the last photo where the listing broke off later.
- A tap opens a photo on black and a long press selects as in the library, and the selection's bar says how many are picked and their size over Fetch.
  A finger that moves on selects a range as it does there, which leaves out a RAW alone.
- "Select new" beside the title selects every photo listed so far that the library does not have, and is there only while there is one.
- An opened photo shows its small preview at once and the large one in its very place as it comes, under a thin bar until then.
  It zooms as a photo of the library does (user request 2026-12-24), a second tap that moves included, though out of the preview alone, so the camera is asked for nothing larger and a zoom stays as the large one comes.
- While a fetch runs, a line at the foot says which photo it is at, with a bar for all their bytes and Stop, and the notification says the same with its own Stop in place of Disconnect.
  It goes on in the background and whatever screen shows, and Disconnect, closing the library, opening another and forgetting the camera ask first.
- What was fetched is marked once the fetch is over, since the library is walked once then and not for each photo, unless the library itself is what shows.
- A fetch whose camera went away goes on by itself once the camera is connected again (user request 2026-12-24), and the page with Reconnect says how many photos are still to come.
  They are looked for on the card by their name, size and time, since the camera's numbers for them end with the session, and the file under way starts from its beginning.
  The line at the foot says that they are looked for until the first is found and then counts on, and how many the card no longer has is told once.
  What is left is held in memory alone, so it ends with the app, and before that only Stop, Disconnect, another library and forgetting the camera drop it.

### Planned

- **Command** joins Browse once it has something to hold that is nowhere else.

## Ratings, sharing and deleting

- **A rating or a flag** goes into the XMP sidecar through the core as on the desktop, and shows at once.
  A write that fails is said and the photo listed as it is, and a listing read before the write never puts the old rating back, since the change stays laid over it until it is written.
- **Share** asks for each share whether the photo goes as it is or without its place, since the index does not know of a place in an embedded XMP packet.
  A copy without its place is a JPEG whose picture is the original's byte for byte and whose EXIF, XMP and IPTC are what an export without GPS leaves.
  The maker note, the segments only a maker reads, a comment and whatever follows the picture go too, a motion photo's video among them, since any of them may hold a place, and the copy no longer says that it is a motion photo.
  Another format is refused with a sentence, and the copies lie in the cache folder for a day.
- **Delete** asks once and moves the photos to Android's own trash, which keeps them for 30 days.
  The app marks the file's MediaStore entry as trashed, which access to all files allows without Android asking, so the app's own question is the only one.
  It takes any file in any folder, a RAW and a folder hidden from galleries too, which `MediaStore.createTrashRequest` does not.
  Android 17 names `MediaStore.trashFile` for this, but refuses it to an app that targets Android 16 as this one does, whose update works as before, and a target of Android 17 changes both.
- **A trashed photo's sidecar** stays where it is, so a photo any app restores has its rating again.
  The app writes down which photo left it, and on each return to the app it sends the sidecar of a photo that left the trash for good to the trash as well.

## Messages

- A `Snackbar` says what could not be done and why, never an empty answer in its place.
- A rescan nobody asked for, as the one on each return to the app, keeps what was listed where it fails, and the core's reason goes to logcat under the tag `violetear`.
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
  The Libraries screen asks for it with its reason and reads it again as the app returns from Android's settings.
  The app leaves itself out of backups and of the transfer to a new phone (`android:allowBackup` and the data extraction rules), so nothing leaves the phone but what is shared and what goes to the camera, which is the position, its own login and what controls it.
- **The network** is there for reaching the camera (user decision 2026-12-24) and for one download, the model of Search by Content once it is turned on, so no other part of the app opens a connection.
- **The FFI** is one crate, `android/ffi`, a `cdylib` alone, since adding `rlib` makes cargo skip LTO without a word, and it wraps the core directly, as only Android needs it.
  Its records hold what a screen shows and no more, so a photo crosses as its path, its partners', its capture day, its rating, its marks and its place, and Details reads the rest of the one photo it shows.
- **Pictures** are made by Android's own decoder (`ImageDecoder`), which took 240 ms and 10 MB for a tile of a 33 MP JPEG on the emulator where the core took 620 ms and 105 MB, and 340 ms where the core took 560 ms for a full screen, both turning the photo upright and reading its colour profile.
  A TIFF, a RAW, a JPEG XL or a HEIC of a kind it cannot read, as a Sony's of 10 bits, comes from the core's thumbnail, and a video's first frame from Android.
  The part of a zoomed photo comes from Android's `BitmapRegionDecoder`, no larger than the screen shows it, so a 33 MP photo holds 7.6 MB more while zoomed and nothing more once it is fitted again (2026-12-26).
  That decoder turns nothing upright, so the app turns the part as `ImageDecoder` turns the whole photo, a JPEG and a WebP by their EXIF, a HEIC by its container alone and a PNG never.
  A photo it reads no part of, as an AVIF and on the emulator a HEIC stored higher than wide, is decoded whole for a zoom at 12 MP at most.
  Tiles are made four at a time off the main thread, one that left the screen before its turn is dropped, and 96 MB of them are kept in memory.
  They are kept in the app's cache folder too, which Android may empty, by the photo's path, size and time, 200 MB at most with the longest unused going first, and nothing waits for them to be written.
  A 33 MP JPEG's tile was back from there in 36 to 64 ms where the whole photo took 340 to 520 ms, medians on the emulator with the host at a load of 20 to 50 (2026-12-26).
  The tile of a video or a photo smaller than a tile is kept as large as its file gives, and is made again only for tiles of another size.
  The rows half a screen ahead are made while a frame has time left, and a picture that lands is only drawn, with nothing composed or laid out again.
- **The map** is drawn by the app itself (`ui/World.kt`, `ui/Names.kt`), from the same `world.tiles` the desktop has and in the same style, while the markers, the fit and the farthest zoom out are the desktop's own code in the core (`cluster`).
  The core reads a tile's shapes out of it (`android/ffi/src/map.rs`), and Android's canvas paints them once into a bitmap of 256 dp off the main thread, so a frame draws a few pictures and the names.
  As a zoom needs tiles that are not painted yet, the parts of those around it stand in, and no more bitmaps are kept than one and a half times what the screen takes.
  On the emulator a frame of a pan, a fling or a pinch over Europe took medians of 1.4 to 2.6 ms on the UI thread and 1.2 to 3.3 ms on the render thread at zoom 4 to 8 (host load 4 to 8, 2026-12-27).
  The emulator's graphics in software took 22 to 31 ms more for each, so it drew 21 to 30 frames a second there and no more of the grid's own scroll.
  Over Europe the app held 31 to 56 MB more with the map open and 26 MB more once it was closed again, which further openings did not raise (emulator, 2026-12-27).
  Beside that come the bitmaps, 1.8 MB of graphics memory each on that screen and 37 of them at most as counted there, which go once the map is closed.
  The places come with the grid's own listing, so the map of 20,000 photos asks the core for its markers alone, which took 33 to 77 ms for a zoom level (host load 21, 2026-12-27).
  MapLibre Native, which would draw the same tiles on the GPU, adds a library of 13 MB for each ABI, asks for five permissions, the network and the position among them, and brings an HTTP client the map has no use for, while the drawing here is about 440 lines and the names are 100 more.
  The world adds 9 MB to the APK, as the library lies in it uncompressed.
- **The model of Search by Content** is fetched by Android's `DownloadManager` (`content/Content.kt`), which goes on without the app, takes up what broke off, shows the download and brings no HTTP client into the app.
  It waits for a Wi-Fi that is not metered, and its request names neither the phone nor the app.
  Each file comes under a name of its own and gets its real one from the core, which checks its hash, so what lies there under its name is whole.
  They lie in the app's own folder on shared storage, `content/model`, which `adb push` reaches and other apps do not, and files put there by hand count as downloaded ones do.
  One `ContentModel` serves the job, the screens and every library, and it goes with the switch.
  Its text part loads as the search field takes the focus and goes as the app leaves the front.
  On the emulator that took the app's native memory from 31 MB to between 316 and 395 and back to 42, which was 58 without asking Android's allocator for what it holds back (2026-12-26).
- **The photos are indexed** by a job of Android's `JobScheduler` (`content/IndexJob.kt`) while the phone charges, in each library used before, the last opened first.
  With the app in front it starts as the charger is connected, and otherwise once Android counts the phone as charging, which below 90 % comes about a quarter of an hour after the level first rose.
  It does not wait for the phone to lie idle, as that takes half an hour with the screen off and starts over each time it lights up, so on a phone in use 1.0.0's job was never called (2026-12-29).
  It is called once an hour for the photos that came meanwhile, and one with nothing to do loads no part of the model.
  Android may end it after ten minutes and calls it again half a minute later, which grows by as much each time, and every third time the charger was pulled counts as one of them.
  It goes on where it was, as each photo's vector is kept at once.
  The job is still there after a restart of the phone, where one that was cut off may wait for the next hour, while a forced stop of the app ends it until the app is opened again.
  Four threads at the priority of background work share one `ContentPass` over the pictures `ImageDecoder` makes, 512 pixels long or up to twice that, in sRGB and not multiplied by their alpha.
  The vectors made from them had a median cosine of 0.99 with those of the core's own decoder, for a turned JPEG, a HEIC, a PNG and a photo in a wide gamut alike, and of 0.96 for a half transparent PNG (2026-12-26).
  A photo whose data that decoder refuses, as a JPEG XL, is looked at with the core's, and one that refuses it too is not tried again until its file changes, while one that did not fit the memory waits for the next run.
  An open search by content lists its photos again as the job goes on, once in three seconds at most.
- **Movement** changes how layers are drawn and lays nothing out again where it can, and a photo's own page draws it all the way from its tile (`ui/Grow.kt`).
  Compose's shared elements were tried first and took the UI thread a median of 62 ms a frame, where a scroll takes 20 and this takes 1 to 5, and they drew the page stretched on the way back (2026-12-26).
  Two windows that move at once halve the frames of both, so a page under a panel that slides off changes in one frame.
- **Videos** are played by Android's own `MediaPlayer`, which adds nothing to the app, on a view that stays clear until its first frame, so the picture below it shows until then.
  The file and its decoder are held only while the video is in front, and the phone's sound is asked for only while one is heard, so music goes on after it and a call pauses it.
  A motion photo's clip is played out of the photo's own file, whose place in it the core reads as the photo opens (`motion`), so neither the index nor the grid knows of it.
- **An edit** is one `PhotoEditor` over the core's `develop::Pipeline`, whose undo (`develop::history`), crop rules (`develop::crop`) and save (`export`) are the desktop's own, so a save has the pixels `violetear-cli edit` gives the same values on the same machine.
  Every tool's change answers at once, since the adjustments lie behind a lock that no render holds, and one render at a time takes up whatever stands by then, so what a finger passed over is never rendered.
  The preview's long edge is one and a half times the screen's short side, at which an upright 3:2 photo fills the width pixel for pixel, because every pixel more costs in the render and in the drawing alike.
  The core writes it into one buffer the app lends it for the call, since UniFFI's own byte arrays took 36 ms to cross with it and the buffer takes 3.
  A look on a 33 MP JPEG took a median of 146 to 165 ms from its values to the picture drawn, on the emulator with the host at a load of 13 to 18 and more above that, about 55 of them the render and 37 the conversion to sRGB (2026-12-24).
- **A save's memory** is asked for before it starts, 37 bytes a pixel as a batch on the desktop counts them, and a photo the phone's free memory does not hold is refused with both numbers.
  A 33 MP JPEG counts as 1.2 GB.
- **The camera's session** is one `CameraSession` over the desktop's own loop (`crates/tether`) and the login without an `ssh` program, on a thread of its own in Rust.
  The app keeps the trusted keys as a known-hosts text and a session looks its camera's key up there, so a camera that shows another one is told neither the user nor the password.
  A key is kept under the address its camera was first reached at, which stays the camera's name where a hotspot gives it another, and a search asks each address for that key for two seconds at most.
  The session's news is drained by `next_events` as the library's is, and a live-view frame is written into a buffer the app lends, as an edit's picture is.
  A shot lands in the open library by the import's default template with its JPEG or HEIF alone, since the phone keeps no RAW files (user decision 2026-12-24).
  A RAW is still read from the camera, which frees its memory for the next shot, and a shot that is a RAW alone lands nothing and is told as a note that names it.
  The shots that cannot land stay with the object and not with a session, so they outlive a camera that goes until they land or the user gives them up.
  What is left of a fetch stays there too, so the next session goes on with it, and a session for another library gets an object of its own.
  The camera crate's `stand-in` example is a camera to connect to, which the emulator reaches at 10.0.2.2, with a card of thousands of shots and the a7C II's own slowness where asked for.
- **The remote control** (`remote/`) is one object for the whole process, since the session goes on without a screen and the photos that could not be saved lie in its memory alone.
  `RemoteState` knows nothing of Android, so a unit test tells it the session's news.
  It keeps the previews of the card's photos for as long as the session lasts, 64 MB of small ones and the four large ones seen last, and puts none onto the disk.
  Only those in sight are asked for, and none in the background.
- **The search** (`remote/Search.kt`) tries port 22 of the hosts around the phone, 48 at a time for a second each, at most a /24 of each network and private addresses alone.
  It knows a Wi-Fi and a hotspot by the names Android gives their interfaces, since Android tells an app nothing of its hotspot, so a mobile network or a VPN is never searched, and neither is a Wi-Fi whose connections a VPN takes.
  A camera remembered is asked first at the address it answered at last, unless that lies outside these networks, and an address the user types is tried wherever it leads.
  A host that takes the connection is asked for its key where a camera is remembered, by which alone that one is known, and only the host that shows it hears the user and the password.
  Where none is remembered, such a host hears the first line of an SSH connection and nothing more, and has two seconds to name its algorithms (`is_camera`).
  The a7C II offers exactly one of each kind and an ordinary server many, which tells the two apart.
- **What stands in the way** of a search is found out before each one (`obstacle`), by opening a socket that sends nothing.
  Android refuses even that to an app without `INTERNET`, which a phone can withhold although the app asks for it, as GrapheneOS lets its user do.
- **The camera's password** is encrypted with a key of the Android Keystore (`remote/Kept.kt`), and one whose key is gone is asked for again.
- **The live view** is taken from the core as fast as the screen draws and only while it is in front, each picture into the memory of the one before the last, so a late picture is replaced and never queued.
  On the emulator each of the 17 pictures a second that came was drawn, and the app stayed at 45 MB over five minutes.
- **Errors** cross as `VioletearException.Failed` with the core's sentence, which reads as the end of "Cannot <what>: <why>".
  UniFFI catches a panic in a call, which Kotlin throws as an `InternalException` with the panic's message, while a panic on the library's worker ends it with `Event.WorkerGone` and its reason.
- **No watcher** runs, and no analysis pass with a library open, since inotify loses events on shared storage and the pass decodes four whole photos at once (`Library::open_unwatched_at`).
  The phone walks the library again whenever the app comes back to the front, and once more after a walk running then, since a walk lists its folders before it reads them and a photo landing meanwhile could be missed.
  Several returns during one walk ask for one more walk, and a library whose worker ended is opened again instead.
- **Events** are drained by a blocking `next_events` on `Dispatchers.IO`, half a second at a time, and narrowed to a walk's end, a change and the worker's end, and a batch with a walk's end or a change lists the photos again.
- **Listings and writes** take turns in the order they were asked for, so a listing shows a write whole or not at all, and a write asked for lands whatever screen closes meanwhile.
- **The index** lies in `noBackupFilesDir`, which Android neither empties under pressure nor backs up, and the recent libraries lie in the app's preferences, apart from the desktop's.
- **Every core call blocks**, so each runs on `Dispatchers.IO`, and a closed library is let go on a thread of its own.
- **The camera link** is Kotlin's own (`camera/`), since Bluetooth and location are Android's to give and the core has no use for them.
  `Payloads` and `Session` know nothing of Android, so a unit test plays the camera, while `Gatt` is the same link over Android's Bluetooth.
- **A location session** reads before it writes, takes the camera's lock before its switch, sends a position every 10 s and gives both back in every way out where the link still stands.
  It writes the lock, the switch, the position and one subscription and nothing else, and it stops before its first write where the camera answers in a way it does not know.
  The camera may set its clock and its area from what it hears, so the time is the phone's own, a position older than two minutes is not sent, and without a position nothing is.
- **Android starts it** as the camera turns on (user decision 2026-12-23).
  The camera is associated through the companion device manager, which keeps the switch's state, watches for the camera and wakes the app as it comes into range.
  One foreground service then holds the link and ends with it, and it asks for the position only while the camera takes it, from `LocationManager` and without Play services.
- **In range does not mean on**, since a camera that is off still answers, only without its location service.
  It is tried again after 15, 30, 60, 120 and then every 180 s, and at once as it says that its services changed.
  An inexact alarm wakes the phone for each try, and between two tries the app holds no foreground service, no wake lock and no position request.
  A phone that lies still for long lets such an alarm through about seven times an hour, so the place can then come later until the phone moves.
  Android remembers a paired camera's services, so where the location service is missing it is made to learn them anew, through a call that is not public (`BluetoothGatt.refresh`).
  Android also reports a camera as gone and back while the app lets it go, so what it says soon after a try does not shorten the pauses.
- **The permissions** the place needs, none of which is asked for before the switch is turned on.

  | Permission | Why |
  | --- | --- |
  | `BLUETOOTH_CONNECT` | to pair with the camera and write to it |
  | `ACCESS_FINE_LOCATION` and `ACCESS_COARSE_LOCATION` | the position itself, which Android asks for as a pair |
  | `ACCESS_BACKGROUND_LOCATION` | to start with the app closed |
  | `POST_NOTIFICATIONS` | to show the notification while the camera is linked, which the user may refuse |
  | `REQUEST_OBSERVE_COMPANION_DEVICE_PRESENCE` | to be woken as the camera comes into range |
  | `REQUEST_COMPANION_START_FOREGROUND_SERVICES_FROM_BACKGROUND` | to start the service with the app closed |
  | `FOREGROUND_SERVICE` with its types `CONNECTED_DEVICE` and `LOCATION` | to hold the link and to know the position with the screen off |
  | `WAKE_LOCK` | to send every 10 s while the phone would sleep |

- **A second foreground service**, `RemoteService` of the type `connectedDevice`, holds the app while the camera is controlled from the phone or photos wait to be saved.
  It asks the camera for its photos with the screen off, so what is shot on the camera itself lands too, and its notification stands beside that of the place in photos and says nothing of it.
  A fetch from the card goes on there as well, and the notification follows it without a sound and once a second at most.
  What is left of a fetch does not hold the app while the camera is away, so Android may end both, and the notification left then says that the photos were not fetched yet.
- **The permissions** the camera screen needs beside those, of which only the notification is asked for, at the first login.

  | Permission | Why |
  | --- | --- |
  | `INTERNET` | to reach the camera over the Wi-Fi or the hotspot, which it covers for an app that targets Android 16, and to download the model of Search by Content |
  | `POST_NOTIFICATIONS` | to show the notification while the camera is connected, which the user may refuse |
  | `FOREGROUND_SERVICE` with its type `CONNECTED_DEVICE` | to let photos land in the background |
  | `CHANGE_WIFI_MULTICAST_STATE` | to run that service without a Bluetooth permission, as Android asks for one of a list and this one gives the least |
  | `WAKE_LOCK` | to ask the camera for its photos while the phone would sleep |

  A target of Android 17 needs `ACCESS_LOCAL_NETWORK` too, which is asked for like Nearby devices and which Android tells an app with a lower target not to declare.

- **Search by Content** needs `RECEIVE_BOOT_COMPLETED` beside `INTERNET`, so that its job is still there after a restart, and Android asks the user for neither.
- **The release build is minified** by R8, and `app/proguard-rules.pro` keeps what JNA reaches by name.
- **The library** is linked for 16 KB pages and stored uncompressed and page-aligned, in one APK for each ABI, arm64-v8a for phones and x86_64 for the emulator.

## Building

- `make apk` builds the debug APKs and `make apk-release` the unsigned release ones, while Gradle runs the cross build (`make android`) and the bindings (`make bindings`) itself.
  Both hand Gradle the version of `Cargo.toml`, off which the `versionCode` is counted, and the release workflow signs the release APKs with the key the repository keeps as a secret.
- `make android-check` is the gate, with formatting, clippy and the FFI crate's tests on the host, clippy of the camera, tethering and FFI crates for Android, the cross build and the 16 KB check, which fails for an ABI without its library, and `make android-test` runs the app's unit tests.
  All of it but the host's part is `make android-cross`, which GitHub runs alone, since the host's part is in its core job.
- A machine building the app needs the Android SDK and NDK, a JDK 21 and cargo-ndk, and `make android-tools` adds cargo-ndk and the Rust targets.

- `android/fake-camera.py` plays an a7C II over the emulator's virtual Bluetooth, so the link is tried without the camera.

## What is not here yet

- Movies, HEIF originals and a second card in the camera are not reached from the phone.

## Thanks

- What the app knows of Sony's Bluetooth rests on what the authors of public projects recorded from their own cameras or wrote down, and no code was taken from any of them.
- They are narumiruna's camera-gps-link, UbiquitousBear's shutter-bridge, Congee's alfa, ekutner's camera-gps-link, whc2001's ILCE7M3ExternalGps, hyoban's app, Saschl's alpha-gps, rock3r's CameraSync, Mat931's recording for Staacks' alpharemote, steven801212's sony-alpha-esp32-gps, shsmad's RPiSonyRemote, sarnau's sony-camera-protocol and Zephyr73's SonyCompanion.
